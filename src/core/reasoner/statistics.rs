//! Statistics and performance metrics for reasoning operations
//!
//! This module contains structures and utilities for tracking and reporting
//! reasoning performance statistics.

use std::time::Duration;

use crate::core::tableau::state::TableauStatistics;

/// Per-completed-run tableau work folded into [`ReasoningStatistics`].
///
/// `TableauStatistics` is per-run and never projected as a Prometheus counter.
/// These values are cumulative: every completed run contributes exactly once,
/// at the same `update_tableau_stats` call that folds nodes/backtracks.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TableauCounters {
    /// `NodeSignature` rebuilds performed by the completed run's checker.
    pub signature_recomputations: u64,
    /// Main-loop expansion iterations of the completed run.
    pub expansion_iterations: u64,
    /// Blocking recomputation passes that actually ran.
    pub blocking_passes: u64,
}

impl From<&TableauStatistics> for TableauCounters {
    fn from(statistics: &TableauStatistics) -> Self {
        Self {
            signature_recomputations: statistics.signature_recomputations,
            expansion_iterations: statistics.expansion_iterations as u64,
            blocking_passes: statistics.blocking_passes as u64,
        }
    }
}

/// Statistics about reasoning operations
#[derive(Debug, Default, Clone)]
pub struct ReasoningStatistics {
    /// Number of consistency checks performed
    pub consistency_checks: u64,

    /// Number of satisfiability checks performed
    pub satisfiability_checks: u64,

    /// Number of subsumption checks performed
    pub subsumption_checks: u64,

    /// Total reasoning time
    pub total_reasoning_time: Duration,

    /// Cache hit ratio
    pub cache_hit_ratio: f64,

    /// Number of tableau nodes created
    pub tableau_nodes_created: u64,

    /// Number of backtracking operations
    pub backtracking_operations: u64,

    /// Cumulative `NodeSignature` rebuilds across all completed tableau runs
    /// (F48-T3). Projected as an absolute counter at scrape time; never
    /// incremented by instrumentation.
    pub signature_recomputations: u64,

    /// Cumulative tableau expansion iterations across all completed runs
    /// (F48-T3). Projected as an absolute counter at scrape time.
    pub expansion_iterations: u64,

    /// Cumulative blocking recomputation passes across all completed runs
    /// (F48-T3). Projected as an absolute counter at scrape time.
    pub blocking_passes: u64,

    /// Maximum tableau depth reached
    pub max_tableau_depth: usize,

    /// Number of classification runs actually executed (a `classify()` call
    /// served from the classification cache does not increment this).
    pub classification_runs: u64,

    /// Number of `get_instances` queries served.
    pub instance_queries: u64,

    /// Number of consistency answers served from the reasoner's memoised
    /// cache instead of re-running the tableau.
    pub consistency_cache_hits: u64,

    /// Number of probes declined by the subsumption oracle
    /// (`ProbeVerdict::Unknown`) and re-asked on the traditional engine under
    /// `DeclinePolicy::FallbackToTraditional`.
    /// Always zero in M3 phase 1 (the traditional oracle never declines).
    pub hyper_declines: u64,

    /// Number of `get_types` / `realize` calls whose *bounded type-candidate
    /// policy* truncated the candidate list (`performance.max_type_candidates`,
    /// `0` = unlimited).  Every increment is paired with a `warn!` log line,
    /// so an entailed type dropped by the bound is never lost silently —
    /// raise the bound (or set it to `0`) when completeness matters more than
    /// bounding a query on very large ontologies.
    pub type_candidate_truncations: u64,

    /// Number of `get_different_individuals` calls whose derived disjoint-type
    /// scan hit `performance.max_disjoint_individual_pair_checks` and therefore
    /// returned a **lower bound** for the derived differences (`0` by default
    /// = unlimited, so this stays zero in HermiT-parity mode). Every increment
    /// is paired with a `warn!` naming the knob; explicit `DifferentIndividuals`
    /// answers are never truncated.
    pub different_individual_truncations: u64,

    /// Number of explicit `get_unsatisfiable_classes` API calls that hit the
    /// optional `performance.max_unsat_api_checks` bound and therefore returned
    /// a **subset** of the bottom-equivalent classes. The default bound is `0`
    /// (unlimited), so this stays zero for HermiT-parity runs; every increment
    /// is paired with a `warn!` naming that key, so a truncated answer is never
    /// silent. The classification sweep's own `bottom_sweep_truncated` counter
    /// lives in `ClassificationCounters` and is unaffected.
    pub unsat_api_truncations: u64,

    /// Name of the engine that served the **most recent** reasoning run:
    /// `"traditional"`, `"hypertableau"` (only under `OXIDOWL_HYPER=1`),
    /// `"el-profile"`, `"rl-profile"` or `"ql-profile"` (the profile
    /// reasoners behind `TableauAlgorithm::ProfileOptimised`), or `""`
    /// before any run.
    ///
    /// A run served from a memoised cache does not update it (the value keeps
    /// naming the engine that actually produced the cached answer).
    pub last_engine: &'static str,
}

impl ReasoningStatistics {
    /// Create new empty statistics
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Reset all statistics to zero
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Update tableau statistics from a completed tableau run.
    ///
    /// This is the single accumulation site for both the existing cumulative
    /// counters (nodes, backtracks) and the F48-T3 per-run tableau work. Each
    /// caller folds one completed run exactly once, so a second run adds its
    /// own values instead of replacing the first one's.
    pub fn update_tableau_stats(
        &mut self,
        nodes: u64,
        backtracks: u64,
        max_depth: usize,
        work: TableauCounters,
    ) {
        self.tableau_nodes_created += nodes;
        self.backtracking_operations += backtracks;
        self.signature_recomputations += work.signature_recomputations;
        self.expansion_iterations += work.expansion_iterations;
        self.blocking_passes += work.blocking_passes;
        self.max_tableau_depth = self.max_tableau_depth.max(max_depth);
    }

    /// Add reasoning time to the total
    pub fn add_reasoning_time(&mut self, duration: Duration) {
        self.total_reasoning_time += duration;
    }

    /// Increment consistency check counter
    pub fn increment_consistency_checks(&mut self) {
        self.consistency_checks += 1;
    }

    /// Increment satisfiability check counter
    pub fn increment_satisfiability_checks(&mut self) {
        self.satisfiability_checks += 1;
    }

    /// Increment subsumption check counter
    pub fn increment_subsumption_checks(&mut self) {
        self.subsumption_checks += 1;
    }

    /// Increment the counter of oracle probes that declined and were re-asked
    /// on the traditional engine.
    pub fn increment_hyper_declines(&mut self) {
        self.hyper_declines += 1;
    }

    /// Update cache hit ratio
    pub fn update_cache_hit_ratio(&mut self, ratio: f64) {
        self.cache_hit_ratio = ratio;
    }

    /// Fold the counters of a per-operation local statistics value into `self`.
    ///
    /// Used by [`crate::core::reasoner::Reasoner`] to accumulate the statistics
    /// produced by individual operations (`classify`, `realize`,
    /// `get_instances`, consistency checks) into the shared totals returned by
    /// `Reasoner::get_statistics`.
    pub fn merge(&mut self, other: &ReasoningStatistics) {
        self.consistency_checks += other.consistency_checks;
        self.satisfiability_checks += other.satisfiability_checks;
        self.subsumption_checks += other.subsumption_checks;
        self.total_reasoning_time += other.total_reasoning_time;
        self.tableau_nodes_created += other.tableau_nodes_created;
        self.backtracking_operations += other.backtracking_operations;
        self.signature_recomputations += other.signature_recomputations;
        self.expansion_iterations += other.expansion_iterations;
        self.blocking_passes += other.blocking_passes;
        self.max_tableau_depth = self.max_tableau_depth.max(other.max_tableau_depth);
        self.classification_runs += other.classification_runs;
        self.instance_queries += other.instance_queries;
        self.consistency_cache_hits += other.consistency_cache_hits;
        self.hyper_declines += other.hyper_declines;
        self.type_candidate_truncations += other.type_candidate_truncations;
        self.different_individual_truncations += other.different_individual_truncations;
        self.unsat_api_truncations += other.unsat_api_truncations;
        // Ratios are not additive: take the most recent observation.
        if other.cache_hit_ratio != 0.0 {
            self.cache_hit_ratio = other.cache_hit_ratio;
        }
        // The engine label is not additive: take the most recent run's engine.
        if !other.last_engine.is_empty() {
            self.last_engine = other.last_engine;
        }
    }

    /// Get total number of reasoning operations
    #[must_use]
    pub fn total_operations(&self) -> u64 {
        self.consistency_checks + self.satisfiability_checks + self.subsumption_checks
    }

    /// Get average reasoning time per operation
    #[must_use]
    pub fn average_reasoning_time(&self) -> Duration {
        let total_ops = self.total_operations();
        if total_ops > 0 {
            self.total_reasoning_time / total_ops as u32
        } else {
            Duration::ZERO
        }
    }

    /// Generate a human-readable report
    #[must_use]
    pub fn report(&self) -> String {
        format!(
            "Reasoning Statistics:\n\
             - Consistency checks: {}\n\
             - Satisfiability checks: {}\n\
             - Subsumption checks: {}\n\
             - Total operations: {}\n\
             - Classification runs: {}\n\
             - Instance queries: {}\n\
             - Consistency cache hits: {}\n\
             - Total reasoning time: {:?}\n\
             - Average time per operation: {:?}\n\
             - Cache hit ratio: {:.2}%\n\
             - Tableau nodes created: {}\n\
             - Backtracking operations: {}\n\
             - Maximum tableau depth: {}",
            self.consistency_checks,
            self.satisfiability_checks,
            self.subsumption_checks,
            self.total_operations(),
            self.classification_runs,
            self.instance_queries,
            self.consistency_cache_hits,
            self.total_reasoning_time,
            self.average_reasoning_time(),
            self.cache_hit_ratio * 100.0,
            self.tableau_nodes_created,
            self.backtracking_operations,
            self.max_tableau_depth
        )
    }
}
