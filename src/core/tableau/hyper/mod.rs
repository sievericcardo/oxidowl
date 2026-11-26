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
//! Deferred to M2 (see `docs/HYPERTABLEAU.md` §9): disjunction backtracking
//! and choice points, equality disjunction heads, full negative ABox facts,
//! RBox characteristic/chain clauses as seeds (role clauses from the existing
//! compiler are already resolved), datatype facets/`DatatypeDefinition`
//! head-level ranges, cardinality (`≥n`/`≤n`) expansion, witness *reuse*,
//! and undo/trailing for backtracking.

mod branching;
mod clause_index;
mod engine;
mod fact_store;
mod heads;
mod matcher;
mod model;
mod seeding;

pub use engine::{HyperConfig, HyperResult, HyperStats, HyperTableauEngine};

/// Re-exported for tests and the factory: the trigger-predicate helpers.
pub use clause_index::{ClauseIndex, trigger_predicate};

/// Re-exported for tests: the ground fact store and fact vocabulary.
pub use fact_store::{Fact, GroundFactStore, InsertOutcome};

/// Re-exported for tests: bindings, terms and fingerprints.
pub use matcher::{Binding, Term, fingerprint};
