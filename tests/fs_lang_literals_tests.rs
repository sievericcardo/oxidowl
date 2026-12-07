//! Language-tagged literals in OWL 2 Functional data restrictions.
//!
//! The Functional-syntax parser accepted `"v"@lang` in assertions, but the
//! *restriction* paths (`DataHasValue`, and `DataOneOf` — the filler of
//! `DataSomeValuesFrom`/`DataAllValuesFrom`) either dropped the tag or
//! swallowed the `@lang` token as an extra plain literal. Turtle already
//! produced correct `Literal { language: Some(..) }` values; the Functional
//! parser must produce byte-identical `Literal`s for the same content.

use oxidowl::ontology::{Axiom, ClassExpression, DataRange};
use oxidowl::parsers::{FunctionalSyntaxSerializer, OntologySerializer, parse_functional};

fn parse_ofn(src: &str) -> oxidowl::ontology::Ontology {
    parse_functional(src).unwrap_or_else(|e| panic!("parse failed: {e}\n---\n{src}"))
}

fn first_subclass(ont: &oxidowl::ontology::Ontology) -> &oxidowl::ontology::SubClassOfAxiom {
    ont.axioms()
        .iter()
        .find_map(|a| match a {
            Axiom::SubClassOf(s) => Some(s),
            _ => None,
        })
        .expect("fixture must contain a SubClassOf axiom")
}

fn data_has_value_of(ont: &oxidowl::ontology::Ontology) -> (String, oxidowl::ontology::Literal) {
    match &first_subclass(ont).superclass {
        ClassExpression::DataHasValue { value, .. } => (value.value.clone(), value.clone()),
        other => panic!("expected DataHasValue, got {other:#?}"),
    }
}

const HEAD: &str = "Prefix(:=<http://example.org/#>)\n";

#[test]
fn data_has_value_keeps_language_tag() {
    let ont = parse_ofn(&format!(
        "{HEAD}Ontology(SubClassOf(:A DataHasValue(:dp \"v\"@en)))"
    ));
    let (value, lit) = data_has_value_of(&ont);
    assert_eq!(value, "v");
    assert_eq!(lit.language.as_deref(), Some("en"), "language tag dropped");
    assert!(
        lit.datatype.is_none(),
        "a language-tagged literal must not gain a datatype"
    );
}

#[test]
fn data_has_value_plain_and_typed_literals_unchanged() {
    let plain = parse_ofn(&format!(
        "{HEAD}Ontology(SubClassOf(:A DataHasValue(:dp \"v\")))"
    ));
    let (value, lit) = data_has_value_of(&plain);
    assert_eq!(value, "v");
    assert_eq!(lit.language, None);
    assert_eq!(lit.datatype, None);

    let typed = parse_ofn(&format!(
        "{HEAD}Ontology(SubClassOf(:A DataHasValue(:dp \"v\"^^<http://www.w3.org/2001/XMLSchema#string>)))"
    ));
    let (value, lit) = data_has_value_of(&typed);
    assert_eq!(value, "v");
    assert_eq!(lit.language, None);
    assert_eq!(
        lit.datatype.as_ref().map(|u| u.as_str()),
        Some("http://www.w3.org/2001/XMLSchema#string")
    );
}

#[test]
fn data_some_values_from_one_of_keeps_language_tags() {
    let ont = parse_ofn(&format!(
        "{HEAD}Ontology(SubClassOf(:A DataSomeValuesFrom(:dp DataOneOf(\"v\"@en \"w\"@fr))))"
    ));
    let filler = match &first_subclass(&ont).superclass {
        ClassExpression::DataSomeValuesFrom { filler, .. } => filler.clone(),
        other => panic!("expected DataSomeValuesFrom, got {other:#?}"),
    };
    match filler {
        DataRange::DataOneOf(literals) => {
            // Before the fix the `@lang` tokens were swallowed as extra
            // plain literals, yielding 4 entries (v, @en, w, @fr).
            assert_eq!(literals.len(), 2, "literals: {literals:#?}");
            assert_eq!(literals[0].value, "v");
            assert_eq!(literals[0].language.as_deref(), Some("en"));
            assert_eq!(literals[1].value, "w");
            assert_eq!(literals[1].language.as_deref(), Some("fr"));
        }
        other => panic!("expected DataOneOf filler, got {other:#?}"),
    }
}

#[test]
fn data_all_values_from_one_of_keeps_language_tags() {
    let ont = parse_ofn(&format!(
        "{HEAD}Ontology(SubClassOf(:A DataAllValuesFrom(:dp DataOneOf(\"v\"@en))))"
    ));
    let filler = match &first_subclass(&ont).superclass {
        ClassExpression::DataAllValuesFrom { filler, .. } => filler.clone(),
        other => panic!("expected DataAllValuesFrom, got {other:#?}"),
    };
    match filler {
        DataRange::DataOneOf(literals) => {
            assert_eq!(literals.len(), 1, "literals: {literals:#?}");
            assert_eq!(literals[0].language.as_deref(), Some("en"));
        }
        other => panic!("expected DataOneOf filler, got {other:#?}"),
    }
}

#[test]
fn language_tagged_restrictions_round_trip_through_functional_syntax() {
    let src = format!(
        "{HEAD}Ontology(
  SubClassOf(:A DataHasValue(:dp \"v\"@en))
  SubClassOf(:B DataSomeValuesFrom(:dp DataOneOf(\"w\"@fr)))
)"
    );
    let first = parse_ofn(&src);
    let serialized = FunctionalSyntaxSerializer
        .serialize(&first)
        .expect("serialize");
    assert!(
        serialized.contains("\"v\"@en") && serialized.contains("\"w\"@fr"),
        "serializer dropped the language tag:\n{serialized}"
    );
    let second = parse_ofn(&serialized);
    assert_eq!(
        data_has_value_of(&second).1.language.as_deref(),
        Some("en"),
        "language tag lost on reparse"
    );
    // The serializer may reorder axioms — find the DataSomeValuesFrom axiom
    // wherever it ended up instead of relying on declaration order.
    let filler = second
        .axioms()
        .iter()
        .find_map(|a| match a {
            Axiom::SubClassOf(s) => match &s.superclass {
                ClassExpression::DataSomeValuesFrom { filler, .. } => Some(filler.clone()),
                _ => None,
            },
            _ => None,
        })
        .expect("a DataSomeValuesFrom subclass axiom must survive the round trip");
    match filler {
        DataRange::DataOneOf(literals) => {
            assert_eq!(literals.len(), 1);
            assert_eq!(literals[0].language.as_deref(), Some("fr"));
        }
        other => panic!("expected DataOneOf filler, got {other:#?}"),
    }
}

/// Cross-format control: Turtle already builds the restriction correctly —
/// the Functional parser must produce the identical `Literal`.
#[test]
fn turtle_equivalent_restriction_yields_the_same_literal() {
    let turtle = r#"@prefix ex: <http://example.org#> .
@prefix owl: <http://www.w3.org/2002/07/owl#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
ex:dp a owl:DatatypeProperty .
ex:A rdfs:subClassOf [
    a owl:Restriction ;
    owl:onProperty ex:dp ;
    owl:hasValue "v"@en
] .
"#;
    let from_turtle = oxidowl::parsers::parse_turtle(turtle)
        .unwrap_or_else(|e| panic!("turtle parse failed: {e}"));
    let turtle_literal = match &first_subclass(&from_turtle).superclass {
        ClassExpression::DataHasValue { value, .. } => value.clone(),
        other => panic!("expected DataHasValue from turtle, got {other:#?}"),
    };

    let from_functional = parse_ofn(&format!(
        "{HEAD}Ontology(SubClassOf(:A DataHasValue(:dp \"v\"@en)))"
    ));
    let functional_literal = data_has_value_of(&from_functional).1;

    assert_eq!(
        (
            functional_literal.value,
            functional_literal.language,
            functional_literal.datatype.as_ref().map(|u| u.to_string())
        ),
        (
            turtle_literal.value,
            turtle_literal.language,
            turtle_literal.datatype.as_ref().map(|u| u.to_string())
        ),
        "Functional and Turtle disagree on the same language-tagged literal"
    );
}

/// Malformed typed literals must stay loud errors (the shared literal parser
/// used to fall back to an untyped literal when `^^<iri>` did not parse).
#[test]
fn malformed_datatype_after_has_value_still_errors() {
    let result = parse_functional(&format!(
        "{HEAD}Ontology(SubClassOf(:A DataHasValue(:dp \"v\"^^<not an iri>)))"
    ));
    assert!(
        result.is_err(),
        "a malformed datatype must be rejected, got: {result:?}"
    );
}
