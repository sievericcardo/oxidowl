//! Ground fact store for the hypertableau engine (design §2 / §3).
//!
//! The store holds the *ground* facts the hyperresolution loop resolves
//! against: class atoms `C(n)` (including `¬C` and pseudo-atoms such as
//! `∃R.C`), role atoms `R(n₁,n₂)` and data atoms `p(n, literal)`.
//!
//! Equality (`eq`) is not stored as a fact: merges are applied immediately to
//! the union-find [`GroundFactStore::rep`] **and** to the underlying
//! [`Tableau`](crate::core::tableau::Tableau) (via `merge_nodes`), so every
//! lookup resolves a node through its representative (invariant I3).
//! Inequality (`neq`) is stored as normalised pairs so an equality head that
//! forces two known-distinct nodes together is a clash.

use super::trail::{Trail, TrailRecord};
use crate::core::tableau::node::NodeId;
use crate::ontology::Literal;
use std::collections::{HashMap, HashSet};

/// A ground fact of the store.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Fact {
    /// Unary class atom `C(node)` — predicates include plain class names,
    /// `¬C` complements, pseudo-atoms (`∃R.C`, `(C ⊓ D)`, …) and
    /// `owl:Thing`-style markers.
    Class { node: NodeId, predicate: String },
    /// Binary role atom `R(from, to)` — `inv(R)` predicates are stored under
    /// their canonical `inv(…)` display form.
    Role {
        from: NodeId,
        to: NodeId,
        predicate: String,
    },
    /// Data atom `p(node, literal)` — the full [`Literal`] (value, language,
    /// datatype) is kept so value-space equality matches the traditional
    /// engine's `literal_values_equal` semantics.
    Data {
        node: NodeId,
        predicate: String,
        value: Literal,
    },
}

impl Fact {
    /// The predicate functor of this fact (the trigger key for the clause
    /// index).
    #[must_use]
    pub fn predicate(&self) -> &str {
        match self {
            Fact::Class { predicate, .. }
            | Fact::Role { predicate, .. }
            | Fact::Data { predicate, .. } => predicate,
        }
    }
}

/// `u32` provenance sentinel for an **unattributable** derivation cone
/// (`wiki backend/oxidowl-hypertableau-design` §13.9.2): a conflict that touches this must degrade
/// to chronological backtracking (`conflict := top`).
pub(crate) const PROVENANCE_TOP: u32 = u32::MAX;

/// Insertion outcome of [`GroundFactStore::insert`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsertOutcome {
    /// The fact was new.
    Inserted,
    /// The fact was already present (dedup).
    Duplicate,
}

/// One in-place edit of a `class_by_pred` bucket performed by
/// [`GroundFactStore::merge_trail`].
///
/// `index` is the position **at the moment the forward edit ran**, so undoing
/// the ops of one bucket in reverse order restores the bucket byte-for-byte
/// (P4): a `Drop` inserts its old value back at `index`, a `Rewrite` assigns
/// its old value back at `index`.
#[derive(Debug, Clone)]
pub(crate) enum ClassIndexOp {
    /// Source entry rewritten to the target at `index`.
    Rewrite { index: usize, old: NodeId },
    /// Source entry dropped because the rewritten key already existed.
    Drop { index: usize, old: NodeId },
}

/// The class edits of one functor bucket (at most one op today, grouped for
/// symmetry with the multi-entry role/data buckets).
#[derive(Debug, Clone)]
pub(crate) struct ClassBucketUndo {
    pub(crate) predicate: String,
    pub(crate) ops: Vec<ClassIndexOp>,
}

/// One in-place edit of a `role_by_pred` bucket (see [`ClassIndexOp`] for the
/// index contract).
#[derive(Debug, Clone)]
pub(crate) enum RoleIndexOp {
    Rewrite { index: usize, old: (NodeId, NodeId) },
    Drop { index: usize, old: (NodeId, NodeId) },
}

/// The role edits of one functor bucket.
#[derive(Debug, Clone)]
pub(crate) struct RoleBucketUndo {
    pub(crate) predicate: String,
    pub(crate) ops: Vec<RoleIndexOp>,
}

/// One in-place edit of a `data_by_pred` bucket (see [`ClassIndexOp`] for the
/// index contract).
#[derive(Debug, Clone)]
pub(crate) enum DataIndexOp {
    Rewrite {
        index: usize,
        old: (NodeId, Literal),
    },
    Drop {
        index: usize,
        old: (NodeId, Literal),
    },
}

/// The data edits of one functor bucket.
#[derive(Debug, Clone)]
pub(crate) struct DataBucketUndo {
    pub(crate) predicate: String,
    pub(crate) ops: Vec<DataIndexOp>,
}

/// One `neq` rewrite: the old normalised pair, the rewritten pair
/// (`None` when it collapsed to `a == b`), and whether the rewritten pair
/// already existed pre-merge (so undo must leave it in place).
#[derive(Debug, Clone)]
pub(crate) struct NeqMergeOp {
    pub(crate) old: (NodeId, NodeId),
    pub(crate) new: Option<(NodeId, NodeId)>,
    pub(crate) new_pre_existed: bool,
}

/// One provenance restore of a merge (E25 §13.9.5).
///
/// `fact` is a **post-merge** key (the target-side fact) or a **pre-merge**
/// source fact; `old` is the value to restore (`None` removes the key, meaning
/// the post-merge fact did not exist before and the undo's fact restore removes
/// it).
#[derive(Debug, Clone)]
pub(crate) struct ProvenanceMergeOp {
    pub(crate) fact: Fact,
    pub(crate) old: Option<u32>,
}

/// Exact pre-merge delta of [`GroundFactStore::merge_trail`] (design
/// `wiki backend/oxidowl-hypertableau-design` §11.3, invariant U3).
///
/// Only the entries that actually changed are journaled: class/role/data
/// entries mentioning the source (with their bucket positions), the two
/// `class_by_node` sets that move, the source-mentioning `neq` pairs, and the
/// `individual_nodes` names bound to the source. Everything else (facts and
/// index entries not mentioning the source, `predicates`) is untouched by the
/// forward merge and therefore needs no inverse.
///
/// Undo is rep-agnostic (U4): it never re-enters
/// `insert_class`/`insert_role`/`insert_data`/`add_neq`/`register_individual`;
/// it writes the recorded literal ids through raw field access.
#[derive(Debug, Clone)]
pub(crate) struct StoreMergeUndo {
    pub(crate) source: NodeId,
    pub(crate) target: NodeId,
    pub(crate) class_ops: Vec<ClassBucketUndo>,
    /// `class_by_node[source]` pre-merge (`None` when the key was absent).
    pub(crate) source_classes: Option<HashSet<String>>,
    /// `class_by_node[target]` pre-merge (`None` when the key was absent).
    pub(crate) target_classes: Option<HashSet<String>>,
    pub(crate) role_ops: Vec<RoleBucketUndo>,
    pub(crate) data_ops: Vec<DataBucketUndo>,
    pub(crate) neq_ops: Vec<NeqMergeOp>,
    /// `individual_nodes` names whose value was `source` pre-merge.
    pub(crate) individuals: Vec<String>,
    /// Provenance restores for every source fact removed and every target-side
    /// fact rewritten/raised by this merge (U3/U4 discipline, E25 §13.9.5).
    pub(crate) prov_ops: Vec<ProvenanceMergeOp>,
}

/// Ground fact store with per-functor indexes, equality representatives and
/// inequality records.
#[derive(Debug, Default, Clone)]
pub struct GroundFactStore {
    /// Source of truth — every mutation goes through [`Self::insert`] /
    /// [`Self::merge`], which keep the indexes in sync.
    facts: HashSet<Fact>,
    /// class predicate → nodes carrying it
    class_by_pred: HashMap<String, Vec<NodeId>>,
    /// node → class predicates on it (clash checks, pseudo expansion)
    class_by_node: HashMap<NodeId, HashSet<String>>,
    /// role predicate → edges
    role_by_pred: HashMap<String, Vec<(NodeId, NodeId)>>,
    /// data predicate → (node, value) pairs
    data_by_pred: HashMap<String, Vec<(NodeId, Literal)>>,
    /// every predicate ever seen — cheap trigger pre-check for the clause
    /// index (a clause whose trigger functor has no facts cannot fire)
    predicates: HashSet<String>,
    /// union-find representative of each node id (`rep[i] == i` ⇔ root)
    rep: Vec<NodeId>,
    /// normalised `(min, max)` pairs of known-distinct nodes
    neq: HashSet<(NodeId, NodeId)>,
    /// individual display name → node (both the full IRI/`_:id` form carried
    /// by `Nominal` labels and the clause-level short form produced by
    /// `individual_to_string`)
    individual_nodes: HashMap<String, NodeId>,
    /// E25 per-fact provenance: the maximum decision id in the fact's
    /// derivation cone (`0` = seed-level, [`PROVENANCE_TOP`] = unattributable).
    /// One `u32` per fact, never per decision × fact (§13.9.6).
    provenance: HashMap<Fact, u32>,
}

impl GroundFactStore {
    /// Create an empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register `node` in the union-find (idempotent).
    pub fn ensure_node(&mut self, node: NodeId) {
        while self.rep.len() <= node {
            let id = self.rep.len();
            self.rep.push(id);
        }
    }

    /// The union-find representative of `node` (path-following, read-only).
    #[must_use]
    pub fn rep(&self, node: NodeId) -> NodeId {
        let mut n = node;
        while n < self.rep.len() && self.rep[n] != n {
            n = self.rep[n];
        }
        n
    }

    /// Number of registered nodes.
    #[must_use]
    pub fn node_count(&self) -> usize {
        self.rep.len()
    }

    /// Insert a class fact (node resolved through the union-find first).
    pub fn insert_class(&mut self, node: NodeId, predicate: impl Into<String>) -> InsertOutcome {
        self.insert_class_with_prov(node, predicate, 0)
    }

    /// [`Self::insert_class`] seeded with an explicit provenance value.
    pub(crate) fn insert_class_with_prov(
        &mut self,
        node: NodeId,
        predicate: impl Into<String>,
        prov: u32,
    ) -> InsertOutcome {
        self.ensure_node(node);
        let node = self.rep(node);
        let predicate = predicate.into();
        self.insert_with_prov(Fact::Class { node, predicate }, prov)
    }

    /// Insert a role fact (endpoints resolved through the union-find first).
    pub fn insert_role(
        &mut self,
        from: NodeId,
        to: NodeId,
        predicate: impl Into<String>,
    ) -> InsertOutcome {
        self.insert_role_with_prov(from, to, predicate, 0)
    }

    /// [`Self::insert_role`] seeded with an explicit provenance value.
    pub(crate) fn insert_role_with_prov(
        &mut self,
        from: NodeId,
        to: NodeId,
        predicate: impl Into<String>,
        prov: u32,
    ) -> InsertOutcome {
        self.ensure_node(from);
        self.ensure_node(to);
        let (from, to) = (self.rep(from), self.rep(to));
        let predicate = predicate.into();
        self.insert_with_prov(
            Fact::Role {
                from,
                to,
                predicate,
            },
            prov,
        )
    }

    /// Insert a data fact (node resolved through the union-find first).
    pub fn insert_data(
        &mut self,
        node: NodeId,
        predicate: impl Into<String>,
        value: Literal,
    ) -> InsertOutcome {
        self.insert_data_with_prov(node, predicate, value, 0)
    }

    /// [`Self::insert_data`] seeded with an explicit provenance value.
    pub(crate) fn insert_data_with_prov(
        &mut self,
        node: NodeId,
        predicate: impl Into<String>,
        value: Literal,
        prov: u32,
    ) -> InsertOutcome {
        self.ensure_node(node);
        let node = self.rep(node);
        let predicate = predicate.into();
        self.insert_with_prov(
            Fact::Data {
                node,
                predicate,
                value,
            },
            prov,
        )
    }

    /// Insert any fact with dedup; returns whether it was new. Seeds the
    /// fact's provenance at `0` (see `Self::insert_with_prov` for derived
    /// facts).
    pub fn insert(&mut self, fact: Fact) -> InsertOutcome {
        self.insert_with_prov(fact, 0)
    }

    /// Insert any fact with dedup and an explicit provenance value.
    ///
    /// A duplicate keeps the **first writer's** cone (raising it later is an
    /// optimisation, not a requirement — §13.9.2).
    pub(crate) fn insert_with_prov(&mut self, fact: Fact, prov: u32) -> InsertOutcome {
        let fact = match fact {
            Fact::Class { node, predicate } => {
                self.ensure_node(node);
                Fact::Class {
                    node: self.rep(node),
                    predicate,
                }
            }
            Fact::Role {
                from,
                to,
                predicate,
            } => {
                self.ensure_node(from);
                self.ensure_node(to);
                Fact::Role {
                    from: self.rep(from),
                    to: self.rep(to),
                    predicate,
                }
            }
            Fact::Data {
                node,
                predicate,
                value,
            } => {
                self.ensure_node(node);
                Fact::Data {
                    node: self.rep(node),
                    predicate,
                    value,
                }
            }
        };
        if !self.facts.insert(fact.clone()) {
            return InsertOutcome::Duplicate;
        }
        self.provenance.insert(fact.clone(), prov);
        self.predicates.insert(fact.predicate().to_string());
        match fact {
            Fact::Class { node, predicate } => {
                self.class_by_pred
                    .entry(predicate.clone())
                    .or_default()
                    .push(node);
                self.class_by_node
                    .entry(node)
                    .or_default()
                    .insert(predicate);
            }
            Fact::Role {
                from,
                to,
                predicate,
            } => {
                self.role_by_pred
                    .entry(predicate)
                    .or_default()
                    .push((from, to));
            }
            Fact::Data {
                node,
                predicate,
                value,
            } => {
                self.data_by_pred
                    .entry(predicate)
                    .or_default()
                    .push((node, value));
            }
        }
        InsertOutcome::Inserted
    }

    /// Total number of facts (budget accounting).
    #[must_use]
    pub fn len(&self) -> usize {
        self.facts.len()
    }

    /// Number of stored inequality (`≠`) pairs.
    ///
    /// E28: `≥n` expansion certifies its created witnesses pairwise, so this is
    /// the quadratic half of the memory footprint. It is charged against the
    /// engine's work budget by
    /// `HyperTableauEngine::cardinality_expansion_budget_reason`.
    #[must_use]
    pub(crate) fn neq_len(&self) -> usize {
        self.neq.len()
    }

    /// Whether the store holds no facts.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.facts.is_empty()
    }

    /// E25 provenance of one already-normalised fact (`0` when the key is
    /// absent — every inserted fact gets an entry, so absence means seed-level
    /// in practice).
    #[must_use]
    pub(crate) fn fact_prov(&self, fact: &Fact) -> u32 {
        self.provenance.get(fact).copied().unwrap_or(0)
    }

    /// E25 provenance of the class fact `predicate(node)`.
    #[must_use]
    pub(crate) fn class_prov(&self, node: NodeId, predicate: &str) -> u32 {
        self.fact_prov(&Fact::Class {
            node: self.rep(node),
            predicate: predicate.to_string(),
        })
    }

    /// E25 provenance of the role fact `predicate(from, to)`.
    #[must_use]
    pub(crate) fn role_prov(&self, from: NodeId, to: NodeId, predicate: &str) -> u32 {
        self.fact_prov(&Fact::Role {
            from: self.rep(from),
            to: self.rep(to),
            predicate: predicate.to_string(),
        })
    }

    /// E25 provenance of the data fact `predicate(node, value)`.
    #[must_use]
    pub(crate) fn data_prov(&self, node: NodeId, predicate: &str, value: &Literal) -> u32 {
        self.fact_prov(&Fact::Data {
            node: self.rep(node),
            predicate: predicate.to_string(),
            value: value.clone(),
        })
    }

    /// Every live fact's provenance entry (E25 I-BJ3 debug assertion).
    #[cfg(debug_assertions)]
    pub(crate) fn provenance_entries(&self) -> impl Iterator<Item = (&Fact, u32)> {
        self.provenance.iter().map(|(fact, prov)| (fact, *prov))
    }

    /// Overwrite one fact's provenance (trail undo path only).
    pub(crate) fn set_fact_prov_raw(&mut self, fact: &Fact, prov: u32) {
        self.provenance.insert(fact.clone(), prov);
    }

    /// Whether any fact with this functor has ever been inserted — the
    /// trigger-predicate pre-check of the clause index.
    #[must_use]
    pub fn has_predicate(&self, predicate: &str) -> bool {
        self.predicates.contains(predicate)
    }

    /// All nodes known to the store (candidates for `owl:Thing`-style
    /// bodies).
    #[must_use]
    pub fn all_nodes(&self) -> Vec<NodeId> {
        (0..self.rep.len()).filter(|&n| self.rep[n] == n).collect()
    }

    /// Nodes carrying the class predicate (representative-normalised).
    #[must_use]
    pub fn class_nodes(&self, predicate: &str) -> &[NodeId] {
        self.class_by_pred
            .get(predicate)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// Whether `node` carries `predicate`.
    #[must_use]
    pub fn node_has_class(&self, node: NodeId, predicate: &str) -> bool {
        let node = self.rep(node);
        self.class_by_node
            .get(&node)
            .is_some_and(|set| set.contains(predicate))
    }

    /// Every class predicate on `node`.
    pub fn node_classes(&self, node: NodeId) -> impl Iterator<Item = &str> {
        let node = self.rep(node);
        self.class_by_node
            .get(&node)
            .map(|s| s.iter().map(String::as_str))
            .into_iter()
            .flatten()
    }

    /// Every stored class fact `(node, predicate)` — used by the engine's
    /// initial pseudo-label expansion pass after seeding.
    pub fn class_facts(&self) -> impl Iterator<Item = (NodeId, &str)> {
        self.facts.iter().filter_map(|f| match f {
            Fact::Class { node, predicate } => Some((*node, predicate.as_str())),
            _ => None,
        })
    }

    /// Edges for the role predicate.
    #[must_use]
    pub fn role_tuples(&self, predicate: &str) -> &[(NodeId, NodeId)] {
        self.role_by_pred
            .get(predicate)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// Every role predicate with at least one stored edge (insertion order of
    /// the hash map — callers that need determinism must sort).
    ///
    /// Used by the fragment guard in `HyperTableauEngine::new`: a *told*
    /// `owl:topObjectProperty` / `owl:bottomObjectProperty` edge is a role
    /// fact no unary-label or clause scan can see, so the store is the only
    /// place the direct API can catch it.
    pub fn role_predicates(&self) -> impl Iterator<Item = &str> {
        self.role_by_pred.keys().map(String::as_str)
    }

    /// Every data-property predicate with at least one stored value
    /// (see [`Self::role_predicates`] for why the guard needs it).
    pub fn data_predicates(&self) -> impl Iterator<Item = &str> {
        self.data_by_pred.keys().map(String::as_str)
    }

    /// `(node, value)` pairs for the data predicate.
    #[must_use]
    pub fn data_tuples(&self, predicate: &str) -> &[(NodeId, Literal)] {
        self.data_by_pred
            .get(predicate)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    /// Record `a ≠ b` (normalised; `a == b` is ignored — the caller raises
    /// the clash).
    pub fn add_neq(&mut self, a: NodeId, b: NodeId) {
        self.ensure_node(a);
        self.ensure_node(b);
        let (a, b) = (self.rep(a), self.rep(b));
        if a == b {
            return;
        }
        let pair = if a < b { (a, b) } else { (b, a) };
        self.neq.insert(pair);
    }

    /// Whether the store records `a ≠ b`.
    #[must_use]
    pub fn is_neq(&self, a: NodeId, b: NodeId) -> bool {
        let (a, b) = (self.rep(a), self.rep(b));
        if a == b {
            return false;
        }
        let pair = if a < b { (a, b) } else { (b, a) };
        self.neq.contains(&pair)
    }

    /// Register an individual display name for `node` (nominal-seeded name
    /// and clause short form both land here).
    pub fn register_individual(&mut self, name: impl Into<String>, node: NodeId) {
        self.ensure_node(node);
        let node = self.rep(node);
        self.individual_nodes.insert(name.into(), node);
    }

    /// Resolve an individual display name (full IRI, local name or `_:id`)
    /// to its node.
    #[must_use]
    pub fn individual(&self, name: &str) -> Option<NodeId> {
        self.individual_nodes.get(name).map(|&n| self.rep(n))
    }

    /// Whether `node` (or its representative) has a registered individual
    /// name. Union splitting refuses to branch on nodes without one.
    #[must_use]
    pub fn has_individual(&self, node: NodeId) -> bool {
        let node = self.rep(node);
        self.individual_nodes
            .values()
            .any(|&registered| self.rep(registered) == node)
    }

    /// Merge `source` into `target`: rewrite every fact mentioning `source`,
    /// then rebuild the indexes wholesale (M1 simplicity; the undo/trailing
    /// design of §3.1 lands in M2 together with backtracking).
    pub fn merge(&mut self, source: NodeId, target: NodeId) {
        self.ensure_node(source);
        self.ensure_node(target);
        let (source, target) = (self.rep(source), self.rep(target));
        if source == target {
            return;
        }
        let old_facts = std::mem::take(&mut self.facts);
        self.class_by_pred.clear();
        self.class_by_node.clear();
        self.role_by_pred.clear();
        self.data_by_pred.clear();
        self.predicates.clear();
        for fact in old_facts {
            let fact = match fact {
                Fact::Class { node, predicate } => Fact::Class {
                    node: if node == source { target } else { node },
                    predicate,
                },
                Fact::Role {
                    from,
                    to,
                    predicate,
                } => Fact::Role {
                    from: if from == source { target } else { from },
                    to: if to == source { target } else { to },
                    predicate,
                },
                Fact::Data {
                    node,
                    predicate,
                    value,
                } => Fact::Data {
                    node: if node == source { target } else { node },
                    predicate,
                    value,
                },
            };
            // Re-index through `insert` so all bookkeeping stays in one place.
            // Facts are unique post-rewrite (two facts may now coincide —
            // `insert` dedups them).
            let _ = self.insert(fact);
        }
        // Rewrite individual registrations and inequalities.
        for node in self.individual_nodes.values_mut() {
            if *node == source {
                *node = target;
            }
        }
        // Rewrite provenance keys with the facts, keeping the max cone.
        let old_prov = std::mem::take(&mut self.provenance);
        for (fact, prov) in old_prov {
            let fact = match fact {
                Fact::Class { node, predicate } => Fact::Class {
                    node: if node == source { target } else { node },
                    predicate,
                },
                Fact::Role {
                    from,
                    to,
                    predicate,
                } => Fact::Role {
                    from: if from == source { target } else { from },
                    to: if to == source { target } else { to },
                    predicate,
                },
                Fact::Data {
                    node,
                    predicate,
                    value,
                } => Fact::Data {
                    node: if node == source { target } else { node },
                    predicate,
                    value,
                },
            };
            let entry = self.provenance.entry(fact).or_insert(0);
            *entry = (*entry).max(prov);
        }
        let neq = std::mem::take(&mut self.neq);
        for (a, b) in neq {
            let a = if a == source { target } else { a };
            let b = if b == source { target } else { b };
            if a != b {
                let pair = if a < b { (a, b) } else { (b, a) };
                self.neq.insert(pair);
            }
        }
        self.ensure_node(source);
        self.rep[source] = target;
    }
}

/// Journaled merge path (E24 Phase B1, design `wiki backend/oxidowl-hypertableau-design` §11.3).
impl GroundFactStore {
    /// Merge `source` into `target` exactly like [`Self::merge`], but journal
    /// the delta into `trail` so the operation is invertible.
    ///
    /// **Semantics are those of [`Self::merge`]**: every fact mentioning
    /// `source` is re-keyed to `target`; a rewrite that lands on an already
    /// present fact is dropped (dedup collision); `neq` pairs and
    /// `individual_nodes` follow the representative; `rep[source] = target`.
    /// The difference is mechanical: instead of clearing and rebuilding all
    /// four indexes (which reorders every bucket and gives undo nothing to
    /// invert), this path edits only source-mentioning entries **in place** and
    /// records each edit with its bucket position. Buckets and facts that do
    /// not mention `source` are never touched, so they need no record.
    ///
    /// Order restoration (P4): each `Class`/`Role`/`Data` record carries the
    /// bucket `index` at the moment of the forward edit. [`Self::undo_merge`]
    /// applies those edits in reverse, so `Drop` re-inserts at the recorded
    /// index and `Rewrite` assigns the old value at the recorded index. The
    /// resulting bucket is byte-identical to the pre-merge bucket, which is
    /// what a below-merge `ClassFactAdded`/`RoleFactAdded`/`DataFactAdded`
    /// undo's `bucket.last()` LIFO assertion relies on.
    ///
    /// **Journal space** is O(source-mentioning facts + pairs + individual
    /// names) **plus a wholesale capture of both nodes' `class_by_node` sets**
    /// (needed to restore a missing target key exactly), so there is an
    /// `O(|target_classes|)` term on top of the source-sized delta.
    ///
    /// **Forward time is Θ(store), not O(source):** role discovery iterates
    /// every `role_by_pred` bucket, data discovery every `data_by_pred` bucket,
    /// and the `neq` / `individual_nodes` rewrites fully scan their
    /// collections — the store has no per-node role/data index. The in-place
    /// rewrite work is O(source-mentioning entries), but it is dominated by
    /// those scans. This is the same order as the traditional
    /// [`Self::merge`], which rebuilds all four indexes from the full fact set.
    ///
    /// No-op cases: if `source == target` after representative normalisation
    /// nothing about the store's content changes, so only a possible
    /// `ensure_node` growth (`RepAppended`) is journaled — the merge itself
    /// records nothing and is exactly invertible.
    #[allow(dead_code)] // Wired into the engine loop in E24 Phase B2; tested now.
    pub(crate) fn merge_trail(&mut self, source: NodeId, target: NodeId, trail: &mut Trail) {
        self.merge_trail_with_decision(source, target, 0, trail);
    }

    /// [`Self::merge_trail`] carrying the E25 merge decision id (the open
    /// choice point under which the merge fires; `0` when none).
    pub(crate) fn merge_trail_with_decision(
        &mut self,
        source: NodeId,
        target: NodeId,
        merge_decision: u32,
        trail: &mut Trail,
    ) {
        let rep_old_len = self.rep.len();
        self.ensure_node(source);
        self.ensure_node(target);
        if self.rep.len() > rep_old_len {
            // `ensure_node` growth is a real mutation even when the merge
            // turns out to be a no-op (same trap as `RepAppended` on a
            // duplicate fact insert, design §11.2).
            trail.push(TrailRecord::RepAppended {
                old_len: rep_old_len,
            });
        }

        let (source, target) = (self.rep(source), self.rep(target));
        if source == target {
            return;
        }

        let source_classes = self.class_by_node.get(&source).cloned();
        let target_classes = self.class_by_node.get(&target).cloned();
        // E25 §13.9.2: every merge rewrite/raise is provenance-`max`ed with the
        // open decision under which the merge fired, and the old values are
        // journaled for exact undo.
        let mut prov_ops: Vec<ProvenanceMergeOp> = Vec::new();

        // ── class facts: one source entry per predicate, rewritten or dropped
        // at its position ──────────────────────────────────────────────────
        let mut class_ops = Vec::new();
        if let Some(predicates) = &source_classes {
            for predicate in predicates {
                let old_fact = Fact::Class {
                    node: source,
                    predicate: predicate.clone(),
                };
                let new_fact = Fact::Class {
                    node: target,
                    predicate: predicate.clone(),
                };
                let removed = self.facts.remove(&old_fact);
                debug_assert!(
                    removed,
                    "merge_trail: missing source class fact {old_fact:?}"
                );
                let old_prov = self.provenance.remove(&old_fact).unwrap_or(0);
                prov_ops.push(ProvenanceMergeOp {
                    fact: old_fact.clone(),
                    old: Some(old_prov),
                });
                let prior_prov = self.provenance.get(&new_fact).copied();
                let inserted = self.facts.insert(new_fact.clone());
                let new_prov = merge_decision.max(old_prov).max(prior_prov.unwrap_or(0));
                self.provenance.insert(new_fact.clone(), new_prov);
                if let Some(prior) = prior_prov
                    && new_prov > prior
                {
                    trail.push(TrailRecord::ProvenanceUpdated {
                        fact: new_fact.clone(),
                        old: prior,
                    });
                }
                prov_ops.push(ProvenanceMergeOp {
                    fact: new_fact,
                    old: prior_prov,
                });
                let bucket = self
                    .class_by_pred
                    .get_mut(predicate)
                    .expect("merge_trail: class_by_node/class_by_pred out of sync");
                let index = bucket
                    .iter()
                    .position(|&node| node == source)
                    .expect("merge_trail: missing class_by_pred entry for source");
                let op = if inserted {
                    bucket[index] = target;
                    ClassIndexOp::Rewrite { index, old: source }
                } else {
                    bucket.remove(index);
                    ClassIndexOp::Drop { index, old: source }
                };
                class_ops.push(ClassBucketUndo {
                    predicate: predicate.clone(),
                    ops: vec![op],
                });
            }
        }

        // `class_by_node[source]` moves to `target` (set union). Captured
        // wholesale for the two nodes only — content-based, order-free.
        if let Some(predicates) = &source_classes {
            let target_set = self.class_by_node.entry(target).or_default();
            for predicate in predicates {
                target_set.insert(predicate.clone());
            }
        }
        self.class_by_node.remove(&source);

        // Completeness guard (debug only, O(F)): the class phase above is
        // driven by `class_by_node`. If that key was *absent* while a
        // `class_by_pred` bucket still mentions the source, the two indexes
        // have desynced (a fact exists without its node key) and this merge
        // would silently leave the fact under `source` — a missed join after
        // undo. Fail loudly instead.
        debug_assert!(
            source_classes.is_some()
                || !self
                    .class_by_pred
                    .values()
                    .any(|bucket| bucket.contains(&source)),
            "merge_trail: class_by_node[{source}] absent but class_by_pred contains it"
        );

        // ── role facts ──────────────────────────────────────────────────────
        let mut role_ops = Vec::new();
        let role_predicates: Vec<String> = self.role_by_pred.keys().cloned().collect();
        for predicate in role_predicates {
            let mut bucket = self
                .role_by_pred
                .remove(&predicate)
                .expect("merge_trail: role bucket vanished while iterating");
            let mut ops = Vec::new();
            let mut index = 0;
            while index < bucket.len() {
                let (from, to) = bucket[index];
                if from != source && to != source {
                    index += 1;
                    continue;
                }
                let new_from = if from == source { target } else { from };
                let new_to = if to == source { target } else { to };
                let old_fact = Fact::Role {
                    from,
                    to,
                    predicate: predicate.clone(),
                };
                let new_fact = Fact::Role {
                    from: new_from,
                    to: new_to,
                    predicate: predicate.clone(),
                };
                let removed = self.facts.remove(&old_fact);
                debug_assert!(
                    removed,
                    "merge_trail: missing source role fact {old_fact:?}"
                );
                let old_prov = self.provenance.remove(&old_fact).unwrap_or(0);
                prov_ops.push(ProvenanceMergeOp {
                    fact: old_fact.clone(),
                    old: Some(old_prov),
                });
                let prior_prov = self.provenance.get(&new_fact).copied();
                let inserted = self.facts.insert(new_fact.clone());
                let new_prov = merge_decision.max(old_prov).max(prior_prov.unwrap_or(0));
                self.provenance.insert(new_fact.clone(), new_prov);
                if let Some(prior) = prior_prov
                    && new_prov > prior
                {
                    trail.push(TrailRecord::ProvenanceUpdated {
                        fact: new_fact.clone(),
                        old: prior,
                    });
                }
                prov_ops.push(ProvenanceMergeOp {
                    fact: new_fact,
                    old: prior_prov,
                });
                if inserted {
                    bucket[index] = (new_from, new_to);
                    ops.push(RoleIndexOp::Rewrite {
                        index,
                        old: (from, to),
                    });
                    index += 1;
                } else {
                    bucket.remove(index);
                    ops.push(RoleIndexOp::Drop {
                        index,
                        old: (from, to),
                    });
                }
            }
            debug_assert!(
                !bucket.is_empty(),
                "merge_trail: role bucket {predicate:?} would become an empty key"
            );
            if !ops.is_empty() {
                role_ops.push(RoleBucketUndo {
                    predicate: predicate.clone(),
                    ops,
                });
            }
            self.role_by_pred.insert(predicate, bucket);
        }

        // ── data facts ──────────────────────────────────────────────────────
        let mut data_ops = Vec::new();
        let data_predicates: Vec<String> = self.data_by_pred.keys().cloned().collect();
        for predicate in data_predicates {
            let mut bucket = self
                .data_by_pred
                .remove(&predicate)
                .expect("merge_trail: data bucket vanished while iterating");
            let mut ops = Vec::new();
            let mut index = 0;
            while index < bucket.len() {
                let (node, value) = bucket[index].clone();
                if node != source {
                    index += 1;
                    continue;
                }
                let old_fact = Fact::Data {
                    node,
                    predicate: predicate.clone(),
                    value: value.clone(),
                };
                let new_fact = Fact::Data {
                    node: target,
                    predicate: predicate.clone(),
                    value: value.clone(),
                };
                let removed = self.facts.remove(&old_fact);
                debug_assert!(
                    removed,
                    "merge_trail: missing source data fact {old_fact:?}"
                );
                let old_prov = self.provenance.remove(&old_fact).unwrap_or(0);
                prov_ops.push(ProvenanceMergeOp {
                    fact: old_fact.clone(),
                    old: Some(old_prov),
                });
                let prior_prov = self.provenance.get(&new_fact).copied();
                let inserted = self.facts.insert(new_fact.clone());
                let new_prov = merge_decision.max(old_prov).max(prior_prov.unwrap_or(0));
                self.provenance.insert(new_fact.clone(), new_prov);
                if let Some(prior) = prior_prov
                    && new_prov > prior
                {
                    trail.push(TrailRecord::ProvenanceUpdated {
                        fact: new_fact.clone(),
                        old: prior,
                    });
                }
                prov_ops.push(ProvenanceMergeOp {
                    fact: new_fact,
                    old: prior_prov,
                });
                if inserted {
                    bucket[index] = (target, value.clone());
                    ops.push(DataIndexOp::Rewrite {
                        index,
                        old: (node, value),
                    });
                    index += 1;
                } else {
                    bucket.remove(index);
                    ops.push(DataIndexOp::Drop {
                        index,
                        old: (node, value),
                    });
                }
            }
            debug_assert!(
                !bucket.is_empty(),
                "merge_trail: data bucket {predicate:?} would become an empty key"
            );
            if !ops.is_empty() {
                data_ops.push(DataBucketUndo {
                    predicate: predicate.clone(),
                    ops,
                });
            }
            self.data_by_pred.insert(predicate, bucket);
        }

        // ── inequalities ────────────────────────────────────────────────────
        // `new_pre_existed` is computed by pre-query against the live set
        // (after removing the old pair, before inserting the rewritten one) —
        // never supplied by a caller.
        let source_pairs: Vec<(NodeId, NodeId)> = self
            .neq
            .iter()
            .copied()
            .filter(|&(a, b)| a == source || b == source)
            .collect();
        let mut neq_ops = Vec::with_capacity(source_pairs.len());
        for (a, b) in source_pairs {
            let new_a = if a == source { target } else { a };
            let new_b = if b == source { target } else { b };
            let removed = self.neq.remove(&(a, b));
            debug_assert!(removed, "merge_trail: missing neq pair ({a}, {b})");
            let (new, new_pre_existed) = if new_a == new_b {
                (None, false)
            } else {
                let pair = if new_a < new_b {
                    (new_a, new_b)
                } else {
                    (new_b, new_a)
                };
                let pre_existed = self.neq.contains(&pair);
                if !pre_existed {
                    let inserted = self.neq.insert(pair);
                    debug_assert!(inserted, "merge_trail: neq pair {pair:?} already present");
                }
                (Some(pair), pre_existed)
            };
            neq_ops.push(NeqMergeOp {
                old: (a, b),
                new,
                new_pre_existed,
            });
        }

        // ── individual bindings ─────────────────────────────────────────────
        let mut individuals = Vec::new();
        for (name, node) in &mut self.individual_nodes {
            if *node == source {
                *node = target;
                individuals.push(name.clone());
            }
        }

        let undo = StoreMergeUndo {
            source,
            target,
            class_ops,
            source_classes,
            target_classes,
            role_ops,
            data_ops,
            neq_ops,
            individuals,
            prov_ops,
        };
        trail.push(TrailRecord::StoreMergeUndo(Box::new(undo)));

        // The single parent-cell write (invariant U1). `source` is a root, so
        // the generic old value happens to be `source`; recording it keeps the
        // record correct if union-by-rank/path compression ever appears.
        let old_parent = self.rep[source];
        debug_assert_eq!(old_parent, source, "merge_trail: source cell is not a root");
        self.rep[source] = target;
        trail.push(TrailRecord::ParentCell {
            index: source,
            old: old_parent,
        });
    }

    /// Exact inverse of [`Self::merge_trail`] (invariant U3).
    ///
    /// **Rep-agnostic (U4):** every write uses the literal ids recorded in
    /// [`StoreMergeUndo`], never `rep()`. Re-entering
    /// `insert_class`/`insert_role`/`insert_data`/`add_neq` here would re-key
    /// restored source facts under the merge target.
    ///
    /// Bucket edits are undone newest-first with their recorded positions, so
    /// every `Vec` bucket regains its pre-merge order exactly (P4).
    pub(crate) fn undo_merge(&mut self, undo: &StoreMergeUndo) {
        debug_assert_ne!(
            undo.source, undo.target,
            "merge undo: identity merge must not be journaled"
        );
        let StoreMergeUndo {
            source,
            target,
            class_ops,
            source_classes,
            target_classes,
            role_ops,
            data_ops,
            neq_ops,
            individuals,
            prov_ops,
        } = undo;

        for group in class_ops.iter().rev() {
            let predicate = &group.predicate;
            let bucket = self
                .class_by_pred
                .get_mut(predicate)
                .expect("merge undo: missing class_by_pred bucket");
            for op in group.ops.iter().rev() {
                match *op {
                    ClassIndexOp::Rewrite { index, old } => {
                        debug_assert_eq!(
                            bucket[index], *target,
                            "merge undo: class entry at {index} is not the rewrite"
                        );
                        bucket[index] = old;
                        let new_fact = Fact::Class {
                            node: *target,
                            predicate: predicate.clone(),
                        };
                        let old_fact = Fact::Class {
                            node: old,
                            predicate: predicate.clone(),
                        };
                        let removed = self.facts.remove(&new_fact);
                        debug_assert!(
                            removed,
                            "merge undo: missing rewritten class fact {new_fact:?}"
                        );
                        let inserted = self.facts.insert(old_fact);
                        debug_assert!(inserted, "merge undo: restored class fact already present");
                    }
                    ClassIndexOp::Drop { index, old } => {
                        let old_fact = Fact::Class {
                            node: old,
                            predicate: predicate.clone(),
                        };
                        let inserted = self.facts.insert(old_fact);
                        debug_assert!(inserted, "merge undo: dropped class fact already present");
                        bucket.insert(index, old);
                    }
                }
            }
        }

        for group in role_ops.iter().rev() {
            let predicate = &group.predicate;
            let bucket = self
                .role_by_pred
                .get_mut(predicate)
                .expect("merge undo: missing role_by_pred bucket");
            for op in group.ops.iter().rev() {
                match op {
                    RoleIndexOp::Rewrite {
                        index,
                        old: (from, to),
                    } => {
                        let new_from = if *from == *source { *target } else { *from };
                        let new_to = if *to == *source { *target } else { *to };
                        debug_assert_eq!(
                            bucket[*index],
                            (new_from, new_to),
                            "merge undo: role entry at {index} is not the rewrite"
                        );
                        bucket[*index] = (*from, *to);
                        let new_fact = Fact::Role {
                            from: new_from,
                            to: new_to,
                            predicate: predicate.clone(),
                        };
                        let old_fact = Fact::Role {
                            from: *from,
                            to: *to,
                            predicate: predicate.clone(),
                        };
                        let removed = self.facts.remove(&new_fact);
                        debug_assert!(
                            removed,
                            "merge undo: missing rewritten role fact {new_fact:?}"
                        );
                        let inserted = self.facts.insert(old_fact);
                        debug_assert!(inserted, "merge undo: restored role fact already present");
                    }
                    RoleIndexOp::Drop {
                        index,
                        old: (from, to),
                    } => {
                        let old_fact = Fact::Role {
                            from: *from,
                            to: *to,
                            predicate: predicate.clone(),
                        };
                        let inserted = self.facts.insert(old_fact);
                        debug_assert!(inserted, "merge undo: dropped role fact already present");
                        bucket.insert(*index, (*from, *to));
                    }
                }
            }
        }

        for group in data_ops.iter().rev() {
            let predicate = &group.predicate;
            let bucket = self
                .data_by_pred
                .get_mut(predicate)
                .expect("merge undo: missing data_by_pred bucket");
            for op in group.ops.iter().rev() {
                match op {
                    DataIndexOp::Rewrite {
                        index,
                        old: (node, value),
                    } => {
                        let new_node = if *node == *source { *target } else { *node };
                        debug_assert_eq!(
                            bucket[*index],
                            (new_node, value.clone()),
                            "merge undo: data entry at {index} is not the rewrite"
                        );
                        bucket[*index] = (*node, value.clone());
                        let new_fact = Fact::Data {
                            node: new_node,
                            predicate: predicate.clone(),
                            value: value.clone(),
                        };
                        let old_fact = Fact::Data {
                            node: *node,
                            predicate: predicate.clone(),
                            value: value.clone(),
                        };
                        let removed = self.facts.remove(&new_fact);
                        debug_assert!(
                            removed,
                            "merge undo: missing rewritten data fact {new_fact:?}"
                        );
                        let inserted = self.facts.insert(old_fact);
                        debug_assert!(inserted, "merge undo: restored data fact already present");
                    }
                    DataIndexOp::Drop {
                        index,
                        old: (node, value),
                    } => {
                        let old_fact = Fact::Data {
                            node: *node,
                            predicate: predicate.clone(),
                            value: value.clone(),
                        };
                        let inserted = self.facts.insert(old_fact);
                        debug_assert!(inserted, "merge undo: dropped data fact already present");
                        bucket.insert(*index, (*node, value.clone()));
                    }
                }
            }
        }

        for op in neq_ops.iter().rev() {
            if let Some(pair) = op.new
                && !op.new_pre_existed
            {
                self.remove_neq_raw(pair);
            }
            self.insert_neq_raw(op.old);
        }

        for name in individuals {
            self.set_individual_raw(name, Some(*source));
        }

        match source_classes {
            Some(set) => {
                self.class_by_node.insert(*source, set.clone());
            }
            None => {
                self.class_by_node.remove(source);
            }
        }
        match target_classes {
            Some(set) => {
                self.class_by_node.insert(*target, set.clone());
            }
            None => {
                self.class_by_node.remove(target);
            }
        }

        // Provenance restores last: the fact undo above has already
        // re-inserted/removed the keys these ops name. Assignment restores are
        // idempotent with an overlapping `ProvenanceUpdated` record.
        for op in prov_ops.iter().rev() {
            match op.old {
                Some(prov) => {
                    self.provenance.insert(op.fact.clone(), prov);
                }
                None => {
                    self.provenance.remove(&op.fact);
                }
            }
        }
    }
}

/// Journaled forward insert helpers for the live hyper loop (E24 Phase C).
///
/// These mirror [`GroundFactStore::insert_class`] / `insert_role` /
/// `insert_data` / `add_neq` / `ensure_node` exactly and push the matching
/// [`TrailRecord`] **only when the forward call actually changed state**
/// (design §11.2). The record order is the forward order: `RepAppended` (from
/// `ensure_node` growth, which happens before the dedup check) precedes the
/// fact record, so LIFO undo removes the fact first and truncates afterwards.
impl GroundFactStore {
    /// [`Self::ensure_node`], journaling parent-array growth.
    pub(crate) fn ensure_node_trail(&mut self, node: NodeId, trail: &mut Trail) {
        let old_len = self.rep.len();
        self.ensure_node(node);
        if self.rep.len() > old_len {
            trail.push(TrailRecord::RepAppended { old_len });
        }
    }

    /// [`Self::insert_class`], journaling growth and a genuinely-new fact.
    pub(crate) fn insert_class_trail(
        &mut self,
        node: NodeId,
        predicate: impl Into<String>,
        trail: &mut Trail,
    ) -> InsertOutcome {
        self.insert_class_trail_prov(node, predicate, 0, trail)
    }

    /// [`Self::insert_class_with_prov`], journaling growth and a
    /// genuinely-new fact (E25 provenance variant).
    pub(crate) fn insert_class_trail_prov(
        &mut self,
        node: NodeId,
        predicate: impl Into<String>,
        prov: u32,
        trail: &mut Trail,
    ) -> InsertOutcome {
        let predicate = predicate.into();
        let old_len = self.rep.len();
        let first_pred_use = !self.predicates.contains(&predicate);
        let outcome = self.insert_class_with_prov(node, predicate.clone(), prov);
        if self.rep.len() > old_len {
            trail.push(TrailRecord::RepAppended { old_len });
        }
        if outcome == InsertOutcome::Inserted {
            trail.push(TrailRecord::ClassFactAdded {
                node: self.rep(node),
                predicate,
                first_pred_use,
            });
        }
        outcome
    }

    /// [`Self::insert_role`], journaling growth and a genuinely-new fact.
    pub(crate) fn insert_role_trail(
        &mut self,
        from: NodeId,
        to: NodeId,
        predicate: impl Into<String>,
        trail: &mut Trail,
    ) -> InsertOutcome {
        self.insert_role_trail_prov(from, to, predicate, 0, trail)
    }

    /// [`Self::insert_role_with_prov`], journaling growth and a
    /// genuinely-new fact (E25 provenance variant).
    pub(crate) fn insert_role_trail_prov(
        &mut self,
        from: NodeId,
        to: NodeId,
        predicate: impl Into<String>,
        prov: u32,
        trail: &mut Trail,
    ) -> InsertOutcome {
        let predicate = predicate.into();
        let old_len = self.rep.len();
        let first_pred_use = !self.predicates.contains(&predicate);
        let outcome = self.insert_role_with_prov(from, to, predicate.clone(), prov);
        if self.rep.len() > old_len {
            trail.push(TrailRecord::RepAppended { old_len });
        }
        if outcome == InsertOutcome::Inserted {
            trail.push(TrailRecord::RoleFactAdded {
                from: self.rep(from),
                to: self.rep(to),
                predicate,
                first_pred_use,
            });
        }
        outcome
    }

    /// [`Self::insert_data`], journaling growth and a genuinely-new fact.
    pub(crate) fn insert_data_trail(
        &mut self,
        node: NodeId,
        predicate: impl Into<String>,
        value: Literal,
        trail: &mut Trail,
    ) -> InsertOutcome {
        self.insert_data_trail_prov(node, predicate, value, 0, trail)
    }

    /// [`Self::insert_data_with_prov`], journaling growth and a
    /// genuinely-new fact (E25 provenance variant).
    pub(crate) fn insert_data_trail_prov(
        &mut self,
        node: NodeId,
        predicate: impl Into<String>,
        value: Literal,
        prov: u32,
        trail: &mut Trail,
    ) -> InsertOutcome {
        let predicate = predicate.into();
        let old_len = self.rep.len();
        let first_pred_use = !self.predicates.contains(&predicate);
        let outcome = self.insert_data_with_prov(node, predicate.clone(), value.clone(), prov);
        if self.rep.len() > old_len {
            trail.push(TrailRecord::RepAppended { old_len });
        }
        if outcome == InsertOutcome::Inserted {
            trail.push(TrailRecord::DataFactAdded {
                node: self.rep(node),
                predicate,
                value,
                first_pred_use,
            });
        }
        outcome
    }

    /// [`Self::add_neq`], journaling growth and a genuinely-new normalised
    /// pair. `pre_existed` is computed by a pre-query (P1); a duplicate is a
    /// no-op and records nothing.
    pub(crate) fn add_neq_trail(&mut self, a: NodeId, b: NodeId, trail: &mut Trail) {
        let old_len = self.rep.len();
        let pre_existed = self.is_neq(a, b);
        self.add_neq(a, b);
        if self.rep.len() > old_len {
            trail.push(TrailRecord::RepAppended { old_len });
        }
        let (a, b) = (self.rep(a), self.rep(b));
        if a != b && !pre_existed {
            let pair = if a < b { (a, b) } else { (b, a) };
            trail.push(TrailRecord::NeqAdded { pair, pre_existed });
        }
    }

    /// Debug-only compact first-difference report for the E24 dual-run.
    ///
    /// Returns `None` when [`Self::debug_eq`] holds; otherwise names the first
    /// differing field and, where cheap, a differing element. Called only on
    /// mismatch, so the extra scans cost nothing on the happy path.
    #[cfg(debug_assertions)]
    pub(crate) fn debug_first_diff(&self, other: &Self) -> Option<String> {
        if self.facts != other.facts {
            let only_live = self.facts.difference(&other.facts).next();
            let only_snapshot = other.facts.difference(&self.facts).next();
            return Some(format!(
                "facts: live-only {only_live:?}, snapshot-only {only_snapshot:?}"
            ));
        }
        if self.provenance != other.provenance {
            let only_live = self
                .provenance
                .iter()
                .find(|(fact, prov)| other.provenance.get(*fact) != Some(prov));
            return Some(format!("provenance: first diff at {only_live:?}"));
        }
        for (predicate, bucket) in &self.class_by_pred {
            match other.class_by_pred.get(predicate) {
                None => return Some(format!("class_by_pred[{predicate:?}]: missing in snapshot")),
                Some(other_bucket) if bucket != other_bucket => {
                    return Some(format!(
                        "class_by_pred[{predicate:?}]: live {bucket:?} vs snapshot {other_bucket:?}"
                    ));
                }
                Some(_) => {}
            }
        }
        for predicate in other.class_by_pred.keys() {
            if !self.class_by_pred.contains_key(predicate) {
                return Some(format!("class_by_pred[{predicate:?}]: missing in live"));
            }
        }
        if self.class_by_node != other.class_by_node {
            return Some("class_by_node: differs".to_string());
        }
        for (predicate, bucket) in &self.role_by_pred {
            match other.role_by_pred.get(predicate) {
                None => return Some(format!("role_by_pred[{predicate:?}]: missing in snapshot")),
                Some(other_bucket) if bucket != other_bucket => {
                    return Some(format!(
                        "role_by_pred[{predicate:?}]: live {bucket:?} vs snapshot {other_bucket:?}"
                    ));
                }
                Some(_) => {}
            }
        }
        for predicate in other.role_by_pred.keys() {
            if !self.role_by_pred.contains_key(predicate) {
                return Some(format!("role_by_pred[{predicate:?}]: missing in live"));
            }
        }
        for (predicate, bucket) in &self.data_by_pred {
            match other.data_by_pred.get(predicate) {
                None => return Some(format!("data_by_pred[{predicate:?}]: missing in snapshot")),
                Some(other_bucket) if bucket != other_bucket => {
                    return Some(format!(
                        "data_by_pred[{predicate:?}]: live {bucket:?} vs snapshot {other_bucket:?}"
                    ));
                }
                Some(_) => {}
            }
        }
        for predicate in other.data_by_pred.keys() {
            if !self.data_by_pred.contains_key(predicate) {
                return Some(format!("data_by_pred[{predicate:?}]: missing in live"));
            }
        }
        if self.predicates != other.predicates {
            let only_live = self.predicates.difference(&other.predicates).next();
            let only_snapshot = other.predicates.difference(&self.predicates).next();
            return Some(format!(
                "predicates: live-only {only_live:?}, snapshot-only {only_snapshot:?}"
            ));
        }
        if self.rep != other.rep {
            let index = self
                .rep
                .iter()
                .zip(&other.rep)
                .position(|(a, b)| a != b)
                .unwrap_or(self.rep.len().min(other.rep.len()));
            return Some(format!(
                "rep: len {} vs {}, first diff at {index}: {:?} vs {:?}",
                self.rep.len(),
                other.rep.len(),
                self.rep.get(index),
                other.rep.get(index)
            ));
        }
        if self.neq != other.neq {
            let only_live = self.neq.difference(&other.neq).next();
            let only_snapshot = other.neq.difference(&self.neq).next();
            return Some(format!(
                "neq: live-only {only_live:?}, snapshot-only {only_snapshot:?}"
            ));
        }
        if self.individual_nodes != other.individual_nodes {
            let key = self
                .individual_nodes
                .iter()
                .find(|(key, node)| other.individual_nodes.get(*key) != Some(*node))
                .map(|(key, _)| key.clone())
                .or_else(|| {
                    other
                        .individual_nodes
                        .keys()
                        .find(|key| !self.individual_nodes.contains_key(*key))
                        .cloned()
                });
            return Some(format!("individual_nodes: first diff at {key:?}"));
        }
        None
    }
}

/// Raw, index-level undo helpers for the E24 trailing log (design
/// `wiki backend/oxidowl-hypertableau-design` §11 / §10.3, invariants U3/U4).
///
/// **Trail-only.** These methods deliberately bypass representative
/// normalisation and dedup bookkeeping: the caller (a `TrailRecord` undo)
/// guarantees the fact/index entry is present and uses ids from the recorded
/// pre-state. Never call them from forward mutation paths — in particular,
/// undo must **not** re-enter `insert_class`/`insert_role`/`insert_data`,
/// because [`Self::rep`] may still map the restored node onto its merge target
/// (invariant U4).
///
/// Phase A of E24 adds the helpers; the engine is not wired to the trail yet,
/// so the block is `dead_code` until Phase B.
#[allow(dead_code)]
impl GroundFactStore {
    /// Raw insertion of an already-normalised fact: no `rep` resolution and
    /// no `ensure_node`. Dedups exactly like [`Self::insert`] and keeps the
    /// per-functor indexes in sync. Used by merge undo (Phase B) and tests.
    pub(crate) fn insert_raw(&mut self, fact: Fact) -> InsertOutcome {
        if !self.facts.insert(fact.clone()) {
            return InsertOutcome::Duplicate;
        }
        // Provenance is restored separately by the merge undo's `prov_ops`.
        self.provenance.insert(fact.clone(), 0);
        self.predicates.insert(fact.predicate().to_string());
        match fact {
            Fact::Class { node, predicate } => {
                self.class_by_pred
                    .entry(predicate.clone())
                    .or_default()
                    .push(node);
                self.class_by_node
                    .entry(node)
                    .or_default()
                    .insert(predicate);
            }
            Fact::Role {
                from,
                to,
                predicate,
            } => {
                self.role_by_pred
                    .entry(predicate)
                    .or_default()
                    .push((from, to));
            }
            Fact::Data {
                node,
                predicate,
                value,
            } => {
                self.data_by_pred
                    .entry(predicate)
                    .or_default()
                    .push((node, value));
            }
        }
        InsertOutcome::Inserted
    }

    /// Remove a class fact and its index entries exactly as
    /// `insert_class`/`insert` added them. The caller guarantees `node` is the
    /// rep-normalised node and `(node, predicate)` is present.
    ///
    /// Empty index buckets are removed so a re-run from the checkpoint sees
    /// the same keys (`entry().or_default()` would have created them only on
    /// the first insert).
    pub(crate) fn remove_class_raw(&mut self, node: NodeId, predicate: &str) {
        let fact = Fact::Class {
            node,
            predicate: predicate.to_string(),
        };
        // Bind the mutation before asserting: `debug_assert!` is compiled out in
        // release, and a mutation inside it would half-apply the undo.
        let removed = self.facts.remove(&fact);
        debug_assert!(removed, "trail: missing class fact {fact:?}");
        self.provenance.remove(&fact);

        match self.class_by_pred.get_mut(predicate) {
            Some(bucket) => {
                debug_assert_eq!(
                    bucket.last().copied(),
                    Some(node),
                    "trail: class_by_pred[{predicate:?}] is not LIFO for node {node}"
                );
                bucket.pop();
                if bucket.is_empty() {
                    self.class_by_pred.remove(predicate);
                }
            }
            None => debug_assert!(false, "trail: missing class_by_pred bucket {predicate:?}"),
        }

        match self.class_by_node.get_mut(&node) {
            Some(set) => {
                let removed = set.remove(predicate);
                debug_assert!(
                    removed,
                    "trail: missing class_by_node[{node}] entry {predicate:?}"
                );
                if set.is_empty() {
                    self.class_by_node.remove(&node);
                }
            }
            None => debug_assert!(false, "trail: missing class_by_node entry for node {node}"),
        }
    }

    /// Remove a role fact and its index entry. The caller guarantees the fact
    /// is present and `from`/`to` are rep-normalised.
    pub(crate) fn remove_role_raw(&mut self, from: NodeId, to: NodeId, predicate: &str) {
        let fact = Fact::Role {
            from,
            to,
            predicate: predicate.to_string(),
        };
        let removed = self.facts.remove(&fact);
        debug_assert!(removed, "trail: missing role fact {fact:?}");
        self.provenance.remove(&fact);

        match self.role_by_pred.get_mut(predicate) {
            Some(bucket) => {
                debug_assert_eq!(
                    bucket.last().copied(),
                    Some((from, to)),
                    "trail: role_by_pred[{predicate:?}] is not LIFO for ({from}, {to})"
                );
                bucket.pop();
                if bucket.is_empty() {
                    self.role_by_pred.remove(predicate);
                }
            }
            None => debug_assert!(false, "trail: missing role_by_pred bucket {predicate:?}"),
        }
    }

    /// Remove a data fact and its index entry. The caller guarantees the fact
    /// is present and `node` is rep-normalised.
    pub(crate) fn remove_data_raw(&mut self, node: NodeId, predicate: &str, value: &Literal) {
        let fact = Fact::Data {
            node,
            predicate: predicate.to_string(),
            value: value.clone(),
        };
        let removed = self.facts.remove(&fact);
        debug_assert!(removed, "trail: missing data fact {fact:?}");
        self.provenance.remove(&fact);

        match self.data_by_pred.get_mut(predicate) {
            Some(bucket) => {
                debug_assert_eq!(
                    bucket.last().map(|(n, v)| (*n, v.clone())),
                    Some((node, value.clone())),
                    "trail: data_by_pred[{predicate:?}] is not LIFO for ({node}, {value:?})"
                );
                bucket.pop();
                if bucket.is_empty() {
                    self.data_by_pred.remove(predicate);
                }
            }
            None => debug_assert!(false, "trail: missing data_by_pred bucket {predicate:?}"),
        }
    }

    /// Remove a functor from `predicates` (the `first_pred_use` undo step).
    pub(crate) fn remove_predicate_raw(&mut self, predicate: &str) {
        let removed = self.predicates.remove(predicate);
        debug_assert!(removed, "trail: missing predicate {predicate:?}");
    }

    /// Truncate the union-find parent array back to `old_len` (`RepAppended`
    /// undo). `ensure_node` only ever appends identity cells.
    pub(crate) fn truncate_rep_raw(&mut self, old_len: usize) {
        debug_assert!(
            old_len <= self.rep.len(),
            "trail: rep truncate target {old_len} exceeds len {}",
            self.rep.len()
        );
        self.rep.truncate(old_len);
    }

    /// Restore one parent cell (`ParentCell` undo, Phase B) without any path
    /// write-back (invariant U1).
    pub(crate) fn set_rep_raw(&mut self, index: NodeId, old: NodeId) {
        debug_assert!(
            index < self.rep.len(),
            "trail: parent cell {index} out of range"
        );
        self.rep[index] = old;
    }

    /// Remove a normalised inequality pair (`NeqAdded` undo).
    pub(crate) fn remove_neq_raw(&mut self, pair: (NodeId, NodeId)) {
        let removed = self.neq.remove(&pair);
        debug_assert!(removed, "trail: missing neq pair {pair:?}");
    }

    /// Whether the literal normalised pair is present, without `rep` resolution.
    pub(crate) fn contains_neq_raw(&self, pair: (NodeId, NodeId)) -> bool {
        self.neq.contains(&pair)
    }

    /// Re-insert a normalised inequality pair exactly as recorded (merge undo,
    /// Phase B / U4): no `rep` normalisation, so a literal pair `(0, 1)` is
    /// restored even when `rep(1) == 0` today.
    pub(crate) fn insert_neq_raw(&mut self, pair: (NodeId, NodeId)) {
        debug_assert!(pair.0 < pair.1, "trail: neq pair must be normalised");
        let inserted = self.neq.insert(pair);
        debug_assert!(inserted, "trail: neq pair {pair:?} already present");
    }

    /// Restore an `individual_nodes` entry to its recorded old value
    /// (`IndividualBound` undo): `Some(old)` re-inserts, `None` removes the
    /// key that the forward bind created.
    pub(crate) fn set_individual_raw(&mut self, name: &str, old: Option<NodeId>) {
        if let Some(node) = old {
            self.individual_nodes.insert(name.to_string(), node);
        } else {
            let removed = self.individual_nodes.remove(name);
            debug_assert!(
                removed.is_some(),
                "trail: missing individual binding {name:?}"
            );
        }
    }

    /// Field-by-field, order-sensitive equality for trail tests and the M2b
    /// dual-run (`debug_state_eq`). Sets/maps are compared content-wise;
    /// every order-carrying vec is compared order-sensitively.
    ///
    /// The destructure is deliberately exhaustive (no `..`): adding a store
    /// field must fail compilation here rather than silently escape the
    /// comparison.
    pub(crate) fn debug_eq(&self, other: &Self) -> bool {
        let Self {
            facts,
            class_by_pred,
            class_by_node,
            role_by_pred,
            data_by_pred,
            predicates,
            rep,
            neq,
            individual_nodes,
            provenance,
        } = self;
        let Self {
            facts: other_facts,
            class_by_pred: other_class_by_pred,
            class_by_node: other_class_by_node,
            role_by_pred: other_role_by_pred,
            data_by_pred: other_data_by_pred,
            predicates: other_predicates,
            rep: other_rep,
            neq: other_neq,
            individual_nodes: other_individual_nodes,
            provenance: other_provenance,
        } = other;
        facts == other_facts
            && class_by_pred == other_class_by_pred
            && class_by_node == other_class_by_node
            && role_by_pred == other_role_by_pred
            && data_by_pred == other_data_by_pred
            && predicates == other_predicates
            && rep == other_rep
            && neq == other_neq
            && individual_nodes == other_individual_nodes
            && provenance == other_provenance
    }

    /// Content-wise (order-insensitive) equality for the `merge` ≡
    /// `merge_trail` equivalence test.
    ///
    /// `facts`, `class_by_node`, `predicates`, `rep`, `neq` and
    /// `individual_nodes` are compared exactly; the three order-carrying index
    /// vecs are compared as **sets per bucket**. Their order may legitimately
    /// differ: [`Self::merge`] rebuilds every bucket by iterating the fact
    /// `HashSet`, while [`Self::merge_trail`] edits source-mentioning entries
    /// in place and preserves the order of everything else. The two paths must
    /// agree on *which* entries exist, not on their order.
    pub(crate) fn debug_set_eq(&self, other: &Self) -> bool {
        let class_buckets_equal = self.class_by_pred.len() == other.class_by_pred.len()
            && self.class_by_pred.iter().all(|(predicate, bucket)| {
                other.class_by_pred.get(predicate).is_some_and(|other| {
                    bucket.len() == other.len()
                        && bucket.iter().copied().collect::<HashSet<_>>()
                            == other.iter().copied().collect::<HashSet<_>>()
                })
            });
        let role_buckets_equal = self.role_by_pred.len() == other.role_by_pred.len()
            && self.role_by_pred.iter().all(|(predicate, bucket)| {
                other.role_by_pred.get(predicate).is_some_and(|other| {
                    bucket.len() == other.len()
                        && bucket.iter().copied().collect::<HashSet<_>>()
                            == other.iter().copied().collect::<HashSet<_>>()
                })
            });
        let data_buckets_equal = self.data_by_pred.len() == other.data_by_pred.len()
            && self.data_by_pred.iter().all(|(predicate, bucket)| {
                other.data_by_pred.get(predicate).is_some_and(|other| {
                    bucket.len() == other.len()
                        && bucket.iter().cloned().collect::<HashSet<_>>()
                            == other.iter().cloned().collect::<HashSet<_>>()
                })
            });

        self.facts == other.facts
            && class_buckets_equal
            && self.class_by_node == other.class_by_node
            && role_buckets_equal
            && data_buckets_equal
            && self.predicates == other.predicates
            && self.rep == other.rep
            && self.neq == other.neq
            && self.individual_nodes == other.individual_nodes
            && self.provenance == other.provenance
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lit(v: &str) -> Literal {
        Literal::new(v.to_string())
    }

    #[test]
    fn insert_dedups_and_indexes() {
        let mut store = GroundFactStore::new();
        assert_eq!(
            store.insert_class(0, "A"),
            InsertOutcome::Inserted,
            "first insert is new"
        );
        assert_eq!(
            store.insert_class(0, "A"),
            InsertOutcome::Duplicate,
            "duplicate class fact is deduped"
        );
        store.insert_class(1, "A");
        store.insert_role(0, 1, "R");
        store.insert_data(0, "p", lit("1"));
        assert_eq!(store.class_nodes("A"), &[0, 1]);
        assert_eq!(store.role_tuples("R"), &[(0, 1)]);
        assert_eq!(store.data_tuples("p").len(), 1);
        assert!(store.has_predicate("A"));
        assert!(!store.has_predicate("B"));
    }

    #[test]
    fn merge_rewrites_facts_and_representatives() {
        let mut store = GroundFactStore::new();
        store.insert_class(0, "A");
        store.insert_class(1, "B");
        store.insert_role(0, 1, "R");
        store.merge(1, 0);
        assert_eq!(store.rep(1), 0, "representative updated");
        assert!(store.node_has_class(1, "B"), "fact rewritten to target");
        assert!(!store.class_nodes("B").contains(&1));
        assert_eq!(
            store.role_tuples("R"),
            &[(0, 0)],
            "edge endpoints rewritten"
        );
    }

    #[test]
    fn neq_is_normalised_and_survives_merge() {
        let mut store = GroundFactStore::new();
        store.add_neq(2, 1);
        assert!(store.is_neq(1, 2));
        assert!(store.is_neq(2, 1));
        store.merge(2, 3);
        assert!(store.is_neq(3, 1), "inequality follows the representative");
    }
}
