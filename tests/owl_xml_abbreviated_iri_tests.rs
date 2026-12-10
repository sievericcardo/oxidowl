//! OWL/XML abbreviated IRI regression tests (three-way differential audit).
//!
//! OWL 2 XML serialization REC §3.1: on any element exactly one of `IRI` or
//! `abbreviatedIRI` MUST appear; every prefix used in an `abbreviatedIRI`
//! MUST be declared with a `<Prefix>` element in that document; abbreviated
//! IRIs are expanded into full IRIs, and anyURI values are resolved against
//! the document's base IRI.
//!
//! The real `ontologies-test/greenhouse.owx` was rejected with
//! `Datatype element missing IRI attribute` because its `<Datatype
//! abbreviatedIRI="xsd:double"/>` children inside `DatatypeRestriction`
//! were not understood. These tests pin both forms for every named entity
//! element and the three error cases.

use oxidowl::ontology::{Axiom, DataRange, Entity};
use oxidowl::parsers::parse_owl_xml;
use std::path::PathBuf;

const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
const VOCAB: &str = "http://ex.org/vocab#";

/// Minimal ontology header. `xsd` is declared both as a `<Prefix>` element
/// (the normative OWL/XML mechanism) and as an `xmlns` declaration.
fn ontology(body: &str) -> String {
    format!(
        r#"<?xml version="1.0"?>
<Ontology xmlns="http://www.w3.org/2002/07/owl#"
          xml:base="http://ex.org/onto"
          ontologyIRI="http://ex.org/onto"
          xmlns:xsd="{XSD}">
  <Prefix name="" IRI="http://ex.org/onto#"/>
  <Prefix name="ex" IRI="{VOCAB}"/>
  <Prefix name="xsd" IRI="{XSD}"/>
  {body}
</Ontology>"#
    )
}

fn datatype_definition(datatype_attributes: &str) -> String {
    ontology(&format!(
        r#"<DatatypeDefinition>
     <Datatype {datatype_attributes}/>
     <DatatypeRestriction>
       <Datatype abbreviatedIRI="xsd:integer"/>
       <FacetRestriction facet="{XSD}minInclusive">
         <Literal datatypeIRI="{XSD}integer">1</Literal>
       </FacetRestriction>
     </DatatypeRestriction>
   </DatatypeDefinition>"#
    ))
}

fn declaration_entities(ontology_text: &oxidowl::ontology::Ontology) -> Vec<String> {
    ontology_text
        .axioms()
        .iter()
        .filter_map(|ax| match ax {
            Axiom::Declaration(d) => Some(match &d.entity {
                Entity::Class(iri) => format!("Class:{}", iri.as_str()),
                Entity::ObjectProperty(iri) => format!("ObjectProperty:{}", iri.as_str()),
                Entity::DataProperty(iri) => format!("DataProperty:{}", iri.as_str()),
                Entity::NamedIndividual(iri) => format!("NamedIndividual:{}", iri.as_str()),
                Entity::AnnotationProperty(iri) => format!("AnnotationProperty:{}", iri.as_str()),
                Entity::Datatype(iri) => format!("Datatype:{}", iri.as_str()),
            }),
            _ => None,
        })
        .collect()
}

/// Walk data ranges looking for a `DatatypeRestriction` over `datatype`.
fn has_restriction_over(range: &DataRange, datatype: &str) -> bool {
    match range {
        DataRange::Datatype(iri) => iri.as_str() == datatype,
        DataRange::DatatypeRestriction { datatype: dt, .. } => dt.as_str() == datatype,
        DataRange::DataIntersectionOf(ranges) | DataRange::DataUnionOf(ranges) => {
            ranges.iter().any(|r| has_restriction_over(r, datatype))
        }
        DataRange::DataComplementOf(inner) => has_restriction_over(inner, datatype),
        DataRange::DataOneOf(_) => false,
    }
}

// ── real file ───────────────────────────────────────────────────────────────

#[test]
fn greenhouse_owx_parses_abbreviated_datatypes() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("ontologies-test")
        .join("greenhouse.owx");
    let content = std::fs::read_to_string(&path).expect("greenhouse.owx must be present");
    let ontology = parse_owl_xml(&content).expect("greenhouse.owx must parse");

    assert!(
        ontology.axioms().len() > 200,
        "expected the full greenhouse ontology, got {} axioms",
        ontology.axioms().len()
    );

    // The 30+ `<Datatype abbreviatedIRI="xsd:double"/>` elements inside
    // DatatypeRestriction must expand to the XSD IRI, not fail to parse.
    let expanded = ontology.axioms().iter().any(|ax| match ax {
        Axiom::EquivalentClasses(a) => a.classes.iter().any(|ce| match ce {
            oxidowl::ontology::ClassExpression::DataSomeValuesFrom { filler, .. } => {
                has_restriction_over(filler, &format!("{XSD}double"))
            }
            oxidowl::ontology::ClassExpression::ObjectIntersectionOf(operands) => {
                operands.iter().any(|op| match op {
                    oxidowl::ontology::ClassExpression::DataSomeValuesFrom { filler, .. } => {
                        has_restriction_over(filler, &format!("{XSD}double"))
                    }
                    _ => false,
                })
            }
            _ => false,
        }),
        _ => false,
    });
    assert!(
        expanded,
        "xsd:double abbreviated datatypes were not expanded"
    );
}

// ── Datatype: both spellings ────────────────────────────────────────────────

#[test]
fn datatype_abbreviated_iri_expands_via_prefix_element() {
    let text = datatype_definition("abbreviatedIRI=\"xsd:double\"");
    let ontology = parse_owl_xml(&text).expect("abbreviatedIRI Datatype must parse");
    let definition = ontology
        .axioms()
        .iter()
        .find_map(|ax| match ax {
            Axiom::DatatypeDefinition(d) => Some(d),
            _ => None,
        })
        .expect("DatatypeDefinition axiom");
    assert_eq!(definition.datatype.as_str(), &format!("{XSD}double"));
    assert!(has_restriction_over(
        &definition.data_range,
        &format!("{XSD}integer")
    ));
}

#[test]
fn datatype_iri_attribute_still_accepted() {
    let text = datatype_definition(&format!("IRI=\"{XSD}double\""));
    let ontology = parse_owl_xml(&text).expect("IRI Datatype must parse");
    let definition = ontology
        .axioms()
        .iter()
        .find_map(|ax| match ax {
            Axiom::DatatypeDefinition(d) => Some(d),
            _ => None,
        })
        .expect("DatatypeDefinition axiom");
    assert_eq!(definition.datatype.as_str(), &format!("{XSD}double"));
}

#[test]
fn abbreviated_iri_resolves_via_xmlns_declaration_without_prefix_element() {
    // The document declares `xmlns:xsd` but no `<Prefix name="xsd" …>`;
    // the XML namespace declaration must still resolve the abbreviation.
    let text = format!(
        r#"<?xml version="1.0"?>
<Ontology xmlns="http://www.w3.org/2002/07/owl#"
          ontologyIRI="http://ex.org/onto"
          xmlns:xsd="{XSD}">
  <DatatypeDefinition>
    <Datatype abbreviatedIRI="xsd:double"/>
    <Datatype IRI="{XSD}integer"/>
  </DatatypeDefinition>
</Ontology>"#
    );
    let ontology = parse_owl_xml(&text).expect("xmlns-based prefix must resolve");
    let definition = ontology
        .axioms()
        .iter()
        .find_map(|ax| match ax {
            Axiom::DatatypeDefinition(d) => Some(d),
            _ => None,
        })
        .expect("DatatypeDefinition axiom");
    assert_eq!(definition.datatype.as_str(), &format!("{XSD}double"));
}

// ── all six named entity elements ───────────────────────────────────────────

#[test]
fn all_entity_elements_accept_abbreviated_iri() {
    let text = ontology(
        r#"<Declaration><Class abbreviatedIRI="ex:A"/></Declaration>
   <Declaration><ObjectProperty abbreviatedIRI="ex:p"/></Declaration>
   <Declaration><DataProperty abbreviatedIRI="ex:dp"/></Declaration>
   <Declaration><NamedIndividual abbreviatedIRI="ex:i"/></Declaration>
   <Declaration><AnnotationProperty abbreviatedIRI="ex:ap"/></Declaration>
   <Declaration><Datatype abbreviatedIRI="ex:dt"/></Declaration>"#,
    );
    let ontology = parse_owl_xml(&text).expect("abbreviated entity declarations must parse");
    let mut declarations = declaration_entities(&ontology);
    declarations.sort();
    assert_eq!(
        declarations,
        vec![
            format!("AnnotationProperty:{VOCAB}ap"),
            format!("Class:{VOCAB}A"),
            format!("DataProperty:{VOCAB}dp"),
            format!("Datatype:{VOCAB}dt"),
            format!("NamedIndividual:{VOCAB}i"),
            format!("ObjectProperty:{VOCAB}p"),
        ]
    );
}

#[test]
fn all_entity_elements_accept_iri_attribute() {
    let text = ontology(&format!(
        r#"<Declaration><Class IRI="{VOCAB}A"/></Declaration>
   <Declaration><ObjectProperty IRI="{VOCAB}p"/></Declaration>
   <Declaration><DataProperty IRI="{VOCAB}dp"/></Declaration>
   <Declaration><NamedIndividual IRI="{VOCAB}i"/></Declaration>
   <Declaration><AnnotationProperty IRI="{VOCAB}ap"/></Declaration>
   <Declaration><Datatype IRI="{VOCAB}dt"/></Declaration>"#
    ));
    let ontology = parse_owl_xml(&text).expect("IRI entity declarations must parse");
    assert_eq!(declaration_entities(&ontology).len(), 6);
}

#[test]
fn prefix_element_wins_over_xmlns_declaration() {
    // Both spellings declare `ex`; the OWL/XML `<Prefix>` is normative.
    let text = format!(
        r#"<?xml version="1.0"?>
<Ontology xmlns="http://www.w3.org/2002/07/owl#"
          ontologyIRI="http://ex.org/onto"
          xmlns:ex="http://wrong.org/">
  <Prefix name="ex" IRI="{VOCAB}"/>
  <Declaration><Class abbreviatedIRI="ex:A"/></Declaration>
</Ontology>"#
    );
    let ontology = parse_owl_xml(&text).expect("prefix declaration must resolve");
    assert_eq!(
        declaration_entities(&ontology),
        vec![format!("Class:{VOCAB}A")]
    );
}

// ── error cases ─────────────────────────────────────────────────────────────

#[test]
fn unknown_prefix_is_a_clear_error() {
    let text = datatype_definition("abbreviatedIRI=\"zz:double\"");
    let err = parse_owl_xml(&text).expect_err("undeclared prefix must be rejected");
    let message = err.to_string();
    assert!(
        message.contains("Unknown prefix 'zz'"),
        "error must name the unknown prefix: {message}"
    );
    assert!(
        message.contains("abbreviated IRI 'zz:double'"),
        "error must name the offending value: {message}"
    );
}

#[test]
fn missing_both_attributes_is_a_clear_error() {
    let text = datatype_definition("");
    let err = parse_owl_xml(&text).expect_err("attribute-less Datatype must be rejected");
    let message = err.to_string();
    assert!(
        message.contains("missing IRI attribute") && message.contains("abbreviatedIRI"),
        "error must mention both accepted attributes: {message}"
    );
}

#[test]
fn both_attributes_is_a_clear_error() {
    let text = datatype_definition(&format!(
        "IRI=\"{XSD}double\" abbreviatedIRI=\"xsd:double\""
    ));
    let err = parse_owl_xml(&text).expect_err("two IRI attributes must be rejected");
    let message = err.to_string();
    assert!(
        message.contains("both IRI and abbreviatedIRI"),
        "error must say exactly one attribute is allowed: {message}"
    );
}

#[test]
fn malformed_abbreviated_iri_is_a_clear_error() {
    let text = datatype_definition("abbreviatedIRI=\"nodouble\"");
    let err = parse_owl_xml(&text).expect_err("abbreviated IRI without a colon must be rejected");
    assert!(
        err.to_string().contains("expected 'prefix:local'"),
        "error: {err}"
    );
}
