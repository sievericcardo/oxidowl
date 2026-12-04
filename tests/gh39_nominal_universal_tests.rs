//! GitHub issue **#39** — *Consistent ontologies with nominals or universal
//! restrictions reported inconsistent* (reported by @leechuck).
//!
//! Two ontologies that **must be consistent** were reported `inconsistent` by
//! OxidOWL `-k` on v2.1.2 (commit `0a63bf3e`); HermiT, Konclude, FaCT++ and
//! Openllet all report consistent, and the reporter reduced each to a Lean-checked
//! counter-model (kobayashi-marust `witnesses/w0031`).
//!
//! * **Fixture A** (`a_oneof_nine_members.ofn`): `IAO_0000078 ≡ {9 named
//!   individuals}` plus `DifferentIndividuals` over 8 of them — the multi-member
//!   nominal (ν) / nominal-merge interaction, or a spurious `DifferentIndividuals`
//!   clash. Suspected false-inconsistent from the disjunctive oneOf rule.
//! * **Fixture B** (`b_universal_equivalence.ofn`): two `EquivalentClasses` whose
//!   superclasses are conjunctions of existential **and universal** restrictions
//!   (`∀…¬C`), no individual asserted anywhere — suspected
//!   universal-instantiation / equivalence-clash over-derivation.
//!
//! Both fixtures are **oracle-verified CONSISTENT**:
//! `scripts/oracle/run_oracle.sh hermit consistency tests/fixtures/gh39/*.ofn`
//! → `CONSISTENT` (run 2026-12-04), and the current OxidOWL build agrees on
//! both engines. These tests pin that the **traditional** tableau and the **hyper**
//! engine never report `inconsistent` for them, so a regression re-opening the
//! issue fails loudly.
//!
//! Fix scope: `src/core/tableau/{mod,executor}.rs` / validation only (no
//! B5 `classification`/`tasks`/`core`, no B4 datatype files).

use oxidowl::config::ReasonerConfig;
use oxidowl::core::reasoner::tableau::TableauFactory;
use oxidowl::core::tableau::TableauState;
use oxidowl::core::tableau::hyper::{HyperResult, HyperTableauEngine};
use oxidowl::ontology::Ontology;
use oxidowl::Result;
use std::time::Duration;

/// Load a fixture from `tests/fixtures/gh39/`.
fn load(rel: &str) -> Ontology {
    let path = format!("tests/fixtures/gh39/{rel}");
    Ontology::from_file(&path, None).unwrap_or_else(|e| panic!("failed to load {path}: {e}"))
}

/// **Traditional** (default) engine, pinned past the factory's `OXIDOWL_HYPER`
/// dispatch: `TableauBuilder::build_for_consistency` is exactly what the default
/// branch runs. `true` = consistent.
fn traditional_consistent(onto: &Ontology) -> Result<bool> {
    let mut config = ReasonerConfig::default();
    config.reasoning.timeout = Some(Duration::from_secs(30));
    let factory = TableauFactory::new(config)?;
    let mut tableau = factory.tableau_builder().build_for_consistency(onto)?;
    Ok(tableau.run()? == TableauState::Satisfiable)
}

/// **Hyper** engine verdict. `None` = the engine *declined* the fragment (the
/// product falls back to the traditional tableau, pinned consistent above), so a
/// decline is acceptable here — only an affirmative `Unsatisfiable` is a bug.
fn hyper_verdict(onto: &Ontology) -> Result<Option<bool>> {
    Ok(match HyperTableauEngine::check_consistency(onto)? {
        HyperResult::Satisfiable(_) => Some(true),
        HyperResult::Unsatisfiable => Some(false),
        HyperResult::Unknown(_) => None,
    })
}

/// Fixture A: the nine-member nominal enumeration + `DifferentIndividuals` over
/// eight of them. Both engines must **not** report `inconsistent`.
#[test]
fn gh39_a_nine_member_oneof_is_consistent() -> Result<()> {
    let onto = load("a_oneof_nine_members.ofn");

    assert!(
        traditional_consistent(&onto)?,
        "GH-39 fixture A (9-member oneOf + DifferentIndividuals) must be consistent \
         on the traditional engine — HermiT oracle says CONSISTENT"
    );

    let hyper = hyper_verdict(&onto)?;
    assert_ne!(
        hyper,
        Some(false),
        "GH-39 fixture A: hyper must not report Unsatisfiable (got {hyper:?}); \
         a decline (None → traditional fallback) is acceptable"
    );
    Ok(())
}

/// Fixture B: existential + universal restrictions in two equivalence axioms with
/// no ABox. Both engines must **not** report `inconsistent`.
#[test]
fn gh39_b_universal_restrictions_are_consistent() -> Result<()> {
    let onto = load("b_universal_equivalence.ofn");

    assert!(
        traditional_consistent(&onto)?,
        "GH-39 fixture B (∃/∀ equivalence conjunctions, empty ABox) must be consistent \
         on the traditional engine — HermiT oracle says CONSISTENT"
    );

    let hyper = hyper_verdict(&onto)?;
    assert_ne!(
        hyper,
        Some(false),
        "GH-39 fixture B: hyper must not report Unsatisfiable (got {hyper:?})"
    );
    Ok(())
}

/// Both fixtures agree across engines: traditional `consistent` ⇒ hyper is
/// `consistent` or a declared decline, never `inconsistent`.
#[test]
fn gh39_both_fixtures_agree_across_engines() -> Result<()> {
    for rel in [
        "a_oneof_nine_members.ofn",
        "b_universal_equivalence.ofn",
    ] {
        let onto = load(rel);
        let trad = traditional_consistent(&onto)?;
        let hyper = hyper_verdict(&onto)?;
        assert!(
            trad,
            "{rel}: traditional must be consistent (oracle CONSISTENT)"
        );
        assert!(
            hyper != Some(false),
            "{rel}: hyper must not be inconsistent (got {hyper:?})"
        );
    }
    Ok(())
}
