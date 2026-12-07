//! DL-safe SWRL forward-chaining materialization tests.
//!
//! Covers [`oxidowl::swrl::SwrlMaterializer`] end to end:
//!
//! 1. a class rule (`Person(?x) → Student(?x)`) is applied while loading an
//!    ontology, so `is_instance_of` / `get_instances` / `is_entailed` all see
//!    the derived fact;
//! 2. chained rules reach their fixpoint in exactly two iterations;
//! 3. object-property rules — plain and through a sub-property;
//! 4. a data-property rule gated by the `swrlb:lessThan` built-in, with a
//!    negative control;
//! 5. `sameAs` binds the second argument through the union-find;
//! 6. `differentFrom` filters out instances without an explicit difference;
//! 7. an unsafe rule (head variable absent from the body) emits nothing;
//! 8. cyclic rules terminate at the iteration bound;
//! 9. `add_axiom(Rule)` does *not* materialize, while
//!    `Reasoner::materialize_swrl_rules` does — and is idempotent;
//! 10. derived axioms are plain assertions with fresh ids;
//! 11. property chains as body predicates (chain atom and chain ⊑ super);
//! 12. built-ins with output binding (`add`/`floor`/`stringConcat`/
//!     `substring`), built-in-before-input ordering and bound-output checks;
//! 13. role characteristics during matching (symmetric, transitive,
//!     object/data domain + range);
//! 14. negative assertions (individuals join the ABox domain, negated
//!     triples never satisfy a positive atom) and `differentFrom` binding
//!     the unbound side from explicit facts;
//! 15. DL-safety decisions: anonymous individuals never bind, a
//!     builtin-bound literal never grounds an individual head atom, an
//!     unknown built-in stays a failing filter.

mod helpers;

use helpers::df::DF;
use oxidowl::core::reasoner::statistics::ReasoningStatistics;
use oxidowl::{
    OWLReasonerConfiguration, Reasoner, ReasonerConfig, ReasonerFactory, TableauReasonerFactory,
    ontology::{
        Axiom, ClassAssertionAxiom, ClassExpression, DataProperty, DataPropertyExpression, IRI,
        Individual, Literal, NamedIndividual, ObjectProperty, ObjectPropertyAssertionAxiom,
        ObjectPropertyExpression, Ontology, SWRLAtom, SWRLDArgument, SWRLIArgument, SWRLRule,
        SWRLRuleAxiom, SWRLVariable, SubObjectPropertyOfAxiom, axioms::AxiomTrait,
    },
    swrl::SwrlMaterializer,
};

const EX: &str = "http://ex.org/";

fn var(name: &str) -> SWRLVariable {
    SWRLVariable::new(IRI::new(&format!("urn:swrl#{name}")))
}

fn named(iri: &str) -> Individual {
    Individual::Named(NamedIndividual { iri: IRI::new(iri) })
}

fn class_atom(class: ClassExpression, argument: SWRLIArgument) -> SWRLAtom {
    SWRLAtom::ClassAtom {
        predicate: class,
        argument,
    }
}

/// `headClass(?x) :- bodyClass(?x)` as a rule axiom with a fresh id.
fn class_rule(df: &DF, head: ClassExpression, body: ClassExpression) -> Axiom {
    Axiom::Rule(SWRLRuleAxiom::new(
        df.next_id(),
        SWRLRule::new(
            vec![class_atom(head, SWRLIArgument::Variable(var("x")))],
            vec![class_atom(body, SWRLIArgument::Variable(var("x")))],
        ),
    ))
}

fn class_assertion(class: ClassExpression, individual: Individual) -> Axiom {
    Axiom::ClassAssertion(ClassAssertionAxiom {
        id: 0,
        individual,
        class,
        annotations: Vec::new(),
    })
}

fn has_ancestor_axiom(source: &str, target: &str) -> Axiom {
    Axiom::ObjectPropertyAssertion(ObjectPropertyAssertionAxiom {
        id: 0,
        source: named(source),
        target: named(target),
        property: ObjectPropertyExpression::ObjectProperty(ObjectProperty {
            iri: IRI::new(&format!("{EX}hasAncestor")),
        }),
        annotations: Vec::new(),
    })
}

fn has_ancestor_property() -> ObjectPropertyExpression {
    ObjectPropertyExpression::ObjectProperty(ObjectProperty {
        iri: IRI::new(&format!("{EX}hasAncestor")),
    })
}

fn rule_count(ontology: &Ontology) -> usize {
    ontology
        .axioms()
        .iter()
        .filter(|axiom| matches!(axiom, Axiom::Rule(_)))
        .count()
}

// ─────────────────────────────────────────────────────────────────────────────
// 1. Class rule → instance queries and entailment
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn person_rule_materializes_student_instances() {
    let df = DF::new();
    let alice = named(&format!("{EX}alice"));
    let person = df.class_ce(format!("{EX}Person"));
    let student = df.class_ce(format!("{EX}Student"));

    let mut ontology = df.build_ontology(vec![
        class_assertion(person.clone(), alice.clone()),
        class_rule(&df, student.clone(), person),
    ]);
    df.auto_declare(&mut ontology);

    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner");
    reasoner
        .load_ontology(ontology)
        .expect("load ontology with rule");

    // The materialized ClassAssertion is visible to the instance queries.
    assert!(
        reasoner
            .is_instance_of(&alice, &student)
            .expect("is_instance_of"),
        "Person(alice) must materialize to Student(alice)"
    );
    let instances = reasoner
        .get_instances(&student, false)
        .expect("get_instances");
    assert!(
        instances.contains(&alice),
        "get_instances(Student) must contain alice, got {instances:?}"
    );

    // `is_entailed` on the OWL API surface.  The reasoner's own ontology is
    // already materialized, so the second load inside the factory is a no-op
    // — which also exercises idempotency.
    let ontology_ref = reasoner.get_ontology().expect("ontology loaded").clone();
    let api = TableauReasonerFactory
        .create_reasoner(&ontology_ref, &OWLReasonerConfiguration::default())
        .expect("api reasoner");
    let entailed = api
        .is_entailed(&class_assertion(student.clone(), alice.clone()))
        .expect("is_entailed");
    assert!(entailed, "ClassAssertion(Student, alice) must be entailed");

    // …and the same answer through the core entailment path.
    let mut stats = ReasoningStatistics::new();
    let core_entailed = reasoner
        .check_entailment(&class_assertion(student, alice), &ontology_ref, &mut stats)
        .expect("check_entailment");
    assert!(core_entailed);
}

// ─────────────────────────────────────────────────────────────────────────────
// 2. Chained rules
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn chained_class_rules_derive_in_two_iterations() {
    let df = DF::new();
    let alice = named(&format!("{EX}alice"));
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));

    let mut ontology = df.build_ontology(vec![
        class_assertion(a.clone(), alice.clone()),
        class_rule(&df, b.clone(), a),
        class_rule(&df, c.clone(), b),
    ]);
    df.auto_declare(&mut ontology);

    let materialization = SwrlMaterializer::new()
        .materialize(&ontology)
        .expect("materialization");
    assert_eq!(
        materialization.iterations, 2,
        "A→B fires in iteration 1, B→C in iteration 2"
    );
    assert_eq!(materialization.applications, 2);
    assert_eq!(materialization.derived_axioms.len(), 2);
    assert!(
        materialization
            .derived_axioms
            .iter()
            .any(|axiom| matches!(axiom, Axiom::ClassAssertion(assertion)
            if assertion.class == c && assertion.individual == alice))
    );

    // End to end through the reasoner.
    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner");
    reasoner.load_ontology(ontology).expect("load");
    assert!(
        reasoner.is_instance_of(&alice, &c).expect("is_instance_of"),
        "C(alice) must be derived through the chain A→B→C"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// 3. Object property rules
// ─────────────────────────────────────────────────────────────────────────────

/// Asserts `hasAncestor(source, target)` is present in the reasoner's
/// ontology both as an entailment and through the property-instance query.
fn assert_has_ancestor(reasoner: &mut Reasoner, source: &str, target: &str) {
    let ontology_ref = reasoner.get_ontology().expect("ontology loaded").clone();
    let mut stats = ReasoningStatistics::new();
    let entailed = reasoner
        .check_entailment(
            &has_ancestor_axiom(source, target),
            &ontology_ref,
            &mut stats,
        )
        .expect("check_entailment");
    assert!(
        entailed,
        "ObjectPropertyAssertion(hasAncestor, {source}, {target}) must be entailed"
    );

    let instances = reasoner
        .get_object_property_instances(&has_ancestor_property())
        .expect("get_object_property_instances");
    assert!(
        instances
            .iter()
            .any(|(s, t)| s == &named(source) && t == &named(target)),
        "hasAncestor instances must include ({source}, {target}), got {instances:?}"
    );
}

/// `hasAncestor(?x, ?y) :- hasParent(?x, ?y)` as a rule axiom.
fn has_ancestor_rule(df: &DF) -> Axiom {
    Axiom::Rule(SWRLRuleAxiom::new(
        df.next_id(),
        SWRLRule::new(
            vec![SWRLAtom::ObjectPropertyAtom {
                predicate: has_ancestor_property(),
                first_argument: SWRLIArgument::Variable(var("x")),
                second_argument: SWRLIArgument::Variable(var("y")),
            }],
            vec![SWRLAtom::ObjectPropertyAtom {
                predicate: ObjectPropertyExpression::ObjectProperty(ObjectProperty {
                    iri: IRI::new(&format!("{EX}hasParent")),
                }),
                first_argument: SWRLIArgument::Variable(var("x")),
                second_argument: SWRLIArgument::Variable(var("y")),
            }],
        ),
    ))
}

#[test]
fn object_property_rule_derives_the_assertion() {
    let df = DF::new();
    let alice = named(&format!("{EX}alice"));
    let bob = named(&format!("{EX}bob"));
    let has_parent = df.obj_prop(format!("{EX}hasParent"));

    let mut ontology = df.build_ontology(vec![
        df.object_property_assertion(has_parent, alice, bob),
        has_ancestor_rule(&df),
    ]);
    df.auto_declare(&mut ontology);

    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner");
    reasoner.load_ontology(ontology).expect("load");
    assert_has_ancestor(&mut reasoner, &format!("{EX}alice"), &format!("{EX}bob"));
}

#[test]
fn object_property_rule_fires_through_a_sub_property() {
    let df = DF::new();
    let alice = named(&format!("{EX}alice"));
    let bob = named(&format!("{EX}bob"));
    let has_father = df.obj_prop(format!("{EX}hasFather"));
    let has_parent = df.obj_prop(format!("{EX}hasParent"));

    let mut ontology = df.build_ontology(vec![
        Axiom::SubObjectPropertyOf(SubObjectPropertyOfAxiom {
            id: df.next_id(),
            sub_property: has_father.clone(),
            super_property: has_parent,
            annotations: Vec::new(),
        }),
        // Only `hasFather(alice, bob)` is asserted — the rule must still fire
        // because `hasFather ⊑ hasParent`.
        df.object_property_assertion(has_father, alice, bob),
        has_ancestor_rule(&df),
    ]);
    df.auto_declare(&mut ontology);

    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner");
    reasoner.load_ontology(ontology).expect("load");
    assert_has_ancestor(&mut reasoner, &format!("{EX}alice"), &format!("{EX}bob"));
}

// ─────────────────────────────────────────────────────────────────────────────
// 4. Data property rule with a built-in filter
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn data_property_rule_uses_the_less_than_builtin() {
    let df = DF::new();
    let alice = named(&format!("{EX}alice"));
    let bob = named(&format!("{EX}bob"));
    let age = DataPropertyExpression::DataProperty(DataProperty {
        iri: IRI::new(&format!("{EX}age")),
    });
    let minor = df.class_ce(format!("{EX}Minor"));

    let rule = Axiom::Rule(SWRLRuleAxiom::new(
        df.next_id(),
        SWRLRule::new(
            vec![class_atom(minor.clone(), SWRLIArgument::Variable(var("x")))],
            vec![
                SWRLAtom::DataPropertyAtom {
                    predicate: age.clone(),
                    first_argument: SWRLIArgument::Variable(var("x")),
                    second_argument: SWRLDArgument::Variable(var("age")),
                },
                SWRLAtom::BuiltInAtom {
                    predicate: IRI::new("http://www.w3.org/2003/11/swrlb#lessThan"),
                    arguments: vec![
                        SWRLDArgument::Variable(var("age")),
                        SWRLDArgument::Literal(df.int_literal(18)),
                    ],
                },
            ],
        ),
    ));

    let mut ontology = df.build_ontology(vec![
        df.data_property_assertion(age.clone(), alice.clone(), df.int_literal(10)),
        // Negative control: 20 is not < 18.
        df.data_property_assertion(age, bob.clone(), df.int_literal(20)),
        rule,
    ]);
    df.auto_declare(&mut ontology);

    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner");
    reasoner.load_ontology(ontology).expect("load");

    assert!(
        reasoner.is_instance_of(&alice, &minor).expect("alice"),
        "alice (age 10) must be materialized as a Minor"
    );
    assert!(
        !reasoner.is_instance_of(&bob, &minor).expect("bob"),
        "bob (age 20) must NOT be a Minor"
    );
    let instances = reasoner.get_instances(&minor, false).expect("instances");
    assert!(instances.contains(&alice), "got {instances:?}");
    assert!(!instances.contains(&bob), "got {instances:?}");
}

// ─────────────────────────────────────────────────────────────────────────────
// 5. sameAs binding
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn same_individual_atom_binds_through_the_union_find() {
    let df = DF::new();
    let alice = named(&format!("{EX}alice"));
    let alias = named(&format!("{EX}alias"));
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));

    // A(?x) ∧ sameAs(?x, ?y) → B(?y)
    let rule = Axiom::Rule(SWRLRuleAxiom::new(
        df.next_id(),
        SWRLRule::new(
            vec![class_atom(b.clone(), SWRLIArgument::Variable(var("y")))],
            vec![
                class_atom(a.clone(), SWRLIArgument::Variable(var("x"))),
                SWRLAtom::SameIndividualAtom {
                    first_argument: SWRLIArgument::Variable(var("x")),
                    second_argument: SWRLIArgument::Variable(var("y")),
                },
            ],
        ),
    ));

    let mut ontology = df.build_ontology(vec![
        class_assertion(a, alice.clone()),
        df.same_individual(vec![alice.clone(), alias.clone()]),
        rule,
    ]);
    df.auto_declare(&mut ontology);

    let materialization = SwrlMaterializer::new()
        .materialize(&ontology)
        .expect("materialization");
    assert!(
        materialization
            .derived_axioms
            .iter()
            .any(|axiom| matches!(axiom, Axiom::ClassAssertion(assertion)
                if assertion.class == b && assertion.individual == alice)),
        "B(alice) must be derived"
    );
    assert!(
        materialization
            .derived_axioms
            .iter()
            .any(|axiom| matches!(axiom, Axiom::ClassAssertion(assertion)
                if assertion.class == b && assertion.individual == alias)),
        "B(alias) must be derived through sameAs(alice, alias)"
    );

    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner");
    reasoner.load_ontology(ontology).expect("load");
    assert!(reasoner.is_instance_of(&alias, &b).expect("alias"));
    assert!(reasoner.is_instance_of(&alice, &b).expect("alice"));
}

// ─────────────────────────────────────────────────────────────────────────────
// 6. differentFrom filter
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn different_individuals_atom_filters_rule_instances() {
    let df = DF::new();
    let alice = named(&format!("{EX}alice"));
    let bob = named(&format!("{EX}bob"));
    let carol = named(&format!("{EX}carol"));
    let person = df.class_ce(format!("{EX}Person"));
    let stranger = df.obj_prop(format!("{EX}stranger"));

    // Person(?x) ∧ Person(?y) ∧ differentFrom(?x, ?y) → stranger(?x, ?y)
    let rule = Axiom::Rule(SWRLRuleAxiom::new(
        df.next_id(),
        SWRLRule::new(
            vec![SWRLAtom::ObjectPropertyAtom {
                predicate: stranger.clone(),
                first_argument: SWRLIArgument::Variable(var("x")),
                second_argument: SWRLIArgument::Variable(var("y")),
            }],
            vec![
                class_atom(person.clone(), SWRLIArgument::Variable(var("x"))),
                class_atom(person.clone(), SWRLIArgument::Variable(var("y"))),
                SWRLAtom::DifferentIndividualsAtom {
                    first_argument: SWRLIArgument::Variable(var("x")),
                    second_argument: SWRLIArgument::Variable(var("y")),
                },
            ],
        ),
    ));

    let mut ontology = df.build_ontology(vec![
        class_assertion(person.clone(), alice.clone()),
        class_assertion(person, bob.clone()),
        // carol is not asserted different from anyone → she never binds.
        df.class_assertion(df.class_ce(format!("{EX}Person")), carol.clone()),
        df.different_individuals(vec![alice.clone(), bob.clone()]),
        rule,
    ]);
    df.auto_declare(&mut ontology);

    let materialization = SwrlMaterializer::new()
        .materialize(&ontology)
        .expect("materialization");
    let stranger_pairs = |axiom: &Axiom| match axiom {
        Axiom::ObjectPropertyAssertion(assertion) if assertion.property == stranger => {
            Some((assertion.source.clone(), assertion.target.clone()))
        }
        _ => None,
    };
    let derived: Vec<(Individual, Individual)> = materialization
        .derived_axioms
        .iter()
        .filter_map(stranger_pairs)
        .collect();
    assert_eq!(
        derived.len(),
        2,
        "exactly the two ordered (alice, bob) / (bob, alice) pairs, got {derived:?}"
    );
    assert!(derived.contains(&(alice.clone(), bob.clone())));
    assert!(derived.contains(&(bob, alice)));
    assert!(
        !derived.iter().any(|(s, t)| s == &carol || t == &carol),
        "carol is never explicitly different from anyone"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// 7. DL-safety: unsafe rules emit nothing
// ─────────────────────────────────────────────────────────────────────────────
#[test]
fn unsafe_rule_emits_nothing() {
    let df = DF::new();
    let alice = named(&format!("{EX}alice"));
    let person = df.class_ce(format!("{EX}Person"));
    let student = df.class_ce(format!("{EX}Student"));

    // `?y` never occurs in the body → not DL-safe.
    let unsafe_rule = SWRLRule::new(
        vec![class_atom(
            student.clone(),
            SWRLIArgument::Variable(var("y")),
        )],
        vec![class_atom(
            person.clone(),
            SWRLIArgument::Variable(var("x")),
        )],
    );
    assert!(!unsafe_rule.is_safe(), "head variable ?y is unbound");

    let mut ontology = df.build_ontology(vec![
        class_assertion(person, alice.clone()),
        Axiom::Rule(SWRLRuleAxiom::new(df.next_id(), unsafe_rule)),
    ]);
    df.auto_declare(&mut ontology);

    let materialization = SwrlMaterializer::new()
        .materialize(&ontology)
        .expect("materialization must not fail");
    assert!(
        materialization.derived_axioms.is_empty(),
        "an unsafe rule must never emit a fact: {:?}",
        materialization.derived_axioms
    );
    assert_eq!(materialization.applications, 0);

    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner");
    reasoner.load_ontology(ontology).expect("load");
    assert!(
        !reasoner
            .is_instance_of(&alice, &student)
            .expect("is_instance_of"),
        "Student(alice) must not be derived from an unsafe rule"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// 8. Termination on cyclic rules
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn cyclic_rules_terminate_at_the_iteration_bound() {
    let df = DF::new();
    let alice = named(&format!("{EX}alice"));
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));

    let mut ontology = df.build_ontology(vec![
        class_assertion(a.clone(), alice.clone()),
        class_rule(&df, b.clone(), a.clone()),
        class_rule(&df, a, b.clone()),
    ]);
    df.auto_declare(&mut ontology);

    let mut materializer = SwrlMaterializer::new();
    materializer.max_iterations = 4;
    let materialization = materializer
        .materialize(&ontology)
        .expect("cyclic rules must terminate");
    assert!(
        materialization.iterations <= 4,
        "iterations must respect the bound, got {}",
        materialization.iterations
    );
    // `A(alice)` is asserted already, so only `B(alice)` is ever new — the
    // cycle cannot grow the fact base further.
    assert_eq!(materialization.derived_axioms.len(), 1);

    // Loading the same cyclic ontology must not hang either.
    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner");
    reasoner.load_ontology(ontology).expect("load");
    assert!(reasoner.is_instance_of(&alice, &b).expect("is_instance_of"));
}

// ─────────────────────────────────────────────────────────────────────────────
// 9. add_axiom does not materialize; materialize_swrl_rules does (idempotently)
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn materialize_swrl_rules_is_explicit_and_idempotent() {
    let df = DF::new();
    let alice = named(&format!("{EX}alice"));
    let person = df.class_ce(format!("{EX}Person"));
    let student = df.class_ce(format!("{EX}Student"));

    // Base ontology has the assertion but no rule yet.
    let mut ontology = df.build_ontology(vec![class_assertion(person.clone(), alice.clone())]);
    df.auto_declare(&mut ontology);

    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner");
    reasoner.load_ontology(ontology).expect("load");
    assert!(!reasoner.is_instance_of(&alice, &student).expect("before"));

    // Adding a rule axiom does NOT auto-materialize (documented contract).
    reasoner
        .add_axiom(class_rule(&df, student.clone(), person))
        .expect("add rule");
    assert!(
        !reasoner
            .is_instance_of(&alice, &student)
            .expect("after add_axiom"),
        "add_axiom(Rule) must not materialize automatically"
    );

    // The explicit entry point does.
    let added = reasoner
        .materialize_swrl_rules()
        .expect("materialize_swrl_rules");
    assert_eq!(added, 1, "exactly one ClassAssertion(Student, alice)");
    assert!(
        reasoner
            .is_instance_of(&alice, &student)
            .expect("after materialize")
    );
    let instances = reasoner.get_instances(&student, false).expect("instances");
    assert!(instances.contains(&alice), "got {instances:?}");

    // A second run derives nothing new.
    let again = reasoner
        .materialize_swrl_rules()
        .expect("second materialize_swrl_rules");
    assert_eq!(again, 0, "materialization must be idempotent");

    let ontology_ref = reasoner.get_ontology().expect("ontology loaded").clone();
    let guard = ontology_ref.read().expect("ontology lock");
    assert_eq!(rule_count(&guard), 1, "no duplicated rule axiom");
    let student_assertions = guard
        .axioms()
        .iter()
        .filter(|axiom| {
            matches!(axiom, Axiom::ClassAssertion(assertion)
                if assertion.class == student && assertion.individual == alice)
        })
        .count();
    assert_eq!(
        student_assertions, 1,
        "the derived fact must not be duplicated"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// 10. Derived facts are plain assertions with fresh ids and empty annotations
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn derived_axioms_are_plain_assertions_with_empty_annotations() {
    let df = DF::new();
    let alice = named(&format!("{EX}alice"));
    let person = df.class_ce(format!("{EX}Person"));
    let student = df.class_ce(format!("{EX}Student"));

    let mut ontology = df.build_ontology(vec![
        class_assertion(person.clone(), alice.clone()),
        class_rule(&df, student, person),
    ]);
    df.auto_declare(&mut ontology);
    let max_id_before = ontology
        .axioms()
        .iter()
        .map(AxiomTrait::axiom_id)
        .max()
        .unwrap_or(0);

    let materialization = SwrlMaterializer::new()
        .materialize(&ontology)
        .expect("materialization");
    assert_eq!(materialization.derived_axioms.len(), 1);
    for axiom in &materialization.derived_axioms {
        assert!(
            matches!(
                axiom,
                Axiom::ClassAssertion(ClassAssertionAxiom { annotations, .. }) if annotations.is_empty()
            ),
            "derived axioms carry empty annotations: {axiom:?}"
        );
        assert!(
            axiom.axiom_id() > max_id_before,
            "derived axiom ids must be fresh"
        );
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Shared helpers for the waves below
// ─────────────────────────────────────────────────────────────────────────────

fn obj_prop_atom(predicate: ObjectPropertyExpression, first: &str, second: &str) -> SWRLAtom {
    SWRLAtom::ObjectPropertyAtom {
        predicate,
        first_argument: SWRLIArgument::Variable(var(first)),
        second_argument: SWRLIArgument::Variable(var(second)),
    }
}

fn data_prop_atom(predicate: DataPropertyExpression, individual: &str, value: &str) -> SWRLAtom {
    SWRLAtom::DataPropertyAtom {
        predicate,
        first_argument: SWRLIArgument::Variable(var(individual)),
        second_argument: SWRLDArgument::Variable(var(value)),
    }
}

fn builtin_atom(iri: &str, arguments: Vec<SWRLDArgument>) -> SWRLAtom {
    SWRLAtom::BuiltInAtom {
        predicate: IRI::new(iri),
        arguments,
    }
}

fn var_arg(name: &str) -> SWRLDArgument {
    SWRLDArgument::Variable(var(name))
}

fn lit_arg(literal: Literal) -> SWRLDArgument {
    SWRLDArgument::Literal(literal)
}

/// `head :- body` as a rule axiom with a fresh id.
fn rule(df: &DF, head: Vec<SWRLAtom>, body: Vec<SWRLAtom>) -> Axiom {
    Axiom::Rule(SWRLRuleAxiom::new(df.next_id(), SWRLRule::new(head, body)))
}

/// Derived object-property pairs of `property`, in derivation order.
fn derived_obj_pairs(
    materialization: &oxidowl::swrl::SwrlMaterialization,
    property: &ObjectPropertyExpression,
) -> Vec<(Individual, Individual)> {
    materialization
        .derived_axioms
        .iter()
        .filter_map(|axiom| match axiom {
            Axiom::ObjectPropertyAssertion(assertion) if &assertion.property == property => {
                Some((assertion.source.clone(), assertion.target.clone()))
            }
            _ => None,
        })
        .collect()
}

/// Derived class assertions of `class`, in derivation order.
fn derived_instances(
    materialization: &oxidowl::swrl::SwrlMaterialization,
    class: &ClassExpression,
) -> Vec<Individual> {
    materialization
        .derived_axioms
        .iter()
        .filter_map(|axiom| match axiom {
            Axiom::ClassAssertion(assertion) if &assertion.class == class => {
                Some(assertion.individual.clone())
            }
            _ => None,
        })
        .collect()
}

/// Derived data-property values of `property` for `individual`.
fn derived_data_values(
    materialization: &oxidowl::swrl::SwrlMaterialization,
    property: &DataPropertyExpression,
    individual: &Individual,
) -> Vec<Literal> {
    materialization
        .derived_axioms
        .iter()
        .filter_map(|axiom| match axiom {
            Axiom::DataPropertyAssertion(assertion)
                if &assertion.property == property && &assertion.individual == individual =>
            {
                Some(assertion.value.clone())
            }
            _ => None,
        })
        .collect()
}

const SWRLB: &str = "http://www.w3.org/2003/11/swrlb#";

// ─────────────────────────────────────────────────────────────────────────────
// 11. Property chains as body predicates
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn chain_predicate_atom_matches_multi_hop_paths() {
    let df = DF::new();
    let alice = named(&format!("{EX}alice"));
    let bob = named(&format!("{EX}bob"));
    let carol = named(&format!("{EX}carol"));
    let has_parent = df.obj_prop(format!("{EX}hasParent"));
    let grandparent = df.obj_prop(format!("{EX}grandparent"));

    // grandparent(?x, ?y) :- ObjectPropertyChain(hasParent, hasParent)(?x, ?y)
    let chain =
        ObjectPropertyExpression::PropertyChain(vec![has_parent.clone(), has_parent.clone()]);
    let grandparent_rule = rule(
        &df,
        vec![obj_prop_atom(grandparent.clone(), "x", "y")],
        vec![obj_prop_atom(chain, "x", "y")],
    );

    let mut ontology = df.build_ontology(vec![
        df.object_property_assertion(has_parent.clone(), alice.clone(), bob.clone()),
        df.object_property_assertion(has_parent, bob.clone(), carol.clone()),
        grandparent_rule,
    ]);
    df.auto_declare(&mut ontology);

    let materialization = SwrlMaterializer::new()
        .materialize(&ontology)
        .expect("materialization");
    assert_eq!(
        derived_obj_pairs(&materialization, &grandparent),
        vec![(alice, carol)],
        "exactly the two-hop path must satisfy the chain predicate"
    );
}

#[test]
fn named_predicate_sees_property_chain_consequences() {
    let df = DF::new();
    let alice = named(&format!("{EX}alice"));
    let bob = named(&format!("{EX}bob"));
    let carol = named(&format!("{EX}carol"));
    let has_parent = df.obj_prop(format!("{EX}hasParent"));
    let has_ancestor = df.obj_prop(format!("{EX}hasAncestor"));
    let ancestor_path = df.obj_prop(format!("{EX}ancestorPath"));

    let mut ontology = df.build_ontology(vec![
        // hasParent ∘ hasParent ⊑ hasAncestor
        df.sub_object_property_of(
            ObjectPropertyExpression::PropertyChain(vec![has_parent.clone(), has_parent.clone()]),
            has_ancestor.clone(),
        ),
        df.object_property_assertion(has_parent.clone(), alice.clone(), bob.clone()),
        df.object_property_assertion(has_parent, bob.clone(), carol.clone()),
        rule(
            &df,
            vec![obj_prop_atom(ancestor_path.clone(), "x", "y")],
            vec![obj_prop_atom(has_ancestor, "x", "y")],
        ),
    ]);
    df.auto_declare(&mut ontology);

    let materialization = SwrlMaterializer::new()
        .materialize(&ontology)
        .expect("materialization");
    assert_eq!(
        derived_obj_pairs(&materialization, &ancestor_path),
        vec![(alice, carol)],
        "the named super-property must see the chain-entailed path, \
         and only the path (hasAncestor has no 1-hop facts)"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// 12. Built-ins with output binding
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn builtin_output_binding_feeds_head_atoms() {
    let df = DF::new();
    let alice = named(&format!("{EX}alice"));
    let bob = named(&format!("{EX}bob"));
    let person = df.class_ce(format!("{EX}Person"));
    let age = df.data_prop(format!("{EX}age"));
    let has_score = DataPropertyExpression::DataProperty(DataProperty {
        iri: IRI::new(&format!("{EX}hasScore")),
    });

    // hasScore(?x, ?z) :- Person(?x), age(?x, ?a), swrlb:add(?z, ?a, 10)
    let score_rule = rule(
        &df,
        vec![SWRLAtom::DataPropertyAtom {
            predicate: has_score.clone(),
            first_argument: SWRLIArgument::Variable(var("x")),
            second_argument: SWRLDArgument::Variable(var("z")),
        }],
        vec![
            class_atom(person.clone(), SWRLIArgument::Variable(var("x"))),
            data_prop_atom(age.clone(), "x", "a"),
            builtin_atom(
                &format!("{SWRLB}add"),
                vec![var_arg("z"), var_arg("a"), lit_arg(df.int_literal(10))],
            ),
        ],
    );

    let mut ontology = df.build_ontology(vec![
        class_assertion(person.clone(), alice.clone()),
        class_assertion(person, bob.clone()),
        df.data_property_assertion(age.clone(), alice.clone(), df.int_literal(10)),
        df.data_property_assertion(age, bob.clone(), df.int_literal(20)),
        score_rule,
    ]);
    df.auto_declare(&mut ontology);

    let materialization = SwrlMaterializer::new()
        .materialize(&ontology)
        .expect("materialization");
    assert_eq!(
        derived_data_values(&materialization, &has_score, &alice),
        vec![df.int_literal(20)],
        "alice's score must be 10 + 10"
    );
    assert_eq!(
        derived_data_values(&materialization, &has_score, &bob),
        vec![df.int_literal(30)],
        "bob's score must be 20 + 10"
    );
}

#[test]
fn rounding_builtins_bind_head_literals() {
    let df = DF::new();
    let alice = named(&format!("{EX}alice"));
    let bob = named(&format!("{EX}bob"));
    let measurement = df.data_prop(format!("{EX}measurement"));
    let floor_value = DataPropertyExpression::DataProperty(DataProperty {
        iri: IRI::new(&format!("{EX}floorValue")),
    });

    // floorValue(?x, ?f) :- measurement(?x, ?v), swrlb:floor(?f, ?v)
    let floor_rule = rule(
        &df,
        vec![SWRLAtom::DataPropertyAtom {
            predicate: floor_value.clone(),
            first_argument: SWRLIArgument::Variable(var("x")),
            second_argument: SWRLDArgument::Variable(var("f")),
        }],
        vec![
            data_prop_atom(measurement.clone(), "x", "v"),
            builtin_atom(&format!("{SWRLB}floor"), vec![var_arg("f"), var_arg("v")]),
        ],
    );

    let mut ontology = df.build_ontology(vec![
        df.data_property_assertion(measurement.clone(), alice.clone(), df.double_literal(3.7)),
        df.data_property_assertion(measurement, bob.clone(), df.double_literal(-1.5)),
        floor_rule,
    ]);
    df.auto_declare(&mut ontology);

    let materialization = SwrlMaterializer::new()
        .materialize(&ontology)
        .expect("materialization");
    assert_eq!(
        derived_data_values(&materialization, &floor_value, &alice),
        vec![df.int_literal(3)],
        "floor(3.7) = 3"
    );
    assert_eq!(
        derived_data_values(&materialization, &floor_value, &bob),
        vec![df.int_literal(-2)],
        "floor(-1.5) = -2"
    );
}

#[test]
fn string_builtins_bind_head_literals() {
    let df = DF::new();
    let alice = named(&format!("{EX}alice"));
    let first_name = df.data_prop(format!("{EX}firstName"));
    let full_name = DataPropertyExpression::DataProperty(DataProperty {
        iri: IRI::new(&format!("{EX}fullName")),
    });
    let code = df.data_prop(format!("{EX}code"));
    let prefix = DataPropertyExpression::DataProperty(DataProperty {
        iri: IRI::new(&format!("{EX}prefix")),
    });
    let xsd_string = "http://www.w3.org/2001/XMLSchema#string";

    let concat_rule = rule(
        &df,
        vec![SWRLAtom::DataPropertyAtom {
            predicate: full_name.clone(),
            first_argument: SWRLIArgument::Variable(var("x")),
            second_argument: SWRLDArgument::Variable(var("full")),
        }],
        vec![
            data_prop_atom(first_name.clone(), "x", "f"),
            builtin_atom(
                &format!("{SWRLB}stringConcat"),
                vec![
                    var_arg("full"),
                    var_arg("f"),
                    lit_arg(df.typed_literal(" Smith", xsd_string)),
                ],
            ),
        ],
    );
    let substring_rule = rule(
        &df,
        vec![SWRLAtom::DataPropertyAtom {
            predicate: prefix.clone(),
            first_argument: SWRLIArgument::Variable(var("x")),
            second_argument: SWRLDArgument::Variable(var("sub")),
        }],
        vec![
            data_prop_atom(code.clone(), "x", "c"),
            builtin_atom(
                &format!("{SWRLB}substring"),
                vec![
                    var_arg("sub"),
                    var_arg("c"),
                    lit_arg(df.int_literal(0)),
                    lit_arg(df.int_literal(3)),
                ],
            ),
        ],
    );

    let mut ontology = df.build_ontology(vec![
        df.data_property_assertion(
            first_name.clone(),
            alice.clone(),
            df.typed_literal("Alice", xsd_string),
        ),
        df.data_property_assertion(code, alice.clone(), df.typed_literal("AB1234", xsd_string)),
        concat_rule,
        substring_rule,
    ]);
    df.auto_declare(&mut ontology);

    let materialization = SwrlMaterializer::new()
        .materialize(&ontology)
        .expect("materialization");
    assert_eq!(
        derived_data_values(&materialization, &full_name, &alice),
        vec![df.typed_literal("Alice Smith", xsd_string)]
    );
    assert_eq!(
        derived_data_values(&materialization, &prefix, &alice),
        vec![df.typed_literal("AB1", xsd_string)],
        "substring(0, 3) of AB1234"
    );
}

#[test]
fn builtin_may_precede_the_atoms_that_bind_its_inputs() {
    let df = DF::new();
    let alice = named(&format!("{EX}alice"));
    let bob = named(&format!("{EX}bob"));
    let person = df.class_ce(format!("{EX}Person"));
    let minor = df.class_ce(format!("{EX}Minor"));
    let age = df.data_prop(format!("{EX}age"));

    // The built-in comes FIRST in the body: it must be retried once the
    // data atom has bound `?age` instead of killing the rule instance.
    let minor_rule = rule(
        &df,
        vec![class_atom(minor.clone(), SWRLIArgument::Variable(var("x")))],
        vec![
            builtin_atom(
                &format!("{SWRLB}lessThan"),
                vec![var_arg("age"), lit_arg(df.int_literal(18))],
            ),
            data_prop_atom(age.clone(), "x", "age"),
            class_atom(person.clone(), SWRLIArgument::Variable(var("x"))),
        ],
    );

    let mut ontology = df.build_ontology(vec![
        class_assertion(person.clone(), alice.clone()),
        class_assertion(person.clone(), bob.clone()),
        df.data_property_assertion(age.clone(), alice.clone(), df.int_literal(10)),
        df.data_property_assertion(age, bob.clone(), df.int_literal(20)),
        minor_rule,
    ]);
    df.auto_declare(&mut ontology);

    let materialization = SwrlMaterializer::new()
        .materialize(&ontology)
        .expect("materialization");
    let minors = derived_instances(&materialization, &minor);
    assert!(
        minors.contains(&alice),
        "alice (age 10 < 18) must be a Minor, got {minors:?}"
    );
    assert!(
        !minors.contains(&bob),
        "bob (age 20) must NOT be a Minor, got {minors:?}"
    );
}

#[test]
fn add_filter_checks_a_bound_output() {
    let df = DF::new();
    let alice = named(&format!("{EX}alice"));
    let person = df.class_ce(format!("{EX}Person"));
    let clever = df.class_ce(format!("{EX}Clever"));
    let fool = df.class_ce(format!("{EX}Fool"));

    // All arguments bound: `add(?z, 3, 4)` must verify `?z` against its
    // computed value instead of failing on an arity error.
    let clever_rule = rule(
        &df,
        vec![class_atom(clever, SWRLIArgument::Variable(var("x")))],
        vec![
            class_atom(person.clone(), SWRLIArgument::Variable(var("x"))),
            builtin_atom(
                &format!("{SWRLB}add"),
                vec![
                    var_arg("z"),
                    lit_arg(df.int_literal(3)),
                    lit_arg(df.int_literal(4)),
                ],
            ),
            builtin_atom(
                &format!("{SWRLB}equal"),
                vec![var_arg("z"), lit_arg(df.int_literal(7))],
            ),
        ],
    );
    // Negative control: 7 ≠ 8.
    let fool_rule = rule(
        &df,
        vec![class_atom(fool, SWRLIArgument::Variable(var("x")))],
        vec![
            class_atom(person.clone(), SWRLIArgument::Variable(var("x"))),
            builtin_atom(
                &format!("{SWRLB}add"),
                vec![
                    var_arg("z"),
                    lit_arg(df.int_literal(3)),
                    lit_arg(df.int_literal(4)),
                ],
            ),
            builtin_atom(
                &format!("{SWRLB}equal"),
                vec![var_arg("z"), lit_arg(df.int_literal(8))],
            ),
        ],
    );

    let mut ontology = df.build_ontology(vec![
        class_assertion(person.clone(), alice.clone()),
        clever_rule,
        fool_rule,
    ]);
    df.auto_declare(&mut ontology);

    let materialization = SwrlMaterializer::new()
        .materialize(&ontology)
        .expect("materialization");
    let clever_class = df.class_ce(format!("{EX}Clever"));
    assert!(
        derived_instances(&materialization, &clever_class).contains(&alice),
        "3 + 4 = 7 must satisfy the bound-output check"
    );
    let fool_class = df.class_ce(format!("{EX}Fool"));
    assert!(
        derived_instances(&materialization, &fool_class).is_empty(),
        "7 ≠ 8 must not satisfy the bound-output check"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// 13. Role characteristics during matching
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn symmetric_role_is_visible_to_body_matching() {
    let df = DF::new();
    let alice = named(&format!("{EX}alice"));
    let bob = named(&format!("{EX}bob"));
    let neighbour = df.obj_prop(format!("{EX}neighbour"));
    let colleague = df.obj_prop(format!("{EX}colleague"));

    let mut ontology = df.build_ontology(vec![
        df.symmetric_object_property(neighbour.clone()),
        df.object_property_assertion(neighbour, alice.clone(), bob.clone()),
        rule(
            &df,
            vec![obj_prop_atom(colleague.clone(), "x", "y")],
            vec![obj_prop_atom(
                df.obj_prop(format!("{EX}neighbour")),
                "x",
                "y",
            )],
        ),
    ]);
    df.auto_declare(&mut ontology);

    let materialization = SwrlMaterializer::new()
        .materialize(&ontology)
        .expect("materialization");
    let pairs = derived_obj_pairs(&materialization, &colleague);
    assert!(
        pairs.contains(&(alice.clone(), bob.clone())),
        "the asserted direction must match, got {pairs:?}"
    );
    assert!(
        pairs.contains(&(bob, alice)),
        "the symmetric reverse must match too, got {pairs:?}"
    );
}

#[test]
fn transitive_role_closure_feeds_body_matching() {
    let df = DF::new();
    let alice = named(&format!("{EX}alice"));
    let bob = named(&format!("{EX}bob"));
    let carol = named(&format!("{EX}carol"));
    let ancestor = df.obj_prop(format!("{EX}ancestor"));
    let desc = df.obj_prop(format!("{EX}desc"));

    let mut ontology = df.build_ontology(vec![
        df.transitive_object_property(ancestor.clone()),
        df.object_property_assertion(ancestor.clone(), alice.clone(), bob.clone()),
        df.object_property_assertion(ancestor.clone(), bob.clone(), carol.clone()),
        rule(
            &df,
            vec![obj_prop_atom(desc.clone(), "x", "y")],
            vec![obj_prop_atom(ancestor, "x", "y")],
        ),
    ]);
    df.auto_declare(&mut ontology);

    let materialization = SwrlMaterializer::new()
        .materialize(&ontology)
        .expect("materialization");
    let pairs = derived_obj_pairs(&materialization, &desc);
    assert!(
        pairs.contains(&(alice.clone(), carol.clone())),
        "the transitive join alice→bob→carol must be visible to the body, got {pairs:?}"
    );
    assert!(
        pairs.contains(&(alice.clone(), bob.clone())),
        "got {pairs:?}"
    );
    assert!(pairs.contains(&(bob, carol)), "got {pairs:?}");
}

#[test]
fn domain_and_range_are_visible_to_body_matching() {
    let df = DF::new();
    let alice = named(&format!("{EX}alice"));
    let bob = named(&format!("{EX}bob"));
    let has_parent = df.obj_prop(format!("{EX}hasParent"));
    let person = df.class_ce(format!("{EX}Person"));
    let child = df.class_ce(format!("{EX}Child"));
    let parent = df.class_ce(format!("{EX}Parent"));
    let offspring = df.class_ce(format!("{EX}Offspring"));

    let mut ontology = df.build_ontology(vec![
        df.object_property_domain(has_parent.clone(), person.clone()),
        df.object_property_range(has_parent.clone(), child.clone()),
        // No class assertions at all: both facts must come from the role
        // characteristics.
        df.object_property_assertion(has_parent, alice.clone(), bob.clone()),
        rule(
            &df,
            vec![class_atom(parent, SWRLIArgument::Variable(var("x")))],
            vec![class_atom(person, SWRLIArgument::Variable(var("x")))],
        ),
        rule(
            &df,
            vec![class_atom(offspring, SWRLIArgument::Variable(var("y")))],
            vec![class_atom(child, SWRLIArgument::Variable(var("y")))],
        ),
    ]);
    df.auto_declare(&mut ontology);

    let materialization = SwrlMaterializer::new()
        .materialize(&ontology)
        .expect("materialization");
    let parent_class = df.class_ce(format!("{EX}Parent"));
    assert_eq!(
        derived_instances(&materialization, &parent_class),
        vec![alice],
        "the domain of hasParent must make alice a Person"
    );
    let offspring_class = df.class_ce(format!("{EX}Offspring"));
    assert_eq!(
        derived_instances(&materialization, &offspring_class),
        vec![bob],
        "the range of hasParent must make bob a Child"
    );
}

#[test]
fn data_property_domain_membership_feeds_matching() {
    let df = DF::new();
    let alice = named(&format!("{EX}alice"));
    let age = df.data_prop(format!("{EX}age"));
    let adult = df.class_ce(format!("{EX}Adult"));
    let grown_up = df.class_ce(format!("{EX}GrownUp"));

    let mut ontology = df.build_ontology(vec![
        df.data_property_domain(age.clone(), adult.clone()),
        df.data_property_assertion(age, alice.clone(), df.int_literal(30)),
        rule(
            &df,
            vec![class_atom(grown_up, SWRLIArgument::Variable(var("x")))],
            vec![class_atom(adult, SWRLIArgument::Variable(var("x")))],
        ),
    ]);
    df.auto_declare(&mut ontology);

    let materialization = SwrlMaterializer::new()
        .materialize(&ontology)
        .expect("materialization");
    assert_eq!(
        derived_instances(&materialization, &df.class_ce(format!("{EX}GrownUp"))),
        vec![alice],
        "DataPropertyDomain(age, Adult) must make alice an Adult"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// 14. Negative assertions and differentFrom
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn negative_assertion_individuals_stay_in_the_abox_domain() {
    let df = DF::new();
    let carol = named(&format!("{EX}carol"));
    let dave = named(&format!("{EX}dave"));
    let known = df.class_ce(format!("{EX}Known"));
    let has_spouse = df.obj_prop(format!("{EX}hasSpouse"));

    // The ONLY axiom mentioning carol and dave is a negative assertion —
    // they are still named individuals of the ontology, so `owl:Thing`
    // must bind them (sound: every ontology individual is in the domain).
    let mut ontology = df.build_ontology(vec![
        df.negative_object_property_assertion(has_spouse, carol.clone(), dave.clone()),
        rule(
            &df,
            vec![class_atom(known.clone(), SWRLIArgument::Variable(var("x")))],
            vec![class_atom(
                df.owl_thing(),
                SWRLIArgument::Variable(var("x")),
            )],
        ),
    ]);
    df.auto_declare(&mut ontology);

    let materialization = SwrlMaterializer::new()
        .materialize(&ontology)
        .expect("materialization");
    let mut instances = derived_instances(&materialization, &known);
    instances.sort_by_key(std::string::ToString::to_string);
    let mut expected = vec![carol, dave];
    expected.sort_by_key(std::string::ToString::to_string);
    assert_eq!(instances, expected);
}

#[test]
fn negated_triples_never_satisfy_a_positive_body_atom() {
    let df = DF::new();
    let alice = named(&format!("{EX}alice"));
    let bob = named(&format!("{EX}bob"));
    let married = df.class_ce(format!("{EX}Married"));
    let has_spouse = df.obj_prop(format!("{EX}hasSpouse"));

    // Soundness control: the negated triple must NOT fire the rule (and
    // this held before negative assertions were indexed at all).
    let mut ontology = df.build_ontology(vec![
        df.negative_object_property_assertion(has_spouse, alice, bob),
        rule(
            &df,
            vec![class_atom(
                married.clone(),
                SWRLIArgument::Variable(var("x")),
            )],
            vec![obj_prop_atom(
                df.obj_prop(format!("{EX}hasSpouse")),
                "x",
                "y",
            )],
        ),
    ]);
    df.auto_declare(&mut ontology);

    let materialization = SwrlMaterializer::new()
        .materialize(&ontology)
        .expect("materialization");
    assert!(
        materialization.derived_axioms.is_empty(),
        "a negated triple must never satisfy a positive body atom: {:?}",
        materialization.derived_axioms
    );
}

#[test]
fn different_from_binds_the_unbound_side_from_explicit_facts() {
    let df = DF::new();
    let alice = named(&format!("{EX}alice"));
    let bob = named(&format!("{EX}bob"));
    let carol = named(&format!("{EX}carol"));
    let person = df.class_ce(format!("{EX}Person"));
    let stranger = df.obj_prop(format!("{EX}stranger"));

    // stranger(?x, ?y) :- Person(?x), differentFrom(?x, ?y) — `?y` is
    // unbound at the atom and binds from the explicit difference facts.
    let mut ontology = df.build_ontology(vec![
        class_assertion(person.clone(), alice.clone()),
        class_assertion(person.clone(), bob.clone()),
        class_assertion(person, carol.clone()),
        df.different_individuals(vec![alice.clone(), bob.clone()]),
        rule(
            &df,
            vec![obj_prop_atom(stranger.clone(), "x", "y")],
            vec![
                class_atom(
                    df.class_ce(format!("{EX}Person")),
                    SWRLIArgument::Variable(var("x")),
                ),
                SWRLAtom::DifferentIndividualsAtom {
                    first_argument: SWRLIArgument::Variable(var("x")),
                    second_argument: SWRLIArgument::Variable(var("y")),
                },
            ],
        ),
    ]);
    df.auto_declare(&mut ontology);

    let materialization = SwrlMaterializer::new()
        .materialize(&ontology)
        .expect("materialization");
    let pairs = derived_obj_pairs(&materialization, &stranger);
    assert!(
        pairs.contains(&(alice.clone(), bob.clone())) && pairs.contains(&(bob, alice.clone())),
        "the explicit difference must bind ?y in both orders, got {pairs:?}"
    );
    assert!(
        !pairs.iter().any(|(s, t)| *s == carol || *t == carol),
        "carol is never asserted different from anyone, got {pairs:?}"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// 15. DL-safety decisions (characterization pins)
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn anonymous_individuals_never_bind_in_body_matching() {
    let df = DF::new();
    let alice = named(&format!("{EX}alice"));
    let anon = df.anon();
    let person = df.class_ce(format!("{EX}Person"));
    let member = df.class_ce(format!("{EX}Member"));

    // DL-safety decision: rules range over named individuals only, so the
    // anonymous individual never fires the rule and is never emitted.
    let mut ontology = df.build_ontology(vec![
        class_assertion(person.clone(), alice.clone()),
        class_assertion(person, anon),
        class_rule(&df, member.clone(), df.class_ce(format!("{EX}Person"))),
    ]);
    df.auto_declare(&mut ontology);

    let materialization = SwrlMaterializer::new()
        .materialize(&ontology)
        .expect("materialization");
    assert_eq!(
        derived_instances(&materialization, &member),
        vec![alice],
        "only the named individual may bind"
    );
    assert!(
        materialization.derived_axioms.iter().all(|axiom| {
            match axiom {
                Axiom::ClassAssertion(assertion) => assertion.individual.is_named(),
                Axiom::ObjectPropertyAssertion(assertion) => {
                    assertion.source.is_named() && assertion.target.is_named()
                }
                Axiom::DataPropertyAssertion(assertion) => assertion.individual.is_named(),
                _ => true,
            }
        }),
        "no anonymous individual may ever be emitted"
    );
}

#[test]
fn builtin_bound_literals_cannot_ground_individual_head_atoms() {
    let df = DF::new();
    let alice = named(&format!("{EX}alice"));
    let person = df.class_ce(format!("{EX}Person"));
    let student = df.class_ce(format!("{EX}Student"));

    // `?z` is DL-safe (it occurs in the body, bound by a built-in), but it
    // holds a *literal*: the individual-position head atom can never be
    // grounded, so nothing is emitted and nothing panics.
    let mut ontology = df.build_ontology(vec![
        class_assertion(person, alice),
        rule(
            &df,
            vec![class_atom(student, SWRLIArgument::Variable(var("z")))],
            vec![
                class_atom(
                    df.class_ce(format!("{EX}Person")),
                    SWRLIArgument::Variable(var("x")),
                ),
                builtin_atom(
                    &format!("{SWRLB}add"),
                    vec![
                        var_arg("z"),
                        lit_arg(df.int_literal(1)),
                        lit_arg(df.int_literal(2)),
                    ],
                ),
            ],
        ),
    ]);
    df.auto_declare(&mut ontology);

    let materialization = SwrlMaterializer::new()
        .materialize(&ontology)
        .expect("materialization must not fail");
    assert!(
        materialization.derived_axioms.is_empty(),
        "a literal-bound variable must never ground an individual head: {:?}",
        materialization.derived_axioms
    );
}

#[test]
fn unknown_builtin_remains_a_failing_filter() {
    let df = DF::new();
    let alice = named(&format!("{EX}alice"));
    let person = df.class_ce(format!("{EX}Person"));
    let clever = df.class_ce(format!("{EX}Clever2"));

    let mut ontology = df.build_ontology(vec![
        class_assertion(person.clone(), alice.clone()),
        rule(
            &df,
            vec![class_atom(
                clever.clone(),
                SWRLIArgument::Variable(var("x")),
            )],
            vec![
                class_atom(person, SWRLIArgument::Variable(var("x"))),
                builtin_atom(
                    "http://www.w3.org/2003/11/swrlb#notARealBuiltIn",
                    vec![lit_arg(df.int_literal(1))],
                ),
            ],
        ),
    ]);
    df.auto_declare(&mut ontology);

    let materialization = SwrlMaterializer::new()
        .materialize(&ontology)
        .expect("materialization must not fail");
    assert!(
        materialization.derived_axioms.is_empty(),
        "an unknown built-in is a failing filter, never an error: {:?}",
        materialization.derived_axioms
    );
}
