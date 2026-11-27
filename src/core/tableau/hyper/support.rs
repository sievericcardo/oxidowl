//! Soundness-first fragment guard for the hyper engine (design §soundness-first).
//!
//! The engine only **decides** the class-label shapes it actually evaluates:
//!
//! * plain class / individual predicates (`A`, `owl:Thing`, `def:N`, …) —
//!   stored and matched directly;
//! * `¬A` — the clause layer's complement literal, handled by the clash check;
//! * the structural pseudo-atoms [`super::heads::expand_label`] expands:
//!   `∃R.C`, `∀R.C`, `(A ⊓ B)`;
//! * nominal pseudo-atoms `{a}` — matched against the node graph by
//!   [`super::matcher::node_satisfies`] (inert in head position).
//!
//! Positive **top-level** `ObjectUnionOf` pseudo-atoms (`(B ⊔ C)`, `(A ⊔ B ⊔ C)`,
//! a bare `A ⊔ B`) are supported class labels: the engine splits them in a
//! dedicated **top-level** pre-pass (`engine::process_pending_unions`) and
//! branches with the normal choice-point machinery. Body occurrences are
//! evaluated by [`super::matcher::node_satisfies`] as "some operand holds",
//! which is the logically equivalent per-disjunct reading of a Horn body.
//!
//! Everything else is **outside the implemented fragment** and must surface as
//! [`super::HyperResult::Unknown`] so the factory falls back to the traditional
//! engine. The current gaps are the cardinality pseudo-atoms `≤nR.C` /
//! `≥nR.C` / `=nR.C` (accepted but never enforced), the complement of a union
//! (`¬(B ⊔ C)`, which is a conjunction and is not split), and empty-bodied
//! **free-variable** disjunctive clauses (a `⊔` in subclass/equivalence
//! position: nothing grounds the head variable, so the disjuncts can never be
//! applied). Cardinality expansion / grounded free-variable union heads land
//! in later milestones.
//!
//! Negation representation: [`crate::dl_clauses::DLAtom`] keeps negation in
//! `is_positive`; `predicate` stays plain (`Display` adds the `not(...)`
//! wrapper). Complements rendered into the *label* string use the `¬` prefix
//! (e.g. `NegatedAtomic` seeding), so the classifier strips leading `¬` before
//! inspecting the operator syntax. Consequently `not(B)` (predicate `B`,
//! `is_positive == false`) and `¬B` both classify as the plain class `B`.

use super::fact_store::GroundFactStore;
use super::matcher;
use crate::dl_clauses::DLClause;

/// `Some(actionable reason)` when `predicate` is outside the implemented
/// class-label fragment, `None` when the engine handles it.
#[must_use]
pub(crate) fn unsupported_class_predicate(predicate: &str) -> Option<String> {
    let base = strip_negation(predicate);
    if base.is_empty() {
        return None;
    }

    // ── Cardinality pseudo-atoms ───────────────────────────────────────────
    // `compile_class_expression_to_atom` renders ≥n/≤n/=n as `≥nR.C` /
    // `≤nR.C` / `=nR.C`; the union machinery additionally mints
    // `atLeast(n,R,C)`. Both are accepted as structural labels but never
    // expanded. `atMost(n,R,C)` is the HermiT-style marker of
    // `FunctionalObjectProperty`; its semantics is carried by the equality
    // clause, and the marker atom itself is inert (empty body, unbound
    // variable), so it is not a fragment gap.
    if base.starts_with('≤')
        || base.starts_with('≥')
        || (base.starts_with('=') && base.chars().nth(1).is_some_and(|c| c.is_ascii_digit()))
        || base.starts_with("atLeast(")
    {
        return Some(format!(
            "unsupported fragment: cardinality restriction ({predicate}) — ≤n/≥n expansion is not implemented"
        ));
    }

    // ── ObjectUnionOf pseudo-atoms ────────────────────────────────────────
    // A positive *top-level* union group is a supported label: the engine
    // queues it (`heads::add_class`) and splits it at the top level of the
    // saturation loop — never inside head application, where a choice point
    // would drop the remaining conjunctive head atoms.
    //
    // The complement of a union is *not* a disjunction (`¬(B ⊔ C)` is
    // `¬B ⊓ ¬C`), and `expand_label` has no complement case: decline it.
    if base != predicate && base.contains('⊔') {
        return Some(format!(
            "unsupported fragment: negated ObjectUnionOf ({predicate}) — a complement of a disjunction is not split by the engine"
        ));
    }
    if split_union(predicate).is_some() {
        return None;
    }
    // A union nested inside a supported container (`(A ⊓ (B ⊔ C))`,
    // `∃R.(B ⊔ C)`) needs no handling here: `expand_label` turns the
    // container into its parts, and the nested union then reaches the
    // top-level splitter as its own label. Anything else falls through to
    // the operator-syntax check below and is declined.

    // ── Structural pseudo-atoms `expand_label` evaluates ───────────────────
    if let Some(rest) = base.strip_prefix('∃').or_else(|| base.strip_prefix('∀')) {
        return if has_restriction_shape(rest) {
            None
        } else {
            Some(generic_reason(predicate))
        };
    }
    if base.starts_with('(') && base.ends_with(')') && base.contains('⊓') {
        return None;
    }
    // Nominal `{a}` — body-matched by `node_satisfies`.
    if base.starts_with('{') && base.ends_with('}') {
        return None;
    }

    // ── Data-range constraint labels `range(var)` ─────────────────────────
    // `compile_data_range_to_constraint` renders a unary range atom as
    // `xsd:string(X2)` / `range(v)` (the variable is embedded in the functor
    // string as well as the argument list). `heads::range_head_check` evaluates
    // these; they are not class expressions, so the prefix is the only part to
    // classify.
    if !base.starts_with('(')
        && base.ends_with(')')
        && let Some(open) = base.find('(')
        && !has_operator_syntax(&base[..open])
    {
        return None;
    }

    // ── Plain class / individual predicate ────────────────────────────────
    if has_operator_syntax(base) {
        return Some(generic_reason(predicate));
    }
    None
}

/// Scan the seeded class facts and the generated clause set (heads **and**
/// bodies) for the first unsupported unary class atom. Only unary, non-equality
/// atoms are classified: role/data atoms (arity ≥ 2) and equality pseudo-atoms
/// (`[t₁ == t₂]`) are never class labels.
#[must_use]
pub(crate) fn scan_unsupported(store: &GroundFactStore, clauses: &[DLClause]) -> Option<String> {
    for (_, predicate) in store.class_facts() {
        if let Some(reason) = unsupported_class_predicate(predicate) {
            return Some(reason);
        }
    }
    for clause in clauses {
        // An empty-bodied multi-head clause with a free variable has no
        // grounding: `match_clause` returns the single empty binding and
        // `apply_head_atoms` silently skips every unbound disjunct, so the
        // engine would saturate to `Satisfiable` without deriving anything.
        // (`axiom_compilers` emits these for a `⊔` in subclass/equivalence
        // position — `(B ⊔ C ⊔ D) ⊑ E` — and for the `DisjointClasses` union
        // arm.) A *ground* empty-bodied disjunction (`C(a) ∨ D(a)`, constant
        // arguments) remains supported.
        if clause.head.len() > 1
            && clause.body.is_empty()
            && clause
                .head
                .iter()
                .any(|atom| atom.arguments.iter().any(|arg| matcher::is_variable(arg)))
        {
            return Some(format!(
                "unsupported fragment: ungrounded disjunctive clause {} ({clause}) — free-variable disjunction cannot be grounded; subclass/equivalence union clauses land in M2b",
                clause.id
            ));
        }
        for atom in clause.body.iter().chain(clause.head.iter()) {
            if atom.arguments.len() != 1 || matcher::is_equality_atom(atom) {
                continue;
            }
            // Negation lives in `is_positive`; `predicate` stays plain (the
            // `not(...)` wrapper exists only in `Display`), so classify the
            // predicate directly.
            if let Some(reason) = unsupported_class_predicate(&atom.predicate) {
                return Some(reason);
            }
        }
    }
    None
}

/// Whether `predicate` is a **bare named-class label** — the only shape the
/// E25 unsatisfiable-disjunct filter may discard.
///
/// Deliberately conservative: anything that could be a complex expression
/// (`(A ⊓ B)`, `∃R.C`, a nested `⊔`), a complement (`¬A`), a nominal (`{a}`),
/// a cardinality or other functor pseudo-atom (`≤1R.C`, `xsd:string(X)`), an
/// equality (`[a == b]`) or a role/data predicate is rejected. The caller also
/// checks the atom is unary; a false negative here only loses pruning, while a
/// false positive could discard a satisfiable branch (unsound).
///
/// Polarity is not part of the check: the clause layer writes head-position
/// class atoms with a `not(...)` display convention, so the engine's applied
/// semantics — not the flag — decides what a head atom asserts.
#[must_use]
pub(crate) fn is_bare_class_predicate(predicate: &str) -> bool {
    let predicate = predicate.trim();
    if predicate.is_empty() {
        return false;
    }
    if predicate.starts_with('¬')
        || predicate.starts_with('∃')
        || predicate.starts_with('∀')
        || predicate.starts_with('(')
        || predicate.starts_with('[')
        || predicate.starts_with('⊓')
        || predicate.starts_with('⊔')
        || predicate.starts_with('{')
        || predicate.starts_with('≤')
        || predicate.starts_with('≥')
        || predicate.starts_with('=')
        || predicate.starts_with("atLeast(")
        || predicate.starts_with("atMost(")
    {
        return false;
    }
    // An inner operator or functor shape means this is not a plain name.
    // Parentheses and spaces are rejected too: a real IRI may contain them
    // (which only costs pruning), but an expression always does.
    if predicate.contains('⊔')
        || predicate.contains('⊓')
        || predicate.contains(' ')
        || predicate.contains('(')
        || predicate.contains(')')
    {
        return false;
    }
    // Reuse the fragment classifier so the filter can never outrun the set of
    // predicates the engine accepts as plain class labels.
    unsupported_class_predicate(predicate).is_none()
}

/// Strip the label-layer complement prefix(es): `¬¬A` → `A`.
fn strip_negation(mut predicate: &str) -> &str {
    while let Some(rest) = predicate.strip_prefix('¬') {
        predicate = rest;
    }
    predicate
}

/// Split a positive **top-level** union label into its operands, or `None`
/// when `predicate` is not a top-level disjunction.
///
/// Parenthesis depth is tracked so an inner group is preserved as one operand:
/// `(A ⊔ (B ⊓ C) ⊔ D)` yields `["A", "(B ⊓ C)", "D"]`, and
/// `(A ⊓ (B ⊔ C))` is *not* split (its top-level operator is `⊓`; the inner
/// union surfaces later through `expand_label`). A complement (`¬(B ⊔ C)`)
/// is never split.
#[must_use]
pub(crate) fn split_union(predicate: &str) -> Option<Vec<String>> {
    let trimmed = predicate.trim();
    if trimmed.starts_with('¬') {
        return None;
    }
    let operands = split_top_level_union(strip_outer_parens(trimmed));
    (operands.len() >= 2).then_some(operands)
}

/// Strip one parenthesis pair only when it encloses the whole string
/// (`(A ⊔ B)` → `A ⊔ B`); `(A) ⊔ (B)` keeps both operand parentheses.
fn strip_outer_parens(predicate: &str) -> &str {
    if !predicate.starts_with('(') || !predicate.ends_with(')') {
        return predicate;
    }
    let mut depth = 0usize;
    for (index, ch) in predicate.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    // The first `(` closes at `index`: only an outer pair when
                    // that is the final character.
                    return if index == predicate.len() - 1 {
                        &predicate[1..predicate.len() - 1]
                    } else {
                        predicate
                    };
                }
            }
            _ => {}
        }
    }
    predicate
}

/// Split `inner` on its depth-0 `⊔` separators (nested groups stay intact).
fn split_top_level_union(inner: &str) -> Vec<String> {
    let mut operands = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (index, ch) in inner.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            '⊔' if depth == 0 => {
                operands.push(inner[start..index].trim().to_string());
                start = index + ch.len_utf8();
            }
            _ => {}
        }
    }
    operands.push(inner[start..].trim().to_string());
    operands.retain(|operand| !operand.is_empty());
    operands
}

/// Whether a `∃`/`∀` tail has the `role.filler` shape `expand_label` can split.
fn has_restriction_shape(rest: &str) -> bool {
    rest.split_once('.')
        .is_some_and(|(role, filler)| !role.is_empty() && !filler.is_empty())
}

/// Operator syntax left after the recognised shapes → outside the fragment.
///
/// The clause layer emits operator pseudo-atoms with a **prefix** syntax, so
/// only leading markers are inspected. Scanning the whole string would flag
/// malformed class IRIs produced by traditional axiom processing (e.g. a
/// `Class` whose IRI embeds `ObjectSomeValuesFrom { … }`), which are inert
/// labels, not fragment constructs.
fn has_operator_syntax(predicate: &str) -> bool {
    predicate.starts_with('(')
        || predicate.starts_with('[')
        || predicate.starts_with('⊓')
        || predicate.starts_with('⊔')
        || (predicate.starts_with('{') && !predicate.ends_with('}'))
}

fn generic_reason(predicate: &str) -> String {
    format!(
        "unsupported fragment: class predicate ({predicate}) — construct is not implemented by the hyper engine"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_and_handled_pseudo_atoms_are_supported() {
        for predicate in [
            "A",
            "ex:A",
            "http://ex.org/A",
            "owl:Thing",
            "owl:Nothing",
            "def:1",
            "¬A",
            "¬¬A",
            "∃R.C",
            "∀R.C",
            "(A ⊓ B)",
            "(A ⊔ B)",
            "(B ⊔ C)",
            "B ⊔ C",
            "(A ⊔ B ⊔ C)",
            "(A ⊔ (B ⊓ C) ⊔ D)",
            "{a}",
        ] {
            assert!(
                unsupported_class_predicate(predicate).is_none(),
                "{predicate} must be supported"
            );
        }
    }

    #[test]
    fn binary_unions_are_supported_but_negated_unions_are_rejected() {
        // Positive top-level unions (binary and n-ary) are split by the
        // engine's top-level pre-pass.
        for predicate in ["(B ⊔ C)", "B ⊔ C", "(A ⊔ (B ⊔ C) ⊔ D)"] {
            assert!(
                unsupported_class_predicate(predicate).is_none(),
                "{predicate} is a positive top-level union and must be supported"
            );
        }

        let negated = unsupported_class_predicate("¬(B ⊔ C)").expect("negated union rejected");
        assert!(negated.contains("negated ObjectUnionOf"), "{negated}");
        assert!(negated.contains("not split"), "{negated}");

        for predicate in ["≤1R.C", "≥2R.C", "=1R.C", "atLeast(1,R,C)", "¬≤1R.C"] {
            let reason =
                unsupported_class_predicate(predicate).unwrap_or_else(|| panic!("{predicate}"));
            assert!(reason.contains("cardinality restriction"), "{reason}");
            assert!(reason.contains("not implemented"), "{reason}");
        }
    }

    #[test]
    fn union_splitter_is_paren_depth_aware_and_preserves_nested_operands() {
        assert_eq!(
            split_union("(B ⊔ C)"),
            Some(vec!["B".to_string(), "C".to_string()])
        );
        assert_eq!(
            split_union("B ⊔ C"),
            Some(vec!["B".to_string(), "C".to_string()])
        );
        assert_eq!(
            split_union("(A ⊔ B ⊔ C)"),
            Some(vec!["A".to_string(), "B".to_string(), "C".to_string()]),
            "three or more operands are split too"
        );
        assert_eq!(
            split_union("(A ⊔ (B ⊓ C) ⊔ D)"),
            Some(vec![
                "A".to_string(),
                "(B ⊓ C)".to_string(),
                "D".to_string()
            ]),
            "a nested intersection stays one operand"
        );
        assert_eq!(
            split_union("((A ⊓ B) ⊔ (C ⊓ D))"),
            Some(vec!["(A ⊓ B)".to_string(), "(C ⊓ D)".to_string()])
        );

        assert_eq!(
            split_union("(A ⊓ (B ⊔ C))"),
            None,
            "a union nested under a top-level intersection is not split here"
        );
        assert_eq!(
            split_union("¬(B ⊔ C)"),
            None,
            "a complement of a union is a conjunction, not a disjunction"
        );
        assert_eq!(split_union("B"), None, "a plain class is not a union");
        assert_eq!(
            split_union("∃R.(B ⊔ C)"),
            None,
            "a union in an existential filler is split on the witness, not here"
        );
    }

    #[test]
    fn ungrounded_disjunctive_clauses_are_rejected_but_ground_and_guarded_ones_pass() {
        use crate::dl_clauses::DLAtom;

        let store = GroundFactStore::new();
        let free = DLClause::new(
            vec![
                DLAtom::concept_assertion("B", "X1"),
                DLAtom::concept_assertion("C", "X1"),
                DLAtom::concept_assertion("D", "X1"),
            ],
            vec![],
            "c_free".to_string(),
        );
        let reason = scan_unsupported(&store, &[free]).expect("free-variable disjunction declined");
        assert!(reason.contains("ungrounded disjunctive clause"), "{reason}");
        assert!(reason.contains("c_free"), "{reason}");
        assert!(reason.contains("free-variable"), "{reason}");

        // A ground disjunctive fact has constants, not variables — supported.
        let ground = DLClause::new(
            vec![
                DLAtom::concept_assertion("B", "a"),
                DLAtom::concept_assertion("C", "b"),
            ],
            vec![],
            "c_ground".to_string(),
        );
        assert!(
            scan_unsupported(&store, &[ground]).is_none(),
            "a ground empty-bodied disjunction must not be declined"
        );

        // A guarded disjunction (body binds the head variable) is grounded.
        let guarded = DLClause::new(
            vec![
                DLAtom::concept_assertion("B", "X1"),
                DLAtom::concept_assertion("C", "X1"),
            ],
            vec![DLAtom::concept_assertion("A", "X1")],
            "c_guarded".to_string(),
        );
        assert!(
            scan_unsupported(&store, &[guarded]).is_none(),
            "a guarded disjunction is grounded by its body"
        );
    }

    #[test]
    fn bare_class_filter_only_accepts_plain_named_labels() {
        // E25: only these shapes may be discarded as provably-empty disjuncts.
        for predicate in [
            "A",
            "ex:A",
            "http://ex.org/A",
            "owl:Nothing",
            "def:1",
            "truth",
        ] {
            assert!(
                is_bare_class_predicate(predicate),
                "{predicate} must be treated as a bare named class"
            );
        }

        // Everything else — complements, structural expressions, nominals,
        // cardinalities, range functors, equality/role-ish shapes — must be
        // kept (a false negative only loses pruning; a false positive is
        // unsound).
        for predicate in [
            "¬A",
            "(A ⊓ B)",
            "(A ⊔ B)",
            "A ⊔ B",
            "∃R.C",
            "∀R.C",
            "{a}",
            "≤1R.C",
            "≥2R.C",
            "=1R.C",
            "atLeast(1,R,C)",
            "atMost(1,R,C)",
            "[a == b]",
        ] {
            assert!(
                !is_bare_class_predicate(predicate),
                "{predicate} must be kept (not a bare named class)"
            );
        }
    }

    #[test]
    fn negation_is_taken_from_the_atom_flag_not_the_predicate() {
        // `DLAtom::new_negative("B", …)` keeps `predicate == "B"`; only
        // `Display` renders `not(B)`. Classifying the predicate therefore sees
        // the plain class, and the explicit `¬B` label form is stripped too.
        assert!(unsupported_class_predicate("B").is_none());
        assert!(unsupported_class_predicate("¬B").is_none());
    }
}
