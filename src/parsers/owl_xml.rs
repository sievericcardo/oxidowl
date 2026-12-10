//! OWL XML Parser
//!
//! This module implements parsing of OWL 2 ontologies from OWL XML format.

use crate::{
    Error, Result,
    ontology::{
        Axiom, Class, ClassExpression, DataProperty, DataPropertyExpression, DataRange,
        DeclarationAxiom, Entity, IRI, Individual, NamedIndividual, ObjectProperty,
        ObjectPropertyExpression, Ontology, axioms::DisjointUnionAxiom,
    },
    parsers::common::{OntologySerializer, SerializerConfig},
};
use std::{
    fs::File,
    io::{BufReader, Read},
    path::Path,
};

/// Resolve a potentially relative IRI against a base IRI
fn resolve_iri(iri: &str, base_iri: Option<&url::Url>) -> Result<url::Url> {
    // If it's already an absolute URL, return it as-is
    if let Ok(absolute_url) = url::Url::parse(iri) {
        return Ok(absolute_url);
    }

    // If we have a base IRI, resolve the relative IRI against it
    if let Some(base) = base_iri {
        return base.join(iri).map_err(|e| {
            Error::ontology_parsing(format!(
                "Failed to resolve relative IRI '{iri}' against base '{base}': {e}"
            ))
        });
    }

    // No base IRI provided for relative IRI
    Err(Error::ontology_parsing(format!(
        "Relative IRI '{iri}' provided without base IRI"
    )))
}

/// Look up a prefix declaration in the document containing `element`.
///
/// OWL 2 XML (REC §3.1, "IRIs") requires every prefix used in an
/// `abbreviatedIRI` attribute to be declared with a `<Prefix name="p"
/// IRI="…"/>` element in that same document — prefix declarations are
/// file-scoped and are not imported. XML namespace declarations
/// (`xmlns:p="…"`) are accepted as a fallback since they carry the same
/// mapping and are ubiquitous in OWL/XML files. A `<Prefix>` declaration
/// wins when both spell the same prefix.
fn lookup_prefix(element: &roxmltree::Node, prefix: &str) -> Option<String> {
    let root = element.document().root_element();
    for child in root.children().filter(roxmltree::Node::is_element) {
        if child.tag_name().name() == "Prefix"
            && child.attribute("name") == Some(prefix)
            && let Some(iri) = child.attribute("IRI")
        {
            return Some(iri.to_string());
        }
    }
    element
        .lookup_namespace_uri(Some(prefix))
        .map(str::to_string)
}

/// Expand an `abbreviatedIRI` attribute value (`prefix:local`) into a full
/// IRI using the declarations of the document the element belongs to.
fn expand_abbreviated_iri(element: &roxmltree::Node, value: &str) -> Result<String> {
    let Some((prefix, local)) = value.split_once(':') else {
        return Err(Error::io(format!(
            "Malformed abbreviated IRI '{value}': expected 'prefix:local'"
        )));
    };
    let Some(namespace) = lookup_prefix(element, prefix) else {
        return Err(Error::io(format!(
            "Unknown prefix '{prefix}' in abbreviated IRI '{value}' (no <Prefix> or xmlns declaration in this document)"
        )));
    };
    Ok(format!("{namespace}{local}"))
}

/// Base IRI declared by the document containing `element` (`ontologyIRI`),
/// used where a named entity must be an absolute URL (the `Individual` model
/// stores a `Url`). This avoids threading the parse-time base through every
/// expression helper, including the SWRL argument path.
fn document_base_iri(element: &roxmltree::Node) -> Option<url::Url> {
    element
        .document()
        .root_element()
        .attribute("ontologyIRI")
        .and_then(|iri| url::Url::parse(iri).ok())
}

/// Read the IRI of a named entity element (`Class`, `Datatype`,
/// `ObjectProperty`, `DataProperty`, `AnnotationProperty`, `NamedIndividual`).
///
/// OWL 2 XML serialization (REC §3.1): "On any element, one, and exactly one,
/// of an IRI attribute or an abbreviatedIRI attribute MUST appear." Both forms
/// are accepted here and an abbreviated IRI is expanded via
/// [`expand_abbreviated_iri`]. The returned IRI is absolute: §3.1 also
/// requires all `xsd:anyURI` attribute values to be resolved against the
/// document's base IRI (relative IRIs would be rejected downstream by the
/// `Url`-backed datatype manager).
fn entity_iri(element: &roxmltree::Node) -> Result<String> {
    let tag = element.tag_name().name();
    let raw = match (
        element.attribute("IRI"),
        element.attribute("abbreviatedIRI"),
    ) {
        (Some(iri), None) => iri.to_string(),
        (None, Some(abbr)) => expand_abbreviated_iri(element, abbr)?,
        (Some(_), Some(_)) => {
            return Err(Error::io(format!(
                "{tag} element has both IRI and abbreviatedIRI attributes; exactly one is allowed"
            )));
        }
        (None, None) => {
            return Err(Error::io(format!(
                "{tag} element missing IRI attribute: expected exactly one of IRI or abbreviatedIRI"
            )));
        }
    };
    let document_base = document_base_iri(element);
    Ok(resolve_iri(&raw, document_base.as_ref())?.to_string())
}

/// Generate a unique axiom ID
fn generate_axiom_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    COUNTER.fetch_add(1, Ordering::SeqCst)
}

/// Configuration for the OWL/XML parser
#[derive(Debug, Clone)]
pub struct OwlXmlParserConfig {
    /// Whether to validate XML schema (default: true)
    pub validate_schema: bool,

    /// Whether to validate OWL 2 semantics (default: true)
    pub validate_owl_semantics: bool,

    /// Whether to allow OWL 1 constructs (default: true)
    pub allow_owl1_constructs: bool,

    /// Whether to preserve annotations (default: true)
    pub preserve_annotations: bool,

    /// Maximum nesting depth for class expressions (default: 50)
    pub max_nesting_depth: usize,

    /// Whether to use strict OWL/XML compliance (default: false)
    pub strict_mode: bool,

    /// Whether to ignore unknown elements (default: false)
    pub ignore_unknown_elements: bool,
}

impl Default for OwlXmlParserConfig {
    fn default() -> Self {
        Self {
            validate_schema: true,
            validate_owl_semantics: true,
            allow_owl1_constructs: true,
            preserve_annotations: true,
            max_nesting_depth: 50,
            strict_mode: false,
            ignore_unknown_elements: false,
        }
    }
}

/// OWL/XML Parser
#[derive(Debug, Clone)]
pub struct OwlXmlParser {
    config: OwlXmlParserConfig,
}

impl OwlXmlParser {
    /// Create a new OWL/XML parser with default configuration
    #[must_use]
    pub fn new() -> Self {
        Self {
            config: OwlXmlParserConfig::default(),
        }
    }

    /// Create a new OWL/XML parser with custom configuration
    #[must_use]
    pub fn with_config(config: OwlXmlParserConfig) -> Self {
        Self { config }
    }

    /// Get the current configuration
    #[must_use]
    pub fn config(&self) -> &OwlXmlParserConfig {
        &self.config
    }

    /// Set a new configuration
    pub fn set_config(&mut self, config: OwlXmlParserConfig) {
        self.config = config;
    }
}

impl Default for OwlXmlParser {
    fn default() -> Self {
        Self::new()
    }
}

/// Parse OWL XML from string content
pub fn parse(content: &str) -> Result<Ontology> {
    // Validate syntax before parsing
    let validator = super::validation::SyntaxValidator::new();
    validator.validate_owl_xml(content)?;

    // Basic OWL XML parser implementation
    let doc = roxmltree::Document::parse(content)
        .map_err(|e| Error::io(format!("Failed to parse XML: {e}")))?;

    let mut ontology = Ontology::new();

    // Find the root element
    let root = doc.root_element();

    // Reject RDF/XML files that are being parsed as OWL/XML
    let root_name = root.tag_name().name();
    if root_name == "RDF"
        || root.tag_name().namespace() == Some("http://www.w3.org/1999/02/22-rdf-syntax-ns#")
    {
        return Err(Error::ParseError(
            "This appears to be an RDF/XML file, not OWL/XML. Use RDF/XML parser instead."
                .to_string(),
        ));
    }

    // Check if this is a full ontology document or a fragment
    let is_fragment = root_name != "Ontology";

    if is_fragment {
        // Handle OWL/XML fragments (standalone Declaration, ClassAssertion, etc.)
        parse_axiom_element(&root, &mut ontology, &None)?;
        return Ok(ontology);
    }

    // Extract ontology IRI if present and use as base for resolving relative IRIs
    let base_iri = if let Some(iri) = root.attribute("ontologyIRI") {
        if let Ok(url) = url::Url::parse(iri) {
            ontology.id.ontology_iri = Some(url.clone().into());
            Some(url)
        } else {
            None
        }
    } else {
        None
    };

    // F-12: versionIRI attribute (previously written by the serializer but
    // never read back — silent loss on round-trip).
    if let Some(version) = root.attribute("versionIRI") {
        let resolved = resolve_iri(version, base_iri.as_ref())
            .map_or_else(|_| IRI::new(version), |u| IRI::new(u.as_str()));
        ontology.id.version_iri = Some(resolved);
    }

    // Parse declarations and axioms (and ontology-level Import / Annotation
    // children, handled by the dispatch in `parse_axiom_element`).
    for child in root.children().filter(roxmltree::Node::is_element) {
        parse_axiom_element(&child, &mut ontology, &base_iri)?;
    }

    Ok(ontology)
}

/// Element children of an axiom/expression element **excluding** `<Annotation>`
/// children: OWL 2 XML places axiom annotations first inside the axiom
/// element, so count-based parsers (e.g. "`SubClassOf` must have exactly 2
/// children") must not see them. The annotations themselves are collected
/// separately by [`parse_axiom_annotations`].
fn is_content_child(node: &roxmltree::Node) -> bool {
    node.is_element() && node.tag_name().name() != "Annotation"
}

/// Collect the `<Annotation>` children of an axiom element (F-12).
fn parse_axiom_annotations(
    element: &roxmltree::Node,
    base_iri: &Option<url::Url>,
) -> Result<Vec<crate::ontology::Annotation>> {
    let mut annotations = Vec::new();
    for child in element.children() {
        if child.is_element() && child.tag_name().name() == "Annotation" {
            annotations.push(parse_annotation(&child, base_iri)?);
        }
    }
    Ok(annotations)
}

/// Parse a single `<Annotation>` element:
/// `<Annotation><AnnotationProperty IRI="…"/>value</Annotation>` where value is
/// `<IRI>…</IRI>`, `<Literal …/>` or `<AnonymousIndividual nodeID="…"/>`.
fn parse_annotation(
    element: &roxmltree::Node,
    base_iri: &Option<url::Url>,
) -> Result<crate::ontology::Annotation> {
    let mut property: Option<crate::ontology::AnnotationProperty> = None;
    let mut value: Option<crate::ontology::AnnotationValue> = None;
    for child in element.children().filter(roxmltree::Node::is_element) {
        match child.tag_name().name() {
            "AnnotationProperty" => {
                let iri = entity_iri(&child)?;
                property = Some(crate::ontology::AnnotationProperty {
                    iri: resolve_iri(&iri, base_iri.as_ref())
                        .map_or_else(|_| IRI::new(&iri), |u| IRI::new(u.as_str())),
                });
            }
            "IRI" => {
                let text = child.text().unwrap_or("").trim();
                value = Some(crate::ontology::AnnotationValue::IRI(IRI::new(text)));
            }
            "Literal" => {
                value = Some(crate::ontology::AnnotationValue::Literal(
                    parse_literal_element(&child)?,
                ));
            }
            "AnonymousIndividual" => {
                let node_id = child
                    .attribute("nodeID")
                    .ok_or_else(|| Error::io("AnonymousIndividual missing nodeID attribute"))?;
                value = Some(crate::ontology::AnnotationValue::AnonymousIndividual(
                    crate::ontology::AnonymousIndividual {
                        id: node_id.to_string(),
                    },
                ));
            }
            _ => {}
        }
    }
    let property = property.ok_or_else(|| Error::io("Annotation missing AnnotationProperty"))?;
    let value = value.ok_or_else(|| Error::io("Annotation missing value"))?;
    Ok(crate::ontology::Annotation {
        property,
        value,
        annotations: Vec::new(),
    })
}

/// Attach parsed axiom annotations to the freshly built axiom (F-12).
/// `Declaration` carries no annotation field in this model, so declaration
/// annotations are dropped (documented model limitation).
fn attach_annotations(axiom: &mut Axiom, annotations: Vec<crate::ontology::Annotation>) {
    if annotations.is_empty() {
        return;
    }
    match axiom {
        Axiom::SubClassOf(a) => a.annotations = annotations,
        Axiom::EquivalentClasses(a) => a.annotations = annotations,
        Axiom::DisjointClasses(a) => a.annotations = annotations,
        Axiom::DisjointUnion(a) => a.annotations = annotations,
        Axiom::SubObjectPropertyOf(a) => a.annotations = annotations,
        Axiom::EquivalentObjectProperties(a) => a.annotations = annotations,
        Axiom::DisjointObjectProperties(a) => a.annotations = annotations,
        Axiom::InverseObjectProperties(a) => a.annotations = annotations,
        Axiom::ObjectPropertyDomain(a) => a.annotations = annotations,
        Axiom::ObjectPropertyRange(a) => a.annotations = annotations,
        Axiom::FunctionalObjectProperty(a) => a.annotations = annotations,
        Axiom::InverseFunctionalObjectProperty(a) => a.annotations = annotations,
        Axiom::ReflexiveObjectProperty(a) => a.annotations = annotations,
        Axiom::IrreflexiveObjectProperty(a) => a.annotations = annotations,
        Axiom::SymmetricObjectProperty(a) => a.annotations = annotations,
        Axiom::AsymmetricObjectProperty(a) => a.annotations = annotations,
        Axiom::TransitiveObjectProperty(a) => a.annotations = annotations,
        Axiom::SubDataPropertyOf(a) => a.annotations = annotations,
        Axiom::EquivalentDataProperties(a) => a.annotations = annotations,
        Axiom::DisjointDataProperties(a) => a.annotations = annotations,
        Axiom::DataPropertyDomain(a) => a.annotations = annotations,
        Axiom::DataPropertyRange(a) => a.annotations = annotations,
        Axiom::FunctionalDataProperty(a) => a.annotations = annotations,
        Axiom::SameIndividual(a) => a.annotations = annotations,
        Axiom::DifferentIndividuals(a) => a.annotations = annotations,
        Axiom::ClassAssertion(a) => a.annotations = annotations,
        Axiom::ObjectPropertyAssertion(a) => a.annotations = annotations,
        Axiom::DataPropertyAssertion(a) => a.annotations = annotations,
        Axiom::NegativeObjectPropertyAssertion(a) => a.annotations = annotations,
        Axiom::NegativeDataPropertyAssertion(a) => a.annotations = annotations,
        Axiom::AnnotationAssertion(a) => a.annotations = annotations,
        Axiom::SubAnnotationPropertyOf(a) => a.annotations = annotations,
        Axiom::AnnotationPropertyDomain(a) => a.annotations = annotations,
        Axiom::AnnotationPropertyRange(a) => a.annotations = annotations,
        Axiom::Rule(a) => a.annotations = annotations,
        Axiom::HasKey(a) => a.annotations = annotations,
        Axiom::DatatypeDefinition(a) => a.annotations = annotations,
        Axiom::Declaration(_) => {}
    }
}

/// Parse a single axiom element (used for both full ontologies and fragments)
fn parse_axiom_element(
    element: &roxmltree::Node,
    ontology: &mut Ontology,
    base_iri: &Option<url::Url>,
) -> Result<()> {
    // F-12: ontology-level children that are not axioms.
    match element.tag_name().name() {
        "Import" => {
            let text = element.text().unwrap_or("").trim();
            if !text.is_empty() {
                let iri = resolve_iri(text, base_iri.as_ref())
                    .map_or_else(|_| IRI::new(text), |u| IRI::new(u.as_str()));
                ontology.imports.push(crate::ontology::ImportsDeclaration {
                    imported_ontology_iri: iri,
                });
            }
            return Ok(());
        }
        "Annotation" => {
            // Direct `<Annotation>` child of `<Ontology>` = ontology annotation.
            ontology
                .annotations
                .push(parse_annotation(element, base_iri)?);
            return Ok(());
        }
        _ => {}
    }

    // F-12: parse errors propagate (they were previously swallowed by
    // `if let Ok(...)`, which silently dropped malformed axioms).
    let mut axiom = match element.tag_name().name() {
        "Declaration" => parse_declaration(element)?,
        "SubClassOf" => parse_subclass_of(element, base_iri.as_ref())?,
        "DisjointUnion" => parse_disjoint_union(element, base_iri.as_ref())?,
        "EquivalentClasses" => parse_equivalent_classes(element, base_iri.as_ref())?,
        "DisjointClasses" => parse_disjoint_classes(element, base_iri.as_ref())?,
        "ClassAssertion" => parse_class_assertion(element, base_iri.as_ref())?,
        "ObjectPropertyAssertion" => parse_object_property_assertion(element)?,
        "DataPropertyAssertion" => parse_data_property_assertion(element)?,
        "SubObjectPropertyOf" => parse_sub_object_property_of(element)?,
        "EquivalentObjectProperties" => parse_equivalent_object_properties(element)?,
        "DisjointObjectProperties" => parse_disjoint_object_properties(element)?,
        "SubDataPropertyOf" => parse_sub_data_property_of(element)?,
        "EquivalentDataProperties" => parse_equivalent_data_properties(element)?,
        "DisjointDataProperties" => parse_disjoint_data_properties(element)?,
        "FunctionalObjectProperty" => parse_functional_object_property(element)?,
        "InverseFunctionalObjectProperty" => parse_inverse_functional_object_property(element)?,
        "FunctionalDataProperty" => parse_functional_data_property(element)?,
        "ObjectPropertyDomain" => parse_object_property_domain(element)?,
        "ObjectPropertyRange" => parse_object_property_range(element)?,
        "DataPropertyDomain" => parse_data_property_domain(element)?,
        "DataPropertyRange" => parse_data_property_range(element)?,
        "TransitiveObjectProperty" => parse_transitive_object_property(element)?,
        "SymmetricObjectProperty" => parse_symmetric_object_property(element)?,
        "ReflexiveObjectProperty" => parse_reflexive_object_property(element)?,
        "IrreflexiveObjectProperty" => parse_irreflexive_object_property(element)?,
        "AsymmetricObjectProperty" => parse_asymmetric_object_property(element)?,
        "InverseObjectProperties" => parse_inverse_object_properties(element)?,
        "SameIndividual" => parse_same_individual(element)?,
        "DifferentIndividuals" => parse_different_individuals(element)?,
        "HasKey" => parse_has_key(element, base_iri.as_ref())?,
        // F-04: negative assertions (OWL 2 XML).
        "NegativeObjectPropertyAssertion" => parse_negative_object_property_assertion(element)?,
        "NegativeDataPropertyAssertion" => parse_negative_data_property_assertion(element)?,
        // F-12: axioms previously dropped by the `_ => {}` arm.
        "AnnotationAssertion" => parse_annotation_assertion(element, base_iri.as_ref())?,
        "SubAnnotationPropertyOf" => parse_sub_annotation_property_of(element)?,
        "AnnotationPropertyDomain" => parse_annotation_property_domain(element, base_iri.as_ref())?,
        "AnnotationPropertyRange" => parse_annotation_property_range(element, base_iri.as_ref())?,
        "DatatypeDefinition" => parse_datatype_definition(element, base_iri.as_ref())?,
        "DLSafeRule" | "Rule" => parse_dl_safe_rule(element, base_iri.as_ref())?,
        other => {
            log::debug!("owl_xml: skipping unknown element {other}");
            return Ok(());
        }
    };
    attach_annotations(&mut axiom, parse_axiom_annotations(element, base_iri)?);
    ontology.add_axiom(axiom);
    Ok(())
}

/// Parse a Declaration element
fn parse_declaration(element: &roxmltree::Node) -> Result<Axiom> {
    // Find the entity being declared. Each entity element carries either an
    // `IRI` or an `abbreviatedIRI` attribute (exactly one, OWL 2 XML §3.1).
    for child in element.children().filter(is_content_child) {
        let entity = match child.tag_name().name() {
            "Class" => Some(Entity::Class(IRI::new(&entity_iri(&child)?))),
            "ObjectProperty" => Some(Entity::ObjectProperty(IRI::new(&entity_iri(&child)?))),
            "DataProperty" => Some(Entity::DataProperty(IRI::new(&entity_iri(&child)?))),
            "NamedIndividual" => Some(Entity::NamedIndividual(IRI::new(&entity_iri(&child)?))),
            // F-12: the writer emits these two entity kinds; the reader used
            // to fail with "Invalid Declaration element" (swallowed by the
            // old `if let Ok` dispatch → silent loss).
            "AnnotationProperty" => {
                Some(Entity::AnnotationProperty(IRI::new(&entity_iri(&child)?)))
            }
            "Datatype" => Some(Entity::Datatype(IRI::new(&entity_iri(&child)?))),
            _ => None,
        };
        if let Some(entity) = entity {
            return Ok(Axiom::Declaration(DeclarationAxiom {
                id: generate_axiom_id(),
                entity,
            }));
        }
    }

    Err(Error::io("Invalid Declaration element".to_string()))
}

/// Parse a `SubClassOf` element
fn parse_subclass_of(element: &roxmltree::Node, base_iri: Option<&url::Url>) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();
    if children.len() != 2 {
        return Err(Error::io(
            "SubClassOf must have exactly 2 children".to_string(),
        ));
    }

    let subclass = parse_class_expression(&children[0], base_iri)?;
    let superclass = parse_class_expression(&children[1], base_iri)?;

    Ok(Axiom::SubClassOf(crate::ontology::SubClassOfAxiom {
        id: generate_axiom_id(),
        subclass,
        superclass,
        annotations: Vec::new(),
    }))
}

/// Parse an `EquivalentClasses` element
fn parse_equivalent_classes(
    element: &roxmltree::Node,
    base_iri: Option<&url::Url>,
) -> Result<Axiom> {
    let mut class_expressions = Vec::new();

    for child in element.children().filter(is_content_child) {
        let expr = parse_class_expression(&child, base_iri)?;
        class_expressions.push(expr);
    }

    if class_expressions.len() < 2 {
        return Err(Error::io(
            "EquivalentClasses must have at least 2 classes".to_string(),
        ));
    }

    Ok(Axiom::EquivalentClasses(
        crate::ontology::EquivalentClassesAxiom {
            id: generate_axiom_id(),
            classes: class_expressions,
            annotations: Vec::new(),
        },
    ))
}

/// Parse a `DisjointClasses` element
fn parse_disjoint_classes(element: &roxmltree::Node, base_iri: Option<&url::Url>) -> Result<Axiom> {
    let mut class_expressions = Vec::new();

    for child in element.children().filter(is_content_child) {
        let expr = parse_class_expression(&child, base_iri)?;
        class_expressions.push(expr);
    }

    if class_expressions.len() < 2 {
        return Err(Error::io(
            "DisjointClasses must have at least 2 classes".to_string(),
        ));
    }

    Ok(Axiom::DisjointClasses(
        crate::ontology::DisjointClassesAxiom {
            id: generate_axiom_id(),
            classes: class_expressions,
            annotations: Vec::new(),
        },
    ))
}

/// Parse a `DisjointUnion` element
fn parse_disjoint_union(element: &roxmltree::Node, base_iri: Option<&url::Url>) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();

    if children.len() < 2 {
        return Err(Error::io(
            "DisjointUnion must have at least 2 children (union class + disjoint classes)"
                .to_string(),
        ));
    }

    // First child is the union class
    let union_class = parse_class_expression(&children[0], base_iri)?;

    // Remaining children are the disjoint classes
    let mut disjoint_classes = Vec::new();
    for child in &children[1..] {
        let expr = parse_class_expression(child, base_iri)?;
        disjoint_classes.push(expr);
    }

    Ok(Axiom::DisjointUnion(DisjointUnionAxiom {
        id: generate_axiom_id(),
        class: union_class,
        disjoint_classes,
        annotations: Vec::new(),
    }))
}

/// Parse a `ClassAssertion` element
fn parse_class_assertion(element: &roxmltree::Node, base_iri: Option<&url::Url>) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();
    if children.len() != 2 {
        return Err(Error::io(
            "ClassAssertion must have exactly 2 children".to_string(),
        ));
    }

    let class_expression = parse_class_expression(&children[0], base_iri)?;
    let individual = parse_individual(&children[1])?;

    Ok(Axiom::ClassAssertion(
        crate::ontology::ClassAssertionAxiom {
            id: generate_axiom_id(),
            class: class_expression,
            individual,
            annotations: Vec::new(),
        },
    ))
}

/// Parse an `ObjectPropertyAssertion` element
fn parse_object_property_assertion(element: &roxmltree::Node) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();
    if children.len() != 3 {
        return Err(Error::io(
            "ObjectPropertyAssertion must have exactly 3 children".to_string(),
        ));
    }

    let property = parse_object_property_expression(&children[0])?;
    let source = parse_individual(&children[1])?;
    let target = parse_individual(&children[2])?;

    Ok(Axiom::ObjectPropertyAssertion(
        crate::ontology::ObjectPropertyAssertionAxiom {
            id: generate_axiom_id(),
            property,
            source,
            target,
            annotations: Vec::new(),
        },
    ))
}

/// Parse a `SubObjectPropertyOf` element
fn parse_sub_object_property_of(element: &roxmltree::Node) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();
    if children.len() != 2 {
        return Err(Error::io(
            "SubObjectPropertyOf must have exactly 2 children".to_string(),
        ));
    }

    // F-12: the sub position may be an `ObjectPropertyChain` (property chain
    // inclusion) or an `ObjectInverseOf`.
    let sub_property = if children[0].tag_name().name() == "ObjectPropertyChain" {
        let mut chain = Vec::new();
        for child in children[0].children().filter(is_content_child) {
            chain.push(parse_object_property_expression(&child)?);
        }
        if chain.len() < 2 {
            return Err(Error::io(
                "ObjectPropertyChain must have at least 2 properties".to_string(),
            ));
        }
        crate::ontology::ObjectPropertyExpression::PropertyChain(chain)
    } else {
        parse_object_property_expression(&children[0])?
    };
    let super_property = parse_object_property_expression(&children[1])?;

    Ok(Axiom::SubObjectPropertyOf(
        crate::ontology::SubObjectPropertyOfAxiom {
            id: generate_axiom_id(),
            sub_property,
            super_property,
            annotations: Vec::new(),
        },
    ))
}

/// Parse a `SubDataPropertyOf` element
fn parse_sub_data_property_of(element: &roxmltree::Node) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();
    if children.len() != 2 {
        return Err(Error::io(
            "SubDataPropertyOf must have exactly 2 children".to_string(),
        ));
    }

    let sub_property = parse_data_property_expression(&children[0])?;
    let super_property = parse_data_property_expression(&children[1])?;

    Ok(Axiom::SubDataPropertyOf(
        crate::ontology::SubDataPropertyOfAxiom {
            id: generate_axiom_id(),
            sub_property,
            super_property,
            annotations: Vec::new(),
        },
    ))
}

/// Parse an `EquivalentObjectProperties` element
fn parse_equivalent_object_properties(element: &roxmltree::Node) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();

    if children.len() < 2 {
        return Err(Error::io(
            "EquivalentObjectProperties must have at least 2 children".to_string(),
        ));
    }

    let mut properties = Vec::new();
    for child in children {
        properties.push(parse_object_property_expression(&child)?);
    }

    Ok(Axiom::EquivalentObjectProperties(
        crate::ontology::EquivalentObjectPropertiesAxiom {
            id: generate_axiom_id(),
            properties,
            annotations: Vec::new(),
        },
    ))
}

/// Parse a `DisjointObjectProperties` element
fn parse_disjoint_object_properties(element: &roxmltree::Node) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();

    if children.len() < 2 {
        return Err(Error::io(
            "DisjointObjectProperties must have at least 2 children".to_string(),
        ));
    }

    let mut properties = Vec::new();
    for child in children {
        properties.push(parse_object_property_expression(&child)?);
    }

    Ok(Axiom::DisjointObjectProperties(
        crate::ontology::DisjointObjectPropertiesAxiom {
            id: generate_axiom_id(),
            properties,
            annotations: Vec::new(),
        },
    ))
}

/// Parse an `EquivalentDataProperties` element
fn parse_equivalent_data_properties(element: &roxmltree::Node) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();

    if children.len() < 2 {
        return Err(Error::io(
            "EquivalentDataProperties must have at least 2 children".to_string(),
        ));
    }

    let mut properties = Vec::new();
    for child in children {
        properties.push(parse_data_property_expression(&child)?);
    }

    Ok(Axiom::EquivalentDataProperties(
        crate::ontology::EquivalentDataPropertiesAxiom {
            id: generate_axiom_id(),
            properties,
            annotations: Vec::new(),
        },
    ))
}

/// Parse a `DisjointDataProperties` element
fn parse_disjoint_data_properties(element: &roxmltree::Node) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();

    if children.len() < 2 {
        return Err(Error::io(
            "DisjointDataProperties must have at least 2 children".to_string(),
        ));
    }

    let mut properties = Vec::new();
    for child in children {
        properties.push(parse_data_property_expression(&child)?);
    }

    Ok(Axiom::DisjointDataProperties(
        crate::ontology::DisjointDataPropertiesAxiom {
            id: generate_axiom_id(),
            properties,
            annotations: Vec::new(),
        },
    ))
}

/// Parse a `FunctionalObjectProperty` element
fn parse_functional_object_property(element: &roxmltree::Node) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();
    if children.len() != 1 {
        return Err(Error::io(
            "FunctionalObjectProperty must have exactly 1 child".to_string(),
        ));
    }

    let property = parse_object_property_expression(&children[0])?;

    Ok(Axiom::FunctionalObjectProperty(
        crate::ontology::FunctionalObjectPropertyAxiom {
            id: generate_axiom_id(),
            property,
            annotations: Vec::new(),
        },
    ))
}

/// Parse an `InverseFunctionalObjectProperty` element
fn parse_inverse_functional_object_property(element: &roxmltree::Node) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();
    if children.len() != 1 {
        return Err(Error::io(
            "InverseFunctionalObjectProperty must have exactly 1 child".to_string(),
        ));
    }

    let property = parse_object_property_expression(&children[0])?;

    Ok(Axiom::InverseFunctionalObjectProperty(
        crate::ontology::InverseFunctionalObjectPropertyAxiom {
            id: generate_axiom_id(),
            property,
            annotations: Vec::new(),
        },
    ))
}

/// Parse a `HasKey` element
fn parse_has_key(element: &roxmltree::Node, base_iri: Option<&url::Url>) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();

    if children.is_empty() {
        return Err(Error::io("HasKey must have at least a class".to_string()));
    }

    // First child should be the class
    let class = parse_class_expression(&children[0], base_iri)?;

    let mut object_properties = Vec::new();
    let mut data_properties = Vec::new();

    // Remaining children are properties
    for child in &children[1..] {
        match child.tag_name().name() {
            "ObjectProperty" => {
                object_properties.push(crate::ontology::ObjectPropertyExpression::ObjectProperty(
                    crate::ontology::ObjectProperty {
                        iri: IRI::new(&entity_iri(child)?),
                    },
                ));
            }
            "DataProperty" => {
                data_properties.push(crate::ontology::DataPropertyExpression::DataProperty(
                    crate::ontology::DataProperty {
                        iri: IRI::new(&entity_iri(child)?),
                    },
                ));
            }
            _ => {
                // Skip unknown elements
            }
        }
    }

    Ok(Axiom::HasKey(crate::ontology::HasKeyAxiom {
        id: generate_axiom_id(),
        class,
        object_properties,
        data_properties,
        annotations: Vec::new(),
    }))
}

/// Parse a `TransitiveObjectProperty` element
fn parse_transitive_object_property(element: &roxmltree::Node) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();
    if children.len() != 1 {
        return Err(Error::io(
            "TransitiveObjectProperty must have exactly 1 child".to_string(),
        ));
    }

    let property = parse_object_property_expression(&children[0])?;

    Ok(Axiom::TransitiveObjectProperty(
        crate::ontology::TransitiveObjectPropertyAxiom {
            id: generate_axiom_id(),
            property,
            annotations: Vec::new(),
        },
    ))
}

/// Parse a `SymmetricObjectProperty` element
fn parse_symmetric_object_property(element: &roxmltree::Node) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();
    if children.len() != 1 {
        return Err(Error::io(
            "SymmetricObjectProperty must have exactly 1 child".to_string(),
        ));
    }

    let property = parse_object_property_expression(&children[0])?;

    Ok(Axiom::SymmetricObjectProperty(
        crate::ontology::SymmetricObjectPropertyAxiom {
            id: generate_axiom_id(),
            property,
            annotations: Vec::new(),
        },
    ))
}

/// Parse a `ReflexiveObjectProperty` element
fn parse_reflexive_object_property(element: &roxmltree::Node) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();
    if children.len() != 1 {
        return Err(Error::io(
            "ReflexiveObjectProperty must have exactly 1 child".to_string(),
        ));
    }

    let property = parse_object_property_expression(&children[0])?;

    Ok(Axiom::ReflexiveObjectProperty(
        crate::ontology::ReflexiveObjectPropertyAxiom {
            id: generate_axiom_id(),
            property,
            annotations: Vec::new(),
        },
    ))
}

/// Parse a `IrreflexiveObjectProperty` element
fn parse_irreflexive_object_property(element: &roxmltree::Node) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();
    if children.len() != 1 {
        return Err(Error::io(
            "IrreflexiveObjectProperty must have exactly 1 child".to_string(),
        ));
    }

    let property = parse_object_property_expression(&children[0])?;

    Ok(Axiom::IrreflexiveObjectProperty(
        crate::ontology::IrreflexiveObjectPropertyAxiom {
            id: generate_axiom_id(),
            property,
            annotations: Vec::new(),
        },
    ))
}

/// Parse a `AsymmetricObjectProperty` element
fn parse_asymmetric_object_property(element: &roxmltree::Node) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();
    if children.len() != 1 {
        return Err(Error::io(
            "AsymmetricObjectProperty must have exactly 1 child".to_string(),
        ));
    }

    let property = parse_object_property_expression(&children[0])?;

    Ok(Axiom::AsymmetricObjectProperty(
        crate::ontology::AsymmetricObjectPropertyAxiom {
            id: generate_axiom_id(),
            property,
            annotations: Vec::new(),
        },
    ))
}

/// Parse a `InverseObjectProperties` element
fn parse_inverse_object_properties(element: &roxmltree::Node) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();
    if children.len() != 2 {
        return Err(Error::io(
            "InverseObjectProperties must have exactly 2 children".to_string(),
        ));
    }

    let property1 = parse_object_property_expression(&children[0])?;
    let property2 = parse_object_property_expression(&children[1])?;

    Ok(Axiom::InverseObjectProperties(
        crate::ontology::InverseObjectPropertiesAxiom {
            id: generate_axiom_id(),
            property1,
            property2,
            annotations: Vec::new(),
        },
    ))
}

/// Parse a `SameIndividual` element
fn parse_same_individual(element: &roxmltree::Node) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();
    if children.len() < 2 {
        return Err(Error::io(
            "SameIndividual must have at least 2 children".to_string(),
        ));
    }

    let mut individuals = Vec::new();
    for child in children {
        let individual = parse_individual(&child)?;
        individuals.push(individual);
    }

    Ok(Axiom::SameIndividual(
        crate::ontology::SameIndividualAxiom {
            id: generate_axiom_id(),
            individuals,
            annotations: Vec::new(),
        },
    ))
}

/// Parse a `DifferentIndividuals` element
fn parse_different_individuals(element: &roxmltree::Node) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();
    if children.len() < 2 {
        return Err(Error::io(
            "DifferentIndividuals must have at least 2 children".to_string(),
        ));
    }

    let mut individuals = Vec::new();
    for child in children {
        let individual = parse_individual(&child)?;
        individuals.push(individual);
    }

    Ok(Axiom::DifferentIndividuals(
        crate::ontology::DifferentIndividualsAxiom {
            id: generate_axiom_id(),
            individuals,
            annotations: Vec::new(),
        },
    ))
}

/// Parse a `NegativeObjectPropertyAssertion` element (F-04).
///
/// OWL 2 XML shape — children matched by tag name, order tolerated:
/// `<sourceIndividual><NamedIndividual IRI=…/></sourceIndividual>`,
/// `<assertionProperty><ObjectProperty IRI=…/></assertionProperty>`,
/// `<targetIndividual><NamedIndividual IRI=…/></targetIndividual>`.
fn parse_negative_object_property_assertion(element: &roxmltree::Node) -> Result<Axiom> {
    let mut source: Option<Individual> = None;
    let mut property: Option<ObjectPropertyExpression> = None;
    let mut target: Option<Individual> = None;

    for child in element.children().filter(is_content_child) {
        match child.tag_name().name() {
            "sourceIndividual" => {
                let inner = child.first_element_child().ok_or_else(|| {
                    Error::io("NegativeObjectPropertyAssertion: empty sourceIndividual".to_string())
                })?;
                source = Some(parse_individual(&inner)?);
            }
            "assertionProperty" => {
                let inner = child.first_element_child().ok_or_else(|| {
                    Error::io(
                        "NegativeObjectPropertyAssertion: empty assertionProperty".to_string(),
                    )
                })?;
                property = Some(parse_object_property_expression(&inner)?);
            }
            "targetIndividual" => {
                let inner = child.first_element_child().ok_or_else(|| {
                    Error::io("NegativeObjectPropertyAssertion: empty targetIndividual".to_string())
                })?;
                target = Some(parse_individual(&inner)?);
            }
            _ => {}
        }
    }

    let source = source.ok_or_else(|| {
        Error::io("NegativeObjectPropertyAssertion missing sourceIndividual".to_string())
    })?;
    let property = property.ok_or_else(|| {
        Error::io("NegativeObjectPropertyAssertion missing assertionProperty".to_string())
    })?;
    let target = target.ok_or_else(|| {
        Error::io("NegativeObjectPropertyAssertion missing targetIndividual".to_string())
    })?;

    Ok(Axiom::NegativeObjectPropertyAssertion(
        crate::ontology::NegativeObjectPropertyAssertionAxiom {
            id: generate_axiom_id(),
            source,
            property,
            target,
            annotations: Vec::new(),
        },
    ))
}

/// Parse a `NegativeDataPropertyAssertion` element (F-04) — same shape as the
/// object twin, but the target is a literal: `<targetValue><Literal …/></targetValue>`.
fn parse_negative_data_property_assertion(element: &roxmltree::Node) -> Result<Axiom> {
    let mut source: Option<Individual> = None;
    let mut property: Option<DataPropertyExpression> = None;
    let mut value: Option<crate::ontology::Literal> = None;

    for child in element.children().filter(is_content_child) {
        match child.tag_name().name() {
            "sourceIndividual" => {
                let inner = child.first_element_child().ok_or_else(|| {
                    Error::io("NegativeDataPropertyAssertion: empty sourceIndividual".to_string())
                })?;
                source = Some(parse_individual(&inner)?);
            }
            "assertionProperty" => {
                let inner = child.first_element_child().ok_or_else(|| {
                    Error::io("NegativeDataPropertyAssertion: empty assertionProperty".to_string())
                })?;
                property = Some(parse_data_property_expression(&inner)?);
            }
            "targetValue" => {
                let inner = child.first_element_child().ok_or_else(|| {
                    Error::io("NegativeDataPropertyAssertion: empty targetValue".to_string())
                })?;
                value = Some(parse_literal_element(&inner)?);
            }
            _ => {}
        }
    }

    let source = source.ok_or_else(|| {
        Error::io("NegativeDataPropertyAssertion missing sourceIndividual".to_string())
    })?;
    let property = property.ok_or_else(|| {
        Error::io("NegativeDataPropertyAssertion missing assertionProperty".to_string())
    })?;
    let value = value.ok_or_else(|| {
        Error::io("NegativeDataPropertyAssertion missing targetValue".to_string())
    })?;

    Ok(Axiom::NegativeDataPropertyAssertion(
        crate::ontology::NegativeDataPropertyAssertionAxiom {
            id: generate_axiom_id(),
            individual: source,
            property,
            value,
            annotations: Vec::new(),
        },
    ))
}

/// Parse a `<Literal>` element — `datatypeIRI` / `xml:lang` / plain text (F-04).
fn parse_literal_element(element: &roxmltree::Node) -> Result<crate::ontology::Literal> {
    if element.tag_name().name() != "Literal" {
        return Err(Error::io(format!(
            "Expected Literal element, got {}",
            element.tag_name().name()
        )));
    }
    let value = element.text().unwrap_or("").to_string();
    if let Some(datatype) = element.attribute("datatypeIRI") {
        return Ok(crate::ontology::Literal::with_datatype(
            value,
            IRI::new(datatype),
        ));
    }
    if let Some(lang) = element
        .attribute(("http://www.w3.org/XML/1998/namespace", "lang"))
        .or_else(|| element.attribute("xml:lang"))
    {
        return Ok(crate::ontology::Literal::with_language(
            value,
            lang.to_string(),
        ));
    }
    Ok(crate::ontology::Literal::new(value))
}

/// Parse a `DataPropertyAssertion` element (F-12: previously no reader arm).
fn parse_data_property_assertion(element: &roxmltree::Node) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();
    if children.len() != 3 {
        return Err(Error::io(
            "DataPropertyAssertion must have exactly 3 children".to_string(),
        ));
    }
    let property = parse_data_property_expression(&children[0])?;
    let individual = parse_individual(&children[1])?;
    let value = parse_literal_element(&children[2])?;
    Ok(Axiom::DataPropertyAssertion(
        crate::ontology::DataPropertyAssertionAxiom {
            id: generate_axiom_id(),
            individual,
            property,
            value,
            annotations: Vec::new(),
        },
    ))
}

/// Parse an `<IRI>` text element (used by annotation axioms).
fn parse_iri_text_element(element: &roxmltree::Node) -> Result<IRI> {
    if element.tag_name().name() != "IRI" {
        return Err(Error::io(format!(
            "Expected IRI element, got {}",
            element.tag_name().name()
        )));
    }
    let text = element.text().unwrap_or("").trim();
    if text.is_empty() {
        return Err(Error::io("Empty IRI element".to_string()));
    }
    Ok(IRI::new(text))
}

/// Parse an annotation subject (`<IRI>` or `<AnonymousIndividual>`).
fn parse_annotation_subject(
    element: &roxmltree::Node,
) -> Result<crate::ontology::AnnotationSubject> {
    match element.tag_name().name() {
        "IRI" => Ok(crate::ontology::AnnotationSubject::IRI(
            parse_iri_text_element(element)?,
        )),
        "AnonymousIndividual" => {
            let node_id = element.attribute("nodeID").ok_or_else(|| {
                Error::io("AnonymousIndividual missing nodeID attribute".to_string())
            })?;
            Ok(crate::ontology::AnnotationSubject::AnonymousIndividual(
                crate::ontology::AnonymousIndividual {
                    id: node_id.to_string(),
                },
            ))
        }
        other => Err(Error::io(format!(
            "Unsupported annotation subject: {other}"
        ))),
    }
}

/// Parse an annotation value (`<IRI>`, `<Literal>` or `<AnonymousIndividual>`).
fn parse_annotation_value_element(
    element: &roxmltree::Node,
) -> Result<crate::ontology::AnnotationValue> {
    match element.tag_name().name() {
        "IRI" => Ok(crate::ontology::AnnotationValue::IRI(
            parse_iri_text_element(element)?,
        )),
        "Literal" => Ok(crate::ontology::AnnotationValue::Literal(
            parse_literal_element(element)?,
        )),
        "AnonymousIndividual" => {
            let node_id = element.attribute("nodeID").ok_or_else(|| {
                Error::io("AnonymousIndividual missing nodeID attribute".to_string())
            })?;
            Ok(crate::ontology::AnnotationValue::AnonymousIndividual(
                crate::ontology::AnonymousIndividual {
                    id: node_id.to_string(),
                },
            ))
        }
        other => Err(Error::io(format!("Unsupported annotation value: {other}"))),
    }
}

/// Parse an `AnnotationProperty` element.
fn parse_annotation_property(
    element: &roxmltree::Node,
) -> Result<crate::ontology::AnnotationProperty> {
    if element.tag_name().name() != "AnnotationProperty" {
        return Err(Error::io(format!(
            "Expected AnnotationProperty element, got {}",
            element.tag_name().name()
        )));
    }
    let iri = entity_iri(element)?;
    Ok(crate::ontology::AnnotationProperty {
        iri: IRI::new(&iri),
    })
}

/// Parse an `AnnotationAssertion` element (F-12).
fn parse_annotation_assertion(
    element: &roxmltree::Node,
    _base_iri: Option<&url::Url>,
) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();
    if children.len() != 3 {
        return Err(Error::io(
            "AnnotationAssertion must have exactly 3 children".to_string(),
        ));
    }
    let property = parse_annotation_property(&children[0])?;
    let subject = parse_annotation_subject(&children[1])?;
    let value = parse_annotation_value_element(&children[2])?;
    Ok(Axiom::AnnotationAssertion(
        crate::ontology::AnnotationAssertionAxiom {
            id: generate_axiom_id(),
            subject,
            property,
            value,
            annotations: Vec::new(),
        },
    ))
}

/// Parse a `SubAnnotationPropertyOf` element (F-12).
fn parse_sub_annotation_property_of(element: &roxmltree::Node) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();
    if children.len() != 2 {
        return Err(Error::io(
            "SubAnnotationPropertyOf must have exactly 2 children".to_string(),
        ));
    }
    Ok(Axiom::SubAnnotationPropertyOf(
        crate::ontology::SubAnnotationPropertyOfAxiom {
            id: generate_axiom_id(),
            sub_property: parse_annotation_property(&children[0])?,
            super_property: parse_annotation_property(&children[1])?,
            annotations: Vec::new(),
        },
    ))
}

/// Parse an `AnnotationPropertyDomain` element (F-12).
fn parse_annotation_property_domain(
    element: &roxmltree::Node,
    base_iri: Option<&url::Url>,
) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();
    if children.len() != 2 {
        return Err(Error::io(
            "AnnotationPropertyDomain must have exactly 2 children".to_string(),
        ));
    }
    Ok(Axiom::AnnotationPropertyDomain(
        crate::ontology::AnnotationPropertyDomainAxiom {
            id: generate_axiom_id(),
            property: parse_annotation_property(&children[0])?,
            domain: parse_class_expression(&children[1], base_iri)?,
            annotations: Vec::new(),
        },
    ))
}

/// Parse an `AnnotationPropertyRange` element (F-12).
fn parse_annotation_property_range(
    element: &roxmltree::Node,
    _base_iri: Option<&url::Url>,
) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();
    if children.len() != 2 {
        return Err(Error::io(
            "AnnotationPropertyRange must have exactly 2 children".to_string(),
        ));
    }
    Ok(Axiom::AnnotationPropertyRange(
        crate::ontology::AnnotationPropertyRangeAxiom {
            id: generate_axiom_id(),
            property: parse_annotation_property(&children[0])?,
            range: parse_data_range(&children[1])?,
            annotations: Vec::new(),
        },
    ))
}

/// Parse a `DatatypeDefinition` element (F-12).
fn parse_datatype_definition(
    element: &roxmltree::Node,
    _base_iri: Option<&url::Url>,
) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();
    if children.len() != 2 {
        return Err(Error::io(
            "DatatypeDefinition must have exactly 2 children".to_string(),
        ));
    }
    if children[0].tag_name().name() != "Datatype" {
        return Err(Error::io(
            "DatatypeDefinition must start with a Datatype child".to_string(),
        ));
    }
    let datatype_iri = entity_iri(&children[0])?;
    Ok(Axiom::DatatypeDefinition(
        crate::ontology::datatypes::DatatypeDefinitionAxiom {
            id: generate_axiom_id(),
            datatype: IRI::new(&datatype_iri),
            data_range: parse_data_range(&children[1])?,
            annotations: Vec::new(),
        },
    ))
}

/// Parse a SWRL individual argument (`<Variable>` or an individual element).
fn parse_swrl_i_argument(
    element: &roxmltree::Node,
) -> Result<crate::ontology::axioms::SWRLIArgument> {
    if element.tag_name().name() == "Variable" {
        let iri = element
            .attribute("IRI")
            .ok_or_else(|| Error::io("Variable missing IRI attribute".to_string()))?;
        return Ok(crate::ontology::axioms::SWRLIArgument::Variable(
            crate::ontology::axioms::SWRLVariable { iri: IRI::new(iri) },
        ));
    }
    Ok(crate::ontology::axioms::SWRLIArgument::Individual(
        parse_individual(element)?,
    ))
}

/// Parse a SWRL data argument (`<Variable>` or `<Literal>`).
fn parse_swrl_d_argument(
    element: &roxmltree::Node,
) -> Result<crate::ontology::axioms::SWRLDArgument> {
    if element.tag_name().name() == "Variable" {
        let iri = element
            .attribute("IRI")
            .ok_or_else(|| Error::io("Variable missing IRI attribute".to_string()))?;
        return Ok(crate::ontology::axioms::SWRLDArgument::Variable(
            crate::ontology::axioms::SWRLVariable { iri: IRI::new(iri) },
        ));
    }
    Ok(crate::ontology::axioms::SWRLDArgument::Literal(
        parse_literal_element(element)?,
    ))
}

/// Parse one SWRL atom of a `DLSafeRule` (F-12).
fn parse_swrl_atom(
    element: &roxmltree::Node,
    base_iri: Option<&url::Url>,
) -> Result<crate::ontology::axioms::SWRLAtom> {
    use crate::ontology::axioms::SWRLAtom;
    let children: Vec<_> = element.children().filter(is_content_child).collect();
    match element.tag_name().name() {
        "ClassAtom" => {
            if children.len() != 2 {
                return Err(Error::io(
                    "ClassAtom must have exactly 2 children".to_string(),
                ));
            }
            Ok(SWRLAtom::ClassAtom {
                predicate: parse_class_expression(&children[0], base_iri)?,
                argument: parse_swrl_i_argument(&children[1])?,
            })
        }
        "ObjectPropertyAtom" => {
            if children.len() != 3 {
                return Err(Error::io(
                    "ObjectPropertyAtom must have exactly 3 children".to_string(),
                ));
            }
            Ok(SWRLAtom::ObjectPropertyAtom {
                predicate: parse_object_property_expression(&children[0])?,
                first_argument: parse_swrl_i_argument(&children[1])?,
                second_argument: parse_swrl_i_argument(&children[2])?,
            })
        }
        "DataPropertyAtom" => {
            if children.len() != 3 {
                return Err(Error::io(
                    "DataPropertyAtom must have exactly 3 children".to_string(),
                ));
            }
            Ok(SWRLAtom::DataPropertyAtom {
                predicate: parse_data_property_expression(&children[0])?,
                first_argument: parse_swrl_i_argument(&children[1])?,
                second_argument: parse_swrl_d_argument(&children[2])?,
            })
        }
        "DataRangeAtom" => {
            if children.len() != 2 {
                return Err(Error::io(
                    "DataRangeAtom must have exactly 2 children".to_string(),
                ));
            }
            Ok(SWRLAtom::DataRangeAtom {
                predicate: parse_data_range(&children[0])?,
                argument: parse_swrl_d_argument(&children[1])?,
            })
        }
        "SameIndividualAtom" | "DifferentIndividualsAtom" => {
            if children.len() != 2 {
                return Err(Error::io(format!(
                    "{} must have exactly 2 children",
                    element.tag_name().name()
                )));
            }
            let first_argument = parse_swrl_i_argument(&children[0])?;
            let second_argument = parse_swrl_i_argument(&children[1])?;
            Ok(if element.tag_name().name() == "SameIndividualAtom" {
                SWRLAtom::SameIndividualAtom {
                    first_argument,
                    second_argument,
                }
            } else {
                SWRLAtom::DifferentIndividualsAtom {
                    first_argument,
                    second_argument,
                }
            })
        }
        "BuiltInAtom" => {
            let first = children
                .first()
                .ok_or_else(|| Error::io("BuiltInAtom must have an IRI child".to_string()))?;
            let predicate = parse_iri_text_element(first)?;
            let mut arguments = Vec::new();
            for child in children.iter().skip(1) {
                arguments.push(parse_swrl_d_argument(child)?);
            }
            Ok(SWRLAtom::BuiltInAtom {
                predicate,
                arguments,
            })
        }
        other => Err(Error::io(format!("Unsupported SWRL atom: {other}"))),
    }
}

/// Parse a `DLSafeRule` element (F-12: `<DLSafeRule><Body>…</Body><Head>…</Head></DLSafeRule>`).
fn parse_dl_safe_rule(element: &roxmltree::Node, base_iri: Option<&url::Url>) -> Result<Axiom> {
    let mut body = Vec::new();
    let mut head = Vec::new();
    for child in element.children().filter(is_content_child) {
        match child.tag_name().name() {
            "Body" => {
                for atom in child.children().filter(is_content_child) {
                    body.push(parse_swrl_atom(&atom, base_iri)?);
                }
            }
            "Head" => {
                for atom in child.children().filter(is_content_child) {
                    head.push(parse_swrl_atom(&atom, base_iri)?);
                }
            }
            other => {
                return Err(Error::io(format!(
                    "Unexpected element in DLSafeRule: {other}"
                )));
            }
        }
    }
    Ok(Axiom::Rule(crate::ontology::SWRLRuleAxiom::new(
        generate_axiom_id(),
        crate::ontology::SWRLRule::new(head, body),
    )))
}

/// Parse a class expression
fn parse_class_expression(
    element: &roxmltree::Node,
    base_iri: Option<&url::Url>,
) -> Result<ClassExpression> {
    match element.tag_name().name() {
        "Class" => {
            let iri = entity_iri(element)?;
            // A few axiom helpers historically pass `None` here; fall back
            // to the declaring document's base IRI so relative class IRIs
            // still resolve (OWL 2 XML §3.1).
            let document_base = document_base_iri(element);
            let resolved_iri = resolve_iri(&iri, base_iri.or(document_base.as_ref()))?;
            Ok(ClassExpression::Class(Class {
                iri: resolved_iri.into(),
            }))
        }
        "ObjectIntersectionOf" => {
            let mut operands = Vec::new();
            for child in element.children().filter(is_content_child) {
                operands.push(parse_class_expression(&child, base_iri)?);
            }
            Ok(ClassExpression::ObjectIntersectionOf(operands))
        }
        "ObjectUnionOf" => {
            let mut operands = Vec::new();
            for child in element.children().filter(is_content_child) {
                operands.push(parse_class_expression(&child, base_iri)?);
            }
            Ok(ClassExpression::ObjectUnionOf(operands))
        }
        "ObjectComplementOf" => {
            let children: Vec<_> = element.children().filter(is_content_child).collect();
            if children.len() != 1 {
                return Err(Error::io(
                    "ObjectComplementOf must have exactly 1 child".to_string(),
                ));
            }
            let operand = Box::new(parse_class_expression(&children[0], base_iri)?);
            Ok(ClassExpression::ObjectComplementOf(operand))
        }
        "ObjectSomeValuesFrom" => {
            let children: Vec<_> = element.children().filter(is_content_child).collect();
            if children.len() != 2 {
                return Err(Error::io(
                    "ObjectSomeValuesFrom must have exactly 2 children".to_string(),
                ));
            }
            let property = parse_object_property_expression(&children[0])?;
            let filler = Box::new(parse_class_expression(&children[1], base_iri)?);
            Ok(ClassExpression::ObjectSomeValuesFrom { property, filler })
        }
        "ObjectAllValuesFrom" => {
            let children: Vec<_> = element.children().filter(is_content_child).collect();
            if children.len() != 2 {
                return Err(Error::io(
                    "ObjectAllValuesFrom must have exactly 2 children".to_string(),
                ));
            }
            let property = parse_object_property_expression(&children[0])?;
            let filler = Box::new(parse_class_expression(&children[1], base_iri)?);
            Ok(ClassExpression::ObjectAllValuesFrom { property, filler })
        }
        "ObjectOneOf" => {
            let mut individuals = Vec::new();
            for child in element.children().filter(is_content_child) {
                individuals.push(parse_individual(&child)?);
            }
            Ok(ClassExpression::ObjectOneOf(individuals))
        }
        // ── F-12: constructors previously rejected with Err ──────────────
        "ObjectHasValue" => {
            let children: Vec<_> = element.children().filter(is_content_child).collect();
            if children.len() != 2 {
                return Err(Error::io(
                    "ObjectHasValue must have exactly 2 children".to_string(),
                ));
            }
            let property = parse_object_property_expression(&children[0])?;
            let value = parse_individual(&children[1])?;
            Ok(ClassExpression::ObjectHasValue { property, value })
        }
        "ObjectHasSelf" => {
            let children: Vec<_> = element.children().filter(is_content_child).collect();
            if children.len() != 1 {
                return Err(Error::io(
                    "ObjectHasSelf must have exactly 1 child".to_string(),
                ));
            }
            let property = parse_object_property_expression(&children[0])?;
            Ok(ClassExpression::ObjectHasSelf { property })
        }
        "ObjectMinCardinality" | "ObjectMaxCardinality" | "ObjectExactCardinality" => {
            let cardinality = parse_cardinality_attribute(element)?;
            let children: Vec<_> = element.children().filter(is_content_child).collect();
            if children.is_empty() || children.len() > 2 {
                return Err(Error::io(format!(
                    "{} must have a property child and an optional filler class",
                    element.tag_name().name()
                )));
            }
            let property = parse_object_property_expression(&children[0])?;
            let filler = if children.len() == 2 {
                Box::new(parse_class_expression(&children[1], base_iri)?)
            } else {
                Box::new(ClassExpression::Class(Class::thing()))
            };
            Ok(match element.tag_name().name() {
                "ObjectMinCardinality" => ClassExpression::ObjectMinCardinality {
                    property,
                    cardinality,
                    filler,
                },
                "ObjectMaxCardinality" => ClassExpression::ObjectMaxCardinality {
                    property,
                    cardinality,
                    filler,
                },
                _ => ClassExpression::ObjectExactCardinality {
                    property,
                    cardinality,
                    filler,
                },
            })
        }
        "DataSomeValuesFrom" | "DataAllValuesFrom" => {
            let children: Vec<_> = element.children().filter(is_content_child).collect();
            if children.len() != 2 {
                return Err(Error::io(format!(
                    "{} must have exactly 2 children",
                    element.tag_name().name()
                )));
            }
            let property = parse_data_property_expression(&children[0])?;
            let filler = parse_data_range(&children[1])?;
            Ok(if element.tag_name().name() == "DataSomeValuesFrom" {
                ClassExpression::DataSomeValuesFrom { property, filler }
            } else {
                ClassExpression::DataAllValuesFrom { property, filler }
            })
        }
        "DataHasValue" => {
            let children: Vec<_> = element.children().filter(is_content_child).collect();
            if children.len() != 2 {
                return Err(Error::io(
                    "DataHasValue must have exactly 2 children".to_string(),
                ));
            }
            let property = parse_data_property_expression(&children[0])?;
            let value = parse_literal_element(&children[1])?;
            Ok(ClassExpression::DataHasValue { property, value })
        }
        "DataMinCardinality" | "DataMaxCardinality" | "DataExactCardinality" => {
            let cardinality = parse_cardinality_attribute(element)?;
            let children: Vec<_> = element.children().filter(is_content_child).collect();
            if children.is_empty() || children.len() > 2 {
                return Err(Error::io(format!(
                    "{} must have a data property child and an optional data range",
                    element.tag_name().name()
                )));
            }
            let property = parse_data_property_expression(&children[0])?;
            let filler = if children.len() == 2 {
                parse_data_range(&children[1])?
            } else {
                // Unqualified data cardinality: top data range (rdfs:Literal),
                // mirroring `rdf_to_owl::resolve_restriction`.
                DataRange::Datatype(IRI::new("http://www.w3.org/2000/01/rdf-schema#Literal"))
            };
            Ok(match element.tag_name().name() {
                "DataMinCardinality" => ClassExpression::DataMinCardinality {
                    property,
                    cardinality,
                    filler,
                },
                "DataMaxCardinality" => ClassExpression::DataMaxCardinality {
                    property,
                    cardinality,
                    filler,
                },
                _ => ClassExpression::DataExactCardinality {
                    property,
                    cardinality,
                    filler,
                },
            })
        }
        _ => Err(Error::io(format!(
            "Unsupported class expression: {}",
            element.tag_name().name()
        ))),
    }
}

/// Read the required `cardinality="…"` attribute of a cardinality element.
fn parse_cardinality_attribute(element: &roxmltree::Node) -> Result<u32> {
    element
        .attribute("cardinality")
        .and_then(|v| v.parse::<u32>().ok())
        .ok_or_else(|| {
            Error::io(format!(
                "{} missing valid cardinality attribute",
                element.tag_name().name()
            ))
        })
}

/// Parse an object property expression
fn parse_object_property_expression(element: &roxmltree::Node) -> Result<ObjectPropertyExpression> {
    match element.tag_name().name() {
        "ObjectProperty" => Ok(ObjectPropertyExpression::ObjectProperty(ObjectProperty {
            iri: IRI::new(&entity_iri(element)?),
        })),
        "ObjectInverseOf" => {
            let children: Vec<_> = element.children().filter(is_content_child).collect();
            if children.len() != 1 {
                return Err(Error::io(
                    "ObjectInverseOf must have exactly 1 child".to_string(),
                ));
            }
            // Parse the child as ObjectProperty, not ObjectPropertyExpression
            let property = ObjectProperty {
                iri: IRI::new(&entity_iri(&children[0])?),
            };
            Ok(ObjectPropertyExpression::InverseObjectProperty(property))
        }
        _ => Err(Error::io(format!(
            "Unsupported object property expression: {}",
            element.tag_name().name()
        ))),
    }
}

/// Parse an individual
fn parse_individual(element: &roxmltree::Node) -> Result<Individual> {
    match element.tag_name().name() {
        "NamedIndividual" => {
            let iri = entity_iri(element)?;
            // `Individual` stores a `Url`, so a relative IRI must be
            // resolved against the document's base (OWL 2 XML §3.1).
            let resolved = resolve_iri(&iri, document_base_iri(element).as_ref())?;
            Ok(Individual::Named(NamedIndividual {
                iri: resolved.into(),
            }))
        }
        // F-12: anonymous individuals round-trip (writer emits nodeID).
        "AnonymousIndividual" => {
            if let Some(node_id) = element.attribute("nodeID") {
                Ok(Individual::Anonymous(
                    crate::ontology::AnonymousIndividual {
                        id: node_id.to_string(),
                    },
                ))
            } else {
                Err(Error::io(
                    "AnonymousIndividual element missing nodeID attribute".to_string(),
                ))
            }
        }
        _ => Err(Error::io(format!(
            "Unsupported individual type: {}",
            element.tag_name().name()
        ))),
    }
}

/// Parse OWL XML from file
pub fn parse_file<P: AsRef<Path>>(path: P) -> Result<Ontology> {
    let file = File::open(path).map_err(|e| Error::io(format!("Failed to open file: {e}")))?;

    let mut reader = BufReader::new(file);
    let mut content = String::new();
    reader
        .read_to_string(&mut content)
        .map_err(|e| Error::io(format!("Failed to read file: {e}")))?;

    parse(&content)
}

/// OWL XML serializer using common infrastructure
#[derive(Debug, Clone)]
pub struct OwlXmlSerializer {
    config: SerializerConfig,
}

impl OwlXmlSerializer {
    /// Create a new OWL XML serializer with default configuration
    #[must_use]
    pub fn new() -> Self {
        Self {
            config: SerializerConfig::default(),
        }
    }

    /// Create a new OWL XML serializer with explicit configuration
    #[must_use]
    pub fn with_config(config: SerializerConfig) -> Self {
        Self { config }
    }
}

impl Default for OwlXmlSerializer {
    fn default() -> Self {
        Self::new()
    }
}

impl OntologySerializer for OwlXmlSerializer {
    /// Serialize an ontology to OWL XML format string
    fn serialize(&self, ontology: &Ontology) -> Result<String> {
        self.serialize_with_config(ontology, &self.config)
    }
}

impl OwlXmlSerializer {
    /// Serialize with explicit configuration
    pub fn serialize_with_config(
        &self,
        ontology: &Ontology,
        config: &SerializerConfig,
    ) -> Result<String> {
        let indent = " ".repeat(config.indent_size);
        let mut output = String::new();

        if config.add_banner {
            output.push_str(&crate::parsers::common::generate_banner());
            output.push('\n');
        }

        // Write XML declaration and namespace declarations
        output.push_str("<?xml version=\"1.0\"?>\n");
        output.push_str("<Ontology xmlns=\"http://www.w3.org/2002/07/owl#\"\n");
        output.push_str("         xml:base=\"http://www.w3.org/2002/07/owl#\"\n");
        output.push_str("         xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"\n");
        output.push_str("         xmlns:xml=\"http://www.w3.org/XML/1998/namespace\"\n");
        output.push_str("         xmlns:xsd=\"http://www.w3.org/2001/XMLSchema#\"\n");
        output.push_str("         xmlns:rdfs=\"http://www.w3.org/2000/01/rdf-schema#\"");
        for (pfx, ns) in &config.namespace_map {
            output.push_str(&format!("\n         xmlns:{pfx}=\"{ns}\""));
        }
        for (pfx, iri) in &ontology.prefixes {
            if !config.namespace_map.contains_key(pfx) {
                output.push_str(&format!("\n         xmlns:{pfx}=\"{iri}\""));
            }
        }

        // Add ontology IRI and version IRI if present
        if let Some(onto_iri) = ontology.get_iri() {
            output.push_str(&format!("\n{indent}ontologyIRI=\"{onto_iri}\""));
            if let Some(version_iri) = &ontology.id.version_iri {
                output.push_str(&format!("\n{indent}versionIRI=\"{version_iri}\""));
            }
            output.push_str(">\n");
        } else {
            output.push_str(">\n");
        }

        // Write imports
        for import in &ontology.imports {
            output.push_str(&format!(
                "{indent}<Import>{}</Import>\n",
                import.imported_ontology_iri
            ));
        }

        // Write ontology annotations
        for annotation in &ontology.annotations {
            output.push_str(&format!(
                "{indent}{}\n",
                serialize_annotation_xml(annotation, 1)
            ));
        }

        // Write axioms
        for axiom in ontology.axioms() {
            output.push_str(&format!("{indent}{}\n", serialize_axiom_xml(axiom)?));
        }

        output.push_str("</Ontology>\n");
        Ok(output)
    }
}

/// Save ontology to OWL XML file
pub fn save_file<P: AsRef<Path>>(ontology: &Ontology, path: P) -> Result<()> {
    let serializer = OwlXmlSerializer::new();
    serializer.serialize_to_file(ontology, path)
}

/// Escape XML special characters in text/attribute positions (F-13: literal
/// values and IRIs containing `&`/`<`/`>` previously produced malformed XML
/// that re-parsed to a different value).
fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

/// Serialize an axiom to OWL 2 XML (F-13: every axiom kind is representable;
/// an ontology the serializer cannot represent fails loudly with `Err` instead
/// of writing an `<!-- Unsupported … -->` comment that the reader would then
/// silently lose).
fn serialize_axiom_xml(axiom: &Axiom) -> Result<String> {
    let anns = |a: &[crate::ontology::Annotation]| serialize_axiom_annotations(a);
    Ok(match axiom {
        Axiom::Declaration(decl) => {
            format!(
                "<Declaration>{}</Declaration>",
                serialize_entity_xml(&decl.entity)
            )
        }
        Axiom::SubClassOf(ax) => format!(
            "<SubClassOf>{}{}{}</SubClassOf>",
            anns(&ax.annotations),
            serialize_class_expression_xml(&ax.subclass)?,
            serialize_class_expression_xml(&ax.superclass)?
        ),
        Axiom::EquivalentClasses(ax) => {
            let mut body = anns(&ax.annotations);
            for ce in &ax.classes {
                body.push_str(&serialize_class_expression_xml(ce)?);
            }
            format!("<EquivalentClasses>{body}</EquivalentClasses>")
        }
        Axiom::DisjointClasses(ax) => {
            let mut body = anns(&ax.annotations);
            for ce in &ax.classes {
                body.push_str(&serialize_class_expression_xml(ce)?);
            }
            format!("<DisjointClasses>{body}</DisjointClasses>")
        }
        Axiom::DisjointUnion(ax) => {
            let mut body = anns(&ax.annotations);
            body.push_str(&serialize_class_expression_xml(&ax.class)?);
            for ce in &ax.disjoint_classes {
                body.push_str(&serialize_class_expression_xml(ce)?);
            }
            format!("<DisjointUnion>{body}</DisjointUnion>")
        }
        Axiom::SubObjectPropertyOf(ax) => {
            let sub = match &ax.sub_property {
                ObjectPropertyExpression::PropertyChain(chain) => {
                    let mut inner = String::new();
                    for p in chain {
                        inner.push_str(&serialize_object_property_expression_xml(p)?);
                    }
                    format!("<ObjectPropertyChain>{inner}</ObjectPropertyChain>")
                }
                other => serialize_object_property_expression_xml(other)?,
            };
            format!(
                "<SubObjectPropertyOf>{}{}{}</SubObjectPropertyOf>",
                anns(&ax.annotations),
                sub,
                serialize_object_property_expression_xml(&ax.super_property)?
            )
        }
        Axiom::EquivalentObjectProperties(ax) => {
            let mut body = anns(&ax.annotations);
            for p in &ax.properties {
                body.push_str(&serialize_object_property_expression_xml(p)?);
            }
            format!("<EquivalentObjectProperties>{body}</EquivalentObjectProperties>")
        }
        Axiom::DisjointObjectProperties(ax) => {
            let mut body = anns(&ax.annotations);
            for p in &ax.properties {
                body.push_str(&serialize_object_property_expression_xml(p)?);
            }
            format!("<DisjointObjectProperties>{body}</DisjointObjectProperties>")
        }
        Axiom::InverseObjectProperties(ax) => format!(
            "<InverseObjectProperties>{}{}{}</InverseObjectProperties>",
            anns(&ax.annotations),
            serialize_object_property_expression_xml(&ax.property1)?,
            serialize_object_property_expression_xml(&ax.property2)?
        ),
        Axiom::ObjectPropertyDomain(ax) => format!(
            "<ObjectPropertyDomain>{}{}{}</ObjectPropertyDomain>",
            anns(&ax.annotations),
            serialize_object_property_expression_xml(&ax.property)?,
            serialize_class_expression_xml(&ax.domain)?
        ),
        Axiom::ObjectPropertyRange(ax) => format!(
            "<ObjectPropertyRange>{}{}{}</ObjectPropertyRange>",
            anns(&ax.annotations),
            serialize_object_property_expression_xml(&ax.property)?,
            serialize_class_expression_xml(&ax.range)?
        ),
        Axiom::FunctionalObjectProperty(ax) => format!(
            "<FunctionalObjectProperty>{}{}</FunctionalObjectProperty>",
            anns(&ax.annotations),
            serialize_object_property_expression_xml(&ax.property)?
        ),
        Axiom::InverseFunctionalObjectProperty(ax) => format!(
            "<InverseFunctionalObjectProperty>{}{}</InverseFunctionalObjectProperty>",
            anns(&ax.annotations),
            serialize_object_property_expression_xml(&ax.property)?
        ),
        Axiom::ReflexiveObjectProperty(ax) => format!(
            "<ReflexiveObjectProperty>{}{}</ReflexiveObjectProperty>",
            anns(&ax.annotations),
            serialize_object_property_expression_xml(&ax.property)?
        ),
        Axiom::IrreflexiveObjectProperty(ax) => format!(
            "<IrreflexiveObjectProperty>{}{}</IrreflexiveObjectProperty>",
            anns(&ax.annotations),
            serialize_object_property_expression_xml(&ax.property)?
        ),
        Axiom::SymmetricObjectProperty(ax) => format!(
            "<SymmetricObjectProperty>{}{}</SymmetricObjectProperty>",
            anns(&ax.annotations),
            serialize_object_property_expression_xml(&ax.property)?
        ),
        Axiom::AsymmetricObjectProperty(ax) => format!(
            "<AsymmetricObjectProperty>{}{}</AsymmetricObjectProperty>",
            anns(&ax.annotations),
            serialize_object_property_expression_xml(&ax.property)?
        ),
        Axiom::TransitiveObjectProperty(ax) => format!(
            "<TransitiveObjectProperty>{}{}</TransitiveObjectProperty>",
            anns(&ax.annotations),
            serialize_object_property_expression_xml(&ax.property)?
        ),
        Axiom::SubDataPropertyOf(ax) => format!(
            "<SubDataPropertyOf>{}{}{}</SubDataPropertyOf>",
            anns(&ax.annotations),
            serialize_data_property_expression_xml(&ax.sub_property),
            serialize_data_property_expression_xml(&ax.super_property)
        ),
        Axiom::EquivalentDataProperties(ax) => {
            let mut body = anns(&ax.annotations);
            for p in &ax.properties {
                body.push_str(&serialize_data_property_expression_xml(p));
            }
            format!("<EquivalentDataProperties>{body}</EquivalentDataProperties>")
        }
        Axiom::DisjointDataProperties(ax) => {
            let mut body = anns(&ax.annotations);
            for p in &ax.properties {
                body.push_str(&serialize_data_property_expression_xml(p));
            }
            format!("<DisjointDataProperties>{body}</DisjointDataProperties>")
        }
        Axiom::DataPropertyDomain(ax) => format!(
            "<DataPropertyDomain>{}{}{}</DataPropertyDomain>",
            anns(&ax.annotations),
            serialize_data_property_expression_xml(&ax.property),
            serialize_class_expression_xml(&ax.domain)?
        ),
        Axiom::DataPropertyRange(ax) => format!(
            "<DataPropertyRange>{}{}{}</DataPropertyRange>",
            anns(&ax.annotations),
            serialize_data_property_expression_xml(&ax.property),
            serialize_data_range_xml(&ax.range)?
        ),
        Axiom::FunctionalDataProperty(ax) => format!(
            "<FunctionalDataProperty>{}{}</FunctionalDataProperty>",
            anns(&ax.annotations),
            serialize_data_property_expression_xml(&ax.property)
        ),
        Axiom::SameIndividual(ax) => {
            let mut body = anns(&ax.annotations);
            for ind in &ax.individuals {
                body.push_str(&serialize_individual_xml(ind));
            }
            format!("<SameIndividual>{body}</SameIndividual>")
        }
        Axiom::DifferentIndividuals(ax) => {
            let mut body = anns(&ax.annotations);
            for ind in &ax.individuals {
                body.push_str(&serialize_individual_xml(ind));
            }
            format!("<DifferentIndividuals>{body}</DifferentIndividuals>")
        }
        Axiom::ClassAssertion(ax) => format!(
            "<ClassAssertion>{}{}{}</ClassAssertion>",
            anns(&ax.annotations),
            serialize_class_expression_xml(&ax.class)?,
            serialize_individual_xml(&ax.individual)
        ),
        Axiom::ObjectPropertyAssertion(ax) => format!(
            "<ObjectPropertyAssertion>{}{}{}{}</ObjectPropertyAssertion>",
            anns(&ax.annotations),
            serialize_object_property_expression_xml(&ax.property)?,
            serialize_individual_xml(&ax.source),
            serialize_individual_xml(&ax.target)
        ),
        Axiom::DataPropertyAssertion(ax) => format!(
            "<DataPropertyAssertion>{}{}{}{}</DataPropertyAssertion>",
            anns(&ax.annotations),
            serialize_data_property_expression_xml(&ax.property),
            serialize_individual_xml(&ax.individual),
            serialize_literal_xml(&ax.value)
        ),
        // F-04: negative assertions in the OWL 2 XML shape.
        Axiom::NegativeObjectPropertyAssertion(ax) => format!(
            "<NegativeObjectPropertyAssertion>\
             {}\
             <sourceIndividual>{}</sourceIndividual>\
             <assertionProperty>{}</assertionProperty>\
             <targetIndividual>{}</targetIndividual>\
             </NegativeObjectPropertyAssertion>",
            anns(&ax.annotations),
            serialize_individual_xml(&ax.source),
            serialize_object_property_expression_xml(&ax.property)?,
            serialize_individual_xml(&ax.target),
        ),
        Axiom::NegativeDataPropertyAssertion(ax) => format!(
            "<NegativeDataPropertyAssertion>\
             {}\
             <sourceIndividual>{}</sourceIndividual>\
             <assertionProperty>{}</assertionProperty>\
             <targetValue>{}</targetValue>\
             </NegativeDataPropertyAssertion>",
            anns(&ax.annotations),
            serialize_individual_xml(&ax.individual),
            serialize_data_property_expression_xml(&ax.property),
            serialize_literal_xml(&ax.value),
        ),
        Axiom::AnnotationAssertion(ax) => {
            let subject = match &ax.subject {
                crate::ontology::AnnotationSubject::IRI(iri) => {
                    format!("<IRI>{}</IRI>", xml_escape(iri.as_str()))
                }
                crate::ontology::AnnotationSubject::AnonymousIndividual(ind) => {
                    format!("<AnonymousIndividual nodeID=\"{}\"/>", xml_escape(&ind.id))
                }
            };
            format!(
                "<AnnotationAssertion>{}<AnnotationProperty IRI=\"{}\"/>{subject}{}</AnnotationAssertion>",
                anns(&ax.annotations),
                xml_escape(ax.property.iri.as_str()),
                serialize_annotation_value_xml(&ax.value),
            )
        }
        Axiom::SubAnnotationPropertyOf(ax) => format!(
            "<SubAnnotationPropertyOf>{}<AnnotationProperty IRI=\"{}\"/><AnnotationProperty IRI=\"{}\"/></SubAnnotationPropertyOf>",
            anns(&ax.annotations),
            xml_escape(ax.sub_property.iri.as_str()),
            xml_escape(ax.super_property.iri.as_str()),
        ),
        Axiom::AnnotationPropertyDomain(ax) => format!(
            "<AnnotationPropertyDomain>{}<AnnotationProperty IRI=\"{}\"/>{}</AnnotationPropertyDomain>",
            anns(&ax.annotations),
            xml_escape(ax.property.iri.as_str()),
            serialize_class_expression_xml(&ax.domain)?,
        ),
        Axiom::AnnotationPropertyRange(ax) => format!(
            "<AnnotationPropertyRange>{}<AnnotationProperty IRI=\"{}\"/>{}</AnnotationPropertyRange>",
            anns(&ax.annotations),
            xml_escape(ax.property.iri.as_str()),
            serialize_data_range_xml(&ax.range)?,
        ),
        Axiom::HasKey(ax) => {
            let mut body = anns(&ax.annotations);
            body.push_str(&serialize_class_expression_xml(&ax.class)?);
            for p in &ax.object_properties {
                body.push_str(&serialize_object_property_expression_xml(p)?);
            }
            for p in &ax.data_properties {
                body.push_str(&serialize_data_property_expression_xml(p));
            }
            format!("<HasKey>{body}</HasKey>")
        }
        Axiom::DatatypeDefinition(ax) => format!(
            "<DatatypeDefinition>{}<Datatype IRI=\"{}\"/>{}</DatatypeDefinition>",
            anns(&ax.annotations),
            xml_escape(ax.datatype.as_str()),
            serialize_data_range_xml(&ax.data_range)?,
        ),
        Axiom::Rule(ax) => {
            let mut body = anns(&ax.annotations);
            body.push_str("<Body>");
            for atom in &ax.rule.body {
                body.push_str(&serialize_swrl_atom_xml(atom)?);
            }
            body.push_str("</Body><Head>");
            for atom in &ax.rule.head {
                body.push_str(&serialize_swrl_atom_xml(atom)?);
            }
            body.push_str("</Head>");
            format!("<DLSafeRule>{body}</DLSafeRule>")
        }
    })
}

/// Serialize the axiom-level `<Annotation>` children (always first children).
fn serialize_axiom_annotations(annotations: &[crate::ontology::Annotation]) -> String {
    annotations
        .iter()
        .map(|a| serialize_annotation_xml(a, 0))
        .collect()
}

/// Serialize an `AnnotationValue` inside an `AnnotationAssertion`.
fn serialize_annotation_value_xml(value: &crate::ontology::AnnotationValue) -> String {
    match value {
        crate::ontology::AnnotationValue::IRI(iri) => {
            format!("<IRI>{}</IRI>", xml_escape(iri.as_str()))
        }
        crate::ontology::AnnotationValue::Literal(lit) => serialize_literal_xml(lit),
        crate::ontology::AnnotationValue::AnonymousIndividual(ind) => {
            format!("<AnonymousIndividual nodeID=\"{}\"/>", xml_escape(&ind.id))
        }
    }
}

/// Serialize an object property expression (named or `ObjectInverseOf`).
fn serialize_object_property_expression_xml(prop: &ObjectPropertyExpression) -> Result<String> {
    Ok(match prop {
        ObjectPropertyExpression::ObjectProperty(p) => serialize_object_property_xml(p),
        ObjectPropertyExpression::InverseObjectProperty(p) => {
            format!(
                "<ObjectInverseOf>{}</ObjectInverseOf>",
                serialize_object_property_xml(p)
            )
        }
        ObjectPropertyExpression::PropertyChain(_) => {
            return Err(Error::ontology_parsing(
                "PropertyChain is only valid as a SubObjectPropertyOf sub property".to_string(),
            ));
        }
    })
}

/// Serialize a data property expression (the model has a single variant).
fn serialize_data_property_expression_xml(prop: &DataPropertyExpression) -> String {
    match prop {
        DataPropertyExpression::DataProperty(p) => serialize_data_property_xml(p),
    }
}

fn serialize_entity_xml(entity: &crate::ontology::Entity) -> String {
    match entity {
        crate::ontology::Entity::Class(class) => {
            format!("<Class IRI=\"{}\"/>", xml_escape(class.as_str()))
        }
        crate::ontology::Entity::ObjectProperty(prop) => {
            format!("<ObjectProperty IRI=\"{}\"/>", xml_escape(prop.as_str()))
        }
        crate::ontology::Entity::DataProperty(prop) => {
            format!("<DataProperty IRI=\"{}\"/>", xml_escape(prop.as_str()))
        }
        crate::ontology::Entity::NamedIndividual(ind) => {
            format!("<NamedIndividual IRI=\"{}\"/>", xml_escape(ind.as_str()))
        }
        crate::ontology::Entity::Datatype(dt) => {
            format!("<Datatype IRI=\"{}\"/>", xml_escape(dt.as_str()))
        }
        crate::ontology::Entity::AnnotationProperty(ap) => {
            format!("<AnnotationProperty IRI=\"{}\"/>", xml_escape(ap.as_str()))
        }
    }
}

/// Serialize every class expression constructor (F-13: the writer previously
/// knew only Class / Intersection / Union / Complement and emitted an XML
/// comment for the rest — a silent data loss with a green round-trip test).
fn serialize_class_expression_xml(ce: &crate::ontology::ClassExpression) -> Result<String> {
    Ok(match ce {
        crate::ontology::ClassExpression::Class(class) => {
            format!("<Class IRI=\"{}\"/>", xml_escape(class.iri.as_str()))
        }
        crate::ontology::ClassExpression::ObjectIntersectionOf(classes) => {
            let mut body = String::new();
            for c in classes {
                body.push_str(&serialize_class_expression_xml(c)?);
            }
            format!("<ObjectIntersectionOf>{body}</ObjectIntersectionOf>")
        }
        crate::ontology::ClassExpression::ObjectUnionOf(classes) => {
            let mut body = String::new();
            for c in classes {
                body.push_str(&serialize_class_expression_xml(c)?);
            }
            format!("<ObjectUnionOf>{body}</ObjectUnionOf>")
        }
        crate::ontology::ClassExpression::ObjectComplementOf(class) => format!(
            "<ObjectComplementOf>{}</ObjectComplementOf>",
            serialize_class_expression_xml(class)?
        ),
        crate::ontology::ClassExpression::ObjectSomeValuesFrom { property, filler } => format!(
            "<ObjectSomeValuesFrom>{}{}</ObjectSomeValuesFrom>",
            serialize_object_property_expression_xml(property)?,
            serialize_class_expression_xml(filler)?
        ),
        crate::ontology::ClassExpression::ObjectAllValuesFrom { property, filler } => format!(
            "<ObjectAllValuesFrom>{}{}</ObjectAllValuesFrom>",
            serialize_object_property_expression_xml(property)?,
            serialize_class_expression_xml(filler)?
        ),
        crate::ontology::ClassExpression::ObjectHasValue { property, value } => format!(
            "<ObjectHasValue>{}{}</ObjectHasValue>",
            serialize_object_property_expression_xml(property)?,
            serialize_individual_xml(value)
        ),
        crate::ontology::ClassExpression::ObjectHasSelf { property } => format!(
            "<ObjectHasSelf>{}</ObjectHasSelf>",
            serialize_object_property_expression_xml(property)?
        ),
        crate::ontology::ClassExpression::ObjectMinCardinality {
            property,
            cardinality,
            filler,
        } => format!(
            "<ObjectMinCardinality cardinality=\"{cardinality}\">{}{}</ObjectMinCardinality>",
            serialize_object_property_expression_xml(property)?,
            serialize_class_expression_xml(filler)?
        ),
        crate::ontology::ClassExpression::ObjectMaxCardinality {
            property,
            cardinality,
            filler,
        } => format!(
            "<ObjectMaxCardinality cardinality=\"{cardinality}\">{}{}</ObjectMaxCardinality>",
            serialize_object_property_expression_xml(property)?,
            serialize_class_expression_xml(filler)?
        ),
        crate::ontology::ClassExpression::ObjectExactCardinality {
            property,
            cardinality,
            filler,
        } => format!(
            "<ObjectExactCardinality cardinality=\"{cardinality}\">{}{}</ObjectExactCardinality>",
            serialize_object_property_expression_xml(property)?,
            serialize_class_expression_xml(filler)?
        ),
        crate::ontology::ClassExpression::ObjectOneOf(individuals) => {
            let mut body = String::new();
            for ind in individuals {
                body.push_str(&serialize_individual_xml(ind));
            }
            format!("<ObjectOneOf>{body}</ObjectOneOf>")
        }
        crate::ontology::ClassExpression::DataSomeValuesFrom { property, filler } => format!(
            "<DataSomeValuesFrom>{}{}</DataSomeValuesFrom>",
            serialize_data_property_expression_xml(property),
            serialize_data_range_xml(filler)?
        ),
        crate::ontology::ClassExpression::DataAllValuesFrom { property, filler } => format!(
            "<DataAllValuesFrom>{}{}</DataAllValuesFrom>",
            serialize_data_property_expression_xml(property),
            serialize_data_range_xml(filler)?
        ),
        crate::ontology::ClassExpression::DataHasValue { property, value } => format!(
            "<DataHasValue>{}{}</DataHasValue>",
            serialize_data_property_expression_xml(property),
            serialize_literal_xml(value)
        ),
        crate::ontology::ClassExpression::DataMinCardinality {
            property,
            cardinality,
            filler,
        } => format!(
            "<DataMinCardinality cardinality=\"{cardinality}\">{}{}</DataMinCardinality>",
            serialize_data_property_expression_xml(property),
            serialize_data_range_xml(filler)?
        ),
        crate::ontology::ClassExpression::DataMaxCardinality {
            property,
            cardinality,
            filler,
        } => format!(
            "<DataMaxCardinality cardinality=\"{cardinality}\">{}{}</DataMaxCardinality>",
            serialize_data_property_expression_xml(property),
            serialize_data_range_xml(filler)?
        ),
        crate::ontology::ClassExpression::DataExactCardinality {
            property,
            cardinality,
            filler,
        } => format!(
            "<DataExactCardinality cardinality=\"{cardinality}\">{}{}</DataExactCardinality>",
            serialize_data_property_expression_xml(property),
            serialize_data_range_xml(filler)?
        ),
    })
}

/// Serialize a data range (F-13: the serializer had no data-range writer at
/// all, so `DataPropertyRange`/`DatatypeDefinition`/data fillers could not be
/// expressed).
fn serialize_data_range_xml(range: &DataRange) -> Result<String> {
    Ok(match range {
        DataRange::Datatype(iri) => format!("<Datatype IRI=\"{}\"/>", xml_escape(iri.as_str())),
        DataRange::DataIntersectionOf(ranges) => {
            let mut body = String::new();
            for r in ranges {
                body.push_str(&serialize_data_range_xml(r)?);
            }
            format!("<DataIntersectionOf>{body}</DataIntersectionOf>")
        }
        DataRange::DataUnionOf(ranges) => {
            let mut body = String::new();
            for r in ranges {
                body.push_str(&serialize_data_range_xml(r)?);
            }
            format!("<DataUnionOf>{body}</DataUnionOf>")
        }
        DataRange::DataComplementOf(range) => format!(
            "<DataComplementOf>{}</DataComplementOf>",
            serialize_data_range_xml(range)?
        ),
        DataRange::DataOneOf(literals) => {
            let mut body = String::new();
            for lit in literals {
                body.push_str(&serialize_literal_xml(lit));
            }
            format!("<DataOneOf>{body}</DataOneOf>")
        }
        DataRange::DatatypeRestriction {
            datatype,
            restrictions,
        } => {
            let mut body = format!("<Datatype IRI=\"{}\"/>", xml_escape(datatype.as_str()));
            for facet in restrictions {
                body.push_str(&format!(
                    "<FacetRestriction facet=\"{}\">{}</FacetRestriction>",
                    xml_escape(facet.facet.as_str()),
                    serialize_literal_xml(&facet.value)
                ));
            }
            format!("<DatatypeRestriction>{body}</DatatypeRestriction>")
        }
    })
}

/// Serialize an individual — named or anonymous (`nodeID`, F-13: anonymous
/// individuals were previously written as the bogus IRI `_:anonymous`).
fn serialize_individual_xml(ind: &crate::ontology::Individual) -> String {
    match ind {
        crate::ontology::Individual::Named(n) => {
            format!("<NamedIndividual IRI=\"{}\"/>", xml_escape(n.iri.as_str()))
        }
        crate::ontology::Individual::Anonymous(a) => {
            format!("<AnonymousIndividual nodeID=\"{}\"/>", xml_escape(&a.id))
        }
    }
}

fn serialize_object_property_xml(prop: &crate::ontology::ObjectProperty) -> String {
    format!(
        "<ObjectProperty IRI=\"{}\"/>",
        xml_escape(prop.iri.as_str())
    )
}

fn serialize_data_property_xml(prop: &crate::ontology::DataProperty) -> String {
    format!("<DataProperty IRI=\"{}\"/>", xml_escape(prop.iri.as_str()))
}

fn serialize_literal_xml(lit: &crate::ontology::Literal) -> String {
    let value = xml_escape(&lit.value);
    if let Some(datatype) = &lit.datatype {
        format!(
            "<Literal datatypeIRI=\"{}\">{value}</Literal>",
            xml_escape(datatype.as_str())
        )
    } else if let Some(lang) = &lit.language {
        format!(
            "<Literal xml:lang=\"{}\">{value}</Literal>",
            xml_escape(lang)
        )
    } else {
        format!("<Literal>{value}</Literal>")
    }
}

/// Serialize one SWRL atom of a `DLSafeRule` (F-12/F-13 mirror).
fn serialize_swrl_atom_xml(atom: &crate::ontology::axioms::SWRLAtom) -> Result<String> {
    use crate::ontology::axioms::{SWRLAtom, SWRLDArgument, SWRLIArgument};
    let ser_i = |arg: &SWRLIArgument| -> String {
        match arg {
            SWRLIArgument::Variable(v) => {
                format!("<Variable IRI=\"{}\"/>", xml_escape(v.iri.as_str()))
            }
            SWRLIArgument::Individual(ind) => serialize_individual_xml(ind),
        }
    };
    let ser_d = |arg: &SWRLDArgument| -> String {
        match arg {
            SWRLDArgument::Variable(v) => {
                format!("<Variable IRI=\"{}\"/>", xml_escape(v.iri.as_str()))
            }
            SWRLDArgument::Literal(lit) => serialize_literal_xml(lit),
        }
    };
    Ok(match atom {
        SWRLAtom::ClassAtom {
            predicate,
            argument,
        } => format!(
            "<ClassAtom>{}{}</ClassAtom>",
            serialize_class_expression_xml(predicate)?,
            ser_i(argument)
        ),
        SWRLAtom::ObjectPropertyAtom {
            predicate,
            first_argument,
            second_argument,
        } => format!(
            "<ObjectPropertyAtom>{}{}{}</ObjectPropertyAtom>",
            serialize_object_property_expression_xml(predicate)?,
            ser_i(first_argument),
            ser_i(second_argument)
        ),
        SWRLAtom::DataPropertyAtom {
            predicate,
            first_argument,
            second_argument,
        } => format!(
            "<DataPropertyAtom>{}{}{}</DataPropertyAtom>",
            serialize_data_property_expression_xml(predicate),
            ser_i(first_argument),
            ser_d(second_argument)
        ),
        SWRLAtom::DataRangeAtom {
            predicate,
            argument,
        } => format!(
            "<DataRangeAtom>{}{}</DataRangeAtom>",
            serialize_data_range_xml(predicate)?,
            ser_d(argument)
        ),
        SWRLAtom::SameIndividualAtom {
            first_argument,
            second_argument,
        } => format!(
            "<SameIndividualAtom>{}{}</SameIndividualAtom>",
            ser_i(first_argument),
            ser_i(second_argument)
        ),
        SWRLAtom::DifferentIndividualsAtom {
            first_argument,
            second_argument,
        } => format!(
            "<DifferentIndividualsAtom>{}{}</DifferentIndividualsAtom>",
            ser_i(first_argument),
            ser_i(second_argument)
        ),
        SWRLAtom::BuiltInAtom {
            predicate,
            arguments,
        } => {
            let mut body = format!("<IRI>{}</IRI>", xml_escape(predicate.as_str()));
            for arg in arguments {
                body.push_str(&ser_d(arg));
            }
            format!("<BuiltInAtom>{body}</BuiltInAtom>")
        }
    })
}

fn serialize_annotation_xml(annotation: &crate::ontology::Annotation, indent: usize) -> String {
    let indent_str = "  ".repeat(indent);
    match &annotation.value {
        crate::ontology::AnnotationValue::IRI(iri) => {
            format!(
                "{}<Annotation><AnnotationProperty IRI=\"{}\"/><IRI>{}</IRI></Annotation>",
                indent_str,
                xml_escape(annotation.property.iri.as_str()),
                xml_escape(iri.as_str())
            )
        }
        crate::ontology::AnnotationValue::Literal(lit) => {
            format!(
                "{}<Annotation><AnnotationProperty IRI=\"{}\"/>{}</Annotation>",
                indent_str,
                xml_escape(annotation.property.iri.as_str()),
                serialize_literal_xml(lit)
            )
        }
        crate::ontology::AnnotationValue::AnonymousIndividual(ind) => {
            format!(
                "{}<Annotation><AnnotationProperty IRI=\"{}\"/><AnonymousIndividual nodeID=\"{}\"/></Annotation>",
                indent_str,
                xml_escape(annotation.property.iri.as_str()),
                xml_escape(&ind.id)
            )
        }
    }
}
/// Parse `FunctionalDataProperty` axiom
fn parse_functional_data_property(element: &roxmltree::Node) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();
    if children.len() != 1 {
        return Err(Error::io(
            "FunctionalDataProperty must have exactly 1 child".to_string(),
        ));
    }

    let property = parse_data_property_expression(&children[0])?;
    Ok(Axiom::FunctionalDataProperty(
        crate::ontology::FunctionalDataPropertyAxiom {
            id: generate_axiom_id(),
            property,
            annotations: Vec::new(),
        },
    ))
}

/// Parse `ObjectPropertyDomain` axiom
fn parse_object_property_domain(element: &roxmltree::Node) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();
    if children.len() != 2 {
        return Err(Error::io(
            "ObjectPropertyDomain must have exactly 2 children".to_string(),
        ));
    }

    let property = parse_object_property_expression(&children[0])?;
    let domain = parse_class_expression(&children[1], None)?;

    Ok(Axiom::ObjectPropertyDomain(
        crate::ontology::ObjectPropertyDomainAxiom {
            id: generate_axiom_id(),
            property,
            domain,
            annotations: Vec::new(),
        },
    ))
}

/// Parse `ObjectPropertyRange` axiom
fn parse_object_property_range(element: &roxmltree::Node) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();
    if children.len() != 2 {
        return Err(Error::io(
            "ObjectPropertyRange must have exactly 2 children".to_string(),
        ));
    }

    let property = parse_object_property_expression(&children[0])?;
    let range = parse_class_expression(&children[1], None)?;

    Ok(Axiom::ObjectPropertyRange(
        crate::ontology::ObjectPropertyRangeAxiom {
            id: generate_axiom_id(),
            property,
            range,
            annotations: Vec::new(),
        },
    ))
}

/// Parse `DataPropertyDomain` axiom
fn parse_data_property_domain(element: &roxmltree::Node) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();
    if children.len() != 2 {
        return Err(Error::io(
            "DataPropertyDomain must have exactly 2 children".to_string(),
        ));
    }

    let property = parse_data_property_expression(&children[0])?;
    let domain = parse_class_expression(&children[1], None)?;

    Ok(Axiom::DataPropertyDomain(
        crate::ontology::DataPropertyDomainAxiom {
            id: generate_axiom_id(),
            property,
            domain,
            annotations: Vec::new(),
        },
    ))
}

/// Parse `DataPropertyRange` axiom
fn parse_data_property_range(element: &roxmltree::Node) -> Result<Axiom> {
    let children: Vec<_> = element.children().filter(is_content_child).collect();
    if children.len() != 2 {
        return Err(Error::io(
            "DataPropertyRange must have exactly 2 children".to_string(),
        ));
    }

    let property = parse_data_property_expression(&children[0])?;
    let range = parse_data_range(&children[1])?;

    Ok(Axiom::DataPropertyRange(
        crate::ontology::DataPropertyRangeAxiom {
            id: generate_axiom_id(),
            property,
            range,
            annotations: Vec::new(),
        },
    ))
}

/// Parse data property expression
fn parse_data_property_expression(element: &roxmltree::Node) -> Result<DataPropertyExpression> {
    match element.tag_name().name() {
        "DataProperty" => Ok(DataPropertyExpression::DataProperty(DataProperty {
            iri: IRI::new(&entity_iri(element)?),
        })),
        _ => Err(Error::io(format!(
            "Unsupported data property expression: {}",
            element.tag_name().name()
        ))),
    }
}

/// Parse data range (F-12: full constructor set; the old implementation
/// coerced every non-`Datatype` element to `xsd:string`, which silently
/// corrupted `DatatypeRestriction`/`DataIntersectionOf`/… — a loud error now
/// replaces that fallback for anything genuinely unsupported).
fn parse_data_range(element: &roxmltree::Node) -> Result<DataRange> {
    match element.tag_name().name() {
        "Datatype" => Ok(DataRange::Datatype(IRI::new(&entity_iri(element)?))),
        "DatatypeRestriction" => {
            let children: Vec<_> = element.children().filter(is_content_child).collect();
            let first = children.first().ok_or_else(|| {
                Error::io("DatatypeRestriction must have a Datatype child".to_string())
            })?;
            if first.tag_name().name() != "Datatype" {
                return Err(Error::io(
                    "DatatypeRestriction must start with a Datatype child".to_string(),
                ));
            }
            let datatype_iri = entity_iri(first)?;
            let mut restrictions = Vec::new();
            for facet in children.iter().skip(1) {
                if facet.tag_name().name() != "FacetRestriction" {
                    return Err(Error::io(format!(
                        "Unexpected element in DatatypeRestriction: {}",
                        facet.tag_name().name()
                    )));
                }
                let facet_iri = facet.attribute("facet").ok_or_else(|| {
                    Error::io("FacetRestriction missing facet attribute".to_string())
                })?;
                let literal_child = facet.children().find(is_content_child).ok_or_else(|| {
                    Error::io("FacetRestriction missing Literal child".to_string())
                })?;
                let value = parse_literal_element(&literal_child)?;
                restrictions.push(crate::ontology::FacetRestriction {
                    facet: IRI::new(facet_iri),
                    value,
                });
            }
            Ok(DataRange::DatatypeRestriction {
                datatype: IRI::new(&datatype_iri),
                restrictions,
            })
        }
        "DataIntersectionOf" | "DataUnionOf" => {
            let mut ranges = Vec::new();
            for child in element.children().filter(is_content_child) {
                ranges.push(parse_data_range(&child)?);
            }
            if ranges.len() < 2 {
                return Err(Error::io(format!(
                    "{} must have at least 2 data ranges",
                    element.tag_name().name()
                )));
            }
            Ok(if element.tag_name().name() == "DataIntersectionOf" {
                DataRange::DataIntersectionOf(ranges)
            } else {
                DataRange::DataUnionOf(ranges)
            })
        }
        "DataComplementOf" => {
            let children: Vec<_> = element.children().filter(is_content_child).collect();
            if children.len() != 1 {
                return Err(Error::io(
                    "DataComplementOf must have exactly 1 child".to_string(),
                ));
            }
            Ok(DataRange::DataComplementOf(Box::new(parse_data_range(
                &children[0],
            )?)))
        }
        "DataOneOf" => {
            let mut literals = Vec::new();
            for child in element.children().filter(is_content_child) {
                literals.push(parse_literal_element(&child)?);
            }
            if literals.is_empty() {
                return Err(Error::io(
                    "DataOneOf must have at least 1 literal".to_string(),
                ));
            }
            Ok(DataRange::DataOneOf(literals))
        }
        other => Err(Error::io(format!("unsupported data range: {other}"))),
    }
}
