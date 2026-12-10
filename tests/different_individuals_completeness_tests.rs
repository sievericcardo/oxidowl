//! Completeness of `get_different_individuals`' derived disjoint-type scan.
//!
//! The scan used to cap *fresh* type-pair decisions at 512
//! (`MAX_DISJOINT_PAIR_CHECKS`) and silently return a lower bound.  These tests
//! pin the HermiT-parity default (unlimited, complete), the configurable
//! safety valve with its loud truncation signal, and the controls that must
//! never change (explicit `DifferentIndividuals`, same-as merging, no UNA,
//! inconsistent ontologies).

#[path = "helpers/mod.rs"]
mod helpers;

use helpers::df::DF;
use oxidowl::config::PerformanceConfig;
use oxidowl::ontology::*;
use oxidowl::{OWLReasoner, OWLReasonerConfiguration, TableauOWLReasoner};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const EX: &str = "http://ex.org/";

fn onto_ref(o: Ontology) -> OntologyRef {
    Arc::new(std::sync::RwLock::new(o))
}

fn reasoner(ont: Ontology) -> TableauOWLReasoner {
    TableauOWLReasoner::new(onto_ref(ont), OWLReasonerConfiguration::default())
        .expect("TableauOWLReasoner::new")
}

/// **RED-before**: >512 distinct type pairs, with the genuinely different pair
/// sorted *last*.  The old 512-fresh-check budget stopped the scan before it
/// and returned a lower bound; the fix must find it with the default config.
#[test]
fn different_individuals_is_complete_beyond_old_512_pair_budget() {
    let df = DF::new();
    let query_class = df.class_ce(format!("{EX}A0"));
    let query = df.named(format!("{EX}x000"));
    let last_class = df.class_ce(format!("{EX}F520"));
    let last = df.named(format!("{EX}x520"));

    let mut axioms = vec![
        df.class_assertion(query_class.clone(), query.clone()),
        df.disjoint_classes(vec![query_class, last_class]),
    ];
    // 520 distinct types => 520 fresh type-pair decisions, all before the
    // last candidate. The old 512 budget truncates here and misses `x520`.
    for idx in 1..=520 {
        let typ = df.class_ce(format!("{EX}F{idx:03}"));
        axioms.push(df.class_assertion(typ, df.named(format!("{EX}x{idx:03}"))));
    }

    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    let reasoner = reasoner(ont);

    let differences = reasoner
        .get_different_individuals(&query)
        .expect("get_different_individuals");

    assert!(
        differences.contains_entity(&last),
        "default config is complete: x520 (beyond the old 512-pair budget) \
         must be reported different from x000 (A0 disjoint F520)"
    );
    assert!(
        !differences.contains_entity(&query),
        "an individual is never different from itself"
    );
    assert_eq!(
        reasoner.different_individuals_truncated(),
        0,
        "the default (unlimited) must never signal truncation"
    );
}

/// Large-ABox sanity: 2 000 individuals with only two distinct types cost one
/// fresh type-pair decision; the remaining candidates are memo hits. This must
/// not hang the suite (and demonstrates that the O(n²) worst case is in the
/// number of *distinct types*, not the number of individuals).
#[test]
fn different_individuals_large_abox_is_fast_with_few_types() {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let query = df.named(format!("{EX}a000"));
    let last_b = df.named(format!("{EX}b999"));

    let mut axioms = vec![df.disjoint_classes(vec![a.clone(), b.clone()])];
    for idx in 0..1000 {
        axioms.push(df.class_assertion(a.clone(), df.named(format!("{EX}a{idx:03}"))));
        axioms.push(df.class_assertion(b.clone(), df.named(format!("{EX}b{idx:03}"))));
    }
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    let reasoner = reasoner(ont);

    let start = Instant::now();
    let differences = reasoner
        .get_different_individuals(&query)
        .expect("get_different_individuals");
    let elapsed = start.elapsed();
    eprintln!("large-ABox get_different_individuals: {elapsed:?} (2 000 individuals)");

    assert!(
        differences.contains_entity(&last_b),
        "the disjoint-type difference must survive 2 000 candidates"
    );
    assert!(
        !differences.contains_entity(&df.named(format!("{EX}a500"))),
        "same-type individuals are not reported different"
    );
    assert!(
        elapsed < Duration::from_secs(60),
        "a memoised 2 000-individual scan must not hang (took {elapsed:?})"
    );
    assert_eq!(reasoner.different_individuals_truncated(), 0);
}

/// Control: explicit `DifferentIndividuals` survives the change.
#[test]
fn explicit_different_individuals_is_complete() {
    let df = DF::new();
    let a = df.named(format!("{EX}a"));
    let b = df.named(format!("{EX}b"));
    let c = df.named(format!("{EX}c"));
    let mut ont = df.build_ontology(vec![df.different_individuals(vec![a.clone(), b.clone()])]);
    df.auto_declare(&mut ont);
    let reasoner = reasoner(ont);

    let diff = reasoner
        .get_different_individuals(&a)
        .expect("get_different_individuals");
    assert!(diff.contains_entity(&b));
    assert!(
        !diff.contains_entity(&c),
        "no-UNA: distinct IRI alone is not different"
    );
}

/// Control: no unique-name assumption. Two distinct IRIs sharing a type are
/// not different; only an actual disjointness entailment (or explicit axiom)
/// may establish a difference.
#[test]
fn distinct_iris_alone_are_not_different() {
    let df = DF::new();
    let c = df.class_ce(format!("{EX}C"));
    let a = df.named(format!("{EX}a"));
    let b = df.named(format!("{EX}b"));
    let mut ont = df.build_ontology(vec![
        df.class_assertion(c.clone(), a.clone()),
        df.class_assertion(c, b.clone()),
    ]);
    df.auto_declare(&mut ont);
    let reasoner = reasoner(ont);

    let diff = reasoner
        .get_different_individuals(&a)
        .expect("get_different_individuals");
    assert!(
        !diff.contains_entity(&b),
        "distinct IRIs with the same type must not be reported different (no UNA)"
    );
    assert!(!diff.contains_entity(&a));
}

/// Control: same-as merging. `SameIndividual(a, b)` + `A(a)` + `B(c)` with
/// `A ⊓ B` disjoint ⇒ the derived difference of `a`/`b` is the *whole* same-as
/// component `{c, d}`, and `a` is never different from its merged `b`.
#[test]
fn derived_difference_respects_same_as_merging() {
    let df = DF::new();
    let a_class = df.class_ce(format!("{EX}A"));
    let b_class = df.class_ce(format!("{EX}B"));
    let a = df.named(format!("{EX}a"));
    let b = df.named(format!("{EX}b"));
    let c = df.named(format!("{EX}c"));
    let d = df.named(format!("{EX}d"));

    let mut ont = df.build_ontology(vec![
        df.same_individual(vec![a.clone(), b.clone()]),
        df.same_individual(vec![c.clone(), d.clone()]),
        df.class_assertion(a_class.clone(), a.clone()),
        df.class_assertion(a_class.clone(), b.clone()),
        df.class_assertion(b_class.clone(), c.clone()),
        df.disjoint_classes(vec![a_class, b_class]),
    ]);
    df.auto_declare(&mut ont);
    let reasoner = reasoner(ont);

    let diff_a = reasoner
        .get_different_individuals(&a)
        .expect("get_different_individuals(a)");
    assert!(
        !diff_a.contains_entity(&b),
        "a and b are the same individual"
    );
    assert!(diff_a.contains_entity(&c), "c is different from a");
    assert!(
        diff_a.contains_entity(&d),
        "the derived difference is grouped over the whole same-as component {{c, d}}"
    );

    let diff_b = reasoner
        .get_different_individuals(&b)
        .expect("get_different_individuals(b)");
    assert!(
        diff_b.contains_entity(&c),
        "b inherits a's derived differences"
    );
    assert!(!diff_b.contains_entity(&a));
}

/// Control: an unsatisfiable class never fabricates a difference, while an
/// explicit axiom still works.
///
/// This test's purpose is the no-fabrication guarantee, not the throwing
/// default, so it pins the global opt-out explicitly: under the default the
/// OWLAPI surface throws on every query (covered by
/// `inconsistent_ontology_gate_tests`).
#[test]
fn inconsistent_ontology_does_not_fabricate_differences() {
    let df = DF::new();
    let a_class = df.class_ce(format!("{EX}A"));
    let a = df.named(format!("{EX}a"));
    let b = df.named(format!("{EX}b"));
    let c = df.named(format!("{EX}c"));

    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a_class.clone(), df.owl_nothing()),
        df.class_assertion(a_class, a.clone()),
        df.class_assertion(df.class_ce(format!("{EX}A")), b.clone()),
        df.different_individuals(vec![a.clone(), c.clone()]),
    ]);
    df.auto_declare(&mut ont);
    let reasoner = TableauOWLReasoner::new(
        onto_ref(ont),
        OWLReasonerConfiguration {
            throw_inconsistent_ontology_exception: false,
            ..OWLReasonerConfiguration::default()
        },
    )
    .expect("TableauOWLReasoner::new");

    let diff = reasoner.get_different_individuals(&a).expect(
        "get_different_individuals must keep working on an inconsistent ontology under opt-out",
    );
    assert!(
        diff.contains_entity(&c),
        "explicit DifferentIndividuals still applies"
    );
    assert!(
        !diff.contains_entity(&b),
        "an unsatisfiable type must not fabricate a derived difference"
    );
}

// ── Loud truncation signal / configurable safety valve ──────────────────────

static KNOB_WARNINGS: AtomicUsize = AtomicUsize::new(0);
static LOGGER_READY: AtomicUsize = AtomicUsize::new(0);
static INIT: std::sync::Once = std::sync::Once::new();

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
                .contains("max_disjoint_individual_pair_checks")
        {
            KNOB_WARNINGS.fetch_add(1, Ordering::Relaxed);
        }
    }
    fn flush(&self) {}
}
static LOGGER: KnobWarnLogger = KnobWarnLogger;

fn init_warn_counter() {
    INIT.call_once(|| {
        let installed = log::set_logger(&LOGGER).is_ok();
        LOGGER_READY.store(usize::from(installed), Ordering::Relaxed);
        log::set_max_level(log::LevelFilter::Trace);
    });
}

/// A small configured bound truncates: the result is a (signalled) lower
/// bound, the warning names the knob, and both counters increment. Setting
/// the knob back to `0` restores complete behaviour with no new signal.
#[test]
fn bounded_scan_signals_truncation_and_zero_is_unlimited() {
    init_warn_counter();
    assert_eq!(
        LOGGER_READY.load(Ordering::Relaxed),
        1,
        "the test's log logger must be installed to observe the warn!"
    );

    let df = DF::new();
    let query_class = df.class_ce(format!("{EX}A0"));
    let query = df.named(format!("{EX}x000"));
    let last = df.named(format!("{EX}x006"));

    let mut axioms = vec![
        df.class_assertion(query_class.clone(), query.clone()),
        df.disjoint_classes(vec![query_class, df.class_ce(format!("{EX}F006"))]),
    ];
    for idx in 1..=6 {
        axioms.push(df.class_assertion(
            df.class_ce(format!("{EX}F{idx:03}")),
            df.named(format!("{EX}x{idx:03}")),
        ));
    }
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);

    let mut bounded_reasoner = reasoner(ont.clone());
    bounded_reasoner
        .set_performance_config(PerformanceConfig {
            max_disjoint_individual_pair_checks: 2,
            ..PerformanceConfig::default()
        })
        .expect("set_performance_config");
    let warnings_before = KNOB_WARNINGS.load(Ordering::Relaxed);
    let bounded = bounded_reasoner
        .get_different_individuals(&query)
        .expect("get_different_individuals");
    assert!(
        !bounded.contains_entity(&last),
        "a bound of 2 must truncate before x006 (this is the safety valve)"
    );
    assert_eq!(
        bounded_reasoner.different_individuals_truncated(),
        1,
        "truncation is observable on the API handle"
    );
    assert_eq!(
        bounded_reasoner
            .reasoning_statistics()
            .different_individual_truncations,
        1,
        "truncation is observable in ReasoningStatistics"
    );
    assert!(
        KNOB_WARNINGS.load(Ordering::Relaxed) > warnings_before,
        "a bounded truncation must emit a warn! naming \
         performance.max_disjoint_individual_pair_checks"
    );

    // Explicit DifferentIndividuals is unaffected by the bound.
    let mut explicit_ont = df.build_ontology(vec![
        df.different_individuals(vec![query.clone(), last.clone()]),
        df.class_assertion(df.class_ce(format!("{EX}A0")), query.clone()),
    ]);
    df.auto_declare(&mut explicit_ont);
    let mut explicit_reasoner = reasoner(explicit_ont);
    explicit_reasoner
        .set_performance_config(PerformanceConfig {
            max_disjoint_individual_pair_checks: 1,
            ..PerformanceConfig::default()
        })
        .expect("set_performance_config");
    let explicit = explicit_reasoner
        .get_different_individuals(&query)
        .expect("get_different_individuals");
    assert!(
        explicit.contains_entity(&last),
        "explicit DifferentIndividuals is never budgeted"
    );
    assert_eq!(explicit_reasoner.different_individuals_truncated(), 0);

    // `0` = unlimited: same ontology, complete answer, no new signal.
    let mut unlimited_reasoner = reasoner(ont);
    unlimited_reasoner
        .set_performance_config(PerformanceConfig {
            max_disjoint_individual_pair_checks: 0,
            ..PerformanceConfig::default()
        })
        .expect("set_performance_config");
    let warnings_before = KNOB_WARNINGS.load(Ordering::Relaxed);
    let full = unlimited_reasoner
        .get_different_individuals(&query)
        .expect("get_different_individuals");
    assert!(
        full.contains_entity(&last),
        "0 = unlimited must find x006 beyond the old budget"
    );
    assert_eq!(unlimited_reasoner.different_individuals_truncated(), 0);
    assert_eq!(
        unlimited_reasoner
            .reasoning_statistics()
            .different_individual_truncations,
        0
    );
    assert_eq!(
        KNOB_WARNINGS.load(Ordering::Relaxed),
        warnings_before,
        "unlimited mode never warns"
    );
}
