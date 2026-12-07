//! Fast decline + differential parity for the hypertableau fragment
//! pre-scan (`src/core/tableau/hyper/fragment.rs`).
//!
//! Two contracts are pinned here:
//!
//! 1. **Fast decline.** An ontology that uses a construct the hyper engine
//!    does not decide must be declined *before* any clause generation,
//!    seeding or saturation — microseconds, never the engine's 60 s budget.
//!    Before the pre-scan the engine burned its whole budget and only then
//!    reported `Unknown`, so the soundness-first fallback landed after the
//!    caller's deadline (the W3C harness recorded 14 hyper-only timeouts).
//!    The previously-timing-out W3C fixtures are checked end to end below:
//!    declined fast, answered by the traditional fallback, with the expected
//!    W3C verdict.
//!
//! 2. **Soundness / parity.** For every construct the pre-scan *accepts* the
//!    hyper engine must decide the same verdict as the traditional engine
//!    (differential table), including the two universal-instantiation shapes
//!    that used to answer `consistent` on an inconsistent ontology
//!    (`∀` before the successor exists; `∀` arriving through a merge).
//!
//! The default engine stays traditional (`engine_default_f30_tests`); these
//! tests opt in explicitly through `TableauFactory::create_for_consistency_hyper`
//! or the direct engine API, so no ambient `OXIDOWL_HYPER` leaks into them.

use oxidowl::Result;
use oxidowl::config::ReasonerConfig;
use oxidowl::core::reasoner::TableauFactory;
use oxidowl::core::tableau::hyper::{HyperResult, HyperTableauEngine};
use oxidowl::core::tableau::{MAX_CARDINALITY_BOUND, TableauState};
use oxidowl::ontology::{Ontology, OntologyFormat};
use oxidowl::parsers::{parse_file_auto, parse_str};
use std::time::{Duration, Instant};

const HDR: &str = "Prefix(:=<http://ex.org/>) \
                   Prefix(owl:=<http://www.w3.org/2002/07/owl#>) \
                   Prefix(xsd:=<http://www.w3.org/2001/XMLSchema#>) \
                   Prefix(rdfs:=<http://www.w3.org/2000/01/rdf-schema#>) \
                   Ontology(<http://ex.org/fast-decline>\n";

fn ofn(body: &str) -> String {
    format!("{HDR}{body}\n)")
}

fn parse(body: &str) -> Ontology {
    parse_str(&ofn(body), OntologyFormat::Functional)
        .unwrap_or_else(|e| panic!("OFN parse failed for {body:?}: {e}"))
}

fn factory() -> TableauFactory {
    TableauFactory::new(ReasonerConfig::default()).expect("factory")
}

/// A declined input must surface as `Err` from the hyper runner constructor
/// (the factory then logs one line and falls back) **and** do so instantly.
///
/// The budget used to be the contract: 60 s of saturation before `Unknown`.
fn assert_fast_decline(onto: &Ontology, needle: &str, label: &str) {
    let started = Instant::now();
    let error = match factory().create_for_consistency_hyper(onto) {
        Ok(_) => panic!("{label}: the hyper runner must decline this input"),
        Err(error) => error,
    };
    let elapsed = started.elapsed();
    let message = error.to_string();
    println!("[fast-decline] {label}: declined in {elapsed:?} — {message}");
    assert!(
        message.contains("pre-scan"),
        "{label}: the decline must come from the up-front pre-scan, got: {message}"
    );
    assert!(
        message.contains(needle),
        "{label}: unexpected decline reason: {message}"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "{label}: the pre-scan must decline before any engine work, took {elapsed:?}"
    );
}

/// The accepted side of the same contract: these build the hyper runner, so
/// the pre-scan does not over-decide.
fn assert_hyper_builds(body: &str, label: &str) {
    let onto = parse(body);
    let runner = factory()
        .create_for_consistency_hyper(&onto)
        .unwrap_or_else(|e| panic!("{label}: the supported fragment must build, got: {e}"));
    assert_eq!(runner.engine_name(), "hyper", "{label}");
}

// ─────────────────────────────────────────────────────────────────────────────
// 1. Fast decline — every construct the runtime guard declines
// ─────────────────────────────────────────────────────────────────────────────

/// Data cardinality is the W3C timeout family: the counting fixpoint
/// re-expands until the budget dies. It must never reach the loop.
#[test]
fn data_cardinality_declines_before_any_engine_work() {
    for (label, body) in [
        (
            "data min",
            "Declaration(Class(:A)) Declaration(DataProperty(:P)) Declaration(NamedIndividual(:a)) \
             SubClassOf(:A DataMinCardinality(2 :P xsd:int)) ClassAssertion(:A :a)",
        ),
        (
            "data max",
            "Declaration(Class(:A)) Declaration(DataProperty(:P)) Declaration(NamedIndividual(:a)) \
             SubClassOf(:A DataMaxCardinality(0 :P xsd:int)) ClassAssertion(:A :a)",
        ),
        (
            "data exact",
            "Declaration(Class(:A)) Declaration(DataProperty(:P)) Declaration(NamedIndividual(:a)) \
             SubClassOf(:A DataExactCardinality(1 :P xsd:int)) ClassAssertion(:A :a)",
        ),
    ] {
        assert_fast_decline(&parse(body), "data cardinality restriction", label);
    }
}

/// Every shape the label-level guards (`support::unsupported_class_predicate`,
/// `heads::add_class`, `engine::process_pending_unions`, the fixpoint
/// cardinality declines) still decline at runtime must be declined up front —
/// otherwise the run pays for the whole loop first.
#[test]
fn every_construct_the_runtime_guard_declines_is_declined_up_front() {
    let cases: &[(&str, &str, &str)] = &[
        // ── top/bottom role ────────────────────────────────────────────────
        (
            "top object property",
            "Declaration(Class(:C)) Declaration(NamedIndividual(:i)) \
             ClassAssertion(ObjectSomeValuesFrom(owl:topObjectProperty owl:Thing) :i)",
            "no top/bottom role semantics",
        ),
        (
            "bottom object property",
            "Declaration(Class(:C)) Declaration(NamedIndividual(:i)) \
             ClassAssertion(ObjectSomeValuesFrom(owl:bottomObjectProperty owl:Thing) :i)",
            "no top/bottom role semantics",
        ),
        // ── inert complements (expand_label has no complement case) ────────
        (
            "negated existential",
            "Declaration(Class(:C)) Declaration(Class(:i)) Declaration(ObjectProperty(:R)) \
             Declaration(NamedIndividual(:i)) \
             ClassAssertion(ObjectComplementOf(ObjectSomeValuesFrom(:R :C)) :i)",
            "no complement case",
        ),
        (
            "negated universal",
            "Declaration(Class(:C)) Declaration(Class(:i)) Declaration(ObjectProperty(:R)) \
             Declaration(NamedIndividual(:i)) \
             ClassAssertion(ObjectComplementOf(ObjectAllValuesFrom(:R :C)) :i)",
            "no complement case",
        ),
        (
            "negated intersection",
            "Declaration(Class(:B)) Declaration(Class(:C)) Declaration(Class(:i)) \
             Declaration(NamedIndividual(:i)) \
             ClassAssertion(ObjectComplementOf(ObjectIntersectionOf(:B :C)) :i)",
            "no complement case",
        ),
        (
            "negated union",
            "Declaration(Class(:B)) Declaration(Class(:C)) Declaration(Class(:i)) \
             Declaration(NamedIndividual(:i)) \
             ClassAssertion(ObjectComplementOf(ObjectUnionOf(:B :C)) :i)",
            "no complement case",
        ),
        (
            "double complement",
            "Declaration(Class(:A)) Declaration(Class(:i)) Declaration(NamedIndividual(:i)) \
             ClassAssertion(ObjectComplementOf(ObjectComplementOf(:A)) :i)",
            "no complement case",
        ),
        // ── data restrictions with no forward witness ─────────────────────
        (
            "data existential",
            "Declaration(Class(:A)) Declaration(DataProperty(:P)) Declaration(NamedIndividual(:a)) \
             SubClassOf(:A DataSomeValuesFrom(:P xsd:int)) ClassAssertion(:A :a)",
            "data existential/universal restriction",
        ),
        (
            "data universal",
            "Declaration(Class(:A)) Declaration(DataProperty(:P)) Declaration(NamedIndividual(:a)) \
             SubClassOf(:A DataAllValuesFrom(:P xsd:int)) ClassAssertion(:A :a)",
            "data existential/universal restriction",
        ),
        // ── nominal shapes ────────────────────────────────────────────────
        // A multi-individual `ObjectOneOf` is decided by the *direct engine
        // API* (the `{a,b}` label splits into single-name merges), but the
        // product path still declines it: the split search is exponential and
        // the classic 3-SAT fixtures (W3C description-logic-501/502) time out
        // in the loop (measured 2026-12-07).
        (
            "multi-individual nominal",
            "Declaration(Class(:A)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
             Declaration(NamedIndividual(:c)) ClassAssertion(ObjectOneOf(:a :b) :c)",
            "multi-nominal split search is exponential",
        ),
        (
            "negated multi-individual nominal",
            "Declaration(Class(:A)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
             Declaration(NamedIndividual(:c)) \
             ClassAssertion(ObjectComplementOf(ObjectOneOf(:a :b)) :c)",
            "negated composite",
        ),
        (
            "nominal as restriction filler",
            "Declaration(Class(:A)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) \
             Declaration(NamedIndividual(:i)) \
             SubClassOf(:A ObjectSomeValuesFrom(:R ObjectOneOf(:a))) ClassAssertion(:A :i)",
            "nominal filler in a restriction",
        ),
        // ── ObjectHasValue (the value witness must merge with the named      ──
        // individual; the seeded label renders as an opaque marker) ─────────
        (
            "ObjectHasValue",
            "Declaration(Class(:A)) Declaration(ObjectProperty(:R)) \
             Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
             SubClassOf(:A ObjectHasValue(:R :b)) ClassAssertion(:A :a)",
            "ObjectHasValue",
        ),
        // ── witness union (the `A ⊑ ∃R.(C1 ⊔ C2)` default-deny) ────────────
        (
            "union in an existential filler",
            "Declaration(Class(:A)) Declaration(Class(:C1)) Declaration(Class(:C2)) \
             Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:i)) \
             SubClassOf(:A ObjectSomeValuesFrom(:R ObjectUnionOf(:C1 :C2))) ClassAssertion(:A :i)",
            "witness union",
        ),
        (
            "union in a universal filler",
            "Declaration(Class(:A)) Declaration(Class(:C1)) Declaration(Class(:C2)) \
             Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:i)) \
             SubClassOf(:A ObjectAllValuesFrom(:R ObjectUnionOf(:C1 :C2))) ClassAssertion(:A :i)",
            "witness union",
        ),
        // ── constructs with no clause at all ──────────────────────────────
        (
            "ObjectHasSelf",
            "Declaration(Class(:A)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:i)) \
             SubClassOf(:A ObjectHasSelf(:R)) ClassAssertion(:A :i)",
            "no Self clause",
        ),
        (
            "cardinality bound above the cap",
            "Declaration(Class(:A)) Declaration(Class(:C)) Declaration(ObjectProperty(:R)) \
             Declaration(NamedIndividual(:i)) \
             SubClassOf(:A ObjectMinCardinality(10001 :R :C)) ClassAssertion(:A :i)",
            "exceeds MAX_CARDINALITY_BOUND",
        ),
        (
            "SWRL rule",
            "Declaration(Class(:A)) Declaration(NamedIndividual(:i)) ClassAssertion(:A :i)",
            "pre-scan",
        ),
    ];

    for (label, body, needle) in cases {
        if *label == "SWRL rule" {
            // Built by hand: the OFN parser has no SWRL surface here.
            let mut ontology = parse(body);
            ontology.add_axiom(oxidowl::ontology::Axiom::Rule(
                oxidowl::ontology::SWRLRuleAxiom::new(
                    0,
                    oxidowl::ontology::SWRLRule::new(Vec::new(), Vec::new()),
                ),
            ));
            assert_fast_decline(&ontology, needle, label);
            continue;
        }
        assert_fast_decline(&parse(body), needle, label);
    }
}

/// A property chain inside a cardinality restriction is outside OWL 2 DL *and*
/// outside the counting fragment. Built by hand: the OFN surface rejects a
/// chain in that position before the reasoner ever sees it.
#[test]
fn a_property_chain_inside_a_cardinality_declines_up_front() {
    use oxidowl::ontology::{
        Axiom, Class, ClassExpression, IRI, ObjectProperty, ObjectPropertyExpression,
        SubClassOfAxiom,
    };

    let named = |name: &str| ClassExpression::Class(Class::new(IRI::new(name)));
    let chain = ObjectPropertyExpression::PropertyChain(vec![
        ObjectPropertyExpression::ObjectProperty(ObjectProperty {
            iri: IRI::new("http://ex.org/R"),
        }),
        ObjectPropertyExpression::ObjectProperty(ObjectProperty {
            iri: IRI::new("http://ex.org/S"),
        }),
    ]);
    let mut ontology = parse(
        "Declaration(Class(:A)) Declaration(Class(:C)) Declaration(NamedIndividual(:i)) \
         ClassAssertion(:A :i)",
    );
    ontology.add_axiom(Axiom::SubClassOf(SubClassOfAxiom {
        id: 0,
        subclass: named("http://ex.org/A"),
        superclass: ClassExpression::ObjectMaxCardinality {
            property: chain,
            cardinality: 1,
            filler: Box::new(named("http://ex.org/C")),
        },
        annotations: Vec::new(),
    }));
    assert_fast_decline(
        &ontology,
        "property chain inside a restriction",
        "chain in cardinality",
    );
}

/// The E28 cap is inclusive: a bound *at* `MAX_CARDINALITY_BOUND` is inside the
/// fragment (the pre-scan must not decline it) and must still build. The TBox is
/// left without an ABox instance so the cap-sized expansion is never demanded —
/// the budget for *materialising* 10 000 witnesses is a separate contract from
/// the fragment decision.
#[test]
fn the_cardinality_cap_is_inclusive_not_a_boundary_decline() {
    assert_hyper_builds(
        &format!(
            "Declaration(Class(:A)) Declaration(Class(:C)) Declaration(ObjectProperty(:R)) \
             SubClassOf(:A ObjectMinCardinality({MAX_CARDINALITY_BOUND} :R :C))"
        ),
        "bound at the cap",
    );
}

/// The pre-scan must not over-decide: these are the shapes the engine decides
/// today (and that the differential/M1/M2a/fragment suites pin).
#[test]
fn the_supported_fragment_still_builds_the_hyper_runner() {
    for (label, body) in [
        (
            "subclass chain",
            "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(Class(:C)) \
             Declaration(NamedIndividual(:a)) SubClassOf(:A :B) SubClassOf(:B :C) \
             ClassAssertion(:A :a)",
        ),
        (
            "equivalences and disjointness",
            "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(Class(:C)) \
             Declaration(NamedIndividual(:a)) EquivalentClasses(:A :B) DisjointClasses(:B :C) \
             ClassAssertion(:A :a)",
        ),
        (
            "existential and universal",
            "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(ObjectProperty(:R)) \
             Declaration(NamedIndividual(:a)) \
             SubClassOf(:A ObjectSomeValuesFrom(:R :B)) \
             SubClassOf(:A ObjectAllValuesFrom(:R :B)) ClassAssertion(:A :a)",
        ),
        (
            "top-level union and intersection",
            "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(Class(:C)) \
             Declaration(NamedIndividual(:a)) \
             SubClassOf(:A ObjectUnionOf(:B :C)) \
             SubClassOf(ObjectIntersectionOf(:B :C) :A) ClassAssertion(:A :a)",
        ),
        (
            "single nominal",
            "Declaration(Class(:A)) Declaration(NamedIndividual(:a)) \
             EquivalentClasses(:A ObjectOneOf(:a)) ClassAssertion(:A :a)",
        ),
        (
            "object cardinalities",
            "Declaration(Class(:A)) Declaration(Class(:C)) Declaration(ObjectProperty(:R)) \
             Declaration(NamedIndividual(:a)) \
             SubClassOf(:A ObjectMinCardinality(2 :R :C)) \
             SubClassOf(:A ObjectMaxCardinality(1 :R :C)) \
             SubClassOf(:A ObjectExactCardinality(1 :R :C)) ClassAssertion(:A :a)",
        ),
        (
            "negated cardinality duals",
            "Declaration(Class(:A)) Declaration(Class(:C)) Declaration(ObjectProperty(:R)) \
             Declaration(NamedIndividual(:a)) \
             SubClassOf(:A ObjectComplementOf(ObjectMinCardinality(2 :R :C))) \
             ClassAssertion(:A :a)",
        ),
        (
            "RBox characteristics",
            "Declaration(ObjectProperty(:R)) Declaration(ObjectProperty(:S)) \
             Declaration(ObjectProperty(:T)) Declaration(ObjectProperty(:U)) \
             Declaration(ObjectProperty(:V)) Declaration(Class(:A)) \
             Declaration(NamedIndividual(:a)) \
             FunctionalObjectProperty(:R) InverseFunctionalObjectProperty(:S) \
             TransitiveObjectProperty(:T) SymmetricObjectProperty(:U) \
             SubObjectPropertyOf(:V :U) ObjectPropertyDomain(:V :A) \
             ObjectPropertyRange(:V :A) ClassAssertion(:A :a)",
        ),
        (
            "property chain axiom",
            "Declaration(ObjectProperty(:R)) Declaration(ObjectProperty(:S)) \
             Declaration(ObjectProperty(:T)) Declaration(Class(:A)) Declaration(NamedIndividual(:a)) \
             SubObjectPropertyOf(ObjectPropertyChain(:R :S) :T) ClassAssertion(:A :a)",
        ),
        (
            "ABox with data values and datatype ranges",
            "Declaration(Class(:A)) Declaration(DataProperty(:P)) Declaration(NamedIndividual(:a)) \
             SubDataPropertyOf(:P :Q) DataPropertyDomain(:P :A) DataPropertyRange(:P xsd:int) \
             ClassAssertion(:A :a) DataPropertyAssertion(:P :a \"1\"^^xsd:int)",
        ),
        (
            "same/different individuals and HasKey",
            "Declaration(Class(:A)) Declaration(ObjectProperty(:R)) \
             Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
             SameIndividual(:a :b) DifferentIndividuals(:a :b) \
             HasKey(:A (:R)) ClassAssertion(:A :a)",
        ),
        (
            "negated plain class",
            "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(NamedIndividual(:a)) \
             SubClassOf(ObjectComplementOf(:A) :B) ClassAssertion(:A :a)",
        ),
    ] {
        assert_hyper_builds(body, label);
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 2. Differential parity on the accepted fragment
// ─────────────────────────────────────────────────────────────────────────────

/// The direct engine verdict (the API the differential/M1/M2a suites use):
/// `Some(true)` consistent, `Some(false)` inconsistent, `None` declined.
fn hyper_verdict(onto: &Ontology) -> Option<bool> {
    match HyperTableauEngine::check_consistency(onto).expect("hyper run") {
        HyperResult::Satisfiable(_) => Some(true),
        HyperResult::Unsatisfiable => Some(false),
        HyperResult::Unknown(reason) => {
            eprintln!("hyper declined: {reason}");
            None
        }
    }
}

fn traditional_verdict(onto: &Ontology) -> bool {
    let mut tableau = factory()
        .tableau_builder()
        .build_for_consistency(onto)
        .expect("traditional build");
    match tableau.run().expect("traditional run") {
        TableauState::Satisfiable => true,
        TableauState::Unsatisfiable => false,
        TableauState::Unknown => panic!("traditional tableau returned unknown"),
    }
}

/// **Differential gate (task 2):** every construct the pre-scan accepts is
/// decided by *both* engines with the *same* verdict — hyper never declines
/// and never contradicts the traditional reference on this table. The two
/// universal-instantiation rows are the shapes that used to be hyper-only
/// wrong answers (`consistent` on an inconsistent ontology).
#[test]
fn hyper_and_traditional_agree_on_every_supported_construct() {
    let cases: &[(&str, &str, bool)] = &[
        (
            "subclass chain",
            "Declaration(Class(:A)) Declaration(Class(:B)) \
          Declaration(Class(:C)) Declaration(NamedIndividual(:a)) \
          SubClassOf(:A :B) SubClassOf(:B :C) ClassAssertion(:A :a)",
            true,
        ),
        (
            "bottom subclass",
            "Declaration(Class(:A)) Declaration(NamedIndividual(:a)) \
          SubClassOf(:A owl:Nothing) ClassAssertion(:A :a)",
            false,
        ),
        (
            "equivalence",
            "Declaration(Class(:A)) Declaration(Class(:B)) \
          Declaration(NamedIndividual(:a)) EquivalentClasses(:A :B) \
          ClassAssertion(:A :a) ClassAssertion(ObjectComplementOf(:B) :a)",
            false,
        ),
        (
            "disjointness",
            "Declaration(Class(:A)) Declaration(Class(:B)) \
          Declaration(NamedIndividual(:a)) DisjointClasses(:A :B) \
          ClassAssertion(:A :a) ClassAssertion(:B :a)",
            false,
        ),
        (
            "existential clash",
            "Declaration(Class(:A)) Declaration(Class(:B)) \
          Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) \
          SubClassOf(:A ObjectSomeValuesFrom(:R :B)) \
          SubClassOf(:B owl:Nothing) ClassAssertion(:A :a)",
            false,
        ),
        (
            "universal on a told edge",
            "Declaration(Class(:A)) Declaration(Class(:B)) \
          Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) \
          Declaration(NamedIndividual(:b)) \
          SubClassOf(:A ObjectAllValuesFrom(:R :B)) ClassAssertion(:A :a) \
          ObjectPropertyAssertion(:R :a :b) ClassAssertion(ObjectComplementOf(:B) :b)",
            false,
        ),
        // The order-independence fix: the `∀` label exists *before* the only
        // `R`-successor (created by the `∃` on the same class).
        (
            "universal before the witness",
            "Declaration(Class(:A)) Declaration(Class(:B)) \
          Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) \
          SubClassOf(:A ObjectAllValuesFrom(:R :B)) \
          SubClassOf(:A ObjectSomeValuesFrom(:R owl:Thing)) \
          SubClassOf(:B owl:Nothing) ClassAssertion(:A :a)",
            false,
        ),
        // …and the same rule through an equivalence unfolding (W3C
        // `WebOnt-description-logic-102` shape).
        (
            "universal through an equivalence",
            "Declaration(Class(:A)) Declaration(Class(:B)) \
          Declaration(Class(:C)) Declaration(ObjectProperty(:R)) \
          Declaration(NamedIndividual(:a)) \
          EquivalentClasses(:A ObjectIntersectionOf( \
            ObjectAllValuesFrom(:R ObjectIntersectionOf(:B :C)) \
            ObjectSomeValuesFrom(:R owl:Thing))) \
          SubClassOf(:B ObjectComplementOf(:C)) ClassAssertion(:A :a)",
            false,
        ),
        // The merge fix (W3C `WebOnt-description-logic-015` shape, translated):
        // the `≤1` bound on the inverse role merges the individual with the
        // witness that carries `∀S.B`, and the surviving node already has an
        // `S`-successor in `¬B`.
        (
            "universal through a merge",
            "Declaration(Class(:Unsatisfiable)) \
          Declaration(Class(:p)) Declaration(Class(:q)) \
          Declaration(ObjectProperty(:s)) Declaration(ObjectProperty(:r)) \
          Declaration(ObjectProperty(:invR)) Declaration(NamedIndividual(:i)) \
          EquivalentClasses(:Unsatisfiable ObjectIntersectionOf( \
            ObjectSomeValuesFrom(:s ObjectIntersectionOf( \
              ObjectComplementOf(:p) ObjectComplementOf(:q))) \
            ObjectSomeValuesFrom(:r ObjectIntersectionOf( \
              ObjectMaxCardinality(1 :invR owl:Thing) \
              ObjectSomeValuesFrom(:invR ObjectAllValuesFrom(:s :p)))))) \
          InverseObjectProperties(:invR :r) ClassAssertion(:Unsatisfiable :i)",
            false,
        ),
        (
            "functionality merges successors",
            "Declaration(Class(:A)) Declaration(Class(:B)) \
          Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) \
          Declaration(NamedIndividual(:b)) Declaration(NamedIndividual(:c)) \
          FunctionalObjectProperty(:R) ClassAssertion(:A :a) \
          ObjectPropertyAssertion(:R :a :b) ObjectPropertyAssertion(:R :a :c) \
          DifferentIndividuals(:b :c) ClassAssertion(:A :b) ClassAssertion(:A :c)",
            false,
        ),
        (
            "inverse role",
            "Declaration(Class(:A)) Declaration(Class(:B)) \
          Declaration(ObjectProperty(:R)) Declaration(ObjectProperty(:invR)) \
          Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
          InverseObjectProperties(:invR :R) \
          SubClassOf(:A ObjectAllValuesFrom(:invR :B)) \
          ClassAssertion(:A :a) ObjectPropertyAssertion(:R :b :a) \
          ClassAssertion(ObjectComplementOf(:B) :b)",
            false,
        ),
        // Transitivity *derives* the edge the universal then instantiates on
        // (`heads::instantiate_universals` on a new edge): without the
        // transitive closure `R(a,c)` never exists and the run is consistent.
        (
            "transitivity",
            "Declaration(Class(:A)) Declaration(Class(:B)) \
          Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) \
          Declaration(NamedIndividual(:b)) Declaration(NamedIndividual(:c)) \
          TransitiveObjectProperty(:R) \
          SubClassOf(:A ObjectAllValuesFrom(:R :B)) \
          ClassAssertion(:A :a) \
          ObjectPropertyAssertion(:R :a :b) ObjectPropertyAssertion(:R :b :c) \
          ClassAssertion(ObjectComplementOf(:B) :c)",
            false,
        ),
        (
            "min cardinality creates witnesses",
            "Declaration(Class(:A)) Declaration(Class(:B)) \
          Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) \
          SubClassOf(:A ObjectMinCardinality(2 :R :B)) ClassAssertion(:A :a) \
          ClassAssertion(ObjectComplementOf(:B) :a)",
            true,
        ),
        (
            "max cardinality clash",
            "Declaration(Class(:A)) Declaration(Class(:B)) \
          Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) \
          Declaration(NamedIndividual(:b)) Declaration(NamedIndividual(:c)) \
          SubClassOf(:A ObjectMaxCardinality(1 :R :B)) ClassAssertion(:A :a) \
          ObjectPropertyAssertion(:R :a :b) ObjectPropertyAssertion(:R :a :c) \
          DifferentIndividuals(:b :c) ClassAssertion(:B :b) ClassAssertion(:B :c)",
            false,
        ),
        (
            "exact cardinality",
            "Declaration(Class(:A)) Declaration(Class(:B)) \
          Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) \
          Declaration(NamedIndividual(:b)) \
          SubClassOf(:A ObjectExactCardinality(0 :R :B)) ClassAssertion(:A :a) \
          ObjectPropertyAssertion(:R :a :b) ClassAssertion(:B :b)",
            false,
        ),
        (
            "top-level union splits",
            "Declaration(Class(:A)) Declaration(Class(:B)) \
          Declaration(Class(:C)) Declaration(NamedIndividual(:a)) \
          SubClassOf(:A ObjectUnionOf(:B :C)) ClassAssertion(:A :a) \
          ClassAssertion(ObjectComplementOf(:B) :a) \
          ClassAssertion(ObjectComplementOf(:C) :a)",
            false,
        ),
        (
            "single nominal merges",
            "Declaration(Class(:A)) Declaration(NamedIndividual(:a)) \
          Declaration(NamedIndividual(:b)) EquivalentClasses(:A ObjectOneOf(:a)) \
          ClassAssertion(:A :b) DifferentIndividuals(:a :b)",
            false,
        ),
        (
            "data range violation",
            "Declaration(Class(:A)) Declaration(DataProperty(:P)) \
          Declaration(NamedIndividual(:a)) DataPropertyRange(:P xsd:int) \
          ClassAssertion(:A :a) DataPropertyAssertion(:P :a \"abc\"^^xsd:string)",
            false,
        ),
        (
            "datatype restriction is satisfiable",
            "Declaration(Class(:A)) \
          Declaration(DataProperty(:P)) Declaration(NamedIndividual(:a)) \
          DataPropertyRange(:P xsd:int) ClassAssertion(:A :a) \
          DataPropertyAssertion(:P :a \"1\"^^xsd:int)",
            true,
        ),
    ];

    for (label, body, expected) in cases {
        let onto = parse(body);
        let hyper = hyper_verdict(&onto)
            .unwrap_or_else(|| panic!("[{label}] hyper must decide the accepted fragment"));
        let traditional = traditional_verdict(&onto);
        assert_eq!(
            hyper, *expected,
            "[{label}] hyper verdict diverged from the written expectation"
        );
        assert_eq!(
            traditional, *expected,
            "[{label}] traditional verdict diverged from the written expectation"
        );
        assert_eq!(
            hyper, traditional,
            "[{label}] engines disagree: hyper={hyper:?} traditional={traditional}"
        );
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 3. The previously-timeouting W3C fixtures: decline fast, fall back, answer
// ─────────────────────────────────────────────────────────────────────────────

/// `(fixture, expected verdict)` — the 14 W3C cases hyper used to burn 60 s on
/// before declining (harness: `timeout after 10s`). `040` and `one=two` are
/// missing on purpose: the *traditional* engine times out on those too, so
/// they are not a hyper-only difference.
const PREVIOUSLY_TIMING_OUT: &[(&str, bool)] = &[
    (
        "tests/fixtures/w3c/WebOnt-description-logic-601_premise.rdf",
        false,
    ),
    (
        "tests/fixtures/w3c/WebOnt-description-logic-606_premise.rdf",
        true,
    ),
    (
        "tests/fixtures/w3c/WebOnt-description-logic-608_premise.rdf",
        false,
    ),
    (
        "tests/fixtures/w3c/WebOnt-description-logic-615_premise.rdf",
        false,
    ),
    (
        "tests/fixtures/w3c/WebOnt-description-logic-617_premise.rdf",
        false,
    ),
    (
        "tests/fixtures/w3c/WebOnt-description-logic-626_premise.rdf",
        false,
    ),
    (
        "tests/fixtures/w3c/WebOnt-description-logic-628_premise.rdf",
        true,
    ),
    (
        "tests/fixtures/w3c/WebOnt-description-logic-630_premise.rdf",
        false,
    ),
    (
        "tests/fixtures/w3c/WebOnt-description-logic-631_premise.rdf",
        true,
    ),
    (
        "tests/fixtures/w3c/WebOnt-description-logic-641_premise.rdf",
        false,
    ),
    (
        "tests/fixtures/w3c/WebOnt-description-logic-643_premise.rdf",
        false,
    ),
    (
        "tests/fixtures/w3c/WebOnt-description-logic-644_premise.rdf",
        false,
    ),
    (
        "tests/fixtures/w3c/WebOnt-description-logic-646_premise.rdf",
        false,
    ),
    (
        "tests/fixtures/w3c/WebOnt-description-logic-650_premise.rdf",
        false,
    ),
];

/// Child-process marker (the suite is multi-threaded, `OXIDOWL_HYPER` is
/// process-global): only the spawned child sees it.
const CHILD: &str = "OXIDOWL_FAST_DECLINE_CHILD";

/// **The14 hyper-only timeouts must complete via fallback.**
///
/// * explicit hyper constructor → declined by the pre-scan in milliseconds
///   (the contract that replaces the 60 s burn);
/// * with `OXIDOWL_HYPER=1` the factory falls back to the traditional runner
///   (`engine_name() == "traditional"`) and answers with the W3C expectation,
///   whole fixture well inside the harness's 10 s deadline.
#[test]
fn previously_timing_out_fixtures_decline_fast_and_fall_back() -> Result<()> {
    if std::env::var(CHILD).is_ok() {
        for (path, expected) in PREVIOUSLY_TIMING_OUT {
            let started = Instant::now();
            // The factory path: the hyper pre-scan must decline and the
            // soundness-first fallback must build the traditional runner —
            // all of it inside the harness's deadline.
            let runner = factory().create_for_consistency(&parse_file_auto(path)?)?;
            let elapsed = started.elapsed();
            assert_eq!(
                runner.engine_name(),
                "traditional",
                "{path} must fall back to the traditional engine"
            );
            assert!(
                elapsed < Duration::from_secs(5),
                "{path}: decline + fallback build must be fast, took {elapsed:?}"
            );

            // The verdict through the *product* path — exactly what the W3C
            // harness measures (`Reasoner::is_consistent`): the same
            // pre-consistency / top-equivalence steps the CLI runs, so the
            // expectation below is the harness's own.
            let mut reasoner = oxidowl::core::reasoner::Reasoner::new(ReasonerConfig::default())?;
            reasoner.load_ontology(parse_file_auto(path)?)?;
            let verdict = reasoner.is_consistent()?;
            let total = started.elapsed();
            assert_eq!(
                verdict, *expected,
                "{path}: fallback verdict (took {total:?})"
            );
            assert!(
                total < Duration::from_secs(10),
                "{path}: decline + fallback + verdict must fit the harness deadline, took {total:?}"
            );
        }
        return Ok(());
    }

    // Same shape with the explicit constructor: every fixture must decline
    // through the pre-scan (no engine work at all).
    for (path, _) in PREVIOUSLY_TIMING_OUT {
        let onto = parse_file_auto(path)?;
        let started = Instant::now();
        let error = match factory().create_for_consistency_hyper(&onto) {
            Ok(_) => panic!("{path} must be declined by the pre-scan"),
            Err(error) => error,
        };
        let elapsed = started.elapsed();
        println!("[fast-decline] {path}: declined in {elapsed:?}");
        assert!(
            error.to_string().contains("pre-scan"),
            "{path}: expected a pre-scan decline, got: {error}"
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "{path}: the pre-scan must decline before any engine work, took {elapsed:?}"
        );
    }

    let status = std::process::Command::new(std::env::current_exe()?)
        .env("OXIDOWL_HYPER", "1")
        .env(CHILD, "1")
        .arg("previously_timing_out_fixtures_decline_fast_and_fall_back")
        .arg("--exact")
        .arg("--nocapture")
        .status()?;
    assert!(
        status.success(),
        "child process with OXIDOWL_HYPER=1 failed ({status})"
    );
    Ok(())
}

/// W3C `WebOnt-description-logic-026` / `-027` — the **known-decline pin**.
///
/// The engine *detects* the clash this shape derives (`E34 post-merge clash …
/// both c and ¬c`) but an open choice point rewinds it and the run answers
/// `Satisfiable` — a wrong answer on an ontology HermiT and the traditional
/// engine both call inconsistent. Until that defect is fixed (ISSUE candidate:
/// "lost post-merge clash under an open choice point"; repro
/// `target/repro/o27.ofn`), the pre-scan must decline the **interaction**
/// before any engine work, so the soundness-first fallback answers instead of
/// a silent wrong verdict. This pins the decline — deliberately *not* the
/// underlying defect, which stays open.
#[test]
fn the_026_027_interaction_is_declined_and_falls_back() -> Result<()> {
    for path in [
        "tests/fixtures/w3c/WebOnt-description-logic-026_premise.rdf",
        "tests/fixtures/w3c/WebOnt-description-logic-027_premise.rdf",
    ] {
        let onto = parse_file_auto(path)?;

        // 1. The hyper constructor must decline up front (no engine work).
        let started = Instant::now();
        let error = match factory().create_for_consistency_hyper(&onto) {
            Ok(_) => panic!("{path}: the 026/027 interaction must be declined, not answered"),
            Err(error) => error,
        };
        let elapsed = started.elapsed();
        let message = error.to_string();
        assert!(
            message.contains("pre-scan"),
            "{path}: the decline must come from the up-front pre-scan, got: {message}"
        );
        assert!(
            message.contains("transitive role + sub-property closure"),
            "{path}: unexpected decline reason: {message}"
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "{path}: the pre-scan must decline before any engine work, took {elapsed:?}"
        );
        println!("[fast-decline] {path}: declined in {elapsed:?}");

        // 2. The fallback must answer with the W3C expectation (both fixtures
        //    are `InconsistencyTest` → inconsistent), through the product path
        //    the harness measures.
        let mut reasoner = oxidowl::core::reasoner::Reasoner::new(ReasonerConfig::default())?;
        reasoner.load_ontology(parse_file_auto(path)?)?;
        assert!(
            !reasoner.is_consistent()?,
            "{path}: the traditional fallback must answer inconsistent (W3C expectation)"
        );
    }
    Ok(())
}

/// The two shapes the pre-scan used to miss and the engine used to answer
/// wrongly are now *decided* by both engines — regression pins for the
/// universal-instantiation fixes (`heads::instantiate_universals`).
#[test]
fn universal_instantiation_is_order_independent_and_merge_safe() {
    let before = parse(
        "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(ObjectProperty(:R)) \
         Declaration(NamedIndividual(:a)) \
         SubClassOf(:A ObjectAllValuesFrom(:R :B)) \
         SubClassOf(:A ObjectSomeValuesFrom(:R owl:Thing)) \
         SubClassOf(:B owl:Nothing) ClassAssertion(:A :a)",
    );
    assert_eq!(hyper_verdict(&before), Some(false), "label before the edge");
    assert!(!traditional_verdict(&before), "traditional reference");

    let after = parse(
        "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(ObjectProperty(:R)) \
         Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
         SubClassOf(:A ObjectAllValuesFrom(:R :B)) \
         ClassAssertion(:A :a) ObjectPropertyAssertion(:R :a :b) \
         ClassAssertion(ObjectComplementOf(:B) :b)",
    );
    assert_eq!(hyper_verdict(&after), Some(false), "edge before the label");
    assert!(!traditional_verdict(&after), "traditional reference");
}
