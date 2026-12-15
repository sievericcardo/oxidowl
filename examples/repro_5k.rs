//! Standalone reproduction of the downstream Mjolnir `r2_gate` ~5 K-axiom /
//! ~10 K-assertion generated fixture, without depending on the mjolnir crate.
//!
//! It builds the exact same flat N-Triples text as `generated_fixture()` in
//! `mjolnir-reason/tests/r2_gate.rs`, parses it through `OntologyFormat::N3`
//! (the shim's OX-2 route), then runs the frozen shim call sequence:
//!
//!   Reasoner::new(config{ max_memory_mb=None, target_profile=RL })
//!   load_ontology -> classify -> realize -> materialize_abox
//!
//! Timing is printed per phase to stderr (flushed immediately) so a run that
//! is killed by a hard timeout still reveals which phase was burning the CPU.
//!
//!   cargo run --release --example repro_5k
//!   OXIDOWL_HYPER=1 cargo run --release --example repro_5k
//!
//! Optional env knobs:
//!   REPRO_PHASE=load|classify|realize|materialize  stop after that phase.

use std::time::Instant;

use oxidowl::config::{OWLProfile, ReasonerConfig, ReasoningConfig};
use oxidowl::ontology::OntologyFormat;
use oxidowl::{Reasoner, parse_str};

const RDFS_SUBCLASS_OF: &str = "http://www.w3.org/2000/01/rdf-schema#subClassOf";
const OWL_EQUIVALENT_CLASS: &str = "http://www.w3.org/2002/07/owl#equivalentClass";
const RDFS_DOMAIN: &str = "http://www.w3.org/2000/01/rdf-schema#domain";
const RDFS_RANGE: &str = "http://www.w3.org/2000/01/rdf-schema#range";
const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const OWL_SAME_AS: &str = "http://www.w3.org/2002/07/owl#sameAs";
const OWL_ON_PROPERTY: &str = "http://www.w3.org/2002/07/owl#onProperty";
const OWL_SOME_VALUES_FROM: &str = "http://www.w3.org/2002/07/owl#someValuesFrom";

fn generated_fixture() -> (String, usize, usize) {
    // REPRO_SCALE divides every dimension for a cheap A/B fixture; the
    // default 1 is the exact downstream shape.
    let scale: usize = std::env::var("REPRO_SCALE")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1)
        .max(1);
    let scaled = |n: usize| (n / scale).max(1);
    let chains = scaled(2000);
    let equivs = scaled(300);
    let domrange = scaled(100);
    let workers = scaled(400);
    let typed = scaled(8900);
    let pets = scaled(100);
    let sameas = scaled(500);

    let mut text = String::with_capacity(2_000_000);
    let onto = "http://mjolnir.test/gen/onto";
    let data = "http://mjolnir.test/gen/data";
    for i in 0..chains {
        text.push_str(&format!(
            "<{onto}/Dog{i}> <{RDFS_SUBCLASS_OF}> <{onto}/Mammal{i}> .\n"
        ));
        text.push_str(&format!(
            "<{onto}/Mammal{i}> <{RDFS_SUBCLASS_OF}> <{onto}/Animal> .\n"
        ));
    }
    for j in 0..equivs {
        text.push_str(&format!(
            "<{onto}/Happy{j}> <{OWL_EQUIVALENT_CLASS}> <{onto}/Glad{j}> .\n"
        ));
    }
    for k in 0..domrange {
        text.push_str(&format!(
            "<{onto}/hasPet{k}> <{RDFS_DOMAIN}> <{onto}/Person{k}> .\n"
        ));
        text.push_str(&format!(
            "<{onto}/hasPet{k}> <{RDFS_RANGE}> <{onto}/Animal> .\n"
        ));
    }
    for w in 0..workers {
        text.push_str(&format!(
            "<{onto}/Worker{w}> <{RDFS_SUBCLASS_OF}> <{onto}/Employee> .\n"
        ));
    }
    for i in 0..typed {
        text.push_str(&format!(
            "<{data}/x{i}> <{RDF_TYPE}> <{onto}/Dog{}> <http://mjolnir.test/gen/graph/abox> .\n",
            i % chains
        ));
    }
    for k in 0..pets {
        text.push_str(&format!(
            "<{data}/owner{k}> <{onto}/hasPet{k}> <{data}/pet{k}> <http://mjolnir.test/gen/graph/abox> .\n"
        ));
    }
    for m in 0..sameas {
        text.push_str(&format!(
            "<{data}/a{m}> <{OWL_SAME_AS}> <{data}/b{m}> <http://mjolnir.test/gen/graph/abox> .\n"
        ));
        text.push_str(&format!(
            "<{data}/a{m}> <{RDF_TYPE}> <{onto}/Cat{m}> <http://mjolnir.test/gen/graph/abox> .\n"
        ));
    }
    text.push_str(&format!(
        "<{onto}/PetOwner> <{RDFS_SUBCLASS_OF}> <{onto}/Restr> .\n\
         <{onto}/Restr> <{OWL_ON_PROPERTY}> <{onto}/hasPet0> .\n\
         <{onto}/Restr> <{OWL_SOME_VALUES_FROM}> <{onto}/Animal> .\n"
    ));
    text.push_str(&format!(
        "_:anon <{RDF_TYPE}> <{onto}/Dog0> <http://mjolnir.test/gen/graph/abox> .\n"
    ));

    let axioms = chains * 2 + equivs + domrange * 2 + workers + 4;
    let assertions = typed + pets + sameas * 2 + 1;
    (text, axioms, assertions)
}

fn timed<F, T>(label: &str, f: F) -> (T, std::time::Duration)
where
    F: FnOnce() -> T,
{
    let t = Instant::now();
    let out = f();
    let d = t.elapsed();
    eprintln!("PHASE {label}: {:?}", d);
    (out, d)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let stop = std::env::var("REPRO_PHASE").unwrap_or_default();
    let hyper = std::env::var("OXIDOWL_HYPER").unwrap_or_default();
    eprintln!("=== repro_5k start (OXIDOWL_HYPER={hyper:?}, stop={stop:?}) ===");

    let (text, axioms, assertions) = generated_fixture();
    eprintln!(
        "fixture: {axioms} axioms, {assertions} assertions, {} bytes",
        text.len()
    );

    let mut config = ReasonerConfig {
        reasoning: ReasoningConfig {
            max_memory_mb: None,
            target_profile: OWLProfile::RL,
            ..ReasoningConfig::default()
        },
        ..ReasonerConfig::default()
    };
    if let Ok(v) = std::env::var("REPRO_MAX_TYPE_CANDIDATES") {
        let n: usize = v.parse()?;
        config.performance.max_type_candidates = n;
        eprintln!("REPRO_MAX_TYPE_CANDIDATES={n}");
    }
    let (r, _) = timed("new", || Reasoner::new(config));
    let mut reasoner = r?;

    // The shim re-renders the N-Quads snapshot as flat triples, dropping the
    // (uninterpreted) graph term. Do the same here so the N3 parser sees
    // `<s> <p> <o> .` lines exactly as it does on the downstream path.
    let flat = text.replace(" <http://mjolnir.test/gen/graph/abox>", "");
    let (r, _) = timed("parse", || parse_str(&flat, OntologyFormat::N3));
    let ontology = r?;
    eprintln!(
        "parsed axioms={} individuals={}",
        ontology.axioms().len(),
        ontology.individuals().len()
    );
    let (r, _) = timed("load", || reasoner.load_ontology(ontology));
    r?;
    if stop == "load" {
        return Ok(());
    }

    let (r, _) = timed("classify", || reasoner.classify());
    let classification = r?;
    let edges: usize = classification
        .hierarchy
        .values()
        .map(std::collections::HashSet::len)
        .sum();
    let eqs: usize = classification
        .equivalents
        .values()
        .map(std::collections::HashSet::len)
        .sum();
    eprintln!("classify: hierarchy_edges={edges} equivalent_edges={eqs}");
    if stop == "classify" {
        return Ok(());
    }

    let (r, _) = timed("realize", || reasoner.realize());
    let realization = r?;
    let type_pairs: usize = realization
        .types
        .values()
        .map(std::collections::HashSet::len)
        .sum();
    eprintln!(
        "realize: individuals={} type_pairs={type_pairs}",
        realization.types.len()
    );
    if let Ok(path) = std::env::var("REPRO_DUMP_TYPES") {
        let mut rows: Vec<String> = realization
            .types
            .iter()
            .flat_map(|(ind, classes)| classes.iter().map(move |c| format!("{ind}|{c}")))
            .collect();
        rows.sort();
        std::fs::write(&path, rows.join("\n"))?;
        eprintln!("dumped {} type pairs to {path}", rows.len());
    }
    if stop == "realize" {
        return Ok(());
    }

    let (r, _) = timed("materialize", || reasoner.materialize_abox());
    let stats = r?;
    eprintln!(
        "materialize: facts_added={} duration_ms={}",
        stats.facts_added, stats.duration_ms
    );

    eprintln!("=== repro_5k done ===");
    Ok(())
}
