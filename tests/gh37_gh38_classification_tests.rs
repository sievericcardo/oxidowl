//! GitHub #37 / #38 / #39 — classification completeness and soundness.
//!
//! | issue | fixture | expected |
//! |-------|---------|----------|
//! | #37.1 | `gh37/intersection_equivalent.ofn` | `LineBarGraph ⊑ BarGraph` and `⊑ LineGraph` |
//! | #37.2 | `gh37/union_equivalent.ofn` | `BaseUnit ⊑ U` and `UnitDerived ⊑ U` |
//! | #37.3 | `gh37/thing_gci.ofn` | `RELAPPROXC278 ⊑ RELAPPROXC277` (from `⊤ ⊑ …`) |
//! | #37.4 | `gh37/subrole_existential.ofn` | `RELAPPROXC4584 ⊑ RELAPPROXC4701` |
//! | #38 | `gh38/disjoint_with_thing.ofn` | `E` is unsatisfiable (`E ⊑ owl:Nothing`) |
//! | #39 | `gh39/*.ofn` | both ontologies stay **consistent** |
//!
//! **HermiT oracle** (`test-reasoners/org.semanticweb.hermit-packaged-1.4.6.519-SNAPSHOT.jar`,
//! `--premise file://<abs> --conclusion file://<abs> --checkEntailment`) answers
//! `true` for all five subsumptions above and `-U` on the #38 fixture prints
//! `Classes equivalent to 'owl:Nothing': :E / owl:Nothing`; `-U` on both #39
//! fixtures prints `owl:Nothing` alone. `gh37_hermit_oracle_agrees_reproduces_the_5_entailments`
//! re-runs that oracle when Java and the vendored jar are present.
//!
//! **Root causes** (both fixed in owned files):
//!
//! * **#38** — the F-32 sweep only had the *complementary-pair* pre-filter, and
//!   the tableau probe could not see the clash either: `build_probe_tableau`
//!   left the witness without the `owl:Thing` label every other node carries, so
//!   `DisjointClasses(C owl:Thing)` never clashed on a probe. Fixed twice over —
//!   the witness now carries `owl:Thing` (`tableau/builder.rs`) and the sweep
//!   gained a syntactic `owl:Thing`-disjointness pre-filter
//!   (`classification.rs`).
//! * **#37** — the three classification engines compute the told-subsumption
//!   closure but do not all materialise the four elementary consequences; the
//!   projection in `ClassificationService::project_entailed_subsumptions` adds
//!   them (and the EL/profile finalisers run it too).
//!
//! **Controls:** the projection and the new pre-filter must not over-fire —
//! `U ≡ A ⊔ B` does not make the arms subsume each other, `D ≡ E ⊓ F` does not
//! make a conjunct subsume `D`, and a class merely disjoint with a *satisfiable*
//! class is not empty. Each of those is asserted below.
//!
//! Every measurement runs in a child process pinned to one engine
//! (`OXIDOWL_HYPER=0` traditional / `=1` hyper), so a single test exercises
//! both engines and reports which one failed.

use std::process::Command;

/// Marker that says "this process *is* an engine-pinned child" (its value is
/// the engine that child was started with).
const ENGINE_CHILD: &str = "GH37_CLASSIFICATION_TEST_ENGINE";

const P_INTERSECTION: &str = "tests/fixtures/gh37/intersection_equivalent.ofn";
const P_UNION: &str = "tests/fixtures/gh37/union_equivalent.ofn";
const P_TOP_GCI: &str = "tests/fixtures/gh37/thing_gci.ofn";
const P_SUBROLE: &str = "tests/fixtures/gh37/subrole_existential.ofn";
const P_DISJOINT_THING: &str = "tests/fixtures/gh38/disjoint_with_thing.ofn";
const P_NOMINAL: &str = "tests/fixtures/gh39/nominal_oneof_differents.ofn";
const P_DOLCE: &str = "tests/fixtures/gh39/dolce_universal_intersection.ofn";

const OWL_THING: &str = "http://www.w3.org/2002/07/owl#Thing";
const OWL_NOTHING: &str = "http://www.w3.org/2002/07/owl#Nothing";

/// IRIs asserted by the fixtures (kept here so a fixture edit fails loudly
/// instead of silently testing something else).
const LINE_BAR_GRAPH: &str = "http://ontology.dumontierlab.com/LineBarGraph";
const BAR_GRAPH: &str = "http://ontology.dumontierlab.com/BarGraph";
const LINE_GRAPH: &str = "http://ontology.dumontierlab.com/LineGraph";
const SCI_UNITS: &str = "http://sweet.jpl.nasa.gov/2.0/sciUnits.owl#";
const MATR: &str = "http://www.absoluteiri.edu/";
const C4584: &str = "http://www.absoluteiri.edu/RELAPPROXC4584";
const C4701: &str = "http://www.absoluteiri.edu/RELAPPROXC4701";
const C277: &str = "http://www.absoluteiri.edu/RELAPPROXC277";
const C278: &str = "http://www.absoluteiri.edu/RELAPPROXC278";
const EX_E: &str = "http://ex.org/E";

/// Run `body` once per engine in a child process.
///
/// Returns `Ok(true)` in a pinned child (run the assertions) and `Ok(false)` in
/// the parent, whose only job is to spawn one child per engine and fail if any
/// of them does.
fn under_both_engines(test_name: &str) -> Result<bool, Box<dyn std::error::Error>> {
    if std::env::var(ENGINE_CHILD).is_ok() {
        return Ok(true);
    }
    for engine in ["0", "1"] {
        let status = Command::new(std::env::current_exe()?)
            .env("OXIDOWL_HYPER", engine)
            .env(ENGINE_CHILD, engine)
            .arg(test_name)
            .arg("--exact")
            .arg("--nocapture")
            .status()?;
        assert!(
            status.success(),
            "OXIDOWL_HYPER={engine} child for {test_name} failed ({status})"
        );
    }
    Ok(false)
}

/// The engine this process was pinned to (empty in the parent).
fn engine() -> String {
    std::env::var(ENGINE_CHILD).unwrap_or_else(|_| "parent".to_string())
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
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "classification failed for {premise}:\n{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = std::fs::read_to_string(&out).expect("read classification output");
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("bad classification JSON: {e}\n{text}"))
}

/// `hierarchy[sub]` contains `sup`.
fn has_super(hierarchy: &serde_json::Value, sub: &str, sup: &str) -> bool {
    hierarchy
        .get(sub)
        .and_then(|sups| sups.as_array())
        .is_some_and(|sups| sups.iter().any(|s| s.as_str() == Some(sup)))
}

/// Assert `sub`'s published superclasses contain `sup`, naming the engine.
fn assert_super(hierarchy: &serde_json::Value, sub: &str, sup: &str) {
    assert!(
        has_super(hierarchy, sub, sup),
        "[engine {}] {sub} must be published as a subclass of {sup}; its superclasses are {:?}",
        engine(),
        hierarchy.get(sub)
    );
}

/// Run the CLI `check-entailment --premise … --conclusion …` and return whether
/// *every* conclusion axiom was entailed.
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

/// Write a functional-syntax ontology into a temp dir and return its path.
fn ofn(
    dir: &tempfile::TempDir,
    name: &str,
    body: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let path = dir.path().join(name);
    std::fs::write(&path, body)?;
    Ok(path.to_string_lossy().into_owned())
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
    Ok(line
        .split_whitespace()
        .next_back()
        .expect("verdict word")
        .to_string())
}

// ── GitHub #37 — classification must publish four elementary consequences ────

/// #37.1: `LineBarGraph ≡ BarGraph ⊓ LineGraph` ⇒ `LineBarGraph ⊑ BarGraph`
/// and `⊑ LineGraph`. The intersection operand used to be published as the
/// only subsumer, never decomposed into named edges.
#[test]
fn gh37_1_intersection_conjuncts_are_named_subsumers() -> Result<(), Box<dyn std::error::Error>> {
    if !under_both_engines("gh37_1_intersection_conjuncts_are_named_subsumers")? {
        return Ok(());
    }
    let hierarchy = classification(P_INTERSECTION);
    assert_super(&hierarchy, LINE_BAR_GRAPH, BAR_GRAPH);
    assert_super(&hierarchy, LINE_BAR_GRAPH, LINE_GRAPH);
    Ok(())
}

/// #37.2: `U ≡ BaseUnit ⊔ UnitDerived` ⇒ each disjunct is a subclass of `U`.
/// (`U ⊑ A ⊔ B` alone would not license this — only the *equivalence* does.)
#[test]
fn gh37_2_union_arms_are_subsumers_of_the_union() -> Result<(), Box<dyn std::error::Error>> {
    if !under_both_engines("gh37_2_union_arms_are_subsumers_of_the_union")? {
        return Ok(());
    }
    let u = &format!("{SCI_UNITS}BaseUnitOrUnitDerivedWithoutChangingOfDimension");
    let hierarchy = classification(P_UNION);
    assert_super(&hierarchy, &format!("{SCI_UNITS}BaseUnit"), u);
    assert_super(
        &hierarchy,
        &format!("{SCI_UNITS}UnitDerivedWithoutChangingOfDimension"),
        u,
    );
    Ok(())
}

/// #37.3: `⊤ ⊑ RELAPPROXC277` ⇒ *every* named class is a subclass of it. The
/// GCI was registered on `owl:Thing` only, and nothing records `X ⊑ ⊤`, so the
/// closure could never chain the two.
///
/// **Soundness + taxonomy-representation artifact (GH-37.3, verified 2026-12-05).**
/// `RELAPPROXC278 ⊑ RELAPPROXC277` is a **sound** entailment, not an
/// over-derivation — and it must **not** be removed:
///
/// * `SubClassOf(owl:Thing :RELAPPROXC277)` means `RELAPPROXC277 ≡ owl:Thing`,
///   so in *every* model `RELAPPROXC277` is the whole domain and trivially
///   contains `RELAPPROXC278` (a one-element model `M = {a}` with
///   `C277ᴹ = C278ᴹ = {a}` satisfies the GCI and the subsumption).
/// * Verified by two independent oracles: `oxidowl check-entailment` → **Entailed**
///   and the HermiT oracle (`run_oracle.sh hermit entailment …`) → **ENTAILED**.
///
/// The *references'* taxonomy JSON reports `[]` for this pair — that is a
/// **taxonomy-representation artifact, not a missing inference**: the reference
/// toolchains collapse nodes that are *equivalent to* `owl:Thing` (`C277 ≡ ⊤`)
/// into the top node and therefore emit no `C278 → C277` edge, even though the
/// entailment holds. OxidOWL keeps the explicit told edge (correct); the
/// divergence is in how each tool *serialises* a `⊤`-equivalent superclass.
/// Recorded here rather than in the oracle fixture, since the oracle
/// (`hermit entailment`) already answers ENTAILED and agrees.
#[test]
fn gh37_3_top_gci_reaches_every_named_class() -> Result<(), Box<dyn std::error::Error>> {
    if !under_both_engines("gh37_3_top_gci_reaches_every_named_class")? {
        return Ok(());
    }
    let hierarchy = classification(P_TOP_GCI);
    assert_super(&hierarchy, C278, C277);
    // …and `owl:Thing` itself keeps the told edge.
    assert_super(&hierarchy, OWL_THING, C277);
    Ok(())
}

/// #37.4: `R ⊑ R'` makes `∃R.C ⊑ ∃R'.C`, which composes with the chain the
/// existential heads — `RELAPPROXC4584 ⊑ ∃hasSubstance.X ⊑ ∃hasChemical.X ⊑
/// RELAPPROXC4701`. The A8 path documents this exact gap ("A8 path is
/// *incomplete* for role-hierarchy driven existential consequences").
#[test]
fn gh37_4_subrole_existential_propagates() -> Result<(), Box<dyn std::error::Error>> {
    if !under_both_engines("gh37_4_subrole_existential_propagates")? {
        return Ok(());
    }
    let hierarchy = classification(P_SUBROLE);
    assert_super(&hierarchy, C4584, C4701);
    Ok(())
}

/// The four projected edges must also be answerable by the subsumption oracle
/// — the projection is not allowed to publish something the tableau refuses.
#[test]
fn gh37_projected_edges_are_also_entailed_by_the_oracle() -> Result<(), Box<dyn std::error::Error>>
{
    if !under_both_engines("gh37_projected_edges_are_also_entailed_by_the_oracle")? {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let intersection = ofn(
        &dir,
        "intersection.ofn",
        &format!(
            "Prefix(:=<http://ontology.dumontierlab.com/>)\nOntology(\n SubClassOf(:LineBarGraph :BarGraph)\n SubClassOf(:LineBarGraph :LineGraph)\n)\n"
        ),
    )?;
    let union = ofn(
        &dir,
        "union.ofn",
        &format!(
            "Prefix(:=<http://sweet.jpl.nasa.gov/2.0/sciUnits.owl#>)\nOntology(\n SubClassOf(:BaseUnit :BaseUnitOrUnitDerivedWithoutChangingOfDimension)\n SubClassOf(:UnitDerivedWithoutChangingOfDimension :BaseUnitOrUnitDerivedWithoutChangingOfDimension)\n)\n"
        ),
    )?;
    let top = ofn(
        &dir,
        "top.ofn",
        &format!(
            "Prefix(:=<http://www.absoluteiri.edu/>)\nOntology(\n SubClassOf(:RELAPPROXC278 :RELAPPROXC277)\n)\n"
        ),
    )?;
    let subrole = ofn(
        &dir,
        "subrole.ofn",
        "Prefix(:=<http://sweet.jpl.nasa.gov/2.1/matr.owl#>)\nPrefix(p1:=<http://www.absoluteiri.edu/>)\nOntology(\n SubClassOf(p1:RELAPPROXC4584 p1:RELAPPROXC4701)\n)\n",
    )?;
    for (premise, conclusion, what) in [
        (P_INTERSECTION, intersection.as_str(), "#37.1"),
        (P_UNION, union.as_str(), "#37.2"),
        (P_TOP_GCI, top.as_str(), "#37.3"),
        (P_SUBROLE, subrole.as_str(), "#37.4"),
    ] {
        assert!(
            entails(premise, conclusion)?,
            "[engine {}] the oracle must agree with the projected edge {what}",
            engine()
        );
    }
    Ok(())
}

// ── GitHub #38 — `DisjointClasses(E owl:Thing)` must leave `E` empty ────────

/// The published hierarchy must carry `E ⊑ owl:Nothing`.
#[test]
fn gh38_disjoint_with_thing_is_published_as_unsatisfiable() -> Result<(), Box<dyn std::error::Error>>
{
    if !under_both_engines("gh38_disjoint_with_thing_is_published_as_unsatisfiable")? {
        return Ok(());
    }
    let hierarchy = classification(P_DISJOINT_THING);
    assert_super(&hierarchy, EX_E, OWL_NOTHING);
    Ok(())
}

/// `-c` (HermiT-style class classification) must print the unsatisfiable class
/// under `owl:Nothing`, not silently omit it.
#[test]
fn gh38_classification_output_shows_unsatisfiable_class() -> Result<(), Box<dyn std::error::Error>>
{
    if !under_both_engines("gh38_classification_output_shows_unsatisfiable_class")? {
        return Ok(());
    }
    let out = Command::new(env!("CARGO_BIN_EXE_oxidowl"))
        .args(["-c", P_DISJOINT_THING])
        .output()?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "[engine {}] `-c` failed:\n{stdout}\n{}",
        engine(),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        stdout.contains(
            "SubClassOf( <http://ex.org/E> owl:Nothing ) Declaration( Class( <http://ex.org/E> ) )"
        ),
        "[engine {}] `-c` must print {EX_E} under owl:Nothing:\n{stdout}",
        engine()
    );
    Ok(())
}

/// The same fixture through `unsatisfiable-classes` (HermiT `-U` parity) and
/// through the subsumption oracle — all three answers must agree.
#[test]
fn gh38_unsatisfiable_classes_and_oracle_agree() -> Result<(), Box<dyn std::error::Error>> {
    if !under_both_engines("gh38_unsatisfiable_classes_and_oracle_agree")? {
        return Ok(());
    }
    let out = Command::new(env!("CARGO_BIN_EXE_oxidowl"))
        .args(["unsatisfiable-classes", "-i", P_DISJOINT_THING])
        .output()?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(EX_E),
        "[engine {}] unsatisfiable-classes must list {EX_E}:\n{stdout}",
        engine()
    );

    let dir = tempfile::tempdir()?;
    let conclusion = ofn(
        &dir,
        "nothing.ofn",
        "Prefix(:=<http://ex.org/>)\nPrefix(owl:=<http://www.w3.org/2002/07/owl#>)\nOntology( SubClassOf(:E owl:Nothing) )\n",
    )?;
    assert!(
        entails(P_DISJOINT_THING, &conclusion)?,
        "[engine {}] `DisjointClasses(E owl:Thing)` must entail `E ⊑ owl:Nothing`",
        engine()
    );
    Ok(())
}

/// **Control for #38:** a class disjoint with a merely *satisfiable* class is
/// not empty. Guards the new sweep pre-filter against firing on any
/// `DisjointClasses` it sees.
#[test]
fn gh38_control_disjoint_with_a_satisfiable_class_is_not_empty()
-> Result<(), Box<dyn std::error::Error>> {
    if !under_both_engines("gh38_control_disjoint_with_a_satisfiable_class_is_not_empty")? {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let premise = ofn(
        &dir,
        "disjoint.ofn",
        "Prefix(:=<http://ex.org/>)\nOntology(\n Declaration(Class(:A)) Declaration(Class(:B))\n DisjointClasses(:A :B)\n)\n",
    )?;
    let hierarchy = classification(&premise);
    assert!(
        !has_super(&hierarchy, &format!("http://ex.org/A"), OWL_NOTHING),
        "[engine {}] `A` disjoint with the non-empty `B` must NOT be flagged unsatisfiable; \
         superclasses were {:?}",
        engine(),
        hierarchy.get("http://ex.org/A")
    );
    Ok(())
}

// ── GitHub #39 — nominals and universals must stay consistent ───────────────

/// #39 case 1: `C ≡ oneOf(9 individuals)` with 8 of them pairwise different is
/// consistent — nothing forces any individual *into* `C` (the class may be
/// empty, or the 9th individual may be identified with one of the 8).
#[test]
fn gh39_nominal_one_of_with_differents_stays_consistent() -> Result<(), Box<dyn std::error::Error>>
{
    if !under_both_engines("gh39_nominal_one_of_with_differents_stays_consistent")? {
        return Ok(());
    }
    assert_eq!(
        consistency(P_NOMINAL)?,
        "consistent",
        "[engine {}] {P_NOMINAL} must be consistent (HermiT -U reports only owl:Nothing)",
        engine()
    );
    Ok(())
}

/// #39 case 2: the DOLCE-Lite `∀`/intersection equivalences are consistent — no
/// individual is forced into a contradiction by them.
#[test]
fn gh39_dolce_universal_intersections_stay_consistent() -> Result<(), Box<dyn std::error::Error>> {
    if !under_both_engines("gh39_dolce_universal_intersections_stay_consistent")? {
        return Ok(());
    }
    assert_eq!(
        consistency(P_DOLCE)?,
        "consistent",
        "[engine {}] {P_DOLCE} must be consistent (HermiT -U reports only owl:Nothing)",
        engine()
    );
    Ok(())
}

/// **Control for #39:** a genuinely inconsistent nominal/universal fixture must
/// still be reported inconsistent, otherwise the two `consistent` verdicts
/// above would come from a blanket "everything is fine".
#[test]
fn gh39_control_inconsistent_fixture_stays_inconsistent() -> Result<(), Box<dyn std::error::Error>>
{
    if !under_both_engines("gh39_control_inconsistent_fixture_stays_inconsistent")? {
        return Ok(());
    }
    assert_eq!(
        consistency("tests/fixtures/w3c/WebOnt-description-logic-601.rdf")?,
        "inconsistent",
        "[engine {}] the inconsistent control must stay inconsistent",
        engine()
    );
    Ok(())
}

// ── Control for the #37 projection ──────────────────────────────────────────

/// The projection must not turn a *one-directional* structural fact into a
/// subsumption the axioms do not license: `U ≡ A ⊔ B` gives `A ⊑ U`, never
/// `A ⊑ B`, and `D ≡ E ⊓ F` gives `D ⊑ E`, never `E ⊑ D`.
#[test]
fn gh37_control_projection_does_not_over_derive() -> Result<(), Box<dyn std::error::Error>> {
    if !under_both_engines("gh37_control_projection_does_not_over_derive")? {
        return Ok(());
    }
    let dir = tempfile::tempdir()?;
    let union_arms = ofn(
        &dir,
        "union_arms.ofn",
        &format!(
            "Prefix(:=<http://sweet.jpl.nasa.gov/2.0/sciUnits.owl#>)\nOntology(\n SubClassOf(:BaseUnit :UnitDerivedWithoutChangingOfDimension)\n)\n"
        ),
    )?;
    let hierarchy = classification(P_UNION);
    assert!(
        !has_super(
            &hierarchy,
            &format!("{SCI_UNITS}BaseUnit"),
            &format!("{SCI_UNITS}UnitDerivedWithoutChangingOfDimension")
        ),
        "[engine {}] `U ≡ A ⊔ B` must NOT make `A ⊑ B`; superclasses were {:?}",
        engine(),
        hierarchy.get(&format!("{SCI_UNITS}BaseUnit"))
    );
    // The oracle agrees that the spurious edge is false.
    assert!(
        !entails(P_UNION, &union_arms)?,
        "[engine {}] the oracle must refuse `BaseUnit ⊑ UnitDerived…`",
        engine()
    );

    let hierarchy = classification(P_INTERSECTION);
    assert!(
        !has_super(&hierarchy, BAR_GRAPH, LINE_BAR_GRAPH),
        "[engine {}] `D ≡ E ⊓ F` must NOT make `E ⊑ D`; superclasses were {:?}",
        engine(),
        hierarchy.get(BAR_GRAPH)
    );
    Ok(())
}

// ── HermiT oracle ───────────────────────────────────────────────────────────

/// Re-run the HermiT oracle over the five #37/#38 entailments.
///
/// Skipped (loudly) when Java or the vendored jar is absent — the assertions
/// above are the gate; this is the independent ground truth they were derived
/// from.
#[test]
fn gh37_hermit_oracle_agrees_reproduces_the_5_entailments() -> Result<(), Box<dyn std::error::Error>>
{
    if !under_both_engines("gh37_hermit_oracle_agrees_reproduces_the_5_entailments")? {
        return Ok(());
    }
    let jar = std::path::Path::new(
        "test-reasoners/org.semanticweb.hermit-packaged-1.4.6.519-SNAPSHOT.jar",
    );
    if !jar.exists() {
        eprintln!(
            "SKIP (engine {}): HermiT jar not vendored at {jar:?}",
            engine()
        );
        return Ok(());
    }
    if Command::new("java").arg("-version").output().is_err() {
        eprintln!("SKIP (engine {}): `java` not on PATH", engine());
        return Ok(());
    }

    let root = std::env::current_dir()?;
    let uri = |p: &str| format!("file://{}", root.join(p).display());

    // The five subsumptions: premise, conclusion (in a temp file), label.
    let dir = tempfile::tempdir()?;
    let cases: Vec<(&str, String, &str)> = vec![
        (
            P_INTERSECTION,
            format!(
                "Prefix(:=<http://ontology.dumontierlab.com/>)\nOntology(\n SubClassOf(:LineBarGraph :BarGraph)\n SubClassOf(:LineBarGraph :LineGraph)\n)\n"
            ),
            "#37.1",
        ),
        (
            P_UNION,
            format!(
                "Prefix(:=<http://sweet.jpl.nasa.gov/2.0/sciUnits.owl#>)\nOntology(\n SubClassOf(:BaseUnit :BaseUnitOrUnitDerivedWithoutChangingOfDimension)\n SubClassOf(:UnitDerivedWithoutChangingOfDimension :BaseUnitOrUnitDerivedWithoutChangingOfDimension)\n)\n"
            ),
            "#37.2",
        ),
        (
            P_TOP_GCI,
            format!(
                "Prefix(:=<http://www.absoluteiri.edu/>)\nOntology(\n SubClassOf(:RELAPPROXC278 :RELAPPROXC277)\n)\n"
            ),
            "#37.3",
        ),
        (
            P_SUBROLE,
            "Prefix(:=<http://sweet.jpl.nasa.gov/2.1/matr.owl#>)\nPrefix(p1:=<http://www.absoluteiri.edu/>)\nOntology(\n SubClassOf(p1:RELAPPROXC4584 p1:RELAPPROXC4701)\n)\n"
                .to_string(),
            "#37.4",
        ),
        (
            P_DISJOINT_THING,
            "Prefix(:=<http://ex.org/>)\nPrefix(owl:=<http://www.w3.org/2002/07/owl#>)\nOntology( SubClassOf(:E owl:Nothing) )\n"
                .to_string(),
            "#38",
        ),
    ];

    for (index, (premise, conclusion, label)) in cases.iter().enumerate() {
        let conclusion_path = dir.path().join(format!("conclusion_{index}.ofn"));
        std::fs::write(&conclusion_path, conclusion)?;
        let out = Command::new("java")
            .arg("-jar")
            .arg(jar)
            .arg("--premise")
            .arg(uri(premise))
            .arg("--conclusion")
            .arg(format!("file://{}", conclusion_path.display()))
            .arg("--checkEntailment")
            .output()?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        // HermiT logs a caught parser exception before answering; the verdict is
        // the last non-stack-trace line.
        let verdict = stdout
            .lines()
            .rev()
            .find(|l| !l.trim_start().starts_with("at ") && !l.starts_with('['))
            .unwrap_or("")
            .trim();
        assert_eq!(
            verdict,
            "true",
            "[engine {}] HermiT must answer `true` for {label}; got {verdict:?}\n{stdout}",
            engine()
        );
    }
    Ok(())
}
