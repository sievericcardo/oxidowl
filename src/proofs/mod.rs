//! Kani formal verification harnesses for oxidowl.
//!
//! # Running proofs
//!
//! Install Kani:
//! ```sh
//! cargo install kani-verifier
//! cargo kani setup
//! ```
//!
//! Run all proofs:
//! ```sh
//! cargo kani
//! ```
//!
//! Run a specific harness:
//! ```sh
//! cargo kani --harness dep_set_new_is_empty
//! ```
//!
//! # Organisation
//!
//! | Module          | What is proved (all **bounded, not all-n**)                                                                 |
//! |-----------------|------------------------------------------------------------------------------------------------------------|
//! | `core`          | `DependencySet` algebraic laws (union, identity…)                                                           |
//! | `ontology`      | `IRI` round-trip and equality; `Class` distinctness                                                         |
//! | `owl_properties`| OWL 2 property characteristics flags and consistency invariants                                              |
//! | `owl_expressions`| OWL 2 `ClassExpression` algebraic invariants (OWL 2 Syntax §8)                                              |
//! | `owl_axioms`    | OWL 2 axiom structural invariants and SWRL rule safety                                                       |
//! | `rdf`           | RDF 1.1 `IRI`/`Individual`/`Ontology` foundational invariants                                               |
//! | `swrl`          | SWRL variable preservation and rule atom semantics                                                          |
//! | `abstract_el`   | **Symbolic (KM-shaped, bounded):** EL completion rule soundness (7 rules), soundness half of `completion ⟹ entails` (all models `D≤3`), fixpoint/termination bound — bounds `C=2` atoms, `R=1`, `A≤4`, domain `≤3`, `4` saturation rounds; the *completeness* half of the equality is **disabled, not claimed** (no CBMC verdict ≤1200 s — status table in the module docs) |
//! | `abstract_alc`  | **Symbolic (bounded):** ALC tableau rule soundness (`⊓ ⊔ ¬ ∃ ∀`, 5 rules), both ⊔ branches explored, tableau-construction soundness (the `tableau ⇒ model` half of the equality), fixpoint bound — bounds `8` concepts (depth ≤2, NNF), `R=1`, `A≤2`, nodes/domain `=3`, `40` rounds; the *completeness* half (tableau-vs-enumerated iff) is **disabled, not claimed** (no verdict ≤1200 s — status in module docs) |
//! | `blocking`      | **Symbolic (bounded):** F37 successor-correspondence blocking — cyclic `A ⊑ ∃R.A` witness bound, blocked ⇒ not expanded, `dl-035` nominal-distinct discriminator, fallback visited-set/budget bounded — bounds `N=4` nodes, `R=1` (chain cap `6`) |
//!
//! The three abstract-method modules state **bounded** theorems only
//! (`∀ inputs within the stated bounds`): a PASS at bound `B` says nothing
//! about `B+1`, and none of this is an all-`n`/Lean-grade proof. See
//! [`src/proofs/README.md`](README.md) for the exact bounds and the
//! manual-dispatch and local run commands.

pub mod abstract_alc;
pub mod abstract_el;
pub mod blocking;
pub mod core;
pub mod ontology;
pub mod owl_axioms;
pub mod owl_expressions;
pub mod owl_properties;
pub mod rdf;
pub mod swrl;
