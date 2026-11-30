//! E24 Phase D — invariant I4 (undo equivalence) property test.
//!
//! Design reference: `docs/HYPERTABLEAU.md` §11.8.1 (byte-identity inventory).
//!
//! Three layers:
//!
//! 1. **Randomised undo equivalence.** A deterministic inline xorshift PRNG
//!    drives random sequences over a real `Tableau` + `GroundFactStore` +
//!    `Trail` (exposed to integration tests by the hidden
//!    `hyper::test_support` bridge). Marks are recorded at random operation
//!    boundaries, immediately before *and* after every merge, never mid-op
//!    (a mark is a journal length, so it can only be taken between forward
//!    mutations). Each sequence is then undone to a random recorded mark and
//!    compared against a **from-scratch replay** of the operation prefix on a
//!    fresh engine, using `GroundFactStore::debug_eq` plus a `view()`-style
//!    tableau comparison (including `role_successors` bucket *presence*), the
//!    ordered `pending_unions` vec, the fingerprint sets and `bucket_cursor`.
//!    Seeds are fixed; the op log is printed on failure.
//!
//! 2. **Directed regression fixtures.** Merge under an open checkpoint,
//!    chained merges, duplicate inserts, merge dedup collisions, a union split
//!    re-applied twice, and the E21 pop/fingerprint mark ordering.
//!
//! 3. **Anti-vacuity.** A test deliberately corrupts state after a mark
//!    *without journaling* and asserts that the oracle reports divergence.

mod helpers;

use helpers::df::DF;
use oxidowl::core::tableau::hyper::test_support::Harness;
#[cfg(debug_assertions)]
use oxidowl::core::tableau::hyper::test_support::{
    choice_points_for_consistency, dual_run_checks_for_consistency, provenance_probe,
};
use oxidowl::core::tableau::hyper::{HyperConfig, HyperResult, HyperTableauEngine};
use oxidowl::ontology::Ontology;
use std::time::{Duration, Instant};

// ── deterministic PRNG (no dependency) ──────────────────────────────────

/// xorshift64*, fixed seeds only. `next` is the standard 64-bit generator;
/// failures are reproducible from the seed printed by the property loop.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        // Avoid the all-zero fixed point.
        Self(seed.max(1))
    }

    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, bound: usize) -> usize {
        assert!(bound > 0, "RNG bound must be positive");
        (self.next() % bound as u64) as usize
    }

    fn one_in(&mut self, divisor: usize) -> bool {
        self.below(divisor) == 0
    }
}

// ── operation set ───────────────────────────────────────────────────────

#[derive(Debug, Clone)]
enum Op {
    AddNode,
    EnsureStoreNode(usize),
    AddClass(usize, String),
    AddData(usize, String, String),
    AddLabel(usize, String),
    AddRole(usize, usize, String),
    AddEdge(usize, usize, String),
    BindIndividual(String, usize),
    AddNeq(usize, usize),
    AddInequality(usize, usize),
    /// Store-level `GroundFactStore::merge_trail(source, target)`.
    StoreMerge {
        source: usize,
        target: usize,
    },
    /// Tableau-level `Tableau::merge_nodes_trail(target, source)`.
    TableauMerge {
        target: usize,
        source: usize,
    },
    /// Both halves in the live engine's order (tableau, then store).
    FullMerge {
        target: usize,
        source: usize,
    },
    QueueUnion(usize, String),
    PopUnion,
    InsertFired(String),
    InsertExpanded(usize, String),
    MoveCursor(usize),
}

impl Op {
    fn is_merge(&self) -> bool {
        matches!(
            self,
            Op::StoreMerge { .. } | Op::TableauMerge { .. } | Op::FullMerge { .. }
        )
    }
}

const CLASSES: [&str; 4] = ["A", "B", "C", "D"];
const ROLES: [&str; 3] = ["R", "S", "T"];
const DATA_VALUES: [&str; 3] = ["1", "2", "x"];
const INDIVIDUALS: [&str; 3] = ["a", "b", "i0"];
const UNIONS: [&str; 4] = ["U1", "U2", "U3", "U4"];
const FINGERPRINTS: [&str; 3] = ["fp0", "fp1", "fp2"];
const EXPANDED_KEYS: [&str; 3] = ["∃R.C", "∀R.D", "A⊓B"];

fn pick<'a, T>(rng: &mut Rng, values: &'a [T]) -> &'a T {
    &values[rng.below(values.len())]
}

fn apply(harness: &mut Harness, op: &Op) {
    match op {
        Op::AddNode => {
            harness.add_node();
        }
        Op::EnsureStoreNode(node) => harness.ensure_store_node(*node),
        Op::AddClass(node, predicate) => harness.add_class_fact(*node, predicate),
        Op::AddData(node, predicate, value) => {
            harness.add_data_fact(*node, predicate, value);
        }
        Op::AddLabel(node, predicate) => harness.add_label(*node, predicate),
        Op::AddRole(from, to, predicate) => harness.add_role_fact(*from, *to, predicate),
        Op::AddEdge(from, to, role) => harness.add_edge(*from, *to, role),
        Op::BindIndividual(name, node) => harness.bind_individual(name, *node),
        Op::AddNeq(a, b) => harness.add_neq(*a, *b),
        Op::AddInequality(a, b) => harness.add_tableau_inequality(*a, *b),
        Op::StoreMerge { source, target } => harness.merge_store(*source, *target),
        Op::TableauMerge { target, source } => harness.merge_tableau(*target, *source),
        Op::FullMerge { target, source } => harness.merge_both(*target, *source),
        Op::QueueUnion(node, predicate) => harness.queue_union(*node, predicate),
        Op::PopUnion => {
            harness.pop_union();
        }
        Op::InsertFired(fingerprint) => {
            harness.insert_fired(fingerprint);
        }
        Op::InsertExpanded(node, key) => {
            harness.insert_expanded(*node, key);
        }
        Op::MoveCursor(value) => harness.move_bucket_cursor(*value),
    }
}

fn generate(rng: &mut Rng, harness: &Harness) -> Op {
    let node_count = harness.node_count();
    if node_count == 0 {
        return Op::AddNode;
    }
    let alive = harness.alive_nodes();
    let any_node = |rng: &mut Rng| rng.below(node_count);

    // 1070 total weight; merge ops fall back when fewer than two live roots.
    match rng.below(1070) {
        0..60 => Op::AddNode,
        60..90 => Op::EnsureStoreNode(any_node(rng)),
        90..240 => Op::AddClass(any_node(rng), pick(rng, &CLASSES).to_string()),
        240..280 => Op::AddData(
            any_node(rng),
            pick(rng, &CLASSES).to_string(),
            pick(rng, &DATA_VALUES).to_string(),
        ),
        280..420 => Op::AddLabel(any_node(rng), pick(rng, &CLASSES).to_string()),
        420..510 => Op::AddRole(any_node(rng), any_node(rng), pick(rng, &ROLES).to_string()),
        510..600 => Op::AddEdge(any_node(rng), any_node(rng), pick(rng, &ROLES).to_string()),
        600..640 => Op::BindIndividual(pick(rng, &INDIVIDUALS).to_string(), any_node(rng)),
        640..690 => Op::AddNeq(any_node(rng), any_node(rng)),
        690..740 => Op::AddInequality(any_node(rng), any_node(rng)),
        740..810 => merge_pair(rng, &alive, MergeKind::Store, node_count),
        810..840 => merge_pair(rng, &alive, MergeKind::Tableau, node_count),
        840..900 => merge_pair(rng, &alive, MergeKind::Full, node_count),
        900..955 => Op::QueueUnion(any_node(rng), pick(rng, &UNIONS).to_string()),
        955..990 => Op::PopUnion,
        990..1020 => Op::InsertFired(pick(rng, &FINGERPRINTS).to_string()),
        1020..1050 => Op::InsertExpanded(any_node(rng), pick(rng, &EXPANDED_KEYS).to_string()),
        _ => Op::MoveCursor(rng.below(node_count + 3)),
    }
}

enum MergeKind {
    Store,
    Tableau,
    Full,
}

fn merge_pair(rng: &mut Rng, alive: &[usize], kind: MergeKind, node_count: usize) -> Op {
    if alive.len() < 2 {
        // Keep the weighted mix but stay on the fragment: add a fresh node.
        return Op::AddClass(rng.below(node_count), pick(rng, &CLASSES).to_string());
    }
    let first = alive[rng.below(alive.len())];
    let mut second = alive[rng.below(alive.len() - 1)];
    if second >= first {
        second += 1;
    }
    // Random orientation keeps both survivor preferences exercised.
    let (target, source) = if rng.one_in(2) {
        (first, second)
    } else {
        (second, first)
    };
    match kind {
        MergeKind::Store => Op::StoreMerge { source, target },
        MergeKind::Tableau => Op::TableauMerge { target, source },
        MergeKind::Full => Op::FullMerge { target, source },
    }
}

fn replay(ops: &[Op]) -> Harness {
    let mut harness = Harness::new();
    for op in ops {
        apply(&mut harness, op);
    }
    harness
}

fn assert_matches(live: &Harness, expected: &Harness, context: &str) {
    if let Some(diff) = live.diff(&expected.snapshot()) {
        panic!("{context}: {diff}");
    }
}

// ── 1. randomised undo equivalence ──────────────────────────────────────

/// 200 sequences × 40 ops for each of 4 seeds (32 000 forward ops plus undo
/// churn and one prefix replay per sequence). Kept within the debug-time
/// budget by capping the per-sequence merge density.
#[test]
fn randomised_undo_equivalence_matches_prefix_replay() {
    const SEEDS: [u64; 4] = [
        0xE24D_0000_0000_0001,
        0xE24D_0000_0000_0002,
        0xE24D_0000_0000_0003,
        0xE24D_0000_0000_0004,
    ];
    const SEQUENCES: usize = 200;
    const OPS: usize = 40;

    #[derive(Clone, Copy, Debug)]
    struct Mark {
        op_len: usize,
        mark: usize,
    }

    // Coverage guards: a future weight change must not turn this into an
    // add-only smoke test.
    let mut merge_ops = 0usize;
    let mut intermediate_undos = 0usize;

    for (seed_index, &seed) in SEEDS.iter().enumerate() {
        for sequence in 0..SEQUENCES {
            let mut rng = Rng::new(
                seed ^ (sequence as u64)
                    .wrapping_mul(0x9E37_79B9_7F4A_7C15)
                    .wrapping_add(seed_index as u64),
            );
            let mut live = Harness::new();
            let mut ops: Vec<Op> = Vec::new();
            let mut marks: Vec<Mark> = vec![Mark { op_len: 0, mark: 0 }];

            for _ in 0..OPS {
                // Interleaved mark/undo/mark: rewind to a previously recorded
                // mark, discard the ops above it, then keep appending.
                if marks.len() > 1 && rng.one_in(6) {
                    let index = rng.below(marks.len());
                    let chosen = marks[index];
                    if chosen.op_len <= ops.len() {
                        intermediate_undos += 1;
                        live.undo_to(chosen.mark);
                        assert_eq!(live.mark(), chosen.mark, "undo_to must reach the mark");

                        // Compare immediately as well, so a later operation
                        // cannot mask an inexact intermediate undo.
                        let reference = replay(&ops[..chosen.op_len]);
                        assert_eq!(reference.mark(), chosen.mark);
                        if let Some(diff) = live.diff(&reference.snapshot()) {
                            panic!(
                                "seed {seed} sequence {sequence}: intermediate undo to mark {} (op prefix {}) diverged: {diff}\nops: {:?}",
                                chosen.mark, chosen.op_len, ops
                            );
                        }

                        // Undoing the same mark twice is a structural no-op.
                        let at_mark = live.snapshot();
                        live.undo_to(chosen.mark);
                        assert_eq!(live.mark(), chosen.mark);
                        assert!(
                            live.matches(&at_mark),
                            "second undo_to({}) changed state (seed {seed}, sequence {sequence})",
                            chosen.mark
                        );

                        ops.truncate(chosen.op_len);
                        marks.truncate(index + 1);
                        marks.push(Mark {
                            op_len: ops.len(),
                            mark: live.mark(),
                        });
                    }
                }

                let op = generate(&mut rng, &live);
                if op.is_merge() {
                    merge_ops += 1;
                    // Mark immediately before a merge (the U3 hazard).
                    marks.push(Mark {
                        op_len: ops.len(),
                        mark: live.mark(),
                    });
                }
                apply(&mut live, &op);
                ops.push(op);
                if rng.one_in(3) || matches!(ops.last(), Some(op) if op.is_merge()) {
                    // Mark immediately after a merge, and at random boundaries.
                    marks.push(Mark {
                        op_len: ops.len(),
                        mark: live.mark(),
                    });
                }
            }

            // Undo to a random recorded mark and compare with a fresh replay
            // of exactly that op prefix.
            let chosen = marks[rng.below(marks.len())];
            live.undo_to(chosen.mark);
            assert_eq!(live.mark(), chosen.mark);

            let reference = replay(&ops[..chosen.op_len]);
            assert_eq!(
                reference.mark(),
                chosen.mark,
                "replay of {} ops recorded a different journal length (seed {seed}, sequence {sequence})",
                chosen.op_len
            );
            if let Some(diff) = live.diff(&reference.snapshot()) {
                panic!(
                    "seed {seed} sequence {sequence}: undo to mark {} (op prefix {}) diverged from replay: {diff}\nops: {:?}",
                    chosen.mark, chosen.op_len, ops
                );
            }

            // Undo to 0 always reconstructs a pristine engine.
            live.undo_to(0);
            assert_eq!(live.mark(), 0);
            let pristine = Harness::new();
            if let Some(diff) = live.diff(&pristine.snapshot()) {
                panic!(
                    "seed {seed} sequence {sequence}: undo_to(0) left residue: {diff}\nops: {:?}",
                    ops
                );
            }
        }
    }

    assert!(
        merge_ops > 500,
        "randomised coverage lost its merges ({merge_ops} merge ops)"
    );
    assert!(
        intermediate_undos > 100,
        "randomised coverage lost its interleaved undos ({intermediate_undos})"
    );
}

// ── 2. directed regression fixtures ─────────────────────────────────────

fn two_nodes_with_state() -> (Harness, usize, usize) {
    let mut harness = Harness::new();
    let a = harness.add_node();
    let b = harness.add_node();
    harness.add_class_fact(a, "A");
    harness.add_class_fact(b, "A");
    harness.add_class_fact(b, "B");
    harness.add_label(a, "L1");
    harness.add_label(b, "L2");
    harness.add_role_fact(a, b, "R");
    harness.add_edge(a, b, "R");
    harness.bind_individual("a", a);
    harness.bind_individual("b", b);
    (harness, a, b)
}

/// Merge under an open checkpoint, then a fact, then undo the fact, then undo
/// the merge: each rewind restores the exact state at its mark.
#[test]
fn merge_under_checkpoint_then_fact_rewinds_exactly() {
    let (mut harness, a, b) = two_nodes_with_state();

    let outer = harness.mark();
    let base = harness.snapshot();

    harness.merge_both(a, b);
    let after_merge = harness.mark();
    let merge_snapshot = harness.snapshot();

    harness.add_class_fact(a, "C");
    harness.add_label(b, "L3");
    assert!(harness.mark() > after_merge, "the fact must be journaled");

    harness.undo_to(after_merge);
    assert!(
        harness.matches(&merge_snapshot),
        "undoing the fact must restore the post-merge state: {:?}",
        harness.diff(&merge_snapshot)
    );

    harness.undo_to(outer);
    assert!(
        harness.matches(&base),
        "undoing the merge must restore the pre-merge state: {:?}",
        harness.diff(&base)
    );

    // Idempotent second undo of the outer mark.
    harness.undo_to(outer);
    assert!(harness.matches(&base));
}

/// Chained merges `s → t → u` undone in reverse (partial rewind first, then
/// the whole chain), then re-applied and undone again.
#[test]
fn chained_merges_undo_in_reverse() {
    let mut harness = Harness::new();
    let s = harness.add_node();
    let t = harness.add_node();
    let u = harness.add_node();
    for node in [s, t, u] {
        harness.add_class_fact(node, "A");
        harness.add_label(node, "L");
    }
    harness.add_class_fact(s, "OnlyS");
    harness.add_role_fact(s, t, "R");
    harness.add_edge(s, t, "R");
    harness.add_edge(t, u, "R");

    let outer = harness.mark();
    let base = harness.snapshot();

    harness.merge_both(t, s);
    let after_first = harness.mark();
    let first_snapshot = harness.snapshot();

    harness.merge_both(u, t);
    assert!(harness.mark() > after_first);

    // Reverse order: the second (outer) merge is undone first.
    harness.undo_to(after_first);
    assert!(
        harness.matches(&first_snapshot),
        "undo of the second merge must restore the first-merge state: {:?}",
        harness.diff(&first_snapshot)
    );
    harness.undo_to(outer);
    assert!(
        harness.matches(&base),
        "undo of the whole chain must restore the base state: {:?}",
        harness.diff(&base)
    );

    // Re-apply the chain, then undo to the base again.
    harness.merge_both(t, s);
    harness.merge_both(u, t);
    harness.undo_to(outer);
    assert!(harness.matches(&base));
}

/// Duplicate insertions must not journal (and must never delete pre-existing
/// state on undo). `add_edge` is the documented exception: it really does
/// append an edge, so it records exactly one `EdgeAdded` and still undoes
/// byte-identically (including bucket presence).
#[test]
fn duplicate_inserts_record_nothing_and_undo_identically() {
    let (mut harness, a, b) = two_nodes_with_state();
    harness.add_data_fact(a, "p", "1");
    harness.add_neq(a, b);
    harness.add_tableau_inequality(a, b);
    harness.insert_fired("fp0");
    harness.insert_expanded(a, "∃R.C");

    // Popping an empty queue records nothing.
    let empty_mark = harness.mark();
    assert!(harness.pop_union().is_none());
    assert_eq!(harness.mark(), empty_mark);

    harness.queue_union(a, "U1");
    let mark = harness.mark();
    let before = harness.snapshot();

    // Every one of these is a genuine duplicate.
    harness.ensure_store_node(b);
    harness.add_class_fact(a, "A");
    harness.add_label(a, "L1");
    harness.add_role_fact(a, b, "R");
    harness.add_data_fact(a, "p", "1");
    harness.add_neq(a, b);
    harness.add_tableau_inequality(a, b);
    harness.insert_fired("fp0");
    harness.insert_expanded(a, "∃R.C");
    harness.queue_union(a, "U1");

    assert_eq!(
        harness.mark(),
        mark,
        "duplicate insertions must record nothing: {:?}",
        &harness.trail_kinds()[mark..]
    );
    harness.undo_to(mark);
    assert!(
        harness.matches(&before),
        "undo after duplicate insertions must be byte-identical: {:?}",
        harness.diff(&before)
    );

    // The deliberate `EdgeAdded` exception: a duplicate edge appends.
    let edge_mark = harness.mark();
    let before_duplicate_edge = harness.snapshot();
    harness.add_edge(a, b, "R");
    let kinds = &harness.trail_kinds()[edge_mark..];
    assert_eq!(
        kinds,
        ["EdgeAdded"],
        "a duplicate edge is still a real append and must be journaled once"
    );
    harness.undo_to(edge_mark);
    assert!(
        harness.matches(&before_duplicate_edge),
        "EdgeAdded undo must restore successors (including bucket presence): {:?}",
        harness.diff(&before_duplicate_edge)
    );

    // `ensure_node` growth is journaled (`RepAppended`); a duplicate
    // `ensure_node` on an existing id is not.
    let growth_mark = harness.mark();
    harness.ensure_store_node(32);
    assert_eq!(&harness.trail_kinds()[growth_mark..], ["RepAppended"]);
    harness.undo_to(growth_mark);
    assert!(harness.matches(&before_duplicate_edge));
    let no_growth_mark = harness.mark();
    harness.ensure_store_node(b);
    assert_eq!(harness.mark(), no_growth_mark);
}

/// `store.merge_trail` with a dedup collision (same class on both nodes, a
/// role fact that collapses to a self-loop, and an inequality that collapses
/// to `a == b`) under a checkpoint.
#[test]
fn store_merge_dedup_collision_undoes_exactly() {
    let mut harness = Harness::new();
    let s = harness.add_node();
    let t = harness.add_node();

    // Dedup collisions on every store index.
    harness.add_class_fact(s, "A");
    harness.add_class_fact(t, "A");
    harness.add_class_fact(s, "OnlyS");
    harness.add_role_fact(s, t, "R");
    harness.add_role_fact(t, s, "R");
    harness.add_data_fact(s, "p", "1");
    harness.add_data_fact(t, "p", "1");
    harness.add_neq(s, t);
    harness.bind_individual("s", s);

    let mark = harness.mark();
    let base = harness.snapshot();

    harness.merge_store(s, t);
    // The class/role/data collisions were dedup-dropped, the neq collapsed.
    assert_eq!(harness.alive_nodes(), vec![t]);
    harness.undo_to(mark);

    assert!(
        harness.matches(&base),
        "store merge with dedup collisions must restore bucket order and the neq pair: {:?}",
        harness.diff(&base)
    );
}

/// A pending-union split under a checkpoint, undone and re-applied twice: the
/// second application must reproduce the first byte-identically.
#[test]
fn union_split_under_checkpoint_reapplied_twice() {
    let mut harness = Harness::new();
    let node = harness.add_node();
    harness.add_class_fact(node, "U1");

    let checkpoint = harness.mark();
    let base = harness.snapshot();

    let split = |harness: &mut Harness| {
        harness.queue_union(node, "U1");
        let key = harness.pop_union().expect("queued union must pop");
        assert_eq!(key, (node, "U1".to_string()));
        harness.insert_fired("union:U1@n0");
    };

    split(&mut harness);
    let after_first = harness.snapshot();

    harness.undo_to(checkpoint);
    assert!(
        harness.matches(&base),
        "first undo: {:?}",
        harness.diff(&base)
    );

    split(&mut harness);
    assert!(
        harness.matches(&after_first),
        "first re-application diverged: {:?}",
        harness.diff(&after_first)
    );

    harness.undo_to(checkpoint);
    assert!(
        harness.matches(&base),
        "second undo: {:?}",
        harness.diff(&base)
    );

    split(&mut harness);
    assert!(
        harness.matches(&after_first),
        "second re-application diverged: {:?}",
        harness.diff(&after_first)
    );
}

/// E21 mark alignment: `PendingUnionPopped` is recorded **below** the split's
/// mark and the fingerprint **above** it.
///
/// - rewind to the split mark: fingerprint undone, pop kept (no re-split);
/// - rewind past the pop: both undone, the union is re-queued.
#[test]
fn e21_pop_below_mark_fingerprint_above_mark() {
    let mut harness = Harness::new();
    let node = harness.add_node();
    harness.add_class_fact(node, "U1");
    let fingerprint = "union:U1@n0";

    harness.queue_union(node, "U1");
    let after_queue = harness.mark();
    let key = harness.pop_union().expect("queued union must pop");
    let split_mark = harness.mark();
    harness.insert_fired(fingerprint);

    let kinds = harness.trail_kinds();
    let pop_position = kinds
        .iter()
        .rposition(|kind| *kind == "PendingUnionPopped")
        .expect("pop record must be present");
    let fired_position = kinds
        .iter()
        .rposition(|kind| *kind == "FiredInserted")
        .expect("fingerprint record must be present");
    assert!(
        pop_position < split_mark,
        "PendingUnionPopped must sit strictly below the split mark"
    );
    assert!(
        fired_position >= split_mark,
        "FiredInserted must sit at or above the split mark"
    );
    assert_eq!(
        pop_position, after_queue,
        "the pop must be the record immediately after the queue"
    );
    assert_eq!(
        split_mark,
        after_queue + 1,
        "the pop is the only record between the queue and the split mark"
    );

    // Rewind to the split's own mark: the fingerprint disappears, the pop
    // stays applied (`pending_unions` remains empty).
    harness.undo_to(split_mark);
    let mut expected = Harness::new();
    let expected_node = expected.add_node();
    assert_eq!(expected_node, node);
    expected.add_class_fact(node, "U1");
    expected.queue_union(node, "U1");
    expected.pop_union();
    if let Some(diff) = harness.diff(&expected.snapshot()) {
        panic!("rewind to the split mark must keep the pop applied: {diff}");
    }

    // Redo the fingerprint, then rewind past the pop: the record undoes and
    // the union is re-queued.
    harness.insert_fired(fingerprint);
    harness.undo_to(after_queue);
    assert_eq!(
        harness.pop_union(),
        Some(key.clone()),
        "rewinding below the pop must re-queue the union"
    );

    // Full undo/redo cycle: back to empty, replay queue → pop → fingerprint,
    // and compare against a from-scratch replay.
    harness.undo_to(0);
    let pristine = Harness::new();
    if let Some(diff) = harness.diff(&pristine.snapshot()) {
        panic!("full undo must leave a pristine engine: {diff}");
    }

    let replayed_node = harness.add_node();
    assert_eq!(replayed_node, node);
    harness.add_class_fact(node, "U1");
    harness.queue_union(node, "U1");
    assert_eq!(harness.pop_union(), Some(key));
    harness.insert_fired(fingerprint);
    let replay = replay(&[
        Op::AddNode,
        Op::AddClass(node, "U1".to_string()),
        Op::QueueUnion(node, "U1".to_string()),
        Op::PopUnion,
        Op::InsertFired(fingerprint.to_string()),
    ]);
    if let Some(diff) = harness.diff(&replay.snapshot()) {
        panic!("redo after a full undo cycled to a different state: {diff}");
    }
}

// ── 3. anti-vacuity ─────────────────────────────────────────────────────

/// **Intentional corruption.** This test proves the oracle is not vacuous: it
/// mutates state after a mark *without* journaling, and asserts that
///
/// 1. the comparison against the expected snapshot reports divergence, and
/// 2. `undo_to(mark)` cannot repair it (the mutation has no record).
///
/// If this test ever passes only because the oracle misses the field, the
/// property test's green runs mean nothing.
#[test]
fn oracle_detects_unjournaled_corruption() {
    let (mut harness, a, _b) = two_nodes_with_state();
    let mark = harness.mark();
    let expected = harness.snapshot();
    assert!(harness.matches(&expected), "fixture must start identical");

    // Deliberately bypass the trail.
    harness.corrupt_store_class(a, "UNJOURNALED");

    let diff = harness
        .diff(&expected)
        .expect("the oracle must detect an unjournaled store mutation");
    assert!(
        !diff.is_empty(),
        "first-difference report must be informative"
    );

    // No record was written, so the mutation survives the rewind.
    harness.undo_to(mark);
    assert!(
        !harness.matches(&expected),
        "an unjournaled mutation must survive undo_to(mark) — otherwise the \
         anti-vacuity test is not exercising the oracle"
    );

    // Same for a non-store field (the cursor): a blind spot there would let
    // §11.6's split ordering drift unnoticed.
    let mut cursor_only = Harness::new();
    cursor_only.add_node();
    let cursor_expected = cursor_only.snapshot();
    cursor_only.corrupt_bucket_cursor(7);
    assert!(
        cursor_only.diff(&cursor_expected).is_some(),
        "the oracle must compare bucket_cursor"
    );
}

#[test]
fn assert_matches_helper_reports_no_difference_for_identical_states() {
    let harness = Harness::new();
    assert_matches(&harness, &Harness::new(), "empty harnesses");
}

// ── 4. live engine dual-run pin ───────────────────────────────────────────

/// The Phase C dual-run must actually execute on a real backtracking run.
///
/// Fixture: `A ⊑ B1 ⊔ B2 ⊔ B3`, `B1 ⊑ C`, `B1 ⊑ D`, `DisjointClasses(C, D)`,
/// `A(i)` — the first disjunct clashes through the disjointness constraint
/// (it is **not** provably empty, so the E25 filter leaves it in place) and
/// the engine backtracks to an open branch. Deleting the compare block, or
/// compiling it out of a debug build, makes this test red.
#[cfg(debug_assertions)]
#[test]
fn engine_dual_run_compares_on_a_backtracking_fixture() {
    let df = DF::new();
    let a = df.class_ce("http://ex.org/A");
    let b1 = df.class_ce("http://ex.org/B1");
    let b2 = df.class_ce("http://ex.org/B2");
    let b3 = df.class_ce("http://ex.org/B3");
    let c = df.class_ce("http://ex.org/C");
    let d = df.class_ce("http://ex.org/D");
    let i = df.named("http://ex.org/i");
    let mut ontology = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b1.clone(), b2, b3])),
        df.sub_class_of(b1.clone(), c.clone()),
        df.sub_class_of(b1, d.clone()),
        df.disjoint_classes(vec![c, d]),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ontology);

    let (result, checks) =
        dual_run_checks_for_consistency(&ontology).expect("engine run on the fixture");
    assert!(
        matches!(result, HyperResult::Satisfiable(_)),
        "the post-backtrack branch must be satisfiable, got {result:?}"
    );
    assert!(
        checks > 0,
        "dual-run did not run: a fixture that backtracks must produce checks > 0"
    );
    println!("engine dual-run checks: {checks}");
}

// ── 4b. E25 layer 2 — one decision per n-ary union ──────────────────────────

/// E25 layer 2: `A ⊑ B1 ⊔ B2 ⊔ B3` with a **single** individual and an open
/// `B1` must create exactly **one** choice point.
///
/// Before the encoding dedup the union produced two decisions: the guarded
/// explicit disjunctive clause `A(x) → B1(x) ∨ B2(x) ∨ B3(x)` *and* the
/// `(B1 ⊔ B2 ⊔ B3)` label split in `process_pending_unions`. Both fired and
/// the surviving disjunct was applied twice. Now the label split is suppressed
/// because the explicit clause already covers the same operand set, so
/// `debug_choice_points == 1` (was 2). `B1` is open and first, so no backtrack
/// is needed.
#[cfg(debug_assertions)]
#[test]
fn ternary_union_with_open_first_disjunct_creates_one_choice_point() {
    let df = DF::new();
    let a = df.class_ce("http://ex.org/A");
    let b1 = df.class_ce("http://ex.org/B1");
    let b2 = df.class_ce("http://ex.org/B2");
    let b3 = df.class_ce("http://ex.org/B3");
    let i = df.named("http://ex.org/i");
    let mut ontology = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b1, b2, b3])),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ontology);

    let (result, choice_points) =
        choice_points_for_consistency(&ontology).expect("engine run on the fixture");
    assert!(
        matches!(result, HyperResult::Satisfiable(_)),
        "open B1 must be satisfiable, got {result:?}"
    );
    assert_eq!(
        choice_points, 1,
        "A ⊑ B1 ⊔ B2 ⊔ B3 must cost one decision, not two (clause + label split); \
         got {choice_points}"
    );
}

/// Companion pin for the shapes where the label path is the *only* encoding:
/// a **binary** union has no explicit disjunctive clause, so it must still
/// create its one choice point.
#[cfg(debug_assertions)]
#[test]
fn binary_union_still_uses_the_label_path() {
    let df = DF::new();
    let a = df.class_ce("http://ex.org/A");
    let b1 = df.class_ce("http://ex.org/B1");
    let b2 = df.class_ce("http://ex.org/B2");
    let i = df.named("http://ex.org/i");
    let mut ontology = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b1, b2])),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ontology);

    let (result, choice_points) =
        choice_points_for_consistency(&ontology).expect("engine run on the fixture");
    assert!(
        matches!(result, HyperResult::Satisfiable(_)),
        "binary union must be satisfiable, got {result:?}"
    );
    assert_eq!(
        choice_points, 1,
        "a binary union is split only by the label pre-pass; got {choice_points} decisions"
    );
}

/// Companion pin for `ClassAssertion(ObjectUnionOf(C1 C2 C3), a)`: a seeded
/// ground union pseudo-atom has no guarding clause, so the label path must
/// remain and create one decision.
#[cfg(debug_assertions)]
#[test]
fn abox_union_assertion_still_uses_the_label_path() {
    let df = DF::new();
    let c1 = df.class_ce("http://ex.org/C1");
    let c2 = df.class_ce("http://ex.org/C2");
    let c3 = df.class_ce("http://ex.org/C3");
    let a = df.named("http://ex.org/a");
    let mut ontology =
        df.build_ontology(vec![df.class_assertion(df.union_of(vec![c1, c2, c3]), a)]);
    df.auto_declare(&mut ontology);

    let (result, choice_points) =
        choice_points_for_consistency(&ontology).expect("engine run on the fixture");
    assert!(
        matches!(result, HyperResult::Satisfiable(_)),
        "ground union assertion must be satisfiable, got {result:?}"
    );
    assert_eq!(
        choice_points, 1,
        "an ABox union label has no covering clause and must still split; got {choice_points}"
    );
}

/// Soundness pin for the coverage guard: an **unrelated** axiom with the same
/// operand set must not suppress the ABox union label.
///
/// `ClassAssertion(ObjectUnionOf(C1 C2 C3), a)` plus `A ⊑ C1 ⊔ C2 ⊔ C3` and
/// `C1/C2/C3 ⊑ ⊥`, with no `A(a)`: `a` must be in some `Ci`, so the ontology is
/// logically **inconsistent**. The explicit clause is guarded by `A`, which
/// `a` does not carry, so only the seeded label can decide. A pure
/// operand-set match would suppress the label and wrongly answer `Satisfiable`.
#[test]
fn abox_union_label_is_not_suppressed_by_an_unrelated_guarded_clause() {
    let df = DF::new();
    let a_class = df.class_ce("http://ex.org/A");
    let c1 = df.class_ce("http://ex.org/C1");
    let c2 = df.class_ce("http://ex.org/C2");
    let c3 = df.class_ce("http://ex.org/C3");
    let a = df.named("http://ex.org/a");
    let mut axioms = vec![
        df.class_assertion(df.union_of(vec![c1.clone(), c2.clone(), c3.clone()]), a),
        df.sub_class_of(
            a_class,
            df.union_of(vec![c1.clone(), c2.clone(), c3.clone()]),
        ),
    ];
    for c in [c1, c2, c3] {
        axioms.push(df.sub_class_of(c, df.owl_nothing()));
    }
    let mut ontology = df.build_ontology(axioms);
    df.auto_declare(&mut ontology);

    let result = HyperTableauEngine::check_consistency(&ontology).expect("hyper run");
    assert!(
        matches!(result, HyperResult::Unsatisfiable),
        "the ABox union label must still split (all disjuncts empty → inconsistent), got {}",
        verdict_label(&result)
    );
}

/// E25 backjumping baseline: the `DisjointClasses`-derived conflict case.
///
/// `A ⊑ B1 ⊔ B2 ⊔ B3`, `B1 ⊑ C`, `B1 ⊑ D`, `DisjointClasses(C, D)`, `A(i)`:
/// `B1` is not provably empty (the emptiness needs the GCI/disjointness
/// inference), so no E25 filter applies. Selecting `B1` derives `C(i)` and
/// `D(i)`, which clashes, and the engine **must backtrack chronologically** to
/// `B2`. This is the baseline the deferred backjumping half of E25 has to
/// improve: the run is satisfiable and the dual-run counter observes the
/// backtrack.
#[cfg(debug_assertions)]
#[test]
fn disjoint_classes_conflict_still_backtracks_chronologically() {
    let df = DF::new();
    let a = df.class_ce("http://ex.org/A");
    let b1 = df.class_ce("http://ex.org/B1");
    let b2 = df.class_ce("http://ex.org/B2");
    let b3 = df.class_ce("http://ex.org/B3");
    let c = df.class_ce("http://ex.org/C");
    let d = df.class_ce("http://ex.org/D");
    let i = df.named("http://ex.org/i");
    let mut ontology = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b1.clone(), b2, b3])),
        df.sub_class_of(b1.clone(), c.clone()),
        df.sub_class_of(b1, d.clone()),
        df.disjoint_classes(vec![c, d]),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ontology);

    let (result, checks) =
        dual_run_checks_for_consistency(&ontology).expect("engine run on the fixture");
    assert!(
        matches!(result, HyperResult::Satisfiable(_)),
        "the post-backtrack branch must be satisfiable, got {result:?}"
    );
    assert!(
        checks > 0,
        "the DisjointClasses-derived conflict must still cost a chronological backtrack \
         (baseline for backjumping); checks == 0 means the conflict was pruned"
    );

    let (result, choice_points) =
        choice_points_for_consistency(&ontology).expect("engine run on the fixture");
    assert!(matches!(result, HyperResult::Satisfiable(_)));
    assert_eq!(
        choice_points, 1,
        "the union itself is one decision even when its first branch later clashes; got \
         {choice_points}"
    );
}

/// E25 Phase 3 — multi-point `DisjointClasses` conflict backjumps to the
/// culprit decision instead of walking every newer choice point.
///
/// `N` independent ternary unions `Aj ⊑ Xj ⊔ Yj ⊔ Zj`, every `Xj ⊑ C`, every
/// `Xj ⊑ D`, `DisjointClasses(C, D)`, `Aj(ij)`. All first disjuncts are applied
/// by the union pre-pass before the constraint sweep, so the clash premises
/// (`C`, `D` on one individual) trace only to **that** individual's decision.
/// The culprit is below the top point, so the resolver must perform a
/// non-chronological jump (one `undo_to(culprit.mark)`), not pop one point per
/// alternative.
#[cfg(debug_assertions)]
#[test]
fn multi_point_gci_conflict_backjumps_to_the_culprit() {
    const N: usize = 8;
    let df = DF::new();
    let c = df.class_ce(ex("C"));
    let d = df.class_ce(ex("D"));
    let mut total_backjumps = 0u64;
    let mut max_checks = 0u64;
    for clash_index in 0..N {
        let mut axioms = vec![df.disjoint_classes(vec![c.clone(), d.clone()])];
        for index in 0..N {
            let a = df.class_ce(ex(&format!("A{index}")));
            let x = df.class_ce(ex(&format!("X{index}")));
            let y = df.class_ce(ex(&format!("Y{index}")));
            let z = df.class_ce(ex(&format!("Z{index}")));
            let i = df.named(ex(&format!("i{index}")));
            axioms.push(df.sub_class_of(a.clone(), df.union_of(vec![x.clone(), y, z])));
            if index == clash_index {
                // Only this decision's chosen disjunct derives the disjoint
                // labels, so the clash's cone is exactly that decision.
                axioms.push(df.sub_class_of(x.clone(), c.clone()));
                axioms.push(df.sub_class_of(x, d.clone()));
            }
            axioms.push(df.class_assertion(a, i));
        }
        let mut ontology = df.build_ontology(axioms);
        df.auto_declare(&mut ontology);

        let probe = provenance_probe(&ontology).expect("engine run under the probe");
        println!(
            "[E25 backjump N={N} clash={clash_index}] verdict={} checks={} backjumps={} conflicts={} stale={}",
            verdict_label(&probe.result),
            probe.dual_run_checks,
            probe.backjumps,
            probe.conflicts_collected,
            probe.stale_provenance
        );
        assert!(
            matches!(probe.result, HyperResult::Satisfiable(_)),
            "every union has a non-clashing disjunct, so the ontology is satisfiable; got {:?}",
            probe.result
        );
        assert_eq!(probe.stale_provenance, 0, "I-BJ3 after a non-top jump");
        assert!(
            probe.dual_run_checks <= 4 * N as u64,
            "backjumping must keep the re-apply budget linear (≤4N); got {} comparisons",
            probe.dual_run_checks
        );
        total_backjumps += probe.backjumps;
        max_checks = max_checks.max(probe.dual_run_checks);
    }
    assert!(
        total_backjumps >= 1,
        "at least one clash ordering has its culprit below the top point, so a \
         non-chronological jump must occur (chronological baseline: 0)"
    );
    println!("[E25 backjump summary] total_backjumps={total_backjumps} max_checks={max_checks}");
}

/// E25 Phase 3 — a provably seed-level clash while a decision is open is decided
/// **immediately unsatisfiable**: no alternative of any decision can remove it.
///
/// The ABox union assertion `ObjectUnionOf(B1 B2)(i)` seeds the split queue, so
/// the union pre-pass opens one decision before the first clause sweep. The
/// seeded `C(i)`, `D(i)` and `DisjointClasses(C, D)` then clash with a
/// provenance-free (seed-level) conflict set. Chronologically the engine walks
/// back into the union decision and re-derives the clash; after Phase 3 the
/// dual-run count must be exactly `0`.
#[cfg(debug_assertions)]
#[test]
fn seed_level_conflict_is_immediately_unsatisfiable() {
    let df = DF::new();
    let b1 = df.class_ce(ex("B1"));
    let b2 = df.class_ce(ex("B2"));
    let c = df.class_ce(ex("C"));
    let d = df.class_ce(ex("D"));
    let i = df.named(ex("i"));
    let mut ontology = df.build_ontology(vec![
        df.class_assertion(df.union_of(vec![b1, b2]), i.clone()),
        df.class_assertion(c.clone(), i.clone()),
        df.class_assertion(d.clone(), i.clone()),
        df.disjoint_classes(vec![c, d]),
    ]);
    df.auto_declare(&mut ontology);

    let probe = provenance_probe(&ontology).expect("engine run under the probe");
    println!(
        "[E25 seed-level] verdict={} checks={} choice_points={}",
        verdict_label(&probe.result),
        probe.dual_run_checks,
        choice_points_for_consistency(&ontology)
            .expect("choice-point probe")
            .1
    );
    assert!(
        matches!(probe.result, HyperResult::Unsatisfiable),
        "the seeded disjointness clash is unavoidable; got {:?}",
        probe.result
    );
    assert_eq!(
        probe.dual_run_checks, 0,
        "a seed-level conflict must not backtrack (checks must be 0)"
    );
    let (_, choice_points) = choice_points_for_consistency(&ontology).expect("choice-point probe");
    assert!(
        choice_points >= 1,
        "the fixture must have a decision open when the seed-level clash fires"
    );
}

/// E25 Phase-2 pin: per-fact provenance is plumbed through a real backtracking
/// run without moving the verdict, and no live fact's provenance names a
/// closed decision (I-BJ3).
///
/// The engine asserts I-BJ3 internally after **every** backtrack; this fixture
/// additionally pins that the code path really ran (`dual_run_checks > 0`) and
/// that a conflict set was collected at the clash. Its culprit is the top
/// point, so Phase 3 must still take the **chronological** path
/// (`backjumps == 0`) — the compatibility pin.
#[cfg(debug_assertions)]
#[test]
fn provenance_stays_open_across_a_backtracking_run() {
    let df = DF::new();
    let a = df.class_ce("http://ex.org/A");
    let b1 = df.class_ce("http://ex.org/B1");
    let b2 = df.class_ce("http://ex.org/B2");
    let b3 = df.class_ce("http://ex.org/B3");
    let c = df.class_ce("http://ex.org/C");
    let d = df.class_ce("http://ex.org/D");
    let i = df.named("http://ex.org/i");
    let mut ontology = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b1.clone(), b2, b3])),
        df.sub_class_of(b1.clone(), c.clone()),
        df.sub_class_of(b1, d.clone()),
        df.disjoint_classes(vec![c, d]),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ontology);

    let probe = provenance_probe(&ontology).expect("engine run under the probe");
    assert!(
        matches!(probe.result, HyperResult::Satisfiable(_)),
        "provenance must not move the verdict, got {:?}",
        probe.result
    );
    assert!(
        probe.dual_run_checks > 0,
        "the fixture must perform a real chronological backtrack"
    );
    assert!(
        probe.conflicts_collected > 0,
        "the DisjointClasses clash must collect a conflict set"
    );
    assert_eq!(
        probe.stale_provenance, 0,
        "I-BJ3: every live fact's provenance must name an open decision"
    );
    assert_eq!(
        probe.backjumps, 0,
        "the culprit is the top point, so the jump must degrade to the \
         byte-identical chronological backtrack"
    );
}

///
/// `A ⊑ B ⊔ E`, `B ⊑ ≤1 R.⊤`, `R(a,x)`, `R(a,y)`, `C1(x)`, `C2(y)`,
/// `DisjointClasses(C1, C2)`, `A(a)`:
///
/// * the `B` branch has exactly two `R`-successors and the fixpoint `≤1 R.⊤`
///   merges them (`card-merge:` fingerprint, single alternative, no
///   `BranchPoint`);
/// * the merged node carries both `C1` and `C2`, so the disjointness constraint
///   fires and the `B` branch genuinely fails;
/// * backtracking re-enters `A ⊑ B ⊔ E` and takes `E`, where `x` and `y` stay
///   distinct and consistent.
///
/// The dual-run comparison after the rewind proves the merge (and every label
/// it copied) was undone exactly; `choice_points == 1` proves the equality
/// choice did not add a stored decision.
#[cfg(debug_assertions)]
#[test]
fn card_merge_choice_is_undone_on_backtrack() {
    let df = DF::new();
    let a = df.class_ce(ex("A"));
    let b = df.class_ce(ex("B"));
    let e = df.class_ce(ex("E"));
    let c1 = df.class_ce(ex("C1"));
    let c2 = df.class_ce(ex("C2"));
    let r = df.obj_prop(ex("R"));
    let i = df.named(ex("i"));
    let x = df.named(ex("x"));
    let y = df.named(ex("y"));
    let mut ontology = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b.clone(), e])),
        df.sub_class_of(b.clone(), df.max_cardinality(1, r.clone(), df.owl_thing())),
        df.object_property_assertion(r.clone(), i.clone(), x.clone()),
        df.object_property_assertion(r.clone(), i.clone(), y.clone()),
        df.class_assertion(c1.clone(), x.clone()),
        df.class_assertion(c2.clone(), y.clone()),
        df.disjoint_classes(vec![c1.clone(), c2.clone()]),
        df.class_assertion(a.clone(), i.clone()),
    ]);
    df.auto_declare(&mut ontology);

    let (result, checks) =
        dual_run_checks_for_consistency(&ontology).expect("engine run on the fixture");
    println!(
        "[card_merge_undo] result={} dual_run_checks={checks}",
        verdict_label(&result)
    );
    assert!(
        matches!(result, HyperResult::Satisfiable(_)),
        "the second ⊔ alternative must succeed after the merge-induced clash, got {}",
        verdict_label(&result)
    );
    assert!(
        checks > 0,
        "the B branch must backtrack after the merge (dual-run would be vacuous otherwise)"
    );

    let (result, choice_points) =
        choice_points_for_consistency(&ontology).expect("engine run on the fixture");
    assert!(matches!(result, HyperResult::Satisfiable(_)));
    assert_eq!(
        choice_points, 1,
        "only the ⊔ is a stored decision — the equality merge is a committed, \
         journaled single alternative; got {choice_points} choice points"
    );

    // Non-vacuity: the same `B` branch with no `⊔` escape hatch must be
    // inconsistent. That verdict is only reachable through the `≤1` merge (the
    // two successors have no `neq` pair, so without the merge the cardinality
    // check would decline `Unknown`), proving this fixture really exercised
    // `card-merge:` and not an unrelated clash.
    let mut only_b = df.build_ontology(vec![
        df.sub_class_of(a.clone(), b.clone()),
        df.sub_class_of(b, df.max_cardinality(1, r.clone(), df.owl_thing())),
        df.object_property_assertion(r.clone(), i.clone(), x),
        df.object_property_assertion(r, i.clone(), y),
        df.class_assertion(c1.clone(), df.named(ex("x"))),
        df.class_assertion(c2.clone(), df.named(ex("y"))),
        df.disjoint_classes(vec![c1, c2]),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut only_b);
    let verdict = HyperTableauEngine::check_consistency(&only_b).expect("hyper run");
    println!(
        "[card_merge_undo] only-B control={}",
        verdict_label(&verdict)
    );
    assert!(
        matches!(verdict, HyperResult::Unsatisfiable),
        "the isolated ≤1 branch must be inconsistent after the merge; got {}",
        verdict_label(&verdict)
    );
}

// ── 5. rollback stress fixtures (E24 Phase D) ───────────────────────────────
//
// Every fixture runs the **live** `HyperTableauEngine` (not the `Harness`
// bridge), so the trail drives real `push_branch`/`backtrack` traffic. Run
// them with `OXIDOWL_TRAIL_PEAK=1 -- --nocapture`: the engine's `Drop` prints
// the journal high-water mark and the dual-run comparison count for each run.

const EX: &str = "http://ex.org/";

fn ex(local: &str) -> String {
    format!("{EX}{local}")
}

/// Run the live engine once; returns `(verdict, wall-clock)` for that run.
/// The engine is consumed by `check_consistency`, so its `Drop` (the
/// `OXIDOWL_TRAIL_PEAK` print) fires inside this call.
fn run_timed(ontology: &Ontology) -> (HyperResult, Duration) {
    let started = Instant::now();
    let result = HyperTableauEngine::check_consistency(ontology).expect("hyper run");
    (result, started.elapsed())
}

fn verdict_label(result: &HyperResult) -> String {
    match result {
        HyperResult::Satisfiable(_) => "Satisfiable".to_string(),
        HyperResult::Unsatisfiable => "Unsatisfiable".to_string(),
        HyperResult::Unknown(reason) => format!("Unknown({reason})"),
    }
}

fn assert_satisfiable(result: &HyperResult, label: &str) {
    assert!(
        matches!(result, HyperResult::Satisfiable(_)),
        "{label}: expected Satisfiable, got {}",
        verdict_label(result)
    );
}

/// `A ⊑ B1 ⊔ B2 ⊔ B3`, `B1 ⊑ ⊥`, `n` individuals all in the **same** `A`.
/// E25 filters the provably empty `B1` from both encodings, so the shape is
/// now linear; the pre-E25 backtracking wall is gone.
fn shared_class_choice_point_ontology(n: usize) -> Ontology {
    let df = DF::new();
    let a = df.class_ce(ex("A"));
    let b1 = df.class_ce(ex("B1"));
    let b2 = df.class_ce(ex("B2"));
    let b3 = df.class_ce(ex("B3"));
    let mut axioms = vec![
        df.sub_class_of(
            a.clone(),
            df.union_of(vec![b1.clone(), b2.clone(), b3.clone()]),
        ),
        df.sub_class_of(b1, df.owl_nothing()),
    ];
    for index in 0..n {
        axioms.push(df.class_assertion(a.clone(), df.named(ex(&format!("i{index}")))));
    }
    let mut ontology = df.build_ontology(axioms);
    df.auto_declare(&mut ontology);
    ontology
}

/// `A ⊑ B1 ⊔ B2 ⊔ B3` with **all three** disjuncts `⊑ owl:Nothing`, `n`
/// individuals in the shared `A`. E25 filters every disjunct, so the
/// zero-survivor clash fires immediately without creating a branch point.
fn shared_all_empty_choice_point_ontology(n: usize) -> Ontology {
    let df = DF::new();
    let a = df.class_ce(ex("A"));
    let b1 = df.class_ce(ex("B1"));
    let b2 = df.class_ce(ex("B2"));
    let b3 = df.class_ce(ex("B3"));
    let mut axioms = vec![
        df.sub_class_of(
            a.clone(),
            df.union_of(vec![b1.clone(), b2.clone(), b3.clone()]),
        ),
        df.sub_class_of(b1, df.owl_nothing()),
        df.sub_class_of(b2, df.owl_nothing()),
        df.sub_class_of(b3, df.owl_nothing()),
    ];
    for index in 0..n {
        axioms.push(df.class_assertion(a.clone(), df.named(ex(&format!("i{index}")))));
    }
    let mut ontology = df.build_ontology(axioms);
    df.auto_declare(&mut ontology);
    ontology
}

/// Same choice-point demand, but each individual gets its **own** class `An`
/// with `An ⊑ B1 ⊔ B2 ⊔ B3`, so the demand comes from `n` distinct
/// disjunctive clauses instead of one clause re-firing `n` times. E25 filters
/// the empty `B1`, so this shape also runs without backtracking.
fn per_class_choice_point_ontology(n: usize) -> Ontology {
    let df = DF::new();
    let b1 = df.class_ce(ex("B1"));
    let b2 = df.class_ce(ex("B2"));
    let b3 = df.class_ce(ex("B3"));
    let mut axioms = vec![df.sub_class_of(b1.clone(), df.owl_nothing())];
    for index in 0..n {
        let a_n = df.class_ce(ex(&format!("A{index}")));
        axioms.push(df.sub_class_of(
            a_n.clone(),
            df.union_of(vec![b1.clone(), b2.clone(), b3.clone()]),
        ));
        axioms.push(df.class_assertion(a_n, df.named(ex(&format!("i{index}")))));
    }
    let mut ontology = df.build_ontology(axioms);
    df.auto_declare(&mut ontology);
    ontology
}

/// 20 choice points, one per individual, from 20 distinct disjunctive
/// clauses. `B1 ⊑ ⊥` makes the first disjunct provably empty, so E25 filters
/// it out and the engine applies `B2` directly: no clash, no backtrack, and
/// the run decides far inside the budget.
///
/// Before E25 this shape hit the combinatorial wall (~2.4× per individual,
/// `Unknown(timeout)` at N ≥ 12). The debug dual-run comparison count must
/// stay well under 2000 at N = 20; a regression that reintroduces the
/// backtracking cross-product blows it up by orders of magnitude. (The name
/// is retained from the pre-E25 wall; the fixture no longer hits it.)
#[test]
fn twenty_distinct_choice_points_hit_the_scaling_wall() {
    let ontology = per_class_choice_point_ontology(20);
    let (result, elapsed) = run_timed(&ontology);
    assert_satisfiable(&result, "20 distinct-clause choice points");

    #[cfg(debug_assertions)]
    {
        let (result, checks) =
            dual_run_checks_for_consistency(&ontology).expect("hyper run under the test bridge");
        assert_satisfiable(
            &result,
            "20 distinct-clause choice points (instrumented run)",
        );
        assert!(
            checks < 2000,
            "dual-run comparisons exploded ({checks}); the E25 filter should remove the \
             B1 clash and keep this shape off the exponential wall"
        );
        println!("[20 distinct clauses] dual-run checks {checks}");
    }

    println!(
        "[20 choice points, distinct clauses] {} in {elapsed:?}",
        verdict_label(&result)
    );
}

/// Active "many choice points" gate: 8 distinct disjunctive clauses whose
/// first alternative (`B1 ⊑ ⊥`) is provably empty. E25 filters `B1`, so the
/// engine applies `B2` directly and the run decides with no backtracking;
/// `choice_point_scaling_probe` records the curve. (The name is retained from
/// the pre-E25 behaviour.)
#[test]
fn eight_distinct_choice_points_backtrack_and_decide() {
    let ontology = per_class_choice_point_ontology(8);
    let (result, elapsed) = run_timed(&ontology);
    assert_satisfiable(&result, "8 distinct-clause choice points");
    println!(
        "[8 choice points, distinct clauses] {} in {elapsed:?}",
        verdict_label(&result)
    );
}

/// `A ⊑ B1 ⊔ B2 ⊔ B3`, `B1 ⊑ ⊥` and 20 individuals in `A`. `B1` is provably
/// empty, so E25 filters it from **both** encodings (the explicit disjunctive
/// clause and the union label) and every individual takes `B2` directly.
///
/// Before E25 this was the worst shape: the clause re-fired as the store grew,
/// the backtrack count exploded ~9× per individual (4 → 40 → 364 → 3280 →
/// 22911 dual-run comparisons for N = 1…5) and the run hit the 60 s budget
/// with `Unknown(timeout …)`. The debug dual-run comparison count must now
/// stay under 2000 at N = 20. (The name is retained from the pre-E25 wall; the
/// engine now backtracks zero times on this shape.)
#[test]
fn twenty_choice_points_backtrack_once_per_individual() {
    let ontology = shared_class_choice_point_ontology(20);

    let (result, elapsed) = run_timed(&ontology);
    assert_satisfiable(&result, "20 choice points");

    #[cfg(debug_assertions)]
    {
        let (result, checks) =
            dual_run_checks_for_consistency(&ontology).expect("hyper run under the test bridge");
        assert_satisfiable(&result, "20 choice points (instrumented run)");
        assert!(
            checks < 2000,
            "dual-run comparisons exploded ({checks}); the E25 filter should remove the \
             B1 clash and keep this shape linear"
        );
        println!("[20 shared-class clauses] dual-run checks {checks}");
    }

    println!(
        "[20 choice points] {} in {elapsed:?}",
        verdict_label(&result)
    );
}

/// Merge **inside** an open choice point, then fail that branch:
/// `A ⊑ B1 ⊔ B2`, `B1 ⊑ ∃R.C`, `FunctionalObjectProperty(R)`, `R(i,j)`,
/// `D(j)` and `DisjointClasses(C, D)`.
///
/// Branch `B1` introduces a witness `w` with `R(i,w)` and `C(w)`; the
/// functional equality clause `R(x,y₁) ∧ R(x,y₂) → [y₁ == y₂]` then merges
/// `w ≡ j` **inside the branch**, and the merged node holds both `C` and `D`,
/// so the disjointness constraint clashes. The engine must undo that merge
/// when it backtracks to `B2` (the `StoreMergeUndo` / `merge_nodes_trail`
/// hazard of design §11.3).
#[test]
fn merge_forced_inside_a_choice_point_is_undone_by_backtrack() {
    let df = DF::new();
    let a = df.class_ce(ex("A"));
    let b1 = df.class_ce(ex("B1"));
    let b2 = df.class_ce(ex("B2"));
    let c = df.class_ce(ex("C"));
    let d = df.class_ce(ex("D"));
    let r = df.obj_prop(ex("R"));
    let i = df.named(ex("i"));
    let j = df.named(ex("j"));
    let mut ontology = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b1.clone(), b2.clone()])),
        df.sub_class_of(b1, df.some_values_from(r.clone(), c.clone())),
        df.functional_object_property(r.clone()),
        df.disjoint_classes(vec![c.clone(), d.clone()]),
        df.object_property_assertion(r.clone(), i.clone(), j.clone()),
        df.class_assertion(d, j),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ontology);

    let (result, elapsed) = run_timed(&ontology);
    // If the engine declines the shape (functional equality / witness merge),
    // the assertion below prints the `Unknown` reason instead of guessing.
    assert_satisfiable(&result, "merge under a choice point");
    println!(
        "[merge under choice point] {} in {elapsed:?}",
        verdict_label(&result)
    );
}

/// Three chained disjunctive clauses: `A ⊑ B1 ⊔ B2`, `B1 ⊑ C1 ⊔ C2`,
/// `C1 ⊑ D1 ⊔ D2` with `D1`, `D2` and `C2` all `⊑ ⊥`. The first alternative
/// of every level clashes, so backtracking must unwind **three** nested
/// choice points before `B2` closes the run `Satisfiable`.
#[test]
fn three_nested_choice_points_unwind_in_order() {
    let df = DF::new();
    let a = df.class_ce(ex("A"));
    let b1 = df.class_ce(ex("B1"));
    let b2 = df.class_ce(ex("B2"));
    let c1 = df.class_ce(ex("C1"));
    let c2 = df.class_ce(ex("C2"));
    let d1 = df.class_ce(ex("D1"));
    let d2 = df.class_ce(ex("D2"));
    let i = df.named(ex("i"));
    let mut ontology = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b1.clone(), b2.clone()])),
        df.sub_class_of(b1.clone(), df.union_of(vec![c1.clone(), c2.clone()])),
        df.sub_class_of(c1, df.union_of(vec![d1.clone(), d2.clone()])),
        df.sub_class_of(d1, df.owl_nothing()),
        df.sub_class_of(d2, df.owl_nothing()),
        df.sub_class_of(c2, df.owl_nothing()),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ontology);

    let (result, elapsed) = run_timed(&ontology);
    assert_satisfiable(&result, "three nested choice points");
    println!(
        "[three nested choice points] {} in {elapsed:?}",
        verdict_label(&result)
    );
}

/// Scaling probe for the "many choice points" fixtures — run it explicitly:
/// `OXIDOWL_TRAIL_PEAK=1 cargo test --test hypertableau_trail_property_tests \
///  choice_point_scaling_probe -- --ignored --nocapture`.
///
/// Two shapes, each `N` choice points whose first alternative (`B1`) is
/// provably empty and therefore E25-filtered:
///
/// * `shared`  — one `A ⊑ B1 ⊔ B2 ⊔ B3` with `N` individuals in `A`;
/// * `distinct` — `N` classes `An ⊑ B1 ⊔ B2 ⊔ B3`, one individual each.
///
/// Every round runs the live engine under a 3 s wall-clock budget and prints
/// verdict + elapsed. Run with `OXIDOWL_TRAIL_PEAK=1 --nocapture` to also see
/// the journal high-water mark and dual-run comparison count per N. Before
/// E25 the curve was combinatorial (shared: 4 → 40 → 364 → 3280 → 22911
/// comparisons for N = 1…5, then timeout); the backtracking wall is gone and
/// dual-run comparisons are now 0 because nothing clashes.
#[test]
#[ignore = "scaling probe: up to ~60 s of wall clock, run explicitly"]
fn choice_point_scaling_probe() {
    let shapes: [(&str, fn(usize) -> Ontology); 2] = [
        ("shared", shared_class_choice_point_ontology),
        ("distinct", per_class_choice_point_ontology),
    ];
    for (shape, build) in shapes {
        for individuals in [1usize, 2, 3, 4, 5, 6, 8, 12, 20] {
            let ontology = build(individuals);
            let config = HyperConfig {
                timeout: Some(Duration::from_secs(3)),
                ..HyperConfig::default()
            };
            let started = Instant::now();
            let result =
                HyperTableauEngine::check_consistency_with(&ontology, config).expect("hyper run");
            println!(
                "[scaling {shape} N={individuals:2}] {} in {:?}",
                verdict_label(&result),
                started.elapsed()
            );
        }
    }
}

// ── 6. E25 unsatisfiable-disjunct filtering ────────────────────────────────
//
// These fixtures pin the first, deliberately narrow E25 layer: a disjunct
// that is a **bare named class provably equivalent to `owl:Nothing`** is
// discarded before a choice point is created. The filter must be sound
// (never discard a satisfiable branch) and conservative (only the direct
// named-superclass closure of `owl:Nothing`).

/// `A ⊑ B1 ⊔ B2`, `B1 ⊑ ⊥`, `A(i)`: the only viable disjunct is `B2`, so the
/// engine must decide `Satisfiable` **without ever selecting `B1`**.
///
/// In debug builds `dual_run_checks` counts backtracks. With the filter there
/// is none (a single alternative is applied directly, no choice point). If
/// `B1` were still offered first it would clash and force a backtrack, so
/// `checks == 0` is a cheap witness that `B1` was never chosen.
#[test]
fn provably_empty_disjunct_is_filtered_without_a_choice_point() {
    let df = DF::new();
    let a = df.class_ce(ex("A"));
    let b1 = df.class_ce(ex("B1"));
    let b2 = df.class_ce(ex("B2"));
    let i = df.named(ex("i"));
    let mut ontology = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b1.clone(), b2])),
        df.sub_class_of(b1, df.owl_nothing()),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ontology);

    let (result, elapsed) = run_timed(&ontology);
    assert_satisfiable(&result, "direct unsat disjunct");

    #[cfg(debug_assertions)]
    {
        let (result, checks) =
            dual_run_checks_for_consistency(&ontology).expect("hyper run under the test bridge");
        assert_satisfiable(&result, "direct unsat disjunct (instrumented run)");
        assert_eq!(
            checks, 0,
            "B1 must be filtered before branching: any selected B1 clashes and \
             forces a backtrack (checks > 0)"
        );
    }

    println!(
        "[E25 direct unsat disjunct] {} in {elapsed:?}",
        verdict_label(&result)
    );
}

/// Same shape, but `B1` is empty only through a named chain
/// (`B1 ⊑ D`, `D ⊑ ⊥`). The fixpoint over named-superclass edges must still
/// include `B1`.
#[test]
fn indirectly_provably_empty_disjunct_is_filtered_through_named_chain() {
    let df = DF::new();
    let a = df.class_ce(ex("A"));
    let b1 = df.class_ce(ex("B1"));
    let b2 = df.class_ce(ex("B2"));
    let d = df.class_ce(ex("D"));
    let i = df.named(ex("i"));
    let mut ontology = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b1.clone(), b2])),
        df.sub_class_of(b1, d.clone()),
        df.sub_class_of(d, df.owl_nothing()),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ontology);

    let (result, elapsed) = run_timed(&ontology);
    assert_satisfiable(&result, "indirect unsat disjunct");

    #[cfg(debug_assertions)]
    {
        let (result, checks) =
            dual_run_checks_for_consistency(&ontology).expect("hyper run under the test bridge");
        assert_satisfiable(&result, "indirect unsat disjunct (instrumented run)");
        assert_eq!(
            checks, 0,
            "B1 ⊑ D ⊑ ⊥ must be filtered through the named-superclass closure"
        );
    }

    println!(
        "[E25 indirect unsat disjunct] {} in {elapsed:?}",
        verdict_label(&result)
    );
}

/// `B1 ⊓ E ⊑ ⊥` does **not** make `B1` empty: emptiness needs the GCI and a
/// second conjunct. The filter must leave `B1` alone, so with `E(i)` present
/// choosing `B1` clashes and the engine must backtrack to `B2` — the verdict
/// stays `Satisfiable`, and debug builds must observe a backtrack.
#[test]
fn gci_only_unsat_class_is_not_filtered() {
    let df = DF::new();
    let a = df.class_ce(ex("A"));
    let b1 = df.class_ce(ex("B1"));
    let b2 = df.class_ce(ex("B2"));
    let e = df.class_ce(ex("E"));
    let i = df.named(ex("i"));
    let mut ontology = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b1.clone(), b2])),
        df.sub_class_of(df.intersection_of(vec![b1, e.clone()]), df.owl_nothing()),
        df.class_assertion(a, i.clone()),
        df.class_assertion(e, i),
    ]);
    df.auto_declare(&mut ontology);

    let (result, elapsed) = run_timed(&ontology);
    assert_satisfiable(&result, "GCI-only unsat class");

    #[cfg(debug_assertions)]
    {
        let (result, checks) =
            dual_run_checks_for_consistency(&ontology).expect("hyper run under the test bridge");
        assert_satisfiable(&result, "GCI-only unsat class (instrumented run)");
        assert!(
            checks > 0,
            "B1 ⊓ E ⊑ ⊥ must not filter B1: selecting it has to clash and backtrack"
        );
    }

    println!(
        "[E25 GCI-only unsat class] {} in {elapsed:?}",
        verdict_label(&result)
    );
}

/// A disjunction whose **every** disjunct is provably empty is false, so the
/// activation itself is a real clash: `A(i)` with `A ⊑ B1 ⊔ B2` and
/// `B1, B2 ⊑ ⊥` must decide `Unsatisfiable` (not `Unknown`).
#[test]
fn all_disjuncts_provably_empty_clashes() {
    let df = DF::new();
    let a = df.class_ce(ex("A"));
    let b1 = df.class_ce(ex("B1"));
    let b2 = df.class_ce(ex("B2"));
    let b3 = df.class_ce(ex("B3"));
    let i = df.named(ex("i"));

    // Binary union (split by the union-label pre-pass) and the n-ary union
    // (which also carries an explicit disjunctive clause) both exercise a
    // zero-remaining-alternative path.
    for (label, alternatives, union) in [
        (
            "binary",
            vec![b1.clone(), b2.clone()],
            df.union_of(vec![b1.clone(), b2.clone()]),
        ),
        (
            "ternary",
            vec![b1.clone(), b2.clone(), b3.clone()],
            df.union_of(vec![b1.clone(), b2.clone(), b3.clone()]),
        ),
    ] {
        let mut ontology = df.build_ontology(vec![
            df.sub_class_of(a.clone(), union),
            df.sub_class_of(alternatives[0].clone(), df.owl_nothing()),
            df.sub_class_of(alternatives[1].clone(), df.owl_nothing()),
        ]);
        // For the ternary case, close the third disjunct too.
        if alternatives.len() == 3 {
            ontology.add_axiom(df.sub_class_of(alternatives[2].clone(), df.owl_nothing()));
        }
        ontology.add_axiom(df.class_assertion(a.clone(), i.clone()));
        df.auto_declare(&mut ontology);

        let (result, elapsed) = run_timed(&ontology);
        assert!(
            matches!(result, HyperResult::Unsatisfiable),
            "{label} all-empty disjunction: expected Unsatisfiable, got {}",
            verdict_label(&result)
        );
        println!(
            "[E25 all-empty {label} union] {} in {elapsed:?}",
            verdict_label(&result)
        );
    }
}

/// E25 medium-N pin: 20 individuals share `A ⊑ B1 ⊔ B2 ⊔ B3` where **every**
/// disjunct is `⊑ owl:Nothing`. Filtering leaves zero alternatives, so the
/// zero-survivor clash must decide `Unsatisfiable` at scale, with no branch
/// point and therefore no backtracking (`debug_dual_run_checks == 0`).
///
/// This pins the `Unknown(timeout)` → `Unsatisfiable` transition at medium N;
/// `all_disjuncts_provably_empty_clashes` only covers N = 1.
#[test]
fn twenty_shared_all_empty_disjuncts_clash_without_branching() {
    let ontology = shared_all_empty_choice_point_ontology(20);
    let config = HyperConfig {
        timeout: Some(Duration::from_secs(3)),
        ..HyperConfig::default()
    };
    let started = Instant::now();
    let result = HyperTableauEngine::check_consistency_with(&ontology, config).expect("hyper run");
    let elapsed = started.elapsed();

    assert!(
        matches!(result, HyperResult::Unsatisfiable),
        "20 shared all-empty disjuncts: expected Unsatisfiable, got {}",
        verdict_label(&result)
    );
    assert!(
        elapsed < Duration::from_secs(3),
        "the zero-survivor clash must decide well inside the 3 s budget, took {elapsed:?}"
    );

    #[cfg(debug_assertions)]
    {
        let (result, checks) =
            dual_run_checks_for_consistency(&ontology).expect("hyper run under the test bridge");
        assert!(
            matches!(result, HyperResult::Unsatisfiable),
            "20 shared all-empty disjuncts (instrumented run): expected Unsatisfiable, got {}",
            verdict_label(&result)
        );
        assert_eq!(
            checks, 0,
            "the zero-survivor clash must fire without branching: any selected \
             disjunct would clash and force a backtrack (checks > 0)"
        );
        println!("[E25 20 shared all-empty disjuncts] dual-run checks {checks}");
    }

    println!(
        "[E25 20 shared all-empty disjuncts] {} in {elapsed:?}",
        verdict_label(&result)
    );
}

/// 50 identical consistency checks over a 6-choice-point ontology (E25
/// filters the empty `B1`, so each round takes the viable disjunct directly):
/// every run must answer `Satisfiable`, and the second half must not be systematically
/// slower than the first (a growing trail / leaked global state would show up
/// here). The 3× tolerance absorbs debug-build noise (allocation, page cache,
/// other load); a real leak grows monotonically and by far more than that.
#[test]
fn fifty_repeated_checks_keep_verdicts_and_timing_flat() {
    let ontology = per_class_choice_point_ontology(6);

    const ROUNDS: usize = 50;
    let mut durations: Vec<Duration> = Vec::with_capacity(ROUNDS);
    for round in 0..ROUNDS {
        let (result, elapsed) = run_timed(&ontology);
        assert!(
            matches!(result, HyperResult::Satisfiable(_)),
            "round {round}: identical run no longer decided Satisfiable: {}",
            verdict_label(&result)
        );
        durations.push(elapsed);
    }

    let quarter = ROUNDS / 4;
    let mean = |slice: &[Duration]| slice.iter().sum::<Duration>().div_f64(slice.len() as f64);
    let first_mean = mean(&durations[..quarter]);
    let last_mean = mean(&durations[ROUNDS - quarter..]);
    let slowest = durations.iter().max().copied().unwrap_or_default();
    assert!(
        last_mean <= first_mean * 3,
        "timing grew across identical runs: first {quarter} mean {first_mean:?}, \
         last {quarter} mean {last_mean:?}, slowest {slowest:?}"
    );
    println!(
        "[50 repeats] verdict=Satisfiable x{ROUNDS} first-{quarter} mean={first_mean:?} \
         last-{quarter} mean={last_mean:?} slowest={slowest:?} total={:?}",
        durations.iter().sum::<Duration>()
    );
}

// ── 7. E25 scaling re-measurement (QA, requested sizes) ──────────────────────
//
// Independent sweep over exactly the sizes the QA brief asks for
// (`N = 1, 2, 3, 5, 8, 20, 50`) for both shapes. Run it with
// `OXIDOWL_TRAIL_PEAK=1 -- --nocapture` to also capture the journal
// high-water mark; the returned dual-run comparison count is printed per
// point. Debug-only: the dual-run oracle is compiled out of release builds.

/// Report-only sweep: verdict + wall clock + dual-run comparisons for the
/// shared and distinct E25 shapes at the requested sizes.
#[cfg(debug_assertions)]
#[test]
fn e25_scaling_recheck_requested_sizes() {
    let shapes: [(&str, fn(usize) -> Ontology); 2] = [
        ("shared", shared_class_choice_point_ontology),
        ("distinct", per_class_choice_point_ontology),
    ];
    for (shape, build) in shapes {
        for individuals in [1usize, 2, 3, 5, 8, 20, 50] {
            let ontology = build(individuals);
            let started = Instant::now();
            let (result, checks) = dual_run_checks_for_consistency(&ontology)
                .expect("hyper run under the test bridge");
            let elapsed = started.elapsed();
            println!(
                "[E25 recheck {shape} N={individuals:2}] {} in {elapsed:?} (dual-run checks {checks})",
                verdict_label(&result)
            );
            assert!(
                matches!(result, HyperResult::Satisfiable(_)),
                "{shape} N={individuals}: expected Satisfiable, got {}",
                verdict_label(&result)
            );
            assert!(
                checks < 2000,
                "{shape} N={individuals}: dual-run comparisons exploded ({checks})"
            );
        }
    }
}
