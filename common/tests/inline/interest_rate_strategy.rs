use std::ops::Div;

use templar_primitives::dec;

#[test]
fn schema_matches_serde_wire_forms() {
    let schema = near_sdk::serde_json::to_value(schemars::schema_for!(InterestRateStrategy))
        .expect("strategy schema serializes");
    let validator = jsonschema::draft7::new(&schema).expect("strategy schema is Draft 7");
    let strategies = [
        (
            InterestRateStrategy::linear(Decimal::ZERO, Decimal::ONE)
                .expect("valid linear strategy"),
            near_sdk::serde_json::json!({"Linear":{"base":"0","top":"1"}}),
        ),
        (
            InterestRateStrategy::piecewise(Decimal::ZERO, dec!("0.5"), dec!("0.125"), dec!("0.5"))
                .expect("valid piecewise strategy"),
            near_sdk::serde_json::json!({"Piecewise":{"base":"0","optimal":"0.5","rate_1":"0.125","rate_2":"0.5"}}),
        ),
        (
            InterestRateStrategy::exponential2(Decimal::ZERO, Decimal::ONE, Decimal::ONE)
                .expect("valid exponential strategy"),
            near_sdk::serde_json::json!({"Exponential2":{"base":"0","top":"1","eccentricity":"1"}}),
        ),
    ];

    for (strategy, expected_json) in strategies {
        let serialized =
            near_sdk::serde_json::to_value(&strategy).expect("strategy serialization succeeds");
        assert_eq!(serialized, expected_json);
        validator
            .validate(&serialized)
            .expect("serialized strategy is valid under its schema");
        assert_eq!(
            near_sdk::serde_json::from_value::<InterestRateStrategy>(serialized)
                .expect("strategy deserialization succeeds"),
            strategy
        );
    }

    for internal_json in [
        near_sdk::serde_json::json!({"Piecewise":{"params":{"base":"0","optimal":"0.5","rate_1":"0.125","rate_2":"0.5"},"i_negative_rate_2_b":"0.1875"}}),
        near_sdk::serde_json::json!({"Exponential2":{"params":{"base":"0","top":"1","eccentricity":"1"},"i_factor":"1"}}),
    ] {
        validator
            .validate(&internal_json)
            .expect_err("internal runtime representation is not schema-valid");
        near_sdk::serde_json::from_value::<InterestRateStrategy>(internal_json)
            .expect_err("internal runtime representation is not serde-valid");
    }
}

use super::*;

#[test]
fn piecewise() {
    let s = Piecewise::new(Decimal::ZERO, dec!("0.9"), dec!("0.035"), dec!("0.6")).unwrap();

    assert!(s.at(Decimal::ZERO).near_equal(Decimal::ZERO));
    assert!(s.at(dec!("0.1")).near_equal(dec!("0.0035")));
    assert!(s.at(dec!("0.5")).near_equal(dec!("0.0175")));
    assert!(s.at(dec!("0.6")).near_equal(dec!("0.021")));
    assert!(s.at(dec!("0.9")).near_equal(dec!("0.0315")));
    assert!(s.at(dec!("0.95")).near_equal(dec!("0.0615")));
    assert!(s.at(Decimal::ONE).near_equal(dec!("0.0915")));
}

// Backstop for `fuzz_decimals` (ENG-341): the harness predicts and skips
// the `base > optimal*(rate_2 - rate_1)` region because `Piecewise::new`
// computes `optimal*(rate_2 - rate_1) - base` as an unsigned `Decimal` and
// underflows there — and libfuzzer-sys can't tell that abort from a real
// crash. The abort, the symptom of the tracked bug, is asserted here so the
// suppressed region stays pinned. (U512 underflow panics with "arithmetic
// operation overflow".)
#[test]
// Match only the stable "overflow" substring, not the full toolchain- /
// backend-specific panic text (U512 emits "arithmetic operation overflow").
#[should_panic(expected = "overflow")]
fn piecewise_new_underflows_when_base_exceeds_cross_term() {
    // optimal*(rate_2 - rate_1) = 0.9*(0.1 - 0.0) = 0.09; base = 0.5 > 0.09.
    let _ = Piecewise::new(dec!("0.5"), dec!("0.9"), dec!("0.0"), dec!("0.1"));
}

#[test]
fn exponential2() {
    let s = Exponential2::new(dec!("0.005"), dec!("0.08"), dec!("6")).unwrap();
    assert!(s.at(Decimal::ZERO).near_equal(dec!("0.005")));
    assert!(s
        .at(dec!("0.25"))
        .near_equal(dec!("0.00717669895803117868762306839097547161")));
    assert!(s.at(Decimal::ONE_HALF).near_equal(Decimal::ONE.div(75u32)));
}
