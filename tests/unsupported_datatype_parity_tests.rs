//! HermiT-parity handling of unknown / unsupported datatypes.
//!
//! HermiT `new Configuration()` is strict (`UnsupportedDatatypeException`),
//! while the OWLAPI `OWLReasonerFactory` configuration sets
//! `ignoreUnsupportedDatatypes = true` (warn + treat the datatype as
//! arbitrary). OxidOWL mirrors this with
//! `ReasoningConfig::ignore_unsupported_datatypes`: **false** for the core
//! reasoner / CLI, **true** for the `TableauReasonerFactory` path.
//!
//! Soundness invariant tested below: "ignore" means **abstain**, never
//! "member" and never "non-member". A positive membership is not asserted and
//! no clash is raised from an unknown range, so the ignore verdict equals the
//! verdict of the same ontology with the offending datatype use removed.

use oxidowl::Reasoner;
use oxidowl::config::ReasonerConfig;
use oxidowl::core::reasoner::datatype_validation::{
    DataRangeMembership, DatatypeValidator, RangeValue,
};
use oxidowl::core::reasoner::statistics::ReasoningStatistics;
use oxidowl::ontology::{
    ClassExpression, DataProperty, DataPropertyExpression, DataRange, FacetRestriction, IRI,
    Individual, Literal, NamedIndividual, OntologyFormat,
};
use oxidowl::parsers::parse_str;
use oxidowl::reasoner_api::{
    OWLReasoner, OWLReasonerConfiguration, TableauOWLReasoner, TableauReasonerFactory,
};

const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
const HDR: &str = "Prefix(:=<http://ex.org/>) \
                   Prefix(ex:=<http://ex.org/>) \
                   Prefix(owl:=<http://www.w3.org/2002/07/owl#>) \
                   Prefix(xsd:=<http://www.w3.org/2001/XMLSchema#>) \
                   Ontology(<http://ex.org/unsupported-datatype>\n";

fn ofn(body: &str) -> String {
    format!("{HDR}{body}\n)")
}

fn parse(body: &str) -> oxidowl::ontology::Ontology {
    parse_str(&ofn(body), OntologyFormat::Functional)
        .unwrap_or_else(|e| panic!("parse failed for {body:?}: {e}"))
}

fn typed(value: &str, datatype: &str) -> Literal {
    Literal::with_datatype(value.to_string(), IRI::new(datatype))
}

fn xsd(local: &str) -> IRI {
    IRI::new(&format!("{XSD}{local}"))
}

// ── strict (core default) ────────────────────────────────────────────────────

#[test]
fn strict_default_and_explicit_false_error_on_unknown_range() {
    for validator in [
        DatatypeValidator::new(),
        DatatypeValidator::with_datatype_policy(true, false),
    ] {
        let unknown = DataRange::Datatype(IRI::new("http://example.org/unknown#T"));
        let result =
            validator.literal_satisfies_data_range(&typed("x", &format!("{XSD}string")), &unknown);
        assert!(
            result.is_err(),
            "strict unknown range must error: {result:?}"
        );
        assert!(format!("{}", result.unwrap_err()).contains("Unknown datatype IRI"));
    }
}

#[test]
fn strict_default_and_explicit_false_error_on_unknown_literal_and_facet() {
    for validator in [
        DatatypeValidator::new(),
        DatatypeValidator::with_datatype_policy(true, false),
    ] {
        assert!(
            validator
                .validate_literal(&typed("x", "http://example.org/unknown#T"))
                .is_err(),
            "strict unknown literal datatype must error"
        );
        assert!(
            validator
                .validate_literal(&typed("x", &format!("{XSD}String")))
                .is_err(),
            "xsd:String (capital S) is outside the OWL 2 datatype map and must error strictly"
        );
        let range = DataRange::DatatypeRestriction {
            datatype: xsd("int"),
            restrictions: vec![FacetRestriction {
                facet: IRI::new("http://example.org/unknownFacet"),
                value: Literal::new("5".to_string()),
            }],
        };
        assert!(
            validator
                .literal_range_membership(&typed("5", &format!("{XSD}int")), &range)
                .is_err(),
            "strict unknown facet must error"
        );
    }
}

// ── ignore (factory default) ─────────────────────────────────────────────────

#[test]
fn ignore_unknown_range_and_facet_are_arbitrary_without_error() {
    let validator = DatatypeValidator::with_datatype_policy(true, true);
    assert!(validator.ignores_unsupported_datatypes());

    let unknown = DataRange::Datatype(IRI::new("http://example.org/unknown#T"));
    let literal = typed("x", &format!("{XSD}string"));
    assert_eq!(
        validator
            .literal_range_membership(&literal, &unknown)
            .expect("ignore mode must not error"),
        DataRangeMembership::Arbitrary,
        "ignore mode must not assert membership"
    );

    // One warning per distinct unsupported IRI: repeated calls are deduplicated
    // and the warning set is bounded (no log spam, no unbounded growth).
    for _ in 0..50 {
        assert_eq!(
            validator
                .literal_range_membership(&literal, &unknown)
                .expect("ignore mode must not error"),
            DataRangeMembership::Arbitrary
        );
    }
    assert_eq!(validator.warned_unsupported_count(), 1);

    // The generation path (used by consistency checks) represents "arbitrary"
    // with the pre-existing `RangeValue::Witness` and warns about the same IRI
    // only once.
    assert_eq!(
        validator.generate_literal_for_range(&unknown, 0),
        RangeValue::Witness
    );
    assert_eq!(validator.warned_unsupported_count(), 1);

    let facet_range = DataRange::DatatypeRestriction {
        datatype: xsd("int"),
        restrictions: vec![FacetRestriction {
            facet: IRI::new("http://example.org/unknownFacet"),
            value: Literal::new("5".to_string()),
        }],
    };
    assert_eq!(
        validator
            .literal_range_membership(&typed("5", &format!("{XSD}int")), &facet_range)
            .expect("ignore mode must not error"),
        DataRangeMembership::Arbitrary,
        "an unsupported constraining facet is arbitrary in ignore mode too"
    );
}

#[test]
fn ignore_unknown_literal_datatype_is_well_formed_without_error() {
    let validator = DatatypeValidator::with_datatype_policy(true, true);
    assert!(
        validator
            .validate_literal(&typed("x", &format!("{XSD}String")))
            .expect("ignore mode must not error"),
        "HermiT factory treats an arbitrary datatype as admitting the literal: no clash"
    );
    assert!(
        validator
            .validate_literal(&typed("x", "http://example.org/unknown#T"))
            .expect("ignore mode must not error")
    );
}

// ── defaults / wiring ────────────────────────────────────────────────────────

#[test]
fn core_default_is_strict_factory_default_is_ignore_and_reaches_the_validator() {
    assert!(
        !ReasonerConfig::default()
            .reasoning
            .ignore_unsupported_datatypes,
        "core / CLI default must match HermiT new Configuration() (strict)"
    );

    let onto = parse("Declaration(Class(:A)) ClassAssertion(:A :a)");
    let onto_ref = std::sync::Arc::new(std::sync::RwLock::new(onto));
    let factory = TableauReasonerFactory;
    let reasoner: TableauOWLReasoner = factory
        .create_tableau_reasoner(&onto_ref, &OWLReasonerConfiguration::default())
        .expect("factory reasoner");
    assert!(
        reasoner.ignores_unsupported_datatypes(),
        "OWLAPI factory path must default to ignore, matching HermiT's factory configuration"
    );
    assert!(
        reasoner.validator_ignores_unsupported_datatypes(),
        "the flag must reach the wrapped reasoner's concrete-domain validator"
    );
}

// ── end-to-end soundness invariants ──────────────────────────────────────────

/// The declared invariant: an ignored unknown range behaves exactly like no
/// such range — no spurious clash, no invented entailment.
#[test]
fn ignore_consistency_equals_same_ontology_without_unknown_datatype_use() {
    let with_unknown = parse(
        "Declaration(DataProperty(:P)) \
         Declaration(NamedIndividual(:a)) \
         DataPropertyRange(:P ex:UnknownDatatype) \
         DataPropertyAssertion(:P :a \"5\"^^xsd:int)",
    );
    let without_unknown = parse(
        "Declaration(DataProperty(:P)) \
         Declaration(NamedIndividual(:a))",
    );

    let mut config = ReasonerConfig::default();
    config.reasoning.ignore_unsupported_datatypes = true;
    let mut a = Reasoner::new(config.clone()).expect("reasoner");
    a.load_ontology(with_unknown).expect("load");
    let mut b = Reasoner::new(config).expect("reasoner");
    b.load_ontology(without_unknown).expect("load");

    assert!(a.ignore_unsupported_datatypes());
    assert_eq!(
        a.is_consistent().expect("ignore path must not error"),
        b.is_consistent().expect("control must not error"),
        "an ignored unknown range must not change the consistency verdict"
    );

    // No false entailment: an arbitrary range never proves ∃P.Unknown.
    let existential = ClassExpression::DataSomeValuesFrom {
        property: DataPropertyExpression::DataProperty(DataProperty {
            iri: IRI::new("http://ex.org/P"),
        }),
        filler: DataRange::Datatype(IRI::new("http://ex.org/UnknownDatatype")),
    };
    let individual = Individual::Named(NamedIndividual {
        iri: IRI::new("http://ex.org/a"),
    });
    assert!(
        !a.is_instance_of(&individual, &existential)
            .expect("ignore path must not error"),
        "an unknown range must never assert positive membership"
    );
}

#[test]
fn xsd_string_fixture_is_consistent_via_factory_but_strict_validator_errors() {
    let body = "\
        Declaration(DataProperty(:withName)) \
        Declaration(NamedIndividual(:a)) \
        DataPropertyRange(:withName xsd:String) \
        DataPropertyAssertion(:withName :a \"widget\"^^xsd:String)";

    // OWLAPI / factory path (ignore = true): no error, no invented verdict.
    let onto = parse(body);
    let onto_ref = std::sync::Arc::new(std::sync::RwLock::new(onto));
    let reasoner = TableauReasonerFactory
        .create_tableau_reasoner(&onto_ref, &OWLReasonerConfiguration::default())
        .expect("factory reasoner");
    assert!(
        reasoner
            .is_consistent()
            .expect("factory path must not error")
    );

    // Core / strict path: the same datatype use is a validation error.
    let strict = DatatypeValidator::new();
    let range = DataRange::Datatype(xsd("String"));
    assert!(
        strict
            .literal_satisfies_data_range(&typed("widget", &format!("{XSD}String")), &range)
            .is_err(),
        "strict core validator must reject xsd:String (capital S)"
    );
}

// ── strict is a hard error at the public reasoning surface ───────────────────

const XSD_STRING_ONTOLOGY: &str = "\
    Declaration(DataProperty(:P)) \
    Declaration(NamedIndividual(:a)) \
    DataPropertyRange(:P xsd:String) \
    DataPropertyAssertion(:P :a \"widget\"^^xsd:String)";

fn reasoner_with(ontology: oxidowl::ontology::Ontology, ignore: bool) -> Reasoner {
    let mut config = ReasonerConfig::default();
    config.reasoning.ignore_unsupported_datatypes = ignore;
    let mut reasoner = Reasoner::new(config).expect("reasoner");
    reasoner.load_ontology(ontology).expect("load");
    reasoner
}

#[test]
fn strict_public_tasks_error_and_ignore_tasks_succeed() {
    let onto = parse(XSD_STRING_ONTOLOGY);
    let onto_ref = std::sync::Arc::new(std::sync::RwLock::new(onto.clone()));

    let mut strict = reasoner_with(onto, false);
    let error = strict
        .is_consistent()
        .err()
        .expect("strict is_consistent must be a hard error");
    let message = format!("{error}");
    assert!(
        message.contains("String"),
        "error must name the IRI: {message}"
    );

    assert!(
        strict.classify().is_err(),
        "strict classification must be a hard error"
    );
    assert!(
        strict.realize().is_err(),
        "strict realisation must be a hard error"
    );

    // A known conclusion must not short-circuit the strict policy check.
    let conclusion = parse("Declaration(DataProperty(:P)) DataPropertyRange(:P xsd:string)");
    for axiom in conclusion.axioms() {
        let mut stats = ReasoningStatistics::new();
        let result = strict.check_entailment(axiom, &onto_ref, &mut stats);
        assert!(
            result.is_err(),
            "strict check_entailment must be a hard error"
        );
    }

    // The same tasks are fine in ignore mode.
    let mut ignore = reasoner_with(parse(XSD_STRING_ONTOLOGY), true);
    assert!(
        ignore
            .is_consistent()
            .expect("ignore consistency must be Ok")
    );
    assert!(
        ignore.classify().is_ok(),
        "ignore classification must be Ok"
    );
    assert!(ignore.realize().is_ok(), "ignore realisation must be Ok");
    for axiom in conclusion.axioms() {
        let mut stats = ReasoningStatistics::new();
        ignore
            .check_entailment(axiom, &onto_ref, &mut stats)
            .expect("ignore entailment must be Ok");
    }
}

#[test]
fn strict_errors_on_unknown_range_even_with_no_data_values() {
    // Policy is about the construct, not the data: a range on a property with
    // no assertions is still an unsupported datatype use.
    let onto = parse("Declaration(DataProperty(:P)) DataPropertyRange(:P xsd:String)");
    let strict = reasoner_with(onto.clone(), false);
    assert!(
        strict.is_consistent().is_err(),
        "an unknown range in a satisfiable position must still error in strict mode"
    );
    let ignore = reasoner_with(onto, true);
    assert!(ignore.is_consistent().expect("ignore must stay consistent"));
}

#[test]
fn strict_errors_on_abox_literal_with_unknown_datatype_under_known_range() {
    // The range is known; the asserted literal's datatype is not. The construct
    // is still unsupported, so strict must not degrade to an out-of-range
    // clash (a false inconsistency) and ignore must stay consistent.
    let onto = parse(
        "Declaration(DataProperty(:P)) \
         Declaration(NamedIndividual(:a)) \
         DataPropertyRange(:P xsd:string) \
         DataPropertyAssertion(:P :a \"widget\"^^xsd:String)",
    );
    let strict = reasoner_with(onto.clone(), false);
    let error = strict
        .is_consistent()
        .err()
        .expect("strict must reject the unknown ABox datatype");
    assert!(
        format!("{error}").contains("XMLSchema#String"),
        "error must name the literal's unknown datatype IRI: {error}"
    );
    let ignore = reasoner_with(onto, true);
    assert!(ignore.is_consistent().expect("ignore must stay consistent"));
}

#[test]
fn strict_does_not_error_for_known_datatype_with_supported_facet() {
    let onto = parse(
        "Declaration(DataProperty(:P)) \
         Declaration(NamedIndividual(:a)) \
         DataPropertyRange(:P DatatypeRestriction(xsd:int xsd:minInclusive \"0\"^^xsd:int)) \
         DataPropertyAssertion(:P :a \"5\"^^xsd:int)",
    );
    let reasoner = reasoner_with(onto, false);
    assert!(
        reasoner
            .is_consistent()
            .expect("known range/facet must not error"),
        "strict must not over-propagate errors for supported datatypes/facets"
    );
}

#[test]
fn hyper_still_declines_unknown_range_instead_of_hard_error() {
    use oxidowl::core::tableau::hyper::{HyperResult, HyperTableauEngine};
    let onto = parse(
        "Declaration(DataProperty(:P)) \
         DataPropertyRange(:P ex:UnknownDatatype) \
         DataPropertyAssertion(:P :a \"5\"^^xsd:int)",
    );
    match HyperTableauEngine::check_consistency(&onto) {
        Ok(HyperResult::Unknown(reason)) => assert!(
            reason.to_lowercase().contains("unknown"),
            "decline reason must name the unknown range: {reason}"
        ),
        other => panic!("hyper must decline (not error), got {other:?}"),
    }
}
