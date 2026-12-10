//! F48-T3 — reasoner instrumentation, cumulative tableau counters, process
//! samples and the live `/api/v1/status` ontology count.
//!
//! TEST RED — F48-T3: every test in this file was written against the intended
//! additive API before implementation. The first run must fail. Tests that
//! touch the process-wide recorder share one file-local mutex so a delta is
//! never polluted by another test in the same binary.

#![cfg(feature = "metrics")]

use std::path::Path;
#[cfg(feature = "server")]
use std::sync::Arc;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use oxidowl::Error;
use oxidowl::config::ReasonerConfig;
use oxidowl::core::reasoner::Reasoner;
use oxidowl::core::reasoner::statistics::{ReasoningStatistics, TableauCounters};
use oxidowl::error::ErrorCategory;
use oxidowl::observability::{
    ErrorKind, MetricsSnapshot, OperationLabel, SnapshotSample, contract_specs, finish_operation,
    init_process_clock, install_global_registry, record_error, record_operation,
    sample_process_metrics,
};
use oxidowl::ontology::{Axiom, Class, ClassExpression, IRI, Ontology, OntologyFormat};

static RECORDER: Mutex<()> = Mutex::new(());

fn recorder_guard() -> std::sync::MutexGuard<'static, ()> {
    RECORDER.lock().unwrap_or_else(PoisonError::into_inner)
}

fn families_named<'a>(
    snapshot: &'a MetricsSnapshot,
    name: &str,
) -> Vec<&'a oxidowl::observability::SnapshotFamily> {
    snapshot
        .families
        .iter()
        .filter(|candidate| candidate.name == name)
        .collect()
}

fn family<'a>(
    snapshot: &'a MetricsSnapshot,
    name: &str,
) -> &'a oxidowl::observability::SnapshotFamily {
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

fn scalar_or_zero(snapshot: &MetricsSnapshot, name: &str) -> f64 {
    family(snapshot, name)
        .samples
        .first()
        .map(|sample| match sample {
            SnapshotSample::Value { value, .. } => *value,
            other => panic!("{name} is not a scalar sample: {other:?}"),
        })
        .unwrap_or(0.0)
}

fn histogram<'a>(
    snapshot: &'a MetricsSnapshot,
    name: &str,
    operation: &str,
) -> Option<&'a SnapshotSample> {
    family(snapshot, name).samples.iter().find(|sample| {
        sample.labels().iter().any(|label| {
            label.key() == oxidowl::observability::LabelKey::Operation && label.value() == operation
        })
    })
}

fn histogram_counts(sample: &SnapshotSample) -> (u64, f64, Vec<(f64, u64)>) {
    match sample {
        SnapshotSample::Histogram {
            count,
            sum,
            buckets,
            ..
        } => (
            *count,
            *sum,
            buckets
                .iter()
                .map(|bucket| (bucket.upper_bound, bucket.cumulative_count))
                .collect(),
        ),
        other => panic!("not a histogram: {other:?}"),
    }
}

#[test]
fn record_operation_updates_count_sum_and_cumulative_buckets_deterministically() {
    let _guard = recorder_guard();
    let registry = install_global_registry();
    let before = registry.snapshot();
    let (count_before, sum_before, buckets_before) = histogram(
        &before,
        "oxidowl_reasoner_operation_duration_seconds",
        OperationLabel::Classify.as_str(),
    )
    .map(histogram_counts)
    .unwrap_or_else(|| {
        let mut boundaries = oxidowl::observability::DURATION_BUCKETS_SECONDS.to_vec();
        boundaries.push(f64::INFINITY);
        (0, 0.0, boundaries.into_iter().map(|b| (b, 0)).collect())
    });

    record_operation(OperationLabel::Classify, Duration::from_millis(120));
    record_operation(OperationLabel::Classify, Duration::from_millis(2_000));

    let after = registry.snapshot();
    let (count_after, sum_after, buckets_after) = histogram_counts(
        histogram(
            &after,
            "oxidowl_reasoner_operation_duration_seconds",
            OperationLabel::Classify.as_str(),
        )
        .expect("record_operation must create the bounded classify series"),
    );
    assert_eq!(count_after - count_before, 2);
    assert!((sum_after - sum_before - 2.12).abs() < 1e-9);
    let mut previous = 0_u64;
    for ((bound, after_count), (_, before_count)) in buckets_after.iter().zip(buckets_before.iter())
    {
        let delta = after_count - before_count;
        let expected = usize::from(*bound >= 0.12) + usize::from(*bound >= 2.0);
        assert_eq!(delta, expected as u64, "bucket le={bound}");
        assert!(delta >= previous, "cumulative buckets must not decrease");
        previous = delta;
    }
}

#[test]
fn operation_labels_are_exactly_the_bounded_set() {
    let _guard = recorder_guard();
    let names: Vec<&str> = OperationLabel::ALL
        .iter()
        .map(|label| label.as_str())
        .collect();
    assert_eq!(
        names,
        vec!["load", "classify", "realize", "consistency", "materialize"]
    );
    for label in OperationLabel::ALL {
        record_operation(*label, Duration::from_micros(1));
    }
    let registry = install_global_registry();
    let snapshot = registry.snapshot();
    let samples = &family(&snapshot, "oxidowl_reasoner_operation_duration_seconds").samples;
    let allowed: Vec<&str> = samples
        .iter()
        .flat_map(|sample| sample.labels().iter())
        .filter(|label| label.key() == oxidowl::observability::LabelKey::Operation)
        .map(|label| label.value())
        .collect();
    assert!(allowed.iter().all(|value| names.contains(value)));
}

const CATEGORY_LABELS: [(ErrorCategory, &str); 6] = [
    (ErrorCategory::Input, "input"),
    (ErrorCategory::Reasoning, "reasoning"),
    (ErrorCategory::Config, "config"),
    (ErrorCategory::Network, "network"),
    (ErrorCategory::Resource, "resource"),
    (ErrorCategory::Internal, "internal"),
];

fn value_for(sample: &SnapshotSample) -> f64 {
    match sample {
        SnapshotSample::Value { value, .. } => *value,
        other => panic!("not a scalar: {other:?}"),
    }
}

fn kind_of(sample: &SnapshotSample) -> Option<&str> {
    sample
        .labels()
        .iter()
        .find(|label| label.key() == oxidowl::observability::LabelKey::Kind)
        .map(|label| label.value())
}

fn error_count(snapshot: &MetricsSnapshot, kind: &str) -> f64 {
    families_named(snapshot, "oxidowl_reasoner_errors_total")[0]
        .samples
        .iter()
        .find(|sample| kind_of(sample) == Some(kind))
        .map(value_for)
        .unwrap_or(0.0)
}

#[test]
fn every_error_category_maps_to_its_exact_bounded_label_and_never_updates_last_success() {
    let _guard = recorder_guard();
    let registry = install_global_registry();
    let before = registry.snapshot();
    let success_before = scalar_or_zero(&before, "oxidowl_reasoner_last_success_timestamp_seconds");

    let mut counts_before = Vec::new();
    for (category, expected) in CATEGORY_LABELS {
        let kind = ErrorKind::from(category);
        assert!(ErrorKind::ALL.contains(&kind));
        assert_eq!(kind.as_str(), expected, "1:1 category → label mapping");
        counts_before.push((expected, error_count(&before, expected)));
    }

    for (category, _) in CATEGORY_LABELS {
        record_error(category);
    }

    let after = registry.snapshot();
    for (expected, before_count) in counts_before {
        assert_eq!(
            error_count(&after, expected) - before_count,
            1.0,
            "kind={expected} must receive exactly one increment"
        );
    }
    let allowed: Vec<&str> = ErrorKind::ALL.iter().map(|kind| kind.as_str()).collect();
    let errors = &families_named(&after, "oxidowl_reasoner_errors_total")[0].samples;
    assert!(
        errors
            .iter()
            .all(|sample| allowed.contains(&kind_of(sample).unwrap_or("")))
    );
    assert_eq!(
        errors.len(),
        CATEGORY_LABELS.len(),
        "no unbounded label values"
    );
    assert_eq!(
        error_count(&after, "timeout"),
        0.0,
        "Resource must not be labelled timeout"
    );
    assert_eq!(
        scalar_or_zero(&after, "oxidowl_reasoner_last_success_timestamp_seconds"),
        success_before,
        "errors must not update last_success"
    );
}

#[test]
fn finish_operation_records_success_without_error_and_failure_without_success() {
    let _guard = recorder_guard();
    let registry = install_global_registry();
    let before = registry.snapshot();
    let success_before = scalar_or_zero(&before, "oxidowl_reasoner_last_success_timestamp_seconds");
    let reasoning_before = error_count(&before, "reasoning");

    let ok: oxidowl::Result<()> = Ok(());
    finish_operation(OperationLabel::Load, std::time::Instant::now(), &ok);
    let after_success = registry.snapshot();
    let success_mid = scalar_or_zero(
        &after_success,
        "oxidowl_reasoner_last_success_timestamp_seconds",
    );
    assert!(
        success_mid > success_before,
        "a success must move last_success"
    );
    assert_eq!(
        error_count(&after_success, "reasoning"),
        reasoning_before,
        "a success must not record an error"
    );

    let failure: oxidowl::Result<()> = Err(Error::reasoning("boundary failure"));
    finish_operation(OperationLabel::Load, std::time::Instant::now(), &failure);
    let after_failure = registry.snapshot();
    assert_eq!(
        scalar_or_zero(
            &after_failure,
            "oxidowl_reasoner_last_success_timestamp_seconds"
        ),
        success_mid,
        "an error must not move last_success"
    );
    assert_eq!(
        error_count(&after_failure, "reasoning") - reasoning_before,
        1.0,
        "an error must record exactly one mapped label"
    );
    assert_eq!(
        error_count(&after_failure, "timeout"),
        0.0,
        "no timeout label"
    );
}

#[test]
fn ontology_gauges_equal_the_real_counts_after_loading_a_fixture() {
    let registry = install_global_registry();
    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner");
    reasoner
        .load_ontology_from_file(
            Path::new(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/ontologies-test/simple_test.owl"
            )),
            OntologyFormat::Auto,
        )
        .expect("fixture load");
    let ontology_ref = reasoner.get_ontology().expect("loaded ontology");
    let guard = ontology_ref.read().expect("ontology read lock");
    let signature = guard.signature().expect("signature");

    oxidowl::observability::record_ontology_gauges(&guard);
    let snapshot = registry.snapshot();
    assert_eq!(
        scalar(&snapshot, "oxidowl_ontology_axioms"),
        guard.axioms().len() as f64
    );
    assert_eq!(
        scalar(&snapshot, "oxidowl_ontology_classes"),
        signature.classes.len() as f64
    );
    assert_eq!(
        scalar(&snapshot, "oxidowl_ontology_individuals"),
        signature.individuals.len() as f64
    );
    assert_eq!(
        scalar(&snapshot, "oxidowl_ontology_object_properties"),
        signature.object_properties.len() as f64
    );
    assert_eq!(
        scalar(&snapshot, "oxidowl_ontology_data_properties"),
        signature.data_properties.len() as f64
    );
    assert_eq!(
        scalar(&snapshot, "oxidowl_ontology_annotation_properties"),
        signature.annotation_properties.len() as f64
    );
}

#[test]
fn process_samples_are_bounded_and_start_time_is_not_in_the_future() {
    let registry = install_global_registry();
    init_process_clock();
    let before = std::time::SystemTime::now();
    let handles = registry
        .install_contract()
        .expect("frozen contract handles");
    sample_process_metrics(&handles);
    let after = std::time::SystemTime::now();
    let snapshot = registry.snapshot();

    let rss = scalar(&snapshot, "oxidowl_process_resident_memory_bytes");
    let cpu = scalar(&snapshot, "oxidowl_process_cpu_seconds_total");
    let start = scalar(&snapshot, "oxidowl_process_start_time_seconds");
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    assert!(rss > 0.0, "RSS sampler must report a positive value");
    assert!(cpu >= 0.0, "CPU seconds must be non-negative");
    let epoch_before = before
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock after epoch")
        .as_secs_f64();
    let epoch_after = after
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock after epoch")
        .as_secs_f64();
    assert!(
        start <= epoch_after + 1.0,
        "start_time must not be in the future"
    );
    assert!(
        start >= epoch_before - 86_400.0,
        "start_time is a process-start approximation"
    );
}

#[test]
fn cumulative_tableau_counters_sum_two_runs_and_are_not_doubled() {
    let first = TableauCounters {
        signature_recomputations: 7,
        expansion_iterations: 21,
        blocking_passes: 3,
    };
    let second = TableauCounters {
        signature_recomputations: 5,
        expansion_iterations: 13,
        blocking_passes: 2,
    };
    let mut statistics = ReasoningStatistics::new();
    statistics.update_tableau_stats(10, 1, 2, first);
    statistics.update_tableau_stats(20, 2, 3, second);
    assert_eq!(statistics.tableau_nodes_created, 30);
    assert_eq!(statistics.backtracking_operations, 3);
    assert_eq!(statistics.signature_recomputations, 12);
    assert_eq!(statistics.expansion_iterations, 34);
    assert_eq!(statistics.blocking_passes, 5, "two runs must sum");

    let mut merged = ReasoningStatistics::new();
    merged.merge(&statistics);
    assert_eq!(
        merged.signature_recomputations, 12,
        "a merge must not double-count"
    );
    assert_eq!(merged.expansion_iterations, 34);
    assert_eq!(merged.blocking_passes, 5);
}

fn non_el_ontology() -> Ontology {
    let mut ontology = Ontology::new();
    ontology.set_iri(IRI::new("http://example.org/f48-t3"));
    let a = ClassExpression::Class(Class::new(IRI::new("http://example.org/A")));
    let b = ClassExpression::Class(Class::new(IRI::new("http://example.org/B")));
    ontology.add_axiom(Axiom::SubClassOf(oxidowl::ontology::SubClassOfAxiom {
        id: 0,
        subclass: a.clone(),
        superclass: ClassExpression::ObjectUnionOf(vec![
            b.clone(),
            ClassExpression::ObjectComplementOf(Box::new(a)),
        ]),
        annotations: Vec::new(),
    }));
    ontology
}

#[test]
fn two_real_classify_runs_keep_cumulative_counters_monotone() {
    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner");
    reasoner.load_ontology(non_el_ontology()).expect("load");
    reasoner.classify().expect("first classify");
    let first = reasoner.get_statistics();
    reasoner
        .add_axiom(Axiom::SubClassOf(oxidowl::ontology::SubClassOfAxiom {
            id: 1,
            subclass: ClassExpression::Class(Class::new(IRI::new("http://example.org/B"))),
            superclass: ClassExpression::Class(Class::new(IRI::new("http://example.org/C"))),
            annotations: Vec::new(),
        }))
        .expect("invalidate cache");
    reasoner.classify().expect("second classify");
    let second = reasoner.get_statistics();
    assert_eq!(second.classification_runs, 2, "both runs really executed");
    assert!(second.signature_recomputations >= first.signature_recomputations);
    assert!(second.expansion_iterations >= first.expansion_iterations);
    assert!(second.blocking_passes >= first.blocking_passes);
}

#[test]
fn cumulative_families_are_in_the_frozen_contract() {
    use std::collections::HashSet;
    let names: HashSet<&str> = contract_specs().iter().map(|spec| spec.name).collect();
    for name in [
        "oxidowl_reasoner_signature_recomputations_total",
        "oxidowl_reasoner_tableau_expansion_iterations_total",
        "oxidowl_reasoner_tableau_blocking_passes_total",
    ] {
        assert!(names.contains(name), "missing {name}");
    }
}

#[cfg(feature = "server")]
#[tokio::test]
async fn status_reports_a_live_loaded_ontology_count() {
    use oxidowl::explanation::ExplanationService;
    use oxidowl::reasoning::ReasoningService;
    use oxidowl::server::RestApiServer;

    let service = Arc::new(
        ReasoningService::new(Ontology::new(), ReasonerConfig::default()).expect("service"),
    );
    let routes = RestApiServer::new(
        0,
        "127.0.0.1".to_string(),
        Arc::clone(&service),
        Arc::new(ExplanationService::new()),
    )
    .into_routes();

    let response = warp::test::request()
        .path("/api/v1/status")
        .reply(&routes)
        .await;
    assert_eq!(response.status(), warp::http::StatusCode::OK);
    let before: serde_json::Value = serde_json::from_slice(response.body()).expect("status JSON");
    let before_count = before["data"]["loaded_ontologies"]
        .as_u64()
        .expect("integer count");

    service.load_ontology(Ontology::new()).await.expect("load");
    let response = warp::test::request()
        .path("/api/v1/status")
        .reply(&routes)
        .await;
    let after: serde_json::Value = serde_json::from_slice(response.body()).expect("status JSON");
    let after_count = after["data"]["loaded_ontologies"]
        .as_u64()
        .expect("integer count");
    assert!(
        after_count >= before_count + 1,
        "a successful load must be counted"
    );
}
