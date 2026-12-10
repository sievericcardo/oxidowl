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
/// merged; under the factory/ignore datatype policy it must stay consistent.
///
/// The fixture declares four `xsd:String` ranges (capital S, outside the OWL 2
/// datatype map). With the strict default the new policy raises a hard error,
/// which is asserted here; the no-false-inconsistency regression itself runs
/// with `ignore_unsupported_datatypes = true`, i.e. HermiT's factory semantics.
#[test]
fn full_mapped_store_is_consistent() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/functional_nominal_full_store.ofn"
    );
    let content = std::fs::read_to_string(path).expect("full-store fixture");
    let o = oxidowl::parsers::functional::parse(&content).expect("parse fixture");

    let mut strict = Reasoner::new(ReasonerConfig::default()).unwrap();
    for axiom in o.axioms() {
        strict.add_axiom(axiom.clone()).unwrap();
    }
    let error = strict
        .is_consistent()
        .err()
        .expect("strict default must reject the unknown xsd:String range");
    assert!(
        format!("{error}").contains("XMLSchema#String"),
        "the error must name the unknown datatype IRI: {error}"
    );

    let mut config = ReasonerConfig::default();
    config.reasoning.ignore_unsupported_datatypes = true;
    let mut ignore = Reasoner::new(config).unwrap();
    for axiom in o.axioms() {
        ignore.add_axiom(axiom.clone()).unwrap();
    }
    assert!(
        ignore.is_consistent().unwrap(),
        "full mapped store fixture must be consistent under the ignore datatype policy"
    );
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
    o.add_axiom(Axiom::DifferentIndividuals(DifferentIndividualsAxiom {
        id: 12,
        annotations: vec![],
        individuals: vec![ind(&format!("{R}b")), ind(&format!("{R}c"))],
    }));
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
    // E36 is a genuine TBox inconsistency only when the GCI antecedent is
    // `owl:Thing` (a non-empty domain): a named `Thing` class could be empty.
    let top = ClassExpression::Class(Class::thing());
    o.add_axiom(Axiom::SubClassOf(SubClassOfAxiom {
        id: 3,
        annotations: vec![],
        subclass: top.clone(),
        superclass: some(op(&format!("{R}p")), cls(&format!("{R}A"))),
    }));
    o.add_axiom(Axiom::SubClassOf(SubClassOfAxiom {
        id: 4,
        annotations: vec![],
        subclass: top,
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

/// E36 — Security negative control, TBox-only, no ABox. This is **logically
/// inconsistent** (`⊤ ⊑ ∃p.A`, `⊤ ⊑ ∃p.B`, functional `p`, `A` disjoint `B`:
/// every individual needs one p-successor in A and one in B, functionality
/// identifies them, disjointness clashes). RED-before: unmodified HEAD returns
/// `consistent` — the `Root` is exempt from functional enforcement (E34) and
/// carries no real `p`-successors, so the two GCI witnesses are never checked.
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
    let err = match factory.create_for_consistency_hyper(&witness()) {
        Ok(_) => panic!("hyper must decline ObjectHasValue"),
        Err(err) => err,
    };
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

// ── E36/E37 soundness regression suite ─────────────────────────────────────

fn assert_inconsistent(o: &Ontology, label: &str) {
    let mut reasoner = Reasoner::new(ReasonerConfig::default()).unwrap();
    for axiom in o.axioms() {
        reasoner.add_axiom(axiom.clone()).unwrap();
    }
    assert!(
        !reasoner.is_consistent().unwrap(),
        "{label} must be inconsistent"
    );
}

fn inverse_op(i: &str) -> ObjectPropertyExpression {
    ObjectPropertyExpression::InverseObjectProperty(ObjectProperty { iri: IRI::new(i) })
}

fn class_assertion(who: &str, class: &str, id: u64) -> Axiom {
    Axiom::ClassAssertion(ClassAssertionAxiom {
        id,
        annotations: vec![],
        individual: ind(&format!("{R}{who}")),
        class: cls(&format!("{R}{class}")),
    })
}

fn disjoint_ab(id: u64) -> Axiom {
    Axiom::DisjointClasses(DisjointClassesAxiom {
        id,
        annotations: vec![],
        classes: vec![cls(&format!("{R}A")), cls(&format!("{R}B"))],
    })
}

/// Control: the same two disjoint `∃p.` GCIs *without* functionality can be
/// satisfied by two different successors — the E36 clash must not be raised by
/// disjointness alone.
#[test]
fn e36_control_two_disjoint_exists_without_functional_is_consistent() {
    let mut o = tbox_only_control_ontology();
    let kept: Vec<_> = o
        .axioms()
        .iter()
        .filter(|a| !matches!(a, Axiom::FunctionalObjectProperty(_)))
        .cloned()
        .collect();
    o = Ontology::new();
    for a in kept {
        o.add_axiom(a);
    }
    assert_consistent(&o, "E36 control without FunctionalObjectProperty");
}

/// E34 guard: two *nominal* fillers of distinct individuals are not provably
/// disjoint (OWL has no UNA). A Root-level fix that re-merged Root would report
/// this inconsistent; it must stay consistent.
#[test]
fn e36_control_root_two_distinct_nominal_exists_stay_consistent() {
    let mut o = Ontology::new();
    o.add_axiom(Axiom::FunctionalObjectProperty(
        FunctionalObjectPropertyAxiom {
            id: 1,
            annotations: vec![],
            property: op(&format!("{R}p")),
        },
    ));
    let top = ClassExpression::Class(Class::thing());
    for (id, who) in [(2, "b"), (3, "c")] {
        o.add_axiom(Axiom::SubClassOf(SubClassOfAxiom {
            id,
            annotations: vec![],
            subclass: top.clone(),
            superclass: ClassExpression::ObjectHasValue {
                property: op(&format!("{R}p")),
                value: ind(&format!("{R}{who}")),
            },
        }));
    }
    assert_consistent(&o, "E36 nominal-filler control (no UNA)");
}

/// E37: `FunctionalObjectProperty(ObjectInverseOf(p))` must be enforced exactly
/// like `InverseFunctionalObjectProperty(p)` over plain ABox `p` edges.
#[test]
fn e37_functional_inverse_form_is_inconsistent() {
    let mut o = Ontology::new();
    o.add_axiom(Axiom::FunctionalObjectProperty(
        FunctionalObjectPropertyAxiom {
            id: 1,
            annotations: vec![],
            property: inverse_op(&format!("{R}p")),
        },
    ));
    o.add_axiom(obj_assertion("a", "p", "x", 2));
    o.add_axiom(obj_assertion("b", "p", "x", 3));
    o.add_axiom(class_assertion("a", "A", 4));
    o.add_axiom(class_assertion("b", "B", 5));
    o.add_axiom(disjoint_ab(6));
    assert_inconsistent(&o, "E37 Functional(inverse(p))");
}

/// E37 symmetric form: `InverseFunctionalObjectProperty(ObjectInverseOf(p))`
/// is `Functional(p)` and must clash on two distinct `p` values of one subject.
#[test]
fn e37_inverse_functional_inverse_form_is_inconsistent() {
    let mut o = Ontology::new();
    o.add_axiom(Axiom::InverseFunctionalObjectProperty(
        InverseFunctionalObjectPropertyAxiom {
            id: 1,
            annotations: vec![],
            property: inverse_op(&format!("{R}p")),
        },
    ));
    o.add_axiom(obj_assertion("a", "p", "x", 2));
    o.add_axiom(obj_assertion("a", "p", "y", 3));
    o.add_axiom(class_assertion("x", "A", 4));
    o.add_axiom(class_assertion("y", "B", 5));
    o.add_axiom(disjoint_ab(6));
    assert_inconsistent(&o, "E37 InverseFunctional(inverse(p))");
}

/// Control 7a: the canonical `InverseFunctionalObjectProperty(p)` (no inverse
/// expression) already works and must keep working.
#[test]
fn e37_control_canonical_inverse_functional_is_inconsistent() {
    let mut o = Ontology::new();
    o.add_axiom(inverse_functional_p());
    o.add_axiom(obj_assertion("a", "p", "x", 2));
    o.add_axiom(obj_assertion("b", "p", "x", 3));
    o.add_axiom(class_assertion("a", "A", 4));
    o.add_axiom(class_assertion("b", "B", 5));
    o.add_axiom(disjoint_ab(6));
    assert_inconsistent(&o, "canonical InverseFunctional(p)");
}

/// Control: two `p` successors with nominal fillers, distinct IRIs but no
/// `DifferentIndividuals` — OWL has no UNA, so they may denote the same object.
#[test]
fn e37_control_two_nominal_successors_without_una_is_consistent() {
    let mut o = Ontology::new();
    o.add_axiom(Axiom::FunctionalObjectProperty(
        FunctionalObjectPropertyAxiom {
            id: 1,
            annotations: vec![],
            property: op(&format!("{R}p")),
        },
    ));
    o.add_axiom(obj_assertion("a", "p", "b", 2));
    o.add_axiom(obj_assertion("a", "p", "c", 3));
    assert_consistent(&o, "two nominal successors without UNA");
}

/// Control: an explicit `DifferentIndividuals(b,c)` makes the same pair clash.
#[test]
fn e37_control_two_nominal_successors_with_una_is_inconsistent() {
    let mut o = Ontology::new();
    o.add_axiom(Axiom::FunctionalObjectProperty(
        FunctionalObjectPropertyAxiom {
            id: 1,
            annotations: vec![],
            property: op(&format!("{R}p")),
        },
    ));
    o.add_axiom(obj_assertion("a", "p", "b", 2));
    o.add_axiom(obj_assertion("a", "p", "c", 3));
    o.add_axiom(Axiom::DifferentIndividuals(DifferentIndividualsAxiom {
        id: 4,
        annotations: vec![],
        individuals: vec![ind(&format!("{R}b")), ind(&format!("{R}c"))],
    }));
    assert_inconsistent(&o, "two nominal successors with b ≠ c");
}

/// E36 inverse analogue: `InverseFunctional(p)` plus two `⊤ ⊑ ∃inv(p).A/B`
/// GCIs with disjoint fillers is inconsistent for the same reason as E36.
#[test]
fn e36_inverse_functional_root_two_disjoint_exists_is_inconsistent() {
    let mut o = Ontology::new();
    o.add_axiom(inverse_functional_p());
    o.add_axiom(disjoint_ab(2));
    let top = ClassExpression::Class(Class::thing());
    for (id, filler) in [(3, "A"), (4, "B")] {
        o.add_axiom(Axiom::SubClassOf(SubClassOfAxiom {
            id,
            annotations: vec![],
            subclass: top.clone(),
            superclass: some(inverse_op(&format!("{R}p")), cls(&format!("{R}{filler}"))),
        }));
    }
    assert_inconsistent(&o, "E36 inverse-functional Root GCI pair");
}

// ── R2: complex filler disjointness on the Root E36 path ─────────────────────

/// `⊤ ⊑ ∃p.C` GCI with an arbitrary complex filler.
// TEST RED — R2: complex-filler E36 cases below must fail against the old
// `DisjointnessMap`-only predicate (it abstains on unmapped complex fillers).
fn top_gci_some(filler: ClassExpression, id: u64) -> Axiom {
    Axiom::SubClassOf(SubClassOfAxiom {
        id,
        annotations: vec![],
        subclass: ClassExpression::Class(Class::thing()),
        superclass: some(op(&format!("{R}p")), filler),
    })
}

fn functional_p(id: u64) -> Axiom {
    Axiom::FunctionalObjectProperty(FunctionalObjectPropertyAxiom {
        id,
        annotations: vec![],
        property: op(&format!("{R}p")),
    })
}

fn disjoint_ac(id: u64) -> Axiom {
    Axiom::DisjointClasses(DisjointClassesAxiom {
        id,
        annotations: vec![],
        classes: vec![cls(&format!("{R}A")), cls(&format!("{R}C"))],
    })
}

/// Intersection decomposition: `∃p.(A ⊓ B)` and `∃p.C` with `A ⊥ C` have no
/// common witness for a functional `p` (the `A` conjunct already clashes).
#[test]
fn e36_complex_intersection_decomposition_is_inconsistent() {
    let mut o = Ontology::new();
    o.add_axiom(functional_p(1));
    o.add_axiom(disjoint_ac(2));
    o.add_axiom(top_gci_some(
        ClassExpression::ObjectIntersectionOf(vec![cls(&format!("{R}A")), cls(&format!("{R}B"))]),
        3,
    ));
    o.add_axiom(top_gci_some(cls(&format!("{R}C")), 4));
    assert_inconsistent(&o, "E36 intersection filler A ⊓ B vs C");
}

/// Union: `∃p.(A ⊔ B)` vs `∃p.C` is disjoint only when **every** disjunct is
/// disjoint from `C`; with both `A ⊥ C` and `B ⊥ C` there is no common witness.
#[test]
fn e36_complex_union_all_disjuncts_disjoint_is_inconsistent() {
    let mut o = Ontology::new();
    o.add_axiom(functional_p(1));
    o.add_axiom(disjoint_ac(2));
    o.add_axiom(Axiom::DisjointClasses(DisjointClassesAxiom {
        id: 3,
        annotations: vec![],
        classes: vec![cls(&format!("{R}B")), cls(&format!("{R}C"))],
    }));
    o.add_axiom(top_gci_some(
        ClassExpression::ObjectUnionOf(vec![cls(&format!("{R}A")), cls(&format!("{R}B"))]),
        4,
    ));
    o.add_axiom(top_gci_some(cls(&format!("{R}C")), 5));
    assert_inconsistent(&o, "E36 union filler A ⊔ B vs C (both disjoint)");
}

/// Control: with only `A ⊥ C` declared, the `B` disjunct may overlap `C`;
/// the union must NOT be claimed disjoint (`false` = unknown, never a clash).
#[test]
fn e36_complex_union_partial_disjoint_control_is_consistent() {
    let mut o = Ontology::new();
    o.add_axiom(functional_p(1));
    o.add_axiom(disjoint_ac(2));
    o.add_axiom(top_gci_some(
        ClassExpression::ObjectUnionOf(vec![cls(&format!("{R}A")), cls(&format!("{R}B"))]),
        3,
    ));
    o.add_axiom(top_gci_some(cls(&format!("{R}C")), 4));
    assert_consistent(&o, "E36 union filler A ⊔ B vs C (only A disjoint)");
}

/// Complement: `¬A` and `A` are syntactically complementary — no witness can
/// satisfy both, so a functional `p` makes the pair clash.
#[test]
fn e36_complex_complement_is_inconsistent() {
    let mut o = Ontology::new();
    o.add_axiom(functional_p(1));
    o.add_axiom(top_gci_some(
        ClassExpression::ObjectComplementOf(Box::new(cls(&format!("{R}A")))),
        2,
    ));
    o.add_axiom(top_gci_some(cls(&format!("{R}A")), 3));
    assert_inconsistent(&o, "E36 complement filler ¬A vs A");
}

fn nominal_filler(who: &str) -> ClassExpression {
    ClassExpression::ObjectOneOf(vec![ind(&format!("{R}{who}"))])
}

/// Nominals: `{x}` and `{y}` are disjoint only because `DifferentIndividuals`
/// explicitly says `x ≠ y` (no unique-name assumption).
#[test]
fn e36_complex_nominals_with_declared_differentness_is_inconsistent() {
    let mut o = Ontology::new();
    o.add_axiom(functional_p(1));
    o.add_axiom(top_gci_some(nominal_filler("x"), 2));
    o.add_axiom(top_gci_some(nominal_filler("y"), 3));
    o.add_axiom(Axiom::DifferentIndividuals(DifferentIndividualsAxiom {
        id: 4,
        annotations: vec![],
        individuals: vec![ind(&format!("{R}x")), ind(&format!("{R}y"))],
    }));
    assert_inconsistent(&o, "E36 nominal fillers {x} vs {y} with x ≠ y");
}

/// Control: the same two nominal fillers without `DifferentIndividuals` may
/// denote the same object, so the functional `p` witnesses can coincide.
#[test]
fn e36_complex_nominals_without_differentness_control_is_consistent() {
    let mut o = Ontology::new();
    o.add_axiom(functional_p(1));
    o.add_axiom(top_gci_some(nominal_filler("x"), 2));
    o.add_axiom(top_gci_some(nominal_filler("y"), 3));
    assert_consistent(&o, "E36 nominal fillers {x} vs {y} without x ≠ y");
}

/// Same intersection case on the inverse-functional Root path: the predicate
/// is shared by both call sites of `check_root_functional_disjoint_gcis`.
// TEST RED — R2 (inverse path).
#[test]
fn e36_inverse_complex_intersection_is_inconsistent() {
    let mut o = Ontology::new();
    o.add_axiom(inverse_functional_p());
    o.add_axiom(disjoint_ac(2));
    let inv_top_gci = |filler: ClassExpression, id: u64| {
        Axiom::SubClassOf(SubClassOfAxiom {
            id,
            annotations: vec![],
            subclass: ClassExpression::Class(Class::thing()),
            superclass: some(inverse_op(&format!("{R}p")), filler),
        })
    };
    o.add_axiom(inv_top_gci(
        ClassExpression::ObjectIntersectionOf(vec![cls(&format!("{R}A")), cls(&format!("{R}B"))]),
        3,
    ));
    o.add_axiom(inv_top_gci(cls(&format!("{R}C")), 4));
    assert_inconsistent(&o, "E36 inverse-functional intersection filler");
}

/// Rule 2 on a *pair*: `owl:Nothing` is disjoint with every filler, so a
/// functional `p` with both GCIs has no model. (This is a pairwise check; the
/// single-filler case below is a separate gap.)
// TEST RED — R2 (Nothing pair).
#[test]
fn e36_nothing_filler_vs_named_is_inconsistent() {
    let mut o = Ontology::new();
    o.add_axiom(functional_p(1));
    o.add_axiom(top_gci_some(ClassExpression::Class(Class::nothing()), 2));
    o.add_axiom(top_gci_some(cls(&format!("{R}A")), 3));
    assert_inconsistent(&o, "E36 owl:Nothing filler vs A");
}

/// R3 verdict fix: `∃R.⊥ ≡ ⊥`, so `⊤ ⊑ ∃p.owl:Nothing` has no model even
/// without a second GCI or a functional property. RED-before: FAILED
/// (engine answered `consistent`). Now un-ignored and pinned.
#[test]
fn e36_nothing_filler_alone_is_inconsistent() {
    let mut o = Ontology::new();
    o.add_axiom(functional_p(1));
    o.add_axiom(top_gci_some(ClassExpression::Class(Class::nothing()), 2));
    assert_inconsistent(&o, "E36 owl:Nothing filler alone");
}

// ── R3: empty-successor clash on every node (not just Root) ──────────────────

fn top_gci_min(n: u32, filler: ClassExpression, id: u64) -> Axiom {
    Axiom::SubClassOf(SubClassOfAxiom {
        id,
        annotations: vec![],
        subclass: ClassExpression::Class(Class::thing()),
        superclass: ClassExpression::ObjectMinCardinality {
            property: op(&format!("{R}p")),
            cardinality: n,
            filler: Box::new(filler),
        },
    })
}

fn abox_class_expr(who: &str, class: ClassExpression, id: u64) -> Axiom {
    Axiom::ClassAssertion(ClassAssertionAxiom {
        id,
        annotations: vec![],
        individual: ind(&format!("{R}{who}")),
        class,
    })
}

fn bottom() -> ClassExpression {
    ClassExpression::Class(Class::nothing())
}

/// `≥1 R.⊥` demands a successor in the empty set: no model.
// TEST RED — R3 (Root GCI min-cardinality form).
#[test]
fn empty_min_cardinality_gci_is_inconsistent() {
    let mut o = Ontology::new();
    o.add_axiom(top_gci_min(1, bottom(), 1));
    assert_inconsistent(&o, "⊤ ⊑ ≥1 p.⊥");
}

/// ABox analogue on a named individual: `∃p.⊥(a)` is a direct clash.
// TEST RED — R3 (ABox existential).
#[test]
fn abox_empty_existential_is_inconsistent() {
    let mut o = Ontology::new();
    o.add_axiom(abox_class_expr(
        "a",
        some(op(&format!("{R}p")), bottom()),
        1,
    ));
    assert_inconsistent(&o, "∃p.⊥(a)");
}

/// ABox `≥1 p.⊥(a)` is the same impossible requirement.
// TEST RED — R3 (ABox min-cardinality).
#[test]
fn abox_empty_min_cardinality_is_inconsistent() {
    let mut o = Ontology::new();
    o.add_axiom(abox_class_expr(
        "a",
        ClassExpression::ObjectMinCardinality {
            property: op(&format!("{R}p")),
            cardinality: 1,
            filler: Box::new(bottom()),
        },
        1,
    ));
    assert_inconsistent(&o, "≥1 p.⊥(a)");
}

/// Control: `∀R.⊥` is satisfiable when `R` has no successor (no GCI forces one).
#[test]
fn universal_bottom_gci_control_is_consistent() {
    let mut o = Ontology::new();
    o.add_axiom(functional_p(1));
    o.add_axiom(Axiom::SubClassOf(SubClassOfAxiom {
        id: 2,
        annotations: vec![],
        subclass: ClassExpression::Class(Class::thing()),
        superclass: ClassExpression::ObjectAllValuesFrom {
            property: op(&format!("{R}p")),
            filler: Box::new(bottom()),
        },
    }));
    assert_consistent(&o, "⊤ ⊑ ∀p.⊥ control");
}

/// ABox control: `∀p.⊥(a)` with no `p(a, ·)` fact is consistent.
#[test]
fn abox_universal_bottom_control_is_consistent() {
    let mut o = Ontology::new();
    o.add_axiom(abox_class_expr(
        "a",
        ClassExpression::ObjectAllValuesFrom {
            property: op(&format!("{R}p")),
            filler: Box::new(bottom()),
        },
        1,
    ));
    assert_consistent(&o, "∀p.⊥(a) control");
}

/// Control: an existential with a satisfiable filler must not clash.
#[test]
fn existential_satisfiable_filler_control_is_consistent() {
    let mut o = Ontology::new();
    o.add_axiom(functional_p(1));
    o.add_axiom(top_gci_some(cls(&format!("{R}A")), 2));
    assert_consistent(&o, "⊤ ⊑ ∃p.A control");
}

/// Control: `≥0 R.⊥` imposes no successor and must not clash.
#[test]
fn zero_min_cardinality_bottom_control_is_consistent() {
    let mut o = Ontology::new();
    o.add_axiom(top_gci_min(0, bottom(), 1));
    assert_consistent(&o, "⊤ ⊑ ≥0 p.⊥ control");
}

// ── R1: `merge_duplicate_nominal_successors` is reachable from Root ──────────
//
// Call graph (traditional engine):
//   run loop (`executor.rs:773`) → `apply_rule` (`:858`, `CompletionRule::AtMost`)
//   → `apply_at_most_rule` (`:1504`) → `apply_at_most_cardinality` (`:1548`)
//   → `merge_duplicate_nominal_successors` (`:1581`, called at `:1562`, *before*
//     `resolve_max_cardinality`'s Root exemption at `:1661`).
// `Tableau::queue_rule_for_concept` (`mod.rs:2470`) queues `AtMost` for any
// `ObjectMaxCardinality` label, including the Root's `⊤ ⊑ ≤n …` GCI encoding.
//
// The helper groups successors by their `Nominal` label string and merges only
// *within* a group. `get_or_create_nominal_node` (`mod.rs:3092`) is canonical, so
// a repeated `∃p.{a}` GCI reuses one node: the "duplicate" group has one member
// and nothing is merged. Distinct nominals land in distinct groups and are
// never merged by this path (the E34 hazard is handled by the functional-merge
// Root exemption and the E36 GCI check, not here). Both cases below must stay
// consistent, so a Root filter here would be dead code — no filter needed.

fn top_gci_max(n: u32, filler: ClassExpression, id: u64) -> Axiom {
    Axiom::SubClassOf(SubClassOfAxiom {
        id,
        annotations: vec![],
        subclass: ClassExpression::Class(Class::thing()),
        superclass: ClassExpression::ObjectMaxCardinality {
            property: op(&format!("{R}p")),
            cardinality: n,
            filler: Box::new(filler),
        },
    })
}

/// A repeated `⊤ ⊑ ∃p.{a}` GCI plus `⊤ ⊑ {a}` (Root itself carries `Nominal(a)`)
/// and `⊤ ⊑ ≤1 p.⊤` drives the merge helper with `node_id == Root`. The witness
/// is the canonical nominal node, so the group has one member: merging is a
/// no-op and the verdict must stay consistent.
#[test]
fn root_at_most_with_duplicate_same_nominal_gci_is_consistent() {
    let mut o = Ontology::new();
    o.add_axiom(top_gci_some(nominal_filler("a"), 1));
    o.add_axiom(top_gci_some(nominal_filler("a"), 2));
    o.add_axiom(Axiom::SubClassOf(SubClassOfAxiom {
        id: 3,
        annotations: vec![],
        subclass: ClassExpression::Class(Class::thing()),
        superclass: nominal_filler("a"),
    }));
    o.add_axiom(top_gci_max(1, ClassExpression::Class(Class::thing()), 4));
    assert_consistent(&o, "Root AtMost with duplicate same-nominal GCI");
}

/// Boundary: two *distinct* nominal witnesses on Root are in separate groups,
/// so the helper never merges them. Without unique names `a` and `b` may
/// denote the same object, so `⊤ ⊑ ≤1 p.⊤` is satisfiable and the verdict stays
/// consistent. A filter that removed Root from this helper would not change
/// either verdict — evidence that no filter is needed.
#[test]
fn root_at_most_with_two_distinct_nominals_without_una_is_consistent() {
    let mut o = Ontology::new();
    o.add_axiom(top_gci_some(nominal_filler("a"), 1));
    o.add_axiom(top_gci_some(nominal_filler("b"), 2));
    o.add_axiom(top_gci_max(1, ClassExpression::Class(Class::thing()), 3));
    assert_consistent(&o, "Root AtMost with two distinct nominal witnesses");
}
