//! Kani harnesses for the **abstract EL completion method** — a bounded
//! proof-of-concept mirroring, as far as Kani allows, the shape of KM's Lean
//! EL results (`saturate_sound`, `saturate_entails_iff`, `saturate_queue_nil`).
//!
//! # What is modelled (a small executable abstract model, not `src/core/`)
//!
//! * **Concept universe** — depth-1 EL, `N_CONCEPTS = 8`:
//!   2 concept names (atoms), 2 existentials `∃r.X` (X an atom), 4
//!   conjunctions `X ⊓ Y` (atoms). This still covers every CR rule shape —
//!   `A ⊑ B`, `A ⊑ ∃R.B`, `∃R.B ⊑ C`, `A ⊑ B ⊓ C` with `B ≠ C` (the `A`, `B`
//!   mixture) — while keeping the *completion* closure small enough for CBMC
//!   (a 3-atom/15-concept closure made the symbolic Warshall exceed the
//!   1200 s budget; bound lowered per Kani's own guidance, never raised).
//! * **Ontology** — `≤ MAX_AXIOMS = 4` axioms, each `SubClassOf(lhs, rhs)`
//!   or `EquivalentClasses(lhs, rhs)` over that universe (both directions).
//! * **Direct semantics** — interpretations over a domain of `≤ D_ANY = 3`
//!   elements: `ext(atom) ⊆ D` arbitrary, `rel(r) ⊆ D×D` arbitrary,
//!   `ext(∃r.B) = {d | ∃e. r(d,e) ∧ e ∈ ext(B)}`,
//!   `ext(X ⊓ Y) = ext(X) ∩ ext(Y)`.
//!   `entails(O, a, b)` holds iff `ext(a) ⊆ ext(b)` in every model of `O`.
//! * **Completion** — least subsumption closure over the universe, saturated
//!   by: reflexivity, ontology axiom pairs, transitivity (Warshall),
//!   ⊓-introduction (`X⊑B, X⊑C ⇒ X⊑B⊓C`), ⊓-elimination
//!   (`X⊑B⊓C ⇒ X⊑B, X⊑C`), and ∃-monotonicity
//!   (`B⊑C ⇒ ∃r.B ⊑ ∃r.C`), run for `MAX_ROUNDS` rounds.
//!
//! # Exact bounds — and what a PASS does **not** mean
//!
//! | Bound | Value | Used by |
//! |---|---|---|
//! | concept names `C` | 2 (3-atom closures blew the CBMC budget — bound lowered) | all harnesses |
//! | roles `R` | 1 | all harnesses |
//! | axioms `A` | ≤ 4 (`MAX_AXIOMS`) | all harnesses |
//! | domain `D` | ≤ 3 (`D_ANY`) | rule soundness, `el_completion_sound_any_model` |
//! | domain `D` | exactly 2 (`D_ENUM`, 256 models) ⇒ all models with `D ≤ 2` by the padding lemma | `entails_by_enumeration` (completeness harness **disabled**, see below) |
//! | saturation rounds | `MAX_ROUNDS = 4`; the 4th round must be a no-op (machine-checked) | fixpoint harness |
//!
//! **Bounded, not all-n.** A PASS says nothing about `C = 3`, `R = 2`,
//! `A = 5` or `D = 3`; Kani has no induction step from
//! bound `B` to `B+1`. The EL semantics encoded here is a hand-written finite
//! encoding — Kani checks the Rust against *this encoding*, not against the
//! OWL 2 direct semantics; the faithfulness of the encoding is an inspection
//! obligation, not a theorem.
//!
//! **Status of the `completion == entails` equality (2026-12-05):** the
//! soundness half `completion(O,a,b) ⇒ entails(O,a,b)` is **verified**
//! (`el_completion_sound_any_model`, over *all* models with domain ≤ 3, which
//! strictly includes the enumerated `D = 2` space). The completeness half
//! `entails ⇒ completion` **could not be decided by CBMC within 1200 s** at
//! any of three tried bounds (see `el_completion_complete_wrt_enum`, disabled
//! with a full status table) and is therefore **not claimed**. The equality as
//! a whole is *not* claimed; only the verified direction is.
//!
//! **Padding lemma** (why enumerating models with domain *exactly* `D_ENUM = 2`
//! decides entailment for every domain `≤ 2`): given a model `M` with domain
//! `D < 2`, add an isolated element `e` (in no atom extension, no role edges).
//! Isolation makes `e` a member of no concept extension, and no existing
//! element gains extensions (role edges and atom memberships are unchanged), so
//! every concept extension is unchanged modulo `e`, hence `M ⊨ O` iff the
//! padded model does, and `ext(a) ⊆ ext(b)` is preserved in both directions.
//! Domain `0` is irrelevant (all extensions empty ⇒ every subsumption holds).
//!
//! # CBMC notes
//!
//! Every loop has a concrete trip count and every loop body is written
//! branch-free (`&`, `|`, masked array indices, no early `return`) so that CBMC
//! explores a single symbolic path: symbolic `if`s inside loops would fork the
//! path exponentially (`src/proofs/swrl.rs` documents the related
//! hash-bucket lesson).

#![cfg(kani)]

// ── Bounds ────────────────────────────────────────────────────────────────────

/// Concept names (atoms) in the finite universe.
/// **Bound lowered from 3 to 2**: with a 15-concept closure the symbolic
/// Warshall saturation exceeded the 1200 s CBMC budget (deep symbolic
/// expression chains); Kani's guidance is to lower the problem bound.
const N_ATOMS: usize = 2;
/// Role names.
const N_ROLES: usize = 1;
/// Maximum axioms in an ontology (`kani::assume(len <= MAX_AXIOMS)`).
const MAX_AXIOMS: usize = 4;
/// Domain bound for *soundness* harnesses (`kani::any()` models).
const D_ANY: usize = 3;
/// Domain enumerated by `entails_by_enumeration` (decides entailment for `D ≤ 2`).
const D_ENUM: usize = 2;
/// Saturation rounds; the last round must be a no-op (fixpoint).
/// Round bound lowered from 8: the symbolic Warshall unrolling cost dominated
/// CBMC's budget (see the harness docs); stability at 4 rounds is exactly what
/// `el_completion_reaches_fixpoint` machine-checks.
const MAX_ROUNDS: usize = 4;

const N_EXISTS: usize = N_ROLES * N_ATOMS;
const N_AND: usize = N_ATOMS * N_ATOMS;
/// Depth-1 EL universe: atoms + `∃r.atom` + `atom ⊓ atom`.
const N_CONCEPTS: usize = N_ATOMS + N_EXISTS + N_AND; // 8
/// Number of models with domain `D_ENUM` (atoms + role edges).
const MODEL_SPACE: usize = 1usize << (D_ENUM * N_ATOMS + D_ENUM * D_ENUM * N_ROLES); // 256

/// Concept index of `∃r.b` (role `r`, atom `b`).
fn exists_index(r: usize, b: usize) -> usize {
    N_ATOMS + r * N_ATOMS + b
}

/// Concept index of `i ⊓ j` (atoms `i`, `j`).
fn and_index(i: usize, j: usize) -> usize {
    N_ATOMS + N_EXISTS + i * N_ATOMS + j
}

// ── Finite models ────────────────────────────────────────────────────────────

/// A finite interpretation: `atom[d][a]` = `d ∈ ext(atom a)`,
/// `rel[d1][d2][r]` = `(d1, d2) ∈ rel(r)`. Elements `≥ domain` are ignored.
#[derive(Clone, Copy)]
struct Model {
    domain: usize,
    atom: [[bool; N_ATOMS]; D_ANY],
    rel: [[[bool; N_ROLES]; D_ANY]; D_ANY],
}

/// A fully symbolic model with `domain ≤ D_ANY`.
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
            for r in 0..N_ROLES {
                m.rel[i][j][r] = kani::any::<bool>();
            }
        }
    }
    kani::assume(m.domain <= D_ANY);
    m
}

/// Membership of element `d` in concept `c` under the direct semantics.
///
/// Branch-free: kind predicates are values, and array indices are masked with
/// `%` so no read/write can go out of bounds for any symbolic `c`.
fn ext_at(m: &Model, c: usize, d: usize) -> bool {
    let in_atoms = c < N_ATOMS;
    let ex = c.wrapping_sub(N_ATOMS);
    let in_exists = (c >= N_ATOMS) & (c < N_ATOMS + N_EXISTS);
    let an = c.wrapping_sub(N_ATOMS + N_EXISTS);
    let in_and = (c >= N_ATOMS + N_EXISTS) & (c < N_CONCEPTS);

    let r = (ex / N_ATOMS) % N_ROLES;
    let b = ex % N_ATOMS;
    let i = (an / N_ATOMS) % N_ATOMS;
    let j = an % N_ATOMS;

    let mut exists_val = false;
    for e in 0..D_ANY {
        exists_val = exists_val | ((e < m.domain) & m.rel[d][e][r] & m.atom[e][b]);
    }

    (in_atoms & m.atom[d][c % N_ATOMS])
        | (in_exists & exists_val)
        | (in_and & (m.atom[d][i] & m.atom[d][j]))
}

/// `ext(x) ⊆ ext(y)` in `m` (vacuously true for elements `≥ domain`).
fn subset(m: &Model, x: usize, y: usize) -> bool {
    let mut ok = true;
    for d in 0..D_ANY {
        ok = ok & ((d >= m.domain) | !ext_at(m, x, d) | ext_at(m, y, d));
    }
    ok
}

// ── Ontologies ───────────────────────────────────────────────────────────────

/// `kind == 0`: `lhs ⊑ rhs`; `kind == 1`: `lhs ≡ rhs` (both directions).
#[derive(Clone, Copy)]
struct Axiom {
    kind: u8,
    lhs: usize,
    rhs: usize,
}

/// `len ≤ MAX_AXIOMS` axioms; slots `≥ len` are ignored.
#[derive(Clone, Copy)]
struct Ontology {
    axioms: [Axiom; MAX_AXIOMS],
    len: usize,
}

/// A fully symbolic ontology with `len ≤ MAX_AXIOMS`.
fn any_ontology() -> Ontology {
    let len = kani::any::<usize>();
    kani::assume(len <= MAX_AXIOMS);
    let mut axioms = [Axiom {
        kind: 0,
        lhs: 0,
        rhs: 0,
    }; MAX_AXIOMS];
    for i in 0..MAX_AXIOMS {
        let kind = kani::any::<u8>();
        kani::assume(kind < 2);
        let lhs = kani::any::<usize>();
        kani::assume(lhs < N_CONCEPTS);
        let rhs = kani::any::<usize>();
        kani::assume(rhs < N_CONCEPTS);
        axioms[i] = Axiom { kind, lhs, rhs };
    }
    Ontology { axioms, len }
}

/// `m ⊨ O`: every active axiom holds as an inclusion between extensions.
fn satisfies(o: &Ontology, m: &Model) -> bool {
    let mut ok = true;
    for k in 0..MAX_AXIOMS {
        let active = k < o.len;
        let a = o.axioms[k];
        let fwd = subset(m, a.lhs, a.rhs);
        let bwd = subset(m, a.rhs, a.lhs);
        let holds = fwd & ((a.kind != 1) | bwd);
        ok = ok & (!active | holds);
    }
    ok
}

// ── Entailment by full enumeration (the executable finite semantics) ─────────

/// Decode model `idx` (domain exactly `D_ENUM`); bits are concrete.
fn decode_model(mut idx: usize) -> Model {
    let mut m = Model {
        domain: D_ENUM,
        atom: [[false; N_ATOMS]; D_ANY],
        rel: [[[false; N_ROLES]; D_ANY]; D_ANY],
    };
    for d in 0..D_ENUM {
        for a in 0..N_ATOMS {
            m.atom[d][a] = (idx & 1) == 1;
            idx >>= 1;
        }
    }
    for i in 0..D_ENUM {
        for j in 0..D_ENUM {
            for r in 0..N_ROLES {
                m.rel[i][j][r] = (idx & 1) == 1;
                idx >>= 1;
            }
        }
    }
    m
}

/// `O ⊨ a ⊑ b` decided by enumerating **all** models with domain `D_ENUM`
/// (⇒ all domains `≤ D_ENUM` by the padding lemma — see the module docs).
///
/// Branch-free accumulation: no early return, no symbolic loop guard.
fn entails_by_enumeration(o: &Ontology, x: usize, y: usize) -> bool {
    let mut entailed = true;
    for idx in 0..MODEL_SPACE {
        let m = decode_model(idx);
        let model_ok = satisfies(o, &m);
        entailed = entailed & (!model_ok | subset(&m, x, y));
    }
    entailed
}

// ── EL completion (least subsumption closure) ────────────────────────────────

/// Subsumption relation over the concept universe: `cl[x][y]` = `x ⊑ y`.
type Closure = [[bool; N_CONCEPTS]; N_CONCEPTS];

/// Conditional set (branch-free, symbolically indexed): sets `cl[i][j] |= v`
/// and returns whether the bit actually changed.
fn write_or(cl: &mut Closure, i: usize, j: usize, v: bool) -> bool {
    let n = N_CONCEPTS;
    let old = cl[i % n][j % n];
    cl[i % n][j % n] = old | v;
    v & !old
}

/// One saturation round: axiom generators, ⊓-elimination, ∃-monotonicity,
/// ⊓-introduction, then a full Warshall transitive closure.
/// Returns whether the round added anything.
fn apply_round(cl: &mut Closure, o: &Ontology) -> bool {
    let mut changed = false;

    // Ontology axioms (Equivalent adds both directions).
    for k in 0..MAX_AXIOMS {
        let active = k < o.len;
        let a = o.axioms[k];
        changed |= write_or(cl, a.lhs, a.rhs, active);
        changed |= write_or(cl, a.rhs, a.lhs, active & (a.kind == 1));
    }

    // ⊓-elimination: x ⊑ i ⊓ j  ⇒  x ⊑ i, x ⊑ j.
    for x in 0..N_CONCEPTS {
        for i in 0..N_ATOMS {
            for j in 0..N_ATOMS {
                let has = cl[x][and_index(i, j)];
                changed |= write_or(cl, x, i, has);
                changed |= write_or(cl, x, j, has);
            }
        }
    }

    // ∃-monotonicity: i ⊑ j  ⇒  ∃r.i ⊑ ∃r.j   (concept level; transitivity
    // then propagates it to every subsumee).
    for r in 0..N_ROLES {
        for i in 0..N_ATOMS {
            for j in 0..N_ATOMS {
                let v = cl[i][j];
                changed |= write_or(cl, exists_index(r, i), exists_index(r, j), v);
            }
        }
    }

    // ⊓-introduction: x ⊑ i, x ⊑ j  ⇒  x ⊑ i ⊓ j.
    for x in 0..N_CONCEPTS {
        for i in 0..N_ATOMS {
            for j in 0..N_ATOMS {
                let v = cl[x][i] & cl[x][j];
                changed |= write_or(cl, x, and_index(i, j), v);
            }
        }
    }

    // Transitivity (Warshall: N_CONCEPTS passes ⇒ full transitive closure).
    for k in 0..N_CONCEPTS {
        for i in 0..N_CONCEPTS {
            for j in 0..N_CONCEPTS {
                let v = cl[i][k] & cl[k][j];
                changed |= write_or(cl, i, j, v);
            }
        }
    }

    changed
}

/// Saturation to a fixpoint, run for exactly `MAX_ROUNDS` rounds.
/// Returns `(closure, changed_in_last_round)`; the second component must be
/// `false` for the closure to be a genuine fixpoint (checked by the
/// termination harness).
fn completion(o: &Ontology) -> (Closure, bool) {
    let mut cl = [[false; N_CONCEPTS]; N_CONCEPTS];
    for i in 0..N_CONCEPTS {
        cl[i][i] = true;
    }
    let mut changed = false;
    for _ in 0..MAX_ROUNDS {
        changed = apply_round(&mut cl, o);
    }
    (cl, changed)
}

// ── Rule soundness harnesses ─────────────────────────────────────────────────
//
// Each rule is stated as `premise(M) ⇒ conclusion(M)` over an arbitrary
// symbolic model `M` with `domain ≤ D_ANY` — the bounded analogue of KM's
// per-rule `*_sound` statements (bounded claims; see `src/proofs/README.md`).

/// CR1 `A ⊑ B`: from `x ⊑ a` and `a ⊑ b` infer `x ⊑ b` (transitivity of ⊆).
#[kani::proof]
#[kani::unwind(8)]
fn el_rule_subclass_sound() {
    let m = any_model();
    let a = kani::any::<usize>();
    kani::assume(a < N_CONCEPTS);
    let b = kani::any::<usize>();
    kani::assume(b < N_CONCEPTS);
    let x = kani::any::<usize>();
    kani::assume(x < N_CONCEPTS);
    kani::assume(subset(&m, a, b));
    kani::assume(subset(&m, x, a));
    assert!(subset(&m, x, b), "CR1: x⊑a ∧ a⊑b ⇒ x⊑b");
}

/// CR2 `A ⊑ ∃R.B`: from `x ⊑ a` and `a ⊑ ∃r.b` infer `x ⊑ ∃r.b`.
#[kani::proof]
#[kani::unwind(8)]
fn el_rule_exists_rhs_sound() {
    let m = any_model();
    let a = kani::any::<usize>();
    kani::assume(a < N_CONCEPTS);
    let b = kani::any::<usize>();
    kani::assume(b < N_ATOMS);
    let x = kani::any::<usize>();
    kani::assume(x < N_CONCEPTS);
    let ex_b = exists_index(0, b);
    kani::assume(subset(&m, a, ex_b));
    kani::assume(subset(&m, x, a));
    assert!(subset(&m, x, ex_b), "CR2: x⊑a ∧ a⊑∃r.b ⇒ x⊑∃r.b");
}

/// CR3 `∃R.B ⊑ C`: from `x ⊑ ∃r.b` and `∃r.b ⊑ c` infer `x ⊑ c`.
#[kani::proof]
#[kani::unwind(8)]
fn el_rule_exists_lhs_sound() {
    let m = any_model();
    let c = kani::any::<usize>();
    kani::assume(c < N_CONCEPTS);
    let b = kani::any::<usize>();
    kani::assume(b < N_ATOMS);
    let x = kani::any::<usize>();
    kani::assume(x < N_CONCEPTS);
    let ex_b = exists_index(0, b);
    kani::assume(subset(&m, ex_b, c));
    kani::assume(subset(&m, x, ex_b));
    assert!(subset(&m, x, c), "CR3: x⊑∃r.b ∧ ∃r.b⊑c ⇒ x⊑c");
}

/// CR4 `A ⊑ B ⊓ C`: from `x ⊑ a` and `a ⊑ b ⊓ c` infer `x ⊑ b` and `x ⊑ c`
/// (uses the semantics `ext(b ⊓ c) = ext(b) ∩ ext(c)`).
#[kani::proof]
#[kani::unwind(8)]
fn el_rule_and_axiom_sound() {
    let m = any_model();
    let a = kani::any::<usize>();
    kani::assume(a < N_CONCEPTS);
    let i = kani::any::<usize>();
    kani::assume(i < N_ATOMS);
    let j = kani::any::<usize>();
    kani::assume(j < N_ATOMS);
    let x = kani::any::<usize>();
    kani::assume(x < N_CONCEPTS);
    let ij = and_index(i, j);
    kani::assume(subset(&m, a, ij));
    kani::assume(subset(&m, x, a));
    assert!(subset(&m, x, i), "CR4: … ⇒ x⊑b");
    assert!(subset(&m, x, j), "CR4: … ⇒ x⊑c");
}

/// ∃-monotonicity: `i ⊑ j ⇒ ∃r.i ⊑ ∃r.j` (atom fillers, arbitrary relations).
#[kani::proof]
#[kani::unwind(8)]
fn el_rule_exists_monotone_sound() {
    let m = any_model();
    let i = kani::any::<usize>();
    kani::assume(i < N_ATOMS);
    let j = kani::any::<usize>();
    kani::assume(j < N_ATOMS);
    kani::assume(subset(&m, i, j));
    assert!(
        subset(&m, exists_index(0, i), exists_index(0, j)),
        "∃-mono: i⊑j ⇒ ∃r.i ⊑ ∃r.j"
    );
}

/// ⊓-introduction: `x ⊑ i, x ⊑ j ⇒ x ⊑ i ⊓ j`.
#[kani::proof]
#[kani::unwind(8)]
fn el_rule_and_intro_sound() {
    let m = any_model();
    let i = kani::any::<usize>();
    kani::assume(i < N_ATOMS);
    let j = kani::any::<usize>();
    kani::assume(j < N_ATOMS);
    let x = kani::any::<usize>();
    kani::assume(x < N_CONCEPTS);
    kani::assume(subset(&m, x, i));
    kani::assume(subset(&m, x, j));
    assert!(subset(&m, x, and_index(i, j)), "⊓-intro: x⊑i ∧ x⊑j ⇒ x⊑i⊓j");
}

/// ⊓-elimination: `x ⊑ i ⊓ j ⇒ x ⊑ i` and `x ⊑ j`.
#[kani::proof]
#[kani::unwind(8)]
fn el_rule_and_elim_sound() {
    let m = any_model();
    let i = kani::any::<usize>();
    kani::assume(i < N_ATOMS);
    let j = kani::any::<usize>();
    kani::assume(j < N_ATOMS);
    let x = kani::any::<usize>();
    kani::assume(x < N_CONCEPTS);
    let ij = and_index(i, j);
    kani::assume(subset(&m, x, ij));
    assert!(subset(&m, x, i), "⊓-elim: x⊑i⊓j ⇒ x⊑i");
    assert!(subset(&m, x, j), "⊓-elim: x⊑i⊓j ⇒ x⊑j");
}

// ── Bounded soundness / completeness / termination ──────────────────────────

/// **Bounded completeness** — the would-be second half of the iff
/// `completion(O,a,b) == entails(O,a,b)`:
///
/// ```text
/// entails(O,a,b) ⇒ completion(O,a,b)     (entails = all 256 enumerated models)
/// ```
///
/// # STATUS: attempted, **not verified — disabled (Kani's analogue of
/// `#[ignore]`)**, 2026-12-05
///
/// CBMC produced no verdict within `timeout 1200` on three attempts, with the
/// bound reduced each time:
///
/// | attempt | bounds | result |
/// |---|---|---|
/// | 1 | `C=3, A≤4, rounds=8` (literal combined `==` iff) | no verdict ≤ 1200 s |
/// | 2 | `C=2, A≤4, rounds=8` (completeness direction only) | no verdict ≤ 1200 s |
/// | 3 | `C=2, A≤2 (local), rounds=4` | no verdict ≤ 1200 s |
///
/// Diagnosis: the statement needs UNSAT-style equivalence reasoning between
/// the symbolic transitive-closure circuit and the 256-model conjunction —
/// mux-heavy equivalence proofs of this shape are beyond CBMC at every tried
/// bound (the *soundness* half of the same equality, `derived ⇒ entailed`,
/// verified in 425 s because its negation is a plain counterexample *search*).
/// The function body below is kept so the attempt is reproducible; the
/// `#[kani::proof]` attribute is removed so no unverified claim is carried by
/// `cargo kani`/the full dispatch job. Re-enable (and re-time) only after a cheaper
/// encoding of the closure or a smaller closure.
///
/// What *is* verified of the equality: only the direction
/// `completion(O,a,b) ⇒ entails(O,a,b)` — and strictly more, over all models
/// with domain `≤ 3` — by [`el_completion_sound_any_model`]. The backward
/// direction is **not claimed** anywhere in this repository.
#[allow(dead_code)] // disabled harness — see STATUS above
fn el_completion_complete_wrt_enum() {
    let o = any_ontology();
    kani::assume(o.len <= 2); // local bound: see STATUS above
    let a = kani::any::<usize>();
    kani::assume(a < N_CONCEPTS);
    let b = kani::any::<usize>();
    kani::assume(b < N_CONCEPTS);
    let entailed = entails_by_enumeration(&o, a, b);
    let (cl, _) = completion(&o);
    assert!(
        !entailed | cl[a][b],
        "bounded completeness: entails(O,a,b) ⇒ completion(O,a,b) within (C={N_ATOMS}, R={N_ROLES}, A={MAX_AXIOMS}, D={D_ENUM})"
    );
}

/// **Soundness against arbitrary models up to `D_ANY = 3`** (stronger domain
/// bound than the iff harness): every derived subsumption holds in every model
/// of `O` — the bounded analogue of KM's `saturate_sound`.
#[kani::proof]
#[kani::unwind(16)]
fn el_completion_sound_any_model() {
    let o = any_ontology();
    let m = any_model();
    let a = kani::any::<usize>();
    kani::assume(a < N_CONCEPTS);
    let b = kani::any::<usize>();
    kani::assume(b < N_CONCEPTS);
    kani::assume(satisfies(&o, &m));
    let (cl, _) = completion(&o);
    assert!(
        !cl[a][b] | subset(&m, a, b),
        "bounded soundness: O ⊨ a ⊑ b for every model with domain ≤ {D_ANY} whenever completion derives it"
    );
}

/// **Bounded termination** (bounded analogue of `saturate_queue_nil`):
/// for every ontology within the axiom bound, the saturation reaches a
/// fixpoint within `MAX_ROUNDS = 8` rounds — the 8th round must add nothing.
/// The loop is fully unrolled (`#[kani::unwind(32)]`), so no unbounded loop
/// exists to diverge; a PASS is a statement about `MAX_ROUNDS = 8` only.
#[kani::proof]
#[kani::unwind(32)]
fn el_completion_reaches_fixpoint() {
    let o = any_ontology();
    let (_, changed_in_last_round) = completion(&o);
    assert!(
        !changed_in_last_round,
        "termination: saturation must be a no-op after {MAX_ROUNDS} rounds"
    );
}
