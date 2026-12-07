//! B3 — Turtle reader/writer routing tests (F-14 of `docs/OWL2-DL-FIX-PLAN.md`).
//!
//! The legacy statement parser has no whole-graph blank-node index, so
//! `owl:equivalentClass [ owl:onProperty … ]` / `rdfs:subClassOf [ … ]`
//! never became class expressions (the reason
//! `owl2_conformance_extended_tests::test_rdf_turtle_datatype_instance_entailment`
//! was `#[ignore]`d), and the bespoke writer emitted nothing for complex
//! `SubClassOf`. These tests pin the routed path (oxttl → shared
//! `map_rdf_triples`) and the writer.

#[path = "helpers/mod.rs"]
mod helpers;

use helpers::df::DF;
use oxidowl::ontology::*;
use oxidowl::parsers::{parse_str, save_to_string};
use std::collections::BTreeSet;

fn parse_ttl(ttl: &str) -> Ontology {
    parse_str(ttl, OntologyFormat::Turtle).expect("fixture must parse")
}

fn content_keys(ont: &Ontology) -> BTreeSet<String> {
    ont.axioms().iter().map(Axiom::content_key).collect()
}

fn subclass_supers(ont: &Ontology) -> Vec<ClassExpression> {
    ont.axioms()
        .iter()
        .filter_map(|a| match a {
            Axiom::SubClassOf(s) => Some(s.superclass.clone()),
            _ => None,
        })
        .collect()
}

const HEADER: &str = r"
@prefix owl: <http://www.w3.org/2002/07/owl#> .
@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
@prefix : <http://example.org/ont#> .
";

/// The F-15 canary: `owl:equivalentClass [ owl:onProperty :P ;
/// owl:someValuesFrom xsd:int ]` must reconstruct `DataSomeValuesFrom`.
#[test]
fn turtle_maps_blanknode_equivalent_restriction() {
    let ttl = format!(
        "{HEADER}
:A rdf:type owl:Class ;
   owl:equivalentClass [ rdf:type owl:Restriction ;
                         owl:onProperty :P ;
                         owl:someValuesFrom xsd:int ] .
:P rdf:type owl:DatatypeProperty .
"
    );
    let ont = parse_ttl(&ttl);
    let eq = ont
        .axioms()
        .iter()
        .find_map(|a| match a {
            Axiom::EquivalentClasses(e) => Some(e.clone()),
            _ => None,
        })
        .expect("EquivalentClasses axiom");
    assert!(
        eq.classes
            .iter()
            .any(|c| matches!(c, ClassExpression::DataSomeValuesFrom { .. })),
        "expected DataSomeValuesFrom, got {:?}",
        eq.classes
    );
}

/// `rdfs:subClassOf [ … ]` must become a real class expression too.
#[test]
fn turtle_maps_subclassof_blanknode_restriction() {
    let ttl = format!(
        "{HEADER}
:A rdfs:subClassOf [ rdf:type owl:Restriction ;
                      owl:onProperty :p ;
                      owl:someValuesFrom :B ] .
"
    );
    let ont = parse_ttl(&ttl);
    let supers = subclass_supers(&ont);
    assert!(
        supers
            .iter()
            .any(|s| matches!(s, ClassExpression::ObjectSomeValuesFrom { .. })),
        "expected ObjectSomeValuesFrom superclass, got {supers:?}"
    );
}

/// Every legacy Turtle restriction gap from the parity matrix (F-14/F-5):
/// unqualified cardinalities, `owl:onDataRange` data cardinalities, object
/// `owl:hasValue` with an individual filler (never `DataHasValue`),
/// `owl:hasSelf`, and nested fillers.
#[test]
fn turtle_restriction_gap_matrix() {
    // Unqualified cardinalities.
    let ttl = format!(
        "{HEADER}
:A rdfs:subClassOf [ owl:onProperty :p ; owl:minCardinality 1 ] .
:B rdfs:subClassOf [ owl:onProperty :p ; owl:maxCardinality 2 ] .
:C rdfs:subClassOf [ owl:onProperty :p ; owl:cardinality 3 ] .
"
    );
    let ont = parse_ttl(&ttl);
    let supers = subclass_supers(&ont);
    assert!(
        supers.iter().any(|s| matches!(
            s,
            ClassExpression::ObjectMinCardinality { cardinality: 1, .. }
        )),
        "owl:minCardinality missing: {supers:?}"
    );
    assert!(
        supers.iter().any(|s| matches!(
            s,
            ClassExpression::ObjectMaxCardinality { cardinality: 2, .. }
        )),
        "owl:maxCardinality missing: {supers:?}"
    );
    assert!(
        supers.iter().any(|s| matches!(
            s,
            ClassExpression::ObjectExactCardinality { cardinality: 3, .. }
        )),
        "owl:cardinality missing: {supers:?}"
    );

    // Data-qualified cardinality via owl:onDataRange.
    let ttl = format!(
        "{HEADER}
:D rdfs:subClassOf [ owl:onProperty :dp ; owl:onDataRange xsd:int ;
                      owl:minQualifiedCardinality 2 ] .
:dp rdf:type owl:DatatypeProperty .
"
    );
    let ont = parse_ttl(&ttl);
    let supers = subclass_supers(&ont);
    assert!(
        supers.iter().any(|s| matches!(
            s,
            ClassExpression::DataMinCardinality { cardinality: 2, .. }
        )),
        "owl:onDataRange qualified data cardinality missing: {supers:?}"
    );

    // Object owl:hasValue with an individual filler must be ObjectHasValue.
    let ttl = format!(
        "{HEADER}
:E rdfs:subClassOf [ owl:onProperty :p ; owl:hasValue :i ] .
"
    );
    let ont = parse_ttl(&ttl);
    let supers = subclass_supers(&ont);
    assert!(
        supers
            .iter()
            .any(|s| matches!(s, ClassExpression::ObjectHasValue { .. })),
        "object owl:hasValue must be ObjectHasValue, got {supers:?}"
    );
    assert!(
        !supers
            .iter()
            .any(|s| matches!(s, ClassExpression::DataHasValue { .. })),
        "object owl:hasValue must not become DataHasValue: {supers:?}"
    );

    // owl:hasSelf.
    let ttl = format!(
        "{HEADER}
:F rdfs:subClassOf [ owl:onProperty :p ; owl:hasSelf true ] .
"
    );
    let ont = parse_ttl(&ttl);
    let supers = subclass_supers(&ont);
    assert!(
        supers
            .iter()
            .any(|s| matches!(s, ClassExpression::ObjectHasSelf { .. })),
        "owl:hasSelf missing: {supers:?}"
    );

    // Nested/complex filler.
    let ttl = format!(
        "{HEADER}
:G rdfs:subClassOf [ owl:onProperty :p ;
                      owl:someValuesFrom [ owl:intersectionOf ( :A :B ) ] ] .
"
    );
    let ont = parse_ttl(&ttl);
    let supers = subclass_supers(&ont);
    assert!(
        supers.iter().any(|s| matches!(
            s,
            ClassExpression::ObjectSomeValuesFrom { filler, .. }
                if matches!(&**filler, ClassExpression::ObjectIntersectionOf(items) if items.len() == 2)
        )),
        "nested intersection filler missing: {supers:?}"
    );
}

/// The Turtle writer must serialize complex axioms (F-14 step 3) and the
/// result must re-parse to the identical axiom set.
#[test]
fn turtle_writer_emits_complex_subclassof() {
    let df = DF::new();
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            df.class_ce("http://ex.org/A"),
            df.some_values_from(
                df.obj_prop("http://ex.org/p"),
                df.class_ce("http://ex.org/B"),
            ),
        ),
        df.equivalent_classes(vec![
            df.class_ce("http://ex.org/C"),
            df.union_of(vec![
                df.class_ce("http://ex.org/C1"),
                df.class_ce("http://ex.org/C2"),
            ]),
        ]),
    ]);
    df.auto_declare(&mut ont);

    let ttl = save_to_string(&ont, OntologyFormat::Turtle).expect("serialize");
    // The shared writer emits full IRIs (same style as the N3 writer), so
    // match on the local name either way.
    assert!(
        ttl.contains("someValuesFrom"),
        "Turtle writer must emit complex SubClassOf:\n{ttl}"
    );
    assert!(
        ttl.contains("unionOf"),
        "Turtle writer must emit complex EquivalentClasses:\n{ttl}"
    );
    let back = parse_str(&ttl, OntologyFormat::Turtle).expect("re-parse");
    let before = content_keys(&ont);
    let after = content_keys(&back);
    let missing: Vec<&String> = before.difference(&after).collect();
    let extra: Vec<&String> = after.difference(&before).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "Turtle round-trip is not an identity\nmissing ({missing:?})\nextra ({extra:?})"
    );
}

/// Same fix via the shared mapper on the Turtle path: `_:b a owl:Nothing`
/// (W3C `WebOnt-Nothing-001` written as Turtle) must assert membership in
/// the bottom class instead of being swallowed as a "structural marker".
#[test]
fn turtle_bare_owl_nothing_blank_type_is_class_assertion() {
    let ttl = r#"
@prefix owl: <http://www.w3.org/2002/07/owl#> .
@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
[] a owl:Nothing .
"#;
    let ont = parse_ttl(ttl);
    assert!(
        ont.axioms()
            .iter()
            .any(|a| matches!(a, Axiom::ClassAssertion(ca)
            if matches!(&ca.class, ClassExpression::Class(c)
                if c.iri.as_str() == "http://www.w3.org/2002/07/owl#Nothing")
                && matches!(ca.individual, Individual::Anonymous(_)))),
        "Turtle _:b a owl:Nothing must be asserted, got {:?}",
        ont.axioms()
    );
}

/// Turtle path of the same soundness gap: `sameAs` + `AllDifferent` with
/// `owl:distinctMembers` and an rdf:list must be inconsistent (HermiT
/// parity); the `AllDifferent`-alone control stays consistent.
#[test]
fn turtle_alldifferent_distinct_members_soundness() {
    let build = |with_same_as: bool| {
        format!(
            "{HEADER}
:i a owl:NamedIndividual .
:j a owl:NamedIndividual .
{j}
_:d a owl:AllDifferent ; owl:distinctMembers ( :i :j ) .
",
            j = if with_same_as {
                ":i owl:sameAs :j ."
            } else {
                ""
            }
        )
    };

    let parsed = parse_ttl(&build(true));
    assert!(
        parsed
            .axioms()
            .iter()
            .any(|a| matches!(a, Axiom::DifferentIndividuals(d) if d.individuals.len() == 2)),
        "Turtle AllDifferent must map to DifferentIndividuals, got {:?}",
        parsed.axioms()
    );
    let mut r = oxidowl::core::reasoner::Reasoner::new(oxidowl::config::ReasonerConfig::default())
        .expect("reasoner");
    r.load_ontology(parsed).expect("load");
    assert!(
        !r.is_consistent().expect("consistency check"),
        "sameAs + AllDifferent must be inconsistent via the Turtle reader"
    );

    let mut r2 = oxidowl::core::reasoner::Reasoner::new(oxidowl::config::ReasonerConfig::default())
        .expect("reasoner");
    r2.load_ontology(parse_ttl(&build(false))).expect("load");
    assert!(
        r2.is_consistent().expect("consistency check"),
        "AllDifferent alone must stay consistent"
    );
}
