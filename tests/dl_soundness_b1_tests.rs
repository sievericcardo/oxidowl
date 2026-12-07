//! B1 — DL soundness fixes (`docs/OWL2-DL-FIX-PLAN.md` §B1, F-01 … F-05).
//!
//! Every test in this file locks one *wrong-answer* defect:
//!
//! | Fix | Defect | Failure direction pinned |
//! |-----|--------|--------------------------|
//! | F-01 | multi-member `ObjectOneOf` forced every member equal | false **inconsistent** AND false **equality** |
//! | F-02 | `DisjointDataProperties` never fired (clause matcher binds a node id) | false **consistent** |
//! | F-03 | `NegativeDataPropertyAssertion` never enforced (literal never resolves) | false **consistent** |
//! | F-04 | negative assertions have no RDF/OWL-XML reader (and no Turtle writer) | silent **data loss** on round-trip |
//! | F-05a | unsafe SWRL rules compiled into the DL clause layer | false **inconsistent** / false **entailment** |
//! | F-05b | `DifferentIndividualsAtom` body compiled as *positive* equality | inverted **clause polarity** |
//!
//! F-01/F-02/F-03 are tableau-level and drive the **traditional** engine
//! directly (`Tableau::from_ontology(..).expand()`), because that is the
//! engine the fix plan targets (`apply_nominal_rule` / `apply_role_rules`).
//! F-04/F-05 are parser/clause-layer/engine-agnostic.

mod helpers;

use helpers::df::DF;
use helpers::test_base::TestBase;
use oxidowl::config::{BlockingStrategy, ReasonerConfig, ReasoningConfig};
use oxidowl::core::reasoner::Reasoner;
use oxidowl::core::tableau::{Tableau, TableauState};
use oxidowl::dl_clauses::DLClauseGenerator;
use oxidowl::ontology::{
    Axiom, ClassExpression, IRI, Individual, NamedIndividual, Ontology, OntologyFormat, SWRLAtom,
    SWRLIArgument, SWRLRule, SWRLRuleAxiom, SWRLVariable,
};
use std::sync::Arc;
use std::time::Duration;

const EX: &str = "http://ex.org/";
const XSD_STRING: &str = "http://www.w3.org/2001/XMLSchema#string";

fn class(name: &str) -> ClassExpression {
    ClassExpression::Class(oxidowl::ontology::Class::new(IRI::new(name)))
}

fn named(local: &str) -> Individual {
    Individual::Named(NamedIndividual {
        iri: IRI::new(&format!("{EX}{local}")),
    })
}

/// Build a tableau configuration with a hard timeout so a non-terminating
/// expansion fails the test instead of hanging it.
fn tableau_config() -> ReasoningConfig {
    ReasoningConfig {
        blocking_strategy: BlockingStrategy::Anywhere,
        timeout: Some(Duration::from_millis(5000)),
        ..Default::default()
    }
}

/// Run the **traditional** tableau over `axioms` (auto-declared) and return
/// the terminal state. `Satisfiable` = consistent, `Unsatisfiable` = clash.
fn traditional_state(axioms: Vec<Axiom>) -> TableauState {
    let df = DF::new();
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    let mut tableau =
        Tableau::from_ontology(Arc::new(ont), tableau_config()).expect("tableau from ontology");
    tableau.expand().expect("tableau expansion")
}

/// A reasoner over `axioms` (auto-declared) on the default engine.
fn reasoner_for(axioms: Vec<Axiom>) -> Reasoner {
    let df = DF::new();
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner");
    reasoner.load_ontology(ont).expect("load ontology");
    reasoner
}

fn var(name: &str) -> SWRLVariable {
    SWRLVariable::new(IRI::new(&format!("urn:swrl#{name}")))
}

fn class_atom(class: ClassExpression, argument: SWRLIArgument) -> SWRLAtom {
    SWRLAtom::ClassAtom {
        predicate: class,
        argument,
    }
}

// ════════════════════════════════════════════════════════════════════════════
// F-01 — multi-member `ObjectOneOf` is a disjunction, not a conjunction
// ════════════════════════════════════════════════════════════════════════════

/// `C ≡ {a, b}`, `a ≠ b`, `C(i)` — `i` must be equal to *one* of the members,
/// so the ontology is **consistent**.
///
/// Red-before: the old rule merged `i` into *both* nominal nodes, forcing
/// `a = b`, which contradicts `DifferentIndividuals(a, b)` → false
/// `Unsatisfiable` (the `nominal_merge_inequality` clash).
#[test]
fn f01_multi_member_oneof_with_different_nominals_is_consistent() {
    let df = DF::new();
    let state = traditional_state(vec![
        df.equivalent_classes(vec![
            class(&format!("{EX}C")),
            df.one_of(vec![named("a"), named("b")]),
        ]),
        df.different_individuals(vec![named("a"), named("b")]),
        df.class_assertion(class(&format!("{EX}C")), named("i")),
    ]);
    assert_eq!(
        state,
        TableauState::Satisfiable,
        "C ≡ {{a,b}} + a ≠ b + C(i) must be consistent (i can be a, or i can be b)"
    );
}

/// The equality is a **disjunction**, never a fact: with no
/// `DifferentIndividuals` at all, `O ⊭ SameIndividual(i, a)` and
/// `O ⊭ SameIndividual(i, b)` — proved the entailment way
/// (`O ⊨ α` iff `O ∪ {¬α}` is inconsistent): both `O ∪ {i ≠ a}` and
/// `O ∪ {i ≠ b}` must stay consistent, so neither equality is forced.
///
/// Red-before: the old rule forced `i` into *every* member, so adding
/// `i ≠ a` (resp. `i ≠ b`) produced a false clash.
#[test]
fn f01_multi_member_oneof_equality_is_not_entailed() {
    let df = DF::new();
    let base = vec![
        df.equivalent_classes(vec![
            class(&format!("{EX}C")),
            df.one_of(vec![named("a"), named("b")]),
        ]),
        df.class_assertion(class(&format!("{EX}C")), named("i")),
    ];

    let mut with_neq_a = base.clone();
    with_neq_a.push(df.different_individuals(vec![named("i"), named("a")]));
    assert_eq!(
        traditional_state(with_neq_a),
        TableauState::Satisfiable,
        "O ∪ {{i ≠ a}} must be consistent ⇒ O ⊭ i = a (the nominal choice can pick b)"
    );

    let mut with_neq_b = base.clone();
    with_neq_b.push(df.different_individuals(vec![named("i"), named("b")]));
    assert_eq!(
        traditional_state(with_neq_b),
        TableauState::Satisfiable,
        "O ∪ {{i ≠ b}} must be consistent ⇒ O ⊭ i = b (the nominal choice can pick a)"
    );
}

/// The clash direction must survive the fix: `i ∈ {a, b}` with `i` known
/// distinct from **both** members is genuinely unsatisfiable.
#[test]
fn f01_multi_member_oneof_inconsistent_when_all_members_excluded() {
    let df = DF::new();
    let state = traditional_state(vec![
        df.equivalent_classes(vec![
            class(&format!("{EX}C")),
            df.one_of(vec![named("a"), named("b")]),
        ]),
        df.class_assertion(class(&format!("{EX}C")), named("i")),
        df.different_individuals(vec![named("i"), named("a")]),
        df.different_individuals(vec![named("i"), named("b")]),
    ]);
    assert_eq!(
        state,
        TableauState::Unsatisfiable,
        "C(i) with i ≠ a and i ≠ b must clash: no member of {{a,b}} is left"
    );
}

/// Single-member nominals keep the classical ν-rule (`x ∈ {a}` ⇒ `x = a`) —
/// zero behaviour change for the 99 % case.
#[test]
fn f01_single_member_oneof_forces_equality_unchanged() {
    let df = DF::new();
    let state = traditional_state(vec![
        df.equivalent_classes(vec![class(&format!("{EX}C")), df.one_of(vec![named("a")])]),
        df.class_assertion(class(&format!("{EX}C")), named("i")),
        df.different_individuals(vec![named("i"), named("a")]),
    ]);
    assert_eq!(
        state,
        TableauState::Unsatisfiable,
        "C ≡ {{a}} + C(i) forces i = a, which contradicts i ≠ a"
    );
}

/// `SameIndividual(a, b)` with `{a, b}` stays consistent (the plan's green
/// dual): the members collapsing is not a contradiction by itself.
#[test]
fn f01_multi_member_oneof_with_same_individuals_is_consistent() {
    let df = DF::new();
    let state = traditional_state(vec![
        df.equivalent_classes(vec![
            class(&format!("{EX}C")),
            df.one_of(vec![named("a"), named("b")]),
        ]),
        df.same_individual(vec![named("a"), named("b")]),
        df.class_assertion(class(&format!("{EX}C")), named("i")),
    ]);
    assert_eq!(
        state,
        TableauState::Satisfiable,
        "C ≡ {{a,b}} + a = b + C(i) must be consistent"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// F-05a — unsafe SWRL rules must not reach the DL clause layer
// ════════════════════════════════════════════════════════════════════════════

/// A rule whose head variable `?y` never occurs in the body is not DL-safe:
/// `generate_clauses` must yield **0** clauses for it (exactly like
/// `SwrlMaterializer`, which skips it with a warning).
///
/// Red-before: the compiler emitted ≥ 1 clause for every rule.
#[test]
fn f05a_unsafe_swrl_rule_is_not_compiled() {
    let df = DF::new();
    // Head: B(?y)  Body: A(?x)  — ?y is unbound ⇒ unsafe.
    let rule = Axiom::Rule(SWRLRuleAxiom::new(
        df.next_id(),
        SWRLRule::new(
            vec![class_atom(
                class(&format!("{EX}B")),
                SWRLIArgument::Variable(var("y")),
            )],
            vec![class_atom(
                class(&format!("{EX}A")),
                SWRLIArgument::Variable(var("x")),
            )],
        ),
    ));
    let mut ont = df.build_ontology(vec![rule]);
    df.auto_declare(&mut ont);

    let clauses = DLClauseGenerator::new()
        .generate_clauses(&ont)
        .expect("generate clauses");
    assert_eq!(
        clauses.total_clauses(),
        0,
        "an unsafe SWRL rule must compile to zero clauses (got: {clauses})"
    );
}

/// End-to-end invariant: an unsafe rule derives nothing and never turns a
/// consistent ontology into an inconsistent one (the compiled clause used to
/// be evaluated as `B(?y) :- A(?x)`, whose unbound head could not be
/// satisfied — a false clause violation).
#[test]
fn f05a_unsafe_swrl_rule_derives_nothing_and_stays_consistent() {
    let df = DF::new();
    let a = class(&format!("{EX}A"));
    let b = class(&format!("{EX}B"));
    let rule = Axiom::Rule(SWRLRuleAxiom::new(
        df.next_id(),
        SWRLRule::new(
            vec![class_atom(b.clone(), SWRLIArgument::Variable(var("y")))],
            vec![class_atom(a.clone(), SWRLIArgument::Variable(var("x")))],
        ),
    ));
    let reasoner = reasoner_for(vec![df.class_assertion(a.clone(), named("i")), rule]);

    assert!(
        reasoner.is_consistent().expect("is_consistent"),
        "an unsafe rule must not make a consistent ontology inconsistent"
    );
    assert!(
        !reasoner
            .is_instance_of(&named("i"), &b)
            .expect("is_instance_of"),
        "an unsafe rule must not derive its (ungrounded) head"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// F-05b — `DifferentIndividualsAtom` in a rule body is an inequality guard
// ════════════════════════════════════════════════════════════════════════════

/// The compiled body atom for `differentFrom(a, b)` must be **negative**
/// (`is_positive == false`): the guard holds when `a ≠ b`, not when `a = b`.
///
/// Red-before: `DLAtom::new` set `is_positive: true` (positive equality).
#[test]
fn f05b_different_individuals_body_atom_is_negative() {
    let df = DF::new();
    let rule = Axiom::Rule(SWRLRuleAxiom::new(
        df.next_id(),
        SWRLRule::new(
            vec![class_atom(
                class(&format!("{EX}B")),
                SWRLIArgument::Variable(var("x")),
            )],
            vec![
                class_atom(class(&format!("{EX}A")), SWRLIArgument::Variable(var("x"))),
                SWRLAtom::DifferentIndividualsAtom {
                    first_argument: SWRLIArgument::Individual(named("a")),
                    second_argument: SWRLIArgument::Individual(named("b")),
                },
            ],
        ),
    ));
    let mut ont = df.build_ontology(vec![rule]);
    df.auto_declare(&mut ont);

    let clauses = DLClauseGenerator::new()
        .generate_clauses(&ont)
        .expect("generate clauses");
    let atom = clauses
        .deterministic_clauses
        .iter()
        .flat_map(|c| c.body.iter())
        .find(|a| a.predicate.starts_with('[') && a.predicate.contains("=="))
        .cloned()
        .unwrap_or_else(|| {
            panic!("expected an equality atom in the rule body (clauses: {clauses})")
        });
    assert!(
        !atom.is_positive,
        "DifferentIndividualsAtom in a rule body must compile to a NEGATIVE \
         equality atom, got {:?}",
        atom
    );
}

/// Reasoner-level twin of the polarity fix: a rule guarded by `a ≠ b` derives
/// its head exactly when the individuals are distinct, and never otherwise.
/// (The forward-chaining materializer is the derivation path; the clause layer
/// must not contradict it with a false clash.)
#[test]
fn f05b_rule_with_distinctness_guard_fires_only_when_distinct() {
    let df = DF::new();
    let a = class(&format!("{EX}A"));
    let b = class(&format!("{EX}B"));
    let rule = |df: &DF| {
        Axiom::Rule(SWRLRuleAxiom::new(
            df.next_id(),
            SWRLRule::new(
                vec![class_atom(b.clone(), SWRLIArgument::Variable(var("x")))],
                vec![
                    class_atom(a.clone(), SWRLIArgument::Variable(var("x"))),
                    SWRLAtom::DifferentIndividualsAtom {
                        first_argument: SWRLIArgument::Individual(named("p")),
                        second_argument: SWRLIArgument::Individual(named("q")),
                    },
                ],
            ),
        ))
    };

    // Distinct: the guard holds → B(i) is derived.
    let distinct = reasoner_for(vec![
        df.class_assertion(a.clone(), named("i")),
        df.different_individuals(vec![named("p"), named("q")]),
        rule(&df),
    ]);
    assert!(distinct.is_consistent().expect("is_consistent"));
    assert!(
        distinct
            .is_instance_of(&named("i"), &b)
            .expect("is_instance_of"),
        "with p ≠ q the guard holds and B(i) must be derived"
    );

    // Equal: the guard fails → nothing is derived, nothing clashes.
    let equal = reasoner_for(vec![
        df.class_assertion(a.clone(), named("i")),
        df.same_individual(vec![named("p"), named("q")]),
        rule(&df),
    ]);
    assert!(
        equal.is_consistent().expect("is_consistent"),
        "p = q must not clash with the inequality guard"
    );
    assert!(
        !equal
            .is_instance_of(&named("i"), &b)
            .expect("is_instance_of"),
        "with p = q the guard fails and B(i) must NOT be derived"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// F-04 — negative assertions must survive every supported syntax
// ════════════════════════════════════════════════════════════════════════════

fn negative_assertion_axioms(df: &DF) -> (Axiom, Axiom) {
    let nopa = df.negative_object_property_assertion(
        df.obj_prop(format!("{EX}p")),
        named("a"),
        named("b"),
    );
    let ndpa = df.negative_data_property_assertion(
        df.data_prop(format!("{EX}dp")),
        named("a"),
        df.typed_literal("x", XSD_STRING),
    );
    (nopa, ndpa)
}

fn has_negative_object(ont: &Ontology, property: &str) -> bool {
    ont.axioms().iter().any(|ax| match ax {
        Axiom::NegativeObjectPropertyAssertion(a) => {
            a.property.to_string() == property && a.source == named("a") && a.target == named("b")
        }
        _ => false,
    })
}

fn has_negative_data(ont: &Ontology, property: &str, value: &str) -> bool {
    ont.axioms().iter().any(|ax| match ax {
        Axiom::NegativeDataPropertyAssertion(a) => {
            a.property.to_string() == property
                && a.individual == named("a")
                && a.value.value == value
        }
        _ => false,
    })
}

/// Plan red-before: `axiom_to_triples` (the shared OWL→RDF writer) already
/// emits the reified `owl:NegativePropertyAssertion` pattern; the shared RDF
/// reader (`map_rdf_triples`) must reconstruct the axiom from it.
///
/// Red-before: the reader had no branch for the pattern → axiom absent.
#[test]
fn f04_negative_assertions_survive_rdf_map() {
    use oxidowl::parsers::rdf_to_owl::map_rdf_triples;
    use oxidowl::semantics::owl_rdf_mapping::{BlankNodeCounter, axiom_to_triples};

    let df = DF::new();
    let (nopa, ndpa) = negative_assertion_axioms(&df);

    let mut out = Ontology::new();
    let mut counter = BlankNodeCounter::new();
    for axiom in [&nopa, &ndpa] {
        let triples = axiom_to_triples(axiom, &mut counter);
        assert!(
            !triples.is_empty(),
            "writer must emit triples for {axiom:?}"
        );
        map_rdf_triples(&triples, &mut out).expect("map rdf triples");
    }

    assert!(
        has_negative_object(&out, &format!("{EX}p")),
        "NegativeObjectPropertyAssertion must survive axiom_to_triples → map_rdf_triples; \
         got: {:?}",
        out.axioms()
    );
    assert!(
        has_negative_data(&out, &format!("{EX}dp"), "x"),
        "NegativeDataPropertyAssertion must survive axiom_to_triples → map_rdf_triples; \
         got: {:?}",
        out.axioms()
    );
}

/// Round-trip both negative assertions through every format the plan names:
/// Functional (already worked), OWL/XML, RDF/XML and Turtle. Loading must
/// never silently drop them.
#[test]
fn f04_negative_assertions_roundtrip_all_formats() {
    let df = DF::new();
    let (nopa, ndpa) = negative_assertion_axioms(&df);
    let mut ont = df.build_ontology(vec![nopa, ndpa]);
    df.auto_declare(&mut ont);

    for fmt in [
        OntologyFormat::Functional,
        OntologyFormat::OwlXml,
        OntologyFormat::RdfXml,
        OntologyFormat::Turtle,
    ] {
        let mut tb = TestBase::new();
        let reloaded = tb
            .round_trip(&ont, fmt)
            .unwrap_or_else(|e| panic!("round-trip {fmt:?} failed: {e}"));
        assert!(
            has_negative_object(&reloaded, &format!("{EX}p")),
            "NegativeObjectPropertyAssertion lost in {fmt:?} round-trip; axioms: {:?}",
            reloaded.axioms()
        );
        assert!(
            has_negative_data(&reloaded, &format!("{EX}dp"), "x"),
            "NegativeDataPropertyAssertion lost in {fmt:?} round-trip; axioms: {:?}",
            reloaded.axioms()
        );
    }
}

// ════════════════════════════════════════════════════════════════════════════
// F-02 — `DisjointDataProperties` must fire in the traditional engine
// ════════════════════════════════════════════════════════════════════════════

/// Same individual, same literal value on two disjoint data properties ⇒
/// clash. Values are `xsd:string` to isolate from the numeric lexical
/// comparison caveat (F-18).
///
/// Red-before: the compiled constraint never fired (binary atoms bind the
/// 2nd argument as a node id) → false `Satisfiable`.
#[test]
fn f02_disjoint_data_properties_same_value_inconsistent() {
    let df = DF::new();
    let p = df.data_prop(format!("{EX}p"));
    let q = df.data_prop(format!("{EX}q"));
    let state = traditional_state(vec![
        df.disjoint_data_properties(vec![p.clone(), q.clone()]),
        df.data_property_assertion(p, named("a"), df.typed_literal("1", XSD_STRING)),
        df.data_property_assertion(q, named("a"), df.typed_literal("1", XSD_STRING)),
    ]);
    assert_eq!(
        state,
        TableauState::Unsatisfiable,
        "p(a, \"1\") ∧ q(a, \"1\") with DisjointDataProperties(p,q) must clash"
    );
}

/// The value must be compared, not just the property pair: *different*
/// values on disjoint properties are perfectly consistent. This is the test
/// that catches an over-eager fix which forgets value identity.
#[test]
fn f02_disjoint_data_properties_different_values_consistent() {
    let df = DF::new();
    let p = df.data_prop(format!("{EX}p"));
    let q = df.data_prop(format!("{EX}q"));
    let state = traditional_state(vec![
        df.disjoint_data_properties(vec![p.clone(), q.clone()]),
        df.data_property_assertion(p, named("a"), df.typed_literal("1", XSD_STRING)),
        df.data_property_assertion(q, named("a"), df.typed_literal("2", XSD_STRING)),
    ]);
    assert_eq!(
        state,
        TableauState::Satisfiable,
        "p(a, \"1\") ∧ q(a, \"2\") with DisjointDataProperties(p,q) must be consistent"
    );
}

/// Sub-properties count: `s ⊑ p`, `t ⊑ q` with `DisjointDataProperties(p,q)`
/// makes `s(a,v) ∧ t(a,v)` a clash as well.
#[test]
fn f02_disjoint_data_properties_sub_properties_inconsistent() {
    let df = DF::new();
    let p = df.data_prop(format!("{EX}p"));
    let q = df.data_prop(format!("{EX}q"));
    let s = df.data_prop(format!("{EX}s"));
    let t = df.data_prop(format!("{EX}t"));
    let state = traditional_state(vec![
        df.disjoint_data_properties(vec![p.clone(), q.clone()]),
        df.sub_data_property_of(s.clone(), p),
        df.sub_data_property_of(t.clone(), q),
        df.data_property_assertion(s, named("a"), df.typed_literal("1", XSD_STRING)),
        df.data_property_assertion(t, named("a"), df.typed_literal("1", XSD_STRING)),
    ]);
    assert_eq!(
        state,
        TableauState::Unsatisfiable,
        "s(a,v) ∧ t(a,v) with s ⊑ p, t ⊑ q and DisjointDataProperties(p,q) must clash"
    );
}

// ════════════════════════════════════════════════════════════════════════════
// F-03 — `NegativeDataPropertyAssertion` must fire in consistency
// ════════════════════════════════════════════════════════════════════════════

/// `¬p(a, "1")` plus `p(a, "1")` ⇒ clash.
///
/// Red-before: the clause's literal argument never resolved
/// (`resolve_constant` only knows individuals) → false `Satisfiable`.
#[test]
fn f03_negative_data_property_assertion_same_value_inconsistent() {
    let df = DF::new();
    let p = df.data_prop(format!("{EX}p"));
    let state = traditional_state(vec![
        df.negative_data_property_assertion(
            p.clone(),
            named("a"),
            df.typed_literal("1", XSD_STRING),
        ),
        df.data_property_assertion(p, named("a"), df.typed_literal("1", XSD_STRING)),
    ]);
    assert_eq!(
        state,
        TableauState::Unsatisfiable,
        "¬p(a, \"1\") ∧ p(a, \"1\") must clash"
    );
}

/// The twin: a *different* value is not covered by the negative assertion.
#[test]
fn f03_negative_data_property_assertion_different_value_consistent() {
    let df = DF::new();
    let p = df.data_prop(format!("{EX}p"));
    let state = traditional_state(vec![
        df.negative_data_property_assertion(
            p.clone(),
            named("a"),
            df.typed_literal("1", XSD_STRING),
        ),
        df.data_property_assertion(p, named("a"), df.typed_literal("2", XSD_STRING)),
    ]);
    assert_eq!(
        state,
        TableauState::Satisfiable,
        "¬p(a, \"1\") ∧ p(a, \"2\") must be consistent"
    );
}

/// Sub-property closure: `¬p(a, v)` also forbids `s(a, v)` for `s ⊑ p`.
#[test]
fn f03_negative_data_property_assertion_sub_property_inconsistent() {
    let df = DF::new();
    let p = df.data_prop(format!("{EX}p"));
    let s = df.data_prop(format!("{EX}s"));
    let state = traditional_state(vec![
        df.negative_data_property_assertion(
            p.clone(),
            named("a"),
            df.typed_literal("1", XSD_STRING),
        ),
        df.sub_data_property_of(s.clone(), p),
        df.data_property_assertion(s, named("a"), df.typed_literal("1", XSD_STRING)),
    ]);
    assert_eq!(
        state,
        TableauState::Unsatisfiable,
        "¬p(a, \"1\") ∧ s(a, \"1\") with s ⊑ p must clash"
    );
}
