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
//! | `ProfileOptimised` | `QL` | any | `traditional` (no QL reasoner is implemented) |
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
    rl_classifiable, select,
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
fn profile_optimised_falls_back_for_ql_and_dl_targets() {
    let mut config = ReasonerConfig::default();
    config.reasoning.tableau_algorithm = TableauAlgorithm::ProfileOptimised;

    config.reasoning.target_profile = OWLProfile::QL;
    let ql = select(&config.reasoning, &el_chain());
    assert!(
        matches!(ql, Selection::Fallback { ref reason } if reason.contains("QL")),
        "a QL target must fall back (no QL reasoner): {ql:?}"
    );

    config.reasoning.target_profile = OWLProfile::DL;
    let dl = select(&config.reasoning, &el_chain());
    assert!(
        matches!(dl, Selection::Fallback { .. }),
        "an explicit DL target opts out of the specialised engines: {dl:?}"
    );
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
}

// ─────────────────────────────────────────────────────────────────────────────
// 2. Correctness: parity with the general engine on the fragment
// ─────────────────────────────────────────────────────────────────────────────

/// Classify under `ProfileOptimised` (`Auto` target) and return the raw result.
fn profile_result(ontology: &Ontology) -> Result<ClassificationResult> {
    let mut profile = reasoner(TableauAlgorithm::ProfileOptimised, OWLProfile::Auto);
    profile.load_ontology(ontology.clone())?;
    profile.classify()
}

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
fn non_conforming_ontology_falls_back_and_matches_the_general_engine() -> Result<()> {
    let ontology = non_conforming();
    let (engine, _) = classify_profile(OWLProfile::Auto, &ontology)?;
    assert_eq!(
        engine, "traditional",
        "fallback must run the general engine"
    );
    let general = classify_general(&ontology)?;
    let mut fallback = reasoner(TableauAlgorithm::ProfileOptimised, OWLProfile::Auto);
    fallback.load_ontology(ontology.clone())?;
    let result = fallback.classify()?;
    assert_parity(&general, &result, "fallback");
    Ok(())
}

#[test]
fn disjoint_ontology_falls_back_and_keeps_the_unsat_answer() -> Result<()> {
    let ontology = el_disjoint();
    let (engine, profile) = classify_profile(OWLProfile::Auto, &ontology)?;
    assert_eq!(engine, "traditional", "DisjointClasses must fall back");
    let general = classify_general(&ontology)?;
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
    let mut profile = reasoner(TableauAlgorithm::ProfileOptimised, OWLProfile::Auto);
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
