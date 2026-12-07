//! `ABox` / `RBox` / datatype seeding for the hypertableau engine (design §3.3).
//!
//! The seed state is the *traditional* [`Tableau`] built by
//! `Tableau::from_ontology` — that reuses the existing axiom processing
//! (nominal node identity per whole `Individual`, E5; `SameIndividual`
//! merges; `DifferentIndividuals` inequalities; data successors carrying
//! [`ConceptLabel::DataValue`]; the `DatatypeValidator`) — plus the DL clause
//! set of the same ontology. The fact store is then populated from:
//!
//! 1. the tableau's node labels, edges and data values (node-id based, so it
//!    is independent of individual naming conventions);
//! 2. the ground `DLClauseSet::abox_facts` (variable-free atoms only —
//!    pseudo-facts like the functional `atMost(1,…)(X)` marker carry free
//!    variables and are skipped); equality heads become immediate merges;
//! 3. `DifferentIndividuals` / `SameIndividual` records already materialised
//!    by the tableau (`inequalities`, nominal merges).
//!
//! The **root node is excluded**: it encodes `TBox` axioms as inert complex
//! labels, and the traditional engine deliberately skips it in clash
//! detection (root clash would fire on `TBox` encoding artifacts — see
//! `TableauExecutor::detect_clashes`).

use super::fact_store::GroundFactStore;
use crate::Result;
use crate::core::tableau::node::RoleLabel;
use crate::core::tableau::{ConceptLabel, NodeType, Tableau};
use crate::dl_clauses::{DLClauseGenerator, DLClauseSet};
use crate::ontology::{
    Axiom, ClassExpression, DataPropertyExpression, DataRange, IRI, Individual,
    ObjectPropertyExpression, Ontology,
};
use std::collections::HashMap;
use std::sync::Arc;

/// A data range declared for a data property (or a `DatatypeDefinition`
/// range), keyed both by the *data property* predicate (fact-level clash
/// check) and by the *range predicate* its clause head atom uses (head-level
/// check).
#[derive(Debug, Clone)]
pub(crate) struct RangeDecl {
    /// Data property predicate (clause short form, e.g. `p`) — `None` for
    /// `DatatypeDefinition` ranges.
    pub role: Option<String>,
    /// The range predicate exactly as `compile_data_range_to_constraint`
    /// renders it (e.g. the full `xsd:string` IRI).
    pub pred: String,
    /// The declared range.
    pub range: DataRange,
}

/// Everything the engine needs after seeding.
pub(crate) struct SeededState {
    /// The underlying traditional tableau (nodes/edges/labels/validator).
    pub tableau: Tableau,
    /// Ground fact store mirroring the tableau (invariant I1).
    pub store: GroundFactStore,
    /// class predicate → class IRI (label mapping in `heads.rs`)
    pub class_iris: HashMap<String, IRI>,
    /// data-property predicates and range-predicate heads → declared ranges
    pub ranges: Vec<RangeDecl>,
    /// Clause predicate (prefix/local short form) → canonical
    /// `ObjectPropertyExpression` / `DataPropertyExpression` Display string.
    ///
    /// The clause layer mints every role functor with `iri_to_string`
    /// (`R`, `ns0:R`, …) while the query readers compare edge labels against
    /// the full-IRI `Display` form (`http://ex.org/R`, `inv(http://ex.org/R)`).
    /// Seeding shortens the tableau's own edges to clause form; this map is the
    /// reverse direction, applied when the model snapshot is extracted.
    pub role_display: RoleDisplay,
    /// The full DL clause set of the ontology (the engine drives the
    /// deterministic clauses; the disjunctive list gates the M1 fragment).
    pub clause_set: DLClauseSet,
    /// The prefix-aware renderer used to mint every predicate in `clause_set`.
    ///
    /// Kept on the engine so query witnesses (`seed_query_witness`, §14.1.3)
    /// render their typed labels with the *same* prefix map the seed used —
    /// a fresh `DLClauseGenerator` would fall back to local names and could
    /// collide with an unrelated class.
    pub generator: DLClauseGenerator,
    /// Named classes provably equivalent to `owl:Nothing` under the ontology's
    /// **named-superclass closure** (E25). Conservative under-approximation:
    /// a class is included only when `C ⊑ C'` and `C'` is included, starting
    /// from `owl:Nothing`. Complex classes and paths through non-named
    /// superclasses (GCIs such as `B1 ⊓ E ⊑ ⊥`) are never included.
    pub unsatisfiable_classes: std::collections::HashSet<String>,
}

/// Reverse map from clause-layer role predicates to the canonical role
/// `Display` strings the reasoner's snapshot readers use.
#[derive(Debug, Clone, Default)]
pub(crate) struct RoleDisplay {
    map: HashMap<String, String>,
}

impl RoleDisplay {
    /// Register a named object property under every form a clause/tableau edge
    /// can carry: short, full, and both inverse spellings. Calling this for an
    /// inverse expression registers the underlying named property (its inverse
    /// form is already covered).
    fn insert_object(&mut self, expr: &ObjectPropertyExpression, generator: &DLClauseGenerator) {
        match expr {
            ObjectPropertyExpression::ObjectProperty(prop) => {
                let short = generator.iri_to_string(&prop.iri);
                let full = ObjectPropertyExpression::ObjectProperty(prop.clone()).to_string();
                let inverse_short = format!("inv({short})");
                let inverse_full =
                    ObjectPropertyExpression::InverseObjectProperty(prop.clone()).to_string();
                self.map.insert(short, full.clone());
                self.map.insert(full.clone(), full);
                self.map.insert(inverse_short, inverse_full.clone());
                self.map.insert(inverse_full.clone(), inverse_full);
            }
            ObjectPropertyExpression::InverseObjectProperty(prop) => {
                self.insert_object(
                    &ObjectPropertyExpression::ObjectProperty(prop.clone()),
                    generator,
                );
            }
            ObjectPropertyExpression::PropertyChain(chain) => {
                for link in chain {
                    self.insert_object(link, generator);
                }
            }
        }
    }

    /// Register a named data property under its short and full forms.
    fn insert_data(&mut self, expr: &DataPropertyExpression, generator: &DLClauseGenerator) {
        let DataPropertyExpression::DataProperty(prop) = expr;
        let short = generator.iri_to_string(&prop.iri);
        let full = DataPropertyExpression::DataProperty(prop.clone()).to_string();
        self.map.insert(short, full.clone());
        self.map.insert(full.clone(), full);
    }

    /// Record a fallback mapping for a role observed on a seeded tableau edge
    /// whose property did not appear in the signature walk.
    fn insert_edge_form(&mut self, short: String, full: String) {
        self.map.entry(short).or_insert(full);
    }

    /// Resolve a clause/tableau role string back to its canonical Display form.
    pub(crate) fn display(&self, role: &str) -> String {
        self.map
            .get(role)
            .cloned()
            .unwrap_or_else(|| role.to_string())
    }
}

/// Recursively collect the role expressions nested inside a class expression.
fn collect_class_expression_roles(
    expr: &ClassExpression,
    roles: &mut RoleDisplay,
    generator: &DLClauseGenerator,
) {
    match expr {
        ClassExpression::Class(_) | ClassExpression::ObjectOneOf(_) => {}
        ClassExpression::ObjectIntersectionOf(operands)
        | ClassExpression::ObjectUnionOf(operands) => {
            for operand in operands {
                collect_class_expression_roles(operand, roles, generator);
            }
        }
        ClassExpression::ObjectComplementOf(operand) => {
            collect_class_expression_roles(operand, roles, generator);
        }
        ClassExpression::ObjectSomeValuesFrom { property, filler }
        | ClassExpression::ObjectAllValuesFrom { property, filler } => {
            roles.insert_object(property, generator);
            collect_class_expression_roles(filler, roles, generator);
        }
        ClassExpression::ObjectHasValue { property, .. }
        | ClassExpression::ObjectHasSelf { property } => {
            roles.insert_object(property, generator);
        }
        ClassExpression::ObjectMinCardinality {
            property, filler, ..
        }
        | ClassExpression::ObjectMaxCardinality {
            property, filler, ..
        }
        | ClassExpression::ObjectExactCardinality {
            property, filler, ..
        } => {
            roles.insert_object(property, generator);
            collect_class_expression_roles(filler, roles, generator);
        }
        ClassExpression::DataSomeValuesFrom { property, .. }
        | ClassExpression::DataAllValuesFrom { property, .. }
        | ClassExpression::DataHasValue { property, .. }
        | ClassExpression::DataMinCardinality { property, .. }
        | ClassExpression::DataMaxCardinality { property, .. }
        | ClassExpression::DataExactCardinality { property, .. } => {
            roles.insert_data(property, generator);
        }
    }
}

/// Collect every role expression carried by an axiom. Property axioms and
/// assertions are covered by [`Ontology::signature`], but class expressions
/// nest roles too (`A ⊑ ∃R.C`, `HasKey`) and the signature walk does not
/// descend into them.
fn collect_axiom_roles(axiom: &Axiom, roles: &mut RoleDisplay, generator: &DLClauseGenerator) {
    match axiom {
        Axiom::SubClassOf(ax) => {
            collect_class_expression_roles(&ax.subclass, roles, generator);
            collect_class_expression_roles(&ax.superclass, roles, generator);
        }
        Axiom::EquivalentClasses(ax) => {
            for expr in &ax.classes {
                collect_class_expression_roles(expr, roles, generator);
            }
        }
        Axiom::DisjointClasses(ax) => {
            for expr in &ax.classes {
                collect_class_expression_roles(expr, roles, generator);
            }
        }
        Axiom::DisjointUnion(ax) => {
            collect_class_expression_roles(&ax.class, roles, generator);
            for expr in &ax.disjoint_classes {
                collect_class_expression_roles(expr, roles, generator);
            }
        }
        Axiom::ClassAssertion(ax) => {
            collect_class_expression_roles(&ax.class, roles, generator);
        }
        Axiom::ObjectPropertyDomain(ax) => {
            roles.insert_object(&ax.property, generator);
            collect_class_expression_roles(&ax.domain, roles, generator);
        }
        Axiom::ObjectPropertyRange(ax) => {
            roles.insert_object(&ax.property, generator);
            collect_class_expression_roles(&ax.range, roles, generator);
        }
        Axiom::DataPropertyDomain(ax) => {
            roles.insert_data(&ax.property, generator);
            collect_class_expression_roles(&ax.domain, roles, generator);
        }
        Axiom::DataPropertyRange(ax) => {
            roles.insert_data(&ax.property, generator);
        }
        Axiom::HasKey(ax) => {
            collect_class_expression_roles(&ax.class, roles, generator);
            for property in &ax.object_properties {
                roles.insert_object(property, generator);
            }
            for property in &ax.data_properties {
                roles.insert_data(property, generator);
            }
        }
        _ => {}
    }
}

/// Seed the hyper state from `ontology`.
pub(crate) fn seed(
    ontology: &Ontology,
    config: crate::config::ReasoningConfig,
) -> Result<SeededState> {
    // E26 §12.3.4: the hyper engine must never run the expression-rule drain
    // or the widened named-unfold gate. Set the flag *before* `load_ontology`
    // processes `ClassAssertion` axioms so every hyper mutation path is
    // byte-identical to the pre-E26 behaviour (trail records, fingerprints,
    // statistics).
    let mut tableau = Tableau::new(config, Arc::new(ontology.clone()));
    tableau.expression_forward_chaining = false;
    tableau.load_ontology(ontology)?;

    // Every named individual of the signature exists in every model (the OWL
    // direct semantics interprets each individual IRI), so materialise a
    // nominal node for each one — including *declared-only* individuals no
    // assertion mentions. Without a node, a `{a,b}` multi-nominal label cannot
    // merge with `a` during the top-level split (the run would decline
    // mid-way) and `{a}`/`¬{a}` duality pairs could not be formed. Idempotent:
    // individuals already given a node by `load_ontology` are returned as-is.
    for (_, individual) in ontology.individuals() {
        if matches!(individual, Individual::Named(_)) {
            tableau.get_or_create_nominal_node(&individual)?;
        }
    }

    // The same clause generation the tableau's `ClauseChecker` uses — one
    // generator instance also provides the prefix-aware stringification
    // (`iri_to_string`, `class_expression_to_simple_string`).
    let mut generator = DLClauseGenerator::new();
    let clause_set: DLClauseSet = generator.generate_clauses(ontology)?;

    // ── Role Display reverse map ───────────────────────────────────────────
    // Build the short → canonical-Display map *before* normalising the seeded
    // edges. The signature supplies property axioms/assertions; the axiom walk
    // adds roles nested inside class expressions (which the signature does not
    // descend into).
    let mut role_display = RoleDisplay::default();
    let signature = ontology.signature()?;
    for property in &signature.object_properties {
        role_display.insert_object(
            &ObjectPropertyExpression::ObjectProperty(property.clone()),
            &generator,
        );
    }
    for property in &signature.data_properties {
        role_display.insert_data(
            &DataPropertyExpression::DataProperty(property.clone()),
            &generator,
        );
    }
    for axiom in ontology.axioms() {
        collect_axiom_roles(axiom, &mut role_display, &generator);
    }

    // ── 0. Normalise edge role labels to the clause layer's short form ─────
    // `process_axiom` builds edges with `ObjectPropertyExpression::Display`
    // (the full IRI), while every DL clause predicate is the prefix-shortened
    // `iri_to_string` form. Without this pass, role/data facts extracted from
    // the edge set would live under functors no clause can ever mention.
    let short = |role: &RoleLabel| -> RoleLabel {
        match role {
            RoleLabel::Atomic(name) => RoleLabel::Atomic(generator.iri_to_string(&IRI::new(name))),
            RoleLabel::Inverse(name) => {
                RoleLabel::Inverse(generator.iri_to_string(&IRI::new(name)))
            }
            other => other.clone(),
        }
    };
    for edge in &mut tableau.edges {
        let full = edge.role.to_string();
        edge.role = short(&edge.role);
        // Defensive: a role that never appeared in the signature/class walk
        // (a built-in or an untyped edge) still round-trips to its seeded
        // Display form instead of leaking the clause-local name.
        role_display.insert_edge_form(edge.role.to_string(), full);
    }
    tableau.rebuild_role_successors();

    let mut store = GroundFactStore::new();
    let mut nominal_of: HashMap<String, usize> = HashMap::new();

    // ── 1. Node labels (root excluded) ──────────────────────────────────────
    for (id, node) in tableau.nodes().iter().enumerate() {
        store.ensure_node(id);
        if node.node_type == NodeType::Root {
            continue;
        }
        for concept in &node.concepts {
            match concept {
                ConceptLabel::Nominal(name) => {
                    store.register_individual(name.clone(), id);
                    nominal_of.insert(name.clone(), id);
                    // A nominal node denotes its individual, so `{a}(a)` is a
                    // tautology. Seed the corresponding clause-layer class
                    // fact (prefix-shortened form, same renderer as
                    // `ObjectOneOf`), otherwise a GCI whose body is `{a}` can
                    // never fire on the node and `{a} ⊑ ¬{a}` would be missed.
                    let clause_name = if name.starts_with("_:") {
                        name.clone()
                    } else {
                        generator.iri_to_string(&IRI::new(name))
                    };
                    let _ = store.insert_class(id, format!("{{{clause_name}}}"));
                }
                ConceptLabel::Atomic(name) => {
                    let _ = store.insert_class(id, name.clone());
                }
                ConceptLabel::NegatedAtomic(name) => {
                    let _ = store.insert_class(id, format!("¬{name}"));
                }
                ConceptLabel::Complex(expr) => {
                    let pred = generator.class_expression_to_simple_string(expr);
                    let _ = store.insert_class(id, pred);
                }
                // Data values are recorded through their incoming data edges
                // below; other label variants (Existential/AtLeast/… markers)
                // are M2 material.
                _ => {}
            }
        }
    }

    // ── 2. Edges: role facts, data facts for data successors ───────────────
    for edge in tableau.edges() {
        if tableau
            .nodes()
            .get(edge.from)
            .is_some_and(|n| n.node_type == NodeType::Root)
        {
            continue;
        }
        let role_pred = edge.role.to_string();
        let target = tableau.nodes().get(edge.to);
        let values: Vec<_> = target
            .map(|n| {
                n.concepts
                    .iter()
                    .filter_map(|c| match c {
                        ConceptLabel::DataValue(lit) => Some(lit.clone()),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default();
        if values.is_empty() {
            let _ = store.insert_role(edge.from, edge.to, role_pred);
        } else {
            for value in values {
                let _ = store.insert_data(edge.from, role_pred.clone(), value);
            }
        }
    }

    // ── 3. Individual name aliases (full IRI / `_:id` + clause short form) ──
    for (iri, individual) in ontology.individuals() {
        let key = individual.to_string();
        let Some(&node) = nominal_of.get(&key) else {
            continue;
        };
        store.register_individual(key, node);
        store.register_individual(generator.iri_to_string(&iri), node);
    }
    // Nominal labels that are not in `Ontology::individuals()` (anonymous)
    // keep their Display form, which equals the clause-layer `_:id` form.
    for (name, &node) in &nominal_of {
        store.register_individual(name.clone(), node);
    }

    // ── 4. Inequalities from `DifferentIndividuals` (node based) ────────────
    for &(a, b) in &tableau.inequalities {
        store.add_neq(a, b);
    }

    // ── 5. Ground ABox facts from the clause set ────────────────────────────
    for fact in &clause_set.abox_facts {
        // Free-variable pseudo facts (e.g. `atMost(1,R,owl:Thing)(X1)`) are
        // not ground — skipped.
        if fact
            .arguments
            .iter()
            .any(|a| super::matcher::is_variable(a))
        {
            continue;
        }
        if super::matcher::is_equality_atom(fact) {
            // SameIndividual-style equality fact → immediate merge.
            if let Some((lhs, rhs, negated)) = super::matcher::parse_equality(&fact.predicate)
                && !negated
                && let (Some(super::matcher::Term::Node(a)), Some(super::matcher::Term::Node(b))) =
                    (resolve_ground(&lhs, &store), resolve_ground(&rhs, &store))
                && store.rep(a) != store.rep(b)
            {
                merge_with_clash_check(&mut store, a, b);
            }
            continue;
        }
        if fact.arguments.len() == 1 {
            if let Some(super::matcher::Term::Node(node)) =
                resolve_ground(&fact.arguments[0], &store)
            {
                // The conclusion of a fact atom is its predicate: the clause
                // layer renders concept facts with a `not(...)` wrapper
                // (`ClassAssertion(C,a) → not(C(a))`), which is the layer's
                // head-position sign convention, not a negation.
                let _ = store.insert_class(node, fact.predicate.clone());
            }
            continue;
        }
        if fact.arguments.len() == 2 {
            let subject = resolve_ground(&fact.arguments[0], &store);
            let object = resolve_ground(&fact.arguments[1], &store);
            // Data atoms (a non-node object) are deliberately NOT re-seeded:
            // the tableau extraction (step 2) already stores them with their
            // *full* `Literal` (datatype tag included). The clause layer
            // renders values value-only, so re-seeding here would mint a
            // second, datatype-less identity for the same assertion and
            // break functional-data equality.
            if let (Some(super::matcher::Term::Node(from)), Some(super::matcher::Term::Node(to))) =
                (subject, object)
            {
                let _ = store.insert_role(from, to, fact.predicate.clone());
            }
        }
    }

    // ── 6. Class predicate → IRI map (labels for derived facts) ─────────────
    // Use the full signature, not only `Declaration` axioms: tests and parsed
    // ontologies routinely omit declarations, and a derived `C(witness)` must
    // still be published as the complex `Class(IRI)` label the snapshot
    // readers compare against.
    let mut class_iris = HashMap::new();
    for class in &signature.classes {
        class_iris.insert(generator.iri_to_string(&class.iri), class.iri.clone());
    }

    // ── 7. Declared data ranges (clash checks on data-fact insertion) ───────
    let mut ranges = Vec::new();
    for axiom in ontology.axioms() {
        match axiom {
            Axiom::DataPropertyRange(ax) => {
                let role = generator.data_property_expression_to_string_pub(&ax.property);
                ranges.push(RangeDecl {
                    role: Some(role),
                    pred: range_head_predicate(&ax.range),
                    range: ax.range.clone(),
                });
            }
            Axiom::DatatypeDefinition(ax) => {
                ranges.push(RangeDecl {
                    role: None,
                    pred: range_head_predicate(&ax.data_range),
                    range: ax.data_range.clone(),
                });
            }
            _ => {}
        }
    }

    // ── 8. Provably unsatisfiable named classes (E25) ───────────────────────
    let unsatisfiable_classes = compute_unsatisfiable_classes(ontology, &generator);

    Ok(SeededState {
        tableau,
        store,
        class_iris,
        ranges,
        role_display,
        clause_set,
        generator,
        unsatisfiable_classes,
    })
}

/// Conservative closure of named classes provably equivalent to `owl:Nothing`.
///
/// Only **direct named-superclass edges** `C ⊑ C'` participate: both sides
/// must be `ClassExpression::Class`, and the name is rendered with the same
/// `iri_to_string` the clause layer uses for its predicates. Starting from
/// `owl:Nothing`, the fixpoint adds every `C` with an edge `C ⊑ C'` whose
/// superclass `C'` is already known empty.
///
/// Under-approximation is a soundness requirement: a false positive would let
/// branching discard a satisfiable disjunct. So a class whose emptiness needs
/// a GCI (`B1 ⊓ E ⊑ ⊥`), a complex expression, an equivalence, or any path
/// through a non-named superclass is deliberately left out.
fn compute_unsatisfiable_classes(
    ontology: &Ontology,
    generator: &DLClauseGenerator,
) -> std::collections::HashSet<String> {
    use crate::ontology::ClassExpression;

    // Inherits the clause layer's `iri_to_string` injectivity assumption: two
    // distinct class IRIs must not render to the same short form. Every engine
    // component treats that string as identity; this filter is the first place
    // a collision would over-prune.
    let mut edges: Vec<(String, String)> = Vec::new();
    for axiom in ontology.axioms() {
        let Axiom::SubClassOf(axiom) = axiom else {
            continue;
        };
        let (ClassExpression::Class(subclass), ClassExpression::Class(superclass)) =
            (&axiom.subclass, &axiom.superclass)
        else {
            continue;
        };
        edges.push((
            generator.iri_to_string(&subclass.iri),
            generator.iri_to_string(&superclass.iri),
        ));
    }

    let mut unsatisfiable = std::collections::HashSet::new();
    // `heads::add_class` recognises both the prefix-shortened and the full
    // IRI form; seed both, plus whatever `iri_to_string` produces (a user
    // prefix could shadow the built-in `owl` prefix).
    unsatisfiable.insert("owl:Nothing".to_string());
    unsatisfiable.insert("http://www.w3.org/2002/07/owl#Nothing".to_string());
    unsatisfiable.insert(generator.iri_to_string(&IRI::owl_nothing()));

    loop {
        let mut changed = false;
        for (subclass, superclass) in &edges {
            if unsatisfiable.contains(superclass) && unsatisfiable.insert(subclass.clone()) {
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    unsatisfiable
}

/// The predicate string `compile_data_range_to_constraint` puts on the head
/// atom of a range clause: the full datatype IRI for a bare `Datatype`, the
/// prefix-shortened display form for compound ranges.
fn range_head_predicate(range: &DataRange) -> String {
    match range {
        DataRange::Datatype(dt) => format!("{dt}"),
        other => data_range_display(other),
    }
}

/// Mirror of `HelperMethods::data_range_to_string` (the trait is not
/// reachable from this module, so the small display algebra is repeated
/// here). A *bare* datatype range — the only shape M1 exercises — is
/// byte-identical to the clause compiler (`full IRI`); compound ranges keep
/// their structural display, with datatype leaves rendered as full IRIs
/// rather than prefix-shortened names. Any mismatch only costs the
/// *head-level* lookup: the role-keyed fact-level range check (the path the
/// M1 datatype probes use) does not depend on this string.
fn data_range_display(range: &DataRange) -> String {
    match range {
        DataRange::Datatype(dt) => dt.to_string(),
        DataRange::DataIntersectionOf(operands) => {
            let parts: Vec<String> = operands.iter().map(data_range_display).collect();
            format!("({})", parts.join(" ⊓ "))
        }
        DataRange::DataUnionOf(operands) => {
            let parts: Vec<String> = operands.iter().map(data_range_display).collect();
            format!("({})", parts.join(" ⊔ "))
        }
        DataRange::DataComplementOf(operand) => format!("¬{}", data_range_display(operand)),
        DataRange::DataOneOf(literals) => {
            let parts: Vec<String> = literals
                .iter()
                .map(|lit| format!("\"{}\"", lit.value))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        DataRange::DatatypeRestriction {
            datatype,
            restrictions,
        } => {
            if restrictions.is_empty() {
                datatype.to_string()
            } else {
                format!("{datatype}[restrictions]")
            }
        }
    }
}

fn resolve_ground(arg: &str, store: &GroundFactStore) -> Option<super::matcher::Term> {
    if let Some(node) = store.individual(arg) {
        return Some(super::matcher::Term::Node(node));
    }
    None
}

/// Merge `source` into `target`, honouring known inequalities: a merge of two
/// known-distinct individuals is a clash, but the traditional tableau's
/// `process_axiom` has already recorded it (`SameIndividual` vs
/// `DifferentIndividuals`), so the seeding merge is simply withheld — the
/// engine reports the tableau's clash state right after seeding.
fn merge_with_clash_check(store: &mut GroundFactStore, target: usize, source: usize) {
    if store.is_neq(target, source) {
        return;
    }
    store.merge(source, target);
}

/// Whether a stored data fact violates a declared range is checked through
/// [`super::heads::data_range_satisfied`]; seeding itself only records the
/// declarations (see [`store_range_violation`]).
///
/// F26: an unknown range propagates as `Err` so the caller records a
/// **decline** (`engine.unsupported`) instead of silently passing.
pub(crate) fn store_range_violation(
    validator: &crate::core::reasoner::datatype_validation::DatatypeValidator,
    ranges: &[RangeDecl],
    store: &GroundFactStore,
) -> Result<Option<String>> {
    for decl in ranges {
        let Some(role) = &decl.role else { continue };
        for (node, lit) in store.data_tuples(role) {
            if !super::heads::data_range_satisfied(validator, ranges, role, lit)? {
                return Ok(Some(format!(
                    "value {lit} of data property {role} at node {node} is outside its declared range"
                )));
            }
        }
    }
    Ok(None)
}

/// Helper trait surface: `data_property_expression_to_string` lives on the
/// crate-private `HelperMethods` trait (unreachable from this module), so
/// seeding uses this thin wrapper around the public `iri_to_string`.
trait DataPropertyString {
    fn data_property_expression_to_string_pub(
        &self,
        expr: &crate::ontology::DataPropertyExpression,
    ) -> String;
}

impl DataPropertyString for DLClauseGenerator {
    fn data_property_expression_to_string_pub(
        &self,
        expr: &crate::ontology::DataPropertyExpression,
    ) -> String {
        match expr {
            crate::ontology::DataPropertyExpression::DataProperty(prop) => {
                self.iri_to_string(&prop.iri)
            }
        }
    }
}

/// Seeded facts that already contradict: `owl:Nothing` membership or a
/// `C ∧ ¬C` pair on a single node. Both shapes exist as labels too (the
/// traditional `detect_clashes` sees them), so reporting them here keeps the
/// two engines aligned at seed time.
pub(crate) fn seed_fact_clash(store: &GroundFactStore) -> Option<String> {
    for node in store.all_nodes() {
        for pred in store.node_classes(node) {
            if pred == "owl:Nothing" || pred == "http://www.w3.org/2002/07/owl#Nothing" {
                return Some(format!("seeded: node {node} is in owl:Nothing"));
            }
            if let Some(base) = pred.strip_prefix('¬')
                && store.node_has_class(node, base)
            {
                return Some(format!(
                    "seeded: node {node} carries both {base} and ¬{base}"
                ));
            }
        }
    }
    None
}
