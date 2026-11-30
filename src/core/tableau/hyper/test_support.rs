//! Test-only bridge exposing the E24 trail to integration tests.
//!
//! The trail, its record enum and the journaled mutators are `pub(crate)`
//! (they are engine internals). `tests/hypertableau_trail_property_tests.rs`
//! needs to drive them from a separate crate, so this module provides a
//! minimal, **hidden** public harness. It is not gated on `cfg(test)` because
//! integration tests build the library *without* `cfg(test)`, and the release
//! gate (`cargo test --release --test hypertableau_trail_property_tests`)
//! needs it to exist as well.
//!
//! This module changes no engine behaviour: every method below is a thin
//! wrapper over an existing trail-aware forward site or an existing journal
//! record constructor, mirroring the live call sites in `heads.rs`,
//! `engine.rs` and `branching.rs`. `StateSnapshot` is the §11.8.1 byte-identity
//! inventory (store through `debug_eq`; tableau through a `view()`-style
//! comparison including `role_successors` bucket *presence*; the ordered
//! `pending_unions` vec; and the fingerprint sets).

use super::fact_store::GroundFactStore;
use super::trail::{Trail, TrailRecord, UndoContext};
#[cfg(debug_assertions)]
use super::{HyperConfig, HyperResult, HyperTableauEngine};
use crate::config::ReasoningConfig;
use crate::core::tableau::Tableau;
use crate::core::tableau::node::{NodeId, NodeType, RoleLabel, TableauNode};
use crate::ontology::{Literal, Ontology};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Run a real disjunctive ontology through the live engine and return the
/// number of debug dual-run comparisons it performed.
///
/// Debug-only: release builds compile the oracle (and therefore the counter's
/// increment) out, so there is nothing meaningful to observe there. The
/// integration test asserts this is `> 0` on a fixture that must backtrack;
/// deleting or `cfg`-ing out the compare block turns that test red.
#[cfg(debug_assertions)]
pub fn dual_run_checks_for_consistency(ontology: &Ontology) -> crate::Result<(HyperResult, u64)> {
    let mut engine = HyperTableauEngine::new(ontology, HyperConfig::default())?;
    let result = engine.run_in_place()?;
    Ok((result, engine.debug_dual_run_checks))
}

/// E25 layer-2 instrumentation: run `ontology` and return the number of
/// **choice points created** (initial pushes, not backtrack re-pushes).
///
/// Debug-only for the same reason as [`dual_run_checks_for_consistency`]: the
/// counter is compiled out of release builds. Used by the integration test
/// pinning "one decision per n-ary union" after the duplicate encoding was
/// removed.
#[cfg(debug_assertions)]
pub fn choice_points_for_consistency(ontology: &Ontology) -> crate::Result<(HyperResult, u64)> {
    let mut engine = HyperTableauEngine::new(ontology, HyperConfig::default())?;
    let result = engine.run_in_place()?;
    Ok((result, engine.debug_choice_points))
}

/// E25 Phase-2 provenance probe (debug only).
#[cfg(debug_assertions)]
#[derive(Debug)]
pub struct ProvenanceProbe {
    pub result: HyperResult,
    pub dual_run_checks: u64,
    pub conflicts_collected: u64,
    pub backjumps: u64,
    /// Live facts whose provenance names a decision that is no longer open
    /// (I-BJ3 violation). The engine also asserts this after every backtrack;
    /// this count lets a fixture pin it on the final state.
    pub stale_provenance: usize,
}

/// Run `ontology` and report the E25 provenance instrumentation.
#[cfg(debug_assertions)]
pub fn provenance_probe(ontology: &Ontology) -> crate::Result<ProvenanceProbe> {
    let mut engine = HyperTableauEngine::new(ontology, HyperConfig::default())?;
    let result = engine.run_in_place()?;
    let open: HashSet<u32> = engine.branch_stack.iter().map(|point| point.id).collect();
    let stale_provenance = engine
        .store
        .provenance_entries()
        .filter(|(_, prov)| {
            *prov != 0
                && *prov != super::fact_store::PROVENANCE_TOP
                && !open.contains(prov)
                && !engine.committed_decisions.contains(prov)
        })
        .count();
    Ok(ProvenanceProbe {
        result,
        dual_run_checks: engine.debug_dual_run_checks,
        conflicts_collected: engine.debug_conflicts_collected,
        backjumps: engine.debug_backjumps,
        stale_provenance,
    })
}

/// A standalone E24 engine state: the same fields `UndoContext` mutates.
///
/// Node ids are shared between the store and the tableau, exactly as in the
/// live engine: [`Self::add_node`] appends a tableau node *and* grows the
/// store's parent array (journaling both).
pub struct Harness {
    store: GroundFactStore,
    tableau: Tableau,
    trail: Trail,
    fired: HashSet<String>,
    expanded: HashSet<(NodeId, String)>,
    pending_unions: Vec<(NodeId, String)>,
    pending_union_set: HashSet<(NodeId, String)>,
    bucket_cursor: usize,
}

impl Default for Harness {
    fn default() -> Self {
        Self::new()
    }
}

impl Harness {
    /// An empty state with an active trail (`Trail::new()`), matching the
    /// standalone trail unit tests.
    #[must_use]
    pub fn new() -> Self {
        let mut tableau = Tableau::new(ReasoningConfig::default(), Arc::new(Ontology::new()));
        // E26 §12.3.4: harness mirrors the hyper engine (flag off).
        tableau.expression_forward_chaining = false;
        Self {
            store: GroundFactStore::new(),
            tableau,
            trail: Trail::new(),
            fired: HashSet::new(),
            expanded: HashSet::new(),
            pending_unions: Vec::new(),
            pending_union_set: HashSet::new(),
            bucket_cursor: 0,
        }
    }

    /// Current checkpoint (`Trail::mark`).
    #[must_use]
    pub fn mark(&self) -> usize {
        self.trail.mark()
    }

    /// Number of journaled records.
    #[must_use]
    pub fn trail_len(&self) -> usize {
        self.trail.len()
    }

    /// Journal record variant names in forward order.
    #[must_use]
    pub fn trail_kinds(&self) -> Vec<&'static str> {
        self.trail.record_kinds()
    }

    /// Undo every record above `mark` (LIFO, exact inverse).
    pub fn undo_to(&mut self, mark: usize) {
        let mut ctx = UndoContext {
            store: &mut self.store,
            tableau: &mut self.tableau,
            fired: &mut self.fired,
            expanded: &mut self.expanded,
            pending_unions: &mut self.pending_unions,
            pending_union_set: &mut self.pending_union_set,
            bucket_cursor: &mut self.bucket_cursor,
        };
        self.trail.undo_to(&mut ctx, mark);
    }

    /// Number of tableau nodes.
    #[must_use]
    pub fn node_count(&self) -> usize {
        self.tableau.nodes.len()
    }

    /// Nodes that are still merge candidates: union-find roots that have not
    /// already been merged away on the tableau side.
    #[must_use]
    pub fn alive_nodes(&self) -> Vec<NodeId> {
        (0..self.tableau.nodes.len())
            .filter(|&id| self.store.rep(id) == id && !self.tableau.nodes[id].status.clashed)
            .collect()
    }

    // ── forward operations (mirrors of the live call sites) ─────────────

    /// `Tableau::add_node_trail` + `GroundFactStore::ensure_node_trail`.
    pub fn add_node(&mut self) -> NodeId {
        let id = self
            .tableau
            .add_node_trail(NodeType::Individual, &mut self.trail)
            .expect("add_node cannot fail");
        self.store.ensure_node_trail(id, &mut self.trail);
        id
    }

    /// `GroundFactStore::ensure_node_trail` on an existing id (no record when
    /// the parent array already covers it).
    pub fn ensure_store_node(&mut self, node: NodeId) {
        self.store.ensure_node_trail(node, &mut self.trail);
    }

    /// `GroundFactStore::insert_class_trail`.
    pub fn add_class_fact(&mut self, node: NodeId, predicate: &str) {
        self.store
            .insert_class_trail(node, predicate, &mut self.trail);
    }

    /// `GroundFactStore::insert_data_trail`.
    pub fn add_data_fact(&mut self, node: NodeId, predicate: &str, value: &str) {
        self.store.insert_data_trail(
            node,
            predicate,
            Literal::new(value.to_string()),
            &mut self.trail,
        );
    }

    /// `GroundFactStore::insert_role_trail`.
    pub fn add_role_fact(&mut self, from: NodeId, to: NodeId, predicate: &str) {
        self.store
            .insert_role_trail(from, to, predicate, &mut self.trail);
    }

    /// `Tableau::add_concept_to_node_no_queue_trail` with an atomic label.
    pub fn add_label(&mut self, node: NodeId, predicate: &str) {
        self.tableau
            .add_concept_to_node_no_queue_trail(
                node,
                crate::core::tableau::ConceptLabel::Atomic(predicate.to_string()),
                &mut self.trail,
            )
            .expect("harness node exists");
    }

    /// `Tableau::add_edge_trail`.
    pub fn add_edge(&mut self, from: NodeId, to: NodeId, role: &str) {
        self.tableau
            .add_edge_trail(
                from,
                to,
                RoleLabel::Atomic(role.to_string()),
                &mut self.trail,
            )
            .expect("harness nodes exist");
    }

    /// `GroundFactStore::register_individual` with the `heads`/`record_*`
    /// journaling (growth `RepAppended` then `IndividualBound`).
    pub fn bind_individual(&mut self, name: &str, node: NodeId) {
        let old_len = self.store.node_count();
        let old = self.store.individual(name);
        self.store.register_individual(name, node);
        if self.store.node_count() > old_len {
            self.trail.push(TrailRecord::RepAppended { old_len });
        }
        self.trail.push(TrailRecord::IndividualBound {
            name: name.to_string(),
            old,
        });
    }

    /// `GroundFactStore::add_neq_trail`.
    pub fn add_neq(&mut self, a: NodeId, b: NodeId) {
        self.store.add_neq_trail(a, b, &mut self.trail);
    }

    /// `Tableau::add_inequality` with the canonical-pair emission contract
    /// (push only when the pair was absent and the call actually inserted it).
    pub fn add_tableau_inequality(&mut self, a: NodeId, b: NodeId) {
        if a == b {
            return;
        }
        let pair = if a < b { (a, b) } else { (b, a) };
        let pre_existed = self.tableau.inequalities.contains(&pair);
        self.tableau.add_inequality(a, b);
        if !pre_existed && self.tableau.inequalities.contains(&pair) {
            self.trail.push(TrailRecord::InequalityAdded {
                a: pair.0,
                b: pair.1,
                pre_existed: false,
            });
        }
    }

    /// Store half of a merge (`GroundFactStore::merge_trail`).
    pub fn merge_store(&mut self, source: NodeId, target: NodeId) {
        self.store.merge_trail(source, target, &mut self.trail);
    }

    /// Tableau half of a merge (`Tableau::merge_nodes_trail`).
    pub fn merge_tableau(&mut self, target: NodeId, source: NodeId) {
        self.tableau
            .merge_nodes_trail(target, source, &mut self.trail)
            .expect("harness merge");
    }

    /// Full merge in the live engine's order (`heads::merge_nodes`): tableau
    /// first (which also clears `pending_queue`), then the store.
    pub fn merge_both(&mut self, target: NodeId, source: NodeId) {
        self.merge_tableau(target, source);
        self.merge_store(source, target);
    }

    /// `queue_union_split`: dedup through the set, then push the vec + record.
    pub fn queue_union(&mut self, node: NodeId, predicate: &str) {
        let key = (self.store.rep(node), predicate.to_string());
        if self.pending_union_set.insert(key.clone()) {
            self.pending_unions.push(key.clone());
            self.trail.push(TrailRecord::PendingUnionQueued { key });
        }
    }

    /// `process_pending_unions`' pop: remove from the set, record the pop.
    pub fn pop_union(&mut self) -> Option<(NodeId, String)> {
        let key = self.pending_unions.pop()?;
        self.pending_union_set.remove(&key);
        self.trail
            .push(TrailRecord::PendingUnionPopped { key: key.clone() });
        Some(key)
    }

    /// `fired.insert` with a record only on a genuinely-new fingerprint.
    pub fn insert_fired(&mut self, fingerprint: &str) -> bool {
        if self.fired.insert(fingerprint.to_string()) {
            self.trail.push(TrailRecord::FiredInserted {
                fingerprint: fingerprint.to_string(),
            });
            true
        } else {
            false
        }
    }

    /// `expanded.insert` with a record only on a genuinely-new key.
    pub fn insert_expanded(&mut self, node: NodeId, key: &str) -> bool {
        if self.expanded.insert((node, key.to_string())) {
            self.trail.push(TrailRecord::ExpandedInserted {
                node,
                key: key.to_string(),
            });
            true
        } else {
            false
        }
    }

    /// Move the round-robin cursor, journaling the old value.
    pub fn move_bucket_cursor(&mut self, value: usize) {
        let old = self.bucket_cursor;
        self.bucket_cursor = value;
        self.trail.push(TrailRecord::BucketCursorMoved { old });
    }

    /// Corrupt the store **without journaling** (anti-vacuity oracle test).
    pub fn corrupt_store_class(&mut self, node: NodeId, predicate: &str) {
        self.store.insert_class(node, predicate);
    }

    /// Corrupt the cursor **without journaling** (anti-vacuity oracle test).
    pub fn corrupt_bucket_cursor(&mut self, value: usize) {
        self.bucket_cursor = value;
    }

    // ── snapshot / comparison (§11.8.1 byte-identity inventory) ─────────

    /// Capture the compared state. Excludes exactly the §11.5 monotone /
    /// derived fields (`total_activations`-style counters, revisions,
    /// caches, `statistics`, `multi_successor_roles`, `blocking_info`).
    #[must_use]
    pub fn snapshot(&self) -> StateSnapshot {
        StateSnapshot {
            store: self.store.clone(),
            nodes: self.tableau.nodes.iter().map(node_snapshot).collect(),
            edges: self
                .tableau
                .edges
                .iter()
                .map(|edge| (edge.from, edge.to, edge.role.clone()))
                .collect(),
            inequalities: self.tableau.inequalities.clone(),
            merge_log_len: self.tableau.merge_log.len(),
            dirty_nodes: self.tableau.dirty_nodes.clone(),
            individual_map: self.tableau.individual_map.clone(),
            clash_detector: format!("{:?}", self.tableau.clash_detector),
            fired: self.fired.clone(),
            expanded: self.expanded.clone(),
            pending_unions: self.pending_unions.clone(),
            pending_union_set: self.pending_union_set.clone(),
            bucket_cursor: self.bucket_cursor,
        }
    }

    /// `None` when the live state equals `expected`; otherwise a compact
    /// first-difference report (used on property-test failure).
    #[must_use]
    pub fn diff(&self, expected: &StateSnapshot) -> Option<String> {
        let live = self.snapshot();
        live.first_diff(expected)
    }

    /// Whether the live state equals `expected` under [`Self::diff`].
    #[must_use]
    pub fn matches(&self, expected: &StateSnapshot) -> bool {
        self.diff(expected).is_none()
    }
}

#[derive(Debug, Clone, PartialEq)]
struct NodeSnapshot {
    id: NodeId,
    node_type: NodeType,
    concepts: HashSet<crate::core::tableau::ConceptLabel>,
    /// Includes **bucket presence**: an emptied-but-present role bucket differs
    /// from an absent key.
    role_successors: HashMap<Arc<str>, HashSet<NodeId>>,
    label_version: u64,
    status: (bool, bool, bool),
}

fn node_snapshot(node: &TableauNode) -> NodeSnapshot {
    NodeSnapshot {
        id: node.id,
        node_type: node.node_type,
        concepts: node.concepts.clone(),
        role_successors: node.role_successors.clone(),
        label_version: node.label_version,
        status: (
            node.status.fully_expanded,
            node.status.clashed,
            node.status.processing,
        ),
    }
}

/// Compared state of one [`Harness`] (§11.8.1 inventory).
#[derive(Debug, Clone)]
pub struct StateSnapshot {
    store: GroundFactStore,
    nodes: Vec<NodeSnapshot>,
    edges: Vec<(NodeId, NodeId, RoleLabel)>,
    inequalities: HashSet<(NodeId, NodeId)>,
    merge_log_len: usize,
    dirty_nodes: Vec<NodeId>,
    individual_map: HashMap<String, NodeId>,
    clash_detector: String,
    fired: HashSet<String>,
    expanded: HashSet<(NodeId, String)>,
    pending_unions: Vec<(NodeId, String)>,
    pending_union_set: HashSet<(NodeId, String)>,
    bucket_cursor: usize,
}

impl StateSnapshot {
    fn first_diff(&self, other: &Self) -> Option<String> {
        if !self.store.debug_eq(&other.store) {
            #[cfg(debug_assertions)]
            if let Some(detail) = self.store.debug_first_diff(&other.store) {
                return Some(format!("store.{detail}"));
            }
            return Some("store: debug_eq failed".to_string());
        }
        if self.nodes.len() != other.nodes.len() {
            return Some(format!(
                "nodes.len: live {} vs expected {}",
                self.nodes.len(),
                other.nodes.len()
            ));
        }
        for (index, (live, expected)) in self.nodes.iter().zip(&other.nodes).enumerate() {
            if live.id != expected.id {
                return Some(format!(
                    "nodes[{index}].id: live {} vs expected {}",
                    live.id, expected.id
                ));
            }
            if live.node_type != expected.node_type {
                return Some(format!(
                    "nodes[{index}].node_type: live {:?} vs expected {:?}",
                    live.node_type, expected.node_type
                ));
            }
            if live.concepts != expected.concepts {
                return Some(format!(
                    "nodes[{index}].concepts: live {:?} vs expected {:?}",
                    live.concepts, expected.concepts
                ));
            }
            if live.role_successors != expected.role_successors {
                return Some(format!(
                    "nodes[{index}].role_successors: live {:?} vs expected {:?}",
                    live.role_successors, expected.role_successors
                ));
            }
            if live.label_version != expected.label_version {
                return Some(format!(
                    "nodes[{index}].label_version: live {} vs expected {}",
                    live.label_version, expected.label_version
                ));
            }
            if live.status != expected.status {
                return Some(format!(
                    "nodes[{index}].status: live {:?} vs expected {:?}",
                    live.status, expected.status
                ));
            }
        }
        if self.edges != other.edges {
            return Some(format!(
                "edges: live {:?} vs expected {:?}",
                self.edges, other.edges
            ));
        }
        if self.inequalities != other.inequalities {
            return Some(format!(
                "inequalities: live {:?} vs expected {:?}",
                self.inequalities, other.inequalities
            ));
        }
        if self.merge_log_len != other.merge_log_len {
            return Some(format!(
                "merge_log.len: live {} vs expected {}",
                self.merge_log_len, other.merge_log_len
            ));
        }
        if self.dirty_nodes != other.dirty_nodes {
            return Some(format!(
                "dirty_nodes: live {:?} vs expected {:?}",
                self.dirty_nodes, other.dirty_nodes
            ));
        }
        if self.individual_map != other.individual_map {
            return Some(format!(
                "individual_map: live {:?} vs expected {:?}",
                self.individual_map, other.individual_map
            ));
        }
        if self.clash_detector != other.clash_detector {
            return Some(format!(
                "clash_detector: live {} vs expected {}",
                self.clash_detector, other.clash_detector
            ));
        }
        if self.fired != other.fired {
            return Some(format!(
                "fired: live {:?} vs expected {:?}",
                self.fired, other.fired
            ));
        }
        if self.expanded != other.expanded {
            return Some(format!(
                "expanded: live {:?} vs expected {:?}",
                self.expanded, other.expanded
            ));
        }
        if self.pending_unions != other.pending_unions {
            return Some(format!(
                "pending_unions: live {:?} vs expected {:?}",
                self.pending_unions, other.pending_unions
            ));
        }
        if self.pending_union_set != other.pending_union_set {
            return Some(format!(
                "pending_union_set: live {:?} vs expected {:?}",
                self.pending_union_set, other.pending_union_set
            ));
        }
        if self.bucket_cursor != other.bucket_cursor {
            return Some(format!(
                "bucket_cursor: live {} vs expected {}",
                self.bucket_cursor, other.bucket_cursor
            ));
        }
        None
    }
}
