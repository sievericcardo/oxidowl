//! Finite cardinality ("pigeonhole") pre-check.
//!
//! Builds a bounded system of linear constraints over the cardinalities of
//! named classes and decides it with [`super::lp`] (Fourier–Motzkin over the
//! rationals). Two verdicts are extracted, both **proofs**:
//!
//! * the system is infeasible ⇒ the ontology has no model ⇒ *inconsistent*;
//! * every solution forces `|C| = 0` ⇒ `C ⊑ owl:Nothing`.
//!
//! # Soundness contract
//!
//! Every constraint is a *necessary* condition on the cardinalities of the
//! named classes in **any** model of the ontology, so an infeasible system
//! (or a forced zero) cannot be produced by a satisfiable ontology:
//!
//! | Constraint | Justification |
//! |---|---|
//! | `\|X\| ≤ \|Y\|` for `X ⊑ Y` (both named) | subset |
//! | `\|X\| ≤ Σ\|Dᵢ\|` for `X ⊑ D₁⊔…⊔Dₙ` | every element of `X` lies in some `Dᵢ` |
//! | `\|X\| ≤ n` for `X ⊑ {i₁}⊔…⊔{iₙ}` | each nominal denotes exactly one element |
//! | `\|X\| = 0` for `X ⊑ owl:Nothing` | emptiness |
//! | `\|X\| ≤ \|Y\|` for `X ⊑ ∃P.Y` with `P` **functional and inverse-functional** | total (the `∃` axiom) + injective (both characteristics) map `X → Y` |
//! | `\|Y\| ≥ Σ\|Dᵢ\|` for `D₁⊔…⊔Dₙ ⊑ Y` **and** `Dᵢ` pairwise disjoint | `Y ⊇ D₁∪…∪Dₙ` and disjointness gives `\|D₁∪…∪Dₙ\| = Σ\|Dᵢ\|` |
//! | `\|Y\| ≥ k` for `{i₁,…,iₙ} ⊑ Y` with `k` members *proven pairwise different* | the nominal denotes `k` distinct elements, all in `Y` |
//! | `\|C\| ≥ 1` for an asserted `C(x)` | `x ∈ C` |
//!
//! What is deliberately **not** derived: cardinality equality along a
//! *partial* bijection. `Functional(P)` + `InverseFunctional(P)` give
//! injectivity, **not totality** — without a `∃P.Y` (or `≥1 P.Y`) axiom on
//! the source class no edge is emitted at all, which is the invariant gap
//! that makes the naive rule unsound (a false `inconsistent`).
//!
//! All counts are capped ([`MAX_VARS`], [`MAX_CONSTRAINTS`], …): a system
//! that exceeds a cap is *not* decided here (the caller falls back to the
//! tableau), so large ontologies keep their current behaviour.

use std::collections::{HashMap, HashSet};

use crate::ontology::{
    Axiom, ClassExpression, IRI, Individual, ObjectPropertyExpression, Ontology,
};

use super::lp::{Caps, Feasible, System};
use super::{base_role, role_key};

/// Maximum number of named-class variables.
pub(crate) const MAX_VARS: usize = 128;
/// Maximum number of linear constraints.
pub(crate) const MAX_CONSTRAINTS: usize = 512;
/// Maximum number of totality records (`X ⊑ ∃P.Y`).
const MAX_RECORDS: usize = 512;
/// Guard on the axiom scan itself.
const MAX_AXIOMS: usize = 200_000;
/// Per-variable feasibility probes for the `C ⊑ owl:Nothing` answers.
const MAX_EMPTY_PROBES: usize = 32;
/// Members considered when computing a proven-pairwise-different lower bound.
const MAX_NOMINAL_MEMBERS: usize = 64;
/// Equivalence operands considered pairwise.
const MAX_EQUIV_OPERANDS: usize = 8;
/// Class-expression recursion depth.
const MAX_EXPR_DEPTH: usize = 8;
/// Upper bound cap (a bogusly large bound is simply not added).
const MAX_UPPER_BOUND: i128 = 1_000_000;

/// Result of the counting pre-check over one ontology.
pub(crate) struct Counting {
    system: System,
    vars: Vec<IRI>,
}

impl Counting {
    /// `Feasible::No` ⇒ the ontology has no model. `Yes`/`Unknown` are **not**
    /// consistency verdicts — the tableau decides.
    pub(crate) fn inconsistent(&self) -> bool {
        self.system.feasible(Caps::default()) == Feasible::No
    }

    /// Classes proven empty in every model (`|C| = 0` in every solution of
    /// the system). `None` when the probe budget is exceeded — the caller
    /// then simply proves less, never more.
    pub(crate) fn empty_classes(&self) -> Option<Vec<IRI>> {
        if self.vars.len() > MAX_EMPTY_PROBES {
            return None;
        }
        let caps = Caps::default();
        let mut empty = Vec::new();
        for (idx, iri) in self.vars.iter().enumerate() {
            let mut probe = self.system.clone();
            // -|C| ≤ -1  ⇔  |C| ≥ 1
            probe.push_le(&[(idx, -1)], -1);
            if probe.feasible(caps) == Feasible::No {
                empty.push(iri.clone());
            }
        }
        Some(empty)
    }
}

/// Extract the counting system for `ontology`. `None` means "fragment caps
/// exceeded" (never a verdict): the caller falls back to the tableau.
pub(crate) fn extract(ontology: &Ontology) -> Option<Counting> {
    if ontology.axioms().len() > MAX_AXIOMS {
        return None;
    }
    let mut builder = Builder::new();
    for axiom in ontology.axioms() {
        builder.collect_characteristics(axiom);
    }
    for axiom in ontology.axioms() {
        builder.collect_constraints(axiom);
    }
    builder.add_totality_edges();
    if builder.system.len() > MAX_CONSTRAINTS {
        return None;
    }
    Some(Counting {
        system: builder.system,
        vars: builder.vars,
    })
}

fn individual_key(individual: &Individual) -> String {
    format!("{individual:?}")
}

fn canonical_pair(a: &str, b: &str) -> (String, String) {
    if a <= b {
        (a.to_string(), b.to_string())
    } else {
        (b.to_string(), a.to_string())
    }
}

struct Builder {
    vars: Vec<IRI>,
    var_of: HashMap<IRI, usize>,
    system: System,
    /// `(source class, role key, target class)` from `X ⊑ ∃P.Y` / `≥1` / `=n`.
    records: Vec<(usize, String, usize)>,
    functional: HashSet<String>,
    inverse_functional: HashSet<String>,
    /// Pairs of named classes proven disjoint.
    disjoint: HashSet<(String, String)>,
    /// Pairs of individuals proven different.
    different: HashSet<(String, String)>,
    /// sameAs equivalence (individual key → root key).
    same_as: HashMap<String, String>,
}

impl Builder {
    fn new() -> Self {
        Self {
            vars: Vec::new(),
            var_of: HashMap::new(),
            system: System::new(MAX_VARS),
            records: Vec::new(),
            functional: HashSet::new(),
            inverse_functional: HashSet::new(),
            disjoint: HashSet::new(),
            different: HashSet::new(),
            same_as: HashMap::new(),
        }
    }

    // ── Pass 1: role characteristics, disjointness, individual equality ────

    fn collect_characteristics(&mut self, axiom: &Axiom) {
        match axiom {
            Axiom::FunctionalObjectProperty(a) => {
                if let Some(key) = role_key(&a.property) {
                    self.functional.insert(key);
                }
            }
            Axiom::InverseFunctionalObjectProperty(a) => {
                if let Some(key) = role_key(&a.property) {
                    self.inverse_functional.insert(key);
                }
            }
            Axiom::DisjointClasses(a) => {
                for (i, left) in a.classes.iter().enumerate() {
                    for right in a.classes.iter().skip(i + 1) {
                        self.mark_disjoint(left, right);
                    }
                }
            }
            Axiom::DisjointUnion(a) => {
                for (i, left) in a.disjoint_classes.iter().enumerate() {
                    for right in a.disjoint_classes.iter().skip(i + 1) {
                        self.mark_disjoint(left, right);
                    }
                }
            }
            Axiom::DifferentIndividuals(a) => {
                for (i, left) in a.individuals.iter().enumerate() {
                    for right in a.individuals.iter().skip(i + 1) {
                        let pair = canonical_pair(&individual_key(left), &individual_key(right));
                        self.different.insert(pair);
                    }
                }
            }
            Axiom::SameIndividual(a) => {
                let mut iter = a.individuals.iter();
                let Some(first) = iter.next() else {
                    return;
                };
                let root = individual_key(first);
                for other in iter {
                    let key = individual_key(other);
                    self.same_as.insert(key, root.clone());
                }
            }
            // `C ⊑ ¬D` with both named is exactly `DisjointClasses(C D)`
            // (some readers encode `owl:disjointWith` this way).
            Axiom::SubClassOf(a) => {
                if let (ClassExpression::Class(sub), ClassExpression::ObjectComplementOf(inner)) =
                    (&a.subclass, &a.superclass)
                    && let ClassExpression::Class(sup) = inner.as_ref()
                {
                    let pair = canonical_pair(sub.iri.as_str(), sup.iri.as_str());
                    self.disjoint.insert(pair);
                }
            }
            _ => {}
        }
    }

    fn mark_disjoint(&mut self, left: &ClassExpression, right: &ClassExpression) {
        if let (ClassExpression::Class(l), ClassExpression::Class(r)) = (left, right) {
            let pair = canonical_pair(l.iri.as_str(), r.iri.as_str());
            self.disjoint.insert(pair);
        }
    }

    // ── Pass 2: linear constraints ─────────────────────────────────────────

    fn collect_constraints(&mut self, axiom: &Axiom) {
        match axiom {
            Axiom::SubClassOf(a) => self.encode_subclass(&a.subclass, &a.superclass, 0),
            Axiom::EquivalentClasses(a) => {
                if a.classes.len() > MAX_EQUIV_OPERANDS {
                    return;
                }
                for (i, left) in a.classes.iter().enumerate() {
                    for (j, right) in a.classes.iter().enumerate() {
                        if i != j {
                            self.encode_subclass(left, right, 0);
                        }
                    }
                }
            }
            Axiom::DisjointUnion(a) => {
                // `U ≡ D₁⊔…⊔Dₙ` with pairwise-disjoint members.
                if let ClassExpression::Class(u) = &a.class {
                    let union = ClassExpression::ObjectUnionOf(a.disjoint_classes.clone());
                    if let Some(var) = self.var(&u.iri) {
                        self.encode_upper(var, &union, 0);
                    }
                }
                for member in &a.disjoint_classes {
                    self.encode_subclass(member, &a.class, 0);
                }
                self.encode_disjoint_union_lower(&a.disjoint_classes, &a.class, 1);
            }
            Axiom::ClassAssertion(a) => self.encode_asserted_member(&a.class),
            _ => {}
        }
    }

    /// `sub ⊑ sup`.
    fn encode_subclass(&mut self, sub: &ClassExpression, sup: &ClassExpression, depth: usize) {
        if depth > MAX_EXPR_DEPTH {
            return;
        }
        match sub {
            ClassExpression::Class(c) => {
                if c.is_thing() || c.is_nothing() {
                    // `⊤ ⊑ sup` bounds nothing; `⊥ ⊑ sup` is vacuous.
                    return;
                }
                if let Some(var) = self.var(&c.iri) {
                    self.encode_upper(var, sup, depth + 1);
                    // `X ⊑ Y` with `DisjointClasses(X Y)` (or `X ⊑ ⊤` with
                    // `DisjointClasses(X ⊤)`) forces `X = ∅`.
                    let disjoint_from = match sup {
                        ClassExpression::Class(target) => {
                            Some(canonical_pair(c.iri.as_str(), target.iri.as_str()))
                        }
                        _ => None,
                    };
                    if let Some(pair) = disjoint_from
                        && self.disjoint.contains(&pair)
                    {
                        self.system.push_le(&[(var, 1)], 0); // |X| ≤ 0
                    }
                }
            }
            ClassExpression::ObjectUnionOf(members) => {
                // Each disjunct is contained in `sup`…
                for member in members {
                    self.encode_subclass(member, sup, depth + 1);
                }
                // …and, when all members are named and pairwise disjoint,
                // `sup ⊇ D₁∪…∪Dₙ` gives the *sum* lower bound.
                self.encode_disjoint_union_lower(members, sup, depth + 1);
            }
            ClassExpression::ObjectOneOf(members) => {
                if let ClassExpression::Class(target) = sup
                    && !target.is_nothing()
                    && !target.is_thing()
                    && let Some(var) = self.var(&target.iri)
                {
                    let k = self.proven_distinct_count(members);
                    if k > 0 {
                        // |target| ≥ k
                        self.system.push_le(&[(var, -1)], -(k as i128));
                    }
                }
            }
            // Intersection/complex subclasses carry no named-cardinality fact.
            _ => {}
        }
    }

    /// `|src| ≤ bound(sup)` plus totality records.
    fn encode_upper(&mut self, src: usize, sup: &ClassExpression, depth: usize) {
        if depth > MAX_EXPR_DEPTH {
            return;
        }
        match sup {
            ClassExpression::Class(c) => {
                if c.is_nothing() {
                    self.system.push_le(&[(src, 1)], 0); // |src| ≤ 0
                } else if !c.is_thing()
                    && let Some(var) = self.var(&c.iri)
                {
                    self.system.push_le(&[(src, 1), (var, -1)], 0); // |src| ≤ |c|
                }
            }
            ClassExpression::ObjectIntersectionOf(members) => {
                for member in members {
                    self.encode_upper(src, member, depth + 1);
                }
            }
            ClassExpression::ObjectUnionOf(members) => {
                if let Some((terms, rhs)) = self.union_upper_bound(members, depth + 1) {
                    let mut all = terms;
                    all.push((src, 1));
                    self.system.push_le(&all, rhs);
                }
            }
            ClassExpression::ObjectOneOf(members) => {
                self.system.push_le(&[(src, 1)], members.len() as i128);
            }
            ClassExpression::ObjectSomeValuesFrom { property, filler } => {
                self.record_totality(src, property, filler);
            }
            ClassExpression::ObjectMinCardinality {
                cardinality,
                property,
                filler,
            }
            | ClassExpression::ObjectExactCardinality {
                cardinality,
                property,
                filler,
            } if *cardinality >= 1 => {
                self.record_totality(src, property, filler);
            }
            _ => {}
        }
    }

    /// `sup ⊇ D₁⊔…⊔Dₙ` where the `Dᵢ` are named and pairwise disjoint:
    /// `|sup| ≥ Σ|Dᵢ|`.
    fn encode_disjoint_union_lower(
        &mut self,
        members: &[ClassExpression],
        sup: &ClassExpression,
        depth: usize,
    ) {
        if depth > MAX_EXPR_DEPTH {
            return;
        }
        let ClassExpression::Class(target) = sup else {
            return;
        };
        if target.is_nothing() || target.is_thing() {
            return;
        }
        let mut terms: Vec<(usize, i128)> = Vec::with_capacity(members.len() + 1);
        for member in members {
            let ClassExpression::Class(c) = member else {
                return; // any non-named member voids the sum bound
            };
            let Some(var) = self.var(&c.iri) else {
                return;
            };
            terms.push((var, 1));
        }
        if terms.len() < 2 {
            return; // a single member is already covered by the edge rule
        }
        // Pairwise disjointness of the members.
        for (i, left) in members.iter().enumerate() {
            for right in members.iter().skip(i + 1) {
                let (ClassExpression::Class(l), ClassExpression::Class(r)) = (left, right) else {
                    return;
                };
                let pair = canonical_pair(l.iri.as_str(), r.iri.as_str());
                if !self.disjoint.contains(&pair) {
                    return;
                }
            }
        }
        if let Some(target_var) = self.var(&target.iri) {
            terms.push((target_var, -1));
            self.system.push_le(&terms, 0); // Σ|Dᵢ| ≤ |sup|
        }
    }

    /// `src ⊑ ∃P.Y` (or `≥1 P.Y`, `=n P.Y`, `n ≥ 1`): every element of
    /// `src` has a `P`-successor in `Y` — the totality half of the bijection
    /// rule. `Y` must be a named class.
    fn record_totality(
        &mut self,
        src: usize,
        property: &ObjectPropertyExpression,
        filler: &ClassExpression,
    ) {
        let Some(key) = role_key(property) else {
            return;
        };
        let ClassExpression::Class(target) = filler else {
            return;
        };
        if target.is_thing() {
            return; // unbounded range: no cardinality fact
        }
        if target.is_nothing() {
            // `∃P.⊥` (or `≥1 P.⊥`): `src` has no elements at all.
            self.system.push_le(&[(src, 1)], 0);
            return;
        }
        if let Some(var) = self.var(&target.iri)
            && self.records.len() < MAX_RECORDS
        {
            self.records.push((src, key, var));
        }
    }

    /// `Σ|Dᵢ|` bound for `src ⊑ D₁⊔…⊔Dₙ`: `None` when some disjunct is
    /// unbounded (complement, existential, …).
    fn union_upper_bound(
        &mut self,
        members: &[ClassExpression],
        depth: usize,
    ) -> Option<(Vec<(usize, i128)>, i128)> {
        if depth > MAX_EXPR_DEPTH {
            return None;
        }
        let mut terms = Vec::new();
        let mut rhs: i128 = 0;
        for member in members {
            match member {
                ClassExpression::Class(c) if c.is_nothing() => {}
                ClassExpression::Class(c) if c.is_thing() => return None,
                ClassExpression::Class(c) => {
                    terms.push((self.var(&c.iri)?, -1));
                }
                ClassExpression::ObjectOneOf(members) => {
                    rhs = rhs.checked_add(members.len() as i128)?;
                }
                ClassExpression::ObjectUnionOf(inner) => {
                    let (inner_terms, inner_rhs) = self.union_upper_bound(inner, depth + 1)?;
                    terms.extend(inner_terms);
                    rhs = rhs.checked_add(inner_rhs)?;
                }
                ClassExpression::ObjectIntersectionOf(inner) => {
                    // `|A ⊓ B| ≤ min(|A|, |B|)` — only usable when every
                    // operand is bounded by a *constant*; named operands are
                    // not constant-bounded, so only nested nominals help.
                    let mut best: Option<i128> = None;
                    for operand in inner {
                        let bound = match operand {
                            ClassExpression::ObjectOneOf(ms) => ms.len() as i128,
                            _ => return None,
                        };
                        best = Some(best.map_or(bound, |b| b.min(bound)));
                    }
                    rhs = rhs.checked_add(best?)?;
                }
                _ => return None,
            }
        }
        if !(0..=MAX_UPPER_BOUND).contains(&rhs) {
            return None;
        }
        Some((terms, rhs))
    }

    /// `C(x)` asserted ⇒ `|C| ≥ 1`.
    fn encode_asserted_member(&mut self, class: &ClassExpression) {
        match class {
            ClassExpression::Class(c) => {
                if !c.is_nothing()
                    && !c.is_thing()
                    && let Some(var) = self.var(&c.iri)
                {
                    self.system.push_le(&[(var, -1)], -1);
                }
            }
            ClassExpression::ObjectIntersectionOf(members) => {
                for member in members {
                    self.encode_asserted_member(member);
                }
            }
            _ => {}
        }
    }

    // ── Derived edges ──────────────────────────────────────────────────────

    /// `X ⊑ ∃P.Y` + `P` functional + `P` inverse-functional ⇒ `|X| ≤ |Y|`
    /// (total + injective map). The reverse direction needs its own totality
    /// record; only then do the two inequalities amount to `|X| = |Y|`.
    fn add_totality_edges(&mut self) {
        let edges: Vec<(usize, usize)> = self
            .records
            .iter()
            .filter(|(_, key, _)| {
                self.functional.contains(base_role(key))
                    && self.inverse_functional.contains(base_role(key))
            })
            .map(|(src, _, target)| (*src, *target))
            .collect();
        for (src, target) in edges {
            self.system.push_le(&[(src, 1), (target, -1)], 0);
        }
    }

    // ── Helpers ────────────────────────────────────────────────────────────

    fn var(&mut self, iri: &IRI) -> Option<usize> {
        if let Some(idx) = self.var_of.get(iri) {
            return Some(*idx);
        }
        if self.vars.len() >= MAX_VARS {
            return None;
        }
        let idx = self.vars.len();
        self.vars.push(iri.clone());
        self.var_of.insert(iri.clone(), idx);
        // Cardinalities are non-negative: `-|C| ≤ 0`.
        self.system.push_le(&[(idx, -1)], 0);
        Some(idx)
    }

    /// Number of members of a nominal that are *proven* pairwise different
    /// (at least 1 when the nominal is non-empty — a nominal always denotes
    /// its member).
    fn proven_distinct_count(&self, members: &[Individual]) -> usize {
        if members.is_empty() {
            return 0;
        }
        let mut chosen: Vec<&Individual> = Vec::new();
        for member in members.iter().take(MAX_NOMINAL_MEMBERS) {
            let distinct_from_all = chosen
                .iter()
                .all(|other| self.proven_different(member, other));
            if distinct_from_all {
                chosen.push(member);
            }
        }
        chosen.len().max(1)
    }

    fn proven_different(&self, left: &Individual, right: &Individual) -> bool {
        let pair = canonical_pair(&individual_key(left), &individual_key(right));
        if !self.different.contains(&pair) {
            return false;
        }
        // A sameAs merge would make the pair equal despite the assertion.
        self.same_root(left) != self.same_root(right)
    }

    fn same_root(&self, individual: &Individual) -> String {
        let key = individual_key(individual);
        let mut root = key.clone();
        let mut hops = 0;
        while let Some(parent) = self.same_as.get(&root)
            && hops < MAX_EXPR_DEPTH * 8
        {
            root = parent.clone();
            hops += 1;
        }
        root
    }
}

#[cfg(test)]
mod tests {
    use super::base_role;

    #[test]
    fn base_role_strips_inverse_marker() {
        assert_eq!(base_role("p"), "p");
        assert_eq!(base_role("^p"), "p");
    }
}
