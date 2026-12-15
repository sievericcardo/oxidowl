//! OWL 2 EL Profile Reasoner
//!
//! This module implements polynomial-time reasoning for the OWL 2 EL profile
//! using completion rules and optimized data structures.
//!
//! Features concurrent classification for improved performance on multi-core systems.

use crate::{
    Error, Result,
    config::ReasonerConfig,
    core::reasoner::ClassificationResult,
    explanation::{Explanation, ExplanationService},
    ontology::{
        Axiom, Class, ClassExpression, IRI, Individual, ObjectPropertyExpression, Ontology,
    },
};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
    time::Instant,
};
// `Mutex` was only used by the `rayon`-gated concurrent hierarchy builder,
// which now folds/reduces into per-worker maps (no shared lock).
#[cfg(feature = "rayon")]
use rayon::prelude::*;

/// EL profile reasoner with polynomial-time algorithms
#[derive(Debug)]
pub struct ELReasoner {
    /// Normalized axioms
    normalized_axioms: Vec<ELAxiom>,
    /// Concept subsumption hierarchy
    concept_hierarchy: ConceptHierarchy,
    /// Role hierarchy
    role_hierarchy: RoleHierarchy,
    /// Completion rules engine
    completion_engine: CompletionEngine,
    /// Configuration
    config: ReasonerConfig,
    /// Explanation service
    explanation_service: Option<Arc<ExplanationService>>,
    /// Statistics
    statistics: ELStatistics,
    /// Every named class of the ontology signature (B1: the classification
    /// result must cover all of them, even when no subsumption mentions them).
    signature_classes: Vec<Class>,
}

impl ELReasoner {
    /// Create a new EL reasoner
    #[must_use]
    pub fn new(config: ReasonerConfig) -> Self {
        #[allow(clippy::arc_with_non_send_sync)] // Arc shared ownership, single-threaded use here
        let explanation_service = if config
            .reasoning
            .is_enabled(crate::config::ReasoningFeature::Explanations)
        {
            Some(Arc::new(ExplanationService::new()))
        } else {
            None
        };

        // Enforce `reasoning.max_memory_mb` in the completion worklist loop.
        let mut completion_engine = CompletionEngine::new();
        completion_engine.set_memory_limit_mb(config.reasoning.max_memory_mb);

        Self {
            normalized_axioms: Vec::new(),
            concept_hierarchy: ConceptHierarchy::new(),
            role_hierarchy: RoleHierarchy::new(),
            completion_engine,
            config,
            explanation_service,
            statistics: ELStatistics::default(),
            signature_classes: Vec::new(),
        }
    }

    /// Initialize with an ontology
    pub fn initialize(&mut self, ontology: &Ontology) -> Result<()> {
        let start = Instant::now();

        // Step 0: remember every named class of the signature — the
        // classification result must cover all of them (B1), even when the
        // completion engine never derives a subsumption involving them.
        let signature_start = Instant::now();
        self.signature_classes = ontology.signature()?.classes;
        log::info!(
            "EL initialize step 0 (signature): {:?} ({} classes)",
            signature_start.elapsed(),
            self.signature_classes.len()
        );

        // Step 1: Normalize ontology to EL normal form
        let normalize_start = Instant::now();
        self.normalize_ontology(ontology)?;
        log::info!(
            "EL initialize step 1 (normalize): {:?} ({} EL axioms)",
            normalize_start.elapsed(),
            self.normalized_axioms.len()
        );

        // Step 2: Extract role hierarchy
        let roles_start = Instant::now();
        self.extract_role_hierarchy()?;

        // Step 3: Initialize completion engine
        self.completion_engine
            .initialize(&self.normalized_axioms, &self.role_hierarchy)?;
        log::info!(
            "EL initialize steps 2+3 (roles + completion seed): {:?}",
            roles_start.elapsed()
        );

        self.statistics.initialization_time = start.elapsed();
        log::info!(
            "EL initialize: {:?} ({} normalized axioms, {} signature classes)",
            self.statistics.initialization_time,
            self.normalized_axioms.len(),
            self.signature_classes.len()
        );
        Ok(())
    }

    /// Perform EL classification with optional concurrent processing
    pub fn classify(&mut self) -> Result<ClassificationResult> {
        let start = Instant::now();

        // Apply completion rules until fixpoint
        let completion_start = Instant::now();
        self.completion_engine.run_to_completion()?;
        log::info!(
            "EL phase 1/3 (completion): {:?} ({} inference steps, {} subsumption pairs)",
            completion_start.elapsed(),
            self.completion_engine.completion_steps(),
            self.completion_engine.subsumption_count()
        );

        // Build concept hierarchy from completion results
        // Use concurrent classification if enabled and rayon is available
        let hierarchy_start = Instant::now();
        #[cfg(feature = "rayon")]
        if self
            .config
            .performance
            .is_enabled(crate::config::PerformanceFeature::ParallelExpansion)
        {
            self.build_concept_hierarchy_concurrent()?;
        } else {
            self.build_concept_hierarchy()?;
        }

        #[cfg(not(feature = "rayon"))]
        self.build_concept_hierarchy()?;
        log::info!("EL phase 2/3 (hierarchy): {:?}", hierarchy_start.elapsed());

        let classification_time = start.elapsed();
        self.statistics.classification_time = classification_time;

        // Convert hierarchy to ClassificationResult format
        let convert_start = Instant::now();
        let hierarchy_map = self.convert_to_class_expression_hierarchy();
        log::info!(
            "EL phase 3/3 (conversion, {} keys): {:?}",
            hierarchy_map.len(),
            convert_start.elapsed()
        );

        Ok(ClassificationResult::new(hierarchy_map))
    }

    /// Build concept hierarchy using concurrent processing
    #[cfg(feature = "rayon")]
    fn build_concept_hierarchy_concurrent(&mut self) -> Result<()> {
        let subsumptions = self.completion_engine.get_all_subsumptions();

        // Group subsumptions by concept in parallel: every rayon worker folds
        // into its *own* local map and the partial maps are reduced at the
        // end.  The previous version shared one `Mutex<HashMap>` and locked
        // it **per subsumption pair** — 375 211 lock acquisitions serialised
        // behind a single lock (`ore_ont_10008`: 723 ms of a 2.0 s
        // classification).  Fold/reduce produces exactly the same
        // `HashMap<ELConcept, HashSet<ELConcept>>` (grouping is order-free),
        // so the hierarchy — and with it every dumped classification — is
        // unchanged.
        let final_map: HashMap<ELConcept, HashSet<ELConcept>> = subsumptions
            .par_iter()
            .fold(
                HashMap::<ELConcept, HashSet<ELConcept>>::new,
                |mut map, (sub, sup)| {
                    map.entry(sub.clone()).or_default().insert(sup.clone());
                    map
                },
            )
            .reduce(HashMap::new, |mut left, right| {
                for (sub, sups) in right {
                    left.entry(sub).or_default().extend(sups);
                }
                left
            });

        self.concept_hierarchy = ConceptHierarchy::from_subsumption_map_already_closed(final_map);

        Ok(())
    }

    /// Convert EL concept hierarchy to `ClassExpression` hierarchy.
    ///
    /// **Completeness (B1):** the completion engine only ever records a class
    /// that appears in some subsumption *pair*, so a signature class that is
    /// never the subclass of anything (e.g. the topmost `C` of `A ⊑ B ⊑ C`)
    /// — and `owl:Thing`, which no axiom mentions — used to be missing from
    /// the result.  Every signature class and `owl:Thing` are therefore seeded
    /// as keys (with an empty super-set when nothing was derived), matching
    /// the general DL classification, which keys the hierarchy by
    /// `signature() + owl:Thing`.
    fn convert_to_class_expression_hierarchy(
        &self,
    ) -> HashMap<ClassExpression, HashSet<ClassExpression>> {
        let mut result = HashMap::new();

        for (sub, sups) in self.concept_hierarchy.get_all_subsumptions() {
            let sub_expr = sub.to_class_expression();
            let sup_exprs: HashSet<_> = sups.iter().map(ELConcept::to_class_expression).collect();
            result.insert(sub_expr, sup_exprs);
        }

        for class in &self.signature_classes {
            result
                .entry(ClassExpression::Class(class.clone()))
                .or_default();
        }
        result
            .entry(ClassExpression::Class(Class::new(IRI::owl_thing())))
            .or_default();

        result
    }

    /// Check if a subsumption holds
    pub fn is_subsumed(
        &self,
        subclass: &ClassExpression,
        superclass: &ClassExpression,
    ) -> Result<bool> {
        // Convert to EL concepts and check in hierarchy
        let sub_concept = self.to_el_concept(subclass)?;
        let super_concept = self.to_el_concept(superclass)?;

        Ok(self
            .concept_hierarchy
            .is_subsumed(&sub_concept, &super_concept))
    }

    /// Get explanation for a subsumption
    pub fn explain_subsumption(
        &self,
        subclass: &ClassExpression,
        superclass: &ClassExpression,
    ) -> Result<Option<Explanation>> {
        if let Some(ref explanation_service) = self.explanation_service {
            let explanation = explanation_service.explain_subsumption(
                subclass,
                superclass,
                &self.original_axioms_as_general_axioms(),
            )?;
            Ok(Some(explanation))
        } else {
            Ok(None)
        }
    }

    /// Check if the ontology is consistent (always true for EL)
    #[must_use]
    pub fn is_consistent(&self) -> bool {
        // EL ontologies are always consistent
        true
    }

    /// Check if a class is satisfiable
    pub fn is_satisfiable(&self, class: &ClassExpression) -> Result<bool> {
        // In EL, check if class subsumes bottom
        let bottom = ClassExpression::ObjectIntersectionOf(vec![]);
        let is_bottom_subsumed = self.is_subsumed(&bottom, class)?;
        Ok(!is_bottom_subsumed)
    }

    /// Get reasoning statistics
    #[must_use]
    pub fn get_reasoning_statistics(&self) -> HashMap<String, serde_json::Value> {
        let mut stats = HashMap::new();
        stats.insert(
            "initialization_time".to_string(),
            serde_json::json!(self.statistics.initialization_time.as_millis()),
        );
        stats.insert(
            "classification_time".to_string(),
            serde_json::json!(self.statistics.classification_time.as_millis()),
        );
        stats.insert(
            "completion_steps".to_string(),
            serde_json::json!(self.statistics.completion_steps),
        );
        stats.insert(
            "memory_usage".to_string(),
            serde_json::json!(self.statistics.memory_usage),
        );
        stats
    }

    // Private methods

    fn normalize_ontology(&mut self, ontology: &Ontology) -> Result<()> {
        // Profile-optimised runs get the enhanced translation (equivalences,
        // domains, role propagation — the axioms the `profiles::selection`
        // coverage guard assumes are translated); the legacy fast path keeps
        // the historical translation bit-for-bit.
        let normalizer = if self.config.reasoning.tableau_algorithm
            == crate::config::TableauAlgorithm::ProfileOptimised
        {
            ELNormalizer::profile_optimised()
        } else {
            ELNormalizer::new()
        };
        self.normalized_axioms = normalizer.normalize_axioms(ontology.axioms())?;
        Ok(())
    }

    fn extract_role_hierarchy(&mut self) -> Result<()> {
        for axiom in &self.normalized_axioms {
            if let ELAxiom::RoleInclusion {
                sub_role,
                super_role,
            } = axiom
            {
                self.role_hierarchy
                    .add_inclusion(sub_role.clone(), super_role.clone());
            }
        }
        self.role_hierarchy.compute_transitive_closure();
        Ok(())
    }

    fn build_concept_hierarchy(&mut self) -> Result<()> {
        let subsumptions = self.completion_engine.get_all_subsumptions();
        let mut map: HashMap<ELConcept, HashSet<ELConcept>> = HashMap::new();
        for (sub, sup) in subsumptions {
            map.entry(sub).or_default().insert(sup);
        }
        self.concept_hierarchy = ConceptHierarchy::from_subsumption_map_already_closed(map);
        Ok(())
    }

    fn to_el_concept(&self, class_expr: &ClassExpression) -> Result<ELConcept> {
        match class_expr {
            ClassExpression::Class(class) => Ok(ELConcept::Atomic(class.clone())),
            ClassExpression::ObjectIntersectionOf(classes) => {
                let el_concepts: Result<Vec<_>> =
                    classes.iter().map(|c| self.to_el_concept(c)).collect();
                Ok(ELConcept::Conjunction(el_concepts?))
            }
            ClassExpression::ObjectSomeValuesFrom { property, filler } => {
                let el_concept = self.to_el_concept(filler)?;
                Ok(ELConcept::Existential {
                    role: property.clone(),
                    filler: Box::new(el_concept),
                })
            }
            _ => Err(Error::unsupported(format!(
                "Class expression not supported in EL: {class_expr:?}"
            ))),
        }
    }

    fn original_axioms_as_general_axioms(&self) -> Vec<Axiom> {
        // Convert EL axioms back to general axioms for explanation
        self.normalized_axioms
            .iter()
            .map(ELAxiom::to_general_axiom)
            .collect()
    }
}

/// EL-specific axiom representation
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ELAxiom {
    /// Concept inclusion: A ⊑ B
    ConceptInclusion { lhs: ELConcept, rhs: ELConcept },
    /// Role inclusion: r ⊑ s
    RoleInclusion {
        sub_role: ObjectPropertyExpression,
        super_role: ObjectPropertyExpression,
    },
    /// Concept assertion: A(a)
    ConceptAssertion {
        concept: ELConcept,
        individual: Individual,
    },
    /// Role assertion: r(a, b)
    RoleAssertion {
        role: ObjectPropertyExpression,
        source: Individual,
        target: Individual,
    },
}

impl ELAxiom {
    /// Convert back to general axiom for explanations
    #[must_use]
    pub fn to_general_axiom(&self) -> Axiom {
        use crate::ontology::axioms::{
            Axiom, ClassAssertionAxiom, ObjectPropertyAssertionAxiom, SubClassOfAxiom,
            SubObjectPropertyOfAxiom,
        };
        match self {
            ELAxiom::ConceptInclusion { lhs, rhs } => Axiom::SubClassOf(SubClassOfAxiom {
                id: 0,
                subclass: lhs.to_class_expression(),
                superclass: rhs.to_class_expression(),
                annotations: Vec::new(),
            }),
            ELAxiom::RoleInclusion {
                sub_role,
                super_role,
            } => Axiom::SubObjectPropertyOf(SubObjectPropertyOfAxiom {
                id: 0,
                sub_property: sub_role.clone(),
                super_property: super_role.clone(),
                annotations: Vec::new(),
            }),
            ELAxiom::ConceptAssertion {
                concept,
                individual,
            } => Axiom::ClassAssertion(ClassAssertionAxiom {
                id: 0,
                individual: individual.clone(),
                class: concept.to_class_expression(),
                annotations: Vec::new(),
            }),
            ELAxiom::RoleAssertion {
                role,
                source,
                target,
            } => Axiom::ObjectPropertyAssertion(ObjectPropertyAssertionAxiom {
                id: 0,
                source: source.clone(),
                target: target.clone(),
                property: role.clone(),
                annotations: Vec::new(),
            }),
        }
    }
}

/// EL concept representation
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ELConcept {
    /// Atomic concept
    Atomic(crate::ontology::Class),
    /// Top concept
    Top,
    /// Conjunction of concepts
    Conjunction(Vec<ELConcept>),
    /// Existential restriction
    Existential {
        role: ObjectPropertyExpression,
        filler: Box<ELConcept>,
    },
}

impl ELConcept {
    /// Convert to general class expression
    #[must_use]
    pub fn to_class_expression(&self) -> ClassExpression {
        match self {
            ELConcept::Atomic(class) => ClassExpression::Class(class.clone()),
            ELConcept::Top => ClassExpression::Class(crate::ontology::Class::new(
                crate::ontology::IRI::new("http://www.w3.org/2002/07/owl#Thing"),
            )),
            ELConcept::Conjunction(concepts) => {
                let class_exprs: Vec<_> = concepts
                    .iter()
                    .map(ELConcept::to_class_expression)
                    .collect();
                ClassExpression::ObjectIntersectionOf(class_exprs)
            }
            ELConcept::Existential { role, filler } => ClassExpression::ObjectSomeValuesFrom {
                property: role.clone(),
                filler: Box::new(filler.to_class_expression()),
            },
        }
    }

    /// Check if this concept is atomic
    #[must_use]
    pub fn is_atomic(&self) -> bool {
        matches!(self, ELConcept::Atomic(_))
    }

    /// Get all atomic concepts in this concept
    #[must_use]
    pub fn get_atomic_concepts(&self) -> HashSet<crate::ontology::Class> {
        let mut atoms = HashSet::new();
        self.collect_atomic_concepts(&mut atoms);
        atoms
    }

    fn collect_atomic_concepts(&self, atoms: &mut HashSet<crate::ontology::Class>) {
        match self {
            ELConcept::Atomic(class) => {
                atoms.insert(class.clone());
            }
            ELConcept::Conjunction(concepts) => {
                for concept in concepts {
                    concept.collect_atomic_concepts(atoms);
                }
            }
            ELConcept::Existential { filler, .. } => {
                filler.collect_atomic_concepts(atoms);
            }
            ELConcept::Top => {}
        }
    }
}

/// OWL 2 EL normal form translator.
///
/// `enhanced` selects the **profile-optimised translation** used when the
/// reasoner is configured with `TableauAlgorithm::ProfileOptimised`
/// (see `ELReasoner::normalize_ontology`): besides the legacy four
/// axiom kinds it translates `EquivalentClasses` (pairwise inclusions) and
/// `ObjectPropertyDomain` (`∃P.⊤ ⊑ D`) and propagates told existentials
/// along the role hierarchy (`A ⊑ ∃R.C`, `R ⊑ S` ⇒ `A ⊑ ∃S.C`), which is
/// exactly what the `profiles::selection` coverage guard assumes.
/// The legacy translation (default) is kept bit-for-bit so the historical
/// `TableauAlgorithm::Traditional` EL fast path never changes behaviour.
#[derive(Debug, Clone, Copy)]
pub struct ELNormalizer {
    /// Profile-optimised translation (see the type docs).
    enhanced: bool,
}

impl Default for ELNormalizer {
    fn default() -> Self {
        Self::new()
    }
}

impl ELNormalizer {
    /// Create a new normalizer (legacy translation — four axiom kinds only).
    #[must_use]
    pub fn new() -> Self {
        Self { enhanced: false }
    }

    /// Create the profile-optimised normalizer (see [`ELNormalizer`]).
    #[must_use]
    pub fn profile_optimised() -> Self {
        Self { enhanced: true }
    }

    /// Normalize axioms to EL normal form
    pub fn normalize_axioms(&self, axioms: &[Axiom]) -> Result<Vec<ELAxiom>> {
        use crate::ontology::axioms::{
            Axiom, ClassAssertionAxiom, ObjectPropertyAssertionAxiom, SubClassOfAxiom,
            SubObjectPropertyOfAxiom,
        };
        let mut el_axioms = Vec::with_capacity(axioms.len());

        for axiom in axioms {
            match axiom {
                Axiom::SubClassOf(SubClassOfAxiom {
                    subclass,
                    superclass,
                    ..
                }) => {
                    let el_sub = self.normalize_class_expression(subclass)?;
                    let normalized_sup = self.normalize_class_expression(superclass)?;
                    el_axioms.push(ELAxiom::ConceptInclusion {
                        lhs: el_sub,
                        rhs: normalized_sup,
                    });
                }
                Axiom::SubObjectPropertyOf(SubObjectPropertyOfAxiom {
                    sub_property,
                    super_property,
                    ..
                }) => {
                    el_axioms.push(ELAxiom::RoleInclusion {
                        sub_role: sub_property.clone(),
                        super_role: super_property.clone(),
                    });
                }
                Axiom::ClassAssertion(ClassAssertionAxiom {
                    individual, class, ..
                }) => {
                    let el_concept = self.normalize_class_expression(class)?;
                    el_axioms.push(ELAxiom::ConceptAssertion {
                        concept: el_concept,
                        individual: individual.clone(),
                    });
                }
                Axiom::ObjectPropertyAssertion(ObjectPropertyAssertionAxiom {
                    source,
                    target,
                    property,
                    ..
                }) => {
                    el_axioms.push(ELAxiom::RoleAssertion {
                        role: property.clone(),
                        source: source.clone(),
                        target: target.clone(),
                    });
                }
                // ── Profile-optimised translation ────────────────────────────
                // `A ≡ B ≡ …` is exactly the set of pairwise inclusions
                // (legacy translation skips the axiom, which loses `A ⊑ B`).
                Axiom::EquivalentClasses(axiom) if self.enhanced => {
                    for (i, lhs) in axiom.classes.iter().enumerate() {
                        for (j, rhs) in axiom.classes.iter().enumerate() {
                            if i == j {
                                continue;
                            }
                            let el_lhs = self.normalize_class_expression(lhs)?;
                            let el_rhs = self.normalize_class_expression(rhs)?;
                            el_axioms.push(ELAxiom::ConceptInclusion {
                                lhs: el_lhs,
                                rhs: el_rhs,
                            });
                        }
                    }
                }
                // `Domain(P, D)` is exactly `∃P.⊤ ⊑ D` (legacy translation
                // skips it, which loses `A ⊑ D` for `A ⊑ ∃P.⊤`).
                Axiom::ObjectPropertyDomain(axiom) if self.enhanced => {
                    let domain = self.normalize_class_expression(&axiom.domain)?;
                    let top = ELConcept::Atomic(crate::ontology::Class::new(
                        crate::ontology::IRI::owl_thing(),
                    ));
                    el_axioms.push(ELAxiom::ConceptInclusion {
                        lhs: ELConcept::Existential {
                            role: axiom.property.clone(),
                            filler: Box::new(top),
                        },
                        rhs: domain,
                    });
                }
                _ => {
                    // Skip non-EL axioms
                }
            }
        }

        if self.enhanced {
            el_axioms = self.propagate_role_existentials(el_axioms, axioms);
        }
        Ok(el_axioms)
    }

    /// Profile-optimised completeness step: for every told inclusion whose
    /// right-hand side is an existential `lhs ⊑ ∃R.C`, also record
    /// `lhs ⊑ ∃S.C` for every `S` with `R ⊑ S` (role hierarchies never
    /// propagate into existentials by themselves), plus `∃R.C ⊑ ∃R.⊤` when
    /// the ontology has a domain axiom that can consume it
    /// (`∃R.⊤ ⊑ D` was translated above).  Both are exact entailments; the
    /// generic subsumption closure of the completion engine chains them into
    /// the named-class hierarchy.
    fn propagate_role_existentials(
        self,
        el_axioms: Vec<ELAxiom>,
        source: &[Axiom],
    ) -> Vec<ELAxiom> {
        use std::collections::{HashMap, HashSet};

        // Role-hierarchy closure (`R ⊑ S ⊑ T` …).
        let mut role_supers: HashMap<ObjectPropertyExpression, HashSet<ObjectPropertyExpression>> =
            HashMap::new();
        for axiom in &el_axioms {
            if let ELAxiom::RoleInclusion {
                sub_role,
                super_role,
            } = axiom
            {
                role_supers
                    .entry(sub_role.clone())
                    .or_default()
                    .insert(super_role.clone());
            }
        }
        loop {
            let mut additions = Vec::new();
            for (sub, supers) in &role_supers {
                for known in supers.clone() {
                    if let Some(above) = role_supers.get(&known) {
                        for transitive in above {
                            if !supers.contains(transitive) {
                                additions.push((sub.clone(), transitive.clone()));
                            }
                        }
                    }
                }
            }
            if additions.is_empty() {
                break;
            }
            for (sub, sup) in additions {
                role_supers.entry(sub).or_default().insert(sup);
            }
        }

        let has_domain = source
            .iter()
            .any(|axiom| matches!(axiom, Axiom::ObjectPropertyDomain(_)));
        let top = || {
            ELConcept::Atomic(crate::ontology::Class::new(
                crate::ontology::IRI::owl_thing(),
            ))
        };

        let mut out = el_axioms.clone();
        for axiom in &el_axioms {
            if let ELAxiom::ConceptInclusion { lhs, rhs } = axiom
                && let ELConcept::Existential { role, filler } = rhs
            {
                if has_domain {
                    // `∃R.C ⊑ ∃R.⊤` — makes a `Domain(R, D)` (`∃R.⊤ ⊑ D`)
                    // reachable from every told `lhs ⊑ ∃R.C`.
                    out.push(ELAxiom::ConceptInclusion {
                        lhs: rhs.clone(),
                        rhs: ELConcept::Existential {
                            role: role.clone(),
                            filler: Box::new(top()),
                        },
                    });
                }
                if let Some(supers) = role_supers.get(role) {
                    for super_role in supers {
                        let propagated = ELConcept::Existential {
                            role: super_role.clone(),
                            filler: filler.clone(),
                        };
                        if has_domain {
                            out.push(ELAxiom::ConceptInclusion {
                                lhs: propagated.clone(),
                                rhs: ELConcept::Existential {
                                    role: super_role.clone(),
                                    filler: Box::new(top()),
                                },
                            });
                        }
                        out.push(ELAxiom::ConceptInclusion {
                            lhs: lhs.clone(),
                            rhs: propagated,
                        });
                    }
                }
            }
        }
        out
    }

    fn normalize_class_expression(self, class_expr: &ClassExpression) -> Result<ELConcept> {
        match class_expr {
            ClassExpression::Class(class) => Ok(ELConcept::Atomic(class.clone())),
            ClassExpression::ObjectIntersectionOf(classes) => {
                let el_concepts: Result<Vec<_>> = classes
                    .iter()
                    .map(|c| self.normalize_class_expression(c))
                    .collect();
                Ok(ELConcept::Conjunction(el_concepts?))
            }
            ClassExpression::ObjectSomeValuesFrom { property, filler } => {
                let el_filler = self.normalize_class_expression(filler)?;
                Ok(ELConcept::Existential {
                    role: property.clone(),
                    filler: Box::new(el_filler),
                })
            }
            _ => Err(Error::unsupported(format!(
                "Not supported in EL: {class_expr:?}"
            ))),
        }
    }
}

/// Concept hierarchy for EL reasoning
#[derive(Debug)]
pub struct ConceptHierarchy {
    /// Direct subsumption relationships
    subsumptions: HashMap<ELConcept, HashSet<ELConcept>>,
    /// Transitive closure of subsumptions
    transitive_subsumptions: HashMap<ELConcept, HashSet<ELConcept>>,
}

impl Default for ConceptHierarchy {
    fn default() -> Self {
        Self::new()
    }
}

impl ConceptHierarchy {
    /// Create a new concept hierarchy
    #[must_use]
    pub fn new() -> Self {
        Self {
            subsumptions: HashMap::new(),
            transitive_subsumptions: HashMap::new(),
        }
    }

    /// Build hierarchy from subsumption pairs
    #[must_use]
    pub fn from_subsumptions(subsumptions: Vec<(ELConcept, ELConcept)>) -> Self {
        let mut hierarchy = Self::new();

        for (sub, sup) in subsumptions {
            hierarchy.add_subsumption(sub, sup);
        }

        hierarchy.compute_transitive_closure();
        hierarchy
    }

    /// Build hierarchy from pre-computed subsumption map that already contains
    /// the full transitive closure (e.g., from the EL completion engine).
    /// Skips the O(n^3) Floyd-Warshall pass.
    #[must_use]
    pub fn from_subsumption_map_already_closed(
        subsumptions: HashMap<ELConcept, HashSet<ELConcept>>,
    ) -> Self {
        Self {
            transitive_subsumptions: subsumptions.clone(),
            subsumptions,
        }
    }

    /// Build hierarchy from a pre-computed subsumption map (used by concurrent classification)
    #[must_use]
    pub fn from_subsumption_map(subsumptions: HashMap<ELConcept, HashSet<ELConcept>>) -> Self {
        let mut hierarchy = Self {
            subsumptions,
            transitive_subsumptions: HashMap::new(),
        };

        hierarchy.compute_transitive_closure();
        hierarchy
    }

    /// Add a subsumption relationship
    pub fn add_subsumption(&mut self, sub: ELConcept, sup: ELConcept) {
        self.subsumptions.entry(sub).or_default().insert(sup);
    }

    /// Check if one concept subsumes another
    #[must_use]
    pub fn is_subsumed(&self, sub: &ELConcept, sup: &ELConcept) -> bool {
        self.transitive_subsumptions
            .get(sub)
            .is_some_and(|sups| sups.contains(sup))
    }

    /// Compute transitive closure of subsumptions
    pub fn compute_transitive_closure(&mut self) {
        // Floyd-Warshall algorithm for transitive closure
        let concepts: Vec<_> = self.subsumptions.keys().cloned().collect();

        // Initialize with direct subsumptions
        for (sub, sups) in &self.subsumptions {
            self.transitive_subsumptions
                .insert(sub.clone(), sups.clone());
        }

        // Compute transitive closure
        for k in &concepts {
            for i in &concepts {
                for j in &concepts {
                    if self.is_in_transitive(i, k) && self.is_in_transitive(k, j) {
                        self.transitive_subsumptions
                            .entry(i.clone())
                            .or_default()
                            .insert(j.clone());
                    }
                }
            }
        }
    }

    fn is_in_transitive(&self, sub: &ELConcept, sup: &ELConcept) -> bool {
        self.transitive_subsumptions
            .get(sub)
            .is_some_and(|sups| sups.contains(sup))
    }

    /// Convert to classification hierarchy format
    #[must_use]
    pub fn to_classification_hierarchy(&self) -> HashMap<String, Vec<String>> {
        let mut hierarchy = HashMap::with_capacity(self.transitive_subsumptions.len());

        for (sub, sups) in &self.transitive_subsumptions {
            let sub_name = format!("{sub:?}");
            let sup_names: Vec<_> = sups.iter().map(|sup| format!("{sup:?}")).collect();
            hierarchy.insert(sub_name, sup_names);
        }

        hierarchy
    }

    /// Get all subsumptions
    #[must_use]
    pub fn get_all_subsumptions(&self) -> &HashMap<ELConcept, HashSet<ELConcept>> {
        &self.transitive_subsumptions
    }
}

/// Role hierarchy for EL reasoning
#[derive(Debug, Clone)]
pub struct RoleHierarchy {
    /// Direct role inclusions
    inclusions: HashMap<ObjectPropertyExpression, HashSet<ObjectPropertyExpression>>,
    /// Transitive closure
    transitive_inclusions: HashMap<ObjectPropertyExpression, HashSet<ObjectPropertyExpression>>,
}

impl Default for RoleHierarchy {
    fn default() -> Self {
        Self::new()
    }
}

impl RoleHierarchy {
    /// Create a new role hierarchy
    #[must_use]
    pub fn new() -> Self {
        Self {
            inclusions: HashMap::new(),
            transitive_inclusions: HashMap::new(),
        }
    }

    /// Add a role inclusion
    pub fn add_inclusion(
        &mut self,
        sub_role: ObjectPropertyExpression,
        super_role: ObjectPropertyExpression,
    ) {
        self.inclusions
            .entry(sub_role)
            .or_default()
            .insert(super_role);
    }

    /// Compute transitive closure of role inclusions
    pub fn compute_transitive_closure(&mut self) {
        // Similar to concept hierarchy transitive closure
        let roles: Vec<_> = self.inclusions.keys().cloned().collect();

        // Initialize with direct inclusions
        self.transitive_inclusions = self.inclusions.clone();

        // Compute transitive closure
        for k in &roles {
            for i in &roles {
                for j in &roles {
                    if self.is_role_subsumed(i, k) && self.is_role_subsumed(k, j) {
                        self.transitive_inclusions
                            .entry(i.clone())
                            .or_default()
                            .insert(j.clone());
                    }
                }
            }
        }
    }

    /// Check if one role subsumes another
    #[must_use]
    pub fn is_role_subsumed(
        &self,
        sub_role: &ObjectPropertyExpression,
        super_role: &ObjectPropertyExpression,
    ) -> bool {
        self.transitive_inclusions
            .get(sub_role)
            .is_some_and(|sups| sups.contains(super_role))
    }

    /// Get all super-roles of a given role
    #[must_use]
    pub fn get_super_roles(
        &self,
        role: &ObjectPropertyExpression,
    ) -> HashSet<ObjectPropertyExpression> {
        self.transitive_inclusions
            .get(role)
            .cloned()
            .unwrap_or_default()
    }
}

/// Completion engine for EL reasoning
#[derive(Debug)]
pub struct CompletionEngine {
    /// Current state of completion
    state: CompletionState,
    /// Completion rules
    rules: Vec<Box<dyn CompletionRule>>,
    /// Queue of pending inferences
    queue: VecDeque<Inference>,
    /// Deduplication set: inferences already enqueued (prevent exponential blowup)
    queued: HashSet<(ELConcept, ELConcept)>,
    /// Statistics
    completion_steps: usize,
    /// RSS cap from `reasoning.max_memory_mb` (`None`/`Some(0)` = unlimited),
    /// enforced by the guard inside `run_to_completion`.
    max_memory_mb: Option<u64>,
}

impl Default for CompletionEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl CompletionEngine {
    /// Create a new completion engine
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: CompletionState::new(),
            rules: vec![
                Box::new(SubsumptionRule),
                Box::new(ConjunctionRule),
                Box::new(ExistentialRule),
                Box::new(RoleChainRule),
            ],
            queue: VecDeque::new(),
            queued: HashSet::new(),
            completion_steps: 0,
            max_memory_mb: None,
        }
    }

    /// Enforce `reasoning.max_memory_mb` in `run_to_completion`.
    /// `None`/`Some(0)` = unlimited.
    pub fn set_memory_limit_mb(&mut self, max_memory_mb: Option<u64>) {
        self.max_memory_mb = max_memory_mb;
    }

    /// Initialize with axioms and role hierarchy
    pub fn initialize(&mut self, axioms: &[ELAxiom], role_hierarchy: &RoleHierarchy) -> Result<()> {
        self.state.initialize(axioms, role_hierarchy)?;

        for axiom in axioms {
            if let ELAxiom::ConceptInclusion { lhs, rhs } = axiom {
                let inf = Inference::Subsumption {
                    sub: lhs.clone(),
                    sup: rhs.clone(),
                };
                let key = (lhs.clone(), rhs.clone());
                self.queued.insert(key);
                self.queue.push_back(inf);
            }
        }

        Ok(())
    }

    /// Run completion to fixpoint
    pub fn run_to_completion(&mut self) -> Result<()> {
        // RSS guard for the worklist loop: interval-gated sampling, so the
        // per-inference cost is a single `Instant::elapsed()` between samples.
        // `None`/`Some(0)` (`reasoning.max_memory_mb` unset or 0) = unlimited.
        let mut memory_guard =
            crate::performance::MemoryGuard::from_max_memory_mb(self.max_memory_mb);

        while let Some(inference) = self.queue.pop_front() {
            memory_guard.check()?;
            self.completion_steps += 1;

            for rule in &self.rules {
                let new_inferences = rule.apply(&inference, &mut self.state)?;
                for new_inf in new_inferences {
                    // Membership first (a clone-free index lookup), then a
                    // single `insert` that both tests and records the dedup
                    // key: the old shape cloned the key up front and probed
                    // `queued` with a separate hash lookup for every
                    // candidate, on top of the clone the membership test
                    // needed.
                    if !self.state.has_inference(&new_inf) && self.queued.insert(new_inf.to_key()) {
                        self.queue.push_back(new_inf);
                    }
                }
            }

            self.state.add_inference(inference);
        }

        Ok(())
    }

    /// Get all computed subsumptions
    #[must_use]
    pub fn get_all_subsumptions(&self) -> Vec<(ELConcept, ELConcept)> {
        self.state.get_all_subsumptions()
    }

    /// Number of inferences popped from the worklist so far (phase mark).
    #[must_use]
    pub fn completion_steps(&self) -> usize {
        self.completion_steps
    }

    /// Number of distinct subsumption pairs held by the state (phase mark).
    #[must_use]
    pub fn subsumption_count(&self) -> usize {
        self.state.subsumption_count()
    }
}

/// Completion state for EL reasoning
#[derive(Debug)]
pub struct CompletionState {
    /// Index: for each sub-concept, all its super-concepts.  This **is** the
    /// set of computed subsumptions: the pair set it replaces
    /// (`HashSet<(ELConcept, ELConcept)>`) hashed two deep concepts per
    /// insert *and* per membership probe, and every probe also cloned both
    /// operands just to build the lookup tuple (`ore_ont_10008`: 375 211
    /// worklist steps paying both costs).  [`Self::register_pair`] keeps
    /// this index and [`Self::sub_by_sup`] in sync exactly where it used to
    /// keep the pair set in sync.
    sup_by_sub: HashMap<ELConcept, HashSet<ELConcept>>,
    /// Index: for each super-concept, all its sub-concepts
    sub_by_sup: HashMap<ELConcept, HashSet<ELConcept>>,
    /// Index for the existential rule: for every known subsumption whose
    /// right-hand side is an existential `x ⊑ ∃r.f`, the pair `(x, r)` is
    /// registered under the filler key `f`.  The rule used to scan *all*
    /// `subsumptions` for every worklist inference (O(pops × subsumptions) —
    /// ~100 % of samples on `ore_ont_10008`); the index makes it
    /// O(matching partners) while producing exactly the same inference set.
    /// Kept in sync with the pair indexes (see [`Self::register_pair`]).
    existential_partners: HashMap<ELConcept, Vec<(ELConcept, ObjectPropertyExpression)>>,
    /// Role hierarchy reference
    role_hierarchy: Option<RoleHierarchy>,
}

impl Default for CompletionState {
    fn default() -> Self {
        Self::new()
    }
}

impl CompletionState {
    /// Create new completion state
    #[must_use]
    pub fn new() -> Self {
        Self {
            sup_by_sub: HashMap::new(),
            sub_by_sup: HashMap::new(),
            existential_partners: HashMap::new(),
            role_hierarchy: None,
        }
    }

    /// Initialize state with axioms
    pub fn initialize(&mut self, axioms: &[ELAxiom], role_hierarchy: &RoleHierarchy) -> Result<()> {
        self.role_hierarchy = Some(role_hierarchy.clone());

        // Initialize with direct subsumptions from axioms
        for axiom in axioms {
            if let ELAxiom::ConceptInclusion { lhs, rhs } = axiom {
                self.register_pair(lhs.clone(), rhs.clone());
            }
        }

        Ok(())
    }

    /// Insert one subsumption pair and keep every index (including
    /// [`Self::existential_partners`]) in sync with the pair set.
    /// Returns `true` when the pair was new.
    ///
    /// The by-direction indexes *are* the pair set now (see the field docs),
    /// and they are filled **eagerly** — a told axiom registered by
    /// [`Self::initialize`] is immediately visible to the completion rules.
    /// The rules are monotone, so the least fixpoint (and therefore the
    /// worklist pop count) is independent of that timing; only the order of
    /// derivations moves.
    fn register_pair(&mut self, sub: ELConcept, sup: ELConcept) -> bool {
        let is_new = self
            .sup_by_sub
            .entry(sub.clone())
            .or_default()
            .insert(sup.clone());
        if !is_new {
            return false;
        }
        self.sub_by_sup
            .entry(sup.clone())
            .or_default()
            .insert(sub.clone());
        if let ELConcept::Existential { role, filler } = &sup {
            self.existential_partners
                .entry(filler.as_ref().clone())
                .or_default()
                .push((sub, role.clone()));
        }
        true
    }

    /// Check if an inference is already known
    #[must_use]
    pub fn has_inference(&self, inference: &Inference) -> bool {
        match inference {
            Inference::Subsumption { sub, sup } => {
                // Index lookup: the pair set this replaced needed both
                // operands *cloned* to build the lookup tuple, on the hottest
                // path of the worklist loop.
                self.sup_by_sub
                    .get(sub)
                    .is_some_and(|sups| sups.contains(sup))
            }
        }
    }

    /// Add an inference to the state
    pub fn add_inference(&mut self, inference: Inference) {
        match inference {
            Inference::Subsumption { sub, sup } => {
                // `register_pair` maintains every index (and is idempotent —
                // told axioms are already registered by `initialize`).
                self.register_pair(sub, sup);
            }
        }
    }

    /// Partners `(x, r)` of known subsumptions `x ⊑ ∃r.f` for filler `f`
    /// (the existential rule's index lookup — see [`Self::existential_partners`]).
    #[must_use]
    pub fn existential_partners_of(
        &self,
        filler: &ELConcept,
    ) -> &[(ELConcept, ObjectPropertyExpression)] {
        self.existential_partners
            .get(filler)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Get all super-concepts of a given sub-concept (O(1) lookup)
    #[must_use]
    pub fn get_supers(&self, sub: &ELConcept) -> &HashSet<ELConcept> {
        static EMPTY: std::sync::LazyLock<HashSet<ELConcept>> =
            std::sync::LazyLock::new(HashSet::new);
        self.sup_by_sub.get(sub).unwrap_or(&EMPTY)
    }

    /// Get all sub-concepts of a given super-concept (O(1) lookup)
    #[must_use]
    pub fn get_subs(&self, sup: &ELConcept) -> &HashSet<ELConcept> {
        static EMPTY: std::sync::LazyLock<HashSet<ELConcept>> =
            std::sync::LazyLock::new(HashSet::new);
        self.sub_by_sup.get(sup).unwrap_or(&EMPTY)
    }

    /// Get all subsumptions
    #[must_use]
    pub fn get_all_subsumptions(&self) -> Vec<(ELConcept, ELConcept)> {
        // Flattening the by-direction index yields exactly the pair set the
        // dedicated `HashSet<(ELConcept, ELConcept)>` used to hold.
        self.sup_by_sub
            .iter()
            .flat_map(|(sub, sups)| sups.iter().map(move |sup| (sub.clone(), sup.clone())))
            .collect()
    }

    /// Number of distinct subsumption pairs (phase mark).
    #[must_use]
    pub fn subsumption_count(&self) -> usize {
        self.sup_by_sub.values().map(HashSet::len).sum()
    }

    /// Check if a subsumption holds
    #[must_use]
    pub fn has_subsumption(&self, sub: &ELConcept, sup: &ELConcept) -> bool {
        self.sup_by_sub
            .get(sub)
            .is_some_and(|sups| sups.contains(sup))
    }
}

/// Types of inferences in EL completion
#[derive(Debug, Clone)]
pub enum Inference {
    /// Subsumption inference
    Subsumption { sub: ELConcept, sup: ELConcept },
}

impl Inference {
    fn to_key(&self) -> (ELConcept, ELConcept) {
        match self {
            Inference::Subsumption { sub, sup } => (sub.clone(), sup.clone()),
        }
    }
}

/// Trait for completion rules
pub trait CompletionRule: std::fmt::Debug + Send + Sync {
    /// Apply the rule to an inference and return new inferences
    fn apply(&self, inference: &Inference, state: &mut CompletionState) -> Result<Vec<Inference>>;
}

/// Subsumption rule: A ⊑ B, B ⊑ C ⟹ A ⊑ C
#[derive(Debug)]
pub struct SubsumptionRule;

impl CompletionRule for SubsumptionRule {
    fn apply(&self, inference: &Inference, state: &mut CompletionState) -> Result<Vec<Inference>> {
        let mut new_inferences = Vec::new();

        let Inference::Subsumption { sub, sup } = inference;
        // sub ⊑ sup  ∧  sup ⊑ existing_sup  ⟹  sub ⊑ existing_sup
        for existing_sup in state.get_supers(sup) {
            new_inferences.push(Inference::Subsumption {
                sub: sub.clone(),
                sup: existing_sup.clone(),
            });
        }
        // existing_sub ⊑ sub  ∧  sub ⊑ sup  ⟹  existing_sub ⊑ sup
        for existing_sub in state.get_subs(sub) {
            new_inferences.push(Inference::Subsumption {
                sub: existing_sub.clone(),
                sup: sup.clone(),
            });
        }

        Ok(new_inferences)
    }
}

/// Conjunction rule: A ⊑ B ∩ C ⟹ A ⊑ B, A ⊑ C
#[derive(Debug)]
pub struct ConjunctionRule;

impl CompletionRule for ConjunctionRule {
    fn apply(&self, inference: &Inference, _state: &mut CompletionState) -> Result<Vec<Inference>> {
        let mut new_inferences = Vec::new();

        let Inference::Subsumption { sub, sup } = inference;
        if let ELConcept::Conjunction(concepts) = sup {
            for concept in concepts {
                new_inferences.push(Inference::Subsumption {
                    sub: sub.clone(),
                    sup: concept.clone(),
                });
            }
        }

        Ok(new_inferences)
    }
}

/// Existential rule: A ⊑ ∃r.B, B ⊑ C ⟹ A ⊑ ∃r.C
#[derive(Debug)]
pub struct ExistentialRule;

impl CompletionRule for ExistentialRule {
    fn apply(&self, inference: &Inference, state: &mut CompletionState) -> Result<Vec<Inference>> {
        let mut new_inferences = Vec::new();

        let Inference::Subsumption {
            sub: filler_sub,
            sup: parent_filler,
        } = inference;
        // Look for existential restrictions whose filler is `filler_sub`.
        // Indexed lookup (was: a full scan of `state.subsumptions` per
        // inference — O(pops × subsumptions) and ~100 % of the samples on
        // `ore_ont_10008`); produces exactly the same inference set.
        for (existing_sub, role) in state.existential_partners_of(filler_sub) {
            // existing_sub ⊑ ∃role.filler_sub, filler_sub ⊑ parent_filler ⟹ existing_sub ⊑ ∃role.parent_filler
            new_inferences.push(Inference::Subsumption {
                sub: existing_sub.clone(),
                sup: ELConcept::Existential {
                    role: role.clone(),
                    filler: Box::new(parent_filler.clone()),
                },
            });
        }

        Ok(new_inferences)
    }
}

/// Role chain rule: A ⊑ ∃r.B, B ⊑ ∃s.C, r ∘ s ⊑ t ⟹ A ⊑ ∃t.C
#[derive(Debug)]
pub struct RoleChainRule;

impl CompletionRule for RoleChainRule {
    fn apply(
        &self,
        _inference: &Inference,
        _state: &mut CompletionState,
    ) -> Result<Vec<Inference>> {
        // Role chain rule application: R1 o R2 o ... o Rn -> S
        // requires decomposing property chain axioms and matching them against
        // the current completion state. Full implementation would:
        // 1. Index property chain axioms by chain head
        // 2. For each chain, check if all chain elements have corresponding edges
        // 3. If so, add an edge for the super-property S
        Ok(Vec::new())
    }
}

/// Statistics for EL reasoning
#[derive(Debug, Default)]
pub struct ELStatistics {
    /// Time spent on initialization
    pub initialization_time: std::time::Duration,
    /// Time spent on classification
    pub classification_time: std::time::Duration,
    /// Number of completion steps
    pub completion_steps: usize,
    /// Memory usage in bytes
    pub memory_usage: usize,
}
