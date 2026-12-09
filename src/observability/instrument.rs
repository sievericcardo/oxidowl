//! Boundary instrumentation and process samples (F48-T3).
//!
//! Everything here is incremental: `operation_duration_seconds`,
//! `errors_total`, `last_success_timestamp_seconds`, ontology gauges and the
//! process gauges/counter. Families already maintained by
//! `ReasoningStatistics` are **never** written by this module — they are
//! absolute projections from `project_statistics`.
//!
//! Instrumentation lives at the service/CLI boundary only. The tableau and
//! executor hot paths are unchanged, and without `metrics` this entire module
//! (and every call site) compiles out.

use std::sync::{
    Arc, Mutex, OnceLock, PoisonError,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::Result;
use crate::error::ErrorCategory;
use crate::ontology::Ontology;

use super::contract::ContractMetrics;
use super::handles::{ErrorKind, Label, LabelKey, OperationLabel};
use super::registry::Registry;
use super::snapshot::OntologyGauges;

/// Process-wide registry shared by the batch exporter and the REST server.
///
/// A plain build has no registry at all. Installing is idempotent: the first
/// caller wins and every later caller gets the same `Arc`.
static GLOBAL_REGISTRY: OnceLock<Arc<Registry>> = OnceLock::new();
static GLOBAL_CONTRACT: OnceLock<Option<Mutex<ContractMetrics>>> = OnceLock::new();

/// Process-start approximation, initialised at the earliest observability
/// initialisation in `main()` / server startup.
///
/// This is the first time the metrics clock is touched, not the true OS
/// process-creation instant; no better precision is claimed.
static PROCESS_START: OnceLock<SystemTime> = OnceLock::new();

/// Record the process-start approximation once (idempotent).
pub fn init_process_clock() {
    let _ = PROCESS_START.set(SystemTime::now());
}

fn process_start_unix_seconds() -> f64 {
    let start = PROCESS_START.get_or_init(SystemTime::now);
    match start.duration_since(UNIX_EPOCH) {
        Ok(elapsed) => elapsed.as_secs_f64(),
        Err(_) => 0.0,
    }
}

fn now_unix_seconds() -> f64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(elapsed) => elapsed.as_secs_f64(),
        Err(_) => 0.0,
    }
}

/// Install (once) the registry used by process-wide boundary instrumentation.
///
/// The full frozen contract (including the three process families) is
/// installed together; a collision leaves the handles absent but never
/// panics, so a scrape or a batch export can still proceed.
#[must_use]
pub fn install_global_registry() -> Arc<Registry> {
    init_process_clock();
    GLOBAL_REGISTRY
        .get_or_init(|| {
            let registry = Arc::new(Registry::new());
            let contract = match registry.install_contract() {
                Ok(handles) => Some(Mutex::new(handles)),
                Err(error) => {
                    eprintln!(
                        "warn: metrics contract unavailable, instrumentation is a no-op: {error}"
                    );
                    None
                }
            };
            let _ = GLOBAL_CONTRACT.set(contract);
            Arc::clone(&registry)
        })
        .clone()
}

/// The installed global registry, if observability has been initialised.
#[must_use]
pub fn global_registry() -> Option<Arc<Registry>> {
    GLOBAL_REGISTRY.get().cloned()
}

fn with_contract<T>(write: impl FnOnce(&ContractMetrics) -> T, skip: T) -> T {
    match GLOBAL_CONTRACT.get() {
        Some(Some(handles)) => {
            let guard = handles.lock().unwrap_or_else(PoisonError::into_inner);
            write(&guard)
        }
        _ => skip,
    }
}

/// Increment `oxidowl_monitor_violations_total` with a **static** rule label.
///
/// Called only by the monitor thread. A missing registry is a no-op so a
/// violation can never fail a reasoning run. Runtime rule names stay in logs.
#[cfg(feature = "runtime-monitoring")]
pub(crate) fn record_monitor_violation(label: &'static str) {
    with_contract(
        |handles| {
            handles
                .monitor_violations
                .inc(&[Label::new(LabelKey::Rule, label)]);
        },
        (),
    );
}

/// Increment `oxidowl_monitor_events_dropped_total` (no labels).
///
/// Called on every `try_send` failure in the runtime monitor. Missing metrics
/// handles are a no-op so event loss can never fail a reasoning run.
#[cfg(feature = "runtime-monitoring")]
pub(crate) fn record_monitor_event_drop() {
    with_contract(
        |handles| {
            handles.monitor_events_dropped.inc(&[]);
        },
        (),
    );
}

/// Record one completed bounded operation.
///
/// Deterministic: the caller supplies the `Duration`, so no clock is read
/// here. Unknown/uninitialised instrumentation is a no-op.
pub fn record_operation(label: OperationLabel, duration: Duration) {
    let seconds = duration.as_secs_f64();
    with_contract(
        |handles| {
            let _ = handles
                .operation_duration_seconds
                .observe(&[Label::new(LabelKey::Operation, label.as_str())], seconds);
        },
        (),
    );
}

/// Record one failed boundary operation, labelled only by its bounded kind.
pub fn record_error(category: ErrorCategory) {
    let kind = ErrorKind::from(category);
    with_contract(
        |handles| {
            handles
                .errors
                .inc(&[Label::new(LabelKey::Kind, kind.as_str())]);
        },
        (),
    );
}

/// Record the unix timestamp of the last successful boundary operation.
///
/// Error paths never call this: a failed operation cannot move the timestamp.
pub fn record_last_success() {
    with_contract(
        |handles| {
            handles
                .last_success_timestamp_seconds
                .set(&[], now_unix_seconds());
        },
        (),
    );
}

/// Set the six ontology gauges from a successfully loaded ontology.
///
/// The last successfully loaded ontology wins: each successful load overwrites
/// all six series with that ontology's own counts. The signature is computed
/// once here, on the load path — never per scrape — and an unreadable ontology
/// leaves the previous values untouched.
pub fn record_ontology_gauges(ontology: &Ontology) {
    let signature = match ontology.signature() {
        Ok(signature) => signature,
        Err(_) => return,
    };
    let value = |count: usize| u64::try_from(count).unwrap_or(u64::MAX);
    let gauges = OntologyGauges::new()
        .with_axioms(value(ontology.axioms().len()))
        .with_classes(value(signature.classes.len()))
        .with_individuals(value(signature.individuals.len()))
        .with_object_properties(value(signature.object_properties.len()))
        .with_data_properties(value(signature.data_properties.len()))
        .with_annotation_properties(value(signature.annotation_properties.len()));
    with_contract(|handles| gauges.apply_to(handles), ());
}

/// Finish one bounded boundary operation: duration always, then one error or
/// one success signal. Used by both the service and the batch CLI wrappers.
pub fn finish_operation<T>(label: OperationLabel, started: Instant, result: &Result<T>) {
    let elapsed = started.elapsed();
    record_operation(label, elapsed);
    #[cfg(feature = "runtime-monitoring")]
    {
        let outcome = match result {
            Ok(_) => super::monitor::MonitorOutcome::Ok,
            Err(error) => super::monitor::MonitorOutcome::Err(ErrorKind::from(error.category())),
        };
        super::monitor::emit_op_end(label.into(), elapsed, outcome);
    }
    match result {
        Ok(_) => record_last_success(),
        Err(error) => record_error(error.category()),
    }
}

/// Last whole-second CPU sample published to the counter.
static LAST_CPU_SECONDS: AtomicU64 = AtomicU64::new(0);

/// Sample the process families from the frozen contract handles.
///
/// RSS and start time are gauges (absolute values). CPU time is a counter, so
/// only the whole-second increase since the previous sample is added. A failed
/// platform sample leaves every series at its previous value: never errors a
/// scrape or an export.
pub fn sample_process_metrics(handles: &ContractMetrics) {
    if let Some(bytes) = crate::performance::current_rss_bytes() {
        handles.process_resident_memory_bytes.set(&[], bytes as f64);
        #[cfg(feature = "runtime-monitoring")]
        super::monitor::emit_memory_sample(bytes as u64);
    }
    // Materialise the zero-valued series even before the first whole second
    // elapses, so the exposition always carries this family.
    handles.process_cpu_seconds.add(&[], 0);
    if let Some(seconds) = crate::performance::current_cpu_seconds() {
        let whole = seconds as u64;
        let previous = LAST_CPU_SECONDS.swap(whole, Ordering::Relaxed);
        if whole > previous {
            handles.process_cpu_seconds.add(&[], whole - previous);
        }
    }
    let _ = handles
        .process_start_time_seconds
        .try_set(&[], process_start_unix_seconds());
}
