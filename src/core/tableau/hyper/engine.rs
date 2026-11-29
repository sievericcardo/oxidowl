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
use crate::ontology::{ClassExpression, IRI, Individual, Ontology};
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

/// Outcome of the post-saturation cardinality (`≤0`/`≤1`) check.
enum FixpointCheck {
    /// No violated or undecidable cardinality constraint.
    Clean,
    /// A provable violation — backtrack / decide unsatisfiable.
    Clash(String),
    /// A cardinality shape left outside the fragment (the k ≥ 3
    /// equality-disjunction selection, or `≥n` under-satisfied after merges) —
    /// decline.
    Unknown(String),
    /// Exactly-two-successor equality choice: the merge was applied, so the
    /// loop must re-saturate before re-checking the cardinalities (the live
    /// count dropped to one and new labels may have appeared).
    Merged,
}

/// The clause-driven hypertableau engine over a `Tableau`-shaped state.
pub struct HyperTableauEngine {
    pub(crate) config: HyperConfig,
    pub(crate) tableau: Tableau,
    pub(crate) store: GroundFactStore,
    pub(crate) class_iris: HashMap<String, IRI>,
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
    started: Instant,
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
/// Recording the guard matters for soundness: an ABox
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
        let unsupported = super::support::scan_unsupported(&store, &clauses);

        let mut engine = Self {
            config,
            tableau,
            store,
            class_iris,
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
        // Seeded data facts outside a declared range.
        if engine.clash.is_none()
            && let Some(reason) = seeding::store_range_violation(
                &engine.tableau.datatype_validator,
                &engine.ranges,
                &engine.store,
            )
        {
            engine.clash = Some(reason);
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

    /// Namespace for fresh query witnesses (`docs/HYPERTABLEAU.md` §14.1.3).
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
    /// hidden by an ABox node either. Labels are rendered with the seeding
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
                match self.check_cardinality_constraints()? {
                    FixpointCheck::Clean => break,
                    FixpointCheck::Clash(reason) => {
                        // A real violation (provably distinct successors, or
                        // `≤0` with a successor): let the normal clash path
                        // backtrack to the next disjunct, if any.
                        self.clash = Some(reason);
                        continue 'outer;
                    }
                    FixpointCheck::Unknown(reason) => {
                        return Ok(HyperResult::Unknown(reason));
                    }
                    FixpointCheck::Merged => {
                        // The choice point's only alternative was applied; the
                        // fixpoint is stale (successor count changed, merged
                        // labels may activate clauses), so re-saturate.
                        continue 'outer;
                    }
                }
            }
        }

        self.tableau.state = TableauState::Satisfiable;
        self.stats.activations = self.fired.len();
        let snapshot = model::snapshot(&self.tableau);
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
        self.clash = None;
        self.pending_clash = None;
        if super::branching::backtrack(self)? {
            if let Some(reason) = self.unsupported.take() {
                return Ok(Some(HyperResult::Unknown(reason)));
            }
            self.tableau.state = TableauState::Unknown;
            return Ok(None);
        }
        self.tableau.state = TableauState::Unsatisfiable;
        Ok(Some(HyperResult::Unsatisfiable))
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
    /// covering clause's guard class on the same node, so an ABox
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

    /// Post-saturation cardinality check (`≤0`/`≤1`/`≥n`) (E22 bounded
    /// increment + equality-disjunction residual).
    ///
    /// Runs only at the `!progressed` fixpoint, so all filler labels and role
    /// facts of the branch are final and no new work can be missed by the
    /// decision.
    ///
    /// * `≤0` (and the `≤` half of `=0`): any filler-successor is a clash.
    /// * `≤1` (and the `≤` half of `=1`): `k ≤ 1` is fine; `k ≥ 2` with a
    ///   provable `neq` pair is a clash; **exactly** `k == 2` without one is
    ///   the equality-disjunction case and is **decided** by merging the pair
    ///   (see [`Self::merge_excess_successors`]); `k ≥ 3` still declines.
    /// * `≥n`: merges can drop the live count below `n` after the one-shot
    ///   expansion; re-expansion at the fixpoint is not implemented, so this
    ///   declines (`Unknown`) rather than reporting a verdict.
    ///
    /// `≤n`/`=n` for `n ≥ 2` never reach the engine (the fragment guard
    /// rejects them at `add_class`).
    fn check_cardinality_constraints(&mut self) -> Result<FixpointCheck> {
        let mut constraints: Vec<(NodeId, String)> = self
            .store
            .class_facts()
            .filter_map(|(node, predicate)| {
                let card = super::support::parse_object_cardinality(predicate, Some(&self.store))?;
                let checkable = match card.op {
                    // A `≥n` label can fall below its bound after merges; the
                    // fixpoint check declines rather than re-expanding.
                    super::support::CardinalityOp::Ge => true,
                    super::support::CardinalityOp::Le | super::support::CardinalityOp::Eq => {
                        card.n <= 1
                    }
                };
                checkable.then(|| (self.store.rep(node), predicate.to_string()))
            })
            .collect();
        constraints.sort();
        constraints.dedup();

        for (node, predicate) in constraints {
            let Some(card) =
                super::support::parse_object_cardinality(&predicate, Some(&self.store))
            else {
                continue;
            };
            let successors =
                matcher::filler_successors(&self.store, node, &card.role, &card.filler);
            if card.op == super::support::CardinalityOp::Ge {
                if successors.len() < card.n as usize {
                    return Ok(FixpointCheck::Unknown(format!(
                        "unsupported fragment: cardinality {predicate} at node {node} has {} filler-successor(s) but needs {} — ≥n no longer satisfied after merges or on a blocked/unexpanded node; fixpoint re-expansion is not implemented",
                        successors.len(),
                        card.n
                    )));
                }
                continue;
            }
            if card.n == 0 {
                if !successors.is_empty() {
                    return Ok(FixpointCheck::Clash(format!(
                        "cardinality {predicate} at node {node} violated: {} filler-successor(s) exist",
                        successors.len()
                    )));
                }
                continue;
            }
            if successors.len() <= 1 {
                continue;
            }
            let mut neq_pair = None;
            'pairs: for i in 0..successors.len() {
                for j in (i + 1)..successors.len() {
                    if self.store.is_neq(successors[i], successors[j]) {
                        neq_pair = Some((successors[i], successors[j]));
                        break 'pairs;
                    }
                }
            }
            if let Some((a, b)) = neq_pair {
                return Ok(FixpointCheck::Clash(format!(
                    "cardinality {predicate} at node {node} violated: {} filler-successors include provably distinct nodes {a} and {b}",
                    successors.len()
                )));
            }
            if successors.len() > 2 {
                // Completeness, not laziness: deciding `k ≥ 3` needs a
                // *selection* of pairs (a disjunction over merges) and only a
                // complete search of it is sound. Declining keeps the fallback
                // honest.
                return Ok(FixpointCheck::Unknown(format!(
                    "unsupported fragment: cardinality {predicate} at node {node} has {} filler-successors but no provable inequality — the equality-disjunction decision is implemented only for exactly two successors (k ≥ 3 needs combinatorial pair selection)",
                    successors.len()
                )));
            }
            return match self.merge_excess_successors(node, &predicate, &successors)? {
                Some(outcome) => Ok(outcome),
                None => Ok(FixpointCheck::Unknown(format!(
                    "unsupported fragment: cardinality {predicate} at node {node} has exactly two filler-successors but no provable inequality, and the equality choice could not be applied"
                ))),
            };
        }
        Ok(FixpointCheck::Clean)
    }

    /// Decide the equality disjunction for a `≤1`/`=1` constraint with
    /// **exactly two** remaining filler-successors and no provable `neq`.
    ///
    /// # Soundness
    ///
    /// The constraint says the two successors `x`, `y` denote one individual:
    /// a model satisfies `≤1 R.C` on this node only by identifying them. There
    /// is no second viable alternative — *not* merging is exactly the state
    /// that already fails `≤1` — so a single-alternative choice is **complete**
    /// for `k == 2`. Merging is applied through the ordinary head machinery
    /// (`heads::apply_head_atoms` → `heads::apply_equality` → `merge_nodes`),
    /// the reuse of the existing `[t₁ == t₂]` atom encoding: the `neq` guard
    /// rejects a provably-distinct pair (we already screened those, so a clash
    /// here means the branch really fails) and the merge is journaled
    /// (`Tableau::merge_nodes_trail` + `GroundFactStore::merge_trail`), so an
    /// enclosing choice point's E24 rewind restores both nodes.
    ///
    /// `branching::push_branch` with one alternative applies it directly and
    /// stores no `BranchPoint` (same convention as a one-disjunct clause head),
    /// so nothing here creates a decision below the fixpoint — invariant I8 is
    /// satisfied: the choice is made at top level, and its undo is the enclosing
    /// choice point's mark.
    ///
    /// Returns `None` when the fingerprint says this constraint's merge was
    /// already applied on the current branch (the count should then have
    /// dropped; if it did not, the caller declines rather than loop).
    fn merge_excess_successors(
        &mut self,
        node: NodeId,
        predicate: &str,
        successors: &[NodeId],
    ) -> Result<Option<FixpointCheck>> {
        let [x, y] = successors else {
            return Ok(None);
        };
        let fingerprint = format!("card-merge:{predicate}@n{node}");
        if self.fired.contains(&fingerprint) {
            return Ok(None);
        }
        // The existing equality-atom constructor (`[X1 == X2]`, empty argument
        // list); the synthetic binding maps its variables to the two
        // successors, so `heads::apply_equality` resolves them as nodes without
        // inventing a new encoding or a constant-name round trip.
        let atom = crate::dl_clauses::DLAtom::equality_constraint("X1", "X2");
        let clause = DLClause::new(
            vec![atom.clone()],
            Vec::new(),
            format!("card-merge:{predicate}@n{node}"),
        );
        let mut binding = matcher::Binding::new();
        binding.insert("X1".to_string(), matcher::Term::Node(*x));
        binding.insert("X2".to_string(), matcher::Term::Node(*y));
        let alternatives = vec![vec![atom]];

        let Some(first) = super::branching::push_branch(
            self,
            clause.clone(),
            binding.clone(),
            fingerprint.clone(),
            alternatives,
        )?
        else {
            return Ok(None);
        };
        if self.fired.insert(fingerprint.clone()) {
            self.trail.push(TrailRecord::FiredInserted { fingerprint });
        }
        self.total_activations += 1;
        match heads::apply_head_atoms(self, &clause, &binding, &first)? {
            HeadOutcome::Ok => {}
            HeadOutcome::Clash(reason) => return Ok(Some(FixpointCheck::Clash(reason))),
            HeadOutcome::Unsupported(reason) => return Ok(Some(FixpointCheck::Unknown(reason))),
        }
        if let Some(clash) = self.pending_clash.take() {
            return Ok(Some(FixpointCheck::Clash(clash)));
        }
        // The general merge path now re-scans the survivor and reports a
        // contradictory collapse as a clash, so `apply_head_atoms` above should
        // already have returned `HeadOutcome::Clash`. Keep this store-level
        // backstop for the equality choice: it catches a complement that only
        // exists as two predicates on the union-find representative.
        if let Some(clash) = self.merged_node_clash(self.store.rep(*x), predicate) {
            return Ok(Some(FixpointCheck::Clash(clash)));
        }
        Ok(Some(FixpointCheck::Merged))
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
    fn merged_node_clash(&self, merged: NodeId, predicate: &str) -> Option<String> {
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
        let bindings = matcher::match_clause(&clause, &self.store);
        let mut progressed = false;
        let disjunctive = Self::is_choice_clause(&clause);
        for binding in bindings {
            let fp = matcher::fingerprint(&clause.id, &binding);
            if self.fired.contains(&fp) {
                continue;
            }
            progressed = true;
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
