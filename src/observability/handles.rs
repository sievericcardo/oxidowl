//! Label vocabulary, typed errors and metric handles.
//!
//! Every handle offers a label-taking convenience method (`add`, `set`,
//! `observe`, …) that **locks the family's sample Vec and linearly scans the
//! label tuples before writing**. Those methods are for tests, one-off setup
//! and non-hot paths only. Hot paths MUST call `bind(labels)` once and keep the
//! returned `Bound*` handle: a bound write touches only relaxed atomics (plus
//! a binary search over the static bucket table in `BoundHistogram::observe`)
//! — no `Mutex`, no Vec scan, no allocation, no string formatting.
//!
//! Label keys and values are both `&'static str`; runtime ontology data (IRIs,
//! paths, individual names, error strings) cannot become a label value.

use std::fmt;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

use super::prometheus::MetricType;
use super::registry::{Family, HistogramSlot, SampleSlot, ValueSlot, histogram_slot, scalar_slot};
use crate::error::ErrorCategory;

/// The only label keys the registry can emit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LabelKey {
    Operation,
    Kind,
    Engine,
    Rule,
    Version,
}

impl LabelKey {
    /// All five keys, for cardinality assertions and documentation.
    pub const ALL: &'static [Self] = &[
        Self::Operation,
        Self::Kind,
        Self::Engine,
        Self::Rule,
        Self::Version,
    ];

    /// The wire spelling of the key.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Operation => "operation",
            Self::Kind => "kind",
            Self::Engine => "engine",
            Self::Rule => "rule",
            Self::Version => "version",
        }
    }
}

/// A single label; the `'static` bound is the security boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Label {
    key: LabelKey,
    value: &'static str,
}

impl Label {
    /// Construct a label from a fixed key and a static value.
    #[must_use]
    pub const fn new(key: LabelKey, value: &'static str) -> Self {
        Self { key, value }
    }

    /// The fixed key.
    #[must_use]
    pub const fn key(self) -> LabelKey {
        self.key
    }

    /// The static value.
    #[must_use]
    pub const fn value(self) -> &'static str {
        self.value
    }
}

/// Bounded `operation` label set for the duration histogram.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OperationLabel {
    Load,
    Classify,
    Realize,
    Consistency,
    Materialize,
}

impl OperationLabel {
    /// The complete bounded set (five operations).
    pub const ALL: &'static [Self] = &[
        Self::Load,
        Self::Classify,
        Self::Realize,
        Self::Consistency,
        Self::Materialize,
    ];

    /// The wire spelling of the operation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Load => "load",
            Self::Classify => "classify",
            Self::Realize => "realize",
            Self::Consistency => "consistency",
            Self::Materialize => "materialize",
        }
    }
}

/// Bounded `kind` label set for `oxidowl_reasoner_errors_total`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    Input,
    Reasoning,
    Config,
    Network,
    Resource,
    Internal,
}

impl ErrorKind {
    /// The complete bounded set (one label per `ErrorCategory`).
    pub const ALL: &'static [Self] = &[
        Self::Input,
        Self::Reasoning,
        Self::Config,
        Self::Network,
        Self::Resource,
        Self::Internal,
    ];

    /// The wire spelling of the error kind.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Input => "input",
            Self::Reasoning => "reasoning",
            Self::Config => "config",
            Self::Network => "network",
            Self::Resource => "resource",
            Self::Internal => "internal",
        }
    }
}

/// Map each public [`ErrorCategory`] to one fixed, bounded metric label.
///
/// The match is exhaustive on purpose: adding a category to `Error` must fail
/// to compile here until it is given an explicit, documented label. No error
/// message, IRI or identifier can reach the `kind` label.
impl From<ErrorCategory> for ErrorKind {
    fn from(category: ErrorCategory) -> Self {
        match category {
            ErrorCategory::Input => Self::Input,
            ErrorCategory::Reasoning => Self::Reasoning,
            ErrorCategory::Config => Self::Config,
            ErrorCategory::Network => Self::Network,
            ErrorCategory::Resource => Self::Resource,
            // `Error::Unsupported` has no separate category: Error::category()
            // places it in Internal, so it is correctly labelled "internal".
            ErrorCategory::Internal => Self::Internal,
        }
    }
}

/// Typed, non-panicking registration/observation errors.
///
/// `PartialEq` is deliberately not derived: `InvalidValue` carries an `f64`,
/// and `NaN != NaN` would make equality surprising. Use `matches!` in tests.
#[derive(Debug, Clone)]
pub enum MetricError {
    /// A family name broke the `oxidowl_` / `_total` naming contract.
    InvalidName {
        /// The rejected name.
        name: &'static str,
        /// Why it was rejected.
        reason: &'static str,
    },
    /// A family with the same name was already registered.
    DuplicateName {
        /// The duplicate name.
        name: &'static str,
    },
    /// A value was rejected (non-finite gauge/observation, negative counter,
    /// or a malformed bucket set).
    InvalidValue {
        /// The rejected value (`0.0` for bucket-set errors).
        value: f64,
        /// Why it was rejected.
        reason: &'static str,
    },
    /// A bucket set was empty, non-finite, non-positive or not ascending.
    InvalidBuckets {
        /// Why it was rejected.
        reason: &'static str,
    },
    /// An existing family has a different type or bucket set than the table.
    KindMismatch {
        /// The conflicting family name.
        name: &'static str,
        /// Why it conflicts.
        reason: &'static str,
    },
    /// An internal handle could not be resolved from the contract table.
    MissingFamily {
        /// The family name that was not found.
        name: &'static str,
    },
}

impl fmt::Display for MetricError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidName { name, reason } => {
                write!(formatter, "invalid metric name {name:?}: {reason}")
            }
            Self::DuplicateName { name } => {
                write!(formatter, "metric family {name:?} is already registered")
            }
            Self::InvalidValue { value, reason } => {
                write!(formatter, "invalid metric value {value}: {reason}")
            }
            Self::InvalidBuckets { reason } => {
                write!(formatter, "invalid histogram buckets: {reason}")
            }
            Self::KindMismatch { name, reason } => {
                write!(formatter, "metric family {name:?}: {reason}")
            }
            Self::MissingFamily { name } => {
                write!(formatter, "contract family {name:?} was not registered")
            }
        }
    }
}

impl std::error::Error for MetricError {}

fn saturating_fetch_add(cell: &AtomicU64, by: u64) {
    let mut current = cell.load(Ordering::Relaxed);
    loop {
        let next = current.saturating_add(by);
        match cell.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return,
            Err(observed) => current = observed,
        }
    }
}

fn saturating_add_bits(cell: &AtomicU64, delta: f64) {
    let mut current = cell.load(Ordering::Relaxed);
    loop {
        let next = f64::from_bits(current) + delta;
        let next = if next.is_finite() { next } else { f64::MAX };
        match cell.compare_exchange_weak(
            current,
            next.to_bits(),
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => return,
            Err(observed) => current = observed,
        }
    }
}

fn observe_into(
    slot: &HistogramSlot,
    buckets: &'static [f64],
    seconds: f64,
) -> Result<(), MetricError> {
    if !seconds.is_finite() || seconds < 0.0 {
        return Err(MetricError::InvalidValue {
            value: seconds,
            reason: "durations must be finite and non-negative",
        });
    }
    let first_bucket = buckets.partition_point(|boundary| *boundary < seconds);
    for cell in slot.buckets[first_bucket..].iter() {
        saturating_fetch_add(cell, 1);
    }
    saturating_fetch_add(&slot.count, 1);
    saturating_add_bits(&slot.sum_bits, seconds);
    Ok(())
}

fn signed_counter_add(cell: &AtomicU64, by: i64) -> Result<(), MetricError> {
    if by < 0 {
        return Err(MetricError::InvalidValue {
            value: by as f64,
            reason: "counters cannot decrease",
        });
    }
    saturating_fetch_add(cell, u64::try_from(by).unwrap_or(u64::MAX));
    Ok(())
}

fn store_gauge(cell: &AtomicU64, value: f64) -> Result<(), MetricError> {
    if !value.is_finite() {
        return Err(MetricError::InvalidValue {
            value,
            reason: "gauge values must be finite",
        });
    }
    cell.store(value.to_bits(), Ordering::Relaxed);
    Ok(())
}

fn check_family_kind(
    family: &Arc<Family>,
    expected: MetricType,
    name: &'static str,
) -> Result<(), MetricError> {
    if family.metric_type != expected {
        return Err(MetricError::KindMismatch {
            name,
            reason: "contract family has an unexpected type",
        });
    }
    Ok(())
}

/// Cloneable handle to a counter family.
#[derive(Debug, Clone)]
pub struct Counter {
    pub(crate) family: Arc<Family>,
}

impl Counter {
    /// Resolve one labelled series once. Hot paths must bind once and reuse
    /// the returned [`BoundCounter`].
    pub fn bind(&self, labels: &[Label]) -> Result<BoundCounter, MetricError> {
        Ok(BoundCounter {
            slot: scalar_slot(&self.family, labels),
        })
    }

    /// Increment a labelled series.
    ///
    /// **Locks and scans the sample Vec** — not for hot paths; use [`Self::bind`].
    pub fn inc(&self, labels: &[Label]) {
        self.add(labels, 1);
    }

    /// Add a non-negative integer to a labelled series.
    ///
    /// **Locks and scans the sample Vec** — not for hot paths; use [`Self::bind`].
    pub fn add(&self, labels: &[Label], by: u64) {
        let slot = scalar_slot(&self.family, labels);
        saturating_fetch_add(&slot.raw, by);
    }

    /// Add a signed integer, rejecting negative values.
    ///
    /// **Locks and scans the sample Vec** — not for hot paths; use [`Self::bind`].
    pub fn try_add_signed(&self, labels: &[Label], by: i64) -> Result<(), MetricError> {
        let slot = scalar_slot(&self.family, labels);
        signed_counter_add(&slot.raw, by)
    }

    pub(crate) fn from_family(family: Arc<Family>) -> Result<Self, MetricError> {
        let name = family.name;
        check_family_kind(&family, MetricType::Counter, name)?;
        Ok(Self { family })
    }
}

/// A counter series resolved once at bind time.
///
/// `Clone + Send + Sync`; writes are relaxed atomics only.
#[derive(Debug, Clone)]
pub struct BoundCounter {
    slot: Arc<ValueSlot>,
}

impl BoundCounter {
    /// Increment this already-bound series.
    pub fn inc(&self) {
        self.add(1);
    }

    /// Add a non-negative integer to this already-bound series.
    pub fn add(&self, by: u64) {
        saturating_fetch_add(&self.slot.raw, by);
    }

    /// Store an absolute cumulative value from the existing statistics.
    /// Reserved for projected families; never use for instrumented counters.
    pub(crate) fn store_absolute(&self, value: u64) {
        self.slot.raw.store(value, Ordering::Relaxed);
    }

    /// Add a signed integer, rejecting negative values.
    pub fn try_add_signed(&self, by: i64) -> Result<(), MetricError> {
        signed_counter_add(&self.slot.raw, by)
    }
}

/// Cloneable handle to a gauge family.
#[derive(Debug, Clone)]
pub struct Gauge {
    pub(crate) family: Arc<Family>,
}

impl Gauge {
    /// Resolve one labelled series once. Hot paths must bind once and reuse
    /// the returned [`BoundGauge`].
    pub fn bind(&self, labels: &[Label]) -> Result<BoundGauge, MetricError> {
        Ok(BoundGauge {
            slot: scalar_slot(&self.family, labels),
        })
    }

    /// Set a labelled series, rejecting non-finite values; negatives allowed.
    ///
    /// **Locks and scans the sample Vec** — not for hot paths; use [`Self::bind`].
    pub fn try_set(&self, labels: &[Label], value: f64) -> Result<(), MetricError> {
        let slot = scalar_slot(&self.family, labels);
        store_gauge(&slot.raw, value)
    }

    /// Set a labelled series; non-finite values are silently ignored.
    ///
    /// **Locks and scans the sample Vec** — not for hot paths; use [`Self::bind`].
    pub fn set(&self, labels: &[Label], value: f64) {
        let _ = self.try_set(labels, value);
    }

    /// Zero every existing series under one samples lock, then write `labels`.
    ///
    /// This is only for absolute, exclusive gauge values that must not leave
    /// stale labelled series behind (`engine_info`). The temporary lock is
    /// released before the series is resolved again for the write, so the two
    /// lock scopes cannot deadlock. The special call `(&[], 0.0)` clears the
    /// whole family without creating an unlabelled zero series.
    pub(crate) fn try_set_exclusive(
        &self,
        labels: &[Label],
        value: f64,
    ) -> Result<(), MetricError> {
        {
            let mut samples = super::registry::lock_samples(&self.family);
            for sample in samples.iter_mut() {
                if let SampleSlot::Scalar(slot) = sample {
                    slot.raw.store(0.0_f64.to_bits(), Ordering::Relaxed);
                }
            }
        }
        if labels.is_empty() && value == 0.0 {
            return Ok(());
        }
        let slot = scalar_slot(&self.family, labels);
        store_gauge(&slot.raw, value)
    }

    pub(crate) fn from_family(family: Arc<Family>) -> Result<Self, MetricError> {
        let name = family.name;
        check_family_kind(&family, MetricType::Gauge, name)?;
        Ok(Self { family })
    }
}

/// A gauge series resolved once at bind time.
///
/// `Clone + Send + Sync`; writes are relaxed atomics only.
#[derive(Debug, Clone)]
pub struct BoundGauge {
    slot: Arc<ValueSlot>,
}

impl BoundGauge {
    /// Set this already-bound series; non-finite values are silently ignored.
    pub fn set(&self, value: f64) {
        let _ = self.try_set(value);
    }

    /// Set this already-bound series, rejecting non-finite values.
    pub fn try_set(&self, value: f64) -> Result<(), MetricError> {
        store_gauge(&self.slot.raw, value)
    }
}

/// Cloneable handle to a histogram family.
#[derive(Debug, Clone)]
pub struct Histogram {
    pub(crate) family: Arc<Family>,
}

impl Histogram {
    /// Resolve one labelled series once. Hot paths must bind once and reuse
    /// the returned [`BoundHistogram`].
    pub fn bind(&self, labels: &[Label]) -> Result<BoundHistogram, MetricError> {
        Ok(BoundHistogram {
            slot: histogram_slot(&self.family, labels),
            buckets: self.family.buckets,
        })
    }

    /// Observe one duration in seconds.
    ///
    /// **Locks and scans the sample Vec** — not for hot paths; use [`Self::bind`].
    pub fn observe(&self, labels: &[Label], seconds: f64) -> Result<(), MetricError> {
        let slot = histogram_slot(&self.family, labels);
        observe_into(&slot, self.family.buckets, seconds)
    }

    pub(crate) fn from_family(family: Arc<Family>) -> Result<Self, MetricError> {
        let name = family.name;
        check_family_kind(&family, MetricType::Histogram, name)?;
        Ok(Self { family })
    }
}

/// A histogram series resolved once at bind time.
///
/// `Clone + Send + Sync`; writes are relaxed atomics plus a binary search over
/// the static bucket boundaries — no lock, no Vec scan, no allocation.
#[derive(Debug, Clone)]
pub struct BoundHistogram {
    slot: Arc<HistogramSlot>,
    buckets: &'static [f64],
}

impl BoundHistogram {
    /// Observe one duration in seconds on this already-bound series.
    pub fn observe(&self, seconds: f64) -> Result<(), MetricError> {
        observe_into(&self.slot, self.buckets, seconds)
    }
}
