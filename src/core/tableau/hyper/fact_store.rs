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

/// Insertion outcome of [`GroundFactStore::insert`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsertOutcome {
    /// The fact was new.
    Inserted,
    /// The fact was already present (dedup).
    Duplicate,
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
        self.ensure_node(node);
        let node = self.rep(node);
        let predicate = predicate.into();
        self.insert(Fact::Class { node, predicate })
    }

    /// Insert a role fact (endpoints resolved through the union-find first).
    pub fn insert_role(
        &mut self,
        from: NodeId,
        to: NodeId,
        predicate: impl Into<String>,
    ) -> InsertOutcome {
        self.ensure_node(from);
        self.ensure_node(to);
        let (from, to) = (self.rep(from), self.rep(to));
        let predicate = predicate.into();
        self.insert(Fact::Role {
            from,
            to,
            predicate,
        })
    }

    /// Insert a data fact (node resolved through the union-find first).
    pub fn insert_data(
        &mut self,
        node: NodeId,
        predicate: impl Into<String>,
        value: Literal,
    ) -> InsertOutcome {
        self.ensure_node(node);
        let node = self.rep(node);
        let predicate = predicate.into();
        self.insert(Fact::Data {
            node,
            predicate,
            value,
        })
    }

    /// Insert any fact with dedup; returns whether it was new.
    pub fn insert(&mut self, fact: Fact) -> InsertOutcome {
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

    /// Whether the store holds no facts.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.facts.is_empty()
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
