use num_bigint::BigUint;
use templar_primitives::{number::FRACTIONAL_BITS, Decimal};

/// One unit in Decimal's 128-bit fractional representation.
pub const QUANTUM: Decimal = Decimal::from_repr([1, 0, 0, 0, 0, 0, 0, 0]);

/// Exact floor of `numerator * 10^exponent / denominator` in Decimal's representation.
///
/// # Derivation for the bounded fuzz domain
///
/// `PricePair::new` subtracts asset decimals and validates integers; `valuation`
/// multiplies integer coefficients without Decimal rounding. Both conversions call
/// `Valuation::ratio` directly. Let `S = 2^128` and `g = exponent`. `Decimal::from`
/// maps a positive integer `n` to `nS` exactly. For `g >= 0`, `mul_pow10` also
/// multiplies exactly. For `g < 0`, it floors `nS / 10^-g`, and the subsequent
/// division floors that result by `d`. Positive integers satisfy
/// `floor(floor(x / a) / b) = floor(x / (a*b))`, so both paths yield one floor of
/// `nS * 10^g / d`, which this function evaluates independently with `BigUint`.
///
/// The target's coefficients stay below `2^31` and `|g| <= 26`. Positive scaling
/// cannot overflow and negative scaling cannot reach zero (`S >= 10^26`), so
/// `ratio` always reaches its Decimal division instead of the coarse fallback.
/// The positive scaled numerator occupies at most 246 bits. `Div` computes
/// `self.repr.leading_zeros().min(128)`, so this bound permits the full 128-bit
/// numerator shift (at most 374 bits), leaves `sh == 0`, and performs no coarse
/// power-of-two shift on either division operand. One `QUANTUM` around this
/// exact floor preserves legitimate fixed-point tolerance without consulting
/// either observed conversion result.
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

    #[test]
    fn negative_power10_intermediate_rounding_boundary_matches_raw_limbs() {
        let numerator = BigUint::from(1_u8) << FRACTIONAL_BITS;
        let scale = BigUint::from(10_u8).pow(26_u32);
        let intermediate = &numerator / &scale;
        let direct = &numerator / (&scale * 100_000_u64);
        let nested = &intermediate / 100_000_u64;

        // These two remainders exercise the same truncation boundaries as mul_pow10 and Div.
        assert_ne!(numerator % scale, BigUint::default());
        assert_ne!(&intermediate % 100_000_u64, BigUint::default());
        assert_eq!(nested, direct, "nested integer floors compose");
        assert_eq!(
            intermediate.to_u64_digits(),
            vec![0x0000_0318_4818_95d9],
            "independently calculated result of floor(2^128 / 10^26)"
        );
        assert_eq!(
            quantized_ratio(1, -26, 100_000).as_repr(),
            [0x0000_0000_0207_3acc, 0, 0, 0, 0, 0, 0, 0,],
            "independently calculated final quotient for the real extreme pair"
        );

        // Carry boundary at g=-26: the pow10 remainder exceeds half the scale
        // and the intermediate modulo 3 equals 2, so rounding the intermediate
        // up by one representation unit changes the quotient. Exact equality
        // catches that 1-ULP rounding error; an <= QUANTUM check would absorb it.
        let numerator = BigUint::from(100_006_u32) << FRACTIONAL_BITS;
        let scale = BigUint::from(10_u8).pow(26_u32);
        let intermediate = &numerator / &scale;
        assert!((&numerator % &scale) > (&scale / 2_u8));
        assert_eq!(&intermediate % 3_u8, BigUint::from(2_u8));
        assert_eq!(intermediate.to_u64_digits(), vec![0x04b8_ff94_343a_56f7]);

        let collateral = pyth::Price {
            price: I64(100_000),
            conf: U64(99_997),
            expo: -4,
            publish_time: PythTimestamp::from_secs(0),
        };
        let borrow = pyth::Price {
            price: I64(100_006),
            conf: U64(0),
            expo: -12,
            publish_time: PythTimestamp::from_secs(0),
        };
        let pair = PricePair::new(&collateral, 0, &borrow, 18).expect("valid prices");
        let actual = <PricePair as Convert<BorrowAsset, CollateralAsset>>::convert(
            &pair,
            BorrowAssetAmount::new(1),
        );
        let expected = quantized_ratio(100_006, -26, 3);
        assert_eq!(
            expected.as_repr(),
            [0x0192_ffdc_1168_c7a7, 0, 0, 0, 0, 0, 0, 0],
            "independently calculated raw limbs at the carry boundary"
        );
        assert_eq!(
            actual, expected,
            "production conversion matches exact floor"
        );
    }

    #[test]
    fn maximum_shift_with_a_nonzero_remainder_matches_independent_raw_limbs() {
        let collateral = pyth::Price {
            price: I64(1_000_099_999),
            conf: U64(1_000_099_996),
            expo: -12,
            publish_time: PythTimestamp::from_secs(0),
        };
        let borrow = pyth::Price {
            price: I64(1_000_099_999),
            conf: U64(1_000_099_998),
            expo: -4,
            publish_time: PythTimestamp::from_secs(0),
        };
        let pair = PricePair::new(&collateral, 18, &borrow, 0).expect("valid prices");
        let actual = <PricePair as Convert<BorrowAsset, CollateralAsset>>::convert(
            &pair,
            BorrowAssetAmount::new(1),
        );

        let numerator = 2_000_199_997_u64;
        let scaled =
            (BigUint::from(numerator) << FRACTIONAL_BITS) * BigUint::from(10_u8).pow(26_u32);
        assert!(scaled.bits() <= 246);
        assert!(scaled.bits() + 128 <= 512);
        assert_ne!(scaled % 3_u8, BigUint::default(), "nonzero remainder");

        let expected = quantized_ratio(numerator, 26, 3);
        assert_eq!(
            expected.as_repr(),
            [
                0x5555_5555_5555_5555,
                0x5555_5555_5555_5555,
                0x15f3_2fe1_7155_5555,
                0x000c_d73f_c6b0_e69b,
                0,
                0,
                0,
                0,
            ],
            "independent exact-integer calculation, little-endian 64-bit limbs"
        );
        assert!(actual.abs_diff(expected) <= QUANTUM);
    }
}
