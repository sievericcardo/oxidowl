# `src/proofs/` — Kani harnesses

Two generations of harnesses live here:

| Generation | Modules | Character |
|---|---|---|
| Structural (103 harnesses) | `core`, `ontology`, `owl_axioms`, `owl_expressions`, `owl_properties`, `rdf`, `swrl` | concrete inputs — compiled unit tests with CBMC's memory-safety/panic/overflow checks attached |
| **Symbolic, bounded abstract methods (25 harnesses)** | `abstract_el`, `abstract_alc`, `blocking` | `kani::any()` + `kani::assume()` bounds + explicit `#[kani::unwind(n)]` — real bounded model checks over input spaces (the both-branches proof was split into 3 concrete harnesses, 23 → 25) |

> **Bounded, not all-n.** The three symbolic modules state theorems of the form
> `∀ inputs within the stated bounds` — a PASS at bound `B` says nothing about
> `B+1`. Nothing here is a Lean-grade unbounded proof, a per-answer guarantee,
> or a statement that "the reasoner is verified". These harnesses must never
> be claimed to prove unbounded termination, OWL 2 DL semantics, or per-answer
> correctness — that list of non-claims is part of the v3.0.0 verification
> record (removed with the docs purge).

## Running

Pinned toolchain (same as CI — `kani-verifier 0.65.0`):

```bash
cargo install --locked kani-verifier --version 0.65.0
cargo kani setup
cargo kani list                      # compile-checks every harness (128 total: 103 structural + 25 symbolic)
```

> **IRI intern pool under Kani.** With the `cache` feature enabled, `IRI::new`
> normally deduplicates strings through a global
> `OnceLock<DashMap<Box<str>, Weak<str>>>`. Kani cannot model that lock
> (`ptr_mask is not currently supported by Kani`), so the pool is compiled out
> under `cfg(kani)` and `IRI::new` allocates its `Arc<str>` directly — the same
> path as `--no-default-features`. Equality, hashing and ordering stay
> string-based, so no proof changes meaning; outside Kani the pool is unchanged.
> Measured effect: the six IRI-touching harnesses that previously FAILED or hit
> the 600 s cap now PASS in 20–37 s each; `dep_set_new_is_empty` and the
> `--no-default-features` control still PASS.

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

## CI policy — manual dispatch only, plus a curated rule-soundness slice in fast

CBMC cost makes the *heavy* symbolic harnesses unsuitable for per-PR CI
(`README.md` Kani section):

- **`.github/kani/fast.txt` (dispatch-only `kani-fast`/`kani-full`)** carries
  the **rule-soundness set** only — the 12 cheap `el_rule_*`/`alc_rule_*`
  harnesses (batch timings well inside the tier's 180 s/harness budget). Every
  other symbolic harness stays out of the fast tier.
- **`.github/kani/full.txt` (manual-dispatch-only `kani-full`)** carries **all
  128** of them (the snapshot is regenerated with `cargo kani list`); the
  full job re-discovers at runtime anyway. There is no scheduled/nightly
  trigger; the full job is a **5-way matrix**
  (`shard` 0..4): every shard re-discovers the sorted list and recomputes the
  SAME **cost-aware deterministic partition** — sort by descending documented
  upper-bound weight (then name), place into the least-loaded shard (ties →
  lowest index). Weights: 440 s `sound_construction` (re-derived 2026-12-14:
  385.55 s local × the repo's documented 485/427 = 1.136 CI/local factor =
  438 s, rounded up to a 440 s upper bound), 215/286/93 s
  for `reaches_fixpoint` / `blocking_cyclic_chain_bounded` / `blocking_fallback_
  visited_budget_bounded`, 175/121/95 s for the three both-branches proofs; any
  other symbolic harness 180 s (the fast-tier ceiling), structural 37 s (the
  documented ceiling). Total 8476 s over 128 harnesses → loads
  1698/1698/1707/1696/1677 s, counts 25/26/26/25/26; worst shard **2** at
  1707 s = 42.1 % of 4050 s at 1× and 84.3 % at 2× (4 shards gave 2133 s =
  52.7 %, so they failed the 50 % gate). No harness is skipped, every shard
  fails closed, and a failure names its shard in the job name. Per-shard
  limits: 600 s deadline/harness (justified by the 440 s re-derived upper
  bound, 1.36× headroom),
  4050 s in-step budget, 90 min job cap; the `full.txt` drift warning is emitted
  once (shard 0). Each harness runs in its own process group with a whole-tree
  TERM→KILL on expiry plus an exact-name `cbmc`/`kani-compiler`/`cargo-kani`
  sweep, and a 12 GiB `ulimit -v` (measured peak RSS ≤ 8.67 GiB); exceeding it
  fails that named harness. `fail-fast: false` lets every shard report, and any
  shard failure fails the workflow.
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
| `alc_tableau_or_branch_a_clashes` | root `{A ⊔ B}`, pick `A` ⇒ clash (`None`) against `A ⊑ ¬A` | **PASS** (89 / 95 s in two runs 2026-12-12; 2.59 GB peak RSS) |
| `alc_tableau_or_branch_b_survives` | root `{A ⊔ B}`, pick `B` ⇒ consistent (`Some`) | **PASS** (108 / 121 s in two runs; 4.44 GB peak RSS) |
| `alc_tableau_or_both_branches_clash` | root `{A ⊔ B, ¬A, ¬B}`, both picks ⇒ `None` | **PASS** (158 / 175 s in two runs; 2.76 GB peak RSS) |
| `alc_tableau_sound_construction` | soundness direction: `Some(m)` ⇒ `m` realises the root and satisfies the axioms | **PASS** (385.55 s measured 2026-12-14 at `unwind(45)`; 8.04 GB peak RSS; was 520.96 s / 6.21 GB at `unwind(70)` and exceeded the 600 s CI cap) |
| `alc_tableau_reaches_fixpoint` | saturation is a no-op after round 40 | **PASS** (211 s measured; 3.80 GB peak RSS — older docs said 215 s) |
| `alc_tableau_iff_bounded_semantics` | completeness direction: `∃` bounded model ⇒ tableau finds it | **DISABLED — no verdict ≤ 1200 s (attempt recorded in module docs); not claimed** |

All timings above are wall clock from `/usr/bin/time -l cargo kani --harness
…` with Kani 0.65.0 on this macOS **aarch64** host (2026-12-12, with
`alc_tableau_sound_construction` re-measured 2026-12-14). The CI budget is based
on the **re-derived 440 s upper bound** for `alc_tableau_sound_construction`
(385.55 s local after tightening `unwind(70) → unwind(45)`, × the repo's
previously documented 485/427 = 1.136 CI/local factor = 438 s, rounded up) and
on documented upper bounds, NOT on an unmeasured x86_64 slowdown factor:
600 s per-harness is 1.36× that upper bound. The 5-shard partition is verified
at 1× (42.1 % of budget) and at 2× (84.3 %).

**Unwind bound (`alc_tableau_sound_construction`, 2026-12-14):** `unwind(70)`
was ~25 redundant unwinds beyond what the property reaches — the saturation
loop needs 41 (40 rounds + exit), `ext_of_state`/∃/∀ loops ≤ `NB = 3`, the axiom
loop ≤ `MAX_AXIOMS = 2`, `ext_table` ≤ `D_ANY = 3`, and the root-realisation
assertion loop = `N_CONCEPTS = 8`. The three `alc_tableau_or_*` harnesses
already machine-check the same `tableau_search` at `unwind(45)`. Tightening the
bound changes no assertion, assumption or input scope; measured **520.96 s →
385.55 s** locally (peak RSS 6.21 → 8.04 GB, comfortably under the 12 GiB CI
cap). No harness was split, dropped or ignored, and `.github/kani/full.txt`
keeps its 128 entries unchanged.

**Harness-design note (counterexample → concrete picks → split for budget):**
the first version of the both-branches harness used an internal `kani::any()`
for the ⊔ choice, so `is_some()` was required to hold for *both* choices and
Kani rightly returned a FAILURE (the `A` branch legitimately clashes). The ⊔
choice became a `tableau_search(..., picks)` parameter so each branch could be
enumerated concretely. That single harness then made **four sequential
`tableau_search` calls** (40 rounds each) and measured **510 s** locally — over
the CI cap once any runner slowdown is applied — so on 2026-12-12 it was split
into the three harnesses above, one per asserted fact. Every claim from the old
doc comment survives on one of them, no assertion was dropped, no
`kani::assume` was added, and `#[kani::unwind(45)]` is the minimal sufficient
value (40 saturation rounds + 1 to observe loop exit; all inner loops ≤ 3).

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
| `blocking_cyclic_chain_bounded` | cyclic `A ⊑ ∃R.A` creates no witness beyond 4 (cap is 6 — the bound is earned by blocking) | **PASS** (47 s measured 2026-12-12; 2.58 GB peak RSS — the older 286 s figure predates the restructure recorded in the harness docs) |
| `blocking_unblocked_chain_hits_cap` | non-vacuity: without blocking the chain hits the cap | **PASS** |
| `blocking_blocked_node_not_expanded` | blocked ⇒ expansion adds nothing (no un-block-and-drain path) | **PASS** |
| `blocking_nominal_distinct_not_blocked` | `dl-035` side: owes `∃p.{spy}` + known-distinct ⇒ not blocked | **PASS** |
| `blocking_cyclic_covered_stays_blocked` | cyclic side: class-filler + covered ⇒ stays blocked | **PASS** |
| `blocking_fallback_visited_budget_bounded` | probes ≤ budget ≤ `N`, budget conservation, returned blocker is textbook-valid | **PASS** (93 s) |

The five predicate/chain companions were previously reported PASS in a 126 s
batch (figure carried from an earlier pass, not re-measured on 2026-12-12);
the chain harness was the expensive one because it drives the full
correspondence walk — re-measured at **47 s** on 2026-12-12 after the
bounded-down restructure —
three bounded-down iterations are recorded in its harness docs
(index-symbolic slot writes → concrete slots; 64-bit multiply select in the
walk → mask select; multi-round re-scan → single sequential pass; `NODE_CAP`
16 → 8 → 6; roles 2 → 1).

**Not proved:** unbounded termination of `executor.rs` (K3 risk note: *a pass at B=6 is weak evidence*) — this module
verifies an abstract decision procedure, not the 6.8k-line executor.

## Maintenance

- New harness: add the file/fn, update the table in this README and in
  `src/proofs/mod.rs`, regenerate `.github/kani/full.txt` (`cargo kani list`),
  and **never** put a slow symbolic harness in `fast.txt`.
- Keep every loop in these modules branch-free and concrete-trip (see the
  module docs); a symbolic `if`/`||` inside a loop forks CBMC's path tree
  exponentially.
- Budget: target ≤ 60 s per harness (target budget, Stage A.3),
  hard ceiling 1200 s per manual invocation; if a bound makes CBMC miss the
  budget, **lower the bound and say so** — never keep an unverified claim.
