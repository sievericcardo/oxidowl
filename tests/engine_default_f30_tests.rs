//! F30 — product default engine is the **traditional** one
//! (owner ruling 2026-12-01, correctness-first; `ISSUE.md` F30).
//!
//! The clause-driven hypertableau engine is an explicit opt-in: it is
//! selected only when `OXIDOWL_HYPER` is `1` or `true` (case-insensitive).
//! Unset, empty, `0`, `false` or any other value selects the traditional
//! engine — on the W3C OWL 2 DL corpus the traditional engine is the more
//! correct one (**166 PASS / 4 ERROR** vs hyper's **159 PASS / 15 ERROR**),
//! so hyper must not be the default until it reaches W3C parity.
//!
//! `ReasoningConfig::tableau_algorithm` is **inert for engine selection**:
//! it never opts in or out — only `OXIDOWL_HYPER` does (the legacy
//! `TableauAlgorithm::Hypertableau` adapter delegates to the traditional
//! engine with a one-time warning).
//!
//! Environment variables are process-wide and this suite is multi-threaded,
//! so every pinned value is verified in a **child process** of the same test
//! binary (the established factory env-switch pattern); the child re-exec
//! also `env_remove`s `OXIDOWL_HYPER` for the `unset` case so an ambient
//! value cannot leak into the measurement.

use oxidowl::Result;
use oxidowl::config::{ReasonerConfig, TableauAlgorithm};
use oxidowl::core::reasoner::TableauFactory;
use oxidowl::ontology::{Ontology, OntologyFormat};
use oxidowl::parsers::parse_str;

const HDR: &str = "Prefix(:=<http://ex.org/>) \
                   Prefix(owl:=<http://www.w3.org/2002/07/owl#>) \
                   Prefix(xsd:=<http://www.w3.org/2001/XMLSchema#>) \
                   Ontology(<http://ex.org/engine-default>\n";

/// `A ⊑ B`, `A(a)` — decided by both engines.
fn simple_ontology() -> Ontology {
    let body = "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(NamedIndividual(:a)) \
                SubClassOf(:A :B) ClassAssertion(:A :a)";
    parse_str(&format!("{HDR}{body}\n)"), OntologyFormat::Functional)
        .unwrap_or_else(|e| panic!("OFN parse failed: {e}"))
}

/// Child-process marker: only set by the parent below; the value carries the
/// pinned mode (`unset` / `0` / `1` / `true` / `false`).
const CHILD: &str = "OXIDOWL_F30_CHILD";

/// The engine each `OXIDOWL_HYPER` value must select (owner ruling
/// 2026-12-01): only `1`/`true` (case-insensitive) opt into hyper;
/// everything else — including unset — is traditional.
fn expected_engine(mode: &str) -> &'static str {
    match mode {
        "unset" | "0" | "false" => "traditional",
        "1" | "true" => "hyper",
        other => panic!("unexpected child mode {other}"),
    }
}

/// Red/green matrix for the engine predicate, verified through
/// `TableauFactory::create_for_consistency().engine_name()`:
///
/// | `OXIDOWL_HYPER` | engine      |
/// |------------------|-------------|
/// | unset            | traditional |
/// | `0`              | traditional |
/// | `1`              | hyper       |
/// | `true`           | hyper       |
/// | `false`          | traditional |
#[test]
fn f30_engine_selection_matrix() -> Result<()> {
    if let Ok(mode) = std::env::var(CHILD) {
        // Child process: the parent pinned OXIDOWL_HYPER for this mode.
        let factory = TableauFactory::new(ReasonerConfig::default())?;
        let mut runner = factory.create_for_consistency(&simple_ontology())?;
        assert_eq!(
            runner.engine_name(),
            expected_engine(&mode),
            "OXIDOWL_HYPER mode {mode:?} must select the {} engine",
            expected_engine(&mode)
        );
        let state = runner.run()?;
        assert!(
            runner.is_consistent(),
            "the selected engine must answer the simple ontology consistently ({state:?})"
        );
        return Ok(());
    }

    for (mode, value) in [
        ("unset", None),
        ("0", Some("0")),
        ("1", Some("1")),
        ("true", Some("true")),
        ("false", Some("false")),
    ] {
        let mut command = std::process::Command::new(std::env::current_exe()?);
        command.env(CHILD, mode);
        match value {
            Some(value) => {
                command.env("OXIDOWL_HYPER", value);
            }
            None => {
                // Drop any ambient value so `unset` really means unset.
                command.env_remove("OXIDOWL_HYPER");
            }
        }
        let status = command
            .arg("f30_engine_selection_matrix")
            .arg("--exact")
            .arg("--nocapture")
            .status()?;
        assert!(
            status.success(),
            "child process for mode {mode:?} failed: {status}"
        );
    }
    Ok(())
}

/// `tableau_algorithm = Hypertableau` must **not** opt in: the config is
/// inert for engine selection, so with `OXIDOWL_HYPER` unset the factory
/// still builds the traditional runner (the legacy adapter only triggers
/// its one-time delegation warning).
#[test]
fn f30_tableau_algorithm_hypertableau_does_not_opt_in() -> Result<()> {
    assert!(
        std::env::var("OXIDOWL_HYPER").is_err(),
        "this measurement must run without OXIDOWL_HYPER"
    );
    let mut config = ReasonerConfig::default();
    // The config default itself must stay the inert Traditional variant.
    assert!(
        matches!(
            config.reasoning.tableau_algorithm,
            TableauAlgorithm::Traditional
        ),
        "ReasonerConfig::default() must default to TableauAlgorithm::Traditional"
    );
    config.reasoning.tableau_algorithm = TableauAlgorithm::Hypertableau;
    let factory = TableauFactory::new(config)?;
    let runner = factory.create_for_consistency(&simple_ontology())?;
    assert_eq!(
        runner.engine_name(),
        "traditional",
        "tableau_algorithm = Hypertableau must be inert for engine selection \
         (only OXIDOWL_HYPER=1 opts in)"
    );
    Ok(())
}

/// `tableau_algorithm = Traditional` must **not** opt *out*: with
/// `OXIDOWL_HYPER=1` pinned in a child process the factory builds the hyper
/// runner even though the (inert) config says `Traditional` — the env var is
/// the single source of truth for engine selection.
#[test]
fn f30_env_opt_in_wins_over_inert_tableau_algorithm() -> Result<()> {
    if std::env::var(CHILD).is_ok() {
        // Child process: the parent set OXIDOWL_HYPER=1.
        let mut config = ReasonerConfig::default();
        config.reasoning.tableau_algorithm = TableauAlgorithm::Traditional;
        let factory = TableauFactory::new(config)?;
        let runner = factory.create_for_consistency(&simple_ontology())?;
        assert_eq!(
            runner.engine_name(),
            "hyper",
            "OXIDOWL_HYPER=1 must select hyper even with the inert \
             tableau_algorithm = Traditional"
        );
        return Ok(());
    }

    let status = std::process::Command::new(std::env::current_exe()?)
        .env("OXIDOWL_HYPER", "1")
        .env(CHILD, "1")
        .arg("f30_env_opt_in_wins_over_inert_tableau_algorithm")
        .arg("--exact")
        .arg("--nocapture")
        .status()?;
    assert!(
        status.success(),
        "child process with OXIDOWL_HYPER=1 failed: {status}"
    );
    Ok(())
}
