//! Hypertableau engine (clause-driven hyperresolution over a `Tableau`-shaped
//! state) — design document: `docs/HYPERTABLEAU.md`.
//!
//! **M1 scope**: the Horn fragment only. Seeding reuses the traditional
//! [`Tableau`](crate::core::tableau::Tableau) axiom processing (ABox nominals,
//! `SameIndividual`/`DifferentIndividuals`, data successors,
//! `DatatypeValidator`) plus the DL clause set; the loop is a genuine
//! hyperresolution over a ground fact store — no completion-rule dispatch.
//!
//! Non-Horn input (disjunctive clauses), unsupported head shapes and budget
//! overruns yield [`HyperResult::Unknown`], which the factory falls back from
//! to the traditional engine (soundness first). The engine is **opt-in**
//! (`OXIDOWL_HYPER=1` or [`crate::core::reasoner::TableauFactory::create_for_consistency_hyper`]);
//! the factory default is unchanged.
//!
//! M2a ships disjunctive branching with snapshot choice points and undo
//! (see `src/core/tableau/hyper/branching.rs`); M2b adds real **union-label
//! branching**: a top-level `⊔` label (binary or n-ary, seeded or derived) is
//! split by a dedicated pre-pass in the saturation loop
//! (`engine::process_pending_unions`), never inside head application, so the
//! normal choice-point machinery handles it uniformly. Still deferred (see
//! `docs/HYPERTABLEAU.md` §9): equality disjunction heads, full negative ABox
//! facts, RBox characteristic/chain clauses as seeds (role clauses from the
//! existing compiler are already resolved), datatype facets/`DatatypeDefinition`
//! head-level ranges, cardinality (`≥n`/`≤n`) expansion, witness *reuse*, and
//! grounded per-disjunct clauses for free-variable subclass/equivalence union
//! heads (those clauses still yield `Unknown`). A union that only appears on an
//! anonymous existential witness also declines to `Unknown` (default-deny).

mod branching;
mod clause_index;
mod engine;
mod fact_store;
mod heads;
mod matcher;
mod model;
mod seeding;
mod support;
pub(crate) mod trail;

pub use engine::{HyperConfig, HyperResult, HyperStats, HyperTableauEngine};

/// Re-exported for tests and the factory: the trigger-predicate helpers.
pub use clause_index::{ClauseIndex, trigger_predicate};

/// Re-exported for tests: the ground fact store and fact vocabulary.
pub use fact_store::{Fact, GroundFactStore, InsertOutcome};

/// Re-exported for tests: bindings, terms and fingerprints.
pub use matcher::{Binding, Term, fingerprint};
