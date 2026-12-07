//! Result types for reasoning operations
//!
//! This module contains all the result structures returned by various reasoning operations,
//! including classification results, realisation results, and property classification results.

use crate::{
    Result,
    ontology::{ClassExpression, DataPropertyExpression, Individual, ObjectPropertyExpression},
};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::Write,
};

/// Results from reasoning operations
#[derive(Debug, Clone)]
pub enum ReasoningResult {
    Boolean(bool),
    Classes(HashSet<ClassExpression>),
    Individuals(HashSet<Individual>),
    ClassificationResult(ClassificationResult),
    RealisationResult(RealisationResult),
}

/// Classification result containing class hierarchy
#[derive(Debug, Clone)]
pub struct ClassificationResult {
    pub hierarchy: HashMap<ClassExpression, HashSet<ClassExpression>>,
    pub ontology_iri: Option<String>,
    /// Object properties present in the ontology (local name, super-property name)
    pub object_properties: Vec<String>,
    /// Data properties present in the ontology (local name)
    pub data_properties: Vec<String>,
    /// Inverse of `hierarchy`: superclass → set of subclasses (for O(1)
    /// subclass queries after classification).
    pub subsumees: HashMap<ClassExpression, HashSet<ClassExpression>>,
    /// Classes mutually subsuming each other (equivalence classes).
    pub equivalents: HashMap<ClassExpression, HashSet<ClassExpression>>,
    /// Named classes equivalent to `owl:Nothing` (unsatisfiable).
    pub unsat: HashSet<ClassExpression>,
    /// Absorption / dependency-graph counters describing how the result was
    /// produced (how many classes avoided the tableau, …).
    pub counters: ClassificationCounters,
}

/// Counters describing how a classification result was produced.
#[derive(Debug, Clone, Default)]
pub struct ClassificationCounters {
    /// Number of told-subsumer edges extracted in phase 1.
    pub told_subsumers: usize,
    /// Named classes processed by saturation (phase 2).
    pub saturation_concepts: usize,
    /// Classes saturation classified as fully deterministic.
    pub saturation_complete: usize,
    /// Classes saturation flagged for the tableau.
    pub saturation_tableau_required: usize,
    /// GCIs absorbed into deterministic clauses.
    pub absorbed_gcis: usize,
    /// GCIs that could not be absorbed.
    pub remaining_gcis: usize,
    /// Role-successor clauses (`A ⊑ ∃R.C`) absorbed.
    pub role_successor_clauses: usize,
    /// Role-domain clauses (`∃R.⊤ ⊑ D`) absorbed.
    pub role_domain_clauses: usize,
    /// Role-range clauses (`⊤ ⊑ ∀R.C`) absorbed.
    pub role_range_clauses: usize,
    /// Dependency-graph edges over named classes.
    pub dependency_edges: usize,
    /// Strongly-connected components in the dependency condensation.
    pub dependency_sccs: usize,
    /// Fixpoint rounds spent by the Elgot-style traversal.
    pub propagation_rounds: usize,
    /// Classes fully classified without the tableau.
    pub classes_avoiding_tableau: usize,
    /// Classes that required the tableau fallback.
    pub classes_needing_tableau: usize,
    /// Total pair checks performed in the tableau expansion phase.
    pub tableau_checks: usize,
    /// Of the above, how many actually invoked a full tableau.
    pub real_tableau_checks: usize,
    /// Probes whose per-probe budget was exhausted (`Unknown`), as opposed to
    /// the `performance.max_real_tableau_checks` /
    /// `performance.max_real_tableau_time_ms` caps (512 checks / 250 ms by
    /// default) skipping them. Must be `0` in every
    /// differential run (`docs/HYPERTABLEAU.md` §14.5.4).
    pub real_tableau_budget_exhausted: usize,
    /// Satisfiability probes run by the bottom-edge sweep (F-32) that publishes
    /// `C ⊑ owl:Nothing` for proven-unsatisfiable classes.
    pub bottom_satisfiability_checks: usize,
    /// Whether that sweep hit its count/time budget before covering every
    /// named class — classes beyond the budget keep an unflagged row (an
    /// *incomplete* answer, never a wrong one).
    pub bottom_sweep_truncated: bool,
    /// How many sweep probes were **aborted** by their effective deadline —
    /// the smaller of `performance.unsat_sweep_probe_deadline_ms` and the
    /// remaining `performance.max_real_tableau_time_ms` budget (distinct from
    /// `bottom_sweep_truncated`, which is also set by the
    /// `performance.max_real_tableau_checks` /
    /// `performance.max_real_tableau_time_ms` caps *before* a probe starts).
    /// An aborted probe surfaces as `Unknown`
    /// and the class stays unflagged — incomplete, never a wrong
    /// `C ⊑ owl:Nothing`.
    pub bottom_sweep_probe_deadline_hits: usize,
}

/// Stable, identifier-only rendering of a class expression for every
/// user-visible taxonomy serialization (F-33).
///
/// Named classes render as their IRI — the only form the `classification -o`
/// wire contract allows.  Any other expression renders as its canonical
/// `Display` form (built exclusively from the IRIs / literals it contains,
/// e.g. `¬http://example.org/Bad`) wrapped in `<…>` so a reader can never
/// mistake it for an IRI and `normalize.py` keeps dropping it exactly like
/// before.
///
/// Rust `Debug` struct renderings (the `iri:`-of-a-`Class`-of-an-`IRI` shape)
/// must never reach a file: the contract of these files is *identifiers only*,
/// never internal structure (User-Facing Message Hygiene).
fn stable_class_ref(class: &ClassExpression) -> String {
    match class {
        ClassExpression::Class(c) => c.iri.to_string(),
        other => format!("<{other}>"),
    }
}

impl ClassificationResult {
    #[must_use]
    pub fn new(hierarchy: HashMap<ClassExpression, HashSet<ClassExpression>>) -> Self {
        Self {
            hierarchy,
            ontology_iri: None,
            object_properties: Vec::new(),
            data_properties: Vec::new(),
            subsumees: HashMap::new(),
            equivalents: HashMap::new(),
            unsat: HashSet::new(),
            counters: ClassificationCounters::default(),
        }
    }

    #[must_use]
    pub fn new_with_iri(
        hierarchy: HashMap<ClassExpression, HashSet<ClassExpression>>,
        ontology_iri: Option<String>,
    ) -> Self {
        Self {
            hierarchy,
            ontology_iri,
            object_properties: Vec::new(),
            data_properties: Vec::new(),
            subsumees: HashMap::new(),
            equivalents: HashMap::new(),
            unsat: HashSet::new(),
            counters: ClassificationCounters::default(),
        }
    }

    /// Check whether `subclass ⊑ superclass` according to this classification.
    #[must_use]
    pub fn is_subsumed(&self, subclass: &ClassExpression, superclass: &ClassExpression) -> bool {
        self.hierarchy
            .get(subclass)
            .is_some_and(|sups| sups.contains(superclass))
    }

    /// Rebuild the inverse `subsumees` index from `hierarchy`.
    pub fn rebuild_subsumees(&mut self) {
        self.subsumees.clear();
        self.subsumees.reserve(self.hierarchy.len());
        for (sub, sups) in &self.hierarchy {
            for sup in sups {
                self.subsumees
                    .entry(sup.clone())
                    .or_default()
                    .insert(sub.clone());
            }
        }
    }

    /// Re-derive the indexes that are *functions of* `hierarchy` after the
    /// hierarchy grew.
    ///
    /// Call this whenever the hierarchy is extended outside the general
    /// classification service — today that is the axiomatic projection
    /// (`ClassificationService::project_entailed_subsumptions`, GitHub #37)
    /// applied to the EL and profile-optimised results, whose finalisers
    /// otherwise keep the indexes their specialised writer produced.
    ///
    /// `unsat` and `equivalents` are extended rather than cleared: the
    /// projection only ever *adds* subsumption edges, so every entry that was
    /// true before stays true, and the new mutual/bottom pairs are picked up.
    /// `subsumees` is the exact inverse of `hierarchy`, so a full rebuild is
    /// both correct and idempotent.
    pub fn refresh_derived_indexes(&mut self) {
        let owl_nothing = ClassExpression::Class(crate::ontology::Class::new(
            crate::ontology::IRI::owl_nothing(),
        ));
        let hierarchy = &self.hierarchy;
        let mut bottom: Vec<ClassExpression> = Vec::new();
        let mut mutual: Vec<(ClassExpression, ClassExpression)> = Vec::new();
        for (sub, sups) in hierarchy {
            if sups.contains(&owl_nothing) {
                bottom.push(sub.clone());
            }
            for sup in sups {
                if sup != sub && hierarchy.get(sup).is_some_and(|s| s.contains(sub)) {
                    mutual.push((sub.clone(), sup.clone()));
                }
            }
        }
        for class in bottom {
            self.unsat.insert(class);
        }
        for (a, b) in mutual {
            self.equivalents
                .entry(a.clone())
                .or_default()
                .insert(b.clone());
            self.equivalents.entry(b).or_default().insert(a);
        }
        self.rebuild_subsumees();
    }

    pub fn save_to_file<P: AsRef<std::path::Path>>(&self, path: P) -> Result<()> {
        let mut file = File::create(path)?;

        // Convert to a more serializable format.  `BTreeMap`/sorted vectors:
        // the file must be byte-stable across runs (same ontology ⇒ same bytes),
        // which a `HashMap` iteration order cannot guarantee.
        let mut hierarchy_map = std::collections::BTreeMap::new();

        for (class, superclasses) in &self.hierarchy {
            // Identifier-only keys: a non-named key can never satisfy the
            // IRI-keyed contract, so it is rendered as its stable `<…>` form
            // (never `Debug`).
            let class_name = stable_class_ref(class);

            // Canonical taxonomy of a **bottom** class (HermiT / Konclude
            // parity): a class equivalent to `owl:Nothing` is published with
            // exactly that marker (plus the universal `owl:Thing`) instead of
            // the infinitely many super-classes it inherits *through* bottom
            // (`Good ⊑ Nothing ⊑ Bad`).  The in-memory closure stays complete —
            // `is_subsumed` / `get_subclasses` keep answering from the full
            // relation; only the published file is canonicalised, which is what
            // the reference reasoners' `-c -P` / `classification -o` output
            // does too.
            let mut superclass_names: Vec<String> = if self.unsat.contains(class) {
                superclasses
                    .iter()
                    .filter(|sc| matches!(sc, ClassExpression::Class(c) if c.is_thing() || c.is_nothing()))
                    .map(stable_class_ref)
                    .collect()
            } else {
                superclasses.iter().map(stable_class_ref).collect()
            };
            superclass_names.sort();
            superclass_names.dedup();

            hierarchy_map.insert(class_name, superclass_names);
        }

        let json_output = serde_json::to_string_pretty(&hierarchy_map)
            .map_err(|e| crate::Error::io(format!("Failed to serialize hierarchy to JSON: {e}")))?;

        write!(file, "{json_output}")?;
        Ok(())
    }

    pub fn save_to_file_pretty_print<P: AsRef<std::path::Path>>(&self, path: P) -> Result<()> {
        let mut file = File::create(path)?;

        // Generate HermiT-style output with proper functional syntax
        self.write_hermit_style_hierarchy(&mut file)?;

        Ok(())
    }

    /// Write hierarchy in HermiT-style functional syntax format
    pub fn write_hermit_style_hierarchy<W: Write>(&self, writer: &mut W) -> Result<()> {
        // Start with ontology declaration matching HermiT output
        let ontology_iri = self
            .ontology_iri
            .as_deref()
            .unwrap_or("http://example.org/ontology");
        // Build the base IRI for the Prefix declaration (must end with # or /)
        let prefix_base = if ontology_iri.ends_with('#') || ontology_iri.ends_with('/') {
            ontology_iri.to_string()
        } else {
            format!("{ontology_iri}#")
        };
        writeln!(writer, "Prefix(:=<{prefix_base}>)")?;
        writeln!(writer)?;
        writeln!(writer, "Ontology(<{ontology_iri}>")?;
        writeln!(writer)?;

        // Build a proper class hierarchy based on subsumption relationships
        let class_hierarchy = self.build_class_tree()?;

        // Write the class hierarchy in HermiT format
        self.write_class_hierarchy(writer, &class_hierarchy, &prefix_base)?;

        // Write object properties if available
        self.write_object_properties(writer, &prefix_base)?;

        // Write data properties if available
        self.write_data_properties(writer, &prefix_base)?;

        writeln!(writer)?;
        writeln!(writer, ")")?;
        Ok(())
    }

    /// Build a proper class tree from the classification hierarchy
    fn build_class_tree(&self) -> Result<Vec<ClassNode>> {
        let mut all_nodes = HashMap::new();
        let owl_thing_iri = "http://www.w3.org/2002/07/owl#Thing";

        // First, compute direct subsumption relationships
        let mut direct_hierarchy = self.compute_direct_hierarchy()?;

        // Make every referenced superclass a node, even when the hierarchy has
        // no entry for it.  `owl:Nothing` is the common case: an unsatisfiable
        // class `E` has the direct superclass `owl:Nothing`, but classification
        // only keys named signature classes, so `owl:Nothing` never appears as
        // a subclass key.  Without this, `E` has no root path (`owl:Thing`) and
        // silently disappears from the HermiT-style output.
        let missing_superclasses: Vec<ClassExpression> = direct_hierarchy
            .values()
            .flatten()
            .filter(|superclass| {
                !direct_hierarchy.contains_key(*superclass)
                    && self.extract_class_iri(superclass) != owl_thing_iri
            })
            .cloned()
            .collect();
        for superclass in missing_superclasses {
            // A missing superclass has no known parent: make it a root.
            direct_hierarchy.entry(superclass).or_default();
        }

        // Create all nodes
        for class in direct_hierarchy.keys() {
            let class_name = self.extract_class_name(class);
            let class_iri = self.extract_class_iri(class);

            if class_iri != owl_thing_iri {
                let node = ClassNode {
                    name: class_name.clone(),
                    iri: class_iri.clone(),
                    children: Vec::new(),
                };
                all_nodes.insert(class_iri, node);
            }
        }

        // Build the actual tree structure
        let mut root_classes = Vec::new();

        for (class_iri, mut node) in all_nodes {
            // Check if this class should be a root (direct child of owl:Thing)
            if let Some((_, direct_superclasses)) = direct_hierarchy
                .iter()
                .find(|(c, _)| self.extract_class_iri(c) == class_iri)
            {
                let is_root = direct_superclasses.iter().any(|sc| {
                    let super_iri = self.extract_class_iri(sc);
                    super_iri == owl_thing_iri
                }) || direct_superclasses.is_empty();

                if is_root {
                    // Build children recursively using direct hierarchy
                    node.children =
                        self.build_children_for_iri_direct(&class_iri, &direct_hierarchy)?;
                    root_classes.push(node);
                }
            }
        }

        root_classes.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(root_classes)
    }

    /// Compute direct subsumption relationships (remove transitive relationships).
    ///
    /// Given that `self.hierarchy` stores the full transitive closure, an edge A→C is
    /// *direct* (belongs to the Hasse diagram) iff C does NOT appear in the ancestor
    /// set of any other superclass B of A.  Collecting those indirect ancestors in one
    /// pass makes this O(n × k) instead of the naïve O(n × k²) triple-loop.
    fn compute_direct_hierarchy(
        &self,
    ) -> Result<HashMap<ClassExpression, HashSet<ClassExpression>>> {
        let mut direct_hierarchy = HashMap::new();

        for (subclass, all_superclasses) in &self.hierarchy {
            // Collect every ancestor reachable from `subclass` in ≥ 2 steps.
            // If the stored hierarchy is the full transitive closure, C is non-direct
            // for A whenever C ∈ ancestors(B) for some B ∈ superclasses(A), B ≠ A.
            let mut indirect: HashSet<&ClassExpression> = HashSet::new();
            for intermediate in all_superclasses {
                if intermediate != subclass
                    && let Some(intermediate_supers) = self.hierarchy.get(intermediate)
                {
                    indirect.extend(intermediate_supers.iter());
                }
            }

            // Direct superclasses = all_superclasses minus those reachable indirectly.
            //
            // `sc != subclass` drops reflexive entries (A ∈ super(A)): a class
            // is never its own direct superclass.  Without this, a reflexive
            // hierarchy entry makes `children_index[A]` contain `A` itself and
            // the tree-building DFS below would descend forever (observed as a
            // ~15 GiB memory balloon + SIGKILL when printing ORE EL corpora,
            // e.g. `ore_ont_304.owl`, whose classified hierarchy carries 18
            // reflexive entries).
            let direct_superclasses: HashSet<ClassExpression> = all_superclasses
                .iter()
                .filter(|sc| *sc != subclass && !indirect.contains(sc))
                .cloned()
                .collect();

            direct_hierarchy.insert(subclass.clone(), direct_superclasses);
        }

        Ok(direct_hierarchy)
    }

    /// Build children for a specific class IRI using direct hierarchy.
    ///
    /// Iterative post-order DFS replaces the former recursive implementation to
    /// avoid stack overflows on deep class hierarchies (e.g. `ore_ont_9881.owl`).
    fn build_children_for_iri_direct(
        &self,
        parent_iri: &str,
        direct_hierarchy: &HashMap<ClassExpression, HashSet<ClassExpression>>,
    ) -> Result<Vec<ClassNode>> {
        // Step 1: build a parent-IRI → [(child_iri, child_name)] index in one pass.
        let mut children_index: HashMap<String, Vec<(String, String)>> = HashMap::new();
        for (subclass, direct_superclasses) in direct_hierarchy {
            let subclass_iri = self.extract_class_iri(subclass);
            let child_name = self.extract_class_name(subclass);
            for superclass in direct_superclasses {
                let super_iri = self.extract_class_iri(superclass);
                children_index
                    .entry(super_iri)
                    .or_default()
                    .push((subclass_iri.clone(), child_name.clone()));
            }
        }
        // Pre-sort each entry so that the output order matches the original
        // (children sorted by name at each level).
        for v in children_index.values_mut() {
            v.sort_by(|a, b| a.1.cmp(&b.1));
        }

        // Step 2: iterative DFS rooted at parent_iri.
        // Stack entry: (iri, name, next_child_index, built_children_so_far)
        let root_children = match children_index.get(parent_iri) {
            Some(v) if !v.is_empty() => v.clone(),
            _ => return Ok(vec![]),
        };

        let mut output: Vec<ClassNode> = Vec::new();
        for (start_iri, start_name) in root_children {
            // Each iteration of this outer loop builds one complete subtree.
            let mut stack: Vec<(String, String, usize, Vec<ClassNode>)> =
                vec![(start_iri, start_name, 0, Vec::new())];

            loop {
                // Work out the next step without holding a borrow on `stack`
                // so the cycle guard below can inspect the whole path.
                let next_child = {
                    let top = stack.last_mut().unwrap();
                    let num_children = children_index.get(&top.0).map_or(0, std::vec::Vec::len);
                    if top.2 < num_children {
                        let child = children_index[&top.0][top.2].clone();
                        top.2 += 1;
                        Some(child)
                    } else {
                        None
                    }
                };

                if let Some((child_iri, child_name)) = next_child {
                    // Cycle guard: never re-enter a node that is already
                    // on the current path.  Reflexive entries (A ⊑ A) and
                    // equivalent-class cycles (A ⊑ B ⊑ A) would otherwise
                    // make this DFS descend forever and exhaust memory
                    // (SIGKILL while printing the HermiT-style hierarchy).
                    if stack.iter().any(|(iri, _, _, _)| *iri == child_iri) {
                        continue;
                    }
                    stack.push((child_iri, child_name, 0, Vec::new()));
                } else {
                    // All children of this node have been processed: pop and assemble.
                    let (iri, name, _, built) = stack.pop().unwrap();
                    // Children are already in pre-sorted order from the index.
                    let node = ClassNode {
                        name,
                        iri,
                        children: built,
                    };
                    if let Some(parent_frame) = stack.last_mut() {
                        parent_frame.3.push(node);
                    } else {
                        output.push(node);
                        break;
                    }
                }
            }
        }

        output.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(output)
    }

    /// Return the correct OWL functional-syntax reference for an IRI given the declared prefix base.
    /// Uses `:localname` short form when the IRI starts with `prefix_base`, otherwise `<fullIRI>`.
    fn iri_ref(iri: &str, prefix_base: &str) -> String {
        if let Some(local) = iri.strip_prefix(prefix_base)
            && !local.is_empty()
        {
            return format!(":{local}");
        }
        format!("<{iri}>")
    }

    /// Write class hierarchy in `HermiT` format
    fn write_class_hierarchy<W: Write>(
        &self,
        writer: &mut W,
        root_classes: &[ClassNode],
        prefix_base: &str,
    ) -> Result<()> {
        let owl_nothing_iri = "http://www.w3.org/2002/07/owl#Nothing";
        for class in root_classes {
            if class.iri == owl_nothing_iri {
                // `owl:Nothing` is not itself printed (matching HermiT); its
                // children are the unsatisfiable classes, written directly
                // under `owl:Nothing`.
                for child in &class.children {
                    self.write_class_node(writer, child, "owl:Nothing", 1, prefix_base)?;
                }
            } else {
                self.write_class_node(writer, class, "owl:Thing", 1, prefix_base)?;
            }
        }
        Ok(())
    }

    /// Write a single class node with proper indentation
    fn write_class_node<W: Write>(
        &self,
        writer: &mut W,
        node: &ClassNode,
        parent_ref: &str,
        level: usize,
        prefix_base: &str,
    ) -> Result<()> {
        let indent = "  ".repeat(level);
        let class_ref = Self::iri_ref(&node.iri, prefix_base);

        // Write SubClassOf and Declaration for this class with correct parent
        writeln!(
            writer,
            "{indent}SubClassOf( {class_ref} {parent_ref} ) Declaration( Class( {class_ref} ) )"
        )?;

        // Write children with increased indentation, using this node as parent
        for child in &node.children {
            self.write_class_node(writer, child, &class_ref, level + 1, prefix_base)?;
        }

        Ok(())
    }

    /// Write object properties in `HermiT` format
    fn write_object_properties<W: Write>(&self, writer: &mut W, prefix_base: &str) -> Result<()> {
        if self.object_properties.is_empty() {
            return Ok(());
        }
        writeln!(writer)?;
        let mut sorted = self.object_properties.clone();
        sorted.sort();
        for prop in &sorted {
            let prop_ref = Self::iri_ref(prop, prefix_base);
            writeln!(
                writer,
                "  SubObjectPropertyOf( {prop_ref} owl:topObjectProperty ) Declaration( ObjectProperty( {prop_ref} ) )"
            )?;
        }
        Ok(())
    }

    /// Write data properties in `HermiT` format
    fn write_data_properties<W: Write>(&self, writer: &mut W, prefix_base: &str) -> Result<()> {
        if self.data_properties.is_empty() {
            return Ok(());
        }
        writeln!(writer)?;
        let mut sorted = self.data_properties.clone();
        sorted.sort();
        for prop in &sorted {
            let prop_ref = Self::iri_ref(prop, prefix_base);
            writeln!(
                writer,
                "  SubDataPropertyOf( {prop_ref} owl:topDataProperty ) Declaration( DataProperty( {prop_ref} ) )"
            )?;
        }
        Ok(())
    }

    /// Extract IRI string from class expression
    ///
    /// Identifier-only: a non-named expression renders as its stable `<…>`
    /// `Display` form (IRIs only), never as Rust `Debug` output.
    fn extract_class_iri(&self, class: &ClassExpression) -> String {
        stable_class_ref(class)
    }

    /// Extract readable class name from class expression
    ///
    /// Named classes yield their local name; every other expression yields
    /// the same stable `<…>` form as [`Self::extract_class_iri`] (never
    /// `Debug`).
    fn extract_class_name(&self, class: &ClassExpression) -> String {
        match class {
            ClassExpression::Class(c) => {
                let iri_str = c.iri.to_string();
                if let Some(name) = iri_str.split('#').nth(1) {
                    name.to_string()
                } else if let Some(name) = iri_str.split('/').next_back() {
                    name.to_string()
                } else {
                    iri_str
                }
            }
            other => format!("<{other}>"),
        }
    }
}

/// Helper structure for building class trees in `HermiT` format
#[derive(Debug, Clone)]
struct ClassNode {
    name: String,
    #[allow(dead_code)]
    iri: String,
    children: Vec<ClassNode>,
}

/// Property classification result containing property hierarchies
#[derive(Debug, Clone)]
pub struct PropertyClassificationResult {
    pub object_property_hierarchy:
        Option<HashMap<ObjectPropertyExpression, HashSet<ObjectPropertyExpression>>>,
    pub data_property_hierarchy:
        Option<HashMap<DataPropertyExpression, HashSet<DataPropertyExpression>>>,
}

impl PropertyClassificationResult {
    #[must_use]
    pub fn new_object_properties(
        hierarchy: HashMap<ObjectPropertyExpression, HashSet<ObjectPropertyExpression>>,
    ) -> Self {
        Self {
            object_property_hierarchy: Some(hierarchy),
            data_property_hierarchy: None,
        }
    }

    #[must_use]
    pub fn new_data_properties(
        hierarchy: HashMap<DataPropertyExpression, HashSet<DataPropertyExpression>>,
    ) -> Self {
        Self {
            object_property_hierarchy: None,
            data_property_hierarchy: Some(hierarchy),
        }
    }

    pub fn save_to_file<P: AsRef<std::path::Path>>(&self, path: P) -> Result<()> {
        let mut file = File::create(path)?;

        if let Some(ref obj_hierarchy) = self.object_property_hierarchy {
            writeln!(file, "Object Property Hierarchy:")?;
            let mut rows: Vec<String> = obj_hierarchy
                .iter()
                .map(|(property, superproperties)| {
                    let mut sups: Vec<String> = superproperties
                        .iter()
                        .map(std::string::ToString::to_string)
                        .collect();
                    sups.sort();
                    format!("{property}:\n  ⊑ {}", sups.join("\n  ⊑ "))
                })
                .collect();
            rows.sort();
            for row in rows {
                writeln!(file, "{row}")?;
            }
        }

        if let Some(ref data_hierarchy) = self.data_property_hierarchy {
            writeln!(file, "Data Property Hierarchy:")?;
            let mut rows: Vec<String> = data_hierarchy
                .iter()
                .map(|(property, superproperties)| {
                    let mut sups: Vec<String> = superproperties
                        .iter()
                        .map(std::string::ToString::to_string)
                        .collect();
                    sups.sort();
                    format!("{property}:\n  ⊑ {}", sups.join("\n  ⊑ "))
                })
                .collect();
            rows.sort();
            for row in rows {
                writeln!(file, "{row}")?;
            }
        }

        Ok(())
    }

    pub fn save_to_file_pretty_print<P: AsRef<std::path::Path>>(&self, path: P) -> Result<()> {
        // For now, just use the regular save method
        self.save_to_file(path)
    }
}

/// Realisation result containing individual types
#[derive(Debug, Clone)]
pub struct RealisationResult {
    pub types: HashMap<Individual, HashSet<ClassExpression>>,
}

impl RealisationResult {
    #[must_use]
    pub fn new(types: HashMap<Individual, HashSet<ClassExpression>>) -> Self {
        Self { types }
    }

    pub fn save_to_file<P: AsRef<std::path::Path>>(&self, path: P) -> Result<()> {
        let mut file = File::create(path)?;

        writeln!(file, "# Individual Types")?;

        // Identifier-only, byte-stable output: sorted by the individual's
        // Display form, and class expressions through `stable_class_ref`
        // (IRIs only — never Rust `Debug` struct renderings).
        let mut rows: Vec<String> = self
            .types
            .iter()
            .map(|(individual, types)| {
                let mut rendered: Vec<String> = types.iter().map(stable_class_ref).collect();
                rendered.sort();
                rendered.dedup();
                let mut block = format!("{individual}:");
                for class in rendered {
                    block.push_str("\n  - ");
                    block.push_str(&class);
                }
                block
            })
            .collect();
        rows.sort();
        for row in rows {
            writeln!(file, "{row}")?;
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ontology::{Class, IRI};

    fn class(iri: &str) -> ClassExpression {
        ClassExpression::Class(Class::new(IRI::new(iri)))
    }

    fn result_with(
        hierarchy: HashMap<ClassExpression, HashSet<ClassExpression>>,
    ) -> ClassificationResult {
        ClassificationResult {
            hierarchy,
            ontology_iri: Some("http://example.org/test".to_string()),
            object_properties: Vec::new(),
            data_properties: Vec::new(),
            subsumees: HashMap::new(),
            equivalents: HashMap::new(),
            unsat: HashSet::new(),
            counters: ClassificationCounters::default(),
        }
    }

    /// Regression: a reflexive subsumption entry (A ∈ super(A), as produced
    /// for some ORE EL-corpus ontologies, e.g. `ore_ont_304.owl` with 18 such
    /// entries) used to make `build_children_for_iri_direct` descend forever:
    /// the CLI ballooned to ~15 GiB and was `SIGKILLed` (exit 137) *after* a
    /// successful classification while printing the HermiT-style hierarchy.
    #[test]
    fn hermit_style_print_terminates_with_reflexive_subsumer_entries() {
        let thing = class("http://www.w3.org/2002/07/owl#Thing");
        let a = class("http://example.org/A");

        // A ⊑ A, A ⊑ Thing, Thing ⊑ Thing (reflexive entries).
        let mut hierarchy = HashMap::new();
        hierarchy.insert(thing.clone(), HashSet::from([thing.clone()]));
        hierarchy.insert(a.clone(), HashSet::from([a.clone(), thing.clone()]));

        let result = result_with(hierarchy);
        let mut out = Vec::new();
        result
            .write_hermit_style_hierarchy(&mut out)
            .expect("printing a hierarchy with reflexive entries must terminate");
        let text = String::from_utf8_lossy(&out);
        assert!(
            text.contains("example.org/A"),
            "class A must appear in the output:\n{text}"
        );
    }

    /// Regression (GitHub #38): an unsatisfiable class is published as
    /// `SubClassOf( C owl:Nothing )` in the HermiT-style hierarchy.
    ///
    /// The classification hierarchy carries `E ⊑ owl:Nothing` but has no
    /// `owl:Nothing` key (only named signature classes are keyed), so the tree
    /// builder used to find no root path for `E` and dropped it from the
    /// printed output entirely.
    #[test]
    fn hermit_style_print_includes_unsatisfiable_class_under_nothing() {
        let thing = class("http://www.w3.org/2002/07/owl#Thing");
        let nothing = class("http://www.w3.org/2002/07/owl#Nothing");
        let e = class("http://ex.org/E");

        let mut hierarchy = HashMap::new();
        hierarchy.insert(thing.clone(), HashSet::from([thing.clone()]));
        hierarchy.insert(e.clone(), HashSet::from([nothing.clone()]));

        let result = result_with(hierarchy);
        let mut out = Vec::new();
        result
            .write_hermit_style_hierarchy(&mut out)
            .expect("printing an unsatisfiable class must succeed");
        let text = String::from_utf8_lossy(&out);
        assert!(
            text.contains(
                "SubClassOf( <http://ex.org/E> owl:Nothing ) Declaration( Class( <http://ex.org/E> ) )"
            ),
            "the unsatisfiable class must be printed under owl:Nothing:\n{text}"
        );
        assert!(
            !text.contains("SubClassOf( owl:Nothing owl:Thing )"),
            "owl:Nothing itself must not be printed (HermiT parity):\n{text}"
        );
    }

    /// A referenced superclass with no hierarchy entry (not just
    /// `owl:Nothing`) must still anchor its subclass in the printed tree.
    #[test]
    fn hermit_style_print_keeps_subclass_of_missing_superclass() {
        let thing = class("http://www.w3.org/2002/07/owl#Thing");
        let missing = class("http://ex.org/Missing");
        let a = class("http://ex.org/A");

        let mut hierarchy = HashMap::new();
        hierarchy.insert(thing.clone(), HashSet::from([thing.clone()]));
        hierarchy.insert(a.clone(), HashSet::from([missing.clone()]));

        let result = result_with(hierarchy);
        let mut out = Vec::new();
        result
            .write_hermit_style_hierarchy(&mut out)
            .expect("printing a hierarchy with a missing superclass must succeed");
        let text = String::from_utf8_lossy(&out);
        assert!(
            text.contains("SubClassOf( <http://ex.org/A> <http://ex.org/Missing> )"),
            "A must stay attached to its (missing) superclass:\n{text}"
        );
    }

    /// Regression: an equivalent-class cycle (A ⊑ B, B ⊑ A) reachable from a
    /// root must not make the tree-building DFS loop forever.
    #[test]
    fn hermit_style_print_terminates_with_mutual_subsumption_cycle() {
        let thing = class("http://www.w3.org/2002/07/owl#Thing");
        let x = class("http://example.org/X");
        let a = class("http://example.org/A");
        let b = class("http://example.org/B");

        // X ⊑ Thing; A ⊑ X, A ⊑ B; B ⊑ A (cycle below root X).
        let mut hierarchy = HashMap::new();
        hierarchy.insert(x.clone(), HashSet::from([thing.clone()]));
        hierarchy.insert(a.clone(), HashSet::from([x.clone(), b.clone()]));
        hierarchy.insert(b.clone(), HashSet::from([a.clone()]));

        let result = result_with(hierarchy);
        let mut out = Vec::new();
        result
            .write_hermit_style_hierarchy(&mut out)
            .expect("printing a cyclic hierarchy must terminate");
        let text = String::from_utf8_lossy(&out);
        assert!(
            text.contains("example.org/X"),
            "X must appear in the output:\n{text}"
        );
        assert!(
            text.contains("example.org/B"),
            "B must appear in the output:\n{text}"
        );
    }
}
