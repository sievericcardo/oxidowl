//! W3C `WebOnt-description-logic-601` — the `C ≡ ⊤` step of the OWL 2 DL
//! parity plan (`docs/OWL2-DL-FIX-PLAN.md`, B5 follow-up).
//!
//! The fixture is the W3C `inconsistent601` payload: an ontology whose
//! individual `…#Unsatisfiable` is asserted in the class
//! `…#Unsatisfiable ≡ =0 P.5`. HermiT and Konclude report the ontology
//! **INCONSISTENT**; oxidowl used to report `consistent` because the plain
//! tableau cannot derive `⊤ ⊑ C` for a class whose complement is
//! unsatisfiable (the clause compiled from `SubClassOf(owl:Thing, C)` is
//! guarded by an `owl:Thing` label no node ever carries).
//!
//! What the derivation must therefore prove — and what these tests pin — is:
//!
//! * **the direction** `¬C` unsatisfiable ⇒ `C ≡ ⊤`
//!   (`C.6`/`C.7`/`C.8` each have a told equivalent whose complement the
//!   tableau proves unsatisfiable, so `⊤ ⊑ C.6`, `⊤ ⊑ C.7`, `⊤ ⊑ C.8`);
//! * **the verdict** `is_consistent() == false` on the fixture, while the
//!   same ontology *without* the individual assertion stays `true`
//!   (soundness — the derivation may only add consequences);
//! * **no over-derivation**: a class whose complement is *satisfiable* must
//!   never be published as `⊤`.
//!
//! Every measurement runs in a child process with `OXIDOWL_HYPER=0` so the
//! verdict is pinned to the **traditional** engine regardless of the ambient
//! environment (the W3C harness pins the engine the same way).

use oxidowl::ReasonerConfig;
use oxidowl::core::reasoner::Reasoner;
use oxidowl::ontology::{Class, ClassExpression, IRI, Ontology};
use oxidowl::parsers::parse_file_auto;
use std::process::Command;
use std::time::Instant;

/// The W3C `inconsistent601` payload (extracted from
/// `tests/fixtures/owl2-w3c/all.rdf`).
const FIXTURE: &str = "tests/fixtures/w3c/WebOnt-description-logic-601.rdf";

/// Marker that says "this process *is* the pinned traditional child".
const CHILD: &str = "W3C_DL601_TRADITIONAL_CHILD";

const BASE: &str = "http://www.w3.org/2002/03owlt/description-logic/inconsistent601#";
const THING: &str = "http://www.w3.org/2002/07/owl#Thing";

fn class(iri: &str) -> ClassExpression {
    ClassExpression::Class(Class::new(IRI::new(iri)))
}

/// Re-run this exact test in a child process with `OXIDOWL_HYPER=0`.
///
/// `true` means "this process is the pinned child" (run the assertion),
/// `false` means "this process is the parent" (the child already ran it).
fn pinned_traditional_child(test_name: &str) -> Result<bool, Box<dyn std::error::Error>> {
    if std::env::var(CHILD).is_ok() {
        return Ok(true);
    }
    let status = Command::new(std::env::current_exe()?)
        .env("OXIDOWL_HYPER", "0")
        .env(CHILD, "1")
        .arg(test_name)
        .arg("--exact")
        .arg("--nocapture")
        .status()?;
    assert!(
        status.success(),
        "pinned traditional child for {test_name} failed ({status})"
    );
    Ok(false)
}

/// The fixture with the `<oiled:Unsatisfiable/>` individual assertion
/// removed — the ontology is *consistent* without it (HermiT: "owl:Thing is
/// satisfiable"), which makes it the soundness control for the derivation.
fn fixture_without_the_individual() -> Result<Ontology, Box<dyn std::error::Error>> {
    let text = std::fs::read_to_string(FIXTURE)?;
    let stripped: String = text
        .lines()
        .filter(|line| !line.trim_start().starts_with("<oiled:Unsatisfiable/>"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_ne!(
        stripped.len(),
        text.len(),
        "the fixture must contain the individual assertion"
    );
    let path = std::env::temp_dir().join("oxidowl_w3c_601_without_individual.rdf");
    std::fs::write(&path, stripped)?;
    let ontology = parse_file_auto(&path)?;
    std::fs::remove_file(&path).ok();
    Ok(ontology)
}

/// **The verdict (F-32/601).** With the individual present the ontology is
/// inconsistent; without it the derivation must *not* invent an
/// inconsistency.
#[test]
fn w3c_601_consistency_verdict_is_inconsistent_on_the_traditional_engine()
-> Result<(), Box<dyn std::error::Error>> {
    if pinned_traditional_child(
        "w3c_601_consistency_verdict_is_inconsistent_on_the_traditional_engine",
    )? {
        let start = Instant::now();
        let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
        reasoner.load_ontology(parse_file_auto(FIXTURE)?)?;
        assert!(
            !reasoner.is_consistent()?,
            "WebOnt-description-logic-601 must be INCONSISTENT (HermiT: \
             InconsistentOntologyException); took {:?}",
            start.elapsed()
        );

        // Soundness control: dropping the individual must give the answer
        // back — the derivation may only ever add *consequences*.
        let mut control = Reasoner::new(ReasonerConfig::default())?;
        control.load_ontology(fixture_without_the_individual()?)?;
        assert!(
            control.is_consistent()?,
            "the same ontology without the individual assertion is consistent"
        );
        return Ok(());
    }
    Ok(())
}

/// **The rule itself.** `¬C` unsatisfiable ⇒ `C ≡ ⊤` (published as
/// `owl:Thing ⊑ C` in the taxonomy), and *only* then: a class whose
/// complement the tableau can still satisfy is never published as `⊤`.
#[test]
fn top_equivalence_follows_the_unsatisfiable_complement() -> Result<(), Box<dyn std::error::Error>>
{
    if pinned_traditional_child("top_equivalence_follows_the_unsatisfiable_complement")? {
        // ── positive: `C.6`/`C.7`/`C.8` have unsatisfiable complements ──────
        let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
        reasoner.load_ontology(fixture_without_the_individual()?)?;
        let result = reasoner.classify()?;
        let owl_thing = class(THING);
        let tops = result
            .hierarchy
            .get(&owl_thing)
            .cloned()
            .unwrap_or_default();
        for name in ["C.6", "C.7", "C.8"] {
            let expected = class(&format!("{BASE}{name}"));
            assert!(
                tops.contains(&expected),
                "owl:Thing must be a sub-class of {name} (its complement is \
                 unsatisfiable); owl:Thing super-classes: {:?}",
                tops.iter()
                    .map(std::string::ToString::to_string)
                    .collect::<Vec<_>>()
            );
            assert!(
                reasoner.is_subsumed_by(&owl_thing, &expected)?,
                "is_subsumed_by(owl:Thing, {name}) must hold"
            );
        }

        // ── negative: a satisfiable complement must not yield `⊤` ───────────
        // `A ≡ =0 p` and `B ≡ ≥1 p` are *complement-shaped* partners of each
        // other, so both complements are probed — and both are satisfiable,
        // so neither class may be published as `owl:Thing ⊑ …`.
        let fs = r#"Prefix(:=<http://ex.org/>)
Prefix(owl:=<http://www.w3.org/2002/07/owl#>)
Ontology(<http://ex.org/top-control>
  Declaration(Class(:A))
  Declaration(Class(:B))
  Declaration(ObjectProperty(:p))
  EquivalentClasses(:A ObjectExactCardinality(0 :p owl:Thing))
  EquivalentClasses(:B ObjectMinCardinality(1 :p owl:Thing))
)"#;
        let control = oxidowl::parsers::parse_functional(fs)?;
        let mut control_reasoner = Reasoner::new(ReasonerConfig::default())?;
        control_reasoner.load_ontology(control)?;
        assert!(
            control_reasoner.is_consistent()?,
            "the control ontology is consistent"
        );
        let control_result = control_reasoner.classify()?;
        let control_tops = control_result
            .hierarchy
            .get(&owl_thing)
            .cloned()
            .unwrap_or_default();
        for name in ["A", "B"] {
            assert!(
                !control_tops.contains(&class(&format!("http://ex.org/{name}"))),
                "owl:Thing must not subsume :{name} — its complement is satisfiable, \
                so {name} is not a top class; owl:Thing super-classes: {:?}",
                control_tops
                    .iter()
                    .map(std::string::ToString::to_string)
                    .collect::<Vec<_>>()
            );
        }
        return Ok(());
    }
    Ok(())
}
