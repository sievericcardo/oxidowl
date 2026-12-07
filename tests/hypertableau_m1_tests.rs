//! Hypertableau M1 — differential verification & acceptance tests
//! (`docs/HYPERTABLEAU.md` §7, milestone M1).
//!
//! 1. **Differential parity** — ≥40 Horn/ABox/TBox scenarios executed under
//!    both the traditional `Reasoner` and the new `HyperTableauEngine`;
//!    every case must agree **and** match the expected verdict (100 % parity).
//!    The corpus includes negative controls (inconsistent ABoxes, disjoint
//!    classes, functional object/data properties), cyclic TBox termination
//!    cases, and the forward-existential case (`A ⊑ ∃R.B`, `A(a)` ⇒
//!    consistent, which the engine can only decide by emitting the new
//!    forward clause).
//! 2. **Clause model** — `introduce_definition` now emits the forward
//!    existential clause with a scope-local `?e_…` head variable that never
//!    appears in the body; the backward clause is retained.
//! 3. **Factory env switch** — the default is the traditional engine;
//!    `OXIDOWL_HYPER=1` selects the hypertableau engine (verified in a
//!    child process so the process-wide environment of the main test run is
//!    never mutated).
//! 4. **Fragment guard** — disjunctive input yields `Unknown` (M1 is
//!    Horn-only), and cyclic existential TBoxes terminate with fresh-only
//!    witnesses.

use oxidowl::Result;
use oxidowl::config::ReasonerConfig;
use oxidowl::core::reasoner::TableauFactory;
use oxidowl::core::tableau::TableauState;
use oxidowl::core::tableau::hyper::{HyperResult, HyperTableauEngine};
use oxidowl::dl_clauses::{DLClause, DLClauseGenerator};
use oxidowl::ontology::{Ontology, OntologyFormat};
use oxidowl::parsers::parse_str;

const HDR: &str = "Prefix(:=<http://ex.org/>) \
                   Prefix(owl:=<http://www.w3.org/2002/07/owl#>) \
                   Prefix(xsd:=<http://www.w3.org/2001/XMLSchema#>) \
                   Ontology(<http://ex.org/o>\n";

fn ofn(body: &str) -> String {
    format!("{HDR}{body}\n)")
}

fn parse(body: &str) -> Ontology {
    parse_str(&ofn(body), OntologyFormat::Functional)
        .unwrap_or_else(|e| panic!("OFN parse failed for {body:?}: {e}"))
}

/// The traditional engine's verdict (the reference oracle for M1).
///
/// Built directly instead of relying on `TableauAlgorithm`/the env
/// predicate, so the reference never depends on the ambient environment.
fn traditional_verdict(onto: &Ontology) -> bool {
    let factory = TableauFactory::new(ReasonerConfig::default()).expect("factory");
    let mut tableau = factory
        .tableau_builder()
        .build_for_consistency(onto)
        .expect("build traditional consistency tableau");
    match tableau.run().expect("run traditional consistency tableau") {
        TableauState::Satisfiable => true,
        TableauState::Unsatisfiable => false,
        TableauState::Unknown => panic!("traditional tableau returned unknown"),
    }
}

/// The hypertableau engine's verdict (panics on `Unknown`).
fn hyper_verdict(onto: &Ontology) -> bool {
    match HyperTableauEngine::check_consistency(onto).expect("hyper run") {
        HyperResult::Satisfiable(_) => true,
        HyperResult::Unsatisfiable => false,
        HyperResult::Unknown(reason) => {
            panic!("hypertableau M1 reported Unknown on a Horn case: {reason}")
        }
    }
}

struct Case {
    name: &'static str,
    body: &'static str,
    /// Expected consistency answer — asserted for **both** engines.
    consistent: bool,
}

/// Horn/ABox/TBox scenario table (M1: ≥40 cases; every verdict below was
/// cross-checked against the traditional engine).
const CASES: &[Case] = &[
    // ── Consistent controls ────────────────────────────────────────────────
    Case {
        name: "empty_tbox",
        body: "Declaration(Class(:A))",
        consistent: true,
    },
    Case {
        name: "subclass_simple",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(NamedIndividual(:a)) \
               SubClassOf(:A :B) ClassAssertion(:A :a)",
        consistent: true,
    },
    Case {
        name: "subclass_chain",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(Class(:C)) \
               Declaration(NamedIndividual(:a)) SubClassOf(:A :B) SubClassOf(:B :C) \
               ClassAssertion(:A :a)",
        consistent: true,
    },
    Case {
        name: "cyclic_tbox",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(NamedIndividual(:a)) \
               SubClassOf(:A :B) SubClassOf(:B :A) ClassAssertion(:A :a)",
        consistent: true,
    },
    // The forward-existential acceptance case: deciding it requires the new
    // `def:N(x) → [∃e: R(x,e)], B(e)` clause.
    Case {
        name: "forward_existential_required",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(ObjectProperty(:R)) \
               Declaration(NamedIndividual(:a)) SubClassOf(:A ObjectSomeValuesFrom(:R :B)) \
               ClassAssertion(:A :a)",
        consistent: true,
    },
    Case {
        name: "backward_existential",
        body: "Declaration(Class(:A)) Declaration(Class(:C)) Declaration(ObjectProperty(:R)) \
               Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
               SubClassOf(ObjectSomeValuesFrom(:R :C) :A) ObjectPropertyAssertion(:R :a :b) \
               ClassAssertion(:C :b)",
        consistent: true,
    },
    Case {
        name: "domain_consistent",
        body: "Declaration(Class(:C)) Declaration(ObjectProperty(:R)) \
               Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
               ObjectPropertyDomain(:R :C) ObjectPropertyAssertion(:R :a :b)",
        consistent: true,
    },
    Case {
        name: "range_with_existential",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(ObjectProperty(:R)) \
               Declaration(NamedIndividual(:a)) SubClassOf(:A ObjectSomeValuesFrom(:R :B)) \
               ObjectPropertyRange(:R :B) ClassAssertion(:A :a)",
        consistent: true,
    },
    Case {
        name: "functional_object_open",
        body: "Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) \
               Declaration(NamedIndividual(:b)) Declaration(NamedIndividual(:c)) \
               FunctionalObjectProperty(:R) ObjectPropertyAssertion(:R :a :b) \
               ObjectPropertyAssertion(:R :a :c)",
        consistent: true,
    },
    Case {
        name: "irreflexive_consistent",
        body: "Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) \
               Declaration(NamedIndividual(:b)) IrreflexiveObjectProperty(:R) \
               ObjectPropertyAssertion(:R :a :b)",
        consistent: true,
    },
    Case {
        name: "symmetric_consistent",
        body: "Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) \
               Declaration(NamedIndividual(:b)) SymmetricObjectProperty(:R) \
               ObjectPropertyAssertion(:R :a :b)",
        consistent: true,
    },
    Case {
        name: "transitive_consistent",
        body: "Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) \
               Declaration(NamedIndividual(:b)) Declaration(NamedIndividual(:c)) \
               TransitiveObjectProperty(:R) ObjectPropertyAssertion(:R :a :b) \
               ObjectPropertyAssertion(:R :b :c)",
        consistent: true,
    },
    Case {
        name: "same_individual_consistent",
        body: "Declaration(Class(:A)) Declaration(NamedIndividual(:a)) \
               Declaration(NamedIndividual(:b)) ClassAssertion(:A :a) SameIndividual(:a :b)",
        consistent: true,
    },
    Case {
        name: "disjoint_tbox_only",
        body: "Declaration(Class(:C)) Declaration(Class(:D)) DisjointClasses(:C :D)",
        consistent: true,
    },
    Case {
        name: "complement_tbox_only",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) SubClassOf(:A ObjectComplementOf(:B)) \
               SubClassOf(:A :B)",
        consistent: true,
    },
    Case {
        name: "disjoint_different_individuals",
        body: "Declaration(Class(:C)) Declaration(Class(:D)) Declaration(NamedIndividual(:a)) \
               Declaration(NamedIndividual(:b)) DisjointClasses(:C :D) ClassAssertion(:C :a) \
               ClassAssertion(:D :b)",
        consistent: true,
    },
    Case {
        name: "existential_filler_disjoint_ok",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(Class(:C)) \
               Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) \
               SubClassOf(:A ObjectSomeValuesFrom(:R :B)) ClassAssertion(:A :a) \
               DisjointClasses(:B :C)",
        consistent: true,
    },
    Case {
        name: "complement_derivation_alone",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(NamedIndividual(:a)) \
               SubClassOf(:A ObjectComplementOf(:B)) ClassAssertion(:A :a)",
        consistent: true,
    },
    Case {
        name: "complement_on_subclassee",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(NamedIndividual(:a)) \
               SubClassOf(:A ObjectComplementOf(:B)) ClassAssertion(:B :a)",
        consistent: true,
    },
    Case {
        name: "cyclic_gci",
        body: "Declaration(Class(:C)) Declaration(Class(:D)) Declaration(NamedIndividual(:a)) \
               SubClassOf(:C :D) SubClassOf(:D :C) ClassAssertion(:C :a)",
        consistent: true,
    },
    // Cardinality expansion is E22/M2c: `≥1` is now decided by the bounded
    // increment, so this fixture asserts normal two-engine parity.
    Case {
        name: "min_cardinality_consistent",
        body: "Declaration(Class(:A)) Declaration(Class(:C)) Declaration(ObjectProperty(:R)) \
               Declaration(NamedIndividual(:a)) SubClassOf(:A ObjectMinCardinality(1 :R :C)) \
               ClassAssertion(:A :a)",
        consistent: true,
    },
    Case {
        name: "two_existential_individuals",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(ObjectProperty(:R)) \
               Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
               SubClassOf(:A ObjectSomeValuesFrom(:R :B)) ClassAssertion(:A :a) \
               ClassAssertion(:A :b)",
        consistent: true,
    },
    Case {
        name: "existential_with_neq",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(ObjectProperty(:R)) \
               Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
               SubClassOf(:A ObjectSomeValuesFrom(:R :B)) ClassAssertion(:A :a) \
               ClassAssertion(:A :b) DifferentIndividuals(:a :b)",
        consistent: true,
    },
    Case {
        name: "anonymous_individual",
        body: "Declaration(Class(:C)) Declaration(ObjectProperty(:R)) \
               Declaration(NamedIndividual(:a)) ClassAssertion(:C _:x1) \
               ObjectPropertyAssertion(:R _:x1 :a)",
        consistent: true,
    },
    Case {
        name: "inverse_properties_consistent",
        body: "Declaration(ObjectProperty(:P)) Declaration(ObjectProperty(:Q)) \
               Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
               InverseObjectProperties(:P :Q) ObjectPropertyAssertion(:Q :b :a)",
        consistent: true,
    },
    Case {
        name: "complex_domain_consistent",
        body: "Declaration(Class(:C)) Declaration(Class(:D)) Declaration(ObjectProperty(:R)) \
               Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
               ObjectPropertyDomain(:R ObjectIntersectionOf(:C :D)) \
               ObjectPropertyAssertion(:R :a :b)",
        consistent: true,
    },
    Case {
        name: "data_domain_consistent",
        body: "Declaration(Class(:C)) Declaration(DataProperty(:p)) \
               Declaration(NamedIndividual(:a)) DataPropertyDomain(:p :C) \
               DataPropertyAssertion(:p :a \"1\"^^xsd:integer)",
        consistent: true,
    },
    Case {
        name: "data_range_consistent",
        body: "Declaration(DataProperty(:p)) Declaration(NamedIndividual(:a)) \
               DataPropertyRange(:p xsd:string) \
               DataPropertyAssertion(:p :a \"hi\"^^xsd:string)",
        consistent: true,
    },
    Case {
        name: "equivalent_data_properties",
        body: "Declaration(DataProperty(:p)) Declaration(DataProperty(:q)) \
               Declaration(NamedIndividual(:a)) EquivalentDataProperties(:p :q) \
               DataPropertyAssertion(:p :a \"1\"^^xsd:integer)",
        consistent: true,
    },
    Case {
        name: "sub_data_property",
        body: "Declaration(DataProperty(:p)) Declaration(DataProperty(:q)) \
               Declaration(NamedIndividual(:a)) SubDataPropertyOf(:q :p) \
               DataPropertyAssertion(:q :a \"1\"^^xsd:integer)",
        consistent: true,
    },
    Case {
        name: "functional_data_equal",
        body: "Declaration(DataProperty(:p)) Declaration(NamedIndividual(:a)) \
               FunctionalDataProperty(:p) DataPropertyAssertion(:p :a \"5\"^^xsd:integer) \
               DataPropertyAssertion(:p :a \"5\"^^xsd:integer)",
        consistent: true,
    },
    Case {
        name: "disjoint_roles_consistent",
        body: "Declaration(ObjectProperty(:P)) Declaration(ObjectProperty(:Q)) \
               Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
               DisjointObjectProperties(:P :Q) ObjectPropertyAssertion(:P :a :b)",
        consistent: true,
    },
    Case {
        name: "equivalent_existential",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(ObjectProperty(:R)) \
               Declaration(NamedIndividual(:a)) EquivalentClasses(:A \
               ObjectSomeValuesFrom(:R :B)) ClassAssertion(:A :a)",
        consistent: true,
    },
    Case {
        name: "class_assertion_existential",
        body: "Declaration(Class(:C)) Declaration(ObjectProperty(:R)) \
               Declaration(NamedIndividual(:a)) \
               ClassAssertion(ObjectSomeValuesFrom(:R :C) :a)",
        consistent: true,
    },
    Case {
        name: "nested_existential",
        body: "Declaration(Class(:A)) Declaration(Class(:C)) Declaration(ObjectProperty(:R)) \
               Declaration(ObjectProperty(:S)) Declaration(NamedIndividual(:a)) \
               SubClassOf(:A ObjectSomeValuesFrom(:R ObjectSomeValuesFrom(:S :C))) \
               ClassAssertion(:A :a)",
        consistent: true,
    },
    Case {
        name: "equivalent_named",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(NamedIndividual(:a)) \
               EquivalentClasses(:A :B) ClassAssertion(:A :a)",
        consistent: true,
    },
    Case {
        name: "different_individuals_only",
        body: "Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
               DifferentIndividuals(:a :b)",
        consistent: true,
    },
    Case {
        name: "single_functional_role",
        body: "Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) \
               Declaration(NamedIndividual(:b)) FunctionalObjectProperty(:R) \
               ObjectPropertyAssertion(:R :a :b)",
        consistent: true,
    },
    Case {
        name: "domain_and_assertion",
        body: "Declaration(Class(:C)) Declaration(ObjectProperty(:R)) \
               Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
               ObjectPropertyDomain(:R :C) ObjectPropertyAssertion(:R :a :b) \
               ClassAssertion(:C :a)",
        consistent: true,
    },
    Case {
        name: "subproperty_consistent",
        body: "Declaration(ObjectProperty(:P)) Declaration(ObjectProperty(:Q)) \
               Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
               SubObjectPropertyOf(:P :Q) ObjectPropertyAssertion(:P :a :b)",
        consistent: true,
    },
    // ── Inconsistent (negative) controls ──────────────────────────────────
    Case {
        name: "abox_disjoint",
        body: "Declaration(Class(:C)) Declaration(Class(:D)) Declaration(NamedIndividual(:a)) \
               DisjointClasses(:C :D) ClassAssertion(:C :a) ClassAssertion(:D :a)",
        consistent: false,
    },
    Case {
        name: "single_hop_subclass_disjoint",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(Class(:C)) \
               Declaration(NamedIndividual(:a)) SubClassOf(:A :B) DisjointClasses(:B :C) \
               ClassAssertion(:C :a) ClassAssertion(:A :a)",
        consistent: false,
    },
    Case {
        name: "equivalent_disjoint",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(Class(:C)) \
               Declaration(NamedIndividual(:a)) EquivalentClasses(:A :B) \
               ClassAssertion(:A :a) DisjointClasses(:B :C) ClassAssertion(:C :a)",
        consistent: false,
    },
    Case {
        name: "domain_clash",
        body: "Declaration(Class(:C)) Declaration(Class(:D)) Declaration(ObjectProperty(:R)) \
               Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
               ObjectPropertyDomain(:R :C) DisjointClasses(:C :D) \
               ObjectPropertyAssertion(:R :a :b) ClassAssertion(:D :a)",
        consistent: false,
    },
    Case {
        name: "range_clash",
        body: "Declaration(Class(:C)) Declaration(Class(:D)) Declaration(ObjectProperty(:R)) \
               Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
               ObjectPropertyRange(:R :C) DisjointClasses(:C :D) \
               ObjectPropertyAssertion(:R :a :b) ClassAssertion(:D :b)",
        consistent: false,
    },
    Case {
        name: "universal_clash",
        body: "Declaration(Class(:A)) Declaration(Class(:C)) Declaration(Class(:D)) \
               Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) \
               Declaration(NamedIndividual(:b)) SubClassOf(:A ObjectAllValuesFrom(:R :C)) \
               ClassAssertion(:A :a) ObjectPropertyAssertion(:R :a :b) \
               ClassAssertion(:D :b) DisjointClasses(:C :D)",
        consistent: false,
    },
    Case {
        name: "transitive_domain_range_clash",
        body: "Declaration(Class(:C)) Declaration(Class(:D)) Declaration(ObjectProperty(:R)) \
               Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
               Declaration(NamedIndividual(:c)) TransitiveObjectProperty(:R) \
               ObjectPropertyDomain(:R :C) ObjectPropertyRange(:R :D) \
               DisjointClasses(:C :D) ObjectPropertyAssertion(:R :a :b) \
               ObjectPropertyAssertion(:R :b :c) ClassAssertion(:D :a)",
        consistent: false,
    },
    Case {
        name: "same_individual_disjoint",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(NamedIndividual(:a)) \
               Declaration(NamedIndividual(:b)) ClassAssertion(:A :a) ClassAssertion(:B :b) \
               SameIndividual(:a :b) DisjointClasses(:A :B)",
        consistent: false,
    },
    Case {
        name: "complement_assertion_clash",
        body: "Declaration(Class(:A)) Declaration(NamedIndividual(:a)) \
               ClassAssertion(ObjectComplementOf(:A) :a) ClassAssertion(:A :a)",
        consistent: false,
    },
    Case {
        name: "subproperty_domain_clash",
        body: "Declaration(Class(:C)) Declaration(Class(:D)) Declaration(ObjectProperty(:P)) \
               Declaration(ObjectProperty(:Q)) Declaration(NamedIndividual(:a)) \
               Declaration(NamedIndividual(:b)) SubObjectPropertyOf(:P :Q) \
               ObjectPropertyDomain(:Q :C) DisjointClasses(:C :D) \
               ObjectPropertyAssertion(:P :a :b) ClassAssertion(:D :a)",
        consistent: false,
    },
    Case {
        name: "functional_object_neq_clash",
        body: "Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) \
               Declaration(NamedIndividual(:b)) Declaration(NamedIndividual(:c)) \
               FunctionalObjectProperty(:R) ObjectPropertyAssertion(:R :a :b) \
               ObjectPropertyAssertion(:R :a :c) DifferentIndividuals(:b :c)",
        consistent: false,
    },
    Case {
        name: "functional_data_clash",
        body: "Declaration(DataProperty(:p)) Declaration(NamedIndividual(:a)) \
               FunctionalDataProperty(:p) DataPropertyAssertion(:p :a \"1\"^^xsd:integer) \
               DataPropertyAssertion(:p :a \"2\"^^xsd:integer)",
        consistent: false,
    },
    Case {
        name: "irreflexive_self_loop",
        body: "Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) \
               IrreflexiveObjectProperty(:R) ObjectPropertyAssertion(:R :a :a)",
        consistent: false,
    },
    Case {
        name: "asymmetric_clash",
        body: "Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) \
               Declaration(NamedIndividual(:b)) AsymmetricObjectProperty(:R) \
               ObjectPropertyAssertion(:R :a :b) ObjectPropertyAssertion(:R :b :a)",
        consistent: false,
    },
    Case {
        name: "disjoint_roles_clash",
        body: "Declaration(ObjectProperty(:P)) Declaration(ObjectProperty(:Q)) \
               Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
               DisjointObjectProperties(:P :Q) ObjectPropertyAssertion(:P :a :b) \
               ObjectPropertyAssertion(:Q :a :b)",
        consistent: false,
    },
    Case {
        name: "inverse_functional_neq_clash",
        body: "Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) \
               Declaration(NamedIndividual(:b)) Declaration(NamedIndividual(:c)) \
               InverseFunctionalObjectProperty(:R) ObjectPropertyAssertion(:R :a :c) \
               ObjectPropertyAssertion(:R :b :c) DifferentIndividuals(:a :b)",
        consistent: false,
    },
    Case {
        name: "data_range_clash",
        body: "Declaration(DataProperty(:p)) Declaration(NamedIndividual(:a)) \
               DataPropertyRange(:p xsd:string) \
               DataPropertyAssertion(:p :a \"5\"^^xsd:integer)",
        consistent: false,
    },
    Case {
        name: "complex_domain_clash",
        body: "Declaration(Class(:C)) Declaration(Class(:D)) Declaration(Class(:E)) \
               Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) \
               Declaration(NamedIndividual(:b)) \
               ObjectPropertyDomain(:R ObjectIntersectionOf(:C :D)) DisjointClasses(:C :E) \
               ObjectPropertyAssertion(:R :a :b) ClassAssertion(:E :a)",
        consistent: false,
    },
    Case {
        name: "subclass_complement_clash",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(NamedIndividual(:a)) \
               SubClassOf(:A ObjectComplementOf(:B)) ClassAssertion(:A :a) \
               ClassAssertion(:B :a)",
        consistent: false,
    },
    Case {
        name: "data_domain_clash",
        body: "Declaration(Class(:C)) Declaration(Class(:D)) Declaration(DataProperty(:p)) \
               Declaration(NamedIndividual(:a)) DataPropertyDomain(:p :C) \
               DisjointClasses(:C :D) DataPropertyAssertion(:p :a \"1\"^^xsd:integer) \
               ClassAssertion(:D :a)",
        consistent: false,
    },
    Case {
        name: "sub_data_functional_clash",
        body: "Declaration(DataProperty(:p)) Declaration(DataProperty(:q)) \
               Declaration(NamedIndividual(:a)) SubDataPropertyOf(:q :p) \
               FunctionalDataProperty(:p) DataPropertyAssertion(:q :a \"1\"^^xsd:integer) \
               DataPropertyAssertion(:p :a \"2\"^^xsd:integer)",
        consistent: false,
    },
    Case {
        name: "self_complement_subclass_clash",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(NamedIndividual(:a)) \
               SubClassOf(:A ObjectComplementOf(:B)) SubClassOf(:A :B) \
               ClassAssertion(:A :a)",
        consistent: false,
    },
    Case {
        name: "role_chain_clash",
        body: "Declaration(ObjectProperty(:P)) Declaration(ObjectProperty(:Q)) \
               Declaration(ObjectProperty(:S)) Declaration(Class(:C)) Declaration(Class(:D)) \
               Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
               Declaration(NamedIndividual(:c)) SubObjectPropertyOf(ObjectPropertyChain(:P :Q) :S) \
               ObjectPropertyRange(:S :C) DisjointClasses(:C :D) \
               ObjectPropertyAssertion(:P :a :b) ObjectPropertyAssertion(:Q :b :c) \
               ClassAssertion(:D :c)",
        consistent: false,
    },
    Case {
        name: "three_way_disjoint_clash",
        body: "Declaration(Class(:C)) Declaration(Class(:D)) Declaration(Class(:E)) \
               Declaration(NamedIndividual(:a)) DisjointClasses(:C :D :E) \
               ClassAssertion(:C :a) ClassAssertion(:D :a)",
        consistent: false,
    },
    Case {
        name: "equivalent_chain_clash",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(Class(:C)) \
               Declaration(Class(:D)) Declaration(NamedIndividual(:a)) \
               EquivalentClasses(:A :B) EquivalentClasses(:B :C) ClassAssertion(:C :a) \
               DisjointClasses(:A :D) ClassAssertion(:D :a)",
        consistent: false,
    },
    Case {
        name: "mixed_multi_axiom_clash",
        body: "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(Class(:C)) \
               Declaration(ObjectProperty(:R)) Declaration(NamedIndividual(:a)) \
               Declaration(NamedIndividual(:b)) SubClassOf(:A :B) ObjectPropertyDomain(:R :B) \
               DisjointClasses(:B :C) ObjectPropertyAssertion(:R :a :b) \
               ClassAssertion(:A :a) ClassAssertion(:C :a)",
        consistent: false,
    },
    Case {
        name: "nominal_subclass_clash",
        body: "Declaration(Class(:A)) Declaration(NamedIndividual(:a)) \
               SubClassOf(ObjectOneOf(:a) :A) ClassAssertion(ObjectComplementOf(:A) :a)",
        consistent: false,
    },
    Case {
        name: "nothing_assertion_clash",
        body: "Declaration(Class(:A)) Declaration(NamedIndividual(:a)) \
               ClassAssertion(owl:Nothing :a)",
        consistent: false,
    },
    Case {
        name: "same_and_different_clash",
        body: "Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
               DifferentIndividuals(:a :b) SameIndividual(:a :b)",
        consistent: false,
    },
];

/// Fixtures whose TBox uses a construct the hyper engine deliberately declines
/// under the soundness-first fragment guard.
///
/// Empty since the E22 bounded increment: `min_cardinality_consistent`
/// (`A ⊑ ≥1 R.C`) is now decided by both engines. `≤n`/`=n` for n ≥ 2 and the
/// k ≥ 3 equality-disjunction selection still decline; those live in the
/// acceptance suite (`tests/hypertableau_fragment_tests.rs` /
/// `m2a_qa_adversarial.rs`).
const FRAGMENT_DECLINED: &[&str] = &[];

/// **Differential parity** — every scenario must produce the same verdict in
/// both engines *and* the expected verdict. The one declared
/// [`FRAGMENT_DECLINED`] fixture is the exception: there the hyper engine must
/// answer `Unknown` (soundness-first) and only the traditional verdict is
/// asserted.
#[test]
fn hypertableau_m1_differential_parity() {
    assert!(
        CASES.len() >= 40,
        "M1 acceptance requires ≥40 differential cases, found {}",
        CASES.len()
    );
    let mut parity = 0usize;
    for case in CASES {
        let onto = parse(case.body);
        let traditional = traditional_verdict(&onto);
        if FRAGMENT_DECLINED.contains(&case.name) {
            match HyperTableauEngine::check_consistency(&onto).expect("hyper run") {
                HyperResult::Unknown(reason) => assert!(
                    !reason.trim().is_empty(),
                    "{}: Unknown reason must be non-empty and actionable",
                    case.name
                ),
                other => panic!(
                    "{}: construct is outside the implemented fragment; expected Unknown, got {other:?}",
                    case.name
                ),
            }
            assert_eq!(
                traditional, case.consistent,
                "unexpected traditional verdict on {}",
                case.name
            );
            parity += 1;
            continue;
        }
        let hyper = hyper_verdict(&onto);
        assert_eq!(
            hyper, traditional,
            "PARITY BREAK on {}: hyper={hyper} traditional={traditional}",
            case.name
        );
        assert_eq!(
            traditional, case.consistent,
            "unexpected traditional verdict on {}",
            case.name
        );
        parity += 1;
    }
    println!(
        "hypertableau M1 differential parity: {parity}/{} cases (100%)",
        CASES.len()
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// Clause model: forward existential clause (acceptance criterion 1)
// ─────────────────────────────────────────────────────────────────────────────

fn clauses_for(body: &str) -> oxidowl::dl_clauses::DLClauseSet {
    let onto = parse(body);
    let mut generator = DLClauseGenerator::new();
    generator.generate_clauses(&onto).expect("clauses")
}

/// `A ⊑ ∃R.B` must emit the forward clause
/// `def:N(x) → [∃?e: R(x, ?e)], B(?e)` with a scope-local `?e_…` variable
/// that never appears in the body — and must keep the backward clause.
#[test]
fn forward_existential_clause_is_emitted_and_scoped() {
    let set = clauses_for(
        "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(ObjectProperty(:R)) \
         SubClassOf(:A ObjectSomeValuesFrom(:R :B))",
    );

    let forward: Vec<&DLClause> = set
        .deterministic_clauses
        .iter()
        .filter(|c| c.has_existential_head())
        .collect();
    assert_eq!(
        forward.len(),
        1,
        "expected exactly one forward-existential clause; got {:?}",
        set.deterministic_clauses
    );
    let clause = forward[0];
    assert_eq!(clause.existential_head_vars.len(), 1);
    let ev = &clause.existential_head_vars[0];

    // Scope-local naming (`?e_<clause-id>_<n>`).
    assert!(
        ev.name.starts_with("?e_"),
        "existential var must be scope-local `?e_…`, got {}",
        ev.name
    );
    assert!(
        ev.name.contains(&clause.id),
        "existential var name must embed the clause id: {} vs {}",
        ev.name,
        clause.id
    );
    assert_eq!(ev.role, "R", "generating role");
    assert!(!ev.inverse);
    assert_eq!(
        ev.filler.predicate, "B",
        "filler is the positive unary atom"
    );
    assert_eq!(ev.filler.arguments, vec![ev.name.clone()]);
    assert!(ev.filler.is_positive);

    // I5: `?e_…` never appears in a body atom (nor in `variables`).
    for atom in &clause.body {
        assert!(
            !atom.arguments.iter().any(|a| a.starts_with("?e_")),
            "existential var leaked into body atom {atom}"
        );
        assert!(
            !atom.predicate.contains("?e_"),
            "existential var leaked into body predicate {}",
            atom.predicate
        );
    }
    assert!(
        !clause.variables.iter().any(|v| v.starts_with("?e_")),
        "existential vars must not be collected as ordinary clause variables"
    );
    assert!(clause.validate_existential_scope(), "invariant I5 holds");

    // Shape: deterministic (single ordinary head atom = the binary role atom),
    // not a constraint, not a fact.
    assert_eq!(clause.head.len(), 1, "single ordinary head atom");
    assert_eq!(clause.head[0].predicate, "R");
    assert_eq!(clause.head[0].arguments.len(), 2, "binary generating edge");
    assert_eq!(clause.head[0].arguments[1], ev.name);
    assert!(!clause.is_disjunctive());
    assert!(!clause.is_constraint());
    assert!(!clause.is_fact());

    // The backward clause `R(x,y) ∧ B(y) → def:N(x)` is retained.
    let backward = set.deterministic_clauses.iter().find(|c| {
        c.body.len() == 2
            && c.body[0].predicate == "R"
            && c.body[0].arguments.len() == 2
            && c.body[1].predicate == "B"
            && c.head.len() == 1
            && c.head[0].predicate.starts_with("def:")
    });
    assert!(
        backward.is_some(),
        "backward clause R(x,y)∧B(y)→def:N(x) must be retained; clauses: {:?}",
        set.deterministic_clauses
    );

    // The main clause `A(x) → def:N(x)` ties the definition to A.
    let main = set.deterministic_clauses.iter().find(|c| {
        c.body.len() == 1
            && c.body[0].predicate == "A"
            && c.head.len() == 1
            && c.head[0].predicate.starts_with("def:")
    });
    assert!(main.is_some(), "main clause A(x) → def:N(x) must exist");
}

/// `DataSomeValuesFrom` forward existentials are **documented-deferred to
/// M2**: `introduce_definition` never sees them (no definition is introduced
/// for data existentials), and no `?e_…` clause is emitted for them.
#[test]
fn data_some_values_from_forward_existential_is_deferred_to_m2() {
    let set = clauses_for(
        "Declaration(Class(:A)) Declaration(DataProperty(:p)) \
         SubClassOf(:A DataSomeValuesFrom(:p xsd:string))",
    );
    assert!(
        !set.deterministic_clauses
            .iter()
            .any(|c| c.has_existential_head()),
        "DataSomeValuesFrom forward existentials are deferred to M2 (fresh literal \
         generation); no `?e_…` clause may be emitted yet"
    );
    // The equivalence-style pseudo-atom clauses still exist (unchanged M1).
    assert!(
        set.deterministic_clauses
            .iter()
            .any(|c| c.head.iter().any(|a| a.predicate.contains("∃p")))
            || set
                .deterministic_clauses
                .iter()
                .any(|c| c.body.iter().any(|a| a.predicate.contains("∃p"))),
        "DataSomeValuesFrom must still compile to pseudo-atom clauses"
    );
}

/// Unit-level invariant I5: the validator rejects a `?e_…` variable that
/// appears in the body (constructed directly to bypass the debug assertion of
/// `with_existential_head_vars`).
#[test]
fn existential_scope_validator_rejects_body_leak() {
    use oxidowl::dl_clauses::{DLAtom, ExistentialHeadVar};

    let filler = DLAtom::concept_assertion("B", "?e_bad_0");
    let good = ExistentialHeadVar {
        name: "?e_bad_0".to_string(),
        role: "R".to_string(),
        inverse: false,
        filler: filler.clone(),
    };
    let head = DLAtom::role_assertion("R", "X1", "?e_bad_0");

    // Well-formed clause: built through the asserted builder.
    let ok = DLClause::new(
        vec![head.clone()],
        vec![DLAtom::concept_assertion("A", "X1")],
        "c1".to_string(),
    )
    .with_existential_head_vars(vec![good.clone()]);
    assert!(ok.validate_existential_scope());

    // Body leak: the existential variable appears in a body atom. Constructed
    // via the struct literal on purpose — `with_existential_head_vars`
    // debug-asserts I5 (that assertion is the clausification bug detector).
    let leaked = DLClause {
        head: vec![head.clone()],
        body: vec![DLAtom::role_assertion("R", "X1", "?e_bad_0")],
        existential_head_vars: vec![good.clone()],
        variables: ["X1".to_string()].into_iter().collect(),
        id: "c2".to_string(),
    };
    assert!(
        !leaked.validate_existential_scope(),
        "I5: `?e_…` in a body must be rejected"
    );

    // Ill-formed filler: does not mention the variable.
    let bad_filler = ExistentialHeadVar {
        name: "?e_bad_0".to_string(),
        role: "R".to_string(),
        inverse: false,
        filler: DLAtom::concept_assertion("B", "X1"),
    };
    let bad = DLClause {
        head: vec![head],
        body: vec![DLAtom::concept_assertion("A", "X1")],
        existential_head_vars: vec![bad_filler],
        variables: ["X1".to_string()].into_iter().collect(),
        id: "c3".to_string(),
    };
    assert!(
        !bad.validate_existential_scope(),
        "filler must mention its variable exactly once"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// Engine behaviour: termination, freshness, fragment guard
// ─────────────────────────────────────────────────────────────────────────────

/// Cyclic existential TBox (`A ⊑ ∃R.A`) with an ABox assertion: saturation
/// must terminate (fingerprint dedup + blocking bound the witness chain) and
/// answer consistent.
#[test]
fn cyclic_existential_tbox_terminates() {
    let onto = parse(
        "Declaration(Class(:A)) Declaration(ObjectProperty(:R)) \
         Declaration(NamedIndividual(:a)) SubClassOf(:A ObjectSomeValuesFrom(:R :A)) \
         ClassAssertion(:A :a)",
    );
    match HyperTableauEngine::check_consistency(&onto).expect("hyper run") {
        HyperResult::Satisfiable(snapshot) => {
            assert!(
                snapshot.edges.len() >= 1,
                "the forward existential must have minted at least one R-edge"
            );
            assert!(
                snapshot.node_concepts.len() >= 2,
                "at least the nominal and one witness"
            );
        }
        HyperResult::Unsatisfiable => panic!("cyclic A ⊑ ∃R.A with A(a) is consistent"),
        HyperResult::Unknown(reason) => panic!("termination/budget failure: {reason}"),
    }
}

/// Invariant I2 (freshness): two activations of the same forward-existential
/// clause mint *distinct* individuals (fresh-only — no witness reuse in M1).
#[test]
fn existential_witnesses_are_fresh_per_activation() {
    let onto = parse(
        "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(ObjectProperty(:R)) \
         Declaration(NamedIndividual(:a)) Declaration(NamedIndividual(:b)) \
         SubClassOf(:A ObjectSomeValuesFrom(:R :B)) ClassAssertion(:A :a) \
         ClassAssertion(:A :b)",
    );
    match HyperTableauEngine::check_consistency(&onto).expect("hyper run") {
        HyperResult::Satisfiable(snapshot) => {
            // Every R-edge target is a fresh individual: all distinct (I2),
            // and the two source individuals never share a witness.
            let r_edges: Vec<(usize, usize)> = snapshot
                .edges
                .iter()
                .filter(|(_, _, role)| {
                    // The snapshot publishes canonical Display forms
                    // (`http://ex.org/R`); accept the local name too so this
                    // fixture stays independent of the prefix map.
                    role == "R" || role.ends_with("/R") || role.ends_with("#R")
                })
                .map(|(from, to, _)| (*from, *to))
                .collect();
            assert!(
                r_edges.len() >= 2,
                "each activation must mint at least one witness, got {r_edges:?}"
            );
            let mut targets: Vec<usize> = r_edges.iter().map(|(_, to)| *to).collect();
            targets.sort_unstable();
            targets.dedup();
            assert_eq!(
                targets.len(),
                r_edges.len(),
                "witnesses must be pairwise distinct (I2): {r_edges:?}"
            );
            let by_source = |src: usize| -> Vec<usize> {
                r_edges
                    .iter()
                    .filter(|(from, _)| *from == src)
                    .map(|(_, to)| *to)
                    .collect()
            };
            let (a_targets, b_targets) = (by_source(1), by_source(2));
            assert!(
                !a_targets.is_empty() && !b_targets.is_empty(),
                "one witness per individual: {r_edges:?}"
            );
            assert!(
                a_targets.iter().all(|t| !b_targets.contains(t)),
                "witnesses of different activations must be distinct: {r_edges:?}"
            );
        }
        other => panic!("expected Satisfiable, got {other:?}"),
    }
}

/// Non-Horn input (a disjunction) is decided by the M2a engine — it must no
/// longer report `Unknown`. `DisjointUnion(C C1 C2)` + `ClassAssertion(C1 a)`
/// is consistent: `a` is in `C1`, so the `C2` disjunct is excluded.
#[test]
fn disjunctive_input_is_decided_not_unknown() {
    let onto = parse(
        "Declaration(Class(:C)) Declaration(Class(:C1)) Declaration(Class(:C2)) \
         Declaration(NamedIndividual(:a)) DisjointUnion(:C :C1 :C2) \
         ClassAssertion(:C1 :a)",
    );
    let result = HyperTableauEngine::check_consistency(&onto).expect("hyper run");
    assert!(
        !matches!(result, HyperResult::Unknown(_)),
        "M2a must decide disjunctive input, got {result:?}"
    );
    assert!(
        matches!(result, HyperResult::Satisfiable(_)),
        "DisjointUnion(C C1 C2) + C1(a) is consistent, got {result:?}"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// Factory: opt-in env switch (default unchanged)
// ─────────────────────────────────────────────────────────────────────────────

/// Child-process marker: only set (by the parent below) in the spawned
/// process, so the main test run never mutates its process-wide environment.
const ENV_CHILD: &str = "OXIDOWL_M1_ENV_CHILD";

/// Default factory behaviour is the traditional engine (owner ruling
/// 2026-12-01); `OXIDOWL_HYPER=1` selects the hypertableau engine (verified
/// in child processes — env vars are process-global and the suite runs
/// multi-threaded).
#[test]
fn factory_env_switch_default_traditional_hyper_opt_in() -> Result<()> {
    let onto = parse(
        "Declaration(Class(:A)) Declaration(Class(:B)) Declaration(NamedIndividual(:a)) \
         SubClassOf(:A :B) ClassAssertion(:A :a)",
    );
    let factory = TableauFactory::new(ReasonerConfig::default())?;

    if std::env::var(ENV_CHILD).is_ok() {
        // Child process: OXIDOWL_HYPER=1 was set by the parent.
        let runner = factory.create_for_consistency(&onto)?;
        assert_eq!(
            runner.engine_name(),
            "hyper",
            "OXIDOWL_HYPER=1 must select the hypertableau engine"
        );
        let mut runner = runner;
        let state = runner.run()?;
        assert!(
            runner.is_consistent(),
            "the selected engine must answer consistently for this ontology ({state:?})"
        );
        return Ok(());
    }

    // Default run: traditional, no env involved.
    assert!(
        std::env::var("OXIDOWL_HYPER").is_err(),
        "the default measurement must run without OXIDOWL_HYPER"
    );
    let runner = factory.create_for_consistency(&onto)?;
    assert_eq!(
        runner.engine_name(),
        "traditional",
        "the factory default must stay the traditional engine"
    );

    // Spawn the same test with OXIDOWL_HYPER=1 and assert the child selected
    // the hyper engine (child exit status carries the assertion result).
    let status = std::process::Command::new(std::env::current_exe()?)
        .env("OXIDOWL_HYPER", "1")
        .env(ENV_CHILD, "1")
        .arg("factory_env_switch_default_traditional_hyper_opt_in")
        .arg("--exact")
        .arg("--nocapture")
        .status()?;
    assert!(
        status.success(),
        "child process with OXIDOWL_HYPER=1 failed: {status}"
    );
    Ok(())
}

/// The explicit test-only constructor runs the hyper engine without any env
/// var, and agrees with the direct engine call.
#[test]
fn factory_explicit_hyper_constructor_agrees_with_engine() -> Result<()> {
    let onto = parse(
        "Declaration(Class(:C)) Declaration(Class(:D)) Declaration(NamedIndividual(:a)) \
         DisjointClasses(:C :D) ClassAssertion(:C :a) ClassAssertion(:D :a)",
    );
    let factory = TableauFactory::new(ReasonerConfig::default())?;
    let mut runner = factory.create_for_consistency_hyper(&onto)?;
    assert_eq!(runner.engine_name(), "hyper");
    assert!(
        !runner.is_consistent(),
        "the hyper constructor must answer the inconsistent ABox as unsatisfiable"
    );
    assert!(matches!(
        runner.run()?,
        oxidowl::core::tableau::TableauState::Unsatisfiable
    ));
    Ok(())
}

/// The explicit hyper constructor now accepts non-Horn (disjunctive) input and
/// decides it, while the default factory path (no `OXIDOWL_HYPER`) still
/// selects the traditional engine.
#[test]
fn factory_hyper_constructor_decides_non_horn() -> Result<()> {
    let onto = parse(
        "Declaration(Class(:C)) Declaration(Class(:C1)) Declaration(Class(:C2)) \
         Declaration(NamedIndividual(:a)) DisjointUnion(:C :C1 :C2) \
         ClassAssertion(:C1 :a)",
    );
    let factory = TableauFactory::new(ReasonerConfig::default())?;
    let mut runner = factory.create_for_consistency_hyper(&onto)?;
    assert_eq!(
        runner.engine_name(),
        "hyper",
        "disjunctive input must be accepted by the M2a engine"
    );
    assert!(
        runner.is_consistent(),
        "DisjointUnion(C C1 C2) + C1(a) is consistent"
    );
    let _ = runner.run()?;

    let runner = factory.create_for_consistency(&onto)?;
    assert_eq!(
        runner.engine_name(),
        "traditional",
        "the default path stays traditional"
    );
    Ok(())
}
