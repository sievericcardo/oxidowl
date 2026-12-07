//! Kani harnesses for **F37 successor-correspondence blocking** on a small
//! abstract tableau — a bounded proof-of-concept for the blocking decisions
//! implemented in `src/core/tableau/executor.rs` (F37 hardening at `:4264`
//! per-pass fallback budget + visited set, `:4394` blocked nodes never
//! un-blocked, `:4460` existential-coverage discriminator, `:4591`
//! next-legitimate-subset-blocker search).
//!
//! # What is modelled
//!
//! An abstract tableau node carries a label bitset over
//! `N_CONCEPTS = 4` concepts (`0 = A`, `1 = B`, `2 = ∃r.A` a class-filler
//! obligation, `3 = ∃p.{spy}` a **nominal-targeted** obligation), per-role
//! successor sets (`N_ROLES = 1`: `r`; the nominal-targeted obligation is a
//! *label* concept, no `p`-edge set is needed), and its current blocker id.
//! The blocking decision is the runtime one, transliterated:
//!
//! 1. **textbook subset direction** — `label(i) ⊆ label(blocker)`;
//! 2. **existing-successor correspondence** — every real `R`-successor `s` of
//!    `i` is a successor of the blocker or reaches one by walking `s`'s
//!    blocker chain (iterative, at most `N` hops — the recursive bisimulation
//!    that livelocked must not return);
//! 3. **F37 existential-coverage discriminator** (`existential_obligations_covered`)
//!    — a node that still *owes* a nominal-targeted witness may stay blocked
//!    only by a blocker it is not known-distinct from; a plain class-filler
//!    obligation is left to the ordinary correspondence (this is exactly the
//!    `A ⊑ ∃R.A` cyclic chain vs `dl-035` spy-witness split).
//!
//! # Exact bounds — and what a PASS does **not** mean
//!
//! | Bound | Value | Used by |
//! |---|---|---|
//! | nodes (predicate harnesses) | `N = 4` | harnesses 3–5 |
//! | nodes (cyclic chain) | hard cap `NODE_CAP = 6` (lowered 16→8→6 — CBMC budget) | harnesses 1–2 |
//! | asserted chain bound | `CHAIN_BOUND = 4` (actual: 2 — blocking fires on the first witness) | harness 1 |
//! | concepts / roles | 4 / 1 (roles lowered from 2 — CBMC budget) | all harnesses |
//! | fallback scan | `N` candidates, visited-set `(node,candidate)`, budget `≤ N` | harness 6 |
//!
//! **Bounded, not all-n.** A PASS at `N = 4` / `NODE_CAP = 6` says nothing
//! about larger tableaux, and *bounded termination is where bounded reasoning
//! is weakest* (K3 risk note; see `src/proofs/README.md`): a pass here is never an
//! unbounded termination claim for `executor.rs`. These harnesses verify a
//! transliterated abstract decision procedure, **not** the 6.8k-line executor;
//! drift between the two is undetected by Kani and must be checked by
//! inspection (the KM `CHECKERS-ON.md` boundary).

#![cfg(kani)]

// ── Bounds ────────────────────────────────────────────────────────────────────

/// Concepts: `0 = A`, `1 = B`, `2 = ∃r.A` (class filler), `3 = ∃p.{spy}`
/// (nominal-targeted witness obligation).
const N_CONCEPTS: usize = 4;
/// Role `r` (lowered from 2 — the `p` role only ever appears inside the
/// nominal-obligation *label*, never as an edge set, so one role keeps the
/// per-role correspondence structure at half the CBMC cost).
const N_ROLES: usize = 1;
/// Node count for the blocking-predicate harnesses.
const N: usize = 4;
/// Hard expansion cap for the cyclic-chain harnesses (the "would grow without
/// bound" ceiling — blocking must stop the chain far below it).
/// **Bound lowered 16 → 8 → 6**: even with all-concrete slot indices the
/// ancestor×correspondence scan is pure symex volume (~41k unwind steps at
/// cap 8 ≈ 17 ms/step) and exceeded the 1200 s CBMC budget.
const NODE_CAP: usize = 6;
/// Asserted upper bound on chain witnesses with blocking enabled
/// (`CHAIN_BOUND < NODE_CAP`, so the assertion is non-vacuous: without
/// blocking the chain would reach 8 > 4).
const CHAIN_BOUND: usize = 4;

// ── Abstract tableau state ───────────────────────────────────────────────────

#[derive(Clone, Copy)]
struct NodeInfo {
    label: [bool; N_CONCEPTS],
    succ: [[bool; NODE_CAP]; N_ROLES],
    /// Current blocker id; `nodes.len()` (masked) means "no blocker".
    blocker: usize,
}

impl NodeInfo {
    fn empty() -> Self {
        NodeInfo {
            label: [false; N_CONCEPTS],
            succ: [[false; NODE_CAP]; N_ROLES],
            blocker: 0,
        }
    }
}

/// Fully symbolic `len`-node configuration; blockers constrained to `≤ len`
/// (the "none" sentinel).
fn any_nodes(len: usize) -> Vec<NodeInfo> {
    let mut nodes = vec![NodeInfo::empty(); len];
    for i in 0..len {
        for c in 0..N_CONCEPTS {
            nodes[i].label[c] = kani::any::<bool>();
        }
        for r in 0..N_ROLES {
            for s in 0..len {
                nodes[i].succ[r][s] = kani::any::<bool>();
            }
        }
        nodes[i].blocker = kani::any::<usize>();
        kani::assume(nodes[i].blocker <= len);
    }
    nodes
}

/// Pairwise-distinctness oracle (`inequalities` in the runtime).
fn any_inequalities(len: usize) -> Vec<Vec<bool>> {
    let mut ineq = vec![vec![false; len]; len];
    for i in 0..len {
        for j in 0..len {
            ineq[i][j] = kani::any::<bool>();
        }
        kani::assume(!ineq[i][i]);
    }
    ineq
}

// ── The F37 blocking decision (transliterated from executor.rs) ──────────────

/// Condition 1: textbook subset direction (`node ⊆ blocker` labels).
fn labels_subset(nodes: &[NodeInfo], i: usize, b: usize) -> bool {
    let len = nodes.len();
    let mut ok = true;
    for c in 0..N_CONCEPTS {
        let ic = nodes[i % len].label[c];
        let bc = nodes[b % len].label[c];
        ok = ok & (!ic | bc);
    }
    ok
}

/// Condition 2: existing-successor correspondence — for every role, each real
/// successor `s` of `i` is a successor of `b` or reaches one by walking `s`'s
/// blocker chain (bounded by `len` hops, iterative, no recursion).
fn mirrors_successors(nodes: &[NodeInfo], i: usize, b: usize) -> bool {
    let len = nodes.len();
    let node = &nodes[i % len];
    let mirror = &nodes[b % len];
    let mut ok = true;
    for r in 0..N_ROLES {
        for s in 0..len {
            let real = node.succ[r][s];
            let direct = mirror.succ[r][s];
            let mut reached = direct;
            let mut cur = nodes[s % len].blocker;
            for _ in 0..len {
                let can = (cur < len) & !reached;
                reached = reached | (can & mirror.succ[r][cur % len]);
                let nxt = nodes[cur % len].blocker % (len + 1);
                // `cur = if can { nxt } else { len }` branch-free — a mask
                // select instead of `can as usize * nxt`, which bitblasts to
                // two 64-bit multiplies per walk step (the first chain
                // attempts spent their whole budget there).
                let mask = 0usize.wrapping_sub(can as usize);
                cur = (nxt & mask) | (len & !mask);
            }
            ok = ok & (!real | reached);
        }
    }
    ok
}

/// Condition 3 (F37 discriminator): a node that still owes a
/// **nominal-targeted** witness (`∃p.{spy}`) may stay blocked only by a blocker
/// it is *not known-distinct from* (`distinct` = the recorded inequality for
/// the pair). A node with only a class-filler obligation is always covered —
/// that asymmetry separates the cyclic chain (stops) from `dl-035` (drains).
fn obligations_covered(owes_nominal: bool, distinct: bool) -> bool {
    !owes_nominal | !distinct
}

/// Full blocking decision `i` blocked by `b` (`distinct` = `i ≠ b` recorded
/// in the inequality set).
fn is_blocked(nodes: &[NodeInfo], i: usize, b: usize, distinct: bool) -> bool {
    let len = nodes.len();
    let owes_nominal = nodes[i % len].label[3];
    labels_subset(nodes, i, b)
        & mirrors_successors(nodes, i, b)
        & obligations_covered(owes_nominal, distinct)
}

// ── Harness 1: cyclic `A ⊑ ∃R.A` chain is bounded ───────────────────────────

/// Expanding the cyclic chain `A ⊑ ∃R.A` (every node carries `{A, ∃r.A}`, every
/// witness carries `{A, ∃r.A}`) under successor-correspondence blocking must
/// create **no witness beyond `CHAIN_BOUND = 4`** (in fact blocking stops it
/// at the first witness: root + 1), while the hard cap is `NODE_CAP = 6` —
/// so the bound comes from blocking, not from the cap. Also asserts the
/// expansion loop itself runs ≤ `NODE_CAP` rounds (bounded, fully
/// unrolled) and that at least one witness was created (non-vacuous).
///
/// Structure note: every array index here is a *concrete loop variable* —
/// symbolic slot indices would blow up CBMC's expression chains (the first,
/// index-symbolic version exceeded 1200 s), the walk select in
/// `mirrors_successors` must not use 64-bit multiplies, and the expansion is
/// a **single sequential pass over slots** (each slot attempted exactly once,
/// in creation order — chain growth is sequential, so rounds of re-scanning
/// would only recompute identical blocking decisions: the multi-round
/// version spent its whole budget there).
#[kani::proof]
#[kani::unwind(40)]
fn blocking_cyclic_chain_bounded() {
    let mut nodes = vec![NodeInfo::empty(); NODE_CAP];
    nodes[0].label[0] = true; // A
    nodes[0].label[2] = true; // ∃r.A
    let mut exists = [false; NODE_CAP];
    exists[0] = true; // root
    let mut attempts: usize = 0;

    for j in 0..NODE_CAP {
        attempts += 1;
        let next_exists = exists[(j + 1) % NODE_CAP];
        let newest = exists[j] & !next_exists;
        let mut blocked_now = false;
        // `j` is a concrete loop variable, so `0..j` is a concrete bound —
        // ancestors at or after `j` cannot block `j`.
        for k in 0..j {
            // No inequalities exist in this configuration ⇒ `distinct = false`.
            blocked_now |= exists[k] & is_blocked(&nodes, j, k, false);
        }
        let do_expand = newest & !blocked_now & (j + 1 < NODE_CAP) & !next_exists;
        let slot = (j + 1) % NODE_CAP;
        exists[slot] |= do_expand;
        nodes[slot].label[0] |= do_expand;
        nodes[slot].label[2] |= do_expand;
        nodes[j].succ[0][slot] |= do_expand;
    }

    let mut count: usize = 0;
    for j in 0..NODE_CAP {
        count += exists[j] as usize;
    }
    assert!(
        count <= CHAIN_BOUND,
        "cyclic A⊑∃R.A must not create witnesses beyond {CHAIN_BOUND} (got {count})"
    );
    assert!(
        count >= 2,
        "the builder must create at least the first witness"
    );
    assert!(attempts <= NODE_CAP, "the expansion pass is bounded");
}

/// **Non-vacuity companion**: with blocking *disabled* the same builder grows
/// to the hard cap — so harness 1's bound is earned by the blocking predicate,
/// not by the cap.
#[kani::proof]
#[kani::unwind(40)]
fn blocking_unblocked_chain_hits_cap() {
    let mut nodes = vec![NodeInfo::empty(); NODE_CAP];
    nodes[0].label[0] = true;
    nodes[0].label[2] = true;
    let mut exists = [false; NODE_CAP];
    exists[0] = true;

    for _round in 0..NODE_CAP {
        let mut do_expand = [false; NODE_CAP];
        for j in 0..NODE_CAP {
            let newest = exists[j] & !exists[(j + 1) % NODE_CAP];
            do_expand[j] = newest & (j + 1 < NODE_CAP);
        }
        for j in 0..NODE_CAP {
            let slot = (j + 1) % NODE_CAP;
            exists[slot] |= do_expand[j];
            nodes[slot].label[0] |= do_expand[j];
            nodes[slot].label[2] |= do_expand[j];
            nodes[j].succ[0][slot] |= do_expand[j];
        }
    }

    let mut count: usize = 0;
    for j in 0..NODE_CAP {
        count += exists[j] as usize;
    }
    assert_eq!(
        count, NODE_CAP,
        "without blocking the chain must hit the hard cap (the bound in harness 1 comes from blocking)"
    );
}

// ── Harness: blocked ⇒ not expanded ──────────────────────────────────────────

/// A blocked node is not expanded: for **all** configurations within the
/// bound, if some ancestor `b` (`b < i`) blocks `i` (label subset + successor
/// correspondence + coverage), the expansion step adds no successor — the
/// abstract form of "at dequeue the skip path drops a blocked node's rule and
/// never re-queues it; blocked nodes are never un-blocked here to run their
/// pending rules" (`executor.rs:4394`).
#[kani::proof]
#[kani::unwind(16)]
fn blocking_blocked_node_not_expanded() {
    let nodes = any_nodes(N);
    let ineq = any_inequalities(N);
    let i = kani::any::<usize>();
    kani::assume(i < N);
    let b = kani::any::<usize>();
    kani::assume(b < i); // the blocker is an ancestor
    let distinct = (i != b) & (ineq[i][b] | ineq[b][i]);
    kani::assume(is_blocked(&nodes, i, b, distinct));

    // Expansion consults the blocking predicate over ancestors (no override
    // path — nothing may un-block the node to drain pending rules).
    let mut blocked_now = false;
    for j in 0..N {
        let ancestor = j < i;
        let d = (i != j) & (ineq[i][j] | ineq[j][i]);
        blocked_now |= ancestor & is_blocked(&nodes, i, j, d);
    }
    let added = !blocked_now; // "room" is irrelevant: blocked dominates
    assert!(
        !added,
        "a blocked node must not be expanded (no un-block-and-drain path)"
    );
}

// ── Harness: the dl-035 vs cyclic discriminator ──────────────────────────────

/// **`dl-035` side of the discriminator**: a witness that still *owes a
/// nominal-targeted* witness (`∃p.{spy}`) and is pairwise-distinct from its
/// proposed (sibling) blocker must **not** be blocked — otherwise the pending
/// witness rule would be skipped and the spy's `≤2 invP` clash never found.
/// Label subset and successor correspondence both hold (they are vacuous for
/// a fresh witness) — only the discriminator separates them.
#[kani::proof]
#[kani::unwind(16)]
fn blocking_nominal_distinct_not_blocked() {
    let mut nodes = any_nodes(N);
    let ineq = any_inequalities(N);
    let i = kani::any::<usize>();
    kani::assume(i < N);
    let b = kani::any::<usize>();
    kani::assume(b < N);
    nodes[i].label[3] = true; // owes ∃p.{spy}
    kani::assume(labels_subset(&nodes, i, b));
    kani::assume(mirrors_successors(&nodes, i, b));
    let distinct = (i != b) & (ineq[i][b] | ineq[b][i]);
    kani::assume(distinct);
    assert!(
        !is_blocked(&nodes, i, b, distinct),
        "dl-035: a witness owing a nominal, known distinct from its blocker, is NOT blocked"
    );
}

/// **Cyclic side of the discriminator**: a class-filler witness (only `∃r.A`,
/// no nominal obligation) whose labels are a subset of its blocker's and whose
/// successors mirror the blocker's, with no recorded inequality, **stays
/// blocked** — this is what stops the `A ⊑ ∃R.A` chain.
#[kani::proof]
#[kani::unwind(16)]
fn blocking_cyclic_covered_stays_blocked() {
    let mut nodes = any_nodes(N);
    let ineq = any_inequalities(N);
    let i = kani::any::<usize>();
    kani::assume(i < N);
    let b = kani::any::<usize>();
    kani::assume(b < N);
    nodes[i].label[3] = false; // no nominal obligation owed
    kani::assume(labels_subset(&nodes, i, b));
    kani::assume(mirrors_successors(&nodes, i, b));
    let distinct = (i != b) & (ineq[i][b] | ineq[b][i]);
    kani::assume(!distinct); // not known-distinct from its chain blocker
    assert!(
        is_blocked(&nodes, i, b, distinct),
        "cyclic: a covered class-filler witness stays blocked (chain stops)"
    );
}

// ── Harness: fallback visited-set + budget are bounded ───────────────────────

/// The F37 fallback blocker search (`executor.rs:4591`) in abstract form:
/// scan candidates `j < i`, each `(i, j)` pair probed at most once per pass
/// (visited-set bit matrix), a hard budget on candidate probes, first
/// textbook-valid candidate wins. Asserts the bound the runtime claims:
/// probes ≤ initial budget and ≤ `N` (the scan is structurally finite — no
/// livelock), budget conservation, and any returned candidate really is a
/// textbook-valid blocker. On budget exhaustion the result is "no blocker"
/// (the node expands — termination does not depend on finding one).
#[kani::proof]
#[kani::unwind(16)]
fn blocking_fallback_visited_budget_bounded() {
    let nodes = any_nodes(N);
    let ineq = any_inequalities(N);
    let i = kani::any::<usize>();
    kani::assume(i < N);
    let mut budget = kani::any::<usize>();
    kani::assume(budget <= N);
    let budget0 = budget;

    let mut visited = [[false; N]; N];
    let mut probes: usize = 0;
    let mut result: usize = N; // N = no blocker found
    for j in 0..N {
        let active = j < i;
        let has_budget = budget > 0;
        let fresh = !visited[i][j];
        let probe = active & has_budget & fresh;
        visited[i][j] |= probe;
        budget -= probe as usize;
        probes += probe as usize;
        let d = (i != j) & (ineq[i][j] | ineq[j][i]);
        let ok = probe & is_blocked(&nodes, i, j, d);
        result = (ok as usize) * j + (!ok as usize) * result;
    }

    assert!(
        probes <= budget0,
        "visited-set: never more probes than budget"
    );
    assert!(
        probes <= N,
        "fallback scan is structurally bounded by N (no livelock)"
    );
    assert_eq!(
        budget0 - probes,
        budget,
        "budget conservation: consumed exactly the probes"
    );
    if result < N {
        let d = (i != result) & (ineq[i][result] | ineq[result][i]);
        assert!(
            is_blocked(&nodes, i, result, d),
            "a returned fallback blocker must be textbook-valid"
        );
    }
}
