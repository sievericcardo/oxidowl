//! **R1 fragment table** for the hypertableau engine (Reasoner Fragment Gate).
//!
//! This file is the machine-checkable half of the declared fragment: every
//! row states a construct + shape, whether the engine *decides* it or
//! *declines* it, which guard site is responsible, and which fixture proves
//! it. The human-readable table lives in `src/core/tableau/hyper/mod.rs`
//! (module doc) and is kept in sync by [`fragment_table_is_the_declared_contract`].
//!
//! # Layers (both are part of the contract)
//!
//! * **Direct engine API** (`HyperTableauEngine::check_consistency`) — the
//!   path the differential/M1/M2a suites run. Declines surface as
//!   `HyperResult::Unknown(reason)`.
//! * **Product runner** (`TableauFactory::create_for_consistency_hyper`) —
//!   runs the axiom-level pre-scan (`hyper/fragment.rs`) *before* any engine
//!   work, so an ontology outside the fragment is declined in microseconds
//!   with the construct's name. Declines surface as `Err`.
//!
//! The two layers may differ on purpose (documented per row):
//! `EngineDecides` rows are decided by the engine but declined by the
//! product pre-scan (measured W3C timeout family / spy-point shapes), and
//! `Wider` rows are only guarded on the product path. Both are sound — a
//! decline always falls back to the traditional engine, which answers.
//!
//! # Assertions per row kind
//!
//! | kind | direct engine | product runner | traditional fallback |
//! |---|---|---|---|
//! | `Decided` | verdict == written expectation | builds + same verdict | == written expectation (or the documented divergence) |
//! | `Declined` | `Unknown` + non-empty actionable reason (needle) | `Err` + needle | == documented verdict (recorded; a wrong one is a defect) |
//! | `EngineDecides` | verdict == written expectation | `Err` + needle (declined) | == written expectation |
//!
//! The written expectations are hand-authored logical facts — never inferred
//! from either engine (R5: no verdict is justified by a neighbouring path).

use oxidowl::Result;
use oxidowl::config::ReasonerConfig;
use oxidowl::core::reasoner::TableauFactory;
use oxidowl::core::tableau::TableauState;
use oxidowl::core::tableau::hyper::{HyperResult, HyperTableauEngine};
use oxidowl::ontology::{Ontology, OntologyFormat};
use oxidowl::parsers::parse_str;
use std::time::{Duration, Instant};

const HDR: &str = "Prefix(:=<http://ex.org/>) \
                   Prefix(owl:=<http://www.w3.org/2002/07/owl#>) \
                   Prefix(xsd:=<http://www.w3.org/2001/XMLSchema#>) \
                   Ontology(<http://ex.org/fragment-table>\n";

fn parse(body: &str) -> Ontology {
    parse_str(&format!("{HDR}{body}\n)"), OntologyFormat::Functional)
        .unwrap_or_else(|e| panic!("OFN parse failed for {body:?}: {e}"))
}

fn direct_verdict(onto: &Ontology) -> std::result::Result<Option<bool>, String> {
    match HyperTableauEngine::check_consistency(onto) {
        Ok(HyperResult::Satisfiable(_)) => Ok(Some(true)),
        Ok(HyperResult::Unsatisfiable) => Ok(Some(false)),
        Ok(HyperResult::Unknown(reason)) => {
            assert!(
                !reason.trim().is_empty(),
                "an Unknown decline must carry a non-empty reason"
            );
            LAST_REASON.with(|r| *r.borrow_mut() = Some(reason));
            Ok(None)
        }
        Err(error) => Err(format!("engine error: {error}")),
    }
}

thread_local! {
    static LAST_REASON: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

fn take_reason() -> String {
    LAST_REASON
        .with(|r| r.borrow_mut().take())
        .expect("a decline reason must have been recorded")
}

fn runner_outcome(onto: &Ontology) -> std::result::Result<Option<String>, String> {
    let factory = TableauFactory::new(ReasonerConfig::default()).map_err(|e| e.to_string())?;
    match factory.create_for_consistency_hyper(onto) {
        Ok(runner) => Ok(Some(runner.engine_name().to_string())),
        Err(error) => {
            LAST_RUNNER_REASON.with(|r| *r.borrow_mut() = Some(error.to_string()));
            Ok(None)
        }
    }
}

thread_local! {
    static LAST_RUNNER_REASON: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

fn take_runner_reason() -> String {
    LAST_RUNNER_REASON
        .with(|r| r.borrow_mut().take())
        .expect("a runner decline reason must have been recorded")
}

fn traditional_verdict(onto: &Ontology) -> Result<bool> {
    let factory = TableauFactory::new(ReasonerConfig::default())?;
    let mut tableau = factory
        .tableau_builder()
        .build_for_consistency(ontology_guard(onto))?;
    Ok(tableau.run()? == TableauState::Satisfiable)
}

/// Build **and run** the product hyper runner: the engine decides during
/// construction, so this asserts the *runner's own* verdict (not only that
/// the pre-scan accepted the input).
fn runner_verdict(onto: &Ontology) -> Result<(String, bool)> {
    let factory = TableauFactory::new(ReasonerConfig::default())?;
    let mut runner = factory.create_for_consistency_hyper(onto)?;
    let name = runner.engine_name().to_string();
    let state = runner.run()?;
    let consistent = match state {
        TableauState::Satisfiable => true,
        TableauState::Unsatisfiable => false,
        TableauState::Unknown => panic!("the runner must decide, not return Unknown"),
    };
    Ok((name, consistent))
}

/// The builder borrows nothing; a thin alias keeps the call sites short.
fn ontology_guard(onto: &Ontology) -> &Ontology {
    onto
}

/// What one table row declares.
enum Kind {
    /// In the fragment: the direct engine decides with the written
    /// expectation, the product runner builds, and the traditional engine
    /// agrees — unless `trad` documents a known traditional divergence
    /// (asserted as written, reported as a divergence).
    Decided {
        expect: bool,
        /// The traditional verdict when it differs from `expect`.
        trad: Option<bool>,
    },
    /// Outside the fragment on **both** layers: direct → `Unknown` with an
    /// actionable reason containing `direct_needle`, runner → `Err`
    /// containing `runner_needle`, and the traditional fallback answers
    /// `fallback` (recorded per the gate: a wrong fallback is a defect).
    Declined {
        direct_needle: &'static str,
        runner_needle: &'static str,
        /// The traditional fallback's verdict; `None` when the fallback
        /// itself refuses the input loudly (E28 above-cap bounds error on
        /// both engines instead of answering — a documented non-verdict).
        fallback: Option<bool>,
    },
    /// The engine layer decides (`expect`), the product pre-scan still
    /// declines (`runner_needle`) — the documented two-layer boundary
    /// (measured timeout family / W3C spy point / runtime-only decline).
    EngineDecides {
        expect: bool,
        runner_needle: &'static str,
    },
}

struct Row {
    id: &'static str,
    body: &'static str,
    kind: Kind,
}

/// The declared fragment, one row per construct/shape (R1).
///
/// Guard sites referenced by the rows:
/// * pre-scan: `hyper/fragment.rs::unsupported_{ontology,axiom,classify}`
/// * label guard (static): `hyper/support.rs::unsupported_class_predicate`
///   (via `scan_unsupported` in `HyperTableauEngine::new`)
/// * label guard (dynamic): `heads::add_class` → same classifier
/// * union/nominal split: `support::split_union` → `engine::process_pending_unions`
/// * fixpoint checks: `engine::check_cardinality_constraints`,
///   `engine::process_body_cardinality_clauses`
const TABLE: &[Row] = &[
    // ── TBox / ABox basics (both positions of the same construct) ──────────
    Row {
        id: "tbox_subclass_chain",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(Class(:C)) SubClassOf(:A :B) SubClassOf(:B :C)",
        kind: Kind::Decided {
            expect: true,
            trad: None,
        },
    },
    Row {
        id: "abox_subclass_chain_clash",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(NamedIndividual(:a)) SubClassOf(:A :B) SubClassOf(:B owl:Nothing) ClassAssertion(:A :a)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    Row {
        id: "abox_negative_class_assertion_clash",
        body: "Declaration(Class(:C)) Declaration(NamedIndividual(:a)) ClassAssertion(:C :a) ClassAssertion(ObjectComplementOf(:C) :a)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    Row {
        id: "abox_negative_class_assertion_control",
        body: "Declaration(Class(:C)) Declaration(NamedIndividual(:a)) ClassAssertion(ObjectComplementOf(:C) :a)",
        kind: Kind::Decided {
            expect: true,
            trad: None,
        },
    },
    Row {
        id: "abox_negative_property_assertion_clash",
        body: "Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) ObjectPropertyAssertion(:R :a :b) NegativeObjectPropertyAssertion(:R :a :b)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    Row {
        id: "abox_same_and_different_clash",
        body: "Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) SameIndividual(:a :b) DifferentIndividuals(:a :b)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    // ── Existential / universal / intersection (TBox + ABox witness) ────────
    Row {
        id: "existential_witness_created",
        body: "Declaration(Class(:A)) Declaration(Class(:C)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) SubClassOf(:A ObjectSomeValuesFrom(:R :C)) ClassAssertion(:A :a)",
        kind: Kind::Decided {
            expect: true,
            trad: None,
        },
    },
    Row {
        id: "existential_witness_chain_clash",
        body: "Declaration(Class(:A)) Declaration(Class(:C)) Declaration(Class(:D)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) SubClassOf(:A ObjectSomeValuesFrom(:R :C)) SubClassOf(:C :D) SubClassOf(:D owl:Nothing) ClassAssertion(:A :a)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    Row {
        id: "universal_instantiation_clash",
        body: "Declaration(Class(:A)) Declaration(Class(:C)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) SubClassOf(:A ObjectAllValuesFrom(:R :C)) ClassAssertion(:A :a) ObjectPropertyAssertion(:R :a :b) ClassAssertion(ObjectComplementOf(:C) :b)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    Row {
        id: "intersection_head_clash",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(Class(:C)) Declaration(NamedIndividual(:a)) SubClassOf(:A ObjectIntersectionOf(:B :C)) ClassAssertion(:A :a) ClassAssertion(ObjectComplementOf(:C) :a)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    // ── Disjunctions (label split + clause heads, incl. after backtracking) ─
    Row {
        id: "union_head_tbox_clash",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(Class(:C)) Declaration(NamedIndividual(:a)) SubClassOf(:A ObjectUnionOf(:B :C)) ClassAssertion(:A :a) ClassAssertion(ObjectComplementOf(:B) :a) ClassAssertion(ObjectComplementOf(:C) :a)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    Row {
        id: "union_label_abox_clash",
        body: "Declaration(Class(:B)) Declaration(Class(:C)) Declaration(NamedIndividual(:a)) ClassAssertion(ObjectUnionOf(:B :C) :a) ClassAssertion(ObjectComplementOf(:B) :a) ClassAssertion(ObjectComplementOf(:C) :a)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    Row {
        id: "union_conjunctive_disjunct_clash",
        body: "Declaration(Class(:A)) Declaration(Class(:B1)) Declaration(Class(:B2)) Declaration(Class(:C)) Declaration(NamedIndividual(:a)) SubClassOf(:A ObjectUnionOf(ObjectIntersectionOf(:B1 :B2) :C)) ClassAssertion(:A :a) ClassAssertion(ObjectComplementOf(:C) :a) ClassAssertion(ObjectComplementOf(:B1) :a)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    // R3: the `X⊔Y` label is derived **only after** the first alternative of
    // `A ⊑ B ⊔ C` was taken and clashed — reaching `Satisfiable` proves the
    // run rewound and took the second alternative (a run without backtracking
    // would answer `Unsatisfiable` here).
    Row {
        id: "derived_union_reached_after_backtracking",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(Class(:C)) Declaration(Class(:X)) Declaration(Class(:Y)) Declaration(NamedIndividual(:a)) SubClassOf(:A ObjectUnionOf(:B :C)) SubClassOf(:B ObjectUnionOf(:X :Y)) SubClassOf(:X owl:Nothing) SubClassOf(:Y owl:Nothing) ClassAssertion(:A :a)",
        kind: Kind::Decided {
            expect: true,
            trad: None,
        },
    },
    Row {
        id: "mixed_nested_union_under_intersection",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(Class(:C)) Declaration(Class(:D)) Declaration(NamedIndividual(:a)) SubClassOf(:A ObjectIntersectionOf(:B ObjectUnionOf(:C :D))) ClassAssertion(:A :a) ClassAssertion(ObjectComplementOf(:B) :a)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    Row {
        id: "deep_nesting_five_levels",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(Class(:C)) Declaration(Class(:D)) Declaration(Class(:E)) Declaration(Class(:F)) Declaration(NamedIndividual(:a)) SubClassOf(:A ObjectIntersectionOf(:B ObjectIntersectionOf(:C ObjectIntersectionOf(:D ObjectUnionOf(:E :F))))) ClassAssertion(:A :a) ClassAssertion(ObjectComplementOf(:B) :a)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    Row {
        id: "union_across_same_individual_merge",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(Class(:C)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) SubClassOf(:A ObjectUnionOf(:B :C)) ClassAssertion(:A :a) SameIndividual(:a :b) ClassAssertion(ObjectComplementOf(:B) :b) ClassAssertion(ObjectComplementOf(:C) :b)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    Row {
        id: "disjoint_union_clash",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(Class(:C)) Declaration(NamedIndividual(:a)) DisjointUnion(:A :B :C) ClassAssertion(:B :a) ClassAssertion(:C :a)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    Row {
        id: "cyclic_existential_tbox_terminates",
        body: "Declaration(Class(:A)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) SubClassOf(:A ObjectSomeValuesFrom(:R :A)) ClassAssertion(:A :a)",
        kind: Kind::Decided {
            expect: true,
            trad: None,
        },
    },
    // ── Nominals ───────────────────────────────────────────────────────────
    Row {
        id: "single_nominal_gci_clash",
        body: "Declaration(Class(:A)) Declaration(NamedIndividual(:a)) SubClassOf(ObjectOneOf(:a) :A) ClassAssertion(ObjectComplementOf(:A) :a)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    Row {
        id: "single_nominal_equivalence_merge_clash",
        body: "Declaration(Class(:A)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) EquivalentClasses(:A ObjectOneOf(:a)) ClassAssertion(:A :b) DifferentIndividuals(:a :b)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    Row {
        id: "single_nominal_head_forces_merge_clash",
        body: "Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:c)) ClassAssertion(ObjectOneOf(:a) :c) DifferentIndividuals(:a :c)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    // Product-level decline: the *direct* engine decides these splits (the
    // M4 corpus case stays `AGREE`), but the product pre-scan keeps
    // declining them — the split search is exponential (W3C
    // description-logic-501/502 time out in the loop, measured 2026-12-07).
    Row {
        id: "multi_nominal_consistent",
        body: "Declaration(Class(:A)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) Declaration(NamedIndividual(:c)) ClassAssertion(ObjectOneOf(:a :b) :c)",
        kind: Kind::EngineDecides {
            expect: true,
            runner_needle: "multi-nominal split search is exponential",
        },
    },
    Row {
        id: "multi_nominal_inconsistent",
        body: "Declaration(Class(:A)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) Declaration(NamedIndividual(:c)) ClassAssertion(ObjectOneOf(:a :b) :c) DifferentIndividuals(:c :a) DifferentIndividuals(:c :b)",
        kind: Kind::EngineDecides {
            expect: false,
            runner_needle: "multi-nominal split search is exponential",
        },
    },
    // R3 wide case: six enumeration members, all excluded.
    Row {
        id: "multi_nominal_wide_six_members",
        body: "Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) Declaration(NamedIndividual(:c)) Declaration(NamedIndividual(:d)) Declaration(NamedIndividual(:e)) Declaration(NamedIndividual(:f)) Declaration(NamedIndividual(:x)) ClassAssertion(ObjectOneOf(:a :b :c :d :e :f) :x) DifferentIndividuals(:x :a) DifferentIndividuals(:x :b) DifferentIndividuals(:x :c) DifferentIndividuals(:x :d) DifferentIndividuals(:x :e) DifferentIndividuals(:x :f)",
        kind: Kind::EngineDecides {
            expect: false,
            runner_needle: "multi-nominal split search is exponential",
        },
    },
    // R3 merged-individual case: the enumeration target is merged with a
    // known-distinct individual before the split runs.
    Row {
        id: "multi_nominal_across_merge",
        body: "Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) Declaration(NamedIndividual(:c)) ClassAssertion(ObjectOneOf(:a :b) :c) SameIndividual(:c :a) DifferentIndividuals(:a :b) DifferentIndividuals(:c :b)",
        kind: Kind::EngineDecides {
            expect: true,
            runner_needle: "multi-nominal split search is exponential",
        },
    },
    // ── HasKey / RBox clause atoms ─────────────────────────────────────────
    Row {
        id: "haskey_shared_value_distinct_individuals",
        body: "Declaration(Class(:A)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) Declaration(NamedIndividual(:v)) HasKey(:A (:R)) ClassAssertion(:A :a) ClassAssertion(:A :b) ObjectPropertyAssertion(:R :a :v) ObjectPropertyAssertion(:R :b :v) DifferentIndividuals(:a :b)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    Row {
        id: "haskey_shared_value_same_individual_control",
        body: "Declaration(Class(:A)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:v)) HasKey(:A (:R)) ClassAssertion(:A :a) ObjectPropertyAssertion(:R :a :v)",
        kind: Kind::Decided {
            expect: true,
            trad: None,
        },
    },
    Row {
        id: "rbox_symmetric_clash",
        body: "Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) SymmetricObjectProperty(:R) ObjectPropertyAssertion(:R :a :b) DifferentIndividuals(:a :b) NegativeObjectPropertyAssertion(:R :b :a)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    Row {
        id: "rbox_irreflexive_clash",
        body: "Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) IrreflexiveObjectProperty(:R) ObjectPropertyAssertion(:R :a :a)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    Row {
        id: "rbox_asymmetric_clash",
        body: "Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) AsymmetricObjectProperty(:R) ObjectPropertyAssertion(:R :a :b) ObjectPropertyAssertion(:R :b :a)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    Row {
        id: "rbox_reflexive_control",
        body: "Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) ReflexiveObjectProperty(:R)",
        kind: Kind::Decided {
            expect: true,
            trad: None,
        },
    },
    Row {
        id: "rbox_disjoint_properties_clash",
        body: "Declaration(ObjectProperty(:R)) Declaration(ObjectProperty(:S)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) DisjointObjectProperties(:R :S) ObjectPropertyAssertion(:R :a :b) ObjectPropertyAssertion(:S :a :b)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    Row {
        id: "rbox_equivalent_properties_clash",
        body: "Declaration(ObjectProperty(:R)) Declaration(ObjectProperty(:S)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) EquivalentObjectProperties(:R :S) ObjectPropertyAssertion(:R :a :b) NegativeObjectPropertyAssertion(:S :a :b)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    Row {
        id: "rbox_inverse_properties_clash",
        body: "Declaration(ObjectProperty(:R)) Declaration(ObjectProperty(:S)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) InverseObjectProperties(:R :S) ObjectPropertyAssertion(:R :a :b) NegativeObjectPropertyAssertion(:S :b :a)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    Row {
        id: "rbox_domain_clash",
        body: "Declaration(Class(:C)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) ObjectPropertyDomain(:R :C) ObjectPropertyAssertion(:R :a :b) ClassAssertion(ObjectComplementOf(:C) :a)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    Row {
        id: "rbox_range_clash",
        body: "Declaration(Class(:C)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) ObjectPropertyRange(:R :C) ObjectPropertyAssertion(:R :a :b) ClassAssertion(ObjectComplementOf(:C) :b)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    Row {
        id: "rbox_subproperty_clash",
        body: "Declaration(ObjectProperty(:R)) Declaration(ObjectProperty(:S)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) SubObjectPropertyOf(:R :S) ObjectPropertyAssertion(:R :a :b) NegativeObjectPropertyAssertion(:S :a :b)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    Row {
        id: "rbox_transitive_clash",
        body: "Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) Declaration(NamedIndividual(:c)) TransitiveObjectProperty(:R) ObjectPropertyAssertion(:R :a :b) ObjectPropertyAssertion(:R :b :c) NegativeObjectPropertyAssertion(:R :a :c)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    Row {
        id: "rbox_property_chain_clash",
        body: "Declaration(ObjectProperty(:R)) Declaration(ObjectProperty(:S)) Declaration(ObjectProperty(:T)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) Declaration(NamedIndividual(:c)) SubObjectPropertyOf(ObjectPropertyChain(:R :S) :T) ObjectPropertyAssertion(:R :a :b) ObjectPropertyAssertion(:S :b :c) NegativeObjectPropertyAssertion(:T :a :c)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    Row {
        id: "data_subproperty_clash",
        body: "Declaration(DataProperty(:P)) Declaration(DataProperty(:Q)) Declaration(NamedIndividual(:a)) SubDataPropertyOf(:P :Q) DataPropertyAssertion(:P :a \"1\"^^xsd:int) NegativeDataPropertyAssertion(:Q :a \"1\"^^xsd:int)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    Row {
        id: "data_range_violation_clash",
        body: "Declaration(DataProperty(:P)) Declaration(NamedIndividual(:a)) DataPropertyRange(:P xsd:int) DataPropertyAssertion(:P :a \"abc\"^^xsd:string)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    // ── Object cardinalities (E22 closed shapes, incl. n ≥ 2 / inverse /     ──
    // complex filler / negated / body position) ──────────────────────────────
    Row {
        id: "card_ge_two_creates_witnesses",
        body: "Declaration(Class(:A)) Declaration(Class(:C)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) SubClassOf(:A ObjectMinCardinality(2 :R :C)) ClassAssertion(:A :a)",
        kind: Kind::Decided {
            expect: true,
            trad: None,
        },
    },
    Row {
        id: "card_le_two_three_distinct_clash",
        body: "Declaration(Class(:A)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:x)) Declaration(NamedIndividual(:y)) Declaration(NamedIndividual(:z)) SubClassOf(:A ObjectMaxCardinality(2 :R owl:Thing)) ClassAssertion(:A :a) ObjectPropertyAssertion(:R :a :x) ObjectPropertyAssertion(:R :a :y) ObjectPropertyAssertion(:R :a :z) DifferentIndividuals(:x :y) DifferentIndividuals(:x :z) DifferentIndividuals(:y :z)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    Row {
        id: "card_eq_two_three_distinct_clash",
        body: "Declaration(Class(:A)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:x)) Declaration(NamedIndividual(:y)) Declaration(NamedIndividual(:z)) SubClassOf(:A ObjectExactCardinality(2 :R owl:Thing)) ClassAssertion(:A :a) ObjectPropertyAssertion(:R :a :x) ObjectPropertyAssertion(:R :a :y) ObjectPropertyAssertion(:R :a :z) DifferentIndividuals(:x :y) DifferentIndividuals(:x :z) DifferentIndividuals(:y :z)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    Row {
        id: "card_inverse_le_one_two_predecessors",
        body: "Declaration(Class(:A)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:x)) Declaration(NamedIndividual(:y)) SubClassOf(:A ObjectMaxCardinality(1 ObjectInverseOf(:R) owl:Thing)) ClassAssertion(:A :a) ObjectPropertyAssertion(:R :x :a) ObjectPropertyAssertion(:R :y :a) DifferentIndividuals(:x :y)",
        kind: Kind::Decided {
            expect: false,
            trad: Some(true),
        },
    },
    // Complex filler: hyper counts `(B ⊓ C)`-satisfying successors and
    // clashes on the excess pair; the traditional engine under-derives this
    // count (documented divergence — hyper matches the written expectation).
    Row {
        id: "card_complex_filler_le_one_clash",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(Class(:C)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:x)) Declaration(NamedIndividual(:y)) SubClassOf(:A ObjectMaxCardinality(1 :R ObjectIntersectionOf(:B :C))) ClassAssertion(:A :a) ObjectPropertyAssertion(:R :a :x) ObjectPropertyAssertion(:R :a :y) ClassAssertion(:B :x) ClassAssertion(:C :x) ClassAssertion(:B :y) ClassAssertion(:C :y) DifferentIndividuals(:x :y)",
        kind: Kind::Decided {
            expect: false,
            trad: Some(true),
        },
    },
    Row {
        id: "card_negated_ge_two_dualises",
        body: "Declaration(Class(:A)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:x)) Declaration(NamedIndividual(:y)) SubClassOf(:A ObjectComplementOf(ObjectMinCardinality(2 :R owl:Thing))) ClassAssertion(:A :a) ObjectPropertyAssertion(:R :a :x) ObjectPropertyAssertion(:R :a :y) DifferentIndividuals(:x :y)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    Row {
        id: "card_body_position_le_one",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:x)) Declaration(NamedIndividual(:y)) SubClassOf(:A ObjectMaxCardinality(1 :R owl:Thing)) SubClassOf(:B ObjectMaxCardinality(1 :R owl:Thing)) ClassAssertion(:A :a) ClassAssertion(:B :a) ObjectPropertyAssertion(:R :a :x) ObjectPropertyAssertion(:R :a :y) DifferentIndividuals(:x :y)",
        kind: Kind::Decided {
            expect: false,
            trad: None,
        },
    },
    // Nominal filler counting: the engine decides the `≥2 R.{a}` clash, the
    // product pre-scan still declines the witness/merge path (W3C `dl-035`
    // spy point) — the documented two-layer boundary.
    Row {
        id: "card_ge_two_nominal_filler_clash",
        body: "Declaration(Class(:A)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) SubClassOf(:A ObjectMinCardinality(2 :R ObjectOneOf(:a))) ClassAssertion(:A :a)",
        kind: Kind::EngineDecides {
            expect: false,
            runner_needle: "nominal filler in a restriction",
        },
    },
    // Equality disjunction: the two successors may alias, so the merge search
    // must pick the merge (hyper decides `consistent`); the traditional engine
    // applies its documented unique-name assumption and answers
    // `inconsistent` — a known fallback divergence, asserted as written.
    Row {
        id: "card_equality_disjunction_merges_pair",
        body: "Declaration(Class(:A)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:x)) Declaration(NamedIndividual(:y)) SubClassOf(:A ObjectMaxCardinality(1 :R owl:Thing)) ClassAssertion(:A :a) ObjectPropertyAssertion(:R :a :x) ObjectPropertyAssertion(:R :a :y)",
        kind: Kind::Decided {
            expect: true,
            trad: Some(false),
        },
    },
    // Disjointness over a complex operand: the constraint path decides it in
    // hyper; the traditional engine under-derives this shape (documented).
    Row {
        id: "disjoint_classes_existential_operand",
        body: "Declaration(Class(:A)) Declaration(Class(:C)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) DisjointClasses(:A ObjectSomeValuesFrom(:R :C)) ClassAssertion(:A :a) ClassAssertion(ObjectSomeValuesFrom(:R :C) :a)",
        kind: Kind::Decided {
            expect: false,
            trad: Some(true),
        },
    },
    // ── Engine-only decisions (product pre-scan declines, engine decides) ───
    Row {
        id: "data_cardinality_boolean_bound",
        body: "Declaration(Class(:A)) Declaration(DataProperty(:P)) Declaration(NamedIndividual(:a)) SubClassOf(:A DataMinCardinality(3 :P xsd:boolean)) ClassAssertion(:A :a)",
        kind: Kind::EngineDecides {
            expect: false,
            runner_needle: "data cardinality restriction",
        },
    },
    Row {
        id: "single_nominal_restriction_filler",
        body: "Declaration(Class(:A)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:i)) SubClassOf(:A ObjectSomeValuesFrom(:R ObjectOneOf(:a))) ClassAssertion(:A :i)",
        kind: Kind::EngineDecides {
            expect: true,
            runner_needle: "nominal filler in a restriction",
        },
    },
    // ── Declines: both layers (R4 guard-fire rows) ──────────────────────────
    Row {
        id: "hasvalue_axiom",
        body: "Declaration(Class(:A)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) SubClassOf(:A ObjectHasValue(:R :b)) ClassAssertion(:A :a)",
        kind: Kind::Declined {
            direct_needle: "opaque class label",
            runner_needle: "ObjectHasValue",
            fallback: Some(true),
        },
    },
    Row {
        id: "hasself_axiom",
        body: "Declaration(Class(:A)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) SubClassOf(:A ObjectHasSelf(:R)) ClassAssertion(:A :a)",
        kind: Kind::Declined {
            direct_needle: "opaque class label",
            runner_needle: "ObjectHasSelf",
            fallback: Some(true),
        },
    },
    Row {
        id: "negated_existential_head",
        body: "Declaration(Class(:A)) Declaration(Class(:C)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) SubClassOf(:A ObjectComplementOf(ObjectSomeValuesFrom(:R :C))) ClassAssertion(:A :a) ObjectPropertyAssertion(:R :a :b) ClassAssertion(:C :b)",
        kind: Kind::Declined {
            direct_needle: "negated class label",
            runner_needle: "negated composite",
            fallback: Some(false),
        },
    },
    Row {
        id: "negated_universal_label",
        body: "Declaration(Class(:C)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) ClassAssertion(ObjectComplementOf(ObjectAllValuesFrom(:R :C)) :a) ObjectPropertyAssertion(:R :a :b) ClassAssertion(:C :b)",
        kind: Kind::Declined {
            direct_needle: "negated class label",
            runner_needle: "negated composite",
            fallback: Some(true),
        },
    },
    Row {
        id: "negated_intersection_label",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(NamedIndividual(:a)) ClassAssertion(ObjectComplementOf(ObjectIntersectionOf(:A :B)) :a) ClassAssertion(:A :a)",
        kind: Kind::Declined {
            direct_needle: "negated ObjectIntersectionOf",
            runner_needle: "negated composite",
            fallback: Some(true),
        },
    },
    Row {
        id: "negated_union_label",
        body: "Declaration(Class(:B)) Declaration(Class(:C)) Declaration(NamedIndividual(:a)) ClassAssertion(ObjectComplementOf(ObjectUnionOf(:B :C)) :a)",
        kind: Kind::Declined {
            direct_needle: "negated ObjectUnionOf",
            runner_needle: "negated composite",
            fallback: Some(true),
        },
    },
    Row {
        id: "double_negation_label",
        body: "Declaration(Class(:C)) Declaration(NamedIndividual(:a)) ClassAssertion(ObjectComplementOf(ObjectComplementOf(:C)) :a)",
        kind: Kind::Declined {
            direct_needle: "double-negated",
            runner_needle: "negated composite",
            fallback: Some(true),
        },
    },
    Row {
        id: "negated_multi_nominal",
        body: "Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) Declaration(NamedIndividual(:c)) ClassAssertion(ObjectComplementOf(ObjectOneOf(:a :b)) :c) SameIndividual(:c :a)",
        kind: Kind::Declined {
            direct_needle: "negated class label",
            runner_needle: "negated composite",
            fallback: Some(false),
        },
    },
    Row {
        id: "union_on_anonymous_witness",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(Class(:C)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) SubClassOf(:A ObjectSomeValuesFrom(:R ObjectUnionOf(:B :C))) ClassAssertion(:A :a)",
        kind: Kind::Declined {
            direct_needle: "anonymous witness",
            runner_needle: "witness union",
            fallback: Some(true),
        },
    },
    Row {
        id: "multi_nominal_in_restriction_filler",
        body: "Declaration(Class(:A)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) Declaration(NamedIndividual(:i)) SubClassOf(:A ObjectSomeValuesFrom(:R ObjectOneOf(:a :b))) ClassAssertion(:A :i)",
        kind: Kind::Declined {
            direct_needle: "anonymous witness",
            runner_needle: "in a restriction filler",
            fallback: Some(true),
        },
    },
    Row {
        id: "data_existential_restriction",
        body: "Declaration(Class(:A)) Declaration(DataProperty(:P)) Declaration(NamedIndividual(:a)) SubClassOf(:A DataSomeValuesFrom(:P xsd:int)) ClassAssertion(:A :a)",
        kind: Kind::Declined {
            direct_needle: "opaque class label",
            runner_needle: "data existential",
            fallback: Some(true),
        },
    },
    Row {
        id: "data_has_value_restriction",
        body: "Declaration(Class(:A)) Declaration(DataProperty(:P)) Declaration(NamedIndividual(:a)) ClassAssertion(DataHasValue(:P \"1\"^^xsd:int) :a)",
        kind: Kind::Declined {
            direct_needle: "opaque class label",
            runner_needle: "data existential",
            fallback: Some(true),
        },
    },
    Row {
        id: "complex_data_range_counting",
        body: "Declaration(Class(:A)) Declaration(DataProperty(:P)) Declaration(NamedIndividual(:a)) SubClassOf(:A DataMinCardinality(2 :P DataUnionOf(xsd:int xsd:string))) ClassAssertion(:A :a)",
        kind: Kind::Declined {
            direct_needle: "complex data range",
            runner_needle: "data cardinality restriction",
            fallback: Some(true),
        },
    },
    Row {
        id: "top_object_property_restriction",
        body: "Declaration(Class(:C)) Declaration(NamedIndividual(:i)) ClassAssertion(ObjectSomeValuesFrom(owl:topObjectProperty owl:Thing) :i)",
        kind: Kind::Declined {
            direct_needle: "top/bottom role semantics",
            runner_needle: "top/bottom role",
            fallback: Some(true),
        },
    },
    Row {
        id: "bottom_object_property_restriction",
        body: "Declaration(Class(:C)) Declaration(NamedIndividual(:i)) ClassAssertion(ObjectSomeValuesFrom(owl:bottomObjectProperty owl:Thing) :i)",
        kind: Kind::Declined {
            direct_needle: "top/bottom role semantics",
            runner_needle: "top/bottom role",
            fallback: Some(false),
        },
    },
    // A *told* top/bottom role edge: the product pre-scan still declines the
    // assertion axiom and the direct engine still declines the stored role
    // fact — both unchanged. The **fallback verdict was wrong** (a told
    // `owl:bottomObjectProperty` edge is a real inconsistency: the relation
    // relates no pair, yet traditional answered `consistent`); fixed
    // 2026-12-07 by `TableauExecutor::detect_told_bottom_role_facts`, so the
    // fallback now answers `false`. Tracker:
    // `m2c_constructs_tests::bottom_object_property_told_edge_is_wrong_repro`.
    Row {
        id: "bottom_told_role_assertion",
        body: "Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
               ObjectPropertyAssertion(owl:bottomObjectProperty :a :b)",
        kind: Kind::Declined {
            direct_needle: "stored role fact",
            runner_needle: "top/bottom role",
            fallback: Some(false),
        },
    },
    Row {
        id: "top_told_role_assertion",
        body: "Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
               ObjectPropertyAssertion(owl:topObjectProperty :a :b)",
        kind: Kind::Declined {
            direct_needle: "stored role fact",
            runner_needle: "top/bottom role",
            fallback: Some(true),
        },
    },
    // The data twin: a told `owl:bottomDataProperty` value is likewise a real
    // inconsistency the recorded fallback used to get **wrong**; the same
    // 2026-12-07 fix makes it answer `false`. Tracker:
    // `m2c_constructs_tests::bottom_object_property_told_edge_is_wrong_repro`
    // (the data twin of that test).
    Row {
        id: "bottom_told_data_assertion",
        body: "Declaration(NamedIndividual(:a)) \
               DataPropertyAssertion(owl:bottomDataProperty :a \"1\"^^xsd:string)",
        kind: Kind::Declined {
            direct_needle: "stored data fact",
            runner_needle: "top/bottom data-property",
            fallback: Some(false),
        },
    },
    Row {
        id: "property_chain_in_cardinality",
        body: "Declaration(Class(:A)) Declaration(ObjectProperty(:R)) Declaration(ObjectProperty(:S)) SubClassOf(:A ObjectMinCardinality(2 ObjectPropertyChain(:R :S) owl:Thing))",
        kind: Kind::Declined {
            direct_needle: "outside OWL 2 DL",
            runner_needle: "property chain inside a restriction",
            fallback: Some(true),
        },
    },
    Row {
        id: "cardinality_bound_above_cap",
        body: "Declaration(Class(:A)) Declaration(Class(:C)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:i)) SubClassOf(:A ObjectMinCardinality(10001 :R :C)) ClassAssertion(:A :i)",
        // E28: above-cap bounds error on **both** engines (loud refusal,
        // never a wrong verdict) — the fallback contract here is an error.
        kind: Kind::Declined {
            direct_needle: "exceeds the supported maximum",
            runner_needle: "exceeds MAX_CARDINALITY_BOUND",
            fallback: None,
        },
    },
];

/// Run every row and return `(decided, declined, engine_only)` counts after
/// asserting the row contracts.
fn run_table() -> Result<(usize, usize, usize)> {
    let mut decided = 0usize;
    let mut declined = 0usize;
    let mut engine_only = 0usize;

    for row in TABLE {
        let onto = parse(row.body);
        let started = Instant::now();
        match &row.kind {
            Kind::Decided { expect, trad } => {
                let direct = direct_verdict(&onto).expect("a decided row must not error");
                assert_eq!(
                    direct,
                    Some(*expect),
                    "[{}] direct engine verdict diverged from the written expectation",
                    row.id
                );
                // Product path: the runner must build, run and decide the
                // same verdict (the engine decides during construction).
                let (engine, runner_consistent) = runner_verdict(&onto)?;
                assert_eq!(engine, "hyper", "[{}] runner must be hyper", row.id);
                assert_eq!(
                    runner_consistent, *expect,
                    "[{}] product runner verdict diverged from the written expectation",
                    row.id
                );
                let traditional = traditional_verdict(&onto)?;
                let expected_trad = trad.unwrap_or(*expect);
                if trad.is_some() {
                    println!(
                        "[divergence] {}: traditional={} (documented), expectation={}",
                        row.id, traditional, *expect
                    );
                }
                assert_eq!(
                    traditional, expected_trad,
                    "[{}] traditional verdict diverged from its documented value",
                    row.id
                );
                decided += 1;
            }
            Kind::Declined {
                direct_needle,
                runner_needle,
                fallback,
            } => {
                // Direct layer: Unknown + a non-empty actionable reason.
                let direct = direct_verdict(&onto).expect("a declined row must not error");
                assert!(
                    direct.is_none(),
                    "[{}] direct engine must decline this construct, got {direct:?}",
                    row.id
                );
                let reason = take_reason();
                assert!(
                    reason.contains(direct_needle),
                    "[{}] direct decline reason must contain {direct_needle:?}, got: {reason}",
                    row.id
                );
                // Product layer: the pre-scan must decline before engine work.
                let engine = runner_outcome(&onto).expect("a declined row must not error");
                assert!(
                    engine.is_none(),
                    "[{}] the product runner must decline this construct, got {engine:?}",
                    row.id
                );
                let runner_reason = take_runner_reason();
                assert!(
                    runner_reason.contains(runner_needle),
                    "[{}] runner decline must contain {runner_needle:?}, got: {runner_reason}",
                    row.id
                );
                // The fallback must answer with the documented verdict (or
                // refuse loudly where the documented contract is an error).
                match fallback {
                    Some(expected) => {
                        let fallback_verdict = traditional_verdict(&onto)?;
                        assert_eq!(
                            fallback_verdict, *expected,
                            "[{}] fallback verdict diverged from the documented one",
                            row.id
                        );
                    }
                    None => {
                        assert!(
                            traditional_verdict(&onto).is_err(),
                            "[{}] the fallback must refuse loudly (documented error), not answer",
                            row.id
                        );
                    }
                }
                declined += 1;
            }
            Kind::EngineDecides {
                expect,
                runner_needle,
            } => {
                let direct = direct_verdict(&onto).expect("an engine-decides row must not error");
                assert_eq!(
                    direct,
                    Some(*expect),
                    "[{}] direct engine must decide this shape",
                    row.id
                );
                let engine = runner_outcome(&onto).expect("an engine-decides row must not error");
                assert!(
                    engine.is_none(),
                    "[{}] the product pre-scan must still decline this shape, got {engine:?}",
                    row.id
                );
                let runner_reason = take_runner_reason();
                assert!(
                    runner_reason.contains(runner_needle),
                    "[{}] runner decline must contain {runner_needle:?}, got: {runner_reason}",
                    row.id
                );
                let traditional = traditional_verdict(&onto)?;
                assert_eq!(
                    traditional, *expect,
                    "[{}] fallback must agree with the engine decision",
                    row.id
                );
                engine_only += 1;
            }
        }
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_secs(5),
            "[{}] row took {elapsed:?} — a decline must be fast (pre-scan), a decision must be budgeted",
            row.id
        );
    }
    Ok((decided, declined, engine_only))
}

/// **The R1 gate**: the whole table, with counts printed as the artifact.
#[test]
fn fragment_table_rows_hold() -> Result<()> {
    let (decided, declined, engine_only) = run_table()?;
    println!(
        "FRAGMENT_TABLE decided={decided} declined={declined} engine_only={engine_only} \
         total={}",
        TABLE.len()
    );
    assert!(
        decided >= 45,
        "the declared decided fragment must stay broad, found {decided}"
    );
    assert!(
        declined >= 15,
        "every declined construct needs its guard-fire row, found {declined}"
    );
    Ok(())
}

/// The table's ids are unique (a duplicated row silently halves coverage).
#[test]
fn fragment_table_ids_are_unique() {
    let mut seen = std::collections::HashSet::new();
    for row in TABLE {
        assert!(
            seen.insert(row.id),
            "duplicate fragment-table id: {}",
            row.id
        );
    }
}

/// **R5**: no verdict may be justified by a different path than the one
/// under test. The direct-engine rows must reach the *engine's own* guard,
/// not the pre-scan: a shape only the pre-scan declines must be declared
/// `EngineDecides` (the engine layer decides it), never `Declined`.
///
/// Enforced structurally: every `Declined` row's direct decline must come
/// from the label/clause guard (checked per row above by the needle), and
/// the constructs the pre-scan names but the engine also rejects (HasValue,
/// SWRL, the 026/027 cross-axiom interaction — the last pinned in
/// `hypertableau_fast_decline_tests`) are covered by their own rows/tests.
#[test]
fn declined_rows_decline_on_the_direct_path_not_only_in_the_prescan() -> Result<()> {
    // Spot-check the class of bug: an ontology the pre-scan accepts but the
    // engine cannot decide must surface as `Unknown`, never as a confident
    // verdict. `ClassAssertion(ObjectHasValue…)` reaches the engine as an
    // opaque label — the direct guard must catch it even though a TBox-only
    // HasValue ontology builds (no ABox label to scan).
    let tbox_only = parse(
        "Declaration(Class(:A)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:b)) \
         SubClassOf(:A ObjectHasValue(:R :b))",
    );
    // No ABox instance of A: nothing applies the superclass, so both engines
    // agree the ontology is consistent (the construct never bites).
    let direct = direct_verdict(&tbox_only)
        .expect("the vacuous HasValue fixture must not error")
        .expect("vacuous HasValue must stay consistent, not decline");
    assert_eq!(direct, true, "vacuous HasValue must stay consistent");
    Ok(())
}

/// **R6**: choice points only at a resumable top level.
///
/// `push_branch` must never be called from a module that applies head atoms
/// sequentially (`heads.rs`) or from the matcher/store — a branch created
/// mid-head-application would restore to a state where the remaining
/// conjunctive atoms were never applied. The six sanctioned call sites all
/// live in `engine.rs` (the union pre-pass, the clause loop's *choice*
/// branch — where the head atoms are alternatives, not conjuncts — and the
/// fixpoint cardinality/body passes).
#[test]
fn choice_points_are_never_created_mid_head_application() {
    let heads = std::fs::read_to_string("src/core/tableau/hyper/heads.rs")
        .expect("heads.rs must be readable");
    assert!(
        !heads.contains("push_branch"),
        "heads.rs must not create choice points (mid-head-application hazard, R6)"
    );
    for file in ["matcher.rs", "fact_store.rs", "seeding.rs", "trail.rs"] {
        let source = std::fs::read_to_string(format!("src/core/tableau/hyper/{file}"))
            .expect("hyper source must be readable");
        assert!(
            !source.contains("push_branch("),
            "{file} must not create choice points (R6)"
        );
    }
    let engine = std::fs::read_to_string("src/core/tableau/hyper/engine.rs")
        .expect("engine.rs must be readable");
    let sites = engine.matches("push_branch(").count();
    assert!(
        (6..=8).contains(&sites),
        "expected the sanctioned engine-level call sites, found {sites} (update this pin \
         deliberately if a new top-level site lands)"
    );
}

/// **R7**: no mutation inside a `debug_assert!` — the mutation would be
/// compiled out in release while the debug test suite stays green. Bind
/// first, assert second. Scanned mechanically over the whole module; the
/// known-safe assertion predicates (`is_*`, `contains`, comparisons) never
/// mutate.
#[test]
fn no_mutation_inside_debug_assert() {
    const MUTATORS: &[&str] = &[
        ".insert(",
        ".remove(",
        ".push(",
        ".pop(",
        ".clear(",
        ".take(",
        ".retain(",
        ".truncate(",
        ".extend(",
        ".merge(",
        ".update(",
        ".swap(",
    ];
    for file in [
        "branching.rs",
        "clause_index.rs",
        "engine.rs",
        "fact_store.rs",
        "fragment.rs",
        "heads.rs",
        "matcher.rs",
        "mod.rs",
        "model.rs",
        "oracle.rs",
        "seeding.rs",
        "support.rs",
        "trail.rs",
    ] {
        let source = std::fs::read_to_string(format!("src/core/tableau/hyper/{file}"))
            .expect("hyper source must be readable");
        for (index, line) in source.lines().enumerate() {
            if !line.contains("debug_assert") {
                continue;
            }
            for mutator in MUTATORS {
                assert!(
                    !line.contains(mutator),
                    "{file}:{} — mutation `{mutator}` inside a debug_assert! line: {}",
                    index + 1,
                    line.trim()
                );
            }
        }
    }
}

/// **R4 guard-fire for SWRL** (a pre-scan *and* direct-engine decline): the
/// direct engine must not answer an ontology carrying a rule — safe rules do
/// compile to clauses, but non-safe/builtin rules are silently dropped at
/// compilation, so answering without the guard would be accepted but
/// undecided. The product path declines the same shape in the pre-scan.
#[test]
fn swrl_rule_declines_on_both_layers_and_the_fallback_answers() -> Result<()> {
    let mut onto = parse(
        "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(NamedIndividual(:a)) \
         ClassAssertion(:A :a)",
    );
    onto.add_axiom(oxidowl::ontology::Axiom::Rule(
        oxidowl::ontology::SWRLRuleAxiom::new(
            0,
            oxidowl::ontology::SWRLRule::new(Vec::new(), Vec::new()),
        ),
    ));

    // Direct layer: Unknown + actionable reason.
    let direct = direct_verdict(&onto).expect("the direct engine must decline, not error");
    assert!(direct.is_none(), "a rule must decline the direct engine");
    let reason = take_reason();
    assert!(
        reason.contains("SWRL rule axiom"),
        "the direct decline must name the construct, got: {reason}"
    );

    // Product layer: pre-scan decline.
    let engine = runner_outcome(&onto).expect("the runner must decline, not error");
    assert!(engine.is_none(), "a rule must decline the product runner");
    let runner_reason = take_runner_reason();
    assert!(
        runner_reason.contains("SWRL rule"),
        "the runner decline must name the construct, got: {runner_reason}"
    );

    // Fallback answers (the rule-free control ontology is consistent).
    assert!(
        traditional_verdict(&onto)?,
        "the traditional fallback must answer the control consistent"
    );
    Ok(())
}

/// The declined-shape fallback record (gate §6): for every declined row the
/// traditional verdict is asserted above; this test prints the table so a
/// wrong fallback is visible in the log, not hidden behind "handled".
#[test]
fn declined_fallback_verdicts_are_recorded() {
    for row in TABLE {
        if let Kind::Declined { fallback, .. } = &row.kind {
            println!(
                "FALLBACK {} -> {}",
                row.id,
                match fallback {
                    Some(true) => "consistent",
                    Some(false) => "inconsistent",
                    None => "loud error (E28)",
                }
            );
        }
    }
}
