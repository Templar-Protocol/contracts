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
const CUSTODIAN_ID: &str = "custodian.near";
const TOKEN_ID: &str = "usdc.near";
const AUTHORIZED_ADDRESS: &str = "0x1111111111111111111111111111111111111111";
const UNAUTHORIZED_ADDRESS: &str = "0x2222222222222222222222222222222222222222";
const BLOCK_MS: u64 = 1_700_000_000_000;
const DEADLINE: &str = "2023-11-14T22:18:20.000Z";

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

fn destination(address: &str) -> WithdrawalDestination {
    WithdrawalDestination {
        token: account(TOKEN_ID),
        address: address.to_string(),
    }
}

fn signing_key_for(position_id: u64) -> SigningKey {
    let mut hasher = Sha256::new();
    hasher.update(CONTRACT_ID.as_bytes());
    hasher.update(b",");
    hasher.update(format!("account-permissions/{position_id}").as_bytes());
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

struct Fixture {
    contract: AccountPermissions,
    position_id: u64,
    signing_key: SigningKey,
}

fn fixture() -> Fixture {
    let signing_key = signing_key_for(0);
    let public_key = public_key_for(&signing_key);
    context(OWNER_ID, BLOCK_MS, NearToken::from_near(1));
    let mut contract = AccountPermissions::new(account("v1.signer"), account("intents.near"));
    let _ = contract.create_position(
        public_key.clone(),
        account(CUSTODIAN_ID),
        vec![
            destination(AUTHORIZED_ADDRESS),
            destination(UNAUTHORIZED_ADDRESS),
        ],
    );
    let position_id = contract.next_position_id() - 1;
    context(CONTRACT_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    assert_eq!(
        contract.on_derived_key(position_id, Ok(public_key)),
        position_id
    );
    Fixture {
        contract,
        position_id,
        signing_key,
    }
}

#[allow(clippy::needless_pass_by_value)]
fn panic_message(error: Box<dyn std::any::Any + Send>) -> String {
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

fn digest_parts(domain: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(domain);
    for part in parts {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part);
    }
    hasher.finalize().into()
}

fn nonce_for(position_id: u64, address: &str, amount: u128, sequence: u64) -> [u8; 32] {
    let implicit = hex::encode(signing_key_for(position_id).verifying_key().to_bytes());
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
fn position_creation_requests_path_bound_derivation_and_callback() {
    let signing_key = signing_key_for(0);
    let public_key = public_key_for(&signing_key);
    context(OWNER_ID, BLOCK_MS, NearToken::from_near(1));
    let mut contract = AccountPermissions::new(account("v1.signer"), account("intents.near"));
    let _ = contract.create_position(
        public_key,
        account(CUSTODIAN_ID),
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
            "path": "account-permissions/0",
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
        near_sdk::serde_json::json!({ "position_id": 0 })
    );
}

#[test]
fn unauthorized_destination_is_rejected_before_mpc_signing() {
    let mut fixture = fixture();
    context(OWNER_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    fixture
        .contract
        .update_position_permissions(fixture.position_id, vec![destination(AUTHORIZED_ADDRESS)]);

    context(CUSTODIAN_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let error = catch_unwind(AssertUnwindSafe(|| {
        let _ = fixture.contract.sign_withdrawal(
            fixture.position_id,
            destination(UNAUTHORIZED_ADDRESS),
            U128(1),
        );
    }))
    .expect_err("an unauthorized destination must fail closed");
    assert!(panic_message(error).contains("not authorized for this position"));
}

#[test]
fn permissions_cannot_expand_custodian_authority() {
    let mut fixture = fixture();
    let original = fixture.contract.get_position(fixture.position_id).unwrap();
    let added = destination("0x3333333333333333333333333333333333333333");

    context(OWNER_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let error = catch_unwind(AssertUnwindSafe(|| {
        fixture.contract.update_position_permissions(
            fixture.position_id,
            vec![
                destination(AUTHORIZED_ADDRESS),
                destination(UNAUTHORIZED_ADDRESS),
                added,
            ],
        );
    }))
    .expect_err("the owner cannot expand permissions");
    assert!(panic_message(error).contains("cannot expand"));

    let after_rejection = fixture.contract.get_position(fixture.position_id).unwrap();
    assert_eq!(after_rejection, original);

    context(CUSTODIAN_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let error = catch_unwind(AssertUnwindSafe(|| {
        fixture
            .contract
            .update_position_permissions(fixture.position_id, Vec::new());
    }))
    .expect_err("the custodian cannot alter permissions");
    assert!(panic_message(error).contains("only the position owner"));

    context(OWNER_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let narrowed = fixture
        .contract
        .update_position_permissions(fixture.position_id, vec![destination(AUTHORIZED_ADDRESS)]);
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
            fixture.position_id,
            vec![
                destination(AUTHORIZED_ADDRESS),
                destination(UNAUTHORIZED_ADDRESS),
            ],
        );
    }))
    .expect_err("a removed destination cannot return");
    assert!(panic_message(error).contains("cannot expand"));
}

#[test]
fn position_stays_pending_until_the_reserved_path_key_matches() {
    let signing_key = signing_key_for(0);
    let expected = public_key_for(&signing_key);
    let wrong_key = public_key_for(&signing_key_for(1));
    context(OWNER_ID, BLOCK_MS, NearToken::from_near(1));
    let mut contract = AccountPermissions::new(account("v1.signer"), account("intents.near"));
    let _ = contract.create_position(
        expected.clone(),
        account(CUSTODIAN_ID),
        vec![destination(AUTHORIZED_ADDRESS)],
    );

    context(CONTRACT_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let error = catch_unwind(AssertUnwindSafe(|| {
        contract.on_derived_key(0, Ok(wrong_key));
    }))
    .expect_err("a key for another path cannot activate the position");
    assert!(panic_message(error).contains("does not match"));
    assert_eq!(contract.get_position(0), None);

    let error = catch_unwind(AssertUnwindSafe(|| {
        let _ = contract.on_derived_key(0, Err(PromiseError::Failed));
    }))
    .expect_err("a failed derivation promise cannot activate the position");
    assert!(panic_message(error).contains("MPC key derivation failed"));
    assert_eq!(contract.get_position(0), None);

    context(CUSTODIAN_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let error = catch_unwind(AssertUnwindSafe(|| {
        let _ = contract.sign_withdrawal(0, destination(AUTHORIZED_ADDRESS), U128(1));
    }))
    .expect_err("a pending position cannot sign");
    assert!(panic_message(error).contains("position does not exist"));

    context(CONTRACT_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    assert_eq!(contract.on_derived_key(0, Ok(expected)), 0);
    assert!(contract.get_position(0).is_some());
}

#[test]
fn duplicate_and_empty_destination_sets_are_rejected() {
    let signing_key = signing_key_for(0);
    let public_key = public_key_for(&signing_key);
    context(OWNER_ID, BLOCK_MS, NearToken::from_near(1));
    let mut contract = AccountPermissions::new(account("v1.signer"), account("intents.near"));

    let empty = catch_unwind(AssertUnwindSafe(|| {
        let _ = contract.create_position(public_key.clone(), account(CUSTODIAN_ID), Vec::new());
    }))
    .expect_err("an empty destination set cannot authorize creation");
    assert!(panic_message(empty).contains("at least one withdrawal destination"));

    let duplicate = catch_unwind(AssertUnwindSafe(|| {
        let _ = contract.create_position(
            public_key,
            account(CUSTODIAN_ID),
            vec![
                destination(AUTHORIZED_ADDRESS),
                destination(AUTHORIZED_ADDRESS),
            ],
        );
    }))
    .expect_err("duplicate destinations must fail");
    assert!(panic_message(duplicate).contains("duplicate withdrawal destination"));
    assert_eq!(contract.next_position_id(), 0);
}

#[test]
fn underfunded_position_creation_is_rejected() {
    let signing_key = signing_key_for(0);
    let public_key = public_key_for(&signing_key);
    context(OWNER_ID, BLOCK_MS, NearToken::from_yoctonear(1));
    let mut contract = AccountPermissions::new(account("v1.signer"), account("intents.near"));
    let error = catch_unwind(AssertUnwindSafe(|| {
        let _ = contract.create_position(
            public_key,
            account(CUSTODIAN_ID),
            vec![destination(AUTHORIZED_ADDRESS)],
        );
    }))
    .expect_err("creation must fund the storage it consumes");
    assert!(panic_message(error).contains("attached deposit does not cover position storage"));
    assert_eq!(contract.next_position_id(), 0);
}

#[test]
fn same_implicit_account_cannot_activate_twice() {
    let signing_key = signing_key_for(0);
    let public_key = public_key_for(&signing_key);
    context(OWNER_ID, BLOCK_MS, NearToken::from_near(1));
    let mut contract = AccountPermissions::new(account("v1.signer"), account("intents.near"));
    let _ = contract.create_position(
        public_key.clone(),
        account(CUSTODIAN_ID),
        vec![destination(AUTHORIZED_ADDRESS)],
    );
    let _ = contract.create_position(
        public_key.clone(),
        account(CUSTODIAN_ID),
        vec![destination(UNAUTHORIZED_ADDRESS)],
    );

    context(CONTRACT_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    assert_eq!(contract.on_derived_key(0, Ok(public_key.clone())), 0);
    let error = catch_unwind(AssertUnwindSafe(|| {
        contract.on_derived_key(1, Ok(public_key));
    }))
    .expect_err("a second position cannot claim an active implicit account");
    assert!(panic_message(error).contains("already has a position"));
    assert_eq!(contract.get_position(1), None);
}

#[test]
fn out_of_order_callbacks_keep_each_reserved_position_binding() {
    let alice_key = signing_key_for(0);
    let bob_key = signing_key_for(1);
    let alice_public = public_key_for(&alice_key);
    let bob_public = public_key_for(&bob_key);
    context(OWNER_ID, BLOCK_MS, NearToken::from_near(1));
    let mut contract = AccountPermissions::new(account("v1.signer"), account("intents.near"));
    let _ = contract.create_position(
        alice_public.clone(),
        account(CUSTODIAN_ID),
        vec![destination(AUTHORIZED_ADDRESS)],
    );
    context(OTHER_OWNER_ID, BLOCK_MS, NearToken::from_near(1));
    let _ = contract.create_position(
        bob_public.clone(),
        account(CUSTODIAN_ID),
        vec![destination(UNAUTHORIZED_ADDRESS)],
    );

    context(CONTRACT_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    assert_eq!(contract.on_derived_key(1, Ok(bob_public.clone())), 1);
    assert_eq!(contract.on_derived_key(0, Ok(alice_public.clone())), 0);
    let alice = contract.get_position(0).unwrap();
    let bob = contract.get_position(1).unwrap();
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
        fixture.position_id,
        destination.clone(),
        U128(5_000_000),
    );
    let _ =
        fixture
            .contract
            .sign_withdrawal(fixture.position_id, destination.clone(), U128(5_000_000));
    assert_eq!(
        fixture
            .contract
            .get_position(fixture.position_id)
            .unwrap()
            .next_nonce,
        1
    );
    let second_hash = fixture.contract.withdrawal_intent_hash(
        fixture.position_id,
        destination.clone(),
        U128(5_000_000),
    );
    let _ = fixture
        .contract
        .sign_withdrawal(fixture.position_id, destination, U128(5_000_000));
    assert_eq!(
        fixture
            .contract
            .get_position(fixture.position_id)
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
        fixture.position_id,
        allowed.clone(),
        U128(5_000_000),
    );
    let _ = fixture
        .contract
        .sign_withdrawal(fixture.position_id, allowed.clone(), U128(5_000_000));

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
    assert_eq!(args["request"]["path"], "account-permissions/0");
    assert_eq!(args["request"]["domain_id"], 1);
    assert_eq!(args["request"]["payload_v2"]["Eddsa"], expected_hash);

    let expected_nonce = nonce_for(0, AUTHORIZED_ADDRESS, 5_000_000, 0);
    let (target, method, args, deposit, gas) = function_call(&receipts[1]);
    assert_eq!(target, &account(CONTRACT_ID));
    assert_eq!(method, b"on_signature".as_slice());
    assert_eq!(deposit, NearToken::from_yoctonear(0));
    assert_eq!(gas, Gas::from_tgas(40));
    assert_eq!(
        near_sdk::serde_json::from_slice::<near_sdk::serde_json::Value>(args).unwrap(),
        near_sdk::serde_json::json!({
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
            .get_position(fixture.position_id)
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
        fixture.position_id,
        allowed.clone(),
        U128(5_000_000),
    );
    let hash: [u8; 32] = hex::decode(hash_hex).unwrap().try_into().unwrap();
    let nonce = nonce_for(fixture.position_id, AUTHORIZED_ADDRESS, 5_000_000, 0);
    let signature = fixture.signing_key.sign(&hash);

    context(CONTRACT_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let _ = fixture.contract.on_signature(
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
    assert_eq!(gas, Gas::from_tgas(40));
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

    context(CONTRACT_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let error = catch_unwind(AssertUnwindSafe(|| {
        let _ = fixture.contract.on_signature(
            fixture.position_id,
            allowed,
            U128(5_000_000),
            DEADLINE.to_string(),
            nonce,
            Err(PromiseError::Failed),
        );
    }))
    .expect_err("a failed MPC promise must not submit an intent");
    assert!(panic_message(error).contains("MPC signing failed"));
    assert!(get_created_receipts().is_empty());
}

#[test]
fn authorized_destination_produces_a_verifiable_signed_intent() {
    let fixture = fixture();
    let allowed = destination(AUTHORIZED_ADDRESS);
    context(CUSTODIAN_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let hash_hex = fixture.contract.withdrawal_intent_hash(
        fixture.position_id,
        allowed.clone(),
        U128(5_000_000),
    );
    let hash: [u8; 32] = hex::decode(hash_hex).unwrap().try_into().unwrap();
    let nonce = nonce_for(fixture.position_id, AUTHORIZED_ADDRESS, 5_000_000, 0);
    let signature = fixture.signing_key.sign(&hash);

    context(CONTRACT_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let signed: SignedIntentPayload = fixture.contract.verify_signed_intent(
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
    let nonce = nonce_for(fixture.position_id, AUTHORIZED_ADDRESS, 1, 0);
    context(CONTRACT_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let error = catch_unwind(AssertUnwindSafe(|| {
        let _ = fixture.contract.verify_signed_intent(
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
    assert!(panic_message(error).contains("signature verification failed"));
}
