# `src/proofs/` — Kani harnesses

Two generations of harnesses live here:

| Generation | Modules | Character |
|---|---|---|
| Structural (103 harnesses) | `core`, `ontology`, `owl_axioms`, `owl_expressions`, `owl_properties`, `rdf`, `swrl` | concrete inputs — compiled unit tests with CBMC's memory-safety/panic/overflow checks attached (`docs/VERIFICATION.md` §4.1) |
| **Symbolic, bounded abstract methods (25 harnesses)** | `abstract_el`, `abstract_alc`, `blocking` | `kani::any()` + `kani::assume()` bounds + explicit `#[kani::unwind(n)]` — real bounded model checks over input spaces (`docs/VERIFICATION.md` §6) |

> **Bounded, not all-n.** The three symbolic modules state theorems of the form
> `∀ inputs within the stated bounds` — a PASS at bound `B` says nothing about
> `B+1`. Nothing here is a Lean-grade unbounded proof, a per-answer guarantee,
> or a statement that "the reasoner is verified". See `docs/VERIFICATION.md`
> §6.2 for the full list of things these harnesses must never be claimed to do.

## Running

Pinned toolchain (same as CI — see `docs/KANI.md` §4):

```bash
cargo install --locked kani-verifier --version 0.65.0
cargo kani setup
cargo kani list                      # compile-checks every harness (128 total)
```

One harness (the CI-style manual command; use a generous timeout — CBMC cost):

```bash
timeout 1200 cargo kani --harness proofs::abstract_el::el_completion_complete_wrt_enum
```

A whole module (multiple `--harness` flags in one invocation):

```bash
timeout 1200 cargo kani \
  --harness proofs::abstract_el::el_rule_subclass_sound \
  --harness proofs::abstract_el::el_rule_exists_rhs_sound \
  --harness proofs::abstract_el::el_rule_exists_lhs_sound \
  --harness proofs::abstract_el::el_rule_and_axiom_sound \
  --harness proofs::abstract_el::el_rule_exists_monotone_sound \
  --harness proofs::abstract_el::el_rule_and_intro_sound \
  --harness proofs::abstract_el::el_rule_and_elim_sound
```

## CI policy — nightly/manual, plus a curated rule-soundness slice in fast

CBMC cost makes the *heavy* symbolic harnesses unsuitable for per-PR CI
(`README.md` Kani section, `docs/KANI.md` §5):

- **`.github/kani/fast.txt` (per-PR `kani-fast`)** carries the **rule-soundness
  set** only — the 12 cheap `el_rule_*`/`alc_rule_*` harnesses (batch timings
  well inside the tier's 180 s/harness budget). Every other symbolic harness
  stays out of the fast tier.
- **`.github/kani/full.txt` (nightly `kani-full`)** carries **all** of them
  (the snapshot is regenerated with `cargo kani list`, `docs/KANI.md` §6); the
  nightly re-discovers at runtime anyway.
- The two **disabled** harnesses (`el_completion_complete_wrt_enum`,
  `alc_tableau_iff_bounded_semantics`) carry no `#[kani::proof]` and therefore
  appear in neither list — they make no claim.
- Local full-suite runs: `cargo kani` (slow) — never as a pre-PR step.

## The symbolic modules and their exact bounds

### `abstract_el` — abstract EL completion (KM's simplest method)

A depth-1 EL universe and an executable completion procedure, plus a *direct
finite semantics* (arbitrary atom extensions and role relations over a small
domain; `entails(O, a, b)` decided by full model enumeration).

| Bound | Value |
|---|---|
| concept names `C` | 2 (a 3-atom/15-concept closure exceeded the CBMC budget — bound lowered) |
| roles `R` | 1 |
| axioms `A` | ≤ 4 (`SubClassOf`/`EquivalentClasses` over the 8-concept universe) |
| domain (soundness) | ≤ 3 |
| domain (enumeration) | exactly 2 ⇒ all models with domain ≤ 2 (padding lemma, module docs) |
| saturation rounds | 4 (the 4th must be a no-op; bound lowered from 8 for CBMC budget) |

| Harness | Statement (bounded) | Status |
|---|---|---|
| `el_rule_subclass_sound` | CR1 `A ⊑ B`: premises ⇒ conclusion in every model `D ≤ 3` | **PASS** |
| `el_rule_exists_rhs_sound` | CR2 `A ⊑ ∃R.B` | **PASS** |
| `el_rule_exists_lhs_sound` | CR3 `∃R.B ⊑ C` | **PASS** |
| `el_rule_and_axiom_sound` | CR4 `A ⊑ B ⊓ C` ⇒ both subsumptions | **PASS** |
| `el_rule_exists_monotone_sound` | `B ⊑ C ⇒ ∃r.B ⊑ ∃r.C` | **PASS** |
| `el_rule_and_intro_sound` / `el_rule_and_elim_sound` | ⊓ introduction/elimination | **PASS** |
| `el_completion_sound_any_model` | soundness half of the equality: every derived subsumption holds in every model with `D ≤ 3` (⊇ the 256 enumerated models) | **PASS** |
| `el_completion_reaches_fixpoint` | saturation is a no-op after round 4 | **PASS** |
| `el_completion_complete_wrt_enum` | completeness half: `entails(O,a,b) ⇒ completion(O,a,b)` | **DISABLED — no verdict ≤ 1200 s at three bound configs (attempt table in the module docs); not claimed** |

**Status of `completion == entails`:** only the soundness implication
`completion ⇒ entails` is verified (strictly more: all models `D ≤ 3`). The
completeness implication is attempted-but-undecidable-by-CBMC within budget —
**disabled, not claimed**. The equality as a whole is therefore **not**
claimed anywhere.

**Not proved:** any claim for `C ≥ 3`, `R ≥ 2`, `A ≥ 5`, or domain
≥ 3; faithfulness of the hand-encoded semantics to the OWL 2 direct semantics.

### `abstract_alc` — small ALC tableau core (`⊓ ⊔ ¬ ∃ ∀`)

8-concept depth-2 NNF universe (`A`, `B`, `¬A`, `¬B`, `A⊓B`, `A⊔B`,
`∃r.(A⊓B)`, `∀r.A`), symbolic tableau (`NB = 3` nodes, witness reuse before
fresh nodes), and a bounded-semantics decider by full enumeration.

| Bound | Value |
|---|---|
| concepts / universe | 2 names, 8 concepts (depth ≤ 2, NNF) |
| roles | 1 |
| axioms | ≤ 2, `lhs ≤ 6` (no `∀`-LHS), `rhs ≠ 5` (documented in module docs) |
| domain (carrier sizes) | 1..=3 in `semantic_sat` (enumeration used only by the disabled iff harness); ≤ 3 in rule soundness (tableau nodes = 3) |
| ⊔ choices | root only (≤ 1 ⇒ ≤ 2 branches, both explored) |
| saturation rounds | 40 (≤ 39 monotone state additions ⇒ the 40th must be a no-op) |

| Harness | Statement (bounded) | Status |
|---|---|---|
| `alc_rule_and_sound` / `alc_rule_or_sound` / `alc_rule_clash_sound` | ⊓, ⊔, ¬(clash) rule soundness over all models `D ≤ 3` | **PASS** |
| `alc_rule_exists_sound` / `alc_rule_forall_sound` | ∃ witness exists / ∀ propagation | **PASS** |
| `alc_tableau_or_explores_both_branches` | branch `A` clashes (`None`) + branch `B` survives (`Some`) on one config; both clash on another | **PASS** (after fixing the harness — see below) |
| `alc_tableau_sound_construction` | soundness direction: `Some(m)` ⇒ `m` realises the root and satisfies the axioms (485 s) | **PASS** |
| `alc_tableau_reaches_fixpoint` | saturation is a no-op after round 40 (215 s) | **PASS** |
| `alc_tableau_iff_bounded_semantics` | completeness direction: `∃` bounded model ⇒ tableau finds it | **DISABLED — no verdict ≤ 1200 s (attempt recorded in module docs); not claimed** |

**Harness-design note (found by a real counterexample):** the first version of
`alc_tableau_or_explores_both_branches` used an internal `kani::any()` for the
⊔ choice, so `is_some()` was required to hold for *both* choices and Kani
rightly returned a FAILURE (the `A` branch legitimately clashes). The ⊔ choice
is now a `tableau_search(..., picks)` parameter, letting each branch be
enumerated concretely; the current harness passes.

**Not proved:** anything beyond 3 nodes/domain, 2 axioms, 1 role, the stated
concept universe; the *completeness* direction of the tableau-vs-semantics
equality (disabled above); rule-for-rule correspondence with
`src/core/tableau/executor.rs` (inspection obligation, KM `CHECKERS-ON.md`
boundary).

### `blocking` — F37 successor-correspondence blocking

Transliteration of the blocking decision in `src/core/tableau/executor.rs`
(textbook subset direction + existing-successor correspondence + the
`existential_obligations_covered` discriminator), on an abstract tableau.

| Bound | Value |
|---|---|
| nodes (predicate harnesses) | `N = 4` |
| cyclic chain | hard cap 6 (lowered 16→8→6 — CBMC budget), asserted witness bound `CHAIN_BOUND = 4` (actual: 2) |
| concepts / roles | 4 / 1 (roles lowered from 2 for CBMC budget) |
| fallback scan | ≤ `N` candidates, visited-set `(node, candidate)` bit matrix, budget ≤ `N` |

| Harness | Statement (bounded) | Status |
|---|---|---|
| `blocking_cyclic_chain_bounded` | cyclic `A ⊑ ∃R.A` creates no witness beyond 4 (cap is 6 — the bound is earned by blocking) | **PASS** (286 s; see the restructure note in the harness docs) |
| `blocking_unblocked_chain_hits_cap` | non-vacuity: without blocking the chain hits the cap | **PASS** |
| `blocking_blocked_node_not_expanded` | blocked ⇒ expansion adds nothing (no un-block-and-drain path) | **PASS** |
| `blocking_nominal_distinct_not_blocked` | `dl-035` side: owes `∃p.{spy}` + known-distinct ⇒ not blocked | **PASS** |
| `blocking_cyclic_covered_stays_blocked` | cyclic side: class-filler + covered ⇒ stays blocked | **PASS** |
| `blocking_fallback_visited_budget_bounded` | probes ≤ budget ≤ `N`, budget conservation, returned blocker is textbook-valid | **PASS** (93 s) |

All five predicate/chain companions PASS in a 126 s batch; the chain harness is
the expensive one (286 s solo) because it drives the full correspondence walk —
three bounded-down iterations are recorded in its harness docs
(index-symbolic slot writes → concrete slots; 64-bit multiply select in the
walk → mask select; multi-round re-scan → single sequential pass; `NODE_CAP`
16 → 8 → 6; roles 2 → 1).

**Not proved:** unbounded termination of `executor.rs` (K3 risk note,
`docs/VERIFICATION.md` §6.5: *a pass at B=6 is weak evidence*) — this module
verifies an abstract decision procedure, not the 6.8k-line executor.

## Maintenance

- New harness: add the file/fn, update the table in this README and in
  `src/proofs/mod.rs`, regenerate `.github/kani/full.txt` (`docs/KANI.md` §6),
  and **never** put a slow symbolic harness in `fast.txt`.
- Keep every loop in these modules branch-free and concrete-trip (see the
  module docs); a symbolic `if`/`||` inside a loop forks CBMC's path tree
  exponentially.
- Budget: target ≤ 60 s per harness (`docs/VERIFICATION.md` §5 Stage A.3),
  hard ceiling 1200 s per manual invocation; if a bound makes CBMC miss the
  budget, **lower the bound and say so** — never keep an unverified claim.
