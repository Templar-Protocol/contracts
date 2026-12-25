use super::*;
use near_sdk::serde_json::{self, json};

#[test]
fn code_is_untagged_bare_base64_in_json() {
    let code = UpgradeSource::Code(Base64VecU8(vec![0xde, 0xad, 0xbe, 0xef]));
    let value = serde_json::to_value(&code).unwrap();
    // Bare base64 string, exactly as the pre-`UpgradeSource` `code` field serialized.
    assert_eq!(value, json!("3q2+7w=="));
    assert_eq!(
        serde_json::from_value::<UpgradeSource>(value).unwrap(),
        code
    );
}

#[test]
fn global_hash_stays_externally_tagged_in_json() {
    let hash = UpgradeSource::GlobalHash(Base58CryptoHash::from([0u8; 32]));
    let value = serde_json::to_value(&hash).unwrap();
    assert_eq!(
        value,
        json!({ "GlobalHash": "11111111111111111111111111111111" })
    );
    assert_eq!(
        serde_json::from_value::<UpgradeSource>(value).unwrap(),
        hash
    );
}

#[test]
fn both_variants_borsh_roundtrip() {
    for source in [
        UpgradeSource::Code(Base64VecU8(vec![1, 2, 3])),
        UpgradeSource::GlobalHash(Base58CryptoHash::from([7u8; 32])),
    ] {
        let bytes = near_sdk::borsh::to_vec(&source).unwrap();
        assert_eq!(
            near_sdk::borsh::from_slice::<UpgradeSource>(&bytes).unwrap(),
            source
        );
    }
}

/// Golden bytes for the persisted borsh format — `UpgradeSource` lives inside pending governance
/// proposals, so these explicit discriminants must not shift.
#[test]
fn borsh_discriminants_are_stable() {
    // Code = tag 0, then a Vec<u8> (u32 LE length + bytes).
    assert_eq!(
        near_sdk::borsh::to_vec(&UpgradeSource::Code(Base64VecU8(vec![0xaa, 0xbb]))).unwrap(),
        vec![0, 2, 0, 0, 0, 0xaa, 0xbb],
    );
    // GlobalHash = tag 1, then the 32-byte hash.
    assert_eq!(
        near_sdk::borsh::to_vec(&UpgradeSource::GlobalHash(Base58CryptoHash::from(
            [0u8; 32]
        )))
        .unwrap(),
        [&[1u8][..], &[0u8; 32][..]].concat(),
    );
}
