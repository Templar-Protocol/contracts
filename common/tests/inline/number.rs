use near_sdk::serde_json;
use rand::Rng;
use rstest::rstest;

use super::*;

// These functions are intentionally implemented using mathematical
// operations instead of bitwise operations, so as to test the
// correctness of the mathematical operators.

fn with_upper_u128(n: u128) -> Decimal {
    let mut d = Decimal::from(n);
    d *= Decimal::from(u128::pow(2, 64));
    d *= Decimal::from(u128::pow(2, 64));
    d
}

fn get_upper_u128(mut d: Decimal) -> u128 {
    d /= Decimal::from(u128::pow(2, 64));
    d /= Decimal::from(u128::pow(2, 64));
    d.to_u128_floor().unwrap()
}

#[rstest]
#[case(0, 0)]
#[case(0, 1)]
#[case(1, 0)]
#[case(1, 1)]
#[case(2_934_570_000_008_u128, 9_595_959_283_u128)]
#[case(u128::MAX, 0)]
#[case(0, u128::MAX)]
#[test]
fn addition(#[case] a: u128, #[case] b: u128) {
    assert_eq!(Decimal::from(a) + Decimal::from(b), a + b);
    assert_eq!(
        get_upper_u128(with_upper_u128(a) + with_upper_u128(b)),
        a + b,
    );
}

#[rstest]
#[case(0, 0)]
#[case(1, 0)]
#[case(1, 1)]
#[case(2_934_570_000_008_u128, 9_595_959_283_u128)]
#[case(u128::MAX, 0)]
#[case(u128::MAX, 1)]
#[case(u128::MAX, u128::MAX / 2)]
#[case(u128::MAX, u128::MAX)]
#[test]
fn subtraction(#[case] a: u128, #[case] b: u128) {
    assert_eq!(Decimal::from(a) - Decimal::from(b), a - b);
    assert_eq!(
        get_upper_u128(with_upper_u128(a) - with_upper_u128(b)),
        a - b,
    );
}

#[rstest]
#[case(0, 0)]
#[case(0, 1)]
#[case(1, 0)]
#[case(1, 1)]
#[case(2, 2)]
#[case(u128::MAX, 0)]
#[case(u128::MAX, 1)]
#[case(0, u128::MAX)]
#[case(1, u128::MAX)]
#[test]
fn multiplication(#[case] a: u128, #[case] b: u128) {
    assert_eq!(Decimal::from(a) * Decimal::from(b), a * b);
    assert_eq!(get_upper_u128(with_upper_u128(a) * b), a * b);
    assert_eq!(get_upper_u128(a * with_upper_u128(b)), a * b);
}

#[rstest]
#[case(0, 1)]
#[case(1, 1)]
#[case(1, 2)]
#[case(u128::MAX, u128::MAX)]
#[case(u128::MAX, 1)]
#[case(0, u128::MAX)]
#[case(1, u128::MAX)]
#[case(1, 10)]
#[case(3, 10_000)]
#[test]
fn division(#[case] a: u128, #[case] b: u128) {
    #[allow(clippy::cast_precision_loss)]
    let quotient = a as f64 / b as f64;
    let abs_difference_lte = |d: Decimal, f: f64| (d.to_f64_lossy() - f).abs() <= 1e-200;
    assert!(abs_difference_lte(
        Decimal::from(a) / Decimal::from(b),
        quotient,
    ));
    assert!(abs_difference_lte(
        with_upper_u128(a) / with_upper_u128(b),
        quotient,
    ));
}

#[test]
fn constants_are_accurate() {
    assert_eq!(Decimal::zero().to_u128_floor().unwrap(), 0);
    assert!((Decimal::half().to_f64_lossy() - 0.5_f64).abs() < 1e-200);
    assert_eq!(Decimal::one().to_u128_floor().unwrap(), 1);
    assert_eq!(Decimal::two().to_u128_floor().unwrap(), 2);
}

#[rstest]
#[case(Decimal::one())]
#[case(Decimal::two())]
#[case(Decimal::zero())]
#[case(Decimal::half())]
#[case(Decimal::from(u128::MAX))]
#[case(Decimal::from(u64::MAX) / Decimal::from(u128::MAX))]
#[test]
fn serialization(#[case] value: Decimal) {
    let serialized = serde_json::to_string(&value).unwrap();
    let deserialized: Decimal = serde_json::from_str(&serialized).unwrap();

    assert!(value.near_equal(&deserialized));
}

#[test]
fn from_self_string_serialization_precision() {
    const ITERATIONS: usize = 1_024;
    const TRANSFORMATIONS: usize = 32;

    let mut rng = rand::thread_rng();

    let mut max_error = U512::zero();

    for _ in 0..ITERATIONS {
        let actual = Decimal::from(rng.gen::<u128>()) / Decimal::from(rng.gen::<u128>());

        let mut s = actual.to_fixed(MAX_DECIMAL_PRECISION);
        for _ in 0..(TRANSFORMATIONS - 1) {
            s = Decimal::from_str(&s)
                .unwrap()
                .to_fixed(MAX_DECIMAL_PRECISION);
        }
        let parsed = Decimal::from_str(&s).unwrap();

        let e = actual.abs_diff(&parsed).repr;

        if e > max_error {
            max_error = e;
        }

        assert!(
            e <= Decimal::REPR_EPSILON,
            "Stringification error of repr {:?} is repr {:?}",
            actual.repr.0,
            e.0,
        );
    }

    println!("Max error: {:?}", max_error.0);
}

#[test]
#[allow(clippy::cast_precision_loss)]
fn from_f64_string_serialization_precision() {
    const ITERATIONS: usize = 10_000;
    let mut rng = rand::thread_rng();
    let epsilon = Decimal {
        repr: Decimal::REPR_EPSILON,
    }
    .to_f64_lossy();

    let t = |f: f64| {
        let actual = f.abs();
        let string = actual.to_string();
        let parsed = Decimal::from_str(&string).unwrap();

        let e = (parsed.to_f64_lossy() - actual).abs();

        assert!(e <= epsilon, "Stringification error of f64 {actual} is {e}");
    };

    for _ in 0..ITERATIONS {
        t(rng.gen::<f64>() * rng.gen::<u128>() as f64);
    }
}
