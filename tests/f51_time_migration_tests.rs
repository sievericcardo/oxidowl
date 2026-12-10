//! F51 — observable-behaviour pins for the time-library swap.
//!
//! The `review_*` tests below are red-before regressions: each was added
//! against the already-migrated tree to reproduce behaviour captured from the
//! pre-swap implementation (branch `b6c0d839`). The values in the other tests
//! are also pre-swap, except `supported_year_range_is_stable`, which documents
//! the post-migration jiff boundary.

use oxidowl::{
    core::reasoner::datatype_validation::DatatypeValidator,
    ontology::{IRI, Literal},
    reasoning::datatypes::{DateTimeValueSpace, TimeValueSpace, ValueSpaceHandler},
    swrl::{
        SWRLBuiltIn, SWRLValue,
        datetime_builtins::{
            AddDayTimeDurationToDateBuiltIn, AddYearMonthDurationToDateBuiltIn,
            SubtractTimesBuiltIn, SubtractYearMonthDurationFromDateBuiltIn,
            SubtractYearMonthDurationFromDateTimeBuiltIn, parse_year_month_duration,
        },
        datetime_constructor_builtins::TimeBuiltIn,
        temporal::TemporalValue,
    },
    validation::shacl::constraints::literal_compare::compare_terms,
};

fn typed(value: &str, datatype: &str) -> SWRLValue {
    SWRLValue::Literal(Literal::with_datatype(
        value.to_string(),
        IRI::new(datatype),
    ))
}

fn date(value: &str) -> SWRLValue {
    typed(value, "http://www.w3.org/2001/XMLSchema#date")
}

fn year_month(value: &str) -> SWRLValue {
    typed(value, "http://www.w3.org/2001/XMLSchema#yearMonthDuration")
}

fn day_time(value: &str) -> SWRLValue {
    typed(value, "http://www.w3.org/2001/XMLSchema#dayTimeDuration")
}

fn result_value(result: SWRLValue) -> String {
    match result {
        SWRLValue::Literal(lit) => lit.value,
        other => panic!("expected literal result, got {other:?}"),
    }
}

#[test]
fn month_end_clamping_is_unchanged() {
    let builtin = AddYearMonthDurationToDateBuiltIn;
    for (input, duration, expected) in [
        ("2024-01-31", "P1M", "2024-02-29"),
        ("2023-01-31", "P1M", "2023-02-28"),
        ("2024-03-31", "P1M", "2024-04-30"),
        ("2024-01-31", "P0M", "2024-01-31"),
    ] {
        let result = builtin
            .execute(&[date(input), year_month(duration)])
            .expect("date + yearMonthDuration");
        assert_eq!(result_value(result), expected, "{input} + {duration}");
    }
}

#[test]
fn signed_month_cast_paths_are_unchanged() {
    let add = AddYearMonthDurationToDateBuiltIn;
    let sub = SubtractYearMonthDurationFromDateBuiltIn;
    assert_eq!(
        result_value(
            add.execute(&[date("2024-01-31"), year_month("P1Y")])
                .expect("add")
        ),
        "2025-01-31"
    );
    assert_eq!(
        result_value(
            sub.execute(&[date("2024-01-31"), year_month("P1M")])
                .expect("subtract")
        ),
        "2023-12-31"
    );
}

#[test]
fn calendar_months_and_exact_durations_stay_different() {
    let date_add = AddDayTimeDurationToDateBuiltIn;
    assert_eq!(
        result_value(
            date_add
                .execute(&[date("2024-01-31"), day_time("PT24H0M0S")])
                .expect("date + exact day")
        ),
        "2024-02-01"
    );
    let month_add = AddYearMonthDurationToDateBuiltIn;
    assert_eq!(
        result_value(
            month_add
                .execute(&[date("2024-01-31"), year_month("P1M")])
                .expect("date + one month")
        ),
        "2024-02-29"
    );
}

#[test]
fn clock_24_is_rejected_in_constructors_and_parsing() {
    let time = TimeBuiltIn;
    let args = [
        SWRLValue::String("result".to_string()),
        SWRLValue::Integer(24),
        SWRLValue::Integer(0),
        SWRLValue::Integer(0),
    ];
    assert!(time.execute(&args).is_err(), "24:00:00 must be rejected");
    let handler = DateTimeValueSpace;
    assert!(!handler.is_valid_literal("2024-01-15T24:00:00Z"));
    assert!(!handler.is_valid_literal("2024-01-15T24:00:00"));
    assert!(!TimeValueSpace.is_valid_literal("24:00:00"));
}

#[test]
fn fractional_seconds_keep_the_old_lexical_shape() {
    let handler = DateTimeValueSpace;
    for (input, expected) in [
        ("2024-01-15T10:30:00Z", "2024-01-15T10:30:00+00:00"),
        ("2024-01-15T10:30:00.001Z", "2024-01-15T10:30:00.001+00:00"),
        (
            "2024-01-15T10:30:00.000001Z",
            "2024-01-15T10:30:00.000001+00:00",
        ),
        (
            "2024-01-15T10:30:00.000000001Z",
            "2024-01-15T10:30:00.000000001+00:00",
        ),
        ("2024-01-15T10:30:00.12Z", "2024-01-15T10:30:00.120+00:00"),
        (
            "2024-01-15T10:30:00.123456789012Z",
            "2024-01-15T10:30:00.123456789+00:00",
        ),
    ] {
        assert_eq!(handler.normalise(input), expected, "{input}");
    }
}

#[test]
fn offset_equality_and_shacl_compare_are_by_instant() {
    let handler = DateTimeValueSpace;
    assert!(
        handler
            .are_equal("2024-01-15T10:30:00+02:00", "2024-01-15T08:30:00Z")
            .unwrap()
    );
    assert!(
        !handler
            .are_equal("2024-01-15T10:30:00+02:00", "2024-01-15T10:30:00Z")
            .unwrap()
    );

    let dt = "http://www.w3.org/2001/XMLSchema#dateTime";
    let a = typed("2024-01-15T10:30:00+02:00", dt);
    let b = typed("2024-01-15T08:30:00Z", dt);
    let c = typed("2024-01-15T10:30:00Z", dt);
    let cmp = |x: &SWRLValue, y: &SWRLValue| match (x, y) {
        (SWRLValue::Literal(l), SWRLValue::Literal(r)) => compare_terms(
            &oxidowl::semantics::RdfTerm::Literal {
                value: l.value.clone(),
                datatype: l.datatype.clone(),
                language: l.language.clone(),
                direction: None,
            },
            &oxidowl::semantics::RdfTerm::Literal {
                value: r.value.clone(),
                datatype: r.datatype.clone(),
                language: r.language.clone(),
                direction: None,
            },
        ),
        _ => panic!("literal terms only"),
    };
    assert_eq!(cmp(&a, &b), Some(std::cmp::Ordering::Equal));
    assert_eq!(cmp(&a, &c), Some(std::cmp::Ordering::Less));
}

#[test]
fn supported_year_range_is_stable() {
    let handler = DateTimeValueSpace;
    assert!(handler.is_valid_literal("0001-01-01T00:00:00Z"));
    assert!(handler.is_valid_literal("9999-12-30T21:00:00Z"));
    // The new instant type stops at 9999-12-30T22:00:00Z (its range reserves a
    // day for offsets), and year 10000 is outside the civil range; no fixture
    // or conformance case uses either boundary.
    assert!(!handler.is_valid_literal("9999-12-31T23:59:59Z"));
    assert!(!handler.is_valid_literal("10000-01-01T00:00:00Z"));
}

// ── RED-BEFORE regressions from the rejected code review ──────────────────
// Each test below was added BEFORE the corresponding fix and observed failing
// on the migrated tree. All values were verified against chrono 0.4.45 from
// the pre-swap source (`git show b6c0d839:src/swrl/temporal.rs`).

#[test]
fn review_hh_mm_and_short_fraction_time_parsing() {
    // TEST RED — F51 review #1: chrono NaiveTime::from_str accepted HH:MM and
    // padded a two-digit fraction to AutoSi's three digits.
    let short = TemporalValue::from_swrl_value(&SWRLValue::String("14:30".to_string()))
        .expect("old FromStr accepted HH:MM");
    let TemporalValue::Time(t) = short else {
        panic!("expected Time temporal value");
    };
    assert_eq!(i32::from(t.hour()), 14);
    assert_eq!(i32::from(t.minute()), 30);
    assert_eq!(i32::from(t.second()), 0);

    let fraction = TemporalValue::from_swrl_value(&SWRLValue::String("14:30:45.12".to_string()))
        .expect("old FromStr accepted a two-digit fraction");
    assert_eq!(
        fraction.to_swrl_value(),
        SWRLValue::String("14:30:45.120".to_string())
    );
}

#[test]
fn review_no_offset_datetime_fraction_and_display() {
    // TEST RED — F51 review #2 and #5: chrono NaiveDateTime::from_str accepted
    // a fractional no-offset timestamp, and its Display used a space separator.
    for (input, expected) in [
        ("2015-09-18T23:56:04.12", "2015-09-18 23:56:04.120"),
        ("2015-09-18T23:56:04", "2015-09-18 23:56:04"),
    ] {
        let value = TemporalValue::from_swrl_value(&SWRLValue::String(input.to_string()))
            .unwrap_or_else(|e| panic!("old FromStr accepted {input}: {e}"));
        assert_eq!(
            value.to_swrl_value(),
            SWRLValue::String(expected.to_string()),
            "{input}"
        );
    }
    // chrono FromStr rejected a space separator; keep rejecting it.
    assert!(
        TemporalValue::from_swrl_value(&SWRLValue::String("2015-09-18 23:56:04".to_string()))
            .is_err()
    );
}

#[test]
fn review_leap_second_is_not_equal_to_the_previous_second() {
    // TEST RED — F51 review #3: chrono kept 23:59:60 distinct from 23:59:59.
    // The fail-closed fix rejects 60; both outcomes satisfy "not equal".
    let h = DateTimeValueSpace;
    assert_ne!(
        h.are_equal("2015-09-18T23:59:60Z", "2015-09-18T23:59:59Z")
            .ok(),
        Some(true),
        "a leap second must never compare equal to :59"
    );
    assert!(!h.is_valid_literal("2015-09-18T23:59:60Z"));
    assert!(h.is_valid_literal("2015-09-18T23:59:59Z"));
}

#[test]
fn review_time_auto_si_fraction_shape() {
    // TEST RED — F51 review #4: chrono normalised 1/2-digit fractions to
    // three/six/nine digits; the new Display printed the raw digit count.
    let h = TimeValueSpace;
    for (input, expected) in [
        ("14:30:45.1", "14:30:45.100"),
        ("14:30:45.12", "14:30:45.120"),
        ("14:30:45.123456", "14:30:45.123456"),
        ("14:30:45.123456789", "14:30:45.123456789"),
    ] {
        assert_eq!(h.normalise(input), expected, "{input}");
    }
}

#[test]
fn review_non_ascii_datetime_does_not_panic() {
    // TEST RED — F51 review #6a: the old byte slice at index 19 panicked when
    // that byte was inside a multi-byte UTF-8 character (untrusted literal).
    let mut value = String::from("2015-09-18T10:00:"); // 17 bytes
    value.push('€'); // bytes 17..20, byte 19 is a continuation byte
    value.push_str("00Z");
    assert!(!value.is_char_boundary(19), "fixture must span byte 19");
    let verdict = TemporalValue::from_swrl_value(&SWRLValue::String(value));
    assert!(verdict.is_err(), "malformed literal must fail cleanly");
}

#[test]
fn review_year_month_trailing_digits_are_rejected() {
    // TEST RED — F51 review #6b: digits with no Y/M designator were discarded.
    assert!(parse_year_month_duration("P3").is_err());
    assert!(parse_year_month_duration("P1Y2").is_err());
}

/// TEST RED — F51 final fix: the four remaining unguarded leap-second paths.
/// Added and run against the unmodified tree before applying the guards.
/// Checks are aggregated so the red run reports every failing entry point.
#[test]
fn review_leap_second_is_rejected_on_every_entry_point() {
    use oxidowl::semantics::RdfTerm;
    use std::cmp::Ordering;

    const XSD_DATETIME: &str = "http://www.w3.org/2001/XMLSchema#dateTime";
    const XSD_TIME: &str = "http://www.w3.org/2001/XMLSchema#time";
    const XSD_YM: &str = "http://www.w3.org/2001/XMLSchema#yearMonthDuration";
    const MIN_INCLUSIVE: &str = "http://www.w3.org/2001/XMLSchema#minInclusive";

    let dt60 = "2015-09-18T23:59:60Z";
    let dt59 = "2015-09-18T23:59:59Z";
    let bare60 = "2015-09-18T23:59:60";
    let bare59 = "2015-09-18T23:59:59";
    let t60 = "23:59:60";
    let t59 = "23:59:59";

    let mut failures: Vec<String> = Vec::new();
    let mut check = |ok: bool, label: &str| {
        if !ok {
            failures.push(label.to_string());
        }
    };

    let rdf_dt = |value: &str| RdfTerm::Literal {
        value: value.to_string(),
        datatype: Some(url::Url::parse(XSD_DATETIME).expect("url")),
        language: None,
        direction: None,
    };

    // 1. xsd:dateTime handler — leap seconds invalid, :59 untouched.
    let d = DateTimeValueSpace;
    check(
        !d.is_valid_literal(dt60),
        "DateTimeValueSpace::is_valid_literal(:60)",
    );
    check(
        d.is_valid_literal(dt59),
        "DateTimeValueSpace::is_valid_literal(:59)",
    );
    check(
        d.are_equal(dt60, dt59).is_err(),
        "DateTimeValueSpace::are_equal(:60,:59)",
    );
    check(
        d.are_equal(dt59, dt59).unwrap(),
        "DateTimeValueSpace::are_equal(:59,:59)",
    );
    check(
        d.satisfies_facet(dt60, MIN_INCLUSIVE, dt59).is_err(),
        "DateTimeValueSpace::satisfies_facet(:60)",
    );
    check(
        d.satisfies_facet(dt59, MIN_INCLUSIVE, dt59).unwrap(),
        "DateTimeValueSpace::satisfies_facet(:59)",
    );
    check(
        d.normalise(dt60) == dt60,
        "DateTimeValueSpace::normalise(:60) must be unchanged",
    );
    check(
        d.normalise(dt59) == "2015-09-18T23:59:59+00:00",
        "DateTimeValueSpace::normalise(:59)",
    );

    // 2. xsd:time handler — normalise must not canonicalise :60 to :59.
    let t = TimeValueSpace;
    check(
        !t.is_valid_literal(t60),
        "TimeValueSpace::is_valid_literal(:60)",
    );
    check(
        t.is_valid_literal(t59),
        "TimeValueSpace::is_valid_literal(:59)",
    );
    check(
        t.are_equal(t60, t59).is_err(),
        "TimeValueSpace::are_equal(:60,:59)",
    );
    check(
        t.are_equal(t59, t59).unwrap(),
        "TimeValueSpace::are_equal(:59,:59)",
    );
    check(
        t.satisfies_facet(t60, MIN_INCLUSIVE, t59).is_err(),
        "TimeValueSpace::satisfies_facet(:60)",
    );
    check(
        t.satisfies_facet(t59, MIN_INCLUSIVE, t59).unwrap(),
        "TimeValueSpace::satisfies_facet(:59)",
    );
    check(
        t.normalise(t60) == t60,
        "TimeValueSpace::normalise(:60) must be unchanged",
    );
    check(t.normalise(t59) == t59, "TimeValueSpace::normalise(:59)");

    // 3. SHACL value-space compare — Z-suffixed and no-offset inputs.
    check(
        compare_terms(&rdf_dt(dt60), &rdf_dt(dt59)).is_none(),
        "SHACL compare_datetimes(Z :60) must be None",
    );
    check(
        compare_terms(&rdf_dt(bare60), &rdf_dt(bare59)).is_none(),
        "SHACL compare_datetimes(no-TZ :60) must be None",
    );
    check(
        compare_terms(&rdf_dt(dt59), &rdf_dt(dt59)) == Some(Ordering::Equal),
        "SHACL compare_datetimes(Z :59) positive control",
    );
    check(
        compare_terms(&rdf_dt(bare59), &rdf_dt(dt59)) == Some(Ordering::Equal),
        "SHACL compare_datetimes(no-TZ :59) positive control",
    );

    // 4. TemporalValue::from_literal / from_swrl_value exercise the private
    // parse_time / parse_datetime entry points transitively.
    check(
        TemporalValue::from_literal(&Literal::with_datatype(t60.into(), IRI::new(XSD_TIME)))
            .is_err(),
        "TemporalValue::from_literal(xsd:time :60)",
    );
    check(
        TemporalValue::from_literal(&Literal::with_datatype(dt60.into(), IRI::new(XSD_DATETIME)))
            .is_err(),
        "TemporalValue::from_literal(xsd:dateTime :60)",
    );
    check(
        TemporalValue::from_swrl_value(&SWRLValue::String(t60.into())).is_err(),
        "TemporalValue::from_swrl_value(time :60)",
    );
    check(
        TemporalValue::from_swrl_value(&SWRLValue::String(bare60.into())).is_err(),
        "TemporalValue::from_swrl_value(no-TZ :60)",
    );
    check(
        TemporalValue::from_literal(&Literal::with_datatype(t59.into(), IRI::new(XSD_TIME)))
            .is_ok(),
        "TemporalValue::from_literal(xsd:time :59) positive control",
    );
    check(
        TemporalValue::from_swrl_value(&SWRLValue::String(bare59.into())).is_ok(),
        "TemporalValue::from_swrl_value(no-TZ :59) positive control",
    );

    // 5. Builtins using parse_time / parse_date_time must fail, not fold.
    let subtract_times = SubtractTimesBuiltIn;
    check(
        subtract_times
            .execute(&[typed(t60, XSD_TIME), typed(t59, XSD_TIME)])
            .is_err(),
        "subtractTimes(:60,:59) must fail, not PT0S",
    );
    check(
        subtract_times
            .execute(&[typed(t59, XSD_TIME), typed(t59, XSD_TIME)])
            .is_ok(),
        "subtractTimes(:59,:59) positive control",
    );
    let subtract_ym = SubtractYearMonthDurationFromDateTimeBuiltIn;
    check(
        subtract_ym
            .execute(&[typed(dt60, XSD_DATETIME), typed("P0Y", XSD_YM)])
            .is_err(),
        "subtractYearMonthDurationFromDateTime(Z :60) must fail",
    );
    check(
        subtract_ym
            .execute(&[typed(bare60, XSD_DATETIME), typed("P0Y", XSD_YM)])
            .is_err(),
        "subtractYearMonthDurationFromDateTime(no-TZ :60) must fail",
    );
    check(
        subtract_ym
            .execute(&[typed(bare59, XSD_DATETIME), typed("P0Y", XSD_YM)])
            .is_ok(),
        "subtractYearMonthDurationFromDateTime(no-TZ :59) positive control",
    );

    assert!(
        failures.is_empty(),
        "leap-second entry points still wrong: {failures:#?}"
    );
}

/// TEST RED — F51 QA R1: the core reasoner datatype validator still accepts
/// seconds 60, unlike every value-space/SWRL/SHACL path after F51.
#[test]
fn review_core_datatype_validator_rejects_leap_seconds() {
    const XSD_DATETIME: &str = "http://www.w3.org/2001/XMLSchema#dateTime";
    const XSD_DATETIMESTAMP: &str = "http://www.w3.org/2001/XMLSchema#dateTimeStamp";
    const XSD_TIME: &str = "http://www.w3.org/2001/XMLSchema#time";

    let validator = DatatypeValidator::new();
    let valid = |datatype: &str, value: &str| {
        validator
            .validate_literal(&Literal::with_datatype(
                value.to_string(),
                IRI::new(datatype),
            ))
            .expect("known XSD datatype must not error")
    };

    let mut failures: Vec<String> = Vec::new();
    let mut check = |ok: bool, label: &str| {
        if !ok {
            failures.push(label.to_string());
        }
    };

    // Fail closed: :60 must not validate, with or without offset/fraction.
    check(
        !valid(XSD_DATETIME, "2015-09-18T23:59:60Z"),
        "xsd:dateTime Z :60",
    );
    check(
        !valid(XSD_DATETIME, "2015-09-18T23:59:60"),
        "xsd:dateTime no-TZ :60",
    );
    check(
        !valid(XSD_DATETIME, "2015-09-18T23:59:60.12Z"),
        "xsd:dateTime fraction :60",
    );
    check(
        !valid(XSD_DATETIMESTAMP, "2015-09-18T23:59:60Z"),
        "xsd:dateTimeStamp Z :60",
    );
    check(!valid(XSD_TIME, "23:59:60"), "xsd:time :60");
    check(
        !valid(XSD_TIME, "23:59:60.12+02:00"),
        "xsd:time fraction/offset :60",
    );

    // Unchanged outcomes: :59, fractions, offsets and 24:00:00 all stay valid.
    check(
        valid(XSD_DATETIME, "2015-09-18T23:59:59Z"),
        "xsd:dateTime Z :59",
    );
    check(
        valid(XSD_DATETIME, "2015-09-18T23:59:59"),
        "xsd:dateTime no-TZ :59",
    );
    check(
        valid(XSD_DATETIME, "2015-09-18T23:56:04.12+02:00"),
        "xsd:dateTime fraction/offset",
    );
    check(
        valid(XSD_DATETIME, "2015-09-18T24:00:00Z"),
        "xsd:dateTime 24:00:00",
    );
    check(
        valid(XSD_DATETIMESTAMP, "2015-09-18T23:59:59Z"),
        "xsd:dateTimeStamp Z :59",
    );
    check(valid(XSD_TIME, "23:59:59"), "xsd:time :59");
    check(valid(XSD_TIME, "14:30:45"), "xsd:time seconds required");
    check(valid(XSD_TIME, "14:30:45.12"), "xsd:time fraction");
    check(valid(XSD_TIME, "23:59:59+02:00"), "xsd:time offset");
    check(valid(XSD_TIME, "24:00:00"), "xsd:time 24:00:00");
    check(!valid(XSD_TIME, "14:30"), "xsd:time still requires seconds");

    assert!(
        failures.is_empty(),
        "core datatype validator regression: {failures:#?}"
    );
}
