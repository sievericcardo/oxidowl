//! Tableau algorithm integration and factories
//!
//! This module provides wrappers and factories for the traditional tableau algorithm.

use crate::{
    Result,
    config::{ReasonerConfig, TableauAlgorithm},
    core::{
        reasoner::statistics::TableauCounters,
        tableau::{ConceptLabel, Tableau, TableauBuilder, TableauState},
    },
    ontology::{ClassExpression, Individual, Literal, Ontology},
};
use std::collections::{HashMap, HashSet};

/// A read-only snapshot of a completed tableau, used by the semantic entailment
/// checks (workstream A7) to answer property-axiom and assertion entailments
/// from the materialised closure: edges, nominal merging (`SameIndividual` /
/// functional / `HasKey`), and data values.
///
/// This is the reasoner-API surface accessor for the completed tableau. It is
/// derived entirely from the *public* node/edge accessors of the tableau module
/// (the merge map is reconstructed from the `Nominal` node labels, which the
/// executor keeps consistent after every merge), so it never reaches into the
/// tableau's private state.
#[derive(Debug, Clone)]
pub struct TableauSnapshot {
    /// Whether the completed tableau run ended in a satisfiable (consistent)
    /// state. An unsatisfiable tableau means the ontology is inconsistent and
    /// every axiom is vacuously entailed.
    pub satisfiable: bool,
    /// Object-property edges `(from, to, role_name)` where `role_name` is the
    /// canonical Display form (`IRI` or `inv(IRI)`).
    pub edges: Vec<(usize, usize, String)>,
    /// Individual Display name → canonical node id after `SameIndividual` /
    /// functional / `HasKey` merging. Reconstructed from the `Nominal` labels of
    /// every node, which the executor keeps consistent across merges.
    pub individual_nodes: HashMap<String, usize>,
    /// Data-property edges `(from_node, role_name, literal value)` — an edge
    /// from an individual node to a data-successor node carrying a `DataValue`
    /// label.
    pub data_edges: Vec<(usize, String, Literal)>,
    /// Per-node concept label sets of the completed tableau (index-aligned
    /// with the node ids used by `edges`, `individual_nodes` and
    /// [`TableauSnapshot::node_of`]). Populated by
    /// [`TableauAlgorithmInstance::snapshot`] so instance queries can evaluate
    /// class expressions against the *materialised* closure without keeping
    /// the live tableau around.
    pub node_concepts: Vec<HashSet<ConceptLabel>>,
}

impl TableauSnapshot {
    /// The canonical snapshot of an unsatisfiable run.
    ///
    /// Both engines publish an unsatisfiable run through the one-shot E17
    /// snapshot slot (`docs/HYPERTABLEAU.md` §14.3): readers branch on
    /// `satisfiable` first, so an empty model with `satisfiable: false` is
    /// exactly the traditional shape (labels/edges of an inconsistent run are
    /// not queryable and every vacuous-truth policy must behave identically).
    #[must_use]
    pub fn unsatisfiable() -> Self {
        Self {
            satisfiable: false,
            edges: Vec::new(),
            individual_nodes: HashMap::new(),
            data_edges: Vec::new(),
            node_concepts: Vec::new(),
        }
    }

    /// Build a snapshot from a completed [`Tableau`].
    ///
    /// Shared by [`TableauAlgorithmInstance::snapshot`] (realisation queries)
    /// and [`TraditionalTableauRunner::completed_snapshot`] (publishing a
    /// consistency run as the shared realisation snapshot): the two runs build
    /// the *same* tableau, so one snapshot serves both.
    pub(crate) fn from_tableau(tableau: &Tableau) -> Self {
        let mut individual_nodes: HashMap<String, usize> = HashMap::new();
        for (i, node) in tableau.nodes().iter().enumerate() {
            for concept in &node.concepts {
                if let ConceptLabel::Nominal(name) = concept {
                    individual_nodes.insert(name.clone(), i);
                }
            }
        }

        let edges = tableau
            .edges()
            .iter()
            .map(|e| (e.from, e.to, e.role.to_string()))
            .collect();

        let mut data_edges: Vec<(usize, String, Literal)> = Vec::new();
        for edge in tableau.edges() {
            if let Some(target) = tableau.nodes().get(edge.to) {
                for concept in &target.concepts {
                    if let ConceptLabel::DataValue(lit) = concept {
                        data_edges.push((edge.from, edge.role.to_string(), lit.clone()));
                    }
                }
            }
        }

        // Per-node label sets for the instance-query evaluator
        // (`TableauSnapshot::node_labeled_as` / `Reasoner::snapshot_instance_of`).
        let node_concepts = tableau.nodes().iter().map(|n| n.concepts.clone()).collect();

        TableauSnapshot {
            satisfiable: tableau.is_satisfiable(),
            edges,
            individual_nodes,
            data_edges,
            node_concepts,
        }
    }

    /// Whether the completed tableau contains an edge `from --role--> to`.
    #[must_use]
    pub fn has_edge(&self, from: usize, to: usize, role: &str) -> bool {
        self.edges
            .iter()
            .any(|(f, t, r)| *f == from && *t == to && r == role)
    }

    /// Whether the completed tableau has a data edge `from --role--> v` with a
    /// value equal (in the datatype value space) to `value`.
    #[must_use]
    pub fn has_data_edge_value(&self, from: usize, role: &str, value: &Literal) -> bool {
        use crate::core::reasoner::datatype_validation::DatatypeValidator;
        self.data_edges.iter().any(|(f, r, v)| {
            *f == from && r == role && DatatypeValidator::literal_values_equal(v, value)
        })
    }

    /// The canonical node id of an individual in the completed tableau, if it
    /// appears in the ontology's `ABox` (nominal merging applied).
    #[must_use]
    pub fn node_of(&self, individual: &Individual) -> Option<usize> {
        self.individual_nodes.get(&individual.to_string()).copied()
    }

    /// Whether the completed tableau labels `node` with `class`.
    ///
    /// Mirrors [`TableauAlgorithmInstance::node_labeled_as`]: the tableau
    /// materialises class labels as `ConceptLabel::Complex(expr)` (from
    /// `ClassAssertion`, Domain/Range propagation, concept unfolding) or
    /// `ConceptLabel::Atomic(name)` for atomic classes.
    #[must_use]
    pub fn node_labeled_as(&self, node: usize, class: &ClassExpression) -> bool {
        match self.node_concepts.get(node) {
            None => false,
            Some(concepts) => concepts.iter().any(|c| match c {
                ConceptLabel::Complex(expr) => expr.as_ref() == class,
                ConceptLabel::Atomic(name) => {
                    matches!(class, ClassExpression::Class(cls) if cls.iri.as_str() == name.as_str())
                }
                _ => false,
            }),
        }
    }
}

/// Wrapper for tableau algorithm implementation
pub struct TableauAlgorithmInstance {
    tableau: Tableau,
}

impl TableauAlgorithmInstance {
    /// Create a new instance with a tableau
    #[must_use]
    pub fn new(tableau: Tableau) -> Self {
        Self { tableau }
    }

    /// Run the tableau algorithm
    pub fn run(&mut self) -> Result<TableauState> {
        self.tableau.run()
    }

    /// Get node count for statistics
    #[must_use]
    pub fn get_node_count(&self) -> usize {
        self.tableau.get_node_count()
    }

    /// Get backtrack count for statistics
    #[must_use]
    pub fn get_backtrack_count(&self) -> usize {
        self.tableau.get_backtrack_count()
    }

    /// Get maximum depth for statistics
    #[must_use]
    pub fn get_max_depth(&self) -> usize {
        self.tableau.get_max_depth()
    }

    /// Per-run tableau work from the completed run (F48-T3).
    ///
    /// The caller folds this exactly once into `ReasoningStatistics` at the
    /// same site as nodes/backtracks; the per-run `TableauStatistics` itself is
    /// never exposed as a cumulative metric.
    #[must_use]
    pub fn tableau_counters(&self) -> TableauCounters {
        TableauCounters::from(self.tableau.statistics())
    }

    /// Whether the completed tableau run ended in a satisfiable state.
    #[must_use]
    pub fn is_satisfiable(&self) -> bool {
        self.tableau.is_satisfiable()
    }

    /// Take a read-only snapshot of the completed tableau (workstream A7).
    ///
    /// The individual→node map is reconstructed from the `Nominal` labels so no
    /// access to the tableau's private `individual_map` is required; the
    /// executor guarantees that after any `merge_nodes` the surviving node
    /// carries the nominal labels of both merged nodes.
    #[must_use]
    pub fn snapshot(&self) -> TableauSnapshot {
        TableauSnapshot::from_tableau(&self.tableau)
    }

    /// Whether the node carries a concept label equal to the given class
    /// expression. The tableau materialises class labels as
    /// `ConceptLabel::Complex(expr)` (from `ClassAssertion`, Domain/Range
    /// propagation, concept unfolding) or `ConceptLabel::Atomic(name)` for
    /// atomic classes.
    #[must_use]
    pub fn node_labeled_as(&self, node: usize, class: &ClassExpression) -> bool {
        match self.tableau.nodes().get(node) {
            None => false,
            Some(n) => n.concepts.iter().any(|c| match c {
                ConceptLabel::Complex(expr) => expr.as_ref() == class,
                ConceptLabel::Atomic(name) => {
                    matches!(class, ClassExpression::Class(cls) if cls.iri.as_str() == name.as_str())
                }
                _ => false,
            }),
        }
    }
}

/// Common trait for all tableau algorithm implementations
pub trait TableauRunner: Send + Sync {
    /// Run the tableau algorithm for consistency checking
    fn run(&mut self) -> Result<TableauState>;

    /// Get node count for statistics
    fn get_node_count(&self) -> usize;

    /// Get backtrack count for statistics
    fn get_backtrack_count(&self) -> usize;

    /// Get maximum depth for statistics
    fn get_max_depth(&self) -> usize;

    /// Per-run tableau work to fold once into the cumulative counters.
    ///
    /// Default: none, for runners (the hyper engine) that do not own a
    /// traditional `TableauStatistics` value. Adding a variant to
    /// [`TableauCounters`] does not silently drop a per-run value here; only
    /// the traditional runner implements the non-zero shape.
    fn tableau_counters(&self) -> TableauCounters {
        TableauCounters::default()
    }

    /// Check if the tableau is consistent
    fn is_consistent(&self) -> bool;

    /// Check if the tableau is completed (no more expansions possible)
    fn is_completed(&self) -> bool;

    /// A read-only snapshot of the *completed* tableau, when the runner owns
    /// one.
    ///
    /// The consistency tableau and the realisation tableau are the same build
    /// (`TableauBuilder::build_for_consistency`), so a completed consistency
    /// run can be published as the reasoner's one-shot realisation snapshot
    /// and reused by every later instance/type query — at most one tableau per
    /// reasoner instead of one per concern. Runners that do not own a tableau
    /// (the experimental hypertableau adapter) keep the default `None`.
    fn completed_snapshot(&self) -> Option<TableauSnapshot> {
        None
    }

    /// Which engine this runner actually executes — `"traditional"` for the
    /// classic tableau (the factory default), `"hyper"` for the clause-driven
    /// hypertableau engine (opt in with `OXIDOWL_HYPER=1`). Additive default
    /// method: existing implementors keep compiling unchanged; used by the
    /// factory env-switch tests.
    fn engine_name(&self) -> &'static str {
        "traditional"
    }
}

/// Factory for creating and configuring tableau algorithms.
///
/// **Engine switch condition** (`docs/HYPERTABLEAU.md` §7): the clause-driven
/// hypertableau engine may replace the traditional tableau only when the
/// differential gate is green — `tests/hypertableau_differential_tests.rs`
/// with `HYPER_WRONG == 0`, no decline outside the declared fragment, and a
/// median debug wall time ≤ 1.5× traditional on the subset both engines
/// decide. The M4 run (2026-11-29) recorded 47 corpus cases: 41 `AGREE`,
/// 5 declared-fragment `HYPER_DECLINES`, 0 `HYPER_WRONG`, 1
/// `TRADITIONAL_WRONG` on a shape the traditional engine cannot derive, and
/// `0.046×` the traditional median. The gate is **green**.
///
/// **Current status — default traditional (owner ruling 2026-12-01,
/// correctness-first).** The factory selects the **traditional** tableau
/// engine by default for the consistency runner and the
/// subsumption/classification oracle; the clause-driven hypertableau engine
/// is an explicit opt-in (`OXIDOWL_HYPER=1`, or `true`, case-insensitive —
/// see [`Self::hyper_enabled`]). The ruling is correctness over speed: on the
/// W3C OWL 2 DL corpus the traditional engine scores **166 PASS / 4 ERROR**
/// against hyper's **159 PASS / 15 ERROR**, so the product default must stay
/// traditional until hyper reaches W3C parity. When hyper is opted into, a
/// hyper fragment decline or budget failure still falls back to the
/// traditional engine (soundness first), so a declined input is answered,
/// never lost. The differential suite remains the corpus gate that justifies
/// the opt-in; it is a corpus gate, not a full replacement proof.
/// `ReasoningConfig::tableau_algorithm` is **inert for engine selection**: it
/// never opts in or out — only `OXIDOWL_HYPER` does. [`TableauAlgorithm::Hypertableau`]
/// still resolves to the traditional engine with the one-time delegation
/// warning, and the deprecated `src/core/hypergraph/` prototype remains
/// compiled but unused for reasoning.
#[derive(Debug)]
pub struct TableauFactory {
    /// Builder for creating tableau instances
    pub tableau_builder: TableauBuilder,
    /// Configuration for the reasoner
    pub config: ReasonerConfig,
}

impl TableauFactory {
    pub fn new(config: ReasonerConfig) -> Result<Self> {
        Ok(Self {
            tableau_builder: TableauBuilder::new(config.reasoning.clone()),
            config,
        })
    }

    /// One-time warning: the hypertableau adapter is experimental and every
    /// reasoning task is delegated to the traditional engine for soundness.
    fn warn_hypertableau_delegation() {
        static WARN_ONCE: std::sync::Once = std::sync::Once::new();
        WARN_ONCE.call_once(|| {
            log::warn!(
                "TableauAlgorithm::Hypertableau is experimental: the hypertableau adapter \
                 cannot seed ABoxes (no individuals, assertions or functionality), so all \
                 consistency/subsumption/satisfiability checks are delegated to the \
                 traditional tableau engine for soundness"
            );
        });
    }

    /// Whether the configuration asked for the (experimental) hypertableau
    /// adapter, which is delegated to the traditional engine.
    ///
    /// **Inert for engine selection** (owner ruling 2026-12-01): this only
    /// triggers the one-time delegation warning — it never selects an engine.
    /// Engine selection is exclusively [`Self::hyper_enabled`] (`OXIDOWL_HYPER`);
    /// `ReasoningConfig::tableau_algorithm` must never fight the env var.
    #[inline]
    fn hypertableau_selected(&self) -> bool {
        self.config.reasoning.tableau_algorithm == TableauAlgorithm::Hypertableau
    }

    /// The single engine predicate (`docs/HYPERTABLEAU.md` §14.7).
    ///
    /// **Default: the traditional engine (owner ruling 2026-12-01,
    /// correctness-first).** The clause-driven hypertableau engine is
    /// selected **only** when `OXIDOWL_HYPER` is `1` or `true`
    /// (case-insensitive). Unset, empty, `0`, `false` or any other value
    /// selects the traditional engine: on the W3C OWL 2 DL corpus the
    /// traditional engine is the more correct one (166 PASS / 4 ERROR vs
    /// hyper 159 PASS / 15 ERROR), so hyper must not be the product default
    /// until it reaches W3C parity. This is the only engine-selection
    /// switch in the crate — `ReasoningConfig::tableau_algorithm` is inert
    /// for selection (it only drives the delegation warning). Read per call,
    /// so tests that need a different engine must use a child process or set
    /// the variable before building the reasoner.
    #[inline]
    pub(crate) fn hyper_enabled() -> bool {
        std::env::var("OXIDOWL_HYPER").is_ok_and(|value| {
            let value = value.trim();
            value.eq_ignore_ascii_case("1") || value.eq_ignore_ascii_case("true")
        })
    }

    /// Create a tableau runner for consistency checking.
    ///
    /// **Default: the traditional engine.** [`Self::hyper_enabled`] is false
    /// unless `OXIDOWL_HYPER=1` (or `true`) opts into the clause-driven
    /// hypertableau engine (or [`Self::create_for_consistency_hyper`] is used
    /// explicitly). When hyper is selected and it declines the input
    /// (declared fragment) or exhausts its budget, the factory logs a
    /// warning and falls back to the traditional runner — soundness first.
    /// A configured timeout that is already spent is surfaced as `Err` rather
    /// than restarting the clock on a second engine.
    ///
    /// **Opt-in: `OXIDOWL_HYPER=1`** selects hyper; unset, `0`, `false` or
    /// any other value keeps the traditional default byte-for-byte (no extra
    /// warnings). The value is read per call, so tests that need a different
    /// engine must use a child process or set the variable before building
    /// the reasoner.
    ///
    /// The hyper opt-in is justified by `tests/hypertableau_differential_tests.rs`:
    /// 0 `HYPER_WRONG`, declines only for the declared fragment, and a median
    /// debug wall time ≤1.5× the traditional median (2026-11-29: 51 cases,
    /// 0 hyper-wrong, 0.046× median ratio) — but the *product default* stays
    /// traditional for W3C-corpus correctness (see [`Self::hyper_enabled`]).
    pub fn create_for_consistency(&self, ontology: &Ontology) -> Result<Box<dyn TableauRunner>> {
        let mut hyper_declined = false;
        if Self::hyper_enabled() {
            // Logged at selection time (before the build), so an opt-in run
            // always shows which engine was chosen even when the engine then
            // declines and the factory falls back.
            log::info!("Creating hypertableau (hyperresolution) runner (OXIDOWL_HYPER=1)");
            let started = std::time::Instant::now();
            match HyperTableauRunner::build(
                ontology,
                self.config.reasoning.timeout,
                self.config.reasoning.max_memory_mb,
            ) {
                Ok(runner) => {
                    return Ok(Box::new(runner));
                }
                Err(err) => {
                    // A configured memory cap is a contract, like the timeout:
                    // surface it directly instead of falling back to a second
                    // engine that would hit the same cap.
                    if err.is_memory_limit() {
                        log::warn!(
                            "hypertableau engine hit the configured memory limit ({err}); \
                             surfacing it instead of falling back"
                        );
                        return Err(err);
                    }
                    // A configured timeout is a contract, not a fragment
                    // decline: once the budget is spent, falling back to a
                    // second engine would restart the clock and could still
                    // answer a boolean instead of surfacing `Err`. Fragment
                    // declines (plenty of budget left) keep the soundness-first
                    // fallback.
                    if self
                        .config
                        .reasoning
                        .timeout
                        .is_some_and(|timeout| started.elapsed() >= timeout)
                    {
                        log::warn!(
                            "hypertableau M1 engine ran out of its configured budget ({err}); \
                             surfacing the timeout instead of falling back"
                        );
                        return Err(err);
                    }
                    log::warn!(
                        "hypertableau M1 engine declined this ontology ({err}); falling back to \
                         the traditional tableau"
                    );
                    hyper_declined = true;
                }
            }
        }
        if self.hypertableau_selected() {
            Self::warn_hypertableau_delegation();
        }
        if hyper_declined {
            log::info!(
                "Creating traditional tableau runner (hypertableau declined this input; \
                 soundness-first fallback)"
            );
        } else {
            log::info!(
                "Creating traditional tableau runner (default; set OXIDOWL_HYPER=1 to opt into the \
                 hypertableau)"
            );
        }
        let tableau = self.tableau_builder.build_for_consistency(ontology)?;
        Ok(Box::new(TraditionalTableauRunner::new(tableau)))
    }

    /// Test/advanced-API constructor: run the **hypertableau M1 engine**
    /// explicitly (no env var required). Fails with an error when the engine
    /// reports `Unknown` (non-Horn fragment or budget exceeded) — callers are
    /// expected to fall back to [`Self::create_for_consistency`].
    pub fn create_for_consistency_hyper(
        &self,
        ontology: &Ontology,
    ) -> Result<Box<dyn TableauRunner>> {
        log::info!("Creating hypertableau (hyperresolution) runner for consistency checking");
        Ok(Box::new(HyperTableauRunner::build(
            ontology,
            self.config.reasoning.timeout,
            self.config.reasoning.max_memory_mb,
        )?))
    }

    /// Create a tableau runner for subsumption checking.
    ///
    /// **Explicitly the traditional engine, by design.** This constructor
    /// builds the traditional `Tableau` directly (`build_for_subsumption_typed`);
    /// it is the fallback/reference path used by
    /// [`crate::core::reasoner::subsumption_oracle::TraditionalSubsumptionOracle`].
    /// Production subsumption/classification goes through the
    /// [`Self::subsumption_oracle`] funnel, which honours the same
    /// [`Self::hyper_enabled`] predicate as [`Self::create_for_consistency`]
    /// (traditional by default, hyper only under `OXIDOWL_HYPER=1`).
    /// Do **not** route this constructor through the engine predicate: doing
    /// so would make the traditional fallback recursively select hyper.
    pub fn create_for_subsumption(
        &self,
        ontology: &Ontology,
        subclass: &ClassExpression,
        superclass: &ClassExpression,
    ) -> Result<Box<dyn TableauRunner>> {
        if self.hypertableau_selected() {
            Self::warn_hypertableau_delegation();
        }
        log::info!("Creating traditional tableau runner for subsumption checking");
        let tableau = self
            .tableau_builder
            .build_for_subsumption_typed(ontology, subclass, superclass)?;
        Ok(Box::new(TraditionalTableauRunner::new(tableau)))
    }

    /// Create a tableau runner for satisfiability checking.
    ///
    /// **Explicitly the traditional engine, by design** (same rationale as
    /// [`Self::create_for_subsumption`]): this is the traditional
    /// satisfiability reference path, not the production engine selector.
    pub fn create_for_satisfiability(
        &self,
        ontology: &Ontology,
        class_expr: &ClassExpression,
    ) -> Result<Box<dyn TableauRunner>> {
        if self.hypertableau_selected() {
            Self::warn_hypertableau_delegation();
        }
        log::info!("Creating traditional tableau runner for satisfiability checking");
        let tableau = self
            .tableau_builder
            .build_for_satisfiability_typed(ontology, class_expr)?;
        Ok(Box::new(TraditionalTableauRunner::new(tableau)))
    }

    /// Create a tableau runner for instance checking
    ///
    /// Phase A: delegates to the *typed* builder so `¬C` lands on the
    /// individual's nominal node (the string path can only round-trip simple
    /// class IRIs).
    pub fn create_for_instance_check(
        &self,
        ontology: &Ontology,
        individual: &Individual,
        class_expr: &ClassExpression,
    ) -> Result<Box<dyn TableauRunner>> {
        let tableau = self
            .tableau_builder
            .build_for_instance_check_typed(ontology, individual, class_expr)?;
        Ok(Box::new(TraditionalTableauRunner::new(tableau)))
    }

    /// Create a tableau algorithm instance based on configuration
    pub fn create_algorithm_instance(
        &self,
        ontology: &Ontology,
    ) -> Result<TableauAlgorithmInstance> {
        let tableau = self.tableau_builder.build_for_consistency(ontology)?;
        Ok(TableauAlgorithmInstance::new(tableau))
    }

    /// Create a tableau algorithm instance for subsumption checking
    pub fn create_algorithm_for_subsumption(
        &self,
        ontology: &Ontology,
        subclass: &str,
        superclass: &str,
    ) -> Result<TableauAlgorithmInstance> {
        let tableau = self
            .tableau_builder
            .build_for_subsumption(ontology, subclass, superclass)?;
        Ok(TableauAlgorithmInstance::new(tableau))
    }

    /// Create a tableau algorithm instance for satisfiability checking
    pub fn create_algorithm_for_satisfiability(
        &self,
        ontology: &Ontology,
        class_iri: &str,
    ) -> Result<TableauAlgorithmInstance> {
        let tableau = self
            .tableau_builder
            .build_for_satisfiability(ontology, class_iri)?;
        Ok(TableauAlgorithmInstance::new(tableau))
    }

    /// Create a tableau algorithm instance for satisfiability checking from a
    /// typed class expression (no `Display`/`parse` round-trip).
    pub fn create_algorithm_for_satisfiability_typed(
        &self,
        ontology: &Ontology,
        class: &ClassExpression,
    ) -> Result<TableauAlgorithmInstance> {
        let tableau = self
            .tableau_builder
            .build_for_satisfiability_typed(ontology, class)?;
        Ok(TableauAlgorithmInstance::new(tableau))
    }

    /// Create a tableau algorithm instance for instance checking
    pub fn create_algorithm_for_instance_check(
        &self,
        ontology: &Ontology,
        individual: &str,
        class: &str,
    ) -> Result<TableauAlgorithmInstance> {
        let tableau = self
            .tableau_builder
            .build_for_instance_check(ontology, individual, class)?;
        Ok(TableauAlgorithmInstance::new(tableau))
    }

    /// Get access to the underlying tableau builder
    #[must_use]
    pub fn tableau_builder(&self) -> &TableauBuilder {
        &self.tableau_builder
    }
}

/// Traditional tableau runner wrapper
pub struct TraditionalTableauRunner {
    tableau: Tableau,
}

impl TraditionalTableauRunner {
    #[must_use]
    pub fn new(tableau: Tableau) -> Self {
        Self { tableau }
    }
}

impl TableauRunner for TraditionalTableauRunner {
    fn run(&mut self) -> Result<TableauState> {
        self.tableau.run()
    }

    fn get_node_count(&self) -> usize {
        self.tableau.get_node_count()
    }

    fn get_backtrack_count(&self) -> usize {
        self.tableau.get_backtrack_count()
    }

    fn get_max_depth(&self) -> usize {
        self.tableau.get_max_depth()
    }

    fn tableau_counters(&self) -> TableauCounters {
        TableauCounters::from(self.tableau.statistics())
    }

    fn is_consistent(&self) -> bool {
        // Check if the tableau reached a consistent state
        !matches!(self.tableau.get_state(), TableauState::Unsatisfiable)
    }

    fn is_completed(&self) -> bool {
        // Check if the tableau has completed processing
        matches!(
            self.tableau.get_state(),
            TableauState::Satisfiable | TableauState::Unsatisfiable
        )
    }

    fn completed_snapshot(&self) -> Option<TableauSnapshot> {
        Some(TableauSnapshot::from_tableau(&self.tableau))
    }
}

/// Consistency runner backed by the **opt-in** clause-driven hypertableau
/// engine (`docs/HYPERTABLEAU.md`): clause-driven hyperresolution over a
/// `Tableau`-shaped state. Selected by [`TableauFactory::create_for_consistency`]
/// only when `OXIDOWL_HYPER=1` opts in (the default is the traditional
/// engine), or explicitly through
/// [`TableauFactory::create_for_consistency_hyper`].
///
/// The engine decides during construction (seeding + saturation), so `run()`
/// replays the decided state and the runner is idempotent. On
/// `Unknown` (non-Horn fragment / budget) construction fails and the factory
/// falls back to the traditional engine.
pub struct HyperTableauRunner {
    state: TableauState,
    snapshot: Option<TableauSnapshot>,
    node_count: usize,
}

impl HyperTableauRunner {
    /// Run the hyper engine to a decision.
    ///
    /// `reasoning_timeout` is the caller's [`ReasoningConfig::timeout`]; when
    /// `Some`, it overrides the engine's 60 s default so an interrupted run
    /// surfaces as `Unknown` → `Err` instead of being silently answered
    /// `Satisfiable`. `None` keeps [`HyperConfig::default`] unchanged.
    /// `max_memory_mb` installs the same RSS guard the traditional executor
    /// uses (`reasoning.max_memory_mb`); `None`/`Some(0)` = unlimited.
    pub(crate) fn build(
        ontology: &Ontology,
        reasoning_timeout: Option<std::time::Duration>,
        max_memory_mb: Option<u64>,
    ) -> Result<Self> {
        use crate::core::tableau::hyper::{HyperConfig, HyperResult, HyperTableauEngine};
        // ── Fast decline (up-front fragment pre-scan) ──────────────────────
        // Runs *before* any clause generation/seeding/saturation: an ontology
        // that uses a construct the engine does not decide is declined here in
        // microseconds, so the factory's soundness-first fallback to the
        // traditional runner happens immediately instead of after the engine's
        // 60 s budget (which is what the W3C harness recorded as timeouts).
        // One line, then `Err` — the factory logs the fallback itself.
        if let Some(reason) = crate::core::tableau::hyper::fragment::unsupported_ontology(ontology)
        {
            log::warn!(
                "hypertableau fragment pre-scan declined this ontology (no engine work): {reason}"
            );
            return Err(crate::Error::reasoning(format!(
                "hypertableau fragment pre-scan: {reason}"
            )));
        }
        let mut config = HyperConfig::default();
        if let Some(timeout) = reasoning_timeout {
            config.timeout = Some(timeout);
        }
        match HyperTableauEngine::check_consistency_with_memory(ontology, config, max_memory_mb)? {
            HyperResult::Satisfiable(snapshot) => {
                let node_count = snapshot.node_concepts.len();
                Ok(Self {
                    state: TableauState::Satisfiable,
                    snapshot: Some(snapshot),
                    node_count,
                })
            }
            HyperResult::Unsatisfiable => Ok(Self {
                state: TableauState::Unsatisfiable,
                // §14.3: publish an unsat snapshot like the traditional runner
                // so every `satisfiable`-guarded reader (and the vacuous-truth
                // instance policy) takes the same branch on both engines.
                snapshot: Some(TableauSnapshot::unsatisfiable()),
                node_count: 0,
            }),
            HyperResult::Unknown(reason) => Err(crate::Error::reasoning(format!(
                "hypertableau M1 engine cannot decide this ontology: {reason}"
            ))),
        }
    }
}

impl TableauRunner for HyperTableauRunner {
    fn run(&mut self) -> Result<TableauState> {
        Ok(self.state)
    }

    fn get_node_count(&self) -> usize {
        self.node_count
    }

    fn get_backtrack_count(&self) -> usize {
        0
    }

    fn get_max_depth(&self) -> usize {
        0
    }

    fn is_consistent(&self) -> bool {
        !matches!(self.state, TableauState::Unsatisfiable)
    }

    fn is_completed(&self) -> bool {
        true
    }

    fn completed_snapshot(&self) -> Option<TableauSnapshot> {
        self.snapshot.clone()
    }

    fn engine_name(&self) -> &'static str {
        "hyper"
    }
}

/// Reasoning task types
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ReasoningTask {
    ConsistencyCheck,
    Satisfiability(ClassExpression),
    Subsumption {
        subclass: ClassExpression,
        superclass: ClassExpression,
    },
    Classification,
    Realisation,
    InstanceCheck {
        individual: Individual,
        class: ClassExpression,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ontology::{Axiom, Class, ClassAssertionAxiom, IRI, SubClassOfAxiom};

    fn class(name: &str) -> ClassExpression {
        ClassExpression::Class(Class::new(IRI::new(name)))
    }

    #[test]
    fn hyper_unsatisfiable_run_publishes_an_unsat_snapshot() {
        let mut ontology = Ontology::new();
        ontology.add_axiom(Axiom::SubClassOf(SubClassOfAxiom {
            id: 0,
            subclass: class("http://example.org/test#A"),
            superclass: ClassExpression::Class(Class::nothing()),
            annotations: Vec::new(),
        }));
        ontology.add_axiom(Axiom::ClassAssertion(ClassAssertionAxiom {
            id: 0,
            class: class("http://example.org/test#A"),
            individual: Individual::named(IRI::new("http://example.org/test#a")),
            annotations: Vec::new(),
        }));

        let factory = TableauFactory::new(ReasonerConfig::default()).expect("factory");
        let mut runner = factory
            .create_for_consistency_hyper(&ontology)
            .expect("hyper runner");
        assert_eq!(
            runner.run().expect("run"),
            TableauState::Unsatisfiable,
            "A ⊑ owl:Nothing + A(a) is inconsistent"
        );

        // §14.3: the hyper runner must publish an unsatisfiable snapshot just
        // like the traditional runner; `None` now means only "no run happened".
        let snapshot = runner
            .completed_snapshot()
            .expect("unsatisfiable runs must publish a snapshot");
        assert!(!snapshot.satisfiable);
        assert!(snapshot.edges.is_empty());
        assert!(snapshot.individual_nodes.is_empty());
        assert!(snapshot.data_edges.is_empty());
        assert!(snapshot.node_concepts.is_empty());

        let empty = TableauSnapshot::unsatisfiable();
        assert!(!empty.satisfiable);
        assert!(empty.node_concepts.is_empty());
    }
}
