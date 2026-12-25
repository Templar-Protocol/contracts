use near_sdk::AccountId;

use super::WithdrawalQueue;

#[test]
fn mut_head() {
    let mut wq = WithdrawalQueue::new(b"w");

    let alice: AccountId = "alice".parse().unwrap();
    let bob: AccountId = "bob".parse().unwrap();
    let charlie: AccountId = "charlie".parse().unwrap();

    wq.insert_or_update(&alice, 1.into());
    wq.insert_or_update(&bob, 2.into());
    wq.insert_or_update(&charlie, 3.into());

    wq.mut_head(|a| *a += 10).unwrap();
    assert_eq!(wq.len(), 3);

    assert_eq!(wq.get(&alice).unwrap(), 11.into());
    assert_eq!(wq.get(&bob).unwrap(), 2.into());
    assert_eq!(wq.get(&charlie).unwrap(), 3.into());
    assert_eq!(wq.remove(&alice).unwrap(), 11.into());
    assert_eq!(wq.len(), 2);

    wq.mut_head(|a| *a += 20).unwrap();
    assert_eq!(wq.get(&alice), None);
    assert_eq!(wq.get(&bob).unwrap(), 22.into());
    assert_eq!(wq.get(&charlie).unwrap(), 3.into());
    assert_eq!(wq.remove(&bob).unwrap(), 22.into());
    assert_eq!(wq.len(), 1);

    wq.mut_head(|a| *a += 30).unwrap();
    assert_eq!(wq.get(&alice), None);
    assert_eq!(wq.get(&bob), None);
    assert_eq!(wq.get(&charlie).unwrap(), 33.into());
    assert_eq!(wq.remove(&charlie).unwrap(), 33.into());
    assert_eq!(wq.len(), 0);
}

#[test]
fn withdrawal_remove() {
    let mut wq = WithdrawalQueue::new(b"w");

    let alice: AccountId = "alice".parse().unwrap();
    let bob: AccountId = "bob".parse().unwrap();
    let charlie: AccountId = "charlie".parse().unwrap();

    wq.insert_or_update(&alice, 1.into());
    wq.insert_or_update(&bob, 2.into());
    wq.insert_or_update(&charlie, 3.into());
    assert_eq!(wq.len(), 3);
    assert_eq!(wq.remove(&bob), Some(2.into()));
    assert_eq!(wq.len(), 2);
    assert_eq!(wq.remove(&charlie), Some(3.into()));
    assert_eq!(wq.len(), 1);
    assert_eq!(wq.remove(&alice), Some(1.into()));
    assert_eq!(wq.len(), 0);
}

#[test]
fn withdrawal_queueing() {
    let mut wq = WithdrawalQueue::new(b"w");

    let alice: AccountId = "alice".parse().unwrap();
    let bob: AccountId = "bob".parse().unwrap();
    let charlie: AccountId = "charlie".parse().unwrap();

    assert_eq!(wq.len(), 0);
    assert_eq!(wq.peek(), None);
    wq.insert_or_update(&alice, 1.into());
    assert_eq!(wq.len(), 1);
    assert_eq!(wq.peek(), Some((alice.clone(), 1.into())));
    wq.insert_or_update(&alice, 99.into());
    assert_eq!(wq.len(), 1);
    assert_eq!(wq.peek(), Some((alice.clone(), 99.into())));
    wq.insert_or_update(&bob, 123.into());
    assert_eq!(wq.len(), 2);

    assert_eq!(wq.pop(), Some((alice.clone(), 99.into())));
    assert_eq!(wq.len(), 1);
    assert_eq!(wq.peek(), Some((bob.clone(), 123.into())));

    wq.insert_or_update(&charlie, 8080.into());
    assert_eq!(wq.len(), 2);
    assert_eq!(wq.peek(), Some((bob.clone(), 123.into())));

    assert_eq!(wq.pop(), Some((bob.clone(), 123.into())));
    assert_eq!(wq.len(), 1);
    assert_eq!(wq.peek(), Some((charlie.clone(), 8080.into())));

    assert_eq!(wq.pop(), Some((charlie.clone(), 8080.into())));
    assert_eq!(wq.len(), 0);
    assert_eq!(wq.peek(), None);
}
