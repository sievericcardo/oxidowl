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
//!   violation) ends the run with [`HyperResult::Unsatisfiable`] (the M1
//!   fragment is Horn: there is no backtracking);
//! * the loop terminates when a full sweep produces no new activations —
//!   finite store + fingerprint dedup + finite branching (blocking bounds
//!   witness creation) guarantee this;
//! * budget overruns and non-Horn input yield [`HyperResult::Unknown`], which
//!   the factory falls back from (soundness first).

use super::clause_index::{ALWAYS_TRIGGER, ClauseIndex};
use super::fact_store::GroundFactStore;
use super::heads;
use super::matcher;
use super::model;
use super::seeding::{self, RangeDecl, SeededState};
use crate::Result;
use crate::config::ReasoningConfig;
use crate::core::blocking::{BlockingChecker, BlockingStrategy};
use crate::core::reasoner::tableau::TableauSnapshot;
use crate::core::tableau::node::NodeId;
use crate::core::tableau::{Tableau, TableauState};
use crate::dl_clauses::DLClause;
use crate::ontology::{IRI, Ontology};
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

/// The clause-driven hypertableau engine over a `Tableau`-shaped state.
pub struct HyperTableauEngine {
    pub(crate) config: HyperConfig,
    pub(crate) tableau: Tableau,
    pub(crate) store: GroundFactStore,
    pub(crate) class_iris: HashMap<String, IRI>,
    pub(crate) ranges: Vec<RangeDecl>,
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
    started: Instant,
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
        } = seeding::seed(ontology, ReasoningConfig::default())?;

        let blocking = BlockingStrategy::create_checker(tableau.blocking_strategy)?;

        let mut clauses = clause_set.deterministic_clauses.clone();
        clauses.extend(clause_set.disjunctive_clauses.clone());
        let index = ClauseIndex::build(&clauses);

        let mut engine = Self {
            config,
            tableau,
            store,
            class_iris,
            ranges,
            blocking,
            stats: HyperStats::default(),
            expanded: HashSet::new(),
            pending_clash: None,
            clauses,
            index,
            fired: HashSet::new(),
            bucket_cursor: 0,
            branch_stack: Vec::new(),
            clash: None,
            unsupported: None,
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
        // (`ClassAssertion(∃R.C, a)` and friends).
        if engine.clash.is_none() {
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

    /// Run the hyperresolution loop to saturation (or clash / budget).
    pub fn run(mut self) -> Result<HyperResult> {
        if self.clash.is_some() {
            self.tableau.state = TableauState::Unsatisfiable;
            return Ok(HyperResult::Unsatisfiable);
        }
        if let Some(reason) = self.unsupported.take() {
            return Ok(HyperResult::Unknown(reason));
        }

        'outer: loop {
            if self.clash.is_some() {
                if super::branching::backtrack(&mut self)? {
                    self.clash = None;
                    self.pending_clash = None;
                    self.unsupported = None;
                    self.tableau.state = TableauState::Unknown;
                    continue 'outer;
                }
                self.tableau.state = TableauState::Unsatisfiable;
                return Ok(HyperResult::Unsatisfiable);
            }
            if let Some(reason) = self.budget_reason() {
                return Ok(HyperResult::Unknown(reason));
            }

            let mut progressed = false;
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
                        if super::branching::backtrack(&mut self)? {
                            self.clash = None;
                            self.pending_clash = None;
                            self.unsupported = None;
                            self.tableau.state = TableauState::Unknown;
                            continue 'outer;
                        }
                        self.tableau.state = TableauState::Unsatisfiable;
                        return Ok(HyperResult::Unsatisfiable);
                    }
                    if let Some(reason) = self.unsupported.clone() {
                        return Ok(HyperResult::Unknown(reason));
                    }
                    if let Some(reason) = self.budget_reason() {
                        return Ok(HyperResult::Unknown(reason));
                    }
                }
            }
            self.bucket_cursor = (start + 1) % buckets.max(1);
            self.stats.sweeps += 1;

            if !progressed {
                break;
            }
        }

        self.tableau.state = TableauState::Satisfiable;
        self.stats.activations = self.fired.len();
        let snapshot = model::snapshot(&self.tableau);
        Ok(HyperResult::Satisfiable(snapshot))
    }

    /// Resolve one clause: match the body, dedup by fingerprint, apply the
    /// head. Returns whether any *new* activation fired.
    fn process_clause(&mut self, pos: usize) -> Result<bool> {
        let Some(clause) = self.clauses.get(pos).cloned() else {
            return Ok(false);
        };
        let bindings = matcher::match_clause(&clause, &self.store);
        let mut progressed = false;
        let disjunctive = clause.head.len() > 1;
        for binding in bindings {
            let fp = matcher::fingerprint(&clause.id, &binding);
            if self.fired.contains(&fp) {
                continue;
            }
            progressed = true;
            if disjunctive {
                let alternatives: Vec<Vec<crate::dl_clauses::DLAtom>> =
                    clause.head.iter().map(|a| vec![a.clone()]).collect();
                if let Some(first) = super::branching::push_branch(
                    self,
                    clause.clone(),
                    binding.clone(),
                    fp.clone(),
                    alternatives,
                )? {
                    self.fired.insert(fp);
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
            self.fired.insert(fp);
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
        if self.fired.len() > self.config.max_activations {
            return Some(format!(
                "activation budget exceeded ({} > {})",
                self.fired.len(),
                self.config.max_activations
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
