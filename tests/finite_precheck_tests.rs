//! Finite-model pre-check (`src/core/finite`) — W3C fixtures + controls.
//!
//! Acceptance target: the three residual W3C rows decided **soundly** by
//! `finite::decide` without touching the tableau:
//!
//! | Fixture | Expected `decide` verdict |
//! |---|---|
//! | `Consistent-but-all-unsat` | `EmptyClasses(a, b, c, 2a, b∪c)` — consistent, all named classes empty |
//! | `one=two` | `Inconsistent` (finite pigeonhole: `\|a\| = 0` vs `\|a\| ≥ 1`) |
//! | `WebOnt-description-logic-040` | `Inconsistent` (propositional clash at a shared witness) |
//!
//! Every negative control pins the **failure direction** the naive fix would
//! produce: a partial (non-total / non-injective) role or a non-disjoint
//! union must *not* yield `Inconsistent` or a forced-empty class — those are
//! exactly the false-verdict traps documented in `docs/OWL2-DL-PARITY.md`.

use std::time::Instant;

use oxidowl::core::finite::{Decision, decide};
use oxidowl::ontology::{
    Axiom, Class, ClassAssertionAxiom, ClassExpression, DisjointClassesAxiom, IRI, Individual,
    InverseFunctionalObjectPropertyAxiom, NamedIndividual, ObjectPropertyExpression, Ontology,
    SubClassOfAxiom,
};

fn fixture(name: &str) -> Ontology {
    let path = format!(
        "{}/tests/fixtures/finite/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    Ontology::from_file(&path, None).expect("fixture must parse")
}

fn class(iri: &str) -> ClassExpression {
    ClassExpression::Class(Class::new(IRI::new(iri)))
}

fn named(local: &str) -> Individual {
    Individual::Named(NamedIndividual {
        iri: IRI::new(&format!("http://example.com/{local}")),
    })
}

/// Remove every axiom matching `doomed`; asserts the variant really changed
/// the ontology (a no-op "variant" would silently test the original).
fn remove_axioms(ontology: &mut Ontology, doomed: impl Fn(&Axiom) -> bool) {
    let victims: Vec<Axiom> = ontology
        .axioms()
        .iter()
        .filter(|axiom| doomed(axiom))
        .cloned()
        .collect();
    assert!(
        !victims.is_empty(),
        "variant must remove at least one axiom"
    );
    for victim in victims {
        ontology.remove_axiom(&victim);
    }
}

fn is_class(iri: &IRI, suffix: &str) -> bool {
    iri.as_str().ends_with(suffix)
}

fn decision_of(ontology: &Ontology) -> Decision {
    let start = Instant::now();
    let decision = decide(ontology);
    let elapsed = start.elapsed();
    assert!(
        elapsed.as_secs() < 5,
        "pre-check must be fast (decided in {elapsed:?})"
    );
    decision.expect("fixture must be decidable by the finite pre-check")
}

fn expect_inconsistent(ontology: &Ontology, label: &str) {
    match decision_of(ontology) {
        Decision::Inconsistent => {}
        other => panic!("{label}: expected proven inconsistency, got {other:?}"),
    }
}

fn expect_not_inconsistent(ontology: &Ontology, label: &str) {
    let decision = decide(ontology);
    assert!(
        !matches!(decision, Some(Decision::Inconsistent)),
        "{label}: a satisfiable variant must never be proven inconsistent, got {decision:?}"
    );
}

fn empty_classes(decision: &Decision) -> &[IRI] {
    match decision {
        Decision::EmptyClasses(classes) => classes,
        other => panic!("expected proven-empty classes, got {other:?}"),
    }
}

// ── 1. Consistent-but-all-unsat (PositiveEntailment, manifest line 217) ────

/// The premise is *consistent* but every named class is empty; the harness
/// asks for `a, b, c, 2a ⊑ owl:Nothing` in the conclusion ontology.
#[test]
fn allunsat_proves_named_classes_empty() {
    let ontology = fixture("consistent_but_all_unsat.rdf");
    let decision = decision_of(&ontology);
    assert_ne!(
        decision,
        Decision::Inconsistent,
        "the W3C premise is consistent: emptiness must not be reported as inconsistency"
    );
    let classes = empty_classes(&decision);
    for suffix in ["/2a", "/a", "/b", "/c", "/bUNIONc"] {
        assert!(
            classes.iter().any(|iri| is_class(iri, suffix)),
            "{suffix} must be proven ⊑ owl:Nothing; got {classes:?}"
        );
    }
}

/// Negative control: asserting a member of an *unconstrained* class adds
/// `|fresh| ≥ 1` but cannot make the ontology inconsistent (the original
/// classes stay empty; the member lives elsewhere).
#[test]
fn allunsat_plus_member_of_unconstrained_class_not_inconsistent() {
    let mut ontology = fixture("consistent_but_all_unsat.rdf");
    ontology.add_axiom(Axiom::ClassAssertion(ClassAssertionAxiom {
        id: 9_000_001,
        individual: named("i1"),
        class: class("http://example.com/fresh"),
        annotations: vec![],
    }));
    expect_not_inconsistent(&ontology, "premise + fresh-class member");
    // The forced emptiness of the original classes still holds.
    let decision = decide(&ontology).expect("still decidable");
    assert!(
        empty_classes(&decision)
            .iter()
            .any(|iri| is_class(iri, "/a")),
        "a must remain proven empty"
    );
}

/// Negative control: adding `DifferentIndividuals(i1 i2 i3)` (distinctness of
/// the nominal members) must not create an inconsistency — the upper bound
/// `|a| ≤ 3` alone never contradicts the counting equations.
#[test]
fn allunsat_plus_distinct_members_not_inconsistent() {
    let mut ontology = fixture("consistent_but_all_unsat.rdf");
    ontology.add_axiom(Axiom::DifferentIndividuals(
        oxidowl::ontology::DifferentIndividualsAxiom {
            id: 9_000_002,
            individuals: vec![named("i1"), named("i2"), named("i3")],
            annotations: vec![],
        },
    ));
    expect_not_inconsistent(&ontology, "premise + distinct members");
}

/// Positive control: a member asserted into a class the counting proof
/// forces empty really is inconsistent (`i1 ∈ a` with `a = ∅`) — the
/// emptiness proof must compose with assertions instead of being dropped.
#[test]
fn allunsat_plus_member_of_empty_class_is_inconsistent() {
    let mut ontology = fixture("consistent_but_all_unsat.rdf");
    ontology.add_axiom(Axiom::ClassAssertion(ClassAssertionAxiom {
        id: 9_000_003,
        individual: named("i1"),
        class: class("http://example.com/a"),
        annotations: vec![],
    }));
    expect_inconsistent(&ontology, "premise + member of a proven-empty class");
}

/// Negative control (the B2 false-inconsistent trap): drop the *totality*
/// axiom `2a ⊑ ∃2aTOa.a`. The remaining one-way map `a → 2a` is only a
/// partial injection, so `|a| = |2a|` no longer follows and nothing may be
/// forced empty.
#[test]
fn allunsat_non_total_variant_not_decided() {
    let mut ontology = fixture("consistent_but_all_unsat.rdf");
    remove_axioms(&mut ontology, |axiom| {
        let Axiom::SubClassOf(SubClassOfAxiom {
            subclass,
            superclass,
            ..
        }) = axiom
        else {
            return false;
        };
        matches!(subclass, ClassExpression::Class(c) if is_class(&c.iri, "/2a"))
            && matches!(
                superclass,
                ClassExpression::ObjectSomeValuesFrom { property, .. }
                    if matches!(property, ObjectPropertyExpression::ObjectProperty(p)
                        if is_class(&p.iri, "2aTOa"))
            )
    });
    let decision = decide(&ontology);
    assert!(
        !matches!(decision, Some(Decision::Inconsistent)),
        "non-total variant must not be inconsistent, got {decision:?}"
    );
    if let Some(decision) = decision {
        assert!(
            !empty_classes(&decision)
                .iter()
                .any(|iri| is_class(iri, "/a")),
            "without totality back to `a`, `a` must not be forced empty"
        );
    }
}

/// Negative control: drop `InverseFunctionalObjectProperty(aTOb)` — the map
/// `a → b` stays total and functional but is no longer injective, so
/// `|a| ≤ |b|` may hold while `|b| ≤ |a|` does not; `a` must stay undecided.
#[test]
fn allunsat_non_injective_variant_not_decided() {
    let mut ontology = fixture("consistent_but_all_unsat.rdf");
    remove_axioms(&mut ontology, |axiom| {
        matches!(axiom,
            Axiom::InverseFunctionalObjectProperty(InverseFunctionalObjectPropertyAxiom {
                property: ObjectPropertyExpression::ObjectProperty(p), ..
            }) if is_class(&p.iri, "aTOb"))
    });
    let decision = decide(&ontology);
    assert!(
        !matches!(decision, Some(Decision::Inconsistent)),
        "non-injective variant must not be inconsistent, got {decision:?}"
    );
    if let Some(decision) = decision {
        assert!(
            !empty_classes(&decision)
                .iter()
                .any(|iri| is_class(iri, "/a")),
            "without injectivity on aTOb, `a` must not be forced empty"
        );
    }
}

/// Negative control: drop `DisjointClasses(b c)` — `b∪c ≡ b ⊔ c` then only
/// gives `|b∪c| ≤ |b| + |c|`, the doubling equation collapses, and no class
/// may be forced empty.
#[test]
fn allunsat_non_disjoint_variant_not_decided() {
    let mut ontology = fixture("consistent_but_all_unsat.rdf");
    remove_axioms(&mut ontology, |axiom| {
        let Axiom::DisjointClasses(DisjointClassesAxiom { classes, .. }) = axiom else {
            return false;
        };
        classes.len() == 2
            && matches!(&classes[0], ClassExpression::Class(c) if is_class(&c.iri, "/b"))
            && matches!(&classes[1], ClassExpression::Class(c) if is_class(&c.iri, "/c"))
    });
    let decision = decide(&ontology);
    assert!(
        !matches!(decision, Some(Decision::Inconsistent)),
        "non-disjoint variant must not be inconsistent, got {decision:?}"
    );
    if let Some(decision) = decision {
        assert!(
            !empty_classes(&decision)
                .iter()
                .any(|iri| is_class(iri, "/a")),
            "without disjointness the doubling equation vanishes; `a` stays free"
        );
    }
}

// ── 2. one=two (InconsistencyTest, manifest line 5748) ─────────────────────

/// Same pigeonhole network as `Consistent-but-all-unsat`, but `a ≡ {i,j,k}`
/// forces `|a| ≥ 1` (a nominal is never empty), contradicting the equations
/// that force `|a| = 0`.
#[test]
fn one_two_fixture_is_inconsistent() {
    let ontology = fixture("one_equals_two.rdf");
    expect_inconsistent(&ontology, "one=two");
}

/// Satisfiable finite-model control: a genuine 1:1 bijection between two
/// singletons (`a ≡ {i}`, `b ≡ {j}`, total `p` both ways) has a model — it
/// must never be proven inconsistent nor forced empty.
#[test]
fn satisfiable_bijection_model_is_not_decided() {
    let ontology = oxidowl::parsers::parse_functional(
        "Prefix(:=<http://example.org/bij#>)\n\
         Prefix(owl:=<http://www.w3.org/2002/07/owl#>)\n\
         Declaration(Class(:a))\n\
         Declaration(Class(:b))\n\
         Declaration(ObjectProperty(:p))\n\
         Declaration(Individual(:i))\n\
         Declaration(Individual(:j))\n\
         FunctionalObjectProperty(:p)\n\
         InverseFunctionalObjectProperty(:p)\n\
         EquivalentClasses(:a ObjectOneOf(:i))\n\
         EquivalentClasses(:b ObjectOneOf(:j))\n\
         SubClassOf(:a ObjectSomeValuesFrom(:p :b))\n\
         SubClassOf(:b ObjectSomeValuesFrom(:p :a))\n",
    )
    .expect("functional syntax parses");
    expect_not_inconsistent(&ontology, "satisfiable bijection");
    let decision = decide(&ontology);
    if let Some(decision) = decision {
        let classes = empty_classes(&decision);
        assert!(
            !classes
                .iter()
                .any(|iri| is_class(iri, "/a") || is_class(iri, "/b")),
            "both classes have a model; must not be forced empty, got {classes:?}"
        );
    }
}

// ── 3. WebOnt-description-logic-040 (InconsistencyTest, line 22217) ────────

/// `TEST ⊑ C1 ⊓ C4 ⊓ C5` with `TEST(x)` asserted: `C4 ⊑ ∃R.C2` +
/// `C5 ⊑ ∀R.C3` share one `R`-witness, where `C2 ⊑ A` and `C3 ⊑ ¬A`
/// clash propositionally. The tableau explodes on `C1`'s 32 disjunctions;
/// the pre-check must decide it before the tableau runs.
#[test]
fn dl040_fixture_is_inconsistent() {
    let ontology = fixture("dl040.rdf");
    expect_inconsistent(&ontology, "WebOnt-description-logic-040");
}

/// Negative control: without the asserted `TEST` member the ontology is
/// satisfiable (all classes may be empty) — the propositional pass must not
/// invent an existence proof.
#[test]
fn dl040_without_assertion_not_inconsistent() {
    let mut ontology = fixture("dl040.rdf");
    remove_axioms(&mut ontology, |axiom| {
        matches!(axiom, Axiom::ClassAssertion(_))
    });
    expect_not_inconsistent(&ontology, "040 without the TEST assertion");
}

/// Negative control for the witness rule: dropping `C5 ⊑ ∀R.C3` removes the
/// `∀` half of the shared-witness pair, so the `C2`/`C3` clash is no longer
/// reachable at one element and nothing may be proven.
#[test]
fn dl040_without_universal_not_inconsistent() {
    let mut ontology = fixture("dl040.rdf");
    remove_axioms(&mut ontology, |axiom| {
        let Axiom::SubClassOf(SubClassOfAxiom {
            subclass,
            superclass,
            ..
        }) = axiom
        else {
            return false;
        };
        matches!(subclass, ClassExpression::Class(c) if is_class(&c.iri, "#C5"))
            && matches!(
                superclass,
                ClassExpression::ObjectAllValuesFrom { property, .. }
                    if matches!(property, ObjectPropertyExpression::ObjectProperty(p)
                        if is_class(&p.iri, "#R"))
            )
    });
    expect_not_inconsistent(&ontology, "040 without the ∀R.C3 half");
}
