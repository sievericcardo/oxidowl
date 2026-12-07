//! DL-safe SWRL forward-chaining materialization.
//!
//! [`SwrlMaterializer`] computes the fixpoint of every [`Axiom::Rule`] in an
//! ontology over its *named-individual* `ABox`, in the same spirit as `HermiT`'s
//! DL-safe rule evaluation: the result is a set of new `ABox` assertion axioms
//! that can be merged into the ontology before classification/realisation.
//!
//! # Semantics
//!
//! 1. **Fact collection** — `ClassAssertion`, `ObjectPropertyAssertion`,
//!    `DataPropertyAssertion`, `SameIndividual` (union-find),
//!    `DifferentIndividuals` and the *negative* object/data property
//!    assertions are indexed, together with every rule ([`Axiom::Rule`])
//!    in the ontology.  Individuals mentioned only by a negative assertion
//!    still join the `ABox` domain (they are named individuals, so e.g.
//!    `owl:Thing(?x)` may bind them).
//! 2. **Cheap asserted closures** — named/named `SubClassOf` and
//!    `EquivalentClasses` give the class-superclass closure;
//!    `SubObjectPropertyOf`, `EquivalentObjectProperties` and
//!    `InverseObjectProperties` give a *signed* object-property superproperty
//!    closure (a property expression is normalised to `(base IRI, polarity)`,
//!    so `inv(P)` is handled without duplicating the fact index);
//!    `SubDataPropertyOf` / `EquivalentDataProperties` give the data-property
//!    closure.  `SubObjectPropertyOf` axioms whose sub-property is an
//!    `ObjectPropertyChain` are collected as **chain rules** used both when a
//!    body atom is itself a chain predicate and when a named body predicate
//!    must see chain-entailed paths.  The closures are asserted-only: no
//!    tableau reasoning is used.
//! 3. **Role characteristics on the fact index** — `SymmetricObjectProperty`,
//!    `TransitiveObjectProperty`, `ObjectPropertyDomain`/`Range` and
//!    `DataPropertyDomain` consequences are applied *inside the fact index*
//!    as facts are inserted (worklist-driven, so rule-derived assertions are
//!    closed too): rules then match against entailed reverse edges,
//!    transitive paths and domain/range class memberships.  These
//!    consequences are a **matching view only** — they are never emitted
//!    into `derived_axioms` (the tableau derives them independently for
//!    entailment queries).
//! 4. **Body matching** — every rule body is matched by sweeping the body
//!    atoms in order until the binding set reaches a fixpoint (bounded by
//!    `MAX_BODY_PASSES`).  An atom whose inputs are not yet bound *defers*
//!    — the binding passes through and the atom is retried on a later
//!    sweep — so a built-in may appear before the atoms that bind its
//!    inputs.  A final strict pass drops every binding on which some atom
//!    never succeeded, so a deferred filter can never be silently ignored.
//!    See [`SwrlMaterializer`] for the per-atom rules and their limits.
//! 5. **Head instantiation** — grounded head atoms become assertion axioms with
//!    fresh axiom ids and empty annotations.  Anonymous individuals are never
//!    bound or emitted (DL-safety, see the limitations below).
//! 6. **Fixpoint** — new facts are deduplicated by [`Axiom::content_key`]
//!    (axiom ids ignored), folded into the indexes (including the role
//!    characteristic closures) and re-matched until no new fact appears or
//!    `max_iterations` rounds have run, so materialization always terminates
//!    (even for cyclic rules such as `A → B`, `B → A`).
//!
//! # Deliberate limitations
//!
//! * **Complex class predicates** (anything but `ClassExpression::Class`)
//!   match an asserted class only by *exact structural equality* — the
//!   asserted closure is deliberately name-only, so e.g. a body atom
//!   `∃R.C(?x)` never fires against a merely asserted `C`-style fact.
//!   Closing this needs tableau-level entailment (or existential witness
//!   generation, which is not DL-safe) and is out of scope for the
//!   asserted-only matcher.
//! * **Cardinality and `DisjointUnion` consequences** are not applied while
//!   matching (they need counting/conflict reasoning).
//! * **Built-in atoms**: deterministic built-ins with an output slot
//!   (argument 0) bind their output — see [`crate::swrl::builtin_output`]
//!   for the exact list and contract — while comparisons and every other
//!   registered built-in stay *filters*: they succeed iff the registered
//!   builtin returns `SWRLValue::Boolean(true)`.  A filter whose inputs are
//!   unbound defers during the sweep and fails the strict pass if the
//!   inputs never bind.  An unknown built-in is a **failing filter** with a
//!   warning (logged once per materialization run) — never an error.
//!   Built-in arguments are converted with [`literal_to_swrl_value`].
//! * **`DataRangeAtom`** is a filter evaluated with
//!   [`DatatypeValidator::literal_satisfies_data_range`]; an unbound variable
//!   cannot be enumerated, so the instance is skipped.
//! * **DL-safety**: only named individuals are ever bound or emitted.
//!   Anonymous individuals are excluded from body matching *and* head
//!   emission — DL-safe rules range over named individuals only (the
//!   HermiT-compatible choice), so an `ABox` fact about an anonymous
//!   individual never fires a rule.  A rule that is not
//!   [`SWRLRule::is_safe`] (a head variable absent from the body — a
//!   built-in atom counts as a body atom, so a variable bound by an
//!   output-mode built-in *is* safe) is skipped entirely with a warning.
//! * `NegativeObjectPropertyAssertion` / `NegativeDataPropertyAssertion`
//!   are **not derivable as heads**: [`SWRLAtom`] is a positive-atom model
//!   (class/property/data/sameAs/differentFrom/built-in/data-range) with no
//!   negative atom variant, so a negative assertion cannot be written as a
//!   rule head at all.  The assertions themselves are indexed (their
//!   individuals join the `ABox` domain; their triples are recorded for
//!   diagnostics) but are never used to *enable* a match: a positive body
//!   atom matches entailed positive facts only, and under a consistent
//!   ontology a recorded negative never changes a positive match.

use crate::Result;
use crate::core::reasoner::datatype_validation::DatatypeValidator;
use crate::ontology::{
    Axiom, Class, ClassExpression, DataPropertyExpression, IRI, Individual, Literal,
    ObjectPropertyExpression, Ontology, SWRLAtom, SWRLDArgument, SWRLIArgument, SWRLRule,
    SWRLRuleAxiom, SWRLVariable,
    axioms::{
        AxiomId, AxiomTrait, ClassAssertionAxiom, DataPropertyAssertionAxiom,
        DifferentIndividualsAxiom, ObjectPropertyAssertionAxiom, SameIndividualAxiom,
    },
};
use crate::swrl::builtin_output::{output_builtin, swrl_value_to_literal, values_equivalent};
use crate::swrl::builtins::{SWRLBuiltInRegistry, SWRLValue};
use log::{debug, warn};
use std::collections::{HashMap, HashSet, VecDeque};

/// Default fixpoint bound used by [`SwrlMaterializer::new`].
const DEFAULT_MAX_ITERATIONS: usize = 1000;

/// Safety cap for the union-find root walk (the structure is acyclic by
/// construction; this only guards against a corrupted parent map).
const UNION_FIND_MAX_STEPS: u32 = 1_000_000;

/// Maximum number of body sweeps per rule instance.  One sweep applies
/// every body atom once; `body.len()` sweeps suffice to propagate bindings
/// along any atom chain, so 64 is a generous safety bound.  Reaching it
/// logs a warning and falls back to the strict pass (sound: the result is
/// merely incomplete).
const MAX_BODY_PASSES: usize = 64;

/// Cap on the number of paths enumerated for one property-chain body atom.
/// Truncation is sound (it only loses candidate bindings); the cap guards
/// against combinatorial blow-up on dense fact bases.
const MAX_CHAIN_PATHS: usize = 10_000;

/// DL-safe SWRL forward-chaining materializer.
///
/// The materializer is stateless: every [`Self::materialize`] call rebuilds
/// the fact indexes from the supplied ontology, so the same instance can be
/// reused across ontologies and repeated runs are idempotent (facts already
/// present are recognised by content key and never re-derived).
#[derive(Debug, Clone)]
pub struct SwrlMaterializer {
    /// Maximum number of fixpoint rounds.  Each round matches every rule
    /// against the facts known at the start of the round and folds the new
    /// facts in at the end; `0` disables materialization entirely.
    pub max_iterations: usize,
}

/// Result of a [`SwrlMaterializer::materialize`] run.
#[derive(Debug, Clone, Default)]
pub struct SwrlMaterialization {
    /// Newly derived `ABox` assertion axioms, in derivation order, with fresh
    /// axiom ids and empty annotations.  Never contains a duplicate of an
    /// axiom already present in the ontology (compared by content key).
    pub derived_axioms: Vec<Axiom>,
    /// Number of fired rule instances — body bindings whose head produced at
    /// least one genuinely new fact.
    pub applications: usize,
    /// Number of productive fixpoint rounds (rounds that derived at least one
    /// new fact).  The final, empty round is not counted.
    pub iterations: usize,
}

impl SwrlMaterializer {
    /// Create a materializer with the default iteration bound (1000).
    #[must_use]
    pub fn new() -> Self {
        Self {
            max_iterations: DEFAULT_MAX_ITERATIONS,
        }
    }

    /// Materialize every `Axiom::Rule` of `ontology` over its `ABox`.
    ///
    /// Returns the derived axioms plus the application/iteration statistics.
    /// The input ontology is never mutated.  Ontologies without rules return
    /// an empty result without building any index.
    pub fn materialize(&self, ontology: &Ontology) -> Result<SwrlMaterialization> {
        let rule_axioms: Vec<&SWRLRuleAxiom> = ontology
            .axioms()
            .iter()
            .filter_map(|axiom| match axiom {
                Axiom::Rule(rule) => Some(rule),
                _ => None,
            })
            .collect();

        if rule_axioms.is_empty() {
            return Ok(SwrlMaterialization::default());
        }

        // DL-safety gate: a rule with a head variable that never occurs in
        // the body cannot be grounded, so it is skipped entirely (HermiT
        // rejects such rules as non-DL-safe).
        let mut rules: Vec<&SWRLRule> = Vec::with_capacity(rule_axioms.len());
        for rule_axiom in &rule_axioms {
            if rule_axiom.rule.is_safe() {
                rules.push(&rule_axiom.rule);
            } else {
                warn!(
                    "unsafe SWRL rule (head variable not bound by the body) skipped: {:?}",
                    rule_axiom.rule
                );
            }
        }

        if rules.is_empty() {
            debug!(
                "SWRL materialization: {} rule(s), all unsafe — nothing to derive",
                rule_axioms.len()
            );
            return Ok(SwrlMaterialization::default());
        }

        let closures = Closures::from_ontology(ontology);
        let mut facts = FactBase::from_ontology(ontology, &closures);
        let mut validator = DatatypeValidator::new();
        validator.register_ontology_datatypes(ontology);
        let registry = SWRLBuiltInRegistry::new();

        // Unknown built-ins are failing filters: warn once per IRI per run
        // instead of once per rule instance and sweep.
        let mut unknown_logged: HashSet<String> = HashSet::new();
        for rule in &rules {
            for atom in &rule.body {
                if let SWRLAtom::BuiltInAtom { predicate, .. } = atom
                    && !registry.is_registered(predicate)
                    && unknown_logged.insert(predicate.to_string())
                {
                    warn!(
                        "unknown SWRL built-in {predicate} — failing filter, \
                         rule instances using it are skipped"
                    );
                }
            }
        }

        let mut derived: Vec<Axiom> = Vec::new();
        let mut applications = 0usize;
        let mut iterations = 0usize;
        let mut next_id = ontology
            .axioms()
            .iter()
            .map(AxiomTrait::axiom_id)
            .max()
            .unwrap_or(0)
            .saturating_add(1);

        while iterations < self.max_iterations {
            let (round_facts, round_applications) = {
                let matcher = Matcher {
                    facts: &facts,
                    closures: &closures,
                    validator: &validator,
                    registry: &registry,
                };
                run_round(&matcher, &rules, &facts, &mut next_id)
            };

            if round_facts.is_empty() {
                break;
            }

            applications += round_applications;
            iterations += 1;
            for axiom in &round_facts {
                facts.insert(axiom, &closures);
            }
            derived.extend(round_facts);
        }

        debug!(
            "SWRL materialization: {} rule(s), {} application(s), {} iteration(s), \
             {} new axiom(s), {} recorded negative assertion(s)",
            rules.len(),
            applications,
            iterations,
            derived.len(),
            facts.negative_assertion_count()
        );

        Ok(SwrlMaterialization {
            derived_axioms: derived,
            applications,
            iterations,
        })
    }
}

impl Default for SwrlMaterializer {
    fn default() -> Self {
        Self::new()
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Bindings
// ─────────────────────────────────────────────────────────────────────────────

/// A value bound to a rule variable while matching a body.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum BoundValue {
    Individual(Individual),
    Literal(Literal),
}

/// Variable → value substitution for one rule instance.
type Bindings = HashMap<SWRLVariable, BoundValue>;

/// Resolve an individual argument to a ground value, if it is ground.
fn ground_iarg(argument: &SWRLIArgument, bindings: &Bindings) -> Option<Individual> {
    match argument {
        SWRLIArgument::Individual(individual) => Some(individual.clone()),
        SWRLIArgument::Variable(variable) => match bindings.get(variable)? {
            BoundValue::Individual(individual) => Some(individual.clone()),
            BoundValue::Literal(_) => None,
        },
    }
}

/// Resolve an individual argument that must denote a **named** individual.
fn ground_named_iarg(argument: &SWRLIArgument, bindings: &Bindings) -> Option<Individual> {
    let individual = ground_iarg(argument, bindings)?;
    individual.is_named().then_some(individual)
}

/// Resolve a data argument to a ground literal, if it is ground.
fn ground_darg(argument: &SWRLDArgument, bindings: &Bindings) -> Option<Literal> {
    match argument {
        SWRLDArgument::Literal(literal) => Some(literal.clone()),
        SWRLDArgument::Variable(variable) => match bindings.get(variable)? {
            BoundValue::Literal(literal) => Some(literal.clone()),
            BoundValue::Individual(_) => None,
        },
    }
}

/// Convert a literal into the [`SWRLValue`] domain expected by the builtins.
///
/// The mapping is datatype-driven so the numeric/string/boolean builtins
/// (`swrlb:lessThan`, `swrlb:stringLength`, …) receive the variant they
/// pattern-match on:
///
/// | literal                                    | `SWRLValue`      |
/// |--------------------------------------------|------------------|
/// | `xsd:integer` (+ derived integer types)    | `Integer`        |
/// | `xsd:float` / `xsd:double`                 | `Float`          |
/// | `xsd:decimal`                              | `Float`          |
/// | `xsd:boolean`                              | `Boolean`        |
/// | `xsd:string`                               | `String`         |
/// | untyped (no datatype, no language tag)     | numeric parse → `Integer`/`Float`, else `String` |
/// | language-tagged / any other datatype       | `Literal` (verbatim) |
///
/// `xsd:decimal` is deliberately widened to `Float` because no registered
/// builtin consumes `SWRLValue::Decimal`; widening keeps decimal comparisons
/// working instead of failing the atom.
fn literal_to_swrl_value(literal: &Literal) -> SWRLValue {
    if literal.language.is_some() {
        return SWRLValue::Literal(literal.clone());
    }
    let datatype = literal
        .datatype
        .as_ref()
        .map(std::string::ToString::to_string);
    let value = literal.value.as_str();

    match datatype.as_deref() {
        Some(dt) if is_integer_datatype(dt) => {
            if let Ok(parsed) = value.parse::<i64>() {
                return SWRLValue::Integer(parsed);
            }
        }
        Some(dt) if is_float_datatype(dt) => {
            if let Ok(parsed) = value.parse::<f64>() {
                return SWRLValue::Float(parsed);
            }
        }
        Some("http://www.w3.org/2001/XMLSchema#boolean") => {
            if let Ok(parsed) = value.parse::<bool>() {
                return SWRLValue::Boolean(parsed);
            }
        }
        Some("http://www.w3.org/2001/XMLSchema#string") => {
            return SWRLValue::String(value.to_string());
        }
        Some(_) => return SWRLValue::Literal(literal.clone()),
        None => {
            // Untyped literal: the functional-syntax parser mints bare
            // numerics (`18`) without a datatype, so honour a numeric form
            // first and fall back to a plain string.
            if let Ok(parsed) = value.parse::<i64>() {
                return SWRLValue::Integer(parsed);
            }
            if value.contains('.')
                && let Ok(parsed) = value.parse::<f64>()
            {
                return SWRLValue::Float(parsed);
            }
            return SWRLValue::String(value.to_string());
        }
    }
    // Datatype claimed numeric but the lexical form is not well-formed:
    // fall through to the verbatim literal so the builtin sees the raw value.
    SWRLValue::Literal(literal.clone())
}

fn is_integer_datatype(datatype: &str) -> bool {
    matches!(
        datatype,
        "http://www.w3.org/2001/XMLSchema#integer"
            | "http://www.w3.org/2001/XMLSchema#int"
            | "http://www.w3.org/2001/XMLSchema#long"
            | "http://www.w3.org/2001/XMLSchema#short"
            | "http://www.w3.org/2001/XMLSchema#byte"
            | "http://www.w3.org/2001/XMLSchema#unsignedInt"
            | "http://www.w3.org/2001/XMLSchema#unsignedLong"
            | "http://www.w3.org/2001/XMLSchema#unsignedShort"
            | "http://www.w3.org/2001/XMLSchema#unsignedByte"
            | "http://www.w3.org/2001/XMLSchema#positiveInteger"
            | "http://www.w3.org/2001/XMLSchema#nonNegativeInteger"
            | "http://www.w3.org/2001/XMLSchema#negativeInteger"
            | "http://www.w3.org/2001/XMLSchema#nonPositiveInteger"
    )
}

fn is_float_datatype(datatype: &str) -> bool {
    matches!(
        datatype,
        "http://www.w3.org/2001/XMLSchema#decimal"
            | "http://www.w3.org/2001/XMLSchema#float"
            | "http://www.w3.org/2001/XMLSchema#double"
    )
}

// ─────────────────────────────────────────────────────────────────────────────
// Union-find over named individuals (sameAs)
// ─────────────────────────────────────────────────────────────────────────────

/// Simple union-find over [`Individual`]s induced by `SameIndividual` axioms.
#[derive(Debug, Default, Clone)]
struct UnionFind {
    parent: HashMap<Individual, Individual>,
}

impl UnionFind {
    /// Representative of `x` (returns `x` itself when it never occurred in a
    /// `SameIndividual` axiom).  `union` only ever links a root under another
    /// root, so the walk is acyclic; `find` therefore needs no `&mut`.
    fn find(&self, x: &Individual) -> Individual {
        let mut current = x.clone();
        for _ in 0..UNION_FIND_MAX_STEPS {
            match self.parent.get(&current) {
                Some(next) if *next != current => current = next.clone(),
                _ => break,
            }
        }
        current
    }

    /// Merge the equivalence classes of `a` and `b`.  The lexicographically
    /// smaller representative wins so the outcome does not depend on argument
    /// order beyond the axiom order itself.
    fn union(&mut self, a: &Individual, b: &Individual) {
        let left = self.find(a);
        let right = self.find(b);
        if left == right {
            return;
        }
        if left.to_string() <= right.to_string() {
            self.parent.insert(right, left);
        } else {
            self.parent.insert(left, right);
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Fact index
// ─────────────────────────────────────────────────────────────────────────────

/// Indexed `ABox` facts of one materialization run.
///
/// The index is a *matching view*: alongside the asserted assertions it
/// carries the consequences of the TBox's role characteristics
/// (symmetric/transitive edges, domain/range class memberships), derived
/// eagerly by [`FactBase::add_edge`] whenever a new edge appears — asserted
/// or produced by a rule head in a later fixpoint round.
#[derive(Debug, Default)]
struct FactBase {
    /// Named class IRI → individuals known to be in that class (asserted
    /// class assertions plus named domain/range consequences).
    class_by_iri: HashMap<IRI, Vec<Individual>>,
    /// Complex class expressions → individuals.  Only matched by exact
    /// structural equality against a complex body predicate; also receives
    /// complex domain/range consequences (entailed memberships).
    class_by_expr: Vec<(ClassExpression, Individual)>,
    /// Normalised object-property edges: base property IRI → `(source, target)`.
    /// An assertion with an inverse property expression has its endpoints
    /// swapped, so every stored edge reads `base(source, target)`.  Holds
    /// asserted edges *and* the symmetric/transitive consequences derived
    /// while matching.
    obj_edges: HashMap<IRI, Vec<(Individual, Individual)>>,
    /// Data-property assertions: base property IRI → `(individual, literal)`.
    data_facts: HashMap<IRI, Vec<(Individual, Literal)>>,
    /// Negative object-property assertions, recorded per base property with
    /// the same endpoint normalisation as positive edges.  Recorded for
    /// diagnostics and future use only: a positive body atom never matches
    /// through them (see the module docs).
    neg_obj_edges: HashMap<IRI, Vec<(Individual, Individual)>>,
    /// Negative data-property assertions (same recording policy as
    /// [`Self::neg_obj_edges`]).
    neg_data_facts: HashMap<IRI, Vec<(Individual, Literal)>>,
    /// Every named individual known to the `ABox` — including individuals
    /// that only occur in negative, `sameAs` or `differentFrom` axioms
    /// (body matching / `owl:Thing`).
    individuals: HashSet<Individual>,
    /// Equivalence classes induced by `SameIndividual`.
    same: UnionFind,
    /// Raw `DifferentIndividuals` pairs; normalised through the union-find at
    /// query time so `a ≡ c`, `c ≠ b` still yields `a ≠ b`.
    different: Vec<(Individual, Individual)>,
    /// Content keys of every fact axiom already present (asserted *or*
    /// previously derived) — the deduplication set.
    known: HashSet<String>,
    /// `SymmetricObjectProperty` expressions `(base, polarity)`.
    symmetric: Vec<(IRI, bool)>,
    /// `TransitiveObjectProperty` expressions `(base, polarity)`.
    transitive: Vec<(IRI, bool)>,
    /// `ObjectPropertyDomain` as `((base, polarity), class)`.
    obj_domain: Vec<((IRI, bool), ClassExpression)>,
    /// `ObjectPropertyRange` as `((base, polarity), class)`.
    obj_range: Vec<((IRI, bool), ClassExpression)>,
    /// `DataPropertyDomain` as `(property, class)` (data properties have no
    /// inverse expression, so no polarity is needed).
    data_domain: Vec<(IRI, ClassExpression)>,
}

impl FactBase {
    /// Index every assertion axiom of `ontology` and collect the role
    /// characteristics used while inserting edges (rules and the class/
    /// property *hierarchy* closures are handled by [`Closures`]).
    fn from_ontology(ontology: &Ontology, closures: &Closures) -> Self {
        let mut base = Self::default();
        for axiom in ontology.axioms() {
            match axiom {
                Axiom::ClassAssertion(_)
                | Axiom::ObjectPropertyAssertion(_)
                | Axiom::DataPropertyAssertion(_)
                | Axiom::SameIndividual(_)
                | Axiom::DifferentIndividuals(_)
                | Axiom::NegativeObjectPropertyAssertion(_)
                | Axiom::NegativeDataPropertyAssertion(_) => base.insert(axiom, closures),
                Axiom::SymmetricObjectProperty(assertion) => {
                    if let Some(node) = normalise_property(&assertion.property) {
                        base.symmetric.push(node);
                    }
                }
                Axiom::TransitiveObjectProperty(assertion) => {
                    if let Some(node) = normalise_property(&assertion.property) {
                        base.transitive.push(node);
                    }
                }
                Axiom::ObjectPropertyDomain(assertion) => {
                    if let Some(node) = normalise_property(&assertion.property) {
                        base.obj_domain.push((node, assertion.domain.clone()));
                    }
                }
                Axiom::ObjectPropertyRange(assertion) => {
                    if let Some(node) = normalise_property(&assertion.property) {
                        base.obj_range.push((node, assertion.range.clone()));
                    }
                }
                Axiom::DataPropertyDomain(assertion) => {
                    let DataPropertyExpression::DataProperty(property) = &assertion.property;
                    base.data_domain
                        .push((property.iri.clone(), assertion.domain.clone()));
                }
                _ => {}
            }
        }
        base
    }

    /// Add one fact axiom to the index (idempotent by content key), then
    /// apply the role characteristics to everything it derives.
    fn insert(&mut self, axiom: &Axiom, closures: &Closures) {
        self.known.insert(axiom.content_key());
        match axiom {
            Axiom::ClassAssertion(assertion) => {
                let Some(individual) = named(&assertion.individual) else {
                    return;
                };
                self.push_class_fact(&assertion.class, individual);
            }
            Axiom::ObjectPropertyAssertion(assertion) => {
                let Some(source) = named(&assertion.source) else {
                    return;
                };
                let Some(target) = named(&assertion.target) else {
                    return;
                };
                if let Some((iri, positive)) = normalise_property(&assertion.property) {
                    // `inv(P)(s, t)` is stored as `P(t, s)`; `positive`
                    // records the assertion's own polarity for the role
                    // characteristic gates below.
                    let (u, v) = if positive {
                        (source, target)
                    } else {
                        (target, source)
                    };
                    self.add_edge(iri, positive, u, v, closures);
                } else {
                    self.individuals.insert(source);
                    self.individuals.insert(target);
                }
            }
            Axiom::DataPropertyAssertion(assertion) => {
                let Some(individual) = named(&assertion.individual) else {
                    return;
                };
                self.individuals.insert(individual.clone());
                let DataPropertyExpression::DataProperty(property) = &assertion.property;
                self.data_facts
                    .entry(property.iri.clone())
                    .or_default()
                    .push((individual.clone(), assertion.value.clone()));
                // `DataPropertyDomain`: `R(x, v) ⇒ D(x)`.
                let domains: Vec<ClassExpression> = self
                    .data_domain
                    .iter()
                    .filter(|(prop, _)| closures.is_data_sub(&property.iri, prop))
                    .map(|(_, class)| class.clone())
                    .collect();
                for class in &domains {
                    self.push_class_fact(class, individual.clone());
                }
            }
            Axiom::SameIndividual(assertion) => {
                let mut members: Vec<Individual> = Vec::new();
                for individual in &assertion.individuals {
                    if let Some(named_individual) = named(individual) {
                        self.individuals.insert(named_individual.clone());
                        members.push(named_individual);
                    }
                }
                if let Some((first, rest)) = members.split_first() {
                    for other in rest {
                        self.same.union(first, other);
                    }
                }
            }
            Axiom::DifferentIndividuals(assertion) => {
                let members: Vec<Individual> =
                    assertion.individuals.iter().filter_map(named).collect();
                for individual in &members {
                    self.individuals.insert(individual.clone());
                }
                for (i, left) in members.iter().enumerate() {
                    for right in members.iter().skip(i + 1) {
                        self.different.push((left.clone(), right.clone()));
                    }
                }
            }
            Axiom::NegativeObjectPropertyAssertion(assertion) => {
                // The individuals join the ABox domain (they are named
                // individuals of the ontology, so `owl:Thing(?x)` may bind
                // them); the negated triple itself never enables a match.
                let Some(source) = named(&assertion.source) else {
                    return;
                };
                let Some(target) = named(&assertion.target) else {
                    return;
                };
                self.individuals.insert(source.clone());
                self.individuals.insert(target.clone());
                if let Some((iri, positive)) = normalise_property(&assertion.property) {
                    let (u, v) = if positive {
                        (source, target)
                    } else {
                        (target, source)
                    };
                    self.neg_obj_edges.entry(iri).or_default().push((u, v));
                }
            }
            Axiom::NegativeDataPropertyAssertion(assertion) => {
                let Some(individual) = named(&assertion.individual) else {
                    return;
                };
                self.individuals.insert(individual.clone());
                let DataPropertyExpression::DataProperty(property) = &assertion.property;
                self.neg_data_facts
                    .entry(property.iri.clone())
                    .or_default()
                    .push((individual, assertion.value.clone()));
            }
            _ => {}
        }
    }

    /// Add one normalised object-property edge and derive every role
    /// characteristic consequence of it, transitively (a worklist: derived
    /// edges are re-processed until nothing new appears).
    ///
    /// * `iri` — the IRI the edge is stored under (edges always read
    ///   `iri(u, v)`);
    /// * `positive` — whether the *assertion's* property expression is
    ///   `iri` (true) or `inv(iri)` (false); it selects which argument of
    ///   the assertion the domain/range applies to and gates the
    ///   characteristic axioms through the property closure;
    /// * `(u, v)` — the stored endpoints.
    fn add_edge(
        &mut self,
        iri: IRI,
        positive: bool,
        u: Individual,
        v: Individual,
        closures: &Closures,
    ) {
        let mut queue: VecDeque<(IRI, bool, Individual, Individual)> = VecDeque::new();
        queue.push_back((iri, positive, u, v));
        while let Some((iri, positive, u, v)) = queue.pop_front() {
            // Idempotence: only genuinely new edges derive consequences,
            // which also bounds the worklist.
            {
                let stored = self.obj_edges.entry(iri.clone()).or_default();
                if stored.contains(&(u.clone(), v.clone())) {
                    continue;
                }
                stored.push((u.clone(), v.clone()));
            }
            self.individuals.insert(u.clone());
            self.individuals.insert(v.clone());

            // The assertion's property expression reads `iri(u, v)` or
            // `inv(iri)(u, v)`; its first/second argument is therefore
            // `(u, v)` when positive and `(v, u)` otherwise.
            let (first, second) = if positive {
                (u.clone(), v.clone())
            } else {
                (v.clone(), u.clone())
            };

            let mut new_edges: Vec<(IRI, Individual, Individual)> = Vec::new();
            let mut new_classes: Vec<(ClassExpression, Individual)> = Vec::new();

            // SymmetricObjectProperty: `expr ⊑ E` and `E(first, second)`
            // give `E(second, first)`.
            for (sym_iri, sym_pos) in &self.symmetric {
                if assertion_reaches(closures, &iri, positive, sym_iri, *sym_pos) {
                    let (s, t) = if *sym_pos {
                        (second.clone(), first.clone())
                    } else {
                        (first.clone(), second.clone())
                    };
                    new_edges.push((sym_iri.clone(), s, t));
                }
            }

            // TransitiveObjectProperty: `expr ⊑ E` gives `E(first, second)`;
            // join it with every stored edge that reads `E`:
            // `E(a, first)` and `E(second, b)` extend it to `E(a, second)`
            // and `E(first, b)`.
            for (trans_iri, trans_pos) in &self.transitive {
                if !assertion_reaches(closures, &iri, positive, trans_iri, *trans_pos) {
                    continue;
                }
                let mut joins: Vec<(Individual, Individual)> = Vec::new();
                for (p0, edges) in &self.obj_edges {
                    if !closures.obj_reaches(p0, trans_iri, *trans_pos) {
                        continue;
                    }
                    for (a, b) in edges {
                        if b == &first {
                            joins.push((a.clone(), second.clone()));
                        }
                        if a == &second {
                            joins.push((first.clone(), b.clone()));
                        }
                    }
                }
                for (join_first, join_second) in joins {
                    let (s, t) = if *trans_pos {
                        (join_first, join_second)
                    } else {
                        (join_second, join_first)
                    };
                    new_edges.push((trans_iri.clone(), s, t));
                }
            }

            // ObjectPropertyDomain / ObjectPropertyRange: `expr ⊑ D` gives
            // `D(first)`; `expr ⊑ R` gives `R(second)`.
            for ((domain_iri, domain_pos), class) in &self.obj_domain {
                if assertion_reaches(closures, &iri, positive, domain_iri, *domain_pos) {
                    new_classes.push((class.clone(), first.clone()));
                }
            }
            for ((range_iri, range_pos), class) in &self.obj_range {
                if assertion_reaches(closures, &iri, positive, range_iri, *range_pos) {
                    new_classes.push((class.clone(), second.clone()));
                }
            }

            for (class, individual) in new_classes {
                self.push_class_fact(&class, individual);
            }
            for (derived_iri, s, t) in new_edges {
                // Derived edges are stored as positive assertions of their
                // own base IRI, so `positive = true` for their turn on the
                // worklist.
                queue.push_back((derived_iri, true, s, t));
            }
        }
    }

    /// Add a (possibly derived) class membership to the matching view.
    /// Named classes go to the named index, complex expressions to the
    /// structural index; duplicates are dropped so repeated derivations
    /// cannot grow the index across fixpoint rounds.
    fn push_class_fact(&mut self, class: &ClassExpression, individual: Individual) {
        match class {
            ClassExpression::Class(named_class) => {
                let members = self
                    .class_by_iri
                    .entry(named_class.iri.clone())
                    .or_default();
                if !members.contains(&individual) {
                    members.push(individual.clone());
                }
            }
            other => {
                if !self
                    .class_by_expr
                    .iter()
                    .any(|(expr, ind)| expr == other && ind == &individual)
                {
                    self.class_by_expr.push((other.clone(), individual.clone()));
                }
            }
        }
        self.individuals.insert(individual);
    }

    /// Number of recorded negative assertions — reported in the run's
    /// debug summary (the triples themselves never enable a match).
    #[must_use]
    fn negative_assertion_count(&self) -> usize {
        self.neg_obj_edges.values().map(Vec::len).sum::<usize>()
            + self.neg_data_facts.values().map(Vec::len).sum::<usize>()
    }

    /// Whether `a` and `b` are known to be the same individual.
    fn equivalent(&self, a: &Individual, b: &Individual) -> bool {
        self.same.find(a) == self.same.find(b)
    }

    /// Whether `a` and `b` are *explicitly* known to be different individuals.
    fn different(&self, a: &Individual, b: &Individual) -> bool {
        let left = self.same.find(a);
        let right = self.same.find(b);
        if left == right {
            return false;
        }
        self.different.iter().any(|(x, y)| {
            let (rx, ry) = (self.same.find(x), self.same.find(y));
            (rx == left && ry == right) || (rx == right && ry == left)
        })
    }

    /// All known members of `x`'s equivalence class, `x` first.
    fn same_as_members(&self, x: &Individual) -> Vec<Individual> {
        let representative = self.same.find(x);
        let mut members = vec![x.clone()];
        for individual in &self.individuals {
            if individual != x && self.same.find(individual) == representative {
                members.push(individual.clone());
            }
        }
        members
    }
}

/// The named form of an individual, or `None` for anonymous individuals
/// (DL-safety: rules only ever range over named individuals).
fn named(individual: &Individual) -> Option<Individual> {
    individual.is_named().then(|| individual.clone())
}

/// Append `individual` unless it is already present (first occurrence wins,
/// so the candidate order stays deterministic).
fn push_unique(out: &mut Vec<Individual>, seen: &mut HashSet<Individual>, individual: Individual) {
    if seen.insert(individual.clone()) {
        out.push(individual);
    }
}

/// Normalise an object-property expression to `(base IRI, positive?)`.
/// Returns `None` for property chains (they are collected separately as
/// [`Closures::chains`]; they can never be a *super*-property).
fn normalise_property(property: &ObjectPropertyExpression) -> Option<(IRI, bool)> {
    match property {
        ObjectPropertyExpression::ObjectProperty(prop) => Some((prop.iri.clone(), true)),
        ObjectPropertyExpression::InverseObjectProperty(prop) => Some((prop.iri.clone(), false)),
        ObjectPropertyExpression::PropertyChain(_) => None,
    }
}

/// Whether the assertion `(base, positive)` is a sub-property of the signed
/// target `(target, target_positive)`.  The signed closure is anchored at
/// the positive base, so an inverse assertion asks the mirrored question
/// (`inv(base) ⊑ E` ⇔ `base ⊑ inv(E)`).
fn assertion_reaches(
    closures: &Closures,
    base: &IRI,
    positive: bool,
    target: &IRI,
    target_positive: bool,
) -> bool {
    if positive {
        closures.obj_reaches(base, target, target_positive)
    } else {
        closures.obj_reaches(base, target, !target_positive)
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Asserted closure indexes
// ─────────────────────────────────────────────────────────────────────────────

/// Cheap, asserted-only super-property/subclass closures.
#[derive(Debug, Default)]
struct Closures {
    /// Named class IRI → every superclass reachable through named/named
    /// `SubClassOf` and `EquivalentClasses` (reflexive + transitive, plus the
    /// implicit `⊑ owl:Thing` edge).
    class_super: HashMap<IRI, HashSet<IRI>>,
    /// Named object property IRI → the signed `(base, positive)` super-property
    /// nodes reachable from it (reflexive + transitive).  A reachable
    /// `(q, false)` node means `p ⊑ inv(q)`.
    obj_super: HashMap<IRI, HashSet<(IRI, bool)>>,
    /// Named data property IRI → super-property IRIs (reflexive + transitive).
    data_super: HashMap<IRI, HashSet<IRI>>,
    /// Property-chain rules from `SubObjectPropertyOf(ObjectPropertyChain(…),
    /// super)`: signed chain elements → the signed super-property node.
    /// Used when a body atom *is* a chain predicate (match its paths) and
    /// when a named body predicate must see chain-entailed paths.
    chains: Vec<(Vec<(IRI, bool)>, (IRI, bool))>,
}

impl Closures {
    fn from_ontology(ontology: &Ontology) -> Self {
        let mut class_edges: HashMap<IRI, HashSet<IRI>> = HashMap::new();
        let mut obj_edges: HashMap<(IRI, bool), HashSet<(IRI, bool)>> = HashMap::new();
        let mut obj_nodes: HashSet<(IRI, bool)> = HashSet::new();
        let mut data_edges: HashMap<IRI, HashSet<IRI>> = HashMap::new();
        let mut chains: Vec<(Vec<(IRI, bool)>, (IRI, bool))> = Vec::new();

        for axiom in ontology.axioms() {
            match axiom {
                Axiom::SubClassOf(axiom) => {
                    if let (ClassExpression::Class(sub), ClassExpression::Class(sup)) =
                        (&axiom.subclass, &axiom.superclass)
                    {
                        class_edges
                            .entry(sub.iri.clone())
                            .or_default()
                            .insert(sup.iri.clone());
                    }
                }
                Axiom::EquivalentClasses(axiom) => {
                    let named: Vec<&Class> = axiom
                        .classes
                        .iter()
                        .filter_map(|expr| match expr {
                            ClassExpression::Class(class) => Some(class),
                            _ => None,
                        })
                        .collect();
                    for left in &named {
                        for right in &named {
                            if left.iri != right.iri {
                                class_edges
                                    .entry(left.iri.clone())
                                    .or_default()
                                    .insert(right.iri.clone());
                            }
                        }
                    }
                }
                Axiom::SubObjectPropertyOf(axiom) => {
                    if let ObjectPropertyExpression::PropertyChain(chain) = &axiom.sub_property {
                        // `p1 ∘ … ∘ pn ⊑ super` — a chain rule used by body
                        // matching (both as a chain predicate and as an
                        // entailment source for the named super-property).
                        let elements: Option<Vec<(IRI, bool)>> =
                            chain.iter().map(normalise_property).collect();
                        if let (Some(elements), Some(super_node)) =
                            (elements, normalise_property(&axiom.super_property))
                            && elements.len() >= 2
                        {
                            chains.push((elements, super_node));
                        }
                    } else if let (Some(sub), Some(sup)) = (
                        normalise_property(&axiom.sub_property),
                        normalise_property(&axiom.super_property),
                    ) {
                        add_obj_sub(&mut obj_edges, &mut obj_nodes, sub, sup);
                    }
                }
                Axiom::EquivalentObjectProperties(axiom) => {
                    let props: Vec<(IRI, bool)> = axiom
                        .properties
                        .iter()
                        .filter_map(normalise_property)
                        .collect();
                    for left in &props {
                        for right in &props {
                            if left != right {
                                add_obj_sub(
                                    &mut obj_edges,
                                    &mut obj_nodes,
                                    left.clone(),
                                    right.clone(),
                                );
                            }
                        }
                    }
                }
                Axiom::InverseObjectProperties(axiom) => {
                    // `p1 ≡ inv(p2)` gives four signed edges:
                    // p1 ⊑ inv(p2), inv(p2) ⊑ p1 and their inverted mirrors.
                    if let (Some(left), Some(right)) = (
                        normalise_property(&axiom.property1),
                        normalise_property(&axiom.property2),
                    ) {
                        let inverse_right = (right.0, !right.1);
                        add_obj_sub(
                            &mut obj_edges,
                            &mut obj_nodes,
                            left.clone(),
                            inverse_right.clone(),
                        );
                        add_obj_sub(&mut obj_edges, &mut obj_nodes, inverse_right, left);
                    }
                }
                Axiom::SubDataPropertyOf(axiom) => {
                    let (
                        DataPropertyExpression::DataProperty(sub),
                        DataPropertyExpression::DataProperty(sup),
                    ) = (&axiom.sub_property, &axiom.super_property);
                    data_edges
                        .entry(sub.iri.clone())
                        .or_default()
                        .insert(sup.iri.clone());
                }
                Axiom::EquivalentDataProperties(axiom) => {
                    let props: Vec<&IRI> = axiom
                        .properties
                        .iter()
                        .map(|expr| match expr {
                            DataPropertyExpression::DataProperty(prop) => &prop.iri,
                        })
                        .collect();
                    for left in &props {
                        for right in &props {
                            if left != right {
                                data_edges
                                    .entry((*left).clone())
                                    .or_default()
                                    .insert((*right).clone());
                            }
                        }
                    }
                }
                Axiom::ObjectPropertyAssertion(axiom) => {
                    if let Some((iri, positive)) = normalise_property(&axiom.property) {
                        // Asserted properties are reflexive super-properties
                        // of themselves, even without any TBox axiom.
                        obj_nodes.insert((iri.clone(), positive));
                        obj_nodes.insert((iri, !positive));
                    }
                }
                _ => {}
            }
        }

        // Implicit `⊑ owl:Thing` for every class seen in a subsumption edge.
        let thing = IRI::owl_thing();
        for supers in class_edges.values_mut() {
            supers.insert(thing.clone());
        }

        Self {
            class_super: transitive_class_closure(class_edges),
            obj_super: transitive_obj_closure(obj_edges, obj_nodes),
            data_super: transitive_data_closure(data_edges),
            chains,
        }
    }

    /// `subclass ⊑ superclass` under the asserted named-class closure.
    fn is_class_sub(&self, subclass: &IRI, superclass: &IRI) -> bool {
        subclass == superclass
            || superclass.is_owl_thing()
            || self
                .class_super
                .get(subclass)
                .is_some_and(|supers| supers.contains(superclass))
    }

    /// `sub ⊑ sup` under the asserted named-data-property closure.
    fn is_data_sub(&self, sub: &IRI, sup: &IRI) -> bool {
        sub == sup || self.data_super.get(sub).is_some_and(|s| s.contains(sup))
    }

    /// Whether the object property `from` is a sub-property of the signed
    /// node `(to, positive)`.
    fn obj_reaches(&self, from: &IRI, to: &IRI, positive: bool) -> bool {
        // Reflexive fallback: an asserted property is a sub-property of
        // itself even when no TBox axiom mentions it.
        if from == to && positive {
            return true;
        }
        self.obj_super
            .get(from)
            .is_some_and(|reach| reach.contains(&(to.clone(), positive)))
    }

    /// Whether the signed super-property node `super_node` (the right-hand
    /// side of a chain rule) is a sub-property of the body atom's predicate
    /// `(base, positive)` — i.e. whether following the chain can satisfy
    /// the atom.
    fn super_reaches(&self, super_node: &(IRI, bool), base: &IRI, positive: bool) -> bool {
        if super_node.1 {
            self.obj_reaches(&super_node.0, base, positive)
        } else {
            self.obj_reaches(&super_node.0, base, !positive)
        }
    }
}

/// `sub ⊑ super`, mirrored as `inv(sub) ⊑ inv(super)` — the signed form of
/// the property-hierarchy edges.
fn add_obj_sub(
    edges: &mut HashMap<(IRI, bool), HashSet<(IRI, bool)>>,
    nodes: &mut HashSet<(IRI, bool)>,
    sub: (IRI, bool),
    sup: (IRI, bool),
) {
    add_obj_edge(edges, nodes, sub.clone(), sup.clone());
    // Mirror of the edge: `inv(sub) ⊑ inv(sup)`.
    add_obj_edge(edges, nodes, (sub.0, !sub.1), (sup.0, !sup.1));
}

fn add_obj_edge(
    edges: &mut HashMap<(IRI, bool), HashSet<(IRI, bool)>>,
    nodes: &mut HashSet<(IRI, bool)>,
    from: (IRI, bool),
    to: (IRI, bool),
) {
    nodes.insert(from.clone());
    nodes.insert(to.clone());
    edges.entry(from).or_default().insert(to);
}

fn transitive_class_closure(edges: HashMap<IRI, HashSet<IRI>>) -> HashMap<IRI, HashSet<IRI>> {
    let mut all: HashSet<IRI> = edges.keys().cloned().collect();
    for supers in edges.values() {
        all.extend(supers.iter().cloned());
    }
    let mut closure: HashMap<IRI, HashSet<IRI>> = HashMap::new();
    for start in &all {
        let mut visited: HashSet<IRI> = HashSet::new();
        let mut queue: VecDeque<IRI> = VecDeque::new();
        visited.insert(start.clone());
        queue.push_back(start.clone());
        while let Some(current) = queue.pop_front() {
            if let Some(supers) = edges.get(&current) {
                for super_class in supers {
                    if visited.insert(super_class.clone()) {
                        queue.push_back(super_class.clone());
                    }
                }
            }
        }
        closure.insert(start.clone(), visited);
    }
    closure
}

fn transitive_data_closure(edges: HashMap<IRI, HashSet<IRI>>) -> HashMap<IRI, HashSet<IRI>> {
    transitive_class_closure(edges)
}

fn transitive_obj_closure(
    edges: HashMap<(IRI, bool), HashSet<(IRI, bool)>>,
    nodes: HashSet<(IRI, bool)>,
) -> HashMap<IRI, HashSet<(IRI, bool)>> {
    let mut all: HashSet<(IRI, bool)> = nodes;
    for (from, tos) in &edges {
        all.insert(from.clone());
        all.extend(tos.iter().cloned());
    }

    let mut reach: HashMap<(IRI, bool), HashSet<(IRI, bool)>> = HashMap::new();
    for start in &all {
        let mut visited: HashSet<(IRI, bool)> = HashSet::new();
        let mut queue: VecDeque<(IRI, bool)> = VecDeque::new();
        visited.insert(start.clone());
        queue.push_back(start.clone());
        while let Some(current) = queue.pop_front() {
            if let Some(nexts) = edges.get(&current) {
                for next in nexts {
                    if visited.insert(next.clone()) {
                        queue.push_back(next.clone());
                    }
                }
            }
        }
        reach.insert(start.clone(), visited);
    }

    // Keep only the entries reachable from a *positive* base property — every
    // stored fact edge is already normalised to a positive base IRI.
    let mut positive: HashMap<IRI, HashSet<(IRI, bool)>> = HashMap::new();
    for (iri, polarity) in &all {
        if *polarity && let Some(reached) = reach.get(&(iri.clone(), true)) {
            positive.insert(iri.clone(), reached.clone());
        }
    }
    positive
}

// ─────────────────────────────────────────────────────────────────────────────
// Body matching
// ─────────────────────────────────────────────────────────────────────────────

/// Read-only matcher bundling the indexes of one materialization run.
struct Matcher<'a> {
    facts: &'a FactBase,
    closures: &'a Closures,
    validator: &'a DatatypeValidator,
    registry: &'a SWRLBuiltInRegistry,
}

/// One fixpoint round: match every rule, instantiate every head, keep the
/// facts that are genuinely new.  Returns `(new facts, fired applications)`.
fn run_round(
    matcher: &Matcher<'_>,
    rules: &[&SWRLRule],
    facts: &FactBase,
    next_id: &mut AxiomId,
) -> (Vec<Axiom>, usize) {
    let mut round_facts: Vec<Axiom> = Vec::new();
    let mut round_keys: HashSet<String> = HashSet::new();
    let mut round_applications = 0usize;

    for rule in rules {
        for bindings in matcher.match_body(rule) {
            let mut produced = false;
            for head_atom in &rule.head {
                let Some(axiom) = instantiate_head(head_atom, &bindings, next_id) else {
                    continue;
                };
                let key = axiom.content_key();
                if facts.known.contains(&key) || round_keys.contains(&key) {
                    continue;
                }
                round_keys.insert(key);
                round_facts.push(axiom);
                produced = true;
            }
            if produced {
                round_applications += 1;
            }
        }
    }

    (round_facts, round_applications)
}

/// Outcome of applying one body atom to one partial binding.
enum AtomOutcome {
    /// The atom holds for (at least) these extended bindings.
    Extended(Vec<Bindings>),
    /// The atom cannot be evaluated yet: one of its inputs is unbound.
    /// The binding passes through unchanged and the atom is retried on a
    /// later sweep; the strict pass turns a persistent defer into a drop.
    Deferred,
    /// The atom evaluated and does not hold for this binding (or can never
    /// hold: unknown built-in, type clash, wrong arity).
    Failed,
}

/// State of an individual argument while matching a body atom.
enum IArgState {
    /// A constant, or a variable already bound to an individual.
    Ground(Individual),
    /// An unbound variable that may be bound by this atom.
    Unbound,
    /// The variable is bound to a literal — an individual atom can never
    /// satisfy it (type clash).
    Clash,
}

fn iarg_state(argument: &SWRLIArgument, bindings: &Bindings) -> IArgState {
    match argument {
        SWRLIArgument::Individual(individual) => IArgState::Ground(individual.clone()),
        SWRLIArgument::Variable(variable) => match bindings.get(variable) {
            None => IArgState::Unbound,
            Some(BoundValue::Individual(individual)) => IArgState::Ground(individual.clone()),
            Some(BoundValue::Literal(_)) => IArgState::Clash,
        },
    }
}

/// A stable, order-insensitive key for a binding (used for deduplication
/// and fixpoint comparison — `Bindings` itself is not `Hash`).
fn binding_key(binding: &Bindings) -> String {
    let mut parts: Vec<String> = binding
        .iter()
        .map(|(variable, value)| format!("{variable:?}={value:?}"))
        .collect();
    parts.sort();
    parts.join("\u{1}")
}

/// Whether two binding sets are equal (order-insensitive).
fn same_bindings(left: &[Bindings], right: &[Bindings]) -> bool {
    let left_keys: HashSet<String> = left.iter().map(binding_key).collect();
    let right_keys: HashSet<String> = right.iter().map(binding_key).collect();
    left_keys == right_keys
}

/// Append a candidate pair unless already present (dedup + deterministic
/// accumulation).
fn push_pair(
    out: &mut Vec<(Individual, Individual)>,
    seen: &mut HashSet<(Individual, Individual)>,
    pair: (Individual, Individual),
) {
    if seen.insert(pair.clone()) {
        out.push(pair);
    }
}

impl Matcher<'_> {
    /// All bindings satisfying `rule.body`.
    ///
    /// The body atoms are applied in order and the whole sequence is swept
    /// again while the binding set changes (bounded by [`MAX_BODY_PASSES`]),
    /// so a built-in may precede the atoms that bind its inputs and a
    /// `sameAs`/`differentFrom` atom may precede the atom that grounds one
    /// side.  An atom that cannot be evaluated yet *defers*: the binding
    /// passes through unchanged and the atom is retried on the next sweep.
    /// If the final sweep still contains deferrals, one strict pass drops
    /// every binding on which some atom never succeeded — a deferred filter
    /// can therefore never be silently ignored (soundness).
    ///
    /// An empty body yields the single empty binding (ground rules fire
    /// unconditionally).
    fn match_body(&self, rule: &SWRLRule) -> Vec<Bindings> {
        if rule.body.is_empty() {
            return vec![Bindings::new()];
        }

        let mut current: Vec<Bindings> = vec![Bindings::new()];
        let mut deferred_last_pass;
        let mut passes = 0usize;
        loop {
            passes += 1;
            let (next, deferred) = self.sweep_pass(&rule.body, &current, false);
            let changed = !same_bindings(&current, &next);
            current = next;
            deferred_last_pass = deferred;
            if !changed {
                break;
            }
            if passes >= MAX_BODY_PASSES {
                warn!(
                    "SWRL body sweep hit the {MAX_BODY_PASSES}-pass bound; \
                     the result may be incomplete"
                );
                deferred_last_pass = true; // still run the strict pass
                break;
            }
        }

        if deferred_last_pass {
            let (strict, _) = self.sweep_pass(&rule.body, &current, true);
            current = strict;
        }
        current
    }

    /// One sweep over `body` — every atom applied once, in order, to the
    /// working set.  Returns the resulting bindings and whether any atom
    /// deferred (could not be evaluated).  In strict mode a deferred atom
    /// drops the binding instead of passing it through.
    fn sweep_pass(
        &self,
        body: &[SWRLAtom],
        input: &[Bindings],
        strict: bool,
    ) -> (Vec<Bindings>, bool) {
        let mut working: Vec<Bindings> = input.to_vec();
        let mut any_deferred = false;
        for atom in body {
            if working.is_empty() {
                break;
            }
            let mut next: Vec<Bindings> = Vec::new();
            let mut seen: HashSet<String> = HashSet::new();
            for bindings in std::mem::take(&mut working) {
                match self.apply_atom(atom, &bindings) {
                    AtomOutcome::Extended(extensions) => {
                        for extension in extensions {
                            if seen.insert(binding_key(&extension)) {
                                next.push(extension);
                            }
                        }
                    }
                    AtomOutcome::Deferred if strict => {}
                    AtomOutcome::Deferred => {
                        any_deferred = true;
                        if seen.insert(binding_key(&bindings)) {
                            next.push(bindings);
                        }
                    }
                    AtomOutcome::Failed => {}
                }
            }
            working = next;
        }
        (working, any_deferred)
    }

    /// Apply one body atom to one partial binding.
    fn apply_atom(&self, atom: &SWRLAtom, bindings: &Bindings) -> AtomOutcome {
        match atom {
            SWRLAtom::ClassAtom {
                predicate,
                argument,
            } => {
                let extensions: Vec<Bindings> = self
                    .class_candidates(predicate)
                    .iter()
                    .filter_map(|candidate| self.try_bind_iarg(argument, candidate, bindings))
                    .collect();
                Self::outcome(extensions)
            }
            SWRLAtom::ObjectPropertyAtom {
                predicate,
                first_argument,
                second_argument,
            } => Self::outcome(self.object_extensions(
                predicate,
                first_argument,
                second_argument,
                bindings,
            )),
            SWRLAtom::DataPropertyAtom {
                predicate,
                first_argument,
                second_argument,
            } => Self::outcome(self.data_extensions(
                predicate,
                first_argument,
                second_argument,
                bindings,
            )),
            SWRLAtom::DataRangeAtom {
                predicate,
                argument,
            } => {
                // Filter atom: a literal constant or a bound variable can be
                // evaluated; an unbound variable defers (a later atom may
                // bind it) and fails the strict pass if it never does.
                let literal = match argument {
                    SWRLDArgument::Literal(literal) => Some(literal),
                    SWRLDArgument::Variable(variable) => match bindings.get(variable) {
                        Some(BoundValue::Literal(literal)) => Some(literal),
                        _ => None,
                    },
                };
                match literal {
                    None => AtomOutcome::Deferred,
                    Some(literal) => {
                        if self
                            .validator
                            .literal_satisfies_data_range(literal, predicate)
                            .unwrap_or(false)
                        {
                            AtomOutcome::Extended(vec![bindings.clone()])
                        } else {
                            AtomOutcome::Failed
                        }
                    }
                }
            }
            SWRLAtom::SameIndividualAtom {
                first_argument,
                second_argument,
            } => self.same_outcome(first_argument, second_argument, bindings),
            SWRLAtom::DifferentIndividualsAtom {
                first_argument,
                second_argument,
            } => self.different_outcome(first_argument, second_argument, bindings),
            SWRLAtom::BuiltInAtom {
                predicate,
                arguments,
            } => self.builtin_outcome(predicate, arguments, bindings),
        }
    }

    /// Collapsed view of a non-empty extension list.
    fn outcome(extensions: Vec<Bindings>) -> AtomOutcome {
        if extensions.is_empty() {
            AtomOutcome::Failed
        } else {
            AtomOutcome::Extended(extensions)
        }
    }

    /// Individuals matching a class atom predicate.
    ///
    /// * named predicate → individuals whose *asserted named* class is the
    ///   predicate itself or a named subclass of it (asserted closure);
    ///   `owl:Thing` matches every individual known to the `ABox`;
    /// * complex predicate → only individuals asserting a *structurally equal*
    ///   complex class expression (documented v1 limitation).
    fn class_candidates(&self, predicate: &ClassExpression) -> Vec<Individual> {
        let mut seen: HashSet<Individual> = HashSet::new();
        let mut candidates: Vec<Individual> = Vec::new();

        match predicate {
            ClassExpression::Class(class) if class.is_thing() => {
                for individual in &self.facts.individuals {
                    push_unique(&mut candidates, &mut seen, individual.clone());
                }
            }
            ClassExpression::Class(class) => {
                for (iri, individuals) in &self.facts.class_by_iri {
                    if self.closures.is_class_sub(iri, &class.iri) {
                        for individual in individuals {
                            push_unique(&mut candidates, &mut seen, individual.clone());
                        }
                    }
                }
            }
            other => {
                for (asserted, individual) in &self.facts.class_by_expr {
                    if asserted == other {
                        push_unique(&mut candidates, &mut seen, individual.clone());
                    }
                }
            }
        }

        // Deterministic order regardless of `HashMap` iteration order.
        candidates.sort_by_key(std::string::ToString::to_string);
        candidates
    }

    /// Bind/verify one individual argument against `value`; `None` means
    /// the argument cannot take `value` (wrong constant, non-equivalent
    /// binding, or a literal-bound variable).
    fn try_bind_iarg(
        &self,
        argument: &SWRLIArgument,
        value: &Individual,
        bindings: &Bindings,
    ) -> Option<Bindings> {
        match argument {
            SWRLIArgument::Individual(constant) => self
                .facts
                .equivalent(constant, value)
                .then(|| bindings.clone()),
            SWRLIArgument::Variable(variable) => match bindings.get(variable) {
                None => {
                    let mut extended = bindings.clone();
                    extended.insert(variable.clone(), BoundValue::Individual(value.clone()));
                    Some(extended)
                }
                Some(BoundValue::Individual(bound)) => self
                    .facts
                    .equivalent(bound, value)
                    .then(|| bindings.clone()),
                // Type clash: an individual atom can never satisfy a
                // literal-bound variable.
                Some(BoundValue::Literal(_)) => None,
            },
        }
    }

    /// Bind/verify one data argument against `value`; `None` means the
    /// argument cannot take `value`.
    fn try_bind_darg(
        &self,
        argument: &SWRLDArgument,
        value: &Literal,
        bindings: &Bindings,
    ) -> Option<Bindings> {
        match argument {
            SWRLDArgument::Literal(constant) => (constant == value).then(|| bindings.clone()),
            SWRLDArgument::Variable(variable) => match bindings.get(variable) {
                None => {
                    let mut extended = bindings.clone();
                    extended.insert(variable.clone(), BoundValue::Literal(value.clone()));
                    Some(extended)
                }
                Some(BoundValue::Literal(bound)) => (bound == value).then(|| bindings.clone()),
                Some(BoundValue::Individual(_)) => None,
            },
        }
    }

    /// Bind an object-property atom over every candidate pair of its
    /// predicate.
    fn object_extensions(
        &self,
        predicate: &ObjectPropertyExpression,
        first: &SWRLIArgument,
        second: &SWRLIArgument,
        bindings: &Bindings,
    ) -> Vec<Bindings> {
        let mut out: Vec<Bindings> = Vec::new();
        for (x, y) in self.object_candidates(predicate) {
            if let Some(after_first) = self.try_bind_iarg(first, &x, bindings)
                && let Some(after_second) = self.try_bind_iarg(second, &y, &after_first)
            {
                out.push(after_second);
            }
        }
        out
    }

    /// Candidate `(x, y)` pairs at which the atom's predicate expression
    /// holds: asserted *and* role-characteristic-derived edges read
    /// through the signed super-property closure, chain paths for chain
    /// predicates, and chain-entailed paths for named predicates whose
    /// chain rules reach them.
    fn object_candidates(
        &self,
        predicate: &ObjectPropertyExpression,
    ) -> Vec<(Individual, Individual)> {
        let mut pairs: Vec<(Individual, Individual)> = Vec::new();
        let mut seen: HashSet<(Individual, Individual)> = HashSet::new();
        match predicate {
            ObjectPropertyExpression::PropertyChain(chain) => {
                let signed: Option<Vec<(IRI, bool)>> =
                    chain.iter().map(normalise_property).collect();
                if let Some(signed) = signed {
                    for pair in self.chain_paths(&signed) {
                        push_pair(&mut pairs, &mut seen, pair);
                    }
                }
            }
            ObjectPropertyExpression::ObjectProperty(property) => {
                self.named_predicate_pairs(&property.iri, true, &mut pairs, &mut seen);
            }
            ObjectPropertyExpression::InverseObjectProperty(property) => {
                self.named_predicate_pairs(&property.iri, false, &mut pairs, &mut seen);
            }
        }
        // Deterministic order regardless of `HashMap` iteration order.
        pairs.sort_by(|left, right| {
            (left.0.to_string(), left.1.to_string())
                .cmp(&(right.0.to_string(), right.1.to_string()))
        });
        pairs
    }

    /// Pairs for a named (or inverse) atom predicate `(base, positive)`.
    ///
    /// * **direct** — a stored edge `p0(s, t)` yields `(s, t)` when
    ///   `p0 ⊑ P` and `(t, s)` when `p0 ⊑ inv(P)`, where `P` is the atom's
    ///   signed predicate expression;
    /// * **chain-entailed** — a chain rule `chain ⊑ super` with
    ///   `super ⊑ P` contributes every path of `chain`.
    fn named_predicate_pairs(
        &self,
        base: &IRI,
        positive: bool,
        out: &mut Vec<(Individual, Individual)>,
        seen: &mut HashSet<(Individual, Individual)>,
    ) {
        let mut bases: Vec<&IRI> = self.facts.obj_edges.keys().collect();
        bases.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        for p0 in bases {
            if self.closures.obj_reaches(p0, base, positive) {
                for (s, t) in &self.facts.obj_edges[p0] {
                    push_pair(out, seen, (s.clone(), t.clone()));
                }
            }
            if self.closures.obj_reaches(p0, base, !positive) {
                for (s, t) in &self.facts.obj_edges[p0] {
                    push_pair(out, seen, (t.clone(), s.clone()));
                }
            }
        }

        for (chain, super_node) in &self.closures.chains {
            if !self.closures.super_reaches(super_node, base, positive) {
                continue;
            }
            for pair in self.chain_paths(chain) {
                push_pair(out, seen, pair);
            }
        }
    }

    /// All `(from, to)` pairs connected by a path following the signed
    /// chain elements.  Each step follows the same signed-closure rule as
    /// a named predicate: a stored `p0(s, t)` steps `s → t` when
    /// `p0 ⊑ element` and `t → s` when `p0 ⊑ inv(element)`.  The joined
    /// path count is capped by [`MAX_CHAIN_PATHS`] (sound: truncation only
    /// loses candidate bindings).  Nested chains are not legal OWL 2 and
    /// yield no paths.
    fn chain_paths(&self, chain: &[(IRI, bool)]) -> Vec<(Individual, Individual)> {
        let mut paths: Vec<(Individual, Individual)> = Vec::new();
        for (index, (base, positive)) in chain.iter().enumerate() {
            let mut steps: Vec<(Individual, Individual)> = Vec::new();
            let mut step_seen: HashSet<(Individual, Individual)> = HashSet::new();
            let mut bases: Vec<&IRI> = self.facts.obj_edges.keys().collect();
            bases.sort_by(|a, b| a.as_str().cmp(b.as_str()));
            for p0 in bases {
                for (s, t) in &self.facts.obj_edges[p0] {
                    if self.closures.obj_reaches(p0, base, *positive) {
                        push_pair(&mut steps, &mut step_seen, (s.clone(), t.clone()));
                    }
                    if self.closures.obj_reaches(p0, base, !positive) {
                        push_pair(&mut steps, &mut step_seen, (t.clone(), s.clone()));
                    }
                }
            }
            if index == 0 {
                paths = steps;
            } else {
                let mut joined: Vec<(Individual, Individual)> = Vec::new();
                let mut join_seen: HashSet<(Individual, Individual)> = HashSet::new();
                'join: for (from, middle) in &paths {
                    for (next, to) in &steps {
                        if middle == next {
                            push_pair(&mut joined, &mut join_seen, (from.clone(), to.clone()));
                            if joined.len() >= MAX_CHAIN_PATHS {
                                break 'join;
                            }
                        }
                    }
                }
                paths = joined;
            }
            if paths.is_empty() {
                break;
            }
        }
        paths
    }

    /// Bind a data-property atom against the data assertion index.
    fn data_extensions(
        &self,
        predicate: &DataPropertyExpression,
        first: &SWRLIArgument,
        second: &SWRLDArgument,
        bindings: &Bindings,
    ) -> Vec<Bindings> {
        let DataPropertyExpression::DataProperty(property) = predicate;
        let mut bases: Vec<&IRI> = self.facts.data_facts.keys().collect();
        bases.sort_by(|a, b| a.as_str().cmp(b.as_str()));

        let mut out: Vec<Bindings> = Vec::new();
        for p0 in bases {
            if !self.closures.is_data_sub(p0, &property.iri) {
                continue;
            }
            for (individual, literal) in &self.facts.data_facts[p0] {
                if let Some(after_first) = self.try_bind_iarg(first, individual, bindings)
                    && let Some(after_second) = self.try_bind_darg(second, literal, &after_first)
                {
                    out.push(after_second);
                }
            }
        }
        out
    }

    /// Match a `sameAs` atom through the union-find.  With one side ground
    /// the other (unbound) variable is bound to every known member of the
    /// equivalence class; with neither side ground the atom defers (a later
    /// atom may ground one side) and a literal-bound variable is a type
    /// clash.
    fn same_outcome(
        &self,
        first: &SWRLIArgument,
        second: &SWRLIArgument,
        bindings: &Bindings,
    ) -> AtomOutcome {
        match (iarg_state(first, bindings), iarg_state(second, bindings)) {
            (IArgState::Clash, _) | (_, IArgState::Clash) => AtomOutcome::Failed,
            (IArgState::Ground(left), IArgState::Ground(right)) => {
                if self.facts.equivalent(&left, &right) {
                    AtomOutcome::Extended(vec![bindings.clone()])
                } else {
                    AtomOutcome::Failed
                }
            }
            (IArgState::Ground(ground), IArgState::Unbound) => {
                self.bind_same_members(second, &ground, bindings)
            }
            (IArgState::Unbound, IArgState::Ground(ground)) => {
                self.bind_same_members(first, &ground, bindings)
            }
            (IArgState::Unbound, IArgState::Unbound) => AtomOutcome::Deferred,
        }
    }

    /// Bind an unbound `sameAs` argument to every member of `ground`'s
    /// equivalence class (always at least `ground` itself).
    fn bind_same_members(
        &self,
        argument: &SWRLIArgument,
        ground: &Individual,
        bindings: &Bindings,
    ) -> AtomOutcome {
        let SWRLIArgument::Variable(variable) = argument else {
            // Unreachable: a constant argument is always `Ground`.
            return AtomOutcome::Failed;
        };
        let extensions = self
            .facts
            .same_as_members(ground)
            .into_iter()
            .map(|member| {
                let mut extended = bindings.clone();
                extended.insert(variable.clone(), BoundValue::Individual(member));
                extended
            })
            .collect();
        Self::outcome(extensions)
    }

    /// Match a `differentFrom` atom.  Both sides ground → the explicit
    /// `DifferentIndividuals` facts (normalised through the union-find);
    /// exactly one side ground → the other variable binds to every named
    /// individual *known to be different* from it — the differentFrom facts
    /// are the sound candidate source (absence of knowledge is not
    /// difference, so the full individual set is never enumerated);
    /// neither side ground → defer.
    fn different_outcome(
        &self,
        first: &SWRLIArgument,
        second: &SWRLIArgument,
        bindings: &Bindings,
    ) -> AtomOutcome {
        match (iarg_state(first, bindings), iarg_state(second, bindings)) {
            (IArgState::Clash, _) | (_, IArgState::Clash) => AtomOutcome::Failed,
            (IArgState::Ground(left), IArgState::Ground(right)) => {
                if self.facts.different(&left, &right) {
                    AtomOutcome::Extended(vec![bindings.clone()])
                } else {
                    AtomOutcome::Failed
                }
            }
            (IArgState::Ground(ground), IArgState::Unbound) => {
                self.bind_different_candidates(second, &ground, bindings)
            }
            (IArgState::Unbound, IArgState::Ground(ground)) => {
                self.bind_different_candidates(first, &ground, bindings)
            }
            (IArgState::Unbound, IArgState::Unbound) => AtomOutcome::Deferred,
        }
    }

    /// Bind an unbound `differentFrom` argument to every named individual
    /// explicitly known to differ from `ground`.
    fn bind_different_candidates(
        &self,
        argument: &SWRLIArgument,
        ground: &Individual,
        bindings: &Bindings,
    ) -> AtomOutcome {
        let SWRLIArgument::Variable(variable) = argument else {
            // Unreachable: a constant argument is always `Ground`.
            return AtomOutcome::Failed;
        };
        let mut candidates: Vec<&Individual> = self.facts.individuals.iter().collect();
        candidates.sort_by_key(|individual| individual.to_string());
        let mut extensions: Vec<Bindings> = Vec::new();
        for candidate in candidates {
            if self.facts.different(ground, candidate) {
                let mut extended = bindings.clone();
                extended.insert(variable.clone(), BoundValue::Individual(candidate.clone()));
                extensions.push(extended);
            }
        }
        Self::outcome(extensions)
    }

    /// Evaluate a built-in atom (see the module documentation and
    /// [`crate::swrl::builtin_output`] for the exact contract).
    ///
    /// * registered + output-first shape with bound inputs → compute the
    ///   value: bind it to the unbound output variable, or check it against
    ///   a ground/bound output argument;
    /// * registered + every argument bound → filter (the registry decides
    ///   for predicates; output-capable built-ins in their legacy
    ///   input-only shape compute a value that has no slot to go to and
    ///   therefore fail, as before);
    /// * registered with unbound inputs → *defer*: the binding passes
    ///   through and the atom is retried by a later sweep; if the inputs
    ///   never bind, the strict pass drops the instance;
    /// * unknown → failing filter (warned once per run by `materialize`).
    fn builtin_outcome(
        &self,
        predicate: &IRI,
        arguments: &[SWRLDArgument],
        bindings: &Bindings,
    ) -> AtomOutcome {
        if !self.registry.is_registered(predicate) {
            debug!("unregistered SWRL built-in {predicate} treated as a failing filter");
            return AtomOutcome::Failed;
        }

        let mut values: Vec<Option<SWRLValue>> = Vec::with_capacity(arguments.len());
        for argument in arguments {
            values.push(match argument {
                SWRLDArgument::Literal(literal) => Some(literal_to_swrl_value(literal)),
                SWRLDArgument::Variable(variable) => match bindings.get(variable) {
                    Some(BoundValue::Individual(individual)) => {
                        Some(SWRLValue::Individual(individual.clone()))
                    }
                    Some(BoundValue::Literal(literal)) => Some(literal_to_swrl_value(literal)),
                    None => None,
                },
            });
        }

        let spec = output_builtin(predicate);

        // Output-first shape: inputs are arguments `1..`; they must all be
        // bound before the value can be computed, but the output slot may
        // be the unbound variable this atom binds.
        if let Some(spec) = spec.filter(|spec| spec.has_output_slot(arguments.len())) {
            if values[1..].iter().any(Option::is_none) {
                return AtomOutcome::Deferred;
            }
            let inputs: Vec<SWRLValue> = values[1..].iter().flatten().cloned().collect();
            let computed = match spec.compute(&inputs) {
                Ok(value) => value,
                Err(error) => {
                    warn!("SWRL built-in {predicate} failed: {error}; skipping rule instance");
                    return AtomOutcome::Failed;
                }
            };
            return match (&arguments[0], values[0].as_ref()) {
                (SWRLDArgument::Variable(variable), None) => {
                    let Some(literal) = swrl_value_to_literal(&computed) else {
                        warn!(
                            "SWRL built-in {predicate} produced a value with no XSD lexical \
                             form; skipping rule instance"
                        );
                        return AtomOutcome::Failed;
                    };
                    let mut extended = bindings.clone();
                    extended.insert(variable.clone(), BoundValue::Literal(literal));
                    AtomOutcome::Extended(vec![extended])
                }
                (_, Some(bound)) => {
                    // Ground output argument: the atom is a check.
                    if values_equivalent(&computed, bound) {
                        AtomOutcome::Extended(vec![bindings.clone()])
                    } else {
                        AtomOutcome::Failed
                    }
                }
                // Unreachable: a literal argument always resolves.
                (_, None) => AtomOutcome::Failed,
            };
        }

        // Any other unbound argument: the atom cannot be evaluated yet.
        if values.iter().any(Option::is_none) {
            return AtomOutcome::Deferred;
        }
        let values: Vec<SWRLValue> = values.into_iter().flatten().collect();

        if let Some(spec) = spec {
            // Legacy input-only shape (no output slot): never binds.
            if spec.is_input_only_shape(arguments.len()) {
                return match spec.compute(&values) {
                    // A computed value with no slot to bind it to: the
                    // atom cannot filter on it — legacy skip behaviour.
                    Ok(_) => AtomOutcome::Failed,
                    Err(error) => {
                        warn!("SWRL built-in {predicate} failed: {error}; skipping rule instance");
                        AtomOutcome::Failed
                    }
                };
            }
            warn!(
                "SWRL built-in {predicate} called with {} arguments; skipping rule instance",
                arguments.len()
            );
            return AtomOutcome::Failed;
        }

        // Pure filter: the registry decides (the Boolean must hold).
        match self.registry.execute(predicate, &values) {
            Ok(SWRLValue::Boolean(true)) => AtomOutcome::Extended(vec![bindings.clone()]),
            Ok(SWRLValue::Boolean(false)) => AtomOutcome::Failed,
            // Value-returning built-in without an output slot: legacy skip.
            Ok(_) => AtomOutcome::Failed,
            Err(error) => {
                warn!("SWRL built-in {predicate} failed: {error}; skipping rule instance");
                AtomOutcome::Failed
            }
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Head instantiation
// ─────────────────────────────────────────────────────────────────────────────

/// Turn one bound head atom into a ground assertion axiom.
///
/// Returns `None` when the atom cannot be grounded (an unbound variable, a
/// literal bound to an individual position, an anonymous individual), when it
/// is a filter rather than an assertion (`DataRangeAtom`, `BuiltInAtom`), or
/// when it carries no information (`SameIndividual(a, a)`).
fn instantiate_head(atom: &SWRLAtom, bindings: &Bindings, next_id: &mut AxiomId) -> Option<Axiom> {
    let id = *next_id;
    let axiom = match atom {
        SWRLAtom::ClassAtom {
            predicate,
            argument,
        } => Axiom::ClassAssertion(ClassAssertionAxiom {
            id,
            individual: ground_named_iarg(argument, bindings)?,
            class: predicate.clone(),
            annotations: Vec::new(),
        }),
        SWRLAtom::ObjectPropertyAtom {
            predicate,
            first_argument,
            second_argument,
        } => {
            // A property chain is not a legal assertion property.
            normalise_property(predicate)?;
            Axiom::ObjectPropertyAssertion(ObjectPropertyAssertionAxiom {
                id,
                source: ground_named_iarg(first_argument, bindings)?,
                target: ground_named_iarg(second_argument, bindings)?,
                property: predicate.clone(),
                annotations: Vec::new(),
            })
        }
        SWRLAtom::DataPropertyAtom {
            predicate,
            first_argument,
            second_argument,
        } => Axiom::DataPropertyAssertion(DataPropertyAssertionAxiom {
            id,
            individual: ground_named_iarg(first_argument, bindings)?,
            property: predicate.clone(),
            value: ground_darg(second_argument, bindings)?,
            annotations: Vec::new(),
        }),
        SWRLAtom::SameIndividualAtom {
            first_argument,
            second_argument,
        } => {
            let mut individuals = vec![
                ground_named_iarg(first_argument, bindings)?,
                ground_named_iarg(second_argument, bindings)?,
            ];
            // `sameAs(a, a)` carries no information; never emit it.
            if individuals[0] == individuals[1] {
                return None;
            }
            individuals.sort_by_key(std::string::ToString::to_string);
            Axiom::SameIndividual(SameIndividualAxiom {
                id,
                individuals,
                annotations: Vec::new(),
            })
        }
        SWRLAtom::DifferentIndividualsAtom {
            first_argument,
            second_argument,
        } => {
            let mut individuals = vec![
                ground_named_iarg(first_argument, bindings)?,
                ground_named_iarg(second_argument, bindings)?,
            ];
            // `differentFrom(a, a)` would assert an inconsistency; the body
            // can never produce it anyway (the union-find rejects it).
            if individuals[0] == individuals[1] {
                return None;
            }
            individuals.sort_by_key(std::string::ToString::to_string);
            Axiom::DifferentIndividuals(DifferentIndividualsAxiom {
                id,
                individuals,
                annotations: Vec::new(),
            })
        }
        // Filters, not assertions.
        SWRLAtom::DataRangeAtom { .. } | SWRLAtom::BuiltInAtom { .. } => return None,
    };
    *next_id += 1;
    Some(axiom)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ontology::{DataProperty, NamedIndividual, ObjectProperty};

    fn class(name: &str) -> ClassExpression {
        ClassExpression::Class(Class::new(IRI::new(name)))
    }

    fn named_ind(name: &str) -> Individual {
        Individual::Named(NamedIndividual {
            iri: IRI::new(name),
        })
    }

    fn var(name: &str) -> SWRLVariable {
        SWRLVariable::new(IRI::new(name))
    }

    fn class_atom(class: ClassExpression, argument: SWRLIArgument) -> SWRLAtom {
        SWRLAtom::ClassAtom {
            predicate: class,
            argument,
        }
    }

    fn xsd(name: &str) -> IRI {
        IRI::new(&format!("http://www.w3.org/2001/XMLSchema#{name}"))
    }

    #[test]
    fn literal_conversion_follows_the_datatype() {
        let integer = Literal::with_datatype("10".to_string(), xsd("integer"));
        assert_eq!(literal_to_swrl_value(&integer), SWRLValue::Integer(10));

        let string = Literal::with_datatype("abc".to_string(), xsd("string"));
        assert_eq!(
            literal_to_swrl_value(&string),
            SWRLValue::String("abc".into())
        );

        // Bare numeric literal as minted by the functional-syntax parser.
        assert_eq!(
            literal_to_swrl_value(&Literal::new("18".to_string())),
            SWRLValue::Integer(18)
        );
        assert_eq!(
            literal_to_swrl_value(&Literal::new("hello".to_string())),
            SWRLValue::String("hello".into())
        );
    }

    #[test]
    fn unsafe_rule_is_skipped_without_panicking() {
        let mut ontology = Ontology::new();
        ontology.add_axiom(Axiom::ClassAssertion(ClassAssertionAxiom {
            id: 1,
            individual: named_ind("http://ex.org/alice"),
            class: class("http://ex.org/Person"),
            annotations: Vec::new(),
        }));
        // Head variable `?y` never occurs in the body → not DL-safe.
        let unsafe_rule = SWRLRule::new(
            vec![class_atom(
                class("http://ex.org/Student"),
                SWRLIArgument::Variable(var("http://ex.org/y")),
            )],
            vec![class_atom(
                class("http://ex.org/Person"),
                SWRLIArgument::Variable(var("http://ex.org/x")),
            )],
        );
        ontology.add_axiom(Axiom::Rule(SWRLRuleAxiom::new(2, unsafe_rule)));

        let result = SwrlMaterializer::new()
            .materialize(&ontology)
            .expect("materialization must not fail");
        assert!(result.derived_axioms.is_empty());
        assert_eq!(result.applications, 0);
        assert_eq!(result.iterations, 0);
    }

    #[test]
    fn class_rule_materializes_to_a_class_assertion() {
        let mut ontology = Ontology::new();
        ontology.add_axiom(Axiom::ClassAssertion(ClassAssertionAxiom {
            id: 1,
            individual: named_ind("http://ex.org/alice"),
            class: class("http://ex.org/Person"),
            annotations: Vec::new(),
        }));
        let rule = SWRLRule::new(
            vec![class_atom(
                class("http://ex.org/Student"),
                SWRLIArgument::Variable(var("http://ex.org/x")),
            )],
            vec![class_atom(
                class("http://ex.org/Person"),
                SWRLIArgument::Variable(var("http://ex.org/x")),
            )],
        );
        ontology.add_axiom(Axiom::Rule(SWRLRuleAxiom::new(2, rule)));

        let result = SwrlMaterializer::new()
            .materialize(&ontology)
            .expect("materialization");
        assert_eq!(result.iterations, 1);
        assert_eq!(result.applications, 1);
        assert_eq!(result.derived_axioms.len(), 1);
        match &result.derived_axioms[0] {
            Axiom::ClassAssertion(assertion) => {
                assert_eq!(assertion.class, class("http://ex.org/Student"));
                assert_eq!(assertion.individual, named_ind("http://ex.org/alice"));
            }
            other => panic!("expected a class assertion, got {other:?}"),
        }

        // A second run over the materialized ontology derives nothing new.
        let mut materialized = ontology;
        for axiom in result.derived_axioms {
            materialized.add_axiom(axiom);
        }
        let second = SwrlMaterializer::new()
            .materialize(&materialized)
            .expect("second materialization");
        assert!(second.derived_axioms.is_empty());
        assert_eq!(second.applications, 0);
    }

    #[test]
    fn object_property_inverse_atom_matches_the_reverse_edge() {
        let mut ontology = Ontology::new();
        let parent = ObjectPropertyExpression::InverseObjectProperty(ObjectProperty {
            iri: IRI::new("http://ex.org/hasParent"),
        });
        ontology.add_axiom(Axiom::ObjectPropertyAssertion(
            ObjectPropertyAssertionAxiom {
                id: 1,
                source: named_ind("http://ex.org/alice"),
                target: named_ind("http://ex.org/bob"),
                property: ObjectPropertyExpression::ObjectProperty(ObjectProperty {
                    iri: IRI::new("http://ex.org/hasParent"),
                }),
                annotations: Vec::new(),
            },
        ));
        // inv(hasParent)(alice, bob) ⇔ hasParent(bob, alice): the rule body
        // must still match the asserted hasParent(alice, bob) edge.
        let rule = SWRLRule::new(
            vec![SWRLAtom::ClassAtom {
                predicate: class("http://ex.org/Child"),
                argument: SWRLIArgument::Variable(var("http://ex.org/y")),
            }],
            vec![SWRLAtom::ObjectPropertyAtom {
                predicate: parent,
                first_argument: SWRLIArgument::Variable(var("http://ex.org/y")),
                second_argument: SWRLIArgument::Variable(var("http://ex.org/x")),
            }],
        );
        ontology.add_axiom(Axiom::Rule(SWRLRuleAxiom::new(2, rule)));

        let result = SwrlMaterializer::new()
            .materialize(&ontology)
            .expect("materialization");
        assert_eq!(result.iterations, 1);
        assert!(
            result
                .derived_axioms
                .iter()
                .any(|axiom| matches!(axiom, Axiom::ClassAssertion(a)
                if a.class == class("http://ex.org/Child")
                    && a.individual == named_ind("http://ex.org/bob")))
        );
    }

    #[test]
    fn data_property_rule_can_use_a_builtin_filter() {
        let mut ontology = Ontology::new();
        let age = DataPropertyExpression::DataProperty(DataProperty {
            iri: IRI::new("http://ex.org/age"),
        });
        let age_atom = |id: AxiomId, individual: Individual, value: Literal| {
            Axiom::DataPropertyAssertion(DataPropertyAssertionAxiom {
                id,
                individual,
                property: age.clone(),
                value,
                annotations: Vec::new(),
            })
        };
        ontology.add_axiom(age_atom(
            1,
            named_ind("http://ex.org/alice"),
            Literal::with_datatype("10".to_string(), xsd("integer")),
        ));
        ontology.add_axiom(age_atom(
            2,
            named_ind("http://ex.org/bob"),
            Literal::with_datatype("20".to_string(), xsd("integer")),
        ));
        let rule = SWRLRule::new(
            vec![class_atom(
                class("http://ex.org/Minor"),
                SWRLIArgument::Variable(var("http://ex.org/x")),
            )],
            vec![
                SWRLAtom::DataPropertyAtom {
                    predicate: age,
                    first_argument: SWRLIArgument::Variable(var("http://ex.org/x")),
                    second_argument: SWRLDArgument::Variable(var("http://ex.org/age")),
                },
                SWRLAtom::BuiltInAtom {
                    predicate: IRI::new("http://www.w3.org/2003/11/swrlb#lessThan"),
                    arguments: vec![
                        SWRLDArgument::Variable(var("http://ex.org/age")),
                        SWRLDArgument::Literal(Literal::new("18".to_string())),
                    ],
                },
            ],
        );
        ontology.add_axiom(Axiom::Rule(SWRLRuleAxiom::new(3, rule)));

        let result = SwrlMaterializer::new()
            .materialize(&ontology)
            .expect("materialization");
        assert_eq!(result.applications, 1, "only alice (age 10) is a minor");
        assert!(
            result
                .derived_axioms
                .iter()
                .any(|axiom| matches!(axiom, Axiom::ClassAssertion(a)
                if a.class == class("http://ex.org/Minor")
                    && a.individual == named_ind("http://ex.org/alice")))
        );
        assert!(!result.derived_axioms.iter().any(|axiom| matches!(
            axiom,
            Axiom::ClassAssertion(a) if a.individual == named_ind("http://ex.org/bob")
        )));
    }

    #[test]
    fn cyclic_rules_terminate_at_the_iteration_bound() {
        let mut ontology = Ontology::new();
        ontology.add_axiom(Axiom::ClassAssertion(ClassAssertionAxiom {
            id: 1,
            individual: named_ind("http://ex.org/alice"),
            class: class("http://ex.org/A"),
            annotations: Vec::new(),
        }));
        for (rule_id, (head, body)) in [
            (10u64, ("http://ex.org/B", "http://ex.org/A")),
            (11u64, ("http://ex.org/A", "http://ex.org/B")),
        ] {
            let rule = SWRLRule::new(
                vec![class_atom(
                    class(head),
                    SWRLIArgument::Variable(var("http://ex.org/x")),
                )],
                vec![class_atom(
                    class(body),
                    SWRLIArgument::Variable(var("http://ex.org/x")),
                )],
            );
            ontology.add_axiom(Axiom::Rule(SWRLRuleAxiom::new(rule_id, rule)));
        }

        let mut materializer = SwrlMaterializer::new();
        materializer.max_iterations = 3;
        let result = materializer
            .materialize(&ontology)
            .expect("cyclic rules must terminate");
        assert!(result.iterations <= 3);
        assert!(result
            .derived_axioms
            .iter()
            .all(|axiom| !matches!(axiom, Axiom::ClassAssertion(a) if a.class == class("http://ex.org/A"))));
    }

    fn obj(name: &str) -> ObjectPropertyExpression {
        ObjectPropertyExpression::ObjectProperty(ObjectProperty {
            iri: IRI::new(name),
        })
    }

    #[test]
    fn closures_collect_property_chain_rules() {
        let mut ontology = Ontology::new();
        ontology.add_axiom(Axiom::SubObjectPropertyOf(
            crate::ontology::axioms::SubObjectPropertyOfAxiom {
                id: 1,
                sub_property: ObjectPropertyExpression::PropertyChain(vec![
                    obj("http://ex.org/p1"),
                    ObjectPropertyExpression::InverseObjectProperty(ObjectProperty {
                        iri: IRI::new("http://ex.org/p2"),
                    }),
                ]),
                super_property: obj("http://ex.org/q"),
                annotations: Vec::new(),
            },
        ));
        // A plain (non-chain) inclusion must stay in the hierarchy closure.
        ontology.add_axiom(Axiom::SubObjectPropertyOf(
            crate::ontology::axioms::SubObjectPropertyOfAxiom {
                id: 2,
                sub_property: obj("http://ex.org/r"),
                super_property: obj("http://ex.org/q"),
                annotations: Vec::new(),
            },
        ));

        let closures = Closures::from_ontology(&ontology);
        assert_eq!(
            closures.chains,
            vec![(
                vec![
                    (IRI::new("http://ex.org/p1"), true),
                    (IRI::new("http://ex.org/p2"), false)
                ],
                (IRI::new("http://ex.org/q"), true)
            )]
        );
        assert!(
            closures.obj_reaches(
                &IRI::new("http://ex.org/r"),
                &IRI::new("http://ex.org/q"),
                true
            ),
            "non-chain inclusions still feed the signed closure"
        );
        assert!(closures.super_reaches(
            &(IRI::new("http://ex.org/q"), true),
            &IRI::new("http://ex.org/q"),
            true
        ));
    }

    #[test]
    fn role_characteristics_derive_edges_and_class_memberships() {
        let alice = named_ind("http://ex.org/alice");
        let bob = named_ind("http://ex.org/bob");
        let carol = named_ind("http://ex.org/carol");

        let mut ontology = Ontology::new();
        ontology.add_axiom(Axiom::SymmetricObjectProperty(
            crate::ontology::axioms::SymmetricObjectPropertyAxiom {
                id: 1,
                property: obj("http://ex.org/neighbour"),
                annotations: Vec::new(),
            },
        ));
        ontology.add_axiom(Axiom::TransitiveObjectProperty(
            crate::ontology::axioms::TransitiveObjectPropertyAxiom {
                id: 2,
                property: obj("http://ex.org/ancestor"),
                annotations: Vec::new(),
            },
        ));
        ontology.add_axiom(Axiom::ObjectPropertyDomain(
            crate::ontology::axioms::ObjectPropertyDomainAxiom {
                id: 3,
                property: obj("http://ex.org/ancestor"),
                domain: class("http://ex.org/Person"),
                annotations: Vec::new(),
            },
        ));
        for (id, source, target) in [(10u64, &alice, &bob), (11, &bob, &carol)] {
            ontology.add_axiom(Axiom::ObjectPropertyAssertion(
                ObjectPropertyAssertionAxiom {
                    id,
                    source: source.clone(),
                    target: target.clone(),
                    property: obj("http://ex.org/ancestor"),
                    annotations: Vec::new(),
                },
            ));
        }
        ontology.add_axiom(Axiom::ObjectPropertyAssertion(
            ObjectPropertyAssertionAxiom {
                id: 12,
                source: alice.clone(),
                target: bob.clone(),
                property: obj("http://ex.org/neighbour"),
                annotations: Vec::new(),
            },
        ));

        let closures = Closures::from_ontology(&ontology);
        let facts = FactBase::from_ontology(&ontology, &closures);

        let neighbour = IRI::new("http://ex.org/neighbour");
        assert!(
            facts.obj_edges[&neighbour].contains(&(bob.clone(), alice.clone())),
            "symmetric reverse edge must be derived: {:?}",
            facts.obj_edges[&neighbour]
        );

        let ancestor = IRI::new("http://ex.org/ancestor");
        assert!(
            facts.obj_edges[&ancestor].contains(&(alice.clone(), carol.clone())),
            "transitive join must be derived: {:?}",
            facts.obj_edges[&ancestor]
        );

        let person = IRI::new("http://ex.org/Person");
        let members = facts.class_by_iri.get(&person).expect("domain class");
        assert!(
            members.contains(&alice) && members.contains(&bob),
            "the domain must type both ancestor sources, got {members:?}"
        );
        assert!(
            !members.contains(&carol),
            "carol never starts an ancestor edge, got {members:?}"
        );
    }

    #[test]
    fn negative_assertions_register_individuals_but_never_positive_edges() {
        let alice = named_ind("http://ex.org/alice");
        let bob = named_ind("http://ex.org/bob");

        let mut ontology = Ontology::new();
        ontology.add_axiom(Axiom::NegativeObjectPropertyAssertion(
            crate::ontology::axioms::NegativeObjectPropertyAssertionAxiom {
                id: 1,
                source: alice.clone(),
                target: bob.clone(),
                property: obj("http://ex.org/spouse"),
                annotations: Vec::new(),
            },
        ));
        let rule = SWRLRule::new(
            vec![class_atom(
                class("http://ex.org/Known"),
                SWRLIArgument::Variable(var("http://ex.org/x")),
            )],
            vec![SWRLAtom::ObjectPropertyAtom {
                predicate: obj("http://ex.org/spouse"),
                first_argument: SWRLIArgument::Variable(var("http://ex.org/x")),
                second_argument: SWRLIArgument::Variable(var("http://ex.org/y")),
            }],
        );
        ontology.add_axiom(Axiom::Rule(SWRLRuleAxiom::new(2, rule)));

        let closures = Closures::from_ontology(&ontology);
        let facts = FactBase::from_ontology(&ontology, &closures);
        assert!(
            facts.individuals.contains(&alice) && facts.individuals.contains(&bob),
            "negative-assertion individuals join the ABox domain"
        );
        assert!(
            facts
                .obj_edges
                .get(&IRI::new("http://ex.org/spouse"))
                .is_none(),
            "a negated triple must never become a positive matching edge"
        );
        assert_eq!(facts.negative_assertion_count(), 1);

        let result = SwrlMaterializer::new()
            .materialize(&ontology)
            .expect("materialization");
        assert!(
            result.derived_axioms.is_empty(),
            "the positive body atom must not match the negated triple"
        );
    }
}
