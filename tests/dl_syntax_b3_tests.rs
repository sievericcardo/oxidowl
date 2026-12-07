//! B3 — syntax/round-trip fidelity gate (`docs/OWL2-DL-FIX-PLAN.md` §B3,
//! fixes F-12/F-13 + round-trip item 3).
//!
//! The invariant: for every axiom kind / class expression / data range the
//! model can express, `save → OWL/XML → re-parse` must be an identity on the
//! set of [`Axiom::content_key`]s (parser-minted ids excluded). Any silent
//! loss — an `<!-- Unsupported … -->` comment, a swallowed parse error, or a
//! coerced `xsd:string` data range — fails these tests.

#[path = "helpers/mod.rs"]
mod helpers;

use helpers::df::DF;
use oxidowl::ontology::axioms::*;
use oxidowl::ontology::*;
use oxidowl::parsers::{parse_str, save_to_string};
use std::collections::{BTreeSet, HashSet};

fn content_keys(ont: &Ontology) -> BTreeSet<String> {
    ont.axioms().iter().map(Axiom::content_key).collect()
}

/// Serialize `ont` to OWL/XML, re-parse, and require exact axiom-set identity.
fn owl_xml_roundtrip(ont: &Ontology, label: &str) {
    let xml = save_to_string(ont, OntologyFormat::OwlXml)
        .unwrap_or_else(|e| panic!("[{label}] OWL/XML serialization failed: {e}"));
    assert!(
        !xml.contains("Unsupported"),
        "[{label}] serializer emitted an `Unsupported` marker (silent loss):\n{xml}"
    );
    let back = parse_str(&xml, OntologyFormat::OwlXml)
        .unwrap_or_else(|e| panic!("[{label}] OWL/XML re-parse failed: {e}"));
    let before = content_keys(ont);
    let after = content_keys(&back);
    let missing: Vec<&String> = before.difference(&after).collect();
    let extra: Vec<&String> = after.difference(&before).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "[{label}] OWL/XML round-trip is not an identity\n\
         missing ({}):\n{missing:#?}\nextra ({}):\n{extra:#?}",
        missing.len(),
        extra.len()
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// 1. Comprehensive axiom-kind gate (red-before: fails for the 20 kinds the
//    pre-B3 writer serialized as XML comments / the pre-B3 reader dropped).
// ═══════════════════════════════════════════════════════════════════════════

fn all_axiom_kinds_ontology(df: &DF) -> Ontology {
    let a = df.class_ce("http://ex.org/A");
    let b = df.class_ce("http://ex.org/B");
    let c = df.class_ce("http://ex.org/C");
    let p = df.obj_prop("http://ex.org/p");
    let q = df.obj_prop("http://ex.org/q");
    let r = df.inv_obj_prop("http://ex.org/r");
    let dp = df.data_prop("http://ex.org/dp");
    let dq = df.data_prop("http://ex.org/dq");
    let i1 = df.named("http://ex.org/i1");
    let i2 = df.named("http://ex.org/i2");
    let ann_p = df.annotation_property("http://ex.org/ap");
    let ann_q = df.annotation_property("http://ex.org/ap2");
    let lit = df.typed_literal("5", "http://www.w3.org/2001/XMLSchema#int");

    let mut axioms = vec![
        // Declarations (all six entity kinds).
        df.declaration_axiom(Entity::Class(df.iri("http://ex.org/A"))),
        df.declaration_axiom(Entity::ObjectProperty(df.iri("http://ex.org/p"))),
        df.declaration_axiom(Entity::DataProperty(df.iri("http://ex.org/dp"))),
        df.declaration_axiom(Entity::NamedIndividual(df.iri("http://ex.org/i1"))),
        df.declaration_axiom(Entity::AnnotationProperty(df.iri("http://ex.org/ap"))),
        df.declaration_axiom(Entity::Datatype(df.iri("http://ex.org/myDT"))),
        // Class axioms.
        df.sub_class_of(
            df.some_values_from(p.clone(), b.clone()),
            df.complement_of(df.all_values_from(q.clone(), c.clone())),
        ),
        df.equivalent_classes(vec![
            a.clone(),
            df.min_cardinality(1, p.clone(), df.owl_thing()),
        ]),
        df.disjoint_classes(vec![a.clone(), b.clone(), c.clone()]),
        df.disjoint_union(a.clone(), vec![b.clone(), c.clone()]),
        // Object property axioms.
        df.sub_object_property_of(p.clone(), q.clone()),
        df.sub_object_property_of(
            ObjectPropertyExpression::PropertyChain(vec![p.clone(), q.clone()]),
            r.clone(),
        ),
        df.equivalent_object_properties(vec![p.clone(), q.clone()]),
        df.disjoint_object_properties(vec![p.clone(), q.clone()]),
        df.inverse_object_properties(p.clone(), q.clone()),
        df.object_property_domain(p.clone(), a.clone()),
        df.object_property_range(p.clone(), b.clone()),
        df.functional_object_property(p.clone()),
        df.inverse_functional_object_property(p.clone()),
        df.reflexive_object_property(p.clone()),
        df.irreflexive_object_property(p.clone()),
        df.symmetric_object_property(p.clone()),
        df.asymmetric_object_property(p.clone()),
        df.transitive_object_property(p.clone()),
        // Data property axioms.
        df.sub_data_property_of(dp.clone(), dq.clone()),
        df.equivalent_data_properties(vec![dp.clone(), dq.clone()]),
        df.disjoint_data_properties(vec![dp.clone(), dq.clone()]),
        df.data_property_domain(dp.clone(), a.clone()),
        df.data_property_range(dp.clone(), df.data_range_integer()),
        df.functional_data_property(dp.clone()),
        // Individual axioms.
        df.same_individual(vec![i1.clone(), i2.clone()]),
        df.different_individuals(vec![i1.clone(), i2.clone()]),
        df.class_assertion(df.some_values_from(p.clone(), b.clone()), i1.clone()),
        df.object_property_assertion(r.clone(), i1.clone(), i2.clone()),
        df.data_property_assertion(dp.clone(), i1.clone(), lit.clone()),
        df.negative_object_property_assertion(p.clone(), i1.clone(), i2.clone()),
        df.negative_data_property_assertion(dp.clone(), i1.clone(), lit.clone()),
        // Annotation axioms.
        df.annotation_assertion(ann_p.clone(), df.iri("http://ex.org/A"), "hello"),
        df.annotation_assertion_iri(
            ann_p.clone(),
            df.iri("http://ex.org/A"),
            df.iri("http://ex.org/see"),
        ),
        df.sub_annotation_property_of(ann_p.clone(), ann_q.clone()),
        Axiom::AnnotationPropertyDomain(AnnotationPropertyDomainAxiom {
            id: df.next_id(),
            property: ann_p.clone(),
            domain: a.clone(),
            annotations: vec![],
        }),
        Axiom::AnnotationPropertyRange(AnnotationPropertyRangeAxiom {
            id: df.next_id(),
            property: ann_p.clone(),
            range: df.data_range_integer(),
            annotations: vec![],
        }),
        // HasKey / DatatypeDefinition / Rule.
        df.has_key(a.clone(), vec![p.clone()], vec![dp.clone()]),
        Axiom::DatatypeDefinition(oxidowl::ontology::datatypes::DatatypeDefinitionAxiom {
            id: df.next_id(),
            datatype: df.iri("http://ex.org/myDT"),
            data_range: df.data_range_restriction(
                &df.iri("http://www.w3.org/2001/XMLSchema#integer"),
                vec![(
                    df.iri("http://www.w3.org/2001/XMLSchema#minInclusive"),
                    df.int_literal(0),
                )],
            ),
            annotations: vec![],
        }),
        Axiom::Rule(SWRLRuleAxiom::new(
            df.next_id(),
            SWRLRule::new(
                vec![SWRLAtom::ClassAtom {
                    predicate: df.class_ce("http://ex.org/B"),
                    argument: SWRLIArgument::Variable(SWRLVariable {
                        iri: df.iri("http://ex.org#x"),
                    }),
                }],
                vec![SWRLAtom::ClassAtom {
                    predicate: df.class_ce("http://ex.org/A"),
                    argument: SWRLIArgument::Variable(SWRLVariable {
                        iri: df.iri("http://ex.org#x"),
                    }),
                }],
            ),
        )),
    ];

    // One axiom carrying an axiom-level annotation (the OWL/XML `<Annotation>`
    // child form).
    let mut annotated = df.sub_class_of(a.clone(), b.clone());
    if let Axiom::SubClassOf(sca) = &mut annotated {
        sca.annotations.push(df.rdfs_label("annotated subclass"));
    }
    axioms.push(annotated);

    df.build_ontology(axioms)
}

#[test]
fn owl_xml_roundtrip_identity_all_axiom_kinds() {
    let df = DF::new();
    let ont = all_axiom_kinds_ontology(&df);
    // Sanity: every Axiom variant is represented (38 kinds).
    let kinds: HashSet<_> = ont.axioms().iter().map(|a| a.axiom_type()).collect();
    assert_eq!(
        kinds.len(),
        38,
        "fixture must cover every axiom kind (got {}): {kinds:?}",
        kinds.len()
    );
    owl_xml_roundtrip(&ont, "all-axiom-kinds");
}

// ═══════════════════════════════════════════════════════════════════════════
// 2. Class-expression + data-range identity (every constructor, incl. nesting)
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn owl_xml_roundtrip_identity_every_class_expression_and_data_range() {
    let df = DF::new();
    let p = df.obj_prop("http://ex.org/p");
    let inv = df.inv_obj_prop("http://ex.org/r");
    let dp = df.data_prop("http://ex.org/dp");
    let a = df.class_ce("http://ex.org/A");
    let b = df.class_ce("http://ex.org/B");
    let ind = df.named("http://ex.org/i1");

    let expressions: Vec<ClassExpression> = vec![
        a.clone(),
        df.intersection_of(vec![a.clone(), b.clone()]),
        df.union_of(vec![a.clone(), b.clone()]),
        df.complement_of(a.clone()),
        df.one_of(vec![ind.clone(), df.named("http://ex.org/i2")]),
        df.some_values_from(p.clone(), b.clone()),
        df.all_values_from(p.clone(), b.clone()),
        df.has_value(p.clone(), ind.clone()),
        df.has_self(p.clone()),
        // Qualified + unqualified cardinalities (filler always emitted).
        df.min_cardinality(1, p.clone(), df.owl_thing()),
        df.max_cardinality(2, p.clone(), b.clone()),
        df.exact_cardinality(
            3,
            inv.clone(),
            df.intersection_of(vec![a.clone(), b.clone()]),
        ),
        // Data restrictions.
        df.data_some_values_from(dp.clone(), df.data_range_integer()),
        df.data_all_values_from(
            dp.clone(),
            df.data_range_union_of(vec![
                df.data_range_integer(),
                df.data_range_dt("http://www.w3.org/2001/XMLSchema#string"),
            ]),
        ),
        df.data_has_value(dp.clone(), df.int_literal(7)),
        ClassExpression::DataMinCardinality {
            property: dp.clone(),
            cardinality: 1,
            filler: df.top_datatype(),
        },
        ClassExpression::DataMaxCardinality {
            property: dp.clone(),
            cardinality: 2,
            filler: df.data_range_integer(),
        },
        ClassExpression::DataExactCardinality {
            property: dp.clone(),
            cardinality: 3,
            filler: df.data_range_complement_of(df.data_range_integer()),
        },
        // Nesting: restriction over an intersection with an inverse property.
        df.some_values_from(
            inv.clone(),
            df.complement_of(df.min_cardinality(2, p.clone(), b.clone())),
        ),
    ];

    let data_ranges: Vec<DataRange> = vec![
        df.data_range_integer(),
        df.top_datatype(),
        df.data_range_intersection_of(vec![
            df.data_range_integer(),
            df.data_range_dt("http://www.w3.org/2001/XMLSchema#string"),
        ]),
        df.data_range_union_of(vec![df.data_range_integer(), df.data_range_boolean()]),
        df.data_range_complement_of(df.data_range_integer()),
        df.data_range_one_of(vec![df.int_literal(1), df.int_literal(2)]),
        df.data_range_restriction(
            &df.iri("http://www.w3.org/2001/XMLSchema#integer"),
            vec![
                (
                    df.iri("http://www.w3.org/2001/XMLSchema#minInclusive"),
                    df.int_literal(0),
                ),
                (
                    df.iri("http://www.w3.org/2001/XMLSchema#maxInclusive"),
                    df.int_literal(10),
                ),
            ],
        ),
    ];

    let mut axioms: Vec<Axiom> = Vec::new();
    for (n, ce) in expressions.into_iter().enumerate() {
        axioms.push(df.sub_class_of(df.class_ce(format!("http://ex.org/C{n}")), ce));
    }
    for (n, dr) in data_ranges.into_iter().enumerate() {
        axioms.push(df.data_property_range(dp.clone(), dr.clone()));
        // also use the range as a data restriction filler
        axioms.push(df.sub_class_of(
            df.class_ce(format!("http://ex.org/D{n}")),
            df.data_some_values_from(dp.clone(), dr),
        ));
    }

    let ont = df.build_ontology(axioms);
    owl_xml_roundtrip(&ont, "class-expressions-data-ranges");
}

// ═══════════════════════════════════════════════════════════════════════════
// 3. Ontology-level fidelity: imports, versionIRI, ontology annotations
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn owl_xml_roundtrip_preserves_imports_version_and_ontology_annotations() {
    let df = DF::new();
    let mut ont = df.build_ontology_with_iri(
        "http://ex.org/ont",
        vec![df.sub_class_of(
            df.class_ce("http://ex.org/A"),
            df.class_ce("http://ex.org/B"),
        )],
    );
    ont.id.version_iri = Some(IRI::new("http://ex.org/ont/v1"));
    ont.imports.push(ImportsDeclaration {
        imported_ontology_iri: IRI::new("http://ex.org/imported"),
    });
    ont.annotations.push(Annotation::new(
        df.annotation_property("http://ex.org/label"),
        AnnotationValue::Literal(df.literal("an ontology")),
        vec![],
    ));

    let xml = save_to_string(&ont, OntologyFormat::OwlXml).expect("serialize");
    let back = parse_str(&xml, OntologyFormat::OwlXml).expect("reparse");
    assert_eq!(
        back.id.version_iri,
        Some(IRI::new("http://ex.org/ont/v1")),
        "versionIRI lost"
    );
    assert_eq!(
        back.imports.len(),
        1,
        "Import declaration lost: {:#?}",
        back.imports
    );
    assert_eq!(
        back.imports[0].imported_ontology_iri,
        IRI::new("http://ex.org/imported")
    );
    assert_eq!(
        back.annotations.len(),
        1,
        "ontology annotation lost: {:#?}",
        back.annotations
    );
    assert_eq!(
        back.annotations[0].value,
        AnnotationValue::Literal(df.literal("an ontology"))
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// 4. Reader fixtures (literal XML in → asserted variant out)
// ═══════════════════════════════════════════════════════════════════════════

fn parse_fixture(body: &str) -> Ontology {
    let xml = format!(
        "<?xml version=\"1.0\"?>\n<Ontology xmlns=\"http://www.w3.org/2002/07/owl#\">{body}</Ontology>"
    );
    parse_str(&xml, OntologyFormat::OwlXml).expect("fixture must parse")
}

fn find_equivalent_second(ont: &Ontology) -> ClassExpression {
    ont.axioms()
        .iter()
        .find_map(|a| match a {
            Axiom::EquivalentClasses(eq) if eq.classes.len() == 2 => Some(eq.classes[1].clone()),
            _ => None,
        })
        .expect("Expected an EquivalentClasses axiom")
}

#[test]
fn owl_xml_reads_has_value_and_cardinality() {
    let ont = parse_fixture(
        r#"
        <Declaration><Class IRI="http://ex.org/A"/></Declaration>
        <EquivalentClasses>
          <Class IRI="http://ex.org/A"/>
          <ObjectHasValue>
            <ObjectProperty IRI="http://ex.org/p"/>
            <NamedIndividual IRI="http://ex.org/i"/>
          </ObjectHasValue>
        </EquivalentClasses>"#,
    );
    assert!(matches!(
        find_equivalent_second(&ont),
        ClassExpression::ObjectHasValue { .. }
    ));

    let ont = parse_fixture(
        r#"
        <EquivalentClasses>
          <Class IRI="http://ex.org/A"/>
          <ObjectMinCardinality cardinality="2">
            <ObjectProperty IRI="http://ex.org/p"/>
            <Class IRI="http://ex.org/B"/>
          </ObjectMinCardinality>
        </EquivalentClasses>"#,
    );
    match find_equivalent_second(&ont) {
        ClassExpression::ObjectMinCardinality {
            cardinality,
            filler,
            ..
        } => {
            assert_eq!(cardinality, 2);
            assert_eq!(
                *filler,
                ClassExpression::Class(Class::new(IRI::new("http://ex.org/B")))
            );
        }
        other => panic!("expected ObjectMinCardinality, got {other:?}"),
    }

    // Unqualified cardinality → owl:Thing filler; ObjectHasSelf.
    let ont = parse_fixture(
        r#"
        <SubClassOf>
          <Class IRI="http://ex.org/A"/>
          <ObjectExactCardinality cardinality="1">
            <ObjectProperty IRI="http://ex.org/p"/>
          </ObjectExactCardinality>
        </SubClassOf>
        <SubClassOf>
          <Class IRI="http://ex.org/B"/>
          <ObjectHasSelf><ObjectProperty IRI="http://ex.org/p"/></ObjectHasSelf>
        </SubClassOf>"#,
    );
    let subs: Vec<_> = ont
        .axioms()
        .iter()
        .filter_map(|a| match a {
            Axiom::SubClassOf(s) => Some(s.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(subs.len(), 2);
    match &subs[0].superclass {
        ClassExpression::ObjectExactCardinality {
            cardinality,
            filler,
            ..
        } => {
            assert_eq!(*cardinality, 1);
            assert_eq!(
                **filler,
                ClassExpression::Class(Class::new(IRI::new("http://www.w3.org/2002/07/owl#Thing")))
            );
        }
        other => panic!("expected ObjectExactCardinality, got {other:?}"),
    }
    assert!(matches!(
        subs[1].superclass,
        ClassExpression::ObjectHasSelf { .. }
    ));

    // Data restrictions: DataHasValue + data cardinality with onDataRange.
    let ont = parse_fixture(
        r#"
        <SubClassOf>
          <Class IRI="http://ex.org/A"/>
          <DataHasValue>
            <DataProperty IRI="http://ex.org/dp"/>
            <Literal datatypeIRI="http://www.w3.org/2001/XMLSchema#int">5</Literal>
          </DataHasValue>
        </SubClassOf>
        <SubClassOf>
          <Class IRI="http://ex.org/B"/>
          <DataMaxCardinality cardinality="1">
            <DataProperty IRI="http://ex.org/dp"/>
            <Datatype IRI="http://www.w3.org/2001/XMLSchema#int"/>
          </DataMaxCardinality>
        </SubClassOf>"#,
    );
    let subs: Vec<_> = ont
        .axioms()
        .iter()
        .filter_map(|a| match a {
            Axiom::SubClassOf(s) => Some(s.superclass.clone()),
            _ => None,
        })
        .collect();
    assert!(matches!(subs[0], ClassExpression::DataHasValue { .. }));
    match &subs[1] {
        ClassExpression::DataMaxCardinality { filler, .. } => assert_eq!(
            *filler,
            DataRange::Datatype(IRI::new("http://www.w3.org/2001/XMLSchema#int"))
        ),
        other => panic!("expected DataMaxCardinality, got {other:?}"),
    }
}

#[test]
fn owl_xml_reads_data_ranges() {
    // DatatypeRestriction with facets — the pre-B3 reader coerced this to
    // xsd:string.
    let ont = parse_fixture(
        r#"
        <DataPropertyRange>
          <DataProperty IRI="http://ex.org/dp"/>
          <DatatypeRestriction>
            <Datatype IRI="http://www.w3.org/2001/XMLSchema#integer"/>
            <FacetRestriction facet="http://www.w3.org/2001/XMLSchema#minInclusive">
              <Literal datatypeIRI="http://www.w3.org/2001/XMLSchema#integer">0</Literal>
            </FacetRestriction>
          </DatatypeRestriction>
        </DataPropertyRange>"#,
    );
    let range = ont
        .axioms()
        .iter()
        .find_map(|a| match a {
            Axiom::DataPropertyRange(r) => Some(r.range.clone()),
            _ => None,
        })
        .expect("DataPropertyRange axiom");
    match range {
        DataRange::DatatypeRestriction {
            datatype,
            restrictions,
        } => {
            assert_eq!(
                datatype,
                IRI::new("http://www.w3.org/2001/XMLSchema#integer")
            );
            assert_eq!(restrictions.len(), 1);
            assert_eq!(
                restrictions[0].facet,
                IRI::new("http://www.w3.org/2001/XMLSchema#minInclusive")
            );
            assert_eq!(restrictions[0].value.value, "0");
        }
        other => panic!("expected DatatypeRestriction, got {other:?}"),
    }

    // DataIntersectionOf / DataComplementOf / DataOneOf as a filler.
    let ont = parse_fixture(
        r#"
        <SubClassOf>
          <Class IRI="http://ex.org/A"/>
          <DataSomeValuesFrom>
            <DataProperty IRI="http://ex.org/dp"/>
            <DataIntersectionOf>
              <Datatype IRI="http://www.w3.org/2001/XMLSchema#integer"/>
              <DataComplementOf>
                <DataOneOf>
                  <Literal datatypeIRI="http://www.w3.org/2001/XMLSchema#integer">1</Literal>
                </DataOneOf>
              </DataComplementOf>
            </DataIntersectionOf>
          </DataSomeValuesFrom>
        </SubClassOf>"#,
    );
    match find_equivalent_second_or_subclass(&ont) {
        ClassExpression::DataSomeValuesFrom { filler, .. } => match filler {
            DataRange::DataIntersectionOf(ranges) => {
                assert_eq!(ranges.len(), 2);
                assert!(matches!(ranges[1], DataRange::DataComplementOf(_)));
            }
            other => panic!("expected DataIntersectionOf, got {other:?}"),
        },
        other => panic!("expected DataSomeValuesFrom, got {other:?}"),
    }
}

/// Second operand of the (single) `EquivalentClasses` axiom, or the
/// superclass of the (single) `SubClassOf` axiom — whichever the fixture used.
fn find_equivalent_second_or_subclass(ont: &Ontology) -> ClassExpression {
    if let Some(ce) = ont.axioms().iter().find_map(|a| match a {
        Axiom::EquivalentClasses(eq) => eq.classes.get(1).cloned(),
        _ => None,
    }) {
        return ce;
    }
    ont.axioms()
        .iter()
        .find_map(|a| match a {
            Axiom::SubClassOf(s) => Some(s.superclass.clone()),
            _ => None,
        })
        .expect("Expected a class axiom")
}

#[test]
fn owl_xml_reads_property_chain() {
    let ont = parse_fixture(
        r#"
        <Declaration><ObjectProperty IRI="http://ex.org/p"/></Declaration>
        <SubObjectPropertyOf>
          <ObjectPropertyChain>
            <ObjectProperty IRI="http://ex.org/p"/>
            <ObjectProperty IRI="http://ex.org/q"/>
            <ObjectProperty IRI="http://ex.org/r"/>
          </ObjectPropertyChain>
          <ObjectProperty IRI="http://ex.org/s"/>
        </SubObjectPropertyOf>"#,
    );
    let chain = ont
        .axioms()
        .iter()
        .find_map(|a| match a {
            Axiom::SubObjectPropertyOf(s) => Some(s.clone()),
            _ => None,
        })
        .expect("SubObjectPropertyOf axiom");
    match chain.sub_property {
        ObjectPropertyExpression::PropertyChain(props) => {
            assert_eq!(props.len(), 3);
        }
        other => panic!("expected PropertyChain, got {other:?}"),
    }
    assert_eq!(
        chain.super_property,
        ObjectPropertyExpression::ObjectProperty(ObjectProperty {
            iri: IRI::new("http://ex.org/s")
        })
    );
}

#[test]
fn owl_xml_reads_annotation_axioms_and_imports() {
    let ont = parse_fixture(
        r#"
        <Declaration><AnnotationProperty IRI="http://ex.org/ap"/></Declaration>
        <AnnotationAssertion>
          <AnnotationProperty IRI="http://ex.org/ap"/>
          <IRI>http://ex.org/A</IRI>
          <Literal>label value</Literal>
        </AnnotationAssertion>
        <SubAnnotationPropertyOf>
          <AnnotationProperty IRI="http://ex.org/ap"/>
          <AnnotationProperty IRI="http://ex.org/ap2"/>
        </SubAnnotationPropertyOf>
        <AnnotationPropertyDomain>
          <AnnotationProperty IRI="http://ex.org/ap"/>
          <Class IRI="http://ex.org/A"/>
        </AnnotationPropertyDomain>
        <AnnotationPropertyRange>
          <AnnotationProperty IRI="http://ex.org/ap"/>
          <Datatype IRI="http://www.w3.org/2001/XMLSchema#string"/>
        </AnnotationPropertyRange>
        <DatatypeDefinition>
          <Datatype IRI="http://ex.org/myDT"/>
          <Datatype IRI="http://www.w3.org/2001/XMLSchema#integer"/>
        </DatatypeDefinition>"#,
    );
    let types: HashSet<_> = ont.axioms().iter().map(|a| a.axiom_type()).collect();
    for expected in [
        AxiomType::AnnotationAssertion,
        AxiomType::SubAnnotationPropertyOf,
        AxiomType::AnnotationPropertyDomain,
        AxiomType::AnnotationPropertyRange,
        AxiomType::DatatypeDefinition,
        AxiomType::Declaration,
    ] {
        assert!(types.contains(&expected), "missing {expected:?}");
    }
    let aa = ont
        .axioms()
        .iter()
        .find_map(|a| match a {
            Axiom::AnnotationAssertion(x) => Some(x.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        aa.subject,
        AnnotationSubject::IRI(IRI::new("http://ex.org/A"))
    );
    assert_eq!(
        aa.value,
        AnnotationValue::Literal(Literal::new("label value".into()))
    );
}

#[test]
fn owl_xml_reads_rules() {
    let ont = parse_fixture(
        r#"
        <DLSafeRule>
          <Body>
            <ClassAtom>
              <Class IRI="http://ex.org/A"/>
              <Variable IRI="http://ex.org#x"/>
            </ClassAtom>
          </Body>
          <Head>
            <ClassAtom>
              <Class IRI="http://ex.org/B"/>
              <Variable IRI="http://ex.org#x"/>
            </ClassAtom>
          </Head>
        </DLSafeRule>"#,
    );
    let rule = ont
        .axioms()
        .iter()
        .find_map(|a| match a {
            Axiom::Rule(r) => Some(r.clone()),
            _ => None,
        })
        .expect("Rule axiom");
    assert_eq!(rule.rule.body.len(), 1);
    assert_eq!(rule.rule.head.len(), 1);
    assert!(rule.rule.is_safe());
}

#[test]
fn owl_xml_reads_negative_assertions() {
    // Regression guard (F-04, B1) — kept green by the B3 dispatch rewrite.
    let ont = parse_fixture(
        r#"
        <NegativeObjectPropertyAssertion>
          <sourceIndividual><NamedIndividual IRI="http://ex.org/i1"/></sourceIndividual>
          <assertionProperty><ObjectProperty IRI="http://ex.org/p"/></assertionProperty>
          <targetIndividual><NamedIndividual IRI="http://ex.org/i2"/></targetIndividual>
        </NegativeObjectPropertyAssertion>
        <NegativeDataPropertyAssertion>
          <sourceIndividual><NamedIndividual IRI="http://ex.org/i1"/></sourceIndividual>
          <assertionProperty><DataProperty IRI="http://ex.org/dp"/></assertionProperty>
          <targetValue><Literal datatypeIRI="http://www.w3.org/2001/XMLSchema#int">5</Literal></targetValue>
        </NegativeDataPropertyAssertion>"#,
    );
    assert!(
        ont.axioms()
            .iter()
            .any(|a| matches!(a, Axiom::NegativeObjectPropertyAssertion(_)))
    );
    assert!(
        ont.axioms()
            .iter()
            .any(|a| matches!(a, Axiom::NegativeDataPropertyAssertion(_)))
    );
}

#[test]
fn owl_xml_reads_anonymous_individuals() {
    let ont = parse_fixture(
        r#"
        <ClassAssertion>
          <Class IRI="http://ex.org/A"/>
          <AnonymousIndividual nodeID="b0"/>
        </ClassAssertion>
        <SameIndividual>
          <AnonymousIndividual nodeID="b0"/>
          <NamedIndividual IRI="http://ex.org/i1"/>
        </SameIndividual>"#,
    );
    let ca = ont
        .axioms()
        .iter()
        .find_map(|a| match a {
            Axiom::ClassAssertion(x) => Some(x.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        ca.individual,
        Individual::Anonymous(AnonymousIndividual { id: "b0".into() })
    );
    let si = ont
        .axioms()
        .iter()
        .find_map(|a| match a {
            Axiom::SameIndividual(x) => Some(x.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(si.individuals.len(), 2);
    assert_eq!(
        si.individuals[0],
        Individual::Anonymous(AnonymousIndividual { id: "b0".into() })
    );
}

/// A malformed/unknown data range must be a loud error — the pre-B3 reader
/// silently returned `xsd:string` for every non-`Datatype` element.
#[test]
fn owl_xml_unknown_data_range_is_an_error_not_a_coercion() {
    let xml = "<?xml version=\"1.0\"?>\n\
        <Ontology xmlns=\"http://www.w3.org/2002/07/owl#\">\
        <DataPropertyRange>\
        <DataProperty IRI=\"http://ex.org/dp\"/>\
        <NotADataRange/>\
        </DataPropertyRange>\
        </Ontology>";
    let result = parse_str(xml, OntologyFormat::OwlXml);
    match result {
        Err(_) => {}
        Ok(ont) => {
            // If it parses, it must NOT have coerced the range to xsd:string.
            let coerced = ont.axioms().iter().any(|a| {
                matches!(a, Axiom::DataPropertyRange(r)
                    if r.range == DataRange::Datatype(IRI::new("http://www.w3.org/2001/XMLSchema#string")))
            });
            assert!(
                !coerced,
                "unknown data range was silently coerced to xsd:string"
            );
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// 5. Shared RDF→OWL mapper gaps (B3 F-16 / F-17)
// ═══════════════════════════════════════════════════════════════════════════

use oxidowl::parsers::rdf_to_owl::map_rdf_triples;
use oxidowl::semantics::{RdfTerm, Triple as RdfTriple};

fn iri_term(s: &str) -> RdfTerm {
    RdfTerm::Iri(url::Url::parse(s).expect("valid IRI"))
}

fn bnode_term(id: &str) -> RdfTerm {
    RdfTerm::BlankNode(id.to_string())
}

fn triple(s: RdfTerm, p: &str, o: RdfTerm) -> RdfTriple {
    RdfTriple {
        subject: s,
        predicate: iri_term(p),
        object: o,
    }
}

const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const OWL: &str = "http://www.w3.org/2002/07/owl#";
const RDFS: &str = "http://www.w3.org/2000/01/rdf-schema#";
const RDF_FIRST: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#first";
const RDF_REST: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#rest";
const RDF_NIL: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#nil";
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

/// F-16: `_:x rdf:type owl:AllDisjointClasses ; owl:members ( C1 C2 C3 )`
/// must become ONE `DisjointClasses` axiom with three operands.
#[test]
fn nary_disjoint_classes_via_members_rdf_map() {
    // rdf:list ( C1 C2 C3 )
    let triples = vec![
        triple(bnode_term("l1"), RDF_FIRST, iri_term("http://ex.org/C1")),
        triple(bnode_term("l1"), RDF_REST, bnode_term("l2")),
        triple(bnode_term("l2"), RDF_FIRST, iri_term("http://ex.org/C2")),
        triple(bnode_term("l2"), RDF_REST, bnode_term("l3")),
        triple(bnode_term("l3"), RDF_FIRST, iri_term("http://ex.org/C3")),
        triple(bnode_term("l3"), RDF_REST, iri_term(RDF_NIL)),
        // _:d a owl:AllDisjointClasses ; owl:members ( … )
        triple(
            bnode_term("d"),
            RDF_TYPE,
            iri_term(&format!("{OWL}AllDisjointClasses")),
        ),
        triple(bnode_term("d"), &format!("{OWL}members"), bnode_term("l1")),
    ];
    let mut ont = Ontology::new();
    map_rdf_triples(&triples, &mut ont).expect("map");
    let dc: Vec<_> = ont
        .axioms()
        .iter()
        .filter(|a| matches!(a, Axiom::DisjointClasses(_)))
        .collect();
    assert_eq!(dc.len(), 1, "exactly one DisjointClasses axiom, got {dc:?}");
    if let Axiom::DisjointClasses(d) = dc[0] {
        assert_eq!(
            d.classes.len(),
            3,
            "n-ary DisjointClasses must keep 3 operands, got {:?}",
            d.classes
        );
    }
    // No spurious assertion from `owl:members`.
    assert!(
        !ont.axioms().iter().any(|a| matches!(
            a,
            Axiom::ObjectPropertyAssertion(o)
                if o.property.to_string().contains("members")
        )),
        "owl:members must never become a property assertion"
    );
}

/// F-16 parse-side: the same pattern written as Turtle / JSON-LD.
#[test]
fn nary_disjoint_classes_survives_turtle_and_jsonld() {
    let ttl = format!(
        r#"
@prefix owl: <{OWL}> .
@prefix : <http://ex.org/> .
:C1 a owl:Class .
:C2 a owl:Class .
:C3 a owl:Class .
_:d a owl:AllDisjointClasses ;
   owl:members ( :C1 :C2 :C3 ) .
"#
    );
    let ont = parse_str(&ttl, OntologyFormat::Turtle).expect("turtle parses");
    let dc: Vec<_> = ont
        .axioms()
        .iter()
        .filter(|a| matches!(a, Axiom::DisjointClasses(d) if d.classes.len() == 3))
        .collect();
    assert_eq!(
        dc.len(),
        1,
        "Turtle must yield one 3-operand DisjointClasses: {dc:?}"
    );

    let jsonld = format!(
        r#"{{
  "@context": {{"owl": "{OWL}", "ex": "http://ex.org/"}},
  "@graph": [
    {{"@id": "ex:C1", "@type": "owl:Class"}},
    {{"@id": "ex:C2", "@type": "owl:Class"}},
    {{"@id": "ex:C3", "@type": "owl:Class"}},
    {{"@id": "_:d", "@type": "owl:AllDisjointClasses",
      "owl:members": {{"@list": [{{"@id": "ex:C1"}}, {{"@id": "ex:C2"}}, {{"@id": "ex:C3"}}]}}}}
  ]
}}"#
    );
    let ont = parse_str(&jsonld, OntologyFormat::JsonLd).expect("jsonld parses");
    let dc: Vec<_> = ont
        .axioms()
        .iter()
        .filter(|a| matches!(a, Axiom::DisjointClasses(d) if d.classes.len() == 3))
        .collect();
    assert_eq!(
        dc.len(),
        1,
        "JSON-LD must yield one 3-operand DisjointClasses: {dc:?}"
    );
}

/// F-17: a key data property declared only inside the document must land in
/// `data_properties`; an item declared as NEITHER property kind must be
/// skipped with a warning instead of guessed into `object_properties`.
#[test]
fn haskey_property_classification_survives_rdf_map() {
    let ttl = format!(
        r#"
@prefix owl: <{OWL}> .
@prefix : <http://ex.org/> .
:C a owl:Class .
:dp a owl:DatatypeProperty .
:op a owl:ObjectProperty .
:C owl:hasKey ( :dp :op ) .
:C2 a owl:Class .
:C2 owl:hasKey ( :undeclared ) .
"#
    );
    let ont = parse_str(&ttl, OntologyFormat::Turtle).expect("turtle parses");
    let keys: Vec<_> = ont
        .axioms()
        .iter()
        .filter_map(|a| match a {
            Axiom::HasKey(h) => Some(h.clone()),
            _ => None,
        })
        .collect();
    let with_dp = keys
        .iter()
        .find(|h| {
            h.data_properties
                .iter()
                .any(|p| p.to_string().contains("/dp"))
                || h.object_properties
                    .iter()
                    .any(|p| p.to_string().contains("/dp"))
        })
        .expect("HasKey with :dp");
    assert!(
        with_dp
            .data_properties
            .iter()
            .any(|p| p.to_string().contains("/dp")),
        ":dp must be classified as a DATA key, got data={:?} object={:?}",
        with_dp.data_properties,
        with_dp.object_properties
    );
    assert!(
        with_dp
            .object_properties
            .iter()
            .any(|p| p.to_string().contains("/op")),
        ":op must stay an OBJECT key, got {:?}",
        with_dp.object_properties
    );

    // The axiom itself survives, but the undeclared item is skipped — it
    // must appear in NEITHER key kind (never guessed into object_properties).
    let undeclared = keys
        .iter()
        .find(|h| format!("{:?}", h.class).contains("ex.org/C2"))
        .expect("HasKey axiom for :C2 present even when its key item is skipped");
    assert!(
        undeclared.object_properties.is_empty() && undeclared.data_properties.is_empty(),
        "an undeclared key item must be skipped, not guessed: object={:?} data={:?}",
        undeclared.object_properties,
        undeclared.data_properties
    );
}

/// F-17: `:D owl:equivalentDatatype [ … ]` must rebuild the defining range.
#[test]
fn datatype_definition_survives_rdf_map() {
    let ttl = format!(
        r#"
@prefix owl: <{OWL}> .
@prefix xsd: <{XSD}> .
@prefix : <http://ex.org/> .
:MyDT owl:equivalentDatatype [
   owl:onDatatype xsd:integer ;
   owl:withRestrictions ( [ xsd:minInclusive "0"^^xsd:integer ] )
] .
"#
    );
    let ont = parse_str(&ttl, OntologyFormat::Turtle).expect("turtle parses");
    let dd: Vec<_> = ont
        .axioms()
        .iter()
        .filter(|a| matches!(a, Axiom::DatatypeDefinition(_)))
        .collect();
    assert_eq!(
        dd.len(),
        1,
        "expected one DatatypeDefinition, got {dd:?} (axioms: {:?})",
        ont.axioms()
    );
    if let Axiom::DatatypeDefinition(d) = dd[0] {
        assert!(
            matches!(d.data_range, DataRange::DatatypeRestriction { .. }),
            "defining range must be the restriction, got {:?}",
            d.data_range
        );
    }
    // No spurious property assertion from the structural predicate.
    assert!(
        !ont.axioms().iter().any(|a| matches!(
            a,
            Axiom::ObjectPropertyAssertion(o)
                if o.property.to_string().contains("equivalentDatatype")
        )),
        "owl:equivalentDatatype must not become a property assertion"
    );
}

/// Annotation-property hierarchy/domain/range must map to the annotation
/// axiom kinds, not to their object-property twins.
#[test]
fn annotation_property_hierarchy_and_domain_range_survive_rdf_map() {
    let ttl = format!(
        r#"
@prefix owl: <{OWL}> .
@prefix rdfs: <{RDFS}> .
@prefix xsd: <{XSD}> .
@prefix : <http://ex.org/> .
:ap a owl:AnnotationProperty .
:ap2 a owl:AnnotationProperty .
:ap rdfs:subPropertyOf :ap2 .
:ap rdfs:domain :C .
:ap rdfs:range xsd:string .
:C a owl:Class .
"#
    );
    let ont = parse_str(&ttl, OntologyFormat::Turtle).expect("turtle parses");
    assert!(
        ont.axioms()
            .iter()
            .any(|a| matches!(a, Axiom::SubAnnotationPropertyOf(_))),
        "rdfs:subPropertyOf on an annotation property must be SubAnnotationPropertyOf: {:?}",
        ont.axioms()
    );
    assert!(
        ont.axioms()
            .iter()
            .any(|a| matches!(a, Axiom::AnnotationPropertyDomain(_))),
        "rdfs:domain on an annotation property must be AnnotationPropertyDomain"
    );
    assert!(
        ont.axioms()
            .iter()
            .any(|a| matches!(a, Axiom::AnnotationPropertyRange(_))),
        "rdfs:range on an annotation property must be AnnotationPropertyRange"
    );
    assert!(
        !ont.axioms()
            .iter()
            .any(|a| matches!(a, Axiom::ObjectPropertyDomain(_))),
        "annotation domain must not become ObjectPropertyDomain"
    );
}

/// Bare class definitions — `C owl:intersectionOf ( … )` / `unionOf` /
/// `oneOf` / `complementOf` with a NAMED class subject and NO enclosing
/// `owl:equivalentClass` — are the definition form used throughout the W3C
/// corpus (`WebOnt-description-logic-*`: `A.14`, `C.1`–`C.3`). The shared
/// mapper used to drop them silently.
#[test]
fn bare_class_definitions_survive_rdf_map() {
    let ttl = format!(
        r#"
@prefix owl: <{OWL}> .
@prefix : <http://ex.org/> .
:C1 a owl:Class .
:C2 a owl:Class .
:i1 a owl:NamedIndividual .
:i2 a owl:NamedIndividual .
:C owl:intersectionOf ( :C1 :C2 ) .
:D owl:complementOf :C1 .
:E owl:oneOf ( :i1 :i2 ) .
:F owl:unionOf ( :C1 :C2 ) .
"#
    );
    let ont = parse_str(&ttl, OntologyFormat::Turtle).expect("turtle parses");
    let defs: Vec<String> = ont
        .axioms()
        .iter()
        .filter_map(|a| match a {
            Axiom::EquivalentClasses(e) if e.classes.len() == 2 => Some(format!("{:?}", e.classes)),
            _ => None,
        })
        .collect();
    assert!(
        defs.iter()
            .any(|d| d.contains("ex.org/C") && d.contains("ObjectIntersectionOf")),
        "bare owl:intersectionOf definition missing: {defs:?}"
    );
    assert!(
        defs.iter()
            .any(|d| d.contains("ex.org/D") && d.contains("ObjectComplementOf")),
        "bare owl:complementOf definition missing: {defs:?}"
    );
    assert!(
        defs.iter()
            .any(|d| d.contains("ex.org/E") && d.contains("ObjectOneOf")),
        "bare owl:oneOf definition missing: {defs:?}"
    );
    assert!(
        defs.iter()
            .any(|d| d.contains("ex.org/F") && d.contains("ObjectUnionOf")),
        "bare owl:unionOf definition missing: {defs:?}"
    );
}

// ═══════════════════════════════════════════════════════════════════════════
// 6. owl:AllDifferent / AllDisjoint* member-list forms (soundness gap:
//    sameAs + AllDifferent must clash — the axiom used to be dropped)
// ═══════════════════════════════════════════════════════════════════════════

/// rdf:first/rdf:rest list of `items`; the FIRST cell is the head node
/// `head_id` itself, the rest are `head_id_l2`, `head_id_l3`, …
fn rdf_list_triples(head_id: &str, items: &[&str]) -> Vec<RdfTriple> {
    let mut out = Vec::new();
    for (n, item) in items.iter().enumerate() {
        let node = if n == 0 {
            head_id.to_string()
        } else {
            format!("{head_id}_l{n}")
        };
        out.push(triple(
            bnode_term(&node),
            RDF_FIRST,
            if item.starts_with("_:") {
                bnode_term(&item[2..])
            } else {
                iri_term(item)
            },
        ));
        let rest = if n + 1 == items.len() {
            iri_term(RDF_NIL)
        } else {
            bnode_term(&format!("{head_id}_l{}", n + 1))
        };
        out.push(triple(bnode_term(&node), RDF_REST, rest));
    }
    out
}

/// rdf:Seq container of `items` starting at `seq_id` (`rdf:_1`, `rdf:_2`, …).
fn rdf_seq_triples(seq_id: &str, items: &[&str]) -> Vec<RdfTriple> {
    let mut out = vec![triple(
        bnode_term(seq_id),
        RDF_TYPE,
        iri_term("http://www.w3.org/1999/02/22-rdf-syntax-ns#Seq"),
    )];
    for (n, item) in items.iter().enumerate() {
        out.push(triple(
            bnode_term(seq_id),
            &format!("http://www.w3.org/1999/02/22-rdf-syntax-ns#_{}", n + 1),
            if item.starts_with("_:") {
                bnode_term(&item[2..])
            } else {
                iri_term(item)
            },
        ));
    }
    out
}

fn different_individuals_of(ont: &Ontology) -> Vec<Vec<String>> {
    ont.axioms()
        .iter()
        .filter_map(|a| match a {
            Axiom::DifferentIndividuals(d) => Some(
                d.individuals
                    .iter()
                    .map(|i| format!("{i:?}"))
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
        .collect()
}

/// `owl:AllDifferent` + `owl:distinctMembers` (list form) must map to ONE
/// `DifferentIndividuals` axiom — never a spurious assertion.
#[test]
fn alldifferent_distinct_members_maps_to_different_individuals() {
    let triples = vec![
        triple(
            bnode_term("d"),
            RDF_TYPE,
            iri_term(&format!("{OWL}AllDifferent")),
        ),
        triple(
            bnode_term("d"),
            &format!("{OWL}distinctMembers"),
            bnode_term("dl"),
        ),
    ]
    .into_iter()
    .chain(rdf_list_triples(
        "dl",
        &["http://ex.org/i", "http://ex.org/j"],
    ))
    .collect::<Vec<_>>();

    let mut ont = Ontology::new();
    map_rdf_triples(&triples, &mut ont).expect("map");
    let di = different_individuals_of(&ont);
    assert_eq!(di.len(), 1, "exactly one DifferentIndividuals, got {di:?}");
    assert_eq!(di[0].len(), 2, "two members, got {:?}", di[0]);
    // No spurious axioms from the marker/list predicates.
    assert!(
        !ont.axioms()
            .iter()
            .any(|a| matches!(a, Axiom::ClassAssertion(_))),
        "AllDifferent marker must not become a ClassAssertion: {:?}",
        ont.axioms()
    );
    assert!(
        !ont.axioms().iter().any(|a| matches!(
            a,
            Axiom::ObjectPropertyAssertion(o) if o.property.to_string().contains("distinctMembers")
        )),
        "owl:distinctMembers must not become a property assertion"
    );
}

/// `owl:members` alias + 3 members (incl. an anonymous one) + the `rdf:Seq`
/// container form (`rdf:_1`, `rdf:_2`, …).
#[test]
fn alldifferent_members_three_and_seq_forms_map() {
    // (a) owl:members with 3 members, one anonymous
    let triples = vec![
        triple(
            bnode_term("d"),
            RDF_TYPE,
            iri_term(&format!("{OWL}AllDifferent")),
        ),
        triple(bnode_term("d"), &format!("{OWL}members"), bnode_term("dl")),
    ]
    .into_iter()
    .chain(rdf_list_triples(
        "dl",
        &["http://ex.org/a", "http://ex.org/b", "_:anon_member"],
    ))
    .collect::<Vec<_>>();
    let mut ont = Ontology::new();
    map_rdf_triples(&triples, &mut ont).expect("map");
    let di = different_individuals_of(&ont);
    assert_eq!(di.len(), 1, "members-form: one axiom, got {di:?}");
    assert_eq!(
        di[0].len(),
        3,
        "members-form: three members, got {:?}",
        di[0]
    );
    assert!(
        di[0].iter().any(|s| s.contains("Anonymous")),
        "anonymous member must survive, got {:?}",
        di[0]
    );

    // (b) rdf:Seq container form via owl:distinctMembers
    let triples = vec![
        triple(
            bnode_term("d2"),
            RDF_TYPE,
            iri_term(&format!("{OWL}AllDifferent")),
        ),
        triple(
            bnode_term("d2"),
            &format!("{OWL}distinctMembers"),
            bnode_term("seq"),
        ),
    ]
    .into_iter()
    .chain(rdf_seq_triples(
        "seq",
        &["http://ex.org/x", "http://ex.org/y"],
    ))
    .collect::<Vec<_>>();
    let mut ont = Ontology::new();
    map_rdf_triples(&triples, &mut ont).expect("map");
    let di = different_individuals_of(&ont);
    assert_eq!(di.len(), 1, "seq-form: one axiom, got {di:?}");
    assert_eq!(di[0].len(), 2, "seq-form: two members, got {:?}", di[0]);
}

/// `owl:AllDisjointProperties` with a members list → DisjointObjectProperties.
#[test]
fn alldisjoint_properties_members_map_to_disjoint_object_properties() {
    let triples = vec![
        triple(
            bnode_term("pd"),
            RDF_TYPE,
            iri_term(&format!("{OWL}AllDisjointProperties")),
        ),
        triple(bnode_term("pd"), &format!("{OWL}members"), bnode_term("pl")),
    ]
    .into_iter()
    .chain(rdf_list_triples(
        "pl",
        &["http://ex.org/q1", "http://ex.org/q2"],
    ))
    .collect::<Vec<_>>();
    let mut ont = Ontology::new();
    map_rdf_triples(&triples, &mut ont).expect("map");
    let dop: Vec<_> = ont
        .axioms()
        .iter()
        .filter(|a| matches!(a, Axiom::DisjointObjectProperties(_)))
        .collect();
    assert_eq!(
        dop.len(),
        1,
        "exactly one DisjointObjectProperties, got {dop:?} (axioms: {:?})",
        ont.axioms()
    );
}

/// `owl:AllDisjointClasses` must accept the `owl:distinctMembers` alias and
/// the `rdf:Seq` container — the F-16 branch only understood `owl:members`
/// with an rdf:first/rest list.
#[test]
fn alldisjoint_classes_accepts_distinct_members_and_seq_forms() {
    // (a) distinctMembers + list
    let triples = vec![
        triple(
            bnode_term("cd"),
            RDF_TYPE,
            iri_term(&format!("{OWL}AllDisjointClasses")),
        ),
        triple(
            bnode_term("cd"),
            &format!("{OWL}distinctMembers"),
            bnode_term("cl"),
        ),
    ]
    .into_iter()
    .chain(rdf_list_triples(
        "cl",
        &["http://ex.org/C1", "http://ex.org/C2", "http://ex.org/C3"],
    ))
    .collect::<Vec<_>>();
    let mut ont = Ontology::new();
    map_rdf_triples(&triples, &mut ont).expect("map");
    let dc: Vec<_> = ont
        .axioms()
        .iter()
        .filter(|a| matches!(a, Axiom::DisjointClasses(d) if d.classes.len() == 3))
        .collect();
    assert_eq!(dc.len(), 1, "distinctMembers form: {dc:?}");

    // (b) members + rdf:Seq container
    let triples = vec![
        triple(
            bnode_term("cd2"),
            RDF_TYPE,
            iri_term(&format!("{OWL}AllDisjointClasses")),
        ),
        triple(
            bnode_term("cd2"),
            &format!("{OWL}members"),
            bnode_term("cseq"),
        ),
    ]
    .into_iter()
    .chain(rdf_seq_triples(
        "cseq",
        &["http://ex.org/D1", "http://ex.org/D2"],
    ))
    .collect::<Vec<_>>();
    let mut ont = Ontology::new();
    map_rdf_triples(&triples, &mut ont).expect("map");
    let dc: Vec<_> = ont
        .axioms()
        .iter()
        .filter(|a| matches!(a, Axiom::DisjointClasses(d) if d.classes.len() == 2))
        .collect();
    assert_eq!(dc.len(), 1, "seq form: {dc:?}");
}
