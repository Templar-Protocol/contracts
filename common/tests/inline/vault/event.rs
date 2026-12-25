use super::{Event, QueueAction, QueueStatus, Reason, UnbrickPhase};
use crate::vault::{IdleBalanceDelta, MarketId};
use near_sdk::{json_types::U128, test_utils::VMContextBuilder, testing_env, AccountId};

#[test]
fn helper_enums_keep_expected_debug_labels() {
    assert_eq!(format!("{:?}", Reason::NoRoom), "NoRoom");
    assert_eq!(format!("{:?}", QueueAction::Parked), "Parked");
    assert_eq!(format!("{:?}", QueueStatus::Empty), "Empty");
    assert_eq!(format!("{:?}", UnbrickPhase::Payout), "Payout");
}

#[test]
fn event_variants_can_be_constructed_and_emitted() {
    testing_env!(VMContextBuilder::new().build());

    Event::LockChange {
        is_locked: true,
        market: MarketId(7),
    }
    .emit();

    Event::IdleBalanceUpdated {
        prev: U128(10),
        delta: IdleBalanceDelta::Increase(U128(5)),
    }
    .emit();

    Event::UnbrickInvoked {
        phase: UnbrickPhase::Withdrawing,
        op_id: Some(1.into()),
        id: Some(2.into()),
    }
    .emit();

    Event::PayoutStopped {
        op_id: 1.into(),
        receiver: "receiver.testnet"
            .parse::<AccountId>()
            .expect("valid account id"),
        amount: U128(33),
        reason: Some(Reason::Other("stopped".to_string())),
    }
    .emit();
}
