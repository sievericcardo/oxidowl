//! Performance + correctness regression guard for the downstream Mjolnir
//! `r2_gate` ~5 K-axiom / ~10 K-assertion generated fixture.
//!
//! Before the `ToldTypeIndex` fix (HEAD 9bed7742) `realize()` on this fixture
//! did not finish in 40 minutes: every (individual, domain/range type-candidate)
//! pair re-walked the named-superclass BFS, re-scanned the whole axiom set and
//! rebuilt the QL role-inclusion closures. After the fix the whole pipeline is
//! ~5 s in `--release` and realize is ~0.5 s.
//!
//! Run in release (the intended mode for a wall-clock budget):
//!
//!   cargo test --release --test perf_5k_fixture_regression -- --ignored --nocapture
//!
//! The test is `#[ignore]`d so `cargo test` (debug) does not enforce a release
//! wall-clock budget on developer machines; correctness assertions are
//! independent of the timing gate and run whenever the test is executed.

use std::time::Instant;

use oxidowl::config::{OWLProfile, ReasonerConfig, ReasoningConfig};
use oxidowl::ontology::OntologyFormat;
use oxidowl::{Reasoner, parse_str};

const RDFS: &str = "http://www.w3.org/2000/01/rdf-schema#";
const OWL: &str = "http://www.w3.org/2002/07/owl#";
const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";

fn generated_fixture() -> String {
    const CHAINS: usize = 2000;
    const EQUIVS: usize = 300;
    const DOMRANGE: usize = 100;
    const WORKERS: usize = 400;
    const TYPED: usize = 8900;
    const PETS: usize = 100;
    const SAMEAS: usize = 500;
    let sub = format!("{RDFS}subClassOf");
    let equivalent = format!("{OWL}equivalentClass");
    let domain = format!("{RDFS}domain");
    let range = format!("{RDFS}range");
    let same_as = format!("{OWL}sameAs");
    let on_property = format!("{OWL}onProperty");
    let some_values = format!("{OWL}someValuesFrom");

    let mut text = String::with_capacity(2_000_000);
    let onto = "http://mjolnir.test/gen/onto";
    let data = "http://mjolnir.test/gen/data";
    for i in 0..CHAINS {
        text.push_str(&format!("<{onto}/Dog{i}> <{sub}> <{onto}/Mammal{i}> .\n"));
        text.push_str(&format!("<{onto}/Mammal{i}> <{sub}> <{onto}/Animal> .\n"));
    }
    for j in 0..EQUIVS {
        text.push_str(&format!(
            "<{onto}/Happy{j}> <{equivalent}> <{onto}/Glad{j}> .\n"
        ));
    }
    for k in 0..DOMRANGE {
        text.push_str(&format!(
            "<{onto}/hasPet{k}> <{domain}> <{onto}/Person{k}> .\n"
        ));
        text.push_str(&format!("<{onto}/hasPet{k}> <{range}> <{onto}/Animal> .\n"));
    }
    for w in 0..WORKERS {
        text.push_str(&format!("<{onto}/Worker{w}> <{sub}> <{onto}/Employee> .\n"));
    }
    for i in 0..TYPED {
        text.push_str(&format!(
            "<{data}/x{i}> <{RDF_TYPE}> <{onto}/Dog{}> .\n",
            i % CHAINS
        ));
    }
    for k in 0..PETS {
        text.push_str(&format!(
            "<{data}/owner{k}> <{onto}/hasPet{k}> <{data}/pet{k}> .\n"
        ));
    }
    for m in 0..SAMEAS {
        text.push_str(&format!("<{data}/a{m}> <{same_as}> <{data}/b{m}> .\n"));
        text.push_str(&format!("<{data}/a{m}> <{RDF_TYPE}> <{onto}/Cat{m}> .\n"));
    }
    text.push_str(&format!(
        "<{onto}/PetOwner> <{sub}> <{onto}/Restr> .\n\
         <{onto}/Restr> <{on_property}> <{onto}/hasPet0> .\n\
         <{onto}/Restr> <{some_values}> <{onto}/Animal> .\n"
    ));
    text.push_str(&format!("_:anon <{RDF_TYPE}> <{onto}/Dog0> .\n"));
    text
}

struct Outcome {
    classify: std::time::Duration,
    realize: std::time::Duration,
    edges: usize,
    equivalents: usize,
    type_pairs: usize,
    facts_added: usize,
    e3_animal: bool,
    e4_person: bool,
    e5_animal: bool,
    e6_told: bool,
}

#[ignore = "release-only wall-clock budget: cargo test --release --test perf_5k_fixture_regression -- --ignored"]
#[test]
fn generated_5k_fixture_realizes_within_budget_with_full_entailments() {
    // Run the pipeline on a worker so the *test* fails after 60 s even when
    // the unfixed engine never returns from `realize()` (otherwise the guard
    // would hang instead of going red).
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let text = generated_fixture();
        let config = ReasonerConfig {
            reasoning: ReasoningConfig {
                max_memory_mb: None,
                target_profile: OWLProfile::RL,
                ..ReasoningConfig::default()
            },
            ..ReasonerConfig::default()
        };
        let mut reasoner = Reasoner::new(config).expect("reasoner");
        let ontology = parse_str(&text, OntologyFormat::N3).expect("parse");
        reasoner.load_ontology(ontology).expect("load");

        let started = Instant::now();
        let classification = reasoner.classify().expect("classify");
        let classify = started.elapsed();
        let realize_started = Instant::now();
        let realization = reasoner.realize().expect("realize");
        let realize = realize_started.elapsed();
        let materialization = reasoner.materialize_abox().expect("materialize");

        let edges = classification
            .hierarchy
            .values()
            .map(std::collections::HashSet::len)
            .sum();
        let equivalents = classification
            .equivalents
            .values()
            .map(std::collections::HashSet::len)
            .sum();
        let type_pairs = realization
            .types
            .values()
            .map(std::collections::HashSet::len)
            .sum();

        let has = |ind: &str, cls: &str| {
            let individual = oxidowl::ontology::Individual::named(oxidowl::ontology::IRI::new(ind));
            let class = oxidowl::ontology::ClassExpression::Class(oxidowl::ontology::Class::new(
                oxidowl::ontology::IRI::new(cls),
            ));
            realization
                .types
                .get(&individual)
                .is_some_and(|types| types.contains(&class))
        };
        let onto = "http://mjolnir.test/gen/onto";
        let data = "http://mjolnir.test/gen/data";
        let _ = tx.send(Outcome {
            classify,
            realize,
            edges,
            equivalents,
            type_pairs,
            facts_added: materialization.facts_added,
            e3_animal: has(&format!("{data}/x43"), &format!("{onto}/Animal")),
            e4_person: has(&format!("{data}/owner12"), &format!("{onto}/Person12")),
            e5_animal: has(&format!("{data}/pet12"), &format!("{onto}/Animal")),
            e6_told: has(&format!("{data}/a77"), &format!("{onto}/Cat77")),
        });
    });

    let outcome = rx
        .recv_timeout(std::time::Duration::from_secs(60))
        .expect("classify+realize+materialize exceeded the 60 s budget");
    eprintln!(
        "classify={:?} realize={:?}",
        outcome.classify, outcome.realize
    );
    assert!(
        outcome.realize < std::time::Duration::from_secs(60),
        "realize exceeded the 60 s budget: {:?}",
        outcome.realize
    );
    assert_eq!(outcome.edges, 7601, "hierarchy edges");
    assert_eq!(outcome.equivalents, 1200, "equivalent edges");
    assert_eq!(
        outcome.type_pairs, 27403,
        "realisation type pairs (4.0.0-correct set)"
    );
    assert_eq!(outcome.facts_added, 28003, "materialised ABox facts");

    // The 4.0.0-correct derivations 2.1.1 missed must still be present.
    assert!(outcome.e3_animal, "E-3");
    assert!(outcome.e4_person, "E-4 (indexed domain head)");
    assert!(outcome.e5_animal, "E-5 (indexed range head)");
    assert!(outcome.e6_told, "E-6 told side");
    // E-6's propagation to `b77` is applied by the consumer's sameAs path on
    // the final entailment set (not by `realize()`), so it is checked there,
    // not here.
}
