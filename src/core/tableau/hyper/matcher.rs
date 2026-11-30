//! Body matching for the hyperresolution loop (design §4.3 / §4.1).
//!
//! A clause's body atoms are joined left-to-right against the ground fact
//! store: unary class atoms bind node terms (plain predicates via the
//! per-functor class index; structural pseudo-atoms such as `∃R.C`,
//! `(C ⊓ D)`, `¬C`, `{a}` and `owl:Thing` are evaluated against the node
//! graph), binary atoms join role/data indexes, and equality atoms
//! (`[t₁ == t₂]`) act as join conditions over the union-find. Body atoms are
//! ordered most-selective-first (unary before binary before equality), so
//! cheap selective atoms drive the join.
//!
//! Every produced [`Binding`] is deduplicated by the engine with a
//! `(clause_id, binding)` fingerprint (§4.3), so a clause instance is
//! resolved at most once per store version.

use super::clause_index::is_structural_predicate;
use super::fact_store::GroundFactStore;
use crate::core::tableau::node::NodeId;
use crate::dl_clauses::{DLAtom, DLClause};
use crate::ontology::Literal;
use std::collections::BTreeMap;

/// A variable → term substitution for one clause activation.
pub type Binding = BTreeMap<String, Term>;

/// A bound term: a tableau node (individual/witness) or a data literal.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Term {
    /// A node of the underlying tableau (representative-normalised).
    Node(NodeId),
    /// A data literal.
    Value(Literal),
}

impl Term {
    /// Stable string form used in binding fingerprints.
    #[must_use]
    pub fn repr(&self) -> String {
        match self {
            Term::Node(n) => format!("n{n}"),
            Term::Value(l) => format!("v{}|{:?}|{:?}", l.value, l.language, l.datatype),
        }
    }
}

/// Whether `arg` is a clause variable under the DL clause naming convention
/// (uppercase-initial — the same rule [`DLClause::new`] uses to collect
/// variables; scope-local `?e_…` names never appear in bodies, invariant I5).
#[must_use]
pub fn is_variable(arg: &str) -> bool {
    arg.chars().next().is_some_and(char::is_uppercase)
}

/// Fingerprint of a clause activation: `(clause id, canonical binding)`.
#[must_use]
pub fn fingerprint(clause_id: &str, binding: &Binding) -> String {
    let mut fp = String::with_capacity(clause_id.len() + binding.len() * 8);
    fp.push_str(clause_id);
    for (var, term) in binding {
        fp.push('|');
        fp.push_str(var);
        fp.push('=');
        fp.push_str(&term.repr());
    }
    fp
}

/// Match `clause`'s body against `store`, returning every satisfying binding.
///
/// Returns an empty vector when no grounding exists; a single empty binding
/// for an empty body (a fact-shaped clause).
pub fn match_clause(clause: &DLClause, store: &GroundFactStore) -> Vec<Binding> {
    if clause.body.is_empty() {
        return vec![Binding::new()];
    }
    let mut order: Vec<&DLAtom> = clause.body.iter().collect();
    // Most-selective-first: unary atoms, then binary, then equality atoms.
    order.sort_by_key(|a| atom_selectivity(a));

    let mut bindings = vec![Binding::new()];
    for atom in order {
        let mut next = Vec::with_capacity(bindings.len());
        for binding in &bindings {
            extend_binding(atom, binding, store, &mut next);
        }
        bindings = next;
        if bindings.is_empty() {
            break;
        }
    }
    bindings
}

fn atom_selectivity(atom: &DLAtom) -> u8 {
    if is_equality_atom(atom) {
        2
    } else if atom.arguments.len() == 1 {
        0
    } else {
        1
    }
}

/// An equality/inequality atom: no arguments, predicate shaped
/// `[t₁ == t₂]` / `[t₁ != t₂]`.
#[must_use]
pub fn is_equality_atom(atom: &DLAtom) -> bool {
    atom.arguments.is_empty() && atom.predicate.starts_with('[')
}

/// Split `[t₁ == t₂]` (or `[t₁ != t₂]`) into `(t₁, t₂, negated)`.
pub(crate) fn parse_equality(predicate: &str) -> Option<(String, String, bool)> {
    let inner = predicate.strip_prefix('[')?.strip_suffix(']')?;
    if let Some((a, b)) = inner.split_once("!=") {
        return Some((a.trim().to_string(), b.trim().to_string(), true));
    }
    let (a, b) = inner.split_once("==")?;
    Some((a.trim().to_string(), b.trim().to_string(), false))
}

/// Resolve a clause term (variable under a partial binding, or a ground
/// constant: individual short/full name → node, otherwise a literal value).
fn resolve_term(arg: &str, binding: &Binding, store: &GroundFactStore) -> Option<Term> {
    if is_variable(arg) {
        return binding.get(arg).cloned();
    }
    if let Some(node) = store.individual(arg) {
        return Some(Term::Node(node));
    }
    Some(Term::Value(Literal::new(arg.to_string())))
}

/// Whether a bound literal matches a stored literal: values must be equal,
/// and datatypes/languages must be compatible (an untagged side — a ground
/// clause constant — matches any tagging, mirroring the clause layer's
/// value-only literal rendering).
fn value_matches(a: &Literal, b: &Literal) -> bool {
    a.value == b.value
        && (a.language.is_none() || b.language.is_none() || a.language == b.language)
        && (a.datatype.is_none() || b.datatype.is_none() || a.datatype == b.datatype)
}

/// Try to extend `binding` with one grounding of `atom`.
fn extend_binding(
    atom: &DLAtom,
    binding: &Binding,
    store: &GroundFactStore,
    out: &mut Vec<Binding>,
) {
    if is_equality_atom(atom) {
        let Some((lhs, rhs, negated)) = parse_equality(&atom.predicate) else {
            return;
        };
        match (
            resolve_term(&lhs, binding, store),
            resolve_term(&rhs, binding, store),
        ) {
            (Some(Term::Node(a)), Some(Term::Node(b))) => {
                let equal = store.rep(a) == store.rep(b);
                if equal != negated {
                    out.push(binding.clone());
                }
            }
            (Some(Term::Value(a)), Some(Term::Value(b))) => {
                let equal = value_matches(&a, &b);
                if equal != negated {
                    out.push(binding.clone());
                }
            }
            // Mixed or unresolvable sides cannot be decided here.
            _ => {}
        }
        return;
    }

    if atom.arguments.len() == 1 {
        extend_unary(atom, binding, store, out);
        return;
    }
    if atom.arguments.len() == 2 {
        extend_binary(atom, binding, store, out);
    }
    // Arity ≥ 3 atoms (SWRL builtins, …) are not part of the M1 Horn fragment.
}

fn extend_unary(atom: &DLAtom, binding: &Binding, store: &GroundFactStore, out: &mut Vec<Binding>) {
    let arg = &atom.arguments[0];
    let pred = atom.predicate.as_str();

    if is_variable(arg) {
        if let Some(existing) = binding.get(arg) {
            // Already bound — just check the predicate holds for that term.
            if let Term::Node(node) = existing
                && node_satisfies(store, *node, pred)
            {
                out.push(binding.clone());
            }
            return;
        }
        let candidates: Vec<NodeId> = if is_structural_predicate(pred) {
            store.all_nodes()
        } else {
            store.class_nodes(pred).to_vec()
        };
        for node in candidates {
            if node_satisfies(store, node, pred) {
                let mut next = binding.clone();
                next.insert(arg.clone(), Term::Node(node));
                out.push(next);
            }
        }
        return;
    }

    // Ground constant: individual name (→ node) or literal value.
    if let Some(node) = store.individual(arg) {
        if node_satisfies(store, node, pred) {
            out.push(binding.clone());
        }
        return;
    }
    if let Some(Term::Value(value)) = resolve_term(arg, binding, store) {
        // Data-range style atom over a literal constant.
        if store
            .data_tuples(pred)
            .iter()
            .any(|(_, lit)| value_matches(lit, &value))
        {
            out.push(binding.clone());
        }
    }
}

fn extend_binary(
    atom: &DLAtom,
    binding: &Binding,
    store: &GroundFactStore,
    out: &mut Vec<Binding>,
) {
    let pred = atom.predicate.as_str();
    let (a, b) = (&atom.arguments[0], &atom.arguments[1]);

    // Partially/fully bound: probe the indexes directly.
    let bound_a = if is_variable(a) {
        binding.get(a).cloned()
    } else {
        resolve_term(a, binding, store)
    };
    let bound_b = if is_variable(b) {
        binding.get(b).cloned()
    } else {
        resolve_term(b, binding, store)
    };

    match (bound_a, bound_b) {
        (Some(Term::Node(x)), Some(Term::Node(y))) => {
            if store
                .role_tuples(pred)
                .iter()
                .any(|&(f, t)| f == x && t == y)
            {
                out.push(binding.clone());
            }
        }
        (Some(Term::Node(x)), Some(Term::Value(v))) => {
            if store
                .data_tuples(pred)
                .iter()
                .any(|(n, lit)| *n == x && value_matches(lit, &v))
            {
                out.push(binding.clone());
            }
        }
        (Some(Term::Node(x)), None) => {
            for &(f, t) in store.role_tuples(pred) {
                if f == x {
                    let mut next = binding.clone();
                    if is_variable(b) {
                        next.insert(b.clone(), Term::Node(t));
                    } else {
                        continue;
                    }
                    out.push(next);
                }
            }
            for (n, lit) in store.data_tuples(pred) {
                if *n == x && is_variable(b) {
                    let mut next = binding.clone();
                    next.insert(b.clone(), Term::Value(lit.clone()));
                    out.push(next);
                }
            }
        }
        (None, Some(Term::Node(y))) => {
            for &(f, t) in store.role_tuples(pred) {
                if t == y && is_variable(a) {
                    let mut next = binding.clone();
                    next.insert(a.clone(), Term::Node(f));
                    out.push(next);
                }
            }
        }
        (None, Some(Term::Value(v))) => {
            for (n, lit) in store.data_tuples(pred) {
                if value_matches(lit, &v) && is_variable(a) {
                    let mut next = binding.clone();
                    next.insert(a.clone(), Term::Node(*n));
                    out.push(next);
                }
            }
        }
        (None, None) => {
            if !is_variable(a) || !is_variable(b) {
                return;
            }
            for &(f, t) in store.role_tuples(pred) {
                let mut next = binding.clone();
                if bind_or_check(&mut next, a, Term::Node(f))
                    && bind_or_check(&mut next, b, Term::Node(t))
                {
                    out.push(next);
                }
            }
            for (n, lit) in store.data_tuples(pred) {
                let mut next = binding.clone();
                if bind_or_check(&mut next, a, Term::Node(*n))
                    && bind_or_check(&mut next, b, Term::Value(lit.clone()))
                {
                    out.push(next);
                }
            }
        }
        _ => {}
    }
}

/// Bind `var` to `term` unless already bound — then the terms must be equal
/// (a repeated variable such as `R(X1, X1)` is a same-node join, never an
/// overwrite).
fn bind_or_check(binding: &mut Binding, var: &str, term: Term) -> bool {
    match binding.get(var) {
        Some(existing) => *existing == term,
        None => {
            binding.insert(var.to_string(), term);
            true
        }
    }
}

/// E25 premise provenance of one activation (`docs/HYPERTABLEAU.md` §13.9.2).
///
/// `prov` is the maximum decision id over the store facts that grounded the
/// body; `degraded` is the conservative fallback: any premise this helper
/// cannot attribute (equality/`neq`, a structural pseudo-atom, a generated
/// witness node, a cardinality) forces `conflict := top`, i.e. chronological
/// backtracking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PremiseProvenance {
    pub prov: u32,
    pub degraded: bool,
}

impl PremiseProvenance {
    #[must_use]
    pub fn seed() -> Self {
        Self {
            prov: 0,
            degraded: false,
        }
    }

    #[must_use]
    pub fn top() -> Self {
        Self {
            prov: super::fact_store::PROVENANCE_TOP,
            degraded: true,
        }
    }

    fn with_fact(self, prov: u32) -> Self {
        Self {
            prov: self.prov.max(prov),
            degraded: self.degraded || prov == super::fact_store::PROVENANCE_TOP,
        }
    }
}

/// Compute the provenance cone of the body facts matched by `binding`.
///
/// This is the `max(premises)` half of the §13.9.2 write rule. Plain unary
/// class facts and binary role/data facts are attributed through the store's
/// per-fact provenance (O(1) map lookups); everything else degrades. The helper
/// never scans an index, so it adds O(body atoms) to an activation.
#[must_use]
pub fn binding_provenance(
    clause: &DLClause,
    binding: &Binding,
    store: &GroundFactStore,
) -> PremiseProvenance {
    let mut result = PremiseProvenance::seed();
    for atom in &clause.body {
        if is_equality_atom(atom) {
            // Equality/neq premises are union-find derived (§13.9.2 fallback).
            return PremiseProvenance::top();
        }
        match atom.arguments.len() {
            1 => {
                let pred = atom.predicate.as_str();
                if pred == "owl:Thing" || pred == "http://www.w3.org/2002/07/owl#Thing" {
                    continue;
                }
                if is_structural_predicate(pred) {
                    return PremiseProvenance::top();
                }
                let Some(term) = premise_term(&atom.arguments[0], binding, store) else {
                    return PremiseProvenance::top();
                };
                match term {
                    Term::Node(node) => {
                        if !store.node_has_class(node, pred) {
                            return PremiseProvenance::top();
                        }
                        if !store.has_individual(node) {
                            // Generated witness label: blocking-sensitive.
                            return PremiseProvenance::top();
                        }
                        result = result.with_fact(store.class_prov(node, pred));
                    }
                    // A literal in unary position is a data-range test.
                    Term::Value(_) => return PremiseProvenance::top(),
                }
            }
            2 => {
                let Some(from) = premise_term(&atom.arguments[0], binding, store) else {
                    return PremiseProvenance::top();
                };
                let Some(to) = premise_term(&atom.arguments[1], binding, store) else {
                    return PremiseProvenance::top();
                };
                match (from, to) {
                    (Term::Node(from), Term::Node(to)) => {
                        if !store
                            .role_tuples(&atom.predicate)
                            .iter()
                            .any(|&(f, t)| f == store.rep(from) && t == store.rep(to))
                        {
                            return PremiseProvenance::top();
                        }
                        if !store.has_individual(from) || !store.has_individual(to) {
                            return PremiseProvenance::top();
                        }
                        result = result.with_fact(store.role_prov(from, to, &atom.predicate));
                    }
                    (Term::Node(node), Term::Value(value)) => {
                        let present = store
                            .data_tuples(&atom.predicate)
                            .iter()
                            .any(|(n, lit)| *n == store.rep(node) && value_matches(lit, &value));
                        if !present {
                            return PremiseProvenance::top();
                        }
                        if !store.has_individual(node) {
                            return PremiseProvenance::top();
                        }
                        result = result.with_fact(store.data_prov(node, &atom.predicate, &value));
                    }
                    _ => return PremiseProvenance::top(),
                }
            }
            _ => return PremiseProvenance::top(),
        }
    }
    result
}

/// Resolve an atom argument to a concrete term (binding first, then ground
/// constant), or `None` when it is unbound.
fn premise_term(arg: &str, binding: &Binding, store: &GroundFactStore) -> Option<Term> {
    if is_variable(arg) {
        binding.get(arg).cloned()
    } else {
        resolve_term(arg, binding, store)
    }
}

/// Whether `node` satisfies (possibly structural) predicate `pred`.
///
/// Plain predicates consult the class index; `∃`/`∀`/intersection/nominal
/// pseudo-atoms are evaluated against the role and class facts (the store is
/// the single source of truth, invariant I1).
pub fn node_satisfies(store: &GroundFactStore, node: NodeId, pred: &str) -> bool {
    if pred == "owl:Thing" || pred == "http://www.w3.org/2002/07/owl#Thing" {
        return true;
    }
    // Object cardinalities are evaluated from the live role index — never from
    // `node_has_class` (carrying the label does not by itself satisfy `≤`).
    // The requirement is the dualised one (`¬≥n` → `≤n−1`, …), so a negated
    // body atom is decided with the correct polarity.
    if let Some(card) = super::support::parse_object_cardinality(pred, Some(store)) {
        let count = cardinality_successors(store, node, &card.role, &card.filler)
            .map(|successors| successors.len());
        return match (card.requirement(), count) {
            (super::support::CardRequirement::False, _) => false,
            (_, None) => false,
            (super::support::CardRequirement::Ge(n), Some(count)) => count >= n as usize,
            (super::support::CardRequirement::Le(n), Some(count)) => count <= n as usize,
            (super::support::CardRequirement::Eq(n), Some(count)) => count == n as usize,
            (super::support::CardRequirement::NotEq(n), Some(count)) => count != n as usize,
        };
    }
    if store.node_has_class(node, pred) {
        return true;
    }
    if let Some(rest) = pred.strip_prefix('∃') {
        let (role, filler) = split_restriction(rest, store);
        return role_successors_under(store, node, role)
            .unwrap_or_default()
            .into_iter()
            .any(|target| node_satisfies(store, target, filler));
    }
    if let Some(rest) = pred.strip_prefix('∀') {
        let (role, filler) = split_restriction(rest, store);
        return role_successors_under(store, node, role)
            .unwrap_or_default()
            .into_iter()
            .all(|target| node_satisfies(store, target, filler));
    }
    // A top-level union in a clause body is the per-disjunct reading:
    // `(B ⊔ C)(x)` matches exactly when `B(x)` or `C(x)` already holds. This
    // is sound and complete for monotone forward reasoning (a Horn clause
    // with a union body is equivalent to one clause per disjunct), and it
    // keeps the union definition/backward clauses the generator emits usable.
    //
    // Checked *before* the intersection branch: a body atom whose top-level
    // operator is `⊔` must be read per disjunct even when a `⊓` appears inside
    // a disjunct (`((A ⊓ B) ⊔ C)(x)`), and each such disjunct is then
    // evaluated as an intersection below.
    if let Some(operands) = super::support::split_union(pred) {
        return operands
            .iter()
            .any(|operand| node_satisfies(store, node, operand));
    }
    if let Some(conjuncts) = super::support::split_intersection(pred) {
        return conjuncts
            .iter()
            .all(|conjunct| node_satisfies(store, node, conjunct));
    }
    if let Some(inner) = pred.strip_prefix('{').and_then(|p| p.strip_suffix('}')) {
        return store.individual(inner) == Some(store.rep(node));
    }
    false
}

/// Distinct representative successors of `node` under `role` whose label
/// satisfies `filler` — the cardinality counter shared by
/// [`node_satisfies`] and the head expansion.
///
/// Counts from the live `store.role_tuples` index (never the derived
/// `multi_successor_roles` / `role_predecessor_counts`, which the trail does
/// not maintain) and normalises through the union-find, so a merged successor
/// is counted once.
#[must_use]
pub(crate) fn filler_successors(
    store: &GroundFactStore,
    node: NodeId,
    role: &str,
    filler: &str,
) -> Vec<NodeId> {
    cardinality_successors(store, node, role, filler).unwrap_or_default()
}

/// Distinct representative successors of `node` under a cardinality role
/// expression, whose label satisfies `filler`.
///
/// Returns `None` for a role the store cannot evaluate (a property chain — a
/// shape that is outside OWL 2 DL in a cardinality restriction). An inverse
/// role `inv(R)` is counted through the **reverse** lookup: a successor `y`
/// satisfies `inv(R)(node, y)` when the store holds `R(y, node)` (or the
/// explicit `inv(R)(node, y)` fact created by an inverse existential).
#[must_use]
pub(crate) fn cardinality_successors(
    store: &GroundFactStore,
    node: NodeId,
    role: &str,
    filler: &str,
) -> Option<Vec<NodeId>> {
    let node = store.rep(node);
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for candidate in role_successors_under(store, node, role)? {
        let candidate = store.rep(candidate);
        if seen.insert(candidate) && node_satisfies(store, candidate, filler) {
            out.push(candidate);
        }
    }
    Some(out)
}

/// All representatives reachable from `node` under a simple or inverse role
/// expression. `None` for a property chain (outside the cardinality profile).
#[must_use]
pub(crate) fn role_successors_under(
    store: &GroundFactStore,
    node: NodeId,
    role: &str,
) -> Option<Vec<NodeId>> {
    let node = store.rep(node);
    let mut out = Vec::new();
    if let Some(inner) = super::support::inverse_role_inner(role) {
        for &(from, to) in store.role_tuples(inner) {
            if store.rep(to) == node {
                out.push(store.rep(from));
            }
        }
        // Explicit inverse facts (created by an inverse existential expansion)
        // are stored under the `inv(R)` functor.
        for &(from, to) in store.role_tuples(role) {
            if store.rep(from) == node {
                out.push(store.rep(to));
            }
        }
        return Some(out);
    }
    if super::support::is_chain_role(role) {
        return None;
    }
    for &(from, to) in store.role_tuples(role) {
        if store.rep(from) == node {
            out.push(store.rep(to));
        }
    }
    Some(out)
}

/// Store-aware restriction split for a tail like `R.C`: try every dot
/// position and pick the first split whose role prefix has facts in the
/// store (this tolerates role local names containing dots); fall back to the
/// first dot.
pub(crate) fn split_restriction<'a>(rest: &'a str, store: &GroundFactStore) -> (&'a str, &'a str) {
    let mut first_dot = None;
    for (i, ch) in rest.char_indices() {
        if ch != '.' {
            continue;
        }
        if first_dot.is_none() {
            first_dot = Some(i);
        }
        let (role, filler) = rest.split_at(i);
        let filler = &filler[1..];
        if !role.is_empty() && !filler.is_empty() && store.has_predicate(role) {
            return (role, filler);
        }
    }
    first_dot.map_or((rest, ""), |i| (&rest[..i], &rest[i + 1..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lit(v: &str) -> Literal {
        Literal::new(v.to_string())
    }

    #[test]
    fn plain_class_join() {
        let mut store = GroundFactStore::new();
        store.insert_class(0, "A");
        store.insert_class(1, "A");
        store.insert_class(1, "B");
        let clause = DLClause::new(
            vec![DLAtom::concept_assertion("B", "X1")],
            vec![DLAtom::concept_assertion("A", "X1")],
            "c".to_string(),
        );
        let bindings = match_clause(&clause, &store);
        assert_eq!(
            bindings.len(),
            2,
            "the body only requires A — both A-nodes ground it"
        );
        assert!(
            bindings
                .iter()
                .all(|b| matches!(b.get("X1"), Some(Term::Node(0) | Term::Node(1))))
        );
    }

    #[test]
    fn role_join_binds_both_ends() {
        let mut store = GroundFactStore::new();
        store.insert_role(0, 1, "R");
        store.insert_class(1, "B");
        let clause = DLClause::new(
            vec![DLAtom::concept_assertion("B", "X2")],
            vec![DLAtom::role_assertion("R", "X1", "X2")],
            "c".to_string(),
        );
        let bindings = match_clause(&clause, &store);
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].get("X1"), Some(&Term::Node(0)));
        assert_eq!(bindings[0].get("X2"), Some(&Term::Node(1)));
    }

    #[test]
    fn structural_existential_body_matches_edges() {
        let mut store = GroundFactStore::new();
        store.insert_role(0, 1, "R");
        store.insert_class(1, "B");
        store.insert_class(2, "A");
        let clause = DLClause::new(
            vec![DLAtom::concept_assertion("H", "X1")],
            vec![DLAtom::new("∃R.B".to_string(), vec!["X1".to_string()])],
            "c".to_string(),
        );
        let bindings = match_clause(&clause, &store);
        assert_eq!(bindings.len(), 1, "only node 0 has an R-successor in B");
        assert_eq!(bindings[0].get("X1"), Some(&Term::Node(0)));
    }

    #[test]
    fn equality_body_matches_representatives() {
        let mut store = GroundFactStore::new();
        store.insert_class(0, "A");
        store.insert_class(1, "B");
        store.merge(1, 0);
        let clause = DLClause::new(
            vec![],
            vec![DLAtom::new("[a == b]".to_string(), vec![])],
            "c".to_string(),
        );
        store.register_individual("a", 0);
        store.register_individual("b", 1);
        assert_eq!(match_clause(&clause, &store).len(), 1, "merged ⇒ equal");

        let mut store2 = GroundFactStore::new();
        store2.insert_class(0, "A");
        store2.insert_class(1, "B");
        store2.register_individual("a", 0);
        store2.register_individual("b", 1);
        assert!(
            match_clause(&clause, &store2).is_empty(),
            "distinct nodes ⇒ constraint body does not match"
        );
    }

    #[test]
    fn data_join_and_value_equality() {
        let mut store = GroundFactStore::new();
        store.insert_data(0, "p", lit("1"));
        let clause = DLClause::new(
            vec![DLAtom::concept_assertion("H", "X1")],
            vec![DLAtom::datatype_assertion("p", "X1", "V1")],
            "c".to_string(),
        );
        let bindings = match_clause(&clause, &store);
        assert_eq!(bindings.len(), 1);
        assert_eq!(
            bindings[0].get("V1"),
            Some(&Term::Value(lit("1"))),
            "data variable binds the stored literal"
        );
    }

    #[test]
    fn fingerprints_are_canonical_and_distinct() {
        let mut b1 = Binding::new();
        b1.insert("X1".to_string(), Term::Node(0));
        b1.insert("X2".to_string(), Term::Node(1));
        let mut b2 = Binding::new();
        b2.insert("X2".to_string(), Term::Node(1));
        b2.insert("X1".to_string(), Term::Node(0));
        assert_eq!(
            fingerprint("c", &b1),
            fingerprint("c", &b2),
            "BTreeMap iteration order makes fingerprints canonical"
        );
        let mut b3 = b1.clone();
        b3.insert("X2".to_string(), Term::Node(2));
        assert_ne!(fingerprint("c", &b1), fingerprint("c", &b3));
        assert_ne!(fingerprint("c", &b1), fingerprint("d", &b1));
    }

    /// The hyper equivalent of `Tableau::node_satisfies_expression` (E32):
    /// an intersection body atom is conjunctive and a nested union conjunct is
    /// satisfied when **any** operand holds (`E ⊨ E ⊔ D`), even though the
    /// node never carries the union itself. This is the same semantic reading
    /// the traditional matcher uses, so neither engine needs antecedent
    /// distribution for correctness.
    #[test]
    fn intersection_body_with_union_operand_is_satisfied_per_disjunct() {
        let mut store = GroundFactStore::new();
        store.insert_class(0, "B1");
        store.insert_class(0, "E0");
        store.insert_class(0, "E1");
        assert!(
            node_satisfies(&store, 0, "(B1 ⊓ (E0 ⊔ D0) ⊓ (E1 ⊔ D1))"),
            "one disjunct per union operand satisfies the conjunction"
        );

        let mut partial = GroundFactStore::new();
        partial.insert_class(0, "B1");
        partial.insert_class(0, "E0");
        assert!(
            !node_satisfies(&partial, 0, "(B1 ⊓ (E0 ⊔ D0) ⊓ (E1 ⊔ D1))"),
            "a missing disjunct leaves the second union conjunct unsatisfied"
        );
    }
}
