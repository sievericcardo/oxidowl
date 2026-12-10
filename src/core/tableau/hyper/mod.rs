//! Hypertableau engine (clause-driven hyperresolution over a `Tableau`-shaped
//! state) — design document: `wiki backend/oxidowl-hypertableau-design`.
//!
//! **M1 scope**: the Horn fragment only. Seeding reuses the traditional
//! [`Tableau`](crate::core::tableau::Tableau) axiom processing (`ABox` nominals,
//! `SameIndividual`/`DifferentIndividuals`, data successors,
//! `DatatypeValidator`) plus the DL clause set; the loop is a genuine
//! hyperresolution over a ground fact store — no completion-rule dispatch.
//!
//! Non-Horn input (disjunctive clauses), unsupported head shapes and budget
//! overruns yield [`HyperResult::Unknown`], which the factory falls back from
//! to the traditional engine (soundness first). The engine is **opt-in**:
//! `OXIDOWL_HYPER=1` (or `true`) selects it, and the product default is the
//! traditional engine (owner ruling 2026-12-01 — on the W3C OWL 2 DL corpus
//! the traditional engine is the more correct of the two). The explicit
//! [`crate::core::reasoner::TableauFactory::create_for_consistency_hyper`]
//! constructor bypasses the env predicate and always builds hyper.
//!
//! M2a ships disjunctive branching with undo (E24 Phase C uses trail marks;
//! a `debug_assertions`-only `BranchSnapshot` dual-run verifies every
//! backtrack — see `src/core/tableau/hyper/branching.rs`); M2b ships real
//! **union-label branching**: a top-level `⊔` label (binary or n-ary, seeded
//! or derived) is split by a dedicated pre-pass in the saturation loop
//! (`engine::process_pending_unions`), never inside head application, so the
//! normal choice-point machinery handles it uniformly — including a
//! multi-individual nominal `{a,b,…}` label, which splits into single-name
//! merges.
//!
//! # Declared fragment (R1 — the machine-checkable half is
//! `tests/hypertableau_fragment_table_tests.rs`, 74 rows)
//!
//! Two layers, both part of the contract (a decline always falls back to the
//! traditional engine, which answers):
//!
//! * **pre-scan** `fragment.rs` — axiom level, runs before any engine work on
//!   the product path (`HyperTableauRunner::build`, the oracle probes);
//! * **label/clause guard** `support.rs::unsupported_class_predicate` —
//!   static via `scan_unsupported` at construction, dynamic in
//!   `heads::add_class`; the union/nominal split is
//!   `support::split_union` → `engine::process_pending_unions`.
//!
//! | construct | shape | decided / declined | guard site | fixture |
//! |---|---|---|---|---|
//! | named class, `¬A`, `⊤`/`⊥` | any position | **decided** (duality clash) | label guard | fragment-table `abox_negative_class_assertion_*` |
//! | intersection / union labels | top level, named carrier | **decided** (split pre-pass) | `split_union` | `union_head_tbox_clash`, `mixed_nested_union_under_intersection` |
//! | union label | anonymous witness | declined | `process_pending_unions` | `union_on_anonymous_witness` |
//! | `∃R.C` / `∀R.C` | simple role | **decided** | `expand_label` | `existential_*`, `universal_instantiation_clash` |
//! | restriction over `top/bottomObjectProperty` | any | declined | label guard + pre-scan | `top/bottom_object_property_restriction` |
//! | object cardinalities `≥n`/`≤n`/`=n`, negated duals, body position, inverse/complex/nominal fillers | bound ≤ `MAX_CARDINALITY_BOUND`, no chain role | **decided** (E22 closed) | `check_cardinality_constraints`, `process_body_cardinality_clauses` | fragment-table `card_*` rows, `hypertableau_fragment_tests` `card_*` |
//! | cardinality over a property chain / above the cap | any | declined | label guard + pre-scan | `property_chain_in_cardinality`, `cardinality_bound_above_cap` |
//! | data cardinalities `≥d`/`≤d`/`=d` | simple datatype | engine **decides** small shapes; product **declines** (measured W3C timeout family: all 14 fixtures burn an 8 s release budget) | pre-scan `data cardinality restriction` | `data_cardinality_boolean_bound`, `complex_data_range_counting` |
//! | data existential/universal/`DataHasValue` | any | declined | pre-scan + opaque label | `data_existential_restriction`, `data_universal_with_violating_told_value_declines` |
//! | single nominal `{a}` | named carrier, seeded or derived | **decided** (merge; seeded labels via `heads::apply_seeded_nominal_merges`) | `heads::add_class` | `single_nominal_head_forces_merge_clash` |
//! | multi nominal `{a,b,…}` positive | named carrier | **decided** (top-level split into merges) | `split_union` | `multi_nominal_consistent/inconsistent/wide_six_members` |
//! | multi nominal | witness / negated | declined | `add_class`, label guard, pre-scan | `multi_nominal_in_restriction_filler`, `negated_multi_nominal` |
//! | `ObjectHasValue` | any | declined (seeded label renders opaque) | pre-scan + label guard | `hasvalue_axiom`, `hasvalue_tbox_only_never_bites` (vacuous) |
//! | `ObjectHasSelf` | any | declined (no `Self` clause) | pre-scan + label guard | `hasself_axiom` |
//! | negated composites `¬∃`/`¬∀`/`¬(…⊓…)`/`¬(…⊔…)`, double negation | any | declined (`expand_label` has no complement case) | label guard + pre-scan | `negated_*_label`, `double_negation_label` |
//! | negated plain class / negated single nominal / negated cardinality | any | **decided** (duality / dualised requirement) | label guard | `card_negated_ge_two_dualises`, m2c `negated_single_nominal_clashes_on_merge` |
//! | RBox atoms (characteristics, chains, inverse/equivalent/disjoint properties, domain/range) | told axioms | **decided** | clause set + matcher | fragment-table `rbox_*`, m2b `rbox_*_interaction` |
//! | ABox atoms: class/property/data assertions, negative assertions, `Same`/`DifferentIndividuals`, `HasKey` | ground | **decided** | seeding + clause set | fragment-table `abox_*`, m2b `haskey_*` |
//! | SWRL `Rule` | any | declined (non-safe/builtin rules are dropped at compilation) | pre-scan + `engine::new` | `swrl_rule_declines_on_both_layers_*` |
//! | top/bottom role atoms in clauses | any | declined | `scan_unsupported` | (unit: `support.rs`) |
//! | the `026/027` transitive + sub-property + `∀`-over-restriction interaction | cross-axiom | declined (product pre-scan) | `fragment::unsupported_axiom_interaction` | `hypertableau_fast_decline_tests` |
//!
//! `EngineDecides` rows (data cardinality, single-nominal restriction filler,
//! `≥2 R.{a}`) document the deliberate two-layer boundary: the engine's own
//! fragment is wider than the product pre-scan, which declines measured
//! timeout/spy-point families before any engine work. Declined rows assert
//! **both** layers plus the recorded traditional fallback verdict (gate §6).
//!
//! Invariants: choice points only at the resumable top level (R6 — no
//! `push_branch` outside `engine.rs`, pinned by
//! `choice_points_are_never_created_mid_head_application`), no mutation inside
//! `debug_assert!` (R7 — pinned by `no_mutation_inside_debug_assert`, and the
//! rollback paths are exercised by `cargo test --release` via
//! `hypertableau_trail_property_tests`). Existential witnesses are
//! **fresh-only** (no activation-identical reuse — verdict-neutral, a
//! performance item); blocking is the traditional subset/equality checker
//! rebuilt on rollback (`branching::backtrack`).

mod branching;
mod clause_index;
mod engine;
mod fact_store;
pub(crate) mod fragment;
mod heads;
mod matcher;
mod model;
mod oracle;
mod seeding;
mod support;
pub(crate) mod trail;

/// Hidden bridge that lets the E24 trail property integration test drive the
/// journal from a separate crate. Test-only surface: no engine behaviour, no
/// runtime call sites. Present in release builds because
/// `cargo test --release --test hypertableau_trail_property_tests` builds the
/// library without `cfg(test)`.
#[doc(hidden)]
pub mod test_support;

pub use engine::{HyperConfig, HyperResult, HyperStats, HyperTableauEngine};

/// M3 phase 3: the hyper engine's [`SubsumptionOracle`] implementation
/// (`wiki backend/oxidowl-hypertableau-design` §14.1). Crate-internal query seam; never part of
/// the public API.
///
/// [`SubsumptionOracle`]: crate::core::reasoner::subsumption_oracle::SubsumptionOracle
pub(crate) use oracle::HyperSubsumptionOracle;

/// Re-exported for tests and the factory: the trigger-predicate helpers.
pub use clause_index::{ClauseIndex, trigger_predicate};

/// Re-exported for tests: the ground fact store and fact vocabulary.
pub use fact_store::{Fact, GroundFactStore, InsertOutcome};

/// Re-exported for tests: bindings, terms and fingerprints.
pub use matcher::{Binding, Term, fingerprint};
