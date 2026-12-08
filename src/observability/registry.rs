//! Zero-dependency metric registry: storage, family discovery and snapshot.
//!
//! Atomic values use `Ordering::Relaxed` throughout: counters are `AtomicU64`
//! with saturating add, gauges and histogram sums store `f64::to_bits()` in
//! `AtomicU64`. A short `std::sync::Mutex` guards only family/series discovery;
//! it is taken by label-taking convenience writes and by `bind`, never by a
//! bound write. Poisoned locks are recovered with `into_inner()` (no panic).
//!
//! Family names, HELP text, types and histogram buckets come exclusively from
//! the [`FAMILY_TABLE`](super::contract::FAMILY_TABLE) in `contract.rs`.
//! `Registry::snapshot()` is the one export path for a plain snapshot.

use std::sync::{
    Mutex, PoisonError,
    atomic::{AtomicU64, Ordering},
};

use super::contract::{ContractMetrics, FAMILY_TABLE, FamilyId};
use super::handles::{Counter, Gauge, Histogram, Label, MetricError};
use super::prometheus::MetricType;
use super::snapshot::{MetricsSnapshot, SnapshotBucket, SnapshotFamily, SnapshotSample};

const NAME_PREFIX: &str = "oxidowl_";
const COUNTER_SUFFIX: &str = "_total";
const MIN_NAME_LEN: usize = NAME_PREFIX.len() + 1 + COUNTER_SUFFIX.len();

fn validate_name(name: &'static str, metric_type: MetricType) -> Result<(), MetricError> {
    if !name.starts_with(NAME_PREFIX) {
        return Err(MetricError::InvalidName {
            name,
            reason: "names must start with oxidowl_",
        });
    }
    if metric_type == MetricType::Counter {
        if !name.ends_with(COUNTER_SUFFIX) {
            return Err(MetricError::InvalidName {
                name,
                reason: "counter names must end with _total",
            });
        }
        if name.len() < MIN_NAME_LEN {
            return Err(MetricError::InvalidName {
                name,
                reason: "counter name has no stem between oxidowl_ and _total",
            });
        }
    } else if name.len() <= NAME_PREFIX.len() {
        return Err(MetricError::InvalidName {
            name,
            reason: "name has no stem after oxidowl_",
        });
    }
    Ok(())
}

fn validate_buckets(buckets: &[f64]) -> Result<(), MetricError> {
    if buckets.is_empty() {
        return Err(MetricError::InvalidBuckets {
            reason: "bucket set must not be empty",
        });
    }
    if !buckets
        .iter()
        .all(|boundary| boundary.is_finite() && *boundary > 0.0)
    {
        return Err(MetricError::InvalidBuckets {
            reason: "bucket boundaries must be finite and positive",
        });
    }
    if !buckets.windows(2).all(|pair| pair[0] < pair[1]) {
        return Err(MetricError::InvalidBuckets {
            reason: "bucket boundaries must be strictly ascending",
        });
    }
    Ok(())
}

/// Atomic scalar sample storage.
#[derive(Debug)]
pub(crate) struct ValueSlot {
    pub(crate) labels: Box<[Label]>,
    pub(crate) raw: AtomicU64,
}

impl ValueSlot {
    fn new(labels: &[Label]) -> Self {
        Self {
            labels: labels.to_vec().into_boxed_slice(),
            raw: AtomicU64::new(0),
        }
    }
}

/// Atomic histogram sample storage; `sum_bits` holds an `f64` bit pattern.
#[derive(Debug)]
pub(crate) struct HistogramSlot {
    pub(crate) labels: Box<[Label]>,
    pub(crate) buckets: Box<[AtomicU64]>,
    pub(crate) sum_bits: AtomicU64,
    pub(crate) count: AtomicU64,
}

impl HistogramSlot {
    fn new(labels: &[Label], bucket_count: usize) -> Self {
        Self {
            labels: labels.to_vec().into_boxed_slice(),
            buckets: (0..bucket_count)
                .map(|_| AtomicU64::new(0))
                .collect::<Vec<_>>()
                .into_boxed_slice(),
            sum_bits: AtomicU64::new(0),
            count: AtomicU64::new(0),
        }
    }
}

#[derive(Debug)]
pub(crate) enum SampleSlot {
    Scalar(std::sync::Arc<ValueSlot>),
    Histogram(std::sync::Arc<HistogramSlot>),
}

impl SampleSlot {
    pub(crate) fn labels(&self) -> &[Label] {
        match self {
            Self::Scalar(slot) => &slot.labels,
            Self::Histogram(slot) => &slot.labels,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Family {
    pub(crate) name: &'static str,
    pub(crate) help: &'static str,
    pub(crate) metric_type: MetricType,
    pub(crate) buckets: &'static [f64],
    samples: Mutex<Vec<SampleSlot>>,
}

impl Family {
    fn new(
        name: &'static str,
        help: &'static str,
        metric_type: MetricType,
        buckets: &'static [f64],
    ) -> Self {
        Self {
            name,
            help,
            metric_type,
            buckets,
            samples: Mutex::new(Vec::new()),
        }
    }
}

pub(crate) fn lock_samples(family: &Family) -> std::sync::MutexGuard<'_, Vec<SampleSlot>> {
    family
        .samples
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Resolve (or create) one labelled scalar series. Locks and scans.
pub(crate) fn scalar_slot(family: &Family, labels: &[Label]) -> std::sync::Arc<ValueSlot> {
    let mut samples = lock_samples(family);
    if let Some(SampleSlot::Scalar(slot)) = samples.iter().find(|sample| sample.labels() == labels)
    {
        return std::sync::Arc::clone(slot);
    }
    let slot = std::sync::Arc::new(ValueSlot::new(labels));
    samples.push(SampleSlot::Scalar(std::sync::Arc::clone(&slot)));
    slot
}

/// Resolve (or create) one labelled histogram series. Locks and scans.
pub(crate) fn histogram_slot(family: &Family, labels: &[Label]) -> std::sync::Arc<HistogramSlot> {
    let mut samples = lock_samples(family);
    if let Some(SampleSlot::Histogram(slot)) =
        samples.iter().find(|sample| sample.labels() == labels)
    {
        return std::sync::Arc::clone(slot);
    }
    let slot = std::sync::Arc::new(HistogramSlot::new(labels, family.buckets.len()));
    samples.push(SampleSlot::Histogram(std::sync::Arc::clone(&slot)));
    slot
}

/// An empty, zero-dependency metric registry.
#[derive(Debug, Default)]
pub struct Registry {
    families: Mutex<Vec<std::sync::Arc<Family>>>,
}

impl Registry {
    /// Create an empty registry (no families, empty exposition).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock_families(&self) -> std::sync::MutexGuard<'_, Vec<std::sync::Arc<Family>>> {
        self.families.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn register(
        &self,
        name: &'static str,
        help: &'static str,
        metric_type: MetricType,
        buckets: &'static [f64],
    ) -> Result<std::sync::Arc<Family>, MetricError> {
        validate_name(name, metric_type)?;
        if metric_type == MetricType::Histogram {
            validate_buckets(buckets)?;
        }
        let mut families = self.lock_families();
        if families.iter().any(|family| family.name == name) {
            return Err(MetricError::DuplicateName { name });
        }
        let family = std::sync::Arc::new(Family::new(name, help, metric_type, buckets));
        families.push(std::sync::Arc::clone(&family));
        Ok(family)
    }

    /// Register a counter family (`oxidowl_` prefix, `_total` suffix).
    pub fn register_counter(
        &self,
        name: &'static str,
        help: &'static str,
    ) -> Result<Counter, MetricError> {
        Ok(Counter {
            family: self.register(name, help, MetricType::Counter, &[])?,
        })
    }

    /// Register a gauge family (`oxidowl_` prefix).
    pub fn register_gauge(
        &self,
        name: &'static str,
        help: &'static str,
    ) -> Result<Gauge, MetricError> {
        Ok(Gauge {
            family: self.register(name, help, MetricType::Gauge, &[])?,
        })
    }

    /// Register a histogram family with an explicit ascending bucket set.
    pub fn register_histogram(
        &self,
        name: &'static str,
        help: &'static str,
        buckets: &'static [f64],
    ) -> Result<Histogram, MetricError> {
        Ok(Histogram {
            family: self.register(name, help, MetricType::Histogram, buckets)?,
        })
    }

    /// Look up an already-registered counter by its frozen name.
    #[must_use]
    pub fn counter(&self, name: &str) -> Option<Counter> {
        self.lock_families()
            .iter()
            .find(|family| family.name == name && family.metric_type == MetricType::Counter)
            .map(|family| Counter {
                family: std::sync::Arc::clone(family),
            })
    }

    /// Look up an already-registered gauge by its frozen name.
    #[must_use]
    pub fn gauge(&self, name: &str) -> Option<Gauge> {
        self.lock_families()
            .iter()
            .find(|family| family.name == name && family.metric_type == MetricType::Gauge)
            .map(|family| Gauge {
                family: std::sync::Arc::clone(family),
            })
    }

    /// Look up an already-registered histogram by its frozen name.
    #[must_use]
    pub fn histogram(&self, name: &str) -> Option<Histogram> {
        self.lock_families()
            .iter()
            .find(|family| family.name == name && family.metric_type == MetricType::Histogram)
            .map(|family| Histogram {
                family: std::sync::Arc::clone(family),
            })
    }

    /// Register the whole contract table and return typed handles.
    ///
    /// Validation and commit happen under a single families lock: a collision
    /// anywhere in the table registers nothing. A second call is idempotent
    /// and returns handles to the existing families.
    pub fn install_contract(&self) -> Result<ContractMetrics, MetricError> {
        if FAMILY_TABLE.len() != FamilyId::ALL.len() {
            return Err(MetricError::MissingFamily {
                name: "family table is out of sync with FamilyId::ALL",
            });
        }
        for spec in FAMILY_TABLE {
            validate_name(spec.name, spec.kind)?;
            if spec.kind == MetricType::Histogram {
                validate_buckets(spec.buckets)?;
            }
        }

        let mut families = self.lock_families();
        let mut resolved: Vec<Option<std::sync::Arc<Family>>> =
            Vec::with_capacity(FAMILY_TABLE.len());
        let mut first_collision: Option<&'static str> = None;
        for spec in FAMILY_TABLE {
            if let Some(existing) = families.iter().find(|family| family.name == spec.name) {
                if existing.metric_type != spec.kind
                    || existing.buckets != spec.buckets
                    || existing.help != spec.help
                {
                    return Err(MetricError::KindMismatch {
                        name: spec.name,
                        reason: "existing family has a different type, bucket set or HELP text",
                    });
                }
                if first_collision.is_none() {
                    first_collision = Some(spec.name);
                }
                resolved.push(Some(std::sync::Arc::clone(existing)));
            } else {
                resolved.push(None);
            }
        }
        if let Some(name) = first_collision {
            if resolved.iter().any(Option::is_none) {
                return Err(MetricError::DuplicateName { name });
            }
        } else {
            for (spec, slot) in FAMILY_TABLE.iter().zip(resolved.iter_mut()) {
                let family =
                    std::sync::Arc::new(Family::new(spec.name, spec.help, spec.kind, spec.buckets));
                families.push(std::sync::Arc::clone(&family));
                *slot = Some(family);
            }
        }

        let mut committed = Vec::with_capacity(resolved.len());
        for (spec, slot) in FAMILY_TABLE.iter().zip(resolved) {
            committed.push(slot.ok_or(MetricError::MissingFamily { name: spec.name })?);
        }
        ContractMetrics::from_families(&committed)
    }

    /// Project every family's current atomic values into a plain snapshot.
    ///
    /// This is the **only** snapshot producer. Families are sorted by name and
    /// samples by label tuple, so repeated snapshots are byte-identical.
    #[must_use]
    pub fn snapshot(&self) -> MetricsSnapshot {
        let families = self.lock_families();
        let mut projected = Vec::with_capacity(families.len());
        for family in families.iter() {
            let samples = lock_samples(family);
            let mut projected_samples = Vec::with_capacity(samples.len());
            for sample in samples.iter() {
                match sample {
                    SampleSlot::Scalar(slot) => {
                        let raw = slot.raw.load(Ordering::Relaxed);
                        let value = if family.metric_type == MetricType::Gauge {
                            f64::from_bits(raw)
                        } else {
                            raw as f64
                        };
                        projected_samples.push(SnapshotSample::Value {
                            labels: slot.labels.to_vec(),
                            value,
                        });
                    }
                    SampleSlot::Histogram(slot) => {
                        let count = slot.count.load(Ordering::Relaxed);
                        let mut buckets: Vec<SnapshotBucket> = family
                            .buckets
                            .iter()
                            .zip(slot.buckets.iter())
                            .map(|(&upper_bound, cell)| SnapshotBucket {
                                upper_bound,
                                cumulative_count: cell.load(Ordering::Relaxed),
                            })
                            .collect();
                        buckets.push(SnapshotBucket {
                            upper_bound: f64::INFINITY,
                            cumulative_count: count,
                        });
                        projected_samples.push(SnapshotSample::Histogram {
                            labels: slot.labels.to_vec(),
                            count,
                            sum: f64::from_bits(slot.sum_bits.load(Ordering::Relaxed)),
                            buckets,
                        });
                    }
                }
            }
            projected_samples.sort_by(|left, right| left.labels().cmp(right.labels()));
            projected.push(SnapshotFamily {
                name: family.name,
                help: family.help,
                metric_type: family.metric_type,
                samples: projected_samples,
            });
        }
        projected.sort_by(|left, right| left.name.cmp(right.name));
        MetricsSnapshot {
            families: projected,
        }
    }
}
