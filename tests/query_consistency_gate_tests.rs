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
//! * internal `is_instance_of` stays **vacuous** on purpose (an inconsistent
//!   ontology really does entail every axiom), while the OWLAPI `has_type` /
//!   `is_entailed` boundary now throws under the default global toggle;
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

/// Internal `is_instance_of` stays **vacuous** even with the global gate on:
/// the HermiT-parity gate applies at the public OWLAPI boundary (`has_type`)
/// and to the public `classify`/`realize`/entailment entry points, never to
/// the internal helpers used by explanation, realisation and profile selection.
#[test]
fn inconsistent_ontology_instance_check_stays_vacuous_under_default_gate() -> Result<()> {
    let (ont, _a, _b, c) = inconsistent_fixture();
    let individual = DF::new().named(format!("{EX}i"));
    let reasoner = reasoner_for(ont)?;

    // Default is the throwing mode; the internal helper is deliberately exempt.
    assert!(ReasoningConfig::default().throw_inconsistent_ontology_exception);
    assert!(reasoner.is_consistent().is_ok());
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

/// Full OWL API HermiT contract: on an inconsistent ontology every query
/// throws (including `hasType` and both `isEntailed` axiom shapes); only
/// `isConsistent` answers `false`.
#[test]
fn owl_api_reasoner_gates_get_instances_and_get_types() -> Result<()> {
    use oxidowl::OWLReasoner;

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
    for (name, outcome) in [
        (
            "getInstances",
            reasoner.get_instances(&a, false).map(|_| ()),
        ),
        (
            "getTypes",
            reasoner.get_types(&individual, false).map(|_| ()),
        ),
        ("isSatisfiable", reasoner.is_satisfiable(&a).map(|_| ())),
        ("hasType", reasoner.has_type(&individual, &c).map(|_| ())),
        (
            "isEntailed(ClassAssertion)",
            reasoner
                .is_entailed(&df.class_assertion(c.clone(), other))
                .map(|_| ()),
        ),
        (
            "isEntailed(SubClassOf)",
            reasoner
                .is_entailed(&df.sub_class_of(a.clone(), c))
                .map(|_| ()),
        ),
    ] {
        let err = outcome
            .err()
            .unwrap_or_else(|| panic!("{name} must be gated"));
        assert!(
            err.to_string()
                .contains("Inconsistent ontology: this query cannot be answered"),
            "{name} returned {err:?}"
        );
    }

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
