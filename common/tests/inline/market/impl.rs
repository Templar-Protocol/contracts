use near_sdk::{test_utils::*, testing_env, VMContext};
use templar_primitives::dec;

use crate::{
    asset::FungibleAsset,
    borrow::InitialBorrow,
    fee::{Fee, TimeBasedFee},
    interest_rate_strategy::InterestRateStrategy,
    market::{PriceOracleConfiguration, Withdrawal, YieldWeights},
    oracle::pyth::{PriceIdentifier, PythTimestamp},
    price::PricePair,
    supply::WithdrawalAttempt,
    time_chunk::TimeChunkConfiguration,
};

use super::*;

fn configuration() -> MarketConfiguration {
    MarketConfiguration {
        time_chunk_configuration: TimeChunkConfiguration::new(1),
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
        borrow_asset_maximum_usage_ratio: dec!("0.9"),
        borrow_origination_fee: Fee::Proportional(dec!("0.25")),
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

fn price_pair(collateral: i64, borrow: i64) -> PricePair {
    PricePair::new(
        &crate::oracle::pyth::Price {
            price: collateral.into(),
            conf: 0.into(),
            expo: 24,
            publish_time: PythTimestamp::from_secs(10),
        },
        24,
        &crate::oracle::pyth::Price {
            price: borrow.into(),
            conf: 0.into(),
            expo: 24,
            publish_time: PythTimestamp::from_secs(10),
        },
        24,
    )
    .unwrap()
}

struct TestMarketController {
    pub context: VMContext,
    pub market: Market,
}

impl TestMarketController {
    pub fn print(&self) {
        eprintln!(
            "Available: {}",
            self.market.get_borrow_asset_available_to_borrow(),
        );
        eprintln!("Balance: {}", self.market.borrow_asset_balance);
        eprintln!("Borrowed: {}", self.market.borrow_asset_borrowed);
        eprintln!("Supply: {}", self.market.borrow_asset_deposited_active);
        eprintln!("Paid to fees: {}", self.market.borrow_asset_paid_to_fees);
        eprintln!("{:#?}", self.market.borrow_asset_deposited_incoming);
    }

    pub fn new(configuration: MarketConfiguration) -> Self {
        let context = VMContextBuilder::new()
            .block_timestamp(1_000_000_000_000)
            .build();
        testing_env!(context.clone());

        let market = Market::new(b"m", configuration);

        Self { context, market }
    }

    pub fn tick(&mut self) -> SnapshotProof {
        self.context.block_timestamp += 1_000_000;
        testing_env!(self.context.clone());
        self.market.snapshot()
    }

    pub fn supply(&mut self, account: AccountId, amount: u128) {
        let snapshot = self.tick();
        let mut supply_position = self
            .market
            .get_or_create_supply_position_guard(snapshot, account);
        let yield_proof = supply_position.accumulate_yield();
        supply_position.record_deposit(yield_proof, amount.into(), env::block_timestamp_ms());
    }

    pub fn collateralize(&mut self, account: AccountId, amount: u128) {
        let snapshot_proof = self.tick();
        let mut borrow_position = self
            .market
            .get_or_create_borrow_position_guard(snapshot_proof, account);
        let interest_proof = borrow_position.accumulate_interest();
        borrow_position.record_collateral_asset_deposit(interest_proof, amount.into());
    }

    pub fn borrow_initial(&mut self, account_id: AccountId, amount: u128) -> InitialBorrow {
        let snapshot = self.tick();
        let mut borrow_position = self
            .market
            .borrow_position_guard(snapshot, account_id)
            .unwrap();
        let interest_proof = borrow_position.accumulate_interest();
        borrow_position
            .record_borrow_initial(
                snapshot,
                interest_proof,
                amount.into(),
                &price_pair(1, 1),
                env::block_timestamp_ms(),
            )
            .unwrap()
    }

    pub fn borrow_final(&mut self, account_id: AccountId, initial: &InitialBorrow) {
        let snapshot = self.tick();
        let mut borrow_position = self
            .market
            .borrow_position_guard(snapshot, account_id)
            .unwrap();
        let interest_proof = borrow_position.accumulate_interest();
        borrow_position.record_borrow_final(
            snapshot,
            interest_proof,
            initial,
            true,
            env::block_timestamp_ms(),
        );
    }

    pub fn accumulate_interest(&mut self, account_id: AccountId) -> BorrowPosition {
        let snapshot = self.tick();
        let mut borrow_position = self
            .market
            .borrow_position_guard(snapshot, account_id)
            .unwrap();
        let _ = borrow_position.accumulate_interest();
        borrow_position.inner().clone()
    }

    pub fn repay(
        &mut self,
        account_id: AccountId,
        amount: impl Into<BorrowAssetAmount>,
    ) -> BorrowAssetAmount {
        let snapshot = self.tick();
        let mut borrow_position = self
            .market
            .borrow_position_guard(snapshot, account_id)
            .unwrap();
        let interest_proof = borrow_position.accumulate_interest();
        borrow_position.record_repay(interest_proof, amount.into())
    }

    pub fn withdraw_collateral_initial(&mut self, account_id: AccountId, amount: u128) {
        let snapshot = self.tick();
        let mut borrow_position = self
            .market
            .borrow_position_guard(snapshot, account_id)
            .unwrap();
        let interest_proof = borrow_position.accumulate_interest();
        borrow_position.record_collateral_asset_withdrawal_initial(interest_proof, amount.into());
    }

    pub fn withdraw_collateral_final(&mut self, account_id: AccountId, amount: u128) {
        let snapshot = self.tick();
        let mut borrow_position = self
            .market
            .borrow_position_guard(snapshot, account_id)
            .unwrap();
        let interest_proof = borrow_position.accumulate_interest();
        borrow_position.record_collateral_asset_withdrawal_final(
            interest_proof,
            amount.into(),
            true,
        );
    }

    pub fn liquidate(
        &mut self,
        liquidator_id: AccountId,
        position_id: AccountId,
        send: u128,
        request: u128,
        price_pair: &PricePair,
    ) {
        let snapshot = self.tick();
        let mut borrow_position = self
            .market
            .borrow_position_guard(snapshot, position_id)
            .unwrap();
        let interest_proof = borrow_position.accumulate_interest();
        let liquidation = borrow_position
            .record_liquidation(
                interest_proof,
                liquidator_id,
                send.into(),
                Some(request.into()),
                price_pair,
                env::block_timestamp_ms(),
            )
            .unwrap();
        assert_eq!(u128::from(liquidation.liquidated), request);
    }

    pub fn accumulate_yield(&mut self, account_id: AccountId) -> SupplyPosition {
        let snapshot = self.tick();
        let mut supply_position = self
            .market
            .supply_position_guard(snapshot, account_id)
            .unwrap();
        let _ = supply_position.accumulate_yield();
        supply_position.inner().clone()
    }

    pub fn withdraw_supply_initial(
        &mut self,
        account_id: AccountId,
        amount: u128,
    ) -> WithdrawalAttempt {
        let snapshot = self.tick();
        let mut supply_position = self
            .market
            .supply_position_guard(snapshot, account_id)
            .unwrap();
        let proof = supply_position.accumulate_yield();
        supply_position.record_withdrawal_initial(proof, amount.into(), env::block_timestamp_ms())
    }

    pub fn withdraw_supply_final(&mut self, account_id: AccountId, initial: &Withdrawal) {
        let snapshot = self.tick();
        let mut supply_position = self
            .market
            .supply_position_guard(snapshot, account_id)
            .unwrap();
        supply_position.record_withdrawal_final(initial, true);
    }
}

#[test]
fn balance_1() {
    let supplier: AccountId = "supply.near".parse().unwrap();
    let borrower: AccountId = "borrow.near".parse().unwrap();

    let mut c = TestMarketController::new(configuration());

    // Supply
    c.supply(supplier.clone(), 10_000_000);
    assert_eq!(c.market.borrow_asset_balance, 10_000_000.into());
    assert_eq!(
        c.market.get_borrow_asset_available_to_borrow(),
        0.into(),
        "still incoming, not yet active",
    );

    c.collateralize(borrower.clone(), 4_000_000);
    assert_eq!(c.market.borrow_asset_balance, 10_000_000.into());
    assert_eq!(
        c.market.get_borrow_asset_available_to_borrow(),
        9_000_000.into()
    );

    let initial = c.borrow_initial(borrower.clone(), 2_000_000);
    c.print();
    assert_eq!(c.market.borrow_asset_balance, 8_000_000.into());
    assert_eq!(
        c.market.get_borrow_asset_available_to_borrow(),
        7_000_000.into()
    );

    c.borrow_final(borrower.clone(), &initial);
    assert_eq!(c.market.borrow_asset_borrowed, 2_000_000.into());
    assert_eq!(c.market.borrow_asset_balance, 8_000_000.into());
    assert_eq!(
        c.market.get_borrow_asset_available_to_borrow(),
        7_000_000.into()
    );

    // Repay half
    c.repay(borrower.clone(), 1_500_000);
    assert_eq!(c.market.borrow_asset_borrowed, 1_000_000.into());
    assert_eq!(c.market.borrow_asset_balance, 9_500_000.into());
    assert_eq!(
        c.market.get_borrow_asset_available_to_borrow(),
        8_000_000.into()
    );

    // Withdraw half of collateral: initial
    c.withdraw_collateral_initial(borrower.clone(), 2_000_000);
    assert_eq!(c.market.borrow_asset_balance, 9_500_000.into());
    assert_eq!(
        c.market.get_borrow_asset_available_to_borrow(),
        8_000_000.into()
    );

    // Withdraw half of collateral: final
    c.withdraw_collateral_final(borrower.clone(), 2_000_000);
    assert_eq!(c.market.borrow_asset_balance, 9_500_000.into());
    assert_eq!(
        c.market.get_borrow_asset_available_to_borrow(),
        8_000_000.into()
    );

    // Liquidate the position
    let liquidator: AccountId = "liquidator.near".parse().unwrap();
    c.liquidate(
        liquidator.clone(),
        borrower.clone(),
        1_000_000,
        2_000_000,
        &price_pair(1, 2),
    );
    assert_eq!(c.market.borrow_asset_balance, 10_500_000.into());
    assert_eq!(
        c.market.get_borrow_asset_available_to_borrow(),
        9_000_000.into()
    );

    // Supply yield compounding
    let expected_yield_amount: BorrowAssetAmount = (500_000 * 9 / 10).into();
    let yield_amount = c
        .accumulate_yield(supplier.clone())
        .borrow_asset_yield
        .get_total();
    assert_eq!(yield_amount, expected_yield_amount);
    assert_eq!(
        c.market.borrow_asset_balance,
        10_500_000.into(),
        "Yield compounding does not affect the market's recorded balance",
    );
    assert_eq!(
        c.market.get_borrow_asset_available_to_borrow(),
        BorrowAssetAmount::new(9_000_000), // should still be in incoming
    );

    c.tick(); // move incoming to active
    assert_eq!(c.market.borrow_asset_balance, 10_500_000.into());
    assert_eq!(c.market.borrow_asset_deposited_active, 10_000_000.into());
    // assert_eq!(c.market.supply.r#virtual(), 450_000.into());
    assert_eq!(
        c.market.get_borrow_asset_available_to_borrow(),
        BorrowAssetAmount::new(10_000_000 * 9 / 10),
    );

    // Withdraw supply: initial
    let initial = c.withdraw_supply_initial(supplier.clone(), 10_450_000);
    let initial = match initial {
        WithdrawalAttempt::Full(initial) => initial,
        a => {
            panic!("Should be full withdrawal: {a:?}");
        }
    };
    assert_eq!(c.market.borrow_asset_balance, 50_000.into());
    assert_eq!(c.market.get_borrow_asset_available_to_borrow(), 0.into());

    // Withdraw supply: final
    c.withdraw_supply_final(supplier.clone(), &initial);
    assert_eq!(c.market.borrow_asset_balance, 50_000.into());
    assert_eq!(c.market.get_borrow_asset_available_to_borrow(), 0.into());
}

#[rstest::rstest]
#[should_panic = "InsufficientBorrowAssetAvailable"]
#[case(65_000_000)]
#[case(63_500_000)]
fn balance_2(#[case] second_borrow_amount: u128) {
    let mut configuration = configuration();

    configuration.borrow_origination_fee = Fee::Flat(15_000_000.into());
    configuration.borrow_interest_rate_strategy = InterestRateStrategy::zero();
    configuration.borrow_asset_maximum_usage_ratio = Decimal::ONE;

    let mut c = TestMarketController::new(configuration);

    let supply_id: AccountId = "supply.near".parse().unwrap();
    let borrow_id: AccountId = "borrow.near".parse().unwrap();
    let borrow_2_id: AccountId = "borrow2.near".parse().unwrap();

    // Supply 100
    c.supply(supply_id.clone(), 100_000_000);
    assert_eq!(c.market.borrow_asset_balance, 100_000_000.into());
    assert_eq!(
        c.market.get_borrow_asset_available_to_borrow(),
        0.into() // still in incoming
    );

    // Collateralize 200
    c.collateralize(borrow_id.clone(), 200_000_000);
    assert_eq!(c.market.borrow_asset_balance, 100_000_000.into());
    assert_eq!(
        c.market.get_borrow_asset_available_to_borrow(),
        100_000_000.into()
    );

    // Borrow 100 initial
    let initial = c.borrow_initial(borrow_id.clone(), 100_000_000);
    assert_eq!(c.market.borrow_asset_balance, 0.into());
    assert_eq!(c.market.get_borrow_asset_available_to_borrow(), 0.into());

    // Borrow final
    c.borrow_final(borrow_id.clone(), &initial);
    assert_eq!(c.market.borrow_asset_balance, 0.into());
    assert_eq!(c.market.get_borrow_asset_available_to_borrow(), 0.into());

    // Borrow repay 100% + fees
    let amount_repaid = c
        .accumulate_interest(borrow_id.clone())
        .get_total_borrow_asset_liability();
    let amount_remaining = c.repay(borrow_id.clone(), amount_repaid);
    assert_eq!(amount_remaining, 0.into());
    assert_eq!(c.market.borrow_asset_balance, amount_repaid);
    assert_eq!(
        c.market.get_borrow_asset_available_to_borrow(),
        100_000_000.into()
    );

    // Supplier withdraws 50: initial
    let yield_amount = c
        .accumulate_yield(supply_id.clone())
        .borrow_asset_yield
        .get_total();
    assert_eq!(
        c.market.get_borrow_asset_available_to_borrow(),
        BorrowAssetAmount::new(100_000_000)
    );
    let withdrawal = c.withdraw_supply_initial(supply_id.clone(), 50_000_000);
    let WithdrawalAttempt::Full(withdrawal) = withdrawal else {
        panic!("Expected full withdrawal");
    };
    assert_eq!(
        c.market.borrow_asset_balance,
        amount_repaid - BorrowAssetAmount::new(50_000_000),
    );
    c.print();
    assert_eq!(
        BorrowAssetAmount::new(50_000_000) + yield_amount,
        63_500_000.into(),
    );
    assert_eq!(
        c.market.get_borrow_asset_available_to_borrow(),
        63_500_000.into(),
    );

    // Supply withdrawal final
    c.withdraw_supply_final(supply_id.clone(), &withdrawal);
    c.print();
    assert_eq!(
        c.market.borrow_asset_balance,
        amount_repaid - BorrowAssetAmount::new(50_000_000),
    );
    assert_eq!(c.market.borrow_asset_deposited_incoming.len(), 0);
    assert_eq!(
        c.market.get_borrow_asset_available_to_borrow(),
        63_500_000.into(),
    );

    c.accumulate_yield(supply_id.clone());
    c.print();
    assert_eq!(
        c.market.get_borrow_asset_available_to_borrow(),
        63_500_000.into(),
    );

    // Collateralize2 200
    c.collateralize(borrow_2_id.clone(), 200_000_000);
    assert_eq!(
        c.market.borrow_asset_balance,
        amount_repaid - BorrowAssetAmount::new(50_000_000),
    );
    assert_eq!(
        c.market.get_borrow_asset_available_to_borrow(),
        63_500_000.into(),
    );

    c.print();

    // Borrow2 initial
    let initial = c.borrow_initial(borrow_2_id.clone(), second_borrow_amount);
    assert_eq!(
        c.market.borrow_asset_balance,
        amount_repaid - BorrowAssetAmount::new(50_000_000) - second_borrow_amount,
    );
    assert_eq!(
        c.market.get_borrow_asset_available_to_borrow(),
        BorrowAssetAmount::new(63_500_000) - second_borrow_amount,
    );

    eprintln!("Borrow2 final");
    eprintln!("{initial:?}");
    eprintln!("{}", c.market.borrow_asset_borrowed_in_flight);

    // Borrow2 final
    c.borrow_final(borrow_2_id.clone(), &initial);
    assert_eq!(
        c.market.borrow_asset_balance,
        amount_repaid - BorrowAssetAmount::new(50_000_000) - second_borrow_amount,
    );

    c.print();
}

#[test]
fn balance_3() {
    let mut configuration = configuration();
    configuration.borrow_origination_fee = Fee::Flat(10_000_000.into());
    configuration.borrow_interest_rate_strategy = InterestRateStrategy::zero();
    configuration.yield_weights = YieldWeights::new_with_supply_weight(1);
    configuration.borrow_asset_maximum_usage_ratio = Decimal::ONE;

    let supply_id: AccountId = "supply.near".parse().unwrap();
    let borrow_id: AccountId = "borrow.near".parse().unwrap();

    let mut c = TestMarketController::new(configuration);

    // Supply
    c.supply(supply_id.clone(), 100_000_000);
    assert_eq!(c.market.borrow_asset_balance, 100_000_000.into());
    assert_eq!(
        c.market.get_borrow_asset_available_to_borrow(),
        0.into(),
        "still incoming, not yet active",
    );

    // Collateralize
    c.collateralize(borrow_id.clone(), 100_000_000);
    assert_eq!(c.market.borrow_asset_balance, 100_000_000.into());
    assert_eq!(
        c.market.get_borrow_asset_available_to_borrow(),
        100_000_000.into()
    );

    // Borrow: initial
    let initial = c.borrow_initial(borrow_id.clone(), 60_000_000);
    c.print();
    assert_eq!(c.market.borrow_asset_balance, 40_000_000.into());
    assert_eq!(
        c.market.get_borrow_asset_available_to_borrow(),
        40_000_000.into()
    );

    // Borrow: final
    c.borrow_final(borrow_id.clone(), &initial);
    assert_eq!(c.market.borrow_asset_borrowed, 60_000_000.into());
    assert_eq!(c.market.borrow_asset_balance, 40_000_000.into());
    assert_eq!(
        c.market.get_borrow_asset_available_to_borrow(),
        40_000_000.into()
    );

    c.accumulate_yield(supply_id.clone())
        .borrow_asset_yield
        .get_total();
    assert_eq!(c.market.borrow_asset_borrowed, 60_000_000.into());
    assert_eq!(c.market.borrow_asset_balance, 40_000_000.into());
    assert_eq!(
        c.market.get_borrow_asset_available_to_borrow(),
        40_000_000.into()
    );

    c.tick();
    c.tick();
    c.print();

    assert_eq!(c.market.borrow_asset_borrowed, 60_000_000.into());
    assert_eq!(c.market.borrow_asset_balance, 40_000_000.into());
    assert_eq!(
        c.market.get_borrow_asset_available_to_borrow(),
        40_000_000.into()
    );
}
