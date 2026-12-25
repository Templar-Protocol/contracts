use num_bigint::BigUint;
use templar_primitives::{number::FRACTIONAL_BITS, Decimal};

/// One unit in Decimal's 128-bit fractional representation.
pub const QUANTUM: Decimal = Decimal::from_repr([1, 0, 0, 0, 0, 0, 0, 0]);

/// Exact floor of `numerator * 10^exponent / denominator` in Decimal's representation.
///
/// The fuzz target bounds the exponent gap to 26 decimal digits, within the exact
/// `Valuation::ratio` path. Integer arithmetic avoids using either observed conversion
/// result to choose the tolerance.
pub fn quantized_ratio(numerator: u64, exponent: i32, denominator: u64) -> Decimal {
    assert!(denominator > 0, "ratio denominator must be nonzero");
    assert!(
        exponent.unsigned_abs() <= 26,
        "outside the bounded fuzz domain"
    );

    let numerator = BigUint::from(numerator) << FRACTIONAL_BITS;
    let scale = BigUint::from(10_u8).pow(exponent.unsigned_abs());
    let denominator = BigUint::from(denominator);
    let repr = if exponent >= 0 {
        numerator * scale / denominator
    } else {
        numerator / (denominator * scale)
    };
    assert!(repr.bits() <= 512, "ratio exceeds Decimal's representation");

    let mut limbs = [0_u64; 8];
    for (limb, digit) in limbs.iter_mut().zip(repr.iter_u64_digits()) {
        *limb = digit;
    }
    Decimal::from_repr(limbs)
}

#[cfg(test)]
mod tests {
    use near_sdk::json_types::{I64, U64};
    use templar_common::{
        asset::{BorrowAsset, BorrowAssetAmount, CollateralAsset, CollateralAssetAmount},
        oracle::pyth::{self, PythTimestamp},
        price::{Convert, PricePair},
    };

    use super::*;

    #[test]
    fn quantization_allows_the_exact_extreme_pair_but_rejects_a_collapsed_unit() {
        let collateral = pyth::Price {
            price: I64(100_000),
            conf: U64(99_999),
            expo: -12,
            publish_time: PythTimestamp::from_secs(0),
        };
        let borrow = pyth::Price {
            price: I64(100_000),
            conf: U64(0),
            expo: -4,
            publish_time: PythTimestamp::from_secs(0),
        };
        let pair = PricePair::new(&collateral, 18, &borrow, 0).expect("valid prices");

        let fwd = <PricePair as Convert<BorrowAsset, CollateralAsset>>::convert(
            &pair,
            BorrowAssetAmount::new(1),
        );
        let back = <PricePair as Convert<CollateralAsset, BorrowAsset>>::convert(
            &pair,
            CollateralAssetAmount::new(1),
        );
        let expected_fwd = quantized_ratio(100_000, 26, 1);
        let expected_back = quantized_ratio(1, -26, 100_000);
        let accepts = |actual: Decimal, expected: Decimal| actual.abs_diff(expected) <= QUANTUM;

        assert!(
            accepts(fwd, expected_fwd),
            "legitimate forward quantization"
        );
        assert!(
            accepts(back, expected_back),
            "legitimate reverse quantization"
        );
        assert!(
            !accepts(QUANTUM, expected_back),
            "a reverse conversion collapsed to one representation unit must fail"
        );
    }
}
