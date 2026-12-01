//! B3 — RDF/XML reader/writer routing tests (F-14 of `docs/OWL2-DL-FIX-PLAN.md`).
//!
//! The legacy quick-xml extractor has no blank-node index, drops literal
//! language tags, ignores `xml:base`/DTD entities and skips blank-node
//! *objects* on the write side. These tests pin the routed path
//! (`oxrdfio` front-end → shared `map_rdf_triples`) and the loud-error
//! behaviour for non-RDF documents.

#[path = "helpers/mod.rs"]
mod helpers;

use oxidowl::ontology::*;
use oxidowl::parsers::{parse_str, save_to_string};
use std::collections::BTreeSet;

fn content_keys(ont: &Ontology) -> BTreeSet<String> {
    ont.axioms().iter().map(Axiom::content_key).collect()
}

fn rdfxml(body: &str) -> Ontology {
    parse_str(body, OntologyFormat::RdfXml).expect("fixture must parse")
}

const RDF_NS: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const OWL: &str = "http://www.w3.org/2002/07/owl#";
const RDFS: &str = "http://www.w3.org/2000/01/rdf-schema#";

/// Language-tagged literals must survive (`xml:lang`), not degrade to plain
/// literals with `language: None`.
#[test]
fn rdfxml_reader_keeps_language_literals() {
    let doc = format!(
        r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="{RDF_NS}" xmlns:owl="{OWL}" xmlns:rdfs="{RDFS}"
         xmlns:ex="http://example.org/">
  <owl:Ontology rdf:about="http://example.org/o"/>
  <rdf:Description rdf:about="http://example.org/a">
    <ex:p xml:lang="en">hello</ex:p>
  </rdf:Description>
</rdf:RDF>"#
    );
    let ont = rdfxml(&doc);
    let assertion = ont
        .axioms()
        .iter()
        .find_map(|a| match a {
            Axiom::DataPropertyAssertion(d) => Some(d.clone()),
            _ => None,
        })
        .expect("DataPropertyAssertion from language literal");
    assert_eq!(
        assertion.value.language.as_deref(),
        Some("en"),
        "language tag lost: {:?}",
        assertion.value
    );
    assert_eq!(assertion.value.value, "hello");
}

/// Blank-node restrictions in `rdfs:subClassOf` position must reconstruct a
/// real class expression (the legacy path has no blank-node index).
#[test]
fn rdfxml_reader_maps_blanknode_restrictions() {
    let doc = format!(
        r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="{RDF_NS}" xmlns:owl="{OWL}" xmlns:rdfs="{RDFS}">
  <owl:Class rdf:about="http://example.org/A"/>
  <rdf:Description rdf:about="http://example.org/A">
    <rdfs:subClassOf>
      <owl:Restriction>
        <owl:onProperty rdf:resource="http://example.org/p"/>
        <owl:someValuesFrom rdf:resource="http://example.org/B"/>
      </owl:Restriction>
    </rdfs:subClassOf>
  </rdf:Description>
</rdf:RDF>"#
    );
    let ont = rdfxml(&doc);
    let sub = ont
        .axioms()
        .iter()
        .find_map(|a| match a {
            Axiom::SubClassOf(s) => Some(s.clone()),
            _ => None,
        })
        .expect("SubClassOf axiom from blank-node restriction");
    assert!(
        matches!(sub.superclass, ClassExpression::ObjectSomeValuesFrom { .. }),
        "expected ObjectSomeValuesFrom, got {:?}",
        sub.superclass
    );
}

/// DTD entities (`&owl;…`) and `xml:base` must resolve — the legacy path
/// keeps both raw (verified against the W3C `Consistent-but-all-unsat`
/// payload).
#[test]
fn rdfxml_reader_resolves_dtd_entities_and_xml_base() {
    let doc = r#"<?xml version="1.0"?>
<!DOCTYPE rdf:RDF [
    <!ENTITY owl "http://www.w3.org/2002/07/owl#" >
    <!ENTITY ex "http://example.org/" >
]>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
         xmlns:owl="http://www.w3.org/2002/07/owl#"
         xmlns:rdfs="http://www.w3.org/2000/01/rdf-schema#"
         xml:base="http://example.org/">
  <owl:Ontology rdf:about=""/>
  <owl:Class rdf:about="A">
    <rdfs:subClassOf rdf:resource="&owl;Nothing"/>
  </owl:Class>
</rdf:RDF>"#;
    let ont = rdfxml(doc);
    let sub = ont
        .axioms()
        .iter()
        .find_map(|a| match a {
            Axiom::SubClassOf(s) => Some(s.clone()),
            _ => None,
        })
        .expect("SubClassOf axiom");
    let ClassExpression::Class(sup) = &sub.superclass else {
        panic!("expected named superclass, got {:?}", sub.superclass);
    };
    assert_eq!(
        sup.iri.as_str(),
        "http://www.w3.org/2002/07/owl#Nothing",
        "DTD entity not expanded"
    );
    let ClassExpression::Class(sub_cls) = &sub.subclass else {
        panic!("expected named subclass, got {:?}", sub.subclass);
    };
    assert_eq!(
        sub_cls.iri.as_str(),
        "http://example.org/A",
        "xml:base not applied to relative rdf:about"
    );
}

/// `rdf:parseType="Collection"` lists must expand (rdf:first/rdf:rest) and
/// reconstruct `ObjectUnionOf`.
#[test]
fn rdfxml_reader_expands_collection_lists() {
    let doc = format!(
        r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="{RDF_NS}" xmlns:owl="{OWL}" xmlns:rdfs="{RDFS}">
  <owl:Class rdf:about="http://example.org/C"/>
  <rdf:Description rdf:about="http://example.org/C">
    <owl:equivalentClass>
      <rdf:Description>
        <owl:unionOf rdf:parseType="Collection">
          <owl:Class rdf:about="http://example.org/C1"/>
          <owl:Class rdf:about="http://example.org/C2"/>
        </owl:unionOf>
      </rdf:Description>
    </owl:equivalentClass>
  </rdf:Description>
</rdf:RDF>"#
    );
    let ont = rdfxml(&doc);
    let eq = ont
        .axioms()
        .iter()
        .find_map(|a| match a {
            Axiom::EquivalentClasses(e) => Some(e.clone()),
            _ => None,
        })
        .expect("EquivalentClasses axiom from unionOf collection");
    assert!(
        eq.classes
            .iter()
            .any(|c| matches!(c, ClassExpression::ObjectUnionOf(items) if items.len() == 2)),
        "expected 2-member ObjectUnionOf, got {:?}",
        eq.classes
    );
}

/// The writer must emit blank nodes as `rdf:nodeID` (not `rdf:about="#…"`),
/// keep blank-node *objects* (lists/restrictions), and the result must
/// re-parse to the identical axiom set.
#[test]
fn rdfxml_writer_emits_node_ids_and_roundtrips_complex_axioms() {
    let df = helpers::df::DF::new();
    let a = df.class_ce("http://ex.org/A");
    let b = df.class_ce("http://ex.org/B");
    let p = df.obj_prop("http://ex.org/p");
    let mut ont = df.build_ontology(vec![
        df.declaration_axiom(Entity::Class(df.iri("http://ex.org/A"))),
        df.declaration_axiom(Entity::Class(df.iri("http://ex.org/B"))),
        df.declaration_axiom(Entity::ObjectProperty(df.iri("http://ex.org/p"))),
        df.sub_class_of(a, df.some_values_from(p, b)),
        // union axiom → blank-node object (list) on the write side
        df.equivalent_classes(vec![
            df.class_ce("http://ex.org/C"),
            df.union_of(vec![
                df.class_ce("http://ex.org/C1"),
                df.class_ce("http://ex.org/C2"),
            ]),
        ]),
        df.class_assertion(
            df.class_ce("http://ex.org/A"),
            Individual::Anonymous(AnonymousIndividual { id: "b7".into() }),
        ),
    ]);
    df.auto_declare(&mut ont);

    let xml = save_to_string(&ont, OntologyFormat::RdfXml).expect("serialize");
    assert!(
        xml.contains("rdf:nodeID="),
        "blank nodes must be written as rdf:nodeID:\n{xml}"
    );
    assert!(
        !xml.contains("rdf:about=\"#"),
        "blank nodes must not be written as rdf:about=\"#…\":\n{xml}"
    );
    let back = parse_str(&xml, OntologyFormat::RdfXml).expect("re-parse");
    let before = content_keys(&ont);
    let after = content_keys(&back);
    let missing: Vec<&String> = before.difference(&after).collect();
    let extra: Vec<&String> = after.difference(&before).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "RDF/XML round-trip is not an identity\nmissing ({missing:?})\nextra ({extra:?})"
    );
}

/// A non-RDF XML document must be a loud parse error — never an empty,
/// consistent ontology (verified garbage-fixture defect in the W3C
/// baseline).
#[test]
fn rdfxml_garbage_xml_is_an_error_not_an_empty_ontology() {
    let result = parse_str(
        "<html><body><p>not rdf at all</p></body></html>",
        OntologyFormat::RdfXml,
    );
    assert!(
        result.is_err(),
        "non-RDF XML must not parse to an empty ontology, got {:?}",
        result.map(|o| o.axioms().len())
    );
}
