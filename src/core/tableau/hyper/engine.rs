//! The hypertableau saturation loop (design §4).
//!
//! [`HyperTableauEngine::check_consistency`] seeds an ABox/TBox-shaped
//! [`Tableau`](crate::core::tableau::Tableau) plus a ground fact store, then
//! runs a **tuple-at-a-time hyperresolution** loop over the deterministic DL
//! clauses:
//!
//! * clauses are swept **round-robin over trigger-predicate buckets**
//!   (fairness — no predicate starves);
//! * every clause activation is deduplicated by a `(clause_id, binding)`
//!   fingerprint, so each instance resolves at most once;
//! * a clash (constraint match, complementary labels, forced equality of
//!   distinct individuals, unequal functional values, datatype range
//!   violation) on a branch with no open choice point ends the run with
//!   [`HyperResult::Unsatisfiable`]; with a live choice point the engine
//!   backtracks to the next disjunct instead (M2a);
//! * the loop terminates when a full sweep produces no new activations —
//!   finite store + fingerprint dedup + finite branching (blocking bounds
//!   witness creation) guarantee this;
//! * budget overruns and non-Horn constructs outside the implemented fragment
//!   yield [`HyperResult::Unknown`], which the factory falls back from
//!   (soundness first).

use super::clause_index::{ALWAYS_TRIGGER, ClauseIndex};
use super::fact_store::GroundFactStore;
use super::heads;
use super::matcher;
use super::model;
use super::seeding::{self, RangeDecl, SeededState};
use super::trail::{Trail, TrailRecord};
use crate::Result;
use crate::config::ReasoningConfig;
use crate::core::blocking::{BlockingChecker, BlockingStrategy};
use crate::core::reasoner::tableau::TableauSnapshot;
use crate::core::tableau::node::NodeId;
use crate::core::tableau::{Tableau, TableauState};
use crate::dl_clauses::{DLClause, DLClauseGenerator};
use crate::ontology::{Axiom, ClassExpression, DataRange, IRI, Individual, Literal, Ontology};
use crate::performance::MemoryGuard;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// Budget / fragment configuration for the M1 engine.
#[derive(Debug, Clone)]
pub struct HyperConfig {
    /// Maximum number of facts in the store before the run reports
    /// [`HyperResult::Unknown`].
    pub max_facts: usize,
    /// Maximum number of clause activations before [`HyperResult::Unknown`].
    pub max_activations: usize,
    /// Wall-clock budget (None = unlimited).
    pub timeout: Option<Duration>,
}

impl Default for HyperConfig {
    fn default() -> Self {
        Self {
            max_facts: 500_000,
            max_activations: 2_000_000,
            timeout: Some(Duration::from_secs(60)),
        }
    }
}

/// Engine statistics (observability for the differential suite).
#[derive(Debug, Clone, Default)]
pub struct HyperStats {
    /// Number of full round-robin sweeps executed.
    pub sweeps: usize,
    /// Number of deduplicated clause activations.
    pub activations: usize,
    /// Number of fresh existential individuals created.
    pub fresh_individuals: usize,
}

/// Result of a hypertableau consistency run.
#[derive(Debug)]
pub enum HyperResult {
    /// The ontology is consistent; carries the model snapshot.
    Satisfiable(TableauSnapshot),
    /// The ontology is inconsistent (a clash was derived).
    Unsatisfiable,
    /// The engine could not decide (non-Horn fragment, budget, timeout) —
    /// callers must fall back to the traditional engine.
    Unknown(String),
}

/// Outcome of one head application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HeadOutcome {
    /// Head applied (facts may or may not be new).
    Ok,
    /// A clash was derived — the run is unsatisfiable.
    Clash(String),
    /// The head is outside the M1 fragment — the run is `Unknown`.
    Unsupported(String),
}

/// Outcome of the post-saturation cardinality decision.
enum FixpointCheck {
    /// No violated or undecidable cardinality constraint.
    Clean,
    /// A provable violation — backtrack / decide unsatisfiable.
    Clash(String),
    /// A cardinality shape left outside the implemented fragment — decline.
    Unknown(String),
    /// An equality choice (merge) was applied, so the loop must re-saturate
    /// before re-checking the cardinalities (the live count dropped and new
    /// labels may have appeared).
    Merged,
    /// A `≥n` fixpoint re-expansion created missing witnesses; re-saturate so
    /// the new labels can fire clauses and be counted.
    Reexpanded,
    /// A `¬=n`/body-cardinality choice was applied; re-saturate.
    Branched,
}

/// A cardinality atom in clause-body position, either object or data.
enum BodyCard {
    Object(super::support::ObjectCardinality),
    Data(super::support::DataCardinality),
}

/// Documented work cap for one equality-disjunction decision.
///
/// The alternatives of a "which successors to merge" decision are the
/// `k(k−1)/2` unordered pairs. `k = 32` caps one decision at 496 equality
/// alternatives; a sequence of pairwise merges is still bounded by the live
/// node count (each merge destroys a node), so the exhaustive search
/// terminates. Above the cap the engine declines with an actionable reason
/// instead of materialising a combinatorial alternative list.
pub(crate) const MAX_CARDINALITY_MERGE_SUCCESSORS: usize = 32;

/// Documented cap on the number of successor-pair alternatives materialised
/// for one decision (`32 * 31 / 2`).
pub(crate) const MAX_CARDINALITY_MERGE_PAIRS: usize = 496;

/// The clause-driven hypertableau engine over a `Tableau`-shaped state.
pub struct HyperTableauEngine {
    pub(crate) config: HyperConfig,
    pub(crate) tableau: Tableau,
    pub(crate) store: GroundFactStore,
    pub(crate) class_iris: HashMap<String, IRI>,
    /// Clause predicate → canonical role Display, for model extraction
    /// (`model::snapshot`). Built once by seeding and never mutated.
    pub(crate) role_display: super::seeding::RoleDisplay,
    pub(crate) ranges: Vec<RangeDecl>,
    /// Prefix-aware renderer shared with seeding; used only to mint query
    /// witness predicates (§14.1.3) with the same prefix map as the clauses.
    pub(crate) generator: DLClauseGenerator,
    /// Named classes provably equivalent to `owl:Nothing` (E25), computed once
    /// at construction by [`super::seeding`] and never mutated. Branching
    /// discards a disjunct whose predicate is in this set (conservative
    /// under-approximation; see [`Self::is_provably_unsatisfiable_disjunct`]).
    pub(crate) unsatisfiable_classes: HashSet<String>,
    /// E25 layer 2 — operand sets of the **explicit grounded disjunctive
    /// clauses** in the clause set (`head.len() >= 2`, non-empty body, unary
    /// head atoms), mapped to the class predicate that guards each clause
    /// (its single unary body atom on the same variable). Such a clause is the
    /// other, already-branching encoding of a top-level union; when a `⊔` label
    /// has the same operand set **and the queueing node carries the guard**,
    /// splitting the label a second time would create a duplicate choice point.
    /// Built once in [`Self::new`] from the immutable clause set and **never
    /// mutated**, so it needs no journaling (nothing to restore).
    pub(crate) covering_disjunctions: HashMap<Vec<String>, HashSet<String>>,
    pub(crate) blocking: Box<dyn BlockingChecker>,
    pub(crate) stats: HyperStats,
    /// `(node, predicate)` pseudo labels already expanded (termination).
    pub(crate) expanded: HashSet<(NodeId, String)>,
    /// Clash discovered inside nested expansion, surfaced by the loop.
    pub(crate) pending_clash: Option<String>,
    clauses: Vec<DLClause>,
    index: ClauseIndex,
    /// `(clause_id, binding)` fingerprints already resolved.
    pub(crate) fired: HashSet<String>,
    /// Fairness cursor over trigger buckets.
    pub(crate) bucket_cursor: usize,
    /// First clash reason derived (Horn: first clash decides).
    pub(crate) clash: Option<String>,
    /// First unsupported-head reason (→ `Unknown`).
    pub(crate) unsupported: Option<String>,
    pub(crate) branch_stack: Vec<super::branching::BranchPoint>,
    /// `⊔` labels discovered but not yet split (top-level pre-pass only).
    /// Restored with branch snapshots so a union that still needs splitting
    /// is re-queued when an outer choice point rewinds past it.
    pub(crate) pending_unions: Vec<(NodeId, String)>,
    /// Dedup companion for [`Self::pending_unions`].
    pub(crate) pending_union_set: HashSet<(NodeId, String)>,
    /// E24 undo journal. **Inactive until the first `push_branch`** (design
    /// §11.4): seeding and the initial structural pass record nothing.
    pub(crate) trail: Trail,
    /// Debug-only count of dual-run comparisons (E24 Phase C instrumentation).
    #[cfg(debug_assertions)]
    pub(crate) debug_dual_run_checks: u64,
    /// Debug-only monotone count of **choice points created** (E25 layer 2).
    /// Counts initial `push_branch` pushes only — not the re-push inside
    /// `backtrack`, which re-applies an alternative of an existing decision.
    #[cfg(debug_assertions)]
    pub(crate) debug_choice_points: u64,
    /// Monotone activation count. Unlike `fired`, this is **never** rolled
    /// back by the trail undo, so the activation budget bounds
    /// the whole run — including infinite backtracking that re-fires
    /// alternative branches. Incremented for the first alternative in
    /// `process_clause` and for every alternative re-applied by `backtrack`.
    pub(crate) total_activations: u64,
    /// E25 I-BJ1: monotone decision-id counter. Assigned **only** in
    /// `branching::push_branch`, never journaled, never reused (a trail mark
    /// can name a different decision after `undo_to`/`clear`, so provenance
    /// must not be mark-based — §13.9.1).
    pub(crate) next_decision_id: u32,
    /// The open decision whose alternative is currently being applied
    /// (`None` for a Horn activation or a single-alternative head).
    pub(crate) current_decision: Option<u32>,
    /// Provenance written to every fact this activation derives:
    /// `max(decision, prov(premises))` (§13.9.2).
    pub(crate) current_prov: u32,
    /// E25 conflict set of the live clash (`None` = unattributable → degrade to
    /// chronological backtracking, §13.9.3).
    pub(crate) clash_conflict: Option<ClashConflict>,
    /// Debug-only count of clashes whose conflict set was collected.
    #[cfg(debug_assertions)]
    pub(crate) debug_conflicts_collected: u64,
    /// Debug-only count of non-chronological jumps (`culprit != top`).
    #[cfg(debug_assertions)]
    pub(crate) debug_backjumps: u64,
    /// Debug-only set of decision ids whose **last** alternative was committed:
    /// the point is no longer on `branch_stack`, but the branch it opened is
    /// still live and its facts keep that id. Never journaled; it only feeds
    /// the I-BJ3 assertion and the conflict-dispatch open-set check.
    #[cfg(debug_assertions)]
    pub(crate) committed_decisions: HashSet<u32>,
    /// RSS guard for `reasoning.max_memory_mb` (unlimited for the direct engine
    /// API; the factory's runner installs the configured cap). Checked once per
    /// saturation sweep, interval-gated inside [`MemoryGuard`].
    memory_guard: MemoryGuard,
    started: Instant,
}

/// E25 conflict set of a live clash (§13.9.3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ClashConflict {
    /// Provably seed-level: no decision in any branch can remove the clash
    /// (§13.9.2) → immediate `Unsatisfiable`, zero backtracks.
    SeedLevel,
    /// Positive decision ids that contributed (only their maxima are stored).
    /// Culprit = `max(ids)`.
    Decisions(Vec<u32>),
}

impl ClashConflict {
    /// Build from premise maxes. `degraded` forces `None` (unattributable).
    fn from_maxes(maxes: &[u32], degraded: bool) -> Option<Self> {
        if degraded || maxes.contains(&super::fact_store::PROVENANCE_TOP) {
            return None;
        }
        let mut ids: Vec<u32> = maxes.iter().copied().filter(|&id| id != 0).collect();
        ids.sort_unstable();
        ids.dedup();
        if ids.is_empty() {
            Some(ClashConflict::SeedLevel)
        } else {
            Some(ClashConflict::Decisions(ids))
        }
    }

    /// The culprit decision (`max` of the set), or `None` for seed-level.
    fn culprit(&self) -> Option<u32> {
        match self {
            ClashConflict::SeedLevel => None,
            ClashConflict::Decisions(ids) => ids.iter().copied().max(),
        }
    }
}

/// Canonical, order-insensitive operand form used by the E25 layer-2 dedup
/// index: trimmed predicates, sorted, deduplicated. Union operands are produced
/// by [`super::support::split_union`] from the label rendering; clause head
/// predicates come from the same renderer the operands use
/// (`iri_to_string` / `class_expression_to_simple_string`), so their strings
/// are directly comparable.
fn canonical_operand_set<'a>(operands: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut set: Vec<String> = operands
        .into_iter()
        .map(|operand| operand.trim().to_string())
        .collect();
    set.sort_unstable();
    set.dedup();
    set
}

/// Index of the **grounded, branchable** disjunctive clauses: operand set →
/// guard predicates.
///
/// Admission rule (deliberately conservative — a false negative only loses
/// dedup, a false positive would drop a real decision):
///
/// * `head.len() >= 2` — a disjunction, not a Horn head;
/// * a **non-empty** body — empty-bodied free-variable disjunctions are
///   ungrounded and never treated as covering;
/// * every head atom is unary, non-equality, and shares the body guard's
///   single argument — so an expansion clause such as
///   `∃R.C(x) → R(x,y) ∧ C(y)` (head mixes role and class atoms) can never
///   masquerade as a class-union operand set, and the guard really does ground
///   this node;
/// * the body is exactly one positive unary atom — the shape every generated
///   union disjunction uses (`A(x) → B₁(x) ∨ …`). Multi-atom bodies are not
///   indexed (their grounding on one node cannot be checked cheaply here).
///
/// Recording the guard matters for soundness: an `ABox`
/// `ClassAssertion(ObjectUnionOf(B₁ B₂ B₃), a)` label must keep its label path
/// even when some unrelated axiom emits a `B₁∨B₂∨B₃` clause guarded by a class
/// `a` does not carry. Suppression therefore requires the guard fact on the
/// queueing node as well as the operand-set match.
fn covering_operand_sets(clauses: &[DLClause]) -> HashMap<Vec<String>, HashSet<String>> {
    let mut index: HashMap<Vec<String>, HashSet<String>> = HashMap::new();
    for clause in clauses {
        if clause.head.len() < 2 || clause.body.is_empty() {
            continue;
        }
        let Some(guard) = same_node_guard(clause) else {
            continue;
        };
        let operands =
            canonical_operand_set(clause.head.iter().map(|atom| atom.predicate.as_str()));
        index.entry(operands).or_default().insert(guard.to_string());
    }
    index
}

/// The single positive unary body atom of `clause`, when every head atom is
/// also unary on that same argument (so the clause is grounded on one node).
fn same_node_guard(clause: &DLClause) -> Option<&str> {
    let [guard] = clause.body.as_slice() else {
        return None;
    };
    if !guard.is_positive
        || guard.arguments.len() != 1
        || guard.arguments[0].is_empty()
        || matcher::is_equality_atom(guard)
    {
        return None;
    }
    let argument = &guard.arguments[0];
    if clause
        .head
        .iter()
        .all(|atom| atom.arguments.len() == 1 && atom.arguments[0] == *argument)
    {
        Some(guard.predicate.as_str())
    } else {
        None
    }
}

impl HyperTableauEngine {
    /// Build (but do not run) the engine for `ontology`.
    pub fn new(ontology: &Ontology, config: HyperConfig) -> Result<Self> {
        let SeededState {
            tableau,
            store,
            class_iris,
            ranges,
            role_display,
            clause_set,
            generator,
            unsatisfiable_classes,
        } = seeding::seed(ontology, ReasoningConfig::default())?;

        let blocking = BlockingStrategy::create_checker(tableau.blocking_strategy)?;

        let mut clauses = clause_set.deterministic_clauses.clone();
        clauses.extend(clause_set.disjunctive_clauses.clone());
        let index = ClauseIndex::build(&clauses);
        // E25 layer 2: index the explicit disjunctive encoding so a union label
        // covering the same operands is not split twice. See
        // `covering_operand_sets` for the exact admission rule.
        let covering_disjunctions = covering_operand_sets(&clauses);

        // Soundness-first static fragment guard: if the seeded labels or the
        // clause set mention a class shape the engine does not decide
        // (cardinality restriction, ungrounded disjunctive clause), decline the
        // whole run *before* the loop so the factory falls back to the
        // traditional engine. The dynamic guard in `heads::add_class` covers
        // labels that only appear through existential fillers.
        let unsupported = super::support::scan_unsupported(&store, &clauses)
            .or_else(|| {
                // SWRL rules are outside the DL clause language the loop
                // saturates: safe builtin-free rules do compile to clauses, but
                // non-safe and builtin-carrying rules are *silently dropped* at
                // compilation, so the direct engine must decline any ontology
                // carrying a rule rather than answer as if it did not exist
                // (accepted but undecided). The product path declines the same
                // shape earlier, in the fragment pre-scan.
                ontology.axioms().iter().any(|ax| matches!(ax, Axiom::Rule(_))).then(|| {
                "unsupported fragment: SWRL rule axiom — the hypertableau engine saturates DL \
                 clauses only, so a rule cannot be decided by it"
                    .to_string()
            })
            })
            .or_else(|| {
                // A *told* `owl:topObjectProperty` / `owl:bottomObjectProperty`
                // edge is a role fact no unary-label or clause scan can see:
                // the product pre-scan declines any axiom mentioning these
                // roles, and the direct API must not answer confidently on the
                // same input. `bottom` relates no pair (a told bottom edge is a
                // real inconsistency the traditional fallback gets wrong — see
                // `m2c_constructs_tests::bottom_object_property_told_edge_is_wrong_repro`);
                // `top` relates every pair, which no clause set here enumerates.
                let mut role_facts: Vec<&str> = store.role_predicates().collect();
                role_facts.sort_unstable();
                role_facts
                    .iter()
                    .find(|p| super::support::mentions_top_or_bottom_role(p))
                    .map(|p| {
                        format!(
                            "unsupported fragment: stored role fact {p} — the hypertableau engine \
                             has no top/bottom role semantics (bottom relates no pair, top \
                             relates every pair), so the run is declined instead of answered"
                        )
                    })
            })
            .or_else(|| {
                // The data twins: a told `owl:bottomDataProperty` value is a
                // real inconsistency (it relates no value) and neither guard
                // saw data facts before this scan.
                let mut data_facts: Vec<&str> = store.data_predicates().collect();
                data_facts.sort_unstable();
                data_facts
                    .iter()
                    .find(|p| super::support::mentions_top_or_bottom_data_role(p))
                    .map(|p| {
                        format!(
                            "unsupported fragment: stored data fact {p} — the hypertableau engine \
                             has no top/bottom data-property semantics (bottomDataProperty \
                             relates no value), so the run is declined instead of answered"
                        )
                    })
            });

        let mut engine = Self {
            config,
            tableau,
            store,
            class_iris,
            role_display,
            ranges,
            generator,
            unsatisfiable_classes,
            covering_disjunctions,
            blocking,
            stats: HyperStats::default(),
            expanded: HashSet::new(),
            pending_clash: None,
            clauses,
            index,
            fired: HashSet::new(),
            bucket_cursor: 0,
            branch_stack: Vec::new(),
            pending_unions: Vec::new(),
            pending_union_set: HashSet::new(),
            trail: Trail::inactive(),
            #[cfg(debug_assertions)]
            debug_dual_run_checks: 0,
            #[cfg(debug_assertions)]
            debug_choice_points: 0,
            clash: None,
            unsupported,
            total_activations: 0,
            next_decision_id: 0,
            current_decision: None,
            current_prov: 0,
            clash_conflict: None,
            #[cfg(debug_assertions)]
            debug_conflicts_collected: 0,
            #[cfg(debug_assertions)]
            debug_backjumps: 0,
            #[cfg(debug_assertions)]
            committed_decisions: HashSet::new(),
            memory_guard: MemoryGuard::from_max_memory_mb(None),
            started: Instant::now(),
        };

        // Seeded clashes recorded by the traditional axiom processing
        // (`SameIndividual` vs `DifferentIndividuals`, ill-typed literals).
        if engine.tableau.clash_detector().has_clashes() {
            engine.clash = Some("clash recorded during ABox seeding".to_string());
        }
        // Seeded facts that already contradict: `owl:Nothing` membership or a
        // `C ∧ ¬C` pair on one node (both are also present as labels, which
        // the traditional engine detects in `detect_clashes`).
        if engine.clash.is_none()
            && let Some(reason) = seeding::seed_fact_clash(&engine.store)
        {
            engine.clash = Some(reason);
        }
        // Seeded data facts outside a declared range. F26: an unknown range
        // (`Err`) records a decline (`engine.unsupported` → `HyperResult::Unknown`
        // → factory fallback) instead of being read as "in range".
        if engine.clash.is_none() {
            match seeding::store_range_violation(
                &engine.tableau.datatype_validator,
                &engine.ranges,
                &engine.store,
            ) {
                Ok(Some(reason)) => engine.clash = Some(reason),
                Ok(None) => {}
                Err(e) => {
                    engine.unsupported = Some(format!(
                        "unknown data range while checking a seeded data fact: {e}"
                    ));
                }
            }
        }

        // A seeded *single-nominal* label `{x}` on a node that is not `x`'s
        // own node is a forced identification (`ClassAssertion(ObjectOneOf(x),
        // c)` means `c ≡ x`). Seeded labels never pass through
        // `heads::add_class`, so without this pass the merge — and the
        // `DifferentIndividuals` clash it can raise — would be bypassed and
        // the engine would answer `Satisfiable` on an inconsistent
        // ontology (accepted but undecided). Skipped when the fragment guard
        // already declined the run.
        if engine.clash.is_none() && engine.unsupported.is_none() {
            // `merge_nodes` asserts the §11.4 checkpoint invariant
            // (`pending_queue ≡ ∅`). The queue accumulated by
            // `load_ontology` is dropped anyway at the end of `new` (the hyper
            // loop never drains it), so clear it before the first merge.
            engine.tableau.pending_queue_mut().clear();
            heads::apply_seeded_nominal_merges(&mut engine)?;
        }
        // Initial pseudo-label expansion for seeded structural labels
        // (`ClassAssertion(∃R.C, a)` and friends). Skipped when the fragment
        // guard already declined the run.
        if engine.clash.is_none() && engine.unsupported.is_none() {
            let structural: Vec<(NodeId, String)> = engine
                .store
                .class_facts()
                .filter(|(_, pred)| super::clause_index::is_structural_predicate(pred))
                .map(|(node, pred)| (node, pred.to_string()))
                .collect();
            for (node, pred) in structural {
                heads::expand_label(&mut engine, node, &pred)?;
                if let Some(clash) = engine.pending_clash.take() {
                    engine.clash = Some(clash);
                    break;
                }
            }
        }

        // Seed the top-level union-split queue from every `⊔` label already in
        // the store. A ground union fact (`ClassAssertion(ObjectUnionOf(…), a)`
        // is seeded as a unary pseudo-atom by the clause layer) never reaches
        // `heads::add_class`, so it must be queued here; labels derived during
        // the run are queued by `heads::add_class`.
        if engine.clash.is_none() && engine.unsupported.is_none() {
            let mut unions: Vec<(NodeId, String)> = engine
                .store
                .class_facts()
                .filter(|(_, predicate)| super::support::split_union(predicate).is_some())
                .map(|(node, predicate)| (node, predicate.to_string()))
                .collect();
            // The store iterates a `HashSet`; sort for run-to-run determinism.
            unions.sort();
            for (node, predicate) in unions {
                engine.queue_union_split(node, &predicate);
            }
        }
        // The hyper loop drives expansion itself and never drains the
        // traditional completion-rule `pending_queue`; ABox seeding (and
        // hyper-side merging) push onto it, so drop the accumulated work here
        // to keep the shared `Tableau` from carrying an unread, growing queue.
        // `heads::merge_nodes` clears it again after every hyper merge.
        engine.tableau.pending_queue_mut().clear();

        Ok(engine)
    }

    /// Check consistency of `ontology` with the M1 hypertableau engine.
    pub fn check_consistency(ontology: &Ontology) -> Result<HyperResult> {
        Self::check_consistency_with(ontology, HyperConfig::default())
    }

    /// [`Self::check_consistency`] with an explicit budget/fragment config.
    pub fn check_consistency_with(ontology: &Ontology, config: HyperConfig) -> Result<HyperResult> {
        Self::new(ontology, config)?.run()
    }

    /// [`Self::check_consistency_with`] with the reasoner's
    /// `reasoning.max_memory_mb` RSS guard installed (the factory runner path).
    ///
    /// The direct engine API stays unlimited (no guard); only the product path
    /// enforces the configured cap, matching the traditional executor.
    pub(crate) fn check_consistency_with_memory(
        ontology: &Ontology,
        config: HyperConfig,
        max_memory_mb: Option<u64>,
    ) -> Result<HyperResult> {
        let mut engine = Self::new(ontology, config)?;
        engine.memory_guard = MemoryGuard::from_max_memory_mb(max_memory_mb);
        engine.run()
    }

    /// Namespace for fresh query witnesses (`wiki backend/oxidowl-hypertableau-design` §14.1.3).
    /// Deliberately the same out-of-the-way namespace the A7 entailment
    /// reductions use, with its own counter: a witness is never a real
    /// individual, and its IRI cannot collide with an ontology individual.
    const QUERY_WITNESS_NS: &'static str = "http://www.oxidowl.org/a7/witness#";

    /// A fresh named witness individual for a query satisfiability probe.
    fn fresh_query_witness() -> Individual {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        Individual::named(IRI::new(&format!("{}{n}", Self::QUERY_WITNESS_NS)))
    }

    /// Seed a **fresh nominal witness** carrying `labels` (§14.1.3).
    ///
    /// The Root node is deliberately never used: `seeding` excludes Root labels
    /// from the fact store and the guard/clash checks read the store, so a
    /// Root-labelled query would silently answer `Satisfiable` for every pair.
    /// A nominal node is never blockable, so the witness label set cannot be
    /// hidden by an `ABox` node either. Labels are rendered with the seeding
    /// generator's prefix map and inserted through [`heads::add_class`], so
    /// they take the same expansion/clash/union path as every derived label.
    pub fn seed_query_witness(&mut self, labels: &[ClassExpression]) -> Result<NodeId> {
        let witness = Self::fresh_query_witness();
        self.seed_nominal_labels(&witness, labels)
    }

    /// Seed `labels` on the nominal node of an **existing** individual
    /// (the `a ∈ C` / `¬C` reduction, §14.4).
    pub(crate) fn seed_nominal_labels(
        &mut self,
        individual: &Individual,
        labels: &[ClassExpression],
    ) -> Result<NodeId> {
        let node = self.tableau.get_or_create_nominal_node(individual)?;
        self.store.ensure_node(node);
        self.store.register_individual(individual.to_string(), node);

        for label in labels {
            let predicate = self.generator.class_expression_to_simple_string(label);
            // The static fragment guard ran in `new()` before the witness
            // existed; re-check the witness label so an unsupported query shape
            // declines (`Unknown`) instead of being silently inert.
            if let Some(base) = predicate.strip_prefix('¬')
                && !super::support::is_bare_class_predicate(base)
            {
                // `expand_label` only evaluates positive composite labels: a
                // negated intersection/restriction would be stored inert and
                // could silently answer `No`. Soundness first — decline it.
                self.unsupported.get_or_insert(format!(
                    "unsupported query witness complement ({predicate}) — only a negated \
                     plain class label is decided"
                ));
                break;
            }
            if let Some(reason) = super::support::unsupported_class_predicate(&predicate) {
                self.unsupported.get_or_insert(reason);
                break;
            }
            if let Some(clash) = heads::add_class(self, node, &predicate)? {
                self.clash.get_or_insert(clash);
                break;
            }
            if let Some(clash) = self.pending_clash.take() {
                self.clash.get_or_insert(clash);
                break;
            }
        }

        // The hyper loop drives expansion itself; drop the traditional queue
        // exactly like `new()` does after seeding.
        self.tableau.pending_queue_mut().clear();
        Ok(node)
    }

    /// Thin satisfiability entry point for the M3 oracle: fresh nominal
    /// witness carrying `labels`, then saturate.
    pub fn satisfiable_of(
        ontology: &Ontology,
        labels: &[ClassExpression],
        config: HyperConfig,
    ) -> Result<HyperResult> {
        let mut engine = Self::new(ontology, config)?;
        engine.seed_query_witness(labels)?;
        engine.run()
    }

    /// [`Self::satisfiable_of`] with the labels asserted on an existing
    /// individual's nominal node (instance reduction).
    pub fn satisfiable_of_individual(
        ontology: &Ontology,
        individual: &Individual,
        labels: &[ClassExpression],
        config: HyperConfig,
    ) -> Result<HyperResult> {
        let mut engine = Self::new(ontology, config)?;
        engine.seed_nominal_labels(individual, labels)?;
        engine.run()
    }

    /// Design §11.4 checkpoint invariants, **debug only** and side-effect free.
    ///
    /// Called wherever a `BranchPoint` is created: `branching::push_branch` and
    /// the `branching::backtrack` re-push (which builds `BranchPoint`
    /// directly). The snapshot path still captures `clash`/`pending_clash`/
    /// `pending_queue`; these asserts state the §11.1/§11.4 claim that both are
    /// `None` / the queue is empty at a checkpoint, so a violation fails loudly
    /// instead of silently producing an unrestorable snapshot.
    pub(crate) fn debug_assert_checkpoint_invariants(&self) {
        debug_assert!(self.clash.is_none(), "§11.4: clash is set at a checkpoint");
        debug_assert!(
            self.pending_clash.is_none(),
            "§11.4: pending_clash is set at a checkpoint"
        );
        debug_assert!(
            self.tableau.pending_queue().is_empty(),
            "§11.4: pending_queue is not empty at a checkpoint"
        );
        debug_assert!(
            !self.tableau.clash_detector().has_clashes(),
            "§11.4: clash_detector is not empty at a checkpoint"
        );
    }

    /// Run the hyperresolution loop to saturation (or clash / budget).
    pub fn run(mut self) -> Result<HyperResult> {
        self.run_in_place()
    }

    /// [`Self::run`] over a borrow. The public API keeps consuming `self`; the
    /// debug-only test bridge uses this form so it can read instrumented
    /// counters (e.g. `debug_dual_run_checks`) after the loop finishes.
    pub(crate) fn run_in_place(&mut self) -> Result<HyperResult> {
        if self.clash.is_some() {
            self.tableau.state = TableauState::Unsatisfiable;
            return Ok(HyperResult::Unsatisfiable);
        }
        if let Some(reason) = self.unsupported.take() {
            return Ok(HyperResult::Unknown(reason));
        }

        'outer: loop {
            self.memory_guard.check()?;
            if self.clash.is_some() {
                if let Some(result) = self.resolve_clash()? {
                    return Ok(result);
                }
                continue 'outer;
            }
            if let Some(reason) = self.budget_reason() {
                return Ok(HyperResult::Unknown(reason));
            }

            let mut progressed = false;

            // ── Top-level union split pre-pass (M2b) ──────────────────────
            // Splitting a `⊔` label is a *top-level* activity by design: a
            // `BranchPoint` pushed while a clause head is being applied would
            // restore to a state where the remaining conjunctive head atoms
            // were never applied, and `backtrack` only re-applies the
            // alternative — those atoms would be silently lost.
            if self.process_pending_unions()? {
                progressed = true;
            }
            if self.clash.is_some() {
                if let Some(result) = self.resolve_clash()? {
                    return Ok(result);
                }
                continue 'outer;
            }
            if let Some(reason) = self.unsupported.clone() {
                return Ok(HyperResult::Unknown(reason));
            }
            if let Some(reason) = self.budget_reason() {
                return Ok(HyperResult::Unknown(reason));
            }

            let buckets = self.index.bucket_count();
            let start = self.bucket_cursor;
            for offset in 0..buckets {
                let bucket = (start + offset) % buckets.max(1);
                let (trigger, positions) = self.index.bucket(bucket);
                if trigger != ALWAYS_TRIGGER && !self.store.has_predicate(trigger) {
                    continue;
                }
                let positions = positions.to_vec();
                for pos in positions {
                    if self.process_clause(pos)? {
                        progressed = true;
                    }
                    if self.clash.is_some() {
                        if let Some(result) = self.resolve_clash()? {
                            return Ok(result);
                        }
                        continue 'outer;
                    }
                    if let Some(reason) = self.unsupported.clone() {
                        return Ok(HyperResult::Unknown(reason));
                    }
                    if let Some(reason) = self.budget_reason() {
                        return Ok(HyperResult::Unknown(reason));
                    }
                }
            }
            let next_cursor = (start + 1) % buckets.max(1);
            // A single-bucket sweep leaves the cursor unchanged; a no-op write
            // must not be journaled (an undo would then look like a change).
            if next_cursor != start {
                self.bucket_cursor = next_cursor;
                self.trail
                    .push(TrailRecord::BucketCursorMoved { old: start });
            }
            self.stats.sweeps += 1;

            if !progressed {
                // Body max-/exact-cardinality atoms are non-monotone: evaluate
                // them only at the fixpoint and branch over "head" versus
                // "falsify the body", exactly like the dual disjunction
                // `¬Card ∨ head` (§ E22 body-position decision).
                if self.process_body_cardinality_clauses()? {
                    continue 'outer;
                }
                if let Some(reason) = self.clash.take() {
                    self.clash = Some(reason);
                    continue 'outer;
                }
                if let Some(reason) = self.unsupported.clone() {
                    return Ok(HyperResult::Unknown(reason));
                }
                match self.check_cardinality_constraints()? {
                    FixpointCheck::Clean => break,
                    FixpointCheck::Clash(reason) => {
                        // A real violation (provably distinct successors, or
                        // `≤0` with a successor): let the normal clash path
                        // backtrack to the next disjunct, if any.
                        self.clash = Some(reason);
                    }
                    FixpointCheck::Unknown(reason) => {
                        return Ok(HyperResult::Unknown(reason));
                    }
                    FixpointCheck::Merged | FixpointCheck::Reexpanded | FixpointCheck::Branched => {
                        // A merge / witness re-expansion / dual choice was
                        // applied; the fixpoint is stale (successor count or
                        // labels changed, new clauses may activate), so
                        // re-saturate.
                    }
                }
            }
        }

        self.tableau.state = TableauState::Satisfiable;
        self.stats.activations = self.fired.len();
        let snapshot = model::snapshot_with_roles(&self.tableau, &self.role_display);
        Ok(HyperResult::Satisfiable(snapshot))
    }

    /// Consume a live clash: backtrack to the next disjunct when one exists,
    /// otherwise report the run unsatisfiable.
    ///
    /// Clears the clash *before* backtracking: `backtrack` does not read it,
    /// and on success it either leaves `clash`/`pending_clash` unset (an open
    /// branch) or writes the clash/unsupported outcome of the next
    /// alternative. Returning `Ok(None)` means "continue the outer loop".
    fn resolve_clash(&mut self) -> Result<Option<HyperResult>> {
        // E25 §13.9.3: consume the conflict set collected at the clash site.
        let conflict = self.clash_conflict.take();
        #[cfg(debug_assertions)]
        if conflict.is_some() {
            self.debug_conflicts_collected += 1;
        }
        self.clash = None;
        self.pending_clash = None;

        // E25 Phase 3 conflict dispatch.
        //
        // * provably seed-level → immediate `Unsatisfiable`, zero backtracks;
        // * culprit == top → today's `backtrack`, byte-for-byte (compatibility
        //   clause keeping the chronological baseline fixtures green);
        // * culprit below the top → `backtrack_to(culprit)` (one undo, one
        //   re-apply);
        // * unattributable (`None`) → chronological `backtrack` (I-BJ4).
        let jumped = match &conflict {
            Some(ClashConflict::SeedLevel) => {
                self.tableau.state = TableauState::Unsatisfiable;
                return Ok(Some(HyperResult::Unsatisfiable));
            }
            Some(conflict) => match conflict.culprit() {
                Some(culprit) => {
                    let top = self.branch_stack.last().map(|point| point.id);
                    // I-BJ3 correction: a conflict may name a **committed**
                    // decision whose last alternative is applied (the point is
                    // no longer on the stack, but its branch is live). There is
                    // nothing to backtrack to for that id, so degrade to
                    // chronological backtracking of the nearest open ancestor.
                    let culprit_open = self.branch_stack.iter().any(|point| point.id == culprit);
                    match top {
                        Some(top) if top != culprit && culprit_open => {
                            #[cfg(debug_assertions)]
                            {
                                self.debug_backjumps += 1;
                            }
                            super::branching::backtrack_to(self, culprit)?
                        }
                        _ => super::branching::backtrack(self)?,
                    }
                }
                None => super::branching::backtrack(self)?,
            },
            None => super::branching::backtrack(self)?,
        };
        if jumped {
            if let Some(reason) = self.unsupported.take() {
                return Ok(Some(HyperResult::Unknown(reason)));
            }
            self.tableau.state = TableauState::Unknown;
            return Ok(None);
        }
        self.tableau.state = TableauState::Unsatisfiable;
        Ok(Some(HyperResult::Unsatisfiable))
    }

    /// Record the E25 conflict set of the live clash from premise provenance
    /// maxima (`wiki backend/oxidowl-hypertableau-design` §13.9.3). `degraded` (unattributable
    /// premise) clears the set so the resolver falls back to chronological
    /// backtracking (I-BJ4).
    pub(crate) fn record_clash_conflict(&mut self, maxes: &[u32], degraded: bool) {
        self.clash_conflict = ClashConflict::from_maxes(maxes, degraded);
    }

    /// Whether `atom` is a disjunct the E25 filter may discard: a **single,
    /// bare class atom** whose predicate is in [`Self::unsatisfiable_classes`].
    ///
    /// Equality atoms (arity 0), role/data atoms (arity ≥ 2) and complex
    /// expressions (`∃…`, `∀…`, `(… ⊓ …)`, nested unions, nominals) are never
    /// filtered, even if their predicate string happened to collide with the
    /// set.
    ///
    /// The atom's `is_positive` flag is deliberately **not** consulted: the
    /// clause layer writes head-position class atoms with the `not(...)`
    /// display convention (see `seeding.rs`), and [`super::heads::apply_atom`]
    /// asserts the predicate regardless of the flag. Filtering therefore has
    /// to follow the applied semantics, not the display sign. Discarding a
    /// provably empty class disjunct is sound because an empty class can never
    /// satisfy the branch.
    fn is_provably_unsatisfiable_disjunct(&self, atom: &crate::dl_clauses::DLAtom) -> bool {
        atom.arguments.len() == 1
            && self.unsatisfiable_classes.contains(&atom.predicate)
            && super::support::is_bare_class_predicate(&atom.predicate)
    }

    /// Queue a `⊔` label for the next top-level split (dedup on
    /// `(representative node, predicate)`; queued from `heads::add_class` and
    /// from the seeded-label scan in [`Self::new`]).
    ///
    /// **E25 layer 2 — encoding dedup.** An n-ary union (`n >= 3`, or a
    /// complex-operand union in subclass/equivalence position) is compiled to
    /// *two* equivalent decisions: a guarded explicit disjunctive clause and a
    /// `⊔` label. When the clause is present — it has a non-empty body, so it is
    /// grounded and branchable — the label must not create a second choice
    /// point. Suppression is a pure read of the construction-time
    /// [`Self::covering_disjunctions`] index: nothing is queued, so **no
    /// `PendingUnionQueued` record is written**, and the index itself is
    /// immutable (built from the static clause set, never mutated), so
    /// backtracking restores exactly as before. Suppression also requires the
    /// covering clause's guard class on the same node, so an `ABox`
    /// `ClassAssertion(ObjectUnionOf(…))` label (no guard) and a binary union
    /// (no explicit clause) keep the label path, as do empty-bodied
    /// disjunctive clauses (never indexed).
    pub(crate) fn queue_union_split(&mut self, node: NodeId, predicate: &str) {
        if let Some(operands) = super::support::split_union(predicate) {
            let canonical = canonical_operand_set(operands.iter().map(String::as_str));
            let node = self.store.rep(node);
            if let Some(guards) = self.covering_disjunctions.get(&canonical)
                && guards
                    .iter()
                    .any(|guard| self.store.node_has_class(node, guard))
            {
                return;
            }
        }
        let key = (self.store.rep(node), predicate.to_string());
        if self.pending_union_set.insert(key.clone()) {
            self.pending_unions.push(key.clone());
            // Inactive before the first checkpoint (seeding/structural pass) →
            // `push` drops the record; no queue entry existed to undo anyway.
            self.trail.push(TrailRecord::PendingUnionQueued { key });
        }
    }

    /// Split queued `⊔` labels, one choice point each, applying the first
    /// alternative. Returns whether any split fired.
    ///
    /// **Design choice (B), dedicated top-level pre-pass.** Option (A) —
    /// emitting synthetic ground disjunctive clauses only while seeding — is
    /// insufficient: `A ⊑ B ⊔ C` derives the pseudo-atom `(B ⊔ C)` on a node
    /// *during the run*, long after seeding, so a seeding-only pass would miss
    /// every derived union. Queueing from `heads::add_class` (plus the
    /// seeded-label scan in [`Self::new`]) and splitting here covers seeded and
    /// derived labels with the same verified machinery.
    ///
    /// This is the **only** site that turns a union label into a choice point
    /// (never `apply_head*`/`add_class`). Each split is deduplicated by
    /// `union:<predicate>@n<node>` in [`Self::fired`], which is snapshot
    /// state: a rewind past the split re-queues the label (the pending list is
    /// snapshotted too), while a rewind to the split's own choice point keeps
    /// the fingerprint (see [`super::branching::backtrack`]) and does not
    /// re-split the same union on that branch.
    fn process_pending_unions(&mut self) -> Result<bool> {
        let mut progressed = false;
        while let Some((queued_node, predicate)) = self.pending_unions.pop() {
            self.pending_union_set
                .remove(&(queued_node, predicate.clone()));
            // §11.6 mark alignment: the pop record is written **before**
            // `push_branch`, so it sits below the split's own mark. A rewind to
            // the split's mark keeps the entry out; a rewind past it restores
            // the entry.
            self.trail.push(TrailRecord::PendingUnionPopped {
                key: (queued_node, predicate.clone()),
            });
            // A candidate may have been queued on a branch that was rewound
            // away; the store is the source of truth.
            let node = self.store.rep(queued_node);
            if !self.store.node_has_class(node, &predicate) {
                continue;
            }
            let fingerprint = format!("union:{predicate}@n{node}");
            if self.fired.contains(&fingerprint) {
                continue;
            }
            let Some(operands) = super::support::split_union(&predicate) else {
                continue;
            };
            // Default-deny: a union on a node the engine cannot name (an
            // existential witness filler such as `∃R.(C1 ⊔ C2)`) is not
            // silently ignored — the run declines so the factory falls back.
            if !self.store.has_individual(node) {
                self.unsupported = Some(format!(
                    "unsupported fragment: ObjectUnionOf label {predicate} on unnamed node {node} — cannot split a disjunction on an anonymous witness"
                ));
                return Ok(true);
            }

            // E25: drop operands that are provably empty named classes. Only
            // a bare class operand can be filtered; a complex operand
            // (`(B ⊓ C)`, `∃R.C`, a nested union, a nominal) is never in the
            // set and is also rejected by `is_bare_class_predicate`.
            let operands: Vec<String> = operands
                .into_iter()
                .filter(|operand| {
                    !(super::support::is_bare_class_predicate(operand)
                        && self.unsatisfiable_classes.contains(operand))
                })
                .collect();
            if operands.is_empty() {
                // Every operand is provably empty, so the union label — and
                // hence the node that carries it — is impossible. This is a
                // real clash, attributable to this activation (a disjunction
                // with no viable disjunct is false). It is sound: the filter
                // only removes classes that entail `owl:Nothing`.
                if self.fired.insert(fingerprint.clone()) {
                    self.trail.push(TrailRecord::FiredInserted { fingerprint });
                }
                self.total_activations += 1;
                let label_prov = self.store.class_prov(node, &predicate);
                self.record_clash_conflict(&[label_prov], false);
                self.clash = Some(format!(
                    "union {predicate} at node {node} has no satisfiable disjunct (every operand is provably empty)"
                ));
                return Ok(true);
            }

            // Synthetic ground clause over a single variable bound to `node`:
            // the ordinary `backtrack` path re-applies an alternative through
            // `heads::apply_head_atoms` exactly like a clause-driven choice
            // point, so no constant-name resolution is needed.
            let head: Vec<crate::dl_clauses::DLAtom> = operands
                .iter()
                .map(|operand| crate::dl_clauses::DLAtom::concept_assertion(operand, "X1"))
                .collect();
            let clause = DLClause::new(
                head.clone(),
                Vec::new(),
                format!("union:{predicate}@n{node}"),
            );
            let mut binding = matcher::Binding::new();
            binding.insert("X1".to_string(), matcher::Term::Node(node));
            let alternatives: Vec<Vec<crate::dl_clauses::DLAtom>> =
                head.iter().map(|atom| vec![atom.clone()]).collect();
            // The union label fact is the single premise of this split; its
            // provenance is the base cone of every operand derived below.
            let label_prov = self.store.class_prov(node, &predicate);
            // `split_union` guarantees ≥2 operands and the empty case is
            // handled above, so at least one alternative remains. A single
            // remaining alternative (E25 filtered the rest) is applied
            // directly by `push_branch` with **no** choice point, exactly like
            // a one-disjunct clause head.
            debug_assert!(
                !alternatives.is_empty(),
                "a split union must keep at least one disjunct"
            );

            let Some(first) = super::branching::push_branch(
                self,
                clause.clone(),
                binding.clone(),
                fingerprint.clone(),
                label_prov,
                alternatives,
            )?
            else {
                // Unreachable per the assertion above; see the comment there.
                continue;
            };
            if self.fired.insert(fingerprint.clone()) {
                self.trail.push(TrailRecord::FiredInserted { fingerprint });
            }
            self.total_activations += 1;
            progressed = true;
            match heads::apply_head_atoms(self, &clause, &binding, &first)? {
                HeadOutcome::Ok => {}
                HeadOutcome::Clash(reason) => {
                    self.clash = Some(reason);
                    return Ok(true);
                }
                HeadOutcome::Unsupported(reason) => {
                    self.unsupported = Some(reason);
                    return Ok(true);
                }
            }
            if let Some(clash) = self.pending_clash.take() {
                self.clash = Some(clash);
                return Ok(true);
            }
        }
        Ok(progressed)
    }

    /// Whether `clause` is a genuine **choice** clause (branch over its head
    /// atoms) rather than a conjunctive forward rule.
    ///
    /// Every multi-head clause in the clause set is a real disjunction: the
    /// only producer is `ObjectUnionOf`/`DisjointUnion` compilation
    /// (`compile_union_disjunctive_clauses`). The clause generator deliberately
    /// no longer runs an "absorption" pass that merged two forward consequences
    /// of the same body (`C ⊑ D`, `C ⊑ E`) into one two-head clause: that head
    /// is a *disjunction*, so branching over it dropped one consequence and
    /// made the hyper verdict depend on pairing/parity (B-MAJOR-2:
    /// `(A₁⊔B₁) ⊓ … ⊓ (Aₙ⊔Bₙ) ⊑ owl:Nothing` with every `Aᵢ` asserted reported
    /// `Satisfiable` for odd n). Forward consequences now stay one unit clause
    /// each, so a multi-head clause can be branched exactly like before.
    fn is_choice_clause(clause: &DLClause) -> bool {
        clause.head.len() > 1
    }

    /// Post-saturation cardinality check (E22 bounded increment, closed
    /// 2026-11-29).
    ///
    /// Runs only at the `!progressed` fixpoint, so all filler labels and role
    /// facts of the branch are final and no new work can be missed by the
    /// decision.
    ///
    /// * `≤0` (and the `≤` half of `=0`): any filler-successor is a clash.
    /// * `≤n`/`=n` (any `n`): `k ≤ n` is fine; `k > n` with provable `neq`
    ///   pairs is a clash; without them the equality-disjunction case is
    ///   **decided** by the pairwise merge search over the excess successors
    ///   (see [`Self::merge_successors_to_bound`], cap
    ///   `MAX_CARDINALITY_MERGE_SUCCESSORS` — above it the run declines with
    ///   an actionable reason).
    /// * `≥n`: merges can drop the live count below `n` after the one-shot
    ///   expansion; the fixpoint **re-expands**
    ///   ([`Self::reexpand_min_cardinality`]) and a repeat at the same count
    ///   becomes a genuine clash (a fresh witness forced equal by
    ///   functionality/inverse functionality/`HasKey`); blocked nodes are
    ///   discharged by their blocker.
    ///
    /// The only declines left here are the above-`MAX_CARDINALITY_BOUND`
    /// cap, a chain role (outside OWL 2 DL) and complex data ranges — every
    /// other cardinality shape is decided (see `hyper/mod.rs` §fragment).
    /// Whether `clause` contains a unary, non-equality body atom whose
    /// predicate is a cardinality restriction.
    fn clause_has_body_cardinality(clause: &DLClause) -> bool {
        clause.body.iter().any(|atom| {
            atom.arguments.len() == 1
                && !matcher::is_equality_atom(atom)
                && super::support::is_cardinality_shaped(&atom.predicate)
        })
    }

    /// Deferred evaluation of clauses with body cardinality atoms.
    ///
    /// A clause `Card(x) ∧ … → head` is logically `¬Card(x) ∨ ¬… ∨ head`. At a
    /// saturated fixpoint each cardinality atom has an exact live count, so:
    ///
    /// * if a cardinality atom is **false**, the body is false and the clause
    ///   imposes nothing on this branch;
    /// * if every cardinality atom is true, the clause is a disjunction: apply
    ///   the head, **or** falsify one body cardinality atom. The falsifying
    ///   label is the dual (`Ge(n)` → `Le(n−1)`, `Le(n)` → `Ge(n+1)`,
    ///   `Eq(n)` → `Le(n−1)` or `Ge(n+1)`) and is applied as a normal label,
    ///   so the next fixpoint expands/merges it exactly like a head label.
    ///
    /// The choice is a top-level `BranchPoint`, deduplicated by
    /// `body-card:<clause>:<binding>` in `fired`, so each activation is decided
    /// once per branch and chronological backtracking tries the other
    /// disjuncts. Returning `true` means a decision was applied and the loop
    /// must re-saturate.
    fn process_body_cardinality_clauses(&mut self) -> Result<bool> {
        let positions: Vec<usize> = self
            .clauses
            .iter()
            .enumerate()
            .filter(|(_, clause)| Self::clause_has_body_cardinality(clause))
            .map(|(pos, _)| pos)
            .collect();
        for pos in positions {
            let clause = self.clauses[pos].clone();
            let filtered = DLClause {
                head: clause.head.clone(),
                body: clause
                    .body
                    .iter()
                    .filter(|atom| {
                        !(atom.arguments.len() == 1
                            && !matcher::is_equality_atom(atom)
                            && super::support::is_cardinality_shaped(&atom.predicate))
                    })
                    .cloned()
                    .collect(),
                existential_head_vars: clause.existential_head_vars.clone(),
                variables: clause.variables.clone(),
                id: clause.id.clone(),
            };
            let bindings = matcher::match_clause(&filtered, &self.store);
            // A cardinality atom whose argument is not bound by the rest of
            // the body ranges over every node (the atom is a unary constraint).
            // Enumerate those groundings before evaluating the cardinality,
            // otherwise only the first satisfying node would ever fire.
            let mut expanded_bindings: Vec<matcher::Binding> = Vec::new();
            for binding in bindings {
                let mut partials = vec![binding];
                for atom in &clause.body {
                    if atom.arguments.len() != 1
                        || matcher::is_equality_atom(atom)
                        || !super::support::is_cardinality_shaped(&atom.predicate)
                    {
                        continue;
                    }
                    let arg = &atom.arguments[0];
                    if !matcher::is_variable(arg) || partials.iter().any(|b| b.contains_key(arg)) {
                        continue;
                    }
                    let mut next = Vec::new();
                    for partial in &partials {
                        for node in self.store.all_nodes() {
                            let mut grounding = partial.clone();
                            grounding.insert(arg.clone(), matcher::Term::Node(node));
                            next.push(grounding);
                        }
                    }
                    partials = next;
                }
                expanded_bindings.extend(partials);
            }
            for mut binding in expanded_bindings {
                // Evaluate every cardinality body atom against the live store.
                let mut held: Vec<(BodyCard, super::support::CardRequirement, NodeId)> = Vec::new();
                let mut body_false = false;
                for atom in &clause.body {
                    if atom.arguments.len() != 1
                        || matcher::is_equality_atom(atom)
                        || !super::support::is_cardinality_shaped(&atom.predicate)
                    {
                        continue;
                    }
                    let object_card = if super::support::is_data_cardinality_shaped(&atom.predicate)
                    {
                        None
                    } else {
                        super::support::parse_object_cardinality(&atom.predicate, Some(&self.store))
                    };
                    let data_card = if object_card.is_none() {
                        super::support::parse_data_cardinality(&atom.predicate)
                    } else {
                        None
                    };
                    let (card, requirement) = if let Some(card) = object_card {
                        let requirement = card.requirement();
                        (BodyCard::Object(card), requirement)
                    } else if let Some(card) = data_card {
                        let requirement = card.requirement();
                        (BodyCard::Data(card), requirement)
                    } else {
                        self.unsupported.get_or_insert(
                            if super::support::is_data_cardinality_shaped(&atom.predicate) {
                                super::support::data_cardinality_reason(&atom.predicate)
                            } else {
                                super::support::cardinality_reason(&atom.predicate)
                            },
                        );
                        return Ok(false);
                    };
                    let Some(node) =
                        Self::resolve_bound_node(&self.store, &binding, &atom.arguments[0])
                    else {
                        // Ungrounded cardinality variable: try every node.
                        let candidates = self.store.all_nodes();
                        let mut matched = None;
                        for candidate in &candidates {
                            if self.body_card_holds(&self.store, *candidate, &card) {
                                let mut probe = binding.clone();
                                probe.insert(
                                    atom.arguments[0].clone(),
                                    matcher::Term::Node(*candidate),
                                );
                                matched = Some((candidate, probe));
                                break;
                            }
                        }
                        let Some((candidate, probe)) = matched else {
                            body_false = true;
                            break;
                        };
                        binding = probe;
                        held.push((card, requirement, *candidate));
                        continue;
                    };
                    if !self.body_card_holds(&self.store, node, &card) {
                        body_false = true;
                        break;
                    }
                    held.push((card, requirement, node));
                }
                if body_false || held.is_empty() {
                    continue;
                }
                let fingerprint = format!(
                    "body-card:{}:{}",
                    clause.id,
                    matcher::fingerprint(&clause.id, &binding)
                );
                if self.fired.contains(&fingerprint) {
                    continue;
                }
                // Empty head with a satisfied body is a constraint clash.
                if clause.head.is_empty() {
                    self.fired.insert(fingerprint.clone());
                    self.trail.push(TrailRecord::FiredInserted { fingerprint });
                    self.clash = Some(format!(
                        "constraint clause {} with a satisfied cardinality body",
                        clause.id
                    ));
                    return Ok(true);
                }
                let mut alternatives: Vec<Vec<crate::dl_clauses::DLAtom>> =
                    vec![clause.head.clone()];
                let mut violation_vars: Vec<(String, NodeId)> = Vec::new();
                for (index, (card, requirement, node)) in held.iter().enumerate() {
                    let mut labels: Vec<String> = Vec::new();
                    let (role, filler) = match card {
                        BodyCard::Object(card) => (card.role.as_str(), card.filler.as_str()),
                        BodyCard::Data(card) => (card.property.as_str(), card.range.as_str()),
                    };
                    let render = |op, n| match card {
                        BodyCard::Object(_) => {
                            super::support::ObjectCardinality::render(op, n, role, filler)
                        }
                        BodyCard::Data(_) => {
                            super::support::DataCardinality::render(op, n, role, filler)
                        }
                    };
                    match requirement {
                        super::support::CardRequirement::Ge(n) => {
                            if *n > 0 {
                                labels.push(render(super::support::CardinalityOp::Le, n - 1));
                            }
                        }
                        super::support::CardRequirement::Le(n) => {
                            labels.push(render(
                                super::support::CardinalityOp::Ge,
                                n.saturating_add(1),
                            ));
                        }
                        super::support::CardRequirement::Eq(n) => {
                            if *n > 0 {
                                labels.push(render(super::support::CardinalityOp::Le, n - 1));
                            }
                            labels.push(render(
                                super::support::CardinalityOp::Ge,
                                n.saturating_add(1),
                            ));
                        }
                        super::support::CardRequirement::NotEq(n) => {
                            labels.push(render(super::support::CardinalityOp::Eq, *n));
                        }
                        super::support::CardRequirement::False => {}
                    }
                    for label in labels {
                        let var = format!("Xcard{index}");
                        violation_vars.push((var.clone(), *node));
                        alternatives.push(vec![crate::dl_clauses::DLAtom::concept_assertion(
                            &label, &var,
                        )]);
                    }
                }
                if alternatives.len() == 1 {
                    // No falsifying alternative: the head is the only disjunct.
                    if self.fired.insert(fingerprint.clone()) {
                        self.trail.push(TrailRecord::FiredInserted { fingerprint });
                    }
                    self.total_activations += 1;
                    // A body-cardinality premise is the equality/`neq` fallback
                    // (`wiki backend/oxidowl-hypertableau-design` §13.9.2): its derived facts carry
                    // the unattributable sentinel, so conflicts stay
                    // chronological.
                    self.current_decision = None;
                    self.current_prov = super::fact_store::PROVENANCE_TOP;
                    match heads::apply_head(self, &clause, &binding)? {
                        HeadOutcome::Ok => {}
                        HeadOutcome::Clash(reason) => {
                            self.clash = Some(reason);
                        }
                        HeadOutcome::Unsupported(reason) => {
                            self.unsupported = Some(reason);
                        }
                    }
                    return Ok(true);
                }
                for (var, node) in &violation_vars {
                    binding.insert(var.clone(), matcher::Term::Node(*node));
                }
                let Some(first) = super::branching::push_branch(
                    self,
                    clause.clone(),
                    binding.clone(),
                    fingerprint.clone(),
                    super::fact_store::PROVENANCE_TOP,
                    alternatives,
                )?
                else {
                    continue;
                };
                if self.fired.insert(fingerprint.clone()) {
                    self.trail.push(TrailRecord::FiredInserted { fingerprint });
                }
                self.total_activations += 1;
                match heads::apply_head_atoms(self, &clause, &binding, &first)? {
                    HeadOutcome::Ok => {}
                    HeadOutcome::Clash(reason) => {
                        self.clash = Some(reason);
                    }
                    HeadOutcome::Unsupported(reason) => {
                        self.unsupported = Some(reason);
                    }
                }
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Resolve the single argument of a cardinality body atom to a node, when
    /// it is bound by the rest of the body (or a ground individual).
    fn resolve_bound_node(
        store: &GroundFactStore,
        binding: &matcher::Binding,
        arg: &str,
    ) -> Option<NodeId> {
        match binding.get(arg) {
            Some(matcher::Term::Node(node)) => Some(*node),
            Some(matcher::Term::Value(_)) => None,
            None => store.individual(arg),
        }
    }

    /// Whether `node` satisfies a body cardinality atom (object or data).
    fn body_card_holds(&self, store: &GroundFactStore, node: NodeId, card: &BodyCard) -> bool {
        let (count, requirement) = match card {
            BodyCard::Object(card) => {
                let Some(successors) =
                    matcher::cardinality_successors(store, node, &card.role, &card.filler)
                else {
                    return false;
                };
                (successors.len(), card.requirement())
            }
            BodyCard::Data(card) => {
                let Some(values) = self.data_cardinality_values(node, card) else {
                    return false;
                };
                (values.len(), card.requirement())
            }
        };
        match requirement {
            super::support::CardRequirement::False => false,
            super::support::CardRequirement::Ge(n) => count >= n as usize,
            super::support::CardRequirement::Le(n) => count <= n as usize,
            super::support::CardRequirement::Eq(n) => count == n as usize,
            super::support::CardRequirement::NotEq(n) => count != n as usize,
        }
    }

    /// Expand the prefix form of a datatype/role/individual name to a full IRI.
    fn expand_prefixed(&self, name: &str) -> String {
        if name.contains("://") || name.starts_with("urn:") || name.starts_with("http:") {
            return name.to_string();
        }
        if let Some((prefix, local)) = name.split_once(':')
            && let Some(namespace) = self.generator.prefixes.get(prefix)
        {
            return format!("{namespace}{local}");
        }
        name.to_string()
    }

    /// Reconstruct the simple `DataRange` of a data-cardinality label.
    ///
    /// Only a plain datatype is counted; complex data ranges (intersections,
    /// unions, complements, facet restrictions) would need the full datatype
    /// satisfiability procedure inside the counting loop and decline.
    fn data_cardinality_range(&self, range: &str) -> Option<DataRange> {
        if range.starts_with('(')
            || range.contains('⊓')
            || range.contains('⊔')
            || range.starts_with('¬')
            || range.contains("[restrictions]")
            || range.starts_with('{')
        {
            return None;
        }
        let full = self.expand_prefixed(range);
        Some(DataRange::Datatype(IRI::new(&full)))
    }

    /// The distinct live data values of `node` under `card.property` that lie
    /// in `card.range` (value-space equality, mirroring `literal_values_equal`).
    ///
    /// Returns `None` when the range cannot be counted — a complex data range
    /// **or** an unknown datatype IRI/facet (`Err` from the shared validator,
    /// F26): an unknown range must not be read as "every value is in it", so
    /// the callers decline exactly as they do for a complex range.
    fn data_cardinality_values(
        &self,
        node: NodeId,
        card: &super::support::DataCardinality,
    ) -> Option<Vec<Literal>> {
        let range = self.data_cardinality_range(&card.range)?;
        let node = self.store.rep(node);
        let mut values: Vec<Literal> = Vec::new();
        for (from, literal) in self.store.data_tuples(&card.property) {
            if self.store.rep(*from) != node {
                continue;
            }
            let in_range = if literal.datatype.is_none() {
                // The clause layer strips tags (see `data_range_satisfied`).
                true
            } else {
                match self
                    .tableau
                    .datatype_validator
                    .literal_satisfies_data_range(literal, &range)
                {
                    Ok(in_range) => in_range,
                    // F26: unknown range → cannot count → `None` → decline.
                    Err(_) => return None,
                }
            };
            if !in_range {
                continue;
            }
            if values.iter().any(|seen| {
                crate::core::reasoner::datatype_validation::DatatypeValidator::literal_values_equal(
                    seen, literal,
                )
            }) {
                continue;
            }
            values.push(literal.clone());
        }
        Some(values)
    }

    /// Re-expand a data `≥n` at the fixpoint, with the same count-progress
    /// marker as the object path: a second attempt at the same count means the
    /// datatype cannot supply a genuinely new value, so the branch clashes.
    fn reexpand_data_cardinality(
        &mut self,
        node: NodeId,
        predicate: &str,
        card: &super::support::DataCardinality,
        required: u32,
    ) -> Result<FixpointCheck> {
        let before = self
            .data_cardinality_values(node, card)
            .map_or(0, |values| values.len());
        let fingerprint = format!("data-reexp:{predicate}@n{node}:k{before}");
        if self.fired.contains(&fingerprint) {
            return Ok(FixpointCheck::Clash(format!(
                "data cardinality {predicate} at node {node} is violated: a re-expansion at {before} value(s) did not reach {required}"
            )));
        }
        if self.fired.insert(fingerprint.clone()) {
            self.trail.push(TrailRecord::FiredInserted { fingerprint });
        }
        let Some(range) = self.data_cardinality_range(&card.range) else {
            return Ok(FixpointCheck::Unknown(format!(
                "unsupported fragment: data cardinality {predicate} at node {node} — complex data range {} cannot be counted",
                card.range
            )));
        };
        let existing = self.data_cardinality_values(node, card).unwrap_or_default();
        let mut used: std::collections::HashSet<Literal> = existing.iter().cloned().collect();
        let needed = required as usize - existing.len();
        let mut seed = 0usize;
        for iteration in 0..needed {
            if iteration.is_multiple_of(256)
                && let Some(reason) = self.cardinality_expansion_budget_reason()
            {
                self.unsupported = Some(reason);
                return Ok(FixpointCheck::Unknown(
                    self.unsupported.clone().unwrap_or_default(),
                ));
            }
            match self
                .tableau
                .datatype_validator
                .generate_distinct_literal_for_range(&range, seed, &used)
            {
                crate::core::reasoner::datatype_validation::RangeValue::Value(literal) => {
                    heads::add_data(self, node, &card.property, &literal)?;
                    used.insert(literal);
                    seed += 1;
                }
                crate::core::reasoner::datatype_validation::RangeValue::Witness => {
                    let literal = Literal::new(format!("__e22_data_witness_{node}_{seed}"));
                    heads::add_data(self, node, &card.property, &literal)?;
                    used.insert(literal);
                    seed += 1;
                }
                crate::core::reasoner::datatype_validation::RangeValue::Empty => {
                    return Ok(FixpointCheck::Clash(format!(
                        "data cardinality {predicate} at node {node} violated: the datatype range {} cannot supply {required} distinct data value(s)",
                        card.range
                    )));
                }
            }
        }
        if let Some(clash) = self.pending_clash.take() {
            return Ok(FixpointCheck::Clash(clash));
        }
        let after = self
            .data_cardinality_values(node, card)
            .map_or(0, |values| values.len());
        if after > before {
            Ok(FixpointCheck::Reexpanded)
        } else {
            Ok(FixpointCheck::Clash(format!(
                "data cardinality {predicate} at node {node} is violated: no new distinct data value could be added"
            )))
        }
    }

    /// Branch `¬=n` for a data cardinality: `≥d(n+1) ∨ ≤d(n−1)`.
    fn branch_not_exact_data(
        &mut self,
        node: NodeId,
        predicate: &str,
        card: &super::support::DataCardinality,
        n: u32,
    ) -> Result<FixpointCheck> {
        let fingerprint = format!("data-not-eq:{predicate}@n{node}:k{n}");
        if self.fired.contains(&fingerprint) {
            return Ok(FixpointCheck::Clash(format!(
                "data cardinality {predicate} at node {node} violated: the ¬=n choice was already applied and the value count returned to {n}"
            )));
        }
        let mut alternatives: Vec<Vec<crate::dl_clauses::DLAtom>> = Vec::new();
        let ge_label = super::support::DataCardinality::render(
            super::support::CardinalityOp::Ge,
            n.saturating_add(1),
            &card.property,
            &card.range,
        );
        alternatives.push(vec![crate::dl_clauses::DLAtom::concept_assertion(
            &ge_label, "X1",
        )]);
        if n > 0 {
            let le_label = super::support::DataCardinality::render(
                super::support::CardinalityOp::Le,
                n - 1,
                &card.property,
                &card.range,
            );
            alternatives.push(vec![crate::dl_clauses::DLAtom::concept_assertion(
                &le_label, "X1",
            )]);
        }
        let clause = DLClause::new(
            alternatives.iter().flatten().cloned().collect(),
            Vec::new(),
            format!("data-not-eq:{predicate}@n{node}"),
        );
        let mut binding = matcher::Binding::new();
        binding.insert("X1".to_string(), matcher::Term::Node(node));
        let Some(first) = super::branching::push_branch(
            self,
            clause.clone(),
            binding.clone(),
            fingerprint.clone(),
            super::fact_store::PROVENANCE_TOP,
            alternatives,
        )?
        else {
            return Ok(FixpointCheck::Unknown(format!(
                "unsupported fragment: data cardinality {predicate} at node {node} — ¬=n has no dual alternative"
            )));
        };
        if self.fired.insert(fingerprint.clone()) {
            self.trail.push(TrailRecord::FiredInserted { fingerprint });
        }
        self.total_activations += 1;
        match heads::apply_head_atoms(self, &clause, &binding, &first)? {
            HeadOutcome::Ok => {}
            HeadOutcome::Clash(reason) => return Ok(FixpointCheck::Clash(reason)),
            HeadOutcome::Unsupported(reason) => return Ok(FixpointCheck::Unknown(reason)),
        }
        if let Some(clash) = self.pending_clash.take() {
            return Ok(FixpointCheck::Clash(clash));
        }
        Ok(FixpointCheck::Branched)
    }

    fn check_cardinality_constraints(&mut self) -> Result<FixpointCheck> {
        // ── Data cardinalities (E22 item vii) ──────────────────────────────
        let mut data_constraints: Vec<(NodeId, String)> = self
            .store
            .class_facts()
            .filter_map(|(node, predicate)| {
                super::support::parse_data_cardinality(predicate)?;
                Some((self.store.rep(node), predicate.to_string()))
            })
            .collect();
        data_constraints.sort();
        data_constraints.dedup();
        for (node, predicate) in data_constraints {
            let Some(card) = super::support::parse_data_cardinality(&predicate) else {
                return Ok(FixpointCheck::Unknown(
                    super::support::data_cardinality_reason(&predicate),
                ));
            };
            if self.node_is_blocked(node) {
                continue;
            }
            let requirement = card.requirement();
            if matches!(requirement, super::support::CardRequirement::False) {
                return Ok(FixpointCheck::Clash(format!(
                    "data cardinality {predicate} at node {node} is unsatisfiable (¬≥d0)"
                )));
            }
            let Some(values) = self.data_cardinality_values(node, &card) else {
                return Ok(FixpointCheck::Unknown(format!(
                    "unsupported fragment: data cardinality {predicate} at node {node} — the datatype range {} is not a simple decidable datatype (complex data ranges are outside the counting fragment)",
                    card.range
                )));
            };
            let count = values.len();
            match requirement {
                super::support::CardRequirement::False => unreachable!("handled above"),
                super::support::CardRequirement::Ge(n) => {
                    if count < n as usize {
                        return self.reexpand_data_cardinality(node, &predicate, &card, n);
                    }
                }
                super::support::CardRequirement::Eq(n) => {
                    if count < n as usize {
                        return self.reexpand_data_cardinality(node, &predicate, &card, n);
                    }
                    if count > n as usize {
                        return Ok(FixpointCheck::Clash(format!(
                            "data cardinality {predicate} at node {node} violated: {count} distinct data value(s) exceed the bound {n} (data values cannot be merged)"
                        )));
                    }
                }
                super::support::CardRequirement::Le(n) => {
                    if count > n as usize {
                        return Ok(FixpointCheck::Clash(format!(
                            "data cardinality {predicate} at node {node} violated: {count} distinct data value(s) exceed the bound {n} (data values cannot be merged)"
                        )));
                    }
                }
                super::support::CardRequirement::NotEq(n) => {
                    if count == n as usize {
                        return self.branch_not_exact_data(node, &predicate, &card, n);
                    }
                }
            }
        }

        let mut constraints: Vec<(NodeId, String)> = self
            .store
            .class_facts()
            .filter_map(|(node, predicate)| {
                super::support::parse_object_cardinality(predicate, Some(&self.store))?;
                Some((self.store.rep(node), predicate.to_string()))
            })
            .collect();
        constraints.sort();
        constraints.dedup();

        for (node, predicate) in constraints {
            let Some(card) =
                super::support::parse_object_cardinality(&predicate, Some(&self.store))
            else {
                // A cardinality-shaped label the store cannot parse (e.g. an
                // unresolved dotted role) must not be silently inert.
                if super::support::is_cardinality_shaped(&predicate) {
                    return Ok(FixpointCheck::Unknown(super::support::cardinality_reason(
                        &predicate,
                    )));
                }
                continue;
            };
            let requirement = card.requirement();
            if matches!(requirement, super::support::CardRequirement::False) {
                return Ok(FixpointCheck::Clash(format!(
                    "cardinality {predicate} at node {node} is unsatisfiable (¬≥0)"
                )));
            }
            // A blocked node is a stand-in for its blocker: the blocker carries
            // the same label and its own successor set is what the blocking
            // checker compares. Expanding/merging on the blocked node would
            // duplicate the blocker's work (and `create_witness` refuses a
            // blocked source), so the cardinality obligation is discharged by
            // the blocker — the standard blocking argument.
            if self.node_is_blocked(node) {
                continue;
            }
            let Some(successors) =
                matcher::cardinality_successors(&self.store, node, &card.role, &card.filler)
            else {
                return Ok(FixpointCheck::Unknown(format!(
                    "unsupported fragment: cardinality {predicate} at node {node} — property-chain roles are outside OWL 2 DL in cardinality restrictions"
                )));
            };
            let count = successors.len();
            match requirement {
                super::support::CardRequirement::False => unreachable!("handled above"),
                super::support::CardRequirement::Ge(n) => {
                    if count >= n as usize {
                        continue;
                    }
                    return self.reexpand_min_cardinality(
                        node,
                        &predicate,
                        &card.role,
                        &card.filler,
                        n,
                    );
                }
                super::support::CardRequirement::Le(n) => {
                    if count <= n as usize {
                        continue;
                    }
                    return self.merge_successors_to_bound(
                        node,
                        &predicate,
                        &successors,
                        n as usize,
                    );
                }
                super::support::CardRequirement::Eq(n) => {
                    if count < n as usize {
                        return self.reexpand_min_cardinality(
                            node,
                            &predicate,
                            &card.role,
                            &card.filler,
                            n,
                        );
                    }
                    if count > n as usize {
                        return self.merge_successors_to_bound(
                            node,
                            &predicate,
                            &successors,
                            n as usize,
                        );
                    }
                }
                super::support::CardRequirement::NotEq(n) => {
                    if count != n as usize {
                        continue;
                    }
                    return self.branch_not_exact(node, &predicate, &card, n);
                }
            }
        }
        Ok(FixpointCheck::Clean)
    }

    /// Whether `node` is currently blocked (its obligations are discharged by
    /// its blocker).
    fn node_is_blocked(&self, node: NodeId) -> bool {
        self.tableau
            .nodes
            .get(node)
            .is_some_and(|n| self.blocking.is_blocked(n, &self.tableau.nodes).is_some())
    }

    /// Re-create the missing `≥n` witnesses at the fixpoint.
    ///
    /// # Termination / soundness
    ///
    /// The progress marker is the exact live count: `card-reexp:<label>@n<node>:k<count>`
    /// is inserted in the branch-scoped `fired` set **before** the expansion.
    /// If a later fixpoint reaches the same label at the same count, the
    /// re-expansion already failed to raise the count — the fresh witness was
    /// forced equal to an existing successor (functionality/inverse
    /// functionality/HasKey), so `≥n` is genuinely violated and the branch
    /// clashes. A successful expansion raises the count, so the next attempt
    /// uses a new marker; the count is bounded by `n`, hence the recursion is
    /// bounded. The marker is journaled with `fired`, so a backtrack past the
    /// expansion re-enables the retry on the restored branch.
    fn reexpand_min_cardinality(
        &mut self,
        node: NodeId,
        predicate: &str,
        role: &str,
        filler: &str,
        required: u32,
    ) -> Result<FixpointCheck> {
        let before = matcher::filler_successors(&self.store, node, role, filler).len();
        let fingerprint = format!("card-reexp:{predicate}@n{node}:k{before}");
        if self.fired.contains(&fingerprint) {
            return Ok(FixpointCheck::Clash(format!(
                "cardinality {predicate} at node {node} is violated: a re-expansion at {before} filler-successor(s) did not reach {required} — a fresh witness is forced equal to an existing successor (functionality/inverse functionality/HasKey)"
            )));
        }
        if self.fired.insert(fingerprint.clone()) {
            self.trail.push(TrailRecord::FiredInserted { fingerprint });
        }
        heads::expand_min_cardinality(self, node, role, filler, required)?;
        if let Some(reason) = self.unsupported.clone() {
            return Ok(FixpointCheck::Unknown(reason));
        }
        if let Some(clash) = self.pending_clash.take() {
            return Ok(FixpointCheck::Clash(clash));
        }
        let after = matcher::filler_successors(&self.store, node, role, filler).len();
        if after > before {
            return Ok(FixpointCheck::Reexpanded);
        }
        Ok(FixpointCheck::Clash(format!(
            "cardinality {predicate} at node {node} is violated: re-expansion could not add a distinct filler-successor ({after} < {required})"
        )))
    }

    /// Decide the equality disjunction for a `≤n`/`=n` upper bound.
    ///
    /// # Completeness
    ///
    /// When `k > n` successors exist and `n` is the bound, a model must
    /// identify at least `k − n` of them. The decision is a **disjunction over
    /// the unordered successor pairs**: branch on merging one pair, re-saturate,
    /// and repeat at the next fixpoint while the count still exceeds `n`. Any
    /// model satisfying the upper bound has an equivalence class containing at
    /// least two counted successors, so at least one pair of that class can be
    /// merged first; after the merge the same argument applies to the smaller
    /// set. Enumerating every pair is therefore complete. Pairs already
    /// certified `neq` are not alternatives (merging them is a clash); if no
    /// mergeable pair remains the constraint is genuinely violated.
    ///
    /// Bound: [`MAX_CARDINALITY_MERGE_SUCCESSORS`] / [`MAX_CARDINALITY_MERGE_PAIRS`]
    /// cap the alternative list of one decision. Above the cap the engine
    /// declines with an actionable reason; the merge sequence itself is bounded
    /// by the live node count because every merge destroys a node.
    fn merge_successors_to_bound(
        &mut self,
        node: NodeId,
        predicate: &str,
        successors: &[NodeId],
        bound: usize,
    ) -> Result<FixpointCheck> {
        if successors.len() > MAX_CARDINALITY_MERGE_SUCCESSORS {
            return Ok(FixpointCheck::Unknown(format!(
                "unsupported fragment: cardinality {predicate} at node {node} has {} filler-successors but the equality-disjunction work cap is {MAX_CARDINALITY_MERGE_SUCCESSORS} successors ({MAX_CARDINALITY_MERGE_PAIRS} pair alternatives) — the pairwise merge search would be combinatorial; decline rather than exhaust memory",
                successors.len()
            )));
        }
        let mut alternatives: Vec<Vec<crate::dl_clauses::DLAtom>> = Vec::new();
        let mut pairs: Vec<(NodeId, NodeId)> = Vec::new();
        'pairs: for i in 0..successors.len() {
            for j in (i + 1)..successors.len() {
                let (a, b) = (successors[i], successors[j]);
                if self.store.rep(a) == self.store.rep(b)
                    || self.store.is_neq(a, b)
                    || heads::same_nominal(self, a, b)
                {
                    continue;
                }
                pairs.push((a, b));
                if pairs.len() > MAX_CARDINALITY_MERGE_PAIRS {
                    break 'pairs;
                }
            }
        }
        if pairs.is_empty() {
            // Every remaining pair is provably distinct: `k ≤ n` is false and
            // no equality choice can repair it.
            return Ok(FixpointCheck::Clash(format!(
                "cardinality {predicate} at node {node} violated: {} filler-successor(s) exceed the bound {bound} and every pair is provably distinct",
                successors.len()
            )));
        }
        let fingerprint = format!(
            "card-merge:{predicate}@n{node}:k{}:s{}",
            successors.len(),
            successors
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(",")
        );
        if self.fired.contains(&fingerprint) {
            return Ok(FixpointCheck::Unknown(format!(
                "unsupported fragment: cardinality {predicate} at node {node} — the equality choice for {} successors was already applied on this branch but the count did not drop",
                successors.len()
            )));
        }
        // One alternative per mergeable pair. The pair is encoded in a
        // synthetic *merge token* (a class-atom shape bound to `X1`), because a
        // `BranchPoint` carries a single binding for all alternatives. The
        // token is intercepted by `heads::add_class` before any fact/label is
        // stored: it calls `merge_nodes(a, b)` and reports the clash the merge
        // created. This reuses the verified choice-point/backtrack machinery;
        // chronological DFS over these alternatives is complete.
        for (a, b) in &pairs {
            let token = heads::card_merge_token(*a, *b);
            alternatives.push(vec![crate::dl_clauses::DLAtom::concept_assertion(
                &token, "X1",
            )]);
        }
        let clause = DLClause::new(
            alternatives.iter().flatten().cloned().collect(),
            Vec::new(),
            format!("card-merge:{predicate}@n{node}"),
        );
        let mut binding = matcher::Binding::new();
        binding.insert("X1".to_string(), matcher::Term::Node(node));
        let Some(first) = super::branching::push_branch(
            self,
            clause.clone(),
            binding.clone(),
            fingerprint.clone(),
            super::fact_store::PROVENANCE_TOP,
            alternatives,
        )?
        else {
            return Ok(FixpointCheck::Unknown(format!(
                "unsupported fragment: cardinality {predicate} at node {node} — equality choice could not be started"
            )));
        };
        if self.fired.insert(fingerprint.clone()) {
            self.trail.push(TrailRecord::FiredInserted { fingerprint });
        }
        self.total_activations += 1;
        match heads::apply_head_atoms(self, &clause, &binding, &first)? {
            HeadOutcome::Ok => {}
            HeadOutcome::Clash(reason) => return Ok(FixpointCheck::Clash(reason)),
            HeadOutcome::Unsupported(reason) => return Ok(FixpointCheck::Unknown(reason)),
        }
        if let Some(clash) = self.pending_clash.take() {
            return Ok(FixpointCheck::Clash(clash));
        }
        let _ = bound;
        Ok(FixpointCheck::Merged)
    }

    /// Branch the `¬=n` requirement: when exactly `n` successors exist, a model
    /// must either have at least `n+1` or at most `n−1`. The disjunction is
    /// materialised as a top-level choice between the two dual cardinality
    /// labels; applying one re-saturates and the fixpoint check re-evaluates
    /// the original `¬=n` label (which is then satisfied).
    fn branch_not_exact(
        &mut self,
        node: NodeId,
        predicate: &str,
        card: &super::support::ObjectCardinality,
        n: u32,
    ) -> Result<FixpointCheck> {
        let fingerprint = format!("card-not-eq:{predicate}@n{node}:k{n}");
        if self.fired.contains(&fingerprint) {
            // The `¬=n` choice for this node was already made **on this
            // branch** and the live count is back at `n` — the constraint is
            // violated here, so the branch dies (exactly what the data variant
            // does in `branch_not_exact_data`). Declining instead used to hand
            // a decidable fixture to the fallback: `A ⊑ ¬(=1R.C)` with one
            // told successor must decide `consistent` by taking the `≥2`
            // alternative (`hypertableau_fragment_tests::
            // card_negated_exact_one_branches_and_stays_consistent`). A count
            // that returns to `n` *after* the choice means a later merge (the
            // dual `≤0` label, a functionality collapse) invalidated the
            // alternative — a real clash, not an unknown shape.
            return Ok(FixpointCheck::Clash(format!(
                "cardinality {predicate} at node {node} violated: the ¬=n choice was already \
                 applied on this branch but the count is back at {n}"
            )));
        }
        let mut alternatives: Vec<Vec<crate::dl_clauses::DLAtom>> = Vec::new();
        let ge_label = super::support::ObjectCardinality::render(
            super::support::CardinalityOp::Ge,
            n.saturating_add(1),
            &card.role,
            &card.filler,
        );
        alternatives.push(vec![crate::dl_clauses::DLAtom::concept_assertion(
            &ge_label, "X1",
        )]);
        if n > 0 {
            let le_label = super::support::ObjectCardinality::render(
                super::support::CardinalityOp::Le,
                n - 1,
                &card.role,
                &card.filler,
            );
            alternatives.push(vec![crate::dl_clauses::DLAtom::concept_assertion(
                &le_label, "X1",
            )]);
        }
        let clause = DLClause::new(
            alternatives.iter().flatten().cloned().collect(),
            Vec::new(),
            format!("card-not-eq:{predicate}@n{node}"),
        );
        let mut binding = matcher::Binding::new();
        binding.insert("X1".to_string(), matcher::Term::Node(node));
        let Some(first) = super::branching::push_branch(
            self,
            clause.clone(),
            binding.clone(),
            fingerprint.clone(),
            super::fact_store::PROVENANCE_TOP,
            alternatives,
        )?
        else {
            return Ok(FixpointCheck::Unknown(format!(
                "unsupported fragment: cardinality {predicate} at node {node} — ¬=n has no dual alternative"
            )));
        };
        if self.fired.insert(fingerprint.clone()) {
            self.trail.push(TrailRecord::FiredInserted { fingerprint });
        }
        self.total_activations += 1;
        match heads::apply_head_atoms(self, &clause, &binding, &first)? {
            HeadOutcome::Ok => {}
            HeadOutcome::Clash(reason) => return Ok(FixpointCheck::Clash(reason)),
            HeadOutcome::Unsupported(reason) => return Ok(FixpointCheck::Unknown(reason)),
        }
        if let Some(clash) = self.pending_clash.take() {
            return Ok(FixpointCheck::Clash(clash));
        }
        Ok(FixpointCheck::Branched)
    }

    /// Post-merge contradiction scan for the node the equality choice collapsed
    /// into.
    ///
    /// The **general** merge path now re-scans the survivor's final label set
    /// (`TableauExecutor::merge_nodes_inner` → `record_merged_node_clash`) and
    /// `heads::merge_nodes` drains that clash, so this store-level check is a
    /// defensive backstop for the E22 equality choice: it reads the union-find
    /// representative after the store merge. Only the survivor is scanned (the
    /// `away` node is unreachable after the union).
    pub(crate) fn merged_node_clash(&self, merged: NodeId, predicate: &str) -> Option<String> {
        if self.store.node_has_class(merged, "owl:Nothing")
            || self
                .store
                .node_has_class(merged, "http://www.w3.org/2002/07/owl#Nothing")
        {
            return Some(format!(
                "cardinality {predicate}: equality merge placed node {merged} in owl:Nothing"
            ));
        }
        for class in self.store.node_classes(merged) {
            if let Some(base) = class.strip_prefix('¬')
                && self.store.node_has_class(merged, base)
            {
                return Some(format!(
                    "cardinality {predicate}: equality merge gave node {merged} both {base} and ¬{base}"
                ));
            }
        }
        None
    }

    /// Resolve one clause: match the body, dedup by fingerprint, apply the
    /// head. Returns whether any *new* activation fired.
    fn process_clause(&mut self, pos: usize) -> Result<bool> {
        let Some(clause) = self.clauses.get(pos).cloned() else {
            return Ok(false);
        };
        // A clause with a body cardinality atom is handled by the fixpoint
        // deferred pass, where the exact count semantics are available.
        if Self::clause_has_body_cardinality(&clause) {
            return Ok(false);
        }
        let bindings = matcher::match_clause(&clause, &self.store);
        let mut progressed = false;
        let disjunctive = Self::is_choice_clause(&clause);
        for binding in bindings {
            let fp = matcher::fingerprint(&clause.id, &binding);
            if self.fired.contains(&fp) {
                continue;
            }
            progressed = true;
            // E25 §13.9.2: `max(premises)` for the facts this activation derives.
            let premise = matcher::binding_provenance(&clause, &binding, &self.store);
            if disjunctive {
                // E25: discard provably empty named-class disjuncts. Only a
                // single bare class atom can be filtered (see
                // `is_provably_unsatisfiable_disjunct`); equality, role/data
                // and complex alternatives always survive.
                let alternatives: Vec<Vec<crate::dl_clauses::DLAtom>> = clause
                    .head
                    .iter()
                    .filter(|atom| !self.is_provably_unsatisfiable_disjunct(atom))
                    .map(|atom| vec![atom.clone()])
                    .collect();
                if alternatives.is_empty() {
                    // Every disjunct is provably empty, so this activation is
                    // false: a real clash attributable to it. Sound because
                    // the filter only removes classes that entail
                    // `owl:Nothing`.
                    if self.fired.insert(fp.clone()) {
                        self.trail
                            .push(TrailRecord::FiredInserted { fingerprint: fp });
                    }
                    self.total_activations += 1;
                    self.record_clash_conflict(&[premise.prov], premise.degraded);
                    self.clash = Some(format!(
                        "clause {} has no satisfiable disjunct (every head atom is provably empty)",
                        clause.id
                    ));
                    return Ok(true);
                }
                if let Some(first) = super::branching::push_branch(
                    self,
                    clause.clone(),
                    binding.clone(),
                    fp.clone(),
                    premise.prov,
                    alternatives,
                )? {
                    if self.fired.insert(fp.clone()) {
                        self.trail
                            .push(TrailRecord::FiredInserted { fingerprint: fp });
                    }
                    self.total_activations += 1;
                    match heads::apply_head_atoms(self, &clause, &binding, &first)? {
                        HeadOutcome::Ok => {}
                        HeadOutcome::Clash(reason) => {
                            self.clash = Some(reason);
                            return Ok(true);
                        }
                        HeadOutcome::Unsupported(reason) => {
                            self.unsupported = Some(reason);
                            return Ok(true);
                        }
                    }
                }
                if let Some(clash) = self.pending_clash.take() {
                    self.clash = Some(clash);
                    return Ok(true);
                }
                continue;
            }
            if self.fired.insert(fp.clone()) {
                self.trail
                    .push(TrailRecord::FiredInserted { fingerprint: fp });
            }
            self.total_activations += 1;
            self.current_decision = None;
            self.current_prov = premise.prov;
            match heads::apply_head(self, &clause, &binding)? {
                HeadOutcome::Ok => {}
                HeadOutcome::Clash(reason) => {
                    self.clash = Some(reason);
                    return Ok(true);
                }
                HeadOutcome::Unsupported(reason) => {
                    self.unsupported = Some(reason);
                    return Ok(true);
                }
            }
            if let Some(clash) = self.pending_clash.take() {
                self.clash = Some(clash);
                return Ok(true);
            }
        }
        Ok(progressed)
    }

    /// Budget / wall-clock guard → `Unknown` reason.
    fn budget_reason(&self) -> Option<String> {
        if self.store.len() > self.config.max_facts {
            return Some(format!(
                "fact budget exceeded ({} > {})",
                self.store.len(),
                self.config.max_facts
            ));
        }
        if self.total_activations > self.config.max_activations as u64 {
            return Some(format!(
                "activation budget exceeded ({} > {})",
                self.total_activations, self.config.max_activations
            ));
        }
        if let Some(timeout) = self.config.timeout
            && self.started.elapsed() > timeout
        {
            return Some(format!(
                "timeout after {:?} ({} sweeps)",
                self.started.elapsed(),
                self.stats.sweeps
            ));
        }
        None
    }

    /// E28: in-loop budget probe for a cardinality expansion.
    ///
    /// The main [`Self::budget_reason`] only counts store **facts**, but the
    /// quadratic part of `≥n` expansion is the pairwise `neq` set: `n(n−1)/2`
    /// records for `n` created witnesses. Charge those pairs against the same
    /// `max_facts` budget (and keep the timeout/fact checks), so an `n` that
    /// passed the parse-time cap can still stop as `Unknown` instead of
    /// exhausting memory.
    pub(crate) fn cardinality_expansion_budget_reason(&self) -> Option<String> {
        if let Some(reason) = self.budget_reason() {
            return Some(reason);
        }
        let facts = self.store.len();
        let inequalities = self.store.neq_len();
        if facts.saturating_add(inequalities) > self.config.max_facts {
            return Some(format!(
                "cardinality expansion work budget exceeded ({facts} facts + {inequalities} inequalities > {})",
                self.config.max_facts
            ));
        }
        None
    }

    /// Engine statistics (after a run).
    #[must_use]
    pub fn stats(&self) -> &HyperStats {
        &self.stats
    }

    /// The underlying tableau state (post-run).
    #[must_use]
    pub fn tableau_state(&self) -> TableauState {
        self.tableau.get_state()
    }
}

/// Debug-only E24 memory instrumentation: set `OXIDOWL_TRAIL_PEAK=1` to print
/// the journal's high-water mark when an engine is dropped. Run tests with
/// `-- --nocapture` (or the printed line stays hidden); no-op in release (the
/// whole impl is compiled out).
#[cfg(debug_assertions)]
impl Drop for HyperTableauEngine {
    fn drop(&mut self) {
        if std::env::var_os("OXIDOWL_TRAIL_PEAK").is_some() {
            eprintln!(
                "E24 trail peak: {} records (current len {}, active {}), dual-run checks {}",
                self.trail.debug_peak_len(),
                self.trail.len(),
                self.trail.is_active(),
                self.debug_dual_run_checks
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ontology::OntologyFormat;

    /// E22 conservative distinctness: `≥3 R.C` with **created** witnesses is
    /// decided and every pair of created witnesses is certified `neq`.
    ///
    /// Pre-existing successors are deliberately *not* certified (they may
    /// alias); that case is covered by the fixpoint `≥n` decline and the
    /// `m2a_qa_adversarial` probe 5.
    #[test]
    fn ge_three_created_witnesses_are_pairwise_neq() {
        let text = "Prefix(:=<http://ex.org/>) \
                    Prefix(owl:=<http://www.w3.org/2002/07/owl#>) \
                    Prefix(xsd:=<http://www.w3.org/2001/XMLSchema#>) \
                    Ontology(<http://ex.org/o> \
                      Declaration(Class(:A)) Declaration(Class(:C)) \
                      Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) \
                      SubClassOf(:A ObjectMinCardinality(3 :R :C)) \
                      ClassAssertion(:A :a))";
        let ontology =
            crate::parsers::parse_str(text, OntologyFormat::Functional).expect("functional parse");
        let mut engine =
            HyperTableauEngine::new(&ontology, HyperConfig::default()).expect("engine");
        let result = engine.run_in_place().expect("run");
        assert!(
            matches!(result, HyperResult::Satisfiable(_)),
            "≥3 with created witnesses must be decided, got {result:?}"
        );
        let a_node = engine.store.individual("a").expect("a has a node");
        let successors = matcher::filler_successors(&engine.store, a_node, "R", "C");
        assert_eq!(successors.len(), 3, "≥3 must create three witnesses");
        for i in 0..successors.len() {
            for j in (i + 1)..successors.len() {
                assert!(
                    engine.store.is_neq(successors[i], successors[j]),
                    "created witnesses {i} and {j} must be certified neq"
                );
            }
        }
    }
}
