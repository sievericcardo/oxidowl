//! Choice points for disjunctive DL clauses (M2a/M2b).
//!
//! **E24 Phase C:** rollback is the trail, not a state clone. A
//! [`BranchPoint`] is a trail `mark`; `backtrack` calls
//! `Trail::undo_to(mark)`. The [`BranchSnapshot`] is kept **only under
//! `debug_assertions`** as a dual-run oracle: after every undo it is compared
//! field-by-field against the live state and any divergence panics with a
//! compact first-difference report. Release builds never capture or compare
//! it (§11.9 steps 5–6).
//!
//! The trail is activated at the first checkpoint (§11.4): seeding and the
//! initial structural pass run with an inactive trail and record nothing.

use super::engine::HeadOutcome;
use super::engine::HyperTableauEngine;
use super::heads;
use super::matcher::Binding;
use super::trail::{TrailRecord, UndoContext};
use crate::Result;
use crate::core::blocking::BlockingStrategy;
use crate::dl_clauses::{DLAtom, DLClause};

#[cfg(debug_assertions)]
use super::fact_store::GroundFactStore;
#[cfg(debug_assertions)]
use crate::core::tableau::node::{NodeId, TableauNode};
#[cfg(debug_assertions)]
use crate::core::tableau::state::ClashDetector;
#[cfg(debug_assertions)]
use crate::core::tableau::{MergeRecord, TableauEdge};
#[cfg(debug_assertions)]
use std::collections::{HashMap, HashSet};

/// E25 monotone decision identifier (§13.9.1). Assigned only in
/// [`push_branch`], never journaled, never reused; `0` is reserved for
/// seed-level facts.
pub(crate) type DecisionId = u32;

/// The provenance written by one activation: `max(decision, premise_prov)`,
/// with the unattributable sentinel absorbing everything (§13.9.2).
fn activation_prov(premise_prov: u32, decision: Option<DecisionId>) -> u32 {
    if premise_prov == super::fact_store::PROVENANCE_TOP {
        return premise_prov;
    }
    decision.map_or(premise_prov, |id| premise_prov.max(id))
}

/// Full pre-checkpoint state, captured **only under `debug_assertions`** as
/// the dual-run oracle. It is never a restore source.
#[cfg(debug_assertions)]
#[derive(Debug)]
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

#[cfg(debug_assertions)]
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
}

pub(crate) struct BranchPoint {
    pub(crate) clause: DLClause,
    pub(crate) binding: Binding,
    pub(crate) alternatives: Vec<Vec<DLAtom>>,
    pub(crate) fingerprint: String,
    /// E25 §13.9.1: dense, monotone decision id (never a trail mark).
    pub(crate) id: DecisionId,
    /// `max` provenance of the clause body facts at push time (E25 §13.9.2).
    pub(crate) premise_prov: u32,
    /// Trail checkpoint taken at push time. `backtrack` rewinds exactly here.
    pub(crate) mark: usize,
    /// Dual-run oracle (debug only); never restored.
    #[cfg(debug_assertions)]
    pub(crate) snapshot: BranchSnapshot,
}

pub(crate) fn push_branch(
    engine: &mut HyperTableauEngine,
    clause: DLClause,
    binding: Binding,
    fingerprint: String,
    premise_prov: u32,
    mut alternatives: Vec<Vec<DLAtom>>,
) -> Result<Option<Vec<DLAtom>>> {
    if alternatives.is_empty() {
        return Ok(None);
    }
    // §11.4: every choice point is created from a checkpointable state.
    engine.debug_assert_checkpoint_invariants();
    let first = alternatives.remove(0);
    if alternatives.is_empty() {
        // A single surviving alternative is applied directly with no choice
        // point, exactly like a one-disjunct clause head.
        engine.current_decision = None;
        engine.current_prov = premise_prov;
    } else {
        // Activate before taking the mark: records written before this point
        // could never be undone (design §11.4).
        engine.trail.activate();
        debug_assert!(engine.trail.is_active());
        let mark = engine.trail.mark();
        // I-BJ1: allocate the id here and nowhere else; the counter is monotone
        // and never journaled.
        debug_assert!(
            engine.next_decision_id < super::fact_store::PROVENANCE_TOP - 1,
            "decision id space exhausted"
        );
        engine.next_decision_id += 1;
        let id = engine.next_decision_id;
        // The snapshot and the mark must describe the same state, so capture
        // strictly after the mark (the mark itself mutates nothing).
        #[cfg(debug_assertions)]
        let snapshot = BranchSnapshot::capture(engine);
        engine.branch_stack.push(BranchPoint {
            clause,
            binding,
            alternatives,
            fingerprint,
            id,
            premise_prov,
            mark,
            #[cfg(debug_assertions)]
            snapshot,
        });
        // E25 layer-2 instrumentation: count decisions actually created, not
        // the re-push in `backtrack` (that re-applies an existing decision).
        #[cfg(debug_assertions)]
        {
            engine.debug_choice_points += 1;
        }
        engine.current_decision = Some(id);
        engine.current_prov = activation_prov(premise_prov, Some(id));
    }
    Ok(Some(first))
}

/// Rewind the most recent choice point to its mark and apply its next
/// alternative. Release builds use the trail only; debug builds additionally
/// verify the restored state against the captured snapshot.
pub(crate) fn backtrack(engine: &mut HyperTableauEngine) -> Result<bool> {
    let Some(point) = engine.branch_stack.pop() else {
        // No open mark remains: no record can ever be undone again.
        engine.trail.clear();
        return Ok(false);
    };
    rewind_to_point(engine, point)
}

/// E25 §13.9.4 — non-chronological backtrack to `target`.
///
/// Pops every point **above** `target` and discards it without a per-point
/// undo (all their records sit above `target.mark`, so the single
/// [`Trail::undo_to`] below removes them), then re-enters the existing
/// `backtrack` re-apply path: fingerprint re-fix above the mark,
/// `total_activations += 1`, re-push with the **same id and mark**, and the
/// dual-run comparison against the target's own snapshot. Sound because the
/// discarded decisions are not in the clash's provenance cone (§13.10).
pub(crate) fn backtrack_to(engine: &mut HyperTableauEngine, target: DecisionId) -> Result<bool> {
    let mut found = None;
    while let Some(point) = engine.branch_stack.pop() {
        if point.id == target {
            found = Some(point);
            break;
        }
        // Discarded without undo: its records are above `target.mark`.
    }
    let Some(point) = found else {
        // The target is not open (or already discarded): nothing to re-apply.
        engine.trail.clear();
        return Ok(false);
    };
    rewind_to_point(engine, point)
}

/// Shared "one rewind, one alternative" path used by both chronological and
/// conflict-directed backtracking (I-BJ5).
fn rewind_to_point(engine: &mut HyperTableauEngine, mut point: BranchPoint) -> Result<bool> {
    {
        let mut ctx = UndoContext {
            store: &mut engine.store,
            tableau: &mut engine.tableau,
            fired: &mut engine.fired,
            expanded: &mut engine.expanded,
            pending_unions: &mut engine.pending_unions,
            pending_union_set: &mut engine.pending_union_set,
            bucket_cursor: &mut engine.bucket_cursor,
        };
        engine.trail.undo_to(&mut ctx, point.mark);
    }

    // §11.7 insurance: rebuild the blocking checker after every trail rollback,
    // exactly like the old `BranchSnapshot::restore` did. Today the hyper loop
    // only calls `is_blocked(&self)` (no `update_blocking`, no interior
    // mutability), so the rebuild is one O(1) allocation with an empty cache —
    // deliberate insurance if M2c/M3 ever lets checker-local state mutate.
    engine.blocking = BlockingStrategy::create_checker(engine.tableau.blocking_strategy)?;

    // Dual-run: the trail-restored state must equal the snapshot captured at
    // the same program point. Panic loudly on the first divergence.
    #[cfg(debug_assertions)]
    {
        engine.debug_dual_run_checks += 1;
        if let Err(diff) = debug_state_eq(engine, &point.snapshot) {
            panic!(
                "dual-run mismatch at backtrack (mark {}): {diff}",
                point.mark
            );
        }
        debug_assert_provenance_open(engine);
    }

    // Defensive: points are only pushed with alternatives remaining, but keep
    // the original contract if that ever changes.
    if point.alternatives.is_empty() {
        if engine.branch_stack.is_empty() {
            engine.trail.clear();
        }
        return Ok(false);
    }
    let next = point.alternatives.remove(0);
    // The last alternative is now committed: the point is not re-pushed, but
    // the branch it opens stays live and every fact derived below keeps this
    // decision id. Record it so I-BJ3 accepts the id as live-but-not-open.
    #[cfg(debug_assertions)]
    if point.alternatives.is_empty() {
        engine.committed_decisions.insert(point.id);
    }
    // The fingerprint sits *above* this point's mark (inserted after
    // `push_branch`), so the undo removed it; re-insert as a new record above
    // the mark with the same mark-alignment discipline (§11.6).
    if engine.fired.insert(point.fingerprint.clone()) {
        engine.trail.push(TrailRecord::FiredInserted {
            fingerprint: point.fingerprint.clone(),
        });
    }
    // Re-applying an alternative is another activation: count it against the
    // monotone budget (never journaled) so an endlessly re-explored choice
    // point cannot run until only the wall-clock timeout stops it.
    engine.total_activations += 1;
    if !point.alternatives.is_empty() {
        // This direct `BranchPoint` push bypasses `push_branch`, so assert the
        // same checkpoint invariants here. Re-push with the **same id and
        // mark** (I-BJ1).
        engine.debug_assert_checkpoint_invariants();
        engine.branch_stack.push(BranchPoint {
            clause: point.clause.clone(),
            binding: point.binding.clone(),
            alternatives: point.alternatives,
            fingerprint: point.fingerprint.clone(),
            id: point.id,
            premise_prov: point.premise_prov,
            mark: point.mark,
            #[cfg(debug_assertions)]
            snapshot: point.snapshot,
        });
    }
    // Re-applying this decision's alternative derives facts with
    // `max(premise_prov, id)` (E25 §13.9.2).
    engine.current_decision = Some(point.id);
    engine.current_prov = activation_prov(point.premise_prov, Some(point.id));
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

// ── dual-run oracle (debug only) ─────────────────────────────────────────

/// E25 I-BJ3: after an undo, every live fact's provenance names an **open**
/// decision (or is seed-level / unattributable). A closed decision here would
/// mean a fact outlived the choice point it depends on — exactly the stale-cone
/// state that makes a later `max(conflict)` jump past a relevant decision.
#[cfg(debug_assertions)]
fn debug_assert_provenance_open(engine: &HyperTableauEngine) {
    let open: HashSet<DecisionId> = engine.branch_stack.iter().map(|point| point.id).collect();
    for (fact, prov) in engine.store.provenance_entries() {
        if prov == 0 || prov == super::fact_store::PROVENANCE_TOP {
            continue;
        }
        assert!(
            open.contains(&prov) || engine.committed_decisions.contains(&prov),
            "E25 I-BJ3 violated: live fact {fact:?} has provenance {prov}, which is neither an \
             open decision {open:?} nor a committed decision {:?}",
            engine.committed_decisions
        );
    }
}

/// Compare the trail-restored live state against the capture-time snapshot.
///
/// Contract (design §11.8.2): the compared set is the **full `BranchSnapshot`
/// inventory**; sets/maps content-wise; `edges`, `dirty_nodes`, `merge_log` and
/// `negative_object_assertions` order-sensitively; `clash_detector` and
/// `pending_queue` by emptiness. Exclusions are exactly §11.5's monotone /
/// derived fields.
#[cfg(debug_assertions)]
fn debug_state_eq(
    engine: &HyperTableauEngine,
    snapshot: &BranchSnapshot,
) -> std::result::Result<(), String> {
    if engine.clash != snapshot.clash {
        return Err(format!(
            "clash: live {:?} vs snapshot {:?}",
            engine.clash, snapshot.clash
        ));
    }
    if engine.pending_clash != snapshot.pending_clash {
        return Err(format!(
            "pending_clash: live {:?} vs snapshot {:?}",
            engine.pending_clash, snapshot.pending_clash
        ));
    }
    if engine.bucket_cursor != snapshot.bucket_cursor {
        return Err(format!(
            "bucket_cursor: live {} vs snapshot {}",
            engine.bucket_cursor, snapshot.bucket_cursor
        ));
    }
    if let Some(diff) = engine.store.debug_first_diff(&snapshot.store) {
        return Err(format!("store.{diff}"));
    }
    if engine.fired != snapshot.fired {
        return Err(set_diff("fired", &engine.fired, &snapshot.fired));
    }
    if engine.expanded != snapshot.expanded {
        return Err(set_diff("expanded", &engine.expanded, &snapshot.expanded));
    }
    if engine.pending_unions != snapshot.pending_unions {
        return Err(vec_diff(
            "pending_unions",
            &engine.pending_unions,
            &snapshot.pending_unions,
        ));
    }
    if engine.pending_union_set != snapshot.pending_union_set {
        return Err(set_diff(
            "pending_union_set",
            &engine.pending_union_set,
            &snapshot.pending_union_set,
        ));
    }

    let t = &engine.tableau;
    if t.nodes.len() != snapshot.nodes.len() {
        return Err(format!(
            "nodes.len: live {} vs snapshot {}",
            t.nodes.len(),
            snapshot.nodes.len()
        ));
    }
    for (index, (live, snap)) in t.nodes.iter().zip(&snapshot.nodes).enumerate() {
        if let Some(diff) = node_diff(index, live, snap) {
            return Err(diff);
        }
    }
    if t.edges.len() != snapshot.edges.len() {
        return Err(format!(
            "edges.len: live {} vs snapshot {}",
            t.edges.len(),
            snapshot.edges.len()
        ));
    }
    for (index, (live, snap)) in t.edges.iter().zip(&snapshot.edges).enumerate() {
        if live.from != snap.from || live.to != snap.to || live.role != snap.role {
            return Err(format!(
                "edges[{index}]: live ({}, {}, {:?}) vs snapshot ({}, {}, {:?})",
                live.from, live.to, live.role, snap.from, snap.to, snap.role
            ));
        }
        if *live.dependencies != *snap.dependencies {
            return Err(format!("edges[{index}].dependencies: differs"));
        }
    }
    if t.individual_map != snapshot.individual_map {
        let key = t
            .individual_map
            .iter()
            .find(|(key, node)| snapshot.individual_map.get(*key) != Some(node))
            .map(|(key, _)| key.clone())
            .or_else(|| {
                snapshot
                    .individual_map
                    .keys()
                    .find(|key| !t.individual_map.contains_key(*key))
                    .cloned()
            });
        return Err(format!(
            "individual_map: first diff at {:?}: live {:?} vs snapshot {:?}",
            key,
            key.as_ref().and_then(|k| t.individual_map.get(k)),
            key.as_ref().and_then(|k| snapshot.individual_map.get(k))
        ));
    }
    if t.inequalities != snapshot.inequalities {
        return Err(set_diff(
            "inequalities",
            &t.inequalities,
            &snapshot.inequalities,
        ));
    }
    if t.dirty_nodes != snapshot.dirty_nodes {
        return Err(vec_diff(
            "dirty_nodes",
            &t.dirty_nodes,
            &snapshot.dirty_nodes,
        ));
    }
    if t.negative_object_assertions != snapshot.negative_object_assertions {
        return Err(vec_diff(
            "negative_object_assertions",
            &t.negative_object_assertions,
            &snapshot.negative_object_assertions,
        ));
    }
    if t.merge_log.len() != snapshot.merge_log.len() {
        return Err(format!(
            "merge_log.len: live {} vs snapshot {}",
            t.merge_log.len(),
            snapshot.merge_log.len()
        ));
    }
    for (index, (live, snap)) in t.merge_log.iter().zip(&snapshot.merge_log).enumerate() {
        if !merge_record_eq(live, snap) {
            return Err(format!(
                "merge_log[{index}]: live (target {}, source {}) vs snapshot (target {}, source {})",
                live.target, live.source, snap.target, snap.source
            ));
        }
    }
    // Both are expected empty at a checkpoint; compare emptiness (the
    // snapshot's own emptiness is asserted before capture).
    if t.clash_detector().has_clashes() != snapshot.clash_detector.has_clashes() {
        return Err(format!(
            "clash_detector: live has_clashes {} vs snapshot has_clashes {}",
            t.clash_detector().has_clashes(),
            snapshot.clash_detector.has_clashes()
        ));
    }
    // `BranchSnapshot` deliberately omits `pending_queue` (invariant: empty at
    // a checkpoint). Compare the live queue to that implied value.
    if !t.pending_queue().is_empty() {
        return Err(format!(
            "pending_queue: live len {} (snapshot invariant requires empty)",
            t.pending_queue().len()
        ));
    }
    Ok(())
}

#[cfg(debug_assertions)]
fn node_diff(index: usize, live: &TableauNode, snap: &TableauNode) -> Option<String> {
    if live.id != snap.id {
        return Some(format!(
            "nodes[{index}].id: live {} vs snapshot {}",
            live.id, snap.id
        ));
    }
    if live.node_type != snap.node_type {
        return Some(format!(
            "nodes[{index}].node_type: live {:?} vs snapshot {:?}",
            live.node_type, snap.node_type
        ));
    }
    if live.concepts != snap.concepts {
        let only_live = live.concepts.difference(&snap.concepts).next();
        let only_snapshot = snap.concepts.difference(&live.concepts).next();
        return Some(format!(
            "nodes[{index}].concepts: live-only {only_live:?}, snapshot-only {only_snapshot:?}"
        ));
    }
    if live.concept_dependencies != snap.concept_dependencies {
        return Some(format!("nodes[{index}].concept_dependencies: differs"));
    }
    if live.role_successors != snap.role_successors {
        let role = live
            .role_successors
            .iter()
            .find(|(role, set)| snap.role_successors.get(*role) != Some(set))
            .map(|(role, _)| role.to_string())
            .or_else(|| {
                snap.role_successors
                    .keys()
                    .find(|role| !live.role_successors.contains_key(*role))
                    .map(std::string::ToString::to_string)
            });
        return Some(format!(
            "nodes[{index}].role_successors: first diff at role {role:?}"
        ));
    }
    if live.status.fully_expanded != snap.status.fully_expanded
        || live.status.clashed != snap.status.clashed
        || live.status.processing != snap.status.processing
    {
        return Some(format!(
            "nodes[{index}].status: live (fe {}, clashed {}, processing {}) vs snapshot (fe {}, clashed {}, processing {})",
            live.status.fully_expanded,
            live.status.clashed,
            live.status.processing,
            snap.status.fully_expanded,
            snap.status.clashed,
            snap.status.processing
        ));
    }
    if live.label_version != snap.label_version {
        return Some(format!(
            "nodes[{index}].label_version: live {} vs snapshot {}",
            live.label_version, snap.label_version
        ));
    }
    if live.blocking_info.is_blocked != snap.blocking_info.is_blocked
        || live.blocking_info.blocker != snap.blocking_info.blocker
        || live.blocking_info.blocks != snap.blocking_info.blocks
        || live.blocking_info.signature != snap.blocking_info.signature
    {
        return Some(format!("nodes[{index}].blocking_info: differs"));
    }
    None
}

#[cfg(debug_assertions)]
fn merge_record_eq(a: &MergeRecord, b: &MergeRecord) -> bool {
    a.target == b.target
        && a.source == b.source
        && a.target_concepts == b.target_concepts
        && a.source_concepts == b.source_concepts
        && a.target_dependencies == b.target_dependencies
        && a.source_dependencies == b.source_dependencies
        && a.target_node_type == b.target_node_type
        && a.source_node_type == b.source_node_type
        && a.target_status.fully_expanded == b.target_status.fully_expanded
        && a.target_status.clashed == b.target_status.clashed
        && a.target_status.processing == b.target_status.processing
        && a.source_status.fully_expanded == b.source_status.fully_expanded
        && a.source_status.clashed == b.source_status.clashed
        && a.source_status.processing == b.source_status.processing
        && a.edge_changes == b.edge_changes
}

#[cfg(debug_assertions)]
fn set_diff<T>(field: &str, live: &HashSet<T>, snap: &HashSet<T>) -> String
where
    T: std::fmt::Debug + Eq + std::hash::Hash,
{
    format!(
        "{field}: live-only {:?}, snapshot-only {:?}",
        live.difference(snap).next(),
        snap.difference(live).next()
    )
}

#[cfg(debug_assertions)]
fn vec_diff<T>(field: &str, live: &[T], snap: &[T]) -> String
where
    T: std::fmt::Debug + PartialEq,
{
    let index = live
        .iter()
        .zip(snap)
        .position(|(a, b)| a != b)
        .unwrap_or(live.len().min(snap.len()));
    format!(
        "{field}: len {} vs {}, first diff at {index}: live {:?} vs snapshot {:?}",
        live.len(),
        snap.len(),
        live.get(index),
        snap.get(index)
    )
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::*;
    use crate::core::tableau::hyper::{HyperConfig, HyperTableauEngine};
    use crate::ontology::Ontology;

    /// The dual-run oracle must actually detect a divergence (guarding against
    /// a vacuous comparison) and name the first differing field.
    #[test]
    fn debug_state_eq_detects_and_names_first_divergence() {
        let mut engine =
            HyperTableauEngine::new(&Ontology::new(), HyperConfig::default()).expect("engine");
        let snapshot = BranchSnapshot::capture(&engine);
        assert!(debug_state_eq(&engine, &snapshot).is_ok());

        engine.bucket_cursor += 1;
        let diff = debug_state_eq(&engine, &snapshot).expect_err("cursor change must differ");
        assert!(
            diff.starts_with("bucket_cursor:"),
            "first differing field should be bucket_cursor, got {diff}"
        );

        engine.bucket_cursor -= 1;
        assert!(debug_state_eq(&engine, &snapshot).is_ok());

        engine.tableau.nodes.clear();
        let diff = debug_state_eq(&engine, &snapshot).expect_err("node truncation must differ");
        assert!(
            diff.starts_with("nodes.len:"),
            "node count should be reported, got {diff}"
        );
    }
}
