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
//! Object-cardinality pseudo-atoms `≥nR.C` / `≤nR.C` / `=nR.C` are decided by
//! the **E22 bounded increment** (closed 2026-11-29): `≥n` for any bound
//! within [`MAX_CARDINALITY_BOUND`] (expands in
//! [`super::heads::expand_label`] and re-expands at the saturation fixpoint),
//! `≤n`/`=n` for **any** bound (a complete pairwise merge search over the
//! excess successors), their negated duals (`¬≥n` → `≤n−1`, `¬≤n` → `≥n+1`,
//! `¬=n` → `≤n−1 ∨ ≥n+1`), inverse roles (counted through reverse lookups),
//! nominal/complex fillers (recursive satisfaction) and body-position
//! occurrences (deferred to the fixpoint as `¬Card ∨ head`). Simple-datatype
//! data cardinalities (`≥d`/`≤d`/`=d<n>P|D`) are counted the same way;
//! property chains in a restriction (outside OWL 2 DL) and complex data
//! ranges decline with a precise reason.
//!
//! Everything else is **outside the implemented fragment** and must surface as
//! [`super::HyperResult::Unknown`] so the factory falls back to the traditional
//! engine. The current declines are: a restriction over
//! `owl:topObjectProperty`/`owl:bottomObjectProperty`, an opaque
//! `Complex_*`/`ComplexExpr_*` label, a negated composite (`¬∃R.C`,
//! `¬∀R.C`, `¬(B ⊓ C)`, `¬(B ⊔ C)`, any double negation), a multi-nominal in
//! a restriction filler, a union/nominal label on an anonymous witness, and
//! empty-bodied **free-variable** disjunctive clauses (a `⊔` in
//! subclass/equivalence position with no grounding — the guarded and ground
//! forms are decided). The full construct-by-construct table lives in
//! `src/core/tableau/hyper/mod.rs` and is pinned by
//! `tests/hypertableau_fragment_table_tests.rs`.
//!
//! Classification is **positive** (whitelist by shape): a predicate is
//! supported only when it matches one of the forms above. In particular the
//! old "`foo(var)` looks like a data-range functor, so accept it" fallback
//! also accepted `ComplexExpr_<discriminant>(X)`; the data-range form is
//! now restricted to an IRI-shaped functor applied to a variable, and the
//! synthetic `ComplexExpr_*` / `Complex_*` labels are rejected explicitly.
//!
//! Negation representation: [`crate::dl_clauses::DLAtom`] keeps negation in
//! `is_positive`; `predicate` stays plain (`Display` adds the `not(...)`
//! wrapper). Complements rendered into the *label* string use the `¬` prefix
//! (e.g. `NegatedAtomic` seeding), so the classifier strips leading `¬` before
//! inspecting the operator syntax. Consequently `not(B)` (predicate `B`,
//! `is_positive == false`) and `¬B` both classify as the plain class `B`.

use super::fact_store::GroundFactStore;
use super::matcher;
use crate::core::tableau::MAX_CARDINALITY_BOUND;
use crate::dl_clauses::DLClause;

/// The comparison operator of an object-cardinality restriction label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CardinalityOp {
    /// `≥n R.C` — at least `n`
    Ge,
    /// `≤n R.C` — at most `n`
    Le,
    /// `=n R.C` — exactly `n`
    Eq,
}

/// A parsed object-cardinality restriction label `op<n><role>.<filler>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ObjectCardinality {
    /// The label carried a leading complement (`¬≥…` / `¬≤…` / `¬=…`).
    pub(crate) negated: bool,
    pub(crate) op: CardinalityOp,
    pub(crate) n: u32,
    pub(crate) role: String,
    pub(crate) filler: String,
}

/// The **logical** requirement contributed by a cardinality label, after
/// dualising a negated label.
///
/// `¬≥n` is `≤(n−1)`, `¬≤n` is `≥(n+1)`, `¬=n` is the disjunction
/// `≤(n−1) ∨ ≥(n+1)` (represented as [`CardRequirement::NotEq`], which the
/// fixpoint engine branches over). A negated `≥0` is unsatisfiable
/// ([`CardRequirement::False`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CardRequirement {
    /// At least `n` distinct filler-successors.
    Ge(u32),
    /// At most `n` distinct filler-successors.
    Le(u32),
    /// Exactly `n` distinct filler-successors.
    Eq(u32),
    /// Not exactly `n` — `≤(n−1) ∨ ≥(n+1)`.
    NotEq(u32),
    /// The label is unsatisfiable (`¬≥0`).
    False,
}

impl ObjectCardinality {
    /// The requirement after negating the parsed operator.
    #[must_use]
    pub(crate) fn requirement(&self) -> CardRequirement {
        match (self.negated, self.op) {
            (false, CardinalityOp::Ge) => CardRequirement::Ge(self.n),
            (false, CardinalityOp::Le) => CardRequirement::Le(self.n),
            (false, CardinalityOp::Eq) => CardRequirement::Eq(self.n),
            (true, CardinalityOp::Ge) => {
                if self.n == 0 {
                    CardRequirement::False
                } else {
                    CardRequirement::Le(self.n - 1)
                }
            }
            (true, CardinalityOp::Le) => CardRequirement::Ge(self.n.saturating_add(1)),
            (true, CardinalityOp::Eq) => CardRequirement::NotEq(self.n),
        }
    }

    /// Re-render the label for one of the dual requirements (used to queue a
    /// violation label for a body max-cardinality atom).
    #[must_use]
    pub(crate) fn render(op: CardinalityOp, n: u32, role: &str, filler: &str) -> String {
        let symbol = match op {
            CardinalityOp::Ge => '≥',
            CardinalityOp::Le => '≤',
            CardinalityOp::Eq => '=',
        };
        format!("{symbol}{n}{role}.{filler}")
    }
}

/// Strict parser for the object-cardinality labels
/// `compile_class_expression_to_atom` mints: `≥nR.C`, `≤nR.C`, `=nR.C`.
///
/// Returns `None` (default-deny) for anything the bounded increment cannot
/// decide or represent:
///
/// * inverse roles (`inv(R)`) and role chains (`(R ∘ S)`);
/// * nominal fillers (`{a}`), complex fillers (`(B ⊓ C)`, `∃R.C`, …) — only a
///   plain class label or `owl:Thing` is accepted (so `=1R.(B ⊓ C)` is
///   **rejected**: the filler would need its own expansion);
/// * malformed tails (no digits, no `.`, empty role/filler, overflow);
/// * a bound above [`MAX_CARDINALITY_BOUND`] (E28 — the witness/`neq`
///   expansion is quadratic and an unbounded literal would exhaust memory).
///
/// The bound is rejected **after** the operator/digits are parsed, so the
/// caller can still produce the actionable "exceeds the supported maximum"
/// reason (see [`cardinality_bound_exceeded`]).
///
/// `store` is used for the dotted-role split exactly like
/// [`matcher::split_restriction`]; without a store the first `.` separates the
/// role (the same fallback the matcher documents).
#[must_use]
pub(crate) fn parse_object_cardinality(
    predicate: &str,
    store: Option<&GroundFactStore>,
) -> Option<ObjectCardinality> {
    let base = strip_negation(predicate);
    // Negated labels are dualised at the *requirement* layer (`¬≥n` → `≤n−1`,
    // `¬≤n` → `≥n+1`, `¬=n` → `≤n−1 ∨ ≥n+1`); the parser must therefore keep
    // the polarity instead of rejecting it. Parity of the stripped `¬` run
    // decides the polarity (`¬¬≥n` is positive) — the label guard declines
    // double negations before this parser runs, so the parity here is
    // defence in depth for direct callers.
    let negations = predicate.chars().take_while(|&c| c == '¬').count();
    let negated = negations % 2 == 1;
    let mut chars = base.chars();
    let op = match chars.next()? {
        '≥' => CardinalityOp::Ge,
        '≤' => CardinalityOp::Le,
        '=' => CardinalityOp::Eq,
        _ => return None,
    };
    let rest = chars.as_str();
    let digits = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    if digits == 0 {
        return None;
    }
    let n: u32 = rest[..digits].parse().ok()?;
    // E28: a bound above the shared engine cap is outside the fragment. Reject
    // it before any witness/`neq` work; `unsupported_class_predicate` turns
    // this `None` into a bound-specific, actionable reason.
    if n > MAX_CARDINALITY_BOUND {
        return None;
    }
    let tail = &rest[digits..];

    let (role, filler) = match store {
        Some(store) => matcher::split_restriction(tail, store),
        None => tail.split_once('.')?,
    };
    if !is_supported_cardinality_role(role, store) || !is_supported_cardinality_filler(filler) {
        return None;
    }
    Some(ObjectCardinality {
        negated,
        op,
        n,
        role: role.to_string(),
        filler: filler.to_string(),
    })
}

/// Whether `role` is a supported role expression for a cardinality restriction.
///
/// OWL 2 DL allows a **simple** object property expression: an atomic role or
/// its inverse. Property chains (`(R ∘ S)`) are not property expressions in a
/// cardinality restriction (they occur only on the left of
/// `SubObjectPropertyOf`), so such a label is outside the profile and declines.
/// A dotted role is accepted only when the store resolves that exact predicate
/// (the runtime caller passes the store); the guard pass (`store == None`) is
/// permissive so the static scan does not reject a resolvable dotted role.
fn is_supported_cardinality_role(role: &str, store: Option<&GroundFactStore>) -> bool {
    // `owl:topObjectProperty` / `owl:bottomObjectProperty` are not relations
    // the counting fragment can enumerate (see `mentions_top_or_bottom_role`).
    if mentions_top_or_bottom_role(role) {
        return false;
    }
    let role = if let Some(inner) = role.strip_prefix("inv(").and_then(|r| r.strip_suffix(')')) {
        inner
    } else {
        role
    };
    if role.is_empty() || role.contains('∘') || role.contains('(') || role.contains(')') {
        return false;
    }
    if role.chars().any(|c| {
        c.is_whitespace()
            || matches!(
                c,
                '[' | ']' | '{' | '}' | '≤' | '≥' | '=' | '∃' | '∀' | '⊓' | '⊔' | '¬'
            )
    }) {
        return false;
    }
    if role.contains('.')
        && let Some(store) = store
    {
        return store.has_predicate(role);
    }
    true
}

/// Whether the text mentions `owl:topObjectProperty` / `owl:bottomObjectProperty`.
///
/// Used for the two shapes whose semantics the clause set cannot enumerate
/// (every pair of nodes would have to carry an edge / no pair ever does): a
/// restriction tail `role.filler`, a bare role predicate of an arity-2 atom,
/// or a cardinality role segment. Matched by substring on purpose — a role
/// rendered full-IRI, prefix-short or `inv(…)`-wrapped is caught either way,
/// and an over-decline on a pathological class IRI that embeds the name is
/// sound.
pub(crate) fn mentions_top_or_bottom_role(text: &str) -> bool {
    text.contains("topObjectProperty") || text.contains("bottomObjectProperty")
}

/// Whether the text mentions `owl:topDataProperty` / `owl:bottomDataProperty`
/// (the data twins of [`mentions_top_or_bottom_role`]): `bottomDataProperty`
/// relates no value, so a told value over it is a real inconsistency, and
/// `topDataProperty` relates every value (no clause set here enumerates that).
pub(crate) fn mentions_top_or_bottom_data_role(text: &str) -> bool {
    text.contains("topDataProperty") || text.contains("bottomDataProperty")
}

/// A supported cardinality filler.
///
/// The filler is evaluated recursively by `matcher::node_satisfies`, so any
/// class shape the engine can decide is admissible: a plain class, `owl:Thing`,
/// a nominal `{a}`, an intersection/union, a nested `∃`/`∀`, or a nested
/// cardinality. Opaque synthetic labels stay rejected.
fn is_supported_cardinality_filler(filler: &str) -> bool {
    !filler.is_empty() && unsupported_class_predicate(filler).is_none()
}

/// A parsed **data**-cardinality label `op d<n><property>|<data-range>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DataCardinality {
    pub(crate) negated: bool,
    pub(crate) op: CardinalityOp,
    pub(crate) n: u32,
    pub(crate) property: String,
    pub(crate) range: String,
}

impl DataCardinality {
    #[must_use]
    pub(crate) fn requirement(&self) -> CardRequirement {
        match (self.negated, self.op) {
            (false, CardinalityOp::Ge) => CardRequirement::Ge(self.n),
            (false, CardinalityOp::Le) => CardRequirement::Le(self.n),
            (false, CardinalityOp::Eq) => CardRequirement::Eq(self.n),
            (true, CardinalityOp::Ge) => {
                if self.n == 0 {
                    CardRequirement::False
                } else {
                    CardRequirement::Le(self.n - 1)
                }
            }
            (true, CardinalityOp::Le) => CardRequirement::Ge(self.n.saturating_add(1)),
            (true, CardinalityOp::Eq) => CardRequirement::NotEq(self.n),
        }
    }

    #[must_use]
    pub(crate) fn render(op: CardinalityOp, n: u32, property: &str, range: &str) -> String {
        let symbol = match op {
            CardinalityOp::Ge => '≥',
            CardinalityOp::Le => '≤',
            CardinalityOp::Eq => '=',
        };
        format!("{symbol}d{n}{property}|{range}")
    }
}

/// Whether `predicate` is a data-cardinality pseudo-atom (the `d` marker after
/// the operator distinguishes it from the object form).
#[must_use]
pub(crate) fn is_data_cardinality_shaped(predicate: &str) -> bool {
    let base = strip_negation(predicate);
    let Some(rest) = base.strip_prefix(['≥', '≤', '=']) else {
        return false;
    };
    rest.starts_with('d')
}

/// Parse `op d<n><property>|<data-range>` (optionally complemented).
#[must_use]
pub(crate) fn parse_data_cardinality(predicate: &str) -> Option<DataCardinality> {
    let base = strip_negation(predicate);
    let negations = predicate.chars().take_while(|&c| c == '¬').count();
    let negated = negations % 2 == 1;
    let mut chars = base.chars();
    let op = match chars.next()? {
        '≥' => CardinalityOp::Ge,
        '≤' => CardinalityOp::Le,
        '=' => CardinalityOp::Eq,
        _ => return None,
    };
    let rest = chars.as_str().strip_prefix('d')?;
    let digits = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    if digits == 0 {
        return None;
    }
    let n: u32 = rest[..digits].parse().ok()?;
    if n > MAX_CARDINALITY_BOUND {
        return None;
    }
    let (property, range) = rest[digits..].split_once('|')?;
    let property = property.trim();
    let range = range.trim();
    if property.is_empty()
        || range.is_empty()
        || property.contains(char::is_whitespace)
        || range.contains('|')
        || property.chars().any(|c| {
            matches!(
                c,
                '≤' | '≥' | '=' | '∃' | '∀' | '⊓' | '⊔' | '¬' | '(' | ')' | '{' | '}'
            )
        })
    {
        return None;
    }
    Some(DataCardinality {
        negated,
        op,
        n,
        property: property.to_string(),
        range: range.to_string(),
    })
}

/// The actionable reason for an unparsable data-cardinality label.
#[must_use]
pub(crate) fn data_cardinality_reason(predicate: &str) -> String {
    format!(
        "unsupported fragment: data cardinality restriction ({predicate}) — the label must parse as ≥d n P|D / ≤d n P|D / =d n P|D (optionally complemented)"
    )
}

/// Whether the role is an inverse expression `inv(R)`.
#[must_use]
pub(crate) fn inverse_role_inner(role: &str) -> Option<&str> {
    role.strip_prefix("inv(").and_then(|r| r.strip_suffix(')'))
}

/// Whether a cardinality role is a property chain (outside OWL 2 DL here).
#[must_use]
pub(crate) fn is_chain_role(role: &str) -> bool {
    role.contains('∘') || role.starts_with('(')
}

/// `Some(reason)` when `predicate` cannot be used as a **body** class atom.
///
/// Body cardinalities are evaluated by [`matcher::node_satisfies`] for the
/// monotone/exact shapes decided from the current store (`≥n`, `≤0`, `=0`,
/// `NotEq`), while `≤1`/`=1`/`≤n`/`=n` and their negated duals are deferred
/// to the saturation fixpoint pass
/// ([`super::engine::HyperTableauEngine::process_body_cardinality_clauses`]),
/// where the exact count semantics run with the same equality-disjunction
/// decision as the head side. Only shapes neither path can decide (a chain
/// role, an above-cap bound, a malformed label) are declined here.
#[must_use]
pub(crate) fn unsupported_body_predicate(predicate: &str) -> Option<String> {
    if is_cardinality_shaped(predicate) {
        if is_data_cardinality_shaped(predicate) {
            if let Some(n) = data_cardinality_bound_exceeded(predicate) {
                return Some(cardinality_bound_reason(predicate, n));
            }
            return match parse_data_cardinality(predicate) {
                Some(_) => None,
                None => Some(data_cardinality_reason(predicate)),
            };
        }
        if let Some(n) = cardinality_bound_exceeded(predicate) {
            return Some(cardinality_bound_reason(predicate, n));
        }
        // Body cardinalities use the same parser/requirement machinery as head
        // labels. Their evaluation is deferred to the saturation fixpoint
        // (`engine::process_body_cardinality_clauses`), where the exact
        // `≥`/`≤`/`=`/`¬=` decision has the same semantics as the head side.
        return match parse_object_cardinality(predicate, None) {
            Some(_) => None,
            None => Some(cardinality_reason(predicate)),
        };
    }
    unsupported_class_predicate(predicate)
}

/// Whether `predicate` starts like a cardinality pseudo-atom (`≥`, `≤`, `=n`
/// or the union machinery's `atLeast(`).
pub(crate) fn is_cardinality_shaped(predicate: &str) -> bool {
    let base = strip_negation(predicate);
    base.starts_with('≥')
        || base.starts_with('≤')
        || (base.starts_with('=')
            && base
                .chars()
                .nth(1)
                .is_some_and(|c| c.is_ascii_digit() || c == 'd'))
        || base.starts_with("atLeast(")
}

/// E28: the parsed bound of a cardinality-shaped label when it is above
/// [`MAX_CARDINALITY_BOUND`].
///
/// Deliberately inspects only the operator and digit run: the bound is the
/// *actionable* reason even when the role/filler tail would also be rejected,
/// and it must not require a full successful parse (which now rejects the
/// bound itself). A negated label (`¬≥…`) never matches the leading operator,
/// so it keeps its own decline reason.
fn cardinality_bound_exceeded(predicate: &str) -> Option<u32> {
    let mut chars = predicate.chars();
    match chars.next()? {
        '≥' | '≤' | '=' => {}
        _ => return None,
    }
    let rest = chars.as_str();
    let digits = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    if digits == 0 {
        return None;
    }
    let n: u32 = rest[..digits].parse().ok()?;
    (n > MAX_CARDINALITY_BOUND).then_some(n)
}

/// E28 for the data form: the digit run follows the operator **and** the `d`
/// marker.
fn data_cardinality_bound_exceeded(predicate: &str) -> Option<u32> {
    let base = strip_negation(predicate);
    let mut chars = base.chars();
    match chars.next()? {
        '≥' | '≤' | '=' => {}
        _ => return None,
    }
    let rest = chars.as_str().strip_prefix('d')?;
    let digits = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    if digits == 0 {
        return None;
    }
    let n: u32 = rest[..digits].parse().ok()?;
    (n > MAX_CARDINALITY_BOUND).then_some(n)
}

/// The actionable E28 decline reason for a bound above [`MAX_CARDINALITY_BOUND`].
fn cardinality_bound_reason(predicate: &str, n: u32) -> String {
    format!(
        "unsupported fragment: cardinality restriction ({predicate}) — cardinality bound {n} exceeds the supported maximum of {MAX_CARDINALITY_BOUND} (MAX_CARDINALITY_BOUND); the engine declines instead of attempting the quadratic witness/neq allocation"
    )
}

pub(crate) fn cardinality_reason(predicate: &str) -> String {
    let base = strip_negation(predicate);
    // Give the chain, top/bottom and malformed-role cases a precise reason.
    // Valid labels never reach this function (the parser accepts every
    // supported shape).
    let tail = base
        .strip_prefix(['≥', '≤', '='])
        .unwrap_or(base)
        .trim_start_matches(|c: char| c.is_ascii_digit());
    let (role, _) = tail.split_once('.').unwrap_or((tail, ""));
    if mentions_top_or_bottom_role(role) {
        return format!(
            "unsupported fragment: cardinality restriction ({predicate}) — the hypertableau engine has no top/bottom role semantics (every pair of nodes would have to carry an edge), so the count cannot be evaluated"
        );
    }
    if is_chain_role(role) {
        return format!(
            "unsupported fragment: cardinality restriction ({predicate}) — a property chain role is outside OWL 2 DL in a cardinality restriction (only a simple object property expression or its inverse is allowed)"
        );
    }
    if role.contains('.') {
        return format!(
            "unsupported fragment: cardinality restriction ({predicate}) — the dotted role cannot be resolved against the store (ambiguous role/filler split)"
        );
    }
    format!(
        "unsupported fragment: cardinality restriction ({predicate}) — the label must parse as ≥nR.C / ≤nR.C / =nR.C (optionally complemented) over a simple or inverse role and a decidable filler"
    )
}

/// `Some(actionable reason)` when `predicate` is outside the implemented
/// class-label fragment, `None` when the engine handles it.
#[must_use]
pub(crate) fn unsupported_class_predicate(predicate: &str) -> Option<String> {
    let base = strip_negation(predicate);
    if base.is_empty() {
        return None;
    }

    // ── Double negation is never evaluated ─────────────────────────────────
    // `strip_negation` collapses `¬¬X` to `X`, which would make the classifier
    // accept `¬¬A` as if it were `A` — but the *stored label* stays `¬¬A`:
    // `node_satisfies` would not match a body `A(x)`, the duality clash check
    // pairs only one `¬`, and unfolding clauses never fire, so the run could
    // saturate to `Satisfiable` on an ontology that derives a clash through
    // `A` (accepted but undecided). The pre-scan already declines a
    // double-complement axiom; decline the label form too.
    if predicate.starts_with("¬¬") {
        return Some(format!(
            "unsupported fragment: double-negated class label ({predicate}) — only one level of negation is evaluated (the label would be stored inert)"
        ));
    }

    // ── Opaque synthetic labels ────────────────────────────────────────────
    // `compile_class_expression_to_atom`'s catch-all mints
    // `ComplexExpr_<discriminant>` for every class expression it has no arm
    // for (notably `DataMinCardinality` / `DataMaxCardinality` /
    // `DataExactCardinality`), and `class_expression_to_simple_string` mints
    // `Complex_<discriminant>` for an unsupported filler nested inside a
    // supported container (`∃R.Complex_…`). Both are functor-shaped and
    // completely inert: `expand_label` has no case for them. Reject them
    // before any shape-based acceptance so they can never pass as a data
    // range functor or a plain class label.
    if base.starts_with("ComplexExpr_") || base.starts_with("Complex_") {
        return Some(format!(
            "unsupported fragment: opaque class label ({predicate}) — the clause layer encoded an unimplemented class expression as a synthetic `ComplexExpr_*`/`Complex_*` marker that the engine cannot decide"
        ));
    }

    // ── Object-cardinality pseudo-atoms (bounded increment) ───────────────
    // `compile_class_expression_to_atom` renders ≥n/≤n/=n as `≥nR.C` /
    // `≤nR.C` / `=nR.C`. The head expansion + fixpoint check decides:
    // * `≥n` (any n, `≥0` is a no-op);
    // * `≤0` and `≤1`;
    // * `=0` and `=1` (the `≥` part expands, the `≤` part checks).
    // `≤n`/`=n` for n ≥ 2 (and every unparseable label, inverse/chain role or
    // unsupported filler) is outside the bounded increment.
    // `atLeast(n,R,C)` from the union machinery is never expanded and stays
    // rejected.
    if base.starts_with("atLeast(") {
        return Some(format!(
            "unsupported fragment: cardinality restriction ({predicate}) — atLeast(n,R,C) expansion is not implemented"
        ));
    }
    if is_cardinality_shaped(predicate) {
        if is_data_cardinality_shaped(predicate) {
            if let Some(n) = data_cardinality_bound_exceeded(predicate) {
                return Some(cardinality_bound_reason(predicate, n));
            }
            return match parse_data_cardinality(predicate) {
                Some(_) => None,
                None => Some(data_cardinality_reason(predicate)),
            };
        }
        if let Some(n) = cardinality_bound_exceeded(predicate) {
            return Some(cardinality_bound_reason(predicate, n));
        }
        return match parse_object_cardinality(predicate, None) {
            Some(_) => None,
            None => Some(cardinality_reason(predicate)),
        };
    }

    // ── Functionality marker `atMost(1,R,C)` ───────────────────────────────
    // `compile_functional_object_property_axiom` emits exactly one
    // `atMost(1,<property>,<range>)(X)` marker (empty body, free variable)
    // alongside the equality clause that carries the actual semantics; the
    // marker itself is inert. Accept *only* that cardinality-1 shape — any
    // other `atMost(n, …)` is an unexpanded cardinality restriction.
    if let Some(inner) = base
        .strip_prefix("atMost(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        return if base == predicate && is_functionality_marker(inner) {
            None
        } else {
            Some(format!(
                "unsupported fragment: cardinality restriction ({predicate}) — atMost(n, R, C) expansion is not implemented"
            ))
        };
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
    // Likewise a negated intersection is a disjunction of complements
    // (`¬(B ⊓ C)` ≡ `¬B ⊔ ¬C`) and `expand_label` has no complement case. The
    // positive shape check below would otherwise accept it just because the
    // stripped base is parenthesised.
    if base != predicate && base.starts_with('(') && base.ends_with(')') && base.contains('⊓') {
        return Some(format!(
            "unsupported fragment: negated ObjectIntersectionOf ({predicate}) — a complement of a conjunction is not evaluated by the engine"
        ));
    }
    // ── Negated labels: only the shapes the machinery evaluates ────────────
    // A single `¬` is evaluated for exactly three label families:
    // * a **plain class** (`¬A`) — the string-duality clash check in
    //   `heads::add_class` / `seeding::seed_fact_clash`;
    // * a **single nominal** (`¬{a}`) — same duality;
    // * an **object/data cardinality** (`¬≥nR.C`) — dualised at the
    //   requirement layer (handled by the cardinality branch above).
    // Every other negated label (`¬∃R.C`, `¬∀R.C`, `¬{a,b}`, a negated
    // composite) is stored but never evaluated: `expand_label` has no
    // complement case and `node_satisfies` only reads carried labels, so the
    // run could saturate to `Satisfiable` on a real clash (accepted but
    // undecided — the defect class this guard exists for). Decline instead.
    if base != predicate
        && !is_plain_class_name(base)
        && !is_single_nominal(base)
        && !is_data_range_functor(base)
    {
        return Some(format!(
            "unsupported fragment: negated class label ({predicate}) — only a negated plain class, a single nominal or a negated cardinality is evaluated (the complement of a restriction/composite is stored inert)"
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
        return if mentions_top_or_bottom_role(rest) {
            Some(format!(
                "unsupported fragment: restriction over {predicate} — the hypertableau engine has no top/bottom role semantics (every pair of nodes would have to carry an edge), so the label cannot be evaluated"
            ))
        } else if has_restriction_shape(rest) {
            None
        } else {
            Some(generic_reason(predicate))
        };
    }
    if base.starts_with('(') && base.ends_with(')') && base.contains('⊓') {
        return None;
    }
    // Nominal `{a}` — body-matched by `node_satisfies`. A multi-name nominal
    // `{a,b,…}` was already accepted (and queued for splitting) by the
    // `split_union` arm above, so anything else in the `{…}` shape here is
    // malformed (`{}`, `{a,,b}` with no usable name) and must not be stored
    // inert.
    if base.starts_with('{') && base.ends_with('}') {
        return if is_single_nominal(base) {
            None
        } else {
            Some(format!(
                "unsupported fragment: malformed nominal label ({predicate}) — expected a single name in braces"
            ))
        };
    }

    // ── Data-range constraint labels `Range(var)` ─────────────────────────
    // `compile_data_range_to_constraint` renders a unary range atom as
    // `http://…#int(X2)` / `xsd:string(X2)` (the variable is embedded in the
    // functor string as well as the argument list). These are the *declared*
    // data-range form: the range axiom's semantics is enforced out of band by
    // `heads::add_data` / `heads::range_head_check` against the declared
    // ranges, so the label itself is supported. Positive shape test: an
    // IRI-shaped functor (must contain `:`, which every datatype rendering
    // does) applied to one variable token. Anything else — notably the
    // synthetic `ComplexExpr_*` labels rejected above — is not a range.
    if is_data_range_functor(base) {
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
        for atom in &clause.body {
            if atom.arguments.len() != 1 || matcher::is_equality_atom(atom) {
                // Role/data atoms: a top/bottom object role cannot be
                // enumerated (no clause may reason over its totality), so a
                // clause that *mentions* it declines the run.
                if atom.arguments.len() == 2
                    && (mentions_top_or_bottom_role(&atom.predicate)
                        || mentions_top_or_bottom_data_role(&atom.predicate))
                {
                    return Some(format!(
                        "unsupported fragment: clause {} ({clause}) mentions {} — the hypertableau engine has no top/bottom role semantics",
                        clause.id, atom.predicate
                    ));
                }
                continue;
            }
            // Body cardinalities are evaluated during matching; only the
            // shapes `node_satisfies` can decide there are accepted.
            if let Some(reason) = unsupported_body_predicate(&atom.predicate) {
                return Some(reason);
            }
        }
        for atom in &clause.head {
            if atom.arguments.len() != 1 || matcher::is_equality_atom(atom) {
                if atom.arguments.len() == 2
                    && (mentions_top_or_bottom_role(&atom.predicate)
                        || mentions_top_or_bottom_data_role(&atom.predicate))
                {
                    return Some(format!(
                        "unsupported fragment: clause {} ({clause}) mentions {} — the hypertableau engine has no top/bottom role semantics",
                        clause.id, atom.predicate
                    ));
                }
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

/// A **plain named-class label**: no operator syntax and no structural
/// prefix, so the label's meaning is exactly the name (the duality clash
/// check and label-carrying body matching evaluate it).
///
/// Deliberately conservative: a false negative only costs a decline (sound),
/// a false positive would accept an inert label.
fn is_plain_class_name(name: &str) -> bool {
    !name.is_empty()
        && !has_operator_syntax(name)
        && !name.starts_with('∃')
        && !name.starts_with('∀')
        && !name.starts_with('≥')
        && !name.starts_with('≤')
        && name != "atLeast" // unreachable without `(`, kept for clarity
        && !name.starts_with('{')
        && !name.contains('⊔')
        && !name.contains('⊓')
}

/// A **single-individual nominal** label `{a}` — evaluated by the string
/// duality clash check (`{a}` vs `¬{a}`) and by `node_satisfies`.
fn is_single_nominal(label: &str) -> bool {
    label
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))
        .is_some_and(|inner| !inner.is_empty() && !inner.contains(','))
}

/// The individual names of a positive nominal label `{a}` / `{a,b,…}`, or
/// `None` when `label` is not a `{…}` group.
///
/// Same convention as `heads::nominal_filler_names`: comma-separated,
/// whitespace-trimmed, empty names dropped (an IRI containing a comma is a
/// pre-existing limitation of the `{…}` rendering, shared by both parsers).
fn nominal_operand_names(label: &str) -> Option<Vec<String>> {
    let inner = label.strip_prefix('{')?.strip_suffix('}')?;
    let names: Vec<String> = inner
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect();
    (!names.is_empty()).then_some(names)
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
    // A positive multi-individual nominal `{a,b,…}` is a disjunction over
    // which individual the node denotes. Split it into single-name nominals:
    // each alternative then applies through `heads::add_class`'s nominal head
    // path (merge with that individual), so the ordinary top-level choice
    // point decides it exactly like a `⊔` label. A single-name `{a}` is not a
    // disjunction and is never split.
    if let Some(names) = nominal_operand_names(trimmed)
        && names.len() >= 2
    {
        return Some(
            names
                .into_iter()
                .map(|name| format!("{{{name}}}"))
                .collect(),
        );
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

/// Split a positive **top-level** intersection label into its conjuncts, or
/// `None` when `predicate` is not a top-level conjunction.
///
/// Parenthesis depth is tracked so a nested group is preserved as one operand:
/// `(B1 ⊓ (E ⊓ (D ⊔ G)))` yields `["B1", "(E ⊓ (D ⊔ G))"]`. A top-level union
/// (`(A ⊔ B)`) is not an intersection; a complement (`¬(B ⊓ C)`) is never split.
#[must_use]
pub(crate) fn split_intersection(predicate: &str) -> Option<Vec<String>> {
    let trimmed = predicate.trim();
    if trimmed.starts_with('¬') || split_union(trimmed).is_some() {
        return None;
    }
    if !(trimmed.starts_with('(') && trimmed.ends_with(')')) {
        return None;
    }
    let operands = split_top_level_intersection(strip_outer_parens(trimmed));
    (operands.len() >= 2).then_some(operands)
}

/// Split `inner` on its depth-0 `⊓` separators (nested groups stay intact).
fn split_top_level_intersection(inner: &str) -> Vec<String> {
    let mut operands = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (index, ch) in inner.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            '⊓' if depth == 0 => {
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

/// The `atMost(1,R,⊤)` marker emitted by `FunctionalObjectProperty`.
///
/// Narrow on purpose: exactly three comma-separated fields with cardinality
/// `1` and the top range (`owl:Thing` / `⊤` / its full IRI — `get_property_range`
/// currently always yields `owl:Thing`). `atMost(2,R,C)` and any restricted
/// range (e.g. `atMost(1,R,C)`) are unexpanded restrictions, not the
/// functionality marker.
fn is_functionality_marker(inner: &str) -> bool {
    let mut fields = inner.split(',');
    let (Some(cardinality), Some(property), Some(range), None) =
        (fields.next(), fields.next(), fields.next(), fields.next())
    else {
        return false;
    };
    cardinality.trim() == "1"
        && !property.trim().is_empty()
        && matches!(
            range.trim(),
            "owl:Thing" | "⊤" | "http://www.w3.org/2002/07/owl#Thing"
        )
}

/// Whether `predicate` is the `Range(var)` data-range functor form
/// `compile_data_range_to_constraint` produces.
///
/// Positive test: a non-empty functor with no operator syntax that contains an
/// IRI separator (`:` — full IRI and `prefix:local` renderings both do), applied
/// to a single variable token (`X1`, `?x`). The synthetic `ComplexExpr_*`
/// labels are rejected before this check; they also have no `:` in the functor.
fn is_data_range_functor(predicate: &str) -> bool {
    if predicate.starts_with('(') || !predicate.ends_with(')') {
        return false;
    }
    let Some(open) = predicate.find('(') else {
        return false;
    };
    let functor = &predicate[..open];
    let argument = &predicate[open + 1..predicate.len() - 1];
    !functor.is_empty()
        && !has_operator_syntax(functor)
        && functor.contains(':')
        && is_variable_token(argument)
}

/// A variable token as embedded in a data-range functor string: optional SWRL
/// `?` prefix, then an uppercase-initial alphanumeric/underscore name.
fn is_variable_token(token: &str) -> bool {
    let name = token.strip_prefix('?').unwrap_or(token);
    !name.is_empty()
        && name.chars().next().is_some_and(char::is_uppercase)
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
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
            "∃R.C",
            "∀R.C",
            "(A ⊓ B)",
            "(A ⊔ B)",
            "(B ⊔ C)",
            "B ⊔ C",
            "(A ⊔ B ⊔ C)",
            "(A ⊔ (B ⊓ C) ⊔ D)",
            "{a}",
            // A multi-individual nominal is a disjunction the engine splits
            // into single-name merges at the top level (M2b residual wave).
            "{a,b}",
        ] {
            assert!(
                unsupported_class_predicate(predicate).is_none(),
                "{predicate} must be supported"
            );
        }
    }

    /// Negated labels outside the evaluated families decline with an
    /// actionable reason: `expand_label` has no complement case, so the
    /// label would be stored inert (accepted but undecided).
    #[test]
    fn negated_labels_outside_the_evaluated_families_decline() {
        for (predicate, needle) in [
            ("¬∃R.C", "negated class label"),
            ("¬∀R.C", "negated class label"),
            ("¬{a,b}", "negated class label"),
            ("¬¬A", "double-negated"),
            ("¬¬∃R.C", "double-negated"),
            ("¬Complex_3", "opaque class label"),
        ] {
            let reason = unsupported_class_predicate(predicate)
                .unwrap_or_else(|| panic!("{predicate} must be declined"));
            assert!(reason.contains(needle), "{predicate}: {reason}");
        }
        // The evaluated negated families stay supported: plain class, single
        // nominal, cardinality duals and the declared data-range form.
        for predicate in ["¬A", "¬{a}", "¬≥2R.C", "¬≤1R.C", "¬=1R.C", "¬xsd:int(X1)"] {
            assert!(
                unsupported_class_predicate(predicate).is_none(),
                "{predicate} is evaluated and must stay supported"
            );
        }
    }

    /// The multi-nominal split yields single-name operands (the alternatives
    /// the top-level pre-pass branches over); a single name is not split.
    #[test]
    fn multi_nominal_labels_split_into_single_name_alternatives() {
        assert_eq!(
            split_union("{a,b}"),
            Some(vec!["{a}".to_string(), "{b}".to_string()])
        );
        assert_eq!(
            split_union("{a,b,c}"),
            Some(vec![
                "{a}".to_string(),
                "{b}".to_string(),
                "{c}".to_string()
            ])
        );
        assert_eq!(
            split_union("{a}"),
            None,
            "a single nominal is not a disjunction"
        );
        assert_eq!(
            split_union("¬{a,b}"),
            None,
            "a negated nominal is not split"
        );
        // Malformed groups fall through to the nominal arm, which declines.
        let reason = unsupported_class_predicate("{}").expect("{} must decline");
        assert!(reason.contains("malformed nominal"), "{reason}");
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

        // `atLeast(` is never expanded (the union machinery's legacy form).
        let reason =
            unsupported_class_predicate("atLeast(1,R,C)").expect("atLeast must be rejected");
        assert!(reason.contains("not implemented"), "{reason}");
    }

    #[test]
    fn cardinality_parser_table() {
        // Accepted: atomic non-inverse role + plain-class / owl:Thing filler.
        for (label, op, n, role, filler) in [
            ("≥2R.C", CardinalityOp::Ge, 2, "R", "C"),
            ("≥0R.C", CardinalityOp::Ge, 0, "R", "C"),
            ("≤1R.C", CardinalityOp::Le, 1, "R", "C"),
            ("≤0R.owl:Thing", CardinalityOp::Le, 0, "R", "owl:Thing"),
            ("=1R.C", CardinalityOp::Eq, 1, "R", "C"),
            ("=0R.C", CardinalityOp::Eq, 0, "R", "C"),
            ("≤1R.ex:R", CardinalityOp::Le, 1, "R", "ex:R"),
            ("≥3ex:R.ex:C", CardinalityOp::Ge, 3, "ex:R", "ex:C"),
        ] {
            let parsed = parse_object_cardinality(label, None)
                .unwrap_or_else(|| panic!("{label} must parse"));
            assert_eq!(parsed.op, op, "{label}");
            assert_eq!(parsed.n, n, "{label}");
            assert_eq!(parsed.role, role, "{label}");
            assert_eq!(parsed.filler, filler, "{label}");
            assert!(
                unsupported_class_predicate(label).is_none(),
                "{label} must be accepted by the head guard"
            );
        }

        // Supported by the parser: inverse roles, nominal/complex fillers and
        // the whole negated family (dualised at requirement level).
        for label in [
            "≥2inv(R).C",
            "≥2R.{a}",
            "=1R.(B ⊓ C)",
            "≥2R.∃S.C",
            "≤2R.C",
            "=2R.C",
            "≤10R.owl:Thing",
            "¬≤1R.C",
            "¬≥2R.C",
            "¬=1R.C",
        ] {
            assert!(
                parse_object_cardinality(label, None).is_some(),
                "{label} must parse"
            );
            assert!(
                unsupported_class_predicate(label).is_none(),
                "{label} must be accepted by the head guard"
            );
        }

        // Requirement dualisation.
        assert_eq!(
            parse_object_cardinality("¬≥2R.C", None)
                .expect("parses")
                .requirement(),
            CardRequirement::Le(1)
        );
        assert_eq!(
            parse_object_cardinality("¬≤1R.C", None)
                .expect("parses")
                .requirement(),
            CardRequirement::Ge(2)
        );
        assert_eq!(
            parse_object_cardinality("¬=2R.C", None)
                .expect("parses")
                .requirement(),
            CardRequirement::NotEq(2)
        );
        assert_eq!(
            parse_object_cardinality("¬≥0R.C", None)
                .expect("parses")
                .requirement(),
            CardRequirement::False
        );

        // Rejected by the parser: property chains (outside OWL 2 DL in a
        // cardinality restriction), malformed tails and above-cap bounds.
        for label in [
            "≥2(R ∘ S).C",
            "≥xR.C",
            "≥2R",
            "≥2R.",
            "≥2.C",
            "≥4294967296R.C",
        ] {
            assert!(
                parse_object_cardinality(label, None).is_none(),
                "{label} must be rejected by the parser"
            );
            assert!(
                unsupported_class_predicate(label).is_some(),
                "{label} must be rejected by the head guard"
            );
        }
        let chain = unsupported_class_predicate("≥2(R ∘ S).C").expect("chain declined");
        assert!(chain.contains("outside OWL 2 DL"), "{chain}");

        assert!(
            parse_object_cardinality("atLeast(1,R,C)", None).is_none(),
            "atLeast(...) is not the ≥nR.C form"
        );
    }

    #[test]
    fn data_cardinality_labels_parse_and_dualise() {
        for label in [
            "≥d2P|xsd:int",
            "≤d1P|xsd:string",
            "=d0P|xsd:int",
            "¬≥d1P|xsd:int",
            "¬≤d2P|xsd:int",
            "¬=d1P|xsd:int",
        ] {
            assert!(
                parse_data_cardinality(label).is_some(),
                "{label} must parse"
            );
            assert!(
                unsupported_class_predicate(label).is_none(),
                "{label} must be accepted"
            );
            assert!(
                unsupported_body_predicate(label).is_none(),
                "{label} must be accepted in body position"
            );
        }
        assert_eq!(
            parse_data_cardinality("¬≤d2P|xsd:int")
                .expect("parses")
                .requirement(),
            CardRequirement::Ge(3)
        );
        assert!(parse_data_cardinality("≥d2P").is_none());
        assert!(parse_data_cardinality("≥2P|xsd:int").is_none());
    }

    /// E28 boundary: `n = MAX_CARDINALITY_BOUND` still parses (and `≥` is a
    /// supported head shape); `n = MAX + 1` is rejected by the parser with the
    /// bound-specific, actionable reason in both head and body position.
    #[test]
    fn cardinality_bound_cap_is_inclusive_at_the_maximum() {
        let at_max = format!("≥{MAX_CARDINALITY_BOUND}R.C");
        let parsed = parse_object_cardinality(&at_max, None)
            .unwrap_or_else(|| panic!("{at_max} must parse at the cap"));
        assert_eq!(parsed.n, MAX_CARDINALITY_BOUND);
        assert!(
            unsupported_class_predicate(&at_max).is_none(),
            "≥MAX is a supported head shape and must reach the engine"
        );

        let over = MAX_CARDINALITY_BOUND + 1;
        for label in [
            format!("≥{over}R.C"),
            format!("≤{over}R.C"),
            format!("={over}R.C"),
            format!("≥{over}inv(R).C"), // bound reason wins over the role reason
        ] {
            assert!(
                parse_object_cardinality(&label, None).is_none(),
                "{label} must be rejected above the cap"
            );
            let reason =
                unsupported_class_predicate(&label).expect("above-cap label must be declined");
            assert!(
                reason.contains(&format!(
                    "cardinality bound {over} exceeds the supported maximum of {MAX_CARDINALITY_BOUND}"
                )),
                "{label}: {reason}"
            );
            assert!(reason.contains("MAX_CARDINALITY_BOUND"), "{reason}");
        }

        // Body position gets the same bound-specific decline.
        let body_label = format!("≥{over}R.C");
        let body_reason =
            unsupported_body_predicate(&body_label).expect("above-cap body must be declined");
        assert!(
            body_reason.contains("exceeds the supported maximum"),
            "{body_reason}"
        );

        // The cap is inclusive, so an ordinary small bound is untouched.
        for label in ["≥1R.C", "≥2R.C", "≤1R.C", "=1R.C"] {
            assert!(
                parse_object_cardinality(label, None).is_some(),
                "{label} must keep parsing"
            );
        }
    }

    #[test]
    fn body_cardinalities_use_the_same_exact_semantics_as_the_head() {
        // Every decidable cardinality shape is deferred to the fixpoint body
        // pass (`engine::process_body_cardinality_clauses`), where `≤1`/`=1`
        // and the negated duals are evaluated with exact counts — not a naive
        // early count.
        for label in [
            "≥2R.C",
            "≥0R.C",
            "≤0R.C",
            "=0R.C",
            "≤1R.C",
            "=1R.C",
            "≤2R.C",
            "=2R.C",
            "≥2R.{a}",
            "≥2inv(R).C",
            "¬≥2R.C",
            "¬≤1R.C",
        ] {
            assert!(
                unsupported_body_predicate(label).is_none(),
                "{label} must be evaluated at the fixpoint body pass"
            );
        }
        // A property chain in a cardinality restriction stays outside OWL 2 DL.
        assert!(unsupported_body_predicate("≥2(R ∘ S).C").is_some());
        // Non-cardinality predicates keep the head classification.
        assert!(unsupported_body_predicate("A").is_none());
        assert!(unsupported_body_predicate("∃R.C").is_none());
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
    fn opaque_complex_labels_are_rejected() {
        // `DataMinCardinality` / `DataMaxCardinality` / `DataExactCardinality`
        // render through `compile_class_expression_to_atom`'s catch-all as
        // `ComplexExpr_<discriminant>`; `Complex_<discriminant>` appears for a
        // filler nested in a supported container. Both are inert.
        for predicate in [
            "ComplexExpr_7",
            "ComplexExpr_Discriminant(14)",
            "ComplexExpr_Discriminant(15)",
            "Complex_3",
        ] {
            let reason = unsupported_class_predicate(predicate)
                .unwrap_or_else(|| panic!("{predicate} must be rejected"));
            assert!(reason.contains("opaque class label"), "{reason}");
        }
        // A restriction *container* still has the handled `role.filler`
        // shape; its opaque filler is rejected by the dynamic guard when
        // `expand_label` applies it (heads.rs). The classifier must not
        // accept the filler itself.
        assert!(unsupported_class_predicate("Complex_3").is_some());
        assert!(unsupported_class_predicate("∃R.Complex_3").is_none());
    }

    #[test]
    fn functional_at_most_marker_is_narrowly_accepted() {
        // Exactly the `FunctionalObjectProperty` cardinality-1 top-range marker.
        for predicate in [
            "atMost(1,R,owl:Thing)",
            "atMost(1,R,⊤)",
            "atMost(1,R,http://www.w3.org/2002/07/owl#Thing)",
        ] {
            assert!(
                unsupported_class_predicate(predicate).is_none(),
                "{predicate} is the inert functionality marker and must be supported"
            );
        }
        // Everything else in the atMost family is an unexpanded restriction.
        for predicate in [
            "atMost(2,R,owl:Thing)",
            "atMost(0,R,owl:Thing)",
            "atMost(1,R,C)",
            "atMost(1,R)",
            "atMost(1,R,C,D)",
            "¬atMost(1,R,owl:Thing)",
        ] {
            let reason = unsupported_class_predicate(predicate)
                .unwrap_or_else(|| panic!("{predicate} must be rejected"));
            assert!(reason.contains("cardinality restriction"), "{reason}");
        }
    }

    #[test]
    fn data_range_functors_are_recognised_by_iri_shape() {
        // The declared range form `compile_data_range_to_constraint` mints.
        for predicate in [
            "http://www.w3.org/2001/XMLSchema#string(X1)",
            "xsd:string(X2)",
            "xsd:string[restrictions](X1)",
            "¬xsd:int(X1)",
        ] {
            assert!(
                unsupported_class_predicate(predicate).is_none(),
                "{predicate} is a declared data-range functor and must be supported"
            );
        }
        // Only the synthetic opaque label is rejected by the *functor* path.
        // A colon-less `name(X)` is treated as an atomic class name (real IRIs
        // may contain parentheses), which is sound because it encodes no
        // hidden construct; `ComplexExpr_*` is the shape that does.
        assert!(
            unsupported_class_predicate("ComplexExpr_Discriminant(15)").is_some(),
            "ComplexExpr_* must be rejected"
        );
    }

    #[test]
    fn structural_pseudo_atoms_stay_supported() {
        for predicate in ["∃R.C", "∀R.C", "(A ⊓ B)", "(A ⊔ B)", "{a}"] {
            assert!(
                unsupported_class_predicate(predicate).is_none(),
                "{predicate} is handled and must stay supported"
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
