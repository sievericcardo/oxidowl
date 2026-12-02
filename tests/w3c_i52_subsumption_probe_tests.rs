//! W3C `WebOnt-I5.2-004` / `WebOnt-I5.2-006` — honest mutual-subsumption
//! probes (B5 follow-up, `docs/OWL2-DL-FIX-PLAN.md`).
//!
//! Both cases conclude an `EquivalentClasses` between a *named* class and a
//! complex expression, so each one runs two subsumption probes over
//! `A ⊓ ¬B`:
//!
//! | case | direction | probe shape | what it needs |
//! |------|-----------|-------------|----------------|
//! | `004` | `notA ⊑ ¬A` | `notA ⊓ ¬¬A` | `¬¬A → A` |
//! | `004` | `¬A ⊑ notA` | `¬A ⊓ ¬notA` | unfold `notA ≡ ∀q.N`, then `¬∀q.N → ∃q.¬N` |
//! | `006` | `AorB ⊑ A ⊔ B` | `AorB ⊓ ¬A ⊓ ¬B` | bind `∀q.¬⊤` to `notA` so `notA ⊓ notB ⊑ notAorB` fires |
//! | `006` | `A ⊔ B ⊑ AorB` | `(A ⊔ B) ⊓ ¬AorB` | same binding on the `s` role |
//!
//! Both premises define `A ≡ ∃q.⊤` and `notA ≡ ∀q.N` where `N` is an
//! *unsatisfiable* named class (`≥1 p.⊤` and `≤0 p.⊤`), so `notA ≡ ¬A`
//! semantically — but nothing in the ontology says so syntactically. The
//! probe therefore has to be normalised before it reaches the completion
//! rules; `TableauBuilder::normalise_probe` does exactly that (unfold the
//! defined classes, push the negations to the leaves, then rebind the
//! resulting `∀R.¬⊤` to the ontology's own universal class).
//!
//! These used to PASS only because a root-equivalence shortcut short-circuited
//! the probes; the honest probes expose the missing derivations, so these
//! tests pin them directly.
//!
//! The fixpoint control keeps the *other* half honest: `I5.2-003` and
//! `I5.2-005` are `ConsistencyTest`s that must keep reporting `consistent`,
//! while a genuinely inconsistent ontology must keep reporting
//! `inconsistent` — otherwise a probe that degenerated into "everything is
//! fine" would make 003/005 pass for the wrong reason.
//!
//! Every measurement runs in a child process with `OXIDOWL_HYPER=0` so the
//! verdict is pinned to the **traditional** engine regardless of the ambient
//! environment (the W3C harness pins the engine the same way).

use std::process::Command;

/// Marker that says "this process *is* the pinned traditional child".
const CHILD: &str = "W3C_I52_PROBE_TRADITIONAL_CHILD";

const P004: &str = "tests/fixtures/w3c/WebOnt-I5.2-004_premise.rdf";
const C004: &str = "tests/fixtures/w3c/WebOnt-I5.2-004_conclusion.rdf";
const P006: &str = "tests/fixtures/w3c/WebOnt-I5.2-006_premise.rdf";
const C006: &str = "tests/fixtures/w3c/WebOnt-I5.2-006_conclusion.rdf";
const P003: &str = "tests/fixtures/w3c/WebOnt-I5.2-003_premise.rdf";
const P005: &str = "tests/fixtures/w3c/WebOnt-I5.2-005_premise.rdf";
/// A genuinely **inconsistent** ontology. Paired with 003/005 so their
/// `consistent` verdicts cannot come from a blanket "everything is fine".
const INCONSISTENT: &str = "tests/fixtures/w3c/WebOnt-description-logic-601.rdf";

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

/// Run the CLI `check-entailment --premise … --conclusion …` and return
/// whether *every* conclusion axiom was entailed (its exit code is 0/1 for
/// exactly that, but parse failures share rc=1 with "not entailed", so the
/// `Result:` line is what decides).
fn entails(premise: &str, conclusion: &str) -> Result<bool, Box<dyn std::error::Error>> {
    let out = Command::new(env!("CARGO_BIN_EXE_oxidowl"))
        .args([
            "check-entailment",
            "--premise",
            premise,
            "--conclusion",
            conclusion,
        ])
        .output()?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !stdout.contains("Error checking entailment"),
        "entailment check errored for {premise} |= {conclusion}:\n{stdout}"
    );
    let line = stdout
        .lines()
        .find(|l| l.starts_with("Result: "))
        .unwrap_or_else(|| panic!("no Result line for {premise} |= {conclusion}:\n{stdout}"));
    Ok(line.contains(" entails ") && !line.contains(" does not entail "))
}

/// Run the CLI `consistency -i <file>` and return its verdict word.
fn consistency(ontology: &str) -> Result<String, Box<dyn std::error::Error>> {
    let out = Command::new(env!("CARGO_BIN_EXE_oxidowl"))
        .args(["consistency", "-i", ontology])
        .output()?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let line = stdout
        .lines()
        .find(|l| l.starts_with("Result: "))
        .unwrap_or_else(|| panic!("no Result line for {ontology}:\n{stdout}"));
    // `Result: <path> consistent|inconsistent` — the verdict is the last word,
    // which keeps `inconsistent` from being mistaken for `consistent`.
    Ok(line
        .split_whitespace()
        .next_back()
        .expect("verdict word")
        .to_string())
}

// ── The two entailed mutual-subsumption cases ────────────────────────────────

#[test]
fn w3c_i52_004_mutual_subsumption_is_entailed() -> Result<(), Box<dyn std::error::Error>> {
    if !pinned_traditional_child("w3c_i52_004_mutual_subsumption_is_entailed")? {
        return Ok(());
    }
    assert!(
        entails(P004, C004)?,
        "WebOnt-I5.2-004 must be entailed: `notA ≡ ¬A` follows from \
         `A ≡ ∃q.⊤` and `notA ≡ ∀q.N` with `N` unsatisfiable"
    );
    Ok(())
}

#[test]
fn w3c_i52_006_mutual_subsumption_is_entailed() -> Result<(), Box<dyn std::error::Error>> {
    if !pinned_traditional_child("w3c_i52_006_mutual_subsumption_is_entailed")? {
        return Ok(());
    }
    assert!(
        entails(P006, C006)?,
        "WebOnt-I5.2-006 must be entailed: `AorB ≡ A ⊔ B` follows from \
         `AorB ≡ ∃s.⊤`, `notAorB ≡ ∀s.N` and `notAorB ≡ notA ⊓ notB`"
    );
    Ok(())
}

// ── Fixpoint / no-false-positive controls ───────────────────────────────────

/// `I5.2-003` and `I5.2-005` are the `ConsistencyTest` siblings of the two
/// entailment cases above: they share the same `A ≡ ∃q.⊤` /
/// `notA ≡ ∀q.N` shape but must stay **consistent**. A probe that had
/// degenerated into "every subsumption holds" (or a tableau that started
/// reporting `consistent` for everything) would flip one of these two
/// verdicts, so all three measurements are asserted together.
#[test]
fn i52_fixpoint_control_003_and_005_stay_consistent() -> Result<(), Box<dyn std::error::Error>> {
    if !pinned_traditional_child("i52_fixpoint_control_003_and_005_stay_consistent")? {
        return Ok(());
    }
    for fixture in [P003, P005] {
        assert_eq!(
            consistency(fixture)?,
            "consistent",
            "{fixture} is a W3C ConsistencyTest and must stay consistent"
        );
    }
    // …and the control only means something if an inconsistent ontology is
    // still detected as such.
    assert_eq!(
        consistency(INCONSISTENT)?,
        "inconsistent",
        "the inconsistent control must stay inconsistent — otherwise the two \
         `consistent` verdicts above would be a blanket 'everything is fine'"
    );
    Ok(())
}

/// The honest probe must not degenerate into "every subsumption holds":
/// `A ≡ ∃q.⊤` is satisfiable, so `A ⊑ notA` (where `notA ≡ ∀q.N`) must be
/// refused even though the *other* direction `notA ⊑ ¬A` is proved.
#[test]
fn honest_probe_still_refutes_a_false_subsumption() -> Result<(), Box<dyn std::error::Error>> {
    if !pinned_traditional_child("honest_probe_still_refutes_a_false_subsumption")? {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let conclusion = dir.path().join("not_entailed.ofn");
    std::fs::write(
        &conclusion,
        "Prefix(:=<http://www.w3.org/2002/03owlt/I5.2/premises004#>)\n\
         Prefix(owl:=<http://www.w3.org/2002/07/owl#>)\n\
         Ontology( SubClassOf(:A :notA) )\n",
    )?;
    assert!(
        !entails(P004, conclusion.to_str().expect("utf-8 path"))?,
        "`A ⊑ notA` is FALSE (`A ≡ ∃q.⊤` has a model `notA` does not) — \
         the normalised probe must not turn it into a yes"
    );
    Ok(())
}
