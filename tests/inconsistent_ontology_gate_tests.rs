//! Config-gated HermiT-parity for inconsistent ontologies.
//!
//! HermiT (`throwInconsistentOntologyException = true`, the default) answers
//! `isConsistent = false` and throws `InconsistentOntologyException` on every
//! other query surface. These tests pin that contract on the OWLAPI boundary
//! and the core `classify`/`realize`/entailment entry points, plus the opt-out
//! (toggle `false`) semantics where every surface answers as before.

#[path = "helpers/mod.rs"]
mod helpers;

use helpers::df::DF;
use oxidowl::{
    Error, OWLReasoner, OWLReasonerConfiguration, ReasonerFactory, Result, TableauOWLReasoner,
    TableauReasonerFactory,
    config::{ReasonerConfig, ReasoningConfig, TableauAlgorithm},
    core::reasoner::Reasoner,
    ontology::{ClassExpression, Individual},
    query::advanced::conjunctive::{ConjunctiveQuery, QueryAtom, QueryVariable},
};

const EX: &str = "http://ex.org/";
const MSG: &str = "Inconsistent ontology: this query cannot be answered";

struct Fixture {
    df: DF,
    reasoner: TableauOWLReasoner,
    cls_a: ClassExpression,
    cls_c: ClassExpression,
    i: Individual,
    j: Individual,
    named_i: oxidowl::ontology::NamedIndividual,
    op: oxidowl::ontology::ObjectPropertyExpression,
    dp: oxidowl::ontology::DataPropertyExpression,
}

fn fixture() -> Fixture {
    fixture_with(OWLReasonerConfiguration::default())
}

fn fixture_with(config: OWLReasonerConfiguration) -> Fixture {
    let df = DF::new();
    let cls_a = df.class_ce(format!("{EX}A"));
    let cls_b = df.class_ce(format!("{EX}B"));
    let cls_c = df.class_ce(format!("{EX}C"));
    let named_i = df.named_individual(format!("{EX}i"));
    let named_j = df.named_individual(format!("{EX}j"));
    let i = Individual::Named(named_i.clone());
    let j = Individual::Named(named_j);
    let op = df.obj_prop(format!("{EX}p"));
    let dp = df.data_prop(format!("{EX}d"));
    let mut ont = df.build_ontology(vec![
        df.disjoint_classes(vec![cls_a.clone(), cls_b]),
        df.class_assertion(cls_a.clone(), i.clone()),
        df.class_assertion(df.class_ce(format!("{EX}B")), i.clone()),
        df.class_assertion(cls_a.clone(), j.clone()),
        df.object_property_assertion(op.clone(), i.clone(), j.clone()),
        df.data_property_assertion(dp.clone(), i.clone(), df.literal("v")),
    ]);
    df.auto_declare(&mut ont);
    let reasoner = TableauOWLReasoner::new(df.onto_ref(ont), config).expect("create reasoner");
    Fixture {
        df,
        reasoner,
        cls_a,
        cls_c,
        i,
        j,
        named_i,
        op,
        dp,
    }
}

/// Every query surface HermiT rejects on an inconsistent ontology, reduced to
/// a uniform `Result<()>` so it can be parameterised over.
fn gated_calls(fx: &Fixture) -> Vec<(&'static str, Result<()>)> {
    let r = &fx.reasoner;
    let sub_axiom = fx.df.sub_class_of(fx.cls_a.clone(), fx.cls_c.clone());
    let assertion = fx.df.class_assertion(fx.cls_c.clone(), fx.i.clone());
    let target_j = fx.df.named_individual(format!("{EX}j"));
    vec![
        ("is_satisfiable", r.is_satisfiable(&fx.cls_a).map(|_| ())),
        (
            "get_unsatisfiable_classes",
            r.get_unsatisfiable_classes().map(|_| ()),
        ),
        (
            "get_sub_classes",
            r.get_sub_classes(&fx.cls_a, false).map(|_| ()),
        ),
        (
            "get_super_classes",
            r.get_super_classes(&fx.cls_a, false).map(|_| ()),
        ),
        (
            "get_equivalent_classes",
            r.get_equivalent_classes(&fx.cls_a).map(|_| ()),
        ),
        (
            "get_disjoint_classes",
            r.get_disjoint_classes(&fx.cls_a).map(|_| ()),
        ),
        (
            "get_instances",
            r.get_instances(&fx.cls_a, false).map(|_| ()),
        ),
        ("get_types", r.get_types(&fx.i, false).map(|_| ())),
        (
            "get_same_individuals",
            r.get_same_individuals(&fx.i).map(|_| ()),
        ),
        (
            "get_different_individuals",
            r.get_different_individuals(&fx.i).map(|_| ()),
        ),
        (
            "get_sub_object_properties",
            r.get_sub_object_properties(&fx.op, false).map(|_| ()),
        ),
        (
            "get_super_object_properties",
            r.get_super_object_properties(&fx.op, false).map(|_| ()),
        ),
        (
            "get_equivalent_object_properties",
            r.get_equivalent_object_properties(&fx.op).map(|_| ()),
        ),
        (
            "get_disjoint_object_properties",
            r.get_disjoint_object_properties(&fx.op).map(|_| ()),
        ),
        (
            "get_inverse_object_properties",
            r.get_inverse_object_properties(&fx.op).map(|_| ()),
        ),
        (
            "get_object_property_domains",
            r.get_object_property_domains(&fx.op, false).map(|_| ()),
        ),
        (
            "get_object_property_ranges",
            r.get_object_property_ranges(&fx.op, false).map(|_| ()),
        ),
        (
            "get_sub_data_properties",
            r.get_sub_data_properties(&fx.dp, false).map(|_| ()),
        ),
        (
            "get_super_data_properties",
            r.get_super_data_properties(&fx.dp, false).map(|_| ()),
        ),
        (
            "get_equivalent_data_properties",
            r.get_equivalent_data_properties(&fx.dp).map(|_| ()),
        ),
        (
            "get_disjoint_data_properties",
            r.get_disjoint_data_properties(&fx.dp).map(|_| ()),
        ),
        (
            "get_data_property_domains",
            r.get_data_property_domains(&fx.dp, false).map(|_| ()),
        ),
        (
            "get_data_property_ranges",
            r.get_data_property_ranges(&fx.dp, false).map(|_| ()),
        ),
        (
            "get_object_property_values",
            r.get_object_property_values(&fx.named_i, &fx.op)
                .map(|_| ()),
        ),
        (
            "get_data_property_values",
            r.get_data_property_values(&fx.named_i, &fx.dp).map(|_| ()),
        ),
        ("has_type", r.has_type(&fx.i, &fx.cls_a).map(|_| ())),
        (
            "is_same_individual",
            r.is_same_individual(&fx.i, &fx.j).map(|_| ()),
        ),
        (
            "has_object_property_relationship",
            r.has_object_property_relationship(&fx.named_i, &fx.op, &target_j)
                .map(|_| ()),
        ),
        (
            "has_data_property_relationship",
            r.has_data_property_relationship(&fx.named_i, &fx.dp, &fx.df.literal("v"))
                .map(|_| ()),
        ),
        (
            "get_object_property_instances",
            r.get_object_property_instances(&fx.op).map(|_| ()),
        ),
        (
            "is_entailed_subclassof",
            r.is_entailed(&sub_axiom).map(|_| ()),
        ),
        (
            "is_entailed_classassertion",
            r.is_entailed(&assertion).map(|_| ()),
        ),
        (
            "is_entailed_axioms",
            r.is_entailed_axioms(&[sub_axiom, assertion]).map(|_| ()),
        ),
    ]
}

fn err_of(name: &str, outcome: Result<()>) -> Error {
    outcome
        .err()
        .unwrap_or_else(|| panic!("{name} must be gated"))
}

/// Default: every gated query returns the HermiT-style error; consistency and
/// explanation stay available.
#[test]
fn default_gate_rejects_every_query_surface() -> Result<()> {
    let fx = fixture();
    assert!(
        !fx.reasoner.is_consistent()?,
        "fixture must be inconsistent"
    );
    for (name, outcome) in gated_calls(&fx) {
        let err = err_of(name, outcome);
        assert!(
            err.to_string().contains(MSG),
            "{name} returned {err:?}, expected {MSG:?}"
        );
        assert!(
            matches!(err, Error::InconsistentOntology),
            "{name} must use the dedicated variant"
        );
    }
    Ok(())
}

/// Core public `classify` / `realize` (`-c`) reject; `check_entailment` (`-E`)
/// deliberately stays ex-falso because gating it regressed W3C
/// `WebOnt-I5.8-010`. Consistency and explanation remain available.
#[test]
fn default_gate_rejects_core_classify_and_realize() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.disjoint_classes(vec![a.clone(), b.clone()]),
        df.class_assertion(a, i.clone()),
        df.class_assertion(b, i),
    ]);
    df.auto_declare(&mut ont);

    let mut reasoner = Reasoner::new(ReasonerConfig {
        reasoning: ReasoningConfig {
            tableau_algorithm: TableauAlgorithm::Traditional,
            ..Default::default()
        },
        ..Default::default()
    })?;
    reasoner.load_ontology(ont)?;
    assert!(!reasoner.is_consistent()?);

    let err = err_of("classify", reasoner.classify().map(|_| ()));
    assert!(err.to_string().contains(MSG));
    let err = err_of("realize", reasoner.realize().map(|_| ()));
    assert!(err.to_string().contains(MSG));

    // `-E` stays ex-falso on the core path (the OWLAPI surface is gated):
    // gating it here regressed W3C WebOnt-I5.8-010 on both engines.
    let ontology_ref = df.onto_ref(df.build_ontology(vec![]));
    let conclusion = df.sub_class_of(df.class_ce(format!("{EX}X")), df.class_ce(format!("{EX}Y")));
    let mut stats = oxidowl::core::reasoner::ReasoningStatistics::default();
    let _ = reasoner.check_entailment(&conclusion, &ontology_ref, &mut stats)?;

    let explanation = reasoner.explain_inconsistency()?;
    assert!(!explanation.is_empty());
    Ok(())
}

/// Both axiom shapes of `isEntailed` reject, not just one.
#[test]
fn default_gate_rejects_both_entailment_axiom_shapes() -> Result<()> {
    let fx = fixture();
    for (name, outcome) in gated_calls(&fx)
        .into_iter()
        .filter(|(name, _)| name.starts_with("is_entailed"))
    {
        assert!(outcome.is_err(), "{name} must be gated");
    }
    Ok(())
}

/// A consistent ontology must never trigger the gate.
#[test]
fn consistent_ontology_is_unaffected_by_the_gate() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![df.class_assertion(a.clone(), i.clone())]);
    df.auto_declare(&mut ont);
    let reasoner = TableauReasonerFactory
        .create_reasoner(&df.onto_ref(ont), &OWLReasonerConfiguration::default())?;
    assert!(reasoner.is_consistent()?);
    assert!(reasoner.is_satisfiable(&a)?);
    assert!(reasoner.get_instances(&a, false)?.contains_entity(&i));
    assert!(reasoner.get_types(&i, false)?.contains_entity(&a));
    assert!(reasoner.is_entailed(&df.class_assertion(a, i))?);
    Ok(())
}

/// The conjunctive-query surface is gated in core as well.
#[test]
fn default_gate_rejects_conjunctive_queries() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.owl_nothing()),
        df.class_assertion(a.clone(), i),
    ]);
    df.auto_declare(&mut ont);
    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    reasoner.load_ontology(ont)?;
    let query = ConjunctiveQuery {
        answer_variables: vec![QueryVariable::individual("x")],
        body_atoms: vec![QueryAtom::ClassAtom {
            variable: QueryVariable::individual("x"),
            class_expression: a,
        }],
        constraints: Default::default(),
        metadata: Default::default(),
    };
    let err = err_of(
        "answer_conjunctive_query",
        reasoner.answer_conjunctive_query(&query).map(|_| ()),
    );
    assert!(err.to_string().contains(MSG));
    Ok(())
}

/// Error category / recoverability contract of the new variant.
#[test]
fn inconsistent_ontology_error_metadata() {
    let err = Error::InconsistentOntology;
    assert_eq!(err.to_string(), MSG);
    assert_eq!(err.category(), oxidowl::error::ErrorCategory::Reasoning);
    assert!(!err.is_recoverable());
}

/// Config round-trip: default on, explicit `false` accepted, omitted key keeps
/// the default (legacy config files stay byte-compatible).
#[test]
fn config_toggle_default_true_and_roundtrip_false() {
    assert!(ReasoningConfig::default().throw_inconsistent_ontology_exception);
    assert!(
        ReasonerConfig::default()
            .reasoning
            .throw_inconsistent_ontology_exception
    );
    assert!(OWLReasonerConfiguration::default().throw_inconsistent_ontology_exception);

    let off: ReasonerConfig =
        toml::from_str("[reasoning]\nthrow_inconsistent_ontology_exception = false\n")
            .expect("parse config with explicit opt-out");
    assert!(!off.reasoning.throw_inconsistent_ontology_exception);
    let printed = toml::to_string(&off).expect("serialise config");
    assert!(printed.contains("throw_inconsistent_ontology_exception = false"));

    let omitted: ReasonerConfig = toml::from_str("[reasoning]\n").expect("parse legacy config");
    assert!(omitted.reasoning.throw_inconsistent_ontology_exception);
}

/// Stable public error mapping (machine code in the JSON `code` field, plain
/// language message; no internal identifiers).
#[test]
fn rest_public_error_mapping() {
    let (code, message) = oxidowl::server_guards::public_error(&Error::InconsistentOntology);
    assert_eq!(code, "INCONSISTENT_ONTOLOGY");
    assert_eq!(
        message,
        "The ontology is inconsistent and this request cannot be answered."
    );
    assert!(!message.contains("Inconsistent ontology: this query cannot be answered"));
}

/// Opt-out (`throw_inconsistent_ontology_exception = false`) answers every
/// surface as before the gate. In particular the three queries that used to be
/// gated unconditionally (`get_instances`, `get_types`, CQ) become ungated:
/// that is the global-flag semantics, not a per-surface exemption.
#[test]
fn opt_out_answers_every_surface() -> Result<()> {
    let fx = fixture_with(OWLReasonerConfiguration {
        throw_inconsistent_ontology_exception: false,
        ..OWLReasonerConfiguration::default()
    });
    assert!(
        !fx.reasoner.is_consistent()?,
        "fixture must still be inconsistent"
    );
    for (name, outcome) in gated_calls(&fx) {
        assert!(outcome.is_ok(), "opt-out must un-gate {name}: {outcome:?}");
    }
    assert!(
        fx.reasoner
            .get_instances(&fx.cls_a, false)?
            .contains_entity(&fx.i),
        "getInstances must return asserted instances under opt-out"
    );
    assert!(
        fx.reasoner
            .get_types(&fx.i, false)?
            .contains_entity(&fx.cls_a),
        "getTypes must return asserted types under opt-out"
    );
    Ok(())
}

/// Core entry points un-gate together with the same flag; explanations and
/// `is_consistent` are unaffected in both modes. (`check_entailment` is never
/// gated, so it answers in both modes.)
#[test]
fn opt_out_ungates_core_classify_realize_and_cq() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.disjoint_classes(vec![a.clone(), b.clone()]),
        df.class_assertion(a.clone(), i.clone()),
        df.class_assertion(b, i.clone()),
    ]);
    df.auto_declare(&mut ont);
    let mut reasoner = Reasoner::new(ReasonerConfig {
        reasoning: ReasoningConfig {
            throw_inconsistent_ontology_exception: false,
            ..Default::default()
        },
        ..Default::default()
    })?;
    reasoner.load_ontology(ont)?;
    assert!(!reasoner.is_consistent()?);
    let _ = reasoner.classify()?;
    let _ = reasoner.realize()?;

    let ontology_ref = df.onto_ref(df.build_ontology(vec![]));
    let conclusion = df.sub_class_of(df.class_ce(format!("{EX}X")), df.class_ce(format!("{EX}Y")));
    let mut stats = oxidowl::core::reasoner::ReasoningStatistics::default();
    let _ = reasoner.check_entailment(&conclusion, &ontology_ref, &mut stats)?;

    let query = ConjunctiveQuery {
        answer_variables: vec![QueryVariable::individual("x")],
        body_atoms: vec![QueryAtom::ClassAtom {
            variable: QueryVariable::individual("x"),
            class_expression: a,
        }],
        constraints: Default::default(),
        metadata: Default::default(),
    };
    let result = reasoner.answer_conjunctive_query(&query)?;
    assert!(result.complete, "opt-out CQ must answer normally");
    assert!(!reasoner.explain_inconsistency()?.is_empty());
    Ok(())
}
