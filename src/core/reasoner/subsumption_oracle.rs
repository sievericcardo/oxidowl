//! Subsumption oracle seam (M3 phase 1, `docs/HYPERTABLEAU.md` §14.1).
//!
//! The reasoner asks the engine layer satisfiability questions exclusively
//! through [`SubsumptionOracle`]. Phase 1 ships the traditional implementation
//! only: [`TraditionalSubsumptionOracle`] reuses the pre-existing tableau
//! factory entry points (`create_for_subsumption`,
//! `create_algorithm_for_satisfiability`, `create_for_instance_check`) and the
//! same state→verdict mapping, so the verdicts, hierarchy and counters are
//! byte-identical to the pre-oracle code.
//!
//! Engine selection (hyper vs traditional) is deliberately **not** part of the
//! trait: it is a factory decision, so the M4 flip stays a one-line change.
//! The trait is crate-internal and never appears in the public reasoner API.
//!
//! # Absorption invariant (§14.1.5)
//!
//! Every probe is answered over the **unabsorbed** ontology passed in by the
//! caller. Absorption is an axiom-only rewriting that feeds the deterministic
//! hierarchy, never the probe input; handing the oracle an absorbed/weakened
//! `TBox` would produce false negatives (a GCI that proves `A ⊑ B` would be
//! missing). [`crate::core::reasoner::tasks::ReasoningTaskService`] therefore
//! always passes the original `&Ontology` it was given.

use crate::{
    Error, Result,
    core::{
        reasoner::{statistics::TableauCounters, tableau::TableauFactory},
        tableau::TableauState,
    },
    ontology::{ClassExpression, Individual, Ontology},
};
use std::{
    sync::{Arc, Mutex},
    time::Instant,
};

/// Three-valued verdict of a satisfiability probe.
///
/// `Unknown` is **not** an answer: the engine declined the input (fragment
/// guard) or exhausted its budget. The caller's [`DeclinePolicy`] decides what
/// happens next — it is never coerced to `Yes` or `No`.
#[allow(dead_code)] // `Unknown` is produced by the hyper engine (phase 3) and test doubles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProbeVerdict {
    /// `A ⊑ B` holds / `C` is satisfiable / `a ∈ C`.
    Yes,
    /// `A ⊑ B` does not hold / `C` is unsatisfiable / `a ∉ C`.
    No,
    /// The engine declined; carries the actionable reason (never empty).
    Unknown(String),
}

/// What a caller does with [`ProbeVerdict::Unknown`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum DeclinePolicy {
    /// Default: re-ask the identical question on the traditional engine
    /// (sound and complete) and increment `ReasoningStatistics::hyper_declines`.
    #[default]
    FallbackToTraditional,
    /// Strict: surface the decline as `Err`. Classification aborts *before*
    /// anything is cached, so no partial hierarchy can ever be served.
    #[allow(dead_code)] // exercised by the forced-decline test; phase 3 exposes it.
    Fail,
}

/// Per-probe budget.
///
/// `deadline` is how the classification loop (§14.6) will cap a single probe so
/// one slow hyper run cannot blow the `max_real_tableau_time` budget. `None` =
/// unbounded (public API callers). Phase 1's traditional engine ignores it, as
/// the pre-oracle code did.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ProbeBudget {
    /// Absolute instant after which the probe must stop. `None` = unbounded.
    #[allow(dead_code)] // threaded by phase 3; traditional probes are unbounded.
    pub deadline: Option<Instant>,
}

/// Tableau work performed by a probe, so the caller can keep
/// [`crate::core::reasoner::statistics::ReasoningStatistics`] identical to the
/// pre-oracle path (`update_tableau_stats` after every real run).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ProbeStats {
    /// Nodes created by the completed tableau.
    pub nodes: u64,
    /// Backtracking operations performed.
    pub backtracks: u64,
    /// Maximum tableau depth reached.
    pub max_depth: usize,
    /// Per-run tableau work (signature rebuilds, expansions, blocking passes)
    /// recorded once for each completed traditional probe.
    pub work: TableauCounters,
    /// Probes that stopped because their budget (the classification probe
    /// deadline, or the engine's fact/activation cap) was exhausted. Surfaced
    /// as `ClassificationCounters::real_tableau_budget_exhausted`; must stay
    /// `0` in every differential run (§14.5.4).
    pub budget_exhausted: u64,
}

impl ProbeStats {
    /// Accumulate another probe's work (`max_tableau_depth` is a maximum, not a sum).
    pub(crate) fn merge(&mut self, other: Self) {
        self.nodes += other.nodes;
        self.backtracks += other.backtracks;
        self.max_depth = self.max_depth.max(other.max_depth);
        self.work.signature_recomputations += other.work.signature_recomputations;
        self.work.expansion_iterations += other.work.expansion_iterations;
        self.work.blocking_passes += other.work.blocking_passes;
        self.budget_exhausted += other.budget_exhausted;
    }
}

/// The single seam through which the reasoner asks the engine layer
/// satisfiability questions.
///
/// Deliberately not a query API: it answers satisfiability of a configuration
/// only — classification ordering, absorption, gating and result shaping stay
/// in the reasoner layer. `&self` (not `&mut self`) so implementors can be
/// shared through an `Arc`; mutable bookkeeping uses interior mutability.
pub(crate) trait SubsumptionOracle: Send + Sync + std::fmt::Debug {
    /// `subclass ⊑ superclass` under `ontology`.
    ///
    /// The canonical subsumption entry point: it asks for the satisfiability of
    /// `subclass ⊓ ¬superclass`, shaped by
    /// `TableauBuilder::build_for_subsumption_typed` (which unfolds defined
    /// classes and pushes the probe to negation normal form first).
    fn subsumes(
        &self,
        ontology: &Ontology,
        subclass: &ClassExpression,
        superclass: &ClassExpression,
    ) -> Result<ProbeVerdict>;

    /// `class` has a model under `ontology` (§14.2 reduction).
    fn satisfiable(&self, ontology: &Ontology, class: &ClassExpression) -> Result<ProbeVerdict>;

    /// `individual ∈ class` — the `¬class` label goes on the individual's own
    /// nominal node (mirrors `build_for_instance_check_typed`).
    fn instance_of(
        &self,
        ontology: &Ontology,
        individual: &Individual,
        class: &ClassExpression,
    ) -> Result<ProbeVerdict>;

    /// Which engine actually answers — `"traditional"` / `"hyper"`, used by
    /// statistics and the factory env-switch tests.
    #[allow(dead_code)] // consumed by phase 2 engine-selection statistics/tests
    fn engine_name(&self) -> &'static str;

    /// Tableau work accumulated since the last call (default: none).
    fn take_probe_stats(&self) -> ProbeStats {
        ProbeStats::default()
    }
}

/// Traditional-tableau implementation of [`SubsumptionOracle`].
///
/// Each method is the pre-M3 body of the corresponding
/// [`crate::core::reasoner::tasks::ReasoningTaskService`] helper: build the
/// tableau through [`TableauFactory`], run it, map `Satisfiable`/`Unsatisfiable`
/// exactly as before, and treat `TableauState::Unknown` as the same
/// `Err("Tableau returned unknown result")` the helpers produced. It therefore
/// never yields [`ProbeVerdict::Unknown`].
#[derive(Debug)]
pub(crate) struct TraditionalSubsumptionOracle {
    factory: TableauFactory,
    _budget: ProbeBudget,
    stats: Mutex<ProbeStats>,
}

impl TraditionalSubsumptionOracle {
    fn new(factory: TableauFactory, budget: ProbeBudget) -> Self {
        Self {
            factory,
            _budget: budget,
            stats: Mutex::new(ProbeStats::default()),
        }
    }

    fn record(&self, nodes: usize, backtracks: usize, max_depth: usize, work: TableauCounters) {
        let mut stats = self
            .stats
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        stats.nodes += nodes as u64;
        stats.backtracks += backtracks as u64;
        stats.max_depth = stats.max_depth.max(max_depth);
        stats.work.signature_recomputations += work.signature_recomputations;
        stats.work.expansion_iterations += work.expansion_iterations;
        stats.work.blocking_passes += work.blocking_passes;
    }

    /// `TableauState::Unknown` is a real error on the traditional path, exactly
    /// as `run_tableau_*_check` returned it before M3.
    fn traditional_unknown() -> Error {
        Error::reasoning("Tableau returned unknown result")
    }
}

impl SubsumptionOracle for TraditionalSubsumptionOracle {
    fn subsumes(
        &self,
        ontology: &Ontology,
        subclass: &ClassExpression,
        superclass: &ClassExpression,
    ) -> Result<ProbeVerdict> {
        // `A ⊑ B` iff `A ⊓ ¬B` is unsatisfiable.
        let mut tableau = self
            .factory
            .create_for_subsumption(ontology, subclass, superclass)?;
        let state = tableau.run()?;
        self.record(
            tableau.get_node_count(),
            tableau.get_backtrack_count(),
            tableau.get_max_depth(),
            tableau.tableau_counters(),
        );
        match state {
            TableauState::Satisfiable => Ok(ProbeVerdict::No),
            TableauState::Unsatisfiable => Ok(ProbeVerdict::Yes),
            TableauState::Unknown => Err(Self::traditional_unknown()),
        }
    }

    fn satisfiable(&self, ontology: &Ontology, class: &ClassExpression) -> Result<ProbeVerdict> {
        // Attach the typed expression directly: `Display` of a complex class is
        // not parseable by the tableau builder (only bare IRIs / `not(<iri>)`),
        // so formatting it first produced one opaque atomic label.
        let mut tableau = self
            .factory
            .create_algorithm_for_satisfiability_typed(ontology, class)?;
        let state = tableau.run()?;
        self.record(
            tableau.get_node_count(),
            tableau.get_backtrack_count(),
            tableau.get_max_depth(),
            tableau.tableau_counters(),
        );
        match state {
            TableauState::Satisfiable => Ok(ProbeVerdict::Yes),
            TableauState::Unsatisfiable => Ok(ProbeVerdict::No),
            TableauState::Unknown => Err(Self::traditional_unknown()),
        }
    }

    fn instance_of(
        &self,
        ontology: &Ontology,
        individual: &Individual,
        class: &ClassExpression,
    ) -> Result<ProbeVerdict> {
        // `a ∈ C` iff `{a} ⊓ ¬C` is unsatisfiable.
        let mut tableau = self
            .factory
            .create_for_instance_check(ontology, individual, class)?;
        let state = tableau.run()?;
        self.record(
            tableau.get_node_count(),
            tableau.get_backtrack_count(),
            tableau.get_max_depth(),
            tableau.tableau_counters(),
        );
        match state {
            TableauState::Satisfiable => Ok(ProbeVerdict::No),
            TableauState::Unsatisfiable => Ok(ProbeVerdict::Yes),
            TableauState::Unknown => Err(Self::traditional_unknown()),
        }
    }

    fn engine_name(&self) -> &'static str {
        "traditional"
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

impl TableauFactory {
    /// Build the oracle selected by the single engine predicate.
    ///
    /// **Default: the traditional engine (owner ruling 2026-12-01,
    /// correctness-first).** The clause-driven hypertableau oracle answers
    /// only when `OXIDOWL_HYPER=1` (or `true`) opts in — the same predicate
    /// [`Self::create_for_consistency`] uses; unset, `0`, `false` or any
    /// other value keeps [`Self::traditional_subsumption_oracle`]. A probe
    /// the hyper oracle declines is re-asked on the traditional engine by
    /// [`DeclinePolicy::FallbackToTraditional`]. The caller supplies the
    /// per-probe [`ProbeBudget`] (§14.6): a classification probe deadline
    /// caps the hyper run, while public-API probes stay unbounded.
    pub(crate) fn subsumption_oracle(
        &self,
        budget: ProbeBudget,
    ) -> Result<Arc<dyn SubsumptionOracle>> {
        if Self::hyper_enabled() {
            return Ok(Arc::new(
                crate::core::tableau::hyper::HyperSubsumptionOracle::new(budget),
            ));
        }
        self.traditional_subsumption_oracle(budget)
    }

    /// The hyper engine explicitly, ignoring `OXIDOWL_HYPER` — used by the
    /// phase-3 tests and the forced-decline fixtures.
    #[cfg(test)]
    pub(crate) fn hyper_subsumption_oracle(
        &self,
        budget: ProbeBudget,
    ) -> Result<Arc<dyn SubsumptionOracle>> {
        Ok(Arc::new(
            crate::core::tableau::hyper::HyperSubsumptionOracle::new(budget),
        ))
    }

    /// The traditional engine explicitly — used by
    /// [`DeclinePolicy::FallbackToTraditional`] to re-ask a declined probe and
    /// by the oracle parity test. Must never consult the engine predicate.
    pub(crate) fn traditional_subsumption_oracle(
        &self,
        budget: ProbeBudget,
    ) -> Result<Arc<dyn SubsumptionOracle>> {
        // A fresh builder from the same config: the oracle owns its tableau
        // runs, exactly as the old task helpers built them per call.
        let factory = TableauFactory::new(self.config.clone())?;
        Ok(Arc::new(TraditionalSubsumptionOracle::new(factory, budget)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        cache::{CacheConfig, CacheManager},
        config::ReasonerConfig,
        core::reasoner::{statistics::ReasoningStatistics, tasks::ReasoningTaskService},
        ontology::{
            Axiom, Class, ClassAssertionAxiom, EquivalentClassesAxiom, IRI, Ontology,
            SubClassOfAxiom,
        },
    };

    fn class(name: &str) -> ClassExpression {
        ClassExpression::Class(Class::new(IRI::new(name)))
    }

    fn subclass_axiom(sub: &str, sup: &str) -> Axiom {
        Axiom::SubClassOf(SubClassOfAxiom {
            id: 0,
            subclass: class(sub),
            superclass: class(sup),
            annotations: Vec::new(),
        })
    }

    fn equivalent_axiom(a: &str, b: &str) -> Axiom {
        Axiom::EquivalentClasses(EquivalentClassesAxiom {
            id: 0,
            classes: vec![class(a), class(b)],
            annotations: Vec::new(),
        })
    }

    /// A ⊑ B, D ≡ E, `a : A`, `b : D`.
    fn ontology() -> Ontology {
        let a = "http://example.org/test#A";
        let b = "http://example.org/test#B";
        let d = "http://example.org/test#D";
        let e = "http://example.org/test#E";
        let mut ontology = Ontology::new();
        ontology.add_axiom(subclass_axiom(a, b));
        ontology.add_axiom(equivalent_axiom(d, e));
        ontology.add_axiom(Axiom::ClassAssertion(ClassAssertionAxiom {
            id: 0,
            class: class(a),
            individual: Individual::named(IRI::new("http://example.org/test#a")),
            annotations: Vec::new(),
        }));
        ontology.add_axiom(Axiom::ClassAssertion(ClassAssertionAxiom {
            id: 0,
            class: class(d),
            individual: Individual::named(IRI::new("http://example.org/test#b")),
            annotations: Vec::new(),
        }));
        ontology
    }

    /// The pre-M3 "direct path": build + run the tableau without the oracle.
    fn direct_verdict(
        factory: &TableauFactory,
        ontology: &Ontology,
        sub: &ClassExpression,
        sup: &ClassExpression,
    ) -> ProbeVerdict {
        let mut runner = factory
            .create_for_subsumption(ontology, sub, sup)
            .expect("build direct subsumption tableau");
        match runner.run().expect("run direct subsumption tableau") {
            TableauState::Satisfiable => ProbeVerdict::No,
            TableauState::Unsatisfiable => ProbeVerdict::Yes,
            TableauState::Unknown => panic!("direct tableau returned unknown"),
        }
    }

    fn direct_instance_verdict(
        factory: &TableauFactory,
        ontology: &Ontology,
        individual: &Individual,
        class: &ClassExpression,
    ) -> ProbeVerdict {
        let mut runner = factory
            .create_for_instance_check(ontology, individual, class)
            .expect("build direct instance tableau");
        match runner.run().expect("run direct instance tableau") {
            TableauState::Satisfiable => ProbeVerdict::No,
            TableauState::Unsatisfiable => ProbeVerdict::Yes,
            TableauState::Unknown => panic!("direct tableau returned unknown"),
        }
    }

    #[test]
    fn traditional_oracle_matches_direct_path() {
        let factory = TableauFactory::new(ReasonerConfig::default()).expect("factory");
        let ontology = ontology();
        let oracle = factory
            .traditional_subsumption_oracle(ProbeBudget::default())
            .expect("traditional oracle");

        let a = "http://example.org/test#A";
        let b = "http://example.org/test#B";
        let d = "http://example.org/test#D";
        let e = "http://example.org/test#E";

        // Subsumption pairs: told-subsumed, not-subsumed and equivalent.
        // The oracle must reproduce the pre-M3 direct path exactly — including
        // the legacy string round-trip's answers (see `ConceptLabel::parse`),
        // which M3 deliberately does not change.
        let pairs = [
            (a, b, "subsumed"),
            (b, a, "not subsumed"),
            (d, e, "equivalent forward"),
            (e, d, "equivalent backward"),
        ];

        for (sub, sup, category) in pairs {
            let sub_expr = class(sub);
            let sup_expr = class(sup);
            let oracle_verdict = oracle
                .subsumes(&ontology, &sub_expr, &sup_expr)
                .expect("oracle probe");
            assert_eq!(
                oracle_verdict,
                direct_verdict(&factory, &ontology, &sub_expr, &sup_expr),
                "oracle diverged from the direct path for the {category} pair {sub} ⊑ {sup}"
            );
        }

        // The typed instance probe is the traditional engine's genuinely
        // positive subsumption route: asserted types and the subsumption /
        // equivalence closure are materialised on the individual's nominal node.
        let individual_a = Individual::named(IRI::new("http://example.org/test#a"));
        let individual_b = Individual::named(IRI::new("http://example.org/test#b"));
        for (individual, class_name, expected, label) in [
            (&individual_a, a, ProbeVerdict::Yes, "asserted type"),
            (&individual_a, b, ProbeVerdict::Yes, "told superclass"),
            (&individual_b, e, ProbeVerdict::Yes, "equivalent class"),
            (&individual_a, d, ProbeVerdict::No, "unrelated class"),
        ] {
            let class_expr = class(class_name);
            let oracle_verdict = oracle
                .instance_of(&ontology, individual, &class_expr)
                .expect("oracle instance probe");
            assert_eq!(oracle_verdict, expected, "instance verdict for {label}");
            assert_eq!(
                oracle_verdict,
                direct_instance_verdict(&factory, &ontology, individual, &class_expr),
                "oracle instance probe diverged from the direct path for {label}"
            );
        }
    }

    #[test]
    fn traditional_oracle_reports_engine_name() {
        let factory = TableauFactory::new(ReasonerConfig::default()).expect("factory");
        let oracle = factory
            .traditional_subsumption_oracle(ProbeBudget::default())
            .expect("traditional oracle");
        assert_eq!(oracle.engine_name(), "traditional");
    }

    /// Child-process marker: only set (by the parent below) in the spawned
    /// process, so the main test run never mutates its process-wide
    /// environment (the suite is multi-threaded). The marker value carries
    /// the expected engine (`hyper` / `traditional`).
    const ORACLE_ENV_CHILD: &str = "OXIDOWL_M3_ORACLE_ENV_CHILD";

    /// Owner ruling 2026-12-01: unset → traditional (default); `1`/`true` →
    /// hyper; `0`/`false` → traditional. The pinned values are verified in
    /// child processes because the env is process-global.
    #[test]
    fn factory_oracle_default_traditional_hyper_opt_in() {
        let factory = TableauFactory::new(ReasonerConfig::default()).expect("factory");
        if let Ok(expected) = std::env::var(ORACLE_ENV_CHILD) {
            // Child process: the parent pinned OXIDOWL_HYPER and the marker
            // value carries the expected engine.
            let oracle = factory
                .subsumption_oracle(ProbeBudget::default())
                .expect("env-gated oracle");
            assert_eq!(
                oracle.engine_name(),
                expected.as_str(),
                "the pinned OXIDOWL_HYPER value must select the matching oracle"
            );
            return;
        }

        assert!(
            std::env::var("OXIDOWL_HYPER").is_err(),
            "the default measurement must run without OXIDOWL_HYPER"
        );
        let oracle = factory
            .subsumption_oracle(ProbeBudget::default())
            .expect("default oracle");
        assert_eq!(
            oracle.engine_name(),
            "traditional",
            "unset OXIDOWL_HYPER must select the traditional oracle (default)"
        );

        let test_name = "core::reasoner::subsumption_oracle::tests::\
                         factory_oracle_default_traditional_hyper_opt_in";
        for (value, expected) in [
            ("1", "hyper"),
            ("true", "hyper"),
            ("0", "traditional"),
            ("false", "traditional"),
        ] {
            let status = std::process::Command::new(std::env::current_exe().expect("test binary"))
                .env("OXIDOWL_HYPER", value)
                .env(ORACLE_ENV_CHILD, expected)
                .arg(test_name)
                .arg("--exact")
                .arg("--nocapture")
                .status()
                .expect("spawn child test");
            assert!(
                status.success(),
                "child process with OXIDOWL_HYPER={value} failed: {status}"
            );
        }
    }

    /// A test-only oracle that declines every question.
    #[derive(Debug)]
    struct DecliningOracle;

    impl SubsumptionOracle for DecliningOracle {
        fn subsumes(
            &self,
            _ontology: &Ontology,
            _subclass: &ClassExpression,
            _superclass: &ClassExpression,
        ) -> Result<ProbeVerdict> {
            Ok(ProbeVerdict::Unknown("forced decline".to_string()))
        }

        fn satisfiable(
            &self,
            _ontology: &Ontology,
            _class: &ClassExpression,
        ) -> Result<ProbeVerdict> {
            Ok(ProbeVerdict::Unknown("forced decline".to_string()))
        }

        fn instance_of(
            &self,
            _ontology: &Ontology,
            _individual: &Individual,
            _class: &ClassExpression,
        ) -> Result<ProbeVerdict> {
            Ok(ProbeVerdict::Unknown("forced decline".to_string()))
        }

        fn engine_name(&self) -> &'static str {
            "declining-stub"
        }
    }

    fn service_with_declining_oracle() -> (ReasoningTaskService, CacheManager) {
        let factory = TableauFactory::new(ReasonerConfig::default()).expect("factory");
        let mut service = ReasoningTaskService::new(factory);
        service.set_subsumption_oracle(Arc::new(DecliningOracle));
        (service, CacheManager::new(CacheConfig::default()))
    }

    #[test]
    fn fallback_reasks_traditional_on_unknown() {
        let ontology = std::sync::Arc::new(std::sync::RwLock::new(ontology()));
        let (service, mut cache) = service_with_declining_oracle();
        let mut statistics = ReasoningStatistics::new();

        let individual = Individual::named(IRI::new("http://example.org/test#a"));
        let asserted = class("http://example.org/test#A");
        let superclass = class("http://example.org/test#B");
        let unrelated = class("http://example.org/test#D");

        // Default policy is FallbackToTraditional: the traditional engine answers.
        // `a : A` is a genuinely positive instance probe, so a stub returning
        // `No` would fail this assertion — the answer can only come from the
        // traditional re-ask.
        let result = service
            .check_instance(
                &individual,
                &asserted,
                &ontology,
                &mut statistics,
                &mut cache,
            )
            .expect("fallback must re-ask the traditional engine");
        assert!(result, "a ∈ A must be re-asked and proved traditionally");
        assert_eq!(
            statistics.hyper_declines, 1,
            "a decline must be counted exactly once"
        );

        // The negative direction confirms the fallback answer is not a stub artefact.
        let result = service
            .check_instance(
                &individual,
                &superclass,
                &ontology,
                &mut statistics,
                &mut cache,
            )
            .expect("fallback must re-ask the traditional engine");
        assert!(result, "a ∈ B follows from A ⊑ B on the traditional engine");
        let result = service
            .check_instance(
                &individual,
                &unrelated,
                &ontology,
                &mut statistics,
                &mut cache,
            )
            .expect("fallback must re-ask the traditional engine");
        assert!(!result, "a ∈ D must still be false after the fallback");
        assert_eq!(statistics.hyper_declines, 3);
    }

    #[test]
    fn fail_policy_propagates_unknown_as_error() {
        let ontology = std::sync::Arc::new(std::sync::RwLock::new(ontology()));
        let (mut service, mut cache) = service_with_declining_oracle();
        service.set_decline_policy(DeclinePolicy::Fail);
        let mut statistics = ReasoningStatistics::new();

        let sub = class("http://example.org/test#A");
        let sup = class("http://example.org/test#B");

        let error = service
            .check_subsumption_expressions(&sub, &sup, &ontology, &mut statistics, &mut cache)
            .expect_err("Fail policy must propagate the decline");
        let message = error.to_string();
        assert!(
            message.contains("forced decline") || message.contains("unknown"),
            "unexpected error message: {message}"
        );
        assert_eq!(
            statistics.hyper_declines, 0,
            "Fail must not touch the fallback counter"
        );
    }
}
