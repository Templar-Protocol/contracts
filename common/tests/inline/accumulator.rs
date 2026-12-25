use super::*;

#[test]
fn fraction() {
    let mut a = Accumulator::<crate::asset::BorrowAsset>::new(1);

    a.accumulate(AccumulationRecord {
        amount: 100.into(),
        fraction_as_u128_dividend: 1 << 127,
        next_snapshot_index: 2,
    });

    assert_eq!(a.get_total(), 100.into());

    a.accumulate(AccumulationRecord {
        amount: 100.into(),
        fraction_as_u128_dividend: 1 << 127,
        next_snapshot_index: 3,
    });

    assert_eq!(a.get_total(), 201.into());
}
