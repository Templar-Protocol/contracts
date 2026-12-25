use super::Locker;
use crate::vault::MarketId;
use near_sdk::{test_utils::VMContextBuilder, testing_env};

#[test]
fn lock_unlock_and_clear_track_state() {
    testing_env!(VMContextBuilder::new().build());

    let first = MarketId(1);
    let second = MarketId(2);
    let mut locker = Locker::default();

    locker.lock(first);
    locker.lock(second);
    assert!(locker.is_locked(first));
    assert!(locker.is_locked(second));
    assert!(locker.is_locked_all());

    locker.unlock(first);
    assert!(!locker.is_locked(first));
    assert!(locker.is_locked(second));

    locker.clear();
    assert!(!locker.is_locked_all());
    assert!(!locker.is_locked(second));
}

#[test]
fn unlock_only_emits_when_state_changes() {
    testing_env!(VMContextBuilder::new().build());

    let market = MarketId(7);
    let mut locker = Locker::default();

    locker.unlock(market);
    assert!(near_sdk::test_utils::get_logs().is_empty());

    locker.lock(market);
    locker.unlock(market);

    let logs = near_sdk::test_utils::get_logs().join("\n");
    assert!(logs.contains("\"event\":\"lock_change\""));
    assert!(logs.contains("\"is_locked\":false"));
}
