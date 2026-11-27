//! Branch snapshots / choice points for disjunctive DL clauses (M2a).

use super::engine::HeadOutcome;
use super::engine::HyperTableauEngine;
use super::fact_store::GroundFactStore;
use super::heads;
use super::matcher::Binding;
use crate::Result;
use crate::core::blocking::BlockingStrategy;
use crate::core::tableau::node::NodeId;
use crate::core::tableau::state::ClashDetector;
use crate::core::tableau::{MergeRecord, TableauEdge, TableauNode};
use crate::dl_clauses::{DLAtom, DLClause};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug)]
pub(crate) struct BranchSnapshot {
    nodes: Vec<TableauNode>,
    edges: Vec<TableauEdge>,
    individual_map: HashMap<String, NodeId>,
    inequalities: HashSet<(NodeId, NodeId)>,
    merge_log: Vec<MergeRecord>,
    dirty_nodes: Vec<NodeId>,
    negative_object_assertions: Vec<(String, String, String)>,
    clash_detector: ClashDetector,
    store: GroundFactStore,
    fired: HashSet<String>,
    expanded: HashSet<(NodeId, String)>,
    pending_unions: Vec<(NodeId, String)>,
    pending_union_set: HashSet<(NodeId, String)>,
    pending_clash: Option<String>,
    bucket_cursor: usize,
    clash: Option<String>,
}

impl BranchSnapshot {
    pub(crate) fn capture(engine: &HyperTableauEngine) -> Self {
        let t = &engine.tableau;
        Self {
            nodes: t.nodes.clone(),
            edges: t.edges.clone(),
            individual_map: t.individual_map.clone(),
            inequalities: t.inequalities.clone(),
            merge_log: t.merge_log.clone(),
            dirty_nodes: t.dirty_nodes.clone(),
            negative_object_assertions: t.negative_object_assertions.clone(),
            clash_detector: t.clash_detector.clone(),
            store: engine.store.clone(),
            fired: engine.fired.clone(),
            expanded: engine.expanded.clone(),
            pending_unions: engine.pending_unions.clone(),
            pending_union_set: engine.pending_union_set.clone(),
            pending_clash: engine.pending_clash.clone(),
            bucket_cursor: engine.bucket_cursor,
            clash: engine.clash.clone(),
        }
    }

    pub(crate) fn restore(self, engine: &mut HyperTableauEngine) -> Result<()> {
        let t = &mut engine.tableau;
        t.nodes = self.nodes;
        t.edges = self.edges;
        t.individual_map = self.individual_map;
        t.inequalities = self.inequalities;
        t.merge_log = self.merge_log;
        t.dirty_nodes = self.dirty_nodes;
        t.negative_object_assertions = self.negative_object_assertions;
        t.clash_detector = self.clash_detector;
        engine.store = self.store;
        engine.fired = self.fired;
        engine.expanded = self.expanded;
        engine.pending_unions = self.pending_unions;
        engine.pending_union_set = self.pending_union_set;
        engine.pending_clash = self.pending_clash;
        engine.bucket_cursor = self.bucket_cursor;
        engine.clash = self.clash;
        engine.blocking = BlockingStrategy::create_checker(engine.tableau.blocking_strategy)?;
        Ok(())
    }
}

pub(crate) struct BranchPoint {
    pub(crate) clause: DLClause,
    pub(crate) binding: Binding,
    pub(crate) alternatives: Vec<Vec<DLAtom>>,
    pub(crate) fingerprint: String,
    pub(crate) snapshot: BranchSnapshot,
}

pub(crate) fn push_branch(
    engine: &mut HyperTableauEngine,
    clause: DLClause,
    binding: Binding,
    fingerprint: String,
    mut alternatives: Vec<Vec<DLAtom>>,
) -> Result<Option<Vec<DLAtom>>> {
    if alternatives.is_empty() {
        return Ok(None);
    }
    // §11.4: every choice point must be created from a checkpointable state.
    // Debug-only and side-effect free (the snapshot path itself captures these
    // fields; the trail path asserts them empty).
    engine.debug_assert_checkpoint_invariants();
    let snapshot = BranchSnapshot::capture(engine);
    let first = alternatives.remove(0);
    if !alternatives.is_empty() {
        engine.branch_stack.push(BranchPoint {
            clause,
            binding,
            alternatives,
            fingerprint,
            snapshot,
        });
    }
    Ok(Some(first))
}

/// Restore the most recent choice point and apply its next alternative.
pub(crate) fn backtrack(engine: &mut HyperTableauEngine) -> Result<bool> {
    let Some(mut point) = engine.branch_stack.pop() else {
        return Ok(false);
    };
    let snapshot = point.snapshot.clone();
    point.snapshot.restore(engine)?;
    if point.alternatives.is_empty() {
        return Ok(false);
    }
    let next = point.alternatives.remove(0);
    engine.fired.insert(point.fingerprint.clone());
    // Re-applying an alternative is another activation: count it against the
    // monotone budget so an endlessly re-explored choice point cannot run
    // until only the wall-clock timeout stops it.
    engine.total_activations += 1;
    if !point.alternatives.is_empty() {
        // Same invariant as `push_branch`: this direct `BranchPoint` push
        // bypasses it, and it re-pushes at the restored snapshot's state.
        engine.debug_assert_checkpoint_invariants();
        engine.branch_stack.push(BranchPoint {
            clause: point.clause.clone(),
            binding: point.binding.clone(),
            alternatives: point.alternatives,
            fingerprint: point.fingerprint.clone(),
            snapshot,
        });
    }
    match heads::apply_head_atoms(engine, &point.clause, &point.binding, &next)? {
        HeadOutcome::Ok => Ok(true),
        HeadOutcome::Clash(reason) => {
            engine.clash = Some(reason);
            Ok(true)
        }
        HeadOutcome::Unsupported(reason) => {
            engine.unsupported = Some(reason);
            Ok(true)
        }
    }
}
