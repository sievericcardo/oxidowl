//! **M2c residuals** — cardinalities beyond the E22 bounded increment,
//! `HasValue`/`HasSelf`, nominals, datatypes, blocking and witness reuse, as
//! *scenarios* (the per-construct rows live in
//! `hypertableau_fragment_table_tests.rs`; the E22 counting fixtures live in
//! `hypertableau_fragment_tests.rs`).
//!
//! Declined constructs get the full R4 treatment: direct engine →
//! `Unknown` with a non-empty actionable reason, product runner → pre-scan
//! decline naming the construct, traditional fallback → the recorded verdict
//! (a wrong fallback would be a defect, not "handled").

use oxidowl::Result;
use oxidowl::config::ReasonerConfig;
use oxidowl::core::reasoner::TableauFactory;
use oxidowl::core::tableau::TableauState;
use oxidowl::core::tableau::hyper::{HyperConfig, HyperResult, HyperTableauEngine};
use oxidowl::ontology::{Ontology, OntologyFormat};
use oxidowl::parsers::parse_str;
use std::time::Instant;

const HDR: &str = "Prefix(:=<http://ex.org/>) \
                   Prefix(owl:=<http://www.w3.org/2002/07/owl#>) \
                   Prefix(xsd:=<http://www.w3.org/2001/XMLSchema#>) \
                   Ontology(<http://ex.org/m2c>\n";

fn parse(body: &str) -> Ontology {
    parse_str(&format!("{HDR}{body}\n)"), OntologyFormat::Functional)
        .unwrap_or_else(|e| panic!("OFN parse failed for {body:?}: {e}"))
}

fn traditional(onto: &Ontology) -> Result<bool> {
    let factory = TableauFactory::new(ReasonerConfig::default())?;
    let mut tableau = factory.tableau_builder().build_for_consistency(onto)?;
    Ok(tableau.run()? == TableauState::Satisfiable)
}

/// R4 guard-fire: both layers decline with actionable reasons and the
/// fallback answers `fallback`.
fn assert_declined(
    onto: &Ontology,
    direct_needle: &str,
    runner_needle: &str,
    fallback: bool,
    id: &str,
) -> Result<()> {
    // Direct layer.
    match HyperTableauEngine::check_consistency(onto)? {
        HyperResult::Unknown(reason) => {
            assert!(
                reason.contains(direct_needle),
                "[{id}] direct decline must contain {direct_needle:?}, got: {reason}"
            );
            assert!(!reason.trim().is_empty(), "[{id}] empty decline reason");
        }
        other => panic!("[{id}] the direct engine must decline, got {other:?}"),
    }
    // Product layer.
    let factory = TableauFactory::new(ReasonerConfig::default())?;
    let error = match factory.create_for_consistency_hyper(onto) {
        Ok(_) => panic!("[{id}] the product runner must decline"),
        Err(error) => error,
    };
    let message = error.to_string();
    assert!(
        message.contains(runner_needle),
        "[{id}] runner decline must contain {runner_needle:?}, got: {message}"
    );
    // Fallback.
    let fallback_verdict = traditional(onto)?;
    assert_eq!(
        fallback_verdict, fallback,
        "[{id}] fallback verdict diverged from the recorded one"
    );
    println!("[{id}] declined on both layers; fallback={fallback_verdict}");
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────────
// HasValue / HasSelf
// ─────────────────────────────────────────────────────────────────────────────

/// TBox-only `HasValue` never bites (no instance of `A`): the *direct*
/// engine builds and answers consistent — the construct is declined only
/// when it meets an ABox (see [`hasvalue_meeting_the_abox_declines`]), and
/// the product pre-scan declines the axiom up front either way (the
/// fallback answers the same `consistent` verdict).
#[test]
fn hasvalue_tbox_only_never_bites() -> Result<()> {
    let onto = parse(
        "Declaration(Class(:A)) Declaration(ObjectProperty(:R)) \
         Declaration(NamedIndividual(:b)) SubClassOf(:A ObjectHasValue(:R :b))",
    );
    match HyperTableauEngine::check_consistency(&onto)? {
        HyperResult::Satisfiable(_) => {}
        other => panic!("a superclass that never applies must stay consistent, got {other:?}"),
    }
    assert!(traditional(&onto)?, "traditional must agree");
    Ok(())
}

/// The guard fires the moment the construct meets an ABox: direct → opaque
/// label decline, product → pre-scan naming `ObjectHasValue`, fallback →
/// consistent (the ABox alone is consistent).
#[test]
fn hasvalue_meeting_the_abox_declines() -> Result<()> {
    let onto = parse(
        "Declaration(Class(:A)) Declaration(ObjectProperty(:R)) \
         Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
         SubClassOf(:A ObjectHasValue(:R :b)) ClassAssertion(:A :a)",
    );
    assert_declined(
        &onto,
        "opaque class label",
        "ObjectHasValue",
        true,
        "hasvalue_abox",
    )
}

/// `ObjectHasSelf` has no clause: both layers decline with the construct
/// named, fallback answers.
#[test]
fn hasself_declines_on_both_layers() -> Result<()> {
    let onto = parse(
        "Declaration(Class(:A)) Declaration(ObjectProperty(:R)) \
         Declaration(NamedIndividual(:a)) SubClassOf(:A ObjectHasSelf(:R)) \
         ClassAssertion(:A :a)",
    );
    assert_declined(
        &onto,
        "opaque class label",
        "ObjectHasSelf",
        true,
        "hasself",
    )
}

// ─────────────────────────────────────────────────────────────────────────────
// Nominals
// ─────────────────────────────────────────────────────────────────────────────

/// `¬{a}(b)` with `a ≡ b`: the duality clash decides it (in-fragment).
#[test]
fn negated_single_nominal_clashes_on_merge() -> Result<()> {
    let onto = parse(
        "Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
         ClassAssertion(ObjectComplementOf(ObjectOneOf(:a)) :b) SameIndividual(:a :b)",
    );
    match HyperTableauEngine::check_consistency(&onto)? {
        HyperResult::Unsatisfiable => {}
        other => panic!("negated single nominal must clash, got {other:?}"),
    }
    assert!(!traditional(&onto)?, "traditional must agree");
    Ok(())
}

/// A **declared-only** individual has a nominal node (OWL: every individual
/// IRI of the signature denotes an element), so the seeded single-nominal
/// merge works even when nothing asserts the enumerated individual — the
/// regression pin for `heads::apply_seeded_nominal_merges`.
#[test]
fn declared_only_individual_participates_in_the_seeded_nominal_merge() -> Result<()> {
    let onto = parse(
        "Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:c)) \
         ClassAssertion(ObjectOneOf(:a) :c) DifferentIndividuals(:a :c)",
    );
    match HyperTableauEngine::check_consistency(&onto)? {
        HyperResult::Unsatisfiable => {}
        other => panic!("the forced identification must clash, got {other:?}"),
    }
    assert!(
        !traditional(&onto)?,
        "traditional must agree (the merge is forced)"
    );
    Ok(())
}

/// A multi-individual enumeration in a restriction filler lands on an
/// anonymous witness: both layers decline, fallback answers.
#[test]
fn multi_nominal_filler_declines_on_both_layers() -> Result<()> {
    let onto = parse(
        "Declaration(Class(:A)) Declaration(ObjectProperty(:R)) \
         Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
         Declaration(NamedIndividual(:i)) \
         SubClassOf(:A ObjectSomeValuesFrom(:R ObjectOneOf(:a :b))) \
         ClassAssertion(:A :i)",
    );
    assert_declined(
        &onto,
        "anonymous witness",
        "in a restriction filler",
        true,
        "multi_nominal_filler",
    )
}

// ─────────────────────────────────────────────────────────────────────────────
// Datatypes
// ─────────────────────────────────────────────────────────────────────────────

/// `DataAllValuesFrom` never reached a decided label (the forward data
/// existential is deferred): both layers decline, and the fallback records
/// the *inconsistent* verdict of this fixture (the told value violates the
/// universal).
#[test]
fn data_universal_with_violating_told_value_declines() -> Result<()> {
    let onto = parse(
        "Declaration(Class(:A)) Declaration(DataProperty(:P)) \
         Declaration(NamedIndividual(:a)) \
         ClassAssertion(DataAllValuesFrom(:P xsd:int) :a) \
         DataPropertyAssertion(:P :a \"abc\"^^xsd:string)",
    );
    assert_declined(
        &onto,
        "opaque class label",
        "data existential",
        false,
        "data_universal_violation",
    )
}

/// A declared data-range violation is decided by both layers (the shared
/// `DatatypeValidator` + the seeded range check).
#[test]
fn data_range_violation_is_decided() -> Result<()> {
    let onto = parse(
        "Declaration(DataProperty(:P)) Declaration(NamedIndividual(:a)) \
         DataPropertyRange(:P xsd:int) DataPropertyAssertion(:P :a \"abc\"^^xsd:string)",
    );
    match HyperTableauEngine::check_consistency(&onto)? {
        HyperResult::Unsatisfiable => {}
        other => panic!("the range violation must clash, got {other:?}"),
    }
    assert!(!traditional(&onto)?, "traditional must agree");
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────────
// Cardinalities beyond the E22 bounded increment
// ─────────────────────────────────────────────────────────────────────────────

/// A property chain inside a cardinality restriction is outside OWL 2 DL:
/// both layers decline with the reason, fallback answers.
#[test]
fn chain_in_cardinality_declines_on_both_layers() -> Result<()> {
    let onto = parse(
        "Declaration(Class(:A)) Declaration(ObjectProperty(:R)) \
         Declaration(ObjectProperty(:S)) \
         SubClassOf(:A ObjectMinCardinality(2 ObjectPropertyChain(:R :S) owl:Thing))",
    );
    assert_declined(
        &onto,
        "outside OWL 2 DL",
        "property chain inside a restriction",
        true,
        "chain_in_cardinality",
    )
}

/// Complex data-range counting stays declined: the engine declines with the
/// precise reason at the fixpoint, the product pre-scan declines the axiom
/// before any engine work, fallback answers `consistent`.
#[test]
fn complex_data_range_counting_declines_on_both_layers() -> Result<()> {
    let onto = parse(
        "Declaration(Class(:A)) Declaration(DataProperty(:P)) \
         Declaration(NamedIndividual(:a)) \
         SubClassOf(:A DataMinCardinality(2 :P DataUnionOf(xsd:int xsd:string))) \
         ClassAssertion(:A :a)",
    );
    assert_declined(
        &onto,
        "complex data range",
        "data cardinality restriction",
        true,
        "complex_data_range",
    )
}

// ─────────────────────────────────────────────────────────────────────────────
// Blocking / termination
// ─────────────────────────────────────────────────────────────────────────────

/// A **cyclic** TBox (mutual existentials plus a `≥2` bound) must terminate
/// through blocking within a small budget — never a timeout decline, never a
/// hang (the R3 cyclic fixture of the fragment table, with a counting twist).
#[test]
fn cyclic_tbox_with_mutual_existentials_terminates() -> Result<()> {
    let onto = parse(
        "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(ObjectProperty(:R)) \
         Declaration(NamedIndividual(:a)) \
         SubClassOf(:A ObjectSomeValuesFrom(:R :B)) \
         SubClassOf(:B ObjectSomeValuesFrom(:R :A)) \
         SubClassOf(:A ObjectMinCardinality(2 :R :B)) \
         ClassAssertion(:A :a)",
    );
    let started = Instant::now();
    let mut config = HyperConfig::default();
    config.timeout = Some(std::time::Duration::from_secs(10));
    let verdict = HyperTableauEngine::check_consistency_with(&onto, config)?;
    let elapsed = started.elapsed();
    assert!(
        matches!(
            verdict,
            HyperResult::Satisfiable(_) | HyperResult::Unsatisfiable
        ),
        "blocking must decide the cyclic TBox, got {verdict:?} after {elapsed:?}"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(10),
        "the run must terminate inside the budget, took {elapsed:?}"
    );
    assert!(
        traditional(&onto)?,
        "the consistent fixture must stay consistent in the fallback"
    );
    Ok(())
}
