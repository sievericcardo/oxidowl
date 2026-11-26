//! Query-time consistency gate (HermiT parity).
//!
//! HermiT throws `InconsistentOntologyException` when a *query* is asked of an
//! inconsistent ontology: every axiom is entailed there, so an instance/type
//! answer would be vacuous. OxidOWL previously returned the vacuous answer
//! (every individual / every type).
//!
//! Covered here:
//! * `Reasoner::get_instances` / `Reasoner::get_types` → `Err` on an
//!   inconsistent ontology, unchanged answers on a consistent one;
//! * the same gate on the OWL API surface (`TableauOWLReasoner`);
//! * `is_instance_of` / `is_entailed` stay **vacuous** on purpose (an
//!   inconsistent ontology really does entail every axiom);
//! * `explain_inconsistency` keeps working (it must answer precisely on the
//!   inconsistent ontologies it explains — it uses the unchecked variant);
//! * the consistency answer is memoised across gated queries.

mod helpers;

use helpers::df::DF;
use oxidowl::{
    OWLReasonerConfiguration, ReasonerFactory, Result, TableauReasonerFactory,
    config::{ReasonerConfig, ReasoningConfig, TableauAlgorithm},
    core::reasoner::Reasoner,
    ontology::{Axiom, ClassExpression, Ontology},
};
use std::time::Duration;

const EX: &str = "http://ex.org/";

fn reasoner_for(onto: Ontology) -> Result<Reasoner> {
    let mut reasoner = Reasoner::new(ReasonerConfig {
        reasoning: ReasoningConfig {
            tableau_algorithm: TableauAlgorithm::Traditional,
            timeout: Some(Duration::from_millis(10_000)),
            ..Default::default()
        },
        ..Default::default()
    })?;
    reasoner.load_ontology(onto)?;
    Ok(reasoner)
}

/// `A`/`B` disjoint with `i ∈ A` and `i ∈ B` (inconsistent), plus an unrelated
/// class `C` used to probe vacuous truth.
fn inconsistent_fixture() -> (Ontology, ClassExpression, ClassExpression, ClassExpression) {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.disjoint_classes(vec![a.clone(), b.clone()]),
        df.class_assertion(a.clone(), i.clone()),
        df.class_assertion(b.clone(), i),
    ]);
    df.auto_declare(&mut ont);
    (ont, a, b, c)
}

/// A consistent ontology with one asserted instance.
fn consistent_fixture() -> (Ontology, ClassExpression) {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![df.class_assertion(a.clone(), i)]);
    df.auto_declare(&mut ont);
    (ont, a)
}

// ──────────────────────────────────────────────────────────────────────────────
// Core reasoner
// ──────────────────────────────────────────────────────────────────────────────

/// An inconsistent ontology must make `get_instances` / `get_types` fail
/// instead of answering vacuously.
#[test]
fn inconsistent_ontology_get_instances_and_get_types_error() -> Result<()> {
    let (ont, a, _b, _c) = inconsistent_fixture();
    let individual = DF::new().named(format!("{EX}i"));
    let mut reasoner = reasoner_for(ont)?;

    assert!(
        !reasoner.is_consistent()?,
        "the fixture must be inconsistent"
    );

    let instances_err = reasoner
        .get_instances(&a, false)
        .expect_err("get_instances on an inconsistent ontology must fail");
    assert!(
        instances_err.to_string().contains("Inconsistent ontology"),
        "unexpected error: {instances_err}"
    );

    let types_err = reasoner
        .get_types(&individual, false)
        .expect_err("get_types on an inconsistent ontology must fail");
    assert!(
        types_err.to_string().contains("Inconsistent ontology"),
        "unexpected error: {types_err}"
    );

    Ok(())
}

/// A consistent ontology must answer exactly as before the gate.
#[test]
fn consistent_ontology_queries_are_unaffected() -> Result<()> {
    let (ont, a) = consistent_fixture();
    let individual = DF::new().named(format!("{EX}i"));
    let mut reasoner = reasoner_for(ont)?;

    let instances = reasoner.get_instances(&a, false)?;
    assert_eq!(instances.len(), 1, "get_instances(A) must hold i");

    let types = reasoner.get_types(&individual, false)?;
    assert!(
        types.contains(&a),
        "get_types(i) must contain A, got {types:?}"
    );

    // The gate ran exactly once across both queries (memoised / shared
    // snapshot) and answered `consistent`.
    let stats = reasoner.get_statistics();
    assert_eq!(
        stats.consistency_checks, 1,
        "the consistency gate must have run exactly once, got {}",
        stats.consistency_checks
    );
    Ok(())
}

/// Class membership checks stay **vacuous** on an inconsistent ontology: an
/// inconsistent ontology entails every axiom, so `is_instance_of` is `true`.
#[test]
fn inconsistent_ontology_instance_check_stays_vacuous() -> Result<()> {
    let (ont, _a, _b, c) = inconsistent_fixture();
    let individual = DF::new().named(format!("{EX}i"));
    let reasoner = reasoner_for(ont)?;

    assert!(
        reasoner.is_instance_of(&individual, &c)?,
        "an inconsistent ontology entails every membership (vacuous truth)"
    );
    Ok(())
}

/// `explain_inconsistency` must keep answering on the very ontologies it
/// explains — it therefore queries through the unchecked variant.
#[test]
fn explanation_of_inconsistency_still_works() -> Result<()> {
    let (ont, _a, _b, _c) = inconsistent_fixture();
    let mut reasoner = reasoner_for(ont)?;

    let explanation = reasoner
        .explain_inconsistency()
        .expect("explain_inconsistency must not fail on an inconsistent ontology");
    assert!(
        !explanation.is_empty(),
        "the disjointness clash must be explained"
    );
    assert!(
        explanation
            .iter()
            .any(|axiom| matches!(axiom, Axiom::DisjointClasses(_))),
        "the explanation must contain the DisjointClasses axiom"
    );
    assert!(
        explanation
            .iter()
            .any(|axiom| matches!(axiom, Axiom::ClassAssertion(_))),
        "the explanation must contain the class assertions"
    );
    Ok(())
}

/// The consistency answer is memoised: one tableau run answers the explicit
/// check *and* both gated queries (the completed run is published as the
/// shared realisation snapshot, so the gate reuses it instead of re-running).
#[test]
fn consistency_answer_is_memoised_across_gated_queries() -> Result<()> {
    let (ont, a, _b, _c) = inconsistent_fixture();
    let individual = DF::new().named(format!("{EX}i"));
    let mut reasoner = reasoner_for(ont)?;

    let _ = reasoner.is_consistent()?;
    let _ = reasoner.get_instances(&a, false).is_err();
    let _ = reasoner.get_types(&individual, false).is_err();

    let stats = reasoner.get_statistics();
    assert_eq!(
        stats.consistency_checks, 1,
        "the gate must not run a second tableau ({} checks, {} memo hits)",
        stats.consistency_checks, stats.consistency_cache_hits
    );
    Ok(())
}

// ──────────────────────────────────────────────────────────────────────────────
// OWL API surface (`TableauOWLReasoner`)
// ──────────────────────────────────────────────────────────────────────────────

/// The OWL API contract: `getInstances` / `getTypes` fail on an inconsistent
/// ontology, while entailment stays vacuously true.
#[test]
fn owl_api_reasoner_gates_get_instances_and_get_types() -> Result<()> {
    let df = DF::new();
    let (mut ont, a, _b, c) = inconsistent_fixture();
    let individual = df.named(format!("{EX}i"));
    let other = df.named(format!("{EX}j"));
    df.auto_declare(&mut ont);

    let reasoner = TableauReasonerFactory.create_reasoner(
        &df.onto_ref(ont.clone()),
        &OWLReasonerConfiguration::default(),
    )?;

    assert!(!reasoner.is_consistent()?, "fixture must be inconsistent");
    assert!(
        reasoner.get_instances(&a, false).is_err(),
        "OWL API getInstances must fail on an inconsistent ontology"
    );
    assert!(
        reasoner.get_types(&individual, false).is_err(),
        "OWL API getTypes must fail on an inconsistent ontology"
    );

    // Vacuous truth is preserved for the entailment / membership surface.
    assert!(
        reasoner.has_type(&individual, &c)?,
        "has_type stays vacuous (inconsistent ontologies entail every membership)"
    );
    let unrelated = df.class_assertion(c, other);
    assert!(
        reasoner.is_entailed(&unrelated)?,
        "an inconsistent ontology entails every axiom"
    );

    Ok(())
}

/// On a consistent ontology the OWL API surface answers normally.
#[test]
fn owl_api_reasoner_queries_work_on_consistent_ontology() -> Result<()> {
    let df = DF::new();
    let (ont, a) = consistent_fixture();
    let individual = df.named(format!("{EX}i"));

    let reasoner = TableauReasonerFactory
        .create_reasoner(&df.onto_ref(ont), &OWLReasonerConfiguration::default())?;

    assert!(reasoner.is_consistent()?);
    assert!(
        reasoner
            .get_instances(&a, false)?
            .contains_entity(&individual),
        "getInstances(A) must contain i"
    );
    assert!(
        reasoner.get_types(&individual, false)?.contains_entity(&a),
        "getTypes(i) must contain A"
    );
    Ok(())
}
