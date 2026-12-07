//! # F25 — decimal range emptiness (the residual of `Datatype-Float-Discrete-001`)
//!
//! The float half of F25 is already gated (`Datatype-Float-Discrete-001`
//! PASS on both engines, `float_range_*` in `tests/datatype_b4_tests.rs`).
//! This suite locks in the **decimal** residual:
//!
//! 1. an interval that holds no value satisfying the *integral* facets
//!    (`fractionDigits 0`) is provably empty and must report
//!    [`RangeValue::Empty`] — the `∃` over it is inconsistent;
//! 2. an interval that **does** hold such a value keeps minting a concrete
//!    witness (emptiness is never confused with a clash);
//! 3. a dense interval with no digit facet keeps the sound `Witness`
//!    fallback (`Witness` is never widened to `Empty` generically);
//! 4. `totalDigits` tight against the interval decides emptiness in both
//!    directions — and never empties an interval that still holds an
//!    admissible value near its *upper* end (where a four-digit lower end
//!    coexists with three-digit values);
//! 5. non-numeric bases abstain (a string can hold zero digits, so
//!    `totalDigits 0` empties nothing).

use oxidowl::{
    Reasoner, ReasonerConfig,
    core::reasoner::datatype_validation::{DatatypeValidator, RangeValue},
    ontology::{DataRange, FacetRestriction, IRI, Literal},
    parsers::parse_functional,
};

const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
const MIN_INCLUSIVE: &str = "http://www.w3.org/2001/XMLSchema#minInclusive";
const MAX_INCLUSIVE: &str = "http://www.w3.org/2001/XMLSchema#maxInclusive";
const MIN_EXCLUSIVE: &str = "http://www.w3.org/2001/XMLSchema#minExclusive";
const MAX_EXCLUSIVE: &str = "http://www.w3.org/2001/XMLSchema#maxExclusive";
const FRACTION_DIGITS: &str = "http://www.w3.org/2001/XMLSchema#fractionDigits";
const TOTAL_DIGITS: &str = "http://www.w3.org/2001/XMLSchema#totalDigits";

fn xsd(local: &str) -> IRI {
    IRI::new(&format!("{XSD}{local}"))
}

fn typed(value: &str, datatype: IRI) -> Literal {
    Literal::with_datatype(value.to_string(), datatype)
}

/// `DatatypeRestriction(base, facets…)`.
fn restricted(base: &str, facets: Vec<(&str, &str, &str)>) -> DataRange {
    DataRange::DatatypeRestriction {
        datatype: xsd(base),
        restrictions: facets
            .into_iter()
            .map(|(facet, value, value_type)| FacetRestriction {
                facet: IRI::new(facet),
                value: typed(value, xsd(value_type)),
            })
            .collect(),
    }
}

fn member(literal: &Literal, range: &DataRange) -> oxidowl::Result<bool> {
    DatatypeValidator::new().literal_satisfies_data_range(literal, range)
}

// ═══════════════════════════════════════════════════════════════════════════
// 1. The F25 residual: `(0.1, 0.2)` exclusive + `fractionDigits 0`
// ═══════════════════════════════════════════════════════════════════════════

/// No decimal with 0 fraction digits lies strictly between `0.1` and `0.2`,
/// so the range is *provably* empty and must report `Empty` — before the
/// fix it fell through to `RangeValue::Witness` (the tableau then minted an
/// untyped witness and reported `consistent`).
#[test]
fn decimal_interval_holding_no_integral_value_is_empty() {
    let range = restricted(
        "decimal",
        vec![
            (MIN_EXCLUSIVE, "0.1", "decimal"),
            (MAX_EXCLUSIVE, "0.2", "decimal"),
            (FRACTION_DIGITS, "0", "integer"),
        ],
    );
    let validator = DatatypeValidator::new();
    assert!(
        matches!(
            validator.generate_literal_for_range(&range, 0),
            RangeValue::Empty
        ),
        "(0.1, 0.2) exclusive with fractionDigits 0 holds no value: must be Empty"
    );
    assert!(
        validator.data_range_is_empty(&range),
        "data_range_is_empty must agree with the generator"
    );
    // …and no admissible member exists either (soundness of the claim).
    assert!(
        !member(&typed("1", xsd("decimal")), &range).expect("membership must not error"),
        "no integral value lies in (0.1, 0.2)"
    );
}

/// End-to-end: an `∃` over that range must clash (red-before: the tableau
/// minted a witness and reported `consistent`).
#[test]
fn decimal_existential_over_empty_integral_range_is_inconsistent() {
    let fs = r#"
Prefix(xsd:=<http://www.w3.org/2001/XMLSchema#>)
Prefix(ex:=<http://example.org/ontology/>)
Ontology(<http://example.org/ontology>
  Declaration(DataProperty(ex:dp))
  ClassAssertion(DataSomeValuesFrom(ex:dp DatatypeRestriction(xsd:decimal
    xsd:minExclusive "0.1"^^xsd:decimal
    xsd:maxExclusive "0.2"^^xsd:decimal
    xsd:fractionDigits "0"^^xsd:integer)) ex:a)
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
        "an ∃ over an empty decimal range makes the ontology inconsistent"
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// 2. Controls: a non-empty grid range keeps minting values
// ═══════════════════════════════════════════════════════════════════════════

/// `[1, 5]` + `fractionDigits 0` holds four integral values: the range must
/// mint one (never `Empty`), and membership must accept the integral values
/// while rejecting the fractional ones.
#[test]
fn decimal_interval_holding_an_integral_value_mints_a_witness() {
    let range = restricted(
        "decimal",
        vec![
            (MIN_INCLUSIVE, "1", "decimal"),
            (MAX_INCLUSIVE, "5", "decimal"),
            (FRACTION_DIGITS, "0", "integer"),
        ],
    );
    let validator = DatatypeValidator::new();
    assert!(
        !validator.data_range_is_empty(&range),
        "[1, 5] with fractionDigits 0 is not empty"
    );
    assert!(
        matches!(
            validator.generate_literal_for_range(&range, 0),
            RangeValue::Value(lit) if lit.value == "1"
        ),
        "an integral witness must be minted from the grid"
    );
    assert!(
        member(&typed("3", xsd("decimal")), &range).expect("membership must not error"),
        "3^^xsd:decimal satisfies the range"
    );
    assert!(
        !member(&typed("3.5", xsd("decimal")), &range).expect("membership must not error"),
        "3.5^^xsd:decimal has one fraction digit and must be rejected"
    );
    // A fractional interval that *does* hold an integer is not empty either.
    let wide = restricted(
        "decimal",
        vec![
            (MIN_EXCLUSIVE, "0.1", "decimal"),
            (MAX_EXCLUSIVE, "5.5", "decimal"),
            (FRACTION_DIGITS, "0", "integer"),
        ],
    );
    assert!(
        !validator.data_range_is_empty(&wide),
        "(0.1, 5.5) with fractionDigits 0 holds 1..5"
    );
}

/// A dense interval with **no** digit facet cannot decide emptiness: the
/// sound fallback stays `Witness` (never `Empty`), and the ontology stays
/// consistent.  Emptiness must not be confused with a clash.
#[test]
fn dense_decimal_interval_without_digit_facets_stays_a_witness() {
    let range = restricted(
        "decimal",
        vec![
            (MIN_EXCLUSIVE, "0.1", "decimal"),
            (MAX_EXCLUSIVE, "0.2", "decimal"),
        ],
    );
    let validator = DatatypeValidator::new();
    assert!(
        !validator.data_range_is_empty(&range),
        "(0.1, 0.2) exclusive is dense: it holds values, so it is NOT empty"
    );
    assert!(
        !matches!(
            validator.generate_literal_for_range(&range, 0),
            RangeValue::Empty
        ),
        "an undecided dense range must never report Empty"
    );

    let fs = r#"
Prefix(xsd:=<http://www.w3.org/2001/XMLSchema#>)
Prefix(ex:=<http://example.org/ontology/>)
Ontology(<http://example.org/ontology>
  Declaration(DataProperty(ex:dp))
  ClassAssertion(DataSomeValuesFrom(ex:dp DatatypeRestriction(xsd:decimal
    xsd:minExclusive "0.1"^^xsd:decimal
    xsd:maxExclusive "0.2"^^xsd:decimal)) ex:a)
)
"#;
    let ontology = parse_functional(fs).expect("functional syntax must parse");
    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner must build");
    reasoner
        .load_ontology(ontology)
        .expect("ontology must load");
    assert!(
        reasoner
            .is_consistent()
            .expect("consistency check must run"),
        "a non-empty dense range must not clash"
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// 3. `totalDigits` tight against the interval
// ═══════════════════════════════════════════════════════════════════════════

/// Every value in `[100, 200]` needs at least three digits, so
/// `totalDigits 2` empties the range — while the twin `[10, 99]` still
/// mints a witness.
#[test]
fn total_digits_tight_against_the_interval_decides_both_ways() {
    let validator = DatatypeValidator::new();
    let tight = restricted(
        "decimal",
        vec![
            (MIN_INCLUSIVE, "100", "decimal"),
            (MAX_INCLUSIVE, "200", "decimal"),
            (TOTAL_DIGITS, "2", "integer"),
        ],
    );
    assert!(
        validator.data_range_is_empty(&tight),
        "[100, 200] with totalDigits 2 holds no value"
    );
    assert!(
        matches!(
            validator.generate_literal_for_range(&tight, 0),
            RangeValue::Empty
        ),
        "the generator must agree"
    );

    let fits = restricted(
        "decimal",
        vec![
            (MIN_INCLUSIVE, "10", "decimal"),
            (MAX_INCLUSIVE, "99", "decimal"),
            (TOTAL_DIGITS, "2", "integer"),
        ],
    );
    assert!(
        !validator.data_range_is_empty(&fits),
        "[10, 99] with totalDigits 2 holds values"
    );
    assert!(
        matches!(
            validator.generate_literal_for_range(&fits, 0),
            RangeValue::Value(ref lit) if lit.value.len() <= 2
        ),
        "the minted witness must respect totalDigits"
    );
}

/// `totalDigits 0` admits no exact numeric spelling at all — the range is
/// empty with or without bounds.
#[test]
fn total_digits_zero_empties_a_numeric_range() {
    let validator = DatatypeValidator::new();
    let unbounded = restricted("decimal", vec![(TOTAL_DIGITS, "0", "integer")]);
    assert!(
        validator.data_range_is_empty(&unbounded),
        "no numeric literal carries zero digits"
    );
    let bounded = restricted(
        "decimal",
        vec![
            (MIN_INCLUSIVE, "-5", "decimal"),
            (MAX_INCLUSIVE, "5", "decimal"),
            (TOTAL_DIGITS, "0", "integer"),
        ],
    );
    assert!(
        validator.data_range_is_empty(&bounded),
        "bounds cannot rescue totalDigits 0"
    );
}

/// A value near the *upper* end of the interval can fit the digit budget
/// when nothing near the lower end does: `[-1005, -998]` with
/// `totalDigits 3` holds `-999`/`-998` even though `-1005 … -1002` all need
/// four digits.  Reporting `Empty` there (the pre-fix behaviour) would be an
/// unsound clash, so the generator must mint from the far end.
#[test]
fn total_digits_mints_from_the_far_end_of_the_interval() {
    let range = restricted(
        "integer",
        vec![
            (MIN_INCLUSIVE, "-1005", "integer"),
            (MAX_INCLUSIVE, "-998", "integer"),
            (TOTAL_DIGITS, "3", "integer"),
        ],
    );
    let validator = DatatypeValidator::new();
    assert!(
        !validator.data_range_is_empty(&range),
        "[-1005, -998] with totalDigits 3 holds -999 and -998"
    );
    assert!(
        matches!(
            validator.generate_literal_for_range(&range, 0),
            RangeValue::Value(ref lit) if lit.value.parse::<i128>().is_ok_and(|v| (-1005..=-998).contains(&v))
        ),
        "a concrete witness inside the interval must be minted, not Empty"
    );
}

/// The bounded-base twin: `[300, 400]` over `xsd:unsignedByte` fits no
/// value at *either* end (the base stops at 255), so the range really is
/// empty — the far-end search must not turn a proven emptiness into a
/// witness.
#[test]
fn bounded_integer_base_still_reports_a_proven_empty_range() {
    let range = restricted(
        "unsignedByte",
        vec![
            (MIN_INCLUSIVE, "300", "integer"),
            (MAX_INCLUSIVE, "400", "integer"),
        ],
    );
    let validator = DatatypeValidator::new();
    assert!(
        validator.data_range_is_empty(&range),
        "no xsd:unsignedByte lies in [300, 400]"
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// 4. Non-numeric bases abstain
// ═══════════════════════════════════════════════════════════════════════════

/// `totalDigits` counts *digits*, and a string can hold none: `""` satisfies
/// `totalDigits 0` on `xsd:string`, so the range is not empty (the digit
/// emptiness claim is restricted to exact numeric bases).
#[test]
fn string_range_with_total_digits_zero_is_not_empty() {
    let range = restricted("string", vec![(TOTAL_DIGITS, "0", "integer")]);
    let validator = DatatypeValidator::new();
    assert!(
        !validator.data_range_is_empty(&range),
        "the empty string carries zero digits: the range holds it"
    );
    assert!(
        member(&typed("", xsd("string")), &range).expect("membership must not error"),
        "the empty string satisfies totalDigits 0"
    );
}
