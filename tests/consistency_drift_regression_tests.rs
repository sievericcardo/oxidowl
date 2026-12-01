//! HermiT consistency-drift regression tests.
//!
//! Reported drift: `Reasoner::is_consistent()` answered `true` for clearly
//! inconsistent ABoxes when the reasoner was configured with
//! `TableauAlgorithm::Hypertableau` (the experimental adapter seeds only bare
//! concept names, so it can neither expand AND/OR/SOME rules nor see an ABox),
//! and the traditional tableau never enforced `FunctionalDataProperty`.
//!
//! Groups:
//! 1. Algorithm parity — `Hypertableau` and `Traditional` give the *same*
//!    consistency answer for ABox-inconsistent ontologies.
//! 2. `FunctionalDataProperty` value clashes: distinct literals →
//!    inconsistent; equal literals → consistent; sub-data-property variant;
//!    same-datatype numeric value-space equality (`"05"` = `"5"`); and the
//!    `EquivalentDataProperties` (RBox `data_inclusions`) variant.
//! 3. Object `FunctionalObjectProperty` / `InverseFunctionalObjectProperty`
//!    merging, with and without `DifferentIndividuals` (open world: without
//!    the inequality the two successors may denote the same individual).
//! 4. The reported case — one shared individual carrying a functional data
//!    property with two different `hasValue`-style literals, plus the
//!    inverse-functional object-property variant.
//! 5. File-level comma-separator regression — a `.ofn` document whose
//!    assertions use `,` must parse into the *declared* IRIs (no trailing
//!    commas), so the functional-data clash is no longer masked.

mod helpers;

use helpers::df::DF;
use oxidowl::{
    Result,
    config::{ReasonerConfig, ReasoningConfig, TableauAlgorithm},
    core::{
        reasoner::{Reasoner, TableauFactory},
        tableau::TableauState,
    },
    ontology::Ontology,
    parsers::parse_file_auto,
};
use std::time::Duration;

const EX: &str = "http://ex.org/";

fn config_for(algorithm: TableauAlgorithm) -> ReasonerConfig {
    ReasonerConfig {
        reasoning: ReasoningConfig {
            tableau_algorithm: algorithm,
            timeout: Some(Duration::from_millis(10_000)),
            ..Default::default()
        },
        ..Default::default()
    }
}

/// `is_consistent()` for `onto` under one algorithm setting (fresh reasoner).
///
/// `TableauAlgorithm` is inert for engine selection (the `OXIDOWL_HYPER`
/// predicate is the only switch), so the `Traditional` branch builds the
/// traditional consistency tableau directly and stays env-independent; the
/// `Hypertableau` branch runs through the default engine path.
fn consistent_under(onto: &Ontology, algorithm: TableauAlgorithm) -> Result<bool> {
    if algorithm == TableauAlgorithm::Traditional {
        let factory = TableauFactory::new(config_for(algorithm))?;
        let mut tableau = factory.tableau_builder().build_for_consistency(onto)?;
        return match tableau.run()? {
            TableauState::Satisfiable => Ok(true),
            TableauState::Unsatisfiable => Ok(false),
            TableauState::Unknown => Err(oxidowl::Error::reasoning(
                "traditional tableau returned unknown",
            )),
        };
    }
    let mut reasoner = Reasoner::new(config_for(algorithm))?;
    reasoner.load_ontology(onto.clone())?;
    reasoner.is_consistent()
}

/// Assert the expected consistency answer under **both** configured algorithms.
fn assert_consistency_both(onto: &Ontology, expected: bool, what: &str) -> Result<()> {
    for algorithm in [
        TableauAlgorithm::Traditional,
        TableauAlgorithm::Hypertableau,
    ] {
        let actual = consistent_under(onto, algorithm)?;
        assert_eq!(
            actual, expected,
            "{what}: expected is_consistent() = {expected} with {algorithm:?}, got {actual}"
        );
    }
    Ok(())
}

// ──────────────────────────────────────────────────────────────────────────────
// 1. Algorithm parity
// ──────────────────────────────────────────────────────────────────────────────

/// `A` and `B` disjoint, one individual asserted in both: the ABox itself is
/// inconsistent. Both configured algorithms must answer `false`.
#[test]
fn algorithm_parity_on_disjoint_class_abox_inconsistency() -> Result<()> {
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

    assert_consistency_both(&ont, false, "disjoint-class ABox clash")
}

/// Regression: the hypertableau adapter never seeded individuals or
/// assertions, so it reported a *consistent* ABox. Both algorithms must now
/// agree that the ontology below is inconsistent.
#[test]
fn algorithm_parity_on_functional_data_abox_inconsistency() -> Result<()> {
    let df = DF::new();
    let p = df.data_prop(format!("{EX}hasValue"));
    let a = df.named(format!("{EX}entry1"));
    let mut ont = df.build_ontology(vec![
        df.functional_data_property(p.clone()),
        df.data_property_assertion(p.clone(), a.clone(), df.literal("x")),
        df.data_property_assertion(p, a, df.literal("y")),
    ]);
    df.auto_declare(&mut ont);

    assert_consistency_both(&ont, false, "FunctionalDataProperty ABox clash")
}

// ──────────────────────────────────────────────────────────────────────────────
// 2. Functional data properties
// ──────────────────────────────────────────────────────────────────────────────

/// `FunctionalDataProperty(P)`, `P(a,"x")`, `P(a,"y")` with distinct literal
/// values → inconsistent (functionality forces `"x" = "y"`).
#[test]
fn functional_data_property_distinct_literals_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let p = df.data_prop(format!("{EX}hasValue"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.functional_data_property(p.clone()),
        df.data_property_assertion(p.clone(), a.clone(), df.literal("x")),
        df.data_property_assertion(p, a, df.literal("y")),
    ]);
    df.auto_declare(&mut ont);

    assert_consistency_both(
        &ont,
        false,
        "two distinct literals on a functional data property",
    )
}

/// The same value asserted twice is *not* a violation: value-equal literals
/// denote one data value, so the ontology stays consistent.
#[test]
fn functional_data_property_repeated_value_is_consistent() -> Result<()> {
    let df = DF::new();
    let p = df.data_prop(format!("{EX}hasValue"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.functional_data_property(p.clone()),
        df.data_property_assertion(p.clone(), a.clone(), df.literal("x")),
        // Identical `(individual, property, value)` assertion: must not mint a
        // second data successor (and must not clash).
        df.data_property_assertion(p, a, df.literal("x")),
    ]);
    df.auto_declare(&mut ont);

    assert_consistency_both(
        &ont,
        true,
        "repeated identical value on a functional data property",
    )
}

/// Value-space equality, not lexical identity: `"5"^^xsd:int` and
/// `"5"^^xsd:integer` denote the same numeric value, so they must not clash.
#[test]
fn functional_data_property_value_equal_literals_are_consistent() -> Result<()> {
    let df = DF::new();
    let p = df.data_prop(format!("{EX}count"));
    let a = df.named(format!("{EX}a"));
    let xsd_int = "http://www.w3.org/2001/XMLSchema#int";
    let xsd_integer = "http://www.w3.org/2001/XMLSchema#integer";
    let mut ont = df.build_ontology(vec![
        df.functional_data_property(p.clone()),
        df.data_property_assertion(p.clone(), a.clone(), df.typed_literal("5", xsd_int)),
        df.data_property_assertion(p, a, df.typed_literal("5", xsd_integer)),
    ]);
    df.auto_declare(&mut ont);

    assert_consistency_both(
        &ont,
        true,
        "value-equal numeric literals across compatible datatypes",
    )
}

/// Sub-data-property: `Q ⊑ P` with `P` functional makes `Q` functional too —
/// two distinct `Q` values on one individual clash through the materialised
/// `P` edges.
#[test]
fn functional_data_property_enforced_through_sub_data_property() -> Result<()> {
    let df = DF::new();
    let p = df.data_prop(format!("{EX}hasValue"));
    let q = df.data_prop(format!("{EX}localValue"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.functional_data_property(p.clone()),
        df.sub_data_property_of(q.clone(), p),
        df.data_property_assertion(q.clone(), a.clone(), df.literal("x")),
        df.data_property_assertion(q, a, df.literal("y")),
    ]);
    df.auto_declare(&mut ont);

    assert_consistency_both(
        &ont,
        false,
        "two distinct sub-property values under a functional super-property",
    )
}

/// Same-datatype numeric *value* space: `"05"^^xsd:int` and `"5"^^xsd:int`
/// denote one value, so a functional data property must not clash on them.
#[test]
fn functional_data_property_same_datatype_numeric_values_are_equal() -> Result<()> {
    let df = DF::new();
    let p = df.data_prop(format!("{EX}count"));
    let a = df.named(format!("{EX}a"));
    let xsd_int = "http://www.w3.org/2001/XMLSchema#int";
    let mut ont = df.build_ontology(vec![
        df.functional_data_property(p.clone()),
        df.data_property_assertion(p.clone(), a.clone(), df.typed_literal("05", xsd_int)),
        df.data_property_assertion(p, a, df.typed_literal("5", xsd_int)),
    ]);
    df.auto_declare(&mut ont);

    assert_consistency_both(
        &ont,
        true,
        "\"05\"^^xsd:int vs \"5\"^^xsd:int on a functional data property",
    )
}

/// Distinct same-datatype numeric values still clash: `"5"` vs `"6"`.
#[test]
fn functional_data_property_distinct_numeric_values_are_inconsistent() -> Result<()> {
    let df = DF::new();
    let p = df.data_prop(format!("{EX}count"));
    let a = df.named(format!("{EX}a"));
    let xsd_int = "http://www.w3.org/2001/XMLSchema#int";
    let mut ont = df.build_ontology(vec![
        df.functional_data_property(p.clone()),
        df.data_property_assertion(p.clone(), a.clone(), df.typed_literal("5", xsd_int)),
        df.data_property_assertion(p, a, df.typed_literal("6", xsd_int)),
    ]);
    df.auto_declare(&mut ont);

    assert_consistency_both(&ont, false, "\"5\" vs \"6\" on a functional data property")
}

/// R2: `EquivalentDataProperties(P,Q)` must feed `RBoxCache::data_inclusions`
/// bidirectionally, so `Q`-asserted values count under functional `P` —
/// two distinct `Q` values on one individual clash through `P`.
#[test]
fn equivalent_data_properties_enforce_functional_data_property() -> Result<()> {
    let df = DF::new();
    let p = df.data_prop(format!("{EX}P"));
    let q = df.data_prop(format!("{EX}Q"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.functional_data_property(p.clone()),
        df.equivalent_data_properties(vec![p, q.clone()]),
        df.data_property_assertion(q.clone(), a.clone(), df.literal("x")),
        df.data_property_assertion(q, a, df.literal("y")),
    ]);
    df.auto_declare(&mut ont);

    assert_consistency_both(
        &ont,
        false,
        "two distinct equivalent-property values under a functional data property",
    )
}

/// R2 counterpart: equal values asserted through the equivalent properties
/// must *not* clash (the inclusions may over-approximate, never over-clash).
#[test]
fn equivalent_data_properties_equal_values_stay_consistent() -> Result<()> {
    let df = DF::new();
    let p = df.data_prop(format!("{EX}P"));
    let q = df.data_prop(format!("{EX}Q"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.functional_data_property(p.clone()),
        df.equivalent_data_properties(vec![p.clone(), q.clone()]),
        df.data_property_assertion(p, a.clone(), df.literal("x")),
        df.data_property_assertion(q, a, df.literal("x")),
    ]);
    df.auto_declare(&mut ont);

    assert_consistency_both(
        &ont,
        true,
        "one equal value asserted through both equivalent properties",
    )
}

// ──────────────────────────────────────────────────────────────────────────────
// 3. Object functional / inverse-functional
// ──────────────────────────────────────────────────────────────────────────────

/// `FunctionalObjectProperty(P)`, `P(a,x)`, `P(a,y)`, `DifferentIndividuals(x,y)`:
/// functionality forces `x = y` but the ontology asserts `x ≠ y` → inconsistent.
#[test]
fn functional_object_property_with_different_individuals_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let p = df.obj_prop(format!("{EX}hasValue"));
    let a = df.named(format!("{EX}a"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.functional_object_property(p.clone()),
        df.object_property_assertion(p.clone(), a.clone(), x.clone()),
        df.object_property_assertion(p, a, y.clone()),
        df.different_individuals(vec![x, y]),
    ]);
    df.auto_declare(&mut ont);

    assert_consistency_both(
        &ont,
        false,
        "functional object property with two declared-different successors",
    )
}

/// Without `DifferentIndividuals` the open world allows `x = y`, so the very
/// same ontology is consistent (the tableau merges the two successors).
#[test]
fn functional_object_property_without_different_individuals_is_consistent() -> Result<()> {
    let df = DF::new();
    let p = df.obj_prop(format!("{EX}hasValue"));
    let a = df.named(format!("{EX}a"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.functional_object_property(p.clone()),
        df.object_property_assertion(p.clone(), a.clone(), x),
        df.object_property_assertion(p, a, y),
    ]);
    df.auto_declare(&mut ont);

    assert_consistency_both(
        &ont,
        true,
        "functional object property without an inequality (x = y may hold)",
    )
}

/// `InverseFunctionalObjectProperty(P)`, `P(a,x)`, `P(b,x)`,
/// `DifferentIndividuals(a,b)`: the shared value forces `a = b` → inconsistent.
#[test]
fn inverse_functional_object_property_with_different_individuals_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let p = df.obj_prop(format!("{EX}hasValue"));
    let a = df.named(format!("{EX}a"));
    let b = df.named(format!("{EX}b"));
    let x = df.named(format!("{EX}x"));
    let mut ont = df.build_ontology(vec![
        df.inverse_functional_object_property(p.clone()),
        df.object_property_assertion(p.clone(), a.clone(), x.clone()),
        df.object_property_assertion(p, b.clone(), x),
        df.different_individuals(vec![a, b]),
    ]);
    df.auto_declare(&mut ont);

    assert_consistency_both(
        &ont,
        false,
        "inverse-functional object property with two declared-different sources",
    )
}

/// The inverse-functional case without the inequality stays consistent (open
/// world: `a = b` may hold).
#[test]
fn inverse_functional_object_property_without_different_individuals_is_consistent() -> Result<()> {
    let df = DF::new();
    let p = df.obj_prop(format!("{EX}hasValue"));
    let a = df.named(format!("{EX}a"));
    let b = df.named(format!("{EX}b"));
    let x = df.named(format!("{EX}x"));
    let mut ont = df.build_ontology(vec![
        df.inverse_functional_object_property(p.clone()),
        df.object_property_assertion(p.clone(), a, x.clone()),
        df.object_property_assertion(p, b, x),
    ]);
    df.auto_declare(&mut ont);

    assert_consistency_both(
        &ont,
        true,
        "inverse-functional object property without an inequality",
    )
}

// ──────────────────────────────────────────────────────────────────────────────
// 4. The reported case
// ──────────────────────────────────────────────────────────────────────────────

/// Reported: a *shared* individual/entry carrying a functional data property
/// with two different `hasValue`-style literals — modelled as two
/// `DataHasValue` class assertions on the same individual.
#[test]
fn reported_shared_entry_with_two_has_value_literals_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let p = df.data_prop(format!("{EX}hasValue"));
    let entry = df.named(format!("{EX}entry1"));
    let mut ont = df.build_ontology(vec![
        df.functional_data_property(p.clone()),
        df.class_assertion(
            df.data_has_value(p.clone(), df.literal("active")),
            entry.clone(),
        ),
        df.class_assertion(df.data_has_value(p, df.literal("inactive")), entry),
    ]);
    df.auto_declare(&mut ont);

    assert_consistency_both(
        &ont,
        false,
        "shared entry with two distinct hasValue literals",
    )
}

/// Same shape with plain `DataPropertyAssertion`s instead of `hasValue`.
#[test]
fn reported_shared_entry_with_two_data_assertions_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let p = df.data_prop(format!("{EX}hasValue"));
    let entry = df.named(format!("{EX}entry1"));
    let mut ont = df.build_ontology(vec![
        df.functional_data_property(p.clone()),
        df.data_property_assertion(p.clone(), entry.clone(), df.literal("active")),
        df.data_property_assertion(p, entry, df.literal("inactive")),
    ]);
    df.auto_declare(&mut ont);

    assert_consistency_both(
        &ont,
        false,
        "shared entry with two distinct data assertions",
    )
}

/// The reported case's object-property twin: an inverse-functional property
/// whose shared target is reached from two individuals declared different.
#[test]
fn reported_inverse_functional_variant_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let p = df.obj_prop(format!("{EX}hasValue"));
    let entry = df.named(format!("{EX}entry1"));
    let owner_a = df.named(format!("{EX}ownerA"));
    let owner_b = df.named(format!("{EX}ownerB"));
    let mut ont = df.build_ontology(vec![
        df.inverse_functional_object_property(p.clone()),
        df.object_property_assertion(p.clone(), owner_a.clone(), entry.clone()),
        df.object_property_assertion(p, owner_b.clone(), entry),
        df.different_individuals(vec![owner_a, owner_b]),
    ]);
    df.auto_declare(&mut ont);

    assert_consistency_both(
        &ont,
        false,
        "inverse-functional shared entry with two declared-different owners",
    )
}

// ──────────────────────────────────────────────────────────────────────────────
// 5. File-level comma-separator regression (parser ↔ reasoner)
// ──────────────────────────────────────────────────────────────────────────────

/// Regression: a `.ofn` document whose assertions separate arguments with
/// commas must parse into the *declared* IRIs. The tokenizer used to glue `,`
/// onto tokens outside `<...>`/`"..."`, so `DataPropertyAssertion(:hasValue,
/// :entry1, …)` asserted on `http://ex.org/hasValue,` / `:entry1,` — IRIs no
/// `Declaration` ever introduced — and the `FunctionalDataProperty` clash was
/// masked as *consistent*.
#[test]
fn comma_separated_ofn_file_with_functional_data_property_is_inconsistent() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("comma_separators.ofn");
    std::fs::write(
        &path,
        concat!(
            "Prefix(:=<http://ex.org/>)\n",
            "Ontology(<http://ex.org/ontology>)\n",
            "Declaration(Class(:Entry))\n",
            "Declaration(DataProperty(:hasValue))\n",
            "Declaration(NamedIndividual(:entry1))\n",
            "FunctionalDataProperty(:hasValue)\n",
            "DataPropertyAssertion(:hasValue, :entry1, \"x\")\n",
            "DataPropertyAssertion(:hasValue, :entry1, \"y\")\n",
        ),
    )?;

    let ont = parse_file_auto(&path).expect("the comma-separated .ofn file must parse");

    // The assertions must target exactly the declared IRIs (no trailing commas).
    let mut props = Vec::new();
    let mut individuals = Vec::new();
    let mut values = Vec::new();
    for ax in ont.axioms() {
        if let oxidowl::ontology::Axiom::DataPropertyAssertion(a) = ax {
            match &a.property {
                oxidowl::ontology::DataPropertyExpression::DataProperty(p) => {
                    props.push(p.iri.as_str().to_string());
                }
            }
            match &a.individual {
                oxidowl::ontology::Individual::Named(n) => {
                    individuals.push(n.iri.as_str().to_string());
                }
                other => panic!("expected a named individual, got {other:?}"),
            }
            values.push(a.value.value.clone());
        }
    }
    assert_eq!(
        props,
        vec!["http://ex.org/hasValue", "http://ex.org/hasValue"],
        "property IRIs must not carry a comma"
    );
    assert_eq!(
        individuals,
        vec!["http://ex.org/entry1", "http://ex.org/entry1"],
        "individual IRIs must not carry a comma"
    );
    assert_eq!(
        values,
        vec!["x".to_string(), "y".to_string()],
        "both literal values must be intact"
    );

    assert_consistency_both(
        &ont,
        false,
        "comma-separated .ofn file with a FunctionalDataProperty clash",
    )
}
