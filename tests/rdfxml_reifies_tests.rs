//! RDF 1.2 `rdf:reifies` in RDF/XML — the W3C *RDF 1.2 XML Syntax* § 2.19
//! `rdf:parseType="Triple"` mapping (parser + writer round trip).
//!
//! `extract_rdf_reifies` used to be a regex placeholder that fabricated a
//! `_:s _:p _:o` triple. The real mapping now decodes the single triple
//! encoded inside `rdf:reifies rdf:parseType="Triple"` into
//! `reifier rdf:reifies <<s p o>>` on the ontology's RDF graph, and the
//! serializer writes the same shape back (oxrdfio's triple-term support is
//! gated behind its `rdf-12` feature, which this workspace keeps off).

use oxidowl::ontology::{Ontology, OntologyFormat};
use oxidowl::parsers::{OntologySerializer, RdfXmlParser, RdfXmlSerializer, parse_str};
use oxidowl::semantics::{RdfTerm, Triple};

const RDF_REIFIES: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#reifies";

fn parse(content: &str) -> Ontology {
    parse_str(content, OntologyFormat::RdfXml)
        .unwrap_or_else(|e| panic!("parse failed: {e}\n---\n{content}"))
}

/// Every `… rdf:reifies <<s p o>>` triple of the graph as `(reifier, triple)`,
/// sorted by reifier so two parses can be compared regardless of iteration
/// order.
fn reifying_triples(ontology: &Ontology) -> Vec<(RdfTerm, Box<Triple>)> {
    let Some(graph) = &ontology.rdf_graph else {
        return Vec::new();
    };
    let mut out: Vec<(RdfTerm, Box<Triple>)> = graph
        .triples()
        .iter()
        .filter(|t| matches!(&t.predicate, RdfTerm::Iri(u) if u.as_str() == RDF_REIFIES))
        .filter_map(|t| match &t.object {
            RdfTerm::TripleTerm(term) => Some((t.subject.clone(), term.clone())),
            _ => None,
        })
        .collect();
    out.sort_by_key(|(reifier, _)| format!("{reifier:?}"));
    out
}

fn iri(s: &str) -> RdfTerm {
    RdfTerm::Iri(url::Url::parse(s).expect("static IRI"))
}

fn triple(s: RdfTerm, p: RdfTerm, o: RdfTerm) -> Box<Triple> {
    Box::new(Triple {
        subject: s,
        predicate: p,
        object: o,
    })
}

fn literal(value: &str, language: Option<&str>, datatype: Option<&str>) -> RdfTerm {
    RdfTerm::Literal {
        value: value.to_string(),
        datatype: datatype.map(|dt| url::Url::parse(dt).expect("static datatype IRI")),
        language: language.map(str::to_string),
        direction: None,
    }
}

const FIXTURE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
         xmlns:ex="http://example.org/"
         xmlns:owl="http://www.w3.org/2002/07/owl#">
  <owl:Class rdf:about="http://example.org/#A"/>
  <rdf:Description rdf:about="http://example.org/statement1">
    <rdf:reifies rdf:parseType="Triple">
      <rdf:Description rdf:about="http://example.org/alice">
        <ex:name>Alice</ex:name>
      </rdf:Description>
    </rdf:reifies>
  </rdf:Description>
</rdf:RDF>
"#;

#[test]
fn parses_rdf12_reifies_parse_type_triple() {
    let ontology = parse(FIXTURE);

    // The OWL axiom next to the reification still parses normally.
    assert!(
        !ontology.axioms().is_empty(),
        "the owl:Class declaration must survive"
    );

    let expected = vec![(
        iri("http://example.org/statement1"),
        triple(
            iri("http://example.org/alice"),
            iri("http://example.org/name"),
            literal("Alice", None, None),
        ),
    )];
    assert_eq!(
        reifying_triples(&ontology),
        expected,
        "the reifying triple must carry the REAL s/p/o — no placeholder"
    );
}

#[test]
fn parses_blank_reifier_blank_subject_and_iri_object() {
    let content = r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
         xmlns:ex="http://example.org/">
  <rdf:Description rdf:nodeID="reif1">
    <rdf:reifies rdf:parseType="Triple">
      <rdf:Description rdf:nodeID="s1">
        <ex:p rdf:resource="http://example.org/o"/>
      </rdf:Description>
    </rdf:reifies>
  </rdf:Description>
</rdf:RDF>
"#;
    let ontology = parse(content);
    let expected = vec![(
        RdfTerm::BlankNode("_:reif1".to_string()),
        triple(
            RdfTerm::BlankNode("_:s1".to_string()),
            iri("http://example.org/p"),
            iri("http://example.org/o"),
        ),
    )];
    assert_eq!(reifying_triples(&ontology), expected);
}

#[test]
fn parses_typed_and_language_literals_inside_triple_terms() {
    let content = r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
         xmlns:ex="http://example.org/">
  <rdf:Description rdf:about="http://example.org/r1">
    <rdf:reifies rdf:parseType="Triple">
      <rdf:Description rdf:about="http://example.org/s1">
        <ex:typed rdf:datatype="http://www.w3.org/2001/XMLSchema#int">42</ex:typed>
      </rdf:Description>
    </rdf:reifies>
  </rdf:Description>
  <rdf:Description rdf:about="http://example.org/r2">
    <rdf:reifies rdf:parseType="Triple">
      <rdf:Description rdf:about="http://example.org/s2">
        <ex:tagged xml:lang="fr">bonjour</ex:tagged>
      </rdf:Description>
    </rdf:reifies>
  </rdf:Description>
</rdf:RDF>
"#;
    let ontology = parse(content);
    let triples = reifying_triples(&ontology);
    assert_eq!(triples.len(), 2, "triples: {triples:#?}");
    assert!(
        triples
            .iter()
            .any(|(_, t)| t.object
                == literal("42", None, Some("http://www.w3.org/2001/XMLSchema#int"))),
        "typed literal missing: {triples:#?}"
    );
    assert!(
        triples
            .iter()
            .any(|(_, t)| t.object == literal("bonjour", Some("fr"), None)),
        "language literal missing: {triples:#?}"
    );
}

#[test]
fn round_trip_through_rdfxml_serializer_is_lossless() {
    let first = parse(FIXTURE);
    let before = reifying_triples(&first);
    assert_eq!(before.len(), 1, "fixture must yield one reifying triple");

    let serialized = RdfXmlSerializer::new()
        .serialize(&first)
        .expect("RDF/XML serialize must succeed");
    assert!(
        serialized.contains(r#"rdf:reifies rdf:parseType="Triple""#),
        "serializer must emit the § 2.19 shape:\n{serialized}"
    );

    let second = parse(&serialized);
    let after = reifying_triples(&second);
    assert_eq!(
        before, after,
        "reifying triple must survive parse → serialize → parse\n--- serialized ---\n{serialized}"
    );
    assert_eq!(
        first.axioms().len(),
        second.axioms().len(),
        "ordinary OWL axioms must survive too"
    );
}

#[test]
fn malformed_reifies_forms_fail_loudly_instead_of_dropping() {
    // Pre-candidate `rdf:reifies rdf:resource="…"` shape: not RDF 1.2.
    let resource_form = r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
  <rdf:Description rdf:about="http://example.org/r">
    <rdf:reifies rdf:resource="http://example.org/t"/>
  </rdf:Description>
</rdf:RDF>
"#;
    let err = parse_str(resource_form, OntologyFormat::RdfXml)
        .expect_err("an unsupported rdf:reifies form must be a loud error");
    assert!(
        err.to_string().contains("rdf:reifies"),
        "error must name rdf:reifies, got: {err}"
    );

    // A triple term must encode exactly ONE triple.
    let two_triples = r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
         xmlns:ex="http://example.org/">
  <rdf:Description rdf:about="http://example.org/r">
    <rdf:reifies rdf:parseType="Triple">
      <rdf:Description rdf:about="http://example.org/s">
        <ex:p rdf:resource="http://example.org/o1"/>
        <ex:q rdf:resource="http://example.org/o2"/>
      </rdf:Description>
    </rdf:reifies>
  </rdf:Description>
</rdf:RDF>
"#;
    let err = parse_str(two_triples, OntologyFormat::RdfXml)
        .expect_err("two triples inside rdf:parseType=\"Triple\" must be rejected");
    assert!(
        err.to_string().contains("exactly one triple"),
        "error must say what is wrong, got: {err}"
    );
}

#[test]
fn strict_rdf11_mode_still_rejects_rdf_reifies() {
    let config = oxidowl::parsers::rdf_xml::RdfXmlParserConfig {
        strict_rdf11_mode: true,
        ..Default::default()
    };
    let err = RdfXmlParser::with_config(config)
        .parse_string(FIXTURE)
        .expect_err("strict RDF 1.1 must reject rdf:reifies");
    assert!(err.to_string().contains("strict RDF 1.1"), "got: {err}");
}
