use super::*;
use templar_primitives::Nanoseconds;

#[test]
fn price_identifier_schema_matches_serde_wire_format() {
    let schema = near_sdk::serde_json::to_value(schemars::schema_for!(PriceIdentifier))
        .expect("price identifier schema serializes");
    let validator = jsonschema::draft7::new(&schema).expect("price identifier schema is Draft 7");
    let identifier = PriceIdentifier([0xaa; 32]);
    let serialized =
        near_sdk::serde_json::to_value(identifier).expect("price identifier serializes");

    assert_eq!(
        serialized,
        near_sdk::serde_json::json!(
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        )
    );
    validator
        .validate(&serialized)
        .expect("serialized price identifier is valid under its schema");
    assert_eq!(
        near_sdk::serde_json::from_value::<PriceIdentifier>(serialized)
            .expect("price identifier deserializes"),
        identifier
    );

    let uppercase = near_sdk::serde_json::json!(
        "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
    );
    validator
        .validate(&uppercase)
        .expect("uppercase hexadecimal is schema-valid");
    assert_eq!(
        near_sdk::serde_json::from_value::<PriceIdentifier>(uppercase)
            .expect("uppercase hexadecimal deserializes"),
        identifier
    );

    for malformed in [
        near_sdk::serde_json::json!(
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        ),
        near_sdk::serde_json::json!(
            "gaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
        ),
        near_sdk::serde_json::json!([0, 1]),
    ] {
        validator
            .validate(&malformed)
            .expect_err("malformed price identifier is not schema-valid");
        near_sdk::serde_json::from_value::<PriceIdentifier>(malformed)
            .expect_err("malformed price identifier does not deserialize");
    }
}

#[test]
fn can_parse_real_price() {
    let real_price = r#"{ "conf": "2696300000", "expo": -8, "price": "7154901300000", "publish_time": 1773381271 }"#;

    let parsed = near_sdk::serde_json::from_str::<Price>(real_price).unwrap();
    assert_eq!(parsed.price.0, 7_154_901_300_000);
    assert_eq!(parsed.conf.0, 2_696_300_000);
    assert_eq!(parsed.expo, -8);
    assert_eq!(parsed.publish_time.as_secs(), 1_773_381_271);
}

#[test]
fn try_into_time_handles_negative_millisecond_inputs_per_current_truncation() {
    // `from_ms` stores whole seconds, so negative sub-second values truncate toward zero.
    let truncated_to_zero = PythTimestamp::from_ms(-1);
    assert_eq!(truncated_to_zero.try_into_time(), Some(Nanoseconds::zero()));

    // Negative whole-second values remain negative and cannot convert to unsigned time.
    let negative_second = PythTimestamp::from_ms(-1_000);
    assert_eq!(negative_second.try_into_time(), None);
}

#[test]
fn try_from_time_accepts_max_representable_nanoseconds_range() {
    let value = Nanoseconds::from_ns(u64::MAX);
    let expected = PythTimestamp::from_ms(i64::try_from(value.as_ms()).unwrap());

    assert_eq!(PythTimestamp::try_from_time(value), Some(expected));
}

#[test]
fn try_from_time_and_try_into_time_round_trip_truncates_to_whole_seconds() {
    let value = Nanoseconds::from_ns(1_234_567_890);

    let round_tripped = PythTimestamp::try_from_time(value)
        .and_then(PythTimestamp::try_into_time)
        .unwrap();

    assert_eq!(round_tripped, Nanoseconds::from_secs(1));
}
