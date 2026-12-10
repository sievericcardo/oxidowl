//! Functional-syntax `ObjectPropertyExpression` parity (E38 follow-up to the
//! HermiT differential audit of 2026-12-09).
//!
//! OWL 2 defines every position below over an `ObjectPropertyExpression`, so
//! `ObjectInverseOf(:p)` is legal in all of them.  The oxidowl functional
//! reader used to accept it only in property hierarchies and class
//! expressions; the E38 fixtures therefore had to be spelled in OWL/XML.
//! These tests pin the accepted matrix, the E38 verdict, the writer round
//! trip, and the named-property / other-format controls.

use std::collections::BTreeSet;

use oxidowl::ontology::axioms::Axiom;
use oxidowl::ontology::{ObjectPropertyExpression, Ontology, OntologyFormat};
use oxidowl::parsers::{parse_functional, parse_str, save_to_string};
use oxidowl::{Reasoner, ReasonerConfig};

const BASE: &str = "http://example.org/e38#";
const ONT: &str = "http://example.org/e38";

fn doc(body: &str) -> String {
    format!("Prefix(:=<{BASE}>) Ontology(<{ONT}> {body})")
}

fn keys(ont: &Ontology) -> BTreeSet<String> {
    ont.axioms().iter().map(Axiom::content_key).collect()
}

fn parse(body: &str) -> Ontology {
    parse_functional(&doc(body))
        .unwrap_or_else(|e| panic!("functional parse failed for `{body}`: {e}"))
}

fn is_consistent(ont: &Ontology) -> bool {
    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner");
    for axiom in ont.axioms() {
        reasoner.add_axiom(axiom.clone()).expect("add axiom");
    }
    reasoner.is_consistent().expect("consistency verdict")
}

fn has_inverse(ont: &Ontology) -> bool {
    let written = save_to_string(ont, OntologyFormat::Functional).expect("serialize");
    written.contains("ObjectInverseOf")
}

// ── E38 semantics: the inverse functionality now actually reaches the ABox ──

#[test]
fn functional_object_property_inverse_ope_parses_and_is_inconsistent() {
    let ont = parse(
        "FunctionalObjectProperty(ObjectInverseOf(:p)) \
         ObjectPropertyAssertion(:p :a :x) \
         ObjectPropertyAssertion(:p :b :x) \
         ClassAssertion(:A :a) \
         ClassAssertion(:B :b) \
         DisjointClasses(:A :B)",
    );
    assert!(ont.axioms().iter().any(|ax| matches!(
        ax,
        Axiom::FunctionalObjectProperty(f) if f.property.is_inverse()
    )));
    assert!(
        !is_consistent(&ont),
        "Functional(inverse(p)) with p(a,x), p(b,x), A(a), B(b), A disjoint B must be inconsistent"
    );
}

#[test]
fn inverse_functional_object_property_inverse_ope_parses_and_is_inconsistent() {
    let ont = parse(
        "InverseFunctionalObjectProperty(ObjectInverseOf(:p)) \
         ObjectPropertyAssertion(:p :a :x) \
         ObjectPropertyAssertion(:p :a :y) \
         ClassAssertion(:A :x) \
         ClassAssertion(:B :y) \
         DisjointClasses(:A :B)",
    );
    assert!(ont.axioms().iter().any(|ax| matches!(
        ax,
        Axiom::InverseFunctionalObjectProperty(f) if f.property.is_inverse()
    )));
    assert!(
        !is_consistent(&ont),
        "InverseFunctional(inverse(p)) is Functional(p), so two p-values of a with disjoint classes must be inconsistent"
    );
}

// ── Reader/writer round trip on its own output ───────────────────────────────

#[test]
fn inverse_ope_functional_syntax_round_trips() {
    let ont = parse(
        "FunctionalObjectProperty(ObjectInverseOf(:p)) \
         InverseFunctionalObjectProperty(ObjectInverseOf(:q)) \
         SubObjectPropertyOf(ObjectInverseOf(:p) :q) \
         EquivalentObjectProperties(ObjectInverseOf(:p) :q) \
         DisjointObjectProperties(ObjectInverseOf(:p) :q) \
         ObjectPropertyDomain(ObjectInverseOf(:p) :A) \
         ObjectPropertyRange(ObjectInverseOf(:p) :A) \
         ObjectPropertyAssertion(ObjectInverseOf(:p) :a :b) \
         NegativeObjectPropertyAssertion(ObjectInverseOf(:q) :a :b) \
         SubClassOf(:A ObjectHasSelf(ObjectInverseOf(:p))) \
         HasKey(:A (ObjectInverseOf(:p)) ())",
    );
    let written = save_to_string(&ont, OntologyFormat::Functional).expect("serialize");
    assert!(
        written.contains("ObjectInverseOf"),
        "writer must emit ObjectInverseOf(...):\n{written}"
    );
    let back = parse_str(&written, OntologyFormat::Functional)
        .unwrap_or_else(|e| panic!("reader rejected its own output: {e}\n{written}"));
    let before = keys(&ont);
    let after = keys(&back);
    let missing: Vec<_> = before.difference(&after).collect();
    let extra: Vec<_> = after.difference(&before).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "round-trip changed axiom content\nmissing: {missing:#?}\nextra: {extra:#?}\n{written}"
    );
}

// ── Valid-position matrix ────────────────────────────────────────────────────

#[test]
fn inverse_ope_accepted_in_every_owl2_ope_position() {
    let accepted: &[(&str, &str)] = &[
        (
            "functional",
            "FunctionalObjectProperty(ObjectInverseOf(:p))",
        ),
        (
            "inverse-functional",
            "InverseFunctionalObjectProperty(ObjectInverseOf(:p))",
        ),
        (
            "transitive",
            "TransitiveObjectProperty(ObjectInverseOf(:p))",
        ),
        ("symmetric", "SymmetricObjectProperty(ObjectInverseOf(:p))"),
        ("reflexive", "ReflexiveObjectProperty(ObjectInverseOf(:p))"),
        (
            "asymmetric",
            "AsymmetricObjectProperty(ObjectInverseOf(:p))",
        ),
        (
            "irreflexive",
            "IrreflexiveObjectProperty(ObjectInverseOf(:p))",
        ),
        (
            "sub-property",
            "SubObjectPropertyOf(ObjectInverseOf(:p) :q)",
        ),
        (
            "sub-property super",
            "SubObjectPropertyOf(:p ObjectInverseOf(:q))",
        ),
        (
            "chain",
            "SubObjectPropertyOf(ObjectPropertyChain(:r :s) ObjectInverseOf(:p))",
        ),
        (
            "equivalent",
            "EquivalentObjectProperties(ObjectInverseOf(:p) :q)",
        ),
        (
            "disjoint",
            "DisjointObjectProperties(ObjectInverseOf(:p) :q)",
        ),
        ("domain", "ObjectPropertyDomain(ObjectInverseOf(:p) :A)"),
        ("range", "ObjectPropertyRange(ObjectInverseOf(:p) :A)"),
        (
            "assertion",
            "ObjectPropertyAssertion(ObjectInverseOf(:p) :a :b)",
        ),
        (
            "negative assertion",
            "NegativeObjectPropertyAssertion(ObjectInverseOf(:p) :a :b)",
        ),
        (
            "some-values",
            "SubClassOf(:A ObjectSomeValuesFrom(ObjectInverseOf(:p) :B))",
        ),
        (
            "all-values",
            "SubClassOf(:A ObjectAllValuesFrom(ObjectInverseOf(:p) :B))",
        ),
        (
            "has-value",
            "SubClassOf(:A ObjectHasValue(ObjectInverseOf(:p) :b))",
        ),
        (
            "has-self",
            "SubClassOf(:A ObjectHasSelf(ObjectInverseOf(:p)))",
        ),
        (
            "min-cardinality",
            "SubClassOf(:A ObjectMinCardinality(1 ObjectInverseOf(:p) :B))",
        ),
        (
            "max-cardinality",
            "SubClassOf(:A ObjectMaxCardinality(1 ObjectInverseOf(:p) :B))",
        ),
        (
            "exact-cardinality",
            "SubClassOf(:A ObjectExactCardinality(1 ObjectInverseOf(:p) :B))",
        ),
        ("has-key", "HasKey(:A (ObjectInverseOf(:p)) ())"),
        (
            "explicit ObjectProperty wrapper",
            "FunctionalObjectProperty(ObjectInverseOf(ObjectProperty(<http://example.org/e38#p>)))",
        ),
    ];

    for (label, axiom) in accepted {
        let ont = parse(axiom);
        assert!(!ont.axioms().is_empty(), "[{label}] no axiom produced");
        assert!(has_inverse(&ont), "[{label}] lost the inverse expression");
    }
}

#[test]
fn inverse_ope_rejected_where_only_a_named_property_is_allowed() {
    let err = parse_functional(&doc("Declaration(ObjectProperty(ObjectInverseOf(:p)))"))
        .expect_err("Declaration(ObjectProperty(...)) takes an IRI, not an OPE");
    let msg = err.to_string();
    assert!(
        msg.contains("ObjectInverseOf") || msg.contains("IRI"),
        "error must name the offending token: {msg}"
    );
}

// ── Controls: named forms, other syntax routes ───────────────────────────────

#[test]
fn named_property_forms_are_unchanged() {
    let ont = parse(
        "Declaration(ObjectProperty(:p)) \
         FunctionalObjectProperty(:p) \
         InverseFunctionalObjectProperty(:p) \
         SubObjectPropertyOf(:p :q) \
         ObjectPropertyAssertion(:p :a :b) \
         ObjectPropertyDomain(:p :A) \
         SubClassOf(:A ObjectSomeValuesFrom(:p :B))",
    );
    assert!(!has_inverse(&ont), "named forms must stay non-inverse");
    assert!(
        ont.axioms().iter().any(|ax| matches!(
            ax,
            Axiom::FunctionalObjectProperty(f)
                if matches!(f.property, ObjectPropertyExpression::ObjectProperty(_))
        )),
        "named functional axiom missing"
    );
}

#[test]
fn owl_xml_and_rdf_xml_routes_are_unchanged() {
    // Full IRIs and no explicit `Prefix(:=...)`: the exported empty prefix is
    // not valid XML (`xmlns:=`), which is an unrelated pre-existing writer
    // limitation of the OWL/XML route.
    let body = format!(
        "FunctionalObjectProperty(<{ONT}#p>) \
         ObjectPropertyAssertion(<{ONT}#p> <{ONT}#a> <{ONT}#x>) \
         ObjectPropertyAssertion(<{ONT}#p> <{ONT}#b> <{ONT}#x>) \
         ClassAssertion(<{ONT}#A> <{ONT}#a>) \
         ClassAssertion(<{ONT}#B> <{ONT}#b>) \
         DisjointClasses(<{ONT}#A> <{ONT}#B>)"
    );
    let ont = parse_functional(&format!("Ontology(<{ONT}> {body})"))
        .unwrap_or_else(|e| panic!("functional control parse failed: {e}"));
    let before = keys(&ont);
    for format in [OntologyFormat::OwlXml, OntologyFormat::RdfXml] {
        let text = save_to_string(&ont, format).expect("serialize");
        let back = parse_str(&text, format)
            .unwrap_or_else(|e| panic!("{format:?} re-parse failed: {e}\n{text}"));
        assert_eq!(before, keys(&back), "{format:?} round-trip changed axioms");
    }
}
