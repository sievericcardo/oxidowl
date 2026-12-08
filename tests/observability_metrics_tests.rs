//! F48-T1 fix wave — metrics core (zero-dependency registry, single contract
//! table, bound hot-path handles and Prometheus 0.0.4 encoder).
//!
//! TEST RED — F48-T1 fix: the new tests below are written against the
//! post-review API (bind handles, table-driven contract, absolute projection,
//! atomic/idempotent install). The first run must fail before implementation.
//!
//! The `&'static str` label rule is a type-level guarantee: an owned `String`
//! (IRI, file path, ontology name, individual name, error message) cannot be
//! used as a label value. The compile-fail doctest in `src/observability/mod.rs`
//! pins that property; the cardinality test pins the bounded vocabularies.
//!
//! Registry API tests use ad-hoc `oxidowl_test*` names; only the frozen
//! contract families must come from `contract_specs()`.

#![cfg(feature = "metrics")]

use std::collections::HashSet;
use std::sync::Arc;

use regex::{Regex, RegexBuilder};

use oxidowl::core::reasoner::statistics::ReasoningStatistics;
use oxidowl::observability::{
    BoundCounter, BoundGauge, BoundHistogram, ContractMetrics, DURATION_BUCKETS_SECONDS, ErrorKind,
    Label, LabelKey, MetricError, MetricType, MetricsSnapshot, OperationLabel, Registry,
    SnapshotFamily, SnapshotSample, contract_specs, encode, install_global_registry,
    project_statistics,
};

fn families_named<'a>(snapshot: &'a MetricsSnapshot, name: &str) -> Vec<&'a SnapshotFamily> {
    snapshot
        .families
        .iter()
        .filter(|candidate| candidate.name == name)
        .collect()
}

fn family<'a>(snapshot: &'a MetricsSnapshot, name: &str) -> &'a SnapshotFamily {
    let matches = families_named(snapshot, name);
    assert_eq!(matches.len(), 1, "expected exactly one family {name}");
    matches[0]
}

fn scalar(snapshot: &MetricsSnapshot, name: &str) -> f64 {
    match &family(snapshot, name).samples[0] {
        SnapshotSample::Value { value, .. } => *value,
        other => panic!("{name} is not a scalar sample: {other:?}"),
    }
}

#[test]
fn golden_exposition_text_is_byte_exact() {
    let registry = Registry::new();
    let counter = registry
        .register_counter("oxidowl_test_counter_total", "Test counter")
        .expect("valid counter");
    counter.add(&[], 3);
    let gauge = registry
        .register_gauge("oxidowl_test_gauge", "Test gauge")
        .expect("valid gauge");
    gauge.set(&[], -1.5);
    let histogram = registry
        .register_histogram("oxidowl_test_histogram", "Test histogram", &[1.0, 2.0])
        .expect("valid histogram");
    histogram.observe(&[], 1.5).expect("valid observation");

    let expected = concat!(
        "# HELP oxidowl_test_counter_total Test counter\n",
        "# TYPE oxidowl_test_counter_total counter\n",
        "oxidowl_test_counter_total 3\n",
        "# HELP oxidowl_test_gauge Test gauge\n",
        "# TYPE oxidowl_test_gauge gauge\n",
        "oxidowl_test_gauge -1.5\n",
        "# HELP oxidowl_test_histogram Test histogram\n",
        "# TYPE oxidowl_test_histogram histogram\n",
        "oxidowl_test_histogram_bucket{le=\"1\"} 0\n",
        "oxidowl_test_histogram_bucket{le=\"2\"} 1\n",
        "oxidowl_test_histogram_bucket{le=\"+Inf\"} 1\n",
        "oxidowl_test_histogram_sum 1.5\n",
        "oxidowl_test_histogram_count 1\n",
    );
    assert_eq!(encode(&registry.snapshot()), expected);
}

#[test]
fn exposition_is_deterministic_across_snapshots_and_registration_order() {
    let first = Registry::new();
    let c1 = first
        .register_counter("oxidowl_a_total", "A")
        .expect("valid counter");
    let g1 = first.register_gauge("oxidowl_b", "B").expect("valid gauge");
    let c2 = first
        .register_counter("oxidowl_c_total", "C")
        .expect("valid counter");
    c1.add(&[], 1);
    g1.set(&[], 2.0);
    c2.add(&[], 4);

    let second = Registry::new();
    let other_c2 = second
        .register_counter("oxidowl_c_total", "C")
        .expect("valid counter");
    let other_g1 = second
        .register_gauge("oxidowl_b", "B")
        .expect("valid gauge");
    let other_c1 = second
        .register_counter("oxidowl_a_total", "A")
        .expect("valid counter");
    other_c1.add(&[], 1);
    other_g1.set(&[], 2.0);
    other_c2.add(&[], 4);

    let first_text = encode(&first.snapshot());
    assert_eq!(first_text, encode(&first.snapshot()));
    assert_eq!(first_text, encode(&second.snapshot()));
    assert_eq!(first.snapshot(), second.snapshot());
}

#[test]
fn escaping_follows_prometheus_004_rules_only() {
    let registry = Registry::new();
    let counter = registry
        .register_counter("oxidowl_escaped_total", "Escaped counter")
        .expect("valid counter");
    counter.add(&[Label::new(LabelKey::Kind, "a\\b\"c\nd")], 1);
    let gauge = registry
        .register_gauge("oxidowl_help_gauge", "line1\\\nline2")
        .expect("valid gauge");
    gauge.set(&[], 1.0);

    let text = encode(&registry.snapshot());
    assert!(text.contains(r#"kind="a\\b\"c\nd""#), "{text}");
    assert!(
        text.contains(concat!(r"# HELP oxidowl_help_gauge line1\\\nline2", "\n")),
        "{text}"
    );
    assert!(text.contains("line1\\\\\\nline2"), "{text}");
}

#[test]
fn invalid_counter_names_are_rejected_without_panicking() {
    let registry = Registry::new();
    assert!(matches!(
        registry.register_counter("oxidowl_missing_total_suffix", "help"),
        Err(MetricError::InvalidName { .. })
    ));
    assert!(matches!(
        registry.register_counter("reasoner_checks_total", "help"),
        Err(MetricError::InvalidName { .. })
    ));
    assert!(matches!(
        registry.register_counter("oxidowl__total", "help"),
        Err(MetricError::InvalidName { .. })
    ));
    assert!(
        registry
            .register_counter("oxidowl_valid_total", "help")
            .is_ok()
    );
    assert!(matches!(
        registry.register_gauge("gauge_without_prefix", "help"),
        Err(MetricError::InvalidName { .. })
    ));
}

#[test]
fn histogram_observations_are_cumulative_and_sum_is_stable() {
    let registry = Registry::new();
    let histogram = registry
        .register_histogram(
            "oxidowl_duration_seconds",
            "Duration",
            DURATION_BUCKETS_SECONDS,
        )
        .expect("valid histogram");
    for seconds in [0.25, 0.5, 1.0] {
        histogram.observe(&[], seconds).expect("valid observation");
    }

    let snapshot = registry.snapshot();
    let (count, sum, buckets) = match &family(&snapshot, "oxidowl_duration_seconds").samples[0] {
        SnapshotSample::Histogram {
            count,
            sum,
            buckets,
            ..
        } => (count, sum, buckets),
        other => panic!("not a histogram: {other:?}"),
    };
    let counts: Vec<(f64, u64)> = buckets
        .iter()
        .map(|bucket| (bucket.upper_bound, bucket.cumulative_count))
        .collect();
    assert_eq!(counts.len(), DURATION_BUCKETS_SECONDS.len() + 1);
    assert_eq!(counts.last().unwrap().0, f64::INFINITY);
    assert_eq!(counts.last().unwrap().1, 3);
    assert_eq!(*count, 3);
    assert_eq!(*sum, 1.75);
    let expected = [
        (0.001, 0),
        (0.005, 0),
        (0.01, 0),
        (0.025, 0),
        (0.05, 0),
        (0.1, 0),
        (0.25, 1),
        (0.5, 2),
        (1.0, 3),
        (2.5, 3),
        (5.0, 3),
        (10.0, 3),
        (30.0, 3),
        (60.0, 3),
        (f64::INFINITY, 3),
    ];
    assert_eq!(counts, expected);
}

#[test]
fn empty_registry_encodes_to_empty_string() {
    let registry = Registry::new();
    assert_eq!(registry.snapshot().families.len(), 0);
    assert_eq!(encode(&registry.snapshot()), "");
}

#[test]
fn statistics_projection_writes_absolute_values_into_the_registry() {
    let registry = Registry::new();
    let mut metrics = registry.install_contract().expect("frozen contract");
    let mut reasoning = ReasoningStatistics::new();
    reasoning.consistency_checks = 4;
    reasoning.satisfiability_checks = 5;
    reasoning.subsumption_checks = 6;
    reasoning.classification_runs = 7;
    reasoning.instance_queries = 8;
    reasoning.consistency_cache_hits = 9;
    reasoning.hyper_declines = 10;
    reasoning.type_candidate_truncations = 11;
    reasoning.tableau_nodes_created = 21;
    reasoning.backtracking_operations = 22;
    reasoning.max_tableau_depth = 12;
    reasoning.last_engine = "";

    project_statistics(&reasoning, &mut metrics);
    let snapshot = registry.snapshot(); // the single export path
    assert_eq!(
        scalar(&snapshot, "oxidowl_reasoner_consistency_checks_total"),
        4.0
    );
    assert_eq!(
        scalar(&snapshot, "oxidowl_reasoner_satisfiability_checks_total"),
        5.0
    );
    assert_eq!(
        scalar(&snapshot, "oxidowl_reasoner_subsumption_checks_total"),
        6.0
    );
    assert_eq!(
        scalar(&snapshot, "oxidowl_reasoner_classification_runs_total"),
        7.0
    );
    assert_eq!(
        scalar(&snapshot, "oxidowl_reasoner_instance_queries_total"),
        8.0
    );
    assert_eq!(
        scalar(&snapshot, "oxidowl_reasoner_consistency_cache_hits_total"),
        9.0
    );
    assert_eq!(
        scalar(&snapshot, "oxidowl_reasoner_hyper_declines_total"),
        10.0
    );
    assert_eq!(
        scalar(
            &snapshot,
            "oxidowl_reasoner_type_candidate_truncations_total"
        ),
        11.0
    );
    assert_eq!(
        scalar(&snapshot, "oxidowl_reasoner_tableau_nodes_created_total"),
        21.0
    );
    assert_eq!(
        scalar(&snapshot, "oxidowl_reasoner_backtracking_operations_total"),
        22.0
    );
    assert_eq!(
        scalar(&snapshot, "oxidowl_reasoner_tableau_max_depth"),
        12.0
    );
    assert_eq!(
        family(&snapshot, "oxidowl_reasoner_engine_info")
            .samples
            .len(),
        0
    );

    reasoning.last_engine = "traditional";
    project_statistics(&reasoning, &mut metrics);
    let engine_snapshot = registry.snapshot();
    let engine_family = family(&engine_snapshot, "oxidowl_reasoner_engine_info");
    assert_eq!(engine_family.samples.len(), 1);
    match &engine_family.samples[0] {
        SnapshotSample::Value { labels, value } => {
            assert_eq!(*value, 1.0);
            assert_eq!(
                labels,
                &[Label::new(LabelKey::Engine, "traditional")],
                "engine label must be a bounded &'static str, never ontology data"
            );
        }
        other => panic!("not a scalar sample: {other:?}"),
    }
}

#[test]
fn gauges_allow_negative_values_counters_reject_them() {
    let registry = Registry::new();
    let gauge = registry
        .register_gauge("oxidowl_signed_gauge", "Signed gauge")
        .expect("valid gauge");
    assert!(gauge.try_set(&[], -2.5).is_ok());
    assert_eq!(scalar(&registry.snapshot(), "oxidowl_signed_gauge"), -2.5);
    assert!(matches!(
        gauge.try_set(&[], f64::NAN),
        Err(MetricError::InvalidValue { .. })
    ));

    let counter = registry
        .register_counter("oxidowl_signed_counter_total", "Counter")
        .expect("valid counter");
    counter.add(&[], 2);
    assert!(matches!(
        counter.try_add_signed(&[], -1),
        Err(MetricError::InvalidValue { .. })
    ));
    assert_eq!(
        scalar(&registry.snapshot(), "oxidowl_signed_counter_total"),
        2.0
    );
    let histogram = registry
        .register_histogram("oxidowl_signed_histogram", "Histogram", &[1.0])
        .expect("valid histogram");
    assert!(matches!(
        histogram.observe(&[], -1.0),
        Err(MetricError::InvalidValue { .. })
    ));
    assert!(matches!(
        histogram.observe(&[], f64::NAN),
        Err(MetricError::InvalidValue { .. })
    ));
}

#[test]
fn label_vocabularies_are_bounded_and_static() {
    let _: &'static str = ErrorKind::Input.as_str();
    let _: &'static str = OperationLabel::Load.as_str();
    assert_eq!(OperationLabel::ALL.len(), 5);
    assert_eq!(ErrorKind::ALL.len(), 6);
    assert_eq!(LabelKey::ALL.len(), 5);
    assert_eq!(LabelKey::Operation.as_str(), "operation");
    assert_eq!(LabelKey::Kind.as_str(), "kind");
    assert_eq!(LabelKey::Engine.as_str(), "engine");
    assert_eq!(LabelKey::Rule.as_str(), "rule");
    assert_eq!(LabelKey::Version.as_str(), "version");
}

#[test]
fn contract_table_is_the_only_source_of_family_names() {
    let specs = contract_specs();
    let registry = Registry::new();
    let metrics: ContractMetrics = registry.install_contract().expect("frozen contract");
    metrics.consistency_checks.set_absolute(3);
    metrics
        .errors
        .inc(&[Label::new(LabelKey::Kind, ErrorKind::Reasoning.as_str())]);
    metrics
        .operation_duration_seconds
        .observe(
            &[Label::new(
                LabelKey::Operation,
                OperationLabel::Classify.as_str(),
            )],
            0.01,
        )
        .expect("valid observation");
    metrics
        .build_info
        .set(&[Label::new(LabelKey::Version, "3.0.0")], 1.0);

    let snapshot = registry.snapshot();
    let text = encode(&snapshot);
    let exported: Vec<&str> = snapshot.families.iter().map(|item| item.name).collect();
    let expected: Vec<&str> = specs.iter().map(|spec| spec.name).collect();
    assert_eq!(exported, expected);
    assert_eq!(text.matches("# HELP ").count(), specs.len());
    assert_eq!(text.matches("# TYPE ").count(), specs.len());
    for spec in &specs {
        let exported_family = family(&snapshot, spec.name);
        assert_eq!(families_named(&snapshot, spec.name).len(), 1);
        assert_eq!(exported_family.help, spec.help);
        assert_eq!(exported_family.metric_type, spec.kind);
        assert!(
            text.contains(&format!("# HELP {} {}\n", spec.name, spec.help)),
            "HELP for {} does not match the contract table",
            spec.name
        );
        assert!(
            text.contains(&format!("# TYPE {} {}\n", spec.name, spec.kind.as_str())),
            "TYPE for {} does not match the contract table",
            spec.name
        );
        assert!(spec.name.starts_with("oxidowl_"));
    }
}

#[test]
fn install_contract_is_idempotent_and_a_collision_rolls_back() {
    let registry = Registry::new();
    let first = registry.install_contract().expect("first install");
    let second = registry
        .install_contract()
        .expect("idempotent second install");
    first.consistency_checks.set_absolute(3);
    second.consistency_checks.set_absolute(5);
    let snapshot = registry.snapshot();
    assert_eq!(
        families_named(&snapshot, "oxidowl_reasoner_consistency_checks_total").len(),
        1
    );
    assert_eq!(
        scalar(&snapshot, "oxidowl_reasoner_consistency_checks_total"),
        5.0
    );

    let specs = contract_specs();
    let middle = specs[specs.len() / 2];
    let collision = Registry::new();
    match middle.kind {
        MetricType::Counter => {
            collision
                .register_counter(middle.name, middle.help)
                .expect("forced collision");
        }
        MetricType::Gauge => {
            collision
                .register_gauge(middle.name, middle.help)
                .expect("forced collision");
        }
        MetricType::Histogram => {
            collision
                .register_histogram(middle.name, middle.help, middle.buckets)
                .expect("forced collision");
        }
    }
    assert!(matches!(
        collision.install_contract(),
        Err(MetricError::DuplicateName { .. })
    ));
    assert_eq!(
        collision.snapshot().families.len(),
        1,
        "a mid-list collision must register nothing else"
    );
}

#[test]
fn cumulative_tableau_families_are_present_after_t3() {
    // F48-T3: `ReasoningStatistics` now owns cumulative fields, so these three
    // families are projected (absolute, never incremented by instrumentation).
    const PRESENT: &[&str] = &[
        "oxidowl_reasoner_signature_recomputations_total",
        "oxidowl_reasoner_tableau_expansion_iterations_total",
        "oxidowl_reasoner_tableau_blocking_passes_total",
    ];
    let registry = Registry::new();
    let mut metrics = registry.install_contract().expect("frozen contract");
    let mut reasoning = ReasoningStatistics::new();
    reasoning.signature_recomputations = 7;
    reasoning.expansion_iterations = 21;
    reasoning.blocking_passes = 3;
    project_statistics(&reasoning, &mut metrics);

    let exported: HashSet<&str> = registry
        .snapshot()
        .families
        .iter()
        .map(|item| item.name)
        .collect();
    let table: HashSet<&str> = contract_specs().iter().map(|spec| spec.name).collect();
    assert_eq!(exported, table);
    let snapshot = registry.snapshot();
    let body = encode(&snapshot);
    for name in PRESENT {
        assert!(table.contains(name), "{name} missing from contract_specs()");
        assert!(exported.contains(name), "{name} missing from the registry");
        assert!(body.contains(name), "{name} missing from the exposition");
    }
    assert_eq!(scalar(&snapshot, PRESENT[0]), 7.0);
    assert_eq!(scalar(&snapshot, PRESENT[1]), 21.0);
    assert_eq!(scalar(&snapshot, PRESENT[2]), 3.0);
}

#[test]
fn bound_handles_are_clone_send_sync() {
    fn assert_clone_send_sync<T: Clone + Send + Sync>() {}
    assert_clone_send_sync::<BoundCounter>();
    assert_clone_send_sync::<BoundGauge>();
    assert_clone_send_sync::<BoundHistogram>();
}

#[test]
fn bound_writes_are_visible_in_the_single_snapshot() {
    let registry = Registry::new();
    let metrics = registry.install_contract().expect("frozen contract");
    let bound_counter = metrics
        .errors
        .bind(&[Label::new(LabelKey::Kind, ErrorKind::Reasoning.as_str())])
        .expect("bind counter");
    bound_counter.inc();
    let bound_gauge = metrics.ontology_axioms.bind(&[]).expect("bind gauge");
    bound_gauge.set(42.0);
    let bound_histogram = metrics
        .operation_duration_seconds
        .bind(&[Label::new(
            LabelKey::Operation,
            OperationLabel::Load.as_str(),
        )])
        .expect("bind histogram");
    bound_histogram.observe(0.25).expect("observe duration");

    let snapshot = registry.snapshot();
    assert_eq!(
        families_named(&snapshot, "oxidowl_reasoner_errors_total").len(),
        1
    );
    assert_eq!(scalar(&snapshot, "oxidowl_ontology_axioms"), 42.0);
    match &family(&snapshot, "oxidowl_reasoner_errors_total").samples[0] {
        SnapshotSample::Value { labels, value } => {
            assert_eq!(*value, 1.0);
            assert_eq!(
                labels,
                &[Label::new(LabelKey::Kind, ErrorKind::Reasoning.as_str())]
            );
        }
        other => panic!("not a scalar sample: {other:?}"),
    }
    match &family(&snapshot, "oxidowl_reasoner_operation_duration_seconds").samples[0] {
        SnapshotSample::Histogram { count, sum, .. } => {
            assert_eq!(*count, 1);
            assert_eq!(*sum, 0.25);
        }
        other => panic!("not a histogram sample: {other:?}"),
    }
}

// ── Part 0 — review conditions (NEW-1 / NEW-4) ─────────────────────────────

#[test]
fn engine_info_replaces_its_series_instead_of_leaving_zombies() {
    let registry = Registry::new();
    let mut metrics = registry.install_contract().expect("frozen contract");
    let mut reasoning = ReasoningStatistics::new();

    reasoning.last_engine = "traditional";
    project_statistics(&reasoning, &mut metrics);
    let snapshot = registry.snapshot();
    let engine = family(&snapshot, "oxidowl_reasoner_engine_info");
    assert_eq!(engine.samples.len(), 1, "one engine, one series");
    assert_eq!(
        engine.samples[0].labels(),
        &[Label::new(LabelKey::Engine, "traditional")]
    );

    reasoning.last_engine = "hypertableau";
    project_statistics(&reasoning, &mut metrics);
    let snapshot = registry.snapshot();
    let engine = family(&snapshot, "oxidowl_reasoner_engine_info");
    let ones: Vec<_> = engine
        .samples
        .iter()
        .filter(|sample| match sample {
            SnapshotSample::Value { value, .. } => *value == 1.0,
            SnapshotSample::Histogram { .. } => false,
        })
        .collect();
    assert_eq!(ones.len(), 1, "only the current engine may be at 1");
    assert_eq!(
        ones[0].labels(),
        &[Label::new(LabelKey::Engine, "hypertableau")]
    );
    // The old engine's series may remain in exposition, but only at 0.
    for sample in &engine.samples {
        match sample {
            SnapshotSample::Value { labels, value: 1.0 } => assert_eq!(
                labels,
                &[Label::new(LabelKey::Engine, "hypertableau")],
                "no zombie at 1: {engine:?}"
            ),
            SnapshotSample::Value { value, .. } => assert_eq!(*value, 0.0),
            SnapshotSample::Histogram { .. } => panic!("engine_info is a gauge"),
        }
    }

    reasoning.last_engine = "";
    project_statistics(&reasoning, &mut metrics);
    let snapshot = registry.snapshot();
    let engine = family(&snapshot, "oxidowl_reasoner_engine_info");
    assert!(
        engine.samples.iter().all(|sample| match sample {
            SnapshotSample::Value { value, .. } => *value == 0.0,
            SnapshotSample::Histogram { .. } => true,
        }),
        "reset must leave no series at 1: {engine:?}"
    );
}

#[test]
fn install_contract_rejects_a_help_text_collision() {
    let specs = contract_specs();
    let spec = specs[specs.len() / 2];
    let registry = Registry::new();
    match spec.kind {
        MetricType::Counter => {
            registry
                .register_counter(spec.name, "a different HELP text")
                .expect("forced collision");
        }
        MetricType::Gauge => {
            registry
                .register_gauge(spec.name, "a different HELP text")
                .expect("forced collision");
        }
        MetricType::Histogram => {
            registry
                .register_histogram(spec.name, "a different HELP text", spec.buckets)
                .expect("forced collision");
        }
    }
    assert!(
        matches!(
            registry.install_contract(),
            Err(MetricError::KindMismatch { .. })
        ),
        "HELP text must come from the frozen table, not from an earlier registration"
    );
    assert_eq!(
        registry.snapshot().families.len(),
        1,
        "a HELP collision must register nothing else"
    );
}

#[test]
fn bound_counter_concurrency_is_lossless_80k() {
    let registry = Arc::new(Registry::new());
    let counter = registry
        .register_counter("oxidowl_concurrency_total", "Concurrency counter")
        .expect("valid counter");
    let bound = counter.bind(&[]).expect("bind once");
    std::thread::scope(|scope| {
        for _ in 0..8 {
            let worker = bound.clone();
            scope.spawn(move || {
                for _ in 0..10_000 {
                    worker.inc();
                }
            });
        }
    });
    assert_eq!(
        scalar(&registry.snapshot(), "oxidowl_concurrency_total"),
        80_000.0
    );
}

// ── User-facing message hygiene (final QA Low) ──────────────────────────────

/// Internal IDs and process vocabulary must never reach `/metrics` or the
/// textfile. Both the contract table and the rendered exposition are swept.
fn forbidden_pattern() -> Regex {
    RegexBuilder::new(
        r"(?x)
          \b(?:ADR|QA|FR|NFR|US|INV|AUTH|SCALE|DM-Q|N-R|BH|MF)-[0-9]
        | \b(?:QA|FR)-[A-Z0-9]+-[0-9]+
        | \b(?:DM-Q|N-R)[0-9]+
        | \b(?:F|G|K|P|T|A)-[0-9]+
        | \b(?:F|G|K|P|T|A)[0-9]+
        | §
        | error\ token
        | \(code:\ 
        | \b(?:backlog|sprint|ruling|frozen|projected|contract|reserved)\b
        | Three\ Amigos
        | code\ review
        ",
    )
    .case_insensitive(true)
    .build()
    .expect("valid hygiene regex")
}

/// Remove allowed external standards before matching, so `US-ASCII` cannot
/// look like an internal US- ID and a W3C section citation is not a leak.
fn neutralise_external_standards(text: &str) -> String {
    let neutral = text
        .replace("UTF-8", "<external-standard>")
        .replace("US-ASCII", "<external-standard>")
        .replace("ISO-8859-1", "<external-standard>");
    let w3c = Regex::new(r"W3C GSP §[0-9]+(?:\.[0-9]+)*").expect("valid W3C regex");
    w3c.replace_all(&neutral, "W3C GSP section").into_owned()
}

fn hygiene_hits(text: &str) -> Vec<String> {
    forbidden_pattern()
        .find_iter(&neutralise_external_standards(text))
        .map(|hit| hit.as_str().to_owned())
        .collect()
}

#[test]
fn user_facing_metric_text_has_no_internal_identifiers() {
    // Matcher self-test — known-bad samples must be flagged.
    for bad in [
        "Number of monitoring rule violations (reserved for F49).",
        "see ADR-012",
        "QA-V02-018",
        "(code: oops)",
        "backlog item",
        "error token: nope",
        "T-7 and ADR-3",
        "frozen contract ruling",
        "prompt §5.1",
    ] {
        let hits = hygiene_hits(bad);
        assert!(!hits.is_empty(), "matcher missed forbidden sample {bad:?}");
    }

    // Known-good samples: every shipped HELP string plus allowed standards.
    let specs = contract_specs();
    assert_eq!(specs.len(), 29, "the frozen family count changed");
    let mut good: Vec<String> = specs.iter().map(|spec| spec.help.to_owned()).collect();
    good.push("W3C GSP §5.1".to_owned());
    good.push("UTF-8 and US-ASCII and ISO-8859-1".to_owned());
    for text in &good {
        let hits = hygiene_hits(text);
        assert!(
            hits.is_empty(),
            "matcher flagged allowed text {text:?}: {hits:?}"
        );
    }

    // Both production paths: the table (name + HELP) and the rendered body.
    for spec in &specs {
        let combined = format!("{} {}", spec.name, spec.help);
        let hits = hygiene_hits(&combined);
        assert!(
            hits.is_empty(),
            "internal vocabulary in contract family {}: {hits:?}",
            spec.name
        );
    }
    let registry = Registry::new();
    registry.install_contract().expect("frozen contract");
    let body = encode(&registry.snapshot());
    let hits = hygiene_hits(&body);
    assert!(
        hits.is_empty(),
        "internal vocabulary in exposition body: {hits:?}"
    );

    // The process-wide registry is what real scrapes render. Sweep its full
    // 29-family body too, so no process HELP string escapes the table checks.
    let global = install_global_registry();
    let global_body = encode(&global.snapshot());
    for name in [
        "oxidowl_process_cpu_seconds_total",
        "oxidowl_process_resident_memory_bytes",
        "oxidowl_process_start_time_seconds",
    ] {
        assert!(
            global_body.contains(name),
            "process family {name} missing from the global exposition"
        );
    }
    let hits = hygiene_hits(&global_body);
    assert!(
        hits.is_empty(),
        "internal vocabulary in global exposition body: {hits:?}"
    );
}
