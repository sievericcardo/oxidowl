//! Propositional abstraction with a bounded DPLL solver.
//!
//! Decides two patterns the tableau answers only by exponential search:
//!
//! * **OR-explosion** — `C ⊑ ⋂ᵢ(Aᵢ⊔Bᵢ)` with `C` forced non-empty (W3C
//!   `WebOnt-description-logic-040`): the tableau branches over every
//!   disjunct; here the named-class clauses are decided by DPLL with unit
//!   propagation *before* the tableau runs.
//! * **Shared-witness clashes** — an element carrying both `∃R.D` and
//!   `∀R.E` (same role, or `∃`'s role a sub-role of `∀`'s) has a witness in
//!   `D ⊓ E`; the witness's classes form a new seed, so a propositional
//!   contradiction at the witness (040's `C2 ⊑ A`, `C3 ⊑ ¬A`) is found
//!   without any tableau expansion.
//!
//! # Soundness contract
//!
//! * Every clause is an element-local truth: for each GCI, any element
//!   satisfying the premise satisfies the superclass formula. Clauses are
//!   only *dropped* when a cap is hit — a smaller clause set can never turn
//!   a satisfiable seed unsatisfiable, so dropping is conservative.
//! * Every seed is a set of classes known to co-occur **at an element that
//!   exists** (an asserted individual, or a witness guaranteed by `∃`
//!   totality at an existing element). An unsatisfiable seed therefore
//!   proves there is no model.
//! * `∃`-fillers are only merged with `∀`-fillers of a role they are
//!   *contained in* (`R ⊑ S`): `∃R.D` at `x` and `∀S.E` at `x` give a
//!   witness in `D ⊓ E`. Two independent `∃`s are **never** merged — that
//!   would be the same unsound assumption as a partial bijection.
//! * The DPLL budget distinguishes `Unsat` (proof) from `Unknown`
//!   (fallback): exhaustion returns `Unknown`, never `Unsat`.

use std::collections::{HashMap, HashSet, VecDeque};

use crate::ontology::{Axiom, ClassExpression, IRI, Individual, Ontology};

use super::{inverse_role, role_key};

/// Global clause cap (dropping beyond it is conservative).
const MAX_CLAUSES: usize = 4_096;
/// Named-class variable cap.
const MAX_VARS: usize = 1_024;
/// Seeds (asserted individuals + derived witnesses) considered.
const MAX_SEEDS: usize = 64;
/// Atoms per seed (after GCI closure).
const MAX_SEED_ATOMS: usize = 256;
/// `∃`/`∀` witness records.
const MAX_RECORDS: usize = 1_024;
/// Role keys tracked in the role graph.
const MAX_ROLE_KEYS: usize = 512;
/// Formula nodes per axiom (parse budget).
const MAX_FML_NODES: usize = 512;
/// CNF clauses produced per axiom.
const MAX_CLAUSES_PER_AXIOM: usize = 1_024;
/// Equivalence operands encoded pairwise.
const MAX_EQUIV_OPERANDS: usize = 8;
/// Class-expression recursion depth.
const MAX_DEPTH: usize = 8;
/// Shared DPLL decision/propagation budget across all seeds.
const MAX_SOLVER_STEPS: usize = 20_000;
/// Component (clause+var) sizes handed to the solver.
const MAX_COMPONENT_CLAUSES: usize = 1_024;
const MAX_COMPONENT_VARS: usize = 1_024;
/// Guard on the axiom scan itself.
const MAX_AXIOMS: usize = 200_000;

type Var = usize;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Lit {
    v: Var,
    pos: bool,
}

/// Propositional formula over named classes. `Or([])` is ⊥, `And([])` is ⊤.
#[derive(Clone, Debug)]
enum Fml {
    Atom(Var),
    Not(Box<Fml>),
    Or(Vec<Fml>),
    And(Vec<Fml>),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Outcome {
    Sat,
    Unsat,
    Unknown,
}

/// Budgets for one formula → CNF conversion.
#[derive(Clone, Copy)]
struct Budget {
    nodes: usize,
    clauses: usize,
}

impl Budget {
    fn new() -> Self {
        Self {
            nodes: MAX_FML_NODES,
            clauses: MAX_CLAUSES_PER_AXIOM,
        }
    }

    fn take_node(&mut self) -> bool {
        if self.nodes == 0 {
            return false;
        }
        self.nodes -= 1;
        true
    }

    fn take_clause(&mut self) -> bool {
        if self.clauses == 0 {
            return false;
        }
        self.clauses -= 1;
        true
    }
}

// ── Formula helpers ────────────────────────────────────────────────────────

/// Push negations to the leaves (NNF).
fn nnf(formula: Fml, negate: bool, budget: &mut Budget) -> Option<Fml> {
    if !budget.take_node() {
        return None;
    }
    match formula {
        Fml::Atom(v) => Some(if negate {
            Fml::Not(Box::new(Fml::Atom(v)))
        } else {
            Fml::Atom(v)
        }),
        Fml::Not(inner) => nnf(*inner, !negate, budget),
        Fml::Or(members) => {
            let mapped: Option<Vec<Fml>> = members
                .into_iter()
                .map(|m| nnf(m, negate, budget))
                .collect();
            let members = mapped?;
            Some(if negate {
                Fml::And(members)
            } else {
                Fml::Or(members)
            })
        }
        Fml::And(members) => {
            let mapped: Option<Vec<Fml>> = members
                .into_iter()
                .map(|m| nnf(m, negate, budget))
                .collect();
            let members = mapped?;
            Some(if negate {
                Fml::Or(members)
            } else {
                Fml::And(members)
            })
        }
    }
}

/// Normalise a clause: drop duplicates; `None` for a tautology (contains a
/// literal and its negation).
fn normalise_clause(mut lits: Vec<Lit>) -> Option<Vec<Lit>> {
    lits.sort_unstable_by_key(|l| (l.v, !l.pos));
    lits.dedup_by_key(|l| (l.v, !l.pos));
    for pair in lits.windows(2) {
        if pair[0].v == pair[1].v {
            return None; // l and ¬l
        }
    }
    Some(lits)
}

/// Distribute `Or` over `And` and append the CNF of `formula` (in NNF) to
/// `out`. `false` means the budget was exhausted (caller drops the axiom).
fn distribute(formula: &Fml, out: &mut Vec<Vec<Lit>>, budget: &mut Budget) -> bool {
    match formula {
        Fml::Atom(v) => budget.take_clause() && push_clause(out, vec![Lit { v: *v, pos: true }]),
        Fml::Not(inner) => match inner.as_ref() {
            Fml::Atom(v) => {
                budget.take_clause() && push_clause(out, vec![Lit { v: *v, pos: false }])
            }
            // Not expected after NNF; refuse rather than mis-encode.
            _ => false,
        },
        Fml::And(members) => members.iter().all(|m| distribute(m, out, budget)),
        Fml::Or(members) => {
            let mut acc: Vec<Vec<Lit>> = vec![Vec::new()];
            for member in members {
                let mut operand: Vec<Vec<Lit>> = Vec::new();
                if !distribute(member, &mut operand, budget) {
                    return false;
                }
                let mut next: Vec<Vec<Lit>> = Vec::new();
                for left in &acc {
                    for right in &operand {
                        let mut merged = left.clone();
                        merged.extend_from_slice(right);
                        if let Some(clause) = normalise_clause(merged) {
                            next.push(clause);
                        }
                    }
                }
                if next.len() > MAX_CLAUSES_PER_AXIOM {
                    return false;
                }
                acc = next;
                if acc.is_empty() {
                    break; // tautological disjunction: no clauses at all
                }
            }
            for clause in acc {
                if !push_clause(out, clause) {
                    return false;
                }
            }
            true
        }
    }
}

fn push_clause(out: &mut Vec<Vec<Lit>>, clause: Vec<Lit>) -> bool {
    if out.len() >= MAX_CLAUSES_PER_AXIOM {
        return false;
    }
    out.push(clause);
    true
}

/// CNF of an arbitrary formula (NNF first). `false` ⇒ budget exhausted.
fn emit_cnf(formula: Fml, out: &mut Vec<Vec<Lit>>, budget: &mut Budget) -> bool {
    let Some(nnf) = nnf(formula, false, budget) else {
        return false;
    };
    distribute(&nnf, out, budget)
}

// ── Role graph ─────────────────────────────────────────────────────────────

/// Role subsumption over simple-role keys (`p`, `^p`) with declared
/// equivalences (`InverseObjectProperties`, `EquivalentObjectProperties`).
struct Roles {
    parent: HashMap<String, String>,
    edges: Vec<(String, String)>,
    /// Canonical root per known key (filled by [`Roles::close`]).
    canon: HashMap<String, String>,
    /// Closed, canonical: role → set of super-roles (including itself).
    supers: HashMap<String, HashSet<String>>,
}

impl Roles {
    fn new() -> Self {
        Self {
            parent: HashMap::new(),
            edges: Vec::new(),
            canon: HashMap::new(),
            supers: HashMap::new(),
        }
    }

    fn find(&mut self, key: &str) -> String {
        // Locate the root.
        let mut root = key.to_string();
        while let Some(parent) = self.parent.get(&root) {
            if *parent == root {
                break;
            }
            root = parent.clone();
        }
        // Compress the path.
        let mut current = key.to_string();
        while current != root {
            let Some(parent) = self.parent.get(&current).cloned() else {
                break;
            };
            self.parent.insert(current, root.clone());
            current = parent;
        }
        self.parent
            .entry(root.clone())
            .or_insert_with(|| root.clone());
        root
    }

    fn union(&mut self, left: &str, right: &str) {
        if self.parent.len() >= MAX_ROLE_KEYS {
            return;
        }
        let left_root = self.find(left);
        let right_root = self.find(right);
        if left_root != right_root {
            self.parent.insert(left_root, right_root);
        }
    }

    fn add_edge(&mut self, sub: &str, sup: &str) {
        if self.parent.len() >= MAX_ROLE_KEYS {
            return;
        }
        self.parent
            .entry(sub.to_string())
            .or_insert_with(|| sub.to_string());
        self.parent
            .entry(sup.to_string())
            .or_insert_with(|| sup.to_string());
        self.edges.push((sub.to_string(), sup.to_string()));
    }

    /// Canonicalise the unions, then close the sub-role edges transitively.
    fn close(&mut self) {
        let edges = std::mem::take(&mut self.edges);
        let mut known: Vec<String> = self.parent.keys().cloned().collect();
        known.extend(edges.iter().flat_map(|(a, b)| [a.clone(), b.clone()]));
        let mut canon: HashMap<String, String> = HashMap::with_capacity(known.len());
        for key in &known {
            let root = self.find(key);
            canon.insert(key.clone(), root);
        }

        let mut canon_edges: Vec<(String, String)> = Vec::with_capacity(edges.len());
        for (sub, sup) in edges {
            let sub_root = self.find(&sub);
            let sup_root = self.find(&sup);
            if sub_root != sup_root {
                canon_edges.push((sub_root, sup_root));
            }
        }

        let mut supers: HashMap<String, HashSet<String>> = HashMap::new();
        for root in canon.values() {
            supers.entry(root.clone()).or_default().insert(root.clone());
        }
        for (sub, sup) in &canon_edges {
            supers.entry(sub.clone()).or_default().insert(sup.clone());
        }
        // Transitive closure; bounded rounds (an incomplete closure only
        // derives *fewer* witnesses, which is conservative).
        for _ in 0..=canon.len() {
            let mut grew = false;
            for (sub, sup) in &canon_edges {
                let reachable = supers.get(sup).cloned().unwrap_or_default();
                if let Some(set) = supers.get_mut(sub) {
                    for target in reachable {
                        grew |= set.insert(target);
                    }
                }
            }
            if !grew {
                break;
            }
        }
        self.canon = canon;
        self.supers = supers;
    }

    /// `true` when every `sub`-edge is a `sup`-edge (`sub ⊑ sup`).
    fn subsumes(&self, sub: &str, sup: &str) -> bool {
        let sub_root = self
            .canon
            .get(sub)
            .map_or_else(|| sub.to_string(), String::clone);
        let sup_root = self
            .canon
            .get(sup)
            .map_or_else(|| sup.to_string(), String::clone);
        if sub_root == sup_root {
            return true;
        }
        self.supers
            .get(&sub_root)
            .is_some_and(|set| set.contains(&sup_root))
    }
}

// ── Extraction ─────────────────────────────────────────────────────────────

fn named_class(iri: &IRI) -> bool {
    !iri.is_owl_thing() && !iri.is_owl_nothing()
}

struct Prop {
    vars: Vec<IRI>,
    var_of: HashMap<IRI, usize>,
    clauses: Vec<Vec<Lit>>,
    /// `(source class, role key, filler class)` for `C ⊑ ∃R.D` (`≥1`, `=n`).
    exists: Vec<(Var, String, Var)>,
    /// `(source class, role key, filler class)` for `C ⊑ ∀R.D`.
    forall: Vec<(Var, String, Var)>,
    /// Named-class implications `C → D` used for seed closure.
    atomic_rules: Vec<(Var, Var)>,
    /// Classes forced on *every* element (`⊤ ⊑ C`).
    top_atoms: Vec<Var>,
    /// Asserted classes per individual (each individual = one element).
    seeds: HashMap<Individual, Vec<Fml>>,
    roles: Roles,
}

impl Prop {
    fn new() -> Self {
        Self {
            vars: Vec::new(),
            var_of: HashMap::new(),
            clauses: Vec::new(),
            exists: Vec::new(),
            forall: Vec::new(),
            atomic_rules: Vec::new(),
            top_atoms: Vec::new(),
            seeds: HashMap::new(),
            roles: Roles::new(),
        }
    }

    fn var(&mut self, iri: &IRI) -> Option<Var> {
        if let Some(idx) = self.var_of.get(iri) {
            return Some(*idx);
        }
        if self.vars.len() >= MAX_VARS {
            return None;
        }
        let idx = self.vars.len();
        self.vars.push(iri.clone());
        self.var_of.insert(iri.clone(), idx);
        Some(idx)
    }

    fn add_clause(&mut self, clause: Vec<Lit>) {
        if self.clauses.len() >= MAX_CLAUSES {
            return;
        }
        if let Some(clause) = normalise_clause(clause) {
            self.clauses.push(clause);
        }
    }

    fn formula_of(&mut self, expr: &ClassExpression, depth: usize) -> Option<Fml> {
        if depth > MAX_DEPTH {
            return None;
        }
        match expr {
            ClassExpression::Class(c) if c.is_thing() => Some(Fml::And(Vec::new())),
            ClassExpression::Class(c) if c.is_nothing() => Some(Fml::Or(Vec::new())),
            ClassExpression::Class(c) => self.var(&c.iri).map(Fml::Atom),
            ClassExpression::ObjectUnionOf(members) => {
                let mapped: Option<Vec<Fml>> = members
                    .iter()
                    .map(|m| self.formula_of(m, depth + 1))
                    .collect();
                Some(Fml::Or(mapped?))
            }
            ClassExpression::ObjectIntersectionOf(members) => {
                let mapped: Option<Vec<Fml>> = members
                    .iter()
                    .map(|m| self.formula_of(m, depth + 1))
                    .collect();
                Some(Fml::And(mapped?))
            }
            ClassExpression::ObjectComplementOf(inner) => {
                Some(Fml::Not(Box::new(self.formula_of(inner, depth + 1)?)))
            }
            _ => None,
        }
    }

    /// Disjunctive decomposition of the premise: `A⊔B ⊑ sup` yields the two
    /// premises `A` and `B`. `None` when the premise is not propositional.
    fn premises(&mut self, expr: &ClassExpression, depth: usize) -> Option<Vec<Fml>> {
        if depth > MAX_DEPTH {
            return None;
        }
        match expr {
            ClassExpression::ObjectUnionOf(members) => {
                let mut out = Vec::new();
                for member in members {
                    out.extend(self.premises(member, depth + 1)?);
                }
                Some(out)
            }
            _ => self.formula_of(expr, depth).map(|f| vec![f]),
        }
    }

    /// Named-class premises (for witness records): `A` and `A⊔B` yield
    /// atoms; anything else yields none.
    fn named_premises(&mut self, expr: &ClassExpression) -> Vec<Var> {
        match expr {
            ClassExpression::Class(c) => {
                if named_class(&c.iri) {
                    self.var(&c.iri).into_iter().collect()
                } else {
                    Vec::new()
                }
            }
            ClassExpression::ObjectUnionOf(members) => {
                let mut out = Vec::new();
                for member in members {
                    out.extend(self.named_premises(member));
                }
                out
            }
            _ => Vec::new(),
        }
    }

    /// `Some((role key, filler, exists?))` when `sup` is a `∃`/`∀`
    /// restriction over a simple role with a *named* filler.
    fn restriction(sup: &ClassExpression) -> Option<(String, &ClassExpression, bool)> {
        match sup {
            ClassExpression::ObjectSomeValuesFrom { property, filler } => {
                Some((role_key(property)?, filler.as_ref(), true))
            }
            ClassExpression::ObjectAllValuesFrom { property, filler } => {
                Some((role_key(property)?, filler.as_ref(), false))
            }
            ClassExpression::ObjectMinCardinality {
                cardinality,
                property,
                filler,
            }
            | ClassExpression::ObjectExactCardinality {
                cardinality,
                property,
                filler,
            } if *cardinality >= 1 => Some((role_key(property)?, filler.as_ref(), true)),
            _ => None,
        }
    }

    fn encode_subclass(&mut self, sub: &ClassExpression, sup: &ClassExpression, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        // Conjunction on the right: one encoding per conjunct.
        if let ClassExpression::ObjectIntersectionOf(members) = sup {
            for member in members {
                self.encode_subclass(sub, member, depth + 1);
            }
            return;
        }
        // `⊤ ⊑ C`: every element carries `C`.
        if matches!(sub, ClassExpression::Class(c) if c.is_thing())
            && let ClassExpression::Class(target) = sup
            && named_class(&target.iri)
            && let Some(var) = self.var(&target.iri)
        {
            self.top_atoms.push(var);
        }
        // Witness records (∃/∀ with named filler).
        if let Some((key, filler, is_exists)) = Self::restriction(sup) {
            if let ClassExpression::Class(f) = filler
                && named_class(&f.iri)
                && let Some(filler_var) = self.var(&f.iri)
            {
                for premise in self.named_premises(sub) {
                    if is_exists {
                        if self.exists.len() < MAX_RECORDS {
                            self.exists.push((premise, key.clone(), filler_var));
                        }
                    } else if self.forall.len() < MAX_RECORDS {
                        self.forall.push((premise, key.clone(), filler_var));
                    }
                }
            }
            return; // a restriction is never encoded as a clause
        }
        // Propositional implication `premise ⊑ sup`.
        let Some(sup_fml) = self.formula_of(sup, depth + 1) else {
            return;
        };
        let Some(premises) = self.premises(sub, depth + 1) else {
            return;
        };
        for premise in premises {
            let implication = Fml::Or(vec![Fml::Not(Box::new(premise)), sup_fml.clone()]);
            let mut out: Vec<Vec<Lit>> = Vec::new();
            if emit_cnf(implication, &mut out, &mut Budget::new()) {
                for clause in out {
                    self.add_clause(clause);
                }
            }
        }
        // Named → named rules for seed closure.
        if let (ClassExpression::Class(p), ClassExpression::Class(s)) = (sub, sup)
            && named_class(&p.iri)
            && named_class(&s.iri)
            && let (Some(pv), Some(sv)) = (self.var(&p.iri), self.var(&s.iri))
        {
            self.atomic_rules.push((pv, sv));
        }
    }

    fn collect(&mut self, axiom: &Axiom) {
        match axiom {
            Axiom::SubClassOf(a) => self.encode_subclass(&a.subclass, &a.superclass, 0),
            Axiom::EquivalentClasses(a) => {
                if a.classes.len() > MAX_EQUIV_OPERANDS {
                    return;
                }
                for (i, left) in a.classes.iter().enumerate() {
                    for (j, right) in a.classes.iter().enumerate() {
                        if i != j {
                            self.encode_subclass(left, right, 0);
                        }
                    }
                }
            }
            Axiom::DisjointClasses(a) => {
                for (i, left) in a.classes.iter().enumerate() {
                    for right in a.classes.iter().skip(i + 1) {
                        let (Some(l), Some(r)) =
                            (self.formula_of(left, 0), self.formula_of(right, 0))
                        else {
                            continue;
                        };
                        let mut out = Vec::new();
                        if emit_cnf(
                            Fml::Or(vec![Fml::Not(Box::new(l)), Fml::Not(Box::new(r))]),
                            &mut out,
                            &mut Budget::new(),
                        ) {
                            for clause in out {
                                self.add_clause(clause);
                            }
                        }
                    }
                }
            }
            Axiom::DisjointUnion(a) => {
                let union = ClassExpression::ObjectUnionOf(a.disjoint_classes.clone());
                self.encode_subclass(&a.class, &union, 0);
                for member in &a.disjoint_classes {
                    self.encode_subclass(member, &a.class, 0);
                }
                for (i, left) in a.disjoint_classes.iter().enumerate() {
                    for right in a.disjoint_classes.iter().skip(i + 1) {
                        let (Some(l), Some(r)) =
                            (self.formula_of(left, 0), self.formula_of(right, 0))
                        else {
                            continue;
                        };
                        let mut out = Vec::new();
                        if emit_cnf(
                            Fml::Or(vec![Fml::Not(Box::new(l)), Fml::Not(Box::new(r))]),
                            &mut out,
                            &mut Budget::new(),
                        ) {
                            for clause in out {
                                self.add_clause(clause);
                            }
                        }
                    }
                }
            }
            Axiom::ClassAssertion(a) => {
                if let Some(formula) = self.formula_of(&a.class, 0)
                    && self.seeds.len() < MAX_SEEDS
                {
                    self.seeds
                        .entry(a.individual.clone())
                        .or_default()
                        .push(formula);
                }
            }
            Axiom::SubObjectPropertyOf(a) => {
                if let (Some(sub), Some(sup)) =
                    (role_key(&a.sub_property), role_key(&a.super_property))
                {
                    self.roles.add_edge(&sub, &sup);
                    self.roles
                        .add_edge(&inverse_role(&sup), &inverse_role(&sub));
                }
            }
            Axiom::InverseObjectProperties(a) => {
                if let (Some(left), Some(right)) = (role_key(&a.property1), role_key(&a.property2))
                {
                    self.roles.union(&left, &inverse_role(&right));
                    self.roles.union(&inverse_role(&left), &right);
                }
            }
            Axiom::EquivalentObjectProperties(a) => {
                let keys: Vec<String> = a.properties.iter().filter_map(role_key).collect();
                for (i, left) in keys.iter().enumerate() {
                    for right in keys.iter().skip(i + 1) {
                        self.roles.union(left, right);
                        self.roles.union(&inverse_role(left), &inverse_role(right));
                    }
                }
            }
            _ => {}
        }
    }
}

// ── Solving ────────────────────────────────────────────────────────────────

struct Seed {
    atoms: Vec<Var>,
    local: Vec<Vec<Lit>>,
}

/// Run the propositional pre-check. `true` = proven inconsistent.
pub(crate) fn proves_inconsistent(ontology: &Ontology) -> bool {
    if ontology.axioms().len() > MAX_AXIOMS {
        return false;
    }
    let mut prop = Prop::new();
    for axiom in ontology.axioms() {
        prop.collect(axiom);
    }
    if prop.seeds.is_empty() {
        return false; // nothing exists ⇒ no propositional clash to prove
    }
    prop.roles.close();
    prop.solve_all()
}

impl Prop {
    fn solve_all(&self) -> bool {
        let mut queue: VecDeque<Seed> = VecDeque::new();
        let mut seen: HashSet<Vec<Var>> = HashSet::new();
        let mut initial: Vec<Seed> = Vec::new();
        for fmls in self.seeds.values() {
            let mut atoms: Vec<Var> = Vec::new();
            let mut local: Vec<Vec<Lit>> = Vec::new();
            for fml in fmls {
                match fml {
                    Fml::Atom(v) => atoms.push(*v),
                    other => {
                        let mut out = Vec::new();
                        if emit_cnf(other.clone(), &mut out, &mut Budget::new()) {
                            local.extend(out);
                        }
                    }
                }
            }
            self.close_atoms(&mut atoms);
            initial.push(Seed { atoms, local });
        }
        // Deterministic order (HashMap iteration is not) so capped runs are
        // reproducible.
        initial.sort_by_key(|seed| seed.atoms.clone());
        let mut enqueued = 0usize;
        for seed in initial {
            if enqueued >= MAX_SEEDS {
                break;
            }
            if seen.insert(sorted_unique(&seed.atoms)) {
                queue.push_back(seed);
                enqueued += 1;
            }
        }

        let mut budget = MAX_SOLVER_STEPS;
        while let Some(seed) = queue.pop_front() {
            if let Some(component) = self.component(&seed)
                && solve(&component, &seed.atoms, self.vars.len(), &mut budget) == Outcome::Unsat
            {
                return true;
            }
            // Shared-witness propagation: `∃R.D` at this element plus
            // `∀S.E` (with `R ⊑ S`) gives a witness in `D ⊓ E`.
            for (source, exists_role, filler) in &self.exists {
                if !seed.atoms.contains(source) {
                    continue;
                }
                let mut witness: Vec<Var> = vec![*filler];
                for (source2, forall_role, target) in &self.forall {
                    if seed.atoms.contains(source2) && self.roles.subsumes(exists_role, forall_role)
                    {
                        witness.push(*target);
                    }
                }
                self.close_atoms(&mut witness);
                if enqueued < MAX_SEEDS && seen.insert(sorted_unique(&witness)) {
                    queue.push_back(Seed {
                        atoms: witness,
                        local: Vec::new(),
                    });
                    enqueued += 1;
                }
            }
        }
        false
    }

    /// Close a seed under `⊤ ⊑ C` and the named-class rules `C → D`.
    fn close_atoms(&self, atoms: &mut Vec<Var>) {
        let mut present: HashSet<Var> = atoms.iter().copied().collect();
        let mut changed = true;
        while changed && present.len() < MAX_SEED_ATOMS {
            changed = false;
            for top in &self.top_atoms {
                if present.len() >= MAX_SEED_ATOMS {
                    break;
                }
                if present.insert(*top) {
                    atoms.push(*top);
                    changed = true;
                }
            }
            for (from, to) in &self.atomic_rules {
                if present.len() >= MAX_SEED_ATOMS {
                    break;
                }
                if present.contains(from) && present.insert(*to) {
                    atoms.push(*to);
                    changed = true;
                }
            }
        }
        atoms.sort_unstable();
        atoms.dedup();
    }

    /// The clause set relevant to `seed`: every global clause transitively
    /// connected to the seed's variables (plus the seed's local clauses).
    /// Clauses outside the component can always be satisfied by assigning
    /// their variables, so satisfiability is preserved exactly.
    fn component(&self, seed: &Seed) -> Option<Vec<Vec<Lit>>> {
        let mut in_vars: HashSet<Var> = seed.atoms.iter().copied().collect();
        for clause in &seed.local {
            for lit in clause {
                in_vars.insert(lit.v);
            }
        }
        let mut used = vec![false; self.clauses.len()];
        loop {
            let mut grew = false;
            for (idx, clause) in self.clauses.iter().enumerate() {
                if used[idx] {
                    continue;
                }
                if clause.iter().any(|lit| in_vars.contains(&lit.v)) {
                    used[idx] = true;
                    grew = true;
                    for lit in clause {
                        in_vars.insert(lit.v);
                    }
                }
            }
            if !grew {
                break;
            }
            if in_vars.len() > MAX_COMPONENT_VARS {
                return None;
            }
        }
        let mut out = seed.local.clone();
        for (idx, clause) in self.clauses.iter().enumerate() {
            if used[idx] {
                out.push(clause.clone());
            }
        }
        if out.len() > MAX_COMPONENT_CLAUSES {
            return None;
        }
        Some(out)
    }
}

fn sorted_unique(atoms: &[Var]) -> Vec<Var> {
    let mut sorted = atoms.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    sorted
}

/// Bounded DPLL with unit propagation. `Unsat` is only returned on a real
/// conflict; budget exhaustion yields `Unknown`.
fn solve(clauses: &[Vec<Lit>], units: &[Var], nvars: usize, budget: &mut usize) -> Outcome {
    let mut assign = vec![0i8; nvars];
    for &unit in units {
        if unit >= nvars {
            return Outcome::Unknown;
        }
        if assign[unit] == -1 {
            return Outcome::Unsat;
        }
        assign[unit] = 1;
    }
    dpll(clauses, &mut assign, budget)
}

fn dpll(clauses: &[Vec<Lit>], assign: &mut [i8], budget: &mut usize) -> Outcome {
    loop {
        if *budget == 0 {
            return Outcome::Unknown;
        }
        *budget -= 1;
        let mut unit: Option<Lit> = None;
        let mut conflict = false;
        let mut all_sat = true;
        for clause in clauses {
            let mut open: Option<Lit> = None;
            let mut open_count = 0usize;
            let mut satisfied = false;
            for &lit in clause {
                let value = assign[lit.v];
                if value == 0 {
                    open_count += 1;
                    if open_count == 1 {
                        open = Some(lit);
                    }
                } else if (value == 1) == lit.pos {
                    satisfied = true;
                    break;
                }
            }
            if satisfied {
                continue;
            }
            all_sat = false;
            if open_count == 0 {
                conflict = true;
                break;
            }
            if open_count == 1 && unit.is_none() {
                unit = open;
            }
        }
        if conflict {
            return Outcome::Unsat;
        }
        if all_sat {
            return Outcome::Sat;
        }
        if let Some(lit) = unit {
            assign[lit.v] = if lit.pos { 1 } else { -1 };
            continue;
        }
        if *budget == 0 {
            return Outcome::Unknown;
        }
        *budget -= 1;
        let Some(var) = pick_var(clauses, assign) else {
            return Outcome::Unknown;
        };
        for value in [1i8, -1i8] {
            let mut next = assign.to_vec();
            next[var] = value;
            match dpll(clauses, &mut next, budget) {
                Outcome::Sat => return Outcome::Sat,
                Outcome::Unsat => {}
                Outcome::Unknown => return Outcome::Unknown,
            }
        }
        return Outcome::Unsat;
    }
}

fn pick_var(clauses: &[Vec<Lit>], assign: &[i8]) -> Option<Var> {
    for clause in clauses {
        let mut satisfied = false;
        for &lit in clause {
            let value = assign[lit.v];
            if value != 0 && (value == 1) == lit.pos {
                satisfied = true;
                break;
            }
        }
        if satisfied {
            continue;
        }
        for &lit in clause {
            if assign[lit.v] == 0 {
                return Some(lit.v);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{Budget, Fml, Lit, Outcome, Var, distribute, emit_cnf, nnf, solve};

    fn atom(v: Var) -> Fml {
        Fml::Atom(v)
    }

    #[test]
    fn nnf_pushes_negation_inward() {
        let mut budget = Budget::new();
        // ¬(A ⊔ B)  ⇒  ¬A ⊓ ¬B
        let formula = Fml::Not(Box::new(Fml::Or(vec![atom(0), atom(1)])));
        let out = nnf(formula, false, &mut budget).expect("within budget");
        assert!(matches!(out, Fml::And(_)));
    }

    #[test]
    fn cnf_of_implication_is_a_single_clause() {
        let mut out = Vec::new();
        let mut budget = Budget::new();
        // A ⊑ B ⊔ C  ⇒  ¬A ⊔ B ⊔ C
        let implication = Fml::Or(vec![
            Fml::Not(Box::new(atom(0))),
            Fml::Or(vec![atom(1), atom(2)]),
        ]);
        assert!(emit_cnf(implication, &mut out, &mut budget));
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].len(), 3);
    }

    #[test]
    fn false_absorbs_disjunction() {
        let mut out = Vec::new();
        let mut budget = Budget::new();
        // ¬A ⊔ ⊥  ⇒  ¬A
        let implication = Fml::Or(vec![Fml::Not(Box::new(atom(0))), Fml::Or(Vec::new())]);
        assert!(emit_cnf(implication, &mut out, &mut budget));
        assert_eq!(out.len(), 1);
        assert!(!out[0][0].pos);
    }

    #[test]
    fn budget_exhaustion_is_reported_not_guessed() {
        let mut out = Vec::new();
        let mut budget = Budget {
            nodes: 1,
            clauses: 1,
        };
        let deep = Fml::And(vec![Fml::And(vec![Fml::And(vec![atom(0)])])]);
        assert!(!emit_cnf(deep, &mut out, &mut budget), "budget must bail");
    }

    #[test]
    fn dpll_finds_conflict() {
        // A, ¬A ⇒ Unsat
        let clauses = vec![
            vec![Lit { v: 0, pos: true }],
            vec![Lit { v: 0, pos: false }],
        ];
        let mut budget = 1_000;
        assert_eq!(solve(&clauses, &[0], 1, &mut budget), Outcome::Unsat);
    }

    #[test]
    fn dpll_satisfiable_branching() {
        // (A ⊔ B) ∧ (¬A ⊔ B) ∧ (¬B) ⇒ A = false, B = false? B must be true
        // from the first two only when A false… with ¬B: A=true satisfies
        // both first clauses, but then ¬B conflicts only if B forced.
        // Realistic check: (A⊔B) ∧ ¬A ∧ ¬B is unsat (unit propagation).
        let clauses = vec![
            vec![Lit { v: 0, pos: true }, Lit { v: 1, pos: true }],
            vec![Lit { v: 0, pos: false }],
            vec![Lit { v: 1, pos: false }],
        ];
        let mut budget = 1_000;
        assert_eq!(solve(&clauses, &[], 2, &mut budget), Outcome::Unsat);
    }

    #[test]
    fn dpll_sat_case() {
        let clauses = vec![vec![Lit { v: 0, pos: true }, Lit { v: 1, pos: true }]];
        let mut budget = 1_000;
        assert_eq!(solve(&clauses, &[], 2, &mut budget), Outcome::Sat);
    }

    #[test]
    fn dpll_budget_exhaustion_is_unknown() {
        // A chain that needs many decisions but stays satisfiable only if the
        // budget lasts; with a zero budget it must answer `Unknown`.
        let clauses = vec![vec![Lit { v: 0, pos: true }, Lit { v: 1, pos: true }]];
        let mut budget = 0;
        assert_eq!(solve(&clauses, &[], 2, &mut budget), Outcome::Unknown);
    }

    #[test]
    fn distribute_handles_constants() {
        let mut out = Vec::new();
        let mut budget = Budget::new();
        // ⊤ (And of nothing) yields no clauses.
        assert!(distribute(&Fml::And(Vec::new()), &mut out, &mut budget));
        assert!(out.is_empty());
        // ⊥ (Or of nothing) yields the empty (conflicting) clause.
        assert!(distribute(&Fml::Or(Vec::new()), &mut out, &mut budget));
        assert_eq!(out.len(), 1);
        assert!(out[0].is_empty());
    }
}
