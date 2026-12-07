//! Clause checking during tableau expansion
//!
//! This module checks DL clauses against the current tableau state
//! to detect violations dynamically during reasoning.

use crate::Error;
use crate::core::tableau::absorption::ClauseAbsorber;
use crate::core::tableau::clause_index::ClauseIndex;
use crate::core::tableau::disjointness::DisjointnessMap;
use crate::core::tableau::equivalence::{ConceptId, EquivalenceClosure};
use crate::core::tableau::incremental_checker::{
    CachedCheckResult, ChangeTracker, CheckResultCache, NodeFingerprint,
};
use crate::core::tableau::node::{ConceptLabel, NodeId, TableauNode};
use crate::dl_clauses::{DLAtom, DLClause, DLClauseSet};
use std::collections::{HashMap, HashSet};

/// Configuration for clause checking optimizations
#[derive(Debug, Clone)]
pub struct ClauseCheckerConfig {
    /// Enable clause indexing for faster lookup
    pub enable_indexing: bool,

    /// Enable incremental checking with LRU cache
    pub enable_incremental: bool,

    /// Cache capacity for incremental checking (number of entries)
    pub cache_capacity: usize,

    /// Enable clause absorption (not yet implemented)
    pub enable_absorption: bool,
}

impl Default for ClauseCheckerConfig {
    fn default() -> Self {
        Self {
            enable_indexing: true,    // Enabled by default (2.28x speedup)
            enable_incremental: true, // NOW ENABLED: Provides 2-4x additional speedup
            cache_capacity: 10_000,   // 10K entries ≈ 880 KB
            enable_absorption: false,
        }
    }
}

/// Checks DL clauses during tableau expansion
pub struct ClauseChecker {
    /// DL clauses to check (either original or remaining after absorption)
    clauses: DLClauseSet,

    /// Clause absorber for optimization (optional)
    absorber: Option<ClauseAbsorber>,

    /// Equivalence closure for reasoning about equivalent concepts
    equivalence_closure: Option<EquivalenceClosure>,

    /// Disjointness map for reasoning about disjoint concepts
    disjointness_map: Option<DisjointnessMap>,

    /// Clause index for fast predicate-based lookup (optional optimization)
    clause_index: Option<ClauseIndex>,

    /// Check result cache for incremental checking (optional optimization)
    check_cache: Option<CheckResultCache>,

    /// Change tracker for cache invalidation (optional optimization)
    change_tracker: Option<ChangeTracker>,

    /// Positions (in `clauses.deterministic_clauses`) of the role-level
    /// *constraint* clauses — empty head plus at least one binary (role) atom.
    ///
    /// Phase C: precomputed at construction because
    /// [`TableauExecutor`](super::executor::TableauExecutor) asks for these on
    /// **every** expansion iteration; the previous implementation re-scanned
    /// every deterministic clause (and allocated a `Vec`) per iteration even
    /// when the answer was "none".
    role_constraint_ids: Vec<usize>,

    /// Positions of the **ground equality constraint** clauses: an empty head whose
    /// body consists solely of positive, argument-less `[a == b]` atoms — the
    /// `DifferentIndividuals` compilation (`axiom_compilers.rs`).
    ///
    /// **Phase G:** these depend on *node identity only*, never on the edge set, so
    /// classifying them as role constraints (which they were, via the
    /// `arguments.is_empty() && predicate.starts_with('[')` arm of
    /// [`Self::clause_has_binary_atom`]) forced the tableau-level role pass — the one
    /// that rebuilds the edge/label fact base **every expansion iteration** — to run
    /// once per `DifferentIndividuals` pair. They are evaluated by the dedicated
    /// [`Self::check_ground_equality_constraints`] instead.
    ground_equality_constraint_ids: Vec<usize>,

    /// Configuration for optimizations
    config: ClauseCheckerConfig,
}

/// Represents a clause violation detected during checking
#[derive(Debug, Clone)]
pub struct ClauseViolation {
    /// The clause that was violated
    pub clause: DLClause,

    /// Concepts involved in the violation
    pub violating_concepts: Vec<String>,

    /// Explanation of why the clause was violated
    pub explanation: String,

    /// Node ID where violation occurred
    pub node_id: usize,
}

impl ClauseChecker {
    /// Create a new clause checker
    #[must_use]
    pub fn new(clauses: DLClauseSet) -> Self {
        Self::with_config(clauses, ClauseCheckerConfig::default())
    }

    /// Create clause checker with custom configuration
    #[must_use]
    pub fn with_config(clauses: DLClauseSet, config: ClauseCheckerConfig) -> Self {
        // Apply clause absorption if enabled
        let (working_clauses, absorber) = if config.enable_absorption {
            let absorber = ClauseAbsorber::absorb(&clauses);
            log::info!(
                "Clause absorption: {}/{} clauses absorbed ({:.1}%)",
                absorber.stats().absorbed_count,
                absorber.stats().total_clauses,
                absorber.stats().absorption_rate * 100.0
            );

            // Create a new clause set with only the remaining clauses
            let remaining_set = DLClauseSet {
                deterministic_clauses: absorber.remaining_clauses().to_vec(),
                disjunctive_clauses: clauses.disjunctive_clauses.clone(),
                abox_facts: clauses.abox_facts.clone(),
                prefixes: clauses.prefixes.clone(),
                statistics: clauses.statistics.clone(),
            };

            (remaining_set, Some(absorber))
        } else {
            (clauses.clone(), None)
        };

        let clause_index = if config.enable_indexing {
            Some(ClauseIndex::from_clause_set(&working_clauses))
        } else {
            None
        };

        let check_cache = if config.enable_incremental {
            Some(CheckResultCache::new(config.cache_capacity))
        } else {
            None
        };

        let change_tracker = if config.enable_incremental {
            Some(ChangeTracker::new())
        } else {
            None
        };

        // Phase C: precompute the role-constraint clause positions once.
        let role_constraint_ids = Self::compute_role_constraint_ids(&working_clauses);
        // Phase G: ground equality constraints (`:- [a == b]`) get their own set.
        let ground_equality_constraint_ids =
            Self::compute_ground_equality_constraint_ids(&working_clauses);

        Self {
            clauses: working_clauses,
            absorber,
            equivalence_closure: None,
            disjointness_map: None,
            clause_index,
            check_cache,
            change_tracker,
            role_constraint_ids,
            ground_equality_constraint_ids,
            config,
        }
    }

    /// Create clause checker with equivalence and disjointness information
    #[must_use]
    pub fn with_reasoning_support(
        clauses: DLClauseSet,
        equivalence_closure: EquivalenceClosure,
        disjointness_map: DisjointnessMap,
    ) -> Self {
        let config = ClauseCheckerConfig::default();

        // Apply clause absorption if enabled
        let (working_clauses, absorber) = if config.enable_absorption {
            let absorber = ClauseAbsorber::absorb(&clauses);
            log::info!(
                "Clause absorption: {}/{} clauses absorbed ({:.1}%)",
                absorber.stats().absorbed_count,
                absorber.stats().total_clauses,
                absorber.stats().absorption_rate * 100.0
            );

            // Create a new clause set with only the remaining clauses
            let remaining_set = DLClauseSet {
                deterministic_clauses: absorber.remaining_clauses().to_vec(),
                disjunctive_clauses: clauses.disjunctive_clauses.clone(),
                abox_facts: clauses.abox_facts.clone(),
                prefixes: clauses.prefixes.clone(),
                statistics: clauses.statistics.clone(),
            };

            (remaining_set, Some(absorber))
        } else {
            (clauses.clone(), None)
        };

        let clause_index = if config.enable_indexing {
            Some(ClauseIndex::from_clause_set(&working_clauses))
        } else {
            None
        };

        let check_cache = if config.enable_incremental {
            Some(CheckResultCache::new(config.cache_capacity))
        } else {
            None
        };

        let change_tracker = if config.enable_incremental {
            Some(ChangeTracker::new())
        } else {
            None
        };

        // Phase C: precompute the role-constraint clause positions once.
        let role_constraint_ids = Self::compute_role_constraint_ids(&working_clauses);
        // Phase G: ground equality constraints (`:- [a == b]`) get their own set.
        let ground_equality_constraint_ids =
            Self::compute_ground_equality_constraint_ids(&working_clauses);

        Self {
            clauses: working_clauses,
            absorber,
            equivalence_closure: Some(equivalence_closure),
            disjointness_map: Some(disjointness_map),
            clause_index,
            check_cache,
            change_tracker,
            role_constraint_ids,
            ground_equality_constraint_ids,
            config,
        }
    }

    /// Create clause checker with full configuration options
    #[must_use]
    pub fn with_full_config(
        clauses: DLClauseSet,
        equivalence_closure: Option<EquivalenceClosure>,
        disjointness_map: Option<DisjointnessMap>,
        config: ClauseCheckerConfig,
    ) -> Self {
        // Apply clause absorption if enabled
        let (working_clauses, absorber) = if config.enable_absorption {
            let absorber = ClauseAbsorber::absorb(&clauses);
            log::info!(
                "Clause absorption: {}/{} clauses absorbed ({:.1}%)",
                absorber.stats().absorbed_count,
                absorber.stats().total_clauses,
                absorber.stats().absorption_rate * 100.0
            );

            // Create a new clause set with only the remaining clauses
            let remaining_set = DLClauseSet {
                deterministic_clauses: absorber.remaining_clauses().to_vec(),
                disjunctive_clauses: clauses.disjunctive_clauses.clone(),
                abox_facts: clauses.abox_facts.clone(),
                prefixes: clauses.prefixes.clone(),
                statistics: clauses.statistics.clone(),
            };

            (remaining_set, Some(absorber))
        } else {
            (clauses.clone(), None)
        };

        let clause_index = if config.enable_indexing {
            Some(ClauseIndex::from_clause_set(&working_clauses))
        } else {
            None
        };

        let check_cache = if config.enable_incremental {
            Some(CheckResultCache::new(config.cache_capacity))
        } else {
            None
        };

        let change_tracker = if config.enable_incremental {
            Some(ChangeTracker::new())
        } else {
            None
        };

        // Phase C: precompute the role-constraint clause positions once.
        let role_constraint_ids = Self::compute_role_constraint_ids(&working_clauses);
        // Phase G: ground equality constraints (`:- [a == b]`) get their own set.
        let ground_equality_constraint_ids =
            Self::compute_ground_equality_constraint_ids(&working_clauses);

        Self {
            clauses: working_clauses,
            absorber,
            equivalence_closure,
            disjointness_map,
            clause_index,
            check_cache,
            change_tracker,
            role_constraint_ids,
            ground_equality_constraint_ids,
            config,
        }
    }

    /// Check if a node violates any clauses
    ///
    /// Returns the first violation found, or None if no violations
    ///
    /// This method uses caching when incremental checking is enabled.
    /// For immutable checking (without cache updates), use `check_node_immutable()`.
    pub fn check_node(&mut self, node: &TableauNode) -> Option<ClauseViolation> {
        log::trace!("Checking node {} for clause violations", node.id);

        // Compute fingerprint for caching
        let fingerprint = if self.config.enable_incremental {
            Some(NodeFingerprint::from_node(node))
        } else {
            None
        };

        // Check deterministic clauses (Horn clauses)
        if let Some(violation) = self.check_deterministic_clauses_cached(node, fingerprint) {
            return Some(violation);
        }

        // Check negative clauses (⊥ in head - these indicate inconsistency)
        if let Some(violation) = self.check_negative_clauses_cached(node, fingerprint) {
            return Some(violation);
        }

        // Check disjointness constraints (no caching yet)
        if let Some(violation) = self.check_disjointness_violations(node) {
            return Some(violation);
        }

        // Record this check for change tracking
        if let (Some(tracker), Some(fp)) = (&mut self.change_tracker, fingerprint) {
            tracker.record_check(node.id, fp);
        }

        None
    }

    /// Check node immutably (without cache updates)
    ///
    /// Use this when you need immutable access or don't want to update cache.
    #[must_use]
    pub fn check_node_immutable(&self, node: &TableauNode) -> Option<ClauseViolation> {
        log::trace!(
            "Checking node {} for clause violations (immutable)",
            node.id
        );

        // Check deterministic clauses (Horn clauses)
        if let Some(violation) = self.check_deterministic_clauses(node) {
            return Some(violation);
        }

        // Check negative clauses (⊥ in head - these indicate inconsistency)
        if let Some(violation) = self.check_negative_clauses(node) {
            return Some(violation);
        }

        // Check disjointness constraints
        if let Some(violation) = self.check_disjointness_violations(node) {
            return Some(violation);
        }

        None
    }

    /// The deterministic clauses that must be evaluated at `node`, as
    /// `(cache_key, clause)` pairs.
    ///
    /// Phase C — shared by the immutable and the cached checker:
    /// * the clauses are **references** into `self.clauses` /
    ///   `self.clause_index` (the cached path used to deep-clone every
    ///   candidate `DLClause` — `String` ids, `String` atom predicates and
    ///   argument vectors — for *every node of every expansion iteration*,
    ///   which the consumer profile attributed ≈25% of the run to);
    /// * the node's predicates are borrowed `&str`s (no `Vec<String>` clones);
    /// * the always-applicable empty-body clauses come from the index's
    ///   precomputed list instead of a fresh scan of all deterministic clauses
    ///   plus a `candidates.iter().any(|c| c.id == …)` dedup pass.
    ///
    /// `cache_key` is the clause's stable position in the unified id space
    /// (deterministic `0..n`, disjunctive clauses after them) — the same
    /// numbering with or without the index, so the incremental cache sees a
    /// single key space and no per-clause `String` hashing.
    fn candidate_deterministic_clauses(&self, node: &TableauNode) -> Vec<(usize, &DLClause)> {
        let Some(index) = &self.clause_index else {
            // No index - check all clauses (O(n) approach), keyed by position.
            return self
                .clauses
                .deterministic_clauses
                .iter()
                .enumerate()
                .collect();
        };

        // Borrowed concept names — the historical code cloned a `String` per
        // atomic concept per node per iteration.
        let predicates: Vec<&str> = node
            .concepts
            .iter()
            .filter_map(ConceptLabel::atomic_name)
            .collect();

        if predicates.is_empty() {
            // No atomic concepts, but still check clauses with empty bodies
            return index
                .empty_body_clause_ids()
                .iter()
                .map(|&id| (id, &index.deterministic_clauses()[id]))
                .collect();
        }

        let mut candidates = index.get_candidate_clause_id_refs(&predicates);

        // IMPORTANT: Also include clauses with empty bodies (they always
        // apply!). An empty body has no predicates, so such a clause can never
        // be an index candidate — no dedup pass is needed (the historical
        // `candidates.iter().any(|c| c.id == clause.id)` scan only fired on
        // duplicate `DLClause::id` strings).
        for &id in index.empty_body_clause_ids() {
            let clause = &index.deterministic_clauses()[id];
            if clause.head.is_empty() {
                continue; // negative clauses are checked separately
            }
            candidates.push((id, clause));
        }

        candidates
    }

    /// Check deterministic clauses (single head)
    ///
    /// For clauses like: C(x) ← A1(x), A2(x), ..., An(x)
    /// If all body atoms are satisfied, head should be derivable
    fn check_deterministic_clauses(&self, node: &TableauNode) -> Option<ClauseViolation> {
        // Get the clauses to check (either from index or all clauses) —
        // borrowed references, no per-call deep clones (Phase C).
        let clauses_to_check = self.candidate_deterministic_clauses(node);

        log::trace!(
            "Checking {} deterministic clauses (out of {} total) for node {}",
            clauses_to_check.len(),
            self.clauses.deterministic_clauses.len(),
            node.id
        );

        for (_clause_key, clause) in clauses_to_check {
            // Skip if empty head (handled by negative clause checking)
            if clause.head.is_empty() {
                continue;
            }

            // Workstream A5: clauses mentioning binary (role) atoms are evaluated at the
            // tableau level (against the edge set), not per-node. A per-node evaluation would
            // spuriously report role-assertion facts like `P(a,b)` (empty body) as violated.
            if Self::clause_has_binary_atom_anywhere(clause) {
                continue;
            }

            // Check if body is satisfied
            if !self.matches_body(node, &clause.body) {
                continue;
            }

            log::trace!("Clause body satisfied for clause: {}", clause.id);

            // Body satisfied - check if head is also satisfied
            let head_satisfied = clause
                .head
                .iter()
                .all(|head_atom| self.matches_atom(node, head_atom));

            if !head_satisfied {
                // Violation: body satisfied but head not satisfied
                log::warn!(
                    "Deterministic clause violated at node {}: body satisfied but head not satisfied",
                    node.id
                );

                let violating_concepts: Vec<String> = clause
                    .body
                    .iter()
                    .map(|atom| atom.predicate.clone())
                    .collect();

                return Some(ClauseViolation {
                    clause: clause.clone(),
                    violating_concepts,
                    explanation: format!(
                        "Deterministic clause violated: body satisfied but head not satisfied for clause {}",
                        clause.id
                    ),
                    node_id: node.id,
                });
            }
        }

        None
    }

    /// Check negative clauses (clauses with empty head deriving ⊥)
    ///
    /// For clauses like: ⊥ ← A1(x), A2(x), ..., An(x)
    /// If all body atoms are satisfied, we have inconsistency
    fn check_negative_clauses(&self, node: &TableauNode) -> Option<ClauseViolation> {
        // Get negative clauses (either from index or filter manually)
        let negative_clauses: Vec<&DLClause> = if let Some(index) = &self.clause_index {
            // Use index to get negative clauses directly
            index.get_negative_clauses()
        } else {
            // No index - filter manually
            self.clauses
                .deterministic_clauses
                .iter()
                .filter(|c| c.head.is_empty())
                .collect()
        };

        log::trace!(
            "Checking {} negative clauses for node {}",
            negative_clauses.len(),
            node.id
        );

        for clause in negative_clauses {
            // Workstream A5: role-atom constraint clauses are checked at the tableau level.
            if Self::clause_has_binary_atom_anywhere(clause) {
                continue;
            }

            // Check if body is satisfied
            if !self.matches_body(node, &clause.body) {
                continue;
            }

            // Body satisfied with empty head = contradiction!
            log::warn!(
                "Negative clause violated at node {}: {}",
                node.id,
                clause.id
            );

            let violating_concepts: Vec<String> = clause
                .body
                .iter()
                .map(|atom| atom.predicate.clone())
                .collect();

            return Some(ClauseViolation {
                clause: clause.clone(),
                violating_concepts,
                explanation: format!(
                    "negative clause violated: all body atoms {} are satisfied, deriving ⊥ (contradiction)",
                    clause
                        .body
                        .iter()
                        .map(|a| format!("{}({})", a.predicate, a.arguments.join(", ")))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                node_id: node.id,
            });
        }

        None
    }

    /// Check deterministic clauses with caching
    ///
    /// This is the cached version of `check_deterministic_clauses` that uses
    /// the incremental cache to avoid redundant checks.
    ///
    /// Phase C: the candidate clauses are borrowed (never deep-cloned) and the
    /// cache is temporarily taken out of `self` so the immutable clause
    /// references can coexist with cache updates; it is put back before this
    /// method returns on **every** path.
    fn check_deterministic_clauses_cached(
        &mut self,
        node: &TableauNode,
        fingerprint: Option<NodeFingerprint>,
    ) -> Option<ClauseViolation> {
        // If no cache or no fingerprint, fall back to regular checking
        if self.check_cache.is_none() || fingerprint.is_none() {
            return self.check_deterministic_clauses(node);
        }

        let fp = fingerprint
            .ok_or_else(|| Error::internal("Clause checker: fingerprint is None despite check"))
            .ok()?;

        // Take the cache out of `self` (split borrow): the check below needs
        // `&self` for the clause references while mutating the cache.
        let Some(mut cache) = self.check_cache.take() else {
            return self.check_deterministic_clauses(node);
        };
        let outcome = self.check_deterministic_clauses_with_cache(node, fp, &mut cache);
        self.check_cache = Some(cache);
        outcome
    }

    /// The body of [`Self::check_deterministic_clauses_cached`] with the LRU
    /// cache passed separately from `&self` (no borrow conflict, no clones).
    fn check_deterministic_clauses_with_cache(
        &self,
        node: &TableauNode,
        fp: NodeFingerprint,
        cache: &mut CheckResultCache,
    ) -> Option<ClauseViolation> {
        // Borrowed candidate clauses + stable integer cache keys (Phase C).
        let clauses_to_check = self.candidate_deterministic_clauses(node);

        for (clause_key, clause) in clauses_to_check {
            // Skip empty heads
            if clause.head.is_empty() {
                continue;
            }

            // Workstream A5: role-atom clauses are checked at the tableau level.
            if Self::clause_has_binary_atom_anywhere(clause) {
                continue;
            }

            // Check cache first (stable integer key — no `String` hashing).
            let cached_result = cache.get(fp, clause_key).cloned();

            if let Some(cached_result) = cached_result {
                // Cache hit!
                match cached_result {
                    CachedCheckResult::NoViolation => {
                        // No violation cached - continue to next clause
                        continue;
                    }
                    CachedCheckResult::Violation {
                        clause_id,
                        description,
                    } => {
                        // Violation cached - reconstruct and return
                        log::trace!(
                            "Cache hit: violation for clause {} at node {}",
                            clause_id,
                            node.id
                        );

                        let violating_concepts: Vec<String> = clause
                            .body
                            .iter()
                            .map(|atom| atom.predicate.clone())
                            .collect();

                        return Some(ClauseViolation {
                            clause: clause.clone(),
                            violating_concepts,
                            explanation: description,
                            node_id: node.id,
                        });
                    }
                    CachedCheckResult::DisjunctSelected { .. } => {
                        // Not applicable for deterministic clauses
                        continue;
                    }
                }
            }

            // Cache miss - do actual check
            if !self.matches_body(node, &clause.body) {
                // Body not satisfied - cache and continue
                cache.put(fp, clause_key, CachedCheckResult::NoViolation);
                continue;
            }

            let head_satisfied = clause
                .head
                .iter()
                .all(|head_atom| self.matches_atom(node, head_atom));

            if !head_satisfied {
                // Violation found - cache and return
                let description = format!(
                    "Deterministic clause violated: body satisfied but head not satisfied for clause {}",
                    clause.id
                );

                cache.put(
                    fp,
                    clause_key,
                    CachedCheckResult::Violation {
                        clause_id: clause_key,
                        description: description.clone(),
                    },
                );

                let violating_concepts: Vec<String> = clause
                    .body
                    .iter()
                    .map(|atom| atom.predicate.clone())
                    .collect();

                return Some(ClauseViolation {
                    clause: clause.clone(),
                    violating_concepts,
                    explanation: description,
                    node_id: node.id,
                });
            }
            // No violation - cache this
            cache.put(fp, clause_key, CachedCheckResult::NoViolation);
        }

        None
    }

    /// Check negative clauses with caching
    ///
    /// Phase C: the negative clauses are borrowed (the historical version
    /// deep-cloned every one of them per node per iteration) and the LRU cache
    /// is taken out of `self` for the duration of the check, then restored on
    /// every return path.
    fn check_negative_clauses_cached(
        &mut self,
        node: &TableauNode,
        fingerprint: Option<NodeFingerprint>,
    ) -> Option<ClauseViolation> {
        // If no cache or no fingerprint, fall back to regular checking
        if self.check_cache.is_none() || fingerprint.is_none() {
            return self.check_negative_clauses(node);
        }

        let fp = fingerprint
            .ok_or_else(|| Error::internal("Clause checker: fingerprint is None despite check"))
            .ok()?;

        // Split borrow: `&self` for the clause references, the cache locally.
        let Some(mut cache) = self.check_cache.take() else {
            return self.check_negative_clauses(node);
        };
        let outcome = self.check_negative_clauses_with_cache(node, fp, &mut cache);
        self.check_cache = Some(cache);
        outcome
    }

    /// The body of [`Self::check_negative_clauses_cached`] with the LRU cache
    /// passed separately from `&self`.
    fn check_negative_clauses_with_cache(
        &self,
        node: &TableauNode,
        fp: NodeFingerprint,
        cache: &mut CheckResultCache,
    ) -> Option<ClauseViolation> {
        // (stable cache key, clause reference) — no deep clones.
        let negative_clauses: Vec<(usize, &DLClause)> = if let Some(index) = &self.clause_index {
            index
                .get_negative_clause_ids()
                .iter()
                .map(|&id| (id, &index.deterministic_clauses()[id]))
                .collect()
        } else {
            self.clauses
                .deterministic_clauses
                .iter()
                .enumerate()
                .filter(|(_, c)| c.head.is_empty())
                .collect()
        };

        for (clause_key, clause) in negative_clauses {
            // Workstream A5: role-atom constraint clauses are checked at the tableau level.
            if Self::clause_has_binary_atom_anywhere(clause) {
                continue;
            }

            // Check cache first (stable integer key — no `String` hashing).
            let cached_result = cache.get(fp, clause_key).cloned();

            if let Some(cached_result) = cached_result {
                match cached_result {
                    CachedCheckResult::NoViolation => {
                        continue;
                    }
                    CachedCheckResult::Violation {
                        clause_id,
                        description,
                    } => {
                        log::trace!(
                            "Cache hit: negative clause violation for {} at node {}",
                            clause_id,
                            node.id
                        );

                        let violating_concepts: Vec<String> = clause
                            .body
                            .iter()
                            .map(|atom| atom.predicate.clone())
                            .collect();

                        return Some(ClauseViolation {
                            clause: clause.clone(),
                            violating_concepts,
                            explanation: description,
                            node_id: node.id,
                        });
                    }
                    CachedCheckResult::DisjunctSelected { .. } => {
                        continue;
                    }
                }
            }

            // Cache miss - do actual check
            if !self.matches_body(node, &clause.body) {
                cache.put(fp, clause_key, CachedCheckResult::NoViolation);
                continue;
            }

            // Body satisfied - violation!
            let description = format!(
                "negative clause violated: all body atoms {} are satisfied, deriving ⊥ (contradiction)",
                clause
                    .body
                    .iter()
                    .map(|a| format!("{}({})", a.predicate, a.arguments.join(", ")))
                    .collect::<Vec<_>>()
                    .join(", ")
            );

            cache.put(
                fp,
                clause_key,
                CachedCheckResult::Violation {
                    clause_id: clause_key,
                    description: description.clone(),
                },
            );

            let violating_concepts: Vec<String> = clause
                .body
                .iter()
                .map(|atom| atom.predicate.clone())
                .collect();

            return Some(ClauseViolation {
                clause: clause.clone(),
                violating_concepts,
                explanation: description,
                node_id: node.id,
            });
        }

        None
    }

    /// Check if node concepts violate disjointness constraints
    fn check_disjointness_violations(&self, node: &TableauNode) -> Option<ClauseViolation> {
        let disj_map = self.disjointness_map.as_ref()?;

        // Check all pairs of atomic concepts in the node
        let atomic_concepts: Vec<String> = node
            .concepts
            .iter()
            .filter_map(|c| match c {
                ConceptLabel::Atomic(name) => Some(name.clone()),
                _ => None,
            })
            .collect();

        for i in 0..atomic_concepts.len() {
            for j in (i + 1)..atomic_concepts.len() {
                let c1 = ConceptId(atomic_concepts[i].clone());
                let c2 = ConceptId(atomic_concepts[j].clone());

                if disj_map.are_disjoint(&c1, &c2) {
                    log::warn!(
                        "Disjointness violation at node {}: {} and {} are disjoint",
                        node.id,
                        c1.0,
                        c2.0
                    );

                    return Some(ClauseViolation {
                        clause: DLClause {
                            existential_head_vars: Vec::new(),
                            head: vec![],
                            body: vec![
                                DLAtom::concept_assertion(&c1.0, "x"),
                                DLAtom::concept_assertion(&c2.0, "x"),
                            ],
                            variables: HashSet::from(["x".to_string()]),
                            id: format!("disjoint_{}_{}", c1.0, c2.0),
                        },
                        violating_concepts: vec![c1.0, c2.0],
                        explanation: format!(
                            "Disjointness violation: concepts {} and {} are both present but declared disjoint",
                            atomic_concepts[i], atomic_concepts[j]
                        ),
                        node_id: node.id,
                    });
                }
            }
        }

        None
    }

    /// Check if node satisfies all body atoms of a clause
    ///
    /// Body is satisfied if all positive atoms are present as concepts
    /// and all negative atoms are absent
    fn matches_body(&self, node: &TableauNode, body: &[DLAtom]) -> bool {
        for atom in body {
            if !self.matches_atom(node, atom) {
                return false;
            }
        }
        true
    }

    /// Check if a single atom matches the node state
    fn matches_atom(&self, node: &TableauNode, atom: &DLAtom) -> bool {
        // Workstream A5: a binary atom `R(x, x)` whose two arguments are the *same* variable
        // is evaluated against the node's self-loop edges (an R-successor that is the node
        // itself). This is the only binary-atom case the per-node checker can decide on its
        // own; general binary atoms range over node *pairs* and are evaluated at the tableau
        // level by `check_role_constraint_clauses`.
        if atom.arguments.len() == 2 && atom.arguments[0] == atom.arguments[1] {
            let present = node
                .role_successors
                .get(atom.predicate.as_str())
                .is_some_and(|s| s.contains(&node.id));
            return if atom.is_positive { present } else { !present };
        }

        // For now, only handle unary predicates (concept assertions)
        if atom.arguments.len() != 1 {
            log::trace!("Skipping non-unary atom: {atom:?}");
            return false;
        }

        // Check if concept is present in node
        let concept_present = node.concepts.iter().any(|c| match c {
            ConceptLabel::Atomic(name) => name == &atom.predicate,
            _ => false,
        });

        // For positive atoms, concept should be present
        // For negative atoms, concept should be absent
        if atom.is_positive {
            concept_present
        } else {
            !concept_present
        }
    }

    /// Whether a clause mentions any binary (role) atom or equality atom in its body or head.
    fn clause_has_binary_atom_anywhere(clause: &DLClause) -> bool {
        clause.body.iter().chain(clause.head.iter()).any(|a| {
            a.arguments.len() >= 2 || (a.arguments.is_empty() && a.predicate.starts_with('['))
        })
    }

    /// Whether a clause body mentions any binary (role) atom or equality atom.
    fn clause_has_binary_atom(clause: &DLClause) -> bool {
        clause.body.iter().any(|a| {
            a.arguments.len() >= 2 || (a.arguments.is_empty() && a.predicate.starts_with('['))
        })
    }

    /// Positions of the role-level *constraint* clauses — empty head (a
    /// contradiction) and a body containing at least one binary (role) atom —
    /// precomputed at construction (Phase C).
    fn compute_role_constraint_ids(clauses: &DLClauseSet) -> Vec<usize> {
        clauses
            .deterministic_clauses
            .iter()
            .enumerate()
            // Phase G: ground equality constraints are routed to their own checker —
            // they never look at the edge set, so keeping them here would make every
            // `DifferentIndividuals` pair pay the tableau-level fact-base rebuild on
            // every expansion iteration (measured at 98% of `…-miscellaneous-001`).
            .filter(|(_, c)| {
                c.head.is_empty()
                    && Self::clause_has_binary_atom(c)
                    && !Self::is_ground_equality_constraint(c)
            })
            .map(|(id, _)| id)
            .collect()
    }

    /// Whether `clause` is a **ground equality constraint**: an empty head whose body is
    /// nothing but positive, argument-less `[a == b]` atoms.
    ///
    /// Exactly the shape `compile_different_individuals_axiom` emits
    /// (`:- [a == b]`). Two things keep this narrow on purpose:
    ///
    /// * `arguments.is_empty()` — a bracket predicate *with* an argument is handled by
    ///   the unary-atom branch of `role_body_at_index` **before** the equality branch,
    ///   so it is not an identity constraint;
    /// * `is_positive` — a negative atom (`not([a == b])`, the `DifferentIndividualsAtom`
    ///   guard) satisfies when the two resolve *apart*, and moving it here would change
    ///   which violation fires first. Those clauses keep the generic path untouched.
    ///
    /// Mixed bodies (equality + role/concept atoms) are likewise left alone: with no
    /// argument-less atom binding a substitution, a body of only such atoms is decided
    /// atom-by-atom, which is what the dedicated path exploits — anything else would
    /// need the generic search.
    fn is_ground_equality_constraint(clause: &DLClause) -> bool {
        clause.head.is_empty()
            && !clause.body.is_empty()
            && clause
                .body
                .iter()
                .all(|a| a.is_positive && a.arguments.is_empty() && a.predicate.starts_with('['))
    }

    fn compute_ground_equality_constraint_ids(clauses: &DLClauseSet) -> Vec<usize> {
        clauses
            .deterministic_clauses
            .iter()
            .enumerate()
            .filter(|(_, c)| Self::is_ground_equality_constraint(c))
            .map(|(id, _)| id)
            .collect()
    }

    /// Positions of the ground equality constraints — see
    /// [`Tableau::ground_eq_fingerprint`](super::Tableau::ground_eq_fingerprint)
    /// for how the executor gates the path that checks them.
    #[must_use]
    pub fn ground_equality_constraint_ids(&self) -> &[usize] {
        &self.ground_equality_constraint_ids
    }

    /// The deterministic clauses that act as role-level constraints: empty head (a
    /// contradiction) and a body containing at least one binary (role) atom.
    #[must_use]
    pub fn role_constraint_clauses(&self) -> Vec<&DLClause> {
        self.role_constraint_ids
            .iter()
            .map(|&id| &self.clauses.deterministic_clauses[id])
            .collect()
    }

    /// The deterministic clauses whose body contains at least one binary (role) atom,
    /// including head-bearing rules (transitivity, symmetry, role inclusions, …). These are
    /// the clauses that the per-node checker cannot evaluate and that the executor applies
    /// via [`crate::core::tableau::executor::TableauExecutor::apply_role_rules`].
    #[must_use]
    pub fn role_body_clauses(&self) -> Vec<&DLClause> {
        self.clauses
            .deterministic_clauses
            .iter()
            .filter(|c| Self::clause_has_binary_atom(c))
            .collect()
    }

    /// Split a ground equality atom (`[a == b]`) into its trimmed operands.
    ///
    /// Mirrors the parsing done inline by `role_body_at_index` so both paths read the
    /// predicate byte-identically.
    fn parse_equality_operands(atom: &DLAtom) -> Option<(&str, &str)> {
        let pred = atom.predicate.as_str();
        if !pred.starts_with('[') || !pred.ends_with(']') {
            return None;
        }
        let inner = &pred[1..pred.len() - 1];
        let eq = inner.find("==")?;
        let left = inner[..eq].trim();
        let right = inner[eq + 2..].trim();
        if left.is_empty() || right.is_empty() {
            return None;
        }
        Some((left, right))
    }

    /// Clause operands that start with an uppercase letter are *variables*; against the
    /// empty substitution every clause starts with, `subst.get(name)` is `None`, so the
    /// atom cannot hold. Kept identical to `role_body_at_index`'s check.
    fn is_clause_variable(name: &str) -> bool {
        name.chars().next().is_some_and(char::is_uppercase)
    }

    /// **Phase G** — check the ground equality constraints (`:- [a == b]`, the
    /// `DifferentIndividuals` compilation) without touching the edge set.
    ///
    /// Equivalent to the tableau-level body search for a body of positive, argument-less
    /// equality atoms — such a body never binds a substitution, so it is decided
    /// atom-by-atom: the constraint fires iff *every* atom resolves to the **same** node
    /// for both operands.
    ///
    /// What makes this fast (and why it matters): `individual_map` is keyed by
    /// `Individual::to_string()` while clauses carry the prefix-shortened
    /// `iri_to_string` form, so the map lookup misses and [`resolve_constant`] falls back
    /// to scanning *every node's every label* with **two `format!` allocations per
    /// label**. Doing that per operand per clause on every expansion iteration turned a
    /// 946-pair `AllDifferent` into a timeout (98 % of the profile). This path resolves
    /// each distinct constant **once per call**: a map hit is taken as-is, everything
    /// else is settled by a *single* scan over the nominal labels that probes each label
    /// itself and every suffix following a `/` or `#` — the exact predicate
    /// `resolve_constant` implements, minus the allocations — against the set of
    /// constants still pending.
    #[must_use]
    pub fn check_ground_equality_constraints(
        &self,
        tableau: &super::Tableau,
    ) -> Option<ClauseViolation> {
        if self.ground_equality_constraint_ids.is_empty() {
            return None;
        }

        // 1. Map the distinct constants: `individual_map` answers directly, the rest go
        //    pending for the one scan below.
        let mut resolved: HashMap<&str, Option<NodeId>> = HashMap::new();
        let mut pending: HashSet<&str> = HashSet::new();
        for &id in &self.ground_equality_constraint_ids {
            let clause = &self.clauses.deterministic_clauses[id];
            for atom in &clause.body {
                let Some((left, right)) = Self::parse_equality_operands(atom) else {
                    continue;
                };
                for operand in [left, right] {
                    if Self::is_clause_variable(operand) {
                        continue;
                    }
                    if resolved.contains_key(operand) || pending.contains(operand) {
                        continue;
                    }
                    if let Some(&id) = tableau.individual_map.get(operand) {
                        resolved.insert(operand, Some(id));
                    } else {
                        pending.insert(operand);
                    }
                }
            }
        }

        // 2. One allocation-free scan settles every pending constant. First node in
        //    node order wins — same tie-break as `resolve_constant`.
        if !pending.is_empty() {
            for (i, n) in tableau.nodes.iter().enumerate() {
                if n.node_type == crate::core::tableau::node::NodeType::Root {
                    continue;
                }
                for c in &n.concepts {
                    let ConceptLabel::Nominal(nom) = c else {
                        continue;
                    };
                    // `nom == name || nom.ends_with("/name") || nom.ends_with("#name")`
                    // expressed as: the label itself plus every suffix after a separator.
                    let candidates = std::iter::once(nom.as_str()).chain(
                        nom.char_indices()
                            .filter(|(_, ch)| *ch == '/' || *ch == '#')
                            // both separators are single-byte ASCII, so `pos + 1`
                            // is always a char boundary
                            .map(|(pos, _)| &nom[pos + 1..]),
                    );
                    for cand in candidates {
                        if pending.contains(cand) && !resolved.contains_key(cand) {
                            resolved.insert(cand, Some(i));
                        }
                    }
                }
                if pending.iter().all(|name| resolved.contains_key(name)) {
                    break; // every constant found — later nodes cannot win
                }
            }
            // Constants absent from every nominal label resolve to `None`, permanently
            // for this pass (a clause mentioning an unknown constant cannot fire).
            for name in pending {
                resolved.entry(name).or_insert(None);
            }
        }

        // 3. The constraint is violated iff its whole body holds.
        for &id in &self.ground_equality_constraint_ids {
            let clause = &self.clauses.deterministic_clauses[id];
            let body_holds = clause.body.iter().all(|atom| {
                let Some((left, right)) = Self::parse_equality_operands(atom) else {
                    return false;
                };
                let (l, r) = (
                    Self::resolve_operand(left, &resolved),
                    Self::resolve_operand(right, &resolved),
                );
                match (l, r) {
                    (Some(a), Some(b)) => (a == b) == atom.is_positive,
                    _ => false,
                }
            });
            if !body_holds {
                continue;
            }
            log::warn!(
                "Role constraint clause violated at tableau level: {}",
                clause.id
            );
            let violating_concepts: Vec<String> = clause
                .body
                .iter()
                .map(|atom| atom.predicate.clone())
                .collect();
            return Some(ClauseViolation {
                clause: clause.clone(),
                violating_concepts,
                explanation: format!(
                    "role constraint clause violated: all body atoms {} are satisfied, deriving ⊥",
                    clause
                        .body
                        .iter()
                        .map(std::string::ToString::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                // Ground bodies never bind a substitution, so the generic path would
                // report `subst.values().next()…unwrap_or(0)` — i.e. 0 — here too.
                node_id: 0,
            });
        }
        None
    }

    /// Pre-resolved lookup for one operand (see [`Self::check_ground_equality_constraints`]).
    fn resolve_operand(name: &str, resolved: &HashMap<&str, Option<NodeId>>) -> Option<NodeId> {
        if Self::is_clause_variable(name) {
            return None;
        }
        resolved.get(name).copied().flatten()
    }

    /// Check role-level *constraint* clauses (empty head, at least one binary atom in the
    /// body) against the current tableau edge set.
    ///
    /// **Architecture choice (workstream A5):** the clause checker is invoked *per-node* by
    /// the executor, which is the right granularity for unary clauses. Binary atoms range
    /// over node *pairs* connected by edges, so clauses containing them are evaluated at the
    /// **tableau level** instead — this method — and the executor calls it once per loop
    /// iteration. Role-hierarchy is honoured when matching: an edge labelled `r` also
    /// satisfies an atom whose predicate is any transitive super-property of `r`.
    ///
    /// Returns the first violation found (a body satisfied with an empty head ⇒ ⊥), or
    /// `None`. Head-bearing role clauses are *not* checked here: they derive new facts and
    /// are applied by the executor's `RBox` rule pass.
    ///
    /// **Phase G — ground equality constraints were split out.** `DifferentIndividuals`
    /// compiles to `:- [a == b]`, which used to qualify as a "binary atom" (empty
    /// `arguments`, `[`-prefixed predicate) and therefore land here — forcing this
    /// function's edge/label fact-base rebuild and a body search over every pair on
    /// every expansion iteration. Those clauses are identity constraints, not role
    /// constraints, and are now checked by
    /// [`Self::check_ground_equality_constraints`] (called above, before the
    /// `role_constraint_ids` early-bail so they still fire when no role constraint
    /// exists at all).
    ///
    /// **Phase E — deliberately NOT label-version-gated.** Unlike the per-node
    /// [`Self::check_node`] path (gated via `Tableau::clause_check_versions`),
    /// this tableau-level check depends on the **edge set** as well as on node
    /// labels, and edge mutations do not bump `Tableau::label_version` — gating
    /// it on label versions alone could miss a violation that appears with a
    /// new edge and no label change. The Phase C early bail (`role_constraint_ids`
    /// empty ⇒ `None` before allocating anything) already makes the common case
    /// free.
    #[must_use]
    pub fn check_role_constraint_clauses(
        &self,
        tableau: &super::Tableau,
    ) -> Option<ClauseViolation> {
        // Phase G: the ground equality constraints (`:- [a == b]`) are evaluated by
        // [`Self::check_ground_equality_constraints`] and are *not* re-entered here —
        // the executor gates that path on [`Tableau::ground_eq_fingerprint`] because
        // it is a pure function of identity state and otherwise costs ~180 µs per
        // expansion iteration (measured 11 s of the `…-miscellaneous-001` run).

        // Phase C: the executor calls this on **every** expansion iteration;
        // bail out before allocating anything when there is nothing to check
        // (the common case — most ontologies have no role-constraint clause).
        if self.role_constraint_ids.is_empty() {
            return None;
        }
        let clauses = self.role_constraint_clauses();

        // Lightweight role fact base over the current tableau.
        let edges: Vec<(NodeId, NodeId, String)> = tableau
            .edges
            .iter()
            .map(|e| (e.from, e.to, e.role.to_string()))
            .collect();
        let node_count = tableau.nodes.len();
        let mut node_atomics: Vec<HashSet<String>> = Vec::with_capacity(node_count);
        for n in &tableau.nodes {
            let mut s: HashSet<String> = HashSet::new();
            for c in &n.concepts {
                match c {
                    ConceptLabel::Atomic(name) => {
                        s.insert(name.clone());
                    }
                    ConceptLabel::NegatedAtomic(name) => {
                        s.insert(format!("!{name}"));
                    }
                    ConceptLabel::Complex(expr) => {
                        if let crate::ontology::ClassExpression::Class(cl) = expr.as_ref() {
                            s.insert(cl.iri.as_str().to_string());
                        }
                    }
                    ConceptLabel::Nominal(name) => {
                        s.insert(format!("{{{name}}}"));
                    }
                    _ => {}
                }
            }
            node_atomics.push(s);
        }
        let supers = super_properties_of(tableau.ontology.as_ref());

        for clause in clauses {
            let mut subst: HashMap<String, NodeId> = HashMap::new();
            if role_body_satisfiable(
                tableau,
                &edges,
                &node_atomics,
                &supers,
                &clause.body,
                &mut subst,
            ) {
                log::warn!(
                    "Role constraint clause violated at tableau level: {}",
                    clause.id
                );
                let violating_concepts: Vec<String> = clause
                    .body
                    .iter()
                    .map(|atom| atom.predicate.clone())
                    .collect();
                return Some(ClauseViolation {
                    clause: clause.clone(),
                    violating_concepts,
                    explanation: format!(
                        "role constraint clause violated: all body atoms {} are satisfied, deriving ⊥",
                        clause
                            .body
                            .iter()
                            .map(std::string::ToString::to_string)
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                    node_id: subst.values().next().copied().unwrap_or(0),
                });
            }
        }
        None
    }

    /// Get statistics about the clause set
    #[must_use]
    pub fn get_statistics(&self) -> &crate::dl_clauses::DLClauseStatistics {
        &self.clauses.statistics
    }

    /// Check if clause checker has any clauses
    #[must_use]
    pub fn has_clauses(&self) -> bool {
        !self.clauses.deterministic_clauses.is_empty()
            || !self.clauses.disjunctive_clauses.is_empty()
    }

    /// Get the configuration
    #[must_use]
    pub fn config(&self) -> &ClauseCheckerConfig {
        &self.config
    }

    /// Get the clause index (if enabled)
    #[must_use]
    pub fn clause_index(&self) -> Option<&ClauseIndex> {
        self.clause_index.as_ref()
    }

    /// Check if indexing is enabled
    #[must_use]
    pub fn is_indexing_enabled(&self) -> bool {
        self.clause_index.is_some()
    }

    /// Get the check result cache (if enabled)
    #[must_use]
    pub fn check_cache(&self) -> Option<&CheckResultCache> {
        self.check_cache.as_ref()
    }

    /// Get mutable check result cache (if enabled)
    pub fn check_cache_mut(&mut self) -> Option<&mut CheckResultCache> {
        self.check_cache.as_mut()
    }

    /// Get the equivalence closure (if available)
    pub fn equivalence_closure(&mut self) -> Option<&mut EquivalenceClosure> {
        self.equivalence_closure.as_mut()
    }

    /// Get the disjointness map (if available)
    #[must_use]
    pub fn disjointness_map(&self) -> Option<&DisjointnessMap> {
        self.disjointness_map.as_ref()
    }

    /// Check if incremental checking is enabled
    #[must_use]
    pub fn is_incremental_enabled(&self) -> bool {
        self.check_cache.is_some()
    }

    /// Get the clause absorber (if enabled)
    #[must_use]
    pub fn absorber(&self) -> Option<&ClauseAbsorber> {
        self.absorber.as_ref()
    }

    /// Check if clause absorption is enabled
    #[must_use]
    pub fn is_absorption_enabled(&self) -> bool {
        self.absorber.is_some()
    }

    /// Mark a node as changed (for cache invalidation)
    ///
    /// Call this when a node's concepts or roles change to invalidate
    /// cached results for that node.
    pub fn mark_node_changed(&mut self, node_id: usize) {
        if let Some(tracker) = &mut self.change_tracker {
            tracker.mark_changed(node_id);
        }
    }

    /// Clear all cached check results
    ///
    /// Useful when ontology changes or for debugging.
    pub fn clear_cache(&mut self) {
        if let Some(cache) = &mut self.check_cache {
            cache.clear();
        }
        if let Some(tracker) = &mut self.change_tracker {
            tracker.clear();
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Tableau-level role (binary) atom matching — workstream A5.
//
// A clause body is satisfied when there exists a variable substitution mapping the
// clause variables to tableau nodes such that every body atom holds. Unary atoms
// (`C(x)`) are checked against node concept labels; binary atoms (`P(x,y)`) are
// checked against the current edge set with role-hierarchy awareness; equality atoms
// (`[a == b]`) are checked against node identity.
// ─────────────────────────────────────────────────────────────────────────────

/// Whether `atom_predicate` is satisfied by an edge labelled `edge_role`, honouring the
/// role hierarchy: an `edge_role`-edge also satisfies any transitive super-property.
fn role_matches(
    atom_predicate: &str,
    edge_role: &str,
    supers: &HashMap<String, HashSet<String>>,
) -> bool {
    if atom_predicate == edge_role {
        return true;
    }
    supers
        .get(edge_role)
        .is_some_and(|s| s.contains(atom_predicate))
}

/// The transitive sub-property closure of the ontology: `role → {super-roles}`.
/// Only simple (non-chain) sub/super property expressions are considered.
fn super_properties_of(ontology: &crate::ontology::Ontology) -> HashMap<String, HashSet<String>> {
    use crate::ontology::{Axiom, ObjectPropertyExpression};
    let mut supers: HashMap<String, HashSet<String>> = HashMap::new();
    for ax in ontology.axioms() {
        if let Axiom::SubObjectPropertyOf(a) = ax {
            if matches!(a.sub_property, ObjectPropertyExpression::PropertyChain(_))
                || matches!(a.super_property, ObjectPropertyExpression::PropertyChain(_))
            {
                continue;
            }
            let sub = a.sub_property.to_string();
            let sup = a.super_property.to_string();
            if sub != sup {
                supers.entry(sub).or_default().insert(sup);
            }
        }
    }
    // Transitive closure by fixpoint.
    loop {
        let mut changed = false;
        let keys: Vec<String> = supers.keys().cloned().collect();
        for k in &keys {
            let direct: HashSet<String> = supers.get(k).cloned().unwrap_or_default();
            let mut extra: HashSet<String> = HashSet::new();
            for m in &direct {
                if let Some(ms) = supers.get(m) {
                    extra.extend(ms.iter().cloned());
                }
            }
            if !extra.is_empty() {
                let t = supers.entry(k.clone()).or_default();
                for v in extra {
                    if t.insert(v) {
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
    supers
}

/// Resolve a ground individual name in a DL clause to a tableau node id.
///
/// DL clauses store individuals in prefix-shortened form (`iri_to_string`), so the exact
/// `individual_map` lookup is tried first and a local-name suffix match on nominal labels is
/// used as a fallback. `None` means the constant is unknown to the tableau (a clause body
/// mentioning it cannot be satisfied).
///
/// **F-01 fix:** the Root node is skipped in the label scan. Root labels are TBox-encoding
/// artifacts (`EquivalentClasses` seeds every operand — including `ObjectOneOf(a…)` — on
/// root), so a scan that matched them resolved *every* constant to node 0 and made
/// constraints such as `:- [a == b]` (from `DifferentIndividuals`) fire spuriously.
fn resolve_constant(tableau: &super::Tableau, name: &str) -> Option<NodeId> {
    if let Some(&id) = tableau.individual_map.get(name) {
        return Some(id);
    }
    for (i, n) in tableau.nodes.iter().enumerate() {
        if n.node_type == crate::core::tableau::node::NodeType::Root {
            continue;
        }
        for c in &n.concepts {
            // Same predicate as `nom.ends_with(&format!("/{name}")) ||
            // nom.ends_with(&format!("#{name}"))`, but allocation-free: a suffix match
            // plus a check that the byte before it is a path/fragment separator.
            // (The `format!`s used to allocate two Strings *per label scanned* on
            // this fallback — the hot frame of the `AllDifferent` timeout.)
            if let ConceptLabel::Nominal(nom) = c
                && (nom == name || nominal_has_local_name(nom, name))
            {
                return Some(i);
            }
        }
    }
    None
}

/// Whether `nom` equals `name` or ends with `/name` or `#name` — the exact
/// condition the former `format!`-based fallback in [`resolve_constant`] checked,
/// without allocating.
fn nominal_has_local_name(nom: &str, name: &str) -> bool {
    if name.is_empty() || nom.len() <= name.len() || !nom.ends_with(name) {
        return false;
    }
    // `ends_with` matched, so the suffix starts on a char boundary; reading the
    // preceding byte (rather than slicing) can never panic on a multi-byte name.
    let before = nom.as_bytes()[nom.len() - name.len() - 1];
    before == b'/' || before == b'#'
}

/// Extend `subst` by binding `arg` to `node`, or verify consistency when already bound.
/// Clause variables are uppercase; anything else is treated as a ground individual constant.
fn try_bind(
    tableau: &super::Tableau,
    subst: &HashMap<String, NodeId>,
    arg: &str,
    node: NodeId,
) -> Option<HashMap<String, NodeId>> {
    if arg.is_empty() {
        return None;
    }
    if arg.chars().next().is_some_and(char::is_uppercase) {
        if let Some(&v) = subst.get(arg) {
            if v == node {
                return Some(subst.clone());
            }
            return None;
        }
        let mut s = subst.clone();
        s.insert(arg.to_string(), node);
        Some(s)
    } else {
        // Ground constant: must resolve to exactly `node`.
        match resolve_constant(tableau, arg) {
            Some(id) if id == node => Some(subst.clone()),
            _ => None,
        }
    }
}

/// Whether the body atoms of a role clause can be satisfied against the tableau edge set.
///
/// A backtracking search over the body atoms, extending `subst` with one candidate binding
/// per atom and recursing. The first satisfying substitution is written back to `subst`.
fn role_body_satisfiable(
    tableau: &super::Tableau,
    edges: &[(NodeId, NodeId, String)],
    node_atomics: &[HashSet<String>],
    supers: &HashMap<String, HashSet<String>>,
    body: &[DLAtom],
    subst: &mut HashMap<String, NodeId>,
) -> bool {
    role_body_at_index(tableau, edges, node_atomics, supers, body, 0, subst)
}

fn role_body_at_index(
    tableau: &super::Tableau,
    edges: &[(NodeId, NodeId, String)],
    node_atomics: &[HashSet<String>],
    supers: &HashMap<String, HashSet<String>>,
    body: &[DLAtom],
    idx: usize,
    subst: &mut HashMap<String, NodeId>,
) -> bool {
    if idx == body.len() {
        return true;
    }
    let atom = &body[idx];

    if atom.arguments.len() >= 2 {
        // Binary (role) atom: enumerate candidate edges whose role matches the predicate
        // (with role-hierarchy), consistent with the current substitution.
        let (from, to) = (atom.arguments[0].clone(), atom.arguments[1].clone());
        for (e_from, e_to, e_role) in edges {
            if !role_matches(&atom.predicate, e_role, supers) {
                continue;
            }
            let Some(s) = try_bind(tableau, subst, &from, *e_from) else {
                continue;
            };
            let Some(s) = try_bind(tableau, &s, &to, *e_to) else {
                continue;
            };
            let mut s = s;
            if role_body_at_index(tableau, edges, node_atomics, supers, body, idx + 1, &mut s) {
                *subst = s;
                return true;
            }
        }
        return false;
    }

    if atom.arguments.len() == 1 {
        // Unary (concept) atom: enumerate nodes carrying the concept.
        let arg = atom.arguments[0].clone();
        for (node, concepts) in node_atomics.iter().enumerate() {
            if !concepts.contains(&atom.predicate) {
                continue;
            }
            let Some(s) = try_bind(tableau, subst, &arg, node) else {
                continue;
            };
            let mut s = s;
            if role_body_at_index(tableau, edges, node_atomics, supers, body, idx + 1, &mut s) {
                *subst = s;
                return true;
            }
        }
        return false;
    }

    // Equality atom `[a == b]`: both operands must resolve to the same node.
    let pred = &atom.predicate;
    if pred.starts_with('[') && pred.ends_with(']') {
        let inner = &pred[1..pred.len() - 1];
        let Some(eq_pos) = inner.find("==") else {
            return false;
        };
        let left = inner[..eq_pos].trim().to_string();
        let right = inner[eq_pos + 2..].trim().to_string();
        if left.is_empty() || right.is_empty() {
            return false;
        }
        // Bind left to its (resolved) node, then require right to resolve to the same.
        let left_node = if left.chars().next().is_some_and(char::is_uppercase) {
            subst.get(&left).copied()
        } else {
            resolve_constant(tableau, &left)
        };
        let right_node = if right.chars().next().is_some_and(char::is_uppercase) {
            subst.get(&right).copied()
        } else {
            resolve_constant(tableau, &right)
        };
        // F-05b: honour the atom's polarity. A positive atom (`[a == b]`) holds when
        // both operands resolve to the same node; a negative atom (`not([a == b])`,
        // the guard a `DifferentIndividualsAtom` body compiles to) holds when they
        // resolve to *different* nodes. Unresolved operands satisfy neither polarity —
        // a guard must never fire on unknowns.
        if let (Some(l), Some(r)) = (left_node, right_node)
            && (l == r) == atom.is_positive
        {
            return role_body_at_index(tableau, edges, node_atomics, supers, body, idx + 1, subst);
        }
        // The operands may not be bound yet in this branch — try binding via unification.
        return false;
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::tableau::node::NodeType;
    use std::collections::HashMap;

    fn create_test_node(id: usize, concepts: Vec<&str>) -> TableauNode {
        let mut node = TableauNode::new(id, NodeType::Individual);
        for concept in concepts {
            node.add_concept(ConceptLabel::Atomic(concept.to_string()));
        }
        node
    }

    #[test]
    fn test_no_violation_empty_clauses() {
        let clause_set = DLClauseSet {
            deterministic_clauses: vec![],
            disjunctive_clauses: vec![],
            abox_facts: vec![],
            prefixes: HashMap::new(),
            statistics: Default::default(),
        };

        let mut checker = ClauseChecker::new(clause_set);
        let node = create_test_node(0, vec!["A", "B"]);

        assert!(checker.check_node(&node).is_none());
    }

    #[test]
    fn test_negative_clause_violation() {
        // Create a negative clause: ⊥ ← A(x), B(x)
        let clause = DLClause {
            existential_head_vars: Vec::new(),
            head: vec![], // Empty head = derives contradiction
            body: vec![
                DLAtom::concept_assertion("A", "x"),
                DLAtom::concept_assertion("B", "x"),
            ],
            variables: HashSet::from(["x".to_string()]),
            id: "neg_test".to_string(),
        };

        let clause_set = DLClauseSet {
            deterministic_clauses: vec![clause],
            disjunctive_clauses: vec![],
            abox_facts: vec![],
            prefixes: HashMap::new(),
            statistics: Default::default(),
        };

        let mut checker = ClauseChecker::new(clause_set);

        // Node with both A and B should violate
        let node = create_test_node(0, vec!["A", "B"]);
        let violation = checker.check_node(&node);
        assert!(
            violation.is_some(),
            "Should detect violation when both A and B present"
        );

        // Node with only A should not violate
        let node2 = create_test_node(1, vec!["A"]);
        assert!(
            checker.check_node(&node2).is_none(),
            "Should not violate with only A"
        );
    }

    #[test]
    fn test_matches_body() {
        let clause_set = DLClauseSet {
            deterministic_clauses: vec![],
            disjunctive_clauses: vec![],
            abox_facts: vec![],
            prefixes: HashMap::new(),
            statistics: Default::default(),
        };

        let checker = ClauseChecker::new(clause_set);
        let node = create_test_node(0, vec!["A", "B", "C"]);

        // Body with all present concepts
        let body1 = vec![
            DLAtom::concept_assertion("A", "x"),
            DLAtom::concept_assertion("B", "x"),
        ];
        assert!(
            checker.matches_body(&node, &body1),
            "Should match when all body atoms present"
        );

        // Body with missing concept
        let body2 = vec![
            DLAtom::concept_assertion("A", "x"),
            DLAtom::concept_assertion("D", "x"), // Not in node
        ];
        assert!(
            !checker.matches_body(&node, &body2),
            "Should not match when body atom missing"
        );
    }
}
