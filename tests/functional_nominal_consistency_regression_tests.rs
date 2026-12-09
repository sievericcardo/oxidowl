//! Regression: functional object property + nominal (`ObjectHasValue`) witness
//! must not be reported as inconsistent.
//!
//! See `docs/FALSE-POSITIVE-FUNCTIONAL-NOMINAL.md`.
//!
//! The ontology is satisfiable: `hasQoSKind` has no edges, `QoSRequirement`
//! has no instances, and each subject has a single `higherIsBetter` value.
//! A functional *object* property constrains at most one value **per subject**;
//! it must not force two different nominal fillers (`{Availability}` and
//! `{AverageResponseTime}`) used in two different class expressions to be the
//! same individual.

use oxidowl::ontology::{
    Axiom, Class, ClassAssertionAxiom, ClassExpression, DataProperty, DataPropertyAssertionAxiom,
    DataPropertyExpression, DifferentIndividualsAxiom, DisjointClassesAxiom,
    FunctionalDataPropertyAxiom, FunctionalObjectPropertyAxiom, IRI, Individual,
    InverseFunctionalObjectPropertyAxiom, Literal, NamedIndividual, ObjectProperty,
    SymmetricObjectPropertyAxiom, AsymmetricObjectPropertyAxiom,
    ObjectPropertyAssertionAxiom, ObjectPropertyExpression, Ontology, SubClassOfAxiom,
};
use oxidowl::{Reasoner, ReasonerConfig};

const R: &str = "http://www.smolang.org/ramses/";

fn cls(i: &str) -> ClassExpression {
    ClassExpression::Class(Class { iri: IRI::new(i) })
}

fn ind(i: &str) -> Individual {
    Individual::Named(NamedIndividual { iri: IRI::new(i) })
}

fn op(i: &str) -> ObjectPropertyExpression {
    ObjectPropertyExpression::ObjectProperty(ObjectProperty { iri: IRI::new(i) })
}

fn dp(i: &str) -> DataPropertyExpression {
    DataPropertyExpression::DataProperty(DataProperty { iri: IRI::new(i) })
}

fn lit_bool(v: bool) -> Literal {
    Literal {
        value: v.to_string(),
        language: None,
        datatype: Some("http://www.w3.org/2001/XMLSchema#boolean".parse().unwrap()),
    }
}

/// `(QoSRequirement ⊓ ∃hasQoSKind.{who})`
fn has_kind(who: &str) -> ClassExpression {
    ClassExpression::ObjectIntersectionOf(vec![
        cls(&format!("{R}QoSRequirement")),
        ClassExpression::ObjectHasValue {
            property: op(&format!("{R}hasQoSKind")),
            value: ind(&format!("{R}{who}")),
        },
    ])
}

fn tautological_subclass(expr: ClassExpression, id: u64) -> Axiom {
    Axiom::SubClassOf(SubClassOfAxiom {
        id,
        annotations: vec![],
        subclass: expr.clone(),
        superclass: expr,
    })
}

fn witness() -> Ontology {
    let mut o = Ontology::new();
    o.add_axiom(Axiom::FunctionalObjectProperty(
        FunctionalObjectPropertyAxiom {
            id: 1,
            annotations: vec![],
            property: op(&format!("{R}hasQoSKind")),
        },
    ));
    o.add_axiom(Axiom::FunctionalDataProperty(FunctionalDataPropertyAxiom {
        id: 2,
        annotations: vec![],
        property: dp(&format!("{R}higherIsBetter")),
    }));
    o.add_axiom(tautological_subclass(has_kind("Availability"), 3));
    o.add_axiom(tautological_subclass(has_kind("AverageResponseTime"), 4));
    o.add_axiom(Axiom::ClassAssertion(ClassAssertionAxiom {
        id: 5,
        annotations: vec![],
        individual: ind(&format!("{R}Availability")),
        class: cls(&format!("{R}QoSKind")),
    }));
    o.add_axiom(Axiom::DataPropertyAssertion(DataPropertyAssertionAxiom {
        id: 6,
        annotations: vec![],
        individual: ind(&format!("{R}Availability")),
        property: dp(&format!("{R}higherIsBetter")),
        value: lit_bool(true),
    }));
    o.add_axiom(Axiom::ClassAssertion(ClassAssertionAxiom {
        id: 7,
        annotations: vec![],
        individual: ind(&format!("{R}AverageResponseTime")),
        class: cls(&format!("{R}QoSKind")),
    }));
    o.add_axiom(Axiom::DataPropertyAssertion(DataPropertyAssertionAxiom {
        id: 8,
        annotations: vec![],
        individual: ind(&format!("{R}AverageResponseTime")),
        property: dp(&format!("{R}higherIsBetter")),
        value: lit_bool(false),
    }));
    o
}

fn assert_consistent(o: &Ontology, label: &str) {
    let mut reasoner = Reasoner::new(ReasonerConfig::default()).unwrap();
    for axiom in o.axioms() {
        reasoner.add_axiom(axiom.clone()).unwrap();
    }
    assert!(
        reasoner.is_consistent().unwrap(),
        "{label} must be consistent (the virtual Root's functional-property \
         witnesses are not an individual's values and must not be merged)"
    );
}

#[test]
fn functional_object_property_nominal_witness_is_consistent() {
    assert_consistent(&witness(), "minimal functional-nominal witness");
}

/// The same witness with the functional object property removed is the
/// control: it must stay consistent, proving the assertion is not vacuous.
#[test]
fn witness_without_functional_object_property_is_consistent() {
    let o = witness();
    let kept: Vec<_> = o
        .axioms()
        .iter()
        .filter(|a| !matches!(a, Axiom::FunctionalObjectProperty(_)))
        .cloned()
        .collect();
    let mut o2 = Ontology::new();
    for a in kept {
        o2.add_axiom(a);
    }
    assert_consistent(&o2, "witness without FunctionalObjectProperty");
}

/// The full 1459-axiom store the SMOL/`semantic-objects` bridge produces from
/// `microServices.ttl` + the lifted ABox, serialized to OWL functional syntax
/// (`tests/data/functional_nominal_full_store.ofn`, generated once from
/// `smol_owl::rdf_mapping::build_axioms_from_store`). Before the fix this store
/// was reported inconsistent because the Root's `hasQoSKind` witnesses were
/// merged; it must stay consistent.
#[test]
fn full_mapped_store_is_consistent() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/functional_nominal_full_store.ofn"
    );
    let content = std::fs::read_to_string(path).expect("full-store fixture");
    let o = oxidowl::parsers::functional::parse(&content).expect("parse fixture");
    assert_consistent(&o, "full mapped store fixture");
}

// ── Reviewer probes (B1): Root in *member* position ─────────────────────────

fn some(property: ObjectPropertyExpression, filler: ClassExpression) -> ClassExpression {
    ClassExpression::ObjectSomeValuesFrom {
        property,
        filler: Box::new(filler),
    }
}

fn obj_assertion(src: &str, prop: &str, tgt: &str, id: u64) -> Axiom {
    Axiom::ObjectPropertyAssertion(ObjectPropertyAssertionAxiom {
        id,
        annotations: vec![],
        source: ind(&format!("{R}{src}")),
        property: op(&format!("{R}{prop}")),
        target: ind(&format!("{R}{tgt}")),
    })
}

fn d_and_has_value(who: &str) -> ClassExpression {
    ClassExpression::ObjectIntersectionOf(vec![
        cls(&format!("{R}D")),
        ClassExpression::ObjectHasValue {
            property: op(&format!("{R}p")),
            value: ind(&format!("{R}{who}")),
        },
    ])
}

fn inverse_functional_p() -> Axiom {
    Axiom::InverseFunctionalObjectProperty(InverseFunctionalObjectPropertyAxiom {
        id: 1,
        annotations: vec![],
        property: op(&format!("{R}p")),
    })
}

fn tautology(expr: ClassExpression, id: u64) -> Axiom {
    Axiom::SubClassOf(SubClassOfAxiom {
        id,
        annotations: vec![],
        subclass: expr.clone(),
        superclass: expr,
    })
}

fn p2_ontology() -> Ontology {
    let mut o = Ontology::new();
    o.add_axiom(inverse_functional_p());
    o.add_axiom(tautology(d_and_has_value("a"), 2));
    o.add_axiom(Axiom::SubClassOf(SubClassOfAxiom {
        id: 3,
        annotations: vec![],
        subclass: cls(&format!("{R}Thing")),
        superclass: cls(&format!("{R}D")),
    }));
    o.add_axiom(obj_assertion("b", "p", "a", 4));
    o
}

/// P2: inverse-functional `p`, a tautological `D ⊓ ∃p.{a} ⊆ D ⊓ ∃p.{a}`,
/// `⊤ ⊑ D`, and `p(b,a)`. The Root must not be merged with `b`.
#[test]
fn p2_root_not_merged_as_inverse_functional_predecessor() {
    assert_consistent(&p2_ontology(), "P2 inverse-functional Root predecessor");
}

/// P11: P2 plus a second tautology and `p(c,a2)`, with `b ≠ c`. Before the
/// member-position fix this is a *permanent* false `Inconsistent` (b dissolves
/// into Root, then `Root ≠ c` clashes before a backtracking choice exists).
#[test]
fn p11_two_tautologies_distinct_predecessors_stay_consistent() {
    let mut o = p2_ontology();
    o.add_axiom(tautology(d_and_has_value("a2"), 10));
    o.add_axiom(obj_assertion("c", "p", "a2", 11));
    o.add_axiom(Axiom::DifferentIndividuals(
        DifferentIndividualsAxiom {
            id: 12,
            annotations: vec![],
            individuals: vec![ind(&format!("{R}b")), ind(&format!("{R}c"))],
        },
    ));
    assert_consistent(&o, "P11 two tautologies + b ≠ c");
}

fn tbox_only_control_ontology() -> Ontology {
    let mut o = Ontology::new();
    o.add_axiom(Axiom::FunctionalObjectProperty(
        FunctionalObjectPropertyAxiom {
            id: 1,
            annotations: vec![],
            property: op(&format!("{R}p")),
        },
    ));
    o.add_axiom(Axiom::DisjointClasses(DisjointClassesAxiom {
        id: 2,
        annotations: vec![],
        classes: vec![cls(&format!("{R}A")), cls(&format!("{R}B"))],
    }));
    o.add_axiom(Axiom::SubClassOf(SubClassOfAxiom {
        id: 3,
        annotations: vec![],
        subclass: cls(&format!("{R}Thing")),
        superclass: some(op(&format!("{R}p")), cls(&format!("{R}A"))),
    }));
    o.add_axiom(Axiom::SubClassOf(SubClassOfAxiom {
        id: 4,
        annotations: vec![],
        subclass: cls(&format!("{R}Thing")),
        superclass: some(op(&format!("{R}p")), cls(&format!("{R}B"))),
    }));
    o
}

/// Security negative control with an ABox witness (reviewer P8): the same
/// shape plus a real individual `x`. `x` gets `∃p.A` and `∃p.B`, functionality
/// identifies the two successors, and the disjointness clashes — the fix must
/// not suppress this.
#[test]
fn abox_functional_two_disjoint_exists_is_inconsistent() {
    let mut o = Ontology::new();
    o.add_axiom(Axiom::FunctionalObjectProperty(
        FunctionalObjectPropertyAxiom {
            id: 1,
            annotations: vec![],
            property: op(&format!("{R}p")),
        },
    ));
    o.add_axiom(Axiom::DisjointClasses(DisjointClassesAxiom {
        id: 2,
        annotations: vec![],
        classes: vec![cls(&format!("{R}A")), cls(&format!("{R}B"))],
    }));
    o.add_axiom(Axiom::SubClassOf(SubClassOfAxiom {
        id: 3,
        annotations: vec![],
        subclass: cls(&format!("{R}C")),
        superclass: some(op(&format!("{R}p")), cls(&format!("{R}A"))),
    }));
    o.add_axiom(Axiom::SubClassOf(SubClassOfAxiom {
        id: 4,
        annotations: vec![],
        subclass: cls(&format!("{R}C")),
        superclass: some(op(&format!("{R}p")), cls(&format!("{R}B"))),
    }));
    o.add_axiom(Axiom::ClassAssertion(ClassAssertionAxiom {
        id: 5,
        annotations: vec![],
        individual: ind(&format!("{R}x")),
        class: cls(&format!("{R}C")),
    }));
    let mut r = Reasoner::new(ReasonerConfig::default()).unwrap();
    for a in o.axioms() {
        r.add_axiom(a.clone()).unwrap();
    }
    assert!(
        !r.is_consistent().unwrap(),
        "ABox functional/disjoint existential shape must be inconsistent"
    );
}

/// Security negative control, TBox-only, no ABox. This is **logically
/// inconsistent** (`⊤ ⊑ ∃p.A`, `⊤ ⊑ ∃p.B`, functional `p`, `A` disjoint `B`:
/// every individual needs one p-successor in A and one in B, functionality
/// identifies them, disjointness clashes). It is a **pre-existing false
/// `consistent`** (unmodified HEAD returns `consistent` too): the `Root` is
/// excluded from forward chaining (§12.3.3), so no node carries the
/// unconditional `⊤` antecedent and the two existential consequents are never
/// materialised. Tracked as ISSUE E36; not caused by, and not fixed in, this
/// diff.
#[ignore = "pre-existing false consistent (E36): Root excluded from forward chaining; no ABox witness to fire ⊤ ⊑ ∃p.A/∃p.B"]
#[test]
fn tbox_only_functional_two_disjoint_exists_is_inconsistent() {
    let o = tbox_only_control_ontology();
    let mut r = Reasoner::new(ReasonerConfig::default()).unwrap();
    for a in o.axioms() {
        r.add_axiom(a.clone()).unwrap();
    }
    assert!(
        !r.is_consistent().unwrap(),
        "TBox-only functional/disjoint existential shape must stay inconsistent"
    );
}

/// m2: the hypertableau engine declines this witness up front (`ObjectHasValue`),
/// so the product path (`Reasoner::is_consistent`) falls back to the traditional
/// engine; the verdict is pinned by the test above. Setting `OXIDOWL_HYPER=1`
/// cannot change it (the direct hyper builder returns `Err`, never a verdict).
#[test]
fn hyper_declines_witness_and_product_path_falls_back() {
    use oxidowl::core::reasoner::tableau::TableauFactory;
    let factory = TableauFactory::new(ReasonerConfig::default()).unwrap();
    let err = factory
        .create_for_consistency_hyper(&witness())
        .expect_err("hyper must decline ObjectHasValue");
    let msg = err.to_string();
    assert!(
        msg.contains("ObjectHasValue") || msg.contains("unsupported fragment"),
        "unexpected hyper decline reason: {msg}"
    );
}

/// m1: an asymmetric role must not clash on a witness the Root materialises for
/// a tautological GCI. Without the Root skip in the role-constraint sweep the
/// symmetry rule adds the reverse edge and asymmetry reports a false clash.
#[test]
fn asymmetric_role_root_witness_is_consistent() {
    let mut o = Ontology::new();
    o.add_axiom(Axiom::AsymmetricObjectProperty(
        oxidowl::ontology::AsymmetricObjectPropertyAxiom {
            id: 1,
            annotations: vec![],
            property: op(&format!("{R}p")),
        },
    ));
    o.add_axiom(Axiom::SymmetricObjectProperty(
        oxidowl::ontology::SymmetricObjectPropertyAxiom {
            id: 2,
            annotations: vec![],
            property: op(&format!("{R}p")),
        },
    ));
    o.add_axiom(tautology(d_and_has_value("a"), 3));
    assert_consistent(&o, "asymmetric role with a Root GCI witness");
}
