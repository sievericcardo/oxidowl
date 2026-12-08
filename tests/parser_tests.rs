#[path = "helpers/mod.rs"]
mod helpers;

use oxidowl::ontology::*;
use oxidowl::parsers::*;

// ══════════════════════════════════════════════════════════════════════════════
// Parser Error Handling Tests
// ══════════════════════════════════════════════════════════════════════════════

#[test]
fn parser_invalid_functional_syntax() {
    let result = parse_functional("Not valid functional syntax at all");
    assert!(result.is_err());
}

#[test]
fn parser_invalid_owl_xml() {
    let result = parse_owl_xml("<NotOWL>invalid</NotOWL>");
    assert!(result.is_ok()); // Parser is lenient; returns empty ontology
    assert!(result.unwrap().axioms().is_empty());
}

#[test]
fn parser_invalid_rdf_xml() {
    let result = parse_rdf_xml("<rdf:NotValid></rdf:NotValid>");
    assert!(result.is_ok()); // Parser is lenient
}

#[test]
fn parser_invalid_turtle() {
    let result = parse_turtle("@prefix : .");
    assert!(result.is_err());
}

#[test]
fn parser_invalid_ntriples() {
    let result = parse_ntriples("not a valid ntriples line");
    assert!(result.is_err());
}

// ══════════════════════════════════════════════════════════════════════════════
// Format Detection Tests
// ══════════════════════════════════════════════════════════════════════════════

#[test]
fn format_detect_extension() {
    assert_eq!(
        OntologyFormat::from_extension("ofn"),
        Some(OntologyFormat::Functional)
    );
    assert_eq!(
        OntologyFormat::from_extension("ttl"),
        Some(OntologyFormat::Turtle)
    );
    assert_eq!(
        OntologyFormat::from_extension("rdf"),
        Some(OntologyFormat::RdfXml)
    );
    assert_eq!(
        OntologyFormat::from_extension("nt"),
        Some(OntologyFormat::NTriples)
    );
    assert_eq!(
        OntologyFormat::from_extension("omn"),
        Some(OntologyFormat::Manchester)
    );
    assert_eq!(
        OntologyFormat::from_extension("jsonld"),
        Some(OntologyFormat::JsonLd)
    );
}

#[test]
fn format_detect_unknown_extension() {
    assert_eq!(OntologyFormat::from_extension("xyz"), None);
}

// ══════════════════════════════════════════════════════════════════════════════
// Serializer Config Tests
// ══════════════════════════════════════════════════════════════════════════════

#[test]
fn serializer_config_default() {
    let config = SerializerConfig::default();
    assert_eq!(config.indent_size, 2);
    assert!(config.pretty_print);
}

// ══════════════════════════════════════════════════════════════════════════════
// Parser Config Tests
// ══════════════════════════════════════════════════════════════════════════════

#[test]
fn parser_config_standard() {
    let _config = ParserConfig::standard();
}

#[test]
fn parser_config_minimal() {
    let _config = ParserConfig::minimal();
}

// ══════════════════════════════════════════════════════════════════════════════
// Manchester Parser Tests
// ══════════════════════════════════════════════════════════════════════════════

#[test]
fn manchester_parser_prefix_declarations() {
    let config = ManchesterParserConfig::default();
    let mut parser = ManchesterParser::new(config);
    let result = parser.parse_string("Prefix: ex: <http://example.org/>");
    assert!(result.is_ok());
}

#[test]
fn manchester_parser_class_frame() {
    let config = ManchesterParserConfig::default();
    let mut parser = ManchesterParser::new(config);
    let input = concat!(
        "Prefix: ex: <http://example.org/>\n",
        "Class: ex:Person\n",
        "    SubClassOf: ex:Animal\n"
    );
    let result = parser.parse_string(input);
    assert!(result.is_ok());
}

// ══════════════════════════════════════════════════════════════════════════════
// Turtle `a` shorthand (B5 Slice 0 — Part D)
// ══════════════════════════════════════════════════════════════════════════════

/// Turtle's predefined keyword `a` in *predicate* position must resolve to
/// `rdf:type` (Turtle spec §2.3 / §4.1.2), never to an object property
/// literally named "a".
#[test]
fn turtle_predicate_a_shorthand_is_rdf_type() {
    let ont = parse_turtle(concat!(
        "@prefix : <http://example.org/> .\n",
        "@prefix owl: <http://www.w3.org/2002/07/owl#> .\n",
        ":A a owl:Class .\n",
        ":i a :A .\n",
    ))
    .expect("Turtle documents using the `a` shorthand must parse");

    // `:A a owl:Class` ⇒ Declaration(Class :A)
    let declares_a = ont.axioms().iter().any(|ax| match ax {
        Axiom::Declaration(d) => {
            matches!(&d.entity, Entity::Class(iri) if iri.as_str() == "http://example.org/A")
        }
        _ => false,
    });
    assert!(
        declares_a,
        "`:A a owl:Class` must declare class A; axioms: {:?}",
        ont.axioms()
    );

    // `:i a :A` ⇒ ClassAssertion(A, i)
    let asserts_i = ont.axioms().iter().any(|ax| match ax {
        Axiom::ClassAssertion(ca) => {
            ca.individual
                .iri()
                .is_some_and(|i| i.as_str() == "http://example.org/i")
                && matches!(&ca.class, ClassExpression::Class(c)
                    if c.iri.as_str() == "http://example.org/A")
        }
        _ => false,
    });
    assert!(
        asserts_i,
        "`:i a :A` must produce ClassAssertion(:A, :i); axioms: {:?}",
        ont.axioms()
    );

    // The bare predicate `a` must not leak through as an object property IRI.
    let spurious = ont.axioms().iter().any(|ax| match ax {
        Axiom::ObjectPropertyAssertion(opa) => {
            matches!(&opa.property, ObjectPropertyExpression::ObjectProperty(p)
                if p.iri.as_str() == "a")
        }
        _ => false,
    });
    assert!(
        !spurious,
        "predicate `a` must not become an ObjectPropertyAssertion; axioms: {:?}",
        ont.axioms()
    );
}

/// The `a` shorthand must also work in semicolon-separated predicate lists.
#[test]
fn turtle_predicate_a_shorthand_in_semicolon_list() {
    let ont = parse_turtle(concat!(
        "@prefix : <http://example.org/> .\n",
        "@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .\n",
        "@prefix owl: <http://www.w3.org/2002/07/owl#> .\n",
        ":A a owl:Class ; rdfs:subClassOf :B .\n",
    ))
    .expect("Turtle `a` inside a semicolon list must parse");

    let declares_a = ont.axioms().iter().any(|ax| match ax {
        Axiom::Declaration(d) => {
            matches!(&d.entity, Entity::Class(iri) if iri.as_str() == "http://example.org/A")
        }
        _ => false,
    });
    assert!(declares_a, "axioms: {:?}", ont.axioms());

    let sub = ont.axioms().iter().any(|ax| match ax {
        Axiom::SubClassOf(s) => {
            matches!(&s.subclass, ClassExpression::Class(c)
                if c.iri.as_str() == "http://example.org/A")
                && matches!(&s.superclass, ClassExpression::Class(c)
                    if c.iri.as_str() == "http://example.org/B")
        }
        _ => false,
    });
    assert!(
        sub,
        "rdfs:subClassOf must still produce SubClassOf; axioms: {:?}",
        ont.axioms()
    );
}

// ══════════════════════════════════════════════════════════════════════════════
// B3 — an explicit default prefix must survive `Ontology(<IRI>)`
// ══════════════════════════════════════════════════════════════════════════════

/// `Prefix(:=<http://example.org/default#>)` followed by
/// `Ontology(<http://example.org/onto>)`: the ontology IRI must not overwrite
/// the declared `""` prefix, so `:A` expands to
/// `http://example.org/default#A` (B3: it used to become
/// `http://example.org/onto#A`).
#[test]
fn functional_explicit_default_prefix_survives_ontology_declaration() {
    let ont = parse_functional(concat!(
        "Prefix(:=<http://example.org/default#>)\n",
        "Ontology(<http://example.org/onto>)\n",
        "Declaration(Class(:A))\n",
    ))
    .expect("document with an explicit default prefix must parse");

    let declares_default_a = ont.axioms().iter().any(|ax| match ax {
        Axiom::Declaration(d) => {
            matches!(&d.entity, Entity::Class(iri)
                if iri.as_str() == "http://example.org/default#A")
        }
        _ => false,
    });
    assert!(
        declares_default_a,
        "`:A` must resolve against the explicitly declared default prefix; axioms: {:?}",
        ont.axioms()
    );

    // The ontology IRI itself is still recorded.
    assert_eq!(
        ont.get_iri().map(|iri| iri.to_string()).as_deref(),
        Some("http://example.org/onto")
    );
}

/// Without an explicit `Prefix(:=…)` the historical behaviour is unchanged:
/// the ontology IRI (plus `#`) becomes the default prefix.
#[test]
fn functional_ontology_iri_still_provides_default_prefix_when_none_declared() {
    let ont = parse_functional(concat!(
        "Ontology(<http://example.org/onto>)\n",
        "Declaration(Class(:B))\n",
    ))
    .expect("document without an explicit default prefix must parse");

    let declares_onto_b = ont.axioms().iter().any(|ax| match ax {
        Axiom::Declaration(d) => {
            matches!(&d.entity, Entity::Class(iri)
                if iri.as_str() == "http://example.org/onto#B")
        }
        _ => false,
    });
    assert!(
        declares_onto_b,
        "`:B` must fall back to the ontology IRI; axioms: {:?}",
        ont.axioms()
    );
}

// ══════════════════════════════════════════════════════════════════════════════
// Comma-as-delimiter regression (tokenizer)
//
// `,` outside `<...>` / quoted strings must behave exactly like whitespace: a
// plain token delimiter that never glues onto an IRI. It used to fall into the
// tokenizer's catch-all arm, so `ClassAssertion(:A, :x)` produced the class IRI
// `http://ex.org/A,` — assertions silently targeted entities no `Declaration`
// ever introduced, which masked ontology inconsistencies.
// ══════════════════════════════════════════════════════════════════════════════

/// The `(class, individual)` IRIs of the single `ClassAssertion` in `ont`.
fn only_class_assertion(ont: &Ontology) -> (String, String) {
    ont.axioms()
        .iter()
        .find_map(|ax| match ax {
            Axiom::ClassAssertion(a) => {
                let class = match &a.class {
                    ClassExpression::Class(c) => c.iri.as_str().to_string(),
                    other => panic!("expected a named class, got {other:?}"),
                };
                let individual = match &a.individual {
                    Individual::Named(n) => n.iri.as_str().to_string(),
                    other => panic!("expected a named individual, got {other:?}"),
                };
                Some((class, individual))
            }
            _ => None,
        })
        .expect("ontology must contain a ClassAssertion")
}

/// `ClassAssertion(:A, :x)` — the comma must delimit, not glue: the class IRI
/// is `http://ex.org/A` (no trailing comma) and the individual is `http://ex.org/x`.
#[test]
fn functional_comma_separated_class_assertion_has_clean_iris() {
    let ont = parse_functional(concat!(
        "Prefix(:=<http://ex.org/>)\n",
        "Ontology(<http://ex.org/ontology>)\n",
        "ClassAssertion(:A, :x)\n",
    ))
    .expect("comma-separated ClassAssertion must parse");

    let (class, individual) = only_class_assertion(&ont);
    assert_eq!(
        class,
        "http://ex.org/A",
        "class IRI must not carry a trailing comma; axioms: {:?}",
        ont.axioms()
    );
    assert_eq!(
        individual,
        "http://ex.org/x",
        "individual IRI must not carry a trailing comma; axioms: {:?}",
        ont.axioms()
    );
}

#[test]
fn functional_comma_separated_object_property_assertion_has_clean_iris() {
    let ont = parse_functional(concat!(
        "Prefix(:=<http://ex.org/>)\n",
        "Ontology(<http://ex.org/ontology>)\n",
        "ObjectPropertyAssertion(:p, :a, :b)\n",
    ))
    .expect("comma-separated ObjectPropertyAssertion must parse");

    let (prop, source, target) = ont
        .axioms()
        .iter()
        .find_map(|ax| match ax {
            Axiom::ObjectPropertyAssertion(a) => {
                let prop = match &a.property {
                    ObjectPropertyExpression::ObjectProperty(p) => p.iri.as_str().to_string(),
                    other => panic!("expected a named object property, got {other:?}"),
                };
                let source = match &a.source {
                    Individual::Named(n) => n.iri.as_str().to_string(),
                    other => panic!("expected a named source, got {other:?}"),
                };
                let target = match &a.target {
                    Individual::Named(n) => n.iri.as_str().to_string(),
                    other => panic!("expected a named target, got {other:?}"),
                };
                Some((prop, source, target))
            }
            _ => None,
        })
        .expect("ontology must contain an ObjectPropertyAssertion");

    assert_eq!(
        prop, "http://ex.org/p",
        "property IRI must not contain a comma"
    );
    assert_eq!(
        source, "http://ex.org/a",
        "source IRI must not contain a comma"
    );
    assert_eq!(
        target, "http://ex.org/b",
        "target IRI must not contain a comma"
    );
}

#[test]
fn functional_comma_separated_data_property_assertion_preserves_commas_in_literals() {
    let ont = parse_functional(concat!(
        "Prefix(:=<http://ex.org/>)\n",
        "Ontology(<http://ex.org/ontology>)\n",
        "DataPropertyAssertion(:p, :x, \"a,b\")\n",
    ))
    .expect("comma-separated DataPropertyAssertion must parse");

    let (prop, individual, value) = ont
        .axioms()
        .iter()
        .find_map(|ax| match ax {
            Axiom::DataPropertyAssertion(a) => {
                let prop = match &a.property {
                    DataPropertyExpression::DataProperty(p) => p.iri.as_str().to_string(),
                    other => panic!("expected a named data property, got {other:?}"),
                };
                let individual = match &a.individual {
                    Individual::Named(n) => n.iri.as_str().to_string(),
                    other => panic!("expected a named individual, got {other:?}"),
                };
                Some((prop, individual, a.value.value.clone()))
            }
            _ => None,
        })
        .expect("ontology must contain a DataPropertyAssertion");

    assert_eq!(
        prop, "http://ex.org/p",
        "property IRI must not contain a comma"
    );
    assert_eq!(
        individual, "http://ex.org/x",
        "individual IRI must not contain a comma"
    );
    assert_eq!(
        value, "a,b",
        "commas inside the quoted literal must survive tokenization"
    );
}

#[test]
fn functional_comma_separated_negative_assertions_have_clean_iris() {
    let ont = parse_functional(concat!(
        "Prefix(:=<http://ex.org/>)\n",
        "Ontology(<http://ex.org/ontology>)\n",
        "NegativeObjectPropertyAssertion(:p, :a, :b)\n",
        "NegativeDataPropertyAssertion(:q, :x, \"v\")\n",
    ))
    .expect("comma-separated negative assertions must parse");

    let (nprop, nsource, ntarget) = ont
        .axioms()
        .iter()
        .find_map(|ax| match ax {
            Axiom::NegativeObjectPropertyAssertion(a) => {
                let prop = match &a.property {
                    ObjectPropertyExpression::ObjectProperty(p) => p.iri.as_str().to_string(),
                    other => panic!("expected a named object property, got {other:?}"),
                };
                let source = match &a.source {
                    Individual::Named(n) => n.iri.as_str().to_string(),
                    other => panic!("expected a named source, got {other:?}"),
                };
                let target = match &a.target {
                    Individual::Named(n) => n.iri.as_str().to_string(),
                    other => panic!("expected a named target, got {other:?}"),
                };
                Some((prop, source, target))
            }
            _ => None,
        })
        .expect("ontology must contain a NegativeObjectPropertyAssertion");
    assert_eq!(
        nprop, "http://ex.org/p",
        "property IRI must not contain a comma"
    );
    assert_eq!(
        nsource, "http://ex.org/a",
        "source IRI must not contain a comma"
    );
    assert_eq!(
        ntarget, "http://ex.org/b",
        "target IRI must not contain a comma"
    );

    let (dprop, dindividual, dvalue) = ont
        .axioms()
        .iter()
        .find_map(|ax| match ax {
            Axiom::NegativeDataPropertyAssertion(a) => {
                let prop = match &a.property {
                    DataPropertyExpression::DataProperty(p) => p.iri.as_str().to_string(),
                    other => panic!("expected a named data property, got {other:?}"),
                };
                let individual = match &a.individual {
                    Individual::Named(n) => n.iri.as_str().to_string(),
                    other => panic!("expected a named individual, got {other:?}"),
                };
                Some((prop, individual, a.value.value.clone()))
            }
            _ => None,
        })
        .expect("ontology must contain a NegativeDataPropertyAssertion");
    assert_eq!(
        dprop, "http://ex.org/q",
        "property IRI must not contain a comma"
    );
    assert_eq!(
        dindividual, "http://ex.org/x",
        "individual IRI must not contain a comma"
    );
    assert_eq!(dvalue, "v", "literal value must be intact");
}
