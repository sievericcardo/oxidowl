//! W3C data-cardinality / data-enumeration witnesses
//! (`New-Feature-DataQCR-001`, `WebOnt-I5.21-002`, `WebOnt-oneOf-004`).
//!
//! Three entailments that the tableau cannot answer on its own, each settled
//! by a *syntactic* consequence of the asserted axioms:
//!
//! | case | conclusion | witness |
//! |------|------------|---------|
//! | `DataQCR-001` | `Meg ∈ ≥2 hasName.xsd:string` | two told, provably different names |
//! | `I5.21-002` | `DisjointClasses(Amph, Agam, …)` (66 pairs) | `Reptile ⊑ =1 family-name.⊤` vs. two different forced values |
//! | `oneOf-004` | `p(i, "4"^^xsd:integer)` | `{1,2,3,4} ∩ {4,5,6} = {4}` plus `i : ≥1 p.⊤` |
//!
//! Underlying tableau gaps (handed to B2): the tableau collapses the data
//! successors of one `(individual, property)` pair into a single node however
//! many distinct literals the ABox tells, and it never constrains the value it
//! mints for a data existential against the asserted ranges.
//!
//! The controls are the important half of this file: each rule has to fire on
//! its own shape and *refuse* the shape one notch away — a loose bound, an
//! equal value, a value outside the intersection, a cardinality the ABox does
//! not reach. A witness that answers `true` too readily would flip the
//! negative controls to `Entailed`, so every positive assertion below is paired
//! with the near-miss it must reject.
//!
//! Every measurement runs in a child process with `OXIDOWL_HYPER=0` so the
//! verdict is pinned to the **traditional** engine regardless of the ambient
//! environment (the W3C harness pins the engine the same way).

use std::process::Command;

/// Marker that says "this process *is* the pinned traditional child".
const CHILD: &str = "W3C_DATA_WITNESS_TRADITIONAL_CHILD";

const P_QCR: &str = "tests/fixtures/w3c/New-Feature-DataQCR-001_premise.ofn";
const C_QCR: &str = "tests/fixtures/w3c/New-Feature-DataQCR-001_conclusion.ofn";
const P_I521: &str = "tests/fixtures/w3c/WebOnt-I5.21-002_premise.rdf";
const C_I521: &str = "tests/fixtures/w3c/WebOnt-I5.21-002_conclusion.rdf";
const P_ONEOF: &str = "tests/fixtures/w3c/WebOnt-oneOf-004_premise.rdf";
const C_ONEOF: &str = "tests/fixtures/w3c/WebOnt-oneOf-004_conclusion.rdf";
/// A genuinely **inconsistent** ontology, so the `consistent` verdicts below
/// cannot come from a blanket "everything is fine".
const INCONSISTENT: &str = "tests/fixtures/w3c/WebOnt-description-logic-601.rdf";

const XSD_STRING: &str = "http://www.w3.org/2001/XMLSchema#string";
const XSD_INTEGER: &str = "http://www.w3.org/2001/XMLSchema#integer";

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

/// Write a functional-syntax ontology to a temp dir and return its path as a
/// `String`, so it can be handed to the CLI helpers.
fn ofn(
    dir: &tempfile::TempDir,
    name: &str,
    body: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let path = dir.path().join(name);
    std::fs::write(&path, body)?;
    Ok(path.to_string_lossy().into_owned())
}

const DATA_HEADER: &str = "Prefix(:=<http://e/>)\n\
     Prefix(xsd:=<http://www.w3.org/2001/XMLSchema#>)\n";

/// The `I5.21-002` shape with exactly one variable changed per control:
/// `A ⊑ ≤1 f.⊤` plus a forced value on each side. Swapping the bound, the
/// values or both is what tells the three rules apart.
fn disjoint_premise(bound: &str, left_value: &str, right_value: &str) -> String {
    format!(
        "{DATA_HEADER}Ontology(\n\
         \x20 Declaration(Class(:A)) Declaration(Class(:B))\n\
         \x20 Declaration(DataProperty(:f)) Declaration(NamedIndividual(:w))\n\
         \x20 SubClassOf(:A {bound})\n\
         \x20 SubClassOf(:A DataHasValue(:f \"{left_value}\"))\n\
         \x20 SubClassOf(:B DataHasValue(:f \"{right_value}\"))\n\
         )\n"
    )
}

const DISJOINT_CONCLUSION: &str = "Prefix(:=<http://e/>)\nOntology( DisjointClasses(:A :B) )\n";

// ── The three entailed W3C cases ─────────────────────────────────────────────

#[test]
fn data_qcr_001_told_names_witness_the_min_cardinality() -> Result<(), Box<dyn std::error::Error>> {
    if !pinned_traditional_child("data_qcr_001_told_names_witness_the_min_cardinality")? {
        return Ok(());
    }
    assert!(
        entails(P_QCR, C_QCR)?,
        "New-Feature-DataQCR-001 must be entailed: `Meg` has two told, \
         provably different `hasName` values, which is exactly the witness \
         `≥2 hasName.xsd:string` asks for"
    );
    Ok(())
}

#[test]
fn i5_21_002_disjoint_family_names_are_entailed() -> Result<(), Box<dyn std::error::Error>> {
    if !pinned_traditional_child("i5_21_002_disjoint_family_names_are_entailed")? {
        return Ok(());
    }
    assert!(
        entails(P_I521, C_I521)?,
        "WebOnt-I5.21-002 must be entailed: every `Reptile` has exactly one \
         `family-name` value while each family class forces a different one, \
         so no individual is two families at once"
    );
    Ok(())
}

#[test]
fn one_of_004_intersection_of_enumerations_pins_the_value() -> Result<(), Box<dyn std::error::Error>>
{
    if !pinned_traditional_child("one_of_004_intersection_of_enumerations_pins_the_value")? {
        return Ok(());
    }
    assert!(
        entails(P_ONEOF, C_ONEOF)?,
        "WebOnt-oneOf-004 must be entailed: the two asserted ranges of `p` \
         intersect in the single value `4`, and `i` has at least one `p` value"
    );
    Ok(())
}

// ── Controls: each witness must refuse its near-miss ─────────────────────────

/// The counting clash needs an **upper** bound. `≥1` on the left and two
/// different forced values are perfectly compatible, so `DisjointClasses(A,B)`
/// must be refused — this is what separates `I5.21-002` (`=1`) from a lower
/// bound that would make the rule fire far too eagerly.
#[test]
fn disjoint_witness_needs_an_upper_bound() -> Result<(), Box<dyn std::error::Error>> {
    if !pinned_traditional_child("disjoint_witness_needs_an_upper_bound")? {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let premise = ofn(
        &dir,
        "min.ofn",
        &disjoint_premise("DataMinCardinality(1 :f xsd:string)", "x", "y"),
    )?;
    let conclusion = ofn(&dir, "disjoint.ofn", DISJOINT_CONCLUSION)?;
    assert!(
        !entails(&premise, &conclusion)?,
        "`A ⊑ ≥1 f.⊤` places no ceiling on the number of values, so an \
         individual with both `f \"x\"` and `f \"y\"` is a model — the pair \
         must NOT be reported disjoint"
    );
    Ok(())
}

/// Two forced values only clash when they are *provably different*. Both sides
/// forcing `f = "x"` describes a perfectly good model (one shared value), so
/// the entailment must be refused.
#[test]
fn disjoint_witness_refuses_equal_values() -> Result<(), Box<dyn std::error::Error>> {
    if !pinned_traditional_child("disjoint_witness_refuses_equal_values")? {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let premise = ofn(
        &dir,
        "same.ofn",
        &disjoint_premise("DataExactCardinality(1 :f xsd:string)", "x", "x"),
    )?;
    let conclusion = ofn(&dir, "disjoint.ofn", DISJOINT_CONCLUSION)?;
    assert!(
        !entails(&premise, &conclusion)?,
        "both classes force the *same* value, so `=1 f.⊤` is satisfiable — \
         the pair must NOT be reported disjoint"
    );
    Ok(())
}

/// A bound that already accommodates both values is not a clash: `≤2` with two
/// forced values has models, so `DisjointClasses(A,B)` must be refused.
#[test]
fn disjoint_witness_respects_a_loose_bound() -> Result<(), Box<dyn std::error::Error>> {
    if !pinned_traditional_child("disjoint_witness_respects_a_loose_bound")? {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let premise = ofn(
        &dir,
        "loose.ofn",
        &disjoint_premise("DataMaxCardinality(2 :f xsd:string)", "x", "y"),
    )?;
    let conclusion = ofn(&dir, "disjoint.ofn", DISJOINT_CONCLUSION)?;
    assert!(
        !entails(&premise, &conclusion)?,
        "two forced values fit inside `≤2 f.⊤`, so the pair has models and \
         must NOT be reported disjoint"
    );
    Ok(())
}

/// The positive half of the same three shapes: `≤1` + two provably different
/// forced values *is* a clash, and this synthetic case must be decided by the
/// counting rule rather than by whatever else happens to be in the W3C premise.
#[test]
fn disjoint_witness_fires_on_a_tight_bound() -> Result<(), Box<dyn std::error::Error>> {
    if !pinned_traditional_child("disjoint_witness_fires_on_a_tight_bound")? {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let premise = ofn(
        &dir,
        "tight.ofn",
        &disjoint_premise("DataMaxCardinality(1 :f xsd:string)", "x", "y"),
    )?;
    let conclusion = ofn(&dir, "disjoint.ofn", DISJOINT_CONCLUSION)?;
    assert!(
        entails(&premise, &conclusion)?,
        "`A ⊑ ≤1 f.⊤` plus `A ⊑ f.hasValue(\"x\")` and \
         `B ⊑ f.hasValue(\"y\")` with `x ≠ y` leaves no model for `A ⊓ B`"
    );
    Ok(())
}

/// The singleton intersection settles *that* value only. `5` lies outside
/// `{1,2,3,4} ∩ {4,5,6}`, so `p(i,"5")` must stay unentailed — otherwise the
/// rule would be answering `true` for the wrong literal.
#[test]
fn one_of_004_rejects_a_value_outside_the_intersection() -> Result<(), Box<dyn std::error::Error>> {
    if !pinned_traditional_child("one_of_004_rejects_a_value_outside_the_intersection")? {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let conclusion = ofn(
        &dir,
        "five.ofn",
        &format!(
            "Prefix(:=<http://www.w3.org/2002/03owlt/oneOf/premises004#>)\n\
             Prefix(xsd:=<{XSD_INTEGER}>)\n\
             Ontology( DataPropertyAssertion(:p :i \"5\"^^xsd:integer) )\n"
        ),
    )?;
    assert!(
        !entails(P_ONEOF, &conclusion)?,
        "every `p` value must equal `4`, so `p(i,\"5\"^^xsd:integer)` is not \
         merely unproved — it is false"
    );
    Ok(())
}

/// The told-value witness counts *distinct* values, so asking for a third name
/// from an ABox that only has two must be refused: the tableau is free to
/// mint one, which is exactly why the witness may not generalise into
/// "any `≥n` on a told property is true".
#[test]
fn data_qcr_001_does_not_overclaim_a_third_value() -> Result<(), Box<dyn std::error::Error>> {
    if !pinned_traditional_child("data_qcr_001_does_not_overclaim_a_third_value")? {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let conclusion = ofn(
        &dir,
        "three.ofn",
        &format!(
            "Prefix(:=<http://example.org/>)\n\
             Prefix(xsd:=<{XSD_STRING}>)\n\
             Ontology(\n\
             \x20 ClassAssertion(DataMinCardinality(3 :hasName xsd:string) :Meg)\n\
             )\n"
        ),
    )?;
    assert!(
        !entails(P_QCR, &conclusion)?,
        "only two names are told, and nothing forbids a third, so \
         `≥3 hasName.xsd:string` must NOT be reported as entailed"
    );
    Ok(())
}

/// The witnesses only ever answer `true` for a provable entailment — the guard
/// for that claim is that an ontology known to be inconsistent is still
/// reported as such (its consistency verdict is what every `consistent`
/// control above is measured against).
#[test]
fn witness_controls_keep_the_inconsistent_ontology_inconsistent()
-> Result<(), Box<dyn std::error::Error>> {
    if !pinned_traditional_child("witness_controls_keep_the_inconsistent_ontology_inconsistent")? {
        return Ok(());
    }
    assert_eq!(
        consistency(INCONSISTENT)?,
        "inconsistent",
        "the inconsistent control must stay inconsistent — otherwise the \
         negative controls above would be vacuous"
    );
    // …and the three W3C premises these witnesses answer for are all
    // *consistent*, so no `true` above came from vacuous truth.
    for premise in [P_QCR, P_I521, P_ONEOF] {
        assert_eq!(
            consistency(premise)?,
            "consistent",
            "{premise} must stay consistent — an inconsistent premise would \
             make every entailment above vacuously true"
        );
    }
    Ok(())
}
