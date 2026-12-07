//! Undo/trailing log for the hypertableau engine (design
//! `wiki backend/oxidowl-hypertableau-design` §11 — E24).
//!
//! **Phase A**: the record taxonomy and their exact inverse operations, plus
//! the raw store helpers they need. The engine is **not wired** to this module
//! yet, so it is additive and changes no behaviour.
//!
//! A *trail* is one append-only `Vec<TrailRecord>`; a *mark* is a captured
//! length ([`Trail::mark`]). [`Trail::undo_to`] pops records in reverse order
//! and applies each record's exact inverse. Two lemmas make this sound (design
//! §11.2):
//!
//! - **Trail lemma** — when an undo reaches record `r`, every later record has
//!   already been undone, so the live state is exactly the state `r`'s forward
//!   mutation produced.
//! - **LIFO lemma** — every list/stack/vec mutation is append-then-pop, so
//!   "pop the last element" is exact (guarded with `debug_assert`s).
//!
//! **Phase B1** adds the store half of the merge record: [`TrailRecord::StoreMergeUndo`]
//! (the per-index fact/neq/individual delta built by
//! [`GroundFactStore::merge_trail`]) plus [`TrailRecord::ParentCell`] for the
//! single union-find write.
//!
//! **Phase B2** adds the tableau half: [`TrailRecord::EdgeRedirected`],
//! [`TrailRecord::SuccessorMoved`], [`TrailRecord::IndividualMapRemapped`],
//! [`TrailRecord::InequalitiesRemapped`], [`TrailRecord::LabelsCleared`] and
//! [`TrailRecord::StatusChanged`], emitted by
//! `TableauExecutor::merge_nodes_trail` in forward order (labels copied
//! through the queueing `add_concept_to_node` variant included).
//!
//! **Phase C** wires the trail into the live loop: a `BranchPoint` is a trail
//! mark and `backtrack` calls [`Trail::undo_to`]. The engine starts with an
//! **inactive** trail ([`Trail::inactive`]) so seeding and the initial
//! structural pass record nothing; `branching::push_branch` activates it at
//! the first mark and backtracking clears it when the branch stack empties.
//! `BranchSnapshot` survives only under `debug_assertions` as the dual-run
//! oracle.
//!
//! **Never undo a fact by calling `insert_class`/`insert_role`/`insert_data`**:
//! those normalise through `rep()`, which may still map the source node onto a
//! merge target (invariant U3/U4). Every fact record uses the raw index-level
//! helpers in [`super::fact_store`] with explicit ids instead.

#![allow(dead_code)] // Phase A: wired by the engine in E24 Phase B.

use super::fact_store::{Fact, GroundFactStore, StoreMergeUndo};
use crate::core::tableau::node::NodeId;
use crate::core::tableau::{ConceptLabel, NodeStatus, Tableau};
use crate::ontology::Literal;
use std::collections::HashSet;
use std::sync::Arc;

/// Everything an undo record may mutate.
///
/// The engine constructs one of these per [`Trail::undo_to`] call (Phase B);
/// tests construct it from local state. Keeping the context explicit makes the
/// inverse operations independent of the engine loop (Phase A builds and
/// verifies them without wiring the loop).
pub(crate) struct UndoContext<'a> {
    /// Ground fact store (facts, indexes, union-find, inequalities, individuals).
    pub(crate) store: &'a mut GroundFactStore,
    /// Tableau nodes/edges/labels/inequalities/merge log.
    pub(crate) tableau: &'a mut Tableau,
    /// Activation fingerprints already fired.
    pub(crate) fired: &'a mut HashSet<String>,
    /// `(node, predicate)` pseudo-labels already expanded.
    pub(crate) expanded: &'a mut HashSet<(NodeId, String)>,
    /// Ordered pending-union stack.
    pub(crate) pending_unions: &'a mut Vec<(NodeId, String)>,
    /// Dedup companion of [`Self::pending_unions`].
    pub(crate) pending_union_set: &'a mut HashSet<(NodeId, String)>,
    /// Round-robin clause-bucket cursor.
    pub(crate) bucket_cursor: &'a mut usize,
}

/// One rewritten (or collapsed) inequality pair from a merge.
///
/// `new` is `None` when the rewrite collapses to `a == b` (the pair is
/// dropped); `new_pre_existed` says whether the rewritten pair was already in
/// the inequality set before this record's forward rewrite, in which case undo
/// must leave it in place.
#[derive(Debug, Clone)]
pub(crate) struct InequalityRewrite {
    pub(crate) old: (NodeId, NodeId),
    pub(crate) new: Option<(NodeId, NodeId)>,
    pub(crate) new_pre_existed: bool,
}

/// One journaled mutation plus the pre-state needed to invert it exactly.
///
/// Each variant is pushed **only when the forward mutation actually changed
/// state** (design §11.2 / risk row 3): a duplicate fact/label/fingerprint/
/// union records nothing. The two deliberate exceptions are documented on
/// [`Self::RepAppended`] and [`Self::EdgeAdded`].
#[derive(Debug, Clone)]
pub(crate) enum TrailRecord {
    /// `Tableau::add_node` appended a node. Undo pops it (LIFO lemma).
    NodeAdded { id: NodeId },

    /// `Tableau::add_edge` appended an edge and updated `role_successors`.
    ///
    /// The sub-effects that are read by this engine are pre-read:
    ///
    /// - `successor_inserted` — whether `role_successors[from][role_key]`
    ///   actually gained `to`;
    /// - `successor_key_created` — whether the forward `entry(...).or_insert`
    ///   created the role bucket itself. Without this flag, restoring an edge
    ///   whose role key did not exist before would leave an empty `HashSet`
    ///   bucket behind, a byte-difference from `BranchSnapshot`.
    ///
    /// `multi_successor_roles` / `role_predecessor_counts` are deliberately
    /// **not** restored: they are derived over-approximations, unread anywhere
    /// in `hyper/`, and not captured by `BranchSnapshot` today. A merge rebuilds
    /// them wholesale, so restoring them here would be wrong (and could hit a
    /// stale `.expect`). They are left stale exactly like the current snapshot
    /// ruler; see `wiki backend/oxidowl-hypertableau-design` §11.5.
    EdgeAdded {
        from: NodeId,
        to: NodeId,
        role_key: Arc<str>,
        successor_inserted: bool,
        successor_key_created: bool,
    },

    /// `merge_nodes` redirected one edge endpoint (`source` → `target`).
    ///
    /// Both endpoints are recorded even though only the source-mentioning
    /// side changed: a self-loop (`source, source`) changes both, and
    /// restoring both assignments is exact regardless.
    EdgeRedirected {
        /// Index into `tableau.edges` (edges are never truncated by a merge).
        idx: usize,
        /// Pre-merge `from`.
        from: NodeId,
        /// Pre-merge `to`.
        to: NodeId,
        /// The merge's source — lets undo assert the recorded post-state
        /// endpoint before restoring (like [`Self::SuccessorMoved`]).
        source: NodeId,
        /// The merge's target.
        target: NodeId,
    },

    /// `merge_nodes` swapped `source` for `target` inside one node's
    /// `role_successors[role]` set.
    ///
    /// `target_already` is pre-read before the forward `remove`/`insert`: if
    /// the target was already a successor, the forward insert was a no-op and
    /// undo must not remove it.
    SuccessorMoved {
        node: NodeId,
        role: Arc<str>,
        source: NodeId,
        target: NodeId,
        target_already: bool,
    },

    /// `merge_nodes` remapped one `individual_map` value that pointed at
    /// `source`. Undo restores the recorded old value.
    IndividualMapRemapped { key: String, old: NodeId },

    /// `merge_nodes` rewrote the pairs mentioning `source` (design §11.2).
    ///
    /// Only source-mentioning pairs produce a change; pairs that do not
    /// mention `source` are re-inserted unchanged and produce no record.
    /// `new_pre_existed` is computed by a pre-query in the forward helper —
    /// never supplied by a caller.
    InequalitiesRemapped { changes: Vec<InequalityRewrite> },

    /// `merge_nodes` cleared the source node's label set. Undo re-inserts the
    /// captured labels and restores `label_version` by assignment (the
    /// forward `touch_labels` bump is folded in here).
    LabelsCleared {
        node: NodeId,
        labels: Vec<ConceptLabel>,
        label_version_old: u64,
    },

    /// `merge_nodes` set `source.status.clashed`. Undo restores the whole
    /// pre-merge [`NodeStatus`] (only `clashed` changes today).
    StatusChanged { node: NodeId, old: NodeStatus },

    /// `Tableau::add_concept_to_node_inner` inserted a genuinely-new label.
    /// Undo removes the label, restores `label_version` by assignment and pops
    /// `dirty_nodes` iff the forward op pushed it.
    LabelAdded {
        node: NodeId,
        label: ConceptLabel,
        label_version_old: u64,
        dirty_pushed: bool,
    },

    /// `Tableau::add_inequality` inserted the canonical `(min, max)` pair.
    ///
    /// **Emission contract:** push only when the pair was absent before the
    /// call (`add_inequality` silently no-ops on a duplicate). `pre_existed`
    /// is the belt-and-braces safety flag: a stray duplicate emission must not
    /// delete a pair that was already present before the checkpoint.
    InequalityAdded {
        a: NodeId,
        b: NodeId,
        pre_existed: bool,
    },

    /// `GroundFactStore::register_individual` bound/overwrote a name.
    /// Undo restores the raw previous value (`None` removes the key).
    ///
    /// `individual_nodes` values are always union-find roots:
    /// `register_individual` stores `rep(node)`, and merge rewrite stores
    /// `target` (itself a root). Therefore `old` can be captured through
    /// `store.individual()` (which rep-resolves) and restored verbatim without
    /// losing a non-root id.
    IndividualBound { name: String, old: Option<NodeId> },

    /// `merge_nodes` appended a [`crate::core::tableau::MergeRecord`]. The
    /// payload is inert in the hyper engine (it never calls `undo_merges`);
    /// undo only pops the log.
    MergeLogPushed,

    /// The store half of one merge ([`GroundFactStore::merge_trail`], design
    /// §11.3): every source-mentioning class/role/data entry with its bucket
    /// position and whether it was rewritten or dedup-dropped, the pre-merge
    /// `class_by_node` sets, the `neq` rewrites (`new_pre_existed` computed by
    /// pre-query), and the `individual_nodes` names bound to the source.
    ///
    /// Undo is rep-agnostic (U4) and position-exact, so `Vec` buckets regain
    /// their pre-merge order (P4). Boxed to keep the enum small.
    StoreMergeUndo(Box<StoreMergeUndo>),

    /// A class fact was inserted (`InsertOutcome::Inserted` only). `node` is
    /// the rep-normalised node; `first_pred_use` says whether `predicates`
    /// gained the functor on this insert.
    ClassFactAdded {
        node: NodeId,
        predicate: String,
        first_pred_use: bool,
    },

    /// A role fact was inserted. Endpoints are rep-normalised.
    RoleFactAdded {
        from: NodeId,
        to: NodeId,
        predicate: String,
        first_pred_use: bool,
    },

    /// A data fact was inserted. `node` is rep-normalised.
    DataFactAdded {
        node: NodeId,
        predicate: String,
        value: Literal,
        first_pred_use: bool,
    },

    /// `ensure_node` appended parent cells. **Recorded even when the fact
    /// insert that triggered it returns `Duplicate`**: `ensure_node` runs
    /// before the dedup check, so the append is a real mutation on an
    /// otherwise no-op insertion (design §11.2 / risk row 3).
    RepAppended { old_len: usize },

    /// The single journaled parent-cell write in a merge
    /// (`rep[source] = target`). Undo assigns the recorded old value; `rep()`
    /// performs no write-back (invariant U1).
    ParentCell { index: NodeId, old: NodeId },

    /// `add_neq` inserted a canonical `(min, max)` pair. `ensure_node` growth
    /// is journaled separately as [`Self::RepAppended`] by the forward site.
    ///
    /// **Emission contract:** push only when the pair was absent before the
    /// call (`add_neq` silently no-ops on a duplicate and on `a == b` after
    /// rep normalisation). `pre_existed` makes a stray duplicate emission
    /// inert instead of deleting a pre-existing inequality.
    NeqAdded {
        pair: (NodeId, NodeId),
        pre_existed: bool,
    },

    /// An activation fingerprint was newly inserted into `fired`.
    FiredInserted { fingerprint: String },

    /// A `(node, key)` pseudo-label was newly inserted into `expanded`.
    ExpandedInserted { node: NodeId, key: String },

    /// `queue_union_split` pushed a key (only when the set insert succeeded).
    PendingUnionQueued { key: (NodeId, String) },

    /// `process_pending_unions` popped a key from the back and removed it from
    /// the set. See design §11.6 for the load-bearing pop-before-push mark
    /// alignment.
    PendingUnionPopped { key: (NodeId, String) },

    /// The round-robin bucket cursor moved. Scalar chain of old values.
    BucketCursorMoved { old: usize },

    /// E25 §13.9.5: a **live** fact's provenance was raised (merge path).
    /// Undo restores the recorded old `u32` by assignment.
    ProvenanceUpdated { fact: Fact, old: u32 },
}

impl TrailRecord {
    /// Apply this record's exact inverse. Callers (the trail) guarantee the
    /// trail lemma: the live state is exactly the post-state of the forward
    /// mutation, so every removal/pop below is expected to succeed.
    fn undo(self, ctx: &mut UndoContext<'_>) {
        match self {
            TrailRecord::NodeAdded { id } => {
                debug_assert_eq!(
                    ctx.tableau.nodes.len(),
                    id + 1,
                    "trail: NodeAdded({id}) is not the last node"
                );
                let popped = ctx
                    .tableau
                    .nodes
                    .pop()
                    .expect("trail: NodeAdded pop underflow");
                debug_assert_eq!(popped.id, id, "trail: NodeAdded id mismatch");
            }

            TrailRecord::EdgeAdded {
                from,
                to,
                role_key,
                successor_inserted,
                successor_key_created,
            } => {
                let popped = ctx
                    .tableau
                    .edges
                    .pop()
                    .expect("trail: EdgeAdded pop underflow");
                debug_assert_eq!(
                    (popped.from, popped.to),
                    (from, to),
                    "trail: EdgeAdded endpoints mismatch"
                );

                let role: &str = role_key.as_ref();
                if successor_inserted {
                    let successors = &mut ctx.tableau.nodes[from].role_successors;
                    let set = successors
                        .get_mut(role)
                        .expect("trail: EdgeAdded successor bucket missing");
                    let removed = set.remove(&to);
                    debug_assert!(
                        removed,
                        "trail: EdgeAdded successor {to} missing from node {from}"
                    );
                    if successor_key_created {
                        debug_assert!(
                            set.is_empty(),
                            "trail: EdgeAdded created role bucket {role:?} but it is not empty"
                        );
                        successors.remove(role);
                    }
                }

                // `multi_successor_roles` / `role_predecessor_counts` are
                // derived, unread and not part of `BranchSnapshot`; leave them
                // stale (§11.5), exactly like the current snapshot restore.
            }

            TrailRecord::EdgeRedirected {
                idx,
                from,
                to,
                source,
                target,
            } => {
                let edge = ctx
                    .tableau
                    .edges
                    .get_mut(idx)
                    .expect("trail: EdgeRedirected index missing");
                let expected_from = if from == source { target } else { from };
                let expected_to = if to == source { target } else { to };
                debug_assert_eq!(
                    (edge.from, edge.to),
                    (expected_from, expected_to),
                    "trail: EdgeRedirected endpoints at {idx} are not the merge post-state"
                );
                edge.from = from;
                edge.to = to;
            }

            TrailRecord::SuccessorMoved {
                node,
                role,
                source,
                target,
                target_already,
            } => {
                let set = ctx
                    .tableau
                    .nodes
                    .get_mut(node)
                    .and_then(|n| n.role_successors.get_mut(role.as_ref()))
                    .expect("trail: SuccessorMoved role bucket missing");
                if !target_already {
                    let removed = set.remove(&target);
                    debug_assert!(
                        removed,
                        "trail: SuccessorMoved target {target} missing on node {node}"
                    );
                }
                let inserted = set.insert(source);
                debug_assert!(
                    inserted,
                    "trail: SuccessorMoved source {source} already present on node {node}"
                );
            }

            TrailRecord::IndividualMapRemapped { key, old } => {
                let prev = ctx.tableau.individual_map.insert(key.clone(), old);
                debug_assert!(
                    prev.is_some(),
                    "trail: IndividualMapRemapped key {key:?} did not exist"
                );
            }

            TrailRecord::InequalitiesRemapped { changes } => {
                for change in changes.into_iter().rev() {
                    if let Some(new) = change.new {
                        if change.new_pre_existed {
                            debug_assert!(
                                ctx.tableau.inequalities.contains(&new),
                                "trail: pre-existing remapped pair {new:?} missing"
                            );
                        } else {
                            let removed = ctx.tableau.inequalities.remove(&new);
                            debug_assert!(
                                removed,
                                "trail: remapped pair {new:?} missing before undo"
                            );
                        }
                    }
                    let inserted = ctx.tableau.inequalities.insert(change.old);
                    debug_assert!(
                        inserted,
                        "trail: restored inequality pair {:?} already present",
                        change.old
                    );
                }
            }

            TrailRecord::LabelsCleared {
                node,
                labels,
                label_version_old,
            } => {
                let source = ctx
                    .tableau
                    .nodes
                    .get_mut(node)
                    .expect("trail: LabelsCleared node missing");
                debug_assert!(
                    source.concepts.is_empty(),
                    "trail: LabelsCleared node {node} is not empty before undo"
                );
                for label in labels {
                    let inserted = source.concepts.insert(label);
                    debug_assert!(inserted, "trail: LabelsCleared label already present");
                }
                source.label_version = label_version_old;
            }

            TrailRecord::StatusChanged { node, old } => {
                let target = ctx
                    .tableau
                    .nodes
                    .get_mut(node)
                    .expect("trail: StatusChanged node missing");
                target.status = old;
            }

            TrailRecord::LabelAdded {
                node: node_id,
                label,
                label_version_old,
                dirty_pushed,
            } => {
                let node = ctx
                    .tableau
                    .nodes
                    .get_mut(node_id)
                    .expect("trail: LabelAdded node missing");
                let removed = node.concepts.remove(&label);
                debug_assert!(removed, "trail: LabelAdded label missing on node {node_id}");
                node.label_version = label_version_old;
                if dirty_pushed {
                    let popped = ctx
                        .tableau
                        .dirty_nodes
                        .pop()
                        .expect("trail: LabelAdded dirty_nodes underflow");
                    debug_assert_eq!(popped, node_id, "trail: LabelAdded dirty_nodes is not LIFO");
                }
            }

            TrailRecord::InequalityAdded { a, b, pre_existed } => {
                debug_assert!(a < b, "trail: inequality pair is not normalised");
                if pre_existed {
                    // A duplicate emission must be inert: the pair belongs to
                    // the checkpoint, not to this record.
                    debug_assert!(
                        ctx.tableau.inequalities.contains(&(a, b)),
                        "trail: InequalityAdded pre-existing pair ({a}, {b}) missing"
                    );
                } else {
                    let removed = ctx.tableau.inequalities.remove(&(a, b));
                    debug_assert!(removed, "trail: InequalityAdded pair ({a}, {b}) missing");
                }
            }

            TrailRecord::IndividualBound { name, old } => {
                ctx.store.set_individual_raw(&name, old);
            }

            TrailRecord::MergeLogPushed => {
                let popped = ctx.tableau.merge_log.pop();
                debug_assert!(popped.is_some(), "trail: MergeLogPushed underflow");
            }

            TrailRecord::StoreMergeUndo(undo) => {
                ctx.store.undo_merge(&undo);
            }

            TrailRecord::ClassFactAdded {
                node,
                predicate,
                first_pred_use,
            } => {
                ctx.store.remove_class_raw(node, &predicate);
                if first_pred_use {
                    ctx.store.remove_predicate_raw(&predicate);
                }
            }

            TrailRecord::RoleFactAdded {
                from,
                to,
                predicate,
                first_pred_use,
            } => {
                ctx.store.remove_role_raw(from, to, &predicate);
                if first_pred_use {
                    ctx.store.remove_predicate_raw(&predicate);
                }
            }

            TrailRecord::DataFactAdded {
                node,
                predicate,
                value,
                first_pred_use,
            } => {
                ctx.store.remove_data_raw(node, &predicate, &value);
                if first_pred_use {
                    ctx.store.remove_predicate_raw(&predicate);
                }
            }

            TrailRecord::RepAppended { old_len } => {
                ctx.store.truncate_rep_raw(old_len);
            }

            TrailRecord::ParentCell { index, old } => {
                ctx.store.set_rep_raw(index, old);
            }

            TrailRecord::NeqAdded { pair, pre_existed } => {
                if pre_existed {
                    // Inert duplicate emission: the pair predates the record.
                    debug_assert!(
                        ctx.store.contains_neq_raw(pair),
                        "trail: NeqAdded pre-existing pair {pair:?} missing"
                    );
                } else {
                    ctx.store.remove_neq_raw(pair);
                }
            }

            TrailRecord::FiredInserted { fingerprint } => {
                let removed = ctx.fired.remove(&fingerprint);
                debug_assert!(
                    removed,
                    "trail: FiredInserted fingerprint missing: {fingerprint}"
                );
            }

            TrailRecord::ExpandedInserted { node, key } => {
                let removed = ctx.expanded.remove(&(node, key.clone()));
                debug_assert!(removed, "trail: ExpandedInserted ({node}, {key}) missing");
            }

            TrailRecord::PendingUnionQueued { key } => {
                // Unconditional on both sides: a set/vec divergence after a
                // half-applied undo would make `queue_union_split` dedup refuse
                // to re-queue the union — a missed disjunct, i.e. a false
                // `Unsatisfiable`. Remove the set entry *and* pop the stack.
                let removed = ctx.pending_union_set.remove(&key);
                debug_assert!(removed, "trail: PendingUnionQueued set entry missing");
                let popped = ctx
                    .pending_unions
                    .pop()
                    .expect("trail: PendingUnionQueued stack underflow");
                debug_assert_eq!(popped, key, "trail: PendingUnionQueued is not LIFO");
            }

            TrailRecord::PendingUnionPopped { key } => {
                let inserted = ctx.pending_union_set.insert(key.clone());
                debug_assert!(
                    inserted,
                    "trail: PendingUnionPopped set entry already present"
                );
                ctx.pending_unions.push(key);
            }

            TrailRecord::BucketCursorMoved { old } => {
                *ctx.bucket_cursor = old;
            }

            TrailRecord::ProvenanceUpdated { fact, old } => {
                ctx.store.set_fact_prov_raw(&fact, old);
            }
        }
    }
}

/// Append-only undo journal.
///
/// `active` is the design §11.4 gate: the engine starts with an **inactive**
/// trail so seeding and the initial structural pass record nothing (records
/// written before the first mark could never be undone and are pure space).
/// [`Self::activate`] is called by `branching::push_branch` just before the
/// first mark; [`Self::clear`] deactivates again when the branch stack empties.
///
/// Standalone/test trails start active (`Trail::new()`), matching the additive
/// merge unit tests; the engine uses [`Self::inactive`].
#[derive(Debug)]
pub(crate) struct Trail {
    records: Vec<TrailRecord>,
    active: bool,
    /// Debug-only high-water mark (E24 memory measurement).
    #[cfg(debug_assertions)]
    peak_len: usize,
}

impl Default for Trail {
    fn default() -> Self {
        Self::new()
    }
}

impl Trail {
    /// Create an empty, **active** trail (tests and standalone use).
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            records: Vec::new(),
            active: true,
            #[cfg(debug_assertions)]
            peak_len: 0,
        }
    }

    /// Create an empty **inactive** trail (engine seeding / pre-first-mark).
    #[must_use]
    pub(crate) fn inactive() -> Self {
        Self {
            records: Vec::new(),
            active: false,
            #[cfg(debug_assertions)]
            peak_len: 0,
        }
    }

    /// Start journaling (called at the first choice point).
    pub(crate) fn activate(&mut self) {
        self.active = true;
    }

    /// The current checkpoint index (`records.len()`).
    #[must_use]
    pub(crate) fn mark(&self) -> usize {
        self.records.len()
    }

    /// Number of journaled records.
    #[must_use]
    pub(crate) fn len(&self) -> usize {
        self.records.len()
    }

    /// Whether no record is journaled.
    #[must_use]
    pub(crate) fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Drop every record **without** undoing it and go inactive.
    ///
    /// Called when `branch_stack` becomes empty (design §11.4): no open mark
    /// remains, so no record can ever be undone again and the journal is pure
    /// space. Deactivating also means any later pre-first-mark work records
    /// nothing, exactly like startup.
    pub(crate) fn clear(&mut self) {
        self.records.clear();
        self.active = false;
        // `peak_len` is a run-wide high-water mark and deliberately survives a
        // clear (it is debug instrumentation, not journal state).
    }

    /// Append one record (forward mutation sites call this only on a real
    /// state change — see [`TrailRecord`]). A no-op while inactive.
    pub(crate) fn push(&mut self, record: TrailRecord) {
        if !self.active {
            return;
        }
        self.records.push(record);
        #[cfg(debug_assertions)]
        {
            self.peak_len = self.peak_len.max(self.records.len());
        }
    }

    /// Debug high-water mark of [`Self::len`] (E24 memory instrumentation).
    #[cfg(debug_assertions)]
    #[must_use]
    pub(crate) fn debug_peak_len(&self) -> usize {
        self.peak_len
    }

    /// Whether journaling is currently enabled.
    #[must_use]
    pub(crate) fn is_active(&self) -> bool {
        self.active
    }

    /// Variant names in journal order (tests only: lets a fixture assert the
    /// exact forward record sequence, e.g. the growth merge's
    /// `RepAppended → StoreMergeUndo → ParentCell`).
    ///
    /// Unconditional (not `cfg(test)`) because the E24 property integration
    /// test drives the trail from a separate crate through
    /// [`super::test_support`]; pure read-only introspection.
    pub(crate) fn record_kinds(&self) -> Vec<&'static str> {
        self.records
            .iter()
            .map(|record| match record {
                TrailRecord::NodeAdded { .. } => "NodeAdded",
                TrailRecord::EdgeAdded { .. } => "EdgeAdded",
                TrailRecord::EdgeRedirected { .. } => "EdgeRedirected",
                TrailRecord::SuccessorMoved { .. } => "SuccessorMoved",
                TrailRecord::IndividualMapRemapped { .. } => "IndividualMapRemapped",
                TrailRecord::InequalitiesRemapped { .. } => "InequalitiesRemapped",
                TrailRecord::LabelsCleared { .. } => "LabelsCleared",
                TrailRecord::StatusChanged { .. } => "StatusChanged",
                TrailRecord::LabelAdded { .. } => "LabelAdded",
                TrailRecord::InequalityAdded { .. } => "InequalityAdded",
                TrailRecord::IndividualBound { .. } => "IndividualBound",
                TrailRecord::MergeLogPushed => "MergeLogPushed",
                TrailRecord::StoreMergeUndo(_) => "StoreMergeUndo",
                TrailRecord::ClassFactAdded { .. } => "ClassFactAdded",
                TrailRecord::RoleFactAdded { .. } => "RoleFactAdded",
                TrailRecord::DataFactAdded { .. } => "DataFactAdded",
                TrailRecord::RepAppended { .. } => "RepAppended",
                TrailRecord::ParentCell { .. } => "ParentCell",
                TrailRecord::NeqAdded { .. } => "NeqAdded",
                TrailRecord::FiredInserted { .. } => "FiredInserted",
                TrailRecord::ExpandedInserted { .. } => "ExpandedInserted",
                TrailRecord::PendingUnionQueued { .. } => "PendingUnionQueued",
                TrailRecord::PendingUnionPopped { .. } => "PendingUnionPopped",
                TrailRecord::BucketCursorMoved { .. } => "BucketCursorMoved",
                TrailRecord::ProvenanceUpdated { .. } => "ProvenanceUpdated",
            })
            .collect()
    }

    /// In-crate alias kept for the existing `trail.rs` unit tests.
    #[cfg(test)]
    pub(crate) fn debug_kinds(&self) -> Vec<&'static str> {
        self.record_kinds()
    }

    /// Undo every record above `mark`, newest first, then truncate.
    ///
    /// Exactness is the trail lemma (§11.2): each record's inverse assumes the
    /// state its forward mutation produced, which reverse order guarantees.
    /// Calling this twice with the same `mark` is a no-op.
    pub(crate) fn undo_to(&mut self, ctx: &mut UndoContext<'_>, mark: usize) {
        // Always-on O(1) invariant guard: marks come from `branch_stack` and
        // must never exceed the journal. Same assert in debug and release.
        assert!(
            mark <= self.records.len(),
            "trail: mark {mark} exceeds journal length {}",
            self.records.len()
        );
        while self.records.len() > mark {
            let record = self
                .records
                .pop()
                .expect("trail: pop while len > mark cannot underflow");
            record.undo(ctx);
        }
        debug_assert_eq!(
            self.records.len(),
            mark,
            "trail: undo_to did not reach the requested mark"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::fact_store::{Fact, InsertOutcome};
    use super::*;
    use crate::config::ReasoningConfig;
    use crate::core::tableau::node::{NodeType, RoleLabel};
    use crate::core::tableau::{MergeRecord, NodeStatus};
    use crate::ontology::{Axiom, Class, ClassExpression, IRI, Ontology, SubClassOfAxiom};
    use std::collections::{HashMap, HashSet};

    // ── harness ──────────────────────────────────────────────────────────

    struct TestState {
        store: GroundFactStore,
        tableau: Tableau,
        fired: HashSet<String>,
        expanded: HashSet<(NodeId, String)>,
        pending_unions: Vec<(NodeId, String)>,
        pending_union_set: HashSet<(NodeId, String)>,
        bucket_cursor: usize,
    }

    impl TestState {
        fn new() -> Self {
            Self::with_tableau(Tableau::new(
                ReasoningConfig::default(),
                Arc::new(Ontology::new()),
            ))
        }

        fn with_tableau(tableau: Tableau) -> Self {
            Self {
                store: GroundFactStore::new(),
                tableau,
                fired: HashSet::new(),
                expanded: HashSet::new(),
                pending_unions: Vec::new(),
                pending_union_set: HashSet::new(),
                bucket_cursor: 0,
            }
        }

        fn ctx(&mut self) -> UndoContext<'_> {
            UndoContext {
                store: &mut self.store,
                tableau: &mut self.tableau,
                fired: &mut self.fired,
                expanded: &mut self.expanded,
                pending_unions: &mut self.pending_unions,
                pending_union_set: &mut self.pending_union_set,
                bucket_cursor: &mut self.bucket_cursor,
            }
        }
    }

    fn lit(value: &str) -> Literal {
        Literal::new(value.to_string())
    }

    /// Forward-site stand-in for `insert_class`: records `RepAppended` when
    /// `ensure_node` grows the parent array, then `ClassFactAdded` only on a
    /// genuinely-new fact.
    fn record_class(
        store: &mut GroundFactStore,
        trail: &mut Trail,
        node: NodeId,
        predicate: &str,
    ) -> super::super::fact_store::InsertOutcome {
        let old_len = store.node_count();
        let first_pred_use = !store.has_predicate(predicate);
        let outcome = store.insert_class(node, predicate);
        if store.node_count() > old_len {
            trail.push(TrailRecord::RepAppended { old_len });
        }
        if outcome == super::super::fact_store::InsertOutcome::Inserted {
            trail.push(TrailRecord::ClassFactAdded {
                node: store.rep(node),
                predicate: predicate.to_string(),
                first_pred_use,
            });
        }
        outcome
    }

    fn record_role(
        store: &mut GroundFactStore,
        trail: &mut Trail,
        from: NodeId,
        to: NodeId,
        predicate: &str,
    ) -> super::super::fact_store::InsertOutcome {
        let old_len = store.node_count();
        let first_pred_use = !store.has_predicate(predicate);
        let outcome = store.insert_role(from, to, predicate);
        if store.node_count() > old_len {
            trail.push(TrailRecord::RepAppended { old_len });
        }
        if outcome == super::super::fact_store::InsertOutcome::Inserted {
            trail.push(TrailRecord::RoleFactAdded {
                from: store.rep(from),
                to: store.rep(to),
                predicate: predicate.to_string(),
                first_pred_use,
            });
        }
        outcome
    }

    fn record_data(
        store: &mut GroundFactStore,
        trail: &mut Trail,
        node: NodeId,
        predicate: &str,
        value: Literal,
    ) -> super::super::fact_store::InsertOutcome {
        let old_len = store.node_count();
        let first_pred_use = !store.has_predicate(predicate);
        let outcome = store.insert_data(node, predicate, value.clone());
        if store.node_count() > old_len {
            trail.push(TrailRecord::RepAppended { old_len });
        }
        if outcome == super::super::fact_store::InsertOutcome::Inserted {
            trail.push(TrailRecord::DataFactAdded {
                node: store.rep(node),
                predicate: predicate.to_string(),
                value,
                first_pred_use,
            });
        }
        outcome
    }

    /// Forward-site stand-in for `add_neq`. P1: `pre_existed` is computed by a
    /// pre-query inside the constructor — never accepted from the caller.
    fn record_neq(store: &mut GroundFactStore, trail: &mut Trail, a: NodeId, b: NodeId) {
        let old_len = store.node_count();
        let pre_existed = store.is_neq(a, b);
        store.add_neq(a, b);
        if store.node_count() > old_len {
            trail.push(TrailRecord::RepAppended { old_len });
        }
        let (a, b) = (store.rep(a), store.rep(b));
        if a != b && !pre_existed {
            let pair = if a < b { (a, b) } else { (b, a) };
            trail.push(TrailRecord::NeqAdded { pair, pre_existed });
        }
    }

    /// Forward-site stand-in for `add_inequality`: push only when the canonical
    /// pair was absent before the call.
    fn record_inequality(tableau: &mut Tableau, trail: &mut Trail, a: NodeId, b: NodeId) -> bool {
        if a == b {
            return false;
        }
        let pair = if a < b { (a, b) } else { (b, a) };
        let pre_existed = tableau.inequalities.contains(&pair);
        tableau.add_inequality(a, b);
        let inserted = !pre_existed && tableau.inequalities.contains(&pair);
        if inserted {
            trail.push(TrailRecord::InequalityAdded {
                a: pair.0,
                b: pair.1,
                pre_existed: false,
            });
        }
        inserted
    }

    fn record_individual(store: &mut GroundFactStore, trail: &mut Trail, name: &str, node: NodeId) {
        let old_len = store.node_count();
        let old = store.individual(name);
        store.register_individual(name, node);
        if store.node_count() > old_len {
            trail.push(TrailRecord::RepAppended { old_len });
        }
        trail.push(TrailRecord::IndividualBound {
            name: name.to_string(),
            old,
        });
    }

    fn record_label(
        tableau: &mut Tableau,
        trail: &mut Trail,
        node: NodeId,
        label: ConceptLabel,
    ) -> bool {
        let label_version_old = tableau.nodes[node].label_version;
        let dirty_len = tableau.dirty_nodes.len();
        let was_new = !tableau.nodes[node].concepts.contains(&label);
        tableau
            .add_concept_to_node_no_queue(node, label.clone())
            .expect("test node exists");
        if was_new {
            trail.push(TrailRecord::LabelAdded {
                node,
                label,
                label_version_old,
                dirty_pushed: tableau.dirty_nodes.len() > dirty_len,
            });
        }
        was_new
    }

    /// Forward-site stand-in for `add_edge`: the two read sub-effects are
    /// pre-read before the mutation. The derived predecessor/multi maps are
    /// deliberately not captured (M-1 / §11.5).
    fn record_edge(
        tableau: &mut Tableau,
        trail: &mut Trail,
        from: NodeId,
        to: NodeId,
        role: RoleLabel,
    ) -> bool {
        let role_key: Arc<str> = Arc::from(role.to_string().as_str());
        let (successor_inserted, successor_key_created) =
            match tableau.nodes[from].role_successors.get(&role_key) {
                Some(set) => (!set.contains(&to), false),
                None => (true, true),
            };
        tableau.add_edge(from, to, role).expect("test nodes exist");
        trail.push(TrailRecord::EdgeAdded {
            from,
            to,
            role_key,
            successor_inserted,
            successor_key_created,
        });
        successor_inserted
    }

    /// A `Complex(Class(…))` label: unlike the `_no_queue` helper above, the
    /// merge's queueing `add_concept_to_node` path pushes a completion rule for
    /// it, so merge fixtures exercise both the dirty/label journal and the
    /// documented `pending_queue` clear.
    fn complex_label() -> ConceptLabel {
        ConceptLabel::Complex(Box::new(ClassExpression::Class(Class::thing())))
    }

    /// Label a node without journaling (fixture setup).
    fn label(tableau: &mut Tableau, node: NodeId, concept: ConceptLabel) {
        tableau
            .add_concept_to_node_no_queue(node, concept)
            .expect("fixture node exists");
    }

    /// Mirror of `heads::merge_nodes` for the additive trail path: tableau
    /// half first (which clears `pending_queue`), then the store half.
    fn merge_pair(state: &mut TestState, trail: &mut Trail, target: NodeId, source: NodeId) {
        state
            .tableau
            .merge_nodes_trail(target, source, trail)
            .expect("tableau merge");
        state.store.merge_trail(source, target, trail);
    }

    fn dummy_merge_record() -> MergeRecord {
        MergeRecord {
            target: 0,
            source: 1,
            target_concepts: HashSet::new(),
            source_concepts: HashSet::new(),
            target_dependencies: HashMap::new(),
            source_dependencies: HashMap::new(),
            target_node_type: NodeType::Individual,
            source_node_type: NodeType::Individual,
            target_status: NodeStatus::default(),
            source_status: NodeStatus::default(),
            edge_changes: Vec::new(),
        }
    }

    // ── byte-identical state views ───────────────────────────────────────

    #[derive(Debug, PartialEq)]
    struct NodeView {
        id: NodeId,
        node_type: NodeType,
        concepts: HashSet<ConceptLabel>,
        role_successors: HashMap<Arc<str>, HashSet<NodeId>>,
        label_version: u64,
        status: (bool, bool, bool),
    }

    #[derive(Debug, PartialEq)]
    struct TableauView {
        nodes: Vec<NodeView>,
        edges: Vec<(NodeId, NodeId, RoleLabel)>,
        inequalities: HashSet<(NodeId, NodeId)>,
        /// Only the length: the `MergeRecord` payload is intentionally inert in
        /// hyper (`undo_merges` is never called), so it is not compared.
        merge_log_len: usize,
        dirty_nodes: Vec<NodeId>,
        individual_map: HashMap<String, NodeId>,
        /// `ClashDetector` has no `PartialEq`; its `Debug` form is a complete,
        /// order-sensitive fingerprint of the (frozen/empty) clash list.
        clash_detector: String,
    }

    fn view(tableau: &Tableau) -> TableauView {
        TableauView {
            nodes: tableau
                .nodes
                .iter()
                .map(|node| NodeView {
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
                })
                .collect(),
            edges: tableau
                .edges
                .iter()
                .map(|edge| (edge.from, edge.to, edge.role.clone()))
                .collect(),
            inequalities: tableau.inequalities.clone(),
            merge_log_len: tableau.merge_log.len(),
            dirty_nodes: tableau.dirty_nodes.clone(),
            individual_map: tableau.individual_map.clone(),
            clash_detector: format!("{:?}", tableau.clash_detector),
        }
    }

    fn add_nodes(tableau: &mut Tableau, count: usize) {
        for _ in 0..count {
            tableau
                .add_node(NodeType::Individual)
                .expect("add_node cannot fail");
        }
    }

    // ── per-record roundtrips ────────────────────────────────────────────

    #[test]
    fn class_fact_roundtrip_including_first_pred_use() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        state.store.ensure_node(0);
        state.store.ensure_node(1);
        let before = state.store.clone();
        let mark = trail.mark();

        record_class(&mut state.store, &mut trail, 0, "A");
        record_class(&mut state.store, &mut trail, 1, "A");
        assert_eq!(trail.len(), mark + 2, "two distinct class facts journaled");

        // Undo the second (first_pred_use == false): the functor survives.
        trail.undo_to(&mut state.ctx(), mark + 1);
        assert!(state.store.has_predicate("A"));
        assert!(state.store.node_has_class(0, "A"));

        // Undo the first (first_pred_use == true): the functor disappears.
        trail.undo_to(&mut state.ctx(), mark);
        assert!(!state.store.has_predicate("A"));
        assert!(
            state.store.debug_eq(&before),
            "class-fact undo must restore the store byte-identically"
        );
    }

    #[test]
    fn role_fact_roundtrip() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        state.store.ensure_node(0);
        state.store.ensure_node(1);
        let before = state.store.clone();
        let mark = trail.mark();

        record_role(&mut state.store, &mut trail, 0, 1, "R");
        assert_eq!(trail.len(), mark + 1);
        assert_eq!(state.store.role_tuples("R"), &[(0, 1)]);

        trail.undo_to(&mut state.ctx(), mark);
        assert!(
            state.store.debug_eq(&before),
            "role-fact undo must restore the store byte-identically"
        );
    }

    #[test]
    fn data_fact_roundtrip() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        state.store.ensure_node(0);
        let before = state.store.clone();
        let mark = trail.mark();

        record_data(&mut state.store, &mut trail, 0, "p", lit("42"));
        assert_eq!(trail.len(), mark + 1);
        assert_eq!(state.store.data_tuples("p").len(), 1);

        trail.undo_to(&mut state.ctx(), mark);
        assert!(
            state.store.debug_eq(&before),
            "data-fact undo must restore the store byte-identically"
        );
    }

    #[test]
    fn rep_appended_roundtrip_truncates_parent_array() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        let before = state.store.clone();
        let old_len = state.store.node_count();
        let mark = trail.mark();

        state.store.ensure_node(4);
        trail.push(TrailRecord::RepAppended { old_len });
        assert_eq!(state.store.node_count(), 5);

        trail.undo_to(&mut state.ctx(), mark);
        assert!(state.store.debug_eq(&before));
    }

    #[test]
    fn neq_added_roundtrip() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        state.store.ensure_node(0);
        state.store.ensure_node(1);
        let before = state.store.clone();
        let mark = trail.mark();

        record_neq(&mut state.store, &mut trail, 1, 0);
        assert!(state.store.is_neq(0, 1));
        assert_eq!(trail.len(), mark + 1);

        trail.undo_to(&mut state.ctx(), mark);
        assert!(!state.store.is_neq(0, 1));
        assert!(state.store.debug_eq(&before));
    }

    #[test]
    fn duplicate_neq_emission_does_not_delete_preexisting_pair() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        state.store.ensure_node(0);
        state.store.ensure_node(1);

        record_neq(&mut state.store, &mut trail, 0, 1);
        let mark = trail.mark();
        let at_mark = state.store.clone();

        // A duplicate `add_neq` must not journal.
        record_neq(&mut state.store, &mut trail, 1, 0);
        assert_eq!(trail.len(), mark, "duplicate add_neq records nothing");

        // A stray duplicate emission is inert: the pre-existing pair survives.
        trail.push(TrailRecord::NeqAdded {
            pair: (0, 1),
            pre_existed: true,
        });
        trail.undo_to(&mut state.ctx(), mark);
        assert!(state.store.is_neq(0, 1), "pre-existing neq survives");
        assert!(state.store.debug_eq(&at_mark));
    }

    #[test]
    fn individual_bound_roundtrip_restores_old_binding() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        state.store.ensure_node(2);
        state.store.ensure_node(3);
        let before = state.store.clone();
        let mark = trail.mark();

        record_individual(&mut state.store, &mut trail, "a", 3);
        assert_eq!(state.store.individual("a"), Some(3));
        trail.undo_to(&mut state.ctx(), mark);
        assert_eq!(state.store.individual("a"), None);
        assert!(state.store.debug_eq(&before));

        // Overwrite an existing binding, then restore it.
        state.store.register_individual("a", 2);
        let before = state.store.clone();
        let mark = trail.mark();
        record_individual(&mut state.store, &mut trail, "a", 3);
        assert_eq!(state.store.individual("a"), Some(3));
        trail.undo_to(&mut state.ctx(), mark);
        assert_eq!(state.store.individual("a"), Some(2));
        assert!(state.store.debug_eq(&before));
    }

    #[test]
    fn node_added_roundtrip_pops_last_node() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        let before = view(&state.tableau);
        let mark = trail.mark();

        let id = state
            .tableau
            .add_node(NodeType::Generated)
            .expect("add_node cannot fail");
        trail.push(TrailRecord::NodeAdded { id });
        assert_eq!(view(&state.tableau).nodes.len(), 1);

        trail.undo_to(&mut state.ctx(), mark);
        assert_eq!(view(&state.tableau), before);
    }

    #[test]
    fn label_added_roundtrip_restores_version_and_dirty_stack() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        let id = state.tableau.add_node(NodeType::Individual).unwrap();
        state.tableau.nodes[id].label_version = 41;
        let before = view(&state.tableau);
        let mark = trail.mark();

        assert!(record_label(
            &mut state.tableau,
            &mut trail,
            id,
            ConceptLabel::Atomic("A".to_string())
        ));
        assert_eq!(state.tableau.nodes[id].label_version, 42);
        assert_eq!(state.tableau.dirty_nodes, vec![id]);
        trail.undo_to(&mut state.ctx(), mark);
        assert_eq!(view(&state.tableau), before);
    }

    #[test]
    fn edge_added_roundtrip_restores_read_state_and_leaves_derived_maps_stale() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        add_nodes(&mut state.tableau, 3);
        let before = view(&state.tableau);
        let mark = trail.mark();

        let role = RoleLabel::Atomic("R".to_string());
        assert!(record_edge(
            &mut state.tableau,
            &mut trail,
            0,
            1,
            role.clone()
        ));
        // Second distinct successor for the same role opens the functional
        // gate (`multi_successor_roles`), as does the second predecessor.
        assert!(record_edge(&mut state.tableau, &mut trail, 0, 2, role));
        assert!(
            state.tableau.multi_successor_roles.contains("R"),
            "second successor/predecessor must insert the role"
        );
        assert_eq!(trail.len(), mark + 2);

        trail.undo_to(&mut state.ctx(), mark);
        assert_eq!(
            view(&state.tableau),
            before,
            "role_successors/edges must be restored exactly"
        );
        // M-1 / §11.5: derived maps are intentionally stale after undo.
        assert!(
            state.tableau.multi_successor_roles.contains("R"),
            "derived multi-successor set is deliberately not rolled back"
        );
        assert!(
            !state.tableau.role_predecessor_counts.is_empty(),
            "derived predecessor counts are deliberately not rolled back"
        );
    }

    #[test]
    fn duplicate_edge_roundtrip_restores_read_state() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        add_nodes(&mut state.tableau, 2);
        let role = RoleLabel::Atomic("R".to_string());
        state.tableau.add_edge(0, 1, role.clone()).unwrap();
        let before = view(&state.tableau);
        let mark = trail.mark();

        let inserted = record_edge(&mut state.tableau, &mut trail, 0, 1, role);
        assert!(!inserted, "duplicate edge must not be a successor insert");
        assert_eq!(trail.len(), mark + 1, "the edge append itself is a record");

        trail.undo_to(&mut state.ctx(), mark);
        assert_eq!(view(&state.tableau), before);
    }

    #[test]
    fn inequality_added_roundtrip() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        add_nodes(&mut state.tableau, 2);
        let before = view(&state.tableau);
        let mark = trail.mark();

        assert!(record_inequality(&mut state.tableau, &mut trail, 1, 0));
        assert!(state.tableau.are_inequal(0, 1));
        assert_eq!(trail.len(), mark + 1);

        trail.undo_to(&mut state.ctx(), mark);
        assert_eq!(view(&state.tableau), before);
    }

    #[test]
    fn duplicate_inequality_emission_does_not_delete_preexisting_pair() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        add_nodes(&mut state.tableau, 2);

        assert!(record_inequality(&mut state.tableau, &mut trail, 0, 1));
        let mark = trail.mark();
        let at_mark = view(&state.tableau);

        // `add_inequality` is idempotent: the second call must not journal.
        assert!(!record_inequality(&mut state.tableau, &mut trail, 1, 0));
        assert_eq!(
            trail.len(),
            mark,
            "duplicate add_inequality records nothing"
        );

        // Even a stray duplicate emission (`pre_existed = true`) is inert: undo
        // must not delete the pair that belongs to the checkpoint.
        trail.push(TrailRecord::InequalityAdded {
            a: 0,
            b: 1,
            pre_existed: true,
        });
        trail.undo_to(&mut state.ctx(), mark);
        assert!(
            state.tableau.are_inequal(0, 1),
            "pre-existing pair survives"
        );
        assert_eq!(view(&state.tableau), at_mark);
    }

    #[test]
    fn merge_log_pushed_roundtrip_pops_log_entry() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        let before = view(&state.tableau);
        let mark = trail.mark();

        state.tableau.merge_log.push(dummy_merge_record());
        trail.push(TrailRecord::MergeLogPushed);
        assert_eq!(state.tableau.merge_log.len(), 1);

        trail.undo_to(&mut state.ctx(), mark);
        assert_eq!(view(&state.tableau), before);
    }

    #[test]
    fn fired_and_expanded_inserts_roundtrip() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        let fired_before = state.fired.clone();
        let expanded_before = state.expanded.clone();
        let mark = trail.mark();

        state.fired.insert("clause:1".to_string());
        trail.push(TrailRecord::FiredInserted {
            fingerprint: "clause:1".to_string(),
        });
        state.expanded.insert((3, "A".to_string()));
        trail.push(TrailRecord::ExpandedInserted {
            node: 3,
            key: "A".to_string(),
        });

        trail.undo_to(&mut state.ctx(), mark);
        assert_eq!(state.fired, fired_before);
        assert_eq!(state.expanded, expanded_before);
    }

    #[test]
    fn bucket_cursor_moved_roundtrip_restores_chain_of_old_values() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        state.bucket_cursor = 7;
        let mark = trail.mark();

        // Two writes, two old-value records; reverse undo walks the chain.
        state.bucket_cursor = 42;
        trail.push(TrailRecord::BucketCursorMoved { old: 7 });
        state.bucket_cursor = 2;
        trail.push(TrailRecord::BucketCursorMoved { old: 42 });

        trail.undo_to(&mut state.ctx(), mark + 1);
        assert_eq!(state.bucket_cursor, 42, "inner write undone first");
        trail.undo_to(&mut state.ctx(), mark);
        assert_eq!(state.bucket_cursor, 7, "outer write undone second");
    }

    // ── marks, no-ops, traps, pending unions ─────────────────────────────

    #[test]
    fn nested_marks_a_a3_a7_undo_in_lifo_order() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        for node in 0..10 {
            state.store.ensure_node(node);
        }

        let mark_a = trail.mark();
        let at_a = state.store.clone();
        for node in 0..3 {
            record_class(&mut state.store, &mut trail, node, "A");
        }
        let mark_a3 = trail.mark();
        assert_eq!(mark_a3, mark_a + 3);
        let at_a3 = state.store.clone();
        for node in 3..7 {
            record_class(&mut state.store, &mut trail, node, "B");
        }
        let mark_a7 = trail.mark();
        assert_eq!(mark_a7, mark_a + 7);
        let at_a7 = state.store.clone();
        for node in 7..9 {
            record_class(&mut state.store, &mut trail, node, "C");
        }

        // Innermost first (LIFO), each mark restoring exactly its checkpoint.
        trail.undo_to(&mut state.ctx(), mark_a7);
        assert!(state.store.debug_eq(&at_a7));
        trail.undo_to(&mut state.ctx(), mark_a3);
        assert!(state.store.debug_eq(&at_a3));
        trail.undo_to(&mut state.ctx(), mark_a);
        assert!(state.store.debug_eq(&at_a));
        assert!(trail.is_empty());

        // A repeated undo to the same mark is a structural no-op.
        trail.undo_to(&mut state.ctx(), mark_a);
        assert!(trail.is_empty());
        assert!(state.store.debug_eq(&at_a));
    }

    #[test]
    fn no_op_insertions_record_nothing_and_undo_is_identity() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        let id = state.tableau.add_node(NodeType::Individual).unwrap();
        state.store.ensure_node(id);
        record_class(&mut state.store, &mut trail, id, "A");
        record_label(
            &mut state.tableau,
            &mut trail,
            id,
            ConceptLabel::Atomic("A".to_string()),
        );

        let store_before = state.store.clone();
        let tableau_before = view(&state.tableau);
        let mark = trail.mark();

        // Every mutation below is a no-op: no records may be produced.
        assert_eq!(
            record_class(&mut state.store, &mut trail, id, "A"),
            super::super::fact_store::InsertOutcome::Duplicate
        );
        assert!(!record_label(
            &mut state.tableau,
            &mut trail,
            id,
            ConceptLabel::Atomic("A".to_string())
        ));
        state.store.ensure_node(id);
        assert_eq!(trail.mark(), mark, "no-op insertions must not journal");

        trail.undo_to(&mut state.ctx(), mark);
        assert!(state.store.debug_eq(&store_before));
        assert_eq!(view(&state.tableau), tableau_before);
    }

    #[test]
    fn rep_appended_on_duplicate_insert_restores_exactly() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        record_class(&mut state.store, &mut trail, 0, "A");
        let before = state.store.clone();
        let mark = trail.mark();

        // The trap: `ensure_node` grows `rep` *before* the dedup check, so the
        // duplicate fact insert is accompanied by a real parent-array append.
        let old_len = state.store.node_count();
        state.store.ensure_node(1);
        trail.push(TrailRecord::RepAppended { old_len });
        assert_eq!(
            state.store.insert_class(0, "A"),
            super::super::fact_store::InsertOutcome::Duplicate,
            "the fact insert itself is a duplicate"
        );
        assert_eq!(state.store.node_count(), old_len + 1);
        assert_eq!(trail.len(), mark + 1, "only RepAppended is journaled");

        trail.undo_to(&mut state.ctx(), mark);
        assert!(state.store.debug_eq(&before));
    }

    #[test]
    fn pending_union_queued_popped_ordering_matches_design() {
        fn queue(state: &mut TestState, trail: &mut Trail, key: (NodeId, String)) -> bool {
            if state.pending_union_set.insert(key.clone()) {
                state.pending_unions.push(key.clone());
                trail.push(TrailRecord::PendingUnionQueued { key });
                true
            } else {
                false
            }
        }

        let mut state = TestState::new();
        let mut trail = Trail::new();
        let key_a = (0, "A".to_string());
        let key_b = (1, "B".to_string());
        let key_c = (2, "C".to_string());

        assert!(queue(&mut state, &mut trail, key_a.clone()));
        assert!(queue(&mut state, &mut trail, key_b.clone()));
        assert!(
            !queue(&mut state, &mut trail, key_a.clone()),
            "dedup no-op records nothing"
        );
        assert_eq!(trail.len(), 2);

        // `process_pending_unions`: pop the back, then remove the set entry.
        let popped = state.pending_unions.pop().expect("queue has B");
        assert_eq!(popped, key_b);
        assert!(state.pending_union_set.remove(&popped));
        trail.push(TrailRecord::PendingUnionPopped {
            key: popped.clone(),
        });
        assert_eq!(state.pending_unions, vec![key_a.clone()]);

        // The split's mark lands here (pop already below it, fingerprint and
        // any later queue above it — design §11.6).
        let split_mark = trail.mark();
        let fingerprint = "union:B@n1".to_string();
        state.fired.insert(fingerprint.clone());
        trail.push(TrailRecord::FiredInserted {
            fingerprint: fingerprint.clone(),
        });
        assert!(queue(&mut state, &mut trail, key_c.clone()));
        assert_eq!(
            state.pending_unions,
            vec![key_a.clone(), key_c.clone()],
            "new queue entries go on the back"
        );

        // Rewind to the split's own point: C/fingerprint undone, B stays out.
        trail.undo_to(&mut state.ctx(), split_mark);
        assert_eq!(state.pending_unions, vec![key_a.clone()]);
        assert!(!state.fired.contains(&fingerprint));
        assert!(!state.pending_union_set.contains(&key_b));

        // Rewind past the split: the pop is undone too, and the queued keys
        // come back in their original order.
        trail.undo_to(&mut state.ctx(), 0);
        assert!(state.pending_unions.is_empty());
        assert!(state.pending_union_set.is_empty());
        assert!(trail.is_empty());

        trail.undo_to(&mut state.ctx(), 0);
        assert!(state.pending_unions.is_empty());
    }

    #[test]
    fn clear_drops_records_without_undoing() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        state.store.ensure_node(0);
        record_class(&mut state.store, &mut trail, 0, "A");
        assert_eq!(trail.len(), 1);
        let after_forward = state.store.clone();

        trail.clear();
        assert!(trail.is_empty());
        assert_eq!(trail.mark(), 0);

        trail.undo_to(&mut state.ctx(), 0);
        assert!(
            state.store.debug_eq(&after_forward),
            "clear drops records; it must not undo them"
        );
    }

    #[test]
    #[should_panic(expected = "exceeds journal length")]
    fn undo_to_mark_beyond_len_panics_in_all_profiles() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        trail.undo_to(&mut state.ctx(), 1);
    }

    #[test]
    fn inactive_trail_records_nothing_until_activated() {
        let mut state = TestState::new();
        let mut trail = Trail::inactive();
        ensure_store_nodes(&mut state, 2);

        // Pre-first-checkpoint work: the mutation happens, no record is kept.
        record_class(&mut state.store, &mut trail, 0, "A");
        assert!(!trail.is_active());
        assert_eq!(trail.len(), 0, "inactive trail records nothing");
        assert_eq!(trail.mark(), 0);

        // First checkpoint activates; subsequent work is journaled.
        trail.activate();
        record_class(&mut state.store, &mut trail, 1, "B");
        assert_eq!(trail.len(), 1);

        // Undoing to the first mark removes only the post-activation work; the
        // pre-activation fact was never undoable and survives.
        trail.undo_to(&mut state.ctx(), 0);
        assert!(state.store.node_has_class(0, "A"));
        assert!(!state.store.node_has_class(1, "B"));
        assert!(trail.is_empty());

        // `clear` drops records and deactivates again (no open mark).
        record_class(&mut state.store, &mut trail, 1, "C");
        trail.clear();
        assert!(!trail.is_active());
        record_class(&mut state.store, &mut trail, 1, "D");
        assert!(
            trail.is_empty(),
            "post-clear pushes are dropped until re-activation"
        );
        assert!(state.store.node_has_class(1, "C"));
        assert!(state.store.node_has_class(1, "D"));
    }

    #[test]
    fn insert_raw_does_not_normalise_or_collide() {
        let mut store = GroundFactStore::new();
        store.insert_class(0, "A");
        store.ensure_node(1);
        store.merge(1, 0);
        assert_eq!(store.rep(1), 0);

        // `insert_class` re-keys under the target and dedups against A(0).
        assert_eq!(store.insert_class(1, "A"), InsertOutcome::Duplicate);
        assert_eq!(store.class_nodes("A"), &[0]);

        // Raw insertion keeps the literal source id and does not collide.
        assert_eq!(
            store.insert_raw(Fact::Class {
                node: 1,
                predicate: "A".to_string(),
            }),
            InsertOutcome::Inserted
        );
        assert_eq!(store.class_nodes("A"), &[0, 1]);
        assert_eq!(
            store.insert_raw(Fact::Class {
                node: 1,
                predicate: "A".to_string(),
            }),
            InsertOutcome::Duplicate
        );
    }

    #[test]
    fn set_rep_raw_restores_cell_without_path_compression() {
        let mut store = GroundFactStore::new();
        for node in 0..3 {
            store.ensure_node(node);
        }
        store.set_rep_raw(2, 1);
        store.set_rep_raw(1, 0);
        let before_walk = store.clone();

        assert_eq!(store.rep(2), 0);
        assert!(
            store.debug_eq(&before_walk),
            "rep() is read-only and must not path-compress"
        );

        store.set_rep_raw(2, 2);
        assert_eq!(store.rep(2), 2, "the cell is restored exactly");
    }

    #[test]
    fn insert_neq_raw_does_not_rep_normalise() {
        let mut store = GroundFactStore::new();
        store.insert_class(0, "A");
        store.ensure_node(1);
        store.merge(1, 0);
        assert_eq!(store.rep(1), 0);

        let before = store.clone();
        store.add_neq(0, 1);
        assert!(
            store.debug_eq(&before),
            "add_neq normalises through rep and no-ops on a == b"
        );

        store.insert_neq_raw((0, 1));
        assert!(
            store.contains_neq_raw((0, 1)),
            "the literal normalised pair is restored"
        );
        assert!(
            !store.is_neq(0, 1),
            "the semantic query still resolves both ids to the same rep"
        );
        assert!(
            !store.debug_eq(&before),
            "raw insertion differs from the normalised no-op"
        );
    }

    #[test]
    fn u4_undo_must_not_renormalise_through_rep() {
        let mut store = GroundFactStore::new();
        store.insert_class(0, "A");
        store.ensure_node(1);
        store.merge(1, 0);
        assert_eq!(store.rep(1), 0);

        // Re-entering insert_class would re-key the restored source fact under
        // the merge target (invariant U4) ...
        assert_eq!(store.insert_class(1, "A"), InsertOutcome::Duplicate);
        assert_eq!(
            store.class_nodes("A"),
            &[0],
            "insert_class normalised to the target"
        );

        // ... whereas the trail's raw helper restores the explicit source id.
        store.insert_raw(Fact::Class {
            node: 1,
            predicate: "A".to_string(),
        });
        assert_eq!(store.class_nodes("A"), &[0, 1]);

        // Same footgun for individual bindings: register_individual stores
        // rep(1), set_individual_raw stores the recorded root verbatim.
        let mut via_register = store.clone();
        via_register.register_individual("x", 1);
        let mut via_raw = store.clone();
        via_raw.set_individual_raw("x", Some(1));
        assert!(
            !via_register.debug_eq(&via_raw),
            "undo must use set_individual_raw, never register_individual"
        );
    }

    // ── merge undo (E24 Phase B1) ────────────────────────────────────────
    //
    // `merge_trail` is the store-side merge: it must produce the same sets as
    // `merge`, but journal an exact inverse. Every test below asserts
    // `debug_eq` (all four order-carrying index vecs compared
    // order-sensitively) plus `view()` where tableau state exists.

    fn ensure_store_nodes(state: &mut TestState, count: NodeId) {
        for node in 0..count {
            state.store.ensure_node(node);
        }
    }

    #[test]
    fn merge_undo_disjoint_facts_is_byte_identical() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        add_nodes(&mut state.tableau, 2);
        ensure_store_nodes(&mut state, 2);

        record_class(&mut state.store, &mut trail, 0, "A");
        record_class(&mut state.store, &mut trail, 1, "B");
        record_role(&mut state.store, &mut trail, 0, 1, "R");
        record_role(&mut state.store, &mut trail, 1, 0, "R");
        record_data(&mut state.store, &mut trail, 0, "p", lit("1"));

        let store_before = state.store.clone();
        let tableau_before = view(&state.tableau);
        let mark = trail.mark();

        state.store.merge_trail(0, 1, &mut trail);
        assert_eq!(state.store.rep(0), 1, "source maps to the target");
        assert!(
            state.store.node_has_class(0, "A"),
            "source fact follows rep"
        );
        assert!(!state.store.class_nodes("A").contains(&0));

        trail.undo_to(&mut state.ctx(), mark);
        assert!(
            state.store.debug_eq(&store_before),
            "merge undo must restore facts/indexes/rep byte-identically"
        );
        assert_eq!(view(&state.tableau), tableau_before);
    }

    #[test]
    fn merge_undo_restores_dedup_collision_without_loss_or_duplicate() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        ensure_store_nodes(&mut state, 2);

        // `A(source)` and `A(target)` both exist: the merge rewrite collides,
        // drops one entry and keeps one `A(target)` fact.
        record_class(&mut state.store, &mut trail, 0, "A");
        record_class(&mut state.store, &mut trail, 1, "A");
        record_class(&mut state.store, &mut trail, 0, "B");
        let before = state.store.clone();
        let mark = trail.mark();

        state.store.merge_trail(0, 1, &mut trail);
        assert_eq!(
            state.store.class_nodes("A"),
            &[1],
            "collision dedups to exactly one A(target) entry"
        );
        assert_eq!(state.store.len(), 2, "A(target) + B(target) survive");

        trail.undo_to(&mut state.ctx(), mark);
        assert_eq!(
            state.store.class_nodes("A"),
            &[0, 1],
            "both nodes' A facts are restored in their original order"
        );
        assert_eq!(
            state.store.class_nodes("B"),
            &[0],
            "B(source) was rewritten to B(target) and restored: no loss, no duplicate"
        );
        assert!(
            state.store.debug_eq(&before),
            "collision undo must not lose the dropped fact"
        );
    }

    #[test]
    fn merge_undo_role_both_directions_data_and_collisions() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        ensure_store_nodes(&mut state, 3);

        // Roles in both directions, a role that collides with a pre-existing
        // self-loop, and data with both a colliding and a fresh value.
        record_role(&mut state.store, &mut trail, 0, 1, "R");
        record_role(&mut state.store, &mut trail, 1, 0, "R");
        record_role(&mut state.store, &mut trail, 1, 1, "R");
        record_role(&mut state.store, &mut trail, 0, 2, "S");
        record_role(&mut state.store, &mut trail, 2, 0, "S");
        record_data(&mut state.store, &mut trail, 0, "p", lit("1"));
        record_data(&mut state.store, &mut trail, 1, "p", lit("1"));
        record_data(&mut state.store, &mut trail, 0, "p", lit("2"));
        record_data(&mut state.store, &mut trail, 1, "q", lit("9"));

        let before = state.store.clone();
        let mark = trail.mark();

        state.store.merge_trail(0, 1, &mut trail);
        assert_eq!(
            state.store.role_tuples("R"),
            &[(1, 1)],
            "both directions collapse to the single self-loop"
        );
        assert_eq!(
            state.store.data_tuples("p"),
            &[(1, lit("1")), (1, lit("2"))],
            "collision keeps one (1,\"1\"), fresh (1,\"2\") is added"
        );

        trail.undo_to(&mut state.ctx(), mark);
        assert_eq!(
            state.store.role_tuples("R"),
            &[(0, 1), (1, 0), (1, 1)],
            "role bucket order and every rewritten edge restored"
        );
        assert_eq!(
            state.store.role_tuples("S"),
            &[(0, 2), (2, 0)],
            "both-direction S edges restored"
        );
        assert!(
            state.store.debug_eq(&before),
            "role/data merge undo must be exact"
        );
    }

    #[test]
    fn merge_undo_neq_and_individual_collisions() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        ensure_store_nodes(&mut state, 4);

        record_neq(&mut state.store, &mut trail, 0, 2);
        record_neq(&mut state.store, &mut trail, 1, 2);
        record_neq(&mut state.store, &mut trail, 0, 1);
        record_neq(&mut state.store, &mut trail, 0, 3);
        record_individual(&mut state.store, &mut trail, "a", 0);
        record_individual(&mut state.store, &mut trail, "b", 1);
        record_individual(&mut state.store, &mut trail, "c", 2);

        let before = state.store.clone();
        let mark = trail.mark();

        state.store.merge_trail(0, 1, &mut trail);
        // (0,2) rewrites onto the pre-existing (1,2); (0,1) collapses.
        assert!(state.store.is_neq(1, 2));
        assert!(state.store.is_neq(1, 3));
        assert_eq!(state.store.individual("a"), Some(1));
        assert_eq!(state.store.individual("b"), Some(1));

        trail.undo_to(&mut state.ctx(), mark);
        assert!(
            state.store.debug_eq(&before),
            "neq collisions/individual rewrites must be restored exactly"
        );
    }

    #[test]
    fn chained_merge_undo_in_reverse_restores_both_levels() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        ensure_store_nodes(&mut state, 3);

        // `X` on all three nodes forces collisions at both merge levels; roles
        // and data cross the levels too.
        for node in 0..3 {
            record_class(&mut state.store, &mut trail, node, "X");
        }
        record_class(&mut state.store, &mut trail, 0, "A");
        record_class(&mut state.store, &mut trail, 1, "B");
        record_class(&mut state.store, &mut trail, 2, "C");
        record_role(&mut state.store, &mut trail, 0, 1, "R");
        record_role(&mut state.store, &mut trail, 1, 2, "R");
        record_data(&mut state.store, &mut trail, 0, "p", lit("1"));

        let initial = state.store.clone();
        let mark0 = trail.mark();

        // M1: 0 → 1 (rep[0] = 1).
        state.store.merge_trail(0, 1, &mut trail);
        assert_eq!(state.store.rep(0), 1);
        let after_m1 = state.store.clone();
        let mark1 = trail.mark();

        // M2: 1 → 2 (rep[1] = 2). Facts already under 1 move again.
        state.store.merge_trail(1, 2, &mut trail);
        assert_eq!(state.store.rep(1), 2);
        assert_eq!(state.store.rep(0), 2);
        assert_eq!(state.store.class_nodes("X"), &[2]);

        trail.undo_to(&mut state.ctx(), mark1);
        assert!(
            state.store.debug_eq(&after_m1),
            "undoing M2 must reconstruct the M1 post-state exactly"
        );
        assert_eq!(state.store.rep(0), 1, "rep[0] still points at 1");
        assert_eq!(state.store.rep(1), 1, "rep[1] restored");

        trail.undo_to(&mut state.ctx(), mark0);
        assert!(
            state.store.debug_eq(&initial),
            "undoing M1 must reconstruct the pre-merge state exactly"
        );
        assert_eq!(state.store.class_nodes("X"), &[0, 1, 2]);
    }

    #[test]
    fn merge_under_open_mark_with_later_fact_undoes_above_then_merge() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        ensure_store_nodes(&mut state, 2);

        add_nodes(&mut state.tableau, 2);
        record_class(&mut state.store, &mut trail, 0, "A");
        record_class(&mut state.store, &mut trail, 1, "B");

        let initial = state.store.clone();
        let tableau_before = view(&state.tableau);
        let mark_open = trail.mark();

        state.store.merge_trail(0, 1, &mut trail);
        let after_merge = state.store.clone();
        let merge_mark = trail.mark();

        // A fact inserted *above* the merge: hardens the bucket-order
        // interaction with the merge undo below it. Its `insert_class` resolves
        // node 0 to the merge target 1.
        record_class(&mut state.store, &mut trail, 0, "C");
        assert!(state.store.node_has_class(1, "C"));

        // Undo above the merge first.
        trail.undo_to(&mut state.ctx(), merge_mark);
        assert!(
            state.store.debug_eq(&after_merge),
            "fact additions above the merge undo cleanly"
        );

        // Then the merge itself.
        trail.undo_to(&mut state.ctx(), mark_open);
        assert!(
            state.store.debug_eq(&initial),
            "merge undo below an open mark is exact"
        );
        assert_eq!(view(&state.tableau), tableau_before);
    }

    #[test]
    fn identity_and_already_merged_merges_are_strict_no_ops() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        ensure_store_nodes(&mut state, 2);
        record_class(&mut state.store, &mut trail, 0, "A");
        let before = state.store.clone();
        let mark = trail.mark();

        // Registered `source == target`: strict no-op, zero records.
        state.store.merge_trail(0, 0, &mut trail);
        assert_eq!(trail.mark(), mark, "identity merge records nothing");
        assert!(state.store.debug_eq(&before));

        // First real merge, then a repeat of the same pair: the second call
        // normalises both ids to the same rep and is a strict no-op.
        state.store.merge_trail(0, 1, &mut trail);
        let after_merge = state.store.clone();
        let merge_mark = trail.mark();
        state.store.merge_trail(0, 1, &mut trail);
        state.store.merge_trail(1, 0, &mut trail);
        assert_eq!(
            trail.mark(),
            merge_mark,
            "merging an already-merged rep records nothing"
        );
        assert!(state.store.debug_eq(&after_merge));

        trail.undo_to(&mut state.ctx(), mark);
        assert!(state.store.debug_eq(&before));

        // Out-of-range equal ids still append identity parent cells; that is a
        // real mutation and is journaled as `RepAppended` (exactly invertible).
        let mut fresh = TestState::new();
        let mut fresh_trail = Trail::new();
        let old_len = fresh.store.node_count();
        assert_eq!(old_len, 0);
        fresh.store.merge_trail(3, 3, &mut fresh_trail);
        assert_eq!(fresh.store.node_count(), 4);
        assert_eq!(
            fresh_trail.len(),
            1,
            "only the ensure_node growth is journaled"
        );
        fresh_trail.undo_to(&mut fresh.ctx(), 0);
        assert_eq!(
            fresh.store.node_count(),
            0,
            "identity merge with growth is exactly invertible"
        );
    }

    #[test]
    fn merge_undo_restores_bucket_order_for_below_merge_fact_undo() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        ensure_store_nodes(&mut state, 2);

        // Target `B` first, so the source `B` added next sits last in the
        // bucket and the merge drop hits it at its recorded index.
        record_class(&mut state.store, &mut trail, 1, "B");
        let before_below = state.store.clone();
        let mark_below = trail.mark();

        // `ClassFactAdded` recorded *below* the merge. Its undo is a
        // `class_by_pred["B"].last()` LIFO pop of node 0.
        record_class(&mut state.store, &mut trail, 0, "B");
        assert_eq!(state.store.class_nodes("B"), &[1, 0]);

        state.store.merge_trail(0, 1, &mut trail);
        assert_eq!(
            state.store.class_nodes("B"),
            &[1],
            "source entry dedup-dropped from the bucket"
        );

        // Undo merge first (restores `[1, 0]`), then the below-merge fact
        // (pops last == 0; the `remove_class_raw` LIFO assertion is P4).
        trail.undo_to(&mut state.ctx(), mark_below);
        assert!(
            state.store.debug_eq(&before_below),
            "below-merge ClassFactAdded undo must see its fact last in the bucket"
        );
    }

    #[test]
    fn merge_undo_then_second_merge_has_no_stale_journal_state() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        ensure_store_nodes(&mut state, 2);
        record_class(&mut state.store, &mut trail, 0, "A");
        record_class(&mut state.store, &mut trail, 1, "A");
        record_class(&mut state.store, &mut trail, 0, "C");
        record_role(&mut state.store, &mut trail, 0, 1, "R");

        let initial = state.store.clone();
        let mark = trail.mark();

        state.store.merge_trail(0, 1, &mut trail);
        let first_merge = state.store.clone();

        trail.undo_to(&mut state.ctx(), mark);
        assert!(state.store.debug_eq(&initial));
        assert_eq!(trail.mark(), mark, "undo popped every merge record");

        // Same pair again after the undo: deterministic and clean.
        state.store.merge_trail(0, 1, &mut trail);
        assert!(
            state.store.debug_eq(&first_merge),
            "second merge of the same pair yields the same state"
        );

        trail.undo_to(&mut state.ctx(), mark);
        assert!(
            state.store.debug_eq(&initial),
            "second merge undo is exact: no stale journal state"
        );
        assert_eq!(trail.mark(), mark);
    }

    // ── NIT-3: `merge` ≡ `merge_trail` content-wise ──────────────────────

    #[test]
    fn merge_trail_matches_merge_content_wise_with_maybe_different_bucket_order() {
        let mut setup = TestState::new();
        let mut setup_trail = Trail::new();
        ensure_store_nodes(&mut setup, 4);

        // Overlapping classes both ways, a predicate only the source has, roles
        // in both directions plus a self-loop, colliding and fresh data,
        // inequalities that rewrite and collapse, and individual bindings.
        record_class(&mut setup.store, &mut setup_trail, 0, "A");
        record_class(&mut setup.store, &mut setup_trail, 1, "A");
        record_class(&mut setup.store, &mut setup_trail, 0, "B");
        record_class(&mut setup.store, &mut setup_trail, 1, "C");
        record_class(&mut setup.store, &mut setup_trail, 0, "D");
        record_role(&mut setup.store, &mut setup_trail, 0, 1, "R");
        record_role(&mut setup.store, &mut setup_trail, 1, 0, "R");
        record_role(&mut setup.store, &mut setup_trail, 0, 0, "R");
        record_role(&mut setup.store, &mut setup_trail, 0, 2, "S");
        record_role(&mut setup.store, &mut setup_trail, 2, 0, "S");
        record_data(&mut setup.store, &mut setup_trail, 0, "p", lit("1"));
        record_data(&mut setup.store, &mut setup_trail, 1, "p", lit("1"));
        record_data(&mut setup.store, &mut setup_trail, 0, "p", lit("2"));
        record_data(&mut setup.store, &mut setup_trail, 1, "q", lit("9"));
        record_neq(&mut setup.store, &mut setup_trail, 0, 2);
        record_neq(&mut setup.store, &mut setup_trail, 1, 2);
        record_neq(&mut setup.store, &mut setup_trail, 0, 1);
        record_individual(&mut setup.store, &mut setup_trail, "a", 0);
        record_individual(&mut setup.store, &mut setup_trail, "b", 1);
        record_individual(&mut setup.store, &mut setup_trail, "c", 2);

        let base = setup.store.clone();
        let mut via_merge = base.clone();
        let mut via_trail = base.clone();

        via_merge.merge(0, 1);
        let mut trail = Trail::new();
        via_trail.merge_trail(0, 1, &mut trail);

        assert!(
            via_merge.debug_set_eq(&via_trail),
            "merge_trail must produce the same facts and per-bucket entry sets as merge"
        );
        // Bucket *order* may legitimately differ: `merge` rebuilds every
        // bucket by iterating the fact `HashSet`, while `merge_trail` edits
        // source entries in place. That is why the comparison above is
        // set-per-bucket rather than `debug_eq` (which is order-sensitive).
        assert_eq!(via_merge.len(), via_trail.len());

        let mut undo_state = TestState::new();
        undo_state.store = via_trail;
        trail.undo_to(&mut undo_state.ctx(), 0);
        assert!(
            undo_state.store.debug_eq(&base),
            "merge_trail must also be exactly invertible back to the shared base"
        );
    }

    // ── NIT-4: growth target beyond `rep` with real facts ────────────────

    #[test]
    fn merge_growth_target_beyond_rep_is_three_records_and_invertible() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        ensure_store_nodes(&mut state, 2);
        record_class(&mut state.store, &mut trail, 0, "A");
        record_class(&mut state.store, &mut trail, 1, "B");
        record_role(&mut state.store, &mut trail, 0, 1, "R");
        record_data(&mut state.store, &mut trail, 0, "p", lit("1"));
        record_individual(&mut state.store, &mut trail, "a", 0);

        let before = state.store.clone();
        let mark = trail.mark();
        assert_eq!(state.store.node_count(), 2);

        // Target 5 is beyond the current parent-array length: `merge_trail`
        // appends identity cells (`RepAppended`), then journals the real delta
        // (`StoreMergeUndo`) and the parent write (`ParentCell`) — exactly that
        // forward order, so LIFO undo truncates last.
        state.store.merge_trail(0, 5, &mut trail);
        assert_eq!(state.store.node_count(), 6);
        assert_eq!(state.store.rep(0), 5);
        assert!(state.store.node_has_class(0, "A"), "A follows the target");
        assert_eq!(state.store.class_nodes("A"), &[5]);
        assert_eq!(state.store.role_tuples("R"), &[(5, 1)]);
        assert_eq!(state.store.data_tuples("p"), &[(5, lit("1"))]);
        assert_eq!(state.store.individual("a"), Some(5));
        assert_eq!(
            trail.debug_kinds()[mark..].to_vec(),
            vec!["RepAppended", "StoreMergeUndo", "ParentCell"],
            "growth merge journals RepAppended → StoreMergeUndo → ParentCell"
        );

        trail.undo_to(&mut state.ctx(), mark);
        assert!(
            state.store.debug_eq(&before),
            "undo truncates the growth after restoring the delta and the cell"
        );
        assert_eq!(state.store.node_count(), 2);
    }

    // ── Phase B2: tableau-side merge journal ─────────────────────────────

    /// Shared nominal fixture: two nominal nodes (`a`, `b`) with labels,
    /// edges in both directions, a self-loop, inequalities, `individual_map`
    /// entries, a pre-existing merge-log entry, and mirrored store facts.
    struct NominalMergeFixture {
        state: TestState,
        trail: Trail,
    }

    impl NominalMergeFixture {
        fn new() -> Self {
            let mut state = TestState::new();
            let mut trail = Trail::new();
            ensure_store_nodes(&mut state, 3);
            add_nodes(&mut state.tableau, 3);
            label(
                &mut state.tableau,
                0,
                ConceptLabel::Nominal("a".to_string()),
            );
            label(&mut state.tableau, 0, ConceptLabel::Atomic("A".to_string()));
            label(&mut state.tableau, 0, complex_label());
            label(
                &mut state.tableau,
                1,
                ConceptLabel::Nominal("b".to_string()),
            );
            label(&mut state.tableau, 1, ConceptLabel::Atomic("B".to_string()));
            label(&mut state.tableau, 2, ConceptLabel::Atomic("C".to_string()));

            record_class(&mut state.store, &mut trail, 0, "A");
            record_class(&mut state.store, &mut trail, 0, "D");
            record_class(&mut state.store, &mut trail, 1, "B");
            record_class(&mut state.store, &mut trail, 2, "C");
            record_role(&mut state.store, &mut trail, 0, 1, "R");
            record_role(&mut state.store, &mut trail, 1, 0, "R");
            record_role(&mut state.store, &mut trail, 0, 0, "S");
            record_role(&mut state.store, &mut trail, 1, 2, "T");
            record_data(&mut state.store, &mut trail, 0, "p", lit("1"));
            record_data(&mut state.store, &mut trail, 1, "p", lit("1"));
            record_neq(&mut state.store, &mut trail, 0, 2);
            record_neq(&mut state.store, &mut trail, 1, 2);
            record_individual(&mut state.store, &mut trail, "a", 0);
            record_individual(&mut state.store, &mut trail, "b", 1);

            record_edge(
                &mut state.tableau,
                &mut trail,
                0,
                1,
                RoleLabel::Atomic("R".to_string()),
            );
            record_edge(
                &mut state.tableau,
                &mut trail,
                1,
                0,
                RoleLabel::Atomic("R".to_string()),
            );
            record_edge(
                &mut state.tableau,
                &mut trail,
                0,
                0,
                RoleLabel::Atomic("S".to_string()),
            );
            record_edge(
                &mut state.tableau,
                &mut trail,
                1,
                2,
                RoleLabel::Atomic("T".to_string()),
            );

            state.tableau.individual_map.insert("a".to_string(), 0);
            state.tableau.individual_map.insert("b".to_string(), 1);
            state.tableau.individual_map.insert("c".to_string(), 2);
            state.tableau.merge_log.push(dummy_merge_record());
            state.tableau.add_inequality(0, 2);
            state.tableau.add_inequality(1, 2);

            Self { state, trail }
        }
    }

    #[test]
    fn tableau_merge_undo_restores_nominal_nodes_edges_inequalities_and_map() {
        let mut fixture = NominalMergeFixture::new();
        let state = &mut fixture.state;
        let trail = &mut fixture.trail;

        let store_before = state.store.clone();
        let tableau_before = view(&state.tableau);
        let mark = trail.mark();

        merge_pair(state, trail, 1, 0);

        // Forward checks: labels merged, edges redirected (both directions and
        // the self-loop), inequalities collapsed onto the surviving node,
        // individual map remapped, merge logged, queue cleared.
        assert!(
            state.tableau.nodes[1]
                .concepts
                .contains(&ConceptLabel::Nominal("a".to_string()))
        );
        assert!(
            state.tableau.nodes[1]
                .concepts
                .contains(&ConceptLabel::Atomic("A".to_string()))
        );
        assert!(state.tableau.nodes[0].concepts.is_empty());
        assert!(state.tableau.nodes[0].status.clashed);
        assert_eq!(
            state
                .tableau
                .edges
                .iter()
                .map(|edge| (edge.from, edge.to))
                .collect::<Vec<_>>(),
            vec![(1, 1), (1, 1), (1, 1), (1, 2)]
        );
        assert!(state.tableau.are_inequal(1, 2));
        assert!(!state.tableau.are_inequal(0, 2));
        assert_eq!(state.tableau.individual_map["a"], 1);
        assert_eq!(state.tableau.merge_log.len(), 2);
        assert!(state.tableau.pending_queue().is_empty());

        trail.undo_to(&mut state.ctx(), mark);
        assert!(
            state.store.debug_eq(&store_before),
            "store half must undo byte-identically"
        );
        assert_eq!(
            view(&state.tableau),
            tableau_before,
            "tableau half must undo byte-identically (labels, versions, edges, \
             successors, inequalities, individual_map, merge log, dirty stack)"
        );
    }

    #[test]
    fn tableau_merge_dedups_labels_present_on_both_sides() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        ensure_store_nodes(&mut state, 2);
        add_nodes(&mut state.tableau, 2);
        label(
            &mut state.tableau,
            0,
            ConceptLabel::Nominal("a".to_string()),
        );
        label(
            &mut state.tableau,
            1,
            ConceptLabel::Nominal("b".to_string()),
        );
        // Shared in both directions: `X` and `Y` on both nodes, `Z` only on
        // the source, `W` only on the target.
        for node in 0..2 {
            label(
                &mut state.tableau,
                node,
                ConceptLabel::Atomic("X".to_string()),
            );
            label(
                &mut state.tableau,
                node,
                ConceptLabel::Atomic("Y".to_string()),
            );
        }
        label(&mut state.tableau, 0, ConceptLabel::Atomic("Z".to_string()));
        label(&mut state.tableau, 1, ConceptLabel::Atomic("W".to_string()));
        record_class(&mut state.store, &mut trail, 0, "X");
        record_class(&mut state.store, &mut trail, 1, "X");
        record_class(&mut state.store, &mut trail, 0, "Y");
        record_class(&mut state.store, &mut trail, 1, "Y");
        record_class(&mut state.store, &mut trail, 0, "Z");

        let store_before = state.store.clone();
        let tableau_before = view(&state.tableau);
        let mark = trail.mark();

        merge_pair(&mut state, &mut trail, 1, 0);

        let target = &state.tableau.nodes[1].concepts;
        for atomic in ["X", "Y", "Z", "W"] {
            assert!(
                target.contains(&ConceptLabel::Atomic(atomic.to_string())),
                "target keeps/gets {atomic}"
            );
        }
        assert_eq!(
            state.store.class_nodes("X"),
            &[1],
            "collision dedups to one X(target)"
        );

        trail.undo_to(&mut state.ctx(), mark);
        assert!(state.store.debug_eq(&store_before));
        assert_eq!(view(&state.tableau), tableau_before);
    }

    #[test]
    fn tableau_merge_clears_non_empty_pending_queue_without_journaling() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        ensure_store_nodes(&mut state, 2);
        add_nodes(&mut state.tableau, 2);
        label(
            &mut state.tableau,
            1,
            ConceptLabel::Nominal("b".to_string()),
        );
        // Populate the queue before the merge, through the same queueing
        // mutator the merge itself uses.
        state
            .tableau
            .add_concept_to_node(
                1,
                ConceptLabel::Complex(Box::new(ClassExpression::ObjectUnionOf(vec![
                    ClassExpression::Class(Class::thing()),
                ]))),
            )
            .expect("target exists");
        assert!(
            !state.tableau.pending_queue().is_empty(),
            "fixture must start with a non-empty queue"
        );

        let store_before = state.store.clone();
        let tableau_before = view(&state.tableau);
        let mark = trail.mark();

        merge_pair(&mut state, &mut trail, 1, 0);

        // Documented semantics (§11.1/§11.4): `pending_queue` is an invariant,
        // not journaled — the trail path clears it exactly like
        // `heads::merge_nodes`, and undo cannot resurrect it.
        assert!(
            state.tableau.pending_queue().is_empty(),
            "merge must leave the queue at the checkpoint invariant (empty)"
        );

        trail.undo_to(&mut state.ctx(), mark);
        assert!(
            state.store.debug_eq(&store_before),
            "store still inverts exactly"
        );
        assert_eq!(
            view(&state.tableau),
            tableau_before,
            "tableau state (excluding the unjournaled queue) inverts exactly"
        );
        assert!(
            state.tableau.pending_queue().is_empty(),
            "the queue is deliberately not restored by undo"
        );
    }

    #[test]
    fn tableau_merge_then_fact_then_undo_fact_then_undo_merge_is_exact() {
        let mut fixture = NominalMergeFixture::new();
        let state = &mut fixture.state;
        let trail = &mut fixture.trail;

        let initial_store = state.store.clone();
        let initial_view = view(&state.tableau);
        let open_mark = trail.mark();

        merge_pair(state, trail, 1, 0);
        let after_merge_store = state.store.clone();
        let after_merge_view = view(&state.tableau);
        let merge_mark = trail.mark();

        // Facts above the merge: `insert_class` resolves node 0 to the merge
        // target, and the label goes through the journaled label mutator.
        record_class(&mut state.store, trail, 0, "E");
        record_label(
            &mut state.tableau,
            trail,
            1,
            ConceptLabel::Atomic("E".to_string()),
        );
        assert!(state.store.node_has_class(1, "E"));

        trail.undo_to(&mut state.ctx(), merge_mark);
        assert!(
            state.store.debug_eq(&after_merge_store),
            "fact additions above the merge undo first and cleanly"
        );
        assert_eq!(view(&state.tableau), after_merge_view);

        trail.undo_to(&mut state.ctx(), open_mark);
        assert!(
            state.store.debug_eq(&initial_store),
            "merge below the fact is still exact"
        );
        assert_eq!(view(&state.tableau), initial_view);
    }

    #[test]
    fn chained_tableau_merges_undo_in_reverse() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        ensure_store_nodes(&mut state, 3);
        add_nodes(&mut state.tableau, 3);
        for (id, name) in [(0, "a"), (1, "b"), (2, "c")] {
            label(
                &mut state.tableau,
                id,
                ConceptLabel::Nominal(name.to_string()),
            );
            label(
                &mut state.tableau,
                id,
                ConceptLabel::Atomic(format!("N{id}")),
            );
            record_class(&mut state.store, &mut trail, id, &format!("N{id}"));
        }
        record_role(&mut state.store, &mut trail, 0, 1, "R");
        record_role(&mut state.store, &mut trail, 1, 2, "R");
        record_edge(
            &mut state.tableau,
            &mut trail,
            0,
            1,
            RoleLabel::Atomic("R".to_string()),
        );
        record_edge(
            &mut state.tableau,
            &mut trail,
            1,
            2,
            RoleLabel::Atomic("R".to_string()),
        );
        record_individual(&mut state.store, &mut trail, "a", 0);
        record_individual(&mut state.store, &mut trail, "b", 1);
        record_individual(&mut state.store, &mut trail, "c", 2);
        state.tableau.individual_map.insert("a".to_string(), 0);
        state.tableau.individual_map.insert("b".to_string(), 1);
        state.tableau.individual_map.insert("c".to_string(), 2);

        let initial_store = state.store.clone();
        let initial_view = view(&state.tableau);
        let mark0 = trail.mark();

        // a → b, then b → c.
        merge_pair(&mut state, &mut trail, 1, 0);
        let after_m1_store = state.store.clone();
        let after_m1_view = view(&state.tableau);
        let mark1 = trail.mark();
        assert_eq!(state.store.rep(0), 1);

        merge_pair(&mut state, &mut trail, 2, 1);
        assert_eq!(state.store.rep(0), 2);
        assert_eq!(state.store.rep(1), 2);
        assert!(state.store.node_has_class(0, "N0"));
        assert_eq!(state.store.class_nodes("N0"), &[2]);

        trail.undo_to(&mut state.ctx(), mark1);
        assert!(
            state.store.debug_eq(&after_m1_store),
            "undoing b → c reconstructs the a → b post-state"
        );
        assert_eq!(view(&state.tableau), after_m1_view);
        assert_eq!(state.tableau.individual_map["a"], 1);

        trail.undo_to(&mut state.ctx(), mark0);
        assert!(
            state.store.debug_eq(&initial_store),
            "undoing a → b reconstructs the pre-merge state"
        );
        assert_eq!(view(&state.tableau), initial_view);
        assert_eq!(state.tableau.individual_map["a"], 0);
        assert_eq!(state.store.class_nodes("N0"), &[0]);
    }

    #[test]
    fn tableau_merge_journals_multi_label_unfolding_in_one_call() {
        // A ⊑ B: `add_concept_to_node(target, Complex(A))` inserts A *and*
        // unfolds B, so one copy iteration adds two labels.
        let a = Class::new(IRI::new("http://ex.org/A"));
        let b = Class::new(IRI::new("http://ex.org/B"));
        let mut ontology = Ontology::new();
        ontology.add_axiom(Axiom::SubClassOf(SubClassOfAxiom {
            id: 0,
            subclass: ClassExpression::Class(a.clone()),
            superclass: ClassExpression::Class(b.clone()),
            annotations: Vec::new(),
        }));
        let tableau = Tableau::from_ontology(Arc::new(ontology), ReasoningConfig::default())
            .expect("A ⊑ B ontology");
        assert!(
            tableau
                .concept_unfolding_rules
                .contains_key("http://ex.org/A"),
            "fixture must populate concept_unfolding_rules"
        );

        let mut state = TestState::with_tableau(tableau);
        let mut trail = Trail::new();
        let target = state.tableau.add_node(NodeType::Nominal).expect("add_node");
        let source = state.tableau.add_node(NodeType::Nominal).expect("add_node");
        // The source carries exactly one complex label; the merge's single
        // `add_concept_to_node(target, Complex(A))` call is the multi-label
        // call under test.
        label(
            &mut state.tableau,
            source,
            ConceptLabel::Complex(Box::new(ClassExpression::Class(a.clone()))),
        );

        let tableau_before = view(&state.tableau);
        let store_before = state.store.clone();
        let dirty_before = state.tableau.dirty_nodes.len();
        let mark = trail.mark();

        merge_pair(&mut state, &mut trail, target, source);

        let concepts = &state.tableau.nodes[target].concepts;
        assert!(
            concepts.contains(&ConceptLabel::Complex(Box::new(ClassExpression::Class(
                a.clone()
            )))),
            "the copied label is on the target"
        );
        assert!(
            concepts.contains(&ConceptLabel::Complex(Box::new(ClassExpression::Class(
                b.clone()
            )))),
            "the unfolded superclass label is on the target"
        );
        assert_eq!(
            &state.tableau.dirty_nodes[dirty_before..],
            &[target],
            "one call adds two labels but only the explicit insert pushes dirty"
        );
        assert_eq!(
            trail
                .debug_kinds()
                .iter()
                .filter(|kind| **kind == "LabelAdded")
                .count(),
            2,
            "both labels added by the one call are journaled"
        );

        trail.undo_to(&mut state.ctx(), mark);
        assert_eq!(
            view(&state.tableau),
            tableau_before,
            "label set, shared `label_version_old` and dirty_nodes restore exactly"
        );
        assert!(state.store.debug_eq(&store_before));
    }

    #[test]
    fn tableau_merge_restores_already_clashed_source_status() {
        let mut state = TestState::new();
        let mut trail = Trail::new();
        ensure_store_nodes(&mut state, 2);
        add_nodes(&mut state.tableau, 2);
        label(&mut state.tableau, 0, ConceptLabel::Atomic("A".to_string()));
        label(
            &mut state.tableau,
            1,
            ConceptLabel::Nominal("b".to_string()),
        );
        // Source was already clashed before the merge; its other status flags
        // must survive untouched too.
        state.tableau.nodes[0].status.clashed = true;
        state.tableau.nodes[0].status.fully_expanded = true;
        state.tableau.nodes[0].status.processing = true;

        let tableau_before = view(&state.tableau);
        let store_before = state.store.clone();
        let mark = trail.mark();

        merge_pair(&mut state, &mut trail, 1, 0);
        assert!(state.tableau.nodes[0].status.clashed);
        assert!(state.tableau.nodes[0].status.fully_expanded);
        assert!(state.tableau.nodes[0].status.processing);

        trail.undo_to(&mut state.ctx(), mark);
        assert_eq!(
            view(&state.tableau),
            tableau_before,
            "StatusChanged must restore an already-clashed source exactly"
        );
        assert!(state.store.debug_eq(&store_before));
    }

    #[test]
    fn trail_path_merge_preserves_checkpoint_invariants() {
        use crate::core::tableau::hyper::{HyperConfig, HyperTableauEngine};

        let mut engine = HyperTableauEngine::new(&Ontology::new(), HyperConfig::default())
            .expect("empty ontology seeds");
        let target = engine
            .tableau
            .add_node(NodeType::Nominal)
            .expect("add_node");
        let source = engine
            .tableau
            .add_node(NodeType::Nominal)
            .expect("add_node");
        engine.store.ensure_node(target);
        engine.store.ensure_node(source);
        engine
            .tableau
            .add_concept_to_node(
                source,
                ConceptLabel::Complex(Box::new(ClassExpression::Class(Class::thing()))),
            )
            .expect("source exists");
        engine.store.insert_class(source, "A");
        // The engine trail is inactive before the first checkpoint; this test
        // drives the live merge directly, so activate it like `push_branch`.
        engine.trail.activate();
        let mark = engine.trail.mark();

        let clash =
            super::super::heads::merge_nodes(&mut engine, source, target).expect("trail merge");
        assert!(clash.is_none(), "fixture merge must not create a clash");

        // §11.4 point-of-checkpoint invariants: both clash slots `None`, the
        // clash detector empty, and `pending_queue` empty (cleared by the
        // tableau half).
        engine.debug_assert_checkpoint_invariants();
        assert!(engine.clash.is_none());
        assert!(engine.pending_clash.is_none());
        assert!(!engine.tableau.clash_detector().has_clashes());
        assert!(engine.tableau.pending_queue().is_empty());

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
            engine.trail.undo_to(&mut ctx, mark);
        }
        assert_eq!(engine.store.rep(source), source);
        assert!(engine.store.node_has_class(source, "A"));
    }
}
