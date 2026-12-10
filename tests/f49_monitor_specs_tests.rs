#![cfg(feature = "runtime-monitoring")]
//! Deterministic coverage for the valid RTLOla spec fixtures in
//! `tests/monitoring/fixtures/specs/`.
//!
//! Uses the smallest public event-feeding path: `monitor::start()` returns a
//! `MonitorSink`, and `MonitorSink::emit(&MonitorEvent)` pushes a bounded event
//! into the real monitor thread. No production API was added or changed.
//! Custom spec triggers map to the frozen label `custom`; the built-in spec
//! maps by exact trigger message to its five static labels.

use oxidowl::config::ObservabilityConfig;
use oxidowl::observability::ErrorKind;
use oxidowl::observability::monitor::{
    MonitorEvent, MonitorOutcome, MonitorStart, MonitorStats, start,
};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

const SPECS: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/monitoring/fixtures/specs"
);

fn spec(name: &str) -> PathBuf {
    Path::new(SPECS).join(name)
}

/// Fixed, ordered event feed used by every test unless noted.
fn sequence() -> Vec<MonitorEvent> {
    use MonitorEvent::*;
    vec![
        OpEnd {
            operation: oxidowl::observability::monitor::Operation::Load,
            duration: Duration::from_millis(10),
            outcome: MonitorOutcome::Ok,
        },
        OpEnd {
            operation: oxidowl::observability::monitor::Operation::Classify,
            duration: Duration::from_millis(1500),
            outcome: MonitorOutcome::Ok,
        },
        OpEnd {
            operation: oxidowl::observability::monitor::Operation::Consistency,
            duration: Duration::from_millis(5),
            outcome: MonitorOutcome::Err(ErrorKind::Reasoning),
        },
        OpEnd {
            operation: oxidowl::observability::monitor::Operation::Realize,
            duration: Duration::from_millis(5),
            outcome: MonitorOutcome::Err(ErrorKind::Reasoning),
        },
        MemorySample {
            bytes: 2 * 1024 * 1024 * 1024,
        },
        ConsistencyResult { consistent: false },
        OpEnd {
            operation: oxidowl::observability::monitor::Operation::Materialize,
            duration: Duration::from_millis(5),
            outcome: MonitorOutcome::Err(ErrorKind::Reasoning),
        },
        OpEnd {
            operation: oxidowl::observability::monitor::Operation::Classify,
            duration: Duration::from_millis(5),
            outcome: MonitorOutcome::Ok,
        },
        OpEnd {
            operation: oxidowl::observability::monitor::Operation::Load,
            duration: Duration::from_millis(5),
            outcome: MonitorOutcome::Ok,
        },
        OpEnd {
            operation: oxidowl::observability::monitor::Operation::Classify,
            duration: Duration::from_millis(5),
            outcome: MonitorOutcome::Ok,
        },
    ]
}

/// Errors first, then non-operation events: no success is ever in the window.
fn error_then_no_success() -> Vec<MonitorEvent> {
    use MonitorEvent::*;
    vec![
        OpEnd {
            operation: oxidowl::observability::monitor::Operation::Load,
            duration: Duration::from_millis(5),
            outcome: MonitorOutcome::Err(ErrorKind::Reasoning),
        },
        MemorySample { bytes: 1024 },
        OpEnd {
            operation: oxidowl::observability::monitor::Operation::Classify,
            duration: Duration::from_millis(5),
            outcome: MonitorOutcome::Err(ErrorKind::Reasoning),
        },
        ConsistencyResult { consistent: false },
    ]
}

/// Start a real monitor with an optional custom spec, feed the events and
/// wait (bounded) for the interpreter thread to publish its counters.
fn run_with(spec_file: Option<PathBuf>, events: &[MonitorEvent], expected: u64) -> MonitorStats {
    let mut cfg = ObservabilityConfig::default();
    if let Some(path) = spec_file {
        cfg.runtime_monitoring.spec_path = Some(path);
    }
    let sink = match start(&cfg) {
        MonitorStart::Running(sink) => sink,
        other => panic!("monitor did not start: {other:?}"),
    };
    for event in events {
        sink.emit(*event);
    }
    thread::sleep(Duration::from_millis(50));
    let deadline = Instant::now() + Duration::from_millis(1000);
    loop {
        let stats = sink.stats();
        if stats.total_violations >= expected || Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    let stats = sink.stats();
    sink.shutdown();
    stats
}

fn custom(name: &str, events: &[MonitorEvent], expected: u64) {
    let stats = run_with(Some(spec(name)), events, expected);
    assert_eq!(
        stats.total_violations, expected,
        "{name}: expected {expected} violations, got {}",
        stats.total_violations
    );
    if expected > 0 {
        assert_eq!(
            stats.violations.get("custom"),
            Some(&expected),
            "{name}: custom spec must use frozen label 'custom', got {:?}",
            stats.violations
        );
        assert_eq!(stats.violations.len(), 1, "{name}: unexpected extra labels");
    }
}

#[test]
fn builtin_spec_uses_static_labels() {
    let stats = run_with(None, &sequence(), 7);
    assert_eq!(stats.total_violations, 7, "builtin labels: {stats:?}");
    assert_eq!(stats.violations.get("slow_operation"), Some(&1));
    assert_eq!(stats.violations.get("error_burst"), Some(&4));
    assert_eq!(stats.violations.get("high_memory"), Some(&1));
    assert_eq!(stats.violations.get("inconsistency"), Some(&1));
    assert!(!stats.violations.contains_key("custom"));
}

#[test]
fn spec_slow_op_fires_once() {
    custom("spec_slow_op.rtlola", &sequence(), 1);
}

#[test]
fn spec_error_window_fires_on_burst() {
    custom("spec_error_window.rtlola", &sequence(), 4);
}

#[test]
fn spec_memory_high_fires_once() {
    custom("spec_memory_high.rtlola", &sequence(), 1);
}

#[test]
fn spec_consistency_fires_once() {
    custom("spec_consistency.rtlola", &sequence(), 1);
}

#[test]
fn spec_missed_success_fires_without_a_success() {
    custom("spec_missed_success.rtlola", &error_then_no_success(), 4);
}

#[test]
fn spec_time_window_uses_discrete_fallback() {
    custom("spec_time_window.rtlola", &sequence(), 8);
}

#[test]
fn spec_multi_trigger_fires_independently() {
    custom("spec_multi_trigger.rtlola", &sequence(), 2);
}

#[test]
fn spec_never_control_does_not_fire() {
    custom("spec_never.rtlola", &sequence(), 0);
}

#[test]
fn spec_always_control_fires_on_every_operation() {
    custom("spec_always.rtlola", &sequence(), 8);
}

#[test]
fn spec_rate_counts_errors() {
    custom("spec_rate.rtlola", &sequence(), 8);
}

/// Mutation sentinel. With OXIDOWL_MUTATED_SPEC pointing at a copy of
/// `spec_multi_trigger.rtlola` that has one trigger removed, this must FAIL
/// (the count drops from 2 to 1). Unset, it is a no-op. No production code is
/// mutated; only the fixture copy changes.
#[test]
fn mutation_sentinel_dropped_trigger() {
    if let Ok(path) = std::env::var("OXIDOWL_MUTATED_SPEC") {
        let stats = run_with(Some(PathBuf::from(path)), &sequence(), 2);
        assert_eq!(
            stats.total_violations, 2,
            "mutation detector: dropping one trigger changed the count to {}",
            stats.total_violations
        );
    }
}
