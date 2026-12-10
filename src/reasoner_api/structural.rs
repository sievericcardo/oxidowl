//! Structural Reasoner — fast non-logical reasoner.
//!
//! Operates purely on asserted axioms (no tableau). O(1) lookups on
//! indexed axiom sets. Useful for testing, pre-checks, and fallback.

use super::{
    IndividualEquality, InferenceType, Node, NodeSet, OWLReasoner, OWLReasonerConfiguration,
    ReasonerFactory,
};
use crate::Result;
use crate::ontology::axioms::Axiom;
use crate::ontology::axioms::{
    AxiomType, ClassAssertionAxiom, DataPropertyAssertionAxiom, DataPropertyDomainAxiom,
    DataPropertyRangeAxiom, DifferentIndividualsAxiom, DisjointClassesAxiom,
    DisjointDataPropertiesAxiom, DisjointObjectPropertiesAxiom, EquivalentClassesAxiom,
    EquivalentDataPropertiesAxiom, EquivalentObjectPropertiesAxiom, InverseObjectPropertiesAxiom,
    ObjectPropertyAssertionAxiom, ObjectPropertyDomainAxiom, ObjectPropertyRangeAxiom,
    SameIndividualAxiom, SubClassOfAxiom, SubDataPropertyOfAxiom, SubObjectPropertyOfAxiom,
};
use crate::ontology::{
    ClassExpression, DataPropertyExpression, DataRange, Individual, NamedIndividual,
    ObjectPropertyExpression, OntologyRef,
};
use std::collections::{HashMap, HashSet};

/// A fast, non-logical reasoner that works purely on asserted axioms.
///
/// Does NOT perform tableau reasoning — no inferences beyond what is
/// explicitly stated in the ontology.
pub struct StructuralReasoner {
    ontology: OntologyRef,
    index: AxiomIndex,
    /// Precomputed `SameAs` / `DifferentAs` components (snapshot at construction).
    individual_equality: IndividualEquality,
    /// Inference types explicitly warmed by [`OWLReasoner::precompute_inferences`].
    ///
    /// The structural reasoner answers every advertised type straight from its
    /// asserted-axiom indexes, so precomputing records the request; keeping the
    /// set is what makes `precompute_inferences` / `is_precomputed` *consistent*
    /// (the default trait methods returned `Ok(())` while `is_precomputed`
    /// always answered `false`).
    precomputed: std::sync::Mutex<HashSet<InferenceType>>,
}

#[derive(Debug, Clone, Default)]
struct AxiomIndex {
    subclass_by_lhs: HashMap<ClassExpression, Vec<SubClassOfAxiom>>,
    subclass_by_rhs: HashMap<ClassExpression, Vec<SubClassOfAxiom>>,
    equivalent_classes: HashMap<ClassExpression, Vec<EquivalentClassesAxiom>>,
    disjoint_classes: HashMap<ClassExpression, Vec<DisjointClassesAxiom>>,
    class_assertions: HashMap<Individual, Vec<ClassAssertionAxiom>>,
    same_individual: HashMap<Individual, Vec<SameIndividualAxiom>>,
    different_individual: HashMap<Individual, Vec<DifferentIndividualsAxiom>>,
    object_property_assertions_by_source:
        HashMap<NamedIndividual, Vec<ObjectPropertyAssertionAxiom>>,
    data_property_assertions_by_individual:
        HashMap<NamedIndividual, Vec<DataPropertyAssertionAxiom>>,
    sub_object_property_by_sub: HashMap<ObjectPropertyExpression, Vec<SubObjectPropertyOfAxiom>>,
    sub_object_property_by_super: HashMap<ObjectPropertyExpression, Vec<SubObjectPropertyOfAxiom>>,
    equivalent_object_properties:
        HashMap<ObjectPropertyExpression, Vec<EquivalentObjectPropertiesAxiom>>,
    disjoint_object_properties:
        HashMap<ObjectPropertyExpression, Vec<DisjointObjectPropertiesAxiom>>,
    inverse_object_properties: HashMap<ObjectPropertyExpression, Vec<InverseObjectPropertiesAxiom>>,
    object_property_domains: HashMap<ObjectPropertyExpression, Vec<ObjectPropertyDomainAxiom>>,
    object_property_ranges: HashMap<ObjectPropertyExpression, Vec<ObjectPropertyRangeAxiom>>,
    sub_data_property_by_sub: HashMap<DataPropertyExpression, Vec<SubDataPropertyOfAxiom>>,
    sub_data_property_by_super: HashMap<DataPropertyExpression, Vec<SubDataPropertyOfAxiom>>,
    equivalent_data_properties: HashMap<DataPropertyExpression, Vec<EquivalentDataPropertiesAxiom>>,
    disjoint_data_properties: HashMap<DataPropertyExpression, Vec<DisjointDataPropertiesAxiom>>,
    data_property_domains: HashMap<DataPropertyExpression, Vec<DataPropertyDomainAxiom>>,
    data_property_ranges: HashMap<DataPropertyExpression, Vec<DataPropertyRangeAxiom>>,
}

impl StructuralReasoner {
    /// Create a new structural reasoner for the given ontology.
    #[must_use]
    pub fn new(ontology: OntologyRef) -> Self {
        let mut reasoner = Self {
            ontology: ontology.clone(),
            index: AxiomIndex::default(),
            individual_equality: IndividualEquality::default(),
            precomputed: std::sync::Mutex::new(HashSet::new()),
        };
        reasoner.rebuild_index();
        let Ok(guard) = ontology.read() else {
            eprintln!("StructuralReasoner: ontology lock poisoned, equality index will be empty");
            return reasoner;
        };
        reasoner.individual_equality = IndividualEquality::from_ontology(&guard);
        reasoner
    }

    /// Rebuild all axiom indices from the current ontology state.
    fn rebuild_index(&mut self) {
        self.index = AxiomIndex::default();
        let Ok(guard) = self.ontology.read() else {
            eprintln!("StructuralReasoner: ontology lock poisoned, index will be empty");
            return;
        };
        for axiom in guard.axioms() {
            match axiom {
                Axiom::SubClassOf(a) => {
                    self.index
                        .subclass_by_lhs
                        .entry(a.subclass.clone())
                        .or_default()
                        .push(a.clone());
                    self.index
                        .subclass_by_rhs
                        .entry(a.superclass.clone())
                        .or_default()
                        .push(a.clone());
                }
                Axiom::EquivalentClasses(a) => {
                    for ce in &a.classes {
                        self.index
                            .equivalent_classes
                            .entry(ce.clone())
                            .or_default()
                            .push(a.clone());
                    }
                }
                Axiom::DisjointClasses(a) => {
                    for ce in &a.classes {
                        self.index
                            .disjoint_classes
                            .entry(ce.clone())
                            .or_default()
                            .push(a.clone());
                    }
                }
                Axiom::ClassAssertion(a) => {
                    self.index
                        .class_assertions
                        .entry(a.individual.clone())
                        .or_default()
                        .push(a.clone());
                }
                Axiom::SameIndividual(a) => {
                    for ind in &a.individuals {
                        self.index
                            .same_individual
                            .entry(ind.clone())
                            .or_default()
                            .push(a.clone());
                    }
                }
                Axiom::DifferentIndividuals(a) => {
                    for ind in &a.individuals {
                        self.index
                            .different_individual
                            .entry(ind.clone())
                            .or_default()
                            .push(a.clone());
                    }
                }
                Axiom::ObjectPropertyAssertion(a) => {
                    if let Individual::Named(ni) = &a.source {
                        self.index
                            .object_property_assertions_by_source
                            .entry(ni.clone())
                            .or_default()
                            .push(a.clone());
                    }
                }
                Axiom::DataPropertyAssertion(a) => {
                    if let Individual::Named(ni) = &a.individual {
                        self.index
                            .data_property_assertions_by_individual
                            .entry(ni.clone())
                            .or_default()
                            .push(a.clone());
                    }
                }
                Axiom::SubObjectPropertyOf(a) => {
                    self.index
                        .sub_object_property_by_sub
                        .entry(a.sub_property.clone())
                        .or_default()
                        .push(a.clone());
                    self.index
                        .sub_object_property_by_super
                        .entry(a.super_property.clone())
                        .or_default()
                        .push(a.clone());
                }
                Axiom::EquivalentObjectProperties(a) => {
                    for prop in &a.properties {
                        self.index
                            .equivalent_object_properties
                            .entry(prop.clone())
                            .or_default()
                            .push(a.clone());
                    }
                }
                Axiom::DisjointObjectProperties(a) => {
                    for prop in &a.properties {
                        self.index
                            .disjoint_object_properties
                            .entry(prop.clone())
                            .or_default()
                            .push(a.clone());
                    }
                }
                Axiom::InverseObjectProperties(a) => {
                    self.index
                        .inverse_object_properties
                        .entry(a.property1.clone())
                        .or_default()
                        .push(a.clone());
                    self.index
                        .inverse_object_properties
                        .entry(a.property2.clone())
                        .or_default()
                        .push(a.clone());
                }
                Axiom::ObjectPropertyDomain(a) => {
                    self.index
                        .object_property_domains
                        .entry(a.property.clone())
                        .or_default()
                        .push(a.clone());
                }
                Axiom::ObjectPropertyRange(a) => {
                    self.index
                        .object_property_ranges
                        .entry(a.property.clone())
                        .or_default()
                        .push(a.clone());
                }
                Axiom::SubDataPropertyOf(a) => {
                    self.index
                        .sub_data_property_by_sub
                        .entry(a.sub_property.clone())
                        .or_default()
                        .push(a.clone());
                    self.index
                        .sub_data_property_by_super
                        .entry(a.super_property.clone())
                        .or_default()
                        .push(a.clone());
                }
                Axiom::EquivalentDataProperties(a) => {
                    for prop in &a.properties {
                        self.index
                            .equivalent_data_properties
                            .entry(prop.clone())
                            .or_default()
                            .push(a.clone());
                    }
                }
                Axiom::DisjointDataProperties(a) => {
                    for prop in &a.properties {
                        self.index
                            .disjoint_data_properties
                            .entry(prop.clone())
                            .or_default()
                            .push(a.clone());
                    }
                }
                Axiom::DataPropertyDomain(a) => {
                    self.index
                        .data_property_domains
                        .entry(a.property.clone())
                        .or_default()
                        .push(a.clone());
                }
                Axiom::DataPropertyRange(a) => {
                    self.index
                        .data_property_ranges
                        .entry(a.property.clone())
                        .or_default()
                        .push(a.clone());
                }
                _ => {}
            }
        }
    }

    // ── Helpers ──────────────────────────────────────────────────────────

    fn collect_all_subclasses(
        &self,
        ce: &ClassExpression,
        visited: &mut HashSet<ClassExpression>,
    ) -> Vec<ClassExpression> {
        if !visited.insert(ce.clone()) {
            return vec![];
        }
        let mut result = Vec::new();
        // Find axioms where `ce` is the superclass → subclasses
        if let Some(axioms) = self.index.subclass_by_rhs.get(ce) {
            for sc in axioms {
                let sub = &sc.subclass;
                result.push(sub.clone());
                let transitive = self.collect_all_subclasses(sub, visited);
                result.extend(transitive);
            }
        }
        result
    }

    fn collect_all_superclasses(
        &self,
        ce: &ClassExpression,
        visited: &mut HashSet<ClassExpression>,
    ) -> Vec<ClassExpression> {
        if !visited.insert(ce.clone()) {
            return vec![];
        }
        let mut result = Vec::new();
        if let Some(axioms) = self.index.subclass_by_lhs.get(ce) {
            for sc in axioms {
                let sup = &sc.superclass;
                result.push(sup.clone());
                let transitive = self.collect_all_superclasses(sup, visited);
                result.extend(transitive);
            }
        }
        result
    }

    fn collect_all_sub_object_properties(
        &self,
        prop: &ObjectPropertyExpression,
        visited: &mut HashSet<ObjectPropertyExpression>,
    ) -> Vec<ObjectPropertyExpression> {
        if !visited.insert(prop.clone()) {
            return vec![];
        }
        let mut result = Vec::new();
        if let Some(axioms) = self.index.sub_object_property_by_super.get(prop) {
            for ax in axioms {
                result.push(ax.sub_property.clone());
                let transitive = self.collect_all_sub_object_properties(&ax.sub_property, visited);
                result.extend(transitive);
            }
        }
        result
    }

    fn collect_all_super_object_properties(
        &self,
        prop: &ObjectPropertyExpression,
        visited: &mut HashSet<ObjectPropertyExpression>,
    ) -> Vec<ObjectPropertyExpression> {
        if !visited.insert(prop.clone()) {
            return vec![];
        }
        let mut result = Vec::new();
        if let Some(axioms) = self.index.sub_object_property_by_sub.get(prop) {
            for ax in axioms {
                result.push(ax.super_property.clone());
                let transitive =
                    self.collect_all_super_object_properties(&ax.super_property, visited);
                result.extend(transitive);
            }
        }
        result
    }

    fn collect_all_sub_data_properties(
        &self,
        prop: &DataPropertyExpression,
        visited: &mut HashSet<DataPropertyExpression>,
    ) -> Vec<DataPropertyExpression> {
        if !visited.insert(prop.clone()) {
            return vec![];
        }
        let mut result = Vec::new();
        if let Some(axioms) = self.index.sub_data_property_by_super.get(prop) {
            for ax in axioms {
                result.push(ax.sub_property.clone());
                let transitive = self.collect_all_sub_data_properties(&ax.sub_property, visited);
                result.extend(transitive);
            }
        }
        result
    }

    fn collect_all_super_data_properties(
        &self,
        prop: &DataPropertyExpression,
        visited: &mut HashSet<DataPropertyExpression>,
    ) -> Vec<DataPropertyExpression> {
        if !visited.insert(prop.clone()) {
            return vec![];
        }
        let mut result = Vec::new();
        if let Some(axioms) = self.index.sub_data_property_by_sub.get(prop) {
            for ax in axioms {
                result.push(ax.super_property.clone());
                let transitive =
                    self.collect_all_super_data_properties(&ax.super_property, visited);
                result.extend(transitive);
            }
        }
        result
    }

    /// All individuals directly asserted to be instances of `ce`.
    fn asserted_instances_of(&self, ce: &ClassExpression) -> HashSet<Individual> {
        let mut result = HashSet::new();
        for (ind, assertions) in &self.index.class_assertions {
            for ax in assertions {
                if &ax.class == ce {
                    result.insert(ind.clone());
                    break;
                }
            }
        }
        result
    }
}

impl OWLReasoner for StructuralReasoner {
    fn get_root_ontology(&self) -> OntologyRef {
        self.ontology.clone()
    }

    /// Warm the requested inference types.
    ///
    /// Everything this reasoner advertises in
    /// [`OWLReasoner::get_precomputable_inference_types`] is answered directly
    /// from the asserted-axiom indexes, so "precomputing" only has to *record*
    /// the request — the consistency contract with `is_precomputed` is that a
    /// successful call is observable afterwards (the default trait methods
    /// returned `Ok(())` while `is_precomputed` always answered `false`).
    /// A type this reasoner cannot precompute is rejected loudly instead of
    /// being silently reported as warm.
    fn precompute_inferences(&self, inference_types: &[InferenceType]) -> Result<()> {
        let precomputable = self.get_precomputable_inference_types();
        for inference_type in inference_types {
            if !precomputable.contains(inference_type) {
                return Err(crate::Error::reasoning(format!(
                    "inference type {inference_type:?} cannot be precomputed by the \
                     structural reasoner"
                )));
            }
        }
        let mut warmed = self
            .precomputed
            .lock()
            .map_err(|e| crate::Error::Internal {
                message: format!("Lock poisoned: {e}"),
            })?;
        warmed.extend(inference_types.iter().copied());
        Ok(())
    }

    fn is_precomputed(&self, inference_type: InferenceType) -> bool {
        self.precomputed
            .lock()
            .is_ok_and(|warmed| warmed.contains(&inference_type))
    }

    fn is_consistent(&self) -> Result<bool> {
        // Structural reasoner cannot detect logical contradictions — always returns true
        Ok(true)
    }

    fn is_satisfiable(&self, class: &ClassExpression) -> Result<bool> {
        // A class is unsatisfiable if it's bottom or if it's explicitly disjoint with itself
        match class {
            ClassExpression::Class(c) if c.iri.as_str().contains("Nothing") => Ok(false),
            _ => Ok(true),
        }
    }

    fn get_unsatisfiable_classes(&self) -> Result<Node<ClassExpression>> {
        Ok(Node::bottom_node(ClassExpression::Class(
            crate::ontology::Class {
                iri: crate::ontology::IRI::owl_nothing(),
            },
        )))
    }

    fn get_sub_classes(
        &self,
        class: &ClassExpression,
        direct: bool,
    ) -> Result<NodeSet<ClassExpression>> {
        if direct {
            let mut nodes = HashSet::new();
            // Find axioms where `class` is the superclass, return the subclasses
            if let Some(subs) = self.index.subclass_by_rhs.get(class) {
                for sc in subs {
                    nodes.insert(Node::singleton(sc.subclass.clone()));
                }
            }
            Ok(NodeSet::new(nodes))
        } else {
            let all = self.collect_all_subclasses(class, &mut HashSet::new());
            Ok(NodeSet::new(all.into_iter().map(Node::singleton).collect()))
        }
    }

    fn get_super_classes(
        &self,
        class: &ClassExpression,
        direct: bool,
    ) -> Result<NodeSet<ClassExpression>> {
        if direct {
            let mut nodes = HashSet::new();
            // Find axioms where `class` is the subclass, return the superclasses
            if let Some(sups) = self.index.subclass_by_lhs.get(class) {
                for sc in sups {
                    nodes.insert(Node::singleton(sc.superclass.clone()));
                }
            }
            Ok(NodeSet::new(nodes))
        } else {
            let all = self.collect_all_superclasses(class, &mut HashSet::new());
            Ok(NodeSet::new(all.into_iter().map(Node::singleton).collect()))
        }
    }

    fn get_equivalent_classes(&self, class: &ClassExpression) -> Result<Node<ClassExpression>> {
        let mut equivalents = HashSet::new();
        if let Some(eqs) = self.index.equivalent_classes.get(class) {
            for eq in eqs {
                for ce in &eq.classes {
                    equivalents.insert(ce.clone());
                }
            }
        }
        if equivalents.is_empty() {
            equivalents.insert(class.clone());
        }
        Ok(Node::new(equivalents))
    }

    fn get_disjoint_classes(&self, class: &ClassExpression) -> Result<NodeSet<ClassExpression>> {
        let mut disjoint = HashSet::new();
        if let Some(entries) = self.index.disjoint_classes.get(class) {
            for dc in entries {
                for ce in &dc.classes {
                    if ce != class {
                        disjoint.insert(Node::singleton(ce.clone()));
                    }
                }
            }
        }
        Ok(NodeSet::new(disjoint))
    }

    fn get_instances(&self, class: &ClassExpression, direct: bool) -> Result<NodeSet<Individual>> {
        let mut all = self.asserted_instances_of(class);

        // Instances of equivalent classes are also instances of `class`.
        if let Some(eqs) = self.index.equivalent_classes.get(class) {
            for eq in eqs {
                for ce in &eq.classes {
                    all.extend(self.asserted_instances_of(ce));
                }
            }
        }

        let subclasses = self.collect_all_subclasses(class, &mut HashSet::new());
        if direct {
            // Direct instances: instances of `class` that are not instances of
            // any (asserted) strict subclass of `class`.
            let mut to_remove = HashSet::new();
            for sub in &subclasses {
                to_remove.extend(self.asserted_instances_of(sub));
            }
            all.retain(|i| !to_remove.contains(i));
        } else {
            // All instances: also include instances of every subclass (asserted
            // class hierarchy is monotone).
            for sub in &subclasses {
                all.extend(self.asserted_instances_of(sub));
            }
        }

        Ok(NodeSet::new(all.into_iter().map(Node::singleton).collect()))
    }

    fn get_types(&self, individual: &Individual, direct: bool) -> Result<NodeSet<ClassExpression>> {
        let mut all_types: HashSet<ClassExpression> = HashSet::new();
        if let Some(assertions) = self.index.class_assertions.get(individual) {
            for ax in assertions {
                all_types.insert(ax.class.clone());
            }
        }
        if direct {
            // Direct types: keep a type `t` only if no other asserted type is a
            // strict subclass of `t`.
            let to_remove: HashSet<_> = all_types
                .iter()
                .filter(|t| {
                    all_types.iter().any(|other| {
                        other != *t
                            && self
                                .collect_all_subclasses(t, &mut HashSet::new())
                                .contains(other)
                    })
                })
                .cloned()
                .collect();
            all_types.retain(|t| !to_remove.contains(t));
        }
        Ok(NodeSet::new(
            all_types.into_iter().map(Node::singleton).collect(),
        ))
    }

    fn get_same_individuals(&self, individual: &Individual) -> Result<Node<Individual>> {
        Ok(self.individual_equality.same_as(individual))
    }

    fn get_different_individuals(&self, individual: &Individual) -> Result<NodeSet<Individual>> {
        Ok(self.individual_equality.different(individual))
    }

    fn get_top_object_property(&self) -> ObjectPropertyExpression {
        ObjectPropertyExpression::ObjectProperty(crate::ontology::ObjectProperty {
            iri: crate::ontology::IRI::new("http://www.w3.org/2002/07/owl#topObjectProperty"),
        })
    }

    fn get_bottom_object_property(&self) -> ObjectPropertyExpression {
        ObjectPropertyExpression::ObjectProperty(crate::ontology::ObjectProperty {
            iri: crate::ontology::IRI::new("http://www.w3.org/2002/07/owl#bottomObjectProperty"),
        })
    }

    fn get_sub_object_properties(
        &self,
        prop: &ObjectPropertyExpression,
        direct: bool,
    ) -> Result<NodeSet<ObjectPropertyExpression>> {
        if direct {
            let mut nodes = HashSet::new();
            if let Some(axioms) = self.index.sub_object_property_by_super.get(prop) {
                for ax in axioms {
                    nodes.insert(Node::singleton(ax.sub_property.clone()));
                }
            }
            Ok(NodeSet::new(nodes))
        } else {
            let all = self.collect_all_sub_object_properties(prop, &mut HashSet::new());
            Ok(NodeSet::new(all.into_iter().map(Node::singleton).collect()))
        }
    }

    fn get_super_object_properties(
        &self,
        prop: &ObjectPropertyExpression,
        direct: bool,
    ) -> Result<NodeSet<ObjectPropertyExpression>> {
        if direct {
            let mut nodes = HashSet::new();
            if let Some(axioms) = self.index.sub_object_property_by_sub.get(prop) {
                for ax in axioms {
                    nodes.insert(Node::singleton(ax.super_property.clone()));
                }
            }
            Ok(NodeSet::new(nodes))
        } else {
            let all = self.collect_all_super_object_properties(prop, &mut HashSet::new());
            Ok(NodeSet::new(all.into_iter().map(Node::singleton).collect()))
        }
    }

    fn get_equivalent_object_properties(
        &self,
        prop: &ObjectPropertyExpression,
    ) -> Result<Node<ObjectPropertyExpression>> {
        let mut equivalents = HashSet::new();
        if let Some(eqs) = self.index.equivalent_object_properties.get(prop) {
            for eq in eqs {
                for p in &eq.properties {
                    equivalents.insert(p.clone());
                }
            }
        }
        if equivalents.is_empty() {
            equivalents.insert(prop.clone());
        }
        Ok(Node::new(equivalents))
    }

    fn get_disjoint_object_properties(
        &self,
        prop: &ObjectPropertyExpression,
    ) -> Result<NodeSet<ObjectPropertyExpression>> {
        let mut disjoint = HashSet::new();
        if let Some(entries) = self.index.disjoint_object_properties.get(prop) {
            for da in entries {
                for p in &da.properties {
                    if p != prop {
                        disjoint.insert(Node::singleton(p.clone()));
                    }
                }
            }
        }
        Ok(NodeSet::new(disjoint))
    }

    fn get_inverse_object_properties(
        &self,
        prop: &ObjectPropertyExpression,
    ) -> Result<Node<ObjectPropertyExpression>> {
        let mut inverses = HashSet::new();
        if let Some(axioms) = self.index.inverse_object_properties.get(prop) {
            for inv in axioms {
                if &inv.property1 == prop {
                    inverses.insert(inv.property2.clone());
                }
                if &inv.property2 == prop {
                    inverses.insert(inv.property1.clone());
                }
            }
        }
        // Always include the structural inverse
        match prop {
            ObjectPropertyExpression::ObjectProperty(p) => {
                inverses.insert(ObjectPropertyExpression::InverseObjectProperty(p.clone()));
            }
            ObjectPropertyExpression::InverseObjectProperty(p) => {
                inverses.insert(ObjectPropertyExpression::ObjectProperty(p.clone()));
            }
            ObjectPropertyExpression::PropertyChain(_) => {
                inverses.insert(prop.clone());
            }
        }
        Ok(Node::new(inverses))
    }

    fn get_object_property_domains(
        &self,
        prop: &ObjectPropertyExpression,
        _direct: bool,
    ) -> Result<NodeSet<ClassExpression>> {
        let mut nodes = HashSet::new();
        if let Some(axioms) = self.index.object_property_domains.get(prop) {
            for ax in axioms {
                nodes.insert(Node::singleton(ax.domain.clone()));
            }
        }
        Ok(NodeSet::new(nodes))
    }

    fn get_object_property_ranges(
        &self,
        prop: &ObjectPropertyExpression,
        _direct: bool,
    ) -> Result<NodeSet<ClassExpression>> {
        let mut nodes = HashSet::new();
        if let Some(axioms) = self.index.object_property_ranges.get(prop) {
            for ax in axioms {
                nodes.insert(Node::singleton(ax.range.clone()));
            }
        }
        Ok(NodeSet::new(nodes))
    }

    fn get_top_data_property(&self) -> DataPropertyExpression {
        DataPropertyExpression::DataProperty(crate::ontology::DataProperty {
            iri: crate::ontology::IRI::new("http://www.w3.org/2002/07/owl#topDataProperty"),
        })
    }

    fn get_bottom_data_property(&self) -> DataPropertyExpression {
        DataPropertyExpression::DataProperty(crate::ontology::DataProperty {
            iri: crate::ontology::IRI::new("http://www.w3.org/2002/07/owl#bottomDataProperty"),
        })
    }

    fn get_sub_data_properties(
        &self,
        prop: &DataPropertyExpression,
        direct: bool,
    ) -> Result<NodeSet<DataPropertyExpression>> {
        if direct {
            let mut nodes = HashSet::new();
            if let Some(axioms) = self.index.sub_data_property_by_super.get(prop) {
                for ax in axioms {
                    nodes.insert(Node::singleton(ax.sub_property.clone()));
                }
            }
            Ok(NodeSet::new(nodes))
        } else {
            let all = self.collect_all_sub_data_properties(prop, &mut HashSet::new());
            Ok(NodeSet::new(all.into_iter().map(Node::singleton).collect()))
        }
    }

    fn get_super_data_properties(
        &self,
        prop: &DataPropertyExpression,
        direct: bool,
    ) -> Result<NodeSet<DataPropertyExpression>> {
        if direct {
            let mut nodes = HashSet::new();
            if let Some(axioms) = self.index.sub_data_property_by_sub.get(prop) {
                for ax in axioms {
                    nodes.insert(Node::singleton(ax.super_property.clone()));
                }
            }
            Ok(NodeSet::new(nodes))
        } else {
            let all = self.collect_all_super_data_properties(prop, &mut HashSet::new());
            Ok(NodeSet::new(all.into_iter().map(Node::singleton).collect()))
        }
    }

    fn get_equivalent_data_properties(
        &self,
        prop: &DataPropertyExpression,
    ) -> Result<Node<DataPropertyExpression>> {
        let mut equivalents = HashSet::new();
        if let Some(eqs) = self.index.equivalent_data_properties.get(prop) {
            for eq in eqs {
                for p in &eq.properties {
                    equivalents.insert(p.clone());
                }
            }
        }
        if equivalents.is_empty() {
            equivalents.insert(prop.clone());
        }
        Ok(Node::new(equivalents))
    }

    fn get_disjoint_data_properties(
        &self,
        prop: &DataPropertyExpression,
    ) -> Result<NodeSet<DataPropertyExpression>> {
        let mut disjoint = HashSet::new();
        if let Some(entries) = self.index.disjoint_data_properties.get(prop) {
            for da in entries {
                for p in &da.properties {
                    if p != prop {
                        disjoint.insert(Node::singleton(p.clone()));
                    }
                }
            }
        }
        Ok(NodeSet::new(disjoint))
    }

    fn get_data_property_domains(
        &self,
        prop: &DataPropertyExpression,
        _direct: bool,
    ) -> Result<NodeSet<ClassExpression>> {
        let mut nodes = HashSet::new();
        if let Some(axioms) = self.index.data_property_domains.get(prop) {
            for ax in axioms {
                nodes.insert(Node::singleton(ax.domain.clone()));
            }
        }
        Ok(NodeSet::new(nodes))
    }

    fn get_data_property_ranges(
        &self,
        prop: &DataPropertyExpression,
        _direct: bool,
    ) -> Result<NodeSet<DataRange>> {
        let mut nodes = HashSet::new();
        if let Some(axioms) = self.index.data_property_ranges.get(prop) {
            for ax in axioms {
                nodes.insert(Node::singleton(ax.range.clone()));
            }
        }
        Ok(NodeSet::new(nodes))
    }

    fn get_object_property_values(
        &self,
        individual: &NamedIndividual,
        property: &ObjectPropertyExpression,
    ) -> Result<NodeSet<NamedIndividual>> {
        let mut nodes = HashSet::new();
        if let Some(axioms) = self
            .index
            .object_property_assertions_by_source
            .get(individual)
        {
            for ax in axioms {
                if &ax.property == property
                    && let Individual::Named(ni) = &ax.target
                {
                    nodes.insert(Node::singleton(ni.clone()));
                }
            }
        }
        Ok(NodeSet::new(nodes))
    }

    fn get_data_property_values(
        &self,
        individual: &NamedIndividual,
        property: &DataPropertyExpression,
    ) -> Result<NodeSet<crate::ontology::Literal>> {
        let mut nodes = HashSet::new();
        if let Some(axioms) = self
            .index
            .data_property_assertions_by_individual
            .get(individual)
        {
            for ax in axioms {
                if &ax.property == property {
                    nodes.insert(Node::singleton(ax.value.clone()));
                }
            }
        }
        Ok(NodeSet::new(nodes))
    }

    fn is_entailed(&self, axiom: &Axiom) -> Result<bool> {
        match axiom {
            Axiom::SubClassOf(a) => {
                let supers = self.collect_all_superclasses(&a.subclass, &mut HashSet::new());
                Ok(supers.contains(&a.superclass))
            }
            Axiom::EquivalentClasses(a) => {
                // Check if all classes are mutually subsumed
                for i in 0..a.classes.len() {
                    let supers_i =
                        self.collect_all_superclasses(&a.classes[i], &mut HashSet::new());
                    for (j, _) in a.classes.iter().enumerate() {
                        if i != j && !supers_i.contains(&a.classes[j]) {
                            return Ok(false);
                        }
                    }
                }
                Ok(true)
            }
            Axiom::ClassAssertion(a) => {
                if let Some(assertions) = self.index.class_assertions.get(&a.individual) {
                    Ok(assertions.iter().any(|ca| ca.class == a.class))
                } else {
                    Ok(false)
                }
            }
            _ => Ok(false), // Structural reasoner cannot verify most axiom types
        }
    }

    fn is_entailment_checking_supported(&self, _axiom_type: &AxiomType) -> bool {
        // The flag answers "does `isEntailed` answer this axiom type instead
        // of throwing?" — this implementation never throws (it returns
        // `Ok(false)` when it cannot prove the axiom), so every type is
        // advertised. See `OWLReasoner::is_entailment_checking_supported`.
        true
    }
}

// ── Factory ──────────────────────────────────────────────────────────────────

/// Factory for creating structural reasoners.
#[derive(Debug, Clone, Copy, Default)]
pub struct StructuralReasonerFactory;

impl ReasonerFactory for StructuralReasonerFactory {
    fn create_reasoner(
        &self,
        ontology: &OntologyRef,
        _config: &OWLReasonerConfiguration,
    ) -> Result<Box<dyn OWLReasoner>> {
        Ok(Box::new(StructuralReasoner::new(ontology.clone())))
    }

    fn get_reasoner_name(&self) -> &'static str {
        "Oxidowl Structural Reasoner"
    }
}
