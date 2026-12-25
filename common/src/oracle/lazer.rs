//! Pyth Lazer adapter feed data — the native, feed-id-keyed shape the `contract/pyth-lazer`
//! adapter stores and serves. The adapter is a pure store-and-serve oracle: it hands back the raw
//! [`FeedData`], and each consumer (the proxy-oracle's `Lazer` source, the gateway) projects it to
//! a [`pyth::Price`] itself, mirroring [`redstone::FeedData::to_pyth_price`](super::redstone::FeedData).
//! Freshness is likewise the consumer's concern; the adapter applies no age filter on reads.

use std::collections::HashMap;

use near_sdk::{
    ext_contract,
    json_types::{I64, U64},
    near,
};
use templar_primitives::time::Nanoseconds;

use crate::oracle::pyth::{self, PythTimestamp};

/// Response shape of the adapter's feed-id-keyed read (`get_feeds_data`): the raw stored feed for
/// each requested `u32` feed id (`None` when the feed is absent).
pub type FeedDataResponse = HashMap<u32, Option<FeedData>>;

/// EMA price/confidence for a feed, following the same fixed-point `expo` as the spot price.
#[derive(Clone, Debug, PartialEq, Eq)]
#[near(serializers = [borsh, json])]
pub struct EmaData {
    pub price: I64,
    pub conf: U64,
}

/// The latest stored data for one Lazer feed. Prices/exponent follow the Pyth fixed-point
/// convention (`value * 10^expo`); the timestamp is stored as [`Nanoseconds`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[near(serializers = [borsh, json])]
pub struct FeedData {
    pub price: I64,
    pub conf: U64,
    /// EMA data. The adapter's stateful storage path requires it, so a stored feed always carries
    /// EMA; it is never synthesized from spot.
    pub ema: EmaData,
    pub expo: i32,
    /// Per-feed publish time in nanoseconds. The `_ns` suffix marks the unit for JSON consumers
    /// (the [`Nanoseconds`] type is erased in JSON).
    pub publish_time_ns: Nanoseconds,
}

impl FeedData {
    /// Build a Pyth [`Price`](pyth::Price) from a `(price, conf)` pair using this feed's exponent
    /// and publish time. `None` if the publish time cannot be represented as a [`PythTimestamp`].
    fn to_price(&self, price: I64, conf: U64) -> Option<pyth::Price> {
        Some(pyth::Price {
            price,
            conf,
            expo: self.expo,
            publish_time: PythTimestamp::try_from_time(self.publish_time_ns)?,
        })
    }

    /// Spot [`Price`](pyth::Price) projection.
    pub fn to_pyth_price(&self) -> Option<pyth::Price> {
        self.to_price(self.price, self.conf)
    }

    /// EMA [`Price`](pyth::Price) projection (the form the proxy-oracle's `Lazer` source consumes).
    pub fn to_ema_price(&self) -> Option<pyth::Price> {
        self.to_price(self.ema.price, self.ema.conf)
    }
}

/// JSON view of one verified feed returned by the adapter's `verify_update` — the full Lazer
/// property set (not just the Pyth-compatible subset). Price-like values are raw `i64` mantissas
/// (interpret with `exponent`); `_ns` timestamps are nanoseconds. `None` = property absent.
#[derive(Clone, Debug, PartialEq, Eq)]
#[near(serializers = [json])]
pub struct ParsedFeedView {
    pub feed_id: u32,
    pub price: Option<I64>,
    pub best_bid_price: Option<I64>,
    pub best_ask_price: Option<I64>,
    pub publisher_count: Option<u16>,
    pub exponent: Option<i16>,
    pub confidence: Option<I64>,
    pub funding_rate: Option<I64>,
    pub funding_timestamp_ns: Option<Nanoseconds>,
    pub funding_rate_interval_ns: Option<Nanoseconds>,
    pub market_session: Option<i16>,
    pub ema_price: Option<I64>,
    pub ema_confidence: Option<I64>,
    pub feed_update_timestamp_ns: Option<Nanoseconds>,
}

/// JSON view of a verified update returned by the adapter's `verify_update`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[near(serializers = [json])]
pub struct VerifiedUpdateView {
    /// The trusted ed25519 signer public key (hex).
    #[serde(
        serialize_with = "hex::serde::serialize",
        deserialize_with = "hex::serde::deserialize"
    )]
    pub signer: [u8; 32],
    pub channel_id: u8,
    pub timestamp_ns: Nanoseconds,
    pub feeds: Vec<ParsedFeedView>,
}

/// Fallibly build a storable [`FeedData`] from a verified feed, owning every intrinsic validity
/// rule. Returns `None` for missing price or exponent, missing or invalid spot/EMA confidence,
/// missing EMA price, or an effective publish timestamp more than `max_ahead_s` seconds beyond
/// `now`. Anti-replay is relational and handled by the caller.
///
/// EMA is required: a spot-only signed payload must never overwrite a stored feed and drop its
/// EMA. The adapter's stateless `verify_update` does not call this projection and permits
/// spot-only payloads.
pub fn feed_data_from_parsed(
    parsed: &ParsedFeedView,
    package: Nanoseconds,
    now: Nanoseconds,
    max_ahead_s: u64,
) -> Option<FeedData> {
    let price = parsed.price?;
    let exponent = parsed.exponent?;
    let conf = require_confidence(parsed.confidence.map(|value| value.0))?;

    // Effective per-feed publish time: FeedUpdateTimestamp when present, else the payload's.
    let publish_time_ns = parsed.feed_update_timestamp_ns.unwrap_or(package);

    // The verifier only bounds the package timestamp; reject a per-feed time too far ahead.
    if publish_time_ns.as_secs() > now.as_secs().saturating_add(max_ahead_s) {
        return None;
    }

    // Never synthesize EMA from spot: half-specified EMA skips the whole feed.
    let ema = EmaData {
        price: parsed.ema_price?,
        conf: U64(require_confidence(
            parsed.ema_confidence.map(|value| value.0),
        )?),
    };

    Some(FeedData {
        price,
        conf: U64(conf),
        ema,
        expo: i32::from(exponent),
        publish_time_ns,
    })
}

/// A confidence is usable only when explicitly present and strictly positive. On the Lazer wire
/// zero is indistinguishable from absent, so reject both rather than invent a precise-looking zero.
fn require_confidence(confidence: Option<i64>) -> Option<u64> {
    confidence
        .and_then(|value| u64::try_from(value).ok())
        .filter(|&value| value > 0)
}

/// Feed-id-keyed read ABI of the Pyth Lazer adapter (`contract/pyth-lazer`). Feeds are addressed
/// by their native `u32` id; the adapter serves the raw stored [`FeedData`] and the consumer
/// projects it (mirroring the RedStone adapter, which serves [`redstone::FeedData`](super::redstone::FeedData)).
#[ext_contract(ext_pyth_lazer)]
pub trait PythLazer {
    fn get_feeds_data(&self, feed_ids: Vec<u32>) -> FeedDataResponse;
}

#[cfg(test)]
#[path = "../../tests/inline/oracle/lazer.rs"]
mod tests;
