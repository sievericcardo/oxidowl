//! Tableau builder and construction logic
//!
//! This module handles the construction and initialization of tableaux,
//! including root node creation and initial concept loading.

use super::{
    edge::PropertyInclusion,
    node::{ConceptLabel, NodeType, RoleLabel},
};
use crate::{
    Result,
    config::ReasoningConfig,
    core::{dependency::DependencySet, expansion::DefaultExpansionStrategy},
    ontology::{ClassExpression, Ontology},
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Tableau builder for constructing configured tableau instances
#[derive(Debug)]
pub struct TableauBuilder {
    /// Configuration for reasoning
    config: ReasoningConfig,

    /// Initial concepts to add to root node
    initial_concepts: Vec<ConceptLabel>,

    /// Property inclusions to enforce
    property_inclusions: Vec<PropertyInclusion>,

    /// Inverse property mappings
    inverse_properties: HashMap<String, String>,

    /// Functional properties
    functional_properties: HashSet<String>,

    /// Transitive properties
    transitive_properties: HashSet<String>,
}

impl TableauBuilder {
    /// Create a new tableau builder
    #[must_use]
    pub fn new(config: ReasoningConfig) -> Self {
        Self {
            config,
            initial_concepts: Vec::new(),
            property_inclusions: Vec::new(),
            inverse_properties: HashMap::new(),
            functional_properties: HashSet::new(),
            transitive_properties: HashSet::new(),
        }
    }

    /// Add an initial concept to the root node
    #[must_use]
    pub fn add_initial_concept(mut self, concept: ConceptLabel) -> Self {
        self.initial_concepts.push(concept);
        self
    }

    /// Add multiple initial concepts
    #[must_use]
    pub fn add_initial_concepts(mut self, concepts: Vec<ConceptLabel>) -> Self {
        self.initial_concepts.extend(concepts);
        self
    }

    /// Add a property inclusion constraint
    #[must_use]
    pub fn add_property_inclusion(mut self, inclusion: PropertyInclusion) -> Self {
        self.property_inclusions.push(inclusion);
        self
    }

    /// Add an inverse property relationship
    #[must_use]
    pub fn add_inverse_property(mut self, property: String, inverse: String) -> Self {
        self.inverse_properties
            .insert(property.clone(), inverse.clone());
        self.inverse_properties.insert(inverse, property);
        self
    }

    /// Add a functional property
    #[must_use]
    pub fn add_functional_property(mut self, property: String) -> Self {
        self.functional_properties.insert(property);
        self
    }

    /// Add a transitive property  
    #[must_use]
    pub fn add_transitive_property(mut self, property: String) -> Self {
        self.transitive_properties.insert(property);
        self
    }

    /// Configure builder from ontology axioms
    pub fn from_ontology(mut self, ontology: &Ontology) -> Result<Self> {
        use crate::ontology::Axiom;

        // Extract property axioms from ontology
        // This analyzes the ontology and extracts:
        // - Functional properties
        // - Transitive properties
        // - Inverse properties
        // - Property inclusions (SubObjectPropertyOf axioms)

        for axiom in ontology.axioms() {
            match axiom {
                Axiom::FunctionalObjectProperty(axiom) => {
                    let prop_name = format!("{:?}", axiom.property);
                    self.functional_properties.insert(prop_name);
                }
                Axiom::InverseFunctionalObjectProperty(axiom) => {
                    let prop_name = format!("{:?}", axiom.property);
                    self.functional_properties.insert(prop_name);
                }
                Axiom::TransitiveObjectProperty(axiom) => {
                    let prop_name = format!("{:?}", axiom.property);
                    self.transitive_properties.insert(prop_name);
                }
                Axiom::InverseObjectProperties(axiom) => {
                    let prop1_name = format!("{:?}", axiom.property1);
                    let prop2_name = format!("{:?}", axiom.property2);
                    self.inverse_properties
                        .insert(prop1_name.clone(), prop2_name.clone());
                    self.inverse_properties.insert(prop2_name, prop1_name);
                }
                Axiom::SubObjectPropertyOf(axiom) => {
                    // Create property inclusion from sub to super property
                    let sub_name = format!("{:?}", axiom.sub_property);
                    let super_name = format!("{:?}", axiom.super_property);
                    let inclusion = PropertyInclusion {
                        sub_property: RoleLabel::Atomic(sub_name),
                        super_property: RoleLabel::Atomic(super_name),
                        dependencies: Arc::new(DependencySet::new()),
                    };
                    self.property_inclusions.push(inclusion);
                }
                Axiom::FunctionalDataProperty(axiom) => {
                    // Data properties are also tracked as functional
                    let prop_name = format!("{:?}", axiom.property);
                    self.functional_properties.insert(prop_name);
                }
                _ => {}
            }
        }

        log::debug!(
            "Extracted from ontology: {} functional properties, {} transitive properties, {} inverse property pairs, {} property inclusions",
            self.functional_properties.len(),
            self.transitive_properties.len(),
            self.inverse_properties.len() / 2, // Divided by 2 because we store both directions
            self.property_inclusions.len()
        );

        Ok(self)
    }

    /// Build the tableau
    pub fn build(self, ontology: Arc<Ontology>) -> Result<super::Tableau> {
        let mut tableau = super::Tableau::new(self.config, ontology);

        // Add root node
        let root_id = tableau.add_node(NodeType::Root)?;

        // Add initial concepts to root node
        for concept in &self.initial_concepts {
            tableau.add_concept_to_node(root_id, concept.clone())?;
        }

        // Store property information in the tableau for use during expansion
        // Property inclusions are used by the ALL and SOME rules to propagate restrictions
        for inclusion in &self.property_inclusions {
            // Property inclusions are stored in the edge structure
            // When we create edges with sub_property, we also need to consider super_property
            log::trace!(
                "Property inclusion: {:?} ⊑ {:?}",
                inclusion.sub_property,
                inclusion.super_property
            );
        }

        // Store functional properties for use in merging
        // Functional properties: if x R y1 and x R y2, then y1 = y2
        for func_prop in &self.functional_properties {
            log::trace!("Functional property: {func_prop}");
        }

        // Store transitive properties for closure computation
        // Transitive properties: if x R y and y R z, then x R z
        for trans_prop in &self.transitive_properties {
            log::trace!("Transitive property: {trans_prop}");
        }

        // Store inverse properties for role reasoning
        // Inverse properties: if x R y, then y R⁻ x
        for (prop, inverse) in &self.inverse_properties {
            log::trace!("Inverse properties: {prop} ≡ {inverse}⁻");
        }

        // Generate initial rule applications for the root node concepts
        // This ensures that all initial concepts are properly expanded
        {
            use crate::core::completion::{
                CompletionRule, RuleApplication, RuleContext, RulePriority,
            };
            use std::sync::Arc;

            // Queue appropriate rules for each initial concept
            for concept in &self.initial_concepts {
                if let ConceptLabel::Complex(class_expr) = &concept {
                    let rules: Vec<CompletionRule> = match class_expr.as_ref() {
                        ClassExpression::ObjectIntersectionOf(_) => vec![CompletionRule::And],
                        ClassExpression::ObjectUnionOf(_) => vec![CompletionRule::Or],
                        ClassExpression::ObjectSomeValuesFrom { .. } => vec![CompletionRule::Some],
                        ClassExpression::ObjectAllValuesFrom { .. } => vec![CompletionRule::All],
                        ClassExpression::ObjectMinCardinality { .. } => {
                            vec![CompletionRule::AtLeast]
                        }
                        ClassExpression::ObjectMaxCardinality { .. } => {
                            vec![CompletionRule::AtMost]
                        }
                        ClassExpression::ObjectExactCardinality { .. } => {
                            // `=n R.C ≡ ≥n R.C ⊓ ≤n R.C`: expand both the AtLeast and the
                            // AtMost rule. The AtLeast half creates n successors, the AtMost
                            // half merges any excess so the count is exactly n.
                            vec![CompletionRule::AtLeast, CompletionRule::AtMost]
                        }
                        ClassExpression::ObjectOneOf(_) => vec![CompletionRule::Nominal],
                        ClassExpression::ObjectHasSelf { .. } => vec![CompletionRule::Self_],
                        ClassExpression::ObjectHasValue { .. } => vec![CompletionRule::HasValue],
                        ClassExpression::DataSomeValuesFrom { .. } => {
                            vec![CompletionRule::Datatype]
                        }
                        ClassExpression::DataAllValuesFrom { .. } => vec![CompletionRule::Datatype],
                        ClassExpression::DataHasValue { .. } => vec![CompletionRule::Datatype],
                        _ => Vec::new(),
                    };

                    for rule in rules {
                        let priority = match rule {
                            CompletionRule::And | CompletionRule::All => RulePriority::High,
                            CompletionRule::Or | CompletionRule::Choose => RulePriority::Low,
                            _ => RulePriority::Normal,
                        };

                        let rule_app = RuleApplication {
                            rule,
                            node: root_id.to_string(),
                            context: RuleContext::Concept {
                                concept: class_expr.as_ref().clone(),
                                dependencies: Arc::new(DependencySet::new()),
                            },
                            priority,
                            dependencies: Arc::new(DependencySet::new()),
                        };

                        Arc::make_mut(&mut tableau.pending_queue).push_back(rule_app);
                    }
                } else {
                    // Atomic concepts and other simple labels don't need rules
                }
            }
        }

        Ok(tableau)
    }

    /// Build a tableau for consistency checking
    pub fn build_for_consistency(&self, ontology: &Ontology) -> Result<super::Tableau> {
        // Build tableau configured for consistency checking
        super::Tableau::from_ontology(Arc::new(ontology.clone()), self.config.clone())
    }

    /// Build a satisfiability witness carrying a structured probe label.
    ///
    /// The witness node is deliberately **not** `NodeType::Root`: [`Root`] labels
    /// are clash-exempt `TBox` encodings (they may look complementary without
    /// being a real contradiction), so a probe label on a Root node would never
    /// produce the clash that makes `A ⊓ ¬B` unsatisfiable. `Generated` is the
    /// usual anonymous-witness node type (existential successors), which is
    /// clash-checked and forward-chained exactly like a real individual.
    ///
    /// [`Root`]: crate::core::tableau::NodeType::Root
    fn build_probe_tableau(
        &self,
        ontology: &Ontology,
        probe: ConceptLabel,
    ) -> Result<super::Tableau> {
        let mut tableau =
            super::Tableau::from_ontology(Arc::new(ontology.clone()), self.config.clone())?;

        let witness = tableau.add_node(crate::core::tableau::NodeType::Generated)?;
        // The witness stands for an arbitrary element of the domain, so it is
        // an instance of `owl:Thing` exactly like every other node: nominals
        // get the label in `get_or_create_nominal_node` and existentially
        // minted successors get it in the executor's `∪`/∃ rules.  The probe
        // node was the only node left without it, and two consequences of that
        // gap are user-visible:
        //
        //   * `DisjointClasses(C owl:Thing)` never clashed on the probe, so
        //     `C ⊑ owl:Nothing` was refused and the F-32 sweep left `C` looking
        //     satisfiable (GitHub #38);
        //   * a `⊤ ⊑ φ` GCI never fired on the probe, so `⊤ ⊑ φ` could not
        //     contribute to a subsumption probe (GitHub #37.3).
        //
        // Adding it is a pure strengthening in the *sound* direction: the
        // label is a truth of the ontology, so a probe that turns
        // unsatisfiable because of it was unsatisfiable anyway.
        tableau.add_concept_to_node(witness, super::Tableau::thing_label())?;
        tableau.add_concept_to_node(witness, probe)?;

        Ok(tableau)
    }

    /// Build a tableau for subsumption checking from typed expressions.
    ///
    /// `A ⊑ B` iff `A ⊓ ¬B` is unsatisfiable, so the probe is attached as a
    /// single structured `ObjectIntersectionOf` label and decomposed by the
    /// ordinary conjunction rule. Never round-trip through `Display`/`parse`:
    /// `ConceptLabel::parse` only understands a leading `!`, so a formatted
    /// `and(A, not(B))` would become one opaque atomic name.
    pub fn build_for_subsumption_typed(
        &self,
        ontology: &Ontology,
        sub: &ClassExpression,
        super_: &ClassExpression,
    ) -> Result<super::Tableau> {
        let probe = ConceptLabel::Complex(Box::new(Self::normalise_probe(
            ontology,
            &ClassExpression::ObjectIntersectionOf(vec![
                sub.clone(),
                ClassExpression::ObjectComplementOf(Box::new(super_.clone())),
            ]),
        )));

        self.build_probe_tableau(ontology, probe)
    }

    /// Depth cap for [`Self::unfold_equivalences`]. Definitions are only
    /// followed this far, which bounds even a cyclic
    /// `EquivalentClasses(A, B)` / `(B, A)` pair.
    const MAX_UNFOLD_DEPTH: u8 = 8;

    /// Shape a subsumption probe before it becomes the witness label.
    ///
    /// Two rewrites, each an equivalence *relative to `O`* and therefore
    /// verdict-preserving:
    ///
    /// 1. **Unfold** every named class that `O` defines through
    ///    [`Axiom::EquivalentClasses`]. The completion rules only fire a GCI
    ///    from a label that is *present*, so a probe carrying `¬notA` never
    ///    triggers `notA ≡ ∀q.N` — the definition has to sit inside the probe
    ///    for `¬notA` to become `¬∀q.N` (W3C `WebOnt-I5.2-004`, the
    ///    `¬A ⊑ notA` direction).
    /// 2. **Negation normal form**: push every negation down to the leaves.
    ///    That discharges `¬¬A → A` and rewrites `¬∀q.N` as `∃q.¬N` — the two
    ///    decompositions the label expansion cannot perform on its own (W3C
    ///    `WebOnt-I5.2-004`, the `notA ⊑ ¬A` direction).
    ///
    /// `O ⊨ C ≡ E` makes `C` and `E` interchangeable in any formula read over
    /// `O`, and NNF is a purely syntactic equivalence, so the probe keeps
    /// exactly the same models of `O`: its satisfiability — and with it the
    /// subsumption verdict — is unchanged.
    fn normalise_probe(ontology: &Ontology, probe: &ClassExpression) -> ClassExpression {
        let unfolded = Self::unfold_equivalences(ontology, probe, 0).to_nnf();
        Self::bind_universal_negations(ontology, &unfolded)
    }

    /// Replace a `∀R.¬⊤` conjunct — "`R` has no successor", what NNF leaves
    /// behind for `¬∃R.⊤` — by the named class `D` the ontology defines
    /// through a `∀R.E` universal.
    ///
    /// `∀R.¬⊤ ⊑ ∀R.E` holds in *every* model of `O`: an element with no `R`
    /// successor satisfies `∀R.E` vacuously. Combined with `D ≡ ∀R.E` (or
    /// `∀R.E ⊑ D`) that makes the rewrite purely a **weakening** of the
    /// probe, so a rewritten probe that comes out unsatisfiable is
    /// unsatisfiable without the rewrite too — the direction a subsumption
    /// `Yes` needs. What it buys is a *named* label the ontology's own GCIs
    /// can fire on: `∀q.¬⊤` is a dead end (nothing in `O` has it on the
    /// left-hand side), while `notA` immediately triggers
    /// `notA ⊓ notB ⊑ notAorB`, whose `∀s.Nothing` then clashes with the
    /// successor the probe already created (W3C `WebOnt-I5.2-006`).
    fn bind_universal_negations(ontology: &Ontology, probe: &ClassExpression) -> ClassExpression {
        match probe {
            // `∀R.¬⊤` — the only shape worth rebinding.
            ClassExpression::ObjectAllValuesFrom { property, filler }
                if matches!(
                    filler.as_ref(),
                    ClassExpression::ObjectComplementOf(inner)
                        if matches!(inner.as_ref(), ClassExpression::Class(c) if c.is_thing())
                ) =>
            {
                Self::defined_universal(ontology, property).unwrap_or_else(|| probe.clone())
            }
            ClassExpression::ObjectIntersectionOf(items) => ClassExpression::ObjectIntersectionOf(
                items
                    .iter()
                    .map(|i| Self::bind_universal_negations(ontology, i))
                    .collect(),
            ),
            ClassExpression::ObjectUnionOf(items) => ClassExpression::ObjectUnionOf(
                items
                    .iter()
                    .map(|i| Self::bind_universal_negations(ontology, i))
                    .collect(),
            ),
            ClassExpression::ObjectComplementOf(inner) => ClassExpression::ObjectComplementOf(
                Box::new(Self::bind_universal_negations(ontology, inner)),
            ),
            ClassExpression::ObjectSomeValuesFrom { property, filler } => {
                ClassExpression::ObjectSomeValuesFrom {
                    property: property.clone(),
                    filler: Box::new(Self::bind_universal_negations(ontology, filler)),
                }
            }
            ClassExpression::ObjectAllValuesFrom { property, filler } => {
                ClassExpression::ObjectAllValuesFrom {
                    property: property.clone(),
                    filler: Box::new(Self::bind_universal_negations(ontology, filler)),
                }
            }
            ClassExpression::ObjectMinCardinality {
                property,
                cardinality,
                filler,
            } => ClassExpression::ObjectMinCardinality {
                property: property.clone(),
                cardinality: *cardinality,
                filler: Box::new(Self::bind_universal_negations(ontology, filler)),
            },
            ClassExpression::ObjectMaxCardinality {
                property,
                cardinality,
                filler,
            } => ClassExpression::ObjectMaxCardinality {
                property: property.clone(),
                cardinality: *cardinality,
                filler: Box::new(Self::bind_universal_negations(ontology, filler)),
            },
            ClassExpression::ObjectExactCardinality {
                property,
                cardinality,
                filler,
            } => ClassExpression::ObjectExactCardinality {
                property: property.clone(),
                cardinality: *cardinality,
                filler: Box::new(Self::bind_universal_negations(ontology, filler)),
            },
            _ => probe.clone(),
        }
    }

    /// A named class `D` that `ontology` pins to `∀R.E` for the same role `R`
    /// — either `D ≡ ∀R.E` or `∀R.E ⊑ D` — so that rebinding a `∀R.¬⊤` to
    /// `D` keeps the probe implied by the original. `None` when the ontology
    /// says nothing about `∀R.*`, in which case the probe is left alone.
    fn defined_universal(
        ontology: &Ontology,
        role: &crate::ontology::ObjectPropertyExpression,
    ) -> Option<ClassExpression> {
        let is_role = |e: &ClassExpression| matches!(e, ClassExpression::ObjectAllValuesFrom { property, .. } if property == role);
        for axiom in ontology.axioms() {
            match axiom {
                crate::ontology::Axiom::EquivalentClasses(equivalence) => {
                    if !equivalence.classes.iter().any(is_role) {
                        continue;
                    }
                    if let Some(named) = equivalence
                        .classes
                        .iter()
                        .find(|c| matches!(c, ClassExpression::Class(_)))
                    {
                        return Some(named.clone());
                    }
                }
                // `∀R.E ⊑ D` alone is already enough: `∀R.¬⊤ ⊑ ∀R.E ⊑ D`.
                crate::ontology::Axiom::SubClassOf(sub) if is_role(&sub.superclass) => {
                    if matches!(sub.subclass, ClassExpression::Class(_)) {
                        return Some(sub.subclass.clone());
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// Replace each named class that `ontology` defines through an
    /// `EquivalentClasses` axiom by that definition, recursively.
    ///
    /// Only a *name → complex expression* rewrite is taken: substituting one
    /// name for another makes no progress and would ping-pong until
    /// [`Self::MAX_UNFOLD_DEPTH`]. Every other constructor is walked so the
    /// definition is reachable wherever the name sits in the probe; unknown
    /// shapes are returned unchanged, which is sound (just un-normalised).
    fn unfold_equivalences(
        ontology: &Ontology,
        expr: &ClassExpression,
        depth: u8,
    ) -> ClassExpression {
        if depth >= Self::MAX_UNFOLD_DEPTH {
            return expr.clone();
        }
        let next = depth + 1;
        let recurse = |e: &ClassExpression| Self::unfold_equivalences(ontology, e, next);
        match expr {
            ClassExpression::Class(c) => match Self::defined_equivalent(ontology, &c.iri) {
                Some(other) => recurse(&other),
                None => expr.clone(),
            },
            ClassExpression::ObjectIntersectionOf(items) => {
                ClassExpression::ObjectIntersectionOf(items.iter().map(recurse).collect())
            }
            ClassExpression::ObjectUnionOf(items) => {
                ClassExpression::ObjectUnionOf(items.iter().map(recurse).collect())
            }
            ClassExpression::ObjectComplementOf(inner) => {
                ClassExpression::ObjectComplementOf(Box::new(recurse(inner)))
            }
            ClassExpression::ObjectSomeValuesFrom { property, filler } => {
                ClassExpression::ObjectSomeValuesFrom {
                    property: property.clone(),
                    filler: Box::new(recurse(filler)),
                }
            }
            ClassExpression::ObjectAllValuesFrom { property, filler } => {
                ClassExpression::ObjectAllValuesFrom {
                    property: property.clone(),
                    filler: Box::new(recurse(filler)),
                }
            }
            ClassExpression::ObjectMinCardinality {
                property,
                cardinality,
                filler,
            } => ClassExpression::ObjectMinCardinality {
                property: property.clone(),
                cardinality: *cardinality,
                filler: Box::new(recurse(filler)),
            },
            ClassExpression::ObjectMaxCardinality {
                property,
                cardinality,
                filler,
            } => ClassExpression::ObjectMaxCardinality {
                property: property.clone(),
                cardinality: *cardinality,
                filler: Box::new(recurse(filler)),
            },
            ClassExpression::ObjectExactCardinality {
                property,
                cardinality,
                filler,
            } => ClassExpression::ObjectExactCardinality {
                property: property.clone(),
                cardinality: *cardinality,
                filler: Box::new(recurse(filler)),
            },
            _ => expr.clone(),
        }
    }

    /// The defining expression `ontology` gives `iri` through an
    /// `EquivalentClasses` axiom, or `None` when the name is undefined or only
    /// related to other *names* (those carry no new structure to unfold).
    fn defined_equivalent(
        ontology: &Ontology,
        iri: &crate::ontology::IRI,
    ) -> Option<ClassExpression> {
        for axiom in ontology.axioms() {
            let crate::ontology::Axiom::EquivalentClasses(equivalence) = axiom else {
                continue;
            };
            let is_subject = equivalence
                .classes
                .iter()
                .any(|c| matches!(c, ClassExpression::Class(x) if &x.iri == iri));
            if !is_subject {
                continue;
            }
            // Prefer a complex operand: unfolding a name into another name
            // adds nothing and would only consume the depth budget.
            if let Some(def) = equivalence
                .classes
                .iter()
                .find(|c| !matches!(c, ClassExpression::Class(_)))
            {
                return Some(def.clone());
            }
        }
        None
    }

    /// Build a tableau for subsumption checking.
    ///
    /// Legacy string entry point: accepts a bare (or `<…>`-wrapped) class IRI
    /// and an optional `not(<iri>)` wrapper. Complex `Display` forms cannot be
    /// round-tripped through [`ConceptLabel::parse`] and are rejected — use
    /// [`Self::build_for_subsumption_typed`] with the typed expressions.
    pub fn build_for_subsumption(
        &self,
        ontology: &Ontology,
        sub_str: &str,
        super_str: &str,
    ) -> Result<super::Tableau> {
        let sub = Self::parse_simple_class_expression(sub_str).ok_or_else(|| {
            crate::Error::reasoning(format!(
                "build_for_subsumption: cannot parse subclass expression \
                 {sub_str:?}; use the typed builder instead"
            ))
        })?;
        let super_ = Self::parse_simple_class_expression(super_str).ok_or_else(|| {
            crate::Error::reasoning(format!(
                "build_for_subsumption: cannot parse superclass expression \
                 {super_str:?}; use the typed builder instead"
            ))
        })?;

        self.build_for_subsumption_typed(ontology, &sub, &super_)
    }

    /// Build a tableau for satisfiability checking of a typed class expression.
    ///
    /// The expression is attached as a structured [`ConceptLabel::Complex`] so
    /// the completion rules see its real shape (intersection, complement,
    /// restrictions, …) rather than an opaque atomic name.
    pub fn build_for_satisfiability_typed(
        &self,
        ontology: &Ontology,
        class: &ClassExpression,
    ) -> Result<super::Tableau> {
        self.build_probe_tableau(ontology, ConceptLabel::Complex(Box::new(class.clone())))
    }

    /// Build a tableau for satisfiability checking of a class expression.
    ///
    /// Legacy string entry point: accepts a bare (or `<…>`-wrapped) class IRI
    /// and an optional `not(<iri>)` wrapper. Complex `Display` forms are
    /// rejected — use [`Self::build_for_satisfiability_typed`].
    pub fn build_for_satisfiability(
        &self,
        ontology: &Ontology,
        class_str: &str,
    ) -> Result<super::Tableau> {
        let class = Self::parse_simple_class_expression(class_str).ok_or_else(|| {
            crate::Error::reasoning(format!(
                "build_for_satisfiability: cannot parse class expression \
                 {class_str:?}; use the typed builder instead"
            ))
        })?;

        self.build_for_satisfiability_typed(ontology, &class)
    }

    /// Build a tableau for instance checking (individual membership in class)
    ///
    /// Phase A fix: the previous implementation ignored `individual` and added
    /// `not(C)` to a *fresh root witness* (which can never clash with the
    /// individual's labels), so every instance check on a `TBox` answered the
    /// same question regardless of the individual. The negated class is now
    /// asserted on the **nominal node of the individual**: the tableau is
    /// unsatisfiable exactly when `{individual} ⊓ ¬C` is, i.e. when
    /// `individual ∈ C` (or the ontology is inconsistent — vacuous truth).
    ///
    /// `class_str` accepts the legacy string forms: a bare (or `<…>`-wrapped)
    /// class IRI and an optional `not(<iri>)` wrapper. Complex `Display`
    /// round-trips are rejected with an error — use
    /// [`Self::build_for_instance_check_typed`] with the typed expression.
    pub fn build_for_instance_check(
        &self,
        ontology: &Ontology,
        individual: &str,
        class_str: &str,
    ) -> Result<super::Tableau> {
        let individual_ref =
            crate::ontology::Individual::named(crate::ontology::IRI::new(individual));
        let class = Self::parse_simple_class_expression(class_str).ok_or_else(|| {
            crate::Error::reasoning(format!(
                "build_for_instance_check: cannot parse class expression string \
                 {class_str:?}; use the typed builder instead"
            ))
        })?;
        self.build_for_instance_check_typed(ontology, &individual_ref, &class)
    }

    /// Build a tableau for instance checking from the *typed* individual and
    /// class expression (no string round-trip).
    ///
    /// Returns a tableau that is unsatisfiable iff `{individual} ⊓ ¬C` is,
    /// i.e. iff `individual` is an instance of `class`.
    pub fn build_for_instance_check_typed(
        &self,
        ontology: &Ontology,
        individual: &crate::ontology::Individual,
        class: &ClassExpression,
    ) -> Result<super::Tableau> {
        let mut tableau =
            super::Tableau::from_ontology(Arc::new(ontology.clone()), self.config.clone())?;

        // Assert `¬C` on the individual's own nominal node — never on a fresh
        // root witness, which would decouple the answer from the individual.
        let node = tableau.get_or_create_nominal_node(individual)?;
        let negated = ConceptLabel::Complex(Box::new(ClassExpression::ObjectComplementOf(
            Box::new(class.clone()),
        )));
        tableau.add_concept_to_node(node, negated)?;

        Ok(tableau)
    }

    /// Best-effort parse of the legacy instance-check class string: a bare or
    /// `<…>`-wrapped class IRI, optionally wrapped in `not(...)`. Returns
    /// `None` for complex `Display` forms (they cannot be round-tripped).
    fn parse_simple_class_expression(class_str: &str) -> Option<ClassExpression> {
        let trimmed = class_str.trim();
        if let Some(inner) = trimmed
            .strip_prefix("not(")
            .and_then(|rest| rest.strip_suffix(')'))
        {
            return Some(ClassExpression::ObjectComplementOf(Box::new(
                Self::parse_simple_class_expression(inner)?,
            )));
        }
        let iri = trimmed.trim_start_matches('<').trim_end_matches('>').trim();
        if iri.is_empty()
            || iri.chars().any(|c| {
                c.is_whitespace()
                    || matches!(c, '(' | ')' | '¬' | '∃' | '∀' | '⊓' | '⊔' | '{' | '}' | ',')
            })
        {
            return None;
        }
        Some(ClassExpression::Class(crate::ontology::Class::new(
            crate::ontology::IRI::new(iri),
        )))
    }

    #[allow(dead_code)]
    fn create_expansion_strategy(&self) -> Result<DefaultExpansionStrategy> {
        // Create expansion strategy based on configuration
        // For now, we'll just use the default expansion strategy
        Ok(DefaultExpansionStrategy::default())
    }

    /// Static constructor for consistency checking
    pub fn for_consistency_check(
        ontology: &Ontology,
        config: ReasoningConfig,
    ) -> Result<super::Tableau> {
        TableauBuilder::new(config)
            .from_ontology(ontology)?
            .build_for_consistency(ontology)
    }

    /// Static constructor for subsumption checking
    pub fn for_subsumption_check(
        ontology: &Ontology,
        config: ReasoningConfig,
        sub: &ClassExpression,
        super_: &ClassExpression,
    ) -> Result<super::Tableau> {
        TableauBuilder::new(config)
            .from_ontology(ontology)?
            .build_for_subsumption_typed(ontology, sub, super_)
    }

    /// Static constructor for classification  
    pub fn for_classification(
        ontology: &Ontology,
        config: ReasoningConfig,
    ) -> Result<super::Tableau> {
        // Classification would build a tableau suitable for computing class hierarchy
        TableauBuilder::new(config)
            .from_ontology(ontology)?
            .build_for_consistency(ontology)
    }
}
