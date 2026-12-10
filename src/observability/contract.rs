//! The single source of truth for family names, HELP text, types and buckets.
//!
//! # Ownership rule (read before adding a writer)
//!
//! * **PROJECTED AT SCRAPE TIME, ABSOLUTE VALUES, NEVER INCREMENTED BY
//!   INSTRUMENTATION**: every counter/gauge already maintained by
//!   `ReasoningStatistics` — consistency, satisfiability and subsumption
//!   checks, classification runs, instance queries, cache hits, hyper declines,
//!   type-candidate truncations, tableau nodes, backtracks, max depth, the
//!   cumulative signature/expansion/blocking counters, and `engine_info` from
//!   `last_engine`. Per-run `TableauStatistics` values are deliberately not
//!   projected; only their cumulative counterparts in `ReasoningStatistics`
//!   are. These are exposed as [`ProjectedCounter`] / [`ProjectedGauge`], which
//!   have no increment API; [`project_statistics`](super::snapshot::project_statistics)
//!   overwrites their absolute values from the statistics at scrape time.
//! * **INSTRUMENTED INCREMENTALLY**: only what statistics cannot provide —
//!   `operation_duration_seconds`, `errors_total`,
//!   `last_success_timestamp_seconds`, the ontology gauges, `build_info`, and
//!   later `monitor_violations_total` (F49).
//!
//! A family must **never** be both projected and incremented: the two are
//! distinct handle types so the mistake cannot compile. No other module may
//! declare a contract family name as a string literal.
//!
//! Histogram buckets are a public contract: changing them is a documented
//! breaking change.

use std::sync::Arc;

use super::handles::{BoundCounter, Counter, Gauge, Histogram, Label, MetricError};
use super::prometheus::MetricType;
use super::registry::Family;

/// Fixed histogram bucket set, in **seconds**, for operation durations.
pub const DURATION_BUCKETS_SECONDS: &[f64] = &[
    0.001, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0,
];

/// One frozen contract family. The table below is the only place a family
/// name or HELP text is written in this crate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FamilySpec {
    /// Frozen `oxidowl_`-prefixed name.
    pub name: &'static str,
    /// HELP text emitted verbatim (with Prometheus escaping).
    pub help: &'static str,
    /// Counter, gauge or histogram.
    pub kind: MetricType,
    /// Histogram buckets; empty for counters and gauges.
    pub buckets: &'static [f64],
}

/// Stable identifiers used to build typed handles from the table. The
/// discriminant order MUST match `FAMILY_TABLE` (asserted by a unit test).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FamilyId {
    BuildInfo,
    MonitorEventsDropped,
    MonitorViolations,
    OntologyAnnotationProperties,
    OntologyAxioms,
    OntologyClasses,
    OntologyDataProperties,
    OntologyIndividuals,
    OntologyObjectProperties,
    ProcessCpuSeconds,
    ProcessResidentMemoryBytes,
    ProcessStartTimeSeconds,
    ReasonerBacktrackingOperations,
    ReasonerClassificationRuns,
    ReasonerConsistencyCacheHits,
    ReasonerConsistencyChecks,
    ReasonerEngineInfo,
    ReasonerErrors,
    ReasonerHyperDeclines,
    ReasonerInstanceQueries,
    ReasonerLastSuccessTimestamp,
    ReasonerOperationDuration,
    ReasonerSatisfiabilityChecks,
    ReasonerSignatureRecomputations,
    ReasonerSubsumptionChecks,
    ReasonerTableauBlockingPasses,
    ReasonerTableauExpansionIterations,
    ReasonerTableauMaxDepth,
    ReasonerTableauNodesCreated,
    ReasonerTypeCandidateTruncations,
}

impl FamilyId {
    pub(crate) const ALL: &'static [Self] = &[
        Self::BuildInfo,
        Self::MonitorEventsDropped,
        Self::MonitorViolations,
        Self::OntologyAnnotationProperties,
        Self::OntologyAxioms,
        Self::OntologyClasses,
        Self::OntologyDataProperties,
        Self::OntologyIndividuals,
        Self::OntologyObjectProperties,
        Self::ProcessCpuSeconds,
        Self::ProcessResidentMemoryBytes,
        Self::ProcessStartTimeSeconds,
        Self::ReasonerBacktrackingOperations,
        Self::ReasonerClassificationRuns,
        Self::ReasonerConsistencyCacheHits,
        Self::ReasonerConsistencyChecks,
        Self::ReasonerEngineInfo,
        Self::ReasonerErrors,
        Self::ReasonerHyperDeclines,
        Self::ReasonerInstanceQueries,
        Self::ReasonerLastSuccessTimestamp,
        Self::ReasonerOperationDuration,
        Self::ReasonerSatisfiabilityChecks,
        Self::ReasonerSignatureRecomputations,
        Self::ReasonerSubsumptionChecks,
        Self::ReasonerTableauBlockingPasses,
        Self::ReasonerTableauExpansionIterations,
        Self::ReasonerTableauMaxDepth,
        Self::ReasonerTableauNodesCreated,
        Self::ReasonerTypeCandidateTruncations,
    ];

    const fn index(self) -> usize {
        self as usize
    }

    fn spec(self) -> &'static FamilySpec {
        &FAMILY_TABLE[self.index()]
    }
}

/// The one family table. Sorted by name so exposition order is deterministic.
pub(crate) static FAMILY_TABLE: &[FamilySpec] = &[
    // INSTRUMENTED
    FamilySpec {
        name: "oxidowl_build_info",
        help: "Build information (value 1).",
        kind: MetricType::Gauge,
        buckets: &[],
    },
    // INSTRUMENTED (runtime monitor: bounded-channel drops, no labels)
    FamilySpec {
        name: "oxidowl_monitor_events_dropped_total",
        help: "Number of runtime monitor events dropped because the bounded queue was full.",
        kind: MetricType::Counter,
        buckets: &[],
    },
    // INSTRUMENTED (runtime monitor: violations by frozen static rule label)
    FamilySpec {
        name: "oxidowl_monitor_violations_total",
        help: "Number of monitoring rule violations reported by the runtime monitor.",
        kind: MetricType::Counter,
        buckets: &[],
    },
    // INSTRUMENTED (values supplied by T3)
    FamilySpec {
        name: "oxidowl_ontology_annotation_properties",
        help: "Number of annotation properties in the loaded ontology.",
        kind: MetricType::Gauge,
        buckets: &[],
    },
    // INSTRUMENTED (values supplied by T3)
    FamilySpec {
        name: "oxidowl_ontology_axioms",
        help: "Number of axioms in the loaded ontology.",
        kind: MetricType::Gauge,
        buckets: &[],
    },
    // INSTRUMENTED (values supplied by T3)
    FamilySpec {
        name: "oxidowl_ontology_classes",
        help: "Number of classes in the loaded ontology.",
        kind: MetricType::Gauge,
        buckets: &[],
    },
    // INSTRUMENTED (values supplied by T3)
    FamilySpec {
        name: "oxidowl_ontology_data_properties",
        help: "Number of data properties in the loaded ontology.",
        kind: MetricType::Gauge,
        buckets: &[],
    },
    // INSTRUMENTED (values supplied by T3)
    FamilySpec {
        name: "oxidowl_ontology_individuals",
        help: "Number of individuals in the loaded ontology.",
        kind: MetricType::Gauge,
        buckets: &[],
    },
    // INSTRUMENTED (values supplied by T3)
    FamilySpec {
        name: "oxidowl_ontology_object_properties",
        help: "Number of object properties in the loaded ontology.",
        kind: MetricType::Gauge,
        buckets: &[],
    },
    // INSTRUMENTED (sampled at scrape/export time)
    FamilySpec {
        name: "oxidowl_process_cpu_seconds_total",
        help: "User plus system CPU seconds used by this process.",
        kind: MetricType::Counter,
        buckets: &[],
    },
    // INSTRUMENTED (sampled at scrape/export time)
    FamilySpec {
        name: "oxidowl_process_resident_memory_bytes",
        help: "Resident set size of this process in bytes.",
        kind: MetricType::Gauge,
        buckets: &[],
    },
    // INSTRUMENTED (sampled at scrape/export time; first metrics init)
    FamilySpec {
        name: "oxidowl_process_start_time_seconds",
        help: "Approximate process start time as unix seconds.",
        kind: MetricType::Gauge,
        buckets: &[],
    },
    // PROJECTED from ReasoningStatistics::backtracking_operations
    FamilySpec {
        name: "oxidowl_reasoner_backtracking_operations_total",
        help: "Number of backtracking operations.",
        kind: MetricType::Counter,
        buckets: &[],
    },
    // PROJECTED from ReasoningStatistics::classification_runs
    FamilySpec {
        name: "oxidowl_reasoner_classification_runs_total",
        help: "Number of classification runs actually executed.",
        kind: MetricType::Counter,
        buckets: &[],
    },
    // PROJECTED from ReasoningStatistics::consistency_cache_hits
    FamilySpec {
        name: "oxidowl_reasoner_consistency_cache_hits_total",
        help: "Number of consistency answers served from the memoisation cache.",
        kind: MetricType::Counter,
        buckets: &[],
    },
    // PROJECTED from ReasoningStatistics::consistency_checks
    FamilySpec {
        name: "oxidowl_reasoner_consistency_checks_total",
        help: "Number of consistency checks performed.",
        kind: MetricType::Counter,
        buckets: &[],
    },
    // PROJECTED from ReasoningStatistics::last_engine
    FamilySpec {
        name: "oxidowl_reasoner_engine_info",
        help: "Engine that served the most recent reasoning run (value 1).",
        kind: MetricType::Gauge,
        buckets: &[],
    },
    // INSTRUMENTED
    FamilySpec {
        name: "oxidowl_reasoner_errors_total",
        help: "Number of reasoner errors, grouped by error kind.",
        kind: MetricType::Counter,
        buckets: &[],
    },
    // PROJECTED from ReasoningStatistics::hyper_declines
    FamilySpec {
        name: "oxidowl_reasoner_hyper_declines_total",
        help: "Number of reasoning checks declined by the alternative reasoning engine.",
        kind: MetricType::Counter,
        buckets: &[],
    },
    // PROJECTED from ReasoningStatistics::instance_queries
    FamilySpec {
        name: "oxidowl_reasoner_instance_queries_total",
        help: "Number of instance queries served.",
        kind: MetricType::Counter,
        buckets: &[],
    },
    // INSTRUMENTED
    FamilySpec {
        name: "oxidowl_reasoner_last_success_timestamp_seconds",
        help: "Unix timestamp of the last successful reasoning run, in seconds.",
        kind: MetricType::Gauge,
        buckets: &[],
    },
    // INSTRUMENTED
    FamilySpec {
        name: "oxidowl_reasoner_operation_duration_seconds",
        help: "Duration of reasoner operations in seconds.",
        kind: MetricType::Histogram,
        buckets: DURATION_BUCKETS_SECONDS,
    },
    // PROJECTED from ReasoningStatistics::satisfiability_checks
    FamilySpec {
        name: "oxidowl_reasoner_satisfiability_checks_total",
        help: "Number of satisfiability checks performed.",
        kind: MetricType::Counter,
        buckets: &[],
    },
    // PROJECTED from ReasoningStatistics::signature_recomputations (cumulative;
    // TableauStatistics::signature_recomputations is per-run and must NOT be used)
    FamilySpec {
        name: "oxidowl_reasoner_signature_recomputations_total",
        help: "Number of node signature rebuilds across all completed tableau runs, including consistency and subclass checks and their retries.",
        kind: MetricType::Counter,
        buckets: &[],
    },
    // PROJECTED from ReasoningStatistics::subsumption_checks
    FamilySpec {
        name: "oxidowl_reasoner_subsumption_checks_total",
        help: "Number of subsumption checks performed.",
        kind: MetricType::Counter,
        buckets: &[],
    },
    // PROJECTED from ReasoningStatistics::blocking_passes (cumulative; never
    // from the per-run TableauStatistics::blocking_passes)
    FamilySpec {
        name: "oxidowl_reasoner_tableau_blocking_passes_total",
        help: "Number of tableau blocking passes across all completed runs, including consistency and subclass checks and their retries.",
        kind: MetricType::Counter,
        buckets: &[],
    },
    // PROJECTED from ReasoningStatistics::expansion_iterations (cumulative;
    // never from the per-run TableauStatistics::expansion_iterations)
    FamilySpec {
        name: "oxidowl_reasoner_tableau_expansion_iterations_total",
        help: "Number of tableau expansion steps across all completed runs, including consistency and subclass checks and their retries.",
        kind: MetricType::Counter,
        buckets: &[],
    },
    // PROJECTED from ReasoningStatistics::max_tableau_depth (high-water mark)
    FamilySpec {
        name: "oxidowl_reasoner_tableau_max_depth",
        help: "Maximum tableau depth reached.",
        kind: MetricType::Gauge,
        buckets: &[],
    },
    // PROJECTED from ReasoningStatistics::tableau_nodes_created (cumulative;
    // TableauStatistics::total_nodes is per-run and must NOT be used)
    FamilySpec {
        name: "oxidowl_reasoner_tableau_nodes_created_total",
        help: "Number of tableau nodes created.",
        kind: MetricType::Counter,
        buckets: &[],
    },
    // PROJECTED from ReasoningStatistics::type_candidate_truncations
    FamilySpec {
        name: "oxidowl_reasoner_type_candidate_truncations_total",
        help: "Number of type queries truncated by the configured candidate limit.",
        kind: MetricType::Counter,
        buckets: &[],
    },
];

/// Read-only copy of the frozen table for tests and tooling.
#[must_use]
pub fn contract_specs() -> Vec<FamilySpec> {
    FAMILY_TABLE.to_vec()
}

fn at(families: &[Arc<Family>], id: FamilyId) -> Result<Arc<Family>, MetricError> {
    families
        .get(id.index())
        .cloned()
        .ok_or(MetricError::MissingFamily {
            name: id.spec().name,
        })
}

/// A projected counter: the only write is an absolute value from existing
/// statistics. It deliberately has NO increment API (ownership rule above).
#[derive(Debug, Clone)]
pub struct ProjectedCounter {
    bound: BoundCounter,
}

impl ProjectedCounter {
    /// Overwrite with the cumulative value already held by statistics.
    pub fn set_absolute(&self, value: u64) {
        self.bound.store_absolute(value);
    }
}

/// A projected gauge: written with an absolute value at scrape time, never
/// incremented. `engine_info` uses a fixed `engine` label from statistics.
#[derive(Debug, Clone)]
pub struct ProjectedGauge {
    inner: Gauge,
}

impl ProjectedGauge {
    /// Write an absolute gauge value (optionally labelled, e.g. `engine`).
    pub fn set(&self, labels: &[Label], value: f64) -> Result<(), MetricError> {
        self.inner.try_set(labels, value)
    }

    /// Write an **exclusive** absolute value: every previously installed
    /// series of this family is zeroed before the current one is written.
    ///
    /// `engine_info` uses this so switching the last engine cannot leave a
    /// zombie series at 1 for the old engine. `set_exclusive(&[], 0.0)` clears
    /// the whole family (no unlabelled zero series is created); that is the
    /// "no engine yet" state used by [`project_statistics`](super::snapshot::project_statistics).
    pub fn set_exclusive(&self, labels: &[Label], value: f64) -> Result<(), MetricError> {
        self.inner.try_set_exclusive(labels, value)
    }
}

/// Typed handles for every entry in the family table.
#[derive(Debug, Clone)]
pub struct ContractMetrics {
    // PROJECTED — absolute writes only
    pub backtracking_operations: ProjectedCounter,
    pub classification_runs: ProjectedCounter,
    pub consistency_cache_hits: ProjectedCounter,
    pub consistency_checks: ProjectedCounter,
    pub engine_info: ProjectedGauge,
    pub hyper_declines: ProjectedCounter,
    pub instance_queries: ProjectedCounter,
    pub satisfiability_checks: ProjectedCounter,
    pub signature_recomputations: ProjectedCounter,
    pub subsumption_checks: ProjectedCounter,
    pub tableau_blocking_passes: ProjectedCounter,
    pub tableau_expansion_iterations: ProjectedCounter,
    pub tableau_max_depth: ProjectedGauge,
    pub tableau_nodes_created: ProjectedCounter,
    pub type_candidate_truncations: ProjectedCounter,

    // INSTRUMENTED — incremental writes
    pub build_info: Gauge,
    /// Runtime monitor: events dropped on a full bounded channel (no labels).
    pub monitor_events_dropped: Counter,
    /// Runtime monitor: violations by frozen static rule label.
    pub monitor_violations: Counter,
    pub ontology_annotation_properties: Gauge,
    pub ontology_axioms: Gauge,
    pub ontology_classes: Gauge,
    pub ontology_data_properties: Gauge,
    pub ontology_individuals: Gauge,
    pub ontology_object_properties: Gauge,
    pub process_cpu_seconds: Counter,
    pub process_resident_memory_bytes: Gauge,
    pub process_start_time_seconds: Gauge,
    pub errors: Counter,
    pub last_success_timestamp_seconds: Gauge,
    pub operation_duration_seconds: Histogram,
}

impl ContractMetrics {
    pub(crate) fn from_families(families: &[Arc<Family>]) -> Result<Self, MetricError> {
        Ok(Self {
            backtracking_operations: ProjectedCounter {
                bound: Counter::from_family(at(
                    families,
                    FamilyId::ReasonerBacktrackingOperations,
                )?)?
                .bind(&[])?,
            },
            classification_runs: ProjectedCounter {
                bound: Counter::from_family(at(families, FamilyId::ReasonerClassificationRuns)?)?
                    .bind(&[])?,
            },
            consistency_cache_hits: ProjectedCounter {
                bound: Counter::from_family(at(families, FamilyId::ReasonerConsistencyCacheHits)?)?
                    .bind(&[])?,
            },
            consistency_checks: ProjectedCounter {
                bound: Counter::from_family(at(families, FamilyId::ReasonerConsistencyChecks)?)?
                    .bind(&[])?,
            },
            engine_info: ProjectedGauge {
                inner: Gauge::from_family(at(families, FamilyId::ReasonerEngineInfo)?)?,
            },
            hyper_declines: ProjectedCounter {
                bound: Counter::from_family(at(families, FamilyId::ReasonerHyperDeclines)?)?
                    .bind(&[])?,
            },
            instance_queries: ProjectedCounter {
                bound: Counter::from_family(at(families, FamilyId::ReasonerInstanceQueries)?)?
                    .bind(&[])?,
            },
            satisfiability_checks: ProjectedCounter {
                bound: Counter::from_family(at(families, FamilyId::ReasonerSatisfiabilityChecks)?)?
                    .bind(&[])?,
            },
            signature_recomputations: ProjectedCounter {
                bound: Counter::from_family(at(
                    families,
                    FamilyId::ReasonerSignatureRecomputations,
                )?)?
                .bind(&[])?,
            },
            subsumption_checks: ProjectedCounter {
                bound: Counter::from_family(at(families, FamilyId::ReasonerSubsumptionChecks)?)?
                    .bind(&[])?,
            },
            tableau_blocking_passes: ProjectedCounter {
                bound: Counter::from_family(at(
                    families,
                    FamilyId::ReasonerTableauBlockingPasses,
                )?)?
                .bind(&[])?,
            },
            tableau_expansion_iterations: ProjectedCounter {
                bound: Counter::from_family(at(
                    families,
                    FamilyId::ReasonerTableauExpansionIterations,
                )?)?
                .bind(&[])?,
            },
            tableau_max_depth: ProjectedGauge {
                inner: Gauge::from_family(at(families, FamilyId::ReasonerTableauMaxDepth)?)?,
            },
            tableau_nodes_created: ProjectedCounter {
                bound: Counter::from_family(at(families, FamilyId::ReasonerTableauNodesCreated)?)?
                    .bind(&[])?,
            },
            type_candidate_truncations: ProjectedCounter {
                bound: Counter::from_family(at(
                    families,
                    FamilyId::ReasonerTypeCandidateTruncations,
                )?)?
                .bind(&[])?,
            },

            build_info: Gauge::from_family(at(families, FamilyId::BuildInfo)?)?,
            monitor_events_dropped: Counter::from_family(at(
                families,
                FamilyId::MonitorEventsDropped,
            )?)?,
            monitor_violations: Counter::from_family(at(families, FamilyId::MonitorViolations)?)?,
            ontology_annotation_properties: Gauge::from_family(at(
                families,
                FamilyId::OntologyAnnotationProperties,
            )?)?,
            ontology_axioms: Gauge::from_family(at(families, FamilyId::OntologyAxioms)?)?,
            ontology_classes: Gauge::from_family(at(families, FamilyId::OntologyClasses)?)?,
            ontology_data_properties: Gauge::from_family(at(
                families,
                FamilyId::OntologyDataProperties,
            )?)?,
            ontology_individuals: Gauge::from_family(at(families, FamilyId::OntologyIndividuals)?)?,
            ontology_object_properties: Gauge::from_family(at(
                families,
                FamilyId::OntologyObjectProperties,
            )?)?,
            process_cpu_seconds: Counter::from_family(at(families, FamilyId::ProcessCpuSeconds)?)?,
            process_resident_memory_bytes: Gauge::from_family(at(
                families,
                FamilyId::ProcessResidentMemoryBytes,
            )?)?,
            process_start_time_seconds: Gauge::from_family(at(
                families,
                FamilyId::ProcessStartTimeSeconds,
            )?)?,
            errors: Counter::from_family(at(families, FamilyId::ReasonerErrors)?)?,
            last_success_timestamp_seconds: Gauge::from_family(at(
                families,
                FamilyId::ReasonerLastSuccessTimestamp,
            )?)?,
            operation_duration_seconds: Histogram::from_family(at(
                families,
                FamilyId::ReasonerOperationDuration,
            )?)?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Independent, hardcoded snapshot of the frozen contract — deliberately
    /// NOT derived from `FAMILY_TABLE` or `FamilyId`, so a silent reordering or
    /// rename in either is caught by the two tests below.
    const FROZEN_FAMILY_NAMES: [&str; 30] = [
        "oxidowl_build_info",
        "oxidowl_monitor_events_dropped_total",
        "oxidowl_monitor_violations_total",
        "oxidowl_ontology_annotation_properties",
        "oxidowl_ontology_axioms",
        "oxidowl_ontology_classes",
        "oxidowl_ontology_data_properties",
        "oxidowl_ontology_individuals",
        "oxidowl_ontology_object_properties",
        "oxidowl_process_cpu_seconds_total",
        "oxidowl_process_resident_memory_bytes",
        "oxidowl_process_start_time_seconds",
        "oxidowl_reasoner_backtracking_operations_total",
        "oxidowl_reasoner_classification_runs_total",
        "oxidowl_reasoner_consistency_cache_hits_total",
        "oxidowl_reasoner_consistency_checks_total",
        "oxidowl_reasoner_engine_info",
        "oxidowl_reasoner_errors_total",
        "oxidowl_reasoner_hyper_declines_total",
        "oxidowl_reasoner_instance_queries_total",
        "oxidowl_reasoner_last_success_timestamp_seconds",
        "oxidowl_reasoner_operation_duration_seconds",
        "oxidowl_reasoner_satisfiability_checks_total",
        "oxidowl_reasoner_signature_recomputations_total",
        "oxidowl_reasoner_subsumption_checks_total",
        "oxidowl_reasoner_tableau_blocking_passes_total",
        "oxidowl_reasoner_tableau_expansion_iterations_total",
        "oxidowl_reasoner_tableau_max_depth",
        "oxidowl_reasoner_tableau_nodes_created_total",
        "oxidowl_reasoner_type_candidate_truncations_total",
    ];

    #[test]
    fn family_ids_match_the_independent_frozen_name_list_in_order() {
        assert_eq!(FamilyId::ALL.len(), FROZEN_FAMILY_NAMES.len());
        let actual: Vec<&str> = FamilyId::ALL.iter().map(|id| id.spec().name).collect();
        assert_eq!(actual, FROZEN_FAMILY_NAMES);
        assert_eq!(FAMILY_TABLE.len(), FROZEN_FAMILY_NAMES.len());
        for (index, id) in FamilyId::ALL.iter().enumerate() {
            assert_eq!(id.index(), index, "discriminant order must match ALL order");
            assert_eq!(id.spec().name, FAMILY_TABLE[index].name);
            assert!(id.spec().name.starts_with("oxidowl_"));
        }
    }

    #[test]
    fn contract_specs_names_match_the_independent_frozen_name_list() {
        let exported: Vec<&str> = contract_specs().iter().map(|spec| spec.name).collect();
        assert_eq!(exported, FROZEN_FAMILY_NAMES);

        let mut names: Vec<&str> = FAMILY_TABLE.iter().map(|spec| spec.name).collect();
        let count = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), count);
    }
}
