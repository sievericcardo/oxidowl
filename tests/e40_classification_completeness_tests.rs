//! E40 — general-engine classification completeness for complex
//! superclass / role-inclusion shapes (HermiT parity).
//!
//! The five published-hierarchy gaps recorded in `ISSUE.md` E40 (from the
//! profile/SWRL differential verification, 2026-12-09). `check_entailment`
//! already answered `true` for every pair; only the classification *closure*
//! omitted them. The EL/RL profile reasoners and HermiT's taxonomy are the
//! oracle.
//!
//! | fixture | premise | published pair that was missing |
//! |---------|---------|---------------------------------|
//! | `el_role_prop` | `A ⊑ ∃R.B`, `R ⊑ S` | `A ⊑ ∃S.B` |
//! | `el_filler_mono` | `A ⊑ ∃R.B`, `B ⊑ C`, `∃R.C ⊑ D` | `A ⊑ ∃R.C` (and `A ⊑ D`) |
//! | `rl_filler_chain` | `A ≡ ∃R.B`, `B ⊑ D`, `∃R.D ⊑ E` | `A ⊑ ∃R.D` (and `A ⊑ E`) |
//! | `rl_superset` | `D ≡ A ⊓ C`, `A ⊓ C ⊑ E` | `D ⊑ E` |
//! | `rl_all_prop` | `A ⊑ ∀S.C`, `R ⊑ S` | `A ⊑ ∀R.C` (missing in *both* engines) |
//!
//! Controls assert the closure does not over-derive: no `∃S.B` without
//! `R ⊑ S`, no `∀R.C` without `R ⊑ S`, no `D ⊑ E` without the complex GCI,
//! and `direct = true` excludes the newly added indirect pairs.

use oxidowl::ontology::{Class, ClassExpression, IRI};
use oxidowl::{OWLReasoner, OWLReasonerConfiguration, TableauOWLReasoner, parsers::functional};
use std::process::Command;
use std::sync::{Arc, RwLock};

const P_ROLE_PROP: &str = "tests/fixtures/e40/el_role_prop.ofn";
const P_FILLER_MONO: &str = "tests/fixtures/e40/el_filler_mono.ofn";
const P_FILLER_CHAIN: &str = "tests/fixtures/e40/rl_filler_chain.ofn";
const P_SUPERSET: &str = "tests/fixtures/e40/rl_superset.ofn";
const P_ALL_PROP: &str = "tests/fixtures/e40/rl_all_prop.ofn";

const A: &str = "http://ex.org/A";
const B: &str = "http://ex.org/B";
const C: &str = "http://ex.org/C";
const D: &str = "http://ex.org/D";
const E: &str = "http://ex.org/E";
const R: &str = "http://ex.org/R";
const S: &str = "http://ex.org/S";

fn some(role: &str, filler: &str) -> String {
    format!("<∃{role}.{filler}>")
}
fn all(role: &str, filler: &str) -> String {
    format!("<∀{role}.{filler}>")
}

/// Run `classification -o <tmp>` and parse the published hierarchy.
fn classification(premise: &str) -> serde_json::Value {
    let dir = tempfile::tempdir().expect("tempdir");
    let out = dir.path().join("classification.json");
    let output = Command::new(env!("CARGO_BIN_EXE_oxidowl"))
        .args(["classification", "-i", premise, "-o"])
        .arg(&out)
        .output()
        .expect("run classification");
    assert!(
        output.status.success(),
        "classification failed for {premise}:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let text = std::fs::read_to_string(&out).expect("read classification output");
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("bad classification JSON: {e}\n{text}"))
}

/// Same, but through the config-driven `ProfileOptimised` path.
fn profile_classification(premise: &str, profile: &str) -> serde_json::Value {
    let dir = tempfile::tempdir().expect("tempdir");
    let config = dir.path().join("config.toml");
    std::fs::write(
        &config,
        format!(
            "[reasoning]\ntableau_algorithm = \"ProfileOptimised\"\ntarget_profile = \"{profile}\"\n"
        ),
    )
    .expect("write profile config");
    let out = dir.path().join("classification.json");
    let output = Command::new(env!("CARGO_BIN_EXE_oxidowl"))
        .arg("--config")
        .arg(&config)
        .args(["classification", "-i", premise, "-o"])
        .arg(&out)
        .output()
        .expect("run profile classification");
    assert!(
        output.status.success(),
        "profile classification failed for {premise}:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let text = std::fs::read_to_string(&out).expect("read profile classification output");
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("bad classification JSON: {e}\n{text}"))
}

fn has_super(hierarchy: &serde_json::Value, sub: &str, sup: &str) -> bool {
    hierarchy
        .get(sub)
        .and_then(|sups| sups.as_array())
        .is_some_and(|sups| sups.iter().any(|s| s.as_str() == Some(sup)))
}

fn assert_super(hierarchy: &serde_json::Value, sub: &str, sup: &str) {
    assert!(
        has_super(hierarchy, sub, sup),
        "{sub} must be published as a subclass of {sup}; got {:?}",
        hierarchy.get(sub)
    );
}

fn assert_no_super(hierarchy: &serde_json::Value, sub: &str, sup: &str) {
    assert!(
        !has_super(hierarchy, sub, sup),
        "{sub} must NOT be published as a subclass of {sup}; got {:?}",
        hierarchy.get(sub)
    );
}

fn ofn(dir: &tempfile::TempDir, name: &str, body: &str) -> String {
    let path = dir.path().join(name);
    std::fs::write(&path, body).expect("write ontology");
    path.to_string_lossy().into_owned()
}

/// `check_entailment` must stay `true` for every published pair (the reasoning
/// path was already correct; this guards against a regression from the
/// publication fix).
fn assert_entailed(premise: &str, conclusion_body: &str, label: &str) {
    let dir = tempfile::tempdir().expect("tempdir");
    let conclusion = ofn(&dir, "conclusion.ofn", conclusion_body);
    let output = Command::new(env!("CARGO_BIN_EXE_oxidowl"))
        .args([
            "check-entailment",
            "--premise",
            premise,
            "--conclusion",
            &conclusion,
        ])
        .output()
        .expect("run check-entailment");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout
        .lines()
        .find(|l| l.starts_with("Result: "))
        .unwrap_or_else(|| panic!("no Result line for {label}:\n{stdout}"));
    assert!(
        line.contains(" entails ") && !line.contains(" does not entail "),
        "{label} must remain entailed; got {line:?}\n{stdout}"
    );
}

fn named(iri: &str) -> ClassExpression {
    ClassExpression::Class(Class::new(IRI::new(iri)))
}

fn api_reasoner(ontology_text: &str) -> TableauOWLReasoner {
    let ontology = functional::parse(ontology_text).expect("parse fixture");
    let reference: Arc<RwLock<oxidowl::ontology::Ontology>> = Arc::new(RwLock::new(ontology));
    TableauOWLReasoner::new(reference, OWLReasonerConfiguration::default())
        .expect("TableauOWLReasoner::new")
}

// ── the five fixtures ────────────────────────────────────────────────────────

#[test]
fn e40_el_role_prop_publishes_super_role_existential() {
    let hierarchy = classification(P_ROLE_PROP);
    assert_super(&hierarchy, A, &some(R, B));
    assert_super(&hierarchy, A, &some(S, B));
    // The structural edge is what lets `direct = true` filter the new pair.
    assert_super(&hierarchy, &some(R, B), &some(S, B));
    // Profile oracle publishes the same closure.
    let profile = profile_classification(P_ROLE_PROP, "Auto");
    assert_super(&profile, A, &some(S, B));
    assert_entailed(
        P_ROLE_PROP,
        "Prefix(:=<http://ex.org/>)\nOntology( SubClassOf(:A ObjectSomeValuesFrom(:S :B)) )\n",
        "el_role_prop A ⊑ ∃S.B",
    );
}

#[test]
fn e40_el_filler_mono_publishes_filler_and_named_super() {
    let hierarchy = classification(P_FILLER_MONO);
    assert_super(&hierarchy, A, &some(R, B));
    assert_super(&hierarchy, A, &some(R, C));
    assert_super(&hierarchy, A, D);
    assert_super(&hierarchy, &some(R, B), &some(R, C));
    let profile = profile_classification(P_FILLER_MONO, "Auto");
    assert_super(&profile, A, &some(R, C));
    assert_entailed(
        P_FILLER_MONO,
        "Prefix(:=<http://ex.org/>)\nOntology( SubClassOf(:A ObjectSomeValuesFrom(:R :C)) )\n",
        "el_filler_mono A ⊑ ∃R.C",
    );
}

#[test]
fn e40_rl_filler_chain_publishes_filler_and_named_super() {
    let hierarchy = classification(P_FILLER_CHAIN);
    assert_super(&hierarchy, A, &some(R, B));
    assert_super(&hierarchy, A, &some(R, D));
    assert_super(&hierarchy, A, E);
    assert_super(&hierarchy, &some(R, B), &some(R, D));
    let profile = profile_classification(P_FILLER_CHAIN, "Auto");
    assert_super(&profile, A, &some(R, D));
    assert_entailed(
        P_FILLER_CHAIN,
        "Prefix(:=<http://ex.org/>)\nOntology( SubClassOf(:A ObjectSomeValuesFrom(:R :D)) )\n",
        "rl_filler_chain A ⊑ ∃R.D",
    );
}

#[test]
fn e40_rl_superset_publishes_complex_gci_consequence() {
    let hierarchy = classification(P_SUPERSET);
    assert_super(&hierarchy, D, A);
    assert_super(&hierarchy, D, C);
    assert_super(&hierarchy, D, E);
    let profile = profile_classification(P_SUPERSET, "Auto");
    assert_super(&profile, D, E);
    assert_entailed(
        P_SUPERSET,
        "Prefix(:=<http://ex.org/>)\nOntology( SubClassOf(:D :E) )\n",
        "rl_superset D ⊑ E",
    );
}

#[test]
fn e40_rl_all_prop_publishes_subrole_universal() {
    let hierarchy = classification(P_ALL_PROP);
    assert_super(&hierarchy, A, &all(S, C));
    assert_super(&hierarchy, A, &all(R, C));
    assert_super(&hierarchy, &all(S, C), &all(R, C));
    // This one was missing in *both* engines before the shared projection fix.
    let profile = profile_classification(P_ALL_PROP, "Auto");
    assert_super(&profile, A, &all(R, C));
    assert_entailed(
        P_ALL_PROP,
        "Prefix(:=<http://ex.org/>)\nOntology( SubClassOf(:A ObjectAllValuesFrom(:R :C)) )\n",
        "rl_all_prop A ⊑ ∀R.C",
    );
}

// ── controls: no over-derivation ─────────────────────────────────────────────

const PREFIX: &str = "Prefix(:=<http://ex.org/>)\nPrefix(owl:=<http://www.w3.org/2002/07/owl#>)\n";

#[test]
fn e40_control_no_super_role_existential_without_role_inclusion() {
    let dir = tempfile::tempdir().expect("tempdir");
    let premise = ofn(
        &dir,
        "no_role.ofn",
        &format!(
            "{PREFIX}Ontology( Declaration(Class(:A)) Declaration(Class(:B)) \
             Declaration(ObjectProperty(:R)) Declaration(ObjectProperty(:S)) \
             SubClassOf(:A ObjectSomeValuesFrom(:R :B)) )"
        ),
    );
    let hierarchy = classification(&premise);
    assert_super(&hierarchy, A, &some(R, B));
    assert_no_super(&hierarchy, A, &some(S, B));
}

#[test]
fn e40_control_no_subrole_universal_without_role_inclusion() {
    let dir = tempfile::tempdir().expect("tempdir");
    let premise = ofn(
        &dir,
        "no_role_all.ofn",
        &format!(
            "{PREFIX}Ontology( Declaration(Class(:A)) Declaration(Class(:C)) \
             Declaration(ObjectProperty(:R)) Declaration(ObjectProperty(:S)) \
             SubClassOf(:A ObjectAllValuesFrom(:S :C)) )"
        ),
    );
    let hierarchy = classification(&premise);
    assert_super(&hierarchy, A, &all(S, C));
    assert_no_super(&hierarchy, A, &all(R, C));
}

#[test]
fn e40_control_no_complex_gci_super_without_the_gci() {
    let dir = tempfile::tempdir().expect("tempdir");
    let premise = ofn(
        &dir,
        "no_gci.ofn",
        &format!(
            "{PREFIX}Ontology( Declaration(Class(:A)) Declaration(Class(:C)) \
             Declaration(Class(:D)) Declaration(Class(:E)) \
             EquivalentClasses(:D ObjectIntersectionOf(:A :C)) )"
        ),
    );
    let hierarchy = classification(&premise);
    assert_super(&hierarchy, D, A);
    assert_super(&hierarchy, D, C);
    assert_no_super(&hierarchy, D, E);
}

/// `direct = true` must keep the new pairs filtered out: the intermediate
/// structural edge (`∃R.B ⊑ ∃S.B`, `∀S.C ⊑ ∀R.C`) is published, so the OWL API
/// filter recognises `∃S.B` / `∀R.C` as indirect even though the projection
/// added them to the class's full superclass set.
#[test]
fn e40_direct_true_excludes_the_added_indirect_pairs() {
    let check = |premise: &str, indirect: &str| {
        let text = std::fs::read_to_string(premise).expect("read fixture");
        let reasoner = api_reasoner(&text);
        let a = named(A);

        let all = reasoner
            .get_super_classes(&a, false)
            .expect("get_super_classes(false)")
            .get_flattened();
        assert!(
            all.iter().any(|c| c.to_string() == indirect),
            "full supers of A must contain {indirect}; got {all:?}"
        );
        let direct = reasoner
            .get_super_classes(&a, true)
            .expect("get_super_classes(true)")
            .get_flattened();
        assert!(
            !direct.iter().any(|c| c.to_string() == indirect),
            "direct supers of A must exclude the indirect {indirect}; got {direct:?}"
        );
    };
    check(P_ROLE_PROP, &format!("∃{S}.{B}"));
    check(P_ALL_PROP, &format!("∀{R}.{C}"));
}

// ── optional HermiT oracle (skipped loudly when unavailable) ───────────────

/// Re-run the five entailments through the vendored HermiT jar. The publication
/// assertions above are the gate; this is the independent ground truth.
#[test]
fn e40_hermit_oracle_agrees() -> Result<(), Box<dyn std::error::Error>> {
    let jar = std::path::Path::new(
        "test-reasoners/org.semanticweb.hermit-packaged-1.4.6.519-SNAPSHOT.jar",
    );
    if !jar.exists() {
        eprintln!("SKIP: HermiT jar not vendored at {jar:?}");
        return Ok(());
    }
    if Command::new("java").arg("-version").output().is_err() {
        eprintln!("SKIP: `java` not on PATH");
        return Ok(());
    }
    let root = std::env::current_dir()?;
    let uri = |p: &str| format!("file://{}", root.join(p).display());
    let dir = tempfile::tempdir()?;
    let cases: Vec<(&str, &str, &str)> = vec![
        (
            P_ROLE_PROP,
            "SubClassOf(:A ObjectSomeValuesFrom(:S :B))",
            "el_role_prop",
        ),
        (
            P_FILLER_MONO,
            "SubClassOf(:A ObjectSomeValuesFrom(:R :C))",
            "el_filler_mono",
        ),
        (
            P_FILLER_CHAIN,
            "SubClassOf(:A ObjectSomeValuesFrom(:R :D))",
            "rl_filler_chain",
        ),
        (P_SUPERSET, "SubClassOf(:D :E)", "rl_superset"),
        (
            P_ALL_PROP,
            "SubClassOf(:A ObjectAllValuesFrom(:R :C))",
            "rl_all_prop",
        ),
    ];
    for (index, (premise, conclusion_axiom, label)) in cases.iter().enumerate() {
        let conclusion = ofn(
            &dir,
            &format!("conclusion_{index}.ofn"),
            &format!("{PREFIX}Ontology( {conclusion_axiom} )"),
        );
        let out = Command::new("java")
            .arg("-jar")
            .arg(jar)
            .arg("--premise")
            .arg(uri(premise))
            .arg("--conclusion")
            .arg(format!("file://{}", conclusion))
            .arg("--checkEntailment")
            .output()?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        let verdict = stdout
            .lines()
            .rev()
            .find(|l| !l.trim_start().starts_with("at ") && !l.starts_with('['))
            .unwrap_or("")
            .trim();
        assert_eq!(verdict, "true", "HermiT must entail {label}: {stdout}");
    }
    Ok(())
}
