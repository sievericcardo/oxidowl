#[path = "helpers/mod.rs"]
mod helpers;

use helpers::df::DF;
use helpers::test_base::TestBase;
use oxidowl::ontology::axioms::*;
use oxidowl::ontology::datatypes::DatatypeDefinitionAxiom;
use oxidowl::ontology::*;

const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

fn xsd_iri(local: &str) -> IRI {
    IRI::new(&format!("{XSD}{local}"))
}

/// (a) Every logical axiom type added to an ontology is retrievable through
/// the incremental `AxiomIndex` maintained by `Ontology::add_axiom`.
#[test]
fn test_every_axiom_type_retrievable_via_index() {
    let df = DF::new();
    let a = df.class_ce("http://ex.org/A");
    let b = df.class_ce("http://ex.org/B");
    let p = df.obj_prop("http://ex.org/p");
    let q = df.obj_prop("http://ex.org/q");
    let dp = df.data_prop("http://ex.org/dp");
    let i = df.named("http://ex.org/i");
    let j = df.named("http://ex.org/j");
    let integer = xsd_iri("integer");

    let dt_def_range = DataRange::DataComplementOf(Box::new(DataRange::Datatype(integer)));

    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), b.clone()),
        df.equivalent_classes(vec![a.clone(), df.class_ce("http://ex.org/A2")]),
        df.disjoint_classes(vec![a.clone(), df.class_ce("http://ex.org/D1")]),
        df.disjoint_union(
            b.clone(),
            vec![
                df.class_ce("http://ex.org/U1"),
                df.class_ce("http://ex.org/U2"),
            ],
        ),
        df.sub_object_property_of(p.clone(), q.clone()),
        df.equivalent_object_properties(vec![p.clone(), df.obj_prop("http://ex.org/p2")]),
        df.disjoint_object_properties(vec![p.clone(), df.obj_prop("http://ex.org/p3")]),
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
        df.sub_data_property_of(dp.clone(), df.data_prop("http://ex.org/dp2")),
        df.equivalent_data_properties(vec![dp.clone(), df.data_prop("http://ex.org/dp3")]),
        df.disjoint_data_properties(vec![dp.clone(), df.data_prop("http://ex.org/dp4")]),
        df.data_property_domain(dp.clone(), a.clone()),
        df.data_property_range(dp.clone(), df.data_range_integer()),
        df.functional_data_property(dp.clone()),
        df.same_individual(vec![i.clone(), df.named("http://ex.org/i2")]),
        df.different_individuals(vec![j.clone(), df.named("http://ex.org/j2")]),
        df.class_assertion(a.clone(), i.clone()),
        df.object_property_assertion(p.clone(), i.clone(), j.clone()),
        df.data_property_assertion(dp.clone(), i.clone(), df.int_literal(42)),
        df.negative_object_property_assertion(p.clone(), i.clone(), j.clone()),
        df.negative_data_property_assertion(dp.clone(), i.clone(), df.int_literal(7)),
        df.has_key(a.clone(), vec![p.clone()], vec![dp.clone()]),
        Axiom::DatatypeDefinition(DatatypeDefinitionAxiom {
            id: df.next_id(),
            datatype: IRI::new("http://ex.org/customDT"),
            data_range: dt_def_range,
            annotations: vec![],
        }),
    ]);

    let var_x = SWRLVariable::new(IRI::new("http://ex.org/var#x"));
    let rule = SWRLRule::new(
        vec![SWRLAtom::ClassAtom {
            predicate: a.clone(),
            argument: SWRLIArgument::Variable(var_x.clone()),
        }],
        vec![SWRLAtom::ObjectPropertyAtom {
            predicate: p.clone(),
            first_argument: SWRLIArgument::Variable(var_x.clone()),
            second_argument: SWRLIArgument::Variable(var_x.clone()),
        }],
    );
    ont.add_axiom(Axiom::Rule(SWRLRuleAxiom::new(df.next_id(), rule)));

    let index = ont.axiom_index();

    // Every logical axiom type must be retrievable.
    for t in [
        AxiomType::SubClassOf,
        AxiomType::EquivalentClasses,
        AxiomType::DisjointClasses,
        AxiomType::DisjointUnion,
        AxiomType::SubObjectPropertyOf,
        AxiomType::EquivalentObjectProperties,
        AxiomType::DisjointObjectProperties,
        AxiomType::InverseObjectProperties,
        AxiomType::ObjectPropertyDomain,
        AxiomType::ObjectPropertyRange,
        AxiomType::FunctionalObjectProperty,
        AxiomType::InverseFunctionalObjectProperty,
        AxiomType::ReflexiveObjectProperty,
        AxiomType::IrreflexiveObjectProperty,
        AxiomType::SymmetricObjectProperty,
        AxiomType::AsymmetricObjectProperty,
        AxiomType::TransitiveObjectProperty,
        AxiomType::SubDataPropertyOf,
        AxiomType::EquivalentDataProperties,
        AxiomType::DisjointDataProperties,
        AxiomType::DataPropertyDomain,
        AxiomType::DataPropertyRange,
        AxiomType::FunctionalDataProperty,
        AxiomType::SameIndividual,
        AxiomType::DifferentIndividuals,
        AxiomType::ClassAssertion,
        AxiomType::ObjectPropertyAssertion,
        AxiomType::DataPropertyAssertion,
        AxiomType::NegativeObjectPropertyAssertion,
        AxiomType::NegativeDataPropertyAssertion,
        AxiomType::HasKey,
        AxiomType::DatatypeDefinition,
        AxiomType::Rule,
    ] {
        assert!(
            !index.get(t.clone()).is_empty(),
            "AxiomIndex should contain axioms of type {t:?}"
        );
    }

    // Non-logical axiom types are indexed too.
    assert_eq!(index.get(AxiomType::Declaration).len(), 0); // none added here
    assert_eq!(index.get(AxiomType::DatatypeDefinition).len(), 1);

    // Typed query helpers work.
    assert_eq!(index.sub_object_property_axioms().len(), 1);
    assert_eq!(index.same_individual_axioms().len(), 1);
    assert_eq!(index.datatype_definition_axioms().len(), 1);
    assert_eq!(index.rule_axioms().len(), 1);
    assert_eq!(index.transitive_object_property_axioms().len(), 1);
    assert_eq!(index.negative_object_property_assertion_axioms().len(), 1);

    // The incremental index agrees with a freshly built index.
    let rebuilt = ont.build_index();
    for t in [
        AxiomType::SubClassOf,
        AxiomType::EquivalentClasses,
        AxiomType::SameIndividual,
        AxiomType::DatatypeDefinition,
        AxiomType::Rule,
    ] {
        assert_eq!(
            index.get(t.clone()).len(),
            rebuilt.get(t.clone()).len(),
            "incremental index diverged from rebuilt index for {t:?}"
        );
    }
}

/// (a2) `remove_axiom` removes the axiom from the incremental index too.
#[test]
fn test_remove_axiom_updates_index() {
    let df = DF::new();
    let a = df.class_ce("http://ex.org/A");
    let b = df.class_ce("http://ex.org/B");
    let sub = df.sub_class_of(a.clone(), b.clone());
    let p = df.obj_prop("http://ex.org/p");

    let mut ont = df.build_ontology(vec![sub.clone(), df.transitive_object_property(p.clone())]);

    assert_eq!(ont.axiom_index().get(AxiomType::SubClassOf).len(), 1);
    assert_eq!(
        ont.axiom_index()
            .get(AxiomType::TransitiveObjectProperty)
            .len(),
        1
    );

    ont.remove_axiom(&sub);
    assert_eq!(
        ont.axiom_index().get(AxiomType::SubClassOf).len(),
        0,
        "removed SubClassOf must disappear from the index"
    );
    assert_eq!(
        ont.axiom_index()
            .get(AxiomType::TransitiveObjectProperty)
            .len(),
        1,
        "unrelated axioms must stay indexed"
    );
    assert!(
        ont.axiom_index().transitive_object_properties.contains(&p),
        "characteristic set must retain the property"
    );
}

/// (b) `DatatypeDefinition` round-trips through Functional Syntax with native
/// data ranges: `DatatypeRestriction` with facets, `DataComplementOf`, `DataOneOf`.
#[test]
fn test_datatype_definition_functional_roundtrip_native_ranges() {
    let df = DF::new();

    let restriction_range = DataRange::DatatypeRestriction {
        datatype: xsd_iri("integer"),
        restrictions: vec![
            FacetRestriction {
                facet: xsd_iri("minInclusive"),
                value: Literal::with_datatype("0".to_string(), xsd_iri("integer")),
            },
            FacetRestriction {
                facet: xsd_iri("maxInclusive"),
                value: Literal::with_datatype("100".to_string(), xsd_iri("integer")),
            },
        ],
    };
    let complement_range =
        DataRange::DataComplementOf(Box::new(DataRange::Datatype(xsd_iri("string"))));
    let one_of_range = DataRange::DataOneOf(vec![
        Literal::with_datatype("red".to_string(), xsd_iri("string")),
        Literal::with_datatype("green".to_string(), xsd_iri("string")),
    ]);

    let ont = df.build_ontology(vec![
        Axiom::DatatypeDefinition(DatatypeDefinitionAxiom {
            id: df.next_id(),
            datatype: IRI::new("http://ex.org/myInt"),
            data_range: restriction_range,
            annotations: vec![],
        }),
        Axiom::DatatypeDefinition(DatatypeDefinitionAxiom {
            id: df.next_id(),
            datatype: IRI::new("http://ex.org/notString"),
            data_range: complement_range,
            annotations: vec![],
        }),
        Axiom::DatatypeDefinition(DatatypeDefinitionAxiom {
            id: df.next_id(),
            datatype: IRI::new("http://ex.org/color"),
            data_range: one_of_range,
            annotations: vec![],
        }),
    ]);

    let mut tb = TestBase::new();
    let reloaded = tb
        .round_trip(&ont, OntologyFormat::Functional)
        .unwrap_or_else(|e| panic!("Functional roundtrip of DatatypeDefinition failed: {e}"));

    let defs: Vec<&DatatypeDefinitionAxiom> = reloaded
        .axioms()
        .iter()
        .filter_map(|ax| match ax {
            Axiom::DatatypeDefinition(dd) => Some(dd),
            _ => None,
        })
        .collect();
    assert_eq!(
        defs.len(),
        3,
        "All 3 DatatypeDefinition axioms must survive the Functional roundtrip"
    );

    let mut has_restriction = false;
    let mut has_complement = false;
    let mut has_one_of = false;
    for dd in &defs {
        match &dd.data_range {
            DataRange::DatatypeRestriction {
                datatype,
                restrictions,
            } => {
                has_restriction = true;
                assert!(datatype.as_str().contains("integer"));
                assert_eq!(restrictions.len(), 2);
                assert!(restrictions[0].facet.as_str().contains("minInclusive"));
                assert_eq!(restrictions[0].value.value, "0");
                assert!(restrictions[1].facet.as_str().contains("maxInclusive"));
                assert_eq!(restrictions[1].value.value, "100");
            }
            DataRange::DataComplementOf(inner) => {
                has_complement = true;
                assert!(matches!(inner.as_ref(), DataRange::Datatype(_)));
            }
            DataRange::DataOneOf(literals) => {
                has_one_of = true;
                assert_eq!(literals.len(), 2);
                assert_eq!(literals[0].value, "red");
                assert_eq!(literals[1].value, "green");
            }
            other => panic!("Unexpected data range in roundtripped definition: {other:?}"),
        }
    }
    assert!(has_restriction, "DatatypeRestriction range must roundtrip");
    assert!(has_complement, "DataComplementOf range must roundtrip");
    assert!(has_one_of, "DataOneOf range must roundtrip");
}

/// (c) `signature()` returns the correct entities for a mixed ontology
/// touching every axiom family.
#[test]
fn test_signature_mixed_ontology_all_families() {
    let df = DF::new();
    let a = df.class_ce("http://ex.org/A");
    let b = df.class_ce("http://ex.org/B");
    let p = df.obj_prop("http://ex.org/p");
    let dp = df.data_prop("http://ex.org/dp");
    let i = df.named("http://ex.org/i");
    let j = df.named("http://ex.org/j");
    let ap = df.annotation_property("http://ex.org/ap");

    let ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), b.clone()),
        df.object_property_domain(p.clone(), a.clone()),
        df.data_property_range(dp.clone(), df.data_range_integer()),
        df.class_assertion(a.clone(), i.clone()),
        df.object_property_assertion(p.clone(), i.clone(), j.clone()),
        df.data_property_assertion(dp.clone(), i.clone(), df.int_literal(5)),
        df.same_individual(vec![i.clone(), j.clone()]),
        df.transitive_object_property(p.clone()),
        Axiom::AnnotationAssertion(AnnotationAssertionAxiom {
            id: df.next_id(),
            subject: AnnotationSubject::IRI(IRI::new("http://ex.org/A")),
            property: ap.clone(),
            value: AnnotationValue::Literal(df.literal("label")),
            annotations: vec![],
        }),
        Axiom::DatatypeDefinition(DatatypeDefinitionAxiom {
            id: df.next_id(),
            datatype: IRI::new("http://ex.org/customDT"),
            data_range: DataRange::Datatype(xsd_iri("string")),
            annotations: vec![],
        }),
    ]);

    let sig = ont.signature().expect("signature() must succeed");

    assert!(
        sig.classes
            .iter()
            .any(|c| c.iri.as_str() == "http://ex.org/A")
    );
    assert!(
        sig.classes
            .iter()
            .any(|c| c.iri.as_str() == "http://ex.org/B")
    );
    assert!(
        sig.object_properties
            .iter()
            .any(|p| p.iri.as_str() == "http://ex.org/p")
    );
    assert!(
        sig.object_properties
            .iter()
            .any(|p| p.iri.as_str() == "http://www.w3.org/2002/07/owl#topObjectProperty")
    );
    assert!(
        sig.data_properties
            .iter()
            .any(|d| d.iri.as_str() == "http://ex.org/dp")
    );
    assert!(
        sig.individuals
            .iter()
            .any(|ind| matches!(ind, Individual::Named(n) if n.iri.as_str() == "http://ex.org/i"))
    );
    assert!(
        sig.individuals
            .iter()
            .any(|ind| matches!(ind, Individual::Named(n) if n.iri.as_str() == "http://ex.org/j"))
    );
    assert!(
        sig.annotation_properties
            .iter()
            .any(|ap| ap.iri.as_str() == "http://ex.org/ap")
    );
    // Built-in datatype used in a data range must appear in the signature.
    assert!(
        sig.datatypes
            .iter()
            .any(|d| d.iri.as_str() == "http://www.w3.org/2001/XMLSchema#integer")
    );
    // The datatype being defined and the range datatype both appear.
    assert!(
        sig.datatypes
            .iter()
            .any(|d| d.iri.as_str() == "http://ex.org/customDT")
    );
    assert!(
        sig.datatypes
            .iter()
            .any(|d| d.iri.as_str() == "http://www.w3.org/2001/XMLSchema#string")
    );
}

/// (d) No `horned_owl` types leak from `DatatypeDefinitionAxiom` /
/// `DataRange` / `FacetRestriction`. These are compile-time assertions: if the
/// field types ever revert to `horned_owl` types this file will not compile.
#[test]
fn test_no_horned_owl_types_leak() {
    fn check_data_range(_: &oxidowl::ontology::DataRange) {}
    fn check_facet_restriction(_: &oxidowl::ontology::FacetRestriction) {}

    fn check_datatype_definition(ax: &DatatypeDefinitionAxiom) {
        let _datatype: &oxidowl::ontology::IRI = &ax.datatype;
        let _range: &oxidowl::ontology::DataRange = &ax.data_range;
        let _anns: &Vec<oxidowl::ontology::Annotation> = &ax.annotations;
    }

    let df = DF::new();
    let ax = DatatypeDefinitionAxiom {
        id: df.next_id(),
        datatype: IRI::new("http://ex.org/dt"),
        data_range: DataRange::Datatype(xsd_iri("integer")),
        annotations: vec![],
    };
    check_datatype_definition(&ax);
    check_data_range(&ax.data_range);

    // `DataOneOf` must hold native `ontology::Literal`s.
    let one_of = DataRange::DataOneOf(vec![df.int_literal(1), df.int_literal(2)]);
    match &one_of {
        DataRange::DataOneOf(literals) => {
            check_literals_native(literals);
        }
        _ => unreachable!(),
    }

    // `FacetRestriction` must hold a native IRI facet + native Literal value.
    let fr = FacetRestriction {
        facet: xsd_iri("minInclusive"),
        value: df.int_literal(0),
    };
    check_facet_restriction(&fr);
    let _facet: &oxidowl::ontology::IRI = &fr.facet;
    let _value: &oxidowl::ontology::Literal = &fr.value;
}

fn check_literals_native(literals: &[oxidowl::ontology::Literal]) {
    assert!(literals.iter().any(|l| l.value == "1"));
}

// ══════════════════════════════════════════════════════════════════════════════
// B1 completeness: every axiom kind enumerated (38 = `AxiomType::ALL.len()`)
// ══════════════════════════════════════════════════════════════════════════════

/// The signature family a canonical entity of each axiom kind belongs to
/// (used to prove `Ontology::signature()` sees every axiom kind).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Family {
    Class,
    ObjectProperty,
    DataProperty,
    Individual,
    AnnotationProperty,
    Datatype,
}

/// One axiom of **every** kind in the model, with its [`AxiomType`] and the
/// canonical entity the signature must report for it.
///
/// `AxiomType::ALL` and this table are cross-checked in
/// `test_axiom_type_all_matches_the_canonical_table` — a new axiom kind added to
/// the model without extending both fails there.
fn one_axiom_of_each_kind() -> Vec<(Axiom, AxiomType, Family, &'static str)> {
    const E: &str = "http://ex.org/k#";
    let df = DF::new();
    let class = || df.class_ce("http://ex.org/KC");
    let obj_prop = || df.obj_prop("http://ex.org/kp");
    let data_prop = || df.data_prop("http://ex.org/kdp");
    let ind = || df.named("http://ex.org/ki");
    let ap = df.annotation_property("http://ex.org/kap");

    vec![
        (
            Axiom::Declaration(DeclarationAxiom {
                id: df.next_id(),
                entity: Entity::Class(IRI::new("http://ex.org/kDeclared")),
            }),
            AxiomType::Declaration,
            Family::Class,
            "http://ex.org/kDeclared",
        ),
        (
            df.sub_class_of(class(), df.class_ce("http://ex.org/KC2")),
            AxiomType::SubClassOf,
            Family::Class,
            "http://ex.org/KC",
        ),
        (
            df.equivalent_classes(vec![class(), df.class_ce("http://ex.org/KC3")]),
            AxiomType::EquivalentClasses,
            Family::Class,
            "http://ex.org/KC",
        ),
        (
            df.disjoint_classes(vec![class(), df.class_ce("http://ex.org/KC4")]),
            AxiomType::DisjointClasses,
            Family::Class,
            "http://ex.org/KC",
        ),
        (
            df.disjoint_union(
                class(),
                vec![
                    df.class_ce("http://ex.org/KU1"),
                    df.class_ce("http://ex.org/KU2"),
                ],
            ),
            AxiomType::DisjointUnion,
            Family::Class,
            "http://ex.org/KC",
        ),
        (
            df.sub_object_property_of(obj_prop(), df.obj_prop("http://ex.org/kq")),
            AxiomType::SubObjectPropertyOf,
            Family::ObjectProperty,
            "http://ex.org/kp",
        ),
        (
            df.equivalent_object_properties(vec![obj_prop(), df.obj_prop("http://ex.org/kp2")]),
            AxiomType::EquivalentObjectProperties,
            Family::ObjectProperty,
            "http://ex.org/kp",
        ),
        (
            df.disjoint_object_properties(vec![obj_prop(), df.obj_prop("http://ex.org/kp3")]),
            AxiomType::DisjointObjectProperties,
            Family::ObjectProperty,
            "http://ex.org/kp",
        ),
        (
            df.inverse_object_properties(obj_prop(), df.obj_prop("http://ex.org/kp4")),
            AxiomType::InverseObjectProperties,
            Family::ObjectProperty,
            "http://ex.org/kp",
        ),
        (
            df.object_property_domain(obj_prop(), class()),
            AxiomType::ObjectPropertyDomain,
            Family::ObjectProperty,
            "http://ex.org/kp",
        ),
        (
            df.object_property_range(obj_prop(), class()),
            AxiomType::ObjectPropertyRange,
            Family::ObjectProperty,
            "http://ex.org/kp",
        ),
        (
            df.functional_object_property(obj_prop()),
            AxiomType::FunctionalObjectProperty,
            Family::ObjectProperty,
            "http://ex.org/kp",
        ),
        (
            df.inverse_functional_object_property(obj_prop()),
            AxiomType::InverseFunctionalObjectProperty,
            Family::ObjectProperty,
            "http://ex.org/kp",
        ),
        (
            df.reflexive_object_property(obj_prop()),
            AxiomType::ReflexiveObjectProperty,
            Family::ObjectProperty,
            "http://ex.org/kp",
        ),
        (
            df.irreflexive_object_property(obj_prop()),
            AxiomType::IrreflexiveObjectProperty,
            Family::ObjectProperty,
            "http://ex.org/kp",
        ),
        (
            df.symmetric_object_property(obj_prop()),
            AxiomType::SymmetricObjectProperty,
            Family::ObjectProperty,
            "http://ex.org/kp",
        ),
        (
            df.asymmetric_object_property(obj_prop()),
            AxiomType::AsymmetricObjectProperty,
            Family::ObjectProperty,
            "http://ex.org/kp",
        ),
        (
            df.transitive_object_property(obj_prop()),
            AxiomType::TransitiveObjectProperty,
            Family::ObjectProperty,
            "http://ex.org/kp",
        ),
        (
            df.sub_data_property_of(data_prop(), df.data_prop("http://ex.org/kdp2")),
            AxiomType::SubDataPropertyOf,
            Family::DataProperty,
            "http://ex.org/kdp",
        ),
        (
            df.equivalent_data_properties(vec![data_prop(), df.data_prop("http://ex.org/kdp3")]),
            AxiomType::EquivalentDataProperties,
            Family::DataProperty,
            "http://ex.org/kdp",
        ),
        (
            df.disjoint_data_properties(vec![data_prop(), df.data_prop("http://ex.org/kdp4")]),
            AxiomType::DisjointDataProperties,
            Family::DataProperty,
            "http://ex.org/kdp",
        ),
        (
            df.data_property_domain(data_prop(), class()),
            AxiomType::DataPropertyDomain,
            Family::DataProperty,
            "http://ex.org/kdp",
        ),
        (
            df.data_property_range(data_prop(), df.data_range_integer()),
            AxiomType::DataPropertyRange,
            Family::DataProperty,
            "http://ex.org/kdp",
        ),
        (
            df.functional_data_property(data_prop()),
            AxiomType::FunctionalDataProperty,
            Family::DataProperty,
            "http://ex.org/kdp",
        ),
        (
            df.same_individual(vec![ind(), df.named("http://ex.org/ki2")]),
            AxiomType::SameIndividual,
            Family::Individual,
            "http://ex.org/ki",
        ),
        (
            df.different_individuals(vec![ind(), df.named("http://ex.org/ki3")]),
            AxiomType::DifferentIndividuals,
            Family::Individual,
            "http://ex.org/ki",
        ),
        (
            df.class_assertion(class(), ind()),
            AxiomType::ClassAssertion,
            Family::Individual,
            "http://ex.org/ki",
        ),
        (
            df.object_property_assertion(obj_prop(), ind(), df.named("http://ex.org/ki4")),
            AxiomType::ObjectPropertyAssertion,
            Family::Individual,
            "http://ex.org/ki",
        ),
        (
            df.data_property_assertion(data_prop(), ind(), df.int_literal(1)),
            AxiomType::DataPropertyAssertion,
            Family::Individual,
            "http://ex.org/ki",
        ),
        (
            df.negative_object_property_assertion(obj_prop(), ind(), df.named("http://ex.org/ki5")),
            AxiomType::NegativeObjectPropertyAssertion,
            Family::Individual,
            "http://ex.org/ki",
        ),
        (
            df.negative_data_property_assertion(data_prop(), ind(), df.int_literal(2)),
            AxiomType::NegativeDataPropertyAssertion,
            Family::Individual,
            "http://ex.org/ki",
        ),
        (
            Axiom::AnnotationAssertion(AnnotationAssertionAxiom {
                id: df.next_id(),
                subject: AnnotationSubject::IRI(IRI::new("http://ex.org/KC")),
                property: ap.clone(),
                value: AnnotationValue::Literal(df.literal("label")),
                annotations: vec![],
            }),
            AxiomType::AnnotationAssertion,
            Family::AnnotationProperty,
            "http://ex.org/kap",
        ),
        (
            Axiom::SubAnnotationPropertyOf(SubAnnotationPropertyOfAxiom {
                id: df.next_id(),
                sub_property: ap.clone(),
                super_property: df.annotation_property("http://ex.org/kap2"),
                annotations: vec![],
            }),
            AxiomType::SubAnnotationPropertyOf,
            Family::AnnotationProperty,
            "http://ex.org/kap",
        ),
        (
            Axiom::AnnotationPropertyDomain(AnnotationPropertyDomainAxiom {
                id: df.next_id(),
                property: ap.clone(),
                domain: class(),
                annotations: vec![],
            }),
            AxiomType::AnnotationPropertyDomain,
            Family::AnnotationProperty,
            "http://ex.org/kap",
        ),
        (
            Axiom::AnnotationPropertyRange(AnnotationPropertyRangeAxiom {
                id: df.next_id(),
                property: ap.clone(),
                range: DataRange::Datatype(xsd_iri("string")),
                annotations: vec![],
            }),
            AxiomType::AnnotationPropertyRange,
            Family::AnnotationProperty,
            "http://ex.org/kap",
        ),
        {
            let var_x = SWRLVariable::new(IRI::new("http://ex.org/kvar#x"));
            let rule = SWRLRule::new(
                vec![SWRLAtom::ClassAtom {
                    predicate: class(),
                    argument: SWRLIArgument::Variable(var_x.clone()),
                }],
                vec![SWRLAtom::ObjectPropertyAtom {
                    predicate: obj_prop(),
                    first_argument: SWRLIArgument::Variable(var_x.clone()),
                    second_argument: SWRLIArgument::Variable(var_x),
                }],
            );
            (
                Axiom::Rule(SWRLRuleAxiom::new(df.next_id(), rule)),
                AxiomType::Rule,
                Family::Class,
                "http://ex.org/KC",
            )
        },
        (
            df.has_key(class(), vec![obj_prop()], vec![data_prop()]),
            AxiomType::HasKey,
            Family::Class,
            "http://ex.org/KC",
        ),
        (
            Axiom::DatatypeDefinition(DatatypeDefinitionAxiom {
                id: df.next_id(),
                datatype: IRI::new("http://ex.org/kCustomDT"),
                data_range: DataRange::Datatype(xsd_iri("string")),
                annotations: vec![],
            }),
            AxiomType::DatatypeDefinition,
            Family::Datatype,
            "http://ex.org/kCustomDT",
        ),
    ]
    .into_iter()
    .map(|(axiom, ty, family, iri)| {
        let _ = E;
        (axiom, ty, family, iri)
    })
    .collect()
}

/// `AxiomType::ALL` and the `Axiom` enum must both enumerate exactly the same
/// 38 kinds, and `Axiom::axiom_type()` must map each canonical axiom onto the
/// declared type. A kind added to one side only fails here.
#[test]
fn test_axiom_type_all_matches_the_canonical_table() {
    let table = one_axiom_of_each_kind();

    // The model enumerates 38 axiom kinds.
    assert_eq!(
        AxiomType::ALL.len(),
        38,
        "AxiomType::ALL must enumerate every axiom kind"
    );

    // No duplicates in ALL.
    let mut all: Vec<String> = AxiomType::ALL.iter().map(|t| format!("{t:?}")).collect();
    all.sort();
    all.dedup();
    assert_eq!(
        all.len(),
        AxiomType::ALL.len(),
        "AxiomType::ALL has duplicates"
    );

    // The table covers every entry of ALL, exactly once.
    let mut table_types: Vec<String> = table.iter().map(|(_, t, _, _)| format!("{t:?}")).collect();
    table_types.sort();
    table_types.dedup();
    assert_eq!(table_types.len(), 38, "the canonical table misses kinds");
    for (_, ty, _, _) in &table {
        assert!(
            AxiomType::ALL.contains(ty),
            "{ty:?} is a constructible axiom kind but missing from AxiomType::ALL"
        );
    }
    let mut sorted_all: Vec<String> = AxiomType::ALL.iter().map(|t| format!("{t:?}")).collect();
    sorted_all.sort();
    assert_eq!(
        table_types, sorted_all,
        "the canonical table and AxiomType::ALL enumerate different kinds"
    );

    // axiom_type() agrees with the declared type of every canonical axiom.
    for (axiom, ty, _, _) in &table {
        assert_eq!(&axiom.axiom_type(), ty, "axiom_type mismatch for {ty:?}");
    }
}

/// Every one of the 38 kinds is retrievable through the index, the incremental
/// index agrees with a freshly built one for every type, and the typed positive
/// assertion maps are populated and removable.
#[test]
fn test_all_38_axiom_types_retrievable_and_incremental_index_agrees() {
    let table = one_axiom_of_each_kind();
    let mut ont = Ontology::new();
    ont.set_iri(IRI::new("http://ex.org/all-kinds"));
    for (axiom, _, _, _) in &table {
        ont.add_axiom(axiom.clone());
    }

    let index = ont.axiom_index();
    for ty in &AxiomType::ALL {
        assert_eq!(
            index.get(ty.clone()).len(),
            1,
            "exactly one {ty:?} axiom must be retrievable from the index"
        );
    }

    // Incremental (add_axiom-maintained) index == freshly built index for every kind.
    let rebuilt = ont.build_index();
    for ty in &AxiomType::ALL {
        assert_eq!(
            index.get(ty.clone()).len(),
            rebuilt.get(ty.clone()).len(),
            "incremental index diverged from rebuilt index for {ty:?}"
        );
    }

    // The positive-assertion typed maps (the B1 completeness addition).
    assert_eq!(index.object_property_assertion_axioms().len(), 1);
    assert_eq!(index.data_property_assertion_axioms().len(), 1);
    let opa = &table
        .iter()
        .find(|(_, t, _, _)| *t == AxiomType::ObjectPropertyAssertion)
        .unwrap()
        .0;
    assert_eq!(
        index
            .object_property_assertions_by_source
            .get(&DF::new().named("http://ex.org/ki"))
            .map(Vec::len),
        Some(1),
        "ObjectPropertyAssertion must be indexed by its source individual"
    );

    // Removing the axiom clears both the per-type store and the typed map.
    let mut ont2 = ont.clone();
    ont2.remove_axiom(opa);
    assert_eq!(
        ont2.axiom_index()
            .get(AxiomType::ObjectPropertyAssertion)
            .len(),
        0
    );
    assert!(
        ont2.axiom_index()
            .object_property_assertions_by_source
            .is_empty(),
        "removing an ObjectPropertyAssertion must clear its typed map"
    );
}

/// `Ontology::signature()` must surface a canonical entity for **every** axiom
/// kind — one axiom of one kind in a fresh ontology must never yield an empty
/// signature nor drop that axiom's primary entity.
#[test]
fn test_signature_covers_every_axiom_kind() {
    for (axiom, ty, family, iri) in one_axiom_of_each_kind() {
        let mut ont = Ontology::new();
        ont.set_iri(IRI::new("http://ex.org/sig"));
        ont.add_axiom(axiom);

        let sig = ont
            .signature()
            .unwrap_or_else(|e| panic!("signature() failed for {ty:?}: {e}"));

        let found = match family {
            Family::Class => sig.classes.iter().any(|c| c.iri.as_str() == iri),
            Family::ObjectProperty => sig.object_properties.iter().any(|p| p.iri.as_str() == iri),
            Family::DataProperty => sig.data_properties.iter().any(|p| p.iri.as_str() == iri),
            Family::Individual => sig.individuals.iter().any(|i| match i {
                Individual::Named(n) => n.iri.as_str() == iri,
                _ => false,
            }),
            Family::AnnotationProperty => sig
                .annotation_properties
                .iter()
                .any(|p| p.iri.as_str() == iri),
            Family::Datatype => sig.datatypes.iter().any(|d| d.iri.as_str() == iri),
        };
        assert!(
            found,
            "signature() must surface {iri} (family {family:?}) contributed by {ty:?}"
        );
    }
}

/// `content_key()` is id-insensitive (parser-minted ids differ across files)
/// yet distinguishes every axiom kind/shape.
#[test]
fn test_content_key_is_id_insensitive_and_unique_per_kind() {
    let table = one_axiom_of_each_kind();

    let mut keys: Vec<String> = table.iter().map(|(ax, _, _, _)| ax.content_key()).collect();
    let unique_before = keys.clone();
    keys.sort();
    keys.dedup();
    assert_eq!(
        keys.len(),
        table.len(),
        "content_key must distinguish every axiom kind ({} unique of {})",
        keys.len(),
        table.len()
    );
    assert_eq!(unique_before.len(), table.len());

    // Id-insensitivity: two structurally identical axioms that differ only in
    // their (parser-minted) id must produce the same key.
    let df = DF::new();
    let mk = |id| {
        Axiom::SubClassOf(SubClassOfAxiom {
            id,
            subclass: df.class_ce("http://ex.org/KA"),
            superclass: df.class_ce("http://ex.org/KB"),
            annotations: vec![],
        })
    };
    assert_eq!(
        mk(1).content_key(),
        mk(999_999).content_key(),
        "content_key must ignore the axiom id"
    );
    let rule = |id| {
        let var = SWRLVariable::new(IRI::new("http://ex.org/kvar#x"));
        Axiom::Rule(SWRLRuleAxiom::new(
            id,
            SWRLRule::new(
                vec![SWRLAtom::ClassAtom {
                    predicate: df.class_ce("http://ex.org/KA"),
                    argument: SWRLIArgument::Variable(var.clone()),
                }],
                vec![SWRLAtom::ObjectPropertyAtom {
                    predicate: df.obj_prop("http://ex.org/kp"),
                    first_argument: SWRLIArgument::Variable(var.clone()),
                    second_argument: SWRLIArgument::Variable(var),
                }],
            ),
        ))
    };
    assert_eq!(
        rule(1).content_key(),
        rule(42).content_key(),
        "content_key must ignore the rule axiom id"
    );
}

/// The consolidated model types `DataRange` and `FacetRestriction` (B1: one
/// definition each, no horned-owl leak) round-trip through serde.
#[test]
fn test_datarange_and_facet_restriction_serde_roundtrip() {
    let ranges = vec![
        DataRange::Datatype(xsd_iri("integer")),
        DataRange::DataIntersectionOf(vec![
            DataRange::Datatype(xsd_iri("string")),
            DataRange::DataComplementOf(Box::new(DataRange::Datatype(xsd_iri("integer")))),
        ]),
        DataRange::DataUnionOf(vec![
            DataRange::Datatype(xsd_iri("boolean")),
            DataRange::Datatype(xsd_iri("string")),
        ]),
        DataRange::DataOneOf(vec![
            Literal::with_datatype("red".to_string(), xsd_iri("string")),
            Literal::with_datatype("blue".to_string(), xsd_iri("string")),
        ]),
        DataRange::DatatypeRestriction {
            datatype: xsd_iri("integer"),
            restrictions: vec![
                FacetRestriction {
                    facet: xsd_iri("minInclusive"),
                    value: Literal::with_datatype("0".to_string(), xsd_iri("integer")),
                },
                FacetRestriction {
                    facet: xsd_iri("maxInclusive"),
                    value: Literal::with_datatype("100".to_string(), xsd_iri("integer")),
                },
            ],
        },
    ];

    for range in ranges {
        let json = serde_json::to_string(&range).expect("DataRange must serialize");
        let back: DataRange = serde_json::from_str(&json).expect("DataRange must deserialize");
        assert_eq!(back, range, "DataRange serde round-trip must be lossless");
    }

    // FacetRestriction on its own.
    let fr = FacetRestriction {
        facet: xsd_iri("length"),
        value: Literal::with_datatype("42".to_string(), xsd_iri("integer")),
    };
    let json = serde_json::to_string(&fr).expect("FacetRestriction must serialize");
    let back: FacetRestriction =
        serde_json::from_str(&json).expect("FacetRestriction must deserialize");
    assert_eq!(back, fr);
}
