//! Per-position destination permissions for MPC-signed implicit-account withdrawals.
//!
//! A position binds one Ed25519 implicit account, one withdrawal caller, and one
//! exact set of `(token, destination address)` routes. Creation is the only point
//! where destinations enter the policy; the owner may later remove routes but may
//! never add one, replace the caller, or rotate the bound key. Every signing
//! request checks the caller and route before asking the fixed MPC signer for the
//! position path, and the callback verifies the returned Ed25519 signature against
//! the bound key before submitting the NEP-413 intent to the fixed intents contract.

// `#[near]` method arguments arrive by value even when only read.
#![allow(clippy::needless_pass_by_value)]

use std::collections::{BTreeMap, BTreeSet};

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use ed25519_dalek::{Signature, VerifyingKey};
use near_sdk::{
    env, json_types::U128, near, require, serde::Serialize, AccountId, Gas, NearToken,
    PanicOnDefault, Promise, PublicKey,
};
use sha2::{Digest, Sha256};

const OFFCHAIN_PREFIX_TAG: u32 = 2_147_484_061;
const STORAGE_BASE_BYTES: usize = 1_024;
const STORAGE_DESTINATION_OVERHEAD: usize = 64;
const MAX_DESTINATIONS: usize = 32;
const MAX_PART_LEN: usize = 256;
const MPC_DOMAIN_ID: u64 = 1;
const MPC_SIGN_GAS_TGAS: u64 = 50;
const SIGNATURE_CALLBACK_GAS_TGAS: u64 = 40;
const INTENTS_EXECUTE_GAS_TGAS: u64 = 30;
const SIGNATURE_CALLBACK_METHOD: &str = "on_signature";
const INTENT_STANDARD: &str = "nep413";
const WITHDRAWAL_MEMO_PREFIX: &str = "WITHDRAW_TO:";
const SIGNATURE_DEADLINE_MS: u64 = 5 * 60 * 1_000;

/// One externally held destination that a position permits.
///
/// The token identifies the chain-specific asset, and address is copied verbatim
/// into the intent's WITHDRAW_TO memo.
#[near(serializers = [borsh, json])]
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct WithdrawalDestination {
    pub token: String,
    pub address: String,
}

/// Immutable account permissions for one MPC-derived implicit account.
#[near(serializers = [borsh, json])]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PositionPermission {
    pub owner_id: AccountId,
    pub authorized_caller: AccountId,
    pub implicit_account_id: AccountId,
    pub mpc_public_key: PublicKey,
    pub allowed_destinations: BTreeSet<WithdrawalDestination>,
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
    Eddsa(#[serde(with = "hex::serde")] Vec<u8>),
}

#[near(serializers = [json])]
#[serde(tag = "scheme")]
#[derive(Debug)]
pub enum SignatureResponse {
    Ed25519 { signature: Vec<u8> },
}

#[near(serializers = [json])]
#[derive(Clone, Debug, PartialEq, Eq)]
struct ExecuteIntentsArgs {
    signed: Vec<SignedIntentPayload>,
}

#[near(serializers = [json])]
#[derive(Clone, Debug, PartialEq, Eq)]
struct CallbackArgs {
    position_id: u64,
    destination: WithdrawalDestination,
    amount: U128,
    deadline: String,
}

#[near(serializers = [json])]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IntentPayload {
    pub message: String,
    pub nonce: String,
    pub recipient: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callback_url: Option<String>,
}

/// Standard NEP-413 signed intent payload, ready for intents.near execution.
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
        token: String,
        receiver_id: String,
        amount: String,
        memo: String,
    },
}

#[derive(PanicOnDefault)]
#[near(contract_state)]
pub struct AccountPermissions {
    mpc_signer: AccountId,
    intents_contract: AccountId,
    positions: BTreeMap<u64, PositionPermission>,
    account_positions: BTreeMap<AccountId, u64>,
    next_position_id: u64,
}

#[near]
impl AccountPermissions {
    #[init]
    pub fn new(mpc_signer: AccountId, intents_contract: AccountId) -> Self {
        Self {
            mpc_signer,
            intents_contract,
            positions: BTreeMap::new(),
            account_positions: BTreeMap::new(),
            next_position_id: 0,
        }
    }

    /// Creates a write-once permission boundary for a new MPC-derived account.
    ///
    /// Only the owner may later remove destinations. Neither the owner nor the
    /// authorized caller can replace the account key, derivation path, caller,
    /// or add destinations after creation.
    #[payable]
    pub fn create_position(
        &mut self,
        mpc_public_key: PublicKey,
        authorized_caller: AccountId,
        allowed_destinations: Vec<WithdrawalDestination>,
    ) -> u64 {
        let key_bytes = ed25519_key_bytes(&mpc_public_key);
        let implicit_account_id: AccountId = match hex::encode(key_bytes).parse() {
            Ok(value) => value,
            Err(_) => env::panic_str("unable to derive implicit account id"),
        };

        let allowed = collect_destinations(&allowed_destinations, false);
        let required = storage_charge(&allowed);
        require!(
            env::attached_deposit() >= required,
            "attached deposit does not cover position storage"
        );
        require!(
            !self.account_positions.contains_key(&implicit_account_id),
            "implicit account already has a position"
        );
        let position_id = self.next_position_id;
        let Some(next_position_id) = position_id.checked_add(1) else {
            env::panic_str("position id overflow");
        };

        self.account_positions
            .insert(implicit_account_id.clone(), position_id);
        let permission = PositionPermission {
            owner_id: env::predecessor_account_id(),
            authorized_caller,
            implicit_account_id,
            mpc_public_key,
            allowed_destinations: allowed,
        };

        self.positions.insert(position_id, permission);
        self.next_position_id = next_position_id;
        position_id
    }

    /// Owners may only remove destinations. Any attempt to expand the set,
    /// replace the caller, or rotate the bound MPC key fails closed.
    pub fn update_position_permissions(
        &mut self,
        position_id: u64,
        allowed_destinations: Vec<WithdrawalDestination>,
    ) -> PositionPermission {
        let mut permission = self
            .position(position_id)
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
            self.positions.insert(position_id, permission.clone());
        }
        permission
    }

    pub fn get_position(&self, position_id: u64) -> Option<PositionPermission> {
        self.positions.get(&position_id).cloned()
    }

    /// Returns the NEP-413 hash this position would authorize at the current block timestamp.
    pub fn withdrawal_intent_hash(
        &self,
        position_id: u64,
        destination: WithdrawalDestination,
        amount: U128,
    ) -> String {
        let permission = self
            .position(position_id)
            .unwrap_or_else(|| env::panic_str("position does not exist"));
        let deadline = deadline_for_block();
        let hash = intent_hash(
            permission.implicit_account_id.as_str(),
            &destination,
            amount.0,
            &deadline,
            self.intents_contract.as_str(),
        )
        .0;
        hex::encode(hash)
    }

    /// Requests one MPC signature for a withdrawal to a pre-authorized destination.
    ///
    /// The contract never exposes its own account key. The MPC derivation path is
    /// fixed from the position id, and the callback verifies the signature against
    /// the Ed25519 key bound when the position was created.
    pub fn sign_withdrawal(
        &self,
        position_id: u64,
        destination: WithdrawalDestination,
        amount: U128,
    ) -> Promise {
        let permission = self
            .position(position_id)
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

        let deadline = deadline_for_block();
        let (hash, _, _) = intent_hash(
            permission.implicit_account_id.as_str(),
            &destination,
            amount.0,
            &deadline,
            self.intents_contract.as_str(),
        );
        let request = SignArgs {
            request: SignRequest {
                payload: Payload::Eddsa(hash.to_vec()),
                path: derivation_path(position_id),
                domain_id: MPC_DOMAIN_ID,
            },
        };
        let sign_args = encode_json(&request, "failed to encode MPC sign request");
        let callback_args = encode_json(
            &CallbackArgs {
                position_id,
                destination,
                amount,
                deadline,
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
        position_id: u64,
        destination: WithdrawalDestination,
        amount: U128,
        deadline: String,
        response: SignatureResponse,
    ) -> SignedIntentPayload {
        let permission = self
            .position(position_id)
            .unwrap_or_else(|| env::panic_str("position does not exist"));
        require!(
            permission.allowed_destinations.contains(&destination),
            "withdrawal destination is not authorized for this position"
        );

        let (hash, message, nonce) = intent_hash(
            permission.implicit_account_id.as_str(),
            &destination,
            amount.0,
            &deadline,
            self.intents_contract.as_str(),
        );
        let SignatureResponse::Ed25519 { signature } = response;
        let signature: [u8; 64] = match signature.try_into() {
            Ok(value) => value,
            Err(_) => env::panic_str("MPC returned a malformed Ed25519 signature"),
        };
        let signature = Signature::from_bytes(&signature);
        let key_bytes = ed25519_key_bytes(&permission.mpc_public_key);
        let verifying_key = VerifyingKey::from_bytes(&key_bytes)
            .unwrap_or_else(|_| env::panic_str("stored MPC public key is invalid"));
        verifying_key
            .verify_strict(&hash, &signature)
            .unwrap_or_else(|_| env::panic_str("MPC signature verification failed"));

        SignedIntentPayload {
            payload: IntentPayload {
                message,
                nonce: BASE64.encode(nonce),
                recipient: self.intents_contract.to_string(),
                callback_url: None,
            },
            public_key: format!("ed25519:{}", bs58::encode(&key_bytes).into_string()),
            signature: format!(
                "ed25519:{}",
                bs58::encode(signature.to_bytes()).into_string()
            ),
            standard: INTENT_STANDARD.to_string(),
        }
    }

    #[private]
    pub fn on_signature(
        &mut self,
        position_id: u64,
        destination: WithdrawalDestination,
        amount: U128,
        deadline: String,
        response: SignatureResponse,
    ) -> Promise {
        let signed =
            self.verify_signed_intent(position_id, destination, amount, deadline, response);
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

    fn position(&self, position_id: u64) -> Option<PositionPermission> {
        self.positions.get(&position_id).cloned()
    }
}

fn storage_charge(destinations: &BTreeSet<WithdrawalDestination>) -> NearToken {
    let bytes = destinations
        .iter()
        .fold(STORAGE_BASE_BYTES, |total, destination| {
            total.saturating_add(
                STORAGE_DESTINATION_OVERHEAD
                    .saturating_add(destination.token.len())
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
        !destination.token.is_empty() && destination.token.len() <= MAX_PART_LEN,
        "invalid withdrawal token"
    );
    require!(
        !destination.address.is_empty() && destination.address.len() <= MAX_PART_LEN,
        "invalid withdrawal address"
    );
    require!(
        destination
            .token
            .bytes()
            .all(|byte| byte.is_ascii_graphic()),
        "withdrawal token contains invalid characters"
    );
    require!(
        destination
            .address
            .bytes()
            .all(|byte| byte.is_ascii_graphic()),
        "withdrawal address contains invalid characters"
    );
}

fn derivation_path(position_id: u64) -> String {
    format!("account-permissions/{position_id}")
}

fn deadline_for_block() -> String {
    iso8601_utc(env::block_timestamp_ms().saturating_add(SIGNATURE_DEADLINE_MS))
}

fn intent_hash(
    signer_id: &str,
    destination: &WithdrawalDestination,
    amount: u128,
    deadline: &str,
    recipient: &str,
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
    let nonce = digest_parts(
        b"account-permissions/nonce",
        &[
            signer_id.as_bytes(),
            deadline.as_bytes(),
            destination.token.as_bytes(),
            destination.address.as_bytes(),
            amount.as_bytes(),
        ],
    );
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

    let digest = Sha256::digest(&encoded);
    let mut hash = [0_u8; 32];
    hash.copy_from_slice(&digest);
    hash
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
    let digest = hasher.finalize();
    let mut output = [0_u8; 32];
    output.copy_from_slice(&digest);
    output
}

fn encode_json<T: Serialize>(value: &T, error: &str) -> Vec<u8> {
    match near_sdk::serde_json::to_vec(value) {
        Ok(value) => value,
        Err(_) => env::panic_str(error),
    }
}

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
