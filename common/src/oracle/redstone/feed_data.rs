use near_sdk::json_types::{I64, U64};
use primitive_types::U256;
use templar_primitives::{strnum::SU256, time::Nanoseconds};

use crate::oracle::pyth::{self, PythTimestamp};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[near_sdk::near(serializers = [json, borsh])]
pub struct FeedData {
    pub price: SU256,
    /// Package timestamp in nanoseconds since Unix epoch.
    pub package_timestamp: Nanoseconds,
    /// Write timestamp in nanoseconds since Unix epoch.
    pub write_timestamp: Nanoseconds,
}

impl FeedData {
    /// Converts this [`FeedData`] to a [`pyth::Price`], with the confidence
    /// set to zero, because RedStone does not provide confidence intervals.
    pub fn to_pyth_price(&self) -> Option<pyth::Price> {
        let (price, exponent) = approximate_u256(self.price.into());
        Some(pyth::Price {
            price: I64(price),
            conf: U64(0),
            expo: exponent.checked_sub(super::DECIMALS)?,
            // Publish time is in seconds, but the RedStone data uses nanoseconds.
            publish_time: PythTimestamp::try_from_time(self.package_timestamp)?,
        })
    }
}

/// Use instead of `U256::exp10` to avoid stack overflow for large exponents,
/// since `U256::exp10` uses linear-time recursion.
fn u256_exp10(mut exponent: u32) -> U256 {
    if exponent == 0 {
        return U256::one();
    }
    let mut y = U256::one();
    let mut x = U256::from(10);

    while exponent > 1 {
        if exponent % 2 == 1 {
            y *= x;
        }
        x *= x;
        exponent >>= 1;
    }

    x * y
}

/// Converts a [`U256`] to an `i64` mantissa and an `i32` exponent.
///
/// Rounds down (floor).
#[allow(
    clippy::cast_possible_wrap,
    clippy::cast_possible_truncation,
    reason = "guaranteed safe"
)]
fn approximate_u256(input: U256) -> (i64, i32) {
    const I64_MAX: U256 = U256([0x7FFF_FFFF_FFFF_FFFF, 0, 0, 0]);

    let mut n = input;
    let mut exponent = 0;

    if let Some(b) = n.bits().checked_sub(64) {
        // 103_873_643 / 345_060_773 ~= log(2)/log(10)
        let e = b * 103_873_643 / 345_060_773;
        let modulus = u256_exp10(e as u32);
        n /= modulus;
        exponent += e;
    }

    while n > I64_MAX {
        n /= 10;
        exponent += 1;
    }

    (n.low_u64() as i64, exponent as i32)
}

#[allow(clippy::cast_sign_loss)]
#[cfg(test)]
#[path = "../../../tests/inline/oracle/redstone/feed_data.rs"]
mod tests;
