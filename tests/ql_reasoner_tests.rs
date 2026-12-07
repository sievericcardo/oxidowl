//! OWL 2 QL reasoner: rewriting answers, fragment gating, fallback, and
//! parity with the DL engine on the supported fragment.
//!
//! Coverage:
//!
//! * a QL-conforming ontology whose answers **require rewriting** (not just
//!   told assertions) — conjunctive subclass conditions, the property
//!   hierarchy, object/data domains;
//! * a non-QL ontology falls back to the general engine (logged reason via
//!   [`oxidowl::profiles::selection::select`]);
//! * a query outside the QL query fragment falls back to the general engine;
//! * every supported query answers **exactly** what the DL engine answers;
//! * the engine reported through `ReasoningStatistics::last_engine`.

#[path = "helpers/mod.rs"]
mod helpers;

use helpers::df::DF;
use oxidowl::Result;
use oxidowl::config::{OWLProfile, ReasonerConfig, ReasoningConfig, TableauAlgorithm};
use oxidowl::core::reasoner::Reasoner;
use oxidowl::ontology::{
    Class, ClassExpression, IRI, ObjectProperty, ObjectPropertyExpression, Ontology,
};
use oxidowl::profiles::QLReasoner;
use oxidowl::profiles::QlQueryOutcome;
use oxidowl::profiles::selection::{ProfileEngine, Selection, select};
use oxidowl::query::advanced::conjunctive::{ConjunctiveQuery, QueryAtom, QueryVariable};
use oxidowl::query::advanced::execution::{BoundValue, ConjunctiveQueryResult};

const EX: &str = "http://ex.org/";

// ─────────────────────────────────────────────────────────────────────────────
// Helpers
// ─────────────────────────────────────────────────────────────────────────────

fn reasoner(algorithm: TableauAlgorithm, target: OWLProfile) -> Reasoner {
    Reasoner::new(ReasonerConfig {
        reasoning: ReasoningConfig {
            tableau_algorithm: algorithm,
            target_profile: target,
            ..Default::default()
        },
        ..Default::default()
    })
    .expect("reasoner")
}

fn build(axioms: Vec<oxidowl::ontology::axioms::Axiom>) -> Ontology {
    let df = DF::new();
    let mut ontology = df.new_ontology();
    for axiom in axioms {
        ontology.add_axiom(axiom);
    }
    df.auto_declare(&mut ontology);
    ontology
}

fn var(name: &str) -> QueryVariable {
    QueryVariable::individual(name)
}

fn class_atom(variable: &str, class_iri: &str) -> QueryAtom {
    QueryAtom::ClassAtom {
        variable: var(variable),
        class_expression: ClassExpression::Class(Class::new(IRI::new(class_iri))),
    }
}

/// A class atom with a complex class expression — outside the QL fragment.
fn existential_atom(variable: &str, property_iri: &str, filler_iri: &str) -> QueryAtom {
    let df = DF::new();
    QueryAtom::ClassAtom {
        variable: var(variable),
        class_expression: df.some_values_from(
            ObjectPropertyExpression::ObjectProperty(
                ObjectProperty::new(IRI::new(property_iri)).expect("property IRI"),
            ),
            ClassExpression::Class(Class::new(IRI::new(filler_iri))),
        ),
    }
}

fn object_atom(subject: &str, property_iri: &str, object: &str) -> QueryAtom {
    QueryAtom::ObjectPropertyAtom {
        subject: var(subject),
        property: ObjectPropertyExpression::ObjectProperty(
            ObjectProperty::new(IRI::new(property_iri)).expect("property IRI"),
        ),
        object: var(object),
    }
}

fn data_atom(subject: &str, property_iri: &str, literal: &str) -> QueryAtom {
    let df = DF::new();
    QueryAtom::DataPropertyAtom {
        subject: var(subject),
        property: df.data_prop(property_iri),
        literal: var(literal),
    }
}

fn concrete_atom(variable: &str, individual_iri: &str) -> QueryAtom {
    QueryAtom::ConcreteIndividualAtom {
        individual: oxidowl::ontology::Individual::named(IRI::new(individual_iri)),
        variable: var(variable),
    }
}

fn cq(answer_variables: &[&str], atoms: Vec<QueryAtom>) -> ConjunctiveQuery {
    let mut query = ConjunctiveQuery::new();
    for name in answer_variables {
        query.add_answer_variable(var(name));
    }
    for atom in atoms {
        query.add_body_atom(atom);
    }
    query
}

/// Canonical, order-independent rendering of an answer set.
fn answers(result: &ConjunctiveQueryResult, names: &[&str]) -> Vec<String> {
    let mut rows: Vec<String> = result
        .bindings
        .iter()
        .map(|binding| {
            names
                .iter()
                .map(|name| match binding.get_binding(&var(name)) {
                    Some(BoundValue::Individual(individual)) => individual.to_string(),
                    Some(BoundValue::Literal(literal)) => literal.to_string(),
                    Some(other) => format!("{other:?}"),
                    None => "<unbound>".to_string(),
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    rows.sort();
    rows.dedup();
    rows
}

/// Canonical rendering of raw QL bindings (direct [`QLReasoner`] usage).
fn ql_answers(
    bindings: &[oxidowl::query::advanced::execution::QueryBinding],
    names: &[&str],
) -> Vec<String> {
    let mut rows: Vec<String> = bindings
        .iter()
        .map(|binding| {
            names
                .iter()
                .map(|name| match binding.get_binding(&var(name)) {
                    Some(BoundValue::Individual(individual)) => individual.to_string(),
                    Some(BoundValue::Literal(literal)) => literal.to_string(),
                    Some(other) => format!("{other:?}"),
                    None => "<unbound>".to_string(),
                })
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    rows.sort();
    rows.dedup();
    rows
}

// ─────────────────────────────────────────────────────────────────────────────
// Fixtures
// ─────────────────────────────────────────────────────────────────────────────

/// QL-conforming ontology whose interesting answers are **entailed, never
/// told**:
///
/// * `A ⊓ B ⊑ C` with `A(a)`, `B(a)` ⇒ `C(a)` (conjunctive rewriting);
/// * `S ⊑ R` with `S(a, b)`, `R(b, c)` ⇒ `R(a, b)` (property-hierarchy
///   rewriting);
/// * `Domain(R, D)` ⇒ `D(a)`, `D(b)` (domain rewriting);
/// * `DataPropertyDomain(dp, F)` with `dp(b, 7)` ⇒ `F(b)` (data-domain
///   rewriting);
/// * `G(c)` told — a control that needs no rewriting.
fn ql_rewrite_ontology() -> Ontology {
    let df = DF::new();
    build(vec![
        df.sub_class_of(
            df.intersection_of(vec![
                df.class_ce(format!("{EX}A")),
                df.class_ce(format!("{EX}B")),
            ]),
            df.class_ce(format!("{EX}C")),
        ),
        df.sub_object_property_of(df.obj_prop(format!("{EX}S")), df.obj_prop(format!("{EX}R"))),
        df.object_property_domain(df.obj_prop(format!("{EX}R")), df.class_ce(format!("{EX}D"))),
        df.data_property_domain(
            df.data_prop(format!("{EX}dp")),
            df.class_ce(format!("{EX}F")),
        ),
        df.class_assertion(df.class_ce(format!("{EX}A")), df.named(format!("{EX}a"))),
        df.class_assertion(df.class_ce(format!("{EX}B")), df.named(format!("{EX}a"))),
        df.class_assertion(df.class_ce(format!("{EX}G")), df.named(format!("{EX}c"))),
        df.object_property_assertion(
            df.obj_prop(format!("{EX}S")),
            df.named(format!("{EX}a")),
            df.named(format!("{EX}b")),
        ),
        df.object_property_assertion(
            df.obj_prop(format!("{EX}R")),
            df.named(format!("{EX}b")),
            df.named(format!("{EX}c")),
        ),
        df.data_property_assertion(
            df.data_prop(format!("{EX}dp")),
            df.named(format!("{EX}b")),
            df.int_literal(7),
        ),
    ])
}

/// `A ⊑ ¬B` with conflicting assertions: not a QL ontology **and**
/// inconsistent (used for the consistency precondition).
fn inconsistent_ql_ontology() -> Ontology {
    let df = DF::new();
    build(vec![
        df.sub_class_of(
            df.class_ce(format!("{EX}A")),
            df.complement_of(df.class_ce(format!("{EX}B"))),
        ),
        df.class_assertion(df.class_ce(format!("{EX}A")), df.named(format!("{EX}a"))),
        df.class_assertion(df.class_ce(format!("{EX}B")), df.named(format!("{EX}a"))),
    ])
}

/// A **consistent** ontology outside the QL profile: `A ⊑ ¬B` with
/// non-conflicting assertions.  The QL profile rejects complements outright,
/// so this drives the fallback path without tripping the consistency gate.
fn non_ql_ontology() -> Ontology {
    let df = DF::new();
    build(vec![
        df.sub_class_of(
            df.class_ce(format!("{EX}A")),
            df.complement_of(df.class_ce(format!("{EX}B"))),
        ),
        df.class_assertion(df.class_ce(format!("{EX}A")), df.named(format!("{EX}a"))),
        df.class_assertion(df.class_ce(format!("{EX}C")), df.named(format!("{EX}b"))),
    ])
}

/// The queries exercised against both engines: `(label, query, answer vars)`.
fn rewrite_queries() -> Vec<(&'static str, ConjunctiveQuery, Vec<&'static str>)> {
    vec![
        (
            "conjunctive condition (A ⊓ B ⊑ C)",
            cq(&["v"], vec![class_atom("v", &format!("{EX}C"))]),
            vec!["v"],
        ),
        (
            "property hierarchy (S ⊑ R)",
            cq(&["x", "y"], vec![object_atom("x", &format!("{EX}R"), "y")]),
            vec!["x", "y"],
        ),
        (
            "domain (Domain(R, D))",
            cq(&["v"], vec![class_atom("v", &format!("{EX}D"))]),
            vec!["v"],
        ),
        (
            "data domain (DataPropertyDomain(dp, F))",
            cq(&["v"], vec![class_atom("v", &format!("{EX}F"))]),
            vec!["v"],
        ),
        (
            "told control (G)",
            cq(&["v"], vec![class_atom("v", &format!("{EX}G"))]),
            vec!["v"],
        ),
        (
            "join of a class and a property atom",
            cq(
                &["x", "y"],
                vec![
                    class_atom("x", &format!("{EX}D")),
                    object_atom("x", &format!("{EX}R"), "y"),
                    concrete_atom("y", &format!("{EX}c")),
                ],
            ),
            vec!["x", "y"],
        ),
        (
            "data atom with a literal variable",
            cq(&["v"], vec![data_atom("v", &format!("{EX}dp"), "lit")]),
            vec!["v", "lit"],
        ),
    ]
}

fn ql_reasoner() -> Reasoner {
    reasoner(TableauAlgorithm::ProfileOptimised, OWLProfile::QL)
}

fn dl_reasoner() -> Reasoner {
    reasoner(TableauAlgorithm::Traditional, OWLProfile::DL)
}

// ─────────────────────────────────────────────────────────────────────────────
// 1. Selection: the QL path is wired to `ProfileOptimised` + `target_profile`
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn ql_target_selects_the_ql_engine_and_reports_it() -> Result<()> {
    let config = ReasonerConfig {
        reasoning: ReasoningConfig {
            tableau_algorithm: TableauAlgorithm::ProfileOptimised,
            target_profile: OWLProfile::QL,
            ..Default::default()
        },
        ..Default::default()
    };
    assert_eq!(
        select(&config.reasoning, &ql_rewrite_ontology()),
        Selection::Engine {
            engine: ProfileEngine::Ql,
            profile: OWLProfile::QL
        }
    );

    let mut profile = ql_reasoner();
    profile.load_ontology(ql_rewrite_ontology())?;
    profile.classify()?;
    assert_eq!(
        profile.get_statistics().last_engine,
        "ql-profile",
        "classification must run the QL reasoner and report its engine"
    );
    Ok(())
}

#[test]
fn ql_classification_matches_the_general_engine() -> Result<()> {
    let ontology = ql_rewrite_ontology();
    let mut profile = ql_reasoner();
    profile.load_ontology(ontology.clone())?;
    let ql_result = profile.classify()?;
    assert_eq!(profile.get_statistics().last_engine, "ql-profile");

    let general = dl_reasoner();
    // `classify` needs `&mut`; build a fresh one for the reference answer.
    let mut reference = general;
    reference.load_ontology(ontology)?;
    let dl_result = reference.classify()?;

    let named = |result: &oxidowl::core::reasoner::ClassificationResult| {
        let mut pairs: Vec<String> = result
            .hierarchy
            .iter()
            .flat_map(|(sub, sups)| {
                sups.iter().filter_map(move |sup| match (sub, sup) {
                    (ClassExpression::Class(l), ClassExpression::Class(r))
                        if l.iri.as_str() != r.iri.as_str() =>
                    {
                        Some(format!("{} <= {}", l.iri, r.iri))
                    }
                    _ => None,
                })
            })
            .collect();
        pairs.sort();
        pairs
    };
    assert_eq!(
        named(&dl_result),
        named(&ql_result),
        "QL classification must match the general engine on named subsumptions"
    );

    let mut unsat: Vec<String> = ql_result
        .unsat
        .iter()
        .map(|expr| format!("{expr:?}"))
        .collect();
    unsat.sort();
    assert!(unsat.is_empty(), "the fixture is satisfiable: {unsat:?}");
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────────
// 2. Query answering: rewriting gives the DL answers
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn ql_queries_match_the_dl_engine_on_the_supported_fragment() -> Result<()> {
    let ontology = ql_rewrite_ontology();
    let mut dl = dl_reasoner();
    dl.load_ontology(ontology.clone())?;

    for (label, query, names) in rewrite_queries() {
        let expected = answers(&dl.answer_conjunctive_query(&query)?, &names);
        assert!(
            !expected.is_empty(),
            "{label}: the fixture must actually produce answers"
        );

        let mut profile = ql_reasoner();
        profile.load_ontology(ontology.clone())?;
        let result = profile.answer_conjunctive_query(&query)?;
        assert_eq!(
            profile.get_statistics().last_engine,
            "ql-profile",
            "{label}: the query must be served by the QL engine"
        );
        assert_eq!(
            expected,
            answers(&result, &names),
            "{label}: QL rewriting must equal the DL answers"
        );
    }
    Ok(())
}

#[test]
fn ql_rewriting_answers_what_is_not_told() -> Result<()> {
    let ontology = ql_rewrite_ontology();
    let mut profile = ql_reasoner();
    profile.load_ontology(ontology)?;

    // `C(x)` is *not* told: it follows only from `A ⊓ B ⊑ C` with `A(x)`,
    // `B(x)`. A told-only evaluator would answer nothing here.
    let query = cq(&["v"], vec![class_atom("v", &format!("{EX}C"))]);
    let result = profile.answer_conjunctive_query(&query)?;
    assert_eq!(
        answers(&result, &["v"]),
        vec![format!("{EX}a")],
        "the conjunctive condition must be rewritten, not matched as told"
    );

    // `R(a, b)` follows only from `S(a, b)` with `S ⊑ R`.
    let query = cq(&["x", "y"], vec![object_atom("x", &format!("{EX}R"), "y")]);
    let result = profile.answer_conjunctive_query(&query)?;
    assert_eq!(
        answers(&result, &["x", "y"]),
        vec![format!("{EX}a {EX}b"), format!("{EX}b {EX}c"),],
        "the property hierarchy must be applied during rewriting"
    );
    Ok(())
}

#[test]
fn direct_ql_reasoner_answers_and_declines() -> Result<()> {
    let mut ql = QLReasoner::new();
    ql.initialize(&ql_rewrite_ontology())
        .expect("the fixture is a QL ontology");

    let supported = cq(&["v"], vec![class_atom("v", &format!("{EX}C"))]);
    match ql.answer(&supported) {
        QlQueryOutcome::Answered(bindings) => {
            assert_eq!(ql_answers(&bindings, &["v"]), vec![format!("{EX}a")]);
        }
        QlQueryOutcome::OutOfFragment(reason) => panic!("supported query declined: {reason}"),
    }

    // A complex class atom is outside the query fragment: decline, never a
    // partial answer.
    let complex = cq(
        &["v"],
        vec![existential_atom("v", &format!("{EX}R"), &format!("{EX}G"))],
    );
    match ql.answer(&complex) {
        QlQueryOutcome::Answered(bindings) => {
            panic!("a complex class atom must be declined, got {bindings:?}")
        }
        QlQueryOutcome::OutOfFragment(reason) => {
            assert!(
                reason.contains("complex class expression"),
                "the decline must name the offending construct: {reason}"
            );
        }
    }

    // `owl:sameAs`-style equality atoms are declined as well.
    let mut equality = ConjunctiveQuery::new();
    equality.add_answer_variable(var("x"));
    equality.add_body_atom(class_atom("x", &format!("{EX}A")));
    equality.add_body_atom(QueryAtom::SameIndividualAtom {
        left: var("x"),
        right: var("y"),
    });
    assert!(
        matches!(ql.answer(&equality), QlQueryOutcome::OutOfFragment(_)),
        "equality atoms must fall back"
    );
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────────
// 2b. Inverse roles (the `(role, inverted)` closure)
// ─────────────────────────────────────────────────────────────────────────────

/// `S ⊑ inverse(P)` with told `S(a, b)` (⇒ `P(b, a)`, never told) and
/// `Domain(inverse(P), D)` (⇒ `D(a)` and `D(z)`, never told).
fn ql_inverse_ontology() -> Ontology {
    let df = DF::new();
    build(vec![
        df.sub_object_property_of(
            df.obj_prop(format!("{EX}S")),
            df.inv_obj_prop(format!("{EX}P")),
        ),
        df.object_property_domain(
            df.inv_obj_prop(format!("{EX}P")),
            df.class_ce(format!("{EX}D")),
        ),
        df.object_property_assertion(
            df.obj_prop(format!("{EX}S")),
            df.named(format!("{EX}a")),
            df.named(format!("{EX}b")),
        ),
        df.object_property_assertion(
            df.obj_prop(format!("{EX}P")),
            df.named(format!("{EX}y")),
            df.named(format!("{EX}z")),
        ),
    ])
}

#[test]
fn inverse_role_derivations_match_the_dl_engine() -> Result<()> {
    let queries: Vec<(ConjunctiveQuery, Vec<&str>)> = vec![
        // `P(b, a)` follows from `S(a, b)` with `S ⊑ inverse(P)`.
        (
            cq(&["x", "y"], vec![object_atom("x", &format!("{EX}P"), "y")]),
            vec!["x", "y"],
        ),
        // told control
        (
            cq(&["x", "y"], vec![object_atom("x", &format!("{EX}S"), "y")]),
            vec!["x", "y"],
        ),
        // The inverse in the *query*: `inverse(S)(x, y)` ⇔ `S(y, x)`.
        (
            cq(
                &["x", "y"],
                vec![QueryAtom::ObjectPropertyAtom {
                    subject: var("x"),
                    property: oxidowl::ontology::ObjectPropertyExpression::InverseObjectProperty(
                        ObjectProperty::new(IRI::new(format!("{EX}S").as_str()))
                            .expect("property IRI"),
                    ),
                    object: var("y"),
                }],
            ),
            vec!["x", "y"],
        ),
    ];

    let mut dl = dl_reasoner();
    dl.load_ontology(ql_inverse_ontology())?;
    for (query, names) in &queries {
        let expected = answers(&dl.answer_conjunctive_query(query)?, names);
        assert!(!expected.is_empty(), "the fixture must produce answers");

        let mut profile = ql_reasoner();
        profile.load_ontology(ql_inverse_ontology())?;
        let result = profile.answer_conjunctive_query(query)?;
        assert_eq!(
            profile.get_statistics().last_engine,
            "ql-profile",
            "inverse-role queries must stay on the QL engine"
        );
        assert_eq!(
            expected,
            answers(&result, names),
            "inverse-role rewriting must equal the DL answers"
        );
    }

    // `Domain(inverse(P), D)` with told `P(y, z)` **and** the derived
    // `P(b, a)` entails `D(z)` and `D(a)`.  The QL engine derives both
    // through its domain branches; the general tableau currently misses the
    // `domain(inverse(P))` case — a *pre-existing general-engine gap* in the
    // same family as `role_hierarchy_plus_domain_derives_the_entailed_subsumption`
    // (the profile engine answers more, never less, and never wrongly: the
    // general answer must stay a subset of the QL answer).
    let domain_query = cq(&["v"], vec![class_atom("v", &format!("{EX}D"))]);
    let mut profile = ql_reasoner();
    profile.load_ontology(ql_inverse_ontology())?;
    let ql_domain = answers(&profile.answer_conjunctive_query(&domain_query)?, &["v"]);
    assert_eq!(
        ql_domain,
        vec![format!("{EX}a"), format!("{EX}z")],
        "QL must derive every instance of D"
    );

    let mut dl = dl_reasoner();
    dl.load_ontology(ql_inverse_ontology())?;
    let dl_domain = answers(&dl.answer_conjunctive_query(&domain_query)?, &["v"]);
    assert!(
        dl_domain.iter().all(|row| ql_domain.contains(row)),
        "the general answer must be a subset of the QL answer (never the other way)"
    );
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────────
// 3. Fallbacks: non-QL ontology, query outside the fragment
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn non_ql_ontology_falls_back_with_a_logged_reason() -> Result<()> {
    let config = ReasonerConfig {
        reasoning: ReasoningConfig {
            tableau_algorithm: TableauAlgorithm::ProfileOptimised,
            target_profile: OWLProfile::QL,
            ..Default::default()
        },
        ..Default::default()
    };
    let selection = select(&config.reasoning, &non_ql_ontology());
    let Selection::Fallback { reason } = selection else {
        panic!("a complement-using ontology must not select the QL engine: {selection:?}");
    };
    assert!(
        reason.contains("QL"),
        "the fallback must name the QL profile: {reason}"
    );

    let mut profile = ql_reasoner();
    profile.load_ontology(non_ql_ontology())?;
    let _ = profile.classify()?;
    assert_eq!(
        profile.get_statistics().last_engine,
        "traditional",
        "a non-QL ontology must be classified by the general engine"
    );

    let query = cq(&["v"], vec![class_atom("v", &format!("{EX}A"))]);
    let mut profile = ql_reasoner();
    profile.load_ontology(non_ql_ontology())?;
    let profile_result = profile.answer_conjunctive_query(&query)?;
    assert_eq!(profile.get_statistics().last_engine, "traditional");

    let mut dl = dl_reasoner();
    dl.load_ontology(non_ql_ontology())?;
    let dl_result = dl.answer_conjunctive_query(&query)?;
    assert_eq!(
        answers(&profile_result, &["v"]),
        answers(&dl_result, &["v"]),
        "the fallback answer must equal the DL answer"
    );
    Ok(())
}

#[test]
fn query_outside_the_fragment_falls_back_to_the_general_engine() -> Result<()> {
    let mut profile = ql_reasoner();
    profile.load_ontology(ql_rewrite_ontology())?;

    // `∃R.G(?v)` is not a class assertion: the QL query fragment declines it.
    let query = cq(
        &["v"],
        vec![existential_atom("v", &format!("{EX}R"), &format!("{EX}G"))],
    );
    assert!(
        QLReasoner::query_supported(&query).is_err(),
        "a complex class atom must fail the fragment check"
    );

    let profile_result = profile.answer_conjunctive_query(&query)?;
    assert_eq!(
        profile.get_statistics().last_engine,
        "traditional",
        "a query outside the fragment must run on the general engine"
    );

    let mut dl = dl_reasoner();
    dl.load_ontology(ql_rewrite_ontology())?;
    let dl_result = dl.answer_conjunctive_query(&query)?;
    assert_eq!(
        answers(&profile_result, &["v"]),
        answers(&dl_result, &["v"]),
        "the fallback must answer exactly what the DL engine answers"
    );
    // `b` has an R-successor `c` and `G(c)` — the DL answer of `∃R.G`.
    assert_eq!(answers(&profile_result, &["v"]), vec![format!("{EX}b")]);
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────────
// 4. Consistency precondition parity
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn an_inconsistent_ql_ontology_refuses_queries_on_both_engines() -> Result<()> {
    let query = cq(&["v"], vec![class_atom("v", &format!("{EX}A"))]);

    let mut profile = ql_reasoner();
    profile.load_ontology(inconsistent_ql_ontology())?;
    assert!(profile.answer_conjunctive_query(&query).is_err());

    let mut dl = dl_reasoner();
    dl.load_ontology(inconsistent_ql_ontology())?;
    assert!(dl.answer_conjunctive_query(&query).is_err());
    Ok(())
}
