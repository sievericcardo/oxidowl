//! Basic reasoning tasks
//!
//! This module implements fundamental reasoning operations like consistency checking,
//! satisfiability testing, and subsumption checking.

use crate::{
    Error, Result,
    cache::CacheManager,
    core::{
        lock_helpers::read_lock,
        reasoner::{
            datatype_validation::DatatypeValidator,
            statistics::ReasoningStatistics,
            subsumption_oracle::{
                DeclinePolicy, ProbeBudget, ProbeStats, ProbeVerdict, SubsumptionOracle,
            },
            tableau::{TableauAlgorithmInstance, TableauFactory},
        },
        tableau::TableauState,
    },
    ontology::{
        Axiom, ClassAssertionAxiom, ClassExpression, DataPropertyAssertionAxiom,
        DataPropertyExpression, DifferentIndividualsAxiom, Individual, Literal,
        ObjectPropertyAssertionAxiom, ObjectPropertyExpression, ObjectPropertyRangeAxiom,
        OntologyRef, SameIndividualAxiom,
    },
};
use log::{debug, info};
use std::{
    collections::HashSet,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Instant,
};

/// Service for basic reasoning operations (consistency, satisfiability, subsumption)
#[derive(Debug)]
pub struct ReasoningTaskService {
    pub tableau_factory: TableauFactory,
    /// What to do when the subsumption oracle declines a probe.
    decline_policy: DeclinePolicy,
    /// Whether the once-per-service decline warning was already logged.
    decline_warned: AtomicBool,
    /// Per-probe budget handed to the oracle. The classification phase-3 loop
    /// sets a deadline (§14.6); everything else keeps the unbounded default.
    probe_budget: Mutex<ProbeBudget>,
    /// Probes that exhausted that budget since the last
    /// [`Self::take_probe_budget_exhausted`] read. Folded into
    /// `ClassificationCounters::real_tableau_budget_exhausted`.
    probe_budget_exhausted: AtomicU64,
    /// Test-only oracle override for the forced-decline policy tests.
    #[cfg(test)]
    oracle_override: Option<Arc<dyn SubsumptionOracle>>,
}

impl ReasoningTaskService {
    /// Create a new reasoning task service
    #[must_use]
    pub fn new(tableau_factory: TableauFactory) -> Self {
        Self {
            tableau_factory,
            decline_policy: DeclinePolicy::default(),
            decline_warned: AtomicBool::new(false),
            probe_budget: Mutex::new(ProbeBudget::default()),
            probe_budget_exhausted: AtomicU64::new(0),
            #[cfg(test)]
            oracle_override: None,
        }
    }

    /// Set the budget applied to every subsequent oracle probe.
    ///
    /// The classification phase-3 loop sets `deadline = phase3_start +
    /// max_real_tableau_time` and restores the default afterwards (§14.6).
    pub(crate) fn set_probe_budget(&self, budget: ProbeBudget) {
        *self
            .probe_budget
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = budget;
    }

    fn probe_budget(&self) -> ProbeBudget {
        *self
            .probe_budget
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Take the number of probes that exhausted the per-probe budget since the
    /// last read (classification reads this after phase 3).
    pub(crate) fn take_probe_budget_exhausted(&self) -> u64 {
        self.probe_budget_exhausted.swap(0, Ordering::Relaxed)
    }

    /// Override the oracle with a test double (forced-decline tests).
    #[cfg(test)]
    pub(crate) fn set_subsumption_oracle(&mut self, oracle: Arc<dyn SubsumptionOracle>) {
        self.oracle_override = Some(oracle);
    }

    /// Select the decline policy (`Fail` is test-only in M3 phase 1).
    #[cfg(test)]
    pub(crate) fn set_decline_policy(&mut self, policy: DeclinePolicy) {
        self.decline_policy = policy;
    }

    /// The oracle serving this task service.
    ///
    /// Production: constructed from the factory, which owns the engine
    /// predicate (`OXIDOWL_HYPER`). Tests may inject a stub.
    fn subsumption_oracle(&self) -> Result<Arc<dyn SubsumptionOracle>> {
        #[cfg(test)]
        if let Some(oracle) = &self.oracle_override {
            return Ok(Arc::clone(oracle));
        }
        self.tableau_factory.subsumption_oracle(self.probe_budget())
    }

    /// The traditional engine explicitly, for `DeclinePolicy::FallbackToTraditional`.
    fn traditional_subsumption_oracle(&self) -> Result<Arc<dyn SubsumptionOracle>> {
        self.tableau_factory
            .traditional_subsumption_oracle(self.probe_budget())
    }

    /// Map an oracle verdict to a boolean, applying the decline policy.
    ///
    /// `Unknown` is never coerced to `Yes`/`No`: `FallbackToTraditional`
    /// re-asks the identical question on the traditional engine (counting the
    /// decline), `Fail` propagates an `Err`. A real `Err` from the engine is
    /// never masked by the fallback.
    fn resolve_verdict(
        &self,
        statistics: &mut ReasoningStatistics,
        operation: &str,
        verdict: ProbeVerdict,
        stats: &mut ProbeStats,
        reask: impl FnOnce() -> Result<(ProbeVerdict, ProbeStats)>,
    ) -> Result<bool> {
        self.probe_budget_exhausted
            .fetch_add(stats.budget_exhausted, Ordering::Relaxed);
        match verdict {
            ProbeVerdict::Yes => Ok(true),
            ProbeVerdict::No => Ok(false),
            ProbeVerdict::Unknown(reason) => match self.decline_policy {
                DeclinePolicy::FallbackToTraditional => {
                    statistics.increment_hyper_declines();
                    if !self.decline_warned.swap(true, Ordering::Relaxed) {
                        log::warn!(
                            "Subsumption oracle declined a {operation} probe ({reason}); \
                             re-asking the traditional engine"
                        );
                    }
                    let (fallback_verdict, fallback_stats) = reask()?;
                    self.probe_budget_exhausted
                        .fetch_add(fallback_stats.budget_exhausted, Ordering::Relaxed);
                    stats.merge(fallback_stats);
                    match fallback_verdict {
                        ProbeVerdict::Yes => Ok(true),
                        ProbeVerdict::No => Ok(false),
                        ProbeVerdict::Unknown(reason) => Err(Error::reasoning(format!(
                            "traditional engine also declined the {operation} probe: {reason}"
                        ))),
                    }
                }
                DeclinePolicy::Fail => Err(Error::reasoning(format!(
                    "{operation} probe declined: {reason}"
                ))),
            },
        }
    }

    /// Check if the ontology is consistent
    pub fn check_consistency(
        &self,
        ontology: &OntologyRef,
        statistics: &mut ReasoningStatistics,
        cache: &mut CacheManager,
    ) -> Result<bool> {
        let start_time = Instant::now();
        statistics.increment_consistency_checks();

        info!("Checking ontology consistency");

        // Check cache first
        if let Some(cached_result) = cache.get_consistency_result(ontology) {
            debug!("Consistency result found in cache");
            return Ok(cached_result);
        }

        let ontology_guard = read_lock(ontology, "tasks: reading ontology for consistency check")?;

        // Build tableau for consistency checking
        let tableau = self
            .tableau_factory
            .create_algorithm_instance(&ontology_guard)?;

        // Run tableau algorithm
        let result = self.run_tableau_consistency_check(tableau, statistics)?;

        // Cache the result
        cache.cache_consistency_result(ontology, result);

        let reasoning_time = start_time.elapsed();
        statistics.add_reasoning_time(reasoning_time);

        info!("Consistency check completed in {reasoning_time:?}: {result}");
        Ok(result)
    }

    /// Check if a class is satisfiable (unbounded — every caller except the
    /// F-32 sweep wants the full tableau).
    pub fn check_satisfiability(
        &self,
        class_iri: &str,
        ontology: &OntologyRef,
        statistics: &mut ReasoningStatistics,
        cache: &mut CacheManager,
    ) -> Result<bool> {
        self.check_satisfiability_with_deadline(class_iri, ontology, statistics, cache, None)
    }

    /// Check if a class is satisfiable, aborting the tableau after `deadline`.
    ///
    /// `Some(d)` makes the *traditional* build carry `TableauConfig::timeout`,
    /// which the executor checks on every expansion iteration and turns into
    /// `TableauState::Unknown` → `Err`. That is the bound the F-32
    /// unsatisfiable-class sweep needs: an aborted probe is **incomplete, never
    /// wrong** — the caller leaves the class unflagged, so a
    /// `C ⊑ owl:Nothing` edge can still only come from a proven verdict.
    ///
    /// The typed oracle path is left untouched: `ProbeBudget::deadline` is
    /// what the hyper engine honours there (and the traditional oracle has
    /// always ignored it — pre-existing, documented on the field).
    pub fn check_satisfiability_with_deadline(
        &self,
        class_iri: &str,
        ontology: &OntologyRef,
        statistics: &mut ReasoningStatistics,
        cache: &mut CacheManager,
        deadline: Option<std::time::Duration>,
    ) -> Result<bool> {
        let start_time = Instant::now();
        statistics.increment_satisfiability_checks();

        info!("Checking satisfiability of class: {class_iri}");

        // Handle special OWL classes
        if class_iri.contains("owl#Thing") {
            return Ok(true); // owl:Thing is always satisfiable
        }
        if class_iri.contains("owl#Nothing") {
            return Ok(false); // owl:Nothing is always unsatisfiable
        }

        // Check cache first
        let class_expr = self.parse_class_expression(class_iri);
        if let Some(expr) = &class_expr
            && let Some(cached_result) = cache.get_satisfiability_result(expr)
        {
            debug!("Satisfiability result found in cache for: {class_iri}");
            return Ok(cached_result);
        }

        let ontology_guard =
            read_lock(ontology, "tasks: reading ontology for satisfiability check")?;

        let result = if let Some(expr) = class_expr
            .as_ref()
            // Only the canonical Display form is safe to hand to the oracle:
            // the legacy path parsed the caller's raw string, and inputs such as
            // `<IRI>` or a non-owl `…#Thing` would otherwise normalise
            // differently and change the verdict. Those keep the legacy path.
            .filter(|expr| format!("{expr}") == class_iri.trim())
        {
            let oracle = self.subsumption_oracle()?;
            let verdict = oracle.satisfiable(&ontology_guard, expr)?;
            let mut probe_stats = oracle.take_probe_stats();
            let result = self.resolve_verdict(
                statistics,
                "satisfiability",
                verdict,
                &mut probe_stats,
                || {
                    let traditional = self.traditional_subsumption_oracle()?;
                    let verdict = traditional.satisfiable(&ontology_guard, expr)?;
                    Ok((verdict, traditional.take_probe_stats()))
                },
            )?;
            statistics.update_tableau_stats(
                probe_stats.nodes,
                probe_stats.backtracks,
                probe_stats.max_depth,
                probe_stats.work,
            );
            result
        } else {
            // No typed expression for the oracle: preserve the legacy string path
            // verbatim so unparseable inputs behave exactly as before M3.
            let build_start = Instant::now();
            let tableau = if let Some(budget) = deadline {
                // Budgeted probe (F-32 sweep). The executor polls
                // `TableauConfig::timeout` inside its expansion loop and flips to
                // `Unknown`, which `run_tableau_satisfiability_check` turns into
                // `Err`. Same builder, same witness — only the abort bound differs.
                let mut built = self
                    .tableau_factory
                    .tableau_builder()
                    .build_for_satisfiability(&ontology_guard, class_iri)?;
                built.config.timeout = Some(budget);
                debug!("satisfiability probe budgeted at {budget:?} for {class_iri:?}");
                TableauAlgorithmInstance::new(built)
            } else {
                self.tableau_factory
                    .create_algorithm_for_satisfiability(&ontology_guard, class_iri)?
            };
            let build_elapsed = build_start.elapsed();
            let run_start = Instant::now();
            let verdict = self.run_tableau_satisfiability_check(tableau, statistics)?;
            debug!(
                "satisfiability probe {class_iri:?}: build {build_elapsed:?} / run {:?}",
                run_start.elapsed()
            );
            verdict
        };

        // Cache the result
        if let Some(class_expr) = class_expr {
            cache.cache_satisfiability_result(class_expr, result);
        }

        let reasoning_time = start_time.elapsed();
        statistics.add_reasoning_time(reasoning_time);

        info!("Satisfiability check for {class_iri} completed in {reasoning_time:?}: {result}");
        Ok(result)
    }

    /// Check if an individual is an instance of a class
    pub fn check_instance(
        &self,
        individual: &Individual,
        class_expr: &ClassExpression,
        ontology: &OntologyRef,
        statistics: &mut ReasoningStatistics,
        cache: &mut CacheManager,
    ) -> Result<bool> {
        let start_time = Instant::now();

        info!("Checking instance relationship");

        // Check cache first
        if let Some(cached_result) = cache.get_instance_result(individual, class_expr) {
            debug!("Instance result found in cache");
            return Ok(cached_result);
        }

        let ontology_guard = read_lock(ontology, "tasks: reading ontology for instance check")?;

        // Told data-value witness: `n` pairwise distinct values already sit in
        // the ABox, so `≥n P.D` (or `∃P.D`) holds regardless of what the
        // tableau does with data successors. Cheap, purely syntactic and only
        // ever answers `true` where the entailment is already provable.
        if self.told_data_witnesses_instance(individual, class_expr, &ontology_guard) {
            let reasoning_time = start_time.elapsed();
            statistics.add_reasoning_time(reasoning_time);
            return Ok(true);
        }

        let oracle = self.subsumption_oracle()?;
        let verdict = oracle.instance_of(&ontology_guard, individual, class_expr)?;
        let mut probe_stats = oracle.take_probe_stats();
        let result =
            self.resolve_verdict(statistics, "instance", verdict, &mut probe_stats, || {
                let traditional = self.traditional_subsumption_oracle()?;
                let verdict = traditional.instance_of(&ontology_guard, individual, class_expr)?;
                Ok((verdict, traditional.take_probe_stats()))
            })?;
        statistics.update_tableau_stats(
            probe_stats.nodes,
            probe_stats.backtracks,
            probe_stats.max_depth,
            probe_stats.work,
        );

        // Cache the result
        cache.store_instance_result(individual.clone(), class_expr.clone(), result);

        let reasoning_time = start_time.elapsed();
        statistics.add_reasoning_time(reasoning_time);

        info!("Instance check completed in {reasoning_time:?}: {result}");
        Ok(result)
    }

    /// Check subsumption between two class expressions
    pub fn check_subsumption_expressions(
        &self,
        subclass: &ClassExpression,
        superclass: &ClassExpression,
        ontology: &OntologyRef,
        statistics: &mut ReasoningStatistics,
        cache: &mut CacheManager,
    ) -> Result<bool> {
        let start_time = Instant::now();
        statistics.increment_subsumption_checks();

        // Check cache first
        if let Some(cached_result) = cache.get_subsumption_result(subclass, superclass) {
            return Ok(cached_result);
        }

        let ontology_guard = read_lock(
            ontology,
            "tasks: reading ontology for subsumption expressions check",
        )?;

        // The oracle answers over the *unabsorbed* ontology (the caller's `T`),
        // never an absorbed/rewritten clause set (docs/HYPERTABLEAU.md §14.1.5).
        //
        // `A ⊑ B` iff `A ⊓ ¬B` is unsatisfiable — the probe itself is shaped,
        // unfolded and put in negation normal form by
        // `TableauBuilder::build_for_subsumption_typed` (see
        // `TableauBuilder::normalise_probe`), so this call site stays a plain
        // reduction.
        let oracle = self.subsumption_oracle()?;
        let verdict = oracle.subsumes(&ontology_guard, subclass, superclass)?;
        let mut probe_stats = oracle.take_probe_stats();
        let result =
            self.resolve_verdict(statistics, "subsumption", verdict, &mut probe_stats, || {
                let traditional = self.traditional_subsumption_oracle()?;
                let verdict = traditional.subsumes(&ontology_guard, subclass, superclass)?;
                Ok((verdict, traditional.take_probe_stats()))
            })?;
        statistics.update_tableau_stats(
            probe_stats.nodes,
            probe_stats.backtracks,
            probe_stats.max_depth,
            probe_stats.work,
        );

        // Store in cache
        cache.cache_subsumption_result(subclass.clone(), superclass.clone(), result);

        let reasoning_time = start_time.elapsed();
        statistics.add_reasoning_time(reasoning_time);

        Ok(result)
    }

    /// Check if an axiom is entailed by the ontology
    pub fn check_entailment(
        &self,
        axiom: &crate::ontology::Axiom,
        ontology: &OntologyRef,
        statistics: &mut ReasoningStatistics,
        cache: &mut CacheManager,
    ) -> Result<bool> {
        let start_time = Instant::now();

        info!("Checking axiom entailment");

        let ontology_guard = read_lock(ontology, "tasks: reading ontology for entailment check")?;

        // Fast path: an axiom literally present in the ontology is entailed. This
        // is never the *sole* test — the semantic checks below run for every
        // axiom type even when the axiom is absent.
        if ontology_guard.axioms().contains(axiom) {
            return Ok(true);
        }
        // Content fast path (ids are parser-minted from a process-wide
        // counter, so a conclusion re-parsed from its own file never compares
        // equal via `PartialEq`). For the presence-answered types — a user-IRI
        // `Declaration`, an SWRL `Rule` — content equality *is* the semantics;
        // for annotation axioms it is only an optimisation, since
        // `check_property_axiom_entailment` answers those vacuously anyway
        // (OWL 2 gives annotations no formal semantics).
        if matches!(
            axiom,
            Axiom::Declaration(_)
                | Axiom::AnnotationAssertion(_)
                | Axiom::SubAnnotationPropertyOf(_)
                | Axiom::AnnotationPropertyDomain(_)
                | Axiom::AnnotationPropertyRange(_)
                | Axiom::Rule(_)
        ) {
            let want = axiom.content_key();
            if ontology_guard
                .axioms()
                .iter()
                .any(|a| a.content_key() == want)
            {
                return Ok(true);
            }
        }
        drop(ontology_guard);

        let result = self.check_entailment_semantic(axiom, ontology, statistics, cache)?;

        let reasoning_time = start_time.elapsed();
        statistics.add_reasoning_time(reasoning_time);

        info!("Entailment check completed in {reasoning_time:?}: {result}");
        Ok(result)
    }

    /// Semantic entailment for every axiom type (workstream A7).
    ///
    /// Strategy per axiom type:
    /// - **Typed tableau reduction** (O ⊨ α iff O ⊓ ¬α is inconsistent): used for
    ///   `SubClassOf` / `ClassAssertion` (via the existing subsumption / instance
    ///   checks) and `EquivalentClasses` (mutual subsumption).
    /// - **Completed-tableau closure checks**: property-characteristic and
    ///   assertion entailments are answered by running the tableau over a
    ///   *witness-augmented* copy of the ontology and inspecting the materialised
    ///   closure. For `SubObjectPropertyOf`, `Transitive`, `Symmetric`,
    ///   `Reflexive`, `ObjectPropertyDomain/Range` the witness creates a fresh
    ///   edge/individual so the check is non-vacuous; the `RBox` pass (A5) then
    ///   materialises the required closure iff the axiom is entailed.
    /// - **Consistency reductions** (witness + contradiction): `Asymmetric`,
    ///   `Irreflexive`, `Functional`, `InverseFunctional`,
    ///   `DisjointObjectProperties`, `DifferentIndividuals` are answered by
    ///   adding witnesses that would clash iff the axiom is *not* entailed.
    /// - **Assertion closure**: `ObjectPropertyAssertion`,
    ///   `DataPropertyAssertion`, negative assertions and `SameIndividual` are
    ///   answered over the completed tableau's edge set / nominal merges.
    /// - **Data-property hierarchy closure**: `SubDataPropertyOf`,
    ///   `EquivalentDataProperties`, `DisjointDataProperties`,
    ///   `DataPropertyDomain/Range`, `FunctionalDataProperty` use the transitive
    ///   closure of the asserted data-property hierarchy (OWL 2 DL has no data
    ///   property chains, inverses or non-RBox role axioms, so the asserted
    ///   hierarchy closure is complete for these).
    /// - **`HasKey` / non-logical axioms**: presence-only (fast path).
    pub fn check_entailment_semantic(
        &self,
        axiom: &Axiom,
        ontology: &OntologyRef,
        statistics: &mut ReasoningStatistics,
        cache: &mut CacheManager,
    ) -> Result<bool> {
        match axiom {
            Axiom::SubClassOf(subclass_axiom) => {
                // Check if subclass ⊑ superclass is entailed (typed path, no string round-trip)
                self.check_subsumption_expressions(
                    &subclass_axiom.subclass,
                    &subclass_axiom.superclass,
                    ontology,
                    statistics,
                    cache,
                )
            }
            Axiom::ClassAssertion(class_assertion) => {
                // Check if individual ∈ class is entailed
                self.check_instance(
                    &class_assertion.individual,
                    &class_assertion.class,
                    ontology,
                    statistics,
                    cache,
                )
            }
            Axiom::EquivalentClasses(eq) => {
                // O ⊨ EquivalentClasses([C1..Cn]) iff every pair is mutually subsumed.
                for i in 0..eq.classes.len() {
                    for j in (i + 1)..eq.classes.len() {
                        if !self.check_subsumption_expressions(
                            &eq.classes[i],
                            &eq.classes[j],
                            ontology,
                            statistics,
                            cache,
                        )? {
                            return Ok(false);
                        }
                        if !self.check_subsumption_expressions(
                            &eq.classes[j],
                            &eq.classes[i],
                            ontology,
                            statistics,
                            cache,
                        )? {
                            return Ok(false);
                        }
                    }
                }
                Ok(true)
            }
            // F-07: O ⊨ DisjointClasses([C1..Cn]) iff every pair Cᵢ ⊓ Cⱼ is
            // unsatisfiable — reduced to the existing witness-consistency
            // oracle (`O ∪ {w : Cᵢ ⊓ Cⱼ}` inconsistent), one run per pair.
            // An inconsistent premise makes every pair clash, i.e. entails the
            // axiom vacuously — correct.
            Axiom::DisjointClasses(disjoint) => {
                let guard = read_lock(
                    ontology,
                    "tasks: reading ontology for DisjointClasses entailment",
                )?;
                for i in 0..disjoint.classes.len() {
                    for j in (i + 1)..disjoint.classes.len() {
                        // Counting clash first: two classes that force more
                        // distinct `P`-values than an upper bound allows make
                        // their intersection unsatisfiable without asking the
                        // tableau, which does not count data successors
                        // (`WebOnt-I5.21-002`).
                        if self.data_value_conflict(
                            &guard,
                            &disjoint.classes[i],
                            &disjoint.classes[j],
                        ) {
                            continue;
                        }
                        let intersection = ClassExpression::ObjectIntersectionOf(vec![
                            disjoint.classes[i].clone(),
                            disjoint.classes[j].clone(),
                        ]);
                        let witness = self.class_assertion(self.fresh_individual(), intersection);
                        if !self.is_inconsistent_with(&guard, &[witness])? {
                            return Ok(false);
                        }
                    }
                }
                Ok(true)
            }
            // F-07: O ⊨ DisjointUnion(C, [C1..Cn]) iff (1) every pair of
            // members is disjoint (same reduction as above), (2) each member
            // is a subclass of C, and (3) the coverage half C ⊑ C1 ⊔ … ⊔ Cn —
            // probed as `C ⊓ ¬C1 ⊓ … ⊓ ¬Cn` being unsatisfiable, which needs
            // the F-06 disjunctive coverage to clash on every branch.
            Axiom::DisjointUnion(union) => {
                let guard = read_lock(
                    ontology,
                    "tasks: reading ontology for DisjointUnion entailment",
                )?;
                let members = &union.disjoint_classes;
                for i in 0..members.len() {
                    for j in (i + 1)..members.len() {
                        let intersection = ClassExpression::ObjectIntersectionOf(vec![
                            members[i].clone(),
                            members[j].clone(),
                        ]);
                        let witness = self.class_assertion(self.fresh_individual(), intersection);
                        if !self.is_inconsistent_with(&guard, &[witness])? {
                            return Ok(false);
                        }
                    }
                }
                // Membership half: every Ci ⊑ C.
                for member in members {
                    if !self.check_subsumption_expressions(
                        member,
                        &union.class,
                        ontology,
                        statistics,
                        cache,
                    )? {
                        return Ok(false);
                    }
                }
                // Coverage half: C ⊓ ¬C1 ⊓ … ⊓ ¬Cn must be unsatisfiable.
                let mut operands = Vec::with_capacity(members.len() + 1);
                operands.push(union.class.clone());
                for member in members {
                    operands.push(ClassExpression::ObjectComplementOf(Box::new(
                        member.clone(),
                    )));
                }
                let coverage_probe = ClassExpression::ObjectIntersectionOf(operands);
                let witness = self.class_assertion(self.fresh_individual(), coverage_probe);
                Ok(self.is_inconsistent_with(&guard, &[witness])?)
            }
            _ => self.check_property_axiom_entailment(axiom, ontology),
        }
    }

    /// Semantic entailment for property / individual / data axioms that cannot be
    /// reduced to the existing typed subsumption / instance checks.
    fn check_property_axiom_entailment(
        &self,
        axiom: &Axiom,
        ontology: &OntologyRef,
    ) -> Result<bool> {
        match axiom {
            // ── Object property axioms ────────────────────────────────────
            Axiom::SubObjectPropertyOf(a) => {
                self.entails_sub_object_property(&a.sub_property, &a.super_property, ontology)
            }
            Axiom::EquivalentObjectProperties(a) => {
                // Mutual sub-property in both directions for every pair.
                for i in 0..a.properties.len() {
                    for j in (i + 1)..a.properties.len() {
                        if !self.entails_sub_object_property(
                            &a.properties[i],
                            &a.properties[j],
                            ontology,
                        )? {
                            return Ok(false);
                        }
                        if !self.entails_sub_object_property(
                            &a.properties[j],
                            &a.properties[i],
                            ontology,
                        )? {
                            return Ok(false);
                        }
                    }
                }
                Ok(true)
            }
            Axiom::TransitiveObjectProperty(a) => self.entails_transitive(&a.property, ontology),
            Axiom::SymmetricObjectProperty(a) => self.entails_symmetric(&a.property, ontology),
            Axiom::ReflexiveObjectProperty(a) => self.entails_reflexive(&a.property, ontology),
            Axiom::AsymmetricObjectProperty(a) => self.entails_asymmetric(&a.property, ontology),
            Axiom::IrreflexiveObjectProperty(a) => self.entails_irreflexive(&a.property, ontology),
            Axiom::FunctionalObjectProperty(a) => self.entails_functional(&a.property, ontology),
            Axiom::InverseFunctionalObjectProperty(a) => {
                self.entails_inverse_functional(&a.property, ontology)
            }
            Axiom::DisjointObjectProperties(a) => {
                self.entails_disjoint_object_properties(&a.properties, ontology)
            }
            Axiom::InverseObjectProperties(a) => {
                self.entails_inverse_pair(&a.property1, &a.property2, ontology)
            }
            Axiom::ObjectPropertyDomain(a) => {
                self.entails_object_domain(&a.property, &a.domain, ontology)
            }
            Axiom::ObjectPropertyRange(a) => {
                self.entails_object_range(&a.property, &a.range, ontology)
            }
            // ── Data property axioms ──────────────────────────────────────
            Axiom::SubDataPropertyOf(a) => {
                self.entails_sub_data_property(&a.sub_property, &a.super_property, ontology)
            }
            Axiom::EquivalentDataProperties(a) => {
                for i in 0..a.properties.len() {
                    for j in (i + 1)..a.properties.len() {
                        if !self.entails_sub_data_property(
                            &a.properties[i],
                            &a.properties[j],
                            ontology,
                        )? {
                            return Ok(false);
                        }
                        if !self.entails_sub_data_property(
                            &a.properties[j],
                            &a.properties[i],
                            ontology,
                        )? {
                            return Ok(false);
                        }
                    }
                }
                Ok(true)
            }
            Axiom::DisjointDataProperties(a) => {
                self.entails_disjoint_data_properties(&a.properties, ontology)
            }
            Axiom::DataPropertyDomain(a) => {
                self.entails_data_domain(&a.property, &a.domain, ontology)
            }
            Axiom::DataPropertyRange(a) => self.entails_data_range(&a.property, &a.range, ontology),
            Axiom::FunctionalDataProperty(a) => self.entails_functional_data(&a.property, ontology),
            // ── Individual axioms ─────────────────────────────────────────
            Axiom::SameIndividual(a) => self.entails_same_individual(&a.individuals, ontology),
            Axiom::DifferentIndividuals(a) => {
                self.entails_different_individuals(&a.individuals, ontology)
            }
            Axiom::ObjectPropertyAssertion(a) => {
                self.entails_object_property_assertion(a, ontology)
            }
            Axiom::DataPropertyAssertion(a) => self.entails_data_property_assertion(a, ontology),
            Axiom::NegativeObjectPropertyAssertion(a) => {
                self.entails_negative_object_property_assertion(a, ontology)
            }
            Axiom::NegativeDataPropertyAssertion(a) => {
                self.entails_negative_data_property_assertion(a, ontology)
            }
            // ── Non-logical axioms ─────────────────────────────────────────
            //
            // A `Declaration` of OWL 2 *built-in* vocabulary is entailed by
            // every ontology: `owl:Thing`, `owl:Nothing` and the RDF/RDFS/OWL
            // vocabulary are in the signature of every OWL 2 ontology by
            // definition, so no support in `O` is required. HermiT agrees
            // (`empty ⊨ Declaration(owl:Thing)` = `true`), and the W3C
            // `Declaration` conclusions of `I5.2-002`, `I5.24-003` and
            // `Consistent-but-all-unsat` are exactly these built-ins.
            Axiom::Declaration(d) => {
                if Self::entity_is_builtin(&d.entity) {
                    return Ok(true);
                }
                // User IRIs: content presence (ids are parser-minted, so an
                // equal declaration re-parsed from its own file still counts).
                let guard =
                    read_lock(ontology, "tasks: reading ontology for declaration presence")?;
                let want = axiom.content_key();
                Ok(guard.axioms().iter().any(|a| a.content_key() == want))
            }
            // Annotation axioms are *vacuously* entailed: OWL 2 gives
            // annotations no formal semantics, so every interpretation of `O`
            // satisfies them. HermiT's `--checkEntailment` agrees — it answers
            // `true` for an absent, re-valued or re-subjected annotation — and
            // the W3C corpus relies on it: `WebOnt-miscellaneous-302-Direct`
            // concludes `a prop "bar"` from a premise that only asserts
            // `a prop "foo"`, and `WebOnt-I4.6-005-Direct` /
            // `-equivalentClass-008-Direct` / `-sameAs-001` move the *subject*
            // of the annotation.
            Axiom::AnnotationAssertion(_)
            | Axiom::SubAnnotationPropertyOf(_)
            | Axiom::AnnotationPropertyDomain(_)
            | Axiom::AnnotationPropertyRange(_) => Ok(true),
            // SWRL rules *do* have semantics (OWL 2 RL), so they keep content
            // presence: an equal rule in `O` is entailed, an absent one is not.
            Axiom::Rule(_) => {
                let guard = read_lock(ontology, "tasks: reading ontology for rule presence")?;
                let want = axiom.content_key();
                Ok(guard.axioms().iter().any(|a| a.content_key() == want))
            }
            // F-11: a DatatypeDefinition is entailed iff the identical
            // defining range is already present; a *stronger* definition
            // (one whose range implies this one) is future work — start with
            // content presence and say so in the debug log.
            Axiom::DatatypeDefinition(_) => {
                let guard = read_lock(
                    ontology,
                    "tasks: reading ontology for DatatypeDefinition entailment",
                )?;
                let want = axiom.content_key();
                let present = guard.axioms().iter().any(|a| a.content_key() == want);
                if !present {
                    debug!(
                        "DatatypeDefinition not entailed: only identical defining ranges \
                         are recognised (no range-implyment check yet): {axiom:?}"
                    );
                }
                Ok(present)
            }
            // HasKey / other non-logical axioms: no clean semantic closure test
            // (HasKey's key-derived equalities are already materialised by A5
            // and surfaced through SameIndividual).
            _ => Ok(false),
        }
    }

    // Private helper methods

    // ── Semantic entailment helpers (Workstream A7) ──────────────────────────

    /// Witness namespace for fresh individuals used in entailment checks. The
    /// namespace is deliberately out of the way so it cannot collide with real
    /// ontology individuals.
    const WITNESS_NS: &'static str = "http://www.oxidowl.org/a7/witness#";

    /// Fresh named witness individual for a tableau-entailment reduction.
    fn fresh_individual(&self) -> Individual {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        Individual::named(crate::ontology::IRI::new(&format!(
            "{}{n}",
            Self::WITNESS_NS
        )))
    }

    /// Run a completed tableau over the ontology (with optional witness axioms)
    /// and return the completed instance for inspection.
    fn run_witness_tableau(
        &self,
        ontology: &crate::ontology::Ontology,
        witnesses: &[Axiom],
    ) -> Result<TableauAlgorithmInstance> {
        let mut witness_ontology = ontology.clone();
        for witness in witnesses {
            witness_ontology.add_axiom(witness.clone());
        }
        let mut tableau = self
            .tableau_factory
            .create_algorithm_instance(&witness_ontology)?;
        let state = tableau.run()?;
        if state == TableauState::Unknown {
            return Err(Error::reasoning("Tableau returned unknown result"));
        }
        Ok(tableau)
    }

    /// Whether the ontology augmented with the witness axioms is inconsistent.
    fn is_inconsistent_with(
        &self,
        ontology: &crate::ontology::Ontology,
        witnesses: &[Axiom],
    ) -> Result<bool> {
        let tableau = self.run_witness_tableau(ontology, witnesses)?;
        Ok(!tableau.is_satisfiable())
    }

    /// [`Self::is_inconsistent_with`] against an [`OntologyRef`], so the
    /// reasoner-level entry points can run the same exact reduction without
    /// duplicating the lock handling.
    pub(crate) fn inconsistent_with_witnesses(
        &self,
        ontology: &OntologyRef,
        witnesses: &[Axiom],
    ) -> Result<bool> {
        let guard = read_lock(ontology, "tasks: reading ontology for witness consistency")?;
        self.is_inconsistent_with(&guard, witnesses)
    }

    /// Build an `ObjectPropertyAssertion` witness axiom.
    fn object_assertion(
        &self,
        property: ObjectPropertyExpression,
        source: Individual,
        target: Individual,
    ) -> Axiom {
        Axiom::ObjectPropertyAssertion(ObjectPropertyAssertionAxiom {
            id: 0,
            property,
            source,
            target,
            annotations: Vec::new(),
        })
    }

    /// Build a `ClassAssertion` witness axiom.
    fn class_assertion(&self, individual: Individual, class: ClassExpression) -> Axiom {
        Axiom::ClassAssertion(ClassAssertionAxiom {
            id: 0,
            class,
            individual,
            annotations: Vec::new(),
        })
    }

    /// Build a `SameIndividual` witness axiom.
    fn same_individual(&self, a: Individual, b: Individual) -> Axiom {
        Axiom::SameIndividual(SameIndividualAxiom {
            id: 0,
            individuals: vec![a, b],
            annotations: Vec::new(),
        })
    }

    /// Build a `DifferentIndividuals` witness axiom.
    fn different_individuals(&self, a: Individual, b: Individual) -> Axiom {
        Axiom::DifferentIndividuals(DifferentIndividualsAxiom {
            id: 0,
            individuals: vec![a, b],
            annotations: Vec::new(),
        })
    }

    // ── Top / bottom property markers ────────────────────────────────────────

    /// Whether `entity` names OWL 2 *built-in* vocabulary — the RDF, RDFS and
    /// OWL namespaces (plus XSD datatypes), which are in the signature of every
    /// OWL 2 ontology by definition and therefore always declared.
    ///
    /// Used by the `Declaration` entailment arm: a conclusion declaring
    /// `owl:Thing` / `owl:Nothing` is entailed even when `O` never mentions
    /// them (`HermiT`: `empty ⊨ Declaration(owl:Thing)` = `true`). Declarations
    /// of *user* IRIs are not covered here — they stay answered by content
    /// presence, which is the sound (never-false-positive) direction.
    fn entity_is_builtin(entity: &crate::ontology::axioms::Entity) -> bool {
        const BUILTIN: &[&str] = &[
            "http://www.w3.org/2002/07/owl#",
            "http://www.w3.org/1999/02/22-rdf-syntax-ns#",
            "http://www.w3.org/2000/01/rdf-schema#",
            "http://www.w3.org/2001/XMLSchema#",
        ];
        let iri: &crate::ontology::IRI = match entity {
            crate::ontology::axioms::Entity::Class(iri)
            | crate::ontology::axioms::Entity::ObjectProperty(iri)
            | crate::ontology::axioms::Entity::DataProperty(iri)
            | crate::ontology::axioms::Entity::AnnotationProperty(iri)
            | crate::ontology::axioms::Entity::NamedIndividual(iri)
            | crate::ontology::axioms::Entity::Datatype(iri) => iri,
        };
        BUILTIN
            .iter()
            .any(|prefix| iri.as_str().starts_with(prefix))
    }

    fn is_top_object_property(prop: &ObjectPropertyExpression) -> bool {
        matches!(
            prop,
            ObjectPropertyExpression::ObjectProperty(p)
                if p.iri.as_str() == "http://www.w3.org/2002/07/owl#topObjectProperty"
        )
    }

    fn is_bottom_object_property(prop: &ObjectPropertyExpression) -> bool {
        matches!(
            prop,
            ObjectPropertyExpression::ObjectProperty(p)
                if p.iri.as_str() == "http://www.w3.org/2002/07/owl#bottomObjectProperty"
        )
    }

    fn is_top_data_property(prop: &DataPropertyExpression) -> bool {
        matches!(
            prop,
            DataPropertyExpression::DataProperty(p)
                if p.iri.as_str() == "http://www.w3.org/2002/07/owl#topDataProperty"
        )
    }

    fn is_bottom_data_property(prop: &DataPropertyExpression) -> bool {
        matches!(
            prop,
            DataPropertyExpression::DataProperty(p)
                if p.iri.as_str() == "http://www.w3.org/2002/07/owl#bottomDataProperty"
        )
    }

    fn is_owl_thing(class: &ClassExpression) -> bool {
        matches!(class, ClassExpression::Class(c) if c.iri.as_str() == "http://www.w3.org/2002/07/owl#Thing")
    }

    // ── Object property characteristic entailment ────────────────────────────

    /// `O ⊨ R ⊑ S`: run the tableau over `O ∪ {R(w1,w2)}` (fresh witness pair)
    /// and check that the `RBox` closure materialised an `S(w1,w2)` edge. A
    /// `PropertyChain` sub-property is expanded into a witness path
    /// `R1(w0,w1), …, Rn(w(n-1),wn)` and the check closes to `S(w0,wn)`.
    ///
    /// Top/bottom shortcuts: `R ⊑ owl:topObjectProperty` and
    /// `owl:bottomObjectProperty ⊑ R` are always entailed.
    fn entails_sub_object_property(
        &self,
        sub: &ObjectPropertyExpression,
        sup: &ObjectPropertyExpression,
        ontology: &OntologyRef,
    ) -> Result<bool> {
        if Self::is_top_object_property(sup) || Self::is_bottom_object_property(sub) || sub == sup {
            return Ok(true);
        }
        let guard = read_lock(
            ontology,
            "tasks: reading ontology for sub-object-property entailment",
        )?;
        let (witnesses, (from, to)) = if let ObjectPropertyExpression::PropertyChain(chain) = sub {
            let mut nodes: Vec<Individual> =
                (0..=chain.len()).map(|_| self.fresh_individual()).collect();
            let mut witnesses = Vec::new();
            for (i, role) in chain.iter().enumerate() {
                let source = nodes[i].clone();
                let target = nodes[i + 1].clone();
                witnesses.push(self.object_assertion(role.clone(), source, target));
            }
            let from = nodes.remove(0);
            let to = nodes.pop().expect("chain has at least one role");
            (witnesses, (from, to))
        } else {
            let w1 = self.fresh_individual();
            let w2 = self.fresh_individual();
            let witness = self.object_assertion(sub.clone(), w1.clone(), w2.clone());
            (vec![witness], (w1, w2))
        };
        let tableau = self.run_witness_tableau(&guard, &witnesses)?;
        if !tableau.is_satisfiable() {
            return Ok(true); // inconsistent ontology: vacuous entailment
        }
        let snapshot = tableau.snapshot();
        let result = match (snapshot.node_of(&from), snapshot.node_of(&to)) {
            (Some(a), Some(b)) => snapshot.has_edge(a, b, &sup.to_string()),
            _ => false,
        };
        Ok(result)
    }

    /// `O ⊨ Transitive(R)`: witness chain `R(w1,w2), R(w2,w3)` must close to
    /// `R(w1,w3)`.
    fn entails_transitive(
        &self,
        property: &ObjectPropertyExpression,
        ontology: &OntologyRef,
    ) -> Result<bool> {
        // owl:topObjectProperty is transitive; owl:bottomObjectProperty is
        // vacuously transitive (no edges at all).
        if Self::is_top_object_property(property) || Self::is_bottom_object_property(property) {
            return Ok(true);
        }
        let guard = read_lock(
            ontology,
            "tasks: reading ontology for transitive entailment",
        )?;
        let w1 = self.fresh_individual();
        let w2 = self.fresh_individual();
        let w3 = self.fresh_individual();
        let witnesses = vec![
            self.object_assertion(property.clone(), w1.clone(), w2.clone()),
            self.object_assertion(property.clone(), w2.clone(), w3.clone()),
        ];
        let tableau = self.run_witness_tableau(&guard, &witnesses)?;
        if !tableau.is_satisfiable() {
            return Ok(true);
        }
        let snapshot = tableau.snapshot();
        let result = match (snapshot.node_of(&w1), snapshot.node_of(&w3)) {
            (Some(a), Some(b)) => snapshot.has_edge(a, b, &property.to_string()),
            _ => false,
        };
        Ok(result)
    }

    /// `O ⊨ Symmetric(R)`: witness `R(w1,w2)` must close to `R(w2,w1)`.
    fn entails_symmetric(
        &self,
        property: &ObjectPropertyExpression,
        ontology: &OntologyRef,
    ) -> Result<bool> {
        // owl:topObjectProperty is symmetric; owl:bottomObjectProperty is
        // vacuously symmetric (no edges at all).
        if Self::is_top_object_property(property) || Self::is_bottom_object_property(property) {
            return Ok(true);
        }
        let guard = read_lock(ontology, "tasks: reading ontology for symmetric entailment")?;
        let w1 = self.fresh_individual();
        let w2 = self.fresh_individual();
        let witness = self.object_assertion(property.clone(), w1.clone(), w2.clone());
        let tableau = self.run_witness_tableau(&guard, &[witness])?;
        if !tableau.is_satisfiable() {
            return Ok(true);
        }
        let snapshot = tableau.snapshot();
        let result = match (snapshot.node_of(&w1), snapshot.node_of(&w2)) {
            (Some(a), Some(b)) => snapshot.has_edge(b, a, &property.to_string()),
            _ => false,
        };
        Ok(result)
    }

    /// `O ⊨ Reflexive(R)`: witness individual `w` must carry an `R(w,w)` self-loop.
    /// The witness is added to the ontology (as `w:owl:Thing`) so the reflexive
    /// `RBox` rule sees a real individual node.
    fn entails_reflexive(
        &self,
        property: &ObjectPropertyExpression,
        ontology: &OntologyRef,
    ) -> Result<bool> {
        if Self::is_top_object_property(property) {
            return Ok(true); // owl:topObjectProperty is reflexive by definition
        }
        let guard = read_lock(ontology, "tasks: reading ontology for reflexive entailment")?;
        let w1 = self.fresh_individual();
        let witness = self.class_assertion(w1.clone(), ClassExpression::thing());
        let tableau = self.run_witness_tableau(&guard, &[witness])?;
        if !tableau.is_satisfiable() {
            return Ok(true);
        }
        let snapshot = tableau.snapshot();
        let result = match snapshot.node_of(&w1) {
            Some(a) => snapshot.has_edge(a, a, &property.to_string()),
            None => false,
        };
        Ok(result)
    }

    /// `O ⊨ Asymmetric(R)`: `O ∪ {R(w1,w2), R(w2,w1)}` is inconsistent.
    ///
    /// `owl:bottomObjectProperty` is vacuously asymmetric (no edges at all).
    fn entails_asymmetric(
        &self,
        property: &ObjectPropertyExpression,
        ontology: &OntologyRef,
    ) -> Result<bool> {
        if Self::is_bottom_object_property(property) {
            return Ok(true);
        }
        let guard = read_lock(
            ontology,
            "tasks: reading ontology for asymmetric entailment",
        )?;
        let w1 = self.fresh_individual();
        let w2 = self.fresh_individual();
        let witnesses = vec![
            self.object_assertion(property.clone(), w1.clone(), w2.clone()),
            self.object_assertion(property.clone(), w2, w1),
        ];
        self.is_inconsistent_with(&guard, &witnesses)
    }

    /// `O ⊨ Irreflexive(R)`: `O ∪ {R(w,w)}` is inconsistent.
    ///
    /// `owl:bottomObjectProperty` is vacuously irreflexive (no edges at all).
    fn entails_irreflexive(
        &self,
        property: &ObjectPropertyExpression,
        ontology: &OntologyRef,
    ) -> Result<bool> {
        if Self::is_bottom_object_property(property) {
            return Ok(true);
        }
        let guard = read_lock(
            ontology,
            "tasks: reading ontology for irreflexive entailment",
        )?;
        let w1 = self.fresh_individual();
        let witness = self.object_assertion(property.clone(), w1.clone(), w1);
        self.is_inconsistent_with(&guard, &[witness])
    }

    /// `O ⊨ Functional(R)`: `O ∪ {R(w1,w2), R(w1,w3), w2≠w3}` is inconsistent.
    ///
    /// `owl:bottomObjectProperty` is vacuously functional (no edges at all).
    fn entails_functional(
        &self,
        property: &ObjectPropertyExpression,
        ontology: &OntologyRef,
    ) -> Result<bool> {
        if Self::is_bottom_object_property(property) {
            return Ok(true);
        }
        let guard = read_lock(
            ontology,
            "tasks: reading ontology for functional entailment",
        )?;
        let w1 = self.fresh_individual();
        let w2 = self.fresh_individual();
        let w3 = self.fresh_individual();
        let witnesses = vec![
            self.object_assertion(property.clone(), w1.clone(), w2.clone()),
            self.object_assertion(property.clone(), w1, w3.clone()),
            self.different_individuals(w2, w3),
        ];
        self.is_inconsistent_with(&guard, &witnesses)
    }

    /// `O ⊨ InverseFunctional(R)`: `O ∪ {R(w1,w3), R(w2,w3), w1≠w2}` is inconsistent.
    ///
    /// `owl:bottomObjectProperty` is vacuously inverse-functional (no edges).
    fn entails_inverse_functional(
        &self,
        property: &ObjectPropertyExpression,
        ontology: &OntologyRef,
    ) -> Result<bool> {
        if Self::is_bottom_object_property(property) {
            return Ok(true);
        }
        let guard = read_lock(
            ontology,
            "tasks: reading ontology for inverse-functional entailment",
        )?;
        let w1 = self.fresh_individual();
        let w2 = self.fresh_individual();
        let w3 = self.fresh_individual();
        let witnesses = vec![
            self.object_assertion(property.clone(), w1.clone(), w3.clone()),
            self.object_assertion(property.clone(), w2.clone(), w3),
            self.different_individuals(w1, w2),
        ];
        self.is_inconsistent_with(&guard, &witnesses)
    }

    /// `O ⊨ DisjointObjectProperties([P1..Pn])`: every pair `(Pi,Pj)` must satisfy
    /// `O ∪ {Pi(w1,w2), Pj(w1,w2)}` inconsistent.
    fn entails_disjoint_object_properties(
        &self,
        properties: &[ObjectPropertyExpression],
        ontology: &OntologyRef,
    ) -> Result<bool> {
        let guard = read_lock(
            ontology,
            "tasks: reading ontology for disjoint-property entailment",
        )?;
        for i in 0..properties.len() {
            for j in (i + 1)..properties.len() {
                if Self::is_bottom_object_property(&properties[i])
                    || Self::is_bottom_object_property(&properties[j])
                {
                    continue; // owl:bottomObjectProperty is disjoint with everything
                }
                if Self::is_top_object_property(&properties[i])
                    || Self::is_top_object_property(&properties[j])
                {
                    return Ok(false); // nothing is disjoint with owl:topObjectProperty
                }
                let w1 = self.fresh_individual();
                let w2 = self.fresh_individual();
                let witnesses = vec![
                    self.object_assertion(properties[i].clone(), w1.clone(), w2.clone()),
                    self.object_assertion(properties[j].clone(), w1, w2),
                ];
                if !self.is_inconsistent_with(&guard, &witnesses)? {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// `O ⊨ InverseObjectProperties(R,S)`: witness `R(w1,w2)` closes to `S(w2,w1)`
    /// and witness `S(w1,w2)` closes to `R(w2,w1)`.
    fn entails_inverse_pair(
        &self,
        r: &ObjectPropertyExpression,
        s: &ObjectPropertyExpression,
        ontology: &OntologyRef,
    ) -> Result<bool> {
        let guard = read_lock(
            ontology,
            "tasks: reading ontology for inverse-pair entailment",
        )?;
        // Direction R → S⁻.
        let w1 = self.fresh_individual();
        let w2 = self.fresh_individual();
        let witness = self.object_assertion(r.clone(), w1.clone(), w2.clone());
        let tableau = self.run_witness_tableau(&guard, &[witness])?;
        if !tableau.is_satisfiable() {
            return Ok(true);
        }
        let snapshot = tableau.snapshot();
        let forward = match (snapshot.node_of(&w1), snapshot.node_of(&w2)) {
            (Some(a), Some(b)) => snapshot.has_edge(b, a, &s.to_string()),
            _ => false,
        };
        if !forward {
            return Ok(false);
        }
        // Direction S → R⁻.
        let w3 = self.fresh_individual();
        let w4 = self.fresh_individual();
        let witness2 = self.object_assertion(s.clone(), w3.clone(), w4.clone());
        let tableau2 = self.run_witness_tableau(&guard, &[witness2])?;
        if !tableau2.is_satisfiable() {
            return Ok(true);
        }
        let snapshot2 = tableau2.snapshot();
        Ok(match (snapshot2.node_of(&w3), snapshot2.node_of(&w4)) {
            (Some(a), Some(b)) => snapshot2.has_edge(b, a, &r.to_string()),
            _ => false,
        })
    }

    /// `O ⊨ ObjectPropertyDomain(R,C)`: no model may have an `R`-edge whose
    /// source escapes `C`, i.e. `O ∪ {w : ∃R.⊤, w : ¬C}` must be
    /// inconsistent.
    ///
    /// The previous form inspected *one* completed model for a `C` label on
    /// the witness — a model the tableau is free to build without the
    /// constraint being visible, so it could not see a source the ontology
    /// only forces indirectly (W3C `WebOnt-SymmetricProperty-002`, where the
    /// source is pinned by inverse-functionality against a nominal range).
    /// The consistency reduction is exact instead of one-model.
    fn entails_object_domain(
        &self,
        property: &ObjectPropertyExpression,
        domain: &ClassExpression,
        ontology: &OntologyRef,
    ) -> Result<bool> {
        if Self::is_owl_thing(domain) || Self::is_bottom_object_property(property) {
            return Ok(true);
        }
        let w = self.fresh_individual();
        let witnesses = [
            self.class_assertion(
                w.clone(),
                ClassExpression::some_values_from(property.clone(), ClassExpression::thing()),
            ),
            self.class_assertion(w, ClassExpression::complement_of(domain.clone())),
        ];
        self.inconsistent_with_witnesses(ontology, &witnesses)
    }

    /// `O ⊨ ObjectPropertyRange(R,C)`: run the tableau over `O ∪ {x:∃R.{w}}`; the
    /// R-edge target `w` must be labelled `C`. The `RBox` range rule materialises
    /// `C` on `w` iff the range is entailed.
    fn entails_object_range(
        &self,
        property: &ObjectPropertyExpression,
        range: &ClassExpression,
        ontology: &OntologyRef,
    ) -> Result<bool> {
        if Self::is_owl_thing(range) || Self::is_bottom_object_property(property) {
            return Ok(true);
        }
        let guard = read_lock(
            ontology,
            "tasks: reading ontology for object-range entailment",
        )?;
        let x = self.fresh_individual();
        let w = self.fresh_individual();
        let has_value = ClassExpression::ObjectHasValue {
            property: property.clone(),
            value: w.clone(),
        };
        let witness = self.class_assertion(x, has_value);
        let tableau = self.run_witness_tableau(&guard, &[witness])?;
        if !tableau.is_satisfiable() {
            return Ok(true);
        }
        let snapshot = tableau.snapshot();
        let result = match snapshot.node_of(&w) {
            Some(n) => tableau.node_labeled_as(n, range),
            None => false,
        };
        Ok(result)
    }

    // ── Data property hierarchy entailment ───────────────────────────────────

    /// Transitive closure of the asserted data-property hierarchy:
    /// `SubDataPropertyOf` and `EquivalentDataProperties`. Complete for OWL 2 DL
    /// (data properties have no chains, inverses or other `RBox` role axioms).
    fn data_property_ancestors(
        &self,
        ontology: &crate::ontology::Ontology,
        property: &DataPropertyExpression,
    ) -> HashSet<DataPropertyExpression> {
        let mut ancestors: HashSet<DataPropertyExpression> = HashSet::new();
        let mut stack: Vec<DataPropertyExpression> = vec![property.clone()];
        while let Some(current) = stack.pop() {
            for axiom in ontology.axioms() {
                match axiom {
                    Axiom::SubDataPropertyOf(a) => {
                        if a.sub_property == current && ancestors.insert(a.super_property.clone()) {
                            stack.push(a.super_property.clone());
                        }
                    }
                    Axiom::EquivalentDataProperties(a) if a.properties.contains(&current) => {
                        for q in &a.properties {
                            if q != &current && ancestors.insert(q.clone()) {
                                stack.push(q.clone());
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        ancestors
    }

    /// Whether `sub ⊑* sup` in the asserted data-property hierarchy.
    fn is_sub_data_property(
        &self,
        ontology: &crate::ontology::Ontology,
        sub: &DataPropertyExpression,
        sup: &DataPropertyExpression,
    ) -> bool {
        sub == sup || self.data_property_ancestors(ontology, sub).contains(sup)
    }

    /// `O ⊨ SubDataPropertyOf(P,Q)`: `Q` is an ancestor of `P` in the asserted
    /// data-property hierarchy (top/bottom shortcuts apply).
    fn entails_sub_data_property(
        &self,
        sub: &DataPropertyExpression,
        sup: &DataPropertyExpression,
        ontology: &OntologyRef,
    ) -> Result<bool> {
        if Self::is_top_data_property(sup) || Self::is_bottom_data_property(sub) || sub == sup {
            return Ok(true);
        }
        let guard = read_lock(
            ontology,
            "tasks: reading ontology for sub-data-property entailment",
        )?;
        Ok(self.data_property_ancestors(&guard, sub).contains(sup))
    }

    /// `O ⊨ DisjointDataProperties([P1..Pn])`: for every pair, both must be
    /// sub-properties of distinct members of an asserted disjoint data-property
    /// set (bottom is disjoint with everything; top with nothing).
    fn entails_disjoint_data_properties(
        &self,
        properties: &[DataPropertyExpression],
        ontology: &OntologyRef,
    ) -> Result<bool> {
        let guard = read_lock(
            ontology,
            "tasks: reading ontology for disjoint-data-property entailment",
        )?;
        for i in 0..properties.len() {
            for j in (i + 1)..properties.len() {
                if Self::is_bottom_data_property(&properties[i])
                    || Self::is_bottom_data_property(&properties[j])
                {
                    continue;
                }
                if Self::is_top_data_property(&properties[i])
                    || Self::is_top_data_property(&properties[j])
                {
                    return Ok(false);
                }
                let pi = properties[i].clone();
                let pj = properties[j].clone();
                let mut disjoint = false;
                for axiom in guard.axioms() {
                    if let Axiom::DisjointDataProperties(a) = axiom {
                        for m in 0..a.properties.len() {
                            for n in (m + 1)..a.properties.len() {
                                if self.is_sub_data_property(&guard, &pi, &a.properties[m])
                                    && self.is_sub_data_property(&guard, &pj, &a.properties[n])
                                {
                                    disjoint = true;
                                }
                            }
                        }
                    }
                }
                if !disjoint {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// `O ⊨ DataPropertyDomain(P,C)`: some ancestor `P'` of `P` has an asserted
    /// `DataPropertyDomain(P', C)`.
    fn entails_data_domain(
        &self,
        property: &DataPropertyExpression,
        domain: &ClassExpression,
        ontology: &OntologyRef,
    ) -> Result<bool> {
        if Self::is_owl_thing(domain) || Self::is_bottom_data_property(property) {
            return Ok(true);
        }
        let guard = read_lock(
            ontology,
            "tasks: reading ontology for data-domain entailment",
        )?;
        for axiom in guard.axioms() {
            if let Axiom::DataPropertyDomain(a) = axiom
                && self.is_sub_data_property(&guard, property, &a.property)
                && &a.domain == domain
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// `O ⊨ DataPropertyRange(P,R)`: the ranges asserted for `P` (and for every
    /// sub-property of `P`) imply `R`.
    ///
    /// A value of a `P`-edge must satisfy *all* asserted ranges, so they are
    /// intersected first and the intersection is then checked against `R` by
    /// [`Self::data_ranges_imply`]. The pre-existing exact-match fast path is
    /// kept; the new check can only turn a `false` into a `true`, never the
    /// other way round.
    fn entails_data_range(
        &self,
        property: &DataPropertyExpression,
        range: &crate::ontology::DataRange,
        ontology: &OntologyRef,
    ) -> Result<bool> {
        if Self::is_bottom_data_property(property) {
            return Ok(true); // bottom data property has no values
        }
        let guard = read_lock(
            ontology,
            "tasks: reading ontology for data-range entailment",
        )?;
        let mut asserted = Vec::new();
        for axiom in guard.axioms() {
            if let Axiom::DataPropertyRange(a) = axiom
                && self.is_sub_data_property(&guard, property, &a.property)
            {
                if &a.range == range {
                    return Ok(true);
                }
                asserted.push(a.range.clone());
            }
        }
        Ok(Self::data_ranges_imply(&asserted, range))
    }

    /// Whether `D₁ ∩ … ∩ Dₙ ⊑ D` holds, decided exactly for named XSD
    /// **integer** datatypes.
    ///
    /// Every operand is mapped to its exact value space as an interval over ℤ
    /// (`None` = unbounded); the asserted ranges are intersected by taking the
    /// greatest lower / least upper bound, and the result must sit inside the
    /// concluded interval. All these value spaces are subsets of ℤ, so interval
    /// inclusion *is* value-space inclusion and the answer is exact. Any
    /// operand outside the table — `xsd:decimal` (its space contains
    /// fractions, so the ℤ argument breaks), strings, `owl:real`, a
    /// restricted/union/one-of range — makes the function answer `false`,
    /// which is the sound direction.
    ///
    /// Covers W3C `WebOnt-I5.8-006` (`byte ⊑ short`), `-008`
    /// (`short ∩ unsignedInt = unsignedShort`) and `-009`
    /// (`nonNegativeInteger ∩ nonPositiveInteger = {0} ⊑ short`), while the
    /// negative control `-007` stays `false` because `short ⊄ unsignedByte`.
    fn data_ranges_imply(
        asserted: &[crate::ontology::DataRange],
        concluded: &crate::ontology::DataRange,
    ) -> bool {
        /// `rdfs:Literal` is the top data range: every value space sits in it.
        const RDFS_LITERAL: &str = "http://www.w3.org/2000/01/rdf-schema#Literal";
        if matches!(
            concluded,
            crate::ontology::DataRange::Datatype(iri) if iri.as_str() == RDFS_LITERAL
        ) {
            return true;
        }
        let Some((concluded_lo, concluded_hi)) = Self::xsd_integer_interval(concluded) else {
            return false;
        };
        // Lower bound of the intersection (`None` = −∞), upper bound (`None` = +∞).
        let mut lo: Option<i128> = None;
        let mut hi: Option<i128> = None;
        for range in asserted {
            let Some((r_lo, r_hi)) = Self::xsd_integer_interval(range) else {
                return false;
            };
            lo = match (lo, r_lo) {
                (None, other) | (other, None) => other,
                (Some(a), Some(b)) => Some(a.max(b)),
            };
            hi = match (hi, r_hi) {
                (None, other) | (other, None) => other,
                (Some(a), Some(b)) => Some(a.min(b)),
            };
        }
        // An empty intersection is a subset of every range.
        if let (Some(a), Some(b)) = (lo, hi)
            && a > b
        {
            return true;
        }
        // `concluded_lo ≤ lo` and `hi ≤ concluded_hi`, with the `None` bounds
        // read as −∞ (lower) and +∞ (upper).
        let lower_ok = match (concluded_lo, lo) {
            (None, _) => true,
            (Some(_), None) => false,
            (Some(c), Some(l)) => c <= l,
        };
        let upper_ok = match (concluded_hi, hi) {
            (None, _) => true,
            (Some(_), None) => false,
            (Some(c), Some(h)) => h <= c,
        };
        lower_ok && upper_ok
    }

    /// Exact value space of a named XSD **integer** datatype as
    /// `(lower, upper)` with `None` marking an unbounded side.
    ///
    /// `None` as a whole means "not one of those datatypes" — the caller must
    /// then decline to prove anything (see [`Self::data_ranges_imply`]).
    fn xsd_integer_interval(
        range: &crate::ontology::DataRange,
    ) -> Option<(Option<i128>, Option<i128>)> {
        const XSD: &str = "http://www.w3.org/2001/XMLSchema#";
        let crate::ontology::DataRange::Datatype(iri) = range else {
            return None;
        };
        // `xsd:decimal` is deliberately absent: its value space contains
        // fractions, so interval arithmetic over ℤ would no longer be exact.
        Some(match iri.as_str().strip_prefix(XSD)? {
            "byte" => (Some(-128), Some(127)),
            "short" => (Some(-32_768), Some(32_767)),
            "int" => (Some(-2_147_483_648), Some(2_147_483_647)),
            "long" => (
                Some(-9_223_372_036_854_775_808),
                Some(9_223_372_036_854_775_807),
            ),
            "unsignedByte" => (Some(0), Some(255)),
            "unsignedShort" => (Some(0), Some(65_535)),
            "unsignedInt" => (Some(0), Some(4_294_967_295)),
            "unsignedLong" => (Some(0), Some(18_446_744_073_709_551_615)),
            "positiveInteger" => (Some(1), None),
            "nonNegativeInteger" => (Some(0), None),
            "nonPositiveInteger" => (None, Some(0)),
            "negativeInteger" => (None, Some(-1)),
            "integer" => (None, None),
            _ => return None,
        })
    }

    /// `O ⊨ FunctionalDataProperty(P)`: some ancestor `P'` of `P` is asserted
    /// functional (bottom data property is trivially functional).
    fn entails_functional_data(
        &self,
        property: &DataPropertyExpression,
        ontology: &OntologyRef,
    ) -> Result<bool> {
        if Self::is_bottom_data_property(property) {
            return Ok(true);
        }
        let guard = read_lock(
            ontology,
            "tasks: reading ontology for functional-data entailment",
        )?;
        for axiom in guard.axioms() {
            if let Axiom::FunctionalDataProperty(a) = axiom
                && self.is_sub_data_property(&guard, property, &a.property)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    // ── Individual axiom entailment ──────────────────────────────────────────

    /// `O ⊨ SameIndividual([a1..an])`: all individuals collapse to the same node
    /// in the completed tableau (nominal merging materialises `SameIndividual`,
    /// functional/inverse-functional, and `HasKey` equalities).
    fn entails_same_individual(
        &self,
        individuals: &[Individual],
        ontology: &OntologyRef,
    ) -> Result<bool> {
        let guard = read_lock(
            ontology,
            "tasks: reading ontology for same-individual entailment",
        )?;
        let tableau = self.run_witness_tableau(&guard, &[])?;
        if !tableau.is_satisfiable() {
            return Ok(true);
        }
        let snapshot = tableau.snapshot();
        let mut target: Option<usize> = None;
        for individual in individuals {
            let Some(node) = snapshot.node_of(individual) else {
                return Ok(false); // an individual absent from the ABox cannot be same-as
            };
            match target {
                None => target = Some(node),
                Some(t) if t != node => return Ok(false),
                _ => {}
            }
        }
        Ok(true)
    }

    /// `O ⊨ DifferentIndividuals([a1..an])`: every pair `(a,b)` must satisfy
    /// `O ∪ {SameIndividual(a,b)}` inconsistent.
    fn entails_different_individuals(
        &self,
        individuals: &[Individual],
        ontology: &OntologyRef,
    ) -> Result<bool> {
        let guard = read_lock(
            ontology,
            "tasks: reading ontology for different-individuals entailment",
        )?;
        for i in 0..individuals.len() {
            for j in (i + 1)..individuals.len() {
                if individuals[i] == individuals[j] {
                    return Ok(false); // a ≠ a is unsatisfiable, never entailed
                }
                let same = self.same_individual(individuals[i].clone(), individuals[j].clone());
                if !self.is_inconsistent_with(&guard, &[same])? {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// `O ⊨ ObjectPropertyAssertion(R,a,b)`.
    ///
    /// A *conclusion* may contain blank nodes — in an entailment check they are
    /// existentially quantified — and an individual that only occurs in a
    /// `Declaration` has no `ABox` node of its own. Both are handled here:
    ///
    /// * `R(s, _:b)` → `O ⊨ ∃x.R(s,x)` ⇔ `O ∪ {s : ∀R.⊥}` is inconsistent;
    /// * `R(_:b, t)` → `O ⊨ ∃x.R(x,t)` ⇔ `O ∪ {t : ∀R⁻.⊥}` is inconsistent;
    /// * `R(_:b₁, _:b₂)` → `O ⊨ ∃x∃y.R(x,y)` ⇔ `O ∪ {range(R, ⊥)}` is
    ///   inconsistent (`range(R, ⊥)` forces `R` to have no edge at all);
    /// * both named → the completed tableau must carry the `R`-edge, after
    ///   materialising both endpoints so a declared-only individual gets a
    ///   node (W3C `New-Feature-ReflexiveProperty-001` only *declares*
    ///   `:Peter`, yet the reflexive rule must still see it).
    ///
    /// The endpoint materialisation adds `x : owl:Thing`, which every model of
    /// `O` already satisfies (every individual name denotes a domain element),
    /// so it cannot change the answer.
    fn entails_object_property_assertion(
        &self,
        assertion: &ObjectPropertyAssertionAxiom,
        ontology: &OntologyRef,
    ) -> Result<bool> {
        let guard = read_lock(
            ontology,
            "tasks: reading ontology for object-assertion entailment",
        )?;
        match (&assertion.source, &assertion.target) {
            (Individual::Named(_), Individual::Anonymous(_)) => {
                let no_successor = ClassExpression::all_values_from(
                    assertion.property.clone(),
                    ClassExpression::nothing(),
                );
                return self.is_inconsistent_with(
                    &guard,
                    &[self.class_assertion(assertion.source.clone(), no_successor)],
                );
            }
            (Individual::Anonymous(_), Individual::Named(_)) => {
                let Some(inverse) = Self::inverse_of(&assertion.property) else {
                    return Ok(false); // a chain has no inverse: undecided, answer conservatively
                };
                let no_predecessor =
                    ClassExpression::all_values_from(inverse, ClassExpression::nothing());
                return self.is_inconsistent_with(
                    &guard,
                    &[self.class_assertion(assertion.target.clone(), no_predecessor)],
                );
            }
            (Individual::Anonymous(_), Individual::Anonymous(_)) => {
                let r_is_empty = Axiom::ObjectPropertyRange(ObjectPropertyRangeAxiom {
                    id: 0,
                    property: assertion.property.clone(),
                    range: ClassExpression::nothing(),
                    annotations: Vec::new(),
                });
                return self.is_inconsistent_with(&guard, &[r_is_empty]);
            }
            _ => {}
        }
        // Role-inclusion shortcut: a told assertion whose role is *below* the
        // queried role settles the probe without a tableau — directly,
        // flipped (`P ⊑ inverse(Q)` ⇒ told `P(a,b)` satisfies `Q(b,a)`),
        // through equivalents, inverse declarations or symmetry.  Every
        // role-inclusion edge is entailed in any ontology, so this can only
        // ever return `true`; the tableau below keeps deciding everything
        // else (chains, transitive roles, derived edges).  The tableau's own
        // `RBox` pass does not project `P ⊑ inverse(Q)` onto the materialised
        // edge set, which is why the QL-wave probes saw false negatives here.
        if self.told_role_inclusion_entails(&guard, assertion) {
            return Ok(true);
        }
        let endpoints = [
            self.class_assertion(assertion.source.clone(), ClassExpression::thing()),
            self.class_assertion(assertion.target.clone(), ClassExpression::thing()),
        ];
        let tableau = self.run_witness_tableau(&guard, &endpoints)?;
        if !tableau.is_satisfiable() {
            return Ok(true);
        }
        let snapshot = tableau.snapshot();
        let result = match (
            snapshot.node_of(&assertion.source),
            snapshot.node_of(&assertion.target),
        ) {
            (Some(s), Some(t)) => snapshot.has_edge(s, t, &assertion.property.to_string()),
            _ => false,
        };
        Ok(result)
    }

    /// Whether a **told** object-property assertion already entails the
    /// queried one through the role-inclusion closure alone (see the shortcut
    /// in [`Self::entails_object_property_assertion`]).
    ///
    /// The closure is the shared dual-closed role closure of
    /// [`crate::profiles::ql_reasoner::inclusion_closures`]: reflexive over
    /// `SubObjectPropertyOf` / `EquivalentObjectProperties` /
    /// `InverseObjectProperties` / `SymmetricObjectProperty`, with every edge
    /// closed under duality (`P ⊑ Q` also gives `P⁻ ⊑ Q⁻`).  A told pair
    /// `(u, v)` satisfies the query `(s, t)` when its node reaches the query
    /// node with `(s, t) == (u, v)`, or reaches the *dual* of the query node
    /// with the pair flipped — which is exactly the `P ⊑ inv(Q)` case.
    /// A failure (chains in exotic positions, …) declines conservatively and
    /// the tableau decides.
    fn told_role_inclusion_entails(
        &self,
        ontology: &crate::ontology::Ontology,
        assertion: &ObjectPropertyAssertionAxiom,
    ) -> bool {
        use crate::profiles::ql_reasoner::{inclusion_closures, query_role_node};

        type RoleNode = (String, bool);
        let Ok(query) = query_role_node(&assertion.property) else {
            return false; // property chain: no node, no shortcut
        };
        let Ok(closures) = inclusion_closures(ontology) else {
            return false;
        };
        let flip = |node: &RoleNode| (node.0.clone(), !node.1);
        for axiom in ontology.axioms() {
            if let Axiom::ObjectPropertyAssertion(told) = axiom {
                let Ok(node) = query_role_node(&told.property) else {
                    continue;
                };
                let below = |to: &RoleNode| {
                    node == *to
                        || closures
                            .roles
                            .get(&node)
                            .is_some_and(|reached| reached.contains(to))
                };
                let pair_as_written =
                    told.source == assertion.source && told.target == assertion.target;
                let pair_flipped =
                    told.source == assertion.target && told.target == assertion.source;
                if (pair_as_written && below(&query)) || (pair_flipped && below(&flip(&query))) {
                    return true;
                }
            }
        }
        false
    }

    /// The inverse of a (possibly already inverted) named object property;
    /// `None` for a property chain, which has no inverse expression.
    fn inverse_of(property: &ObjectPropertyExpression) -> Option<ObjectPropertyExpression> {
        match property {
            ObjectPropertyExpression::ObjectProperty(p) => {
                Some(ObjectPropertyExpression::InverseObjectProperty(p.clone()))
            }
            ObjectPropertyExpression::InverseObjectProperty(p) => {
                Some(ObjectPropertyExpression::ObjectProperty(p.clone()))
            }
            ObjectPropertyExpression::PropertyChain(_) => None,
        }
    }

    /// `O ⊨ DataPropertyAssertion(P,a,v)`: the completed tableau has a `P`-edge
    /// from `a`'s node to a data successor whose value equals `v`.
    fn entails_data_property_assertion(
        &self,
        assertion: &DataPropertyAssertionAxiom,
        ontology: &OntologyRef,
    ) -> Result<bool> {
        let guard = read_lock(
            ontology,
            "tasks: reading ontology for data-assertion entailment",
        )?;
        // Singleton-range witness: when the enumerated ranges asserted for `P`
        // collapse to one value, every `P`-value in every model equals it, so
        // a single forced `P`-value on `a` settles the assertion. The tableau
        // enforces a range on *told* values but never on the value it mints
        // for an existential, which is why `WebOnt-oneOf-004` needs this.
        if let Some(only) = self.forced_singleton_value(&guard, &assertion.property)
            && DatatypeValidator::literal_values_equal(&only, &assertion.value)
            && self.forces_some_data_value(&guard, &assertion.individual, &assertion.property)
        {
            return Ok(true);
        }
        let tableau = self.run_witness_tableau(&guard, &[])?;
        if !tableau.is_satisfiable() {
            return Ok(true);
        }
        let snapshot = tableau.snapshot();
        let result = match snapshot.node_of(&assertion.individual) {
            Some(n) => {
                snapshot.has_data_edge_value(n, &assertion.property.to_string(), &assertion.value)
            }
            None => false,
        };
        Ok(result)
    }

    /// `O ⊨ NegativeObjectPropertyAssertion(¬R,a,b)`: the completed tableau has
    /// no `R`-edge between `a` and `b`, and `a` and `b` are not forced equal.
    fn entails_negative_object_property_assertion(
        &self,
        assertion: &crate::ontology::NegativeObjectPropertyAssertionAxiom,
        ontology: &OntologyRef,
    ) -> Result<bool> {
        let guard = read_lock(
            ontology,
            "tasks: reading ontology for negative-object-assertion entailment",
        )?;
        let tableau = self.run_witness_tableau(&guard, &[])?;
        if !tableau.is_satisfiable() {
            return Ok(true);
        }
        let snapshot = tableau.snapshot();
        let Some(s) = snapshot.node_of(&assertion.source) else {
            return Ok(false);
        };
        let Some(t) = snapshot.node_of(&assertion.target) else {
            return Ok(false);
        };
        if s == t {
            return Ok(false); // a ≡ b: ¬R(a,b) (which requires a ≠ b) is not entailed
        }
        Ok(!snapshot.has_edge(s, t, &assertion.property.to_string()))
    }

    /// `O ⊨ NegativeDataPropertyAssertion(¬P,a,v)`: the completed tableau has no
    /// `P`-edge from `a` to a value equal to `v`.
    fn entails_negative_data_property_assertion(
        &self,
        assertion: &crate::ontology::NegativeDataPropertyAssertionAxiom,
        ontology: &OntologyRef,
    ) -> Result<bool> {
        let guard = read_lock(
            ontology,
            "tasks: reading ontology for negative-data-assertion entailment",
        )?;
        let tableau = self.run_witness_tableau(&guard, &[])?;
        if !tableau.is_satisfiable() {
            return Ok(true);
        }
        let snapshot = tableau.snapshot();
        let Some(n) = snapshot.node_of(&assertion.individual) else {
            return Ok(false);
        };
        Ok(!snapshot.has_data_edge_value(n, &assertion.property.to_string(), &assertion.value))
    }

    // ── Syntactic data-value witnesses ─────────────────────────────────────
    //
    // The tableau collapses the data successors of one `(individual,
    // property)` pair into a single node however many distinct literals the
    // ABox tells — `DataMaxCardinality(1)` over two told values is still
    // reported satisfiable — and it never constrains the value it mints for a
    // data existential against the asserted `DataOneOf` ranges. The helpers
    // below are *purely syntactic* consequences of the asserted axioms: each
    // one is a valid OWL entailment on its own, so they can only ever answer
    // `true` where the tableau was already obliged to. They cover exactly the
    // three W3C shapes that were failing on those gaps —
    // `New-Feature-DataQCR-001` (told values witness a `≥n`), `WebOnt-I5.21-002`
    // (two classes force more distinct values than an upper bound allows) and
    // `WebOnt-oneOf-004` (intersected enumerations pin the value).

    /// Whether `a` and `b` are *provably* different data values.
    ///
    /// Deliberately conservative: only literals sharing an effective datatype
    /// (an absent datatype is `xsd:string`, and neither side may carry a
    /// language tag unless both do) are compared, and then through the
    /// codebase's exact value-space oracle. Everything else answers `false`,
    /// i.e. "might denote the same value".
    fn definitely_distinct_literals(a: &Literal, b: &Literal) -> bool {
        const XSD_STRING: &str = "http://www.w3.org/2001/XMLSchema#string";
        if a.language.is_some() || b.language.is_some() {
            return a.language.is_some()
                && b.language.is_some()
                && !DatatypeValidator::literal_values_equal(a, b);
        }
        let same_datatype = match (&a.datatype, &b.datatype) {
            (None, None) => true,
            (Some(x), Some(y)) => x == y,
            (None, Some(y)) | (Some(y), None) => y.as_str() == XSD_STRING,
        };
        same_datatype && !DatatypeValidator::literal_values_equal(a, b)
    }

    /// A **lower** bound on how many distinct values a slice of literals
    /// contains: each literal either joins the cluster of a representative it
    /// is not provably different from, or becomes a new representative.
    ///
    /// Representatives are pairwise provably distinct, so the cluster count can
    /// never exceed the true number of distinct values — exactly the direction
    /// a "there are at least `k` of them" argument needs.
    fn distinct_literal_count(literals: &[&Literal]) -> usize {
        let mut representatives: Vec<&Literal> = Vec::new();
        for literal in literals {
            if !representatives
                .iter()
                .any(|r| !Self::definitely_distinct_literals(r, literal))
            {
                representatives.push(literal);
            }
        }
        representatives.len()
    }

    /// Class expressions reachable from `class` through told `SubClassOf` and
    /// `EquivalentClasses` edges, `class` itself included.
    ///
    /// Only *named* classes are expanded — an anonymous operand is a leaf of
    /// the told subsumption graph, though it is still returned so callers can
    /// inspect its own shape.
    fn subclass_closure(
        ontology: &crate::ontology::Ontology,
        class: &ClassExpression,
    ) -> Vec<ClassExpression> {
        let mut reached: Vec<ClassExpression> = Vec::new();
        let mut stack: Vec<ClassExpression> = vec![class.clone()];
        while let Some(current) = stack.pop() {
            if reached.contains(&current) {
                continue;
            }
            reached.push(current.clone());
            if !matches!(&current, ClassExpression::Class(_)) {
                continue;
            }
            for axiom in ontology.axioms() {
                match axiom {
                    Axiom::SubClassOf(a) if a.subclass == current => {
                        stack.push(a.superclass.clone());
                    }
                    Axiom::EquivalentClasses(a) => {
                        if let Some(pos) = a.classes.iter().position(|c| c == &current) {
                            for (i, c) in a.classes.iter().enumerate() {
                                if i != pos {
                                    stack.push(c.clone());
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        reached
    }

    /// Whether `expression` forces its instances to carry at least one
    /// `property`-value (a `≥1`, an existential or a `hasValue` on that
    /// property).
    fn requires_data_value(
        &self,
        ontology: &crate::ontology::Ontology,
        expression: &ClassExpression,
        property: &DataPropertyExpression,
    ) -> bool {
        let required = match expression {
            ClassExpression::DataMinCardinality {
                property: p,
                cardinality,
                ..
            } if *cardinality >= 1 => p,
            ClassExpression::DataSomeValuesFrom { property: p, .. } => p,
            ClassExpression::DataHasValue { property: p, .. } => p,
            _ => return false,
        };
        required == property || self.is_sub_data_property(ontology, required, property)
    }

    /// Whether `O` forces `individual` to have at least one `property`-value:
    /// a told assertion (directly or through a sub-property), or a class the
    /// individual belongs to — told or inherited — that requires one.
    fn forces_some_data_value(
        &self,
        ontology: &crate::ontology::Ontology,
        individual: &Individual,
        property: &DataPropertyExpression,
    ) -> bool {
        for axiom in ontology.axioms() {
            match axiom {
                Axiom::DataPropertyAssertion(a)
                    if a.individual == *individual
                        && (a.property == *property
                            || self.is_sub_data_property(ontology, &a.property, property)) =>
                {
                    return true;
                }
                Axiom::ClassAssertion(a) if a.individual == *individual => {
                    for reached in Self::subclass_closure(ontology, &a.class) {
                        if self.requires_data_value(ontology, &reached, property) {
                            return true;
                        }
                    }
                }
                _ => {}
            }
        }
        false
    }

    /// The `(data property, literal)` pairs that every instance of `class` is
    /// forced to satisfy — a `DataHasValue` reachable through the told
    /// subsumption closure.
    fn forced_data_values(
        &self,
        ontology: &crate::ontology::Ontology,
        class: &ClassExpression,
    ) -> Vec<(DataPropertyExpression, Literal)> {
        Self::subclass_closure(ontology, class)
            .into_iter()
            .filter_map(|reached| match reached {
                ClassExpression::DataHasValue { property, value } => Some((property, value)),
                _ => None,
            })
            .collect()
    }

    /// The `(data property, upper bound, filler)` triples that every instance
    /// of `class` must respect — a `DataMaxCardinality` or `DataExactCardinality`
    /// reachable through the told subsumption closure. `DataExactCardinality`
    /// contributes its `≤n` half, which is all a counting clash needs.
    fn forced_data_upper_bounds(
        &self,
        ontology: &crate::ontology::Ontology,
        class: &ClassExpression,
    ) -> Vec<(DataPropertyExpression, u32, crate::ontology::DataRange)> {
        Self::subclass_closure(ontology, class)
            .into_iter()
            .filter_map(|reached| match reached {
                ClassExpression::DataMaxCardinality {
                    property,
                    cardinality,
                    filler,
                }
                | ClassExpression::DataExactCardinality {
                    property,
                    cardinality,
                    filler,
                } => Some((property, cardinality, filler)),
                _ => None,
            })
            .collect()
    }

    /// Whether `C₁ ⊓ C₂` is unsatisfiable because the two classes force more
    /// *distinct* `P`-values onto a shared instance than an upper bound in
    /// their subsumption closure permits.
    ///
    /// W3C `WebOnt-I5.21-002`: every `Reptile` has exactly one `family-name`
    /// value, while `Amphisbaenidae` forces `"Amphisbaenidae"` and `Agamidae`
    /// forces `"Agamidae"` — two provably different literals — so no individual
    /// can be both. Each bound is applied on its own to the union of the two
    /// forced-value sets, which is sound because an instance of `C₁ ⊓ C₂` is an
    /// instance of each side and therefore carries *both* sets.
    fn data_value_conflict(
        &self,
        ontology: &crate::ontology::Ontology,
        left: &ClassExpression,
        right: &ClassExpression,
    ) -> bool {
        let left_values = self.forced_data_values(ontology, left);
        let right_values = self.forced_data_values(ontology, right);
        let bounds = self
            .forced_data_upper_bounds(ontology, left)
            .into_iter()
            .chain(self.forced_data_upper_bounds(ontology, right));
        let validator = DatatypeValidator::new();
        for (property, bound, filler) in bounds {
            // The bound only counts the values that actually lie in its
            // filler; a filler the validator declines is simply skipped, which
            // keeps the answer on the `false` side.
            let values: Vec<&Literal> = left_values
                .iter()
                .chain(right_values.iter())
                .filter(|(p, _)| *p == property)
                .filter(|(_, lit)| {
                    validator
                        .literal_satisfies_data_range(lit, &filler)
                        .unwrap_or(false)
                })
                .map(|(_, lit)| lit)
                .collect();
            if Self::distinct_literal_count(&values) > bound as usize {
                return true;
            }
        }
        false
    }

    /// Told `property`-values of `individual` that lie in `filler`: asserted
    /// `DataPropertyAssertion`s for `property` or any sub-property, plus
    /// `DataHasValue` constraints on a class the individual belongs to.
    fn told_data_values(
        &self,
        ontology: &crate::ontology::Ontology,
        individual: &Individual,
        property: &DataPropertyExpression,
        filler: &crate::ontology::DataRange,
    ) -> Vec<Literal> {
        let validator = DatatypeValidator::new();
        let mut values: Vec<Literal> = Vec::new();
        for axiom in ontology.axioms() {
            match axiom {
                Axiom::DataPropertyAssertion(a)
                    if a.individual == *individual
                        && (a.property == *property
                            || self.is_sub_data_property(ontology, &a.property, property)) =>
                {
                    values.push(a.value.clone());
                }
                Axiom::ClassAssertion(a) if a.individual == *individual => {
                    for (p, lit) in self.forced_data_values(ontology, &a.class) {
                        if p == *property || self.is_sub_data_property(ontology, &p, property) {
                            values.push(lit);
                        }
                    }
                }
                _ => {}
            }
        }
        values.retain(|lit| {
            validator
                .literal_satisfies_data_range(lit, filler)
                .unwrap_or(false)
        });
        values
    }

    /// Whether the *told* `ABox` already witnesses `individual ∈ class` for the
    /// data-cardinality / data-existential shapes: `n` pairwise distinct told
    /// values inside the filler settle `≥n P.D` outright.
    ///
    /// W3C `New-Feature-DataQCR-001` concludes `Meg : ≥2 hasName.xsd:string`
    /// from two told, provably different names; the tableau never counts them,
    /// but the `ABox` alone proves the entailment.
    pub fn told_data_witnesses_instance(
        &self,
        individual: &Individual,
        class: &ClassExpression,
        ontology: &crate::ontology::Ontology,
    ) -> bool {
        let (property, needed, filler) = match class {
            ClassExpression::DataMinCardinality {
                property,
                cardinality,
                filler,
            } => (
                property,
                usize::try_from(*cardinality).unwrap_or(usize::MAX),
                filler,
            ),
            ClassExpression::DataSomeValuesFrom { property, filler } => (property, 1, filler),
            _ => return false,
        };
        if needed == 0 {
            return true; // `≥0 P.D` holds unconditionally
        }
        let values = self.told_data_values(ontology, individual, property, filler);
        let borrowed: Vec<&Literal> = values.iter().collect();
        Self::distinct_literal_count(&borrowed) >= needed
    }

    /// The single literal every `property`-value must equal, when the
    /// `DataOneOf` ranges asserted for `property` (or a super-property)
    /// intersect in exactly one value.
    ///
    /// Non-enumeration ranges are ignored, which only *widens* the computed
    /// intersection, so a singleton answer stays sound. `None` means "no such
    /// enumeration" or "not a singleton" — never a negative answer.
    ///
    /// W3C `WebOnt-oneOf-004` concludes `p(i,"4")` from `range p {1,2,3,4}` ∧
    /// `range p {4,5,6}` ∧ `i : ≥1 p.⊤`: the intersection is `{4}`, so the
    /// value the tableau mints for `i` has no other choice.
    fn forced_singleton_value(
        &self,
        ontology: &crate::ontology::Ontology,
        property: &DataPropertyExpression,
    ) -> Option<Literal> {
        let mut intersection: Option<Vec<Literal>> = None;
        for axiom in ontology.axioms() {
            let Axiom::DataPropertyRange(a) = axiom else {
                continue;
            };
            // A range only constrains `property` when `property` is below it.
            if !self.is_sub_data_property(ontology, property, &a.property) {
                continue;
            }
            let crate::ontology::DataRange::DataOneOf(literals) = &a.range else {
                continue;
            };
            intersection = Some(match intersection {
                None => literals.clone(),
                Some(current) => current
                    .into_iter()
                    .filter(|lit| {
                        literals
                            .iter()
                            .any(|other| DatatypeValidator::literal_values_equal(lit, other))
                    })
                    .collect(),
            });
        }
        let remaining = intersection?;
        let mut distinct: Vec<&Literal> = Vec::new();
        for literal in &remaining {
            if !distinct
                .iter()
                .any(|r| !Self::definitely_distinct_literals(r, literal))
            {
                distinct.push(literal);
            }
        }
        (distinct.len() == 1).then(|| distinct[0].clone())
    }

    // Legacy helpers below this point

    /// Run a tableau consistency check
    fn run_tableau_consistency_check(
        &self,
        mut tableau: TableauAlgorithmInstance,
        statistics: &mut ReasoningStatistics,
    ) -> Result<bool> {
        debug!("Running tableau consistency check");

        let result = tableau.run()?;

        // Update statistics
        statistics.update_tableau_stats(
            tableau.get_node_count() as u64,
            tableau.get_backtrack_count() as u64,
            tableau.get_max_depth(),
            tableau.tableau_counters(),
        );

        match result {
            crate::core::tableau::TableauState::Satisfiable => Ok(true),
            crate::core::tableau::TableauState::Unsatisfiable => Ok(false),
            crate::core::tableau::TableauState::Unknown => {
                Err(Error::reasoning("Tableau returned unknown result"))
            }
        }
    }

    /// Run a tableau satisfiability check
    fn run_tableau_satisfiability_check(
        &self,
        mut tableau: TableauAlgorithmInstance,
        statistics: &mut ReasoningStatistics,
    ) -> Result<bool> {
        debug!("Running tableau satisfiability check");

        let result = tableau.run()?;

        // Update statistics
        statistics.update_tableau_stats(
            tableau.get_node_count() as u64,
            tableau.get_backtrack_count() as u64,
            tableau.get_max_depth(),
            tableau.tableau_counters(),
        );

        match result {
            crate::core::tableau::TableauState::Satisfiable => Ok(true),
            crate::core::tableau::TableauState::Unsatisfiable => Ok(false),
            crate::core::tableau::TableauState::Unknown => {
                Err(Error::reasoning("Tableau returned unknown result"))
            }
        }
    }

    /// Parse a class IRI string into a `ClassExpression`
    ///
    /// Supports simplified Manchester-style syntax:
    /// - Named classes: `<http://example.org/Class>` or `prefix:ClassName`
    /// - Intersections: `Class1 and Class2` or `Class1 ⊓ Class2`
    /// - Unions: `Class1 or Class2` or `Class1 ⊔ Class2`
    /// - Complements: `not Class` or `¬Class`
    /// - Existential: `some property Class` or `∃property.Class`
    /// - Universal: `only property Class` or `∀property.Class`
    /// - Cardinality: `min 2 property Class`, `max 5 property Class`, `exactly 3 property Class`
    /// - owl:Thing and owl:Nothing as special classes
    fn parse_class_expression(&self, class_iri: &str) -> Option<ClassExpression> {
        Self::parse_class_expr_str(class_iri)
    }

    /// Parse a class expression from a string (static helper)
    fn parse_class_expr_str(class_iri: &str) -> Option<ClassExpression> {
        let trimmed = class_iri.trim();

        // Handle empty input
        if trimmed.is_empty() {
            return None;
        }

        // Handle special OWL classes
        if trimmed == "owl:Thing" || trimmed.ends_with("#Thing") || trimmed.ends_with("/Thing") {
            return Some(ClassExpression::Class(crate::ontology::Class {
                iri: crate::ontology::IRI::new("http://www.w3.org/2002/07/owl#Thing"),
            }));
        }
        if trimmed == "owl:Nothing"
            || trimmed.ends_with("#Nothing")
            || trimmed.ends_with("/Nothing")
        {
            return Some(ClassExpression::Class(crate::ontology::Class {
                iri: crate::ontology::IRI::new("http://www.w3.org/2002/07/owl#Nothing"),
            }));
        }

        // Parse complex expressions
        // Priority order: and/or > not > restrictions > atomic

        // Check for intersection (and, ⊓)
        if let Some(parts) = Self::split_by_operator(trimmed, &["and", "⊓"])
            && parts.len() >= 2
        {
            let expressions: Vec<ClassExpression> = parts
                .iter()
                .filter_map(|p| Self::parse_class_expr_str(p))
                .collect();

            if expressions.len() == parts.len() {
                return Some(ClassExpression::ObjectIntersectionOf(expressions));
            }
        }

        // Check for union (or, ⊔)
        if let Some(parts) = Self::split_by_operator(trimmed, &["or", "⊔"])
            && parts.len() >= 2
        {
            let expressions: Vec<ClassExpression> = parts
                .iter()
                .filter_map(|p| Self::parse_class_expr_str(p))
                .collect();

            if expressions.len() == parts.len() {
                return Some(ClassExpression::ObjectUnionOf(expressions));
            }
        }

        // Check for complement (not, ¬)
        if trimmed.starts_with("not ")
            && let Some(inner) = Self::parse_class_expr_str(&trimmed[4..])
        {
            return Some(ClassExpression::ObjectComplementOf(Box::new(inner)));
        }
        if trimmed.starts_with('¬')
            && let Some(inner) = Self::parse_class_expr_str(&trimmed[3..])
        {
            // ¬ is 3 bytes in UTF-8
            return Some(ClassExpression::ObjectComplementOf(Box::new(inner)));
        }

        // Check for existential restriction (some, ∃)
        if trimmed.starts_with("some ") {
            return Self::parse_restriction(trimmed, "some", true);
        }
        if trimmed.starts_with('∃') {
            return Self::parse_restriction(trimmed, "∃", true);
        }

        // Check for universal restriction (only, ∀)
        if trimmed.starts_with("only ") {
            return Self::parse_restriction(trimmed, "only", false);
        }
        if trimmed.starts_with('∀') {
            return Self::parse_restriction(trimmed, "∀", false);
        }

        // Check for cardinality restrictions
        if trimmed.starts_with("min ")
            || trimmed.starts_with("max ")
            || trimmed.starts_with("exactly ")
        {
            return Self::parse_cardinality(trimmed);
        }

        // Default: treat as named class IRI
        // Handle angle brackets: <http://example.org/Class>
        let iri_str = if trimmed.starts_with('<') && trimmed.ends_with('>') {
            &trimmed[1..trimmed.len() - 1]
        } else {
            trimmed
        };

        Some(ClassExpression::Class(crate::ontology::Class {
            iri: crate::ontology::IRI::from(iri_str.to_string()),
        }))
    }

    /// Split a string by multiple operators, handling precedence
    fn split_by_operator(s: &str, operators: &[&str]) -> Option<Vec<String>> {
        for op in operators {
            let parts: Vec<&str> = s.split(op).collect();
            if parts.len() > 1 {
                return Some(parts.iter().map(|p| p.trim().to_string()).collect());
            }
        }
        None
    }

    /// Parse a property restriction (existential or universal)
    fn parse_restriction(s: &str, keyword: &str, is_existential: bool) -> Option<ClassExpression> {
        let after_keyword = if keyword == "∃" || keyword == "∀" {
            s[keyword.len()..].trim()
        } else {
            s[keyword.len() + 1..].trim() // +1 for space
        };

        // Format: "property.Class" or "property Class"
        let parts: Vec<&str> = if after_keyword.contains('.') {
            after_keyword.splitn(2, '.').collect()
        } else {
            after_keyword.splitn(2, ' ').collect()
        };

        if parts.len() == 2 {
            let property_iri = parts[0].trim();
            let filler_str = parts[1].trim();

            // Create property expression
            let property = crate::ontology::ObjectPropertyExpression::ObjectProperty(
                crate::ontology::ObjectProperty {
                    iri: crate::ontology::IRI::from(property_iri.to_string()),
                },
            );

            // Parse filler recursively
            if let Some(filler) = Self::parse_class_expr_str(filler_str) {
                return if is_existential {
                    Some(ClassExpression::ObjectSomeValuesFrom {
                        property,
                        filler: Box::new(filler),
                    })
                } else {
                    Some(ClassExpression::ObjectAllValuesFrom {
                        property,
                        filler: Box::new(filler),
                    })
                };
            }
        }

        None
    }

    /// Parse cardinality restrictions
    fn parse_cardinality(s: &str) -> Option<ClassExpression> {
        let parts: Vec<&str> = s.split_whitespace().collect();

        if parts.len() >= 3 {
            let (kind, rest_idx) = if parts[0] == "min" {
                ("min", 1)
            } else if parts[0] == "max" {
                ("max", 1)
            } else if parts[0] == "exactly" {
                ("exactly", 1)
            } else {
                return None;
            };

            // Parse cardinality number
            if let Ok(cardinality) = parts[rest_idx].parse::<u32>()
                && parts.len() > rest_idx + 1
            {
                let property_iri = parts[rest_idx + 1];
                let filler_str = parts[rest_idx + 2..].join(" ");

                let property = crate::ontology::ObjectPropertyExpression::ObjectProperty(
                    crate::ontology::ObjectProperty {
                        iri: crate::ontology::IRI::from(property_iri.to_string()),
                    },
                );

                // Parse filler recursively
                if let Some(filler) = Self::parse_class_expr_str(&filler_str) {
                    return match kind {
                        "min" => Some(ClassExpression::ObjectMinCardinality {
                            cardinality,
                            property,
                            filler: Box::new(filler),
                        }),
                        "max" => Some(ClassExpression::ObjectMaxCardinality {
                            cardinality,
                            property,
                            filler: Box::new(filler),
                        }),
                        "exactly" => Some(ClassExpression::ObjectExactCardinality {
                            cardinality,
                            property,
                            filler: Box::new(filler),
                        }),
                        _ => None,
                    };
                }
            }
        }

        None
    }
}
