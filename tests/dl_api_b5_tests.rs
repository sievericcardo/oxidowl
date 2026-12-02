//! B5 — OWL 2 DL query / API completeness (`docs/OWL2-DL-FIX-PLAN.md` §B5).
//!
//! One section per fix group owned by B5:
//!
//! 1. **F-32 / F-33** — an unsatisfiable class publishes `C ⊑ owl:Nothing`
//!    in the classification result *and* in the `classification -o` JSON,
//!    whose values are identifiers only (never Rust `Debug` renderings);
//! 2. **F-26** — `is_instance_of` / `get_instances` answer every class
//!    expression constructor: universal, has-self, max/exact cardinality,
//!    data-all/data-cardinality and complex complements are decided by the
//!    snapshot when it holds a counter-model and by a real instance tableau
//!    when it does not;
//! 3. **F-28** — `get_instances(direct)` is honoured;
//! 4. **F-29 / F-30** — `get_different_individuals` is no longer truncated at
//!    64 candidates (and reports truncation), `get_flattened_representative`
//!    is deterministic;
//! 5. **F-27** — the horned-owl adapter converts for real and fails loudly
//!    instead of returning an empty ontology.

#[path = "helpers/mod.rs"]
mod helpers;

use helpers::df::DF;
use oxidowl::adapter::HornedOwlAdapter;
use oxidowl::core::reasoner::Reasoner;
use oxidowl::ontology::*;
use oxidowl::parsers::{parse_file_auto, parse_functional};
use oxidowl::reasoning::ClassificationResult;
use oxidowl::{
    InferenceType, OWLReasoner, OWLReasonerConfiguration, ReasonerConfig, ReasonerFactory,
    StructuralReasoner, TableauOWLReasoner, TableauReasonerFactory,
};
use std::collections::BTreeSet;
use std::sync::Arc;

const EX: &str = "http://ex.org/";
const OWL_NOTHING: &str = "http://www.w3.org/2002/07/owl#Nothing";
const OWL_THING: &str = "http://www.w3.org/2002/07/owl#Thing";
const UNSAT_FIXTURE: &str = "tests/owl2_oracle/fixtures/unsat-class.ofn";
const GREENHOUSE_FIXTURE: &str = "ontologies-test/greenhouse.ofn";

fn onto_ref(o: Ontology) -> OntologyRef {
    Arc::new(std::sync::RwLock::new(o))
}

fn class_iri(iri: &str) -> ClassExpression {
    ClassExpression::Class(Class::new(IRI::new(iri)))
}

fn named(individual_iri: &str) -> Individual {
    Individual::Named(NamedIndividual {
        iri: IRI::new(individual_iri),
    })
}

fn iris_of(instances: &[Individual]) -> Vec<String> {
    let mut iris: Vec<String> = instances
        .iter()
        .filter_map(|i| i.iri().map(|iri| iri.to_string()))
        .collect();
    iris.sort();
    iris.dedup();
    iris
}

/// Sorted `content_key` set of an ontology — the identity used to compare two
/// conversions of the same source (axiom ids are process-global, so raw
/// `Axiom` equality would always differ).
fn content_keys(ontology: &Ontology) -> Vec<String> {
    let mut keys: Vec<String> = ontology.axioms().iter().map(Axiom::content_key).collect();
    keys.sort();
    keys.dedup();
    keys
}

// ════════════════════════════════════════════════════════════════════════════
// F-32 — unsatisfiable class flagged with owl:Nothing
// ════════════════════════════════════════════════════════════════════════════

/// The oracle-measured defect: `Good` is unsatisfiable but the classification
/// published `Good → [Bad]` with no `owl:Nothing`, so neither the JSON nor
/// `is_subsumed(Good, owl:Nothing)` could tell the class was bottom.
///
/// Locks in the *exact* expected set of `unsat-class.ofn` (HermiT == Konclude):
/// `Bad → []`, `Good → [owl:Nothing]` (+ its named super `Bad`), `Thing → []`.
#[test]
fn unsatisfiable_class_is_flagged_with_owl_nothing() -> Result<(), Box<dyn std::error::Error>> {
    let onto = parse_file_auto(UNSAT_FIXTURE)?;
    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    reasoner.load_ontology(onto)?;

    let result: ClassificationResult = reasoner.classify()?;

    let good = class_iri("http://example.org/oracle/Good");
    let bad = class_iri("http://example.org/oracle/Bad");
    let thing = class_iri(OWL_THING);
    let nothing = class_iri(OWL_NOTHING);

    // Exact key set of the taxonomy.
    let mut keys: Vec<String> = result
        .hierarchy
        .keys()
        .filter_map(|c| match c {
            ClassExpression::Class(cls) => Some(cls.iri.to_string()),
            other => Some(format!("<{other}>")),
        })
        .collect();
    keys.sort();
    assert_eq!(
        keys,
        vec![
            "http://example.org/oracle/Bad".to_string(),
            "http://example.org/oracle/Good".to_string(),
            OWL_THING.to_string(),
        ],
        "the taxonomy of unsat-class.ofn must hold exactly Bad, Good and owl:Thing"
    );

    // `Good`'s *named* super-class set: Bad + owl:Thing + the bottom edge.
    let good_named_supers: BTreeSet<String> = result
        .hierarchy
        .get(&good)
        .expect("Good must be a taxonomy key")
        .iter()
        .filter_map(|s| match s {
            ClassExpression::Class(cls) => Some(cls.iri.to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(
        good_named_supers,
        BTreeSet::from([
            "http://example.org/oracle/Bad".to_string(),
            OWL_THING.to_string(),
            OWL_NOTHING.to_string(),
        ]),
        "Good must publish owl:Nothing (plus its told super Bad and owl:Thing)"
    );

    // The unsatisfiable set derives from that very edge.
    assert!(
        result.unsat.contains(&good),
        "result.unsat must contain Good"
    );
    assert!(
        !result.unsat.contains(&bad),
        "result.unsat must not contain Bad"
    );

    // The readers of the edge answer correctly too.
    assert!(
        reasoner.is_subsumed_by(&good, &nothing)?,
        "Good ⊑ owl:Nothing must be answerable from the classification"
    );
    assert!(
        !reasoner.is_subsumed_by(&bad, &nothing)?,
        "Bad ⊑ owl:Nothing must stay false"
    );
    assert!(
        !reasoner.is_class_satisfiable(&good)?,
        "Good must be unsatisfiable"
    );
    assert!(
        reasoner.is_class_satisfiable(&bad)?,
        "Bad must stay satisfiable"
    );

    // owl:Thing is never bottom, and the ontology itself stays consistent.
    assert!(!result.unsat.contains(&thing));
    assert!(
        reasoner.is_consistent()?,
        "the fixture ontology is consistent"
    );
    Ok(())
}

/// F-33: the `classification -o` file is an *identifier* contract — no Rust
/// `Debug` struct rendering may ever reach it (the measured leak was
/// `ObjectComplementOf(Class(Class { iri: IRI { value: "…" } }))`).
#[test]
fn classification_json_contains_no_debug_rendering() -> Result<(), Box<dyn std::error::Error>> {
    let onto = parse_file_auto(UNSAT_FIXTURE)?;
    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    reasoner.load_ontology(onto)?;
    let result = reasoner.classify()?;

    let path = std::env::temp_dir().join("oxidowl_b5_unsat_classification.json");
    result.save_to_file(&path)?;
    let json = std::fs::read_to_string(&path)?;
    std::fs::remove_file(&path).ok();

    for forbidden in [
        "IRI {",
        "Class {",
        "iri: ",
        "ObjectComplementOf(",
        "Class(",
        "Debug",
    ] {
        assert!(
            !json.contains(forbidden),
            "the classification JSON must never contain {forbidden:?}:\n{json}"
        );
    }

    // Wire contract intact: an object of IRI keys → string arrays, and the
    // unsatisfiable class still carries the bottom marker.
    let parsed: serde_json::Value = serde_json::from_str(&json)?;
    let good = parsed
        .get("http://example.org/oracle/Good")
        .and_then(serde_json::Value::as_array)
        .expect("Good must be a key of the classification JSON");
    let good_values: Vec<&str> = good.iter().filter_map(serde_json::Value::as_str).collect();
    assert!(
        good_values.contains(&OWL_NOTHING),
        "Good must list owl:Nothing, got {good_values:?}"
    );
    for (key, value) in parsed.as_object().expect("top level is an object") {
        assert!(
            !key.contains(' '),
            "classification keys must be IRIs, got {key:?}"
        );
        let values = value.as_array().expect("values are string arrays");
        for entry in values {
            let entry = entry.as_str().expect("entries are strings");
            assert!(
                entry.starts_with("http") || entry.starts_with('<'),
                "values must be IRIs or stable `<…>` structural keys, got {entry:?}"
            );
        }
    }
    Ok(())
}

/// Non-regression on the second oracle fixture: `greenhouse.ofn` keeps its
/// 29-class taxonomy (the B2-owned `HealthState ⊑ Plant` *value* gap is a
/// different fix and must not be confused with F-32/F-33).
#[test]
fn greenhouse_classification_does_not_regress() -> Result<(), Box<dyn std::error::Error>> {
    let onto = parse_file_auto(GREENHOUSE_FIXTURE)?;
    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    reasoner.load_ontology(onto)?;
    let result = reasoner.classify()?;

    assert_eq!(
        result.hierarchy.len(),
        29,
        "greenhouse.ofn must keep its 29 taxonomy keys"
    );
    assert!(
        !result
            .hierarchy
            .keys()
            .any(|c| matches!(c, ClassExpression::Class(cls)
            if cls.iri.as_str() == OWL_NOTHING)),
        "owl:Nothing is never a taxonomy key"
    );

    let path = std::env::temp_dir().join("oxidowl_b5_greenhouse_classification.json");
    result.save_to_file(&path)?;
    let json = std::fs::read_to_string(&path)?;
    std::fs::remove_file(&path).ok();
    for forbidden in ["IRI {", "Class {", "iri: ", "ObjectComplementOf("] {
        assert!(
            !json.contains(forbidden),
            "greenhouse classification JSON must not contain {forbidden:?}"
        );
    }
    Ok(())
}

// ════════════════════════════════════════════════════════════════════════════
// F-26 — is_instance_of for every constructor
// ════════════════════════════════════════════════════════════════════════════

/// Assert that `individual ∈ class` answers `expected` through *both* public
/// surfaces (`is_instance_of` and `get_instances`) — the two are pinned
/// together by `instance_query_phase_a_tests`.
fn assert_membership(
    reasoner: &mut Reasoner,
    class: &ClassExpression,
    individual: &Individual,
    expected: bool,
    what: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let direct = reasoner.is_instance_of(individual, class)?;
    assert_eq!(
        direct, expected,
        "is_instance_of must answer {expected} for {what}"
    );

    let instances = reasoner.get_instances(class, false)?;
    let in_list = instances
        .iter()
        .any(|i| i.iri().map(|iri| iri.to_string()) == individual.iri().map(|i| i.to_string()));
    assert_eq!(
        in_list, expected,
        "get_instances must agree with is_instance_of for {what}"
    );
    Ok(())
}

/// `ObjectAllValuesFrom`: an entailed universal restriction answers `true`
/// (snapshot cannot prove a positive, so the instance tableau must), a
/// refuted one answers `false` from the counter-model.
#[test]
fn is_instance_of_covers_object_all_values_from() -> Result<(), Box<dyn std::error::Error>> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let i = df.named(format!("{EX}i"));
    let j = df.named(format!("{EX}j"));
    let k = df.named(format!("{EX}k"));
    let m = df.named(format!("{EX}m"));
    let p = df.obj_prop(format!("{EX}p"));

    let onto = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.all_values_from(p.clone(), b.clone())),
        df.class_assertion(a.clone(), i.clone()),
        df.object_property_assertion(p.clone(), i.clone(), j.clone()),
        df.class_assertion(b.clone(), j),
        // Negative control: k is deliberately *not* an A (an A-instance must
        // satisfy `∀p.B`, which would contradict the disjoint C successor);
        // its only p-successor is a C and B ⊓ C is empty, so `k ∉ ∀p.B` in
        // every model.
        df.object_property_assertion(p.clone(), k.clone(), m.clone()),
        df.class_assertion(c.clone(), m),
        df.disjoint_classes(vec![b.clone(), c]),
    ]);
    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    reasoner.load_ontology(onto)?;

    let forall = df.all_values_from(p, b);
    assert_membership(&mut reasoner, &forall, &i, true, "i ∈ ∀p.B")?;
    assert_membership(&mut reasoner, &forall, &k, false, "k ∉ ∀p.B")?;
    Ok(())
}

/// `ObjectHasSelf`: a forced self-loop answers `true`, an individual whose
/// role successors are provably *other* individuals answers `false`.
#[test]
fn is_instance_of_covers_object_has_self() -> Result<(), Box<dyn std::error::Error>> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let i = df.named(format!("{EX}i"));
    let k = df.named(format!("{EX}k"));
    let m = df.named(format!("{EX}m"));
    let p = df.obj_prop(format!("{EX}p"));

    let onto = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.has_self(p.clone())),
        df.class_assertion(a, i.clone()),
        df.object_property_assertion(p.clone(), i.clone(), i.clone()),
        // Negative control: k's only p-successor is a *different* individual.
        df.object_property_assertion(p.clone(), k.clone(), m.clone()),
        df.different_individuals(vec![k.clone(), m]),
    ]);
    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    reasoner.load_ontology(onto)?;

    let has_self = df.has_self(p);
    assert_membership(&mut reasoner, &has_self, &i, true, "i ∈ HasSelf(p)")?;
    assert_membership(&mut reasoner, &has_self, &k, false, "k ∉ HasSelf(p)")?;
    Ok(())
}

/// `ObjectMaxCardinality` / `ObjectExactCardinality`: a positive answer is
/// proven by the instance tableau, a counter-model (more fillers than
/// allowed) answers `false` straight from the snapshot.
#[test]
fn is_instance_of_covers_object_max_and_exact_cardinality() -> Result<(), Box<dyn std::error::Error>>
{
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let i = df.named(format!("{EX}i"));
    let k = df.named(format!("{EX}k"));
    let m = df.named(format!("{EX}m"));
    let x = df.named(format!("{EX}x"));
    let b1 = df.named(format!("{EX}b1"));
    let b2 = df.named(format!("{EX}b2"));
    let p = df.obj_prop(format!("{EX}p"));

    let onto = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.max_cardinality(1, p.clone(), b.clone())),
        df.sub_class_of(a.clone(), df.exact_cardinality(1, p.clone(), b.clone())),
        // Positive: the ≤1 / =1 constraint comes from A itself.
        df.class_assertion(a.clone(), k.clone()),
        df.object_property_assertion(p.clone(), k.clone(), m.clone()),
        df.class_assertion(b.clone(), m),
        // Negative control: x is *not* an A, so the constraints do not bind it;
        // two distinct B successors refute both `≤1 p.B` and `=1 p.B`.
        df.object_property_assertion(p.clone(), x.clone(), b1.clone()),
        df.object_property_assertion(p, x.clone(), b2.clone()),
        df.class_assertion(b.clone(), b1.clone()),
        df.class_assertion(b.clone(), b2.clone()),
        df.different_individuals(vec![b1, b2]),
        // keeps `i` in the signature but out of every restriction above
        df.class_assertion(df.class_ce(format!("{EX}Unrelated")), i),
    ]);
    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    reasoner.load_ontology(onto)?;

    let max1 = df.max_cardinality(1, df.obj_prop(format!("{EX}p")), b.clone());
    assert_membership(&mut reasoner, &max1, &k, true, "k ∈ ≤1 p.B")?;
    assert_membership(&mut reasoner, &max1, &x, false, "x ∉ ≤1 p.B")?;

    let exact1 = df.exact_cardinality(1, df.obj_prop(format!("{EX}p")), b);
    assert_membership(&mut reasoner, &exact1, &k, true, "k ∈ =1 p.B")?;
    assert_membership(&mut reasoner, &exact1, &x, false, "x ∉ =1 p.B")?;
    Ok(())
}

/// `DataAllValuesFrom` + the data cardinality family — the data-side twins of
/// the object restrictions (over `data_edges` and `literal_satisfies_data_range`).
#[test]
fn is_instance_of_covers_data_all_and_cardinality() -> Result<(), Box<dyn std::error::Error>> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let i = df.named(format!("{EX}i"));
    let k = df.named(format!("{EX}k"));
    let x = df.named(format!("{EX}x"));
    let dp = df.data_prop(format!("{EX}age"));
    let string_range = df.data_range_dt("http://www.w3.org/2001/XMLSchema#string");

    let onto = df.build_ontology(vec![
        df.sub_class_of(
            a.clone(),
            df.data_all_values_from(dp.clone(), string_range.clone()),
        ),
        df.sub_class_of(
            a.clone(),
            ClassExpression::DataMaxCardinality {
                property: dp.clone(),
                cardinality: 1,
                filler: string_range.clone(),
            },
        ),
        df.sub_class_of(
            a.clone(),
            ClassExpression::DataMinCardinality {
                property: dp.clone(),
                cardinality: 1,
                filler: string_range.clone(),
            },
        ),
        // Positive: every value is a string (and the ≤1 / ≥1 bounds come from A).
        df.class_assertion(a, i.clone()),
        df.data_property_assertion(
            dp.clone(),
            i.clone(),
            df.typed_literal("hello", "http://www.w3.org/2001/XMLSchema#string"),
        ),
        // Negative control: k is deliberately *not* an A (an A-instance must
        // satisfy `∀age.string`, which would contradict k's integer value); its
        // single value is an integer, so `k ∉ ∀age.string` in every model.
        // x is not an A either and carries two string values: that refutes
        // `≤1 age.string` and satisfies `≥1 age.string`.
        df.data_property_assertion(
            dp.clone(),
            k.clone(),
            df.typed_literal("42", "http://www.w3.org/2001/XMLSchema#integer"),
        ),
        df.data_property_assertion(
            dp.clone(),
            x.clone(),
            df.typed_literal("one", "http://www.w3.org/2001/XMLSchema#string"),
        ),
        df.data_property_assertion(
            dp,
            x.clone(),
            df.typed_literal("two", "http://www.w3.org/2001/XMLSchema#string"),
        ),
    ]);
    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    reasoner.load_ontology(onto)?;

    let dp = df.data_prop(format!("{EX}age"));
    let forall = df.data_all_values_from(dp.clone(), string_range.clone());
    assert_membership(&mut reasoner, &forall, &i, true, "i ∈ ∀age.string")?;
    assert_membership(&mut reasoner, &forall, &k, false, "k ∉ ∀age.string")?;

    let max1 = ClassExpression::DataMaxCardinality {
        property: dp.clone(),
        cardinality: 1,
        filler: string_range.clone(),
    };
    assert_membership(&mut reasoner, &max1, &i, true, "i ∈ ≤1 age.string")?;
    assert_membership(&mut reasoner, &max1, &x, false, "x ∉ ≤1 age.string")?;

    let min1 = ClassExpression::DataMinCardinality {
        property: dp,
        cardinality: 1,
        filler: string_range,
    };
    assert_membership(&mut reasoner, &min1, &i, true, "i ∈ ≥1 age.string")?;
    // Negative: k's only value is an integer, so no model can give k a string
    // value — the counter-model answers `false` without the tableau.
    assert_membership(&mut reasoner, &min1, &k, false, "k ∉ ≥1 age.string")?;
    Ok(())
}

/// Complex complements: `DisjointClasses(B, C)` + `C(i)` entails `i ∈ ¬B`,
/// while `B(j)` refutes it.
#[test]
fn is_instance_of_covers_object_complement_of() -> Result<(), Box<dyn std::error::Error>> {
    let df = DF::new();
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let i = df.named(format!("{EX}i"));
    let j = df.named(format!("{EX}j"));

    let onto = df.build_ontology(vec![
        df.disjoint_classes(vec![b.clone(), c.clone()]),
        df.class_assertion(c.clone(), i.clone()),
        df.class_assertion(b.clone(), j.clone()),
    ]);
    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    reasoner.load_ontology(onto)?;

    let not_b = df.complement_of(b.clone());
    assert_membership(&mut reasoner, &not_b, &i, true, "i ∈ ¬B")?;
    assert_membership(&mut reasoner, &not_b, &j, false, "j ∉ ¬B")?;

    // The `A ⊑ ¬B` GCI variant (the shape the consistency tableau does not
    // unfold into a clash — see the OWL API parity residuals): membership of
    // the complement must still be *decided*, not left at the old `false`.
    let a = df.class_ce(format!("{EX}A"));
    let onto = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.complement_of(b.clone())),
        df.class_assertion(a, i.clone()),
    ]);
    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    reasoner.load_ontology(onto)?;
    assert_membership(&mut reasoner, &not_b, &i, true, "i ∈ ¬B via the A ⊑ ¬B GCI")?;
    Ok(())
}

/// Arbitrary nesting: the snapshot must propagate `None` through an
/// existential whose filler is itself undecidable, so the tableau decides
/// `∃r.(∀s.D)`.
#[test]
fn is_instance_of_covers_nested_complex_expressions() -> Result<(), Box<dyn std::error::Error>> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let d = df.class_ce(format!("{EX}D"));
    let e = df.class_ce(format!("{EX}E"));
    let r = df.obj_prop(format!("{EX}r"));
    let s = df.obj_prop(format!("{EX}s"));
    let i = df.named(format!("{EX}i"));
    let k = df.named(format!("{EX}k"));
    let w = df.named(format!("{EX}w"));
    let w2 = df.named(format!("{EX}w2"));
    let z = df.named(format!("{EX}z"));
    let z2 = df.named(format!("{EX}z2"));

    let nested = df.some_values_from(r.clone(), df.all_values_from(s.clone(), d.clone()));
    let onto = df.build_ontology(vec![
        df.sub_class_of(a.clone(), nested.clone()),
        df.class_assertion(a.clone(), i.clone()),
        df.object_property_assertion(r.clone(), i.clone(), w.clone()),
        df.object_property_assertion(s.clone(), w.clone(), z.clone()),
        df.class_assertion(d.clone(), z),
        // Negative control: k is deliberately *not* an A (the GCI only binds
        // A-instances); its r-successor's s-successor is an E and D ⊓ E is
        // empty, so the model without a further r-successor refutes
        // `k ∈ ∃r.(∀s.D)`.
        df.object_property_assertion(r, k.clone(), w2.clone()),
        df.object_property_assertion(s, w2, z2.clone()),
        df.class_assertion(e.clone(), z2),
        df.disjoint_classes(vec![d.clone(), e]),
    ]);
    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    reasoner.load_ontology(onto)?;

    assert_membership(&mut reasoner, &nested, &i, true, "i ∈ ∃r.(∀s.D)")?;
    assert_membership(&mut reasoner, &nested, &k, false, "k ∉ ∃r.(∀s.D)")?;
    Ok(())
}

// ════════════════════════════════════════════════════════════════════════════
// F-28 — get_instances(direct)
// ════════════════════════════════════════════════════════════════════════════

/// `direct = true` keeps only the individuals that are instances of no strict
/// subclass — the flag used to be accepted and ignored by `Reasoner::get_instances`.
#[test]
fn get_instances_direct_excludes_inferred_instances() -> Result<(), Box<dyn std::error::Error>> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let i = df.named(format!("{EX}i"));
    let j = df.named(format!("{EX}j"));
    let u = df.named(format!("{EX}u"));
    let v = df.named(format!("{EX}v"));
    let r = df.obj_prop(format!("{EX}r"));

    let onto = df.build_ontology(vec![
        df.sub_class_of(a.clone(), b.clone()),
        df.class_assertion(a.clone(), i.clone()),
        df.class_assertion(b.clone(), j.clone()),
        // u/v appear in the signature but carry no class type.
        df.object_property_assertion(r, u.clone(), v.clone()),
    ]);
    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    reasoner.load_ontology(onto)?;

    // Non-direct: the full (inferred) instance set.
    assert_eq!(
        iris_of(&reasoner.get_instances(&b, false)?),
        vec![format!("{EX}i"), format!("{EX}j")],
        "get_instances(B, direct=false) must include the inferred instance i"
    );

    // Direct: i belongs to the strict subclass A, so only j remains.
    assert_eq!(
        iris_of(&reasoner.get_instances(&b, true)?),
        vec![format!("{EX}j")],
        "get_instances(B, direct=true) must drop the instance of the strict subclass A"
    );
    assert_eq!(
        iris_of(&reasoner.get_instances(&a, true)?),
        vec![format!("{EX}i")],
        "i is a direct instance of A"
    );

    // owl:Thing: direct instances are exactly the untyped individuals.
    assert_eq!(
        iris_of(&reasoner.get_instances(&df.owl_thing(), false)?),
        vec![
            format!("{EX}i"),
            format!("{EX}j"),
            format!("{EX}u"),
            format!("{EX}v")
        ],
    );
    assert_eq!(
        iris_of(&reasoner.get_instances(&df.owl_thing(), true)?),
        vec![format!("{EX}u"), format!("{EX}v")],
        "direct instances of owl:Thing are the individuals with no other type"
    );
    Ok(())
}

// ════════════════════════════════════════════════════════════════════════════
// F-29 — get_different_individuals candidate bound
// ════════════════════════════════════════════════════════════════════════════

/// The disjoint-type scan used to `truncate` the candidate list at 64, so any
/// ABox larger than 64 individuals silently lost differences: the 65th
/// candidate (sorted last here) must still be considered.
///
/// The fixture keeps the *decision* count tiny on purpose — the 64 untyped
/// individuals share the single memoised `(A, owl:Thing)` pair, and only the
/// last candidate forces one fresh `A ⊓ B` tableau — so the test proves the
/// candidate bound is gone without paying for thousands of tableaux.
#[test]
fn different_individuals_is_not_truncated_at_64_candidates()
-> Result<(), Box<dyn std::error::Error>> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let query = df.named(format!("{EX}q"));
    let last = df.named(format!("{EX}z99"));
    let link = df.obj_prop(format!("{EX}link"));

    let mut axioms = vec![
        df.class_assertion(a.clone(), query.clone()),
        df.class_assertion(b.clone(), last.clone()),
        df.disjoint_classes(vec![a, b]),
    ];
    // 64 individuals with *no* class type, sorted before `z99` — they fill the
    // candidate list past the old 64-entry truncation.
    for idx in 0..64 {
        let untyped = df.named(format!("{EX}u{idx:02}"));
        axioms.push(df.object_property_assertion(link.clone(), untyped, query.clone()));
    }

    let onto = df.build_ontology(axioms);
    let reasoner = TableauOWLReasoner::new(onto_ref(onto), OWLReasonerConfiguration::default())?;

    let differences = reasoner.get_different_individuals(&query)?;
    assert!(
        differences.contains_entity(&last),
        "the candidate beyond the old 64-entry truncation must still be found \
         different (disjoint types A/B)"
    );
    assert!(
        !differences.contains_entity(&query),
        "an individual is never different from itself"
    );
    assert_eq!(
        reasoner.different_individuals_truncated(),
        0,
        "the memoised pair scan must stay inside the fresh-decision budget"
    );
    Ok(())
}

// ════════════════════════════════════════════════════════════════════════════
// F-30 — deterministic flattened representative
// ════════════════════════════════════════════════════════════════════════════

/// `get_flattened_representative` used to take `HashSet` iteration order, so
/// the same node could return different entities across runs. Build the node
/// freshly each time (each `HashSet` gets its own seed) and require one value.
#[test]
fn flattened_representative_is_deterministic() {
    let thing = class_iri(OWL_THING);
    let nothing = class_iri(OWL_NOTHING);
    let a = class_iri(&format!("{EX}A"));
    let b = class_iri(&format!("{EX}B"));

    let mut seen: Vec<ClassExpression> = Vec::new();
    for _ in 0..500 {
        let mut set = std::collections::HashSet::new();
        set.insert(thing.clone());
        set.insert(nothing.clone());
        set.insert(a.clone());
        set.insert(b.clone());
        seen.push(oxidowl::reasoner_api::Node::new(set).get_flattened_representative());
    }
    let distinct: BTreeSet<String> = seen
        .iter()
        .map(|c| match c {
            ClassExpression::Class(cls) => cls.iri.to_string(),
            other => format!("<{other}>"),
        })
        .collect();
    assert_eq!(
        distinct,
        BTreeSet::from([format!("{EX}A")]),
        "the representative must be the lexicographically smallest non-marker entity"
    );

    // A bottom node still prefers the non-marker member (pinned behaviour).
    let mut bottom = std::collections::HashSet::new();
    bottom.insert(nothing.clone());
    bottom.insert(a.clone());
    let node = oxidowl::reasoner_api::Node::new(bottom);
    assert_eq!(node.get_flattened_representative(), a);
}

// ════════════════════════════════════════════════════════════════════════════
// precompute_inferences consistency
// ════════════════════════════════════════════════════════════════════════════

/// The structural reasoner's default `precompute_inferences` returned `Ok(())`
/// while `is_precomputed` always answered `false` — a successful precompute
/// must be observable on every implementation.
#[test]
fn precompute_inferences_is_consistent_for_the_structural_reasoner()
-> Result<(), Box<dyn std::error::Error>> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let i = df.named(format!("{EX}i"));
    let onto = df.build_ontology(vec![
        df.sub_class_of(a.clone(), b.clone()),
        df.class_assertion(a, i),
    ]);
    let reasoner = StructuralReasoner::new(onto_ref(onto));

    assert!(!reasoner.is_precomputed(InferenceType::ClassHierarchy));
    reasoner.precompute_inferences(&[
        InferenceType::ClassHierarchy,
        InferenceType::ObjectPropertyHierarchy,
    ])?;
    assert!(reasoner.is_precomputed(InferenceType::ClassHierarchy));
    assert!(reasoner.is_precomputed(InferenceType::ObjectPropertyHierarchy));
    assert!(
        !reasoner.is_precomputed(InferenceType::SameIndividual),
        "a type that was not requested must not report as precomputed"
    );
    Ok(())
}

/// The tableau implementation must keep the same contract (regression guard
/// for the shared trait semantics).
#[test]
fn precompute_inferences_is_consistent_for_the_tableau_reasoner()
-> Result<(), Box<dyn std::error::Error>> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let i = df.named(format!("{EX}i"));
    let onto = df.build_ontology(vec![df.class_assertion(a, i)]);
    let reasoner = TableauReasonerFactory
        .create_reasoner(&onto_ref(onto), &OWLReasonerConfiguration::default())?;

    assert!(!reasoner.is_precomputed(InferenceType::ClassAssertions));
    reasoner.precompute_inferences(&[InferenceType::ClassAssertions])?;
    assert!(reasoner.is_precomputed(InferenceType::ClassAssertions));
    assert!(!reasoner.is_precomputed(InferenceType::DifferentIndividuals));
    Ok(())
}

// ════════════════════════════════════════════════════════════════════════════
// F-27 — horned-owl adapter
// ════════════════════════════════════════════════════════════════════════════

/// A non-trivial ontology (class/property/individual axioms, domain, chains
/// of restrictions, a SWRL rule) must convert to *exactly* the same axiom
/// `content_key` set as oxidowl's own parser produces from the same text.
#[test]
fn horned_adapter_converts_with_the_same_content_keys() -> Result<(), Box<dyn std::error::Error>> {
    let fs = r#"Prefix(:=<http://ex.org/>)
Prefix(xsd:=<http://www.w3.org/2001/XMLSchema#>)
Ontology(<http://ex.org/adapter>
  Declaration(Class(:Person))
  Declaration(Class(:Employee))
  Declaration(Class(:Manager))
  Declaration(ObjectProperty(:worksFor))
  Declaration(ObjectProperty(:manages))
  Declaration(DataProperty(:age))
  Declaration(NamedIndividual(:alice))
  Declaration(NamedIndividual(:bob))
  SubClassOf(:Employee :Person)
  EquivalentClasses(:Manager ObjectIntersectionOf(:Person :Employee))
  DisjointClasses(:Person :Robot)
  SubObjectPropertyOf(:manages :worksFor)
  ObjectPropertyDomain(:worksFor :Person)
  ObjectPropertyRange(:worksFor :Person)
  FunctionalObjectProperty(:manages)
  DataPropertyDomain(:age :Person)
  ClassAssertion(:Employee :alice)
  ClassAssertion(:Person :bob)
  ObjectPropertyAssertion(:worksFor :alice :bob)
  DataPropertyAssertion(:age :alice "30"^^xsd:integer)
  DifferentIndividuals(:alice :bob)
)"#;

    let reference = parse_functional(fs)?;
    assert!(
        !reference.axioms().is_empty(),
        "the fixture must be non-trivial"
    );

    let horned = horned_owl::io::ofn::reader::read::<
        horned_owl::model::RcStr,
        _,
        horned_owl::ontology::set::SetOntology<horned_owl::model::RcStr>,
        _,
    >(
        &mut fs.as_bytes(),
        horned_owl::io::ParserConfiguration::new(horned_owl::model::Build::new_rc()),
    )?;
    let mut adapter = HornedOwlAdapter::new();
    let converted = adapter
        .convert_basic_ontology::<horned_owl::model::RcStr, horned_owl::model::RcStr, _>(
            &horned.0,
        )?;

    assert_eq!(
        content_keys(&converted),
        content_keys(&reference),
        "the horned-owl conversion must preserve the axiom content exactly"
    );
    Ok(())
}

/// SWRL rules must survive the conversion (they used to be replaced by a
/// comment saying the infrastructure was "ready").
#[test]
fn horned_adapter_preserves_swrl_rules() -> Result<(), Box<dyn std::error::Error>> {
    let fs = r#"Prefix(:=<http://ex.org/>)
Ontology(<http://ex.org/swrl>
  Declaration(Class(:Employee))
  Declaration(Class(:Person))
  Declaration(ObjectProperty(:worksFor))
  SubClassOf(:Employee :Person)
  DLSafeRule(
    Body(ClassAtom(:Employee Variable(<http://ex.org/#x>)))
    Head(ClassAtom(:Person Variable(<http://ex.org/#x>)))
  )
)"#;

    let reference = parse_functional(fs)?;
    let reference_rules: Vec<String> = reference
        .axioms()
        .iter()
        .filter(|axiom| matches!(axiom, Axiom::Rule(_)))
        .map(Axiom::content_key)
        .collect();
    assert_eq!(
        reference_rules.len(),
        1,
        "the fixture must contain exactly one SWRL rule"
    );

    let horned = horned_owl::io::ofn::reader::read::<
        horned_owl::model::RcStr,
        _,
        horned_owl::ontology::set::SetOntology<horned_owl::model::RcStr>,
        _,
    >(
        &mut fs.as_bytes(),
        horned_owl::io::ParserConfiguration::new(horned_owl::model::Build::new_rc()),
    )?;
    let mut adapter = HornedOwlAdapter::new();
    let converted = adapter
        .convert_ontology_with_swrl::<horned_owl::model::RcStr, horned_owl::model::RcStr, _>(
            &horned.0,
        )?;

    let converted_rules: Vec<String> = converted
        .axioms()
        .iter()
        .filter(|axiom| matches!(axiom, Axiom::Rule(_)))
        .map(Axiom::content_key)
        .collect();
    assert_eq!(
        converted_rules, reference_rules,
        "the SWRL rule must survive the horned-owl round trip unchanged"
    );
    Ok(())
}

/// An axiom the oxidowl functional parser cannot represent must surface as an
/// error — never as a silently emptied ontology.
#[test]
fn horned_adapter_errors_loudly_on_unsupported_constructs() -> Result<(), Box<dyn std::error::Error>>
{
    // `SubAnnotationPropertyOf` has no arm in the functional parser (it is
    // skipped), so the 1:1 statement/axiom verification must fire.
    let fs = r#"Prefix(:=<http://ex.org/>)
Ontology(<http://ex.org/unsupported>
  Declaration(AnnotationProperty(:p))
  Declaration(AnnotationProperty(:q))
  SubAnnotationPropertyOf(:p :q)
)"#;

    let horned = horned_owl::io::ofn::reader::read::<
        horned_owl::model::RcStr,
        _,
        horned_owl::ontology::set::SetOntology<horned_owl::model::RcStr>,
        _,
    >(
        &mut fs.as_bytes(),
        horned_owl::io::ParserConfiguration::new(horned_owl::model::Build::new_rc()),
    )?;
    let mut adapter = HornedOwlAdapter::new();
    let outcome = adapter
        .convert_basic_ontology::<horned_owl::model::RcStr, horned_owl::model::RcStr, _>(&horned.0);

    let err = outcome.expect_err("an unsupported construct must not yield an ontology");
    assert!(
        err.to_string().contains("unsupported construct"),
        "the error must say what went wrong, got: {err}"
    );
    Ok(())
}

/// Malformed input must fail loudly at the file level too.
#[test]
fn from_file_with_horned_owl_rejects_malformed_input() {
    let dir = std::env::temp_dir();
    let path = dir.join("oxidowl_b5_malformed.ofn");
    std::fs::write(&path, "Ontology(<http://ex.org/broken> SubClassOf(:A").expect("write");

    let outcome = Ontology::from_file_with_horned_owl(&path);
    std::fs::remove_file(&path).ok();
    assert!(
        outcome.is_err(),
        "a malformed functional document must not produce an ontology"
    );
}

/// End-to-end file conversion: the OFN branch of `from_file_with_horned_owl`
/// must reproduce the same axioms as oxidowl's own parser on a real fixture.
#[test]
fn from_file_with_horned_owl_matches_the_direct_parse() -> Result<(), Box<dyn std::error::Error>> {
    let reference = parse_file_auto(GREENHOUSE_FIXTURE)?;
    let converted = Ontology::from_file_with_horned_owl(GREENHOUSE_FIXTURE)?;

    assert!(!reference.axioms().is_empty());
    assert_eq!(
        content_keys(&converted),
        content_keys(&reference),
        "the horned-owl file loader must preserve every axiom of {GREENHOUSE_FIXTURE}"
    );
    Ok(())
}
