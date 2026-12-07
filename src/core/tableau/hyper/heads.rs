//! Head application for the hypertableau engine (design §4.2).
//!
//! `apply_head` dispatches one clause activation onto the shared state:
//!
//! * **class atoms** → store fact + `ConceptLabel` on the node + clash check
//!   (`owl:Nothing`, `C ∧ ¬C`) + pseudo-label expansion (`∃`/`∀`/`⊓`);
//! * **role atoms** → store fact + tableau edge (idempotent ensure);
//! * **data atoms** → store fact + data-successor node (value-equal
//!   successors are reused) + declared-range clash check;
//! * **equality atoms** → `merge_nodes` (union-find + tableau), a clash on
//!   known-distinct nodes or unequal literals;
//! * **existential head vars** → a **fresh** individual (M1 fresh-only, no
//!   witness reuse), the generating edge and the filler label/fact —
//!   skipped when the source node is blocked, mirroring the traditional
//!   engine's refusal to expand blocked nodes.
//!
//! Every mutation routes through the store, which normalises node ids via the
//! union-find (invariant I3), and every derived fact carries its label
//! (invariant I1). Clashes raised deep inside expansion are parked on
//! [`HyperTableauEngine::pending_clash`] and surfaced by the engine loop.

use super::clause_index::is_structural_predicate;
use super::engine::{HeadOutcome, HyperTableauEngine};
use super::matcher::{self, Binding, Term};
use super::seeding::RangeDecl;
use super::support;
use crate::Result;
use crate::core::tableau::node::{ConceptLabel, NodeId, NodeType, RoleLabel};
use crate::ontology::{Class, ClassExpression, Literal};

/// E28: re-check the engine work budget every this many witness creations /
/// `neq` assertions inside a cardinality expansion. The traditional executor
/// uses the same interval for its memory guard.
const CARDINALITY_BUDGET_CHECK_INTERVAL: usize = 256;

/// Prefix of the synthetic equality-choice token used by the E22 `≤n`/`=n`
/// merge disjunction. The token is never stored as a fact: [`add_class`]
/// intercepts it and performs the merge, so one `BranchPoint` can carry
/// alternatives with different pair bindings.
const CARD_MERGE_TOKEN_PREFIX: &str = "card-merge#";

/// Mint the merge token for the successor pair `(a, b)`.
pub(crate) fn card_merge_token(a: NodeId, b: NodeId) -> String {
    format!("{CARD_MERGE_TOKEN_PREFIX}{a}:{b}")
}

/// Parse a merge token back into its node pair.
fn parse_card_merge_token(predicate: &str) -> Option<(NodeId, NodeId)> {
    let rest = predicate.strip_prefix(CARD_MERGE_TOKEN_PREFIX)?;
    let (a, b) = rest.split_once(':')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

/// E28: set `engine.unsupported` and report `true` when the periodic
/// work-budget probe fires on `iteration`.
///
/// Callers return `Ok(())` on `true`: the engine loop turns `unsupported` into
/// [`super::HyperResult::Unknown`] (a decline), not a reasoning error.
fn cardinality_budget_declined(engine: &mut HyperTableauEngine, iteration: usize) -> bool {
    if !iteration.is_multiple_of(CARDINALITY_BUDGET_CHECK_INTERVAL) {
        return false;
    }
    if let Some(reason) = engine.cardinality_expansion_budget_reason() {
        engine.unsupported = Some(reason);
        return true;
    }
    false
}

/// Whether `value` satisfies the declared range(s) of data property `role`.
///
/// Literals without a datatype tag cannot be decided here and pass (the
/// clause layer renders values value-only — `literal_to_string` drops the
/// tag — so deciding an untagged identity would invent clashes the
/// traditional engine does not raise).
///
/// # F26 — an unknown range declines, it does not silently pass
///
/// `Err` from the shared validator means the *range* carries a datatype IRI
/// or constraining facet this implementation does not know (OWL 2
/// conformance §2.2.1: an **error**, never silent membership). The old
/// `unwrap_or(true)` read that error as "the value satisfies the range", so
/// the selected hypertableau answered `Satisfiable` itself instead of
/// deferring. Now `Err` propagates so the caller **declines**
/// (`engine.unsupported` → `HyperResult::Unknown` → the factory falls back
/// to the strict traditional runner, which applies its own `Err` handling).
///
/// A definite `Ok(false)` (a real violation) still wins over an unknown
/// range, exactly as the old `.all(…unwrap_or(true))` did, so no clash is
/// lost by the change.
pub(crate) fn data_range_satisfied(
    validator: &crate::core::reasoner::datatype_validation::DatatypeValidator,
    ranges: &[RangeDecl],
    role: &str,
    value: &Literal,
) -> Result<bool> {
    if value.datatype.is_none() {
        return Ok(true);
    }
    let mut unknown: Option<crate::Error> = None;
    for decl in ranges
        .iter()
        .filter(|decl| decl.role.as_deref() == Some(role))
    {
        match validator.literal_satisfies_data_range(value, &decl.range) {
            Ok(true) => {}
            // A definite violation is certain — it outranks an unknown range
            // (the old `.all` short-circuited to `false` on it too).
            Ok(false) => return Ok(false),
            Err(e) => unknown = Some(e),
        }
    }
    match unknown {
        Some(e) => Err(e),
        None => Ok(true),
    }
}

/// Apply `clause`'s head under `binding` (existential vars first, then the
/// ordinary head atoms).
pub(crate) fn apply_head(
    engine: &mut HyperTableauEngine,
    clause: &crate::dl_clauses::DLClause,
    binding: &Binding,
) -> Result<HeadOutcome> {
    // ── Constraint clause (empty head): a satisfied body is a clash ────────
    if clause.head.is_empty() {
        debug_assert!(
            clause.existential_head_vars.is_empty(),
            "clause {}: existential head vars without an ordinary head",
            clause.id
        );
        let grounded: Vec<String> = binding
            .iter()
            .map(|(var, term)| format!("{var}={}", term.repr()))
            .collect();
        // E25 §13.9.3: collect the conflicting premises' provenance. Both body
        // atoms of a `DisjointClasses` constraint are plain class facts, so the
        // conflict set can name the culprit decision exactly.
        let premise = matcher::binding_provenance(clause, binding, &engine.store);
        engine.record_clash_conflict(&[premise.prov], premise.degraded);
        return Ok(HeadOutcome::Clash(format!(
            "constraint clause {} satisfied with {}",
            clause.id,
            if grounded.is_empty() {
                "a ground body".to_string()
            } else {
                grounded.join(", ")
            }
        )));
    }
    // ── Existential head vars: fresh individuals (M1 fresh-only) ───────────
    let mut extended = binding.clone();
    for ev in &clause.existential_head_vars {
        let source = clause
            .head
            .iter()
            .find(|a| a.arguments.contains(&ev.name))
            .and_then(|a| a.arguments.iter().find(|x| **x != ev.name))
            .and_then(|arg| resolve(arg, binding, engine));
        let Some(Term::Node(source)) = source else {
            continue; // unresolvable source — nothing to witness
        };
        let witness = create_witness(engine, source, &ev.role, ev.inverse, &ev.filler.predicate)?;
        if let Some(witness) = witness {
            extended.insert(ev.name.clone(), Term::Node(witness));
        }
        if let Some(clash) = engine.pending_clash.take() {
            return Ok(HeadOutcome::Clash(clash));
        }
    }

    // ── Ordinary head atoms (conjunctive) ──────────────────────────────────
    for atom in &clause.head {
        // An existential head variable without a witness (its source node was
        // blocked — the traditional engine does not expand blocked nodes
        // either) makes the whole atom inapplicable: skip it, never misread
        // `?e_…` as a literal.
        if atom
            .arguments
            .iter()
            .any(|a| a.starts_with("?e_") && !extended.contains_key(a))
        {
            continue;
        }
        match apply_atom(engine, atom, &extended)? {
            HeadOutcome::Ok => {}
            other => return Ok(other),
        }
    }
    Ok(HeadOutcome::Ok)
}

/// Apply one ordinary head atom under `extended` (M2a factorisation shared by
/// [`apply_head`] and [`apply_head_atoms`]).
///
/// Covers equality, arity-1 class/data labels, arity-2 role/data edges and the
/// `Unsupported` returns for unbound/exotic terms; leftovers raised by nested
/// expansion are swept off [`HyperTableauEngine::pending_clash`]. Atoms that
/// cannot be applied (unbound terms) are no-ops — the caller decides whether
/// to skip or fail.
pub(crate) fn apply_atom(
    engine: &mut HyperTableauEngine,
    atom: &crate::dl_clauses::DLAtom,
    extended: &Binding,
) -> Result<HeadOutcome> {
    if matcher::is_equality_atom(atom) {
        return apply_equality(engine, &atom.predicate, extended);
    }
    match atom.arguments.len() {
        1 => {
            let Some(term) = resolve(&atom.arguments[0], extended, engine) else {
                return Ok(HeadOutcome::Ok);
            };
            match term {
                Term::Node(node) => {
                    if let Some(clash) = add_class(engine, node, &atom.predicate)? {
                        return Ok(HeadOutcome::Clash(clash));
                    }
                }
                Term::Value(value) => {
                    if let Some(clash) = range_head_check(engine, &atom.predicate, &value) {
                        return Ok(HeadOutcome::Clash(clash));
                    }
                }
            }
        }
        2 => {
            let from = resolve(&atom.arguments[0], extended, engine);
            let to = resolve(&atom.arguments[1], extended, engine);
            match (from, to) {
                (Some(Term::Node(from)), Some(Term::Node(to))) => {
                    add_role(engine, from, to, &atom.predicate)?;
                }
                (Some(Term::Node(from)), Some(Term::Value(value))) => {
                    if let Some(clash) = add_data(engine, from, &atom.predicate, &value)? {
                        return Ok(HeadOutcome::Clash(clash));
                    }
                }
                // Unbound or exotic head terms are outside the implemented
                // fragment — reported as `Unknown` by the engine.
                _ => {
                    return Ok(HeadOutcome::Unsupported(format!(
                        "unresolvable head atom {atom}"
                    )));
                }
            }
        }
        _ => {
            return Ok(HeadOutcome::Unsupported(format!(
                "head atom {atom} has arity ≥ 3"
            )));
        }
    }
    if let Some(clash) = engine.pending_clash.take() {
        return Ok(HeadOutcome::Clash(clash));
    }
    Ok(HeadOutcome::Ok)
}

/// Apply only `atoms` from a disjunctive clause head (M2a).
pub(crate) fn apply_head_atoms(
    engine: &mut HyperTableauEngine,
    clause: &crate::dl_clauses::DLClause,
    binding: &Binding,
    atoms: &[crate::dl_clauses::DLAtom],
) -> Result<HeadOutcome> {
    let mut extended = binding.clone();
    for ev in &clause.existential_head_vars {
        if !atoms.iter().any(|a| a.arguments.contains(&ev.name)) {
            continue;
        }
        let source = clause
            .head
            .iter()
            .find(|a| a.arguments.contains(&ev.name))
            .and_then(|a| a.arguments.iter().find(|x| **x != ev.name))
            .and_then(|arg| resolve(arg, binding, engine));
        if let Some(Term::Node(source)) = source
            && let Some(witness) =
                create_witness(engine, source, &ev.role, ev.inverse, &ev.filler.predicate)?
        {
            extended.insert(ev.name.clone(), Term::Node(witness));
        }
        if let Some(clash) = engine.pending_clash.take() {
            return Ok(HeadOutcome::Clash(clash));
        }
    }

    for atom in atoms {
        if atom
            .arguments
            .iter()
            .any(|a| a.starts_with("?e_") && !extended.contains_key(a))
        {
            continue;
        }
        match apply_atom(engine, atom, &extended)? {
            HeadOutcome::Ok => {}
            other => return Ok(other),
        }
    }
    Ok(HeadOutcome::Ok)
}

/// Resolve a clause term: an activation binding wins first (this is how a
/// head mention of an existential `?e_…` variable reaches its fresh
/// witness), then ordinary variables (unbound ⇒ `None`), then ground
/// constants — individual names resolve to nodes, everything else is a
/// literal. A `?e_…` name that is *not* in the binding (its witness was
/// skipped, e.g. blocked) resolves to `None` so the atom is skipped rather
/// than misread as a literal.
fn resolve(arg: &str, binding: &Binding, engine: &HyperTableauEngine) -> Option<Term> {
    if let Some(term) = binding.get(arg) {
        return Some(term.clone());
    }
    if matcher::is_variable(arg) || arg.starts_with("?e_") {
        return None;
    }
    if let Some(node) = engine.store.individual(arg) {
        return Some(Term::Node(node));
    }
    Some(Term::Value(Literal::new(arg.to_string())))
}

/// Derive `predicate(node)`: store fact + label + clash checks + pseudo
/// expansion. Returns `Some(reason)` on clash.
pub(crate) fn add_class(
    engine: &mut HyperTableauEngine,
    node: NodeId,
    predicate: &str,
) -> Result<Option<String>> {
    // E22 equality choice: a merge token is an action, not a label. Applying it
    // performs the journaled merge of the encoded pair and reports any clash
    // the collapse created (`merge_nodes` re-scans the survivor).
    if let Some((a, b)) = parse_card_merge_token(predicate) {
        if let Some(clash) = merge_nodes(engine, a, b)? {
            return Ok(Some(clash));
        }
        let survivor = engine.store.rep(a);
        return Ok(engine.merged_node_clash(survivor, "card-merge"));
    }
    // Soundness-first fragment guard: an unsupported class label (cardinality
    // restriction) is *not* derived — record why and let the loop surface
    // `Unknown` for the traditional fallback.
    if let Some(reason) = support::unsupported_class_predicate(predicate) {
        engine.unsupported = Some(reason);
        return Ok(None);
    }
    // A positive nominal `{a}` in *head* position identifies the node with
    // the named individual: merge it. A multi-name nominal `{a,b,…}` is a
    // disjunction over which individual the node denotes: on a **named** node
    // it is queued for the top-level split pre-pass (the same choice-point
    // machinery as a `⊔` label — never branched here, inside head
    // application); on an anonymous witness the split cannot name the node,
    // so the run declines. A negated nominal is handled by the class-level
    // clash check (`¬{a}` vs `{a}`) only; it does not merge.
    let mut node = engine.store.rep(node);
    if !predicate.starts_with('¬')
        && let Some(names) = nominal_filler_names(predicate)
    {
        if names.len() != 1 && !engine.store.has_individual(node) {
            engine.unsupported = Some(format!(
                "unsupported fragment: nominal label {predicate} on unnamed node {node} names {} individuals — a disjunction over which individual an anonymous witness denotes is not decided",
                names.len()
            ));
            return Ok(None);
        }
        if names.len() == 1 {
            let name = &names[0];
            let Some(individual) = engine.store.individual(name) else {
                engine.unsupported = Some(format!(
                    "unsupported fragment: nominal label {predicate} — individual {name} has no tableau node"
                ));
                return Ok(None);
            };
            let target = engine.store.rep(individual);
            if target != node {
                if engine.store.is_neq(node, target) {
                    return Ok(Some(format!(
                        "nominal {predicate} forces node {node} equal to known-distinct node {target}"
                    )));
                }
                if let Some(clash) = merge_nodes(engine, node, target)? {
                    return Ok(Some(clash));
                }
                node = engine.store.rep(node);
            }
        }
        // Multi-name on a named node: fall through — the label is inserted
        // below and queued for the top-level split pre-pass.
    }
    let _ = engine.store.insert_class_trail_prov(
        node,
        predicate,
        engine.current_prov,
        &mut engine.trail,
    );

    // A top-level `⊔` label is queued for the *top-level* split pre-pass. Never
    // split here: this function runs inside clause-head application, where a
    // choice point would drop the remaining conjunctive head atoms.
    if support::split_union(predicate).is_some() {
        engine.queue_union_split(node, predicate);
    }

    // Label (I1): map back to the ontology class when possible.
    let label = class_label(engine, predicate);
    engine
        .tableau
        .add_concept_to_node_no_queue_trail(node, label, &mut engine.trail)?;

    // Clash: bottom.
    if predicate == "owl:Nothing" || predicate == "http://www.w3.org/2002/07/owl#Nothing" {
        engine.record_clash_conflict(&[engine.current_prov], false);
        return Ok(Some(format!("individual at node {node} is in owl:Nothing")));
    }
    // Clash: complementary labels C ∧ ¬C (string-level duality — the clause
    // layer renders complements with the `¬` prefix).
    if let Some(base) = predicate.strip_prefix('¬') {
        if engine.store.node_has_class(node, base) {
            let other = engine.store.class_prov(node, base);
            engine.record_clash_conflict(&[engine.current_prov, other], false);
            return Ok(Some(format!("node {node} carries both {base} and ¬{base}")));
        }
    } else if engine.store.node_has_class(node, &format!("¬{predicate}")) {
        let other = engine.store.class_prov(node, &format!("¬{predicate}"));
        engine.record_clash_conflict(&[engine.current_prov, other], false);
        return Ok(Some(format!(
            "node {node} carries both {predicate} and ¬{predicate}"
        )));
    }

    // Pseudo-label expansion (∃/∀/⊓ …).
    if is_structural_predicate(predicate) {
        expand_label(engine, node, predicate)?;
    }
    Ok(None)
}

/// Derive `R(from, to)`: store fact + tableau edge (idempotent).
pub(crate) fn add_role(
    engine: &mut HyperTableauEngine,
    from: NodeId,
    to: NodeId,
    predicate: &str,
) -> Result<()> {
    let (from, to) = (engine.store.rep(from), engine.store.rep(to));
    let _ = engine.store.insert_role_trail_prov(
        from,
        to,
        predicate,
        engine.current_prov,
        &mut engine.trail,
    );
    let present = engine.tableau.nodes.get(from).is_some_and(|n| {
        n.role_successors
            .get(predicate)
            .is_some_and(|s| s.contains(&to))
    });
    if !present {
        engine
            .tableau
            .add_edge_trail(from, to, RoleLabel::parse(predicate), &mut engine.trail)?;
        // Universal instantiation on the new edge — see the function doc.
        instantiate_universals(engine, from, predicate, to)?;
    }
    Ok(())
}

/// Push the filler of every `∀R.C` label carried by `from` onto the target of
/// a **newly derived** `R` edge.
///
/// `∀R.C` is expanded exactly once per `(node, predicate)`
/// (`heads::expand_label`'s `expanded` set), so a node that received the label
/// *before* it had any `R`-successor used to keep it inert: a successor created
/// later — an `∃` witness, a told edge, a merge product — never received `C`,
/// and the run could answer `Satisfiable` while the tableau had a clash to
/// derive (the `A ⊑ ∀R.C`, `A ⊑ ∃R.⊤`, `C ⊑ ⊥` shape, and the W3C
/// `WebOnt-description-logic-102` family).
///
/// Instantiating on edge creation makes the rule order-independent: the two
/// orders ("label first, edge later" and "edge first, label later") derive the
/// same facts, which is exactly the completion-rule behaviour of the
/// traditional engine. Idempotent (the store dedups class facts), journaled
/// through the normal `add_class` trail path, and bounded: each `(edge, label)`
/// pair fires once per branch state.
fn instantiate_universals(
    engine: &mut HyperTableauEngine,
    from: NodeId,
    predicate: &str,
    to: NodeId,
) -> Result<()> {
    // Fast path: the overwhelming majority of nodes carry no `∀` label at all
    // — one label-set scan, no allocation, no store lookup.
    if !engine
        .store
        .node_classes(from)
        .any(|label| label.starts_with('∀'))
    {
        return Ok(());
    }
    // Collected first: `add_class` needs `&mut engine`, so the label borrow
    // must not live across the call.
    let labels: Vec<String> = engine
        .store
        .node_classes(from)
        .filter(|label| label.starts_with('∀'))
        .map(str::to_string)
        .collect();
    apply_universals(engine, &labels, predicate, to)
}

/// The instantiation half of [`instantiate_universals`]: push the fillers of
/// `labels` that match `predicate` onto `target`, skipping fillers the target
/// already carries (`add_class` ran its expansion and clash checks when the
/// fact was first derived, so re-running it would only repeat that work —
/// this is the common case on a re-derived edge).
fn apply_universals(
    engine: &mut HyperTableauEngine,
    labels: &[String],
    predicate: &str,
    target: NodeId,
) -> Result<()> {
    for label in labels {
        let Some(rest) = label.strip_prefix('∀') else {
            continue;
        };
        let (role, filler) = matcher::split_restriction(rest, &engine.store);
        if role != predicate || filler.is_empty() {
            continue;
        }
        if engine.store.node_has_class(target, filler) {
            continue;
        }
        if let Some(clash) = add_class(engine, target, filler)? {
            engine.pending_clash = Some(clash);
            break;
        }
        if engine.pending_clash.is_some() {
            break;
        }
    }
    Ok(())
}

/// Derive `p(node, value)`: store fact + data-successor node (a value-equal
/// successor of *any* role is reused, mirroring the traditional dedup) +
/// declared-range clash check.
pub(crate) fn add_data(
    engine: &mut HyperTableauEngine,
    node: NodeId,
    predicate: &str,
    value: &Literal,
) -> Result<Option<String>> {
    let node = engine.store.rep(node);
    match data_range_satisfied(
        &engine.tableau.datatype_validator,
        &engine.ranges,
        predicate,
        value,
    ) {
        Ok(true) => {}
        Ok(false) => {
            return Ok(Some(format!(
                "value {value} of data property {predicate} at node {node} is outside its declared range"
            )));
        }
        // F26: an unknown range declines instead of passing silently.
        Err(e) => {
            engine.unsupported = Some(format!(
                "unknown data range while checking data property {predicate}: {e}"
            ));
            return Ok(None);
        }
    }
    let _ = engine.store.insert_data_trail_prov(
        node,
        predicate,
        value.clone(),
        engine.current_prov,
        &mut engine.trail,
    );

    // Reuse an existing value-equal data successor if one exists.
    let successors: Vec<NodeId> = engine
        .tableau
        .nodes
        .get(node)
        .map(|n| n.role_successors.values().flatten().copied().collect())
        .unwrap_or_default();
    let existing = successors.into_iter().find(|&succ| {
        engine.tableau.nodes.get(succ).is_some_and(|sn| {
            sn.concepts
                .iter()
                .any(|c| matches!(c, ConceptLabel::DataValue(lit) if literal_matches(lit, value)))
        })
    });
    let target = if let Some(succ) = existing {
        succ
    } else {
        let succ = engine
            .tableau
            .add_node_trail(NodeType::Generated, &mut engine.trail)?;
        engine.store.ensure_node_trail(succ, &mut engine.trail);
        engine.tableau.add_concept_to_node_no_queue_trail(
            succ,
            ConceptLabel::DataValue(value.clone()),
            &mut engine.trail,
        )?;
        succ
    };
    // Tableau edge only — a data predicate must NOT land in the store's
    // *role* index (the matcher joins `p(x, v)` against the data index; a
    // role fact under the same functor would bind `v` to the successor node
    // and turn functional-data equality into a mixed Node/Value clash).
    let present = engine.tableau.nodes.get(node).is_some_and(|n| {
        n.role_successors
            .get(predicate)
            .is_some_and(|s| s.contains(&target))
    });
    if !present {
        engine.tableau.add_edge_trail(
            node,
            target,
            RoleLabel::parse(predicate),
            &mut engine.trail,
        )?;
    }
    Ok(None)
}

/// Datatype-aware value equality (untagged sides match any tagging).
fn literal_matches(a: &Literal, b: &Literal) -> bool {
    a.value == b.value
        && (a.language.is_none() || b.language.is_none() || a.language == b.language)
        && (a.datatype.is_none() || b.datatype.is_none() || a.datatype == b.datatype)
}

/// Apply an equality head atom `[t₁ == t₂]` (or `[t₁ != t₂]`).
fn apply_equality(
    engine: &mut HyperTableauEngine,
    predicate: &str,
    binding: &Binding,
) -> Result<HeadOutcome> {
    let inner = predicate
        .strip_prefix('[')
        .and_then(|p| p.strip_suffix(']'));
    let Some(inner) = inner else {
        return Ok(HeadOutcome::Ok);
    };
    let (negated, (lhs, rhs)) = if let Some((a, b)) = inner.split_once("!=") {
        (true, (a.trim(), b.trim()))
    } else if let Some((a, b)) = inner.split_once("==") {
        (false, (a.trim(), b.trim()))
    } else {
        return Ok(HeadOutcome::Ok);
    };

    let left = resolve(lhs, binding, engine);
    let right = resolve(rhs, binding, engine);
    match (left, right) {
        (Some(Term::Node(a)), Some(Term::Node(b))) => {
            let equal = engine.store.rep(a) == engine.store.rep(b);
            if negated {
                if equal {
                    return Ok(HeadOutcome::Clash(format!(
                        "inequality required but nodes {a} and {b} are equal"
                    )));
                }
                engine.store.add_neq_trail(a, b, &mut engine.trail);
                return Ok(HeadOutcome::Ok);
            }
            if !equal {
                if engine.store.is_neq(a, b) || engine.tableau.are_inequal(a, b) {
                    return Ok(HeadOutcome::Clash(format!(
                        "equality forced between known-distinct individuals (nodes {a} and {b})"
                    )));
                }
                // E34: the merge re-scans the survivor; a contradictory
                // collapse is a genuine clash, not a model choice.
                if let Some(reason) = merge_nodes(engine, a, b)? {
                    return Ok(HeadOutcome::Clash(reason));
                }
            }
        }
        (Some(Term::Value(a)), Some(Term::Value(b))) => {
            if !literal_matches(&a, &b) {
                return Ok(HeadOutcome::Clash(format!(
                    "functional value clash: {a} ≠ {b}"
                )));
            }
        }
        _ => {
            return Ok(HeadOutcome::Unsupported(format!(
                "mixed or unresolvable equality head {predicate}"
            )));
        }
    }
    Ok(HeadOutcome::Ok)
}

/// Merge two nodes through the traditional machinery (journal, edge
/// redirection, label union), preferring a nominal survivor, then rewrite the
/// store.
///
/// Returns the clash the merge itself created, if any. The tableau half
/// re-scans the survivor's final label set (E34), so a merge that combines
/// `C` with `¬C` — in any primitive/complex rendering — or places
/// `owl:Nothing` on the survivor registers an ordinary [`Clash`] in the
/// detector. This function drains that clash into a reason for the caller to
/// turn into [`HeadOutcome::Clash`], keeping the engine's `clash` slot (not the
/// shared tableau detector) as the hyper loop's control signal.
pub(crate) fn merge_nodes(
    engine: &mut HyperTableauEngine,
    a: NodeId,
    b: NodeId,
) -> Result<Option<String>> {
    let (survivor, away) = match (
        engine.tableau.node_nominal(a).is_some(),
        engine.tableau.node_nominal(b).is_some(),
    ) {
        (true, false) => (a, b),
        (false, true) => (b, a),
        _ => (a.min(b), a.max(b)),
    };
    // E24 Phase C: the live merge journals both halves. The tableau half also
    // clears the `pending_queue` growth from its queueing label copies
    // (§11.4 invariant, not journaled), so no extra clear is needed here.
    engine
        .tableau
        .merge_nodes_trail(survivor, away, &mut engine.trail)?;
    engine.store.merge_trail_with_decision(
        away,
        survivor,
        // E25 §13.10: the merge decision is the **top open point** under which
        // the merge fired (0 when no trail is active). A merge's applicability
        // depends on the whole current path, so using the last activation's
        // decision would under-approximate the cone.
        engine.branch_stack.last().map_or(0, |point| point.id),
        &mut engine.trail,
    );
    // E34: the tableau half's post-merge re-scan is the general clash check.
    let clash = engine
        .tableau
        .clash_detector()
        .clashes()
        .first()
        .map(|clash| clash.explanation.clone());
    engine.tableau.clash_detector_mut().clear();
    // Universal instantiation over the merged node: the survivor now carries
    // the union of both label sets *and* the union of both successor sets, and
    // neither half went through `add_role`/`add_class`, so no hook has seen the
    // new (label, edge) pairs. Without this the `∀` half of a merge is inert —
    // the `≤1`-merge + `∀` shape (W3C `WebOnt-description-logic-015`) answered
    // `Satisfiable` on an ontology with a real clash to derive.
    let instantiated_clash = instantiate_merged_universals(engine, survivor)?;
    engine.debug_assert_checkpoint_invariants();
    Ok(instantiated_clash.or(clash))
}

/// [`instantiate_universals`] over **every** outgoing edge of `node` after a
/// merge (the cheap cross product: `|∀ labels| × |successors|`, both bounded by
/// the merge itself). Idempotent — `add_class` only journals genuinely new
/// facts — and it consumes `pending_clash` so the §11.4 checkpoint invariant
/// still holds when it returns.
fn instantiate_merged_universals(
    engine: &mut HyperTableauEngine,
    node: NodeId,
) -> Result<Option<String>> {
    // Labels first: a merged node without `∀` (the common case) is free —
    // neither the edge list nor the cross product is built.
    let labels: Vec<String> = engine
        .store
        .node_classes(node)
        .filter(|label| label.starts_with('∀'))
        .map(str::to_string)
        .collect();
    if labels.is_empty() {
        return Ok(None);
    }
    let edges: Vec<(String, NodeId)> = engine
        .tableau
        .nodes
        .get(node)
        .map(|n| {
            n.role_successors
                .iter()
                .flat_map(|(role, targets)| {
                    targets.iter().map(|target| (role.to_string(), *target))
                })
                .collect()
        })
        .unwrap_or_default();
    let mut clash = None;
    for (role, target) in edges {
        if clash.is_some() {
            break;
        }
        apply_universals(engine, &labels, &role, target)?;
        if let Some(pending) = engine.pending_clash.take() {
            clash = Some(pending);
        }
    }
    Ok(clash)
}

/// Create a fresh individual witnessing `source --role--> e` with the filler
/// predicate. Returns `None` when the source node is blocked (M1 reuses the
/// traditional blocking checker; no witness *reuse* — fresh-only).
pub(crate) fn create_witness(
    engine: &mut HyperTableauEngine,
    source: NodeId,
    role: &str,
    inverse: bool,
    filler_predicate: &str,
) -> Result<Option<NodeId>> {
    let source = engine.store.rep(source);
    if engine
        .blocking
        .is_blocked(&engine.tableau.nodes[source], &engine.tableau.nodes)
        .is_some()
    {
        return Ok(None);
    }
    let witness = engine
        .tableau
        .add_node_trail(NodeType::Generated, &mut engine.trail)?;
    engine.store.ensure_node_trail(witness, &mut engine.trail);
    engine.stats.fresh_individuals += 1;

    let predicate = if inverse {
        format!("inv({role})")
    } else {
        role.to_string()
    };
    add_role(engine, source, witness, &predicate)?;

    if let Some(clash) = add_class(engine, witness, filler_predicate)? {
        engine.pending_clash = Some(clash);
    }
    Ok(Some(witness))
}

/// Expand a structural pseudo label on `node`:
/// `∃R.C` → fresh witness, `∀R.C` → push `C` to every `R`-successor,
/// `(C ⊓ D)` → conjuncts. Fired at most once per `(node, predicate)`
/// (termination).
pub(crate) fn expand_label(
    engine: &mut HyperTableauEngine,
    node: NodeId,
    predicate: &str,
) -> Result<()> {
    let key = (node, predicate.to_string());
    if !engine.expanded.insert(key.clone()) {
        return Ok(());
    }
    engine
        .trail
        .push(super::trail::TrailRecord::ExpandedInserted { node, key: key.1 });
    if let Some(rest) = predicate.strip_prefix('∃') {
        let (role, filler) = matcher::split_restriction(rest, &engine.store);
        if !role.is_empty() && !filler.is_empty() {
            let _ = create_witness(engine, node, role, false, filler)?;
        }
        return Ok(());
    }
    if let Some(rest) = predicate.strip_prefix('∀') {
        let (role, filler) = matcher::split_restriction(rest, &engine.store);
        if !role.is_empty() && !filler.is_empty() {
            let targets: Vec<NodeId> = engine
                .store
                .role_tuples(role)
                .iter()
                .filter(|&&(f, _)| f == node)
                .map(|&(_, t)| t)
                .collect();
            for target in targets {
                if let Some(clash) = add_class(engine, target, filler)? {
                    engine.pending_clash = Some(clash);
                }
            }
        }
        return Ok(());
    }
    // Object cardinality `≥n R.C` (and the `≥` half of `=n`, plus the dualised
    // `¬≤n → ≥n+1`): count the live filler-successors and create only the
    // missing witnesses, then assert the counted witnesses pairwise distinct.
    // `≤`/`=` upper bounds are constraints, not generative: they run at the
    // saturation fixpoint (`engine::check_cardinality_constraints`), never
    // inside head application.
    if let Some(card) = support::parse_object_cardinality(predicate, Some(&engine.store)) {
        match card.requirement() {
            support::CardRequirement::Ge(n) => {
                expand_min_cardinality(engine, node, &card.role, &card.filler, n)?;
            }
            support::CardRequirement::Eq(n) if n > 0 => {
                expand_min_cardinality(engine, node, &card.role, &card.filler, n)?;
            }
            support::CardRequirement::False => {
                engine.pending_clash = Some(format!(
                    "cardinality {predicate} at node {node} is unsatisfiable (¬≥0)"
                ));
            }
            // `Eq(0)`, `Le(_)` and `NotEq(_)` are fixpoint constraints.
            support::CardRequirement::Eq(_)
            | support::CardRequirement::Le(_)
            | support::CardRequirement::NotEq(_) => {}
        }
        return Ok(());
    }
    // Only a *non-union* parenthesised group is an intersection. `⊓` may appear
    // inside a disjunct (`((B1 ⊓ B2) ⊔ C)`); that label's top-level operator is
    // `⊔`, so it is queued for the top-level split pre-pass and must not be
    // split as an intersection here (which would fabricate `(B1` / `B2) ⊔ C`
    // labels). Splitting is parenthesis-aware, so nested intersections keep
    // their inner groups intact.
    if let Some(conjuncts) = support::split_intersection(predicate) {
        for conjunct in conjuncts {
            if let Some(clash) = add_class(engine, node, &conjunct)? {
                engine.pending_clash = Some(clash);
            }
        }
    }
    Ok(())
}

/// Expand a `≥n R.C` label (also the `≥` half of `=1`): reuse the live
/// filler-successors and create only the missing `n − existing` witnesses.
///
/// Distinctness is certified **only for the witnesses this expansion creates**:
/// pairwise among the fresh witnesses and between each fresh witness and each
/// pre-existing counted successor (the fresh nodes are new, and the label
/// demands `n` distinct elements). Distinctness among **pre-existing**
/// successors is never asserted — they may legally denote the same individual
/// (`≥n` can add compensating witnesses), so such a pair is not entailed.
/// When the pre-existing set already meets the bound, no inequality is
/// recorded; a later merge below the bound is caught by the fixpoint `≥n`
/// decline (`engine::check_cardinality_constraints`).
///
/// Counting is filler-aware and representative-normalised, so re-expansion
/// after a merge is a no-op once `n` successors exist (idempotence).
pub(crate) fn expand_min_cardinality(
    engine: &mut HyperTableauEngine,
    node: NodeId,
    role: &str,
    filler: &str,
    required: u32,
) -> Result<()> {
    let required = required as usize;
    // Nominal fillers name a *finite* set of individuals, so `≥n R.{a}` is
    // satisfiable only for n ≤ |{a}|: the witnesses cannot be fresh.
    if let Some(names) = nominal_filler_names(filler) {
        return expand_nominal_min_cardinality(engine, node, role, &names, required);
    }
    let pre_existing = matcher::filler_successors(&engine.store, node, role, filler);
    // Strict surplus: aliasing among the extra successors is legal, so assert
    // nothing. Also assert nothing when the pre-existing set already meets the
    // bound: those successors may legally alias, so `neq` is **not** entailed.
    if pre_existing.len() >= required {
        return Ok(());
    }
    let inverse = support::inverse_role_inner(role);
    let (plain_role, inverse) = match inverse {
        // `inv(R)(node, witness)` is `R(witness, node)`; `create_witness`
        // stores the explicit `inv(R)` edge, which the counting helper reads.
        Some(inner) => (inner, true),
        None => (role, false),
    };
    let mut created = Vec::new();
    for (iteration, _) in (pre_existing.len()..required).enumerate() {
        if cardinality_budget_declined(engine, iteration) {
            return Ok(());
        }
        let Some(witness) = create_witness(engine, node, plain_role, inverse, filler)? else {
            // Blocked source: mirror the ∃ expansion policy (the traditional
            // engine does not expand blocked nodes either).
            break;
        };
        created.push(engine.store.rep(witness));
    }
    // Only the expansion's own fresh witnesses are entailed-distinct: they are
    // new nodes, and the label demands `n` distinct elements. Claiming
    // distinctness among pre-existing successors is *not* sound (they may
    // denote the same individual; `≥n` can add compensating witnesses), so
    // those pairs are left to the fixpoint `≥n` decline instead.
    //
    // E28: this is the `O(n²)` part. Re-check the work budget every 256
    // assertions (the fact/inequality charge) so a large accepted bound stops
    // as `Unknown` instead of building the whole inequality set.
    let mut pair_checks = 0usize;
    for i in 0..created.len() {
        for j in (i + 1)..created.len() {
            if cardinality_budget_declined(engine, pair_checks) {
                return Ok(());
            }
            assert_certified_neq(engine, created[i], created[j]);
            pair_checks += 1;
        }
    }
    for &fresh in &created {
        for &old in &pre_existing {
            if cardinality_budget_declined(engine, pair_checks) {
                return Ok(());
            }
            assert_certified_neq(engine, fresh, old);
            pair_checks += 1;
        }
    }
    Ok(())
}

/// The individual names of a nominal filler `{a}` / `{a,b,…}`, or `None` when
/// `filler` is not a nominal.
fn nominal_filler_names(filler: &str) -> Option<Vec<String>> {
    let inner = filler.strip_prefix('{')?.strip_suffix('}')?;
    let names: Vec<String> = inner
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect();
    (!names.is_empty()).then_some(names)
}

/// Apply the merge semantics of the **seeded** nominal labels once, at
/// construction (`HyperTableauEngine::new`).
///
/// `ClassAssertion(ObjectOneOf(x), c)` seeds the `{x}` fact directly into the
/// store — it never passes through [`add_class`], whose nominal-head branch is
/// what performs the forced identification `c ≡ x` (and surfaces the
/// `DifferentIndividuals` clash it can raise). Without this pass the seeded
/// form would bypass the merge and the engine could answer `Satisfiable` on
/// an inconsistent ontology (accepted but undecided). A node's own `{x}` label
/// is a no-op; multi-name facts are left to the top-level split queue (they
/// are queued by `new`'s union-seeding pass), and an unresolvable individual
/// declines the run with an actionable reason.
///
/// Runs before the first choice point, so the merge is permanent state
/// (the trail is inactive and drops the records — exactly like seeding).
pub(crate) fn apply_seeded_nominal_merges(engine: &mut HyperTableauEngine) -> Result<()> {
    let mut nominals: Vec<(NodeId, String)> = engine
        .store
        .class_facts()
        .filter(|(_, pred)| pred.starts_with('{') && pred.ends_with('}'))
        .map(|(node, pred)| (node, pred.to_string()))
        .collect();
    // The store iterates a `HashSet`; sort for run-to-run determinism.
    nominals.sort();
    for (node, predicate) in nominals {
        if engine.clash.is_some() || engine.unsupported.is_some() {
            break;
        }
        let Some(names) = nominal_filler_names(&predicate) else {
            continue;
        };
        if names.len() != 1 {
            // Multi-name: the top-level split pre-pass decides it (queued by
            // `new`); an anonymous carrier is declined there too.
            continue;
        }
        let name = &names[0];
        let node = engine.store.rep(node);
        let Some(individual) = engine.store.individual(name) else {
            engine.unsupported.get_or_insert(format!(
                "unsupported fragment: nominal label {predicate} — individual {name} has no tableau node"
            ));
            continue;
        };
        let target = engine.store.rep(individual);
        if target == node {
            continue;
        }
        if engine.store.is_neq(node, target) {
            engine.clash.get_or_insert(format!(
                "nominal {predicate} forces node {node} equal to known-distinct node {target}"
            ));
            continue;
        }
        if let Some(clash) = merge_nodes(engine, node, target)? {
            engine.clash.get_or_insert(clash);
        }
    }
    Ok(())
}

/// Satisfy `≥n R.{a,…}` without creating fresh witnesses: the filler names a
/// finite set, so `n` greater than the number of **distinct** named individuals
/// is a genuine clash. Each required individual is connected by `role`.
fn expand_nominal_min_cardinality(
    engine: &mut HyperTableauEngine,
    node: NodeId,
    role: &str,
    names: &[String],
    required: usize,
) -> Result<()> {
    let mut nodes = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for name in names {
        let Some(individual) = engine.store.individual(name) else {
            engine.unsupported = Some(format!(
                "unsupported fragment: nominal cardinality filler {{{name}}} at node {node} — the individual has no tableau node (TBox-only nominal); declare or assert it in the ABox"
            ));
            return Ok(());
        };
        let individual = engine.store.rep(individual);
        if seen.insert(individual) {
            nodes.push(individual);
        }
    }
    if required > nodes.len() {
        engine.pending_clash = Some(format!(
            "cardinality ≥{required}{role}.{{{}}} at node {node} violated: the nominal filler has only {} distinct individual(s)",
            names.join(","),
            nodes.len()
        ));
        return Ok(());
    }
    for &target in nodes.iter().take(required) {
        add_role(engine, node, target, role)?;
    }
    Ok(())
}

/// Record `a ≠ b` when the pair denotes distinct nodes and is not already the
/// same nominal (`same-rep` / same-nominal pairs are skipped).
fn assert_certified_neq(engine: &mut HyperTableauEngine, a: NodeId, b: NodeId) {
    if engine.store.rep(a) == engine.store.rep(b) || same_nominal(engine, a, b) {
        return;
    }
    engine.store.add_neq_trail(a, b, &mut engine.trail);
}

/// Whether two nodes carry the same nominal label (the same individual).
pub(crate) fn same_nominal(engine: &HyperTableauEngine, a: NodeId, b: NodeId) -> bool {
    match (
        engine.tableau.node_nominal(a),
        engine.tableau.node_nominal(b),
    ) {
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

/// Head-level data-range atom `Range(v)` with `v` bound to a literal —
/// validated against the declared range with the matching range predicate.
/// (The fact-level check in [`add_data`] is the primary path; this covers
/// range heads whose property the fact check does not key on.)
fn range_head_check(
    engine: &mut HyperTableauEngine,
    predicate: &str,
    value: &Literal,
) -> Option<String> {
    if value.datatype.is_none() || !predicate.ends_with(')') {
        return None;
    }
    let open = predicate.rfind('(')?;
    let range_pred = &predicate[..open];
    let declared = engine.ranges.iter().find(|d| d.pred == range_pred)?;
    match engine
        .tableau
        .datatype_validator
        .literal_satisfies_data_range(value, &declared.range)
    {
        Ok(true) => None,
        Ok(false) => Some(format!(
            "value {value} does not satisfy declared range {range_pred}"
        )),
        // F26: an unknown range (unknown datatype IRI / facet) is an OWL 2
        // conformance error — decline rather than read it as satisfied.
        Err(e) => {
            engine.unsupported = Some(format!(
                "unknown data range {range_pred} while checking a range head: {e}"
            ));
            None
        }
    }
}

/// The `ConceptLabel` mirroring a class fact predicate (I1).
fn class_label(engine: &HyperTableauEngine, predicate: &str) -> ConceptLabel {
    if predicate == "owl:Thing" || predicate == "http://www.w3.org/2002/07/owl#Thing" {
        return ConceptLabel::Complex(Box::new(ClassExpression::Class(Class::thing())));
    }
    if predicate == "owl:Nothing" || predicate == "http://www.w3.org/2002/07/owl#Nothing" {
        return ConceptLabel::Complex(Box::new(ClassExpression::Class(Class::nothing())));
    }
    if let Some(base) = predicate.strip_prefix('¬') {
        if let Some(iri) = engine.class_iris.get(base) {
            return ConceptLabel::Complex(Box::new(ClassExpression::ObjectComplementOf(Box::new(
                ClassExpression::Class(Class::new(iri.clone())),
            ))));
        }
        return ConceptLabel::NegatedAtomic(base.to_string());
    }
    if let Some(iri) = engine.class_iris.get(predicate) {
        return ConceptLabel::Complex(Box::new(ClassExpression::Class(Class::new(iri.clone()))));
    }
    // Pseudo-atoms (`∃R.C`, `(C ⊓ D)`, `def:N`, …) have no reverse mapping
    // from their string form; they are carried as atomic labels.
    ConceptLabel::Atomic(predicate.to_string())
}
