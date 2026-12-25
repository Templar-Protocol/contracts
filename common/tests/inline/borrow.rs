use near_sdk::{env, serde_json, test_utils::VMContextBuilder, testing_env};
use rstest::rstest;

use crate::{
    asset::FungibleAsset,
    fee::{Fee, TimeBasedFee},
    interest_rate_strategy::InterestRateStrategy,
    market::{MarketConfiguration, PriceOracleConfiguration, YieldWeights},
    oracle::pyth::{self, PriceIdentifier},
    snapshot::Snapshot,
    time_chunk::{TimeChunk, TimeChunkConfiguration},
};

use super::*;

/// Build a minimal valid market configuration. The interest-rate strategy
/// is irrelevant to [`calculate_interest`] because the test overwrites the
/// `interest_rate` of each finalized snapshot directly.
fn interest_test_configuration() -> MarketConfiguration {
    use templar_primitives::dec;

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
        borrow_interest_rate_strategy: InterestRateStrategy::zero(),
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

/// Push a finalized snapshot with an explicitly chosen end timestamp and
/// interest rate. Only `end_timestamp_ms`, `interest_rate`, and
/// `time_chunk` (for panic messages) feed into [`calculate_interest`]; the
/// remaining balance fields are irrelevant and left at zero.
fn push_finalized_snapshot(market: &mut Market, end_timestamp_ms: u64, interest_rate: Decimal) {
    market.finalized_snapshots.push(Snapshot {
        time_chunk: TimeChunk(end_timestamp_ms.into()),
        end_timestamp_ms: end_timestamp_ms.into(),
        borrow_asset_deposited_active: 0.into(),
        borrow_asset_borrowed: 0.into(),
        collateral_asset_deposited: 0.into(),
        yield_distribution: BorrowAssetAmount::zero(),
        interest_rate,
    });
}

/// Deterministic, node-free unit test of the interest-accrual math in
/// [`BorrowPositionRef::calculate_interest`].
///
/// The market is constructed in the in-process near-sdk test VM (no neard
/// sandbox). `Market::new` pushes finalized snapshot #0, whose
/// `end_timestamp_ms` is the construction block timestamp (`T0`). We then
/// push two more finalized snapshots at chosen timestamps with chosen
/// interest rates, and build a borrow position whose interest accumulator
/// begins at snapshot index 1 (so accrual spans snapshots #1 and #2).
///
/// For each finalized snapshot the function accrues:
///     principal * interest_rate * duration_ms * YEAR_PER_MS
/// where `duration_ms` is the gap to the previous snapshot's end timestamp,
/// then returns `floor(sum)`.
///
/// The exact floored integer is pinned to `EXPECTED` below.
#[test]
fn calculate_interest_two_snapshots_exact() {
    const T0_MS: u64 = 1_000_000;
    const DURATION_1_MS: u64 = 2_592_000_000; // 30 days
    const DURATION_2_MS: u64 = 5_184_000_000; // 60 days
    const T1_MS: u64 = T0_MS + DURATION_1_MS;
    const T2_MS: u64 = T1_MS + DURATION_2_MS;
    const PRINCIPAL: u128 = 1_000_000_000_000;
    // Pin the exact integer so this is not merely a re-run of the impl.
    const EXPECTED: u128 = 41_068_605_104;

    let rate_1 = templar_primitives::dec!("0.10");
    let rate_2 = templar_primitives::dec!("0.20");

    // In-process near-sdk VM: set the construction-time block timestamp so
    // that finalized snapshot #0 lands at T0_MS (block timestamp is in ns).
    let context = VMContextBuilder::new()
        .block_timestamp(T0_MS * 1_000_000)
        .build();
    testing_env!(context);

    let mut market = Market::new(b"m", interest_test_configuration());
    // Sanity: Market::new pushed exactly one snapshot (#0) at T0_MS.
    assert_eq!(market.finalized_snapshots.len(), 1);
    assert_eq!(
        market.get_last_finalized_snapshot().end_timestamp_ms.0,
        T0_MS
    );

    push_finalized_snapshot(&mut market, T1_MS, rate_1); // index 1
    push_finalized_snapshot(&mut market, T2_MS, rate_2); // index 2
    assert_eq!(market.finalized_snapshots.len(), 3);

    // Borrow position with the chosen principal; its interest accumulator
    // starts at snapshot index 1, so accrual covers snapshots #1 and #2.
    let mut position = BorrowPosition::new(1);
    position.borrow_asset_principal = BorrowAssetAmount::new(PRINCIPAL);
    assert_eq!(position.interest.get_next_snapshot_index(), 1);

    let position_ref = BorrowPositionRef::new(&market, "borrower.near".parse().unwrap(), position);

    let record = position_ref.calculate_interest(u32::MAX);

    // Independently recompute the expected value with the exact same
    // fixed-point operations and accumulation order as the function under
    // test, so fixed-point rounding matches bit-for-bit.
    let principal = Decimal::from(PRINCIPAL);
    let mut expected_acc = Decimal::ZERO;
    expected_acc += principal * rate_1 * Decimal::from(DURATION_1_MS) * YEAR_PER_MS;
    expected_acc += principal * rate_2 * Decimal::from(DURATION_2_MS) * YEAR_PER_MS;
    let expected = expected_acc.to_u128_floor().unwrap();

    assert_eq!(
        expected, EXPECTED,
        "hand-derived Decimal computation drifted from the pinned literal",
    );

    assert_eq!(
        u128::from(record.amount),
        EXPECTED,
        "calculate_interest accrued the wrong amount",
    );
    // The accumulator advances to one-past the last consumed snapshot.
    assert_eq!(record.next_snapshot_index, 3);
}

#[rstest]
#[test]
fn liquidatable_collateral(
    #[values("1.2", "1.25", "1.5", "2")] mcr: Decimal,
    #[values(11, 1000, 1005, 999_999)] collateral_price: i64,
    #[values(1000, 1005, 999_999)] borrow_price: i64,
    #[values(0, 10)] conf: u64,
) {
    use templar_primitives::dec;

    use crate::oracle::pyth::PythTimestamp;

    let c = VMContextBuilder::new()
        .block_timestamp(1_000_000_000_000_000)
        .build();
    testing_env!(c.clone());

    let configuration = MarketConfiguration {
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
        borrow_mcr_maintenance: mcr,
        borrow_mcr_liquidation: mcr,
        borrow_asset_maximum_usage_ratio: dec!("0.99"),
        borrow_origination_fee: Fee::zero(),
        borrow_interest_rate_strategy: InterestRateStrategy::zero(),
        borrow_maximum_duration_ms: None,
        borrow_range: (1, None).try_into().unwrap(),
        supply_range: (1, None).try_into().unwrap(),
        supply_withdrawal_range: (1, None).try_into().unwrap(),
        supply_withdrawal_fee: TimeBasedFee::zero(),
        yield_weights: YieldWeights::new_with_supply_weight(9)
            .with_static("revenue.tmplr.near".parse().unwrap(), 1),
        protocol_account_id: "revenue.tmplr.near".parse().unwrap(),
        liquidation_maximum_spread: dec!("0.05"),
    };

    let mut market = Market::new(b"m", configuration.clone());
    market.borrow_asset_deposited_active += BorrowAssetAmount::new(100_000_000_000);
    market.borrow_asset_balance += BorrowAssetAmount::new(100_000_000_000);
    let snapshot_proof = market.snapshot();

    let mut position = BorrowPositionGuard(BorrowPositionRef {
        market: &mut market,
        account_id: "borrower".parse().unwrap(),
        position: BorrowPosition::new(1),
    });

    let interest_proof = position.accumulate_interest();
    position
        .record_collateral_asset_deposit(interest_proof, CollateralAssetAmount::new(100_000_000));
    let initial_price_pair = PricePair::new(
        &pyth::Price {
            price: 5.into(),
            conf: 0.into(),
            expo: 24,
            publish_time: PythTimestamp::from_secs(10),
        },
        24,
        &pyth::Price {
            price: 1.into(),
            conf: 0.into(),
            expo: 24,
            publish_time: PythTimestamp::from_secs(10),
        },
        24,
    )
    .unwrap();
    assert_eq!(
        position.liquidatable_collateral(&initial_price_pair),
        CollateralAssetAmount::zero(),
    );
    let initial_borrow = position
        .record_borrow_initial(
            snapshot_proof,
            interest_proof,
            BorrowAssetAmount::new(85_000_000),
            &initial_price_pair,
            env::block_timestamp_ms(),
        )
        .unwrap();
    position.record_borrow_final(
        snapshot_proof,
        interest_proof,
        &initial_borrow,
        true,
        env::block_timestamp_ms(),
    );
    let price_pair = PricePair::new(
        &pyth::Price {
            price: collateral_price.into(),
            conf: conf.into(),
            expo: 24,
            publish_time: PythTimestamp::from_secs(10),
        },
        24,
        &pyth::Price {
            price: borrow_price.into(),
            conf: conf.into(),
            expo: 24,
            publish_time: PythTimestamp::from_secs(10),
        },
        24,
    )
    .unwrap();
    let starting_cr = position.inner().collateralization_ratio(&price_pair);
    eprintln!("Starting collateralization ratio: {starting_cr:?}");
    let liquidatable_collateral = position.liquidatable_collateral(&price_pair);

    let minimum_acceptable = configuration
        .minimum_acceptable_liquidation_amount(liquidatable_collateral, &price_pair)
        .unwrap();

    eprintln!("Liquidatable collateral: {liquidatable_collateral}");
    eprintln!("Minimum acceptable: {minimum_acceptable}");

    match collateral_price.ilog10().cmp(&borrow_price.ilog10()) {
        std::cmp::Ordering::Less => {
            // Completely underwater
            assert_eq!(
                liquidatable_collateral,
                CollateralAssetAmount::new(100_000_000),
                "All collateral should be eligible for liquidation"
            );
        }
        std::cmp::Ordering::Equal => {
            // Partial liquidation

            let _liquidation = position
                .record_liquidation(
                    interest_proof,
                    "liquidator".parse().unwrap(),
                    minimum_acceptable,
                    Some(liquidatable_collateral),
                    &price_pair,
                    env::block_timestamp_ms(),
                )
                .unwrap();

            let finishing_cr = position
                .inner()
                .collateralization_ratio(&price_pair)
                .unwrap();
            eprintln!("Finishing collateralization ratio: {finishing_cr}");
            eprintln!("Target MCR: {mcr}");

            assert!(finishing_cr >= mcr);
            let delta = finishing_cr.abs_diff(mcr);
            assert!(delta < Decimal::ONE.mul_pow10(-4).unwrap());
        }
        std::cmp::Ordering::Greater => {
            // No liquidation

            assert_eq!(
                liquidatable_collateral,
                CollateralAssetAmount::zero(),
                "No collateral should be liquidatable"
            );
        }
    }
}

#[test]
fn test_borrow_position_deserialize_new_format() {
    // New market format with interest field
    let json = r#"{
        "started_at_block_timestamp_ms": "1699564800000",
        "collateral_asset_deposit": "1000000000000000000000000",
        "borrow_asset_principal": "100000000",
        "interest": {
            "total": "0",
            "fraction_as_u128_dividend": "0",
            "next_snapshot_index": 42,
            "pending_estimate": "0"
        },
        "fees": "500000",
        "borrow_asset_in_flight": "50000000",
        "collateral_asset_in_flight": "0",
        "liquidation_lock": "0"
    }"#;

    let position: BorrowPosition =
        serde_json::from_str(json).expect("Failed to deserialize new format");
    assert_eq!(position.fees, BorrowAssetAmount::new(500_000));
    assert_eq!(
        position.get_borrow_asset_principal(),
        BorrowAssetAmount::new(50_000_000 + 100_000_000)
    );
}

#[test]
fn test_borrow_position_deserialize_old_format_with_borrow_asset_fees() {
    // Old market format with borrow_asset_fees instead of interest
    let json = r#"{
        "started_at_block_timestamp_ms": "1699564800000",
        "collateral_asset_deposit": "1000000000000000000000000",
        "borrow_asset_principal": "100000000",
        "borrow_asset_fees": {
            "total": "0",
            "fraction_as_u128_dividend": "0",
            "next_snapshot_index": 42,
            "pending_estimate": "0"
        },
        "fees": "500000",
        "borrow_asset_in_flight": "0",
        "collateral_asset_in_flight": "0",
        "liquidation_lock": "0"
    }"#;

    let position: BorrowPosition =
        serde_json::from_str(json).expect("Failed to deserialize old format");
    assert_eq!(position.fees, BorrowAssetAmount::new(500_000));
    assert_eq!(
        position.get_borrow_asset_principal(),
        BorrowAssetAmount::new(100_000_000)
    );
    assert_eq!(
        position.get_total_collateral_amount(),
        CollateralAssetAmount::new(1_000_000_000_000_000_000_000_000)
    );
}

#[test]
fn test_borrow_position_deserialize_defaults() {
    // Minimal JSON with only required fields, others should use defaults
    let json = r#"{
        "collateral_asset_deposit": "1000000000000000000000000",
        "borrow_asset_principal": "100000000",
        "interest": {
            "total": "0",
            "fraction_as_u128_dividend": "0",
            "next_snapshot_index": 42,
            "pending_estimate": "0"
        }
    }"#;

    let position: BorrowPosition =
        serde_json::from_str(json).expect("Failed to deserialize with defaults");
    assert_eq!(position.started_at_block_timestamp_ms, None);
    assert_eq!(position.fees, BorrowAssetAmount::new(0));
    assert_eq!(
        position.get_total_collateral_amount(),
        CollateralAssetAmount::new(1_000_000_000_000_000_000_000_000)
    );
}

// Backstop for `fuzz_borrow_overflow`: that target asserts correctness up
// to the boundary but cannot observe the abort itself (libfuzzer-sys
// aborts on panics before catch_unwind sees them). The contract's safety
// property — overflow on principal + in_flight aborts — is asserted here.
#[test]
#[should_panic(expected = "attempt to add with overflow")]
fn liability_overflow_aborts_on_principal_plus_in_flight() {
    let mut position = BorrowPosition::new(0);
    position.borrow_asset_principal = BorrowAssetAmount::new(u128::MAX);
    position.borrow_asset_in_flight = BorrowAssetAmount::new(1);
    let _ = position.get_total_borrow_asset_liability();
}

// Backstop for `fuzz_liquidations` (ENG-342). That target predicts and
// skips the `1 < cr < mcr` band when `mcr * (1 - spread) <= 1`, because the
// denominator `mcr * discount - 1` underflows there and libfuzzer-sys can't
// distinguish that abort from a real crash. The abort — the actual symptom
// of the tracked bug — is asserted here so the suppressed region is still
// pinned down. (`Decimal`'s U512 subtraction underflow panics with
// "arithmetic operation overflow", unlike a std-integer add.)
#[test]
#[should_panic(expected = "arithmetic operation overflow")]
fn liquidatable_collateral_denominator_underflow_aborts() {
    use templar_primitives::dec;

    use crate::oracle::pyth::PythTimestamp;

    // Equal prices/decimals ⇒ cr is the pure amount ratio. collateral=102,
    // liability=100 ⇒ cr=1.02, inside (1, mcr=1.05). With spread=0.1,
    // discount=0.9 and mcr*discount=0.945 <= 1, so `mcr*discount - 1`
    // underflows on unsigned `Decimal` subtraction.
    let price = pyth::Price {
        price: 1.into(),
        conf: 0.into(),
        expo: 0,
        publish_time: PythTimestamp::from_secs(0),
    };
    let price_pair = PricePair::new(&price, 0, &price, 0).unwrap();

    let mut position = BorrowPosition::new(0);
    position.collateral_asset_deposit = CollateralAssetAmount::new(102);
    position.borrow_asset_principal = BorrowAssetAmount::new(100);

    let _ = position.liquidatable_collateral(&price_pair, dec!("1.05"), dec!("0.1"));
}
