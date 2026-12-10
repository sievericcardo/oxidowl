//! Profile-optimised engine selection (`TableauAlgorithm::ProfileOptimised`).
//!
//! Covers the selection matrix of `oxidowl::profiles::selection`:
//!
//! | `tableau_algorithm` | `target_profile` | ontology | engine that runs |
//! |---|---|---|---|
//! | `Traditional` (default) | any | any | historical behaviour (general engine + automatic EL fast path) |
//! | `Hypertableau` | any | any | unchanged (warning only; `OXIDOWL_HYPER` is the hyper switch) |
//! | `ProfileOptimised` | `Auto`/`EL` | EL-conforming + covered | **`el-profile`** |
//! | `ProfileOptimised` | `Auto`/`RL` | RL-conforming + covered | **`rl-profile`** |
//! | `ProfileOptimised` | `QL`/`Auto` | QL-conforming + covered | **`ql-profile`** |
//! | `ProfileOptimised` | `QL`/`Auto` | not QL-conforming | `traditional` (sound fallback) |
//! | `ProfileOptimised` | `DL` | any | `traditional` (explicit opt-out) |
//! | `ProfileOptimised` | any | not conforming / not covered / incomplete result | `traditional` (sound fallback) |
//!
//! Every specialised answer is checked for **parity with the general
//! (traditional) engine** on the fragment it serves — named-class
//! subsumptions, key coverage and the `unsat` set — and the engine that
//! actually ran is reported through
//! `ReasoningStatistics::last_engine`.

#[path = "helpers/mod.rs"]
mod helpers;

use helpers::df::DF;
use oxidowl::Result;
use oxidowl::config::{OWLProfile, ReasonerConfig, ReasoningConfig, TableauAlgorithm};
use oxidowl::core::reasoner::{ClassificationResult, Reasoner};
use oxidowl::ontology::{ClassExpression, Ontology};
use oxidowl::profiles::selection::{
    ProfileEngine, Selection, admits_trivial_model, el_classifiable, general_engine_name,
    ql_classifiable, rl_classifiable, select,
};

// ─────────────────────────────────────────────────────────────────────────────
// Helpers
// ─────────────────────────────────────────────────────────────────────────────

fn reasoner(algorithm: TableauAlgorithm, target: OWLProfile) -> Reasoner {
    Reasoner::new(ReasonerConfig {
        reasoning: ReasoningConfig {
            tableau_algorithm: algorithm,
            target_profile: target,
            ..Default::default()
        },
        ..Default::default()
    })
    .expect("reasoner")
}

/// Opt-out reasoner for the cases whose purpose is engine selection / ex-falso
/// hierarchy parity rather than the throwing inconsistency contract.
fn reasoner_opt_out(algorithm: TableauAlgorithm, target: OWLProfile) -> Reasoner {
    Reasoner::new(ReasonerConfig {
        reasoning: ReasoningConfig {
            tableau_algorithm: algorithm,
            target_profile: target,
            throw_inconsistent_ontology_exception: false,
            ..Default::default()
        },
        ..Default::default()
    })
    .expect("reasoner")
}

fn build(axioms: Vec<oxidowl::ontology::axioms::Axiom>) -> Ontology {
    let df = DF::new();
    let mut onto = df.new_ontology();
    for axiom in axioms {
        onto.add_axiom(axiom);
    }
    df.auto_declare(&mut onto);
    onto
}

/// Canonical named projection of a classification result: strict *named*
/// subsumptions, the key set and the `unsat` set — the semantically
/// meaningful part that both engines must agree on.
fn canonical(result: &ClassificationResult) -> (Vec<String>, Vec<String>, Vec<String>) {
    let named = |expr: &ClassExpression| matches!(expr, ClassExpression::Class(_));
    let mut subsumptions = Vec::new();
    let mut keys = Vec::new();
    for (sub, sups) in &result.hierarchy {
        if !named(sub) {
            continue;
        }
        keys.push(format!("{sub:?}"));
        for sup in sups {
            if named(sup) && sup != sub {
                subsumptions.push(format!("{sub:?} <= {sup:?}"));
            }
        }
    }
    let mut unsat: Vec<String> = result.unsat.iter().map(|u| format!("{u:?}")).collect();
    subsumptions.sort();
    keys.sort();
    unsat.sort();
    (subsumptions, keys, unsat)
}

/// Classify under `ProfileOptimised` and return `(engine name, result)`.
fn classify_profile(
    target: OWLProfile,
    ontology: &Ontology,
) -> Result<(String, ClassificationResult)> {
    let mut profile = reasoner(TableauAlgorithm::ProfileOptimised, target);
    profile.load_ontology(ontology.clone())?;
    let result = profile.classify()?;
    Ok((profile.get_statistics().last_engine.to_string(), result))
}

/// Classify with the general engine (`target_profile = DL`) for comparison.
fn classify_general(ontology: &Ontology) -> Result<ClassificationResult> {
    let mut general = reasoner(TableauAlgorithm::Traditional, OWLProfile::DL);
    general.load_ontology(ontology.clone())?;
    general.classify()
}

/// Profile / general classification under the explicit global opt-out.
fn classify_profile_opt_out(
    target: OWLProfile,
    ontology: &Ontology,
) -> Result<(String, ClassificationResult)> {
    let mut profile = reasoner_opt_out(TableauAlgorithm::ProfileOptimised, target);
    profile.load_ontology(ontology.clone())?;
    let result = profile.classify()?;
    Ok((profile.get_statistics().last_engine.to_string(), result))
}

fn classify_general_opt_out(ontology: &Ontology) -> Result<ClassificationResult> {
    let mut general = reasoner_opt_out(TableauAlgorithm::Traditional, OWLProfile::DL);
    general.load_ontology(ontology.clone())?;
    general.classify()
}

fn assert_parity(expected: &ClassificationResult, actual: &ClassificationResult, label: &str) {
    let expected = canonical(expected);
    let actual = canonical(actual);
    assert_eq!(expected.0, actual.0, "{label}: named subsumptions differ");
    assert_eq!(expected.1, actual.1, "{label}: hierarchy keys differ");
    assert_eq!(expected.2, actual.2, "{label}: unsat set differs");
}

// ─────────────────────────────────────────────────────────────────────────────
// Fixtures
// ─────────────────────────────────────────────────────────────────────────────

/// `A ⊑ B ⊑ C` with an ABox assertion — EL-conforming, fully covered.
fn el_chain() -> Ontology {
    let df = DF::new();
    build(vec![
        df.sub_class_of(
            df.class_ce("http://ex.org/A"),
            df.class_ce("http://ex.org/B"),
        ),
        df.sub_class_of(
            df.class_ce("http://ex.org/B"),
            df.class_ce("http://ex.org/C"),
        ),
        df.class_assertion(df.class_ce("http://ex.org/A"), df.named("http://ex.org/x")),
    ])
}

/// `A ≡ B`, `B ⊑ C` — equivalence must survive the specialised engines.
fn el_equivalence() -> Ontology {
    let df = DF::new();
    build(vec![
        df.equivalent_classes(vec![
            df.class_ce("http://ex.org/A"),
            df.class_ce("http://ex.org/B"),
        ]),
        df.sub_class_of(
            df.class_ce("http://ex.org/B"),
            df.class_ce("http://ex.org/C"),
        ),
    ])
}

/// `A ⊑ ∃R.⊤`, `Domain(R, D)` ⇒ `A ⊑ D` (domain translation).
fn el_domain() -> Ontology {
    let df = DF::new();
    build(vec![
        df.sub_class_of(
            df.class_ce("http://ex.org/A"),
            df.some_values_from(df.obj_prop("http://ex.org/R"), df.owl_thing()),
        ),
        df.object_property_domain(
            df.obj_prop("http://ex.org/R"),
            df.class_ce("http://ex.org/D"),
        ),
    ])
}

/// `A ⊑ ∃R.B`, `R ⊑ S` — role hierarchy beside a told existential.
fn el_role_hierarchy() -> Ontology {
    let df = DF::new();
    build(vec![
        df.sub_class_of(
            df.class_ce("http://ex.org/A"),
            df.some_values_from(
                df.obj_prop("http://ex.org/R"),
                df.class_ce("http://ex.org/B"),
            ),
        ),
        df.sub_object_property_of(
            df.obj_prop("http://ex.org/R"),
            df.obj_prop("http://ex.org/S"),
        ),
    ])
}

/// EL-conforming but **not covered**: `DisjointClasses` makes classes
/// unsatisfiable, which the EL completion cannot derive → fallback.
fn el_disjoint() -> Ontology {
    let df = DF::new();
    build(vec![
        df.equivalent_classes(vec![
            df.class_ce("http://ex.org/C"),
            df.intersection_of(vec![
                df.class_ce("http://ex.org/A"),
                df.class_ce("http://ex.org/B"),
            ]),
        ]),
        df.disjoint_classes(vec![
            df.class_ce("http://ex.org/A"),
            df.class_ce("http://ex.org/B"),
        ]),
        df.class_assertion(df.class_ce("http://ex.org/C"), df.named("http://ex.org/x")),
    ])
}

/// `A ≡ ∃R.B`, `B ⊑ D`, `∃R.D ⊑ E` ⇒ `A ⊑ E` — the RL closure needs filler
/// monotonicity (also RL-conforming, so `Auto` may pick either engine).
fn rl_filler_chain() -> Ontology {
    let df = DF::new();
    build(vec![
        df.equivalent_classes(vec![
            df.class_ce("http://ex.org/A"),
            df.some_values_from(
                df.obj_prop("http://ex.org/R"),
                df.class_ce("http://ex.org/B"),
            ),
        ]),
        df.sub_class_of(
            df.class_ce("http://ex.org/B"),
            df.class_ce("http://ex.org/D"),
        ),
        df.sub_class_of(
            df.some_values_from(
                df.obj_prop("http://ex.org/R"),
                df.class_ce("http://ex.org/D"),
            ),
            df.class_ce("http://ex.org/E"),
        ),
    ])
}

/// `A ≡ ∃R.B`, `Domain(R, D)` ⇒ `A ⊑ D` — the RL domain translation.
fn rl_domain() -> Ontology {
    let df = DF::new();
    build(vec![
        df.equivalent_classes(vec![
            df.class_ce("http://ex.org/A"),
            df.some_values_from(
                df.obj_prop("http://ex.org/R"),
                df.class_ce("http://ex.org/B"),
            ),
        ]),
        df.object_property_domain(
            df.obj_prop("http://ex.org/R"),
            df.class_ce("http://ex.org/D"),
        ),
    ])
}

/// Complex LHS subsumption `∃R.B ⊑ C` with an ABox — RL-conforming.
fn rl_complex_lhs() -> Ontology {
    let df = DF::new();
    build(vec![
        df.sub_class_of(
            df.class_ce("http://ex.org/A"),
            df.class_ce("http://ex.org/B"),
        ),
        df.sub_class_of(
            df.some_values_from(
                df.obj_prop("http://ex.org/R"),
                df.class_ce("http://ex.org/B"),
            ),
            df.class_ce("http://ex.org/C"),
        ),
        df.object_property_assertion(
            df.obj_prop("http://ex.org/R"),
            df.named("http://ex.org/x"),
            df.named("http://ex.org/y"),
        ),
        df.class_assertion(df.class_ce("http://ex.org/B"), df.named("http://ex.org/y")),
    ])
}

/// `A ⊑ ¬B` with conflicting assertions — neither EL nor RL covers it
/// (the RL reasoner does not translate complements) → fallback.
fn non_conforming() -> Ontology {
    let df = DF::new();
    build(vec![
        df.sub_class_of(
            df.class_ce("http://ex.org/A"),
            df.complement_of(df.class_ce("http://ex.org/B")),
        ),
        df.class_assertion(df.class_ce("http://ex.org/B"), df.named("http://ex.org/x")),
        df.class_assertion(df.class_ce("http://ex.org/A"), df.named("http://ex.org/x")),
    ])
}

// ─────────────────────────────────────────────────────────────────────────────
// 1. Selection semantics
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn default_configuration_is_traditional_and_not_requested() {
    let config = ReasonerConfig::default();
    assert_eq!(
        config.reasoning.tableau_algorithm,
        TableauAlgorithm::Traditional
    );
    // The default (Traditional) algorithm never asks for profile selection:
    // the historical engine path is untouched.
    assert_eq!(
        select(&config.reasoning, &el_chain()),
        Selection::NotRequested
    );
}

#[test]
fn profile_optimised_selects_el_for_conforming_ontology() {
    let mut config = ReasonerConfig::default();
    config.reasoning.tableau_algorithm = TableauAlgorithm::ProfileOptimised;
    config.reasoning.target_profile = OWLProfile::Auto;
    assert_eq!(
        select(&config.reasoning, &el_chain()),
        Selection::Engine {
            engine: ProfileEngine::El,
            profile: OWLProfile::EL
        }
    );
}

#[test]
fn profile_optimised_selects_rl_with_rl_target() {
    let mut config = ReasonerConfig::default();
    config.reasoning.tableau_algorithm = TableauAlgorithm::ProfileOptimised;
    config.reasoning.target_profile = OWLProfile::RL;
    assert_eq!(
        select(&config.reasoning, &rl_domain()),
        Selection::Engine {
            engine: ProfileEngine::Rl,
            profile: OWLProfile::RL
        }
    );
}

#[test]
fn profile_optimised_selects_ql_for_a_ql_target() {
    let mut config = ReasonerConfig::default();
    config.reasoning.tableau_algorithm = TableauAlgorithm::ProfileOptimised;
    config.reasoning.target_profile = OWLProfile::QL;

    // Any QL-conforming ontology the QL reasoner covers is served by
    // `ql-profile` (an EL chain is QL-conforming too).
    for ontology in [el_chain(), el_domain(), ql_conjunctive_disjoint()] {
        assert_eq!(
            select(&config.reasoning, &ontology),
            Selection::Engine {
                engine: ProfileEngine::Ql,
                profile: OWLProfile::QL
            },
            "a QL target must select the QL reasoner for a QL ontology"
        );
    }

    // A non-QL ontology falls back with an explicit, logged reason.
    let fallback = select(&config.reasoning, &non_conforming());
    assert!(
        matches!(fallback, Selection::Fallback { ref reason } if reason.contains("QL")),
        "a QL target must fall back for a non-QL ontology: {fallback:?}"
    );
}

#[test]
fn profile_optimised_ql_falls_back_only_for_non_ql_targets() {
    let mut config = ReasonerConfig::default();
    config.reasoning.tableau_algorithm = TableauAlgorithm::ProfileOptimised;

    config.reasoning.target_profile = OWLProfile::DL;
    let dl = select(&config.reasoning, &el_chain());
    assert!(
        matches!(dl, Selection::Fallback { .. }),
        "an explicit DL target opts out of the specialised engines: {dl:?}"
    );
}

/// `A ⊓ B ⊑ C`, `DisjointClasses(B, D)` with an ABox — QL-conforming but
/// neither EL- nor RL-coverable (the conjunction / disjointness guards deny
/// both), so it exercises the QL arm of the `Auto` selection.
fn ql_conjunctive_disjoint() -> Ontology {
    let df = DF::new();
    build(vec![
        df.sub_class_of(
            df.intersection_of(vec![
                df.class_ce("http://ex.org/A"),
                df.class_ce("http://ex.org/B"),
            ]),
            df.class_ce("http://ex.org/C"),
        ),
        df.disjoint_classes(vec![
            df.class_ce("http://ex.org/B"),
            df.class_ce("http://ex.org/D"),
        ]),
        df.class_assertion(df.class_ce("http://ex.org/A"), df.named("http://ex.org/x")),
        df.class_assertion(df.class_ce("http://ex.org/B"), df.named("http://ex.org/x")),
    ])
}

#[test]
fn profile_optimised_falls_back_for_non_conforming_and_uncovered_ontologies() {
    let mut config = ReasonerConfig::default();
    config.reasoning.tableau_algorithm = TableauAlgorithm::ProfileOptimised;
    config.reasoning.target_profile = OWLProfile::Auto;

    assert!(
        matches!(
            select(&config.reasoning, &non_conforming()),
            Selection::Fallback { .. }
        ),
        "a complement-using ontology conforms to neither EL nor RL"
    );
    assert!(
        matches!(
            select(&config.reasoning, &el_disjoint()),
            Selection::Fallback { .. }
        ),
        "DisjointClasses is not covered by the EL reasoner (unsatisfiability) \
         nor translated by the RL reasoner"
    );
}

#[test]
fn coverage_guards_are_default_deny() {
    // Covered: declarations + the translated/neutral kinds.
    assert!(el_classifiable(&el_chain()));
    assert!(el_classifiable(&el_equivalence()));
    assert!(rl_classifiable(&rl_domain()));
    // Denied: each kind has a concrete completeness/soundness gap.
    assert!(!el_classifiable(&el_disjoint()), "DisjointClasses");
    assert!(
        !el_classifiable(&{
            let df = DF::new();
            build(vec![
                df.transitive_object_property(df.obj_prop("http://ex.org/R")),
            ])
        }),
        "transitive roles flip existential reachability"
    );
    assert!(
        !rl_classifiable(&{
            let df = DF::new();
            build(vec![
                df.reflexive_object_property(df.obj_prop("http://ex.org/R")),
            ])
        }),
        "ReflexiveObjectProperty has a named-subsumption gap"
    );
    assert!(
        !el_classifiable(&{
            let df = DF::new();
            build(vec![df.sub_class_of(
                df.class_ce("http://ex.org/A"),
                df.owl_nothing(),
            )])
        }),
        "owl:Nothing would make the published unsat set diverge"
    );
    assert!(
        !rl_classifiable(&{
            let df = DF::new();
            build(vec![df.sub_class_of(
                df.class_ce("http://ex.org/A"),
                df.owl_nothing(),
            )])
        }),
        "owl:Nothing would make the published unsat set diverge"
    );

    // QL: covered kinds are accepted (unlike EL/RL, the QL closure models
    // bottom and disjointness directly).
    assert!(ql_classifiable(&el_chain()));
    assert!(ql_classifiable(&ql_conjunctive_disjoint()));
    // QL denied kinds: complement, owl:sameAs, disjoint roles.
    assert!(!ql_classifiable(&non_conforming()), "complement");
    assert!(
        !ql_classifiable(&{
            let df = DF::new();
            build(vec![df.same_individual(vec![
                df.named("http://ex.org/x"),
                df.named("http://ex.org/y"),
            ])])
        }),
        "owl:sameAs would require equality substitution in every answer"
    );
    assert!(
        !ql_classifiable(&{
            let df = DF::new();
            build(vec![df.disjoint_object_properties(vec![
                df.obj_prop("http://ex.org/R"),
                df.obj_prop("http://ex.org/S"),
            ])])
        }),
        "DisjointObjectProperties can make a successor-typed class unsatisfiable"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// 2. Correctness: parity with the general engine on the fragment
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn el_profile_classification_equals_the_general_engine() -> Result<()> {
    for (label, ontology) in [
        ("chain", el_chain()),
        ("equivalence", el_equivalence()),
        ("domain", el_domain()),
        ("role hierarchy", el_role_hierarchy()),
    ] {
        let (engine, profile) = classify_profile(OWLProfile::Auto, &ontology)?;
        assert_eq!(engine, "el-profile", "{label}: expected the EL reasoner");
        let general = classify_general(&ontology)?;
        assert_parity(&general, &profile, label);
    }
    Ok(())
}

#[test]
fn rl_profile_classification_equals_the_general_engine() -> Result<()> {
    for (label, ontology) in [
        ("filler chain", rl_filler_chain()),
        ("domain", rl_domain()),
        ("complex LHS", rl_complex_lhs()),
    ] {
        let mut config_reasoner = reasoner(TableauAlgorithm::ProfileOptimised, OWLProfile::RL);
        config_reasoner.load_ontology(ontology.clone())?;
        let result = config_reasoner.classify()?;
        assert_eq!(
            config_reasoner.get_statistics().last_engine,
            "rl-profile",
            "{label}: expected the RL reasoner"
        );
        let general = classify_general(&ontology)?;
        assert_parity(&general, &result, label);
    }
    Ok(())
}

#[test]
fn ql_profile_classification_equals_the_general_engine() -> Result<()> {
    for (label, ontology) in [
        ("chain", el_chain()),
        ("domain", el_domain()),
        ("equivalence", el_equivalence()),
        ("conjunctive + disjoint", ql_conjunctive_disjoint()),
    ] {
        let (engine, profile) = classify_profile(OWLProfile::QL, &ontology)?;
        assert_eq!(engine, "ql-profile", "{label}: expected the QL reasoner");
        let general = classify_general(&ontology)?;
        assert_parity(&general, &profile, label);
    }
    Ok(())
}

/// Engine-selection parity on an inconsistent fixture: the opt-out keeps the
/// ex-falso hierarchy observable (the throwing default is verified elsewhere).
#[test]
fn non_conforming_ontology_falls_back_and_matches_the_general_engine() -> Result<()> {
    let ontology = non_conforming();
    let (engine, _) = classify_profile_opt_out(OWLProfile::Auto, &ontology)?;
    assert_eq!(
        engine, "traditional",
        "fallback must run the general engine"
    );
    let general = classify_general_opt_out(&ontology)?;
    let mut fallback = reasoner_opt_out(TableauAlgorithm::ProfileOptimised, OWLProfile::Auto);
    fallback.load_ontology(ontology.clone())?;
    let result = fallback.classify()?;
    assert_parity(&general, &result, "fallback");
    Ok(())
}

#[test]
fn disjoint_ontology_falls_back_and_keeps_the_unsat_answer() -> Result<()> {
    let ontology = el_disjoint();
    let (engine, profile) = classify_profile_opt_out(OWLProfile::Auto, &ontology)?;
    assert_eq!(engine, "traditional", "DisjointClasses must fall back");
    let general = classify_general_opt_out(&ontology)?;
    assert_parity(&general, &profile, "disjoint fallback");
    assert!(
        !profile.unsat.is_empty(),
        "the fallback must keep deriving the unsatisfiable classes"
    );
    Ok(())
}

#[test]
fn inconsistent_ontology_is_classified_by_the_general_engine() -> Result<()> {
    // The trivial-model guard refuses it (bottom/disjointness), the general
    // consistency check proves it inconsistent, so the ex-falso hierarchy
    // comes from the general engine.
    let ontology = non_conforming();
    let mut profile = reasoner_opt_out(TableauAlgorithm::ProfileOptimised, OWLProfile::Auto);
    profile.load_ontology(ontology)?;
    assert!(!profile.is_consistent()?, "the fixture is inconsistent");
    let _ = profile.classify()?;
    assert_eq!(
        profile.get_statistics().last_engine,
        "traditional",
        "an inconsistent ontology must be classified by the general engine"
    );
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────────
// 3. Consistency: the canonical one-element model proof
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn consistency_is_proved_by_the_canonical_model_without_a_tableau() -> Result<()> {
    // A fresh reasoner answers consistency *only* through the profile path:
    // `last_engine` can only be a profile name if no general tableau ran.
    let mut profile = reasoner(TableauAlgorithm::ProfileOptimised, OWLProfile::Auto);
    profile.load_ontology(el_chain())?;
    assert!(profile.is_consistent()?);
    assert_eq!(
        profile.get_statistics().last_engine,
        "el-profile",
        "a clash-free EL ontology must be proved consistent by the model guard"
    );

    let mut rl = reasoner(TableauAlgorithm::ProfileOptimised, OWLProfile::RL);
    rl.load_ontology(rl_domain())?;
    assert!(rl.is_consistent()?);
    assert_eq!(rl.get_statistics().last_engine, "rl-profile");
    Ok(())
}

#[test]
fn consistency_falls_back_when_the_model_cannot_be_certified() -> Result<()> {
    // `DifferentIndividuals` breaks the one-element model but is irrelevant
    // to classification, so EL still classifies — only consistency runs the
    // general check.
    let df = DF::new();
    let ontology = build(vec![
        df.sub_class_of(
            df.class_ce("http://ex.org/A"),
            df.class_ce("http://ex.org/B"),
        ),
        df.different_individuals(vec![
            df.named("http://ex.org/x"),
            df.named("http://ex.org/y"),
        ]),
    ]);
    let mut profile = reasoner(TableauAlgorithm::ProfileOptimised, OWLProfile::Auto);
    profile.load_ontology(ontology)?;
    assert!(profile.is_consistent()?);
    assert_eq!(
        profile.get_statistics().last_engine,
        "traditional",
        "without a certified model the general consistency check must run"
    );
    Ok(())
}

#[test]
fn the_model_guard_is_a_one_way_proof() {
    // `false` means *unknown*, never *inconsistent*.
    let df = DF::new();
    let disjoint = build(vec![df.disjoint_classes(vec![
        df.class_ce("http://ex.org/A"),
        df.class_ce("http://ex.org/B"),
    ])]);
    assert!(
        !admits_trivial_model(&disjoint),
        "disjointness has no certified model"
    );
    assert!(
        admits_trivial_model(&el_chain()),
        "a clash-free ontology is certified"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// 3b. Representative generated fixtures (scale + latency)
// ─────────────────────────────────────────────────────────────────────────────

/// EL at scale: `Aᵢ ⊑ ∃R.Bᵢ`, `∃R.Bᵢ ⊑ Cᵢ` — derivations the general engine
/// probes for and the EL completion derives directly.
fn generated_el(n: usize) -> Ontology {
    let df = DF::new();
    let mut axioms = Vec::new();
    for i in 0..n {
        let a = df.class_ce(format!("http://ex.org/A{i}"));
        let b = df.class_ce(format!("http://ex.org/B{i}"));
        let c = df.class_ce(format!("http://ex.org/C{i}"));
        let r = df.obj_prop("http://ex.org/R");
        axioms.push(df.sub_class_of(a, df.some_values_from(r.clone(), b.clone())));
        axioms.push(df.sub_class_of(df.some_values_from(r, b), c));
    }
    build(axioms)
}

/// RL at scale: equivalences over conjunctions with complex-LHS GCIs.
fn generated_rl(n: usize) -> Ontology {
    let df = DF::new();
    let mut axioms = Vec::new();
    for i in 0..n {
        let a = df.class_ce(format!("http://ex.org/A{i}"));
        let b = df.class_ce(format!("http://ex.org/B{i}"));
        let c = df.class_ce(format!("http://ex.org/C{i}"));
        let d = df.class_ce(format!("http://ex.org/D{i}"));
        let e = df.class_ce(format!("http://ex.org/E{i}"));
        axioms.push(df.sub_class_of(a.clone(), b.clone()));
        axioms.push(df.sub_class_of(b.clone(), c.clone()));
        axioms.push(df.equivalent_classes(vec![d, df.intersection_of(vec![a.clone(), c.clone()])]));
        axioms.push(df.sub_class_of(df.intersection_of(vec![a, c]), e));
    }
    build(axioms)
}

#[test]
fn generated_el_fixture_equals_the_general_engine() -> Result<()> {
    let ontology = generated_el(100);
    let (engine, profile) = classify_profile(OWLProfile::Auto, &ontology)?;
    assert_eq!(engine, "el-profile");
    let general = classify_general(&ontology)?;
    assert_parity(&general, &profile, "generated EL");
    Ok(())
}

#[test]
fn role_hierarchy_plus_domain_derives_the_entailed_subsumption() -> Result<()> {
    // `A ⊑ ∃R.⊤`, `R ⊑ S`, `Domain(S, D)` entails `A ⊑ D`.  The EL profile
    // path derives it (role propagation + the `∃S.⊤ ⊑ D` translation); the
    // general engine currently misses this combination (pre-existing gap,
    // see the wiki notes) — assert the *entailment*, which stays correct
    // even once the general engine catches up.
    let df = DF::new();
    let ontology = build(vec![
        df.sub_class_of(
            df.class_ce("http://ex.org/A"),
            df.some_values_from(df.obj_prop("http://ex.org/R"), df.owl_thing()),
        ),
        df.sub_object_property_of(
            df.obj_prop("http://ex.org/R"),
            df.obj_prop("http://ex.org/S"),
        ),
        df.object_property_domain(
            df.obj_prop("http://ex.org/S"),
            df.class_ce("http://ex.org/D"),
        ),
    ]);
    let (engine, profile) = classify_profile(OWLProfile::Auto, &ontology)?;
    assert_eq!(engine, "el-profile");
    let class_a = ClassExpression::Class(oxidowl::ontology::Class::new(
        oxidowl::ontology::IRI::new("http://ex.org/A"),
    ));
    let class_d = ClassExpression::Class(oxidowl::ontology::Class::new(
        oxidowl::ontology::IRI::new("http://ex.org/D"),
    ));
    assert!(
        profile.is_subsumed(&class_a, &class_d),
        "A ⊑ D must be derived by the profile engine"
    );
    Ok(())
}

#[test]
fn generated_rl_fixture_covers_the_general_answer() -> Result<()> {
    let ontology = generated_rl(100);
    let mut rl = reasoner(TableauAlgorithm::ProfileOptimised, OWLProfile::RL);
    rl.load_ontology(ontology.clone())?;
    let profile = rl.classify()?;
    assert_eq!(rl.get_statistics().last_engine, "rl-profile");
    let general = classify_general(&ontology)?;

    let expected = canonical(&general);
    let actual = canonical(&profile);
    // The profile engine must never *miss* what the general engine derives.
    for subsumption in &expected.0 {
        assert!(
            actual.0.contains(subsumption),
            "profile engine must cover the general answer: missing {subsumption}"
        );
    }
    assert_eq!(expected.1, actual.1, "key coverage must match");
    assert_eq!(expected.2, actual.2, "unsat set must match");
    // `Dᵢ ≡ Aᵢ ⊓ Cᵢ`, `Aᵢ ⊓ Cᵢ ⊑ Eᵢ` ⇒ `Dᵢ ⊑ Eᵢ` is entailed; the general
    // engine's told-subsumer phase does not chain through the complex
    // intersection node and its probe phase misses it, while the RL closure
    // derives it (a pre-existing general-engine gap — profile ⊇ general here).
    let expected_extra = format!(
        "{:?} <= {:?}",
        ClassExpression::Class(oxidowl::ontology::Class::new(oxidowl::ontology::IRI::new(
            "http://ex.org/D0"
        ))),
        ClassExpression::Class(oxidowl::ontology::Class::new(oxidowl::ontology::IRI::new(
            "http://ex.org/E0"
        )))
    );
    assert!(
        actual.0.contains(&expected_extra),
        "the entailed D0 ⊑ E0 must be published"
    );
    Ok(())
}

/// Latency evidence (run manually, not part of the gate):
/// `cargo test --release --test profile_engine_selection_tests -- --ignored --nocapture`
#[test]
#[ignore = "latency benchmark — run with --ignored in release mode"]
fn benchmark_profile_vs_general() -> Result<()> {
    let mut rows: Vec<String> = Vec::new();
    for (label, ontology, target) in [
        ("EL n=300", generated_el(300), OWLProfile::Auto),
        ("RL n=300", generated_rl(300), OWLProfile::RL),
    ] {
        // Warm-up both engines once (first runs pay one-off initialisation).
        let mut warm_t = reasoner(TableauAlgorithm::Traditional, OWLProfile::DL);
        warm_t.load_ontology(ontology.clone())?;
        let _ = warm_t.classify()?;
        let mut warm_p = reasoner(TableauAlgorithm::ProfileOptimised, target);
        warm_p.load_ontology(ontology.clone())?;
        let _ = warm_p.classify()?;

        // Timed run, general first.
        let mut t = reasoner(TableauAlgorithm::Traditional, OWLProfile::DL);
        t.load_ontology(ontology.clone())?;
        let t0 = std::time::Instant::now();
        let t_res = t.classify()?;
        let t_classify = t0.elapsed();
        let t1 = std::time::Instant::now();
        let t_cons = t.is_consistent()?;
        let t_cons_time = t1.elapsed();

        // Timed run, profile first (counters order bias).
        let mut p = reasoner(TableauAlgorithm::ProfileOptimised, target);
        p.load_ontology(ontology.clone())?;
        let p0 = std::time::Instant::now();
        let p_res = p.classify()?;
        let p_classify = p0.elapsed();
        let p1 = std::time::Instant::now();
        let p_cons = p.is_consistent()?;
        let p_cons_time = p1.elapsed();

        let engine = p.get_statistics().last_engine;
        assert_eq!(expected_parity_subset(&t_res, &p_res), true, "{label}");
        rows.push(format!(
            "{label}: engine={engine} classify general={t_classify:?} profile={p_classify:?} \
             ({:.1}x) | consistency general={t_cons:?} in {t_cons_time:?} profile={p_cons:?} in \
             {p_cons_time:?}",
            t_classify.as_secs_f64() / p_classify.as_secs_f64().max(1e-9),
        ));
    }
    for row in rows {
        println!("{row}");
    }
    Ok(())
}

/// `true` when every named subsumption of `general` is also in `profile`.
fn expected_parity_subset(general: &ClassificationResult, profile: &ClassificationResult) -> bool {
    let general = canonical(general).0;
    let profile = canonical(profile).0;
    general.iter().all(|s| profile.contains(s))
}

// ─────────────────────────────────────────────────────────────────────────────
// 4. Configuration / CLI selection and engine reporting
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn config_file_selects_profile_optimised() -> Result<()> {
    let dir = std::env::temp_dir().join(format!("oxidowl-profile-cfg-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("profile.toml");
    std::fs::write(
        &path,
        "[reasoning]\ntableau_algorithm = \"ProfileOptimised\"\ntarget_profile = \"RL\"\n",
    )?;
    let config = ReasonerConfig::load_from_file(&path)?;
    assert_eq!(
        config.reasoning.tableau_algorithm,
        TableauAlgorithm::ProfileOptimised,
        "the TOML config (passed to the CLI with --config) must select the mode"
    );
    assert_eq!(config.reasoning.target_profile, OWLProfile::RL);
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[test]
fn statistics_report_which_engine_ran() -> Result<()> {
    // Profile run → profile engine name.
    let mut profile = reasoner(TableauAlgorithm::ProfileOptimised, OWLProfile::Auto);
    profile.load_ontology(el_chain())?;
    profile.classify()?;
    assert_eq!(profile.get_statistics().last_engine, "el-profile");

    // General run → general engine name.
    let mut general = reasoner(TableauAlgorithm::Traditional, OWLProfile::Auto);
    general.load_ontology(el_chain())?;
    general.classify()?;
    let engine = general.get_statistics().last_engine;
    assert!(
        engine == "traditional" || engine == "el-profile",
        "a historical run reports the engine it used, got {engine}"
    );

    // A fresh statistics value starts empty.
    assert_eq!(
        oxidowl::core::reasoner::statistics::ReasoningStatistics::new().last_engine,
        ""
    );
    Ok(())
}

#[test]
fn traditional_and_hypertableau_modes_are_unchanged() -> Result<()> {
    // Neither mode ever consults selection: the field stays inert for them.
    let ontology = el_chain();
    for algorithm in [
        TableauAlgorithm::Traditional,
        TableauAlgorithm::Hypertableau,
    ] {
        let mut config = ReasonerConfig::default();
        config.reasoning.tableau_algorithm = algorithm;
        assert_eq!(
            select(&config.reasoning, &ontology),
            Selection::NotRequested,
            "{algorithm:?} must keep the historical engine path"
        );
    }
    Ok(())
}

#[test]
fn general_engine_name_is_the_traditional_one_without_the_hyper_opt_in() {
    // `OXIDOWL_HYPER` stays the only hypertableau switch; with it unset (as
    // in this test process) the fallback engine is `traditional`.
    assert_eq!(general_engine_name(), "traditional");
}
