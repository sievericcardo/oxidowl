//! Hypertableau engine (clause-driven hyperresolution over a `Tableau`-shaped
//! state) — design document: `docs/HYPERTABLEAU.md`.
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
//! backtrack — see `src/core/tableau/hyper/branching.rs`); M2b adds real **union-label
//! branching**: a top-level `⊔` label (binary or n-ary, seeded or derived) is
//! split by a dedicated pre-pass in the saturation loop
//! (`engine::process_pending_unions`), never inside head application, so the
//! normal choice-point machinery handles it uniformly. Still deferred (see
//! `docs/HYPERTABLEAU.md` §9): equality disjunction heads, full negative `ABox`
//! facts, `RBox` characteristic/chain clauses as seeds (role clauses from the
//! existing compiler are already resolved), datatype facets/`DatatypeDefinition`
//! head-level ranges, cardinality (`≥n`/`≤n`) expansion, witness *reuse*, and
//! grounded per-disjunct clauses for free-variable subclass/equivalence union
//! heads (those clauses still yield `Unknown`). A union that only appears on an
//! anonymous existential witness also declines to `Unknown` (default-deny).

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
/// (`docs/HYPERTABLEAU.md` §14.1). Crate-internal query seam; never part of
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
