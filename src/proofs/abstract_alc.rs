//! Kani harnesses for a **small abstract ALC tableau core** — a bounded
//! proof-of-concept mirroring the *shape* of KM's per-rule soundness and bounded
//! completeness statements for a tableau calculus (bounded claims; see `src/proofs/README.md`).
//!
//! # What is modelled
//!
//! * **Concept universe** (`N_CONCEPTS = 8`, depth ≤ 2, negation normal form):
//!
//!   | id | concept | id | concept |
//!   |---|---|---|---|
//!   | 0 | `A` | 4 | `A ⊓ B` |
//!   | 1 | `B` | 5 | `A ⊔ B` |
//!   | 2 | `¬A` | 6 | `∃r.(A ⊓ B)` |
//!   | 3 | `¬B` | 7 | `∀r.A` |
//!
//!   covering all five ALC constructors `⊓ ⊔ ¬ ∃ ∀`.
//! * **Direct semantics** — interpretation over `domain ≤ D_ANY = 3`:
//!   `ext(A)/ext(B)` arbitrary, `rel(r) ⊆ D×D` arbitrary; the Boolean and
//!   modal constructors are the usual set operations (for `¬` only NNF negation
//!   of an atom, `ext(¬A) = D \ ext(A)`).
//! * **Ontology** — `≤ MAX_AXIOMS = 2` inclusions `lhs ⊑ rhs` over the
//!   universe, with two documented restrictions (bounds):
//!   `lhs ∈ 0..6` (the `∀` concept is not an axiom left-hand side — vacuous
//!   universal truth is not monotone under edge addition, so an axiom trigger
//!   would be unsound/incomplete here) and `rhs ≠ 5` (the disjunction is
//!   reserved for the root query, keeping the ⊔-branch count ≤ 2).
//! * **Tableau** — `NB = 3` nodes (a node **is** a domain element), labels as
//!   bitsets, saturation rules: ⊓ intro/elim, ⊔ (both disjuncts explored via a
//!   symbolic choice), clash for `A/¬A`, `B/¬B`, ∃-discharge with
//!   **witness reuse first, fresh node otherwise** (bounded by `NB`),
//!   ∀-propagation to every successor, and local axiom closure. Run for
//!   `MAX_ROUNDS = 40` rounds (≤ 39 monotone state additions ⇒ the 40th round
//!   is necessarily a no-op).
//! * **Status (2026-12-12)**: 5 rule-soundness harnesses, the 3 split
//!   both-branches harnesses (A clashes / B survives / both clash), tableau
//!   construction soundness and the fixpoint bound **PASS**;
//!   the tableau-vs-enumerated-semantics iff is **disabled — no CBMC verdict
//!   ≤ 1200 s** (not claimed; see `alc_tableau_iff_bounded_semantics`).
//!
//! # Exact bounds — and what a PASS does **not** mean
//!
//! | Bound | Value | Used by |
//! |---|---|---|
//! | concept names | 2 (`A`, `B`) | all harnesses |
//! | concepts universe | 8 (depth ≤ 2, NNF) | all harnesses |
//! | roles | 1 | all harnesses |
//! | axioms | ≤ 2, `lhs ≤ 6`, `rhs ≠ 5` | ontology harnesses |
//! | domain (semantics) | carrier sizes `1..= D_ENUM = 3` in `semantic_sat` (enumeration only used by the **disabled** iff harness); `≤ D_ANY = 3` in rule soundness | rule harnesses |
//! | tableau nodes | `NB = 3` | tableau harnesses |
//! | disjunction sources | root only (≤ 1 ⊔ choice ⇒ ≤ 2 branches) | tableau harnesses |
//! | saturation rounds | `MAX_ROUNDS = 40`, last round must be a no-op | fixpoint harness |
//!
//! **Bounded, not all-n.** A PASS says nothing about more concepts, more roles,
//! larger ontologies, domain 4, or unbounded saturation. **Status of the
//! tableau-vs-semantics equality (2026-12-05):** only the soundness direction
//! `tableau says consistent ⇒ a real bounded model exists` is **verified**
//! (`alc_tableau_sound_construction`, checking the *constructed* model against
//! the direct semantics, PASS 385.55 s measured 2026-12-14 after the unwind bound was tightened from
//! 70 to 45); the completeness direction (`∃ model ⇒
//! tableau finds it`) **could not be decided by CBMC within 1200 s** and the
//! iff harness is **disabled, not claimed** (status table in the harness
//! docs). The ALC semantics here is a
//! hand-written finite encoding; Kani checks the Rust against *this encoding*,
//! not against the OWL 2 direct semantics, and the model must mirror
//! `src/core/tableau` rule-by-rule only by inspection (drift is undetected —
//! the same boundary KM documents in `CHECKERS-ON.md`).
//!
//! # CBMC notes
//!
//! All loops have concrete trip counts; loop bodies are branch-free (bitwise
//! `&`/`|`, masked/compared indices, arithmetic selects) so CBMC follows one
//! symbolic path; the only forks are the final `Option` discriminant and the
//! three concrete both-branches harnesses.

#![cfg(kani)]

// ── Bounds ────────────────────────────────────────────────────────────────────

/// Concept names `A`, `B`.
const N_ATOMS: usize = 2;
/// Concepts in the universe (see module table).
const N_CONCEPTS: usize = 8;
/// Role `r`.
const N_ROLES: usize = 1;
/// Domain bound for rule-soundness models.
const D_ANY: usize = 3;
/// Domain enumerated by the bounded-semantics decider (= tableau nodes).
const D_ENUM: usize = 3;
/// Tableau node budget (also the constructed model's domain bound).
const NB: usize = 3;
/// Saturation rounds (≤ 39 monotone state additions ⇒ the 40th round is a
/// no-op; lowered from 64 to fit CBMC's budget — the fixpoint harness
/// machine-checks sufficiency).
const MAX_ROUNDS: usize = 40;
/// Maximum axioms per ontology.
const MAX_AXIOMS: usize = 2;

// ── Direct semantics ─────────────────────────────────────────────────────────

/// Finite interpretation over `domain ≤ D_ANY`.
#[derive(Clone, Copy)]
struct Model {
    domain: usize,
    atom: [[bool; N_ATOMS]; D_ANY],
    rel: [[[bool; N_ROLES]; D_ANY]; D_ANY],
}

fn any_model() -> Model {
    let mut m = Model {
        domain: 0,
        atom: [[false; N_ATOMS]; D_ANY],
        rel: [[[false; N_ROLES]; D_ANY]; D_ANY],
    };
    m.domain = kani::any::<usize>();
    for d in 0..D_ANY {
        for a in 0..N_ATOMS {
            m.atom[d][a] = kani::any::<bool>();
        }
    }
    for i in 0..D_ANY {
        for j in 0..D_ANY {
            m.rel[i][j][0] = kani::any::<bool>();
        }
    }
    kani::assume(m.domain <= D_ANY);
    m
}

/// `ext_table[c][d]` for every concept and element — concrete concept loop,
/// so symbolic concept indices later are plain array reads.
fn ext_table(m: &Model) -> [[bool; D_ANY]; N_CONCEPTS] {
    let mut t = [[false; D_ANY]; N_CONCEPTS];
    for d in 0..D_ANY {
        let a0 = m.atom[d][0];
        let a1 = m.atom[d][1];
        let mut ex = false;
        let mut fa = true;
        for e in 0..D_ANY {
            let active = e < m.domain;
            ex = ex | (active & m.rel[d][e][0] & m.atom[e][0] & m.atom[e][1]);
            fa = fa & (!active | !m.rel[d][e][0] | m.atom[e][0]);
        }
        t[0][d] = a0;
        t[1][d] = a1;
        t[2][d] = !a0;
        t[3][d] = !a1;
        t[4][d] = a0 & a1;
        t[5][d] = a0 | a1;
        t[6][d] = ex;
        t[7][d] = fa;
    }
    t
}

/// Membership of `d` in concept `c` (generic in `c` — used with symbolic
/// axiom indices). Branch-free dispatch by equality comparisons.
fn ext_of_table(t: &[[bool; D_ANY]; N_CONCEPTS], c: usize, d: usize) -> bool {
    let d = d % D_ANY;
    ((c == 0) & t[0][d])
        | ((c == 1) & t[1][d])
        | ((c == 2) & t[2][d])
        | ((c == 3) & t[3][d])
        | ((c == 4) & t[4][d])
        | ((c == 5) & t[5][d])
        | ((c == 6) & t[6][d])
        | ((c == 7) & t[7][d])
}

// ── Ontologies ───────────────────────────────────────────────────────────────

#[derive(Clone, Copy)]
struct Axiom {
    lhs: usize,
    rhs: usize,
}

#[derive(Clone, Copy)]
struct Ontology {
    axioms: [Axiom; MAX_AXIOMS],
    len: usize,
}

/// Symbolic ontology within the documented bounds: `len ≤ 2`,
/// `lhs ∈ 0..=6` (no `∀`-LHS), `rhs ∈ 0..=7` with `rhs ≠ 5` (no axiom-introduced
/// disjunction — keeps the ⊔-branch count ≤ 2).
fn any_ontology() -> Ontology {
    let len = kani::any::<usize>();
    kani::assume(len <= MAX_AXIOMS);
    let mut axioms = [Axiom { lhs: 0, rhs: 0 }; MAX_AXIOMS];
    for i in 0..MAX_AXIOMS {
        let lhs = kani::any::<usize>();
        kani::assume(lhs <= 6);
        let rhs = kani::any::<usize>();
        kani::assume(rhs < N_CONCEPTS);
        kani::assume(rhs != 5);
        axioms[i] = Axiom { lhs, rhs };
    }
    Ontology { axioms, len }
}

/// Symbolic root query label (8 bits).
fn any_root() -> [bool; N_CONCEPTS] {
    let mut root = [false; N_CONCEPTS];
    for c in 0..N_CONCEPTS {
        root[c] = kani::any::<bool>();
    }
    root
}

/// `m ⊨ O` under the direct semantics (all elements of `m`).
fn satisfies_ont(m: &Model, o: &Ontology, t: &[[bool; D_ANY]; N_CONCEPTS]) -> bool {
    let mut ok = true;
    for k in 0..MAX_AXIOMS {
        let active = k < o.len;
        let a = o.axioms[k];
        for d in 0..D_ANY {
            let in_domain = d < m.domain;
            let holds = !ext_of_table(t, a.lhs, d) | ext_of_table(t, a.rhs, d);
            ok = ok & (!active | !in_domain | holds);
        }
    }
    ok
}

/// Decode model `idx` over a carrier of size `size ≤ D_ENUM` (all elements
/// listed — the claim is "for all models over this fixed carrier").
fn decode_model(mut idx: usize, size: usize) -> Model {
    let mut m = Model {
        domain: size,
        atom: [[false; N_ATOMS]; D_ANY],
        rel: [[[false; N_ROLES]; D_ANY]; D_ANY],
    };
    for d in 0..size {
        for a in 0..N_ATOMS {
            m.atom[d][a] = (idx & 1) == 1;
            idx >>= 1;
        }
    }
    for i in 0..size {
        for j in 0..size {
            m.rel[i][j][0] = (idx & 1) == 1;
            idx >>= 1;
        }
    }
    m
}

/// Bounded semantics: does **some** model over a carrier of size `1..=D_ENUM`
/// satisfy `O` and realise `root` at element `0`? Decided by full enumeration
/// (branch-free accumulation, no early return). Enumerating every carrier size
/// up to `D_ENUM` matches the tableau's node budget `NB = D_ENUM`: a tableau
/// model over `n ≤ NB` nodes is itself one of the enumerated models.
fn semantic_sat(root: &[bool; N_CONCEPTS], o: &Ontology) -> bool {
    let mut found = false;
    for size in 1..=D_ENUM {
        let space = 1usize << (size * N_ATOMS + size * size * N_ROLES);
        for idx in 0..space {
            let m = decode_model(idx, size);
            let t = ext_table(&m);
            let mut realizes_root = true;
            for c in 0..N_CONCEPTS {
                realizes_root = realizes_root & (!root[c] | t[c][0]);
            }
            found = found | (realizes_root & satisfies_ont(&m, o, &t));
        }
    }
    found
}

// ── Tableau ──────────────────────────────────────────────────────────────────

/// Tableau configuration: `NB` nodes, each with a label bitset; `edges` is the
/// role-`r` edge set; `discharged` marks realised existential obligations;
/// `or_pick` records the ⊔ choice (0 = none, 1 = `A`, 2 = `B`).
#[derive(Clone, Copy)]
struct TState {
    labels: [[bool; N_CONCEPTS]; NB],
    allocated: [bool; NB],
    edges: [[bool; NB]; NB],
    discharged: [[bool; N_CONCEPTS]; NB],
    or_pick: [u8; NB],
    n_alloc: usize,
}

impl TState {
    /// `picks[i]` is the ⊔ choice for node `i` (`0` = none yet, `1` = `A`,
    /// `2` = `B`) — a parameter rather than an internal `kani::any()` so that
    /// (a) symbolic harnesses can still quantify over it and (b) the
    /// both-branches harness can enumerate each branch concretely.
    fn new(root: [bool; N_CONCEPTS], picks: [u8; NB]) -> Self {
        let mut labels = [[false; N_CONCEPTS]; NB];
        labels[0] = root;
        TState {
            labels,
            allocated: [false; NB],
            edges: [[false; NB]; NB],
            discharged: [[false; N_CONCEPTS]; NB],
            or_pick: picks,
            n_alloc: 0,
        }
    }
}

/// Symbolic ⊔ picks for a symbolic harness; constrained to `{0,1,2}` (and, if
/// the root carries a disjunction, the root's pick must be resolved).
fn any_picks(root: &[bool; N_CONCEPTS]) -> [u8; NB] {
    let mut picks = [0u8; NB];
    for i in 0..NB {
        picks[i] = kani::any::<u8>();
        kani::assume(picks[i] < 3);
    }
    kani::assume(!root[5] || picks[0] != 0);
    picks
}

/// Branch-free conditional label addition; returns whether the bit changed.
fn add_label(st: &mut TState, i: usize, c: usize, v: bool) -> bool {
    let i = i % NB;
    let c = c % N_CONCEPTS;
    let old = st.labels[i][c];
    st.labels[i][c] = old | v;
    v & !old
}

/// Branch-free conditional edge addition; returns whether it changed.
fn add_edge(st: &mut TState, i: usize, j: usize, v: bool) -> bool {
    let i = i % NB;
    let j = j % NB;
    let old = st.edges[i][j];
    st.edges[i][j] = old | v;
    v & !old
}

/// Structural membership of element `d` in concept `c` **inside a tableau
/// state** (atoms = node label bits, `∃`/`∀` read the current edge set).
fn ext_of_state(st: &TState, c: usize, d: usize) -> bool {
    let d = d % NB;
    let a0 = st.labels[d][0];
    let a1 = st.labels[d][1];
    let mut ex = false;
    let mut fa = true;
    for e in 0..NB {
        ex = ex | (st.allocated[e] & st.edges[d][e] & st.labels[e][0] & st.labels[e][1]);
        fa = fa & (!st.allocated[e] | !st.edges[d][e] | st.labels[e][0]);
    }
    ((c == 0) & a0)
        | ((c == 1) & a1)
        | ((c == 2) & !a0)
        | ((c == 3) & !a1)
        | ((c == 4) & (a0 & a1))
        | ((c == 5) & (a0 | a1))
        | ((c == 6) & ex)
        | ((c == 7) & fa)
}

/// One saturation round — branch-free end to end (the ⊔ choice is a symbolic
/// *value*, not a path fork). Returns whether anything was added.
fn tableau_round(st: &mut TState, ont: &Ontology) -> bool {
    let mut changed = false;

    for i in 0..NB {
        let alloc = st.allocated[i];

        // (axiom) local closure: structural trigger, label conclusion.
        for k in 0..MAX_AXIOMS {
            let a = ont.axioms[k];
            let active = alloc & (k < ont.len) & (a.lhs != 7);
            let trigger = ext_of_state(st, a.lhs, i);
            changed |= add_label(st, i, a.rhs, active & trigger);
        }

        // (⊓) elimination: a ⊓ b label present at i ⇒ add both conjuncts …
        let l4 = st.labels[i][4];
        changed |= add_label(st, i, 0, alloc & l4);
        changed |= add_label(st, i, 1, alloc & l4);
        // … and introduction in the other direction (both conjunct labels ⇒
        // the conjunction label), which keeps `label(4) ⇔ a0 ∧ a1` consistent
        // with the structural extension the axioms trigger on.
        let a0 = st.labels[i][0];
        let a1 = st.labels[i][1];
        changed |= add_label(st, i, 4, alloc & a0 & a1);

        // (⊔) the recorded pick decides the disjunct (gated on the label —
        // an unused pick bit must not inject memberships).
        let has5 = alloc & st.labels[i][5];
        let pick_slot = st.or_pick[i];
        changed |= add_label(st, i, 0, has5 & (pick_slot == 1));
        changed |= add_label(st, i, 1, has5 & (pick_slot == 2));

        // (∃) discharge label 6 at i: reuse the first usable existing node,
        // otherwise allocate a fresh one (bounded by NB).
        let owes6 = alloc & st.labels[i][6] & !st.discharged[i][6];
        let need0 = st.labels[i][7]; // ∀r.A ⇒ the witness must also be in A
        let mut first = NB;
        let mut taken = false;
        for j in 0..NB {
            let usable =
                owes6 & (j < st.n_alloc) & !taken & st.labels[j][4] & (!need0 | st.labels[j][0]);
            first = (usable as usize) * j + (!usable) as usize * first;
            taken = taken | usable;
        }
        let fresh_ok = owes6 & !taken & (st.n_alloc < NB);
        let nf = st.n_alloc % NB;
        let target = (taken as usize) * first + ((!taken) as usize) * nf;
        let do_dis = owes6 & ((first < NB) | fresh_ok);

        changed |= add_edge(st, i, target, do_dis);
        let fresh_add = do_dis & fresh_ok;
        st.allocated[target % NB] |= fresh_add;
        st.n_alloc += fresh_add as usize;
        changed |= fresh_add;
        changed |= add_label(st, target, 4, fresh_add);
        changed |= add_label(st, target, 0, fresh_add & need0);
        st.discharged[i][6] |= do_dis;
        changed |= do_dis;

        // (∀) propagate ∀r.A to every successor of i.
        for j in 0..NB {
            let v = alloc & st.allocated[j] & st.edges[i][j] & st.labels[i][7];
            changed |= add_label(st, j, 0, v);
        }
    }

    changed
}

fn has_clash(st: &TState) -> bool {
    let mut clash = false;
    for i in 0..NB {
        let l0 = st.labels[i][0];
        let l1 = st.labels[i][1];
        let l2 = st.labels[i][2];
        let l3 = st.labels[i][3];
        clash |= st.allocated[i] & ((l0 & l2) | (l1 & l3));
    }
    clash
}

fn pending_existential(st: &TState) -> bool {
    let mut pending = false;
    for i in 0..NB {
        pending |= st.allocated[i] & st.labels[i][6] & !st.discharged[i][6];
    }
    pending
}

/// Materialise the completed tableau as a model (`domain = n_alloc ≤ NB`).
fn build_model(st: &TState) -> Model {
    let mut m = Model {
        domain: st.n_alloc,
        atom: [[false; N_ATOMS]; D_ANY],
        rel: [[[false; N_ROLES]; D_ANY]; D_ANY],
    };
    for d in 0..D_ANY {
        for a in 0..N_ATOMS {
            m.atom[d][a] = st.labels[d % NB][a];
        }
    }
    for i in 0..D_ANY {
        for j in 0..D_ANY {
            m.rel[i][j][0] = st.edges[i % NB][j % NB];
        }
    }
    m
}

struct SearchOutcome {
    /// `Some(m)` only if saturation ended clash-free with every existential
    /// discharged and the last round a no-op.
    result: Option<Model>,
    /// Whether the 40th round still added something (must be `false`).
    last_round_changed: bool,
}

/// Saturate the tableau for `MAX_ROUNDS` rounds; return a model iff the
/// result is clash-free, fully discharged and at a fixpoint.
fn tableau_search(root: [bool; N_CONCEPTS], ont: &Ontology, picks: [u8; NB]) -> SearchOutcome {
    let mut st = TState::new(root, picks);
    st.allocated[0] = true;
    st.n_alloc = 1;
    let mut changed = false;
    for _ in 0..MAX_ROUNDS {
        changed = tableau_round(&mut st, ont);
    }
    let failed = has_clash(&st) | pending_existential(&st) | changed;
    if failed {
        SearchOutcome {
            result: None,
            last_round_changed: changed,
        }
    } else {
        SearchOutcome {
            result: Some(build_model(&st)),
            last_round_changed: changed,
        }
    }
}

// ── Rule soundness harnesses ─────────────────────────────────────────────────
//
// `premise(M) ⇒ conclusion(M)` for an arbitrary symbolic model `M` with
// `domain ≤ D_ANY = 3` — bounded analogues of KM's per-rule `apply_sound`.

/// (⊓) `d ∈ ext(A ⊓ B) ⇒ d ∈ ext(A) ∧ d ∈ ext(B)`.
#[kani::proof]
#[kani::unwind(16)]
fn alc_rule_and_sound() {
    let m = any_model();
    let d = kani::any::<usize>();
    kani::assume(d < m.domain);
    let t = ext_table(&m);
    kani::assume(t[4][d]);
    assert!(t[0][d] & t[1][d], "⊓-rule: A⊓B at d ⇒ A at d and B at d");
}

/// (⊔) `d ∈ ext(A ⊔ B) ⇒ d ∈ ext(A) ∨ d ∈ ext(B)`.
#[kani::proof]
#[kani::unwind(16)]
fn alc_rule_or_sound() {
    let m = any_model();
    let d = kani::any::<usize>();
    kani::assume(d < m.domain);
    let t = ext_table(&m);
    kani::assume(t[5][d]);
    assert!(t[0][d] | t[1][d], "⊔-rule: A⊔B at d ⇒ A at d or B at d");
}

/// (¬ / clash) No element of any model within the bound is in `ext(A)` and
/// `ext(¬A)` (resp. `B`/`¬B`) at once — the semantic fact that makes the clash
/// rule sound. Asserted positively so the solver must use `ext(¬A) = D \ ext(A)`.
#[kani::proof]
#[kani::unwind(16)]
fn alc_rule_clash_sound() {
    let m = any_model();
    let d = kani::any::<usize>();
    kani::assume(d < m.domain);
    let t = ext_table(&m);
    assert!(
        !(t[0][d] & t[2][d]),
        "clash: A and ¬A cannot both hold at d"
    );
    assert!(
        !(t[1][d] & t[3][d]),
        "clash: B and ¬B cannot both hold at d"
    );
}

/// (∃) `d ∈ ext(∃r.(A ⊓ B)) ⇒ ∃e < domain. r(d,e) ∧ e ∈ ext(A ⊓ B)`.
#[kani::proof]
#[kani::unwind(16)]
fn alc_rule_exists_sound() {
    let m = any_model();
    let d = kani::any::<usize>();
    kani::assume(d < m.domain);
    let t = ext_table(&m);
    kani::assume(t[6][d]);
    let mut witness = false;
    for e in 0..D_ANY {
        witness = witness | ((e < m.domain) & m.rel[d][e][0] & t[4][e]);
    }
    assert!(
        witness,
        "∃-rule: a witness for A⊓B must exist in the domain"
    );
}

/// (∀) `d ∈ ext(∀r.A) ∧ r(d,e) ⇒ e ∈ ext(A)`.
#[kani::proof]
#[kani::unwind(16)]
fn alc_rule_forall_sound() {
    let m = any_model();
    let d = kani::any::<usize>();
    kani::assume(d < m.domain);
    let e = kani::any::<usize>();
    kani::assume(e < m.domain);
    let t = ext_table(&m);
    kani::assume(t[7][d]);
    kani::assume(m.rel[d][e][0]);
    assert!(t[0][e], "∀-rule: every r-successor of a ∀r.A node is in A");
}

// ── Both ⊔ branches are explored ────────────────────────────────────────────
//
// These three concrete harnesses replace the former single
// `alc_tableau_or_explores_both_branches` harness. That harness made FOUR
// sequential `tableau_search` calls (40 saturation rounds each) inside one
// `#[kani::proof]`, which CBMC priced at ~510 s of wall time locally — over
// the 600 s CI cap once any runner slowdown is applied. Splitting by the three
// asserted facts keeps every claim, drops no assertion, adds no `kani::assume`,
// and bounds each proof to 1–2 concrete searches. `unwind(45)` is the minimal
// sufficient value: the outer saturation loop runs `MAX_ROUNDS = 40` times and
// needs one extra unwind to observe loop exit (41); every inner loop is ≤ `NB`
// (3) or `MAX_AXIOMS` (2). No claim depends on unwind > 45.

/// Shared concrete ontology for the both-branches harnesses: axiom `A ⊑ ¬A`.
fn or_conflict_ontology() -> Ontology {
    Ontology {
        axioms: [Axiom { lhs: 0, rhs: 2 }, Axiom { lhs: 0, rhs: 0 }],
        len: 1,
    }
}

/// The `A` disjunct of root `{A ⊔ B}` really is explored: picking `A` clashes
/// against the axiom `A ⊑ ¬A`, so the search must return `None`.
#[kani::proof]
#[kani::unwind(45)]
fn alc_tableau_or_branch_a_clashes() {
    let ont = or_conflict_ontology();
    let mut root = [false; N_CONCEPTS];
    root[5] = true;
    let branch_a = tableau_search(root, &ont, [1, 0, 0]);
    assert!(
        branch_a.result.is_none(),
        "first branch is explored: the A-branch of A⊔B clashes against A ⊑ ¬A"
    );
}

/// The `B` disjunct of root `{A ⊔ B}` really is explored: picking `B` survives
/// the axiom `A ⊑ ¬A`, so the search must return `Some`.
#[kani::proof]
#[kani::unwind(45)]
fn alc_tableau_or_branch_b_survives() {
    let ont = or_conflict_ontology();
    let mut root = [false; N_CONCEPTS];
    root[5] = true;
    let branch_b = tableau_search(root, &ont, [2, 0, 0]);
    assert!(
        branch_b.result.is_some(),
        "second branch is explored: the B-branch of A⊔B is consistent"
    );
}

/// With root `{A ⊔ B, ¬A, ¬B}` both disjuncts clash against `A ⊑ ¬A`: neither
/// branch can yield a model, whichever of the two picks is taken.
#[kani::proof]
#[kani::unwind(45)]
fn alc_tableau_or_both_branches_clash() {
    let ont = or_conflict_ontology();
    let mut root = [false; N_CONCEPTS];
    root[5] = true;
    root[2] = true;
    root[3] = true;
    let dies_a = tableau_search(root, &ont, [1, 0, 0]);
    let dies_b = tableau_search(root, &ont, [2, 0, 0]);
    assert!(
        dies_a.result.is_none() & dies_b.result.is_none(),
        "both disjuncts clash ⇒ the search must return None, whichever branch runs"
    );
}

// ── Bounded soundness / completeness / termination ──────────────────────────

/// **Tableau soundness (construction)**: whenever the tableau returns a
/// model `m`, `m` really realises the root query and satisfies the ontology
/// under the direct semantics — for *all* symbolic roots and ontologies
/// within the bounds (domain of `m` ≤ `NB = 3`).
///
/// `unwind(45)` is the repo's documented minimal-sufficient bound for this
/// same `tableau_search` (40 saturation rounds + 1 to observe loop exit;
/// every inner loop ≤ `N_CONCEPTS = 8`). The previous `unwind(70)` added ~25
/// redundant unwinds per loop to CBMC's formula and pushed the proof past the
/// 600 s CI deadline on 2026-12-14; no assertion, assumption or input scope
/// changed here — see `src/proofs/README.md`.
#[kani::proof]
#[kani::unwind(45)]
fn alc_tableau_sound_construction() {
    let root = any_root();
    let ont = any_ontology();
    let out = tableau_search(root, &ont, any_picks(&root));
    if let Some(m) = out.result {
        let t = ext_table(&m);
        for c in 0..N_CONCEPTS {
            assert!(
                !root[c] | t[c][0],
                "soundness: the constructed model realises the root query"
            );
        }
        assert!(
            satisfies_ont(&m, &ont, &t),
            "soundness: the constructed model satisfies every axiom"
        );
    }
}

/// # STATUS: attempted, **not verified — disabled (Kani's analogue of
/// `#[ignore]`)**, 2026-12-05
///
/// CBMC produced no verdict within `timeout 1200` for
/// `tableau-Some ⟺ ∃ enumerated model` (carrier sizes 1..=3, ~33k models) at
/// the documented bounds. The forward direction `Some ⇒ model-exists` is
/// nevertheless machine-checked independently — and in the stronger form
/// "the *constructed* model realises the root and satisfies the axioms" — by
/// [`alc_tableau_sound_construction`] (PASS, 385.55 s measured 2026-12-14 at
/// `unwind(45)`). The backward direction
/// (bounded completeness: every bounded model is found by the tableau) is
/// **not claimed**; the same mux-heavy equivalence-hardness class that left
/// `abstract_el`'s completeness direction undecided (see its status table)
/// applies here. Re-enable only after a cheaper closure/tableau encoding.
#[allow(dead_code)] // disabled harness — see STATUS above
fn alc_tableau_iff_bounded_semantics() {
    let root = any_root();
    let ont = any_ontology();
    let tableau_ok = tableau_search(root, &ont, any_picks(&root))
        .result
        .is_some();
    let sem_ok = semantic_sat(&root, &ont);
    assert_eq!(
        tableau_ok, sem_ok,
        "bounded iff: tableau consistency == bounded model existence within (C={}, A={}, D={}, nodes={})",
        N_CONCEPTS, MAX_AXIOMS, D_ENUM, NB
    );
}

/// **Bounded termination**: 40 rounds always reach a fixpoint — the state
/// has ≤ 39 monotone additions (24 label bits + 3 existential-discharge bits +
/// 9 edges + 3 allocation bits; ⊔ picks are static inputs), so the 40th round
/// must add nothing for every
/// symbolic input; loops are fully unrolled (`unwind(70)`), no unbounded loop
/// exists. A PASS is a statement about `MAX_ROUNDS = 40` only — the bounded
/// analogue of KM's `saturate_queue_nil`, **not** an unbounded termination
/// theorem.
#[kani::proof]
#[kani::unwind(70)]
fn alc_tableau_reaches_fixpoint() {
    let root = any_root();
    let ont = any_ontology();
    let out = tableau_search(root, &ont, any_picks(&root));
    assert!(
        !out.last_round_changed,
        "termination: saturation must be a no-op after {MAX_ROUNDS} rounds"
    );
}
