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
        df.class_assertion(
            df.some_values_from(p.clone(), b.clone()),
            i1.clone(),
        ),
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
        df.has_key(
            a.clone(),
            vec![p.clone()],
            vec![dp.clone()],
        ),
        Axiom::DatatypeDefinition(
            oxidowl::ontology::datatypes::DatatypeDefinitionAxiom {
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
            },
        ),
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
        df.exact_cardinality(3, inv.clone(), df.intersection_of(vec![a.clone(), b.clone()])),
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
        df.data_range_union_of(vec![
            df.data_range_integer(),
            df.data_range_boolean(),
        ]),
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
        axioms.push(df.sub_class_of(
            df.class_ce(format!("http://ex.org/C{n}")),
            ce,
        ));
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
            Axiom::EquivalentClasses(eq) if eq.classes.len() == 2 => {
                Some(eq.classes[1].clone())
            }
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
            assert_eq!(*filler, ClassExpression::Class(Class::new(IRI::new("http://ex.org/B"))));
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
        ClassExpression::ObjectExactCardinality { cardinality, filler, .. } => {
            assert_eq!(*cardinality, 1);
            assert_eq!(
                **filler,
                ClassExpression::Class(Class::new(IRI::new(
                    "http://www.w3.org/2002/07/owl#Thing"
                )))
            );
        }
        other => panic!("expected ObjectExactCardinality, got {other:?}"),
    }
    assert!(matches!(subs[1].superclass, ClassExpression::ObjectHasSelf { .. }));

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
            assert_eq!(datatype, IRI::new("http://www.w3.org/2001/XMLSchema#integer"));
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
    if let Some(ce) = ont
        .axioms()
        .iter()
        .find_map(|a| match a {
            Axiom::EquivalentClasses(eq) => eq.classes.get(1).cloned(),
            _ => None,
        })
    {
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
    assert_eq!(aa.subject, AnnotationSubject::IRI(IRI::new("http://ex.org/A")));
    assert_eq!(aa.value, AnnotationValue::Literal(Literal::new("label value".into())));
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
    assert!(ont
        .axioms()
        .iter()
        .any(|a| matches!(a, Axiom::NegativeObjectPropertyAssertion(_))));
    assert!(ont
        .axioms()
        .iter()
        .any(|a| matches!(a, Axiom::NegativeDataPropertyAssertion(_))));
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
