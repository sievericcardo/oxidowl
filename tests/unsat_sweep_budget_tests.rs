//! F-32 **budgeted unsatisfiable-class sweep** (F4 residual).
//!
//! The sweep's contract is *incomplete but never wrong*: only a proven
//! `Unsatisfiable` verdict ever becomes a `C ⊑ owl:Nothing` edge, and
//! truncation is recorded in `ClassificationCounters` rather than being
//! silent. What was missing was a bound on the *inside* of a single probe —
//! `ontologies-test/ore_ont_10006.owl` spent **636 s in one**, which is why
//! classification needed 645 s.
//!
//! `performance.unsat_sweep_probe_deadline_ms` (default **5000**) and
//! `performance.unsat_sweep_total_deadline_ms` (default **60000**) add that
//! bound. The executor already polls `TableauConfig::timeout` on every
//! expansion iteration and flips to `Unknown`, which the sweep maps to exactly
//! what it has always done with an undecidable probe: leave the class
//! unflagged. So a `⊑ owl:Nothing` edge still only ever comes from a proof.
//!
//! What the tests pin: (a) a tableau-proved class is still flagged at the
//! default budget; (b) a probe that outruns a tiny budget is **aborted**,
//! recorded as `bottom_sweep_probe_deadline_hits` and as
//! `bottom_sweep_truncated`, and produces **no new** `owl:Nothing` edge;
//! (c) a smaller budget can only ever *remove* flags; (d) the config default
//! and override; (e) a truncated sweep is incomplete, not wrong — the tableau
//! still answers the subsumption the truncated row lost.
//!
//! **F33:** the two compile-time caps that bound the *same* sweep —
//! `ClassificationService`'s `max_real_tableau_checks` / `max_real_tableau_time`
//! (512 checks / 250 ms) — are now the config keys
//! `performance.max_real_tableau_checks` / `performance.max_real_tableau_time_ms`
//! (serde-defaulted, so every existing config file stays byte-identical, `0` =
//! unlimited).  The (f)–(h) tests pin that the configured value *changes the
//! truncation signal* while the "incomplete, never wrong" contract holds: an
//! aborted or skipped probe leaves the class unflagged, never flagged wrong.

use oxidowl::{
    config::{PerformanceConfig, ReasonerConfig},
    core::reasoner::Reasoner,
    ontology::{Class, ClassExpression, IRI, Ontology},
};
use std::collections::HashSet;

const OWL_BOTTOM: &str = "http://www.w3.org/2002/07/owl#Nothing";
/// Ontologies used as sweep fixtures.
const FAST: &str = "/tmp/oxidowl-gh-sweep/fast.ofn";
const SLOW: &str = "ontologies-test/ore_ont_10009.owl";

fn named(iri: &str) -> ClassExpression {
    ClassExpression::Class(Class::new(IRI::new(iri)))
}

/// `A ⊑ B` with `A` disjoint from `B`: `A` is unsatisfiable, and nothing in the
/// syntactic pre-filters can see it, so the sweep has to run a **real probe**
/// for it. On this fixture the whole sweep takes <1 ms, so it never truncates
/// at the default budget — which is what makes it the right control for (a).
fn fast_fixture() -> &'static str {
    let dir = std::path::Path::new(FAST).parent().expect("parent");
    let _ = std::fs::create_dir_all(dir);
    std::fs::write(
        FAST,
        "Prefix(:=<http://e/>)\n\
         Prefix(owl:=<http://www.w3.org/2002/07/owl#>)\n\
         Ontology(\n\
         \x20 Declaration(Class(:A))\n\
         \x20 Declaration(Class(:B))\n\
         \x20 DisjointClasses(:A :B)\n\
         \x20 SubClassOf(:A :B)\n\
         )\n",
    )
    .expect("write fast fixture");
    FAST
}

/// Classify `premise` under `cfg` and return `(flagged, counters)`.
fn classify_cfg(
    premise: &str,
    cfg: ReasonerConfig,
) -> (
    HashSet<String>,
    oxidowl::core::reasoner::results::ClassificationCounters,
) {
    let mut reasoner = Reasoner::new(cfg).expect("reasoner");
    // Stage as `.ofn`: `Ontology::from_file(.., None)` picks the parser from the
    // extension, and `ore_ont_10009.owl` is functional syntax under a `.owl`
    // name (which routes to the OWL/XML parser).
    let staged_dir = tempfile::tempdir().expect("staging dir");
    let staged = staged_dir.path().join("ontology.ofn");
    std::fs::copy(premise, &staged).expect("stage fixture");
    reasoner
        .load_ontology(
            Ontology::from_file(staged.to_str().expect("utf8"), None).expect("parse ontology"),
        )
        .expect("load ontology");
    let result = reasoner.classify().expect("classify");
    let bottom = named(OWL_BOTTOM);
    let flagged = result
        .hierarchy
        .iter()
        .filter(|(_, sups)| sups.contains(&bottom))
        .map(|(sub, _)| sub.to_string())
        .collect();
    (flagged, result.counters)
}

/// Classify `premise` with an optional probe-deadline override and return
/// `(flagged, truncated, probe_deadline_hits)`.
fn classify(premise: &str, probe_deadline_ms: Option<u64>) -> (HashSet<String>, bool, usize) {
    let mut cfg = ReasonerConfig::default();
    if let Some(ms) = probe_deadline_ms {
        cfg.performance.unsat_sweep_probe_deadline_ms = ms;
    }
    let (flagged, counters) = classify_cfg(premise, cfg);
    (
        flagged,
        counters.bottom_sweep_truncated,
        counters.bottom_sweep_probe_deadline_hits,
    )
}

// ── (a) a tableau-proved class is still flagged at the default budget ──────

#[test]
fn default_budget_still_flags_a_tableau_proved_class() {
    let (flagged, truncated, hits) = classify(fast_fixture(), None);
    assert!(
        flagged.contains("http://e/A"),
        "the default budget must not suppress a real proof: `A` is unsatisfiable \
         (`A ⊑ B`, `A` disjoint from `B`) and must carry `owl:Nothing`; \
         flagged = {flagged:?}"
    );
    assert!(
        !truncated && hits == 0,
        "a sweep this small must finish inside the pre-existing budgets \
         (truncated = {truncated}, probe_deadline_hits = {hits})"
    );
}

// ── (b) a probe that outruns the budget is aborted and recorded ─────────────

#[test]
fn tiny_probe_deadline_aborts_a_slow_probe_and_records_truncation() {
    // Precondition on a fixture whose probes fit the budget: at the default
    // configuration nothing is aborted.  (The `SLOW` fixture is *not* usable
    // for this: the effective per-probe deadline is the smaller of the 5 s
    // per-probe budget and the sweep's `max_real_tableau_time_ms` share, so
    // a probe that overruns the shrinking share is aborted even at default —
    // that is the bound that keeps one slow class from dominating a run.)
    let (_, default_truncated, default_hits) = classify(fast_fixture(), None);
    assert!(
        !default_truncated && default_hits == 0,
        "a sweep this small must finish inside the default budgets without an \
         abort (truncated = {default_truncated}, probe_deadline_hits = {default_hits})"
    );

    let (tiny_flagged, tiny_truncated, tiny_hits) = classify(SLOW, Some(1));
    assert!(
        tiny_hits > 0,
        "a 1 ms budget must abort the sweep's slow probes and count them \
         (bottom_sweep_probe_deadline_hits)"
    );
    assert!(
        tiny_truncated,
        "an aborted probe must set `ClassificationCounters::bottom_sweep_truncated`"
    );
    // The abort may only *lose* flags — an aborted probe is an `Unknown`, never
    // a proof of unsatisfiability, so it can never add a `⊑ owl:Nothing` edge.
    let (default_flagged, _, _) = classify(SLOW, None);
    let added: Vec<&String> = tiny_flagged.difference(&default_flagged).collect();
    assert!(
        added.is_empty(),
        "an aborted probe must leave the class unflagged, not invent a flag: \
         newly added = {added:?} (default = {default_flagged:?})"
    );
}

// ── (c) a smaller budget can only ever remove flags ─────────────────────────

#[test]
fn a_smaller_budget_only_removes_flags_and_never_adds_one() {
    for premise in [fast_fixture(), SLOW] {
        let (default_flagged, _, _) = classify(premise, None);
        for ms in [1u64, 10, 100, 1_000, 5_000] {
            let (tiny_flagged, _, _) = classify(premise, Some(ms));
            let added: Vec<&String> = tiny_flagged.difference(&default_flagged).collect();
            assert!(
                added.is_empty(),
                "changing only the sweep deadline may never *add* a \
                 `C ⊑ owl:Nothing` edge: {premise} @ {ms} ms added {added:?} \
                 (default = {default_flagged:?})"
            );
        }
    }
}

// ── (d) config defaults and overrides ──────────────────────────────────────

#[test]
fn sweep_budget_config_defaults_and_overrides() {
    let defaults = PerformanceConfig::default();
    assert_eq!(defaults.unsat_sweep_probe_deadline_ms, 5_000);
    assert_eq!(defaults.unsat_sweep_total_deadline_ms, 60_000);
    assert_eq!(
        defaults.unsat_sweep_probe_deadline(),
        Some(std::time::Duration::from_millis(5_000)),
        "the default budget must be active, not disabled"
    );
    assert_eq!(
        defaults.unsat_sweep_total_deadline(),
        Some(std::time::Duration::from_millis(60_000))
    );

    // A `[performance]` table that omits both fields keeps the defaults
    // (container-level `#[serde(default)]`).
    let partial: ReasonerConfig =
        toml::from_str("[performance]\nworker_threads = 2\n").expect("parse partial table");
    assert_eq!(partial.performance.unsat_sweep_probe_deadline_ms, 5_000);
    assert_eq!(partial.performance.unsat_sweep_total_deadline_ms, 60_000);

    // …and an explicit override wins.
    let overridden: ReasonerConfig = toml::from_str(
        "[performance]\nunsat_sweep_probe_deadline_ms = 1234\n\
         unsat_sweep_total_deadline_ms = 77\n",
    )
    .expect("parse override");
    assert_eq!(
        overridden.performance.unsat_sweep_probe_deadline(),
        Some(std::time::Duration::from_millis(1234))
    );
    assert_eq!(
        overridden.performance.unsat_sweep_total_deadline(),
        Some(std::time::Duration::from_millis(77))
    );

    // `0` disables the bound (the pre-F4, unbounded behaviour).
    let disabled: ReasonerConfig =
        toml::from_str("[performance]\nunsat_sweep_probe_deadline_ms = 0\n").expect("parse 0");
    assert_eq!(disabled.performance.unsat_sweep_probe_deadline(), None);
}

// ── (e) a truncated sweep is incomplete, not wrong ──────────────────────────

#[test]
fn a_truncated_sweep_is_incomplete_not_wrong() {
    let dir = tempfile::tempdir().expect("tempdir");
    let premise = dir.path().join("fast.ofn");
    std::fs::copy(fast_fixture(), &premise).expect("copy premise");
    let conclusion = dir.path().join("nothing.ofn");
    std::fs::write(
        &conclusion,
        "Prefix(:=<http://e/>)\n\
         Prefix(owl:=<http://www.w3.org/2002/07/owl#>)\n\
         Ontology( SubClassOf(:A owl:Nothing) )\n",
    )
    .expect("write conclusion");

    let out = std::process::Command::new(env!("CARGO_BIN_EXE_oxidowl"))
        .args([
            "check-entailment",
            "--premise",
            premise.to_str().expect("utf8"),
            "--conclusion",
            conclusion.to_str().expect("utf8"),
        ])
        .output()
        .expect("run check-entailment");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout
            .lines()
            .any(|l| l.starts_with("Result: ") && l.contains(" entails ")),
        "the tableau must still entail `A ⊑ owl:Nothing` — a sweep truncated by the \
         budget loses a classification row, it never produces a wrong one:\n{stdout}"
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// F33 — the real-tableau caps (512 checks / 250 ms) are configurable too
// ═══════════════════════════════════════════════════════════════════════════

/// A fixture whose sweep runs **several** probes: `A` is tableau-proved
/// unsatisfiable while `B` and `C` are satisfiable and pass every
/// syntactic pre-filter, so at least three classes reach a probe — exactly
/// what makes a *count* cap observable (`fast_fixture` alone could be
/// covered by a single probe).
fn multi_probe_fixture() -> &'static str {
    const PATH: &str = "/tmp/oxidowl-gh-sweep/multi.ofn";
    let dir = std::path::Path::new(PATH).parent().expect("parent");
    let _ = std::fs::create_dir_all(dir);
    std::fs::write(
        PATH,
        "Prefix(:=<http://e/>)\n\
         Prefix(owl:=<http://www.w3.org/2002/07/owl#>)\n\
         Ontology(\n\
         \x20 Declaration(Class(:A))\n\
         \x20 Declaration(Class(:B))\n\
         \x20 Declaration(Class(:C))\n\
         \x20 DisjointClasses(:A :B)\n\
         \x20 SubClassOf(:A :B)\n\
         \x20 SubClassOf(:C :B)\n\
         )\n",
    )
    .expect("write multi fixture");
    PATH
}

// ── (f) the configured cap changes the truncation signal ────────────────────

#[test]
fn configured_real_tableau_check_cap_changes_the_truncation_signal() {
    let (default_flagged, default_counters) =
        classify_cfg(multi_probe_fixture(), ReasonerConfig::default());
    assert!(
        !default_counters.bottom_sweep_truncated,
        "the default 512-check cap must not truncate a three-class sweep \
         (checks = {})",
        default_counters.bottom_satisfiability_checks
    );
    assert!(
        default_counters.bottom_satisfiability_checks >= 2,
        "fixture must run at least two probes so truncation is observable \
         (checks = {})",
        default_counters.bottom_satisfiability_checks
    );
    assert!(
        default_flagged.contains("http://e/A"),
        "`A` must be flagged at the default budget"
    );

    // One probe only: the sweep must stop before the second class and *say so*.
    let mut cfg = ReasonerConfig::default();
    cfg.performance.max_real_tableau_checks = 1;
    let (capped_flagged, capped_counters) = classify_cfg(multi_probe_fixture(), cfg);
    assert!(
        capped_counters.bottom_sweep_truncated,
        "the configured `performance.max_real_tableau_checks = 1` must change \
         the truncation signal"
    );
    assert_eq!(
        capped_counters.bottom_satisfiability_checks, 1,
        "exactly one probe may run under a cap of one"
    );
    assert!(
        capped_flagged.contains("http://e/A"),
        "the proof that did run must be kept — an early truncation is \
         incomplete, never wrong (flagged = {capped_flagged:?})"
    );
    let added: Vec<&String> = capped_flagged.difference(&default_flagged).collect();
    assert!(
        added.is_empty(),
        "a smaller cap may only remove flags, never invent one: {added:?}"
    );
}

// ── (g) config defaults, serde round-trip, `0` = unlimited ──────────────────

#[test]
fn real_tableau_cap_config_defaults_and_overrides() {
    let defaults = PerformanceConfig::default();
    assert_eq!(defaults.max_real_tableau_checks, 512);
    assert_eq!(defaults.max_real_tableau_time_ms, 250);
    assert_eq!(defaults.real_tableau_check_limit(), 512);
    assert_eq!(
        defaults.real_tableau_time_limit(),
        std::time::Duration::from_millis(250),
        "the default budget must be active, not disabled"
    );

    // A `[performance]` table that omits both fields keeps the defaults
    // (container-level `#[serde(default)]` → existing config files stay
    // byte-identical).
    let partial: ReasonerConfig =
        toml::from_str("[performance]\nworker_threads = 2\n").expect("parse partial table");
    assert_eq!(partial.performance.max_real_tableau_checks, 512);
    assert_eq!(partial.performance.max_real_tableau_time_ms, 250);

    // …and an explicit override wins and reaches the effective limits.
    let overridden: ReasonerConfig = toml::from_str(
        "[performance]\nmax_real_tableau_checks = 7\nmax_real_tableau_time_ms = 42\n",
    )
    .expect("parse override");
    assert_eq!(overridden.performance.real_tableau_check_limit(), 7);
    assert_eq!(
        overridden.performance.real_tableau_time_limit(),
        std::time::Duration::from_millis(42)
    );

    // `0` disables the bound (unlimited), it does *not* mean "zero budget".
    let unlimited: ReasonerConfig = toml::from_str(
        "[performance]\nmax_real_tableau_checks = 0\nmax_real_tableau_time_ms = 0\n",
    )
    .expect("parse 0");
    assert_eq!(unlimited.performance.real_tableau_check_limit(), usize::MAX);
    assert_eq!(
        unlimited.performance.real_tableau_time_limit(),
        std::time::Duration::MAX
    );
}

// ── (h) the time cap is the same budget, wired the same way ─────────────────

#[test]
fn configured_real_tableau_time_cap_truncates_and_only_removes_flags() {
    // This fixture's sweep needs more than 250 ms in total, so it truncates
    // at the default budget too — what the configured cap changes is *how
    // far* the sweep gets (one probe instead of many).
    let (default_flagged, default_counters) = classify_cfg(SLOW, ReasonerConfig::default());
    assert!(
        default_counters.bottom_satisfiability_checks >= 2,
        "precondition: the default 250 ms budget must cover at least two \
         probes (checks = {})",
        default_counters.bottom_satisfiability_checks
    );

    let mut cfg = ReasonerConfig::default();
    cfg.performance.max_real_tableau_time_ms = 1;
    let (capped_flagged, capped_counters) = classify_cfg(SLOW, cfg);
    assert!(
        capped_counters.bottom_sweep_truncated,
        "the configured `performance.max_real_tableau_time_ms = 1` must \
         truncate after the first probe overruns it"
    );
    assert_eq!(
        capped_counters.bottom_satisfiability_checks, 1,
        "one probe already overruns a 1 ms budget, so no second probe may start"
    );
    assert!(
        capped_counters.bottom_satisfiability_checks
            < default_counters.bottom_satisfiability_checks,
        "the configured value must change how far the sweep gets \
         (capped = {}, default = {})",
        capped_counters.bottom_satisfiability_checks,
        default_counters.bottom_satisfiability_checks
    );
    let added: Vec<&String> = capped_flagged.difference(&default_flagged).collect();
    assert!(
        added.is_empty(),
        "an earlier time cap may only remove flags, never invent one: {added:?}"
    );
}

// ── (i) `0` = unlimited must not panic `classify()` (security review F-3) ──

/// `performance.max_real_tableau_time_ms = 0` documents "no budget".  The
/// unlimited sentinel (`Duration::MAX`) used to be **added to an `Instant`**
/// at both deadline sites — `phase3_start + max_real_tableau_time` (phase-3
/// probe budget) and `Instant::now() + max_real_tableau_time`
/// (top-equivalence derivation) — which overflows, so `classify()` panicked
/// (`overflow when adding duration to instant`).  Both sites now
/// `checked_add`, and `None` means exactly what the key says: **no
/// deadline** (the budget type is already `Option<Instant>`).
#[test]
fn unlimited_real_tableau_budget_does_not_panic_classify() {
    let mut cfg = ReasonerConfig::default();
    cfg.performance.max_real_tableau_checks = 0;
    cfg.performance.max_real_tableau_time_ms = 0;
    cfg.performance.max_type_candidates = 0;
    assert_eq!(
        cfg.performance.real_tableau_time_limit(),
        std::time::Duration::MAX,
        "`0` maps to the unlimited sentinel"
    );
    // `0` is the documented escape hatch, so it must load from a config file
    // too (`load_from_file` is the entry point that runs `validate()`).
    cfg.validate()
        .expect("`max_real_tableau_time_ms = 0` must be a valid configuration");

    // (a) the shape from the finding: an empty ontology
    let mut empty = Reasoner::new(cfg.clone()).expect("reasoner");
    empty
        .load_ontology(Ontology::new())
        .expect("load empty ontology");
    let _ = empty.classify().expect("classify an empty ontology");

    // (b) a tiny ontology so *both* deadline sites really execute: the
    //     phase-3 probe budget is set unconditionally at the start of phase 3
    //     and the top-equivalence derivation runs after the sweep.
    let dir = tempfile::tempdir().expect("tempdir");
    let premise = dir.path().join("tiny.ofn");
    std::fs::write(
        &premise,
        "Prefix(:=<http://e/>)\n\
         Prefix(owl:=<http://www.w3.org/2002/07/owl#>)\n\
         Ontology(\n\
         \x20 Declaration(Class(:A))\n\
         \x20 Declaration(Class(:B))\n\
         \x20 SubClassOf(:A :B)\n\
         \x20 DisjointClasses(:A :B)\n\
         )\n",
    )
    .expect("write tiny fixture");
    let ontology = Ontology::from_file(premise.to_str().expect("utf8"), None).expect("parse");
    let mut reasoner = Reasoner::new(cfg).expect("reasoner");
    reasoner.load_ontology(ontology).expect("load");
    let result = reasoner.classify().expect("classify must not panic");
    // The sweep still runs under the unlimited budget: `A` is unsatisfiable
    // (`A ⊑ B`, `A` disjoint from `B`) and must be flagged either way.
    let bottom = named(OWL_BOTTOM);
    assert!(
        result
            .hierarchy
            .iter()
            .any(|(sub, sups)| sub.to_string() == "http://e/A" && sups.contains(&bottom)),
        "the unlimited budget must not change the verdict: A must stay flagged"
    );
}
