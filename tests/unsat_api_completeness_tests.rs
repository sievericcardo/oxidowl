//! Completeness of the explicit `getUnsatisfiableClasses` API (HermiT parity).
//!
//! The F-32 sweep inside classification is intentionally budgeted
//! (`performance.max_real_tableau_checks` = 512 / `max_real_tableau_time_ms` =
//! 250) so classification latency does not regress on large ontologies. The
//! explicit API must not inherit that budget: it returns **every** named class
//! entailed `⊑ owl:Nothing`, including classes the sweep skipped.
//!
//! RED-before (recorded on the unpatched tree with the 600-class fixture below):
//! classification truncated at 512 probes and left `X0599` (sorted last,
//! unsatisfiable via a real tableau) unflagged; the OWLAPI answer contained
//! `X0599` but **omitted `owl:Nothing`** whenever another class was bottom —
//! i.e. it was not HermiT's bottom-equivalence node set. The fix completes the
//! API sweep independently of the classification budget and always includes
//! `owl:Nothing`; `owl:Nothing` inclusion is the deterministic red assertion
//! in [`owl_nothing_is_always_in_the_api_answer`].
//!
//! The optional `performance.max_unsat_api_checks` bound (default `0` =
//! unlimited) is a documented opt-out, never a silent one: it warns naming the
//! key and increments `ReasoningStatistics::unsat_api_truncations`.

#[path = "helpers/mod.rs"]
mod helpers;

use oxidowl::{
    InferenceType, OWLReasoner, OWLReasonerConfiguration, TableauOWLReasoner,
    config::{PerformanceConfig, ReasonerConfig},
    core::reasoner::Reasoner,
    ontology::{Class, ClassExpression, IRI, Ontology},
    parsers::functional,
};
use std::{
    path::Path,
    sync::{
        Arc, RwLock,
        atomic::{AtomicUsize, Ordering},
    },
};

const EX: &str = "http://unsat-api.example.org/";
const OWL_BOTTOM: &str = "http://www.w3.org/2002/07/owl#Nothing";

fn named(iri: &str) -> ClassExpression {
    ClassExpression::Class(Class::new(IRI::new(iri)))
}

fn bottom() -> ClassExpression {
    named(OWL_BOTTOM)
}

/// 600 named classes (more than the old 512-check budget) with the genuinely
/// unsatisfiable class sorted *last*: `X0599 ⊑ B` and `X0599` disjoint from `B`
/// need a real satisfiability tableau (no told `⊑ owl:Nothing` edge, no
/// complementary-pair pre-filter). `E` is bottom via `owl:Thing`-disjointness.
fn budget_fixture_text() -> String {
    let mut text = String::new();
    text.push_str("Prefix(:=<http://unsat-api.example.org/>)\n");
    text.push_str("Prefix(owl:=<http://www.w3.org/2002/07/owl#>)\n");
    text.push_str("Ontology(\n");
    for idx in 0..600 {
        text.push_str(&format!(" Declaration(Class(:X{idx:04}))\n"));
    }
    text.push_str(" Declaration(Class(:B))\n");
    text.push_str(" Declaration(Class(:E))\n");
    text.push_str(" SubClassOf(:X0599 :B)\n");
    text.push_str(" DisjointClasses(:X0599 :B)\n");
    text.push_str(" DisjointClasses(:E owl:Thing)\n");
    text.push_str(")\n");
    text
}

fn budget_fixture() -> Ontology {
    functional::parse(&budget_fixture_text()).expect("parse 600-class functional fixture")
}

fn onto_ref(ont: Ontology) -> Arc<RwLock<Ontology>> {
    Arc::new(RwLock::new(ont))
}

fn api_reasoner(ont: Ontology) -> TableauOWLReasoner {
    TableauOWLReasoner::new(onto_ref(ont), OWLReasonerConfiguration::default())
        .expect("TableauOWLReasoner::new")
}

fn is_bottom_class(ce: &ClassExpression) -> bool {
    ce.to_string().contains("X0599") || ce.to_string().contains("/E")
}

// ── API completeness beyond the classification budget ───────────────────────

#[test]
fn api_is_complete_when_the_classification_sweep_is_truncated() {
    let ont = budget_fixture();
    let target = named(&format!("{EX}X0599"));

    // Precondition: the *classification* sweep really is budgeted and misses
    // the class beyond 512 probes. This contract is unchanged by the fix.
    let mut core = Reasoner::new(ReasonerConfig::default()).expect("core reasoner");
    core.load_ontology(ont.clone()).expect("load");
    let classified = core.classify().expect("classify");
    assert!(
        classified.counters.bottom_sweep_truncated,
        "the 600-class fixture must truncate the classification sweep"
    );
    assert!(
        !classified.unsat.contains(&target),
        "the budgeted classification sweep must miss X0599 (precondition)"
    );

    // The explicit API does not: core and OWLAPI both return it, E (proved by
    // the sweep) and owl:Nothing.
    let core_api = core.get_unsatisfiable_classes().expect("core API");
    assert!(core_api.contains(&target), "core API must find X0599");
    assert!(
        core_api.contains(&named(&format!("{EX}E"))),
        "a class already published bottom must stay in the answer"
    );
    assert!(core_api.contains(&bottom()), "owl:Nothing must be included");
    assert!(
        !core_api.iter().any(|c| c.to_string().contains("X0000")),
        "a satisfiable class must never be reported"
    );

    let node = api_reasoner(ont)
        .get_unsatisfiable_classes()
        .expect("OWLAPI get_unsatisfiable_classes");
    assert!(node.contains(&target), "OWLAPI must find X0599");
    assert!(
        node.contains(&named(&format!("{EX}E"))),
        "OWLAPI must keep the sweep-proved bottom class"
    );
    assert!(node.contains(&bottom()), "OWLAPI must include owl:Nothing");
    assert!(
        !node.contains(&named(&format!("{EX}X0000"))),
        "a satisfiable class must never be reported"
    );
}

/// Deterministic RED-before: the old OWLAPI answer returned only the other
/// bottom classes and dropped `owl:Nothing` (it special-cased the *empty* set
/// only). HermiT always includes the bottom marker in this node set.
#[test]
fn owl_nothing_is_always_in_the_api_answer() {
    let text = "Prefix(:=<http://unsat-api.example.org/>)\n\
                Prefix(owl:=<http://www.w3.org/2002/07/owl#>)\n\
                Ontology( Declaration(Class(:A)) Declaration(Class(:B))\n\
                \x20 SubClassOf(:A :B) DisjointClasses(:A :B) )\n";
    let ont = functional::parse(text).expect("parse");
    let target = named(&format!("{EX}A"));

    let node = api_reasoner(ont.clone())
        .get_unsatisfiable_classes()
        .expect("OWLAPI");
    assert!(node.contains(&target));
    assert!(
        node.contains(&bottom()),
        "owl:Nothing must be present even when other classes are bottom"
    );

    let mut core = Reasoner::new(ReasonerConfig::default()).expect("core");
    core.load_ontology(ont).expect("load");
    let core_api = core.get_unsatisfiable_classes().expect("core API");
    assert!(core_api.contains(&bottom()));
    assert!(core_api.contains(&target));
}

/// An empty ontology still answers with exactly `owl:Nothing` (explicit fast
/// path), through both APIs and with the bottom-node shape preserved.
#[test]
fn empty_ontology_fast_path_is_owl_nothing_only() {
    let node = api_reasoner(Ontology::new())
        .get_unsatisfiable_classes()
        .expect("OWLAPI");
    assert!(node.is_bottom_node());
    assert_eq!(node.get_entities().len(), 1);
    assert!(node.contains(&bottom()));

    let mut core = Reasoner::new(ReasonerConfig::default()).expect("core");
    core.load_ontology(Ontology::new()).expect("load");
    assert_eq!(
        core.get_unsatisfiable_classes().expect("core API"),
        vec![bottom()]
    );
}

/// Classes already proved `⊑ owl:Nothing` by the published hierarchy must not
/// cost another satisfiability probe ("no tableau per pair").
#[test]
fn published_bottom_equivalents_are_included_without_extra_probes() {
    let text = "Prefix(:=<http://unsat-api.example.org/>)\n\
                Prefix(owl:=<http://www.w3.org/2002/07/owl#>)\n\
                Ontology( Declaration(Class(:Bottom)) Declaration(Class(:Good))\n\
                \x20 EquivalentClasses(:Bottom owl:Nothing) )\n";
    let ont = functional::parse(text).expect("parse");
    let mut core = Reasoner::new(ReasonerConfig::default()).expect("core");
    core.load_ontology(ont).expect("load");
    core.classify().expect("classify publishes the bottom edge");

    let before = core.get_statistics().satisfiability_checks;
    let answer = core.get_unsatisfiable_classes().expect("core API");
    let after = core.get_statistics().satisfiability_checks;

    assert!(
        answer.contains(&named(&format!("{EX}Bottom"))),
        "an equivalent-to-bottom class must be reported"
    );
    assert!(answer.contains(&bottom()));
    assert!(
        !answer.contains(&named(&format!("{EX}Good"))),
        "a satisfiable class must not be reported"
    );
    assert_eq!(
        after - before,
        1,
        "only Good is probed: Bottom is already proved bottom by the hierarchy \
         (probes = {})",
        after - before
    );
}

// ── Configured opt-out: loud, countable, never silent ────────────────────────

static KNOB_WARNINGS: AtomicUsize = AtomicUsize::new(0);
static LOGGER_READY: AtomicUsize = AtomicUsize::new(0);
static LOGGER_INIT: std::sync::Once = std::sync::Once::new();

struct KnobWarnLogger;
impl log::Log for KnobWarnLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Warn
    }
    fn log(&self, record: &log::Record<'_>) {
        if record.level() == log::Level::Warn
            && record
                .args()
                .to_string()
                .contains("performance.max_unsat_api_checks")
        {
            KNOB_WARNINGS.fetch_add(1, Ordering::Relaxed);
        }
    }
    fn flush(&self) {}
}
static LOGGER: KnobWarnLogger = KnobWarnLogger;

fn init_warn_counter() {
    LOGGER_INIT.call_once(|| {
        let installed = log::set_logger(&LOGGER).is_ok();
        LOGGER_READY.store(usize::from(installed), Ordering::Relaxed);
        log::set_max_level(log::LevelFilter::Trace);
    });
}

#[test]
fn bounded_api_is_a_signalled_subset_and_zero_is_complete() {
    init_warn_counter();
    assert_eq!(
        LOGGER_READY.load(Ordering::Relaxed),
        1,
        "the test logger must be installed to observe the warn!"
    );

    let text = "Prefix(:=<http://unsat-api.example.org/>)\n\
                Prefix(owl:=<http://www.w3.org/2002/07/owl#>)\n\
                Ontology( Declaration(Class(:A)) Declaration(Class(:B)) Declaration(Class(:Z))\n\
                \x20 SubClassOf(:Z :B) DisjointClasses(:Z :B) )\n";
    let ont = functional::parse(text).expect("parse");
    let target = named(&format!("{EX}Z"));

    // Lexicographic order: A, B, Z. A bound of 1 probes only A, so Z is
    // missing: a documented, signalled opt-out.
    let mut bounded = api_reasoner(ont.clone());
    bounded
        .set_performance_config(PerformanceConfig {
            max_unsat_api_checks: 1,
            ..PerformanceConfig::default()
        })
        .expect("set_performance_config");
    let warnings_before = KNOB_WARNINGS.load(Ordering::Relaxed);
    let subset = bounded.get_unsatisfiable_classes().expect("bounded API");
    assert!(
        !subset.contains(&target),
        "with max_unsat_api_checks = 1 the API returns a subset"
    );
    assert!(subset.contains(&bottom()), "owl:Nothing is always present");
    assert_eq!(bounded.unsat_api_truncated(), 1, "truncation is observable");
    assert_eq!(
        bounded.reasoning_statistics().unsat_api_truncations,
        1,
        "ReasoningStatistics counter must increment"
    );
    assert!(
        KNOB_WARNINGS.load(Ordering::Relaxed) > warnings_before,
        "the warning must name performance.max_unsat_api_checks"
    );
    bounded
        .precompute_inferences(&[InferenceType::DisjointClasses])
        .expect("precompute");
    assert!(
        !bounded.is_precomputed(InferenceType::DisjointClasses),
        "a truncated bottom set is not a precomputed DisjointClasses answer"
    );

    // Same ontology, `0` = unlimited: complete answer, no signal, truthful
    // precomputation.
    let mut complete = api_reasoner(ont);
    complete
        .set_performance_config(PerformanceConfig {
            max_unsat_api_checks: 0,
            ..PerformanceConfig::default()
        })
        .expect("set_performance_config");
    let warnings_before = KNOB_WARNINGS.load(Ordering::Relaxed);
    let full = complete.get_unsatisfiable_classes().expect("complete API");
    assert!(full.contains(&target), "0 = unlimited must find Z");
    assert!(full.contains(&bottom()));
    assert_eq!(complete.unsat_api_truncated(), 0);
    assert_eq!(complete.reasoning_statistics().unsat_api_truncations, 0);
    assert_eq!(
        KNOB_WARNINGS.load(Ordering::Relaxed),
        warnings_before,
        "unlimited mode never warns"
    );
    complete
        .precompute_inferences(&[InferenceType::DisjointClasses])
        .expect("precompute");
    assert!(complete.is_precomputed(InferenceType::DisjointClasses));
}

#[test]
fn config_default_is_complete() {
    let defaults = PerformanceConfig::default();
    assert_eq!(defaults.max_unsat_api_checks, 0);
    assert_eq!(defaults.unsat_api_check_limit(), usize::MAX);
    let parsed: ReasonerConfig =
        toml::from_str("[performance]\nmax_unsat_api_checks = 2\n").expect("parse config");
    assert_eq!(parsed.performance.unsat_api_check_limit(), 2);
}

// ── Controls: gates and entailment are unchanged ────────────────────────────

#[test]
fn consistency_and_inconsistent_ontology_gate_are_unchanged() {
    let consistent = budget_fixture();
    assert!(
        api_reasoner(consistent.clone())
            .is_consistent()
            .expect("is_consistent"),
        "the 600-class fixture stays consistent"
    );

    let inconsistent = functional::parse(
        "Prefix(owl:=<http://www.w3.org/2002/07/owl#>)\n\
         Ontology( SubClassOf(owl:Thing owl:Nothing) )\n",
    )
    .expect("parse inconsistent ontology");
    let api = api_reasoner(inconsistent);
    assert!(
        !api.is_consistent().expect("is_consistent"),
        "ex-falso consistency is unchanged"
    );
    assert!(
        api.get_unsatisfiable_classes().is_err(),
        "the HermiT-style inconsistent-ontology gate on queries is unchanged"
    );
}

// ── HermiT oracle on the red-before fixture ─────────────────────────────────

#[test]
fn hermit_oracle_reports_the_beyond_budget_class_bottom_equivalent() {
    let jar = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("test-reasoners/org.semanticweb.hermit-packaged-1.4.6.519-SNAPSHOT.jar");
    if !jar.exists() {
        eprintln!("SKIP: HermiT jar not vendored at {jar:?}");
        return;
    }
    let dir = tempfile::tempdir().expect("tempdir");
    let premise = dir.path().join("budget.ofn");
    let taxonomy = dir.path().join("taxonomy.ofn");
    std::fs::write(&premise, budget_fixture_text()).expect("write premise");

    let output = std::process::Command::new("java")
        .args(["-jar"])
        .arg(&jar)
        .args(["-c", "-P", "-o"])
        .arg(&taxonomy)
        .arg(&premise)
        .output()
        .expect("run HermiT");
    assert!(
        output.status.success(),
        "HermiT classification failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = std::fs::read_to_string(&taxonomy).expect("read HermiT taxonomy");
    assert!(
        text.contains("owl:Nothing")
            && (text.contains("X0599") || text.contains("http://unsat-api.example.org/X0599")),
        "HermiT must report X0599 as bottom-equivalent on the red-before fixture: {text}"
    );
    assert!(
        is_bottom_class(&named(&format!("{EX}X0599"))),
        "fixture sanity: X0599 is the beyond-budget bottom class"
    );
}
