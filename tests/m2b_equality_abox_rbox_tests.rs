//! **M2b residuals** — equality-disjunction heads, full ABox (negative
//! facts + `HasKey`) and RBox clause atoms, as *scenarios* (the per-construct
//! table rows live in `hypertableau_fragment_table_tests.rs`).
//!
//! Every test asserts the written logical expectation against **both**
//! engines through the production constructors, and documents the known
//! traditional divergences instead of asserting them away (the traditional
//! engine applies a unique-name assumption on equality-disjunction shapes and
//! under-derives complex-filler counting).
//!
//! The file also carries the tracked repro for the latent
//! `merge_nodes_trail` defect (see
//! [`latent_merge_nodes_trail_debug_assert_repro`]).

use oxidowl::Result;
use oxidowl::config::ReasonerConfig;
use oxidowl::core::reasoner::TableauFactory;
use oxidowl::core::tableau::TableauState;
use oxidowl::core::tableau::hyper::{HyperConfig, HyperResult, HyperTableauEngine};
use oxidowl::ontology::{Ontology, OntologyFormat};
use oxidowl::parsers::parse_str;

const HDR: &str = "Prefix(:=<http://ex.org/>) \
                   Prefix(owl:=<http://www.w3.org/2002/07/owl#>) \
                   Prefix(xsd:=<http://www.w3.org/2001/XMLSchema#>) \
                   Ontology(<http://ex.org/m2b>\n";

fn parse(body: &str) -> Ontology {
    parse_str(&format!("{HDR}{body}\n)"), OntologyFormat::Functional)
        .unwrap_or_else(|e| panic!("OFN parse failed for {body:?}: {e}"))
}

/// The direct-engine verdict (`Some(true)` consistent / `Some(false)`
/// inconsistent / `None` declined) plus the reason for a decline.
fn direct(onto: &Ontology) -> Result<(Option<bool>, Option<String>)> {
    Ok(match HyperTableauEngine::check_consistency(onto)? {
        HyperResult::Satisfiable(_) => (Some(true), None),
        HyperResult::Unsatisfiable => (Some(false), None),
        HyperResult::Unknown(reason) => (None, Some(reason)),
    })
}

fn traditional(onto: &Ontology) -> Result<bool> {
    let factory = TableauFactory::new(ReasonerConfig::default())?;
    let mut tableau = factory.tableau_builder().build_for_consistency(onto)?;
    Ok(tableau.run()? == TableauState::Satisfiable)
}

/// Hyper must **decide** `expect`; the traditional verdict is reported
/// against `expect_trad` (a divergence is printed, not asserted away).
fn assert_decided(onto: &Ontology, expect: bool, expect_trad: bool, id: &str) -> Result<()> {
    let (verdict, reason) = direct(onto)?;
    assert_eq!(
        verdict,
        Some(expect),
        "[{id}] hyper must decide the written expectation, got {verdict:?} ({})",
        reason.unwrap_or_default()
    );
    let factory = TableauFactory::new(ReasonerConfig::default())?;
    let mut runner = factory.create_for_consistency_hyper(onto)?;
    assert_eq!(runner.engine_name(), "hyper", "[{id}] runner must be hyper");
    let state = runner.run()?;
    assert_eq!(
        state == TableauState::Satisfiable,
        expect,
        "[{id}] product runner verdict"
    );
    let trad = traditional(onto)?;
    if trad != expect_trad {
        panic!("[{id}] traditional diverged from its documented value");
    }
    if trad != expect {
        println!("[{id}] DIVERGENCE traditional={trad} expectation={expect} (documented)");
    }
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────────
// Equality-disjunction heads (E22 `≤n`/`=n` family)
// ─────────────────────────────────────────────────────────────────────────────

/// `≤1` with three successors and **no** provable inequalities: the pairwise
/// merge search must collapse them (k = 3 < the documented 496-pair cap).
#[test]
fn equality_disjunction_three_successors_merge_to_consistency() -> Result<()> {
    let onto = parse(
        "Declaration(Class(:A)) Declaration(ObjectProperty(:R)) \
         Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:x)) \
         Declaration(NamedIndividual(:y)) Declaration(NamedIndividual(:z)) \
         SubClassOf(:A ObjectMaxCardinality(1 :R owl:Thing)) ClassAssertion(:A :a) \
         ObjectPropertyAssertion(:R :a :x) ObjectPropertyAssertion(:R :a :y) \
         ObjectPropertyAssertion(:R :a :z)",
    );
    assert_decided(&onto, true, false, "le_one_three_merges")
}

/// The equality-disjunction merge is reached **only after backtracking**: the
/// first union alternative (`B`) clashes through its own GCI, the run rewinds
/// and the surviving alternative (`C`) carries the `≤1` merge. A run that did
/// not backtrack would answer `inconsistent`; a run that dropped the merge
/// would answer `inconsistent` too.
///
/// `B`'s emptiness is expressed as `B ⊑ D ⊓ ¬D` (not `B ⊑ owl:Nothing`) so
/// the E25 provably-empty filter keeps it as a genuine alternative.
#[test]
fn equality_disjunction_merge_reached_only_after_backtracking() -> Result<()> {
    let onto = parse(
        "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(Class(:C)) \
         Declaration(Class(:D)) Declaration(ObjectProperty(:R)) \
         Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:x)) \
         Declaration(NamedIndividual(:y)) \
         SubClassOf(:A ObjectUnionOf(:B :C)) \
         SubClassOf(:B ObjectIntersectionOf(:D ObjectComplementOf(:D))) \
         SubClassOf(:C ObjectMaxCardinality(1 :R owl:Thing)) \
         ClassAssertion(:A :a) ObjectPropertyAssertion(:R :a :x) \
         ObjectPropertyAssertion(:R :a :y)",
    );
    assert_decided(&onto, true, false, "merge_after_backtrack")
}

/// `≤1` with four pairwise-distinct successors is a real clash (the merge
/// search must not merge known-distinct nodes).
#[test]
fn equality_disjunction_four_distinct_successors_clash() -> Result<()> {
    let onto = parse(
        "Declaration(Class(:A)) Declaration(ObjectProperty(:R)) \
         Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:w)) \
         Declaration(NamedIndividual(:x)) Declaration(NamedIndividual(:y)) \
         Declaration(NamedIndividual(:z)) \
         SubClassOf(:A ObjectMaxCardinality(1 :R owl:Thing)) ClassAssertion(:A :a) \
         ObjectPropertyAssertion(:R :a :w) ObjectPropertyAssertion(:R :a :x) \
         ObjectPropertyAssertion(:R :a :y) ObjectPropertyAssertion(:R :a :z) \
         DifferentIndividuals(:w :x) DifferentIndividuals(:w :y) \
         DifferentIndividuals(:w :z) DifferentIndividuals(:x :y) \
         DifferentIndividuals(:x :z) DifferentIndividuals(:y :z)",
    );
    assert_decided(&onto, false, false, "le_one_four_distinct")
}

// ─────────────────────────────────────────────────────────────────────────────
// Full ABox: negative facts + HasKey
// ─────────────────────────────────────────────────────────────────────────────

/// `HasKey(A, R)` with two A-instances sharing one key value: they must be
/// the same individual, which the declared inequality contradicts.
#[test]
fn haskey_shared_value_clashes_with_declared_inequality() -> Result<()> {
    let onto = parse(
        "Declaration(Class(:A)) Declaration(ObjectProperty(:R)) \
         Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
         Declaration(NamedIndividual(:v)) HasKey(:A (:R)) ClassAssertion(:A :a) \
         ClassAssertion(:A :b) ObjectPropertyAssertion(:R :a :v) \
         ObjectPropertyAssertion(:R :b :v) DifferentIndividuals(:a :b)",
    );
    assert_decided(&onto, false, false, "haskey_shared_value")
}

/// Control: distinct key values keep the instances apart.
#[test]
fn haskey_distinct_values_control_is_consistent() -> Result<()> {
    let onto = parse(
        "Declaration(Class(:A)) Declaration(ObjectProperty(:R)) \
         Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
         Declaration(NamedIndividual(:v1)) Declaration(NamedIndividual(:v2)) \
         HasKey(:A (:R)) ClassAssertion(:A :a) ClassAssertion(:A :b) \
         ObjectPropertyAssertion(:R :a :v1) ObjectPropertyAssertion(:R :b :v2) \
         DifferentIndividuals(:a :b) DifferentIndividuals(:v1 :v2)",
    );
    assert_decided(&onto, true, true, "haskey_distinct_values")
}

/// A negative *data* property assertion clashes with the told value.
#[test]
fn negative_data_property_assertion_clashes_with_told_value() -> Result<()> {
    let onto = parse(
        "Declaration(DataProperty(:P)) Declaration(NamedIndividual(:a)) \
         DataPropertyAssertion(:P :a \"1\"^^xsd:int) \
         NegativeDataPropertyAssertion(:P :a \"1\"^^xsd:int)",
    );
    assert_decided(&onto, false, false, "negative_data_property")
}

/// Negative class fact through an equivalence: `¬B(a)` + `A ≡ B` + `A(a)`.
#[test]
fn negative_class_fact_through_equivalence_clashes() -> Result<()> {
    let onto = parse(
        "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(NamedIndividual(:a)) \
         EquivalentClasses(:A :B) ClassAssertion(:A :a) \
         ClassAssertion(ObjectComplementOf(:B) :a)",
    );
    assert_decided(&onto, false, false, "negative_fact_equivalence")
}

// ─────────────────────────────────────────────────────────────────────────────
// RBox clause atoms (interactions)
// ─────────────────────────────────────────────────────────────────────────────

/// Sub-property + symmetry + transitivity in one run: `S ⊑ R`, `R` symmetric
/// and transitive, told `S(a,b)` and `S(b,c)` must derive `R(a,c)`, which the
/// negative assertion contradicts.
#[test]
fn rbox_characteristic_interaction_derives_the_missing_edge() -> Result<()> {
    let onto = parse(
        "Declaration(ObjectProperty(:R)) Declaration(ObjectProperty(:S)) \
         Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
         Declaration(NamedIndividual(:c)) SubObjectPropertyOf(:S :R) \
         SymmetricObjectProperty(:R) TransitiveObjectProperty(:R) \
         ObjectPropertyAssertion(:S :a :b) ObjectPropertyAssertion(:S :b :c) \
         NegativeObjectPropertyAssertion(:R :a :c)",
    );
    assert_decided(&onto, false, false, "rbox_interaction")
}

/// Domain + range + inverse in one run: `R(a,b)` forces `D(a)` and `E(b)`,
/// the negated type assertions contradict them.
#[test]
fn rbox_domain_range_inverse_interaction() -> Result<()> {
    let onto = parse(
        "Declaration(Class(:D)) Declaration(Class(:E)) Declaration(ObjectProperty(:R)) \
         Declaration(ObjectProperty(:S)) Declaration(NamedIndividual(:a)) \
         Declaration(NamedIndividual(:b)) ObjectPropertyDomain(:R :D) \
         ObjectPropertyRange(:R :E) InverseObjectProperties(:R :S) \
         ObjectPropertyAssertion(:R :a :b) \
         ClassAssertion(ObjectComplementOf(:D) :a) \
         ClassAssertion(ObjectComplementOf(:E) :b) \
         NegativeObjectPropertyAssertion(:S :b :a)",
    );
    assert_decided(&onto, false, false, "rbox_domain_range_inverse")
}

/// Disjoint data properties: one told value on both must clash.
#[test]
fn rbox_disjoint_data_properties_clash() -> Result<()> {
    let onto = parse(
        "Declaration(DataProperty(:P)) Declaration(DataProperty(:Q)) \
         Declaration(NamedIndividual(:a)) DisjointDataProperties(:P :Q) \
         DataPropertyAssertion(:P :a \"1\"^^xsd:int) \
         DataPropertyAssertion(:Q :a \"1\"^^xsd:int)",
    );
    assert_decided(&onto, false, false, "disjoint_data_properties")
}

// ─────────────────────────────────────────────────────────────────────────────
// Latent defect regression (un-ignored: the executor fix landed 2026-12-07)
// ─────────────────────────────────────────────────────────────────────────────

/// **Latent `merge_nodes_trail` defect, present in `HEAD` (2026-12-07), on the
/// hyper direct path — NOT introduced by the M2b/M2c wave. Fixed in
/// `src/core/tableau/executor.rs` (this wave); this test is the standing
/// regression and is no longer `#[ignore]`d.**
///
/// * **Symptom (debug only):**
///   `panicked at src/core/tableau/executor.rs: merge_nodes_trail:
///   dirty_nodes growth does not match the copied label (left: 1, right: 0)`
///   — reached from `hyper/heads.rs::merge_nodes` while running the direct
///   engine over `tests/fixtures/w3c/WebOnt-description-logic-615_premise.rdf`
///   (one of the 14 data-cardinality timeout-family fixtures the product
///   pre-scan declines, so only the *direct* API reaches it).
/// * **Reproduced on pristine `HEAD`** (worktree, zero uncommitted changes)
///   ⇒ case (b): a genuine latent defect that hyper merely exposes.
/// * **Exact invariant** (`executor.rs`, `merge_nodes_inner`, per copied
///   label): `dirty_pushes (capped at 1) == usize::from(added.contains
///   (&concept))` — "a merge copy pushes exactly one dirty entry — the
///   explicit insert".
/// * **Violation mechanism:** `Tableau::add_concept_to_node` runs
///   `unfold_named_superclasses` **unconditionally** (not gated on
///   `was_new`). When the copied `ConceptLabel::Complex(Class(X))` is already
///   on the target (hyper inserts labels through the *no-queue* trail path,
///   which never unfolds) while `forward_unfold_gate(target)` holds (hyper:
///   nominal target) and the unfold inserts a *new* superclass label, that
///   `seed_concept` pushes the iteration's only dirty entry — kept by the
///   `truncate(+1)` — while `added.contains(&concept)` is false ⇒ `1 != 0`.
/// * **Release impact:** the `debug_assert_eq!` compiles out, but the journal
///   pairing then silently mismatches (the surviving push is journaled with
///   `dirty_pushed: false` for every label of `added`), so an undo leaves a
///   stale `dirty_nodes` entry — the R7 assert-vs-release class.
/// * **Fix applied (`src/core/tableau/executor.rs`, `merge_nodes_inner`):**
///   the copy loop now decides the surviving pushes *after* diffing the label
///   set — `let concept_added = added.contains(&concept)`; keep the
///   `truncate(+1)` **only when `concept_added`** (the first push is the
///   explicit insert's), otherwise `truncate(dirty_len_before)` drops **every**
///   push of the iteration, because none belongs to `concept` and every label
///   of `added` is already journaled with `dirty_pushed: false`. The invariant
///   then holds as `1 == 1` / `0 == 0` by construction (the explicit insert is
///   the only push that can carry `concept`, and it fires iff `concept` was
///   new), and the release-side journal/undo pairing is exact — no stale
///   `dirty_nodes` entry after an undo. **Not** done: gating
///   `unfold_named_superclasses` on `was_new` (rejected — that changes
///   derivation semantics, not bookkeeping).
/// * **Red-before → green-after (this test):** unfixed debug build panicked at
///   `executor.rs:1822` with `left: 1, right: 0` (FAILED, 1.39 s); with the
///   fix it is green in **debug** and in **release**, alongside
///   `hypertableau_trail_property_tests` 31/0 (debug) and 21/0 (release).
///
/// **Verdict unchanged:** the fix only truncates *redundant* dirty marks —
/// `record_merged_node_clash` below re-scans the survivor's label set, and the
/// traditional (non-journaled) merge path is untouched (`trail.is_none()`).
#[test]
fn latent_merge_nodes_trail_debug_assert_repro() -> Result<()> {
    let onto = parse_file("tests/fixtures/w3c/WebOnt-description-logic-615_premise.rdf")?;
    // Debug: used to panic at the executor assert; release: the journal
    // pairing is now exact instead of silently off.
    //
    // Bounded at 8 s (the fixture is one of the data-cardinality *timeout*
    // family — the engine cannot decide it, only survive it): the original
    // red run panicked well inside this bound, so the merge path that carried
    // the defect is still exercised, while the suite no longer pays the
    // default 60 s budget on every gate run.
    let mut config = HyperConfig::default();
    config.timeout = Some(std::time::Duration::from_secs(8));
    let _ = HyperTableauEngine::check_consistency_with(&onto, config)?;
    Ok(())
}

fn parse_file(path: &str) -> Result<Ontology> {
    oxidowl::parsers::parse_file_auto(path)
}
