//! Tableau execution engine
//!
//! This module handles the main tableau expansion loop,
//! rule application, and completion checking.

use super::{
    MAX_CARDINALITY_BOUND,
    node::{ConceptLabel, NodeId, NodeType, RoleLabel},
    state::{Clash, ClashType, TableauState},
};
use crate::{
    Error, Result,
    core::{
        blocking::{BlockingChecker, BlockingStrategy as BlockingFactory, StrategyKind},
        completion::{CompletionRule, RuleApplication, RuleContext, RulePriority},
        dependency::DependencySet,
    },
    ontology::{Class, ClassExpression, IRI},
};
use log::{debug, trace, warn};
use std::{sync::Arc, time::Instant};

/// E28: re-check the configured memory budget every this many witness
/// creations / pairwise-`neq` assertions inside a cardinality rule.
///
/// The rule runs between the main loop's budget samples, so a large (but
/// parse-accepted) `n` could otherwise allocate its entire `O(n²)` inequality
/// set before the next sample. The hyper engine uses the same interval for its
/// fact/inequality work budget.
const CARDINALITY_LOOP_CHECK_INTERVAL: usize = 256;

/// Tableau execution engine
pub struct TableauExecutor;

/// Pre-extracted `RBox` (role-axiom) data for one tableau.
///
/// Phase C: [`TableauExecutor::apply_role_rules`] runs on **every** iteration
/// of the expansion loop and used to re-scan `ontology.axioms()` from scratch
/// each time — allocating a `String` per matching property (the profile
/// attributed ≈41% of the consumer run to this sweep, ≈27% of the total to
/// `RoleLabel` `Display` → `String` → grow/malloc/memmove alone).
///
/// The extraction depends only on the (immutable) ontology, so it is computed
/// once on the first sweep, stored in [`super::Tableau::rbox_cache`] behind an
/// `Arc`, and re-used by every subsequent sweep. Every field holds exactly the
/// value the per-sweep extraction produced for the same axiom, so `RBox`
/// semantics — role inclusions, transitivity, symmetry, reflexivity, inverse
/// pairs, property chains, domain/range, data-property `RBox`, functional /
/// inverse-functional merging, functional data-property value clashes,
/// `HasKey`, and the role-constraint clashes — are unchanged.
#[derive(Debug, Default)]
pub struct RBoxCache {
    /// `TransitiveObjectProperty(P)` role names.
    pub transitive: Vec<String>,
    /// `SymmetricObjectProperty(P)` role names.
    pub symmetric: Vec<String>,
    /// `AsymmetricObjectProperty(P)` role names.
    pub asymmetric: Vec<String>,
    /// `IrreflexiveObjectProperty(P)` role names.
    pub irreflexive: Vec<String>,
    /// `ReflexiveObjectProperty(P)` role names.
    pub reflexive: Vec<String>,
    /// `FunctionalObjectProperty(P)` role names.
    pub functional: Vec<String>,
    /// `InverseFunctionalObjectProperty(P)` role names.
    pub inverse_functional: Vec<String>,
    /// `FunctionalDataProperty(P)` data-role names. Enforced in
    /// `TableauExecutor::apply_role_rules` (§8b): a node whose two data
    /// successors for `P` carry distinct literal values is a clash.
    pub functional_data: Vec<String>,
    /// `(sub, super)` role inclusions from `SubObjectPropertyOf` (simple) and
    /// `EquivalentObjectProperties` (both directions).
    pub inclusions: Vec<(String, String)>,
    /// `(P, Q)` pairs from `InverseObjectProperties(P, Q)` (symmetric).
    pub inverse_pairs: Vec<(String, String)>,
    /// `(chain, super)` property chains `R1∘…∘Rn ⊑ S` with `n ≥ 1`.
    pub chains: Vec<(Vec<String>, String)>,
    /// `(role, class)` from `ObjectPropertyDomain`.
    pub domains: Vec<(String, ClassExpression)>,
    /// `(role, class)` from `ObjectPropertyRange`.
    pub ranges: Vec<(String, ClassExpression)>,
    /// `(sub, super)` data-role inclusions from `SubDataPropertyOf` and
    /// `EquivalentDataProperties` (both directions).
    pub data_inclusions: Vec<(String, String)>,
    /// `(role, class)` from `DataPropertyDomain`.
    pub data_domains: Vec<(String, ClassExpression)>,
    /// `(role, range)` from `DataPropertyRange`.
    pub data_ranges: Vec<(String, crate::ontology::DataRange)>,
    /// `(p, q)` pairs from `DisjointObjectProperties`.
    pub disjoint_pairs: Vec<(String, String)>,
    /// `(p, q)` pairs from `DisjointDataProperties` — **effective** pairs: closed
    /// over `data_inclusions` (sub/equivalent data properties) and stored in both
    /// orders, so the `RBox` sweep's membership test is a plain pair lookup.
    /// Enforced in `TableauExecutor::apply_role_rules` (§8c, F-02): a node whose
    /// two data successors carry equal literals under a disjoint pair is a clash.
    /// (The compiled clause can never fire — `ClauseChecker` binds a data atom's
    /// second argument to a *node id*, while data successors are one node per
    /// value.)
    pub disjoint_data_pairs: Vec<(String, String)>,
    /// `HasKey(C, object-props, data-props)` axioms.
    pub has_keys: Vec<(
        ClassExpression,
        Vec<crate::ontology::ObjectPropertyExpression>,
        Vec<crate::ontology::DataPropertyExpression>,
    )>,
}

impl RBoxCache {
    /// Extract the role-axiom data of `ontology`.
    ///
    /// The `match` below is the verbatim body of the extraction that used to
    /// run inside [`TableauExecutor::apply_role_rules`] on every sweep — only
    /// the destination moved (from per-call locals into `self`).
    #[must_use]
    pub fn build(ontology: &crate::ontology::Ontology) -> Self {
        use crate::ontology::{Axiom, ObjectPropertyExpression};

        // IRIs used *as data properties* anywhere in the ontology. A
        // `FunctionalProperty` declaration on such an IRI is a functional
        // **data** property (the W3C corpus writes
        // `<owl:FunctionalProperty rdf:ID="fp"/>` *before*
        // `<owl:DatatypeProperty rdf:about="#fp"/>`, and the parser mints the
        // object-typed axiom first — there is no later repair pass). Without
        // this set, `fp` never reaches `functional_data` and two distinct
        // literals on one individual go unnoticed (W3C
        // `WebOnt-miscellaneous-203/204`: false-consistent). The object-side
        // check stays registered too — it is a no-op for an IRI with no
        // object edges.
        let data_property_iris: std::collections::HashSet<String> = ontology
            .axioms()
            .iter()
            .filter_map(|a| match a {
                Axiom::Declaration(d) => match &d.entity {
                    crate::ontology::axioms::Entity::DataProperty(iri) => Some(iri.to_string()),
                    _ => None,
                },
                Axiom::DataPropertyAssertion(x) => Some(x.property.to_string()),
                Axiom::NegativeDataPropertyAssertion(x) => Some(x.property.to_string()),
                Axiom::DataPropertyDomain(x) => Some(x.property.to_string()),
                Axiom::DataPropertyRange(x) => Some(x.property.to_string()),
                Axiom::EquivalentDataProperties(x) => Some(
                    x.properties
                        .iter()
                        .map(std::string::ToString::to_string)
                        .collect::<Vec<_>>()
                        .join("\0"),
                ),
                _ => None,
            })
            .flat_map(|joined| joined.split('\0').map(str::to_string).collect::<Vec<_>>())
            .collect();

        let mut cache = Self::default();
        for axiom in ontology.axioms() {
            match axiom {
                Axiom::TransitiveObjectProperty(a) => cache.transitive.push(a.property.to_string()),
                Axiom::SymmetricObjectProperty(a) => cache.symmetric.push(a.property.to_string()),
                Axiom::AsymmetricObjectProperty(a) => cache.asymmetric.push(a.property.to_string()),
                Axiom::IrreflexiveObjectProperty(a) => {
                    cache.irreflexive.push(a.property.to_string());
                }
                Axiom::ReflexiveObjectProperty(a) => cache.reflexive.push(a.property.to_string()),
                Axiom::FunctionalObjectProperty(a) => {
                    // E37: `FunctionalObjectProperty(ObjectInverseOf(p))` is
                    // exactly `InverseFunctionalObjectProperty(p)`. Storing
                    // `a.property.to_string()` verbatim produced `inv(<iri>)`,
                    // while ABox edges carry the plain IRI, so the
                    // inverse-functional sweep matched nothing and the axiom
                    // was silently unenforced (false `consistent`). Normalise
                    // to the plain IRI in `inverse_functional`, which is the
                    // intended home for this constraint. Never add the plain
                    // IRI to `functional` too: that would enforce the wrong
                    // direction (a single subject with two p-values).
                    if let ObjectPropertyExpression::InverseObjectProperty(inverse) = &a.property {
                        let name = inverse.iri.to_string();
                        if !cache.inverse_functional.contains(&name) {
                            cache.inverse_functional.push(name);
                        }
                    } else {
                        let name = a.property.to_string();
                        if data_property_iris.contains(&name) {
                            // Functionality declared before the property's data
                            // typing was known: enforce it on the *data* side
                            // only. Leaving it in the object list as well would
                            // let `merge_forced_equal_successors` treat the data
                            // value nodes as object successors and collapse them
                            // (source cleared + clashed) before
                            // `check_functional_data_property` can see the two
                            // distinct literals (W3C WebOnt-miscellaneous-203/204).
                            cache.functional_data.push(name);
                        } else {
                            cache.functional.push(name);
                        }
                    }
                }
                Axiom::FunctionalDataProperty(a) => {
                    cache.functional_data.push(a.property.to_string());
                }
                Axiom::InverseFunctionalObjectProperty(a) => {
                    // Symmetric E37 case: `InverseFunctional(inv(p))` ≡
                    // `Functional(p)` (∀y,x,z p(y,x) ∧ p(y,z) → x=z). Route
                    // it through the same data-typing decision as a named
                    // `FunctionalObjectProperty(p)`.
                    if let ObjectPropertyExpression::InverseObjectProperty(inverse) = &a.property {
                        let name = inverse.iri.to_string();
                        if data_property_iris.contains(&name) {
                            if !cache.functional_data.contains(&name) {
                                cache.functional_data.push(name);
                            }
                        } else if !cache.functional.contains(&name) {
                            cache.functional.push(name);
                        }
                    } else {
                        let name = a.property.to_string();
                        if !cache.inverse_functional.contains(&name) {
                            cache.inverse_functional.push(name);
                        }
                    }
                }
                Axiom::InverseObjectProperties(a) => {
                    cache
                        .inverse_pairs
                        .push((a.property1.to_string(), a.property2.to_string()));
                }
                Axiom::EquivalentObjectProperties(a) => {
                    // Equivalent properties are bidirectional role inclusions.
                    let names: Vec<String> = a
                        .properties
                        .iter()
                        .map(std::string::ToString::to_string)
                        .collect();
                    for i in 0..names.len() {
                        for j in (i + 1)..names.len() {
                            cache.inclusions.push((names[i].clone(), names[j].clone()));
                            cache.inclusions.push((names[j].clone(), names[i].clone()));
                        }
                    }
                }
                Axiom::EquivalentDataProperties(a) => {
                    // Equivalent data properties are bidirectional *data*-role
                    // inclusions (the data twin of `EquivalentObjectProperties`
                    // above): every asserted value of one property counts under
                    // the other through §7b's `data_inclusions` materialisation,
                    // so `FunctionalDataProperty(P)` + `EquivalentDataProperties(P,Q)`
                    // clashes on two distinct `Q` values for one individual.
                    let names: Vec<String> = a
                        .properties
                        .iter()
                        .map(std::string::ToString::to_string)
                        .collect();
                    for i in 0..names.len() {
                        for j in (i + 1)..names.len() {
                            cache
                                .data_inclusions
                                .push((names[i].clone(), names[j].clone()));
                            cache
                                .data_inclusions
                                .push((names[j].clone(), names[i].clone()));
                        }
                    }
                }
                Axiom::SubObjectPropertyOf(a) => {
                    if let ObjectPropertyExpression::PropertyChain(chain) = &a.sub_property {
                        let super_name = a.super_property.to_string();
                        if !matches!(a.super_property, ObjectPropertyExpression::PropertyChain(_)) {
                            let chain_names: Vec<String> =
                                chain.iter().map(std::string::ToString::to_string).collect();
                            if !chain_names.is_empty() {
                                cache.chains.push((chain_names, super_name));
                            }
                        }
                    } else {
                        let sub_name = a.sub_property.to_string();
                        let super_name = a.super_property.to_string();
                        if sub_name != super_name {
                            cache.inclusions.push((sub_name, super_name));
                        }
                    }
                }
                Axiom::ObjectPropertyDomain(a) => {
                    cache
                        .domains
                        .push((a.property.to_string(), a.domain.clone()));
                }
                Axiom::ObjectPropertyRange(a) => {
                    cache.ranges.push((a.property.to_string(), a.range.clone()));
                }
                Axiom::SubDataPropertyOf(a) => {
                    let sub_name = a.sub_property.to_string();
                    let super_name = a.super_property.to_string();
                    if sub_name != super_name {
                        cache.data_inclusions.push((sub_name, super_name));
                    }
                }
                Axiom::DataPropertyDomain(a) => {
                    cache
                        .data_domains
                        .push((a.property.to_string(), a.domain.clone()));
                }
                Axiom::DataPropertyRange(a) => {
                    cache
                        .data_ranges
                        .push((a.property.to_string(), a.range.clone()));
                }
                Axiom::DisjointObjectProperties(a) => {
                    let names: Vec<String> = a
                        .properties
                        .iter()
                        .map(std::string::ToString::to_string)
                        .collect();
                    for i in 0..names.len() {
                        for j in (i + 1)..names.len() {
                            cache
                                .disjoint_pairs
                                .push((names[i].clone(), names[j].clone()));
                        }
                    }
                }
                Axiom::DisjointDataProperties(a) => {
                    let names: Vec<String> = a
                        .properties
                        .iter()
                        .map(std::string::ToString::to_string)
                        .collect();
                    for i in 0..names.len() {
                        for j in (i + 1)..names.len() {
                            cache
                                .disjoint_data_pairs
                                .push((names[i].clone(), names[j].clone()));
                        }
                    }
                }
                Axiom::HasKey(a) => cache.has_keys.push((
                    a.class.clone(),
                    a.object_properties.clone(),
                    a.data_properties.clone(),
                )),
                _ => {}
            }
        }
        // F-02: close the disjoint data pairs over the sub/equivalent data-property
        // inclusions (see `disjoint_data_pairs`).
        cache.close_disjoint_data_pairs();
        cache
    }

    /// Close [`Self::disjoint_data_pairs`] over [`Self::data_inclusions`] (F-02).
    ///
    /// `DisjointDataProperties(p, q)` also forbids the *same literal value* on
    /// `(r₁, r₂)` whenever `r₁ ⊑ p` and `r₂ ⊑ q` — the sub-property direction of
    /// OWL 2 semantics (`r₁(x,v) → p(x,v)`), with `EquivalentDataProperties`
    /// covered by the bidirectional inclusion entries. The result stores **both**
    /// orders of every effective pair so the sweep can test membership directly.
    fn close_disjoint_data_pairs(&mut self) {
        if self.disjoint_data_pairs.is_empty() {
            return;
        }

        // role → transitive super-roles over the data-property inclusions.
        let mut supers: std::collections::HashMap<String, std::collections::HashSet<String>> =
            std::collections::HashMap::new();
        for (sub, sup) in &self.data_inclusions {
            supers.entry(sub.clone()).or_default().insert(sup.clone());
        }
        loop {
            let mut changed = false;
            let keys: Vec<String> = supers.keys().cloned().collect();
            for k in keys {
                let direct = supers.get(&k).cloned().unwrap_or_default();
                let mut extra: std::collections::HashSet<String> = std::collections::HashSet::new();
                for m in &direct {
                    if let Some(ms) = supers.get(m) {
                        extra.extend(ms.iter().cloned());
                    }
                }
                if !extra.is_empty() {
                    let t = supers.entry(k).or_default();
                    for v in extra {
                        if t.insert(v) {
                            changed = true;
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }

        // Every data-property role mentioned anywhere in the inclusions or the raw
        // disjoint pairs — the candidate r₁ / r₂ of an effective pair.
        let mut all_roles: std::collections::HashSet<String> = std::collections::HashSet::new();
        for (sub, sup) in &self.data_inclusions {
            all_roles.insert(sub.clone());
            all_roles.insert(sup.clone());
        }
        for (p, q) in &self.disjoint_data_pairs {
            all_roles.insert(p.clone());
            all_roles.insert(q.clone());
        }

        let raw = std::mem::take(&mut self.disjoint_data_pairs);
        for (p, q) in raw {
            for r1 in &all_roles {
                if r1 != &p && !supers.get(r1).is_some_and(|s| s.contains(&p)) {
                    continue;
                }
                for r2 in &all_roles {
                    if r2 != &q && !supers.get(r2).is_some_and(|s| s.contains(&q)) {
                        continue;
                    }
                    self.disjoint_data_pairs.push((r1.clone(), r2.clone()));
                    self.disjoint_data_pairs.push((r2.clone(), r1.clone()));
                }
            }
        }
    }
}

impl TableauExecutor {
    /// Convert an `ObjectPropertyExpression` to a role name string using Display (not Debug).
    /// Using Display avoids the extra `Atomic(...)` / `Inverse(...)` wrapping that Debug adds,
    /// and is consistent between SOME-rule generation and ALL/AtLeast/AtMost lookups.
    #[inline]
    fn prop_to_role_name(prop: &crate::ontology::ObjectPropertyExpression) -> String {
        prop.to_string()
    }

    /// Allocation-free `prop_to_role_name(prop) == role` (Phase C).
    ///
    /// Exactly the comparison the callers below used to make with a freshly
    /// formatted `String`, resolved by matching the `Display` form of each
    /// `ObjectPropertyExpression` variant against `role` byte-wise:
    /// `ObjectProperty` → IRI, `InverseObjectProperty` → `inv(IRI)` (compared
    /// in `inv(` … `)` form without allocating), `PropertyChain` → falls back
    /// to the formatted comparison (its `Display` is a ` ∘ `-joined list; chains
    /// never reach these call sites in practice).
    #[inline]
    fn prop_matches_role(prop: &crate::ontology::ObjectPropertyExpression, role: &str) -> bool {
        use crate::ontology::ObjectPropertyExpression as OPE;
        match prop {
            OPE::ObjectProperty(p) => p.iri.as_str() == role,
            OPE::InverseObjectProperty(p) => role
                .strip_prefix("inv(")
                .and_then(|rest| rest.strip_suffix(')'))
                .is_some_and(|inner| inner == p.iri.as_str()),
            OPE::PropertyChain(_) => Self::prop_to_role_name(prop) == role,
        }
    }

    /// `owl:bottomObjectProperty` relates no pair, so an existential over it
    /// can never be witnessed (W3C `New-Feature-BottomObjectProperty-001`).
    ///
    /// Also used by [`Self::detect_told_bottom_role_facts`] for a **told**
    /// `owl:bottomObjectProperty` edge, which carries no restriction label for
    /// [`Self::node_concept_clash`] to see.
    #[inline]
    fn is_bottom_object_property(prop: &crate::ontology::ObjectPropertyExpression) -> bool {
        matches!(
            prop,
            crate::ontology::ObjectPropertyExpression::ObjectProperty(p)
                if p.iri.as_str() == crate::ontology::vocabulary::owl::BOTTOM_OBJECT_PROPERTY
        )
    }

    /// `owl:topObjectProperty` relates every pair (W3C
    /// `New-Feature-TopObjectProperty-001`).
    ///
    /// `pub(crate)`: `Reasoner::derived_type_candidates` uses it to nominate
    /// the filler of a top-role universal as a type candidate for *every*
    /// individual (the top relation reaches the whole domain).
    #[inline]
    pub(crate) fn is_top_object_property(prop: &crate::ontology::ObjectPropertyExpression) -> bool {
        matches!(
            prop,
            crate::ontology::ObjectPropertyExpression::ObjectProperty(p)
                if p.iri.as_str() == crate::ontology::vocabulary::owl::TOP_OBJECT_PROPERTY
        )
    }

    /// `owl:bottomDataProperty` relates no value — the data twin of
    /// [`Self::is_bottom_object_property`] (W3C
    /// `New-Feature-BottomDataProperty-001`).
    ///
    /// Also used by [`Self::detect_told_bottom_role_facts`] for a **told**
    /// `owl:bottomDataProperty` value.
    #[inline]
    fn is_bottom_data_property(prop: &crate::ontology::DataPropertyExpression) -> bool {
        matches!(
            prop,
            crate::ontology::DataPropertyExpression::DataProperty(p)
                if p.iri.as_str() == crate::ontology::vocabulary::owl::BOTTOM_DATA_PROPERTY
        )
    }

    /// Allocation-free `DataPropertyExpression` role comparison (Phase C).
    ///
    /// `DataPropertyExpression` has a single variant whose `Display` is the
    /// property IRI, so this is exactly `prop.to_string() == role` without the
    /// per-call `String` allocation.
    #[inline]
    fn data_prop_matches_role(prop: &crate::ontology::DataPropertyExpression, role: &str) -> bool {
        use crate::ontology::DataPropertyExpression as DPE;
        match prop {
            DPE::DataProperty(p) => p.iri.as_str() == role,
        }
    }

    /// Convert `ConceptLabel` to `ClassExpression` for rule contexts
    fn concept_label_to_class_expression(concept: &ConceptLabel) -> Result<ClassExpression> {
        match concept {
            ConceptLabel::Atomic(name) => {
                // Create a simple atomic class
                Ok(ClassExpression::Class(Class {
                    iri: IRI::new(name),
                }))
            }
            ConceptLabel::Complex(class_expr) => Ok((**class_expr).clone()),
            _ => {
                // Unrecognized ConceptLabel variant mapped to a sentinel class.
                // In a complete implementation, each variant (Nominal, MetaAssertion, etc.)
                // would be converted to its corresponding ClassExpression representation.
                Ok(ClassExpression::Class(Class {
                    iri: IRI::new("http://example.org/temp"),
                }))
            }
        }
    }

    /// Helper to create `RuleApplication` with proper fields
    #[allow(dead_code)]
    fn create_rule_application(
        rule: CompletionRule,
        node_id: NodeId,
        priority: RulePriority,
        concept: &ConceptLabel,
    ) -> Result<RuleApplication> {
        let class_expr = Self::concept_label_to_class_expression(concept)?;
        Ok(RuleApplication {
            rule,
            node: node_id.to_string(),
            context: RuleContext::Concept {
                concept: class_expr,
                dependencies: Arc::new(DependencySet::new()),
            },
            priority,
            dependencies: Arc::new(DependencySet::new()),
        })
    }
    /// Run the main tableau expansion loop
    pub fn run(tableau: &mut super::Tableau) -> Result<TableauState> {
        let start_time = Instant::now();
        debug!("Starting tableau expansion");

        // Strict policy is about the *construct*, not the data: an unknown
        // datatype IRI or facet in any data range is a hard reasoning error
        // even when that range has no values. Ignore mode only warns (once per
        // distinct IRI). The hypertableau engine has its own entry point and
        // keeps declining these ontologies (F26).
        tableau
            .datatype_validator
            .check_data_ranges(tableau.ontology.as_ref())?;

        // Initialize root node if needed
        if tableau.nodes.is_empty() {
            Self::create_root_node(tableau)?;
        }

        // Post-seeding bottom-role scan (W3C `New-Feature-BottomObjectProperty-001`
        // / `New-Feature-BottomDataProperty-001`): a told `owl:bottomObjectProperty`
        // edge or `owl:bottomDataProperty` value is false in *every* interpretation,
        // so the branch can only close as `Unsatisfiable`. Registered here rather
        // than in `Tableau::process_axiom` because that arm is shared with hyper —
        // see `detect_told_bottom_role_facts`. The clash is picked up by the
        // initial-state sweep below (or, with no nominal, by the loop's
        // `has_clashes()` arm, which runs even when nothing is dirty).
        let told_bottom_fact = Self::detect_told_bottom_role_facts(tableau)?;
        if told_bottom_fact {
            debug!("Told bottom-role fact (owl:bottomObjectProperty / owl:bottomDataProperty)");
        }

        // Detect clashes in initial state (only needed if there are Nominal nodes with ClassAssertions)
        // This is an expensive operation, so we skip it if there are no individuals
        let has_nominal_nodes = tableau
            .nodes
            .iter()
            .any(|n| n.node_type == NodeType::Nominal);
        if has_nominal_nodes {
            // Seed dirty_nodes with all Nominal/Generated nodes so the initial detect_clashes
            // checks them (ontology loading inserts concepts directly, bypassing add_concept_to_node)
            tableau.dirty_nodes.extend(
                tableau
                    .nodes
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| n.node_type != NodeType::Root)
                    .map(|(i, _)| i),
            );
            Self::detect_clashes(tableau)?;
            if tableau.clash_detector.has_clashes() {
                debug!("Clash detected in initial state, tableau is unsatisfiable");
                tableau.state = TableauState::Unsatisfiable;
                return Ok(tableau.state);
            }
        }

        // Create the blocking checker for this run. It is created once and reused across
        // iterations so that strategy-local state (signature caches, compared pairs, etc.)
        // persists between blocking updates.
        let mut blocking_checker: Box<dyn BlockingChecker> =
            BlockingFactory::create_checker(tableau.blocking_strategy)?;
        debug!(
            "Tableau blocking enabled with strategy {:?}",
            tableau.blocking_strategy
        );

        // RSS guard for this expansion run.  Owned by the loop (no shared
        // state): samples at most once per ~300 ms, so calling `check()` on
        // every iteration costs a single `Instant::elapsed()` between samples.
        // `None`/`0` (`reasoning.max_memory_mb` unset or 0) = unlimited.
        let mut memory_guard =
            crate::performance::MemoryGuard::from_max_memory_mb(tableau.config.max_memory_mb);

        // Set when the expansion loop aborts because `reasoning.timeout` elapsed.
        // A timed-out tableau must NOT be reported as satisfiable: `Unknown` is
        // propagated to the callers (`run_tableau_*`), which turn it into
        // `Err("Tableau returned unknown result")` instead of a false answer.
        let mut timed_out = false;

        // Seed the search-state memo with the initial state so a backtrack that
        // unwinds to it is recognised as a cycle (see `search_state_hash`).
        tableau
            .visited_states
            .insert(Self::search_state_hash(tableau));

        // Main expansion loop
        loop {
            if tableau.state != TableauState::Unknown {
                break;
            }
            tableau.statistics.expansion_iterations += 1;

            // Process pending clashes from dirty nodes. This also covers clashes introduced
            // by a merge applied during backtracking, even when the rule queue is empty.
            // `has_clashes()` is included so a clash registered directly by an alternative
            // (e.g. a cardinality clash while re-resolving an exceeded ≤n) is handled even
            // when no node was marked dirty.
            if !tableau.dirty_nodes.is_empty() || tableau.clash_detector.has_clashes() {
                Self::detect_clashes(tableau)?;
                if tableau.clash_detector.has_clashes() {
                    if Self::attempt_backtrack(tableau)? {
                        continue;
                    }
                    debug!("Clash detected, no backtrack points available - unsatisfiable");
                    tableau.state = TableauState::Unsatisfiable;
                    break;
                }
            }

            // Check for timeout
            if let Some(timeout) = tableau.config.timeout
                && start_time.elapsed() > timeout
            {
                warn!("Tableau expansion timed out");
                tableau.state = TableauState::Unknown;
                timed_out = true;
                break;
            }

            // Check for memory limit (interval-gated RSS sampling).  Aborts
            // with `Err` instead of letting the OS OOM-kill the process —
            // a pathological ontology can never deplete the host.
            memory_guard.check()?;

            // Workstream A5: RBox role-rule pass (transitivity, symmetry, reflexivity,
            // role inclusions, property chains, domain/range, functional/inverse-functional
            // merging, HasKey, and the role-constraint clashes). If it derived anything new
            // (edges, concepts, merges) or registered a clash we re-enter the loop so clash
            // detection and the queued rules see the updated state.
            if Self::apply_role_rules(tableau)? {
                continue;
            }

            // Generic safety net: any DL clause with role atoms and an empty head whose body
            // is satisfied is turned into a clash.
            if Self::check_role_clause_violations(tableau)? {
                continue;
            }

            // Get next rule application
            let Some(rule_app) = Arc::make_mut(&mut tableau.pending_queue).pop_front() else {
                // Queue exhausted: the tableau is saturated. E33: evaluate the
                // rules whose antecedent is a role-successor/nominal shape
                // rather than a label. A derivation through the normal
                // `add_concept_to_node` path may queue rules and dirty nodes,
                // so re-enter the fixpoint; otherwise the tableau is complete.
                if tableau.evaluate_complex_antecedent_rules()? {
                    continue;
                }
                // Completion-only HasSelf derivation (see
                // `derive_has_self_labels`): the labels land now, and only a
                // *clash* may send the search back in (a `¬HasSelf` pair).
                // Re-entering unconditionally would let the freshly derived
                // labels change blocking signatures mid-search — they defeat
                // the textbook subset direction (no earlier blocker carries
                // them yet), the unblocked nodes re-cascade the functional
                // merge search and the fixture never settles (W3C
                // `Consistent-but-all-unsat`). A clean derivation completes on
                // the spot: the labels are already in the closure the
                // entailment path inspects.
                // Completion-only HasSelf derivation (see
                // `derive_has_self_labels`), and *only* a genuine
                // `HasSelf(R) ⊓ ¬HasSelf(R)` contradiction may send the
                // search back in. Any other latent clash discovered here
                // (e.g. a `seed_concept`-seeded label pair that never marked
                // its node dirty) must NOT re-enter: the backtrack would drop
                // the freshly derived labels, the next completion would
                // re-derive and re-find the same clash — an unbounded
                // complete↔backtrack oscillation (W3C
                // `Consistent-but-all-unsat` ran 6 746 completion cycles).
                if !Self::derive_has_self_labels(tableau)?.is_empty() {
                    continue;
                }
                // W3C top-role universals: `∀owl:topObjectProperty.F` holds of
                // every node, including ones minted after its ALL rule ran (no
                // top edge exists for the new-successor hook). Sweep before
                // closing the branch; a change re-enters the fixpoint so the
                // queued rules and any clash are handled by the normal path.
                if Self::apply_top_object_property_universals(tableau)? {
                    continue;
                }
                debug!("Tableau is complete and satisfiable");
                tableau.state = TableauState::Satisfiable;
                break;
            };

            // Blocked nodes must not be re-expanded: skip any rule targeted at a blocked node.
            // This is what guarantees termination for cyclic TBoxes (e.g. C ⊑ ∃R.C chains).
            // Nominal and Root nodes are never marked blocked, so their rules are never skipped.
            if let Ok(node_id) = rule_app.node.parse::<NodeId>()
                && let Some(node) = tableau.nodes.get(node_id)
                && node.is_blocked()
            {
                trace!(
                    "Skipping rule {:?} for blocked node {}",
                    rule_app.rule, node_id
                );
                // Re-validate *only when labels actually changed*: `add_concept_to_node`
                // elsewhere in this loop bumps `label_revision`, so if a label moved
                // since the last `update_blocking` this call really recomputes — which
                // is what lets a node whose blocker became invalid (label/subset
                // shifted) get re-queued here. That re-queue is load-bearing for
                // W3C `…-613` (`A.2`'s conjuncts → `p.comp → ≥1 P.1` → the `≤0`
                // clash); dropping this call made `dl-035`'s cousin `dl-613` FAIL.
                //
                // F37 hardening (gh40): we deliberately do **not** call
                // `touch_label_revision()` here any more. That forced a full
                // `label_revision` bump — and therefore a full O(n²)
                // `update_blocking` → `fallback_subset_blocker` → `is_subset`
                // sweep — on *every* blocked-rule skip even when nothing changed,
                // which × many pending rules produced the 2h54m livelock.
                // Honouring the `label_revision == blocking_revision` cache makes
                // the skip-path recompute a cheap early-return unless labels truly
                // moved, while `fallback_subset_blocker` is separately bounded by
                // its per-pass `visited` set + `budget`.
                //
                // Deterministic rules only: a re-queued *disjunction* would mint a
                // fresh choice point on every skip (the clash→restore→re-choose
                // cycle of `Consistent-but-all-unsat`/`description-logic-905`
                // grows an unbounded choice stack), so `Or` entries are dropped —
                // matching pre-existing behaviour; the label survives and any later
                // unblock re-queues through the normal label-add path.
                let keep = matches!(rule_app.rule, crate::core::completion::CompletionRule::Or);
                Self::update_blocking(tableau, &mut blocking_checker)?;
                if !keep && tableau.nodes.get(node_id).is_some_and(|n| !n.is_blocked()) {
                    Arc::make_mut(&mut tableau.pending_queue).push_back(rule_app);
                }
                continue;
            }

            // Apply the rule
            Self::apply_rule(tableau, rule_app)?;

            // Re-run clash detection after every rule application so that clashes
            // introduced by expansion (e.g. AND-rule adding A and ¬A) are caught.
            Self::detect_clashes(tableau)?;
            if tableau.clash_detector.has_clashes() {
                if Self::attempt_backtrack(tableau)? {
                    continue;
                }
                debug!("Clash detected, no backtrack points available - unsatisfiable");
                tableau.state = TableauState::Unsatisfiable;
                break;
            }

            // Phase 2: Check for DL clause violations during expansion
            // This catches inconsistencies that only appear during reasoning
            Self::check_clause_violations(tableau)?;
            if tableau.state == TableauState::Unsatisfiable {
                debug!("Clause violation detected, tableau is unsatisfiable");
                break;
            }

            // Update blocking information (marks newly created successors as blocked)
            Self::update_blocking(tableau, &mut blocking_checker)?;

            // Check if tableau is complete
            if Self::is_complete(tableau) {
                // E33: the queue is empty and every node is fully expanded —
                // decide the role-successor/nominal antecedents before closing
                // the branch (see the queue-empty arm above).
                if tableau.evaluate_complex_antecedent_rules()? {
                    continue;
                }
                // Same top-role sweep as in the queue-empty arm: a witness
                // minted while the `∀owl:topObjectProperty.F` rule was already
                // spent still has to receive `F` before the branch closes.
                if Self::apply_top_object_property_universals(tableau)? {
                    continue;
                }
                debug!("Tableau is complete and satisfiable");
                tableau.state = TableauState::Satisfiable;
                break;
            }
        }

        // If we exit the loop with Unknown state but no clashes, the tableau is
        // satisfiable — EXCEPT after a timeout (or a memory-limit abort, which
        // returns `Err` above): an interrupted expansion proves nothing, so the
        // state stays `Unknown` and callers must surface an error rather than a
        // silently wrong answer.
        if tableau.state == TableauState::Unknown
            && !timed_out
            && !tableau.clash_detector.has_clashes()
        {
            debug!("Tableau finished with no pending rules and no clashes - satisfiable");
            tableau.state = TableauState::Satisfiable;
        }

        // R3: publish this run's signature-rebuild count (the regression handle
        // for "unread signatures are never rebuilt").
        tableau.statistics.signature_recomputations = blocking_checker.signature_recomputations();

        tableau.statistics.finalize();
        debug!(
            "Tableau expansion completed with state: {:?}",
            tableau.state
        );

        Ok(tableau.state)
    }

    /// Create the root node for the tableau
    fn create_root_node(tableau: &mut super::Tableau) -> Result<NodeId> {
        let node_id = tableau.nodes.len();
        let node = super::node::TableauNode::new(node_id, NodeType::Root);

        tableau.nodes.push(node);
        tableau.statistics.increment_nodes();
        // Phase D: a fresh node is a new blocking input.
        tableau.touch_label_revision();

        Ok(node_id)
    }

    /// Apply a completion rule
    fn apply_rule(tableau: &mut super::Tableau, rule_app: RuleApplication) -> Result<()> {
        trace!(
            "Applying rule: {:?} to node: {}",
            rule_app.rule, rule_app.node
        );

        tableau.statistics.increment_rule_applications();

        match rule_app.rule {
            CompletionRule::And => Self::apply_and_rule(tableau, rule_app)?,
            CompletionRule::Or => Self::apply_or_rule(tableau, rule_app)?,
            CompletionRule::Some => Self::apply_some_rule(tableau, rule_app)?,
            CompletionRule::All => Self::apply_all_rule(tableau, rule_app)?,
            CompletionRule::AtLeast => Self::apply_at_least_rule(tableau, rule_app)?,
            CompletionRule::AtMost => Self::apply_at_most_rule(tableau, rule_app)?,
            CompletionRule::Nominal => Self::apply_nominal_rule(tableau, rule_app)?,
            CompletionRule::Self_ => Self::apply_self_rule(tableau, rule_app)?,
            CompletionRule::HasValue => Self::apply_has_value_rule(tableau, rule_app)?,
            CompletionRule::Choose => Self::apply_choose_rule(tableau, rule_app)?,
            CompletionRule::Datatype => Self::apply_datatype_rule(tableau, rule_app)?,
            CompletionRule::Unfold => Self::apply_unfold_rule(tableau, rule_app)?,
            CompletionRule::PropertyChain => Self::apply_property_chain_rule(tableau, rule_app)?,
            CompletionRule::Guess => Self::apply_guess_rule(tableau, rule_app)?,
            CompletionRule::QuotedTriple => Self::apply_quoted_triple_rule(tableau, rule_app)?,
            CompletionRule::MetaAssertion => Self::apply_meta_assertion_rule(tableau, rule_app)?,
        }

        Ok(())
    }

    /// Apply the AND rule (intersection)
    /// Expands C ⊓ D by adding both C and D to the node's concept set
    fn apply_and_rule(tableau: &mut super::Tableau, rule_app: RuleApplication) -> Result<()> {
        let node_id: NodeId = rule_app
            .node
            .parse()
            .map_err(|_| Error::reasoning(format!("Invalid node ID: {}", rule_app.node)))?;

        // Extract concepts from the intersection
        if let RuleContext::Concept { concept, .. } = &rule_app.context {
            match concept {
                ClassExpression::ObjectIntersectionOf(conjuncts) => {
                    // Add each conjunct to the node. `add_concept_to_node` re-queues the
                    // rule for any complex conjunct, so nested constructors
                    // (∃R.C, {a}, ≤nR.C, …) introduced by expansion are expanded too
                    // (workstream A6 — single queueing path via add_concept_to_node).
                    for conjunct in conjuncts {
                        let concept_label = ConceptLabel::Complex(Box::new(conjunct.clone()));
                        tableau.add_concept_to_node(node_id, concept_label)?;
                    }
                    debug!(
                        "Applied AND rule at node {}: added {} conjuncts",
                        node_id,
                        conjuncts.len()
                    );
                }
                _ => {
                    debug!("AND rule called on non-intersection concept");
                }
            }
        }
        Ok(())
    }

    /// Apply the OR rule (union) - creates branches
    /// Expands C ⊔ D by non-deterministically choosing one disjunct
    fn apply_or_rule(tableau: &mut super::Tableau, rule_app: RuleApplication) -> Result<()> {
        let node_id: NodeId = rule_app
            .node
            .parse()
            .map_err(|_| Error::reasoning(format!("Invalid node ID: {}", rule_app.node)))?;

        if let RuleContext::Concept {
            concept,
            dependencies,
        } = &rule_app.context
        {
            match concept {
                ClassExpression::ObjectUnionOf(disjuncts) => {
                    if disjuncts.is_empty() {
                        return Ok(());
                    }

                    // Check if any disjunct is already present
                    if let Some(node) = tableau.nodes.get(node_id) {
                        for disjunct in disjuncts {
                            let label = ConceptLabel::Complex(Box::new(disjunct.clone()));
                            if node.concepts.contains(&label) {
                                debug!("OR rule: disjunct already present at node {node_id}");
                                return Ok(());
                            }
                        }
                    }

                    // Snapshot *before* the first disjunct is applied so that backtracking
                    // to an alternative undoes the first choice: the disjuncts are mutually
                    // exclusive alternatives, not conjuncts. Restoring a state that already
                    // contains disjunct[0] would keep the (possibly clashing) first choice on
                    // the node forever, making sound ontologies such as
                    // `A ⊑ (B ⊔ C)`, `A ⊑ ¬B`, `A(a)` (model: a ∈ C) report unsatisfiable.
                    let saved_state = Self::snapshot_state(tableau);

                    // Apply the first disjunct immediately.
                    let first_disjunct = &disjuncts[0];
                    let concept_label = ConceptLabel::Complex(Box::new(first_disjunct.clone()));
                    tableau.add_concept_to_node(node_id, concept_label)?;
                    debug!(
                        "Applied OR rule at node {node_id}: selected first of {} disjunct(s)",
                        disjuncts.len()
                    );

                    // For each remaining disjunct, create a backtrack point.
                    if disjuncts.len() > 1 {
                        for (idx, disjunct) in disjuncts.iter().enumerate().skip(1) {
                            let label = ConceptLabel::Complex(Box::new(disjunct.clone()));
                            let backtrack_point = super::BacktrackPoint {
                                id: tableau.backtrack_stack.len() + idx,
                                node_id,
                                choice: super::Choice::Disjunction {
                                    concepts: vec![label],
                                    chosen_index: idx,
                                },
                                saved_state: saved_state.clone(),
                                dependencies: Arc::clone(dependencies),
                            };
                            tableau.backtrack_stack.push(backtrack_point);
                            debug!(
                                "OR rule at node {node_id}: pushed alternative disjunct {idx} as backtrack point"
                            );
                        }
                    }
                }
                _ => {
                    debug!("OR rule called on non-union concept");
                }
            }
        }
        Ok(())
    }

    /// Apply the SOME rule (existential quantification)
    /// Expands ∃R.C by creating a new successor node with R-edge and adding C to it.
    ///
    /// Reuse rule (E31): a non-nominal filler `C` reuses an existing R-successor
    /// **only when that successor already satisfies `C`** (via
    /// [`super::Tableau::node_satisfies_expression`], the same label/intersection
    /// test the forward rules use). Otherwise a fresh successor carrying `C` is
    /// created. Gating reuse on the filler keeps activation idempotent for a
    /// repeated `∃R.B` while still materialising a second witness for
    /// `∃R.B1 ⊓ ∃R.E`: the old `existing_successors.is_empty()` test reused the
    /// first successor unconditionally and silently dropped the second filler, so
    /// `Functional(R)` never got the two successors it must merge.
    ///
    /// When the filler is a single nominal `{a}`, the successor is *not* a fresh
    /// generated node: it reuses (or creates) the nominal node for `a`, so that
    /// `∃R.{a}` (and `≥1 R.{a}`) interacts correctly with `≤n R.…` — the nominal
    /// is counted exactly once and no spurious successors are minted.
    fn apply_some_rule(tableau: &mut super::Tableau, rule_app: RuleApplication) -> Result<()> {
        let node_id: NodeId = rule_app
            .node
            .parse()
            .map_err(|_| Error::reasoning(format!("Invalid node ID: {}", rule_app.node)))?;

        if let RuleContext::Concept { concept, .. } = &rule_app.context {
            match concept {
                ClassExpression::ObjectSomeValuesFrom { property, filler } => {
                    let role_name = Self::prop_to_role_name(property);

                    // Existing R-successors of the source node.
                    let existing_successors: Vec<NodeId> = tableau
                        .nodes
                        .get(node_id)
                        .and_then(|n| n.role_successors.get(role_name.as_str()))
                        .map(|succs| succs.iter().copied().collect())
                        .unwrap_or_default();

                    // A single-nominal filler must be witnessed by the nominal node itself.
                    let nominal_target = match &**filler {
                        ClassExpression::ObjectOneOf(individuals) if individuals.len() == 1 => {
                            Some(tableau.get_or_create_nominal_node(&individuals[0])?)
                        }
                        _ => None,
                    };

                    // We must create/attach a successor iff:
                    //  - the filler is a nominal and it is not already an R-successor, or
                    //  - the filler is not a nominal and no R-successor already satisfies it.
                    //
                    // The non-nominal test is filler-aware (E31): reusing the first
                    // successor whenever *any* exists silently discarded a second,
                    // disjoint filler (`A ⊑ ∃R.B1`, `A ⊑ ∃R.E`) and hid the
                    // functionality clash that forces the two witnesses equal.
                    let need_new = match nominal_target {
                        Some(target) => !existing_successors.contains(&target),
                        None => !existing_successors.iter().any(|&succ| {
                            tableau.nodes.get(succ).is_some_and(|n| {
                                super::Tableau::node_satisfies_expression(n, filler)
                            })
                        }),
                    };

                    if need_new {
                        // Reuse the nominal node for `{a}`, otherwise create a generated node.
                        let new_node_id = match nominal_target {
                            Some(target) => target,
                            None => tableau.add_node(NodeType::Generated)?,
                        };

                        // Add R-edge from current node to the successor
                        let role_label = RoleLabel::Atomic(role_name.clone());
                        tableau.add_edge(node_id, new_node_id, role_label)?;

                        // Add filler concept to the successor. The Nominal label for a
                        // reused nominal node is added by `get_or_create_nominal_node`.
                        let filler_label = ConceptLabel::Complex(filler.clone());
                        tableau.add_concept_to_node(new_node_id, filler_label)?;
                        // `⊤ ⊑ φ` GCIs apply to existential witnesses too
                        // (see `Tableau::thing_label`).
                        tableau.add_concept_to_node(new_node_id, super::Tableau::thing_label())?;

                        // Propagate any ∀R.X concepts already on the source node to
                        // the new successor.  This handles the case where the ALL rule
                        // ran (finding no successors) before the SOME rule created one.
                        let all_concepts: Vec<ClassExpression> = tableau
                            .nodes
                            .get(node_id)
                            .map(|n| {
                                n.concepts
                                    .iter()
                                    .filter_map(|c| {
                                        if let ConceptLabel::Complex(expr) = c
                                            && let ClassExpression::ObjectAllValuesFrom {
                                                property: p,
                                                filler: f,
                                            } = &**expr
                                            && Self::prop_matches_role(p, role_name.as_str())
                                        {
                                            return Some(*f.clone());
                                        }
                                        None
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();

                        for all_filler in all_concepts {
                            let all_label = ConceptLabel::Complex(Box::new(all_filler));
                            tableau.add_concept_to_node(new_node_id, all_label)?;
                        }

                        // A fresh successor can push the source past a `≤n R.X`
                        // constraint. Do **not** decide that here: an inline clash
                        // would skip the merge that `≤n` is entitled to perform
                        // (E31b regression: `≤1 R.⊤` + `∃R.B` + `∃R.C` was reported
                        // inconsistent although the two witnesses may be one node).
                        // Re-queue the AtMost rule instead; it runs
                        // `resolve_max_cardinality`, which merges excess successors
                        // through `Choice::AtMostMerge` (with backtracking) and only
                        // clashes when no two successors can be merged. This is the
                        // same obligation path the `≥n` rule uses after minting
                        // witnesses.
                        Self::re_queue_max_rules_for_role(tableau, node_id, &role_name)?;

                        debug!(
                            "Applied SOME rule at node {node_id}: created successor node {new_node_id}"
                        );
                    }
                }
                _ => {
                    debug!("SOME rule called on non-existential concept");
                }
            }
        }
        Ok(())
    }

    /// Apply the ALL rule (universal quantification)
    /// Expands ∀R.C by adding C to all existing R-successors
    fn apply_all_rule(tableau: &mut super::Tableau, rule_app: RuleApplication) -> Result<()> {
        let node_id: NodeId = rule_app
            .node
            .parse()
            .map_err(|_| Error::reasoning(format!("Invalid node ID: {}", rule_app.node)))?;

        if let RuleContext::Concept { concept, .. } = &rule_app.context {
            match concept {
                ClassExpression::ObjectAllValuesFrom { property, filler } => {
                    // W3C `New-Feature-TopObjectProperty-001` /
                    // `∀owl:topObjectProperty.C`: the top relation holds of
                    // **every** pair of the domain, so the filler holds of
                    // every node. The generic walk below only ever visits
                    // *existing* `R`-successors — and no clause can assert an
                    // `owl:topObjectProperty` edge, so `role_successors` is
                    // always empty for it and the constraint was silently
                    // dropped (wrong `Satisfiable`, dead query gate). The
                    // `is_top_object_property` / `is_bottom_object_property`
                    // helpers already existed for the SOME/clash paths; the
                    // ALL rule simply never consulted them.
                    if Self::is_top_object_property(property) {
                        let pushed = Self::push_filler_to_all_nodes(tableau, filler)?;
                        debug!(
                            "Applied ALL rule (top role) at node {node_id}: filler pushed to {pushed} nodes"
                        );
                        return Ok(());
                    }

                    let role_name = Self::prop_to_role_name(property);

                    // Find all R-successors
                    let successors: Vec<NodeId> = tableau
                        .nodes
                        .get(node_id)
                        .and_then(|n| n.role_successors.get(role_name.as_str()))
                        .map(|succs| succs.iter().copied().collect())
                        .unwrap_or_default();

                    let successor_count = successors.len();

                    // Add filler concept to each successor
                    let filler_label = ConceptLabel::Complex(filler.clone());
                    for successor_id in successors {
                        tableau.add_concept_to_node(successor_id, filler_label.clone())?;
                    }

                    if successor_count > 0 {
                        debug!(
                            "Applied ALL rule at node {node_id}: propagated to {successor_count} successors"
                        );
                    }
                }
                _ => {
                    debug!("ALL rule called on non-universal concept");
                }
            }
        }
        Ok(())
    }

    /// Push `filler` onto **every** node that stands for an individual — i.e.
    /// every node except the TBox-encoding `Root` (a meta-artifact: not a
    /// member of the domain, clash-exempt, never a blocking candidate).
    ///
    /// This is the top-role half of the ALL rule: `owl:topObjectProperty`
    /// relates every pair, so `∀owl:topObjectProperty.F` constrains the whole
    /// domain instead of an (always empty) successor set. Returns how many
    /// nodes actually gained the label.
    ///
    /// A label that is already present is skipped *before* the call, so the
    /// named-superclass unfold inside `add_concept_to_node` cannot re-run for
    /// a label the node already carries (the same "unfold runs unconditionally"
    /// trap the `merge_nodes_trail` journal fix had to handle).
    fn push_filler_to_all_nodes(
        tableau: &mut super::Tableau,
        filler: &ClassExpression,
    ) -> Result<usize> {
        let label = ConceptLabel::Complex(Box::new(filler.clone()));
        let mut pushed = 0usize;
        for i in 0..tableau.nodes.len() {
            if tableau.nodes[i].node_type == NodeType::Root
                || tableau.nodes[i].concepts.contains(&label)
            {
                continue;
            }
            tableau.add_concept_to_node(i, label.clone())?;
            pushed += 1;
        }
        Ok(pushed)
    }

    /// W3C top-role universal sweep: push every `∀owl:topObjectProperty.F`
    /// filler onto every individual-bearing node.
    ///
    /// `apply_all_rule` handles the label *when it fires*, but nodes created
    /// **afterwards** (the SOME/`≥n`/data rules mint witnesses all the time)
    /// never see it: the existing new-successor hook in [`Self::apply_some_rule`]
    /// only re-propagates `∀R.X` labels of the *source* node onto its new
    /// `R`-successor, and there is no top-role edge for it to fire on. Rather
    /// than hooking node creation (a write-site set that cannot be made
    /// exhaustive — `TableauNode::concepts` is `pub`), this sweep reads the
    /// authoritative label sets at the two points where the engine is about to
    /// declare the branch `Satisfiable`, so a node minted at any earlier moment
    /// is covered by construction.
    ///
    /// Returns `true` when the sweep changed something (new labels or newly
    /// queued rules) so the caller re-enters the fixpoint instead of closing
    /// the branch with pending work.
    fn apply_top_object_property_universals(tableau: &mut super::Tableau) -> Result<bool> {
        // Distinct `∀owl:topObjectProperty.F` fillers currently labelled anywhere.
        let mut fillers: Vec<ClassExpression> = Vec::new();
        for node in &tableau.nodes {
            for c in &node.concepts {
                if let ConceptLabel::Complex(expr) = c
                    && let ClassExpression::ObjectAllValuesFrom { property, filler } = &**expr
                    && Self::is_top_object_property(property)
                    && !fillers.contains(filler.as_ref())
                {
                    fillers.push((**filler).clone());
                }
            }
        }
        if fillers.is_empty() {
            return Ok(false);
        }

        // Label counts + queue length are the two things a push can move; the
        // named-superclass unfold inside `add_concept_to_node` may queue rules
        // even for a filler the node already carries, so the queue must be part
        // of the "did anything happen" test.
        let labels_before: usize = tableau.nodes.iter().map(|n| n.concepts.len()).sum();
        let queue_before = tableau.pending_queue.len();
        for filler in &fillers {
            Self::push_filler_to_all_nodes(tableau, filler)?;
        }
        let labels_after: usize = tableau.nodes.iter().map(|n| n.concepts.len()).sum();
        Ok(labels_after != labels_before || tableau.pending_queue.len() != queue_before)
    }

    /// E28: reject a cardinality bound above [`MAX_CARDINALITY_BOUND`] before
    /// the rule allocates witnesses or the quadratic `neq` set.
    ///
    /// The hyper engine rejects the same bound at parse time (shared constant),
    /// so neither the engine nor its traditional fallback can be driven into
    /// the multi-gigabyte `O(n²)` allocation by an adversarial `n`.
    fn ensure_supported_cardinality_bound(cardinality: u32) -> Result<()> {
        if cardinality > MAX_CARDINALITY_BOUND {
            debug!(
                "rejecting cardinality bound {cardinality}: exceeds MAX_CARDINALITY_BOUND ({MAX_CARDINALITY_BOUND})"
            );
            return Err(Error::reasoning(
                "cardinality bound exceeds the supported maximum",
            ));
        }
        Ok(())
    }

    /// E28: the in-rule memory guard for a cardinality expansion, created only
    /// when the bound is large enough for the periodic check to matter (a
    /// sub-256 loop cannot cross the guard's 300 ms sampling interval).
    fn cardinality_loop_guard(
        tableau: &super::Tableau,
        cardinality: u32,
    ) -> Option<crate::performance::MemoryGuard> {
        (cardinality as usize >= CARDINALITY_LOOP_CHECK_INTERVAL).then(|| {
            crate::performance::MemoryGuard::from_max_memory_mb(tableau.config.max_memory_mb)
        })
    }

    /// E28: sample the guard when `iteration` is on the shared 256-step
    /// cadence. No-op when the expansion was too small to need a guard.
    fn check_cardinality_loop_budget(
        guard: &mut Option<crate::performance::MemoryGuard>,
        iteration: usize,
    ) -> Result<()> {
        if iteration.is_multiple_of(CARDINALITY_LOOP_CHECK_INTERVAL)
            && let Some(guard) = guard.as_mut()
        {
            guard.check()?;
        }
        Ok(())
    }

    /// Apply the AT LEAST rule (minimum cardinality)
    /// Expands ≥nR.C by ensuring at least n distinct R-successors with concept C.
    ///
    /// Correctness notes (workstream A3):
    /// - Successors are counted *filler-aware*: only R-successors that already satisfy the
    ///   filler C are counted, so `≥1 R.C ⊓ ≥1 R.D` creates one successor per filler.
    /// - The `cardinality` witnesses are pairwise distinct: freshly created successors are
    ///   marked `≠` both with each other and with the pre-existing filler-successors they
    ///   join. This is what lets a later `≤n R.C` detect that the witnesses cannot be merged.
    /// - `≥n R.{a}` with n > 1 is unsatisfiable (a single nominal can only witness one
    ///   R-successor) — a cardinality clash is registered instead of looping.
    fn apply_at_least_rule(tableau: &mut super::Tableau, rule_app: RuleApplication) -> Result<()> {
        let node_id: NodeId = rule_app
            .node
            .parse()
            .map_err(|_| Error::reasoning(format!("Invalid node ID: {}", rule_app.node)))?;

        if let RuleContext::Concept { concept, .. } = &rule_app.context {
            match concept {
                ClassExpression::ObjectMinCardinality {
                    property,
                    cardinality,
                    filler,
                } => {
                    Self::apply_at_least_cardinality(
                        tableau,
                        node_id,
                        property,
                        *cardinality,
                        filler,
                    )?;
                }
                // `=n R.C` may reach this rule directly (exact-cardinality dispatch).
                ClassExpression::ObjectExactCardinality {
                    property,
                    cardinality,
                    filler,
                } => {
                    Self::apply_at_least_cardinality(
                        tableau,
                        node_id,
                        property,
                        *cardinality,
                        filler,
                    )?;
                }
                _ => {
                    debug!("AT_LEAST rule called on non-min-cardinality concept");
                }
            }
        }
        Ok(())
    }

    /// Shared implementation of the ≥-rule for `≥n R.C`.
    fn apply_at_least_cardinality(
        tableau: &mut super::Tableau,
        node_id: NodeId,
        property: &crate::ontology::ObjectPropertyExpression,
        cardinality: u32,
        filler: &ClassExpression,
    ) -> Result<()> {
        // The root is a TBox encoding, not an individual: minting `≥n`
        // witnesses there creates spurious successors (and spurious filler
        // clashes) for consistent TBoxes with no instance — the same bug
        // class the DATATYPE rule guards against. Real individuals get their
        // own `≥n` labels unfolded onto them.
        if tableau
            .nodes
            .get(node_id)
            .is_some_and(|n| n.node_type == NodeType::Root)
        {
            debug!("AT_LEAST skipped at root node {node_id} (TBox encoding)");
            return Ok(());
        }

        Self::ensure_supported_cardinality_bound(cardinality)?;
        let role_name = Self::prop_to_role_name(property);

        // A single-nominal filler `≥1 R.{a}` is witnessed by the nominal node itself
        // (never a fresh node). Higher nominal cardinalities are unsatisfiable.
        if let ClassExpression::ObjectOneOf(individuals) = filler
            && individuals.len() == 1
        {
            let target = tableau.get_or_create_nominal_node(&individuals[0])?;
            if cardinality > 1 {
                let clash = Clash {
                    clash_type: ClashType::Cardinality {
                        role: RoleLabel::Atomic(role_name.clone()),
                        node: node_id,
                        min_cardinality: cardinality,
                        max_cardinality: u32::MAX,
                    },
                    nodes: vec![node_id],
                    dependencies: Arc::new(DependencySet::new()),
                    explanation: format!(
                        "Node {node_id} requires ≥{cardinality} R-successors each equal to {{{}}} but a single nominal individual can witness only one",
                        individuals[0]
                    ),
                };
                tableau.clash_detector.add_clash(clash);
                tableau.statistics.increment_clashes();
                log::warn!(
                    "Cardinality clash at node {node_id}: ≥{cardinality} R.{} is unsatisfiable",
                    individuals[0]
                );
                return Ok(());
            }

            let existing_successors = tableau
                .nodes
                .get(node_id)
                .and_then(|n| n.role_successors.get(role_name.as_str()))
                .cloned()
                .unwrap_or_default();
            if !existing_successors.contains(&target) {
                let role_label = RoleLabel::Atomic(role_name.clone());
                tableau.add_edge(node_id, target, role_label)?;
                let filler_label = ConceptLabel::Complex(Box::new(filler.clone()));
                tableau.add_concept_to_node(target, filler_label)?;
                debug!(
                    "Applied AT_LEAST rule at node {node_id}: reused nominal successor {target}"
                );
            }
            return Ok(());
        }

        // Filler-aware counting: existing R-successors that already satisfy the filler.
        let existing_successors =
            Self::collect_object_successors(tableau, node_id, &role_name, filler);
        let existing_count = existing_successors.len();

        // Create additional successors if needed
        let needed = (cardinality as usize).saturating_sub(existing_count);
        let role_label = RoleLabel::Atomic(role_name.clone());
        let filler_label = ConceptLabel::Complex(Box::new(filler.clone()));

        // E28: the witness loop and the `n(n−1)/2` inequality loop run between
        // the main loop's budget samples. Sample the configured memory budget
        // every 256 iterations so a large bound fails in a controlled way
        // instead of exhausting memory. The shared constant caps `n`; this is
        // the in-loop guard.
        let mut memory_guard = Self::cardinality_loop_guard(tableau, cardinality);

        let mut created: Vec<NodeId> = Vec::with_capacity(needed);
        for iteration in 0..needed {
            Self::check_cardinality_loop_budget(&mut memory_guard, iteration)?;
            let new_node_id = tableau.add_node(NodeType::Generated)?;
            tableau.add_edge(node_id, new_node_id, role_label.clone())?;
            tableau.add_concept_to_node(new_node_id, filler_label.clone())?;
            // `⊤ ⊑ φ` GCIs apply to existential witnesses too
            // (see `Tableau::thing_label`).
            tableau.add_concept_to_node(new_node_id, super::Tableau::thing_label())?;
            created.push(new_node_id);
        }

        if needed > 0 {
            // The `cardinality` witnesses (existing filler-successors + fresh ones) must be
            // pairwise distinct. `add_inequality` skips pairs that both carry the same
            // nominal label (A2/A3 nominal note).
            let all_witnesses: Vec<NodeId> = existing_successors
                .iter()
                .chain(created.iter())
                .copied()
                .collect();
            let mut pair_checks = 0usize;
            for i in 0..all_witnesses.len() {
                for j in (i + 1)..all_witnesses.len() {
                    Self::check_cardinality_loop_budget(&mut memory_guard, pair_checks)?;
                    tableau.add_inequality(all_witnesses[i], all_witnesses[j]);
                    pair_checks += 1;
                }
            }

            // Fresh successors may push the count above an existing ≤n R.C at this node;
            // re-queue the AtMost rules for the same role so the excess is merged/clashed.
            Self::re_queue_max_rules_for_role(tableau, node_id, &role_name)?;

            debug!("Applied AT_LEAST rule at node {node_id}: created {needed} successors");
        }
        Ok(())
    }

    /// Apply the AT MOST rule (maximum cardinality)
    /// Expands ≤nR.C by merging R-successors if there are more than n
    fn apply_at_most_rule(tableau: &mut super::Tableau, rule_app: RuleApplication) -> Result<()> {
        let node_id: NodeId = rule_app
            .node
            .parse()
            .map_err(|_| Error::reasoning(format!("Invalid node ID: {}", rule_app.node)))?;

        if let RuleContext::Concept { concept, .. } = &rule_app.context {
            match concept {
                ClassExpression::ObjectMaxCardinality {
                    property,
                    cardinality,
                    filler,
                } => {
                    Self::apply_at_most_cardinality(
                        tableau,
                        node_id,
                        property,
                        *cardinality,
                        filler,
                    )?;
                }
                // `=n R.C` may reach this rule directly (exact-cardinality dispatch).
                ClassExpression::ObjectExactCardinality {
                    property,
                    cardinality,
                    filler,
                } => {
                    Self::apply_at_most_cardinality(
                        tableau,
                        node_id,
                        property,
                        *cardinality,
                        filler,
                    )?;
                }
                _ => {
                    debug!("AT_MOST rule called on non-max-cardinality concept");
                }
            }
        }
        Ok(())
    }

    /// Shared ≤-rule implementation for `≤n R.C`.
    fn apply_at_most_cardinality(
        tableau: &mut super::Tableau,
        node_id: NodeId,
        property: &crate::ontology::ObjectPropertyExpression,
        cardinality: u32,
        filler: &ClassExpression,
    ) -> Result<()> {
        Self::ensure_supported_cardinality_bound(cardinality)?;
        let role_name = Self::prop_to_role_name(property);

        // Nominal-aware merging: two successors that carry the same nominal
        // label `{a}` denote the same individual and must be collapsed into a
        // single node *before* counting. This is the key correctness behaviour
        // for `≥1 R.{a}` (ObjectHasValue) + `≤n R.…` interplay.
        Self::merge_duplicate_nominal_successors(tableau, node_id, &role_name)?;

        let successors = Self::collect_object_successors(tableau, node_id, &role_name, filler);
        Self::resolve_max_cardinality(
            tableau,
            node_id,
            &role_name,
            &filler.to_string(),
            successors,
            cardinality as usize,
            false,
        )
    }

    /// Merge duplicate nominal R-successors of `node_id` into single nodes.
    ///
    /// Two successors labelled with the same nominal denote the same individual, so they
    /// must be a single node for `≤n R.…` counting to be sound. The survivor is the
    /// earlier (smaller id) nominal node.
    fn merge_duplicate_nominal_successors(
        tableau: &mut super::Tableau,
        node_id: NodeId,
        role_name: &str,
    ) -> Result<()> {
        let successors: Vec<NodeId> = tableau
            .nodes
            .get(node_id)
            .and_then(|n| n.role_successors.get(role_name))
            .map(|succs| {
                succs
                    .iter()
                    .copied()
                    .filter(|&s| {
                        tableau.nodes.get(s).is_some_and(|n| {
                            n.concepts
                                .iter()
                                .any(|c| matches!(c, ConceptLabel::Nominal(_)))
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        // Group successor ids by their nominal label.
        let mut by_nominal: std::collections::HashMap<String, Vec<NodeId>> =
            std::collections::HashMap::new();
        for succ in successors {
            if let Some(node) = tableau.nodes.get(succ)
                && let Some(nominal) = node.concepts.iter().find_map(|c| match c {
                    ConceptLabel::Nominal(name) => Some(name.clone()),
                    _ => None,
                })
            {
                by_nominal.entry(nominal).or_default().push(succ);
            }
        }

        for group in by_nominal.into_values() {
            if group.len() > 1 {
                let mut group = group;
                group.sort_unstable();
                let survivor = group[0];
                for duplicate in &group[1..] {
                    Self::merge_nodes(tableau, survivor, *duplicate)?;
                    log::debug!(
                        "AT_MOST rule at node {node_id}: merged nominal successor {duplicate} into {survivor}"
                    );
                }
            }
        }

        Ok(())
    }

    /// Resolve an exceeded `≤n` constraint by merging successor pairs until the count is
    /// within bounds.
    ///
    /// Each required merge records a non-deterministic choice point ([`super::Choice::AtMostMerge`])
    /// carrying *all* valid merge candidate pairs, and applies the first one. If a later clash
    /// is detected the executor backtracks and tries the next candidate, which is what makes
    /// `AtMost` reasoning complete for non-deterministic ontologies.
    fn resolve_max_cardinality(
        tableau: &mut super::Tableau,
        node_id: NodeId,
        role: &str,
        filler_key: &str,
        successors: Vec<NodeId>,
        max_count: usize,
        is_data: bool,
    ) -> Result<()> {
        // The root encodes TBox axioms as a virtual witness — it is not an
        // individual, so `≤n` never applies to it. The root carries *every*
        // GCI's cardinality label at once (e.g. `C.2 ≡ =0 P.⊤` next to
        // `C.2.comp ≡ ≥1 P.⊤`), and evaluating them against successors the
        // root materialised for a *different* GCI reports a cardinality clash
        // for a perfectly consistent TBox with no instance of either class —
        // exactly the false `INCONSISTENT` of W3C `WebOnt-description-logic-606`
        // (same class of bug the DATATYPE rule already guards against below).
        // Real individuals get their own `≤n` labels unfolded onto them.
        if tableau
            .nodes
            .get(node_id)
            .is_some_and(|n| n.node_type == NodeType::Root)
        {
            debug!("AT_MOST skipped at root node {node_id} (TBox encoding)");
            return Ok(());
        }

        // B1/E35: the Root is not an individual, so it must not be counted or
        // merged as a `≤n` successor even when an inverse/symmetry/chain edge
        // put it in the list.
        let successors: Vec<NodeId> = successors
            .into_iter()
            .filter(|&s| !Self::is_tbox_encoding(tableau, s))
            .collect();
        if successors.len() <= max_count {
            return Ok(());
        }

        let mut remaining = successors;
        while remaining.len() > max_count {
            let candidates = Self::merge_candidates(tableau, &remaining);
            if candidates.is_empty() {
                // No two successors can be merged: either every pair is already known to be
                // distinct (an AtLeast rule marked them `≠`) or incompatible (distinct
                // nominals). The `≤n` constraint is violated → cardinality clash.
                let clash = Clash {
                    clash_type: ClashType::Cardinality {
                        role: RoleLabel::Atomic(role.to_string()),
                        node: node_id,
                        min_cardinality: 0,
                        max_cardinality: max_count as u32,
                    },
                    nodes: vec![node_id],
                    dependencies: Arc::new(DependencySet::new()),
                    explanation: format!(
                        "Node {node_id} violates ≤{max_count} {role}.{filler_key}: {} successors exist and none can be merged (all pairwise distinct or incompatible)",
                        remaining.len()
                    ),
                };
                tableau.clash_detector.add_clash(clash);
                tableau.statistics.increment_clashes();
                log::warn!(
                    "Cardinality clash at node {node_id}: ≤{max_count} {role}.{filler_key} with {} non-mergeable successors",
                    remaining.len()
                );
                return Ok(());
            }

            // Record a choice point covering every candidate merge pair for this step.
            let saved_state = Self::snapshot_state(tableau);
            let backtrack_point = super::BacktrackPoint {
                id: tableau.backtrack_stack.len(),
                node_id,
                choice: super::Choice::AtMostMerge {
                    node_id,
                    role: role.to_string(),
                    filler: filler_key.to_string(),
                    max_count,
                    is_data,
                    candidates: candidates.clone(),
                    tried: 0,
                },
                saved_state,
                dependencies: Arc::new(DependencySet::new()),
            };
            tableau.backtrack_stack.push(backtrack_point);
            debug!(
                "AT_MOST rule at node {node_id}: pushed merge choice with {} candidate(s)",
                candidates.len()
            );

            let (survivor, away) = candidates[0];
            Self::merge_nodes(tableau, survivor, away)?;
            debug!(
                "AT_MOST rule at node {node_id}: merged node {away} into {survivor} to satisfy ≤{max_count} {role}.{filler_key}"
            );
            remaining.retain(|&s| s != away);
        }
        Ok(())
    }

    /// Whether `id` is the virtual TBox-encoding `Root` node.
    ///
    /// `Root` is not an individual. It may appear in an edge list through
    /// inverse pairs, symmetry or property chains, but it must never be a
    /// *member* of an individual's successor/predecessor merge or clash list:
    /// doing so merges the TBox encoding into a real individual and produces a
    /// permanent false `Inconsistent` (E35). The same predicate guards the
    /// `≤n` member list below; checked-node positions have their own guards
    /// where the Root genuinely must be exempt.
    fn is_tbox_encoding(tableau: &super::Tableau, id: NodeId) -> bool {
        tableau
            .nodes
            .get(id)
            .is_some_and(|n| n.node_type == NodeType::Root)
    }

    /// Compute the valid (survivor, merged-away) merge candidate pairs among `successors`.
    ///
    /// A pair is invalid if the two nodes are already known distinct (an inequality atom),
    /// if they carry *different* nominal labels `{a}` vs `{b}` (distinct named
    /// individuals), or — **R6** — if both are data successors carrying *provably
    /// distinct* concrete values (see [`Self::data_values_provably_distinct`]).
    /// Nominal-avoidance is applied: when exactly one node of a pair carries a
    /// nominal label, it is kept as the survivor.
    fn merge_candidates(tableau: &super::Tableau, successors: &[NodeId]) -> Vec<(NodeId, NodeId)> {
        let mut out: Vec<(NodeId, NodeId)> = Vec::new();
        for i in 0..successors.len() {
            for j in (i + 1)..successors.len() {
                let a = successors[i];
                let b = successors[j];
                if a == b {
                    continue;
                }
                if tableau.are_inequal(a, b) {
                    continue;
                }
                // R6: value-distinct data successors are never mergeable.
                if Self::data_values_provably_distinct(tableau, a, b) {
                    continue;
                }
                let nom_a = tableau.node_nominal(a);
                let nom_b = tableau.node_nominal(b);
                if let (Some(na), Some(nb)) = (&nom_a, &nom_b) {
                    // Distinct nominals denote distinct individuals — never mergeable.
                    if na != nb {
                        continue;
                    }
                }
                let pair = match (&nom_a, &nom_b) {
                    (Some(_), None) => (a, b),
                    (None, Some(_)) => (b, a),
                    _ => (a, b),
                };
                out.push(pair);
            }
        }
        // Deterministic order: nominal survivors first, then by survivor id, then merged id.
        out.sort_by_key(|&(survivor, away)| {
            (tableau.node_nominal(survivor).is_none(), survivor, away)
        });
        out
    }

    /// R6: whether `a` and `b` are data successors whose concrete literals are
    /// **provably distinct *fixed* values**, i.e. neither may be identified with
    /// the other.
    ///
    /// Both nodes must carry at least one [`ConceptLabel::DataValue`], **neither
    /// may be a range witness** (see [`Self::is_range_witness_value`]), and *every*
    /// cross pair must fail [`DatatypeValidator::literal_values_equal`] — the same
    /// value-equality notion the §8b functional-data sweep and the `≤n` duplicate
    /// dedup ([`Self::merge_duplicate_data_value_successors`]) already use, so the
    /// three paths can no longer disagree. A node without a concrete literal (an
    /// untyped placeholder) stays mergeable for the same reason as a witness —
    /// incomplete, never unsound.
    ///
    /// # Why the range-witness exclusion is load-bearing
    ///
    /// A literal the tableau *minted* for a witness (`≥n`/`∃P.D`, stamped by
    /// [`Self::add_range_witness_marker`]) is a **free choice**, not told data: the
    /// model may set that successor to any value of the range, so identifying it
    /// with a told value is exactly what `=1`/`≤1` is entitled to do. W3C
    /// `w3c_data_value_witness_tests::disjoint_witness_refuses_equal_values` is
    /// that shape: both classes force `f = "x"` and one side reaches it through a
    /// minted witness — refusing the merge would manufacture a cardinality clash
    /// from a perfectly consistent ontology.
    ///
    /// # Why this belongs in the merge filter (rule-order independence)
    ///
    /// Merging two successors asserts they denote the same thing. Two *fixed* data
    /// values that differ never do, and the survivor of such a merge simply carries
    /// both `DataValue` labels — a shape no clash sweep enumerates
    /// (`node_concept_clash` ignores `DataValue`), so the merge silently swallowed
    /// the `≤n` violation. Before R6 the wrong verdict was masked only because
    /// `apply_role_rules` (§8b: `FunctionalDataProperty`) runs *before* the
    /// completion queue in every loop iteration: with a functional property the
    /// §8b clash won the race, without one the ontology answered `consistent`.
    /// Rejecting the pair here leaves [`Self::resolve_max_cardinality`] with no
    /// candidate, which raises the cardinality clash itself — the verdict no
    /// longer depends on which rule sees the two values first.
    fn data_values_provably_distinct(tableau: &super::Tableau, a: NodeId, b: NodeId) -> bool {
        use crate::core::reasoner::datatype_validation::DatatypeValidator;

        // Both successors must carry a concrete literal; a placeholder with no
        // value to compare stays mergeable.
        let (Some(la), Some(lb)) = (
            tableau.nodes.get(a).and_then(Self::data_value_of),
            tableau.nodes.get(b).and_then(Self::data_value_of),
        ) else {
            return false;
        };
        if Self::is_range_witness_value(tableau, a) || Self::is_range_witness_value(tableau, b) {
            return false;
        }
        !DatatypeValidator::literal_values_equal(la, lb)
    }

    /// Whether `id` is a data successor whose literal was **minted** by the
    /// tableau as a range witness (`≥n`/`∃P.D`) instead of being told by an ABox
    /// assertion or a `DataHasValue`/`DataOneOf` axiom.
    ///
    /// The signal is the `∃P.D` label [`Self::add_range_witness_marker`] stamps
    /// onto exactly the nodes it creates (all four call sites run on a freshly
    /// `add_node`ed value node); told value nodes never receive it — the `∃P.D`
    /// reuse path returns before minting.
    fn is_range_witness_value(tableau: &super::Tableau, id: NodeId) -> bool {
        tableau.nodes.get(id).is_some_and(|n| {
            n.concepts.iter().any(|c| {
                matches!(
                    c,
                    ConceptLabel::Complex(expr)
                        if matches!(expr.as_ref(), ClassExpression::DataSomeValuesFrom { .. })
                )
            })
        })
    }

    /// Merge two nodes in the tableau
    ///
    /// Merges `source` into `target`: source's concepts are copied into target, edges
    /// pointing at/from `source` are redirected to `target`, and `source` is cleared and
    /// marked clashed. Inequality atoms involving `source` are remapped to `target`, and a
    /// [`super::MergeRecord`] is appended to the merge journal so the operation can be
    /// undone exactly when backtracking over a merge choice.
    ///
    /// `pub(crate)`: also used by `Tableau::process_axiom` to collapse `SameIndividual`
    /// nodes when loading the `ABox` (workstream A5).
    pub(crate) fn merge_nodes(
        tableau: &mut super::Tableau,
        target: NodeId,
        source: NodeId,
    ) -> Result<()> {
        Self::merge_nodes_inner(tableau, target, source, None)
    }

    /// Additive trail-aware sibling of [`Self::merge_nodes`] (E24 Phase B2,
    /// design `wiki backend/oxidowl-hypertableau-design` §11.3).
    ///
    /// Runs the **same forward sequence** as [`Self::merge_nodes`] and journals
    /// every mutation into `trail` in forward order, so the trail's LIFO undo
    /// sees each record's own post-state. The traditional [`Self::merge_nodes`]
    /// is a thin wrapper over the shared `merge_nodes_inner(..., None)`; its
    /// signature and behaviour are unchanged.
    ///
    /// The store half is `GroundFactStore::merge_trail`; this function only
    /// touches [`super::Tableau`]. `pending_queue` growth from the queueing
    /// `add_concept_to_node` calls is **not journaled**: `pending_queue ≡ ∅`
    /// is the §11.4 checkpoint invariant, and the caller clears it exactly like
    /// `hyper::heads::merge_nodes` does.
    #[allow(dead_code)] // E24 Phase B2 additive path: tested now, wired later.
    pub(crate) fn merge_nodes_trail(
        tableau: &mut super::Tableau,
        target: NodeId,
        source: NodeId,
        trail: &mut super::hyper::trail::Trail,
    ) -> Result<()> {
        Self::merge_nodes_inner(tableau, target, source, Some(trail))
    }

    fn merge_nodes_inner(
        tableau: &mut super::Tableau,
        target: NodeId,
        source: NodeId,
        mut trail: Option<&mut super::hyper::trail::Trail>,
    ) -> Result<()> {
        if target == source {
            return Ok(());
        }
        debug_assert!(
            trail.is_none() || (target < tableau.nodes.len() && source < tableau.nodes.len()),
            "merge_nodes_trail: node id out of range"
        );

        // Snapshot pre-merge state for the merge journal.
        let target_concepts = tableau
            .nodes
            .get(target)
            .map(|n| n.concepts.clone())
            .unwrap_or_default();
        let source_concepts = tableau
            .nodes
            .get(source)
            .map(|n| n.concepts.clone())
            .unwrap_or_default();
        let target_dependencies = tableau
            .nodes
            .get(target)
            .map(|n| n.concept_dependencies.clone())
            .unwrap_or_default();
        let source_dependencies = tableau
            .nodes
            .get(source)
            .map(|n| n.concept_dependencies.clone())
            .unwrap_or_default();
        let target_node_type = tableau
            .nodes
            .get(target)
            .map_or(NodeType::Generated, |n| n.node_type);
        let source_node_type = tableau
            .nodes
            .get(source)
            .map_or(NodeType::Generated, |n| n.node_type);
        let target_status = tableau
            .nodes
            .get(target)
            .map(|n| n.status.clone())
            .unwrap_or_default();
        let source_status = tableau
            .nodes
            .get(source)
            .map(|n| n.status.clone())
            .unwrap_or_default();
        let edge_changes: Vec<(usize, NodeId, NodeId)> = tableau
            .edges
            .iter()
            .enumerate()
            .filter(|(_, e)| e.from == source || e.to == source)
            .map(|(i, e)| (i, e.from, e.to))
            .collect();

        // Copy all concepts from source to target. The forward call is the
        // *queueing* variant (`add_concept_to_node`); on a nominal target it
        // can also unfold named superclasses, so the journal diff records
        // every label the call added, not just `concept` itself.
        for concept in source_concepts.iter().cloned() {
            if trail.is_none() {
                tableau.add_concept_to_node(target, concept)?;
                continue;
            }
            let label_version_old = tableau.nodes[target].label_version;
            let concepts_before = tableau.nodes[target].concepts.clone();
            let dirty_len_before = tableau.dirty_nodes.len();
            tableau.add_concept_to_node(target, concept.clone())?;
            let added: Vec<ConceptLabel> = tableau.nodes[target]
                .concepts
                .difference(&concepts_before)
                .cloned()
                .collect();
            // Journal/undo pairing contract: **at most one** dirty push may
            // survive a copy iteration, and it exists **iff `concept` itself
            // was added** — because only then does a push belong to `concept`
            // (the explicit insert of `add_concept_to_node`, which is the
            // first push of the iteration).
            //
            // The named-superclass unfold and `label_translations`
            // companions inside `add_concept_to_node` also mark `target` dirty
            // (through `seed_concept`, which *must* do so for mid-search
            // superclass targets so they get clash-scanned — W3C
            // `Consistent-but-all-unsat`), but here those marks are redundant:
            // `record_merged_node_clash` below re-scans the survivor's whole
            // label set. So:
            //   * `concept` added → keep exactly the first push (the insert's),
            //     drop the unfold's extras;
            //   * `concept` already present → the insert pushed nothing and
            //     *every* push of the iteration came from the unfold, i.e. none
            //     belongs to `concept` → drop them **all**
            //     (`truncate(dirty_len_before)`).
            //
            // The second branch is the W3C `WebOnt-description-logic-615`
            // shape (hyper inserts labels through the *no-queue* trail path,
            // which never unfolds, so the copied `Complex(Class(X))` can already
            // be on the nominal target while the unconditional unfold still
            // derives a new superclass): keeping that orphan push made the
            // invariant read `1 != 0` in debug, and in release it silently
            // mismatched the journal — `LabelAdded { dirty_pushed: false }` for
            // every label of `added` while a live push survived, so the undo
            // popped nothing and left a stale `dirty_nodes` entry (and, with
            // the undo's own LIFO `debug_assert`, tripped the trail oracle).
            let concept_added = added.contains(&concept);
            if concept_added {
                if tableau.dirty_nodes.len() > dirty_len_before + 1 {
                    tableau.dirty_nodes.truncate(dirty_len_before + 1);
                }
            } else {
                tableau.dirty_nodes.truncate(dirty_len_before);
            }
            let dirty_pushes = tableau.dirty_nodes.len() - dirty_len_before;
            debug_assert!(
                dirty_pushes <= 1,
                "merge_nodes_trail: add_concept_to_node pushed {dirty_pushes} dirty entries"
            );
            debug_assert_eq!(
                dirty_pushes,
                usize::from(concept_added),
                "merge_nodes_trail: dirty_nodes growth does not match the copied label"
            );
            let trail = trail.as_deref_mut().expect("trail checked above");
            for label in added {
                // The single dirty push (if any) belongs to the label passed
                // to `add_concept_to_node`; labels added by named-superclass
                // unfolding are journaled with `dirty_pushed = false` (their
                // redundant marks were dropped above).
                trail.push(super::hyper::trail::TrailRecord::LabelAdded {
                    node: target,
                    dirty_pushed: dirty_pushes == 1 && label == concept,
                    label,
                    label_version_old,
                });
            }
        }

        // E34: the survivor's label set is final here (all copied labels are
        // in place, and `source`'s copy is complete). Re-run the per-atom
        // clash checks the ordinary dirty-node sweep performs, so a merge that
        // combined `C` and `¬C` (in any primitive/complex rendering) or put
        // `owl:Nothing` on a non-Root node fails the branch instead of being
        // reported consistent. `source` is still intact for the explanation;
        // its labels are cleared below as before.
        Self::record_merged_node_clash(tableau, target, source);

        // A merge changes the target's label *set* — and after a backtrack
        // alternative merge the target's own pre-existing labels may be
        // meeting newly-arrived ones whose constraints already ran (or whose
        // queue entries were consumed while the node was merged away): the
        // E34 scan only looks for clashes that are *already* expressible from
        // the labels, it does not re-run the rules that mint the witnesses a
        // `≥n`/`∃` label still owes. W3C `WebOnt-description-logic-612`:
        // the alternative functional merge put `p` (≤0 P.1) onto the node that
        // already carried `p.comp` (≥1 P.1); `≥1` never re-ran, no data
        // successor was minted, and a genuinely inconsistent ontology came
        // back "consistent". Re-queue every data-constraint rule on the
        // target — they are all idempotent (reuse/exhaustion checks) or
        // clash-producing, so re-running them can only restore derivations,
        // never invent one.
        Self::re_queue_data_constraints_at(tableau, target);

        // Redirect all edges pointing to source to point to target instead
        for (idx, edge) in tableau.edges.iter_mut().enumerate() {
            if edge.to == source || edge.from == source {
                let (from_old, to_old) = (edge.from, edge.to);
                if let Some(trail) = trail.as_deref_mut() {
                    trail.push(super::hyper::trail::TrailRecord::EdgeRedirected {
                        idx,
                        from: from_old,
                        to: to_old,
                        source,
                        target,
                    });
                }
                if edge.to == source {
                    edge.to = target;
                }
                if edge.from == source {
                    edge.from = target;
                }
            }
        }

        // Update role successors in all nodes. The traditional (`trail = None`)
        // path keeps the allocation-light pre-B2 body; only the journaled path
        // snapshots role keys.
        match trail.as_deref_mut() {
            None => {
                for node in &mut tableau.nodes {
                    for successors in node.role_successors.values_mut() {
                        if successors.contains(&source) {
                            successors.remove(&source);
                            successors.insert(target);
                        }
                    }
                }
                // The survivor must also inherit the merged-away node's
                // *outgoing* successors: the edge list was redirected above,
                // but the swap loop only covers sets in which the source
                // appears as a successor (incoming edges). Without this, the
                // survivor's `role_successors` silently drops every successor
                // the source had, and every rule that reads the index misses
                // them: the `multi_successor_roles` gate (rebuilt from this
                // index) keeps the functional sweep shut — W3C
                // `owl2-rl-rules-fp-differentFrom`; the §8b/§8c value sweeps
                // never see the inherited literals — W3C
                // `New-Feature-DisjointDataProperties-002`. The undo path
                // re-derives the whole index from the restored edge list
                // (`attempt_backtrack`), so no journal entry is needed here.
                // Data successors only (Handoff-A scope): the value nodes a
                // merged-away individual carried must reach the survivor or
                // the §8b/§8c sweeps never see the values (W3C
                // `New-Feature-DisjointDataProperties-002`). Inheriting
                // *object* successors too rewires every downstream rule
                // application (the `All`-rules start reaching nodes the
                // stale index hid), reorders the queue, and dropped the
                // `p → ≤0` derivation at the nominal in W3C
                // `WebOnt-description-logic-010/014/610/614` — false
                // "consistent". Object-side inheritance needs its own
                // coordinated change (hand-off note).
                let inherited: Vec<(std::sync::Arc<str>, Vec<NodeId>)> = tableau
                    .nodes
                    .get(source)
                    .map(|n| {
                        n.role_successors
                            .iter()
                            .filter_map(|(role, succs)| {
                                let data: Vec<NodeId> = succs
                                    .iter()
                                    .copied()
                                    .filter(|&s| {
                                        tableau.nodes.get(s).is_some_and(|sn| {
                                            sn.concepts
                                                .iter()
                                                .any(|c| matches!(c, ConceptLabel::DataValue(_)))
                                        })
                                    })
                                    .collect();
                                if data.is_empty() {
                                    None
                                } else {
                                    Some((role.clone(), data))
                                }
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                for (role, successors) in inherited {
                    let set = tableau.nodes[target]
                        .role_successors
                        .entry(role)
                        .or_default();
                    for s in successors {
                        set.insert(s);
                    }
                }
            }
            Some(trail) => {
                for node_id in 0..tableau.nodes.len() {
                    // Snapshot the role keys: the trail push needs
                    // `&mut trail` while the successor set is mutably
                    // borrowed.
                    let roles: Vec<Arc<str>> = tableau.nodes[node_id]
                        .role_successors
                        .keys()
                        .cloned()
                        .collect();
                    for role in roles {
                        let Some(successors) =
                            tableau.nodes[node_id].role_successors.get_mut(&role)
                        else {
                            continue;
                        };
                        if !successors.contains(&source) {
                            continue;
                        }
                        let target_already = successors.contains(&target);
                        trail.push(super::hyper::trail::TrailRecord::SuccessorMoved {
                            node: node_id,
                            role: role.clone(),
                            source,
                            target,
                            target_already,
                        });
                        successors.remove(&source);
                        successors.insert(target);
                    }
                }
            }
        }

        // Keep the individual→node map consistent: any individual that pointed
        // at the merged-away node now resolves to the surviving node. The
        // traditional path keeps the original `values_mut` walk; the journaled
        // path collects the keys it must record.
        match trail.as_deref_mut() {
            None => {
                for node_id in tableau.individual_map.values_mut() {
                    if *node_id == source {
                        *node_id = target;
                    }
                }
            }
            Some(trail) => {
                let remapped_keys: Vec<String> = tableau
                    .individual_map
                    .iter()
                    .filter(|(_, node_id)| **node_id == source)
                    .map(|(key, _)| key.clone())
                    .collect();
                for key in remapped_keys {
                    let old = tableau.individual_map[&key];
                    debug_assert_eq!(
                        old, source,
                        "merge_nodes_trail: individual_map value changed mid-remap"
                    );
                    trail.push(super::hyper::trail::TrailRecord::IndividualMapRemapped {
                        key: key.clone(),
                        old,
                    });
                    tableau.individual_map.insert(key, target);
                }
            }
        }

        // Remap inequality atoms: `source` and `target` now denote the same individual.
        Self::remap_inequalities_inner(tableau, source, target, trail.as_deref_mut());

        // Mark source node as merged (by clearing its concepts and marking as
        // clashed). The pre-clear snapshot is journal-only: the traditional
        // path pays no clone.
        if let Some(trail) = trail.as_deref_mut()
            && let Some(source_node) = tableau.nodes.get(source)
        {
            let labels: Vec<ConceptLabel> = source_node.concepts.iter().cloned().collect();
            let label_version_old = source_node.label_version;
            let status_old = source_node.status.clone();
            trail.push(super::hyper::trail::TrailRecord::LabelsCleared {
                node: source,
                labels,
                label_version_old,
            });
            trail.push(super::hyper::trail::TrailRecord::StatusChanged {
                node: source,
                old: status_old,
            });
        }
        if let Some(source_node) = tableau.nodes.get_mut(source) {
            source_node.concepts.clear();
            source_node.status.clashed = true;
            // Label set emptied → invalidate cached blocking signatures.
            source_node.touch_labels();
        }
        // Phase D: merge changed node labels (source cleared, target grew).
        tableau.touch_label_revision();

        // Phase E: edge redirects and successor-map swaps may have changed
        // which roles have ≥2 successors / predecessors — refresh the merge
        // gate bookkeeping from the post-merge structure.
        tableau.rebuild_multi_successor_roles();

        // Record the merge for backtracking.
        tableau.merge_log.push(super::MergeRecord {
            target,
            source,
            target_concepts,
            source_concepts,
            target_dependencies,
            source_dependencies,
            target_node_type,
            source_node_type,
            target_status,
            source_status,
            edge_changes,
        });
        if let Some(trail) = trail {
            trail.push(super::hyper::trail::TrailRecord::MergeLogPushed);
        }

        Ok(())
    }

    /// Rewrite inequality atoms after merging `source` into `target`: any pair
    /// mentioning `source` is redirected to `target`, and the (source, target)
    /// pair is dropped since the two nodes now denote the same individual.
    /// Journals the source-mentioning rewrites when `trail` is active (E24
    /// Phase B2).
    ///
    /// `new_pre_existed` is computed by a pre-query **inside** this helper
    /// (never supplied by a caller, P1). Distinct canonical pairs that mention
    /// `source` map to distinct pairs that do not, so the only possible
    /// collisions are with pairs that never mention `source` and are therefore
    /// present in the pre-merge set throughout: querying
    /// `tableau.inequalities` before the hand-over is exact.
    fn remap_inequalities_inner(
        tableau: &mut super::Tableau,
        source: NodeId,
        target: NodeId,
        trail: Option<&mut super::hyper::trail::Trail>,
    ) {
        // The journaled path is the only one that builds `changes` / pays the
        // `contains` pre-query; the traditional path allocates nothing extra.
        let journal = trail.is_some();
        let mut next = std::collections::HashSet::with_capacity(tableau.inequalities.len());
        let mut changes = Vec::new();
        for &(a, b) in &tableau.inequalities {
            let na = if a == source { target } else { a };
            let nb = if b == source { target } else { b };
            if na != nb {
                let pair = (na.min(nb), na.max(nb));
                if journal && (a == source || b == source) {
                    let new_pre_existed = tableau.inequalities.contains(&pair);
                    changes.push(super::hyper::trail::InequalityRewrite {
                        old: (a, b),
                        new: Some(pair),
                        new_pre_existed,
                    });
                }
                next.insert(pair);
            } else if journal && (a == source || b == source) {
                // Collapsed to `a == b`.
                changes.push(super::hyper::trail::InequalityRewrite {
                    old: (a, b),
                    new: None,
                    new_pre_existed: false,
                });
            }
        }
        if !changes.is_empty()
            && let Some(trail) = trail
        {
            trail.push(super::hyper::trail::TrailRecord::InequalitiesRemapped { changes });
        }
        tableau.inequalities = next;
    }

    /// Create a snapshot of the tableau state for a backtrack point.
    /// Semantic search-state fingerprint for [`Tableau::visited_states`]:
    /// node types + label sets, edges, inequality atoms and the identity map.
    /// Queue order is deliberately excluded (it only affects enumeration order
    /// of the same reachable states). Iteration order of the hash sets varies
    /// per process — a mismatch only costs a missed prune (never a wrong one);
    /// u64 collisions are negligible.
    fn search_state_hash(tableau: &super::Tableau) -> u64 {
        use std::hash::{Hash, Hasher};
        // XOR-folded per container: two states that differ only in *insertion
        // order* of the same label/inequality/identity set must hash equal —
        // `HashSet`/`HashMap` iteration order depends on insertion history, and
        // the same semantic state is built along different decision orders
        // (exactly the revisit pattern this memo exists to catch). Node index
        // and container discriminants are mixed in to stop cross-node
        // cancellation.
        fn fold<T: Hash>(items: impl Iterator<Item = T>) -> u64 {
            let mut acc = 0u64;
            for item in items {
                let mut h = std::collections::hash_map::DefaultHasher::new();
                item.hash(&mut h);
                acc ^= h.finish();
            }
            acc
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for (i, node) in tableau.nodes.iter().enumerate() {
            let labels = fold(node.concepts.iter());
            let mut node_h = std::collections::hash_map::DefaultHasher::new();
            std::mem::discriminant(&node.node_type).hash(&mut node_h);
            node_h.write_u64(labels);
            h.write_u64((i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ node_h.finish());
        }
        for edge in &tableau.edges {
            edge.from.hash(&mut h);
            edge.to.hash(&mut h);
            edge.role.hash(&mut h);
        }
        h.write_u64(fold(tableau.inequalities.iter()));
        h.write_u64(fold(
            tableau.individual_map.iter().map(|(k, v)| (k.clone(), *v)),
        ));
        h.finish()
    }

    fn snapshot_state(tableau: &super::Tableau) -> super::SavedState {
        super::SavedState {
            node_count: tableau.nodes.len(),
            edge_count: tableau.edges.len(),
            pending_queue: tableau.pending_queue.clone(),
            inequalities: tableau.inequalities.clone(),
            individual_map: tableau.individual_map.clone(),
            merge_log_len: tableau.merge_log.len(),
            // Per-node concept sets: restoring them on backtrack is what lets a
            // disjunction alternative be genuinely undone (an added disjunct on an
            // existing node is not covered by truncating the node/edge lists).
            node_concepts: tableau.nodes.iter().map(|n| n.concepts.clone()).collect(),
        }
    }

    /// Attempt to backtrack to the most recent choice point and apply its next alternative.
    ///
    /// Returns `Ok(true)` if an alternative was applied (the caller should re-enter the
    /// expansion loop), or `Ok(false)` if no choice point has an untried alternative left
    /// (the current branch is genuinely unsatisfiable).
    ///
    /// Restores the node/edge lists, pending queue, inequality atoms, individual map and
    /// merge journal to the saved state, then applies the alternative. For merge choices
    /// the alternative is the next candidate merge pair; any still-excess successors are
    /// re-resolved inline. Blocking state is recomputed from scratch on the next loop
    /// iteration (see `update_blocking`), so it stays consistent across backtracking.
    fn attempt_backtrack(tableau: &mut super::Tableau) -> Result<bool> {
        while let Some(backtrack_point) = tableau.backtrack_stack.pop() {
            debug!(
                "Backtracking to choice point #{} at node {}",
                backtrack_point.id, backtrack_point.node_id
            );

            // Restore saved state: undo merges, then truncate nodes/edges.
            tableau.undo_merges(backtrack_point.saved_state.merge_log_len);
            tableau
                .nodes
                .truncate(backtrack_point.saved_state.node_count);
            // Recycled node ids must not inherit another node's drain credit.
            let n_nodes = tableau.nodes.len();
            tableau.block_drain_used.retain(|&id| id < n_nodes);
            tableau
                .edges
                .truncate(backtrack_point.saved_state.edge_count);
            // Phase D: truncated nodes are gone from the blocking input set.
            tableau.touch_label_revision();
            // Phase E: recycled node ids must never look "already clause-checked"
            // (a fresh node starts at `label_version = 0`, which an old entry
            // could also record). Labels restored below also bump their own
            // `label_version`, but clearing here covers truncation alone.
            tableau.clause_check_versions.clear();
            tableau.rebuild_role_successors();
            tableau.pending_queue = backtrack_point.saved_state.pending_queue.clone();
            tableau
                .inequalities
                .clone_from(&backtrack_point.saved_state.inequalities);
            tableau
                .individual_map
                .clone_from(&backtrack_point.saved_state.individual_map);

            // Restore per-node concept sets so the alternative is applied to the same
            // labels the choice point saw (undoes OR-rule disjunct additions, etc.).
            let mut restored_labels = false;
            for (i, concepts) in backtrack_point.saved_state.node_concepts.iter().enumerate() {
                if let Some(node) = tableau.nodes.get_mut(i)
                    && node.concepts != *concepts
                {
                    node.concepts.clone_from(concepts);
                    // Restored label set → invalidate cached blocking signatures.
                    node.touch_labels();
                    restored_labels = true;
                }
            }
            if restored_labels {
                // Phase D: restored labels are a new blocking input.
                tableau.touch_label_revision();
            }

            // Reset clash detection *before* applying the alternative: the previous branch's
            // clashes belong to the abandoned state. dirty_nodes is intentionally preserved so
            // clashes introduced by the alternative (e.g. a merge combining C and ¬C) are
            // re-detected, and any clash registered directly by the alternative (e.g. a
            // cardinality clash from re-resolving an exceeded ≤n) is kept in the fresh detector.
            tableau.clash_detector = crate::core::tableau::ClashDetector::new();

            // Apply the alternative choice
            let applied = match &backtrack_point.choice {
                super::Choice::Disjunction { concepts, .. } => {
                    if let Some(label) = concepts.first() {
                        tableau.add_concept_to_node(backtrack_point.node_id, label.clone())?;
                        debug!(
                            "Backtracked: applying alternative concept at node {}",
                            backtrack_point.node_id
                        );
                        true
                    } else {
                        false
                    }
                }
                super::Choice::AtMostMerge {
                    node_id,
                    role,
                    filler,
                    max_count,
                    is_data,
                    candidates,
                    tried,
                } => {
                    let next = tried + 1;
                    if next < candidates.len() {
                        // Re-queue the updated choice point so a later backtrack can try
                        // the next candidate, then apply this one.
                        let mut updated = backtrack_point.clone();
                        if let super::Choice::AtMostMerge {
                            tried: tried_field, ..
                        } = &mut updated.choice
                        {
                            *tried_field = next;
                        }
                        tableau.backtrack_stack.push(updated);

                        let (survivor, away) = candidates[next];
                        debug!(
                            "Backtracked: merging node {away} into {survivor} (alternative {next}/{}) at node {node_id}",
                            candidates.len()
                        );
                        Self::merge_nodes(tableau, survivor, away)?;

                        // Any still-excess successors are re-resolved inline; this pushes
                        // fresh (nested) merge choice points for the remaining merges.
                        Self::resolve_max_for_backtrack(
                            tableau, *node_id, role, filler, *max_count, *is_data,
                        )?;
                        true
                    } else {
                        // This merge choice is exhausted — pop the next choice point.
                        false
                    }
                }
                super::Choice::FunctionalMerge { candidates, tried } => {
                    let next = tried + 1;
                    if next < candidates.len() {
                        let mut updated = backtrack_point.clone();
                        if let super::Choice::FunctionalMerge {
                            tried: tried_field, ..
                        } = &mut updated.choice
                        {
                            *tried_field = next;
                        }
                        tableau.backtrack_stack.push(updated);
                        let (survivor, away) = candidates[next];
                        debug!(
                            "Backtracked: applying alternative functional merge {away} -> {survivor} ({next}/{})",
                            candidates.len()
                        );
                        Self::merge_nodes(tableau, survivor, away)?;
                        true
                    } else {
                        // This forced-equality choice is exhausted — pop the next choice point.
                        false
                    }
                }
                // F-01: the alternative of a multi-member `ObjectOneOf` membership is a
                // *different member*, not a different survivor of the same equality:
                // the state was restored above, so merge `x` into the next still-possible
                // member. Exhausted ⇒ every member clashes ⇒ the branch is unsatisfiable.
                super::Choice::NominalMerge { candidates, tried } => {
                    let next = tried + 1;
                    if next < candidates.len() {
                        let mut updated = backtrack_point.clone();
                        if let super::Choice::NominalMerge {
                            tried: tried_field, ..
                        } = &mut updated.choice
                        {
                            *tried_field = next;
                        }
                        tableau.backtrack_stack.push(updated);
                        let (survivor, away) = candidates[next];
                        debug!(
                            "Backtracked: nominal alternative — merging node {away} into member {survivor} ({next}/{})",
                            candidates.len()
                        );
                        Self::merge_nodes(tableau, survivor, away)?;
                        true
                    } else {
                        // Every member alternative is exhausted — pop the next choice point.
                        false
                    }
                }
                super::Choice::Blocking { .. } => false,
            };

            if applied {
                // Search-state memo: the nominal-merge DFS can reach the same
                // semantic tableau state through different decision orders (W3C
                // `WebOnt-description-logic-501/502` revisit identical states
                // thousands of times). A re-entry is safe to prune: a state that
                // is not on the current path has already had its subtree
                // exhausted, and one that *is* on the path is a cycle — either
                // way re-exploring it cannot change the verdict. `continue`
                // restores the next choice point's snapshot, undoing this
                // alternative.
                let hash = Self::search_state_hash(tableau);
                if !tableau.visited_states.insert(hash) {
                    debug!("Backtrack alternative landed in an already-visited state — pruning");
                    continue;
                }
                tableau.statistics.increment_backtracks();
                return Ok(true);
            }
            // Point exhausted with no alternatives — continue to the next choice point.
        }
        Ok(false)
    }

    /// Re-resolve an `≤n` constraint after backtracking applied a merge candidate.
    ///
    /// The choice point stores the filler in display form; this re-identifies the matching
    /// max-cardinality concept on the node and re-runs [`Self::resolve_max_cardinality`] for
    /// any excess successors that remain.
    fn resolve_max_for_backtrack(
        tableau: &mut super::Tableau,
        node_id: NodeId,
        role: &str,
        filler_str: &str,
        max_count: usize,
        is_data: bool,
    ) -> Result<()> {
        if is_data {
            use crate::ontology::DataRange;
            let ranges: Vec<DataRange> = tableau
                .nodes
                .get(node_id)
                .map(|n| {
                    n.concepts
                        .iter()
                        .filter_map(|c| match c {
                            ConceptLabel::Complex(expr) => match expr.as_ref() {
                                ClassExpression::DataMaxCardinality {
                                    property,
                                    cardinality,
                                    filler,
                                } if Self::data_prop_matches_role(property, role)
                                    && *cardinality as usize == max_count
                                    && filler.to_string() == filler_str =>
                                {
                                    Some(filler.clone())
                                }
                                ClassExpression::DataExactCardinality {
                                    property,
                                    cardinality,
                                    filler,
                                } if Self::data_prop_matches_role(property, role)
                                    && *cardinality as usize == max_count
                                    && filler.to_string() == filler_str =>
                                {
                                    Some(filler.clone())
                                }
                                _ => None,
                            },
                            _ => None,
                        })
                        .collect()
                })
                .unwrap_or_default();
            if let Some(range) = ranges.first() {
                let successors = Self::collect_data_successors(tableau, node_id, role, range);
                Self::resolve_max_cardinality(
                    tableau, node_id, role, filler_str, successors, max_count, true,
                )?;
            }
        } else {
            let fillers: Vec<ClassExpression> = tableau
                .nodes
                .get(node_id)
                .map(|n| {
                    n.concepts
                        .iter()
                        .filter_map(|c| match c {
                            ConceptLabel::Complex(expr) => match expr.as_ref() {
                                ClassExpression::ObjectMaxCardinality {
                                    property,
                                    cardinality,
                                    filler,
                                } if Self::prop_matches_role(property, role)
                                    && *cardinality as usize == max_count
                                    && filler.to_string() == filler_str =>
                                {
                                    Some((**expr).clone())
                                }
                                ClassExpression::ObjectExactCardinality {
                                    property,
                                    cardinality,
                                    filler,
                                } if Self::prop_matches_role(property, role)
                                    && *cardinality as usize == max_count
                                    && filler.to_string() == filler_str =>
                                {
                                    Some((**expr).clone())
                                }
                                _ => None,
                            },
                            _ => None,
                        })
                        .collect()
                })
                .unwrap_or_default();
            if let Some(filler) = fillers.first() {
                let successors = Self::collect_object_successors(tableau, node_id, role, filler);
                Self::resolve_max_cardinality(
                    tableau, node_id, role, filler_str, successors, max_count, false,
                )?;
            }
        }
        Ok(())
    }

    /// Whether the object filler is `owl:Thing` (top), which every successor trivially
    /// satisfies. Used for filler-aware successor counting in the ≥/≤ rules.
    fn is_top_filler(filler: &ClassExpression) -> bool {
        matches!(filler, ClassExpression::Class(c) if c.iri.is_owl_thing())
    }

    /// Collect the R-successors of `node_id` whose filler concept matches `filler`.
    ///
    /// When `filler` is `owl:Thing` all successors match. Otherwise a successor matches if
    /// its label contains exactly the filler concept (syntactic match, consistent with the
    /// tableau's label-based clash detection). The result is sorted by node id so that
    /// downstream merge-candidate selection is deterministic regardless of `HashSet`
    /// iteration order.
    fn collect_object_successors(
        tableau: &super::Tableau,
        node_id: NodeId,
        role_name: &str,
        filler: &ClassExpression,
    ) -> Vec<NodeId> {
        let is_top = Self::is_top_filler(filler);
        let filler_label = ConceptLabel::Complex(Box::new(filler.clone()));
        let mut out: Vec<NodeId> = tableau
            .nodes
            .get(node_id)
            .and_then(|n| n.role_successors.get(role_name))
            .map(|succs| {
                succs
                    .iter()
                    .copied()
                    .filter(|&s| {
                        tableau
                            .nodes
                            .get(s)
                            .is_some_and(|sn| is_top || sn.concepts.contains(&filler_label))
                    })
                    .collect()
            })
            .unwrap_or_default();
        out.sort_unstable();
        out
    }

    /// Re-queue the `AtMost` rules for every `≤n`/`=n` object constraint on `role_name` at
    /// `node_id`. Called after the `AtLeast` rule creates fresh successors, so any resulting
    /// excess is merged/clashed.
    fn re_queue_max_rules_for_role(
        tableau: &mut super::Tableau,
        node_id: NodeId,
        role_name: &str,
    ) -> Result<()> {
        use crate::core::completion::{CompletionRule, RuleApplication, RuleContext, RulePriority};
        let concepts: Vec<ClassExpression> = tableau
            .nodes
            .get(node_id)
            .map(|n| {
                n.concepts
                    .iter()
                    .filter_map(|c| match c {
                        ConceptLabel::Complex(expr) => match expr.as_ref() {
                            ClassExpression::ObjectMaxCardinality { property, .. }
                                if Self::prop_matches_role(property, role_name) =>
                            {
                                Some((**expr).clone())
                            }
                            ClassExpression::ObjectExactCardinality { property, .. }
                                if Self::prop_matches_role(property, role_name) =>
                            {
                                Some((**expr).clone())
                            }
                            _ => None,
                        },
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();

        for concept in concepts {
            let app = RuleApplication {
                rule: CompletionRule::AtMost,
                node: node_id.to_string(),
                context: RuleContext::Concept {
                    concept,
                    dependencies: Arc::new(DependencySet::new()),
                },
                priority: RulePriority::Normal,
                dependencies: Arc::new(DependencySet::new()),
            };
            Arc::make_mut(&mut tableau.pending_queue).push_back(app);
        }
        Ok(())
    }

    /// Apply preemptive clause consequences for optimization
    /// Query the clause checker to find clauses mentioning a class and add implied concepts
    fn apply_preemptive_clause_consequences(
        tableau: &mut super::Tableau,
        node_id: NodeId,
        class_iri: &IRI,
    ) -> Result<()> {
        // Query the clause index for clauses mentioning this class
        // Clone the clauses to avoid borrow conflicts
        let relevant_clauses: Vec<_> = if let Some(ref index) = tableau.clause_index {
            index
                // Phase C: borrowed predicate (was `class_iri.as_str().to_string()`).
                .get_candidate_clause_refs(&[class_iri.as_str()])
                .into_iter()
                .cloned()
                .collect()
        } else {
            Vec::new()
        };

        debug!(
            "Found {} relevant clauses for class {} at node {}",
            relevant_clauses.len(),
            class_iri,
            node_id
        );

        // For each relevant clause, check if the body is satisfied
        // If so, add the head consequences preemptively
        for clause in &relevant_clauses {
            // Check if this is a simple Horn clause: Body → Head
            // where Body mentions the current class
            if clause.body.iter().any(|atom| {
                // Check if this is a concept atom (single argument) with matching predicate
                atom.arguments.len() == 1 && atom.predicate == class_iri.as_str()
            }) {
                // Check if all body atoms are satisfied at this node
                let body_satisfied = clause
                    .body
                    .iter()
                    .all(|atom| Self::check_atom_satisfied(tableau, node_id, atom));

                if body_satisfied {
                    // Add head consequences
                    for head_atom in &clause.head {
                        // Check if this is a concept atom (single argument)
                        if head_atom.arguments.len() == 1 {
                            let concept_iri = &head_atom.predicate;

                            // Add the implied concept to the node
                            let implied_concept = ConceptLabel::Atomic(concept_iri.clone());

                            // Check if already present to avoid duplicates
                            if let Some(node) = tableau.nodes.get(node_id)
                                && !node.concepts.contains(&implied_concept)
                            {
                                tableau.add_concept_to_node(node_id, implied_concept)?;
                                debug!(
                                    "Preemptively added concept {} to node {} via clause {}",
                                    concept_iri, node_id, clause.id
                                );
                            }
                        }
                    }
                }
            }
        }

        Ok(())
    }

    /// Check if an atom is satisfied at a node
    fn check_atom_satisfied(
        tableau: &super::Tableau,
        node_id: NodeId,
        atom: &crate::dl_clauses::DLAtom,
    ) -> bool {
        // Check if this is a concept atom (single argument)
        if atom.arguments.len() == 1 {
            let concept_iri = &atom.predicate;

            // Check if the concept is in the node's concept set
            if let Some(node) = tableau.nodes.get(node_id) {
                node.concepts.iter().any(|c| match c {
                    ConceptLabel::Atomic(name) => name == concept_iri,
                    ConceptLabel::Complex(expr) => {
                        if let ClassExpression::Class(class) = expr.as_ref() {
                            class.iri.as_str() == concept_iri
                        } else {
                            false
                        }
                    }
                    _ => false,
                })
            } else {
                false
            }
        } else if let Some((prop_expr, target_concept)) = Self::extract_role_atom_info(atom) {
            let successors = Self::get_successors(tableau, node_id, &prop_expr);
            for succ_id in &successors {
                if Self::node_has_concept(tableau, *succ_id, &target_concept) {
                    return true;
                }
            }
            false
        } else {
            false
        }
    }

    /// Extract role property expression and target concept from a binary role atom.
    /// For a role atom R(x, y), the predicate encodes the role and arguments[1] encodes
    /// the target variable/individual name that we match against the target node's concepts.
    fn extract_role_atom_info(
        atom: &crate::dl_clauses::DLAtom,
    ) -> Option<(crate::ontology::ObjectPropertyExpression, ClassExpression)> {
        if atom.arguments.len() < 2 {
            return None;
        }
        let role_iri = crate::ontology::IRI::new(&atom.predicate);
        let prop = crate::ontology::ObjectPropertyExpression::ObjectProperty(
            crate::ontology::ObjectProperty { iri: role_iri },
        );
        let target_concept_iri = crate::ontology::IRI::new(&atom.arguments[1]);
        let target_concept = ClassExpression::Class(crate::ontology::Class {
            iri: target_concept_iri,
        });
        Some((prop, target_concept))
    }

    /// Get all successor node IDs reachable from `node_id` via forward and inverse edges
    /// whose role label matches the given property expression.
    ///
    /// Role names use the canonical `inv(IRI)` string form for inverse properties (the
    /// same form produced by `ObjectPropertyExpression::Display` / `prop_to_role_name`
    /// and by the DL-clause layer), so forward and inverse lookups agree on edge labels.
    fn get_successors(
        tableau: &super::Tableau,
        node_id: NodeId,
        prop_expr: &crate::ontology::ObjectPropertyExpression,
    ) -> Vec<NodeId> {
        let role_name = match prop_expr {
            crate::ontology::ObjectPropertyExpression::ObjectProperty(prop) => {
                prop.iri.as_str().to_string()
            }
            crate::ontology::ObjectPropertyExpression::InverseObjectProperty(prop) => {
                format!("inv({})", prop.iri.as_str())
            }
            crate::ontology::ObjectPropertyExpression::PropertyChain(_) => {
                return Vec::new();
            }
        };

        let mut successors = Vec::new();

        // Forward edges: node_id --role--> target
        if let Some(node) = tableau.nodes.get(node_id)
            && let Some(forward) = node.role_successors.get(role_name.as_str())
        {
            successors.extend(forward.iter().copied());
        }

        // Inverse edges: an edge y --role'--> node_id represents role_name(x, y) when
        // role' is the inverse of role_name. For a forward property `R` the inverse edge
        // label is `inv(R)`; for an inverse property `inv(R)` the inverse edge label is `R`.
        let inv_role_name = match prop_expr {
            crate::ontology::ObjectPropertyExpression::ObjectProperty(prop) => {
                format!("inv({})", prop.iri.as_str())
            }
            crate::ontology::ObjectPropertyExpression::InverseObjectProperty(prop) => {
                prop.iri.as_str().to_string()
            }
            crate::ontology::ObjectPropertyExpression::PropertyChain(_) => String::new(),
        };
        for edge in &tableau.edges {
            if edge.to == node_id {
                // Phase C: allocation-free role comparison (was
                // `edge.role.to_string()` — one `String` per edge per call).
                if (edge.role.is_role(role_name.as_str())
                    || edge.role.is_role(inv_role_name.as_str()))
                    && !successors.contains(&edge.from)
                {
                    successors.push(edge.from);
                }
                if let super::node::RoleLabel::Inverse(name) = &edge.role
                    && (name == &role_name || name == &inv_role_name)
                    && !successors.contains(&edge.from)
                {
                    successors.push(edge.from);
                }
            }
        }

        successors
    }

    /// Check if a node has a given concept in its label set.
    fn node_has_concept(
        tableau: &super::Tableau,
        node_id: NodeId,
        concept: &ClassExpression,
    ) -> bool {
        if let Some(node) = tableau.nodes.get(node_id) {
            node.concepts.iter().any(|c| match c {
                ConceptLabel::Complex(expr) => expr.as_ref() == concept,
                ConceptLabel::Atomic(_) | ConceptLabel::NegatedAtomic(_) => {
                    if let ClassExpression::Class(target_class) = concept {
                        match c {
                            ConceptLabel::Atomic(name) => name == target_class.iri.as_str(),
                            ConceptLabel::NegatedAtomic(name) => name == target_class.iri.as_str(),
                            _ => false,
                        }
                    } else {
                        false
                    }
                }
                _ => false,
            })
        } else {
            false
        }
    }

    /// Whether a complex class expression denotes the bottom concept
    /// (owl:Nothing or ¬owl:Thing).
    fn is_bottom_concept(expr: &ClassExpression) -> bool {
        match expr {
            ClassExpression::Class(class) => class.iri.is_owl_nothing(),
            ClassExpression::ObjectComplementOf(inner) => {
                matches!(&**inner, ClassExpression::Class(class) if class.iri.is_owl_thing())
            }
            _ => false,
        }
    }

    /// Apply the NOMINAL rule
    /// Handles nominal concepts {a} by ensuring the node represents the specific individual
    ///
    /// **F-01 — multi-member `ObjectOneOf` is a disjunction.** `x ∈ {a₁..aₙ}` means
    /// `x = a₁ ∨ … ∨ x = aₙ`, *not* `x = a₁ ∧ … ∧ x = aₙ`. The rule therefore has two
    /// regimes:
    ///
    /// * **one member** — the classical ν-rule: `x ∈ {a}` forces `x = a` (unchanged
    ///   behaviour, including the `nominal_merge_inequality` clash);
    /// * **several members** — a *choice*: `x` is merged into the first still-possible
    ///   member (deterministically ordered by member `Display` order) and the remaining
    ///   members are journaled as a [`super::Choice::NominalMerge`] backtrack point, so a
    ///   clash under one member retries the next (exactly like the OR-rule's choice
    ///   points). If every member is known distinct from `x`, the nominal cannot be
    ///   satisfied and the branch clashes.
    ///
    /// This is the classical ν-rule for nominals (`HermiT`'s nominal expansion behaves the
    /// same way): a *choice point over the members* rather than a forced merge into each.
    /// Forcing every merge made `a₁ = … = aₙ` a theorem — unsound.
    fn apply_nominal_rule(tableau: &mut super::Tableau, rule_app: RuleApplication) -> Result<()> {
        let node_id: NodeId = rule_app
            .node
            .parse()
            .map_err(|_| Error::reasoning(format!("Invalid node ID: {}", rule_app.node)))?;

        if let RuleContext::Concept { concept, .. } = &rule_app.context {
            match concept {
                ClassExpression::ObjectOneOf(individuals) => {
                    if individuals.is_empty() {
                        return Ok(());
                    }

                    // A merged-away node is cleared: when the oneOf label no longer lives
                    // here it moved to the merge survivor (where the rule is re-queued),
                    // so there is nothing left to enforce at this node. Re-applying to a
                    // cleared node would mint stale labels on a dead node.
                    let label_present = tableau.nodes.get(node_id).is_some_and(|node| {
                        node.concepts
                            .iter()
                            .any(|c| matches!(c, ConceptLabel::Complex(e) if e.as_ref() == concept))
                    });
                    if !label_present {
                        return Ok(());
                    }

                    // The node already denotes one of the members (it *is* that member's
                    // nominal node or carries the member's label): the disjunction is
                    // satisfied. The other members' labels are deliberately NOT copied
                    // here — a `Nominal(m)` on a node whose `individual_map[m]` resolves
                    // elsewhere is a stale identity that would poison `resolve_constant`,
                    // nominal-successor grouping and the inequality guard.
                    if let Some(node) = tableau.nodes.get(node_id)
                        && super::Tableau::node_carries_nominal(node, individuals)
                    {
                        debug!(
                            "NOMINAL rule at node {node_id}: node already denotes a member of the oneOf"
                        );
                        return Ok(());
                    }

                    // The Root node's label is a TBox-encoding artifact: record the member
                    // labels but never merge the root (unchanged behaviour).
                    if node_id == 0 {
                        for individual in individuals {
                            let name = individual.to_string();
                            tableau.add_concept_to_node(node_id, ConceptLabel::Nominal(name))?;
                        }
                        debug!(
                            "Applied NOMINAL rule at node 0: added {} individuals (labels only)",
                            individuals.len()
                        );
                        return Ok(());
                    }

                    if individuals.len() == 1 {
                        // ── Single member: classical ν — `x ∈ {a}` forces `x = a`. ─────
                        let individual = &individuals[0];
                        let name = individual.to_string();
                        tableau.add_concept_to_node(node_id, ConceptLabel::Nominal(name))?;
                        let nominal_node = tableau.get_or_create_nominal_node(individual)?;
                        if node_id != nominal_node {
                            // `x ∈ {a}` entails `x = a`. If the two nodes are already
                            // known distinct (DifferentIndividuals, a negative assertion,
                            // or AtLeast witness distinctness), the merge is forced
                            // equality over a known inequality — a real contradiction.
                            // `merge_nodes` itself does not re-check inequalities, so
                            // raise the clash here instead of merging distinct
                            // individuals into one.
                            if tableau.are_inequal(node_id, nominal_node) {
                                let clash = Clash {
                                    clash_type: ClashType::ClauseViolation {
                                        clause_id: "nominal_merge_inequality".to_string(),
                                        node: nominal_node,
                                        description: format!(
                                            "ObjectOneOf membership forces node {node_id} = {nominal_node}, but they are known distinct"
                                        ),
                                    },
                                    nodes: vec![node_id, nominal_node],
                                    dependencies: Arc::new(DependencySet::new()),
                                    explanation: "ObjectOneOf membership contradicts a DifferentIndividuals/negative-assertion/witness inequality".to_string(),
                                };
                                tableau.clash_detector.add_clash(clash);
                                tableau.statistics.increment_clashes();
                                log::debug!(
                                    "NOMINAL rule at node {node_id}: merge into {nominal_node} contradicts a known inequality"
                                );
                                return Ok(());
                            }
                            // Redirect edges/concepts from `node_id` into `nominal_node`.
                            Self::merge_nodes(tableau, nominal_node, node_id)?;
                            log::debug!(
                                "NOMINAL rule at node {node_id}: merged into nominal node {nominal_node}"
                            );
                        }
                        debug!("Applied NOMINAL rule at node {node_id}: added 1 individual");
                        return Ok(());
                    }

                    // ── Multi-member: disjunctive ν-rule (F-01). ─────────────────────
                    // Resolve every member's canonical node *before* the snapshot, so a
                    // later backtrack can never truncate a nominal node this rule
                    // created. Deterministic order: lowest member `Display` first.
                    let mut ordered: Vec<&crate::ontology::Individual> =
                        individuals.iter().collect();
                    ordered.sort_by_key(std::string::ToString::to_string);

                    let mut candidates: Vec<NodeId> = Vec::with_capacity(ordered.len());
                    for individual in ordered {
                        let nominal_node = tableau.get_or_create_nominal_node(individual)?;
                        if nominal_node == node_id {
                            // Defensive: `x` *is* this member (normally caught by the
                            // member-nominal check above) — the disjunction holds.
                            return Ok(());
                        }
                        if tableau.are_inequal(node_id, nominal_node) {
                            // This disjunct is impossible on the current branch.
                            continue;
                        }
                        if !candidates.contains(&nominal_node) {
                            candidates.push(nominal_node);
                        }
                    }

                    if candidates.is_empty() {
                        // Every member is known distinct from `x`: `x ∈ {a₁..aₙ}` is
                        // unsatisfiable on this branch — no choice point can save it.
                        let clash = Clash {
                            clash_type: ClashType::ClauseViolation {
                                clause_id: "nominal_all_members_excluded".to_string(),
                                node: node_id,
                                description: format!(
                                    "ObjectOneOf membership requires node {node_id} to equal one of its members, but all members are known distinct from it"
                                ),
                            },
                            nodes: vec![node_id],
                            dependencies: Arc::new(DependencySet::new()),
                            explanation: "Every member of the oneOf is pairwise distinct from the node (DifferentIndividuals/negative-assertion/witness inequalities)".to_string(),
                        };
                        tableau.clash_detector.add_clash(clash);
                        tableau.statistics.increment_clashes();
                        log::debug!(
                            "NOMINAL rule at node {node_id}: all {} member(s) excluded — clash",
                            individuals.len()
                        );
                        return Ok(());
                    }

                    // Journal the alternatives *before* the first merge (snapshot
                    // semantics identical to the OR-rule and `Choice::FunctionalMerge`),
                    // then apply the first choice. On a clash, `attempt_backtrack`
                    // restores this exact state and retries the next member.
                    if candidates.len() > 1 {
                        let pairs: Vec<(NodeId, NodeId)> =
                            candidates.iter().map(|&c| (c, node_id)).collect();
                        let saved_state = Self::snapshot_state(tableau);
                        let backtrack_point = super::BacktrackPoint {
                            id: tableau.backtrack_stack.len(),
                            node_id,
                            choice: super::Choice::NominalMerge {
                                candidates: pairs,
                                tried: 0,
                            },
                            saved_state,
                            dependencies: Arc::clone(&rule_app.dependencies),
                        };
                        tableau.backtrack_stack.push(backtrack_point);
                        debug!(
                            "NOMINAL rule at node {node_id}: journaled {} alternative member(s)",
                            candidates.len() - 1
                        );
                    }

                    let survivor = candidates[0];
                    Self::merge_nodes(tableau, survivor, node_id)?;
                    debug!(
                        "NOMINAL rule at node {node_id}: merged into member node {survivor} (disjunctive choice)"
                    );
                }
                _ => {
                    debug!("NOMINAL rule called on non-nominal concept");
                }
            }
        }
        Ok(())
    }

    /// Apply the HAS VALUE rule
    /// Expands ∃R.{a} (`ObjectHasValue`) by creating an R-edge from x to the nominal node
    /// representing `a` (reusing the existing nominal node when one already exists).
    fn apply_has_value_rule(tableau: &mut super::Tableau, rule_app: RuleApplication) -> Result<()> {
        let node_id: NodeId = rule_app
            .node
            .parse()
            .map_err(|_| Error::reasoning(format!("Invalid node ID: {}", rule_app.node)))?;

        if let RuleContext::Concept { concept, .. } = &rule_app.context {
            match concept {
                ClassExpression::ObjectHasValue { property, value } => {
                    let role_name = Self::prop_to_role_name(property);

                    // The filler of ObjectHasValue is a single nominal: reuse the canonical
                    // nominal node for the individual.
                    let nominal_id = tableau.get_or_create_nominal_node(value)?;

                    // Skip if this node already has the required R-edge to the nominal.
                    let has_edge = tableau
                        .nodes
                        .get(node_id)
                        .and_then(|n| n.role_successors.get(role_name.as_str()))
                        .is_some_and(|succs| succs.contains(&nominal_id));

                    if !has_edge {
                        let role_label = RoleLabel::Atomic(role_name.clone());
                        tableau.add_edge(node_id, nominal_id, role_label)?;
                        log::debug!(
                            "Applied HAS_VALUE rule at node {node_id}: edge {role_name} to nominal node {nominal_id}"
                        );

                        // Propagate any ∀R.X concepts already on the source node to the
                        // nominal successor (mirrors the SOME rule).
                        let all_concepts: Vec<ClassExpression> = tableau
                            .nodes
                            .get(node_id)
                            .map(|n| {
                                n.concepts
                                    .iter()
                                    .filter_map(|c| {
                                        if let ConceptLabel::Complex(expr) = c
                                            && let ClassExpression::ObjectAllValuesFrom {
                                                property: p,
                                                filler: f,
                                            } = &**expr
                                            && Self::prop_matches_role(p, role_name.as_str())
                                        {
                                            return Some(*f.clone());
                                        }
                                        None
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();

                        for all_filler in all_concepts {
                            let all_label = ConceptLabel::Complex(Box::new(all_filler));
                            tableau.add_concept_to_node(nominal_id, all_label)?;
                        }
                    }
                }
                _ => {
                    debug!("HAS_VALUE rule called on non-has-value concept");
                }
            }
        }
        Ok(())
    }

    /// Apply the SELF rule
    /// Handles ∃R.Self by creating a self-loop with role R
    fn apply_self_rule(tableau: &mut super::Tableau, rule_app: RuleApplication) -> Result<()> {
        let node_id: NodeId = rule_app
            .node
            .parse()
            .map_err(|_| Error::reasoning(format!("Invalid node ID: {}", rule_app.node)))?;

        if let RuleContext::Concept { concept, .. } = &rule_app.context {
            match concept {
                ClassExpression::ObjectHasSelf { property } => {
                    // Create self-loop: add R-edge from node to itself — but
                    // only when none exists yet. `add_edge` appends a row to
                    // `tableau.edges` unconditionally, so a re-fired SELF rule
                    // (the HasSelf label is re-derived after every backtrack
                    // that dropped it) grew the edge list without bound: every
                    // snapshot then differed, the visited-state memo could
                    // never prune, and the search cycled for ever (W3C
                    // `Consistent-but-all-unsat` entailment timed out).
                    let role_name = Self::prop_to_role_name(property);
                    let has_self_loop = tableau
                        .nodes
                        .get(node_id)
                        .and_then(|n| n.role_successors.get(role_name.as_str()))
                        .is_some_and(|succs| succs.contains(&node_id));
                    if has_self_loop {
                        return Ok(());
                    }
                    let role_label = RoleLabel::Atomic(role_name);
                    tableau.add_edge(node_id, node_id, role_label)?;
                    debug!("Applied SELF rule at node {node_id}: created self-loop");
                }
                _ => {
                    debug!("SELF rule called on non-self concept");
                }
            }
        }
        Ok(())
    }

    /// Apply the CHOOSE rule (non-deterministic choice)
    /// Handles choice points in tableau expansion for backtracking
    fn apply_choose_rule(tableau: &mut super::Tableau, rule_app: RuleApplication) -> Result<()> {
        use super::{BacktrackPoint, Choice};

        let node_id: NodeId = rule_app
            .node
            .parse()
            .map_err(|_| Error::reasoning(format!("Invalid node ID: {}", rule_app.node)))?;

        // CHOOSE rule creates a backtrack point for non-deterministic choices
        // This is typically used when multiple expansion strategies are possible

        if let RuleContext::Concept {
            concept,
            dependencies,
        } = &rule_app.context
        {
            // Extract choice concepts from disjunctions
            let choice_concepts = if let ClassExpression::ObjectUnionOf(concepts) = concept {
                concepts
                    .iter()
                    .map(|c| ConceptLabel::Complex(Box::new(c.clone())))
                    .collect()
            } else {
                debug!("CHOOSE rule called on non-disjunction concept");
                return Ok(());
            };

            // Create backtrack point for this choice
            let backtrack_point = BacktrackPoint {
                id: tableau.backtrack_stack.len(),
                node_id,
                choice: Choice::Disjunction {
                    concepts: choice_concepts,
                    chosen_index: 0, // Start with first alternative
                },
                saved_state: Self::snapshot_state(tableau),
                dependencies: Arc::clone(dependencies),
            };

            tableau.backtrack_stack.push(backtrack_point);
            debug!(
                "CHOOSE rule at node {}: created backtrack point #{}",
                node_id,
                tableau.backtrack_stack.len() - 1
            );
        }

        Ok(())
    }

    /// Apply the DATATYPE rule
    /// Handles datatype property restrictions and data ranges (workstream A4)
    fn apply_datatype_rule(tableau: &mut super::Tableau, rule_app: RuleApplication) -> Result<()> {
        let node_id: NodeId = rule_app
            .node
            .parse()
            .map_err(|_| Error::reasoning(format!("Invalid node ID: {}", rule_app.node)))?;

        // The root node encodes TBox axioms (GCIs) as a virtual witness. Firing the
        // datatype rules there would mint spurious data witnesses and — worse — report
        // datatype clashes for genuinely consistent TBoxes such as
        // `A ≡ ∃P.(int [minInclusive 10, maxInclusive 5])` with no instance of A.
        // Expansion happens on real individuals once the concept is unfolded.
        if tableau
            .nodes
            .get(node_id)
            .is_some_and(|n| n.node_type == NodeType::Root)
        {
            debug!("DATATYPE rule skipped at root node {node_id} (TBox encoding)");
            return Ok(());
        }

        // A data-value successor node represents a concrete literal, not an individual:
        // datatype concept expansions (∃P.D, ≥n P.D, …) do not apply to it, and the
        // range-witness markers carried by such nodes are internal bookkeeping only.
        // Without this guard, re-queueing a marker (e.g. when a merge copies labels onto
        // a data node) would recursively mint fresh data successors on the data node
        // itself, producing spurious values that break ≤n P.D counting (workstream A6).
        if tableau
            .nodes
            .get(node_id)
            .is_some_and(|n| Self::data_value_of(n).is_some())
        {
            debug!("DATATYPE rule skipped at data-value node {node_id}");
            return Ok(());
        }

        if let RuleContext::Concept { concept, .. } = &rule_app.context {
            match concept {
                ClassExpression::DataSomeValuesFrom { property, filler } => {
                    Self::apply_data_some_values_from(tableau, node_id, property, filler)?;
                }
                ClassExpression::DataAllValuesFrom { property, filler } => {
                    Self::apply_data_all_values_from(tableau, node_id, property, filler)?;
                }
                ClassExpression::DataHasValue { property, value } => {
                    Self::apply_data_has_value(tableau, node_id, property, value)?;
                }
                ClassExpression::DataMinCardinality {
                    property,
                    cardinality,
                    filler,
                } => {
                    Self::apply_data_min_cardinality(
                        tableau,
                        node_id,
                        property,
                        *cardinality,
                        filler,
                    )?;
                }
                ClassExpression::DataMaxCardinality {
                    property,
                    cardinality,
                    filler,
                } => {
                    Self::apply_data_max_cardinality(
                        tableau,
                        node_id,
                        property,
                        *cardinality,
                        filler,
                    )?;
                }
                ClassExpression::DataExactCardinality {
                    property,
                    cardinality,
                    filler,
                } => {
                    // `=n P.D ≡ ≥n P.D ⊓ ≤n P.D` over data values.
                    Self::apply_data_min_cardinality(
                        tableau,
                        node_id,
                        property,
                        *cardinality,
                        filler,
                    )?;
                    Self::apply_data_max_cardinality(
                        tableau,
                        node_id,
                        property,
                        *cardinality,
                        filler,
                    )?;
                }
                _ => {
                    debug!("DATATYPE rule called on non-datatype concept");
                }
            }
        }
        Ok(())
    }

    /// `∃P.D`: create a data successor whose concrete value lies in `D`.
    ///
    /// Workstream A4 value-space generation: a concrete literal is minted through the
    /// `DatatypeValidator` for datatype ranges, `DataOneOf` (uses a listed value) and
    /// facet-restricted ranges (synthesised to satisfy every facet). When the range is
    /// provably empty (contradictory facets, disjoint intersection) a datatype clash is
    /// recorded. If an existing data successor already carries a value in `D`, it is reused.
    fn apply_data_some_values_from(
        tableau: &mut super::Tableau,
        node_id: NodeId,
        property: &crate::ontology::DataPropertyExpression,
        filler: &crate::ontology::DataRange,
    ) -> Result<()> {
        use crate::core::reasoner::datatype_validation::RangeValue;
        let data_prop_name = property.to_string();

        // If an existing data successor already carries a value in D, reuse it.
        let is_top = Self::is_top_data_range(filler);
        let already_satisfied = tableau
            .nodes
            .get(node_id)
            .and_then(|n| n.role_successors.get(data_prop_name.as_str()))
            .is_some_and(|succs| {
                succs.iter().any(|&s| {
                    tableau.nodes.get(s).is_some_and(|sn| {
                        Self::data_node_matches_range(tableau, sn, &data_prop_name, filler, is_top)
                    })
                })
            });
        if already_satisfied {
            return Ok(());
        }

        // Mint a concrete literal for the range. Handoff A: candidates are
        // filtered against the node's own `∀` labels, because the ∀-rule may
        // already have completed (or re-runs after this mint) and an
        // arbitrary range member would be contradicted on ontologies where
        // the ∃/∀ intersection is non-empty (W3C `Consistent owl:real range
        // with DataOneOf` must mint `-0`, not `-INF`), while a range with no
        // conforming value *is* the ∃/∀ disagreement (W3C
        // `Inconsistent Byte Filler`). Without ∀ labels the first candidate
        // passes vacuously — the pre-handoff behaviour.
        let univs = Self::data_all_ranges_for_role(tableau, node_id, &data_prop_name);
        let mut seed = 0usize;
        let mut skipped = 0usize;
        let mut mint: Option<crate::ontology::Literal> = None;
        let mut exhausted = false;
        let mut non_enumerable = false;
        loop {
            match tableau
                .datatype_validator
                .generate_literal_for_range(filler, seed)
            {
                RangeValue::Value(lit) => {
                    if Self::data_value_ok_under_universals(tableau, &lit, &univs) {
                        mint = Some(lit);
                        break;
                    }
                    skipped += 1;
                    seed += 1;
                    // Non-enumerable ranges could loop forever; after a
                    // bounded number of refusals the constraints disagree.
                    if skipped > 32 {
                        break;
                    }
                }
                RangeValue::Empty => {
                    exhausted = true;
                    break;
                }
                RangeValue::Witness => {
                    non_enumerable = true;
                    break;
                }
            }
        }
        if let Some(lit) = mint {
            let data_node_id = tableau.add_node(NodeType::Generated)?;
            let data_role = RoleLabel::Atomic(data_prop_name.clone());
            tableau.add_edge(node_id, data_node_id, data_role)?;
            tableau.add_concept_to_node(data_node_id, ConceptLabel::DataValue(lit))?;
            // Keep the range-witness marker so the ≤-rule / DataAllValuesFrom counting
            // still recognises this successor when value-space matching is partial.
            Self::add_range_witness_marker(tableau, data_node_id, property, filler)?;
            debug!(
                "Applied DATATYPE rule (some) at node {node_id}: minted data value node {data_node_id}"
            );
        } else if non_enumerable {
            let data_node_id = tableau.add_node(NodeType::Generated)?;
            let data_role = RoleLabel::Atomic(data_prop_name.clone());
            tableau.add_edge(node_id, data_node_id, data_role)?;
            Self::add_range_witness_marker(tableau, data_node_id, property, filler)?;
            debug!(
                "Applied DATATYPE rule (some) at node {node_id}: created witness data value node {data_node_id}"
            );
        } else {
            let explanation = if skipped > 0 || exhausted && !univs.is_empty() {
                format!(
                    "no value of ∃{data_prop_name}.{filler} satisfies the ∀ constraints on {data_prop_name}"
                )
            } else {
                format!(
                    "Data range {filler} is empty: no literal satisfies ∃{data_prop_name}.{filler}"
                )
            };
            let _ = exhausted;
            Self::add_datatype_clash(tableau, node_id, explanation);
        }
        // A fresh data successor may violate a ∀ constraint that already
        // completed (Handoff A) — re-queue it now that a successor exists.
        Self::re_queue_data_all_rules_for_role(tableau, node_id, &data_prop_name)?;
        Ok(())
    }

    /// `∀P.D`: every data successor's concrete value must lie in `D`.
    ///
    /// A successor with a concrete literal outside the range's value space is a datatype
    /// clash; an untyped placeholder receives the range-witness marker (A3 behaviour).
    fn apply_data_all_values_from(
        tableau: &mut super::Tableau,
        node_id: NodeId,
        property: &crate::ontology::DataPropertyExpression,
        filler: &crate::ontology::DataRange,
    ) -> Result<()> {
        let data_prop_name = property.to_string();

        let data_successors: Vec<NodeId> = tableau
            .nodes
            .get(node_id)
            .and_then(|n| n.role_successors.get(data_prop_name.as_str()))
            .map(|succs| succs.iter().copied().collect())
            .unwrap_or_default();

        let data_range_label =
            ConceptLabel::Complex(Box::new(ClassExpression::DataAllValuesFrom {
                property: property.clone(),
                filler: filler.clone(),
            }));

        let successor_count = data_successors.len();
        for data_node_id in data_successors {
            let concrete_value = tableau
                .nodes
                .get(data_node_id)
                .and_then(Self::data_value_of)
                .cloned();
            match concrete_value {
                Some(lit) => {
                    match tableau
                        .datatype_validator
                        .literal_satisfies_data_range(&lit, filler)
                    {
                        Ok(true) => {}
                        Ok(false) => {
                            Self::add_datatype_clash(
                                tableau,
                                node_id,
                                format!(
                                    "Data value {lit} (node {data_node_id}) violates ∀{data_prop_name}.{filler}"
                                ),
                            );
                        }
                        Err(error) => {
                            // Strict policy: an unsupported datatype/facet is a
                            // hard error, not an indeterminate membership. Ignore
                            // mode still abstains and keeps the syntactic marker.
                            if crate::core::reasoner::datatype_validation::DatatypeValidator::is_strict_unsupported(&error) {
                                return Err(error);
                            }
                            // Membership indeterminate — keep the syntactic marker.
                            // The marker is internal bookkeeping, not a concept to expand,
                            // so it is added without rule re-queueing (workstream A6).
                            tableau.add_concept_to_node_no_queue(
                                data_node_id,
                                data_range_label.clone(),
                            )?;
                        }
                    }
                }
                None => {
                    // Untyped placeholder: propagate the ALL restriction (A3 behaviour).
                    // See note above — no rule re-queueing for this internal marker.
                    tableau.add_concept_to_node_no_queue(data_node_id, data_range_label.clone())?;
                }
            }
        }

        debug!(
            "Applied DATATYPE rule (all) at node {node_id}: checked {successor_count} data nodes"
        );
        Ok(())
    }

    /// `∃P.{v}`: connect to a data successor carrying value `v` (value equality).
    ///
    /// An existing data successor with a value-equal literal is reused (dedup); otherwise a
    /// fresh data node carrying [`ConceptLabel::DataValue`] is created.
    fn apply_data_has_value(
        tableau: &mut super::Tableau,
        node_id: NodeId,
        property: &crate::ontology::DataPropertyExpression,
        value: &crate::ontology::Literal,
    ) -> Result<()> {
        use crate::core::reasoner::datatype_validation::DatatypeValidator;
        let data_prop_name = property.to_string();

        let existing_equal = tableau
            .nodes
            .get(node_id)
            .and_then(|n| n.role_successors.get(data_prop_name.as_str()))
            .is_some_and(|succs| {
                succs.iter().any(|&s| {
                    tableau
                        .nodes
                        .get(s)
                        .and_then(Self::data_value_of)
                        .is_some_and(|v| DatatypeValidator::literal_values_equal(v, value))
                })
            });
        if existing_equal {
            return Ok(());
        }

        let data_node_id = tableau.add_node(NodeType::Generated)?;
        let data_role = RoleLabel::Atomic(data_prop_name.clone());
        tableau.add_edge(node_id, data_node_id, data_role)?;
        tableau.add_concept_to_node(data_node_id, ConceptLabel::DataValue(value.clone()))?;

        debug!(
            "Applied DATATYPE rule (has value) at node {node_id}: created data value node {data_node_id}"
        );
        // The forced value may violate a ∀ constraint that already completed
        // (Handoff A) — re-queue it now that a successor exists.
        Self::re_queue_data_all_rules_for_role(tableau, node_id, &data_prop_name)?;
        Ok(())
    }

    /// Data-property ≥-rule: `≥n P.D` requires n distinct data successors whose values lie
    /// in D. Fresh successors are minted with pairwise-≠ concrete literals (via the
    /// `DatatypeValidator`, distinct by construction); when no further distinct value can be
    /// minted (range empty or exhausted) a datatype clash is recorded. Untyped placeholders
    /// are created only when no concrete literal is available.
    fn apply_data_min_cardinality(
        tableau: &mut super::Tableau,
        node_id: NodeId,
        property: &crate::ontology::DataPropertyExpression,
        cardinality: u32,
        filler: &crate::ontology::DataRange,
    ) -> Result<()> {
        use crate::core::reasoner::datatype_validation::RangeValue;
        Self::ensure_supported_cardinality_bound(cardinality)?;
        let role_name = property.to_string();
        let existing = Self::collect_data_successors(tableau, node_id, &role_name, filler);
        let needed = (cardinality as usize).saturating_sub(existing.len());

        if needed > 0 {
            let mut created: Vec<NodeId> = Vec::with_capacity(needed);
            let role_label = RoleLabel::Atomic(role_name.clone());

            // Values already in use by matching successors must not be re-minted: two
            // successors with value-equal literals would not be genuinely distinct.
            let mut minted: std::collections::HashSet<crate::ontology::Literal> =
                std::collections::HashSet::new();
            for &s in &existing {
                if let Some(lit) = tableau.nodes.get(s).and_then(Self::data_value_of) {
                    minted.insert(lit.clone());
                }
            }

            // E28: same periodic memory-budget check as the object ≥-rule.
            let mut memory_guard = Self::cardinality_loop_guard(tableau, cardinality);

            // Handoff A + B: candidates are filtered against the node's own
            // `∀` labels (A), and when the ≥n filler is the top datatype —
            // whose value space cannot be enumerated — the mint source is the
            // *first* `∀` range instead (B): its members are exactly what the
            // ∀-rule accepts, and a finite range that cannot yield `needed`
            // distinct values is the ≥n-vs-∀ contradiction (W3C
            // `New-Feature-Rational-002`: `{0.5^^decimal, 1/2^^rational}` is
            // ONE distinct value because the literals are value-equal, so ≥2
            // must clash instead of minting value-less placeholders that no
            // ∀-check can see). `univs` is Display-sorted (see
            // `data_all_ranges_for_role`), so the source is deterministic.
            let univs = Self::data_all_ranges_for_role(tableau, node_id, &role_name);
            let guided = if Self::is_top_data_range(filler) {
                univs.first().cloned()
            } else {
                None
            };
            let mut skipped = 0usize;

            let mut seed = 0usize;
            for iteration in 0..needed {
                Self::check_cardinality_loop_budget(&mut memory_guard, iteration)?;
                let mut value = tableau
                    .datatype_validator
                    .generate_distinct_literal_for_range(
                        guided.as_ref().unwrap_or(filler),
                        seed,
                        &minted,
                    );
                if guided.is_some() && matches!(value, RangeValue::Witness) {
                    // The ∀-range itself is not enumerable: fall back to the
                    // own-filler path (a top range yields a placeholder, as
                    // before the handoff).
                    value = tableau
                        .datatype_validator
                        .generate_distinct_literal_for_range(filler, seed, &minted);
                }
                match value {
                    RangeValue::Empty => {
                        // The range cannot provide another distinct value → ≥n P.D violated.
                        Self::add_datatype_clash(
                            tableau,
                            node_id,
                            format!(
                                "≥{cardinality} {role_name}.{filler} needs {needed} distinct data values but the range cannot provide them"
                            ),
                        );
                        return Ok(());
                    }
                    RangeValue::Value(lit) => {
                        if !Self::data_value_ok_under_universals(tableau, &lit, &univs) {
                            skipped += 1;
                            seed += 1;
                            // Bounded: a non-enumerable source could skip
                            // forever; after the cap the constraints disagree.
                            if skipped > 32 {
                                Self::add_datatype_clash(
                                    tableau,
                                    node_id,
                                    format!(
                                        "≥{cardinality} {role_name}.{filler} needs {needed} distinct data values but none satisfies the ∀ constraints on {role_name}"
                                    ),
                                );
                                return Ok(());
                            }
                            continue;
                        }
                        let data_node_id = tableau.add_node(NodeType::Generated)?;
                        tableau.add_edge(node_id, data_node_id, role_label.clone())?;
                        tableau.add_concept_to_node(
                            data_node_id,
                            ConceptLabel::DataValue(lit.clone()),
                        )?;
                        Self::add_range_witness_marker(tableau, data_node_id, property, filler)?;
                        minted.insert(lit);
                        created.push(data_node_id);
                        seed += 1;
                    }
                    RangeValue::Witness => {
                        let data_node_id = tableau.add_node(NodeType::Generated)?;
                        tableau.add_edge(node_id, data_node_id, role_label.clone())?;
                        Self::add_range_witness_marker(tableau, data_node_id, property, filler)?;
                        created.push(data_node_id);
                    }
                }
            }

            let all: Vec<NodeId> = existing.iter().chain(created.iter()).copied().collect();
            let mut pair_checks = 0usize;
            for i in 0..all.len() {
                for j in (i + 1)..all.len() {
                    Self::check_cardinality_loop_budget(&mut memory_guard, pair_checks)?;
                    tableau.add_inequality(all[i], all[j]);
                    pair_checks += 1;
                }
            }

            // Fresh data successors may violate an existing ≤n P.D constraint.
            Self::re_queue_data_max_rules_for_role(tableau, node_id, &role_name)?;
            // …and an existing ∀P.D that completed while the node had zero
            // data successors (Handoff A).
            Self::re_queue_data_all_rules_for_role(tableau, node_id, &role_name)?;

            debug!(
                "Applied DATATYPE rule (min cardinality) at node {node_id}: created {needed} data value nodes for ≥{cardinality} {role_name}.{filler}"
            );
        }
        Ok(())
    }

    /// Re-queue the Datatype `∀` rules for every `DataAllValuesFrom` on
    /// `role_name` at `node_id`. Called after a data successor is minted:
    /// the ∀-rule may have completed while the predecessor had *zero* data
    /// successors (`checked 0 data nodes`) and would otherwise never look at
    /// the fresh value — the Handoff-A class of false-consistents (W3C
    /// `Inconsistent Byte Filler`, `Contradicting datatype Restrictions`,
    /// `inconsistent_datatypes`, …).
    fn re_queue_data_all_rules_for_role(
        tableau: &mut super::Tableau,
        node_id: NodeId,
        role_name: &str,
    ) -> Result<()> {
        use crate::core::completion::{CompletionRule, RuleApplication, RuleContext, RulePriority};
        let concepts: Vec<ClassExpression> = tableau
            .nodes
            .get(node_id)
            .map(|n| {
                n.concepts
                    .iter()
                    .filter_map(|c| match c {
                        ConceptLabel::Complex(expr) => match expr.as_ref() {
                            ClassExpression::DataAllValuesFrom { property, .. }
                                if Self::data_prop_matches_role(property, role_name) =>
                            {
                                Some((**expr).clone())
                            }
                            _ => None,
                        },
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();

        for concept in concepts {
            let app = RuleApplication {
                rule: CompletionRule::Datatype,
                node: node_id.to_string(),
                context: RuleContext::Concept {
                    concept,
                    dependencies: Arc::new(DependencySet::new()),
                },
                priority: RulePriority::Normal,
                dependencies: Arc::new(DependencySet::new()),
            };
            Arc::make_mut(&mut tableau.pending_queue).push_back(app);
        }
        Ok(())
    }

    /// Re-queue every data-constraint rule carried by `node_id`'s labels
    /// (`∃`/`∀`/`≥n`/`≤n`/`=n`/has-value). Used after a merge, when the
    /// target's label set changed as a *whole* and a rule whose labels were
    /// already present may have to run again against the new companions
    /// (see the call site in [`Self::merge_nodes_inner`]).
    fn re_queue_data_constraints_at(tableau: &mut super::Tableau, node_id: NodeId) {
        use crate::core::completion::{CompletionRule, RuleApplication, RuleContext, RulePriority};
        let concepts: Vec<ClassExpression> = tableau
            .nodes
            .get(node_id)
            .map(|n| {
                n.concepts
                    .iter()
                    .filter_map(|c| match c {
                        ConceptLabel::Complex(expr)
                            if matches!(
                                expr.as_ref(),
                                ClassExpression::DataSomeValuesFrom { .. }
                                    | ClassExpression::DataAllValuesFrom { .. }
                                    | ClassExpression::DataHasValue { .. }
                                    | ClassExpression::DataMinCardinality { .. }
                                    | ClassExpression::DataMaxCardinality { .. }
                                    | ClassExpression::DataExactCardinality { .. }
                            ) =>
                        {
                            Some((**expr).clone())
                        }
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        for concept in concepts {
            let app = RuleApplication {
                rule: CompletionRule::Datatype,
                node: node_id.to_string(),
                context: RuleContext::Concept {
                    concept,
                    dependencies: Arc::new(DependencySet::new()),
                },
                priority: RulePriority::Normal,
                dependencies: Arc::new(DependencySet::new()),
            };
            Arc::make_mut(&mut tableau.pending_queue).push_back(app);
        }
    }

    /// Every `∀role.D` filler currently labelled on `node_id`, sorted by
    /// `Display` so multi-∀ nodes pick the same source deterministically
    /// across runs (`node.concepts` is a hash set).
    fn data_all_ranges_for_role(
        tableau: &super::Tableau,
        node_id: NodeId,
        role_name: &str,
    ) -> Vec<crate::ontology::DataRange> {
        let mut ranges: Vec<crate::ontology::DataRange> = tableau
            .nodes
            .get(node_id)
            .map(|n| {
                n.concepts
                    .iter()
                    .filter_map(|c| {
                        if let ConceptLabel::Complex(expr) = c
                            && let ClassExpression::DataAllValuesFrom {
                                property, filler, ..
                            } = expr.as_ref()
                            && Self::data_prop_matches_role(property, role_name)
                        {
                            Some(filler.clone())
                        } else {
                            None
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        ranges.sort_by_key(std::string::ToString::to_string);
        ranges
    }

    /// Handoff A — may a fresh data successor carry `lit`? `true` iff `lit`
    /// satisfies **every** `∀role.D` label on the node (an *indeterminate*
    /// membership counts as satisfied: `apply_data_all_values_from` records a
    /// range marker instead of clashing in that case, and the mint must never
    /// be stricter than the ∀-rule itself). With no ∀ labels there is no
    /// constraint to respect and every value passes, so behaviour without
    /// ∀-labels is byte-for-byte the old one.
    fn data_value_ok_under_universals(
        tableau: &super::Tableau,
        lit: &crate::ontology::Literal,
        univs: &[crate::ontology::DataRange],
    ) -> bool {
        univs.iter().all(|range| {
            matches!(
                tableau
                    .datatype_validator
                    .literal_satisfies_data_range(lit, range),
                Ok(true) | Err(_)
            )
        })
    }

    /// Data-property ≤-rule: `≤n P.D` merges excess data successors that lie in D.
    fn apply_data_max_cardinality(
        tableau: &mut super::Tableau,
        node_id: NodeId,
        property: &crate::ontology::DataPropertyExpression,
        cardinality: u32,
        filler: &crate::ontology::DataRange,
    ) -> Result<()> {
        Self::ensure_supported_cardinality_bound(cardinality)?;
        let role_name = property.to_string();

        // Two successors carrying value-equal literals denote the same data value and
        // count once (workstream A4 dedup, mirroring nominal dedup).
        Self::merge_duplicate_data_value_successors(tableau, node_id, &role_name)?;

        let successors = Self::collect_data_successors(tableau, node_id, &role_name, filler);
        Self::resolve_max_cardinality(
            tableau,
            node_id,
            &role_name,
            &filler.to_string(),
            successors,
            cardinality as usize,
            true,
        )
    }

    /// Merge data-successors of `node_id` whose concrete literals are value-equal into a
    /// single node (workstream A4). Two successors with equal data values denote the same
    /// value, so they must collapse before `≤n P.D` counting — mirroring
    /// [`Self::merge_duplicate_nominal_successors`] for object properties.
    fn merge_duplicate_data_value_successors(
        tableau: &mut super::Tableau,
        node_id: NodeId,
        role_name: &str,
    ) -> Result<()> {
        use crate::core::reasoner::datatype_validation::DatatypeValidator;
        let successors: Vec<NodeId> = tableau
            .nodes
            .get(node_id)
            .and_then(|n| n.role_successors.get(role_name))
            .map(|succs| succs.iter().copied().collect())
            .unwrap_or_default();

        // Group successor ids by value equality (structural grouping is insufficient:
        // "5"^^xsd:int and "5"^^xsd:integer are value-equal but structurally distinct).
        let mut groups: Vec<Vec<NodeId>> = Vec::new();
        let mut representatives: Vec<crate::ontology::Literal> = Vec::new();
        for succ in successors {
            let Some(lit) = tableau.nodes.get(succ).and_then(Self::data_value_of) else {
                continue;
            };
            let mut matched = None;
            for (gi, rep) in representatives.iter().enumerate() {
                if DatatypeValidator::literal_values_equal(rep, lit) {
                    matched = Some(gi);
                    break;
                }
            }
            if let Some(gi) = matched {
                groups[gi].push(succ);
            } else {
                representatives.push(lit.clone());
                groups.push(vec![succ]);
            }
        }

        for group in groups {
            if group.len() > 1 {
                let mut group = group;
                group.sort_unstable();
                let survivor = group[0];
                for duplicate in &group[1..] {
                    Self::merge_nodes(tableau, survivor, *duplicate)?;
                    log::debug!(
                        "AT_MOST rule at node {node_id}: merged duplicate data-value successor {duplicate} into {survivor}"
                    );
                }
            }
        }
        Ok(())
    }

    /// Whether a data range is the top datatype (`rdfs:Literal`), which every data value
    /// trivially belongs to.
    fn is_top_data_range(range: &crate::ontology::DataRange) -> bool {
        matches!(
            range,
            crate::ontology::DataRange::Datatype(iri)
                if iri.as_str() == "http://www.w3.org/2000/01/rdf-schema#Literal"
        )
    }

    /// Whether a data value node is a witness for range `range` on data property `role_name`.
    ///
    /// Workstream A4 value-space matching: a node carrying a concrete
    /// [`ConceptLabel::DataValue`] literal matches the range iff the literal's value lies in
    /// the range's value space (checked through the shared `DatatypeValidator`, covering
    /// facets, `DatatypeDefinition` lookup and `owl:real`/`owl:rational`). Nodes without a
    /// concrete value fall back to the A3 syntactic range-witness approximation.
    fn data_node_matches_range(
        tableau: &super::Tableau,
        node: &super::node::TableauNode,
        role_name: &str,
        range: &crate::ontology::DataRange,
        is_top: bool,
    ) -> bool {
        if is_top {
            return true;
        }
        if let Some(literal) = Self::data_value_of(node) {
            return tableau
                .datatype_validator
                .literal_satisfies_data_range(literal, range)
                .unwrap_or(false);
        }
        node.concepts.iter().any(|c| match c {
            ConceptLabel::Complex(expr) => match expr.as_ref() {
                ClassExpression::DataSomeValuesFrom { property, filler } => {
                    Self::data_prop_matches_role(property, role_name) && filler == range
                }
                ClassExpression::DataAllValuesFrom { property, filler } => {
                    Self::data_prop_matches_role(property, role_name) && filler == range
                }
                _ => false,
            },
            _ => false,
        })
    }

    /// Extract the concrete literal carried by a data value node, if any (workstream A4).
    fn data_value_of(node: &super::node::TableauNode) -> Option<&crate::ontology::Literal> {
        node.concepts.iter().find_map(|c| match c {
            ConceptLabel::DataValue(lit) => Some(lit),
            _ => None,
        })
    }

    /// Label a data node with the range-witness marker (a `DataSomeValuesFrom` complex label
    /// carrying the same property and filler) so the ≤-rule and `DataAllValuesFrom`
    /// propagation can identify it syntactically when value-space matching is unavailable.
    ///
    /// The marker is internal bookkeeping, not a concept to expand, so it is added without
    /// rule re-queueing (workstream A6).
    fn add_range_witness_marker(
        tableau: &mut super::Tableau,
        data_node_id: NodeId,
        property: &crate::ontology::DataPropertyExpression,
        filler: &crate::ontology::DataRange,
    ) -> Result<()> {
        let marker = ConceptLabel::Complex(Box::new(ClassExpression::DataSomeValuesFrom {
            property: property.clone(),
            filler: filler.clone(),
        }));
        tableau.add_concept_to_node_no_queue(data_node_id, marker)
    }

    /// Register a concrete-domain (datatype) clash at `node_id` (workstream A4).
    fn add_datatype_clash(tableau: &mut super::Tableau, node_id: NodeId, description: String) {
        let clash = Clash {
            clash_type: ClashType::Datatype {
                node: node_id,
                description: description.clone(),
            },
            nodes: vec![node_id],
            dependencies: Arc::new(DependencySet::new()),
            explanation: description,
        };
        tableau.clash_detector.add_clash(clash);
        tableau.statistics.increment_clashes();
        tableau.dirty_nodes.push(node_id);
        debug!("Datatype clash at node {node_id}");
    }

    /// Collect the data-successors of `node_id` whose values lie in `range`.
    ///
    /// The result is sorted by node id so merge-candidate selection is deterministic.
    fn collect_data_successors(
        tableau: &super::Tableau,
        node_id: NodeId,
        role_name: &str,
        range: &crate::ontology::DataRange,
    ) -> Vec<NodeId> {
        let is_top = Self::is_top_data_range(range);
        let mut out: Vec<NodeId> = tableau
            .nodes
            .get(node_id)
            .and_then(|n| n.role_successors.get(role_name))
            .map(|succs| {
                succs
                    .iter()
                    .copied()
                    .filter(|&s| {
                        tableau.nodes.get(s).is_some_and(|sn| {
                            Self::data_node_matches_range(tableau, sn, role_name, range, is_top)
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        out.sort_unstable();
        out
    }

    /// Re-queue the Datatype rules for every `≤n`/`=n` data constraint on `role_name` at
    /// `node_id`. Called after the data ≥-rule creates fresh successors.
    fn re_queue_data_max_rules_for_role(
        tableau: &mut super::Tableau,
        node_id: NodeId,
        role_name: &str,
    ) -> Result<()> {
        use crate::core::completion::{CompletionRule, RuleApplication, RuleContext, RulePriority};
        let concepts: Vec<ClassExpression> = tableau
            .nodes
            .get(node_id)
            .map(|n| {
                n.concepts
                    .iter()
                    .filter_map(|c| match c {
                        ConceptLabel::Complex(expr) => match expr.as_ref() {
                            ClassExpression::DataMaxCardinality { property, .. }
                                if Self::data_prop_matches_role(property, role_name) =>
                            {
                                Some((**expr).clone())
                            }
                            ClassExpression::DataExactCardinality { property, .. }
                                if Self::data_prop_matches_role(property, role_name) =>
                            {
                                Some((**expr).clone())
                            }
                            _ => None,
                        },
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();

        for concept in concepts {
            let app = RuleApplication {
                rule: CompletionRule::Datatype,
                node: node_id.to_string(),
                context: RuleContext::Concept {
                    concept,
                    dependencies: Arc::new(DependencySet::new()),
                },
                priority: RulePriority::Normal,
                dependencies: Arc::new(DependencySet::new()),
            };
            Arc::make_mut(&mut tableau.pending_queue).push_back(app);
        }
        Ok(())
    }

    /// Apply the UNFOLD rule
    /// Unfolds defined concepts by replacing them with their definitions
    fn apply_unfold_rule(tableau: &mut super::Tableau, rule_app: RuleApplication) -> Result<()> {
        let node_id: NodeId = rule_app
            .node
            .parse()
            .map_err(|_| Error::reasoning(format!("Invalid node ID: {}", rule_app.node)))?;

        if let RuleContext::Concept { concept, .. } = &rule_app.context {
            // Look up concept definition through the clause checker
            // The tableau's ClauseChecker contains DL clauses generated from the ontology,
            // including EquivalentClasses axioms converted to bidirectional implications.
            //
            // For a defined class A ≡ C, the ontology generates clauses:
            //   A ⊑ C (encoded as ¬A ⊔ C)
            //   C ⊑ A (encoded as ¬C ⊔ A)
            //
            // These clauses are automatically applied during tableau expansion
            // through the OR rule, so explicit unfolding here is not necessary.
            // The ClauseChecker ensures all implications are considered.

            match concept {
                ClassExpression::Class(class) => {
                    // Check if there are relevant clauses for this class in the clause checker
                    if tableau.clause_checker.is_some() {
                        // The clause checker has already indexed clauses by concept
                        // DL clauses containing this class will be triggered by the completion rules
                        debug!(
                            "UNFOLD rule at node {}: concept {:?} will be expanded via DL clauses",
                            node_id, class.iri
                        );

                        // Query clause_checker to find all clauses mentioning this class
                        // and preemptively add their consequences to speed up reasoning
                        if tableau.clause_checker.is_some()
                            && tableau.config.enable_clause_optimization
                        {
                            Self::apply_preemptive_clause_consequences(
                                tableau, node_id, &class.iri,
                            )?;
                        } else {
                            // Standard approach: let completion rules discover consequences
                            debug!(
                                "Clause optimization disabled or no clause checker - using standard tableau expansion"
                            );
                        }
                    } else {
                        debug!("UNFOLD rule: no clause checker available for unfolding");
                    }
                }
                _ => {
                    debug!("UNFOLD rule called on non-atomic concept");
                }
            }
        }
        Ok(())
    }

    /// Apply the PROPERTY CHAIN rule
    /// Handles property chain axioms of arbitrary length: R1 ∘ … ∘ Rn ⊑ R.
    ///
    /// Workstream A5: this delegates to the shared n-ary chain engine
    /// ([`Self::apply_property_chains`]) used by the `RBox` pass, which composes n-hop paths
    /// (n ≥ 2) into the super-property edge. The `RuleApplication` node is ignored because
    /// the chain rule is inherently graph-global; this method exists for the rare case where
    /// a `PropertyChain` rule is queued directly.
    fn apply_property_chain_rule(
        tableau: &mut super::Tableau,
        rule_app: RuleApplication,
    ) -> Result<()> {
        let _ = rule_app;

        // Phase C: reuse the cached RBox extraction instead of re-scanning the
        // axioms. `apply_property_chains` skips chains shorter than 2 hops, so
        // passing the full cached list is identical to collecting only the
        // `len() >= 2` chains here (the cache applies the same
        // "sub is a chain, super is not a chain" filter as this rule did).
        let rbox = Self::rbox_cache(tableau);
        Self::apply_property_chains(tableau, &rbox.chains)?;
        Ok(())
    }

    /// Apply the GUESS rule
    fn apply_guess_rule(_tableau: &mut super::Tableau, _rule_app: RuleApplication) -> Result<()> {
        // Implementation for guess rule
        // This would handle non-deterministic guessing
        Ok(())
    }

    /// Apply the QUOTED TRIPLE rule (RDF-star)
    /// This rule expands a quoted triple << s p o >> into its component structure:
    /// 1. Creates nodes for subject, predicate, object if they don't exist
    /// 2. Establishes the relationship between them
    /// 3. Creates a reified node representing the quoted triple itself
    fn apply_quoted_triple_rule(
        tableau: &mut super::Tableau,
        rule_app: RuleApplication,
    ) -> Result<()> {
        // Check if RDF-star reasoning is disabled (RDF 1.1 mode)
        if tableau.config.rdf11_mode {
            trace!("Skipping quoted triple rule - RDF 1.1 mode enabled");
            return Ok(());
        }

        // Extract the quoted triple structure from the rule context
        // A quoted triple << s p o >> is expanded into:
        // 1. A reification node representing the triple
        // 2. Edges from the reification node to s, p, o components
        // 3. Type assertion that the reification node is a quoted triple

        let node_id = rule_app.node.parse::<usize>().unwrap_or(0);

        // Create a reification node for the quoted triple
        let reification_node = tableau.add_node(crate::core::tableau::node::NodeType::Generated)?;

        // Mark this node as representing a quoted triple (meta-level)
        let quoted_triple_type = ConceptLabel::Atomic(
            "http://www.w3.org/1999/02/22-rdf-syntax-ns#QuotedTriple".to_string(),
        );
        tableau.add_concept_to_node(reification_node, quoted_triple_type)?;

        // Add edge from original node to reification node
        let represents_role =
            RoleLabel::Atomic("http://www.w3.org/1999/02/22-rdf-syntax-ns#represents".to_string());
        tableau.add_edge(node_id, reification_node, represents_role)?;

        debug!(
            "Applied quoted triple expansion rule for node: {} -> reification node: {}",
            rule_app.node, reification_node
        );
        Ok(())
    }

    /// Apply the META ASSERTION rule (RDF-star)
    /// This rule handles assertions about quoted triples, such as:
    /// << :alice :knows :bob >> :certainty "0.95"
    /// The meta-assertion (:certainty "0.95") is processed and linked to the quoted triple
    fn apply_meta_assertion_rule(
        tableau: &mut super::Tableau,
        rule_app: RuleApplication,
    ) -> Result<()> {
        // Check if RDF-star reasoning is disabled (RDF 1.1 mode)
        if tableau.config.rdf11_mode {
            trace!("Skipping meta assertion rule - RDF 1.1 mode enabled");
            return Ok(());
        }

        // Extract the meta-assertion structure from the rule context
        // A meta-assertion like << :s :p :o >> :metaProp :value is handled by:
        // 1. Finding the quoted triple reification node
        // 2. Adding the meta-assertion as a property on the reification node
        // 3. Checking for meta-level consistency

        let node_id = rule_app.node.parse::<usize>().unwrap_or(0);

        // Extract meta-assertion property and value from context
        if let RuleContext::Role {
            role,
            target: _,
            concept,
            ..
        } = &rule_app.context
        {
            // Find or create a node for the meta-assertion value
            let value_node = tableau.add_node(crate::core::tableau::node::NodeType::Generated)?;

            // Add the meta-property edge from quoted triple to value
            let meta_role = RoleLabel::Atomic(format!("meta:{role:?}"));
            tableau.add_edge(node_id, value_node, meta_role)?;

            // Add the concept constraint to the value node
            let concept_label = Self::concept_label_to_class_expression(&ConceptLabel::Atomic(
                format!("{concept:?}"),
            ))?;
            tableau
                .add_concept_to_node(value_node, ConceptLabel::Complex(Box::new(concept_label)))?;

            debug!(
                "Applied meta assertion rule for node: {} with role: {:?}",
                rule_app.node, role
            );
        } else {
            debug!(
                "Applied meta assertion rule for node: {} (no role context)",
                rule_app.node
            );
        }
        Ok(())
    }

    /// Whether `checker` decides blocking purely from node ids and label sets
    /// (Phase D).
    ///
    /// Every strategy except [`StrategyKind::Ancestor`] does: they compare
    /// cached label signatures only. `AncestorBlocking` rebuilds its `parent_map`
    /// from `role_successors` (edges) on every pass, so an edge-only iteration
    /// *does* change its input; [`StrategyKind::Dynamic`] can adapt into
    /// `Ancestor`, so it is treated the same. Those two keep recomputing
    /// unconditionally. [`StrategyKind::Optimal`] only ever adapts
    /// `Anywhere → Core`, both label-only, so it is safe to skip.
    fn blocking_depends_only_on_labels(checker: &dyn BlockingChecker) -> bool {
        !matches!(
            checker.kind(),
            StrategyKind::Ancestor | StrategyKind::Dynamic
        )
    }

    /// Phase D2: fingerprint of the state the pairwise blocking scan reads.
    ///
    /// Folds the node count plus, for every blocker-*eligible* node (the
    /// `Root`/`Nominal` exclusions of `blocking::may_be_blocker`), its
    /// `node_type` and `label_version`:
    ///
    /// * a **label change** bumps that node's `label_version` (the Phase-A
    ///   invariant every signature reader already relies on), so any eligible
    ///   node's mutation moves the fingerprint;
    /// * **node creation/truncation** changes the node count;
    /// * a **`node_type` flip** only happens at creation and in
    ///   `undo_merges` (backtrack restore), and is folded explicitly because
    ///   it changes *eligibility* itself;
    /// * `Root`/`Nominal` labels are deliberately **not** folded: neither can
    ///   ever be read by a blocking decision (`may_be_blocked` ⇒ eligible, and
    ///   eligible nodes are the only candidates), so a TBox-encoding label
    ///   churn must not force the O(n²) pairwise pass.
    ///
    /// A false *match* would skip a pass that should have run. Like
    /// [`Self::role_pass_fingerprint`], that needs a genuine 64-bit FNV
    /// collision over the same bytes; a false *mismatch* only costs one extra
    /// pass, exactly like bumping `label_revision` too often.
    fn blocking_content_fingerprint(tableau: &super::Tableau) -> u64 {
        use core::hash::Hasher;
        let mut h = crate::core::fast_hash::FastHasher::new();
        h.write_usize(tableau.nodes.len());
        for n in &tableau.nodes {
            if matches!(n.node_type, NodeType::Root | NodeType::Nominal) {
                continue;
            }
            h.write_usize(n.id);
            h.write_u8(match n.node_type {
                NodeType::Individual => 0,
                NodeType::Generated => 1,
                NodeType::Nominal | NodeType::Root => 2, // unreachable (filtered above)
            });
            h.write_u64(n.label_version);
        }
        h.finish()
    }

    /// Update blocking information for all nodes.
    ///
    /// Delegates to the configured `BlockingChecker` (built once per run from the
    /// `ReasoningConfig::blocking_strategy`), then enforces two soundness guards:
    ///
    /// 1. **Root and Nominal nodes are never blocked.** The root encodes `TBox` axioms
    ///    (a meta-level artifact) and nominal nodes represent named individuals whose
    ///    labels must always be expanded; blocking them would be unsound for OWL 2 DL.
    ///    Nominal-aware blocking is handled in a later workstream (A2).
    /// 2. **A node may not be blocked by a Root or Nominal node.** Phase E: the
    ///    checkers already skip Root/Nominal *candidates* in the pairwise scan
    ///    (`blocking::may_be_blocker`); this post-filter is kept as a belt-and-braces
    ///    rejection for any future checker that forgets the filter.
    ///
    /// Blocked nodes are marked `fully_expanded` so `is_complete` can recognise that
    /// the tableau has exhausted all unblocked expansion.
    ///
    /// **Phase D / D2:** returns early — without touching `blocking_info`/`fully_expanded`
    /// — when nothing that a pairwise decision can read changed since the previous
    /// recomputation, so iterations that only added edges (role closure, property
    /// chains) never pay the O(n²) pairwise comparison. Two levels: the O(1)
    /// [`super::Tableau::label_revision`] compare (Phase D — *nothing* changed),
    /// then the `blocking_content_fingerprint` compare (Phase D2 — only
    /// `Root`/`Nominal` labels moved, and neither is ever read by the scan, see
    /// [`Self::blocking_content_fingerprint`]). The guards above run only
    /// when a recomputation actually happened; on a skipped pass the existing flags
    /// already satisfy them, because they were derived from the same node ids and
    /// label sets.
    fn update_blocking(
        tableau: &mut super::Tableau,
        checker: &mut Box<dyn BlockingChecker>,
    ) -> Result<()> {
        if !tableau.config.blocking_enabled {
            return Ok(());
        }

        let depends_only = Self::blocking_depends_only_on_labels(checker.as_ref());
        if depends_only {
            // Phase D fast path: nothing at all changed since the previous
            // recomputation (O(1) compare — no fold needed).
            if tableau.label_revision == tableau.blocking_revision {
                tableau.statistics.blocking_skips += 1;
                return Ok(());
            }
            // Phase D2: the coarse revision moved, but the *blocking-relevant*
            // state may not have — a `Root`/`Nominal` label churn (the TBox
            // encoding accumulates the whole ontology's label set) cannot be
            // read by any pairwise decision, so the O(n²) pass is skipped too.
            let content = Self::blocking_content_fingerprint(tableau);
            if tableau.blocking_content_fingerprint == Some(content) {
                tableau.statistics.blocking_skips += 1;
                return Ok(());
            }
            tableau.blocking_content_fingerprint = Some(content);
        }
        tableau.blocking_revision = tableau.label_revision;
        tableau.statistics.blocking_passes += 1;

        // Recompute blocking from the current node labels. Each checker is stateful
        // across calls (e.g. signature caches, compared-pair sets) but recomputes the
        // `is_blocked`/`blocker` flags for every node from scratch, so blocking is
        // monotone with respect to the current node set and self-heals after backtracking
        // truncates nodes/edges.
        checker.update_blocking(&mut tableau.nodes)?;

        // Blocker-candidacy filter: *root artifacts* are not legitimate witness
        // mirrors. A node reachable from the TBox-encoding root was created by
        // the root's clash-exempt label encoding (not by a real individual), so
        // its successor set counts the root itself and its expansion does not
        // mirror any genuine witness — letting it block a real node skips that
        // node's `≤n` merges/clashes. W3C `WebOnt-description-logic-608`: the
        // root's `∃invR.A.14` artifact blocked the nominal's identical-label
        // `A.14` witness, skipping its `≤1 r` successor merge and losing the
        // clash. Computed with the flags themselves on label-revision changes
        // only (the Phase D edge-staleness policy applies to this set too).
        let node_count = tableau.nodes.len();
        // F37 hardening: per-pass fallback budget + visited (node,candidate) set
        // (see `fallback_subset_blocker`) — bounds one `update_blocking` call.
        let mut fb_visited: std::collections::HashSet<(NodeId, NodeId)> =
            std::collections::HashSet::with_capacity(64);
        let mut fb_budget: usize = 4_000_000;
        let mut root_artifacts = vec![false; node_count];
        if node_count > 0 {
            let mut stack: Vec<NodeId> = vec![0];
            root_artifacts[0] = true;
            while let Some(n) = stack.pop() {
                let Some(node) = tableau.nodes.get(n) else {
                    continue;
                };
                for succs in node.role_successors.values() {
                    for &s in succs {
                        if s < node_count && !root_artifacts[s] {
                            root_artifacts[s] = true;
                            stack.push(s);
                        }
                    }
                }
            }
        }

        for i in 0..node_count {
            // Never block the root or nominal nodes, and never block a node that carries
            // a nominal label `{a}` — such a node is a genuine individual witness whose
            // labels must always be expanded (nominal-aware blocking).
            if matches!(
                tableau.nodes[i].node_type,
                NodeType::Nominal | NodeType::Root
            ) || crate::core::blocking::contains_nominal_label(&tableau.nodes[i])
            {
                tableau.nodes[i].blocking_info.is_blocked = false;
                tableau.nodes[i].blocking_info.blocker = None;
                tableau.nodes[i].status.fully_expanded = false;
                continue;
            }

            // A blocker that is not a legitimate witness (root = TBox encoding,
            // nominal = named individual) is rejected as unsound — Phase E this
            // also covers nominal blockers (the checkers already skip them).
            if let Some(blocker) = tableau.nodes[i].blocking_info.blocker
                && blocker < node_count
            {
                if matches!(
                    tableau.nodes[blocker].node_type,
                    NodeType::Root | NodeType::Nominal
                ) {
                    tableau.nodes[i].blocking_info.is_blocked = false;
                    tableau.nodes[i].blocking_info.blocker = None;
                    tableau.nodes[i].status.fully_expanded = false;
                    continue;
                }
                // A *root artifact* blocker (reachable from the TBox-encoding
                // root, created by the root's clash-exempt label encoding) is
                // not a legitimate mirror for a real node: its successor set
                // counts the root itself, so its expansion does not cover the
                // real node's nominal context. W3C
                // `WebOnt-description-logic-608`: the root's `∃invR.A.14`
                // artifact blocked the nominal's identical-label `A.14`
                // witness, skipping its `≤1 r` successor merge and losing the
                // clash. Instead of dropping blocking entirely (which lets the
                // same-label witness chains of `…-626` grow without bound),
                // fall back to the next legitimate subset blocker. This
                // fallback only ever runs when the strategy *itself*
                // proposed an artifact → the strategy is an anywhere-style
                // one (an ancestor of a real node is never an artifact), so
                // plain subset semantics match the strategy's own.
                if root_artifacts[blocker] && !root_artifacts[i] {
                    if let Some(alternative) = Self::fallback_subset_blocker(
                        &tableau.nodes,
                        i,
                        &root_artifacts,
                        &tableau.inequalities,
                        &mut fb_visited,
                        &mut fb_budget,
                    ) {
                        tableau.nodes[i].blocking_info.blocker = Some(alternative);
                    } else {
                        tableau.nodes[i].blocking_info.is_blocked = false;
                        tableau.nodes[i].blocking_info.blocker = None;
                        tableau.nodes[i].status.fully_expanded = false;
                        continue;
                    }
                }
            }

            // Successor correspondence — the second standard condition of
            // subset blocking, which the label-signature strategies do not
            // evaluate: `i` may only stay blocked by `b` if every R-successor
            // `s` of `i` is mirrored by an R-successor `t` of `b` with
            // `s ≼ t` (`s` itself, or `s` transitively blocked by `t`).
            // Label-subset alone lets a witness whose successor set differs
            // block a node and skip its existential witnesses: in W3C
            // `WebOnt-description-logic-626` the identical-label witness
            // chain put node 8's `∃f.c.comp` behind a blocker whose own
            // f-successor did not mirror it, the rule was skipped and the
            // fixture stayed wrongly "consistent". On failure the next
            // legitimate subset blocker must satisfy the same condition;
            // with none left the node simply stays unblocked (soundness
            // first — the termination guards live in the rule budget and
            // the memo, not in an unsound skip).
            if tableau.nodes[i].blocking_info.is_blocked
                && let Some(blocker) = tableau.nodes[i].blocking_info.blocker
                && !Self::blocker_is_valid(
                    &tableau.nodes,
                    i,
                    blocker,
                    &root_artifacts,
                    &tableau.inequalities,
                )
            {
                if let Some(alternative) = Self::fallback_subset_blocker(
                    &tableau.nodes,
                    i,
                    &root_artifacts,
                    &tableau.inequalities,
                    &mut fb_visited,
                    &mut fb_budget,
                ) {
                    tableau.nodes[i].blocking_info.blocker = Some(alternative);
                } else {
                    tableau.nodes[i].blocking_info.is_blocked = false;
                    tableau.nodes[i].blocking_info.blocker = None;
                    tableau.nodes[i].status.fully_expanded = false;
                    continue;
                }
            }

            // F37: blocked nodes are **never un-blocked here** to run their
            // pending rules (the old per-node "drain"). A drain let every freshly
            // created cyclic-chain node expand once, growing `A ⊑ ∃R.A`
            // without bound; suppressing it made `dl-035` drop its witnesses.
            // The correct discriminator is now in `existential_obligations_covered`:
            // a node that still *owes* a witness its blocker has not yet
            // discharged is simply **not blocked** (so its rule runs normally),
            // while a cyclic witness whose blocker already covers it stays
            // blocked (so its chain never re-fires). At dequeue the skip path
            // above drops a blocked node's rule and never re-queues it, which is
            // exactly the textbook "blocked nodes are not expanded".

            // A blocked node needs no further expansion.
            if tableau.nodes[i].blocking_info.is_blocked {
                tableau.nodes[i].status.fully_expanded = true;
            }
        }

        Ok(())
    }

    /// Whether `blocker` may legitimately keep `i` blocked — the one place
    /// every strategy's proposal is re-validated (see the call site in
    /// [`Self::update_blocking`]). Two conditions:
    ///
    /// 1. **Textbook subset direction** (Horrocks–Sattler): `i` is blocked by
    ///    `b` only if every label of `i` is also on `b` (`i ⊆ b`) — the
    ///    blocker must carry at least the blocked node's constraints, or its
    ///    expansion does not cover them. The signature checkers propose the
    ///    *converse* (`b ⊆ i`), which lets a merged-away husk (cleared to
    ///    the empty label set) block any node: W3C
    ///    `WebOnt-description-logic-612` — after a backtrack alternative
    ///    functional merge the union node was blocked by the empty husk, its
    ///    re-queued `≥1 P.1` rule was skipped and a genuinely inconsistent
    ///    ontology came back "consistent". `blocking.rs` owns the checkers;
    ///    this gate makes their proposals obey the textbook condition without
    ///    touching them (equal-signature blockers — the common case — satisfy
    ///    both directions and are unaffected).
    /// 2. The successor correspondence ([`Self::blocker_mirrors_successors`]).
    fn blocker_is_valid(
        nodes: &[super::TableauNode],
        i: NodeId,
        blocker: NodeId,
        root_artifacts: &[bool],
        inequalities: &std::collections::HashSet<(NodeId, NodeId)>,
    ) -> bool {
        let (Some(node), Some(mirror)) = (nodes.get(i), nodes.get(blocker)) else {
            return true;
        };
        if !node.concepts.is_subset(&mirror.concepts) {
            return false;
        }
        // Existing-successor correspondence (unchanged from the pre-F37 code —
        // this is what keeps W3C `…-626`'s witness-mirror case rejected and the
        // 263-row parity intact).
        if !Self::blocker_mirrors_successors(nodes, i, blocker, root_artifacts) {
            return false;
        }
        // F37 existential-coverage half (see [`Self::existential_obligations_covered`]):
        // a node that still *owes* an R-witness may stay blocked only if `blocker`
        // already has a covering R-successor. This is the `dl-035` ↔ cyclic
        // discriminator — both blocks were previously reached vacuously (the
        // node has no successors yet), so only the *owed* obligation separates them.
        Self::existential_obligations_covered(nodes, i, blocker, root_artifacts, inequalities)
    }

    /// F37 — the existential-coverage discriminator of successor correspondence.
    ///
    /// `label-subset` + [`Self::blocker_mirrors_successors`] are both *vacuous*
    /// for a freshly-created witness (it has no successors yet), so they alone
    /// cannot tell a **cyclic chain** (which must stop) from a **`dl-035` spy
    /// witness** (whose pending `∃p.{spy}` must still fire). A node that still
    /// *owes* a witness — carries an `∃R.C` label it has not yet discharged — may
    /// stay blocked **only by the node that created it** (`i ∈ successors(blocker)`),
    /// i.e. the blocker's own expansion already contains `i`:
    ///
    /// * **cyclic `A ⊑ ∃R.A`**: witness `x` owes `∃R.A`; its blocker is the chain
    ///   node that created `x` (`x ∈ successors(blocker)`) → covered → `x` stays
    ///   blocked → its own `∃R.A` never fires → chain stops (`Satisfiable`).
    /// * **`dl-035`**: spy witness `w2` owes `∃p.{spy}` but is blocked by a
    ///   **sibling** witness `w1` (`w2 ∉ successors(w1)` — `x` created both) →
    ///   not covered → **not blocked** → its pending `Some` rule runs → the
    ///   `p`-edge to `spy` materialises and `spy`'s `≤2 invP` clash fires
    ///   (trace: only `spy`, `x`, `w1` got edges; `w2`/`w3` must too).
    ///
    /// Purely **iterative** (no recursion — the `mirrors_pair` bisimulation that
    /// livelocked in `update_blocking → blocker_is_valid → blocker_mirrors_successors`
    /// must not return), a single membership scan, budget-bounded, and
    /// *conservative*: it only ever turns a block into "not blocked", which can
    /// never livelock and never skips a witness.
    fn existential_obligations_covered(
        nodes: &[super::TableauNode],
        i: NodeId,
        blocker: NodeId,
        _root_artifacts: &[bool],
        inequalities: &std::collections::HashSet<(NodeId, NodeId)>,
    ) -> bool {
        let Some(node) = nodes.get(i) else {
            return true;
        };
        // Does `i` still owe a **nominal-targeted** witness (`∃R.{a}` — a
        // connection to one *specific* named individual) it has not discharged?
        // Only this case is special: the edge must reach that exact nominal, so
        // a *known-distinct* blocker's expansion cannot stand in for it. A plain
        // class-filler witness (`∃R.C`) is left to the ordinary correspondence
        // (blocking it is what keeps `dl-905`'s functional/inverse chains
        // terminating — scoping the check to class fillers made `dl-905` hang).
        let owes_nominal_witness = node.concepts.iter().any(|c| {
            if let ConceptLabel::Complex(expr) = c
                && let ClassExpression::ObjectSomeValuesFrom { filler, .. } = expr.as_ref()
            {
                return matches!(filler.as_ref(), ClassExpression::ObjectOneOf(_));
            }
            false
        });
        if !owes_nominal_witness {
            return true; // nothing special owed — the ordinary correspondence decides
        }
        // `i` owes a witness: it may only be represented by a blocker it is
        // **not known-distinct from**. If `i ≠ blocker` (a recorded inequality),
        // the blocker is a *different individual* whose expansion cannot satisfy
        // `i`'s own existential obligation — `i` must run its pending witness rule.
        //
        // * `dl-035`: witness `w2` (owes `∃p.{spy}`) is pairwise-distinct from
        //   its sibling blocker `w1` (the `≥3 r` rule certified them distinct) →
        //   return false → not blocked → `w2`'s `Some` rule fires → its `p`-edge
        //   reaches `spy` → the `≤2 invP` clash is found (INCONSISTENT).
        // * cyclic `A ⊑ ∃R.A`: the witness is *not* known-distinct from its
        //   chain blocker → return true → it stays blocked → the chain stops.
        //
        // O(1) hash probe — iterative, budget-trivial, and only ever turns a
        // block into "not blocked" (sound, never a livelock).
        if i != blocker {
            let (x, y) = if i < blocker {
                (i, blocker)
            } else {
                (blocker, i)
            };
            if inequalities.contains(&(x, y)) {
                return false;
            }
        }
        true
    }

    /// Existing-successor correspondence: `i` may stay blocked by `blocker`
    /// only if every real R-successor `s` of `i` is (itself, or transitively
    /// via its blocker chain) among `blocker`'s R-successors. Iterative (a
    /// blocker-chain walk bounded by the node count) — **no recursion** (the
    /// `mirrors_pair` bisimulation that livelocked here must not return).
    fn blocker_mirrors_successors(
        nodes: &[super::TableauNode],
        i: NodeId,
        blocker: NodeId,
        root_artifacts: &[bool],
    ) -> bool {
        let (Some(node), Some(mirror)) = (nodes.get(i), nodes.get(blocker)) else {
            return true;
        };
        for (role, successors) in &node.role_successors {
            let real: Vec<NodeId> = successors
                .iter()
                .copied()
                .filter(|&s| !root_artifacts.get(s).copied().unwrap_or(false))
                .collect();
            if real.is_empty() {
                continue;
            }
            let Some(mirror_successors) = mirror.role_successors.get(role) else {
                return false;
            };
            for s in real {
                if mirror_successors.contains(&s) {
                    continue;
                }
                let mut cur = nodes.get(s).and_then(|n| n.blocking_info.blocker);
                while let Some(c) = cur {
                    if mirror_successors.contains(&c) {
                        break;
                    }
                    cur = nodes.get(c).and_then(|n| n.blocking_info.blocker);
                }
                if cur.is_none() {
                    return false;
                }
            }
        }
        true
    }

    /// Lowest-id legitimate subset blocker for `i` other than the strategy's
    /// own (rejected) candidate: same criterion as anywhere-blocking — an
    /// earlier non-root/non-nominal node whose label set is a superset of
    /// `i`'s — excluding root artifacts from blocking real nodes and
    /// requiring the successor correspondence
    /// ([`Self::blocker_mirrors_successors`]) so the fallback never hands
    /// back an equally unsound mirror.
    /// Next-legitimate-subset-blocker search (F37-hardened).
    ///
    /// Scans `0..i` for a textbook-valid blocker (label-superset + successor
    /// correspondence + [`Self::existential_obligations_covered`]). Structurally
    /// bounded so a runaway scan is impossible:
    ///
    /// * `visited` — a `(node, candidate)` pair is probed at most once **per
    ///   `update_blocking` pass**, so the artifact-fallback and the
    ///   correspondence-fallback (both reachable for the same `i`) can never
    ///   repeat each other's `is_subset` work;
    /// * `budget` — a hard per-pass ceiling on candidate probes; on exhaustion
    ///   this returns `None` (no blocker), the node **expands**, and termination
    ///   still holds because the ordinary correspondence blocks cyclic
    ///   class-filler chains within the first candidates.
    ///
    /// gh40 (2026-12-05) spent 2h54m in
    /// `update_blocking → fallback_subset_blocker → HashSet::is_subset`; the
    /// per-skip `update_blocking` that fed it is gone (see the skip path) and
    /// this scan can no longer run unbounded.
    fn fallback_subset_blocker(
        nodes: &[super::TableauNode],
        i: NodeId,
        root_artifacts: &[bool],
        inequalities: &std::collections::HashSet<(NodeId, NodeId)>,
        visited: &mut std::collections::HashSet<(NodeId, NodeId)>,
        budget: &mut usize,
    ) -> Option<NodeId> {
        for j in 0..i {
            if *budget == 0 {
                return None; // hard cap → no blocker → the node expands
            }
            *budget -= 1;
            if !visited.insert((i, j)) {
                continue; // already probed this pass
            }
            if matches!(nodes[j].node_type, NodeType::Root | NodeType::Nominal) {
                continue;
            }
            if root_artifacts[j] && !root_artifacts[i] {
                continue;
            }
            if nodes[i].concepts.is_subset(&nodes[j].concepts)
                && Self::blocker_mirrors_successors(nodes, i, j, root_artifacts)
                // F37: a witness that still owes an existential may only fall
                // back to a blocker it is not known-distinct from (mirrors the
                // main path — otherwise the fallback re-picks a sibling and
                // bypasses the discriminator, keeping `dl-035` witnesses blocked).
                && Self::existential_obligations_covered(nodes, i, j, root_artifacts, inequalities)
            {
                return Some(j);
            }
        }
        None
    }

    /// Completion-only `HasSelf` derivation: a self-loop `R(x,x)` derives
    /// `ObjectHasSelf(R)` on its node, but only once the queue is exhausted
    /// (see the call site in the main loop). Deriving during the search was
    /// pathological: the label changes every blocking signature, defeats the
    /// textbook subset-direction gate (the earlier blockers do not carry the
    /// freshly derived label), and the resulting unblocked nodes re-cascade
    /// the functional-merge search — W3C `Consistent-but-all-unsat` ran 76k
    /// backtracks in 6 s. At completion the search is already settled, so the
    /// label only has to (a) meet a `¬HasSelf` label for the dirty-driven
    /// clash sweep and (b) be present in the final closure the entailment
    /// path inspects (W3C `New-Feature-SelfRestriction-002`). Returns `true`
    /// when at least one label was added, so the loop re-enters once (dirty
    /// clash detection + the queued no-op SELF rules) before completing.
    fn derive_has_self_labels(tableau: &mut super::Tableau) -> Result<Vec<NodeId>> {
        let self_loops: Vec<(NodeId, String)> = tableau
            .edges
            .iter()
            .filter_map(|e| {
                if e.from != e.to {
                    return None;
                }
                // Only named roles denote `HasSelf` (OWL 2 restricts the
                // operand to an object property expression); a self-loop under
                // a chain/composite label says nothing about a single property.
                match &e.role {
                    super::node::RoleLabel::Atomic(name) => Some((e.from, name.clone())),
                    _ => None,
                }
            })
            .collect();
        let mut contradicted: Vec<NodeId> = Vec::new();
        for (n, name) in self_loops {
            if tableau.nodes.get(n).is_none_or(|node| node.status.clashed) {
                continue;
            }
            let property =
                crate::ontology::ObjectProperty::new(crate::ontology::IRI::new(&name))
                    .map_err(|e| Error::reasoning(format!("invalid role in self-loop: {e}")))?;
            let has_self = ClassExpression::ObjectHasSelf {
                property: crate::ontology::ObjectPropertyExpression::ObjectProperty(property),
            };
            let label = ConceptLabel::Complex(Box::new(has_self.clone()));
            let negated = ConceptLabel::Complex(Box::new(ClassExpression::ObjectComplementOf(
                Box::new(has_self),
            )));
            let node = &tableau.nodes[n];
            let contradicts = node.concepts.contains(&negated);
            if !node.concepts.contains(&label) {
                tableau.add_concept_to_node(n, label)?;
            }
            if contradicts && !contradicted.contains(&n) {
                contradicted.push(n);
            }
        }
        Ok(contradicted)
    }

    /// Phase 2: Check for DL clause violations after tableau expansion
    /// This method checks tableau nodes against the DL clauses to detect violations
    /// that only become apparent during reasoning (e.g., derived concept combinations)
    ///
    /// **Phase E — label-version gating:** only nodes whose
    /// [`super::TableauNode::label_version`] moved past
    /// [`super::Tableau::clause_check_versions`] (plus never-checked nodes) are
    /// passed to `ClauseChecker::check_node`. A per-node clause violation is a
    /// pure function of that node's own label set — every per-node check reads
    /// only `node.concepts` (binary-atom clauses are evaluated at the tableau
    /// level by [`Self::check_role_clause_violations`], which stays ungated
    /// because it also depends on the *edge* set, and edge mutations do not
    /// bump `label_version`) — and every label mutation bumps `label_version`,
    /// so an unchanged version proves the node cannot have become violating.
    /// `dirty_nodes`-driven clash detection is untouched.
    fn check_clause_violations(tableau: &mut super::Tableau) -> Result<()> {
        // Only perform clause checking if a ClauseChecker is available
        let Some(checker) = tableau.clause_checker.as_mut() else {
            return Ok(());
        };
        let versions = &mut tableau.clause_check_versions;
        for node in &tableau.nodes {
            // Phase E: skip nodes whose labels are unchanged since their last check.
            if versions.get(&node.id) == Some(&node.label_version) {
                continue;
            }
            if let Some(violation) = checker.check_node(node) {
                let clause_id = violation.clause.id.clone();
                let explanation = violation.explanation.clone();

                // Found a clause violation - create a clash
                let clash = Clash {
                    clash_type: ClashType::ClauseViolation {
                        clause_id: clause_id.clone(),
                        node: node.id,
                        description: explanation.clone(),
                    },
                    nodes: vec![node.id],
                    dependencies: Arc::new(DependencySet::new()),
                    explanation: format!(
                        "DL Clause violation at node {}: {}",
                        node.id, explanation
                    ),
                };

                // Add the clash to the detector
                tableau.clash_detector.add_clash(clash);
                tableau.statistics.clashes_detected += 1;
                tableau.state = TableauState::Unsatisfiable;

                debug!(
                    "Detected clause violation at node {}: Clause {}, {}",
                    node.id, clause_id, explanation
                );

                // Early exit on first violation for efficiency. The version is
                // deliberately NOT recorded: a later pass (after backtracking
                // restored labels) must re-check this node.
                return Ok(());
            }
            // Clean check at this version — record it so subsequent iterations skip.
            versions.insert(node.id, node.label_version);
        }
        Ok(())
    }

    /// The cached `RBox` extraction for `tableau`, built from the ontology's
    /// axioms on first use (Phase C) and shared via `Arc` afterwards.
    ///
    /// The ontology `Arc` is fixed for the lifetime of the tableau, so the
    /// extraction is stable; `Tableau::load_ontology` clears the cache
    /// defensively if a caller reloads axioms.
    fn rbox_cache(tableau: &mut super::Tableau) -> Arc<RBoxCache> {
        if let Some(cached) = &tableau.rbox_cache {
            cached.clone()
        } else {
            let built = Arc::new(RBoxCache::build(tableau.ontology.as_ref()));
            tableau.rbox_cache = Some(built.clone());
            built
        }
    }

    /// Apply the `RBox` (role-axiom) rules over the current edge set (workstream A5).
    ///
    /// This is the single enforcement point for the `RBox` in the active tableau. It covers:
    ///
    /// | Axiom | Effect |
    /// |-------|--------|
    /// | `SubObjectPropertyOf(R, S)` (simple) | every `R`-edge also yields an `S`-edge |
    /// | `TransitiveObjectProperty(P)` | `P(x,y) ∧ P(y,z)` ⇒ add `P(x,z)` |
    /// | `SymmetricObjectProperty(P)` | `P(x,y)` ⇒ add `P(y,x)` |
    /// | `ReflexiveObjectProperty(P)` | add `P(n,n)` for every non-root node |
    /// | `InverseObjectProperties(P,Q)` | `P(x,y)` ⇔ add `Q(y,x)` |
    /// | `SubObjectPropertyOf(PropertyChain(...), S)` | compose n-hop paths ⇒ `S`-edge |
    /// | `ObjectPropertyDomain(P,C)` / `Range` | add `C` to the source / target node |
    /// | `FunctionalObjectProperty(P)` | `P(x,y1) ∧ P(x,y2)` ⇒ merge `y1,y2` (via A3 ≤-machinery) |
    /// | `InverseFunctionalObjectProperty(P)` | `P(x1,y) ∧ P(x2,y)` ⇒ merge `x1,x2` |
    /// | `AsymmetricObjectProperty(P)` | `P(x,y) ∧ P(y,x)` ⇒ clash |
    /// | `IrreflexiveObjectProperty(P)` | `P(x,x)` ⇒ clash |
    /// | `DisjointObjectProperties(P,Q)` | `P(x,y) ∧ Q(x,y)` ⇒ clash |
    /// | `NegativeObjectPropertyAssertion` | `¬P(a,b)` recorded; clash if `P(a,b)` edge appears |
    /// | `HasKey(C, keys)` | two `C`-nodes sharing a value per key property ⇒ merge |
    ///
    /// Returns `true` when the tableau changed (new edges / concepts / merges) or a clash
    /// was registered, so the executor re-enters the loop.
    ///
    /// **Trigger strategy**: a per-iteration sweep over the current edge set. This subsumes
    /// "trigger on edge creation" (new edges are visible to the next sweep) and is simple to
    /// reason about; all rules are idempotent (edge/concept additions are deduplicated and
    /// merges reduce the node count), so the sweep reaches a fixpoint and terminates.
    ///
    /// **Blocking**: role closure is applied to *all* edges, including those touching
    /// blocked nodes. Blocking only gates concept expansion; role closure is monotone and
    /// blocked nodes share their blocker's labels, so this is sound.
    /// Fingerprint of **every** piece of tableau state [`Self::apply_role_rules`]
    /// reads, used by its structure gate.
    ///
    /// **Phase G — why skipping a pass whose fingerprint is unchanged is sound.**
    /// The pass is a deterministic function of a *finite* read set, which was
    /// enumerated by grepping the function body and every helper it calls:
    /// `edges` (inclusions/transitivity/symmetry/reflexivity/inverses/chains/
    /// domain/range/functional sweeps/HasKey/§10), `nodes` (label sets for
    /// `add_concept_dedup` membership, HasKey's `C(x)` matching, data successors in
    /// §7b/8b/8c, and `status` for the clash skips), `inequalities`
    /// (`are_inequal` in every forced-equality attempt and §10's negative
    /// assertions), `individual_map` (`node_nominal`/survivor choice/negative
    /// assertion resolution), `negative_object_assertions`/`negative_data_assertions`
    /// (§8c/§10), `multi_successor_roles` (the §8 gate) and the clash count (a
    /// freshly registered clash must let the pass run again). The only other reads
    /// are the immutable `ontology`/`rbox_cache` (deterministic from the ontology)
    /// and `statistics`, which never feeds a decision.
    ///
    /// Re-deriving from authoritative state on *every* call is deliberate: there is
    /// no incrementally-maintained structure to desynchronise (the failure mode that
    /// keeps similar ideas out of `NodeSignature`). Label *content* is represented by
    /// `label_version`, which bumps on every mutation of `concepts` — the same
    /// invariant the Phase-A signature cache and the Phase-E `clause_check_versions`
    /// gating already rely on and that the W3C suite exercises.
    ///
    /// Failure modes are one-sided on purpose: a **missed** bump or a reordering
    /// (`HashSet` iteration order is unspecified) only makes the fingerprint differ,
    /// so the pass runs again — identical to the ungated behaviour. A *false match*
    /// needs a genuine 64-bit FNV collision.
    fn role_pass_fingerprint(tableau: &super::Tableau) -> u64 {
        use core::hash::Hasher;
        let mut h = crate::core::fast_hash::FastHasher::new();

        // Node content and status — read directly, so any change shows up no matter
        // how it was made. `label_version` is the Phase-A "bumped on every
        // `concepts` mutation" invariant (also relied on by the signature cache and
        // the Phase-E `clause_check_versions` gating); folding it is O(nodes) ≈ 1 µs.
        h.write_usize(tableau.nodes.len());
        for n in &tableau.nodes {
            h.write_u64(n.label_version);
            h.write_u8(u8::from(n.status.fully_expanded));
            h.write_u8(u8::from(n.status.clashed));
            h.write_u8(u8::from(n.status.processing));
        }

        // Everything else is covered by *shape* counters rather than by folding the
        // contents, because folding `edges` (3 000 entries here) or hashing IRI keys
        // cost ~160 µs per call — 9.6 s over the 60 401 iterations of
        // `…-miscellaneous-001`. Each counter is complete for the state it proxies,
        // as verified against the mutation sites:
        //   * edges: only `add_edge_inner` pushes (which bumps `total_edges`) and
        //     only the merge path rewrites `from`/`to` (which pushes `merge_log`;
        //     `undo_merges` pops it and restores the recorded `edge_changes`);
        //     backtracking truncates to `SavedState::edge_count`.
        //   * inequalities: `add_inequality` changes the length, the merge path
        //     rewrites it (`remap_inequalities_inner`, counted by `merge_log`) and
        //     restoring truncates it.
        //   * `individual_map`: inserts change the length, merge remapping and its
        //     undo are counted by `merge_log`.
        // `multi_successor_roles` is derived from the edge set, the negative
        // assertion vectors are read-only after load, and the clash count makes a
        // re-registered clash re-run the pass.
        h.write_usize(tableau.edges.len());
        h.write_usize(tableau.statistics.total_edges);
        h.write_usize(tableau.merge_log.len());
        h.write_usize(tableau.inequalities.len());
        h.write_usize(tableau.individual_map.len());
        h.write_usize(tableau.negative_object_assertions.len());
        h.write_usize(tableau.negative_data_assertions.len());
        h.write_usize(tableau.multi_successor_roles.len());
        h.write_usize(tableau.clash_detector.clash_count());
        h.finish()
    }

    /// Phase G gate + statistics wrapper around [`Self::apply_role_rules_inner`].
    ///
    /// Set `OXIDOWL_ROLEGATE=0` to bypass the gate (A/B measurement); the read-set
    /// statistics are printed when `OXIDOWL_ROLEGATE_STATS=1`.
    fn apply_role_rules(tableau: &mut super::Tableau) -> Result<bool> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static GATE: AtomicU64 = AtomicU64::new(u64::MAX); // MAX = unset, 1 = on, 0 = off
        static CALLS: AtomicU64 = AtomicU64::new(0);
        static HITS: AtomicU64 = AtomicU64::new(0);

        if GATE.load(Ordering::Relaxed) == u64::MAX {
            // Default: gate on. `OXIDOWL_ROLEGATE=0` turns it off.
            let on = !matches!(
                std::env::var("OXIDOWL_ROLEGATE").as_deref(),
                Ok("0") | Ok("off") | Ok("false")
            );
            GATE.store(u64::from(on), Ordering::Relaxed);
        }

        if GATE.load(Ordering::Relaxed) == 0 {
            return Self::apply_role_rules_inner(tableau);
        }

        let fingerprint = Self::role_pass_fingerprint(tableau);
        if tableau.role_pass_fingerprint == Some(fingerprint) {
            let hits = HITS.fetch_add(1, Ordering::Relaxed) + 1;
            let calls = CALLS.fetch_add(1, Ordering::Relaxed) + 1;
            if std::env::var("OXIDOWL_ROLEGATE_STATS").is_ok() {
                log::debug!("role gate: skip ({hits} of {calls} RBox passes skipped as unchanged)");
            }
            return Ok(false);
        }
        CALLS.fetch_add(1, Ordering::Relaxed);

        let changed = Self::apply_role_rules_inner(tableau)?;
        tableau.role_pass_fingerprint = Some(fingerprint);
        Ok(changed)
    }

    fn apply_role_rules_inner(tableau: &mut super::Tableau) -> Result<bool> {
        use crate::core::tableau::node::NodeType;

        let mut changed = false;

        // ── Collect RBox data (owned, so we can mutate the tableau freely). ─────────
        // Phase C: the extraction depends only on the (immutable) ontology, so
        // it now runs **once** per tableau and is kept in `Tableau::rbox_cache`
        // behind an `Arc`; every iteration of the expansion loop reuses it
        // instead of re-scanning all axioms and re-formatting every matching
        // property into a fresh `String`.
        let rbox = Self::rbox_cache(tableau);
        let RBoxCache {
            transitive,
            symmetric,
            asymmetric,
            irreflexive,
            reflexive,
            functional,
            inverse_functional,
            functional_data,
            inclusions,
            inverse_pairs,
            chains,
            domains,
            ranges,
            data_inclusions,
            data_domains,
            data_ranges,
            disjoint_pairs,
            disjoint_data_pairs,
            has_keys,
        } = &*rbox;

        let node_count = tableau.nodes.len();

        // ── 1. Role inclusions: R ⊑ S — every R-edge also satisfies S. ──────────────
        for (sub_name, super_name) in inclusions {
            let matching: Vec<(NodeId, NodeId)> = tableau
                .edges
                .iter()
                .filter(|e| e.role.is_role(sub_name))
                .map(|e| (e.from, e.to))
                .collect();
            for (x, y) in matching {
                if Self::ensure_edge(tableau, x, y, super_name)? {
                    changed = true;
                }
            }
        }

        // ── 2. Transitivity: P(x,y) ∧ P(y,z) ⇒ P(x,z). ──────────────────────────────
        for p in transitive {
            let p_edges: Vec<(NodeId, NodeId)> = tableau
                .edges
                .iter()
                .filter(|e| e.role.is_role(p))
                .map(|e| (e.from, e.to))
                .collect();
            for (x, y) in &p_edges {
                for (y2, z) in &p_edges {
                    if y == y2 && Self::ensure_edge(tableau, *x, *z, p)? {
                        changed = true;
                    }
                }
            }
        }

        // ── 3. Symmetry: P(x,y) ⇒ P(y,x). ───────────────────────────────────────────
        for p in symmetric {
            let p_edges: Vec<(NodeId, NodeId)> = tableau
                .edges
                .iter()
                .filter(|e| e.role.is_role(p))
                .map(|e| (e.from, e.to))
                .collect();
            for (x, y) in p_edges {
                if Self::ensure_edge(tableau, y, x, p)? {
                    changed = true;
                }
            }
        }

        // ── 4. Reflexivity: P(n,n) for every non-root node. ─────────────────────────
        // The root node encodes TBox axioms (a meta-level artifact) and is not an
        // individual witness, so it is skipped. Nominal nodes are genuine individual
        // witnesses (named individuals exist in every model) and correctly receive
        // self-loops; a reflexive property forces P(a,a) for every individual a.
        for p in reflexive {
            for n in 0..node_count {
                if tableau.nodes[n].node_type == NodeType::Root {
                    continue;
                }
                if Self::ensure_edge(tableau, n, n, p)? {
                    changed = true;
                }
            }
        }

        // ── 5. Inverse properties: P(x,y) ⇔ Q(y,x). ────────────────────────────────
        // `InverseObjectProperties(P,Q)` is symmetric: it identifies Q with inv(P), so an
        // edge on *either* side must be derived in the reverse direction on the other side.
        // Deriving only P ⇒ Q (and not Q ⇒ P) misses e.g. the S-edges that a functional R
        // needs to see after `S(a,x) ∧ S(b,x)` (they must first invert to R(x,a) / R(x,b)).
        for (p, q) in inverse_pairs {
            let p_edges: Vec<(NodeId, NodeId)> = tableau
                .edges
                .iter()
                .filter(|e| e.role.is_role(p))
                .map(|e| (e.from, e.to))
                .collect();
            for (x, y) in p_edges {
                if Self::ensure_edge(tableau, y, x, q)? {
                    // Node `y` gained the `q`-successor `x`: any `≤k q`
                    // constraint on `y` must re-run — the constraint may have
                    // completed while the inverse set was smaller (W3C
                    // `WebOnt-description-logic-035`: every witness's
                    // `p(w, spy)` materialises `invP(spy, w)`; `spy`'s
                    // `≤2 invP` never re-checked against the ≥3 fresh
                    // r-witnesses, so their forced distinctness clash never
                    // fired).
                    Self::re_queue_max_rules_for_role(tableau, y, q)?;
                    changed = true;
                }
            }
            let q_edges: Vec<(NodeId, NodeId)> = tableau
                .edges
                .iter()
                .filter(|e| e.role.is_role(q))
                .map(|e| (e.from, e.to))
                .collect();
            for (x, y) in q_edges {
                if Self::ensure_edge(tableau, y, x, p)? {
                    // Symmetric: `y` gained the `p`-successor `x`.
                    Self::re_queue_max_rules_for_role(tableau, y, p)?;
                    changed = true;
                }
            }
        }

        // ── 6. Complex role inclusions (property chains), any length ≥ 2. ───────────
        if Self::apply_property_chains(tableau, chains)? {
            changed = true;
        }

        // ── 7. Domain / range: R(x,y) ⇒ C(x) / C(y). ────────────────────────────────
        for (p, dom) in domains {
            let sources: Vec<NodeId> = tableau
                .edges
                .iter()
                .filter(|e| e.role.is_role(p))
                .map(|e| e.from)
                .collect();
            for x in sources {
                if Self::add_concept_dedup(tableau, x, dom)? {
                    changed = true;
                }
            }
        }
        for (p, rng) in ranges {
            let targets: Vec<NodeId> = tableau
                .edges
                .iter()
                .filter(|e| e.role.is_role(p))
                .map(|e| e.to)
                .collect();
            for y in targets {
                if Self::add_concept_dedup(tableau, y, rng)? {
                    changed = true;
                }
            }
        }

        // ── 7b. Data-property RBox: inclusions, domains, ranges. ────────────────
        // Data-property edges are ordinary tableau edges whose target is a data-value
        // node carrying a `DataValue` literal. SubDataPropertyOf propagates the
        // super-property edge; DataPropertyDomain puts the source individual in C;
        // DataPropertyRange validates the asserted/derived literal against the range
        // (an out-of-range literal is a datatype clash).
        for (sub_name, super_name) in data_inclusions {
            let matching: Vec<(NodeId, NodeId)> = tableau
                .edges
                .iter()
                .filter(|e| e.role.is_role(sub_name))
                .map(|e| (e.from, e.to))
                .collect();
            for (x, y) in matching {
                if Self::ensure_edge(tableau, x, y, super_name)? {
                    changed = true;
                }
            }
        }
        for (p, dom) in data_domains {
            let sources: Vec<NodeId> = tableau
                .edges
                .iter()
                .filter(|e| e.role.is_role(p))
                .map(|e| e.from)
                .collect();
            for x in sources {
                if Self::add_concept_dedup(tableau, x, dom)? {
                    changed = true;
                }
            }
        }
        for (p, rng) in data_ranges {
            let targets: Vec<NodeId> = tableau
                .edges
                .iter()
                .filter(|e| e.role.is_role(p))
                .map(|e| e.to)
                .collect();
            for y in targets {
                let Some(lit) = tableau.nodes.get(y).and_then(Self::data_value_of).cloned() else {
                    continue;
                };
                match tableau
                    .datatype_validator
                    .literal_satisfies_data_range(&lit, rng)
                {
                    Ok(true) => {}
                    Ok(false) => {
                        Self::add_datatype_clash(
                            tableau,
                            y,
                            format!(
                                "Data value {lit} (node {y}) violates DataPropertyRange({p}, {rng})"
                            ),
                        );
                        changed = true;
                    }
                    Err(error) => {
                        // Strict policy: an unsupported datatype/facet in a
                        // declared range is a hard error. Ignore mode abstains
                        // and leaves the value in place; the datatype rules
                        // (∀/∃ over the same range) still apply.
                        if crate::core::reasoner::datatype_validation::DatatypeValidator::is_strict_unsupported(&error) {
                            return Err(error);
                        }
                    }
                }
            }
        }

        // ── 8. Functional / inverse-functional: merge forced-equal successors. ───────
        // A functional property P forces P(x,y1) ∧ P(x,y2) ⇒ y1 = y2. Unlike ≤n-merging,
        // this equality is *deterministic* and applies even when the two successors are
        // distinct named individuals (OWL 2 has no unique-name assumption): the pair is
        // merged, and a `Choice::FunctionalMerge` is pushed so backtracking can retry the
        // alternative survivor. A pair that is already known distinct (DifferentIndividuals)
        // is a clash: the ontology asserts a ≠ b yet functionality forces a = b.
        //
        // E36: TBox-only Root check, deliberately **outside** the Phase E
        // `multi_successor_roles` gate below — a `⊤ ⊑ ∃R.C` GCI has no ABox
        // edges at all, so the functional/inverse-functional sweeps would never
        // be entered. This reads the Root's GCI encodings and raises a clash
        // only for *provably* disjoint fillers; it never merges Root.
        for p in functional {
            if Self::check_root_functional_disjoint_gcis(tableau, p, false)? {
                changed = true;
            }
        }
        for p in inverse_functional {
            if Self::check_root_functional_disjoint_gcis(tableau, p, true)? {
                changed = true;
            }
        }

        // Phase E — merge gating: a role with at most one successor per node (resp. one
        // predecessor per target) has nothing to merge, and the scans below are
        // O(nodes)/O(edges) per role *per loop iteration*. `multi_successor_roles`
        // records exactly the roles that ever reached a second successor/predecessor
        // (maintained in `Tableau::add_edge` and rebuilt on backtrack/merge), so the
        // no-op passes are skipped entirely. The set over-approximates, so a stale
        // entry only costs one no-op pass and a missing entry is impossible: every
        // edge creation goes through `add_edge`.
        for p in functional {
            if !tableau.multi_successor_roles.contains(p.as_str()) {
                continue;
            }
            if Self::merge_forced_equal_successors(tableau, p)? {
                changed = true;
            }
        }
        for p in inverse_functional {
            if !tableau.multi_successor_roles.contains(p.as_str()) {
                continue;
            }
            // inverse-functional P is functional on inv(P): merge the P-predecessors of a
            // shared target. We reuse the same machinery over the predecessor sets.
            if Self::merge_forced_equal_predecessors(tableau, p)? {
                changed = true;
            }
        }

        // ── 8b. Functional *data* properties: two distinct values on one node clash. ──
        // `FunctionalDataProperty(P)` forces `P(x, v1) ∧ P(x, v2) ⇒ v1 = v2` in the
        // literal value space. Data successors are value nodes and are never merged, so
        // the enforcement is a *clash*: a node with two `P` successors whose literals
        // differ (`DatatypeValidator::literal_values_equal`) makes the ontology
        // inconsistent. Value-equal successors — a repeated assertion or a `hasValue`
        // that restates an asserted value — do **not** clash.
        //
        // Sub-data-properties are covered by §7b: `Q ⊑ P` materialises the `P` edge
        // onto the very same data successor, so `Q`-asserted values are counted under
        // `P` here. Successors without a concrete literal (range witnesses minted by
        // `∃P.D`) carry no value to compare and are skipped: incomplete, never unsound.
        //
        // Phase E gating as in §8: `multi_successor_roles` only ever *over*-approximates,
        // so a role that never reached a second successor per node is skipped outright
        // (the common case: one value per individual).
        for p in functional_data {
            if !tableau.multi_successor_roles.contains(p.as_str()) {
                continue;
            }
            if Self::check_functional_data_property(tableau, p)? {
                changed = true;
            }
        }

        // ── 8c. Disjoint data properties (F-02) + negative data assertions (F-03). ──
        //
        // F-02: `DisjointDataProperties(p,q)` forbids the *same literal value* of two
        // disjoint properties on the same individual (sub/equivalent properties
        // included via `RBoxCache::disjoint_data_pairs`, the closure over
        // `data_inclusions`). The compiled DL clause can never fire — `ClauseChecker`
        // binds a data atom's second argument to a *node id*, while data successors
        // are one node per value — so the traditional engine enforces the axiom here
        // directly, mirroring §8b's functional-data sweep.
        if !disjoint_data_pairs.is_empty() {
            use crate::core::reasoner::datatype_validation::DatatypeValidator;
            for n in 0..node_count {
                if tableau.nodes[n].status.clashed {
                    continue;
                }
                // Root is the virtual TBox encoding, not an individual (E35).
                if Self::is_tbox_encoding(tableau, n) {
                    continue;
                }
                // (role, successor, literal) of every *concrete* data value of `n`.
                // Sorted for a deterministic clash report.
                let mut values: Vec<(String, NodeId, crate::ontology::Literal)> = Vec::new();
                for (role, succs) in &tableau.nodes[n].role_successors {
                    for &s in succs {
                        if let Some(lit) = tableau.nodes.get(s).and_then(Self::data_value_of) {
                            values.push((role.to_string(), s, lit.clone()));
                        }
                    }
                }
                if values.len() < 2 {
                    continue;
                }
                values.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
                let mut node_clashed = false;
                for i in 0..values.len() {
                    for j in (i + 1)..values.len() {
                        if !disjoint_data_pairs
                            .iter()
                            .any(|(a, b)| a == &values[i].0 && b == &values[j].0)
                        {
                            continue;
                        }
                        if !DatatypeValidator::literal_values_equal(&values[i].2, &values[j].2) {
                            continue;
                        }
                        Self::add_datatype_clash(
                            tableau,
                            n,
                            format!(
                                "DisjointDataProperties violated at node {n}: properties {} \
                                 and {} both assert the value {}",
                                values[i].0, values[j].0, values[i].2
                            ),
                        );
                        changed = true;
                        node_clashed = true;
                        break;
                    }
                    if node_clashed {
                        break;
                    }
                }
            }
        }

        // F-03: `¬P(a, v)` — clash when a data successor of `a` carries an equal
        // literal (`DatatypeValidator::literal_values_equal`) under a property that
        // *implies* `P` (sub/equivalent data properties included). The compiled DL
        // clause can never fire: its literal argument does not resolve through
        // `resolve_constant` (individuals / nominal labels only). The records are
        // append-only after load (like the object twin), so no snapshot is needed.
        let neg_data: Vec<(String, String, crate::ontology::Literal)> =
            tableau.negative_data_assertions.clone();
        if !neg_data.is_empty() {
            use crate::core::reasoner::datatype_validation::DatatypeValidator;
            for (prop, ind_name, literal) in &neg_data {
                let Some(node) = tableau.individual_map.get(ind_name).copied() else {
                    // The individual has no node in this tableau — no assertion can
                    // exist for it either.
                    continue;
                };
                if tableau.nodes.get(node).is_none_or(|n| n.status.clashed) {
                    continue;
                }
                // Collect first: the clash registration below needs `&mut tableau`.
                let mut violations: Vec<(String, NodeId)> = Vec::new();
                for (role, succs) in &tableau.nodes[node].role_successors {
                    if !Self::data_role_implies(data_inclusions, role, prop) {
                        continue;
                    }
                    for &s in succs {
                        if let Some(sl) = tableau.nodes.get(s).and_then(Self::data_value_of)
                            && DatatypeValidator::literal_values_equal(sl, literal)
                        {
                            violations.push((role.to_string(), s));
                        }
                    }
                }
                for (role, s) in violations {
                    Self::add_datatype_clash(
                        tableau,
                        node,
                        format!(
                            "NegativeDataPropertyAssertion(¬{prop}({ind_name}, {literal})) \
                             violated: {role} asserts the same value on data node {s}"
                        ),
                    );
                    changed = true;
                }
            }
        }

        // ── 9. HasKey: C(x) ∧ C(y) ∧ (∀i ∃v. Pi(x,v) ∧ Pi(y,v)) ⇒ x = y. ───────────
        // The common value may differ per key property (OWL 2 semantics), so each key
        // property is checked independently for a *shared* successor node (object) or a
        // value-equal data successor (data).
        for (class_ce, obj_props, data_props) in has_keys {
            // F-10: semantic membership instead of an exact-label lookup. The
            // key guard may be a complex class expression (`A ⊓ B`, `A ⊔ B`,
            // `owl:Thing`) whose members carry the conjuncts as separate
            // labels (E30 label semantics) — `node_satisfies_expression` is
            // the same recursive test the forward rules use, so a guard
            // satisfied by unfolding or by conjunct labels still matches.
            let members: Vec<NodeId> = (0..node_count)
                .filter(|&n| super::Tableau::node_satisfies_expression(&tableau.nodes[n], class_ce))
                .collect();
            let mut merges: Vec<(NodeId, NodeId)> = Vec::new();
            for i in 0..members.len() {
                for j in (i + 1)..members.len() {
                    let x = members[i];
                    let y = members[j];
                    if x == y {
                        continue;
                    }
                    // OWL 2 HasKey forces equality between *named* individuals
                    // only: an existential witness whose key values coincide
                    // with a named member is not merged with it (nor clashed
                    // against a recorded inequality — the key simply says
                    // nothing about the anonymous filler). W3C
                    // `New-Feature-Keys-007`: Lois's anonymous
                    // `marriedTo`-witness shared Peter's SSN, the key rule
                    // merged the witness with Peter and an absent conclusion
                    // came back "entailed".
                    if tableau.node_nominal(x).is_none() || tableau.node_nominal(y).is_none() {
                        continue;
                    }
                    // Key precondition FIRST: HasKey only forces x = y when
                    // the two members coincide on *every* key property's
                    // value. The inequality clash below must therefore be
                    // checked after `shared` — checking it before made any
                    // two known-distinct members clash (a false
                    // inconsistency whenever the key values differ).
                    let mut shared = true;
                    for p in obj_props {
                        let pname = p.to_string();
                        let sx: std::collections::HashSet<NodeId> = tableau
                            .nodes
                            .get(x)
                            .and_then(|n| n.role_successors.get(pname.as_str()))
                            .cloned()
                            .unwrap_or_default();
                        let sy: std::collections::HashSet<NodeId> = tableau
                            .nodes
                            .get(y)
                            .and_then(|n| n.role_successors.get(pname.as_str()))
                            .cloned()
                            .unwrap_or_default();
                        if sx.intersection(&sy).next().is_none() {
                            shared = false;
                            break;
                        }
                    }
                    if shared {
                        use crate::core::reasoner::datatype_validation::DatatypeValidator;
                        for d in data_props {
                            let dname = d.to_string();
                            let vx = Self::data_successor_values(tableau, x, &dname);
                            let vy = Self::data_successor_values(tableau, y, &dname);
                            // F-10: key equality is *literal value* equality
                            // (`1.0` and `1.00`^^xsd:decimal are the same
                            // key value), not label-string or lexical identity.
                            if !vx.iter().any(|a| {
                                vy.iter()
                                    .any(|b| DatatypeValidator::literal_values_equal(a, b))
                            }) {
                                shared = false;
                                break;
                            }
                        }
                    }
                    if !shared {
                        continue;
                    }
                    if tableau.are_inequal(x, y) {
                        // They coincide on all key values, yet the ontology
                        // declares them distinct → clash.
                        let clash = Clash {
                            clash_type: ClashType::ClauseViolation {
                                clause_id: "has_key_inequality".to_string(),
                                node: x,
                                description: format!(
                                    "HasKey forces nodes {x} and {y} to be equal, but they are known distinct"
                                ),
                            },
                            nodes: vec![x, y],
                            dependencies: Arc::new(DependencySet::new()),
                            explanation: format!(
                                "HasKey({class_ce:?}) merges {x} and {y}, contradicting an inequality atom"
                            ),
                        };
                        tableau.clash_detector.add_clash(clash);
                        tableau.statistics.increment_clashes();
                        changed = true;
                        continue;
                    }
                    // Nominal-avoidance: prefer the node carrying a nominal label.
                    let (survivor, away) = match (
                        tableau.node_nominal(x).is_some(),
                        tableau.node_nominal(y).is_some(),
                    ) {
                        (true, false) => (x, y),
                        (false, true) => (y, x),
                        _ => (x.min(y), x.max(y)),
                    };
                    if !merges.contains(&(survivor, away)) {
                        merges.push((survivor, away));
                    }
                }
            }
            for (survivor, away) in merges {
                if survivor == away {
                    continue;
                }
                if tableau.nodes.get(away).is_some_and(|n| n.status.clashed) {
                    continue;
                }
                Self::merge_nodes(tableau, survivor, away)?;
                log::debug!("HasKey rule: merged node {away} into {survivor} (shared key values)");
                changed = true;
            }
        }

        // ── 10. Role constraint clashes. ────────────────────────────────────────────
        // Asymmetry: A(x,y) ∧ A(y,x) ⇒ ⊥. A self-loop A(x,x) is its own reverse
        // (R(x,x) ∧ R(x,x) holds), so asymmetry also forbids self-loops — this is
        // what makes `ObjectHasSelf(R)` with an asymmetric R unsatisfiable. The
        // reverse-edge check is therefore run for *every* A-edge including
        // `from == to`.
        for a in asymmetric {
            let violating: Vec<Clash> = tableau
                .edges
                .iter()
                .filter(|e| e.role.is_role(a))
                .filter(|e| !Self::is_tbox_encoding(tableau, e.from))
                .filter(|e| !Self::is_tbox_encoding(tableau, e.to))
                .filter(|e| Self::has_edge(tableau, e.to, e.from, a))
                .map(|e| Clash {
                    clash_type: ClashType::ClauseViolation {
                        clause_id: format!("asymmetry({a})"),
                        node: e.from,
                        description: format!(
                            "Asymmetric property {a} violated: both ({}, {}) and ({}, {}) hold",
                            e.from, e.to, e.to, e.from
                        ),
                    },
                    nodes: vec![e.from, e.to],
                    dependencies: Arc::new(DependencySet::new()),
                    explanation: format!(
                        "Asymmetric object property {a} cannot hold in both directions between nodes {} and {}",
                        e.from, e.to
                    ),
                })
                .collect();
            for clash in violating {
                tableau.clash_detector.add_clash(clash);
                tableau.statistics.increment_clashes();
                changed = true;
            }
        }
        // Irreflexivity: I(x,x) ⇒ ⊥.
        for irr in irreflexive {
            let violating: Vec<Clash> = tableau
                .edges
                .iter()
                .filter(|e| e.from == e.to && e.role.is_role(irr))
                .filter(|e| !Self::is_tbox_encoding(tableau, e.from))
                .map(|e| Clash {
                    clash_type: ClashType::ClauseViolation {
                        clause_id: format!("irreflexive({irr})"),
                        node: e.from,
                        description: format!(
                            "Irreflexive property {irr} violated: self-loop ({}, {})",
                            e.from, e.to
                        ),
                    },
                    nodes: vec![e.from],
                    dependencies: Arc::new(DependencySet::new()),
                    explanation: format!(
                        "Irreflexive object property {irr} cannot relate node {0} to itself",
                        e.from
                    ),
                })
                .collect();
            for clash in violating {
                tableau.clash_detector.add_clash(clash);
                tableau.statistics.increment_clashes();
                changed = true;
            }
        }
        // Disjoint roles: P(x,y) ∧ Q(x,y) ⇒ ⊥.
        for (p, q) in disjoint_pairs {
            let p_edges: Vec<(NodeId, NodeId)> = tableau
                .edges
                .iter()
                .filter(|e| e.role.is_role(p))
                .map(|e| (e.from, e.to))
                .collect();
            for (x, y) in p_edges {
                if Self::is_tbox_encoding(tableau, x) || Self::is_tbox_encoding(tableau, y) {
                    continue;
                }
                if Self::has_edge(tableau, x, y, q) {
                    let clash = Clash {
                        clash_type: ClashType::ClauseViolation {
                            clause_id: format!("disjoint_roles({p},{q})"),
                            node: x,
                            description: format!(
                                "Disjoint object properties {p} and {q} both hold between nodes {x} and {y}"
                            ),
                        },
                        nodes: vec![x, y],
                        dependencies: Arc::new(DependencySet::new()),
                        explanation: format!(
                            "DisjointObjectProperties({p},{q}) violated: both edges ({x},{y}) hold"
                        ),
                    };
                    tableau.clash_detector.add_clash(clash);
                    tableau.statistics.increment_clashes();
                    changed = true;
                }
            }
        }
        // Negative assertions: an edge that was asserted to not exist, or a collapse of the
        // two (forced-distinct) individuals into one node.
        let negs: Vec<(String, String, String)> = tableau.negative_object_assertions.clone();
        for (p, src_name, tgt_name) in negs {
            let a = tableau.individual_map.get(&src_name).copied();
            let b = tableau.individual_map.get(&tgt_name).copied();
            match (a, b) {
                // NB: coinciding endpoints are *not* a violation. A negative
                // property assertion `¬P(a,b)` only forbids the *edge* — it
                // never asserts `a ≠ b` (even `¬P(a,a)` merely forbids a
                // self-loop). Reading the shared endpoint as an inequality made
                // `¬likes(Peter, Peter)` alone report an empty ontology
                // inconsistent — the same false positive B5 reverted on the
                // core.rs instance path; the edge-existence arm below covers
                // every real violation, merged names and self-loops included.
                (Some(a), Some(b)) if Self::has_edge(tableau, a, b, &p) => {
                    let clash = Clash {
                        clash_type: ClashType::ClauseViolation {
                            clause_id: format!("negative_assertion({p})"),
                            node: a,
                            description: format!(
                                "NegativeObjectPropertyAssertion(¬{p}, {src_name}, {tgt_name}) violated: edge exists"
                            ),
                        },
                        nodes: vec![a, b],
                        dependencies: Arc::new(DependencySet::new()),
                        explanation: format!(
                            "¬{p}({src_name}, {tgt_name}) was asserted but the edge {p} was derived"
                        ),
                    };
                    tableau.clash_detector.add_clash(clash);
                    tableau.statistics.increment_clashes();
                    changed = true;
                }
                _ => {}
            }
        }

        Ok(changed)
    }

    /// Whether an edge `from --role--> to` already exists in the tableau.
    fn has_edge(tableau: &super::Tableau, from: NodeId, to: NodeId, role: &str) -> bool {
        tableau
            .nodes
            .get(from)
            .and_then(|n| n.role_successors.get(role))
            .is_some_and(|succs| succs.contains(&to))
    }

    /// Add `from --role--> to` unless it already exists, propagating `∀R.C` fillers and
    /// re-queuing any `≤n R` constraint. Returns `true` if the edge was newly created.
    fn ensure_edge(
        tableau: &mut super::Tableau,
        from: NodeId,
        to: NodeId,
        role: &str,
    ) -> Result<bool> {
        if from >= tableau.nodes.len() || to >= tableau.nodes.len() {
            return Ok(false);
        }
        if Self::has_edge(tableau, from, to, role) {
            return Ok(false);
        }
        let role_label = RoleLabel::Atomic(role.to_string());
        tableau.add_edge(from, to, role_label)?;

        // Propagate any ∀R.X already on the source to the new successor (mirrors the
        // SOME rule) so universal restrictions remain satisfied by role-closure edges.
        let all_fillers: Vec<ClassExpression> = tableau
            .nodes
            .get(from)
            .map(|n| {
                n.concepts
                    .iter()
                    .filter_map(|c| {
                        if let ConceptLabel::Complex(expr) = c
                            && let ClassExpression::ObjectAllValuesFrom {
                                property: p,
                                filler: f,
                            } = &**expr
                            && Self::prop_matches_role(p, role)
                        {
                            return Some(*f.clone());
                        }
                        None
                    })
                    .collect()
            })
            .unwrap_or_default();
        for filler in all_fillers {
            if Self::add_concept_dedup(tableau, to, &filler)? {
                // continue; queueing happens inside add_concept_dedup
            }
        }

        // Re-queue ≤n/ =n rules for the role so excess successors are merged/clashed.
        Self::re_queue_max_rules_for_role(tableau, from, role)?;

        Ok(true)
    }

    /// Add a complex class expression to a node if not already present. `add_concept_to_node`
    /// queues its expansion rules (workstream A6 — single queueing path). Returns `true` if
    /// it was newly added.
    fn add_concept_dedup(
        tableau: &mut super::Tableau,
        node: NodeId,
        concept: &ClassExpression,
    ) -> Result<bool> {
        let label = ConceptLabel::Complex(Box::new(concept.clone()));
        let present = tableau
            .nodes
            .get(node)
            .is_some_and(|n| n.concepts.contains(&label));
        if present {
            return Ok(false);
        }
        tableau.add_concept_to_node(node, label)?;
        Ok(true)
    }

    /// Apply complex role inclusion axioms (property chains) of arbitrary length:
    /// `R1∘…∘Rn ⊑ S`. For every path `x0 -R1-> x1 -R2-> … -Rn-> xn` an `S(x0, xn)` edge
    /// is derived. Length-1 chains are treated as plain role inclusions and are handled by
    /// the inclusions pass; here we require `n ≥ 2`.
    fn apply_property_chains(
        tableau: &mut super::Tableau,
        chains: &[(Vec<String>, String)],
    ) -> Result<bool> {
        let mut changed = false;
        for (chain, super_name) in chains {
            if chain.len() < 2 {
                continue;
            }
            // frontier: (current node, depth reached, path start node)
            let mut frontier: Vec<(NodeId, usize, NodeId)> = Vec::new();
            for edge in &tableau.edges {
                if edge.role.is_role(&chain[0]) {
                    frontier.push((edge.to, 1, edge.from));
                }
            }
            let mut depth = 1usize;
            while depth < chain.len() {
                let role = &chain[depth];
                let mut next: Vec<(NodeId, usize, NodeId)> = Vec::new();
                for (cur, d, start) in &frontier {
                    for edge in &tableau.edges {
                        if edge.from == *cur && edge.role.is_role(role) {
                            next.push((edge.to, d + 1, *start));
                        }
                    }
                }
                frontier = next;
                depth += 1;
            }
            for (end, _, start) in frontier {
                if Self::ensure_edge(tableau, start, end, super_name)? {
                    changed = true;
                }
            }
        }
        Ok(changed)
    }

    /// The value labels of the data successors of `node` for data role `role`.
    ///
    /// F-10: data successors carry [`ConceptLabel::DataValue`] literals — not
    /// `Nominal` labels — so the old `Nominal`-only scan always returned an
    /// empty set and data keys never merged. Values are returned as
    /// [`crate::ontology::Literal`]s for a pairwise *value* comparison
    /// ([`DatatypeValidator::literal_values_equal`]); a stray `Nominal` label
    /// is kept as an untyped literal so it still participates.
    fn data_successor_values(
        tableau: &super::Tableau,
        node: NodeId,
        role: &str,
    ) -> Vec<crate::ontology::Literal> {
        let mut out = Vec::new();
        if let Some(n) = tableau.nodes.get(node)
            && let Some(succs) = n.role_successors.get(role)
        {
            for s in succs {
                if let Some(sn) = tableau.nodes.get(*s) {
                    for c in &sn.concepts {
                        match c {
                            ConceptLabel::DataValue(v) => out.push(v.clone()),
                            ConceptLabel::Nominal(name) => {
                                out.push(crate::ontology::Literal::new(name.clone()));
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        out
    }

    /// Pick the preferred survivor of a forced equality merge of `u` and `v`:
    /// the node carrying a nominal label wins (nominal-avoidance); otherwise the smaller id.
    fn preferred_survivor(tableau: &super::Tableau, u: NodeId, v: NodeId) -> (NodeId, NodeId) {
        match (
            tableau.node_nominal(u).is_some(),
            tableau.node_nominal(v).is_some(),
        ) {
            (true, false) => (u, v),
            (false, true) => (v, u),
            _ => (u.min(v), u.max(v)),
        }
    }

    /// The two possible survivor orderings of a forced merge of `u` and `v`, so backtracking
    /// over a [`super::Choice::FunctionalMerge`] can retry the alternative survivor.
    fn merge_orderings(tableau: &super::Tableau, u: NodeId, v: NodeId) -> Vec<(NodeId, NodeId)> {
        let (survivor, away) = Self::preferred_survivor(tableau, u, v);
        vec![(survivor, away), (away, survivor)]
    }

    /// Merge two nodes forced equal by a functional / inverse-functional / `HasKey` rule.
    ///
    /// Registers a clash when the pair is already known distinct (an inequality atom) — the
    /// ontology asserts `a ≠ b` yet the `RBox` forces `a = b`. Otherwise pushes a
    /// [`super::Choice::FunctionalMerge`] choice point (so backtracking may retry the other
    /// survivor ordering) and performs the merge via the A3 `merge_nodes` machinery.
    ///
    /// Returns `Ok(true)` if a merge was performed, `Ok(false)` if the pair was already the
    /// same node, and `Ok(true)` with a clash registered for the inequal case.
    fn merge_forced_equal_pair(
        tableau: &mut super::Tableau,
        role_desc: &str,
        u: NodeId,
        v: NodeId,
    ) -> Result<bool> {
        if u == v {
            return Ok(false);
        }
        if tableau.are_inequal(u, v) {
            let clash = Clash {
                clash_type: ClashType::ClauseViolation {
                    clause_id: format!("forced_equality({role_desc})"),
                    node: u,
                    description: format!(
                        "{role_desc} forces nodes {u} and {v} to be equal, but they are declared different"
                    ),
                },
                nodes: vec![u, v],
                dependencies: Arc::new(DependencySet::new()),
                explanation: format!(
                    "{role_desc} forces {u} = {v} but an inequality atom says {u} ≠ {v}"
                ),
            };
            tableau.clash_detector.add_clash(clash);
            tableau.statistics.increment_clashes();
            log::warn!("Forced-equality clash at nodes {u}/{v}: {role_desc} requires equality");
            return Ok(true);
        }

        let candidates = Self::merge_orderings(tableau, u, v);
        let saved_state = Self::snapshot_state(tableau);
        let backtrack_point = super::BacktrackPoint {
            id: tableau.backtrack_stack.len(),
            node_id: u,
            choice: super::Choice::FunctionalMerge {
                candidates: candidates.clone(),
                tried: 0,
            },
            saved_state,
            dependencies: Arc::new(DependencySet::new()),
        };
        tableau.backtrack_stack.push(backtrack_point);

        let (survivor, away) = candidates[0];
        Self::merge_nodes(tableau, survivor, away)?;
        log::debug!("Forced-equality rule ({role_desc}): merged node {away} into {survivor}");
        Ok(true)
    }

    /// Per-source bucket of the edge indices whose role matches `role`
    /// (`out[from] = [edge, …]`), built in a **single** pass over the edge list.
    ///
    /// **Phase G.** `merge_forced_equal_successors` used to rebuild `live` by walking
    /// *every* edge once **per node** — `O(nodes × edges)` per functional role per
    /// expansion iteration, measured at 49 % of the `…-miscellaneous-001` profile.
    /// This bucket costs one `O(edges)` pass per sweep instead; the successor
    /// criterion itself (`e.from == n && e.role.is_role(role)`) is evaluated here
    /// and nowhere else, so the `live` vectors a node sees are element-wise — and,
    /// after `sort_unstable` + `dedup`, order-wise — identical to before.
    ///
    /// Edge *indices* (not `to` values) are stored so a redirect that only rewrites
    /// `to` cannot be read stale: the value is fetched from `tableau.edges` at read
    /// time. The bucket itself is rebuilt whenever a merge inside the sweep has
    /// redirected the edge list (see the `stale` flag in the callers).
    fn edges_by_source(tableau: &super::Tableau, role: &str) -> Vec<Vec<usize>> {
        let mut buckets: Vec<Vec<usize>> = vec![Vec::new(); tableau.nodes.len()];
        for (idx, e) in tableau.edges.iter().enumerate() {
            if e.role.is_role(role)
                && let Some(bucket) = buckets.get_mut(e.from)
            {
                bucket.push(idx);
            }
        }
        buckets
    }

    /// Mirror of [`Self::edges_by_source`] for the inverse-functional sweep:
    /// `in[to] = [edge, …]` for edges whose role matches `role`.
    fn edges_by_target(tableau: &super::Tableau, role: &str) -> Vec<Vec<usize>> {
        let mut buckets: Vec<Vec<usize>> = vec![Vec::new(); tableau.nodes.len()];
        for (idx, e) in tableau.edges.iter().enumerate() {
            if e.role.is_role(role)
                && let Some(bucket) = buckets.get_mut(e.to)
            {
                bucket.push(idx);
            }
        }
        buckets
    }

    /// R2 — sound, recursive under-approximation of class-expression
    /// disjointness, used only by the E36 Root-pair check. `false` means
    /// "unknown", never a clash; the full tableau is deliberately NOT called
    /// from here (no recursion into consistency). Depth is capped at 32 and a
    /// visited `(pointer-pair)` guard prevents repeated work.
    ///
    /// Rules, in order (each is sound in OWL 2 DL):
    /// 1. Syntactic equality ⇒ false. A concept need not be disjoint from
    ///    itself; claiming otherwise would require proving it unsatisfiable,
    ///    which this predicate does not do.
    /// 2. `owl:Nothing` (or `¬owl:Thing`) on either side ⇒ true. The bottom
    ///    concept has an empty extension in every interpretation.
    /// 3. Named vs named ⇒ the declared [`DisjointnessMap`] only. It is built
    ///    from `DisjointClasses`/`DisjointUnion`, so a `true` is entailed by the
    ///    ontology; no IRI-string difference is used.
    /// 4. Intersection on either side ⇒ true if ANY conjunct is provably
    ///    disjoint from the other side. `A ⊓ B ⊆ A`, so a witness in `A ⊓ B`
    ///    would also be in the disjoint conjunct.
    /// 5. Union on either side ⇒ true only if EVERY disjunct is provably
    ///    disjoint from the other side. `C ⊔ D` is the union of its extensions;
    ///    a single overlapping disjunct admits a common witness.
    /// 6. Complement `¬C` vs `D` ⇒ true iff `C` and `D` are syntactically equal
    ///    (the OWL complement is set complement). The optional declared
    ///    `SubClassOf(D, C)` shortcut is deliberately omitted: it would need a
    ///    subsumption walk, so this predicate abstains instead.
    /// 7. `{a}` vs `{b}` ⇒ true only for an explicit `DifferentIndividuals`
    ///    axiom or a tableau inequality between their nodes. OWL has no unique
    ///    name assumption: distinct IRIs may denote one object.
    /// 8. `{a}` vs named `C` ⇒ true only if the ontology/tableau explicitly
    ///    asserts `¬C(a)` (a complement label/assertion) or a class `D` declared
    ///    disjoint with `C` holds for `a`. Both entail `a ∉ C`.
    /// 9. Existential/universal/cardinality fillers ⇒ abstain. Two
    ///    restrictions on the same role may share a witness; no simple
    ///    syntactic rule is sound here.
    /// 10. Any other constructor ⇒ abstain (incompleteness, never unsoundness).
    fn provably_disjoint(
        a: &ClassExpression,
        b: &ClassExpression,
        tableau: &super::Tableau,
        disjointness: &super::disjointness::DisjointnessMap,
    ) -> bool {
        use std::collections::HashSet;
        let mut visited = HashSet::new();
        Self::provably_disjoint_rec(a, b, tableau, disjointness, 0, &mut visited)
    }

    fn provably_disjoint_rec(
        a: &ClassExpression,
        b: &ClassExpression,
        tableau: &super::Tableau,
        disjointness: &super::disjointness::DisjointnessMap,
        depth: usize,
        visited: &mut std::collections::HashSet<(usize, usize)>,
    ) -> bool {
        const MAX_PROOF_DEPTH: usize = 32;
        if depth > MAX_PROOF_DEPTH {
            return false;
        }
        // Rule 1 — syntactic equality (see the rules above).
        if a == b {
            return false;
        }
        // Structural expressions are trees; the pointer pair is only a
        // memoisation key for repeated sub-probes, never a semantic identity.
        let pa = std::ptr::from_ref(a) as usize;
        let pb = std::ptr::from_ref(b) as usize;
        let key = if pa <= pb { (pa, pb) } else { (pb, pa) };
        if !visited.insert(key) {
            return false;
        }
        // Rule 2 — bottom concept.
        if Self::is_bottom_expression(a) || Self::is_bottom_expression(b) {
            return true;
        }
        // Rule 3 — declared named disjointness (unchanged E36 path).
        if let (ClassExpression::Class(left), ClassExpression::Class(right)) = (a, b) {
            use super::equivalence::ConceptId;
            return disjointness.are_disjoint(
                &ConceptId(left.iri.to_string()),
                &ConceptId(right.iri.to_string()),
            );
        }
        let mut recurse = |x: &ClassExpression, y: &ClassExpression| {
            Self::provably_disjoint_rec(x, y, tableau, disjointness, depth + 1, visited)
        };
        // Rule 4 — intersection: any disjoint conjunct suffices.
        if let ClassExpression::ObjectIntersectionOf(ops) = a
            && ops.iter().any(|op| recurse(op, b))
        {
            return true;
        }
        if let ClassExpression::ObjectIntersectionOf(ops) = b
            && ops.iter().any(|op| recurse(a, op))
        {
            return true;
        }
        // Rule 5 — union: every disjunct must be disjoint.
        if let ClassExpression::ObjectUnionOf(ops) = a
            && !ops.is_empty()
            && ops.iter().all(|op| recurse(op, b))
        {
            return true;
        }
        if let ClassExpression::ObjectUnionOf(ops) = b
            && !ops.is_empty()
            && ops.iter().all(|op| recurse(a, op))
        {
            return true;
        }
        // Rule 6 — syntactic complement (no subsumption walk: abstain).
        if let ClassExpression::ObjectComplementOf(inner) = a
            && inner.as_ref() == b
        {
            return true;
        }
        if let ClassExpression::ObjectComplementOf(inner) = b
            && inner.as_ref() == a
        {
            return true;
        }
        // Rule 7 — nominals with explicit differentness only.
        if let (Some(x), Some(y)) = (Self::single_nominal(a), Self::single_nominal(b))
            && Self::nominals_provably_distinct(x, y, tableau)
        {
            return true;
        }
        // Rule 8 — nominal vs named class with an explicit exclusion.
        if let Some(x) = Self::single_nominal(a)
            && matches!(b, ClassExpression::Class(_))
            && Self::nominal_excludes_named(x, b, tableau, disjointness)
        {
            return true;
        }
        if let Some(y) = Self::single_nominal(b)
            && matches!(a, ClassExpression::Class(_))
            && Self::nominal_excludes_named(y, a, tableau, disjointness)
        {
            return true;
        }
        // Rules 9 and 10 — restrictions and unknown constructors: abstain.
        false
    }

    /// `owl:Nothing` and its equivalent `¬owl:Thing` are the bottom concept.
    fn is_bottom_expression(expr: &ClassExpression) -> bool {
        match expr {
            ClassExpression::Class(c) => c.is_nothing(),
            ClassExpression::ObjectComplementOf(inner) => {
                matches!(&**inner, ClassExpression::Class(c) if c.is_thing())
            }
            _ => false,
        }
    }

    /// R3: `∃R.⊥ ≡ ⊥` and `≥n R.⊥ ≡ ⊥` for every `n ≥ 1` — the required
    /// successor has no possible filler. `∀R.⊥` and `≥0 R.⊥` are deliberately
    /// excluded (both are satisfiable with no `R`-successor).
    fn is_empty_successor_expression(expr: &ClassExpression) -> bool {
        match expr {
            ClassExpression::ObjectSomeValuesFrom { filler, .. } => {
                Self::is_bottom_expression(filler)
            }
            ClassExpression::ObjectMinCardinality {
                cardinality,
                filler,
                ..
            } => *cardinality >= 1 && Self::is_bottom_expression(filler),
            _ => false,
        }
    }

    /// The one-element `ObjectOneOf` shape is a nominal. Multi-element oneOf
    /// is a union of nominals (handled by the union rule, not as a single name).
    fn single_nominal(expr: &ClassExpression) -> Option<&crate::ontology::Individual> {
        match expr {
            ClassExpression::ObjectOneOf(members) if members.len() == 1 => members.first(),
            _ => None,
        }
    }

    /// Rule 7 source: tableau `inequalities` (seeded from `DifferentIndividuals`)
    /// or an explicit `DifferentIndividuals` axiom. Never IRI difference.
    fn nominals_provably_distinct(
        x: &crate::ontology::Individual,
        y: &crate::ontology::Individual,
        tableau: &super::Tableau,
    ) -> bool {
        use crate::ontology::Axiom;
        let xk = x.to_string();
        let yk = y.to_string();
        if xk == yk {
            return false;
        }
        if let (Some(&xi), Some(&yi)) = (
            tableau.individual_map.get(&xk),
            tableau.individual_map.get(&yk),
        ) && tableau.are_inequal(xi, yi)
        {
            return true;
        }
        tableau.ontology.axioms().iter().any(|ax| {
            let Axiom::DifferentIndividuals(diff) = ax else {
                return false;
            };
            diff.individuals.iter().any(|i| i.to_string() == xk)
                && diff.individuals.iter().any(|i| i.to_string() == yk)
        })
    }

    /// Rule 8 sources: an explicit `¬C(a)` class assertion / negated label, or
    /// membership of `a` in a class declared disjoint with `C`. Both prove
    /// `a ∉ C`; everything else abstains.
    fn nominal_excludes_named(
        x: &crate::ontology::Individual,
        named: &ClassExpression,
        tableau: &super::Tableau,
        disjointness: &super::disjointness::DisjointnessMap,
    ) -> bool {
        use super::equivalence::ConceptId;
        use crate::ontology::Axiom;
        let ClassExpression::Class(c) = named else {
            return false;
        };
        let c_id = ConceptId(c.iri.to_string());
        let c_iri = c.iri.to_string();
        let excludes = |expr: &ClassExpression| -> bool {
            matches!(expr, ClassExpression::ObjectComplementOf(inner) if inner.as_ref() == named)
                || matches!(expr, ClassExpression::Class(d)
                    if disjointness.are_disjoint(&ConceptId(d.iri.to_string()), &c_id))
        };
        let xk = x.to_string();
        if let Some(&id) = tableau.individual_map.get(&xk)
            && let Some(node) = tableau.nodes.get(id)
        {
            for label in &node.concepts {
                match label {
                    ConceptLabel::NegatedAtomic(iri) if *iri == c_iri => return true,
                    ConceptLabel::Atomic(iri)
                        if disjointness.are_disjoint(&ConceptId(iri.clone()), &c_id) =>
                    {
                        return true;
                    }
                    ConceptLabel::Complex(expr) if excludes(expr.as_ref()) => return true,
                    _ => {}
                }
            }
        }
        tableau.ontology.axioms().iter().any(|ax| {
            let Axiom::ClassAssertion(ca) = ax else {
                return false;
            };
            ca.individual.to_string() == xk && excludes(&ca.class)
        })
    }

    /// E36 — TBox-only functional/disjointness check on the virtual `Root`.
    ///
    /// E34 made `Root` exempt from functional *merging*: its successors are
    /// GCI-encoding artifacts, not an individual's property values, and merging
    /// them produced a false `INCONSISTENT` (SMOL witness). That exemption is
    /// kept. But a GCI `⊤ ⊑ ∃R.C` is a real constraint on every individual: when
    /// `R` is functional, two such GCIs with *provably disjoint* fillers have no
    /// model. The tableau materialises no `Root` successor nodes for these GCIs
    /// (there is no ABox individual to carry `owl:Thing`), so the check reads the
    /// Root's encoding labels `Thing ⊓ ¬∃R.C` directly — those fillers are the
    /// Root's conceptual `R`-successors — and raises a concept clash without
    /// merging or equalising anything.
    ///
    /// Disjointness is decided by [`Self::provably_disjoint`] (declared named
    /// pairs plus the sound complex rules). Distinct nominal IRIs are **not**
    /// disjoint without an explicit inequality: OWL has no unique-name
    /// assumption, so the E34 `∃p.{a}` / `∃p.{b}` witnesses (and the E36 nominal
    /// control) stay consistent. Non-`Thing` antecedents are deliberately
    /// excluded: an empty named class imposes no existence requirement.
    ///
    /// `inverse = true` covers the Root analogue for inverse-functional roles:
    /// `⊤ ⊑ ∃inv(p).A` / `∃inv(p).B` describe incoming `p`-predecessors. The same
    /// predicate is used on both paths.
    fn check_root_functional_disjoint_gcis(
        tableau: &mut super::Tableau,
        role: &str,
        inverse: bool,
    ) -> Result<bool> {
        // Idempotent: the branch is already closed once a Root clash exists.
        if !tableau.clash_detector.clashes_for_node(0).is_empty() {
            return Ok(false);
        }
        let wanted = if inverse {
            format!("inv({role})")
        } else {
            role.to_string()
        };
        let fillers: Vec<ClassExpression> = {
            let Some(root) = tableau.nodes.first() else {
                return Ok(false);
            };
            if root.node_type != NodeType::Root {
                return Ok(false);
            }
            let thing = crate::ontology::vocabulary::owl::THING;
            let mut found: Vec<ClassExpression> = Vec::new();
            for label in &root.concepts {
                let ConceptLabel::Complex(expr) = label else {
                    continue;
                };
                let ClassExpression::ObjectIntersectionOf(operands) = &**expr else {
                    continue;
                };
                if !operands
                    .iter()
                    .any(|op| matches!(op, ClassExpression::Class(c) if c.iri.as_str() == thing))
                {
                    continue;
                }
                for op in operands {
                    let ClassExpression::ObjectComplementOf(inner) = op else {
                        continue;
                    };
                    let ClassExpression::ObjectSomeValuesFrom { property, filler } = &**inner
                    else {
                        continue;
                    };
                    if property.to_string() == wanted && !found.contains(filler.as_ref()) {
                        found.push((**filler).clone());
                    }
                }
            }
            found
        };
        if fillers.len() < 2 {
            return Ok(false);
        }
        // Own the result so the immutable `clause_checker` borrow ends before
        // the clash is registered.
        let clash_pair = {
            use super::equivalence::ConceptId;
            // Rules 2/4/5/6/7 need no declared disjointness at all; an absent
            // clause-checker map therefore means "empty map", not "no check".
            // An empty map makes the named-pair rule abstain (never a clash).
            let empty_map = super::disjointness::DisjointnessMap::new();
            let disjointness = tableau
                .clause_checker
                .as_ref()
                .and_then(|checker| checker.disjointness_map())
                .unwrap_or(&empty_map);
            let mut pair = None;
            'pairs: for i in 0..fillers.len() {
                for j in (i + 1)..fillers.len() {
                    if Self::provably_disjoint(&fillers[i], &fillers[j], tableau, disjointness) {
                        pair = Some((
                            ConceptId::from_class_expression(&fillers[i]).0,
                            ConceptId::from_class_expression(&fillers[j]).0,
                        ));
                        break 'pairs;
                    }
                }
            }
            pair
        };
        let Some((left, right)) = clash_pair else {
            return Ok(false);
        };
        let clash = Clash {
            clash_type: ClashType::Concept {
                concept: format!("{left} ⊥ {right}"),
                node: 0,
            },
            nodes: vec![0],
            dependencies: Arc::new(DependencySet::new()),
            explanation: format!(
                "Root TBox GCI witnesses for functional {wanted} have disjoint fillers {left} and {right} (no model for ⊤ ⊑ ∃R.left ⊓ ∃R.right)"
            ),
        };
        tableau.clash_detector.add_clash(clash);
        tableau.statistics.increment_clashes();
        log::warn!("E36 Root functional/disjointness clash: {left} ⊥ {right} for {wanted}");
        Ok(true)
    }

    /// Enforce a functional object property `role`: merge every pair of `role`-successors of
    /// a shared source node. Iterates until each source has ≤ 1 live successor.
    fn merge_forced_equal_successors(tableau: &mut super::Tableau, role: &str) -> Result<bool> {
        let mut changed = false;
        let node_count = tableau.nodes.len();
        // Phase G: one edge pass for the whole sweep; `stale` re-buckets it after any
        // successful pair merge (a merge redirects the edge list). See
        // [`Self::edges_by_source`].
        let mut buckets = Self::edges_by_source(tableau, role);
        let mut stale = false;
        for n in 0..node_count {
            if tableau.nodes[n].status.clashed {
                continue;
            }
            // The Root node is the virtual TBox encoding, not an individual
            // (see `resolve_max_cardinality`): the witnesses a GCI materialises
            // there are not an individual's property values, so a functional
            // property must not merge/clash them.
            if tableau.nodes[n].node_type == NodeType::Root {
                continue;
            }
            loop {
                if stale {
                    buckets = Self::edges_by_source(tableau, role);
                    stale = false;
                }
                // Edge scan, not the `role_successors` index: a merge
                // redirects the *edge list* immediately but the survivor's
                // successor index never inherited the merged-away node's
                // outgoing entries (see the data-only inheritance note in
                // `merge_nodes_inner`). Reading the index here made the
                // functional sweep blind to a survivor's second successor —
                // W3C `owl2-rl-rules-fp-differentFrom`: after
                // `SameIndividual(Y1,Y2)` the survivor's two fp-edges were
                // invisible, the forced-equality never fired and an absent
                // conclusion came back "entailed". The edge list is the
                // always-correct source.
                let mut live: Vec<NodeId> = buckets
                    .get(n)
                    .map(Vec::as_slice)
                    .unwrap_or_default()
                    .iter()
                    .map(|&idx| tableau.edges[idx].to)
                    .filter(|&g| tableau.nodes.get(g).is_some_and(|x| !x.status.clashed))
                    .filter(|&g| !Self::is_tbox_encoding(tableau, g))
                    .collect();
                // Duplicate *edges* behind a merge must not count as a
                // second successor.
                live.sort_unstable();
                live.dedup();
                if live.len() <= 1 {
                    break;
                }
                let mut merged = false;
                'pairs: for i in 0..live.len() {
                    for j in (i + 1)..live.len() {
                        let clashes_before = tableau.clash_detector.clash_count();
                        if Self::merge_forced_equal_pair(
                            tableau,
                            &format!("functional({role})"),
                            live[i],
                            live[j],
                        )? {
                            if tableau.clash_detector.clash_count() > clashes_before {
                                // A clash was registered (forced equality vs. inequality);
                                // stop this node immediately to avoid re-registering it.
                                return Ok(true);
                            }
                            changed = true;
                            merged = true;
                            stale = true; // the merge redirected edges: re-bucket
                            break 'pairs;
                        }
                    }
                }
                if !merged {
                    // More than one live successor but no pair could be merged: every pair is
                    // known distinct, so functionality is violated.
                    let clash = Clash {
                        clash_type: ClashType::Functionality {
                            role: RoleLabel::Atomic(role.to_string()),
                            node: n,
                            individuals: live.clone(),
                        },
                        nodes: live.clone(),
                        dependencies: Arc::new(DependencySet::new()),
                        explanation: format!(
                            "Functional property {role} at node {n} has {} pairwise-distinct successors",
                            live.len()
                        ),
                    };
                    tableau.clash_detector.add_clash(clash);
                    tableau.statistics.increment_clashes();
                    log::warn!(
                        "Functional clash at node {n}: {role} has {} non-mergeable successors",
                        live.len()
                    );
                    return Ok(true);
                }
            }
        }
        Ok(changed)
    }

    /// Enforce an inverse-functional object property `role`: merge every pair of
    /// `role`-predecessors of a shared target node.
    fn merge_forced_equal_predecessors(tableau: &mut super::Tableau, role: &str) -> Result<bool> {
        let mut changed = false;
        let mut targets: Vec<NodeId> = Vec::new();
        {
            let mut seen = std::collections::HashSet::new();
            for edge in &tableau.edges {
                if edge.role.is_role(role) && seen.insert(edge.to) {
                    targets.push(edge.to);
                }
            }
        }
        // Phase G: one edge pass for the whole sweep (see [`Self::edges_by_target`]).
        let mut buckets = Self::edges_by_target(tableau, role);
        let mut stale = false;
        for t in targets {
            if tableau.nodes[t].status.clashed {
                continue;
            }
            // The Root node is the virtual TBox encoding, not an individual:
            // inverse-functional enforcement on it would count GCI witnesses as
            // real predecessors.
            if tableau.nodes[t].node_type == NodeType::Root {
                continue;
            }
            loop {
                if stale {
                    buckets = Self::edges_by_target(tableau, role);
                    stale = false;
                }
                let mut live: Vec<NodeId> = buckets
                    .get(t)
                    .map(Vec::as_slice)
                    .unwrap_or_default()
                    .iter()
                    .map(|&idx| tableau.edges[idx].from)
                    .filter(|&g| tableau.nodes.get(g).is_some_and(|x| !x.status.clashed))
                    .filter(|&g| !Self::is_tbox_encoding(tableau, g))
                    .collect();
                // Merge redirects may leave duplicate edges (two sources redirected onto the
                // same survivor) — deduplicate so the same node is not counted twice.
                live.sort_unstable();
                live.dedup();
                if live.len() <= 1 {
                    break;
                }
                let mut merged = false;
                'pairs: for i in 0..live.len() {
                    for j in (i + 1)..live.len() {
                        let clashes_before = tableau.clash_detector.clash_count();
                        if Self::merge_forced_equal_pair(
                            tableau,
                            &format!("inverse_functional({role})"),
                            live[i],
                            live[j],
                        )? {
                            if tableau.clash_detector.clash_count() > clashes_before {
                                return Ok(true);
                            }
                            changed = true;
                            merged = true;
                            stale = true; // the merge redirected edges: re-bucket
                            break 'pairs;
                        }
                    }
                }
                if !merged {
                    let clash = Clash {
                        clash_type: ClashType::Functionality {
                            role: RoleLabel::Atomic(format!("inv({role})")),
                            node: t,
                            individuals: live.clone(),
                        },
                        nodes: live.clone(),
                        dependencies: Arc::new(DependencySet::new()),
                        explanation: format!(
                            "Inverse-functional property {role} at target {t} has {} pairwise-distinct sources",
                            live.len()
                        ),
                    };
                    tableau.clash_detector.add_clash(clash);
                    tableau.statistics.increment_clashes();
                    log::warn!(
                        "Inverse-functional clash at node {t}: {role} has {} non-mergeable sources",
                        live.len()
                    );
                    return Ok(true);
                }
            }
        }
        Ok(changed)
    }

    /// Enforce `FunctionalDataProperty(role)`: register a datatype clash at every node
    /// that has two data successors for `role` carrying *value-distinct* literals.
    ///
    /// Data successors are never merged (they denote literal values, not individuals),
    /// so functionality over a data property is decided by clashing instead of by the
    /// forced-equality merge used for object properties. Returns `Ok(true)` when at
    /// least one clash was registered, so the caller re-enters the expansion loop and
    /// clash detection / backtracking see it.
    fn check_functional_data_property(tableau: &mut super::Tableau, role: &str) -> Result<bool> {
        use crate::core::reasoner::datatype_validation::DatatypeValidator;

        let mut changed = false;
        let node_count = tableau.nodes.len();
        for n in 0..node_count {
            if tableau.nodes[n].status.clashed {
                continue;
            }
            // The Root node is the virtual TBox encoding, not an individual:
            // data values a GCI materialises there are not an individual's
            // functional-property values.
            if tableau.nodes[n].node_type == NodeType::Root {
                continue;
            }
            // (successor, literal) pairs of *concrete* values, collected first so the
            // clash registration below can borrow the tableau mutably. Sorted by node id
            // so the reported pair is deterministic.
            let mut values: Vec<(NodeId, crate::ontology::Literal)> = Vec::new();
            if let Some(succs) = tableau.nodes[n].role_successors.get(role) {
                let mut successors: Vec<NodeId> = succs.iter().copied().collect();
                successors.sort_unstable();
                for s in successors {
                    if let Some(lit) = tableau.nodes.get(s).and_then(Self::data_value_of) {
                        values.push((s, lit.clone()));
                    }
                }
            }
            let mut node_clashed = false;
            for i in 0..values.len() {
                for j in (i + 1)..values.len() {
                    if DatatypeValidator::literal_values_equal(&values[i].1, &values[j].1) {
                        continue;
                    }
                    Self::add_datatype_clash(
                        tableau,
                        n,
                        format!(
                            "FunctionalDataProperty({role}) violated at node {n}: values \
                             {} (data node {}) and {} (data node {}) are distinct",
                            values[i].1, values[i].0, values[j].1, values[j].0
                        ),
                    );
                    changed = true;
                    node_clashed = true;
                    break;
                }
                if node_clashed {
                    break;
                }
            }
        }
        Ok(changed)
    }

    /// Whether a data-property edge `role` *implies* the data property `sup`
    /// (`role == sup`, or `role ⊑ … ⊑ sup` over `RBoxCache::data_inclusions`,
    /// which holds both directions for `EquivalentDataProperties`).
    ///
    /// Used by the F-03 negative-data-assertion sweep: `¬P(a, v)` is violated by
    /// `r(a, v)` exactly when `r` implies `P`. The inclusion lists are tiny (one
    /// entry per `SubDataPropertyOf` / `EquivalentDataProperties` pair) and the
    /// helper is only reached when a negative data assertion exists, so the
    /// breadth-first walk costs nothing in the common case.
    fn data_role_implies(inclusions: &[(String, String)], role: &str, sup: &str) -> bool {
        if role == sup {
            return true;
        }
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
        let mut frontier: Vec<&str> = vec![role];
        while let Some(current) = frontier.pop() {
            for (sub, s) in inclusions {
                if sub == current && seen.insert(s.as_str()) {
                    if s == sup {
                        return true;
                    }
                    frontier.push(s);
                }
            }
        }
        false
    }

    /// Check whether the current tableau violates any DL clause that (a) has an empty head
    /// (a contradiction) and (b) contains at least one binary (role) atom. Such clauses are
    /// evaluated at the tableau level — against the edge set — because their body atoms
    /// range over node pairs. Returns `true` if a violation was turned into a clash.
    ///
    /// This is the generic safety net for role clauses that the dedicated `RBox` rules do not
    /// cover (e.g. SWRL-derived constraints or future clause compilations); the primary `RBox`
    /// enforcement lives in [`Self::apply_role_rules`].
    /// Fingerprint of the identity state the ground equality constraints resolve
    /// against: every node's `label_version` (the nominal labelling — the same
    /// "bumped on every `concepts` mutation" invariant the Phase-A signature cache
    /// and Phase-E clause gating rely on) plus the `individual_map` contents.
    /// O(nodes + individuals), i.e. ~1 µs, against ~180 µs for re-resolving.
    fn ground_eq_fingerprint(tableau: &super::Tableau) -> u64 {
        use core::hash::{Hash, Hasher};
        let mut h = crate::core::fast_hash::FastHasher::new();
        h.write_usize(tableau.nodes.len());
        for n in &tableau.nodes {
            h.write_u64(n.label_version);
        }
        h.write_usize(tableau.individual_map.len());
        for (name, id) in &tableau.individual_map {
            name.hash(&mut h);
            h.write_usize(*id);
        }
        h.finish()
    }

    fn check_role_clause_violations(tableau: &mut super::Tableau) -> Result<bool> {
        // ── Phase G: ground equality constraints, gated on identity state ─────────
        // `:- [a == b]` (from `DifferentIndividuals`) resolves both operands through
        // `individual_map` and the nodes' `Nominal` labels and nothing else, so the
        // answer can only change when one of those changes. Ungated this ran on every
        // one of the ~60 000 expansion iterations and measured 11 s (50 %) of
        // `WebOnt-miscellaneous-001`. A fingerprint miss is safe in both directions:
        // changed state ⇒ we re-evaluate (same as ungated); unchanged ⇒ identical
        // answer, and a found violation forces `ground_eq_fingerprint = None`.
        if let Some(checker) = tableau.clause_checker.as_ref()
            && !checker.ground_equality_constraint_ids().is_empty()
        {
            let fingerprint = Self::ground_eq_fingerprint(tableau);
            if tableau.ground_eq_fingerprint != Some(fingerprint) {
                if let Some(violation) = checker.check_ground_equality_constraints(tableau) {
                    tableau.ground_eq_fingerprint = None; // never mask a repeat
                    Self::register_role_clause_clash(tableau, &violation);
                    return Ok(true);
                }
                tableau.ground_eq_fingerprint = Some(fingerprint);
            }
        }

        let Some(checker) = tableau.clause_checker.as_ref() else {
            return Ok(false);
        };
        let violation = checker.check_role_constraint_clauses(tableau);
        let Some(violation) = violation else {
            return Ok(false);
        };
        Self::register_role_clause_clash(tableau, &violation);
        Ok(true)
    }

    /// Turn a [`ClauseViolation`] found at tableau level into a clash (shared by the
    /// gated ground-equality path and the role-constraint path above).
    fn register_role_clause_clash(
        tableau: &mut super::Tableau,
        violation: &crate::core::tableau::ClauseViolation,
    ) {
        let clause_id = violation.clause.id.clone();
        let explanation = violation.explanation.clone();
        let clash = Clash {
            clash_type: ClashType::ClauseViolation {
                clause_id: clause_id.clone(),
                node: violation.node_id,
                description: explanation.clone(),
            },
            nodes: vec![violation.node_id],
            dependencies: Arc::new(DependencySet::new()),
            explanation: format!(
                "Role clause violation at node {}: {}",
                violation.node_id, explanation
            ),
        };
        tableau.clash_detector.add_clash(clash);
        tableau.statistics.increment_clashes();
        log::debug!("Detected role clause violation: {clause_id}: {explanation}");
    }

    /// Check if the tableau is complete (no more rules to apply)
    fn is_complete(tableau: &super::Tableau) -> bool {
        // A tableau is complete when:
        // 1. No pending rule applications
        // 2. All nodes are fully expanded
        // 3. No new inferences can be made

        tableau.pending_queue.is_empty()
            && tableau.nodes.iter().all(|node| node.status.fully_expanded)
    }

    /// Whether `name` denotes `owl:Nothing` in either spelling the tableau
    /// uses (the full IRI from `ClassExpression::Class`/seeding, the short
    /// `owl:` form from the clause layer).
    fn is_owl_nothing_name(name: &str) -> bool {
        name == "owl:Nothing" || name == "http://www.w3.org/2002/07/owl#Nothing"
    }

    /// Whether `name` denotes `owl:Thing` in either spelling.
    fn is_owl_thing_name(name: &str) -> bool {
        name == "owl:Thing" || name == "http://www.w3.org/2002/07/owl#Thing"
    }

    /// Whether the node carries a bottom label: `owl:Nothing`, `¬owl:Thing`
    /// or a complex expression denoting bottom.
    fn node_has_bottom_label(node: &super::node::TableauNode) -> bool {
        node.concepts.iter().any(|c| match c {
            ConceptLabel::Atomic(name) => Self::is_owl_nothing_name(name),
            ConceptLabel::NegatedAtomic(name) => Self::is_owl_thing_name(name),
            ConceptLabel::Complex(expr) => Self::is_bottom_concept(expr),
            _ => false,
        })
    }

    /// R3 — Root-only counterpart of the empty-successor clash. A TBox axiom
    /// `⊤ ⊑ ∃R.⊥` is encoded on the Root as `⊤ ⊓ ¬∃R.⊥`; the positive label
    /// never appears there (Root is exempt from the expansion rules), so the
    /// non-Root `node_concept_clash` cannot see it. `owl:Thing` is non-empty in
    /// every OWL interpretation, hence the requirement has no model. A named
    /// antecedent is deliberately excluded: it may denote the empty set.
    fn root_empty_successor_gci_clash(node: &super::node::TableauNode) -> Option<(String, String)> {
        let thing = crate::ontology::vocabulary::owl::THING;
        for label in &node.concepts {
            let ConceptLabel::Complex(expr) = label else {
                continue;
            };
            let ClassExpression::ObjectIntersectionOf(operands) = expr.as_ref() else {
                continue;
            };
            if !operands
                .iter()
                .any(|op| matches!(op, ClassExpression::Class(c) if c.iri.as_str() == thing))
            {
                continue;
            }
            for op in operands {
                let ClassExpression::ObjectComplementOf(inner) = op else {
                    continue;
                };
                if Self::is_empty_successor_expression(inner) {
                    return Some((
                        format!("⊤ ⊑ ¬{inner:?} impossible"),
                        format!(
                            "Node {} encodes a Thing antecedent requiring an owl:Nothing successor ({inner:?})",
                            node.id
                        ),
                    ));
                }
            }
        }
        None
    }

    /// R3: a *positive* empty-successor label (`∃R.⊥` / `≥n R.⊥`, n ≥ 1) is a
    /// clash on **every** node, Root included. Factored out of
    /// `node_concept_clash` so the Root branch of `detect_clashes` (which is
    /// otherwise exempt from that predicate) can share the exact same test.
    fn empty_successor_label_clash(node: &super::node::TableauNode) -> Option<(String, String)> {
        for label in &node.concepts {
            let ConceptLabel::Complex(expr) = label else {
                continue;
            };
            match expr.as_ref() {
                ClassExpression::ObjectSomeValuesFrom { property, filler }
                    if Self::is_bottom_expression(filler) =>
                {
                    return Some((
                        format!("∃{property}.⊥"),
                        format!(
                            "Node {} requires an existential successor in owl:Nothing (∃R.⊥ ≡ ⊥)",
                            node.id
                        ),
                    ));
                }
                ClassExpression::ObjectMinCardinality {
                    property,
                    cardinality,
                    filler,
                } if *cardinality >= 1 && Self::is_bottom_expression(filler) => {
                    return Some((
                        format!("≥{cardinality} {property}.⊥"),
                        format!(
                            "Node {} requires {cardinality} successors in owl:Nothing (≥n R.⊥ ≡ ⊥ when n ≥ 1)",
                            node.id
                        ),
                    ));
                }
                _ => {}
            }
        }
        None
    }

    /// The **single** definition of "this node's label set is contradictory"
    /// for the concept clash: a named class and its complement in any of the
    /// renderings the tableau mixes — `Atomic`/`NegatedAtomic`,
    /// `Complex(Class)`/`Complex(ObjectComplementOf(Class))`, and a cross pair
    /// such as `Atomic(C)` with `Complex(¬C)` — plus a structural
    /// `Complex(C)`/`Complex(¬C)` pair for non-named expressions.
    ///
    /// Returns `(concept, explanation)` for the offending pair. Shared by
    /// [`Self::detect_clashes`] (dirty-node sweep) and
    /// [`Self::record_merged_node_clash`] (E34 post-merge re-scan) so the two
    /// paths cannot disagree about what a clash is.
    ///
    /// Cost: `O(|labels|)` for the named-class half (two string sets) plus
    /// `O(c²)` only over the non-named `Complex` labels `c`.
    fn node_concept_clash(node: &super::node::TableauNode) -> Option<(String, String)> {
        // R3: every node (including a satisfiability-probe Root) with a
        // positive empty-successor label is impossible.
        if let Some(pair) = Self::empty_successor_label_clash(node) {
            return Some(pair);
        }
        // OWL 2 special vocabulary (§16.1): an existential over
        // `owl:bottom{Object,Data}Property` can never be witnessed (the
        // property relates no pair), and `¬∃owl:topObjectProperty.⊤` demands
        // an empty domain (top relates every pair and the domain is
        // non-empty) — both are immediate clashes on any non-Root node.
        // W3C `New-Feature-Bottom{Object,Data}Property-001`,
        // `New-Feature-TopObjectProperty-001`.
        for label in &node.concepts {
            let ConceptLabel::Complex(expr) = label else {
                continue;
            };
            match expr.as_ref() {
                ClassExpression::ObjectSomeValuesFrom { property, .. }
                    if Self::is_bottom_object_property(property) =>
                {
                    return Some((
                        format!("∃{property}.⊤ over owl:bottomObjectProperty"),
                        format!(
                            "Node {} asserts an existential over owl:bottomObjectProperty,                              which relates no pair",
                            node.id
                        ),
                    ));
                }
                ClassExpression::ObjectMinCardinality {
                    property,
                    cardinality,
                    ..
                } if *cardinality >= 1 && Self::is_bottom_object_property(property) => {
                    return Some((
                        format!("≥{cardinality} {property} over owl:bottomObjectProperty"),
                        format!(
                            "Node {} demands a successor over owl:bottomObjectProperty,                              which relates no pair",
                            node.id
                        ),
                    ));
                }
                ClassExpression::ObjectHasValue { property, .. }
                    if Self::is_bottom_object_property(property) =>
                {
                    return Some((
                        format!("{property} has-value over owl:bottomObjectProperty"),
                        format!(
                            "Node {} demands a has-value over owl:bottomObjectProperty,                              which relates no pair",
                            node.id
                        ),
                    ));
                }
                ClassExpression::DataSomeValuesFrom { property, .. }
                    if Self::is_bottom_data_property(property) =>
                {
                    return Some((
                        format!("∃{property}.⊤ over owl:bottomDataProperty"),
                        format!(
                            "Node {} asserts a data existential over owl:bottomDataProperty,                              which relates no pair",
                            node.id
                        ),
                    ));
                }
                ClassExpression::DataMinCardinality {
                    property,
                    cardinality,
                    ..
                } if *cardinality >= 1 && Self::is_bottom_data_property(property) => {
                    return Some((
                        format!("≥{cardinality} {property} over owl:bottomDataProperty"),
                        format!(
                            "Node {} demands a data successor over owl:bottomDataProperty,                              which relates no pair",
                            node.id
                        ),
                    ));
                }
                ClassExpression::DataHasValue { property, .. }
                    if Self::is_bottom_data_property(property) =>
                {
                    return Some((
                        format!("{property} has-value over owl:bottomDataProperty"),
                        format!(
                            "Node {} demands a data has-value over owl:bottomDataProperty,                              which relates no pair",
                            node.id
                        ),
                    ));
                }
                ClassExpression::ObjectComplementOf(inner) => {
                    if let ClassExpression::ObjectSomeValuesFrom { property, filler } =
                        inner.as_ref()
                        && Self::is_top_object_property(property)
                        && matches!(&**filler, ClassExpression::Class(c)
                            if c.iri.as_str() == crate::ontology::vocabulary::owl::THING)
                    {
                        return Some((
                            "¬∃owl:topObjectProperty.⊤".to_string(),
                            format!(
                                "Node {} is outside owl:topObjectProperty, which relates                                  every pair in the non-empty domain",
                                node.id
                            ),
                        ));
                    }
                }
                _ => {}
            }
        }
        let mut positive: std::collections::HashSet<&str> = std::collections::HashSet::new();
        let mut negative: std::collections::HashSet<&str> = std::collections::HashSet::new();
        let mut complex: Vec<&ClassExpression> = Vec::new();
        for label in &node.concepts {
            match label {
                ConceptLabel::Atomic(name) => {
                    positive.insert(name.as_str());
                }
                ConceptLabel::NegatedAtomic(name) => {
                    negative.insert(name.as_str());
                }
                ConceptLabel::Complex(expr) => match expr.as_ref() {
                    ClassExpression::Class(class) => {
                        positive.insert(class.iri.as_str());
                    }
                    ClassExpression::ObjectComplementOf(inner) => match inner.as_ref() {
                        ClassExpression::Class(class) => {
                            negative.insert(class.iri.as_str());
                        }
                        _ => complex.push(expr),
                    },
                    _ => complex.push(expr),
                },
                _ => {}
            }
        }
        if let Some(base) = positive.intersection(&negative).min() {
            let base = (*base).to_string();
            return Some((
                format!("{base} and ¬{base}"),
                format!("Node {} has both {base} and ¬{base}", node.id),
            ));
        }
        for (index, left) in complex.iter().enumerate() {
            for right in &complex[index + 1..] {
                let is_complement = match (left, right) {
                    (ClassExpression::ObjectComplementOf(inner), other)
                    | (other, ClassExpression::ObjectComplementOf(inner)) => **inner == **other,
                    _ => false,
                };
                if is_complement {
                    return Some((
                        "C and ¬C".to_string(),
                        format!("Node {} has a concept and its complement", node.id),
                    ));
                }
            }
        }
        None
    }

    /// E34: re-scan the **final** label set of a merge survivor for the two
    /// contradictions a label copy can create: complementary concepts (mixed
    /// primitive renderings included) and `owl:Nothing`/`¬owl:Thing` on a
    /// non-`Root` node.
    ///
    /// `detect_clashes` runs on the next loop iteration, but only for dirty
    /// nodes and only over the shapes its per-node checks enumerate. A merge
    /// can combine `Atomic(C)` with `Complex(¬C)` — the survivor is dirty but
    /// `has_concept_clash` sees only atomic pairs and the complex pass sees
    /// only complex pairs — so the merge itself must raise the clash.
    ///
    /// Raised through the ordinary [`ClashDetector`] so backtracking and
    /// explanations treat it exactly like a clash found by `detect_clashes`.
    /// Idempotent: if the survivor already has a recorded clash (an earlier
    /// sweep or this merge) nothing is added, and `detect_clashes` skips nodes
    /// that already carry one, so the pair is not reported twice.
    ///
    /// Cost: one label-set scan per merge (`O(|labels|)` plus `O(c²)` over
    /// non-named complex labels), **not** per node per loop iteration; merges
    /// themselves are O(1) per forced-equality/`≤n` collapse.
    fn record_merged_node_clash(
        tableau: &mut super::Tableau,
        survivor: NodeId,
        merged_away: NodeId,
    ) {
        let Some(node) = tableau.nodes.get(survivor) else {
            return;
        };
        if node.node_type == NodeType::Root {
            return;
        }
        if !tableau.clash_detector.clashes_for_node(survivor).is_empty() {
            return;
        }
        let clash = if Self::node_has_bottom_label(node) {
            Some((
                "owl:Nothing".to_string(),
                format!("Node {survivor} is subsumed by owl:Nothing"),
            ))
        } else {
            Self::node_concept_clash(node)
        };
        let Some((concept, explanation)) = clash else {
            return;
        };
        log::warn!("E34 post-merge clash at node {survivor} (merged {merged_away}): {explanation}");
        tableau.clash_detector.add_clash(Clash {
            clash_type: ClashType::Concept {
                concept,
                node: survivor,
            },
            nodes: vec![survivor],
            dependencies: Arc::new(DependencySet::new()),
            explanation: format!("merge of node {merged_away} into {survivor}: {explanation}"),
        });
        tableau.statistics.increment_clashes();
    }

    /// Post-seeding scan for **told** bottom-role facts — returns `true` when
    /// it registered at least one clash.
    ///
    /// `owl:bottomObjectProperty^I = ∅` and `owl:bottomDataProperty^I = ∅`
    /// (OWL 2 §16.1), so an *asserted* pair/value is false in every
    /// interpretation and the ontology is inconsistent, full stop.
    /// `Tableau::process_axiom` adds that fact (an edge / a data successor)
    /// without any restriction label, so the label-side checks in
    /// [`Self::node_concept_clash`] — `∃bottom`, `≥n bottom`, has-value-bottom
    /// — never see it, and both engines used to answer `consistent` for
    /// `ObjectPropertyAssertion(owl:bottomObjectProperty …)` /
    /// `DataPropertyAssertion(owl:bottomDataProperty …)`.
    ///
    /// # Why the clash is raised here and not in `process_axiom`
    ///
    /// That arm is **shared with the hyper engine**, whose contract is to
    /// *decline* a stored bottom fact (its `stored role fact` / `stored data
    /// fact` guard) and let the soundness-first fallback re-ask traditional —
    /// a clash registered during seeding would make hyper answer
    /// `Unsatisfiable` itself and break that decline contract. `TableauExecutor`
    /// is never called by hyper (it only mentions it in comments), so this scan
    /// is traditional-only by construction.
    ///
    /// # Cost / scope
    ///
    /// One O(edges) pass per `run()`, taken right after the root node exists;
    /// the scan is a pure read, so it cannot disturb seeding, and it stops at
    /// the first hit per node. It covers the **told** facts (the defect class):
    /// a bottom edge *derived later* by a rule already carries the `∃bottom` /
    /// `≥n bottom` label its own predecessor must have, which
    /// [`Self::node_concept_clash`] clashes on every non-`Root` node.
    fn detect_told_bottom_role_facts(tableau: &mut super::Tableau) -> Result<bool> {
        const BOTTOM_OBJECT: &str = crate::ontology::vocabulary::owl::BOTTOM_OBJECT_PROPERTY;
        const BOTTOM_DATA: &str = crate::ontology::vocabulary::owl::BOTTOM_DATA_PROPERTY;
        let mut found = false;
        for i in 0..tableau.nodes.len() {
            let Some(node) = tableau.nodes.get(i) else {
                break;
            };
            // ── object twin: a told `bottom(a, b)` edge ────────────────────
            if let Some(target) = node
                .role_successors
                .get(BOTTOM_OBJECT)
                .and_then(|succs| succs.iter().min().copied())
            {
                tableau.clash_detector.add_clash(Clash {
                    clash_type: ClashType::Concept {
                        concept: "owl:bottomObjectProperty".to_string(),
                        node: i,
                    },
                    nodes: vec![i, target],
                    dependencies: Arc::new(DependencySet::new()),
                    explanation: format!(
                        "owl:bottomObjectProperty relates no pair, but a told edge {i} --owl:bottomObjectProperty--> {target} was asserted"
                    ),
                });
                tableau.statistics.increment_clashes();
                tableau.dirty_nodes.push(i);
                found = true;
            }
            // ── data twin: a told `bottomDataProperty(a, v)` value ─────────
            if let Some(target) = node
                .role_successors
                .get(BOTTOM_DATA)
                .and_then(|succs| succs.iter().min().copied())
            {
                tableau.clash_detector.add_clash(Clash {
                    clash_type: ClashType::Datatype {
                        node: i,
                        description: format!(
                            "owl:bottomDataProperty relates no value, but a told value on data node {target} was asserted"
                        ),
                    },
                    nodes: vec![i, target],
                    dependencies: Arc::new(DependencySet::new()),
                    explanation: format!(
                        "owl:bottomDataProperty relates no value, but a told value {i} --owl:bottomDataProperty--> {target} was asserted"
                    ),
                });
                tableau.statistics.increment_clashes();
                tableau.dirty_nodes.push(i);
                found = true;
            }
        }
        Ok(found)
    }

    /// Detect clashes in the tableau
    /// This is an expensive operation and should only be called at initialization
    /// or when specifically needed (not after every rule application)
    fn detect_clashes(tableau: &mut super::Tableau) -> Result<()> {
        use super::equivalence::ConceptId;
        use crate::ontology::ClassExpression;

        // Fast path: if no dirty nodes, no new concepts were added, so no new clashes possible.
        if tableau.dirty_nodes.is_empty() {
            return Ok(());
        }

        // Drain and deduplicate dirty node IDs.
        let dirty: std::collections::HashSet<NodeId> = {
            let v = std::mem::take(&mut tableau.dirty_nodes);
            v.into_iter().collect()
        };

        // Check Nominal and Generated nodes for clashes.
        // Nominal nodes represent named individuals (ABox assertions).
        // Generated nodes represent anonymous successors created by the SOME / AtLeast rules.
        // Root nodes are excluded because they encode TBox axioms as concept intersections
        // and those encodings may look like apparent clashes without being real ones.
        for (i, node) in tableau.nodes.iter().enumerate() {
            // Skip nodes that haven't changed since last detection
            if !dirty.contains(&i) {
                continue;
            }
            // Disjointness applies to every non-Root node. A Generated witness
            // carrying both `C` and `D` (`DisjointClasses(C,D)`) is exactly as
            // impossible as a nominal doing so — reached by unfolding
            // `B ≡ C ⊓ D` on an existential successor or by merging two
            // successors whose fillers are disjoint. The clause-checker path
            // only sees `Atomic` labels, so this sweep is the sole guard for
            // `Complex(Class(_))` labels on Generated nodes; excluding them
            // left such ontologies wrongly "consistent" (W3C
            // WebOnt-description-logic-626). `are_disjoint` is a pure map
            // lookup, so labels absent from the map never clash here. Root is
            // skipped below (TBox encoding artifacts).
            let check_disjointness = node.node_type != NodeType::Root;
            if node.node_type == NodeType::Root {
                // R3: the one Root encoding that *is* a real clash —
                // `⊤ ⊑ ∃R.⊥` / `⊤ ⊑ ≥n R.⊥` (n ≥ 1). All other Root labels
                // remain exempt as TBox encoding artifacts.
                let clash_pair = Self::empty_successor_label_clash(node)
                    .or_else(|| Self::root_empty_successor_gci_clash(node));
                if let Some((concept, explanation)) = clash_pair
                    && tableau.clash_detector.clashes_for_node(i).is_empty()
                {
                    let clash = Clash {
                        clash_type: ClashType::Concept { concept, node: i },
                        nodes: vec![i],
                        dependencies: Arc::new(DependencySet::new()),
                        explanation,
                    };
                    tableau.clash_detector.add_clash(clash);
                    tableau.statistics.increment_clashes();
                }
                continue; // Skip root – TBox encoding artifacts would produce false positives
            }

            // E34: a merge (or an earlier pass) may already have recorded a
            // clash for this node. The branch is already closed; re-reporting
            // the same pair would only inflate the detector and statistics.
            if !tableau.clash_detector.clashes_for_node(i).is_empty() {
                continue;
            }

            // E34: one shared definition of the concept clash, used here and in
            // the post-merge re-scan (`record_merged_node_clash`). It covers
            // atomic/negated pairs, `Complex(Class)` complements and the mixed
            // atomic/complex renderings (`has_concept_clash` missed the last).
            if let Some((concept, explanation)) = Self::node_concept_clash(node) {
                let clash = Clash {
                    clash_type: ClashType::Concept { concept, node: i },
                    nodes: vec![i],
                    dependencies: Arc::new(DependencySet::new()),
                    explanation,
                };
                tableau.clash_detector.add_clash(clash);
                tableau.statistics.increment_clashes();
            }

            // Bottom clash: `⊥` denotes the empty set, so *any* non-Root node
            // labelled owl:Nothing (or ¬owl:Thing) is a clash. E20/E26: the
            // widened named-unfold gate can chase a chain to `⊥` on a
            // `Generated` existential witness, which is exactly as impossible
            // as on a nominal. Root stays exempt (§12.3.3 / R8).
            let has_bottom = Self::node_has_bottom_label(node);

            // Nominal clashes: a node labelled `{a}` that is also required to be in
            // owl:Nothing (bottom), or that is required to be in `¬{a}`, is a clash.
            // This detects `{a} ⊑ owl:Nothing` and `{a} ⊑ ¬{a}` style inconsistencies.
            let nominal_names: Vec<&str> = node
                .concepts
                .iter()
                .filter_map(|c| match c {
                    super::node::ConceptLabel::Nominal(name) => Some(name.as_str()),
                    _ => None,
                })
                .collect();
            if has_bottom && nominal_names.is_empty() {
                let clash = Clash {
                    clash_type: ClashType::Concept {
                        concept: "owl:Nothing".to_string(),
                        node: i,
                    },
                    nodes: vec![i],
                    dependencies: Arc::new(DependencySet::new()),
                    explanation: format!(
                        "Node {i} is a Generated/Individual node subsumed by owl:Nothing"
                    ),
                };
                tableau.clash_detector.add_clash(clash);
                tableau.statistics.increment_clashes();
                log::warn!("Bottom clash at node {i}: node is subsumed by owl:Nothing");
            }
            if !nominal_names.is_empty() {
                // 1) Bottom on a nominal node: `{a}` and owl:Nothing / ¬owl:Thing.
                if has_bottom {
                    let clash = Clash {
                        clash_type: ClashType::Nominal {
                            individual: nominal_names[0].to_string(),
                            nodes: vec![i],
                        },
                        nodes: vec![i],
                        dependencies: Arc::new(DependencySet::new()),
                        explanation: format!(
                            "Node {i} is the nominal {{{}}} but is subsumed by owl:Nothing",
                            nominal_names[0]
                        ),
                    };
                    tableau.clash_detector.add_clash(clash);
                    tableau.statistics.increment_clashes();
                    log::warn!(
                        "Nominal clash at node {i}: nominal {:?} in owl:Nothing",
                        nominal_names[0]
                    );
                }

                // 2) A nominal node required to be in the complement of its own oneOf:
                //    `{a}` together with `¬{a}` (ObjectComplementOf(ObjectOneOf([a]))).
                let mut has_nominal_complement = false;
                for name in &nominal_names {
                    for concept in &node.concepts {
                        if let ConceptLabel::Complex(expr) = concept
                            && let ClassExpression::ObjectComplementOf(inner) = &**expr
                            && let ClassExpression::ObjectOneOf(individuals) = &**inner
                            && individuals.iter().any(|ind| ind.to_string() == *name)
                        {
                            has_nominal_complement = true;
                            break;
                        }
                    }
                    if has_nominal_complement {
                        break;
                    }
                }
                if has_nominal_complement {
                    let clash = Clash {
                        clash_type: ClashType::Nominal {
                            individual: nominal_names[0].to_string(),
                            nodes: vec![i],
                        },
                        nodes: vec![i],
                        dependencies: Arc::new(DependencySet::new()),
                        explanation: format!(
                            "Node {i} is the nominal {{{}}} but also required to be in its complement",
                            nominal_names[0]
                        ),
                    };
                    tableau.clash_detector.add_clash(clash);
                    tableau.statistics.increment_clashes();
                    log::warn!(
                        "Nominal clash at node {i}: nominal {:?} and its complement",
                        nominal_names[0]
                    );
                }
            }

            // Check for disjointness clashes using the DisjointnessMap on all
            // non-Root nodes (see the `check_disjointness` rationale above).
            if check_disjointness && let Some(checker) = &mut tableau.clause_checker {
                let node_concepts: Vec<ConceptId> = node
                    .concepts
                    .iter()
                    .filter_map(|concept| {
                        if let super::node::ConceptLabel::Complex(class_expr) = concept {
                            if let ClassExpression::Class(_) = **class_expr {
                                Some(ConceptId::from_class_expression(class_expr))
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    })
                    .collect();

                // Check disjointness only if we have a disjointness map
                let has_disj_map = checker.disjointness_map().is_some();
                if !has_disj_map {
                    continue;
                }

                // Check self-disjointness: if C ⊥ C (class disjoint with itself) then any
                // node containing C is unsatisfiable.
                for c in &node_concepts {
                    let self_disjoint = checker
                        .disjointness_map()
                        .is_some_and(|disj| disj.are_disjoint(c, c));
                    if self_disjoint {
                        let clash = Clash {
                            clash_type: ClashType::Concept {
                                concept: format!("{c:?} is self-disjoint"),
                                node: i,
                            },
                            nodes: vec![i],
                            dependencies: Arc::new(DependencySet::new()),
                            explanation: format!(
                                "Node {i} has concept {c:?} which is disjoint with itself"
                            ),
                        };
                        tableau.clash_detector.add_clash(clash);
                        tableau.statistics.increment_clashes();
                        log::warn!("Self-disjoint clash at node {i}: {c:?} ⊥ {c:?}");
                        return Ok(());
                    }
                }

                // Early exit if fewer than two concepts to compare
                if node_concepts.len() < 2 {
                    continue;
                }

                // Check all pairs of concepts on this node.
                // A clash occurs whenever two concepts on the same node are disjoint —
                // no equivalence relationship is required.
                for idx1 in 0..node_concepts.len() {
                    for idx2 in (idx1 + 1)..node_concepts.len() {
                        let c1 = &node_concepts[idx1];
                        let c2 = &node_concepts[idx2];

                        let are_disjoint = checker
                            .disjointness_map()
                            .is_some_and(|disj| disj.are_disjoint(c1, c2));

                        if are_disjoint {
                            let clash = Clash {
                                clash_type: ClashType::Concept {
                                    concept: format!("{c1:?} ⊥ {c2:?}"),
                                    node: i,
                                },
                                nodes: vec![i],
                                dependencies: Arc::new(DependencySet::new()),
                                explanation: format!(
                                    "Node {i} has concepts {c1:?} and {c2:?} which are disjoint"
                                ),
                            };
                            tableau.clash_detector.add_clash(clash);
                            tableau.statistics.increment_clashes();
                            log::warn!("Disjointness clash at node {i}: {c1:?} ⊥ {c2:?}");
                            return Ok(());
                        }
                    }
                }
            } // end if check_disjointness
        }

        Ok(())
    }

    /// Queue applicable rules for a newly added concept.
    ///
    /// Workstream A6: this is the re-queueing trigger. Whenever a node receives a new
    /// complex class-expression label (from the AND/SOME/ALL/AtLeast/AtMost/datatype/role
    /// rules), the completion rules that can expand that expression are queued for that
    /// node, so nested constructors introduced by expansion are themselves expanded.
    ///
    /// Dedup is provided by the caller's label set (`Tableau::add_concept_to_node` only
    /// queues when the label was genuinely new), so the same `(node, concept)` pair is
    /// never re-queued. Blocking is honoured at application time: the executor loop skips
    /// any queued rule whose node is blocked.
    pub(crate) fn queue_rules_for_concept(
        tableau: &mut super::Tableau,
        node_id: NodeId,
        concept: &ConceptLabel,
    ) -> Result<()> {
        // Determine which rules are applicable for this concept
        match concept {
            ConceptLabel::Complex(class_expr) => {
                // Queue rules based on the class expression type
                Self::queue_rules_for_class_expression(tableau, node_id, class_expr)?;
            }
            ConceptLabel::Existential { .. } => {
                // Queue SOME rule
                let rule_app = Self::create_rule_application(
                    CompletionRule::Some,
                    node_id,
                    RulePriority::Normal,
                    concept,
                )?;
                Arc::make_mut(&mut tableau.pending_queue).push_back(rule_app);
            }
            ConceptLabel::Universal { .. } => {
                // Queue ALL rule
                let rule_app = Self::create_rule_application(
                    CompletionRule::All,
                    node_id,
                    RulePriority::High,
                    concept,
                )?;
                Arc::make_mut(&mut tableau.pending_queue).push_back(rule_app);
            }
            ConceptLabel::AtLeast { .. } => {
                // Queue AT LEAST rule
                let rule_app = Self::create_rule_application(
                    CompletionRule::AtLeast,
                    node_id,
                    RulePriority::Normal,
                    concept,
                )?;
                Arc::make_mut(&mut tableau.pending_queue).push_back(rule_app);
            }
            ConceptLabel::AtMost { .. } => {
                // Queue AT MOST rule
                let rule_app = Self::create_rule_application(
                    CompletionRule::AtMost,
                    node_id,
                    RulePriority::High,
                    concept,
                )?;
                Arc::make_mut(&mut tableau.pending_queue).push_back(rule_app);
            }
            _ => {} // No rules for atomic concepts
        }

        Ok(())
    }

    /// Queue rules for a class expression.
    ///
    /// Workstream A6: all class-expression dispatch is centralised in
    /// [`super::Tableau::queue_rule_for_concept`] (mod.rs), which covers every complex
    /// constructor (And/Or/Some/All/Nominal/Self/HasValue/cardinality/data). Keeping a
    /// single queueing path avoids double-queueing between the load-time `process_axiom`
    /// path and the expansion-time re-queueing path.
    pub(crate) fn queue_rules_for_class_expression(
        tableau: &mut super::Tableau,
        node_id: NodeId,
        class_expr: &crate::ontology::ClassExpression,
    ) -> Result<()> {
        tableau.queue_rule_for_concept(node_id, class_expr)
    }
}

#[cfg(test)]
mod phase_e_tests {
    use super::*;
    use crate::config::ReasoningConfig;
    use crate::core::tableau::{ClauseChecker, Tableau};
    use crate::dl_clauses::{DLAtom, DLClause, DLClauseSet};
    use crate::ontology::Ontology;
    use std::collections::{HashMap, HashSet};

    /// Phase E — `check_clause_violations` label-version gating: a clean check
    /// is recorded per node, an unchanged node is skipped on the next pass,
    /// and a `label_version` bump re-checks the node so a violation that only
    /// appears after a label change still becomes a clash.
    #[test]
    fn clause_check_gating_skips_unchanged_and_catches_new_violations() {
        let mut tableau = Tableau::new(ReasoningConfig::default(), Arc::new(Ontology::new()));
        let root = tableau.add_node(NodeType::Root).unwrap();

        // Clause: B(x) ← A(x) — violated as soon as A is present without B.
        let clause = DLClause {
            existential_head_vars: Vec::new(),
            head: vec![DLAtom::concept_assertion("http://ex.org/B", "x")],
            body: vec![DLAtom::concept_assertion("http://ex.org/A", "x")],
            variables: HashSet::from(["x".to_string()]),
            id: "phase_e_clause".to_string(),
        };
        let set = DLClauseSet {
            deterministic_clauses: vec![clause],
            disjunctive_clauses: vec![],
            abox_facts: vec![],
            prefixes: HashMap::new(),
            statistics: Default::default(),
        };
        tableau.clause_checker = Some(ClauseChecker::new(set));

        // 1) Empty labels: no violation, and the check is recorded.
        TableauExecutor::check_clause_violations(&mut tableau).unwrap();
        assert!(!tableau.clash_detector.has_clashes());
        assert_eq!(
            tableau.clause_check_versions.get(&root),
            Some(&tableau.nodes[root].label_version),
            "a clean check must record the node's label version"
        );

        // 2) Unchanged labels: the second pass skips the node (still no clash,
        //    and the recorded version is untouched).
        let recorded = tableau.clause_check_versions.get(&root).copied();
        TableauExecutor::check_clause_violations(&mut tableau).unwrap();
        assert!(!tableau.clash_detector.has_clashes());
        assert_eq!(tableau.clause_check_versions.get(&root), recorded.as_ref());

        // 3) Adding A bumps `label_version` → the node is re-checked and the
        //    violation (B missing) becomes a clash.
        tableau.nodes[root].add_concept(ConceptLabel::Atomic("http://ex.org/A".to_string()));
        TableauExecutor::check_clause_violations(&mut tableau).unwrap();
        assert!(
            tableau.clash_detector.has_clashes(),
            "a label change must re-check the node and detect the violation"
        );
    }
}

#[cfg(test)]
mod e34_merge_clash_tests {
    use super::*;
    use crate::core::tableau::node::TableauNode;

    fn named(iri: &str) -> ClassExpression {
        ClassExpression::Class(Class::new(IRI::new(iri)))
    }

    fn node_with(labels: Vec<ConceptLabel>) -> TableauNode {
        let mut node = TableauNode::new(0, NodeType::Nominal);
        for label in labels {
            node.add_concept(label);
        }
        node
    }

    /// The shared predicate must see the same contradiction through every
    /// primitive renderings the tableau mixes: plain atomic/negated, the
    /// complex class/complement pair, and **mixed** atomic-vs-complex, which
    /// the old `has_concept_clash` + complex-only pair loop each missed on
    /// their own.
    #[test]
    fn concept_clash_covers_mixed_renderings() {
        let c = "http://ex.org/C".to_string();
        let d = "http://ex.org/D".to_string();
        let complex_not_c = ConceptLabel::Complex(Box::new(ClassExpression::ObjectComplementOf(
            Box::new(named(&c)),
        )));

        let cases = [
            (
                "atomic / negated atomic",
                vec![
                    ConceptLabel::Atomic(c.clone()),
                    ConceptLabel::NegatedAtomic(c.clone()),
                ],
                true,
            ),
            (
                "complex class / complex complement",
                vec![
                    ConceptLabel::Complex(Box::new(named(&c))),
                    ConceptLabel::Complex(Box::new(ClassExpression::ObjectComplementOf(Box::new(
                        named(&c),
                    )))),
                ],
                true,
            ),
            (
                "atomic class / complex complement",
                vec![ConceptLabel::Atomic(c.clone()), complex_not_c.clone()],
                true,
            ),
            (
                "complex class / negated atomic",
                vec![
                    ConceptLabel::Complex(Box::new(named(&c))),
                    ConceptLabel::NegatedAtomic(c.clone()),
                ],
                true,
            ),
            (
                "same polarity is not a clash",
                vec![
                    ConceptLabel::Atomic(c.clone()),
                    ConceptLabel::Complex(Box::new(named(&c))),
                ],
                false,
            ),
            (
                "different classes are not a clash",
                vec![
                    ConceptLabel::Complex(Box::new(named(&c))),
                    ConceptLabel::Complex(Box::new(ClassExpression::ObjectComplementOf(Box::new(
                        named(&d),
                    )))),
                ],
                false,
            ),
        ];

        for (label, labels, expect) in cases {
            let node = node_with(labels);
            assert_eq!(
                TableauExecutor::node_concept_clash(&node).is_some(),
                expect,
                "{label}"
            );
        }
    }

    /// `owl:Nothing` (and `¬owl:Thing`) is a clash in both spellings; a
    /// complement of an unrelated class or a positive named class is not.
    #[test]
    fn bottom_label_detection_covers_both_spellings() {
        for label in [
            ConceptLabel::Atomic("owl:Nothing".to_string()),
            ConceptLabel::Atomic("http://www.w3.org/2002/07/owl#Nothing".to_string()),
            ConceptLabel::NegatedAtomic("owl:Thing".to_string()),
            ConceptLabel::NegatedAtomic("http://www.w3.org/2002/07/owl#Thing".to_string()),
            ConceptLabel::Complex(Box::new(named("http://www.w3.org/2002/07/owl#Nothing"))),
        ] {
            let node = node_with(vec![label.clone()]);
            assert!(
                TableauExecutor::node_has_bottom_label(&node),
                "expected bottom for {label:?}"
            );
        }
        for label in [
            ConceptLabel::Atomic("http://ex.org/C".to_string()),
            ConceptLabel::NegatedAtomic("http://ex.org/C".to_string()),
        ] {
            let node = node_with(vec![label.clone()]);
            assert!(
                !TableauExecutor::node_has_bottom_label(&node),
                "not bottom for {label:?}"
            );
        }
    }
}
