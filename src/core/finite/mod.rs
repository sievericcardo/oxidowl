//! Sound finite-model pre-check for the reasoning entry points.
//!
//! [`decide`] answers with a **proven** verdict or nothing at all:
//!
//! * [`Decision::Inconsistent`] — the ontology has no model (finite
//!   counting over the pigeonhole network, or a propositional clash);
//! * [`Decision::EmptyClasses`] — the listed named classes are empty in
//!   every model, i.e. `C ⊑ owl:Nothing` holds;
//! * `None` — nothing was proven; the caller **must** fall back to the
//!   tableau. The pre-check never guesses: an unsatisfiable-fragment
//!   overflow, a cap, or an arithmetic overflow all degrade to `None`.
//!
//! Two independent sub-checks run:
//!
//! 1. [`cardinality`] — bounded integer linear system over named-class
//!    cardinalities (equalities along *total* bijections, disjoint-union
//!    sums, nominal upper/lower bounds), decided by Fourier–Motzkin over
//!    the rationals ([`lp`]);
//! 2. [`propositional`] — named-class clauses (`C ⊑ ⋂(Aᵢ⊔Bᵢ)`,
//!    `DisjointClasses`, …) with asserted-member seeds and `∃`/`∀`
//!    shared-witness propagation, decided by a bounded DPLL.
//!
//! Both are engine-agnostic and run **before** the tableau, which is what
//! makes the OR-explosion fixtures (`WebOnt-description-logic-040`,
//! `one=two`) decidable inside the harness timeout.
//!
//! # Integration contract
//!
//! Callers must treat `Some(_)` as a proof and `None` as "ask the tableau":
//!
//! * `Reasoner::is_consistent` — `Some(Inconsistent)` ⇒ `false`;
//! * `Reasoner::check_entailment` for `C ⊑ owl:Nothing` — `Some(Inconsistent)`
//!   or `Some(EmptyClasses)` containing `C` ⇒ entailed.

mod cardinality;
mod lp;
mod propositional;

use crate::ontology::{IRI, ObjectPropertyExpression, Ontology};

/// A verdict **proven** by the finite-model pre-check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Proven: the ontology has no model.
    Inconsistent,
    /// Proven: the listed named classes are empty in every model
    /// (`C ⊑ owl:Nothing`). Only returned when [`Decision::Inconsistent`]
    /// was not proven (inconsistency subsumes every emptiness).
    EmptyClasses(Vec<IRI>),
}

/// Run the finite-model pre-check over `ontology`.
///
/// Returns `Some(decision)` only when a proof was found; `None` means the
/// caller must fall back to the tableau (fragment not recognised, resource
/// caps hit, or simply nothing to prove).
#[must_use]
pub fn decide(ontology: &Ontology) -> Option<Decision> {
    if ontology.axioms().is_empty() {
        return None;
    }
    // Cheap propositional pass first: it decides the OR-explosion fixtures
    // without touching the linear solver.
    if propositional::proves_inconsistent(ontology) {
        return Some(Decision::Inconsistent);
    }
    let counting = cardinality::extract(ontology)?;
    if counting.inconsistent() {
        return Some(Decision::Inconsistent);
    }
    let empties = counting.empty_classes()?;
    if empties.is_empty() {
        None
    } else {
        Some(Decision::EmptyClasses(empties))
    }
}

/// Key of a simple object-property expression: `p` for a named role, `^p`
/// for its inverse. Property chains have no key (never reasoned about here).
pub(crate) fn role_key(property: &ObjectPropertyExpression) -> Option<String> {
    match property {
        ObjectPropertyExpression::ObjectProperty(p) => Some(p.iri.as_str().to_string()),
        ObjectPropertyExpression::InverseObjectProperty(p) => Some(format!("^{}", p.iri.as_str())),
        ObjectPropertyExpression::PropertyChain(_) => None,
    }
}

/// The named property behind a role key (`^p` → `p`).
pub(crate) fn base_role(key: &str) -> &str {
    key.strip_prefix('^').unwrap_or(key)
}

/// The inverse of a role key (`p` → `^p`, `^p` → `p`).
pub(crate) fn inverse_role(key: &str) -> String {
    if let Some(rest) = key.strip_prefix('^') {
        rest.to_string()
    } else {
        format!("^{key}")
    }
}

#[cfg(test)]
mod tests {
    use crate::ontology::IRI;
    use crate::parsers::parse_functional;

    use super::{Decision, decide};

    /// `A ⊑ ⊥` with `A(x)` asserted: both sub-checks must agree the
    /// ontology is inconsistent (member of an empty class).
    #[test]
    fn asserted_member_of_nothing_is_inconsistent() {
        let ontology = parse_functional(
            "Prefix(:=<http://example.org/f>)\n\
             Prefix(owl:=<http://www.w3.org/2002/07/owl#>)\n\
             Declaration(Class(:A))\n\
             Declaration(Individual(:x))\n\
             SubClassOf(:A owl:Nothing)\n\
             ClassAssertion(:A :x)\n",
        )
        .expect("functional syntax parses");
        assert_eq!(
            decide(&ontology),
            Some(Decision::Inconsistent),
            "A ⊑ ⊥ and A(x) ⇒ no model"
        );
    }

    /// An ontology outside both fragments returns `None` (fallback), never
    /// a guessed verdict.
    #[test]
    fn undecided_ontology_returns_none() {
        let ontology = parse_functional(
            "Prefix(:=<http://example.org/f>)\n\
             Declaration(Class(:A))\n\
             Declaration(Class(:B))\n\
             SubClassOf(:A :B)\n",
        )
        .expect("functional syntax parses");
        assert_eq!(decide(&ontology), None);
    }

    /// `A ≡ B` with `DisjointClasses(A B)`: both classes are empty, but the
    /// ontology itself is consistent — emptiness must not be reported as
    /// inconsistency (the coherence/consistency distinction).
    #[test]
    fn empty_class_is_reported_without_inconsistency() {
        let ontology = parse_functional(
            "Prefix(:=<http://example.org/f>)\n\
             Declaration(Class(:A))\n\
             Declaration(Class(:B))\n\
             DisjointClasses(:A :B)\n\
             EquivalentClasses(:A :B)\n",
        )
        .expect("functional syntax parses");
        match decide(&ontology) {
            Some(Decision::EmptyClasses(classes)) => {
                let a = IRI::new("http://example.org/fA");
                let b = IRI::new("http://example.org/fB");
                assert!(
                    classes.contains(&a) && classes.contains(&b),
                    "both A and B must be proven empty, got {classes:?}"
                );
            }
            other => panic!("expected proven-empty classes, got {other:?}"),
        }
    }

    /// A satisfiable ontology with a genuine model must never be declared
    /// inconsistent (negative control for the counting rules).
    #[test]
    fn satisfiable_ontology_is_not_proven_inconsistent() {
        let ontology = parse_functional(
            "Prefix(:=<http://example.org/f>)\n\
             Declaration(Class(:A))\n\
             Declaration(Class(:B))\n\
             Declaration(Class(:C))\n\
             SubClassOf(:A :B)\n\
             DisjointClasses(:A :C)\n\
             DisjointClasses(:B :C)\n",
        )
        .expect("functional syntax parses");
        let decision = decide(&ontology);
        assert!(
            !matches!(decision, Some(Decision::Inconsistent)),
            "a satisfiable ontology must not be proven inconsistent, got {decision:?}"
        );
        if let Some(Decision::EmptyClasses(classes)) = &decision {
            let a = IRI::new("http://example.org/fA");
            assert!(
                !classes.contains(&a),
                "A has a model (A = B = C = ∅ is one, but so is A = B ⊋ ∅) — \
                 A must not be forced empty"
            );
        }
    }
}
