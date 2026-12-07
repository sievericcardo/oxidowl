//! F34: axiom-level `Annotation(...)` children in OWL 2 Functional Syntax.
//!
//! The parser used to *skip* leading `Annotation(...)` sequences
//! (`skip_annotations`), dropping the children — the loss was only visible as a
//! loud error from the horned-owl adapter's 1:1 statement verification. The
//! parser now collects them into each axiom's `annotations` field and the
//! serializer writes them back right after the axiom keyword's `(`.

use oxidowl::adapter::{HornedFunctionalOntology, HornedOwlAdapter};
use oxidowl::ontology::{AnnotationValue, Axiom};
use oxidowl::parsers::{FunctionalSyntaxSerializer, OntologySerializer, parse_functional};

fn parse_ofn(src: &str) -> oxidowl::ontology::Ontology {
    parse_functional(src).unwrap_or_else(|e| panic!("parse failed: {e}\n---\n{src}"))
}

fn serialize(ont: &oxidowl::ontology::Ontology) -> String {
    FunctionalSyntaxSerializer
        .serialize(ont)
        .expect("serialize must succeed")
}

/// The axioms whose annotations are asserted on, keyed by their debug shape
/// minus ids (same normalization `Axiom::content_key` uses).
fn keys(ont: &oxidowl::ontology::Ontology) -> Vec<String> {
    let re = regex::Regex::new(r"\bid: \d+").expect("static regex");
    ont.axioms()
        .iter()
        .map(|a| re.replace_all(&format!("{a:?}"), "id: _").into_owned())
        .collect()
}

const HEAD: &str =
    "Prefix(:=<http://example.org/#>)\nPrefix(rdfs:=<http://www.w3.org/2000/01/rdf-schema#>)\n";

#[test]
fn subclass_of_parses_and_preserves_leading_annotations() {
    let ont = parse_ofn(&format!(
        "{HEAD}Ontology(SubClassOf(Annotation(rdfs:label \"human\") :A :B))"
    ));
    let sub = ont
        .axioms()
        .iter()
        .find_map(|a| match a {
            Axiom::SubClassOf(s) => Some(s),
            _ => None,
        })
        .expect("SubClassOf axiom");
    {
        let a = &sub.annotations;
        assert_eq!(a.len(), 1, "annotations: {a:#?}");
    }
    let ann = &sub.annotations[0];
    assert_eq!(
        ann.property.iri.as_str(),
        "http://www.w3.org/2000/01/rdf-schema#label"
    );
    match &ann.value {
        AnnotationValue::Literal(lit) => {
            assert_eq!(lit.value, "human");
            assert_eq!(lit.language, None);
        }
        other => panic!("expected literal annotation value, got {other:?}"),
    }
    assert!(ann.annotations.is_empty(), "no nested annotations expected");
}

#[test]
fn multiple_annotations_keep_order_and_content() {
    let ont = parse_ofn(&format!(
        "{HEAD}Ontology(
  SubClassOf(
    Annotation(rdfs:label \"first\")
    Annotation(rdfs:comment \"second\")
    :A :B
  )
)"
    ));
    let sub = ont
        .axioms()
        .iter()
        .find_map(|a| match a {
            Axiom::SubClassOf(s) => Some(s),
            _ => None,
        })
        .expect("SubClassOf axiom");
    assert_eq!(sub.annotations.len(), 2);
    let literal = |a: usize| match &sub.annotations[a].value {
        AnnotationValue::Literal(lit) => lit.value.clone(),
        other => panic!("expected literal, got {other:?}"),
    };
    assert_eq!(literal(0), "first");
    assert_eq!(literal(1), "second");
}

#[test]
fn nested_annotations_are_parsed() {
    let ont = parse_ofn(&format!(
        "{HEAD}Ontology(
  SubClassOf(Annotation(Annotation(rdfs:label \"outer\") rdfs:comment \"inner\") :A :B)
)"
    ));
    let sub = ont
        .axioms()
        .iter()
        .find_map(|a| match a {
            Axiom::SubClassOf(s) => Some(s),
            _ => None,
        })
        .expect("SubClassOf axiom");
    assert_eq!(sub.annotations.len(), 1);
    let outer = &sub.annotations[0];
    assert_eq!(outer.annotations.len(), 1, "nested: {outer:#?}");
    match &outer.annotations[0].value {
        AnnotationValue::Literal(lit) => assert_eq!(lit.value, "outer"),
        other => panic!("expected nested literal, got {other:?}"),
    }
}

#[test]
fn annotations_survive_on_several_axiom_kinds() {
    let ont = parse_ofn(&format!(
        "{HEAD}Ontology(
  Declaration(Class(:A))
  EquivalentClasses(Annotation(rdfs:label \"equiv\") :A :B)
  ClassAssertion(Annotation(rdfs:label \"asserted\") :A :inst)
  ObjectPropertyDomain(Annotation(rdfs:label \"domain\") :p :C)
  SubObjectPropertyOf(Annotation(rdfs:label \"chain-head\") :p :q)
  AnnotationAssertion(Annotation(rdfs:label \"meta\") rdfs:comment :A \"has a label\")
  DLSafeRule(
    Annotation(rdfs:label \"rule\")
    Body(ClassAtom(:A Variable(<http://example.org/#x>)))
    Head(ClassAtom(:B Variable(<http://example.org/#x>)))
  )
)"
    ));

    let find = |pred: fn(&Axiom) -> bool| -> Vec<String> {
        ont.axioms()
            .iter()
            .filter(|a| pred(a))
            .flat_map(|a| {
                let anns = match a {
                    Axiom::EquivalentClasses(x) => &x.annotations,
                    Axiom::ClassAssertion(x) => &x.annotations,
                    Axiom::ObjectPropertyDomain(x) => &x.annotations,
                    Axiom::SubObjectPropertyOf(x) => &x.annotations,
                    Axiom::AnnotationAssertion(x) => &x.annotations,
                    Axiom::Rule(x) => &x.annotations,
                    other => panic!("unexpected axiom in filter: {other:?}"),
                };
                anns.iter()
                    .filter_map(|an| match &an.value {
                        AnnotationValue::Literal(lit) => Some(lit.value.clone()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    };

    assert_eq!(
        find(|a| matches!(a, Axiom::EquivalentClasses(_))),
        ["equiv"]
    );
    assert_eq!(
        find(|a| matches!(a, Axiom::ClassAssertion(_))),
        ["asserted"]
    );
    assert_eq!(
        find(|a| matches!(a, Axiom::ObjectPropertyDomain(_))),
        ["domain"]
    );
    assert_eq!(
        find(|a| matches!(a, Axiom::SubObjectPropertyOf(_))),
        ["chain-head"]
    );
    assert_eq!(
        find(|a| matches!(a, Axiom::AnnotationAssertion(_))),
        ["meta"]
    );
    assert_eq!(find(|a| matches!(a, Axiom::Rule(_))), ["rule"]);
}

#[test]
fn round_trip_preserves_annotations_and_leaves_plain_axioms_alone() {
    let src = format!(
        "{HEAD}Ontology(
  Declaration(Class(:A))
  Declaration(Class(:B))
  SubClassOf(Annotation(rdfs:label \"annotated\") :A :B)
  SubClassOf(:B :A)
)"
    );
    let first = parse_ofn(&src);
    let out1 = serialize(&first);
    assert!(
        out1.contains(
            "SubClassOf(Annotation(<http://www.w3.org/2000/01/rdf-schema#label> \"annotated\")"
        ),
        "serialized output must carry the annotation inside the axiom:\n{out1}"
    );
    // The unannotated SubClassOf must serialize exactly as before — no
    // stray spaces or empty annotation slots.
    assert!(
        out1.contains("SubClassOf(<http://example.org/#B> <http://example.org/#A>)"),
        "plain axiom must serialize byte-identically:\n{out1}"
    );

    let second = parse_ofn(&out1);
    assert_eq!(
        keys(&first),
        keys(&second),
        "axiom annotations must survive parse → serialize → parse"
    );
    let out2 = serialize(&second);
    // Compare the axiom block only: the PREFIX header order is a pre-existing
    // HashMap-iteration quirk unrelated to annotations (checked separately by
    // the content-key comparison above).
    fn axiom_block(out: &str) -> Vec<&str> {
        out.lines()
            .filter(|l| l.starts_with("  Declaration") || l.starts_with("  SubClassOf"))
            .collect()
    }
    assert_eq!(
        axiom_block(&out1),
        axiom_block(&out2),
        "axiom serialization must be a fixed point"
    );

    // No cross-contamination: the plain axiom still has zero annotations
    // while the annotated one keeps exactly one.
    let (mut plain_count, mut annotated_count) = (0usize, 0usize);
    for axiom in second.axioms() {
        if let Axiom::SubClassOf(s) = axiom {
            if s.annotations.is_empty() {
                plain_count += 1;
            } else {
                {
                    let a = &s.annotations;
                    assert_eq!(a.len(), 1, "annotations: {a:#?}");
                }
                annotated_count += 1;
            }
        }
    }
    assert_eq!(
        plain_count, 1,
        "the unannotated SubClassOf must keep zero annotations"
    );
    assert_eq!(
        annotated_count, 1,
        "the annotated SubClassOf must keep one annotation"
    );
}

/// F34 headline: the horned-owl adapter serializes with horned's OFN writer
/// and re-parses with ours, erroring on any axiom-count mismatch. An ontology
/// whose axioms carry annotations must convert successfully **and** keep them.
#[test]
fn horned_adapter_preserves_axiom_annotations() -> Result<(), Box<dyn std::error::Error>> {
    let fs = format!(
        "{HEAD}Ontology(<http://example.org/annotated>
  Declaration(Class(:A))
  Declaration(Class(:B))
  Declaration(ObjectProperty(:p))
  SubClassOf(Annotation(rdfs:label \"annotated subclass\") :A :B)
  ObjectPropertyDomain(Annotation(rdfs:comment \"a domain\") :p :B)
  EquivalentClasses(Annotation(rdfs:label \"equiv\") :A :B)
)"
    );

    let reference = parse_functional(&fs)?;

    let horned = horned_owl::io::ofn::reader::read::<
        horned_owl::model::RcStr,
        _,
        horned_owl::ontology::set::SetOntology<horned_owl::model::RcStr>,
        _,
    >(
        &mut fs.as_bytes(),
        horned_owl::io::ParserConfiguration::new(horned_owl::model::Build::new_rc()),
    )?;

    // What horned's own writer emits decides how much can survive: inspect it
    // so a failure below is diagnosable.
    let written = horned.0.write_functional()?;
    assert!(
        written.axiom_statements >= reference.axioms().len(),
        "horned wrote only {} statements for {} axioms",
        written.axiom_statements,
        reference.axioms().len()
    );

    let mut adapter = HornedOwlAdapter::new();
    let converted = adapter
        .convert_basic_ontology::<horned_owl::model::RcStr, horned_owl::model::RcStr, _>(&horned.0)
        .map_err(|e| {
            format!(
                "adapter refused an annotated ontology: {e}\n--- horned wrote ---\n{}",
                written.text
            )
        })?;

    let mut converted_keys = keys(&converted);
    let mut reference_keys = keys(&reference);
    converted_keys.sort();
    reference_keys.sort();
    assert_eq!(
        converted_keys, reference_keys,
        "axiom annotations must survive the horned-owl bridge\n--- horned wrote ---\n{}",
        written.text
    );
    Ok(())
}
