//! Factory default engine switch (2026-11-30, `docs/HYPERTABLEAU.md` §14.7).
//!
//! After the flip, [`TableauFactory::create_for_consistency`] and the
//! classification oracle build the clause-driven hypertableau engine by
//! default. `OXIDOWL_HYPER=0` is the explicit opt-out and restores the
//! traditional engine. A hyper fragment decline still falls back to the
//! traditional engine (soundness first), so the switch never turns a decided
//! input into a lost answer.
//!
//! Environment variables are process-wide and this suite is multi-threaded, so
//! the opt-out is verified in a **child process** of the same test binary.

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

/// `A ⊑ ≥2 R.C`, `≥2 R.C ⊑ D`, `D ≡ E`: the traditional probe
/// false-negatives the GCI chain and misses `A ⊑ E`, while the hyper oracle
/// derives it. This is the M3 parity fixture's known gap and therefore proves
/// which oracle classification actually used.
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

/// No `OXIDOWL_HYPER` → the factory default is the hypertableau runner.
#[test]
fn factory_default_builds_hyper_consistency_runner() -> Result<()> {
    let factory = TableauFactory::new(ReasonerConfig::default())?;
    let mut runner = factory.create_for_consistency(&simple_ontology())?;
    assert_eq!(
        runner.engine_name(),
        "hyper",
        "the factory default (no OXIDOWL_HYPER) must build the hypertableau runner"
    );
    let state = runner.run()?;
    assert!(
        runner.is_consistent(),
        "the default engine must answer the simple ontology consistently ({state:?})"
    );
    Ok(())
}

/// `OXIDOWL_HYPER=0` in a child process → the traditional runner.
#[test]
fn factory_opt_out_builds_traditional_runner_in_child() -> Result<()> {
    let factory = TableauFactory::new(ReasonerConfig::default())?;

    if std::env::var(CHILD).is_ok() {
        // Child process: the parent set OXIDOWL_HYPER=0.
        let runner = factory.create_for_consistency(&simple_ontology())?;
        assert_eq!(
            runner.engine_name(),
            "traditional",
            "OXIDOWL_HYPER=0 must opt out to the traditional runner"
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

/// Classification under the default engine uses the hyper oracle: the
/// `≥2 R.C` GCI chain edge `A ⊑ E` is exactly what the traditional oracle
/// misses (see `tests/m2a_qa_adversarial.rs`), so its presence proves the
/// hyper oracle answered the probes.
#[test]
fn default_classification_uses_hyper_oracle() -> Result<()> {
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
    assert!(
        has_edge(&result, "http://ex.org/A", "http://ex.org/E"),
        "the default classification must derive A ⊑ E through the ≥2 R.C ⊑ D GCI; \
         the traditional oracle misses it, so this proves the hyper oracle was used"
    );
    Ok(())
}
