//! E23: per-disjunct forward clauses for unions in subclass/equivalence
//! position.
//!
//! `axiom_compilers` used to emit an empty-bodied, free-variable disjunctive
//! clause for a `⊔` in **subclass** or **equivalence** position (and for the
//! `DisjointClasses` union arm). Nothing grounded the head variable, so the
//! hyper engine declined with `Unknown` and the traditional engine silently
//! answered `Satisfiable` on an inconsistent ontology.
//!
//! `(B ⊔ C ⊔ D) ⊑ E` is classically equivalent to `B ⊑ E ∧ C ⊑ E ∧ D ⊑ E`,
//! so when every operand is a **named** class the compiler now emits one
//! grounded unary forward clause per disjunct (plus, for equivalence, the
//! guarded `A ⊑ B ⊔ C ⊔ D` disjunction). Complex operands keep the old shape:
//! the **ternary** empty-bodied free-variable form still declines, while the
//! **binary** shape never reached that arm (its main clause has a
//! body-position union pseudo-atom that the matcher grounds per disjunct).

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

fn label(verdict: Option<bool>) -> &'static str {
    match verdict {
        Some(true) => "consistent",
        Some(false) => "inconsistent",
        None => "UNKNOWN",
    }
}

/// Both engines must decide the fixture with the expected verdict. This is the
/// E23 acceptance shape: the per-disjunct clauses are grounded, so the hyper
/// engine no longer declines. The traditional engine derives forward
/// consequences from `Tableau::concept_unfolding_rules` — its per-node
/// `ClauseChecker` only **validates** heads/violations, it does not derive
/// them — and the matching per-disjunct unfolding rules are populated from the
/// `⊑`/`≡` axioms.
fn assert_parity(ont: &Ontology, expect_consistent: bool, test: &str) -> Result<()> {
    let hyper = hyper_verdict(ont)?;
    let traditional = traditional_verdict(ont)?;
    println!(
        "[{test}] hyper={} traditional={} logical_expectation={}",
        label(hyper),
        if traditional {
            "consistent"
        } else {
            "inconsistent"
        },
        if expect_consistent {
            "consistent"
        } else {
            "inconsistent"
        }
    );
    assert_eq!(
        hyper,
        Some(expect_consistent),
        "[{test}] hyper engine must decide the grounded per-disjunct clauses"
    );
    assert_eq!(
        traditional, expect_consistent,
        "[{test}] traditional engine must decide the per-disjunct forward clauses"
    );
    Ok(())
}

/// `(B ⊔ C ⊔ D) ⊑ E`, `B(a)`, `¬E(a)` — logically inconsistent: `B(a)` makes
/// the union true, the subclass forces `E(a)`, contradicting `¬E(a)`.
/// The subclass union arm now compiles to `B ⊑ E`, `C ⊑ E`, `D ⊑ E`, so both
/// engines must answer **inconsistent**.
#[test]
fn subclass_union_head_is_inconsistent_in_both_engines() -> Result<()> {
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

    assert_parity(&ont, false, "subclass_union_head")
}

/// `A ≡ B ⊔ C ⊔ D`, `B(a)`, `¬A(a)` — logically inconsistent: `B(a)` forces
/// `A(a)` through the per-disjunct `B ⊑ A` clause, contradicting `¬A(a)`.
/// Both engines must answer **inconsistent**; the reverse direction
/// `A ⊑ B ⊔ C ⊔ D` is emitted as a guarded disjunctive clause.
#[test]
fn equivalence_union_head_is_inconsistent_in_both_engines() -> Result<()> {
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

    assert_parity(&ont, false, "equivalence_union_head")
}

/// Binary union in subclass position: `(B ⊔ C) ⊑ E`, `B(a)`, `¬E(a)`.
/// At HEAD the binary shape did **not** produce the empty-bodied free-variable
/// clause (that arm is gated by `ops.len() > 2`): its main clause had a
/// body-position union pseudo-atom `body=[(B ⊔ C)] → head=[E]`, which the hyper
/// matcher classifies as supported and grounds per disjunct, so hyper already
/// **decided** this fixture; only the ternary empty-bodied clause was declined.
/// The per-disjunct rewrite simply extends arity ≥ 2 (so the traditional
/// engine, whose forward derivation comes from `concept_unfolding_rules`, also
/// decides it). Both engines must answer **inconsistent**.
#[test]
fn binary_subclass_union_derives_named_superclass() -> Result<()> {
    let df = DF::new();
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let e = df.class_ce(format!("{EX}E"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(df.union_of(vec![b.clone(), c]), e.clone()),
        df.class_assertion(b, a.clone()),
        df.class_assertion(df.complement_of(e), a),
    ]);
    df.auto_declare(&mut ont);

    assert_parity(&ont, false, "binary_subclass_union")
}

/// Consistent control: `(B ⊔ C ⊔ D) ⊑ E`, `B(a)` only. The per-disjunct
/// clauses derive `E(a)`; there is no negative `E` fact, so both engines must
/// answer **consistent** (the rewrite must not over-constrain).
#[test]
fn subclass_union_head_consistent_control() -> Result<()> {
    let df = DF::new();
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let e = df.class_ce(format!("{EX}E"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(df.union_of(vec![b.clone(), c, d]), e),
        df.class_assertion(b, a),
    ]);
    df.auto_declare(&mut ont);

    assert_parity(&ont, true, "subclass_union_head_consistent")
}

/// Complex operand with the `ops.len() > 2` gate that guards the
/// ungrounded-clause fallback: `(B ⊔ C ⊔ ∃R.C) ⊑ E`. The per-disjunct rewrite
/// requires every operand to be a named class, so this keeps the old clause
/// shape and the hyper fragment guard must still decline it (`Unknown`,
/// non-empty reason). The traditional verdict is reported, not asserted.
///
/// Note: the *binary* shape `(B ⊔ ∃R.C) ⊑ E` does not reach the ungrounded
/// clause (it falls through to a body-position union pseudo-atom), which the
/// hyper matcher already evaluates per disjunct; a probe reports it as
/// soundly decided `inconsistent` on this fixture while the traditional engine
/// stays `consistent` because it has no named-disjunct unfolding rule for a
/// complex operand (reported, not asserted).
#[test]
fn complex_operand_subclass_union_still_declines() -> Result<()> {
    let df = DF::new();
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let e = df.class_ce(format!("{EX}E"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));

    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            df.union_of(vec![
                b.clone(),
                c,
                df.some_values_from(r.clone(), d.clone()),
            ]),
            e.clone(),
        ),
        df.class_assertion(b.clone(), a.clone()),
        df.class_assertion(df.complement_of(e.clone()), a.clone()),
    ]);
    df.auto_declare(&mut ont);

    let traditional = traditional_verdict(&ont)?;
    match HyperTableauEngine::check_consistency(&ont)? {
        HyperResult::Unknown(reason) => {
            println!(
                "[complex_operand_subclass_union] hyper=UNKNOWN reason={reason} traditional={}",
                if traditional {
                    "consistent"
                } else {
                    "inconsistent"
                }
            );
            assert!(
                !reason.trim().is_empty(),
                "Unknown reason must be non-empty and actionable"
            );
        }
        other => panic!(
            "[complex_operand_subclass_union] complex operand must keep the declinable \
             clause shape; got {other:?}"
        ),
    }

    // Binary probe (reported only): body-position union the hyper engine
    // already evaluates per disjunct.
    let mut binary = df.build_ontology(vec![
        df.sub_class_of(
            df.union_of(vec![b.clone(), df.some_values_from(r, d)]),
            e.clone(),
        ),
        df.class_assertion(b, a.clone()),
        df.class_assertion(df.complement_of(e), a),
    ]);
    df.auto_declare(&mut binary);
    println!(
        "[complex_operand_binary_probe] hyper={} traditional={}",
        label(hyper_verdict(&binary)?),
        if traditional_verdict(&binary)? {
            "consistent"
        } else {
            "inconsistent"
        }
    );
    Ok(())
}

/// `DisjointClasses(B ⊔ C, D)`, `B(a)`, `D(a)` — logically inconsistent: the
/// union operand is disjoint with `D`, so `B(a)` alone clashes with `D(a)`.
/// The union arm now emits the per-disjunct constraints `B ⊓ D ⊑ ⊥` and
/// `C ⊓ D ⊑ ⊥` instead of an ungrounded coverage disjunction.
#[test]
fn disjoint_classes_union_operand_is_per_disjunct() -> Result<()> {
    let df = DF::new();
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.disjoint_classes(vec![df.union_of(vec![b.clone(), c]), d.clone()]),
        df.class_assertion(b, a.clone()),
        df.class_assertion(d, a),
    ]);
    df.auto_declare(&mut ont);

    assert_parity(&ont, false, "disjoint_classes_union_operand")
}

/// Logical-expectation oracle for the subclass-union shape: replacing the
/// union subclass by its per-disjunct forward implications (`B ⊑ E`,
/// `C ⊑ E`, `D ⊑ E`) is classically equivalent for this fixture. Both engines
/// must agree that the per-disjunct ontology is inconsistent.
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

    assert_parity(&ont, false, "per_disjunct_logical_expectation")
}
