#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::panic::{catch_unwind, AssertUnwindSafe};

use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use ed25519_dalek::{Signature, Signer as _, SigningKey, VerifyingKey};
use near_sdk::{
    json_types::U128, test_utils::VMContextBuilder, testing_env, AccountId, CurveType, NearToken,
    PublicKey,
};
use sha2::{Digest, Sha256};
use templar_account_permissions_contract::{
    AccountPermissions, PositionPermission, SignatureResponse, SignedIntentPayload,
    WithdrawalDestination,
};

const CONTRACT_ID: &str = "permissions.near";
const OWNER_ID: &str = "owner.near";
const CUSTODIAN_ID: &str = "custodian.near";
const TOKEN_ID: &str = "usdc.near";
const AUTHORIZED_ADDRESS: &str = "0x1111111111111111111111111111111111111111";
const UNAUTHORIZED_ADDRESS: &str = "0x2222222222222222222222222222222222222222";
const BLOCK_MS: u64 = 1_700_000_000_000;

fn account(id: &str) -> AccountId {
    id.parse().unwrap()
}

fn context(predecessor: &str, block_ms: u64, deposit: NearToken) {
    testing_env!(VMContextBuilder::new()
        .current_account_id(account(CONTRACT_ID))
        .predecessor_account_id(account(predecessor))
        .block_timestamp(block_ms * 1_000_000)
        .attached_deposit(deposit)
        .account_balance(NearToken::from_near(10))
        .build());
}

fn destination(address: &str) -> WithdrawalDestination {
    WithdrawalDestination {
        token: TOKEN_ID.to_string(),
        address: address.to_string(),
    }
}

struct Fixture {
    contract: AccountPermissions,
    position_id: u64,
    signing_key: SigningKey,
}

fn fixture() -> Fixture {
    let signing_key = SigningKey::from_bytes(&[7_u8; 32]);
    let public_key = PublicKey::from_parts(
        CurveType::ED25519,
        signing_key.verifying_key().to_bytes().to_vec(),
    )
    .unwrap();

    context(OWNER_ID, BLOCK_MS, NearToken::from_near(1));
    let mut contract = AccountPermissions::new(account("v1.signer"), account("intents.near"));
    let position_id = contract.create_position(
        public_key.clone(),
        account(CUSTODIAN_ID),
        vec![
            destination(AUTHORIZED_ADDRESS),
            destination(UNAUTHORIZED_ADDRESS),
        ],
    );

    Fixture {
        contract,
        position_id,
        signing_key,
    }
}

fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    match payload.downcast::<String>() {
        Ok(message) => *message,
        Err(payload) => match payload.downcast::<&'static str>() {
            Ok(message) => (*message).to_string(),
            Err(_) => "<non-string panic>".to_string(),
        },
    }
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
    let original = fixture
        .contract
        .get_position(fixture.position_id)
        .expect("position exists");

    context(OWNER_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let expansion = catch_unwind(AssertUnwindSafe(|| {
        fixture.contract.update_position_permissions(
            fixture.position_id,
            vec![
                destination(AUTHORIZED_ADDRESS),
                destination(UNAUTHORIZED_ADDRESS),
                destination("0x3333333333333333333333333333333333333333"),
            ],
        );
    }))
    .expect_err("even the owner cannot expand the destination allowlist");
    assert!(panic_message(expansion).contains("cannot expand"));
    assert_eq!(
        fixture.contract.get_position(fixture.position_id),
        Some(original.clone())
    );

    context(CUSTODIAN_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let unauthorized_update = catch_unwind(AssertUnwindSafe(|| {
        fixture.contract.update_position_permissions(
            fixture.position_id,
            vec![destination(AUTHORIZED_ADDRESS)],
        );
    }))
    .expect_err("the custodian cannot change permissions");
    assert!(panic_message(unauthorized_update).contains("only the position owner"));
    assert_eq!(
        fixture.contract.get_position(fixture.position_id),
        Some(original)
    );

    context(OWNER_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let narrowed = fixture
        .contract
        .update_position_permissions(fixture.position_id, vec![destination(AUTHORIZED_ADDRESS)]);
    assert_eq!(narrowed.allowed_destinations.len(), 1);
    assert!(narrowed
        .allowed_destinations
        .contains(&destination(AUTHORIZED_ADDRESS)));

    let restore = catch_unwind(AssertUnwindSafe(|| {
        fixture.contract.update_position_permissions(
            fixture.position_id,
            vec![
                destination(AUTHORIZED_ADDRESS),
                destination(UNAUTHORIZED_ADDRESS),
            ],
        );
    }))
    .expect_err("a removed destination cannot be restored");
    assert!(panic_message(restore).contains("cannot expand"));
    assert_eq!(
        fixture
            .contract
            .get_position(fixture.position_id)
            .unwrap()
            .allowed_destinations,
        narrowed.allowed_destinations
    );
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

    let _promise =
        fixture
            .contract
            .sign_withdrawal(fixture.position_id, allowed.clone(), U128(5_000_000));

    let signature = fixture.signing_key.sign(&hash);
    context(CONTRACT_ID, BLOCK_MS + 1_000, NearToken::from_yoctonear(0));
    let signed: SignedIntentPayload = fixture.contract.verify_signed_intent(
        fixture.position_id,
        allowed,
        U128(5_000_000),
        "2023-11-14T22:18:20.000Z".to_string(),
        SignatureResponse::Ed25519 {
            signature: signature.to_bytes().to_vec(),
        },
    );

    assert_eq!(signed.standard, "nep413");
    assert_eq!(signed.payload.recipient, "intents.near");
    let nonce = BASE64.decode(&signed.payload.nonce).unwrap();
    assert_eq!(nonce.len(), 32);

    let message = signed.payload.message.as_bytes();
    let recipient = signed.payload.recipient.as_bytes();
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
    assert_eq!(
        signed.public_key,
        format!("ed25519:{}", bs58::encode(key_bytes).into_string())
    );
    let signature_bytes = bs58::decode(signed.signature.trim_start_matches("ed25519:"))
        .into_vec()
        .unwrap();
    let signature = Signature::from_bytes(&signature_bytes.try_into().unwrap());
    public_key.verify_strict(&hash, &signature).unwrap();
}

#[test]
fn signature_callback_submits_verified_intent_to_configured_contract() {
    let mut fixture = fixture();
    let allowed = destination(AUTHORIZED_ADDRESS);
    context(CUSTODIAN_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let hash_hex = fixture.contract.withdrawal_intent_hash(
        fixture.position_id,
        allowed.clone(),
        U128(5_000_000),
    );
    let hash: [u8; 32] = hex::decode(hash_hex).unwrap().try_into().unwrap();
    let signature = fixture.signing_key.sign(&hash);

    context(CONTRACT_ID, BLOCK_MS + 1_000, NearToken::from_yoctonear(0));
    let _promise = fixture.contract.on_signature(
        fixture.position_id,
        allowed,
        U128(5_000_000),
        "2023-11-14T22:18:20.000Z".to_string(),
        SignatureResponse::Ed25519 {
            signature: signature.to_bytes().to_vec(),
        },
    );
}

#[test]
fn invalid_mpc_signature_is_rejected() {
    let fixture = fixture();
    let allowed = destination(AUTHORIZED_ADDRESS);
    context(CONTRACT_ID, BLOCK_MS, NearToken::from_yoctonear(0));

    let error = catch_unwind(AssertUnwindSafe(|| {
        fixture.contract.verify_signed_intent(
            fixture.position_id,
            allowed,
            U128(1),
            "2023-11-14T22:18:20.000Z".to_string(),
            SignatureResponse::Ed25519 {
                signature: vec![0_u8; 64],
            },
        );
    }))
    .expect_err("a signature from another key must fail");

    assert!(panic_message(error).contains("signature verification failed"));
}

#[test]
fn duplicate_and_empty_destination_sets_are_rejected() {
    let signing_key = SigningKey::from_bytes(&[9_u8; 32]);
    let public_key = PublicKey::from_parts(
        CurveType::ED25519,
        signing_key.verifying_key().to_bytes().to_vec(),
    )
    .unwrap();
    context(OWNER_ID, BLOCK_MS, NearToken::from_millinear(10));
    let mut contract = AccountPermissions::new(account("v1.signer"), account("intents.near"));

    let empty = catch_unwind(AssertUnwindSafe(|| {
        contract.create_position(public_key.clone(), account(CUSTODIAN_ID), Vec::new());
    }))
    .expect_err("an empty destination set cannot authorize creation");
    assert!(panic_message(empty).contains("at least one withdrawal destination"));

    let duplicate = catch_unwind(AssertUnwindSafe(|| {
        contract.create_position(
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
    assert_eq!(contract.get_position(0), None);
}

#[test]
fn owner_cannot_rotate_bound_account_permissions() {
    let mut fixture = fixture();
    let original = fixture.contract.get_position(fixture.position_id).unwrap();
    context(OWNER_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let updated = fixture
        .contract
        .update_position_permissions(fixture.position_id, vec![destination(AUTHORIZED_ADDRESS)]);

    assert_eq!(updated.owner_id, original.owner_id);
    assert_eq!(updated.authorized_caller, original.authorized_caller);
    assert_eq!(updated.implicit_account_id, original.implicit_account_id);
    assert_eq!(updated.mpc_public_key, original.mpc_public_key);
    let _: PositionPermission = updated;
}

#[test]
fn same_implicit_account_cannot_register_twice() {
    let mut fixture = fixture();
    let original_key = fixture
        .contract
        .get_position(fixture.position_id)
        .unwrap()
        .mpc_public_key;
    context(OWNER_ID, BLOCK_MS, NearToken::from_near(1));
    let error = catch_unwind(AssertUnwindSafe(|| {
        fixture.contract.create_position(
            original_key,
            account("other-custodian.near"),
            vec![destination(UNAUTHORIZED_ADDRESS)],
        );
    }))
    .expect_err("one implicit account must map to exactly one permission");
    assert!(panic_message(error).contains("implicit account already has a position"));
}

#[test]
fn underfunded_position_creation_is_rejected() {
    let signing_key = SigningKey::from_bytes(&[9_u8; 32]);
    let public_key = PublicKey::from_parts(
        CurveType::ED25519,
        signing_key.verifying_key().to_bytes().to_vec(),
    )
    .unwrap();
    context(OWNER_ID, BLOCK_MS, NearToken::from_yoctonear(1));
    let mut contract = AccountPermissions::new(account("v1.signer"), account("intents.near"));
    let error = catch_unwind(AssertUnwindSafe(|| {
        contract.create_position(
            public_key,
            account(CUSTODIAN_ID),
            vec![destination(AUTHORIZED_ADDRESS)],
        );
    }))
    .expect_err("creation must fund the storage it consumes");
    assert!(panic_message(error).contains("attached deposit does not cover position storage"));
}

#[test]
fn authorized_caller_can_submit_an_mpc_sign_request() {
    let fixture = fixture();
    context(CUSTODIAN_ID, BLOCK_MS, NearToken::from_yoctonear(0));
    let _ = fixture.contract.sign_withdrawal(
        fixture.position_id,
        destination(AUTHORIZED_ADDRESS),
        U128(1),
    );
}
