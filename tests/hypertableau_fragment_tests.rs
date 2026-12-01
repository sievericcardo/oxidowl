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
use oxidowl::core::tableau::ConceptLabel;
#[cfg(debug_assertions)]
use oxidowl::core::tableau::hyper::test_support::dual_run_checks_for_consistency;
use oxidowl::{
    Result,
    config::ReasonerConfig,
    core::tableau::{
        MAX_CARDINALITY_BOUND, TableauState,
        hyper::{HyperConfig, HyperResult, HyperTableauEngine},
    },
    ontology::{ClassExpression, Ontology},
};
use std::time::Duration;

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

/// The traditional engine's verdict. Built directly (env-independent — the
/// factory default is traditional since 2026-12-01, but a bare path would
/// follow any ambient `OXIDOWL_HYPER`).
fn traditional_verdict(ont: &Ontology) -> Result<bool> {
    let factory = oxidowl::core::reasoner::TableauFactory::new(ReasonerConfig::default())?;
    let mut tableau = factory.tableau_builder().build_for_consistency(ont)?;
    match tableau.run()? {
        TableauState::Satisfiable => Ok(true),
        TableauState::Unsatisfiable => Ok(false),
        TableauState::Unknown => Err(oxidowl::Error::reasoning(
            "traditional tableau returned unknown",
        )),
    }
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

/// E26: `(B ⊔ C ⊔ ∃R.C) ⊑ E`, `B(a)`, `¬E(a)` is logically **inconsistent**
/// and both engines must now decide it. E26 registers one rule per disjunct
/// with mixed operands, so the traditional engine derives `E` from the named
/// disjunct `B` and clashes with `¬E`; the hyper engine does the same from the
/// per-disjunct clause.
///
/// The binary shape `(B ⊔ ∃R.C) ⊑ E` is asserted at parity too (it used to be
/// a report-only probe where traditional answered `consistent`).
#[test]
fn complex_operand_subclass_union_is_inconsistent() -> Result<()> {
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
    assert_parity(&ont, false, "complex_operand_subclass_union")?;

    let mut binary = df.build_ontology(vec![
        df.sub_class_of(
            df.union_of(vec![b.clone(), df.some_values_from(r, d)]),
            e.clone(),
        ),
        df.class_assertion(b, a.clone()),
        df.class_assertion(df.complement_of(e), a),
    ]);
    df.auto_declare(&mut binary);
    assert_parity(&binary, false, "complex_operand_binary_union")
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

/// E25 Phase 1 clause-shape pin: an **all-named** n-ary superclass union is
/// compiled to the direct Horn clause `A(x) → (B1 ⊔ B2 ⊔ B3)(x)`.
///
/// The old encoding emitted an explicit guarded disjunction
/// (`A(x) → B1(x) ∨ B2(x) ∨ B3(x)`) plus an `introduce_definition` round trip
/// (`A → def:N`, `def:N → (⊔)`, `(⊔) → def:N`). The definition pseudo-atom
/// cross-fired `O(clauses × store)` on the distinct scaling shape. This fixture
/// is red on the old shape (two `def:` clauses, one disjunctive clause) and
/// green on the direct compile: **no** `def:` atom anywhere and exactly one
/// union-pseudo head grounded on `A`.
#[test]
fn superclass_named_union_compiles_to_one_direct_union_head() -> Result<()> {
    use oxidowl::dl_clauses::DLClauseGenerator;

    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b1 = df.class_ce(format!("{EX}B1"));
    let b2 = df.class_ce(format!("{EX}B2"));
    let b3 = df.class_ce(format!("{EX}B3"));
    let mut ont = df.build_ontology(vec![df.sub_class_of(a, df.union_of(vec![b1, b2, b3]))]);
    df.auto_declare(&mut ont);

    let mut generator = DLClauseGenerator::new();
    let clauses = generator.generate_clauses(&ont)?;
    let all: Vec<&oxidowl::dl_clauses::DLClause> = clauses
        .deterministic_clauses
        .iter()
        .chain(clauses.disjunctive_clauses.iter())
        .collect();

    let def_atoms: Vec<String> = all
        .iter()
        .flat_map(|clause| clause.body.iter().chain(clause.head.iter()))
        .filter(|atom| atom.predicate.starts_with("def:"))
        .map(|atom| atom.predicate.clone())
        .collect();
    assert!(
        def_atoms.is_empty(),
        "the superclass arm must not introduce a definition pseudo-atom, saw {def_atoms:?}"
    );

    let union_heads: Vec<&oxidowl::dl_clauses::DLClause> = all
        .iter()
        .copied()
        .filter(|clause| {
            clause.head.len() == 1
                && clause.head[0].arguments.len() == 1
                && clause.head[0].predicate.contains('⊔')
        })
        .collect();
    assert_eq!(
        union_heads.len(),
        1,
        "exactly one direct union-pseudo head clause expected, saw {union_heads:?}"
    );
    assert_eq!(
        union_heads[0].head[0].predicate, "(B1 ⊔ B2 ⊔ B3)",
        "the single head must be the union pseudo-atom"
    );
    assert_eq!(
        union_heads[0].body.len(),
        1,
        "the direct union clause must be grounded on the subclass"
    );
    assert!(
        union_heads[0].body[0].predicate.contains('A'),
        "the direct union clause must be guarded by the subclass `A`, saw {:?}",
        union_heads[0].body[0].predicate
    );
    assert!(
        clauses.disjunctive_clauses.is_empty(),
        "the guarded explicit disjunction must be dropped, saw {:?}",
        clauses.disjunctive_clauses
    );
    Ok(())
}

/// Print every unary predicate the clause layer mints for `ont` (diagnostic for
/// the fragment-guard tests).
fn dump_unary_predicates(ont: &Ontology) -> Result<Vec<String>> {
    use oxidowl::dl_clauses::DLClauseGenerator;

    let mut generator = DLClauseGenerator::new();
    let set = generator.generate_clauses(ont)?;
    let mut predicates: Vec<String> = set
        .deterministic_clauses
        .iter()
        .chain(set.disjunctive_clauses.iter())
        .flat_map(|clause| clause.body.iter().chain(clause.head.iter()))
        .filter(|atom| atom.arguments.len() == 1)
        .map(|atom| atom.predicate.clone())
        .collect();
    predicates.sort();
    predicates.dedup();
    Ok(predicates)
}

/// Assert a data-cardinality fixture is decided with the expected verdict and
/// no opaque `ComplexExpr_*` label remains in the clause set.
fn assert_data_cardinality_decided(
    ont: &Ontology,
    expected_consistent: bool,
    test: &str,
) -> Result<()> {
    let predicates = dump_unary_predicates(ont)?;
    println!("[{test}] unary predicates: {predicates:?}");
    assert!(
        !predicates.iter().any(|p| p.starts_with("ComplexExpr_")),
        "[{test}] data cardinality must render as a decided `≥d/≤d/=d` label, saw {predicates:?}"
    );
    match HyperTableauEngine::check_consistency(ont)? {
        HyperResult::Satisfiable(_) => assert!(
            expected_consistent,
            "[{test}] hyper returned Satisfiable for an inconsistent data cardinality"
        ),
        HyperResult::Unsatisfiable => assert!(
            !expected_consistent,
            "[{test}] hyper returned Unsatisfiable for a consistent data cardinality"
        ),
        HyperResult::Unknown(reason) => {
            panic!("[{test}] data cardinality must be decided, got Unknown: {reason}")
        }
    }
    Ok(())
}

/// `A ⊑ DataMinCardinality(2 P xsd:int)`, `A(a)` — decided consistent: two
/// distinct `xsd:int` values are generated.
#[test]
fn data_min_cardinality_restriction_is_decided() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let p = df.data_prop(format!("{EX}P"));
    let xsd_int = df.data_range_dt("http://www.w3.org/2001/XMLSchema#int");
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a_cls.clone(),
            ClassExpression::DataMinCardinality {
                property: p,
                cardinality: 2,
                filler: xsd_int,
            },
        ),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);

    assert_data_cardinality_decided(&ont, true, "data_min_cardinality")
}

/// `A ⊑ DataMaxCardinality(0 P xsd:int)`, `A(a)`, `P(a, "7")` — logically
/// **inconsistent** (at most 0 values, but one exists). The label is now
/// enforced by the fixpoint data-cardinality check.
#[test]
fn data_max_cardinality_zero_restriction_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let p = df.data_prop(format!("{EX}P"));
    let xsd_int = df.data_range_dt("http://www.w3.org/2001/XMLSchema#int");
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a_cls.clone(),
            ClassExpression::DataMaxCardinality {
                property: p.clone(),
                cardinality: 0,
                filler: xsd_int.clone(),
            },
        ),
        df.class_assertion(a_cls, a.clone()),
        df.data_property_assertion(
            p,
            a,
            df.typed_literal("7", "http://www.w3.org/2001/XMLSchema#int"),
        ),
    ]);
    df.auto_declare(&mut ont);

    assert_data_cardinality_decided(&ont, false, "data_max_cardinality_zero")
}

/// `A ⊑ ∃R.DataMinCardinality(2 P xsd:int)`, `A(a)` — the nested data
/// cardinality is decided on the existential witness (two values created).
#[test]
fn data_cardinality_as_existential_filler_is_decided() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let r = df.obj_prop(format!("{EX}R"));
    let p = df.data_prop(format!("{EX}P"));
    let xsd_int = df.data_range_dt("http://www.w3.org/2001/XMLSchema#int");
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a_cls.clone(),
            df.some_values_from(
                r,
                ClassExpression::DataMinCardinality {
                    property: p,
                    cardinality: 2,
                    filler: xsd_int,
                },
            ),
        ),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);

    assert_data_cardinality_decided(&ont, true, "data_cardinality_filler")
}

/// `A ⊑ DataExactCardinality(1 P xsd:int)`, `A(a)` — decided consistent with
/// exactly one generated value.
#[test]
fn data_exact_cardinality_restriction_is_decided() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let p = df.data_prop(format!("{EX}P"));
    let xsd_int = df.data_range_dt("http://www.w3.org/2001/XMLSchema#int");
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a_cls.clone(),
            ClassExpression::DataExactCardinality {
                property: p,
                cardinality: 1,
                filler: xsd_int,
            },
        ),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);

    assert_data_cardinality_decided(&ont, true, "data_exact_cardinality")
}

// ═══════════════════════════════════════════════════════════════════════════
// E22 — bounded sound increment for object cardinalities.
//
// Decided: `≥n R.C` (atomic non-inverse role, plain-class/`owl:Thing` filler),
// `≤0`, `≤1` (post-saturation), `=0`, `=1`, and the `≤1`/`=1` equality
// disjunction with **exactly two** non-distinct successors (merged at the
// fixpoint). Still declined: `≤n`/`=n` for n ≥ 2, `≤1` with **three or more**
// non-distinct successors (needs combinatorial pair selection), inverse/chain
// roles, nominal/complex fillers, and data cardinalities.
// ═══════════════════════════════════════════════════════════════════════════

/// Assert the hyper engine decides `ont` as `expected_consistent` and the
/// traditional engine agrees.
fn assert_cardinality_decided(
    ont: &Ontology,
    expected_consistent: bool,
    label: &str,
) -> Result<()> {
    let hyper = HyperTableauEngine::check_consistency(ont)?;
    let traditional = traditional_verdict(ont)?;
    println!(
        "[{label}] hyper={} traditional={} expected={}",
        match &hyper {
            HyperResult::Satisfiable(_) => "consistent",
            HyperResult::Unsatisfiable => "inconsistent",
            HyperResult::Unknown(_) => "UNKNOWN",
        },
        if traditional {
            "consistent"
        } else {
            "inconsistent"
        },
        if expected_consistent {
            "consistent"
        } else {
            "inconsistent"
        }
    );
    match &hyper {
        HyperResult::Satisfiable(_) => assert!(
            expected_consistent,
            "[{label}] hyper returned Satisfiable but the fixture is inconsistent"
        ),
        HyperResult::Unsatisfiable => assert!(
            !expected_consistent,
            "[{label}] hyper returned Unsatisfiable but the fixture is consistent"
        ),
        HyperResult::Unknown(reason) => {
            panic!("[{label}] cardinality fixture must be decided, got Unknown: {reason}")
        }
    }
    assert_eq!(
        traditional, expected_consistent,
        "[{label}] traditional oracle verdict"
    );
    Ok(())
}

/// Assert the hyper engine still declines `ont` with a non-empty reason (the
/// traditional oracle is reported, not asserted, where it is known-wrong or
/// simply irrelevant).
fn assert_cardinality_declined(ont: &Ontology, label: &str) -> Result<()> {
    let hyper = HyperTableauEngine::check_consistency(ont)?;
    let traditional = traditional_verdict(ont)?;
    println!(
        "[{label}] hyper={} traditional={}",
        match &hyper {
            HyperResult::Satisfiable(_) => "consistent".to_string(),
            HyperResult::Unsatisfiable => "inconsistent".to_string(),
            HyperResult::Unknown(reason) => format!("UNKNOWN({reason})"),
        },
        if traditional {
            "consistent"
        } else {
            "inconsistent"
        }
    );
    match hyper {
        HyperResult::Unknown(reason) => {
            assert!(
                !reason.trim().is_empty(),
                "[{label}] Unknown reason must be non-empty"
            );
            Ok(())
        }
        other => panic!("[{label}] expected Unknown (still outside the increment), got {other:?}"),
    }
}

fn role_successors(
    snap: &oxidowl::core::reasoner::tableau::TableauSnapshot,
    from: usize,
) -> Vec<usize> {
    // Merged successors leave one edge per source occurrence in the snapshot;
    // count *distinct* target nodes (the representative is the target id after
    // every merge, so deduplicating the target ids is the logical count).
    let mut targets: std::collections::BTreeSet<usize> = snap
        .edges
        .iter()
        .filter(|(f, _, role)| {
            *f == from && (role == "R" || role.ends_with("/R") || role.ends_with("#R"))
        })
        .map(|&(_, to, _)| to)
        .collect();
    // Also collapse targets that are distinct ids but the same individual in
    // the snapshot map (a merge may not rewrite every recorded edge target).
    let id_to_individual: std::collections::HashMap<usize, String> = snap
        .individual_nodes
        .iter()
        .map(|(name, &id)| (id, name.clone()))
        .collect();
    let mut seen_individuals = std::collections::HashSet::new();
    targets.retain(|id| match id_to_individual.get(id) {
        Some(name) => seen_individuals.insert(name.clone()),
        None => true,
    });
    targets.into_iter().collect()
}

/// Fixture 1: `A ⊑ ≥1 R.C`, `A(a)` → Satisfiable (one witness).
#[test]
fn card_ge_one_is_consistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a_cls.clone(), df.min_cardinality(1, r, c)),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);

    assert_cardinality_decided(&ont, true, "card_ge_one")
}

/// Fixture 2: `A ⊑ ≥2 R.C`, `A(a)` → Satisfiable with **exactly two** fresh
/// `R`-successors.
#[test]
fn card_ge_two_creates_exactly_two_successors() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a_cls.clone(), df.min_cardinality(2, r, c)),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);

    let HyperResult::Satisfiable(snap) = HyperTableauEngine::check_consistency(&ont)? else {
        panic!("card_ge_two must be Satisfiable");
    };
    assert!(traditional_verdict(&ont)?, "traditional oracle");
    let a_node = snap
        .individual_nodes
        .get(&format!("{EX}a"))
        .copied()
        .expect("a has a node");
    let successors = role_successors(&snap, a_node);
    println!("[card_ge_two] successors={successors:?}");
    assert_eq!(
        successors.len(),
        2,
        "≥2 must create exactly two R-successors, got {successors:?}"
    );
    assert_ne!(successors[0], successors[1]);
    Ok(())
}

/// Fixture 3: `A ⊑ ≥2 R.C`, `A ⊑ ≤1 R.C`, `A(a)` → **Unsatisfiable**. This
/// also proves the `≥2` witnesses are marked pairwise `neq` (otherwise `≤1`
/// would decline with `Unknown` instead of clashing).
#[test]
fn card_ge_two_with_le_one_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a_cls.clone(), df.min_cardinality(2, r.clone(), c.clone())),
        df.sub_class_of(a_cls.clone(), df.max_cardinality(1, r, c)),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);

    assert_cardinality_decided(&ont, false, "card_ge_two_with_le_one")
}

/// Fixture 4: `A ⊑ ≤1 R.⊤`, `R(a,x)`, `R(a,y)`, `DifferentIndividuals(x y)`,
/// `A(a)` → **Unsatisfiable** (provable `neq` pair).
#[test]
fn card_le_one_with_two_distinct_successors_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a_cls.clone(),
            df.max_cardinality(1, r.clone(), df.owl_thing()),
        ),
        df.object_property_assertion(r.clone(), a.clone(), x.clone()),
        df.object_property_assertion(r, a.clone(), y.clone()),
        df.different_individuals(vec![x, y]),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);

    assert_cardinality_decided(&ont, false, "card_le_one_two_distinct")
}

/// Fixture 5: `A ⊑ ≤1 R.C`, `A(a)`, `R(a,x)`, `C(x)` → Satisfiable.
#[test]
fn card_le_one_single_filler_successor_is_consistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let x = df.named(format!("{EX}x"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a_cls.clone(), df.max_cardinality(1, r.clone(), c.clone())),
        df.class_assertion(a_cls, a.clone()),
        df.object_property_assertion(r, a, x.clone()),
        df.class_assertion(c, x),
    ]);
    df.auto_declare(&mut ont);

    assert_cardinality_decided(&ont, true, "card_le_one_single")
}

/// Fixture 6: `A ⊑ =1 R.C`, `A(a)` → Satisfiable (a witness exists).
#[test]
fn card_eq_one_is_consistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a_cls.clone(), df.exact_cardinality(1, r, c)),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);

    assert_cardinality_decided(&ont, true, "card_eq_one")
}

/// Fixture 7: `A ⊑ ≤0 R.C`, `A(a)`, `R(a,x)`, `C(x)` → **Unsatisfiable**.
#[test]
fn card_le_zero_with_filler_successor_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let x = df.named(format!("{EX}x"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a_cls.clone(), df.max_cardinality(0, r.clone(), c.clone())),
        df.class_assertion(a_cls, a.clone()),
        df.object_property_assertion(r, a, x.clone()),
        df.class_assertion(c, x),
    ]);
    df.auto_declare(&mut ont);

    assert_cardinality_decided(&ont, false, "card_le_zero")
}

/// Fixture 8: `≤1 R.⊤` with two successors and **no** `DifferentIndividuals`
/// → the equality-disjunction case is **decided** at the fixpoint by merging
/// the two successors (they may denote one individual), so the ontology is
/// consistent.
///
/// The traditional verdict is **reported only**: it assumes unique names and
/// therefore answers inconsistent, which is the documented fallback behaviour
/// (not an oracle) for this shape.
#[test]
fn card_le_one_without_neq_merges_and_is_consistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a_cls.clone(),
            df.max_cardinality(1, r.clone(), df.owl_thing()),
        ),
        df.object_property_assertion(r.clone(), a.clone(), x),
        df.object_property_assertion(r, a.clone(), y),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);

    let hyper = HyperTableauEngine::check_consistency(&ont)?;
    let traditional = traditional_verdict(&ont)?;
    println!(
        "[card_le_one_no_neq] hyper={:?} traditional={traditional} \
         (traditional reported only: unique-name assumption)",
        match &hyper {
            HyperResult::Satisfiable(_) => "consistent",
            HyperResult::Unsatisfiable => "inconsistent",
            HyperResult::Unknown(_) => "UNKNOWN",
        }
    );
    match hyper {
        HyperResult::Satisfiable(snap) => {
            // The merge is visible: both named individuals map to one node.
            let nx = snap.individual_nodes.get(&format!("{EX}x")).copied();
            let ny = snap.individual_nodes.get(&format!("{EX}y")).copied();
            assert_eq!(
                nx, ny,
                "the ≤1 equality choice must merge x and y, got x={nx:?} y={ny:?}"
            );
            Ok(())
        }
        other => panic!(
            "[card_le_one_no_neq] two mergeable successors must be decided \
             consistent, got {other:?}"
        ),
    }
}

/// Same equality-disjunction decision with a **named filler**:
/// `A ⊑ ≤1 R.C`, `R(a,x)`, `C(x)`, `R(a,y)`, `C(y)`, `A(a)` → consistent.
#[test]
fn card_le_one_named_filler_two_successors_merge() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a_cls.clone(), df.max_cardinality(1, r.clone(), c.clone())),
        df.object_property_assertion(r.clone(), a.clone(), x.clone()),
        df.class_assertion(c.clone(), x),
        df.object_property_assertion(r, a.clone(), y.clone()),
        df.class_assertion(c, y),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);

    let hyper = HyperTableauEngine::check_consistency(&ont)?;
    let traditional = traditional_verdict(&ont)?;
    println!("[card_le_one_c_filler_merge] hyper={hyper:?} traditional={traditional}");
    assert!(
        matches!(hyper, HyperResult::Satisfiable(_)),
        "≤1 R.C with two mergeable C-successors must be consistent, got {hyper:?}"
    );
    Ok(())
}

/// `≤1` whose merge would collapse a `C` and a `¬C` successor → **inconsistent**.
///
/// The merge is a legitimate model choice only while the collapsed node stays
/// consistent. `heads::merge_nodes` copies labels without re-running the
/// per-atom clash checks, so the fixpoint decision re-scans the survivor for
/// `C ∧ ¬C` (and `owl:Nothing`) and reports the clash the merge created.
#[test]
fn card_le_one_merge_into_complementary_labels_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a_cls.clone(),
            df.max_cardinality(1, r.clone(), df.owl_thing()),
        ),
        df.object_property_assertion(r.clone(), a.clone(), x.clone()),
        df.object_property_assertion(r, a.clone(), y.clone()),
        df.class_assertion(c.clone(), x),
        df.class_assertion(df.complement_of(c), y),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);

    let hyper = HyperTableauEngine::check_consistency(&ont)?;
    let traditional = traditional_verdict(&ont)?;
    println!("[card_le_one_complement_merge] hyper={hyper:?} traditional={traditional}");
    assert!(
        matches!(hyper, HyperResult::Unsatisfiable),
        "merging a C and a ¬C successor is a contradiction, got {hyper:?}"
    );
    Ok(())
}

/// `=1 R.⊤` with a single `R`-successor and no second one → consistent (the
/// `≥1` half is met, the `≤1` half has nothing to merge).
#[test]
fn card_eq_one_thing_filler_single_successor_is_consistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let x = df.named(format!("{EX}x"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a_cls.clone(),
            df.exact_cardinality(1, r.clone(), df.owl_thing()),
        ),
        df.object_property_assertion(r, a.clone(), x),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);

    let hyper = HyperTableauEngine::check_consistency(&ont)?;
    let traditional = traditional_verdict(&ont)?;
    println!("[card_eq_one_thing_single] hyper={hyper:?} traditional={traditional}");
    assert!(
        matches!(hyper, HyperResult::Satisfiable(_)),
        "=1 R.⊤ with one successor must be consistent, got {hyper:?}"
    );
    Ok(())
}

/// `=1 R.⊤` with two mergeable successors → consistent via the same merge.
#[test]
fn card_eq_one_thing_filler_two_successors_merge() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a_cls.clone(),
            df.exact_cardinality(1, r.clone(), df.owl_thing()),
        ),
        df.object_property_assertion(r.clone(), a.clone(), x),
        df.object_property_assertion(r, a.clone(), y),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);

    let hyper = HyperTableauEngine::check_consistency(&ont)?;
    let traditional = traditional_verdict(&ont)?;
    println!("[card_eq_one_thing_two] hyper={hyper:?} traditional={traditional}");
    assert!(
        matches!(hyper, HyperResult::Satisfiable(_)),
        "=1 R.⊤ with two mergeable successors must be consistent, got {hyper:?}"
    );
    Ok(())
}

/// `=1` with **two** mergeable successors → the `≤1` half merges them, the
/// `≥1` half is still met by the survivor → consistent.
#[test]
fn card_eq_one_two_mergeable_successors_is_consistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a_cls.clone(), df.exact_cardinality(1, r.clone(), c.clone())),
        df.object_property_assertion(r.clone(), a.clone(), x.clone()),
        df.class_assertion(c.clone(), x),
        df.object_property_assertion(r, a.clone(), y.clone()),
        df.class_assertion(c, y),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);

    let hyper = HyperTableauEngine::check_consistency(&ont)?;
    let traditional = traditional_verdict(&ont)?;
    println!("[card_eq_one_two_merge] hyper={hyper:?} traditional={traditional}");
    assert!(
        matches!(hyper, HyperResult::Satisfiable(_)),
        "=1 with two mergeable successors must be consistent, got {hyper:?}"
    );
    Ok(())
}

/// `≤1 R.⊤` with **three** successors → the pairwise merge search is complete:
/// all three are merged into one node, so the fixture is consistent.
#[test]
fn card_le_one_three_successors_merge_to_one() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let mut axioms = vec![df.sub_class_of(
        a_cls.clone(),
        df.max_cardinality(1, r.clone(), df.owl_thing()),
    )];
    for name in ["x", "y", "z"] {
        axioms.push(df.object_property_assertion(
            r.clone(),
            a.clone(),
            df.named(format!("{EX}{name}")),
        ));
    }
    axioms.push(df.class_assertion(a_cls, a));
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);

    let HyperResult::Satisfiable(snap) = HyperTableauEngine::check_consistency(&ont)? else {
        panic!("three mergeable successors under ≤1 must be consistent");
    };
    let a_node = snap
        .individual_nodes
        .get(&format!("{EX}a"))
        .copied()
        .expect("a has a node");
    assert_eq!(
        role_successors(&snap, a_node).len(),
        1,
        "≤1 with three successors must merge them down to one"
    );
    Ok(())
}

/// Fixture 9: `≤2` with three mergeable successors → consistent (merge one
/// pair). The traditional engine reports inconsistent (unique-name
/// assumption); hyper decides the logical verdict.
#[test]
fn card_le_two_merges_three_successors_to_two() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let z = df.named(format!("{EX}z"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a_cls.clone(),
            df.max_cardinality(2, r.clone(), df.owl_thing()),
        ),
        df.object_property_assertion(r.clone(), a.clone(), x),
        df.object_property_assertion(r.clone(), a.clone(), y),
        df.object_property_assertion(r, a.clone(), z),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);

    let HyperResult::Satisfiable(snap) = HyperTableauEngine::check_consistency(&ont)? else {
        panic!("≤2 with three mergeable successors must be consistent");
    };
    let a_node = snap
        .individual_nodes
        .get(&format!("{EX}a"))
        .copied()
        .expect("a has a node");
    assert_eq!(
        role_successors(&snap, a_node).len(),
        2,
        "≤2 must merge three successors down to exactly two"
    );
    Ok(())
}

/// Fixture 10: `≥2 R.{a}` (nominal filler) → inconsistent: the nominal names
/// exactly one individual, so two distinct successors are impossible.
#[test]
fn card_ge_two_nominal_filler_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a_cls.clone(),
            ClassExpression::ObjectMinCardinality {
                property: r,
                cardinality: 2,
                filler: Box::new(ClassExpression::ObjectOneOf(vec![a.clone()])),
            },
        ),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);

    assert_cardinality_decided(&ont, false, "card_ge_two_nominal_filler")
}

/// Fixture 11: a cyclic TBox with a `≥2` head must terminate within a small
/// budget (blocking bounds the witness chain) and never report a timeout
/// decline.
#[test]
fn card_ge_two_on_cyclic_tbox_terminates() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let s = df.obj_prop(format!("{EX}S"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a_cls.clone(), df.min_cardinality(2, r, c)),
        df.sub_class_of(a_cls.clone(), df.some_values_from(s, a_cls.clone())),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);

    let result = HyperTableauEngine::check_consistency_with(
        &ont,
        HyperConfig {
            max_facts: 20_000,
            max_activations: 200_000,
            timeout: Some(Duration::from_secs(10)),
        },
    )?;
    println!("[card_cyclic] result={result:?}");
    assert!(
        !matches!(
            &result,
            HyperResult::Unknown(reason)
                if reason.contains("timeout") || reason.contains("budget")
        ),
        "cyclic cardinality TBox must terminate inside the budget, got {result:?}"
    );
    // The fixture is logically consistent. Allowed outcomes: a `Satisfiable`
    // verdict, or the documented `≥n` fixpoint decline for a blocked /
    // unexpanded witness (blocked nodes carry the label without successors;
    // the factory then falls back). `Unsatisfiable` would be unsound.
    match &result {
        HyperResult::Unsatisfiable => panic!(
            "the cyclic ≥2 TBox is logically consistent; a decisive Unsatisfiable is unsound"
        ),
        HyperResult::Unknown(reason) => {
            assert!(
                reason.contains("≥n no longer satisfied"),
                "the non-budget decline must be the fixpoint ≥n reason, got {reason}"
            );
            println!("[card_cyclic] declined at the fixpoint (blocked witness): {reason}");
        }
        HyperResult::Satisfiable(snap) => {
            // Idempotence: no node that carries the `≥2R.C` label may
            // accumulate more than two `R`-successors — a merged node may
            // re-trigger expansion, but the filler-aware recount must not
            // duplicate witnesses. (A blocked witness node carries the label
            // but is not expanded, so fewer than two is allowed; at least one
            // node must reach the bound.)
            let label = ConceptLabel::Atomic("≥2R.C".to_string());
            let mut seen = 0usize;
            let mut at_bound = 0usize;
            for (node, concepts) in snap.node_concepts.iter().enumerate() {
                if !concepts.contains(&label) {
                    continue;
                }
                seen += 1;
                let successors = role_successors(snap, node);
                assert!(
                    successors.len() <= 2,
                    "node {node} carries ≥2R.C and must not exceed two R-successors, got {successors:?}"
                );
                if successors.len() == 2 {
                    at_bound += 1;
                }
            }
            assert!(
                seen >= 1,
                "the cardinality label must exist on at least one node"
            );
            assert!(
                at_bound >= 1,
                "at least one expanded node must reach two R-successors"
            );
        }
    }
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// E22 review/QA blockers — conservative distinctness, fixpoint `≥n`, negation,
// undo, and E25 interaction.
// ═══════════════════════════════════════════════════════════════════════════

/// BLOCKER 1 regression: `FunctionalObjectProperty(R)`, `A ⊑ ≥2 R.C`,
/// `A(a)`, two pre-existing `R.C` successors. Functionality forces `x = y`;
/// the fixpoint `≥n` re-expansion creates a fresh witness, functionality forces
/// it equal to the survivor too, and the second attempt at the same count is a
/// genuine violation → hyper **inconsistent**. The traditional engine agrees.
#[test]
fn card_ge_two_functional_merges_below_bound_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.functional_object_property(r.clone()),
        df.sub_class_of(a_cls.clone(), df.min_cardinality(2, r.clone(), c.clone())),
        df.class_assertion(a_cls, a.clone()),
        df.object_property_assertion(r.clone(), a.clone(), x.clone()),
        df.class_assertion(c.clone(), x),
        df.object_property_assertion(r, a, y.clone()),
        df.class_assertion(c, y),
    ]);
    df.auto_declare(&mut ont);

    let hyper = HyperTableauEngine::check_consistency(&ont)?;
    let traditional = traditional_verdict(&ont)?;
    println!("[card_ge2_functional_merge] hyper={hyper:?} traditional={traditional}");
    assert!(
        matches!(hyper, HyperResult::Unsatisfiable),
        "functional + ≥2 R.C must be decided inconsistent, got {hyper:?}"
    );
    assert!(
        !traditional,
        "traditional oracle: functional + ≥2 R.C is inconsistent"
    );

    // Product path: both the explicit hyper runner and the factory entry point
    // decide the fixture (no fallback needed).
    let factory = oxidowl::core::reasoner::TableauFactory::new(ReasonerConfig::default())?;
    let mut runner = factory.create_for_consistency_hyper(&ont)?;
    let state = runner.run()?;
    assert!(
        matches!(state, oxidowl::core::tableau::TableauState::Unsatisfiable),
        "the explicit hyper path must decide inconsistent, got {state:?}"
    );
    Ok(())
}

/// BLOCKER 1(b): `≥2 R.C` with **three** pre-existing successors (strict
/// surplus → no `neq` asserted) plus `FunctionalObjectProperty(R)` merges them
/// all down to one. Re-expansion creates another witness, functionality
/// collapses it too, and the repeat-at-same-count guard identifies a genuine
/// violation → **inconsistent**.
#[test]
fn card_ge_two_merge_down_below_bound_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let mut axioms = vec![
        df.functional_object_property(r.clone()),
        df.sub_class_of(a_cls.clone(), df.min_cardinality(2, r.clone(), c.clone())),
        df.class_assertion(a_cls, a.clone()),
    ];
    for name in ["x", "y", "z"] {
        let ind = df.named(format!("{EX}{name}"));
        axioms.push(df.object_property_assertion(r.clone(), a.clone(), ind.clone()));
        axioms.push(df.class_assertion(c.clone(), ind));
    }
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);

    let hyper = HyperTableauEngine::check_consistency(&ont)?;
    let traditional = traditional_verdict(&ont)?;
    println!(
        "[card_ge2_merge_down] hyper={hyper:?} traditional={traditional} (traditional reported)"
    );
    assert!(
        matches!(hyper, HyperResult::Unsatisfiable),
        "merge-down below the ≥2 bound is a genuine violation, got {hyper:?}"
    );
    Ok(())
}

/// `≥3 R.C` with three **pre-existing** `R.C` successors → distinctness is
/// **not** entailed (they may alias), so the expansion records no `neq`; the
/// `≤1 S.⊤` over any pair is then decided by merging the pair, and the fixture
/// is consistent. The created-witness case (where the fresh nodes *are*
/// certified distinct) is covered by the `≥3` plain decision plus the engine
/// unit test `ge_three_created_witnesses_are_pairwise_neq`.
#[test]
fn card_ge_three_preexisting_witnesses_merge_under_leq() -> Result<()> {
    let names = ["x", "y", "z"];
    for (idx, (i, j)) in [(0usize, 1usize), (0, 2), (1, 2)].into_iter().enumerate() {
        let df = DF::new();
        let a_cls = df.class_ce(format!("{EX}A"));
        let c = df.class_ce(format!("{EX}C"));
        let r = df.obj_prop(format!("{EX}R"));
        let s = df.obj_prop(format!("{EX}S{idx}"));
        let a = df.named(format!("{EX}a"));
        let mut axioms = vec![
            df.sub_class_of(a_cls.clone(), df.min_cardinality(3, r.clone(), c.clone())),
            df.sub_class_of(
                a_cls.clone(),
                df.max_cardinality(1, s.clone(), df.owl_thing()),
            ),
            df.class_assertion(a_cls, a.clone()),
        ];
        let inds: Vec<_> = names
            .iter()
            .map(|name| df.named(format!("{EX}{name}")))
            .collect();
        for ind in &inds {
            axioms.push(df.object_property_assertion(r.clone(), a.clone(), ind.clone()));
            axioms.push(df.class_assertion(c.clone(), ind.clone()));
        }
        axioms.push(df.object_property_assertion(s.clone(), a.clone(), inds[i].clone()));
        axioms.push(df.object_property_assertion(s, a, inds[j].clone()));
        let mut ont = df.build_ontology(axioms);
        df.auto_declare(&mut ont);

        let HyperResult::Satisfiable(snap) = HyperTableauEngine::check_consistency(&ont)? else {
            panic!(
                "pre-existing ≥3 successors may alias, so pair ({i},{j}) must be \
                 decided consistent by the ≤1 merge"
            );
        };
        let a_node = snap
            .individual_nodes
            .get(&format!("{EX}a"))
            .copied()
            .expect("a has a node");
        assert_eq!(
            role_successors(&snap, a_node).len(),
            3,
            "the ≤1 S.⊤ merge collapses the pair and the ≥3 R.C fixpoint re-expansion restores the required witness"
        );
        println!("[card_ge3_preexisting] pair ({i},{j}) decided consistent");
    }

    // Control: `≥3` with **created** witnesses is decided (three successors).
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a_cls.clone(), df.min_cardinality(3, r.clone(), c)),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);
    let HyperResult::Satisfiable(snap) = HyperTableauEngine::check_consistency(&ont)? else {
        panic!("created-witness ≥3 must be decided Satisfiable");
    };
    let a_node = snap
        .individual_nodes
        .get(&format!("{EX}a"))
        .copied()
        .expect("a has a node");
    let successors = role_successors(&snap, a_node);
    assert_eq!(successors.len(), 3, "≥3 must create three R-successors");
    Ok(())
}

/// BLOCKER 2: `B ⊑ ¬(≤1 R.C)` with two distinct `C`-successors is logically
/// **consistent** (`¬≤1` = `≥2`). The dualised requirement (`Ge(2)`) is
/// satisfied by the two successors, so hyper decides consistent.
#[test]
fn card_negated_le_one_is_consistent() -> Result<()> {
    let df = DF::new();
    let b_cls = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let b = df.named(format!("{EX}b"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            b_cls.clone(),
            df.complement_of(df.max_cardinality(1, r.clone(), c.clone())),
        ),
        df.class_assertion(b_cls, b.clone()),
        df.object_property_assertion(r.clone(), b.clone(), x.clone()),
        df.class_assertion(c.clone(), x),
        df.object_property_assertion(r, b, y.clone()),
        df.class_assertion(c, y),
    ]);
    df.auto_declare(&mut ont);

    let hyper = HyperTableauEngine::check_consistency(&ont)?;
    let traditional = traditional_verdict(&ont)?;
    println!("[card_negated_le1] hyper={hyper:?} traditional={traditional}");
    assert!(
        matches!(hyper, HyperResult::Satisfiable(_)),
        "¬(≤1 R.C) = ≥2 is satisfied by the two successors, got {hyper:?}"
    );
    assert!(traditional, "traditional oracle: ¬(≤1 R.C) is consistent");
    Ok(())
}

/// BLOCKER 2: `B ⊑ ¬(≥2 R.C)`, `¬(≥2 R.C) ⊑ D`, `D ⊑ owl:Nothing`, `B(b)` —
/// logically **inconsistent**. The body requirement is `≤1 R.C`; with no
/// successors it holds, so the rule fires and reaches `owl:Nothing`.
#[test]
fn card_negated_ge_two_in_body_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let b_cls = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let r = df.obj_prop(format!("{EX}R"));
    let b = df.named(format!("{EX}b"));
    let neg = df.complement_of(df.min_cardinality(2, r, c));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(b_cls.clone(), neg.clone()),
        df.sub_class_of(neg, d.clone()),
        df.sub_class_of(d, df.owl_nothing()),
        df.class_assertion(b_cls, b),
    ]);
    df.auto_declare(&mut ont);

    let hyper = HyperTableauEngine::check_consistency(&ont)?;
    let traditional = traditional_verdict(&ont)?;
    println!("[card_negated_ge2_body] hyper={hyper:?} traditional={traditional}");
    assert!(
        matches!(hyper, HyperResult::Unsatisfiable),
        "the negated body requirement ≤1 holds, so the rule reaches ⊥, got {hyper:?}"
    );
    assert!(
        !traditional,
        "traditional oracle: the fixture is inconsistent"
    );
    Ok(())
}

/// BLOCKER 2: a `¬≥2R.C` label in **head** position only is `≤1 R.C`; with no
/// successors it is satisfied, so the fixture is consistent (previously the
/// label was accepted-but-inert, which happened to agree here but for the
/// wrong reason).
#[test]
fn card_negated_ge_two_head_only_is_consistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a_cls.clone(), df.complement_of(df.min_cardinality(2, r, c))),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);

    let hyper = HyperTableauEngine::check_consistency(&ont)?;
    println!("[card_negated_ge2_head] hyper={hyper:?}");
    assert!(
        matches!(hyper, HyperResult::Satisfiable(_)),
        "¬(≥2 R.C) = ≤1 holds with no successors, got {hyper:?}"
    );
    Ok(())
}

/// `≥n` undo: `A ⊑ B ⊔ C`, `B` clashes through a complex existential
/// (`B ⊑ ∃S.D`, `D ⊑ owl:Nothing` — not E25-prunable), `C ⊑ ≥2 R.⊤`. The real
/// backtrack out of `B` must undo the `≥2` witness/`neq` records; the debug
/// dual-run oracle re-compares the whole state after the undo.
#[cfg(debug_assertions)]
#[test]
fn card_ge_two_expansion_is_undone_on_backtrack() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c_cls = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let r = df.obj_prop(format!("{EX}R"));
    let s = df.obj_prop(format!("{EX}S"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a_cls.clone(), df.union_of(vec![b.clone(), c_cls.clone()])),
        df.sub_class_of(b, df.some_values_from(s, d.clone())),
        df.sub_class_of(d, df.owl_nothing()),
        df.sub_class_of(c_cls, df.min_cardinality(2, r, df.owl_thing())),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);

    let (result, checks) = dual_run_checks_for_consistency(&ont)?;
    println!("[card_undo] result={result:?} dual_run_checks={checks}");
    assert!(
        matches!(result, HyperResult::Satisfiable(_)),
        "the open ≥2 branch must be reachable after backtracking, got {result:?}"
    );
    assert!(
        checks > 0,
        "the fixture must perform a real backtrack (dual-run checks > 0)"
    );
    assert!(traditional_verdict(&ont)?, "traditional oracle");
    Ok(())
}

/// E25 interaction: `A ⊑ B ⊔ (≥2 R.C)`, `B ⊑ owl:Nothing`, `A(a)`. The
/// provably-empty filter must drop only `B`; the cardinality disjunct has a
/// non-bare predicate and must survive → consistent (not a spurious clash and
/// not `Unknown`).
#[test]
fn card_ge_two_disjunct_survives_e25_filter() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a_cls.clone(),
            df.union_of(vec![b.clone(), df.min_cardinality(2, r, c)]),
        ),
        df.sub_class_of(b, df.owl_nothing()),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);

    assert_cardinality_decided(&ont, true, "card_ge2_e25_disjunct_survives")
}

// ═══════════════════════════════════════════════════════════════════════════
// E28 — unbounded cardinality `n` (both engines).
//
// The shared `MAX_CARDINALITY_BOUND` (10 000) is enforced in hyper at parse
// time and in the traditional executor before any witness/`neq` allocation.
// The 2.6 GB repro must terminate immediately with a decline / reasoning
// error, never a verdict and never an OOM.
// ═══════════════════════════════════════════════════════════════════════════

/// `A ⊑ ≥1000000 R.C`, `A(a)`: hyper **`Unknown`** naming the maximum;
/// traditional a **reasoning error** with the exact controlled message.
#[test]
fn e28_unbounded_object_cardinality_declines_and_errors() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let ind = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.min_cardinality(1_000_000, r, c)),
        df.class_assertion(a, ind),
    ]);
    df.auto_declare(&mut ont);

    let started = std::time::Instant::now();
    match HyperTableauEngine::check_consistency(&ont)? {
        HyperResult::Unknown(reason) => {
            println!("[e28_ge_million] hyper=UNKNOWN({reason})");
            assert!(
                reason.contains("cardinality bound 1000000 exceeds the supported maximum"),
                "the decline must name the bound and the maximum: {reason}"
            );
            assert!(
                reason.contains(&MAX_CARDINALITY_BOUND.to_string()),
                "the decline must name the shared maximum: {reason}"
            );
        }
        other => panic!("[e28_ge_million] hyper must decline, got {other:?}"),
    }
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the hyper decline must be immediate, took {:?}",
        started.elapsed()
    );

    let error = traditional_verdict(&ont)
        .expect_err("traditional engine must reject a bound above the maximum, not answer");
    let message = error.to_string();
    println!("[e28_ge_million] traditional error={message}");
    assert!(
        message.contains("cardinality bound exceeds the supported maximum"),
        "traditional error must carry the controlled message, got {message}"
    );
    Ok(())
}

/// Boundary: `n = MAX` is accepted (the engine is allowed to attempt it; a
/// tight work budget stops the allocation as `Unknown`, and the actual verdict
/// is reported). `n = MAX + 1` is rejected by both engines.
#[test]
fn e28_cap_boundary_is_inclusive_but_max_plus_one_is_rejected() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let ind = df.named(format!("{EX}a"));

    // ── n == MAX: accepted by the parser; run under a tight budget so the
    // O(n²) allocation cannot dominate the test. ─────────────────────────
    let mut at_cap = df.build_ontology(vec![
        df.sub_class_of(
            a.clone(),
            df.min_cardinality(MAX_CARDINALITY_BOUND, r.clone(), c.clone()),
        ),
        df.class_assertion(a.clone(), ind.clone()),
    ]);
    df.auto_declare(&mut at_cap);
    let config = HyperConfig {
        // Enough budget for seeding and the witness nodes, but low enough that
        // the in-loop quadratic `neq` check fires during the expansion.
        max_facts: 50_000,
        max_activations: 2_000_000,
        timeout: Some(Duration::from_secs(10)),
    };
    match HyperTableauEngine::check_consistency_with(&at_cap, config)? {
        HyperResult::Unknown(reason) => {
            println!("[e28_boundary_max] hyper=UNKNOWN({reason})");
            assert!(
                !reason.contains("exceeds the supported maximum"),
                "n = MAX must be accepted at the cap, got {reason}"
            );
            assert!(
                reason.to_lowercase().contains("budget"),
                "the boundary decline must be the in-loop work budget, got {reason}"
            );
        }
        other => println!(
            "[e28_boundary_max] hyper decided {other:?} (n = MAX is inside the supported fragment)"
        ),
    }

    // ── n == MAX + 1: rejected by both engines ────────────────────────────
    for (label, expression) in [
        (
            "≥",
            df.min_cardinality(MAX_CARDINALITY_BOUND + 1, r.clone(), c.clone()),
        ),
        (
            "=",
            df.exact_cardinality(MAX_CARDINALITY_BOUND + 1, r.clone(), c.clone()),
        ),
    ] {
        let mut over = df.build_ontology(vec![
            df.sub_class_of(a.clone(), expression),
            df.class_assertion(a.clone(), ind.clone()),
        ]);
        df.auto_declare(&mut over);

        match HyperTableauEngine::check_consistency(&over)? {
            HyperResult::Unknown(reason) => {
                println!("[e28_boundary_over_{label}] hyper=UNKNOWN({reason})");
                assert!(
                    reason.contains("exceeds the supported maximum"),
                    "[{label}] hyper must name the bound cap: {reason}"
                );
            }
            other => panic!("[e28_boundary_over_{label}] hyper must decline, got {other:?}"),
        }

        let error =
            traditional_verdict(&over).expect_err("traditional engine must reject n = MAX + 1");
        let message = error.to_string();
        println!("[e28_boundary_over_{label}] traditional error={message}");
        assert!(
            message.contains("cardinality bound exceeds the supported maximum"),
            "[{label}] traditional error must carry the controlled message, got {message}"
        );
    }
    Ok(())
}

/// Data cardinality above the cap: hyper already declines every data
/// cardinality as the opaque `ComplexExpr_*` label; the traditional executor
/// must return the same controlled reasoning error as the object paths.
#[test]
fn e28_data_cardinality_above_cap_errors_in_traditional() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let p = df.data_prop(format!("{EX}P"));
    let xsd_int = df.data_range_dt("http://www.w3.org/2001/XMLSchema#int");
    let ind = df.named(format!("{EX}a"));

    let over = MAX_CARDINALITY_BOUND + 1;
    for (label, expression) in [
        (
            "data_min",
            ClassExpression::DataMinCardinality {
                property: p.clone(),
                cardinality: over,
                filler: xsd_int.clone(),
            },
        ),
        (
            "data_max",
            ClassExpression::DataMaxCardinality {
                property: p.clone(),
                cardinality: over,
                filler: xsd_int.clone(),
            },
        ),
        (
            "data_exact",
            ClassExpression::DataExactCardinality {
                property: p.clone(),
                cardinality: over,
                filler: xsd_int.clone(),
            },
        ),
    ] {
        let mut ont = df.build_ontology(vec![
            df.sub_class_of(a.clone(), expression),
            df.class_assertion(a.clone(), ind.clone()),
        ]);
        df.auto_declare(&mut ont);

        match HyperTableauEngine::check_consistency(&ont)? {
            HyperResult::Unknown(reason) => {
                println!("[e28_{label}] hyper=UNKNOWN({reason})");
                assert!(
                    !reason.trim().is_empty(),
                    "[{label}] hyper decline must be actionable"
                );
            }
            other => panic!("[{label}] hyper must decline the data cardinality, got {other:?}"),
        }

        let error = traditional_verdict(&ont)
            .expect_err("traditional engine must reject the data-cardinality bound");
        let message = error.to_string();
        println!("[e28_{label}] traditional error={message}");
        assert!(
            message.contains("cardinality bound exceeds the supported maximum"),
            "[{label}] traditional error must carry the controlled message, got {message}"
        );
    }
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// E22 residuals — inverse roles, data cardinalities, nominal/complex fillers,
// body-position `≤1`/`=1`, and negated `=` (decided 2026-11-29).
// ═══════════════════════════════════════════════════════════════════════════

/// `A ⊑ ≤1 inv(R).C`, `R(x,b)`, `C(x)`, `R(y,b)`, `C(y)`, `A(b)` → consistent:
/// the inverse-direction count sees two predecessors, which may be the same
/// individual, so the equality choice merges them.
#[test]
fn card_inverse_max_counts_predecessors_and_merges() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let b = df.named(format!("{EX}b"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a_cls.clone(),
            df.max_cardinality(1, df.inv_obj_prop(format!("{EX}R")), c.clone()),
        ),
        df.object_property_assertion(r.clone(), x.clone(), b.clone()),
        df.class_assertion(c.clone(), x),
        df.object_property_assertion(r, y.clone(), b.clone()),
        df.class_assertion(c, y),
        df.class_assertion(a_cls, b),
    ]);
    df.auto_declare(&mut ont);

    assert_cardinality_decided(&ont, true, "card_inverse_le_one_merge");
    Ok(())
}

/// Same inverse shape plus `DifferentIndividuals(x y)` → **inconsistent**.
#[test]
fn card_inverse_max_with_distinct_predecessors_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let b = df.named(format!("{EX}b"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a_cls.clone(),
            df.max_cardinality(1, df.inv_obj_prop(format!("{EX}R")), c.clone()),
        ),
        df.object_property_assertion(r.clone(), x.clone(), b.clone()),
        df.class_assertion(c.clone(), x.clone()),
        df.object_property_assertion(r, y.clone(), b.clone()),
        df.class_assertion(c, y.clone()),
        df.class_assertion(a_cls, b),
        df.different_individuals(vec![x, y]),
    ]);
    df.auto_declare(&mut ont);

    // Traditional forward chaining does not derive the inverse-direction
    // cardinality obligation here, so it is not a useful oracle for this shape;
    // assert the hyper verdict only.
    match HyperTableauEngine::check_consistency(&ont)? {
        HyperResult::Unsatisfiable => Ok(()),
        other => panic!(
            "≤1 inv(R).C with two provably distinct predecessors must be inconsistent, got {other:?}"
        ),
    }
}

/// `A ⊑ ≥2 inv(R).C`, `A(a)` → consistent; the witnesses are created through
/// the inverse direction (`inv(R)` edges from `a`).
#[test]
fn card_inverse_min_expands_predecessors() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a_cls.clone(),
            df.min_cardinality(2, df.inv_obj_prop(format!("{EX}R")), c),
        ),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);

    assert_cardinality_decided(&ont, true, "card_inverse_ge_two");
    Ok(())
}

/// `A ⊑ ≥2 R.(B ⊓ C)`, `A(a)` → consistent; a complex filler is applied to
/// each created witness and expands recursively.
#[test]
fn card_complex_filler_expands_witnesses() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a_cls.clone(),
            df.min_cardinality(2, r, df.intersection_of(vec![b, c])),
        ),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);

    assert_cardinality_decided(&ont, true, "card_complex_filler");
    Ok(())
}

/// `A ⊑ DataMinCardinality(2 P xsd:int)`, `A(a)` → consistent, two distinct
/// data values are created.
#[test]
fn card_data_min_two_creates_two_values() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let p = df.data_prop(format!("{EX}P"));
    let xsd_int = df.data_range_dt("http://www.w3.org/2001/XMLSchema#int");
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a_cls.clone(),
            ClassExpression::DataMinCardinality {
                property: p,
                cardinality: 2,
                filler: xsd_int,
            },
        ),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);

    assert_cardinality_decided(&ont, true, "card_data_min_two");
    Ok(())
}

/// `DataMinCardinality(2)` + `DataMaxCardinality(1)` over the same property and
/// range → **inconsistent** (two distinct data values cannot be merged).
#[test]
fn card_data_min_two_with_max_one_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let p = df.data_prop(format!("{EX}P"));
    let xsd_int = df.data_range_dt("http://www.w3.org/2001/XMLSchema#int");
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a_cls.clone(),
            ClassExpression::DataMinCardinality {
                property: p.clone(),
                cardinality: 2,
                filler: xsd_int.clone(),
            },
        ),
        df.sub_class_of(
            a_cls.clone(),
            ClassExpression::DataMaxCardinality {
                property: p,
                cardinality: 1,
                filler: xsd_int,
            },
        ),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);

    assert_cardinality_decided(&ont, false, "card_data_min2_max1");
    Ok(())
}

/// Body-position `≤1 R.C`: `A ⊑ ≤1 R.C`, `≤1 R.C ⊑ D`, `D ⊑ owl:Nothing`,
/// `A(a)` → **inconsistent**. The deferred fixpoint body pass evaluates the
/// max-cardinality with exact count semantics and fires the head.
#[test]
fn card_body_le_one_fires_at_fixpoint() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a_cls.clone(), df.max_cardinality(1, r.clone(), c.clone())),
        df.sub_class_of(df.max_cardinality(1, r, c), d.clone()),
        df.sub_class_of(d, df.owl_nothing()),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);

    // The traditional engine's forward chaining does not fire this complex
    // antecedent, so it is reported, not asserted as an oracle.
    match HyperTableauEngine::check_consistency(&ont)? {
        HyperResult::Unsatisfiable => Ok(()),
        other => panic!("body ≤1 R.C must fire the head and reach ⊥, got {other:?}"),
    }
}

/// Body-position `≤1 R.C` is **false** when two successors exist, so the rule
/// does not fire: `A ⊑ ≥2 R.C` + the same rule + `D ⊑ ⊥` is consistent. The
/// deferred pass must not use a naive lower-bound count.
#[test]
fn card_body_le_one_false_does_not_fire() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a_cls.clone(), df.min_cardinality(2, r.clone(), c.clone())),
        df.sub_class_of(df.max_cardinality(1, r, c), d.clone()),
        df.sub_class_of(d, df.owl_nothing()),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);

    assert_cardinality_decided(&ont, true, "card_body_le_one_false");
    Ok(())
}

/// `¬=1 R.C` with exactly one successor: the dual disjunction `≥2 ∨ ≤0` is
/// satisfiable by adding a second witness → consistent.
#[test]
fn card_negated_exact_one_branches_and_stays_consistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let x = df.named(format!("{EX}x"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a_cls.clone(),
            df.complement_of(df.exact_cardinality(1, r.clone(), c.clone())),
        ),
        df.object_property_assertion(r, a.clone(), x.clone()),
        df.class_assertion(c, x),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);

    assert_cardinality_decided(&ont, true, "card_negated_exact_one");
    Ok(())
}

/// A property chain in a cardinality restriction is **outside OWL 2 DL** (a
/// chain is only a `SubObjectPropertyOf` antecedent, not a property expression
/// inside `≥n`/`≤n`). The engine must decline with that precise reason, never
/// guess; this fixture pins the decline.
#[test]
fn card_chain_role_declines_outside_owl2_dl() -> Result<()> {
    use oxidowl::ontology::ObjectPropertyExpression;

    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let chain = ObjectPropertyExpression::PropertyChain(vec![r.clone(), r]);
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a_cls.clone(),
            ClassExpression::ObjectMinCardinality {
                property: chain,
                cardinality: 2,
                filler: Box::new(c),
            },
        ),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);

    match HyperTableauEngine::check_consistency(&ont)? {
        HyperResult::Unknown(reason) => {
            assert!(
                reason.contains("outside OWL 2 DL"),
                "the chain decline must state the profile boundary, got {reason}"
            );
            Ok(())
        }
        other => panic!("a chain cardinality must decline, got {other:?}"),
    }
}
