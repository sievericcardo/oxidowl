//! # B4a — datatype soundness (OWL 2 DL fix plan §B4)
//!
//! Locks in the five defects fixed by B4a:
//!
//! 1. **Exact numeric equality/ordering** — integers as `i128`,
//!    `xsd:decimal` as `(coefficient, scale)`, `owl:rational` as a reduced
//!    fraction; `f64` is used only for `xsd:float`/`xsd:double`.
//! 2. **Date/time ordering** — parsed seven-property values with XSD
//!    comparison rules (UTC-normalised instants, day numbers, seconds of day,
//!    months-then-seconds for durations).
//! 3. **`rdf:langString` membership** — language-tagged literals are
//!    `rdf:langString` values, tags compare case-insensitively, `langRange`
//!    works.
//! 4. **Unknown datatype / facet is an error** — never silent satisfaction;
//!    `rdf:XMLLiteral` gets a well-formedness check, `rdf:HTML` is documented
//!    as unconstrained.
//! 5. **Datatype disjointness** — numeric subranges (`positiveInteger ⊓
//!    negativeInteger`), numeric primitives (`decimal ⊓ double`) and temporal
//!    kinds (`date ⊓ dateTime`), with negative twins.

use oxidowl::{
    Reasoner, ReasonerConfig,
    core::reasoner::datatype_validation::{DatatypeValidator, RangeValue},
    ontology::{DataRange, FacetRestriction, IRI, Literal},
    parsers::parse_functional,
};
use std::collections::HashSet;

#[path = "helpers/mod.rs"]
mod helpers;

use helpers::df::DF;

const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
const OWL: &str = "http://www.w3.org/2002/07/owl#";
const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const RDFS: &str = "http://www.w3.org/2000/01/rdf-schema#";
const MIN_INCLUSIVE: &str = "http://www.w3.org/2001/XMLSchema#minInclusive";
const MAX_INCLUSIVE: &str = "http://www.w3.org/2001/XMLSchema#maxInclusive";
const MIN_EXCLUSIVE: &str = "http://www.w3.org/2001/XMLSchema#minExclusive";
const MAX_EXCLUSIVE: &str = "http://www.w3.org/2001/XMLSchema#maxExclusive";
const LANG_RANGE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#langRange";

fn iri(ns: &str, local: &str) -> IRI {
    IRI::new(&format!("{ns}{local}"))
}

fn xsd(local: &str) -> IRI {
    iri(XSD, local)
}

fn typed(value: &str, datatype: IRI) -> Literal {
    Literal::with_datatype(value.to_string(), datatype)
}

fn tagged(value: &str, language: &str) -> Literal {
    Literal::with_language(value.to_string(), language.to_string())
}

/// Membership of `literal` in `range` (`Err` propagates).
fn member(literal: &Literal, range: &DataRange) -> oxidowl::Result<bool> {
    DatatypeValidator::new().literal_satisfies_data_range(literal, range)
}

fn datatype_range(local: &str) -> DataRange {
    DataRange::Datatype(xsd(local))
}

/// `DatatypeRestriction(base, facet bound)`.
fn bound_range(base: &str, facet: &str, bound: &Literal) -> DataRange {
    DataRange::DatatypeRestriction {
        datatype: xsd(base),
        restrictions: vec![FacetRestriction {
            facet: IRI::new(facet),
            value: bound.clone(),
        }],
    }
}

/// Is `value`^^`base` inside `[facet bound]`? (the facet value carries the
/// same datatype the OWL 2 structural spec requires of a bound).
fn in_bound(value: &str, base: &str, facet: &str, bound: &str) -> oxidowl::Result<bool> {
    let literal = typed(value, xsd(base));
    let bound_literal = typed(bound, xsd(base));
    member(&literal, &bound_range(base, facet, &bound_literal))
}

fn equal(a: &Literal, b: &Literal) -> bool {
    DatatypeValidator::literal_values_equal(a, b)
}

// ═══════════════════════════════════════════════════════════════════════════
// 1. Exact numeric equality / ordering
// ═══════════════════════════════════════════════════════════════════════════

/// Two integers above 2^53 must stay distinct: `f64` would round both to
/// 9007199254740992 and report them equal.
#[test]
fn big_integers_above_2_pow_53_stay_distinct() {
    let a = typed("9007199254740993", xsd("integer"));
    let b = typed("9007199254740992", xsd("integer"));
    assert!(
        !equal(&a, &b),
        "9007199254740993 must not equal 9007199254740992"
    );
    assert!(equal(&a, &a), "a value must equal itself");

    // …and the *ordering* facet must see the difference too (minInclusive
    // 9007199254740993 admits …993 but not …992).
    assert!(
        in_bound(
            "9007199254740993",
            "integer",
            MIN_INCLUSIVE,
            "9007199254740993"
        )
        .expect("membership must not error"),
        "…993 satisfies minInclusive …993"
    );
    assert!(
        !in_bound(
            "9007199254740992",
            "integer",
            MIN_INCLUSIVE,
            "9007199254740993"
        )
        .expect("membership must not error"),
        "…992 (which rounds to …993 in f64) must NOT satisfy minInclusive …993"
    );
}

/// `"1.0"^^xsd:decimal` and `"1"^^xsd:integer` denote one value (integer ⊑
/// decimal), at any scale.
#[test]
fn decimal_and_integer_of_equal_value_are_equal() {
    let one_decimal = typed("1.0", xsd("decimal"));
    let one_integer = typed("1", xsd("integer"));
    assert!(
        equal(&one_decimal, &one_integer),
        "1.0 decimal == 1 integer"
    );
    assert!(
        equal(&one_integer, &one_decimal),
        "1 integer == 1.0 decimal"
    );

    let scaled = typed("1.10", xsd("decimal"));
    let unscaled = typed("1.1", xsd("decimal"));
    assert!(
        equal(&scaled, &unscaled),
        "scale is not part of the decimal value"
    );
    assert!(
        !equal(&typed("1.2", xsd("decimal")), &unscaled),
        "1.2 != 1.1"
    );
}

/// `owl:rational` is exact: `1/3` never equals a rounded decimal, and a
/// reduced fraction equals its unreduced spelling.
#[test]
fn rational_values_are_exact() {
    let third = typed("1/3", iri(OWL, "rational"));
    let rounded = typed("0.333333333333333333", xsd("decimal"));
    assert!(!equal(&third, &rounded), "1/3 != 0.333…3 (18 digits)");

    let half = typed("1/2", iri(OWL, "rational"));
    let half_decimal = typed("0.5", xsd("decimal"));
    assert!(equal(&half, &half_decimal), "1/2 == 0.5 across datatypes");

    let unreduced = typed("2/4", iri(OWL, "rational"));
    assert!(equal(&half, &unreduced), "2/4 reduces to 1/2");

    // Ordering facets over rationals: 0.33 < 1/3 < 0.34.
    let rational_range = |bound: &str, facet: &str| -> DataRange {
        DataRange::DatatypeRestriction {
            datatype: iri(OWL, "rational"),
            restrictions: vec![FacetRestriction {
                facet: IRI::new(facet),
                value: typed(bound, xsd("decimal")),
            }],
        }
    };
    assert!(
        member(&third, &rational_range("0.34", MAX_INCLUSIVE)).expect("membership must not error"),
        "1/3 ≤ 0.34"
    );
    assert!(
        !member(&third, &rational_range("0.33", MAX_INCLUSIVE)).expect("membership must not error"),
        "1/3 > 0.33"
    );
    assert!(
        member(&third, &rational_range("0.33", MIN_INCLUSIVE)).expect("membership must not error"),
        "1/3 ≥ 0.33"
    );
}

/// `INF`, `-INF` and `NaN` are **not** `owl:real`/`owl:rational` values, and
/// neither is exponent notation (the `owl:rational` grammar is
/// `numerator '/' denominator`; `owl:real` provides no lexical forms of its
/// own — OWL 2 §4.1).
#[test]
fn real_and_rational_reject_non_exact_lexical_forms() {
    let validator = DatatypeValidator::new();
    let real = iri(OWL, "real");
    let rational = iri(OWL, "rational");

    assert!(
        validator
            .validate_literal(&typed("1.5", real.clone()))
            .expect("known datatype must not error"),
        "1.5 is a real"
    );
    assert!(
        validator
            .validate_literal(&typed("1/3", rational.clone()))
            .expect("known datatype must not error"),
        "1/3 is a rational"
    );
    for bad in ["NaN", "INF", "-INF", "1E5"] {
        assert!(
            !validator
                .validate_literal(&typed(bad, real.clone()))
                .expect("known datatype must not error"),
            "{bad} must NOT be an owl:real lexical form"
        );
        assert!(
            !validator
                .validate_literal(&typed(bad, rational.clone()))
                .expect("known datatype must not error"),
            "{bad} must NOT be an owl:rational lexical form"
        );
    }

    // …while `xsd:double` keeps its IEEE values, including INF/NaN.
    assert!(
        validator
            .validate_literal(&typed("NaN", xsd("double")))
            .expect("known datatype must not error"),
        "NaN is a xsd:double"
    );
    assert!(
        validator
            .validate_literal(&typed("INF", xsd("double")))
            .expect("known datatype must not error"),
        "INF is a xsd:double"
    );
}

/// A decimal literal is in the `owl:real` value space, a `NaN` double is not
/// (its value is not a real number), and a string never is.
#[test]
fn owl_real_value_space_membership_is_value_based() {
    let real = DataRange::Datatype(iri(OWL, "real"));
    assert!(
        member(&typed("1.5", xsd("decimal")), &real).expect("membership must not error"),
        "1.5^^decimal ∈ owl:real"
    );
    assert!(
        member(&typed("1/3", iri(OWL, "rational")), &real).expect("membership must not error"),
        "1/3^^owl:rational ∈ owl:real"
    );
    assert!(
        !member(&typed("NaN", xsd("double")), &real).expect("membership must not error"),
        "NaN^^xsd:double ∉ owl:real"
    );
    assert!(
        !member(&typed("hello", xsd("string")), &real).expect("membership must not error"),
        "a string ∉ owl:real"
    );
}

/// Cross-primitive numeric equality: `xsd:decimal` and `xsd:double` hold
/// disjoint value spaces (XSD 1.1 §2.2.3; HermiT agrees), so equal spellings
/// are *not* the same value.
#[test]
fn decimal_and_double_are_distinct_values() {
    let decimal_one = typed("1.0", xsd("decimal"));
    let double_one = typed("1.0", xsd("double"));
    assert!(
        !equal(&decimal_one, &double_one),
        "decimal and double value spaces are disjoint"
    );
    assert!(
        !equal(&typed("1", xsd("integer")), &typed("1", xsd("double"))),
        "integer and double value spaces are disjoint"
    );
    // Exact families, on the other hand, do share one value space.
    assert!(
        equal(&typed("1", xsd("integer")), &typed("1.0", xsd("decimal"))),
        "integer and decimal share one value space"
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// 2. Date/time/dateTime/duration/g* ordering
// ═══════════════════════════════════════════════════════════════════════════

/// W3C-style `maxInclusive` consistency: two `dateTime` values denoting the
/// *same instant* with different offsets — the bound holds; the contradicting
/// instant does not.
#[test]
fn datetime_ordering_facet_is_timezone_aware() {
    // Same instant as the bound (2020-01-01T00:00:00Z == 2019-12-31T23:00:00-01:00).
    assert!(
        in_bound(
            "2019-12-31T23:00:00-01:00",
            "dateTime",
            MAX_INCLUSIVE,
            "2020-01-01T00:00:00Z"
        )
        .expect("membership must not error"),
        "the same instant must satisfy maxInclusive"
    );
    // Contradicting case: 2019-12-31T23:00:00-02:00 is 2020-01-01T01:00:00Z,
    // one hour *after* the bound.
    assert!(
        !in_bound(
            "2019-12-31T23:00:00-02:00",
            "dateTime",
            MAX_INCLUSIVE,
            "2020-01-01T00:00:00Z"
        )
        .expect("membership must not error"),
        "an instant after the bound must not satisfy maxInclusive"
    );
    // minInclusive symmetric case.
    assert!(
        in_bound(
            "2020-01-01T01:00:00+01:00",
            "dateTime",
            MIN_INCLUSIVE,
            "2020-01-01T00:00:00Z"
        )
        .expect("membership must not error"),
        "2020-01-01T01:00:00+01:00 == 2020-01-01T00:00:00Z"
    );
}

/// A `dateTime` with a timezone versus one without is *indeterminate* under
/// XSD: the bound check must fail (conservatively), never pass.
#[test]
fn datetime_facet_with_mixed_timezone_presence_fails_closed() {
    assert!(
        !in_bound(
            "2019-12-31T23:00:00Z",
            "dateTime",
            MAX_INCLUSIVE,
            "2020-01-01T00:00:00" // no timezone
        )
        .expect("membership must not error"),
        "mixed timezone presence is indeterminate → the bound does not hold"
    );
    // Both timezone-less values compare on their local timeline and do work.
    assert!(
        in_bound(
            "2019-12-31T23:00:00",
            "dateTime",
            MAX_INCLUSIVE,
            "2020-01-01T00:00:00"
        )
        .expect("membership must not error"),
        "timezone-less dateTime values compare directly"
    );
}

/// Equality of `dateTime` literals normalises offsets to one instant.
#[test]
fn datetime_equality_is_timezone_aware() {
    let a = typed("2019-12-31T23:00:00-01:00", xsd("dateTime"));
    let b = typed("2020-01-01T00:00:00Z", xsd("dateTime"));
    let c = typed("2020-01-01T00:00:00+01:00", xsd("dateTime"));
    assert!(equal(&a, &b), "same instant, different offset → equal");
    assert!(!equal(&a, &c), "a different instant must not be equal");

    // Indeterminate: with vs. without a timezone is never equality.
    let naive = typed("2020-01-01T00:00:00", xsd("dateTime"));
    assert!(
        !equal(&b, &naive),
        "a zoned and a zone-less dateTime are not comparable → not equal"
    );

    // A dateTimeStamp shares dateTime's value space.
    let stamp = typed("2020-01-01T00:00:00Z", xsd("dateTimeStamp"));
    assert!(
        equal(&b, &stamp),
        "dateTimeStamp ⊑ dateTime: one value space"
    );
}

/// `date` orders by day number, `time` by seconds of day (normalised when
/// both sides carry a timezone), `duration` by months then seconds, and the
/// `g*` families by their calendar fields.
#[test]
fn date_time_and_duration_ordering_facets() {
    // date: day numbers.
    assert!(
        in_bound("2019-12-31", "date", MAX_INCLUSIVE, "2020-01-01")
            .expect("membership must not error"),
        "2019-12-31 ≤ 2020-01-01"
    );
    assert!(
        !in_bound("2020-01-02", "date", MAX_INCLUSIVE, "2020-01-01")
            .expect("membership must not error"),
        "2020-01-02 > 2020-01-01"
    );

    // time: seconds of day, offset-normalised on both sides.
    assert!(
        in_bound("13:00:00+01:00", "time", MAX_INCLUSIVE, "12:00:00Z")
            .expect("membership must not error"),
        "13:00:00+01:00 == 12:00:00Z"
    );
    assert!(
        !in_bound("13:00:00Z", "time", MAX_INCLUSIVE, "12:00:00Z")
            .expect("membership must not error"),
        "13:00:00Z > 12:00:00Z"
    );

    // duration: months first, then seconds.
    assert!(
        in_bound("P1M", "duration", MAX_INCLUSIVE, "P1M").expect("membership must not error"),
        "P1M ≤ P1M"
    );
    assert!(
        !in_bound("P2M", "duration", MAX_INCLUSIVE, "P1M").expect("membership must not error"),
        "P2M > P1M"
    );

    // gYear: calendar order.
    assert!(
        in_bound("2021", "gYear", MIN_INCLUSIVE, "2020").expect("membership must not error"),
        "2021 ≥ 2020"
    );
    assert!(
        !in_bound("2019", "gYear", MIN_INCLUSIVE, "2020").expect("membership must not error"),
        "2019 < 2020"
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// 3. rdf:langString membership
// ═══════════════════════════════════════════════════════════════════════════

/// A language-tagged literal is an `rdf:langString` value (and an
/// `rdfs:Literal` value) but never an `xsd:string` value.
#[test]
fn language_tagged_literals_belong_to_lang_string() {
    let chat_fr = tagged("chat", "fr");
    let lang_string = DataRange::Datatype(iri(RDF, "langString"));
    let rdfs_literal = DataRange::Datatype(iri(RDFS, "Literal"));
    let string = datatype_range("string");

    assert!(
        member(&chat_fr, &lang_string).expect("membership must not error"),
        "\"chat\"@fr ∈ rdf:langString"
    );
    assert!(
        member(&chat_fr, &rdfs_literal).expect("membership must not error"),
        "\"chat\"@fr ∈ rdfs:Literal (the top datatype)"
    );
    assert!(
        !member(&chat_fr, &string).expect("membership must not error"),
        "\"chat\"@fr ∉ xsd:string — the value spaces are disjoint"
    );

    // The polarity: an untagged string is an xsd:string value, not a langString.
    let plain = typed("chat", xsd("string"));
    assert!(
        member(&plain, &string).expect("membership must not error"),
        "\"chat\"^^xsd:string ∈ xsd:string"
    );
    assert!(
        !member(&plain, &lang_string).expect("membership must not error"),
        "an untagged literal ∉ rdf:langString"
    );
}

/// Language tags compare case-insensitively (BCP 47), everything else does not.
#[test]
fn language_tags_compare_case_insensitively() {
    assert!(
        equal(&tagged("chat", "FR"), &tagged("chat", "fr")),
        "language tags are case-insensitive"
    );
    assert!(
        equal(&tagged("chat", "en-GB"), &tagged("chat", "EN-gb")),
        "including subtags"
    );
    assert!(
        !equal(&tagged("chat", "fr"), &tagged("chat", "en")),
        "different tags are different values"
    );
    assert!(
        !equal(&tagged("chat", "fr"), &tagged("chat", "fr-FR")),
        "a language range is not a full tag"
    );
    assert!(
        !equal(&tagged("chat", "fr"), &tagged("chien", "fr")),
        "different lexical forms are different values"
    );
}

/// `rdf:langRange` over `rdf:langString` (RFC 4647 basic matching).
#[test]
fn lang_range_facet_applies_to_lang_string() {
    let range = |lang: &str| -> DataRange {
        DataRange::DatatypeRestriction {
            datatype: iri(RDF, "langString"),
            restrictions: vec![FacetRestriction {
                facet: IRI::new(LANG_RANGE),
                value: Literal::new(lang.to_string()),
            }],
        }
    };
    assert!(
        member(&tagged("chat", "fr"), &range("fr")).expect("membership must not error"),
        "\"chat\"@fr satisfies langRange \"fr\""
    );
    assert!(
        !member(&tagged("chat", "en"), &range("fr")).expect("membership must not error"),
        "\"chat\"@en does not satisfy langRange \"fr\""
    );
    assert!(
        member(&tagged("colour", "en-GB"), &range("en")).expect("membership must not error"),
        "RFC 4647: range \"en\" matches tag \"en-GB\""
    );
    assert!(
        !member(&typed("chat", xsd("string")), &range("fr")).expect("membership must not error"),
        "an untagged literal has no language to match"
    );
}

/// End-to-end: a `DataHasValue` restriction with an `@fr` literal matches the
/// ABox assertion (and does not match a different language). Written in
/// Turtle because the functional-syntax parser does not (yet) accept the
/// `"v"@tag` form.
#[test]
fn data_has_value_with_language_tag_end_to_end() {
    let ttl = r#"
@prefix : <http://example.org/ls#> .
@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
@prefix owl: <http://www.w3.org/2002/07/owl#> .

:A rdf:type owl:Class ;
   owl:equivalentClass [ rdf:type owl:Restriction ;
                          owl:onProperty :p ;
                          owl:hasValue "bonjour"@fr ] .

:a :p "bonjour"@fr .
:b :p "bonjour"@en .
"#;
    let ontology = oxidowl::parsers::parse_turtle(ttl).expect("turtle must parse");
    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner must build");
    reasoner
        .load_ontology(ontology)
        .expect("ontology must load");

    let df = DF::new();
    let class = df.class_ce("http://example.org/ls#A");
    let a = df.named("http://example.org/ls#a");
    let b = df.named("http://example.org/ls#b");
    assert!(
        reasoner
            .is_instance_of(&a, &class)
            .expect("instance check must not error"),
        "a with \"bonjour\"@fr ∈ DataHasValue(:p \"bonjour\"@fr)"
    );
    assert!(
        !reasoner
            .is_instance_of(&b, &class)
            .expect("instance check must not error"),
        "b with \"bonjour\"@en ∉ DataHasValue(:p \"bonjour\"@fr)"
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// 4. Unknown datatype / facet must be an error
// ═══════════════════════════════════════════════════════════════════════════

/// An unknown datatype IRI *as a range* is an error (OWL 2 conformance
/// §2.2.1), not "every literal is a member".
#[test]
fn unknown_datatype_range_is_an_error() {
    let unknown = DataRange::Datatype(IRI::new("http://example.org/unknown#T"));
    let result = member(&typed("x", xsd("string")), &unknown);
    assert!(
        result.is_err(),
        "an unknown datatype range must be an error, got {result:?}"
    );
    let message = format!("{}", result.expect_err("must be an error"));
    assert!(
        message.contains("Unknown datatype IRI"),
        "the error must name the unknown datatype: {message}"
    );
}

/// An unknown datatype IRI *on a literal* is an error too.
#[test]
fn unknown_datatype_literal_is_an_error() {
    let validator = DatatypeValidator::new();
    let literal = typed("x", IRI::new("http://example.org/unknown#T"));
    let result = validator.validate_literal(&literal);
    assert!(
        result.is_err(),
        "an unknown datatype IRI must be an error, got {result:?}"
    );
    // …and an unknown *XSD* local name as well.
    let bogus_xsd = typed("x", xsd("notADatatype"));
    assert!(
        validator.validate_literal(&bogus_xsd).is_err(),
        "xsd:notADatatype must be an error"
    );
    // Known datatypes keep working.
    assert!(
        validator
            .validate_literal(&typed("42", xsd("integer")))
            .expect("known datatype must not error"),
        "42^^xsd:integer stays valid"
    );
}

/// An unknown constraining facet is an error — including `enumeration` and
/// `whiteSpace`, which OWL 2 §4.11 does not admit in a `DatatypeRestriction`.
#[test]
fn unknown_and_illegal_facets_are_errors() {
    let literal = typed("42", xsd("integer"));
    for facet in [
        "http://example.org/unknownFacet",
        "http://www.w3.org/2001/XMLSchema#enumeration",
        "http://www.w3.org/2001/XMLSchema#whiteSpace",
    ] {
        let restriction = FacetRestriction {
            facet: IRI::new(facet),
            value: Literal::new("1".to_string()),
        };
        let result = DatatypeValidator::evaluate_facet_restriction(&literal, &restriction);
        assert!(
            result.is_err(),
            "facet {facet} must be an error, got {result:?}"
        );
    }

    // The 11 OWL 2 facets keep evaluating normally.
    let min = FacetRestriction {
        facet: IRI::new(MIN_INCLUSIVE),
        value: typed("10", xsd("integer")),
    };
    assert!(
        DatatypeValidator::evaluate_facet_restriction(&literal, &min)
            .expect("known facet must not error"),
        "42 ≥ minInclusive 10"
    );
    let min_ex = FacetRestriction {
        facet: IRI::new(MIN_EXCLUSIVE),
        value: typed("42", xsd("integer")),
    };
    assert!(
        !DatatypeValidator::evaluate_facet_restriction(&literal, &min_ex)
            .expect("known facet must not error"),
        "42 is not > minExclusive 42"
    );
}

/// `rdf:XMLLiteral` requires well-formed XML; malformed markup is *not* a
/// member (never an error).
#[test]
fn xml_literal_rejects_malformed_markup() {
    let validator = DatatypeValidator::new();
    let xml_range = DataRange::Datatype(iri(RDF, "XMLLiteral"));

    let malformed = typed("<a><b></a>", iri(RDF, "XMLLiteral"));
    assert!(
        !validator
            .validate_literal(&malformed)
            .expect("well-known datatype must not error"),
        "\"<a><b></a>\" is not well-formed XML"
    );
    assert!(
        !member(&malformed, &xml_range).expect("membership must not error"),
        "malformed XML is not an rdf:XMLLiteral value"
    );

    for well_formed in ["<a/>", "<p>hello</p>", "hello", "<a><!-- c --><b/></a>"] {
        let literal = typed(well_formed, iri(RDF, "XMLLiteral"));
        assert!(
            validator
                .validate_literal(&literal)
                .expect("well-known datatype must not error"),
            "{well_formed:?} is a well-formed XML fragment"
        );
        assert!(
            member(&literal, &xml_range).expect("membership must not error"),
            "{well_formed:?} is an rdf:XMLLiteral value"
        );
    }
}

/// `rdf:HTML` has **no** lexical constraint in OWL 2 (HTML5 well-formedness
/// is not part of the datatype): any string is a value. This is intentional
/// documentation of the behaviour, not a missing check.
#[test]
fn rdf_html_has_no_lexical_constraint() {
    let validator = DatatypeValidator::new();
    let unclosed = typed("<p>not closed", iri(RDF, "HTML"));
    assert!(
        validator
            .validate_literal(&unclosed)
            .expect("well-known datatype must not error"),
        "rdf:HTML accepts arbitrary strings by design"
    );
    assert!(
        member(&unclosed, &DataRange::Datatype(iri(RDF, "HTML")))
            .expect("membership must not error"),
        "arbitrary strings are rdf:HTML values"
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// 5. Datatype disjointness
// ═══════════════════════════════════════════════════════════════════════════

/// Exact value-space disjointness with both polarities.
#[test]
fn datatype_disjointness_covers_subranges_primitives_and_kinds() {
    let disjoint = |a: &str, b: &str| DatatypeValidator::datatypes_are_disjoint(&xsd(a), &xsd(b));

    // Numeric subranges: the integer intervals do not overlap.
    assert!(
        disjoint("positiveInteger", "negativeInteger"),
        "positiveInteger ⊓ negativeInteger = ⊥"
    );
    assert!(
        disjoint("nonNegativeInteger", "negativeInteger"),
        "nonNegativeInteger ⊓ negativeInteger = ⊥"
    );
    assert!(
        disjoint("nonPositiveInteger", "positiveInteger"),
        "nonPositiveInteger ⊓ positiveInteger = ⊥"
    );

    // Numeric primitives: exact versus IEEE (HermiT agrees).
    assert!(disjoint("decimal", "double"), "decimal ⊓ double = ⊥");
    assert!(disjoint("decimal", "float"), "decimal ⊓ float = ⊥");
    assert!(disjoint("integer", "double"), "integer ⊓ double = ⊥");
    assert!(disjoint("float", "double"), "float ⊓ double = ⊥");

    // Temporal kinds.
    assert!(disjoint("date", "dateTime"), "date ⊓ dateTime = ⊥");
    assert!(disjoint("time", "date"), "time ⊓ date = ⊥");
    assert!(disjoint("gYear", "date"), "gYear ⊓ date = ⊥");
    assert!(disjoint("duration", "dateTime"), "duration ⊓ dateTime = ⊥");

    // String versus everything else.
    assert!(disjoint("int", "string"), "int ⊓ string = ⊥");
    assert!(disjoint("boolean", "integer"), "boolean ⊓ integer = ⊥");

    // ── Negative twins: these must NOT be reported as disjoint ──
    assert!(!disjoint("int", "integer"), "int ⊑ integer → they overlap");
    assert!(!disjoint("int", "decimal"), "int ⊑ decimal → they overlap");
    assert!(
        !disjoint("decimal", "positiveInteger"),
        "decimal contains the positive integers"
    );
    assert!(
        !disjoint("dateTime", "dateTimeStamp"),
        "dateTimeStamp ⊑ dateTime → they overlap"
    );
    assert!(
        !disjoint("duration", "dayTimeDuration"),
        "dayTimeDuration ⊑ duration → they overlap"
    );
    assert!(
        !disjoint("string", "token"),
        "token ⊑ string → they overlap"
    );
    assert!(
        !disjoint("string", "string"),
        "a datatype is never disjoint from itself"
    );

    // owl:real contains every numeric value space, and only the numeric ones.
    let real = iri(OWL, "real");
    for other in ["decimal", "double", "float", "integer"] {
        assert!(
            !DatatypeValidator::datatypes_are_disjoint(&real, &xsd(other)),
            "owl:real ⊓ xsd:{other} ≠ ⊥"
        );
    }
    assert!(
        DatatypeValidator::datatypes_are_disjoint(&real, &xsd("string")),
        "owl:real ⊓ xsd:string = ⊥"
    );
}

/// End-to-end both polarities: an intersection of disjoint datatypes makes
/// the ontology inconsistent; an overlapping intersection stays consistent.
#[test]
fn disjoint_intersection_is_unsatisfiable_and_overlapping_is_not() {
    // Positive: positiveInteger ⊓ negativeInteger = ⊥ → the class has no
    // instance, so asserting one is inconsistent.
    let fs_disjoint = r#"
Prefix(:=<http://example.org/x#>)
Prefix(xsd:=<http://www.w3.org/2001/XMLSchema#>)
Ontology(<http://example.org/x>
  Declaration(Class(:C))
  Declaration(DataProperty(:p))
  EquivalentClasses(:C DataSomeValuesFrom(:p DataIntersectionOf(xsd:positiveInteger xsd:negativeInteger)))
  ClassAssertion(:C :a)
)
"#;
    let ontology = parse_functional(fs_disjoint).expect("functional syntax must parse");
    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner must build");
    reasoner
        .load_ontology(ontology)
        .expect("ontology must load");
    assert!(
        !reasoner
            .is_consistent()
            .expect("consistency check must run"),
        "positiveInteger ⊓ negativeInteger is empty → the ontology is inconsistent"
    );

    // Negative twin: int ⊓ integer overlaps, so a value in both keeps the
    // ontology consistent.
    let fs_overlap = r#"
Prefix(:=<http://example.org/x#>)
Prefix(xsd:=<http://www.w3.org/2001/XMLSchema#>)
Ontology(<http://example.org/x>
  Declaration(Class(:C))
  Declaration(DataProperty(:p))
  Declaration(NamedIndividual(:a))
  EquivalentClasses(:C DataSomeValuesFrom(:p DataIntersectionOf(xsd:int xsd:integer)))
  ClassAssertion(:C :a)
  DataPropertyAssertion(:p :a "5"^^xsd:int)
)
"#;
    let ontology = parse_functional(fs_overlap).expect("functional syntax must parse");
    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner must build");
    reasoner
        .load_ontology(ontology)
        .expect("ontology must load");
    assert!(
        reasoner
            .is_consistent()
            .expect("consistency check must run"),
        "int ⊓ integer contains 5 → the ontology stays consistent"
    );
}

/// A literal in a disjoint intersection is not a member of that range
/// (the value-space check the tableau relies on).
#[test]
fn literal_in_disjoint_intersection_is_not_a_member() {
    let intersection = DataRange::DataIntersectionOf(vec![
        datatype_range("positiveInteger"),
        datatype_range("negativeInteger"),
    ]);
    let seven = typed("7", xsd("positiveInteger"));
    assert!(
        !member(&seven, &intersection).expect("membership must not error"),
        "7 ∉ positiveInteger ⊓ negativeInteger"
    );

    let overlap =
        DataRange::DataIntersectionOf(vec![datatype_range("int"), datatype_range("integer")]);
    let five = typed("5", xsd("int"));
    assert!(
        member(&five, &overlap).expect("membership must not error"),
        "5 ∈ int ⊓ integer"
    );
}

/// A `DataOneOf` witness cycles through the enumerated members with the seed,
/// and a one-value enumeration (even across datatypes: `0.5^^decimal` **is**
/// `1/2^^owl:rational`) cannot provide a second distinct value.
#[test]
fn data_one_of_witness_cycling_and_exhaustion() {
    let validator = DatatypeValidator::new();
    let two = DataRange::DataOneOf(vec![
        typed("0.5", xsd("decimal")),
        typed("0.6", xsd("decimal")),
    ]);
    let (RangeValue::Value(first), RangeValue::Value(second)) = (
        validator.generate_literal_for_range(&two, 0),
        validator.generate_literal_for_range(&two, 1),
    ) else {
        panic!("both members must be mintable");
    };
    assert_ne!(
        first.value, second.value,
        "seed 1 must cycle to the second member"
    );

    // One mathematical value spelled twice across datatypes: no second
    // distinct value exists → the range is exhausted for ≥2.
    let one_value = DataRange::DataOneOf(vec![
        typed("0.5", xsd("decimal")),
        typed("1/2", iri(OWL, "rational")),
    ]);
    let used: HashSet<Literal> = [first].into_iter().collect();
    assert!(
        matches!(
            validator.generate_distinct_literal_for_range(&one_value, 1, &used),
            RangeValue::Empty
        ),
        "0.5^^xsd:decimal and 1/2^^owl:rational are one value: a second distinct value must be unobtainable"
    );
    // …while a genuinely distinct second member IS obtainable.
    let two_used: HashSet<Literal> = [typed("0.5", xsd("decimal"))].into_iter().collect();
    assert!(
        matches!(
            validator.generate_distinct_literal_for_range(&two, 1, &two_used),
            RangeValue::Value(v) if v.value == "0.6"
        ),
        "the second member of the 0.5/0.6 enumeration must be mintable"
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// 6. Range emptiness (F-25), ±0, and complement witnesses (W3C ownership set)
// ═══════════════════════════════════════════════════════════════════════════

/// The `xsd:float` value space is discrete: `(0.0, 1.401298464324817e-45)`
/// holds **no** value (the upper bound *is* the least positive subnormal), so
/// the range must be reported empty — and the `∃`-rule over it must clash.
#[test]
fn float_range_holding_no_representable_value_is_empty() {
    let restrictions = |max: &str| -> DataRange {
        DataRange::DatatypeRestriction {
            datatype: xsd("float"),
            restrictions: vec![
                FacetRestriction {
                    facet: IRI::new(MIN_EXCLUSIVE),
                    value: typed("0.0", xsd("float")),
                },
                FacetRestriction {
                    facet: IRI::new(MAX_EXCLUSIVE),
                    value: typed(max, xsd("float")),
                },
            ],
        }
    };
    let empty = restrictions("1.401298464324817e-45");
    assert!(
        DatatypeValidator::new().data_range_is_empty(&empty),
        "(0.0, least-positive-subnormal) contains no xsd:float"
    );

    // Non-empty twin: twice that bound contains exactly the least subnormal.
    let non_empty = restrictions("2.802596928649634e-45");
    assert!(
        !DatatypeValidator::new().data_range_is_empty(&non_empty),
        "the least positive subnormal lies in (0.0, 2.802…e-45)"
    );
    let witness = DatatypeValidator::new().generate_literal_for_range(&non_empty, 0);
    assert!(
        matches!(witness, RangeValue::Value(ref lit) if lit.value.parse::<f32>().is_ok_and(|v| v > 0.0)),
        "a concrete float witness must be minted, got {witness:?}"
    );
}

/// End-to-end: the W3C `Datatype-Float-Discrete-001` fixture (an `∃` over an
/// empty float range) must be inconsistent.
#[test]
fn float_range_without_representable_value_is_inconsistent() {
    let fs = r#"
Prefix(xsd:=<http://www.w3.org/2001/XMLSchema#>)
Prefix(ex:=<http://example.org/ontology/>)
Ontology(<http://example.org/ontology>
  Declaration(DataProperty(ex:dp))
  ClassAssertion(DataSomeValuesFrom(ex:dp DatatypeRestriction(xsd:float
    xsd:minExclusive "0.0"^^xsd:float
    xsd:maxExclusive "1.401298464324817e-45"^^xsd:float)) ex:a)
)
"#;
    let ontology = parse_functional(fs).expect("functional syntax must parse");
    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner must build");
    reasoner
        .load_ontology(ontology)
        .expect("ontology must load");
    assert!(
        !reasoner
            .is_consistent()
            .expect("consistency check must run"),
        "an ∃ over an empty xsd:float range makes the ontology inconsistent"
    );
}

/// `Minus Infinity is not in owl:real`: `INF`/`-INF`/`NaN` are not real
/// numbers, while signed zero is (and `-0` equals `0` across exact types).
#[test]
fn infinities_are_not_owl_reals_but_signed_zero_is() {
    let real = DataRange::Datatype(iri(OWL, "real"));
    let validator = DatatypeValidator::new();
    for bad in ["INF", "-INF", "NaN"] {
        assert!(
            !member(&typed(bad, xsd("float")), &real).expect("membership must not error"),
            "{bad}^^xsd:float ∉ owl:real"
        );
        assert!(
            !validator
                .validate_literal(&typed(bad, iri(OWL, "real")))
                .expect("known datatype must not error"),
            "{bad} is not an owl:real lexical form"
        );
    }
    assert!(
        member(&typed("-0", xsd("integer")), &real).expect("membership must not error"),
        "-0^^xsd:integer ∈ owl:real"
    );
    assert!(
        equal(
            &typed("-0", xsd("integer")),
            &typed("0", xsd("unsignedInt"))
        ),
        "-0^^xsd:integer and 0^^xsd:unsignedInt are one value"
    );
}

/// `Plus and Minus Zero are Distinct`: for `xsd:float`/`xsd:double`, `+0.0`
/// and `-0.0` are different values (HermiT agrees), while the exact numeric
/// families still fold signed zero.
#[test]
fn plus_and_minus_zero_are_distinct_for_ieee_datatypes() {
    let pos_f = typed("+0.0", xsd("float"));
    let neg_f = typed("-0.0", xsd("float"));
    assert!(
        !equal(&pos_f, &neg_f),
        "+0.0 and -0.0 are distinct xsd:float values"
    );
    assert!(equal(&pos_f, &pos_f), "+0.0 equals itself");

    let pos_d = typed("0.0", xsd("double"));
    let neg_d = typed("-0.0", xsd("double"));
    assert!(
        !equal(&pos_d, &neg_d),
        "+0.0 and -0.0 are distinct xsd:double values"
    );

    // Polarity: the exact families keep one zero.
    assert!(
        equal(&typed("-0", xsd("integer")), &typed("0", xsd("integer"))),
        "signed zero folds for xsd:integer"
    );
    assert!(
        equal(
            &typed("-0.0", xsd("decimal")),
            &typed("0.0", xsd("decimal"))
        ),
        "signed zero folds for xsd:decimal"
    );
}

/// End-to-end: two value-distinct float zeros violate `FunctionalDataProperty`.
#[test]
fn plus_and_minus_zero_clash_a_functional_data_property() {
    let fs = r#"
Prefix(:=<http://example.org/z#>)
Prefix(xsd:=<http://www.w3.org/2001/XMLSchema#>)
Ontology(<http://example.org/z>
  Declaration(NamedIndividual(:Meg))
  Declaration(DataProperty(:numberOfChildren))
  DataPropertyAssertion(:numberOfChildren :Meg "+0.0"^^xsd:float)
  DataPropertyAssertion(:numberOfChildren :Meg "-0.0"^^xsd:float)
  FunctionalDataProperty(:numberOfChildren)
)
"#;
    let ontology = parse_functional(fs).expect("functional syntax must parse");
    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner must build");
    reasoner
        .load_ontology(ontology)
        .expect("ontology must load");
    assert!(
        !reasoner
            .is_consistent()
            .expect("consistency check must run"),
        "+0.0 and -0.0 are distinct → functionality is violated"
    );
}

/// `Inconsistent Byte Filler`: `6542145` is not an `xsd:byte` — the datatype
/// layer rejects it from the byte value space (the tableau must apply the
/// `∀`-constraint to the minted successor; see the handoff note).
#[test]
fn out_of_range_integer_is_not_a_byte_filler() {
    let byte = datatype_range("byte");
    assert!(
        !member(&typed("6542145", xsd("integer")), &byte).expect("membership must not error"),
        "6542145^^xsd:integer ∉ xsd:byte"
    );
    assert!(
        member(&typed("5", xsd("integer")), &byte).expect("membership must not error"),
        "5^^xsd:integer ∈ xsd:byte"
    );
    assert!(
        member(&typed("-128", xsd("integer")), &byte).expect("membership must not error"),
        "-128^^xsd:integer ∈ xsd:byte"
    );
}

/// A `DataComplementOf` witness must be a *concrete* value outside the inner
/// range (the tableau can only clash `∀`-constraints against concrete
/// successors), and successive seeds must stay distinct.
#[test]
fn complement_witness_is_concrete_and_outside_the_inner_range() {
    let validator = DatatypeValidator::new();
    let inner = DataRange::DataOneOf(vec![typed("3", xsd("integer"))]);
    let complement = DataRange::DataComplementOf(Box::new(inner.clone()));

    let RangeValue::Value(first) = validator.generate_literal_for_range(&complement, 0) else {
        panic!("a concrete complement witness must be minted for DataOneOf");
    };
    assert!(
        !validator
            .literal_satisfies_data_range(&first, &inner)
            .expect("membership must not error"),
        "the witness must be outside the inner range, got {first:?}"
    );
    assert!(
        member(&first, &complement).expect("membership must not error"),
        "the witness must be in the complement"
    );
    let RangeValue::Value(second) = validator.generate_literal_for_range(&complement, 1) else {
        panic!("seed 1 must mint another concrete witness");
    };
    assert_ne!(
        first.value, second.value,
        "successive complement witnesses must be distinct"
    );

    // Numeric inner range: the string candidate is outside it.
    let numeric_inner = DataRange::Datatype(xsd("integer"));
    let numeric_complement = DataRange::DataComplementOf(Box::new(numeric_inner));
    let RangeValue::Value(str_witness) =
        validator.generate_literal_for_range(&numeric_complement, 0)
    else {
        panic!("a string witness must be minted for the complement of xsd:integer");
    };
    assert_eq!(
        str_witness.datatype.as_ref().map(|d| d.as_str()),
        Some("http://www.w3.org/2001/XMLSchema#string"),
        "the complement of a numeric range mints a string"
    );
}

/// `WebOnt-miscellaneous-202`: two `rdf:XMLLiteral`s that differ only in
/// attribute order and whitespace placement denote **one** value — canonical
/// XML (sorted attributes, whitespace runs collapsed) decides, not the
/// lexical form.
#[test]
fn xml_literals_differing_only_in_attribute_order_and_whitespace_are_equal() {
    let a = typed(
        "<br />\n<img src=\"vn.png\" alt=\"Venn diagram\" longdesc=\"vn.html\" title=\"Venn\"></img>",
        iri(RDF, "XMLLiteral"),
    );
    let b = typed(
        "<br \n></br>\n<img \nsrc=\"vn.png\" title=\n\"Venn\" alt\n=\"Venn diagram\" longdesc=\n\"vn.html\" />",
        iri(RDF, "XMLLiteral"),
    );
    assert!(
        equal(&a, &b),
        "attribute order and whitespace placement must not distinguish XMLLiterals"
    );
    // …and the canonical form still separates real content differences.
    let different_text = typed("<img src=\"other.png\" />", iri(RDF, "XMLLiteral"));
    assert!(
        !equal(&a, &different_text),
        "different attribute values are different XMLLiteral values"
    );
    let text_a = typed("<p>hello</p>", iri(RDF, "XMLLiteral"));
    let text_b = typed("<p>goodbye</p>", iri(RDF, "XMLLiteral"));
    assert!(
        !equal(&text_a, &text_b),
        "differing text content keeps XMLLiterals distinct"
    );
    let spaced = typed("<p>x y</p>", iri(RDF, "XMLLiteral"));
    let joined = typed("<p>xy</p>", iri(RDF, "XMLLiteral"));
    assert!(
        !equal(&spaced, &joined),
        "whitespace collapse must not swallow meaningful spaces"
    );
}

/// `WebOnt-miscellaneous-203`: the same pair *with* leading/trailing
/// whitespace text nodes on one side must stay **distinct** (whitespace runs
/// are collapsed but never trimmed — that is exactly the granularity at which
/// the 202 and 203 pairs separate).
#[test]
fn xml_literals_with_leading_trailing_whitespace_text_stay_distinct() {
    let a = typed(
        "\n<br />\n<img src=\"vn.png\" alt=\"Venn diagram\" longdesc=\"vn.html\" title=\"Venn\"></img>\n\n",
        iri(RDF, "XMLLiteral"),
    );
    let b = typed(
        "<br \n></br>\n<img \nsrc=\"vn.png\" title=\n\"Venn\" alt\n=\"Venn diagram\" longdesc=\n\"vn.html\" />\n",
        iri(RDF, "XMLLiteral"),
    );
    assert!(
        !equal(&a, &b),
        "the 203 pair differs in its whitespace text nodes and must stay distinct"
    );
}

/// Unparsable fragments fall back to lexical comparison (never a guess).
#[test]
fn unparsable_xml_literals_compare_lexically() {
    let malformed_1 = typed("<a><b></a", iri(RDF, "XMLLiteral"));
    let malformed_2 = typed("<a><b></a", iri(RDF, "XMLLiteral"));
    let malformed_3 = typed("<a><b></c", iri(RDF, "XMLLiteral"));
    assert!(
        equal(&malformed_1, &malformed_2),
        "identical lexicals match"
    );
    assert!(
        !equal(&malformed_1, &malformed_3),
        "different unparsable lexicals stay distinct"
    );
}

/// End-to-end W3C pair: 202 (attribute order/whitespace only) is
/// **consistent**, 203 (whitespace text nodes differ) stays **inconsistent**.
#[test]
fn w3c_miscellaneous_202_consistent_and_203_inconsistent() {
    let fixture_202 = r##"<rdf:RDF
    xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
    xmlns:rdfs="http://www.w3.org/2000/01/rdf-schema#"
    xmlns:owl="http://www.w3.org/2002/07/owl#"
    xmlns="http://www.w3.org/1999/xhtml"
    xmlns:first="http://www.w3.org/2002/03owlt/miscellaneous/consistent202#"
    xml:base="http://www.w3.org/2002/03owlt/miscellaneous/consistent202" >

  <owl:Ontology/>

  <owl:DatatypeProperty rdf:ID="fp" />
  <owl:FunctionalProperty
           rdf:about="#fp" />
  <owl:Thing>
     <first:fp rdf:parseType="Literal"><br />
<img src="vn.png" alt="Venn diagram" longdesc="vn.html" title="Venn"></img></first:fp>
     <first:fp rdf:parseType="Literal"><br 
></br>
<img 
src="vn.png" title=
"Venn" alt
="Venn diagram" longdesc=
"vn.html" /></first:fp>
   </owl:Thing>
</rdf:RDF>"##;
    let fixture_203 = r##"<rdf:RDF
    xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
    xmlns:owl="http://www.w3.org/2002/07/owl#"
    xmlns="http://www.w3.org/1999/xhtml"
    xmlns:first="http://www.w3.org/2002/03owlt/miscellaneous/inconsistent203#"
    xml:base="http://www.w3.org/2002/03owlt/miscellaneous/inconsistent203" >

  <owl:Ontology/>

  <owl:DatatypeProperty
           rdf:ID="fp" />
  <owl:FunctionalProperty
           rdf:about="#fp" />
  <owl:Thing>
     <first:fp rdf:parseType="Literal">
<br />
<img src="vn.png" alt="Venn diagram" longdesc="vn.html" title="Venn"></img>

</first:fp>
     <first:fp rdf:parseType="Literal"><br 
></br>
<img 
src="vn.png" title=
"Venn" alt
="Venn diagram" longdesc=
"vn.html" />
</first:fp>
   </owl:Thing>
</rdf:RDF>"##;

    let ontology_202 = oxidowl::parsers::parse_rdf_xml(fixture_202).expect("202 must parse");
    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner must build");
    reasoner
        .load_ontology(ontology_202)
        .expect("ontology must load");
    assert!(
        reasoner
            .is_consistent()
            .expect("consistency check must run"),
        "W3C WebOnt-miscellaneous-202 (attribute order/whitespace only) is consistent"
    );

    let ontology_203 = oxidowl::parsers::parse_rdf_xml(fixture_203).expect("203 must parse");
    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner must build");
    reasoner
        .load_ontology(ontology_203)
        .expect("ontology must load");
    assert!(
        !reasoner
            .is_consistent()
            .expect("consistency check must run"),
        "W3C WebOnt-miscellaneous-203 (whitespace text differs) stays inconsistent"
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// GitHub issue #40 — datatype soundness (xsd:anyURI lexical space,
// rdf:langString vs xsd:string ranges)
// ═══════════════════════════════════════════════════════════════════════════

/// Issue #40 fixture A: a space-containing `xsd:anyURI` value must not clash
/// with its `DataPropertyRange` — the lexical space of `xsd:anyURI` is *any*
/// string (XSD's `collapse` whiteSpace normalises whitespace, never rejects
/// it). Ground truth: Konclude `CONSISTENT`.
#[test]
fn gh40_a_anyuri_with_spaces_is_consistent() {
    let fs = include_str!("fixtures/gh40/gh40-a-anyuri-space.ofn");
    let ontology = parse_functional(fs).expect("fixture A must parse");
    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner must build");
    reasoner
        .load_ontology(ontology)
        .expect("ontology must load");
    assert!(
        reasoner
            .is_consistent()
            .expect("consistency check must run"),
        "issue #40 fixture A (space-containing anyURI) is consistent"
    );
}

/// Issue #40 fixture B: a language-tagged literal is an `rdf:langString`
/// value, never an `xsd:string` one — the range check must clash. Ground
/// truth: HermiT and Konclude both `INCONSISTENT`.
#[test]
fn gh40_b_langstring_literal_violates_string_range() {
    let fs = include_str!("fixtures/gh40/gh40-b-langstring-not-string.ofn");
    let ontology = parse_functional(fs).expect("fixture B must parse");
    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner must build");
    reasoner
        .load_ontology(ontology)
        .expect("ontology must load");
    assert!(
        !reasoner
            .is_consistent()
            .expect("consistency check must run"),
        "issue #40 fixture B (lang-tagged value in an xsd:string range) is inconsistent"
    );
}

/// The same langString-vs-string distinction through `DataAllValuesFrom` and
/// the `xsd:normalizedString`/`xsd:token` ranges.
#[test]
fn gh40_langstring_variants_of_the_string_range_check() {
    for (local, range_dt) in [
        ("all", "string"),
        ("normalized", "normalizedString"),
        ("token", "token"),
    ] {
        let fs = format!(
            r#"
Prefix(:=<http://example.org/gh40v/>)
Prefix(xsd:=<http://www.w3.org/2001/XMLSchema#>)
Ontology(<http://example.org/gh40v/{local}>
  Declaration(DataProperty(:title))
  Declaration(Class(:A))
  Declaration(NamedIndividual(:x))
  SubClassOf(:A DataAllValuesFrom(:title xsd:{range_dt}))
  ClassAssertion(:A :x)
  DataPropertyAssertion(:title :x "Definice cauchyovské posloupnosti"@cs)
)
"#
        );
        let ontology = parse_functional(&fs).expect("variant must parse");
        let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner must build");
        reasoner
            .load_ontology(ontology)
            .expect("ontology must load");
        assert!(
            !reasoner
                .is_consistent()
                .expect("consistency check must run"),
            "a lang-tagged value must violate ∀title.{range_dt}"
        );
    }
}

/// `DataHasValue` with a language tag matches only the same-tagged value:
/// the tagged ABox value realises the defined class, the `xsd:string`
/// near-miss does not (Turtle, because the functional parser still rejects
/// `"v"@tag` inside `DataHasValue` — B3 gap).
#[test]
fn gh40_data_has_value_matches_only_language_tagged_values() {
    let template = |value: &str| -> String {
        format!(
            r#"
@prefix : <http://example.org/gh40h/> .
@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
@prefix owl: <http://www.w3.org/2002/07/owl#> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .

:A rdf:type owl:Class ;
   owl:equivalentClass [ rdf:type owl:Restriction ;
                          owl:onProperty :title ;
                          owl:hasValue "Definice cauchyovské posloupnosti"@cs ] .
:x :title {value} .
"#
        )
    };
    let df = DF::new();
    let class = df.class_ce("http://example.org/gh40h/A");
    let x = df.named("http://example.org/gh40h/x");

    // Same language tag → the DataHasValue restriction matches.
    let matching =
        oxidowl::parsers::parse_turtle(&template("\"Definice cauchyovské posloupnosti\"@cs"))
            .expect("turtle must parse");
    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner must build");
    reasoner
        .load_ontology(matching)
        .expect("ontology must load");
    assert!(
        reasoner
            .is_instance_of(&x, &class)
            .expect("instance check must not error"),
        "the @cs ABox value matches the @cs DataHasValue"
    );

    // Same lexical form, plain xsd:string → no match (different value space).
    let near_miss = oxidowl::parsers::parse_turtle(&template(
        "\"Definice cauchyovské posloupnosti\"^^xsd:string",
    ))
    .expect("turtle must parse");
    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner must build");
    reasoner
        .load_ontology(near_miss)
        .expect("ontology must load");
    assert!(
        !reasoner
            .is_instance_of(&x, &class)
            .expect("instance check must not error"),
        "a plain xsd:string value must NOT match the @cs DataHasValue"
    );
}

/// `xsd:anyURI` accepts every string (spaces, empty) but stays a value space
/// distinct from `xsd:string`/`normalizedString`/`token` — and a language-
/// tagged literal is not an anyURI value either.
#[test]
fn gh40_anyuri_accepts_all_strings_but_stays_distinct() {
    let anyuri = datatype_range("anyURI");
    assert!(
        member(&typed("IMG/Organe de Corti.gif", xsd("anyURI")), &anyuri)
            .expect("membership must not error"),
        "a space-containing lexical form is an xsd:anyURI value"
    );
    assert!(
        member(&typed("", xsd("anyURI")), &anyuri).expect("membership must not error"),
        "the empty string is an (empty relative) xsd:anyURI value"
    );
    // Cross-datatype near-misses: the value spaces stay disjoint.
    assert!(
        !member(&typed("a b", xsd("string")), &anyuri).expect("membership must not error"),
        "an xsd:string literal is not an xsd:anyURI value"
    );
    assert!(
        !member(&tagged("a b", "en"), &anyuri).expect("membership must not error"),
        "a language-tagged literal is not an xsd:anyURI value"
    );
    assert!(
        !member(&typed("a b", xsd("anyURI")), &datatype_range("string"))
            .expect("membership must not error"),
        "an xsd:anyURI literal is not an xsd:string value"
    );
    assert!(
        !member(
            &typed("a b", xsd("anyURI")),
            &datatype_range("normalizedString")
        )
        .expect("membership must not error"),
        "an xsd:anyURI literal is not an xsd:normalizedString value"
    );
    assert!(
        !member(&typed("a b", xsd("anyURI")), &datatype_range("token"))
            .expect("membership must not error"),
        "an xsd:anyURI literal is not an xsd:token value"
    );
    // Structural disjointness stays put.
    for other in ["string", "normalizedString", "token"] {
        assert!(
            DatatypeValidator::datatypes_are_disjoint(&xsd("anyURI"), &xsd(other)),
            "xsd:anyURI ⊓ xsd:{other} = ⊥"
        );
        assert!(
            !DatatypeValidator::datatypes_are_disjoint(&xsd("anyURI"), &xsd("anyURI")),
            "a datatype is never disjoint from itself"
        );
    }
    // …and equality across the boundary stays false.
    assert!(
        !equal(&typed("a", xsd("anyURI")), &typed("a", xsd("string"))),
        "\"a\"^^anyURI ≠ \"a\"^^xsd:string"
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// Guardrails: no existing behaviour may weaken
// ═══════════════════════════════════════════════════════════════════════════

/// Untyped (`datatype: None`) literals keep their plain-literal semantics and
/// a typed literal never equals an untyped one (`(Some, None)` arm).
#[test]
fn untyped_and_typed_literals_keep_their_semantics() {
    let plain = Literal::new("x".to_string());
    let plain2 = Literal::new("x".to_string());
    assert!(equal(&plain, &plain2), "two plain literals match lexically");

    let typed_string = typed("x", xsd("string"));
    assert!(
        !equal(&plain, &typed_string),
        "(Some, None) stays unequal: an untagged literal is not a declared datatype's value"
    );
    assert!(!equal(&typed_string, &plain), "and symmetrically");
}

/// `xsd:boolean` still normalises `true`/`1` and `false`/`0`.
#[test]
fn boolean_value_space_is_normalised() {
    let one = typed("1", xsd("boolean"));
    let true_lit = typed("true", xsd("boolean"));
    let zero = typed("0", xsd("boolean"));
    let false_lit = typed("false", xsd("boolean"));
    assert!(equal(&one, &true_lit), "1 == true");
    assert!(equal(&zero, &false_lit), "0 == false");
    assert!(!equal(&one, &false_lit), "1 != false");
    assert!(
        !equal(&typed("maybe", xsd("boolean")), &true_lit),
        "an ill-formed boolean falls back to lexical comparison"
    );
}

/// A contradictory facet set still reports an empty range (now decided by
/// exact comparison).
#[test]
fn contradictory_facets_still_report_an_empty_range() {
    let range = DataRange::DatatypeRestriction {
        datatype: xsd("int"),
        restrictions: vec![
            FacetRestriction {
                facet: IRI::new(MIN_INCLUSIVE),
                value: typed("10", xsd("int")),
            },
            FacetRestriction {
                facet: IRI::new(MAX_INCLUSIVE),
                value: typed("5", xsd("int")),
            },
        ],
    };
    assert!(
        DatatypeValidator::new().data_range_is_empty(&range),
        "[minInclusive 10, maxInclusive 5] is empty"
    );
}
