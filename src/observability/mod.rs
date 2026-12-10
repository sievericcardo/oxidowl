//! Zero-dependency Prometheus metrics core (F48-T1).
//!
//! # Why
//!
//! The owner approved a Prometheus export with **no new dependencies**: no
//! `metrics` crate, no `prometheus` crate and no new `Cargo.lock` entries.
//! This module is a small in-house registry plus an encoder for the
//! Prometheus text exposition format 0.0.4. It is compiled **only** under
//! `#[cfg(feature = "metrics")]`; without that feature the crate is unchanged
//! and no code path is touched. T1 is the pure foundation: no server wiring,
//! no textfile writer, no reasoner instrumentation.
//!
//! # One table, one export path
//!
//! [`contract_specs`] is the single source of truth for family names, HELP
//! text, types and histogram buckets. [`Registry::install_contract`] builds
//! every family from that table (validated and committed atomically), and
//! there is exactly one snapshot producer: [`Registry::snapshot`]. The
//! encoder turns that snapshot into text; it never invents a family.
//!
//! # Ownership rule
//!
//! * **Projected at scrape time, absolute values, never incremented**: all
//!   cumulative counters/gauges already in `ReasoningStatistics` (checks,
//!   runs, queries, cache hits, hyper declines, type truncations, tableau
//!   nodes, backtracks, max depth, the cumulative signature/expansion/blocking
//!   counters, `engine_info` from `last_engine`). Per-run `TableauStatistics`
//!   values are never projected; only their cumulative `ReasoningStatistics`
//!   counterparts are. They are typed as [`ProjectedCounter`] /
//!   [`ProjectedGauge`] with no increment API, and [`project_statistics`]
//!   overwrites their absolute values from statistics.
//! * **Instrumented incrementally**: only what statistics cannot provide —
//!   [`DURATION_BUCKETS_SECONDS`] histogram, `errors_total`,
//!   `last_success_timestamp_seconds`, ontology gauges, `build_info`, sampled
//!   process metrics and later `monitor_violations_total` (F49).
//!
//! All 30 families — including the three process series — live in the single
//! frozen table and are resolved as the typed handles in [`ContractMetrics`].
//!
//! A family must never be both projected and incremented.
//!
//! # Naming, labels and hot paths
//!
//! Family names are `&'static str`, start with `oxidowl_`, and counters end in
//! `_total` (typed [`MetricError`], never a panic). Both label keys and values
//! are `&'static str`: runtime ontology data (IRIs, paths, names, error
//! strings) cannot become a label value. Label-taking writes lock and scan the
//! sample Vec and MUST NOT be used on a hot path; call `bind(labels)` once and
//! use the returned `Bound*` handle, whose writes are relaxed atomics only.
//!
//! ```compile_fail
//! use oxidowl::observability::{Label, LabelKey};
//! // A runtime IRI / individual name is not `'static`, so this cannot compile:
//! let runtime = String::from("http://example.org/alice");
//! let _label = Label::new(LabelKey::Kind, runtime.as_str());
//! ```

mod contract;
mod handles;
mod instrument;
/// Opt-in RTLOla runtime monitor: actor thread, bounded sink and fail-open
/// spec handling. Absent from the graph unless `runtime-monitoring` is on.
#[cfg(feature = "runtime-monitoring")]
pub mod monitor;
mod prometheus;
mod registry;
mod snapshot;
pub mod textfile;

pub use contract::{
    ContractMetrics, DURATION_BUCKETS_SECONDS, FamilySpec, ProjectedCounter, ProjectedGauge,
    contract_specs,
};
pub use handles::{
    BoundCounter, BoundGauge, BoundHistogram, Counter, ErrorKind, Gauge, Histogram, Label,
    LabelKey, MetricError, OperationLabel,
};
pub use instrument::{
    finish_operation, global_registry, init_process_clock, install_global_registry, record_error,
    record_last_success, record_ontology_gauges, record_operation, sample_process_metrics,
};
pub use prometheus::{MetricType, encode, format_value};
pub use registry::Registry;
pub(crate) use snapshot::record_statistics;
pub use snapshot::{
    MetricsSnapshot, ObservedStatistics, OntologyGauges, SnapshotBucket, SnapshotFamily,
    SnapshotSample, accumulated_statistics, project_statistics,
};
