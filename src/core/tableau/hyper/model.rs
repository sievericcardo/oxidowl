//! Model extraction for the hypertableau engine (design §5 / §2 `model.rs`).
//!
//! One state representation ⇒ one model-extraction path: the snapshot is
//! built by the shared [`TableauSnapshot::from_tableau`] semantics, so
//! instance/type/property queries read the same shape for the traditional
//! and the hypertableau engine (query integration itself is M3).

use super::seeding::RoleDisplay;
use crate::core::reasoner::tableau::TableauSnapshot;
use crate::core::tableau::Tableau;

/// Snapshot of the final tableau state (labels, edges, data values,
/// nominal→node map).
#[cfg(test)]
pub(crate) fn snapshot(tableau: &Tableau) -> TableauSnapshot {
    TableauSnapshot::from_tableau(tableau)
}

/// Snapshot with clause-local role predicates reverse-mapped to the canonical
/// `ObjectPropertyExpression` / `DataPropertyExpression` `Display` forms the
/// query readers use (`IRI`, `inv(IRI)`).
///
/// The hyper engine runs over clause predicates (`R`, `ns0:R`, …) and
/// normalises the seeded tableau edges to that form; publishing them raw would
/// make every property-value / instance query miss (`closure.contains(role)`).
pub(crate) fn snapshot_with_roles(tableau: &Tableau, roles: &RoleDisplay) -> TableauSnapshot {
    let mut snapshot = TableauSnapshot::from_tableau(tableau);
    for (_, _, role) in &mut snapshot.edges {
        *role = roles.display(role);
    }
    for (_, role, _) in &mut snapshot.data_edges {
        *role = roles.display(role);
    }
    snapshot
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::tableau::node::NodeType;
    use crate::core::tableau::{ConceptLabel, RoleLabel, Tableau};
    use crate::ontology::Ontology;
    use std::sync::Arc;

    #[test]
    fn snapshot_reads_nominals_edges_and_labels() {
        let ontology = Ontology::new();
        let mut tableau = Tableau::from_ontology(
            Arc::new(ontology),
            crate::config::ReasoningConfig::default(),
        )
        .expect("empty ontology tableau");
        let nominal = tableau
            .get_or_create_nominal_node(&crate::ontology::Individual::named(
                crate::ontology::IRI::new("http://ex.org/a"),
            ))
            .expect("nominal node");
        let other = tableau.add_node(NodeType::Generated).expect("node");
        tableau
            .add_edge(nominal, other, RoleLabel::Atomic("R".to_string()))
            .expect("edge");
        tableau
            .add_concept_to_node_no_queue(other, ConceptLabel::Atomic("B".to_string()))
            .expect("label");

        let snap = snapshot(&tableau);
        assert!(
            snap.node_labeled_as(
                other,
                &crate::ontology::ClassExpression::Class(crate::ontology::Class::new(
                    crate::ontology::IRI::new("B")
                ))
            ) || snap.node_concepts[other].contains(&ConceptLabel::Atomic("B".to_string()))
        );
        assert!(snap.has_edge(nominal, other, "R"));
        assert!(
            snap.node_of(&crate::ontology::Individual::named(
                crate::ontology::IRI::new("http://ex.org/a")
            ))
            .is_some()
        );
    }
}
