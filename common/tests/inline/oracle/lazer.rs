use super::*;
use near_sdk::serde_json::{self, json};
use rstest::rstest;

fn parsed_feed() -> ParsedFeedView {
    ParsedFeedView {
        feed_id: 7,
        price: Some(I64(123_456)),
        best_bid_price: Some(I64(123_450)),
        best_ask_price: Some(I64(123_460)),
        publisher_count: Some(4),
        exponent: Some(-8),
        confidence: Some(I64(50)),
        funding_rate: Some(I64(-2)),
        funding_timestamp_ns: Some(Nanoseconds::from_ns(98_123_456_789)),
        funding_rate_interval_ns: Some(Nanoseconds::from_ns(3_456_789)),
        market_session: Some(1),
        ema_price: Some(I64(123_000)),
        ema_confidence: Some(I64(40)),
        feed_update_timestamp_ns: Some(Nanoseconds::from_ns(99_987_654_321)),
    }
}

fn expected_projection(publish_ns: u64) -> FeedData {
    FeedData {
        price: I64(123_456),
        conf: U64(50),
        ema: EmaData {
            price: I64(123_000),
            conf: U64(40),
        },
        expo: -8,
        publish_time_ns: Nanoseconds::from_ns(publish_ns),
    }
}

#[rstest]
#[case::valid(Some(123_456), Some(-8), Some(123_000), true)]
#[case::missing_spot(None, Some(-8), Some(123_000), false)]
#[case::missing_exponent(Some(123_456), None, Some(123_000), false)]
#[case::missing_ema(Some(123_456), Some(-8), None, false)]
fn projection_requires_spot_exponent_and_ema(
    #[case] price: Option<i64>,
    #[case] exponent: Option<i16>,
    #[case] ema_price: Option<i64>,
    #[case] valid: bool,
) {
    let parsed = ParsedFeedView {
        price: price.map(I64),
        exponent,
        ema_price: ema_price.map(I64),
        ..parsed_feed()
    };
    let projected = feed_data_from_parsed(
        &parsed,
        Nanoseconds::from_secs(98),
        Nanoseconds::from_secs(100),
        2,
    );
    let expected = valid.then_some(expected_projection(99_987_654_321));
    assert_eq!(projected, expected);
}

#[rstest]
#[case::missing_spot(None, Some(40))]
#[case::zero_spot(Some(0), Some(40))]
#[case::negative_spot(Some(-1), Some(40))]
#[case::missing_ema(Some(50), None)]
#[case::zero_ema(Some(50), Some(0))]
#[case::negative_ema(Some(50), Some(-1))]
fn projection_requires_positive_confidences(
    #[case] confidence: Option<i64>,
    #[case] ema_confidence: Option<i64>,
) {
    let parsed = ParsedFeedView {
        confidence: confidence.map(I64),
        ema_confidence: ema_confidence.map(I64),
        ..parsed_feed()
    };
    let projected = feed_data_from_parsed(
        &parsed,
        Nanoseconds::from_secs(98),
        Nanoseconds::from_secs(100),
        2,
    );
    assert!(projected.is_none());
}

#[rstest]
#[case::package_fallback(None, 98_123_456_789, 2, Some(98_123_456_789))]
#[case::feed_overrides_package(Some(99_987_654_321), 103_000_000_000, 2, Some(99_987_654_321))]
#[case::too_far_ahead(Some(103_000_000_000), 98_000_000_000, 2, None)]
#[case::whole_second_boundary(Some(102_999_999_999), 98_000_000_000, 2, Some(102_999_999_999))]
#[case::future_package(None, 103_000_000_000, 2, None)]
#[case::saturating_ahead(Some(u64::MAX), 98_000_000_000, u64::MAX, Some(u64::MAX))]
fn projection_preserves_effective_timestamp_and_tolerance(
    #[case] feed_ns: Option<u64>,
    #[case] package_ns: u64,
    #[case] max_ahead_s: u64,
    #[case] expected_ns: Option<u64>,
) {
    let parsed = ParsedFeedView {
        feed_update_timestamp_ns: feed_ns.map(Nanoseconds::from_ns),
        ..parsed_feed()
    };
    let projected = feed_data_from_parsed(
        &parsed,
        Nanoseconds::from_ns(package_ns),
        Nanoseconds::from_secs(100),
        max_ahead_s,
    );
    let expected = expected_ns.map(expected_projection);
    assert_eq!(projected, expected);
}

#[test]
fn verified_update_preserves_deployed_json_contract() {
    let view = VerifiedUpdateView {
        signer: [0xab; 32],
        channel_id: 3,
        timestamp_ns: Nanoseconds::from_ns(100_123_456_789),
        feeds: vec![parsed_feed()],
    };
    let expected = json!({
        "signer": "abababababababababababababababababababababababababababababababab",
        "channel_id": 3,
        "timestamp_ns": "100123456789",
        "feeds": [{
            "feed_id": 7,
            "price": "123456",
            "best_bid_price": "123450",
            "best_ask_price": "123460",
            "publisher_count": 4,
            "exponent": -8,
            "confidence": "50",
            "funding_rate": "-2",
            "funding_timestamp_ns": "98123456789",
            "funding_rate_interval_ns": "3456789",
            "market_session": 1,
            "ema_price": "123000",
            "ema_confidence": "40",
            "feed_update_timestamp_ns": "99987654321"
        }]
    });
    assert_eq!(serde_json::to_value(&view).unwrap(), expected);
    assert_eq!(
        serde_json::from_value::<VerifiedUpdateView>(expected).unwrap(),
        view,
    );
}

fn feed(price: i64, ema: i64, conf: u64, publish_s: u64) -> FeedData {
    FeedData {
        price: I64(price),
        conf: U64(conf),
        ema: EmaData {
            price: I64(ema),
            conf: U64(conf),
        },
        expo: -8,
        publish_time_ns: Nanoseconds::from_secs(publish_s),
    }
}

#[test]
fn spot_and_ema_projections_use_the_right_mantissa() {
    let feed = feed(123_456, 123_000, 50, 1_700_000_000);

    let spot = feed.to_pyth_price().unwrap();
    assert_eq!(spot.price.0, 123_456);
    assert_eq!(spot.conf.0, 50);
    assert_eq!(spot.expo, -8);
    assert_eq!(spot.publish_time.as_secs(), 1_700_000_000);

    let ema = feed.to_ema_price().unwrap();
    assert_eq!(ema.price.0, 123_000);
    assert_eq!(ema.conf.0, 50);
    assert_eq!(ema.expo, -8);
    assert_eq!(ema.publish_time.as_secs(), 1_700_000_000);
}
