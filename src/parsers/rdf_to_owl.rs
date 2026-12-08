//! Shared RDF → OWL mapping.
//!
//! Single source of truth for turning RDF triples into `Ontology` axioms.
//! All RDF-based parsers delegate here instead of duplicating mapping logic:
//!
//! * [`process_triple`] — string-level triple → axiom mapping.  This is the
//!   mapping the Turtle parser historically owned (`process_enhanced_triple`);
//!   it was factored out here for B5 Slice 1 so JSON-LD, RDF/XML and Turtle
//!   share *one* implementation.
//! * [`process_term_triple`] — term-level wrapper (blank nodes, real RDF
//!   literals) used by parsers that produce typed terms rather than
//!   Turtle-syntax strings.
//! * [`map_rdf_triples`] — whole-graph mapping with blank-node
//!   reconstruction: it resolves `owl:Restriction` blank nodes into
//!   `ClassExpression`s (`ObjectSomeValuesFrom`, …) and RDF lists into
//!   `owl:intersectionOf` / `owl:unionOf` / `owl:oneOf` expressions, the
//!   gap that previously blocked nested restrictions on every RDF syntax.
//!
//! The serializer-side counterpart lives in
//! [`crate::semantics::owl_rdf_mapping`] (`axiom_to_triples`).

use std::collections::{HashMap, HashSet};

use crate::Result;
use crate::ontology::{
    Annotation, AnnotationAssertionAxiom, AnnotationProperty, AnnotationPropertyDomainAxiom,
    AnnotationPropertyRangeAxiom, AnnotationSubject, AnnotationValue, AnonymousIndividual,
    AsymmetricObjectPropertyAxiom, Axiom, Class, ClassAssertionAxiom, ClassExpression,
    DataProperty, DataPropertyAssertionAxiom, DataPropertyDomainAxiom, DataPropertyExpression,
    DataPropertyRangeAxiom, DataRange, DeclarationAxiom, DifferentIndividualsAxiom,
    DisjointClassesAxiom, DisjointUnionAxiom, Entity, EquivalentClassesAxiom,
    EquivalentDataPropertiesAxiom, EquivalentObjectPropertiesAxiom, FacetRestriction,
    FunctionalObjectPropertyAxiom, HasKeyAxiom, IRI, Individual,
    InverseFunctionalObjectPropertyAxiom, InverseObjectPropertiesAxiom,
    IrreflexiveObjectPropertyAxiom, Literal, NamedIndividual, NegativeDataPropertyAssertionAxiom,
    NegativeObjectPropertyAssertionAxiom, ObjectProperty, ObjectPropertyAssertionAxiom,
    ObjectPropertyDomainAxiom, ObjectPropertyExpression, ObjectPropertyRangeAxiom, Ontology,
    ReflexiveObjectPropertyAxiom, SameIndividualAxiom, SubAnnotationPropertyOfAxiom,
    SubClassOfAxiom, SubDataPropertyOfAxiom, SubObjectPropertyOfAxiom,
    SymmetricObjectPropertyAxiom, TransitiveObjectPropertyAxiom,
};
use crate::semantics::owl_rdf_mapping;
use crate::semantics::{RdfTerm, Triple as RdfTriple};

/// Convert an RDF term into an [`AnnotationValue`] (fallback-subject
/// ontology annotations, CR-011 M2).  Blank objects become anonymous
/// individuals; unsupported term kinds return `None` (the caller warns).
fn term_to_annotation_value(term: &RdfTerm) -> Option<AnnotationValue> {
    match term {
        RdfTerm::Iri(url) => Some(AnnotationValue::IRI(IRI::new(url.as_str()))),
        RdfTerm::BlankNode(id) => Some(AnnotationValue::AnonymousIndividual(
            crate::ontology::AnonymousIndividual { id: id.clone() },
        )),
        RdfTerm::Literal {
            value,
            datatype,
            language,
            ..
        } => Some(AnnotationValue::Literal(normalize_literal(&Literal {
            value: value.clone(),
            language: language.clone(),
            datatype: datatype.clone(),
        }))),
        _ => None,
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Vocabulary IRIs
// ═══════════════════════════════════════════════════════════════════════════

pub const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
pub const RDF_FIRST: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#first";
pub const RDF_REST: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#rest";
pub const RDF_NIL: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#nil";
pub const RDF_LIST: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#List";
pub const RDFS_SUBCLASS_OF: &str = "http://www.w3.org/2000/01/rdf-schema#subClassOf";
pub const RDFS_CLASS: &str = "http://www.w3.org/2000/01/rdf-schema#Class";

pub const OWL_ONTOLOGY: &str = "http://www.w3.org/2002/07/owl#Ontology";
pub const OWL_CLASS: &str = "http://www.w3.org/2002/07/owl#Class";
pub const OWL_OBJECT_PROPERTY: &str = "http://www.w3.org/2002/07/owl#ObjectProperty";
pub const OWL_DATATYPE_PROPERTY: &str = "http://www.w3.org/2002/07/owl#DatatypeProperty";
pub const OWL_ANNOTATION_PROPERTY: &str = "http://www.w3.org/2002/07/owl#AnnotationProperty";
pub const OWL_NAMED_INDIVIDUAL: &str = "http://www.w3.org/2002/07/owl#NamedIndividual";
pub const OWL_EQUIVALENT_CLASS: &str = "http://www.w3.org/2002/07/owl#equivalentClass";
/// `owl:equivalentProperty` — the RDF spelling of `EquivalentObjectProperties`
/// / `EquivalentDataProperties`. Without this arm the triple fell through to
/// the generic property-assertion default and the equivalence was lost
/// entirely (zero DL clauses), so no test could ever derive it —
/// W3C `WebOnt-equivalentProperty-001..004`.
pub const OWL_EQUIVALENT_PROPERTY: &str = "http://www.w3.org/2002/07/owl#equivalentProperty";
pub const OWL_DISJOINT_WITH: &str = "http://www.w3.org/2002/07/owl#disjointWith";
pub const OWL_DISJOINT_UNION_OF: &str = "http://www.w3.org/2002/07/owl#disjointUnionOf";
pub const OWL_INTERSECTION_OF: &str = "http://www.w3.org/2002/07/owl#intersectionOf";
pub const OWL_UNION_OF: &str = "http://www.w3.org/2002/07/owl#unionOf";
pub const OWL_COMPLEMENT_OF: &str = "http://www.w3.org/2002/07/owl#complementOf";
pub const OWL_ONE_OF: &str = "http://www.w3.org/2002/07/owl#oneOf";
pub const OWL_RESTRICTION: &str = "http://www.w3.org/2002/07/owl#Restriction";
pub const OWL_ON_PROPERTY: &str = "http://www.w3.org/2002/07/owl#onProperty";
pub const OWL_INVERSE_OF: &str = "http://www.w3.org/2002/07/owl#inverseOf";
pub const OWL_SOME_VALUES_FROM: &str = "http://www.w3.org/2002/07/owl#someValuesFrom";
pub const OWL_ALL_VALUES_FROM: &str = "http://www.w3.org/2002/07/owl#allValuesFrom";
pub const OWL_HAS_VALUE: &str = "http://www.w3.org/2002/07/owl#hasValue";
pub const OWL_HAS_SELF: &str = "http://www.w3.org/2002/07/owl#hasSelf";
pub const OWL_ON_CLASS: &str = "http://www.w3.org/2002/07/owl#onClass";
pub const OWL_ON_DATA_RANGE: &str = "http://www.w3.org/2002/07/owl#onDataRange";
pub const OWL_MIN_CARDINALITY: &str = "http://www.w3.org/2002/07/owl#minCardinality";
pub const OWL_MAX_CARDINALITY: &str = "http://www.w3.org/2002/07/owl#maxCardinality";
pub const OWL_CARDINALITY: &str = "http://www.w3.org/2002/07/owl#cardinality";
pub const OWL_MIN_QUALIFIED_CARDINALITY: &str =
    "http://www.w3.org/2002/07/owl#minQualifiedCardinality";
pub const OWL_MAX_QUALIFIED_CARDINALITY: &str =
    "http://www.w3.org/2002/07/owl#maxQualifiedCardinality";
pub const OWL_QUALIFIED_CARDINALITY: &str = "http://www.w3.org/2002/07/owl#qualifiedCardinality";
pub const OWL_ON_DATATYPE: &str = "http://www.w3.org/2002/07/owl#onDatatype";
pub const OWL_WITH_RESTRICTIONS: &str = "http://www.w3.org/2002/07/owl#withRestrictions";
pub const OWL_PROPERTY_CHAIN_AXIOM: &str = "http://www.w3.org/2002/07/owl#propertyChainAxiom";
pub const OWL_HAS_KEY: &str = "http://www.w3.org/2002/07/owl#hasKey";
// F-16/F-17: n-ary disjointness and datatype definitions in RDF form.
pub const OWL_ALL_DISJOINT_CLASSES: &str = "http://www.w3.org/2002/07/owl#AllDisjointClasses";
pub const OWL_MEMBERS: &str = "http://www.w3.org/2002/07/owl#members";
pub const OWL_ALL_DISJOINT_PROPERTIES: &str = "http://www.w3.org/2002/07/owl#AllDisjointProperties";
pub const OWL_ALL_DIFFERENT: &str = "http://www.w3.org/2002/07/owl#AllDifferent";
pub const OWL_DISTINCT_MEMBERS: &str = "http://www.w3.org/2002/07/owl#distinctMembers";
pub const OWL_EQUIVALENT_DATATYPE: &str = "http://www.w3.org/2002/07/owl#equivalentDatatype";
pub const RDFS_SUB_PROPERTY_OF: &str = "http://www.w3.org/2000/01/rdf-schema#subPropertyOf";
pub const RDFS_DOMAIN: &str = "http://www.w3.org/2000/01/rdf-schema#domain";
pub const RDFS_RANGE: &str = "http://www.w3.org/2000/01/rdf-schema#range";
pub const OWL_THING: &str = "http://www.w3.org/2002/07/owl#Thing";
// F-04: reified `owl:NegativePropertyAssertion` pattern (object + data variants).
pub const OWL_NEGATIVE_PROPERTY_ASSERTION: &str =
    "http://www.w3.org/2002/07/owl#NegativePropertyAssertion";
pub const OWL_SOURCE_INDIVIDUAL: &str = "http://www.w3.org/2002/07/owl#sourceIndividual";
pub const OWL_ASSERTION_PROPERTY: &str = "http://www.w3.org/2002/07/owl#assertionProperty";
pub const OWL_TARGET_INDIVIDUAL: &str = "http://www.w3.org/2002/07/owl#targetIndividual";
pub const OWL_TARGET_VALUE: &str = "http://www.w3.org/2002/07/owl#targetValue";
pub const RDF_LITERAL: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#Literal";
pub const RDFS_LITERAL: &str = "http://www.w3.org/2000/01/rdf-schema#Literal";
pub const XSD_PREFIX: &str = "http://www.w3.org/2001/XMLSchema#";

// ═══════════════════════════════════════════════════════════════════════════
// Helpers
// ═══════════════════════════════════════════════════════════════════════════

fn generate_axiom_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    COUNTER.fetch_add(1, Ordering::SeqCst)
}

/// Return true if `s` is a bare (unquoted) Turtle literal –
/// i.e. an integer (`0`, `-1`), decimal (`3.14`), double (`1.0e5`),
/// or boolean (`true` / `false`).
/// These are NOT IRIs and must be treated as literal values.
fn is_bare_literal(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    if s == "true" || s == "false" {
        return true;
    }
    // Strip optional leading minus
    let s = s.strip_prefix('-').unwrap_or(s);
    if s.is_empty() {
        return false;
    }
    // First character must be a digit or '.'
    let first = s.chars().next().unwrap();
    if !first.is_ascii_digit() && first != '.' {
        return false;
    }
    // All remaining characters must be digits, '.', 'e', 'E', '+', '-'
    s.chars()
        .all(|c| c.is_ascii_digit() || c == '.' || c == 'e' || c == 'E' || c == '+' || c == '-')
}

/// Given a bare numeric/boolean literal string, return `(value, datatype_url)`.
fn bare_literal_parts(s: &str) -> (String, Option<url::Url>) {
    if s == "true" || s == "false" {
        return (
            s.to_owned(),
            url::Url::parse("http://www.w3.org/2001/XMLSchema#boolean").ok(),
        );
    }
    let lower = s.to_lowercase();
    if lower.contains('e') {
        // double
        (
            s.to_owned(),
            url::Url::parse("http://www.w3.org/2001/XMLSchema#double").ok(),
        )
    } else if lower.contains('.') {
        // decimal
        (
            s.to_owned(),
            url::Url::parse("http://www.w3.org/2001/XMLSchema#decimal").ok(),
        )
    } else {
        // integer
        (
            s.to_owned(),
            url::Url::parse("http://www.w3.org/2001/XMLSchema#integer").ok(),
        )
    }
}

/// Check if a subject IRI is declared as a `DatatypeProperty`.
#[must_use]
pub fn is_data_property(iri: &str, ontology: &Ontology) -> bool {
    ontology.axioms().iter().any(|a| {
        if let Axiom::Declaration(d) = a
            && let Entity::DataProperty(dp_iri) = &d.entity
        {
            return dp_iri.as_str() == iri;
        }
        false
    })
}

/// Check if a predicate IRI is a well-known or declared `AnnotationProperty`.
#[must_use]
pub fn is_annotation_property(iri: &str, ontology: &Ontology) -> bool {
    if matches!(
        iri,
        "http://www.w3.org/2000/01/rdf-schema#label"
            | "http://www.w3.org/2000/01/rdf-schema#comment"
            | "http://www.w3.org/2000/01/rdf-schema#isDefinedBy"
            | "http://www.w3.org/2000/01/rdf-schema#seeAlso"
            | "http://www.w3.org/2002/07/owl#deprecated"
            | "http://www.w3.org/2002/07/owl#priorVersion"
            | "http://www.w3.org/2002/07/owl#backwardCompatibleWith"
            | "http://www.w3.org/2002/07/owl#incompatibleWith"
            | "http://www.w3.org/2002/07/owl#versionInfo"
    ) {
        return true;
    }
    ontology.axioms().iter().any(|a| {
        if let Axiom::Declaration(d) = a
            && let Entity::AnnotationProperty(ap_iri) = &d.entity
        {
            return ap_iri.as_str() == iri;
        }
        false
    })
}

/// Auto-declare an `AnnotationProperty` if not already present (built-in
/// OWL/RDFS annotation properties are never declared explicitly).
pub fn ensure_annotation_property_declared(iri: &str, ontology: &mut Ontology) {
    if matches!(
        iri,
        "http://www.w3.org/2000/01/rdf-schema#label"
            | "http://www.w3.org/2000/01/rdf-schema#comment"
            | "http://www.w3.org/2000/01/rdf-schema#isDefinedBy"
            | "http://www.w3.org/2000/01/rdf-schema#seeAlso"
            | "http://www.w3.org/2002/07/owl#deprecated"
            | "http://www.w3.org/2002/07/owl#priorVersion"
            | "http://www.w3.org/2002/07/owl#backwardCompatibleWith"
            | "http://www.w3.org/2002/07/owl#incompatibleWith"
            | "http://www.w3.org/2002/07/owl#versionInfo"
    ) {
        return;
    }
    let already_declared = ontology.axioms().iter().any(|a| {
        if let Axiom::Declaration(d) = a
            && let Entity::AnnotationProperty(ap_iri) = &d.entity
        {
            return ap_iri.as_str() == iri;
        }
        false
    });
    if !already_declared {
        let decl = DeclarationAxiom {
            id: generate_axiom_id(),
            entity: Entity::AnnotationProperty(IRI::new(iri)),
        };
        ontology.add_axiom(Axiom::Declaration(decl));
    }
}

/// Structural RDF/OWL predicates (restriction internals, RDF lists, list-valued
/// axioms).  They must never fall through to a property-assertion default arm —
/// they are consumed by the blank-node / list resolvers instead.
#[must_use]
pub fn is_structural_owl_predicate(predicate: &str) -> bool {
    matches!(
        predicate,
        "http://www.w3.org/2002/07/owl#onProperty"
            | "http://www.w3.org/2002/07/owl#allValuesFrom"
            | "http://www.w3.org/2002/07/owl#someValuesFrom"
            | "http://www.w3.org/2002/07/owl#hasValue"
            | "http://www.w3.org/2002/07/owl#hasSelf"
            | "http://www.w3.org/2002/07/owl#onClass"
            | "http://www.w3.org/2002/07/owl#onDataRange"
            | "http://www.w3.org/2002/07/owl#minCardinality"
            | "http://www.w3.org/2002/07/owl#maxCardinality"
            | "http://www.w3.org/2002/07/owl#cardinality"
            | "http://www.w3.org/2002/07/owl#minQualifiedCardinality"
            | "http://www.w3.org/2002/07/owl#maxQualifiedCardinality"
            | "http://www.w3.org/2002/07/owl#qualifiedCardinality"
            | "http://www.w3.org/2002/07/owl#distinctMembers"
            | "http://www.w3.org/2002/07/owl#members"
            | "http://www.w3.org/2002/07/owl#oneOf"
            | "http://www.w3.org/2002/07/owl#unionOf"
            | "http://www.w3.org/2002/07/owl#intersectionOf"
            | "http://www.w3.org/2002/07/owl#complementOf"
            | "http://www.w3.org/2002/07/owl#disjointUnionOf"
            | "http://www.w3.org/2002/07/owl#withRestrictions"
            | "http://www.w3.org/2002/07/owl#onDatatype"
            | "http://www.w3.org/2002/07/owl#propertyChainAxiom"
            | "http://www.w3.org/2002/07/owl#hasKey"
            | OWL_EQUIVALENT_DATATYPE
            | RDF_FIRST
            | RDF_REST
            | RDF_NIL
    )
}

/// Is `iri` a *structural* `rdf:type` marker on a blank node — an
/// expression/declaration/reification pattern node — rather than a class
/// membership?
///
/// The previous check was a blanket namespace test ("any rdf/rdfs/owl
/// term"), which also swallowed REAL membership assertions in built-in
/// classes: `_:b rdf:type owl:Nothing` is the entire content of the W3C
/// `WebOnt-Nothing-001` inconsistency test, and dropping it made the
/// ontology parse to 0 axioms so the expected inconsistency was missed
/// (B3 follow-up). Membership in `owl:Nothing` / `owl:Thing` (or any class
/// outside the marker set below) is now asserted; pattern nodes
/// (`owl:Restriction`, class/property expression nodes, containers and
/// reification anchors, blank-node declaration kinds) stay skipped.
fn is_structural_type_marker(iri: &str) -> bool {
    matches!(
        iri,
        // Class/property/individual/ontology expression + declaration nodes
        "http://www.w3.org/2002/07/owl#Restriction"
            | "http://www.w3.org/2002/07/owl#Class"
            | "http://www.w3.org/2002/07/owl#ObjectProperty"
            | "http://www.w3.org/2002/07/owl#DatatypeProperty"
            | "http://www.w3.org/2002/07/owl#AnnotationProperty"
            | "http://www.w3.org/2002/07/owl#NamedIndividual"
            | "http://www.w3.org/2002/07/owl#Ontology"
            // Blank-node property-kind markers (declaration forms)
            | "http://www.w3.org/2002/07/owl#FunctionalProperty"
            | "http://www.w3.org/2002/07/owl#InverseFunctionalProperty"
            | "http://www.w3.org/2002/07/owl#TransitiveProperty"
            | "http://www.w3.org/2002/07/owl#SymmetricProperty"
            | "http://www.w3.org/2002/07/owl#AsymmetricProperty"
            | "http://www.w3.org/2002/07/owl#ReflexiveProperty"
            | "http://www.w3.org/2002/07/owl#IrreflexiveProperty"
            // Data-range / class EXPRESSION nodes
            | "http://www.w3.org/2000/01/rdf-schema#Datatype"
            | "http://www.w3.org/2000/01/rdf-schema#Class"
            // Containers + reification pattern anchors
            | "http://www.w3.org/2002/07/owl#AllDisjointClasses"
            | "http://www.w3.org/2002/07/owl#AllDisjointProperties"
            | "http://www.w3.org/2002/07/owl#AllDifferent"
            | "http://www.w3.org/2002/07/owl#NegativePropertyAssertion"
            | "http://www.w3.org/1999/02/22-rdf-syntax-ns#List"
            | "http://www.w3.org/1999/02/22-rdf-syntax-ns#Statement"
            | "http://www.w3.org/1999/02/22-rdf-syntax-ns#Bag"
            | "http://www.w3.org/1999/02/22-rdf-syntax-ns#Seq"
            | "http://www.w3.org/1999/02/22-rdf-syntax-ns#Alt"
            | "http://www.w3.org/1999/02/22-rdf-syntax-ns#Property"
    )
}

/// Datatype IRIs that make an `owl:someValuesFrom`/`owl:allValuesFrom`
/// filler a *data* range rather than a class.
fn is_datatype_iri(iri: &str) -> bool {
    iri.starts_with(XSD_PREFIX) || iri == RDF_LITERAL || iri == RDFS_LITERAL
}

/// RDF 1.1 simple literals and explicit `xsd:string` are the same value;
/// the ontology model stores them as `datatype: None` (as the Turtle and
/// Functional parsers do), so normalize on the way in.
fn normalize_literal(lit: &Literal) -> Literal {
    let mut out = lit.clone();
    if out.language.is_none()
        && out
            .datatype
            .as_ref()
            .is_some_and(|d| d.as_str() == format!("{XSD_PREFIX}string"))
    {
        out.datatype = None;
    }
    out
}

// ═══════════════════════════════════════════════════════════════════════════
// String-level mapping (shared by Turtle, RDF/XML and — via
// process_term_triple — JSON-LD)
// ═══════════════════════════════════════════════════════════════════════════

/// Parse the string form of an RDF term (as the string-level
/// [`process_triple`] receives it) into an [`AnnotationValue`] — used for
/// the fallback-subject ontology annotations (CR-011 M2).
///
/// Accepts `"lexical"` (optionally `^^datatype` / `@lang` suffixed),
/// `<iri>`, and `_:label`.
fn string_to_annotation_value(object: &str) -> Option<AnnotationValue> {
    if object.starts_with('"') {
        // `"lexical"` optionally followed by `^^<datatype>` / `@lang`.
        if let Some(idx) = object.find("\"^^") {
            let lexical = object[..idx].strip_prefix('"')?;
            let dt_raw = object[idx + 3..].trim_matches(['<', '>']);
            return Some(AnnotationValue::Literal(Literal {
                value: lexical.to_string(),
                language: None,
                datatype: Some(IRI::new(dt_raw).to_url().ok()?),
            }));
        }
        let closing = object.rfind('"')?;
        let suffix = &object[closing + 1..];
        if let Some(lang) = suffix.strip_prefix('@')
            && !lang.is_empty()
            && lang.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return Some(AnnotationValue::Literal(Literal {
                value: object[1..closing].to_string(),
                language: Some(lang.to_string()),
                datatype: None,
            }));
        }
        // Plain literal: strip exactly the outer quotes so a lexical value
        // that itself ends in `"` keeps it.
        let inner = object.strip_suffix('"').unwrap_or(object);
        return Some(AnnotationValue::Literal(Literal {
            value: inner.strip_prefix('"').unwrap_or(inner).to_string(),
            language: None,
            datatype: None,
        }));
    }
    if let Some(inner) = object.strip_prefix('<').and_then(|s| s.strip_suffix('>'))
        && url::Url::parse(inner).is_ok()
    {
        return Some(AnnotationValue::IRI(IRI::new(inner)));
    }
    // Turtle-style bare IRI object (no angle brackets).
    if url::Url::parse(object).is_ok() {
        return Some(AnnotationValue::IRI(IRI::new(object)));
    }
    if let Some(label) = object.strip_prefix("_:")
        && !label.is_empty()
    {
        return Some(AnnotationValue::AnonymousIndividual(
            crate::ontology::AnonymousIndividual {
                id: label.to_string(),
            },
        ));
    }
    None
}

/// Map a single RDF triple (as plain strings) into ontology axioms.
///
/// This is the Turtle parser's `process_enhanced_triple` factored out of
/// `TurtleParser` so every RDF syntax shares one mapping.  Structural OWL
/// predicates (restrictions, RDF lists) are ignored here — parsers that
/// support blank-node reconstruction use [`map_rdf_triples`] instead.
pub fn process_triple(
    ontology: &mut Ontology,
    subject: &str,
    predicate: &str,
    object: &str,
) -> Result<()> {
    // ── Preservation triples from the shared writer (CR-011 M2) ─────────
    if predicate == owl_rdf_mapping::SWRL_RULE_PROPERTY
        && let Some(text) = object.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
        && !text.is_empty()
    {
        match crate::parsers::functional::FunctionalParser::new().parse_swrl_rule_text(text) {
            Ok(rule) => {
                ontology.add_axiom(Axiom::Rule(rule));
                return Ok(());
            }
            Err(e) => {
                log::warn!(
                    "rdf_to_owl: preserved SWRL rule text did not parse ({e}); \
                     keeping the text as an ontology annotation"
                );
                // fall through — the text is preserved as an annotation below
            }
        }
    }
    // Ontology-level data of an IRI-less ontology, written under the
    // well-known fallback subject instead of being dropped (CR-011 M2).
    // `rdf:type owl:Ontology` is left to the normal dispatch so a document
    // that genuinely types the fallback subject still sets an ontology IRI.
    if subject == owl_rdf_mapping::ONTOLOGY_FALLBACK_IRI
        && !(predicate == RDF_TYPE && object == OWL_ONTOLOGY)
    {
        if let Some(value) = string_to_annotation_value(object) {
            ontology.annotations.push(Annotation {
                property: AnnotationProperty {
                    iri: IRI::new(predicate),
                },
                value,
                annotations: vec![],
            });
        } else {
            log::warn!(
                "rdf_to_owl: dropping ontology annotation with unsupported value {object:?}"
            );
        }
        return Ok(());
    }

    match predicate {
        RDF_TYPE => {
            match object {
                OWL_CLASS => {
                    let decl_axiom = DeclarationAxiom {
                        id: generate_axiom_id(),
                        entity: Entity::Class(IRI::new(subject)),
                    };
                    ontology.add_axiom(Axiom::Declaration(decl_axiom));
                }
                OWL_ONTOLOGY => {
                    ontology.set_iri(IRI::new(subject));
                }
                OWL_OBJECT_PROPERTY => {
                    let _property = ObjectProperty::new(IRI::new(subject));
                    let decl_axiom = DeclarationAxiom {
                        id: generate_axiom_id(),
                        entity: Entity::ObjectProperty(IRI::new(subject)),
                    };
                    ontology.add_axiom(Axiom::Declaration(decl_axiom));
                }
                OWL_DATATYPE_PROPERTY => {
                    let decl_axiom = DeclarationAxiom {
                        id: generate_axiom_id(),
                        entity: Entity::DataProperty(IRI::new(subject)),
                    };
                    ontology.add_axiom(Axiom::Declaration(decl_axiom));
                }
                OWL_ANNOTATION_PROPERTY => {
                    let decl_axiom = DeclarationAxiom {
                        id: generate_axiom_id(),
                        entity: Entity::AnnotationProperty(IRI::new(subject)),
                    };
                    ontology.add_axiom(Axiom::Declaration(decl_axiom));
                }
                OWL_NAMED_INDIVIDUAL => {
                    let decl_axiom = DeclarationAxiom {
                        id: generate_axiom_id(),
                        entity: Entity::NamedIndividual(IRI::new(subject)),
                    };
                    ontology.add_axiom(Axiom::Declaration(decl_axiom));
                }
                "http://www.w3.org/2002/07/owl#FunctionalProperty" => {
                    let prop = ObjectProperty::new(IRI::new(subject))?;
                    let axiom = FunctionalObjectPropertyAxiom {
                        id: generate_axiom_id(),
                        property: ObjectPropertyExpression::ObjectProperty(prop),
                        annotations: vec![],
                    };
                    ontology.add_axiom(Axiom::FunctionalObjectProperty(axiom));
                }
                "http://www.w3.org/2002/07/owl#TransitiveProperty" => {
                    let prop = ObjectProperty::new(IRI::new(subject))?;
                    let axiom = TransitiveObjectPropertyAxiom {
                        id: generate_axiom_id(),
                        property: ObjectPropertyExpression::ObjectProperty(prop),
                        annotations: vec![],
                    };
                    ontology.add_axiom(Axiom::TransitiveObjectProperty(axiom));
                }
                "http://www.w3.org/2002/07/owl#SymmetricProperty" => {
                    let prop = ObjectProperty::new(IRI::new(subject))?;
                    let axiom = SymmetricObjectPropertyAxiom {
                        id: generate_axiom_id(),
                        property: ObjectPropertyExpression::ObjectProperty(prop),
                        annotations: vec![],
                    };
                    ontology.add_axiom(Axiom::SymmetricObjectProperty(axiom));
                }
                "http://www.w3.org/2002/07/owl#AsymmetricProperty" => {
                    let prop = ObjectProperty::new(IRI::new(subject))?;
                    let axiom = AsymmetricObjectPropertyAxiom {
                        id: generate_axiom_id(),
                        property: ObjectPropertyExpression::ObjectProperty(prop),
                        annotations: vec![],
                    };
                    ontology.add_axiom(Axiom::AsymmetricObjectProperty(axiom));
                }
                "http://www.w3.org/2002/07/owl#ReflexiveProperty" => {
                    let prop = ObjectProperty::new(IRI::new(subject))?;
                    let axiom = ReflexiveObjectPropertyAxiom {
                        id: generate_axiom_id(),
                        property: ObjectPropertyExpression::ObjectProperty(prop),
                        annotations: vec![],
                    };
                    ontology.add_axiom(Axiom::ReflexiveObjectProperty(axiom));
                }
                "http://www.w3.org/2002/07/owl#IrreflexiveProperty" => {
                    let prop = ObjectProperty::new(IRI::new(subject))?;
                    let axiom = IrreflexiveObjectPropertyAxiom {
                        id: generate_axiom_id(),
                        property: ObjectPropertyExpression::ObjectProperty(prop),
                        annotations: vec![],
                    };
                    ontology.add_axiom(Axiom::IrreflexiveObjectProperty(axiom));
                }
                "http://www.w3.org/2002/07/owl#InverseFunctionalProperty" => {
                    let prop = ObjectProperty::new(IRI::new(subject))?;
                    let axiom = InverseFunctionalObjectPropertyAxiom {
                        id: generate_axiom_id(),
                        property: ObjectPropertyExpression::ObjectProperty(prop),
                        annotations: vec![],
                    };
                    ontology.add_axiom(Axiom::InverseFunctionalObjectProperty(axiom));
                }
                OWL_NEGATIVE_PROPERTY_ASSERTION => {
                    // F-04: the reification type marker is structural — the axiom is
                    // rebuilt from the complete pattern by `map_rdf_triples` (and by
                    // the Turtle / RDF/XML statement groupers). Never a ClassAssertion
                    // on the (usually blank) reification node.
                }
                OWL_ALL_DISJOINT_CLASSES | OWL_ALL_DIFFERENT | OWL_ALL_DISJOINT_PROPERTIES => {
                    // F-16/follow-up: structural markers — the n-ary
                    // `DisjointClasses`, `DifferentIndividuals` and
                    // `DisjointObjectProperties` axioms are rebuilt by
                    // `map_rdf_triples` from the members list; never a
                    // ClassAssertion (the legacy string path has no list
                    // index and cannot rebuild them itself).
                }
                _ => {
                    // Class assertion
                    let individual = Individual::Named(NamedIndividual {
                        iri: IRI::new(subject),
                    });
                    let class = Class::new(IRI::new(object));

                    let axiom = ClassAssertionAxiom {
                        id: generate_axiom_id(),
                        individual,
                        class: ClassExpression::Class(class),
                        annotations: vec![],
                    };
                    ontology.add_axiom(Axiom::ClassAssertion(axiom));
                }
            }
        }
        "http://www.w3.org/2002/07/owl#versionIRI" => {
            // Fix 1.1: record the version IRI on the ontology
            ontology.set_version_iri(Some(IRI::new(object)));
        }
        "http://www.w3.org/2002/07/owl#imports" => {
            // B3 follow-up: record the import when the subject IS the
            // ontology. `core::Reasoner::ontology_has_imports` gates the
            // whole import-closure resolution on `ontology.imports` (or an
            // `owl:imports` annotation), and this arm used to no-op the
            // statement on the RDF path — so an RDF ontology never got its
            // imports resolved (`WebOnt-imports-011`: the harness had to
            // retarget the subject to the preservation fallback to work
            // around it). The IRI-less/fallback-subject form is already
            // recorded as an annotation by the pre-passes above; remote
            // imports stay denied by the security default while
            // `file://`/local imports resolve. Non-ontology subjects keep
            // the no-op guard: `owl:imports` there must still never fall
            // through to a spurious ObjectPropertyAssertion.
            if ontology.get_iri().map(IRI::as_str) == Some(subject) {
                ontology.imports.push(crate::ontology::ImportsDeclaration {
                    imported_ontology_iri: IRI::new(object),
                });
            }
        }
        RDFS_SUBCLASS_OF => {
            let subclass = Class::new(IRI::new(subject));
            let superclass = Class::new(IRI::new(object));

            let axiom = SubClassOfAxiom {
                id: generate_axiom_id(),
                subclass: ClassExpression::Class(subclass),
                superclass: ClassExpression::Class(superclass),
                annotations: vec![],
            };
            ontology.add_axiom(Axiom::SubClassOf(axiom));
        }
        OWL_EQUIVALENT_CLASS => {
            let class1 = Class::new(IRI::new(subject));
            let class2 = Class::new(IRI::new(object));
            let axiom = EquivalentClassesAxiom {
                id: generate_axiom_id(),
                classes: vec![
                    ClassExpression::Class(class1),
                    ClassExpression::Class(class2),
                ],
                annotations: vec![],
            };
            ontology.add_axiom(Axiom::EquivalentClasses(axiom));
        }
        OWL_DISJOINT_WITH => {
            let class1 = Class::new(IRI::new(subject));
            let class2 = Class::new(IRI::new(object));
            let axiom = DisjointClassesAxiom {
                id: generate_axiom_id(),
                classes: vec![
                    ClassExpression::Class(class1),
                    ClassExpression::Class(class2),
                ],
                annotations: vec![],
            };
            ontology.add_axiom(Axiom::DisjointClasses(axiom));
        }
        RDFS_DOMAIN => {
            // F-17: `rdfs:domain` on an annotation property is an
            // `AnnotationPropertyDomain` axiom (checked before the object
            // property fallback).
            if is_annotation_property(subject, ontology) {
                let axiom = AnnotationPropertyDomainAxiom {
                    id: generate_axiom_id(),
                    property: AnnotationProperty {
                        iri: IRI::new(subject),
                    },
                    domain: ClassExpression::Class(Class::new(IRI::new(object))),
                    annotations: vec![],
                };
                ontology.add_axiom(Axiom::AnnotationPropertyDomain(axiom));
            } else if is_data_property(subject, ontology) {
                let prop = DataProperty {
                    iri: IRI::new(subject),
                };
                let axiom = DataPropertyDomainAxiom {
                    id: generate_axiom_id(),
                    property: DataPropertyExpression::DataProperty(prop),
                    domain: ClassExpression::Class(Class::new(IRI::new(object))),
                    annotations: vec![],
                };
                ontology.add_axiom(Axiom::DataPropertyDomain(axiom));
            } else {
                let prop = ObjectProperty::new(IRI::new(subject))?;
                let domain = ClassExpression::Class(Class::new(IRI::new(object)));
                let axiom = ObjectPropertyDomainAxiom {
                    id: generate_axiom_id(),
                    property: ObjectPropertyExpression::ObjectProperty(prop),
                    domain,
                    annotations: vec![],
                };
                ontology.add_axiom(Axiom::ObjectPropertyDomain(axiom));
            }
        }
        RDFS_RANGE => {
            // F-17: `rdfs:range` on an annotation property is an
            // `AnnotationPropertyRange` axiom.
            if is_annotation_property(subject, ontology) {
                let axiom = AnnotationPropertyRangeAxiom {
                    id: generate_axiom_id(),
                    property: AnnotationProperty {
                        iri: IRI::new(subject),
                    },
                    range: DataRange::Datatype(IRI::new(object)),
                    annotations: vec![],
                };
                ontology.add_axiom(Axiom::AnnotationPropertyRange(axiom));
                return Ok(());
            }
            // Fix 1.2: route to DataPropertyRange when subject is DatatypeProperty
            // or when the range is an XSD / RDF datatype IRI.
            let is_xsd_range = object.starts_with(XSD_PREFIX)
                || object.starts_with("http://www.w3.org/1999/02/22-rdf-syntax-ns#");
            if is_data_property(subject, ontology) || is_xsd_range {
                let prop = DataProperty {
                    iri: IRI::new(subject),
                };
                let axiom = DataPropertyRangeAxiom {
                    id: generate_axiom_id(),
                    property: DataPropertyExpression::DataProperty(prop),
                    range: DataRange::Datatype(IRI::new(object)),
                    annotations: vec![],
                };
                ontology.add_axiom(Axiom::DataPropertyRange(axiom));
            } else {
                let prop = ObjectProperty::new(IRI::new(subject))?;
                let range = ClassExpression::Class(Class::new(IRI::new(object)));
                let axiom = ObjectPropertyRangeAxiom {
                    id: generate_axiom_id(),
                    property: ObjectPropertyExpression::ObjectProperty(prop),
                    range,
                    annotations: vec![],
                };
                ontology.add_axiom(Axiom::ObjectPropertyRange(axiom));
            }
        }
        "http://www.w3.org/2002/07/owl#sameAs" => {
            let ind1 = Individual::Named(NamedIndividual {
                iri: IRI::new(subject),
            });
            let ind2 = Individual::Named(NamedIndividual {
                iri: IRI::new(object),
            });
            let axiom = SameIndividualAxiom {
                id: generate_axiom_id(),
                individuals: vec![ind1, ind2],
                annotations: vec![],
            };
            ontology.add_axiom(Axiom::SameIndividual(axiom));
        }
        "http://www.w3.org/2002/07/owl#differentFrom" => {
            let ind1 = Individual::Named(NamedIndividual {
                iri: IRI::new(subject),
            });
            let ind2 = Individual::Named(NamedIndividual {
                iri: IRI::new(object),
            });
            let axiom = DifferentIndividualsAxiom {
                id: generate_axiom_id(),
                individuals: vec![ind1, ind2],
                annotations: vec![],
            };
            ontology.add_axiom(Axiom::DifferentIndividuals(axiom));
        }
        RDFS_SUB_PROPERTY_OF => {
            // F-17: `rdfs:subPropertyOf` between annotation properties is a
            // `SubAnnotationPropertyOf` axiom, not an object/data property
            // hierarchy edge.
            if is_annotation_property(subject, ontology) {
                let axiom = SubAnnotationPropertyOfAxiom {
                    id: generate_axiom_id(),
                    sub_property: AnnotationProperty {
                        iri: IRI::new(subject),
                    },
                    super_property: AnnotationProperty {
                        iri: IRI::new(object),
                    },
                    annotations: vec![],
                };
                ontology.add_axiom(Axiom::SubAnnotationPropertyOf(axiom));
            } else if is_data_property(subject, ontology) {
                let sub_prop = DataProperty {
                    iri: IRI::new(subject),
                };
                let super_property = DataProperty {
                    iri: IRI::new(object),
                };
                let axiom = SubDataPropertyOfAxiom {
                    id: generate_axiom_id(),
                    sub_property: DataPropertyExpression::DataProperty(sub_prop),
                    super_property: DataPropertyExpression::DataProperty(super_property),
                    annotations: vec![],
                };
                ontology.add_axiom(Axiom::SubDataPropertyOf(axiom));
            } else {
                let sub_prop = ObjectProperty::new(IRI::new(subject))?;
                let super_property = ObjectProperty::new(IRI::new(object))?;
                let axiom = SubObjectPropertyOfAxiom {
                    id: generate_axiom_id(),
                    sub_property: ObjectPropertyExpression::ObjectProperty(sub_prop),
                    super_property: ObjectPropertyExpression::ObjectProperty(super_property),
                    annotations: vec![],
                };
                ontology.add_axiom(Axiom::SubObjectPropertyOf(axiom));
            }
        }
        "http://www.w3.org/2002/07/owl#inverseOf" => {
            let prop1 = ObjectProperty::new(IRI::new(subject))?;
            let prop2 = ObjectProperty::new(IRI::new(object))?;
            let axiom = InverseObjectPropertiesAxiom {
                id: generate_axiom_id(),
                property1: ObjectPropertyExpression::ObjectProperty(prop1),
                property2: ObjectPropertyExpression::ObjectProperty(prop2),
                annotations: vec![],
            };
            ontology.add_axiom(Axiom::InverseObjectProperties(axiom));
        }
        OWL_EQUIVALENT_PROPERTY => {
            // `p owl:equivalentProperty q` is the RDF spelling of the
            // equivalence axiom. It must NOT fall through to the generic
            // property-assertion default: that produced an `ABox` triple and
            // **zero DL clauses**, so the equivalence never reached the
            // reasoner and `WebOnt-equivalentProperty-001..004` could not be
            // derived. Disambiguate exactly like `rdfs:subPropertyOf` above.
            if is_annotation_property(subject, ontology) {
                // OWL 2 has no annotation-property equivalence axiom.
            } else if is_data_property(subject, ontology) || is_data_property(object, ontology) {
                ontology.add_axiom(Axiom::EquivalentDataProperties(
                    EquivalentDataPropertiesAxiom {
                        id: generate_axiom_id(),
                        properties: vec![
                            DataPropertyExpression::DataProperty(DataProperty {
                                iri: IRI::new(subject),
                            }),
                            DataPropertyExpression::DataProperty(DataProperty {
                                iri: IRI::new(object),
                            }),
                        ],
                        annotations: vec![],
                    },
                ));
            } else {
                let p1 = ObjectProperty::new(IRI::new(subject))?;
                let p2 = ObjectProperty::new(IRI::new(object))?;
                ontology.add_axiom(Axiom::EquivalentObjectProperties(
                    EquivalentObjectPropertiesAxiom {
                        id: generate_axiom_id(),
                        properties: vec![
                            ObjectPropertyExpression::ObjectProperty(p1),
                            ObjectPropertyExpression::ObjectProperty(p2),
                        ],
                        annotations: vec![],
                    },
                ));
            }
        }
        "http://www.w3.org/2002/07/owl#hasKey" => {
            // hasKey with non-list object – skip silently (Fix 1.7)
        }
        OWL_PROPERTY_CHAIN_AXIOM => {
            // propertyChainAxiom with non-list object – skip silently (Fix 1.7)
        }
        // ── Fix 1.7: other well-known OWL/RDFS structural predicates that must NOT
        //    fall through to the ObjectPropertyAssertion default arm ──────────────
        "http://www.w3.org/2002/07/owl#onProperty"
        | "http://www.w3.org/2002/07/owl#allValuesFrom"
        | "http://www.w3.org/2002/07/owl#someValuesFrom"
        | "http://www.w3.org/2002/07/owl#hasValue"
        | "http://www.w3.org/2002/07/owl#hasSelf"
        | "http://www.w3.org/2002/07/owl#onClass"
        | "http://www.w3.org/2002/07/owl#onDataRange"
        | "http://www.w3.org/2002/07/owl#minCardinality"
        | "http://www.w3.org/2002/07/owl#maxCardinality"
        | "http://www.w3.org/2002/07/owl#cardinality"
        | "http://www.w3.org/2002/07/owl#minQualifiedCardinality"
        | "http://www.w3.org/2002/07/owl#maxQualifiedCardinality"
        | "http://www.w3.org/2002/07/owl#qualifiedCardinality"
        | "http://www.w3.org/2002/07/owl#distinctMembers"
        | "http://www.w3.org/2002/07/owl#members"
        | "http://www.w3.org/2002/07/owl#oneOf"
        | "http://www.w3.org/2002/07/owl#unionOf"
        | "http://www.w3.org/2002/07/owl#intersectionOf"
        | "http://www.w3.org/2002/07/owl#complementOf"
        | "http://www.w3.org/2002/07/owl#disjointUnionOf"
        | "http://www.w3.org/2002/07/owl#withRestrictions"
        | "http://www.w3.org/2002/07/owl#onDatatype"
        | OWL_EQUIVALENT_DATATYPE
        // F-04: the four predicates of the reified `owl:NegativePropertyAssertion`
        // pattern — structural, never a property assertion of their own. The axiom is
        // rebuilt from the complete pattern in `map_rdf_triples` / the statement
        // groupers.
        | OWL_SOURCE_INDIVIDUAL
        | OWL_ASSERTION_PROPERTY
        | OWL_TARGET_INDIVIDUAL
        | OWL_TARGET_VALUE
        | RDF_FIRST
        | RDF_REST
        | RDF_NIL => {
            // Structural RDF/OWL predicates – handled by the blank-node / list
            // parsers.  Ignore here to prevent spurious ObjectPropertyAssertions.
        }
        _ => {
            // Fix 1.4: if the predicate is a (well-known or declared) annotation
            // property, emit an AnnotationAssertionAxiom rather than a property
            // assertion.  This covers IRI-valued annotations that are not already
            // handled by the semicolon-statement literal path.
            if is_annotation_property(predicate, ontology) {
                let annotation_value = if object.starts_with('"') {
                    // Strip surrounding quotes and create a plain literal
                    let raw = object.trim_matches('"').to_string();
                    AnnotationValue::Literal(Literal::new(raw))
                } else if object.is_empty() || object.starts_with("_:") {
                    // Anonymous individual or empty – skip
                    return Ok(());
                } else {
                    AnnotationValue::IRI(IRI::new(object))
                };

                // Ontology-level annotation vs entity annotation
                if ontology.get_iri().map(IRI::as_str) == Some(subject) {
                    let annotation = Annotation {
                        property: AnnotationProperty {
                            iri: IRI::new(predicate),
                        },
                        value: annotation_value,
                        annotations: vec![],
                    };
                    ontology.annotations.push(annotation);
                } else {
                    // Fix 1.8: auto-declare the annotation property if needed
                    ensure_annotation_property_declared(predicate, ontology);
                    let axiom = AnnotationAssertionAxiom {
                        id: generate_axiom_id(),
                        subject: AnnotationSubject::IRI(IRI::new(subject)),
                        property: AnnotationProperty {
                            iri: IRI::new(predicate),
                        },
                        value: annotation_value,
                        annotations: vec![],
                    };
                    ontology.add_axiom(Axiom::AnnotationAssertion(axiom));
                }
            } else {
                // Detect if object is a literal (data property) or an individual
                // (object property).  Cover three literal forms:
                //  1. Quoted string:  "value" or "value"^^datatype
                //  2. Bare numeric:   42, -3, 1.5, 1e6
                //  3. Bare boolean:   true / false
                let is_quoted_literal = object.starts_with('"') || object.contains("^^");
                let is_bare_num = !is_quoted_literal && is_bare_literal(object);
                let is_literal = is_quoted_literal || is_bare_num;

                if is_literal {
                    // DataPropertyAssertion
                    let subject_ind = Individual::Named(NamedIndividual {
                        iri: IRI::new(subject),
                    });
                    let data_property = DataProperty {
                        iri: IRI::new(predicate),
                    };

                    // Parse literal value and datatype
                    let (value, datatype) = if let Some(idx) = object.find("^^") {
                        let val = object[..idx].trim_matches('"').to_string();
                        let dt_str = object[idx + 2..].to_string();
                        let dt_iri = IRI::new(&dt_str);
                        let dt_url = dt_iri.to_url().ok();
                        (val, dt_url)
                    } else if is_bare_num {
                        bare_literal_parts(object)
                    } else {
                        (object.trim_matches('"').to_string(), None)
                    };

                    let literal = Literal {
                        value,
                        language: None,
                        datatype,
                    };

                    let axiom = DataPropertyAssertionAxiom {
                        id: generate_axiom_id(),
                        property: DataPropertyExpression::DataProperty(data_property),
                        individual: subject_ind,
                        value: literal,
                        annotations: vec![],
                    };
                    ontology.add_axiom(Axiom::DataPropertyAssertion(axiom));
                } else {
                    // ObjectPropertyAssertion
                    let subject_ind = Individual::Named(NamedIndividual {
                        iri: IRI::new(subject),
                    });
                    let object_ind = Individual::Named(NamedIndividual {
                        iri: IRI::new(object),
                    });
                    let property = ObjectProperty::new(IRI::new(predicate))?;

                    let axiom = ObjectPropertyAssertionAxiom {
                        id: generate_axiom_id(),
                        property: ObjectPropertyExpression::ObjectProperty(property),
                        source: subject_ind,
                        target: object_ind,
                        annotations: vec![],
                    };
                    ontology.add_axiom(Axiom::ObjectPropertyAssertion(axiom));
                }
            }
        }
    }

    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// Term-level mapping (JSON-LD and any parser producing typed RDF terms)
// ═══════════════════════════════════════════════════════════════════════════

/// Convert an RDF term literal (`RdfTerm::Literal` struct variant) into the
/// ontology's `Literal` type (dropping the RDF 1.2 direction field, which the
/// OWL model does not carry), then normalize.
fn rdf_term_literal_to_literal(
    value: &str,
    datatype: &Option<url::Url>,
    language: &Option<String>,
) -> Literal {
    normalize_literal(&Literal {
        value: value.to_owned(),
        language: language.clone(),
        datatype: datatype.clone(),
    })
}

fn term_to_individual(term: &RdfTerm) -> Option<Individual> {
    match term {
        RdfTerm::Iri(url) => Some(Individual::Named(NamedIndividual {
            iri: IRI::new(url.as_str()),
        })),
        RdfTerm::BlankNode(id) => Some(Individual::Anonymous(AnonymousIndividual {
            id: id.clone(),
        })),
        _ => {
            log::warn!(
                "rdf_to_owl: dropping individual: hasValue object is not an IRI or blank node"
            );
            None
        }
    }
}

/// Short, bounded blank-node id for operator-facing warnings (no debug dumps).
fn short_id(id: &str) -> String {
    let mut out: String = id.chars().take(80).collect();
    if id.chars().count() > 80 {
        out.push('…');
    }
    out
}

/// Map a typed RDF triple into ontology axioms.  Blank nodes become
/// anonymous individuals; literals become `DataPropertyAssertion`s /
/// `AnnotationAssertion`s.  Named subject + named object triples are
/// delegated to the shared string-level [`process_triple`] so behaviour
/// is identical across RDF syntaxes.
pub fn process_term_triple(
    ontology: &mut Ontology,
    subject: &RdfTerm,
    predicate: &str,
    object: &RdfTerm,
) -> Result<()> {
    if is_structural_owl_predicate(predicate) {
        return Ok(());
    }
    match object {
        RdfTerm::Literal {
            value,
            datatype,
            language,
            ..
        } => {
            let literal = rdf_term_literal_to_literal(value, datatype, language);
            if is_annotation_property(predicate, ontology) {
                let value = AnnotationValue::Literal(literal);
                return push_annotation_assertion(ontology, subject, predicate, value);
            }
            let Some(individual) = term_to_individual(subject) else {
                return Ok(());
            };
            let axiom = DataPropertyAssertionAxiom {
                id: generate_axiom_id(),
                property: DataPropertyExpression::DataProperty(DataProperty {
                    iri: IRI::new(predicate),
                }),
                individual,
                value: literal,
                annotations: vec![],
            };
            ontology.add_axiom(Axiom::DataPropertyAssertion(axiom));
            Ok(())
        }
        RdfTerm::Iri(obj) => match subject {
            RdfTerm::Iri(sub) => process_triple(ontology, sub.as_str(), predicate, obj.as_str()),
            RdfTerm::BlankNode(id) => {
                if predicate == RDF_TYPE {
                    if is_structural_type_marker(obj.as_str()) {
                        // e.g. `_:b a owl:Restriction` — structural marker.
                        return Ok(());
                    }
                    let axiom = ClassAssertionAxiom {
                        id: generate_axiom_id(),
                        individual: Individual::Anonymous(AnonymousIndividual { id: id.clone() }),
                        class: ClassExpression::Class(Class::new(IRI::new(obj.as_str()))),
                        annotations: vec![],
                    };
                    ontology.add_axiom(Axiom::ClassAssertion(axiom));
                    return Ok(());
                }
                if is_annotation_property(predicate, ontology) {
                    let value = AnnotationValue::IRI(IRI::new(obj.as_str()));
                    return push_annotation_assertion(ontology, subject, predicate, value);
                }
                let Some(source) = term_to_individual(subject) else {
                    return Ok(());
                };
                let target = Individual::Named(NamedIndividual {
                    iri: IRI::new(obj.as_str()),
                });
                let property = ObjectProperty::new(IRI::new(predicate))?;
                let axiom = ObjectPropertyAssertionAxiom {
                    id: generate_axiom_id(),
                    property: ObjectPropertyExpression::ObjectProperty(property),
                    source,
                    target,
                    annotations: vec![],
                };
                ontology.add_axiom(Axiom::ObjectPropertyAssertion(axiom));
                Ok(())
            }
            _ => Ok(()),
        },
        RdfTerm::BlankNode(obj_id) => {
            // Anonymous object individual.  `rdf:type <bnode>` is handled by
            // the expression resolver in `map_rdf_triples`; anything reaching
            // here without resolution is skipped.
            if predicate == RDF_TYPE {
                return Ok(());
            }
            let target = Individual::Anonymous(AnonymousIndividual { id: obj_id.clone() });
            if is_annotation_property(predicate, ontology) {
                let value = AnnotationValue::AnonymousIndividual(AnonymousIndividual {
                    id: obj_id.clone(),
                });
                return push_annotation_assertion(ontology, subject, predicate, value);
            }
            let Some(source) = term_to_individual(subject) else {
                return Ok(());
            };
            let property = ObjectProperty::new(IRI::new(predicate))?;
            let axiom = ObjectPropertyAssertionAxiom {
                id: generate_axiom_id(),
                property: ObjectPropertyExpression::ObjectProperty(property),
                source,
                target,
                annotations: vec![],
            };
            ontology.add_axiom(Axiom::ObjectPropertyAssertion(axiom));
            Ok(())
        }
        // RDF-star quoted triples are out of scope for OWL axioms here.
        _ => Ok(()),
    }
}

fn push_annotation_assertion(
    ontology: &mut Ontology,
    subject: &RdfTerm,
    predicate: &str,
    value: AnnotationValue,
) -> Result<()> {
    match subject {
        RdfTerm::Iri(sub) => {
            if ontology.get_iri().map(IRI::as_str) == Some(sub.as_str()) {
                ontology.annotations.push(Annotation {
                    property: AnnotationProperty {
                        iri: IRI::new(predicate),
                    },
                    value,
                    annotations: vec![],
                });
            } else {
                ensure_annotation_property_declared(predicate, ontology);
                let axiom = AnnotationAssertionAxiom {
                    id: generate_axiom_id(),
                    subject: AnnotationSubject::IRI(IRI::new(sub.as_str())),
                    property: AnnotationProperty {
                        iri: IRI::new(predicate),
                    },
                    value,
                    annotations: vec![],
                };
                ontology.add_axiom(Axiom::AnnotationAssertion(axiom));
            }
        }
        RdfTerm::BlankNode(id) => {
            ensure_annotation_property_declared(predicate, ontology);
            let axiom = AnnotationAssertionAxiom {
                id: generate_axiom_id(),
                subject: AnnotationSubject::AnonymousIndividual(AnonymousIndividual {
                    id: id.clone(),
                }),
                property: AnnotationProperty {
                    iri: IRI::new(predicate),
                },
                value,
                annotations: vec![],
            };
            ontology.add_axiom(Axiom::AnnotationAssertion(axiom));
        }
        _ => {}
    }
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// Whole-graph mapping with blank-node reconstruction
// ═══════════════════════════════════════════════════════════════════════════

/// Per-graph indexes needed to reconstruct blank-node class expressions.
struct BNodeIndex<'a> {
    /// blank node id → its outgoing (predicate, object) pairs
    nodes: HashMap<&'a str, Vec<(&'a str, &'a RdfTerm)>>,
    /// IRIs declared as `owl:DatatypeProperty`
    data_properties: HashSet<&'a str>,
    /// IRIs declared as `owl:ObjectProperty` (F-17: `owl:hasKey` item
    /// classification must not guess an undeclared item into a key kind)
    object_properties: HashSet<&'a str>,
}

impl<'a> BNodeIndex<'a> {
    fn build(triples: &'a [RdfTriple]) -> Self {
        let mut nodes: HashMap<&str, Vec<(&str, &RdfTerm)>> = HashMap::new();
        let mut data_properties = HashSet::new();
        let mut object_properties = HashSet::new();
        for t in triples {
            if let RdfTerm::BlankNode(subj_id) = &t.subject
                && let RdfTerm::Iri(pred_url) = &t.predicate
            {
                nodes
                    .entry(subj_id.as_str())
                    .or_default()
                    .push((pred_url.as_str(), &t.object));
            }
            if let (RdfTerm::Iri(subj), RdfTerm::Iri(pred), RdfTerm::Iri(obj)) =
                (&t.subject, &t.predicate, &t.object)
                && pred.as_str() == RDF_TYPE
            {
                if obj.as_str() == OWL_DATATYPE_PROPERTY {
                    data_properties.insert(subj.as_str());
                } else if obj.as_str() == OWL_OBJECT_PROPERTY {
                    object_properties.insert(subj.as_str());
                }
            }
        }
        Self {
            nodes,
            data_properties,
            object_properties,
        }
    }

    /// Outgoing triples of a blank node.
    fn entries(&self, id: &str) -> Option<&[(&'a str, &'a RdfTerm)]> {
        self.nodes.get(id).map(Vec::as_slice)
    }

    /// First object of `predicate` from a blank node's description.
    fn find(&self, id: &str, predicate: &str) -> Option<&'a RdfTerm> {
        self.nodes
            .get(id)?
            .iter()
            .find(|(p, _)| *p == predicate)
            .map(|(_, o)| *o)
    }
}

fn as_iri(term: &RdfTerm) -> Option<&str> {
    match term {
        RdfTerm::Iri(url) => Some(url.as_str()),
        _ => None,
    }
}

/// Plain-language description of a term kind (no `{:?}` debug dump of URLs).
fn term_kind(term: &RdfTerm) -> &'static str {
    match term {
        RdfTerm::Iri(_) => "an IRI",
        RdfTerm::BlankNode(_) => "a blank node",
        RdfTerm::Literal { .. } => "a literal",
        RdfTerm::QuotedTriple(_) => "a quoted triple",
        RdfTerm::TripleTerm(_) => "a triple term",
    }
}

/// Bound a user-facing value echo to ~100 characters.
fn value_excerpt(value: &str) -> String {
    let mut excerpt: String = value.chars().take(100).collect();
    if value.chars().count() > 100 {
        excerpt.push('…');
    }
    excerpt
}

/// A cardinality operand must be a non-negative integer lexical form.
///
/// The Option-based [`as_u32_literal`] below is used inside resolvers that
/// return `Option`, where a bad value silently aborted the restriction and
/// dropped the axiom (F-2). This Result-returning helper backs the whole-graph
/// pre-check in [`map_rdf_triples`], so *every* cardinality site — qualified,
/// unqualified, object or data — fails loudly before any axiom is emitted.
fn cardinality_value(term: &RdfTerm, predicate: &str) -> crate::Result<u32> {
    let value = match term {
        RdfTerm::Literal { value, .. } => value.as_str(),
        other => {
            return Err(crate::Error::ontology_parsing(format!(
                "Invalid cardinality value for {predicate}: expected a non-negative integer literal, got {}",
                term_kind(other)
            )));
        }
    };
    value.parse::<u32>().map_err(|_| {
        crate::Error::ontology_parsing(format!(
            "Invalid cardinality value for {predicate}: '{}' is not a non-negative integer",
            value_excerpt(value)
        ))
    })
}

/// `owl:hasSelf` requires a boolean literal. A language-tagged literal such
/// as `"true"@en` is not a boolean: the old resolver silently skipped the
/// restriction, so the whole-graph pre-check makes it a loud parse error.
fn validate_has_self_value(term: &RdfTerm) -> crate::Result<()> {
    match term {
        RdfTerm::Literal {
            value,
            language: None,
            ..
        } if value == "true" || value == "false" => Ok(()),
        RdfTerm::Literal {
            value,
            language: Some(tag),
            ..
        } => Err(crate::Error::ontology_parsing(format!(
            "Invalid owl:hasSelf value '{}'@{tag}: must be true or false without a language tag",
            value_excerpt(value)
        ))),
        RdfTerm::Literal { value, .. } => Err(crate::Error::ontology_parsing(format!(
            "Invalid owl:hasSelf value '{}': must be true or false",
            value_excerpt(value)
        ))),
        other => Err(crate::Error::ontology_parsing(format!(
            "Invalid owl:hasSelf value: expected true or false, got {}",
            term_kind(other)
        ))),
    }
}

/// Loud pre-check for every `owl:hasSelf` triple, whichever prefix spawned it.
fn validate_has_self_values(triples: &[RdfTriple]) -> crate::Result<()> {
    for triple in triples {
        if as_iri(&triple.predicate) == Some(OWL_HAS_SELF) {
            validate_has_self_value(&triple.object)?;
        }
    }
    Ok(())
}

/// A structural object must be an IRI (property/datatype) or an IRI/blank
/// node (class expressions, data ranges and RDF list heads). A literal used
/// here used to make `resolve_class_expression` / `resolve_data_range` return
/// `None`, silently dropping the enclosing restriction and flipping verdicts.
fn validate_node_valued_term(term: &RdfTerm, predicate: &str, iri_only: bool) -> crate::Result<()> {
    let valid = if iri_only {
        matches!(term, RdfTerm::Iri(_))
    } else {
        matches!(term, RdfTerm::Iri(_) | RdfTerm::BlankNode(_))
    };
    if valid {
        return Ok(());
    }
    let got = match term {
        RdfTerm::Literal { value, .. } => format!("literal '{}'", value_excerpt(value)),
        other => term_kind(other).to_string(),
    };
    Err(crate::Error::ontology_parsing(format!(
        "Invalid object for {predicate}: expected {}, got {got}",
        if iri_only {
            "an IRI"
        } else {
            "an IRI or blank node"
        }
    )))
}

const MAX_EXPRESSION_DEPTH: usize = 32;

/// The one depth-error constructor used by both recursive resolvers.
fn depth_error() -> crate::Error {
    crate::Error::ontology_parsing(format!(
        "Class/data expression nesting exceeds the {MAX_EXPRESSION_DEPTH}-level limit"
    ))
}

/// Loud whole-graph pre-check for every resolver predicate whose malformed
/// object would otherwise silently drop a class expression or data range.
fn validate_structural_terms(triples: &[RdfTriple], index: &BNodeIndex<'_>) -> crate::Result<()> {
    const IRI_VALUED: [&str; 2] = [OWL_ON_DATATYPE, OWL_INVERSE_OF];
    // Lists that are the sole/operative description of the enclosing axiom:
    // an empty or malformed list must be a loud error, never a dropped or
    // partial axiom. `resolve_member_list` additionally accepts rdf:Seq.
    const REQUIRED_LISTS: [&str; 8] = [
        OWL_INTERSECTION_OF,
        OWL_UNION_OF,
        OWL_ONE_OF,
        OWL_MEMBERS,
        OWL_DISTINCT_MEMBERS,
        OWL_WITH_RESTRICTIONS,
        OWL_PROPERTY_CHAIN_AXIOM,
        OWL_HAS_KEY,
    ];
    const RDF_SEQ_PREFIX: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#_";
    const DATA_RANGE_SHAPES: [&str; 5] = [
        OWL_ON_DATATYPE,
        OWL_INTERSECTION_OF,
        OWL_UNION_OF,
        OWL_COMPLEMENT_OF,
        OWL_ONE_OF,
    ];

    // Single-pass indexes: an O(n) build gives O(1) lookups in the main
    // loop instead of rescanning all triples for every restriction (F-2).
    let mut described_data_ranges: HashSet<&str> = HashSet::new();
    let mut inverse_counts: HashMap<&str, usize> = HashMap::new();
    let mut inverse_iri_nodes: HashSet<&str> = HashSet::new();
    for triple in triples {
        if let Some(predicate) = as_iri(&triple.predicate) {
            if DATA_RANGE_SHAPES.contains(&predicate)
                && let RdfTerm::BlankNode(id) = &triple.subject
            {
                described_data_ranges.insert(id.as_str());
            }
            if predicate == OWL_INVERSE_OF
                && let RdfTerm::BlankNode(id) = &triple.subject
            {
                *inverse_counts.entry(id.as_str()).or_default() += 1;
                if matches!(triple.object, RdfTerm::Iri(_)) {
                    inverse_iri_nodes.insert(id.as_str());
                }
            }
        }
    }
    const NODE_VALUED: [&str; 13] = [
        OWL_ON_PROPERTY, // OWL 2 inverse properties: `[ owl:inverseOf :p ]`
        OWL_ON_CLASS,
        OWL_ON_DATA_RANGE,
        OWL_SOME_VALUES_FROM,
        OWL_ALL_VALUES_FROM,
        OWL_COMPLEMENT_OF,
        OWL_INTERSECTION_OF,
        OWL_UNION_OF,
        OWL_ONE_OF,
        OWL_MEMBERS,
        OWL_DISTINCT_MEMBERS,
        OWL_PROPERTY_CHAIN_AXIOM,
        OWL_WITH_RESTRICTIONS,
    ];
    for triple in triples {
        if let Some(predicate) = as_iri(&triple.predicate) {
            if REQUIRED_LISTS.contains(&predicate) {
                // `owl:members` / `owl:distinctMembers` may use rdf:Seq;
                // use the mapper's own resolver so the pre-pass sees exactly
                // the same items the axiom builder will see.
                let is_member_list = predicate == OWL_MEMBERS || predicate == OWL_DISTINCT_MEMBERS;
                if is_member_list
                    && let RdfTerm::BlankNode(seq_id) = &triple.object
                    && index.entries(seq_id).is_some_and(|entries| {
                        entries.iter().any(|(p, _)| {
                            p.strip_prefix(RDF_SEQ_PREFIX)
                                .is_some_and(|suffix| suffix.parse::<u32>().is_err())
                        })
                    })
                {
                    return Err(crate::Error::ontology_parsing(format!(
                        "Invalid object for {predicate}: rdf:Seq member predicate needs a numeric suffix"
                    )));
                }
                let items = if is_member_list {
                    resolve_member_list(index, &triple.object)
                } else {
                    resolve_list(index, &triple.object)
                };
                if items.as_ref().is_none_or(|items| items.is_empty()) {
                    return Err(crate::Error::ontology_parsing(format!(
                        "Invalid object for {predicate}: required list is empty or malformed"
                    )));
                }

                // Context-aware member kinds. A blanket "no literals" rule
                // is wrong: a data owl:oneOf legitimately holds literals
                // (W3C oneOf-004). The leading member selects the context:
                // literal-first is a data oneOf (IRIs are then offending),
                // otherwise it is a class oneOf (literals are offending).
                if let Some(items) = items {
                    let literal_first = items
                        .first()
                        .is_some_and(|item| matches!(item, RdfTerm::Literal { .. }));
                    for member in items {
                        let ok = if predicate == OWL_HAS_KEY {
                            // F-17: an IRI remains skippable when undeclared;
                            // only non-IRI members are invalid.
                            matches!(member, RdfTerm::Iri(_))
                        } else if predicate == OWL_ONE_OF {
                            if literal_first {
                                matches!(member, RdfTerm::Literal { .. })
                            } else {
                                matches!(member, RdfTerm::Iri(_) | RdfTerm::BlankNode(_))
                            }
                        } else if predicate == OWL_WITH_RESTRICTIONS {
                            matches!(member, RdfTerm::BlankNode(_))
                        } else {
                            matches!(member, RdfTerm::Iri(_) | RdfTerm::BlankNode(_))
                        };
                        if !ok {
                            let got = match member {
                                RdfTerm::Literal { value, .. } => {
                                    format!("literal '{}'", value_excerpt(value))
                                }
                                other => term_kind(other).to_string(),
                            };
                            return Err(crate::Error::ontology_parsing(format!(
                                "Invalid member for {predicate}: {got} cannot be used in this list"
                            )));
                        }
                    }
                }
            }
            if IRI_VALUED.contains(&predicate) {
                validate_node_valued_term(&triple.object, predicate, true)?;
            } else if predicate == OWL_ON_PROPERTY
                && let RdfTerm::BlankNode(property_id) = &triple.object
            {
                // OWL 2 inverse property expression: exactly one owl:inverseOf
                // whose object is an IRI. Zero, several or a literal used to
                // silently drop the restriction (F-1).
                let well_formed = inverse_counts.get(property_id.as_str()) == Some(&1)
                    && inverse_iri_nodes.contains(property_id.as_str());
                if !well_formed {
                    return Err(crate::Error::ontology_parsing(format!(
                        "Invalid object for {predicate}: inverse property blank node must carry \
                         exactly one owl:inverseOf IRI"
                    )));
                }
            } else if predicate == OWL_ON_DATA_RANGE
                && let RdfTerm::BlankNode(data_id) = &triple.object
            {
                // An empty blank node is syntactically valid but carries no
                // data-range description: resolve_data_range returns None and
                // silently drops the enclosing restriction (S-1).
                if !described_data_ranges.contains(data_id.as_str()) {
                    return Err(crate::Error::ontology_parsing(format!(
                        "Invalid object for {predicate}: blank node has no data-range description \
                         (owl:onDatatype, owl:intersectionOf, owl:unionOf, owl:complementOf or owl:oneOf)"
                    )));
                }
            } else if NODE_VALUED.contains(&predicate) {
                validate_node_valued_term(&triple.object, predicate, false)?;
            } else if predicate == OWL_HAS_VALUE
                && matches!(
                    triple.object,
                    RdfTerm::QuotedTriple(_) | RdfTerm::TripleTerm(_)
                )
            {
                // Literals, IRIs and blank nodes are all legal hasValue
                // objects; only triple terms cannot become an individual.
                // On the Turtle path `<<( … )>>` lines are extracted into
                // graph statements before mapping, so this guard is
                // unreachable there — graph statements are not OWL axioms.
                validate_node_valued_term(&triple.object, predicate, false)?;
            }
        }
    }
    Ok(())
}

/// Loud pre-check covering all six OWL cardinality predicates.
fn validate_cardinality_values(triples: &[RdfTriple]) -> crate::Result<()> {
    const CARDINALITY_PREDICATES: [&str; 6] = [
        OWL_CARDINALITY,
        OWL_MIN_CARDINALITY,
        OWL_MAX_CARDINALITY,
        OWL_QUALIFIED_CARDINALITY,
        OWL_MIN_QUALIFIED_CARDINALITY,
        OWL_MAX_QUALIFIED_CARDINALITY,
    ];
    for triple in triples {
        if let Some(predicate) = as_iri(&triple.predicate)
            && CARDINALITY_PREDICATES.contains(&predicate)
        {
            cardinality_value(&triple.object, predicate)?;
        }
    }
    Ok(())
}

fn as_u32_literal(term: &RdfTerm) -> Option<u32> {
    match term {
        RdfTerm::Literal { value, .. } => value.parse::<u32>().ok(),
        _ => None,
    }
}

/// Follow an RDF list from `head` until `rdf:nil`.
fn resolve_list<'a>(index: &BNodeIndex<'a>, head: &'a RdfTerm) -> Option<Vec<&'a RdfTerm>> {
    let mut items = Vec::new();
    let mut visited: HashSet<&str> = HashSet::new();
    let mut current = head;
    loop {
        match current {
            RdfTerm::Iri(url) if url.as_str() == RDF_NIL => return Some(items),
            RdfTerm::BlankNode(id) => {
                if !visited.insert(id.as_str()) {
                    log::warn!(
                        "rdf_to_owl: dropping RDF list at blank node '{}': cycle",
                        short_id(id.as_str())
                    );
                    return None;
                }
                if items.len() > 10_000 {
                    log::warn!(
                        "rdf_to_owl: dropping RDF list at blank node '{}': over 10000 items",
                        short_id(id.as_str())
                    );
                    return None;
                }
                let Some(first) = index.find(id, RDF_FIRST) else {
                    log::warn!(
                        "rdf_to_owl: dropping RDF list at blank node '{}': missing rdf:first",
                        short_id(id.as_str())
                    );
                    return None;
                };
                items.push(first);
                let Some(rest) = index.find(id, RDF_REST) else {
                    log::warn!(
                        "rdf_to_owl: dropping RDF list at blank node '{}': missing rdf:rest",
                        short_id(id.as_str())
                    );
                    return None;
                };
                current = rest;
            }
            _ => {
                log::warn!("rdf_to_owl: dropping RDF list: head is not an IRI or blank node");
                return None;
            }
        }
    }
}

/// Resolve a member list for `owl:members` / `owl:distinctMembers`: an
/// `rdf:first`/`rdf:rest` chain (what `rdf:parseType="Collection"` and Turtle
/// `( … )` expand to), falling back to an **`rdf:Seq` container** whose
/// members hang off `rdf:_1`, `rdf:_2`, … (OWL 1-era `distinctMembers`
/// documents use both forms).
fn resolve_member_list<'a>(index: &BNodeIndex<'a>, head: &'a RdfTerm) -> Option<Vec<&'a RdfTerm>> {
    // Check the Seq shape first: probing a valid `rdf:Seq` with resolve_list
    // would emit a spurious "missing rdf:first" warning.
    let is_seq = matches!(head, RdfTerm::BlankNode(id)
    if index.entries(id).is_some_and(|entries| {
        entries.iter().any(|(p, _)| p.starts_with(RDF_SEQ_PRED))
    }));
    if !is_seq && let Some(items) = resolve_list(index, head) {
        return Some(items);
    }
    let RdfTerm::BlankNode(seq_id) = head else {
        return None;
    };
    const RDF_SEQ_PRED: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#_";
    let entries = index.entries(seq_id)?;
    let mut numbered: Vec<(u32, &'a RdfTerm)> = Vec::new();
    for (p, o) in entries {
        if let Some(n) = p
            .strip_prefix(RDF_SEQ_PRED)
            .and_then(|suffix| suffix.parse::<u32>().ok())
        {
            numbered.push((n, *o));
        }
    }
    if numbered.is_empty() {
        return None;
    }
    numbered.sort_by_key(|(n, _)| *n);
    Some(numbered.into_iter().map(|(_, o)| o).collect())
}

/// Collect the `owl:members` / `owl:distinctMembers` list head of `subject`
/// (marking the triples processed) — shared by the `owl:AllDifferent`,
/// `owl:AllDisjointClasses` and `owl:AllDisjointProperties` branches.
fn take_member_list_head<'a>(
    triples: &'a [RdfTriple],
    subject: &RdfTerm,
    processed: &mut [bool],
) -> Option<&'a RdfTerm> {
    let mut head = None;
    for (j, t) in triples.iter().enumerate() {
        if t.subject == *subject
            && let RdfTerm::Iri(p) = &t.predicate
            && (p.as_str() == OWL_MEMBERS || p.as_str() == OWL_DISTINCT_MEMBERS)
        {
            head = Some(&t.object);
            processed[j] = true;
        }
    }
    head
}

/// Reconstruct a class expression from a term (named class IRI or blank node).
///
/// `Ok(None)` means "not a class expression"; depth overflow is `Err` so the
/// enclosing axiom fails loudly instead of being silently weakened.
fn resolve_class_expression(
    term: &RdfTerm,
    index: &BNodeIndex<'_>,
    depth: usize,
) -> crate::Result<Option<ClassExpression>> {
    if depth > MAX_EXPRESSION_DEPTH {
        return Err(depth_error());
    }
    match term {
        RdfTerm::Iri(url) => Ok(Some(ClassExpression::Class(Class::new(IRI::new(
            url.as_str(),
        ))))),
        RdfTerm::BlankNode(id) => {
            let Some(entries) = index.entries(id) else {
                return Ok(None);
            };
            let has = |p: &str| entries.iter().any(|(q, _)| *q == p);
            if has(OWL_ON_PROPERTY) {
                return resolve_restriction(id, index, depth);
            }
            for (predicate, union) in [(OWL_INTERSECTION_OF, false), (OWL_UNION_OF, true)] {
                if has(predicate) {
                    let Some(head) = index.find(id, predicate) else {
                        return Ok(None);
                    };
                    let Some(items) = resolve_list(index, head) else {
                        return Ok(None);
                    };
                    let mut exprs = Vec::new();
                    for item in items {
                        if let Some(expr) = resolve_class_expression(item, index, depth + 1)? {
                            exprs.push(expr);
                        }
                    }
                    return Ok(Some(if union {
                        ClassExpression::union_of(exprs)
                    } else {
                        ClassExpression::intersection_of(exprs)
                    }));
                }
            }
            if let Some(inner) = index.find(id, OWL_COMPLEMENT_OF) {
                let Some(expr) = resolve_class_expression(inner, index, depth + 1)? else {
                    return Ok(None);
                };
                return Ok(Some(ClassExpression::ObjectComplementOf(Box::new(expr))));
            }
            if has(OWL_ONE_OF) {
                let Some(head) = index.find(id, OWL_ONE_OF) else {
                    return Ok(None);
                };
                let Some(items) = resolve_list(index, head) else {
                    return Ok(None);
                };
                // Data `owl:oneOf` literals are valid and pre-validated;
                // only individual members can form ObjectOneOf here.
                let individuals: Vec<Individual> =
                    items.into_iter().filter_map(term_to_individual).collect();
                if individuals.is_empty() {
                    return Ok(None);
                }
                return Ok(Some(ClassExpression::ObjectOneOf(individuals)));
            }
            Ok(None)
        }
        _ => Ok(None),
    }
}

/// Decide whether a restriction filler is a data range (data restriction)
/// rather than a class expression (object restriction).
fn filler_is_data(
    entries: &[(&str, &RdfTerm)],
    index: &BNodeIndex<'_>,
    property: &str,
    filler: &RdfTerm,
) -> bool {
    if entries.iter().any(|(p, _)| *p == OWL_ON_DATA_RANGE) {
        return true;
    }
    if index.data_properties.contains(property) {
        return true;
    }
    match filler {
        RdfTerm::Literal { .. } => true,
        RdfTerm::Iri(url) => is_datatype_iri(url.as_str()),
        // A blank filler that *describes a data range* (`owl:onDatatype` /
        // `owl:withRestrictions` on the filler node itself) makes this a data
        // restriction even when the property carries no
        // `rdf:type owl:DatatypeProperty` declaration: in the OWL 2 RDF
        // mapping the filler's form decides — a datatype expression maps to
        // an `rdfs:Datatype`-typed node with `owl:onDatatype`, a class
        // expression to `owl:Class`/restriction nodes (OWL 2 Specification,
        // RDF Mapping §2.1.5 "Data restrictions"). Property declarations are
        // a *profile* requirement (§11), not part of the mapping, and
        // HermiT/OWLAPI classify the same way. Previously such fillers were
        // treated as class expressions, failed to resolve and silently
        // dropped the whole restriction.
        RdfTerm::BlankNode(id) => index.entries(id).is_some_and(|filler_entries| {
            filler_entries
                .iter()
                .any(|(p, _)| *p == OWL_ON_DATATYPE || *p == OWL_WITH_RESTRICTIONS)
        }),
        _ => false,
    }
}

/// Reconstruct an `owl:Restriction` blank node into a class expression.
fn resolve_restriction(
    id: &str,
    index: &BNodeIndex<'_>,
    depth: usize,
) -> crate::Result<Option<ClassExpression>> {
    let Some(entries) = index.entries(id) else {
        return Ok(None);
    };
    let Some(prop_term) = index.find(id, OWL_ON_PROPERTY) else {
        return Ok(None);
    };
    // OWL 2 allows an inverse object property expression here, serialized
    // as a blank node carrying `owl:inverseOf` — not just a named IRI.
    let (object_property, property_iri) = match prop_term {
        RdfTerm::Iri(url) => (
            ObjectPropertyExpression::ObjectProperty(ObjectProperty {
                iri: IRI::new(url.as_str()),
            }),
            url.as_str(),
        ),
        RdfTerm::BlankNode(property_id) => {
            let Some(inverse) = index.find(property_id, OWL_INVERSE_OF).and_then(as_iri) else {
                return Err(crate::Error::ontology_parsing(
                    "Invalid owl:onProperty: expected exactly one owl:inverseOf IRI",
                ));
            };
            (
                ObjectPropertyExpression::InverseObjectProperty(ObjectProperty {
                    iri: IRI::new(inverse),
                }),
                inverse,
            )
        }
        _ => return Ok(None),
    };
    let is_data_prop = index.data_properties.contains(property_iri);
    let data_property = DataPropertyExpression::DataProperty(DataProperty {
        iri: IRI::new(property_iri),
    });

    // ── filler-based restrictions ───────────────────────────────────────
    for predicate in [OWL_SOME_VALUES_FROM, OWL_ALL_VALUES_FROM] {
        if let Some(filler_term) = index.find(id, predicate) {
            let data = filler_is_data(entries, index, property_iri, filler_term);
            let is_some = predicate == OWL_SOME_VALUES_FROM;
            if data {
                let Some(filler) = resolve_data_range(filler_term, index, depth + 1)? else {
                    return Ok(None);
                };
                return Ok(Some(if is_some {
                    ClassExpression::DataSomeValuesFrom {
                        property: data_property,
                        filler,
                    }
                } else {
                    ClassExpression::DataAllValuesFrom {
                        property: data_property,
                        filler,
                    }
                }));
            }
            let Some(filler) = resolve_class_expression(filler_term, index, depth + 1)? else {
                return Ok(None);
            };
            return Ok(Some(if is_some {
                ClassExpression::ObjectSomeValuesFrom {
                    property: object_property,
                    filler: Box::new(filler),
                }
            } else {
                ClassExpression::ObjectAllValuesFrom {
                    property: object_property,
                    filler: Box::new(filler),
                }
            }));
        }
    }

    // ── hasValue ────────────────────────────────────────────────────────
    if let Some(value_term) = index.find(id, OWL_HAS_VALUE) {
        match value_term {
            RdfTerm::Literal {
                value,
                datatype,
                language,
                ..
            } => {
                return Ok(Some(ClassExpression::DataHasValue {
                    property: data_property,
                    value: rdf_term_literal_to_literal(value, datatype, language),
                }));
            }
            _ if !is_data_prop => {
                let Some(value) = term_to_individual(value_term) else {
                    return Ok(None);
                };
                return Ok(Some(ClassExpression::ObjectHasValue {
                    property: object_property,
                    value,
                }));
            }
            _ => return Ok(None),
        }
    }

    // ── hasSelf ─────────────────────────────────────────────────────────
    if let Some(true_term) = index.find(id, OWL_HAS_SELF)
        && matches!(true_term, RdfTerm::Literal { value, .. } if value == "true")
    {
        return Ok(Some(ClassExpression::ObjectHasSelf {
            property: object_property,
        }));
    }

    // ── cardinalities ───────────────────────────────────────────────────
    let cardinality_predicates = [
        (OWL_MIN_QUALIFIED_CARDINALITY, OWL_MIN_CARDINALITY),
        (OWL_MAX_QUALIFIED_CARDINALITY, OWL_MAX_CARDINALITY),
        (OWL_QUALIFIED_CARDINALITY, OWL_CARDINALITY),
    ];
    for (qualified, unqualified) in cardinality_predicates {
        let card = if let Some(t) = index.find(id, qualified).and_then(as_u32_literal) {
            t
        } else if let Some(t) = index.find(id, unqualified).and_then(as_u32_literal) {
            t
        } else {
            continue;
        };
        let is_data = is_data_prop || index.find(id, OWL_ON_DATA_RANGE).is_some();
        if is_data {
            let filler = match index.find(id, OWL_ON_DATA_RANGE) {
                Some(t) => match resolve_data_range(t, index, depth + 1)? {
                    Some(range) => range,
                    None => return Ok(None),
                },
                None => DataRange::Datatype(IRI::new(RDFS_LITERAL)),
            };
            return Ok(Some(if qualified == OWL_MIN_QUALIFIED_CARDINALITY {
                ClassExpression::DataMinCardinality {
                    property: data_property,
                    cardinality: card,
                    filler,
                }
            } else if qualified == OWL_MAX_QUALIFIED_CARDINALITY {
                ClassExpression::DataMaxCardinality {
                    property: data_property,
                    cardinality: card,
                    filler,
                }
            } else {
                ClassExpression::DataExactCardinality {
                    property: data_property,
                    cardinality: card,
                    filler,
                }
            }));
        }
        let filler = match index.find(id, OWL_ON_CLASS) {
            Some(t) => match resolve_class_expression(t, index, depth + 1)? {
                Some(expr) => expr,
                None => return Ok(None),
            },
            None => ClassExpression::Class(Class::new(IRI::new(OWL_THING))),
        };
        return Ok(Some(if qualified == OWL_MIN_QUALIFIED_CARDINALITY {
            ClassExpression::ObjectMinCardinality {
                property: object_property,
                cardinality: card,
                filler: Box::new(filler),
            }
        } else if qualified == OWL_MAX_QUALIFIED_CARDINALITY {
            ClassExpression::ObjectMaxCardinality {
                property: object_property,
                cardinality: card,
                filler: Box::new(filler),
            }
        } else {
            ClassExpression::ObjectExactCardinality {
                property: object_property,
                cardinality: card,
                filler: Box::new(filler),
            }
        }));
    }

    Ok(None)
}

/// Reconstruct a data range from a term (datatype IRI or blank node).
fn resolve_data_range(
    term: &RdfTerm,
    index: &BNodeIndex<'_>,
    depth: usize,
) -> crate::Result<Option<DataRange>> {
    if depth > MAX_EXPRESSION_DEPTH {
        return Err(depth_error());
    }
    match term {
        RdfTerm::Iri(url) => Ok(Some(DataRange::Datatype(IRI::new(url.as_str())))),
        RdfTerm::BlankNode(id) => {
            let Some(entries) = index.entries(id) else {
                return Ok(None);
            };
            let has = |p: &str| entries.iter().any(|(q, _)| *q == p);
            if has(OWL_ON_DATATYPE) {
                let (Some(base), Some(head)) = (
                    index.find(id, OWL_ON_DATATYPE).and_then(as_iri),
                    index.find(id, OWL_WITH_RESTRICTIONS),
                ) else {
                    return Ok(None);
                };
                let Some(facets) = resolve_list(index, head) else {
                    return Ok(None);
                };
                let mut restrictions = Vec::new();
                for facet_node in facets {
                    let RdfTerm::BlankNode(facet_id) = facet_node else {
                        return Err(crate::Error::ontology_parsing(
                            "Invalid withRestrictions facet: expected a blank node with one literal value",
                        ));
                    };
                    let Some((facet_pred, value)) = index
                        .entries(facet_id)
                        .and_then(|entries| entries.first().copied())
                    else {
                        return Err(crate::Error::ontology_parsing(
                            "Invalid withRestrictions facet: expected one literal value",
                        ));
                    };
                    if let RdfTerm::Literal {
                        value: lit_value,
                        datatype: lit_dt,
                        language: lit_lang,
                        ..
                    } = value
                    {
                        restrictions.push(FacetRestriction {
                            facet: IRI::new(facet_pred),
                            value: rdf_term_literal_to_literal(lit_value, lit_dt, lit_lang),
                        });
                    } else {
                        return Err(crate::Error::ontology_parsing(
                            "Invalid withRestrictions facet: expected a literal value",
                        ));
                    }
                }
                return Ok(Some(DataRange::DatatypeRestriction {
                    datatype: IRI::new(base),
                    restrictions,
                }));
            }
            for (predicate, union) in [(OWL_INTERSECTION_OF, false), (OWL_UNION_OF, true)] {
                if has(predicate) {
                    let Some(head) = index.find(id, predicate) else {
                        return Ok(None);
                    };
                    let Some(items) = resolve_list(index, head) else {
                        return Ok(None);
                    };
                    let mut ranges = Vec::new();
                    for item in items {
                        let Some(range) = resolve_data_range(item, index, depth + 1)? else {
                            return Err(crate::Error::ontology_parsing(format!(
                                "Required data-range member is not resolvable: {}",
                                term_kind(item)
                            )));
                        };
                        ranges.push(range);
                    }
                    return Ok(Some(if union {
                        DataRange::DataUnionOf(ranges)
                    } else {
                        DataRange::DataIntersectionOf(ranges)
                    }));
                }
            }
            if let Some(inner) = index.find(id, OWL_COMPLEMENT_OF) {
                let Some(range) = resolve_data_range(inner, index, depth + 1)? else {
                    return Ok(None);
                };
                return Ok(Some(DataRange::DataComplementOf(Box::new(range))));
            }
            if has(OWL_ONE_OF) {
                let Some(head) = index.find(id, OWL_ONE_OF) else {
                    return Ok(None);
                };
                let Some(items) = resolve_list(index, head) else {
                    return Ok(None);
                };
                // Required *literal* members: the structural pre-pass
                // guarantees every member is a literal before this point, so
                // the skip arm is unreachable for validated documents.
                let literals: Vec<Literal> = items
                    .into_iter()
                    .filter_map(|i| match i {
                        RdfTerm::Literal {
                            value,
                            datatype,
                            language,
                            ..
                        } => Some(rdf_term_literal_to_literal(value, datatype, language)),
                        _ => None,
                    })
                    .collect();
                if literals.is_empty() {
                    return Ok(None);
                }
                return Ok(Some(DataRange::DataOneOf(literals)));
            }
            Ok(None)
        }
        _ => Ok(None),
    }
}

/// Resolve list members as class expressions; a depth error propagates.
fn collect_class_exprs(
    items: Vec<&RdfTerm>,
    index: &BNodeIndex<'_>,
) -> crate::Result<Vec<ClassExpression>> {
    let mut out = Vec::new();
    for item in items {
        let Some(expr) = resolve_class_expression(item, index, 1)? else {
            return Err(crate::Error::ontology_parsing(format!(
                "Required class-expression member is not resolvable: {}",
                term_kind(item)
            )));
        };
        out.push(expr);
    }
    Ok(out)
}

/// Resolve an object-property-expression member (IRI or blank node carrying
/// exactly one IRI `owl:inverseOf`). Required members never skip: anything
/// else is a loud, bounded error.
fn resolve_object_property_expr(
    term: &RdfTerm,
    index: &BNodeIndex<'_>,
) -> crate::Result<ObjectPropertyExpression> {
    match term {
        RdfTerm::Iri(iri) => Ok(ObjectPropertyExpression::ObjectProperty(ObjectProperty {
            iri: IRI::new(iri.as_str()),
        })),
        RdfTerm::BlankNode(id) => {
            let inverses: Vec<_> = index
                .entries(id)
                .map(|entries| {
                    entries
                        .iter()
                        .filter(|(predicate, _)| *predicate == OWL_INVERSE_OF)
                        .map(|(_, object)| object)
                        .collect()
                })
                .unwrap_or_default();
            if inverses.len() != 1 || !matches!(inverses[0], RdfTerm::Iri(_)) {
                return Err(crate::Error::ontology_parsing(format!(
                    "Invalid object-property member: expected an IRI or one owl:inverseOf IRI, got {}",
                    term_kind(term)
                )));
            }
            let RdfTerm::Iri(iri) = inverses[0] else {
                unreachable!()
            };
            Ok(ObjectPropertyExpression::InverseObjectProperty(
                ObjectProperty {
                    iri: IRI::new(iri.as_str()),
                },
            ))
        }
        other => Err(crate::Error::ontology_parsing(format!(
            "Invalid object-property member: expected an IRI or inverse blank node, got {}",
            term_kind(other)
        ))),
    }
}

/// Required individual members: never skip an unresolvable term.
fn collect_individuals(items: Vec<&RdfTerm>) -> crate::Result<Vec<Individual>> {
    items
        .into_iter()
        .map(|item| {
            term_to_individual(item).ok_or_else(|| {
                crate::Error::ontology_parsing(format!(
                    "Invalid individual member: expected an IRI or blank node, got {}",
                    term_kind(item)
                ))
            })
        })
        .collect()
}

fn collect_object_properties(
    items: Vec<&RdfTerm>,
    index: &BNodeIndex<'_>,
) -> crate::Result<Vec<ObjectPropertyExpression>> {
    items
        .into_iter()
        .map(|item| resolve_object_property_expr(item, index))
        .collect()
}

/// Map a full RDF graph into an ontology, reconstructing blank-node class
/// expressions (restrictions, intersections, enumerations, …) before falling
/// back to the shared per-triple mapping.
///
/// Blank-node subjects that are *not* consumed as expressions become
/// anonymous-individual assertions (nested node support); structural
/// restriction internals are skipped.
/// Rebuild a `NegativeObjectPropertyAssertion` / `NegativeDataPropertyAssertion`
/// from its RDF reification (F-04):
///
/// ```text
/// _:n rdf:type  owl:NegativePropertyAssertion ;
///     owl:sourceIndividual <a> ;
///     owl:assertionProperty <p> ;
///     owl:targetIndividual <b>   —or—   owl:targetValue "v"^^dt .
/// ```
///
/// `subject` is the reification node (usually a blank node). The four structural
/// triples of that node are marked `processed` so none of them can fall through to
/// the default mapping — which would mint a spurious property assertion from
/// `_:n owl:sourceIndividual <a>` (the exact bug family Fix 1.7 closed). An
/// incomplete pattern is warned about and dropped loudly rather than guessed.
fn process_negative_assertion_pattern(
    triples: &[RdfTriple],
    subject: &RdfTerm,
    processed: &mut [bool],
    ontology: &mut Ontology,
) {
    let mut source: Option<&RdfTerm> = None;
    let mut property: Option<&RdfTerm> = None;
    let mut target_individual: Option<&RdfTerm> = None;
    let mut target_value: Option<&RdfTerm> = None;

    for (j, t) in triples.iter().enumerate() {
        if t.subject != *subject {
            continue;
        }
        let RdfTerm::Iri(p) = &t.predicate else {
            continue;
        };
        match p.as_str() {
            OWL_SOURCE_INDIVIDUAL => {
                source = Some(&t.object);
                processed[j] = true;
            }
            OWL_ASSERTION_PROPERTY => {
                property = Some(&t.object);
                processed[j] = true;
            }
            OWL_TARGET_INDIVIDUAL => {
                target_individual = Some(&t.object);
                processed[j] = true;
            }
            OWL_TARGET_VALUE => {
                target_value = Some(&t.object);
                processed[j] = true;
            }
            _ => {}
        }
    }

    let (Some(source), Some(property)) = (source, property) else {
        log::warn!(
            "rdf_to_owl: incomplete owl:NegativePropertyAssertion pattern (missing \
             owl:sourceIndividual/owl:assertionProperty) — axiom dropped"
        );
        return;
    };
    let (RdfTerm::Iri(source_iri), RdfTerm::Iri(prop_iri)) = (source, property) else {
        log::warn!(
            "rdf_to_owl: owl:NegativePropertyAssertion with non-IRI source/property — \
             axiom dropped"
        );
        return;
    };
    let source_individual = Individual::Named(NamedIndividual {
        iri: IRI::new(source_iri.as_str()),
    });

    if let Some(value_term) = target_value {
        let RdfTerm::Literal {
            value,
            datatype,
            language,
            ..
        } = value_term
        else {
            log::warn!(
                "rdf_to_owl: owl:targetValue is not a literal — \
                 NegativeDataPropertyAssertion dropped"
            );
            return;
        };
        ontology.add_axiom(Axiom::NegativeDataPropertyAssertion(
            NegativeDataPropertyAssertionAxiom {
                id: generate_axiom_id(),
                individual: source_individual,
                property: DataPropertyExpression::DataProperty(DataProperty {
                    iri: IRI::new(prop_iri.as_str()),
                }),
                value: Literal {
                    value: value.clone(),
                    datatype: datatype.clone(),
                    language: language.clone(),
                },
                annotations: Vec::new(),
            },
        ));
        return;
    }

    if let Some(target_term) = target_individual {
        let RdfTerm::Iri(target_iri) = target_term else {
            log::warn!(
                "rdf_to_owl: owl:targetIndividual is not an IRI — \
                 NegativeObjectPropertyAssertion dropped"
            );
            return;
        };
        ontology.add_axiom(Axiom::NegativeObjectPropertyAssertion(
            NegativeObjectPropertyAssertionAxiom {
                id: generate_axiom_id(),
                source: source_individual,
                property: ObjectPropertyExpression::ObjectProperty(ObjectProperty {
                    iri: IRI::new(prop_iri.as_str()),
                }),
                target: Individual::Named(NamedIndividual {
                    iri: IRI::new(target_iri.as_str()),
                }),
                annotations: Vec::new(),
            },
        ));
        return;
    }

    log::warn!(
        "rdf_to_owl: owl:NegativePropertyAssertion without owl:targetIndividual/\
         owl:targetValue — axiom dropped"
    );
}

pub fn map_rdf_triples(triples: &[RdfTriple], ontology: &mut Ontology) -> Result<()> {
    // Malformed cardinality / hasSelf operands must be loud parse errors
    // rather than silently dropped restrictions (which flip verdicts).
    validate_cardinality_values(triples)?;
    validate_has_self_values(triples)?;
    let index = BNodeIndex::build(triples);
    validate_structural_terms(triples, &index)?;

    let mut processed = vec![false; triples.len()];

    // ── Pre-pass 0: oxidowl preservation triples (CR-011 M2) — SWRL rules
    //    stored as functional-syntax text literals under
    //    `urn:oxidowl:swrlRule`, and ontology-level annotations of an
    //    IRI-less ontology stored under the `urn:oxidowl:ontology` fallback
    //    subject.  The shared writer emits both unconditionally; decoding
    //    them here is what makes them survive JSON-LD / HDT / BinaryRDF /
    //    RDFa (and N3 ground statements) round-trips. ─────────────────────
    for (i, t) in triples.iter().enumerate() {
        if processed[i] {
            continue;
        }
        let RdfTerm::Iri(pred) = &t.predicate else {
            continue;
        };
        if pred.as_str() == owl_rdf_mapping::SWRL_RULE_PROPERTY {
            match &t.object {
                RdfTerm::Literal { value, .. } => {
                    match crate::parsers::functional::FunctionalParser::new()
                        .parse_swrl_rule_text(value)
                    {
                        Ok(rule) => {
                            ontology.add_axiom(Axiom::Rule(rule));
                        }
                        Err(e) => {
                            log::warn!(
                                "rdf_to_owl: preserved SWRL rule text did not parse ({e}); \
                                 keeping the text as an ontology annotation"
                            );
                            ontology.annotations.push(Annotation {
                                property: AnnotationProperty {
                                    iri: IRI::new(pred.as_str()),
                                },
                                value: term_to_annotation_value(&t.object).unwrap_or_else(|| {
                                    AnnotationValue::Literal(Literal::new(value.clone()))
                                }),
                                annotations: vec![],
                            });
                        }
                    }
                }
                other => {
                    if let Some(value) = term_to_annotation_value(other) {
                        ontology.annotations.push(Annotation {
                            property: AnnotationProperty {
                                iri: IRI::new(pred.as_str()),
                            },
                            value,
                            annotations: vec![],
                        });
                    }
                }
            }
            processed[i] = true;
            continue;
        }
        if matches!(&t.subject, RdfTerm::Iri(s) if s.as_str() == owl_rdf_mapping::ONTOLOGY_FALLBACK_IRI)
        {
            if let Some(value) = term_to_annotation_value(&t.object) {
                ontology.annotations.push(Annotation {
                    property: AnnotationProperty {
                        iri: IRI::new(pred.as_str()),
                    },
                    value,
                    annotations: vec![],
                });
            } else {
                log::warn!("rdf_to_owl: dropping ontology annotation with unsupported value");
            }
            processed[i] = true;
        }
    }

    // ── Pre-pass 1: `:x rdf:type owl:Ontology` (so ontology-level
    //    annotations in the main pass can find the ontology IRI). ────────
    for (i, t) in triples.iter().enumerate() {
        if let (RdfTerm::Iri(sub), RdfTerm::Iri(pred), RdfTerm::Iri(obj)) =
            (&t.subject, &t.predicate, &t.object)
            && pred.as_str() == RDF_TYPE
            && obj.as_str() == OWL_ONTOLOGY
        {
            process_triple(ontology, sub.as_str(), pred.as_str(), obj.as_str())?;
            processed[i] = true;
        }
    }

    // ── Pre-pass 2: entity declarations, in document order, so that
    //    `is_data_property` / `is_annotation_property` see them regardless of
    //    where the corresponding assertion appears in the document. ──────
    for (i, t) in triples.iter().enumerate() {
        if processed[i] {
            continue;
        }
        if let (RdfTerm::Iri(sub), RdfTerm::Iri(pred), RdfTerm::Iri(obj)) =
            (&t.subject, &t.predicate, &t.object)
            && pred.as_str() == RDF_TYPE
            && matches!(
                obj.as_str(),
                OWL_CLASS
                    | OWL_OBJECT_PROPERTY
                    | OWL_DATATYPE_PROPERTY
                    | OWL_ANNOTATION_PROPERTY
                    | OWL_NAMED_INDIVIDUAL
            )
        {
            process_triple(ontology, sub.as_str(), pred.as_str(), obj.as_str())?;
            processed[i] = true;
        }
    }

    // ── Main pass ───────────────────────────────────────────────────────
    for (i, t) in triples.iter().enumerate() {
        if processed[i] {
            continue;
        }
        let RdfTerm::Iri(pred_url) = &t.predicate else {
            continue; // blank-node predicate is not valid RDF
        };
        let predicate = pred_url.as_str();
        let subject = &t.subject;
        let object = &t.object;

        // ── F-16: n-ary `DisjointClasses` — `_:x rdf:type
        //    owl:AllDisjointClasses ; owl:members ( C1 … Cn )`. ─────────────────
        if predicate == RDF_TYPE
            && let RdfTerm::Iri(obj) = object
            && obj.as_str() == OWL_ALL_DISJOINT_CLASSES
        {
            // Accept both list predicates (`owl:members` and the OWL 1
            // `owl:distinctMembers` alias) and both container forms
            // (rdf:first/rest chain or rdf:Seq).
            let members_head = take_member_list_head(triples, subject, &mut processed);
            processed[i] = true;
            match members_head.and_then(|head| resolve_member_list(&index, head)) {
                Some(items) => {
                    let classes = collect_class_exprs(items, &index)?;
                    if classes.len() >= 2 {
                        ontology.add_axiom(Axiom::DisjointClasses(DisjointClassesAxiom {
                            id: generate_axiom_id(),
                            classes,
                            annotations: Vec::new(),
                        }));
                    } else {
                        log::warn!(
                            "rdf_to_owl: owl:AllDisjointClasses with fewer than 2 resolvable \
                             members — axiom skipped"
                        );
                    }
                }
                None => {
                    log::warn!(
                        "rdf_to_owl: owl:AllDisjointClasses without a resolvable \
                             owl:members/owl:distinctMembers \
                         list — axiom skipped"
                    );
                }
            }
            continue;
        }

        // ── `owl:AllDifferent` → `DifferentIndividuals` over the
        //    `owl:members`/`owl:distinctMembers` list (rdf:first/rest chain
        //    or rdf:Seq container). Without this branch the axiom was
        //    dropped entirely and `sameAs(i,j)` + `AllDifferent(i,j)`
        //    silently stayed "consistent" (HermiT: inconsistent).
        //    `owl:AllDisjointProperties` gets the same treatment →
        //    `DisjointObjectProperties`. ────────────────────────────────────
        if predicate == RDF_TYPE
            && let RdfTerm::Iri(obj) = object
            && (obj.as_str() == OWL_ALL_DIFFERENT || obj.as_str() == OWL_ALL_DISJOINT_PROPERTIES)
        {
            let is_all_different = obj.as_str() == OWL_ALL_DIFFERENT;
            processed[i] = true;
            let head = take_member_list_head(triples, subject, &mut processed);
            match head.and_then(|h| resolve_member_list(&index, h)) {
                Some(items) if is_all_different => {
                    let individuals = collect_individuals(items)?;
                    if individuals.len() >= 2 {
                        ontology.add_axiom(Axiom::DifferentIndividuals(
                            DifferentIndividualsAxiom {
                                id: generate_axiom_id(),
                                individuals,
                                annotations: Vec::new(),
                            },
                        ));
                    } else {
                        log::warn!(
                            "rdf_to_owl: owl:AllDifferent with fewer than 2 resolvable \
                             members — axiom skipped"
                        );
                    }
                }
                Some(items) => {
                    let properties = collect_object_properties(items, &index)?;
                    if properties.len() >= 2 {
                        ontology.add_axiom(Axiom::DisjointObjectProperties(
                            crate::ontology::DisjointObjectPropertiesAxiom {
                                id: generate_axiom_id(),
                                properties,
                                annotations: Vec::new(),
                            },
                        ));
                    } else {
                        log::warn!(
                            "rdf_to_owl: owl:AllDisjointProperties with fewer than 2 \
                             resolvable members — axiom skipped"
                        );
                    }
                }
                None => {
                    log::warn!(
                        "rdf_to_owl: {obj} without a resolvable owl:members/\
                         owl:distinctMembers list — axiom skipped"
                    );
                }
            }
            continue;
        }

        // ── F-17: `:D owl:equivalentDatatype _:range` → `DatatypeDefinition`. ──
        if predicate == OWL_EQUIVALENT_DATATYPE
            && let RdfTerm::Iri(sub) = subject
            && let Some(range) = resolve_data_range(object, &index, 0)?
        {
            processed[i] = true;
            ontology.add_axiom(Axiom::DatatypeDefinition(
                crate::ontology::datatypes::DatatypeDefinitionAxiom {
                    id: generate_axiom_id(),
                    datatype: IRI::new(sub.as_str()),
                    data_range: range,
                    annotations: Vec::new(),
                },
            ));
            continue;
        }

        // ── F-16/F-17: `rdfs:domain` / `rdfs:range` with a *blank* object —
        //    complex domains/ranges (and annotation-property domain/range)
        //    must resolve to the right axiom instead of falling through to a
        //    spurious `ObjectPropertyAssertion` on the structural predicate.
        if matches!(predicate, RDFS_DOMAIN | RDFS_RANGE)
            && matches!(object, RdfTerm::BlankNode(_))
            && let RdfTerm::Iri(sub) = subject
        {
            processed[i] = true;
            let sub_iri = sub.as_str();
            let is_annotation = is_annotation_property(sub_iri, ontology);
            let is_data = index.data_properties.contains(sub_iri);
            if predicate == RDFS_DOMAIN {
                match resolve_class_expression(object, &index, 0)? {
                    Some(domain) => {
                        let axiom = if is_annotation {
                            Axiom::AnnotationPropertyDomain(AnnotationPropertyDomainAxiom {
                                id: generate_axiom_id(),
                                property: AnnotationProperty {
                                    iri: IRI::new(sub_iri),
                                },
                                domain,
                                annotations: Vec::new(),
                            })
                        } else if is_data {
                            Axiom::DataPropertyDomain(DataPropertyDomainAxiom {
                                id: generate_axiom_id(),
                                property: DataPropertyExpression::DataProperty(DataProperty {
                                    iri: IRI::new(sub_iri),
                                }),
                                domain,
                                annotations: Vec::new(),
                            })
                        } else {
                            Axiom::ObjectPropertyDomain(ObjectPropertyDomainAxiom {
                                id: generate_axiom_id(),
                                property: ObjectPropertyExpression::ObjectProperty(
                                    ObjectProperty {
                                        iri: IRI::new(sub_iri),
                                    },
                                ),
                                domain,
                                annotations: Vec::new(),
                            })
                        };
                        ontology.add_axiom(axiom);
                    }
                    None => log::warn!(
                        "rdf_to_owl: could not resolve blank rdfs:domain object for '{sub_iri}'"
                    ),
                }
            } else if is_data || is_annotation {
                match resolve_data_range(object, &index, 0)? {
                    Some(range) => {
                        let axiom = if is_annotation {
                            Axiom::AnnotationPropertyRange(AnnotationPropertyRangeAxiom {
                                id: generate_axiom_id(),
                                property: AnnotationProperty {
                                    iri: IRI::new(sub_iri),
                                },
                                range,
                                annotations: Vec::new(),
                            })
                        } else {
                            Axiom::DataPropertyRange(DataPropertyRangeAxiom {
                                id: generate_axiom_id(),
                                property: DataPropertyExpression::DataProperty(DataProperty {
                                    iri: IRI::new(sub_iri),
                                }),
                                range,
                                annotations: Vec::new(),
                            })
                        };
                        ontology.add_axiom(axiom);
                    }
                    None => log::warn!(
                        "rdf_to_owl: could not resolve blank rdfs:range object for '{sub_iri}'"
                    ),
                }
            } else {
                match resolve_class_expression(object, &index, 0)? {
                    Some(range) => {
                        ontology.add_axiom(Axiom::ObjectPropertyRange(ObjectPropertyRangeAxiom {
                            id: generate_axiom_id(),
                            property: ObjectPropertyExpression::ObjectProperty(ObjectProperty {
                                iri: IRI::new(sub_iri),
                            }),
                            range,
                            annotations: Vec::new(),
                        }));
                    }
                    None => log::warn!(
                        "rdf_to_owl: could not resolve blank rdfs:range object for '{sub_iri}'"
                    ),
                }
            }
            continue;
        }

        // ── F-04: reified `owl:NegativePropertyAssertion` (object + data). ──────
        // `_:n rdf:type owl:NegativePropertyAssertion` anchors the pattern; the
        // remaining structural triples of `_:n` are consumed here so they can never
        // fall through to a spurious property assertion.
        if predicate == RDF_TYPE
            && let RdfTerm::Iri(obj) = object
            && obj.as_str() == OWL_NEGATIVE_PROPERTY_ASSERTION
        {
            process_negative_assertion_pattern(triples, subject, &mut processed, ontology);
            processed[i] = true;
            continue;
        }

        match predicate {
            // rdf:type with a blank side — expression or anonymous typing.
            RDF_TYPE => match object {
                RdfTerm::BlankNode(_) => {
                    if let RdfTerm::Iri(sub) = subject
                        && let Some(ce) = resolve_class_expression(object, &index, 0)?
                    {
                        let axiom = ClassAssertionAxiom {
                            id: generate_axiom_id(),
                            individual: Individual::Named(NamedIndividual {
                                iri: IRI::new(sub.as_str()),
                            }),
                            class: ce,
                            annotations: vec![],
                        };
                        ontology.add_axiom(Axiom::ClassAssertion(axiom));
                    }
                }
                RdfTerm::Iri(_) => {
                    // Handled by the shared `process_term_triple` call below
                    // (the fall-through at the end of this pass): a blank
                    // subject with a custom class becomes a ClassAssertion, a
                    // well-known vocabulary term stays a structural marker.
                    // Calling it here as well would create the axiom twice.
                }
                _ => {}
            },

            // Class-expression positions: reconstruct blank sides.
            RDFS_SUBCLASS_OF | OWL_EQUIVALENT_CLASS | OWL_DISJOINT_WITH => {
                let sub_blank = matches!(subject, RdfTerm::BlankNode(_));
                let obj_blank = matches!(object, RdfTerm::BlankNode(_));
                if sub_blank || obj_blank {
                    if let (Some(sub_ce), Some(obj_ce)) = (
                        resolve_class_expression(subject, &index, 0)?,
                        resolve_class_expression(object, &index, 0)?,
                    ) {
                        let id = generate_axiom_id();
                        match predicate {
                            RDFS_SUBCLASS_OF => {
                                ontology.add_axiom(Axiom::SubClassOf(SubClassOfAxiom {
                                    id,
                                    subclass: sub_ce,
                                    superclass: obj_ce,
                                    annotations: vec![],
                                }));
                            }
                            OWL_EQUIVALENT_CLASS => {
                                ontology.add_axiom(Axiom::EquivalentClasses(
                                    EquivalentClassesAxiom {
                                        id,
                                        classes: vec![sub_ce, obj_ce],
                                        annotations: vec![],
                                    },
                                ));
                            }
                            _ => {
                                ontology.add_axiom(Axiom::DisjointClasses(DisjointClassesAxiom {
                                    id,
                                    classes: vec![sub_ce, obj_ce],
                                    annotations: vec![],
                                }));
                            }
                        }
                    } else {
                        log::warn!(
                            "JSON-LD/RDF: could not reconstruct blank-node class expression in {predicate} triple; skipping"
                        );
                    }
                    continue;
                }
                if let (RdfTerm::Iri(sub), RdfTerm::Iri(obj)) = (subject, object) {
                    process_triple(ontology, sub.as_str(), predicate, obj.as_str())?;
                }
                continue;
            }

            // Bare class definitions: `C owl:intersectionOf ( … )` /
            // `unionOf` / `oneOf` / `complementOf` with a NAMED class
            // subject mean `C ≡ expr` (the OWL 1 RDF definition form, still
            // accepted by OWLAPI/HermiT and used throughout the W3C corpus,
            // e.g. `WebOnt-description-logic-*`). Previously these were
            // silently dropped because only blank-node subjects were
            // resolved (as operands of equivalentClass/subClassOf).
            OWL_INTERSECTION_OF | OWL_UNION_OF | OWL_ONE_OF | OWL_COMPLEMENT_OF => {
                if let RdfTerm::Iri(sub) = subject {
                    let expr = if predicate == OWL_COMPLEMENT_OF {
                        resolve_class_expression(object, &index, 0)?
                            .map(ClassExpression::complement_of)
                    } else {
                        // The object is an RDF list head; resolve its members.
                        match resolve_list(&index, object) {
                            Some(items) if predicate == OWL_ONE_OF => {
                                // Same data-vs-class oneOf distinction as above.
                                let individuals: Vec<Individual> =
                                    items.into_iter().filter_map(term_to_individual).collect();
                                if individuals.is_empty() {
                                    None
                                } else {
                                    Some(ClassExpression::ObjectOneOf(individuals))
                                }
                            }
                            Some(items) => {
                                let exprs = collect_class_exprs(items, &index)?;
                                if exprs.is_empty() {
                                    None
                                } else if predicate == OWL_INTERSECTION_OF {
                                    Some(ClassExpression::intersection_of(exprs))
                                } else {
                                    Some(ClassExpression::union_of(exprs))
                                }
                            }
                            None => None,
                        }
                    };
                    if let Some(expr) = expr {
                        ontology.add_axiom(Axiom::EquivalentClasses(EquivalentClassesAxiom {
                            id: generate_axiom_id(),
                            classes: vec![
                                ClassExpression::Class(Class::new(IRI::new(sub.as_str()))),
                                expr,
                            ],
                            annotations: Vec::new(),
                        }));
                    } else {
                        log::warn!(
                            "rdf_to_owl: could not resolve bare class definition \
                             ({predicate}) for subject '{sub}'"
                        );
                    }
                    continue;
                }
                // Blank-node subjects are operands of an enclosing
                // equivalentClass/subClassOf and were already consumed there.
                continue;
            }

            // List-valued single-triple axioms.
            OWL_DISJOINT_UNION_OF => {
                if let (RdfTerm::Iri(sub), RdfTerm::BlankNode(_)) = (subject, object)
                    && let Some(items) = resolve_list(&index, object)
                {
                    let members = collect_class_exprs(items, &index)?;
                    if !members.is_empty() {
                        ontology.add_axiom(Axiom::DisjointUnion(DisjointUnionAxiom {
                            id: generate_axiom_id(),
                            class: ClassExpression::Class(Class::new(IRI::new(sub.as_str()))),
                            disjoint_classes: members,
                            annotations: vec![],
                        }));
                    }
                }
                continue;
            }
            OWL_PROPERTY_CHAIN_AXIOM => {
                if let (RdfTerm::Iri(sub), RdfTerm::BlankNode(_)) = (subject, object)
                    && let Some(items) = resolve_list(&index, object)
                {
                    let chain = collect_object_properties(items, &index)?;
                    if !chain.is_empty() {
                        ontology.add_axiom(Axiom::SubObjectPropertyOf(SubObjectPropertyOfAxiom {
                            id: generate_axiom_id(),
                            sub_property: ObjectPropertyExpression::PropertyChain(chain),
                            super_property: ObjectPropertyExpression::ObjectProperty(
                                ObjectProperty {
                                    iri: IRI::new(sub.as_str()),
                                },
                            ),
                            annotations: vec![],
                        }));
                    }
                }
                continue;
            }
            OWL_HAS_KEY => {
                if let RdfTerm::BlankNode(_) = object
                    && let Some(items) = resolve_list(&index, object)
                    && let Some(ce) = resolve_class_expression(subject, &index, 0)?
                {
                    let mut object_properties = Vec::new();
                    let mut data_properties = Vec::new();
                    for item in items {
                        // Optional/decoration: an undeclared property is
                        // skipped with a warning by F-17 design — it cannot
                        // become an OWL property expression without a type.
                        if let Some(iri) = as_iri(item) {
                            if index.data_properties.contains(iri) {
                                data_properties.push(DataPropertyExpression::DataProperty(
                                    DataProperty { iri: IRI::new(iri) },
                                ));
                            } else if index.object_properties.contains(iri) {
                                object_properties.push(ObjectPropertyExpression::ObjectProperty(
                                    ObjectProperty { iri: IRI::new(iri) },
                                ));
                            } else {
                                // F-17: never guess — an item with no
                                // `rdf:type owl:{Object,Datatype}Property`
                                // declaration is skipped with a warning.
                                log::warn!(
                                    "rdf_to_owl: owl:hasKey item '{iri}' is neither a declared \
                                     owl:ObjectProperty nor owl:DatatypeProperty — skipped"
                                );
                            }
                        }
                    }
                    ontology.add_axiom(Axiom::HasKey(HasKeyAxiom {
                        id: generate_axiom_id(),
                        class: ce,
                        object_properties,
                        data_properties,
                        annotations: vec![],
                    }));
                }
                continue;
            }

            _ => {}
        }

        // Everything else: shared term-level mapping (skips structural
        // predicates, routes literals/annotations, keeps nested nodes as
        // anonymous individuals).
        process_term_triple(ontology, subject, predicate, object)?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn triple(s: &str, p: &str, o: RdfTerm) -> RdfTriple {
        RdfTriple {
            subject: RdfTerm::Iri(url::Url::parse(s).unwrap()),
            predicate: RdfTerm::Iri(url::Url::parse(p).unwrap()),
            object: o,
        }
    }

    fn bnode_triple(s: &str, p: &str, o: RdfTerm) -> RdfTriple {
        RdfTriple {
            subject: RdfTerm::BlankNode(s.to_string()),
            predicate: RdfTerm::Iri(url::Url::parse(p).unwrap()),
            object: o,
        }
    }

    fn iri(s: &str) -> RdfTerm {
        RdfTerm::Iri(url::Url::parse(s).unwrap())
    }

    #[test]
    fn maps_simple_triples_like_turtle() {
        let triples = vec![
            triple(
                "http://ex.org/A",
                RDF_TYPE,
                iri("http://www.w3.org/2002/07/owl#Class"),
            ),
            triple("http://ex.org/A", RDFS_SUBCLASS_OF, iri("http://ex.org/B")),
            triple("http://ex.org/a", RDF_TYPE, iri("http://ex.org/A")),
        ];
        let mut o = Ontology::new();
        map_rdf_triples(&triples, &mut o).expect("map");
        assert!(o.axioms().iter().any(|a| matches!(
            a,
            Axiom::Declaration(d) if matches!(d.entity, Entity::Class(_))
        )));
        assert!(o.axioms().iter().any(|a| matches!(a, Axiom::SubClassOf(_))));
        assert!(
            o.axioms()
                .iter()
                .any(|a| matches!(a, Axiom::ClassAssertion(_)))
        );
    }

    #[test]
    fn reconstructs_some_values_from_restriction() {
        let triples = vec![
            triple(
                "http://ex.org/A",
                OWL_EQUIVALENT_CLASS,
                RdfTerm::BlankNode("b0".into()),
            ),
            bnode_triple("b0", RDF_TYPE, iri(OWL_RESTRICTION)),
            bnode_triple("b0", OWL_ON_PROPERTY, iri("http://ex.org/p")),
            bnode_triple("b0", OWL_SOME_VALUES_FROM, iri("http://ex.org/B")),
        ];
        let mut o = Ontology::new();
        map_rdf_triples(&triples, &mut o).expect("map");
        let eq: Vec<_> = o
            .axioms()
            .iter()
            .filter(|a| matches!(a, Axiom::EquivalentClasses(_)))
            .collect();
        assert_eq!(eq.len(), 1, "exactly one EquivalentClasses axiom: {eq:?}");
        match &eq[0] {
            Axiom::EquivalentClasses(a) => {
                assert_eq!(a.classes.len(), 2);
                assert!(
                    matches!(&a.classes[1], ClassExpression::ObjectSomeValuesFrom { .. }),
                    "second operand must be a restriction, got {:?}",
                    a.classes[1]
                );
            }
            _ => unreachable!(),
        }
        // No garbage ClassAssertion for the restriction node itself.
        assert!(
            !o.axioms()
                .iter()
                .any(|a| matches!(a, Axiom::ClassAssertion(_))),
            "restriction internals must not become class assertions"
        );
    }

    #[test]
    fn reconstructs_data_restriction_for_datatype_filler() {
        let triples = vec![
            triple(
                "http://ex.org/A",
                OWL_EQUIVALENT_CLASS,
                RdfTerm::BlankNode("b0".into()),
            ),
            bnode_triple("b0", RDF_TYPE, iri(OWL_RESTRICTION)),
            bnode_triple("b0", OWL_ON_PROPERTY, iri("http://ex.org/P")),
            bnode_triple("b0", OWL_SOME_VALUES_FROM, iri(&format!("{XSD_PREFIX}int"))),
        ];
        let mut o = Ontology::new();
        map_rdf_triples(&triples, &mut o).expect("map");
        let found = o.axioms().iter().any(|a| {
            matches!(a, Axiom::EquivalentClasses(eq)
                if eq.classes.iter().any(|c| matches!(c, ClassExpression::DataSomeValuesFrom { .. })))
        });
        assert!(found, "expected DataSomeValuesFrom, got {:?}", o.axioms());
    }

    #[test]
    fn structural_predicates_never_become_assertions() {
        let triples = vec![bnode_triple(
            "b0",
            "http://www.w3.org/2002/07/owl#hasSelf",
            RdfTerm::Literal {
                value: "true".to_string(),
                datatype: None,
                language: None,
                direction: None,
            },
        )];
        let mut o = Ontology::new();
        map_rdf_triples(&triples, &mut o).expect("map");
        assert!(o.axioms().is_empty(), "got {:?}", o.axioms());
    }
}

#[cfg(test)]
mod warning_probe_tests {
    use super::*;
    use std::sync::{Mutex, Once};

    struct Capture;
    static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());
    static INIT: Once = Once::new();

    impl log::Log for Capture {
        fn enabled(&self, _: &log::Metadata<'_>) -> bool {
            true
        }
        fn log(&self, record: &log::Record<'_>) {
            LINES
                .lock()
                .expect("log lock")
                .push(format!("{}: {}", record.level(), record.args()));
        }
        fn flush(&self) {}
    }

    /// Probe for S-3: these helpers still warn when called directly. In the
    /// real pipeline the required-list pre-pass turns the equivalent document
    /// into a loud error first, so the warning is only an operator signal for
    /// non-required paths — never the sole handling of a required structure.
    #[test]
    fn silent_drop_sites_warn_without_debug_dumps() {
        INIT.call_once(|| {
            let _ = log::set_logger(&Capture);
            log::set_max_level(log::LevelFilter::Warn);
        });
        LINES.lock().expect("log lock").clear();

        let iri = |s: &str| RdfTerm::Iri(url::Url::parse(s).expect("valid test IRI"));
        let bad_rest = RdfTerm::Literal {
            value: "bad".to_string(),
            datatype: None,
            language: None,
            direction: None,
        };
        let node = RdfTerm::BlankNode("badlist".to_string());
        let list_triples = vec![
            RdfTriple {
                subject: node.clone(),
                predicate: iri(RDF_FIRST),
                object: iri("http://example.org/A"),
            },
            RdfTriple {
                subject: node,
                predicate: iri(RDF_REST),
                object: bad_rest,
            },
        ];
        let index = BNodeIndex::build(&list_triples);
        assert!(resolve_list(&index, &list_triples[0].subject).is_none());
        assert!(
            resolve_class_expression(&iri("http://example.org/A"), &index, 33)
                .expect_err("depth overflow must be an error")
                .to_string()
                .contains("32")
        );
        let quoted = RdfTriple {
            subject: iri("http://example.org/a"),
            predicate: iri("http://example.org/p"),
            object: iri("http://example.org/b"),
        };
        assert!(term_to_individual(&RdfTerm::QuotedTriple(Box::new(quoted))).is_none());

        let logs = LINES.lock().expect("log lock").join("\n");
        assert!(logs.contains("dropping RDF list"), "logs: {logs}");
        // Depth overflow is now a propagated error from the resolver, not a
        // warn-and-drop; the warning test keeps only the other two sites.
        assert!(logs.contains("dropping individual"), "logs: {logs}");
        assert!(
            !logs.contains("Url {") && !logs.contains("QuotedTriple("),
            "logs: {logs}"
        );

        // n-1: a valid rdf:Seq must not emit the rdf:first warning. The Seq
        // shape is checked before resolve_list is probed.
        LINES.lock().expect("log lock").clear();
        let seq_head = RdfTerm::BlankNode("seq".to_string());
        let seq_triples = vec![
            RdfTriple {
                subject: seq_head.clone(),
                predicate: iri("http://www.w3.org/1999/02/22-rdf-syntax-ns#_1"),
                object: iri("http://example.org/A"),
            },
            RdfTriple {
                subject: seq_head.clone(),
                predicate: iri("http://www.w3.org/1999/02/22-rdf-syntax-ns#_2"),
                object: iri("http://example.org/B"),
            },
        ];
        let seq_index = BNodeIndex::build(&seq_triples);
        assert_eq!(
            resolve_member_list(&seq_index, &seq_head)
                .expect("Seq")
                .len(),
            2
        );
        let logs = LINES.lock().expect("log lock").join("\n");
        assert!(
            !logs.contains("dropping RDF list"),
            "spurious Seq warning: {logs}"
        );
    }
}
