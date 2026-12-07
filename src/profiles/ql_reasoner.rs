//! OWL 2 QL reasoner: classification and conjunctive-query answering by
//! rewriting into a union of conjunctive queries over the told `ABox`.
//!
//! OWL 2 QL is the profile designed for **polynomial-time conjunctive query
//! answering**: every supported query can be rewritten into a *finite union of
//! conjunctive queries over told assertions* whose answers are exactly the
//! certain (`DL`) answers.  This module implements that pipeline:
//!
//! 1. **Gating** — [`QLReasoner::initialize`] refuses any ontology the
//!    [`QLValidator`] rejects *or* that
//!    [`crate::profiles::selection::ql_classifiable`] does not cover
//!    (default-deny), so the engine only ever runs where its rewrite rules
//!    are complete.  Defence in depth: an axiom shape the index build does
//!    not understand is an error, never a silently dropped axiom.
//! 2. **`TBox` indexing** — axioms are compiled into
//!    * a class-condition closure: for every named class `B`, the family of
//!      antecedent class sets `S` with `S(x) ⇒ B(x)` (subclass /
//!      equivalence / intersection / domain / successor axioms, transitively
//!      closed);
//!    * a **role closure** over `(role IRI, inverted)` nodes — property
//!      inclusions with inverses, closed under duality;
//!    * a **successor closure** — the role closure plus `∃E.⊤ ⊑ ∃E'.⊤`
//!      implications, which force *class* membership but never new property
//!      facts (so the two closures stay separate);
//!    * domain / range / data-domain branch tables precomputed against the
//!      told roles.
//! 3. **Rewriting** ([`QLReasoner::answer`]) — every query atom is replaced
//!    by the union of all ways the ontology can entail it from told class,
//!    property and data assertions; each branch is evaluated as a plain join
//!    over the told `ABox`, and the deduplicated union of the branches is the
//!    answer.  Anything the rewriter cannot cover — a complex class atom, an
//!    equality atom, a budget overrun — is reported as
//!    [`QlQueryOutcome::OutOfFragment`] so the caller can fall back to the
//!    general engine **with a logged reason**; this type never returns a
//!    partial or unsound answer.
//! 4. **Classification** ([`QLReasoner::classify`]) — the named-class
//!    hierarchy, the equivalence classes and the unsatisfiable classes
//!    derived from the same closure, in the shape the profile-optimised path
//!    certifies (`signature ∪ {owl:Thing}` keys, strict named subsumptions).
//!
//! # Supported ontology fragment
//!
//! Exactly the axioms [`crate::profiles::selection::ql_classifiable`]
//! accepts: declarations and annotations; `SubClassOf` with a named /
//! conjunctive-named / `∃E.⊤` subclass and a named / `∃E.⊤` superclass;
//! `EquivalentClasses` and `DisjointClasses` of named classes; property
//! hierarchies (including `ObjectInverseOf`); `ObjectPropertyDomain` /
//! `ObjectPropertyRange`; the data-property counterparts; named class /
//! object / data property assertions.  Everything else — `owl:sameAs`,
//! `DisjointObjectProperties`, property chains, complements, negated
//! assertions — falls back to the general engine.
//!
//! # Supported query fragment
//!
//! Positive conjunctive queries over **class and property assertions**:
//! `ClassAtom` with a named class (including `owl:Thing` / `owl:Nothing`),
//! `ObjectPropertyAtom` (named or `ObjectInverseOf`), `DataPropertyAtom`,
//! `ConcreteIndividualAtom`, `ConcreteLiteralAtom`, plus `distinct`
//! variable pairs.  Complex class expressions, equality/inequality atoms,
//! type constraints and value constraints are declined (fallback).

use crate::core::reasoner::results::ClassificationResult;
use crate::ontology::axioms::AxiomTrait;
use crate::ontology::{
    Axiom, Class, ClassExpression, IRI, Individual, Literal, ObjectPropertyExpression, Ontology,
};
use crate::profiles::ProfileValidator;
use crate::profiles::ql::QLValidator;
use crate::query::advanced::conjunctive::{ConjunctiveQuery, QueryAtom, QueryVariable};
use crate::query::advanced::execution::{BoundValue, QueryBinding};
use crate::{Error, Result};
use std::collections::{BTreeSet, HashMap, HashSet};

/// Total number of derived class conditions (rewrite-size guard).
const MAX_CONDITIONS: usize = 4_096;
/// Size of a single cartesian product while composing conditions.
const MAX_CONDITION_PRODUCT: usize = 65_536;
/// Maximum number of rewritten query branches per query (union-size guard).
const MAX_REWRITE_BRANCHES: usize = 4_096;

/// A role expression as `(object property IRI, inverted)`: `false` is the
/// named role, `true` its `ObjectInverseOf` form.
pub type RoleNode = (String, bool);

/// Outcome of [`QLReasoner::answer`].
#[derive(Debug, Clone)]
pub enum QlQueryOutcome {
    /// The query is inside the supported fragment and was answered by
    /// rewriting (the answer set may legitimately be empty).
    Answered(Vec<QueryBinding>),
    /// The query is outside the supported fragment (or the rewriting budget
    /// was exhausted).  The caller must fall back to the general engine —
    /// this variant is never a partial answer, only a decline with a reason.
    OutOfFragment(String),
}

/// A conjunctive query atom reduced to told-`ABox` matching.
#[derive(Debug, Clone)]
enum ToldAtom {
    /// `class(var)` matched against told class assertions.
    Class { class: String, var: QueryVariable },
    /// `role(subject, object)` matched against told property assertions;
    /// `swap` picks the reversed told pair (inverse / inverted-inclusion
    /// derivations).
    Object {
        role: String,
        subject: QueryVariable,
        object: QueryVariable,
        swap: bool,
    },
    /// `property(subject, literal)` matched against told data assertions.
    Data {
        property: String,
        subject: QueryVariable,
        literal: QueryVariable,
    },
    /// `var = individual` (concrete individual atom).
    ConstantIndividual {
        var: QueryVariable,
        individual: Individual,
    },
    /// `var = literal` (concrete literal atom).
    ConstantLiteral {
        var: QueryVariable,
        literal: Literal,
    },
    /// `var ∈` the told individual universe (`owl:Thing` atom): always true
    /// for a bound variable, an enumeration when unbound.
    AnyIndividual { var: QueryVariable },
}

/// One branch of the rewritten union: `done` atoms are told-evaluable,
/// `pending` atoms are original query atoms not yet expanded.
#[derive(Debug, Clone)]
struct Branch {
    done: Vec<ToldAtom>,
    pending: Vec<QueryAtom>,
    fresh: usize,
}

/// OWL 2 QL reasoner (see the module docs).
#[derive(Debug, Clone, Default)]
pub struct QLReasoner {
    /// Named class universe (signature classes + `owl:Thing`).
    classes: Vec<String>,
    /// `base[B]`: antecedent class sets taken directly from axioms.
    base: HashMap<String, Vec<BTreeSet<String>>>,
    /// `closure[B]`: every antecedent set `S` with `S(x) ⇒ B(x)`.
    closure: HashMap<String, Vec<BTreeSet<String>>>,
    /// Told `DisjointClasses([X, Y])` pairs.
    disjoint: Vec<(String, String)>,
    /// Property-inclusion closure (reflexive), over role nodes.
    role_reach: HashMap<RoleNode, HashSet<RoleNode>>,
    /// Role closure plus `∃E.⊤ ⊑ ∃E'.⊤` implications (reflexive).
    succ_reach: HashMap<RoleNode, HashSet<RoleNode>>,
    /// Data-property inclusion closure (reflexive).
    data_reach: HashMap<String, HashSet<String>>,
    /// Data-property inclusion edges (raw, used for the closure above).
    data_includes: Vec<(String, String)>,
    /// `∃E.⊤ ⊑ B` axioms (subclass-side existentials and object domains).
    forced: Vec<(RoleNode, String)>,
    /// `range(E, B)` axioms.
    ranged: Vec<(RoleNode, String)>,
    /// `S ⇒ ∃E.⊤` axioms (subclass-side `C ⊑ ∃E.⊤`).
    has_successor: Vec<(BTreeSet<String>, RoleNode)>,
    /// `dp ⇒ B` data domains (`dp(x, lit) ⇒ B(x)`).
    data_forced: Vec<(String, String)>,
    // ── precomputed query-branch tables (told roles only) ──
    /// `B →` told roles `P` whose *subject* is forced into `B`.
    domain_subject: HashMap<String, Vec<String>>,
    /// `B →` told roles `P` whose *object* is forced into `B`.
    domain_object: HashMap<String, Vec<String>>,
    /// `B →` told roles `P` whose *object* is ranged into `B`.
    range_object: HashMap<String, Vec<String>>,
    /// `B →` told roles `P` whose *subject* is ranged into `B`.
    range_subject: HashMap<String, Vec<String>>,
    /// `B →` told data properties `dp` whose subject is forced into `B`.
    data_domain: HashMap<String, Vec<String>>,
    // ── told ABox ──
    individuals: Vec<Individual>,
    class_facts: HashMap<String, Vec<Individual>>,
    obj_facts: HashMap<String, Vec<(Individual, Individual)>>,
    data_facts: HashMap<String, Vec<(Individual, Literal)>>,
    /// Set when a derivation budget was exceeded: the reasoner refuses to
    /// answer/classify (the caller falls back) instead of being partial.
    budget_exceeded: bool,
}

impl QLReasoner {
    /// Create an empty reasoner; call [`QLReasoner::initialize`] with the
    /// ontology before classifying or answering.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Gate the ontology (QL validator + coverage guard) and build the
    /// indexes.  `Err` means "this ontology is not for the QL engine" — the
    /// caller logs the reason and uses the general engine.
    pub fn initialize(&mut self, ontology: &Ontology) -> Result<()> {
        *self = Self::default();

        // ── 1. Fragment gate ────────────────────────────────────────────────
        let report = QLValidator::new()
            .validate(ontology)
            .map_err(|err| Error::reasoning(format!("OWL 2 QL validation failed: {err}")))?;
        if !report.conforms {
            let detail = report
                .violations
                .first()
                .map(|v| v.context.clone())
                .unwrap_or_default();
            return Err(Error::reasoning(format!(
                "ontology does not conform to the OWL 2 QL profile ({detail})"
            )));
        }
        if !crate::profiles::selection::ql_classifiable(ontology) {
            return Err(Error::reasoning(
                "ontology is OWL 2 QL-conforming but uses axioms the QL reasoner does not \
                 model (coverage guard)",
            ));
        }

        // ── 2. Signature universe ──────────────────────────────────────────
        let signature = ontology.signature()?;
        let thing = IRI::owl_thing().to_string();
        let mut classes: Vec<String> = signature
            .classes
            .iter()
            .map(|c| c.iri.to_string())
            .collect();
        classes.sort();
        classes.dedup();
        if !classes.contains(&thing) {
            classes.push(thing.clone());
        }
        self.classes = classes;
        let mut individuals = signature.individuals.clone();
        individuals.sort_by_key(std::string::ToString::to_string);
        individuals.dedup();
        self.individuals = individuals;

        // ── 3. Axiom pass: raw structures + told ABox ──────────────────────
        let mut inclusion_edges: Vec<(RoleNode, RoleNode)> = Vec::new();
        let mut successor_edges: Vec<(RoleNode, RoleNode)> = Vec::new();
        let mut role_nodes: HashSet<RoleNode> = HashSet::new();
        let mut data_nodes: HashSet<String> = HashSet::new();

        for axiom in ontology.axioms() {
            match axiom {
                Axiom::SubClassOf(ax) => match (&ax.subclass, &ax.superclass) {
                    // `∃E.⊤ ⊑ B` — an E-successor forces membership in B.
                    (
                        ClassExpression::ObjectSomeValuesFrom { property, filler },
                        ClassExpression::Class(super_cls),
                    ) if thing_expr(filler) => {
                        let node = role_node(property)?;
                        role_nodes.insert(node.clone());
                        self.forced.push((node, super_cls.iri.to_string()));
                    }
                    // `X ⊑ ∃E.⊤` — X-membership forces an E-successor.
                    (subclass, ClassExpression::ObjectSomeValuesFrom { property, filler })
                        if thing_expr(filler) =>
                    {
                        let node = role_node(property)?;
                        let antecedent = antecedent_set(subclass)?;
                        role_nodes.insert(node.clone());
                        self.has_successor.push((antecedent, node));
                    }
                    // `∃E.⊤ ⊑ ∃E'.⊤` — successor implication (never a new
                    // property fact), the only remaining existential shape.
                    (
                        ClassExpression::ObjectSomeValuesFrom { property, filler },
                        ClassExpression::ObjectSomeValuesFrom {
                            property: super_property,
                            filler: super_filler,
                        },
                    ) if thing_expr(filler) && thing_expr(super_filler) => {
                        let from = role_node(property)?;
                        let to = role_node(super_property)?;
                        role_nodes.insert(from.clone());
                        role_nodes.insert(to.clone());
                        successor_edges.push((from, to));
                    }
                    // `X ⊑ B` (both sides named / conjunctive-named).
                    (subclass, ClassExpression::Class(super_cls)) => {
                        let antecedent = antecedent_set(subclass)?;
                        self.push_base(&super_cls.iri.to_string(), antecedent);
                    }
                    _ => {
                        return Err(Error::reasoning(format!(
                            "unsupported SubClassOf shape in the OWL 2 QL index: {ax:?}"
                        )));
                    }
                },
                Axiom::EquivalentClasses(ax) => {
                    for lhs in &ax.classes {
                        let ClassExpression::Class(lhs_cls) = lhs else {
                            return Err(Error::reasoning(
                                "non-named class in EquivalentClasses in the OWL 2 QL index",
                            ));
                        };
                        for rhs in &ax.classes {
                            let ClassExpression::Class(rhs_cls) = rhs else {
                                return Err(Error::reasoning(
                                    "non-named class in EquivalentClasses in the OWL 2 QL index",
                                ));
                            };
                            if lhs_cls.iri != rhs_cls.iri {
                                self.push_base(
                                    &rhs_cls.iri.to_string(),
                                    BTreeSet::from([lhs_cls.iri.to_string()]),
                                );
                            }
                        }
                    }
                }
                Axiom::DisjointClasses(ax) => {
                    for lhs in &ax.classes {
                        for rhs in &ax.classes {
                            let (ClassExpression::Class(lhs_cls), ClassExpression::Class(rhs_cls)) =
                                (lhs, rhs)
                            else {
                                return Err(Error::reasoning(
                                    "non-named class in DisjointClasses in the OWL 2 QL index",
                                ));
                            };
                            if lhs_cls.iri.as_str() < rhs_cls.iri.as_str() {
                                self.disjoint
                                    .push((lhs_cls.iri.to_string(), rhs_cls.iri.to_string()));
                            }
                        }
                    }
                }
                Axiom::SubObjectPropertyOf(ax) => {
                    let from = role_node(&ax.sub_property)?;
                    let to = role_node(&ax.super_property)?;
                    role_nodes.insert(from.clone());
                    role_nodes.insert(to.clone());
                    // The dual edge is the same inclusion with both sides
                    // flipped (`P ⊑ Q ⟺ P⁻ ⊑ Q⁻`), so role closures are
                    // closed under duality.
                    inclusion_edges.push((from.clone(), to.clone()));
                    inclusion_edges.push((flip(&from), flip(&to)));
                }
                Axiom::EquivalentObjectProperties(ax) => {
                    for lhs in &ax.properties {
                        for rhs in &ax.properties {
                            let (from, to) = (role_node(lhs)?, role_node(rhs)?);
                            if from == to {
                                continue;
                            }
                            role_nodes.insert(from.clone());
                            role_nodes.insert(to.clone());
                            inclusion_edges.push((from.clone(), to.clone()));
                            inclusion_edges.push((flip(&from), flip(&to)));
                        }
                    }
                }
                Axiom::ObjectPropertyDomain(ax) => {
                    let node = role_node(&ax.property)?;
                    role_nodes.insert(node.clone());
                    match &ax.domain {
                        ClassExpression::Class(cls) => {
                            self.forced.push((node, cls.iri.to_string()));
                        }
                        other => {
                            return Err(Error::reasoning(format!(
                                "non-named object property domain in the OWL 2 QL index: {other:?}"
                            )));
                        }
                    }
                }
                Axiom::ObjectPropertyRange(ax) => {
                    let node = role_node(&ax.property)?;
                    role_nodes.insert(node.clone());
                    match &ax.range {
                        ClassExpression::Class(cls) => {
                            self.ranged.push((node, cls.iri.to_string()));
                        }
                        other => {
                            return Err(Error::reasoning(format!(
                                "non-named object property range in the OWL 2 QL index: {other:?}"
                            )));
                        }
                    }
                }
                Axiom::SubDataPropertyOf(ax) => {
                    data_nodes.insert(ax.sub_property.to_string());
                    data_nodes.insert(ax.super_property.to_string());
                    self.data_includes
                        .push((ax.sub_property.to_string(), ax.super_property.to_string()));
                }
                Axiom::EquivalentDataProperties(ax) => {
                    for lhs in &ax.properties {
                        for rhs in &ax.properties {
                            data_nodes.insert(lhs.to_string());
                            data_nodes.insert(rhs.to_string());
                            if lhs != rhs {
                                self.data_includes.push((lhs.to_string(), rhs.to_string()));
                            }
                        }
                    }
                }
                Axiom::DataPropertyDomain(ax) => {
                    data_nodes.insert(ax.property.to_string());
                    match &ax.domain {
                        ClassExpression::Class(cls) => {
                            self.data_forced
                                .push((ax.property.to_string(), cls.iri.to_string()));
                        }
                        other => {
                            return Err(Error::reasoning(format!(
                                "non-named data property domain in the OWL 2 QL index: {other:?}"
                            )));
                        }
                    }
                }
                Axiom::DisjointDataProperties(_) | Axiom::DataPropertyRange(_) => {
                    // Positive class/property answers are unaffected: a data
                    // range only constrains literals (a literal clash is
                    // caught by the consistency gate, not here).
                }
                Axiom::ClassAssertion(ax) => match &ax.class {
                    ClassExpression::Class(cls) => {
                        self.class_facts
                            .entry(cls.iri.to_string())
                            .or_default()
                            .push(ax.individual.clone());
                    }
                    other => {
                        return Err(Error::reasoning(format!(
                            "non-named class assertion in the OWL 2 QL index: {other:?}"
                        )));
                    }
                },
                Axiom::ObjectPropertyAssertion(ax) => {
                    let role = assertion_role(&ax.property)?;
                    role_nodes.insert((role.clone(), false));
                    role_nodes.insert((role.clone(), true));
                    let (source, target) = match &ax.property {
                        // `inverse(P)(source, target)` is told as
                        // `P(target, source)`: store it forward.
                        ObjectPropertyExpression::InverseObjectProperty(_) => {
                            (ax.target.clone(), ax.source.clone())
                        }
                        _ => (ax.source.clone(), ax.target.clone()),
                    };
                    self.obj_facts
                        .entry(role)
                        .or_default()
                        .push((source, target));
                }
                Axiom::DataPropertyAssertion(ax) => {
                    data_nodes.insert(ax.property.to_string());
                    self.data_facts
                        .entry(ax.property.to_string())
                        .or_default()
                        .push((ax.individual.clone(), ax.value.clone()));
                }
                Axiom::Declaration(_)
                | Axiom::AnnotationAssertion(_)
                | Axiom::SubAnnotationPropertyOf(_)
                | Axiom::AnnotationPropertyDomain(_)
                | Axiom::AnnotationPropertyRange(_) => {}
                other => {
                    return Err(Error::reasoning(format!(
                        "axiom not covered by the OWL 2 QL reasoner: {:?}",
                        other.axiom_type()
                    )));
                }
            }
        }

        // Told roles without any axiom must still resolve reflexively.
        for told in self.obj_facts.keys() {
            role_nodes.insert((told.clone(), false));
            role_nodes.insert((told.clone(), true));
        }
        for (node, _) in &self.forced {
            role_nodes.insert(node.clone());
        }
        for (node, _) in &self.ranged {
            role_nodes.insert(node.clone());
        }
        for (_, node) in &self.has_successor {
            role_nodes.insert(node.clone());
        }

        // ── 4. Closures ────────────────────────────────────────────────────
        let mut role_edges = inclusion_edges.clone();
        role_edges.extend(successor_edges.iter().map(|(a, b)| (a.clone(), b.clone())));
        self.role_reach = reachability(&role_nodes, &inclusion_edges);
        self.succ_reach = reachability(&role_nodes, &role_edges);
        data_nodes.extend(self.data_facts.keys().cloned());
        let data_edges = std::mem::take(&mut self.data_includes);
        self.data_reach = reachability(&data_nodes, &data_edges);

        // ── 5. `S ⇒ ∃E.⊤` with `∃E'.⊤ ⊑ B` ⇒ `S ⇒ B` ──────────────────────
        let has_successor = std::mem::take(&mut self.has_successor);
        let forced = self.forced.clone();
        for (antecedent, node) in &has_successor {
            for (forced_node, consequent) in &forced {
                if self.succ_reachable(node, forced_node) {
                    self.push_base(consequent, antecedent.clone());
                }
            }
        }

        // ── 6. Reflexive seeds + `D ⊑ owl:Thing` ───────────────────────────
        for class in self.classes.clone() {
            self.push_base(&class.clone(), BTreeSet::from([class.clone()]));
            self.push_base(&thing, BTreeSet::from([class]));
        }

        // ── 7. Condition fixpoint ──────────────────────────────────────────
        self.close_conditions();

        // ── 8. Query branch tables (told roles only) ───────────────────────
        let told_roles: Vec<String> = self.obj_facts.keys().cloned().collect();
        let told_data: Vec<String> = self.data_facts.keys().cloned().collect();
        for (node, consequent) in &self.forced {
            let subject: Vec<String> = told_roles
                .iter()
                .filter(|told| self.succ_reachable(&told_node(told), node))
                .cloned()
                .collect();
            let object: Vec<String> = told_roles
                .iter()
                .filter(|told| self.role_reachable(&told_node(told), &flip(node)))
                .cloned()
                .collect();
            self.domain_subject
                .entry(consequent.clone())
                .or_default()
                .extend(subject);
            self.domain_object
                .entry(consequent.clone())
                .or_default()
                .extend(object);
        }
        for (node, consequent) in &self.ranged {
            let object: Vec<String> = told_roles
                .iter()
                .filter(|told| self.role_reachable(&told_node(told), node))
                .cloned()
                .collect();
            let subject: Vec<String> = told_roles
                .iter()
                .filter(|told| self.role_reachable(&told_node(told), &flip(node)))
                .cloned()
                .collect();
            self.range_object
                .entry(consequent.clone())
                .or_default()
                .extend(object);
            self.range_subject
                .entry(consequent.clone())
                .or_default()
                .extend(subject);
        }
        for (property, consequent) in &self.data_forced {
            let subjects: Vec<String> = told_data
                .iter()
                .filter(|told| self.data_reachable(told, property))
                .cloned()
                .collect();
            self.data_domain
                .entry(consequent.clone())
                .or_default()
                .extend(subjects);
        }

        Ok(())
    }

    /// Classify the ontology: named-class hierarchy, equivalence classes and
    /// unsatisfiable classes, in the shape the profile path certifies.
    pub fn classify(&self) -> Result<ClassificationResult> {
        if self.budget_exceeded {
            return Err(Error::reasoning(
                "OWL 2 QL classification budget exceeded; falling back to the general engine",
            ));
        }
        let nothing = IRI::owl_nothing().to_string();
        let thing = IRI::owl_thing().to_string();

        let mut hierarchy: HashMap<ClassExpression, HashSet<ClassExpression>> = HashMap::new();
        let mut unsat: HashSet<ClassExpression> = HashSet::new();
        for class in &self.classes {
            let expr = ClassExpression::Class(Class::new(IRI::new(class.as_str())));
            let mut supers: HashSet<ClassExpression> = HashSet::new();
            for (super_iri, conditions) in &self.closure {
                if super_iri == &thing {
                    // `C ⊑ owl:Thing` is trivial: the general classification
                    // does not publish it either, and parity is asserted.
                    continue;
                }
                // Reflexive `D ⊑ D` entries ARE published: the shared
                // completeness guard checks the told-subsumption closure
                // against the raw hierarchy (an equivalence cycle closes
                // onto itself), and the profile finaliser drops them again
                // for the published shape.
                if conditions
                    .iter()
                    .any(|cond| cond.len() == 1 && cond.contains(class))
                {
                    supers.insert(ClassExpression::Class(Class::new(IRI::new(
                        super_iri.as_str(),
                    ))));
                }
            }
            if self.unsat_class(class) {
                unsat.insert(expr.clone());
                supers.insert(ClassExpression::Class(Class::new(IRI::new(
                    nothing.as_str(),
                ))));
            }
            hierarchy.insert(expr, supers);
        }

        Ok(ClassificationResult {
            hierarchy,
            ontology_iri: None,
            object_properties: Vec::new(),
            data_properties: Vec::new(),
            subsumees: HashMap::new(),
            equivalents: HashMap::new(),
            unsat,
            counters: Default::default(),
        })
    }

    /// Answer `query` by QL rewriting (see the module docs).  The result is
    /// either a complete answer set or an explicit decline — never a partial
    /// or unsound answer.
    pub fn answer(&self, query: &ConjunctiveQuery) -> QlQueryOutcome {
        if self.budget_exceeded {
            return QlQueryOutcome::OutOfFragment(
                "the OWL 2 QL index budget was exceeded for this ontology".to_string(),
            );
        }
        if let Err(reason) = Self::query_supported(query) {
            return QlQueryOutcome::OutOfFragment(reason);
        }
        let branches = match self.rewrite(query) {
            Ok(branches) => branches,
            Err(reason) => return QlQueryOutcome::OutOfFragment(reason),
        };

        let mut seen: HashSet<String> = HashSet::new();
        let mut answer: Vec<QueryBinding> = Vec::new();
        for branch in branches {
            for binding in self.eval_branch(&branch) {
                let mut projected = QueryBinding::new();
                let mut key = String::new();
                let mut complete = true;
                for var in &query.answer_variables {
                    match binding.get(var) {
                        Some(value) => {
                            projected
                                .variable_bindings
                                .insert(var.clone(), value.clone());
                            key.push_str(&var.name);
                            key.push('\u{1}');
                            key.push_str(&format!("{value:?}"));
                            key.push('\u{2}');
                        }
                        None => {
                            complete = false;
                            break;
                        }
                    }
                }
                if !complete || !Self::distinct_ok(&binding, query) {
                    continue;
                }
                if seen.insert(key) {
                    answer.push(projected);
                }
            }
        }
        QlQueryOutcome::Answered(answer)
    }

    /// Static fragment check for a conjunctive query: `Ok(())` means the
    /// query is answerable by rewriting, `Err(reason)` names the construct
    /// that forces a fallback.
    pub fn query_supported(query: &ConjunctiveQuery) -> std::result::Result<(), String> {
        if query.body_atoms.is_empty() {
            return Err("query has no body atoms".to_string());
        }
        if !query.is_well_formed() {
            return Err(
                "query is not well-formed (an answer variable does not appear in the body)"
                    .to_string(),
            );
        }
        if !query.constraints.type_constraints.is_empty() {
            return Err("type constraints are outside the supported QL query fragment".to_string());
        }
        if !query.constraints.value_constraints.is_empty() {
            return Err(
                "value constraints are outside the supported QL query fragment".to_string(),
            );
        }
        for atom in &query.body_atoms {
            match atom {
                QueryAtom::ClassAtom {
                    class_expression, ..
                } => match class_expression {
                    ClassExpression::Class(class) => {
                        if crate::ontology::OWL2Datatype::from_iri(&class.iri).is_some() {
                            return Err(
                                "class atom names a datatype; the QL query fragment is limited \
                                 to class and property assertions"
                                    .to_string(),
                            );
                        }
                    }
                    other => {
                        return Err(format!(
                            "class atom uses the complex class expression {other:?}; the QL \
                             query fragment is limited to class and property assertions"
                        ));
                    }
                },
                QueryAtom::ObjectPropertyAtom { property, .. } => {
                    if matches!(property, ObjectPropertyExpression::PropertyChain(_)) {
                        return Err(
                            "property-chain atoms are outside the supported QL query fragment"
                                .to_string(),
                        );
                    }
                }
                QueryAtom::DataPropertyAtom { .. }
                | QueryAtom::ConcreteIndividualAtom { .. }
                | QueryAtom::ConcreteLiteralAtom { .. } => {}
                QueryAtom::SameIndividualAtom { .. }
                | QueryAtom::DifferentIndividualsAtom { .. } => {
                    return Err(
                        "equality atoms are outside the supported QL query fragment".to_string()
                    );
                }
            }
        }
        Ok(())
    }

    // ───────────────────────────────────────────────────────────────────────
    // Rewriting
    // ───────────────────────────────────────────────────────────────────────

    /// Rewrite the query into a union of told-evaluable branches.
    fn rewrite(&self, query: &ConjunctiveQuery) -> std::result::Result<Vec<Vec<ToldAtom>>, String> {
        let reserved: HashSet<String> = query
            .get_all_variables()
            .into_iter()
            .map(|var| var.name)
            .collect();
        let mut work: Vec<Branch> = vec![Branch {
            done: Vec::new(),
            pending: query.body_atoms.clone(),
            fresh: 0,
        }];
        let mut complete: Vec<Vec<ToldAtom>> = Vec::new();
        let mut processed = 0usize;

        while let Some(mut branch) = work.pop() {
            processed += 1;
            if processed > MAX_REWRITE_BRANCHES {
                return Err(format!(
                    "rewriting produced more than {MAX_REWRITE_BRANCHES} alternatives"
                ));
            }
            let Some(atom) = branch.pending.pop() else {
                complete.push(branch.done);
                continue;
            };
            let alternatives = self.expand_atom(&atom, &mut branch, &reserved)?;
            for alternative in alternatives {
                let mut next = branch.clone();
                next.done.extend(alternative);
                work.push(next);
            }
        }
        Ok(complete)
    }

    /// The union of ways one query atom can be entailed from told assertions.
    /// An empty result means the atom can never hold: the branch dies.
    fn expand_atom(
        &self,
        atom: &QueryAtom,
        branch: &mut Branch,
        reserved: &HashSet<String>,
    ) -> std::result::Result<Vec<Vec<ToldAtom>>, String> {
        let mut alternatives: Vec<Vec<ToldAtom>> = Vec::new();
        match atom {
            QueryAtom::ClassAtom {
                variable,
                class_expression,
            } => {
                let ClassExpression::Class(class) = class_expression else {
                    return Err("class atom with a complex class expression".to_string());
                };
                if class.is_nothing() {
                    // Nothing is instantiated by no individual.
                    return Ok(Vec::new());
                }
                if class.is_thing() {
                    return Ok(vec![vec![ToldAtom::AnyIndividual {
                        var: variable.clone(),
                    }]]);
                }
                let iri = class.iri.to_string();
                // (a) told type
                alternatives.push(vec![ToldAtom::Class {
                    class: iri.clone(),
                    var: variable.clone(),
                }]);
                // (b) every condition `S ⇒ B` (`⊤` conjuncts are trivially true)
                if let Some(conditions) = self.closure.get(&iri) {
                    for condition in conditions {
                        if condition.len() == 1 && condition.contains(&iri) {
                            continue; // reflexive duplicate of (a)
                        }
                        let thing = IRI::owl_thing().to_string();
                        let mut atoms: Vec<ToldAtom> = condition
                            .iter()
                            .filter(|member| **member != thing)
                            .map(|member| ToldAtom::Class {
                                class: member.clone(),
                                var: variable.clone(),
                            })
                            .collect();
                        if atoms.is_empty() {
                            // `⊤ ⊑ B`: every individual is a B.
                            atoms.push(ToldAtom::AnyIndividual {
                                var: variable.clone(),
                            });
                        }
                        alternatives.push(atoms);
                    }
                }
                // (c) domain-shaped branches: `P(x, fresh) ⇒ B(x)` and, for
                // inverted derivations, `P(fresh, x) ⇒ B(x)`.
                for role in self.domain_subject.get(&iri).into_iter().flatten() {
                    let fresh = fresh_var(branch, reserved);
                    alternatives.push(vec![ToldAtom::Object {
                        role: role.clone(),
                        subject: variable.clone(),
                        object: fresh,
                        swap: false,
                    }]);
                }
                for role in self.domain_object.get(&iri).into_iter().flatten() {
                    let fresh = fresh_var(branch, reserved);
                    alternatives.push(vec![ToldAtom::Object {
                        role: role.clone(),
                        subject: fresh,
                        object: variable.clone(),
                        swap: false,
                    }]);
                }
                // (d) range-shaped branches: `P(fresh, x) ⇒ B(x)` and
                // `P(x, fresh) ⇒ B(x)` for inverted derivations.
                for role in self.range_object.get(&iri).into_iter().flatten() {
                    let fresh = fresh_var(branch, reserved);
                    alternatives.push(vec![ToldAtom::Object {
                        role: role.clone(),
                        subject: fresh,
                        object: variable.clone(),
                        swap: false,
                    }]);
                }
                for role in self.range_subject.get(&iri).into_iter().flatten() {
                    let fresh = fresh_var(branch, reserved);
                    alternatives.push(vec![ToldAtom::Object {
                        role: role.clone(),
                        subject: variable.clone(),
                        object: fresh,
                        swap: false,
                    }]);
                }
                // (e) data-domain branches: `dp(x, fresh literal) ⇒ B(x)`.
                for dp in self.data_domain.get(&iri).into_iter().flatten() {
                    let fresh = fresh_var(branch, reserved);
                    alternatives.push(vec![ToldAtom::Data {
                        property: dp.clone(),
                        subject: variable.clone(),
                        literal: fresh,
                    }]);
                }
            }
            QueryAtom::ObjectPropertyAtom {
                subject,
                property,
                object,
            } => {
                let (role, flipped) = query_role_node(property)?;
                // The query predicate is the expression `(role, flipped)`;
                // a told edge satisfies it in-order or reversed.
                for told in self.obj_facts.keys() {
                    let from = (told.clone(), false);
                    if self.role_reachable(&from, &(role.clone(), flipped)) {
                        alternatives.push(vec![ToldAtom::Object {
                            role: told.clone(),
                            subject: subject.clone(),
                            object: object.clone(),
                            swap: false,
                        }]);
                    }
                    if self.role_reachable(&from, &(role.clone(), !flipped)) {
                        alternatives.push(vec![ToldAtom::Object {
                            role: told.clone(),
                            subject: subject.clone(),
                            object: object.clone(),
                            swap: true,
                        }]);
                    }
                }
            }
            QueryAtom::DataPropertyAtom {
                subject,
                property,
                literal,
            } => {
                let target = property.to_string();
                for told in self.data_facts.keys() {
                    if self.data_reachable(told, &target) {
                        alternatives.push(vec![ToldAtom::Data {
                            property: told.clone(),
                            subject: subject.clone(),
                            literal: literal.clone(),
                        }]);
                    }
                }
            }
            QueryAtom::ConcreteIndividualAtom {
                variable,
                individual,
            } => {
                alternatives.push(vec![ToldAtom::ConstantIndividual {
                    var: variable.clone(),
                    individual: individual.clone(),
                }]);
            }
            QueryAtom::ConcreteLiteralAtom { variable, literal } => {
                alternatives.push(vec![ToldAtom::ConstantLiteral {
                    var: variable.clone(),
                    literal: literal.clone(),
                }]);
            }
            QueryAtom::SameIndividualAtom { .. } | QueryAtom::DifferentIndividualsAtom { .. } => {
                return Err("equality atom in the rewritten body".to_string());
            }
        }
        Ok(alternatives)
    }

    // ───────────────────────────────────────────────────────────────────────
    // Evaluation over the told ABox
    // ───────────────────────────────────────────────────────────────────────

    /// Evaluate one rewritten branch as a join over told assertions.
    fn eval_branch(&self, atoms: &[ToldAtom]) -> Vec<HashMap<QueryVariable, BoundValue>> {
        // Enumerating atoms last keeps the join from multiplying early.
        let mut ordered: Vec<&ToldAtom> = atoms.iter().collect();
        ordered.sort_by_key(|atom| matches!(atom, ToldAtom::AnyIndividual { .. }));

        let mut bindings: Vec<HashMap<QueryVariable, BoundValue>> = vec![HashMap::new()];
        for atom in ordered {
            let mut next: Vec<HashMap<QueryVariable, BoundValue>> = Vec::new();
            for binding in &bindings {
                self.extend(binding, atom, &mut next);
            }
            bindings = next;
            if bindings.is_empty() {
                break;
            }
        }
        bindings
    }

    /// Extend one partial binding with the matches of `atom`.
    fn extend(
        &self,
        base: &HashMap<QueryVariable, BoundValue>,
        atom: &ToldAtom,
        out: &mut Vec<HashMap<QueryVariable, BoundValue>>,
    ) {
        match atom {
            ToldAtom::Class { class, var } => {
                let candidates: Vec<BoundValue> = self
                    .class_facts
                    .get(class)
                    .map(|inds| {
                        inds.iter()
                            .map(|ind| BoundValue::Individual(ind.clone()))
                            .collect()
                    })
                    .unwrap_or_default();
                bind_values(base, var, candidates, out);
            }
            ToldAtom::Object {
                role,
                subject,
                object,
                swap,
            } => {
                let Some(facts) = self.obj_facts.get(role) else {
                    return;
                };
                for (first, second) in facts {
                    let (subject_value, object_value) = if *swap {
                        (
                            BoundValue::Individual(second.clone()),
                            BoundValue::Individual(first.clone()),
                        )
                    } else {
                        (
                            BoundValue::Individual(first.clone()),
                            BoundValue::Individual(second.clone()),
                        )
                    };
                    let mut merged = base.clone();
                    if insert_checked(&mut merged, subject, subject_value)
                        && insert_checked(&mut merged, object, object_value)
                    {
                        out.push(merged);
                    }
                }
            }
            ToldAtom::Data {
                property,
                subject,
                literal,
            } => {
                let Some(facts) = self.data_facts.get(property) else {
                    return;
                };
                for (individual, value) in facts {
                    let mut merged = base.clone();
                    if insert_checked(
                        &mut merged,
                        subject,
                        BoundValue::Individual(individual.clone()),
                    ) && insert_checked(&mut merged, literal, BoundValue::Literal(value.clone()))
                    {
                        out.push(merged);
                    }
                }
            }
            ToldAtom::ConstantIndividual { var, individual } => {
                bind_values(
                    base,
                    var,
                    vec![BoundValue::Individual(individual.clone())],
                    out,
                );
            }
            ToldAtom::ConstantLiteral { var, literal } => {
                bind_values(base, var, vec![BoundValue::Literal(literal.clone())], out);
            }
            ToldAtom::AnyIndividual { var } => {
                let candidates: Vec<BoundValue> = self
                    .individuals
                    .iter()
                    .map(|ind| BoundValue::Individual(ind.clone()))
                    .collect();
                bind_values(base, var, candidates, out);
            }
        }
    }

    // ───────────────────────────────────────────────────────────────────────
    // Helpers
    // ───────────────────────────────────────────────────────────────────────

    fn push_base(&mut self, consequent: &str, antecedent: BTreeSet<String>) {
        let normalized = normalize_antecedent(antecedent);
        let entry = self.base.entry(consequent.to_string()).or_default();
        if !entry.contains(&normalized) {
            entry.push(normalized);
        }
    }

    /// Least fixpoint of the condition families (see the module docs).
    fn close_conditions(&mut self) {
        let keys: Vec<String> = self.base.keys().cloned().collect();
        let mut closure: HashMap<String, Vec<BTreeSet<String>>> = HashMap::new();
        // Reflexivity is pre-seeded: `F(D)` must contain `{D}` *before* any
        // hyperedge is composed, otherwise a hyperedge of `D` processed after
        // another key already filled `F(D)` would compose against a
        // reflexivity-less family and lose the identity choice (`D ⊑ D`),
        // which breaks transitive chains built on top of it.
        for key in &keys {
            closure.insert(key.clone(), vec![BTreeSet::from([key.clone()])]);
        }
        let mut total = closure.values().map(Vec::len).sum::<usize>();
        let mut changed = true;
        while changed {
            changed = false;
            for key in &keys {
                let hyperedges = self.base[key].clone();
                for hyperedge in &hyperedges {
                    let mut combinations: Vec<BTreeSet<String>> = vec![BTreeSet::new()];
                    for element in hyperedge {
                        let options: Vec<BTreeSet<String>> =
                            match closure.get(element).filter(|found| !found.is_empty()) {
                                Some(found) => found.clone(),
                                None => vec![BTreeSet::from([element.clone()])],
                            };
                        let mut expanded =
                            Vec::with_capacity(combinations.len().saturating_mul(options.len()));
                        for combination in &combinations {
                            for option in &options {
                                let mut merged = combination.clone();
                                merged.extend(option.iter().cloned());
                                expanded.push(normalize_antecedent(merged));
                            }
                        }
                        if expanded.len() > MAX_CONDITION_PRODUCT {
                            self.budget_exceeded = true;
                            return;
                        }
                        combinations = expanded;
                    }
                    let entry = closure.entry(key.clone()).or_default();
                    for combination in combinations {
                        if !entry.contains(&combination) {
                            entry.push(combination);
                            total += 1;
                            if total > MAX_CONDITIONS {
                                self.budget_exceeded = true;
                                return;
                            }
                            changed = true;
                        }
                    }
                }
            }
        }
        self.closure = closure;
    }

    /// `class` is unsatisfiable: it sits below both members of a told disjoint
    /// pair, or below `owl:Nothing`.
    fn unsat_class(&self, class: &str) -> bool {
        let nothing = IRI::owl_nothing().to_string();
        if self.unit_implies(&nothing, class) {
            return true;
        }
        self.disjoint
            .iter()
            .any(|(left, right)| self.unit_implies(left, class) && self.unit_implies(right, class))
    }

    /// `class ⊑ super_` via a single-class antecedent.
    fn unit_implies(&self, super_: &str, class: &str) -> bool {
        self.closure.get(super_).is_some_and(|conditions| {
            conditions
                .iter()
                .any(|cond| cond.len() == 1 && cond.contains(class))
        })
    }

    fn role_reachable(&self, from: &RoleNode, to: &RoleNode) -> bool {
        from == to
            || self
                .role_reach
                .get(from)
                .is_some_and(|reached| reached.contains(to))
    }

    fn succ_reachable(&self, from: &RoleNode, to: &RoleNode) -> bool {
        from == to
            || self
                .succ_reach
                .get(from)
                .is_some_and(|reached| reached.contains(to))
    }

    fn data_reachable(&self, from: &str, to: &str) -> bool {
        from == to
            || self
                .data_reach
                .get(from)
                .is_some_and(|reached| reached.contains(to))
    }

    /// Apply the query's `distinct` variable-pair constraints to a binding
    /// (shared by the QL path and the general conjunctive-query path).
    #[must_use]
    pub fn distinct_ok(
        binding: &HashMap<QueryVariable, BoundValue>,
        query: &ConjunctiveQuery,
    ) -> bool {
        query.constraints.distinct_variables.iter().all(|group| {
            let mut seen: Vec<&BoundValue> = Vec::with_capacity(group.len());
            for var in group {
                let Some(value) = binding.get(var) else {
                    return true; // unbound ⇒ nothing to compare
                };
                if seen.contains(&value) {
                    return false;
                }
                seen.push(value);
            }
            true
        })
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Free helpers
// ─────────────────────────────────────────────────────────────────────────────

/// Drop `owl:Thing` from a multi-element antecedent (`⊤ ⊓ A ≡ A`); a lone
/// `owl:Thing` is kept (it is the legitimate `⊤ ⊑ B` condition).
fn normalize_antecedent(mut antecedent: BTreeSet<String>) -> BTreeSet<String> {
    if antecedent.len() > 1 {
        antecedent.remove(&IRI::owl_thing().to_string());
    }
    antecedent
}

/// `true` when the expression is `owl:Thing`.
fn thing_expr(expr: &ClassExpression) -> bool {
    matches!(expr, ClassExpression::Class(class) if class.is_thing())
}

/// The antecedent class set of a `SubClassOf` left-hand side.
fn antecedent_set(expr: &ClassExpression) -> std::result::Result<BTreeSet<String>, Error> {
    match expr {
        ClassExpression::Class(class) => Ok(BTreeSet::from([class.iri.to_string()])),
        ClassExpression::ObjectIntersectionOf(operands) => {
            let mut set = BTreeSet::new();
            for operand in operands {
                match operand {
                    ClassExpression::Class(class) => {
                        set.insert(class.iri.to_string());
                    }
                    other => {
                        return Err(Error::reasoning(format!(
                            "non-named intersection operand in the OWL 2 QL index: {other:?}"
                        )));
                    }
                }
            }
            Ok(set)
        }
        other => Err(Error::reasoning(format!(
            "unsupported QL subclass expression in the OWL 2 QL index: {other:?}"
        ))),
    }
}

/// The role node of a property expression used in an axiom.
fn role_node(expr: &ObjectPropertyExpression) -> std::result::Result<RoleNode, Error> {
    match expr {
        ObjectPropertyExpression::ObjectProperty(prop) => Ok((prop.iri.to_string(), false)),
        ObjectPropertyExpression::InverseObjectProperty(prop) => Ok((prop.iri.to_string(), true)),
        ObjectPropertyExpression::PropertyChain(_) => Err(Error::reasoning(
            "property chain in the OWL 2 QL index (not in the OWL 2 QL profile)",
        )),
    }
}

/// The role node of a query property expression.
pub fn query_role_node(
    expr: &ObjectPropertyExpression,
) -> std::result::Result<(String, bool), String> {
    match expr {
        ObjectPropertyExpression::ObjectProperty(prop) => Ok((prop.iri.to_string(), false)),
        ObjectPropertyExpression::InverseObjectProperty(prop) => Ok((prop.iri.to_string(), true)),
        ObjectPropertyExpression::PropertyChain(_) => {
            Err("property-chain atom in a query".to_string())
        }
    }
}

/// The (forward) role IRI of an assertion's property expression.
fn assertion_role(expr: &ObjectPropertyExpression) -> std::result::Result<String, Error> {
    match expr {
        ObjectPropertyExpression::ObjectProperty(prop) => Ok(prop.iri.to_string()),
        ObjectPropertyExpression::InverseObjectProperty(prop) => Ok(prop.iri.to_string()),
        ObjectPropertyExpression::PropertyChain(_) => Err(Error::reasoning(
            "property chain assertion in the OWL 2 QL index",
        )),
    }
}

/// The role- and data-property inclusion closures of an ontology, shared
/// with the general (non-QL) conjunctive-query path: a sub-property
/// inclusion is entailed in **any** ontology, so the general path may use the
/// closure as a sound shortcut instead of paying a tableau probe per pair.
///
/// Role inclusions covered: `SubObjectPropertyOf`, `EquivalentObjectProperties`,
/// `InverseObjectProperties`, `SymmetricObjectProperty` — each edge closed
/// under duality (`P ⊑ Q ⟺ P⁻ ⊑ Q⁻`).  Property chains and transitive roles
/// are *not* edge inclusions (they compose) and are left to the tableau
/// probe.  Data properties: `SubDataPropertyOf`, `EquivalentDataProperties`.
/// Node sets are seeded with every role mentioned in an assertion, so told
/// roles always resolve reflexively.
pub fn inclusion_closures(ontology: &Ontology) -> Result<InclusionClosures> {
    let mut role_edges: Vec<(RoleNode, RoleNode)> = Vec::new();
    let mut role_nodes: HashSet<RoleNode> = HashSet::new();
    let mut data_edges: Vec<(String, String)> = Vec::new();
    let mut data_nodes: HashSet<String> = HashSet::new();

    // An inclusion edge plus its dual (`flip` on both endpoints).
    let add_role_edge = |edges: &mut Vec<(RoleNode, RoleNode)>, from: &RoleNode, to: &RoleNode| {
        edges.push((from.clone(), to.clone()));
        edges.push((flip(from), flip(to)));
    };

    for axiom in ontology.axioms() {
        match axiom {
            Axiom::SubObjectPropertyOf(ax) => {
                if matches!(ax.sub_property, ObjectPropertyExpression::PropertyChain(_)) {
                    continue; // chains compose roles; not a single-edge inclusion
                }
                let from = role_node(&ax.sub_property)?;
                let to = role_node(&ax.super_property)?;
                role_nodes.insert(from.clone());
                role_nodes.insert(to.clone());
                add_role_edge(&mut role_edges, &from, &to);
            }
            Axiom::EquivalentObjectProperties(ax) => {
                for lhs in &ax.properties {
                    for rhs in &ax.properties {
                        let (from, to) = (role_node(lhs)?, role_node(rhs)?);
                        if from == to {
                            continue;
                        }
                        role_nodes.insert(from.clone());
                        role_nodes.insert(to.clone());
                        add_role_edge(&mut role_edges, &from, &to);
                    }
                }
            }
            Axiom::InverseObjectProperties(ax) => {
                // `P` ≡ `Q⁻`: `P ⊑ Q⁻` and `Q ⊑ P⁻` (duals added by helper).
                let p = role_node(&ax.property1)?;
                let q = role_node(&ax.property2)?;
                role_nodes.insert(p.clone());
                role_nodes.insert(q.clone());
                let (p, q) = ((p.0.clone(), p.1), (q.0.clone(), q.1));
                add_role_edge(&mut role_edges, &(p.0.clone(), p.1), &(q.0.clone(), !q.1));
                add_role_edge(&mut role_edges, &(q.0.clone(), q.1), &(p.0.clone(), !p.1));
            }
            Axiom::SymmetricObjectProperty(ax) => {
                // `P` symmetric: `P ⊑ P⁻` (and its dual).
                let p = role_node(&ax.property)?;
                role_nodes.insert(p.clone());
                add_role_edge(&mut role_edges, &p, &flip(&p));
            }
            Axiom::SubDataPropertyOf(ax) => {
                let from = ax.sub_property.to_string();
                let to = ax.super_property.to_string();
                data_nodes.insert(from.clone());
                data_nodes.insert(to.clone());
                data_edges.push((from, to));
            }
            Axiom::EquivalentDataProperties(ax) => {
                for lhs in &ax.properties {
                    for rhs in &ax.properties {
                        let from = lhs.to_string();
                        let to = rhs.to_string();
                        data_nodes.insert(from.clone());
                        data_nodes.insert(to.clone());
                        if from != to {
                            data_edges.push((from, to));
                        }
                    }
                }
            }
            Axiom::ObjectPropertyAssertion(ax) => match &ax.property {
                ObjectPropertyExpression::ObjectProperty(prop) => {
                    role_nodes.insert((prop.iri.to_string(), false));
                    role_nodes.insert((prop.iri.to_string(), true));
                }
                ObjectPropertyExpression::InverseObjectProperty(prop) => {
                    role_nodes.insert((prop.iri.to_string(), false));
                    role_nodes.insert((prop.iri.to_string(), true));
                }
                ObjectPropertyExpression::PropertyChain(_) => {}
            },
            Axiom::DataPropertyAssertion(ax) => {
                data_nodes.insert(ax.property.to_string());
            }
            _ => {}
        }
    }

    Ok(InclusionClosures {
        roles: reachability(&role_nodes, &role_edges),
        data: reachability(&data_nodes, &data_edges),
    })
}

/// See [`inclusion_closures`].
#[derive(Debug, Clone, Default)]
pub struct InclusionClosures {
    /// Role-inclusion closure over [`RoleNode`]s (reflexive, duality-closed).
    pub roles: HashMap<RoleNode, HashSet<RoleNode>>,
    /// Data-property-inclusion closure (reflexive).
    pub data: HashMap<String, HashSet<String>>,
}

fn flip(node: &RoleNode) -> RoleNode {
    (node.0.clone(), !node.1)
}

fn told_node(told: &str) -> RoleNode {
    (told.to_string(), false)
}

/// Reflexive-transitive closure of an edge set (the caller supplies the
/// duality edges it wants).
fn reachability<T>(nodes: &HashSet<T>, edges: &[(T, T)]) -> HashMap<T, HashSet<T>>
where
    T: Clone + Eq + std::hash::Hash,
{
    let mut adjacency: HashMap<T, HashSet<T>> = nodes
        .iter()
        .map(|node| (node.clone(), HashSet::new()))
        .collect();
    for (from, to) in edges {
        adjacency
            .entry(from.clone())
            .or_default()
            .insert(to.clone());
    }
    let mut reach: HashMap<T, HashSet<T>> = HashMap::new();
    for start in adjacency.keys().cloned().collect::<Vec<_>>() {
        let mut seen: HashSet<T> = HashSet::new();
        let mut stack: Vec<T> = vec![start.clone()];
        seen.insert(start.clone());
        while let Some(node) = stack.pop() {
            if let Some(nexts) = adjacency.get(&node) {
                for next in nexts {
                    if seen.insert(next.clone()) {
                        stack.push(next.clone());
                    }
                }
            }
        }
        reach.insert(start, seen);
    }
    reach
}

/// A fresh rewrite variable that cannot collide with a query variable.
fn fresh_var(branch: &mut Branch, reserved: &HashSet<String>) -> QueryVariable {
    loop {
        let name = format!("__ql_v{}", branch.fresh);
        branch.fresh += 1;
        if !reserved.contains(&name) {
            return QueryVariable::individual(name);
        }
    }
}

fn bind_values(
    base: &HashMap<QueryVariable, BoundValue>,
    var: &QueryVariable,
    candidates: Vec<BoundValue>,
    out: &mut Vec<HashMap<QueryVariable, BoundValue>>,
) {
    match base.get(var) {
        Some(existing) => {
            if candidates.iter().any(|candidate| candidate == existing) {
                out.push(base.clone());
            }
        }
        None => {
            for candidate in candidates {
                let mut merged = base.clone();
                merged.insert(var.clone(), candidate);
                out.push(merged);
            }
        }
    }
}

fn insert_checked(
    map: &mut HashMap<QueryVariable, BoundValue>,
    var: &QueryVariable,
    value: BoundValue,
) -> bool {
    match map.get(var) {
        Some(existing) => *existing == value,
        None => {
            map.insert(var.clone(), value);
            true
        }
    }
}
