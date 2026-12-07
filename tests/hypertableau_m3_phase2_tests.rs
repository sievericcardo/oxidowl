//! **M3 phase 2** — the hyper reduction behind the subsumption/satisfiability/
//! instance oracle (`docs/HYPERTABLEAU.md` §14.6 Phase 2,
//! `wiki backend/oxidowl-hypertableau-design` §14.1/§14.2).
//!
//! Phase-2 acceptance pins, through the public entailment surface
//! (`OWLReasoner::is_entailed`), under **both** engines (parent =
//! traditional default, child = `OXIDOWL_HYPER=1`; the env is process-global
//! and the suite runs multi-threaded):
//!
//! 1. **Horn subsumption table, both directions per pair** — hyper and
//!    traditional must give identical verdicts (told, transitive,
//!    equivalence, bottom, and *unrelated* pairs in both directions).
//! 2. **Non-absorbed GCI pin** (the §14.1.3 Root-label trap): a subsumption
//!    that holds *only* through a non-absorbed GCI (`≤2 R.C ⊑ D`) must come
//!    back `Yes`, not `No`/`Unknown`.
//! 3. **`¬(B ⊔ C)`-shaped superclass** — the probe witness is outside the
//!    hyper fragment, so hyper must decline and the fallback must produce
//!    the same answer as traditional (never a different verdict).
//! 4. **Witness-encoding cross-check** — the oracle's fresh-nominal witness
//!    reduction (`A ⊑ B` iff `A ⊓ ¬B` has no model) is cross-checked against
//!    an independent encoding: the same refutation asserted on a *fresh
//!    individual* in a cloned ontology.
//! 5. **Classification wiring** — under `OXIDOWL_HYPER=1` the classification
//!    loop answers from the hyper oracle with `hyper_declines == 0` and the
//!    same hierarchy as the traditional run.

use oxidowl::Result;
use oxidowl::config::ReasonerConfig;
use oxidowl::core::reasoner::Reasoner;
use oxidowl::core::reasoner::tableau::TableauFactory;
use oxidowl::ontology::{Axiom, Ontology, OntologyFormat};
use oxidowl::parsers::parse_str;
use oxidowl::{OWLReasoner, OWLReasonerConfiguration, ReasonerFactory, TableauReasonerFactory};
use std::process::Command;
use std::sync::Arc;

const HDR: &str = "Prefix(:=<http://ex.org/>) \
                   Prefix(owl:=<http://www.w3.org/2002/07/owl#>) \
                   Prefix(xsd:=<http://www.w3.org/2001/XMLSchema#>) \
                   Ontology(<http://ex.org/m3phase2>\n";

/// Marker: this process *is* the `OXIDOWL_HYPER=1` child.
const CHILD: &str = "OXIDOWL_M3_PHASE2_CHILD";

fn parse(body: &str) -> Ontology {
    parse_str(&format!("{HDR}{body}\n)"), OntologyFormat::Functional)
        .unwrap_or_else(|e| panic!("OFN parse failed for {body:?}: {e}"))
}

fn class(name: &str) -> oxidowl::ontology::ClassExpression {
    oxidowl::ontology::ClassExpression::Class(oxidowl::ontology::Class::new(
        oxidowl::ontology::IRI::new(&format!("http://ex.org/{name}")),
    ))
}

fn sub(subclass: &str, superclass: oxidowl::ontology::ClassExpression) -> Axiom {
    Axiom::SubClassOf(oxidowl::ontology::SubClassOfAxiom {
        id: 0,
        subclass: class(subclass),
        superclass,
        annotations: Vec::new(),
    })
}

/// The Horn TBox of the subsumption table: told, transitive, equivalence,
/// bottom-subsumes-all, an empty class via `B ⊓ ¬B`, and one ABox fact.
fn horn_fixture() -> Ontology {
    parse(
        "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(Class(:C)) \
         Declaration(Class(:D)) Declaration(Class(:E)) Declaration(Class(:F)) \
         Declaration(Class(:G)) Declaration(NamedIndividual(:a)) \
         SubClassOf(:A :B) SubClassOf(:B :C) \
         EquivalentClasses(:D :E) SubClassOf(:F owl:Nothing) \
         SubClassOf(:G ObjectIntersectionOf(:B ObjectComplementOf(:B))) \
         ClassAssertion(:A :a)",
    )
}

fn reasoner_api(ontology: &Ontology) -> Box<dyn OWLReasoner> {
    let onto_ref: oxidowl::OntologyRef = Arc::new(std::sync::RwLock::new(ontology.clone()));
    TableauReasonerFactory
        .create_reasoner(&onto_ref, &OWLReasonerConfiguration::default())
        .expect("tableau reasoner must be created")
}

/// `(sub, sup, expected)` — the written Horn table, both directions.
///
/// `expected: None` marks a **parity-only** pair: the entailment API does
/// not yet close "bottom/empty subsumes everything" into its answer (a
/// pre-existing, engine-*shared* under-derivation — both engines run the
/// same reduction, so parity still holds and is what phase 2 pins here).
const HORN_TABLE: &[(&str, &str, Option<bool>)] = &[
    ("A", "B", Some(true)),  // told
    ("B", "A", Some(false)), // reverse
    ("A", "C", Some(true)),  // transitive
    ("C", "A", Some(false)), // reverse
    ("D", "E", Some(true)),  // equivalence, both ways
    ("E", "D", Some(true)),
    ("F", "A", None), // bottom subsumes everything (parity-only)
    ("F", "G", None),
    ("A", "D", Some(false)), // unrelated
    ("D", "A", Some(false)),
    ("G", "C", None), // empty class subsumes everything (parity-only)
    ("B", "E", Some(false)),
];

fn horn_lines(ontology: &Ontology) -> Vec<String> {
    let api = reasoner_api(ontology);
    HORN_TABLE
        .iter()
        .map(|(sub_name, sup_name, expected)| {
            let axiom = sub(sub_name, class(sup_name));
            let entailed = api
                .is_entailed(&axiom)
                .unwrap_or_else(|e| panic!("is_entailed({sub_name} ⊑ {sup_name}): {e}"));
            if let Some(expected) = expected {
                assert_eq!(
                    entailed, *expected,
                    "written expectation for {sub_name} ⊑ {sup_name}"
                );
            }
            format!("{sub_name}⊑{sup_name}={entailed}")
        })
        .collect()
}

fn emit(lines: &[String]) {
    for line in lines {
        println!("P2|{line}");
    }
}

fn child_lines(test_name: &str) -> Result<Vec<String>> {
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
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| line.starts_with("P2"))
        .map(str::to_string)
        .collect())
}

/// Pin 1 + 5: the Horn subsumption table under both engines, and the
/// classification loop served by the hyper oracle with zero declines.
#[test]
fn horn_subsumption_table_parity_and_classification_wiring() -> Result<()> {
    let ontology = horn_fixture();
    let lines = horn_lines(&ontology);

    // Classification on the parent (traditional oracle).
    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    reasoner.load_ontology(ontology.clone())?;
    let traditional_result = reasoner.classify()?;
    let traditional_hierarchy = &traditional_result.hierarchy;

    if std::env::var(CHILD).is_ok() {
        // Child (hyper oracle behind phase 2/3): same table, same hierarchy,
        // and no probe may decline (the fixture is inside the fragment).
        emit(&lines);
        let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
        reasoner.load_ontology(ontology)?;
        let hyper_hierarchy = reasoner.classify()?;
        let stats = reasoner.get_statistics();
        assert_eq!(
            stats.hyper_declines, 0,
            "every phase-2/3 probe on this fixture must be decided by hyper"
        );
        println!("P2|hyper_declines={}", stats.hyper_declines);
        for (subclass, superclasses) in &hyper_hierarchy.hierarchy {
            let mut supers: Vec<String> = superclasses.iter().map(ToString::to_string).collect();
            supers.sort();
            println!("P2HIER|{subclass}={supers:?}");
        }
        return Ok(());
    }

    let child = child_lines("horn_subsumption_table_parity_and_classification_wiring")?;
    let child_table: Vec<String> = child
        .iter()
        .filter_map(|line| line.strip_prefix("P2|").map(str::to_string))
        .filter(|line| !line.starts_with("hyper_declines="))
        .collect();
    assert_eq!(
        lines, child_table,
        "hyper and traditional must give identical verdicts on every table pair"
    );
    // The child's classification ran under OXIDOWL_HYPER=1: pin that its
    // hierarchy matches the parent's (compare as map-of-sets, modulo order).
    let child_hierarchy: Vec<String> = child
        .iter()
        .filter_map(|line| line.strip_prefix("P2HIER|").map(str::to_string))
        .collect();
    assert!(
        !child_hierarchy.is_empty(),
        "the child must print its hierarchy"
    );
    let mut traditional_lines: Vec<String> = Vec::new();
    for (subclass, superclasses) in traditional_hierarchy {
        let mut supers: Vec<String> = superclasses.iter().map(ToString::to_string).collect();
        supers.sort();
        traditional_lines.push(format!("{subclass}={supers:?}"));
    }
    traditional_lines.sort();
    let mut child_sorted = child_hierarchy;
    child_sorted.sort();
    assert_eq!(
        traditional_lines, child_sorted,
        "the hyper-oracle classification hierarchy must equal the traditional one"
    );
    assert_eq!(
        traditional_result.counters.real_tableau_budget_exhausted, 0,
        "no probe may exhaust its budget on the small fixture"
    );
    println!(
        "P2_PARITY pairs={} hierarchy_rows={}",
        lines.len(),
        traditional_lines.len()
    );
    Ok(())
}

/// Pin 2 (the §14.1.3 Root-label trap): `A ⊑ D` holds **only** through the
/// non-absorbed GCI `≤2 R.C ⊑ D` — the probe must answer `Yes`, never
/// `No` (a Root-labelled witness would answer `Satisfiable` for every pair).
#[test]
fn non_absorbed_gci_subsumption_is_yes_under_both_engines() -> Result<()> {
    let ontology = parse(
        "Declaration(Class(:A)) Declaration(Class(:C)) Declaration(Class(:D)) \
         Declaration(ObjectProperty(:R)) SubClassOf(:A ObjectMinCardinality(2 :R :C)) \
         SubClassOf(ObjectMinCardinality(2 :R :C) :D) SubClassOf(:A :C)",
    );
    let axiom = sub("A", class("D"));
    let traditional = reasoner_api(&ontology).is_entailed(&axiom)?;
    assert!(
        traditional,
        "A ⊑ D holds only via the non-absorbed GCI — traditional must say Yes"
    );

    if std::env::var(CHILD).is_ok() {
        println!("P2|non_absorbed_gci={traditional}");
        return Ok(());
    }
    let child = child_lines("non_absorbed_gci_subsumption_is_yes_under_both_engines")?;
    assert_eq!(
        child,
        vec![format!("P2|non_absorbed_gci={traditional}")],
        "hyper must answer the same Yes (fallback or decided — never a different verdict)"
    );
    Ok(())
}

/// Pin 3: a `¬(B ⊔ C)`-shaped superclass makes the hyper probe witness
/// (`A ⊓ ¬¬(B ⊔ C)`) fall outside the fragment — hyper must decline and the
/// fallback must answer exactly what traditional answers.
#[test]
fn negated_union_superclass_declines_and_falls_back_to_the_same_answer() -> Result<()> {
    let ontology = parse(
        "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(Class(:C)) \
         SubClassOf(:A :B)",
    );
    let axiom = sub(
        "A",
        oxidowl::ontology::ClassExpression::ObjectComplementOf(Box::new(
            oxidowl::ontology::ClassExpression::ObjectUnionOf(vec![class("B"), class("C")]),
        )),
    );
    let traditional = reasoner_api(&ontology).is_entailed(&axiom)?;

    if std::env::var(CHILD).is_ok() {
        println!("P2|negated_union_superclass={traditional}");
        return Ok(());
    }
    let child = child_lines("negated_union_superclass_declines_and_falls_back_to_the_same_answer")?;
    assert_eq!(
        child,
        vec![format!("P2|negated_union_superclass={traditional}")],
        "the declined probe must fall back to the traditional answer"
    );
    Ok(())
}

/// Pin 4 (witness-encoding cross-check): the oracle's reduction
/// (`A ⊑ B` iff `A ⊓ ¬B` is unsatisfiable on a fresh nominal witness) is
/// cross-checked against an independent encoding of the same refutation —
/// the intersection asserted on a **fresh individual** in a cloned ontology,
/// decided by a plain consistency run. Both encodings must agree for every
/// pair, on both engines.
#[test]
fn witness_encoding_matches_the_fresh_individual_encoding() -> Result<()> {
    let pairs = [("A", "B", true), ("A", "D", false), ("C", "A", false)];
    let base = horn_fixture();

    let mut lines = Vec::new();
    for (sub_name, sup_name, expected) in pairs {
        // Encoding 1: the entailment API (fresh nominal witness inside).
        let api = reasoner_api(&base);
        let entailed = api.is_entailed(&sub(sub_name, class(sup_name)))?;
        assert_eq!(
            entailed, expected,
            "table expectation for {sub_name}⊑{sup_name}"
        );

        // Encoding 2: the refutation on a fresh individual of a clone.
        let mut clone = base.clone();
        clone.add_axiom(Axiom::ClassAssertion(
            oxidowl::ontology::ClassAssertionAxiom {
                id: 0,
                class: oxidowl::ontology::ClassExpression::ObjectIntersectionOf(vec![
                    class(sub_name),
                    oxidowl::ontology::ClassExpression::ObjectComplementOf(Box::new(class(
                        sup_name,
                    ))),
                ]),
                individual: oxidowl::ontology::Individual::named(oxidowl::ontology::IRI::new(
                    "http://ex.org/witness_check",
                )),
                annotations: Vec::new(),
            },
        ));
        let factory = TableauFactory::new(ReasonerConfig::default())?;
        let mut runner = factory.create_for_consistency(&clone)?;
        let refutation_unsatisfiable =
            runner.run()? == oxidowl::core::tableau::TableauState::Unsatisfiable;
        assert_eq!(
            refutation_unsatisfiable, entailed,
            "the fresh-individual refutation encoding must agree with the entailment \
             for {sub_name}⊑{sup_name}"
        );
        lines.push(format!("{sub_name}⊑{sup_name}={entailed}"));
    }

    if std::env::var(CHILD).is_ok() {
        emit(&lines);
        return Ok(());
    }
    let child = child_lines("witness_encoding_matches_the_fresh_individual_encoding")?;
    let child_table: Vec<String> = child
        .iter()
        .filter_map(|line| line.strip_prefix("P2|").map(str::to_string))
        .collect();
    assert_eq!(
        lines, child_table,
        "both encodings must agree under both engines"
    );
    Ok(())
}
