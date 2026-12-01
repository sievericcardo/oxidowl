//! Adapter for converting between horned-owl and oxidowl representations
//!
//! This module provides bidirectional conversion between the horned-owl OWL 2 model
//! and oxidowl's extended model that supports RDF-star (RDF 1.2) features.
//!
//! # RDF-star Support
//!
//! The adapter handles quoted triples (RDF-star) through automatic reification when
//! converting to horned-owl (which doesn't support RDF-star natively). This ensures
//! compatibility with existing OWL 2 tools while preserving the semantics of quoted triples.
//!
//! ## Reification
//!
//! When converting a quoted triple `<< :s :p :o >>` to RDF 1.1, it becomes:
//!
//! ```text
//! _:bn rdf:type rdf:Statement .
//! _:bn rdf:subject :s .
//! _:bn rdf:predicate :p .
//! _:bn rdf:object :o .
//! ```
//!
//! This allows RDF-star statements to be represented in RDF 1.1-compatible form.
//!
//! ## RDF Compatibility Modes
//!
//! The adapter supports two modes:
//!
//! - **RDF 1.1 Mode (default)**: Automatically reifies quoted triples for maximum compatibility
//! - **RDF 1.2 Mode**: Preserves quoted triples natively (requires RDF-star-aware tools)
//!
//! # Example Usage
//!
//! ```rust
//! use oxidowl::adapter::{HornedOwlAdapter};
//! use oxidowl::semantics::{RdfTerm, Triple};
//!
//! # fn example() -> oxidowl::Result<()> {
//! // Create adapter in RDF 1.1 compatibility mode
//! let mut adapter = HornedOwlAdapter::new();
//!
//! // Create a quoted triple: << :alice :knows :bob >>
//! let alice = RdfTerm::iri("http://example.org/alice")?;
//! let knows = RdfTerm::iri("http://example.org/knows")?;
//! let bob = RdfTerm::iri("http://example.org/bob")?;
//!
//! let inner_triple = Triple::new(alice, knows, bob);
//! let quoted_triple = RdfTerm::QuotedTriple(Box::new(inner_triple));
//!
//! // Convert to RDF 1.1 (automatically reified)
//! let (reified_term, reification_triples) = adapter.reify_rdf_term(&quoted_triple)?;
//!
//! // reified_term is now a blank node
//! // reification_triples contains 4 triples expressing the reification
//!
//! // Create a statement about the quoted triple:
//! // << :alice :knows :bob >> :certainty 0.95
//! let certainty = RdfTerm::iri("http://example.org/certainty")?;
//! let value = RdfTerm::Literal {
//!     value: "0.95".to_string(),
//!     datatype: None,
//!     language: None,
//!     direction: None,
//! };
//!
//! let meta_triple = Triple::new(quoted_triple, certainty, value);
//!
//! // Convert to RDF 1.1
//! let rdf11_triples = adapter.convert_triple_to_rdf11(&meta_triple)?;
//!
//! // rdf11_triples now contains:
//! // 1. _:bn :certainty 0.95  (the main triple with blank node)
//! // 2-5. Four reification triples
//!
//! # Ok(())
//! # }
//! ```
//!
//! # Nested Quoted Triples
//!
//! The adapter supports arbitrary nesting of quoted triples. For example:
//!
//! ```text
//! << << :alice :knows :bob >> :certainty 0.95 >> :source :survey2023
//! ```
//!
//! This is recursively reified, with each level creating its own blank node and
//! reification triples.
//!
//! # Future Work
//!
//! - **Dereification**: Converting RDF 1.1 reification patterns back to quoted triples
//! - **Performance optimization**: Caching reification patterns for repeated conversions
//! - **Full horned-owl integration**: Complete bidirectional conversion of complex axioms

use crate::Result;
use crate::ontology::{Class, IRI, axioms::AxiomId};
use crate::semantics::{RdfTerm, Triple};
use std::collections::HashMap;

#[cfg(test)]
use url::Url;

/// Trait for components that support RDF-star features
///
/// This trait marks components that can handle quoted triples and other RDF-star
/// constructs natively. Components that don't implement this trait should receive
/// RDF 1.1-compatible data (with quoted triples reified).
pub trait RdfStarCapable {
    /// Returns true if this component supports RDF-star natively
    fn supports_rdf_star(&self) -> bool;

    /// Returns the maximum nesting depth supported (0 = no nesting)
    fn max_nesting_depth(&self) -> usize;
}

/// Adapter for converting between horned-owl and oxidowl representations
///
/// This adapter handles bidirectional conversion between horned-owl's OWL 2 model
/// and oxidowl's extended model that supports RDF-star features. When converting
/// to horned-owl (which doesn't support RDF-star), quoted triples are automatically
/// reified using standard RDF reification vocabulary.
pub struct HornedOwlAdapter {
    iri_cache: HashMap<String, IRI>,
    #[allow(dead_code)]
    axiom_counter: u64,
    /// Counter for generating unique blank node identifiers during reification
    blank_node_counter: u64,
    /// If true, automatically reify quoted triples when converting to horned-owl
    /// If false, attempt to preserve quoted triples (may fail if target doesn't support)
    rdf11_mode: bool,
}

impl Default for HornedOwlAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl HornedOwlAdapter {
    #[must_use]
    pub fn new() -> Self {
        Self {
            iri_cache: HashMap::new(),
            axiom_counter: 0,
            blank_node_counter: 0,
            rdf11_mode: true, // Default to RDF 1.1 compatibility mode
        }
    }

    /// Create a new adapter with specific RDF mode
    ///
    /// # Arguments
    /// * `rdf11_mode` - If true, automatically reify quoted triples for RDF 1.1 compatibility
    #[must_use]
    pub fn with_rdf_mode(rdf11_mode: bool) -> Self {
        Self {
            iri_cache: HashMap::new(),
            axiom_counter: 0,
            blank_node_counter: 0,
            rdf11_mode,
        }
    }

    /// Set RDF compatibility mode
    pub fn set_rdf11_mode(&mut self, enabled: bool) {
        self.rdf11_mode = enabled;
    }

    /// Check if adapter is in RDF 1.1 compatibility mode
    #[must_use]
    pub fn is_rdf11_mode(&self) -> bool {
        self.rdf11_mode
    }

    /// Generate a unique blank node identifier for reification
    fn next_blank_node_id(&mut self) -> String {
        self.blank_node_counter += 1;
        format!("_:reify{}", self.blank_node_counter)
    }

    #[allow(dead_code)]
    fn next_axiom_id(&mut self) -> AxiomId {
        self.axiom_counter += 1;
        self.axiom_counter
    }

    /// Convert horned-owl IRI to oxidowl IRI
    pub fn convert_iri(&mut self, horned_iri: &horned_owl::model::IRI<String>) -> Result<IRI> {
        let iri_string = horned_iri.to_string();

        // Check cache first
        if let Some(cached_iri) = self.iri_cache.get(&iri_string) {
            return Ok(cached_iri.clone());
        }

        let oxidowl_iri = IRI::new(&iri_string);
        self.iri_cache.insert(iri_string, oxidowl_iri.clone());
        Ok(oxidowl_iri)
    }

    /// Convert horned-owl Class to oxidowl Class
    pub fn convert_class(
        &mut self,
        horned_class: &horned_owl::model::Class<String>,
    ) -> Result<Class> {
        let iri = self.convert_iri(&horned_class.0)?;
        Ok(Class::new(iri))
    }

    /// Convert horned-owl `ObjectProperty` to oxidowl `ObjectProperty`
    pub fn convert_object_property(
        &mut self,
        horned_prop: &horned_owl::model::ObjectProperty<String>,
    ) -> Result<crate::ontology::ObjectProperty> {
        let iri = self.convert_iri(&horned_prop.0)?;
        crate::ontology::ObjectProperty::new(iri)
    }

    /// Convert horned-owl `DataProperty` to oxidowl `DataProperty`
    pub fn convert_data_property(
        &mut self,
        horned_prop: &horned_owl::model::DataProperty<String>,
    ) -> Result<crate::ontology::DataProperty> {
        let iri = self.convert_iri(&horned_prop.0)?;
        Ok(crate::ontology::DataProperty { iri })
    }

    /// Convert horned-owl `NamedIndividual` to oxidowl Individual
    pub fn convert_named_individual(
        &mut self,
        horned_ind: &horned_owl::model::NamedIndividual<String>,
    ) -> Result<crate::ontology::Individual> {
        let iri = self.convert_iri(&horned_ind.0)?;
        Ok(crate::ontology::Individual::named(iri))
    }

    /// Convert horned-owl Individual to oxidowl Individual
    pub fn convert_individual(
        &mut self,
        horned_ind: &horned_owl::model::Individual<String>,
    ) -> Result<crate::ontology::Individual> {
        use horned_owl::model::Individual as HInd;

        match horned_ind {
            HInd::Named(named) => self.convert_named_individual(named),
            HInd::Anonymous(anon) => {
                // For anonymous individuals, use a debug representation
                let anon_id = format!("_:{anon:?}");
                Ok(crate::ontology::Individual::anonymous(anon_id))
            }
        }
    }

    /// Convert horned-owl `ClassExpression` to oxidowl `ClassExpression`
    pub fn convert_class_expression(
        &mut self,
        horned_ce: &horned_owl::model::ClassExpression<String>,
    ) -> Result<crate::ontology::ClassExpression> {
        use crate::ontology::ClassExpression as OCE;
        use horned_owl::model::ClassExpression as HCE;

        match horned_ce {
            HCE::Class(c) => {
                let class = self.convert_class(c)?;
                Ok(OCE::Class(class))
            }
            HCE::ObjectIntersectionOf(ces) => {
                let converted: Result<Vec<_>> = ces
                    .iter()
                    .map(|ce| self.convert_class_expression(ce))
                    .collect();
                Ok(OCE::ObjectIntersectionOf(converted?))
            }
            HCE::ObjectUnionOf(ces) => {
                let converted: Result<Vec<_>> = ces
                    .iter()
                    .map(|ce| self.convert_class_expression(ce))
                    .collect();
                Ok(OCE::ObjectUnionOf(converted?))
            }
            HCE::ObjectComplementOf(ce) => {
                let converted = self.convert_class_expression(ce)?;
                Ok(OCE::ObjectComplementOf(Box::new(converted)))
            }
            HCE::ObjectOneOf(inds) => {
                let converted: Result<Vec<_>> = inds
                    .iter()
                    .map(|ind| self.convert_individual(ind))
                    .collect();
                Ok(OCE::ObjectOneOf(converted?))
            }
            HCE::ObjectSomeValuesFrom { ope, bce } => {
                let prop = self.convert_object_property_expression(ope)?;
                let ce = self.convert_class_expression(bce)?;
                Ok(OCE::ObjectSomeValuesFrom {
                    property: prop,
                    filler: Box::new(ce),
                })
            }
            HCE::ObjectAllValuesFrom { ope, bce } => {
                let prop = self.convert_object_property_expression(ope)?;
                let ce = self.convert_class_expression(bce)?;
                Ok(OCE::ObjectAllValuesFrom {
                    property: prop,
                    filler: Box::new(ce),
                })
            }
            other => {
                // Never silently degrade a real expression to `owl:Thing`:
                // an unrepresentable construct is a loud error (F-27), so the
                // caller can report exactly what could not be converted.
                use horned_owl::io::ofn::writer::AsFunctional;
                return Err(crate::Error::ontology_parsing(format!(
                    "unsupported horned-owl class expression: {}",
                    other.as_functional()
                )));
            }
        }
    }

    /// Convert horned-owl `ObjectPropertyExpression` to oxidowl `ObjectPropertyExpression`
    pub fn convert_object_property_expression(
        &mut self,
        horned_ope: &horned_owl::model::ObjectPropertyExpression<String>,
    ) -> Result<crate::ontology::ObjectPropertyExpression> {
        use crate::ontology::ObjectPropertyExpression as OOPE;
        use horned_owl::model::ObjectPropertyExpression as HOPE;

        match horned_ope {
            HOPE::ObjectProperty(op) => {
                let prop = self.convert_object_property(op)?;
                Ok(OOPE::ObjectProperty(prop))
            }
            HOPE::InverseObjectProperty(op) => {
                let prop = self.convert_object_property(op)?;
                Ok(OOPE::InverseObjectProperty(prop))
            }
        }
    }

    /// Convert oxidowl `RdfTerm` to a set of RDF 1.1-compatible triples
    ///
    /// This method handles RDF-star quoted triples by reifying them according to
    /// the RDF reification vocabulary. Each quoted triple becomes a blank node
    /// with rdf:type rdf:Statement and rdf:subject, rdf:predicate, rdf:object properties.
    ///
    /// # Arguments
    /// * `term` - The `RdfTerm` to convert (may contain nested quoted triples)
    ///
    /// # Returns
    /// A tuple of (`converted_term`, `additional_triples`) where:
    /// - `converted_term` is the RDF 1.1-compatible term (quoted triples become blank nodes)
    /// - `additional_triples` are the reification triples to add to the graph
    pub fn reify_rdf_term(&mut self, term: &RdfTerm) -> Result<(RdfTerm, Vec<Triple>)> {
        match term {
            RdfTerm::QuotedTriple(triple) => {
                // Generate a blank node to represent this quoted triple
                let blank_node_id = self.next_blank_node_id();
                let blank_node = RdfTerm::BlankNode(blank_node_id.clone());

                // Recursively reify the subject, predicate, and object
                let (reified_subject, mut subject_triples) =
                    self.reify_rdf_term(&triple.subject)?;
                let (reified_predicate, mut predicate_triples) =
                    self.reify_rdf_term(&triple.predicate)?;
                let (reified_object, mut object_triples) = self.reify_rdf_term(&triple.object)?;

                // Create reification triples using RDF vocabulary
                let rdf_type = RdfTerm::iri("http://www.w3.org/1999/02/22-rdf-syntax-ns#type")?;
                let rdf_statement =
                    RdfTerm::iri("http://www.w3.org/1999/02/22-rdf-syntax-ns#Statement")?;
                let rdf_subject =
                    RdfTerm::iri("http://www.w3.org/1999/02/22-rdf-syntax-ns#subject")?;
                let rdf_predicate =
                    RdfTerm::iri("http://www.w3.org/1999/02/22-rdf-syntax-ns#predicate")?;
                let rdf_object = RdfTerm::iri("http://www.w3.org/1999/02/22-rdf-syntax-ns#object")?;

                let mut reification_triples = vec![
                    // _:bn rdf:type rdf:Statement
                    Triple::new(blank_node.clone(), rdf_type, rdf_statement),
                    // _:bn rdf:subject <subject>
                    Triple::new(blank_node.clone(), rdf_subject, reified_subject),
                    // _:bn rdf:predicate <predicate>
                    Triple::new(blank_node.clone(), rdf_predicate, reified_predicate),
                    // _:bn rdf:object <object>
                    Triple::new(blank_node.clone(), rdf_object, reified_object),
                ];

                // Add any triples from recursive reification
                reification_triples.append(&mut subject_triples);
                reification_triples.append(&mut predicate_triples);
                reification_triples.append(&mut object_triples);

                Ok((blank_node, reification_triples))
            }
            // Non-quoted terms are returned as-is
            _ => Ok((term.clone(), vec![])),
        }
    }

    /// Convert an oxidowl Triple to RDF 1.1-compatible triples
    ///
    /// If the triple contains quoted triples, they are reified according to
    /// RDF reification vocabulary. The returned vector contains the main triple
    /// (with quoted triples replaced by blank nodes) plus all reification triples.
    ///
    /// # Arguments
    /// * `triple` - The triple to convert
    ///
    /// # Returns
    /// A vector of RDF 1.1-compatible triples
    pub fn convert_triple_to_rdf11(&mut self, triple: &Triple) -> Result<Vec<Triple>> {
        if !self.rdf11_mode {
            // In RDF 1.2 mode, return the triple as-is
            return Ok(vec![triple.clone()]);
        }

        // Reify each position if it contains quoted triples
        let (reified_subject, mut subject_triples) = self.reify_rdf_term(&triple.subject)?;
        let (reified_predicate, mut predicate_triples) = self.reify_rdf_term(&triple.predicate)?;
        let (reified_object, mut object_triples) = self.reify_rdf_term(&triple.object)?;

        // Create the main triple with reified terms
        let main_triple = Triple::new(reified_subject, reified_predicate, reified_object);

        // Combine all triples
        let mut all_triples = vec![main_triple];
        all_triples.append(&mut subject_triples);
        all_triples.append(&mut predicate_triples);
        all_triples.append(&mut object_triples);

        Ok(all_triples)
    }

    /// Detect reified triples in RDF 1.1 data and convert to quoted triples
    ///
    /// This is the inverse of `reify_rdf_term`. It scans for patterns like:
    /// ```text
    /// _:bn rdf:type rdf:Statement .
    /// _:bn rdf:subject <s> .
    /// _:bn rdf:predicate <p> .
    /// _:bn rdf:object <o> .
    /// ```
    ///
    /// And converts them back to `<< <s> <p> <o> >>` quoted triple syntax.
    ///
    /// # Arguments
    /// * `triples` - Set of triples that may contain reification patterns
    ///
    /// # Returns
    /// A new set of triples with reifications converted to quoted triples
    pub fn dereify_triples(&self, triples: &[Triple]) -> Result<Vec<Triple>> {
        use std::collections::{HashMap, HashSet};

        // RDF vocabulary IRIs - convert to Url for comparison
        let rdf_type_term = RdfTerm::iri("http://www.w3.org/1999/02/22-rdf-syntax-ns#type")?;
        let rdf_statement_term =
            RdfTerm::iri("http://www.w3.org/1999/02/22-rdf-syntax-ns#Statement")?;
        let rdf_subject_term = RdfTerm::iri("http://www.w3.org/1999/02/22-rdf-syntax-ns#subject")?;
        let rdf_predicate_term =
            RdfTerm::iri("http://www.w3.org/1999/02/22-rdf-syntax-ns#predicate")?;
        let rdf_object_term = RdfTerm::iri("http://www.w3.org/1999/02/22-rdf-syntax-ns#object")?;

        // Extract Urls for comparison
        let (
            RdfTerm::Iri(rdf_type),
            RdfTerm::Iri(rdf_statement),
            RdfTerm::Iri(rdf_subject),
            RdfTerm::Iri(rdf_predicate),
            RdfTerm::Iri(rdf_object),
        ) = (
            &rdf_type_term,
            &rdf_statement_term,
            &rdf_subject_term,
            &rdf_predicate_term,
            &rdf_object_term,
        )
        else {
            unreachable!("RdfTerm::iri always returns Iri variant")
        };

        // Step 1: Find all blank nodes that are rdf:Statements
        let mut statement_nodes = HashSet::new();
        for triple in triples {
            if let (RdfTerm::BlankNode(bn), RdfTerm::Iri(pred), RdfTerm::Iri(obj)) =
                (&triple.subject, &triple.predicate, &triple.object)
                && pred == rdf_type
                && obj == rdf_statement
            {
                statement_nodes.insert(bn.clone());
            }
        }

        // Step 2: For each statement node, find its subject/predicate/object
        let mut reifications = HashMap::new();
        for bn in &statement_nodes {
            let mut subj = None;
            let mut pred = None;
            let mut obj = None;

            for triple in triples {
                if let RdfTerm::BlankNode(triple_bn) = &triple.subject
                    && triple_bn == bn
                {
                    match &triple.predicate {
                        RdfTerm::Iri(iri) if iri == rdf_subject => {
                            subj = Some(triple.object.clone());
                        }
                        RdfTerm::Iri(iri) if iri == rdf_predicate => {
                            pred = Some(triple.object.clone());
                        }
                        RdfTerm::Iri(iri) if iri == rdf_object => {
                            obj = Some(triple.object.clone());
                        }
                        _ => {}
                    }
                }
            }

            // If we found all three components, create a quoted triple
            if let (Some(s), Some(p), Some(o)) = (subj, pred, obj) {
                let quoted_triple = RdfTerm::QuotedTriple(Box::new(Triple::new(s, p, o)));
                reifications.insert(bn.clone(), quoted_triple);
            }
        }

        // Step 3: Remove reification pattern triples and replace blank node references
        let triples_to_skip: HashSet<_> = triples
            .iter()
            .filter(|triple| {
                // Skip if it's part of a reification pattern
                if let RdfTerm::BlankNode(bn) = &triple.subject
                    && statement_nodes.contains(bn)
                    && let RdfTerm::Iri(pred) = &triple.predicate
                {
                    return pred == rdf_type
                        || pred == rdf_subject
                        || pred == rdf_predicate
                        || pred == rdf_object;
                }
                false
            })
            .collect();

        // Replace blank node references with quoted triples
        let mut result = Vec::new();
        for triple in triples {
            if !triples_to_skip.contains(triple) {
                let new_subject = match &triple.subject {
                    RdfTerm::BlankNode(bn) if reifications.contains_key(bn) => {
                        reifications[bn].clone()
                    }
                    _ => triple.subject.clone(),
                };

                let new_predicate = match &triple.predicate {
                    RdfTerm::BlankNode(bn) if reifications.contains_key(bn) => {
                        reifications[bn].clone()
                    }
                    _ => triple.predicate.clone(),
                };

                let new_object = match &triple.object {
                    RdfTerm::BlankNode(bn) if reifications.contains_key(bn) => {
                        reifications[bn].clone()
                    }
                    _ => triple.object.clone(),
                };

                result.push(Triple::new(new_subject, new_predicate, new_object));
            }
        }

        Ok(result)
    }

    /// Convert a horned-owl ontology to an oxidowl ontology.
    ///
    /// **Strategy (F-27): serialize-then-parse.** The ontology is written to
    /// OWL Functional Syntax with *horned-owl's own writer*
    /// ([`HornedFunctionalOntology::write_functional`]) and read back with
    /// oxidowl's functional parser — one spec-tested path on each side instead
    /// of a hand-rolled per-axiom mapper that silently drops what it does not
    /// know.
    ///
    /// The result is **verified**: every axiom statement written must come back
    /// as exactly one axiom. A construct the parser cannot represent therefore
    /// fails loudly with an error naming the mismatch — never an empty (or
    /// partially filled) ontology. Ontology-level annotations, which have no
    /// OFN statement form, are carried over separately.
    ///
    /// The generic parameters `A`/`AA` mirror the horned-owl types the caller
    /// parsed with (`RcStr`/`RcAnnotatedComponent` for the RDF reader, `A`/`A`
    /// for a `SetOntology`); `O` is any horned-owl ontology that can render
    /// itself.
    pub fn convert_basic_ontology<A, AA, O>(
        &mut self,
        horned_ontology: &O,
    ) -> Result<crate::ontology::Ontology>
    where
        A: horned_owl::model::ForIRI + Clone + std::fmt::Display + std::hash::Hash + Eq,
        AA: Clone,
        O: HornedFunctionalOntology<A> + std::fmt::Debug,
    {
        let document = horned_ontology.write_functional()?;
        log::debug!(
            "Converting horned-owl ontology to oxidowl ({} axiom statements)",
            document.axiom_statements
        );

        let mut ontology = crate::parsers::functional::parse(&document.text)?;

        // Loud verification: the functional parser *skips* statements it does
        // not recognise, so a count mismatch is the only reliable signal that
        // content was lost. Anything less than a 1:1 mapping is an error.
        let parsed = ontology.axioms().len();
        if parsed != document.axiom_statements {
            return Err(crate::Error::ontology_parsing(format!(
                "unsupported construct in the horned-owl ontology: {} axiom statements \
                 were written but only {parsed} could be parsed",
                document.axiom_statements
            )));
        }

        // Ontology-level annotations (`owl:versionInfo` …) have no statement
        // form in OWL Functional Syntax; they are attached directly.
        for annotation in &document.ontology_annotations {
            ontology
                .annotations
                .push(self.convert_annotation(annotation)?);
        }

        log::debug!("horned-owl conversion completed: {parsed} axioms");
        Ok(ontology)
    }

    /// Convert a horned-owl ontology to oxidowl **including its SWRL rules**.
    ///
    /// SWRL rules travel with the document itself: horned-owl writes a
    /// `DLSafeRule` component as `DLSafeRule(Body(…) Head(…))` in functional
    /// syntax and oxidowl's functional parser reads that form back into an
    /// `Axiom::SWRLRule`, so the generic serialize-then-parse conversion
    /// preserves them with no extra plumbing — and the same 1:1 axiom-count
    /// verification applies, so a rule shape neither side can represent fails
    /// loudly instead of disappearing.
    pub fn convert_ontology_with_swrl<A, AA, O>(
        &mut self,
        horned_ontology: &O,
    ) -> Result<crate::ontology::Ontology>
    where
        A: horned_owl::model::ForIRI + Clone + std::fmt::Display + std::hash::Hash + Eq,
        AA: Clone,
        O: HornedFunctionalOntology<A> + std::fmt::Debug,
    {
        let ontology = self.convert_basic_ontology::<A, AA, O>(horned_ontology)?;
        let rules = ontology
            .axioms()
            .iter()
            .filter(|axiom| matches!(axiom, crate::ontology::Axiom::Rule(_)))
            .count();
        log::debug!("Converted horned-owl ontology with {rules} SWRL rule(s)");
        Ok(ontology)
    }

    /// Convert a horned-owl annotation (ontology-level) to oxidowl.
    ///
    /// IRIs are rebuilt from their string form (the `iri_cache` keys on
    /// `IRI<String>`, which this generic path does not have); nested
    /// annotations are converted recursively. A value shape oxidowl cannot
    /// represent is an error, never a silently altered annotation.
    fn convert_annotation<A>(
        &mut self,
        annotation: &horned_owl::model::Annotation<A>,
    ) -> Result<crate::ontology::Annotation>
    where
        A: horned_owl::model::ForIRI + Clone + std::fmt::Display + std::hash::Hash + Eq,
    {
        use horned_owl::model::AnnotationValue as HornedAnnotationValue;

        let property = crate::ontology::AnnotationProperty {
            iri: IRI::new(&*annotation.ap.0),
        };
        let value = match &annotation.av {
            HornedAnnotationValue::IRI(iri) => {
                crate::ontology::AnnotationValue::IRI(IRI::new(&**iri))
            }
            HornedAnnotationValue::Literal(literal) => {
                crate::ontology::AnnotationValue::Literal(Self::convert_literal(literal))
            }
            HornedAnnotationValue::AnonymousIndividual(anon) => {
                crate::ontology::AnnotationValue::AnonymousIndividual(
                    crate::ontology::AnonymousIndividual {
                        id: anon.to_string(),
                    },
                )
            }
        };
        let mut nested = Vec::new();
        for inner in &annotation.ann {
            nested.push(self.convert_annotation(inner)?);
        }
        Ok(crate::ontology::Annotation {
            property,
            value,
            annotations: nested,
        })
    }

    /// Convert a horned-owl literal to oxidowl (lexical form + language tag +
    /// datatype IRI; an unparsable datatype IRI degrades to "no datatype"
    /// rather than failing the whole annotation).
    fn convert_literal<A>(literal: &horned_owl::model::Literal<A>) -> crate::ontology::Literal
    where
        A: horned_owl::model::ForIRI,
    {
        use horned_owl::model::Literal as HornedLiteral;

        match literal {
            HornedLiteral::Simple { literal } => crate::ontology::Literal {
                value: literal.clone(),
                language: None,
                datatype: None,
            },
            HornedLiteral::Language { literal, lang } => crate::ontology::Literal {
                value: literal.clone(),
                language: Some(lang.clone()),
                datatype: url::Url::parse("http://www.w3.org/1999/02/22-rdf-syntax-ns#langString")
                    .ok(),
            },
            HornedLiteral::Datatype {
                literal,
                datatype_iri,
            } => crate::ontology::Literal {
                value: literal.clone(),
                language: None,
                datatype: url::Url::parse(datatype_iri).ok(),
            },
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// horned-owl → oxidowl conversion (F-27): serialize-then-parse
// ─────────────────────────────────────────────────────────────────────────────

/// An OWL Functional Syntax document rendered from a horned-owl ontology.
#[derive(Debug, Clone)]
pub struct FunctionalDocument<A: horned_owl::model::ForIRI> {
    /// The complete `Ontology(…)` document, ready for
    /// [`crate::parsers::functional::parse`].
    pub text: String,
    /// Number of *axiom* statements in `text`: the parser must turn each of
    /// them into exactly one axiom, or the conversion fails.
    pub axiom_statements: usize,
    /// Ontology-level annotations of the source (`owl:versionInfo`, …).
    /// OWL Functional Syntax has no statement form for them, so the adapter
    /// attaches them to [`crate::ontology::Ontology::annotations`] directly.
    pub ontology_annotations: Vec<horned_owl::model::Annotation<A>>,
}

/// A horned-owl ontology that can render itself as OWL Functional Syntax.
///
/// This is the seam of the serialize-then-parse conversion: implement it for
/// any horned-owl ontology flavour the crate hands over. The two built-in
/// implementations cover the types the public API produces —
/// [`horned_owl::ontology::set::SetOntology`] (OFN/OWL-XML/OMN/OBO readers)
/// and [`horned_owl::io::rdf::reader::ConcreteRDFOntology`] (RDF readers).
pub trait HornedFunctionalOntology<A: horned_owl::model::ForIRI> {
    /// Render the ontology, splitting out the ontology-level annotations that
    /// have no functional-syntax statement form.
    fn write_functional(&self) -> Result<FunctionalDocument<A>>;
}

impl<A> HornedFunctionalOntology<A> for horned_owl::ontology::set::SetOntology<A>
where
    A: horned_owl::model::ForIRI,
{
    fn write_functional(&self) -> Result<FunctionalDocument<A>> {
        render_functional_document(self.iter())
    }
}

impl<A, AA> HornedFunctionalOntology<A> for horned_owl::io::rdf::reader::ConcreteRDFOntology<A, AA>
where
    A: horned_owl::model::ForIRI,
    AA: horned_owl::ontology::indexed::ForIndex<A>,
{
    fn write_functional(&self) -> Result<FunctionalDocument<A>> {
        render_functional_document(self.i().into_iter())
    }
}

/// Render any iterable of horned-owl annotated components as one OWL
/// Functional Syntax document, counting the axiom statements it contains.
///
/// Everything that is *not* an axiom statement is handled explicitly so the
/// count is exact: `OntologyID` becomes the document header, `DocIRI` is
/// loader metadata, `Import` lands in [`crate::ontology::Ontology::imports`]
/// and `OntologyAnnotation` is returned separately. Every other component is
/// one statement the parser must reproduce as one axiom.
fn render_functional_document<A, I, C>(components: I) -> Result<FunctionalDocument<A>>
where
    A: horned_owl::model::ForIRI,
    I: IntoIterator<Item = C>,
    C: std::borrow::Borrow<horned_owl::model::AnnotatedComponent<A>>,
{
    use horned_owl::io::ofn::writer::AsFunctional;
    use horned_owl::model::Component;

    let components: Vec<C> = components.into_iter().collect();
    // Empty prefix mapping ⇒ every IRI is written in full `<…>` form, so the
    // document needs no `Prefix` declarations and re-parses identically.
    let mapping = curie::PrefixMapping::default();

    let mut text = String::from("Ontology(");
    for component in &components {
        if let Component::OntologyID(id) = &component.borrow().component {
            if let Some(iri) = &id.iri {
                text.push_str(&format!("<{iri}>"));
            }
            if let Some(viri) = &id.viri {
                text.push_str(&format!(" <{viri}>"));
            }
            break;
        }
    }
    text.push('\n');

    let mut axiom_statements = 0usize;
    let mut ontology_annotations = Vec::new();
    for component in &components {
        let annotated = component.borrow();
        match &annotated.component {
            Component::OntologyID(_) | Component::DocIRI(_) => continue,
            Component::OntologyAnnotation(annotation) => {
                ontology_annotations.push(annotation.0.clone());
                continue;
            }
            Component::Import(import) => {
                text.push_str(&format!("    Import(<{}>)\n", import.0));
                continue;
            }
            _ => axiom_statements += 1,
        }
        text.push_str(&format!(
            "    {}\n",
            annotated.as_functional_with_prefixes(&mapping)
        ));
    }
    text.push_str(")\n");

    Ok(FunctionalDocument {
        text,
        axiom_statements,
        ontology_annotations,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Note: These tests are commented out due to horned-owl API instability
    // They will be re-enabled when the horned-owl API becomes more stable

    #[test]
    fn test_adapter_creation() {
        let adapter = HornedOwlAdapter::new();
        // Test that adapter can be created successfully
        assert_eq!(adapter.axiom_counter, 0);
    }

    #[test]
    fn test_basic_conversion() {
        // This test is commented out because it requires a real SetOntology instance
        // which is complex to construct for a unit test. Integration tests should
        // cover the real conversion functionality.

        /*
        let mut adapter = HornedOwlAdapter::new();

        // Create a mock debug object for testing
        let mock_ontology = "Mock horned-owl ontology";

        // Test basic conversion
        let result = adapter.convert_basic_ontology::<String>(&mock_ontology);
        assert!(result.is_ok());

        let ontology = result.expect("Failed to complete operation successfully");
        assert!(ontology.get_iri().is_some());
        */
    }

    #[test]
    fn test_rdf11_mode_default() {
        let adapter = HornedOwlAdapter::new();
        assert!(
            adapter.is_rdf11_mode(),
            "Adapter should default to RDF 1.1 mode"
        );
    }

    #[test]
    fn test_rdf_mode_configuration() {
        let mut adapter = HornedOwlAdapter::with_rdf_mode(false);
        assert!(
            !adapter.is_rdf11_mode(),
            "Adapter should be in RDF 1.2 mode"
        );

        adapter.set_rdf11_mode(true);
        assert!(
            adapter.is_rdf11_mode(),
            "Adapter should switch to RDF 1.1 mode"
        );
    }

    #[test]
    fn test_reify_simple_quoted_triple() {
        let mut adapter = HornedOwlAdapter::new();

        // Create a simple quoted triple: << :alice :knows :bob >>
        let alice = RdfTerm::iri("http://example.org/alice").unwrap();
        let knows = RdfTerm::iri("http://example.org/knows").unwrap();
        let bob = RdfTerm::iri("http://example.org/bob").unwrap();

        let inner_triple = Triple::new(alice, knows, bob);
        let quoted_term = RdfTerm::QuotedTriple(Box::new(inner_triple));

        // Reify the quoted triple
        let result = adapter.reify_rdf_term(&quoted_term);
        assert!(result.is_ok(), "Reification should succeed");

        let (reified_term, reification_triples) = result.unwrap();

        // Should return a blank node
        assert!(
            matches!(reified_term, RdfTerm::BlankNode(_)),
            "Reified term should be a blank node"
        );

        // Should have 4 reification triples: type, subject, predicate, object
        assert_eq!(
            reification_triples.len(),
            4,
            "Should have 4 reification triples"
        );

        // Check for rdf:type rdf:Statement triple
        let has_type_triple = reification_triples.iter().any(|t| {
            if let RdfTerm::Iri(pred_url) = &t.predicate {
                pred_url.as_str() == "http://www.w3.org/1999/02/22-rdf-syntax-ns#type"
            } else {
                false
            }
        });
        assert!(has_type_triple, "Should have rdf:type triple");
    }

    #[test]
    fn test_reify_nested_quoted_triple() {
        let mut adapter = HornedOwlAdapter::new();

        // Create nested quoted triple: << << :a :b :c >> :d :e >>
        let a = RdfTerm::iri("http://example.org/a").unwrap();
        let b = RdfTerm::iri("http://example.org/b").unwrap();
        let c = RdfTerm::iri("http://example.org/c").unwrap();
        let d = RdfTerm::iri("http://example.org/d").unwrap();
        let e = RdfTerm::iri("http://example.org/e").unwrap();

        let inner_triple = Triple::new(a, b, c);
        let nested_term = RdfTerm::QuotedTriple(Box::new(inner_triple));
        let outer_triple = Triple::new(nested_term, d, e);
        let outer_quoted = RdfTerm::QuotedTriple(Box::new(outer_triple));

        // Reify the nested quoted triple
        let result = adapter.reify_rdf_term(&outer_quoted);
        assert!(result.is_ok(), "Nested reification should succeed");

        let (reified_term, reification_triples) = result.unwrap();

        // Should return a blank node
        assert!(matches!(reified_term, RdfTerm::BlankNode(_)));

        // Should have 8 triples total: 4 for outer + 4 for inner
        assert_eq!(
            reification_triples.len(),
            8,
            "Should have 8 reification triples for nested structure"
        );
    }

    #[test]
    fn test_convert_triple_to_rdf11_without_quoted_triples() {
        let mut adapter = HornedOwlAdapter::new();

        // Create a simple RDF triple with no quoted triples
        let alice = RdfTerm::iri("http://example.org/alice").unwrap();
        let knows = RdfTerm::iri("http://example.org/knows").unwrap();
        let bob = RdfTerm::iri("http://example.org/bob").unwrap();

        let triple = Triple::new(alice, knows, bob);

        // Convert to RDF 1.1
        let result = adapter.convert_triple_to_rdf11(&triple);
        assert!(result.is_ok());

        let triples = result.unwrap();

        // Should return just the original triple
        assert_eq!(triples.len(), 1);
        assert_eq!(triples[0], triple);
    }

    #[test]
    fn test_convert_triple_to_rdf11_with_quoted_triple_subject() {
        let mut adapter = HornedOwlAdapter::new();

        // Create: << :alice :knows :bob >> :certainty 0.95
        let alice = RdfTerm::iri("http://example.org/alice").unwrap();
        let knows = RdfTerm::iri("http://example.org/knows").unwrap();
        let bob = RdfTerm::iri("http://example.org/bob").unwrap();
        let certainty = RdfTerm::iri("http://example.org/certainty").unwrap();
        let value = RdfTerm::Literal {
            value: "0.95".to_string(),
            datatype: Some(Url::parse("http://www.w3.org/2001/XMLSchema#decimal").unwrap()),
            language: None,
            direction: None,
        };

        let inner_triple = Triple::new(alice, knows, bob);
        let quoted_subject = RdfTerm::QuotedTriple(Box::new(inner_triple));
        let main_triple = Triple::new(quoted_subject, certainty, value);

        // Convert to RDF 1.1
        let result = adapter.convert_triple_to_rdf11(&main_triple);
        assert!(result.is_ok());

        let triples = result.unwrap();

        // Should have 5 triples: main triple + 4 reification triples
        assert_eq!(triples.len(), 5);

        // First triple should have blank node as subject
        assert!(matches!(triples[0].subject, RdfTerm::BlankNode(_)));
    }

    #[test]
    fn test_convert_triple_rdf12_mode() {
        let mut adapter = HornedOwlAdapter::with_rdf_mode(false); // RDF 1.2 mode

        // Create a quoted triple
        let alice = RdfTerm::iri("http://example.org/alice").unwrap();
        let knows = RdfTerm::iri("http://example.org/knows").unwrap();
        let bob = RdfTerm::iri("http://example.org/bob").unwrap();

        let inner_triple = Triple::new(alice, knows, bob);
        let quoted_term = RdfTerm::QuotedTriple(Box::new(inner_triple.clone()));
        let certainty = RdfTerm::iri("http://example.org/certainty").unwrap();
        let value = RdfTerm::Literal {
            value: "0.95".to_string(),
            datatype: None,
            language: None,
            direction: None,
        };

        let triple = Triple::new(quoted_term, certainty, value);

        // Convert in RDF 1.2 mode (should preserve quoted triples)
        let result = adapter.convert_triple_to_rdf11(&triple);
        assert!(result.is_ok());

        let triples = result.unwrap();

        // Should return just the original triple without reification
        assert_eq!(triples.len(), 1);
        assert!(matches!(triples[0].subject, RdfTerm::QuotedTriple(_)));
    }

    #[test]
    fn test_blank_node_counter() {
        let mut adapter = HornedOwlAdapter::new();

        let id1 = adapter.next_blank_node_id();
        let id2 = adapter.next_blank_node_id();
        let id3 = adapter.next_blank_node_id();

        assert_eq!(id1, "_:reify1");
        assert_eq!(id2, "_:reify2");
        assert_eq!(id3, "_:reify3");
    }

    #[test]
    fn test_reify_non_quoted_term() {
        let mut adapter = HornedOwlAdapter::new();

        // Test with IRI
        let iri_term = RdfTerm::iri("http://example.org/test").unwrap();
        let result = adapter.reify_rdf_term(&iri_term);
        assert!(result.is_ok());

        let (reified, triples) = result.unwrap();
        assert_eq!(reified, iri_term); // Should be unchanged
        assert_eq!(triples.len(), 0); // No additional triples

        // Test with blank node
        let blank = RdfTerm::BlankNode("_:b1".to_string());
        let result = adapter.reify_rdf_term(&blank);
        assert!(result.is_ok());

        let (reified, triples) = result.unwrap();
        assert_eq!(reified, blank);
        assert_eq!(triples.len(), 0);

        // Test with literal
        let literal = RdfTerm::Literal {
            value: "test".to_string(),
            datatype: None,
            language: Some("en".to_string()),
            direction: None,
        };
        let result = adapter.reify_rdf_term(&literal);
        assert!(result.is_ok());

        let (reified, triples) = result.unwrap();
        assert_eq!(reified, literal);
        assert_eq!(triples.len(), 0);
    }

    #[test]
    fn test_dereify_triples_passthrough() {
        let adapter = HornedOwlAdapter::new();

        // Create some simple triples
        let alice = RdfTerm::iri("http://example.org/alice").unwrap();
        let knows = RdfTerm::iri("http://example.org/knows").unwrap();
        let bob = RdfTerm::iri("http://example.org/bob").unwrap();

        let triple = Triple::new(alice, knows, bob);
        let triples = vec![triple.clone()];

        // Dereify (currently just passes through)
        let result = adapter.dereify_triples(&triples);
        assert!(result.is_ok());

        let dereified = result.unwrap();
        assert_eq!(dereified.len(), 1);
        assert_eq!(dereified[0], triple);
    }

    /*
    // Integration tests for horned-owl adapter IRI conversion and annotation
    // extraction. Disabled pending upstream API stabilization in horned-owl 1.x.
    // Re-enable when the IRI constructor and annotation accessor APIs stabilize.
    #[test]
    fn test_iri_conversion() {
        let mut adapter = HornedOwlAdapter::new();
        // Use proper IRI constructor - build IRI from string
        let horned_iri = horned_owl::model::IRI::from("http://example.org/test".to_string());
        let oxidowl_iri = adapter.convert_iri(&horned_iri).expect("Failed to convert Horned OWL IRI to OxidOwl IRI");
        assert_eq!(oxidowl_iri.as_str(), "http://example.org/test");
    }

    #[test]
    fn test_class_conversion() {
        let mut adapter = HornedOwlAdapter::new();
        let horned_iri = horned_owl::model::IRI::from("http://example.org/Person".to_string());
        let horned_class = horned_owl::model::Class(horned_iri);
        let oxidowl_class = adapter.convert_class(&horned_class).expect("Failed to convert Horned OWL class to OxidOwl class");
        assert_eq!(oxidowl_class.iri.as_str(), "http://example.org/Person");
    }
    */
}
