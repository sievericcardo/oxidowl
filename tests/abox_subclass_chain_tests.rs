//! E20 regression tests — ABox class-assertion seeding must unfold a *chain* of
//! named superclasses, not just one level.
//!
//! For `A ⊑ B`, `B ⊑ owl:Nothing`, `A(i)` the traditional tableau used to seed
//! `B` on the individual's node and stop, so `owl:Nothing` never reached the
//! node and `is_consistent()` wrongly returned `true`.

mod helpers;

use helpers::df::DF;
use oxidowl::{
    config::ReasonerConfig,
    core::{
        reasoner::Reasoner,
        tableau::hyper::{HyperResult, HyperTableauEngine},
    },
};

fn is_consistent(ont: oxidowl::ontology::Ontology) -> bool {
    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("Reasoner::new");
    reasoner.load_ontology(ont).expect("load_ontology");
    reasoner.is_consistent().expect("is_consistent")
}

#[test]
fn named_chain_two_deep_to_bottom_is_inconsistent() {
    let df = DF::new();
    let a = df.class_ce("http://ex.org/A");
    let b = df.class_ce("http://ex.org/B");
    let i = df.named("http://ex.org/i");

    let mut ont = oxidowl::ontology::Ontology::new();
    ont.add_axiom(df.sub_class_of(a.clone(), b.clone()));
    ont.add_axiom(df.sub_class_of(b, df.owl_nothing()));
    ont.add_axiom(df.class_assertion(a, i));
    df.auto_declare(&mut ont);

    assert!(
        !is_consistent(ont),
        "A ⊑ B ⊑ owl:Nothing with A(i) is inconsistent"
    );
}

#[test]
fn named_chain_three_deep_to_bottom_is_inconsistent() {
    let df = DF::new();
    let a = df.class_ce("http://ex.org/A");
    let b = df.class_ce("http://ex.org/B");
    let c = df.class_ce("http://ex.org/C");
    let i = df.named("http://ex.org/i");

    let mut ont = oxidowl::ontology::Ontology::new();
    ont.add_axiom(df.sub_class_of(a.clone(), b.clone()));
    ont.add_axiom(df.sub_class_of(b, c.clone()));
    ont.add_axiom(df.sub_class_of(c, df.owl_nothing()));
    ont.add_axiom(df.class_assertion(a, i));
    df.auto_declare(&mut ont);

    assert!(
        !is_consistent(ont),
        "A ⊑ B ⊑ C ⊑ owl:Nothing with A(i) is inconsistent"
    );
}

#[test]
fn cyclic_named_chain_terminates_consistent() {
    let df = DF::new();
    let a = df.class_ce("http://ex.org/A");
    let b = df.class_ce("http://ex.org/B");
    let i = df.named("http://ex.org/i");

    let mut ont = oxidowl::ontology::Ontology::new();
    ont.add_axiom(df.sub_class_of(a.clone(), b.clone()));
    ont.add_axiom(df.sub_class_of(b, a.clone()));
    ont.add_axiom(df.class_assertion(a, i));
    df.auto_declare(&mut ont);

    assert!(
        is_consistent(ont),
        "the cyclic chain A ⊑ B, B ⊑ A with A(i) must terminate and stay consistent"
    );
}

/// MAJOR-3 (E20): the `visited`-guarded walk must chase a *complex* superclass
/// target at depth ≥ 2, not just named ones. `A ⊑ B`, `B ⊑ ¬C`, `A(i)`, `C(i)`
/// is inconsistent (B reaches the node, then `¬C` clashes with `C`).
#[test]
fn complex_superclass_at_depth_two_clashes() {
    let df = DF::new();
    let a = df.class_ce("http://ex.org/A");
    let b = df.class_ce("http://ex.org/B");
    let c = df.class_ce("http://ex.org/C");
    let not_c = df.complement_of(c.clone());
    let i = df.named("http://ex.org/i");

    let mut ont = oxidowl::ontology::Ontology::new();
    ont.add_axiom(df.sub_class_of(a.clone(), b.clone()));
    ont.add_axiom(df.sub_class_of(b, not_c));
    ont.add_axiom(df.class_assertion(a, i.clone()));
    ont.add_axiom(df.class_assertion(c, i));
    df.auto_declare(&mut ont);

    assert!(
        !is_consistent(ont),
        "A ⊑ B, B ⊑ ¬C, A(i), C(i) is inconsistent"
    );
}

#[test]
fn named_chain_two_deep_open_is_consistent() {
    let df = DF::new();
    let a = df.class_ce("http://ex.org/A");
    let b = df.class_ce("http://ex.org/B");
    let i = df.named("http://ex.org/i");

    let mut ont = oxidowl::ontology::Ontology::new();
    ont.add_axiom(df.sub_class_of(a.clone(), b));
    ont.add_axiom(df.class_assertion(a, i));
    df.auto_declare(&mut ont);

    assert!(is_consistent(ont), "A ⊑ B with A(i) is consistent");
}

#[test]
fn named_superclass_complement_clash_is_inconsistent() {
    let df = DF::new();
    let a = df.class_ce("http://ex.org/A");
    let b = df.class_ce("http://ex.org/B");
    let not_b = df.complement_of(b.clone());
    let i = df.named("http://ex.org/i");

    let mut ont = oxidowl::ontology::Ontology::new();
    ont.add_axiom(df.sub_class_of(a.clone(), b));
    ont.add_axiom(df.sub_class_of(a.clone(), not_b));
    ont.add_axiom(df.class_assertion(a, i));
    df.auto_declare(&mut ont);

    assert!(
        !is_consistent(ont),
        "A ⊑ B and A ⊑ ¬B with A(i) is inconsistent"
    );
}

#[test]
fn deep_named_chain_does_not_overflow() {
    let df = DF::new();
    let depth = 2000;
    let class = |n: usize| df.class_ce(format!("http://ex.org/C{n}"));
    let i = df.named("http://ex.org/i");

    let mut ont = oxidowl::ontology::Ontology::new();
    for n in 0..depth {
        ont.add_axiom(df.sub_class_of(class(n), class(n + 1)));
    }
    ont.add_axiom(df.sub_class_of(class(depth), df.owl_nothing()));
    ont.add_axiom(df.class_assertion(class(0), i));
    df.auto_declare(&mut ont);

    assert!(
        !is_consistent(ont),
        "a {depth}-deep named chain ending in owl:Nothing must be inconsistent"
    );
}

#[test]
fn union_all_branches_bottom_still_inconsistent() {
    let df = DF::new();
    let a = df.class_ce("http://ex.org/A");
    let b = df.class_ce("http://ex.org/B");
    let c = df.class_ce("http://ex.org/C");
    let d = df.class_ce("http://ex.org/D");
    let i = df.named("http://ex.org/i");

    let mut ont = oxidowl::ontology::Ontology::new();
    ont.add_axiom(df.sub_class_of(
        a.clone(),
        df.union_of(vec![b.clone(), c.clone(), d.clone()]),
    ));
    ont.add_axiom(df.sub_class_of(b, df.owl_nothing()));
    ont.add_axiom(df.sub_class_of(c, df.owl_nothing()));
    ont.add_axiom(df.sub_class_of(d, df.owl_nothing()));
    ont.add_axiom(df.class_assertion(a, i));
    df.auto_declare(&mut ont);

    assert!(
        !is_consistent(ont),
        "A ⊑ B⊔C⊔D with every branch ⊑ owl:Nothing is inconsistent"
    );
}

#[test]
fn union_one_branch_open_still_consistent() {
    let df = DF::new();
    let a = df.class_ce("http://ex.org/A");
    let b = df.class_ce("http://ex.org/B");
    let c = df.class_ce("http://ex.org/C");
    let d = df.class_ce("http://ex.org/D");
    let i = df.named("http://ex.org/i");

    let mut ont = oxidowl::ontology::Ontology::new();
    ont.add_axiom(df.sub_class_of(
        a.clone(),
        df.union_of(vec![b.clone(), c.clone(), d.clone()]),
    ));
    ont.add_axiom(df.sub_class_of(b, df.owl_nothing()));
    ont.add_axiom(df.sub_class_of(c, df.owl_nothing()));
    ont.add_axiom(df.class_assertion(a, i));
    df.auto_declare(&mut ont);

    assert!(is_consistent(ont), "A ⊑ B⊔C⊔D with D open is consistent");
}

/// E20/E26 witness residual: `A ⊑ ∃R.C`, `C ⊑ D`, `D ⊑ ⊥`, `A(i)`.
///
/// The existential witness is a `Generated` node; the E26 gate widening makes
/// the named-superclass walk run there, so `C → D → ⊥` is chased on the
/// witness. Traditional used to answer `consistent`; hyper already answered
/// `Unsatisfiable`. Both must now agree.
#[test]
fn witness_chain_to_bottom_is_inconsistent() {
    let df = DF::new();
    let a = df.class_ce("http://ex.org/A");
    let c = df.class_ce("http://ex.org/C");
    let d = df.class_ce("http://ex.org/D");
    let r = df.obj_prop("http://ex.org/R");
    let i = df.named("http://ex.org/i");

    let mut ont = oxidowl::ontology::Ontology::new();
    ont.add_axiom(df.sub_class_of(a.clone(), df.some_values_from(r, c.clone())));
    ont.add_axiom(df.sub_class_of(c, d.clone()));
    ont.add_axiom(df.sub_class_of(d, df.owl_nothing()));
    ont.add_axiom(df.class_assertion(a, i));
    df.auto_declare(&mut ont);

    let hyper = HyperTableauEngine::check_consistency(&ont).expect("hyper check");
    assert!(
        matches!(hyper, HyperResult::Unsatisfiable),
        "hyper must answer Unsatisfiable for the witness chain; got {hyper:?}"
    );
    assert!(
        !is_consistent(ont),
        "A ⊑ ∃R.C, C ⊑ D, D ⊑ ⊥ with A(i) is inconsistent: the Generated witness \
         must chase its named superclass chain"
    );
}

/// Deeper witness chain (two chased hops on the `Generated` node):
/// `A ⊑ ∃R.C`, `C ⊑ D`, `D ⊑ E`, `E ⊑ ⊥`, `A(i)`.
#[test]
fn witness_chain_two_hops_to_bottom_is_inconsistent() {
    let df = DF::new();
    let a = df.class_ce("http://ex.org/A");
    let c = df.class_ce("http://ex.org/C");
    let d = df.class_ce("http://ex.org/D");
    let e = df.class_ce("http://ex.org/E");
    let r = df.obj_prop("http://ex.org/R");
    let i = df.named("http://ex.org/i");

    let mut ont = oxidowl::ontology::Ontology::new();
    ont.add_axiom(df.sub_class_of(a.clone(), df.some_values_from(r, c.clone())));
    ont.add_axiom(df.sub_class_of(c, d.clone()));
    ont.add_axiom(df.sub_class_of(d, e.clone()));
    ont.add_axiom(df.sub_class_of(e, df.owl_nothing()));
    ont.add_axiom(df.class_assertion(a, i));
    df.auto_declare(&mut ont);

    let hyper = HyperTableauEngine::check_consistency(&ont).expect("hyper check");
    assert!(
        matches!(hyper, HyperResult::Unsatisfiable),
        "hyper must answer Unsatisfiable for the deep witness chain; got {hyper:?}"
    );
    assert!(
        !is_consistent(ont),
        "A ⊑ ∃R.C, C ⊑ D, D ⊑ E, E ⊑ ⊥ with A(i) is inconsistent"
    );
}

/// Phase-3 cycle regression: `A ≡ ∃R.A`, `A(a)` must terminate and stay
/// consistent. The drain sees `A → ∃R.A` (legacy) and `∃R.A → A`
/// (expression), and the label-set visited guard stops the cycle.
#[test]
fn cyclic_existential_equivalence_terminates_consistent() {
    let df = DF::new();
    let a = df.class_ce("http://ex.org/A");
    let r = df.obj_prop("http://ex.org/R");
    let i = df.named("http://ex.org/i");

    let mut ont = oxidowl::ontology::Ontology::new();
    ont.add_axiom(df.equivalent_classes(vec![a.clone(), df.some_values_from(r, a.clone())]));
    ont.add_axiom(df.class_assertion(a, i));
    df.auto_declare(&mut ont);

    assert!(
        is_consistent(ont),
        "A ≡ ∃R.A with A(a) must terminate and stay consistent"
    );
}
