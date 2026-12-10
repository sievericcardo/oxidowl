//! F26 — unknown/unsupported data ranges must not be treated as universally
//! satisfied by a *selected* engine.
//!
//! `hyper/heads.rs` answered `unwrap_or(true)` on
//! `DatatypeValidator::literal_satisfies_data_range` — an `Err` (unknown
//! datatype IRI or unknown constraining facet, an OWL 2 conformance §2.2.1
//! *error*) was silently read as "the value satisfies the range", so the
//! hypertableau answered `Satisfiable` itself. The traditional executor is
//! strict (`unwrap_or(false)` / syntactic marker / leave-in-place).
//!
//! Contract (updated when strict-mode wiring landed): **hyper declines**
//! (`HyperResult::Unknown` with an actionable reason → the factory falls back
//! to the traditional runner), the **traditional engine raises a hard
//! reasoning error** for an unsupported datatype/facet under the strict policy
//! (`ignore_unsupported_datatypes = false`, the core/CLI default), and the
//! OWLAPI factory path uses `ignore = true`, where the same input is an
//! arbitrary range and stays consistent. The soundness intent is unchanged:
//! an unknown range is never silently read as membership. A known-range
//! control proves the guard fires only on unsupported constructs.

use oxidowl::Reasoner;
use oxidowl::config::ReasonerConfig;
use oxidowl::core::reasoner::TableauFactory;
use oxidowl::core::tableau::hyper::{HyperResult, HyperTableauEngine};
use oxidowl::ontology::{Ontology, OntologyFormat};
use oxidowl::parsers::parse_str;

const HDR: &str = "Prefix(:=<http://ex.org/>) \
                   Prefix(ex:=<http://ex.org/>) \
                   Prefix(owl:=<http://www.w3.org/2002/07/owl#>) \
                   Prefix(xsd:=<http://www.w3.org/2001/XMLSchema#>) \
                   Prefix(rdfs:=<http://www.w3.org/2000/01/rdf-schema#>) \
                   Ontology(<http://ex.org/f26>\n";

fn ofn(body: &str) -> String {
    format!("{HDR}{body}\n)")
}

fn parse(body: &str) -> Ontology {
    parse_str(&ofn(body), OntologyFormat::Functional)
        .unwrap_or_else(|e| panic!("parse failed for {body:?}: {e}"))
}

/// Direct hypertableau verdict (no factory, no fallback) as a short tag.
fn hyper_verdict(onto: &Ontology) -> String {
    match HyperTableauEngine::check_consistency(onto) {
        Ok(HyperResult::Satisfiable(_)) => "satisfiable".into(),
        Ok(HyperResult::Unsatisfiable) => "unsatisfiable".into(),
        Ok(HyperResult::Unknown(r)) => format!("declined: {r}"),
        Err(e) => format!("err: {e}"),
    }
}

/// The decline reason, if hyper declined.
fn hyper_decline_reason(onto: &Ontology) -> Option<String> {
    match HyperTableauEngine::check_consistency(onto) {
        Ok(HyperResult::Unknown(r)) => Some(r),
        _ => None,
    }
}

/// Traditional engine verdict (the shipping default, strict semantics): an
/// unsupported datatype/facet is now a hard error, never a "consistent" answer.
fn traditional_verdict(onto: &Ontology) -> String {
    let mut r = Reasoner::new(ReasonerConfig::default()).expect("reasoner");
    r.load_ontology(onto.clone()).expect("load");
    match r.is_consistent() {
        Ok(true) => "consistent".into(),
        Ok(false) => "inconsistent".into(),
        Err(e) => format!("err: {e}"),
    }
}

/// OWLAPI/factory semantics: the same unknown range is arbitrary and must not
/// fail the task or change the verdict.
fn ignore_verdict(onto: &Ontology) -> String {
    let mut config = ReasonerConfig::default();
    config.reasoning.ignore_unsupported_datatypes = true;
    let mut r = Reasoner::new(config).expect("reasoner");
    r.load_ontology(onto.clone()).expect("load");
    match r.is_consistent() {
        Ok(true) => "consistent".into(),
        Ok(false) => "inconsistent".into(),
        Err(e) => format!("err: {e}"),
    }
}

/// Factory verdict (hyper selected → decline falls back to traditional).
fn factory_verdict(onto: &Ontology) -> String {
    let mut runner = match TableauFactory::new(ReasonerConfig::default())
        .expect("factory")
        .create_for_consistency(onto)
    {
        Ok(r) => r,
        Err(e) => return format!("declined: {e}"),
    };
    match runner.run() {
        Ok(state) => format!("ran: {state:?}"),
        Err(e) => format!("err: {e}"),
    }
}

/// Unknown datatype IRI in a declared `DataPropertyRange`: hyper must decline
/// (pre-fix: `unwrap_or(true)` → `satisfiable`), strict traditional now errors
/// (pre-change it abstained and answered `consistent`), and ignore mode stays
/// `consistent` with the arbitrary range.
#[test]
fn f26_unknown_datatype_range_hyper_declines_and_factory_falls_back() {
    let body = "\
Declaration(Class(:A)) \
Declaration(DataProperty(:P)) \
Declaration(NamedIndividual(:a)) \
DataPropertyRange(:P ex:UnknownDatatype) \
ClassAssertion(:A :a) \
DataPropertyAssertion(:P :a \"5\"^^xsd:int)";
    let onto = parse(body);

    let reason = hyper_decline_reason(&onto).unwrap_or_else(|| {
        panic!(
            "hyper must decline an unknown data range, got: {}",
            hyper_verdict(&onto)
        )
    });
    assert!(
        reason.to_lowercase().contains("unknown data range"),
        "the decline reason must name the unknown data range, got: {reason}"
    );

    let strict = traditional_verdict(&onto);
    assert!(
        strict.starts_with("err: ") && strict.contains("UnknownDatatype"),
        "strict traditional must raise a hard error naming the IRI: {strict}"
    );
    let factory = factory_verdict(&onto);
    assert!(
        factory.starts_with("err: "),
        "the factory's traditional fallback must surface the strict error: {factory}"
    );
    assert_eq!(ignore_verdict(&onto), "consistent");
}

/// Unknown datatype IRI behind a universal (`∀`) — the same decline applies to
/// the head-level range check, not only to the fact-level one.
#[test]
fn f26_unknown_range_behind_universal_hyper_declines() {
    let body = "\
Declaration(Class(:A)) \
Declaration(DataProperty(:P)) \
Declaration(NamedIndividual(:a)) \
DataPropertyRange(:P ex:UnknownDatatype) \
SubClassOf(:A DataAllValuesFrom(:P ex:UnknownDatatype)) \
ClassAssertion(:A :a) \
DataPropertyAssertion(:P :a \"5\"^^xsd:int)";
    let onto = parse(body);

    assert!(
        hyper_decline_reason(&onto).is_some(),
        "hyper must decline, got: {}",
        hyper_verdict(&onto)
    );
    assert!(
        traditional_verdict(&onto).starts_with("err: "),
        "strict traditional must error on an unknown range behind a universal"
    );
    assert_eq!(ignore_verdict(&onto), "consistent");
}

/// Unknown constraining facet in a `DatatypeRestriction` range — the other
/// `Err` source of the shared validator.
#[test]
fn f26_unknown_facet_range_hyper_declines() {
    let body = "\
Declaration(Class(:A)) \
Declaration(DataProperty(:P)) \
Declaration(NamedIndividual(:a)) \
DataPropertyRange(:P DatatypeRestriction(xsd:int ex:unknownFacet \"5\")) \
ClassAssertion(:A :a) \
DataPropertyAssertion(:P :a \"5\"^^xsd:int)";
    let onto = parse(body);

    assert!(
        hyper_decline_reason(&onto).is_some(),
        "hyper must decline an unknown facet, got: {}",
        hyper_verdict(&onto)
    );
    assert!(
        traditional_verdict(&onto).starts_with("err: "),
        "strict traditional must error on an unknown facet"
    );
    assert_eq!(ignore_verdict(&onto), "consistent");
}

/// Control: a *known* range must not decline — the guard fires on `Err` only,
/// so ordinary ontologies keep the hypertableau's direct answer.
#[test]
fn f26_known_range_control_does_not_decline() {
    let body = "\
Declaration(Class(:A)) \
Declaration(DataProperty(:P)) \
Declaration(NamedIndividual(:a)) \
DataPropertyRange(:P xsd:int) \
ClassAssertion(:A :a) \
DataPropertyAssertion(:P :a \"5\"^^xsd:int)";
    let onto = parse(body);

    assert_eq!(
        hyper_verdict(&onto),
        "satisfiable",
        "a known range must keep the direct hyper answer"
    );
    assert_eq!(traditional_verdict(&onto), "consistent");
    assert_eq!(factory_verdict(&onto), "ran: Satisfiable");
}

/// Control: a value that *definitely violates* a known range still clashes in
/// both engines — the decline must never swallow a real violation.
///
/// The literal is explicitly tagged: the clause layer strips datatype tags
/// (`literal_to_string` = `literal.value.clone()`), so `data_range_satisfied`
/// must pass genuinely untagged values rather than invent a clash for a value
/// whose tag it cannot see (F26 is about an unknown *range*, not an unknown
/// literal tag — see the bare-literal note in `f26_bare_literal_note`).
#[test]
fn f26_known_range_violation_still_clashes_in_both_engines() {
    let body = "\
Declaration(Class(:A)) \
Declaration(DataProperty(:P)) \
Declaration(NamedIndividual(:a)) \
DataPropertyRange(:P xsd:int) \
ClassAssertion(:A :a) \
DataPropertyAssertion(:P :a \"five\"^^xsd:string)";
    let onto = parse(body);

    assert_eq!(
        hyper_verdict(&onto),
        "unsatisfiable",
        "a known-range violation is a clash, not a decline"
    );
    assert_eq!(traditional_verdict(&onto), "inconsistent");
}

/// **Known divergence found while writing F26 — out of F26's scope, recorded
/// here so it is not rediscovered.**
///
/// A *bare* OFN literal (`"five"`, no `^^datatype`) should denote
/// `"five"^^xsd:string` per OWL 2 §3.3, but the parser stores it with
/// `datatype = None`. Traditional calls the validator directly, which reads an
/// untagged value as `xsd:string` → `Ok(false)` → clash → `inconsistent`.
/// Hyper's `data_range_satisfied` must pass untagged values (the clause layer
/// strips tags via `literal_to_string`, so deciding an untagged identity would
/// invent clashes for valid `"5"^^xsd:integer`) → `satisfiable`.
///
/// Root cause lives in `src/parsers/**` (bare literals are not tagged
/// `xsd:string`), which is outside this workstream's ownership — hence
/// `#[ignore]` with the exact repro rather than a fix here.
#[test]
#[ignore = "known divergence: parser does not tag bare OFN literals as xsd:string (src/parsers/**, outside F26 scope)"]
fn f26_bare_literal_note() {
    let body = "\
Declaration(Class(:A)) \
Declaration(DataProperty(:P)) \
Declaration(NamedIndividual(:a)) \
DataPropertyRange(:P xsd:int) \
ClassAssertion(:A :a) \
DataPropertyAssertion(:P :a \"five\")";
    let onto = parse(body);

    // Desired once the parser tags bare literals: both engines agree.
    assert_eq!(hyper_verdict(&onto), "unsatisfiable");
    assert_eq!(traditional_verdict(&onto), "inconsistent");
}
