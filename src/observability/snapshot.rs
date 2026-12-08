//! Plain snapshot data and the one-way, absolute projection of existing
//! statistics into the registry.
//!
//! A [`MetricsSnapshot`] is inert data produced by [`Registry::snapshot`](super::registry::Registry::snapshot)
//! — there is no second snapshot path. [`project_statistics`] writes absolute
//! values into already-installed projected handles; it never allocates a
//! parallel counter and never reads another source of truth.
//!
//! Ownership rule (see `contract.rs`): the values projected here are NEVER
//! incremented by instrumentation. Only families statistics cannot provide
//! are incremental.

use std::sync::{Mutex, OnceLock};

use super::contract::ContractMetrics;
use super::handles::{Label, LabelKey};
use super::prometheus::MetricType;
use crate::core::reasoner::statistics::ReasoningStatistics;

/// One histogram bucket boundary and its cumulative count.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapshotBucket {
    /// Upper bound; `f64::INFINITY` denotes the `+Inf` bucket.
    pub upper_bound: f64,
    /// Observations `<= upper_bound`, including all smaller buckets.
    pub cumulative_count: u64,
}

/// One sample of a snapshot family.
#[derive(Debug, Clone, PartialEq)]
pub enum SnapshotSample {
    /// A counter or gauge sample.
    Value {
        /// Sorted label tuple (`&'static str` keys and values).
        labels: Vec<Label>,
        /// The current value.
        value: f64,
    },
    /// A histogram sample with pre-computed cumulative buckets.
    Histogram {
        /// Sorted label tuple.
        labels: Vec<Label>,
        /// Number of observations.
        count: u64,
        /// Sum of observed values.
        sum: f64,
        /// Cumulative buckets followed by the `+Inf` bucket.
        buckets: Vec<SnapshotBucket>,
    },
}

impl SnapshotSample {
    /// The label tuple, shared by both sample shapes.
    #[must_use]
    pub fn labels(&self) -> &[Label] {
        match self {
            Self::Value { labels, .. } | Self::Histogram { labels, .. } => labels,
        }
    }
}

/// A family in a plain snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct SnapshotFamily {
    /// Frozen family name (always from the contract table).
    pub name: &'static str,
    /// HELP text (always from the contract table).
    pub help: &'static str,
    /// Counter, gauge or histogram.
    pub metric_type: MetricType,
    /// Samples, sorted by label tuple.
    pub samples: Vec<SnapshotSample>,
}

impl SnapshotFamily {
    /// Construct a family with arbitrary samples.
    #[must_use]
    pub fn new(
        name: &'static str,
        help: &'static str,
        metric_type: MetricType,
        samples: Vec<SnapshotSample>,
    ) -> Self {
        Self {
            name,
            help,
            metric_type,
            samples,
        }
    }

    /// Single unlabelled counter/gauge sample.
    #[must_use]
    pub fn scalar(
        name: &'static str,
        help: &'static str,
        metric_type: MetricType,
        value: f64,
    ) -> Self {
        Self::new(
            name,
            help,
            metric_type,
            vec![SnapshotSample::Value {
                labels: Vec::new(),
                value,
            }],
        )
    }
}

/// Plain, deterministic snapshot of metric families.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MetricsSnapshot {
    /// Families sorted by name.
    pub families: Vec<SnapshotFamily>,
}

/// Process-local accumulator for CLI **batch** export only.
///
/// Batch commands construct a private `Reasoner` per subcommand and expose no
/// handle to it at the exporter call site, so every reasoner folds its
/// per-operation statistics here (a single gated line in `merge_statistics`).
/// It is redundant/unused in **server** mode, where scrapes read the service's
/// own read-only accessor instead. Behaviour is unchanged by this note.
static ACCUMULATED: OnceLock<Mutex<ReasoningStatistics>> = OnceLock::new();

fn accumulated() -> &'static Mutex<ReasoningStatistics> {
    ACCUMULATED.get_or_init(|| Mutex::new(ReasoningStatistics::new()))
}

/// Fold one reasoner's per-operation statistics into the process accumulator.
/// Called from `Reasoner::merge_statistics` under the `metrics` feature only.
pub(crate) fn record_statistics(statistics: &ReasoningStatistics) {
    let mut guard = accumulated()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.merge(statistics);
}

/// Snapshot of all batch-mode reasoning statistics accumulated so far.
#[must_use]
pub fn accumulated_statistics() -> ReasoningStatistics {
    accumulated()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// Read-only statistics snapshot consumed by [`project_statistics`].
///
/// Returned by `ReasoningService::statistics()` (one additive accessor). The
/// actor owns the core reasoner, so this is the only way a scrape can obtain
/// live cumulative counters without changing any existing service signature.
#[derive(Debug, Clone)]
pub struct ObservedStatistics {
    /// Accumulated counters from `Reasoner::get_statistics()`.
    pub reasoning: ReasoningStatistics,
}

impl Default for ObservedStatistics {
    fn default() -> Self {
        Self {
            reasoning: ReasoningStatistics::new(),
        }
    }
}

/// Overwrite projected families from the existing statistics.
///
/// All sources are read-only here; the registry's projected handles receive
/// absolute values. Cumulative counters come from `ReasoningStatistics`, which
/// accumulates across runs — never from per-run/reset tableau fields.
/// Per-run `total_nodes` / `backtracks` / `signature_recomputations` /
/// `expansion_iterations` / `blocking_passes` must not be projected as `_total`;
/// their cumulative `ReasoningStatistics` counterparts are projected instead.
pub fn project_statistics(reasoning: &ReasoningStatistics, metrics: &mut ContractMetrics) {
    metrics
        .consistency_checks
        .set_absolute(reasoning.consistency_checks);
    metrics
        .satisfiability_checks
        .set_absolute(reasoning.satisfiability_checks);
    metrics
        .subsumption_checks
        .set_absolute(reasoning.subsumption_checks);
    metrics
        .classification_runs
        .set_absolute(reasoning.classification_runs);
    metrics
        .instance_queries
        .set_absolute(reasoning.instance_queries);
    metrics
        .consistency_cache_hits
        .set_absolute(reasoning.consistency_cache_hits);
    metrics
        .hyper_declines
        .set_absolute(reasoning.hyper_declines);
    metrics
        .type_candidate_truncations
        .set_absolute(reasoning.type_candidate_truncations);
    // Cumulative, NOT the per-run TableauStatistics::total_nodes/backtracks.
    metrics
        .tableau_nodes_created
        .set_absolute(reasoning.tableau_nodes_created);
    metrics
        .backtracking_operations
        .set_absolute(reasoning.backtracking_operations);
    // F48-T3: the same rule for the three newly cumulative tableau counters.
    metrics
        .signature_recomputations
        .set_absolute(reasoning.signature_recomputations);
    metrics
        .tableau_expansion_iterations
        .set_absolute(reasoning.expansion_iterations);
    metrics
        .tableau_blocking_passes
        .set_absolute(reasoning.blocking_passes);
    // High-water mark gauge, not a counter.
    let _ = metrics
        .tableau_max_depth
        .set(&[], reasoning.max_tableau_depth as f64);

    // `last_engine` is a `&'static str` set by the reasoner itself; runtime
    // ontology data can never reach a label value. An exclusive write is
    // mandatory here: an earlier engine's labelled series would otherwise stay
    // at 1 forever and a scraper would see two "current" engines.
    if reasoning.last_engine.is_empty() {
        let _ = metrics.engine_info.set_exclusive(&[], 0.0);
    } else {
        let _ = metrics
            .engine_info
            .set_exclusive(&[Label::new(LabelKey::Engine, reasoning.last_engine)], 1.0);
    }
}

/// Ontology-derived gauge values, set by T3 from the loaded ontology.
///
/// T1 defines the API only: it never reads an ontology. Values are counts
/// (`u64`) converted to finite `f64` at the point they are written.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OntologyGauges {
    axioms: u64,
    classes: u64,
    individuals: u64,
    object_properties: u64,
    data_properties: u64,
    annotation_properties: u64,
}

impl OntologyGauges {
    /// All-zero gauge values.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            axioms: 0,
            classes: 0,
            individuals: 0,
            object_properties: 0,
            data_properties: 0,
            annotation_properties: 0,
        }
    }

    /// Builder-style axiom count setter.
    #[must_use]
    pub const fn with_axioms(mut self, value: u64) -> Self {
        self.axioms = value;
        self
    }

    /// Builder-style class count setter.
    #[must_use]
    pub const fn with_classes(mut self, value: u64) -> Self {
        self.classes = value;
        self
    }

    /// Builder-style individual count setter.
    #[must_use]
    pub const fn with_individuals(mut self, value: u64) -> Self {
        self.individuals = value;
        self
    }

    /// Builder-style object-property count setter.
    #[must_use]
    pub const fn with_object_properties(mut self, value: u64) -> Self {
        self.object_properties = value;
        self
    }

    /// Builder-style data-property count setter.
    #[must_use]
    pub const fn with_data_properties(mut self, value: u64) -> Self {
        self.data_properties = value;
        self
    }

    /// Builder-style annotation-property count setter.
    #[must_use]
    pub const fn with_annotation_properties(mut self, value: u64) -> Self {
        self.annotation_properties = value;
        self
    }

    /// Set the axiom count in place.
    pub fn set_axioms(&mut self, value: u64) -> &mut Self {
        self.axioms = value;
        self
    }

    /// Set the class count in place.
    pub fn set_classes(&mut self, value: u64) -> &mut Self {
        self.classes = value;
        self
    }

    /// Set the individual count in place.
    pub fn set_individuals(&mut self, value: u64) -> &mut Self {
        self.individuals = value;
        self
    }

    /// Set the object-property count in place.
    pub fn set_object_properties(&mut self, value: u64) -> &mut Self {
        self.object_properties = value;
        self
    }

    /// Set the data-property count in place.
    pub fn set_data_properties(&mut self, value: u64) -> &mut Self {
        self.data_properties = value;
        self
    }

    /// Set the annotation-property count in place.
    pub fn set_annotation_properties(&mut self, value: u64) -> &mut Self {
        self.annotation_properties = value;
        self
    }

    /// The axiom count.
    #[must_use]
    pub const fn axioms(&self) -> u64 {
        self.axioms
    }

    /// The class count.
    #[must_use]
    pub const fn classes(&self) -> u64 {
        self.classes
    }

    /// The individual count.
    #[must_use]
    pub const fn individuals(&self) -> u64 {
        self.individuals
    }

    /// The object-property count.
    #[must_use]
    pub const fn object_properties(&self) -> u64 {
        self.object_properties
    }

    /// The data-property count.
    #[must_use]
    pub const fn data_properties(&self) -> u64 {
        self.data_properties
    }

    /// The annotation-property count.
    #[must_use]
    pub const fn annotation_properties(&self) -> u64 {
        self.annotation_properties
    }

    /// Write these values to the ontology gauge handles from
    /// [`ContractMetrics`]. This is the only bridge T3 needs.
    pub fn apply_to(&self, metrics: &ContractMetrics) {
        metrics.ontology_axioms.set(&[], self.axioms as f64);
        metrics.ontology_classes.set(&[], self.classes as f64);
        metrics
            .ontology_individuals
            .set(&[], self.individuals as f64);
        metrics
            .ontology_object_properties
            .set(&[], self.object_properties as f64);
        metrics
            .ontology_data_properties
            .set(&[], self.data_properties as f64);
        metrics
            .ontology_annotation_properties
            .set(&[], self.annotation_properties as f64);
    }
}
