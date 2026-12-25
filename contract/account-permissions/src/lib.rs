//! Per-position withdrawal controls for MPC-derived implicit accounts.
//!
//! Positions reserve a stable owner-scoped MPC derivation path, bind the
//! resulting Ed25519 implicit account, and accept a write-once set of
//! withdrawal destinations. Owners may narrow destinations but cannot rotate
//! keys, callers, or expand authority. Every signing callback verifies the MPC
//! signature against the bound key before submitting a NEP-413 intent.
//!
//! Deployment assumptions are fixed at init and have no setters: `mpc_signer`
//! (for example `v1.signer` on mainnet or `v1.signer-prod.testnet` on testnet),
//! Ed25519 MPC domain `1`, and `intents_contract` (for example
//! `intents.near`). Confirm all three for each network before deployment.
//!
//! Eligible withdrawal tokens are OMFT bridge token contracts ending in
//! `.omft.near` (native-chain assets such as `btc.omft.near` and
//! `eth-0x...omft.near`; see `docs/src/architecture.md` and the OMFT token
//! registry in `service/funding-bridge/src/tokens.rs`). Plain NEP-141 tokens
//! do not process the `WITHDRAW_TO:` memo convention used by `FtWithdraw`,
//! so ownership creation and narrowing reject them.
//!
//! Revocation blocks future signing and callback submission, but it cannot
//! invalidate an MPC signature already visible on chain or cancel an intent
//! already signed. If an earlier withdrawal may still execute, wait until its
//! deadline passes before calling `sign_withdrawal` again: a fresh nonce does
//! not prevent an earlier signed intent from also executing. Narrowing the
//! allowlist to empty is intentional and permanent because destinations can
//! only be removed.

#![allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]

use std::collections::BTreeSet;

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use near_sdk::{
    env, json_types::U128, near, require, serde::Serialize, store::LookupMap, AccountId, Gas,
    NearToken, PanicOnDefault, Promise, PromiseError, PublicKey,
};
use sha2::{Digest, Sha256};

const POSITIONS_PREFIX: &[u8] = b"p";
const ACCOUNTS_PREFIX: &[u8] = b"a";
const STORAGE_BASE_BYTES: usize = 1_024;
const STORAGE_DESTINATION_OVERHEAD: usize = 64;
const MAX_DESTINATIONS: usize = 32;
const MAX_ADDRESS_LEN: usize = 256;
const MPC_DOMAIN_ID: u64 = 1;
const DERIVE_GAS_TGAS: u64 = 20;
const DERIVE_CALLBACK_GAS_TGAS: u64 = 20;
const MPC_SIGN_GAS_TGAS: u64 = 50;
const SIGNATURE_CALLBACK_GAS_TGAS: u64 = 80;
const INTENTS_EXECUTE_GAS_TGAS: u64 = 40;
const DERIVED_KEY_CALLBACK_METHOD: &str = "on_derived_key";
const SIGNATURE_CALLBACK_METHOD: &str = "on_signature";
const INTENT_STANDARD: &str = "nep413";
const WITHDRAWAL_MEMO_PREFIX: &str = "WITHDRAW_TO:";
const OMFT_TOKEN_SUFFIX: &str = ".omft.near";
const SIGNATURE_DEADLINE_MS: u64 = 5 * 60 * 1_000;
// NEP-413 off-chain message prefix tag: (1 << 31) + 413.
const OFFCHAIN_PREFIX_TAG: u32 = 2_147_484_061;

/// One externally held destination that a position permits.
///
/// `token` must name an OMFT bridge token contract ending in `.omft.near`,
/// because the withdrawal intent routes the real address through the
/// `WITHDRAW_TO:` memo that OMFT tokens process.
#[near(serializers = [borsh, json])]
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct WithdrawalDestination {
    pub token: AccountId,
    pub address: String,
}

/// Active, immutable account permissions for one MPC-derived implicit account.
#[near(serializers = [borsh, json])]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PositionPermission {
    pub owner_id: AccountId,
    pub authorized_caller: AccountId,
    pub implicit_account_id: AccountId,
    pub mpc_public_key: PublicKey,
    pub allowed_destinations: BTreeSet<WithdrawalDestination>,
    pub next_nonce: u64,
}

#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct PositionKey {
    owner_id: AccountId,
    position_id: u64,
}

#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingPosition {
    owner_id: AccountId,
    authorized_caller: AccountId,
    implicit_account_id: AccountId,
    mpc_public_key: PublicKey,
    allowed_destinations: BTreeSet<WithdrawalDestination>,
    deposit: NearToken,
}

#[near(serializers = [borsh])]
#[derive(Clone, Debug, PartialEq, Eq)]
enum PositionState {
    Pending(PendingPosition),
    Active(PositionPermission),
}

#[near(serializers = [json])]
#[derive(Clone, Debug, PartialEq, Eq)]
struct DerivedPublicKeyArgs {
    path: String,
    predecessor: AccountId,
    domain_id: u64,
}

#[near(serializers = [json])]
#[derive(Clone, Debug, PartialEq, Eq)]
struct DerivedKeyCallbackArgs {
    owner_id: AccountId,
    position_id: u64,
}

#[near(serializers = [json])]
#[derive(Clone, Debug, PartialEq, Eq)]
struct SignArgs {
    request: SignRequest,
}

#[near(serializers = [json])]
#[derive(Clone, Debug, PartialEq, Eq)]
struct SignRequest {
    #[serde(rename = "payload_v2")]
    payload: Payload,
    path: String,
    domain_id: u64,
}

#[near(serializers = [json])]
#[derive(Clone, Debug, PartialEq, Eq)]
enum Payload {
    Eddsa(String),
}

#[near(serializers = [json])]
#[derive(Clone, Debug, PartialEq, Eq)]
#[serde(tag = "scheme")]
pub enum SignatureResponse {
    Ed25519 { signature: Vec<u8> },
}

#[near(serializers = [json])]
#[derive(Clone, Debug, PartialEq, Eq)]
struct CallbackArgs {
    owner_id: AccountId,
    position_id: u64,
    destination: WithdrawalDestination,
    amount: U128,
    deadline: String,
    nonce: [u8; 32],
}

#[near(serializers = [json])]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntentPayload {
    pub message: String,
    pub nonce: String,
    pub recipient: AccountId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callback_url: Option<String>,
}

/// Standard NEP-413 signed intent payload, ready for intents execution.
#[near(serializers = [json])]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedIntentPayload {
    pub payload: IntentPayload,
    pub public_key: String,
    pub signature: String,
    pub standard: String,
}

#[near(serializers = [json])]
#[derive(Clone, Debug)]
struct ExecuteIntentsArgs {
    signed: Vec<SignedIntentPayload>,
}

#[near(serializers = [json])]
#[derive(Clone, Debug)]
struct UnsignedIntent {
    signer_id: String,
    deadline: String,
    intents: Vec<WithdrawIntent>,
}

#[near(serializers = [json])]
#[derive(Clone, Debug)]
#[serde(tag = "intent", rename_all = "snake_case")]
enum WithdrawIntent {
    FtWithdraw {
        token: AccountId,
        receiver_id: AccountId,
        amount: String,
        memo: String,
    },
}

#[derive(PanicOnDefault)]
#[near(contract_state)]
pub struct AccountPermissions {
    mpc_signer: AccountId,
    intents_contract: AccountId,
    positions: LookupMap<PositionKey, PositionState>,
    account_positions: LookupMap<AccountId, PositionKey>,
}

#[near]
impl AccountPermissions {
    #[init]
    pub fn new(mpc_signer: AccountId, intents_contract: AccountId) -> Self {
        Self {
            mpc_signer,
            intents_contract,
            positions: LookupMap::new(POSITIONS_PREFIX),
            account_positions: LookupMap::new(ACCOUNTS_PREFIX),
        }
    }

    /// Reserves a stable owner-scoped position path and asks the fixed MPC contract for its key.
    ///
    /// The predecessor must authorize the exact owner, position id, derivation
    /// path, policy key, caller, and destination routes. Duplicate owner/position
    /// ids fail here. Pending proposals do not reserve the implicit account:
    /// reservation happens in `on_derived_key` only after the fixed MPC signer
    /// returns the matching key, so an unverified or failed claim cannot block
    /// another owner's key. The position stays pending until the callback
    /// verifies the derived key, and the owner may retry transient derivation
    /// failures.
    #[payable]
    pub fn create_position(
        &mut self,
        owner_id: AccountId,
        position_id: u64,
        derivation_path: String,
        mpc_public_key: PublicKey,
        authorized_caller: AccountId,
        allowed_destinations: Vec<WithdrawalDestination>,
    ) -> Promise {
        require!(
            env::predecessor_account_id() == owner_id,
            "only the intended position owner may authorize creation"
        );
        require!(
            derivation_path == position_derivation_path(&owner_id, position_id),
            "derivation path does not match the authorized owner and position id"
        );
        let key_bytes = ed25519_key_bytes(&mpc_public_key);
        let implicit_account_id = implicit_account_id(key_bytes);
        let allowed = collect_destinations(&allowed_destinations, false);
        let required = storage_charge(&allowed);
        require!(
            env::attached_deposit() >= required,
            "attached deposit does not cover position storage"
        );
        let key = PositionKey {
            owner_id,
            position_id,
        };
        require!(
            !self.positions.contains_key(&key),
            "position already exists"
        );
        let pending = PendingPosition {
            owner_id: key.owner_id.clone(),
            authorized_caller,
            implicit_account_id,
            mpc_public_key,
            allowed_destinations: allowed,
            deposit: env::attached_deposit(),
        };
        self.positions
            .insert(key.clone(), PositionState::Pending(pending));
        self.request_derived_key(&key)
    }

    /// Confirms a pending position against the fixed MPC signer's returned key.
    ///
    /// The implicit account reservation happens only here, after the returned
    /// key matches the stored policy key. A mismatch or an already-reserved
    /// implicit account removes the pending entry and refunds the full deposit;
    /// successful activation refunds any deposit above the storage charge.
    #[private]
    pub fn on_derived_key(
        &mut self,
        owner_id: AccountId,
        position_id: u64,
        #[callback_result] derived_key: Result<PublicKey, PromiseError>,
    ) -> bool {
        let key = PositionKey {
            owner_id,
            position_id,
        };
        let state = self
            .positions
            .get(&key)
            .cloned()
            .unwrap_or_else(|| env::panic_str("position does not exist"));
        let PositionState::Pending(pending) = state else {
            env::panic_str("position is already active");
        };
        let Ok(derived_key) = derived_key else {
            env::panic_str("MPC key derivation failed");
        };
        if derived_key != pending.mpc_public_key {
            self.positions.remove(&key);
            Promise::new(pending.owner_id)
                .transfer(pending.deposit)
                .detach();
            return false;
        }
        let reserved = self
            .account_positions
            .get(&pending.implicit_account_id)
            .cloned();
        if let Some(existing) = reserved {
            if existing != key {
                self.positions.remove(&key);
                Promise::new(pending.owner_id)
                    .transfer(pending.deposit)
                    .detach();
                return false;
            }
        } else {
            self.account_positions
                .insert(pending.implicit_account_id.clone(), key.clone());
        }
        let excess = pending
            .deposit
            .saturating_sub(storage_charge(&pending.allowed_destinations));
        if excess > NearToken::from_yoctonear(0) {
            Promise::new(pending.owner_id.clone())
                .transfer(excess)
                .detach();
        }
        self.positions.insert(
            key,
            PositionState::Active(PositionPermission {
                owner_id: pending.owner_id,
                authorized_caller: pending.authorized_caller,
                implicit_account_id: pending.implicit_account_id,
                mpc_public_key: pending.mpc_public_key,
                allowed_destinations: pending.allowed_destinations,
                next_nonce: 0,
            }),
        );
        true
    }

    /// Reissues key derivation for a pending position with its stored policy key.
    ///
    /// Only the position owner may retry. Pending claims reserve no implicit
    /// account, so `on_derived_key` still performs the matching-key check and
    /// reservation before activation.
    pub fn retry_derivation(&mut self, owner_id: AccountId, position_id: u64) -> Promise {
        let key = PositionKey {
            owner_id,
            position_id,
        };
        let state = self
            .positions
            .get(&key)
            .cloned()
            .unwrap_or_else(|| env::panic_str("position does not exist"));
        let PositionState::Pending(pending) = state else {
            env::panic_str("position is already active");
        };
        require!(
            env::predecessor_account_id() == pending.owner_id,
            "only the position owner may retry derivation"
        );
        self.request_derived_key(&key)
    }

    fn request_derived_key(&self, key: &PositionKey) -> Promise {
        let derive_args = encode_json(
            &DerivedPublicKeyArgs {
                path: position_derivation_path(&key.owner_id, key.position_id),
                predecessor: env::current_account_id(),
                domain_id: MPC_DOMAIN_ID,
            },
            "failed to encode key derivation request",
        );
        let callback_args = encode_json(
            &DerivedKeyCallbackArgs {
                owner_id: key.owner_id.clone(),
                position_id: key.position_id,
            },
            "failed to encode derivation callback",
        );
        Promise::new(self.mpc_signer.clone())
            .function_call(
                "derived_public_key".to_string(),
                derive_args,
                NearToken::from_yoctonear(0),
                Gas::from_tgas(DERIVE_GAS_TGAS),
            )
            .then(Promise::new(env::current_account_id()).function_call(
                DERIVED_KEY_CALLBACK_METHOD.to_string(),
                callback_args,
                NearToken::from_yoctonear(0),
                Gas::from_tgas(DERIVE_CALLBACK_GAS_TGAS),
            ))
    }

    /// Owners may only remove destinations. Any attempt to expand the set fails closed.
    ///
    /// Removing every destination is intentional and permanent: an empty
    /// allowlist disables withdrawals for this position because routes cannot
    /// be added back.
    pub fn update_position_permissions(
        &mut self,
        owner_id: AccountId,
        position_id: u64,
        allowed_destinations: Vec<WithdrawalDestination>,
    ) -> PositionPermission {
        let key = position_key(&owner_id, position_id);
        let mut permission = self
            .position(&key)
            .unwrap_or_else(|| env::panic_str("position does not exist"));
        require!(
            env::predecessor_account_id() == permission.owner_id,
            "only the position owner may change permissions"
        );
        let replacement = collect_destinations(&allowed_destinations, true);
        require!(
            replacement.is_subset(&permission.allowed_destinations),
            "withdrawal permissions cannot expand"
        );
        if replacement != permission.allowed_destinations {
            permission.allowed_destinations = replacement;
            self.positions
                .insert(key, PositionState::Active(permission.clone()));
        }
        permission
    }

    pub fn get_position(
        &self,
        owner_id: AccountId,
        position_id: u64,
    ) -> Option<PositionPermission> {
        self.position(&position_key(&owner_id, position_id))
    }

    /// Returns the next NEP-413 hash for this position at the current block.
    pub fn withdrawal_intent_hash(
        &self,
        owner_id: AccountId,
        position_id: u64,
        destination: WithdrawalDestination,
        amount: U128,
    ) -> String {
        let permission = self
            .position(&position_key(&owner_id, position_id))
            .unwrap_or_else(|| env::panic_str("position does not exist"));
        let deadline = deadline_for_block();
        let nonce = nonce_for(
            permission.implicit_account_id.as_str(),
            &destination,
            amount.0,
            &deadline,
            permission.next_nonce,
        );
        let hash = intent_hash(
            permission.implicit_account_id.as_str(),
            &destination,
            amount.0,
            &deadline,
            self.intents_contract.as_str(),
            nonce,
        )
        .0;
        hex::encode(hash)
    }

    /// Requests one MPC signature for a withdrawal to a pre-authorized destination.
    ///
    /// Revoking a destination blocks future signing and callback submission but
    /// does not invalidate an MPC signature already visible on chain. After a
    /// failed or unconfirmed withdrawal, wait until the earlier signed intent's
    /// deadline passes before retrying so two intents cannot both execute.
    pub fn sign_withdrawal(
        &mut self,
        owner_id: AccountId,
        position_id: u64,
        destination: WithdrawalDestination,
        amount: U128,
    ) -> Promise {
        let key = position_key(&owner_id, position_id);
        let mut permission = self
            .position(&key)
            .unwrap_or_else(|| env::panic_str("position does not exist"));
        require!(
            env::predecessor_account_id() == permission.authorized_caller,
            "caller is not authorized for this position"
        );
        validate_destination(&destination);
        require!(
            permission.allowed_destinations.contains(&destination),
            "withdrawal destination is not authorized for this position"
        );
        require!(amount.0 > 0, "withdrawal amount must be greater than zero");

        let sequence = permission.next_nonce;
        let Some(next_nonce) = sequence.checked_add(1) else {
            env::panic_str("withdrawal nonce overflow");
        };
        permission.next_nonce = next_nonce;
        self.positions
            .insert(key, PositionState::Active(permission.clone()));

        let deadline = deadline_for_block();
        let nonce = nonce_for(
            permission.implicit_account_id.as_str(),
            &destination,
            amount.0,
            &deadline,
            sequence,
        );
        let (hash, _, _) = intent_hash(
            permission.implicit_account_id.as_str(),
            &destination,
            amount.0,
            &deadline,
            self.intents_contract.as_str(),
            nonce,
        );
        let request = SignArgs {
            request: SignRequest {
                payload: Payload::Eddsa(hex::encode(hash)),
                path: position_derivation_path(&owner_id, position_id),
                domain_id: MPC_DOMAIN_ID,
            },
        };
        let sign_args = encode_json(&request, "failed to encode MPC sign request");
        let callback_args = encode_json(
            &CallbackArgs {
                owner_id,
                position_id,
                destination,
                amount,
                deadline,
                nonce,
            },
            "failed to encode MPC signature callback",
        );
        Promise::new(self.mpc_signer.clone())
            .function_call(
                "sign".to_string(),
                sign_args,
                NearToken::from_yoctonear(1),
                Gas::from_tgas(MPC_SIGN_GAS_TGAS),
            )
            .then(Promise::new(env::current_account_id()).function_call(
                SIGNATURE_CALLBACK_METHOD.to_string(),
                callback_args,
                NearToken::from_yoctonear(0),
                Gas::from_tgas(SIGNATURE_CALLBACK_GAS_TGAS),
            ))
    }

    pub fn verify_signed_intent(
        &self,
        owner_id: AccountId,
        position_id: u64,
        destination: WithdrawalDestination,
        amount: U128,
        deadline: String,
        nonce: [u8; 32],
        response: SignatureResponse,
    ) -> SignedIntentPayload {
        let permission = self
            .position(&position_key(&owner_id, position_id))
            .unwrap_or_else(|| env::panic_str("position does not exist"));
        require!(
            permission.allowed_destinations.contains(&destination),
            "withdrawal destination is not authorized for this position"
        );
        require!(amount.0 > 0, "withdrawal amount must be greater than zero");
        let (hash, message, nonce) = intent_hash(
            permission.implicit_account_id.as_str(),
            &destination,
            amount.0,
            &deadline,
            self.intents_contract.as_str(),
            nonce,
        );
        let SignatureResponse::Ed25519 { signature } = response;
        let signature: [u8; 64] = match signature.try_into() {
            Ok(value) => value,
            Err(_) => env::panic_str("MPC returned a malformed Ed25519 signature"),
        };
        let key_bytes = ed25519_key_bytes(&permission.mpc_public_key);
        require!(
            env::ed25519_verify(&signature, hash, &key_bytes),
            "MPC signature verification failed"
        );

        SignedIntentPayload {
            payload: IntentPayload {
                message,
                nonce: BASE64.encode(nonce),
                recipient: self.intents_contract.clone(),
                callback_url: None,
            },
            public_key: format!("ed25519:{}", bs58::encode(&key_bytes).into_string()),
            signature: format!("ed25519:{}", bs58::encode(signature).into_string()),
            standard: INTENT_STANDARD.to_string(),
        }
    }

    #[private]
    pub fn on_signature(
        &mut self,
        owner_id: AccountId,
        position_id: u64,
        destination: WithdrawalDestination,
        amount: U128,
        deadline: String,
        nonce: [u8; 32],
        #[callback_result] response: Result<SignatureResponse, PromiseError>,
    ) -> Promise {
        let Ok(response) = response else {
            env::panic_str("MPC signing failed");
        };
        let signed = self.verify_signed_intent(
            owner_id,
            position_id,
            destination,
            amount,
            deadline,
            nonce,
            response,
        );
        let args = encode_json(
            &ExecuteIntentsArgs {
                signed: vec![signed],
            },
            "failed to encode intents execution request",
        );
        Promise::new(self.intents_contract.clone()).function_call(
            "execute_intents".to_string(),
            args,
            NearToken::from_yoctonear(0),
            Gas::from_tgas(INTENTS_EXECUTE_GAS_TGAS),
        )
    }

    fn position(&self, key: &PositionKey) -> Option<PositionPermission> {
        match self.positions.get(key) {
            Some(PositionState::Active(permission)) => Some(permission.clone()),
            Some(PositionState::Pending(_)) | None => None,
        }
    }
}

fn position_key(owner_id: &AccountId, position_id: u64) -> PositionKey {
    PositionKey {
        owner_id: owner_id.clone(),
        position_id,
    }
}

fn storage_charge(destinations: &BTreeSet<WithdrawalDestination>) -> NearToken {
    let bytes = destinations
        .iter()
        .fold(STORAGE_BASE_BYTES, |total, destination| {
            total.saturating_add(
                STORAGE_DESTINATION_OVERHEAD
                    .saturating_add(destination.token.as_str().len())
                    .saturating_add(destination.address.len()),
            )
        });
    let Ok(bytes) = u128::try_from(bytes) else {
        env::panic_str("position storage size overflow");
    };
    match env::storage_byte_cost().checked_mul(bytes) {
        Some(cost) => cost,
        None => env::panic_str("position storage cost overflow"),
    }
}

fn ed25519_key_bytes(public_key: &PublicKey) -> [u8; 32] {
    let encoded = public_key.to_string();
    let Some(encoded) = encoded.strip_prefix("ed25519:") else {
        env::panic_str("MPC public key must use Ed25519");
    };
    let Ok(decoded) = bs58::decode(encoded).into_vec() else {
        env::panic_str("MPC public key must use valid Ed25519 base58");
    };
    match decoded.try_into() {
        Ok(bytes) => bytes,
        Err(_) => env::panic_str("MPC public key must use a 32-byte Ed25519 key"),
    }
}

fn implicit_account_id(key_bytes: [u8; 32]) -> AccountId {
    match hex::encode(key_bytes).parse() {
        Ok(value) => value,
        Err(_) => env::panic_str("unable to derive implicit account id"),
    }
}

fn collect_destinations(
    destinations: &[WithdrawalDestination],
    allow_empty: bool,
) -> BTreeSet<WithdrawalDestination> {
    require!(
        allow_empty || !destinations.is_empty(),
        "at least one withdrawal destination is required"
    );
    require!(
        destinations.len() <= MAX_DESTINATIONS,
        "too many withdrawal destinations"
    );
    let mut allowed = BTreeSet::new();
    for destination in destinations {
        validate_destination(destination);
        require!(
            allowed.insert(destination.clone()),
            "duplicate withdrawal destination"
        );
    }
    allowed
}

fn validate_destination(destination: &WithdrawalDestination) {
    require!(
        destination.token.as_str().ends_with(OMFT_TOKEN_SUFFIX),
        "withdrawal token must be an OMFT token contract ending in .omft.near"
    );
    require!(
        !destination.address.is_empty() && destination.address.len() <= MAX_ADDRESS_LEN,
        "invalid withdrawal address"
    );
    require!(
        destination
            .address
            .bytes()
            .all(|byte| byte.is_ascii_graphic()),
        "withdrawal address contains invalid characters"
    );
}

fn position_derivation_path(owner_id: &AccountId, position_id: u64) -> String {
    format!("account-permissions/{owner_id}/{position_id}")
}

fn deadline_for_block() -> String {
    iso8601_utc(env::block_timestamp_ms().saturating_add(SIGNATURE_DEADLINE_MS))
}

fn nonce_for(
    signer_id: &str,
    destination: &WithdrawalDestination,
    amount: u128,
    deadline: &str,
    sequence: u64,
) -> [u8; 32] {
    let amount = amount.to_string();
    digest_parts(
        b"account-permissions/nonce",
        &[
            signer_id.as_bytes(),
            deadline.as_bytes(),
            destination.token.as_str().as_bytes(),
            destination.address.as_bytes(),
            amount.as_bytes(),
            &sequence.to_le_bytes(),
        ],
    )
}

fn intent_hash(
    signer_id: &str,
    destination: &WithdrawalDestination,
    amount: u128,
    deadline: &str,
    recipient: &str,
    nonce: [u8; 32],
) -> ([u8; 32], String, [u8; 32]) {
    let amount = amount.to_string();
    let intent = UnsignedIntent {
        signer_id: signer_id.to_string(),
        deadline: deadline.to_string(),
        intents: vec![WithdrawIntent::FtWithdraw {
            token: destination.token.clone(),
            receiver_id: destination.token.clone(),
            amount: amount.clone(),
            memo: format!("{WITHDRAWAL_MEMO_PREFIX}{}", destination.address),
        }],
    };
    let message = near_sdk::serde_json::to_string(&intent)
        .unwrap_or_else(|_| env::panic_str("failed to encode withdrawal intent"));
    let hash = nep413_hash(&message, nonce, recipient);
    (hash, message, nonce)
}

fn nep413_hash(message: &str, nonce: [u8; 32], recipient: &str) -> [u8; 32] {
    // NEP-413 Borsh preimage: (OFFCHAIN_PREFIX_TAG, PayloadWrapper).
    let mut encoded = Vec::new();
    encoded.extend_from_slice(&OFFCHAIN_PREFIX_TAG.to_le_bytes());
    push_borsh_string(&mut encoded, message);
    encoded.extend_from_slice(&nonce);
    push_borsh_string(&mut encoded, recipient);
    encoded.push(0); // callback_url: Option<String>::None

    Sha256::digest(&encoded).into()
}

fn push_borsh_string(encoded: &mut Vec<u8>, value: &str) {
    let Ok(len) = u32::try_from(value.len()) else {
        env::panic_str("encoded intent field exceeds u32");
    };
    encoded.extend_from_slice(&len.to_le_bytes());
    encoded.extend_from_slice(value.as_bytes());
}

fn digest_parts(domain: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(domain);
    for part in parts {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part);
    }
    hasher.finalize().into()
}

fn encode_json<T: Serialize>(value: &T, error: &str) -> Vec<u8> {
    match near_sdk::serde_json::to_vec(value) {
        Ok(value) => value,
        Err(_) => env::panic_str(error),
    }
}

#[allow(clippy::too_many_lines)]
fn iso8601_utc(timestamp_ms: u64) -> String {
    let seconds = timestamp_ms / 1_000;
    let milliseconds = timestamp_ms % 1_000;
    let days = seconds / 86_400;
    let day_seconds = seconds % 86_400;
    let hour = day_seconds / 3_600;
    let minute = (day_seconds % 3_600) / 60;
    let second = day_seconds % 60;

    let civil_days = days + 719_468;
    let era = civil_days / 146_097;
    let day_of_era = civil_days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    let year = if month <= 2 { year + 1 } else { year };

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{milliseconds:03}Z")
}
