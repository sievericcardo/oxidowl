//! **M3 phase 4** — snapshot & query routing parity (`docs/HYPERTABLEAU.md`
//! §14.6 Phase 4, `wiki backend/oxidowl-hypertableau-design` §14.3/§14.4).
//!
//! The query layer must be engine-independent: `realization_snapshot` routes
//! through the same engine-selection predicate as the consistency run, and
//! every reader answers from the one published snapshot. This suite pins:
//!
//! 1. **Answer parity** — `get_instances` / `get_types` / `is_instance_of` /
//!    object+data property values / `get_object_property_instances` /
//!    `tableau_individual_components` produce *identical* answers under the
//!    traditional engine (parent process) and the hyper engine
//!    (`OXIDOWL_HYPER=1` child process — the env is process-global and the
//!    suite runs multi-threaded, so the switch must never happen in-process).
//! 2. **One tableau per reasoner** — a second query pass triggers no new
//!    engine run (`ReasoningStatistics::consistency_checks` stays at 1) and
//!    returns the same answers.
//! 3. **Inconsistent gating** (E17 contract) — identical on both engines:
//!    `get_instances`/`get_types` hard-`Err`, `is_instance_of` vacuous-true,
//!    property-value queries empty.
//!
//! `tableau_individual_components` maps individuals to *canonical node ids*,
//! which legitimately differ between engines (different node creation order);
//! the comparison normalises to the **partition** (which individuals share a
//! component), which is the semantic content.

use oxidowl::Result;
use oxidowl::config::ReasonerConfig;
use oxidowl::core::reasoner::Reasoner;
use oxidowl::ontology::{
    ClassExpression, DataPropertyExpression, Individual, ObjectPropertyExpression, Ontology,
    OntologyFormat,
};
use oxidowl::parsers::parse_str;
use std::collections::BTreeMap;
use std::process::Command;

const HDR: &str = "Prefix(:=<http://ex.org/>) \
                   Prefix(owl:=<http://www.w3.org/2002/07/owl#>) \
                   Prefix(xsd:=<http://www.w3.org/2001/XMLSchema#>) \
                   Ontology(<http://ex.org/queries>\n";

/// Marker: this process *is* the hyper child.
const CHILD: &str = "OXIDOWL_HYPER_QUERY_CHILD";

fn parse(body: &str) -> Ontology {
    parse_str(&format!("{HDR}{body}\n)"), OntologyFormat::Functional)
        .unwrap_or_else(|e| panic!("OFN parse failed for {body:?}: {e}"))
}

fn class(name: &str) -> ClassExpression {
    ClassExpression::Class(oxidowl::ontology::Class::new(oxidowl::ontology::IRI::new(
        &format!("http://ex.org/{name}"),
    )))
}

fn named(name: &str) -> Individual {
    Individual::named(oxidowl::ontology::IRI::new(&format!(
        "http://ex.org/{name}"
    )))
}

fn obj_prop(name: &str) -> ObjectPropertyExpression {
    ObjectPropertyExpression::ObjectProperty(oxidowl::ontology::ObjectProperty {
        iri: oxidowl::ontology::IRI::new(&format!("http://ex.org/{name}")),
    })
}

fn data_prop(name: &str) -> DataPropertyExpression {
    DataPropertyExpression::DataProperty(oxidowl::ontology::DataProperty {
        iri: oxidowl::ontology::IRI::new(&format!("http://ex.org/{name}")),
    })
}

/// A fixture with enough structure for every reader: subclass chain,
/// existential, sub-property closure (forward + inverse), sub-data-property,
/// nominals, data values and a `SameIndividual` merge.
fn query_fixture() -> Ontology {
    parse(
        "Declaration(Class(:Employee)) Declaration(Class(:Person)) Declaration(Class(:Dept)) \
         Declaration(Class(:Friend)) \
         Declaration(ObjectProperty(:managerOf)) Declaration(ObjectProperty(:knows)) \
         Declaration(ObjectProperty(:worksAt)) Declaration(DataProperty(:age)) \
         Declaration(DataProperty(:years)) Declaration(NamedIndividual(:alice)) \
         Declaration(NamedIndividual(:bob)) Declaration(NamedIndividual(:carol)) \
         SubClassOf(:Employee :Person) \
         SubClassOf(:Person ObjectSomeValuesFrom(:worksAt :Dept)) \
         SubObjectPropertyOf(:managerOf :knows) \
         SubDataPropertyOf(:age :years) \
         EquivalentClasses(:Friend ObjectOneOf(:bob)) \
         ClassAssertion(:Employee :alice) \
         ObjectPropertyAssertion(:managerOf :alice :bob) \
         ObjectPropertyAssertion(:worksAt :alice :carol) \
         DataPropertyAssertion(:age :alice \"42\"^^xsd:int) \
         SameIndividual(:bob :carol)",
    )
}

/// The sorted, engine-independent answer lines for every phase-4 reader.
fn query_lines(reasoner: &mut Reasoner) -> Vec<String> {
    let mut lines = Vec::new();

    let mut instances = reasoner
        .get_instances(&class("Person"), false)
        .expect("get_instances(Person)")
        .iter()
        .map(|i| i.to_string())
        .collect::<Vec<_>>();
    instances.sort();
    lines.push(format!("get_instances(Person,direct=false)={instances:?}"));

    let mut direct_instances = reasoner
        .get_instances(&class("Person"), true)
        .expect("get_instances(Person, direct)")
        .iter()
        .map(|i| i.to_string())
        .collect::<Vec<_>>();
    direct_instances.sort();
    lines.push(format!(
        "get_instances(Person,direct=true)={direct_instances:?}"
    ));

    let mut types = reasoner
        .get_types(&named("alice"), false)
        .expect("get_types(alice)")
        .iter()
        .map(|t| t.to_string())
        .collect::<Vec<_>>();
    types.sort();
    lines.push(format!("get_types(alice,direct=false)={types:?}"));

    let mut direct_types = reasoner
        .get_types(&named("alice"), true)
        .expect("get_types(alice, direct)")
        .iter()
        .map(|t| t.to_string())
        .collect::<Vec<_>>();
    direct_types.sort();
    lines.push(format!("get_types(alice,direct=true)={direct_types:?}"));

    lines.push(format!(
        "is_instance_of(alice,Person)={}",
        reasoner
            .is_instance_of(&named("alice"), &class("Person"))
            .expect("is_instance_of")
    ));
    lines.push(format!(
        "is_instance_of(bob,Friend)={}",
        reasoner
            .is_instance_of(&named("bob"), &class("Friend"))
            .expect("is_instance_of(bob, Friend)")
    ));

    // Derived property values: sub-property closure (forward + inverse).
    for (label, individual, property) in [
        ("get_object_property_values(alice,knows)", "alice", "knows"),
        (
            "get_object_property_values(bob,inverse(knows))",
            "bob",
            "inv:knows",
        ),
        (
            "get_object_property_values(alice,managerOf)",
            "alice",
            "managerOf",
        ),
    ] {
        let property = if property == "inv:knows" {
            ObjectPropertyExpression::InverseObjectProperty(oxidowl::ontology::ObjectProperty {
                iri: oxidowl::ontology::IRI::new("http://ex.org/knows"),
            })
        } else {
            obj_prop(property)
        };
        let mut values = reasoner
            .get_object_property_values(&named(individual), &property)
            .unwrap_or_else(|e| panic!("{label}: {e}"))
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>();
        values.sort();
        lines.push(format!("{label}={values:?}"));
    }

    let mut data_values = reasoner
        .get_data_property_values(&named("alice"), &data_prop("years"))
        .expect("get_data_property_values(alice, years)")
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    data_values.sort();
    lines.push(format!(
        "get_data_property_values(alice,years)={data_values:?}"
    ));

    let mut instances = reasoner
        .get_object_property_instances(&obj_prop("knows"))
        .expect("get_object_property_instances(knows)")
        .iter()
        .map(|(from, to)| format!("({from},{to})"))
        .collect::<Vec<_>>();
    instances.sort();
    lines.push(format!(
        "get_object_property_instances(knows)={instances:?}"
    ));

    // Merge map: compare the *partition* (node ids differ per engine).
    let ontology_ref = reasoner
        .get_ontology()
        .expect("the reasoner must have a loaded ontology")
        .clone();
    let components = reasoner
        .tableau_individual_components(&ontology_ref)
        .expect("tableau_individual_components");
    let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (individual, node) in components.unwrap_or_default() {
        groups.entry(node.to_string()).or_default().push(individual);
    }
    let mut partition: Vec<Vec<String>> = groups.into_values().collect();
    for group in &mut partition {
        group.sort();
    }
    partition.sort();
    lines.push(format!("individual_components={partition:?}"));

    lines
}

/// The E17 gating lines: identical on both engines.
fn gate_lines(reasoner: &mut Reasoner) -> Vec<String> {
    let mut lines = Vec::new();
    let instances = reasoner.get_instances(&class("Person"), false);
    lines.push(format!(
        "gate get_instances={}",
        match instances {
            Ok(_) => "Ok".to_string(),
            Err(error) => format!("Err({error})"),
        }
    ));
    let types = reasoner.get_types(&named("alice"), false);
    lines.push(format!(
        "gate get_types={}",
        match types {
            Ok(_) => "Ok".to_string(),
            Err(error) => format!("Err({error})"),
        }
    ));
    lines.push(format!(
        "gate is_instance_of={}",
        reasoner
            .is_instance_of(&named("alice"), &class("Person"))
            .unwrap_or(false)
    ));
    let values = reasoner.get_object_property_values(&named("alice"), &obj_prop("knows"));
    lines.push(format!(
        "gate property_values={}",
        match values {
            Ok(v) => format!("Ok({})", v.len()),
            Err(error) => format!("Err({error})"),
        }
    ));
    lines
}

fn run_child(test_name: &str) -> Result<Vec<String>> {
    let output = Command::new(std::env::current_exe()?)
        .env("OXIDOWL_HYPER", "1")
        .env(CHILD, "1")
        .arg(test_name)
        .arg("--exact")
        .arg("--nocapture")
        .output()?;
    assert!(
        output.status.success(),
        "hyper child failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(stdout
        .lines()
        .filter_map(|line| line.strip_prefix("QUERY|"))
        .map(str::to_string)
        .collect())
}

fn emit(lines: &[String]) {
    for line in lines {
        println!("QUERY|{line}");
    }
}

/// Phase 4: query answers identical under both engines + one-tableau invariant
/// + run-twice stability.
#[test]
fn query_answers_are_identical_under_both_engines() -> Result<()> {
    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    reasoner.load_ontology(query_fixture())?;

    // Warm the snapshot and record the answers (traditional = default).
    let first = query_lines(&mut reasoner);
    let stats = reasoner.get_statistics();
    assert_eq!(
        stats.consistency_checks, 1,
        "the first query pass must run exactly one consistency tableau"
    );

    // Second pass: no new engine run, identical answers.
    let second = query_lines(&mut reasoner);
    assert_eq!(
        first, second,
        "a second query pass must return the same answers"
    );
    let stats = reasoner.get_statistics();
    assert_eq!(
        stats.consistency_checks, 1,
        "queries must be answered from the one published snapshot (no second engine run)"
    );

    if std::env::var(CHILD).is_ok() {
        emit(&first);
        return Ok(());
    }

    // Hyper child: same queries under OXIDOWL_HYPER=1.
    let child_lines = run_child("query_answers_are_identical_under_both_engines")?;
    assert_eq!(
        first, child_lines,
        "hyper and traditional must answer every phase-4 query identically"
    );
    println!("QUERY_PARITY rows={} engine=both", first.len());
    Ok(())
}

/// Phase 4 gating: the E17 contract is engine-independent.
///
/// This test's purpose is engine equality plus the no-fabrication guarantee
/// (vacuous membership, no invented property values), so it pins the opt-out
/// explicitly: `throw_inconsistent_ontology_exception = false` makes both
/// engines answer ex falso. The throwing default is covered by
/// `inconsistent_ontology_gate_tests` instead.
#[test]
fn inconsistent_ontology_gating_is_identical_under_both_engines() -> Result<()> {
    let mut reasoner = Reasoner::new(ReasonerConfig {
        reasoning: oxidowl::config::ReasoningConfig {
            throw_inconsistent_ontology_exception: false,
            ..Default::default()
        },
        ..Default::default()
    })?;
    reasoner.load_ontology(parse(
        "Declaration(Class(:A)) Declaration(NamedIndividual(:a)) \
         SubClassOf(:A owl:Nothing) ClassAssertion(:A :a)",
    ))?;
    let lines = gate_lines(&mut reasoner);

    if std::env::var(CHILD).is_ok() {
        emit(&lines);
        return Ok(());
    }

    let child_lines = run_child("inconsistent_ontology_gating_is_identical_under_both_engines")?;
    assert_eq!(
        lines, child_lines,
        "the E17 query gate must behave identically on both engines"
    );
    // Opt-out contract: the gated readers answer as before, `is_instance_of`
    // stays vacuous and property values stay empty — identical on both engines.
    assert_eq!(
        lines[0], "gate get_instances=Ok",
        "opt-out get_instances must answer: {}",
        lines[0]
    );
    assert_eq!(
        lines[1], "gate get_types=Ok",
        "opt-out get_types must answer: {}",
        lines[1]
    );
    assert_eq!(
        lines[2], "gate is_instance_of=true",
        "is_instance_of stays vacuous on an inconsistent ontology"
    );
    assert_eq!(
        lines[3], "gate property_values=Ok(0)",
        "property values are empty on an inconsistent ontology"
    );
    Ok(())
}
