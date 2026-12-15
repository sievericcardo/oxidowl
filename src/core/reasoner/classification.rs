//! Classification and realisation operations
//!
//! This module implements complex reasoning operations like building class hierarchies,
//! property classification, and individual type inference.

use crate::{
    Result,
    cache::CacheManager,
    config::PerformanceConfig,
    core::{
        lock_helpers::read_lock,
        reasoner::{
            Reasoner,
            datatype_validation::DatatypeValidator,
            results::{
                ClassificationCounters, ClassificationResult, PropertyClassificationResult,
                RealisationResult,
            },
            statistics::ReasoningStatistics,
            subsumption_oracle::ProbeBudget,
            tableau::TableauFactory,
            tasks::ReasoningTaskService,
        },
        saturation::{
            DependencyClassifier, SaturationConfig, SaturationEngine, SaturationStatus, absorb,
            absorption::collect_named_classes,
        },
        tableau::{ConceptLabel, NodeType, Tableau, TableauState},
    },
    ontology::{
        ClassExpression, DataPropertyExpression, IRI, Individual, ObjectPropertyExpression,
        Ontology, OntologyRef,
    },
};
use log::{debug, info, warn};
use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet, VecDeque},
    time::Instant,
};

/// Hard recursion depth cap for
/// [`ClassificationService::check_instance_with_datatype_reasoning`].
///
/// Second safety net behind the [`INSTANCE_EVAL_STACK`] re-entrancy guard: a
/// pathological ontology whose evaluation legitimately nests more than this
/// many *distinct* `(individual, class expression)` states gets a conservative
/// `false` (logged once) instead of exhausting the native stack.  The caller's
/// tableau snapshot fallback remains authoritative for the cut state.
const INSTANCE_EVAL_MAX_DEPTH: usize = 256;

std::thread_local! {
    /// `(individual IRI, defined class IRI)` pairs whose complex definition is
    /// currently being evaluated by Strategy 5 of
    /// `ClassificationService::check_instance_with_datatype_reasoning`, or
    /// whose complex GCI (`SubClassOf(E, I)`) is being evaluated by Strategy 6
    /// under the same key (`individual`, `I`).
    ///
    /// A definition may reference other *named* classes (`D ≡ Tree ⊓ (age some
    /// int < 40)`), and checking those re-enters the named-class branch, which
    /// may evaluate further defined subclasses.  Cyclic definition references
    /// (`D ≡ E ⊓ …` with `E` reachable back from `D`) would otherwise recurse
    /// forever; the on-stack set breaks any such cycle by returning a
    /// conservative `false` for the re-entered pair (the tableau snapshot
    /// remains the caller's fallback).  The pair set is finite (asserted
    /// individuals × defined classes), so recursion always terminates; acyclic
    /// definition chains are evaluated in full.
    ///
    /// Kept as a helper-scoped guard *in addition to* the general
    /// [`INSTANCE_EVAL_STACK`] entry guard: it cuts named-class re-entry from
    /// *inside* the Strategy helpers (where the entry guard may not hold a
    /// matching frame), e.g. a Strategy-6 `check_complex_gci` re-entering the
    /// same named class through a complex filler.
    static DEFINED_EVAL_STACK: RefCell<HashSet<(String, IRI)>> =
        RefCell::new(HashSet::new());
}

std::thread_local! {
    /// General re-entrancy guard: every `(individual key, class expression)`
    /// state whose evaluation by
    /// [`ClassificationService::check_instance_with_datatype_reasoning`] is
    /// currently in progress on this thread.
    ///
    /// The individual key is the `Individual` Display form (named → IRI,
    /// anonymous → stable `_:id`).  Unlike [`DEFINED_EVAL_STACK`] — which is
    /// keyed only by `(individual, named class IRI)` and only inside Strategies
    /// 3/5/6 — this guard covers **every** entry into the checker, including
    /// the complex-expression branch that never touches a named class, and it
    /// is held for the *whole* call (Strategies 1–4 included) rather than only
    /// inside a helper, so sibling Strategy-5/6 paths that re-enter the same
    /// query state after the helper guard popped are cut as well.  Without it,
    /// recursion alternating through different class expressions / fillers
    /// (`check_instance ⇄ check_complex_expression`, e.g. the defined-subclass
    /// Strategy 5 re-entering the query state from each defined subclass, or
    /// `A ≡ ∃r.B` / `B ≡ ∃r.A` filler cycles) could nest without bound or
    /// re-evaluate the same state factorially often — observed as a
    /// non-terminating 100 % CPU spin in a consumer workload.
    ///
    /// A re-entered state returns a conservative `Ok(false)`; this is the
    /// co-inductive reading of a circular proof (any proof of the re-entered
    /// state would have to assume itself), and every caller — `get_instances`,
    /// `is_instance_of`, `get_types`, `realize` — keeps its tableau snapshot
    /// / `task_service.check_instance` fallback, which remains authoritative
    /// for memberships the structural checker cannot prove.
    static INSTANCE_EVAL_STACK: RefCell<HashSet<(String, ClassExpression)>> =
        RefCell::new(HashSet::new());

    /// Current nesting depth of guarded
    /// [`ClassificationService::check_instance_with_datatype_reasoning`]
    /// frames on this thread (guarded by [`INSTANCE_EVAL_STACK`] entries, so
    /// it equals the stack size).
    static INSTANCE_EVAL_DEPTH: Cell<usize> = const { Cell::new(0) };

    /// Whether the [`INSTANCE_EVAL_MAX_DEPTH`] warning was already logged
    /// (warn once per thread, not once per cut).
    static INSTANCE_EVAL_DEPTH_WARNED: Cell<bool> = const { Cell::new(false) };
}

/// RAII entry for [`INSTANCE_EVAL_STACK`] + [`INSTANCE_EVAL_DEPTH`]: inserts
/// the key and bumps the depth on creation and removes / decrements on drop,
/// so every exit path (`Ok`, `Err`, early `return`) keeps the guard balanced —
/// including nested calls.
struct InstanceEvalGuard((String, ClassExpression));

impl InstanceEvalGuard {
    /// Push `key` unless it is already on the stack (cycle → `None`) and
    /// unless the hard depth cap [`INSTANCE_EVAL_MAX_DEPTH`] would be exceeded
    /// (→ `None`, warn once).  The caller returns a conservative `Ok(false)`
    /// in both cases.
    fn enter(key: (String, ClassExpression)) -> Option<Self> {
        if INSTANCE_EVAL_STACK.with(|stack| stack.borrow().contains(&key)) {
            return None;
        }
        let depth = INSTANCE_EVAL_DEPTH.with(Cell::get);
        if depth >= INSTANCE_EVAL_MAX_DEPTH {
            if !INSTANCE_EVAL_DEPTH_WARNED.with(|warned| warned.replace(true)) {
                warn!(
                    "instance evaluation depth cap ({INSTANCE_EVAL_MAX_DEPTH}) exceeded; \
                     cutting the recursion with a conservative false — the tableau \
                     snapshot fallback remains authoritative"
                );
            }
            return None;
        }
        INSTANCE_EVAL_STACK.with(|stack| {
            stack.borrow_mut().insert(key.clone());
        });
        INSTANCE_EVAL_DEPTH.with(|cell| cell.set(depth + 1));
        Some(Self(key))
    }
}

impl Drop for InstanceEvalGuard {
    fn drop(&mut self) {
        INSTANCE_EVAL_STACK.with(|stack| {
            stack.borrow_mut().remove(&self.0);
        });
        INSTANCE_EVAL_DEPTH.with(|depth| {
            depth.set(depth.get().saturating_sub(1));
        });
    }
}

/// RAII entry for [`DEFINED_EVAL_STACK`]: inserts the pair on creation and
/// removes it on drop so every exit path (including `Err` propagation) keeps
/// the stack balanced.
struct DefinedEvalGuard((String, IRI));

impl DefinedEvalGuard {
    /// Push `key` unless it is already on the stack (cycle → `None`).
    fn enter(key: (String, IRI)) -> Option<Self> {
        if DEFINED_EVAL_STACK.with(|stack| stack.borrow().contains(&key)) {
            return None;
        }
        DEFINED_EVAL_STACK.with(|stack| {
            stack.borrow_mut().insert(key.clone());
        });
        Some(Self(key))
    }
}

impl Drop for DefinedEvalGuard {
    fn drop(&mut self) {
        DEFINED_EVAL_STACK.with(|stack| {
            stack.borrow_mut().remove(&self.0);
        });
    }
}

/// Collect the *named* classes of a (possibly nested) `ObjectIntersectionOf`
/// into `out` (`D ⊑ E ⊓ (F ⊓ G)` yields `E`, `F`, `G`). A bare named class
/// is collected as-is so nested positions resolve through the recursion.
///
/// Only intersection operands are decomposed: union, existential, universal
/// and data-restriction operands are **not** entailed as named subclasses
/// (`D ⊑ E ⊔ F` does not entail `D ⊑ E`), so they are skipped.
fn named_intersection_conjuncts(expr: &ClassExpression, out: &mut Vec<IRI>) {
    match expr {
        ClassExpression::Class(cls) => out.push(cls.iri.clone()),
        ClassExpression::ObjectIntersectionOf(parts) => {
            for part in parts {
                named_intersection_conjuncts(part, out);
            }
        }
        _ => {}
    }
}

/// Worklist propagation shared by the elementary (#37) projection and the
/// complex-expression (E40) projection. A newly derived edge `(sub, sup)` is
/// closed *upward* (it inherits every superclass of `sup`) and *downward* (it
/// is inherited by everything already below `sub`). The pass only ever adds
/// edges, so both callers stay monotone and can never invent a subsumption
/// that is not already justified by an axiom plus an earlier derived edge.
fn propagate_projected_seeds(
    hierarchy: &mut HashMap<ClassExpression, HashSet<ClassExpression>>,
    subclasses: &mut HashMap<ClassExpression, Vec<ClassExpression>>,
    seeds: Vec<(ClassExpression, ClassExpression)>,
) -> usize {
    let mut queue: VecDeque<(ClassExpression, ClassExpression)> = seeds.into_iter().collect();
    let mut derived = 0usize;
    while let Some((sub, sup)) = queue.pop_front() {
        {
            let Some(sups) = hierarchy.get_mut(&sub) else {
                continue; // a seed whose head is not a published node is inert
            };
            if !sups.insert(sup.clone()) {
                continue; // already there (before or from an earlier seed)
            }
        }
        derived += 1;
        subclasses.entry(sup.clone()).or_default().push(sub.clone());

        // (i) `sub ⊑ sup` and `sup ⊑ t` ⇒ `sub ⊑ t`
        if let Some(sup_sups) = hierarchy.get(&sup) {
            let inherited: Vec<ClassExpression> = sup_sups.iter().cloned().collect();
            for t in inherited {
                queue.push_back((sub.clone(), t));
            }
        }
        // (ii) `d ⊑ sub` and `sub ⊑ sup` ⇒ `d ⊑ sup`
        if let Some(below) = subclasses.get(&sub).cloned() {
            for d in below {
                queue.push_back((d, sup.clone()));
            }
        }
    }
    derived
}

/// Structural satisfaction of a class expression by a node of the published
/// hierarchy — the hierarchy-set twin of `Tableau::node_satisfies_expression`
/// (E30/E32). `owl:Thing` is satisfied by every node; an intersection needs all
/// its operands, a union any operand; restrictions match an already-published
/// restriction edge with a monotone filler (covariant for `∃`, contravariant
/// for `∀`); everything else is an exact edge. This is used by the E40 GCI
/// projection: it can only assert `X ⊑ D` when the hierarchy already justifies
/// `X ⊑ E` for the GCI's `E ⊑ D`, so it needs no tableau and is sound by
/// construction.
fn hierarchy_expr_satisfied(
    sub: &ClassExpression,
    expr: &ClassExpression,
    hierarchy: &HashMap<ClassExpression, HashSet<ClassExpression>>,
) -> bool {
    if sub == expr {
        return true; // reflexive
    }
    match expr {
        ClassExpression::Class(cls) if cls.is_thing() => true,
        ClassExpression::ObjectIntersectionOf(operands) => operands
            .iter()
            .all(|op| hierarchy_expr_satisfied(sub, op, hierarchy)),
        ClassExpression::ObjectUnionOf(operands) => operands
            .iter()
            .any(|op| hierarchy_expr_satisfied(sub, op, hierarchy)),
        ClassExpression::ObjectSomeValuesFrom { property, filler } => {
            hierarchy.get(sub).is_some_and(|sups| {
                sups.iter().any(|s| {
                    let ClassExpression::ObjectSomeValuesFrom {
                        property: p,
                        filler: f,
                    } = s
                    else {
                        return false;
                    };
                    p == property
                        && (**f == **filler
                            || (matches!(&**f, ClassExpression::Class(_))
                                && matches!(&**filler, ClassExpression::Class(_))
                                && hierarchy.get(&**f).is_some_and(|fs| fs.contains(filler))))
                })
            })
        }
        ClassExpression::ObjectAllValuesFrom { property, filler } => {
            hierarchy.get(sub).is_some_and(|sups| {
                sups.iter().any(|s| {
                    let ClassExpression::ObjectAllValuesFrom {
                        property: p,
                        filler: f,
                    } = s
                    else {
                        return false;
                    };
                    p == property
                        && (**f == **filler
                            || (matches!(&**f, ClassExpression::Class(_))
                                && matches!(&**filler, ClassExpression::Class(_))
                                && hierarchy.get(filler).is_some_and(|fs| fs.contains(&**f))))
                })
            })
        }
        _ => hierarchy.get(sub).is_some_and(|sups| sups.contains(expr)),
    }
}

/// A declared, named object property (not `owl:topObjectProperty` /
/// `owl:bottomObjectProperty`). Both are members of the property hierarchy's
/// closure but publishing `∃top.C` / `∀bottom.C` for every restriction would
/// only add noise — the entailment holds trivially and HermiT does not list
/// those rows in its taxonomy.
fn is_declared_object_role(property: &ObjectPropertyExpression) -> bool {
    matches!(property, ObjectPropertyExpression::ObjectProperty(_))
        && *property != crate::core::reasoner::property_hierarchy::top_object_property()
        && *property != crate::core::reasoner::property_hierarchy::bottom_object_property()
}

/// Maximum number of structural projection rounds for the E40 complex-expression
/// closure. Each round only adds edges, so the loop normally stops after one or
/// two; the cap keeps a pathological cycle of newly minted expressions finite.
const E40_MAX_PROJECTION_ROUNDS: usize = 4;

/// Object properties `P` for which `expr` *forces at least one* `P`-value onto
/// its instances: `∃P.D`, `P.hasValue(v)`, `P.hasSelf` and `≥1 P.D` all entail
/// `∃P.⊤`, which is what a role-domain axiom needs to fire.
///
/// Recursion is limited to **conjunctions**: `A ⊑ B ⊔ ∃P.C` does not make
/// every `A` a `B`, and it does not make every `A` have a `P`-value either, so
/// a disjunct (or any other non-conjunctive) operand is a dead end.
fn collect_object_value_properties(
    expr: &ClassExpression,
    out: &mut Vec<ObjectPropertyExpression>,
) {
    match expr {
        ClassExpression::ObjectSomeValuesFrom { property, .. }
        | ClassExpression::ObjectHasValue { property, .. }
        | ClassExpression::ObjectHasSelf { property } => out.push(property.clone()),
        ClassExpression::ObjectMinCardinality {
            property,
            cardinality,
            ..
        } if *cardinality >= 1 => out.push(property.clone()),
        ClassExpression::ObjectIntersectionOf(parts) => {
            for part in parts {
                collect_object_value_properties(part, out);
            }
        }
        _ => {}
    }
}

/// Data-property twin of [`collect_object_value_properties`].
///
/// This is the one the A8/absorption path was missing: `absorption.role_domains`
/// is keyed by `ObjectPropertyExpression` alone, so a `DataPropertyDomain(P, E)`
/// axiom was never consumed by classification at all, and
/// `BadHealthState ≡ DataSomeValuesFrom(ndvi, …)` never reached `Plant`
/// (GitHub GH-31 / F-31 — `ontologies-test/greenhouse.ofn`).
fn collect_data_value_properties(expr: &ClassExpression, out: &mut Vec<DataPropertyExpression>) {
    match expr {
        ClassExpression::DataSomeValuesFrom { property, .. }
        | ClassExpression::DataHasValue { property, .. } => out.push(property.clone()),
        ClassExpression::DataMinCardinality {
            property,
            cardinality,
            ..
        } if *cardinality >= 1 => out.push(property.clone()),
        ClassExpression::ObjectIntersectionOf(parts) => {
            for part in parts {
                collect_data_value_properties(part, out);
            }
        }
        _ => {}
    }
}

/// One-time index over the three axiom kinds the syntactic subsumption prover
/// ([`ClassificationService::check_subsumption_from_axioms`]) walks.
///
/// **Why this exists (F4, large-ORE throughput).** The prover answered a single
/// `(subclass, superclass)` pair by scanning `ontology.axioms()` three times per
/// node visited — and its transitive DFS scanned them *again* for every node it
/// popped, i.e. `O(reachable × axioms)` per pair. On
/// `ontologies-test/ore_ont_10006.owl` (~30 000 axioms, 4 classes reaching
/// Phase 3 × 29 610 candidates = 118 424 pairs, **0 real tableaux**) that was
/// **252.2 s** of pure axiom scanning — the sole reason the oracle's 300 s
/// timeout was exceeded.
///
/// The index changes nothing about the prover's control flow: the three linear
/// scans become hash lookups over the *same* axioms, in the *same* axiom order,
/// so the answer for every pair stays bit-identical. Two shapes are kept as
/// ordered `Vec`s rather than maps:
///
/// * `DisjointUnion` — the prover walks those axioms in source order and checks
///   both roles (member *and* head) of each one; a per-role map would reorder
///   them, and reordering can change which recursion the `visited` guard prunes;
/// * `EquivalentClasses` — the `group.contains(sub) && group.contains(sup)`
///   test is per group, so the group must be stored whole.
#[derive(Debug, Default)]
struct SubsumptionAxiomIndex {
    /// `C → [D …]`: every `SubClassOf(C, D)`, in axiom order.
    direct: HashMap<ClassExpression, Vec<ClassExpression>>,
    /// `C → [group …]`: the full operand list of every `EquivalentClasses`
    /// axiom `C` takes part in, groups in axiom order, operands in group order.
    equivalent: HashMap<ClassExpression, Vec<Vec<ClassExpression>>>,
    /// Every `DisjointUnion` axiom as `(members, head)`, in axiom order.
    disjoint_unions: Vec<(Vec<ClassExpression>, ClassExpression)>,
}

impl SubsumptionAxiomIndex {
    fn build(ontology: &Ontology) -> Self {
        use crate::ontology::axioms::Axiom;
        let mut index = Self::default();
        for axiom in ontology.axioms() {
            match axiom {
                Axiom::SubClassOf(ax) => {
                    index
                        .direct
                        .entry(ax.subclass.clone())
                        .or_default()
                        .push(ax.superclass.clone());
                }
                Axiom::EquivalentClasses(ax) => {
                    // Every operand must be able to find its group; store the
                    // whole group once per member (a group of size k is stored
                    // k times, and k is always a handful).
                    for lhs in &ax.classes {
                        index
                            .equivalent
                            .entry(lhs.clone())
                            .or_default()
                            .push(ax.classes.clone());
                    }
                }
                Axiom::DisjointUnion(ax) => {
                    index
                        .disjoint_unions
                        .push((ax.disjoint_classes.clone(), ax.class.clone()));
                }
                _ => {}
            }
        }
        index
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// `C ≡ ⊤` — top equivalence from an unsatisfiable complement
// (W3C `WebOnt-description-logic-601`, fix-plan B5 follow-up)
// ─────────────────────────────────────────────────────────────────────────────

/// Canonical key under which two class expressions are recognised as
/// **provably equivalent**.
///
/// Everything matches syntactically (the [`ClassExpression`] `Display` form is
/// built from the IRIs/literals of the expression only) except the single
/// non-syntactic identity this key deliberately quotients out:
///
/// > **zero-count theorem.** A role-filler count is never negative, so
/// > `≤0 R.F` and `=0 R.F` denote exactly the same set — both say "no `R.F`
/// > successor". The key therefore maps `Object/DataMaxCardinality(0, …)` and
/// > `Object/DataExactCardinality(0, …)` onto one `zero:` key.
///
/// No other identities are applied, so a key match is always a proof of
/// equivalence — the derivation below can never over-derive from it.
fn complement_key(expr: &ClassExpression) -> String {
    match expr {
        ClassExpression::ObjectMaxCardinality {
            cardinality: 0,
            property,
            filler,
        }
        | ClassExpression::ObjectExactCardinality {
            cardinality: 0,
            property,
            filler,
        } => format!("zero:obj:{property}.{filler}"),
        ClassExpression::DataMaxCardinality {
            cardinality: 0,
            property,
            filler,
        }
        | ClassExpression::DataExactCardinality {
            cardinality: 0,
            property,
            filler,
        } => format!("zero:data:{property}.{filler}"),
        other => other.to_string(),
    }
}

/// The equivalence structure a [`prove_top_equivalent_classes`] run needs,
/// collected **without holding the ontology lock** — every satisfiability
/// probe re-enters that lock internally, so the graph must be built first and
/// the lock released before the first probe.
#[derive(Debug, Default)]
pub(crate) struct ComplementGraph {
    /// `D → [E …]`: the *other* operands of every `EquivalentClasses` axiom
    /// `D` takes part in (the told equivalents through which `¬D` is
    /// computed). Classes without an equivalence axiom get no entry and fall
    /// back to the class itself as the only candidate.
    equivalents: HashMap<ClassExpression, Vec<ClassExpression>>,
    /// Every named class of the signature (the derivation's iteration order).
    named: Vec<ClassExpression>,
    /// `canonical key → [named class …]`: the named classes that are (by
    /// told equivalence) equivalent to an expression with that key. This is
    /// the *only* probe map: every satisfiability probe the derivation runs
    /// targets a **named** class, because the tableau decides named classes
    /// reliably while it does not unfold the reverse direction of an
    /// equivalence out of a complex label.
    partners: HashMap<String, Vec<ClassExpression>>,
}

impl ComplementGraph {
    /// Build the graph from the ontology's `EquivalentClasses` axioms and
    /// signature (self-entries for every named class).
    pub(crate) fn from_ontology(ontology: &Ontology) -> Result<Self> {
        fn add_partner(
            partners: &mut HashMap<String, Vec<ClassExpression>>,
            key: String,
            target: ClassExpression,
        ) {
            let bucket = partners.entry(key).or_default();
            if !bucket.contains(&target) {
                bucket.push(target);
            }
        }

        let mut graph = Self::default();

        for axiom in ontology.axioms() {
            if let crate::ontology::axioms::Axiom::EquivalentClasses(equivalent) = axiom {
                let named: Vec<ClassExpression> = equivalent
                    .classes
                    .iter()
                    .filter(|c| c.is_named_class())
                    .cloned()
                    .collect();
                // Without a named operand there is no class the tableau could
                // probe, so the axiom contributes no partners (soundness is
                // unaffected — this only narrows *when* the rule fires).
                if named.is_empty() {
                    continue;
                }
                for class in &named {
                    let entry = graph.equivalents.entry(class.clone()).or_default();
                    for operand in &equivalent.classes {
                        if operand != class && !entry.contains(operand) {
                            entry.push(operand.clone());
                        }
                    }
                }
                for operand in &equivalent.classes {
                    let key = complement_key(operand);
                    for class in &named {
                        add_partner(&mut graph.partners, key.clone(), class.clone());
                    }
                }
            }
        }

        // Self-entries: `prove_unsatisfiable(D)` for a named `D` must probe
        // `D` itself (used by the `¬¬D` / `D ≡ ¬E` shapes).
        for class in ontology.signature()?.classes {
            let class = ClassExpression::Class(class);
            add_partner(&mut graph.partners, complement_key(&class), class.clone());
            graph.named.push(class);
        }

        Ok(graph)
    }
}

/// One **reusable** satisfiability probe tableau for a top-equivalence run.
///
/// The DL clause set of an ontology is generated exactly once: the first
/// probe builds the tableau through
/// [`TableauFactory::tableau_builder`]`::build_for_satisfiability_typed`
/// (which clones the ontology and loads its clauses), every following class
/// only `reset()`s that tableau and attaches a fresh witness node — the
/// clause set survives a reset, the `ABox` is re-seeded by the next `run()`.
///
/// Why this exists: reconstructing a runner *per class* (the naive
/// `is_class_satisfiable` loop) recreated a hypertableau runner every few
/// milliseconds on W3C `WebOnt-description-logic-601`/`-642` and pushed the
/// hyper consistency run past its timeout. With this runner the construction
/// count is **O(1) per derivation**, not O(classes).
///
/// The builder's tableau is the *traditional* engine — the same reference
/// path [`TableauFactory::create_for_satisfiability`] documents as
/// "explicitly traditional by design" — so the derived `⊤ ⊑ C` set is
/// identical under `OXIDOWL_HYPER=0` and `OXIDOWL_HYPER=1` (and traditional
/// is the engine that proves the `601` complement partners unsatisfiable in
/// the first place).
pub(crate) struct ProbeTableau<'a> {
    factory: &'a TableauFactory,
    ontology: &'a Ontology,
    tableau: Option<Tableau>,
}

impl<'a> ProbeTableau<'a> {
    #[must_use]
    pub(crate) fn new(factory: &'a TableauFactory, ontology: &'a Ontology) -> Self {
        Self {
            factory,
            ontology,
            tableau: None,
        }
    }

    /// Whether `class` has a model — one run of the shared tableau with
    /// `class` attached to a fresh witness node.
    pub(crate) fn is_satisfiable(&mut self, class: &ClassExpression) -> Result<bool> {
        // `owl:Nothing` is unsatisfiable by definition (same short-circuit as
        // `Reasoner::is_class_satisfiable`).
        if let ClassExpression::Class(c) = class
            && c.is_nothing()
        {
            return Ok(false);
        }

        if self.tableau.is_none() {
            // First probe: build (and pay the clause generation) once.
            self.tableau = Some(
                self.factory
                    .tableau_builder()
                    .build_for_satisfiability_typed(self.ontology, class)?,
            );
        } else if let Some(tableau) = self.tableau.as_mut() {
            // Re-use: the clauses stay, the query state does not.
            tableau.reset();
            let witness = tableau.add_node(NodeType::Generated)?;
            tableau.add_concept_to_node(witness, ConceptLabel::Complex(Box::new(class.clone())))?;
        }

        let tableau = self
            .tableau
            .as_mut()
            .expect("probe tableau is built on the first probe");
        match tableau.run()? {
            TableauState::Satisfiable => Ok(true),
            TableauState::Unsatisfiable => Ok(false),
            TableauState::Unknown => Err(crate::Error::reasoning(
                "Tableau returned unknown result during the top-equivalence derivation",
            )),
        }
    }
}

/// Mutable state of one [`prove_top_equivalent_classes`] run.
struct TopProbes<'a> {
    graph: &'a ComplementGraph,
    is_satisfiable: &'a mut dyn FnMut(&ClassExpression) -> Result<bool>,
    /// `canonical key → already proved unsatisfiable` (per-run memo, so a
    /// partner tableau is never run twice for the same key).
    unsat: HashMap<String, bool>,
    probes: usize,
    max_probes: usize,
    /// Wall-clock bound for the probe loop (the count alone cannot stop a
    /// single slow tableau from dominating a consistency/classification run).
    deadline: Option<Instant>,
    truncated: bool,
}

impl TopProbes<'_> {
    /// Prove that `expr` is unsatisfiable — **only** through a named class
    /// that the ontology states to be equivalent to `expr` (up to
    /// [`complement_key`]). Returns `false` when no such partner exists or
    /// none of them is tableau-proven unsatisfiable: an inconclusive answer
    /// is never converted into a positive one.
    fn prove_unsatisfiable(&mut self, expr: &ClassExpression) -> Result<bool> {
        let key = complement_key(expr);
        if let Some(answer) = self.unsat.get(&key) {
            return Ok(*answer);
        }
        let mut answer = false;
        if let Some(partners) = self.graph.partners.get(&key) {
            for partner in partners {
                if self.probes >= self.max_probes
                    || self
                        .deadline
                        .is_some_and(|deadline| Instant::now() >= deadline)
                {
                    self.truncated = true;
                    break;
                }
                self.probes += 1;
                if !(self.is_satisfiable)(partner)? {
                    answer = true;
                    break;
                }
            }
        }
        self.unsat.insert(key, answer);
        Ok(answer)
    }

    /// Prove that `¬expr` is unsatisfiable, i.e. that `expr` is a tautology.
    ///
    /// Only equivalence-preserving laws of negation are used (double
    /// negation, De Morgan, `¬∃R.C ≡ ∀R.¬C`, `¬(≥n R.F) ≡ ≤(n-1) R.F`,
    /// `¬(≤n R.F) ≡ ≥(n+1) R.F`, `¬(=n R.F) ≡ ≥(n+1) R.F ⊔ ≤(n-1) R.F` with
    /// `≤m` for `m < 0` unsatisfiable by itself); the leaves are decided by
    /// [`Self::prove_unsatisfiable`]. Every step is an equivalence, so a
    /// `true` answer is always a proof — never a heuristic.
    fn prove_complement_unsatisfiable(&mut self, expr: &ClassExpression) -> Result<bool> {
        match expr {
            // ¬¬X ≡ X
            ClassExpression::ObjectComplementOf(inner) => self.prove_unsatisfiable(inner),
            // ¬(X ⊓ Y) ≡ ¬X ⊔ ¬Y — a disjunction is unsatisfiable only if
            // every disjunct is.
            ClassExpression::ObjectIntersectionOf(operands) => {
                for operand in operands {
                    if !self.prove_complement_unsatisfiable(operand)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            // ¬(X ⊔ Y) ≡ ¬X ⊓ ¬Y — one unsatisfiable conjunct suffices.
            ClassExpression::ObjectUnionOf(operands) => {
                for operand in operands {
                    if self.prove_complement_unsatisfiable(operand)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            // ¬(≥n R.F) ≡ ≤(n-1) R.F  (`≤m` with m < 0 is impossible, but
            // `≥0` is the tautology, so the n == 0 case is handled here).
            ClassExpression::ObjectMinCardinality {
                cardinality,
                property,
                filler,
            } => {
                if *cardinality == 0 {
                    return Ok(true); // ¬≥0 R.F ≡ ⊥
                }
                self.prove_unsatisfiable(&ClassExpression::ObjectMaxCardinality {
                    cardinality: cardinality - 1,
                    property: property.clone(),
                    filler: filler.clone(),
                })
            }
            // ¬(≤n R.F) ≡ ≥(n+1) R.F
            ClassExpression::ObjectMaxCardinality {
                cardinality,
                property,
                filler,
            } => self.prove_unsatisfiable(&ClassExpression::ObjectMinCardinality {
                cardinality: cardinality + 1,
                property: property.clone(),
                filler: filler.clone(),
            }),
            // ¬(=n R.F) ≡ ≥(n+1) R.F ⊔ ≤(n-1) R.F — both disjuncts must be
            // unsatisfiable; `≤-1 R.F` is unsatisfiable by itself.
            ClassExpression::ObjectExactCardinality {
                cardinality,
                property,
                filler,
            } => {
                if !self.prove_unsatisfiable(&ClassExpression::ObjectMinCardinality {
                    cardinality: cardinality + 1,
                    property: property.clone(),
                    filler: filler.clone(),
                })? {
                    return Ok(false);
                }
                if *cardinality == 0 {
                    return Ok(true); // the `≤-1` disjunct is impossible
                }
                self.prove_unsatisfiable(&ClassExpression::ObjectMaxCardinality {
                    cardinality: cardinality - 1,
                    property: property.clone(),
                    filler: filler.clone(),
                })
            }
            // ¬∃R.C ≡ ∀R.¬C
            ClassExpression::ObjectSomeValuesFrom { property, filler } => {
                self.prove_unsatisfiable(&ClassExpression::ObjectAllValuesFrom {
                    property: property.clone(),
                    filler: Box::new(ClassExpression::ObjectComplementOf(filler.clone())),
                })
            }
            // ¬∀R.C ≡ ∃R.¬C
            ClassExpression::ObjectAllValuesFrom { property, filler } => {
                self.prove_unsatisfiable(&ClassExpression::ObjectSomeValuesFrom {
                    property: property.clone(),
                    filler: Box::new(ClassExpression::ObjectComplementOf(filler.clone())),
                })
            }
            ClassExpression::DataMinCardinality {
                cardinality,
                property,
                filler,
            } => {
                if *cardinality == 0 {
                    return Ok(true);
                }
                self.prove_unsatisfiable(&ClassExpression::DataMaxCardinality {
                    cardinality: cardinality - 1,
                    property: property.clone(),
                    filler: filler.clone(),
                })
            }
            ClassExpression::DataMaxCardinality {
                cardinality,
                property,
                filler,
            } => self.prove_unsatisfiable(&ClassExpression::DataMinCardinality {
                cardinality: cardinality + 1,
                property: property.clone(),
                filler: filler.clone(),
            }),
            ClassExpression::DataExactCardinality {
                cardinality,
                property,
                filler,
            } => {
                if !self.prove_unsatisfiable(&ClassExpression::DataMinCardinality {
                    cardinality: cardinality + 1,
                    property: property.clone(),
                    filler: filler.clone(),
                })? {
                    return Ok(false);
                }
                if *cardinality == 0 {
                    return Ok(true);
                }
                self.prove_unsatisfiable(&ClassExpression::DataMaxCardinality {
                    cardinality: cardinality - 1,
                    property: property.clone(),
                    filler: filler.clone(),
                })
            }
            ClassExpression::DataSomeValuesFrom { property, filler } => {
                self.prove_unsatisfiable(&ClassExpression::DataAllValuesFrom {
                    property: property.clone(),
                    filler: crate::ontology::DataRange::DataComplementOf(Box::new(filler.clone())),
                })
            }
            ClassExpression::DataAllValuesFrom { property, filler } => {
                self.prove_unsatisfiable(&ClassExpression::DataSomeValuesFrom {
                    property: property.clone(),
                    filler: crate::ontology::DataRange::DataComplementOf(Box::new(filler.clone())),
                })
            }
            // Anything else (named classes, nominals, has-self, complex
            // shapes without a simplifying negation law): ask the tableau
            // about the raw complement — partner-gated, so an unmatched
            // complement simply stays unproved.
            other => self.prove_unsatisfiable(&ClassExpression::ObjectComplementOf(Box::new(
                other.clone(),
            ))),
        }
    }
}

/// Derive the named classes `D` with `⊤ ⊑ D` — i.e. `D ≡ ⊤` — because the
/// complement `¬D` is unsatisfiable.
///
/// This is the missing "complement-contraposition" step of the OWL 2 DL
/// parity plan (W3C `WebOnt-description-logic-601`): the chase already proves
/// `C.6.comp`/`C.7.comp`/`C.8.comp` unsatisfiable, and each of those is the
/// *told equivalent of the complement* of `C.6`/`C.7`/`C.8`, so
/// `¬C.6`/`¬C.7`/`¬C.8` are unsatisfiable and the three classes are `⊤` —
/// which in turn forces `⊤ ⊑ C.6 ⊓ C.7 ⊓ C.8 ≡ Unsatisfiable.comp ≡ ≥1 P.5`
/// and turns the asserted `…#Unsatisfiable ≡ =0 P.5` individual into the
/// inconsistency `HermiT` reports.
///
/// **Soundness (no over-derivation possible):** every returned `D` comes with
/// a chain of *equivalences only*
/// `¬D ≡ NNF(¬E)` (told `D ≡ E` + equivalence-preserving negation laws)
/// `≡` matched key (the zero-count theorem) `≡ U` (told `U ≡ G`),
/// closed by a **tableau proof** that the named class `U` is unsatisfiable.
/// `¬D ≡ ⊥` therefore holds, i.e. `⊤ ⊑ D`. An inconclusive probe (no
/// partner, budget exhausted, tableau says "satisfiable") never yields a
/// class.
///
/// **Cost:** the tableau only runs for *named* partners of a complement
/// that actually occurs in the ontology — an ontology without complement
/// pairs (the common case) performs **zero** probes. `max_probes` bounds the
/// pathological case; truncation only ever removes derivations (soundness is
/// preserved) and is reported through the returned value's `truncated` flag.
pub(crate) fn prove_top_equivalent_classes(
    graph: &ComplementGraph,
    max_probes: usize,
    deadline: Option<Instant>,
    mut is_satisfiable: impl FnMut(&ClassExpression) -> Result<bool>,
) -> Result<Vec<ClassExpression>> {
    let mut probes = TopProbes {
        graph,
        is_satisfiable: &mut is_satisfiable,
        unsat: HashMap::new(),
        probes: 0,
        max_probes,
        deadline,
        truncated: false,
    };

    // Deterministic order: the probe budget is a count, so the sequence must
    // be reproducible for the truncation to be reproducible.
    let mut classes: Vec<&ClassExpression> = graph.named.iter().collect();
    classes.sort_by_key(std::string::ToString::to_string);

    let mut tops = Vec::new();
    for class in classes {
        let mut candidates: Vec<&ClassExpression> = vec![class];
        if let Some(others) = graph.equivalents.get(class) {
            candidates.extend(others.iter());
        }
        for candidate in candidates {
            if probes.prove_complement_unsatisfiable(candidate)? {
                tops.push(class.clone());
                break;
            }
        }
    }
    info!(
        "Top-equivalence derivation: {} satisfiability probe(s) against one shared \
         runner, {} class(es) proved equivalent to owl:Thing",
        probes.probes,
        tops.len()
    );
    if probes.truncated {
        warn!(
            "top-equivalence derivation truncated after {}/{} satisfiability probes — \
             classes beyond the budget keep their pre-existing taxonomy row",
            probes.probes, probes.max_probes
        );
    }
    Ok(tops)
}

/// Ontology-derived indices shared by the told-ABox instance checks that run
/// once per (individual, type-candidate) pair in realisation.
///
/// Before this cache, `told_property_domain_range_type` re-scanned the full
/// axiom set, re-walked the named-superclass BFS for every domain/range axiom
/// and rebuilt the QL role-inclusion closures on **every** call. With domain /
/// range type candidates (`Reasoner::derived_type_candidates`) that turns one
/// `realize()` into millions of such calls; measured > 40 min CPU-bound on a
/// 10 k-individual / 5 k-axiom fixture. Everything here is a pure function of
/// the ontology axioms and is rebuilt only when the version stamp advances.
#[derive(Debug, Default)]
struct ToldTypeIndex {
    /// `(ontology version, axiom count)` the index was built for. The count
    /// also detects direct `Ontology::axioms` edits that do not bump version.
    stamp: (u64, usize),
    /// Transitive closure of the named `SubClassOf` / `DisjointUnion` edges
    /// walked by `is_subclass_of_iri` (reflexivity is handled by the caller).
    named_super: HashMap<IRI, HashSet<IRI>>,
    /// Role/data inclusion closures. `None` means the ontology contains a
    /// shape `inclusion_closures` declines — the told domain/range rule then
    /// returns `false`, exactly as it did when the build failed per call.
    closures: Option<crate::profiles::ql_reasoner::InclusionClosures>,
    /// Domain/range role nodes keyed by the class they contribute a type to.
    /// A property `P` with `domain(P) = D` contributes to `D` and to every
    /// named superclass of `D`, so the lookup is O(1) per queried class.
    object_domains: HashMap<IRI, Vec<(String, bool)>>,
    object_ranges: HashMap<IRI, Vec<(String, bool)>>,
    data_domains: HashMap<IRI, Vec<String>>,
    /// Told property assertions grouped by endpoint, with the role node
    /// pre-converted (property chains are skipped, as before).
    op_by_source: HashMap<Individual, Vec<((String, bool), Individual)>>,
    op_by_target: HashMap<Individual, Vec<((String, bool), Individual)>>,
    dp_by_individual: HashMap<Individual, Vec<String>>,
    /// Named classes that are domain / range heads (the only source of their
    /// candidacy is an `ObjectPropertyDomain` / `Range` / `DataPropertyDomain`
    /// axiom). Membership for these is fully decided by `domain_range_type`
    /// *unless* the class also has a complex definition (next field).
    domain_range_heads: HashSet<IRI>,
    /// Named classes that occur as a head/operand of a complex definition —
    /// complex equivalent-class operands, complex-subclass (GCI) heads, top-
    /// role universal fillers and complex domain/range classes. For these the
    /// generic structural checker remains authoritative.
    complexly_defined: HashSet<IRI>,
}

impl ToldTypeIndex {
    fn named_conjuncts_into(expr: &ClassExpression, out: &mut HashSet<IRI>) {
        let mut names = Vec::new();
        Reasoner::named_conjuncts(expr, &mut names);
        out.extend(names);
    }

    fn build(ontology: &Ontology) -> Self {
        let mut index = Self {
            stamp: (ontology.version(), ontology.axioms().len()),
            ..Self::default()
        };

        // (1) Named-class edge closure — exactly the edges the former
        //     `is_subclass_of_iri` BFS walked.
        let mut adjacency: HashMap<IRI, Vec<IRI>> = HashMap::new();
        for axiom in ontology.axioms() {
            match axiom {
                crate::ontology::axioms::Axiom::SubClassOf(ax) => {
                    if let (ClassExpression::Class(sub), ClassExpression::Class(sup)) =
                        (&ax.subclass, &ax.superclass)
                    {
                        adjacency
                            .entry(sub.iri.clone())
                            .or_default()
                            .push(sup.iri.clone());
                    }
                }
                crate::ontology::axioms::Axiom::DisjointUnion(ax) => {
                    if let ClassExpression::Class(union) = &ax.class {
                        for member in &ax.disjoint_classes {
                            if let ClassExpression::Class(member) = member {
                                adjacency
                                    .entry(member.iri.clone())
                                    .or_default()
                                    .push(union.iri.clone());
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        for start in adjacency.keys() {
            let mut reached: HashSet<IRI> = HashSet::new();
            let mut stack: Vec<IRI> = adjacency[start].clone();
            while let Some(current) = stack.pop() {
                if reached.insert(current.clone())
                    && let Some(next) = adjacency.get(&current)
                {
                    stack.extend(next.iter().cloned());
                }
            }
            index.named_super.insert(start.clone(), reached);
        }

        // (2) Domain/range axiom tables. `below(D, C)` is `D == C || D ⊑ C`;
        //     the closure already answers the second half in O(1).
        let below_targets = |class_iri: &IRI| -> Vec<IRI> {
            let mut targets = vec![class_iri.clone()];
            if let Some(supers) = index.named_super.get(class_iri) {
                targets.extend(supers.iter().cloned());
            }
            targets
        };
        for axiom in ontology.axioms() {
            match axiom {
                crate::ontology::axioms::Axiom::ObjectPropertyDomain(ax) => {
                    if let ClassExpression::Class(cls) = &ax.domain {
                        index.domain_range_heads.insert(cls.iri.clone());
                        if let Ok(node) =
                            crate::profiles::ql_reasoner::query_role_node(&ax.property)
                        {
                            for target in below_targets(&cls.iri) {
                                index
                                    .object_domains
                                    .entry(target)
                                    .or_default()
                                    .push(node.clone());
                            }
                        }
                    } else {
                        Self::named_conjuncts_into(&ax.domain, &mut index.complexly_defined);
                    }
                }
                crate::ontology::axioms::Axiom::ObjectPropertyRange(ax) => {
                    if let ClassExpression::Class(cls) = &ax.range {
                        index.domain_range_heads.insert(cls.iri.clone());
                        if let Ok(node) =
                            crate::profiles::ql_reasoner::query_role_node(&ax.property)
                        {
                            for target in below_targets(&cls.iri) {
                                index
                                    .object_ranges
                                    .entry(target)
                                    .or_default()
                                    .push(node.clone());
                            }
                        }
                    } else {
                        Self::named_conjuncts_into(&ax.range, &mut index.complexly_defined);
                    }
                }
                crate::ontology::axioms::Axiom::DataPropertyDomain(ax) => {
                    if let ClassExpression::Class(cls) = &ax.domain {
                        index.domain_range_heads.insert(cls.iri.clone());
                        for target in below_targets(&cls.iri) {
                            index
                                .data_domains
                                .entry(target)
                                .or_default()
                                .push(ax.property.to_string());
                        }
                    } else {
                        Self::named_conjuncts_into(&ax.domain, &mut index.complexly_defined);
                    }
                }
                // `DisjointUnion(A, [B, C])` makes B ⊑ A and C ⊑ A: a union
                // member's membership in A is an alternative route to the
                // told domain/range decision (strategy 2 of the generic
                // checker, step 2 of realise's BFS). Mark the named union
                // class as complexly defined so `domain_range_only` declines
                // it and the generic checker stays authoritative — exactly
                // the verdict path used before the told-index fast path.
                crate::ontology::axioms::Axiom::DisjointUnion(ax) => {
                    if let ClassExpression::Class(union) = &ax.class {
                        index.complexly_defined.insert(union.iri.clone());
                    }
                }
                // Every other source of a type candidate carries a complex
                // definition: its named heads must keep using the generic
                // structural checker, never the domain/range fast path.
                crate::ontology::axioms::Axiom::EquivalentClasses(ax)
                    if ax
                        .classes
                        .iter()
                        .any(|c| !matches!(c, ClassExpression::Class(_))) =>
                {
                    for operand in &ax.classes {
                        Self::named_conjuncts_into(operand, &mut index.complexly_defined);
                    }
                }
                crate::ontology::axioms::Axiom::SubClassOf(ax)
                    if !matches!(ax.subclass, ClassExpression::Class(_)) =>
                {
                    Self::named_conjuncts_into(&ax.superclass, &mut index.complexly_defined);
                }
                crate::ontology::axioms::Axiom::SubClassOf(ax)
                    if matches!(
                        &ax.superclass,
                        ClassExpression::ObjectAllValuesFrom { property, .. }
                            if crate::core::tableau::executor::TableauExecutor::is_top_object_property(property)
                    ) =>
                {
                    if let ClassExpression::ObjectAllValuesFrom { filler, .. } = &ax.superclass {
                        Self::named_conjuncts_into(filler, &mut index.complexly_defined);
                    }
                }
                crate::ontology::axioms::Axiom::ObjectPropertyAssertion(ax) => {
                    if let Ok(node) = crate::profiles::ql_reasoner::query_role_node(&ax.property) {
                        index
                            .op_by_source
                            .entry(ax.source.clone())
                            .or_default()
                            .push((node.clone(), ax.target.clone()));
                        index
                            .op_by_target
                            .entry(ax.target.clone())
                            .or_default()
                            .push((node, ax.source.clone()));
                    }
                }
                crate::ontology::axioms::Axiom::DataPropertyAssertion(ax) => {
                    index
                        .dp_by_individual
                        .entry(ax.individual.clone())
                        .or_default()
                        .push(ax.property.to_string());
                }
                _ => {}
            }
        }

        index.closures = crate::profiles::ql_reasoner::inclusion_closures(ontology).ok();
        index
    }

    fn named_subsumes(&self, sub: &IRI, sup: &IRI) -> bool {
        sub == sup
            || self
                .named_super
                .get(sub)
                .is_some_and(|supers| supers.contains(sup))
    }

    /// A named class that is a type candidate *only* because it is a domain /
    /// range head, with no complex definition that could contribute another
    /// membership route. For such classes `domain_range_type` is a complete
    /// membership decision, so the expensive generic structural checker can
    /// be skipped (the asserted-type closure is handled by realise's BFS).
    fn domain_range_only(&self, expr: &ClassExpression) -> Option<IRI> {
        if let ClassExpression::Class(cls) = expr
            && self.domain_range_heads.contains(&cls.iri)
            && !self.complexly_defined.contains(&cls.iri)
        {
            Some(cls.iri.clone())
        } else {
            None
        }
    }

    /// The exact verdict of `told_property_domain_range_type` for one
    /// (individual, class) pair, using only the precomputed tables.
    fn domain_range_type(&self, individual: &Individual, class_iri: &IRI) -> bool {
        type RoleNode = (String, bool);
        fn flip(node: &RoleNode) -> RoleNode {
            (node.0.clone(), !node.1)
        }
        fn reaches(
            closures: &std::collections::HashMap<RoleNode, HashSet<RoleNode>>,
            from: &RoleNode,
            to: &RoleNode,
        ) -> bool {
            from == to
                || closures
                    .get(from)
                    .is_some_and(|reached| reached.contains(to))
        }

        let empty_roles: Vec<(String, bool)> = Vec::new();
        let empty_data: Vec<String> = Vec::new();
        let object_domains = self.object_domains.get(class_iri).unwrap_or(&empty_roles);
        let object_ranges = self.object_ranges.get(class_iri).unwrap_or(&empty_roles);
        let data_domains = self.data_domains.get(class_iri).unwrap_or(&empty_data);
        if object_domains.is_empty() && object_ranges.is_empty() && data_domains.is_empty() {
            return false;
        }
        let Some(closures) = self.closures.as_ref() else {
            return false; // inclusion_closures declined — the per-call path
        };
        // same path declined too

        for (node, _partner) in self.op_by_source.get(individual).into_iter().flatten() {
            for domain in object_domains {
                if reaches(&closures.roles, node, domain) {
                    return true; // (source, partner) satisfies domain(P)
                }
            }
            for range in object_ranges {
                if reaches(&closures.roles, &flip(node), range) {
                    return true; // (partner, source) satisfies range(P)
                }
            }
        }
        for (node, _partner) in self.op_by_target.get(individual).into_iter().flatten() {
            for domain in object_domains {
                if reaches(&closures.roles, &flip(node), domain) {
                    return true; // (individual, partner) is the flipped pair
                }
            }
            for range in object_ranges {
                if reaches(&closures.roles, node, range) {
                    return true; // partner is the source of the asserted pair
                }
            }
        }
        for property in self.dp_by_individual.get(individual).into_iter().flatten() {
            if data_domains.iter().any(|domain| {
                property == domain
                    || closures
                        .data
                        .get(property)
                        .is_some_and(|reached| reached.contains(domain))
            }) {
                return true;
            }
        }
        false
    }
}

/// Service for complex reasoning operations like classification and realisation
#[derive(Debug)]
pub struct ClassificationService {
    task_service: ReasoningTaskService,
    datatype_validator: DatatypeValidator,
    saturation_engine: SaturationEngine,
    performance_config: PerformanceConfig,
    /// Cached classification result, invalidated on ontology change.
    classification_cache: Option<ClassificationResult>,
    /// Enable absorption + dependency-graph (Elgot-style) classification.
    absorption_enabled: bool,
    /// RSS cap from `reasoning.max_memory_mb` (`None`/`Some(0)` = unlimited).
    /// Enforced by a [`crate::performance::MemoryGuard`] owned by the
    /// `classify` loops (see `set_max_memory_mb`).
    max_memory_mb: Option<u64>,
    /// Maximum number of full-tableau checks in the phase-3 fallback and the
    /// F-32 sweep (`performance.max_real_tableau_checks`, `0` = unlimited).
    max_real_tableau_checks: usize,
    /// Total time budget for full-tableau checks in the phase-3 fallback and
    /// the F-32 sweep (`performance.max_real_tableau_time_ms`, `0` =
    /// unlimited).
    max_real_tableau_time: std::time::Duration,
    /// Version-stamped told-ABox index shared by `is_subclass_of_iri` and the
    /// Strategy-7 domain/range check. See [`ToldTypeIndex`] for why this is
    /// built once per ontology version instead of once per instance check.
    told_index: std::sync::Mutex<Option<ToldTypeIndex>>,
}

impl ClassificationService {
    /// Create a new classification service
    #[must_use]
    pub fn new(task_service: ReasoningTaskService) -> Self {
        let performance_config = PerformanceConfig::from_env();
        let max_real_tableau_checks = performance_config.real_tableau_check_limit();
        let max_real_tableau_time = performance_config.real_tableau_time_limit();
        Self {
            task_service,
            datatype_validator: DatatypeValidator::new(),
            saturation_engine: SaturationEngine::new(SaturationConfig::default()),
            performance_config,
            classification_cache: None,
            absorption_enabled: true,
            max_memory_mb: None,
            max_real_tableau_checks,
            max_real_tableau_time,
            told_index: std::sync::Mutex::new(None),
        }
    }

    /// Create a new classification service with custom saturation config
    #[must_use]
    pub fn with_saturation_config(
        task_service: ReasoningTaskService,
        saturation_config: SaturationConfig,
    ) -> Self {
        let performance_config = PerformanceConfig::from_env();
        let max_real_tableau_checks = performance_config.real_tableau_check_limit();
        let max_real_tableau_time = performance_config.real_tableau_time_limit();
        Self {
            task_service,
            datatype_validator: DatatypeValidator::new(),
            saturation_engine: SaturationEngine::new(saturation_config),
            performance_config,
            classification_cache: None,
            absorption_enabled: true,
            max_memory_mb: None,
            max_real_tableau_checks,
            max_real_tableau_time,
            told_index: std::sync::Mutex::new(None),
        }
    }

    /// Apply `reasoning.ignore_unsupported_datatypes` to the classification
    /// service's shared value-space validator. Called by [`crate::Reasoner::new`];
    /// `false` (core/CLI default) keeps the strict conformance error, `true`
    /// (OWLAPI factory default) treats an unsupported datatype/facet as
    /// arbitrary so a datatype-only query does not fail the whole task.
    pub fn set_ignore_unsupported_datatypes(&mut self, ignore: bool) {
        self.datatype_validator
            .set_ignore_unsupported_datatypes(ignore);
    }

    /// Whether this service's validator ignores unsupported datatypes.
    #[must_use]
    pub fn ignores_unsupported_datatypes(&self) -> bool {
        self.datatype_validator.ignores_unsupported_datatypes()
    }

    /// Apply the shared datatype policy to every data range of `ontology`.
    pub fn validate_data_ranges(&self, ontology: &crate::ontology::Ontology) -> Result<()> {
        self.datatype_validator.check_data_ranges(ontology)
    }

    /// Set the performance configuration
    ///
    /// Also re-derives the real-tableau probe caps
    /// (`performance.max_real_tableau_checks` / `max_real_tableau_time_ms`)
    /// so a config file, an environment default and a programmatic override
    /// all drive the same budget.
    pub fn set_performance_config(&mut self, config: PerformanceConfig) {
        self.max_real_tableau_checks = config.real_tableau_check_limit();
        self.max_real_tableau_time = config.real_tableau_time_limit();
        self.performance_config = config;
    }

    /// Enforce `reasoning.max_memory_mb` in the classification loops
    /// (per-class phase-3 loop + A8 phase boundaries) and forward the cap to
    /// the saturation engine.  `None`/`Some(0)` = unlimited.
    pub fn set_max_memory_mb(&mut self, max_memory_mb: Option<u64>) {
        self.max_memory_mb = max_memory_mb;
        self.saturation_engine.set_max_memory_mb(max_memory_mb);
    }

    /// Enable or disable the absorption + dependency-graph classification path.
    pub fn set_absorption_enabled(&mut self, enabled: bool) {
        self.absorption_enabled = enabled;
    }

    /// Invalidate the cached classification result and the told-ABox index
    /// (ontology changed).
    pub fn invalidate_classification_cache(&mut self) {
        self.classification_cache = None;
        // The told index is a pure derivation of the ontology axioms, but two
        // distinct ontologies can share the `(version, axiom count)` stamp —
        // a fresh Ontology starts at version 1 and `load_ontology` replaces
        // it wholesale. Drop it explicitly on every ontology change so a
        // replacement can never reuse another ontology's told tables. A
        // poisoned mutex is recovered just like in `with_told_index`.
        let mut slot = self
            .told_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *slot = None;
    }

    /// Store a classification result produced outside this service (e.g. the
    /// EL-reasoner fast path) so that query fast-paths can reuse it.
    pub fn store_classification(&mut self, mut result: ClassificationResult) {
        // Rebuild the inverse / equivalence indexes if they are empty.
        if result.subsumees.is_empty() {
            result.rebuild_subsumees();
        }
        if result.equivalents.is_empty() {
            for (sub, sups) in &result.hierarchy {
                for sup in sups {
                    if result.hierarchy.get(sup).is_some_and(|s| s.contains(sub)) {
                        result
                            .equivalents
                            .entry(sub.clone())
                            .or_default()
                            .insert(sup.clone());
                        result
                            .equivalents
                            .entry(sup.clone())
                            .or_default()
                            .insert(sub.clone());
                    }
                }
            }
        }
        self.classification_cache = Some(result);
    }

    /// Borrow the cached classification result, if any.
    #[must_use]
    pub fn cached_classification(&self) -> Option<&ClassificationResult> {
        self.classification_cache.as_ref()
    }

    /// Register the ontology's `DatatypeDefinition` axioms with the datatype validator so
    /// literals of user-defined datatypes are checked against their defining ranges.
    pub fn register_datatype_definitions(&mut self, ontology: &Ontology) {
        self.datatype_validator
            .register_ontology_datatypes(ontology);
    }

    /// Perform classification (build class hierarchy)
    pub fn classify(
        &mut self,
        ontology: &OntologyRef,
        statistics: &mut ReasoningStatistics,
        cache: &mut CacheManager,
    ) -> Result<ClassificationResult> {
        let start_time = Instant::now();

        info!("Starting classification with saturation-based optimization");

        // Check if we have a cached classification result
        if let Some(cached_result) = &self.classification_cache {
            debug!("Classification result found in service cache");
            statistics.add_reasoning_time(start_time.elapsed());
            return Ok(cached_result.clone());
        }
        if let Some(cached_result) = cache.get_classification_result(ontology) {
            debug!("Classification result found in cache");
            statistics.add_reasoning_time(start_time.elapsed());
            return Ok(cached_result);
        }

        // RSS guard for the loops below.  Owned by `classify` (the loops live
        // here): samples at most once per ~300 ms, and `None`/`Some(0)`
        // (`reasoning.max_memory_mb` unset or 0) never samples at all.
        let mut memory_guard =
            crate::performance::MemoryGuard::from_max_memory_mb(self.max_memory_mb);

        let ontology_guard = read_lock(ontology, "classification: reading ontology for classify")?;

        // Get all named classes from the ontology.  The signature is reused at
        // the tail for the object/data property lists (no second O(A·C) scan).
        let signature = ontology_guard.signature()?;
        let mut classes: Vec<ClassExpression> = signature
            .classes
            .iter()
            .map(|c| ClassExpression::Class(c.clone()))
            .collect();

        // Add owl:Thing if not present
        let owl_thing = ClassExpression::Class(crate::ontology::Class {
            iri: crate::ontology::IRI::owl_thing().to_url()?.into(),
        });
        if !classes.contains(&owl_thing) {
            classes.push(owl_thing.clone());
        }

        // Process inferred classes from complex axioms
        let inferred_classes = self.discover_inferred_classes(&ontology_guard)?;
        classes.extend(inferred_classes);

        info!("Classifying {} classes", classes.len());

        let named_count = classes.iter().filter(|c| c.is_named_class()).count();

        // === Extract told subsumers from axioms ===
        let phase1_start = Instant::now();
        let mut hierarchy = self.extract_told_subsumers(&classes, &ontology_guard)?;
        info!("(told subsumers) completed in {:?}", phase1_start.elapsed());

        let mut counters = ClassificationCounters {
            told_subsumers: hierarchy.values().map(HashSet::len).sum(),
            ..Default::default()
        };

        // === PHASE 2: Absorption + dependency-graph propagation (A8) ===
        // When absorption is enabled the dependency-graph propagation subsumes
        // the saturation fast path (told closure, equivalents, role-domain /
        // role-range propagation) so we skip the (heavier) saturation engine
        // entirely.  The saturation engine remains the fallback when the
        // absorption path is disabled.
        memory_guard.check()?; // before the A8 absorb + dependency classify
        let phase2_start = Instant::now();
        let mut may_need_tableau: HashSet<ClassExpression> = HashSet::new();
        let mut absorption_opt: Option<crate::core::saturation::AbsorptionResult> = None;
        let mut statuses: HashMap<ClassExpression, SaturationStatus> = HashMap::new();

        if self.absorption_enabled {
            let absorption = absorb(&ontology_guard);
            counters.absorbed_gcis = absorption.absorbed_count;
            counters.remaining_gcis = absorption.remaining_count;
            counters.role_successor_clauses = absorption.role_successor_count();
            counters.role_domain_clauses = absorption.role_domains.values().map(Vec::len).sum();
            counters.role_range_clauses = absorption.role_ranges.values().map(Vec::len).sum();

            let classifier = DependencyClassifier;
            let dep = classifier.classify(&classes, &absorption, &hierarchy);
            counters.dependency_sccs = dep.scc_count;
            counters.propagation_rounds = dep.rounds;
            counters.dependency_edges = dep
                .derivations
                .values()
                .map(|d| d.subsumers.len() + d.existentials.len())
                .sum();
            may_need_tableau.clone_from(&dep.may_need_tableau);

            // Build the hierarchy directly from the derivations (they already
            // include the told subsumers plus the transitive closure), avoiding
            // a redundant told+merge pass.  The derivations are *moved* into
            // the hierarchy (not cloned), so the O(N·D) subsumer sets are
            // handed off once.
            let mut new_hierarchy: HashMap<ClassExpression, HashSet<ClassExpression>> =
                HashMap::with_capacity(classes.len());
            for c in &classes {
                new_hierarchy.entry(c.clone()).or_default();
            }
            for (concept, deriv) in dep.derivations {
                new_hierarchy.insert(concept, deriv.subsumers);
            }
            hierarchy = new_hierarchy;
            absorption_opt = Some(absorption);
        } else {
            // Pre-A8 fallback: index-based saturation.
            let saturation_result = self.saturation_engine.saturate_ontology(&ontology_guard)?;
            counters.saturation_concepts = saturation_result.statistics.concepts_processed;
            counters.saturation_complete = saturation_result.statistics.concepts_complete;
            counters.saturation_tableau_required =
                saturation_result.statistics.concepts_requiring_tableau;
            for (concept, subsumers) in &saturation_result.subsumptions {
                hierarchy
                    .entry(concept.clone())
                    .or_insert_with(HashSet::new)
                    .extend(subsumers.iter().cloned());
            }
            for class in &classes {
                if let Some(node) = saturation_result.get_node(class) {
                    statuses.insert(class.clone(), node.status);
                }
            }
        }

        info!(
            "Phase 2 (classification) completed in {:?} - {} classes avoided the tableau",
            phase2_start.elapsed(),
            named_count.saturating_sub(may_need_tableau.len())
        );

        // === PHASE 3: Tableau expansion for genuinely non-deterministic classes ===
        memory_guard.check()?; // after A8 / saturation, before the pairwise loop
        let phase3_start = Instant::now();
        // §14.6: a hyper probe must never use the engine's 60 s default; the
        // classification budget is the deadline, threaded through the task
        // service into `HyperConfig::timeout`.
        //
        // `performance.max_real_tableau_time_ms = 0` documents "no budget"
        // and maps to `Duration::MAX` — adding that sentinel to an `Instant`
        // overflows (`panic: overflow when adding duration to instant`), so
        // both deadline sites use `checked_add`: `None` is already the
        // budget's "no deadline" state (security review F-3).
        self.task_service.set_probe_budget(ProbeBudget {
            deadline: phase3_start.checked_add(self.max_real_tableau_time),
        });
        let mut tableau_checks = 0usize;
        let mut real_tableau_checks = 0usize;
        let mut classes_needing_tableau: HashSet<ClassExpression> = HashSet::new();
        let mut real_tableau_time = std::time::Duration::ZERO;

        // A class needs the tableau fallback when the absorption path marks it
        // (non-deterministic construct in its closure, or a non-absorbed GCI
        // touching it) or when saturation flagged it.
        let needs_tableau = |class: &ClassExpression, may: &HashSet<ClassExpression>| -> bool {
            if let Some(&status) = statuses.get(class)
                && (status == SaturationStatus::RequiresFullTableau
                    || status == SaturationStatus::NonDeterministic)
            {
                return true;
            }
            may.contains(class)
        };

        // Process pairs directly without intermediate Vec to avoid O(N²) memory.
        // Named heads of non-absorbed GCIs are always plausible candidates for
        // a non-deterministic class (e.g. `≥2R.C ⊑ D` can add `D`).
        let owl_thing_candidate = ClassExpression::Class(crate::ontology::Class::new(
            crate::ontology::IRI::owl_thing(),
        ));

        // One-time index for the syntactic prover in the loop below (F4):
        // answering a single pair used to cost three full axiom scans *per node
        // visited*, and on `ore_ont_10006` that was 252.2 s over 118 424 pairs.
        let axiom_index = SubsumptionAxiomIndex::build(&ontology_guard);

        for subclass in &classes {
            // Per-class memory check (interval-gated; aborts a runaway phase 3).
            memory_guard.check()?;
            if !needs_tableau(subclass, &may_need_tableau) {
                continue;
            }
            classes_needing_tableau.insert(subclass.clone());

            // Candidate superclasses for the real-tableau probes.  A named
            // class `T` can *newly* subsume `subclass` (i.e. beyond what
            // absorption + the dependency-graph propagation already derived)
            // only if some remaining GCI `C ⊑ E` can fire on `subclass` and
            // mention `T` inside `E` — every other route is already handled
            // deterministically (told subsumers, role-successor / domain /
            // range / conjunction absorption, and the union-decomposition
            // rule).  So we collect `T` from:
            //   (a) named atoms of `E` (and their named subsumers) for each
            //       remaining GCI that is *not consumed* (`E` already in the
            //       deterministic hierarchy) and whose subclass side overlaps
            //       the class's derivation (conservative plausibility check),
            //   (b) named atoms of non-union complex subsumers of the class
            //       and their named subsumers (union subsumers are fully
            //       decided by the union-decomposition rule below),
            //   (c) `owl:Thing`.
            // Restricting the (expensive) full-tableau probes to these
            // genuinely plausible positive candidates keeps the fallback cheap
            // without losing completeness for the absorbed fragment.
            let mut candidates: HashSet<ClassExpression> = HashSet::new();
            candidates.insert(owl_thing_candidate.clone());

            // Visible named classes of `subclass` (its subsumer atoms plus
            // itself): used by the plausibility overlap test below.
            let mut visible: HashSet<ClassExpression> = HashSet::new();
            visible.insert(subclass.clone());
            if let Some(sups) = hierarchy.get(subclass) {
                for sup in sups {
                    collect_named_classes(sup, &mut visible);
                }
            }

            if let Some(absorption) = &absorption_opt {
                for gci in &absorption.remaining_gcis {
                    // `E` already derived deterministically ⇒ the GCI is
                    // consumed for this class and can add nothing new.
                    if hierarchy
                        .get(subclass)
                        .is_some_and(|sups| sups.contains(&gci.superclass))
                    {
                        continue;
                    }
                    // Plausible firing: some named atom of the GCI's subclass
                    // side is visible from this class's derivation.  When the
                    // subclass side has no named atoms (e.g. datatype-only)
                    // we conservatively assume it can fire.
                    let mut c_atoms: HashSet<ClassExpression> = HashSet::new();
                    collect_named_classes(&gci.subclass, &mut c_atoms);
                    let plausible =
                        c_atoms.is_empty() || c_atoms.iter().any(|a| visible.contains(a));
                    if !plausible {
                        continue;
                    }
                    let mut e_atoms: HashSet<ClassExpression> = HashSet::new();
                    collect_named_classes(&gci.superclass, &mut e_atoms);
                    for atom in e_atoms {
                        candidates.insert(atom.clone());
                        if let Some(atom_sups) = hierarchy.get(&atom) {
                            candidates
                                .extend(atom_sups.iter().filter(|c| c.is_named_class()).cloned());
                        }
                    }
                }
            }

            if let Some(sups) = hierarchy.get(subclass) {
                for sup in sups {
                    if matches!(sup, ClassExpression::ObjectUnionOf(_)) {
                        continue; // union-decomposition decides these
                    }
                    let mut atoms: HashSet<ClassExpression> = HashSet::new();
                    collect_named_classes(sup, &mut atoms);
                    for atom in atoms {
                        candidates.insert(atom.clone());
                        if let Some(atom_sups) = hierarchy.get(&atom) {
                            candidates
                                .extend(atom_sups.iter().filter(|c| c.is_named_class()).cloned());
                        }
                    }
                }
            }

            // Union subsumers of this class, used by the union-decomposition
            // rule to discharge disjunction without the tableau.
            let union_subsumers: Vec<Vec<ClassExpression>> = hierarchy
                .get(subclass)
                .map(|sups| {
                    sups.iter()
                        .filter_map(|s| {
                            if let ClassExpression::ObjectUnionOf(arms) = s {
                                Some(arms.clone())
                            } else {
                                None
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();

            for superclass in &classes {
                if subclass == superclass {
                    continue;
                }
                if hierarchy
                    .get(subclass)
                    .is_some_and(|sups| sups.contains(superclass))
                {
                    continue;
                }
                // Cheap deterministic probe first (syntactic DFS over axioms).
                // Run for every pair (preserving pre-A8 behaviour); it is cheap
                // because only genuinely non-deterministic classes reach here.
                if self.check_subsumption_from_axioms(subclass, superclass, &axiom_index)? {
                    hierarchy
                        .entry(subclass.clone())
                        .or_insert_with(HashSet::new)
                        .insert(superclass.clone());
                } else if !union_subsumers.is_empty()
                    && union_subsumers.iter().any(|arms| {
                        arms.iter().all(|a| {
                            *a == *superclass
                                || hierarchy
                                    .get(a)
                                    .is_some_and(|sups| sups.contains(superclass))
                        })
                    })
                {
                    // Union decomposition (sound, no tableau): if `S ⊑ (A₁ ⊔ … ⊔ Aₙ)`
                    // and every arm `Aᵢ ⊑ T`, then `S ⊑ T`.  This discharges the
                    // common disjunction pattern without a full tableau.
                    hierarchy
                        .entry(subclass.clone())
                        .or_insert_with(HashSet::new)
                        .insert(superclass.clone());
                } else if real_tableau_checks < self.max_real_tableau_checks
                    && real_tableau_time < self.max_real_tableau_time
                    && candidates.contains(superclass)
                {
                    // Full tableau probe for the genuinely non-deterministic
                    // remainder (cardinalities, nominals, nested disjunctions).
                    // Bounded by both a count cap and a total-time budget so a
                    // slow tableau degrades gracefully instead of dominating
                    // the classification.
                    let probe_start = Instant::now();
                    let probe = self.task_service.check_subsumption_expressions(
                        subclass, superclass, ontology, statistics, cache,
                    )?;
                    real_tableau_time += probe_start.elapsed();
                    if probe {
                        hierarchy
                            .entry(subclass.clone())
                            .or_insert_with(HashSet::new)
                            .insert(superclass.clone());
                    }
                    real_tableau_checks += 1;
                }
                tableau_checks += 1;
                if tableau_checks.is_multiple_of(1000) {
                    debug!("Tableau checks progress: {tableau_checks}");
                    // Per-iteration memory check for long pairwise runs.
                    memory_guard.check()?;
                }
            }
        }

        counters.tableau_checks = tableau_checks;
        counters.real_tableau_checks = real_tableau_checks;
        counters.real_tableau_budget_exhausted =
            usize::try_from(self.task_service.take_probe_budget_exhausted()).unwrap_or(usize::MAX);
        self.task_service.set_probe_budget(ProbeBudget::default());
        counters.classes_needing_tableau = classes_needing_tableau.len();
        counters.classes_avoiding_tableau =
            named_count.saturating_sub(classes_needing_tableau.len());

        info!(
            "Phase 3 (tableau expansion) completed in {:?} with {} checks ({} real tableaus)",
            phase3_start.elapsed(),
            tableau_checks,
            real_tableau_checks
        );

        // Project the elementary axiomatic consequences the three classification
        // engines do not all materialise (GitHub #37) — must happen while the
        // ontology lock is still held, and before the equivalence map and the
        // F-32 sweep read the hierarchy.
        let projection_start = Instant::now();
        let projected = Self::project_entailed_subsumptions(
            &mut hierarchy,
            &ontology_guard,
            self.performance_config.max_type_candidates,
        );
        debug!(
            "Axiomatic subsumption projection derived {projected} edges in {:?}",
            projection_start.elapsed()
        );
        // Extract ontology IRI before dropping the read lock
        let ontology_iri = ontology_guard
            .id
            .ontology_iri
            .as_ref()
            .map(std::string::ToString::to_string);

        // Collect object and data property full IRIs from the ontology signature
        // (reused from the top of `classify` — no second O(A·C) signature scan).
        let object_properties: Vec<String> = {
            let mut props: Vec<String> = signature
                .object_properties
                .iter()
                .map(|p| p.iri.to_string())
                .collect();
            props.sort();
            props.dedup();
            props
        };
        let data_properties: Vec<String> = {
            let mut props: Vec<String> = signature
                .data_properties
                .iter()
                .map(|p| p.iri.to_string())
                .collect();
            props.sort();
            props.dedup();
            props
        };
        // Drop the read lock before creating result
        drop(ontology_guard);

        let mut result = ClassificationResult::new_with_iri(hierarchy, ontology_iri);
        result.object_properties = object_properties;
        result.data_properties = data_properties;
        result.counters = counters;
        // Equivalence map: classes mutually subsuming each other.
        for (sub, sups) in &result.hierarchy {
            for sup in sups {
                if result.hierarchy.get(sup).is_some_and(|s| s.contains(sub)) {
                    result
                        .equivalents
                        .entry(sub.clone())
                        .or_default()
                        .insert(sup.clone());
                    result
                        .equivalents
                        .entry(sup.clone())
                        .or_default()
                        .insert(sub.clone());
                }
            }
        }
        // ── F-32: publish the `C ⊑ owl:Nothing` edge for unsatisfiable classes ──
        // `unsat` (below) is *derived* from this very edge, and every consumer
        // reads it: `is_subclass_of`'s classification fast path, the
        // `is_class_satisfiable` fast path and the `classification -o` writer.
        // Nothing used to insert it, so an unsatisfiable class published a
        // satisfiable-looking taxonomy row (`Good → [Bad]` instead of
        // `Good → [owl:Nothing]`, oracle-measured on
        // `tests/owl2_oracle/fixtures/unsat-class.ofn`).
        //
        // The verdict comes from the per-class satisfiability tableau (the same
        // path `Reasoner::is_class_satisfiable` falls through to), so this is
        // *not* circular: a real tableau answers it.  Soundness rules:
        //   * only a proven `Unsatisfiable` verdict ever becomes a bottom edge
        //     — an `Err`, a declined probe or an exhausted budget leaves the
        //     class unflagged (incomplete, never wrong);
        //   * the complementary-pair pre-filter is a sound shortcut: `C ⊑ D`
        //     and `C ⊑ ¬D` entail `C ⊑ D ⊓ ¬D ≡ owl:Nothing` with no tableau.
        // The sweep is bounded exactly like the phase-3 tableau fallback
        // (count + total-time budget, deterministic class order) so one slow
        // class cannot dominate a classification run; truncation is recorded
        // in `counters` instead of being silent.
        let mut bottom_checks = 0usize;
        let mut bottom_time = std::time::Duration::ZERO;
        let mut bottom_truncated = false;

        // ── F-32 sweep budgets (F4) ────────────────────────────────────────
        //
        // The sweep's contract has always been *incomplete but never wrong*:
        // only a proven `Unsatisfiable` verdict ever becomes a
        // `C ⊑ owl:Nothing` edge, and truncation is recorded rather than
        // silent.  What was missing was a bound on the *inside* of a single
        // probe — `ore_ont_10006` spent **636 s in one** (the executor honours
        // `TableauConfig::timeout`, but the F-32 path never set one).  With
        // `performance.unsat_sweep_probe_deadline_ms` the probe aborts as
        // `Unknown` → `Err`, the class is left unflagged (never a wrong
        // verdict) and `bottom_sweep_truncated` is set.
        //
        // The real-tableau caps below (`performance.max_real_tableau_checks`
        // / `performance.max_real_tableau_time_ms`, 512 checks / 250 ms by
        // default) bind first: one probe over 250 ms already stops the sweep.
        let probe_deadline = self.performance_config.unsat_sweep_probe_deadline();
        let total_deadline = self.performance_config.unsat_sweep_total_deadline();
        let mut probe_budget_warned = false;
        let mut probe_deadline_hits = 0usize;
        {
            let owl_nothing = ClassExpression::Class(crate::ontology::Class::new(
                crate::ontology::IRI::owl_nothing(),
            ));

            // (c) pre-filter: a class told **disjoint with `owl:Thing`** is
            // empty — `D ⊓ ⊤ ≡ D`, so the clash needs no second operand — and
            // so is every class below it.  GitHub #38:
            // `DisjointClasses(:E owl:Thing)` must leave `E` flagged
            // unsatisfiable, but the (b) complementary-pair filter never fires
            // (`E`'s closure holds no `D`/`¬D` pair) and the tableau probe used
            // to miss it as well, because a probe witness carried no `owl:Thing`
            // label for the disjointness to clash against.  Collecting the set
            // syntactically from the axioms makes the verdict independent of
            // which node type a probe happens to build, and it costs one
            // axiom scan instead of a tableau run.
            let thing_disjoint: HashSet<ClassExpression> = {
                let guard = read_lock(
                    ontology,
                    "classification: reading ontology for owl:Thing disjointness",
                )?;
                let owl_thing = ClassExpression::Class(crate::ontology::Class::new(
                    crate::ontology::IRI::owl_thing(),
                ));
                let mut empty = HashSet::new();
                for axiom in guard.axioms() {
                    match axiom {
                        // `DisjointClasses(… D … owl:Thing)` ⇒ `D ⊓ ⊤` empty.
                        crate::ontology::axioms::Axiom::DisjointClasses(disjoint)
                            if disjoint.classes.contains(&owl_thing) =>
                        {
                            for operand in &disjoint.classes {
                                if *operand != owl_thing {
                                    empty.insert(operand.clone());
                                }
                            }
                        }
                        // `C ⊑ ¬owl:Thing` says the same thing directly.
                        crate::ontology::axioms::Axiom::SubClassOf(sub)
                            if matches!(
                                &sub.superclass,
                                ClassExpression::ObjectComplementOf(inner)
                                    if matches!(&**inner, ClassExpression::Class(c) if c.is_thing())
                            ) =>
                        {
                            empty.insert(sub.subclass.clone());
                        }
                        _ => {}
                    }
                }
                empty
            };
            // Deterministic order: `HashMap` iteration is not, and the sweep is
            // time-budgeted, so a stable sequence is what keeps the (truncated)
            // result reproducible for a given machine.
            let mut candidates: Vec<ClassExpression> = result
                .hierarchy
                .keys()
                .filter(|c| c.is_named_class() && **c != owl_nothing)
                .cloned()
                .collect();
            candidates.sort_by_key(std::string::ToString::to_string);
            'sweep: for class in candidates {
                let Some(sups) = result.hierarchy.get(&class) else {
                    continue;
                };
                if sups.contains(&owl_nothing) {
                    continue;
                }

                // (b) pre-filter: the closure already holds `D` and `¬D`.
                let sup_keys: HashSet<String> =
                    sups.iter().map(std::string::ToString::to_string).collect();
                let complementary = sups.iter().any(|sup| {
                    matches!(
                        sup,
                        ClassExpression::ObjectComplementOf(inner)
                            if sup_keys.contains(&inner.to_string())
                    )
                });
                if complementary {
                    result
                        .hierarchy
                        .entry(class)
                        .or_default()
                        .insert(owl_nothing.clone());
                    continue;
                }

                // (c) pre-filter: told `owl:Thing`-disjointness, on the class
                // itself or on any class it is subsumed by.
                let thing_disjoint_hit = thing_disjoint.contains(&class)
                    || sups.iter().any(|sup| thing_disjoint.contains(sup));
                if thing_disjoint_hit {
                    result
                        .hierarchy
                        .entry(class)
                        .or_default()
                        .insert(owl_nothing.clone());
                    continue;
                }

                if bottom_checks >= self.max_real_tableau_checks
                    || bottom_time >= self.max_real_tableau_time
                {
                    bottom_truncated = true;
                    break 'sweep;
                }
                // Outer bound on the whole sweep.  The inter-probe budget
                // (`performance.max_real_tableau_time_ms`, 250 ms by
                // default) above normally fires first; this is the guarantee
                // when that budget is raised.
                if let Some(total) = total_deadline
                    && bottom_time >= total
                {
                    bottom_truncated = true;
                    warn!(
                        "unsatisfiable-class sweep stopped after {bottom_time:?} \
                         (total budget {total:?}) with {bottom_checks} probe(s); \
                         classes beyond the budget keep their pre-existing, unflagged \
                         taxonomy row — incomplete, never wrong"
                    );
                    break 'sweep;
                }

                // Hoisted so the two `warn!` arms below format a *binding*
                // rather than calling `.to_string()` inside format arguments
                // (clippy::to_string_in_format_args). Same rendered output.
                let class_name = class.to_string();
                // The sweep's own time cap must bound the probe *in flight*,
                // not only the gaps between probes: otherwise the first probe
                // overshoots the very cap that is supposed to bound the sweep
                // (`ore_ont_10006`: one 3.9 s probe against a 250 ms budget,
                // which is why a single probe always ended the run).  The
                // effective deadline is the smaller of the per-probe budget
                // and what is left of `performance.max_real_tableau_time_ms`
                // — phase 3 already bounds its probes the same way — and an
                // abort is recorded exactly like any other budget abort: the
                // class stays unflagged (incomplete, never wrong).
                let remaining_time_budget = self.max_real_tableau_time.saturating_sub(bottom_time);
                let effective_probe_deadline =
                    probe_deadline.map(|budget| budget.min(remaining_time_budget));
                let probe_start = Instant::now();
                let satisfiable = self.task_service.check_satisfiability_with_deadline(
                    &class_name,
                    ontology,
                    statistics,
                    cache,
                    effective_probe_deadline,
                );
                let probe_elapsed = probe_start.elapsed();
                bottom_time += probe_elapsed;
                bottom_checks += 1;
                match satisfiable {
                    Ok(false) => {
                        // Proven unsatisfiable ⇒ publish the bottom edge.
                        result
                            .hierarchy
                            .entry(class)
                            .or_default()
                            .insert(owl_nothing.clone());
                    }
                    Ok(true) => {}
                    Err(err) => {
                        // Soundness first: a probe that could not decide must
                        // not become a published bottom edge — that holds for an
                        // abort exactly as for any other `Unknown`.
                        match effective_probe_deadline {
                            Some(budget) if probe_elapsed >= budget => {
                                bottom_truncated = true;
                                probe_deadline_hits += 1;
                                if !probe_budget_warned {
                                    warn!(
                                        "unsatisfiable-class sweep: probe for {class_name} \
                                         exceeded its {budget:?} budget and was aborted; \
                                         the class stays unflagged — incomplete, never \
                                         wrong. Raise \
                                         `performance.unsat_sweep_probe_deadline_ms` or \
                                         `performance.max_real_tableau_time_ms` for \
                                         completeness"
                                    );
                                    probe_budget_warned = true;
                                }
                            }
                            _ => warn!(
                                "satisfiability sweep could not decide {class_name:?}: {err}; \
                                 leaving the class unflagged"
                            ),
                        }
                    }
                }
            }
        }
        if bottom_truncated {
            warn!(
                "unsatisfiable-class sweep truncated after {bottom_checks}/{limit} checks in \
                 {bottom_time:?} (budgets: performance.max_real_tableau_checks = {}, \
                 performance.max_real_tableau_time_ms = {}, \
                 performance.unsat_sweep_probe_deadline_ms = {probe_deadline:?}, \
                 performance.unsat_sweep_total_deadline_ms = {total_deadline:?}) — \
                 classes beyond the budget keep their pre-existing, unflagged taxonomy row \
                 (incomplete, never wrong); raise `performance.max_real_tableau_checks` / \
                 `performance.max_real_tableau_time_ms` for completeness",
                self.performance_config.max_real_tableau_checks,
                self.performance_config.max_real_tableau_time_ms,
                limit = self.max_real_tableau_checks,
            );
        }
        info!("Unsatisfiable-class sweep: {bottom_checks} checks in {bottom_time:?}");
        result.counters.bottom_satisfiability_checks = bottom_checks;
        result.counters.bottom_sweep_truncated = bottom_truncated;
        result.counters.bottom_sweep_probe_deadline_hits = probe_deadline_hits;
        if probe_deadline_hits > 0 {
            info!(
                "Unsatisfiable-class sweep: {probe_deadline_hits} probe(s) aborted by the \
                 effective per-probe budget (min of performance.unsat_sweep_probe_deadline_ms \
                 = {probe_deadline:?} and the remaining performance.max_real_tableau_time_ms \
                 = {:?} budget)",
                self.max_real_tableau_time
            );
        }

        // ── `C ≡ ⊤` from an unsatisfiable complement (W3C
        // `WebOnt-description-logic-601`, the "complement-contraposition"
        // step).  Runs *after* the sweep above so every named partner probe
        // hits the sweep's satisfiability cache.
        //
        // Soundness and cost: see `prove_top_equivalent_classes` — only a
        // chain of equivalences closed by a tableau proof ever yields a
        // class, and ontologies without complement pairs run zero probes.
        let top_classes = {
            let guard = read_lock(
                ontology,
                "classification: reading ontology for top-equivalence derivation",
            )?;
            let graph = ComplementGraph::from_ontology(&guard)?;
            // One shared probe tableau for every class of this derivation:
            // the clause set is generated once and `reset()` between classes,
            // never reconstructed per class.
            let mut probe = ProbeTableau::new(&self.task_service.tableau_factory, &guard);
            prove_top_equivalent_classes(
                &graph,
                self.max_real_tableau_checks,
                // `checked_add`: the unlimited sentinel (`Duration::MAX`
                // behind `max_real_tableau_time_ms = 0`) must yield `None`
                // (no wall-clock bound) instead of overflowing the `Instant`
                // (security review F-3).
                Instant::now().checked_add(self.max_real_tableau_time),
                |expr| probe.is_satisfiable(expr),
            )?
        };
        if !top_classes.is_empty() {
            let owl_thing = ClassExpression::Class(crate::ontology::Class::new(
                crate::ontology::IRI::owl_thing(),
            ));
            // Every named class of the taxonomy (the cascade's domain).
            let keys: Vec<ClassExpression> = result.hierarchy.keys().cloned().collect();
            for top in &top_classes {
                let top_supers: HashSet<ClassExpression> =
                    result.hierarchy.get(top).cloned().unwrap_or_default();

                // `⊤ ⊑ top` — the fact itself.
                result
                    .hierarchy
                    .entry(owl_thing.clone())
                    .or_default()
                    .insert(top.clone());

                // Cascade: `X ⊑ ⊤ ⊑ top` and `X ⊑ top ⊑ E` for every `E`
                // above `top`.  Every step is a transitivity rule over a
                // *proved* `⊤ ⊑ top`, so no new (wrong) subsumption can be
                // introduced — and the taxonomy must not keep a half-published
                // top class that `is_subsumed(X, top)` cannot see.
                for class in &keys {
                    if class == top {
                        continue; // never write a reflexive entry
                    }
                    let entry = result.hierarchy.entry(class.clone()).or_default();
                    entry.insert(top.clone());
                    for super_class in &top_supers {
                        if super_class != class {
                            entry.insert(super_class.clone());
                        }
                    }
                }

                // The equivalence loop above already ran: record
                // `top ≡ owl:Thing` explicitly (both directions are true —
                // `owl:Thing ⊑ top` was just published, `top ⊑ owl:Thing`
                // is in every taxonomy row).
                result
                    .equivalents
                    .entry(owl_thing.clone())
                    .or_default()
                    .insert(top.clone());
                result
                    .equivalents
                    .entry(top.clone())
                    .or_default()
                    .insert(owl_thing.clone());
            }
            info!(
                "Top-equivalence derivation: {} class(es) proved equivalent to owl:Thing",
                top_classes.len()
            );
        }

        // Unsatisfiable classes: derived subsumer set contains owl:Nothing.
        let owl_nothing = ClassExpression::Class(crate::ontology::Class::new(
            crate::ontology::IRI::owl_nothing(),
        ));
        for (sub, sups) in &result.hierarchy {
            if sups.contains(&owl_nothing) {
                result.unsat.insert(sub.clone());
            }
        }

        result.rebuild_subsumees();

        // Cache the result on the service and in the cache manager
        self.classification_cache = Some(result.clone());
        cache.store_classification_result(ontology, result.clone());

        let reasoning_time = start_time.elapsed();
        statistics.add_reasoning_time(reasoning_time);

        info!(
            "Classification completed in {:?} ({} classes avoided the tableau)",
            reasoning_time, result.counters.classes_avoiding_tableau
        );
        Ok(result)
    }

    /// Extract told subsumers directly from axioms
    fn extract_told_subsumers(
        &self,
        classes: &[ClassExpression],
        ontology: &Ontology,
    ) -> Result<HashMap<ClassExpression, HashSet<ClassExpression>>> {
        let mut hierarchy = HashMap::new();

        // O(1) membership instead of a per-axiom linear scan of `classes`.
        let class_set: HashSet<&ClassExpression> = classes.iter().collect();

        for axiom in ontology.axioms() {
            match axiom {
                crate::ontology::axioms::Axiom::SubClassOf(subclass_axiom)
                    // Direct told subsumption
                    if class_set.contains(&subclass_axiom.subclass) => {
                        let entry = hierarchy
                            .entry(subclass_axiom.subclass.clone())
                            .or_insert_with(HashSet::new);
                        entry.insert(subclass_axiom.superclass.clone());
                    }
                crate::ontology::axioms::Axiom::EquivalentClasses(equiv_axiom) => {
                    // Equivalent classes are mutual subsumers
                    for class1 in &equiv_axiom.classes {
                        if class_set.contains(class1) {
                            let entry =
                                hierarchy.entry(class1.clone()).or_insert_with(HashSet::new);
                            for class2 in &equiv_axiom.classes {
                                if class1 != class2 {
                                    entry.insert(class2.clone());
                                }
                            }
                        }
                    }
                }
                crate::ontology::axioms::Axiom::DisjointUnion(disjoint_union) => {
                    // Disjoint union members are subclasses of the union
                    for disjoint_class in &disjoint_union.disjoint_classes {
                        if class_set.contains(disjoint_class) {
                            let entry = hierarchy
                                .entry(disjoint_class.clone())
                                .or_insert_with(HashSet::new);
                            entry.insert(disjoint_union.class.clone());
                        }
                    }
                }
                _ => {}
            }
        }

        // Ensure all classes have an entry (even if empty)
        for class in classes {
            hierarchy.entry(class.clone()).or_insert_with(HashSet::new);
        }

        Ok(hierarchy)
    }

    /// Project the **elementary** subsumptions that follow from an axiom in
    /// one step onto an already-classified hierarchy (GitHub #37, GH-31).
    ///
    /// The three classification engines — A8 absorption, the saturation engine and
    /// the EL fast path — all compute the told-subsumption closure, but they do
    /// not all materialise the six consequences below.  Each is a one-line
    /// consequence of an axiom rather than a reasoning step, and a consumer
    /// reading `classification` saw none of them even though the subsumption
    /// oracle answers `Entailed` for every one:
    ///
    /// 1. `D ≡ E ⊓ F` (hence `D ⊑ E ⊓ F`) ⇒ `D ⊑ E` and `D ⊑ F`, recursively
    ///    through nested intersections — GitHub #37.1;
    /// 2. `U ≡ A ⊔ B` ⇒ `A ⊑ U` and `B ⊑ U` (the disjuncts are subsumed *by* the
    ///    union), plus the `DisjointUnion` form of the same step — #37.2;
    /// 3. `⊤ ⊑ φ` ⇒ `X ⊑ φ` for every class `X` — #37.3;
    /// 4. `R ⊑ R'` ⇒ `∃R.C ⊑ ∃R'.C` (role-monotone existentials), which composes
    ///    with the subsumer chain the existential heads — #37.4;
    /// 5. `C ⊑ ∃P.D` plus `ObjectPropertyDomain(P, E)` / `DataPropertyDomain(P, E)`
    ///    (with `P ⊑ P₀`) ⇒ `C ⊑ E`, since `∃P.D ⊑ ∃P.⊤ ⊑ E` — **GH-31 / F-31**:
    ///    `absorption.role_domains` is keyed by `ObjectPropertyExpression`, so a
    ///    `DataPropertyDomain` axiom was never consumed by classification at all;
    /// 6. `DisjointUnion(C, [A₁..Aₙ])` (i.e. `C ≡ A₁ ⊔ … ⊔ Aₙ`) with `Aᵢ ⊑ T`
    ///    for *every* arm ⇒ `C ⊑ T` — **F-06**, the `HealthState ⊑ Plant` half.
    ///    It runs after (1)–(5) so the arms already carry their domain edges.
    ///
    /// Seeds are pushed through a worklist that only ever *grows* subsumer sets,
    /// so the result is a superset of the input closure and **every added edge is
    /// entailed by an axiom** — the projection can never invent a subsumption.
    /// The pre-scan keeps the common ontology (no intersection/union equivalence,
    /// no `⊤`-GCI, no role hierarchy, no domain axiom) at zero cost.
    ///
    /// `max_complex_candidates` (`performance.max_type_candidates`, `0` =
    /// unlimited) bounds the candidate enumeration of rule (9), the structural
    /// GCI evaluation. When it truncates a list the pass emits a `warn!` naming
    /// the missing candidates instead of dropping them silently — incomplete,
    /// never wrong.
    ///
    /// Returns the number of newly derived edges.
    pub(crate) fn project_entailed_subsumptions(
        hierarchy: &mut HashMap<ClassExpression, HashSet<ClassExpression>>,
        ontology: &Ontology,
        max_complex_candidates: usize,
    ) -> usize {
        use crate::ontology::{Class, axioms::Axiom};

        // ── propagate: a new edge carries its own subsumers along, and every ──
        // class *below* the endpoint inherits it too.  The input closure was
        // already transitive, so this only ever spreads the seeds' consequences.
        // `propagate_projected_seeds` is shared with the E40 closure below so
        // both passes close the same way. Rule (6) has to read the hierarchy
        // *after* rules (1)–(5) have landed, because the arms of a union only
        // acquire their domain edges in the first pass.

        // ── pre-scan: does the ontology have axioms that could seed anything? ──
        let mut has_intersection_super = false;
        let mut has_union_equivalence = false;
        let mut has_top_super = false;
        let mut has_role_hierarchy = false;
        let mut has_domain_axiom = false;
        // E40 triggers: a complex GCI (`E ⊑ D` with `E` non-named) and any
        // published object restriction. Without these the new rules (7)–(9)
        // have nothing to seed, so the common ontology still short-circuits.
        let mut has_complex_gci = false;
        let mut has_restriction = false;
        let is_restriction = |c: &ClassExpression| {
            matches!(
                c,
                ClassExpression::ObjectSomeValuesFrom { .. }
                    | ClassExpression::ObjectAllValuesFrom { .. }
            )
        };
        for axiom in ontology.axioms() {
            match axiom {
                Axiom::SubClassOf(sub) => {
                    has_intersection_super |=
                        matches!(sub.superclass, ClassExpression::ObjectIntersectionOf(_));
                    has_top_super |=
                        sub.subclass == ClassExpression::Class(Class::new(IRI::owl_thing()));
                    has_complex_gci |= !sub.subclass.is_named_class();
                    has_restriction |=
                        is_restriction(&sub.superclass) || is_restriction(&sub.subclass);
                }
                Axiom::EquivalentClasses(equiv) => {
                    for operand in &equiv.classes {
                        match operand {
                            ClassExpression::ObjectIntersectionOf(_) => {
                                has_intersection_super = true;
                            }
                            ClassExpression::ObjectUnionOf(_) => has_union_equivalence = true,
                            _ => {}
                        }
                        has_restriction |= is_restriction(operand);
                    }
                    has_top_super |= equiv
                        .classes
                        .iter()
                        .any(|c| *c == ClassExpression::Class(Class::new(IRI::owl_thing())));
                }
                Axiom::DisjointUnion(_) => has_union_equivalence = true,
                Axiom::ObjectPropertyDomain(_) | Axiom::DataPropertyDomain(_) => {
                    has_domain_axiom = true;
                }
                Axiom::SubObjectPropertyOf(_)
                | Axiom::EquivalentObjectProperties(_)
                | Axiom::SubDataPropertyOf(_)
                | Axiom::EquivalentDataProperties(_) => has_role_hierarchy = true,
                _ => {}
            }
        }
        if !has_intersection_super
            && !has_union_equivalence
            && !has_top_super
            && !has_role_hierarchy
            && !has_domain_axiom
            && !has_complex_gci
            && !has_restriction
        {
            return 0;
        }

        let t_pre = Instant::now();
        let owl_thing = ClassExpression::Class(Class::new(IRI::owl_thing()));
        let mut seeds: Vec<(ClassExpression, ClassExpression)> = Vec::new();
        debug!(
            "projection: pre-scan done in {:?} (has_int={has_intersection_super} has_union={has_union_equivalence} has_top={has_top_super} has_role={has_role_hierarchy} has_dom={has_domain_axiom})",
            t_pre.elapsed()
        );

        let t_rules123 = Instant::now();
        // (1) `X ⊑ E ⊓ F` ⇒ `X ⊑ E`, `X ⊑ F` (and recursively through nested
        // intersections).  Sound in *both* directions of an equivalence: the
        // `D ≡ E ⊓ F` half that matters is `D ⊑ E ⊓ F`.
        if has_intersection_super {
            for (sub, sups) in hierarchy.iter() {
                for sup in sups {
                    if matches!(sup, ClassExpression::ObjectIntersectionOf(_)) {
                        let mut conjuncts = Vec::new();
                        named_intersection_conjuncts(sup, &mut conjuncts);
                        for iri in conjuncts {
                            let target = ClassExpression::Class(Class::new(iri));
                            if target != *sub && !sups.contains(&target) {
                                seeds.push((sub.clone(), target));
                            }
                        }
                    }
                }
            }
        }

        // (2) `U ≡ A ⊔ B` ⇒ `A ⊑ U`, `B ⊑ U`.  Only the *equivalence* (or
        // `DisjointUnion`) form entitles us to move from a union to its arms:
        // `U ⊑ A ⊔ B` on its own does not make either arm a subclass of `U`.
        if has_union_equivalence {
            for axiom in ontology.axioms() {
                match axiom {
                    Axiom::EquivalentClasses(equiv) => {
                        for named in equiv.classes.iter().filter(|c| c.is_named_class()) {
                            for operand in &equiv.classes {
                                if let ClassExpression::ObjectUnionOf(arms) = operand {
                                    for arm in arms {
                                        if arm.is_named_class() && arm != named {
                                            seeds.push((arm.clone(), named.clone()));
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Axiom::DisjointUnion(disjoint) => {
                        for member in &disjoint.disjoint_classes {
                            if member.is_named_class() && member != &disjoint.class {
                                seeds.push((member.clone(), disjoint.class.clone()));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        // (3) `⊤ ⊑ φ` ⇒ `X ⊑ φ` for every class `X`.  `D ⊑ ⊤` edges are not in the
        // hierarchy (nothing records the trivial subsumption), so the closure can
        // never chain `X ⊑ ⊤ ⊑ φ` on its own.
        if has_top_super {
            let mut top_supers: Vec<ClassExpression> = Vec::new();
            for axiom in ontology.axioms() {
                match axiom {
                    Axiom::SubClassOf(sub) if sub.subclass == owl_thing => {
                        top_supers.push(sub.superclass.clone());
                    }
                    Axiom::EquivalentClasses(equiv) if equiv.classes.contains(&owl_thing) => {
                        for operand in &equiv.classes {
                            if *operand != owl_thing {
                                top_supers.push(operand.clone());
                            }
                        }
                    }
                    _ => {}
                }
            }
            top_supers.sort_by_key(std::string::ToString::to_string);
            top_supers.dedup();
            if !top_supers.is_empty() {
                for (sub, sups) in hierarchy.iter() {
                    for target in &top_supers {
                        if target != sub && !sups.contains(target) {
                            seeds.push((sub.clone(), target.clone()));
                        }
                    }
                }
            }
        }

        // Rules (4) and (5) both need the property hierarchies: build each
        // exactly once (`compute` walks every axiom and closes the whole
        // reachability map, and rule (5) has up to one domain per property).
        debug!(
            "projection: rules 1-3 took {:?} (seeds={})",
            t_rules123.elapsed(),
            seeds.len()
        );
        let mut object_roles: Option<
            crate::core::reasoner::property_hierarchy::ObjectPropertyHierarchy,
        > = None;
        let mut data_roles: Option<
            crate::core::reasoner::property_hierarchy::DataPropertyHierarchy,
        > = None;

        // (4) `R ⊑ R'` ⇒ `∃R.C ⊑ ∃R'.C`.  The seed is only useful when
        // `∃R'.C` is itself a hierarchy key — that is exactly the shape
        // `∃R'.C ⊑ Y` produces (GitHub #37.4: `RELAPPROXC4584 ⊑ ∃hasSubstance.X`
        // composed with `∃hasChemical.X ⊑ RELAPPROXC4701` under
        // `hasSubstance ⊑ hasChemical`).
        if has_role_hierarchy {
            // Group the *keyed* existentials by filler so the scan below is a
            // lookup rather than an O(keys) comparison per subsumer.
            let mut object_keys_by_filler: HashMap<ClassExpression, Vec<ObjectPropertyExpression>> =
                HashMap::new();
            let mut data_keys_by_filler: HashMap<
                crate::ontology::DataRange,
                Vec<DataPropertyExpression>,
            > = HashMap::new();
            for key in hierarchy.keys() {
                match key {
                    ClassExpression::ObjectSomeValuesFrom { property, filler } => {
                        object_keys_by_filler
                            .entry((**filler).clone())
                            .or_default()
                            .push(property.clone());
                    }
                    ClassExpression::DataSomeValuesFrom { property, filler } => {
                        data_keys_by_filler
                            .entry(filler.clone())
                            .or_default()
                            .push(property.clone());
                    }
                    _ => {}
                }
            }

            if !object_keys_by_filler.is_empty() {
                let roles = object_roles.get_or_insert_with(|| {
                    crate::core::reasoner::property_hierarchy::ObjectPropertyHierarchy::compute(
                        ontology,
                    )
                });
                // `strict_subs` walks the whole reachability map; resolve each
                // *candidate* role once rather than once per subsumer
                // occurrence (`R ⊑ R'` is symmetric with `R ∈ strict_subs(R')`).
                let mut subs_of_role: HashMap<
                    ObjectPropertyExpression,
                    HashSet<ObjectPropertyExpression>,
                > = HashMap::new();
                for role in object_keys_by_filler.values().flatten() {
                    subs_of_role
                        .entry(role.clone())
                        .or_insert_with(|| roles.subs(role));
                }
                for (sub, sups) in hierarchy.iter() {
                    for sup in sups {
                        if let ClassExpression::ObjectSomeValuesFrom { property, filler } = sup {
                            for super_role in
                                object_keys_by_filler.get(&(**filler)).into_iter().flatten()
                            {
                                if super_role != property
                                    && subs_of_role
                                        .get(super_role)
                                        .is_some_and(|subs| subs.contains(property))
                                {
                                    let target = ClassExpression::ObjectSomeValuesFrom {
                                        property: super_role.clone(),
                                        filler: filler.clone(),
                                    };
                                    if target != *sub && !sups.contains(&target) {
                                        seeds.push((sub.clone(), target));
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if !data_keys_by_filler.is_empty() {
                let roles = data_roles.get_or_insert_with(|| {
                    crate::core::reasoner::property_hierarchy::DataPropertyHierarchy::compute(
                        ontology,
                    )
                });
                // Same memoisation as the object block above.
                let mut subs_of_role: HashMap<
                    DataPropertyExpression,
                    HashSet<DataPropertyExpression>,
                > = HashMap::new();
                for role in data_keys_by_filler.values().flatten() {
                    subs_of_role
                        .entry(role.clone())
                        .or_insert_with(|| roles.subs(role));
                }
                for (sub, sups) in hierarchy.iter() {
                    for sup in sups {
                        if let ClassExpression::DataSomeValuesFrom { property, filler } = sup {
                            for super_role in data_keys_by_filler.get(filler).into_iter().flatten()
                            {
                                if super_role != property
                                    && subs_of_role
                                        .get(super_role)
                                        .is_some_and(|subs| subs.contains(property))
                                {
                                    let target = ClassExpression::DataSomeValuesFrom {
                                        property: super_role.clone(),
                                        filler: filler.clone(),
                                    };
                                    if target != *sub && !sups.contains(&target) {
                                        seeds.push((sub.clone(), target));
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // (5) **role domain** — `C ⊑ ∃P.D` and `ObjectPropertyDomain(P, E)` /
        // `DataPropertyDomain(P, E)` (with `P ⊑ P₀` for the domain's property)
        // ⇒ `C ⊑ E`, because `∃P.D ⊑ ∃P.⊤ ⊑ E`.
        //
        // The object half is already derived by `absorption.role_domains`, but
        // the **data** half was not derived anywhere: `role_domains` is keyed by
        // `ObjectPropertyExpression`, so a `DataPropertyDomain` axiom was never
        // consumed by the classification layer at all. That is GH-31/F-31 —
        // `BadHealthState ≡ DataSomeValuesFrom(ndvi, …)` never reached `Plant`
        // on `ontologies-test/greenhouse.ofn`, although the tableau derives it.
        // The object half is kept here too so the rule holds when absorption is
        // switched off (`reasoning.enable_absorption_classification = false`).
        let t_rules14 = Instant::now();
        if has_domain_axiom {
            let mut object_domains: Vec<(ObjectPropertyExpression, ClassExpression)> = Vec::new();
            let mut data_domains: Vec<(DataPropertyExpression, ClassExpression)> = Vec::new();
            for axiom in ontology.axioms() {
                match axiom {
                    Axiom::ObjectPropertyDomain(ax) => {
                        object_domains.push((ax.property.clone(), ax.domain.clone()));
                    }
                    Axiom::DataPropertyDomain(ax) => {
                        data_domains.push((ax.property.clone(), ax.domain.clone()));
                    }
                    _ => {}
                }
            }

            if !object_domains.is_empty() {
                let roles = object_roles.get_or_insert_with(|| {
                    crate::core::reasoner::property_hierarchy::ObjectPropertyHierarchy::compute(
                        ontology,
                    )
                });
                // Invert the lookup: `strict_subs` walks the whole
                // reachability map and returns a freshly allocated set, so
                // calling `supers(property)` once per (class, subsumer, domain)
                // triple made rule (5) the dominant cost of a classification —
                // 606 s of a 608 s run on `ore_ont_10006`. Resolve each
                // *domain* property once instead (`P ⊑ P0` is symmetric with
                // `P0 ∈ strict_subs(P)`), leaving the inner loop a hash lookup.
                //
                // The map depends only on `object_domains` and `roles`, never
                // on the class under consideration: building it **outside**
                // the per-class loop (it used to sit inside) is a pure
                // loop-invariant hoist — identical seeds, one construction
                // instead of one per named class (29 611 on `ore_ont_10006`).
                let mut domains_by_property: HashMap<
                    ObjectPropertyExpression,
                    Vec<&ClassExpression>,
                > = HashMap::new();
                for (domain_property, domain) in &object_domains {
                    let mut allowed = roles.subs(domain_property);
                    allowed.insert(domain_property.clone());
                    for property in allowed {
                        domains_by_property
                            .entry(property)
                            .or_default()
                            .push(domain);
                    }
                }
                for (sub, sups) in hierarchy.iter() {
                    let mut properties: Vec<ObjectPropertyExpression> = Vec::new();
                    for sup in sups {
                        collect_object_value_properties(sup, &mut properties);
                    }
                    for property in &properties {
                        for domain in domains_by_property.get(property).into_iter().flatten() {
                            if *domain != sub && !sups.contains(domain) {
                                seeds.push((sub.clone(), (*domain).clone()));
                            }
                        }
                    }
                }
            }

            if !data_domains.is_empty() {
                let roles = data_roles.get_or_insert_with(|| {
                    crate::core::reasoner::property_hierarchy::DataPropertyHierarchy::compute(
                        ontology,
                    )
                });
                // Same inversion as the object block above.
                let mut domains_by_property: HashMap<
                    DataPropertyExpression,
                    Vec<&ClassExpression>,
                > = HashMap::new();
                for (domain_property, domain) in &data_domains {
                    let mut allowed = roles.subs(domain_property);
                    allowed.insert(domain_property.clone());
                    for property in allowed {
                        domains_by_property
                            .entry(property)
                            .or_default()
                            .push(domain);
                    }
                }
                for (sub, sups) in hierarchy.iter() {
                    let mut properties: Vec<DataPropertyExpression> = Vec::new();
                    for sup in sups {
                        collect_data_value_properties(sup, &mut properties);
                    }
                    for property in &properties {
                        for domain in domains_by_property.get(property).into_iter().flatten() {
                            if *domain != sub && !sups.contains(domain) {
                                seeds.push((sub.clone(), (*domain).clone()));
                            }
                        }
                    }
                }
            }
        }

        debug!(
            "projection: rules 4-5 took {:?} (seeds={})",
            t_rules14.elapsed(),
            seeds.len()
        );
        let mut subclasses: HashMap<ClassExpression, Vec<ClassExpression>> = HashMap::new();
        for (sub, sups) in hierarchy.iter() {
            for sup in sups {
                subclasses.entry(sup.clone()).or_default().push(sub.clone());
            }
        }

        let t_close1 = Instant::now();
        let mut derived = if seeds.is_empty() {
            0
        } else {
            propagate_projected_seeds(hierarchy, &mut subclasses, seeds)
        };

        debug!(
            "projection: first close pass derived {derived} in {:?}",
            t_close1.elapsed()
        );
        // (6) **union coverage** — `DisjointUnion(C, [A₁..Aₙ])` is
        // `C ≡ A₁ ⊔ … ⊔ Aₙ`, and `C ≡ A ⊔ B` says the same; combined with
        // `Aᵢ ⊑ T` for *every* arm this gives `C ⊑ T`, since a disjunction all
        // of whose arms sit below `T` sits below `T` itself.
        //
        // Runs after (1)–(5) so an arm that only reaches `T` through a domain
        // edge (GH-31: `BadHealthState ⊑ Plant`) is already marked when the
        // intersection of the arms' subsumer sets is taken. The archetype is
        // `DisjointUnion(HealthState, Bad, Dead, Good)` — the three members all
        // get `Plant` from rule (5), and this propagates it to `HealthState`.
        if has_union_equivalence {
            let mut unions: Vec<(ClassExpression, Vec<ClassExpression>)> = Vec::new();
            for axiom in ontology.axioms() {
                match axiom {
                    Axiom::DisjointUnion(disjoint) => {
                        unions.push((disjoint.class.clone(), disjoint.disjoint_classes.clone()));
                    }
                    Axiom::EquivalentClasses(equiv) => {
                        for named in equiv.classes.iter().filter(|c| c.is_named_class()) {
                            for operand in &equiv.classes {
                                if let ClassExpression::ObjectUnionOf(arms) = operand {
                                    unions.push((named.clone(), arms.clone()));
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            let mut coverage: Vec<(ClassExpression, ClassExpression)> = Vec::new();
            for (head, arms) in unions {
                // Every arm must be a named key we can look up, and none may be
                // the head itself (that arm would make the step circular).
                if arms.is_empty() || arms.iter().any(|arm| !arm.is_named_class() || *arm == head) {
                    continue;
                }
                let Some(first) = arms.first() else { continue };
                let Some(common) = hierarchy.get(first).cloned() else {
                    continue;
                };
                for target in common {
                    if target == head {
                        continue;
                    }
                    let all = arms.iter().all(|arm| {
                        hierarchy
                            .get(arm)
                            .is_some_and(|sups| sups.contains(&target))
                    });
                    if all {
                        coverage.push((head.clone(), target));
                    }
                }
            }
            if !coverage.is_empty() {
                derived += propagate_projected_seeds(hierarchy, &mut subclasses, coverage);
            }
        }

        // (7)–(9) E40 — structural closure over **complex expressions**. The
        // rules above only propagate an existing edge or a role-monotone
        // existential whose *target is already a hierarchy key*. Consequently a
        // published `A ⊑ ∃R.B` never yielded `A ⊑ ∃S.B` for `R ⊑ S`, nor
        // `A ⊑ ∃R.C` for `B ⊑ C`, and a complex GCI `E ⊑ D` describing an
        // already-published `E` was never applied to the classes carrying it.
        // All three are elementary consequences of axioms plus edges this very
        // hierarchy already contains, so a bounded structural worklist (no
        // tableau per pair) publishes them. HermiT's taxonomy and the EL/RL/QL
        // profile reasoners are the oracle for the five fixtures.
        let t_e40 = Instant::now();
        let is_nothing_expr =
            |c: &ClassExpression| matches!(c, ClassExpression::Class(cls) if cls.is_nothing());
        let mut complex_gcis: Vec<(ClassExpression, ClassExpression)> = Vec::new();
        for axiom in ontology.axioms() {
            if let Axiom::SubClassOf(sub) = axiom
                && !sub.subclass.is_named_class()
                && !is_nothing_expr(&sub.superclass)
                && !matches!(&sub.superclass, ClassExpression::Class(c) if c.is_thing())
            {
                complex_gcis.push((sub.subclass.clone(), sub.superclass.clone()));
            }
        }
        let has_restriction_sup = hierarchy.values().any(|sups| {
            sups.iter().any(|s| {
                matches!(
                    s,
                    ClassExpression::ObjectSomeValuesFrom { .. }
                        | ClassExpression::ObjectAllValuesFrom { .. }
                )
            })
        });

        if has_restriction_sup || !complex_gcis.is_empty() {
            let mut e40_truncated = false;
            for round in 0..E40_MAX_PROJECTION_ROUNDS {
                let mut round_subclasses: HashMap<ClassExpression, Vec<ClassExpression>> =
                    HashMap::new();
                for (sub, sups) in hierarchy.iter() {
                    for sup in sups {
                        round_subclasses
                            .entry(sup.clone())
                            .or_default()
                            .push(sub.clone());
                    }
                }
                let mut seeds: Vec<(ClassExpression, ClassExpression)> = Vec::new();
                let mut new_keys: Vec<ClassExpression> = Vec::new();

                // (7) role-inclusion propagation on complex expressions and
                // (8) filler monotonicity, over every published restriction
                // edge. The structural `(source ⊑ target)` edge is seeded too:
                // it is what lets the OWL API `direct = true` filter recognise
                // the new pairs as indirect instead of direct.
                for (sub, sups) in hierarchy.iter() {
                    let published: Vec<ClassExpression> = sups.iter().cloned().collect();
                    for sup in &published {
                        match sup {
                            ClassExpression::ObjectSomeValuesFrom { property, filler } => {
                                let roles = object_roles.get_or_insert_with(|| {
                                    crate::core::reasoner::property_hierarchy::ObjectPropertyHierarchy::compute(ontology)
                                });
                                for super_role in roles.supers(property) {
                                    if !is_declared_object_role(&super_role) {
                                        continue;
                                    }
                                    let target = ClassExpression::ObjectSomeValuesFrom {
                                        property: super_role,
                                        filler: filler.clone(),
                                    };
                                    if !sups.contains(&target) {
                                        seeds.push((sup.clone(), target.clone()));
                                        seeds.push((sub.clone(), target.clone()));
                                        new_keys.push(sup.clone());
                                        new_keys.push(target);
                                    }
                                }
                                // `B ⊑ C` ⇒ `∃R.B ⊑ ∃R.C`.
                                if let ClassExpression::Class(bc) = &**filler {
                                    let b_expr = ClassExpression::Class(bc.clone());
                                    if let Some(b_sups) = hierarchy.get(&b_expr) {
                                        let cs: Vec<ClassExpression> = b_sups
                                            .iter()
                                            .filter(|c| {
                                                c.is_named_class()
                                                    && **c != b_expr
                                                    && !is_nothing_expr(c)
                                            })
                                            .cloned()
                                            .collect();
                                        for c in cs {
                                            let target = ClassExpression::ObjectSomeValuesFrom {
                                                property: property.clone(),
                                                filler: Box::new(c),
                                            };
                                            if !sups.contains(&target) {
                                                seeds.push((sup.clone(), target.clone()));
                                                seeds.push((sub.clone(), target.clone()));
                                                new_keys.push(sup.clone());
                                                new_keys.push(target);
                                            }
                                        }
                                    }
                                }
                            }
                            ClassExpression::ObjectAllValuesFrom { property, filler } => {
                                let roles = object_roles.get_or_insert_with(|| {
                                    crate::core::reasoner::property_hierarchy::ObjectPropertyHierarchy::compute(ontology)
                                });
                                for sub_role in roles.subs(property) {
                                    if !is_declared_object_role(&sub_role) {
                                        continue;
                                    }
                                    let target = ClassExpression::ObjectAllValuesFrom {
                                        property: sub_role,
                                        filler: filler.clone(),
                                    };
                                    if !sups.contains(&target) {
                                        seeds.push((sup.clone(), target.clone()));
                                        seeds.push((sub.clone(), target.clone()));
                                        new_keys.push(sup.clone());
                                        new_keys.push(target);
                                    }
                                }
                                // `B ⊑ C` ⇒ `∀R.C ⊑ ∀R.B` (contravariant).
                                if let ClassExpression::Class(cc) = &**filler {
                                    let c_expr = ClassExpression::Class(cc.clone());
                                    if let Some(bs) = round_subclasses.get(&c_expr) {
                                        let bs: Vec<ClassExpression> = bs
                                            .iter()
                                            .filter(|b| {
                                                b.is_named_class()
                                                    && **b != c_expr
                                                    && !is_nothing_expr(b)
                                            })
                                            .cloned()
                                            .collect();
                                        for b in bs {
                                            let target = ClassExpression::ObjectAllValuesFrom {
                                                property: property.clone(),
                                                filler: Box::new(b),
                                            };
                                            if !sups.contains(&target) {
                                                seeds.push((sup.clone(), target.clone()));
                                                seeds.push((sub.clone(), target.clone()));
                                                new_keys.push(sup.clone());
                                                new_keys.push(target);
                                            }
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }

                // (9) Structural GCI evaluation: for each complex `E ⊑ D`,
                // apply `D` to every class whose published superclass set
                // already satisfies `E` (`hierarchy_expr_satisfied` mirrors
                // `Tableau::node_satisfies_expression` over hierarchy edges).
                // Candidate enumeration is bounded by the configurable
                // `performance.max_type_candidates`; truncation is loud.
                for (lhs, rhs) in &complex_gcis {
                    let mut atoms = HashSet::new();
                    collect_named_classes(lhs, &mut atoms);
                    let mut candidates: HashSet<ClassExpression> = HashSet::new();
                    candidates.insert(lhs.clone());
                    if let Some(subs) = round_subclasses.get(lhs) {
                        candidates.extend(subs.iter().cloned());
                    }
                    for atom in &atoms {
                        candidates.insert(atom.clone());
                        if let Some(subs) = round_subclasses.get(atom) {
                            candidates.extend(subs.iter().cloned());
                        }
                    }
                    let mut candidates: Vec<ClassExpression> = candidates.into_iter().collect();
                    candidates.sort_by_key(std::string::ToString::to_string);
                    if max_complex_candidates > 0 && candidates.len() > max_complex_candidates {
                        warn!(
                            "E40 GCI candidate list for {} truncated to {} of {} candidates \
                             (performance.max_type_candidates); the remaining classes keep \
                             their pre-existing rows — incomplete, never wrong",
                            lhs,
                            max_complex_candidates,
                            candidates.len()
                        );
                        e40_truncated = true;
                        candidates.truncate(max_complex_candidates);
                    }
                    for x in candidates {
                        if x != *rhs
                            && hierarchy_expr_satisfied(&x, lhs, hierarchy)
                            && !hierarchy.get(&x).is_some_and(|s| s.contains(rhs))
                        {
                            seeds.push((x, rhs.clone()));
                        }
                    }
                }

                for key in new_keys {
                    hierarchy.entry(key).or_default();
                }
                let added = propagate_projected_seeds(hierarchy, &mut round_subclasses, seeds);
                derived += added;
                if added == 0 {
                    break;
                }
                if round + 1 == E40_MAX_PROJECTION_ROUNDS {
                    e40_truncated = true;
                }
            }
            if e40_truncated {
                warn!(
                    "E40 complex-expression projection was truncated \
                     (candidate cap or {E40_MAX_PROJECTION_ROUNDS}-round limit); \
                     some indirect superclasses may be absent — incomplete, never wrong"
                );
            }
        }
        debug!(
            "projection: E40 complex-expression closure took {:?}",
            t_e40.elapsed()
        );

        debug!("projection: total derived {derived}");
        derived
    }

    /// Classify object properties.
    ///
    /// Answers from the shared [`property_hierarchy::ObjectPropertyHierarchy`]
    /// closure (transitive `SubObjectPropertyOf`, equivalence reachability,
    /// inverse pairs, `top`/`bottom`) instead of pairwise asserted-edge
    /// checks, matching [`crate::core::reasoner::Reasoner::classify_object_properties`].
    pub fn classify_object_properties(
        &self,
        ontology: &OntologyRef,
        statistics: &mut ReasoningStatistics,
    ) -> Result<PropertyClassificationResult> {
        let start_time = Instant::now();

        info!("Starting object property classification");

        let ontology_guard = read_lock(
            ontology,
            "classification: reading ontology for object property classification",
        )?;

        let closure = crate::core::reasoner::property_hierarchy::ObjectPropertyHierarchy::compute(
            &ontology_guard,
        );

        // Get all object properties from the ontology
        let signature = ontology_guard.signature()?;
        let properties: Vec<ObjectPropertyExpression> = signature
            .object_properties
            .iter()
            .map(|p| ObjectPropertyExpression::ObjectProperty(p.clone()))
            .collect();

        let mut hierarchy = HashMap::new();

        info!("Classifying {} object properties", properties.len());

        for property in &properties {
            hierarchy.insert(property.clone(), closure.supers(property));
        }

        let result = PropertyClassificationResult::new_object_properties(hierarchy);

        let reasoning_time = start_time.elapsed();
        statistics.add_reasoning_time(reasoning_time);

        info!("Object property classification completed in {reasoning_time:?}");
        Ok(result)
    }

    /// Classify data properties (see [`Self::classify_object_properties`]).
    pub fn classify_data_properties(
        &self,
        ontology: &OntologyRef,
        statistics: &mut ReasoningStatistics,
    ) -> Result<PropertyClassificationResult> {
        let start_time = Instant::now();

        info!("Starting data property classification");

        let ontology_guard = read_lock(
            ontology,
            "classification: reading ontology for data property classification",
        )?;

        let closure = crate::core::reasoner::property_hierarchy::DataPropertyHierarchy::compute(
            &ontology_guard,
        );

        // Get all data properties from the ontology
        let signature = ontology_guard.signature()?;
        let properties: Vec<DataPropertyExpression> = signature
            .data_properties
            .iter()
            .map(|p| DataPropertyExpression::DataProperty(p.clone()))
            .collect();

        let mut hierarchy = HashMap::new();

        info!("Classifying {} data properties", properties.len());

        for property in &properties {
            hierarchy.insert(property.clone(), closure.supers(property));
        }

        let result = PropertyClassificationResult::new_data_properties(hierarchy);

        let reasoning_time = start_time.elapsed();
        statistics.add_reasoning_time(reasoning_time);

        info!("Data property classification completed in {reasoning_time:?}");
        Ok(result)
    }

    /// Perform realisation (find most specific classes for individuals)
    pub fn realize(
        &self,
        ontology: &OntologyRef,
        statistics: &mut ReasoningStatistics,
        cache: &mut CacheManager,
    ) -> Result<RealisationResult> {
        let start_time = Instant::now();

        info!("Starting realisation");

        // Check if we have a cached realisation result
        if let Some(cached_result) = cache.get_realisation_result(ontology) {
            debug!("Realisation result found in cache");
            return Ok(cached_result);
        }

        let ontology_guard =
            read_lock(ontology, "classification: reading ontology for realisation")?;

        // Get all named individuals and classes
        let individuals: Vec<Individual> = ontology_guard.signature()?.individuals.clone();

        let classes: Vec<ClassExpression> = ontology_guard
            .signature()?
            .classes
            .iter()
            .map(|c| ClassExpression::Class(c.clone()))
            .collect();

        let mut realisation = HashMap::new();

        info!(
            "Realizing {} individuals against {} classes",
            individuals.len(),
            classes.len()
        );

        // ── Build asserted named-class hierarchy indices ──────────────────────────
        // superclass_map: class IRI → Vec<direct named superclass IRIs>
        // Derived from SubClassOf(named, named) AND EquivalentClasses(named, named) axioms.
        let mut superclass_map: HashMap<IRI, Vec<IRI>> = HashMap::new();
        for axiom in ontology_guard.axioms() {
            match axiom {
                crate::ontology::axioms::Axiom::SubClassOf(ax)
                    if matches!(&ax.subclass, ClassExpression::Class(_)) =>
                {
                    match &ax.superclass {
                        ClassExpression::Class(superclass) => {
                            if let ClassExpression::Class(sub) = &ax.subclass {
                                superclass_map
                                    .entry(sub.iri.clone())
                                    .or_default()
                                    .push(superclass.iri.clone());
                            }
                        }
                        // `D ⊑ E ⊓ F` (and nested intersections) also entail
                        // `D ⊑ E` / `D ⊑ F`: the *named* conjuncts are
                        // named-superclass edges the upward BFS must walk
                        // (ISSUE "Realisation/query residuals").  Union /
                        // existential / universal / data-restriction
                        // superclasses are deliberately not decomposed — no
                        // named consequence follows from them.
                        ClassExpression::ObjectIntersectionOf(_) => {
                            if let ClassExpression::Class(sub) = &ax.subclass {
                                let mut conjuncts: Vec<IRI> = Vec::new();
                                Reasoner::named_conjuncts(&ax.superclass, &mut conjuncts);
                                for conjunct in conjuncts {
                                    if conjunct != sub.iri {
                                        superclass_map
                                            .entry(sub.iri.clone())
                                            .or_default()
                                            .push(conjunct);
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
                crate::ontology::axioms::Axiom::EquivalentClasses(ax) => {
                    // Collect all named classes in this equivalence group
                    let named: Vec<IRI> = ax
                        .classes
                        .iter()
                        .filter_map(|c| {
                            if let ClassExpression::Class(cls) = c {
                                Some(cls.iri.clone())
                            } else {
                                None
                            }
                        })
                        .collect();
                    // Add bidirectional edges so BFS treats them as mutually reachable
                    for i in 0..named.len() {
                        for j in 0..named.len() {
                            if i != j {
                                superclass_map
                                    .entry(named[i].clone())
                                    .or_default()
                                    .push(named[j].clone());
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        // Build a fast lookup: IRI → ClassExpression::Class for named classes
        let class_by_iri: HashMap<IRI, ClassExpression> = classes
            .iter()
            .filter_map(|ce| {
                if let ClassExpression::Class(c) = ce {
                    Some((c.iri.clone(), ce.clone()))
                } else {
                    None
                }
            })
            .collect();

        // ── Derived type candidates (bounded candidate policy) ─────────────────
        // The shared set from `Reasoner::derived_type_candidates`: named
        // operands of `EquivalentClasses` groups that contain a *complex*
        // operand (`A ≡ {a}`, `C ≡ ≥1 p.int`, …) **plus** the named heads of
        // complex GCIs (`∃R.C ⊑ D`, `A ⊓ B ⊑ D`) — membership in such a
        // class never appears as a `ClassAssertion`, yet it is a genuine type:
        // the individual that occurs inside the definition (e.g. the nominal
        // `a` of `A ≡ {a}`) or satisfies the GCI's left-hand side must be
        // realised with it.  Same bounded candidate policy as
        // `Reasoner::get_types` (core.rs): the list is capped by
        // `performance.max_type_candidates` and a truncation is signalled
        // (warn + `type_candidate_truncations`), never silent.
        let (defined_candidates, candidates_truncated) = Reasoner::bounded_type_candidates(
            Reasoner::derived_type_candidates(&ontology_guard),
            self.performance_config.max_type_candidates,
            "realize",
        );
        if candidates_truncated {
            statistics.type_candidate_truncations += 1;
        }

        // Classes with complex (non-named) expressions — always need structural or tableau check
        let complex_classes: Vec<&ClassExpression> = classes
            .iter()
            .filter(|ce| !matches!(ce, ClassExpression::Class(_)))
            .collect();

        for individual in &individuals {
            let mut instance_classes: HashSet<ClassExpression> = HashSet::new();

            // ── Step 1: collect explicitly asserted named types ──────────────────
            // Identity is compared as a whole `Individual`, so **anonymous**
            // individuals (`_:x`) get their own asserted types instead of
            // collapsing onto the shared "anonymous" fallback key (or, with an
            // `iri()`-based comparison, onto each other: `None == None`).
            let mut bfs: VecDeque<IRI> = VecDeque::new();
            let mut visited_iri: HashSet<IRI> = HashSet::new();

            for axiom in ontology_guard.axioms() {
                if let crate::ontology::axioms::Axiom::ClassAssertion(ca) = axiom
                    && ca.individual == *individual
                {
                    match &ca.class {
                        ClassExpression::Class(cls) => {
                            if visited_iri.insert(cls.iri.clone()) {
                                bfs.push_back(cls.iri.clone());
                                instance_classes.insert(ClassExpression::Class(cls.clone()));
                            }
                        }
                        other => {
                            // Complex asserted type — add directly
                            instance_classes.insert(other.clone());
                        }
                    }
                }
            }

            // ── Step 1b: memberships from *defined* classes ─────────────────────
            // `A ≡ {a}` (or any complex definition) makes the named class a type
            // of the individuals inside the definition without a ClassAssertion.
            // Feed hits into the Step 2 BFS so the asserted hierarchy still
            // closes upward from them.  (Without this, individuals that occur
            // only inside nominals — surfaced by the `signature()` fix for
            // CR-008 MAJOR #2 — would be realised with zero types and the OWL
            // API trait surface would miss them.)
            for candidate in &defined_candidates {
                if instance_classes.contains(candidate) {
                    continue;
                }
                // Domain/range head candidates with no complex definition are
                // decided entirely by the indexed told-ABox rule; the generic
                // checker would rebuild all of its axiom indices for every
                // (individual, candidate) pair. See `ToldTypeIndex`.
                let domain_range_iri = self
                    .with_told_index(&ontology_guard, |index| index.domain_range_only(candidate));
                let member = if let Some(iri) = domain_range_iri {
                    self.with_told_index(&ontology_guard, |index| {
                        index.domain_range_type(individual, &iri)
                    })
                } else {
                    self.check_instance_with_datatype_reasoning(
                        individual,
                        candidate,
                        &ontology_guard,
                    )
                    .unwrap_or(false)
                };
                if member {
                    instance_classes.insert(candidate.clone());
                    if let ClassExpression::Class(cls) = candidate
                        && visited_iri.insert(cls.iri.clone())
                    {
                        bfs.push_back(cls.iri.clone());
                    }
                }
            }

            // ── Step 2: close upward through asserted SubClassOf hierarchy ───────
            // Key property: if a ∈ D and D ⊑ C then a ∈ C (no tableau needed).
            while let Some(iri) = bfs.pop_front() {
                if let Some(supers) = superclass_map.get(&iri) {
                    for sup_iri in supers {
                        if visited_iri.insert(sup_iri.clone()) {
                            bfs.push_back(sup_iri.clone());
                            if let Some(ce) = class_by_iri.get(sup_iri) {
                                instance_classes.insert(ce.clone());
                            } else {
                                // Class is in the hierarchy but not in the signature (e.g. owl:Thing)
                                instance_classes.insert(ClassExpression::Class(
                                    crate::ontology::Class {
                                        iri: sup_iri.clone(),
                                    },
                                ));
                            }
                        }
                    }
                }
            }

            // ── Step 3: complex class expressions — try structural check, then tableau
            for class in &complex_classes {
                if instance_classes.contains(*class) {
                    continue;
                }
                if let Ok(true) =
                    self.check_instance_with_datatype_reasoning(individual, class, &ontology_guard)
                {
                    instance_classes.insert((*class).clone());
                } else if self
                    .task_service
                    .check_instance(individual, class, ontology, statistics, cache)?
                {
                    instance_classes.insert((*class).clone());
                }
            }

            // Named class membership not reachable via the hierarchy (SubClassOf /
            // EquivalentClasses BFS above) would require a precomputed TBox
            // classification pass.  We omit it here to keep realisation tractable.

            realisation.insert(individual.clone(), instance_classes);
        }

        let result = RealisationResult::new(realisation);

        // Cache the result
        cache.store_realisation_result(ontology, result.clone());

        let reasoning_time = start_time.elapsed();
        statistics.add_reasoning_time(reasoning_time);

        info!("Realisation completed in {reasoning_time:?}");
        Ok(result)
    }

    /// Get all unsatisfiable classes (equivalent to owl:Nothing)
    pub fn get_unsatisfiable_classes(
        &self,
        ontology: &OntologyRef,
        statistics: &mut ReasoningStatistics,
        cache: &mut CacheManager,
    ) -> Result<Vec<ClassExpression>> {
        let start_time = Instant::now();

        info!("Finding unsatisfiable classes");

        let ontology_guard = read_lock(
            ontology,
            "classification: reading ontology for unsatisfiable classes",
        )?;

        // Get all named classes from the ontology
        let signature = ontology_guard.signature()?;
        let classes: Vec<ClassExpression> = signature
            .classes
            .iter()
            .map(|c| ClassExpression::Class(c.clone()))
            .collect();

        let mut unsatisfiable_classes = Vec::new();

        for class in &classes {
            if let ClassExpression::Class(cls) = class
                && !self.task_service.check_satisfiability(
                    &cls.iri.to_string(),
                    ontology,
                    statistics,
                    cache,
                )?
            {
                unsatisfiable_classes.push(class.clone());
            }
        }

        let reasoning_time = start_time.elapsed();
        statistics.add_reasoning_time(reasoning_time);

        info!(
            "Found {} unsatisfiable classes in {reasoning_time:?}",
            unsatisfiable_classes.len()
        );
        Ok(unsatisfiable_classes)
    }

    /// Get all superclasses of a class expression
    ///
    /// # Panics
    ///
    /// Panics if the ontology signature cannot be extracted.
    pub fn get_superclasses(
        &self,
        concept: &ClassExpression,
        ontology: &OntologyRef,
        statistics: &mut ReasoningStatistics,
        _direct: bool,
        cache: &mut CacheManager,
    ) -> Result<Vec<ClassExpression>> {
        // Fast path: named class already classified → answer from the cache.
        if let Some(classif) = &self.classification_cache
            && let Some(sups) = classif.hierarchy.get(concept)
        {
            let out: Vec<ClassExpression> =
                sups.iter().filter(|s| *s != concept).cloned().collect();
            return Ok(out);
        }

        let ontology_guard = read_lock(
            ontology,
            "classification: reading ontology for get_superclasses",
        )?;
        let mut superclasses = Vec::new();

        // Get all classes from the signature
        for class in &ontology_guard
            .signature()
            .expect("Failed to extract ontology signature")
            .classes
        {
            let class_expr = ClassExpression::Class(class.clone());
            if self.task_service.check_subsumption_expressions(
                concept,
                &class_expr,
                ontology,
                statistics,
                cache,
            )? && concept != &class_expr
            {
                superclasses.push(class_expr);
            }
        }

        Ok(superclasses)
    }

    /// Get all subclasses of a class expression
    pub fn get_subclasses(
        &self,
        concept: &ClassExpression,
        ontology: &OntologyRef,
        _direct: bool,
    ) -> Result<Vec<ClassExpression>> {
        // Fast path: named class already classified → O(1) via subsumees index.
        if let ClassExpression::Class(_) = concept
            && let Some(classif) = &self.classification_cache
            && let Some(subs) = classif.subsumees.get(concept)
        {
            return Ok(subs.iter().cloned().collect());
        }

        let ontology_guard = read_lock(
            ontology,
            "classification: reading ontology for get_subclasses",
        )?;
        let mut subclasses = Vec::new();

        if let ClassExpression::Class(target_class) = concept {
            debug!("Looking for subclasses of: {}", target_class.iri.as_str());

            // Look for SubClassOf axioms in the ontology
            for axiom in ontology_guard.axioms() {
                if let crate::ontology::axioms::Axiom::SubClassOf(subclass_axiom) = axiom {
                    // Check if the superclass matches our target
                    if let ClassExpression::Class(super_class) = &subclass_axiom.superclass
                        && target_class.iri.as_str() == super_class.iri.as_str()
                    {
                        subclasses.push(subclass_axiom.subclass.clone());
                    }
                }
            }
        }

        Ok(subclasses)
    }

    /// Get all equivalent classes of a class expression
    pub fn get_equivalent_classes(
        &self,
        concept: &ClassExpression,
        ontology: &OntologyRef,
        statistics: &mut ReasoningStatistics,
        cache: &mut CacheManager,
    ) -> Result<Vec<ClassExpression>> {
        let ontology_guard = read_lock(
            ontology,
            "classification: reading ontology for get_equivalent_classes",
        )?;
        let mut equivalent_classes = Vec::new();

        // Special handling for union queries - check DisjointUnion axioms
        if let ClassExpression::ObjectUnionOf(union_classes) = concept {
            debug!(
                "Processing union query with {} classes",
                union_classes.len()
            );
            // Find any DisjointUnion axiom that matches this union
            for axiom in ontology_guard.axioms() {
                if let crate::ontology::axioms::Axiom::DisjointUnion(disjoint_union) = axiom {
                    // Check if the union in the query matches the disjoint classes in this axiom
                    if self.union_matches_disjoint_classes(
                        union_classes,
                        &disjoint_union.disjoint_classes,
                    ) {
                        equivalent_classes.push(disjoint_union.class.clone());
                    }
                }
            }
        }

        // Fast path: named class already classified → answer from `equivalents`.
        if let ClassExpression::Class(_) = concept
            && let Some(classif) = &self.classification_cache
            && let Some(eqs) = classif.equivalents.get(concept)
        {
            equivalent_classes.extend(eqs.iter().cloned());
            return Ok(equivalent_classes);
        }

        // General case: Check all classes from the signature for bidirectional subsumption
        for class in &ontology_guard.signature()?.classes {
            let class_expr = ClassExpression::Class(class.clone());
            if concept != &class_expr {
                let subsumes_1_2 = self.task_service.check_subsumption_expressions(
                    concept,
                    &class_expr,
                    ontology,
                    statistics,
                    cache,
                )?;
                let subsumes_2_1 = self.task_service.check_subsumption_expressions(
                    &class_expr,
                    concept,
                    ontology,
                    statistics,
                    cache,
                )?;
                if subsumes_1_2 && subsumes_2_1 {
                    equivalent_classes.push(class_expr);
                }
            }
        }

        Ok(equivalent_classes)
    }

    /// Get all instances of a class expression
    pub fn get_instances(
        &self,
        concept: &ClassExpression,
        ontology: &OntologyRef,
        statistics: &mut ReasoningStatistics,
        _direct: bool,
        cache: &mut CacheManager,
    ) -> Result<Vec<Individual>> {
        let individuals = {
            let ontology_guard = read_lock(
                ontology,
                "classification: reading ontology for get_instances individuals",
            )?;
            // Get all individuals from the signature.  Nominal-only individuals
            // (`a` in `A ≡ ObjectOneOf({a})`, or in `ObjectHasValue(r.{a})`) are
            // included by `Ontology::signature()` itself since the CR-008
            // MAJOR #2 root fix, so the temporary `CollectIndividuals` walker
            // that used to be merged in here has been removed: `signature()` is
            // now a superset of what that walk collected (it also covers SWRL
            // atoms, which the walker does not traverse).

            ontology_guard.signature()?.individuals.clone()
        }; // Drop the read lock here

        let mut instances = Vec::new();
        let mut determined: HashSet<Individual> = HashSet::new();

        // Fast path: named class — reuse the classification result to answer
        // instances whose asserted types are subclasses of `concept` without
        // running a tableau per individual.
        if let ClassExpression::Class(_) = concept
            && let Some(classif) = &self.classification_cache
        {
            let subclasses: HashSet<ClassExpression> =
                classif.subsumees.get(concept).cloned().unwrap_or_default();
            let asserted_types: HashMap<Individual, Vec<ClassExpression>> = {
                let ontology_guard = read_lock(
                    ontology,
                    "classification: reading ontology for get_instances asserted types",
                )?;
                let mut types: HashMap<Individual, Vec<ClassExpression>> = HashMap::new();
                for axiom in ontology_guard.axioms() {
                    if let crate::ontology::axioms::Axiom::ClassAssertion(assertion) = axiom {
                        types
                            .entry(assertion.individual.clone())
                            .or_default()
                            .push(assertion.class.clone());
                    }
                }
                types
            };
            for individual in &individuals {
                let is_instance = asserted_types.get(individual).is_some_and(|types| {
                    types
                        .iter()
                        .any(|t| *t == *concept || subclasses.contains(t))
                });
                if is_instance {
                    instances.push(individual.clone());
                    determined.insert(individual.clone());
                }
            }
        }

        for individual in &individuals {
            if determined.contains(individual) {
                continue;
            }

            // First, try datatype reasoning for certain class expressions
            let mut is_instance = false;

            // Try direct datatype reasoning first
            {
                let ontology_guard = read_lock(
                    ontology,
                    "classification: reading ontology for get_instances datatype reasoning",
                )?;
                if let Ok(true) = self.check_instance_with_datatype_reasoning(
                    individual,
                    concept,
                    &ontology_guard,
                ) {
                    is_instance = true;
                }
            }

            // If not determined by datatype reasoning, use tableau
            if !is_instance {
                is_instance = self
                    .task_service
                    .check_instance(individual, concept, ontology, statistics, cache)?;
            }

            if is_instance {
                instances.push(individual.clone());
            }
        }

        Ok(instances)
    }

    // Private helper methods

    /// Discover inferred classes from complex axioms (equivalent classes, union classes, etc.)
    fn discover_inferred_classes(&self, _ontology: &Ontology) -> Result<Vec<ClassExpression>> {
        let inferred_classes = Vec::new();

        // For now, let's simplify this to avoid complex pattern matching issues
        // The main classification should handle the basic relationships

        Ok(inferred_classes)
    }

    /// Check subsumption using axioms from the ontology.
    ///
    /// `index` is the one-time [`SubsumptionAxiomIndex`] built before Phase 3.
    /// The control flow below is byte-identical to the version that scanned
    /// `ontology.axioms()` linearly — only the three scans became lookups, in
    /// the same axiom order, so every pair keeps its answer (F4).
    fn check_subsumption_from_axioms(
        &self,
        subclass: &ClassExpression,
        superclass: &ClassExpression,
        index: &SubsumptionAxiomIndex,
    ) -> Result<bool> {
        let mut visited = HashSet::new();
        self.check_subsumption_from_axioms_with_visited(subclass, superclass, index, &mut visited)
    }

    fn check_subsumption_from_axioms_with_visited(
        &self,
        subclass: &ClassExpression,
        superclass: &ClassExpression,
        index: &SubsumptionAxiomIndex,
        visited: &mut HashSet<(ClassExpression, ClassExpression)>,
    ) -> Result<bool> {
        // Prevent infinite recursion
        let key = (subclass.clone(), superclass.clone());
        if visited.contains(&key) {
            return Ok(false);
        }
        visited.insert(key);

        // (was: scan every `SubClassOf` axiom for one whose pair matches)
        if index
            .direct
            .get(subclass)
            .is_some_and(|sups| sups.iter().any(|sup| sup == superclass))
        {
            return Ok(true);
        }

        // (was: scan every `EquivalentClasses` axiom) — groups are stored per
        // member in axiom order, so the recursion order is unchanged.
        if let Some(groups) = index.equivalent.get(subclass) {
            for classes in groups {
                if classes.contains(subclass) && classes.contains(superclass) {
                    return Ok(true);
                }

                // If subclass is equivalent to something that is a subclass of superclass
                for equiv_class in classes {
                    if equiv_class != subclass
                        && self.check_subsumption_from_axioms_with_visited(
                            equiv_class,
                            superclass,
                            index,
                            visited,
                        )?
                    {
                        return Ok(true);
                    }
                }
            }
        }

        // (was: scan every `DisjointUnion` axiom) — deliberately an ordered
        // `Vec`, not a per-member map: each axiom is visited in source order
        // and both of its roles are checked, exactly as before.
        for (members, head) in &index.disjoint_unions {
            // If subclass is one of the disjoint classes, it's a subclass of the union class
            if members.contains(subclass) {
                if *head == *superclass {
                    return Ok(true);
                }
                // Also check if the union class is a subclass of superclass
                if self
                    .check_subsumption_from_axioms_with_visited(head, superclass, index, visited)?
                {
                    return Ok(true);
                }
            }

            // If subclass is the union class and superclass is owl:Thing or a superclass of the union
            if head == subclass
                && let ClassExpression::Class(super_cls) = superclass
                && super_cls.iri.as_str() == "http://www.w3.org/2002/07/owl#Thing"
            {
                return Ok(true);
            }
        }

        // Check for transitive subsumption
        self.check_transitive_subsumption_with_visited(subclass, superclass, index, visited)
    }

    /// Check transitive subsumption relationships
    fn check_transitive_subsumption_with_visited(
        &self,
        subclass: &ClassExpression,
        superclass: &ClassExpression,
        index: &SubsumptionAxiomIndex,
        _visited: &mut HashSet<(ClassExpression, ClassExpression)>,
    ) -> Result<bool> {
        // Recursion is already guarded by the caller's `visited` set; the
        // top-level pair is inserted by `check_subsumption_from_axioms_with_visited`
        // *before* this is reached, so we must not bail on it here (that would
        // make the direct `A ⊑ owl:Thing` / transitive cases always report
        // false and force an expensive tableau probe).  Cycle protection for
        // the DFS below is handled by `local_visited`.

        // Use a simple depth-first search to find transitive relationships
        let mut local_visited = HashSet::new();
        let mut stack = vec![subclass.clone()];

        while let Some(current) = stack.pop() {
            if local_visited.contains(&current) {
                continue;
            }
            local_visited.insert(current.clone());

            // Check direct subsumption — `index.direct[current]` is the same
            // list of `SubClassOf(current, ·)` axioms, in the same axiom order
            // the linear scan produced.
            if let Some(sups) = index.direct.get(&current) {
                for sup in sups {
                    if *sup == *superclass {
                        return Ok(true);
                    }
                    // Add to stack for further exploration
                    if !local_visited.contains(sup) {
                        stack.push(sup.clone());
                    }
                }
            }
        }

        // Check if subclass is ultimately a subclass of owl:Thing
        if let ClassExpression::Class(super_class) = superclass
            && super_class.iri.as_str() == "http://www.w3.org/2002/07/owl#Thing"
        {
            // Everything is a subclass of owl:Thing except owl:Nothing
            if let ClassExpression::Class(sub_class) = subclass {
                return Ok(sub_class.iri.as_str() != "http://www.w3.org/2002/07/owl#Nothing");
            }
            return Ok(true);
        }

        Ok(false)
    }

    /// Check if a union expression matches the disjoint classes in a `DisjointUnion` axiom
    fn union_matches_disjoint_classes(
        &self,
        union_classes: &[ClassExpression],
        disjoint_classes: &[ClassExpression],
    ) -> bool {
        // Recursively extract all classes from the union (handling nested unions)
        let mut union_iris = HashSet::new();
        for expr in union_classes {
            self.extract_all_union_classes(expr, &mut union_iris);
        }

        let disjoint_iris: HashSet<String> = disjoint_classes
            .iter()
            .filter_map(|expr| {
                if let ClassExpression::Class(class) = expr {
                    Some(class.iri.to_string())
                } else {
                    None
                }
            })
            .collect();

        // The union matches if it contains exactly the same classes as the disjoint union
        union_iris == disjoint_iris && !union_iris.is_empty()
    }

    /// Recursively extract all class IRIs from a union expression (handling nested unions)
    fn extract_all_union_classes(&self, expr: &ClassExpression, result: &mut HashSet<String>) {
        self.extract_all_union_classes_with_depth(expr, result, 0);
    }

    /// Maximum recursion depth for union extraction to prevent stack overflow
    const MAX_UNION_EXTRACTION_DEPTH: usize = 500;

    fn extract_all_union_classes_with_depth(
        &self,
        expr: &ClassExpression,
        result: &mut HashSet<String>,
        depth: usize,
    ) {
        // Prevent stack overflow on deeply nested unions
        if depth > Self::MAX_UNION_EXTRACTION_DEPTH {
            return;
        }

        match expr {
            ClassExpression::Class(class) => {
                result.insert(class.iri.to_string());
            }
            ClassExpression::ObjectUnionOf(union_classes) => {
                for nested_expr in union_classes {
                    self.extract_all_union_classes_with_depth(nested_expr, result, depth + 1);
                }
            }
            _ => {
                // For other expressions, we don't extract classes
            }
        }
    }

    /// Check if one object property is a subproperty of another
    ///
    /// Superseded by [`crate::core::reasoner::property_hierarchy::ObjectPropertyHierarchy`]
    /// for hierarchy queries; kept for the asserted-edge chain helpers below.
    #[allow(dead_code)]
    fn is_subproperty_of(
        &self,
        subproperty: &ObjectPropertyExpression,
        superproperty: &ObjectPropertyExpression,
        ontology: &Ontology,
    ) -> Result<bool> {
        // Check for direct SubObjectPropertyOf axioms
        for axiom in ontology.axioms() {
            if let crate::ontology::axioms::Axiom::SubObjectPropertyOf(sub_axiom) = axiom
                && &sub_axiom.sub_property == subproperty
                && &sub_axiom.super_property == superproperty
            {
                return Ok(true);
            }
        }

        // Add sophisticated property chain reasoning
        self.check_property_chain_entailment(subproperty, superproperty, ontology)
    }

    /// Check property chain entailment for complex property relationships
    #[allow(dead_code)]
    fn check_property_chain_entailment(
        &self,
        subproperty: &ObjectPropertyExpression,
        superproperty: &ObjectPropertyExpression,
        ontology: &Ontology,
    ) -> Result<bool> {
        // Check for property chain axioms that might imply this relationship
        for axiom in ontology.axioms() {
            if let crate::ontology::axioms::Axiom::SubObjectPropertyOf(sub_axiom) = axiom {
                // Check if the superproperty is involved in property chains
                if &sub_axiom.super_property == superproperty
                    && let ObjectPropertyExpression::PropertyChain(chain) = &sub_axiom.sub_property
                {
                    // Check if subproperty is part of this chain or can be derived from it
                    if self.property_in_chain_or_derivable(subproperty, chain, ontology)? {
                        return Ok(true);
                    }
                }
            }
        }

        Ok(false)
    }

    /// Check if a property is in a chain or derivable from it
    fn property_in_chain_or_derivable(
        &self,
        property: &ObjectPropertyExpression,
        chain: &[ObjectPropertyExpression],
        ontology: &Ontology,
    ) -> Result<bool> {
        // Direct membership in chain
        if chain.contains(property) {
            return Ok(true);
        }

        // Check if property is equivalent to the entire chain
        if chain.len() == 1 && &chain[0] == property {
            return Ok(true);
        }

        // Check if property is a subproperty of any property in the chain
        for chain_prop in chain {
            if self.is_subproperty_of(property, chain_prop, ontology)? {
                return Ok(true);
            }
        }

        Ok(false)
    }

    /// Check if one data property is a subproperty of another.
    ///
    /// Superseded by [`crate::core::reasoner::property_hierarchy::DataPropertyHierarchy`]
    /// for hierarchy queries; kept for callers that need the raw asserted
    /// edge check.
    #[allow(dead_code)]
    fn is_data_subproperty_of(
        &self,
        subproperty: &DataPropertyExpression,
        superproperty: &DataPropertyExpression,
        ontology: &Ontology,
    ) -> Result<bool> {
        // Check for direct SubDataPropertyOf axioms
        for axiom in ontology.axioms() {
            if let crate::ontology::axioms::Axiom::SubDataPropertyOf(sub_axiom) = axiom
                && &sub_axiom.sub_property == subproperty
                && &sub_axiom.super_property == superproperty
            {
                return Ok(true);
            }
        }

        Ok(false)
    }

    /// Get types of a given individual
    ///
    /// # Panics
    ///
    /// Panics if an individual's IRI cannot be converted to a URL.
    pub fn get_types(
        &self,
        individual: &str,
        direct: bool,
        ontology: &OntologyRef,
        statistics: &mut ReasoningStatistics,
    ) -> Result<Vec<String>> {
        info!("Getting types for individual: {individual}");

        let ontology_guard = read_lock(ontology, "classification: reading ontology for get_types")?;
        let mut types = Vec::new();

        // Find all class assertions for this individual
        for axiom in ontology_guard.axioms() {
            if let crate::ontology::axioms::Axiom::ClassAssertion(assertion) = axiom
                && let crate::ontology::Individual::Named(ind) = &assertion.individual
                && ind.iri.as_str() == individual
                && let ClassExpression::Class(class) = &assertion.class
            {
                types.push(class.iri.to_string());
            }
        }

        // If direct is false, also infer types through subclass relationships
        if !direct {
            let mut all_types = HashSet::new();
            for t in &types {
                all_types.insert(t.clone());

                // Get all superclasses of this type
                // Convert string to ClassExpression for the call
                let class_expr = ClassExpression::Class(crate::ontology::Class {
                    iri: crate::ontology::IRI::new(t)
                        .to_url()
                        .expect("Failed to convert IRI to URL")
                        .into(),
                });
                if let Ok(supertypes) = {
                    let mut local_cache = CacheManager::default();
                    self.get_superclasses(
                        &class_expr,
                        ontology,
                        statistics,
                        false,
                        &mut local_cache,
                    )
                } {
                    for supertype in supertypes {
                        if let ClassExpression::Class(class) = supertype {
                            all_types.insert(class.iri.to_string());
                        }
                    }
                }
            }
            types = all_types.into_iter().collect();
        }

        types.sort();
        Ok(types)
    }

    /// Get object property values for an individual
    pub fn get_object_property_values(
        &self,
        individual: &str,
        property: &str,
        ontology: &OntologyRef,
        _statistics: &mut ReasoningStatistics,
    ) -> Result<Vec<String>> {
        info!("Getting object property values for {individual} -> {property}");

        let ontology_guard = read_lock(
            ontology,
            "classification: reading ontology for get_object_property_values",
        )?;
        let mut values = Vec::new();

        // Find all object property assertions for this individual and property
        for axiom in ontology_guard.axioms() {
            if let crate::ontology::axioms::Axiom::ObjectPropertyAssertion(assertion) = axiom
                && let (
                    crate::ontology::Individual::Named(subj),
                    crate::ontology::Individual::Named(obj),
                ) = (&assertion.source, &assertion.target)
                && subj.iri.as_str() == individual
                && let ObjectPropertyExpression::ObjectProperty(prop) = &assertion.property
                && prop.iri.as_str() == property
            {
                values.push(obj.iri.to_string());
            }
        }

        values.sort();
        Ok(values)
    }

    /// Get data property values for an individual
    pub fn get_data_property_values(
        &self,
        individual: &str,
        property: &str,
        ontology: &OntologyRef,
        _statistics: &mut ReasoningStatistics,
    ) -> Result<Vec<String>> {
        info!("Getting data property values for {individual} -> {property}");

        let ontology_guard = read_lock(
            ontology,
            "classification: reading ontology for get_data_property_values",
        )?;
        let mut values = Vec::new();

        // Find all data property assertions for this individual and property
        for axiom in ontology_guard.axioms() {
            if let crate::ontology::axioms::Axiom::DataPropertyAssertion(assertion) = axiom
                && let crate::ontology::Individual::Named(subj) = &assertion.individual
                && subj.iri.as_str() == individual
            {
                let DataPropertyExpression::DataProperty(prop) = &assertion.property;
                if prop.iri.as_str() == property {
                    values.push(assertion.value.to_string());
                }
            }
        }

        values.sort();
        Ok(values)
    }

    /// Check if an individual satisfies a datatype restriction based on its data property values
    /// This is a helper for proper datatype reasoning
    fn check_datatype_restriction_satisfaction(
        &self,
        individual: &Individual,
        property: &DataPropertyExpression,
        data_range: &crate::ontology::DataRange,
        ontology: &Ontology,
    ) -> Result<bool> {
        // Get all data property values for this individual and property
        // (whole-`Individual` identity: anonymous individuals match too).
        let mut has_matching_value = false;

        for axiom in ontology.axioms() {
            if let crate::ontology::axioms::Axiom::DataPropertyAssertion(assertion) = axiom
                && assertion.individual == *individual
            {
                // Check if this is the right property
                if self.data_properties_match(property, &assertion.property) {
                    // Check if the value satisfies the data range. An ignored
                    // unsupported datatype/facet is *arbitrary*: never assert
                    // membership from it, and never turn it into a task error.
                    match self.literal_satisfies_data_range(&assertion.value, data_range) {
                        Ok(true) => {
                            has_matching_value = true;
                            break;
                        }
                        Ok(false) => {}
                        Err(error) if DatatypeValidator::is_ignored_unsupported(&error) => {}
                        Err(error) => return Err(error),
                    }
                }
            }
        }

        Ok(has_matching_value)
    }

    /// Check if two object properties match (simple IRI equality; inverse and chains are not unfolded)
    fn object_properties_match(
        &self,
        prop1: &ObjectPropertyExpression,
        prop2: &ObjectPropertyExpression,
    ) -> bool {
        use crate::ontology::ObjectPropertyExpression;
        match (prop1, prop2) {
            (
                ObjectPropertyExpression::ObjectProperty(p1),
                ObjectPropertyExpression::ObjectProperty(p2),
            ) => p1.iri == p2.iri,
            _ => false,
        }
    }

    /// Check if two data properties match
    fn data_properties_match(
        &self,
        prop1: &DataPropertyExpression,
        prop2: &DataPropertyExpression,
    ) -> bool {
        match (prop1, prop2) {
            (
                DataPropertyExpression::DataProperty(p1),
                DataPropertyExpression::DataProperty(p2),
            ) => p1.iri == p2.iri,
        }
    }

    /// Check if a literal value satisfies a data range (with facet restrictions).
    ///
    /// Delegates to the shared value-space engine in [`datatype_validation`] so that
    /// classification and the tableau agree on facet evaluation (length/pattern/
    /// totalDigits/fractionDigits/langRange in addition to the numeric ordering facets),
    /// user-defined datatypes (`DatatypeDefinition`) and `owl:real`/`owl:rational`.
    fn literal_satisfies_data_range(
        &self,
        literal: &crate::ontology::Literal,
        data_range: &crate::ontology::DataRange,
    ) -> Result<bool> {
        self.datatype_validator
            .literal_satisfies_data_range(literal, data_range)
    }

    /// Enhanced instance checking that also checks datatype restrictions
    /// This checks if an individual satisfies a class expression based on data property values
    ///
    /// # Re-entrancy
    ///
    /// Every call runs under the general [`INSTANCE_EVAL_STACK`] guard keyed
    /// on `(individual key, whole class expression)`: a state that is already
    /// being evaluated higher up the stack returns a conservative `Ok(false)`
    /// instead of recursing.  This bounds *all* recursive paths through this
    /// method — the complex-expression branch (`check_complex_expression`
    /// operands, existential fillers) and Strategies 3/5/6 alike — and is the
    /// termination guarantee for cyclic `TBoxes` (`A ≡ ∃r.B` / `B ≡ ∃r.A`,
    /// self-referential `C ≡ C ⊓ D`) and for the nested defined-subclass
    /// (Strategy 5) re-entry that previously re-evaluated the same query state
    /// from sibling paths after the helper-scoped [`DEFINED_EVAL_STACK`] keys
    /// had already popped.  [`INSTANCE_EVAL_MAX_DEPTH`] (256) is a hard second
    /// safety net against unbounded *distinct*-state nesting.  Cut states are
    /// conservative `false`: every caller keeps its tableau snapshot /
    /// `task_service.check_instance` fallback, which remains authoritative.
    pub fn check_instance_with_datatype_reasoning(
        &self,
        individual: &Individual,
        class_expr: &ClassExpression,
        ontology: &Ontology,
    ) -> Result<bool> {
        // General re-entrancy guard — see the method docs.  Keyed on the
        // whole `ClassExpression` (Hash + Eq), so nested evaluation of the
        // *same* state — through any alternation of class expressions,
        // fillers and named classes — is cut here before any strategy runs.
        let Some(_guard) = InstanceEvalGuard::enter((individual.to_string(), class_expr.clone()))
        else {
            // Cycle or depth cap: conservative false; the caller's tableau
            // snapshot fallback remains authoritative.
            return Ok(false);
        };
        // Handle specific class expression types that we can check directly
        match class_expr {
            ClassExpression::Class(cls) => {
                // Strategy 1: Check if individual is directly asserted to be in this class
                if self.check_explicit_class_assertion(individual, cls, ontology)? {
                    return Ok(true);
                }

                // Strategy 2: Check if individual is asserted to be in a subclass of this class
                // Get all asserted types of the individual. The stable key is
                // the `Individual` Display form (named → IRI, anonymous →
                // `_:id`); it also keys the defined-evaluation cycle guard.
                let individual_key = individual.to_string();
                let mut asserted_classes = Vec::new();

                for axiom in ontology.axioms() {
                    if let crate::ontology::axioms::Axiom::ClassAssertion(assertion) = axiom
                        && assertion.individual == *individual
                        && let ClassExpression::Class(asserted_cls) = &assertion.class
                    {
                        asserted_classes.push(asserted_cls.iri.clone());
                    }
                }

                // Check if any of the asserted classes is a subclass of the target class
                for asserted_class_iri in &asserted_classes {
                    if self.is_subclass_of_iri(asserted_class_iri, &cls.iri, ontology)? {
                        return Ok(true);
                    }
                }

                // Strategy 3: Check if there's an EquivalentClasses axiom that defines this class
                // with a complex expression we can evaluate.  Runs under the
                // `DEFINED_EVAL_STACK` cycle guard: a definition that (transitively)
                // references this very (individual, class) pair — `C ≡ C ⊓ …`, or
                // `C ≡ D ⊓ …` with `D ≡ C ⊓ …` — would otherwise recurse forever; the
                // re-entered evaluation is skipped (conservative `false`, the tableau
                // snapshot remains the caller's fallback).
                if self.check_own_equivalent_definition(
                    individual,
                    &cls.iri,
                    &individual_key,
                    ontology,
                )? {
                    return Ok(true);
                }

                // Strategy 4: iterative BFS through the named subclass hierarchy.
                // Direct subclasses are checked with ClassAssertion axioms only (no
                // recursive call — avoids a stack overflow on large ontologies, e.g.
                // 2995 classes deep); *defined* subclasses additionally get their
                // complex equivalent definition evaluated (Strategy 5, guarded by
                // `DEFINED_EVAL_STACK` for termination), and every visited class —
                // including `C` itself — gets its complex GCIs
                // (`SubClassOf(E, I)`, Strategy 6) evaluated for the individual.
                {
                    // Pre-build, in ONE pass over the axioms:
                    //  * `subclass_index`: superclass-IRI → named subclasses
                    //    (SubClassOf named→named, the named-conjunct
                    //    decompositions of `SubClassOf(D, E ⊓ …)` /
                    //    `EquivalentClasses(D, E ⊓ …)` — both entail
                    //    `D ⊑ E` —, DisjointUnion members, and the
                    //    bidirectional edges of EquivalentClasses(named, named) —
                    //    `A ≡ B` means `A ⊑ B` and `B ⊑ A`), so the BFS inner loop
                    //    is an O(1) lookup instead of a full axiom scan per frontier
                    //    step (O(n×m) → O(n+m));
                    //  * `defined_index`: named class → its complex equivalent
                    //    definitions (non-named operands of an EquivalentClasses
                    //    axiom that has the class as a named operand);
                    //  * `complex_subclass_index`: named superclass → complex
                    //    subclass expressions of `SubClassOf(E, I)` axioms
                    //    (Strategy 6).
                    // All three are built in the same pass so Strategies 5 and 6
                    // pay no extra axiom scan to find their candidates; only the
                    // *defined* definitions and complex GCIs the BFS reaches are
                    // ever evaluated (bounded work — see Strategies 5 and 6
                    // below).
                    let mut subclass_index: std::collections::HashMap<
                        crate::ontology::IRI,
                        Vec<crate::ontology::concepts::Class>,
                    > = std::collections::HashMap::new();
                    let mut defined_index: std::collections::HashMap<
                        crate::ontology::IRI,
                        Vec<ClassExpression>,
                    > = std::collections::HashMap::new();
                    // `complex_subclass_index`: named superclass → *complex*
                    // subclass expressions (`SubClassOf(E, I)` where `E` is not a
                    // named class — intersection, union, someValuesFrom,
                    // hasValue, data restrictions, … — and `I` is named).
                    // Strategy 6 evaluates the entries headed by every class the
                    // BFS visits: if `individual ∈ E` and `E ⊑ I` with
                    // `I ⊑* C`, then `individual ∈ C`.  Built in the same
                    // O(#axioms) pass, so the BFS pays no extra axiom scan to
                    // *find* the candidates; only the GCIs headed by visited
                    // classes are ever evaluated (bounded work — Strategy 6).
                    let mut complex_subclass_index: std::collections::HashMap<
                        crate::ontology::IRI,
                        Vec<ClassExpression>,
                    > = std::collections::HashMap::new();
                    for axiom in ontology.axioms() {
                        if let crate::ontology::axioms::Axiom::SubClassOf(subclass_axiom) = axiom {
                            match (&subclass_axiom.subclass, &subclass_axiom.superclass) {
                                (
                                    ClassExpression::Class(sub_cls),
                                    ClassExpression::Class(superclass),
                                ) => {
                                    subclass_index
                                        .entry(superclass.iri.clone())
                                        .or_default()
                                        .push(sub_cls.clone());
                                }
                                // Complex subclass with a *named* head → the
                                // complex-GCI index (Strategy 6).
                                (complex_sub, ClassExpression::Class(superclass)) => {
                                    complex_subclass_index
                                        .entry(superclass.iri.clone())
                                        .or_default()
                                        .push(complex_sub.clone());
                                }
                                // Named subclass + intersection superclass:
                                // `D ⊑ E ⊓ F` entails `D ⊑ E` and `D ⊑ F` —
                                // and recursively, `D ⊑` every *named*
                                // conjunct of a nested intersection — so the
                                // BFS can reach `D` downward from any
                                // conjunct (e.g. `D ⊑ E ⊓ F` + `E ⊑ C` ⇒
                                // `C → E → D`). Union / existential /
                                // universal / data-restriction superclasses
                                // are deliberately NOT decomposed: `D ⊑ E ⊔ F`
                                // does not entail `D ⊑ E`, so they would be
                                // unsound as named subclass edges (they fall
                                // through to `_` below, as does
                                // `SubClassOf(complex, complex)` — no named
                                // head to index).
                                (
                                    ClassExpression::Class(sub_cls),
                                    ClassExpression::ObjectIntersectionOf(_),
                                ) => {
                                    let mut conjuncts = Vec::new();
                                    named_intersection_conjuncts(
                                        &subclass_axiom.superclass,
                                        &mut conjuncts,
                                    );
                                    for conjunct_iri in conjuncts {
                                        if conjunct_iri != sub_cls.iri {
                                            subclass_index
                                                .entry(conjunct_iri)
                                                .or_default()
                                                .push(sub_cls.clone());
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                        // DisjointUnion(A, [B, C]): each member is a subclass of A, so the
                        // instance BFS must reach B/C when walking down from A.
                        if let crate::ontology::axioms::Axiom::DisjointUnion(disjoint_union) = axiom
                            && let ClassExpression::Class(union_cls) = &disjoint_union.class
                        {
                            for member in &disjoint_union.disjoint_classes {
                                if let ClassExpression::Class(member_cls) = member {
                                    subclass_index
                                        .entry(union_cls.iri.clone())
                                        .or_default()
                                        .push(member_cls.clone());
                                }
                            }
                        }
                        // EquivalentClasses: named↔named edges (mutual subclass) plus
                        // the complex definitions attached to every named operand.
                        if let crate::ontology::axioms::Axiom::EquivalentClasses(equivalent) = axiom
                        {
                            let named: Vec<crate::ontology::IRI> = equivalent
                                .classes
                                .iter()
                                .filter_map(|c| match c {
                                    ClassExpression::Class(cls)
                                        if cls.iri.as_str()
                                            != "http://www.w3.org/2002/07/owl#Class" =>
                                    {
                                        Some(cls.iri.clone())
                                    }
                                    _ => None,
                                })
                                .collect();
                            let complex: Vec<ClassExpression> = equivalent
                                .classes
                                .iter()
                                .filter(|c| !matches!(c, ClassExpression::Class(_)))
                                .cloned()
                                .collect();
                            if !complex.is_empty() {
                                for iri in &named {
                                    defined_index
                                        .entry(iri.clone())
                                        .or_default()
                                        .extend(complex.iter().cloned());
                                }
                            }
                            for (i, a) in named.iter().enumerate() {
                                for (j, b) in named.iter().enumerate() {
                                    if i != j {
                                        subclass_index.entry(a.clone()).or_default().push(
                                            crate::ontology::concepts::Class { iri: b.clone() },
                                        );
                                    }
                                }
                            }
                            // `D ≡ E ⊓ …`: the `D ⊑ E ⊓ …` half entails
                            // `D ⊑ E` for every *named* conjunct (recursively
                            // through nested intersections) — a sound
                            // named→named edge that lets the BFS reach `D`
                            // downward from a conjunct. The converse half
                            // (`E ⊓ … ⊑ D`) does NOT entail `E ⊑ D`
                            // (`Student ≡ Student ⊓ Minor` does not make
                            // every Student a Minor), so no
                            // conjunct→`D` edge is added.
                            let mut conjuncts: Vec<crate::ontology::IRI> = Vec::new();
                            for operand in &complex {
                                named_intersection_conjuncts(operand, &mut conjuncts);
                            }
                            for conjunct_iri in &conjuncts {
                                for named_iri in &named {
                                    if named_iri != conjunct_iri {
                                        subclass_index
                                            .entry(conjunct_iri.clone())
                                            .or_default()
                                            .push(crate::ontology::concepts::Class {
                                                iri: named_iri.clone(),
                                            });
                                    }
                                }
                            }
                        }
                    }

                    let mut worklist: std::collections::VecDeque<crate::ontology::IRI> =
                        std::collections::VecDeque::new();
                    let mut visited_s4: std::collections::HashSet<crate::ontology::IRI> =
                        std::collections::HashSet::new();
                    worklist.push_back(cls.iri.clone());
                    visited_s4.insert(cls.iri.clone());

                    while let Some(current_iri) = worklist.pop_front() {
                        // Strategy 6: complex GCIs headed by the visited class.
                        // The BFS reached `current_iri` because
                        // `current_iri ⊑* C`, so an individual satisfying any
                        // `SubClassOf(E, current_iri)` is an instance of `C`.
                        // Evaluated for *every* visited class (including `C`
                        // itself on the first pop) — the head need not be
                        // asserted for the individual.
                        if let Some(complex_subclasses) = complex_subclass_index.get(&current_iri) {
                            for complex_sub in complex_subclasses {
                                if self.check_complex_gci(
                                    individual,
                                    &current_iri,
                                    complex_sub,
                                    ontology,
                                )? {
                                    return Ok(true);
                                }
                            }
                        }
                        if let Some(sub_classes) = subclass_index.get(&current_iri) {
                            for sub_cls in sub_classes {
                                if !visited_s4.contains(&sub_cls.iri) {
                                    visited_s4.insert(sub_cls.iri.clone());
                                    // Check only direct assertion — no recursive call.
                                    if self.check_explicit_class_assertion(
                                        individual, sub_cls, ontology,
                                    )? {
                                        return Ok(true);
                                    }
                                    // Strategy 5: upward inference from a *defined*
                                    // subclass.  The BFS reached `D` because `D ⊑* C`;
                                    // if `D` has a complex equivalent definition and the
                                    // individual satisfies it, then individual ∈ D ⊑ C.
                                    // Only *defined* candidates are evaluated — bounded
                                    // by the number of defined subclasses of C below
                                    // (each check is one axiom scan), never all classes.
                                    if let Some(definitions) = defined_index.get(&sub_cls.iri)
                                        && self.check_defined_subclass(
                                            individual,
                                            sub_cls,
                                            definitions,
                                            ontology,
                                        )?
                                    {
                                        return Ok(true);
                                    }
                                    worklist.push_back(sub_cls.iri.clone());
                                }
                            }
                        }
                    }
                }

                // Strategy 7: told property-assertion domain/range
                // consequences.  `ObjectPropertyDomain(Q, D)` (or
                // `ObjectPropertyRange(Q, D)`) plus a told assertion whose
                // property is below `Q` makes the assertion's source (resp.
                // target) an instance of `D`.  Evaluated against the *told*
                // ABox with the role-inclusion closure closed under
                // duality, so it is sound by construction and it covers the
                // inverse shapes the tableau's domain/range rule does not
                // project: `ObjectPropertyDomain(inverse(P), D)` with told
                // `P(b, a)` entails `D(a)`, and
                // `ObjectPropertyRange(inverse(P), D)` with the same told
                // assertion entails `D(b)`.  `D ⊑* cls` is then checked
                // through the told subclass closure (the BFS above already
                // walks `cls` downward, but `D` is discovered *here*, so the
                // direction is reversed).
                if self.told_property_domain_range_type(individual, &cls.iri, ontology)? {
                    return Ok(true);
                }

                // Strategy 8: a **top-role universal** with a non-empty subclass.
                // `X ⊑ ∀owl:topObjectProperty.D` plus a told `X(i)` forces `D`
                // on *every* individual — the top relation holds of every pair,
                // including `(i, i)` — so `D ⊑* cls` makes `cls` a type of
                // whichever individual is queried. This is the only GCI shape
                // whose consequent escapes the subclass's own instances, which
                // is exactly why the BFS/Strategy-6 machinery above (keyed on
                // the *queried* individual's types) can never reach it: the
                // W3C top-role repro's `b` carries no told type at all, yet
                // `C(b)` is entailed and the tableau derives it.
                if self.told_top_universal_type(&cls.iri, ontology)? {
                    return Ok(true);
                }

                // Couldn't determine membership
                Ok(false)
            }
            // For complex expressions, delegate to specialized handler
            _ => self.check_complex_expression(individual, class_expr, ontology),
        }
    }

    /// Strategy 3 helper: membership from `class_iri`'s own complex equivalent
    /// definition(s) — the non-named operands of every `EquivalentClasses` axiom
    /// that has `class_iri` as a named operand.
    ///
    /// Runs under the [`DEFINED_EVAL_STACK`] cycle guard keyed on
    /// (`individual_iri`, `class_iri`): the guard is acquired for the whole
    /// evaluation and released on every exit path (including `Err`), so a
    /// re-entrant evaluation of the same pair returns `Ok(false)` instead of
    /// recursing forever.
    fn check_own_equivalent_definition(
        &self,
        individual: &Individual,
        class_iri: &IRI,
        individual_iri: &str,
        ontology: &Ontology,
    ) -> Result<bool> {
        let Some(_guard) = DefinedEvalGuard::enter((individual_iri.to_string(), class_iri.clone()))
        else {
            return Ok(false);
        };
        for axiom in ontology.axioms() {
            if let crate::ontology::axioms::Axiom::EquivalentClasses(equiv_axiom) = axiom {
                // Check if our class is in the equivalent classes
                let our_class_in_equiv = equiv_axiom.classes.iter().any(|c| {
                    if let ClassExpression::Class(eq_cls) = c {
                        eq_cls.iri == *class_iri
                    } else {
                        false
                    }
                });

                if our_class_in_equiv {
                    // Check all the other equivalent class expressions
                    for equiv_class in &equiv_axiom.classes {
                        if let ClassExpression::Class(eq_cls) = equiv_class {
                            // Skip the class itself
                            if eq_cls.iri == *class_iri {
                                continue;
                            }
                            // Skip owl:Class which appears due to parsing artifacts
                            if eq_cls.iri.as_str() == "http://www.w3.org/2002/07/owl#Class" {
                                continue;
                            }
                        }

                        // Try to match against this equivalent expression.
                        // Covers all complex constructors that check_complex_expression handles.
                        match equiv_class {
                            ClassExpression::ObjectIntersectionOf(_)
                            | ClassExpression::ObjectUnionOf(_)
                            | ClassExpression::ObjectSomeValuesFrom { .. }
                            | ClassExpression::ObjectHasValue { .. }
                            | ClassExpression::ObjectOneOf(_)
                            | ClassExpression::DataSomeValuesFrom { .. }
                            | ClassExpression::DataHasValue { .. }
                            // F32: `C ≡ ≥n p.D` is decidable from the told
                            // values alone (the tableau never counts them).
                            | ClassExpression::DataMinCardinality { .. }
                                if self.check_complex_expression(
                                    individual,
                                    equiv_class,
                                    ontology,
                                )? =>
                            {
                                return Ok(true);
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        Ok(false)
    }

    /// Strategy 5 helper: evaluate the complex equivalent definitions of the
    /// *defined* subclass `defined_class` (reached by the named-subclass BFS of
    /// [`Self::check_instance_with_datatype_reasoning`]) for `individual`.
    ///
    /// Runs under the [`DEFINED_EVAL_STACK`] cycle guard keyed on
    /// (`individual`, `defined_class`): definitions may reference named classes
    /// whose own definition chains lead back here; the re-entered pair is
    /// skipped with a conservative `false` (the tableau snapshot remains the
    /// fallback), which also bounds recursion to the finite pair set.
    ///
    /// Returns `Ok(true)` as soon as one definition is satisfied.
    fn check_defined_subclass(
        &self,
        individual: &Individual,
        defined_class: &crate::ontology::concepts::Class,
        definitions: &[ClassExpression],
        ontology: &Ontology,
    ) -> Result<bool> {
        // Same key derivation as `check_own_equivalent_definition` so the two
        // guards see the same pair for the same individual.
        let individual_key = individual
            .iri()
            .map_or_else(|| "anonymous".to_string(), std::string::ToString::to_string);
        let Some(_guard) = DefinedEvalGuard::enter((individual_key, defined_class.iri.clone()))
        else {
            // Cycle: this pair's definitions are already being evaluated higher
            // in the stack — conservative false.
            return Ok(false);
        };
        for definition in definitions {
            if self.check_complex_expression(individual, definition, ontology)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Strategy 6 helper: membership from a *complex GCI* — `SubClassOf(E, I)`
    /// where `E` is a complex class expression and `I` a named class — reached
    /// by the named-subclass BFS of
    /// [`Self::check_instance_with_datatype_reasoning`].
    ///
    /// If `individual ∈ E` and `I ⊑* C` (the BFS reached `I` from the queried
    /// class `C`), then `individual ∈ C`.
    ///
    /// Runs under the [`DEFINED_EVAL_STACK`] cycle guard keyed on
    /// (`individual`, `I`): evaluating `E` re-enters the named-class branch for
    /// every named operand of `E`, and a GCI cycle (`A ⊓ B ⊑ C` evaluated while
    /// an evaluation of `C` is already on the stack) would otherwise recurse
    /// forever.  The re-entered pair returns a conservative `false` (the tableau
    /// snapshot remains the caller's fallback); the key set is finite
    /// (individuals × named classes), so recursion is bounded to one frame per
    /// pair.  Acyclic chains — e.g. `∃r.D ⊑ C` where `D`'s own check reaches
    /// further GCIs — are evaluated in full.
    fn check_complex_gci(
        &self,
        individual: &Individual,
        superclass_iri: &IRI,
        subclass_expr: &ClassExpression,
        ontology: &Ontology,
    ) -> Result<bool> {
        // Same key derivation as `check_own_equivalent_definition` so the two
        // guards see the same pair for the same individual (a re-entered
        // Strategy 3/5 evaluation of this very class is likewise skipped).
        let individual_key = individual.to_string();
        let Some(_guard) = DefinedEvalGuard::enter((individual_key, superclass_iri.clone())) else {
            // Cycle: this class's complex GCIs are already being evaluated
            // higher in the stack — conservative false.
            return Ok(false);
        };
        self.check_complex_expression(individual, subclass_expr, ontology)
    }

    /// Check complex class expressions (non-named classes) directly
    fn check_complex_expression(
        &self,
        individual: &Individual,
        class_expr: &ClassExpression,
        ontology: &Ontology,
    ) -> Result<bool> {
        match class_expr {
            ClassExpression::ObjectIntersectionOf(operands) => {
                // Every operand must be satisfied (conjunction)
                for operand in operands {
                    if !self
                        .check_instance_with_datatype_reasoning(individual, operand, ontology)?
                    {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            ClassExpression::ObjectUnionOf(operands) => {
                // At least one operand must be satisfied (disjunction)
                for operand in operands {
                    if self.check_instance_with_datatype_reasoning(individual, operand, ontology)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            ClassExpression::ObjectSomeValuesFrom { property, filler } => {
                // ∃ r.C : individual must have at least one r-successor that satisfies C
                for axiom in ontology.axioms() {
                    if let crate::ontology::axioms::Axiom::ObjectPropertyAssertion(assertion) =
                        axiom
                        && assertion.source == *individual
                        && self.object_properties_match(property, &assertion.property)
                        && self.check_instance_with_datatype_reasoning(
                            &assertion.target,
                            filler,
                            ontology,
                        )?
                    {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            ClassExpression::ObjectHasValue {
                property,
                value: filler_ind,
            } => {
                // ∃ r.{o} : individual must have exactly the specified individual as an r-value
                // (whole-`Individual` identity on both endpoints, so
                // anonymous individuals participate as well).
                for axiom in ontology.axioms() {
                    if let crate::ontology::axioms::Axiom::ObjectPropertyAssertion(assertion) =
                        axiom
                        && assertion.source == *individual
                        && self.object_properties_match(property, &assertion.property)
                        && assertion.target == *filler_ind
                    {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            ClassExpression::ObjectOneOf(individuals) => {
                // {a, b, …}: nominal enumeration. The queried individual is a
                // member iff it *is* one of the listed individuals — whole
                // `Individual` identity, so anonymous members (`_:x`) match
                // their own nominal and never a named or foreign one.
                Ok(individuals.iter().any(|ind| ind == individual))
            }
            ClassExpression::DataSomeValuesFrom { property, filler } => {
                // Check if individual has a data property value that satisfies the restriction.
                // F32: the told-data witness runs first so values asserted on
                // a *sub*-property (which the structural scan does not match)
                // also settle `∃p.D`.
                Ok(self
                    .task_service
                    .told_data_witnesses_instance(individual, class_expr, ontology)
                    || self.check_datatype_restriction_satisfaction(
                        individual, property, filler, ontology,
                    )?)
            }
            // F32: `≥n p.D` membership that follows from *asserted* data
            // values — the instance tableau collapses the data successors of
            // one `(individual, property)` pair into a single node however
            // many distinct literals the ABox tells, so the told values
            // themselves are the proof (sub-properties and fillers included;
            // value-equal literals count once).
            ClassExpression::DataMinCardinality { .. } => Ok(self
                .task_service
                .told_data_witnesses_instance(individual, class_expr, ontology)),
            ClassExpression::DataHasValue { property, value } => {
                // Check if individual has this specific data property value
                // (whole-`Individual` identity: anonymous individuals match).
                for axiom in ontology.axioms() {
                    if let crate::ontology::axioms::Axiom::DataPropertyAssertion(assertion) = axiom
                        && assertion.individual == *individual
                        && self.data_properties_match(property, &assertion.property)
                        && crate::core::reasoner::datatype_validation::DatatypeValidator::
                            literal_values_equal(&assertion.value, value)
                    {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            // Named classes are handled by check_instance_with_datatype_reasoning;
            // reaching this point means the caller passed a Class directly — delegate back.
            ClassExpression::Class(_) => {
                self.check_instance_with_datatype_reasoning(individual, class_expr, ontology)
            }
            _ => {
                // For unsupported constructors (AllValuesFrom, cardinality, …)
                // conservatively return false so tableau picks it up instead.
                Ok(false)
            }
        }
    }

    /// Check if an individual is explicitly asserted to be in a named class
    fn check_explicit_class_assertion(
        &self,
        individual: &Individual,
        class: &crate::ontology::Class,
        ontology: &Ontology,
    ) -> Result<bool> {
        // Whole-`Individual` identity: named individuals match by IRI and
        // anonymous individuals by their stable `_:id` Display key.
        for axiom in ontology.axioms() {
            if let crate::ontology::axioms::Axiom::ClassAssertion(assertion) = axiom
                && assertion.individual == *individual
                && let ClassExpression::Class(asserted_class) = &assertion.class
                && asserted_class.iri == class.iri
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Strategy 8 helper: membership from a **top-role universal** GCI.
    ///
    /// `X ⊑ ∀owl:topObjectProperty.D` with a *non-empty* `X` forces `D` on
    /// every individual: `owl:topObjectProperty` holds of every pair of the
    /// (non-empty) domain, so for any `i ∈ X` the restriction
    /// `∀top.D(i)` yields `D(z)` for **all** `z` — the consequent escapes
    /// `X`'s own instances, which is what the subclass-keyed machinery above
    /// cannot see. `D ⊑* cls` (through the named conjuncts of `D`, each of
    /// which is equally forced on everyone) then settles the query.
    ///
    /// Sound by construction: non-emptiness is taken from a **told**
    /// `ClassAssertion` (a witness that exists in every model) and the
    /// subclass closure is the same one Strategy 7 uses. Derived-only
    /// non-emptiness (`X` reachable only through other inferences) is
    /// deliberately *not* claimed — it stays with the tableau paths of the
    /// caller, so this strategy can only ever add a `true` that is already
    /// entailed.
    fn told_top_universal_type(&self, class_iri: &IRI, ontology: &Ontology) -> Result<bool> {
        // (1) Told-typed classes are non-empty in every model.
        let mut non_empty: HashSet<IRI> = HashSet::new();
        for axiom in ontology.axioms() {
            if let crate::ontology::axioms::Axiom::ClassAssertion(assertion) = axiom
                && let ClassExpression::Class(typed) = &assertion.class
            {
                non_empty.insert(typed.iri.clone());
            }
        }
        if non_empty.is_empty() {
            return Ok(false);
        }

        // (2) `X ⊑ ∀owl:topObjectProperty.D` with a non-empty `X`.
        for axiom in ontology.axioms() {
            if let crate::ontology::axioms::Axiom::SubClassOf(sub) = axiom
                && let ClassExpression::ObjectAllValuesFrom { property, filler } = &sub.superclass
                && crate::core::tableau::executor::TableauExecutor::is_top_object_property(property)
                && let ClassExpression::Class(head) = &sub.subclass
                && non_empty.contains(&head.iri)
            {
                // (3) `D ⊑* cls`.
                let mut heads = Vec::new();
                named_intersection_conjuncts(filler, &mut heads);
                for head_iri in heads {
                    if self.is_subclass_of_iri(&head_iri, class_iri, ontology)? {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }

    /// Strategy 7 helper: membership from a **told** property-assertion
    /// domain/range consequence.
    ///
    /// `ObjectPropertyDomain(Q, D)` means every pair satisfying `Q` has its
    /// *source* in `D`; `ObjectPropertyRange(Q, D)` puts its *target* there.
    /// A told assertion already supplies such a pair whenever its property
    /// node is below `Q` in the role-inclusion closure (closed under duality,
    /// so `P ⊑ inv(Q)`, `InverseObjectProperties` and symmetric roles are
    /// all covered) — and likewise for `DataPropertyDomain` below a told data
    /// property.  The discovered class `D` only counts when `D ⊑* cls`.
    ///
    /// This is what makes the **inverse** shapes work without touching the
    /// tableau: `ObjectPropertyDomain(inverse(P), D)` with told `P(b, a)`
    /// reads `inv(P)(a, b)`, whose source `a` is in `D` (the tableau's
    /// domain/range rule does not project inverse expressions); dually
    /// `ObjectPropertyRange(inverse(P), D)` yields `D(b)`.
    ///
    /// Sound by construction: every `true` is backed by told assertions plus
    /// role inclusions alone, which hold in every model.  Anything that
    /// cannot be decided here (chains, transitive roles, derived edges) is
    /// left to the tableau paths of the caller.
    fn told_property_domain_range_type(
        &self,
        individual: &Individual,
        class_iri: &IRI,
        ontology: &Ontology,
    ) -> Result<bool> {
        // All three passes of the per-call implementation (domain/range axiom
        // collection, role-inclusion closure construction, told assertion
        // lookup) are now precomputed once per ontology version in
        // `ToldTypeIndex`. The decision itself is unchanged — see the index's
        // `domain_range_type` for the duality-closed reachability checks.
        Ok(self.with_told_index(ontology, |index| {
            index.domain_range_type(individual, class_iri)
        }))
    }

    /// Borrow the version-stamped told-ABox index, rebuilding it when the
    /// ontology changes. A poisoned mutex is recovered (the index is a pure
    /// derivation, never a synchronisation invariant).
    fn with_told_index<T>(&self, ontology: &Ontology, f: impl FnOnce(&ToldTypeIndex) -> T) -> T {
        let stamp = (ontology.version(), ontology.axioms().len());
        let mut slot = self
            .told_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.as_ref().is_none_or(|index| index.stamp != stamp) {
            *slot = Some(ToldTypeIndex::build(ontology));
        }
        f(slot.as_ref().expect("told index just built"))
    }

    /// Check if one class (by IRI) is a subclass of another class (by IRI).
    /// Transitive `SubClassOf` and `DisjointUnion`-derived subsumptions
    /// (`DisjointUnion(A, [B, C])` makes each member a subclass of A) are
    /// answered from the cached named-class closure — the exact edge set the
    /// former per-call BFS walked.
    fn is_subclass_of_iri(
        &self,
        subclass_iri: &IRI,
        superclass_iri: &IRI,
        ontology: &Ontology,
    ) -> Result<bool> {
        Ok(self.with_told_index(ontology, |index| {
            index.named_subsumes(subclass_iri, superclass_iri)
        }))
    }
}

#[cfg(test)]
mod oracle_policy_tests {
    //! M3 phase 1: a declined probe under `DeclinePolicy::Fail` aborts
    //! classification *before* either cache is written, so no partial hierarchy
    //! can ever be served (`docs/HYPERTABLEAU.md` §14.1.4).

    use super::*;
    use crate::{
        cache::{CacheConfig, CacheManager},
        core::reasoner::{
            subsumption_oracle::{ProbeBudget, ProbeVerdict, SubsumptionOracle},
            tableau::TableauFactory,
            tasks::ReasoningTaskService,
        },
        ontology::{
            Axiom, Class, ClassExpression, IRI, Individual, ObjectProperty,
            ObjectPropertyExpression, Ontology, SubClassOfAxiom,
        },
    };
    use std::sync::{Arc, RwLock};

    fn class(name: &str) -> ClassExpression {
        ClassExpression::Class(Class::new(IRI::new(name)))
    }

    /// A `≥2 R.C` superclass is genuinely non-deterministic, and the
    /// `≥2 R.C ⊑ D` GCI makes `D` a phase-3 candidate for `A` — so the
    /// `A ⊑ D` probe is the one that must reach the oracle.
    fn ontology() -> Ontology {
        let cardinality = ClassExpression::ObjectMinCardinality {
            cardinality: 2,
            property: ObjectPropertyExpression::ObjectProperty(ObjectProperty {
                iri: IRI::new("http://example.org/test#R"),
            }),
            filler: Box::new(class("http://example.org/test#C")),
        };
        let mut ontology = Ontology::new();
        ontology.add_axiom(Axiom::SubClassOf(SubClassOfAxiom {
            id: 0,
            subclass: class("http://example.org/test#A"),
            superclass: cardinality.clone(),
            annotations: Vec::new(),
        }));
        ontology.add_axiom(Axiom::SubClassOf(SubClassOfAxiom {
            id: 1,
            subclass: cardinality,
            superclass: class("http://example.org/test#D"),
            annotations: Vec::new(),
        }));
        ontology.add_axiom(Axiom::SubClassOf(SubClassOfAxiom {
            id: 2,
            subclass: class("http://example.org/test#A"),
            superclass: class("http://example.org/test#C"),
            annotations: Vec::new(),
        }));
        ontology
    }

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

    #[test]
    fn strict_decline_aborts_before_writing_any_cache() {
        let factory =
            TableauFactory::new(crate::config::ReasonerConfig::default()).expect("factory");
        let mut tasks = ReasoningTaskService::new(factory);
        tasks.set_subsumption_oracle(Arc::new(DecliningOracle));
        tasks.set_decline_policy(crate::core::reasoner::subsumption_oracle::DeclinePolicy::Fail);

        let mut service = ClassificationService::new(tasks);
        let ontology = Arc::new(RwLock::new(ontology()));
        let mut cache = CacheManager::new(CacheConfig::default());
        let mut statistics = ReasoningStatistics::new();

        let result = service.classify(&ontology, &mut statistics, &mut cache);
        assert!(
            result.is_err(),
            "Fail policy must propagate the declined phase-3 probe"
        );
        assert!(
            service.cached_classification().is_none(),
            "no partial hierarchy may be published on the service"
        );
        assert!(
            cache.get_classification_result(&ontology).is_none(),
            "no partial hierarchy may be published in the CacheManager"
        );
    }

    // ── M3 phase 3: hyper oracle behind the classification loop ────────────

    fn classify_with_oracle(
        ontology: Ontology,
        oracle: Arc<dyn SubsumptionOracle>,
    ) -> Result<(ClassificationResult, ReasoningStatistics)> {
        let factory = TableauFactory::new(crate::config::ReasonerConfig::default())?;
        let mut tasks = ReasoningTaskService::new(factory);
        tasks.set_subsumption_oracle(oracle);
        let mut service = ClassificationService::new(tasks);
        let ontology = Arc::new(RwLock::new(ontology));
        let mut cache = CacheManager::new(CacheConfig::default());
        let mut statistics = ReasoningStatistics::new();
        let result = service.classify(&ontology, &mut statistics, &mut cache)?;
        Ok((result, statistics))
    }

    fn both_oracles() -> Result<(Arc<dyn SubsumptionOracle>, Arc<dyn SubsumptionOracle>)> {
        let factory = TableauFactory::new(crate::config::ReasonerConfig::default())?;
        Ok((
            factory.traditional_subsumption_oracle(ProbeBudget::default())?,
            factory.hyper_subsumption_oracle(ProbeBudget::default())?,
        ))
    }

    /// `A ⊑ ≥2 R.C`, `≥2 R.C ⊑ D`, `A ⊑ C` — the `≥2` shape is genuinely
    /// non-deterministic and the hyper engine decides it, so this fixture
    /// exercises a real phase-3 probe on both engines.
    #[test]
    fn hyper_and_traditional_classification_hierarchies_match() -> Result<()> {
        let ontology = ontology();
        let (traditional, _) = classify_with_oracle(ontology.clone(), both_oracles()?.0)?;
        let (hyper, hyper_statistics) = classify_with_oracle(ontology, both_oracles()?.1)?;

        assert!(
            traditional.counters.real_tableau_checks > 0,
            "fixture must reach the phase-3 probe: {:?}",
            traditional.counters
        );
        assert_eq!(
            hyper.hierarchy, traditional.hierarchy,
            "hyper and traditional hierarchies must be equal as map-of-sets"
        );
        assert_eq!(hyper.equivalents, traditional.equivalents);
        assert_eq!(hyper.unsat, traditional.unsat);
        assert_eq!(
            hyper.counters.real_tableau_checks, traditional.counters.real_tableau_checks,
            "both engines must probe the same pairs"
        );
        assert_eq!(hyper_statistics.hyper_declines, 0);
        assert_eq!(hyper.counters.real_tableau_budget_exhausted, 0);
        Ok(())
    }

    #[test]
    fn hyper_phase3_probe_count_is_bounded_and_budget_clean() -> Result<()> {
        let ontology = ontology();
        let (result, statistics) = classify_with_oracle(ontology, both_oracles()?.1)?;

        let named = result.hierarchy.len();
        let cap = named.saturating_mul(named).min(512);
        assert!(
            result.counters.real_tableau_checks <= cap,
            "{} probes exceed min(N²={}, 512)",
            result.counters.real_tableau_checks,
            named.saturating_mul(named)
        );
        assert_eq!(result.counters.real_tableau_budget_exhausted, 0);
        assert_eq!(statistics.hyper_declines, 0);
        Ok(())
    }

    /// A `≤2 R.C` definition used to be outside the hyper fragment (E22). It is
    /// now decided, so the oracle must return the logical verdict without
    /// incrementing the decline counter, and the hierarchy must still be
    /// complete.
    #[test]
    fn decided_probe_does_not_fall_back() -> Result<()> {
        let property = ObjectPropertyExpression::ObjectProperty(ObjectProperty {
            iri: IRI::new("http://example.org/test#R"),
        });
        let at_most_two = ClassExpression::ObjectMaxCardinality {
            cardinality: 2,
            property,
            filler: Box::new(class("http://example.org/test#C")),
        };
        let mut ontology = Ontology::new();
        ontology.add_axiom(Axiom::SubClassOf(SubClassOfAxiom {
            id: 0,
            subclass: class("http://example.org/test#A"),
            superclass: at_most_two.clone(),
            annotations: Vec::new(),
        }));
        ontology.add_axiom(Axiom::SubClassOf(SubClassOfAxiom {
            id: 1,
            subclass: at_most_two,
            superclass: class("http://example.org/test#D"),
            annotations: Vec::new(),
        }));
        ontology.add_axiom(Axiom::SubClassOf(SubClassOfAxiom {
            id: 2,
            subclass: class("http://example.org/test#A"),
            superclass: class("http://example.org/test#C"),
            annotations: Vec::new(),
        }));

        let (traditional, _) = classify_with_oracle(ontology.clone(), both_oracles()?.0)?;
        let (hyper, statistics) = classify_with_oracle(ontology, both_oracles()?.1)?;

        assert_eq!(
            statistics.hyper_declines, 0,
            "≤2 R.C is decided now; the hyper oracle must not decline"
        );
        assert_eq!(
            hyper.hierarchy, traditional.hierarchy,
            "the hyper hierarchy must equal the traditional reference"
        );
        assert_eq!(hyper.counters.real_tableau_budget_exhausted, 0);
        Ok(())
    }
}
