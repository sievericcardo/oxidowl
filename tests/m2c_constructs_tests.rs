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
use oxidowl::core::reasoner::{Reasoner, TableauFactory};
use oxidowl::core::tableau::TableauState;
use oxidowl::core::tableau::hyper::{HyperConfig, HyperResult, HyperTableauEngine};
use oxidowl::ontology::{ClassExpression, Ontology, OntologyFormat};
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

// ─────────────────────────────────────────────────────────────────────────────
// Tracked defect repros — **fixed 2026-12-07 by the traditional-engine owner**
// (`src/core/tableau/executor.rs` for all three, plus the two query-surface
// helpers called out in the second doc; `Tableau::process_axiom` was tried for
// the bottom clash and reverted — see the doc). The `#[ignore]`s are gone and
// the four negative/soundness controls below pin that the new special-casing
// does not over-fire.
// ─────────────────────────────────────────────────────────────────────────────

fn class(name: &str) -> ClassExpression {
    ClassExpression::Class(oxidowl::ontology::Class::new(oxidowl::ontology::IRI::new(
        &format!("http://ex.org/{name}"),
    )))
}

fn named(name: &str) -> oxidowl::ontology::Individual {
    oxidowl::ontology::Individual::named(oxidowl::ontology::IRI::new(&format!(
        "http://ex.org/{name}"
    )))
}

/// **Defect repro — wrong traditional fallback on the declined
/// `∀owl:topObjectProperty` shape.**
///
/// * **Fixture (inline):** `A ⊑ ∀owl:topObjectProperty.C`, `A(a)`, `¬C(b)`.
///   `owl:topObjectProperty` relates *every* pair, so `A(a)` forces `C(y)`
///   for every `y` in the domain — including `b` — contradicting the told
///   `¬C(b)`: the ontology is **logically inconsistent**.
/// * **Exact checks:** (1) `TableauFactory::tableau_builder()
///   .build_for_consistency(...).run()` (the direct traditional tableau the
///   factory's default runner uses); (2) `Reasoner::is_consistent()`; (3) the
///   E17 query gate — on an inconsistent ontology `get_instances` /
///   `get_types` must hard-`Err`, so their `Ok` answers here are themselves
///   the wrong verdict (the wrong `is_consistent == true` short-circuits the
///   gate).
/// * **Expected:** tableau `Unsatisfiable`; `is_consistent == false`;
///   `get_instances(C)` and `get_types(b)` → `Err` containing "Inconsistent".
/// * **Actual (2026-12-07):** tableau `Satisfiable`; `is_consistent ==
///   Ok(true)`; `get_instances(C) == Ok([])`; `get_types(b) == Ok([owl:Thing,
///   ¬C])`.
/// * **Emitted by:** the **traditional** engine —
///   `TableauFactory::create_for_consistency` (default, env unset) →
///   `TraditionalTableauRunner` → `TableauExecutor`. Hyper declines this
///   fixture at both of its guards (label guard: `restriction over
///   ∀owl:topObjectProperty.C`; pre-scan: `no top/bottom role semantics`)
///   and the soundness-first fallback re-asks traditional, which answers the
///   same wrong `consistent` — so the *product* answer is wrong under both
///   engine selections.
/// * **Must change (not editable from this wave):**
///   `src/core/tableau/executor.rs` → `TableauExecutor::apply_all_rule`
///   (~line 1060): it expands `∀R.C` by pushing the filler onto *existing
///   R-successors* (`n.role_successors.get(role_name)`), which for
///   `owl:topObjectProperty` is always empty (no clause ever asserts a top
///   edge). It must special-case the top role — push the filler onto
///   **every** node — and re-trigger when a node is created later (the
///   existing new-edge hook at ~line 1002 only fires on edges of role `R`;
///   top has none). The helpers `is_top_object_property` /
///   `is_bottom_object_property` (executor.rs ~404/424) already exist for
///   the SOME/clash paths — the ALL rule simply does not consult them.
///
/// **Fixed 2026-12-07** by `TableauExecutor::detect_told_bottom_role_facts` —
/// a post-seeding scan at the top of `run()` (traditional-only by
/// construction). Deliberately *not* raised in `Tableau::process_axiom`: that
/// arm is shared with hyper, where a seeding-time clash made the engine answer
/// `Unsatisfiable` instead of declining its `stored role fact` guard.
/// Red-before: `left: Satisfiable, right: Unsatisfiable` for the object twin.
#[test]
fn top_object_property_fallback_is_wrong_repro() {
    let onto = parse(
        "Declaration(Class(:A)) Declaration(Class(:C)) Declaration(NamedIndividual(:a)) \
         Declaration(NamedIndividual(:b)) \
         SubClassOf(:A ObjectAllValuesFrom(owl:topObjectProperty :C)) \
         ClassAssertion(:A :a) ClassAssertion(ObjectComplementOf(:C) :b)",
    );

    // Hyper's own verdict must stay a decline (never a confident answer).
    match HyperTableauEngine::check_consistency(&onto).expect("hyper run") {
        HyperResult::Unknown(reason) => assert!(
            reason.contains("top/bottom role semantics"),
            "hyper must decline this shape, got: {reason}"
        ),
        other => panic!("hyper must decline (never answer) this shape, got {other:?}"),
    }

    // (1) Direct traditional tableau: must be Unsatisfiable.
    let factory = TableauFactory::new(ReasonerConfig::default()).expect("factory");
    let mut tableau = factory
        .tableau_builder()
        .build_for_consistency(&onto)
        .expect("traditional builder");
    assert_eq!(
        tableau.run().expect("traditional run"),
        TableauState::Unsatisfiable,
        "DEFECT: top relates every pair, so C(b) is forced and ¬C(b) clashes — \
         the traditional tableau must answer Unsatisfiable"
    );

    // (2)+(3) Product surface: consistency must be false, which then makes the
    // E17 gate fire for the query readers.
    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner");
    reasoner.load_ontology(onto).expect("load");
    assert!(
        !reasoner.is_consistent().expect("is_consistent"),
        "DEFECT: Reasoner::is_consistent must report this ontology inconsistent"
    );
    let instances = reasoner.get_instances(&class("C"), false);
    assert!(
        instances.is_err(),
        "DEFECT: get_instances must hard-Err on an inconsistent ontology (E17 gate), got {instances:?}"
    );
    let types = reasoner.get_types(&named("b"), false);
    assert!(
        types.is_err(),
        "DEFECT: get_types must hard-Err on an inconsistent ontology (E17 gate), got {types:?}"
    );
}

/// **Defect repro — the same `∀owl:topObjectProperty` shape mis-answers the
/// query surface on a *consistent* ontology** (no gate inheritance here: the
/// ontology really is consistent, so every reader answers directly).
///
/// * **Fixture (inline):** `A ⊑ ∀owl:topObjectProperty.C`, `A(a)`, `b`
///   declared and unrelated.
/// * **Exact checks:** `Reasoner::is_consistent`, `get_types(b, direct =
///   false)`, `is_instance_of(b, C)`, `get_instances(C, direct = false)`.
/// * **Expected:** consistent (control); `C ∈ get_types(b)` and
///   `is_instance_of(b, C) == true` (top relates `a` to every individual, so
///   `C` holds of `b` and of `a`); `get_instances(C)` contains both `a` and
///   `b`.
/// * **Actual (2026-12-07):** consistent ✓; `get_types(b) == [owl:Thing]`
///   (C missing); `is_instance_of(b, C) == false`; `get_instances(C) == []`.
/// * **Emitted by / must change:** same as
///   [`top_object_property_fallback_is_wrong_repro`] —
///   `src/core/tableau/executor.rs::TableauExecutor::apply_all_rule`.
///
/// **Fixed 2026-12-07.** `is_instance_of` / `get_instances` consult the
/// tableau, so the `executor.rs` fix alone turned them green; `get_types`
/// filters its bounded candidate set through the *structural*
/// `check_instance_with_datatype_reasoning` (no tableau fallback), which for
/// this shape needed two more lines elsewhere: the top-universal **candidate
/// arm** in `Reasoner::derived_type_candidates` and **Strategy 8**
/// (`told_top_universal_type`) in `classification.rs` — both documented in
/// `wiki/backend/oxidowl-top-bottom-role-fixes.md`. Red-before: `get_types(b)
/// == [owl:Thing]` with `C` missing.
#[test]
fn top_object_property_forall_entailment_missed_repro() {
    let onto = parse(
        "Declaration(Class(:A)) Declaration(Class(:C)) Declaration(NamedIndividual(:a)) \
         Declaration(NamedIndividual(:b)) \
         SubClassOf(:A ObjectAllValuesFrom(owl:topObjectProperty :C)) ClassAssertion(:A :a)",
    );
    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner");
    reasoner.load_ontology(onto).expect("load");

    // Control: the ontology is genuinely consistent.
    assert!(
        reasoner.is_consistent().expect("is_consistent"),
        "control: this fixture is consistent"
    );

    let types = reasoner
        .get_types(&named("b"), false)
        .expect("get_types(b)");
    assert!(
        types.iter().any(|t| *t == class("C")),
        "DEFECT: top relates a to b, so C(b) is entailed — get_types(b) must contain C, got {types:?}"
    );
    assert!(
        reasoner
            .is_instance_of(&named("b"), &class("C"))
            .expect("is_instance_of"),
        "DEFECT: is_instance_of(b, C) must be true (C(b) is entailed)"
    );
    let instances: Vec<String> = reasoner
        .get_instances(&class("C"), false)
        .expect("get_instances(C)")
        .iter()
        .map(ToString::to_string)
        .collect();
    assert!(
        instances.iter().any(|i| i.ends_with("/a")) && instances.iter().any(|i| i.ends_with("/b")),
        "DEFECT: get_instances(C) must contain a and b, got {instances:?}"
    );
}

/// **Defect repro — a told `owl:bottomObjectProperty` edge is a real
/// inconsistency both engines answer `consistent`.**
///
/// * **Fixture (inline):** `bottom(a, b)` (and the data twin
///   `bottomDataProperty(a, "1"^^xsd:string)`).
/// * **Exact checks:** direct traditional tableau run; `Reasoner::
///   is_consistent()`; hyper's own verdict.
/// * **Expected:** `bottom^I = ∅` per the OWL 2 direct semantics, so the
///   asserted pair is false in *every* interpretation → **inconsistent**
///   (both fixtures); `bottomDataProperty^I = ∅` likewise.
/// * **Actual (2026-12-07):** traditional tableau `Satisfiable`,
///   `Reasoner::is_consistent() == Ok(true)` — **wrong** for both fixtures.
/// * **Emitted by:** the **traditional** engine (default factory path).
///   Hyper's direct path *declines* both (store-fact guard:
///   `stored role fact` / `stored data fact`) and the product pre-scan
///   declines the assertion axioms (`no top/bottom role semantics` /
///   `no top/bottom data-property semantics`) — so the wrong verdict reaches
///   the user only through the soundness-first **fallback**.
/// * **Must change (not editable from this wave):**
///   `src/core/tableau/mod.rs` → `Tableau::process_axiom`, the
///   `Axiom::ObjectPropertyAssertion` arm (~line 2247) and the
///   `Axiom::DataPropertyAssertion` arm (~line 2377): adding the edge/value
///   never checks the role against `owl:bottomObjectProperty` /
///   `owl:bottomDataProperty` — it must raise a clash there (the sibling
///   restriction-label checks already exist in
///   `src/core/tableau/executor.rs::node_concept_clash` ~line 6455 for
///   `∃bottom`/`≥n bottom`/has-value-bottom — the *told edge* path has no
///   equivalent); alternatively `TableauExecutor::detect_clashes`
///   (executor.rs ~line 6669) can scan for a bottom-role edge/bottom-data
///   fact after seeding.
///
/// Ignored: asserts the correct verdicts, so it fails until that fix lands.
#[test]
fn bottom_object_property_told_edge_is_wrong_repro() {
    // ── object twin ────────────────────────────────────────────────────────
    let onto = parse(
        "Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
         ObjectPropertyAssertion(owl:bottomObjectProperty :a :b)",
    );

    // Hyper must decline (never answer) — the store-fact guard.
    match HyperTableauEngine::check_consistency(&onto).expect("hyper run") {
        HyperResult::Unknown(reason) => assert!(
            reason.contains("stored role fact"),
            "hyper must decline the stored bottom edge, got: {reason}"
        ),
        other => panic!("hyper must decline the stored bottom edge, got {other:?}"),
    }

    let factory = TableauFactory::new(ReasonerConfig::default()).expect("factory");
    let mut tableau = factory
        .tableau_builder()
        .build_for_consistency(&onto)
        .expect("traditional builder");
    assert_eq!(
        tableau.run().expect("traditional run"),
        TableauState::Unsatisfiable,
        "DEFECT: owl:bottomObjectProperty relates no pair — a told edge is \
         unsatisfiable in every interpretation"
    );
    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner");
    reasoner
        .load_ontology(parse(
            "Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
                 ObjectPropertyAssertion(owl:bottomObjectProperty :a :b)",
        ))
        .expect("load");
    assert!(
        !reasoner.is_consistent().expect("is_consistent"),
        "DEFECT: Reasoner::is_consistent must report a told bottom edge inconsistent"
    );

    // ── data twin (same defect class, same fallback path) ─────────────────
    let data_onto = parse(
        "Declaration(NamedIndividual(:a)) \
         DataPropertyAssertion(owl:bottomDataProperty :a \"1\"^^xsd:string)",
    );
    match HyperTableauEngine::check_consistency(&data_onto).expect("hyper run") {
        HyperResult::Unknown(reason) => assert!(
            reason.contains("stored data fact"),
            "hyper must decline the stored bottom data fact, got: {reason}"
        ),
        other => panic!("hyper must decline the stored bottom data fact, got {other:?}"),
    }
    let mut data_tableau = factory
        .tableau_builder()
        .build_for_consistency(&data_onto)
        .expect("traditional builder");
    assert_eq!(
        data_tableau.run().expect("traditional run"),
        TableauState::Unsatisfiable,
        "DEFECT: owl:bottomDataProperty relates no value — a told value is \
         unsatisfiable in every interpretation"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// Controls: the top/bottom special-casing must not over-fire
// ─────────────────────────────────────────────────────────────────────────────

/// Negative control for fix 1 (`apply_all_rule`'s top-role branch + the
/// completion sweep): the special case must fire for **`owl:topObjectProperty`
/// only**. A plain `∀R.C` still reaches *existing `R`-successors* — with no
/// `R`-edge nobody is in `C`, neither the queried `b` nor `A`'s own instance
/// `a` — so every reader must keep answering "no".
#[test]
fn top_object_property_universal_does_not_leak_to_a_plain_role() -> Result<()> {
    let onto = parse(
        "Declaration(Class(:A)) Declaration(Class(:C)) Declaration(NamedIndividual(:a)) \
         Declaration(NamedIndividual(:b)) \
         SubClassOf(:A ObjectAllValuesFrom(:R :C)) ClassAssertion(:A :a)",
    );
    assert!(
        traditional(&onto)?,
        "control: a plain ∀R.C with no R-edge is consistent"
    );

    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    reasoner.load_ontology(onto)?;
    assert!(reasoner.is_consistent().expect("is_consistent"));
    for individual in [named("b"), named("a")] {
        assert!(
            !reasoner.is_instance_of(&individual, &class("C"))?,
            "control: ∀R.C must not reach {individual} without an R-edge"
        );
    }
    let types = reasoner.get_types(&named("b"), false)?;
    assert!(
        !types.iter().any(|t| *t == class("C")),
        "control: C must not be a type of b, got {types:?}"
    );
    let instances: Vec<String> = reasoner
        .get_instances(&class("C"), false)?
        .iter()
        .map(ToString::to_string)
        .collect();
    assert!(
        instances.is_empty(),
        "control: ∀R.C with no R-edge must leave C empty, got {instances:?}"
    );
    Ok(())
}

/// Soundness control for fix 1: `A ⊑ ∀owl:topObjectProperty.C` constrains
/// everyone **only when `A` is non-empty** — with no instance of `A` the GCI is
/// vacuous and `C` must not become a type of an unrelated individual. Pins the
/// tableau side (no `∀top` label ⇒ no domain-wide push) *and* Strategy 8's
/// told-non-emptiness requirement in `check_instance_with_datatype_reasoning`.
#[test]
fn top_object_property_universal_needs_a_non_empty_subclass() -> Result<()> {
    let onto = parse(
        "Declaration(Class(:A)) Declaration(Class(:C)) Declaration(NamedIndividual(:b)) \
         SubClassOf(:A ObjectAllValuesFrom(owl:topObjectProperty :C))",
    );
    assert!(
        traditional(&onto)?,
        "control: an empty subclass makes the GCI vacuous — consistent"
    );

    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    reasoner.load_ontology(onto)?;
    assert!(reasoner.is_consistent().expect("is_consistent"));
    assert!(
        !reasoner.is_instance_of(&named("b"), &class("C"))?,
        "control: C(b) is not entailed while A is empty"
    );
    let types = reasoner.get_types(&named("b"), false)?;
    assert!(
        !types.iter().any(|t| *t == class("C")),
        "control: C must not be a type of b while A is empty, got {types:?}"
    );
    Ok(())
}

/// Negative control for fixes 2 and 3 (the told bottom-role clash): the scan
/// keys on the *exact* `owl:bottomObjectProperty` / `owl:bottomDataProperty`
/// IRIs, so a told edge/value on a **plain** role must stay consistent on both
/// the direct tableau and the product surface.
#[test]
fn bottom_role_special_casing_spares_plain_roles() -> Result<()> {
    let object_onto = parse(
        "Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
         ObjectPropertyAssertion(:R :a :b)",
    );
    assert!(
        traditional(&object_onto)?,
        "control: a told edge on a plain object role must stay consistent"
    );
    let mut object_reasoner = Reasoner::new(ReasonerConfig::default())?;
    object_reasoner.load_ontology(object_onto)?;
    assert!(
        object_reasoner.is_consistent().expect("is_consistent"),
        "control: a told edge on a plain object role must stay consistent"
    );

    let data_onto = parse(
        "Declaration(NamedIndividual(:a)) \
         DataPropertyAssertion(:P :a \"1\"^^xsd:string)",
    );
    assert!(
        traditional(&data_onto)?,
        "control: a told value on a plain data role must stay consistent"
    );
    let mut data_reasoner = Reasoner::new(ReasonerConfig::default())?;
    data_reasoner.load_ontology(data_onto)?;
    assert!(
        data_reasoner.is_consistent().expect("is_consistent"),
        "control: a told value on a plain data role must stay consistent"
    );
    Ok(())
}

/// The two existential controls the top/bottom special-casing must leave
/// untouched (W3C `New-Feature-TopObjectProperty-001` /
/// `New-Feature-BottomObjectProperty-001`): `∃owl:topObjectProperty.⊤` is
/// satisfiable because top relates every pair of the non-empty domain, while
/// `∃owl:bottomObjectProperty.⊤` is unsatisfiable because bottom relates none.
#[test]
fn top_and_bottom_existential_controls_keep_their_verdicts() -> Result<()> {
    let top = parse(
        "Declaration(NamedIndividual(:a)) \
         ClassAssertion(ObjectSomeValuesFrom(owl:topObjectProperty owl:Thing) :a)",
    );
    assert!(
        traditional(&top)?,
        "control: ∃owl:topObjectProperty.⊤ must stay consistent"
    );

    let bottom = parse(
        "Declaration(NamedIndividual(:a)) \
         ClassAssertion(ObjectSomeValuesFrom(owl:bottomObjectProperty owl:Thing) :a)",
    );
    assert!(
        !traditional(&bottom)?,
        "control: ∃owl:bottomObjectProperty.⊤ must stay inconsistent"
    );
    Ok(())
}
