//! M2a differential tests: disjunctive clauses, branching and backtracking.
mod helpers;

use helpers::df::DF;
use oxidowl::{
    Result,
    config::ReasonerConfig,
    core::{
        reasoner::Reasoner,
        tableau::hyper::{HyperResult, HyperTableauEngine},
    },
    dl_clauses::DLClauseGenerator,
    ontology::Ontology,
};

const EX: &str = "http://ex.org/";

fn hyper_consistent(ont: &Ontology) -> Result<Option<bool>> {
    match HyperTableauEngine::check_consistency(ont)? {
        HyperResult::Satisfiable(_) => Ok(Some(true)),
        HyperResult::Unsatisfiable => Ok(Some(false)),
        HyperResult::Unknown(reason) => {
            eprintln!("hyper returned Unknown: {reason}");
            Ok(None)
        }
    }
}

fn traditional_consistent(ont: &Ontology) -> Result<bool> {
    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    reasoner.load_ontology(ont.clone())?;
    reasoner.is_consistent()
}

/// Strict dual parity: the hyper engine and the traditional engine must both
/// match the logical verdict (the traditional engine's named-superclass chain
/// gap was closed under ISSUE.md E20).
fn assert_parity(ont: &Ontology, expected: bool, label: &str) -> Result<()> {
    let hyper = hyper_consistent(ont)?;
    let traditional = traditional_consistent(ont)?;
    assert_eq!(hyper, Some(expected), "{label}: hyper verdict");
    assert_eq!(traditional, expected, "{label}: traditional verdict");
    Ok(())
}

fn three_way(unsat: [bool; 3], disjoint_with_a: bool) -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let i = df.named(format!("{EX}i"));
    let mut axioms = vec![
        df.sub_class_of(
            a.clone(),
            df.union_of(vec![b.clone(), c.clone(), d.clone()]),
        ),
        df.class_assertion(a.clone(), i),
    ];
    for (class, is_unsat) in [(&b, unsat[0]), (&c, unsat[1]), (&d, unsat[2])] {
        if is_unsat {
            axioms.push(df.sub_class_of(class.clone(), df.owl_nothing()));
        }
    }
    if disjoint_with_a {
        for class in [&b, &c, &d] {
            axioms.push(df.disjoint_classes(vec![a.clone(), class.clone()]));
        }
    }
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);

    let mut generator = DLClauseGenerator::new();
    let clauses = generator.generate_clauses(&ont)?;
    // E25 Phase 1: an all-named n-ary superclass union is compiled to the direct
    // Horn clause `A(x) → (B ⊔ C ⊔ D)(x)`, so the decision lives on the union
    // label path instead of an explicit disjunctive clause. The fixture must
    // still expose *some* branching demand; either encoding is acceptable.
    let union_label_head = |clauses: &[oxidowl::dl_clauses::DLClause]| {
        clauses.iter().any(|clause| {
            clause.head.len() == 1
                && clause.head[0].arguments.len() == 1
                && clause.head[0].predicate.contains('⊔')
        })
    };
    assert!(
        !clauses.disjunctive_clauses.is_empty()
            || union_label_head(&clauses.deterministic_clauses),
        "fixture must emit a branching construct (disjunctive clause or union pseudo-atom head)"
    );

    let expected = if disjoint_with_a {
        false
    } else {
        !(unsat[0] && unsat[1] && unsat[2])
    };
    assert_parity(
        &ont,
        expected,
        &format!("three_way unsat={unsat:?} disjoint={disjoint_with_a}"),
    )
}

#[test]
fn three_way_branch_matrix_without_disjointness() -> Result<()> {
    for mask in 0u8..8 {
        let unsat = [mask & 1 != 0, mask & 2 != 0, mask & 4 != 0];
        three_way(unsat, false)?;
    }
    Ok(())
}

#[test]
fn three_way_branch_matrix_with_disjointness() -> Result<()> {
    for mask in 0u8..8 {
        let unsat = [mask & 1 != 0, mask & 2 != 0, mask & 4 != 0];
        three_way(unsat, true)?;
    }
    Ok(())
}

#[test]
fn first_branch_clashes_second_succeeds() -> Result<()> {
    three_way([true, false, false], false)
}

#[test]
fn all_branches_clash() -> Result<()> {
    three_way([true, true, true], false)
}

/// Regression for the clash discarded inside `backtrack`: the union has an
/// explicit `owl:Nothing` disjunct in addition to two bottom subclasses, so
/// the third alternative raises its clash *inside* backtracking. Every branch
/// is closed, hence the ontology is inconsistent in both engines.
#[test]
fn union_with_explicit_bottom_disjunct_all_branches_clash() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a.clone(),
            df.union_of(vec![c.clone(), d.clone(), df.owl_nothing()]),
        ),
        df.sub_class_of(c, df.owl_nothing()),
        df.sub_class_of(d, df.owl_nothing()),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ont);
    assert_parity(&ont, false, "union with explicit owl:Nothing disjunct")
}

#[test]
fn multiple_disjunctive_clauses() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let e = df.class_ce(format!("{EX}E"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let f = df.class_ce(format!("{EX}F"));
    let g = df.class_ce(format!("{EX}G"));
    let h = df.class_ce(format!("{EX}H"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b, c, d])),
        df.sub_class_of(e.clone(), df.union_of(vec![f, g, h])),
        df.class_assertion(a, i.clone()),
        df.class_assertion(e, i),
    ]);
    df.auto_declare(&mut ont);
    assert_parity(&ont, true, "multiple disjunctive clauses")
}

#[test]
fn cyclic_disjunctive_tbox_terminates() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a.clone(),
            df.union_of(vec![b.clone(), c.clone(), d.clone()]),
        ),
        df.sub_class_of(b, a.clone()),
        df.sub_class_of(c, a.clone()),
        df.sub_class_of(d, a.clone()),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ont);
    assert_parity(&ont, true, "cyclic disjunctive TBox")
}

#[test]
fn multiple_individuals_and_branch_order_determinism() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let i1 = df.named(format!("{EX}i1"));
    let i2 = df.named(format!("{EX}i2"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b, c, d])),
        df.class_assertion(a.clone(), i1),
        df.class_assertion(a, i2),
    ]);
    df.auto_declare(&mut ont);
    let first = hyper_consistent(&ont)?;
    let second = hyper_consistent(&ont)?;
    assert_eq!(first, second, "branch order must be deterministic");
    assert_parity(&ont, true, "multiple individuals")
}
