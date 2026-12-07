//! F36: extensionless input files must be format-detected from their content.
//!
//! `parse_file_auto` used to route a file without an extension through
//! `format_from_extension("")` → `unwrap_or(OwlXml)`, so an extensionless
//! Functional/Turtle/RDF/XML document was parsed as OWL/XML (and failed or
//! yielded nothing). Every extensionless document must now take the same
//! content-sniffing path as the ambiguous `.owl`/`.xml`/`.txt` family.

use oxidowl::ontology::OntologyFormat;
use oxidowl::parsers::{parse_file_auto, parse_str};
use tempfile::NamedTempFile;

/// Compare axiom lists ignoring the monotonic axiom `id` counter (which is
/// allocated per-`Ontology` and therefore differs between two parses of the
/// same document).
fn structural(axioms: &[oxidowl::ontology::Axiom]) -> String {
    regex::Regex::new(r"id: \d+")
        .expect("static regex")
        .replace_all(&format!("{axioms:#?}"), "id: _")
        .into_owned()
}

/// Write `content` to a temp file with NO extension and parse it through
/// `parse_file_auto`; also parse it through the known-good direct path so the
/// two can be compared structurally.
fn sniffed_matches_direct(content: &str, direct_format: OntologyFormat, label: &str) {
    let probe = NamedTempFile::new().expect("temp file");
    assert!(
        probe.path().extension().is_none(),
        "{label}: probe must be extensionless"
    );
    std::fs::write(probe.path(), content).expect("write probe");

    let direct = parse_str(content, direct_format)
        .unwrap_or_else(|e| panic!("{label}: direct {direct_format:?} parse failed: {e}"));
    let sniffed = parse_file_auto(probe.path())
        .unwrap_or_else(|e| panic!("{label}: extensionless sniff failed: {e}"));

    let direct_axioms = direct.axioms();
    let sniffed_axioms = sniffed.axioms();
    assert!(
        !direct_axioms.is_empty(),
        "{label}: the fixture itself must produce at least one axiom"
    );
    assert_eq!(
        sniffed_axioms.len(),
        direct_axioms.len(),
        "{label}: extensionless file parsed as the wrong format \
         (axiom count {} vs {} for {:?})",
        sniffed_axioms.len(),
        direct_axioms.len(),
        direct_format
    );
    assert_eq!(
        structural(sniffed_axioms),
        structural(direct_axioms),
        "{label}: extensionless parse diverges from the direct {direct_format:?} parse"
    );
}

const FUNCTIONAL: &str = r#"Prefix(:=<http://example.org/#>)
Ontology(<http://example.org/onto>
  Declaration(Class(:A))
  Declaration(Class(:B))
  SubClassOf(:A :B)
)
"#;

const TURTLE: &str = r#"@prefix ex: <http://example.org#> .
@prefix owl: <http://www.w3.org/2002/07/owl#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
ex:A a owl:Class .
ex:B a owl:Class .
ex:A rdfs:subClassOf ex:B .
"#;

const RDF_XML: &str = r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
         xmlns:owl="http://www.w3.org/2002/07/owl#"
         xmlns:rdfs="http://www.w3.org/2000/01/rdf-schema#">
  <owl:Class rdf:about="http://example.org#A"/>
  <owl:Class rdf:about="http://example.org#B"/>
  <owl:Class rdf:about="http://example.org#C">
    <rdfs:subClassOf rdf:resource="http://example.org#B"/>
  </owl:Class>
</rdf:RDF>
"#;

const OWL_XML: &str = r#"<?xml version="1.0"?>
<Ontology xmlns="http://www.w3.org/2002/07/owl#"
     ontologyIRI="http://example.org/onto">
    <Prefix name="" IRI="http://example.org#"/>
    <Declaration>
        <Class IRI="http://example.org#A"/>
    </Declaration>
    <Declaration>
        <Class IRI="http://example.org#B"/>
    </Declaration>
</Ontology>
"#;

#[test]
fn extensionless_functional_is_content_detected() {
    sniffed_matches_direct(FUNCTIONAL, OntologyFormat::Functional, "functional");
}

#[test]
fn extensionless_turtle_is_content_detected() {
    sniffed_matches_direct(TURTLE, OntologyFormat::Turtle, "turtle");
}

#[test]
fn extensionless_rdfxml_is_content_detected() {
    sniffed_matches_direct(RDF_XML, OntologyFormat::RdfXml, "rdf/xml");
}

#[test]
fn extensionless_owlxml_still_parses() {
    // The content sniff must keep routing OWL/XML documents to OWL/XML —
    // the fix must not regress the format the old fallback happened to pick.
    sniffed_matches_direct(OWL_XML, OntologyFormat::OwlXml, "owl/xml");
}
