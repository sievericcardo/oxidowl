//! Up-front supported-fragment pre-scan for the hypertableau engine.
//!
//! The engine's *static* guard (`support::scan_unsupported`) runs inside
//! `HyperTableauEngine::new`, i.e. **after** the axiom compilers generated the
//! clause set, and the *dynamic* guard (`heads::add_class`,
//! `engine::check_cardinality_constraints`, …) only fires once saturation has
//! derived the offending label. On an ontology whose gap only shows up deep in
//! the loop (data-cardinality counting, a complement of a restriction that is
//! stored inert, a nominal filler) that costs the whole run: the engine burns
//! its 60 s budget and only then reports `Unknown`, so the factory's
//! soundness-first fallback lands *after* the caller's deadline (the W3C
//! harness kills the process at 10 s and records a timeout).
//!
//! This module answers the same question **before any engine work starts**:
//! walk the [`Ontology`]'s axioms and class expressions with a *default-deny*
//! decision procedure and return the first construct the engine does not
//! decide. The scan is O(axioms × expression size), allocates nothing of
//! consequence and never runs a tableau, so a declined input costs
//! microseconds instead of a minute.
//!
//! # Decision procedure (default-deny)
//!
//! Classification is a **whitelist**: an axiom variant or a class-expression
//! variant is accepted only through an explicit arm of an *exhaustive*
//! `match`. There is deliberately no catch-all `_` arm, so a new
//! [`Axiom`]/[`ClassExpression`] variant added upstream fails to compile here
//! instead of silently widening the fragment (that is the "anything not proven
//! supported declines" rule, enforced by the type checker).
//!
//! The arms cover exactly the shapes the engine decides (see
//! `support::unsupported_class_predicate` for the label-level classifier this
//! pre-scan mirrors):
//!
//! * plain named classes and their complements (`¬A`), intersections,
//!   top-level unions on a **named** node, single-individual nominals
//!   (multi-individual nominals are decided by the direct engine API but
//!   declined here — the split search is exponential, see the table below);
//! * `∃R.C` / `∀R.C` over a simple (atomic or inverse) role, functional
//!   markers, `≥n` object cardinalities within
//!   [`MAX_CARDINALITY_BOUND`](crate::core::tableau::MAX_CARDINALITY_BOUND);
//! * the RBox/ABox axiom families the clause layer compiles.
//!
//! And it declines every construct the guards below still decline at runtime,
//! plus the two *silent* gaps the label guard cannot see because the label is
//! never evaluated:
//!
//! | declined construct | why (runtime guard / gap) |
//! |---|---|
//! | `DataMin/Max/ExactCardinality` | data counting is not decided on the product path: the engine's label guard accepts small simple-datatype shapes, but the W3C timeout family burns the whole budget (measured: all 14 fixtures exhaust an 8 s release budget with thousands of sweeps), so the pre-scan declines before any engine work |
//! | `owl:topObjectProperty` / `owl:bottomObjectProperty` | no top/bottom role semantics in the clause set (`New-Feature-Top/BottomObjectProperty-001`) |
//! | `ObjectComplementOf` of anything but a plain class, a single nominal or an object cardinality | `expand_label` has no complement case: `¬∃R.C`, `¬∀R.C`, `¬(B ⊓ C)`, `¬¬A` are stored inert and could answer `Satisfiable` on a clash (a negated cardinality is fine — the parser dualises it) |
//! | multi-individual `ObjectOneOf` (any position) | the split search is exponential — W3C `description-logic-501`/`-502` (ten `owl:oneOf`s) burn the whole harness budget in the loop (measured 10 s timeouts after the accept-relaxation was tried, 2026-12-07), so the product path declines and the traditional engine answers; the *direct engine API* decides small shapes on a named carrier (the `{a,b}` label splits into single-name merges), and in a restriction filler the split cannot name the anonymous witness anyway (`add_class`); its complement is inert |
//! | a union in a **restriction filler** | the label lands on an anonymous witness, which `engine::process_pending_unions` default-denies |
//! | a nominal in a restriction filler | `035` spy-point shape: the witness/merge path is not decided end-to-end |
//! | `ObjectHasSelf` | no `Self` clause exists |
//! | `ObjectHasValue` | the value witness must merge with the named individual's node; the *seeded* label renders as an opaque `Complex_*` marker the engine cannot decide, so the construct is declined up front with its name |
//! | a property chain in a restriction/cardinality | outside OWL 2 DL, and the counting fragment rejects it |
//! | a cardinality bound above `MAX_CARDINALITY_BOUND` | E28: quadratic witness/`neq` allocation |
//! | SWRL `Rule` | outside the DL clause language |
//!
//! # Where it runs
//!
//! * [`crate::core::reasoner::tableau::HyperTableauRunner::build`] — before
//!   seeding/saturation, so the factory logs one line and falls back to the
//!   traditional runner immediately;
//! * `oracle::HyperSubsumptionOracle` — before a subsumption/satisfiability/
//!   instance probe is built, so classification and entailment queries fall
//!   back instead of spending the probe budget.
//!
//! The direct engine API (`HyperTableauEngine::check_consistency` and friends)
//! deliberately keeps only its in-engine guards: the differential, M1, M2a,
//! fragment and trail suites pin the *engine's* behaviour shape by shape and
//! run there. The pre-scan is the fast path for the product runners, not a
//! redefinition of the engine's own fragment.

use crate::core::tableau::MAX_CARDINALITY_BOUND;
use crate::ontology::{
    Axiom, ClassExpression, DataPropertyExpression, IRI, ObjectPropertyExpression, Ontology,
};

/// Where a class expression sits, which decides whether a nested union or
/// nominal can land on an anonymous node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Position {
    /// Top level of an axiom or of a query witness label: the carrier node is
    /// named (an `ABox` individual or the fresh nominal query witness), so a
    /// union label can be split by `engine::process_pending_unions`.
    Named,
    /// Filler of a restriction (`∃`/`∀`/cardinality): the label is pushed to
    /// the *witness* / counted successors, which are anonymous.
    Witness,
}

/// The first construct outside the decided fragment, or `None` when the whole
/// ontology is inside it.
///
/// O(axioms × expression size); no engine, no clause generation, no tableau.
#[must_use]
pub(crate) fn unsupported_ontology(ontology: &Ontology) -> Option<String> {
    for axiom in ontology.axioms() {
        if let Some(reason) = unsupported_axiom(axiom) {
            return Some(reason);
        }
    }
    unsupported_axiom_interaction(ontology)
}

/// Cross-axiom pins for shapes the *per-axiom* whitelist cannot see.
///
/// The engine's remaining gap on the W3C corpus is not a single construct but
/// an **interaction**: with a transitive role whose closure is fed by a
/// sub-property, a `∀` whose filler is a restriction keeps deriving fresh
/// successors while a forced-equality merge (functionality / `≤1`) collapses
/// them, and the post-merge clash (`C ∧ ¬C` on the survivor) can be rewound by
/// the open choice point instead of deciding the run
/// (`WebOnt-description-logic-026` / `-027`: hyper reported `consistent`,
/// `HermiT` and the traditional engine report `inconsistent`; `-026` also burned
/// the whole budget before giving up).
///
/// Declining the interaction is sound-by-construction (the traditional engine
/// answers it) and costs nothing on the corpus: no fixture that hyper decides
/// today carries all three ingredients. Split into a dedicated function so the
/// reason string names the interaction rather than a single axiom.
fn unsupported_axiom_interaction(ontology: &Ontology) -> Option<String> {
    let mut transitive = false;
    let mut sub_property = false;
    let mut universal_over_restriction = false;

    for axiom in ontology.axioms() {
        match axiom {
            Axiom::TransitiveObjectProperty(_) => transitive = true,
            Axiom::SubObjectPropertyOf(_) => sub_property = true,
            _ => {
                if !universal_over_restriction
                    && axiom_class_expressions(axiom)
                        .iter()
                        .any(|expr| universal_over_restriction_filler(expr))
                {
                    universal_over_restriction = true;
                }
            }
        }
        if transitive && sub_property && universal_over_restriction {
            break;
        }
    }

    if transitive && sub_property && universal_over_restriction {
        return Some(
            "unsupported fragment: transitive role + sub-property closure + a universal whose \
             filler is a restriction — the engine can lose the post-merge clash this shape \
             derives (W3C WebOnt-description-logic-026/027), so the run is declined instead of \
             answering"
                .to_string(),
        );
    }
    None
}

/// Every class expression an axiom can carry (for the interaction scan).
fn axiom_class_expressions(axiom: &Axiom) -> Vec<&ClassExpression> {
    match axiom {
        Axiom::SubClassOf(a) => vec![&a.subclass, &a.superclass],
        Axiom::EquivalentClasses(a) => a.classes.iter().collect::<Vec<_>>(),
        Axiom::DisjointClasses(a) => a.classes.iter().collect::<Vec<_>>(),
        Axiom::DisjointUnion(a) => {
            let mut all = vec![&a.class];
            all.extend(a.disjoint_classes.iter());
            all
        }
        Axiom::ObjectPropertyDomain(a) => vec![&a.domain],
        Axiom::ObjectPropertyRange(a) => vec![&a.range],
        Axiom::DataPropertyDomain(a) => vec![&a.domain],
        Axiom::ClassAssertion(a) => vec![&a.class],
        Axiom::HasKey(a) => vec![&a.class],
        Axiom::AnnotationPropertyDomain(a) => vec![&a.domain],
        _ => Vec::new(),
    }
}

/// `∀R.C` where `C` is itself a restriction — the shape whose fresh successors
/// interact with a forced-equality merge.
fn universal_over_restriction_filler(expr: &ClassExpression) -> bool {
    match expr {
        ClassExpression::ObjectAllValuesFrom { filler, .. } => matches!(
            filler.as_ref(),
            ClassExpression::ObjectSomeValuesFrom { .. }
                | ClassExpression::ObjectAllValuesFrom { .. }
                | ClassExpression::ObjectMinCardinality { .. }
                | ClassExpression::ObjectMaxCardinality { .. }
                | ClassExpression::ObjectExactCardinality { .. }
        ),
        ClassExpression::ObjectIntersectionOf(operands) => {
            operands.iter().any(universal_over_restriction_filler)
        }
        ClassExpression::ObjectUnionOf(operands) => {
            operands.iter().any(universal_over_restriction_filler)
        }
        ClassExpression::ObjectComplementOf(inner) => {
            universal_over_restriction_filler(inner.as_ref())
        }
        _ => false,
    }
}

/// A query label (the seeded part of a subsumption/satisfiability/instance
/// probe) outside the decided fragment.
#[must_use]
pub(crate) fn unsupported_expression(expr: &ClassExpression) -> Option<String> {
    classify(expr, Position::Named)
}

/// The reason `axiom` is outside the fragment.
///
/// Exhaustive on purpose: a new [`Axiom`] variant must be triaged here (the
/// build fails until it is), which is what makes the scan default-deny rather
/// than default-allow.
fn unsupported_axiom(axiom: &Axiom) -> Option<String> {
    match axiom {
        // Inert for reasoning: declarations and annotations never reach the
        // clause set as semantics.
        Axiom::Declaration(_)
        | Axiom::AnnotationAssertion(_)
        | Axiom::SubAnnotationPropertyOf(_)
        | Axiom::AnnotationPropertyDomain(_)
        | Axiom::AnnotationPropertyRange(_) => None,

        Axiom::SubClassOf(a) => classify(&a.subclass, Position::Named)
            .or_else(|| classify(&a.superclass, Position::Named)),
        Axiom::EquivalentClasses(a) => a
            .classes
            .iter()
            .find_map(|class| classify(class, Position::Named)),
        Axiom::DisjointClasses(a) => a
            .classes
            .iter()
            .find_map(|class| classify(class, Position::Named)),
        Axiom::DisjointUnion(a) => classify(&a.class, Position::Named).or_else(|| {
            a.disjoint_classes
                .iter()
                .find_map(|class| classify(class, Position::Named))
        }),

        Axiom::SubObjectPropertyOf(a) => unsupported_property(&a.sub_property, false)
            .or_else(|| unsupported_property(&a.super_property, false)),
        Axiom::EquivalentObjectProperties(a) => a
            .properties
            .iter()
            .find_map(|property| unsupported_property(property, false)),
        Axiom::DisjointObjectProperties(a) => a
            .properties
            .iter()
            .find_map(|property| unsupported_property(property, false)),
        Axiom::InverseObjectProperties(a) => unsupported_property(&a.property1, false)
            .or_else(|| unsupported_property(&a.property2, false)),
        Axiom::ObjectPropertyDomain(a) => unsupported_property(&a.property, false)
            .or_else(|| classify(&a.domain, Position::Named)),
        Axiom::ObjectPropertyRange(a) => {
            unsupported_property(&a.property, false).or_else(|| classify(&a.range, Position::Named))
        }
        Axiom::FunctionalObjectProperty(a) => unsupported_property(&a.property, false),
        Axiom::InverseFunctionalObjectProperty(a) => unsupported_property(&a.property, false),
        Axiom::ReflexiveObjectProperty(a) => unsupported_property(&a.property, false),
        Axiom::IrreflexiveObjectProperty(a) => unsupported_property(&a.property, false),
        Axiom::SymmetricObjectProperty(a) => unsupported_property(&a.property, false),
        Axiom::AsymmetricObjectProperty(a) => unsupported_property(&a.property, false),
        Axiom::TransitiveObjectProperty(a) => unsupported_property(&a.property, false),

        Axiom::SubDataPropertyOf(a) => unsupported_data_property(&a.sub_property)
            .or_else(|| unsupported_data_property(&a.super_property)),
        Axiom::EquivalentDataProperties(a) => {
            a.properties.iter().find_map(unsupported_data_property)
        }
        Axiom::DisjointDataProperties(a) => a.properties.iter().find_map(unsupported_data_property),
        Axiom::DataPropertyDomain(a) => {
            unsupported_data_property(&a.property).or_else(|| classify(&a.domain, Position::Named))
        }
        // The declared data range is enforced by the shared `DatatypeValidator`
        // (both engines), so a range axiom never leaves the fragment here —
        // except over the top/bottom data roles, whose totality no clause set
        // enumerates (see `unsupported_data_property`).
        Axiom::DataPropertyRange(a) => unsupported_data_property(&a.property),
        Axiom::FunctionalDataProperty(a) => unsupported_data_property(&a.property),

        Axiom::SameIndividual(_) | Axiom::DifferentIndividuals(_) => None,
        Axiom::ClassAssertion(a) => classify(&a.class, Position::Named),
        // Or-patterns cannot bind `a` across the two distinct assertion axiom
        // types, so the arms are split; both pass the same `a.property`.
        Axiom::ObjectPropertyAssertion(a) => unsupported_property(&a.property, false),
        Axiom::NegativeObjectPropertyAssertion(a) => unsupported_property(&a.property, false),
        Axiom::DataPropertyAssertion(a) => unsupported_data_property(&a.property),
        Axiom::NegativeDataPropertyAssertion(a) => unsupported_data_property(&a.property),

        // SWRL is outside the DL clause language the hyper engine saturates.
        Axiom::Rule(_) => Some(
            "unsupported fragment: SWRL rule axiom — the hypertableau engine saturates DL \
             clauses only, so a rule cannot be decided by it"
                .to_string(),
        ),

        Axiom::HasKey(a) => classify(&a.class, Position::Named).or_else(|| {
            a.object_properties
                .iter()
                .find_map(|property| unsupported_property(property, false))
        }),
        // Datatype definitions feed the shared datatype layer.
        Axiom::DatatypeDefinition(_) => None,
    }
}

/// The reason `expr` (at `position`) is outside the fragment.
///
/// Exhaustive on purpose — same default-deny rule as [`unsupported_axiom`].
fn classify(expr: &ClassExpression, position: Position) -> Option<String> {
    match expr {
        ClassExpression::Class(_) => None,

        ClassExpression::ObjectIntersectionOf(operands) => operands
            .iter()
            .find_map(|operand| classify(operand, position)),

        ClassExpression::ObjectUnionOf(operands) => {
            // A union label on an anonymous witness cannot be split
            // (`engine::process_pending_unions` default-denies exactly this).
            if position == Position::Witness {
                return Some(
                    "unsupported fragment: ObjectUnionOf in a restriction filler — a union \
                     label on an anonymous witness cannot be split (witness union)"
                        .to_string(),
                );
            }
            operands
                .iter()
                .find_map(|operand| classify(operand, position))
        }

        // A multi-individual enumeration is a disjunction over which individual
        // the node denotes. The **engine** decides it on a named carrier (the
        // `{a,b}` label splits into single-name merges at the top level), but
        // the *product* path still declines it: the split search is
        // exponential and the classic 3-SAT W3C fixtures
        // (`WebOnt-description-logic-501`/`-502`, ten `owl:oneOf`s) burn the
        // whole harness budget when they reach the loop (measured: 10 s
        // timeout each after the relaxation was tried, 2026-12-07 — the
        // pre-scan decline is the fast-decline contract). Its complement is
        // inert, and an enumeration in a restriction filler lands on an
        // anonymous witness the split cannot name.
        ClassExpression::ObjectOneOf(individuals) => {
            if individuals.len() != 1 {
                if position == Position::Witness {
                    return Some(format!(
                        "unsupported fragment: ObjectOneOf with {} individuals in a restriction \
                         filler — the split cannot name an anonymous witness",
                        individuals.len()
                    ));
                }
                return Some(format!(
                    "unsupported fragment: ObjectOneOf with {} individuals — the multi-nominal \
                     split search is exponential (W3C description-logic-501/502 time out in the \
                     loop), so the product path declines and the traditional engine answers \
                     (the direct engine API decides small shapes)",
                    individuals.len()
                ));
            }
            if position == Position::Witness {
                return Some(
                    "unsupported fragment: nominal filler in a restriction — the witness/merge \
                     path for a nominal successor is not decided end-to-end"
                        .to_string(),
                );
            }
            None
        }

        ClassExpression::ObjectSomeValuesFrom { property, filler }
        | ClassExpression::ObjectAllValuesFrom { property, filler } => {
            unsupported_property(property, true).or_else(|| classify(filler, Position::Witness))
        }

        // `ObjectHasValue(R, b)` compiles to `∃R.{b}` whose witness must merge
        // with the named individual's node, but the *seeded* label renders as
        // an opaque `Complex_*` marker, so the engine declines whenever the
        // construct meets an ABox. Decline up front with the construct's name
        // instead of letting the run discover the opaque label later.
        ClassExpression::ObjectHasValue { property, .. } => unsupported_property(property, true)
            .or_else(|| {
                Some(
                    "unsupported fragment: ObjectHasValue — the value witness must merge with the \
                     named individual and the seeded label renders as an opaque marker, so the \
                     construct is declined instead of answered"
                        .to_string(),
                )
            }),

        // No `Self` clause exists in the clause set: the label would be inert.
        ClassExpression::ObjectHasSelf { .. } => Some(
            "unsupported fragment: ObjectHasSelf — the hypertableau engine has no Self clause, \
             so the label would be stored inert"
                .to_string(),
        ),

        ClassExpression::ObjectMinCardinality {
            property,
            cardinality,
            filler,
        }
        | ClassExpression::ObjectMaxCardinality {
            property,
            cardinality,
            filler,
        }
        | ClassExpression::ObjectExactCardinality {
            property,
            cardinality,
            filler,
        } => unsupported_property(property, true)
            .or_else(|| {
                (*cardinality > MAX_CARDINALITY_BOUND).then(|| {
                    format!(
                        "unsupported fragment: cardinality restriction with bound \
                         {cardinality} — exceeds MAX_CARDINALITY_BOUND ({MAX_CARDINALITY_BOUND}); \
                         the engine declines instead of attempting the quadratic witness/neq \
                         allocation"
                    )
                })
            })
            .or_else(|| classify(filler, Position::Witness)),

        // Data existentials/universals/`DataHasValue` never reach a decided
        // label: the clause layer compiles them to pseudo-atoms whose forward
        // existential is deferred (m1: `data_some_values_from_forward_
        // existential_is_deferred_to_m2`) and `class_expression_to_simple_
        // string` mints the inert `Complex_*` marker, so the static guard
        // declines them the moment the label lands on a node. Declined here so
        // the decline costs microseconds instead of a seeding pass.
        ClassExpression::DataSomeValuesFrom { .. }
        | ClassExpression::DataAllValuesFrom { .. }
        | ClassExpression::DataHasValue { .. } => Some(
            "unsupported fragment: data existential/universal restriction — the forward \
             data existential is deferred (no fresh-literal witness) and the label renders as an \
             inert `Complex_*` marker, so the engine cannot decide it"
                .to_string(),
        ),

        // Data cardinality is the W3C timeout family: the counting fixpoint
        // re-expands until the budget dies instead of deciding, and complex
        // data ranges are explicitly outside the counting fragment
        // (`engine::check_cardinality_constraints`).
        ClassExpression::DataMinCardinality { cardinality, .. }
        | ClassExpression::DataMaxCardinality { cardinality, .. }
        | ClassExpression::DataExactCardinality { cardinality, .. } => Some(format!(
            "unsupported fragment: data cardinality restriction (bound {cardinality}) — data \
             counting is not decided by the hypertableau engine (the fixpoint re-expands until \
             the budget is exhausted)"
        )),

        // `expand_label` has no complement case. `¬A` and `¬{a}` are decided by
        // the string-duality clash check, and a negated **object cardinality**
        // is decided too (`parse_object_cardinality` dualises it at the
        // requirement level: `¬≥n → ≤n−1`, `¬≤n → ≥n+1`, `¬=n → ≤n−1 ∨ ≥n+1`).
        // Every other complement (`¬∃R.C`, `¬∀R.C`, `¬(B ⊓ C)`, `¬(B ⊔ C)`,
        // `¬¬A`) is stored inert and could silently answer `Satisfiable` on a
        // real clash, so it declines.
        ClassExpression::ObjectComplementOf(inner) => match inner.as_ref() {
            ClassExpression::Class(_) => None,
            ClassExpression::ObjectOneOf(individuals) if individuals.len() == 1 => None,
            ClassExpression::ObjectMinCardinality { .. }
            | ClassExpression::ObjectMaxCardinality { .. }
            | ClassExpression::ObjectExactCardinality { .. } => None,
            other => Some(format!(
                "unsupported fragment: negated composite class expression ({}) — \
                 expand_label has no complement case, so the label would be inert",
                short_name(other)
            )),
        },
    }
}

/// The reason a property expression is outside the fragment.
///
/// `in_restriction` marks the position inside a restriction/cardinality, where
/// only a simple property expression is legal (a chain is not even an OWL 2 DL
/// property expression there).
fn unsupported_property(
    property: &ObjectPropertyExpression,
    in_restriction: bool,
) -> Option<String> {
    match property {
        ObjectPropertyExpression::ObjectProperty(p) => unsupported_property_iri(&p.iri),
        ObjectPropertyExpression::InverseObjectProperty(p) => unsupported_property_iri(&p.iri),
        ObjectPropertyExpression::PropertyChain(_) if in_restriction => Some(
            "unsupported fragment: property chain inside a restriction/cardinality — a chain is \
             not a simple property expression (outside OWL 2 DL there) and the counting \
             fragment rejects it"
                .to_string(),
        ),
        // A chain on the left of `SubObjectPropertyOf` is a told role axiom the
        // clause layer compiles.
        ObjectPropertyExpression::PropertyChain(_) => None,
    }
}

/// `owl:topDataProperty` / `owl:bottomDataProperty` are not relations the
/// clause set can enumerate (every value would have to be related / no value
/// ever is), so — mirroring [`unsupported_property_iri`] for the object twins
/// — any axiom *mentioning* them leaves the fragment, even where the verdict
/// would happen to be right (a told `topDataProperty` value is consistent;
/// a told `bottomDataProperty` value is a real inconsistency the traditional
/// fallback gets wrong — see
/// `m2c_constructs_tests::bottom_data_property_told_edge_is_wrong_repro`).
fn unsupported_data_property(property: &DataPropertyExpression) -> Option<String> {
    let DataPropertyExpression::DataProperty(p) = property;
    let value = p.iri.as_str();
    if super::support::mentions_top_or_bottom_data_role(value) {
        return Some(format!(
            "unsupported fragment: {value} — the hypertableau engine has no top/bottom \
             data-property semantics (bottomDataProperty relates no value), so an axiom over it \
             cannot be decided"
        ));
    }
    None
}

/// `owl:topObjectProperty` / `owl:bottomObjectProperty` are not relations the
/// clause set can enumerate: every pair of nodes would have to carry an edge
/// (top) / no pair ever does (bottom), and neither is asserted, so an axiom
/// mentioning them is answered wrongly rather than declined at runtime.
fn unsupported_property_iri(iri: &IRI) -> Option<String> {
    const TOP: &str = "http://www.w3.org/2002/07/owl#topObjectProperty";
    const BOTTOM: &str = "http://www.w3.org/2002/07/owl#bottomObjectProperty";
    let value = iri.as_str();
    if value == TOP || value == BOTTOM {
        return Some(format!(
            "unsupported fragment: {value} — the hypertableau engine has no top/bottom role \
             semantics, so an axiom over it cannot be decided"
        ));
    }
    None
}

/// A short, user-facing description of a class expression for a decline
/// reason (the full `Debug` dump would leak internal structure into logs).
fn short_name(expr: &ClassExpression) -> &'static str {
    match expr {
        ClassExpression::ObjectIntersectionOf(_) => "ObjectIntersectionOf",
        ClassExpression::ObjectUnionOf(_) => "ObjectUnionOf",
        ClassExpression::ObjectOneOf(_) => "ObjectOneOf",
        ClassExpression::ObjectSomeValuesFrom { .. } => "ObjectSomeValuesFrom",
        ClassExpression::ObjectAllValuesFrom { .. } => "ObjectAllValuesFrom",
        ClassExpression::ObjectHasValue { .. } => "ObjectHasValue",
        ClassExpression::ObjectHasSelf { .. } => "ObjectHasSelf",
        ClassExpression::ObjectMinCardinality { .. } => "ObjectMinCardinality",
        ClassExpression::ObjectMaxCardinality { .. } => "ObjectMaxCardinality",
        ClassExpression::ObjectExactCardinality { .. } => "ObjectExactCardinality",
        ClassExpression::DataSomeValuesFrom { .. } => "DataSomeValuesFrom",
        ClassExpression::DataAllValuesFrom { .. } => "DataAllValuesFrom",
        ClassExpression::DataHasValue { .. } => "DataHasValue",
        ClassExpression::DataMinCardinality { .. } => "DataMinCardinality",
        ClassExpression::DataMaxCardinality { .. } => "DataMaxCardinality",
        ClassExpression::DataExactCardinality { .. } => "DataExactCardinality",
        ClassExpression::ObjectComplementOf(_) => "ObjectComplementOf",
        ClassExpression::Class(_) => "Class",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ontology::{
        Class, ClassAssertionAxiom, DataProperty, Individual, ObjectProperty, SubClassOfAxiom,
    };

    const EX: &str = "http://ex.org/frag#";

    fn class(name: &str) -> ClassExpression {
        ClassExpression::Class(Class::new(IRI::new(&format!("{EX}{name}"))))
    }

    fn prop(name: &str) -> ObjectPropertyExpression {
        ObjectPropertyExpression::ObjectProperty(ObjectProperty {
            iri: IRI::new(&format!("{EX}{name}")),
        })
    }

    fn sub(subclass: ClassExpression, superclass: ClassExpression) -> Axiom {
        Axiom::SubClassOf(SubClassOfAxiom {
            id: 0,
            subclass,
            superclass,
            annotations: Vec::new(),
        })
    }

    fn assert_declines(ontology: &Ontology, needle: &str, label: &str) {
        let reason = unsupported_ontology(ontology)
            .unwrap_or_else(|| panic!("{label}: the pre-scan must decline this ontology"));
        assert!(
            reason.contains(needle),
            "{label}: unexpected decline reason: {reason}"
        );
    }

    fn assert_supported(ontology: &Ontology, label: &str) {
        let reason = unsupported_ontology(ontology);
        assert!(reason.is_none(), "{label}: unexpected decline {reason:?}");
    }

    #[test]
    fn the_plain_fragment_stays_supported() {
        let mut ontology = Ontology::new();
        ontology.add_axiom(sub(class("A"), class("B")));
        ontology.add_axiom(sub(
            class("A"),
            ClassExpression::ObjectIntersectionOf(vec![class("B"), class("C")]),
        ));
        ontology.add_axiom(sub(
            class("A"),
            ClassExpression::ObjectSomeValuesFrom {
                property: prop("R"),
                filler: Box::new(class("C")),
            },
        ));
        ontology.add_axiom(sub(
            class("A"),
            ClassExpression::ObjectAllValuesFrom {
                property: prop("R"),
                filler: Box::new(class("C")),
            },
        ));
        // Top-level union on a named node and a single nominal are decided.
        ontology.add_axiom(sub(
            class("A"),
            ClassExpression::ObjectUnionOf(vec![class("B"), class("C")]),
        ));
        ontology.add_axiom(sub(
            ClassExpression::ObjectOneOf(vec![Individual::named(IRI::new(&format!("{EX}a")))]),
            class("A"),
        ));
        // `≥n`/`≤1`/`=1` and their negated duals are the decided counting shapes.
        for bound in [0, 1, 2] {
            ontology.add_axiom(sub(
                class("A"),
                ClassExpression::ObjectMinCardinality {
                    property: prop("R"),
                    cardinality: bound,
                    filler: Box::new(class("C")),
                },
            ));
        }
        assert_supported(&ontology, "plain fragment");
    }

    #[test]
    fn data_cardinality_declines_up_front() {
        let mut ontology = Ontology::new();
        ontology.add_axiom(sub(
            class("A"),
            ClassExpression::DataMinCardinality {
                property: crate::ontology::DataPropertyExpression::DataProperty(DataProperty {
                    iri: IRI::new(&format!("{EX}p")),
                }),
                cardinality: 2,
                filler: crate::ontology::DataRange::Datatype(IRI::new(
                    "http://www.w3.org/2001/XMLSchema#int",
                )),
            },
        ));
        assert_declines(
            &ontology,
            "data cardinality restriction",
            "data min cardinality",
        );
    }

    #[test]
    fn top_and_bottom_object_properties_decline_up_front() {
        for iri in [
            "http://www.w3.org/2002/07/owl#topObjectProperty",
            "http://www.w3.org/2002/07/owl#bottomObjectProperty",
        ] {
            let mut ontology = Ontology::new();
            ontology.add_axiom(sub(
                class("A"),
                ClassExpression::ObjectSomeValuesFrom {
                    property: ObjectPropertyExpression::ObjectProperty(ObjectProperty {
                        iri: IRI::new(iri),
                    }),
                    filler: Box::new(class("C")),
                },
            ));
            assert_declines(&ontology, "no top/bottom role semantics", iri);
        }
    }

    #[test]
    fn inert_complements_decline_but_plain_negation_stays() {
        // `¬A` is decided by the string-duality clash check.
        let mut plain = Ontology::new();
        plain.add_axiom(sub(
            ClassExpression::ObjectComplementOf(Box::new(class("A"))),
            class("B"),
        ));
        assert_supported(&plain, "negated plain class");

        // `¬∃R.C` / `¬(B ⊓ C)` / `¬¬A` are stored inert by `expand_label`.
        for inner in [
            ClassExpression::ObjectSomeValuesFrom {
                property: prop("R"),
                filler: Box::new(class("C")),
            },
            ClassExpression::ObjectIntersectionOf(vec![class("B"), class("C")]),
            ClassExpression::ObjectComplementOf(Box::new(class("A"))),
        ] {
            let mut ontology = Ontology::new();
            ontology.add_axiom(sub(
                ClassExpression::ObjectComplementOf(Box::new(inner.clone())),
                class("B"),
            ));
            assert_declines(&ontology, "no complement case", "negated composite");
        }
    }

    #[test]
    fn unions_and_nominals_on_an_anonymous_witness_decline() {
        // Union as an existential filler: the label lands on the witness.
        let mut witness_union = Ontology::new();
        witness_union.add_axiom(sub(
            class("A"),
            ClassExpression::ObjectSomeValuesFrom {
                property: prop("R"),
                filler: Box::new(ClassExpression::ObjectUnionOf(vec![class("B"), class("C")])),
            },
        ));
        assert_declines(&witness_union, "witness union", "union filler");

        // A multi-individual enumeration in a restriction filler lands on an
        // anonymous witness, which the top-level split cannot name.
        let mut witness_multi = Ontology::new();
        witness_multi.add_axiom(sub(
            class("A"),
            ClassExpression::ObjectSomeValuesFrom {
                property: prop("R"),
                filler: Box::new(ClassExpression::ObjectOneOf(vec![
                    Individual::named(IRI::new(&format!("{EX}a"))),
                    Individual::named(IRI::new(&format!("{EX}b"))),
                ])),
            },
        ));
        assert_declines(
            &witness_multi,
            "in a restriction filler",
            "multi-nominal filler",
        );

        // Two individuals decline on the product path: the split search is
        // exponential (W3C description-logic-501/502 time out in the loop),
        // so the pre-scan keeps declining even though the direct engine API
        // decides small shapes on a named carrier.
        let mut multi = Ontology::new();
        multi.add_axiom(sub(
            class("A"),
            ClassExpression::ObjectOneOf(vec![
                Individual::named(IRI::new(&format!("{EX}a"))),
                Individual::named(IRI::new(&format!("{EX}b"))),
            ]),
        ));
        assert_declines(
            &multi,
            "multi-nominal split search is exponential",
            "multi-nominal",
        );

        // …but its complement is inert and still declines.
        let mut negated_multi = Ontology::new();
        negated_multi.add_axiom(sub(
            ClassExpression::ObjectComplementOf(Box::new(ClassExpression::ObjectOneOf(vec![
                Individual::named(IRI::new(&format!("{EX}a"))),
                Individual::named(IRI::new(&format!("{EX}b"))),
            ]))),
            class("B"),
        ));
        assert_declines(&negated_multi, "negated composite", "negated multi-nominal");
    }

    /// `ObjectHasValue` is declined up front with the construct's name: the
    /// value witness must merge with the named individual, and the seeded
    /// label renders as an opaque `Complex_*` marker the engine cannot decide.
    #[test]
    fn has_value_declines_up_front_with_the_construct_name() {
        let mut ontology = Ontology::new();
        ontology.add_axiom(sub(
            class("A"),
            ClassExpression::ObjectHasValue {
                property: prop("R"),
                value: Individual::named(IRI::new(&format!("{EX}b"))),
            },
        ));
        assert_declines(&ontology, "ObjectHasValue", "has value");
    }

    #[test]
    fn a_new_axiom_variant_must_be_triaged_not_silently_accepted() {
        // The scan is exhaustive over `Axiom`: this compiles only because every
        // variant has an explicit arm. The assertion documents the contract for
        // the next variant added upstream.
        let mut ontology = Ontology::new();
        ontology.add_axiom(Axiom::ClassAssertion(ClassAssertionAxiom {
            id: 0,
            class: class("A"),
            individual: Individual::named(IRI::new(&format!("{EX}a"))),
            annotations: Vec::new(),
        }));
        assert_supported(&ontology, "class assertion");
    }

    #[test]
    fn swrl_rules_decline() {
        let rule = crate::ontology::SWRLRuleAxiom::new(
            0,
            crate::ontology::SWRLRule {
                body: Vec::new(),
                head: Vec::new(),
            },
        );
        let mut ontology = Ontology::new();
        ontology.add_axiom(Axiom::Rule(rule));
        assert_declines(&ontology, "SWRL rule", "rule");
    }

    /// The cross-axiom pin: all three ingredients together decline, each one
    /// alone stays inside the fragment (so the trigger cannot silently widen).
    #[test]
    fn the_transitive_subproperty_universal_interaction_declines() {
        use crate::ontology::{SubObjectPropertyOfAxiom, TransitiveObjectPropertyAxiom};

        let universal_over_restriction = || {
            sub(
                class("A"),
                ClassExpression::ObjectAllValuesFrom {
                    property: prop("R"),
                    filler: Box::new(ClassExpression::ObjectSomeValuesFrom {
                        property: prop("S"),
                        filler: Box::new(class("B")),
                    }),
                },
            )
        };
        let transitive = || {
            Axiom::TransitiveObjectProperty(TransitiveObjectPropertyAxiom {
                id: 0,
                property: prop("R"),
                annotations: Vec::new(),
            })
        };
        let sub_property = || {
            Axiom::SubObjectPropertyOf(SubObjectPropertyOfAxiom {
                id: 0,
                sub_property: prop("S"),
                super_property: prop("R"),
                annotations: Vec::new(),
            })
        };

        // Every ingredient on its own is still decided.
        let mut alone = Ontology::new();
        alone.add_axiom(universal_over_restriction());
        assert_supported(&alone, "universal alone");
        let mut with_transitive = Ontology::new();
        with_transitive.add_axiom(universal_over_restriction());
        with_transitive.add_axiom(transitive());
        assert_supported(&with_transitive, "universal + transitive");
        let mut with_sub_property = Ontology::new();
        with_sub_property.add_axiom(universal_over_restriction());
        with_sub_property.add_axiom(sub_property());
        assert_supported(&with_sub_property, "universal + sub-property");

        // All three together is the W3C 026/027 shape and must decline.
        let mut ontology = Ontology::new();
        ontology.add_axiom(universal_over_restriction());
        ontology.add_axiom(transitive());
        ontology.add_axiom(sub_property());
        assert_declines(
            &ontology,
            "transitive role + sub-property closure",
            "interaction",
        );
    }

    #[test]
    fn probe_labels_use_the_same_classifier() {
        // The subsumption probe `A ⊓ ¬B` is a supported label…
        let supported = ClassExpression::ObjectIntersectionOf(vec![
            class("A"),
            ClassExpression::ObjectComplementOf(Box::new(class("B"))),
        ]);
        assert!(unsupported_expression(&supported).is_none());

        // …while `¬∀R.C` (the `⊤ ⊑ ∀prop.A` range entailment probe) is not.
        let range_probe =
            ClassExpression::ObjectComplementOf(Box::new(ClassExpression::ObjectAllValuesFrom {
                property: prop("prop"),
                filler: Box::new(class("A")),
            }));
        let reason = unsupported_expression(&range_probe).expect("range probe must decline");
        assert!(reason.contains("no complement case"), "{reason}");
    }
}
