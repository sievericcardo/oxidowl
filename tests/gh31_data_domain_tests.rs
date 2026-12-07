//! **F-06 / F-31 — greenhouse data-domain subsumption** (oracle gap, `GH-31`).
//!
//! `scripts/oracle/diff_oxidowl.sh classification ontologies-test/greenhouse.ofn`
//! used to diverge: oxidowl's **classification** taxonomy omitted four
//! subsumptions that **HermiT and Konclude both derive**:
//!
//! ```text
//! HealthState      ⊑ Plant
//! BadHealthState   ⊑ Plant   (DeadHealthState, GoodHealthState likewise)
//! ```
//!
//! Derivation: `DataPropertyDomain(ndvi, Plant)` +
//! `BadHealthState ≡ DataSomeValuesFrom(ndvi, xsd:double)` ⇒ every `BadHealthState`
//! has an `ndvi` value ⇒ it is a `Plant` (data-property **domain**, F-31); and
//! `DisjointUnion(HealthState, Bad, Dead, Good)` propagates it to `HealthState`
//! (DisjointUnion coverage, F-06).
//!
//! **Root cause (classification-side, closed).** The tableau subsumption path
//! always derived all four (`check-entailment` = `Entailed`). The omission was
//! in the classification layer: `absorption.role_domains` is keyed by
//! `ObjectPropertyExpression`, so a `DataPropertyDomain` axiom was never
//! consumed at all — only the object-property domain path existed. The gap is
//! closed by two rules of
//! `ClassificationService::project_entailed_subsumptions`
//! (`src/core/reasoner/classification.rs`):
//!
//! * **(5) role domain** — `C ⊑ ∃P.D` (also `P.hasValue(v)`, `P.hasSelf`,
//!   `≥1 P.D`, and the same through nested *conjunctions*) plus
//!   `ObjectPropertyDomain(P, E)` / `DataPropertyDomain(P, E)` with `P ⊑ P₀`
//!   ⇒ `C ⊑ E`, because `∃P.D ⊑ ∃P.⊤ ⊑ E`. The object half is kept as well so
//!   the rule holds with absorption switched off.
//! * **(6) union coverage** — `DisjointUnion(C, [A₁..Aₙ])` is
//!   `C ≡ A₁ ⊔ … ⊔ Aₙ`, so `Aᵢ ⊑ T` for **every** arm gives `C ⊑ T`. It runs
//!   after (5), which is what lets the arms acquire `Plant` before the arms'
//!   subsumer sets are intersected.
//!
//! Oracle fixture: `ontologies-test/greenhouse.ofn`; the four assertions below
//! go through `Reasoner::classify()` → `ClassificationResult.hierarchy` — **the
//! exact path the oracle reads**.
//!
//! **Before / after** (`classification -o` on `greenhouse.ofn`):
//!
//! | class | before | after |
//! |-------|--------|-------|
//! | `BadHealthState` | `[∃ndvi.double…, ∃hasHealthStateName.{…}, HealthState, ⊤]` | … **`Plant`** |
//! | `DeadHealthState` / `GoodHealthState` | same, no `Plant` | **`Plant`** |
//! | `HealthState` | `[]` | **`Plant`, `⊤`** |
//!
//! And `scripts/oracle/diff_oxidowl.sh classification ontologies-test/greenhouse.ofn`
//! → `greenhouse.ofn | json(29) | json(29) | json(29) | **AGREE**`.
//!
//! The negative controls are the other half of the change: the rule must not
//! fire when no value is forced (a *universal* restriction, a *disjunctive*
//! operand, an unrelated property) and the union step must not fire when one
//! arm is missing.

use oxidowl::{
    Result,
    config::ReasonerConfig,
    core::reasoner::{Reasoner, statistics::ReasoningStatistics},
    ontology::{Class, ClassExpression, IRI, Ontology},
};
use std::collections::{HashMap, HashSet};

const BASE: &str = "http://www.smolang.org/greenhouseDT#";
const E: &str = "http://e/";

/// Run the classification (the oracle's path) and return its hierarchy.
fn classify_greenhouse() -> Result<HashMap<ClassExpression, HashSet<ClassExpression>>> {
    let cfg = ReasonerConfig::default();
    let mut r = Reasoner::new(cfg)?;
    r.load_ontology(Ontology::from_file("ontologies-test/greenhouse.ofn", None).expect("load"))?;
    let _stats = ReasoningStatistics::new();
    Ok(r.classify()?.hierarchy)
}

/// Classify an inline functional-syntax fixture and return its hierarchy.
fn classify_ofn(body: &str) -> HashMap<ClassExpression, HashSet<ClassExpression>> {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("fixture.ofn");
    std::fs::write(&path, body).expect("write fixture");
    let path = path.to_string_lossy().into_owned();
    let cfg = ReasonerConfig::default();
    let mut r = Reasoner::new(cfg).expect("reasoner");
    r.load_ontology(Ontology::from_file(&path, None).expect("parse fixture"))
        .expect("load fixture");
    r.classify().expect("classify fixture").hierarchy
}

fn named(iri: &str) -> ClassExpression {
    ClassExpression::Class(Class::new(IRI::new(iri)))
}

/// GH-31 / F-06+F-31 regression: all four data-domain subsumptions must appear
/// in the classification hierarchy (HermiT + Konclude both derive them).
#[test]
fn greenhouse_data_domain_subsumptions_in_classification() {
    let hierarchy = classify_greenhouse().expect("classify greenhouse.ofn");
    let plant = named(&format!("{BASE}Plant"));
    for cls in [
        "HealthState",
        "BadHealthState",
        "DeadHealthState",
        "GoodHealthState",
    ] {
        let c = named(&format!("{BASE}{cls}"));
        let sups = hierarchy.get(&c);
        assert!(
            sups.is_some_and(|s| s.contains(&plant)),
            "GH-31/F-06/F-31: {cls} ⊑ Plant missing from the classification hierarchy — \
             DataPropertyDomain(ndvi, Plant) + DisjointUnion coverage must absorb it \
             (classification-side: project_entailed_subsumptions rules (5)+(6) in \
             classification.rs); superclasses were {sups:?}"
        );
    }
}

/// The mechanism in isolation: `A ≡ DataSomeValuesFrom(ndvi, …)` plus
/// `DataPropertyDomain(ndvi, Plant)` gives `A ⊑ Plant`, and the
/// `DisjointUnion` head inherits it from all of its arms.
#[test]
fn data_domain_reaches_an_existential_defined_class_and_its_disjoint_union() {
    let hierarchy = classify_ofn(
        "Prefix(:=<http://e/>)
         Prefix(xsd:=<http://www.w3.org/2001/XMLSchema#>)
         Ontology(
           Declaration(Class(:U)) Declaration(Class(:A)) Declaration(Class(:B))
           Declaration(Class(:C)) Declaration(Class(:Plant))
           Declaration(DataProperty(:ndvi))
           EquivalentClasses(:A DataSomeValuesFrom(:ndvi xsd:double))
           EquivalentClasses(:B DataSomeValuesFrom(:ndvi xsd:double))
           EquivalentClasses(:C DataSomeValuesFrom(:ndvi xsd:double))
           DataPropertyDomain(:ndvi :Plant)
           DisjointUnion(:U :A :B :C)
         )",
    );
    let plant = named(&format!("{E}Plant"));
    for cls in ["A", "B", "C"] {
        assert!(
            hierarchy
                .get(&named(&format!("{E}{cls}")))
                .is_some_and(|s| s.contains(&plant)),
            "{cls} ⊑ Plant must be derived from DataPropertyDomain(ndvi, Plant)"
        );
    }
    assert!(
        hierarchy
            .get(&named(&format!("{E}U")))
            .is_some_and(|s| s.contains(&plant)),
        "U ⊑ Plant must follow from DisjointUnion(U, A, B, C) with every arm ⊑ Plant"
    );
}

/// The **object**-property domain path must keep working (it is the one the
/// A8 absorption layer already covered, and rule (5) now also carries it so
/// the answer does not depend on `enable_absorption_classification`).
#[test]
fn object_property_domain_still_reaches_an_existential_defined_class() {
    let hierarchy = classify_ofn(
        "Prefix(:=<http://e/>)
         Prefix(owl:=<http://www.w3.org/2002/07/owl#>)
         Ontology(
           Declaration(Class(:A)) Declaration(Class(:Plant))
           Declaration(ObjectProperty(:hasPart))
           EquivalentClasses(:A ObjectSomeValuesFrom(:hasPart owl:Thing))
           ObjectPropertyDomain(:hasPart :Plant)
         )",
    );
    let plant = named(&format!("{E}Plant"));
    assert!(
        hierarchy
            .get(&named(&format!("{E}A")))
            .is_some_and(|s| s.contains(&plant)),
        "A ⊑ Plant must be derived from ObjectPropertyDomain(hasPart, Plant)"
    );
}

/// **Negative control 1** — the domain must not fire for a class defined by an
/// *unrelated* property. Guards rule (5) against matching on any existential
/// rather than on the domain's own property.
#[test]
fn negative_control_domain_does_not_fire_for_an_unrelated_property() {
    let hierarchy = classify_ofn(
        "Prefix(:=<http://e/>)
         Prefix(xsd:=<http://www.w3.org/2001/XMLSchema#>)
         Ontology(
           Declaration(Class(:X)) Declaration(Class(:Plant))
           Declaration(DataProperty(:ndvi)) Declaration(DataProperty(:other))
           EquivalentClasses(:X DataSomeValuesFrom(:other xsd:double))
           DataPropertyDomain(:ndvi :Plant)
         )",
    );
    let plant = named(&format!("{E}Plant"));
    assert!(
        !hierarchy
            .get(&named(&format!("{E}X")))
            .is_some_and(|s| s.contains(&plant)),
        "X is defined by ∃other.double, not ∃ndvi — DataPropertyDomain(ndvi, Plant) \
         must NOT make X ⊑ Plant; superclasses were {:?}",
        hierarchy.get(&named(&format!("{E}X")))
    );
}

/// **Negative control 2** — a *universal* restriction forces no value, so the
/// domain must not fire. Guards the collector against walking into
/// `DataAllValuesFrom`.
#[test]
fn negative_control_a_universal_restriction_forces_no_value() {
    let hierarchy = classify_ofn(
        "Prefix(:=<http://e/>)
         Prefix(xsd:=<http://www.w3.org/2001/XMLSchema#>)
         Ontology(
           Declaration(Class(:X)) Declaration(Class(:Plant))
           Declaration(DataProperty(:ndvi))
           EquivalentClasses(:X DataAllValuesFrom(:ndvi xsd:double))
           DataPropertyDomain(:ndvi :Plant)
         )",
    );
    let plant = named(&format!("{E}Plant"));
    assert!(
        !hierarchy
            .get(&named(&format!("{E}X")))
            .is_some_and(|s| s.contains(&plant)),
        "`X ⊑ ∀ndvi.double` does not give X an ndvi value, so DataPropertyDomain \
         must NOT make X ⊑ Plant; superclasses were {:?}",
        hierarchy.get(&named(&format!("{E}X")))
    );
}

/// **Negative control 3** — the existential sits under a **disjunction**, and
/// `X ⊑ B ⊔ ∃ndvi.double` does not make every `X` an `ndvi`-binder. Guards the
/// collector's decision to recurse through conjunctions only.
#[test]
fn negative_control_an_existential_under_a_disjunction_does_not_count() {
    let hierarchy = classify_ofn(
        "Prefix(:=<http://e/>)
         Prefix(xsd:=<http://www.w3.org/2001/XMLSchema#>)
         Ontology(
           Declaration(Class(:X)) Declaration(Class(:Plain)) Declaration(Class(:Plant))
           Declaration(DataProperty(:ndvi))
           EquivalentClasses(:X ObjectUnionOf(:Plain DataSomeValuesFrom(:ndvi xsd:double)))
           DataPropertyDomain(:ndvi :Plant)
         )",
    );
    let plant = named(&format!("{E}Plant"));
    assert!(
        !hierarchy
            .get(&named(&format!("{E}X")))
            .is_some_and(|s| s.contains(&plant)),
        "`X ⊑ Plain ⊔ ∃ndvi.double` allows an X with no ndvi value, so \
         DataPropertyDomain must NOT make X ⊑ Plant; superclasses were {:?}",
        hierarchy.get(&named(&format!("{E}X")))
    );
}

/// **Negative control 4** — union coverage needs **every** arm. One arm without
/// the domain edge blocks the step, even though the other arm has it.
#[test]
fn negative_control_union_coverage_needs_every_arm() {
    let hierarchy = classify_ofn(
        "Prefix(:=<http://e/>)
         Prefix(xsd:=<http://www.w3.org/2001/XMLSchema#>)
         Ontology(
           Declaration(Class(:U)) Declaration(Class(:A)) Declaration(Class(:B))
           Declaration(Class(:Plant)) Declaration(Class(:Other))
           Declaration(DataProperty(:ndvi))
           EquivalentClasses(:A DataSomeValuesFrom(:ndvi xsd:double))
           EquivalentClasses(:B :Other)
           DataPropertyDomain(:ndvi :Plant)
           DisjointUnion(:U :A :B)
         )",
    );
    let plant = named(&format!("{E}Plant"));
    assert!(
        hierarchy
            .get(&named(&format!("{E}A")))
            .is_some_and(|s| s.contains(&plant)),
        "A ⊑ Plant must still hold"
    );
    assert!(
        !hierarchy
            .get(&named(&format!("{E}U")))
            .is_some_and(|s| s.contains(&plant)),
        "B carries no Plant edge, so DisjointUnion(U, A, B) must NOT give U ⊑ Plant; \
         superclasses were {:?}",
        hierarchy.get(&named(&format!("{E}U")))
    );
}
