//! OWLAPI `Node` / `NodeSet` and hierarchy-semantics parity (javadoc contract).
//!
//! Each test is written red-before against the singleton/fixed-node behaviour:
//! * equivalence nodes group equivalents, top/bottom nodes include them;
//! * `getEquivalentClasses(named)` contains the queried class, an anonymous
//!   expression without named equivalents yields an empty node;
//! * strict / direct sub- and super-class queries work for complex class
//!   expressions and honour `ce ≡ owl:Thing` / `ce ≡ owl:Nothing`;
//! * domains/ranges honour `direct`;
//! * capability advertisement matches what `isEntailed` actually answers;
//! * answers are identical with and without `precomputeInferences`.

#[path = "helpers/mod.rs"]
mod helpers;

use helpers::df::DF;
use oxidowl::ontology::axioms::AxiomType;
use oxidowl::ontology::datatypes::DatatypeDefinitionAxiom;
use oxidowl::ontology::{
    AnnotationPropertyDomainAxiom, AnnotationPropertyRangeAxiom, AnnotationSubject,
    AnnotationValue, ClassExpression, DataPropertyExpression, DataRange, Entity, IRI,
    ObjectPropertyExpression, Ontology, OntologyRef, SWRLAtom, SWRLIArgument, SWRLRule,
    SWRLRuleAxiom, SWRLVariable,
};
use oxidowl::{
    InferenceType, Node, NodeSet, OWLReasoner, OWLReasonerConfiguration, TableauOWLReasoner,
    TableauReasonerFactory,
};
use std::sync::Arc;

const EX: &str = "http://ex.org/ns#";
const OWL: &str = "http://www.w3.org/2002/07/owl#";

fn onto_ref(o: Ontology) -> OntologyRef {
    Arc::new(std::sync::RwLock::new(o))
}

fn reasoner(ont: Ontology) -> TableauOWLReasoner {
    TableauReasonerFactory
        .create_tableau_reasoner(&onto_ref(ont), &OWLReasonerConfiguration::default())
        .expect("tableau reasoner")
}

fn node_keys<T: Clone + Eq + std::hash::Hash + std::fmt::Display>(node: &Node<T>) -> Vec<String> {
    let mut keys: Vec<String> = node
        .get_entities()
        .iter()
        .map(ToString::to_string)
        .collect();
    keys.sort();
    keys
}

fn set_keys<T: Clone + Eq + std::hash::Hash + std::fmt::Display>(
    nodes: &NodeSet<T>,
) -> Vec<String> {
    let mut keys: Vec<String> = nodes
        .get_flattened()
        .iter()
        .map(ToString::to_string)
        .collect();
    keys.sort();
    keys
}

fn class_key(ce: &ClassExpression) -> String {
    match ce {
        ClassExpression::Class(c) => c.iri.to_string(),
        other => format!("{other}"),
    }
}

fn class_node_keys(node: &Node<ClassExpression>) -> Vec<String> {
    let mut keys: Vec<String> = node.get_entities().iter().map(class_key).collect();
    keys.sort();
    keys
}

fn class_set_keys(nodes: &NodeSet<ClassExpression>) -> Vec<String> {
    let mut keys: Vec<String> = nodes.get_flattened().iter().map(class_key).collect();
    keys.sort();
    keys
}

fn prop_key(p: &ObjectPropertyExpression) -> String {
    match p {
        ObjectPropertyExpression::ObjectProperty(p) => p.iri.to_string(),
        ObjectPropertyExpression::InverseObjectProperty(p) => format!("inv({})", p.iri),
        ObjectPropertyExpression::PropertyChain(_) => "<chain>".to_string(),
    }
}

fn data_prop_key(p: &DataPropertyExpression) -> String {
    match p {
        DataPropertyExpression::DataProperty(p) => p.iri.to_string(),
    }
}

#[test]
fn node_and_node_set_group_equivalents_and_flatten() {
    let a = ClassExpression::Class(oxidowl::ontology::Class::new(IRI::new(&format!("{EX}A"))));
    let b = ClassExpression::Class(oxidowl::ontology::Class::new(IRI::new(&format!("{EX}B"))));
    let node = Node::new([a.clone(), b.clone()].into_iter().collect());
    let set = NodeSet::new([node].into_iter().collect());
    assert_eq!(
        set.get_nodes().len(),
        1,
        "equivalent entities form ONE node"
    );
    assert_eq!(
        set.entities(),
        [a.clone(), b.clone()].into_iter().collect(),
        "entities() must flatten all node members"
    );
    assert!(!set.is_top_singleton());
    assert!(!set.is_bottom_singleton());
    let top = Node::top_node(a.clone());
    assert!(NodeSet::new([top].into_iter().collect()).is_top_singleton());
    let bottom = Node::bottom_node(b);
    assert!(NodeSet::new([bottom].into_iter().collect()).is_bottom_singleton());
}

/// `A ≡ B`, `G ≡ owl:Thing`, `K ⊑ owl:Nothing`, `A ⊑ C`.
fn class_fixture() -> (DF, TableauOWLReasoner, ClassExpression) {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let g = df.class_ce(format!("{EX}G"));
    let k = df.class_ce(format!("{EX}K"));
    let c = df.class_ce(format!("{EX}C"));
    let mut ont = df.build_ontology(vec![
        df.equivalent_classes(vec![a.clone(), b.clone()]),
        df.equivalent_classes(vec![g.clone(), df.owl_thing()]),
        df.sub_class_of(k.clone(), df.owl_nothing()),
        df.sub_class_of(a.clone(), c.clone()),
    ]);
    df.auto_declare(&mut ont);
    (df, reasoner(ont), a)
}

#[test]
fn top_and_bottom_nodes_include_all_equivalents() {
    let (_df, r, a) = class_fixture();
    let top = class_node_keys(&r.get_top_class_node().unwrap());
    assert_eq!(
        top,
        vec![format!("{EX}G"), format!("{OWL}Thing")],
        "top node must contain owl:Thing and every class equivalent to it"
    );
    assert!(r.get_top_class_node().unwrap().is_top_node());

    let bottom = class_node_keys(&r.get_bottom_class_node().unwrap());
    assert_eq!(
        bottom,
        vec![format!("{EX}K"), format!("{OWL}Nothing")],
        "bottom node must contain owl:Nothing and every unsatisfiable named class"
    );
    assert!(r.get_bottom_class_node().unwrap().is_bottom_node());

    let eq_a = class_node_keys(&r.get_equivalent_classes(&a).unwrap());
    assert_eq!(
        eq_a,
        vec![format!("{EX}A"), format!("{EX}B")],
        "getEquivalentClasses(A) must be the equivalence node and contain A"
    );
    assert!(r.get_equivalent_classes(&a).unwrap().contains(&a));
}

#[test]
fn strict_and_direct_subclasses_of_thing_and_nothing() {
    let (df, r, _a) = class_fixture();
    let thing = df.owl_thing();
    let nothing = df.owl_nothing();

    let subs_all = class_set_keys(&r.get_sub_classes(&thing, false).unwrap());
    for expected in [
        format!("{EX}A"),
        format!("{EX}B"),
        format!("{EX}C"),
        format!("{EX}K"),
    ] {
        assert!(
            subs_all.contains(&expected),
            "all named classes except Thing-equivalents must be strict subs of Thing; got {subs_all:?}"
        );
    }
    assert!(
        !subs_all
            .iter()
            .any(|k| k == &format!("{OWL}Thing") || k == &format!("{EX}G")),
        "Thing and its equivalents are not strict subclasses of Thing"
    );

    let subs_direct = class_set_keys(&r.get_sub_classes(&thing, true).unwrap());
    assert!(
        subs_direct.contains(&format!("{EX}C")),
        "C is the direct subclass of Thing once A/B are filtered; got {subs_direct:?}"
    );
    assert!(
        !subs_direct.contains(&format!("{EX}A")) && !subs_direct.contains(&format!("{EX}B")),
        "A and B are indirect through C; got {subs_direct:?}"
    );

    assert!(
        r.get_sub_classes(&nothing, false).unwrap().is_empty(),
        "owl:Nothing has no strict subclasses"
    );
    assert!(
        r.get_sub_classes(&nothing, true).unwrap().is_empty(),
        "owl:Nothing has no direct subclasses"
    );
    assert!(
        r.get_super_classes(&thing, false).unwrap().is_empty(),
        "owl:Thing has no strict superclasses"
    );
    assert!(
        r.get_super_classes(&thing, true).unwrap().is_empty(),
        "owl:Thing has no direct superclasses"
    );
}

#[test]
fn anonymous_expression_without_named_equivalents_yields_empty_node() {
    let df = DF::new();
    let r = df.class_ce(format!("{EX}R"));
    let c = df.class_ce(format!("{EX}C"));
    let anonymous = df.some_values_from(df.obj_prop(format!("{EX}p")), c);
    let mut ont = df.build_ontology(vec![]);
    df.auto_declare(&mut ont);
    let rsn = reasoner(ont);
    let _ = r;
    let node = rsn.get_equivalent_classes(&anonymous).unwrap();
    assert_eq!(
        node.get_size(),
        0,
        "anonymous class with no named equivalents must yield an EMPTY node"
    );
}

/// `A ⊑ ∃R.C`, `B ⊑ ∃R.C`, `D ⊑ A`, `∃R.C ⊑ E`.
fn complex_fixture() -> (DF, TableauOWLReasoner, ClassExpression, ClassExpression) {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let d = df.class_ce(format!("{EX}D"));
    let c = df.class_ce(format!("{EX}C"));
    let e = df.class_ce(format!("{EX}E"));
    let r = df.obj_prop(format!("{EX}R"));
    let exists = df.some_values_from(r, c);
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), exists.clone()),
        df.sub_class_of(b.clone(), exists.clone()),
        df.sub_class_of(d.clone(), a.clone()),
        df.sub_class_of(exists.clone(), e.clone()),
    ]);
    df.auto_declare(&mut ont);
    (df, reasoner(ont), exists, e)
}

#[test]
fn complex_expression_subclasses_are_strict_and_direct_is_filtered() {
    let (_df, r, exists, _e) = complex_fixture();
    let subs = class_set_keys(&r.get_sub_classes(&exists, false).unwrap());
    for expected in [format!("{EX}A"), format!("{EX}B"), format!("{EX}D")] {
        assert!(
            subs.contains(&expected),
            "strict subclasses of ∃R.C must include {expected}; got {subs:?}"
        );
    }
    let nodes = &r.get_sub_classes(&exists, false).unwrap();
    assert_eq!(
        nodes.get_nodes().len(),
        3,
        "each named subclass is its own node (no equivalents here)"
    );
    let direct = class_set_keys(&r.get_sub_classes(&exists, true).unwrap());
    assert_eq!(
        direct,
        vec![format!("{EX}A"), format!("{EX}B")],
        "D is indirect through A; got {direct:?}"
    );
}

#[test]
fn complex_expression_supers_include_named_entailed_supers() {
    let (_df, r, exists, e) = complex_fixture();
    let supers = class_set_keys(&r.get_super_classes(&exists, false).unwrap());
    assert!(
        supers.contains(&class_key(&e)),
        "named entailed super E must be reported; got {supers:?}"
    );
    assert!(
        supers.iter().any(|k| k == &format!("{OWL}Thing")),
        "owl:Thing is a super of every class; got {supers:?}"
    );
    assert!(
        !supers.iter().any(|k| k == &format!("{EX}A")),
        "A is a SUBclass of ∃R.C, not a super; got {supers:?}"
    );
}

#[test]
fn equivalent_to_top_or_nothing_short_circuits_sub_or_super_queries() {
    let df = DF::new();
    let g = df.class_ce(format!("{EX}G"));
    let k = df.class_ce(format!("{EX}K"));
    let mut ont = df.build_ontology(vec![
        df.equivalent_classes(vec![g.clone(), df.owl_thing()]),
        df.sub_class_of(k.clone(), df.owl_nothing()),
    ]);
    df.auto_declare(&mut ont);
    let r = reasoner(ont);
    assert!(
        r.get_super_classes(&g, false).unwrap().is_empty(),
        "G ≡ Thing has no strict supers"
    );
    assert!(
        r.get_super_classes(&g, true).unwrap().is_empty(),
        "G ≡ Thing has no direct supers"
    );
    assert!(
        r.get_sub_classes(&k, false).unwrap().is_empty(),
        "K ≡ Nothing has no strict subs"
    );
    assert!(
        r.get_sub_classes(&k, true).unwrap().is_empty(),
        "K ≡ Nothing has no direct subs"
    );
}

#[test]
fn object_property_domains_and_ranges_honour_direct() {
    let df = DF::new();
    let p = df.obj_prop(format!("{EX}R"));
    let s = df.obj_prop(format!("{EX}S"));
    let d1 = df.class_ce(format!("{EX}D1"));
    let d2 = df.class_ce(format!("{EX}D2"));
    let e1 = df.class_ce(format!("{EX}E1"));
    let e2 = df.class_ce(format!("{EX}E2"));
    let mut ont = df.build_ontology(vec![
        df.sub_object_property_of(p.clone(), s.clone()),
        df.object_property_domain(p.clone(), d1.clone()),
        df.object_property_domain(s.clone(), d2.clone()),
        df.object_property_range(p.clone(), e1.clone()),
        df.object_property_range(s.clone(), e2.clone()),
    ]);
    df.auto_declare(&mut ont);
    let r = reasoner(ont);

    let d_direct = class_set_keys(&r.get_object_property_domains(&p, true).unwrap());
    assert_eq!(d_direct, vec![class_key(&d1)]);
    let d_all = class_set_keys(&r.get_object_property_domains(&p, false).unwrap());
    assert_eq!(d_all, vec![class_key(&d1), class_key(&d2)]);
    let e_direct = class_set_keys(&r.get_object_property_ranges(&p, true).unwrap());
    assert_eq!(e_direct, vec![class_key(&e1)]);
    let e_all = class_set_keys(&r.get_object_property_ranges(&p, false).unwrap());
    assert_eq!(e_all, vec![class_key(&e1), class_key(&e2)]);
}

#[test]
fn data_property_domains_and_ranges_honour_direct() {
    let df = DF::new();
    let p = df.data_prop(format!("{EX}DP"));
    let s = df.data_prop(format!("{EX}DS"));
    let d1 = df.class_ce(format!("{EX}DD1"));
    let d2 = df.class_ce(format!("{EX}DD2"));
    let mut ont = df.build_ontology(vec![
        df.sub_data_property_of(p.clone(), s.clone()),
        df.data_property_domain(p.clone(), d1.clone()),
        df.data_property_domain(s.clone(), d2.clone()),
        df.data_property_range(p.clone(), df.data_range_integer()),
        df.data_property_range(
            s.clone(),
            df.data_range_dt("http://www.w3.org/2001/XMLSchema#string"),
        ),
    ]);
    df.auto_declare(&mut ont);
    let r = reasoner(ont);

    assert_eq!(
        class_set_keys(&r.get_data_property_domains(&p, true).unwrap()),
        vec![class_key(&d1)]
    );
    let all = class_set_keys(&r.get_data_property_domains(&p, false).unwrap());
    assert!(all.contains(&class_key(&d1)) && all.contains(&class_key(&d2)));
    let r_direct = r
        .get_data_property_ranges(&p, true)
        .unwrap()
        .get_flattened()
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    assert!(
        r_direct.iter().any(|x| x.contains("integer")),
        "only DP's own integer range is direct; got {r_direct:?}"
    );
    let r_all = r
        .get_data_property_ranges(&p, false)
        .unwrap()
        .get_flattened()
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    assert!(
        r_all.iter().any(|x| x.contains("integer")) && r_all.iter().any(|x| x.contains("string")),
        "the indirect string range must be inherited; got {r_all:?}"
    );
}

#[test]
fn property_equivalence_nodes_and_top_bottom_equivalents() {
    let df = DF::new();
    let p = df.obj_prop(format!("{EX}P"));
    let q = df.obj_prop(format!("{EX}Q"));
    let top = df.obj_prop(format!("{OWL}topObjectProperty"));
    let top_eq = df.obj_prop(format!("{EX}TOP"));
    let bottom = df.obj_prop(format!("{OWL}bottomObjectProperty"));
    let bottom_eq = df.obj_prop(format!("{EX}BOTTOM"));
    let dp = df.data_prop(format!("{EX}DP"));
    let dq = df.data_prop(format!("{EX}DQ"));
    let dtop = df.data_prop(format!("{OWL}topDataProperty"));
    let dtop_eq = df.data_prop(format!("{EX}DTOP"));
    let dbottom = df.data_prop(format!("{OWL}bottomDataProperty"));
    let dbottom_eq = df.data_prop(format!("{EX}DBOTTOM"));
    let mut ont = df.build_ontology(vec![
        df.equivalent_object_properties(vec![p.clone(), q.clone()]),
        df.equivalent_object_properties(vec![top.clone(), top_eq.clone()]),
        df.equivalent_object_properties(vec![bottom.clone(), bottom_eq.clone()]),
        df.equivalent_data_properties(vec![dp.clone(), dq.clone()]),
        df.equivalent_data_properties(vec![dtop.clone(), dtop_eq.clone()]),
        df.equivalent_data_properties(vec![dbottom.clone(), dbottom_eq.clone()]),
    ]);
    df.auto_declare(&mut ont);
    let r = reasoner(ont);

    let pq = r.get_equivalent_object_properties(&p).unwrap();
    assert_eq!(
        node_keys(&pq),
        vec![prop_key(&p), prop_key(&q)],
        "equivalent object properties must form ONE node"
    );
    assert!(pq.contains(&p), "the queried property must be in its node");
    let dp_dq = r.get_equivalent_data_properties(&dp).unwrap();
    assert_eq!(
        node_keys(&dp_dq),
        vec![data_prop_key(&dp), data_prop_key(&dq)]
    );

    let top_node = r.get_top_object_property_node().unwrap();
    let top_keys: Vec<String> = top_node.get_entities().iter().map(prop_key).collect();
    assert!(
        top_keys.contains(&prop_key(&top)) && top_keys.contains(&prop_key(&top_eq)),
        "top object property node must include its equivalents; got {top_keys:?}"
    );
    let bottom_node = r.get_bottom_object_property_node().unwrap();
    let bottom_keys: Vec<String> = bottom_node.get_entities().iter().map(prop_key).collect();
    assert!(
        bottom_keys.contains(&prop_key(&bottom)) && bottom_keys.contains(&prop_key(&bottom_eq)),
        "bottom object property node must include its equivalents; got {bottom_keys:?}"
    );
    let dtop_node = r.get_top_data_property_node().unwrap();
    let dtop_keys: Vec<String> = dtop_node.get_entities().iter().map(data_prop_key).collect();
    assert!(
        dtop_keys.contains(&data_prop_key(&dtop)) && dtop_keys.contains(&data_prop_key(&dtop_eq))
    );
    let dbottom_node = r.get_bottom_data_property_node().unwrap();
    let dbottom_keys: Vec<String> = dbottom_node
        .get_entities()
        .iter()
        .map(data_prop_key)
        .collect();
    assert!(
        dbottom_keys.contains(&data_prop_key(&dbottom))
            && dbottom_keys.contains(&data_prop_key(&dbottom_eq))
    );
}

/// One axiom of each `AxiomType` (mirrors the completeness table in
/// `axiom_index_completeness_tests`), used to verify the advertised capability
/// against the actual `isEntailed` answer.
fn one_axiom_of_each_kind(df: &DF) -> Vec<(oxidowl::ontology::axioms::Axiom, AxiomType)> {
    use oxidowl::ontology::axioms::Axiom;
    let class = || df.class_ce(format!("{EX}KC"));
    let obj_prop = || df.obj_prop(format!("{EX}kp"));
    let data_prop = || df.data_prop(format!("{EX}kdp"));
    let ind = || df.named(format!("{EX}ki"));
    let ap = df.annotation_property(format!("{EX}kap"));
    let xsd_integer = IRI::new("http://www.w3.org/2001/XMLSchema#integer");
    vec![
        (
            Axiom::Declaration(oxidowl::ontology::axioms::DeclarationAxiom {
                id: df.next_id(),
                entity: Entity::Class(IRI::new(&format!("{EX}kDeclared"))),
            }),
            AxiomType::Declaration,
        ),
        (
            df.sub_class_of(class(), df.class_ce(format!("{EX}KC2"))),
            AxiomType::SubClassOf,
        ),
        (
            df.equivalent_classes(vec![class(), df.class_ce(format!("{EX}KC3"))]),
            AxiomType::EquivalentClasses,
        ),
        (
            df.disjoint_classes(vec![class(), df.class_ce(format!("{EX}KC4"))]),
            AxiomType::DisjointClasses,
        ),
        (
            df.disjoint_union(
                class(),
                vec![
                    df.class_ce(format!("{EX}KU1")),
                    df.class_ce(format!("{EX}KU2")),
                ],
            ),
            AxiomType::DisjointUnion,
        ),
        (
            df.sub_object_property_of(obj_prop(), df.obj_prop(format!("{EX}kq"))),
            AxiomType::SubObjectPropertyOf,
        ),
        (
            df.equivalent_object_properties(vec![obj_prop(), df.obj_prop(format!("{EX}kp2"))]),
            AxiomType::EquivalentObjectProperties,
        ),
        (
            df.disjoint_object_properties(vec![obj_prop(), df.obj_prop(format!("{EX}kp3"))]),
            AxiomType::DisjointObjectProperties,
        ),
        (
            df.inverse_object_properties(obj_prop(), df.obj_prop(format!("{EX}kp4"))),
            AxiomType::InverseObjectProperties,
        ),
        (
            df.object_property_domain(obj_prop(), class()),
            AxiomType::ObjectPropertyDomain,
        ),
        (
            df.object_property_range(obj_prop(), class()),
            AxiomType::ObjectPropertyRange,
        ),
        (
            df.functional_object_property(obj_prop()),
            AxiomType::FunctionalObjectProperty,
        ),
        (
            df.inverse_functional_object_property(obj_prop()),
            AxiomType::InverseFunctionalObjectProperty,
        ),
        (
            df.reflexive_object_property(obj_prop()),
            AxiomType::ReflexiveObjectProperty,
        ),
        (
            df.irreflexive_object_property(obj_prop()),
            AxiomType::IrreflexiveObjectProperty,
        ),
        (
            df.symmetric_object_property(obj_prop()),
            AxiomType::SymmetricObjectProperty,
        ),
        (
            df.asymmetric_object_property(obj_prop()),
            AxiomType::AsymmetricObjectProperty,
        ),
        (
            df.transitive_object_property(obj_prop()),
            AxiomType::TransitiveObjectProperty,
        ),
        (
            df.sub_data_property_of(data_prop(), df.data_prop(format!("{EX}kdp2"))),
            AxiomType::SubDataPropertyOf,
        ),
        (
            df.equivalent_data_properties(vec![data_prop(), df.data_prop(format!("{EX}kdp3"))]),
            AxiomType::EquivalentDataProperties,
        ),
        (
            df.disjoint_data_properties(vec![data_prop(), df.data_prop(format!("{EX}kdp4"))]),
            AxiomType::DisjointDataProperties,
        ),
        (
            df.data_property_domain(data_prop(), class()),
            AxiomType::DataPropertyDomain,
        ),
        (
            df.data_property_range(data_prop(), df.data_range_integer()),
            AxiomType::DataPropertyRange,
        ),
        (
            df.functional_data_property(data_prop()),
            AxiomType::FunctionalDataProperty,
        ),
        (
            df.same_individual(vec![ind(), df.named(format!("{EX}ki2"))]),
            AxiomType::SameIndividual,
        ),
        (
            df.different_individuals(vec![ind(), df.named(format!("{EX}ki3"))]),
            AxiomType::DifferentIndividuals,
        ),
        (
            df.class_assertion(class(), ind()),
            AxiomType::ClassAssertion,
        ),
        (
            df.object_property_assertion(obj_prop(), ind(), df.named(format!("{EX}ki4"))),
            AxiomType::ObjectPropertyAssertion,
        ),
        (
            df.data_property_assertion(data_prop(), ind(), df.int_literal(1)),
            AxiomType::DataPropertyAssertion,
        ),
        (
            df.negative_object_property_assertion(obj_prop(), ind(), df.named(format!("{EX}ki5"))),
            AxiomType::NegativeObjectPropertyAssertion,
        ),
        (
            df.negative_data_property_assertion(data_prop(), ind(), df.int_literal(2)),
            AxiomType::NegativeDataPropertyAssertion,
        ),
        (
            Axiom::AnnotationAssertion(oxidowl::ontology::axioms::AnnotationAssertionAxiom {
                id: df.next_id(),
                subject: AnnotationSubject::IRI(IRI::new(&format!("{EX}KC"))),
                property: ap.clone(),
                value: AnnotationValue::Literal(df.literal("label")),
                annotations: vec![],
            }),
            AxiomType::AnnotationAssertion,
        ),
        (
            Axiom::SubAnnotationPropertyOf(
                oxidowl::ontology::axioms::SubAnnotationPropertyOfAxiom {
                    id: df.next_id(),
                    sub_property: ap.clone(),
                    super_property: df.annotation_property(format!("{EX}kap2")),
                    annotations: vec![],
                },
            ),
            AxiomType::SubAnnotationPropertyOf,
        ),
        (
            Axiom::AnnotationPropertyDomain(AnnotationPropertyDomainAxiom {
                id: df.next_id(),
                property: ap.clone(),
                domain: class(),
                annotations: vec![],
            }),
            AxiomType::AnnotationPropertyDomain,
        ),
        (
            Axiom::AnnotationPropertyRange(AnnotationPropertyRangeAxiom {
                id: df.next_id(),
                property: ap.clone(),
                range: DataRange::Datatype(xsd_integer.clone()),
                annotations: vec![],
            }),
            AxiomType::AnnotationPropertyRange,
        ),
        {
            let var_x = SWRLVariable::new(IRI::new(&format!("{EX}kvarx")));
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
            )
        },
        (
            df.has_key(class(), vec![obj_prop()], vec![data_prop()]),
            AxiomType::HasKey,
        ),
        (
            Axiom::DatatypeDefinition(DatatypeDefinitionAxiom {
                id: df.next_id(),
                datatype: IRI::new(&format!("{EX}kCustomDT")),
                data_range: DataRange::Datatype(xsd_integer),
                annotations: vec![],
            }),
            AxiomType::DatatypeDefinition,
        ),
    ]
}

#[test]
fn capability_flag_matches_entailment_answers_for_every_axiom_type() {
    let df = DF::new();
    let ont = df.build_ontology(vec![]);
    let r = reasoner(ont);
    let axioms = one_axiom_of_each_kind(&df);
    assert_eq!(axioms.len(), AxiomType::ALL.len());
    let mut checked = std::collections::HashSet::new();
    for (axiom, ty) in axioms {
        let supported = r.is_entailment_checking_supported(&ty);
        let answer = r.is_entailed(&axiom);
        assert_eq!(
            supported,
            answer.is_ok(),
            "{ty:?}: isEntailmentCheckingSupported={supported} but isEntailed answered {answer:?}"
        );
        checked.insert(ty);
    }
    assert_eq!(checked.len(), AxiomType::ALL.len());
}

#[test]
fn precompute_does_not_change_any_answer() {
    let (df, r, exists, _e) = complex_fixture();
    let thing = df.owl_thing();
    let before = (
        class_node_keys(&r.get_top_class_node().unwrap()),
        class_node_keys(&r.get_bottom_class_node().unwrap()),
        class_set_keys(&r.get_sub_classes(&thing, false).unwrap()),
        class_set_keys(&r.get_sub_classes(&exists, false).unwrap()),
        class_set_keys(&r.get_sub_classes(&exists, true).unwrap()),
        class_set_keys(&r.get_super_classes(&exists, false).unwrap()),
        class_set_keys(
            &r.get_object_property_domains(&df.obj_prop(format!("{EX}R")), true)
                .unwrap(),
        ),
    );
    r.precompute_inferences(&[
        InferenceType::ClassAssertions,
        InferenceType::ClassHierarchy,
        InferenceType::DataPropertyHierarchy,
        InferenceType::DisjointClasses,
        InferenceType::ObjectPropertyHierarchy,
        InferenceType::PropertyAssertions,
        InferenceType::SameIndividual,
        InferenceType::DifferentIndividuals,
    ])
    .unwrap();
    let after = (
        class_node_keys(&r.get_top_class_node().unwrap()),
        class_node_keys(&r.get_bottom_class_node().unwrap()),
        class_set_keys(&r.get_sub_classes(&thing, false).unwrap()),
        class_set_keys(&r.get_sub_classes(&exists, false).unwrap()),
        class_set_keys(&r.get_sub_classes(&exists, true).unwrap()),
        class_set_keys(&r.get_super_classes(&exists, false).unwrap()),
        class_set_keys(
            &r.get_object_property_domains(&df.obj_prop(format!("{EX}R")), true)
                .unwrap(),
        ),
    );
    assert_eq!(
        before, after,
        "precomputeInferences must not change answers"
    );
}

#[test]
fn complex_expression_probe_honours_the_explicit_candidate_bound() {
    use oxidowl::config::PerformanceConfig;
    let (_df, mut r, exists, _e) = complex_fixture();
    let full = class_set_keys(&r.get_sub_classes(&exists, false).unwrap());
    assert!(full.contains(&format!("{EX}A")) && full.contains(&format!("{EX}D")));

    r.set_performance_config(PerformanceConfig {
        max_hierarchy_probe_candidates: 1,
        ..Default::default()
    })
    .unwrap();
    let bounded = class_set_keys(&r.get_sub_classes(&exists, false).unwrap());
    assert!(
        bounded.iter().all(|c| full.contains(c)),
        "a truncated probe may under-report but must never report a wrong member: {bounded:?}"
    );
    assert!(
        bounded.len() < full.len(),
        "the bound must actually stop the probe: full={full:?}, bounded={bounded:?}"
    );
}

#[test]
fn inconsistency_gate_and_opt_out_are_unchanged() {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let mut ont = df.build_ontology(vec![
        df.disjoint_classes(vec![a.clone(), b.clone()]),
        df.class_assertion(a.clone(), df.named(format!("{EX}i"))),
        df.class_assertion(b.clone(), df.named(format!("{EX}i"))),
    ]);
    df.auto_declare(&mut ont);
    let default_r = reasoner(ont.clone());
    assert!(!default_r.is_consistent().unwrap());
    assert!(
        default_r.get_sub_classes(&a, false).is_err(),
        "inconsistent ontology must throw on hierarchy queries by default"
    );
    let mut config = OWLReasonerConfiguration::default();
    config.throw_inconsistent_ontology_exception = false;
    let opt_out = TableauReasonerFactory
        .create_tableau_reasoner(&onto_ref(ont), &config)
        .unwrap();
    assert!(
        opt_out.get_sub_classes(&a, false).is_ok(),
        "opt-out restores ex-falso answers"
    );
}

#[test]
fn node_set_helpers_keep_top_and_bottom_flags_after_grouping() {
    let thing = ClassExpression::Class(oxidowl::ontology::Class::thing());
    let nothing = ClassExpression::Class(oxidowl::ontology::Class::nothing());
    let g = ClassExpression::Class(oxidowl::ontology::Class::new(IRI::new(&format!("{EX}G"))));
    let k = ClassExpression::Class(oxidowl::ontology::Class::new(IRI::new(&format!("{EX}K"))));
    let top = Node::top_node_with([thing.clone(), g.clone()].into_iter().collect());
    let bottom = Node::bottom_node_with([nothing.clone(), k.clone()].into_iter().collect());
    let set = NodeSet::new([top, bottom].into_iter().collect());
    assert!(
        !set.is_top_singleton(),
        "a non-singleton top node is not a top singleton"
    );
    assert!(!set.is_bottom_singleton());
    assert_eq!(
        set.get_entities_minus_top_bottom(),
        [g.clone(), k.clone()].into_iter().collect(),
        "flatten-minus markers must keep the non-marker equivalents"
    );
    assert!(set.contains_entity(&g) && set.contains_entity(&k));
    let _ = (thing, nothing);
}
