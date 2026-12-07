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

/// W3C `WebOnt-Nothing-001` (InconsistencyTest): the payload is only
/// `<owl:Ontology/>` + `<owl:Nothing/>`, i.e. `_:b rdf:type owl:Nothing` —
/// a REAL class-membership assertion (an individual exists in the bottom
/// class). The blanket "well-known vocabulary" skip in
/// `rdf_to_owl::process_term_triple` swallowed it: the ontology parsed to
/// **0 axioms** and the expected inconsistency was missed.
#[test]
fn rdfxml_bare_owl_nothing_blank_type_is_class_assertion() {
    let doc = r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
         xmlns:owl="http://www.w3.org/2002/07/owl#"
         xml:base="http://www.w3.org/2002/03owlt/Nothing/inconsistent001">
  <owl:Ontology/>
  <owl:Nothing/>
</rdf:RDF>"#;
    let ont = parse_str(doc, OntologyFormat::RdfXml).expect("parse");
    let assertion = ont.axioms().iter().find(|a| {
        matches!(a, Axiom::ClassAssertion(ca)
            if matches!(&ca.class, ClassExpression::Class(c)
                if c.iri.as_str() == "http://www.w3.org/2002/07/owl#Nothing")
                && matches!(ca.individual, Individual::Anonymous(_)))
    });
    assert!(
        assertion.is_some(),
        "bare <owl:Nothing/> must assert an individual in owl:Nothing (got {} axioms: {:?})",
        ont.axioms().len(),
        ont.axioms()
    );
    // The `<owl:Ontology/>` marker stays structural — it must not mint a
    // ClassAssertion of its own.
    assert!(
        !ont.axioms()
            .iter()
            .any(|a| matches!(a, Axiom::ClassAssertion(ca)
            if matches!(&ca.class, ClassExpression::Class(c)
                if c.iri.as_str() == "http://www.w3.org/2002/07/owl#Ontology"))),
        "owl:Ontology marker must stay structural"
    );
}

/// Same path, positive built-in class: `_:b rdf:type owl:Thing` is also a
/// real (trivial) membership assertion and must not be dropped.
#[test]
fn rdfxml_bare_owl_thing_blank_type_is_class_assertion() {
    let doc = r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
         xmlns:owl="http://www.w3.org/2002/07/owl#">
  <owl:Thing/>
</rdf:RDF>"#;
    let ont = parse_str(doc, OntologyFormat::RdfXml).expect("parse");
    assert!(
        ont.axioms()
            .iter()
            .any(|a| matches!(a, Axiom::ClassAssertion(ca)
            if matches!(&ca.class, ClassExpression::Class(c)
                if c.iri.as_str() == "http://www.w3.org/2002/07/owl#Thing"))),
        "bare <owl:Thing/> must assert membership, got {:?}",
        ont.axioms()
    );
}

/// The narrowed structural-marker skip must keep working: pattern nodes
/// (`owl:Restriction` …) and blank-node *declaration* kinds never become
/// ClassAssertions.
#[test]
fn rdfxml_structural_blank_type_markers_still_not_asserted() {
    let doc = r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
         xmlns:owl="http://www.w3.org/2002/07/owl#"
         xmlns:rdfs="http://www.w3.org/2000/01/rdf-schema#">
  <owl:Restriction>
    <owl:onProperty rdf:resource="http://example.org/p"/>
    <owl:someValuesFrom rdf:resource="http://example.org/C"/>
  </owl:Restriction>
  <owl:Class rdf:nodeID="cls"/>
  <owl:ObjectProperty rdf:nodeID="op"/>
  <rdfs:Datatype rdf:nodeID="dt"/>
</rdf:RDF>"#;
    let ont = parse_str(doc, OntologyFormat::RdfXml).expect("parse");
    let garbage: Vec<_> = ont
        .axioms()
        .iter()
        .filter(|a| matches!(a, Axiom::ClassAssertion(_)))
        .collect();
    assert!(
        garbage.is_empty(),
        "structural markers must never become ClassAssertions: {garbage:?}"
    );
}

/// Gap 1: `owl:imports` on the *ontology subject* must be recorded in the
/// structured `imports` field — `core::ontology_has_imports` gates the
/// whole import-closure resolution on it (or on an `owl:imports`
/// annotation), and the RDF path used to no-op the statement entirely, so
/// an RDF ontology never got its imports resolved.
#[test]
fn rdfxml_owl_imports_on_ontology_subject_is_recorded() {
    let dir = tempfile::tempdir().expect("tempdir");
    // Imported support ontology: A(a) plus A ⊑ owl:Nothing → contradiction.
    let support = dir.path().join("support.rdf");
    std::fs::write(
        &support,
        r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
         xmlns:owl="http://www.w3.org/2002/07/owl#"
         xmlns:rdfs="http://www.w3.org/2000/01/rdf-schema#">
  <owl:Ontology rdf:about="http://example.org/support"/>
  <owl:Class rdf:about="http://example.org/A"/>
  <rdf:Description rdf:about="http://example.org/A">
    <rdfs:subClassOf rdf:resource="http://www.w3.org/2002/07/owl#Nothing"/>
  </rdf:Description>
  <rdf:Description rdf:about="http://example.org/a">
    <rdf:type rdf:resource="http://example.org/A"/>
  </rdf:Description>
</rdf:RDF>"#,
    )
    .expect("support write");
    let support_uri = format!("file://{}", support.display());

    let root = dir.path().join("root.rdf");
    let root_text = format!(
        r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
         xmlns:owl="http://www.w3.org/2002/07/owl#">
  <owl:Ontology rdf:about="http://example.org/root">
    <owl:imports rdf:resource="{support_uri}"/>
  </owl:Ontology>
</rdf:RDF>"#
    );
    std::fs::write(&root, &root_text).expect("root write");

    // (a) Direct parse: the import must be recorded (RED before the fix:
    //     `imports` stayed empty because the arm was a no-op).
    let parsed = parse_str(&root_text, OntologyFormat::RdfXml).expect("parse root");
    assert_eq!(
        parsed.imports.len(),
        1,
        "owl:imports on the ontology subject must be recorded, got {:?} (annotations: {:?})",
        parsed.imports,
        parsed.annotations
    );
    assert_eq!(
        parsed.imports[0].imported_ontology_iri,
        oxidowl::ontology::IRI::new(&support_uri)
    );

    // (b) End-to-end: the imports closure must load, and the contradictory
    //     imported axioms must make the root ontology inconsistent.
    let mut r = oxidowl::core::reasoner::Reasoner::new(oxidowl::config::ReasonerConfig::default())
        .expect("reasoner");
    r.load_ontology_from_file(&root, OntologyFormat::RdfXml)
        .expect("load root with imports");
    assert!(
        !r.is_consistent().expect("consistency check"),
        "the contradictory imported ontology must make the root inconsistent"
    );
}

/// Gap 2: XML comments are semantically void — `<http://…>` (or any
/// markup) inside `<!-- … -->` must not reach the tag balancer. The byte-exact
/// W3C `support011-A.rdf` carries a copyright header with
/// `<http://www.w3.org/…>` and used to fail with
/// `XML parsing error: Unclosed XML tags detected`.
#[test]
fn rdfxml_parses_angle_bracket_content_inside_comments() {
    let with_comment = r##"<!--
  Copyright (…). Please see the full Copyright clause at
  <http://www.w3.org/Consortium/Legal/copyright-software.html>
  and a link <a href="#imports-001">imports-001</a>.
-->
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
         xmlns:owl="http://www.w3.org/2002/07/owl#"
         xmlns:rdfs="http://www.w3.org/2000/01/rdf-schema#">
  <owl:Ontology rdf:about="http://example.org/commented"/>
  <owl:Class rdf:about="http://example.org/A">
    <rdfs:subClassOf rdf:resource="http://example.org/B"/>
  </owl:Class>
</rdf:RDF>"##;
    let stripped = with_comment.split("<!--").next().unwrap().to_string()
        + &with_comment.split("-->").last().unwrap_or("");

    let parsed = parse_str(with_comment, OntologyFormat::RdfXml)
        .expect("a comment containing <…> must not break RDF/XML parsing");
    let reference = parse_str(&stripped, OntologyFormat::RdfXml).expect("comment-free twin parses");
    let a: BTreeSet<String> = parsed.axioms().iter().map(Axiom::content_key).collect();
    let b: BTreeSet<String> = reference.axioms().iter().map(Axiom::content_key).collect();
    assert_eq!(a, b, "comments must not change the axiom set");
}

/// The byte-exact vendored W3C import target parses (copyright header with
/// `<http://…>` included) and carries its `Man ⊑ Mortal` axiom.
#[test]
fn vendored_w3c_support011_a_parses_verbatim() {
    let path = std::path::Path::new("tests/fixtures/owl2-w3c/imports/support011-A.rdf");
    let content = std::fs::read_to_string(path)
        .expect("vendored support011-A.rdf present (sha256-pinned fixture)");
    assert!(
        content.contains("<http://www.w3.org/Consortium/Legal/copyright-software.html>"),
        "fixture must keep the byte-exact comment header this test guards"
    );
    let ont = parse_str(&content, OntologyFormat::RdfXml)
        .expect("byte-exact support011-A.rdf must parse (comment with <…> inside)");
    assert!(
        ont.axioms()
            .iter()
            .any(|a| matches!(a, Axiom::SubClassOf(sc)
            if sc.subclass.to_string().contains("Man")
                && sc.superclass.to_string().contains("Mortal"))),
        "Man ⊑ Mortal missing from parsed support011-A: {:?}",
        ont.axioms()
    );
}

fn reasoner_for(ont: Ontology) -> oxidowl::core::reasoner::Reasoner {
    let mut r = oxidowl::core::reasoner::Reasoner::new(oxidowl::config::ReasonerConfig::default())
        .expect("reasoner");
    r.load_ontology(ont).expect("load ontology");
    r
}

/// Soundness: `sameAs(i,j)` + `AllDifferent(i,j)` must be INCONSISTENT —
/// the `owl:AllDifferent`/`owl:distinctMembers` axiom used to be dropped by
/// the RDF mapper, so the clash was invisible (HermiT: inconsistent).
/// Positive control: `AllDifferent` alone stays consistent.
#[test]
fn rdfxml_alldifferent_with_sameas_is_inconsistent() {
    let doc = |with_same_as: bool| {
        format!(
            r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
         xmlns:owl="http://www.w3.org/2002/07/owl#">
  <owl:Ontology rdf:about="http://example.org/alldiff"/>
  <owl:NamedIndividual rdf:about="http://example.org/i"/>
  <owl:NamedIndividual rdf:about="http://example.org/j"/>
  {same_as}
  <owl:AllDifferent>
    <owl:distinctMembers rdf:parseType="Collection">
      <rdf:Description rdf:about="http://example.org/i"/>
      <rdf:Description rdf:about="http://example.org/j"/>
    </owl:distinctMembers>
  </owl:AllDifferent>
</rdf:RDF>"#,
            same_as = if with_same_as {
                r#"<rdf:Description rdf:about="http://example.org/i">
     <owl:sameAs rdf:resource="http://example.org/j"/>
   </rdf:Description>"#
            } else {
                ""
            }
        )
    };

    // Parse level: the DifferentIndividuals axiom must exist (RED before fix).
    let parsed = parse_str(&doc(true), OntologyFormat::RdfXml).expect("parse");
    assert!(
        parsed
            .axioms()
            .iter()
            .any(|a| matches!(a, Axiom::DifferentIndividuals(d) if d.individuals.len() == 2)),
        "AllDifferent must map to DifferentIndividuals, got {:?}",
        parsed.axioms()
    );

    // Soundness: sameAs + AllDifferent → inconsistent.
    let mut r = reasoner_for(parsed);
    assert!(
        !r.is_consistent().expect("consistency check"),
        "sameAs(i,j) + AllDifferent(i,j) must be inconsistent"
    );

    // Positive control: AllDifferent without sameAs → consistent.
    let control = parse_str(&doc(false), OntologyFormat::RdfXml).expect("parse");
    let mut r2 = reasoner_for(control);
    assert!(
        r2.is_consistent().expect("consistency check"),
        "AllDifferent alone must stay consistent"
    );
}

/// rdf:Seq container form (`rdf:_1`, `rdf:_2`, …) with 3 members parses into
/// one 3-member DifferentIndividuals axiom (end-to-end through the RDF/XML
/// reader).
#[test]
fn rdfxml_alldifferent_seq_container_three_members() {
    let doc = r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
         xmlns:owl="http://www.w3.org/2002/07/owl#">
  <owl:AllDifferent>
    <owl:distinctMembers>
      <rdf:Seq>
        <rdf:_1 rdf:resource="http://example.org/a"/>
        <rdf:_2 rdf:resource="http://example.org/b"/>
        <rdf:_3 rdf:resource="http://example.org/c"/>
      </rdf:Seq>
    </owl:distinctMembers>
  </owl:AllDifferent>
</rdf:RDF>"#;
    let ont = parse_str(doc, OntologyFormat::RdfXml).expect("parse");
    let di: Vec<_> = ont
        .axioms()
        .iter()
        .filter(|a| matches!(a, Axiom::DifferentIndividuals(_)))
        .collect();
    assert_eq!(di.len(), 1, "one DifferentIndividuals, got {di:?}");
    if let Axiom::DifferentIndividuals(d) = di[0] {
        assert_eq!(
            d.individuals.len(),
            3,
            "three Seq members, got {:?}",
            d.individuals
        );
    }
}
