#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;
use std::panic::{catch_unwind, AssertUnwindSafe};

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use ed25519_dalek::{Signature, Signer as _, SigningKey, VerifyingKey};
use near_sdk::{
    json_types::U128,
    mock::{MockAction, Receipt},
    test_utils::{get_created_receipts, VMContextBuilder},
    testing_env, AccountId, CurveType, Gas, NearToken, PromiseError, PublicKey,
};
use sha2::{Digest, Sha256};
use templar_account_permissions_contract::{
    AccountPermissions, SignatureResponse, SignedIntentPayload, WithdrawalDestination,
};

const CONTRACT_ID: &str = "permissions.near";
const OWNER_ID: &str = "owner.near";
const OTHER_OWNER_ID: &str = "other-owner.near";
const ATTACKER_ID: &str = "attacker.near";
const CUSTODIAN_ID: &str = "custodian.near";
const TOKEN_ID: &str = "eth-0xa0b86991c6218b36c1d19d4a2e9eb0ce3606eb48.omft.near";
const UNSUPPORTED_TOKEN_ID: &str = "usdc.near";
const AUTHORIZED_ADDRESS: &str = "0x1111111111111111111111111111111111111111";
const UNAUTHORIZED_ADDRESS: &str = "0x2222222222222222222222222222222222222222";
const BLOCK_MS: u64 = 1_700_000_000_000;
const DEADLINE: &str = "2023-11-14T22:18:20.000Z";
const SIGNATURE_CALLBACK_GAS_TGAS: u64 = 80;
const INTENTS_EXECUTE_GAS_TGAS: u64 = 40;

fn account(id: &str) -> AccountId {
    id.parse().unwrap()
}

fn builder(predecessor: &str, block_ms: u64, deposit: NearToken) -> VMContextBuilder {
    let mut builder = VMContextBuilder::new();
    builder
        .current_account_id(account(CONTRACT_ID))
        .predecessor_account_id(account(predecessor))
        .block_timestamp(block_ms * 1_000_000)
        .attached_deposit(deposit)
        .account_balance(NearToken::from_near(10));
    builder
}

fn context(predecessor: &str, block_ms: u64, deposit: NearToken) {
    testing_env!(builder(predecessor, block_ms, deposit).build());
}

fn context_with_gas(predecessor: &str, block_ms: u64, deposit: NearToken, gas: Gas) {
    testing_env!(builder(predecessor, block_ms, deposit)
        .prepaid_gas(gas)
        .build());
}

fn destination_with_token(token: &str, address: &str) -> WithdrawalDestination {
    WithdrawalDestination {
        token: account(token),
        address: address.to_string(),
    }
}

fn destination(address: &str) -> WithdrawalDestination {
    destination_with_token(TOKEN_ID, address)
}

fn storage_charge_for(destinations: &[WithdrawalDestination]) -> NearToken {
    let bytes = destinations.iter().fold(1_024usize, |total, destination| {
        total.saturating_add(
            64usize
                .saturating_add(destination.token.as_str().len())
                .saturating_add(destination.address.len()),
        )
    });
    near_sdk::env::storage_byte_cost()
        .checked_mul(bytes as u128)
        .unwrap()
}

fn path_for(owner: &str, position_id: u64) -> String {
    format!("account-permissions/{owner}/{position_id}")
}

fn signing_key_for(owner: &str, position_id: u64) -> SigningKey {
    let mut hasher = Sha256::new();
    hasher.update(CONTRACT_ID.as_bytes());
    hasher.update(b",");
    hasher.update(path_for(owner, position_id).as_bytes());
    hasher.update(1_u64.to_le_bytes());
    SigningKey::from_bytes(&hasher.finalize().into())
}

fn public_key_for(signing_key: &SigningKey) -> PublicKey {
    PublicKey::from_parts(
        CurveType::ED25519,
        signing_key.verifying_key().to_bytes().to_vec(),
    )
    .unwrap()
}

fn create_position(
    contract: &mut AccountPermissions,
    owner: &str,
    position_id: u64,
    mpc_public_key: PublicKey,
    authorized_caller: &str,
    allowed_destinations: Vec<WithdrawalDestination>,
) {
    let _ = contract.create_position(
        account(owner),
        position_id,
        path_for(owner, position_id),
        mpc_public_key,
        account(authorized_caller),
        allowed_destinations,
    );
}

struct Fixture {
    contract: AccountPermissions,
    position_id: u64,
    signing_key: SigningKey,
}

fn fixture() -> Fixture {
    let signing_key = signing_key_for(OWNER_ID, 0);
    let public_key = public_key_for(&signing_key);
    context(OWNER_ID, BLOCK_MS, NearToken::from_near(1));
    let mut contract = AccountPermissions::new(account("v1.signer"), account("intents.near"));
    create_position(
        &mut contract,
        OWNER_ID,
        0,
        public_key.clone(),
        CUSTODIAN_ID,
        vec![
            destination(AUTHORIZED_ADDRESS),
            destination(UNAUTHORIZED_ADDRESS),
        ],
    );
    context(CONTRACT_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    assert!(contract.on_derived_key(account(OWNER_ID), 0, Ok(public_key)));
    Fixture {
        contract,
        position_id: 0,
        signing_key,
    }
}

fn panic_message(error: &(dyn std::any::Any + Send)) -> String {
    if let Some(message) = error.downcast_ref::<String>() {
        message.clone()
    } else if let Some(message) = error.downcast_ref::<&str>() {
        (*message).to_string()
    } else {
        "non-string panic".to_string()
    }
}

fn function_call(receipt: &Receipt) -> (&AccountId, &[u8], &[u8], NearToken, Gas) {
    assert_eq!(receipt.actions.len(), 1, "one action per receipt");
    let MockAction::FunctionCallWeight {
        method_name,
        args,
        attached_deposit,
        prepaid_gas,
        ..
    } = &receipt.actions[0]
    else {
        panic!("receipt action is not a function call");
    };
    (
        &receipt.receiver_id,
        method_name,
        args,
        *attached_deposit,
        *prepaid_gas,
    )
}

fn has_refund_receipt(receiver: &str, amount: NearToken) -> bool {
    get_created_receipts().iter().any(|receipt| {
        receipt.receiver_id == account(receiver)
            && receipt.actions.iter().any(|action| {
                matches!(
                    action,
                    MockAction::Transfer { deposit, .. } if *deposit == amount
                )
            })
    })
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

fn nonce_for(
    owner: &str,
    position_id: u64,
    address: &str,
    amount: u128,
    sequence: u64,
) -> [u8; 32] {
    let implicit = hex::encode(
        signing_key_for(owner, position_id)
            .verifying_key()
            .to_bytes(),
    );
    digest_parts(
        b"account-permissions/nonce",
        &[
            implicit.as_bytes(),
            DEADLINE.as_bytes(),
            TOKEN_ID.as_bytes(),
            address.as_bytes(),
            amount.to_string().as_bytes(),
            &sequence.to_le_bytes(),
        ],
    )
}

#[test]
fn malformed_token_is_rejected_at_deserialization() {
    let malformed = near_sdk::serde_json::json!({
        "token": "nep141:usdc.near",
        "address": AUTHORIZED_ADDRESS,
    });
    assert!(near_sdk::serde_json::from_value::<WithdrawalDestination>(malformed).is_err());
}

#[test]
fn only_omft_token_contracts_are_eligible() {
    let signing_key = signing_key_for(OWNER_ID, 0);
    let public_key = public_key_for(&signing_key);
    context(OWNER_ID, BLOCK_MS, NearToken::from_near(1));
    let mut contract = AccountPermissions::new(account("v1.signer"), account("intents.near"));
    for token in [UNSUPPORTED_TOKEN_ID, "omft.near"] {
        let error = catch_unwind(AssertUnwindSafe(|| {
            let _ = contract.create_position(
                account(OWNER_ID),
                0,
                path_for(OWNER_ID, 0),
                public_key.clone(),
                account(CUSTODIAN_ID),
                vec![destination_with_token(token, AUTHORIZED_ADDRESS)],
            );
        }))
        .expect_err("creation must reject tokens outside the OMFT allowlist");
        assert!(panic_message(error.as_ref()).contains("OMFT token contract"));
        assert_eq!(contract.get_position(account(OWNER_ID), 0), None);
    }

    let mut fixture = fixture();
    let original = fixture
        .contract
        .get_position(account(OWNER_ID), fixture.position_id)
        .unwrap();
    context(OWNER_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let error = catch_unwind(AssertUnwindSafe(|| {
        let _ = fixture.contract.update_position_permissions(
            account(OWNER_ID),
            fixture.position_id,
            vec![destination_with_token(
                UNSUPPORTED_TOKEN_ID,
                UNAUTHORIZED_ADDRESS,
            )],
        );
    }))
    .expect_err("narrowing must reject unsupported tokens");
    assert!(panic_message(error.as_ref()).contains("OMFT token contract"));
    assert_eq!(
        fixture
            .contract
            .get_position(account(OWNER_ID), fixture.position_id)
            .unwrap(),
        original
    );
}

#[test]
fn successful_activation_refunds_deposit_excess() {
    let signing_key = signing_key_for(OWNER_ID, 0);
    let public_key = public_key_for(&signing_key);
    let destinations = vec![destination(AUTHORIZED_ADDRESS)];
    context(OWNER_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let required = storage_charge_for(&destinations);
    let excess = NearToken::from_yoctonear(12_345);
    let deposit = NearToken::from_yoctonear(required.as_yoctonear() + excess.as_yoctonear());
    context(OWNER_ID, BLOCK_MS, deposit);
    let mut contract = AccountPermissions::new(account("v1.signer"), account("intents.near"));
    create_position(
        &mut contract,
        OWNER_ID,
        0,
        public_key.clone(),
        CUSTODIAN_ID,
        destinations,
    );
    context(CONTRACT_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    assert!(contract.on_derived_key(account(OWNER_ID), 0, Ok(public_key)));
    assert!(contract.get_position(account(OWNER_ID), 0).is_some());
    assert!(has_refund_receipt(OWNER_ID, excess));
}

#[test]
fn position_creation_requests_path_bound_derivation_and_callback() {
    let signing_key = signing_key_for(OWNER_ID, 0);
    let public_key = public_key_for(&signing_key);
    context(OWNER_ID, BLOCK_MS, NearToken::from_near(1));
    let mut contract = AccountPermissions::new(account("v1.signer"), account("intents.near"));
    create_position(
        &mut contract,
        OWNER_ID,
        0,
        public_key,
        CUSTODIAN_ID,
        vec![destination(AUTHORIZED_ADDRESS)],
    );

    let receipts = get_created_receipts();
    assert_eq!(receipts.len(), 2);
    assert!(receipts[0].receipt_indices.is_empty());
    assert_eq!(&receipts[1].receipt_indices, &[0]);

    let (target, method, args, deposit, gas) = function_call(&receipts[0]);
    assert_eq!(target, &account("v1.signer"));
    assert_eq!(method, b"derived_public_key".as_slice());
    assert_eq!(deposit, NearToken::from_yoctonear(0));
    assert_eq!(gas, Gas::from_tgas(20));
    assert_eq!(
        near_sdk::serde_json::from_slice::<near_sdk::serde_json::Value>(args).unwrap(),
        near_sdk::serde_json::json!({
            "path": path_for(OWNER_ID, 0),
            "predecessor": CONTRACT_ID,
            "domain_id": 1,
        })
    );

    let (target, method, args, deposit, gas) = function_call(&receipts[1]);
    assert_eq!(target, &account(CONTRACT_ID));
    assert_eq!(method, b"on_derived_key".as_slice());
    assert_eq!(deposit, NearToken::from_yoctonear(0));
    assert_eq!(gas, Gas::from_tgas(20));
    assert_eq!(
        near_sdk::serde_json::from_slice::<near_sdk::serde_json::Value>(args).unwrap(),
        near_sdk::serde_json::json!({
            "owner_id": OWNER_ID,
            "position_id": 0,
        })
    );
    assert_eq!(contract.get_position(account(OWNER_ID), 0), None);
}

#[test]
fn pre_funded_first_claim_is_rejected_without_blocking_owner() {
    let victim_key = signing_key_for(OWNER_ID, 0);
    let victim_public = public_key_for(&victim_key);
    let attacker_key = signing_key_for(ATTACKER_ID, 0);
    let attacker_public = public_key_for(&attacker_key);
    context(ATTACKER_ID, BLOCK_MS, NearToken::from_near(1));
    let mut contract = AccountPermissions::new(account("v1.signer"), account("intents.near"));

    let spoofed_owner = catch_unwind(AssertUnwindSafe(|| {
        let _ = contract.create_position(
            account(OWNER_ID),
            0,
            path_for(OWNER_ID, 0),
            victim_public.clone(),
            account(CUSTODIAN_ID),
            vec![destination(AUTHORIZED_ADDRESS)],
        );
    }))
    .expect_err("an attacker cannot authorize creation as another owner");
    assert!(panic_message(spoofed_owner.as_ref()).contains("only the intended position owner"));

    let spoofed_path = catch_unwind(AssertUnwindSafe(|| {
        let _ = contract.create_position(
            account(ATTACKER_ID),
            0,
            path_for(OWNER_ID, 0),
            victim_public.clone(),
            account(CUSTODIAN_ID),
            vec![destination(AUTHORIZED_ADDRESS)],
        );
    }))
    .expect_err("an attacker cannot authorize another owner's path");
    assert!(panic_message(spoofed_path.as_ref()).contains("derivation path does not match"));

    create_position(
        &mut contract,
        ATTACKER_ID,
        0,
        victim_public.clone(),
        CUSTODIAN_ID,
        vec![destination(AUTHORIZED_ADDRESS)],
    );
    context(CONTRACT_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    assert!(!contract.on_derived_key(account(ATTACKER_ID), 0, Ok(attacker_public)));
    assert_eq!(contract.get_position(account(ATTACKER_ID), 0), None);
    assert!(has_refund_receipt(ATTACKER_ID, NearToken::from_near(1)));

    context(OWNER_ID, BLOCK_MS, NearToken::from_near(1));
    create_position(
        &mut contract,
        OWNER_ID,
        0,
        victim_public.clone(),
        CUSTODIAN_ID,
        vec![destination(AUTHORIZED_ADDRESS)],
    );
    context(CONTRACT_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    assert!(contract.on_derived_key(account(OWNER_ID), 0, Ok(victim_public)));
    assert!(contract.get_position(account(OWNER_ID), 0).is_some());
}

#[test]
fn unverified_claim_does_not_block_owner_when_derivation_fails() {
    let victim_key = signing_key_for(OWNER_ID, 0);
    let victim_public = public_key_for(&victim_key);
    let attacker_public = public_key_for(&signing_key_for(ATTACKER_ID, 0));
    context(ATTACKER_ID, BLOCK_MS, NearToken::from_near(1));
    let mut contract = AccountPermissions::new(account("v1.signer"), account("intents.near"));
    create_position(
        &mut contract,
        ATTACKER_ID,
        0,
        victim_public.clone(),
        CUSTODIAN_ID,
        vec![destination(AUTHORIZED_ADDRESS)],
    );

    context(CONTRACT_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let derivation_failure = catch_unwind(AssertUnwindSafe(|| {
        let _ = contract.on_derived_key(account(ATTACKER_ID), 0, Err(PromiseError::Failed));
    }))
    .expect_err("a failed derivation leaves the attacker pending");
    assert!(panic_message(derivation_failure.as_ref()).contains("MPC key derivation failed"));

    context(OWNER_ID, BLOCK_MS, NearToken::from_near(1));
    create_position(
        &mut contract,
        OWNER_ID,
        0,
        victim_public.clone(),
        CUSTODIAN_ID,
        vec![destination(AUTHORIZED_ADDRESS)],
    );
    context(CONTRACT_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    assert!(contract.on_derived_key(account(OWNER_ID), 0, Ok(victim_public.clone())));
    assert!(contract.get_position(account(OWNER_ID), 0).is_some());

    context(ATTACKER_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let _ = contract.retry_derivation(account(ATTACKER_ID), 0);
    context(CONTRACT_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    assert!(!contract.on_derived_key(account(ATTACKER_ID), 0, Ok(attacker_public)));
    assert_eq!(contract.get_position(account(ATTACKER_ID), 0), None);
    assert!(has_refund_receipt(ATTACKER_ID, NearToken::from_near(1)));
    assert!(contract.get_position(account(OWNER_ID), 0).is_some());
}

#[test]
fn duplicate_pending_claims_do_not_reserve_until_confirmation() {
    let signing_key = signing_key_for(OWNER_ID, 0);
    let public_key = public_key_for(&signing_key);
    context(OWNER_ID, BLOCK_MS, NearToken::from_near(1));
    let mut contract = AccountPermissions::new(account("v1.signer"), account("intents.near"));
    create_position(
        &mut contract,
        OWNER_ID,
        0,
        public_key.clone(),
        CUSTODIAN_ID,
        vec![destination(AUTHORIZED_ADDRESS)],
    );

    context(OTHER_OWNER_ID, BLOCK_MS, NearToken::from_near(1));
    create_position(
        &mut contract,
        OTHER_OWNER_ID,
        0,
        public_key.clone(),
        CUSTODIAN_ID,
        vec![destination(UNAUTHORIZED_ADDRESS)],
    );
    assert_eq!(contract.get_position(account(OTHER_OWNER_ID), 0), None);

    context(OWNER_ID, BLOCK_MS, NearToken::from_near(1));
    let duplicate_position = catch_unwind(AssertUnwindSafe(|| {
        let _ = contract.create_position(
            account(OWNER_ID),
            0,
            path_for(OWNER_ID, 0),
            public_key.clone(),
            account(CUSTODIAN_ID),
            vec![destination(AUTHORIZED_ADDRESS)],
        );
    }))
    .expect_err("a duplicate owner position id must fail immediately");
    assert!(panic_message(duplicate_position.as_ref()).contains("position already exists"));

    context(CONTRACT_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    assert!(contract.on_derived_key(account(OWNER_ID), 0, Ok(public_key.clone())));
    context(CONTRACT_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    assert!(!contract.on_derived_key(account(OTHER_OWNER_ID), 0, Ok(public_key)));
    assert_eq!(contract.get_position(account(OTHER_OWNER_ID), 0), None);
    assert!(has_refund_receipt(OTHER_OWNER_ID, NearToken::from_near(1)));
    assert!(contract.get_position(account(OWNER_ID), 0).is_some());
}

#[test]
fn wrong_path_derivation_key_cannot_activate_position() {
    let expected_key = signing_key_for(OWNER_ID, 0);
    let expected_public = public_key_for(&expected_key);
    let wrong_path_public = public_key_for(&signing_key_for(OWNER_ID, 1));
    context(OWNER_ID, BLOCK_MS, NearToken::from_near(1));
    let mut contract = AccountPermissions::new(account("v1.signer"), account("intents.near"));
    create_position(
        &mut contract,
        OWNER_ID,
        0,
        expected_public.clone(),
        CUSTODIAN_ID,
        vec![destination(AUTHORIZED_ADDRESS)],
    );

    context(CONTRACT_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    assert!(!contract.on_derived_key(account(OWNER_ID), 0, Ok(wrong_path_public)));
    assert_eq!(contract.get_position(account(OWNER_ID), 0), None);
    assert!(has_refund_receipt(OWNER_ID, NearToken::from_near(1)));

    context(OWNER_ID, BLOCK_MS, NearToken::from_near(1));
    create_position(
        &mut contract,
        OWNER_ID,
        0,
        expected_public.clone(),
        CUSTODIAN_ID,
        vec![destination(AUTHORIZED_ADDRESS)],
    );
    context(CONTRACT_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    assert!(contract.on_derived_key(account(OWNER_ID), 0, Ok(expected_public)));
    assert!(contract.get_position(account(OWNER_ID), 0).is_some());
}

#[test]
fn self_owned_key_cannot_activate_position() {
    let self_owned_key = SigningKey::from_bytes(&[9_u8; 32]);
    let self_owned_public = public_key_for(&self_owned_key);
    let actual_derived_public = public_key_for(&signing_key_for(OWNER_ID, 0));
    context(OWNER_ID, BLOCK_MS, NearToken::from_near(1));
    let mut contract = AccountPermissions::new(account("v1.signer"), account("intents.near"));
    create_position(
        &mut contract,
        OWNER_ID,
        0,
        self_owned_public,
        CUSTODIAN_ID,
        vec![destination(AUTHORIZED_ADDRESS)],
    );

    context(CONTRACT_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    assert!(!contract.on_derived_key(account(OWNER_ID), 0, Ok(actual_derived_public)));
    assert_eq!(contract.get_position(account(OWNER_ID), 0), None);
    let error = catch_unwind(AssertUnwindSafe(|| {
        let _ = contract.verify_signed_intent(
            account(OWNER_ID),
            0,
            destination(AUTHORIZED_ADDRESS),
            U128(1),
            DEADLINE.to_string(),
            nonce_for(OWNER_ID, 0, AUTHORIZED_ADDRESS, 1, 0),
            SignatureResponse::Ed25519 {
                signature: vec![0_u8; 64],
            },
        );
    }))
    .expect_err("a self-owned key must not become an accepted policy");
    assert!(panic_message(error.as_ref()).contains("position does not exist"));
}

#[test]
fn failed_derivation_is_retryable_by_owner_only() {
    let signing_key = signing_key_for(OWNER_ID, 0);
    let public_key = public_key_for(&signing_key);
    context(OWNER_ID, BLOCK_MS, NearToken::from_near(1));
    let mut contract = AccountPermissions::new(account("v1.signer"), account("intents.near"));
    create_position(
        &mut contract,
        OWNER_ID,
        0,
        public_key.clone(),
        CUSTODIAN_ID,
        vec![destination(AUTHORIZED_ADDRESS)],
    );

    context(CONTRACT_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let derivation_failure = catch_unwind(AssertUnwindSafe(|| {
        let _ = contract.on_derived_key(account(OWNER_ID), 0, Err(PromiseError::Failed));
    }))
    .expect_err("a failed derivation promise leaves the position pending");
    assert!(panic_message(derivation_failure.as_ref()).contains("MPC key derivation failed"));
    assert_eq!(contract.get_position(account(OWNER_ID), 0), None);

    context(CUSTODIAN_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let unauthorized_retry = catch_unwind(AssertUnwindSafe(|| {
        let _ = contract.retry_derivation(account(OWNER_ID), 0);
    }))
    .expect_err("only the owner may retry derivation");
    assert!(panic_message(unauthorized_retry.as_ref())
        .contains("only the position owner may retry derivation"));

    context(OWNER_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let _ = contract.retry_derivation(account(OWNER_ID), 0);
    let receipts = get_created_receipts();
    assert_eq!(receipts.len(), 2);
    let (target, method, args, _, _) = function_call(&receipts[0]);
    assert_eq!(target, &account("v1.signer"));
    assert_eq!(method, b"derived_public_key".as_slice());
    assert_eq!(
        near_sdk::serde_json::from_slice::<near_sdk::serde_json::Value>(args).unwrap(),
        near_sdk::serde_json::json!({
            "path": path_for(OWNER_ID, 0),
            "predecessor": CONTRACT_ID,
            "domain_id": 1,
        })
    );
    let (_, method, args, _, _) = function_call(&receipts[1]);
    assert_eq!(method, b"on_derived_key".as_slice());
    assert_eq!(
        near_sdk::serde_json::from_slice::<near_sdk::serde_json::Value>(args).unwrap(),
        near_sdk::serde_json::json!({
            "owner_id": OWNER_ID,
            "position_id": 0,
        })
    );

    context(CONTRACT_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    assert!(contract.on_derived_key(account(OWNER_ID), 0, Ok(public_key)));
    assert!(contract.get_position(account(OWNER_ID), 0).is_some());
}

#[test]
fn underfunded_position_creation_is_rejected() {
    let signing_key = signing_key_for(OWNER_ID, 0);
    let public_key = public_key_for(&signing_key);
    context(OWNER_ID, BLOCK_MS, NearToken::from_yoctonear(1));
    let mut contract = AccountPermissions::new(account("v1.signer"), account("intents.near"));
    let error = catch_unwind(AssertUnwindSafe(|| {
        let _ = contract.create_position(
            account(OWNER_ID),
            0,
            path_for(OWNER_ID, 0),
            public_key,
            account(CUSTODIAN_ID),
            vec![destination(AUTHORIZED_ADDRESS)],
        );
    }))
    .expect_err("creation must fund the storage it consumes");
    assert!(
        panic_message(error.as_ref()).contains("attached deposit does not cover position storage")
    );
    assert_eq!(contract.get_position(account(OWNER_ID), 0), None);
}

#[test]
fn duplicate_and_empty_destination_sets_are_rejected() {
    let signing_key = signing_key_for(OWNER_ID, 0);
    let public_key = public_key_for(&signing_key);
    context(OWNER_ID, BLOCK_MS, NearToken::from_near(1));
    let mut contract = AccountPermissions::new(account("v1.signer"), account("intents.near"));

    let empty = catch_unwind(AssertUnwindSafe(|| {
        let _ = contract.create_position(
            account(OWNER_ID),
            0,
            path_for(OWNER_ID, 0),
            public_key.clone(),
            account(CUSTODIAN_ID),
            Vec::new(),
        );
    }))
    .expect_err("an empty destination set cannot authorize creation");
    assert!(panic_message(empty.as_ref()).contains("at least one withdrawal destination"));

    let duplicate = catch_unwind(AssertUnwindSafe(|| {
        let _ = contract.create_position(
            account(OWNER_ID),
            0,
            path_for(OWNER_ID, 0),
            public_key,
            account(CUSTODIAN_ID),
            vec![
                destination(AUTHORIZED_ADDRESS),
                destination(AUTHORIZED_ADDRESS),
            ],
        );
    }))
    .expect_err("duplicate destinations must fail");
    assert!(panic_message(duplicate.as_ref()).contains("duplicate withdrawal destination"));
    assert_eq!(contract.get_position(account(OWNER_ID), 0), None);
}

#[test]
fn unauthorized_destination_is_rejected_before_mpc_signing() {
    let mut fixture = fixture();
    context(OWNER_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    fixture.contract.update_position_permissions(
        account(OWNER_ID),
        fixture.position_id,
        vec![destination(AUTHORIZED_ADDRESS)],
    );

    context(CUSTODIAN_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let error = catch_unwind(AssertUnwindSafe(|| {
        let _ = fixture.contract.sign_withdrawal(
            account(OWNER_ID),
            fixture.position_id,
            destination(UNAUTHORIZED_ADDRESS),
            U128(1),
        );
    }))
    .expect_err("an unauthorized destination must fail closed");
    assert!(panic_message(error.as_ref()).contains("not authorized for this position"));
}

#[test]
fn permissions_cannot_expand_custodian_authority() {
    let mut fixture = fixture();
    let original = fixture
        .contract
        .get_position(account(OWNER_ID), fixture.position_id)
        .unwrap();
    let added = destination("0x3333333333333333333333333333333333333333");

    context(OWNER_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let error = catch_unwind(AssertUnwindSafe(|| {
        fixture.contract.update_position_permissions(
            account(OWNER_ID),
            fixture.position_id,
            vec![
                destination(AUTHORIZED_ADDRESS),
                destination(UNAUTHORIZED_ADDRESS),
                added,
            ],
        );
    }))
    .expect_err("the owner cannot expand permissions");
    assert!(panic_message(error.as_ref()).contains("cannot expand"));

    let after_rejection = fixture
        .contract
        .get_position(account(OWNER_ID), fixture.position_id)
        .unwrap();
    assert_eq!(after_rejection, original);

    context(CUSTODIAN_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let error = catch_unwind(AssertUnwindSafe(|| {
        fixture.contract.update_position_permissions(
            account(OWNER_ID),
            fixture.position_id,
            Vec::new(),
        );
    }))
    .expect_err("the custodian cannot alter permissions");
    assert!(panic_message(error.as_ref()).contains("only the position owner"));

    context(OWNER_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let narrowed = fixture.contract.update_position_permissions(
        account(OWNER_ID),
        fixture.position_id,
        vec![destination(AUTHORIZED_ADDRESS)],
    );
    assert_eq!(
        narrowed.allowed_destinations,
        BTreeSet::from([destination(AUTHORIZED_ADDRESS)])
    );
    assert_eq!(narrowed.owner_id, original.owner_id);
    assert_eq!(narrowed.authorized_caller, original.authorized_caller);
    assert_eq!(narrowed.implicit_account_id, original.implicit_account_id);
    assert_eq!(narrowed.mpc_public_key, original.mpc_public_key);

    let error = catch_unwind(AssertUnwindSafe(|| {
        fixture.contract.update_position_permissions(
            account(OWNER_ID),
            fixture.position_id,
            vec![
                destination(AUTHORIZED_ADDRESS),
                destination(UNAUTHORIZED_ADDRESS),
            ],
        );
    }))
    .expect_err("a removed destination cannot return");
    assert!(panic_message(error.as_ref()).contains("cannot expand"));
}

#[test]
fn out_of_order_callbacks_keep_each_reserved_position_binding() {
    let alice_key = signing_key_for(OWNER_ID, 0);
    let bob_key = signing_key_for(OTHER_OWNER_ID, 0);
    let alice_public = public_key_for(&alice_key);
    let bob_public = public_key_for(&bob_key);
    context(OWNER_ID, BLOCK_MS, NearToken::from_near(1));
    let mut contract = AccountPermissions::new(account("v1.signer"), account("intents.near"));
    create_position(
        &mut contract,
        OWNER_ID,
        0,
        alice_public.clone(),
        CUSTODIAN_ID,
        vec![destination(AUTHORIZED_ADDRESS)],
    );
    context(OTHER_OWNER_ID, BLOCK_MS, NearToken::from_near(1));
    create_position(
        &mut contract,
        OTHER_OWNER_ID,
        0,
        bob_public.clone(),
        CUSTODIAN_ID,
        vec![destination(UNAUTHORIZED_ADDRESS)],
    );

    context(CONTRACT_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    assert!(contract.on_derived_key(account(OTHER_OWNER_ID), 0, Ok(bob_public.clone())));
    assert!(contract.on_derived_key(account(OWNER_ID), 0, Ok(alice_public.clone())));
    let alice = contract.get_position(account(OWNER_ID), 0).unwrap();
    let bob = contract.get_position(account(OTHER_OWNER_ID), 0).unwrap();
    assert_eq!(alice.owner_id, account(OWNER_ID));
    assert_eq!(alice.mpc_public_key, alice_public);
    assert_eq!(
        alice.allowed_destinations,
        BTreeSet::from([destination(AUTHORIZED_ADDRESS)])
    );
    assert_eq!(bob.owner_id, account(OTHER_OWNER_ID));
    assert_eq!(bob.mpc_public_key, bob_public);
    assert_eq!(
        bob.allowed_destinations,
        BTreeSet::from([destination(UNAUTHORIZED_ADDRESS)])
    );
    assert_ne!(alice.implicit_account_id, bob.implicit_account_id);
}

#[test]
fn same_block_identical_requests_allocate_distinct_nonces() {
    let mut fixture = fixture();
    let destination = destination(AUTHORIZED_ADDRESS);
    context(CUSTODIAN_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let first_hash = fixture.contract.withdrawal_intent_hash(
        account(OWNER_ID),
        fixture.position_id,
        destination.clone(),
        U128(5_000_000),
    );
    let _ = fixture.contract.sign_withdrawal(
        account(OWNER_ID),
        fixture.position_id,
        destination.clone(),
        U128(5_000_000),
    );
    assert_eq!(
        fixture
            .contract
            .get_position(account(OWNER_ID), fixture.position_id)
            .unwrap()
            .next_nonce,
        1
    );
    let second_hash = fixture.contract.withdrawal_intent_hash(
        account(OWNER_ID),
        fixture.position_id,
        destination.clone(),
        U128(5_000_000),
    );
    let _ = fixture.contract.sign_withdrawal(
        account(OWNER_ID),
        fixture.position_id,
        destination,
        U128(5_000_000),
    );
    assert_eq!(
        fixture
            .contract
            .get_position(account(OWNER_ID), fixture.position_id)
            .unwrap()
            .next_nonce,
        2
    );
    assert_ne!(first_hash, second_hash);
}

#[test]
fn sign_withdrawal_requests_path_bound_signature_and_contains_callback_args() {
    let mut fixture = fixture();
    let allowed = destination(AUTHORIZED_ADDRESS);
    context(CUSTODIAN_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let expected_hash = fixture.contract.withdrawal_intent_hash(
        account(OWNER_ID),
        fixture.position_id,
        allowed.clone(),
        U128(5_000_000),
    );
    let _ = fixture.contract.sign_withdrawal(
        account(OWNER_ID),
        fixture.position_id,
        allowed.clone(),
        U128(5_000_000),
    );

    let receipts = get_created_receipts();
    assert_eq!(receipts.len(), 2);
    assert!(receipts[0].receipt_indices.is_empty());
    assert_eq!(&receipts[1].receipt_indices, &[0]);

    let (target, method, args, deposit, gas) = function_call(&receipts[0]);
    assert_eq!(target, &account("v1.signer"));
    assert_eq!(method, b"sign".as_slice());
    assert_eq!(deposit, NearToken::from_yoctonear(1));
    assert_eq!(gas, Gas::from_tgas(50));
    let args = near_sdk::serde_json::from_slice::<near_sdk::serde_json::Value>(args).unwrap();
    assert_eq!(args["request"]["path"], path_for(OWNER_ID, 0));
    assert_eq!(args["request"]["domain_id"], 1);
    assert_eq!(args["request"]["payload_v2"]["Eddsa"], expected_hash);

    let expected_nonce = nonce_for(OWNER_ID, 0, AUTHORIZED_ADDRESS, 5_000_000, 0);
    let (target, method, args, deposit, gas) = function_call(&receipts[1]);
    assert_eq!(target, &account(CONTRACT_ID));
    assert_eq!(method, b"on_signature".as_slice());
    assert_eq!(deposit, NearToken::from_yoctonear(0));
    assert_eq!(gas, Gas::from_tgas(SIGNATURE_CALLBACK_GAS_TGAS));
    assert!(gas > Gas::from_tgas(INTENTS_EXECUTE_GAS_TGAS));
    assert_eq!(
        near_sdk::serde_json::from_slice::<near_sdk::serde_json::Value>(args).unwrap(),
        near_sdk::serde_json::json!({
            "owner_id": OWNER_ID,
            "position_id": 0,
            "destination": { "token": TOKEN_ID, "address": AUTHORIZED_ADDRESS },
            "amount": "5000000",
            "deadline": DEADLINE,
            "nonce": expected_nonce,
        })
    );
    assert_eq!(
        fixture
            .contract
            .get_position(account(OWNER_ID), fixture.position_id)
            .unwrap()
            .next_nonce,
        1
    );
}

#[test]
fn signature_callback_submits_verified_intent_and_fails_closed() {
    let mut fixture = fixture();
    let allowed = destination(AUTHORIZED_ADDRESS);
    context(CUSTODIAN_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let hash_hex = fixture.contract.withdrawal_intent_hash(
        account(OWNER_ID),
        fixture.position_id,
        allowed.clone(),
        U128(5_000_000),
    );
    let hash: [u8; 32] = hex::decode(hash_hex).unwrap().try_into().unwrap();
    let nonce = nonce_for(OWNER_ID, 0, AUTHORIZED_ADDRESS, 5_000_000, 0);
    let signature = fixture.signing_key.sign(&hash);

    context_with_gas(
        CONTRACT_ID,
        BLOCK_MS,
        NearToken::from_yoctonear(0),
        Gas::from_tgas(SIGNATURE_CALLBACK_GAS_TGAS),
    );
    let _ = fixture.contract.on_signature(
        account(OWNER_ID),
        fixture.position_id,
        allowed.clone(),
        U128(5_000_000),
        DEADLINE.to_string(),
        nonce,
        Ok(SignatureResponse::Ed25519 {
            signature: signature.to_bytes().to_vec(),
        }),
    );
    let receipts = get_created_receipts();
    assert_eq!(receipts.len(), 1);
    assert!(receipts[0].receipt_indices.is_empty());
    let (target, method, args, deposit, gas) = function_call(&receipts[0]);
    assert_eq!(target, &account("intents.near"));
    assert_eq!(method, b"execute_intents".as_slice());
    assert_eq!(deposit, NearToken::from_yoctonear(0));
    assert_eq!(gas, Gas::from_tgas(INTENTS_EXECUTE_GAS_TGAS));
    let args = near_sdk::serde_json::from_slice::<near_sdk::serde_json::Value>(args).unwrap();
    assert_eq!(args["signed"].as_array().unwrap().len(), 1);
    let signed = &args["signed"][0];
    assert_eq!(signed["standard"], "nep413");
    assert_eq!(signed["payload"]["recipient"], "intents.near");
    assert_eq!(signed["payload"]["nonce"], BASE64.encode(nonce));
    let message = signed["payload"]["message"].as_str().unwrap();
    assert!(message.contains(&format!("WITHDRAW_TO:{AUTHORIZED_ADDRESS}")));
    assert!(message.contains(TOKEN_ID));
    assert!(message.contains("5000000"));
    assert_eq!(
        signed["public_key"],
        format!(
            "ed25519:{}",
            bs58::encode(fixture.signing_key.verifying_key().to_bytes()).into_string()
        )
    );
    assert_eq!(
        signed["signature"],
        format!(
            "ed25519:{}",
            bs58::encode(signature.to_bytes()).into_string()
        )
    );

    context_with_gas(
        CONTRACT_ID,
        BLOCK_MS,
        NearToken::from_yoctonear(0),
        Gas::from_tgas(SIGNATURE_CALLBACK_GAS_TGAS),
    );
    let error = catch_unwind(AssertUnwindSafe(|| {
        let _ = fixture.contract.on_signature(
            account(OWNER_ID),
            fixture.position_id,
            allowed,
            U128(5_000_000),
            DEADLINE.to_string(),
            nonce,
            Err(PromiseError::Failed),
        );
    }))
    .expect_err("a failed MPC promise must not submit an intent");
    assert!(panic_message(error.as_ref()).contains("MPC signing failed"));
    assert!(get_created_receipts().is_empty());
}

#[test]
fn signature_callback_budget_covers_verification_and_execution() {
    let mut fixture = fixture();
    let allowed = destination(AUTHORIZED_ADDRESS);
    context(CUSTODIAN_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let hash_hex = fixture.contract.withdrawal_intent_hash(
        account(OWNER_ID),
        fixture.position_id,
        allowed.clone(),
        U128(5_000_000),
    );
    let _ = fixture.contract.sign_withdrawal(
        account(OWNER_ID),
        fixture.position_id,
        allowed.clone(),
        U128(5_000_000),
    );
    let receipts = get_created_receipts();
    let (_, method, _, _, callback_gas) = function_call(&receipts[1]);
    assert_eq!(method, b"on_signature".as_slice());
    assert_eq!(callback_gas, Gas::from_tgas(SIGNATURE_CALLBACK_GAS_TGAS));
    assert!(callback_gas >= Gas::from_tgas(INTENTS_EXECUTE_GAS_TGAS * 2));

    let hash: [u8; 32] = hex::decode(hash_hex).unwrap().try_into().unwrap();
    let nonce = nonce_for(OWNER_ID, 0, AUTHORIZED_ADDRESS, 5_000_000, 0);
    let signature = fixture.signing_key.sign(&hash);
    context_with_gas(
        CONTRACT_ID,
        BLOCK_MS,
        NearToken::from_yoctonear(0),
        callback_gas,
    );
    let _ = fixture.contract.on_signature(
        account(OWNER_ID),
        fixture.position_id,
        allowed,
        U128(5_000_000),
        DEADLINE.to_string(),
        nonce,
        Ok(SignatureResponse::Ed25519 {
            signature: signature.to_bytes().to_vec(),
        }),
    );
    let receipts = get_created_receipts();
    assert_eq!(receipts.len(), 1);
    let (target, method, _, _, execute_gas) = function_call(&receipts[0]);
    assert_eq!(target, &account("intents.near"));
    assert_eq!(method, b"execute_intents".as_slice());
    assert_eq!(execute_gas, Gas::from_tgas(INTENTS_EXECUTE_GAS_TGAS));
    assert!(callback_gas >= execute_gas);
}

#[test]
fn authorized_destination_produces_a_verifiable_signed_intent() {
    let fixture = fixture();
    let allowed = destination(AUTHORIZED_ADDRESS);
    context(CUSTODIAN_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let hash_hex = fixture.contract.withdrawal_intent_hash(
        account(OWNER_ID),
        fixture.position_id,
        allowed.clone(),
        U128(5_000_000),
    );
    let hash: [u8; 32] = hex::decode(hash_hex).unwrap().try_into().unwrap();
    let nonce = nonce_for(OWNER_ID, 0, AUTHORIZED_ADDRESS, 5_000_000, 0);
    let signature = fixture.signing_key.sign(&hash);

    context(CONTRACT_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let signed: SignedIntentPayload = fixture.contract.verify_signed_intent(
        account(OWNER_ID),
        fixture.position_id,
        allowed,
        U128(5_000_000),
        DEADLINE.to_string(),
        nonce,
        SignatureResponse::Ed25519 {
            signature: signature.to_bytes().to_vec(),
        },
    );

    assert_eq!(signed.standard, "nep413");
    assert_eq!(signed.payload.recipient, account("intents.near"));
    let decoded_nonce = BASE64.decode(&signed.payload.nonce).unwrap();
    assert_eq!(decoded_nonce.len(), 32);
    let message = signed.payload.message.as_bytes();
    let recipient = signed.payload.recipient.as_str().as_bytes();
    let mut preimage = 2_147_484_061_u32.to_le_bytes().to_vec();
    preimage.extend_from_slice(&u32::try_from(message.len()).unwrap().to_le_bytes());
    preimage.extend_from_slice(message);
    preimage.extend_from_slice(&nonce);
    preimage.extend_from_slice(&u32::try_from(recipient.len()).unwrap().to_le_bytes());
    preimage.extend_from_slice(recipient);
    preimage.push(0);
    let expected_hash: [u8; 32] = Sha256::digest(&preimage).into();
    assert_eq!(hash, expected_hash);
    assert!(signed
        .payload
        .message
        .contains(&format!("WITHDRAW_TO:{AUTHORIZED_ADDRESS}")));
    assert!(signed.payload.message.contains(TOKEN_ID));
    assert!(signed.payload.message.contains("5000000"));

    let key_bytes = fixture.signing_key.verifying_key().to_bytes();
    let public_key = VerifyingKey::from_bytes(&key_bytes).unwrap();
    let signature_bytes = bs58::decode(signed.signature.trim_start_matches("ed25519:"))
        .into_vec()
        .unwrap();
    let signature = Signature::from_bytes(&signature_bytes.try_into().unwrap());
    public_key.verify_strict(&hash, &signature).unwrap();
}

#[test]
fn invalid_mpc_signature_is_rejected() {
    let fixture = fixture();
    let allowed = destination(AUTHORIZED_ADDRESS);
    let nonce = nonce_for(OWNER_ID, 0, AUTHORIZED_ADDRESS, 1, 0);
    context(CONTRACT_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let error = catch_unwind(AssertUnwindSafe(|| {
        let _ = fixture.contract.verify_signed_intent(
            account(OWNER_ID),
            fixture.position_id,
            allowed,
            U128(1),
            DEADLINE.to_string(),
            nonce,
            SignatureResponse::Ed25519 {
                signature: vec![0_u8; 64],
            },
        );
    }))
    .expect_err("an invalid signature must fail closed");
    assert!(panic_message(error.as_ref()).contains("signature verification failed"));
}
