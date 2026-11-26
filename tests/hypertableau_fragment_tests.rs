//! Fragment-guard tests for union heads the engine cannot ground.
//!
//! `axiom_compilers` emits an empty-bodied, free-variable disjunctive clause
//! for a `⊔` in **subclass** or **equivalence** position (and for the
//! `DisjointClasses` union arm). Nothing grounds the head variable, so the
//! engine must decline with `Unknown` (soundness first) rather than silently
//! deriving nothing and answering `Satisfiable`.
//!
//! The traditional engine is also wrong on these shapes (a pre-existing defect
//! logged as ISSUE.md E23), so its verdict is **reported**, never asserted.
//! Per-disjunct forward clauses land in M2b.

mod helpers;

use helpers::df::DF;
use oxidowl::{
    Result,
    config::ReasonerConfig,
    core::{
        reasoner::Reasoner,
        tableau::hyper::{HyperResult, HyperTableauEngine},
    },
    ontology::Ontology,
};

const EX: &str = "http://ex.org/";

fn hyper_verdict(ont: &Ontology) -> Result<Option<bool>> {
    match HyperTableauEngine::check_consistency(ont)? {
        HyperResult::Satisfiable(_) => Ok(Some(true)),
        HyperResult::Unsatisfiable => Ok(Some(false)),
        HyperResult::Unknown(reason) => {
            eprintln!("hyper returned Unknown: {reason}");
            Ok(None)
        }
    }
}

fn traditional_verdict(ont: &Ontology) -> Result<bool> {
    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    reasoner.load_ontology(ont.clone())?;
    reasoner.is_consistent()
}

/// The hyper engine must return `Unknown` with a non-empty reason (it must not
/// pretend to decide the ungrounded disjunction); the traditional verdict is
/// only printed, because it is known to be wrong on this shape (E23).
fn assert_unknown_and_report_traditional(
    ont: &Ontology,
    logical_expectation: bool,
    label: &str,
) -> Result<()> {
    let hyper = hyper_verdict(ont)?;
    let traditional = traditional_verdict(ont)?;
    println!(
        "[{label}] hyper={} traditional={} logical_expectation={}",
        match hyper {
            Some(true) => "consistent".to_string(),
            Some(false) => "inconsistent".to_string(),
            None => "UNKNOWN".to_string(),
        },
        if traditional {
            "consistent"
        } else {
            "inconsistent"
        },
        if logical_expectation {
            "consistent"
        } else {
            "inconsistent"
        }
    );
    assert_eq!(
        hyper, None,
        "[{label}] free-variable union head is outside the implemented fragment; \
         the engine must decline rather than answer"
    );
    Ok(())
}

/// `(B ⊔ C ⊔ D) ⊑ E`, `B(a)`, `¬E(a)` — logically inconsistent: `B(a)` makes
/// the union true, the subclass forces `E(a)`, contradicting `¬E(a)`.
/// The union-in-subclass arm compiles to an ungrounded disjunctive clause, so
/// the hyper engine must answer `Unknown` (regression: it used to saturate to
/// `Satisfiable`).
#[test]
fn subclass_union_head_is_declined_not_satisfiable() -> Result<()> {
    let df = DF::new();
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let e = df.class_ce(format!("{EX}E"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(df.union_of(vec![b.clone(), c, d]), e.clone()),
        df.class_assertion(b, a.clone()),
        df.class_assertion(df.complement_of(e), a),
    ]);
    df.auto_declare(&mut ont);

    assert_unknown_and_report_traditional(&ont, false, "subclass_union_head")
}

/// `A ≡ B ⊔ C ⊔ D`, `B(a)`, `¬A(a)` — logically inconsistent: `B(a)` implies
/// the union, hence `A(a)` under the equivalence. The equivalence union arm
/// also compiles to an ungrounded disjunctive clause → hyper must answer
/// `Unknown`.
#[test]
fn equivalence_union_head_is_declined_not_satisfiable() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.equivalent_classes(vec![a_cls.clone(), df.union_of(vec![b.clone(), c, d])]),
        df.class_assertion(b, a.clone()),
        df.class_assertion(df.complement_of(a_cls), a),
    ]);
    df.auto_declare(&mut ont);

    assert_unknown_and_report_traditional(&ont, false, "equivalence_union_head")
}

/// Logical-expectation oracle for the subclass-union shape: replacing the
/// union subclass by its per-disjunct forward implications (`B ⊑ E`,
/// `C ⊑ E`, `D ⊑ E`) is classically equivalent for this fixture and stays
/// inside the implemented fragment. Both engines must agree that the
/// per-disjunct ontology — and therefore the union fixture's *logical*
/// expectation — is inconsistent.
#[test]
fn subclass_union_logical_expectation_matches_per_disjunct_clauses() -> Result<()> {
    let df = DF::new();
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let e = df.class_ce(format!("{EX}E"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(b.clone(), e.clone()),
        df.sub_class_of(c, e.clone()),
        df.sub_class_of(d, e.clone()),
        df.class_assertion(b, a.clone()),
        df.class_assertion(df.complement_of(e), a),
    ]);
    df.auto_declare(&mut ont);

    assert_eq!(
        hyper_verdict(&ont)?,
        Some(false),
        "per-disjunct forward clauses are logically inconsistent"
    );
    assert!(
        !traditional_verdict(&ont)?,
        "traditional engine must decide the per-disjunct forward clauses"
    );
    Ok(())
}
