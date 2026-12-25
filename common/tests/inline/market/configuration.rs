use near_sdk::{
    json_types::U128,
    serde_json::{self, json},
};
use rstest::rstest;
use templar_primitives::dec;

use crate::{
    fee::TimeBasedFeeFunction,
    oracle::pyth::{Price, PriceIdentifier, PythTimestamp},
};

use super::*;

#[rstest]
#[case(1, 0)]
#[case(0, 0)]
#[case(u128::MAX, 0)]
#[case(u128::MAX, u128::MAX - 1)]
#[case(500, 10)]
#[should_panic = "Invalid range specified"]
fn invalid_amount_range(#[case] min: u128, #[case] max: u128) {
    ValidAmountRange::<BorrowAsset>::try_from((min, Some(max))).unwrap();
}

#[rstest]
#[case(1, 0)]
#[case(0, 0)]
#[case(u128::MAX, 0)]
#[case(u128::MAX, u128::MAX - 1)]
#[case(500, 10)]
#[should_panic = "Invalid range specified"]
fn invalid_amount_range_json(#[case] min: u128, #[case] max: u128) {
    serde_json::from_value::<ValidAmountRange<BorrowAsset>>(json!({
        "minimum": U128(min),
        "maximum": U128(max),
    }))
    .unwrap();
}

#[rstest]
#[case(1, 1)]
#[case(0, u128::MAX)]
#[case(1, u128::MAX)]
#[case(u128::MAX, u128::MAX)]
#[case(u128::MAX - 1, u128::MAX)]
#[case(10, 500)]
fn valid_amount_range(#[case] min: u128, #[case] max: u128) {
    ValidAmountRange::<BorrowAsset>::try_from((min, Some(max))).unwrap();
}

#[rstest]
#[case(1, 1)]
#[case(0, u128::MAX)]
#[case(1, u128::MAX)]
#[case(u128::MAX, u128::MAX)]
#[case(u128::MAX - 1, u128::MAX)]
#[case(10, 500)]
fn valid_amount_range_json(#[case] min: u128, #[case] max: u128) {
    serde_json::from_value::<ValidAmountRange<BorrowAsset>>(json!({
        "minimum": U128(min),
        "maximum": U128(max),
    }))
    .unwrap();
}

/// A baseline configuration that passes [`MarketConfiguration::validate`].
/// Validation tests mutate a single field to drive it out of bounds.
fn valid_configuration() -> MarketConfiguration {
    MarketConfiguration {
        time_chunk_configuration: TimeChunkConfiguration::new(600_000),
        borrow_asset: FungibleAsset::nep141("borrow.near".parse().unwrap()),
        collateral_asset: FungibleAsset::nep141("collateral.near".parse().unwrap()),
        price_oracle_configuration: PriceOracleConfiguration {
            account_id: "pyth-oracle.near".parse().unwrap(),
            collateral_asset_price_id: PriceIdentifier([0xcc; 32]),
            collateral_asset_decimals: 24,
            borrow_asset_price_id: PriceIdentifier([0xbb; 32]),
            borrow_asset_decimals: 24,
            price_maximum_age_s: 60,
        },
        borrow_mcr_maintenance: dec!("1.25"),
        borrow_mcr_liquidation: dec!("1.2"),
        borrow_asset_maximum_usage_ratio: dec!("0.99"),
        borrow_origination_fee: Fee::zero(),
        borrow_interest_rate_strategy: InterestRateStrategy::linear(dec!("0.1"), dec!("0.1"))
            .unwrap(),
        borrow_maximum_duration_ms: None,
        borrow_range: (1, None).try_into().unwrap(),
        supply_range: (1, None).try_into().unwrap(),
        supply_withdrawal_range: (1, None).try_into().unwrap(),
        supply_withdrawal_fee: TimeBasedFee::zero(),
        yield_weights: YieldWeights::new_with_supply_weight(9)
            .with_static("revenue.tmplr.near".parse().unwrap(), 1),
        protocol_account_id: "revenue.tmplr.near".parse().unwrap(),
        liquidation_maximum_spread: dec!("0.05"),
    }
}

#[test]
fn valid_configuration_passes_validation() {
    valid_configuration().validate().unwrap();
}

#[test]
fn borrow_asset_is_collateral_asset() {
    let mut c = valid_configuration();
    c.borrow_asset = c.collateral_asset.clone().coerce();
    assert_eq!(
        c.validate().unwrap_err().to_string(),
        "Invalid configuration field `borrow_asset`: must not equal `collateral_asset`",
    );
}

#[test]
fn borrow_interest_rate_strategy_exceed_apy_limit() {
    let mut c = valid_configuration();
    c.borrow_interest_rate_strategy =
        InterestRateStrategy::linear(dec!("0"), dec!("100001")).unwrap();
    assert_eq!(
        c.validate().unwrap_err().to_string(),
        "Invalid configuration field `borrow_interest_rate_strategy`: out of bounds",
    );
}

#[test]
fn borrow_mcr_maintenance_less_than_1() {
    let mut c = valid_configuration();
    c.borrow_mcr_maintenance = dec!("0.99");
    assert_eq!(
        c.validate().unwrap_err().to_string(),
        "Invalid configuration field `borrow_mcr_maintenance`: out of bounds",
    );
}

#[test]
fn borrow_mcr_maintenance_less_than_borrow_mcr_liquidation() {
    let mut c = valid_configuration();
    c.borrow_mcr_maintenance = dec!("1.2");
    c.borrow_mcr_liquidation = dec!("1.200000001");
    assert_eq!(
        c.validate().unwrap_err().to_string(),
        "Invalid configuration field `borrow_mcr_maintenance`: out of bounds",
    );
}

#[test]
fn borrow_mcr_liquidation_less_than_1() {
    let mut c = valid_configuration();
    c.borrow_mcr_liquidation = dec!("0.99");
    assert_eq!(
        c.validate().unwrap_err().to_string(),
        "Invalid configuration field `borrow_mcr_liquidation`: out of bounds",
    );
}

#[test]
fn borrow_asset_maximum_usage_ratio_is_zero() {
    let mut c = valid_configuration();
    c.borrow_asset_maximum_usage_ratio = dec!("0");
    assert_eq!(
        c.validate().unwrap_err().to_string(),
        "Invalid configuration field `borrow_asset_maximum_usage_ratio`: out of bounds",
    );
}

#[test]
fn borrow_asset_maximum_usage_ratio_greater_than_1() {
    let mut c = valid_configuration();
    c.borrow_asset_maximum_usage_ratio = dec!("1.0001");
    assert_eq!(
        c.validate().unwrap_err().to_string(),
        "Invalid configuration field `borrow_asset_maximum_usage_ratio`: out of bounds",
    );
}

#[test]
fn withdrawal_minimum_greater_than_supply_minimum() {
    let mut c = valid_configuration();
    c.supply_range = (1, None).try_into().unwrap();
    c.supply_withdrawal_range = (2, None).try_into().unwrap();
    assert_eq!(
        c.validate().unwrap_err().to_string(),
        "Invalid configuration field `supply_withdrawal_range.minimum`: out of bounds",
    );
}

#[test]
fn withdrawal_fee_greater_than_withdrawal_minimum() {
    let mut c = valid_configuration();
    c.supply_range = (2, None).try_into().unwrap();
    c.supply_withdrawal_range = (2, None).try_into().unwrap();
    c.supply_withdrawal_fee = TimeBasedFee {
        fee: Fee::Flat(100.into()),
        duration: 100.into(),
        behavior: TimeBasedFeeFunction::Linear,
    };
    assert_eq!(
        c.validate().unwrap_err().to_string(),
        "Invalid configuration field `supply_withdrawal_fee.fee`: out of bounds",
    );
}

#[test]
fn liquidation_maximum_spread_greater_than_1() {
    let mut c = valid_configuration();
    c.liquidation_maximum_spread = dec!("2");
    assert_eq!(
        c.validate().unwrap_err().to_string(),
        "Invalid configuration field `liquidation_maximum_spread`: out of bounds",
    );
}

#[test]
fn liquidation_maximum_spread_mcr_underflow() {
    let mut c = valid_configuration();
    c.borrow_mcr_maintenance = dec!("1.5");
    c.borrow_mcr_liquidation = dec!("1.1");
    c.liquidation_maximum_spread = dec!("0.1");
    assert_eq!(
        c.validate().unwrap_err().to_string(),
        "Invalid configuration field `liquidation_maximum_spread`: out of bounds",
    );
}

// `valid_configuration` has maintenance MCR 1.25, liquidation MCR 1.2, and
// no maximum borrow duration.

#[test]
fn borrow_status_healthy_at_or_above_maintenance() {
    let c = valid_configuration();
    assert_eq!(
        c.borrow_status(Some(dec!("1.5")), None::<u64>, 0),
        BorrowStatus::Healthy,
    );
    // The maintenance threshold itself is healthy (comparison is strict).
    assert_eq!(
        c.borrow_status(Some(dec!("1.25")), None::<u64>, 0),
        BorrowStatus::Healthy,
    );
}

#[test]
fn borrow_status_maintenance_required_between_thresholds() {
    let c = valid_configuration();
    assert_eq!(
        c.borrow_status(Some(dec!("1.24")), None::<u64>, 0),
        BorrowStatus::MaintenanceRequired,
    );
    // The liquidation threshold itself is not yet liquidatable.
    assert_eq!(
        c.borrow_status(Some(dec!("1.2")), None::<u64>, 0),
        BorrowStatus::MaintenanceRequired,
    );
}

#[test]
fn borrow_status_liquidation_when_undercollateralized() {
    let c = valid_configuration();
    assert_eq!(
        c.borrow_status(Some(dec!("1.19")), None::<u64>, 0),
        BorrowStatus::Liquidation(LiquidationReason::Undercollateralization),
    );
}

#[test]
fn borrow_status_healthy_without_ratio_or_duration_limit() {
    let c = valid_configuration();
    assert_eq!(
        c.borrow_status(None, None::<u64>, 1_000),
        BorrowStatus::Healthy,
    );
}

#[test]
fn borrow_status_liquidation_on_expiration_overrides_ratio() {
    let mut c = valid_configuration();
    c.borrow_maximum_duration_ms = Some(1_000.into());
    // Past the maximum duration: expiration liquidation regardless of a
    // healthy collateralization ratio.
    assert_eq!(
        c.borrow_status(Some(dec!("5")), Some(0u64), 2_000),
        BorrowStatus::Liquidation(LiquidationReason::Expiration),
    );
    // Within the maximum duration: the healthy ratio stands.
    assert_eq!(
        c.borrow_status(Some(dec!("5")), Some(0u64), 500),
        BorrowStatus::Healthy,
    );
}

#[test]
fn single_snapshot_maximum_interest() {
    let c = valid_configuration();

    let actual = c.single_snapshot_maximum_interest();

    let apr = dec!("0.1");
    let single_snapshot_duration_ms = dec!("600000");
    let expected = apr * single_snapshot_duration_ms / (1000u32 * 60 * 60 * 24) / dec!("365.2425");

    assert!(actual.abs_diff(expected) < Decimal::ONE.mul_pow10(-34).unwrap());
}

fn price_pair(
    collateral: i64,
    collateral_expo: i32,
    collateral_decimals: i32,
    borrow: i64,
    borrow_expo: i32,
    borrow_decimals: i32,
) -> PricePair {
    PricePair::new(
        &Price {
            price: collateral.into(),
            conf: 0.into(),
            expo: collateral_expo,
            publish_time: PythTimestamp::from_secs(10),
        },
        collateral_decimals,
        &Price {
            price: borrow.into(),
            conf: 0.into(),
            expo: borrow_expo,
            publish_time: PythTimestamp::from_secs(10),
        },
        borrow_decimals,
    )
    .unwrap()
}

// `valid_configuration` has `liquidation_maximum_spread` 0.05, so the
// minimum acceptable amount is `ceil(0.95 * amount * collateral / borrow)`.
#[rstest]
#[case(2, 1, 100, 190)] // 0.95 * 200 exact
#[case(1, 3, 100, 32)] // ceil(0.95 * 33.333…) = ceil(31.666…)
#[case(1, 1, 1, 1)] // ceil(0.95) rounds a sub-unit remainder up
fn minimum_acceptable_liquidation_amount(
    #[case] collateral_price: i64,
    #[case] borrow_price: i64,
    #[case] amount: u128,
    #[case] expected: u128,
) {
    let actual = valid_configuration().minimum_acceptable_liquidation_amount(
        CollateralAssetAmount::new(amount),
        &price_pair(collateral_price, 24, 24, borrow_price, 24, 24),
    );
    assert_eq!(actual, Some(BorrowAssetAmount::new(expected)));
}

#[test]
fn minimum_acceptable_liquidation_amount_normalizes_unequal_scales() {
    // Collateral base units are worth 2e-8; borrow base units are worth
    // 1e-13. One collateral base unit converts to 200_000 borrow base units.
    let actual = valid_configuration().minimum_acceptable_liquidation_amount(
        CollateralAssetAmount::new(1),
        &price_pair(2, -2, 6, 1, -5, 8),
    );
    assert_eq!(actual, Some(BorrowAssetAmount::new(190_000)));
}

#[test]
fn minimum_acceptable_liquidation_amount_zero_spread_is_full_value() {
    let mut c = valid_configuration();
    c.liquidation_maximum_spread = dec!("0");
    assert_eq!(
        c.minimum_acceptable_liquidation_amount(
            CollateralAssetAmount::new(100),
            &price_pair(2, 24, 24, 1, 24, 24),
        ),
        Some(BorrowAssetAmount::new(200)),
    );
}
