//! OWL 2 RL Profile Reasoner
//!
//! This module implements rule-based reasoning for the OWL 2 RL profile
//! using forward-chaining materialization with predictable performance.
//!
//! Features:
//! - Forward-chaining inference with RL-specific rules
//! - Predictable polynomial-time performance
//! - Incremental materialization support
//! - Integration with triple stores

use crate::{
    Error, Result,
    config::ReasonerConfig,
    core::reasoner::ClassificationResult,
    explanation::{Explanation, ExplanationService},
    ontology::{
        Axiom, Class, ClassExpression, DataPropertyExpression, IRI, Individual,
        ObjectPropertyExpression, Ontology,
    },
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Instant,
};

#[cfg(feature = "rayon")]
#[allow(unused_imports)]
use rayon::prelude::*;

/// OWL 2 RL reasoner with forward-chaining materialization
#[derive(Debug)]
pub struct RLReasoner {
    /// RL-compatible axioms
    rl_axioms: Vec<RLAxiom>,
    /// Materialized facts (`ABox`)
    materialized_facts: MaterializedKnowledgeBase,
    /// `TBox` hierarchy
    tbox: TBoxHierarchy,
    /// Forward-chaining rule engine
    rule_engine: ForwardChainingEngine,
    /// Configuration
    #[allow(dead_code)]
    config: ReasonerConfig,
    /// Explanation service
    explanation_service: Option<Arc<ExplanationService>>,
    /// Statistics
    statistics: RLStatistics,
}

impl RLReasoner {
    /// Create a new RL reasoner
    #[must_use]
    pub fn new(config: ReasonerConfig) -> Self {
        #[allow(clippy::arc_with_non_send_sync)] // Arc shared ownership, single-threaded use here
        let explanation_service = if config
            .reasoning
            .is_enabled(crate::config::ReasoningFeature::Explanations)
        {
            Some(Arc::new(ExplanationService::new()))
        } else {
            None
        };

        Self {
            rl_axioms: Vec::new(),
            materialized_facts: MaterializedKnowledgeBase::new(),
            tbox: TBoxHierarchy::new(),
            rule_engine: ForwardChainingEngine::new(),
            config,
            explanation_service,
            statistics: RLStatistics::default(),
        }
    }

    /// Initialize with an ontology
    pub fn initialize(&mut self, ontology: &Ontology) -> Result<()> {
        let start = Instant::now();

        // Step 1: Extract RL-compatible axioms
        self.extract_rl_axioms(ontology)?;

        // Step 2: Build TBox hierarchy
        self.build_tbox()?;

        // Step 3: Initialize materialized facts with ABox assertions
        self.initialize_abox()?;

        self.statistics.initialization_time = start.elapsed();
        Ok(())
    }

    /// Perform forward-chaining materialization
    pub fn materialize(&mut self) -> Result<()> {
        let start = Instant::now();

        // Apply RL rules until fixpoint
        let iterations = self.rule_engine.run_forward_chaining(
            &self.rl_axioms,
            &mut self.materialized_facts,
            &self.tbox,
        )?;

        self.statistics.materialization_time = start.elapsed();
        self.statistics.materialization_iterations = iterations;
        self.statistics.materialized_facts = self.materialized_facts.fact_count();

        Ok(())
    }

    /// Perform classification using materialized facts
    pub fn classify(&mut self) -> Result<ClassificationResult> {
        let start = Instant::now();

        // Materialize all consequences
        self.materialize()?;

        // Extract classification hierarchy from materialized facts
        let hierarchy = self.extract_classification_hierarchy()?;

        let _classification_time = start.elapsed();

        Ok(ClassificationResult::new(hierarchy))
    }

    /// Check instance membership
    pub fn is_instance_of(&self, individual: &Individual, class: &ClassExpression) -> Result<bool> {
        // Check if the fact is materialized
        Ok(self
            .materialized_facts
            .has_class_assertion(individual, class))
    }

    /// Get all instances of a class
    pub fn get_instances(&self, class: &ClassExpression) -> Result<HashSet<Individual>> {
        Ok(self.materialized_facts.get_instances(class))
    }

    /// Get explanation for an inferred fact
    pub fn explain_fact(&self, _axiom: &Axiom) -> Result<Option<Explanation>> {
        if let Some(ref explanation_service) = self.explanation_service {
            let explanation = explanation_service.explain_subsumption(
                &ClassExpression::Class(crate::ontology::Class::new(crate::ontology::IRI::new(
                    "http://example.org/dummy",
                ))),
                &ClassExpression::Class(crate::ontology::Class::new(crate::ontology::IRI::new(
                    "http://example.org/dummy",
                ))),
                &self.original_axioms_as_general_axioms(),
            )?;
            Ok(Some(explanation))
        } else {
            Ok(None)
        }
    }

    /// Extract RL-compatible axioms from ontology
    fn extract_rl_axioms(&mut self, ontology: &Ontology) -> Result<()> {
        for axiom in ontology.axioms() {
            if let Some(rl_axiom) = RLAxiom::from_general_axiom(axiom) {
                self.rl_axioms.push(rl_axiom);
            }
        }
        Ok(())
    }

    /// Build `TBox` hierarchy from RL axioms
    fn build_tbox(&mut self) -> Result<()> {
        for axiom in self.rl_axioms.clone() {
            match axiom {
                RLAxiom::SubClassOf {
                    subclass,
                    superclass,
                } => {
                    self.tbox
                        .add_class_inclusion(subclass.clone(), superclass.clone());
                }
                RLAxiom::SubPropertyOf {
                    subproperty,
                    superproperty,
                } => {
                    self.tbox
                        .add_property_inclusion(subproperty.clone(), superproperty.clone());
                }
                RLAxiom::EquivalentClasses { classes } => {
                    // Add bidirectional inclusions and extract complex definitions
                    for i in 0..classes.len() {
                        for j in 0..classes.len() {
                            if i != j {
                                self.tbox
                                    .add_class_inclusion(classes[i].clone(), classes[j].clone());
                            }
                        }
                    }
                    // Record structural definitions (named_class ≡ complex)
                    let named: Vec<_> = classes
                        .iter()
                        .enumerate()
                        .filter(|(_, c)| matches!(c, RLClassExpression::Class(_)))
                        .collect();
                    for (ni, nc) in &named {
                        for (ci, cc) in classes.iter().enumerate() {
                            if ci == *ni {
                                continue;
                            }
                            match cc {
                                RLClassExpression::SomeValuesFrom { property, filler } => self
                                    .tbox
                                    .some_values_from_defs
                                    .push(((*nc).clone(), property.clone(), (**filler).clone())),
                                RLClassExpression::AllValuesFrom { property, filler } => self
                                    .tbox
                                    .all_values_from_defs
                                    .push(((*nc).clone(), property.clone(), (**filler).clone())),
                                RLClassExpression::HasValue { property, value } => self
                                    .tbox
                                    .has_value_defs
                                    .push(((*nc).clone(), property.clone(), value.clone())),
                                RLClassExpression::Intersection(operands) => self
                                    .tbox
                                    .intersection_defs
                                    .push(((*nc).clone(), operands.clone())),
                                RLClassExpression::Class(_) => {}
                            }
                        }
                    }
                }
                RLAxiom::Domain { property, domain } => {
                    self.tbox.add_domain(property.clone(), domain.clone());
                }
                RLAxiom::Range { property, range } => {
                    self.tbox.add_range(property.clone(), range.clone());
                }
                RLAxiom::InverseProperty { property, inverse } => {
                    self.tbox
                        .inverse_properties
                        .push((property.clone(), inverse.clone()));
                    self.tbox
                        .inverse_properties
                        .push((inverse.clone(), property.clone()));
                }
                RLAxiom::ReflexiveProperty { property } => {
                    self.tbox.reflexive_properties.insert(property.clone());
                }
                RLAxiom::FunctionalObjectProperty { property } => {
                    self.tbox.functional_properties.insert(property.clone());
                }
                RLAxiom::PropertyChain {
                    chain,
                    superproperty,
                } => {
                    self.tbox
                        .property_chains
                        .push((chain.clone(), superproperty.clone()));
                }
                RLAxiom::OneOf { class, individuals } => {
                    self.tbox
                        .one_of_defs
                        .push((class.clone(), individuals.clone()));
                }
                _ => {}
            }
        }

        self.tbox.compute_transitive_closure();

        // Profile-optimised completeness additions (`TableauAlgorithm::
        // ProfileOptimised`): domains as class inclusions, hasValue/restriction
        // reachability, role propagation and filler monotonicity.  The legacy
        // path keeps the historical closure bit-for-bit.
        if self.config.reasoning.tableau_algorithm
            == crate::config::TableauAlgorithm::ProfileOptimised
        {
            self.tbox.complete_for_profile();
            self.tbox.compute_transitive_closure();
        }
        Ok(())
    }

    /// Initialize `ABox` with assertions from ontology
    fn initialize_abox(&mut self) -> Result<()> {
        for axiom in self.rl_axioms.clone() {
            match axiom {
                RLAxiom::ClassAssertion { class, individual } => {
                    self.materialized_facts
                        .add_class_assertion(individual.clone(), class.clone());
                }
                RLAxiom::ObjectPropertyAssertion {
                    property,
                    subject,
                    object,
                } => {
                    self.materialized_facts.add_object_property_assertion(
                        subject.clone(),
                        property.clone(),
                        object.clone(),
                    );
                }
                RLAxiom::DataPropertyAssertion {
                    property,
                    subject,
                    value,
                } => {
                    self.materialized_facts.add_data_property_assertion(
                        subject.clone(),
                        property.clone(),
                        value.clone(),
                    );
                }
                RLAxiom::SameAs { left, right } => {
                    self.materialized_facts
                        .add_same_as(left.clone(), right.clone());
                }
                RLAxiom::OneOf { class, individuals } => {
                    // Each individual in the OneOf is an instance of the class
                    for ind in &individuals {
                        self.materialized_facts
                            .add_class_assertion(ind.clone(), class.clone());
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Extract classification hierarchy from materialized facts
    fn extract_classification_hierarchy(
        &self,
    ) -> Result<HashMap<ClassExpression, HashSet<ClassExpression>>> {
        let mut hierarchy = HashMap::new();

        // Collect all classes that appear in the ontology
        let mut all_classes: HashSet<RLClassExpression> = HashSet::new();

        // From TBox subsumptions
        for (subclass, superclasses) in self.tbox.get_all_subsumptions() {
            all_classes.insert(subclass.clone());
            all_classes.extend(superclasses.iter().cloned());
        }

        // From materialized class assertions
        for individual in self.materialized_facts.get_all_individuals() {
            let classes = self.materialized_facts.get_classes(&individual);
            all_classes.extend(classes);
        }

        // From original axioms
        for axiom in &self.rl_axioms {
            match axiom {
                RLAxiom::SubClassOf {
                    subclass,
                    superclass,
                } => {
                    all_classes.insert(subclass.clone());
                    all_classes.insert(superclass.clone());
                }
                RLAxiom::EquivalentClasses { classes } => {
                    all_classes.extend(classes.iter().cloned());
                }
                RLAxiom::ClassAssertion { class, .. } => {
                    all_classes.insert(class.clone());
                }
                RLAxiom::Domain { domain, .. } => {
                    all_classes.insert(domain.clone());
                }
                RLAxiom::Range { range, .. } => {
                    all_classes.insert(range.clone());
                }
                _ => {}
            }
        }

        // Build hierarchy from TBox subsumptions (already includes transitive closure)
        for (subclass, superclasses) in self.tbox.get_all_subsumptions() {
            let sub_expr = subclass.to_class_expression();
            let sup_exprs: HashSet<_> = superclasses
                .iter()
                .map(RLClassExpression::to_class_expression)
                .collect();
            hierarchy.insert(sub_expr, sup_exprs);
        }

        // Add reflexive relationships for all classes (every class is a subclass of itself)
        for class in &all_classes {
            let class_expr = class.to_class_expression();
            hierarchy
                .entry(class_expr.clone())
                .or_insert_with(HashSet::new)
                .insert(class_expr);
        }

        Ok(hierarchy)
    }

    #[allow(dead_code)]
    fn get_reasoning_statistics(&self) -> HashMap<String, serde_json::Value> {
        let mut stats = HashMap::new();
        stats.insert(
            "initialization_time".to_string(),
            serde_json::json!(self.statistics.initialization_time.as_millis()),
        );
        stats.insert(
            "materialization_time".to_string(),
            serde_json::json!(self.statistics.materialization_time.as_millis()),
        );
        stats.insert(
            "materialization_iterations".to_string(),
            serde_json::json!(self.statistics.materialization_iterations),
        );
        stats.insert(
            "materialized_facts".to_string(),
            serde_json::json!(self.statistics.materialized_facts),
        );
        stats.insert(
            "rules_fired".to_string(),
            serde_json::json!(self.statistics.rules_fired),
        );
        stats
    }

    fn original_axioms_as_general_axioms(&self) -> Vec<Axiom> {
        self.rl_axioms
            .iter()
            .map(RLAxiom::to_general_axiom)
            .collect()
    }

    /// Number of materialized facts in the `ABox`
    #[must_use]
    pub fn materialized_facts_count(&self) -> usize {
        self.materialized_facts.fact_count()
    }

    /// Iterate class assertion pairs as (Individual, Vec<ClassExpression>) for
    /// syncing back into the main ontology.
    #[must_use]
    pub fn class_assertion_pairs(
        &self,
    ) -> Vec<(Individual, Vec<crate::ontology::ClassExpression>)> {
        self.materialized_facts
            .class_assertion_iter()
            .map(|(ind, classes)| {
                (
                    ind.clone(),
                    classes
                        .iter()
                        .map(RLClassExpression::to_class_expression)
                        .collect(),
                )
            })
            .collect()
    }
}

/// RL-specific axiom representation
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RLAxiom {
    /// `SubClassOf` axiom
    SubClassOf {
        subclass: RLClassExpression,
        superclass: RLClassExpression,
    },
    /// `SubPropertyOf` axiom
    SubPropertyOf {
        subproperty: ObjectPropertyExpression,
        superproperty: ObjectPropertyExpression,
    },
    /// `EquivalentClasses` axiom
    EquivalentClasses { classes: Vec<RLClassExpression> },
    /// Domain axiom
    Domain {
        property: ObjectPropertyExpression,
        domain: RLClassExpression,
    },
    /// Range axiom
    Range {
        property: ObjectPropertyExpression,
        range: RLClassExpression,
    },
    /// Class assertion
    ClassAssertion {
        class: RLClassExpression,
        individual: Individual,
    },
    /// Object property assertion
    ObjectPropertyAssertion {
        property: ObjectPropertyExpression,
        subject: Individual,
        object: Individual,
    },
    /// Data property assertion
    DataPropertyAssertion {
        property: DataPropertyExpression,
        subject: Individual,
        value: String, // Simplified literal representation
    },
    /// `TransitiveProperty`
    TransitiveProperty { property: ObjectPropertyExpression },
    /// `SymmetricProperty`
    SymmetricProperty { property: ObjectPropertyExpression },
    /// InverseOf(P, Q)
    InverseProperty {
        property: ObjectPropertyExpression,
        inverse: ObjectPropertyExpression,
    },
    /// Reflexive(P)
    ReflexiveProperty { property: ObjectPropertyExpression },
    /// Functional(P)
    FunctionalObjectProperty { property: ObjectPropertyExpression },
    /// sameAs(a, b)
    SameAs { left: Individual, right: Individual },
    /// C ≡ {a, b, ...}
    OneOf {
        class: RLClassExpression,
        individuals: Vec<Individual>,
    },
    /// P1 ∘ P2 ⊆ P3
    PropertyChain {
        chain: Vec<ObjectPropertyExpression>,
        superproperty: ObjectPropertyExpression,
    },
}

impl RLAxiom {
    /// Try to convert a general axiom to RL axiom
    #[must_use]
    pub fn from_general_axiom(axiom: &Axiom) -> Option<Self> {
        use crate::ontology::axioms::{
            Axiom, ClassAssertionAxiom, ObjectPropertyAssertionAxiom, SubClassOfAxiom,
            SubObjectPropertyOfAxiom,
        };
        match axiom {
            Axiom::SubClassOf(SubClassOfAxiom {
                subclass,
                superclass,
                ..
            }) => {
                let rl_sub = RLClassExpression::from_class_expression(subclass)?;
                let normalized_sup = RLClassExpression::from_class_expression(superclass)?;
                Some(RLAxiom::SubClassOf {
                    subclass: rl_sub,
                    superclass: normalized_sup,
                })
            }
            Axiom::SubObjectPropertyOf(SubObjectPropertyOfAxiom {
                sub_property,
                super_property,
                ..
            }) => Some(RLAxiom::SubPropertyOf {
                subproperty: sub_property.clone(),
                superproperty: super_property.clone(),
            }),
            Axiom::TransitiveObjectProperty(ax) => Some(RLAxiom::TransitiveProperty {
                property: ax.property.clone(),
            }),
            Axiom::SymmetricObjectProperty(ax) => Some(RLAxiom::SymmetricProperty {
                property: ax.property.clone(),
            }),
            Axiom::InverseObjectProperties(ax) => Some(RLAxiom::InverseProperty {
                property: ax.property1.clone(),
                inverse: ax.property2.clone(),
            }),
            Axiom::ReflexiveObjectProperty(ax) => Some(RLAxiom::ReflexiveProperty {
                property: ax.property.clone(),
            }),
            Axiom::FunctionalObjectProperty(ax) => Some(RLAxiom::FunctionalObjectProperty {
                property: ax.property.clone(),
            }),
            Axiom::SameIndividual(ax) => {
                // Emit pairs
                if ax.individuals.len() >= 2 {
                    Some(RLAxiom::SameAs {
                        left: ax.individuals[0].clone(),
                        right: ax.individuals[1].clone(),
                    })
                } else {
                    None
                }
            }
            Axiom::EquivalentClasses(ax) => {
                let classes: Option<Vec<_>> = ax
                    .classes
                    .iter()
                    .map(RLClassExpression::from_class_expression)
                    .collect();
                classes.map(|c| RLAxiom::EquivalentClasses { classes: c })
            }
            Axiom::ClassAssertion(ClassAssertionAxiom {
                class, individual, ..
            }) => {
                let rl_class = RLClassExpression::from_class_expression(class)?;
                Some(RLAxiom::ClassAssertion {
                    class: rl_class,
                    individual: individual.clone(),
                })
            }
            Axiom::ObjectPropertyAssertion(ObjectPropertyAssertionAxiom {
                property,
                source,
                target,
                ..
            }) => Some(RLAxiom::ObjectPropertyAssertion {
                property: property.clone(),
                subject: source.clone(),
                object: target.clone(),
            }),
            Axiom::ObjectPropertyDomain(ax) => {
                let domain = RLClassExpression::from_class_expression(&ax.domain);
                domain.map(|d| RLAxiom::Domain {
                    property: ax.property.clone(),
                    domain: d,
                })
            }
            Axiom::ObjectPropertyRange(ax) => {
                let range = RLClassExpression::from_class_expression(&ax.range);
                range.map(|r| RLAxiom::Range {
                    property: ax.property.clone(),
                    range: r,
                })
            }
            Axiom::DataPropertyAssertion(ax) => Some(RLAxiom::DataPropertyAssertion {
                property: ax.property.clone(),
                subject: ax.individual.clone(),
                value: ax.value.value.clone(),
            }),
            _ => None,
        }
    }

    /// Convert to general axiom
    #[must_use]
    pub fn to_general_axiom(&self) -> Axiom {
        use crate::ontology::axioms::{
            Axiom, ClassAssertionAxiom, DeclarationAxiom, Entity, ObjectPropertyAssertionAxiom,
            SubClassOfAxiom, SubObjectPropertyOfAxiom,
        };
        match self {
            RLAxiom::SubClassOf {
                subclass,
                superclass,
            } => Axiom::SubClassOf(SubClassOfAxiom {
                id: 0,
                subclass: subclass.to_class_expression(),
                superclass: superclass.to_class_expression(),
                annotations: Vec::new(),
            }),
            RLAxiom::SubPropertyOf {
                subproperty,
                superproperty,
            } => Axiom::SubObjectPropertyOf(SubObjectPropertyOfAxiom {
                id: 0,
                sub_property: subproperty.clone(),
                super_property: superproperty.clone(),
                annotations: Vec::new(),
            }),
            RLAxiom::ClassAssertion { class, individual } => {
                Axiom::ClassAssertion(ClassAssertionAxiom {
                    id: 0,
                    individual: individual.clone(),
                    class: class.to_class_expression(),
                    annotations: Vec::new(),
                })
            }
            RLAxiom::ObjectPropertyAssertion {
                property,
                subject,
                object,
            } => Axiom::ObjectPropertyAssertion(ObjectPropertyAssertionAxiom {
                id: 0,
                source: subject.clone(),
                target: object.clone(),
                property: property.clone(),
                annotations: Vec::new(),
            }),
            _ => Axiom::Declaration(DeclarationAxiom {
                id: 0,
                entity: Entity::Class(crate::ontology::IRI::new("http://example.org/dummy")),
            }),
        }
    }
}

/// RL class expression (restricted subset)
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RLClassExpression {
    /// Named class
    Class(crate::ontology::Class),
    /// Intersection
    Intersection(Vec<RLClassExpression>),
    /// Existential restriction
    SomeValuesFrom {
        property: ObjectPropertyExpression,
        filler: Box<RLClassExpression>,
    },
    /// Universal restriction
    AllValuesFrom {
        property: ObjectPropertyExpression,
        filler: Box<RLClassExpression>,
    },
    /// `HasValue` restriction: ∃p.{v}
    HasValue {
        property: ObjectPropertyExpression,
        value: Individual,
    },
}

impl RLClassExpression {
    /// Try to convert from general class expression
    pub fn from_class_expression(expr: &ClassExpression) -> Option<Self> {
        match expr {
            ClassExpression::Class(class) => Some(RLClassExpression::Class(class.clone())),
            ClassExpression::ObjectIntersectionOf(exprs) => {
                let rl_exprs: Option<Vec<_>> =
                    exprs.iter().map(Self::from_class_expression).collect();
                rl_exprs.map(RLClassExpression::Intersection)
            }
            ClassExpression::ObjectSomeValuesFrom { property, filler } => {
                Self::from_class_expression(filler).map(|rl_filler| {
                    RLClassExpression::SomeValuesFrom {
                        property: property.clone(),
                        filler: Box::new(rl_filler),
                    }
                })
            }
            ClassExpression::ObjectAllValuesFrom { property, filler } => {
                Self::from_class_expression(filler).map(|rl_filler| {
                    RLClassExpression::AllValuesFrom {
                        property: property.clone(),
                        filler: Box::new(rl_filler),
                    }
                })
            }
            ClassExpression::ObjectHasValue { property, value } => {
                Some(RLClassExpression::HasValue {
                    property: property.clone(),
                    value: value.clone(),
                })
            }
            _ => None,
        }
    }

    /// Convert to general class expression
    #[must_use]
    pub fn to_class_expression(&self) -> ClassExpression {
        match self {
            RLClassExpression::Class(class) => ClassExpression::Class(class.clone()),
            RLClassExpression::Intersection(exprs) => {
                let class_exprs: Vec<_> = exprs
                    .iter()
                    .map(RLClassExpression::to_class_expression)
                    .collect();
                ClassExpression::ObjectIntersectionOf(class_exprs)
            }
            RLClassExpression::SomeValuesFrom { property, filler } => {
                ClassExpression::ObjectSomeValuesFrom {
                    property: property.clone(),
                    filler: Box::new(filler.to_class_expression()),
                }
            }
            RLClassExpression::AllValuesFrom { property, filler } => {
                ClassExpression::ObjectAllValuesFrom {
                    property: property.clone(),
                    filler: Box::new(filler.to_class_expression()),
                }
            }
            RLClassExpression::HasValue { property, value } => ClassExpression::ObjectHasValue {
                property: property.clone(),
                value: value.clone(),
            },
        }
    }

    /// Return the IRI string if this is a named class
    #[must_use]
    pub fn named_iri(&self) -> Option<&str> {
        if let RLClassExpression::Class(c) = self {
            Some(c.iri.as_str())
        } else {
            None
        }
    }
}

/// Materialized knowledge base (`ABox`)
#[derive(Debug)]
pub struct MaterializedKnowledgeBase {
    /// Class assertions: individual -> classes
    class_assertions: HashMap<Individual, HashSet<RLClassExpression>>,
    /// Object property assertions: (subject, property) -> objects
    object_property_assertions:
        HashMap<(Individual, ObjectPropertyExpression), HashSet<Individual>>,
    /// Data property assertions: (subject, property) -> values
    data_property_assertions: HashMap<(Individual, DataPropertyExpression), HashSet<String>>,
    /// `SameAs` links: individual -> equivalent individuals
    same_as: HashMap<Individual, HashSet<Individual>>,
}

impl Default for MaterializedKnowledgeBase {
    fn default() -> Self {
        Self::new()
    }
}

impl MaterializedKnowledgeBase {
    /// Create a new knowledge base
    #[must_use]
    pub fn new() -> Self {
        Self {
            class_assertions: HashMap::new(),
            object_property_assertions: HashMap::new(),
            data_property_assertions: HashMap::new(),
            same_as: HashMap::new(),
        }
    }

    /// Add a class assertion
    pub fn add_class_assertion(
        &mut self,
        individual: Individual,
        class: RLClassExpression,
    ) -> bool {
        self.class_assertions
            .entry(individual)
            .or_default()
            .insert(class)
    }

    /// Add an object property assertion
    pub fn add_object_property_assertion(
        &mut self,
        subject: Individual,
        property: ObjectPropertyExpression,
        object: Individual,
    ) -> bool {
        self.object_property_assertions
            .entry((subject, property))
            .or_default()
            .insert(object)
    }

    /// Add a data property assertion
    pub fn add_data_property_assertion(
        &mut self,
        subject: Individual,
        property: DataPropertyExpression,
        value: String,
    ) -> bool {
        self.data_property_assertions
            .entry((subject, property))
            .or_default()
            .insert(value)
    }

    /// Check if a class assertion exists
    #[must_use]
    pub fn has_class_assertion(&self, individual: &Individual, class: &ClassExpression) -> bool {
        if let Some(rl_class) = RLClassExpression::from_class_expression(class) {
            self.class_assertions
                .get(individual)
                .is_some_and(|classes| classes.contains(&rl_class))
        } else {
            false
        }
    }

    /// Get all instances of a class
    #[must_use]
    pub fn get_instances(&self, class: &ClassExpression) -> HashSet<Individual> {
        if let Some(rl_class) = RLClassExpression::from_class_expression(class) {
            self.class_assertions
                .iter()
                .filter(|(_, classes)| classes.contains(&rl_class))
                .map(|(individual, _)| individual.clone())
                .collect()
        } else {
            HashSet::new()
        }
    }

    /// Get all class assertions for an individual
    pub fn get_classes(&self, individual: &Individual) -> HashSet<RLClassExpression> {
        self.class_assertions
            .get(individual)
            .cloned()
            .unwrap_or_else(HashSet::new)
    }

    /// Get all object property assertions
    pub fn get_object_property_assertions(
        &self,
        subject: &Individual,
        property: &ObjectPropertyExpression,
    ) -> HashSet<Individual> {
        self.object_property_assertions
            .get(&(subject.clone(), property.clone()))
            .cloned()
            .unwrap_or_else(HashSet::new)
    }

    /// Count total facts
    #[must_use]
    pub fn fact_count(&self) -> usize {
        let class_count: usize = self
            .class_assertions
            .values()
            .map(std::collections::HashSet::len)
            .sum();
        let obj_prop_count: usize = self
            .object_property_assertions
            .values()
            .map(std::collections::HashSet::len)
            .sum();
        let data_prop_count: usize = self
            .data_property_assertions
            .values()
            .map(std::collections::HashSet::len)
            .sum();
        class_count + obj_prop_count + data_prop_count
    }

    /// Get all individuals
    #[must_use]
    pub fn get_all_individuals(&self) -> HashSet<Individual> {
        let mut individuals = HashSet::new();
        individuals.extend(self.class_assertions.keys().cloned());
        for ((subject, _), objects) in &self.object_property_assertions {
            individuals.insert(subject.clone());
            individuals.extend(objects.iter().cloned());
        }
        individuals
    }

    /// Add a sameAs link (both directions)
    pub fn add_same_as(&mut self, left: Individual, right: Individual) -> bool {
        let a = self
            .same_as
            .entry(left.clone())
            .or_default()
            .insert(right.clone());
        let b = self.same_as.entry(right).or_default().insert(left);
        a || b
    }

    /// Get all individuals sameAs the given one (including self)
    #[must_use]
    pub fn get_same_as_group(&self, ind: &Individual) -> HashSet<Individual> {
        let mut group = HashSet::new();
        group.insert(ind.clone());
        if let Some(others) = self.same_as.get(ind) {
            group.extend(others.iter().cloned());
        }
        group
    }

    /// Iterate over class assertions (individual -> classes)
    pub fn class_assertion_iter(
        &self,
    ) -> impl Iterator<Item = (&Individual, &HashSet<RLClassExpression>)> {
        self.class_assertions.iter()
    }

    /// Iterate over object property assertions
    pub fn object_property_assertion_iter(
        &self,
    ) -> impl Iterator<
        Item = (
            &(Individual, ObjectPropertyExpression),
            &HashSet<Individual>,
        ),
    > {
        self.object_property_assertions.iter()
    }

    /// Iterate over same-as links
    pub fn same_as_iter(&self) -> impl Iterator<Item = (&Individual, &HashSet<Individual>)> {
        self.same_as.iter()
    }

    /// Collect same-as pairs as owned Vec for use while mutating kb
    #[must_use]
    pub fn same_as_iter_pairs(&self) -> Vec<(Individual, Vec<Individual>)> {
        self.same_as
            .iter()
            .map(|(ind, partners)| (ind.clone(), partners.iter().cloned().collect()))
            .collect()
    }

    /// Get all instances of an RL class expression
    #[must_use]
    pub fn get_instances_of_rl_class(&self, class: &RLClassExpression) -> HashSet<Individual> {
        self.class_assertions
            .iter()
            .filter(|(_, classes)| classes.contains(class))
            .map(|(ind, _)| ind.clone())
            .collect()
    }
}

/// `TBox` hierarchy
#[derive(Debug)]
pub struct TBoxHierarchy {
    /// Class inclusions
    class_inclusions: HashMap<RLClassExpression, HashSet<RLClassExpression>>,
    /// Property inclusions
    property_inclusions: HashMap<ObjectPropertyExpression, HashSet<ObjectPropertyExpression>>,
    /// Domains
    domains: HashMap<ObjectPropertyExpression, HashSet<RLClassExpression>>,
    /// Ranges
    ranges: HashMap<ObjectPropertyExpression, HashSet<RLClassExpression>>,
    /// `HasValue` definitions: C ≡ ∃p.{v}  →  (class, property, individual)
    pub has_value_defs: Vec<(RLClassExpression, ObjectPropertyExpression, Individual)>,
    /// `SomeValuesFrom` definitions: C ≡ ∃p.D  →  (class, property, filler)
    pub some_values_from_defs: Vec<(
        RLClassExpression,
        ObjectPropertyExpression,
        RLClassExpression,
    )>,
    /// `AllValuesFrom` definitions: C ⊑ ∀p.D  →  (class, property, filler)
    pub all_values_from_defs: Vec<(
        RLClassExpression,
        ObjectPropertyExpression,
        RLClassExpression,
    )>,
    /// Intersection definitions: C ≡ D1 ⊓ ... ⊓ Dn  →  (class, members)
    pub intersection_defs: Vec<(RLClassExpression, Vec<RLClassExpression>)>,
    /// `InverseOf` pairs: (P, Q) means InverseOf(P, Q)
    pub inverse_properties: Vec<(ObjectPropertyExpression, ObjectPropertyExpression)>,
    /// Reflexive properties
    pub reflexive_properties: HashSet<ObjectPropertyExpression>,
    /// Functional properties
    pub functional_properties: HashSet<ObjectPropertyExpression>,
    /// Property chains: (chain, superproperty)
    pub property_chains: Vec<(Vec<ObjectPropertyExpression>, ObjectPropertyExpression)>,
    /// `OneOf` definitions: C ≡ {a, b, c}
    pub one_of_defs: Vec<(RLClassExpression, Vec<Individual>)>,
}

impl Default for TBoxHierarchy {
    fn default() -> Self {
        Self::new()
    }
}

impl TBoxHierarchy {
    /// Create a new `TBox` hierarchy
    #[must_use]
    pub fn new() -> Self {
        Self {
            class_inclusions: HashMap::new(),
            property_inclusions: HashMap::new(),
            domains: HashMap::new(),
            ranges: HashMap::new(),
            has_value_defs: Vec::new(),
            some_values_from_defs: Vec::new(),
            all_values_from_defs: Vec::new(),
            intersection_defs: Vec::new(),
            inverse_properties: Vec::new(),
            reflexive_properties: HashSet::new(),
            functional_properties: HashSet::new(),
            property_chains: Vec::new(),
            one_of_defs: Vec::new(),
        }
    }

    /// Add a class inclusion
    pub fn add_class_inclusion(
        &mut self,
        subclass: RLClassExpression,
        superclass: RLClassExpression,
    ) {
        self.class_inclusions
            .entry(subclass)
            .or_default()
            .insert(superclass);
    }

    /// Add a property inclusion
    pub fn add_property_inclusion(
        &mut self,
        subproperty: ObjectPropertyExpression,
        superproperty: ObjectPropertyExpression,
    ) {
        self.property_inclusions
            .entry(subproperty)
            .or_default()
            .insert(superproperty);
    }

    /// Add a domain axiom
    pub fn add_domain(&mut self, property: ObjectPropertyExpression, domain: RLClassExpression) {
        self.domains.entry(property).or_default().insert(domain);
    }

    /// Profile-optimised completeness additions (see `profiles::selection`).
    ///
    /// The plain `TBox` closure only chains *told* inclusions, which misses
    /// three entailment shapes the general tableau derives.  Each addition
    /// below is an exact entailment, so the specialised answer stays sound:
    ///
    /// 1. **Domains**: `Domain(P, D)` is `∃P.⊤ ⊑ D` (the `ABox` `prp-dom` rule
    ///    alone never produces the *class* inclusion `A ⊑ D`).
    /// 2. **`HasValue`**: `hasValue(P, v) ⊑ ∃P.⊤`, so a domain can be reached
    ///    from a `hasValue` definition.
    /// 3. **Role propagation**: `∃R.C ⊑ ∃S.C` for `R ⊑ S` (covariant) and
    ///    `∀S.C ⊑ ∀R.C` for `R ⊑ S` (the universal restriction flips with
    ///    the property inclusion) — needed e.g. for
    ///    `A ≡ ∃R.C`, `R ⊑ S`, `Domain(S, D)` ⇒ `A ⊑ D`.
    /// 4. **Filler monotonicity**: `C ⊑ D` ⇒ `∃R.C ⊑ ∃R.D` and
    ///    `∀R.C ⊑ ∀R.D`.
    ///
    /// Only nodes that actually occur in the `TBox` are extended, so the
    /// additions stay proportional to the ontology.
    pub(crate) fn complete_for_profile(&mut self) {
        let top = || RLClassExpression::Class(Class::new(IRI::owl_thing()));
        let has_domain = !self.domains.is_empty();

        // ── 1. Domain(P, D) ≡ ∃P.⊤ ⊑ D ────────────────────────────────────
        let domains: Vec<(ObjectPropertyExpression, HashSet<RLClassExpression>)> = self
            .domains
            .iter()
            .map(|(prop, dset)| (prop.clone(), dset.clone()))
            .collect();
        for (prop, dset) in &domains {
            let exists_top = RLClassExpression::SomeValuesFrom {
                property: prop.clone(),
                filler: Box::new(top()),
            };
            for domain in dset {
                self.add_class_inclusion(exists_top.clone(), domain.clone());
            }
        }

        // ── 2. hasValue(P, v) ⊑ ∃P.⊤ ──────────────────────────────────────
        if has_domain {
            let has_values: Vec<(RLClassExpression, ObjectPropertyExpression)> = self
                .class_inclusions
                .keys()
                .filter_map(|node| match node {
                    RLClassExpression::HasValue { property, .. } => {
                        Some((node.clone(), property.clone()))
                    }
                    _ => None,
                })
                .collect();
            for (node, prop) in has_values {
                let exists_top = RLClassExpression::SomeValuesFrom {
                    property: prop,
                    filler: Box::new(top()),
                };
                self.add_class_inclusion(node, exists_top);
            }
        }

        // ── Collect the restriction nodes that occur in the TBox ───────────
        let mut present: HashSet<RLClassExpression> =
            self.class_inclusions.keys().cloned().collect();
        for supers in self.class_inclusions.values() {
            present.extend(supers.iter().cloned());
        }
        let mut exists_nodes: Vec<(ObjectPropertyExpression, RLClassExpression)> = Vec::new();
        let mut forall_nodes: Vec<(ObjectPropertyExpression, RLClassExpression)> = Vec::new();
        for node in &present {
            match node {
                RLClassExpression::SomeValuesFrom { property, filler } => {
                    exists_nodes.push((property.clone(), (**filler).clone()));
                }
                RLClassExpression::AllValuesFrom { property, filler } => {
                    forall_nodes.push((property.clone(), (**filler).clone()));
                }
                _ => {}
            }
        }

        // ── Role-hierarchy closure (the plain `property_inclusions` map is
        //    never closed anywhere else) ────────────────────────────────────
        let mut prop_supers = self.property_inclusions.clone();
        loop {
            let mut additions = Vec::new();
            for (sub, supers) in &prop_supers {
                for known in supers.clone() {
                    if let Some(above) = prop_supers.get(&known) {
                        for transitive in above {
                            if !supers.contains(transitive) {
                                additions.push((sub.clone(), transitive.clone()));
                            }
                        }
                    }
                }
            }
            if additions.is_empty() {
                break;
            }
            for (sub, sup) in additions {
                prop_supers.entry(sub).or_default().insert(sup);
            }
        }

        // ── Named filler pairs from the (already closed) class inclusions ──
        let named_pairs: Vec<(RLClassExpression, RLClassExpression)> = self
            .class_inclusions
            .iter()
            .filter(|(sub, _)| matches!(sub, RLClassExpression::Class(_)))
            .flat_map(|(sub, supers)| {
                supers
                    .iter()
                    .filter(|sup| matches!(sup, RLClassExpression::Class(_)))
                    .map(move |sup| (sub.clone(), sup.clone()))
            })
            .collect();

        let mut new_edges: Vec<(RLClassExpression, RLClassExpression)> = Vec::new();

        // ── 3a. ∃R.C ⊑ ∃R.⊤ (reachability of a domain node) ───────────────
        if has_domain {
            for (role, filler) in &exists_nodes {
                new_edges.push((
                    RLClassExpression::SomeValuesFrom {
                        property: role.clone(),
                        filler: Box::new(filler.clone()),
                    },
                    RLClassExpression::SomeValuesFrom {
                        property: role.clone(),
                        filler: Box::new(top()),
                    },
                ));
            }
        }

        // ── 3b. Role propagation for the occurring restriction nodes ───────
        for (role, filler) in &exists_nodes {
            if let Some(supers) = prop_supers.get(role) {
                for super_role in supers {
                    let sub_node = RLClassExpression::SomeValuesFrom {
                        property: role.clone(),
                        filler: Box::new(filler.clone()),
                    };
                    if !present.contains(&sub_node) {
                        continue;
                    }
                    let super_node = RLClassExpression::SomeValuesFrom {
                        property: super_role.clone(),
                        filler: Box::new(filler.clone()),
                    };
                    if has_domain {
                        new_edges.push((
                            super_node.clone(),
                            RLClassExpression::SomeValuesFrom {
                                property: super_role.clone(),
                                filler: Box::new(top()),
                            },
                        ));
                    }
                    new_edges.push((sub_node, super_node));
                }
            }
        }
        for (role, filler) in &forall_nodes {
            if let Some(supers) = prop_supers.get(role) {
                for super_role in supers {
                    // `∀S.C ⊑ ∀R.C` for `R ⊑ S` (contravariant in the property).
                    let super_node = RLClassExpression::AllValuesFrom {
                        property: super_role.clone(),
                        filler: Box::new(filler.clone()),
                    };
                    if !present.contains(&super_node) {
                        continue;
                    }
                    new_edges.push((
                        super_node,
                        RLClassExpression::AllValuesFrom {
                            property: role.clone(),
                            filler: Box::new(filler.clone()),
                        },
                    ));
                }
            }
        }

        // ── 4. Filler monotonicity: `C ⊑ D` ⇒ `∃R.C ⊑ ∃R.D`, `∀R.C ⊑ ∀R.D` ─
        for (sub, sup) in &named_pairs {
            for (role, _) in &exists_nodes {
                let from = RLClassExpression::SomeValuesFrom {
                    property: role.clone(),
                    filler: Box::new(sub.clone()),
                };
                if present.contains(&from) {
                    new_edges.push((
                        from,
                        RLClassExpression::SomeValuesFrom {
                            property: role.clone(),
                            filler: Box::new(sup.clone()),
                        },
                    ));
                }
            }
            for (role, _) in &forall_nodes {
                let from = RLClassExpression::AllValuesFrom {
                    property: role.clone(),
                    filler: Box::new(sub.clone()),
                };
                if present.contains(&from) {
                    new_edges.push((
                        from,
                        RLClassExpression::AllValuesFrom {
                            property: role.clone(),
                            filler: Box::new(sup.clone()),
                        },
                    ));
                }
            }
        }

        for (sub, sup) in new_edges {
            self.add_class_inclusion(sub, sup);
        }
    }

    /// Add a range axiom
    pub fn add_range(&mut self, property: ObjectPropertyExpression, range: RLClassExpression) {
        self.ranges.entry(property).or_default().insert(range);
    }

    /// Compute transitive closure
    pub fn compute_transitive_closure(&mut self) {
        // Compute transitive closure of class inclusions
        let classes: Vec<_> = self.class_inclusions.keys().cloned().collect();

        loop {
            let mut changed = false;

            for sub in &classes {
                if let Some(supers) = self.class_inclusions.get(sub).cloned() {
                    for sup in &supers {
                        if let Some(super_supers) = self.class_inclusions.get(sup).cloned() {
                            for super_sup in super_supers {
                                if self
                                    .class_inclusions
                                    .entry(sub.clone())
                                    .or_default()
                                    .insert(super_sup)
                                {
                                    changed = true;
                                }
                            }
                        }
                    }
                }
            }

            if !changed {
                break;
            }
        }
    }

    /// Get all subsumptions
    #[must_use]
    pub fn get_all_subsumptions(&self) -> &HashMap<RLClassExpression, HashSet<RLClassExpression>> {
        &self.class_inclusions
    }

    /// Get superclasses of a class
    pub fn get_superclasses(&self, class: &RLClassExpression) -> HashSet<RLClassExpression> {
        self.class_inclusions
            .get(class)
            .cloned()
            .unwrap_or_else(HashSet::new)
    }

    /// Get domains of a property
    pub fn get_domains(&self, property: &ObjectPropertyExpression) -> HashSet<RLClassExpression> {
        self.domains
            .get(property)
            .cloned()
            .unwrap_or_else(HashSet::new)
    }

    /// Get ranges of a property
    pub fn get_ranges(&self, property: &ObjectPropertyExpression) -> HashSet<RLClassExpression> {
        self.ranges
            .get(property)
            .cloned()
            .unwrap_or_else(HashSet::new)
    }
}

/// Forward-chaining rule engine
#[derive(Debug)]
pub struct ForwardChainingEngine {
    /// Maximum iterations
    max_iterations: usize,
    /// Rules fired counter
    rules_fired: usize,
}

impl Default for ForwardChainingEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl ForwardChainingEngine {
    /// Create a new forward-chaining engine
    #[must_use]
    pub fn new() -> Self {
        Self {
            max_iterations: 10000,
            rules_fired: 0,
        }
    }

    /// Run forward-chaining until fixpoint
    pub fn run_forward_chaining(
        &mut self,
        axioms: &[RLAxiom],
        kb: &mut MaterializedKnowledgeBase,
        tbox: &TBoxHierarchy,
    ) -> Result<usize> {
        let mut iteration = 0;

        loop {
            iteration += 1;
            if iteration > self.max_iterations {
                return Err(Error::reasoning(format!(
                    "Forward chaining exceeded maximum iterations: {}",
                    self.max_iterations
                )));
            }

            let mut facts_added = false;

            // Structural rules first
            facts_added |= self.apply_has_value_rule(kb, tbox)?;
            facts_added |= self.apply_some_values_from_rule(kb, tbox)?;
            facts_added |= self.apply_all_values_from_rule(kb, tbox)?;
            facts_added |= self.apply_intersection_rule(kb, tbox)?;
            // Property rules
            facts_added |= self.apply_property_chain_rule(kb, axioms)?;
            facts_added |= self.apply_transitive_rule(kb, axioms)?;
            facts_added |= self.apply_symmetric_rule(kb, axioms)?;
            facts_added |= self.apply_inverse_property_rule(kb, tbox)?;
            facts_added |= self.apply_reflexive_property_rule(kb, tbox)?;
            // Class hierarchy
            facts_added |= self.apply_subclass_rule(kb, tbox)?;
            facts_added |= self.apply_domain_rule(kb, tbox)?;
            facts_added |= self.apply_range_rule(kb, tbox)?;
            // Identity / equality
            facts_added |= self.apply_same_as_rule(kb)?;
            facts_added |= self.apply_functional_property_rule(kb, tbox)?;

            if !facts_added {
                break;
            }
        }

        Ok(iteration)
    }

    /// Apply subclass rule: C(x) ∧ C ⊑ D ⟹ D(x)
    fn apply_subclass_rule(
        &mut self,
        kb: &mut MaterializedKnowledgeBase,
        tbox: &TBoxHierarchy,
    ) -> Result<bool> {
        let mut new_facts = Vec::new();

        for (individual, classes) in &kb.class_assertions {
            for class in classes {
                for superclass in tbox.get_superclasses(class) {
                    new_facts.push((individual.clone(), superclass));
                }
            }
        }

        let mut added = false;
        for (individual, class) in new_facts {
            if kb.add_class_assertion(individual, class) {
                added = true;
                self.rules_fired += 1;
            }
        }

        Ok(added)
    }

    /// Apply domain rule: P(x, y) ∧ dom(P) = C ⟹ C(x)
    fn apply_domain_rule(
        &mut self,
        kb: &mut MaterializedKnowledgeBase,
        tbox: &TBoxHierarchy,
    ) -> Result<bool> {
        let mut new_facts = Vec::new();

        for (subject, property) in kb.object_property_assertions.keys() {
            for domain_class in tbox.get_domains(property) {
                new_facts.push((subject.clone(), domain_class));
            }
        }

        let mut added = false;
        for (individual, class) in new_facts {
            if kb.add_class_assertion(individual, class) {
                added = true;
                self.rules_fired += 1;
            }
        }

        Ok(added)
    }

    /// Apply range rule: P(x, y) ∧ range(P) = C ⟹ C(y)
    fn apply_range_rule(
        &mut self,
        kb: &mut MaterializedKnowledgeBase,
        tbox: &TBoxHierarchy,
    ) -> Result<bool> {
        let mut new_facts = Vec::new();

        for ((_, property), objects) in &kb.object_property_assertions {
            for range_class in tbox.get_ranges(property) {
                for object in objects {
                    new_facts.push((object.clone(), range_class.clone()));
                }
            }
        }

        let mut added = false;
        for (individual, class) in new_facts {
            if kb.add_class_assertion(individual, class) {
                added = true;
                self.rules_fired += 1;
            }
        }

        Ok(added)
    }

    /// Apply property chain rule: P1 ∘ P2 ⊆ P3 → P1(x,y) ∧ P2(y,z) ⟹ P3(x,z)
    fn apply_property_chain_rule(
        &mut self,
        kb: &mut MaterializedKnowledgeBase,
        axioms: &[RLAxiom],
    ) -> Result<bool> {
        let mut new_facts = Vec::new();
        let chains: Vec<(Vec<ObjectPropertyExpression>, ObjectPropertyExpression)> = axioms
            .iter()
            .filter_map(|ax| match ax {
                RLAxiom::PropertyChain {
                    chain,
                    superproperty,
                } => Some((chain.clone(), superproperty.clone())),
                _ => None,
            })
            .collect();

        for (chain, sup) in &chains {
            if chain.len() != 2 {
                continue;
            }
            let p1 = &chain[0];
            let p2 = &chain[1];
            let pairs1: Vec<_> = kb
                .object_property_assertions
                .iter()
                .filter(|((_, p), _)| p == p1)
                .flat_map(|((s, _), objs)| objs.iter().map(move |o| (s.clone(), o.clone())))
                .collect();
            let pairs2: Vec<_> = kb
                .object_property_assertions
                .iter()
                .filter(|((_, p), _)| p == p2)
                .flat_map(|((s, _), objs)| objs.iter().map(move |o| (s.clone(), o.clone())))
                .collect();
            for (x, y) in &pairs1 {
                for (y2, z) in &pairs2 {
                    if y == y2 {
                        new_facts.push((x.clone(), sup.clone(), z.clone()));
                    }
                }
            }
        }

        let mut added = false;
        for (s, p, o) in new_facts {
            if kb.add_object_property_assertion(s, p, o) {
                added = true;
                self.rules_fired += 1;
            }
        }
        Ok(added)
    }

    /// Apply hasValue rule: ∃p.{v}(C) → P(x,v) where x:C
    fn apply_has_value_rule(
        &mut self,
        kb: &mut MaterializedKnowledgeBase,
        tbox: &TBoxHierarchy,
    ) -> Result<bool> {
        let mut new_facts = Vec::new();

        for (named_class, property, value_ind) in &tbox.has_value_defs {
            for ((subj, prop), objects) in &kb.object_property_assertions {
                if prop == property && objects.contains(value_ind) {
                    new_facts.push((subj.clone(), named_class.clone()));
                }
            }
        }

        let mut added = false;
        for (ind, cls) in new_facts {
            if kb.add_class_assertion(ind, cls) {
                added = true;
                self.rules_fired += 1;
            }
        }
        Ok(added)
    }

    /// Apply someValuesFrom rule: ∃p.D(C) → P(x,y) ∧ y:D ⟹ x:C
    fn apply_some_values_from_rule(
        &mut self,
        kb: &mut MaterializedKnowledgeBase,
        tbox: &TBoxHierarchy,
    ) -> Result<bool> {
        let mut new_facts = Vec::new();

        for (named_class, property, filler) in &tbox.some_values_from_defs {
            for ((subj, prop), objects) in &kb.object_property_assertions {
                if prop == property {
                    for obj in objects {
                        let obj_classes = kb.get_classes(obj);
                        if obj_classes.contains(filler) {
                            new_facts.push((subj.clone(), named_class.clone()));
                        }
                    }
                }
            }
        }

        let mut added = false;
        for (ind, cls) in new_facts {
            if kb.add_class_assertion(ind, cls) {
                added = true;
                self.rules_fired += 1;
            }
        }
        Ok(added)
    }

    /// Apply allValuesFrom rule: ∀p.D, P(x,y) ∧ x:C ⟹ y:D
    fn apply_all_values_from_rule(
        &mut self,
        kb: &mut MaterializedKnowledgeBase,
        tbox: &TBoxHierarchy,
    ) -> Result<bool> {
        let mut new_facts = Vec::new();

        for (named_class, property, filler) in &tbox.all_values_from_defs {
            // Find all subjects that are instances of named_class
            let subjects = kb.get_instances_of_rl_class(named_class);
            for subj in &subjects {
                let key = (subj.clone(), property.clone());
                if let Some(objects) = kb.object_property_assertions.get(&key) {
                    for obj in objects.clone() {
                        new_facts.push((obj.clone(), filler.clone()));
                    }
                }
            }
        }

        let mut added = false;
        for (ind, cls) in new_facts {
            if kb.add_class_assertion(ind, cls) {
                added = true;
                self.rules_fired += 1;
            }
        }
        Ok(added)
    }

    /// Apply intersection rule: C ≡ D1 ⊓ D2 ⊓ …, x:D1 ∧ x:D2 ∧ … ⟹ x:C
    fn apply_intersection_rule(
        &mut self,
        kb: &mut MaterializedKnowledgeBase,
        tbox: &TBoxHierarchy,
    ) -> Result<bool> {
        let mut new_facts = Vec::new();

        for (named_class, members) in &tbox.intersection_defs {
            for (ind, classes) in &kb.class_assertions {
                if members.iter().all(|m| classes.contains(m)) {
                    new_facts.push((ind.clone(), named_class.clone()));
                }
            }
        }

        let mut added = false;
        for (ind, cls) in new_facts {
            if kb.add_class_assertion(ind, cls) {
                added = true;
                self.rules_fired += 1;
            }
        }
        Ok(added)
    }

    /// Apply inverse property rule: InvOf(P,Q), P(x,y) ⟹ Q(y,x)
    fn apply_inverse_property_rule(
        &mut self,
        kb: &mut MaterializedKnowledgeBase,
        tbox: &TBoxHierarchy,
    ) -> Result<bool> {
        let mut new_facts = Vec::new();

        for (prop, inverse) in &tbox.inverse_properties {
            for ((subj, p), objects) in &kb.object_property_assertions {
                if p == prop {
                    for obj in objects {
                        new_facts.push((obj.clone(), inverse.clone(), subj.clone()));
                    }
                }
            }
        }

        let mut added = false;
        for (s, p, o) in new_facts {
            if kb.add_object_property_assertion(s, p, o) {
                added = true;
                self.rules_fired += 1;
            }
        }
        Ok(added)
    }

    /// Apply reflexive property rule: ReflexiveObjectProperty(P), x:owl:Thing ⟹ P(x,x)
    fn apply_reflexive_property_rule(
        &mut self,
        kb: &mut MaterializedKnowledgeBase,
        tbox: &TBoxHierarchy,
    ) -> Result<bool> {
        if tbox.reflexive_properties.is_empty() {
            return Ok(false);
        }
        let all_inds: Vec<Individual> = kb.get_all_individuals().into_iter().collect();
        let mut added = false;
        for prop in &tbox.reflexive_properties {
            for ind in &all_inds {
                if kb.add_object_property_assertion(ind.clone(), prop.clone(), ind.clone()) {
                    added = true;
                    self.rules_fired += 1;
                }
            }
        }
        Ok(added)
    }

    /// Apply sameAs rule: SameAs(a,b), a:C ⟹ b:C; P(a,x) ⟹ P(b,x); P(x,a) ⟹ P(x,b)
    fn apply_same_as_rule(&mut self, kb: &mut MaterializedKnowledgeBase) -> Result<bool> {
        let mut new_class_facts = Vec::new();
        let mut new_prop_facts = Vec::new();

        for (ind, partners) in kb.same_as_iter_pairs() {
            let ind_classes = kb.get_classes(&ind).into_iter().collect::<Vec<_>>();
            for partner in &partners {
                for cls in &ind_classes {
                    new_class_facts.push((partner.clone(), cls.clone()));
                }
            }
            // also propagate property assertions
            let ind_as_subj: Vec<_> = kb
                .object_property_assertions
                .iter()
                .filter(|((s, _), _)| s == &ind)
                .flat_map(|((_, p), objs)| objs.iter().map(move |o| (p.clone(), o.clone())))
                .collect();
            for partner in &partners {
                for (prop, obj) in &ind_as_subj {
                    new_prop_facts.push((partner.clone(), prop.clone(), obj.clone()));
                }
            }
        }

        let mut added = false;
        for (ind, cls) in new_class_facts {
            if kb.add_class_assertion(ind, cls) {
                added = true;
                self.rules_fired += 1;
            }
        }
        for (s, p, o) in new_prop_facts {
            if kb.add_object_property_assertion(s, p, o) {
                added = true;
                self.rules_fired += 1;
            }
        }
        Ok(added)
    }

    /// Apply functional property rule: Func(P), P(x,y), P(x,z) ⟹ SameAs(y,z)
    fn apply_functional_property_rule(
        &mut self,
        kb: &mut MaterializedKnowledgeBase,
        tbox: &TBoxHierarchy,
    ) -> Result<bool> {
        let mut new_same_as = Vec::new();

        for prop in &tbox.functional_properties {
            // Group objects by subject
            let mut by_subject: HashMap<Individual, Vec<Individual>> = HashMap::new();
            for ((subj, p), objects) in &kb.object_property_assertions {
                if p == prop {
                    let entry = by_subject.entry(subj.clone()).or_default();
                    for obj in objects {
                        entry.push(obj.clone());
                    }
                }
            }
            for objects in by_subject.values() {
                if objects.len() >= 2 {
                    let canonical = objects[0].clone();
                    for other in objects.iter().skip(1) {
                        new_same_as.push((canonical.clone(), other.clone()));
                    }
                }
            }
        }

        let mut added = false;
        for (a, b) in new_same_as {
            if kb.add_same_as(a, b) {
                added = true;
                self.rules_fired += 1;
            }
        }
        Ok(added)
    }

    /// Apply transitive rule: P(x, y) ∧ P(y, z) ∧ Trans(P) ⟹ P(x, z)
    fn apply_transitive_rule(
        &mut self,
        kb: &mut MaterializedKnowledgeBase,
        axioms: &[RLAxiom],
    ) -> Result<bool> {
        let mut new_facts = Vec::new();

        // Find transitive properties
        let transitive_props: HashSet<_> = axioms
            .iter()
            .filter_map(|ax| match ax {
                RLAxiom::TransitiveProperty { property } => Some(property.clone()),
                _ => None,
            })
            .collect();

        // Apply transitivity
        for prop in transitive_props {
            let assertions: Vec<_> = kb
                .object_property_assertions
                .iter()
                .filter(|((_, p), _)| p == &prop)
                .flat_map(|((subj, _), objs)| {
                    objs.iter().map(move |obj| (subj.clone(), obj.clone()))
                })
                .collect();

            for (x, y) in &assertions {
                for (y2, z) in &assertions {
                    if y == y2 {
                        new_facts.push((x.clone(), prop.clone(), z.clone()));
                    }
                }
            }
        }

        let mut added = false;
        for (subject, property, object) in new_facts {
            if kb.add_object_property_assertion(subject, property, object) {
                added = true;
                self.rules_fired += 1;
            }
        }

        Ok(added)
    }

    /// Apply symmetric rule: P(x, y) ∧ Sym(P) ⟹ P(y, x)
    fn apply_symmetric_rule(
        &mut self,
        kb: &mut MaterializedKnowledgeBase,
        axioms: &[RLAxiom],
    ) -> Result<bool> {
        let mut new_facts = Vec::new();

        // Find symmetric properties
        let symmetric_props: HashSet<_> = axioms
            .iter()
            .filter_map(|ax| match ax {
                RLAxiom::SymmetricProperty { property } => Some(property.clone()),
                _ => None,
            })
            .collect();

        // Apply symmetry
        for ((subject, property), objects) in &kb.object_property_assertions {
            if symmetric_props.contains(property) {
                for object in objects {
                    new_facts.push((object.clone(), property.clone(), subject.clone()));
                }
            }
        }

        let mut added = false;
        for (subject, property, object) in new_facts {
            if kb.add_object_property_assertion(subject, property, object) {
                added = true;
                self.rules_fired += 1;
            }
        }

        Ok(added)
    }
}

/// Statistics for RL reasoning
#[derive(Debug, Default)]
pub struct RLStatistics {
    /// Time spent on initialization
    pub initialization_time: std::time::Duration,
    /// Time spent on materialization
    pub materialization_time: std::time::Duration,
    /// Number of materialization iterations
    pub materialization_iterations: usize,
    /// Number of materialized facts
    pub materialized_facts: usize,
    /// Number of rules fired
    pub rules_fired: usize,
}
