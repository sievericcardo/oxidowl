//! Final round: two code fixes with red-before tests.

use oxidowl::parsers::parse_turtle;
use oxidowl::{Reasoner, ReasonerConfig};

const P: &str = "@prefix : <http://example.org/> .\n\
                 @prefix owl: <http://www.w3.org/2002/07/owl#> .\n\
                 @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n";

fn restriction(on_class: &str) -> String {
    format!(
        "{P}:C rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; \
         owl:qualifiedCardinality 0 ; owl:onClass {on_class} ] .\n\
         :a a :C ; :p :b .\n"
    )
}

fn consistent(doc: &str) -> oxidowl::Result<(usize, bool)> {
    let ontology = parse_turtle(doc)?;
    let axioms = ontology.axioms().len();
    let mut r = Reasoner::new(ReasonerConfig::default())?;
    r.load_ontology(ontology)?;
    Ok((axioms, r.is_consistent()?))
}

#[test]
fn bad_on_class_literal_is_loud_instead_of_dropping_restriction() {
    let doc = restriction("\"bad\"");
    let err = parse_turtle(&doc).expect_err("a literal owl:onClass must not silently drop it");
    let msg = err.to_string();
    assert!(
        msg.contains("onClass") && msg.len() < 300,
        "wrong (or unbounded) error: {msg}"
    );
    let (axioms, verdict) = consistent(&restriction("owl:Thing")).expect("valid control");
    assert_eq!(axioms, 3, "control axioms changed");
    assert!(!verdict, "control must be CONSISTENT false");
}

#[test]
fn bad_on_data_range_literal_is_loud() {
    let doc = format!(
        "{P}:C rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; \
         owl:cardinality 0 ; owl:onDataRange \"bad\" ] .\n"
    );
    let err = parse_turtle(&doc).expect_err("a literal owl:onDataRange must not be silent");
    assert!(err.to_string().contains("onDataRange"), "{}", err);
}

#[test]
fn bad_on_class_is_loud_through_rdf_xml_too() {
    let doc = r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
 xmlns:owl="http://www.w3.org/2002/07/owl#" xmlns:rdfs="http://www.w3.org/2000/01/rdf-schema#">
 <owl:Class rdf:about="http://example.org/C"><rdfs:subClassOf><owl:Restriction>
  <owl:onProperty rdf:resource="http://example.org/p"/>
  <owl:qualifiedCardinality rdf:datatype="http://www.w3.org/2001/XMLSchema#nonNegativeInteger">0</owl:qualifiedCardinality>
  <owl:onClass>bad</owl:onClass>
 </owl:Restriction></rdfs:subClassOf></owl:Class></rdf:RDF>"#;
    let err = oxidowl::parsers::parse_str(doc, oxidowl::ontology::OntologyFormat::RdfXml)
        .expect_err("RDF/XML literal onClass must be loud");
    assert!(err.to_string().contains("onClass"), "{err}");
}

#[test]
fn inverse_on_property_blank_node_maps_to_inverse_expression() {
    let doc = format!(
        "{P}:C rdfs:subClassOf [ a owl:Restriction ; \
         owl:onProperty [ owl:inverseOf :p ] ; owl:someValuesFrom owl:Thing ] .\n"
    );
    let ontology =
        parse_turtle(&doc).unwrap_or_else(|e| panic!("inverse onProperty must parse: {e}"));
    let restriction = ontology.axioms().iter().find_map(|ax| match ax {
        oxidowl::ontology::axioms::Axiom::SubClassOf(s) => match &s.superclass {
            oxidowl::ontology::ClassExpression::ObjectSomeValuesFrom { property, .. } => {
                Some(property)
            }
            _ => None,
        },
        _ => None,
    });
    let property = restriction.expect("restriction axiom missing");
    assert!(
        matches!(
            property,
            oxidowl::ontology::ObjectPropertyExpression::InverseObjectProperty(p)
                if p.iri.as_str() == "http://example.org/p"
        ),
        "expected ObjectInverseOf(p), got {property:?}"
    );
}

#[test]
fn inverse_on_property_blank_node_works_in_rdf_xml() {
    let doc = r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
 xmlns:owl="http://www.w3.org/2002/07/owl#" xmlns:rdfs="http://www.w3.org/2000/01/rdf-schema#"
 xmlns:ex="http://example.org/">
 <owl:Class rdf:about="http://example.org/C"><rdfs:subClassOf><owl:Restriction>
  <owl:onProperty><rdf:Description><owl:inverseOf rdf:resource="http://example.org/p"/></rdf:Description></owl:onProperty>
  <owl:someValuesFrom rdf:resource="http://www.w3.org/2002/07/owl#Thing"/>
 </owl:Restriction></rdfs:subClassOf></owl:Class></rdf:RDF>"#;
    let ontology = oxidowl::parsers::parse_str(doc, oxidowl::ontology::OntologyFormat::RdfXml)
        .unwrap_or_else(|e| panic!("RDF/XML inverse onProperty must parse: {e}"));
    let restriction = ontology.axioms().iter().find_map(|ax| match ax {
        oxidowl::ontology::axioms::Axiom::SubClassOf(s) => match &s.superclass {
            oxidowl::ontology::ClassExpression::ObjectSomeValuesFrom { property, .. } => {
                Some(property)
            }
            _ => None,
        },
        _ => None,
    });
    let property = restriction.expect("restriction axiom missing");
    assert!(
        matches!(
            property,
            oxidowl::ontology::ObjectPropertyExpression::InverseObjectProperty(p)
                if p.iri.as_str() == "http://example.org/p"
        ),
        "expected ObjectInverseOf(p), got {property:?}"
    );
}

#[test]
fn literal_on_property_is_still_rejected() {
    let doc = format!(
        "{P}:C rdfs:subClassOf [ a owl:Restriction ; owl:onProperty \"p\" ; owl:someValuesFrom owl:Thing ] .\n"
    );
    let err = parse_turtle(&doc).expect_err("literal onProperty must stay invalid");
    assert!(err.to_string().contains("onProperty"), "{err}");
}

#[test]
fn has_value_triple_term_is_a_graph_statement_not_an_axiom() {
    let doc = format!("{P}:s owl:hasValue <<( :a :b :c )>> .\n");
    let ontology = parse_turtle(&doc).unwrap_or_else(|e| panic!("graph statement must parse: {e}"));
    assert!(ontology.axioms().is_empty(), "no OWL axiom expected");
}

#[test]
fn rdf_xml_on_data_range_literal_is_rejected() {
    let doc = r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
 xmlns:owl="http://www.w3.org/2002/07/owl#" xmlns:rdfs="http://www.w3.org/2000/01/rdf-schema#">
 <owl:Class rdf:about="http://example.org/C"><rdfs:subClassOf><owl:Restriction>
  <owl:onProperty rdf:resource="http://example.org/p"/>
  <owl:cardinality>0</owl:cardinality>
  <owl:onDataRange>bad</owl:onDataRange>
 </owl:Restriction></rdfs:subClassOf></owl:Class></rdf:RDF>"#;
    let err = oxidowl::parsers::parse_str(doc, oxidowl::ontology::OntologyFormat::RdfXml)
        .expect_err("RDF/XML literal onDataRange must be rejected");
    assert!(err.to_string().contains("onDataRange"), "{err}");
}

#[test]
fn empty_on_data_range_blank_node_is_loud() {
    let bad = format!(
        "{P}:C rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; \
         owl:cardinality 0 ; owl:onDataRange [] ] .\n:a a :C ; :p \"x\" .\n"
    );
    let err = parse_turtle(&bad).expect_err("empty onDataRange must not drop the restriction");
    assert!(err.to_string().contains("onDataRange"), "{err}");

    let good = bad
        .replace("owl:onDataRange []", "owl:onDataRange xsd:integer")
        .replace(":p \"x\"", ":p \"1\"^^xsd:integer");
    let good = format!("@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n{good}");
    let ontology = parse_turtle(&good).unwrap_or_else(|e| panic!("xsd:integer control: {e}"));
    let mut r = oxidowl::Reasoner::new(oxidowl::ReasonerConfig::default()).unwrap();
    r.load_ontology(ontology).unwrap();
    assert!(!r.is_consistent().unwrap(), "numeric control must be false");
}

#[test]
fn empty_on_data_range_blank_node_is_loud_in_rdf_xml() {
    let doc = r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
 xmlns:owl="http://www.w3.org/2002/07/owl#" xmlns:rdfs="http://www.w3.org/2000/01/rdf-schema#">
 <owl:Class rdf:about="http://example.org/C"><rdfs:subClassOf><owl:Restriction>
  <owl:onProperty rdf:resource="http://example.org/p"/>
  <owl:cardinality>0</owl:cardinality>
  <owl:onDataRange><rdf:Description/></owl:onDataRange>
 </owl:Restriction></rdfs:subClassOf></owl:Class></rdf:RDF>"#;
    let err = oxidowl::parsers::parse_str(doc, oxidowl::ontology::OntologyFormat::RdfXml)
        .expect_err("empty onDataRange must be loud in RDF/XML");
    assert!(err.to_string().contains("onDataRange"), "{err}");
}

#[test]
fn quoted_triple_has_value_in_restriction_is_plain_error() {
    let doc = format!(
        "{P}:C rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; \
         owl:hasValue <<( :a :b :c )>> ] .\n"
    );
    let err = parse_turtle(&doc).expect_err("quoted triple individual must be rejected plainly");
    let msg = err.to_string();
    assert!(msg.len() < 300, "error is {} bytes", msg.len());
    assert!(
        !msg.contains("QuotedTriple(") && !msg.contains("Url {"),
        "internal debug dump leaked: {msg}"
    );
}

#[test]
fn bogus_ten_kilobyte_error_is_bounded_but_keeps_position() {
    let doc = format!("{P}:s :p {} .\n", "x".repeat(10_000));
    let err = parse_turtle(&doc).expect_err("bogus token must be rejected");
    let msg = err.to_string();
    assert!(msg.len() < 300, "error is {} bytes", msg.len());
    assert!(
        msg.contains("line 4 between columns 7 and 10007"),
        "line/column prefix lost: {msg}"
    );
}

// ── Review pass 8: bad inverse expressions and O(n·k) data-range check ──

fn inverse_restriction(property: &str, filler: &str) -> String {
    format!(
        "{P}:C rdfs:subClassOf [ a owl:Restriction ; owl:onProperty {property} ; {filler} ] .\n"
    )
}

#[test]
fn bad_inverse_on_property_blank_node_is_loud() {
    for (property, label) in [
        ("[ owl:inverseOf \"bad\" ]", "literal inverse"),
        ("[]", "empty blank node"),
    ] {
        let doc = inverse_restriction(property, "owl:someValuesFrom owl:Thing");
        let err = parse_turtle(&doc)
            .expect_err(&format!("{label} must not silently drop the restriction"));
        let msg = err.to_string();
        assert!(
            msg.contains("onProperty") || msg.contains("inverseOf"),
            "{label}: wrong error: {msg}"
        );
        assert!(msg.len() < 300, "{label}: unbounded error: {msg}");
    }
}

#[test]
fn bad_inverse_on_property_blank_node_is_loud_in_rdf_xml() {
    for inner in ["<owl:inverseOf>bad</owl:inverseOf>", ""] {
        let doc = format!(
            r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
 xmlns:owl="http://www.w3.org/2002/07/owl#" xmlns:rdfs="http://www.w3.org/2000/01/rdf-schema#" xmlns:ex="http://example.org/">
 <owl:Class rdf:about="http://example.org/C"><rdfs:subClassOf><owl:Restriction>
  <owl:onProperty><rdf:Description>{inner}</rdf:Description></owl:onProperty>
  <owl:someValuesFrom rdf:resource="http://www.w3.org/2002/07/owl#Thing"/>
 </owl:Restriction></rdfs:subClassOf></owl:Class>
 <owl:NamedIndividual rdf:about="http://example.org/a">
  <rdf:type rdf:resource="http://example.org/C"/>
  <ex:p rdf:datatype="http://www.w3.org/2001/XMLSchema#integer">1</ex:p>
 </owl:NamedIndividual></rdf:RDF>"#
        );
        let err = oxidowl::parsers::parse_str(&doc, oxidowl::ontology::OntologyFormat::RdfXml)
            .expect_err("bad inverse onProperty must be loud in RDF/XML");
        assert!(
            err.to_string().contains("onProperty") || err.to_string().contains("inverseOf"),
            "{}",
            err
        );
    }
}

#[test]
fn plain_literal_inverse_of_is_loud_not_a_bogus_axiom() {
    let doc = format!("{P}:x owl:inverseOf \"bad\" .\n");
    let err = parse_turtle(&doc).expect_err("literal inverseOf must not build an axiom");
    assert!(err.to_string().contains("inverseOf"), "wrong error: {err}");
}

#[test]
fn all_eight_inverse_restriction_variants_still_map() {
    let fillers = [
        "owl:cardinality 0",
        "owl:minCardinality 0",
        "owl:maxCardinality 0",
        "owl:qualifiedCardinality 0 ; owl:onClass owl:Thing",
        "owl:minQualifiedCardinality 0 ; owl:onClass owl:Thing",
        "owl:maxQualifiedCardinality 0 ; owl:onClass owl:Thing",
        "owl:someValuesFrom owl:Thing",
        "owl:allValuesFrom owl:Thing",
    ];
    for filler in fillers {
        let doc = inverse_restriction("[ owl:inverseOf :p ]", filler);
        let ontology = parse_turtle(&doc).unwrap_or_else(|e| panic!("{filler}: {e}"));
        let found = ontology
            .axioms()
            .iter()
            .any(|ax| format!("{ax:?}").contains("InverseObjectProperty"));
        assert!(
            found,
            "{filler}: expected InverseObjectProperty(p): {:?}",
            ontology.axioms()
        );
    }
}

#[test]
fn eight_thousand_data_range_restrictions_are_linear_and_correct() {
    use std::time::Instant;
    let mut doc = String::from(
        "@prefix : <http://example.org/> .\n@prefix owl: <http://www.w3.org/2002/07/owl#> .\n@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n",
    );
    for i in 0..8000 {
        let filler = if i == 7999 {
            "owl:onDataRange []"
        } else {
            "owl:onDataRange [ owl:onDatatype xsd:integer ]"
        };
        doc.push_str(&format!(
            ":C{i} rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; owl:cardinality 0 ; {filler} ] .\n"
        ));
    }
    let started = Instant::now();
    let err = parse_turtle(&doc).expect_err("the eight empty data ranges must be reported");
    let elapsed = started.elapsed();
    let bound = if cfg!(debug_assertions) { 60.0 } else { 2.0 };
    assert!(
        elapsed.as_secs_f64() < bound,
        "took {elapsed:?} (bound {bound}s)"
    );
    assert!(err.to_string().contains("onDataRange"), "{}", err);
}

/// Release-only scaling guard: the pre-pass must stay linear (the old
/// per-restriction rescan took ~39 s at 32 000 restrictions).
#[test]
fn thirty_two_thousand_data_ranges_stay_linear() {
    if cfg!(debug_assertions) {
        return;
    }
    use std::time::Instant;
    let mut doc = String::from(
        "@prefix : <http://example.org/> .\n@prefix owl: <http://www.w3.org/2002/07/owl#> .\n@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n",
    );
    for i in 0..32_000 {
        doc.push_str(&format!(
            ":C{i} rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; owl:cardinality 0 ; owl:onDataRange [ owl:onDatatype xsd:integer ] ] .\n"
        ));
    }
    let started = Instant::now();
    parse_turtle(&doc).expect("32 000 valid restrictions must parse");
    assert!(
        started.elapsed().as_secs_f64() < 2.0,
        "took {:?}",
        started.elapsed()
    );
}

// ── Final pass: required lists must be loud, never partially dropped ────

const LP: &str = "@prefix : <http://example.org/> .\n\
                  @prefix owl: <http://www.w3.org/2002/07/owl#> .\n\
                  @prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .\n\
                  @prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n\
                  @prefix xsd: <http://www.w3.org/2001/XMLSchema#> .\n";

fn dr_doc(description: &str, extra: &str) -> String {
    format!(
        "{LP}:C rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; \
         owl:cardinality 0 ; owl:onDataRange {description} ] .\n\
         :a a :C ; :p \"1\"^^xsd:integer .\n{extra}"
    )
}

fn verdict(doc: &str) -> oxidowl::Result<bool> {
    let ontology = parse_turtle(doc)?;
    let mut r = oxidowl::Reasoner::new(oxidowl::ReasonerConfig::default())?;
    r.load_ontology(ontology)?;
    r.is_consistent()
}

#[test]
fn empty_data_range_union_is_loud_turtle() {
    let bad = dr_doc("[ owl:unionOf () ]", "");
    let err = parse_turtle(&bad).expect_err("empty unionOf must not become an empty DataUnionOf");
    assert!(err.to_string().contains("unionOf"), "{}", err);
    let good = dr_doc("[ owl:unionOf ( xsd:integer ) ]", "");
    assert!(
        !verdict(&good).expect("control"),
        "valid union must be false"
    );
}

#[test]
fn empty_data_range_union_is_loud_rdf_xml() {
    let doc = |inner: &str| {
        format!(
            r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
 xmlns:owl="http://www.w3.org/2002/07/owl#" xmlns:rdfs="http://www.w3.org/2000/01/rdf-schema#"
 xmlns:xsd="http://www.w3.org/2001/XMLSchema#" xmlns:ex="http://example.org/">
 <owl:Class rdf:about="http://example.org/C"><rdfs:subClassOf><owl:Restriction>
  <owl:onProperty rdf:resource="http://example.org/p"/>
  <owl:cardinality>0</owl:cardinality>
  <owl:onDataRange><rdf:Description><owl:unionOf rdf:parseType="Collection">{inner}</owl:unionOf></rdf:Description></owl:onDataRange>
 </owl:Restriction></rdfs:subClassOf></owl:Class>
 <owl:NamedIndividual rdf:about="http://example.org/a">
  <rdf:type rdf:resource="http://example.org/C"/>
  <ex:p rdf:datatype="http://www.w3.org/2001/XMLSchema#integer">1</ex:p>
 </owl:NamedIndividual></rdf:RDF>"#
        )
    };
    let err = oxidowl::parsers::parse_str(&doc(""), oxidowl::ontology::OntologyFormat::RdfXml)
        .expect_err("empty RDF/XML unionOf must be loud");
    assert!(err.to_string().contains("unionOf"), "{}", err);
    let good = doc("<rdf:Description rdf:about=\"http://www.w3.org/2001/XMLSchema#integer\"/>");
    let ontology = oxidowl::parsers::parse_str(&good, oxidowl::ontology::OntologyFormat::RdfXml)
        .expect("valid union must parse");
    let mut r = oxidowl::Reasoner::new(oxidowl::ReasonerConfig::default()).unwrap();
    r.load_ontology(ontology).unwrap();
    assert!(!r.is_consistent().unwrap(), "valid union must be false");
}

#[test]
fn malformed_with_restrictions_tail_is_loud_turtle() {
    let bad = dr_doc(
        "[ owl:onDatatype xsd:integer ; owl:withRestrictions _:l ]",
        "_:l rdf:first [ xsd:minInclusive 1 ] ; rdf:rest \"bad\" .\n",
    );
    let err = parse_turtle(&bad).expect_err("malformed facet list must not drop the restriction");
    assert!(
        err.to_string().contains("withRestrictions") || err.to_string().contains("rest"),
        "{}",
        err
    );
    let good = dr_doc(
        "[ owl:onDatatype xsd:integer ; owl:withRestrictions _:l ]",
        "_:l rdf:first [ xsd:minInclusive 1 ] ; rdf:rest rdf:nil .\n",
    );
    assert!(
        !verdict(&good).expect("control"),
        "valid facets must be false"
    );
}

#[test]
fn malformed_with_restrictions_tail_is_loud_rdf_xml() {
    let doc = |rest: &str| {
        format!(
            r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
 xmlns:owl="http://www.w3.org/2002/07/owl#" xmlns:rdfs="http://www.w3.org/2000/01/rdf-schema#"
 xmlns:xsd="http://www.w3.org/2001/XMLSchema#" xmlns:ex="http://example.org/">
 <owl:Class rdf:about="http://example.org/C"><rdfs:subClassOf><owl:Restriction>
  <owl:onProperty rdf:resource="http://example.org/p"/>
  <owl:cardinality>0</owl:cardinality>
  <owl:onDataRange><rdf:Description><owl:onDatatype rdf:resource="http://www.w3.org/2001/XMLSchema#integer"/>
   <owl:withRestrictions><rdf:Description>
    <rdf:first><rdf:Description><xsd:minInclusive>1</xsd:minInclusive></rdf:Description></rdf:first>
    <rdf:rest>{rest}</rdf:rest>
   </rdf:Description></owl:withRestrictions>
  </rdf:Description></owl:onDataRange>
 </owl:Restriction></rdfs:subClassOf></owl:Class>
 <owl:NamedIndividual rdf:about="http://example.org/a">
  <rdf:type rdf:resource="http://example.org/C"/>
  <ex:p rdf:datatype="http://www.w3.org/2001/XMLSchema#integer">1</ex:p>
 </owl:NamedIndividual></rdf:RDF>"#
        )
    };
    let err = oxidowl::parsers::parse_str(&doc("bad"), oxidowl::ontology::OntologyFormat::RdfXml)
        .expect_err("malformed RDF/XML facet list must be loud");
    assert!(
        err.to_string().contains("withRestrictions") || err.to_string().contains("rest"),
        "{}",
        err
    );
    let good =
        doc("<rdf:Description rdf:about=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#nil\"/>");
    let ontology = oxidowl::parsers::parse_str(&good, oxidowl::ontology::OntologyFormat::RdfXml)
        .expect("valid facets must parse");
    let mut r = oxidowl::Reasoner::new(oxidowl::ReasonerConfig::default()).unwrap();
    r.load_ontology(ontology).unwrap();
    assert!(!r.is_consistent().unwrap(), "valid facets must be false");
}

#[test]
fn empty_class_expression_intersection_is_loud() {
    let doc = format!("{LP}:C rdfs:subClassOf [ owl:intersectionOf () ] .\n");
    let err = parse_turtle(&doc).expect_err("empty intersectionOf must not silently drop a class");
    assert!(err.to_string().contains("intersectionOf"), "{}", err);
}

// ── Final: context-aware list member kinds ──────────────────────────────

#[test]
fn class_one_of_literal_member_is_loud_turtle() {
    let doc = format!("{LP}:C owl:oneOf ( :a \"bad\" ) .\n");
    let err = parse_turtle(&doc).expect_err("literal in class oneOf must be loud");
    assert!(err.to_string().contains("oneOf"), "{}", err);
}

#[test]
fn class_one_of_literal_member_is_loud_rdf_xml() {
    let doc = r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
 xmlns:owl="http://www.w3.org/2002/07/owl#" xmlns:rdfs="http://www.w3.org/2000/01/rdf-schema#">
 <owl:Class rdf:about="http://example.org/C"><owl:oneOf><rdf:Description>
  <rdf:first rdf:resource="http://example.org/a"/>
  <rdf:rest><rdf:Description>
   <rdf:first>bad</rdf:first>
   <rdf:rest rdf:resource="http://www.w3.org/1999/02/22-rdf-syntax-ns#nil"/>
  </rdf:Description></rdf:rest>
 </rdf:Description></owl:oneOf></owl:Class></rdf:RDF>"#;
    let err = oxidowl::parsers::parse_str(doc, oxidowl::ontology::OntologyFormat::RdfXml)
        .expect_err("literal in RDF/XML class oneOf must be loud");
    assert!(err.to_string().contains("oneOf"), "{}", err);
}

#[test]
fn class_intersection_and_union_literal_members_are_loud() {
    for pred in ["owl:intersectionOf", "owl:unionOf"] {
        let doc = format!("{LP}:C {pred} ( :A \"bad\" ) .\n");
        let err = parse_turtle(&doc).expect_err("{pred} literal member must be loud");
        assert!(err.to_string().contains(&pred[4..]), "{}", err);
    }
}

#[test]
fn with_restrictions_iri_member_is_loud() {
    let doc = format!(
        "{LP}:C rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; owl:cardinality 0 ; \
         owl:onDataRange [ owl:onDatatype xsd:integer ; owl:withRestrictions _:l ] ] .\n\
         _:l rdf:first :facet ; rdf:rest rdf:nil .\n"
    );
    let err = parse_turtle(&doc).expect_err("IRI facet member must be loud");
    assert!(err.to_string().contains("withRestrictions"), "{}", err);
}

#[test]
fn valid_context_specific_members_still_parse() {
    for doc in [
        format!("{LP}:D owl:equivalentClass [ owl:oneOf ( \"a\" \"b\" ) ] .\n"),
        format!("{LP}:D rdfs:subClassOf [ owl:oneOf ( :a :b ) ] .\n"),
        format!("{LP}:D owl:members ( :a :b ) .\n"),
        format!(
            "{LP}:D rdfs:subClassOf [ owl:intersectionOf ( [ owl:unionOf ( :A :B ) ] :C ) ] .\n"
        ),
    ] {
        parse_turtle(&doc).unwrap_or_else(|e| panic!("valid member context must parse: {e}"));
    }
}

// ── Folded security cases: malformed required-list members ─────────────

fn facet_doc(member: &str, tail: &str) -> String {
    format!(
        "{LP}:C rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; owl:cardinality 0 ; \
         owl:onDataRange [ owl:onDatatype xsd:integer ; owl:withRestrictions _:l ] ] .\n\
         _:l rdf:first {member} ; rdf:rest {tail} .\n\
         :a a :C ; :p \"1\"^^xsd:integer .\n"
    )
}

#[test]
fn facet_member_iri_is_loud() {
    let err = parse_turtle(&facet_doc(":facet", "rdf:nil"))
        .expect_err("IRI facet member must not silently drop the range");
    assert!(err.to_string().contains("withRestrictions"), "{}", err);
}

#[test]
fn facet_literal_first_entry_is_loud() {
    let err = parse_turtle(&facet_doc("\"bad\"", "rdf:nil"))
        .expect_err("literal facet member must not silently drop the range");
    assert!(err.to_string().contains("withRestrictions"), "{}", err);
}

#[test]
fn broken_rest_tail_mid_list_is_loud_for_all_required_lists() {
    for (predicate, member) in [
        ("owl:withRestrictions", "[ xsd:minInclusive 1 ]"),
        ("owl:unionOf", "xsd:integer"),
        ("owl:intersectionOf", ":A"),
        ("owl:oneOf", ":a"),
        ("owl:members", ":a"),
        ("owl:distinctMembers", ":a"),
    ] {
        let doc = format!(
            "{LP}:C {predicate} _:l .\n\
             _:l rdf:first {member} ; rdf:rest _:l2 .\n\
             _:l2 rdf:first {member} ; rdf:rest \"bad\" .\n"
        );
        let err = parse_turtle(&doc).expect_err("{predicate}: broken tail must be loud");
        assert!(
            err.to_string().contains(&predicate[4..]) || err.to_string().contains("list"),
            "{predicate}: {}",
            err
        );
    }
}

#[test]
fn union_literal_member_is_loud_turtle_and_rdf_xml() {
    let turtle = format!("{LP}:C rdfs:subClassOf [ owl:unionOf ( :A \"bad\" ) ] .\n");
    let err = parse_turtle(&turtle).expect_err("literal union member must be loud");
    assert!(err.to_string().contains("unionOf"), "{}", err);

    let doc = r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
 xmlns:owl="http://www.w3.org/2002/07/owl#" xmlns:rdfs="http://www.w3.org/2000/01/rdf-schema#">
 <owl:Class rdf:about="http://example.org/C"><owl:unionOf><rdf:Description>
  <rdf:first rdf:resource="http://example.org/A"/>
  <rdf:rest><rdf:Description>
   <rdf:first>bad</rdf:first>
   <rdf:rest rdf:resource="http://www.w3.org/1999/02/22-rdf-syntax-ns#nil"/>
  </rdf:Description></rdf:rest>
 </rdf:Description></owl:unionOf></owl:Class></rdf:RDF>"#;
    let err = oxidowl::parsers::parse_str(doc, oxidowl::ontology::OntologyFormat::RdfXml)
        .expect_err("RDF/XML literal union member must be loud");
    assert!(err.to_string().contains("unionOf"), "{}", err);
}

#[test]
fn required_list_controls_stay_green() {
    for doc in [
        facet_doc("[ xsd:minInclusive 1 ]", "rdf:nil"),
        format!("{LP}:C owl:unionOf ( :A :B ) .\n"),
        format!("{LP}:C owl:unionOf ( :A ) .\n"),
        format!("{LP}:C owl:members ( :a :b ) .\n"),
        format!("{LP}:D owl:equivalentClass [ owl:oneOf ( \"a\" \"b\" ) ] .\n"),
        format!("{LP}:C rdfs:subClassOf [ owl:oneOf ( :a :b ) ] .\n"),
    ] {
        parse_turtle(&doc).unwrap_or_else(|e| panic!("control must parse: {e}\n{doc}"));
    }
}

/// Release-only guard for the security engineer's facet shape (32 000
/// restrictions with a non-empty facet list must stay O(n)).
#[test]
fn thirty_two_thousand_facet_restrictions_stay_linear() {
    if cfg!(debug_assertions) {
        return;
    }
    use std::time::Instant;
    let doc = format!(
        "{LP}{}",
        (0..32_000)
            .map(|i| format!(
                ":F{i} rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; owl:cardinality 0 ; \
                 owl:onDataRange [ owl:onDatatype xsd:integer ; owl:withRestrictions _:l{i} ] ] .\n\
                 _:l{i} rdf:first [ xsd:minInclusive 1 ] ; rdf:rest rdf:nil .\n"
            ))
            .collect::<String>()
    );
    let started = Instant::now();
    parse_turtle(&doc).expect("32 000 facet restrictions must parse");
    assert!(
        started.elapsed().as_secs_f64() < 2.0,
        "facet check took {:?}",
        started.elapsed()
    );
}

// ── Final gating: rdf:Seq member lists must validate members too ────────

fn seq_members_doc(kind: &str, second: &str) -> String {
    format!("{LP}:D a owl:{kind} ; owl:members [ a rdf:Seq ; rdf:_1 :A ; rdf:_2 {second} ] .\n")
}

#[test]
fn seq_members_valid_stays_green() {
    let ontology = parse_turtle(&seq_members_doc("AllDisjointClasses", ":B"))
        .expect("valid rdf:Seq members must parse");
    let disjoint = ontology
        .axioms()
        .iter()
        .any(|ax| format!("{ax:?}").contains("DisjointClasses"));
    assert!(
        disjoint,
        "expected DisjointClasses: {:?}",
        ontology.axioms()
    );
}

#[test]
fn seq_members_literal_is_loud() {
    let err = parse_turtle(&seq_members_doc("AllDisjointClasses", "\"bad\""))
        .expect_err("literal rdf:Seq member must be loud");
    assert!(err.to_string().contains("members"), "{}", err);
}

#[test]
fn seq_members_missing_slot_is_accepted() {
    let doc = format!(
        "{LP}:D a owl:AllDisjointClasses ; owl:members [ a rdf:Seq ; rdf:_1 :A ; rdf:_3 :B ] .\n"
    );
    let ontology = parse_turtle(&doc).expect("sparse rdf:_N slots are still ordered members");
    assert!(
        format!("{:?}", ontology.axioms()).contains("DisjointClasses"),
        "{:?}",
        ontology.axioms()
    );
}

#[test]
fn all_disjoint_properties_and_all_different_seq_members_loud() {
    for (kind, second) in [
        ("AllDisjointProperties", "\"bad\""),
        ("AllDifferent", "\"bad\""),
    ] {
        let doc = format!(
            "{LP}:D a owl:{kind} ; owl:members [ a rdf:Seq ; rdf:_1 :A ; rdf:_2 {second} ] .\n"
        );
        let err = parse_turtle(&doc).expect_err("{kind} literal member must be loud");
        assert!(err.to_string().contains("members"), "{}", err);
    }
}

#[test]
fn seq_members_literal_is_loud_rdf_xml() {
    let doc = r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
 xmlns:owl="http://www.w3.org/2002/07/owl#">
 <owl:AllDisjointClasses rdf:about="http://example.org/D"><owl:members>
  <rdf:Seq><rdf:li rdf:resource="http://example.org/A"/><rdf:li>bad</rdf:li></rdf:Seq>
 </owl:members></owl:AllDisjointClasses></rdf:RDF>"#;
    let err = oxidowl::parsers::parse_str(doc, oxidowl::ontology::OntologyFormat::RdfXml)
        .expect_err("RDF/XML rdf:Seq literal member must be loud");
    assert!(err.to_string().contains("members"), "{}", err);
}

#[test]
fn mixed_data_one_of_names_the_offending_iri() {
    let doc = format!("{LP}:D owl:equivalentClass [ owl:oneOf ( \"a\" :b ) ] .\n");
    let err = parse_turtle(&doc).expect_err("mixed data oneOf must be loud");
    let msg = err.to_string();
    assert!(
        msg.contains("IRI") && !msg.contains("literal 'a'"),
        "must name the offending IRI :b, got: {msg}"
    );
}

// ── Security: Seq numeric predicates and propagated depth cap ──────────

#[test]
fn seq_non_numeric_predicate_is_loud() {
    for doc in [
        format!("{LP}:D a owl:AllDisjointClasses ; owl:members [ a rdf:Seq ; rdf:_x :A ] .\n"),
        format!(
            "{LP}:D a owl:AllDisjointClasses ; owl:members [ a rdf:Seq ; rdf:_1 :A ; rdf:_x :B ] .\n"
        ),
    ] {
        let err = parse_turtle(&doc).expect_err("rdf:_x must not silently drop the axiom");
        assert!(err.to_string().contains("members"), "{}", err);
    }
}

#[test]
fn seq_valid_and_sparse_slots_still_parse() {
    for doc in [
        format!(
            "{LP}:D a owl:AllDisjointClasses ; owl:members [ a rdf:Seq ; rdf:_1 :A ; rdf:_2 :B ] .\n"
        ),
        format!(
            "{LP}:D a owl:AllDisjointClasses ; owl:members [ a rdf:Seq ; rdf:_1 :A ; rdf:_3 :B ] .\n"
        ),
    ] {
        let ontology = parse_turtle(&doc).unwrap_or_else(|e| panic!("valid Seq: {e}"));
        assert!(
            format!("{:?}", ontology.axioms()).contains("DisjointClasses"),
            "{:?}",
            ontology.axioms()
        );
    }
}

fn nested_complements(n: usize) -> String {
    let mut expr = String::from(":D");
    for _ in 0..n {
        expr = format!("[ owl:complementOf {expr} ]");
    }
    expr
}

#[test]
fn class_expression_depth_cap_is_loud() {
    let shallow = format!("{LP}:C rdfs:subClassOf {} .\n", nested_complements(31));
    assert!(
        parse_turtle(&shallow).is_ok(),
        "31-level nesting is valid and must parse"
    );
    let deep = format!("{LP}:C rdfs:subClassOf {} .\n", nested_complements(35));
    let err = parse_turtle(&deep).expect_err("35-level nesting must fail loudly");
    let msg = err.to_string();
    assert!(msg.len() < 200, "unbounded error: {msg}");
    assert!(msg.contains("32"), "must name the limit: {msg}");
}

#[test]
fn data_range_depth_cap_is_loud() {
    let deep_range = nested_complements(35).replace(":D", "xsd:integer");
    let doc = format!(
        "{LP}:C rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; owl:cardinality 0 ; \
         owl:onDataRange [ owl:complementOf {deep_range} ] ] .\n"
    );
    let err = parse_turtle(&doc).expect_err("deep data range must fail loudly");
    let msg = err.to_string();
    assert!(msg.len() < 200, "unbounded error: {msg}");
    assert!(msg.contains("32"), "must name the limit: {msg}");
}

// ── Final: single depth rule inside the resolvers ──────────────────────

fn nested_inter_sections(n: usize) -> String {
    let mut expr = String::from(":D");
    for _ in 0..n {
        expr = format!("[ owl:intersectionOf ( {expr} ) ]");
    }
    expr
}

#[test]
fn deep_direct_chain_33_is_loud() {
    let doc = format!("{LP}:C rdfs:subClassOf {} .\n", nested_complements(33));
    let err = parse_turtle(&doc).expect_err("33-level chain must not be silently dropped");
    let msg = err.to_string();
    assert!(msg.contains("32"), "must name the limit: {msg}");
    assert!(msg.len() < 200, "unbounded: {msg}");
}

#[test]
fn deep_list_chain_40_is_loud() {
    let doc = format!("{LP}:C rdfs:subClassOf {} .\n", nested_inter_sections(40));
    let err = parse_turtle(&doc).expect_err("40-level list chain must not be truncated");
    let msg = err.to_string();
    assert!(msg.contains("32"), "must name the limit: {msg}");
    assert!(msg.len() < 200, "unbounded: {msg}");
}

#[test]
fn depth_green_controls() {
    for doc in [
        format!("{LP}:C rdfs:subClassOf {} .\n", nested_complements(31)),
        format!("{LP}:C rdfs:subClassOf {} .\n", nested_inter_sections(31)),
        format!(
            "{LP}:C rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; owl:cardinality 0 ; \
             owl:onDataRange {} ] .\n",
            nested_complements(31).replace(":D", "xsd:integer")
        ),
        format!("{LP}:C rdfs:subClassOf [ owl:intersectionOf ( [ owl:complementOf :A ] :B ) ] .\n"),
        format!("{LP}:s :p :o .\n"),
    ] {
        parse_turtle(&doc).unwrap_or_else(|e| panic!("valid control must parse: {e}\n{doc}"));
    }
}

// ── Required depth-shape coverage (resolver owns the cap) ──────────────

fn nested_list_expr(n: usize, predicate: &str, leaf: &str) -> String {
    let mut expr = leaf.to_string();
    for _ in 0..n {
        expr = format!("[ owl:{predicate} ( {expr} ) ]");
    }
    expr
}

#[test]
fn deep_35_intersection_list_is_loud() {
    let doc = format!(
        "{LP}:C rdfs:subClassOf {} .\n",
        nested_list_expr(35, "intersectionOf", "owl:Thing")
    );
    let err = parse_turtle(&doc).expect_err("35-level intersection list must be loud");
    assert!(
        err.to_string()
            .contains("nesting exceeds the 32-level limit"),
        "{}",
        err
    );
    assert!(err.to_string().len() < 200, "{}", err);
}

#[test]
fn deep_35_union_list_is_loud() {
    let doc = format!(
        "{LP}:C rdfs:subClassOf {} .\n",
        nested_list_expr(35, "unionOf", "owl:Thing")
    );
    let err = parse_turtle(&doc).expect_err("35-level union list must be loud");
    assert!(
        err.to_string()
            .contains("nesting exceeds the 32-level limit"),
        "{}",
        err
    );
}

#[test]
fn deep_35_data_range_union_list_is_loud() {
    let range = nested_list_expr(35, "unionOf", "xsd:integer");
    let doc = format!(
        "{LP}:C rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; owl:cardinality 0 ; \
         owl:onDataRange {range} ] .\n"
    );
    let err = parse_turtle(&doc).expect_err("35-level data-range union must be loud");
    assert!(
        err.to_string()
            .contains("nesting exceeds the 32-level limit"),
        "{}",
        err
    );
}

#[test]
fn depth_31_lists_keep_correct_inconsistent_verdicts() {
    let class_doc = format!(
        "{LP}:C rdfs:subClassOf {} .\n:a a :C .\n:a a [ owl:complementOf :D ] .\n",
        nested_list_expr(31, "intersectionOf", ":D")
    );
    assert!(
        !verdict(&class_doc).expect("31-level class list must parse"),
        "class 31-level must be INCONSISTENT"
    );

    let data_doc = format!(
        "{LP}:C rdfs:subClassOf [ a owl:Restriction ; owl:onProperty :p ; owl:cardinality 0 ; \
         owl:onDataRange {} ] .\n:a a :C ; :p \"1\"^^xsd:integer .\n",
        nested_list_expr(31, "unionOf", "xsd:integer")
    );
    assert!(
        !verdict(&data_doc).expect("31-level data list must parse"),
        "data 31-level must be INCONSISTENT"
    );
}

#[test]
fn non_expression_triple_is_skipped_not_an_error() {
    let doc = format!("{LP}:s :p :o .\n");
    parse_turtle(&doc).unwrap_or_else(|e| panic!("plain triple must parse: {e}"));
}

// ── Required object-property-expression members ────────────────────────

#[test]
fn property_chain_inverse_member_is_not_dropped() {
    let doc = format!("{LP}:p owl:propertyChainAxiom ( :q [ owl:inverseOf :r ] ) .\n");
    let ontology = parse_turtle(&doc).expect("property chain with inverse must parse");
    let text = format!("{:?}", ontology.axioms());
    assert!(
        text.contains("InverseObjectProperty"),
        "inverse member was dropped: {text}"
    );
}

#[test]
fn all_disjoint_properties_inverse_member_is_not_dropped() {
    let doc =
        format!("{LP}:D a owl:AllDisjointProperties ; owl:members ( :p [ owl:inverseOf :q ] ) .\n");
    let ontology = parse_turtle(&doc).expect("AllDisjointProperties with inverse must parse");
    let text = format!("{:?}", ontology.axioms());
    assert!(
        text.contains("DisjointObjectProperties") && text.contains("InverseObjectProperty"),
        "inverse member was dropped: {text}"
    );
}

#[test]
fn property_chain_inverse_member_is_not_dropped_rdf_xml() {
    let doc = r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
 xmlns:owl="http://www.w3.org/2002/07/owl#" xmlns:rdfs="http://www.w3.org/2000/01/rdf-schema#">
 <owl:ObjectProperty rdf:about="http://example.org/p"><owl:propertyChainAxiom rdf:parseType="Collection">
  <rdf:Description rdf:about="http://example.org/q"/>
  <rdf:Description><owl:inverseOf rdf:resource="http://example.org/r"/></rdf:Description>
 </owl:propertyChainAxiom></owl:ObjectProperty></rdf:RDF>"#;
    let ontology = oxidowl::parsers::parse_str(doc, oxidowl::ontology::OntologyFormat::RdfXml)
        .expect("RDF/XML property chain with inverse must parse");
    let text = format!("{:?}", ontology.axioms());
    assert!(
        text.contains("InverseObjectProperty"),
        "inverse dropped: {text}"
    );
}

#[test]
fn plain_property_members_still_map() {
    for doc in [
        format!("{LP}:p owl:propertyChainAxiom ( :q :r ) .\n"),
        format!("{LP}:D a owl:AllDisjointProperties ; owl:members ( :p :q ) .\n"),
    ] {
        let ontology = parse_turtle(&doc).unwrap_or_else(|e| panic!("plain members: {e}"));
        assert!(
            !ontology.axioms().is_empty(),
            "expected an axiom for: {doc}"
        );
    }
}

#[test]
fn bad_inverse_member_in_property_expression_is_loud() {
    for doc in [
        format!("{LP}:p owl:propertyChainAxiom ( :q [ owl:inverseOf \"bad\" ] ) .\n"),
        format!(
            "{LP}:D a owl:AllDisjointProperties ; owl:members ( :p [ owl:inverseOf \"bad\" ] ) .\n"
        ),
    ] {
        let err = parse_turtle(&doc).expect_err("bad inverse member must be loud");
        let msg = err.to_string();
        assert!(msg.len() < 300, "unbounded: {msg}");
        assert!(msg.contains("inverseOf") || msg.contains("member"), "{msg}");
    }
}

// ── n-1: owl:hasKey members ────────────────────────────────────────────

#[test]
fn has_key_literal_member_is_loud_turtle() {
    let doc = format!("{LP}:C owl:hasKey ( \"bad\" ) .\n");
    let err = parse_turtle(&doc).expect_err("literal hasKey member must be loud");
    assert!(err.to_string().contains("hasKey"), "{}", err);
    assert!(err.to_string().len() < 300, "{}", err);
}

#[test]
fn has_key_blank_node_member_is_loud_turtle() {
    let doc = format!("{LP}:C owl:hasKey ( [] ) .\n");
    let err = parse_turtle(&doc).expect_err("blank hasKey member must be loud");
    assert!(err.to_string().contains("hasKey"), "{}", err);
}

#[test]
fn has_key_literal_member_is_loud_rdf_xml() {
    let doc = r#"<?xml version="1.0"?>
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"
 xmlns:owl="http://www.w3.org/2002/07/owl#">
 <owl:Class rdf:about="http://example.org/C"><owl:hasKey><rdf:Description>
  <rdf:first>bad</rdf:first>
  <rdf:rest rdf:resource="http://www.w3.org/1999/02/22-rdf-syntax-ns#nil"/>
 </rdf:Description></owl:hasKey></owl:Class></rdf:RDF>"#;
    let err = oxidowl::parsers::parse_str(doc, oxidowl::ontology::OntologyFormat::RdfXml)
        .expect_err("RDF/XML literal hasKey member must be loud");
    assert!(err.to_string().contains("hasKey"), "{}", err);
}

#[test]
fn has_key_undeclared_iri_member_keeps_f17_skip() {
    let doc = format!("{LP}:C owl:hasKey ( :p ) .\n");
    let ontology = parse_turtle(&doc).expect("F-17: undeclared IRI must still parse");
    let text = format!("{:?}", ontology.axioms());
    assert!(
        text.contains("HasKey"),
        "HasKey axiom must still be emitted: {text}"
    );
}

#[test]
fn has_key_declared_members_are_preserved() {
    let doc = format!(
        "{LP}:p a owl:ObjectProperty .\n:q a owl:ObjectProperty .\n:C owl:hasKey ( :p :q ) .\n"
    );
    let ontology = parse_turtle(&doc).unwrap_or_else(|e| panic!("declared hasKey: {e}"));
    let text = format!("{:?}", ontology.axioms());
    assert!(text.contains("HasKey"), "{text}");
    assert!(text.contains("http://example.org/p"), "{text}");
    assert!(text.contains("http://example.org/q"), "{text}");
}
