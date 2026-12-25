use super::{Fee, Fees, MarketId};
use crate::vault::wad::Wad;
use near_sdk::json_types::U128;
use near_sdk::AccountId;

#[test]
fn market_id_try_from_u64_accepts_u32_range() {
    assert_eq!(
        MarketId::try_from(u64::from(u32::MAX)),
        Ok(MarketId(u32::MAX))
    );
}

#[test]
fn market_id_try_from_u64_rejects_out_of_range() {
    assert!(MarketId::try_from(u64::from(u32::MAX) + 1).is_err());
}

#[test]
fn fees_roundtrip_between_u128_and_wad_preserves_values() {
    let fees_u128 = Fees {
        performance: Fee {
            fee: U128(10),
            recipient: "perf.testnet"
                .parse::<AccountId>()
                .expect("valid account id"),
        },
        management: Fee {
            fee: U128(20),
            recipient: "mgmt.testnet"
                .parse::<AccountId>()
                .expect("valid account id"),
        },
        max_total_assets_growth_rate: Some(U128(30)),
    };

    let fees_wad: Fees<Wad> = fees_u128.clone().into();
    assert_eq!(u128::from(fees_wad.performance.fee), 10);
    assert_eq!(u128::from(fees_wad.management.fee), 20);
    assert_eq!(
        fees_wad
            .max_total_assets_growth_rate
            .map(u128::from)
            .expect("max rate must be present"),
        30
    );

    let roundtrip: Fees<U128> = fees_wad.into();
    assert_eq!(roundtrip.performance.fee.0, 10);
    assert_eq!(roundtrip.management.fee.0, 20);
    assert_eq!(
        roundtrip.max_total_assets_growth_rate.map(|v| v.0),
        Some(30)
    );
    assert_eq!(roundtrip.performance.recipient.as_str(), "perf.testnet");
    assert_eq!(roundtrip.management.recipient.as_str(), "mgmt.testnet");
}
