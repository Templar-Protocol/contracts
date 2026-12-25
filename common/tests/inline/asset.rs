use super::*;
use near_sdk::serde_json;

#[test]
fn serialization() {
    let amount = BorrowAssetAmount::new(100);
    let serialized = serde_json::to_string(&amount).unwrap();
    assert_eq!(serialized, "\"100\"");
    let deserialized: BorrowAssetAmount = serde_json::from_str(&serialized).unwrap();
    assert_eq!(deserialized, amount);
}
