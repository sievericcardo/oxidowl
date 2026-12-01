//! Factory default engine (owner ruling 2026-12-01, `docs/HYPERTABLEAU.md` §14.7).
//!
//! Correctness-first: the product default is the **traditional** engine —
//! on the W3C OWL 2 DL corpus it scores **166 PASS / 4 ERROR** against
//! hyper's **159 PASS / 15 ERROR**, so hyper must not be the default until
//! it reaches W3C parity. `OXIDOWL_HYPER=1` (or `true`, case-insensitive)
//! opts into the clause-driven hypertableau engine for the consistency
//! runner and the classification oracle; unset, `0`, `false` or any other
//! value keeps the traditional engine. A hyper fragment decline still falls
//! back to the traditional engine (soundness first), so the opt-in never
//! turns a decided input into a lost answer. `ReasoningConfig.tableau_algorithm`
//! is inert for engine selection.
//!
//! Environment variables are process-wide and this suite is multi-threaded,
//! so the opt-in/out is verified in **child processes** of the same test
//! binary (the established factory env-switch pattern).

use oxidowl::Result;
use oxidowl::config::ReasonerConfig;
use oxidowl::core::reasoner::{ClassificationResult, Reasoner, TableauFactory};
use oxidowl::ontology::{Ontology, OntologyFormat};
use oxidowl::parsers::parse_str;

const HDR: &str = "Prefix(:=<http://ex.org/>) \
                   Prefix(owl:=<http://www.w3.org/2002/07/owl#>) \
                   Prefix(xsd:=<http://www.w3.org/2001/XMLSchema#>) \
                   Ontology(<http://ex.org/factory-default>\n";

fn parse(body: &str) -> Ontology {
    parse_str(&format!("{HDR}{body}\n)"), OntologyFormat::Functional)
        .unwrap_or_else(|e| panic!("OFN parse failed for {body:?}: {e}"))
}

/// `A ⊑ B`, `A(a)` — decided by both engines.
fn simple_ontology() -> Ontology {
    parse(
        "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(NamedIndividual(:a)) \
         SubClassOf(:A :B) ClassAssertion(:A :a)",
    )
}

/// `A ⊑ ≥2 R.C`, `≥2 R.C ⊑ D`, `D ≡ E`: a non-EL shape that forces
/// classification to reach phase-3 probes. Since E33 (2026-11-29) the
/// traditional engine derives the `A ⊑ E` chain edge too, so both engines
/// produce the same hierarchy here (oracle identity is pinned separately).
fn parity_fixture() -> Ontology {
    parse(
        "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(Class(:C)) \
         Declaration(Class(:D)) Declaration(Class(:E)) Declaration(ObjectProperty(:R)) \
         SubClassOf(:A :B) SubClassOf(:B :C) EquivalentClasses(:D :E) \
         SubClassOf(:A ObjectMinCardinality(2 :R :C)) \
         SubClassOf(ObjectMinCardinality(2 :R :C) :D) SubClassOf(:A :C)",
    )
}

fn has_edge(result: &ClassificationResult, sub: &str, sup: &str) -> bool {
    result.hierarchy.iter().any(|(subclass, superclasses)| {
        subclass.to_string() == sub
            && superclasses
                .iter()
                .any(|superclass| superclass.to_string() == sup)
    })
}

/// Child-process marker: only set by the parent below.
const CHILD: &str = "OXIDOWL_FACTORY_DEFAULT_CHILD";

/// No `OXIDOWL_HYPER` → the factory default is the traditional runner.
#[test]
fn factory_default_builds_traditional_consistency_runner() -> Result<()> {
    assert!(
        std::env::var("OXIDOWL_HYPER").is_err(),
        "the default run must have OXIDOWL_HYPER unset"
    );
    let factory = TableauFactory::new(ReasonerConfig::default())?;
    let mut runner = factory.create_for_consistency(&simple_ontology())?;
    assert_eq!(
        runner.engine_name(),
        "traditional",
        "the factory default (no OXIDOWL_HYPER) must build the traditional runner"
    );
    let state = runner.run()?;
    assert!(
        runner.is_consistent(),
        "the default engine must answer the simple ontology consistently ({state:?})"
    );
    Ok(())
}

/// `OXIDOWL_HYPER=1` in a child process → the hyper runner (the documented
/// opt-in must keep working exactly as before, decline fallback included).
#[test]
fn factory_opt_in_builds_hyper_runner_in_child() -> Result<()> {
    let factory = TableauFactory::new(ReasonerConfig::default())?;

    if std::env::var(CHILD).is_ok() {
        // Child process: the parent set OXIDOWL_HYPER=1.
        let mut runner = factory.create_for_consistency(&simple_ontology())?;
        assert_eq!(
            runner.engine_name(),
            "hyper",
            "OXIDOWL_HYPER=1 must opt into the hypertableau runner"
        );
        let state = runner.run()?;
        assert!(
            runner.is_consistent(),
            "the opted-in engine must answer the simple ontology consistently ({state:?})"
        );
        return Ok(());
    }

    let status = std::process::Command::new(std::env::current_exe()?)
        .env("OXIDOWL_HYPER", "1")
        .env(CHILD, "1")
        .arg("factory_opt_in_builds_hyper_runner_in_child")
        .arg("--exact")
        .arg("--nocapture")
        .status()?;
    assert!(
        status.success(),
        "child process with OXIDOWL_HYPER=1 failed: {status}"
    );
    Ok(())
}

/// `OXIDOWL_HYPER=0` in a child process → the traditional runner (the
/// explicit `0` keeps selecting traditional under the new predicate too).
#[test]
fn factory_opt_out_builds_traditional_runner_in_child() -> Result<()> {
    let factory = TableauFactory::new(ReasonerConfig::default())?;

    if std::env::var(CHILD).is_ok() {
        // Child process: the parent set OXIDOWL_HYPER=0.
        let runner = factory.create_for_consistency(&simple_ontology())?;
        assert_eq!(
            runner.engine_name(),
            "traditional",
            "OXIDOWL_HYPER=0 must select the traditional runner"
        );
        return Ok(());
    }

    let status = std::process::Command::new(std::env::current_exe()?)
        .env("OXIDOWL_HYPER", "0")
        .env(CHILD, "1")
        .arg("factory_opt_out_builds_traditional_runner_in_child")
        .arg("--exact")
        .arg("--nocapture")
        .status()?;
    assert!(
        status.success(),
        "child process with OXIDOWL_HYPER=0 failed: {status}"
    );
    Ok(())
}

/// Classification under the default engine (env unset) is non-vacuous and
/// derives the full hierarchy: phase-3 probes ran, and the `≥2 R.C ⊑ D` GCI
/// chain edge `A ⊑ E` is present — E33 (2026-11-29, post-saturation pass)
/// closed the traditional gap that used to miss it, so both engines now
/// derive it (oracle *identity* is proven directly by the
/// `core::reasoner::subsumption_oracle` unit test and behaviourally by
/// [`oracle_identity_uses_the_declining_fixture`]).
#[test]
fn default_classification_derives_the_full_hierarchy() -> Result<()> {
    assert!(
        std::env::var("OXIDOWL_HYPER").is_err(),
        "the default run must have OXIDOWL_HYPER unset"
    );
    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    reasoner.load_ontology(parity_fixture())?;
    let result = reasoner.classify()?;

    assert!(
        result.counters.real_tableau_checks > 0,
        "the fixture must reach phase-3 probes (non-vacuous proof): {:?}",
        result.counters
    );
    assert_eq!(
        result.counters.real_tableau_budget_exhausted, 0,
        "no probe may exhaust its budget on this small fixture"
    );
    for (sub, sup, why) in [
        ("http://ex.org/A", "http://ex.org/B", "told"),
        ("http://ex.org/A", "http://ex.org/D", "cheap-DFS chain"),
        ("http://ex.org/A", "http://ex.org/E", "≥2 GCI chain (E33)"),
    ] {
        assert!(
            has_edge(&result, sub, sup),
            "the default (traditional) classification must contain {sub} ⊑ {sup} ({why})"
        );
    }
    Ok(())
}

/// `OXIDOWL_HYPER=1` in a child process → the classification oracle is the
/// hyper one: the same fixture derives the same full hierarchy, including
/// `A ⊑ E` through the `≥2 R.C ⊑ D` GCI (behavioural parity under the
/// opt-in; oracle *identity* across all five env modes is pinned by the
/// `core::reasoner::subsumption_oracle` unit test).
#[test]
fn hyper_opt_in_classification_derives_the_full_hierarchy_in_child() -> Result<()> {
    if std::env::var(CHILD).is_ok() {
        // Child process: the parent set OXIDOWL_HYPER=1.
        let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
        reasoner.load_ontology(parity_fixture())?;
        let result = reasoner.classify()?;
        assert!(
            result.counters.real_tableau_checks > 0,
            "the fixture must reach phase-3 probes: {:?}",
            result.counters
        );
        assert!(
            has_edge(&result, "http://ex.org/A", "http://ex.org/E"),
            "with OXIDOWL_HYPER=1 the classification must derive A ⊑ E through the \
             ≥2 R.C ⊑ D GCI"
        );
        return Ok(());
    }

    let status = std::process::Command::new(std::env::current_exe()?)
        .env("OXIDOWL_HYPER", "1")
        .env(CHILD, "1")
        .arg("hyper_opt_in_classification_derives_the_full_hierarchy_in_child")
        .arg("--exact")
        .arg("--nocapture")
        .status()?;
    assert!(
        status.success(),
        "child process with OXIDOWL_HYPER=1 failed: {status}"
    );
    Ok(())
}

/// `A ⊑ ∃R.(C1 ⊔ C2)`, `C1 ⊑ D`, `C2 ⊑ D`, `A(i)` — consistent, but the
/// union label only ever exists on an anonymous existential witness, which
/// the hyper engine must default-deny (`Unknown`, the live
/// `assert_unknown_contract` fixture in `tests/m2a_qa_adversarial.rs`),
/// while the traditional engine decides it. The union also keeps the fixture
/// non-EL, so classification reaches phase-3 probes on both engines.
fn declining_fixture() -> Ontology {
    parse(
        "Declaration(Class(:A)) Declaration(Class(:C1)) Declaration(Class(:C2)) \
         Declaration(Class(:D)) Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:i)) \
         SubClassOf(:A ObjectSomeValuesFrom(:R ObjectUnionOf(:C1 :C2))) \
         SubClassOf(:C1 :D) SubClassOf(:C2 :D) ClassAssertion(:A :i)",
    )
}

/// Behavioural proof that `subsumption_oracle()` honours the same predicate
/// as the consistency runner: on a fixture hyper always declines (union on
/// an anonymous existential witness), the `hyper_declines` counter tells
/// which oracle answered —
///
/// * default (env unset): **0** — the traditional oracle ran (it never
///   increments the decline counter), non-vacuously (`real_tableau_checks > 0`);
/// * `OXIDOWL_HYPER=1` (child): **> 0** — the hyper oracle ran, declined the
///   anonymous-witness union and fell back (soundness first), so the fallback
///   still classifies the fixture.
#[test]
fn oracle_identity_uses_the_declining_fixture() -> Result<()> {
    if std::env::var(CHILD).is_ok() {
        // Child process: the parent set OXIDOWL_HYPER=1.
        let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
        reasoner.load_ontology(declining_fixture())?;
        let result = reasoner.classify()?;
        let declines = reasoner.get_statistics().hyper_declines;
        assert!(
            result.counters.real_tableau_checks > 0,
            "the fixture must reach phase-3 probes: {:?}",
            result.counters
        );
        assert!(
            declines > 0,
            "with OXIDOWL_HYPER=1 the hyper oracle must decline the anonymous-witness \
             union (got hyper_declines={declines})"
        );
        assert!(
            has_edge(&result, "http://ex.org/C1", "http://ex.org/D"),
            "the decline fallback must still classify the fixture"
        );
        return Ok(());
    }

    assert!(
        std::env::var("OXIDOWL_HYPER").is_err(),
        "the default run must have OXIDOWL_HYPER unset"
    );
    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    reasoner.load_ontology(declining_fixture())?;
    let result = reasoner.classify()?;
    assert!(
        result.counters.real_tableau_checks > 0,
        "the default run must reach phase-3 probes (non-vacuous): {:?}",
        result.counters
    );
    assert_eq!(
        reasoner.get_statistics().hyper_declines,
        0,
        "the default (traditional) oracle must never increment hyper_declines"
    );
    assert!(
        has_edge(&result, "http://ex.org/C1", "http://ex.org/D"),
        "the default (traditional) classification must contain the told C1 ⊑ D"
    );

    let status = std::process::Command::new(std::env::current_exe()?)
        .env("OXIDOWL_HYPER", "1")
        .env(CHILD, "1")
        .arg("oracle_identity_uses_the_declining_fixture")
        .arg("--exact")
        .arg("--nocapture")
        .status()?;
    assert!(
        status.success(),
        "child process with OXIDOWL_HYPER=1 failed: {status}"
    );
    Ok(())
}
