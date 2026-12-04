//! Profile-optimised engine selection for [`TableauAlgorithm::ProfileOptimised`].
//!
//! [`crate::config::TableauAlgorithm`] selects *how* the reasoner chooses an
//! engine:
//!
//! | `tableau_algorithm` | Engine selection |
//! |---|---|
//! | `Traditional` (default) | Unchanged historical behaviour: the general classification service, plus the automatic OWL 2 EL fast path when `target_profile` is `Auto`/`EL`. |
//! | `Hypertableau` | Unchanged: one-time delegation warning; the real hypertableau engine stays opt-in via `OXIDOWL_HYPER=1`. |
//! | `ProfileOptimised` | [`select`] picks a **specialised profile reasoner** (EL or RL) when the ontology *conforms* to the profile **and** every axiom is covered by that reasoner, with a sound completeness guard and an automatic fallback to the general engine otherwise. |
//!
//! Selection is **orthogonal to `OXIDOWL_HYPER`**: the env var stays the only
//! switch for the hypertableau engine, and it keeps governing the general
//! engine that [`Selection::Fallback`] falls back to.  Nothing in this module
//! reads or writes `OXIDOWL_HYPER`.
//!
//! ## Why two guards (conformance *and* coverage)
//!
//! Profile *conformance* (the [`crate::profiles`] validators) only says the
//! ontology is written in the profile's syntax.  It does **not** say the
//! specialised reasoner translates every axiom: both `ELNormalizer` and
//! `RLAxiom::from_general_axiom` are partial translations, and a silently
//! dropped axiom would make the specialised answer incomplete (e.g. a skipped
//! `EquivalentClasses` loses `A ⊑ B`, a skipped `ObjectPropertyDomain` loses
//! `A ⊑ D`).  [`el_classifiable`] / [`rl_classifiable`] are therefore
//! **default-deny coverage guards**: an axiom kind is served by the
//! specialised engine only when it is either translated by the reasoner or
//! provably irrelevant to the answer the reasoner publishes.  Anything else
//! falls back to the general engine — soundness over speed.
//!
//! ## Consistency
//!
//! The profile reasoners do not decide ontology consistency soundly
//! (`ELReasoner::is_consistent` is a stub that always answers `true`; the RL
//! reasoner has no consistency method at all).  [`admits_trivial_model`] is
//! the sound replacement used by the profile-optimised path: when it accepts
//! an ontology, the **one-element model** below proves consistency without a
//! tableau, so `Ok(true)` is a proof, not a failure-to-find-a-clash.
//!
//! > **Canonical one-element model.**  Interpret the domain as `{e}`, every
//! > named class as `{e}`, every object property as `{(e, e)}`, every
//! > individual as `e`, and every data property as the set of its told
//! > triples (each individual maps to `e`).  The guard's allow-list is
//! > exactly the set of axioms this model satisfies unconditionally:
//! > no `Disjoint*`, no complement, no `owl:Nothing`, no negative or
//! > `DifferentIndividuals` assertion, no `Irreflexive`/`Asymmetric` role
//! > (all of which would be violated by `e` or by the total role), no data
//! > range / functional-data / data-restriction axiom (literals are fixed by
//! > the input and can conflict with a range), and no SWRL rule (unknown
//! > semantics).  Everything else in OWL 2 is refused, and the caller runs
//! > the general consistency tableau instead.

use crate::config::{OWLProfile, ReasoningConfig, TableauAlgorithm};
use crate::ontology::{ClassExpression, ObjectPropertyExpression, Ontology, axioms::Axiom};
use crate::profiles::ProfileValidator;
use crate::profiles::el::ELValidator;
use crate::profiles::rl::RLValidator;
use crate::profiles::rl_reasoner::RLAxiom;

/// A specialised profile reasoner usable by the profile-optimised path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileEngine {
    /// [`crate::profiles::ELReasoner`] — OWL 2 EL completion.
    El,
    /// [`crate::profiles::RLReasoner`] — OWL 2 RL forward-chaining materialisation.
    Rl,
}

impl ProfileEngine {
    /// Engine name reported in [`crate::core::reasoner::statistics::ReasoningStatistics::last_engine`].
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            ProfileEngine::El => "el-profile",
            ProfileEngine::Rl => "rl-profile",
        }
    }

    /// The OWL 2 profile this engine serves.
    #[must_use]
    pub fn profile(self) -> OWLProfile {
        match self {
            ProfileEngine::El => OWLProfile::EL,
            ProfileEngine::Rl => OWLProfile::RL,
        }
    }
}

/// Result of [`select`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    /// `tableau_algorithm` is not `ProfileOptimised`: the caller keeps its
    /// historical engine-selection behaviour untouched.
    NotRequested,
    /// A sound specialised engine applies: classify with `engine`.
    Engine {
        /// The specialised reasoner to run.
        engine: ProfileEngine,
        /// Profile the ontology was validated against.
        profile: OWLProfile,
    },
    /// `ProfileOptimised` was requested but no sound specialised engine
    /// applies: the caller must use the general (traditional / `OXIDOWL_HYPER`)
    /// engine.
    Fallback {
        /// Human-readable reason (logged, never shown as a user-facing error body).
        reason: String,
    },
}

/// Name of the general engine: `hypertableau` when `OXIDOWL_HYPER` opts in,
/// `traditional` otherwise.  The env var remains the only hyper switch.
#[must_use]
pub fn general_engine_name() -> &'static str {
    if crate::core::reasoner::tableau::TableauFactory::hyper_enabled() {
        "hypertableau"
    } else {
        "traditional"
    }
}

/// Choose the engine for a profile-optimised run.
///
/// See the module docs for the selection matrix.  Pure function of
/// `(config, ontology)` — no locks, no caching, no side effects.
#[must_use]
pub fn select(config: &ReasoningConfig, ontology: &Ontology) -> Selection {
    if config.tableau_algorithm != TableauAlgorithm::ProfileOptimised {
        return Selection::NotRequested;
    }

    match config.target_profile {
        // An explicit DL target opts out of the specialised engines exactly
        // like the historical EL fast path does.
        OWLProfile::DL => Selection::Fallback {
            reason: "target profile is OWL 2 DL, so the general engine is required".to_string(),
        },
        // No QL reasoner exists in this codebase: QL ontologies are classified
        // by the general engine (documented residual limitation).
        OWLProfile::QL => Selection::Fallback {
            reason: "target profile is OWL 2 QL and no OWL 2 QL reasoner is implemented; \
                     QL ontologies are classified by the general engine"
                .to_string(),
        },
        OWLProfile::EL => {
            select_el(ontology).unwrap_or_else(|reason| Selection::Fallback { reason })
        }
        OWLProfile::RL => {
            select_rl(ontology).unwrap_or_else(|reason| Selection::Fallback { reason })
        }
        OWLProfile::Auto => {
            // Most specialised first (EL completion is the cheapest engine),
            // then RL; QL has no reasoner, so an ontology that only conforms
            // to QL falls back with an explicit reason.
            if let Ok(selection) = select_el(ontology) {
                return selection;
            }
            if let Ok(selection) = select_rl(ontology) {
                return selection;
            }
            let ql_conforms = crate::profiles::ql::QLValidator::new()
                .validate(ontology)
                .is_ok_and(|r| r.conforms);
            Selection::Fallback {
                reason: if ql_conforms {
                    "ontology conforms to OWL 2 QL only and no OWL 2 QL reasoner is \
                     implemented; the general engine classifies it"
                        .to_string()
                } else {
                    "ontology conforms to neither OWL 2 EL nor OWL 2 RL (or contains axioms \
                     the specialised reasoners do not translate); the general engine \
                     classifies it"
                        .to_string()
                },
            }
        }
    }
}

/// EL candidate: conformance **and** axiom coverage must both hold.
fn select_el(ontology: &Ontology) -> Result<Selection, String> {
    let report = ELValidator::new()
        .validate(ontology)
        .map_err(|err| format!("OWL 2 EL validation failed: {err}"))?;
    if !report.conforms {
        return Err("ontology does not conform to OWL 2 EL".to_string());
    }
    if !el_classifiable(ontology) {
        return Err(
            "ontology is OWL 2 EL-conforming but contains axioms the EL reasoner does not \
             translate (coverage guard)"
                .to_string(),
        );
    }
    Ok(Selection::Engine {
        engine: ProfileEngine::El,
        profile: OWLProfile::EL,
    })
}

/// RL candidate: conformance **and** axiom coverage must both hold.
fn select_rl(ontology: &Ontology) -> Result<Selection, String> {
    let report = RLValidator::new()
        .validate(ontology)
        .map_err(|err| format!("OWL 2 RL validation failed: {err}"))?;
    if !report.conforms {
        return Err("ontology does not conform to OWL 2 RL".to_string());
    }
    if !rl_classifiable(ontology) {
        return Err(
            "ontology is OWL 2 RL-conforming but contains axioms the RL reasoner does not \
             translate (coverage guard)"
                .to_string(),
        );
    }
    Ok(Selection::Engine {
        engine: ProfileEngine::Rl,
        profile: OWLProfile::RL,
    })
}

// ─────────────────────────────────────────────────────────────────────────────
// Coverage guard — OWL 2 EL
// ─────────────────────────────────────────────────────────────────────────────

/// `true` when every axiom of `ontology` is served soundly by
/// [`crate::profiles::ELReasoner`].
///
/// **Default-deny**: only the kinds below are accepted.
///
/// * *Translated* (the normal form consumes them): `SubClassOf`,
///   `EquivalentClasses`, `SubObjectPropertyOf`, `ClassAssertion`,
///   `ObjectPropertyAssertion`, `ObjectPropertyDomain`.
/// * *Provably irrelevant to the class hierarchy the EL reasoner publishes*:
///   declarations, annotation axioms, data-property axioms (a data domain/range
///   can only influence the hierarchy through a data restriction such as
///   `∃dp.T`, which `ELNormalizer` refuses with an error → the EL attempt
///   fails and the caller falls back), `ObjectPropertyRange` (it constrains
///   *successors*, never the subject, and every direction-flipping property
///   characteristic is denied below), ABox identity/negative assertions, and
///   property characteristics that only remove edges (`Irreflexive`,
///   `Asymmetric`) or are inert for subsumption (`Functional`,
///   `InverseFunctional`, `DisjointObjectProperties`).
///
/// *Denied* (each has a concrete named-subsumption or unsatisfiability gap):
/// `DisjointClasses`/`DisjointUnion` (unsatisfiability the EL completion
/// cannot derive), `TransitiveObjectProperty`/`SymmetricObjectProperty`/
/// `ReflexiveObjectProperty`/`InverseObjectProperties`/
/// `EquivalentObjectProperties` (each flips or extends an existential edge in
/// a way the EL completion does not model — e.g. `R ⊑ S` + `Domain(S, D)`
/// derives `A ⊑ D` only through role propagation), property chains
/// (`SubObjectPropertyOf` with a `PropertyChain` sub-property), `HasKey`,
/// SWRL `Rule`, `DatatypeDefinition`, and **every other kind**.
///
/// Additionally no axiom may mention `owl:Nothing`: with disjointness and
/// complement already denied it is the only remaining source of
/// unsatisfiable classes, and refusing it keeps the specialised
/// `unsat` set (empty) equal to the general engine's.
pub fn el_classifiable(ontology: &Ontology) -> bool {
    ontology
        .axioms()
        .iter()
        .all(|axiom| el_kind_covered(axiom) && !axiom_mentions_nothing(axiom))
}

fn el_kind_covered(axiom: &Axiom) -> bool {
    match axiom {
        // Translated by ELNormalizer.
        Axiom::SubClassOf(_) | Axiom::EquivalentClasses(_) => true,
        // A property chain is not translated by ELNormalizer (and would need
        // role-chain reasoning the completion engine does not do).
        Axiom::SubObjectPropertyOf(sub) => !is_chain(sub),
        Axiom::ClassAssertion(_)
        | Axiom::ObjectPropertyAssertion(_)
        | Axiom::ObjectPropertyDomain(_) => true,
        // Neutral for the class hierarchy (see [`el_classifiable`]).
        Axiom::Declaration(_)
        | Axiom::AnnotationAssertion(_)
        | Axiom::SubAnnotationPropertyOf(_)
        | Axiom::AnnotationPropertyDomain(_)
        | Axiom::AnnotationPropertyRange(_)
        | Axiom::DataPropertyAssertion(_)
        | Axiom::SubDataPropertyOf(_)
        | Axiom::EquivalentDataProperties(_)
        | Axiom::DataPropertyDomain(_)
        | Axiom::DataPropertyRange(_)
        | Axiom::ObjectPropertyRange(_)
        | Axiom::SameIndividual(_)
        | Axiom::DifferentIndividuals(_)
        | Axiom::NegativeObjectPropertyAssertion(_)
        | Axiom::NegativeDataPropertyAssertion(_)
        | Axiom::FunctionalObjectProperty(_)
        | Axiom::InverseFunctionalObjectProperty(_)
        | Axiom::DisjointObjectProperties(_)
        | Axiom::AsymmetricObjectProperty(_)
        | Axiom::IrreflexiveObjectProperty(_) => true,
        // Everything else — DisjointClasses, DisjointUnion, transitive /
        // symmetric / reflexive / inverse / equivalent properties, property
        // chains, HasKey, SWRL rules, datatype definitions — is denied.
        _ => false,
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Coverage guard — OWL 2 RL
// ─────────────────────────────────────────────────────────────────────────────

/// `true` when every axiom of `ontology` is served soundly by
/// [`crate::profiles::RLReasoner`].
///
/// **Default-deny**: an axiom is accepted only when it is a declaration /
/// annotation axiom (semantically inert for the answer) **or**
/// [`RLAxiom::from_general_axiom`] translates it — a partial translation is a
/// completeness bug, so `None` means fallback.  Two extra rules close the
/// remaining gaps of the forward-chaining engine:
///
/// * `ReflexiveObjectProperty` is denied: the engine materialises
///   `R(x, x)` only for *told* individuals, so `Reflexive(R)` +
///   `ObjectPropertyRange(R, D)` (or `ObjectHasSelf(R) ⊑ D`) entailed
///   `owl:Thing ⊑ D`, which the general tableau derives and the RL TBox
///   closure does not.
/// * When the ontology has an `ObjectPropertyRange`, `InverseObjectProperties`
///   and `SymmetricObjectProperty` are denied: both flip an edge direction so
///   that a range constraint lands on the *subject* of the edge
///   (`S(x, y) ∧ R(y, x) ∧ range(R, D) ⊨ D(x)`), another named-subsumption
///   gap of the TBox closure.
///
/// As with EL, no axiom may mention `owl:Nothing` (keeps the published `unsat`
/// set empty on both engines).
pub fn rl_classifiable(ontology: &Ontology) -> bool {
    let has_range = ontology
        .axioms()
        .iter()
        .any(|axiom| matches!(axiom, Axiom::ObjectPropertyRange(_)));
    let has_edge_flip = ontology.axioms().iter().any(|axiom| {
        matches!(
            axiom,
            Axiom::InverseObjectProperties(_) | Axiom::SymmetricObjectProperty(_)
        )
    });
    if has_range && has_edge_flip {
        return false;
    }

    ontology
        .axioms()
        .iter()
        .all(|axiom| rl_kind_covered(axiom) && !axiom_mentions_nothing(axiom))
}

fn rl_kind_covered(axiom: &Axiom) -> bool {
    match axiom {
        Axiom::Declaration(_)
        | Axiom::AnnotationAssertion(_)
        | Axiom::SubAnnotationPropertyOf(_)
        | Axiom::AnnotationPropertyDomain(_)
        | Axiom::AnnotationPropertyRange(_) => true,
        // See [`rl_classifiable`].
        Axiom::ReflexiveObjectProperty(_) => false,
        // A property chain is not translated by `from_general_axiom` and the
        // RL TBox closure cannot apply it to the class hierarchy.
        Axiom::SubObjectPropertyOf(sub) if is_chain(sub) => false,
        other => RLAxiom::from_general_axiom(other).is_some(),
    }
}

fn is_chain(sub: &crate::ontology::axioms::SubObjectPropertyOfAxiom) -> bool {
    matches!(sub.sub_property, ObjectPropertyExpression::PropertyChain(_))
}

// ─────────────────────────────────────────────────────────────────────────────
// Sound consistency proof (canonical one-element model)
// ─────────────────────────────────────────────────────────────────────────────

/// `true` when the ontology provably has a model of the shape described in
/// the module docs, i.e. it is **consistent** without running a tableau.
///
/// Used only by the profile-optimised path: `false` means *unknown* (the
/// caller runs the general consistency check), never *inconsistent*.
pub fn admits_trivial_model(ontology: &Ontology) -> bool {
    ontology.axioms().iter().all(trivial_axiom_ok)
}

fn trivial_axiom_ok(axiom: &Axiom) -> bool {
    match axiom {
        Axiom::Declaration(_)
        | Axiom::AnnotationAssertion(_)
        | Axiom::SubAnnotationPropertyOf(_)
        | Axiom::AnnotationPropertyDomain(_)
        | Axiom::AnnotationPropertyRange(_)
        | Axiom::ObjectPropertyAssertion(_)
        | Axiom::DataPropertyAssertion(_)
        | Axiom::SameIndividual(_)
        | Axiom::SubObjectPropertyOf(_)
        | Axiom::EquivalentObjectProperties(_)
        | Axiom::InverseObjectProperties(_)
        | Axiom::TransitiveObjectProperty(_)
        | Axiom::SymmetricObjectProperty(_)
        | Axiom::ReflexiveObjectProperty(_)
        | Axiom::FunctionalObjectProperty(_)
        | Axiom::InverseFunctionalObjectProperty(_)
        | Axiom::SubDataPropertyOf(_)
        | Axiom::EquivalentDataProperties(_)
        | Axiom::DataPropertyDomain(_)
        | Axiom::HasKey(_) => true,
        Axiom::SubClassOf(a) => trivial_expr_ok(&a.subclass) && trivial_expr_ok(&a.superclass),
        Axiom::EquivalentClasses(a) => a.classes.iter().all(trivial_expr_ok),
        Axiom::ClassAssertion(a) => trivial_expr_ok(&a.class),
        Axiom::ObjectPropertyDomain(a) => trivial_expr_ok(&a.domain),
        Axiom::ObjectPropertyRange(a) => trivial_expr_ok(&a.range),
        // Denied: disjointness / complement / bottom / negative or unequal
        // individuals / edge-removing roles / data ranges / SWRL — each would
        // be violated by the one-element model (or is of unknown semantics).
        _ => false,
    }
}

fn trivial_expr_ok(expr: &ClassExpression) -> bool {
    match expr {
        ClassExpression::Class(class) => !class.is_nothing(),
        ClassExpression::ObjectIntersectionOf(operands)
        | ClassExpression::ObjectUnionOf(operands) => operands.iter().all(trivial_expr_ok),
        ClassExpression::ObjectSomeValuesFrom { filler, .. }
        | ClassExpression::ObjectAllValuesFrom { filler, .. } => trivial_expr_ok(filler),
        // Complement and cardinality restrictions are refused: they are the
        // constructs that make the one-element assignment unsolvable without
        // real SAT reasoning (e.g. `A ⊑ ¬B` forces `B = ∅`, `≥2 R.⊤` is
        // violated by the single element).
        ClassExpression::ObjectComplementOf(_)
        | ClassExpression::ObjectMinCardinality { .. }
        | ClassExpression::ObjectMaxCardinality { .. }
        | ClassExpression::ObjectExactCardinality { .. } => false,
        // Nominals, hasValue and hasSelf are satisfied by mapping every
        // individual to the single element `e` (no `DifferentIndividuals` is
        // admitted, so no two individuals are forced apart).
        ClassExpression::ObjectOneOf(_)
        | ClassExpression::ObjectHasValue { .. }
        | ClassExpression::ObjectHasSelf { .. } => true,
        // Data restrictions and complements: a literal is fixed by the input
        // and can conflict with a range; refused conservatively.
        _ => false,
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Shared helpers
// ─────────────────────────────────────────────────────────────────────────────

/// `true` when any class expression carried by `axiom` mentions `owl:Nothing`.
fn axiom_mentions_nothing(axiom: &Axiom) -> bool {
    match axiom {
        Axiom::SubClassOf(a) => {
            expr_mentions_nothing(&a.subclass) || expr_mentions_nothing(&a.superclass)
        }
        Axiom::EquivalentClasses(a) => a.classes.iter().any(expr_mentions_nothing),
        Axiom::ClassAssertion(a) => expr_mentions_nothing(&a.class),
        Axiom::ObjectPropertyDomain(a) => expr_mentions_nothing(&a.domain),
        Axiom::ObjectPropertyRange(a) => expr_mentions_nothing(&a.range),
        _ => false,
    }
}

fn expr_mentions_nothing(expr: &ClassExpression) -> bool {
    match expr {
        ClassExpression::Class(class) => class.is_nothing(),
        ClassExpression::ObjectIntersectionOf(operands)
        | ClassExpression::ObjectUnionOf(operands) => operands.iter().any(expr_mentions_nothing),
        ClassExpression::ObjectComplementOf(inner) => expr_mentions_nothing(inner),
        ClassExpression::ObjectSomeValuesFrom { filler, .. }
        | ClassExpression::ObjectAllValuesFrom { filler, .. } => expr_mentions_nothing(filler),
        ClassExpression::ObjectMinCardinality { filler, .. }
        | ClassExpression::ObjectMaxCardinality { filler, .. }
        | ClassExpression::ObjectExactCardinality { filler, .. } => expr_mentions_nothing(filler),
        _ => false,
    }
}
