//! Hyper engine implementation of [`SubsumptionOracle`] (M3 phase 3,
//! `wiki backend/oxidowl-hypertableau-design` §14.1/§14.2).
//!
//! This is the only place where a *query* is translated into an engine run.
//! The engine itself only answers satisfiability of a label configuration
//! (`HyperTableauEngine::satisfiable_of*`), exactly as the §5 contract
//! requires: classification ordering, absorption, gating and result shaping
//! stay in the reasoner layer.
//!
//! Three reductions, all on a **fresh nominal witness** (never a Root label —
//! `seeding` skips Root labels and the clash/guard checks read the store, so a
//! Root witness would answer `Satisfiable` for every query):
//!
//! * `A ⊑ B`     → `A ⊓ ¬B` on a fresh witness is unsatisfiable;
//! * `C` sat     → `C` on a fresh witness is satisfiable;
//! * `a ∈ C`     → `¬C` on the individual's *existing* nominal node is
//!   unsatisfiable (mirrors `build_for_instance_check_typed`).
//!
//! Labels are typed throughout: the witness expression is handed to the
//! seeding generator, never stringified and reparsed. The per-probe deadline
//! from [`ProbeBudget`] replaces the engine's 60 s default timeout, so one slow
//! run cannot silently blow the classification budget (§14.7 R4).

use super::engine::{HyperConfig, HyperResult, HyperTableauEngine};
use crate::Result;
use crate::core::reasoner::subsumption_oracle::{
    ProbeBudget, ProbeStats, ProbeVerdict, SubsumptionOracle,
};
use crate::ontology::{Class, ClassExpression, Individual, Ontology};
use std::sync::Mutex;
use std::time::Instant;

/// `owl:Thing` / `owl:Nothing` fast paths, mirroring `tasks::check_satisfiability`
/// and `Reasoner::is_class_satisfiable` (§14.2): a bare class expression is
/// inspected before any engine run.
fn as_named_class(expr: &ClassExpression) -> Option<&Class> {
    match expr {
        ClassExpression::Class(class) => Some(class),
        _ => None,
    }
}

/// Oracle backed by the clause-driven hypertableau engine.
#[derive(Debug)]
pub(crate) struct HyperSubsumptionOracle {
    budget: ProbeBudget,
    stats: Mutex<ProbeStats>,
}

impl HyperSubsumptionOracle {
    pub(crate) fn new(budget: ProbeBudget) -> Self {
        Self {
            budget,
            stats: Mutex::new(ProbeStats::default()),
        }
    }

    /// Engine config for this probe, or `None` when the deadline already
    /// passed (the probe must not start at all).
    fn config(&self) -> Option<HyperConfig> {
        let mut config = HyperConfig::default();
        if let Some(deadline) = self.budget.deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return None;
            }
            // §14.6: never the 60 s default on a classification probe.
            config.timeout = Some(remaining);
        }
        Some(config)
    }

    fn deadline_passed(&self) -> bool {
        self.budget
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
    }

    /// Whether an engine `Unknown` came from a budget (deadline, fact or
    /// activation cap) rather than the fragment guard. Budget exhaustion is
    /// reported separately (`counters.real_tableau_budget_exhausted`).
    fn budget_reason(reason: &str) -> bool {
        reason.starts_with("timeout after") || reason.contains("budget exceeded")
    }

    fn record(&self, budget_exhausted: bool) {
        let mut stats = self
            .stats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if budget_exhausted {
            stats.budget_exhausted += 1;
        }
    }

    fn run_fresh(&self, ontology: &Ontology, labels: &[ClassExpression]) -> Result<HyperResult> {
        // Up-front fragment pre-scan: the probe is declined before any engine
        // work when the ontology or a seeded label is outside the decided
        // fragment, so `DeclinePolicy::FallbackToTraditional` re-asks
        // immediately instead of after the probe budget is spent.
        if let Some(reason) = Self::declined(ontology, labels) {
            return Ok(HyperResult::Unknown(reason));
        }
        let Some(config) = self.config() else {
            self.record(true);
            return Ok(HyperResult::Unknown("probe deadline exhausted".to_string()));
        };
        let result = HyperTableauEngine::satisfiable_of(ontology, labels, config)?;
        if let HyperResult::Unknown(reason) = &result {
            self.record(Self::budget_reason(reason) || self.deadline_passed());
        }
        Ok(result)
    }

    fn run_individual(
        &self,
        ontology: &Ontology,
        individual: &Individual,
        labels: &[ClassExpression],
    ) -> Result<HyperResult> {
        // Same up-front decline as `run_fresh` (see the module pre-scan doc).
        if let Some(reason) = Self::declined(ontology, labels) {
            return Ok(HyperResult::Unknown(reason));
        }
        let Some(config) = self.config() else {
            self.record(true);
            return Ok(HyperResult::Unknown("probe deadline exhausted".to_string()));
        };
        let result =
            HyperTableauEngine::satisfiable_of_individual(ontology, individual, labels, config)?;
        if let HyperResult::Unknown(reason) = &result {
            self.record(Self::budget_reason(reason) || self.deadline_passed());
        }
        Ok(result)
    }

    /// The up-front fragment decline for a probe: the first unsupported
    /// construct in the ontology **or** in one of the seeded labels (the
    /// `A ⊓ ¬B` witness of a subsumption probe, the `¬C` of an instance probe).
    ///
    /// Reported as [`HyperResult::Unknown`] — a fragment decline, never a
    /// budget exhaustion, so `take_probe_stats().budget_exhausted` stays `0`.
    fn declined(ontology: &Ontology, labels: &[ClassExpression]) -> Option<String> {
        super::fragment::unsupported_ontology(ontology).or_else(|| {
            labels
                .iter()
                .find_map(super::fragment::unsupported_expression)
        })
    }
}

/// `Satisfiable` means the counter-model exists, so a subsumption/instance
/// query is **No**; `Unsatisfiable` means the entailment holds (**Yes**).
fn verdict_from_refutation(result: HyperResult) -> ProbeVerdict {
    match result {
        HyperResult::Satisfiable(_) => ProbeVerdict::No,
        HyperResult::Unsatisfiable => ProbeVerdict::Yes,
        HyperResult::Unknown(reason) => ProbeVerdict::Unknown(reason),
    }
}

/// `Satisfiable` is a positive satisfiability answer.
fn verdict_from_model(result: HyperResult) -> ProbeVerdict {
    match result {
        HyperResult::Satisfiable(_) => ProbeVerdict::Yes,
        HyperResult::Unsatisfiable => ProbeVerdict::No,
        HyperResult::Unknown(reason) => ProbeVerdict::Unknown(reason),
    }
}

impl SubsumptionOracle for HyperSubsumptionOracle {
    fn subsumes(
        &self,
        ontology: &Ontology,
        subclass: &ClassExpression,
        superclass: &ClassExpression,
    ) -> Result<ProbeVerdict> {
        // Trivial entailments need no engine run (and `¬owl:Thing` is not a
        // label the store can clash on).
        if as_named_class(superclass).is_some_and(Class::is_thing)
            || as_named_class(subclass).is_some_and(Class::is_nothing)
        {
            return Ok(ProbeVerdict::Yes);
        }
        // `A ⊑ B` iff `A ⊓ ¬B` has no model. Typed, no string round-trip.
        let witness = ClassExpression::ObjectIntersectionOf(vec![
            subclass.clone(),
            ClassExpression::ObjectComplementOf(Box::new(superclass.clone())),
        ]);
        Ok(verdict_from_refutation(
            self.run_fresh(ontology, &[witness])?,
        ))
    }

    fn satisfiable(&self, ontology: &Ontology, class: &ClassExpression) -> Result<ProbeVerdict> {
        if let Some(named) = as_named_class(class) {
            if named.is_thing() {
                return Ok(ProbeVerdict::Yes);
            }
            if named.is_nothing() {
                return Ok(ProbeVerdict::No);
            }
        }
        Ok(verdict_from_model(
            self.run_fresh(ontology, std::slice::from_ref(class))?,
        ))
    }

    fn instance_of(
        &self,
        ontology: &Ontology,
        individual: &Individual,
        class: &ClassExpression,
    ) -> Result<ProbeVerdict> {
        if as_named_class(class).is_some_and(Class::is_thing) {
            return Ok(ProbeVerdict::Yes);
        }
        // `a ∈ C` iff `{a} ⊓ ¬C` has no model; the `¬C` label goes on the
        // individual's own nominal node, never a fresh witness.
        let negated = ClassExpression::ObjectComplementOf(Box::new(class.clone()));
        Ok(verdict_from_refutation(self.run_individual(
            ontology,
            individual,
            &[negated],
        )?))
    }

    fn engine_name(&self) -> &'static str {
        "hyper"
    }

    fn take_probe_stats(&self) -> ProbeStats {
        std::mem::take(
            &mut *self
                .stats
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ontology::{
        Axiom, Class, ClassAssertionAxiom, EquivalentClassesAxiom, IRI, ObjectProperty,
        ObjectPropertyExpression, SubClassOfAxiom,
    };
    use std::time::Duration;

    const EX: &str = "http://example.org/query#";

    fn class(name: &str) -> ClassExpression {
        ClassExpression::Class(Class::new(IRI::new(&format!("{EX}{name}"))))
    }

    fn sub(sub: &str, sup: ClassExpression) -> Axiom {
        Axiom::SubClassOf(SubClassOfAxiom {
            id: 0,
            subclass: class(sub),
            superclass: sup,
            annotations: Vec::new(),
        })
    }

    fn oracle() -> HyperSubsumptionOracle {
        HyperSubsumptionOracle::new(ProbeBudget::default())
    }

    /// `A ⊑ B`, `B ⊑ C`, `D ≡ E`, `F ⊑ owl:Nothing`,
    /// `G ⊑ B ⊓ ¬B`, plus `a : A`.
    fn ontology() -> Ontology {
        let mut ontology = Ontology::new();
        ontology.add_axiom(sub("A", class("B")));
        ontology.add_axiom(sub("B", class("C")));
        ontology.add_axiom(Axiom::EquivalentClasses(EquivalentClassesAxiom {
            id: 0,
            classes: vec![class("D"), class("E")],
            annotations: Vec::new(),
        }));
        ontology.add_axiom(sub("F", ClassExpression::Class(Class::nothing())));
        ontology.add_axiom(sub(
            "G",
            ClassExpression::ObjectIntersectionOf(vec![
                class("B"),
                ClassExpression::ObjectComplementOf(Box::new(class("B"))),
            ]),
        ));
        ontology.add_axiom(Axiom::ClassAssertion(ClassAssertionAxiom {
            id: 0,
            class: class("A"),
            individual: Individual::named(IRI::new(&format!("{EX}a"))),
            annotations: Vec::new(),
        }));
        ontology
    }

    #[test]
    fn subsumption_verdicts_are_logical_not_traditional_parity() {
        let ontology = ontology();
        let oracle = oracle();

        // Told and transitive subsumption.
        assert_eq!(
            oracle
                .subsumes(&ontology, &class("A"), &class("B"))
                .unwrap(),
            ProbeVerdict::Yes
        );
        assert_eq!(
            oracle
                .subsumes(&ontology, &class("A"), &class("C"))
                .unwrap(),
            ProbeVerdict::Yes
        );
        assert_eq!(
            oracle
                .subsumes(&ontology, &class("C"), &class("A"))
                .unwrap(),
            ProbeVerdict::No
        );

        // Equivalence, both directions.
        for (sub, sup) in [("D", "E"), ("E", "D")] {
            assert_eq!(
                oracle
                    .subsumes(&ontology, &class(sub), &class(sup))
                    .unwrap(),
                ProbeVerdict::Yes,
                "{sub} ⊑ {sup} must follow from D ≡ E"
            );
        }

        // Unrelated classes.
        assert_eq!(
            oracle
                .subsumes(&ontology, &class("A"), &class("D"))
                .unwrap(),
            ProbeVerdict::No
        );

        // A subclass of owl:Nothing is empty, so it subsumes everything.
        assert_eq!(
            oracle
                .subsumes(&ontology, &class("F"), &class("D"))
                .unwrap(),
            ProbeVerdict::Yes
        );

        // `G ⊑ B ⊓ ¬B` makes G empty as well.
        assert_eq!(
            oracle
                .subsumes(&ontology, &class("G"), &class("A"))
                .unwrap(),
            ProbeVerdict::Yes
        );

        // Top/bottom fast paths (§14.2): no query label can be put on the Root
        // node, and `¬owl:Thing` is not a store-level clash.
        let thing = ClassExpression::Class(Class::thing());
        let nothing = ClassExpression::Class(Class::nothing());
        assert_eq!(
            oracle.subsumes(&ontology, &class("A"), &thing).unwrap(),
            ProbeVerdict::Yes
        );
        assert_eq!(
            oracle.subsumes(&ontology, &nothing, &class("A")).unwrap(),
            ProbeVerdict::Yes
        );
    }

    #[test]
    fn satisfiability_verdicts() {
        let ontology = ontology();
        let oracle = oracle();

        assert_eq!(
            oracle.satisfiable(&ontology, &class("A")).unwrap(),
            ProbeVerdict::Yes
        );
        assert_eq!(
            oracle
                .satisfiable(&ontology, &ClassExpression::Class(Class::thing()))
                .unwrap(),
            ProbeVerdict::Yes
        );
        assert_eq!(
            oracle
                .satisfiable(&ontology, &ClassExpression::Class(Class::nothing()))
                .unwrap(),
            ProbeVerdict::No
        );
        // `F ⊑ owl:Nothing` and `G ⊑ B ⊓ ¬B`.
        assert_eq!(
            oracle.satisfiable(&ontology, &class("F")).unwrap(),
            ProbeVerdict::No
        );
        assert_eq!(
            oracle.satisfiable(&ontology, &class("G")).unwrap(),
            ProbeVerdict::No
        );
    }

    #[test]
    fn instance_verdicts_use_the_existing_nominal() {
        let ontology = ontology();
        let oracle = oracle();
        let a = Individual::named(IRI::new(&format!("{EX}a")));

        assert_eq!(
            oracle.instance_of(&ontology, &a, &class("A")).unwrap(),
            ProbeVerdict::Yes
        );
        assert_eq!(
            oracle.instance_of(&ontology, &a, &class("B")).unwrap(),
            ProbeVerdict::Yes,
            "A ⊑ B must make the asserted A-instance a B-instance"
        );
        assert_eq!(
            oracle.instance_of(&ontology, &a, &class("D")).unwrap(),
            ProbeVerdict::No
        );
        assert_eq!(
            oracle
                .instance_of(&ontology, &a, &ClassExpression::Class(Class::thing()))
                .unwrap(),
            ProbeVerdict::Yes
        );
    }

    /// A **property chain** in a cardinality restriction is outside OWL 2 DL:
    /// the oracle must decline (never coerce to Yes/No), and the decline must
    /// be reported as a fragment decline, not budget exhaustion. (`≤2 R.C` used
    /// to be the decline probe; it is decided since E22 closed.)
    #[test]
    fn unsupported_fragment_declines_without_budget_count() {
        let property = ObjectPropertyExpression::ObjectProperty(ObjectProperty {
            iri: IRI::new(&format!("{EX}R")),
        });
        let chain = ObjectPropertyExpression::PropertyChain(vec![property.clone(), property]);
        let chained_max = ClassExpression::ObjectMaxCardinality {
            cardinality: 2,
            property: chain,
            filler: Box::new(class("C")),
        };
        let mut ontology = Ontology::new();
        ontology.add_axiom(sub("A", chained_max.clone()));
        ontology.add_axiom(sub("A", class("B")));

        let oracle = oracle();
        let verdict = oracle
            .subsumes(&ontology, &class("A"), &class("B"))
            .unwrap();
        assert!(
            matches!(verdict, ProbeVerdict::Unknown(_)),
            "a chain cardinality must decline, got {verdict:?}"
        );
        assert_eq!(oracle.take_probe_stats().budget_exhausted, 0);
    }

    #[test]
    fn negated_composite_witness_declines_instead_of_answering() {
        let mut ontology = Ontology::new();
        ontology.add_axiom(sub("A", class("B")));
        let oracle = oracle();
        // `A ⊑ (B ⊓ ¬B)` is false for a satisfiable A, but the witness
        // `A ⊓ ¬(B ⊓ ¬B)` is a negated intersection the engine does not
        // expand; a silent `No` would be right here but wrong in general, so
        // the oracle must decline and let the traditional fallback answer.
        let negative_intersection = ClassExpression::ObjectIntersectionOf(vec![
            class("B"),
            ClassExpression::ObjectComplementOf(Box::new(class("B"))),
        ]);
        let verdict = oracle
            .subsumes(&ontology, &class("A"), &negative_intersection)
            .unwrap();
        assert!(
            matches!(verdict, ProbeVerdict::Unknown(_)),
            "a negated composite witness must decline, got {verdict:?}"
        );
    }

    #[test]
    fn elapsed_deadline_declines_and_counts_budget_exhaustion() {
        let oracle = HyperSubsumptionOracle::new(ProbeBudget {
            deadline: Some(Instant::now() - Duration::from_millis(1)),
        });
        let ontology = ontology();
        let verdict = oracle
            .subsumes(&ontology, &class("A"), &class("B"))
            .unwrap();
        assert!(matches!(verdict, ProbeVerdict::Unknown(_)));
        assert_eq!(
            oracle.take_probe_stats().budget_exhausted,
            1,
            "an exhausted probe deadline must be counted"
        );
    }
}
