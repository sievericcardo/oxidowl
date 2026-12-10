//! Tableau reasoning module
//!
//! This module provides a complete tableau-based reasoning system for
//! OWL 2 DL. The tableau is split into focused submodules for maintainability.

pub mod absorption;
pub mod builder;
pub mod clause_checker;
pub mod clause_index;
pub mod disjointness;
pub mod edge;
pub mod equivalence;
pub mod executor;
pub mod hyper;
pub mod incremental_checker;
pub mod node;
pub mod state;

pub use absorption::{AbsorbablePattern, AbsorptionStats, ClauseAbsorber};
pub use builder::TableauBuilder;
pub use clause_checker::{ClauseChecker, ClauseCheckerConfig, ClauseViolation};
pub use clause_index::{ClauseIndex, IndexStatistics};
pub use disjointness::DisjointnessMap;
pub use edge::{PropertyInclusion, TableauEdge};
pub use equivalence::{ConceptId, EquivalenceClosure};
pub use executor::TableauExecutor;
pub use incremental_checker::{
    CacheStatistics, CachedCheckResult, ChangeTracker, CheckResultCache, NodeFingerprint,
};
pub use node::{ConceptLabel, NodeId, NodeStatus, NodeType, RoleLabel, TableauNode};
pub use state::{Clash, ClashDetector, ClashType, Priority, TableauState, TableauStatistics};

use crate::{
    Error, Result,
    config::{BlockingStrategy as ConfigBlockingStrategy, ReasoningConfig, TableauConfig},
    core::{
        completion::{CompletionStrategy, RuleApplication},
        dependency::DependencySet,
        expansion::DefaultExpansionStrategy,
        fast_hash::FastBuildHasher,
    },
    ontology::{ClassExpression, Ontology},
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
};

/// E32: cap on the number of distributed conjunction branches produced when an
/// intersection antecedent contains union operands. Prevents an adversarial
/// `(A₁ ⊔ B₁) ⊓ … ⊓ (Aₙ ⊔ Bₙ) ⊑ F` from turning registration into 2ⁿ rules.
///
/// **Optimisation only.** Above the cap the literal antecedent is registered
/// instead of the distributed branches. That is still complete because
/// [`Tableau::node_satisfies_expression`] evaluates a union operand
/// semantically (`E ⊨ E ⊔ D`): the literal rule fires whenever the node's
/// labels satisfy every conjunct, distributed or not. The cap and its warning
/// can therefore only cost work, never change a verdict.
const MAX_DISTRIBUTED_ANTECEDENT_BRANCHES: usize = 256;

/// E28: largest object/data cardinality bound (`n` in `≥nR.C`, `≤nR.C`,
/// `=nR.C`, `=nP.D`, …) the reasoning engines will attempt.
///
/// Both engines enforce this **same** constant:
///
/// * the hyper engine's fragment parser (`hyper/support.rs`) rejects a larger
///   bound at parse time and the fragment guard declines with `Unknown`, so
///   the dialectic never reaches the witness/`neq` allocator;
/// * the traditional executor returns a reasoning error before creating the
///   witnesses or the pairwise inequalities.
///
/// **Why 10 000?** A `≥n` expansion certifies its created witnesses pairwise
/// distinct, i.e. `n(n−1)/2` inequalities. At 10 000 that is already ~50 M
/// pairs, far more than the default 500 000-fact hyper budget — so the
/// in-loop budget check (not the cap itself) normally stops such a bound
/// early. The cap is deliberately far above the cardinalities real
/// ontologies use (the ORE/benchmark corpus stays in single digits) while low
/// enough that the *stated* worst case is bounded and the process cannot be
/// driven to multi-gigabyte memory by an adversarial literal.
///
/// **Do not lower this to a "typical" value:** bounds at or below the cap keep
/// their existing semantics on both engines.
pub const MAX_CARDINALITY_BOUND: u32 = 10_000;

/// E26: discriminator pre-filter for the expression-keyed forward index.
///
/// Buckets by the antecedent's *top constructor* plus role/IRI (design §12.7),
/// so a label lookup is one small-enum hash plus (typically empty) bucket
/// work, never a scan over the rule set. `Unsupported` is never populated
/// (§12.4: data restrictions / `ObjectOneOf` antecedents are out of scope).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum RuleDisc {
    And,
    Or,
    Not,
    Some(Arc<str>),
    All(Arc<str>),
    HasValue(Arc<str>),
    HasSelf(Arc<str>),
    /// Data-property has-value antecedent (`DataHasValue(P, lit)`), keyed by
    /// the data-property IRI. A separate variant from [`Self::HasValue`] so
    /// an object- and a data-property IRI can never share a bucket.
    DataHasValue(Arc<str>),
    MinCard(Arc<str>),
    MaxCard(Arc<str>),
    ExactCard(Arc<str>),
    Unsupported,
}

impl RuleDisc {
    fn of(expr: &ClassExpression) -> Self {
        match expr {
            ClassExpression::ObjectIntersectionOf(_) => RuleDisc::And,
            ClassExpression::ObjectUnionOf(_) => RuleDisc::Or,
            ClassExpression::ObjectComplementOf(_) => RuleDisc::Not,
            ClassExpression::ObjectSomeValuesFrom { property, .. } => {
                role_disc_key(property).map_or(RuleDisc::Unsupported, RuleDisc::Some)
            }
            ClassExpression::ObjectAllValuesFrom { property, .. } => {
                role_disc_key(property).map_or(RuleDisc::Unsupported, RuleDisc::All)
            }
            ClassExpression::ObjectHasValue { property, .. } => {
                role_disc_key(property).map_or(RuleDisc::Unsupported, RuleDisc::HasValue)
            }
            ClassExpression::ObjectHasSelf { property } => {
                role_disc_key(property).map_or(RuleDisc::Unsupported, RuleDisc::HasSelf)
            }
            ClassExpression::ObjectMinCardinality { property, .. } => {
                role_disc_key(property).map_or(RuleDisc::Unsupported, RuleDisc::MinCard)
            }
            ClassExpression::ObjectMaxCardinality { property, .. } => {
                role_disc_key(property).map_or(RuleDisc::Unsupported, RuleDisc::MaxCard)
            }
            ClassExpression::ObjectExactCardinality { property, .. } => {
                role_disc_key(property).map_or(RuleDisc::Unsupported, RuleDisc::ExactCard)
            }
            // Handoff C — `DataHasValue` is label-matchable like its object
            // twin, so it gets its own bucket: without it,
            // `SubClassOf(DataHasValue(P, v), C)` built no forward rule at
            // all and `C(a)` was never derived (W3C
            // `inconsistent-integer-filler`). The remaining data shapes and
            // enumerations stay out of scope — their buckets remain
            // unpopulated (`Unsupported` below).
            ClassExpression::DataHasValue {
                property: crate::ontology::DataPropertyExpression::DataProperty(p),
                ..
            } => RuleDisc::DataHasValue(Arc::from(p.iri.as_str())),
            ClassExpression::Class(_)
            | ClassExpression::ObjectOneOf(_)
            | ClassExpression::DataSomeValuesFrom { .. }
            | ClassExpression::DataAllValuesFrom { .. }
            | ClassExpression::DataMinCardinality { .. }
            | ClassExpression::DataMaxCardinality { .. }
            | ClassExpression::DataExactCardinality { .. } => RuleDisc::Unsupported,
        }
    }
}

/// Canonical role key for a discriminator: inverse roles are normalised to
/// the same `inv(...)` form [`RoleLabel::Inverse`] uses so a rule registered
/// on `∃R⁻.C` and a label carrying the same expression share one bucket.
fn role_disc_key(property: &crate::ontology::ObjectPropertyExpression) -> Option<Arc<str>> {
    use crate::ontology::ObjectPropertyExpression;
    match property {
        ObjectPropertyExpression::ObjectProperty(prop) => Some(Arc::from(prop.iri.as_str())),
        ObjectPropertyExpression::InverseObjectProperty(prop) => {
            Some(Arc::from(format!("inv({})", prop.iri).as_str()))
        }
        ObjectPropertyExpression::PropertyChain(_) => None,
    }
}

/// One structurally-keyed forward rule: `antecedent → consequents`.
///
/// Identity is the full `ClassExpression` tree (structural `Eq`/`Hash`), not
/// its `Display` string and not a hash of a normalised shape — see §12.2.
#[derive(Debug, Clone)]
struct RuleEntry {
    antecedent: ClassExpression,
    consequents: Vec<ClassExpression>,
}

/// E33: the antecedent shape of a rule that must be evaluated against the
/// node's **role successors** (or the node's own nominal label) at the
/// saturation fixpoint, because the antecedent is not — and cannot reliably be
/// made — a label on the node.
///
/// A pure label-based rule (E26's expression index) only fires when the node
/// already carries the whole restriction as a `Complex` label. That misses the
/// traditional-engine gaps E33 records:
///
/// - `∃R.C ⊑ A` with `R(a,b)`, `C(b)`: no node carries `∃R.C` as a label, but
///   `a` really does have an `R`-successor in `C`;
/// - `≥2 R.C ⊑ D` with `A ⊑ ≥2 R.C`, `A(i)`: the `AtLeast` rule materialises
///   the two `C`-successors, and the count — not a label — satisfies the
///   antecedent;
/// - `{a} ⊑ C` / `∃R.{a} ⊑ C`-style nominally-anchored antecedents, whose
///   witness is a `Nominal` label rather than a `Complex(ObjectOneOf(..))`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ComplexAntecedentKind {
    /// `∃R.C` (also used for `ObjectHasValue(R, a)`, represented as
    /// `∃R.{a}` with a nominal filler).
    Some { filler: ClassExpression },
    /// `≥n R.C`.
    MinCard {
        cardinality: u32,
        filler: ClassExpression,
    },
    /// `{a₁, …, aₙ}` in antecedent position: satisfied by a node carrying any
    /// of the enumerated nominal labels.
    Nominal {
        individuals: Vec<crate::ontology::Individual>,
    },
}

/// E33: one post-saturation rule. The role (for the role-anchored kinds) is
/// the map key, so evaluation only touches the successors of roles that
/// actually have a rule.
#[derive(Debug, Clone)]
struct ComplexAntecedentRule {
    kind: ComplexAntecedentKind,
    consequents: Vec<ClassExpression>,
}

/// True for data-property restriction expressions (E26 out of scope, §12.4).
fn is_data_restriction(expr: &ClassExpression) -> bool {
    matches!(
        expr,
        ClassExpression::DataSomeValuesFrom { .. }
            | ClassExpression::DataAllValuesFrom { .. }
            | ClassExpression::DataHasValue { .. }
            | ClassExpression::DataMinCardinality { .. }
            | ClassExpression::DataMaxCardinality { .. }
            | ClassExpression::DataExactCardinality { .. }
    )
}

/// Project a `ConceptLabel` onto the antecedent shape the expression index is
/// keyed by (§12.2 lookup side). `Atomic`/`NegatedAtomic` are mapped to their
/// class-expression form defensively (hyper heads mint them); `Nominal` and
/// `DataValue` have no antecedent.
fn label_antecedent(label: &ConceptLabel) -> Option<std::borrow::Cow<'_, ClassExpression>> {
    use crate::ontology::{Class, IRI};
    match label {
        ConceptLabel::Complex(expr) => Some(std::borrow::Cow::Borrowed(expr.as_ref())),
        ConceptLabel::Atomic(name) => Some(std::borrow::Cow::Owned(ClassExpression::Class(
            Class::new(IRI::new(name)),
        ))),
        ConceptLabel::NegatedAtomic(name) => Some(std::borrow::Cow::Owned(
            ClassExpression::ObjectComplementOf(Box::new(ClassExpression::Class(Class::new(
                IRI::new(name),
            )))),
        )),
        _ => None,
    }
}

/// Main tableau structure
pub struct Tableau {
    /// All nodes in the tableau
    pub nodes: Vec<TableauNode>,

    /// All edges between nodes
    pub edges: Vec<TableauEdge>,

    /// Current state of the tableau
    pub state: TableauState,

    /// Clash detection system
    pub clash_detector: ClashDetector,

    /// Execution statistics
    pub statistics: TableauStatistics,

    /// Configuration for tableau expansion
    pub config: TableauConfig,

    /// Pending rule applications (priority queue)
    pub pending_queue: Arc<VecDeque<RuleApplication>>,

    /// Completion strategy
    pub completion_strategy: CompletionStrategy,

    /// Blocking strategy selected from the reasoning configuration.
    /// The executor uses this to build a `BlockingChecker` via
    /// `crate::core::blocking::BlockingStrategy::create_checker`.
    pub blocking_strategy: ConfigBlockingStrategy,

    /// Expansion strategy
    pub expansion_strategy: DefaultExpansionStrategy,

    /// Clause checker for DL clause validation (optional)
    pub clause_checker: Option<ClauseChecker>,

    /// Clause index for fast lookup (optional)
    pub clause_index: Option<ClauseIndex>,

    /// Reference to the ontology for querying axioms during reasoning
    pub ontology: Arc<Ontology>,

    /// Phase C: pre-extracted `RBox` (role-axiom) data, built **once** from
    /// `ontology.axioms()` on the first [`executor::TableauExecutor`] `RBox` sweep
    /// and shared (`Arc`) across every subsequent sweep of this tableau run.
    ///
    /// The ontology is immutable for the lifetime of a tableau (the `Arc` is
    /// fixed at construction), so the cache is never invalidated by expansion;
    /// [`Tableau::load_ontology`] clears it defensively in case a caller reloads
    /// different axioms into an existing tableau.
    pub(crate) rbox_cache: Option<Arc<executor::RBoxCache>>,

    /// Concept cache for performance
    concept_cache: HashMap<String, ConceptLabel>,

    /// Role cache for performance
    role_cache: HashMap<String, RoleLabel>,

    /// Individual mapping
    individual_map: HashMap<String, NodeId>,

    /// Backtrack stack for non-deterministic choices
    backtrack_stack: Vec<BacktrackPoint>,

    /// Nodes that received new concepts since the last clash detection pass.
    /// Used to limit `detect_clashes` to only the nodes that changed.
    pub dirty_nodes: Vec<NodeId>,

    /// Concept unfolding rules: maps a named-class IRI string to a list of complex class
    /// expressions that the class is subsumed by (from `SubClassOf` and `EquivalentClasses` axioms).
    /// Used to propagate existential restrictions to individual nodes when a `ClassAssertion` is
    /// processed (the forward direction of `A ≡ ∃R.C` or `A ⊑ ∃R.C`).
    pub concept_unfolding_rules: HashMap<String, Vec<ClassExpression>>,

    /// E26: expression-keyed forward rules for complex antecedents (design
    /// §12.2). Partitioned from [`Self::concept_unfolding_rules`]: named
    /// antecedents live only in the legacy IRI map, complex ones only here.
    expression_rules: HashMap<RuleDisc, Vec<RuleEntry>, FastBuildHasher>,

    /// E33: post-saturation rules whose antecedent is a **role successor**
    /// shape (`∃R.C`, `≥n R.C`, `∃R.{a}`), indexed by role name. Evaluated at
    /// the completion-loop fixpoint by
    /// [`Self::evaluate_complex_antecedent_rules`], never as a label match.
    complex_antecedent_rules: HashMap<Arc<str>, Vec<ComplexAntecedentRule>, FastBuildHasher>,

    /// E33: post-saturation rules whose antecedent is a bare nominal
    /// (`{a} ⊑ C`, including the reverse direction of `A ≡ {a}`). They have no
    /// role, so they are a short linear list evaluated against the node's own
    /// `Nominal` labels.
    nominal_antecedent_rules: Vec<ComplexAntecedentRule>,

    /// E26: gates exactly the §12.3.1 drain and the §12.3.5 fold-gate
    /// widening. `true` for traditional runs (the default); the hyper engine
    /// and its test harness set it `false` **before** `load_ontology`, making
    /// every hyper mutation path byte-identical to the pre-E26 behaviour.
    expression_forward_chaining: bool,

    /// Inequality atoms between tableau nodes (workstream A3).
    ///
    /// A pair `(a, b)` (stored normalised so `a < b`) records that nodes `a` and `b` denote
    /// distinct individuals. Two nodes marked unequal must never be merged by an `AtMost` rule.
    /// Fresh successors created by the same AtLeast/Exact rule are marked pairwise unequal.
    pub inequalities: HashSet<(NodeId, NodeId)>,

    /// Journal of node merges in application order (workstream A3).
    ///
    /// Every `merge_nodes` call appends a [`MergeRecord`] capturing the pre-merge state of the
    /// two nodes and the edge redirections. When backtracking over a non-deterministic `AtMost`
    /// merge choice, merges performed since the choice point are undone in reverse order.
    pub merge_log: Vec<MergeRecord>,

    /// Negative object property assertions (workstream A5): `¬R(a, b)` records.
    ///
    /// Stored as `(canonical role name, source individual name, target individual name)`.
    /// Individual *names* (the Display strings of the individuals) are stored instead of node
    /// ids so the records survive node merges: the executor resolves the names through
    /// `individual_map` on every `RBox` pass, which yields the current representative node of
    /// each individual after SameIndividual/functional merging. The `RBox` pass then:
    ///  - raises a clash if an `R`-edge between the two current nodes appears, and
    ///  - raises a clash if the two individuals have collapsed to the *same* node (the
    ///    negative assertion's `a ≠ b` consequence), e.g. under `SameIndividual`.
    pub negative_object_assertions: Vec<(String, String, String)>,

    /// Negative data property assertions (F-03): `¬P(a, v)` records.
    ///
    /// Stored as `(canonical data-property name, source individual name, literal)` — the
    /// individual's Display string (the `individual_map` key) and the asserted literal,
    /// so the records survive node merges exactly like
    /// [`Self::negative_object_assertions`]. The executor's `RBox` sweep resolves the
    /// name to the current representative node on every iteration and raises a
    /// `Clash::Datatype` when a data successor of that node carries an equal literal
    /// (`DatatypeValidator::literal_values_equal`) for a property that *implies* the
    /// negated one (sub/equivalent data properties included). Like the object twin the
    /// list is append-only after load, so it needs no backtracking snapshot.
    pub negative_data_assertions: Vec<(String, String, crate::ontology::Literal)>,

    /// Concrete-domain (datatype) validator (workstream A4).
    ///
    /// Holds the `DatatypeDefinition` axioms of the loaded ontology and provides the
    /// value-space helpers used by the datatype rules: concrete-literal generation, facet
    /// evaluation, value equality, and range membership.
    pub datatype_validator: crate::core::reasoner::datatype_validation::DatatypeValidator,

    /// Phase D: monotone revision over everything blocking decisions depend on —
    /// the node set (ids) and every node's label set. Bumped by
    /// [`Tableau::touch_label_revision`] on node creation, node truncation
    /// (backtracking), every genuinely-new concept insertion, merge label clears
    /// and backtrack label restores. Edge mutations deliberately do **not** bump
    /// it: [`executor::TableauExecutor::update_blocking`] recomputes the O(n²)
    /// blocking comparisons only when this has moved past `blocking_revision`, so
    /// edge-only iterations (role closure, property chains, All-rule successor
    /// links) keep the flags the last recomputation produced.
    pub label_revision: u64,

    /// `label_revision` as observed by the last blocking recomputation — the
    /// executor's bookkeeping counterpart of [`Tableau::label_revision`]
    /// (Phase D skip). Only [`executor::TableauExecutor`] writes it.
    pub(crate) blocking_revision: u64,

    /// Phase D2: fingerprint of the *blocking-relevant* node state as observed
    /// by the last blocking recomputation (`None` before the first one).
    ///
    /// [`Tableau::label_revision`] also bumps when only a `Root`/`Nominal`
    /// node's labels move — and neither of those can ever be read by a blocking
    /// decision (they are neither blocker candidates nor blockable, see
    /// `blocking::may_be_blocker`/`may_be_blocked`). This fingerprint folds
    /// only what the pairwise scan actually depends on (node count, and for
    /// every blocker-eligible node its `node_type` + `label_version`), so
    /// passes whose only input change was a TBox-encoding label can be skipped
    /// too. Only [`executor::TableauExecutor`] writes it.
    pub(crate) blocking_content_fingerprint: Option<u64>,
    /// Search-state memo for the traditional DFS (visited-on-entry).
    ///
    /// Nominal-merge choice points can reach the *same* tableau state through
    /// different decision orders (W3C `WebOnt-description-logic-501/502` revisit
    /// identical states thousands of times — ~240k backtracks for a 21-node
    /// tableau). Every state is recorded when a backtrack-apply enters it; a
    /// re-entry is pruned because a state that is not on the current path has
    /// already had its subtree exhausted, and one that *is* on the path is a
    /// cycle — either way re-exploring it cannot change the verdict. Keyed on
    /// the semantic state (node labels + types, edges, inequalities, identity
    /// map); queue order is deliberately excluded (it only affects the order
    /// the same reachable states are enumerated in).
    pub(crate) visited_states: std::collections::HashSet<u64>,

    /// Phase E: per-node `label_version` as of that node's last clause check.
    ///
    /// [`executor::TableauExecutor::check_clause_violations`] only calls
    /// `ClauseChecker::check_node` for nodes whose [`TableauNode::label_version`]
    /// has moved past the recorded value (or that have no entry yet — newly
    /// created nodes are always checked). Sound because a per-node clause can
    /// only become violated when *that node's* label set changes: every
    /// per-node check (`check_deterministic_clauses*`, `check_negative_clauses*`,
    /// `check_disjointness_violations`) reads only `node.concepts`, and every
    /// label mutation bumps `label_version`. Cleared on backtracking and on
    /// ontology reload so recycled node ids can never look "already checked".
    pub(crate) clause_check_versions: HashMap<NodeId, u64, FastBuildHasher>,

    /// Phase E: roles for which some node already has **two** successors or
    /// some target already has **two** predecessors.
    ///
    /// [`executor::TableauExecutor::apply_role_rules`] runs the
    /// `merge_forced_equal_successors` / `merge_forced_equal_predecessors`
    /// scans only for functional / inverse-functional roles present in this
    /// set: a role with ≤ 1 successor per node (and ≤ 1 predecessor per
    /// target) has nothing to merge, and those scans are O(nodes)/O(edges)
    /// per role per loop iteration. The set is an *over*-approximation on
    /// purpose (edge duplicates and clashed nodes can only add roles), so a
    /// stale entry costs one no-op pass, never a missed merge.
    pub multi_successor_roles: HashSet<String, FastBuildHasher>,

    /// **Phase G** — fingerprint of the tableau state the RBox pass
    /// ([`TableauExecutor::apply_role_rules`](crate::core::tableau::executor::TableauExecutor))
    /// read the last time it ran to completion, i.e. "the state we already fully
    /// processed". The pass re-runs whenever the recomputed fingerprint differs;
    /// an equal one means re-deriving could not produce anything new. Recomputed
    /// from authoritative state on every call — no incremental maintenance, so it
    /// cannot desynchronise (see `TableauExecutor::role_pass_fingerprint` for the
    /// read-set audit behind that claim).
    pub role_pass_fingerprint: Option<u64>,

    /// **Phase G** — fingerprint of the identity state
    /// (`individual_map` + every node's `label_version`, i.e. the whole nominal
    /// labelling) as of the last *clean* evaluation of the ground equality
    /// constraints (`:- [a == b]`, from `DifferentIndividuals`). `None` means "must
    /// re-evaluate". Those constraints are a pure function of that state, so an
    /// unchanged fingerprint can only yield the same answer again; `None` is also
    /// forced whenever a violation was actually found, so a clash is never masked.
    pub ground_eq_fingerprint: Option<u64>,

    /// Nodes that already used their *one* post-blocking rule drain
    /// (`update_blocking`'s pending-gate unblocks a blocked node exactly once,
    /// so its pre-block queue runs — W3C `dl-035`/`dl-613` — while a cyclic
    /// `TBox`'s chained work stays blocked and the search keeps its termination
    /// guarantee — W3C `Consistent-but-all-unsat`/`dl-905` never settled with
    /// an unconditional unblock). Entries are pruned when nodes are truncated
    /// (recycled ids) in `attempt_backtrack`.
    pub block_drain_used: HashSet<NodeId, FastBuildHasher>,

    /// `(target node, role)` → number of incoming edges, backing the
    /// predecessor half of [`Tableau::multi_successor_roles`]. Maintained in
    /// [`Tableau::add_edge`] and rebuilt from the edge list by
    /// [`Tableau::rebuild_multi_successor_roles`] (backtracking, merges).
    pub(crate) role_predecessor_counts: HashMap<(NodeId, Arc<str>), u32, FastBuildHasher>,
}

/// A backtrack point for handling non-deterministic choices
#[derive(Debug, Clone)]
pub struct BacktrackPoint {
    /// ID of this backtrack point
    pub id: usize,

    /// Node where the choice was made
    pub node_id: NodeId,

    /// The choice that was made
    pub choice: Choice,

    /// State before the choice
    pub saved_state: SavedState,

    /// Dependencies at this point
    pub dependencies: Arc<DependencySet>,
}

/// Types of non-deterministic choices
#[derive(Debug, Clone)]
pub enum Choice {
    /// Disjunction choice (C ⊔ D)
    Disjunction {
        /// The concepts to choose from
        concepts: Vec<ConceptLabel>,
        /// Index of chosen concept
        chosen_index: usize,
    },

    /// At-most merging choice (workstream A3)
    AtMostMerge {
        /// Node where the `≤n R.C` / `≤n P.D` constraint lives
        node_id: NodeId,
        /// Canonical role name of the constrained property
        role: String,
        /// Display form of the filler (used to re-identify the constraint on backtracking)
        filler: String,
        /// The maximum number of distinct successors allowed
        max_count: usize,
        /// Whether this is a data-property constraint (data range filler) or an object one
        is_data: bool,
        /// Candidate (survivor, merged-away) node pairs for the next merge
        candidates: Vec<(NodeId, NodeId)>,
        /// Index into `candidates` that has been tried
        tried: usize,
    },

    /// Forced-equality merging choice (workstream A5).
    ///
    /// Raised by the functional / inverse-functional / `HasKey` `RBox` rules when two nodes are
    /// forced to denote the same individual. Unlike `AtMostMerge`, the *equality* is
    /// deterministic — there is no alternative model where the nodes stay distinct — so the
    /// only freedom is *which* node survives the merge. `candidates` lists the survivor
    /// orderings to try; backtracking over this choice retries the alternative survivor.
    FunctionalMerge {
        /// Candidate (survivor, merged-away) node pairs, tried in order
        candidates: Vec<(NodeId, NodeId)>,
        /// Index into `candidates` that has been tried
        tried: usize,
    },

    /// Multi-member nominal membership choice (F-01, `ObjectOneOf` with n ≥ 2).
    ///
    /// `x ∈ {a₁..aₙ}` is the *disjunction* `x = a₁ ∨ … ∨ x = aₙ`, not a conjunction of
    /// equalities: the NOMINAL rule merges `x` into one member and journals the remaining
    /// `(survivor, source)` pairs, so a clash under `x = aₖ` retries the next member. Each
    /// alternative is a genuinely different model — unlike [`Choice::FunctionalMerge`],
    /// whose two entries are orderings of the *same* equality.
    NominalMerge {
        /// Candidate `(member node, merged-away node)` pairs, tried in deterministic
        /// (member `Display`) order
        candidates: Vec<(NodeId, NodeId)>,
        /// Index into `candidates` that has been tried
        tried: usize,
    },

    /// Blocking choice
    Blocking {
        /// Node being blocked
        blocked_node: NodeId,
        /// Blocking node
        blocker: NodeId,
    },
}

/// Saved state for backtracking
#[derive(Debug, Clone)]
pub struct SavedState {
    /// Number of nodes at this point
    pub node_count: usize,

    /// Number of edges at this point
    pub edge_count: usize,

    /// Pending queue state — Arc-wrapped for O(1) snapshot cost (copy-on-write)
    pub pending_queue: Arc<VecDeque<RuleApplication>>,

    /// Inequality atoms at this point (normalised `(a, b)` pairs, `a < b`)
    pub inequalities: HashSet<(NodeId, NodeId)>,

    /// Individual→node map at this point
    pub individual_map: HashMap<String, NodeId>,

    /// Number of merge records in `Tableau::merge_log` at this point
    pub merge_log_len: usize,

    /// The concept label set of every node at snapshot time (index-aligned with
    /// `nodes[..node_count]`). Restored on backtrack so non-deterministic choices
    /// (e.g. OR-rule disjunct additions) are genuinely undone — truncating the
    /// node/edge lists alone cannot revert a concept added to a pre-existing node.
    pub node_concepts: Vec<HashSet<ConceptLabel>>,
}

/// A single node-merge operation recorded for backtracking (workstream A3).
///
/// `merge_nodes` merges `source` into `target`: source's concepts are copied into target,
/// edges pointing at/from `source` are redirected to `target`, and `source` is cleared and
/// marked clashed. This record snapshots the pre-merge state so `Tableau::undo_merges` can
/// reverse the operation exactly when backtracking over a merge choice.
#[derive(Debug, Clone)]
pub struct MergeRecord {
    /// The surviving node
    pub target: NodeId,
    /// The node that was merged away
    pub source: NodeId,
    /// Target's concept set before the merge
    pub target_concepts: HashSet<ConceptLabel>,
    /// Source's concept set before the merge
    pub source_concepts: HashSet<ConceptLabel>,
    /// Target's concept dependencies before the merge
    pub target_dependencies: HashMap<ConceptLabel, Arc<DependencySet>>,
    /// Source's concept dependencies before the merge
    pub source_dependencies: HashMap<ConceptLabel, Arc<DependencySet>>,
    /// Target's node type before the merge
    pub target_node_type: NodeType,
    /// Source's node type before the merge
    pub source_node_type: NodeType,
    /// Target's status before the merge
    pub target_status: NodeStatus,
    /// Source's status before the merge
    pub source_status: NodeStatus,
    /// Edge indices whose `from`/`to` pointed at `source`, with their pre-merge values
    pub edge_changes: Vec<(usize, NodeId, NodeId)>,
}

impl Tableau {
    /// Create a new tableau with the given configuration and ontology
    #[must_use]
    pub fn new(config: ReasoningConfig, ontology: Arc<Ontology>) -> Self {
        // One wiring point for the shared concrete-domain validator: the core
        // / CLI default is strict (`false`); the OWLAPI factory sets `true`.
        let ignore_unsupported_datatypes = config.ignore_unsupported_datatypes;
        Self {
            nodes: Vec::new(),
            edges: Vec::new(),
            state: TableauState::Unknown,
            clash_detector: ClashDetector::new(),
            statistics: TableauStatistics::new(),
            config: TableauConfig {
                max_depth: config.max_expansion_depth,
                timeout: config.timeout,
                max_memory_mb: config.max_memory_mb,
                blocking_enabled: true,
                optimization_enabled: true,
                rdf11_mode: false,                // RDF-star enabled by default
                quoted_triple_reasoning_depth: 2, // Allow 2 levels of nesting
                enable_clause_optimization: true, // Enable clause optimization by default
            },
            pending_queue: Arc::new(VecDeque::new()),
            completion_strategy: CompletionStrategy::default(),
            blocking_strategy: config.blocking_strategy,
            expansion_strategy: DefaultExpansionStrategy::default(),
            clause_checker: None, // Will be populated when ontology is loaded
            clause_index: None,   // Will be populated when ontology is loaded
            ontology,
            rbox_cache: None,
            concept_cache: HashMap::new(),
            role_cache: HashMap::new(),
            individual_map: HashMap::new(),
            backtrack_stack: Vec::new(),
            concept_unfolding_rules: HashMap::new(),
            expression_rules: HashMap::default(),
            complex_antecedent_rules: HashMap::default(),
            nominal_antecedent_rules: Vec::new(),
            expression_forward_chaining: true,
            dirty_nodes: Vec::new(),
            inequalities: HashSet::new(),
            merge_log: Vec::new(),
            negative_object_assertions: Vec::new(),
            negative_data_assertions: Vec::new(),
            datatype_validator: crate::core::reasoner::datatype_validation::DatatypeValidator::new(
            )
            .with_ignore_unsupported_datatypes(ignore_unsupported_datatypes),
            label_revision: 0,
            blocking_revision: 0,
            blocking_content_fingerprint: None,
            visited_states: std::collections::HashSet::new(),
            clause_check_versions: HashMap::default(),
            multi_successor_roles: HashSet::default(),
            role_pass_fingerprint: None,
            ground_eq_fingerprint: None,
            block_drain_used: HashSet::default(),
            role_predecessor_counts: HashMap::default(),
        }
    }

    /// Phase D: record a change to the blocking inputs (node set or labels).
    ///
    /// [`executor::TableauExecutor::update_blocking`] skips its pairwise
    /// comparison pass while `label_revision == blocking_revision` (and, when
    /// only `Root`/`Nominal` labels moved, through the Phase-D2
    /// `blocking_content_fingerprint`); every mutation that could change a
    /// blocking decision — node creation,
    /// node truncation, a new concept label, a merge clearing labels, a
    /// backtrack restoring them — must call this. Bumping more often than
    /// strictly necessary is safe (it only costs one extra recomputation);
    /// *missing* a bump would leave stale blocking flags.
    #[inline]
    pub(crate) fn touch_label_revision(&mut self) {
        self.label_revision = self.label_revision.wrapping_add(1);
    }

    /// Insert `concept` directly into `node_id`'s label set (the ontology-loading
    /// path in [`Self::process_axiom`]), bumping [`Self::label_revision`] when the
    /// set actually grew (Phase D).
    fn seed_concept(&mut self, node_id: NodeId, concept: ConceptLabel) {
        let inserted = self.nodes.get_mut(node_id).is_some_and(|node| {
            let inserted = node.concepts.insert(concept);
            if inserted {
                node.touch_labels();
            }
            inserted
        });
        if inserted {
            // Dirty-drive the node so `detect_clashes` re-scans it: seeded
            // labels (superclass-chase targets, ABox seeds added mid-search)
            // can create a complementary/disjoint pair exactly like a queued
            // label does, and without this mark the pair stayed latent — the
            // tableau completed "Satisfiable" with a contradiction already on
            // the node (W3C `Consistent-but-all-unsat`: the `b ⊓ c` probe
            // witness on disjoint `b`/`c` never clashed).
            self.dirty_nodes.push(node_id);
            self.touch_label_revision();
        }
    }

    /// Companion labels that are semantically entailed by `label` and that
    /// the expansion machinery cannot derive on its own — one entry per
    /// *conjunct* the label implies (all of them must be seeded):
    ///
    /// * `¬(C₁⊔…⊔Cₙ)  ⇒  ¬C₁, …, ¬Cₙ` — without these an opaque
    ///   complement-of-union label never clashes with its members: W3C
    ///   `WebOnt-description-logic-001` (`a ⊑ ¬(b⊔c)` on the `a ⊓ b` OR-branch
    ///   completed "Satisfiable" with `b` right there);
    /// * `¬(C₁⊓…⊓Cₙ)  ⇒  ¬C₁⊔…⊔¬Cₙ` — one disjunctive label, expanded by the
    ///   OR rule with its existing backtracking;
    /// * `¬¬C          ⇒  C` (double negation);
    /// * numeric complements: `¬≥n ⇒ ≤(n−1)` (`¬≥0 ⇒ ⊥`), `¬≤n ⇒ ≥(n+1)`,
    ///   `¬=n ⇒ ≤(n−1)⊔≥(n+1)` (`¬=0 ⇒ ≥1`) — the tableau only expands
    ///   *positive* cardinalities, so a probe witness like `=1 R.⊤ ⊓ ¬≤1 R.⊤`
    ///   (the `=1p ⊑ ≤1p` subsumption) needs the translation to clash
    ///   (W3C `WebOnt-cardinality-001..004`).
    ///
    /// Output is transitive: a translated label that is itself negated is
    /// expanded again (bounded by the expression depth), so the *seed* paths
    /// — which do not route additions back through the wrapper — are complete
    /// on their own. The original opaque label is never removed.
    fn label_translations(label: &ConceptLabel, node_id: NodeId) -> Vec<ConceptLabel> {
        // Root labels are clash- and clause-exempt TBox encodings; companion
        // labels there never participate in a clash and only make the root's
        // (fictional) expansion churn through ∀/∃ companions — W3C
        // `Consistent-but-all-unsat`'s entailment probes ran away for ever
        // with companions seeded on the root's GCI conjunctions. The real
        // derivations happen on ABox/witness nodes, which are unaffected.
        if node_id == 0 {
            return Vec::new();
        }
        let mut out: Vec<ConceptLabel> = Vec::new();
        let mut stack: Vec<ConceptLabel> = vec![label.clone()];
        while let Some(current) = stack.pop() {
            let ConceptLabel::Complex(expr) = &current else {
                continue;
            };
            let ClassExpression::ObjectComplementOf(inner) = expr.as_ref() else {
                continue;
            };
            match inner.as_ref() {
                ClassExpression::ObjectUnionOf(operands) => {
                    for op in operands {
                        let negated = ConceptLabel::Complex(Box::new(
                            ClassExpression::ObjectComplementOf(Box::new(op.clone())),
                        ));
                        // Record AND continue: `¬b`/`¬c` are final companions
                        // of `¬(b⊔c)` (recorded), while a nested member like
                        // `¬(x⊔y)` still has to expand further (stacked).
                        out.push(negated.clone());
                        stack.push(negated);
                    }
                }
                ClassExpression::ObjectIntersectionOf(operands) => {
                    out.push(ConceptLabel::Complex(Box::new(
                        ClassExpression::ObjectUnionOf(
                            operands
                                .iter()
                                .map(|op| ClassExpression::ObjectComplementOf(Box::new(op.clone())))
                                .collect(),
                        ),
                    )));
                }
                ClassExpression::ObjectComplementOf(deep) => {
                    let unnegated = ConceptLabel::Complex(Box::new((**deep).clone()));
                    out.push(unnegated.clone());
                    stack.push(unnegated);
                }
                // Quantifier duality, one direction only: `¬∃R.C ⇒ ∀R.¬C`
                // — the negated existential must reach the *existing*
                // successors, or a witness carrying `C` never clashes with it
                // (W3C `WebOnt-description-logic-004`: `Unsatisfiable ≡
                // ¬∃rx3.(c1⊓c2) ⊓ ∃rx3.c1 ⊓ ∃rx4.c2` needed
                // `∀rx3.¬(c1⊓c2)` on the node before the merged functional
                // witness could clash). The dual `¬∀R.C ⇒ ∃R.¬C` is
                // deliberately NOT translated: minting a counter-witness from
                // a negated universal re-derives itself through the
                // unfold/propagation cycle on equivalence-heavy inputs (W3C
                // `WebOnt-miscellaneous-001` grew fresh nodes for ever) and no
                // corpus fixture needs it — recorded as a residual. Data twin
                // included; the inner `¬C` resolves through the wrapper when
                // the produced label is added.
                ClassExpression::ObjectSomeValuesFrom { property, filler } => out.push(
                    ConceptLabel::Complex(Box::new(ClassExpression::ObjectAllValuesFrom {
                        property: property.clone(),
                        filler: Box::new(ClassExpression::ObjectComplementOf(Box::new(
                            (**filler).clone(),
                        ))),
                    })),
                ),
                ClassExpression::DataSomeValuesFrom { property, filler } => out.push(
                    ConceptLabel::Complex(Box::new(ClassExpression::DataAllValuesFrom {
                        property: property.clone(),
                        filler: crate::ontology::DataRange::DataComplementOf(Box::new(
                            filler.clone(),
                        )),
                    })),
                ),
                ClassExpression::ObjectMinCardinality {
                    property,
                    cardinality,
                    filler,
                } => out.push(if *cardinality == 0 {
                    Self::bottom_label()
                } else {
                    ConceptLabel::Complex(Box::new(ClassExpression::ObjectMaxCardinality {
                        property: property.clone(),
                        cardinality: *cardinality - 1,
                        filler: filler.clone(),
                    }))
                }),
                ClassExpression::ObjectMaxCardinality {
                    property,
                    cardinality,
                    filler,
                } => out.push(ConceptLabel::Complex(Box::new(
                    ClassExpression::ObjectMinCardinality {
                        property: property.clone(),
                        cardinality: *cardinality + 1,
                        filler: filler.clone(),
                    },
                ))),
                ClassExpression::DataMinCardinality {
                    property,
                    cardinality,
                    filler,
                } => out.push(if *cardinality == 0 {
                    Self::bottom_label()
                } else {
                    ConceptLabel::Complex(Box::new(ClassExpression::DataMaxCardinality {
                        property: property.clone(),
                        cardinality: *cardinality - 1,
                        filler: filler.clone(),
                    }))
                }),
                ClassExpression::DataMaxCardinality {
                    property,
                    cardinality,
                    filler,
                } => out.push(ConceptLabel::Complex(Box::new(
                    ClassExpression::DataMinCardinality {
                        property: property.clone(),
                        cardinality: *cardinality + 1,
                        filler: filler.clone(),
                    },
                ))),
                ClassExpression::ObjectExactCardinality {
                    property,
                    cardinality,
                    filler,
                } => out.push(if *cardinality == 0 {
                    ConceptLabel::Complex(Box::new(ClassExpression::ObjectMinCardinality {
                        property: property.clone(),
                        cardinality: 1,
                        filler: filler.clone(),
                    }))
                } else {
                    ConceptLabel::Complex(Box::new(ClassExpression::ObjectUnionOf(vec![
                        ClassExpression::ObjectMaxCardinality {
                            property: property.clone(),
                            cardinality: *cardinality - 1,
                            filler: filler.clone(),
                        },
                        ClassExpression::ObjectMinCardinality {
                            property: property.clone(),
                            cardinality: *cardinality + 1,
                            filler: filler.clone(),
                        },
                    ])))
                }),
                _ => {}
            }
        }
        out
    }

    /// The `owl:Nothing` label — the bottom clash marker for a non-Root node
    /// (used when a negated cardinality is unsatisfiable outright, e.g. `¬≥0`).
    fn bottom_label() -> ConceptLabel {
        ConceptLabel::Complex(Box::new(ClassExpression::Class(
            crate::ontology::Class::new(crate::ontology::IRI::new(
                crate::ontology::vocabulary::owl::NOTHING,
            )),
        )))
    }

    /// `owl:Thing` as a node label — every *individual* node carries it so
    /// `⊤ ⊑ φ` GCIs reach `ABox` nodes.
    ///
    /// `SubClassOf(owl:Thing, φ)` registers the forward rule
    /// `owl:Thing → φ` (keyed on this IRI), but no node ever used to carry
    /// the label, so the rule never fired anywhere: `⊤ ⊑ ≤1 R.⊤` was
    /// invisible to the traditional tableau and fixtures built on it stayed
    /// wrongly "consistent" (W3C `WebOnt-description-logic-617/626/630`).
    /// Root is exempt (it is a clash-exempt `TBox` encoding, and its own
    /// `Thing ⊓ ¬φ` seeds already provide the label there); data-value nodes
    /// are literals, not individuals, and never receive it.
    pub(crate) fn thing_label() -> ConceptLabel {
        ConceptLabel::Complex(Box::new(ClassExpression::Class(
            crate::ontology::Class::thing(),
        )))
    }

    /// Iteratively unfold a named class on `node_id` into its transitive
    /// superclass closure (named and complex, cardinality excluded), seeding
    /// each target label and queueing its expansion rule.
    ///
    /// Returns the **complex** labels it seeded (E26 §12.3.1 seeding
    /// mechanics) so the caller can feed them to [`Self::drain_expression_rules`]
    /// — the walk itself never consults the expression index.
    ///
    /// This is the `ABox` counterpart of the `TBox` clause machinery: a
    /// `ClassAssertion(A, i)` must make *every* named superclass of `A` (not
    /// just the immediate one) reach the individual's node, otherwise
    /// `A ⊑ B, B ⊑ owl:Nothing, A(i)` stays satisfiable, and a complex target
    /// such as `¬C` beyond the root must reach it too (`A ⊑ B, B ⊑ ¬C`).
    /// The walk is
    /// iterative (never recursive) so deep subclass chains cannot overflow the
    /// stack, and `visited` — pre-seeded with the root class — makes cyclic
    /// subclass axioms (`A ⊑ B, B ⊑ A`) terminate.
    fn unfold_named_superclasses(
        &mut self,
        node_id: NodeId,
        root: &ClassExpression,
    ) -> Result<Vec<ConceptLabel>> {
        let ClassExpression::Class(named_class) = root else {
            return Ok(Vec::new());
        };

        let root_iri = named_class.iri.to_string();
        let mut pending: Vec<ClassExpression> = self
            .concept_unfolding_rules
            .get(&root_iri)
            .cloned()
            .unwrap_or_default();
        let mut visited: HashSet<String> = HashSet::new();
        visited.insert(root_iri);
        let mut seeded_complex: Vec<ConceptLabel> = Vec::new();

        // Process in insertion order (a cursor, not `pop`): the ABox seeding order
        // is observable by the completion rules and some backtracking tests depend
        // on it. Newly discovered targets are appended after the current batch.
        let mut next = 0;
        while next < pending.len() {
            let expr = pending[next].clone();
            next += 1;
            if let ClassExpression::Class(super_class) = &expr {
                let super_iri = super_class.iri.to_string();
                if !visited.insert(super_iri.clone()) {
                    continue;
                }
                self.seed_concept(node_id, ConceptLabel::Complex(Box::new(expr.clone())));
                self.queue_rule_for_concept(node_id, &expr)?;
                // Chase every complex superclass target transitively, not
                // only named ones, so `A ⊑ B, B ⊑ ¬C` reaches `¬C` on the
                // ABox node (E20). Cardinality restrictions are narrowed —
                // see [`chase_target_allowed`]: inherited `≤n`/`=n` with
                // `n ≥ 1` stay excluded (the ORE fixture where explicit
                // anonymous individuals are pairwise non-mergeable made an
                // inherited bound clash spuriously), while inherited `≥n`
                // and `≤0`/`=0` are seeded because they can never report a
                // false clash. The root's own targets are seeded exactly as
                // before (they are already in `pending`).
                if let Some(next) = self.concept_unfolding_rules.get(&super_iri) {
                    pending.extend(
                        next.iter()
                            .filter(|target| chase_target_allowed(target))
                            .cloned(),
                    );
                }
                log::debug!(
                    "Unfolded concept {:?} to {:?} at node {}",
                    named_class.iri,
                    super_iri,
                    node_id
                );
            } else {
                let complex_label = ConceptLabel::Complex(Box::new(expr.clone()));
                self.seed_concept(node_id, complex_label.clone());
                self.queue_rule_for_concept(node_id, &expr)?;
                // `seed_concept` bypasses the wrapper that normally seeds
                // the label's semantically-entailed companions (De Morgan
                // `¬(b⊔c) ⇒ ¬b, ¬c`, numeric complements, …), so the walk
                // must expand them itself — otherwise an opaque
                // complement-of-connective target never clashes with the
                // members already on the node (W3C
                // `WebOnt-description-logic-001`: the `a ⊓ b` branch of
                // `Unsatisfiable ≡ (a⊓b)⊔…` completed "Satisfiable").
                let companions = Self::label_translations(&complex_label, node_id);
                for companion in companions {
                    let ConceptLabel::Complex(cexpr) = &companion else {
                        continue;
                    };
                    self.seed_concept(node_id, companion.clone());
                    self.queue_rule_for_concept(node_id, cexpr)?;
                    seeded_complex.push(companion);
                }
                seeded_complex.push(complex_label);
                log::debug!(
                    "Unfolded concept {:?} to {:?} at node {}",
                    named_class.iri,
                    expr,
                    node_id
                );
            }
        }

        Ok(seeded_complex)
    }

    /// Register one forward rule `ant → con` (E26 §12.2).
    ///
    /// Named antecedents keep the legacy IRI map byte-for-byte (insertion
    /// order, unfiltered first-level targets). Complex antecedents go to the
    /// discriminator-indexed expression map, minus the out-of-scope shapes
    /// (cardinality/data antecedents and consequents, §12.4).
    fn add_forward_rule(&mut self, ant: &ClassExpression, con: &ClassExpression) {
        if let ClassExpression::Class(named) = ant {
            self.concept_unfolding_rules
                .entry(named.iri.to_string())
                .or_default()
                .push(con.clone());
            return;
        }
        // E33: collect the antecedents that are evaluated against the node's
        // role successors / nominal label at the saturation fixpoint. This is
        // additive to the E26 expression index (whose label match remains a
        // fast, sound trigger when the restriction *is* present as a label).
        if self.expression_forward_chaining
            && !is_cardinality_restriction(con)
            && !is_data_restriction(con)
        {
            self.register_complex_antecedent_rule(ant, con);
        }
        // Consequent-side data/cardinality shapes stay out of scope (§12.4),
        // and cardinality *antecedents* belong to the E33 post-saturation
        // index — but a data antecedent must be able to reach the label-match
        // index (Handoff C): `DataHasValue(P, v) → C` had no other home and
        // was silently dropped. `RuleDisc::of` still marks every other data
        // shape `Unsupported`, so only `DataHasValue` actually registers.
        if is_cardinality_restriction(ant)
            || is_cardinality_restriction(con)
            || is_data_restriction(con)
        {
            return;
        }
        let disc = RuleDisc::of(ant);
        if matches!(disc, RuleDisc::Unsupported) {
            return;
        }
        let entries = self.expression_rules.entry(disc).or_default();
        if let Some(entry) = entries.iter_mut().find(|entry| entry.antecedent == *ant) {
            entry.consequents.push(con.clone());
        } else {
            entries.push(RuleEntry {
                antecedent: ant.clone(),
                consequents: vec![con.clone()],
            });
        }
    }

    /// E33: route `ant → con` into the post-saturation index when `ant` is a
    /// role-successor shape or a bare nominal. Returns without registering for
    /// any other shape.
    ///
    /// Index choice (§12.7 style): role-anchored rules are bucketed by the
    /// **role name** (inverse normalised by [`role_disc_key`]), so evaluation
    /// only walks the successors of roles that have at least one rule. The
    /// count of a `≥n` rule is stored on the rule, not on the key: one role
    /// bucket holds every threshold for that role and the per-node successor
    /// set is counted once per rule.
    fn register_complex_antecedent_rule(&mut self, ant: &ClassExpression, con: &ClassExpression) {
        match ant {
            ClassExpression::ObjectSomeValuesFrom { property, filler } => {
                let Some(role) = role_disc_key(property) else {
                    return;
                };
                self.push_complex_antecedent_rule(
                    role,
                    ComplexAntecedentKind::Some {
                        filler: filler.as_ref().clone(),
                    },
                    con,
                );
            }
            ClassExpression::ObjectHasValue { property, value } => {
                // `∃R.{a}` is the nominally-anchored existential: represent it
                // with the same kind and let successor evaluation read the
                // `Nominal` label the HasValue rule materialises.
                let Some(role) = role_disc_key(property) else {
                    return;
                };
                self.push_complex_antecedent_rule(
                    role,
                    ComplexAntecedentKind::Some {
                        filler: ClassExpression::ObjectOneOf(vec![value.clone()]),
                    },
                    con,
                );
            }
            ClassExpression::ObjectMinCardinality {
                property,
                cardinality,
                filler,
            } => {
                let Some(role) = role_disc_key(property) else {
                    return;
                };
                self.push_complex_antecedent_rule(
                    role,
                    ComplexAntecedentKind::MinCard {
                        cardinality: *cardinality,
                        filler: filler.as_ref().clone(),
                    },
                    con,
                );
            }
            ClassExpression::ObjectOneOf(individuals) => {
                let kind = ComplexAntecedentKind::Nominal {
                    individuals: individuals.clone(),
                };
                if let Some(existing) = self
                    .nominal_antecedent_rules
                    .iter_mut()
                    .find(|rule| rule.kind == kind)
                {
                    existing.consequents.push(con.clone());
                } else {
                    self.nominal_antecedent_rules.push(ComplexAntecedentRule {
                        kind,
                        consequents: vec![con.clone()],
                    });
                }
            }
            _ => {}
        }
    }

    /// Insert or extend one role-anchored post-saturation rule.
    fn push_complex_antecedent_rule(
        &mut self,
        role: Arc<str>,
        kind: ComplexAntecedentKind,
        con: &ClassExpression,
    ) {
        let entries = self.complex_antecedent_rules.entry(role).or_default();
        if let Some(existing) = entries.iter_mut().find(|rule| rule.kind == kind) {
            existing.consequents.push(con.clone());
        } else {
            entries.push(ComplexAntecedentRule {
                kind,
                consequents: vec![con.clone()],
            });
        }
    }

    /// Register `sub ⊑ sup`, splitting a union subclass into one rule per
    /// disjunct (E23/E26 §12.4 item 2). Sound because each disjunct entails the
    /// union; complex disjuncts go to the expression index, named ones to the
    /// legacy map.
    ///
    /// E32: an intersection antecedent containing a union operand is
    /// *additionally* distributed at registration time:
    ///
    /// ```text
    /// C ⊓ (D₁ ⊔ … ⊔ Dₙ) ⊑ F  →  (C ⊓ D₁) ⊑ F, …, (C ⊓ Dₙ) ⊑ F
    /// ```
    ///
    /// This is a pure **optimisation**. Exactness comes from the match-time
    /// semantic test in [`Self::node_satisfies_expression`], which reads a
    /// union operand per disjunct (`E ⊨ E ⊔ D`); the literal rule is always
    /// registered too. Distribution just lets the cheaper literal conjunct
    /// match fire directly on typical nodes, and above
    /// [`MAX_DISTRIBUTED_ANTECEDENT_BRANCHES`] it is skipped entirely — the
    /// semantic test still decides, so the cap cannot change a verdict.
    fn register_subclass_rule(&mut self, sub: &ClassExpression, sup: &ClassExpression) {
        match sub {
            ClassExpression::ObjectUnionOf(operands) if operands.len() >= 2 => {
                for operand in operands {
                    self.register_subclass_rule(operand, sup);
                }
            }
            ClassExpression::ObjectIntersectionOf(_) if Self::contains_union_operand(sub) => {
                if let Some(branches) = Self::distribute_antecedent(sub) {
                    for branch in branches {
                        let antecedent = Self::distributed_branch_expression(branch);
                        self.add_forward_rule(&antecedent, sup);
                    }
                    // Preserve the pre-E32 literal-union match: a node may
                    // carry `Complex(C ⊓ (D₁ ⊔ … ⊔ Dₙ))` or the union as
                    // its own label, which the distributed rules need not
                    // observe.
                    self.add_forward_rule(sub, sup);
                } else {
                    log::warn!(
                        "Declining E32 antecedent distribution for {sub:?}: exceeds the \
                         {MAX_DISTRIBUTED_ANTECEDENT_BRANCHES}-branch cap; registering the \
                         literal intersection rule instead"
                    );
                    self.add_forward_rule(sub, sup);
                }
            }
            _ => self.add_forward_rule(sub, sup),
        }
    }

    /// Whether `expr` is (or recursively contains, through intersections and
    /// unions) an n-ary union operand. Non-intersection constructs are opaque:
    /// a union below a restriction is not distributable this way.
    fn contains_union_operand(expr: &ClassExpression) -> bool {
        match expr {
            ClassExpression::ObjectUnionOf(operands) => {
                operands.len() >= 2 || operands.iter().any(Self::contains_union_operand)
            }
            ClassExpression::ObjectIntersectionOf(operands) => {
                operands.iter().any(Self::contains_union_operand)
            }
            _ => false,
        }
    }

    /// Distribute an intersection antecedent over its union operands into a
    /// disjunction of conjunctions (DNF), each returned as a flat conjunct
    /// list. Returns `None` when the result would exceed
    /// [`MAX_DISTRIBUTED_ANTECEDENT_BRANCHES`].
    ///
    /// `owl:Thing` conjuncts are neutral and `owl:Nothing` makes a branch
    /// unsatisfiable; a `false` branch is dropped rather than registered.
    fn distribute_antecedent(expr: &ClassExpression) -> Option<Vec<Vec<ClassExpression>>> {
        Self::distribute_antecedent_capped(expr, MAX_DISTRIBUTED_ANTECEDENT_BRANCHES)
    }

    fn distribute_antecedent_capped(
        expr: &ClassExpression,
        cap: usize,
    ) -> Option<Vec<Vec<ClassExpression>>> {
        match expr {
            ClassExpression::ObjectIntersectionOf(operands) => {
                let mut branches: Vec<Vec<ClassExpression>> = vec![Vec::new()];
                for operand in operands {
                    let operand_branches = Self::distribute_antecedent_capped(operand, cap)?;
                    if operand_branches.is_empty() {
                        // A conjunct is unsatisfiable: the whole antecedent is.
                        return Some(Vec::new());
                    }
                    let mut next = Vec::new();
                    for base in &branches {
                        for branch in &operand_branches {
                            if next.len() >= cap {
                                return None;
                            }
                            let mut merged = base.clone();
                            merged.extend(branch.iter().cloned());
                            next.push(merged);
                        }
                    }
                    branches = next;
                }
                Some(branches)
            }
            ClassExpression::ObjectUnionOf(operands) => {
                if operands.is_empty() {
                    return Some(Vec::new());
                }
                if operands.len() == 1 {
                    return Self::distribute_antecedent_capped(&operands[0], cap);
                }
                let mut branches = Vec::new();
                for operand in operands {
                    for branch in Self::distribute_antecedent_capped(operand, cap)? {
                        if branches.len() >= cap {
                            return None;
                        }
                        branches.push(branch);
                    }
                }
                Some(branches)
            }
            ClassExpression::Class(class) if class.is_nothing() => Some(Vec::new()),
            ClassExpression::Class(class) if class.is_thing() => Some(vec![Vec::new()]),
            _ => Some(vec![vec![expr.clone()]]),
        }
    }

    /// Turn a distributed conjunct list into the antecedent expression to
    /// register: a single conjunct stays bare, several are re-intersected, and
    /// an empty (all-`Thing`) conjunction is `owl:Thing`.
    fn distributed_branch_expression(mut conjuncts: Vec<ClassExpression>) -> ClassExpression {
        conjuncts.retain(|expr| !matches!(expr, ClassExpression::Class(class) if class.is_thing()));
        match conjuncts.len() {
            0 => ClassExpression::Class(crate::ontology::Class::thing()),
            1 => conjuncts.pop().expect("length checked above"),
            _ => ClassExpression::ObjectIntersectionOf(conjuncts),
        }
    }

    /// Whether the named-unfold walk may run on `node_id` (E26 §12.3.5).
    ///
    /// Traditional (`expression_forward_chaining == true`): every node except
    /// `Root`. Hyper (`false`): exactly the pre-E26 `Nominal`-only gate.
    fn forward_unfold_gate(&self, node_id: NodeId) -> bool {
        self.nodes.get(node_id).is_some_and(|node| {
            if self.expression_forward_chaining {
                node.node_type != NodeType::Root
            } else {
                node.node_type == NodeType::Nominal
            }
        })
    }

    /// Whether `node` carries a label denoting exactly `expr` (E30).
    ///
    /// An ABox/named-unfold label is minted as `Complex(Class(iri))` while the
    /// hyper heads and synthetic constraints may mint `Atomic(iri)`; both denote
    /// the same concept, so compare through [`label_antecedent`] instead of the
    /// `ConceptLabel` variant.
    fn node_has_expression(node: &TableauNode, expr: &ClassExpression) -> bool {
        node.concepts.iter().any(|label| {
            label_antecedent(label).is_some_and(|antecedent| antecedent.as_ref() == expr)
        })
    }

    /// Whether the node's label set satisfies `expr` for the purpose of a
    /// compound (intersection) forward-rule antecedent (E30/E32).
    ///
    /// Intersection operands are *conjuncts*: a node carrying `B1` and `E`
    /// satisfies `B1 ⊓ E` even though it never carries the whole intersection as
    /// one `Complex` label. Union operands are *disjuncts*: a node carrying `E`
    /// satisfies `E ⊔ D` (`E ⊨ E ⊔ D`), which is what makes the E32
    /// distribution at registration time an optimisation rather than a
    /// correctness requirement. `owl:Thing` is satisfied by every node; nested
    /// intersections/unions recurse. Anything else is an exact label match.
    fn node_satisfies_expression(node: &TableauNode, expr: &ClassExpression) -> bool {
        match expr {
            ClassExpression::Class(class) if class.iri.is_owl_thing() => true,
            ClassExpression::ObjectIntersectionOf(operands) => operands
                .iter()
                .all(|operand| Self::node_satisfies_expression(node, operand)),
            ClassExpression::ObjectUnionOf(operands) => operands
                .iter()
                .any(|operand| Self::node_satisfies_expression(node, operand)),
            _ => Self::node_has_expression(node, expr),
        }
    }

    /// Consequents of the expression rules whose intersection antecedent is
    /// satisfied by `node`'s current labels (E30).
    ///
    /// The expression index is keyed by the *whole* antecedent, so a rule
    /// `B1 ⊓ E → Nothing` registered by `add_forward_rule` (§12) could only fire
    /// when a node carried the single `Complex(B1 ⊓ E)` label. GCIs are enforced
    /// on any node in the intersection, so all conjuncts must be matched
    /// individually. Root is excluded by [`Self::drain_expression_rules`].
    fn satisfied_intersection_consequents(&self, node_id: NodeId) -> Vec<ClassExpression> {
        let Some(node) = self.nodes.get(node_id) else {
            return Vec::new();
        };
        let Some(entries) = self.expression_rules.get(&RuleDisc::And) else {
            return Vec::new();
        };
        entries
            .iter()
            .filter(|entry| match &entry.antecedent {
                ClassExpression::ObjectIntersectionOf(operands) => operands
                    .iter()
                    .all(|operand| Self::node_satisfies_expression(node, operand)),
                _ => false,
            })
            .flat_map(|entry| entry.consequents.iter().cloned())
            .collect()
    }

    /// E26 §12.3.1: iterative forward-chaining drain for `node_id`.
    ///
    /// This is the *only* place the expression index is consulted. It never
    /// calls the queueing wrapper [`Self::add_concept_to_node`] (which would
    /// re-enter the drain and reintroduce the rejected-E20 recursion); every
    /// insertion goes through [`Self::add_concept_to_node_inner`], which queues
    /// completion rules but does not drain.
    ///
    /// `seeds` are entry labels (already inserted by the caller); internally
    /// derived labels are marked `derived = true` so named consequences are
    /// chased through the legacy map with the chase cardinality filter.
    fn drain_expression_rules(&mut self, node_id: NodeId, seeds: Vec<ConceptLabel>) -> Result<()> {
        if !self.expression_forward_chaining || self.expression_rules.is_empty() {
            return Ok(());
        }
        // §12.3.3: Root labels are clash-exempt TBox encodings, not facts.
        if self
            .nodes
            .get(node_id)
            .is_none_or(|node| node.node_type == NodeType::Root)
        {
            return Ok(());
        }

        #[cfg(debug_assertions)]
        let seed_count = seeds.len();
        #[cfg(debug_assertions)]
        let distinct_consequents: usize = self
            .expression_rules
            .values()
            .map(|entries| {
                entries
                    .iter()
                    .map(|entry| entry.consequents.len())
                    .sum::<usize>()
            })
            .sum::<usize>()
            + self
                .concept_unfolding_rules
                .values()
                .map(Vec::len)
                .sum::<usize>();
        let mut worklist: VecDeque<(ConceptLabel, bool)> =
            seeds.into_iter().map(|label| (label, false)).collect();
        #[cfg(debug_assertions)]
        let mut pops = 0usize;

        while let Some((label, derived)) = worklist.pop_front() {
            #[cfg(debug_assertions)]
            {
                pops += 1;
            }
            // Stale after backtracking (or never actually on the node).
            if !self
                .nodes
                .get(node_id)
                .is_some_and(|node| node.concepts.contains(&label))
            {
                continue;
            }
            let Some(antecedent) = label_antecedent(&label) else {
                continue;
            };

            // E30: enforce intersection-antecedent rules against the node's
            // individual conjunct labels, not only against a single
            // `Complex(C1 ⊓ … ⊓ Cn)` label. Consequents are inserted through
            // the non-draining inner helper and pushed onto this worklist so a
            // named consequent still chases the legacy map below.
            for consequent in self.satisfied_intersection_consequents(node_id) {
                if is_cardinality_restriction(&consequent) {
                    continue;
                }
                let consequent_label = ConceptLabel::Complex(Box::new(consequent));
                if self.add_concept_to_node_inner(node_id, consequent_label.clone(), true)? {
                    worklist.push_back((consequent_label, true));
                }
            }

            if let ClassExpression::Class(named) = antecedent.as_ref() {
                // Entry labels are the legacy walk's designated handler. Named
                // labels the *drain* derived are chained targets, so apply the
                // chase cardinality filter here (§12.3.1 step 3).
                if !derived {
                    continue;
                }
                let iri = named.iri.to_string();
                let targets: Vec<ClassExpression> = self
                    .concept_unfolding_rules
                    .get(&iri)
                    .map(|consequents| {
                        consequents
                            .iter()
                            // Same chase rule as `unfold_named_superclasses`:
                            // inherited `≥n`/`≤0`/`=0` are sound on an ABox
                            // node, inherited `≤n`/`=n` (n ≥ 1) keep the E20
                            // exclusion (see `chase_target_allowed`).
                            .filter(|consequent| chase_target_allowed(consequent))
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default();
                for consequent in targets {
                    let consequent_label = ConceptLabel::Complex(Box::new(consequent));
                    if self.add_concept_to_node_inner(node_id, consequent_label.clone(), true)? {
                        worklist.push_back((consequent_label, true));
                    }
                }
                continue;
            }

            let disc = RuleDisc::of(antecedent.as_ref());
            let Some(entries) = self.expression_rules.get(&disc) else {
                continue;
            };
            let consequents: Vec<ClassExpression> = entries
                .iter()
                .filter(|entry| entry.antecedent == *antecedent.as_ref())
                .flat_map(|entry| entry.consequents.iter().cloned())
                .collect();
            for consequent in consequents {
                // Defensive re-application of the chase cardinality filter
                // (§12.3.1 step 5): registration already excludes them.
                if is_cardinality_restriction(&consequent) {
                    continue;
                }
                let consequent_label = ConceptLabel::Complex(Box::new(consequent));
                if self.add_concept_to_node_inner(node_id, consequent_label.clone(), true)? {
                    worklist.push_back((consequent_label, true));
                }
            }
        }

        // §12.5 termination tripwire: closed-world consequents plus the label
        // set mean each label can be pushed at most once per node. Debug-only
        // (zero release cost).
        #[cfg(debug_assertions)]
        debug_assert!(
            pops <= self.nodes.len().saturating_mul(distinct_consequents + 1) + seed_count + 1,
            "drain_expression_rules exceeded its closed-world pop bound: {pops} pops \
             (seeds={seed_count}, distinct_consequents={distinct_consequents})"
        );
        Ok(())
    }

    /// E33: evaluate every complex-antecedent rule against the **saturated**
    /// node state. Returns `true` when at least one genuinely new label was
    /// derived, in which case the completion loop must re-enter its fixpoint.
    ///
    /// Why a post-saturation pass and not another label rule: an antecedent
    /// such as `∃R.C` or `≥2 R.C` is not a label on the node — the witness is
    /// an edge (or two) and the filler condition lives on the successors.
    /// Registering `∃R.C → A` as a label rule can only fire when the node
    /// happens to carry the whole restriction as a `Complex` label, which is
    /// exactly the traditional gap E33 records. The decision is therefore made
    /// against `role_successors` once expansion has settled:
    ///
    /// - `∃R.C` fires iff some `R`-successor satisfies `C`;
    /// - `≥n R.C` fires iff at least `n` distinct `R`-successors satisfy `C`
    ///   (successor sets are `HashSet<NodeId>`, and successors sharing a
    ///   nominal identity count once, so merged representatives never
    ///   double-count);
    /// - `{a₁, …}` fires iff the node carries one of the enumerated `Nominal`
    ///   labels.
    ///
    /// Filler satisfaction is semantic over the local graph
    /// ([`Self::successor_satisfies_semantic`]): nested restrictions
    /// (`∃R.(∃S.C)`) and nominal fillers are resolved recursively, not by exact
    /// label match. Under-derivation on a blocked or not-yet-fully-labelled
    /// successor is accepted (sound).
    ///
    /// **Blocking and Root.** Only nodes the completion loop would still expand
    /// (`!node.is_blocked()`, the same predicate that skips rules in
    /// `TableauExecutor::run`) are evaluated, and `Root` is excluded for the
    /// §12.3.3 reason (its labels are clash-exempt `TBox` encodings). A blocked
    /// node therefore cannot spuriously derive.
    ///
    /// **Termination.** Consequents are a fixed, finite set collected once at
    /// ontology load; each derivation goes through
    /// [`Self::add_concept_to_node`], whose label-set insertion is the dedup
    /// guard. A successful call adds ≥1 new label to some node, so the number
    /// of successful calls is bounded by
    /// `Σ_nodes |distinct consequents not yet on that node|`; a call with no
    /// new label returns `false` and ends the fixpoint. Each insertion also
    /// feeds the §12.3.1 drain, whose own `#[cfg(debug_assertions)]` pop
    /// tripwire (§12.5) bounds the chained label chase.
    pub(crate) fn evaluate_complex_antecedent_rules(&mut self) -> Result<bool> {
        if !self.expression_forward_chaining
            || (self.complex_antecedent_rules.is_empty()
                && self.nominal_antecedent_rules.is_empty())
        {
            return Ok(false);
        }

        // Collect first: evaluation borrows the node graph and the rule index
        // immutably, while derivation mutates the node label sets.
        let mut derivations: Vec<(NodeId, ClassExpression)> = Vec::new();
        for (node_id, node) in self.nodes.iter().enumerate() {
            if node.node_type == NodeType::Root || node.is_blocked() {
                continue;
            }

            for (role, entries) in &self.complex_antecedent_rules {
                let Some(successors) = node.role_successors.get(role.as_ref()) else {
                    continue;
                };
                for entry in entries {
                    let satisfied = match &entry.kind {
                        ComplexAntecedentKind::Some { filler } => successors
                            .iter()
                            .any(|succ| Self::successor_satisfies_semantic(self, *succ, filler)),
                        ComplexAntecedentKind::MinCard {
                            cardinality,
                            filler,
                        } => {
                            // `NodeId`s are distinct by construction; the
                            // nominal-identity dedup guards against two ids
                            // that survived a merge with the same `{a}` label.
                            Self::count_distinct_successors_satisfying(self, successors, filler)
                                >= *cardinality as usize
                        }
                        // Nominal-only rules live in the role-less list.
                        ComplexAntecedentKind::Nominal { .. } => false,
                    };
                    if satisfied {
                        derivations
                            .extend(entry.consequents.iter().map(|con| (node_id, con.clone())));
                    }
                }
            }

            for entry in &self.nominal_antecedent_rules {
                if let ComplexAntecedentKind::Nominal { individuals } = &entry.kind
                    && Self::node_carries_nominal(node, individuals)
                {
                    derivations.extend(entry.consequents.iter().map(|con| (node_id, con.clone())));
                }
            }
        }

        let mut changed = false;
        for (node_id, consequent) in derivations {
            // Defensive re-application of the chase cardinality filter
            // (§12.3.1 step 5): registration already excludes these shapes.
            if is_cardinality_restriction(&consequent) || is_data_restriction(&consequent) {
                continue;
            }
            let label = ConceptLabel::Complex(Box::new(consequent));
            if self
                .nodes
                .get(node_id)
                .is_some_and(|node| node.concepts.contains(&label))
            {
                continue;
            }
            // Normal insertion path: queues the completion rules for a complex
            // consequent, unfolds a named one, and feeds the expression drain,
            // so the derived label participates in the next fixpoint round.
            self.add_concept_to_node(node_id, label)?;
            changed = true;
        }
        Ok(changed)
    }

    /// Whether `node_id`'s local graph satisfies `expr` for a post-saturation
    /// antecedent/filler test (E33).
    ///
    /// This is [`Self::node_satisfies_expression`] extended over the parts of
    /// the graph that are *not* labels:
    ///
    /// - `∃S.D` holds iff some `S`-successor satisfies `D`;
    /// - `≥n S.D` holds iff at least `n` distinct `S`-successors satisfy `D`;
    /// - `{a}` holds iff the node carries the `{a}` nominal label (the form
    ///   the `HasValue` / Nominal rules materialise);
    /// - `∃S.{a}` holds iff an `S`-successor carries the `{a}` nominal label.
    ///
    /// Everything else (named classes, complements, universals, …) falls back
    /// to the exact/boolean label test. Recursion depth is bounded by the
    /// syntactic size of `expr` (the successor walk consumes one constructor
    /// per level), so a cyclic individual graph cannot loop here.
    fn successor_satisfies_semantic(
        tableau: &Tableau,
        node_id: NodeId,
        expr: &ClassExpression,
    ) -> bool {
        let Some(node) = tableau.nodes.get(node_id) else {
            return false;
        };
        match expr {
            ClassExpression::Class(class) if class.iri.is_owl_thing() => true,
            ClassExpression::Class(_) => Self::node_has_expression(node, expr),
            ClassExpression::ObjectIntersectionOf(operands) => operands
                .iter()
                .all(|operand| Self::successor_satisfies_semantic(tableau, node_id, operand)),
            ClassExpression::ObjectUnionOf(operands) => operands
                .iter()
                .any(|operand| Self::successor_satisfies_semantic(tableau, node_id, operand)),
            ClassExpression::ObjectOneOf(individuals) => {
                Self::node_carries_nominal(node, individuals)
            }
            ClassExpression::ObjectSomeValuesFrom { property, filler } => {
                let Some(role) = role_disc_key(property) else {
                    return false;
                };
                node.role_successors
                    .get(role.as_ref())
                    .is_some_and(|successors| {
                        successors.iter().any(|successor| {
                            Self::successor_satisfies_semantic(tableau, *successor, filler)
                        })
                    })
            }
            ClassExpression::ObjectMinCardinality {
                property,
                cardinality,
                filler,
            } => {
                let Some(role) = role_disc_key(property) else {
                    return false;
                };
                node.role_successors
                    .get(role.as_ref())
                    .is_some_and(|successors| {
                        Self::count_distinct_successors_satisfying(tableau, successors, filler)
                            >= *cardinality as usize
                    })
            }
            ClassExpression::ObjectHasValue { property, value } => {
                let Some(role) = role_disc_key(property) else {
                    return false;
                };
                let nominal = ConceptLabel::Nominal(value.to_string());
                node.role_successors
                    .get(role.as_ref())
                    .is_some_and(|successors| {
                        successors.iter().any(|successor| {
                            tableau
                                .nodes
                                .get(*successor)
                                .is_some_and(|target| target.concepts.contains(&nominal))
                        })
                    })
            }
            _ => Self::node_satisfies_expression(node, expr),
        }
    }

    /// Count distinct successors satisfying `filler`, collapsing successors
    /// that share a nominal identity (merged representatives).
    fn count_distinct_successors_satisfying(
        tableau: &Tableau,
        successors: &HashSet<NodeId>,
        filler: &ClassExpression,
    ) -> usize {
        let mut nominal_seen: HashSet<String> = HashSet::new();
        let mut count = 0usize;
        for successor in successors {
            if !Self::successor_satisfies_semantic(tableau, *successor, filler) {
                continue;
            }
            if let Some(nominal) = tableau.node_nominal(*successor)
                && !nominal_seen.insert(nominal)
            {
                continue;
            }
            count += 1;
        }
        count
    }

    /// Whether `node` carries any of the enumerated nominal labels `{aᵢ}`.
    fn node_carries_nominal(
        node: &TableauNode,
        individuals: &[crate::ontology::Individual],
    ) -> bool {
        node.concepts.iter().any(|label| match label {
            ConceptLabel::Nominal(name) => individuals
                .iter()
                .any(|individual| individual.to_string() == *name),
            _ => false,
        })
    }

    pub fn from_ontology(ontology: Arc<Ontology>, config: ReasoningConfig) -> Result<Self> {
        let mut tableau = Self::new(config, ontology.clone());
        // Load the ontology to initialize clause_checker, equivalence closure, and disjointness map
        tableau.load_ontology(&ontology)?;
        Ok(tableau)
    }

    /// Load axioms from an ontology
    pub fn load_ontology(&mut self, ontology: &Ontology) -> Result<()> {
        use crate::dl_clauses::DLClauseGenerator;

        // F-09 — OWL 2 §11 global restrictions: refuse to reason over an
        // ontology that has no OWL 2 DL interpretation. HermiT raises
        // `UnsupportedOntologyException` for the same inputs; both OxidOWL
        // engines and every entry point (consistency, classification probes,
        // instance/subsumption/entailment witnesses) share this single choke
        // point, so an illegal RBox can never be silently reasoned over.
        let violations = crate::validation::owl2_dl::validate_global_role_restrictions(ontology);
        if !violations.is_empty() {
            let detail = violations
                .iter()
                .map(|v| v.message.clone())
                .collect::<Vec<_>>()
                .join("; ");
            return Err(Error::Unsupported {
                message: format!(
                    "ontology is not in OWL 2 DL: {} global restriction violation(s): {detail}",
                    violations.len()
                ),
            });
        }

        // Phase C: the RBox cache is derived from `self.ontology`'s axioms —
        // drop it before (re)loading so a caller that reloads axioms into an
        // existing tableau can never observe a stale role-axiom extraction.
        self.rbox_cache = None;
        // Phase E: a (re)loaded ontology generates a different clause set —
        // previously-checked versions no longer prove anything.
        self.clause_check_versions.clear();

        // Register DatatypeDefinition axioms so user-defined datatype literals are validated
        // against their defining ranges (workstream A4).
        self.datatype_validator
            .register_ontology_datatypes(ontology);

        // Generate DL clauses from the ontology

        let mut generator = DLClauseGenerator::new();
        let clause_set = generator.generate_clauses(ontology)?;

        log::info!(
            "Loaded {} deterministic clauses and {} disjunctive clauses from ontology",
            clause_set.deterministic_clauses.len(),
            clause_set.disjunctive_clauses.len()
        );

        // Build concept-unfolding rules from SubClassOf and EquivalentClasses axioms.
        // These rules propagate complex superclass expressions (e.g. existential restrictions)
        // to individual nodes during ABox reasoning when a ClassAssertion is processed.
        self.concept_unfolding_rules.clear();
        self.expression_rules.clear();
        self.complex_antecedent_rules.clear();
        self.nominal_antecedent_rules.clear();
        for axiom in ontology.axioms() {
            match axiom {
                crate::ontology::Axiom::SubClassOf(sub) => {
                    // A ⊑ E: store "when A(x), also add E(x)". A union subclass
                    // is split into one rule per disjunct (E23/E26 §12.4); a
                    // complex subclass becomes an expression-keyed rule.
                    self.register_subclass_rule(&sub.subclass, &sub.superclass);
                }
                crate::ontology::Axiom::EquivalentClasses(equiv) => {
                    // Equivalence is an axiom in both directions: for every
                    // ordered pair `i ≠ j`, register `cᵢ → cⱼ` (§12.4 item 4).
                    // A union member's antecedent is split per disjunct by
                    // `register_subclass_rule`.
                    for (i, ci) in equiv.classes.iter().enumerate() {
                        for (j, cj) in equiv.classes.iter().enumerate() {
                            if i == j {
                                continue;
                            }
                            self.register_subclass_rule(ci, cj);
                        }
                    }
                }
                crate::ontology::Axiom::DisjointUnion(du) => {
                    // F-06 — DisjointUnion coverage: `C ≡ C1 ⊔ … ⊔ Cn` is an
                    // *equivalence*, not only pairwise disjointness. The
                    // backwards half `Ci ⊑ C` and the coverage half
                    // `C ⊑ C1 ⊔ … ⊔ Cn` are both forward rules here; the
                    // union consequent is applied by the OR rule, which turns
                    // it into a disjunctive choice point with backtracking on
                    // the existing trail (exactly like `A ⊑ B ⊔ C`). Pairwise
                    // disjointness keeps its own seed in `process_axiom`.
                    self.register_subclass_rule(
                        &du.class,
                        &crate::ontology::ClassExpression::ObjectUnionOf(
                            du.disjoint_classes.clone(),
                        ),
                    );
                    for member in &du.disjoint_classes {
                        self.register_subclass_rule(member, &du.class);
                    }
                }
                _ => {}
            }
        }
        log::info!(
            "Built forward rules for {} named and {} complex antecedents",
            self.concept_unfolding_rules.len(),
            self.expression_rules.len()
        );

        // Only create EquivalenceClosure and DisjointnessMap if the ontology has relevant axioms
        // This avoids expensive initialization for simple ontologies
        let has_equiv_or_disjoint = ontology.axioms().iter().any(|axiom| {
            matches!(
                axiom,
                crate::ontology::Axiom::EquivalentClasses(_)
                    | crate::ontology::Axiom::DisjointClasses(_)
                    | crate::ontology::Axiom::DisjointUnion(_)
            )
        });

        let checker = if has_equiv_or_disjoint {
            // Create EquivalenceClosure and DisjointnessMap for enhanced reasoning
            let mut eq_closure = EquivalenceClosure::from_ontology(ontology)?;

            // `⊤ ≡ ⊥` — directly (`EquivalentClasses(owl:Thing,
            // owl:Nothing)`) or through a chain of equivalences — forces an
            // empty domain, which OWL 2 forbids, so the ontology is
            // inconsistent whatever the ABox says. Nothing else can see it:
            // the operands are only ever *rules* (whose antecedent needs a
            // carrying node — an empty ABox has none), the clause-candidate
            // index keys on `Atomic` labels (these are `Complex`), and Root
            // labels are clash-exempt. W3C `WebOnt-Thing-003` reported
            // "consistent". The closure is the single place chained operands
            // meet, so the check lives here — the tableau then short-circuits
            // on the pre-set state exactly like the initial-clash path below.
            let thing = equivalence::ConceptId(crate::ontology::vocabulary::owl::THING.to_string());
            let nothing =
                equivalence::ConceptId(crate::ontology::vocabulary::owl::NOTHING.to_string());
            let closure_class = eq_closure.get_equivalence_class(&thing);
            if closure_class.iter().any(|c| *c == nothing) {
                log::warn!(
                    "owl:Thing is equivalent to owl:Nothing — the domain would be empty,                      so the ontology is inconsistent"
                );
                self.state = super::TableauState::Unsatisfiable;
            }

            let disj_map = DisjointnessMap::from_ontology(ontology, &eq_closure)?;
            ClauseChecker::with_reasoning_support(clause_set, eq_closure, disj_map)
        } else {
            // No equivalence or disjointness axioms, use simple checker
            ClauseChecker::new(clause_set)
        };

        // Store the ClauseChecker for use during tableau expansion
        self.clause_checker = Some(checker);
        log::debug!(
            "ClauseChecker initialized for dynamic clause checking during tableau expansion"
        );

        // Create root node if it doesn't exist
        if self.nodes.is_empty() {
            self.add_node(NodeType::Root)?;
        }

        // Process all axioms to ensure they are applied to the tableau
        // The DL clauses generated above provide a normalized representation,
        // but we also need to process axioms directly to initialize the tableau state
        // with the appropriate concepts and constraints.
        //
        // Key axiom processing:
        // 1. EquivalentClasses - bidirectional implications (C1 ≡ C2)
        // 2. DisjointUnion - coverage and pairwise disjointness
        // 3. DisjointClasses - pairwise disjointness constraints
        // 4. SubClassOf - subsumption constraints (A ⊑ B)
        // 5. ClassAssertion - individual concept membership (a : C)
        //
        // All axiom types are now processed to ensure complete tableau initialization
        for axiom in ontology.axioms() {
            self.process_axiom(axiom)?;
        }

        Ok(())
    }

    /// Process a single axiom and add its constraints to the tableau
    fn process_axiom(&mut self, axiom: &crate::ontology::Axiom) -> Result<()> {
        use crate::core::completion::{CompletionRule, RuleApplication, RuleContext, RulePriority};
        use crate::core::dependency::DependencySet;
        use crate::ontology::{Axiom, ClassExpression};

        let root_id = 0; // Root node

        match axiom {
            // Handle EquivalentClasses axioms
            Axiom::EquivalentClasses(equiv) => {
                // `C ≡ {i1,…,in}` forces the members *into* `C` (the
                // enumeration is exactly C's extent, so each member belongs
                // to C). The expression index marks `ObjectOneOf`
                // antecedents unsupported (§12.4) and root seeding is gone,
                // so without this direct seeding the members never receive a
                // class label, the surrounding GCIs never fire on them, and
                // W3C `one=two` completed "Satisfiable" — its AllDifferent
                // never met a forced merge. The converse direction
                // (`C`-members ⊆ the enumeration) needs equality reasoning
                // over every C-instance and is not seeded here.
                for (oi, operand) in equiv.classes.iter().enumerate() {
                    let ClassExpression::ObjectOneOf(members) = operand else {
                        continue;
                    };
                    for (oj, other) in equiv.classes.iter().enumerate() {
                        if oj == oi || matches!(other, ClassExpression::ObjectOneOf(_)) {
                            continue;
                        }
                        for member in members {
                            let member_id = self.get_or_create_nominal_node(member)?;
                            self.add_concept_to_node(
                                member_id,
                                ConceptLabel::Complex(Box::new(other.clone())),
                            )?;
                        }
                    }
                }
                // Equivalence operands are deliberately **not** seeded on the
                // Root node, and their expansion rules are not queued there.
                // Root labels are clash- and clause-exempt TBox encodings, so
                // a `C1 ≡ C2` seed on the root exists only to fire the
                // operands' rules *at the root* — and those rules treat the
                // encoding as an assertion: SOME creates real successors of
                // the root and the inline ALL-propagation copies the root's
                // `∀R.C` fillers onto them, so a genuine witness carries
                // constraints no individual asserted. W3C
                // `WebOnt-I5.2-003/005`: `notA ≡ ∀q.first:Nothing` reached a
                // real q-successor, unfolded `≥1p ⊓ ≤0p` there and an
                // *empty-ABox* ontology was reported inconsistent (HermiT:
                // consistent). The consequences of `C1 ≡ C2` still reach
                // every real node through the global forward rules built
                // from the axioms (`concept_unfolding_rules` /
                // `expression_rules`), which fire wherever an operand is
                // actually carried. GCI conjunctions (`C ⊓ ¬φ`, the root's
                // clash-exempt encoding) are seeded by the SubClassOf /
                // Disjoint* branches and are unaffected.
            }

            // Handle DisjointUnion axioms - most important for this test case!
            Axiom::DisjointUnion(disj_union) => {
                // For DisjointUnion(C, [C1, C2, ..., Cn]), we need to ensure:
                // 1. C ≡ (C1 ⊔ C2 ⊔ ... ⊔ Cn) - coverage
                // 2. Ci ⊓ Cj ≡ ⊥ for i ≠ j - pairwise disjointness

                // Add pairwise disjointness by adding Ci ⊓ Cj and expecting clashes
                for i in 0..disj_union.disjoint_classes.len() {
                    for j in (i + 1)..disj_union.disjoint_classes.len() {
                        // Create intersection Ci ⊓ Cj
                        let intersection = ClassExpression::ObjectIntersectionOf(vec![
                            disj_union.disjoint_classes[i].clone(),
                            disj_union.disjoint_classes[j].clone(),
                        ]);

                        let concept = ConceptLabel::Complex(Box::new(intersection.clone()));
                        self.seed_concept(root_id, concept);

                        // Queue AND rule to expand this intersection
                        let rule_app = RuleApplication {
                            rule: CompletionRule::And,
                            node: root_id.to_string(),
                            context: RuleContext::Concept {
                                concept: intersection,
                                dependencies: Arc::new(DependencySet::new()),
                            },
                            priority: RulePriority::High,
                            dependencies: Arc::new(DependencySet::new()),
                        };
                        Arc::make_mut(&mut self.pending_queue).push_back(rule_app);
                    }
                }
            }

            // Handle DisjointClasses axioms
            Axiom::DisjointClasses(disj) => {
                // Add pairwise disjointness
                for i in 0..disj.classes.len() {
                    for j in (i + 1)..disj.classes.len() {
                        let intersection = ClassExpression::ObjectIntersectionOf(vec![
                            disj.classes[i].clone(),
                            disj.classes[j].clone(),
                        ]);

                        let concept = ConceptLabel::Complex(Box::new(intersection.clone()));
                        self.seed_concept(root_id, concept);

                        // Queue AND rule
                        let rule_app = RuleApplication {
                            rule: CompletionRule::And,
                            node: root_id.to_string(),
                            context: RuleContext::Concept {
                                concept: intersection,
                                dependencies: Arc::new(DependencySet::new()),
                            },
                            priority: RulePriority::High,
                            dependencies: Arc::new(DependencySet::new()),
                        };
                        Arc::make_mut(&mut self.pending_queue).push_back(rule_app);
                    }
                }
            }

            // Handle SubClassOf axioms
            Axiom::SubClassOf(subclass) => {
                // A ⊑ B is checked by testing A ⊓ ¬B for unsatisfiability
                let negated_super =
                    ClassExpression::ObjectComplementOf(Box::new(subclass.superclass.clone()));
                let intersection = ClassExpression::ObjectIntersectionOf(vec![
                    subclass.subclass.clone(),
                    negated_super,
                ]);

                let concept = ConceptLabel::Complex(Box::new(intersection.clone()));
                self.seed_concept(root_id, concept);

                // Queue AND rule
                let rule_app = RuleApplication {
                    rule: CompletionRule::And,
                    node: root_id.to_string(),
                    context: RuleContext::Concept {
                        concept: intersection,
                        dependencies: Arc::new(DependencySet::new()),
                    },
                    priority: RulePriority::High,
                    dependencies: Arc::new(DependencySet::new()),
                };
                Arc::make_mut(&mut self.pending_queue).push_back(rule_app);

                // Nominal subclass: `{a} ⊑ C` is an ABox-level assertion `a : C` in OWL 2 DL
                // (named individuals are assumed to exist). Add C to the nominal node for each
                // individual in the enumeration and queue its expansion rules. This is what
                // makes e.g. `ObjectOneOf([a]) ⊑ owl:Nothing` an inconsistency.
                if let ClassExpression::ObjectOneOf(individuals) = &subclass.subclass {
                    for individual in individuals {
                        let nominal_id = self.get_or_create_nominal_node(individual)?;
                        let super_label =
                            ConceptLabel::Complex(Box::new(subclass.superclass.clone()));
                        // `add_concept_to_node` queues the expansion rules for the
                        // superclass expression (workstream A6), so no explicit queue here.
                        self.add_concept_to_node(nominal_id, super_label)?;
                        log::debug!(
                            "SubClassOf with nominal subclass: added {:?} to nominal node {}",
                            subclass.superclass,
                            nominal_id
                        );
                    }
                }
            }

            // Handle ClassAssertion axioms
            Axiom::ClassAssertion(assertion) => {
                // Get or create node for the individual. `get_or_create_nominal_node`
                // guarantees that repeated assertions about the same individual reuse the
                // same node and that the node carries a `Nominal(iri)` label.
                let node_id = self.get_or_create_nominal_node(&assertion.individual)?;

                // Add the class assertion to the node
                let concept = ConceptLabel::Complex(Box::new(assertion.class.clone()));
                self.seed_concept(node_id, concept.clone());

                // Companion labels entailed by the asserted label (De Morgan
                // `¬(C⊔D)⇒¬C,¬D`, `¬(C⊓D)⇒¬C⊔¬D`, quantifier duality
                // `¬∃R.C⇒∀R.¬C`, double negation, numeric complements).
                // `seed_concept` inserts the raw label and bypasses the
                // `add_concept_to_node` wrapper (line ~2947) that computes these,
                // so a *bare* `ClassAssertion(¬(B⊔C), x)` / `ClassAssertion(¬∃R.C, x)`
                // never decomposed — a false-consistent the GCI-encoding fixtures
                // never hit (their `a ⊑ ¬(b⊔c)` reaches the instance through
                // `unfold_named_superclasses`, which does apply `label_translations`).
                // Each companion goes through `add_concept_to_node` — not
                // `seed_concept` — so its own completion rule is queued: the direct
                // clash (`¬(B⊔C)` vs a neighbouring `B`) needs only the label present,
                // but `∀R.¬C` (from `¬∃R.C`) needs the universal rule to push `¬C`
                // onto the *existing* R-successor before its `C` clashes. That
                // wrapper recurses into `label_translations` itself (every arm
                // terminates: each strictly reduces the input's negation depth; the
                // `¬∀R.C⇒∃R.¬C` arm was removed because it did *not* and looped on
                // equivalence-heavy inputs), so one level here suffices.
                for companion in Self::label_translations(&concept, node_id) {
                    self.add_concept_to_node(node_id, companion)?;
                }

                // Also add all equivalent classes (if any) - but only if we have equivalence closure
                // This is an optimization to avoid expensive lookups when not needed.
                // E26: route the seeds through `seed_concept` so they are drain-eligible;
                // collect first because the clause checker borrow must end before mutation.
                let mut equivalent_exprs: Vec<ClassExpression> = Vec::new();
                if let Some(checker) = &mut self.clause_checker
                    && let ClassExpression::Class(ref class) = assertion.class
                    && let Some(eq_closure) = checker.equivalence_closure()
                {
                    let concept_id = equivalence::ConceptId(class.iri.to_string());
                    let equiv_class = eq_closure.get_equivalence_class(&concept_id);

                    // Only add equivalent concepts if there are any (skip if just the original concept)
                    if equiv_class.len() > 1 {
                        for equiv_concept_id in equiv_class {
                            // Skip if it's the same as the original concept
                            if equiv_concept_id.0 == class.iri.to_string() {
                                continue;
                            }
                            let equiv_iri = crate::ontology::IRI::new(&equiv_concept_id.0);
                            let equiv_class = crate::ontology::Class::new(equiv_iri);
                            equivalent_exprs.push(ClassExpression::Class(equiv_class));
                        }
                    }
                }
                for equiv_expr in equivalent_exprs {
                    self.seed_concept(node_id, ConceptLabel::Complex(Box::new(equiv_expr)));
                }

                // Queue rule for expanding this concept
                self.queue_rule_for_concept(node_id, &assertion.class)?;

                // Apply concept unfolding rules: if A ≡ ∃R.C or A ⊑ ∃R.C is in the ontology,
                // add the complex superclass expression to this individual's node and queue the
                // appropriate tableau rule (e.g. SOME rule for existential restrictions).
                // Named superclasses are unfolded transitively (iteratively) so a chain
                // `A ⊑ B ⊑ owl:Nothing` also reaches this ABox node.
                //
                // E26 §12.3.2 row 1: a *complex* assertion label also starts the drain
                // (`ClassAssertion(∃R.C, a)` must fire `∃R.C → D` rules), and the walk's
                // complex targets are fed to the drain after the walk — never inside it.
                let mut seeds = vec![concept];
                if matches!(assertion.class, ClassExpression::Class(_)) {
                    seeds.extend(self.unfold_named_superclasses(node_id, &assertion.class)?);
                }
                self.drain_expression_rules(node_id, seeds)?;
            }

            // ABox object property assertions: `R(a, b)` is an edge between the nominal
            // nodes for `a` and `b`. Workstream A5 — previously these were compiled to DL
            // clause facts that the (unary-only) clause checker ignored, so RBox reasoning
            // never saw the ABox edges. Seeding them here lets the RBox rule pass
            // (transitivity, symmetry, role inclusions, functional merging, …) operate on
            // the actual edge set.
            Axiom::ObjectPropertyAssertion(op_assertion) => {
                let source_id = self.get_or_create_nominal_node(&op_assertion.source)?;
                let target_id = self.get_or_create_nominal_node(&op_assertion.target)?;
                let role_name = op_assertion.property.to_string();

                // Idempotent edge addition: re-asserting R(a,b) adds nothing.
                if !self.nodes[source_id]
                    .role_successors
                    .get(role_name.as_str())
                    .is_some_and(|succs| succs.contains(&target_id))
                {
                    let role_label = RoleLabel::Atomic(role_name);
                    self.add_edge(source_id, target_id, role_label)?;
                    log::debug!(
                        "ObjectPropertyAssertion: added edge {} --{}--> {}",
                        source_id,
                        op_assertion.property,
                        target_id
                    );
                }
            }

            // Negative object property assertion: `¬R(a, b)`.
            // Semantics (A5): (i) `a ≠ b` (an R-edge from an individual to itself is
            // forbidden by a negative assertion), and (ii) any later `R(a, b)` edge is a
            // clash. Both are recorded here; the executor's RBox pass enforces them.
            Axiom::NegativeObjectPropertyAssertion(neg_assertion) => {
                let source_id = self.get_or_create_nominal_node(&neg_assertion.source)?;
                let target_id = self.get_or_create_nominal_node(&neg_assertion.target)?;
                self.add_inequality(source_id, target_id);
                let role_name = neg_assertion.property.to_string();
                let source_name = neg_assertion.source.to_string();
                let target_name = neg_assertion.target.to_string();
                if !self
                    .negative_object_assertions
                    .iter()
                    .any(|(r, a, b)| *r == role_name && *a == source_name && *b == target_name)
                {
                    self.negative_object_assertions.push((
                        role_name.clone(),
                        source_name,
                        target_name,
                    ));
                    log::debug!(
                        "NegativeObjectPropertyAssertion: recorded ¬{role_name}({source_id}, {target_id})"
                    );
                }
            }

            // Negative data property assertion: `¬P(a, v)` (F-03).
            // Recorded here exactly like the object twin. The executor's `RBox`
            // sweep resolves the individual through `individual_map` on every
            // iteration and raises `Clash::Datatype` when a data successor of `a`
            // carries an equal literal for a property implying `P` (sub-properties
            // included). The compiled DL clause can never fire for this axiom: its
            // literal argument does not resolve through `resolve_constant`
            // (individuals / nominal labels only).
            Axiom::NegativeDataPropertyAssertion(neg) => {
                let individual_name = neg.individual.to_string();
                let property_name = neg.property.to_string();
                if !self.negative_data_assertions.iter().any(|(p, i, v)| {
                    *p == property_name && *i == individual_name && *v == neg.value
                }) {
                    self.negative_data_assertions.push((
                        property_name.clone(),
                        individual_name.clone(),
                        neg.value.clone(),
                    ));
                    log::debug!(
                        "NegativeDataPropertyAssertion: recorded ¬{property_name}({individual_name}, {})",
                        neg.value
                    );
                }
            }

            // SameIndividual(a, b, …): the individuals denote the same node.
            // Pairwise merges are deterministic forced equalities — `merge_nodes` journals
            // them so they are undone correctly when backtracking over a merge choice.
            Axiom::SameIndividual(same) => {
                let mut node_ids: Vec<NodeId> = Vec::with_capacity(same.individuals.len());
                for ind in &same.individuals {
                    node_ids.push(self.get_or_create_nominal_node(ind)?);
                }
                let survivor = node_ids[0];
                for away in node_ids.iter().skip(1) {
                    if *away == survivor {
                        continue;
                    }
                    // SameIndividual(a,b) contradicts a recorded inequality a ≠ b
                    // (e.g. DifferentIndividuals or a negative assertion). This is a clash.
                    if self.are_inequal(survivor, *away) {
                        let clash = Clash {
                            clash_type: ClashType::ClauseViolation {
                                clause_id: "same_individual_inequality".to_string(),
                                node: survivor,
                                description: format!(
                                    "SameIndividual forces nodes {survivor} and {away} to be equal, but they are known distinct"
                                ),
                            },
                            nodes: vec![survivor, *away],
                            dependencies: Arc::new(DependencySet::new()),
                            explanation: format!(
                                "SameIndividual({survivor},{away}) contradicts a DifferentIndividuals/negative-assertion inequality"
                            ),
                        };
                        self.clash_detector.add_clash(clash);
                        self.statistics.increment_clashes();
                        self.state = TableauState::Unsatisfiable;
                        continue;
                    }
                    crate::core::tableau::executor::TableauExecutor::merge_nodes(
                        self, survivor, *away,
                    )?;
                    log::debug!("SameIndividual: merged nominal node {away} into {survivor}");
                }
            }

            // DifferentIndividuals(a, b, …): every pair denotes distinct individuals.
            Axiom::DifferentIndividuals(diff) => {
                let mut node_ids: Vec<NodeId> = Vec::with_capacity(diff.individuals.len());
                for ind in &diff.individuals {
                    node_ids.push(self.get_or_create_nominal_node(ind)?);
                }
                for i in 0..node_ids.len() {
                    for j in (i + 1)..node_ids.len() {
                        self.add_inequality(node_ids[i], node_ids[j]);
                    }
                }
            }

            // Data property assertions (workstream A4).
            Axiom::DataPropertyAssertion(assertion) => {
                use crate::core::reasoner::datatype_validation::DatatypeValidator;
                // OWL 2 well-typedness: a literal of a user-defined datatype must belong to
                // its defining data range (DatatypeDefinition). An ill-typed literal is a
                // datatype clash. Built-in datatype ill-typedness is left to the datatype
                // rules (existing behaviour) to avoid changing ABox semantics elsewhere.
                let ill_typed = assertion.value.datatype.as_ref().map(|url| {
                    let iri = crate::ontology::IRI::new(url.as_str());
                    if self.datatype_validator.is_defined_datatype(&iri) {
                        !self
                            .datatype_validator
                            .literal_is_well_typed_for_clash_check(&assertion.value)
                    } else {
                        false
                    }
                });
                if ill_typed == Some(true) {
                    let clash = Clash {
                        clash_type: ClashType::Datatype {
                            node: root_id,
                            description: format!(
                                "Ill-typed literal {}: value is not in the value space of datatype {}",
                                assertion.value,
                                assertion
                                    .value
                                    .datatype
                                    .as_ref()
                                    .map(url::Url::to_string)
                                    .unwrap_or_default()
                            ),
                        },
                        nodes: vec![root_id],
                        dependencies: Arc::new(DependencySet::new()),
                        explanation: format!("Ill-typed data literal {}", assertion.value),
                    };
                    self.clash_detector.add_clash(clash);
                    self.statistics.increment_clashes();
                    self.dirty_nodes.push(root_id);
                }

                // Create a data successor node carrying the asserted value so data-property
                // rules (∃P.D / ∀P.D / cardinality) observe it. The value is recorded as a
                // `DataValue` label for value-space matching.
                let node_id = self.get_or_create_nominal_node(&assertion.individual)?;
                let role_name = assertion.property.to_string();

                // Dedup: an identical `(individual, property, value)` assertion must not
                // mint a *second* data successor — `≤1 P` and `FunctionalDataProperty(P)`
                // counting would otherwise see one value as two. Same value-space test and
                // same dedup the DATATYPE rule already applies for `DataHasValue`.
                let already_present = self
                    .nodes
                    .get(node_id)
                    .and_then(|n| n.role_successors.get(role_name.as_str()))
                    .is_some_and(|succs| {
                        succs.iter().any(|&s| {
                            self.nodes.get(s).is_some_and(|sn| {
                                sn.concepts.iter().any(|c| {
                                    matches!(
                                        c,
                                        ConceptLabel::DataValue(v)
                                            if DatatypeValidator::literal_values_equal(
                                                v,
                                                &assertion.value
                                            )
                                    )
                                })
                            })
                        })
                    });
                if !already_present {
                    let data_node_id = self.add_node(NodeType::Generated)?;
                    self.add_edge(node_id, data_node_id, RoleLabel::Atomic(role_name))?;
                    self.add_concept_to_node(
                        data_node_id,
                        ConceptLabel::DataValue(assertion.value.clone()),
                    )?;
                }
            }

            // Other axioms can be added as needed
            _ => {}
        }

        Ok(())
    }

    /// Queue a rule for a class expression if needed
    ///
    /// `pub(crate)` so the executor's AND rule can re-queue rules for nested conjuncts
    /// (nominal / existential / cardinality constructors introduced by expansion).
    pub(crate) fn queue_rule_for_concept(
        &mut self,
        node_id: NodeId,
        class_expr: &ClassExpression,
    ) -> Result<()> {
        use crate::core::completion::{CompletionRule, RuleApplication, RuleContext, RulePriority};
        use crate::core::dependency::DependencySet;

        match class_expr {
            ClassExpression::ObjectIntersectionOf(_) => {
                let rule_app = RuleApplication {
                    rule: CompletionRule::And,
                    node: node_id.to_string(),
                    context: RuleContext::Concept {
                        concept: class_expr.clone(),
                        dependencies: Arc::new(DependencySet::new()),
                    },
                    priority: RulePriority::High,
                    dependencies: Arc::new(DependencySet::new()),
                };
                Arc::make_mut(&mut self.pending_queue).push_back(rule_app);
            }
            ClassExpression::ObjectUnionOf(_) => {
                let rule_app = RuleApplication {
                    rule: CompletionRule::Or,
                    node: node_id.to_string(),
                    context: RuleContext::Concept {
                        concept: class_expr.clone(),
                        dependencies: Arc::new(DependencySet::new()),
                    },
                    priority: RulePriority::Normal,
                    dependencies: Arc::new(DependencySet::new()),
                };
                Arc::make_mut(&mut self.pending_queue).push_back(rule_app);
            }
            ClassExpression::ObjectSomeValuesFrom { .. } => {
                let rule_app = RuleApplication {
                    rule: CompletionRule::Some,
                    node: node_id.to_string(),
                    context: RuleContext::Concept {
                        concept: class_expr.clone(),
                        dependencies: Arc::new(DependencySet::new()),
                    },
                    priority: RulePriority::Normal,
                    dependencies: Arc::new(DependencySet::new()),
                };
                Arc::make_mut(&mut self.pending_queue).push_back(rule_app);
            }
            ClassExpression::ObjectAllValuesFrom { .. } => {
                let rule_app = RuleApplication {
                    rule: CompletionRule::All,
                    node: node_id.to_string(),
                    context: RuleContext::Concept {
                        concept: class_expr.clone(),
                        dependencies: Arc::new(DependencySet::new()),
                    },
                    priority: RulePriority::High,
                    dependencies: Arc::new(DependencySet::new()),
                };
                Arc::make_mut(&mut self.pending_queue).push_back(rule_app);
            }
            ClassExpression::ObjectOneOf(_) => {
                let rule_app = RuleApplication {
                    rule: CompletionRule::Nominal,
                    node: node_id.to_string(),
                    context: RuleContext::Concept {
                        concept: class_expr.clone(),
                        dependencies: Arc::new(DependencySet::new()),
                    },
                    priority: RulePriority::Normal,
                    dependencies: Arc::new(DependencySet::new()),
                };
                Arc::make_mut(&mut self.pending_queue).push_back(rule_app);
            }
            ClassExpression::ObjectHasSelf { .. } => {
                let rule_app = RuleApplication {
                    rule: CompletionRule::Self_,
                    node: node_id.to_string(),
                    context: RuleContext::Concept {
                        concept: class_expr.clone(),
                        dependencies: Arc::new(DependencySet::new()),
                    },
                    priority: RulePriority::High,
                    dependencies: Arc::new(DependencySet::new()),
                };
                Arc::make_mut(&mut self.pending_queue).push_back(rule_app);
            }
            ClassExpression::ObjectHasValue { .. } => {
                let rule_app = RuleApplication {
                    rule: CompletionRule::HasValue,
                    node: node_id.to_string(),
                    context: RuleContext::Concept {
                        concept: class_expr.clone(),
                        dependencies: Arc::new(DependencySet::new()),
                    },
                    priority: RulePriority::Normal,
                    dependencies: Arc::new(DependencySet::new()),
                };
                Arc::make_mut(&mut self.pending_queue).push_back(rule_app);
            }
            ClassExpression::ObjectMinCardinality { .. } => {
                let rule_app = RuleApplication {
                    rule: CompletionRule::AtLeast,
                    node: node_id.to_string(),
                    context: RuleContext::Concept {
                        concept: class_expr.clone(),
                        dependencies: Arc::new(DependencySet::new()),
                    },
                    priority: RulePriority::Normal,
                    dependencies: Arc::new(DependencySet::new()),
                };
                Arc::make_mut(&mut self.pending_queue).push_back(rule_app);
            }
            ClassExpression::ObjectMaxCardinality { .. } => {
                let rule_app = RuleApplication {
                    rule: CompletionRule::AtMost,
                    node: node_id.to_string(),
                    context: RuleContext::Concept {
                        concept: class_expr.clone(),
                        dependencies: Arc::new(DependencySet::new()),
                    },
                    priority: RulePriority::Normal,
                    dependencies: Arc::new(DependencySet::new()),
                };
                Arc::make_mut(&mut self.pending_queue).push_back(rule_app);
            }
            ClassExpression::ObjectExactCardinality {
                property,
                cardinality,
                filler,
            } => {
                // `=n R.C ≡ ≥n R.C ⊓ ≤n R.C`: dispatch BOTH the AtLeast and AtMost rules.
                // For `=0 R.C` the AtLeast(0) part is a no-op and the AtMost(0) part enforces
                // `∀R.¬C` (any R-successor satisfying C is a clash), matching the existing
                // `≤0 R.C` handling.
                let min_expr = ClassExpression::ObjectMinCardinality {
                    property: property.clone(),
                    cardinality: *cardinality,
                    filler: filler.clone(),
                };
                let max_expr = ClassExpression::ObjectMaxCardinality {
                    property: property.clone(),
                    cardinality: *cardinality,
                    filler: filler.clone(),
                };
                let min_app = RuleApplication {
                    rule: CompletionRule::AtLeast,
                    node: node_id.to_string(),
                    context: RuleContext::Concept {
                        concept: min_expr,
                        dependencies: Arc::new(DependencySet::new()),
                    },
                    priority: RulePriority::Normal,
                    dependencies: Arc::new(DependencySet::new()),
                };
                let max_app = RuleApplication {
                    rule: CompletionRule::AtMost,
                    node: node_id.to_string(),
                    context: RuleContext::Concept {
                        concept: max_expr,
                        dependencies: Arc::new(DependencySet::new()),
                    },
                    priority: RulePriority::Normal,
                    dependencies: Arc::new(DependencySet::new()),
                };
                Arc::make_mut(&mut self.pending_queue).push_back(min_app);
                Arc::make_mut(&mut self.pending_queue).push_back(max_app);
            }
            ClassExpression::DataSomeValuesFrom { .. }
            | ClassExpression::DataAllValuesFrom { .. }
            | ClassExpression::DataHasValue { .. }
            | ClassExpression::DataMinCardinality { .. }
            | ClassExpression::DataMaxCardinality { .. }
            | ClassExpression::DataExactCardinality { .. } => {
                let rule_app = RuleApplication {
                    rule: CompletionRule::Datatype,
                    node: node_id.to_string(),
                    context: RuleContext::Concept {
                        concept: class_expr.clone(),
                        dependencies: Arc::new(DependencySet::new()),
                    },
                    priority: RulePriority::Normal,
                    dependencies: Arc::new(DependencySet::new()),
                };
                Arc::make_mut(&mut self.pending_queue).push_back(rule_app);
            }
            _ => {
                // Atomic classes and other simple expressions don't need rules
            }
        }

        Ok(())
    }

    /// Run the tableau expansion algorithm
    pub fn expand(&mut self) -> Result<TableauState> {
        // Use the modular executor
        self.state = TableauExecutor::run(self)?;
        Ok(self.state)
    }

    /// Check if the tableau is satisfiable
    #[must_use]
    pub fn is_satisfiable(&self) -> bool {
        matches!(self.state, TableauState::Satisfiable)
    }

    /// Check if the tableau is unsatisfiable
    #[must_use]
    pub fn is_unsatisfiable(&self) -> bool {
        matches!(self.state, TableauState::Unsatisfiable)
    }

    /// Get the current state
    #[must_use]
    pub fn state(&self) -> TableauState {
        self.state
    }

    /// Get the current state (alias for backward compatibility)
    #[must_use]
    pub fn get_state(&self) -> TableauState {
        self.state
    }

    /// Get tableau statistics
    #[must_use]
    pub fn statistics(&self) -> &TableauStatistics {
        &self.statistics
    }

    /// Get the nodes in the tableau
    #[must_use]
    pub fn nodes(&self) -> &[TableauNode] {
        &self.nodes
    }

    /// Get the edges in the tableau
    #[must_use]
    pub fn edges(&self) -> &[TableauEdge] {
        &self.edges
    }

    /// Get a node by ID
    #[must_use]
    pub fn node(&self, id: NodeId) -> Option<&TableauNode> {
        self.nodes.get(id)
    }

    /// Get a mutable node by ID
    pub fn node_mut(&mut self, id: NodeId) -> Option<&mut TableauNode> {
        self.nodes.get_mut(id)
    }

    /// Find edges from a specific node
    pub fn edges_from(&self, node_id: NodeId) -> impl Iterator<Item = &TableauEdge> {
        self.edges.iter().filter(move |edge| edge.from == node_id)
    }

    /// Find edges to a specific node
    pub fn edges_to(&self, node_id: NodeId) -> impl Iterator<Item = &TableauEdge> {
        self.edges.iter().filter(move |edge| edge.to == node_id)
    }

    /// Reset the tableau
    pub fn reset(&mut self) {
        self.nodes.clear();
        self.edges.clear();
        self.pending_queue = Arc::new(VecDeque::new());
        self.clash_detector = ClashDetector::new();
        self.statistics = TableauStatistics::new();
        self.state = TableauState::Unknown;
        self.concept_cache.clear();
        self.role_cache.clear();
        self.individual_map.clear();
        self.dirty_nodes.clear();
        self.inequalities.clear();
        self.merge_log.clear();
        self.negative_object_assertions.clear();
        self.negative_data_assertions.clear();
        // Phase E: node set dropped — clause-check and multi-successor
        // bookkeeping must not survive a reset.
        self.clause_check_versions.clear();
        self.multi_successor_roles.clear();
        self.role_predecessor_counts.clear();
        // Phase D: the node set was dropped — blocking inputs changed.
        self.touch_label_revision();
    }

    // Legacy methods for compatibility with existing code

    /// Check if tableau is complete
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.pending_queue.is_empty() && self.nodes.iter().all(|node| node.status.fully_expanded)
    }

    /// Get clash detector
    #[must_use]
    pub fn clash_detector(&self) -> &ClashDetector {
        &self.clash_detector
    }

    /// Get mutable clash detector
    pub fn clash_detector_mut(&mut self) -> &mut ClashDetector {
        &mut self.clash_detector
    }

    /// Get pending queue
    #[must_use]
    pub fn pending_queue(&self) -> &VecDeque<RuleApplication> {
        &self.pending_queue
    }

    /// Get mutable pending queue  
    pub fn pending_queue_mut(&mut self) -> &mut VecDeque<RuleApplication> {
        Arc::make_mut(&mut self.pending_queue)
    }

    /// Get config
    #[must_use]
    pub fn config(&self) -> &TableauConfig {
        &self.config
    }

    // Additional methods for compatibility

    /// Get node count
    #[must_use]
    pub fn get_node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Get backtrack count
    #[must_use]
    pub fn get_backtrack_count(&self) -> usize {
        self.backtrack_stack.len()
    }

    /// Get max depth  
    #[must_use]
    pub fn get_max_depth(&self) -> usize {
        self.config.max_depth as usize
    }

    /// Run tableau expansion - compatibility wrapper
    pub fn run(&mut self) -> Result<TableauState> {
        self.expand()
    }

    /// Add a node to the tableau
    pub fn add_node(&mut self, node_type: NodeType) -> Result<NodeId> {
        let id = self.nodes.len();
        let node = TableauNode::new(id, node_type);
        self.nodes.push(node);
        self.statistics.increment_nodes();
        // Phase D: a fresh node is a new blocking input.
        self.touch_label_revision();
        Ok(id)
    }

    /// [`Self::add_node`] with an E24 journal record (`E24 Phase C`).
    pub(crate) fn add_node_trail(
        &mut self,
        node_type: NodeType,
        trail: &mut hyper::trail::Trail,
    ) -> Result<NodeId> {
        let id = self.add_node(node_type)?;
        trail.push(hyper::trail::TrailRecord::NodeAdded { id });
        Ok(id)
    }

    /// Add an edge between nodes
    pub fn add_edge(&mut self, from: NodeId, to: NodeId, role: RoleLabel) -> Result<()> {
        self.add_edge_inner(from, to, role, None)
    }

    /// [`Self::add_edge`] with an E24 journal record (`E24 Phase C`).
    pub(crate) fn add_edge_trail(
        &mut self,
        from: NodeId,
        to: NodeId,
        role: RoleLabel,
        trail: &mut hyper::trail::Trail,
    ) -> Result<()> {
        self.add_edge_inner(from, to, role, Some(trail))
    }

    /// Shared implementation of [`Self::add_edge`]. The trail-aware branch
    /// pre-reads the two successor sub-effects the `EdgeAdded` record needs;
    /// the traditional branch pays no extra work.
    fn add_edge_inner(
        &mut self,
        from: NodeId,
        to: NodeId,
        role: RoleLabel,
        trail: Option<&mut hyper::trail::Trail>,
    ) -> Result<()> {
        if from >= self.nodes.len() || to >= self.nodes.len() {
            return Err(Error::reasoning(format!(
                "Invalid node id: {}",
                from.max(to)
            )));
        }

        // Phase E: canonical role-name key — the same string the successor
        // map uses (`RoleLabel`'s `Display`), so RBox functional names
        // (`ObjectPropertyExpression::to_string`) match it byte-wise.
        let role_str = role.to_string();
        let role_key = Arc::<str>::from(role_str.as_str());

        // Journal pre-reads (only when a trail is active): whether this edge
        // inserted a genuinely-new successor and whether it created the role
        // bucket itself.
        let (successor_inserted, successor_key_created) = if trail.is_some() {
            match self.nodes[from].role_successors.get(role_key.as_ref()) {
                Some(set) => (!set.contains(&to), false),
                None => (true, true),
            }
        } else {
            (false, false)
        };

        let edge = TableauEdge::new(from, to, role, Arc::new(DependencySet::new()));
        self.edges.push(edge);

        // Update node connections
        if let Some(from_node) = self.nodes.get_mut(from) {
            // Update role successors — intern the role string so equal keys share one Arc.
            let successors = from_node
                .role_successors
                .entry(role_key.clone())
                .or_insert_with(HashSet::new);
            // A *distinct* second successor is exactly the condition under which
            // the functional merge (`merge_forced_equal_successors`) can act.
            if successors.insert(to) && successors.len() == 2 {
                self.multi_successor_roles.insert(role_str.clone());
            }
        }
        // Predecessor half: the same trigger for the inverse-functional merge
        // (`merge_forced_equal_predecessors`) — a second incoming edge for the
        // role at `to`. Duplicate edges may overcount; over-approximation only
        // costs one no-op merge pass (see `multi_successor_roles` docs).
        {
            let count = self
                .role_predecessor_counts
                .entry((to, role_key.clone()))
                .or_insert(0);
            *count = count.saturating_add(1);
            if *count == 2 {
                self.multi_successor_roles.insert(role_str);
            }
        }

        if let Some(trail) = trail {
            trail.push(hyper::trail::TrailRecord::EdgeAdded {
                from,
                to,
                role_key,
                successor_inserted,
                successor_key_created,
            });
        }

        self.statistics.increment_edges();
        Ok(())
    }

    /// Add a concept to a node.
    ///
    /// Workstream A6: whenever a genuinely new *complex* class-expression label is added
    /// (from the AND/SOME/ALL/AtLeast/AtMost/datatype/role rules), the completion rules
    /// applicable to that expression are queued so nested constructors introduced by
    /// expansion are themselves expanded. The node's existing label set is the dedup
    /// guard: [`HashSet::insert`] returns `true` only for labels not already present, so
    /// the same `(node, concept)` pair is never re-queued.
    pub fn add_concept_to_node(&mut self, node_id: NodeId, concept: ConceptLabel) -> Result<()> {
        // A named class introduced by expansion on an ABox node (an OR disjunct,
        // an AND conjunct, …) must unfold its named-superclass chain just like a
        // `ClassAssertion` does. E26 §12.3.5: on traditional runs the gate is
        // every non-`Root` node (so `Generated` existential witnesses chain too);
        // under hyper it stays the pre-E26 `Nominal`-only gate.
        let named_expr = match &concept {
            ConceptLabel::Complex(expr)
                if matches!(expr.as_ref(), ClassExpression::Class(_))
                    && self.forward_unfold_gate(node_id) =>
            {
                Some((**expr).clone())
            }
            _ => None,
        };

        // Negated cardinality ≡ its numeric complement (classically exact):
        // `¬≥n R.C ⇔ ≤(n−1) R.C` and `¬≤n R.C ⇔ ≥(n+1) R.C`. The tableau only
        // expands *positive* cardinality labels, so without this seed a probe
        // witness such as `=1 R.⊤ ⊓ ¬≤1 R.⊤` (the `=1p ⊑ ≤1p` subsumption)
        // never derived `≥2`, never minted the second distinct successor and
        // never clashed — the subsumption came back "No". W3C
        // `WebOnt-cardinality-001..004`, `WebOnt-description-logic-901`.
        // `¬≥0` is unsatisfiable outright (⊥). The translated label is a
        // *positive* cardinality, so the recursion depth is exactly one.
        // Semantically-entailed companion labels for negated shapes — see
        // `Self::label_translations` for the full table (De Morgan, double
        // negation, numeric complement). Computed for *this* label; each
        // translated label recurses through the wrapper, so nesting resolves
        // at runtime, and the seed paths call the same helper directly.
        let companion_labels = Self::label_translations(&concept, node_id);

        let was_new = self.add_concept_to_node_inner(node_id, concept.clone(), true)?;

        // §12.3.2 row 2: the inserted complex label starts the drain, and any
        // complex labels the legacy walk seeded are fed to it *after* the walk.
        // E30: every genuinely new label is also a drain seed so an intersection
        // rule can see that its last conjunct just arrived; entry named labels
        // are skipped by the named branch below but still trigger the compound
        // (intersection) rule check.
        let mut seeds: Vec<ConceptLabel> = Vec::new();
        if was_new {
            seeds.push(concept);
            for translated in companion_labels {
                // Wrapper recursion: queues the translated label's own rule.
                self.add_concept_to_node(node_id, translated)?;
            }
        }
        if let Some(expr) = named_expr {
            seeds.extend(self.unfold_named_superclasses(node_id, &expr)?);
        }
        if !seeds.is_empty() {
            self.drain_expression_rules(node_id, seeds)?;
        }
        Ok(())
    }

    /// Like [`Self::add_concept_to_node`] but without rule re-queueing.
    ///
    /// Used for the datatype rules' internal range-witness markers (`DataSomeValuesFrom` /
    /// `DataAllValuesFrom` labels minted on data-value successor nodes). Re-queueing a
    /// Datatype rule for such a marker on a data node would recursively mint fresh data
    /// successors, producing spurious values that break `≤n P.D` counting.
    pub(crate) fn add_concept_to_node_no_queue(
        &mut self,
        node_id: NodeId,
        concept: ConceptLabel,
    ) -> Result<()> {
        self.add_concept_to_node_inner(node_id, concept, false)
            .map(|_| ())
    }

    /// [`Self::add_concept_to_node_no_queue`] with an E24 journal record
    /// (`E24 Phase C`): pushes `LabelAdded` only when the label was genuinely
    /// new (the `_inner` insert returned true, which also pushes
    /// `dirty_nodes` and bumps `label_version`).
    pub(crate) fn add_concept_to_node_no_queue_trail(
        &mut self,
        node_id: NodeId,
        concept: ConceptLabel,
        trail: &mut hyper::trail::Trail,
    ) -> Result<()> {
        let label_version_old = self.nodes.get(node_id).map_or(0, |node| node.label_version);
        let was_new = self
            .nodes
            .get(node_id)
            .is_some_and(|node| !node.concepts.contains(&concept));
        self.add_concept_to_node_no_queue(node_id, concept.clone())?;
        if was_new {
            trail.push(hyper::trail::TrailRecord::LabelAdded {
                node: node_id,
                label: concept,
                label_version_old,
                dirty_pushed: true,
            });
        }
        Ok(())
    }

    /// Shared implementation of the two `add_concept_to_node` variants.
    ///
    /// Returns whether the label was genuinely new. Deliberately does **not**
    /// drain the expression index (E26 §12.3.1): draining here would make the
    /// drain's own insertions re-enter it, which is the rejected-E20 recursion
    /// trap.
    fn add_concept_to_node_inner(
        &mut self,
        node_id: NodeId,
        concept: ConceptLabel,
        queue_rules: bool,
    ) -> Result<bool> {
        if node_id >= self.nodes.len() {
            return Err(Error::reasoning(format!("Invalid node id: {node_id}")));
        }

        let is_new = if let Some(node) = self.nodes.get_mut(node_id) {
            let inserted = node.concepts.insert(concept.clone());
            if inserted {
                node.touch_labels();
            }
            inserted
        } else {
            return Ok(false);
        };

        if is_new {
            // Only mark dirty if the concept was actually new.
            self.dirty_nodes.push(node_id);
            // Phase D: a new label is a new blocking input.
            self.touch_label_revision();
            if queue_rules && matches!(&concept, ConceptLabel::Complex(_)) {
                crate::core::tableau::executor::TableauExecutor::queue_rules_for_concept(
                    self, node_id, &concept,
                )?;
            }
        }

        Ok(is_new)
    }

    /// Return the canonical tableau node for a named/anonymous individual, creating a
    /// `Nominal` node and registering it in `individual_map` on first use.
    ///
    /// Two individuals with the same identity always resolve to the *same* node id, which
    /// is what makes nominal merging work: rules that must generate an R-successor equal
    /// to `{a}` simply reuse this node instead of minting a fresh one.
    pub fn get_or_create_nominal_node(
        &mut self,
        individual: &crate::ontology::Individual,
    ) -> Result<NodeId> {
        let key = individual.to_string();
        if let Some(&id) = self.individual_map.get(&key) {
            return Ok(id);
        }
        let id = self.add_node(NodeType::Nominal)?;
        self.individual_map.insert(key.clone(), id);
        // Label the node with its nominal so clash detection, blocking and merging can
        // identify it. `add_concept_to_node` marks it dirty for clash detection.
        self.add_concept_to_node(id, ConceptLabel::Nominal(key))?;
        // Every individual carries `owl:Thing` so `⊤ ⊑ φ` GCIs apply to it
        // (see `Self::thing_label`). Added through the wrapper so the
        // `owl:Thing → φ` forward rules are walked and queued immediately.
        self.add_concept_to_node(id, Self::thing_label())?;
        Ok(id)
    }

    /// Whether the given node carries a nominal label `{a}`.
    #[must_use]
    pub fn has_nominal_label(node: &TableauNode) -> bool {
        node.concepts
            .iter()
            .any(|c| matches!(c, ConceptLabel::Nominal(_)))
    }

    /// Record an inequality atom between two nodes (workstream A3).
    ///
    /// Pairs are stored normalised (`a < b`) and `a ≠ a` is a no-op. Two nodes that both
    /// carry the same nominal label `{a}` denote the same individual and are never recorded
    /// as unequal (see the A2/A3 nominal note).
    pub fn add_inequality(&mut self, a: NodeId, b: NodeId) {
        if a == b {
            return;
        }
        let (x, y) = if a < b { (a, b) } else { (b, a) };
        if Self::node_nominal(self, x) == Self::node_nominal(self, y)
            && Self::node_nominal(self, x).is_some()
        {
            return;
        }
        self.inequalities.insert((x, y));
    }

    /// Whether nodes `a` and `b` are known to denote distinct individuals.
    #[must_use]
    pub fn are_inequal(&self, a: NodeId, b: NodeId) -> bool {
        if a == b {
            return false;
        }
        let (x, y) = if a < b { (a, b) } else { (b, a) };
        self.inequalities.contains(&(x, y))
    }

    /// The nominal individual name carried by a node, if any (the first `{a}` label).
    #[must_use]
    pub fn node_nominal(&self, id: NodeId) -> Option<String> {
        self.nodes.get(id).and_then(|n| {
            n.concepts.iter().find_map(|c| match c {
                ConceptLabel::Nominal(name) => Some(name.clone()),
                _ => None,
            })
        })
    }

    /// Rebuild every node's `role_successors` cache from the current edge list.
    ///
    /// Called after backtracking truncates nodes/edges and undoes merges, so the successor
    /// maps exactly match the surviving edge structure. Phase E: also refreshes the
    /// derived [`Self::multi_successor_roles`] / [`Self::role_predecessor_counts`]
    /// bookkeeping in the same pass.
    pub fn rebuild_role_successors(&mut self) {
        for node in &mut self.nodes {
            node.role_successors.clear();
        }
        for edge in &self.edges {
            if edge.from < self.nodes.len() {
                let role_str = edge.role.to_string();
                self.nodes[edge.from]
                    .role_successors
                    .entry(Arc::<str>::from(role_str.as_str()))
                    .or_default()
                    .insert(edge.to);
            }
        }
        self.rebuild_multi_successor_roles();
    }

    /// Recompute [`Self::multi_successor_roles`] and [`Self::role_predecessor_counts`]
    /// from the current successor maps and edge list (Phase E).
    ///
    /// Called wherever the edge structure changes *wholesale* (role-successor
    /// rebuild after backtracking, merge redirects); [`Tableau::add_edge`]
    /// maintains both incrementally on the hot path. Counts include duplicate
    /// edges and clashed nodes on purpose — the set is a safe
    /// *over*-approximation (see the field docs).
    pub fn rebuild_multi_successor_roles(&mut self) {
        self.multi_successor_roles.clear();
        self.role_predecessor_counts.clear();
        for node in &self.nodes {
            for (role, successors) in &node.role_successors {
                if successors.len() >= 2 {
                    self.multi_successor_roles.insert(role.to_string());
                }
            }
        }
        // Outgoing half: distinct successors per `(from, role)` straight
        // from the edge list. The `role_successors` pass above misses a merge
        // survivor whose index never inherited the merged-away node's
        // outgoing entries — the functional sweep's gate then stayed shut for
        // a survivor that genuinely has two successors (W3C
        // `owl2-rl-rules-fp-differentFrom`). The edge list is redirected by
        // every merge, so it is the always-correct source.
        let mut outgoing: std::collections::HashMap<
            (NodeId, Arc<str>),
            std::collections::HashSet<NodeId>,
        > = std::collections::HashMap::new();
        for edge in &self.edges {
            if edge.from >= self.nodes.len() || edge.to >= self.nodes.len() {
                continue;
            }
            let role_str = edge.role.to_string();
            let count = self
                .role_predecessor_counts
                .entry((edge.to, Arc::<str>::from(role_str.as_str())))
                .or_insert(0);
            *count = count.saturating_add(1);
            if *count == 2 {
                self.multi_successor_roles.insert(role_str.clone());
            }
            outgoing
                .entry((edge.from, Arc::<str>::from(role_str.as_str())))
                .or_default()
                .insert(edge.to);
        }
        for ((_, role), successors) in &outgoing {
            if successors.len() >= 2 {
                self.multi_successor_roles.insert(role.to_string());
            }
        }
    }

    /// Additive trail-aware merge (E24 Phase B2, design `wiki backend/oxidowl-hypertableau-design`
    /// §11.3): merges `source` into `target` exactly like
    /// [`TableauExecutor::merge_nodes`] and journals the tableau-side delta
    /// into `trail`.
    ///
    /// This mirrors the sequence `hyper::heads::merge_nodes` runs today
    /// (`TableauExecutor::merge_nodes` followed by the `pending_queue` clear);
    /// the store half is `GroundFactStore::merge_trail`, called by the caller.
    /// This is the live hyper path (E24 Phase C): the engine loop journals into
    /// its trail and rolls back with `Trail::undo_to`; `BranchSnapshot` is a
    /// `debug_assertions`-only dual-run oracle.
    ///
    /// `pending_queue` is **not journaled**: `pending_queue ≡ ∅` is the §11.4
    /// checkpoint invariant, and the queueing `add_concept_to_node` calls the
    /// merge performs are dropped here exactly as `heads::merge_nodes` drops
    /// them.
    #[allow(dead_code)] // E24 Phase B2 additive path: tested now, wired later.
    pub(crate) fn merge_nodes_trail(
        &mut self,
        target: NodeId,
        source: NodeId,
        trail: &mut hyper::trail::Trail,
    ) -> Result<()> {
        TableauExecutor::merge_nodes_trail(self, target, source, trail)?;
        self.pending_queue_mut().clear();
        // §11.4 invariant at the point where a checkpoint may be taken.
        debug_assert!(
            self.pending_queue().is_empty(),
            "§11.4: pending_queue must be empty at a checkpoint"
        );
        Ok(())
    }

    /// Undo all merges recorded at index `from_len` and later, in reverse order.
    ///
    /// Node restoration is skipped for node ids beyond the current node list length (they
    /// were truncated away), and edge restoration is skipped for edge indices beyond the
    /// current edge list length.
    ///
    /// # Panics
    ///
    /// Panics if the merge log is unexpectedly empty while unwinding.
    pub fn undo_merges(&mut self, from_len: usize) {
        if self.merge_log.len() > from_len {
            // Phase D: restored node labels/types are new blocking inputs
            // (over-approximate on purpose — a spurious bump only costs one
            // extra recomputation).
            self.touch_label_revision();
        }
        while self.merge_log.len() > from_len {
            let rec = self
                .merge_log
                .pop()
                .expect("merge_log length checked in loop condition");
            let node_len = self.nodes.len();
            if rec.target < node_len && rec.source < node_len {
                if let Some(target) = self.nodes.get_mut(rec.target) {
                    target.concepts = rec.target_concepts;
                    target.concept_dependencies = rec.target_dependencies;
                    target.node_type = rec.target_node_type;
                    target.status = rec.target_status;
                    // Restored label set → invalidate cached blocking signatures.
                    target.touch_labels();
                }
                if let Some(source) = self.nodes.get_mut(rec.source) {
                    source.concepts = rec.source_concepts;
                    source.concept_dependencies = rec.source_dependencies;
                    source.node_type = rec.source_node_type;
                    source.status = rec.source_status;
                    source.touch_labels();
                }
            }
            for (idx, from_pre, to_pre) in &rec.edge_changes {
                if let Some(edge) = self.edges.get_mut(*idx) {
                    edge.from = *from_pre;
                    edge.to = *to_pre;
                }
            }
        }
    }
}

/// Cardinality restrictions are deliberately excluded from the transitive `ABox`
/// unfolding walk (E20): the `ABox` treats explicit anonymous individuals as
/// distinct successors, so eagerly imposing an inherited `≤n`/`≥n`/`=n` can
/// produce a spurious clash (the ORE fixture that motivated the original
/// named-only filter). Every *other* complex superclass target — notably
/// `ObjectComplementOf` — is chased, so `A ⊑ B, B ⊑ ¬C, A(i), C(i)` clashes.
fn is_cardinality_restriction(expr: &ClassExpression) -> bool {
    matches!(
        expr,
        ClassExpression::ObjectMinCardinality { .. }
            | ClassExpression::ObjectMaxCardinality { .. }
            | ClassExpression::ObjectExactCardinality { .. }
            | ClassExpression::DataMinCardinality { .. }
            | ClassExpression::DataMaxCardinality { .. }
            | ClassExpression::DataExactCardinality { .. }
    )
}

/// Whether a *transitively* reached (depth ≥ 2) forward-rule target may be
/// seeded on an `ABox` node by [`Tableau::unfold_named_superclasses`].
///
/// E20 narrowed the chase to non-cardinality targets because the `ABox` treats
/// explicit anonymous individuals as pairwise distinct successors (each gets
/// its own `Nominal` label, so [`executor::merge_candidates`] refuses to merge
/// them): inheriting `≤n`/`=n` with `n ≥ 1` onto a node with two such
/// successors then clashes even though OWL allows those individuals to
/// coincide — the spurious clash on the ORE fixture that motivated the
/// narrowing. Two shapes of inherited cardinality target are *sound* and are
/// therefore let through (W3C `WebOnt-description-logic-601/608/641/642/643/
/// 644/650` depend on them once root-level cardinality is clash-exempt):
///
/// * `≥n` (any `n`) — it only mints fresh successors; it can never clash by
///   itself, and a clash against an already-present `≤m` with `m < n` is a
///   genuine `≥n ∧ ≤m` contradiction of the node's own class memberships;
/// * `≤0` / `=0` — a node with *any* successor for the role genuinely
///   violates them (merging successors never drops a non-empty count to
///   zero), so the clash is real regardless of nominal distinctness.
///
/// `≤n`/`=n` with `n ≥ 1` keep the E20 exclusion (the ORE spurious-clash
/// case). Root-level targets never pass through this filter — they are seeded
/// unfiltered as the walk's own `pending`.
fn chase_target_allowed(target: &ClassExpression) -> bool {
    if !is_cardinality_restriction(target) {
        return true;
    }
    match target {
        ClassExpression::ObjectMinCardinality { .. }
        | ClassExpression::DataMinCardinality { .. } => true,
        ClassExpression::ObjectMaxCardinality { cardinality, .. }
        | ClassExpression::DataMaxCardinality { cardinality, .. }
        | ClassExpression::ObjectExactCardinality { cardinality, .. }
        | ClassExpression::DataExactCardinality { cardinality, .. } => *cardinality == 0,
        _ => unreachable!("guarded by is_cardinality_restriction above"),
    }
}

impl std::fmt::Debug for Tableau {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tableau")
            .field("nodes", &self.nodes.len())
            .field("edges", &self.edges.len())
            .field("state", &self.state)
            .field("pending_rules", &self.pending_queue.len())
            .field("backtrack_points", &self.backtrack_stack.len())
            .finish_non_exhaustive()
    }
}

// Re-export common types for convenience

#[cfg(test)]
mod phase_e_tests {
    use super::*;

    fn empty_tableau() -> Tableau {
        Tableau::new(ReasoningConfig::default(), Arc::new(Ontology::new()))
    }

    /// Phase E — `multi_successor_roles` maintenance: the functional-merge
    /// gate opens exactly when some node reaches a second successor *or* some
    /// target reaches a second predecessor, and a wholesale rebuild derives
    /// the same set from the edge / successor structure.
    #[test]
    fn multi_successor_roles_tracks_second_successor_and_second_predecessor() {
        let mut t = empty_tableau();
        for _ in 0..4 {
            t.add_node(NodeType::Root).unwrap();
        }

        // One successor per node → the functional gate stays closed.
        t.add_edge(0, 1, RoleLabel::Atomic("R".to_string()))
            .unwrap();
        assert!(!t.multi_successor_roles.contains("R"));

        // A second *distinct* successor of node 0 opens the functional gate.
        t.add_edge(0, 2, RoleLabel::Atomic("R".to_string()))
            .unwrap();
        assert!(t.multi_successor_roles.contains("R"));

        // Predecessor side: one S-predecessor at node 3 is not enough …
        t.add_edge(1, 3, RoleLabel::Atomic("S".to_string()))
            .unwrap();
        assert!(
            !t.multi_successor_roles.contains("S"),
            "a single predecessor must not open the inverse-functional gate"
        );
        // … a second one does.
        t.add_edge(2, 3, RoleLabel::Atomic("S".to_string()))
            .unwrap();
        assert!(t.multi_successor_roles.contains("S"));
        assert_eq!(
            t.role_predecessor_counts.get(&(3, Arc::<str>::from("S"))),
            Some(&2)
        );

        // A wholesale rebuild derives the same set from the structure.
        t.multi_successor_roles.clear();
        t.role_predecessor_counts.clear();
        t.rebuild_role_successors();
        assert!(t.multi_successor_roles.contains("R"));
        assert!(t.multi_successor_roles.contains("S"));
    }

    /// Phase E — clause-check bookkeeping must not survive a reset or an
    /// ontology reload (different clause set ⇒ old versions prove nothing).
    #[test]
    fn clause_check_versions_reset_on_reset_and_ontology_reload() {
        let mut t = empty_tableau();
        let n = t.add_node(NodeType::Root).unwrap();
        t.clause_check_versions.insert(n, 7);

        t.reset();
        assert!(
            t.clause_check_versions.is_empty(),
            "reset must clear versions"
        );

        t.clause_check_versions.insert(0, 7);
        t.load_ontology(&Ontology::new()).unwrap();
        assert!(
            t.clause_check_versions.is_empty(),
            "reloading the ontology must clear versions"
        );
    }
}

#[cfg(test)]
mod e26_tests {
    use super::*;
    use crate::ontology::{Class, IRI, Literal, ObjectProperty, ObjectPropertyExpression};

    fn empty_tableau() -> Tableau {
        Tableau::new(ReasoningConfig::default(), Arc::new(Ontology::new()))
    }

    fn named(iri: &str) -> ClassExpression {
        ClassExpression::Class(Class::new(IRI::new(iri)))
    }

    fn some(role: &str, filler: ClassExpression) -> ClassExpression {
        ClassExpression::ObjectSomeValuesFrom {
            property: ObjectPropertyExpression::ObjectProperty(ObjectProperty {
                iri: IRI::new(role),
            }),
            filler: Box::new(filler),
        }
    }

    fn has_label(tableau: &Tableau, node: NodeId, expr: &ClassExpression) -> bool {
        tableau.nodes[node]
            .concepts
            .contains(&ConceptLabel::Complex(Box::new(expr.clone())))
    }

    /// §12.2: the expression index is keyed by the structural
    /// `ClassExpression`, so `A ⊓ B` and `B ⊓ A` are different antecedents (no
    /// commutative normalisation). The And rule decomposes either ordering into
    /// conjunct labels, so the conservative choice is sound.
    #[test]
    fn expression_rules_are_keyed_structurally() {
        let mut t = empty_tableau();
        let a = named("http://ex.org/A");
        let b = named("http://ex.org/B");
        let ab = ClassExpression::ObjectIntersectionOf(vec![a.clone(), b.clone()]);
        let ba = ClassExpression::ObjectIntersectionOf(vec![b, a.clone()]);
        assert_ne!(ab, ba, "fixture: A ⊓ B and B ⊓ A must be distinct trees");

        t.add_forward_rule(&ab, &a);
        let node = t.add_node(NodeType::Generated).expect("node");

        // `B ⊓ A` does not match the `A ⊓ B` antecedent.
        t.seed_concept(node, ConceptLabel::Complex(Box::new(ba.clone())));
        t.drain_expression_rules(node, vec![ConceptLabel::Complex(Box::new(ba.clone()))])
            .expect("drain");
        assert!(
            !has_label(&t, node, &a),
            "a structurally different ordering must not fire the rule"
        );

        // The exact antecedent does.
        t.seed_concept(node, ConceptLabel::Complex(Box::new(ab.clone())));
        t.drain_expression_rules(node, vec![ConceptLabel::Complex(Box::new(ab))])
            .expect("drain");
        assert!(
            has_label(&t, node, &a),
            "the exact structural antecedent must fire"
        );
    }

    /// §12.2 `Display` collision fixture: a class literally named `(A ⊓ B)`
    /// renders identically to the intersection of `A` and `B`. Keys are
    /// structural, so the class rule must not fire on the intersection label.
    #[test]
    fn display_collision_does_not_cross_fire() {
        let mut t = empty_tableau();
        let a = named("http://ex.org/A");
        let b = named("http://ex.org/B");
        let intersection = ClassExpression::ObjectIntersectionOf(vec![a.clone(), b.clone()]);
        let lookalike = named(format!("{intersection}").as_str());
        assert_eq!(
            format!("{intersection}"),
            format!("{lookalike}"),
            "fixture: Display renders both antecedents identically"
        );

        let from_lookalike = named("http://ex.org/FromLookalike");
        let from_intersection = named("http://ex.org/FromIntersection");
        // Named antecedent → legacy map only.
        t.add_forward_rule(&lookalike, &from_lookalike);
        // Complex antecedent → expression index only.
        t.add_forward_rule(&intersection, &from_intersection);
        assert!(
            t.expression_rules
                .values()
                .all(|entries| entries.iter().all(|entry| entry.antecedent == intersection))
        );

        let node = t.add_node(NodeType::Generated).expect("node");
        t.seed_concept(node, ConceptLabel::Complex(Box::new(intersection.clone())));
        t.drain_expression_rules(node, vec![ConceptLabel::Complex(Box::new(intersection))])
            .expect("drain");
        assert!(has_label(&t, node, &from_intersection));
        assert!(
            !has_label(&t, node, &from_lookalike),
            "the named lookalike rule must not fire on the intersection label"
        );
    }

    /// §12.2 lookup-side projection: `Complex` borrows its tree; `Atomic` and
    /// `NegatedAtomic` map defensively; nominal/data labels have no antecedent.
    #[test]
    fn label_projection_covers_label_shapes() {
        let a = named("http://ex.org/A");
        assert_eq!(
            label_antecedent(&ConceptLabel::Complex(Box::new(a.clone())))
                .expect("complex")
                .into_owned(),
            a
        );
        assert_eq!(
            label_antecedent(&ConceptLabel::Atomic("http://ex.org/A".to_string()))
                .expect("atomic")
                .into_owned(),
            named("http://ex.org/A")
        );
        assert_eq!(
            label_antecedent(&ConceptLabel::NegatedAtomic("http://ex.org/A".to_string()))
                .expect("negated")
                .into_owned(),
            ClassExpression::ObjectComplementOf(Box::new(named("http://ex.org/A")))
        );
        assert!(label_antecedent(&ConceptLabel::Nominal("a".to_string())).is_none());
        assert!(
            label_antecedent(&ConceptLabel::DataValue(Literal::new("7".to_string()))).is_none()
        );
    }

    /// §12.6 direction invariant: `A ⊑ B` registers `A → B`, never `B → A`.
    /// Only `EquivalentClasses` licenses the reverse.
    #[test]
    fn subclass_direction_is_not_reversed() {
        let mut t = empty_tableau();
        let a = named("http://ex.org/A");
        let b = named("http://ex.org/B");
        t.add_forward_rule(&a, &b);
        assert_eq!(
            t.concept_unfolding_rules.get("http://ex.org/A"),
            Some(&vec![b.clone()])
        );
        assert!(
            t.concept_unfolding_rules.get("http://ex.org/B").is_none(),
            "A ⊑ B must not register B → A"
        );
    }

    /// §12.4 out of scope for the E26 expression index: cardinality antecedents
    /// never populate it. E33: a `≥n R.C` antecedent is instead collected in the
    /// post-saturation index (the count is not a label), while data antecedents
    /// are not registered anywhere.
    #[test]
    fn cardinality_and_data_antecedents_are_not_registered_as_label_rules() {
        let mut t = empty_tableau();
        let c = named("http://ex.org/C");
        let d = named("http://ex.org/D");
        let min_card = ClassExpression::ObjectMinCardinality {
            property: ObjectPropertyExpression::ObjectProperty(ObjectProperty {
                iri: IRI::new("http://ex.org/R"),
            }),
            cardinality: 1,
            filler: Box::new(c),
        };
        let data_some = ClassExpression::DataSomeValuesFrom {
            property: crate::ontology::DataPropertyExpression::DataProperty(
                crate::ontology::DataProperty {
                    iri: IRI::new("http://ex.org/P"),
                },
            ),
            filler: crate::ontology::DataRange::Datatype(IRI::new(
                "http://www.w3.org/2001/XMLSchema#string",
            )),
        };
        t.add_forward_rule(&min_card, &d);
        t.add_forward_rule(&data_some, &d);
        assert!(t.expression_rules.is_empty());
        assert!(t.concept_unfolding_rules.is_empty());
        assert!(
            t.complex_antecedent_rules
                .get("http://ex.org/R")
                .is_some_and(|rules| rules.iter().any(|rule| matches!(
                    rule.kind,
                    ComplexAntecedentKind::MinCard { cardinality: 1, .. }
                ))),
            "E33: ≥n R.C must be collected in the post-saturation index"
        );
        assert!(
            t.complex_antecedent_rules.values().all(|rules| rules
                .iter()
                .all(|rule| !matches!(rule.kind, ComplexAntecedentKind::Some { .. }))),
            "the data antecedent must not be registered under a role"
        );
    }

    /// §12.3.4: with the flag off the drain and the gate widening are both
    /// inert — the exact pre-E26 `Nominal`-only gate remains.
    #[test]
    fn flag_off_derives_nothing_on_generated_nodes() {
        let c = named("http://ex.org/C");
        let d = named("http://ex.org/D");
        let ant = some("http://ex.org/R", c);

        let mut off = empty_tableau();
        off.expression_forward_chaining = false;
        off.add_forward_rule(&ant, &d);
        let node = off.add_node(NodeType::Generated).expect("node");
        off.add_concept_to_node(node, ConceptLabel::Complex(Box::new(ant.clone())))
            .expect("insert");
        assert!(
            !has_label(&off, node, &d),
            "flag off must not drain on a Generated node"
        );

        let mut on = empty_tableau();
        on.add_forward_rule(&ant.clone(), &d);
        let node = on.add_node(NodeType::Generated).expect("node");
        on.add_concept_to_node(node, ConceptLabel::Complex(Box::new(ant)))
            .expect("insert");
        assert!(
            has_label(&on, node, &d),
            "flag on must drain on a Generated node"
        );
    }

    /// §12.9 audit: unfold-derived labels on a **hyper merge target** ARE
    /// journaled. `merge_nodes_trail` diffs the target's label set around the
    /// queueing `add_concept_to_node` call, so labels the named walk seeds
    /// (`seed_concept`) get their own `LabelAdded` records.
    #[test]
    fn hyper_merge_journals_unfold_derived_labels() {
        let mut t = empty_tableau();
        t.expression_forward_chaining = false;
        let c = named("http://ex.org/C");
        let d = named("http://ex.org/D");
        t.add_forward_rule(&c, &d);

        let target = t.add_node(NodeType::Nominal).expect("target");
        let source = t.add_node(NodeType::Generated).expect("source");
        t.seed_concept(source, ConceptLabel::Complex(Box::new(c.clone())));

        let mut trail = crate::core::tableau::hyper::trail::Trail::new();
        t.merge_nodes_trail(target, source, &mut trail)
            .expect("merge");
        assert!(has_label(&t, target, &c), "merge copied C");
        assert!(has_label(&t, target, &d), "the walk unfolded C → D");
        assert_eq!(
            trail
                .record_kinds()
                .iter()
                .filter(|kind| **kind == "LabelAdded")
                .count(),
            2,
            "both the copied label and the unfold-derived label must be journaled"
        );
    }

    /// §12.3.4: under hyper (flag off) the merge wrapper performs **no**
    /// expression-rule derivation, so a merge cannot smuggle in unjournaled
    /// semantics.
    #[test]
    fn hyper_merge_does_not_drain_expression_rules() {
        let mut t = empty_tableau();
        t.expression_forward_chaining = false;
        let c = named("http://ex.org/C");
        let d = named("http://ex.org/D");
        let ant = some("http://ex.org/R", c.clone());
        t.add_forward_rule(&ant, &d);

        let target = t.add_node(NodeType::Nominal).expect("target");
        let source = t.add_node(NodeType::Generated).expect("source");
        t.seed_concept(source, ConceptLabel::Complex(Box::new(ant.clone())));

        let mut trail = crate::core::tableau::hyper::trail::Trail::new();
        t.merge_nodes_trail(target, source, &mut trail)
            .expect("merge");
        assert!(
            has_label(&t, target, &ant),
            "merge copied the complex label"
        );
        assert!(
            !has_label(&t, target, &d),
            "flag off must not fire expression rules on a merge target"
        );
    }

    /// §12.3.3/§12.3.5: the widened named-unfold gate also refuses `Root`
    /// (the drain half is covered by [`Self::drain_refuses_root`]).
    #[test]
    fn forward_unfold_gate_refuses_root() {
        let mut t = empty_tableau();
        let root = t.add_node(NodeType::Root).expect("root");
        assert!(!t.forward_unfold_gate(root));
    }

    /// §12.3.3: the drain refuses `Root` even with the flag on.
    #[test]
    fn drain_refuses_root() {
        let mut t = empty_tableau();
        let c = named("http://ex.org/C");
        let d = named("http://ex.org/D");
        let ant = some("http://ex.org/R", c);
        t.add_forward_rule(&ant, &d);
        let root = t.add_node(NodeType::Root).expect("root");
        t.seed_concept(root, ConceptLabel::Complex(Box::new(ant.clone())));
        t.drain_expression_rules(root, vec![ConceptLabel::Complex(Box::new(ant))])
            .expect("drain");
        assert!(
            !has_label(&t, root, &d),
            "Root labels are clash-exempt TBox encodings; the drain must not fire"
        );
    }
}

/// E32 follow-up (B-MAJOR-1): the semantic union test is what makes the
/// distribution cap safe. These tests register the **literal** intersection
/// rule directly through [`Tableau::add_forward_rule`], bypassing
/// `register_subclass_rule` — i.e. exactly the state reached when the
/// distribution cap declines — and assert that the rule still fires on a node
/// carrying one disjunct per union operand.
#[cfg(test)]
mod e32_semantic_tests {
    use super::*;
    use crate::ontology::{Class, IRI};

    fn empty_tableau() -> Tableau {
        Tableau::new(ReasoningConfig::default(), Arc::new(Ontology::new()))
    }

    fn named(iri: &str) -> ClassExpression {
        ClassExpression::Class(Class::new(IRI::new(iri)))
    }

    fn union(operands: Vec<ClassExpression>) -> ClassExpression {
        ClassExpression::ObjectUnionOf(operands)
    }

    fn intersection(operands: Vec<ClassExpression>) -> ClassExpression {
        ClassExpression::ObjectIntersectionOf(operands)
    }

    fn has_label(tableau: &Tableau, node: NodeId, expr: &ClassExpression) -> bool {
        tableau.nodes[node]
            .concepts
            .contains(&ConceptLabel::Complex(Box::new(expr.clone())))
    }

    /// Seed `labels` on a fresh non-Root node and drain the expression rules.
    fn drain_with(tableau: &mut Tableau, labels: &[ClassExpression]) -> NodeId {
        let node = tableau.add_node(NodeType::Generated).expect("node");
        for label in labels {
            tableau.seed_concept(node, ConceptLabel::Complex(Box::new(label.clone())));
        }
        let seeds = labels
            .iter()
            .map(|label| ConceptLabel::Complex(Box::new(label.clone())))
            .collect();
        tableau.drain_expression_rules(node, seeds).expect("drain");
        node
    }

    /// `B1 ⊓ (E ⊔ D) ⊑ owl:Nothing` with `B1` and `E` on the node, but the
    /// rule registered **without** distribution. `E ⊨ E ⊔ D`, so the semantic
    /// test fires it and the node gets `owl:Nothing`.
    #[test]
    fn undistributed_union_operand_fires_semantically() {
        let b1 = named("http://ex.org/B1");
        let e = named("http://ex.org/E");
        let d = named("http://ex.org/D");
        let nothing = named("http://www.w3.org/2002/07/owl#Nothing");
        let antecedent = intersection(vec![b1.clone(), union(vec![e.clone(), d])]);

        let mut t = empty_tableau();
        t.add_forward_rule(&antecedent, &nothing);
        let node = drain_with(&mut t, &[b1, e]);
        assert!(
            has_label(&t, node, &nothing),
            "the semantic union operand must fire the undistributed rule"
        );
    }

    /// Control for the same rule: `B1` alone does not satisfy `E ⊔ D`, so the
    /// consequence must not be derived (no over-derivation).
    #[test]
    fn undistributed_union_operand_needs_a_disjunct() {
        let b1 = named("http://ex.org/B1");
        let e = named("http://ex.org/E");
        let d = named("http://ex.org/D");
        let nothing = named("http://www.w3.org/2002/07/owl#Nothing");
        let antecedent = intersection(vec![b1.clone(), union(vec![e, d])]);

        let mut t = empty_tableau();
        t.add_forward_rule(&antecedent, &nothing);
        let node = drain_with(&mut t, &[b1]);
        assert!(
            !has_label(&t, node, &nothing),
            "B1 alone must not satisfy the union conjunct"
        );
    }

    /// Nested shape `B1 ⊓ (E ⊓ (D ⊔ G))`: the inner intersection is
    /// conjunctive and the innermost union is read per disjunct, so `B1, E, G`
    /// fires the rule while `B1, E` (no disjunct) does not.
    #[test]
    fn nested_union_inside_intersection_fires_semantically() {
        let b1 = named("http://ex.org/B1");
        let e = named("http://ex.org/E");
        let d = named("http://ex.org/D");
        let g = named("http://ex.org/G");
        let nothing = named("http://www.w3.org/2002/07/owl#Nothing");
        let antecedent = intersection(vec![
            b1.clone(),
            intersection(vec![e.clone(), union(vec![d, g.clone()])]),
        ]);

        let mut with_g = empty_tableau();
        with_g.add_forward_rule(&antecedent, &nothing);
        let node = drain_with(&mut with_g, &[b1.clone(), e.clone(), g]);
        assert!(
            has_label(&with_g, node, &nothing),
            "G satisfies the inner union through the nested intersection"
        );

        let mut without_disjunct = empty_tableau();
        without_disjunct.add_forward_rule(&antecedent, &nothing);
        let node = drain_with(&mut without_disjunct, &[b1, e]);
        assert!(
            !has_label(&without_disjunct, node, &nothing),
            "no inner disjunct ⇒ the nested union conjunct is unsatisfied"
        );
    }

    /// Above `MAX_DISTRIBUTED_ANTECEDENT_BRANCHES`: nine binary unions would
    /// need 2⁹ = 512 branches, so distribution declines. The literal rule must
    /// still fire on `B1, E₀, …, E₈` — the semantic path decides.
    #[test]
    fn above_cap_literal_rule_decides_semantically() {
        let b1 = named("http://ex.org/B1");
        let nothing = named("http://www.w3.org/2002/07/owl#Nothing");
        let mut conjuncts = vec![b1.clone()];
        let mut labels = vec![b1];
        for i in 0..9 {
            let e = named(&format!("http://ex.org/E{i}"));
            let d = named(&format!("http://ex.org/D{i}"));
            conjuncts.push(union(vec![e.clone(), d]));
            labels.push(e);
        }
        let antecedent = intersection(conjuncts);

        assert!(
            Tableau::distribute_antecedent(&antecedent).is_none(),
            "fixture must exceed the 256-branch cap"
        );

        let mut t = empty_tableau();
        t.add_forward_rule(&antecedent, &nothing);
        let node = drain_with(&mut t, &labels);
        assert!(
            has_label(&t, node, &nothing),
            "the semantic test must decide the literal rule above the cap"
        );
    }
}
