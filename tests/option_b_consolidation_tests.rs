//! Option B consolidation: one Turtle grammar front-end, mapper-owned OWL
//! semantics, loud errors everywhere. No scanner, no whole-document fallback.

use std::fs;
use std::path::PathBuf;
use std::time::Instant;

use oxidowl::ontology::OntologyFormat;
use oxidowl::parsers::{SyntaxValidator, parse_str, parse_turtle};
use oxidowl::{Reasoner, ReasonerConfig};

const OWL: &str = "http://www.w3.org/2002/07/owl#";
const P: &str = "@prefix : <http://example.org/> .\n\
                 @prefix owl: <http://www.w3.org/2002/07/owl#> .\n\
                 @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n\
                 @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n\
                 @prefix exowl: <http://www.w3.org/2002/07/owl#> .\n";

fn consistent(ontology: oxidowl::ontology::Ontology) -> bool {
    let mut r = Reasoner::new(ReasonerConfig::default()).expect("reasoner");
    r.load_ontology(ontology).expect("load");
    r.is_consistent().expect("verdict")
}

// ── DoS regression: the removed quadratic quote-run path ────────────────

#[test]
fn one_megabyte_quote_runs_fail_fast() {
    for run in ["\"".repeat(1024 * 1024), "'''".repeat(1024 * 1024)] {
        let doc = format!("{P}:s :p {run}\n");
        let started = Instant::now();
        let result = parse_turtle(&doc);
        let elapsed = started.elapsed();
        assert!(result.is_err(), "1 MB quote run must be rejected");
        // Debug builds are slower; the release gate measures < 2 s via CLI.
        let bound = if cfg!(debug_assertions) { 30.0 } else { 2.0 };
        assert!(
            elapsed.as_secs_f64() < bound,
            "quote run took {elapsed:?} (bound {bound}s)"
        );
    }
}

// ── oxttl owns the four checks the text validator used to approximate ───

#[test]
fn grammar_level_invalid_inputs_fail_loudly() {
    for doc in [
        "@prefix : <http://example.org/> .\n:s :p <http://example.org/ obj> .\n".to_string(),
        "@prefix : http://example.org/ .\n:s :p :o .\n".to_string(),
        format!("{P}:s owl:imports .\n"),
        format!("{P}:s :p _b0 .\n"),
        format!("{P}:s :p :.bad .\n"),
    ] {
        assert!(parse_turtle(&doc).is_err(), "must fail loudly: {doc}");
    }
    assert!(
        SyntaxValidator::lenient()
            .validate_turtle("@prefix : http://example.org/ .")
            .is_ok()
    );
}

// ── mapper-owned hasSelf ────────────────────────────────────────────────

#[test]
fn has_self_language_tagged_literal_rejected_by_mapper() {
    let err = parse_turtle(&format!("{P}:s owl:hasSelf \"true\"@en ."))
        .expect_err("language-tagged hasSelf must be rejected");
    assert!(err.to_string().contains("hasSelf"), "wrong error: {err}");
    let ontology = parse_turtle(&format!(
        "{P}:C rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; owl:hasSelf \"true\"^^xsd:boolean ] ."
    ))
    .unwrap_or_else(|e| panic!("typed boolean must parse: {e}"));
    assert!(!ontology.axioms().is_empty());

    let rdfxml = r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
 xmlns:owl="http://www.w3.org/2002/07/owl#" xmlns:rdfs="http://www.w3.org/2000/01/rdf-schema#">
 <owl:Class rdf:about="http://example.org/C"><rdfs:subClassOf><owl:Restriction>
  <owl:onProperty rdf:resource="http://example.org/p"/>
  <owl:hasSelf xml:lang="en">true</owl:hasSelf>
 </owl:Restriction></rdfs:subClassOf></owl:Class></rdf:RDF>"#;
    assert!(
        parse_str(rdfxml, OntologyFormat::RdfXml).is_err(),
        "RDF/XML language-tagged hasSelf must be rejected"
    );
}

// ── cardinality: all spellings, both syntaxes ──────────────────────────

fn turtle_card(pred: &str, value: &str) -> String {
    format!(
        "{P}:C rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; {pred} {value} ] .\n\
         :a a :C ; :p :b .\n"
    )
}

fn rdfxml_card(pred_qname: &str, value: &str) -> String {
    format!(
        r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
         xmlns:owl="{OWL}" xmlns:rdfs="http://www.w3.org/2000/01/rdf-schema#"
         xmlns:ex="http://example.org/" xmlns:exowl="{OWL}">
 <owl:Class rdf:about="http://example.org/C">
  <rdfs:subClassOf><owl:Restriction>
   <owl:onProperty rdf:resource="http://example.org/p"/>
   <{pred_qname}>{value}</{pred_qname}>
  </owl:Restriction></rdfs:subClassOf>
 </owl:Class>
 <owl:NamedIndividual rdf:about="http://example.org/a">
  <rdf:type rdf:resource="http://example.org/C"/>
  <ex:p rdf:resource="http://example.org/b"/>
 </owl:NamedIndividual>
</rdf:RDF>"#
    )
}

#[test]
fn cardinality_non_numeric_is_loud_in_turtle_and_rdf_xml() {
    for pred in [
        "owl:cardinality",
        "<http://www.w3.org/2002/07/owl#cardinality>",
        "exowl:cardinality",
    ] {
        let doc = turtle_card(pred, "\"two\"");
        let err = parse_turtle(&doc).expect_err("non-numeric Turtle cardinality must be loud");
        assert!(err.to_string().contains("non-negative integer"), "{err}");
    }
    // RDF/XML predicates are QNames: the full-IRI form is expressed by an
    // alias prefix bound to the OWL namespace (`exowl:`).
    for pred in ["owl:cardinality", "exowl:cardinality"] {
        let doc = rdfxml_card(pred, "two");
        let err = parse_str(&doc, OntologyFormat::RdfXml)
            .expect_err("non-numeric RDF/XML cardinality must be loud");
        assert!(err.to_string().contains("non-negative integer"), "{err}");
    }
    let doc = format!("{P}:s owl:hasSelf \"true\"@en .");
    assert!(parse_turtle(&doc).is_err());
}

#[test]
fn numeric_cardinality_controls_are_inconsistent_in_both_syntaxes() {
    for value in ["0", "\"0\""] {
        let ontology = parse_turtle(&turtle_card("owl:cardinality", value))
            .unwrap_or_else(|e| panic!("Turtle {value}: {e}"));
        assert!(!consistent(ontology), "Turtle {value}: expected false");
    }
    for value in ["0", "0"] {
        let doc = rdfxml_card("owl:cardinality", value);
        let ontology = parse_str(&doc, OntologyFormat::RdfXml)
            .unwrap_or_else(|e| panic!("RDF/XML {value}: {e}"));
        assert!(!consistent(ontology), "RDF/XML {value}: expected false");
    }
}

// ── the originally reported document ───────────────────────────────────

#[test]
fn reported_microservices_document_still_parses() {
    // Vendored regression input: resolve it from the manifest directory so the
    // test is independent of the current working directory and of any
    // developer-local `semantic-objects` checkout (provenance and licence in
    // `tests/fixtures/reported/README.md`).
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/reported/microServices.ttl");
    let doc = fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("read vendored reported fixture {}: {e}", path.display()));
    assert!(
        doc.contains("<http://www.smolang.org/ramses/>"),
        "vendored fixture is not the reported RAMSES document"
    );
    let ontology = parse_turtle(&doc).unwrap_or_else(|e| panic!("reported file must parse: {e}"));
    assert!(!ontology.axioms().is_empty());
}
