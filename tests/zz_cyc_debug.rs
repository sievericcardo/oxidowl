use oxidowl::{
    Result,
    config::{BlockingStrategy, ReasoningConfig},
    core::tableau::Tableau,
    ontology::{Axiom, Class, ClassAssertionAxiom, ClassExpression, IRI, Individual,
        NamedIndividual, ObjectProperty, ObjectPropertyExpression, Ontology, SubClassOfAxiom},
};
use std::sync::Arc;
use std::time::Duration;

fn cls(i: &str) -> ClassExpression { ClassExpression::Class(Class::new(IRI::new(i))) }
fn prop(i: &str) -> ObjectPropertyExpression { ObjectPropertyExpression::ObjectProperty(ObjectProperty { iri: IRI::new(i) }) }
fn some(p: &str, f: ClassExpression) -> ClassExpression {
    ClassExpression::ObjectSomeValuesFrom { property: prop(p), filler: Box::new(f) }
}

#[test]
fn zz_debug_cyclic() -> Result<()> {
    let a = cls("http://example.org/A");
    let mut o = Ontology::new();
    o.add_axiom(Axiom::SubClassOf(SubClassOfAxiom { id: 1, subclass: a.clone(),
        superclass: some("http://example.org/R", a.clone()), annotations: vec![] }));
    o.add_axiom(Axiom::ClassAssertion(ClassAssertionAxiom { id: 2, class: a.clone(),
        individual: Individual::Named(NamedIndividual { iri: IRI::new("http://example.org/a") }),
        annotations: vec![] }));
    let cfg = ReasoningConfig {
        blocking_strategy: BlockingStrategy::Anywhere,
        timeout: Some(Duration::from_millis(1500)),
        ..Default::default()
    };
    let mut t = Tableau::from_ontology(Arc::new(o), cfg)?;
    let state = t.expand()?;
    eprintln!("STATE={state:?} nodes={}", t.nodes().len());
    let nblocked = t.nodes().iter().filter(|n| n.is_blocked()).count();
    eprintln!("blocked={nblocked}/{}", t.nodes().len());
    for n in t.nodes().iter().take(10) {
        let succ: Vec<_> = n.role_successors.values().flatten().copied().collect();
        eprintln!("  n{} {:?} blk={} blkby={:?} nsucc={:?} nlabels={}", n.id, n.node_type, n.is_blocked(), n.blocking_info.blocker, succ, n.concepts.len());
    }
    // find unblocked generated nodes with successors (growth sources)
    let growth: Vec<_> = t.nodes().iter().filter(|n| !n.is_blocked() && n.node_type != oxidowl::core::tableau::NodeType::Root && n.node_type != oxidowl::core::tableau::NodeType::Nominal).take(8).map(|n| (n.id, n.role_successors.values().flatten().count())).collect();
    eprintln!("unblocked non-root/nominal (first 8): {growth:?}");
    for n in t.nodes().iter().take(2) {
        let labels: Vec<String> = n.concepts.iter().map(|c| format!("{c:?}")).collect();
        let succ: Vec<(String, Vec<_>)> = n.role_successors.iter().map(|(r,s)| (r.to_string(), s.iter().copied().collect())).collect();
        eprintln!("node {} {:?} blocked={} blocker={:?}\n   labels={:#?}\n   succ={:?}", n.id, n.node_type, n.is_blocked(), n.blocking_info.blocker, labels, succ);
    }
    // manually test subset for node3 vs node2
    let n2 = &t.nodes()[2]; let n3 = t.nodes().get(3);
    if let Some(n3) = n3 {
        eprintln!("node3.concepts ⊆ node2.concepts ? {}", n3.concepts.is_subset(&n2.concepts));
        eprintln!("node2.concepts ⊆ node3.concepts ? {}", n2.concepts.is_subset(&n3.concepts));
    }
    Ok(())
}
