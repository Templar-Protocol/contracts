use super::Error;
use crate::vault::MarketId;

#[test]
fn display_uses_human_readable_message() {
    let error = Error::MarketDrifted {
        expected: MarketId(1),
        actual: MarketId(2),
    };

    assert_eq!(error.to_string(), "vault market drifted: expected 1, got 2");
}
