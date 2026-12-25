use near_sdk::serde_json;

use super::*;

#[rstest::rstest]
#[case::zero(U256::zero())]
#[case::one(U256::one())]
#[case::max(U256::MAX)]
#[case::normal_fits_i64(U256::from(777_777_777_777_777_777_i64))]
#[case::large_power_of_2(U256::from(2).pow(255.into()))]
#[case::large_other(U256::from(123_945).pow(12.into()))]
fn approximation(#[case] x: U256) {
    let (n, e) = approximate_u256(x);
    eprintln!("{n}*10^{e} ~= {x}");
    assert_eq!(U256::from(n), x / U256::exp10(e as usize));
}

#[rstest::rstest]
fn approximation_exp10() {
    for i in 0..=77_u32 {
        let v = U256::exp10(i as usize);
        let (n, e) = approximate_u256(v);
        eprintln!("{i}:\t{n} * 10^{e}");
        assert_eq!(n.ilog10() + e as u32, i);
    }
}

#[test]
fn json() {
    let fd = FeedData {
        price: U256::from(3333).into(),
        package_timestamp: Nanoseconds::from_ms(5555),
        write_timestamp: Nanoseconds::from_ms(6666),
    };

    let serialized = serde_json::to_string(&fd).unwrap();

    eprintln!("{serialized}");

    assert_eq!(
        serialized,
        r#"{"price":"3333","package_timestamp":"5555000000","write_timestamp":"6666000000"}"#,
    );

    let deserialized: FeedData = serde_json::from_str(&serialized).unwrap();

    assert_eq!(fd, deserialized);
}
