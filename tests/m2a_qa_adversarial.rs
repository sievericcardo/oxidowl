//! M2a adversarial suite (shipped) — disjunction / backtracking edge cases
//! that the main `hypertableau_m2a_tests.rs` corpus does **not** cover.
//!
//! Every case asserts THREE things:
//! 1. the hyper engine verdict (`HyperTableauEngine::check_consistency`),
//! 2. the traditional engine verdict (`Reasoner::is_consistent`),
//! 3. that the two **agree** with the logical expectation,
//!
//! with the soundness-first contract split by fragment: fixtures the engine
//! decides (n-ary unions, binary unions, ground union assertions,
//! `DisjointUnion`, nested backtracking) must not answer `Unknown`; fixtures
//! using an unimplemented construct (the `≤n`/`≥n` cardinality pseudo-atoms,
//! ungrounded free-variable disjunction, and a union only reachable on an
//! anonymous existential witness) must answer `Unknown(reason)` so the factory
//! falls back to the traditional engine, which still has to produce the
//! logically correct verdict where it can.
mod helpers;

use std::time::Instant;

use helpers::df::DF;
#[cfg(debug_assertions)]
use oxidowl::core::tableau::hyper::test_support::dual_run_checks_for_consistency;
use oxidowl::{
    OWLReasonerConfiguration, ReasonerFactory, Result, TableauReasonerFactory,
    config::ReasonerConfig,
    core::{
        reasoner::Reasoner,
        tableau::hyper::{HyperResult, HyperTableauEngine},
    },
    dl_clauses::DLClauseGenerator,
    ontology::Ontology,
};

const EX: &str = "http://ex.org/";

#[derive(Debug, Clone, PartialEq, Eq)]
enum Verdict {
    Consistent,
    Inconsistent,
    Unknown(String),
}

impl Verdict {
    fn label(&self) -> String {
        match self {
            Verdict::Consistent => "consistent".to_string(),
            Verdict::Inconsistent => "inconsistent".to_string(),
            Verdict::Unknown(reason) => format!("UNKNOWN({reason})"),
        }
    }
}

fn hyper_verdict(ont: &Ontology) -> Result<Verdict> {
    Ok(match HyperTableauEngine::check_consistency(ont)? {
        HyperResult::Satisfiable(_) => Verdict::Consistent,
        HyperResult::Unsatisfiable => Verdict::Inconsistent,
        HyperResult::Unknown(reason) => Verdict::Unknown(reason),
    })
}

fn traditional_verdict(ont: &Ontology) -> Result<bool> {
    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    reasoner.load_ontology(ont.clone())?;
    reasoner.is_consistent()
}

/// Strict dual parity + the no-`Unknown` rule. Prints one report line per
/// case so `--nocapture` output is auditable evidence.
fn assert_parity(ont: &Ontology, expected: bool, label: &str) -> Result<()> {
    let hyper = hyper_verdict(ont)?;
    let traditional = traditional_verdict(ont)?;
    let expected_v = if expected {
        Verdict::Consistent
    } else {
        Verdict::Inconsistent
    };
    let agree =
        !matches!(hyper, Verdict::Unknown(_)) && hyper == expected_v && traditional == expected;
    println!(
        "[{label}] hyper={} traditional={} expected={} agree={} unknown={}",
        hyper.label(),
        traditional,
        if expected {
            "consistent"
        } else {
            "inconsistent"
        },
        agree,
        matches!(hyper, Verdict::Unknown(_)),
    );
    if let Verdict::Unknown(reason) = &hyper {
        panic!("[{label}] hyper engine returned Unknown (QA failure): {reason}");
    }
    assert_eq!(hyper, expected_v, "[{label}] hyper verdict");
    assert_eq!(traditional, expected, "[{label}] traditional verdict");
    Ok(())
}

/// Soundness-first contract for fixtures outside the implemented fragment (a
/// `≤n`/`≥n` cardinality pseudo-atom, an ungrounded free-variable disjunction,
/// or a union that lives only on an anonymous existential witness): the hyper
/// engine must **decline** with a non-empty, actionable `Unknown` reason, and
/// the traditional (factory fallback) engine must still produce the logically
/// correct verdict where it decides the shape.
///
/// Consequence until the corresponding milestone lands: the soundness-first
/// fallback is the contract.
fn assert_unknown_contract(ont: &Ontology, expected: bool, label: &str) -> Result<()> {
    let hyper = hyper_verdict(ont)?;
    let traditional = traditional_verdict(ont)?;
    println!(
        "[{label}] hyper={} traditional={} expected={} contract=Unknown",
        hyper.label(),
        traditional,
        if expected {
            "consistent"
        } else {
            "inconsistent"
        },
    );
    match &hyper {
        Verdict::Unknown(reason) => assert!(
            !reason.trim().is_empty(),
            "[{label}] Unknown reason must be non-empty and actionable"
        ),
        other => panic!(
            "[{label}] expected Unknown (construct outside the implemented fragment), got {}",
            other.label()
        ),
    }
    assert_eq!(traditional, expected, "[{label}] traditional verdict");
    Ok(())
}

/// Report (never panic): how many disjunctive vs deterministic clauses the
/// fixture actually reaches the M2a code path with. A `0` here means the
/// union never became a disjunctive clause at all — a QA finding in itself.
fn report_disjunction(ont: &Ontology, label: &str) -> Result<()> {
    let mut generator = DLClauseGenerator::new();
    let clauses = generator.generate_clauses(ont)?;
    println!(
        "[{label}] clauses: disjunctive={} deterministic={} disjuncts_total={}",
        clauses.disjunctive_clauses.len(),
        clauses.deterministic_clauses.len(),
        clauses
            .disjunctive_clauses
            .iter()
            .map(|c| c.head.len())
            .sum::<usize>(),
    );
    Ok(())
}

// ── Fixtures ────────────────────────────────────────────────────────────────

/// `A ⊑ B1 ⊔ B2`, `B1 ⊑ C1 ⊔ C2`, `C1 ⊑ ⊥`, `C2 ⊑ ⊥`, `A(i)`.
/// With `clash_b2` also `B2 ⊑ ⊥`.
fn fixture_nested_backtracking(clash_b2: bool) -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b1 = df.class_ce(format!("{EX}B1"));
    let b2 = df.class_ce(format!("{EX}B2"));
    let c1 = df.class_ce(format!("{EX}C1"));
    let c2 = df.class_ce(format!("{EX}C2"));
    let i = df.named(format!("{EX}i"));
    let mut axioms = vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b1.clone(), b2.clone()])),
        df.sub_class_of(b1, df.union_of(vec![c1.clone(), c2.clone()])),
        df.sub_class_of(c1, df.owl_nothing()),
        df.sub_class_of(c2, df.owl_nothing()),
    ];
    if clash_b2 {
        axioms.push(df.sub_class_of(b2, df.owl_nothing()));
    }
    axioms.push(df.class_assertion(a, i));
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    ont
}

/// `A ⊑ B0 ⊔ … ⊔ B9`, `A(i)`; every `Bn ⊑ ⊥` except `open_branch`.
fn fixture_ten_way(open_branch: Option<usize>) -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let branches: Vec<_> = (0..10).map(|n| df.class_ce(format!("{EX}B{n}"))).collect();
    let i = df.named(format!("{EX}i"));
    let mut axioms = vec![
        df.sub_class_of(a.clone(), df.union_of(branches.clone())),
        df.class_assertion(a, i),
    ];
    for (n, branch) in branches.iter().enumerate() {
        if Some(n) != open_branch {
            axioms.push(df.sub_class_of(branch.clone(), df.owl_nothing()));
        }
    }
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    ont
}

/// `DisjointUnion(C, C1, C2)` + `C1(a)` + `C2(a)`.
fn fixture_disjoint_union() -> Ontology {
    let df = DF::new();
    let c = df.class_ce(format!("{EX}C"));
    let c1 = df.class_ce(format!("{EX}C1"));
    let c2 = df.class_ce(format!("{EX}C2"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.disjoint_union(c, vec![c1.clone(), c2.clone()]),
        df.class_assertion(c1, a.clone()),
        df.class_assertion(c2, a),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// `A ⊑ B1 ⊔ B2`, `A ⊑ ≤1 R.⊤`, `R(a,x)`, `R(a,y)`, `DifferentIndividuals(x y)`,
/// `A(a)`, `B1`/`B2` open.
fn fixture_disjunction_plus_max_cardinality() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b1 = df.class_ce(format!("{EX}B1"));
    let b2 = df.class_ce(format!("{EX}B2"));
    let r = df.obj_prop(format!("{EX}R"));
    let ind_a = df.named(format!("{EX}a"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b1, b2])),
        df.sub_class_of(a.clone(), df.max_cardinality(1, r.clone(), df.owl_thing())),
        df.object_property_assertion(r.clone(), ind_a.clone(), x.clone()),
        df.object_property_assertion(r, ind_a.clone(), y.clone()),
        df.different_individuals(vec![x, y]),
        df.class_assertion(a, ind_a),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// `A ⊑ B ⊔ C`, `B ⊑ A`, `C ⊑ A`, `A(i)` — cyclic disjunctive TBox, open.
fn fixture_cyclic_disjunctive() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b.clone(), c.clone()])),
        df.sub_class_of(b, a.clone()),
        df.sub_class_of(c, a.clone()),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// E20 soundness fixture: `A ⊑ B`, `B ⊑ owl:Nothing`, `A(i)`.
fn fixture_e20_chain() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), b.clone()),
        df.sub_class_of(b, df.owl_nothing()),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ont);
    ont
}

fn all_fixtures() -> Vec<(&'static str, Ontology, bool)> {
    vec![
        (
            "case1_nested_backtracking_clash",
            fixture_nested_backtracking(true),
            false,
        ),
        (
            "case2_outer_alternative_opens",
            fixture_nested_backtracking(false),
            true,
        ),
        ("case3_ten_way_all_clash", fixture_ten_way(None), false),
        ("case4_ten_way_one_open", fixture_ten_way(Some(9)), true),
        ("case5_disjoint_union", fixture_disjoint_union(), false),
        (
            "case6_disjunction_plus_max_cardinality",
            fixture_disjunction_plus_max_cardinality(),
            false,
        ),
        (
            "case7_cyclic_disjunctive_open",
            fixture_cyclic_disjunctive(),
            true,
        ),
    ]
}

// ── Cases ───────────────────────────────────────────────────────────────────

/// Case 1 (critical, not covered by the shipped corpus): nested **binary**
/// unions. Real top-level union splitting must exhaust the inner choice point
/// (`B1` → `C1`/`C2`, both ⊥) and then the outer one (`B2` ⊑ ⊥), so the hyper
/// engine decides **inconsistent**; the traditional engine agrees.
#[test]
fn nested_backtracking_inner_exhaustion_then_outer_clash() -> Result<()> {
    let ont = fixture_nested_backtracking(true);
    report_disjunction(&ont, "case1")?;
    assert_parity(&ont, false, "case1_nested_backtracking_clash")
}

/// Case 2: same shape, but the outer second alternative (`B2`) is open. The
/// hyper engine must backtrack out of the inner exhaustion and answer
/// **consistent**; the traditional engine agrees.
#[test]
fn outer_second_alternative_succeeds_after_inner_exhaustion() -> Result<()> {
    let ont = fixture_nested_backtracking(false);
    report_disjunction(&ont, "case2")?;
    assert_parity(&ont, true, "case2_outer_alternative_opens")
}

/// Case 3: 10-way disjunction, every branch clashes — guards alternative-count
/// bugs and enumeration limits.
#[test]
fn ten_way_disjunction_all_branches_clash() -> Result<()> {
    let ont = fixture_ten_way(None);
    report_disjunction(&ont, "case3")?;
    assert_parity(&ont, false, "case3_ten_way_all_clash")
}

/// Case 4: 10-way disjunction, only `B9` open.
#[test]
fn ten_way_disjunction_one_branch_open() -> Result<()> {
    let ont = fixture_ten_way(Some(9));
    report_disjunction(&ont, "case4")?;
    assert_parity(&ont, true, "case4_ten_way_one_open")
}

/// Case 5: `DisjointUnion` with an individual asserted into two operands.
#[test]
fn disjoint_union_membership_clash_is_inconsistent() -> Result<()> {
    let ont = fixture_disjoint_union();
    report_disjunction(&ont, "case5")?;
    assert_parity(&ont, false, "case5_disjoint_union")
}

/// Case 6: disjunction combined with a `≤1` cardinality restriction and two
/// distinct role successors. Both constructs are outside the implemented
/// fragment, so the hyper engine must return `Unknown`; the traditional
/// fallback reports the logically correct verdict (inconsistent).
#[test]
fn disjunction_combined_with_max_cardinality_restriction() -> Result<()> {
    let ont = fixture_disjunction_plus_max_cardinality();
    report_disjunction(&ont, "case6")?;
    // Cardinality expansion is deliberately unimplemented (E22); the
    // soundness-first fallback is the contract.
    assert_unknown_contract(&ont, false, "case6_disjunction_plus_max_cardinality")
}

/// Case 7 (requirement 9): cyclic disjunctive TBox with an open branch. Union
/// splitting must be idempotent per `(node, predicate)` and terminate
/// **consistent** on the open branch.
#[test]
fn cyclic_disjunctive_tbox_with_open_branch_terminates() -> Result<()> {
    let ont = fixture_cyclic_disjunctive();
    report_disjunction(&ont, "case7")?;
    assert_parity(&ont, true, "case7_cyclic_disjunctive_open")
}

/// Fixtures whose TBox uses a construct the hyper engine deliberately declines
/// (`≤n`/`≥n` cardinality): the contract is `Unknown` until cardinality
/// expansion is implemented.
fn outside_implemented_fragment(label: &str) -> bool {
    matches!(label, "case6_disjunction_plus_max_cardinality")
}

/// Case 8: fragment split — fixtures the engine decides must never produce
/// `Unknown` (a QA failure, reason reported), while fixtures outside the
/// implemented fragment must produce a non-empty `Unknown` reason rather than
/// an unsound verdict.
#[test]
fn no_unknown_on_supported_fixtures_and_unknown_off_fragment() -> Result<()> {
    for (label, ont, _) in all_fixtures() {
        let verdict = hyper_verdict(&ont)?;
        println!("[{label}] fragment probe -> {}", verdict.label());
        let off_fragment = outside_implemented_fragment(label);
        match (&verdict, off_fragment) {
            (Verdict::Unknown(reason), true) => assert!(
                !reason.trim().is_empty(),
                "[{label}] Unknown reason must be a non-empty actionable message"
            ),
            (Verdict::Unknown(reason), false) => {
                panic!("[{label}] hyper engine returned Unknown (QA failure): {reason}");
            }
            (_, true) => panic!(
                "[{label}] construct is outside the implemented fragment; expected Unknown, got {}",
                verdict.label()
            ),
            (_, false) => {}
        }
    }
    Ok(())
}

/// Performance sanity (informational, never fails on timing): per-fixture
/// hyper-engine wall-clock in debug, so a 10-branch / 1-individual fixture
/// slower than ~100 ms shows up in the report.
#[test]
fn perf_report_per_fixture_hyper_timing() -> Result<()> {
    for (label, ont, _) in all_fixtures() {
        let start = Instant::now();
        let verdict = hyper_verdict(&ont)?;
        let elapsed = start.elapsed();
        println!(
            "[{label}] hyper={} in {:.3} ms",
            verdict.label(),
            elapsed.as_secs_f64() * 1000.0
        );
    }
    Ok(())
}

// ── Attribution probes ─────────────────────────────────────────────────────

/// Requirement 3 (E21 binary case): `A ⊑ B ⊔ C`, `B ⊑ ⊥`, `C ⊑ ⊥`, `A(i)`.
/// Real top-level union branching decides **inconsistent**; traditional agrees.
#[test]
fn binary_union_both_branches_bottom_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b.clone(), c.clone()])),
        df.sub_class_of(b, df.owl_nothing()),
        df.sub_class_of(c, df.owl_nothing()),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ont);
    report_disjunction(&ont, "probe_binary_union")?;
    assert_parity(&ont, false, "probe_binary_union_both_branches_bottom")
}

/// Requirement 4: `A ⊑ B ⊔ C`, `B ⊑ ⊥`, `A(i)` — only one branch is bottom,
/// so the engine must find the open `C` branch and answer **consistent**.
#[test]
fn binary_union_one_branch_bottom_is_consistent() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b.clone(), c.clone()])),
        df.sub_class_of(b, df.owl_nothing()),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ont);
    report_disjunction(&ont, "probe_binary_union_one_bottom")?;
    assert_parity(&ont, true, "probe_binary_union_one_branch_bottom")
}

/// Same shape as case 1 but with **3-way** unions, so the fixture really
/// reaches the M2a disjunctive/backtracking path (and stays in the implemented
/// fragment — no `Unknown`). Exhausts the inner choice
/// point (`B1` → `C1/C2/C3`, all clash) and then backtracks to `B2`/`B3`.
/// With `outer_open`, `B3` stays open (must end `consistent`).
fn fixture_nested_backtracking_3way(outer_open: bool) -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b1 = df.class_ce(format!("{EX}B1"));
    let b2 = df.class_ce(format!("{EX}B2"));
    let b3 = df.class_ce(format!("{EX}B3"));
    let cs: Vec<_> = (1..=3).map(|n| df.class_ce(format!("{EX}C{n}"))).collect();
    let i = df.named(format!("{EX}i"));
    let mut axioms = vec![
        df.sub_class_of(
            a.clone(),
            df.union_of(vec![b1.clone(), b2.clone(), b3.clone()]),
        ),
        df.sub_class_of(b1, df.union_of(cs.clone())),
        df.sub_class_of(b2, df.owl_nothing()),
    ];
    if !outer_open {
        axioms.push(df.sub_class_of(b3, df.owl_nothing()));
    }
    for c in &cs {
        axioms.push(df.sub_class_of(c.clone(), df.owl_nothing()));
    }
    axioms.push(df.class_assertion(a, i));
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    ont
}

/// Nested backtracking through the real disjunctive path (3-way unions):
/// inner choice point exhausts, then the outer one must be revisited and clash.
#[test]
fn nested_backtracking_three_way_inner_then_outer_clash() -> Result<()> {
    let ont = fixture_nested_backtracking_3way(false);
    report_disjunction(&ont, "probe_nested_3way_clash")?;
    assert_parity(&ont, false, "probe_nested_3way_inner_then_outer_clash")
}

/// Nested backtracking, outer third alternative open: after the inner choice
/// point exhausts and `B2` clashes, `B3` must be reachable and open.
#[test]
fn nested_backtracking_three_way_outer_open() -> Result<()> {
    let ont = fixture_nested_backtracking_3way(true);
    report_disjunction(&ont, "probe_nested_3way_open")?;
    assert_parity(&ont, true, "probe_nested_3way_outer_open")
}

/// Cardinality only (no disjunction): `A ⊑ ≤1 R.⊤`, `R(a,x)`, `R(a,y)`,
/// `DifferentIndividuals(x y)`, `A(a)` → logically inconsistent. Cardinality
/// expansion is deliberately unimplemented (E22), so the hyper engine must
/// return `Unknown`; the traditional fallback reports inconsistent. Isolates
/// case 6.
#[test]
fn max_cardinality_two_distinct_successors_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let r = df.obj_prop(format!("{EX}R"));
    let ind_a = df.named(format!("{EX}a"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.max_cardinality(1, r.clone(), df.owl_thing())),
        df.object_property_assertion(r.clone(), ind_a.clone(), x.clone()),
        df.object_property_assertion(r, ind_a.clone(), y.clone()),
        df.different_individuals(vec![x, y]),
        df.class_assertion(a, ind_a),
    ]);
    df.auto_declare(&mut ont);
    report_disjunction(&ont, "probe_cardinality_only")?;
    // Cardinality expansion is deliberately unimplemented (E22).
    assert_unknown_contract(&ont, false, "probe_cardinality_only_max1")
}

/// E20 soundness spot-check through the public `Reasoner` surface for
/// `A ⊑ B`, `B ⊑ owl:Nothing`, `A(i)` (inconsistent).
///
/// Asserts `is_consistent() == false` and merely *reports* what
/// `is_instance_of(i, owl:Nothing)` and `get_types(i)` answer — a gated
/// answer (`Err`) or a vacuous one is acceptable, an ungated type list for an
/// individual of an inconsistent ontology is flagged in the report line.
#[test]
fn e20_soundness_spot_check_through_public_surface() -> Result<()> {
    let df = DF::new();
    let i = df.named(format!("{EX}i"));
    let nothing = df.owl_nothing();
    let ont = fixture_e20_chain();

    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    reasoner.load_ontology(ont.clone())?;
    let consistent = reasoner.is_consistent()?;
    let instance_of_nothing = reasoner.is_instance_of(&i, &nothing);
    let types_direct = reasoner.get_types(&i, true);
    let types_all = reasoner.get_types(&i, false);

    let hyper = hyper_verdict(&ont)?;
    println!(
        "[e20] hyper={} is_consistent={consistent} is_instance_of(i, owl:Nothing)={instance_of_nothing:?} \
         get_types(i, direct=true)={types_direct:?} get_types(i, direct=false)={types_all:?}",
        hyper.label()
    );

    assert!(
        !consistent,
        "E20 fixture A ⊑ B ⊑ owl:Nothing with A(i) must be inconsistent"
    );
    Ok(())
}

// ══ Independent re-verification wave (QA re-verification) ══════════════════
//
// Blocker reproductions (B1/B1b/B2/B2b/B2c) and fresh adversarial probes the
// original fix wave did not write. Each fixture documents its *logical*
// verdict; assertions are decided per fixture: a decided fixture must agree
// with the logical verdict (and with the traditional engine), a declined
// fixture must return `Unknown` with a non-empty reason.

/// B1 / B1b: `A(i)`, `A ⊑ C ⊔ D ⊔ owl:Nothing`, `C ⊑ owl:Nothing`,
/// `D ⊑ owl:Nothing`. 3-operand union in superclass position (guarded by
/// `A(X1)`), so the engine must actually branch: `C` fails, `D` fails, then
/// the `owl:Nothing` disjunct itself must clash — the clash must not be lost
/// after two failing branches. Logically **inconsistent**.
fn fixture_b1_bottom_disjunct_after_two_failures() -> Ontology {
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
    ont
}

/// B1b variant A: 4 disjuncts where **only the 4th clashes**
/// (`A ⊑ C ⊔ D ⊔ E ⊔ F`, `F ⊑ owl:Nothing`, `C`/`D`/`E` open). Choosing the
/// first open disjunct must give **consistent** — the clashing 4th disjunct
/// must not poison the whole choice point (no over-declaration).
fn fixture_four_disjuncts_only_fourth_clashes() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let branches: Vec<_> = (1..=4).map(|n| df.class_ce(format!("{EX}B{n}"))).collect();
    let i = df.named(format!("{EX}i"));
    let axioms = vec![
        df.sub_class_of(a.clone(), df.union_of(branches.clone())),
        df.class_assertion(a, i),
        df.sub_class_of(branches[3].clone(), df.owl_nothing()),
    ];
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    ont
}

/// B1b variant B: 4 disjuncts where the first three fail through
/// `⊑ owl:Nothing` chains and the **4th disjunct is `owl:Nothing` itself**
/// (`A ⊑ C ⊔ D ⊔ E ⊔ owl:Nothing`, `C`/`D`/`E` ⊑ owl:Nothing). After three
/// failing branches the direct bottom disjunct must still clash →
/// **inconsistent**.
fn fixture_four_disjuncts_fourth_is_direct_bottom() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let e = df.class_ce(format!("{EX}E"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a.clone(),
            df.union_of(vec![c.clone(), d.clone(), e.clone(), df.owl_nothing()]),
        ),
        df.sub_class_of(c, df.owl_nothing()),
        df.sub_class_of(d, df.owl_nothing()),
        df.sub_class_of(e, df.owl_nothing()),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// B2: `(B ⊔ C ⊔ D) ⊑ E`, `B(a)`, `¬E(a)` — logically inconsistent
/// (`B(a)` forces `E(a)`, contradicting `¬E(a)`). E23 compiles the all-named
/// union subclass to the per-disjunct forward clauses `B ⊑ E`, `C ⊑ E`,
/// `D ⊑ E`, which both engines decide.
fn fixture_b2_subclass_union_head() -> Ontology {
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
    ont
}

/// B2b: `A ≡ B ⊔ C ⊔ D`, `B(a)`, `¬A(a)` — logically inconsistent
/// (`B(a)` → union → `A(a)`, contradicting `¬A(a)`); E23 emits per-disjunct
/// `B ⊑ A`, `C ⊑ A`, `D ⊑ A` plus the guarded reverse direction.
fn fixture_b2b_equivalence_union_head() -> Ontology {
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
    ont
}

/// B2c-1: `DisjointUnion(C C1 C2)` + `C1(a)` + `C2(a)` → logically
/// **inconsistent**; must be decided (not declined).
fn fixture_disjoint_union_clash() -> Ontology {
    fixture_disjoint_union()
}

/// B2c-2: `DisjointUnion(C C1 C2)` + `C1(a)` only → logically
/// **satisfiable**; must be decided (not declined).
fn fixture_disjoint_union_single_operand() -> Ontology {
    let df = DF::new();
    let c = df.class_ce(format!("{EX}C"));
    let c1 = df.class_ce(format!("{EX}C1"));
    let c2 = df.class_ce(format!("{EX}C2"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.disjoint_union(c, vec![c1.clone(), c2]),
        df.class_assertion(c1, a),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// B2c-3: 3-operand **guarded superclass union** with every branch at bottom
/// (`A ⊑ B ⊔ C ⊔ D`, `B`/`C`/`D` ⊑ owl:Nothing, `A(i)`) → logically
/// **inconsistent**; the guarded disjunctive clause must be decided.
fn fixture_guarded_superclass_union_all_bottom() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let branches: Vec<_> = (1..=3).map(|n| df.class_ce(format!("{EX}B{n}"))).collect();
    let i = df.named(format!("{EX}i"));
    let mut axioms = vec![
        df.sub_class_of(a.clone(), df.union_of(branches.clone())),
        df.class_assertion(a, i),
    ];
    for b in &branches {
        axioms.push(df.sub_class_of(b.clone(), df.owl_nothing()));
    }
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    ont
}

/// Probe 1 (literal): `A ⊑ B1 ⊔ B2`, `B1 ⊑ owl:Nothing ⊔ C`,
/// `C ⊑ owl:Nothing`, `A(i)`. `B2` stays open, so the fixture is logically
/// **consistent** (choose `B2` after the inner `B1` branch exhausts). Both
/// binary unions now split for real → hyper must decide consistent; traditional
/// agrees.
fn fixture_probe1_nested_inner_nothing_literal() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b1 = df.class_ce(format!("{EX}B1"));
    let b2 = df.class_ce(format!("{EX}B2"));
    let c = df.class_ce(format!("{EX}C"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b1.clone(), b2])),
        df.sub_class_of(b1, df.union_of(vec![df.owl_nothing(), c.clone()])),
        df.sub_class_of(c, df.owl_nothing()),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// Probe 1 (literal + `B2 ⊑ owl:Nothing`, the missing axiom needed for the
/// spec's "inconsistent" expectation): now every outer branch fails too →
/// logically **inconsistent**; both binary unions split for real.
fn fixture_probe1_nested_inner_nothing_all_bottom() -> Ontology {
    let mut ont = fixture_probe1_nested_inner_nothing_literal();
    let df = DF::new();
    let b2 = df.class_ce(format!("{EX}B2"));
    ont.add_axiom(df.sub_class_of(b2, df.owl_nothing()));
    ont
}

/// Probe 1 (decides): 3-operand unions throughout, so the fixture reaches the
/// real backtracking path. The inner choice point on `B1` has `owl:Nothing`
/// as one alternative; after it (and `C`/`D`) fails, the outer `B2`/`B3`
/// alternatives also clash → logically **inconsistent**, decided by the
/// engine itself.
fn fixture_probe1_nested_inner_nothing_three_way() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b1 = df.class_ce(format!("{EX}B1"));
    let b2 = df.class_ce(format!("{EX}B2"));
    let b3 = df.class_ce(format!("{EX}B3"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let i = df.named(format!("{EX}i"));
    let axioms = vec![
        df.sub_class_of(
            a.clone(),
            df.union_of(vec![b1.clone(), b2.clone(), b3.clone()]),
        ),
        df.sub_class_of(
            b1,
            df.union_of(vec![df.owl_nothing(), c.clone(), d.clone()]),
        ),
        df.sub_class_of(c, df.owl_nothing()),
        df.sub_class_of(d, df.owl_nothing()),
        df.sub_class_of(b2, df.owl_nothing()),
        df.sub_class_of(b3, df.owl_nothing()),
        df.class_assertion(a, i),
    ];
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    ont
}

/// Probe 2 (literal spec): `A ⊑ B1 ⊔ B2`, `A ⊑ D1 ⊔ D2`,
/// `B2 ⊑ ⊥`, `D2 ⊑ ⊥`, `B1 ⊑ ⊥`, `D1` open, `A(i)`. Note the spec's axiom
/// list makes **both** `B1` and `B2` bottom, so the first clause has no open
/// branch → logically **inconsistent** (the spec's stated "consistent"
/// expectation contradicts its own axiom list; the parenthetical "choose B2"
/// also contradicts `B2 ⊑ ⊥`). Both binary unions split for real.
fn fixture_probe2_two_clauses_literal() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b1 = df.class_ce(format!("{EX}B1"));
    let b2 = df.class_ce(format!("{EX}B2"));
    let d1 = df.class_ce(format!("{EX}D1"));
    let d2 = df.class_ce(format!("{EX}D2"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b1.clone(), b2.clone()])),
        df.sub_class_of(a.clone(), df.union_of(vec![d1.clone(), d2.clone()])),
        df.sub_class_of(b1, df.owl_nothing()),
        df.sub_class_of(b2, df.owl_nothing()),
        df.sub_class_of(d2, df.owl_nothing()),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// Probe 2 (decides): the coherent form of the spec — two independent
/// disjunctive clauses on the same individual, each needing one round of
/// backtracking before an open branch (`B1`/`D1` clash, `B2`/`D2` open),
/// 3-operand unions so the engine actually branches → logically
/// **consistent**.
fn fixture_probe2_two_clauses_three_way() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b: Vec<_> = (1..=3).map(|n| df.class_ce(format!("{EX}B{n}"))).collect();
    let d: Vec<_> = (1..=3).map(|n| df.class_ce(format!("{EX}D{n}"))).collect();
    let i = df.named(format!("{EX}i"));
    let axioms = vec![
        df.sub_class_of(a.clone(), df.union_of(b.clone())),
        df.sub_class_of(a.clone(), df.union_of(d.clone())),
        df.class_assertion(a, i),
        df.sub_class_of(b[0].clone(), df.owl_nothing()),
        df.sub_class_of(d[0].clone(), df.owl_nothing()),
        df.sub_class_of(b[2].clone(), df.owl_nothing()),
        df.sub_class_of(d[2].clone(), df.owl_nothing()),
    ];
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    ont
}

/// Probe 3 (wide + deep): `A ⊑ X ⊔ Y ⊔ Z`; `X`, `Y`, `Z` each open a nested
/// 3-way union. Every branch except `Z3` is forced to `owl:Nothing`, so the
/// only open alternative sits behind **8 failing branches** (3 in `X`, 3 in
/// `Y`, 2 in `Z`). Logically **consistent**; must be decided, no hang, no
/// enumeration cap silently truncating the search.
fn fixture_probe3_wide_deep_last_open() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let outer: Vec<_> = (1..=3).map(|n| df.class_ce(format!("{EX}O{n}"))).collect();
    let mut inner: Vec<Vec<_>> = Vec::new();
    for oi in 1..=3 {
        inner.push(
            (1..=3)
                .map(|n| df.class_ce(format!("{EX}O{oi}I{n}")))
                .collect(),
        );
    }
    let i = df.named(format!("{EX}i"));
    let mut axioms = vec![
        df.sub_class_of(a.clone(), df.union_of(outer.clone())),
        df.class_assertion(a, i),
    ];
    for (oi, o) in outer.iter().enumerate() {
        axioms.push(df.sub_class_of(o.clone(), df.union_of(inner[oi].clone())));
        for (ii, branch) in inner[oi].iter().enumerate() {
            let is_last_open = oi == 2 && ii == 2;
            if !is_last_open {
                axioms.push(df.sub_class_of(branch.clone(), df.owl_nothing()));
            }
        }
    }
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    ont
}

/// Probe 4: `≤n` restriction in a **non-disjunctive Horn** ontology —
/// `A ⊑ ≤1 R.C`, `A(a)`, `R(a,x)`, `R(a,y)`, `C(x)`, `C(y)`,
/// `DifferentIndividuals(x y)` → logically **inconsistent**. No disjunction
/// anywhere, so the `Unknown` must come from the cardinality fragment guard
/// (E22), not from the union guard. Traditional decides (fallback).
fn fixture_probe4_cardinality_horn() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let ind_a = df.named(format!("{EX}a"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.max_cardinality(1, r.clone(), c.clone())),
        df.class_assertion(a, ind_a.clone()),
        df.object_property_assertion(r.clone(), ind_a.clone(), x.clone()),
        df.object_property_assertion(r, ind_a, y.clone()),
        df.class_assertion(c.clone(), x.clone()),
        df.class_assertion(c, y.clone()),
        df.different_individuals(vec![x, y]),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// Probe 5a: ground disjunctive ABox fact with 2 operands —
/// `ClassAssertion(ObjectUnionOf(C1 C2) a)` → `C1(a) ∨ C2(a)`, logically
/// **consistent**. The clause layer compiles this to a ground unary
/// pseudo-atom fact; the top-level union pre-pass splits it.
fn fixture_probe5_ground_union_two_op() -> Ontology {
    let df = DF::new();
    let c1 = df.class_ce(format!("{EX}C1"));
    let c2 = df.class_ce(format!("{EX}C2"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![df.class_assertion(df.union_of(vec![c1, c2]), a)]);
    df.auto_declare(&mut ont);
    ont
}

/// Probe 5b: ground disjunctive ABox fact with 3 operands, every disjunct
/// forced to bottom — `ClassAssertion(ObjectUnionOf(C1 C2 C3) a)` with
/// `C1`/`C2`/`C3` ⊑ owl:Nothing → logically **inconsistent** (`a` must be in
/// some `Ci`, all of which are empty). If the engine does not expand the
/// ground union pseudo-atom it would wrongly answer Satisfiable — the exact
/// "silently undecided → wrong verdict" contract violation this wave is
/// supposed to close.
fn fixture_probe5_ground_union_three_op_all_bottom() -> Ontology {
    let df = DF::new();
    let cs: Vec<_> = (1..=3).map(|n| df.class_ce(format!("{EX}C{n}"))).collect();
    let a = df.named(format!("{EX}a"));
    let mut axioms = vec![df.class_assertion(df.union_of(cs.clone()), a.clone())];
    for c in &cs {
        axioms.push(df.sub_class_of(c.clone(), df.owl_nothing()));
    }
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    ont
}

/// Requirement 2: same ground 3-operand union assertion but only `C1`/`C2` are
/// bottom, so the `C3` branch is open → logically **consistent** in both
/// engines.
fn fixture_probe5_ground_union_three_op_two_bottom() -> Ontology {
    let df = DF::new();
    let cs: Vec<_> = (1..=3).map(|n| df.class_ce(format!("{EX}C{n}"))).collect();
    let a = df.named(format!("{EX}a"));
    let mut axioms = vec![df.class_assertion(df.union_of(cs.clone()), a)];
    for c in &cs[..2] {
        axioms.push(df.sub_class_of(c.clone(), df.owl_nothing()));
    }
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    ont
}

/// Hyper must decline with a non-empty, actionable `Unknown` reason; the
/// traditional verdict is **reported only** because it is known to be wrong
/// on this shape (E23) — it is never asserted as correct.
fn assert_unknown_report_traditional(ont: &Ontology, logical: bool, label: &str) -> Result<()> {
    let hyper = hyper_verdict(ont)?;
    let traditional = traditional_verdict(ont)?;
    println!(
        "[{label}] hyper={} traditional={} logical_expectation={} (traditional reported, not asserted)",
        hyper.label(),
        traditional,
        if logical {
            "consistent"
        } else {
            "inconsistent"
        },
    );
    match &hyper {
        Verdict::Unknown(reason) => assert!(
            !reason.trim().is_empty(),
            "[{label}] Unknown reason must be non-empty and actionable"
        ),
        other => panic!(
            "[{label}] expected Unknown (ungrounded disjunctive clause), got {}",
            other.label()
        ),
    }
    Ok(())
}

/// B1/B1b: the clash on the `owl:Nothing` disjunct must survive two failing
/// branches. Decided → hyper must be inconsistent, traditional must agree.
#[test]
fn b1_bottom_disjunct_after_two_failing_branches_is_inconsistent() -> Result<()> {
    let ont = fixture_b1_bottom_disjunct_after_two_failures();
    report_disjunction(&ont, "b1")?;
    assert_parity(&ont, false, "b1_bottom_disjunct_after_two_failures")
}

/// B1b variant A: 4 disjuncts where only the 4th clashes — the engine must
/// pick an open disjunct and answer consistent (no over-declaration from the
/// clashing alternative).
#[test]
fn b1_four_disjuncts_only_fourth_clashes_stays_consistent() -> Result<()> {
    let ont = fixture_four_disjuncts_only_fourth_clashes();
    report_disjunction(&ont, "b1_4a")?;
    assert_parity(&ont, true, "b1_4disjuncts_only_fourth_clashes")
}

/// B1b variant B: 4 disjuncts, first three fail through `⊑ owl:Nothing`
/// chains, 4th disjunct is `owl:Nothing` itself — the clash must not be lost
/// after three failing branches.
#[test]
fn b1_four_disjuncts_direct_bottom_at_fourth_is_inconsistent() -> Result<()> {
    let ont = fixture_four_disjuncts_fourth_is_direct_bottom();
    report_disjunction(&ont, "b1_4b")?;
    assert_parity(&ont, false, "b1_4disjuncts_fourth_direct_bottom")
}

/// B2: `(B ⊔ C ⊔ D) ⊑ E`, `B(a)`, `¬E(a)` — logically inconsistent. E23's
/// per-disjunct forward clauses (`B ⊑ E`, `C ⊑ E`, `D ⊑ E`) are grounded, so
/// both engines must decide **inconsistent**.
#[test]
fn b2_subclass_union_head_is_inconsistent_in_both_engines() -> Result<()> {
    let ont = fixture_b2_subclass_union_head();
    report_disjunction(&ont, "b2")?;
    assert_parity(&ont, false, "b2_subclass_union_head")
}

/// B2b: equivalence shape `A ≡ B ⊔ C ⊔ D`, `B(a)`, `¬A(a)` — logically
/// inconsistent; per-disjunct `B ⊑ A` (plus the guarded `A ⊑ B ⊔ C ⊔ D`)
/// makes both engines decide **inconsistent**.
#[test]
fn b2b_equivalence_union_head_is_inconsistent_in_both_engines() -> Result<()> {
    let ont = fixture_b2b_equivalence_union_head();
    report_disjunction(&ont, "b2b")?;
    assert_parity(&ont, false, "b2b_equivalence_union_head")
}

/// B2c-1: `DisjointUnion(C C1 C2)` + `C1(a)` + `C2(a)` must NOT be declined —
/// the engine must decide it inconsistent.
#[test]
fn b2c_disjoint_union_clash_is_decided_inconsistent() -> Result<()> {
    let ont = fixture_disjoint_union_clash();
    report_disjunction(&ont, "b2c_clash")?;
    assert_parity(&ont, false, "b2c_disjoint_union_clash")
}

/// B2c-2: `DisjointUnion(C C1 C2)` + `C1(a)` alone must NOT be declined —
/// the engine must decide it satisfiable.
#[test]
fn b2c_disjoint_union_single_member_is_decided_satisfiable() -> Result<()> {
    let ont = fixture_disjoint_union_single_operand();
    report_disjunction(&ont, "b2c_single")?;
    assert_parity(&ont, true, "b2c_disjoint_union_single")
}

/// B2c-3: 3-operand guarded superclass union with every branch at bottom must
/// NOT be declined — the engine must decide it inconsistent.
#[test]
fn b2c_guarded_superclass_union_all_bottom_is_decided_inconsistent() -> Result<()> {
    let ont = fixture_guarded_superclass_union_all_bottom();
    report_disjunction(&ont, "b2c_guarded")?;
    assert_parity(&ont, false, "b2c_guarded_superclass_union_all_bottom")
}

/// Probe 1 (literal spec): nested choice whose inner branch has
/// `owl:Nothing` as an alternative. `B2` stays open, so the *logical* verdict
/// is **consistent** (the spec's stated "inconsistent" omits `B2 ⊑ owl:Nothing`
/// — see the all-bottom variant below). Both binary unions now split for real.
#[test]
fn probe1_nested_inner_nothing_literal_decides_consistent() -> Result<()> {
    let ont = fixture_probe1_nested_inner_nothing_literal();
    report_disjunction(&ont, "probe1_literal")?;
    assert_parity(&ont, true, "probe1_nested_inner_nothing_literal")
}

/// Probe 1 (literal + the missing `B2 ⊑ owl:Nothing`): now every outer
/// alternative fails too → logically **inconsistent**; both binary unions
/// split for real.
#[test]
fn probe1_nested_inner_nothing_all_bottom_decides_inconsistent() -> Result<()> {
    let ont = fixture_probe1_nested_inner_nothing_all_bottom();
    report_disjunction(&ont, "probe1_all_bottom")?;
    assert_parity(&ont, false, "probe1_nested_inner_nothing_all_bottom")
}

/// Probe 1 (decides): 3-operand unions throughout, so the fixture reaches the
/// real backtracking path — the inner choice point has `owl:Nothing` as an
/// alternative, and after it (plus `C`/`D` and the outer `B2`/`B3`) every
/// branch fails → hyper must answer inconsistent itself, traditional agrees.
#[test]
fn probe1_nested_inner_nothing_three_way_decides_inconsistent() -> Result<()> {
    let ont = fixture_probe1_nested_inner_nothing_three_way();
    report_disjunction(&ont, "probe1_three_way")?;
    assert_parity(&ont, false, "probe1_nested_inner_nothing_three_way")
}

/// Probe 2 (literal spec): the spec's own axiom list bottoms **both** `B1`
/// and `B2`, so the first clause has no open branch → logically
/// **inconsistent** (the spec's stated "consistent" contradicts its axiom
/// list; its parenthetical "choose B2" contradicts `B2 ⊑ owl:Nothing`). Both
/// binary unions split for real.
#[test]
fn probe2_two_disjunctive_clauses_literal_decides_inconsistent() -> Result<()> {
    let ont = fixture_probe2_two_clauses_literal();
    report_disjunction(&ont, "probe2_literal")?;
    assert_parity(&ont, false, "probe2_two_disjunctive_clauses_literal")
}

/// Probe 2 (decides): two independent disjunctive clauses on the same
/// individual, each requiring one round of backtracking before an open branch
/// (3-operand unions) → hyper must answer consistent, traditional agrees.
#[test]
fn probe2_two_disjunctive_clauses_three_way_decides_consistent() -> Result<()> {
    let ont = fixture_probe2_two_clauses_three_way();
    report_disjunction(&ont, "probe2_three_way")?;
    assert_parity(&ont, true, "probe2_two_disjunctive_clauses_three_way")
}

/// Probe 3 (wide + deep): the only open alternative sits behind 8 failing
/// branches (3 nested in `O1`, 3 in `O2`, 2 in `O3`). Must be decided
/// consistent with no hang and no enumeration cap — wall-clock reported for
/// the performance sanity check (informational, ~100 ms threshold).
#[test]
fn probe3_wide_deep_open_branch_after_eight_failures() -> Result<()> {
    let ont = fixture_probe3_wide_deep_last_open();
    report_disjunction(&ont, "probe3_wide_deep")?;
    let start = Instant::now();
    let verdict = hyper_verdict(&ont)?;
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    println!(
        "[probe3_wide_deep] hyper={} in {:.3} ms",
        verdict.label(),
        ms
    );
    assert_eq!(
        verdict,
        Verdict::Consistent,
        "[probe3_wide_deep] hyper verdict"
    );
    let traditional = traditional_verdict(&ont)?;
    assert!(traditional, "[probe3_wide_deep] traditional verdict");
    Ok(())
}

/// Probe 4: `≤1 R.C` in a **non-disjunctive Horn** ontology → hyper must
/// decline via the cardinality fragment guard (E22) with a non-empty `Unknown`
/// reason; traditional must decide (logically inconsistent) — both reported.
#[test]
fn probe4_cardinality_horn_is_declined_and_traditional_decides() -> Result<()> {
    let ont = fixture_probe4_cardinality_horn();
    report_disjunction(&ont, "probe4_cardinality")?;
    assert_unknown_contract(&ont, false, "probe4_cardinality_horn")
}

/// Probe 5a: ground disjunctive ABox fact, 2 operands —
/// `ClassAssertion(ObjectUnionOf(C1 C2) a)`. The clause layer does **not**
/// emit a ground disjunctive clause for it (see `disjunctive=0` in the report
/// line): it becomes a seeded unary pseudo-atom fact, which the top-level union
/// pre-pass splits. Traditional decides consistent.
#[test]
fn probe5a_ground_union_fact_two_op_decides_consistent() -> Result<()> {
    let ont = fixture_probe5_ground_union_two_op();
    report_disjunction(&ont, "probe5a_ground_union_2op")?;
    assert_parity(&ont, true, "probe5a_ground_union_2op")
}

/// Probe 5b (BLOCKER closed): ground disjunctive ABox fact, **3 operands**,
/// every disjunct forced to bottom — `ClassAssertion(ObjectUnionOf(C1 C2 C3) a)`
/// with `C1`/`C2`/`C3` ⊑ owl:Nothing. Logically inconsistent: `a` must belong
/// to some `Ci`, all of which are empty. The seeded union pseudo-atom is split
/// by the top-level pre-pass, so the engine decides **inconsistent** instead of
/// saturating to `Satisfiable`.
#[test]
fn probe5b_ground_union_fact_three_op_all_bottom_is_inconsistent() -> Result<()> {
    let ont = fixture_probe5_ground_union_three_op_all_bottom();
    report_disjunction(&ont, "probe5b_ground_union_3op")?;
    assert_parity(&ont, false, "probe5b_ground_union_3op_all_bottom")
}

/// Requirement 2: ground 3-operand union assertion with only `C1`/`C2` at
/// bottom — the engine must find the open `C3` branch and answer
/// **consistent**; traditional agrees.
#[test]
fn probe5c_ground_union_fact_three_op_two_bottom_is_consistent() -> Result<()> {
    let ont = fixture_probe5_ground_union_three_op_two_bottom();
    report_disjunction(&ont, "probe5c_ground_union_3op_two_bottom")?;
    assert_parity(&ont, true, "probe5c_ground_union_3op_two_bottom")
}

/// Requirement 8: `A ⊑ ∃R.(C1 ⊔ C2)`, `C1 ⊑ ⊥`, `C2 ⊑ ⊥`, `A(i)`.
/// Logically **inconsistent** (the `R`-witness must be in `C1` or `C2`, both
/// empty), but the union label only exists on an anonymous existential
/// witness. The engine cannot name that node, so it must default-deny with
/// `Unknown` — never silently ignore the label and answer `Satisfiable`. The
/// traditional engine is known-wrong on this shape (E21 residual): its verdict
/// is reported, not asserted.
fn fixture_union_inside_existential_filler() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let c1 = df.class_ce(format!("{EX}C1"));
    let c2 = df.class_ce(format!("{EX}C2"));
    let r = df.obj_prop(format!("{EX}R"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a.clone(),
            df.some_values_from(r, df.union_of(vec![c1.clone(), c2.clone()])),
        ),
        df.sub_class_of(c1, df.owl_nothing()),
        df.sub_class_of(c2, df.owl_nothing()),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ont);
    ont
}

#[test]
fn union_inside_existential_filler_is_unknown_not_satisfiable() -> Result<()> {
    let ont = fixture_union_inside_existential_filler();
    report_disjunction(&ont, "probe8_witness_union")?;
    assert_unknown_report_traditional(&ont, false, "union_inside_existential_filler")
}

// ══ FINAL QA wave — union-label branching (independent verification) ══════
//
// Requirement matrix (§1) + fresh adversarial probes (§2) written
// independently of the fixer's fixtures. Every decided fixture asserts the
// logical verdict AND both engines; every declined fixture asserts `Unknown`
// with a non-empty reason and only reports the traditional verdict where it
// is known to be wrong.

/// Req 3: `A ⊑ B ⊔ C`, `B ⊑ ⊥`, `C ⊑ ⊥`, `A(i)` → logically inconsistent;
/// both engines must decide it (no `Unknown`).
fn fixture_qa_req3_binary_union_both_bottom() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b.clone(), c.clone()])),
        df.sub_class_of(b, df.owl_nothing()),
        df.sub_class_of(c, df.owl_nothing()),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// Req 4: `A ⊑ B ⊔ C`, `B ⊑ ⊥`, `A(i)` → `C` branch open → logically
/// consistent; both engines must decide it.
fn fixture_qa_req4_binary_union_one_bottom() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b.clone(), c])),
        df.sub_class_of(b, df.owl_nothing()),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// Req 8: `A ⊑ ∃R.(C1 ⊔ C2)`, `C1`/`C2` ⊑ owl:Nothing, `A(i)` — logically
/// inconsistent, but the union label only ever exists on the anonymous
/// existential witness → hyper must default-deny with `Unknown` (never
/// `Satisfiable`); traditional reported only (known wrong).
fn fixture_qa_req8_existential_filler_union() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let c1 = df.class_ce(format!("{EX}C1"));
    let c2 = df.class_ce(format!("{EX}C2"));
    let r = df.obj_prop(format!("{EX}R"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a.clone(),
            df.some_values_from(r, df.union_of(vec![c1.clone(), c2.clone()])),
        ),
        df.sub_class_of(c1, df.owl_nothing()),
        df.sub_class_of(c2, df.owl_nothing()),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// Req 9: `A ⊑ B ⊔ C`, `B ⊑ A`, `C ⊑ A`, `A(i)` — cyclic disjunctive TBox,
/// open → logically consistent; must terminate.
fn fixture_qa_req9_cyclic_disjunctive() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b.clone(), c.clone()])),
        df.sub_class_of(b, a.clone()),
        df.sub_class_of(c, a.clone()),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// §2 probe 1 (literal spec): two binary unions on the same node, `B1`, `B2`
/// and `D2` closed, `D1` open. The **first** union has no open alternative
/// (`B1`, `B2` both ⊑ owl:Nothing), so the literal fixture is logically
/// **inconsistent** — the spec's stated "consistent" contradicts its own
/// axiom list (same defect as the previous wave's probe-2 spec). A coherent
/// variant below restores the spec's intent.
fn fixture_qa_probe_two_unions_literal() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b1 = df.class_ce(format!("{EX}B1"));
    let b2 = df.class_ce(format!("{EX}B2"));
    let d1 = df.class_ce(format!("{EX}D1"));
    let d2 = df.class_ce(format!("{EX}D2"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b1.clone(), b2.clone()])),
        df.sub_class_of(a.clone(), df.union_of(vec![d1.clone(), d2.clone()])),
        df.sub_class_of(b1, df.owl_nothing()),
        df.sub_class_of(b2, df.owl_nothing()),
        df.sub_class_of(d2, df.owl_nothing()),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// §2 probe 1 (coherent): only `B1` and `D2` closed — the first union forces
/// `B2`, the second forces `D1` → logically **consistent**, exercising a
/// split (and one backtrack) on each of the two unions of the same node.
fn fixture_qa_probe_two_unions_coherent() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b1 = df.class_ce(format!("{EX}B1"));
    let b2 = df.class_ce(format!("{EX}B2"));
    let d1 = df.class_ce(format!("{EX}D1"));
    let d2 = df.class_ce(format!("{EX}D2"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b1.clone(), b2.clone()])),
        df.sub_class_of(a.clone(), df.union_of(vec![d1.clone(), d2.clone()])),
        df.sub_class_of(b1, df.owl_nothing()),
        df.sub_class_of(d2, df.owl_nothing()),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// §2 probe 2: union **inside** a union disjunct —
/// `A ⊑ (B1 ⊔ B2) ⊔ C`, `B1`/`B2`/`C` ⊑ owl:Nothing, `A(i)` → the splitter
/// must descend into the nested parenthesised operand → logically
/// **inconsistent**, both engines.
fn fixture_qa_probe_union_inside_union() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b1 = df.class_ce(format!("{EX}B1"));
    let b2 = df.class_ce(format!("{EX}B2"));
    let c = df.class_ce(format!("{EX}C"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a.clone(),
            df.union_of(vec![df.union_of(vec![b1.clone(), b2.clone()]), c.clone()]),
        ),
        df.sub_class_of(b1, df.owl_nothing()),
        df.sub_class_of(b2, df.owl_nothing()),
        df.sub_class_of(c, df.owl_nothing()),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// §2 probe 3: conjunctive disjunct — `A ⊑ (B1 ⊓ B2) ⊔ C`,
/// `B1`/`B2`/`C` ⊑ owl:Nothing, `A(i)` → the splitter must keep `(B1 ⊓ B2)`
/// as ONE operand (depth-aware, `⊓` preserved) → logically **inconsistent**,
/// both engines.
fn fixture_qa_probe_conjunctive_disjunct() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b1 = df.class_ce(format!("{EX}B1"));
    let b2 = df.class_ce(format!("{EX}B2"));
    let c = df.class_ce(format!("{EX}C"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a.clone(),
            df.union_of(vec![
                df.intersection_of(vec![b1.clone(), b2.clone()]),
                c.clone(),
            ]),
        ),
        df.sub_class_of(b1, df.owl_nothing()),
        df.sub_class_of(b2, df.owl_nothing()),
        df.sub_class_of(c, df.owl_nothing()),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// §2 probe 4: binary union + `≤1` cardinality on the same ontology —
/// `A ⊑ B ⊔ C`, `A ⊑ ≤1 R.⊤`, `R(a,x)`, `R(a,y)`, `DifferentIndividuals(x y)`,
/// `A(a)`, `B`/`C` open → logically **inconsistent** (cardinality violated).
/// The cardinality guard (E22) must win: hyper must answer `Unknown`, never a
/// verdict from the union split alone. Traditional reported.
fn fixture_qa_probe_union_plus_cardinality() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let ind_a = df.named(format!("{EX}a"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b, c])),
        df.sub_class_of(a.clone(), df.max_cardinality(1, r.clone(), df.owl_thing())),
        df.object_property_assertion(r.clone(), ind_a.clone(), x.clone()),
        df.object_property_assertion(r, ind_a.clone(), y.clone()),
        df.different_individuals(vec![x, y]),
        df.class_assertion(a, ind_a),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// §2 probe 5a: union label on a **merged node** — the ground union fact sits
/// on `a`, `SameIndividual(a b)` merges `b` into it, and every member is
/// closed → logically **inconsistent**; the split must not be skipped across
/// the merge.
fn fixture_qa_probe_union_on_merged_node_closed() -> Ontology {
    let df = DF::new();
    let cs: Vec<_> = (1..=3).map(|n| df.class_ce(format!("{EX}C{n}"))).collect();
    let a = df.named(format!("{EX}a"));
    let b = df.named(format!("{EX}b"));
    let mut axioms = vec![
        df.class_assertion(df.union_of(cs.clone()), a.clone()),
        df.same_individual(vec![a, b]),
    ];
    for c in &cs {
        axioms.push(df.sub_class_of(c.clone(), df.owl_nothing()));
    }
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    ont
}

/// §2 probe 5b: same merged-node shape with one member open → logically
/// **consistent** (guards against the merge creating a false clash).
fn fixture_qa_probe_union_on_merged_node_open() -> Ontology {
    let df = DF::new();
    let cs: Vec<_> = (1..=3).map(|n| df.class_ce(format!("{EX}C{n}"))).collect();
    let a = df.named(format!("{EX}a"));
    let b = df.named(format!("{EX}b"));
    let mut axioms = vec![
        df.class_assertion(df.union_of(cs.clone()), a.clone()),
        df.same_individual(vec![a, b]),
    ];
    for c in &cs[..2] {
        axioms.push(df.sub_class_of(c.clone(), df.owl_nothing()));
    }
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    ont
}

/// §2 probe 6: eight-member union `A ⊑ B1 ⊔ … ⊔ B8` with `A(i)`.
/// `all_closed` bottoms every branch → inconsistent; `one_open` leaves `B8`
/// open → consistent. Both must be decided without enumeration caps.
fn fixture_qa_probe_eight_member_union(all_closed: bool) -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let branches: Vec<_> = (1..=8).map(|n| df.class_ce(format!("{EX}B{n}"))).collect();
    let i = df.named(format!("{EX}i"));
    let mut axioms = vec![
        df.sub_class_of(a.clone(), df.union_of(branches.clone())),
        df.class_assertion(a, i),
    ];
    for (n, branch) in branches.iter().enumerate() {
        if all_closed || n != 7 {
            axioms.push(df.sub_class_of(branch.clone(), df.owl_nothing()));
        }
    }
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    ont
}

/// §2 probe 7a: **union split first, then clause choice point** — the ground
/// union fact splits on `a`, the chosen `P1` then enters the 3-way disjunctive
/// clause `P1 ⊑ Q1 ⊔ Q2 ⊔ Q3` (all closed), so the engine must backtrack the
/// union split to the open `P2` → logically **consistent**, terminates.
fn fixture_qa_probe_deep_union_then_clause() -> Ontology {
    let df = DF::new();
    let p1 = df.class_ce(format!("{EX}P1"));
    let p2 = df.class_ce(format!("{EX}P2"));
    let qs: Vec<_> = (1..=3).map(|n| df.class_ce(format!("{EX}Q{n}"))).collect();
    let a = df.named(format!("{EX}a"));
    let mut axioms = vec![df.class_assertion(df.union_of(vec![p1.clone(), p2.clone()]), a)];
    axioms.push(df.sub_class_of(p1, df.union_of(qs.clone())));
    for q in &qs {
        axioms.push(df.sub_class_of(q.clone(), df.owl_nothing()));
    }
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    ont
}

/// §2 probe 7b: **clause choice first, then union split** — the 3-way clause
/// `A ⊑ D1 ⊔ D2 ⊔ D3` branches on node `i` first; picking `D1` seeds the
/// binary-union label `(E1 ⊔ E2)` on the same node, which the pre-pass must
/// then split (`E1` closed → backtrack → `E2` open). `D2`/`D3` closed force
/// the `D1` path → logically **consistent**, terminates.
fn fixture_qa_probe_deep_clause_then_union() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let ds: Vec<_> = (1..=3).map(|n| df.class_ce(format!("{EX}D{n}"))).collect();
    let e1 = df.class_ce(format!("{EX}E1"));
    let e2 = df.class_ce(format!("{EX}E2"));
    let i = df.named(format!("{EX}i"));
    let mut axioms = vec![
        df.sub_class_of(a.clone(), df.union_of(ds.clone())),
        df.class_assertion(a, i),
        df.sub_class_of(ds[1].clone(), df.owl_nothing()),
        df.sub_class_of(ds[2].clone(), df.owl_nothing()),
        df.sub_class_of(ds[0].clone(), df.union_of(vec![e1.clone(), e2])),
        df.sub_class_of(e1, df.owl_nothing()),
    ];
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    ont
}

/// Scout (report-only): verdict + timing for every new fixture of this wave.
#[test]
fn scout_final_qa_fixtures() -> Result<()> {
    let cases: Vec<(&str, Ontology, &str)> = vec![
        (
            "req1_ground_union_all_closed",
            fixture_probe5_ground_union_three_op_all_bottom(),
            "inconsistent",
        ),
        (
            "req2_ground_union_one_open",
            fixture_probe5_ground_union_three_op_two_bottom(),
            "consistent",
        ),
        (
            "req3_binary_union_both_bottom",
            fixture_qa_req3_binary_union_both_bottom(),
            "inconsistent",
        ),
        (
            "req4_binary_union_one_bottom",
            fixture_qa_req4_binary_union_one_bottom(),
            "consistent",
        ),
        (
            "req5_three_way_all_bottom",
            fixture_guarded_superclass_union_all_bottom(),
            "inconsistent",
        ),
        (
            "req6_disjoint_clash",
            fixture_disjoint_union_clash(),
            "inconsistent",
        ),
        (
            "req6_disjoint_single",
            fixture_disjoint_union_single_operand(),
            "satisfiable",
        ),
        (
            "req7_nested_binary_backtracking",
            fixture_nested_backtracking(true),
            "inconsistent",
        ),
        (
            "req8_existential_filler_union",
            fixture_qa_req8_existential_filler_union(),
            "inconsistent-logical-Unknown-expected",
        ),
        (
            "req9_cyclic_disjunctive",
            fixture_qa_req9_cyclic_disjunctive(),
            "consistent",
        ),
        (
            "req10_all_closed",
            fixture_probe5_ground_union_three_op_all_bottom(),
            "inconsistent",
        ),
        (
            "req10_one_open",
            fixture_probe5_ground_union_three_op_two_bottom(),
            "consistent",
        ),
        (
            "probeA_two_unions_literal",
            fixture_qa_probe_two_unions_literal(),
            "inconsistent",
        ),
        (
            "probeA_two_unions_coherent",
            fixture_qa_probe_two_unions_coherent(),
            "consistent",
        ),
        (
            "probeB_union_inside_union",
            fixture_qa_probe_union_inside_union(),
            "inconsistent",
        ),
        (
            "probeC_conjunctive_disjunct",
            fixture_qa_probe_conjunctive_disjunct(),
            "inconsistent",
        ),
        (
            "probeD_union_plus_cardinality",
            fixture_qa_probe_union_plus_cardinality(),
            "inconsistent-logical-Unknown-expected",
        ),
        (
            "probeE_merged_node_closed",
            fixture_qa_probe_union_on_merged_node_closed(),
            "inconsistent",
        ),
        (
            "probeE_merged_node_open",
            fixture_qa_probe_union_on_merged_node_open(),
            "consistent",
        ),
        (
            "probeF8_all_closed",
            fixture_qa_probe_eight_member_union(true),
            "inconsistent",
        ),
        (
            "probeF8_one_open",
            fixture_qa_probe_eight_member_union(false),
            "consistent",
        ),
        (
            "probeG1_union_then_clause",
            fixture_qa_probe_deep_union_then_clause(),
            "consistent",
        ),
        (
            "probeG2_clause_then_union",
            fixture_qa_probe_deep_clause_then_union(),
            "consistent",
        ),
    ];
    for (label, ont, expected) in cases {
        report_disjunction(&ont, label)?;
        let start = Instant::now();
        let hyper = hyper_verdict(&ont)?;
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        let traditional = traditional_verdict(&ont)?;
        println!(
            "[SCOUT {label}] hyper={} traditional={} expected={expected} hyper_ms={:.3}",
            hyper.label(),
            traditional,
            ms
        );
    }
    Ok(())
}

// ── §1 Requirement matrix (independent assertions) ─────────────────────────

/// Req 1 (+ req 10 all-closed): ground 3-operand union fact, every member
/// closed → both engines must decide **inconsistent**.
#[test]
fn qa_req1_ground_union_all_closed_is_inconsistent() -> Result<()> {
    let ont = fixture_probe5_ground_union_three_op_all_bottom();
    report_disjunction(&ont, "qa_req1")?;
    assert_parity(&ont, false, "qa_req1_ground_union_all_closed")
}

/// Req 2 (+ req 10 one-open): same fact, only `C1`/`C2` closed → both engines
/// must decide **consistent** (the open `C3` branch must be found).
#[test]
fn qa_req2_ground_union_one_open_is_consistent() -> Result<()> {
    let ont = fixture_probe5_ground_union_three_op_two_bottom();
    report_disjunction(&ont, "qa_req2")?;
    assert_parity(&ont, true, "qa_req2_ground_union_one_open")
}

/// Req 3: `A ⊑ B ⊔ C`, both branches closed, `A(i)` → both engines
/// **inconsistent**; no `Unknown`.
#[test]
fn qa_req3_binary_union_both_bottom_is_inconsistent() -> Result<()> {
    let ont = fixture_qa_req3_binary_union_both_bottom();
    report_disjunction(&ont, "qa_req3")?;
    assert_parity(&ont, false, "qa_req3_binary_union_both_bottom")
}

/// Req 4: `A ⊑ B ⊔ C`, only `B` closed → both engines **consistent**.
#[test]
fn qa_req4_binary_union_one_bottom_is_consistent() -> Result<()> {
    let ont = fixture_qa_req4_binary_union_one_bottom();
    report_disjunction(&ont, "qa_req4")?;
    assert_parity(&ont, true, "qa_req4_binary_union_one_bottom")
}

/// Req 5: `A ⊑ B ⊔ C ⊔ D`, all branches closed, `A(i)` → both engines
/// **inconsistent**.
#[test]
fn qa_req5_three_way_union_all_bottom_is_inconsistent() -> Result<()> {
    let ont = fixture_guarded_superclass_union_all_bottom();
    report_disjunction(&ont, "qa_req5")?;
    assert_parity(&ont, false, "qa_req5_three_way_all_bottom")
}

/// Req 6: `DisjointUnion(C C1 C2)` — clash variant **inconsistent**, single
/// member variant **satisfiable**; both decided (never declined).
#[test]
fn qa_req6_disjoint_union_both_variants_decided() -> Result<()> {
    let clash = fixture_disjoint_union_clash();
    report_disjunction(&clash, "qa_req6_clash")?;
    assert_parity(&clash, false, "qa_req6_disjoint_union_clash")?;
    let single = fixture_disjoint_union_single_operand();
    report_disjunction(&single, "qa_req6_single")?;
    assert_parity(&single, true, "qa_req6_disjoint_union_single")
}

/// Req 7: nested binary unions — `A ⊑ B1 ⊔ B2`, `B1 ⊑ C1 ⊔ C2`,
/// `C1`/`C2`/`B2` closed, `A(i)` → both engines **inconsistent** (inner
/// choice exhausts, outer choice clashes).
#[test]
fn qa_req7_nested_binary_backtracking_is_inconsistent() -> Result<()> {
    let ont = fixture_nested_backtracking(true);
    report_disjunction(&ont, "qa_req7")?;
    assert_parity(&ont, false, "qa_req7_nested_binary_backtracking")
}

/// Req 8: `A ⊑ ∃R.(C1 ⊔ C2)`, both members closed, `A(i)` — logically
/// inconsistent, but the union label only exists on the anonymous witness →
/// hyper must default-deny with a non-empty `Unknown` (never `Satisfiable`);
/// traditional reported only (known wrong on this shape).
#[test]
fn qa_req8_existential_filler_union_is_unknown() -> Result<()> {
    let ont = fixture_qa_req8_existential_filler_union();
    report_disjunction(&ont, "qa_req8")?;
    assert_unknown_report_traditional(&ont, false, "qa_req8_existential_filler_union")
}

/// Req 9: cyclic disjunctive TBox `A ⊑ B ⊔ C`, `B ⊑ A`, `C ⊑ A`, `A(i)` →
/// must **terminate** consistent in both engines; wall-clock reported.
#[test]
fn qa_req9_cyclic_disjunctive_terminates_consistent() -> Result<()> {
    let ont = fixture_qa_req9_cyclic_disjunctive();
    report_disjunction(&ont, "qa_req9")?;
    let start = Instant::now();
    let verdict = hyper_verdict(&ont)?;
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    println!("[qa_req9_cyclic] hyper={} in {:.3} ms", verdict.label(), ms);
    assert_eq!(verdict, Verdict::Consistent, "[qa_req9] hyper verdict");
    assert!(traditional_verdict(&ont)?, "[qa_req9] traditional verdict");
    Ok(())
}

/// Req 10: ground union fact — all members closed → **inconsistent**; one
/// member open → **consistent** (both variants, both engines). Shapes are
/// shared with req 1/req 2 and asserted again under the req-10 labels.
#[test]
fn qa_req10_ground_union_fact_variants_decided() -> Result<()> {
    let closed = fixture_probe5_ground_union_three_op_all_bottom();
    report_disjunction(&closed, "qa_req10_closed")?;
    assert_parity(&closed, false, "qa_req10_all_closed")?;
    let open = fixture_probe5_ground_union_three_op_two_bottom();
    report_disjunction(&open, "qa_req10_open")?;
    assert_parity(&open, true, "qa_req10_one_open")
}

// ── §2 Fresh adversarial probes ────────────────────────────────────────────

/// §2 probe 1 (literal spec): two binary unions on the same node with
/// `B1`, `B2`, `D2` closed and `D1` open. The first union has **no** open
/// alternative, so the literal fixture is logically **inconsistent** — both
/// engines must say so. (The spec's stated "consistent" contradicts its own
/// axiom list: it also closes `B2`, which its parenthetical "choose B2"
/// requires to be open. The coherent variant below restores the intent.)
#[test]
fn qa_probe1_two_unions_literal_is_inconsistent() -> Result<()> {
    let ont = fixture_qa_probe_two_unions_literal();
    report_disjunction(&ont, "qa_probeA_literal")?;
    assert_parity(&ont, false, "qa_probe1_two_unions_literal")
}

/// §2 probe 1 (coherent): only `B1`/`D2` closed → the first union is forced
/// to `B2`, the second to `D1` — two splits on the same node, each with one
/// backtrack → both engines **consistent**.
#[test]
fn qa_probe1_two_unions_coherent_is_consistent() -> Result<()> {
    let ont = fixture_qa_probe_two_unions_coherent();
    report_disjunction(&ont, "qa_probeA_coherent")?;
    assert_parity(&ont, true, "qa_probe1_two_unions_coherent")
}

/// §2 probe 2: union nested inside a union disjunct —
/// `A ⊑ (B1 ⊔ B2) ⊔ C`, all closed, `A(i)` → the splitter must descend the
/// nested parenthesised operand → both engines **inconsistent**.
#[test]
fn qa_probe2_union_inside_union_is_inconsistent() -> Result<()> {
    let ont = fixture_qa_probe_union_inside_union();
    report_disjunction(&ont, "qa_probeB")?;
    assert_parity(&ont, false, "qa_probe2_union_inside_union")
}

/// §2 probe 3: conjunctive disjunct — `A ⊑ (B1 ⊓ B2) ⊔ C`, all closed.
/// REQUIREMENT: the splitter keeps `(B1 ⊓ B2)` as one operand and the engine
/// decides **inconsistent** in both engines.
///
/// KNOWN MISS (QA-3-PROBE-C, intentionally red): hyper answers `Unknown`
/// instead. `heads::add_class` runs `expand_label` synchronously before the
/// queued split pre-pass, and `expand_label`'s `⊓` branch matches the union
/// label merely *containing* `⊓` (from the nested intersection), splitting
/// `((B1 ⊓ B2) ⊔ C)` on ` ⊓ ` into the malformed operands `(B1` and
/// `B2) ⊔ C` → `unsupported fragment: class predicate ((B1)`. Soundness holds
/// (the decline surfaces `Unknown`, the factory falls back to the traditional
/// engine, which correctly answers inconsistent), but a real verdict was
/// expected and the reason string is garbage.
#[test]
fn qa_probe3_conjunctive_disjunct_is_inconsistent() -> Result<()> {
    let ont = fixture_qa_probe_conjunctive_disjunct();
    report_disjunction(&ont, "qa_probeC")?;
    assert_parity(&ont, false, "qa_probe3_conjunctive_disjunct")
}

/// §2 probe 4: binary union + `≤1` cardinality on the same ontology → the
/// cardinality guard (E22) must win: hyper returns `Unknown` with a non-empty
/// reason (never a union-only verdict); traditional decides the logical
/// verdict (inconsistent) and is asserted as the fallback.
#[test]
fn qa_probe4_union_plus_cardinality_is_unknown() -> Result<()> {
    let ont = fixture_qa_probe_union_plus_cardinality();
    report_disjunction(&ont, "qa_probeD")?;
    assert_unknown_contract(&ont, false, "qa_probe4_union_plus_cardinality")
}

/// §2 probe 5: union label on a **merged node** (`SameIndividual(a b)`) —
/// all members closed → both engines **inconsistent** (the split must not be
/// skipped across the merge); one member open → both engines **consistent**
/// (the merge must not create a false clash).
#[test]
fn qa_probe5_union_on_merged_node_decides_both_variants() -> Result<()> {
    let closed = fixture_qa_probe_union_on_merged_node_closed();
    report_disjunction(&closed, "qa_probeE_closed")?;
    assert_parity(&closed, false, "qa_probe5_merged_node_closed")?;
    let open = fixture_qa_probe_union_on_merged_node_open();
    report_disjunction(&open, "qa_probeE_open")?;
    assert_parity(&open, true, "qa_probe5_merged_node_open")
}

/// §2 probe 6: eight-member union — all closed → both engines
/// **inconsistent**; seven closed, `B8` open → both engines **consistent**.
/// Wall-clock reported (100 ms debug threshold).
#[test]
fn qa_probe6_eight_member_union_decides_both_variants() -> Result<()> {
    let closed = fixture_qa_probe_eight_member_union(true);
    report_disjunction(&closed, "qa_probeF8_closed")?;
    let start = Instant::now();
    let verdict = hyper_verdict(&closed)?;
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    println!(
        "[qa_probeF8_all_closed] hyper={} in {:.3} ms",
        verdict.label(),
        ms
    );
    assert_eq!(verdict, Verdict::Inconsistent, "[qa_probeF8 closed] hyper");
    assert!(
        !traditional_verdict(&closed)?,
        "[qa_probeF8 closed] traditional"
    );

    let open = fixture_qa_probe_eight_member_union(false);
    report_disjunction(&open, "qa_probeF8_open")?;
    let start = Instant::now();
    let verdict = hyper_verdict(&open)?;
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    println!(
        "[qa_probeF8_one_open] hyper={} in {:.3} ms",
        verdict.label(),
        ms
    );
    assert_eq!(verdict, Verdict::Consistent, "[qa_probeF8 open] hyper");
    assert!(traditional_verdict(&open)?, "[qa_probeF8 open] traditional");
    Ok(())
}

/// §2 probe 7a: **union split first, then clause choice point** — the ground
/// union splits on `a`, the chosen `P1` enters the 3-way disjunctive clause
/// `P1 ⊑ Q1 ⊔ Q2 ⊔ Q3` (all closed), so the engine must backtrack the union
/// split to open `P2` → must **terminate** consistent in both engines.
/// Wall-clock reported.
#[test]
fn qa_probe7a_union_split_then_clause_choice_terminates() -> Result<()> {
    let ont = fixture_qa_probe_deep_union_then_clause();
    report_disjunction(&ont, "qa_probeG1")?;
    let start = Instant::now();
    let verdict = hyper_verdict(&ont)?;
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    println!(
        "[qa_probeG1_union_then_clause] hyper={} in {:.3} ms",
        verdict.label(),
        ms
    );
    assert_eq!(verdict, Verdict::Consistent, "[qa_probeG1] hyper verdict");
    assert!(
        traditional_verdict(&ont)?,
        "[qa_probeG1] traditional verdict"
    );
    Ok(())
}

/// §2 probe 7b: **clause choice first, then union split** — the 3-way clause
/// `A ⊑ D1 ⊔ D2 ⊔ D3` branches on `i` first; picking `D1` (the only open
/// outer branch) seeds `(E1 ⊔ E2)` on the same node, which the pre-pass must
/// then split (`E1` closed → backtrack → `E2` open) → must **terminate**
/// consistent in both engines. Wall-clock reported.
#[test]
fn qa_probe7b_clause_choice_then_union_split_terminates() -> Result<()> {
    let ont = fixture_qa_probe_deep_clause_then_union();
    report_disjunction(&ont, "qa_probeG2")?;
    let start = Instant::now();
    let verdict = hyper_verdict(&ont)?;
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    println!(
        "[qa_probeG2_clause_then_union] hyper={} in {:.3} ms",
        verdict.label(),
        ms
    );
    assert_eq!(verdict, Verdict::Consistent, "[qa_probeG2] hyper verdict");
    assert!(
        traditional_verdict(&ont)?,
        "[qa_probeG2] traditional verdict"
    );
    Ok(())
}

// ── FINAL QA mirror probes (post-fix regression coverage) ───────────────────

/// Mirror probe A: the conjunctive-disjunct shape in the **open** direction —
/// `A ⊑ (B1 ⊓ B2) ⊔ C`, only `C ⊑ owl:Nothing`, `B1`/`B2` open, `A(i)`.
/// The top-level union must split into the conjunctive operand and `C`; `C`
/// clashes, so the engine must backtrack into `(B1 ⊓ B2)`, expand it into both
/// conjuncts and answer **consistent** — never `Unknown`, never over-declared
/// from the clashing plain disjunct. (Mirror of
/// `qa_probe3_conjunctive_disjunct`, which covers only the all-closed /
/// inconsistent direction of the same label shape.)
fn fixture_qa_probe_conjunctive_disjunct_open() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b1 = df.class_ce(format!("{EX}B1"));
    let b2 = df.class_ce(format!("{EX}B2"));
    let c = df.class_ce(format!("{EX}C"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a.clone(),
            df.union_of(vec![
                df.intersection_of(vec![b1.clone(), b2.clone()]),
                c.clone(),
            ]),
        ),
        df.sub_class_of(c, df.owl_nothing()),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// Mirror probe B: a **union nested inside a conjunctive disjunct**, two
/// levels down — `A ⊑ ((B1 ⊔ B2) ⊓ C) ⊔ D`, `A(i)`.
///
/// * `closed`: `C ⊑ owl:Nothing` **and** `D ⊑ owl:Nothing` → the
///   intersection operand dies on `C`, the plain disjunct dies on `D` →
///   logically **inconsistent**.
/// * `open`: only `D ⊑ owl:Nothing` → the intersection survives (`C` open,
///   then the inner `(B1 ⊔ B2)` splits with `B1` open) → logically
///   **consistent**.
///
/// The splitter must keep `((B1 ⊔ B2) ⊓ C)` as ONE operand of the outer `⊔`
/// (top-level operator `⊓` for `expand_label`), and the inner `(B1 ⊔ B2)`
/// must then reach the top-level union pre-pass as its own label.
fn fixture_qa_probe_union_inside_conjunctive_disjunct(c_closed: bool) -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b1 = df.class_ce(format!("{EX}B1"));
    let b2 = df.class_ce(format!("{EX}B2"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let i = df.named(format!("{EX}i"));
    let mut axioms = vec![
        df.sub_class_of(
            a.clone(),
            df.union_of(vec![
                df.intersection_of(vec![df.union_of(vec![b1, b2]), c.clone()]),
                d.clone(),
            ]),
        ),
        df.sub_class_of(d, df.owl_nothing()),
        df.class_assertion(a, i),
    ];
    if c_closed {
        axioms.push(df.sub_class_of(c, df.owl_nothing()));
    }
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    ont
}

/// Mirror probe A assertion: conjunctive disjunct with an open branch must be
/// decided **consistent** in both engines (no `Unknown`).
#[test]
fn qa_probe8_conjunctive_disjunct_open_branch_is_consistent() -> Result<()> {
    let ont = fixture_qa_probe_conjunctive_disjunct_open();
    report_disjunction(&ont, "qa_probeA_open")?;
    assert_parity(&ont, true, "qa_probe8_conjunctive_disjunct_open")
}

/// Mirror probe B assertion: union nested inside a conjunctive disjunct —
/// both variants decided in both engines (`closed` → inconsistent,
/// `open` → consistent). Wall-clock reported (100 ms debug threshold).
#[test]
fn qa_probe9_union_inside_conjunctive_disjunct_decides_both_variants() -> Result<()> {
    let closed = fixture_qa_probe_union_inside_conjunctive_disjunct(true);
    report_disjunction(&closed, "qa_probeB_closed")?;
    let start = Instant::now();
    let verdict = hyper_verdict(&closed)?;
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    println!(
        "[qa_probe9_closed] hyper={} in {:.3} ms",
        verdict.label(),
        ms
    );
    assert_eq!(
        verdict,
        Verdict::Inconsistent,
        "[qa_probe9 closed] hyper verdict"
    );
    assert!(
        !traditional_verdict(&closed)?,
        "[qa_probe9 closed] traditional verdict"
    );

    let open = fixture_qa_probe_union_inside_conjunctive_disjunct(false);
    report_disjunction(&open, "qa_probeB_open")?;
    let start = Instant::now();
    let verdict = hyper_verdict(&open)?;
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    println!("[qa_probe9_open] hyper={} in {:.3} ms", verdict.label(), ms);
    assert_eq!(
        verdict,
        Verdict::Consistent,
        "[qa_probe9 open] hyper verdict"
    );
    assert!(
        traditional_verdict(&open)?,
        "[qa_probe9 open] traditional verdict"
    );
    Ok(())
}

// ── §E25 — provably-unsatisfiable disjunct filter (soundness probes) ─────────
//
// E25 narrows the disjunctive scaling wall by discarding a **bare named
// class** disjunct whose *named-superclass closure* proves it equivalent to
// `owl:Nothing`. The filter must be sound (never drop a satisfiable disjunct)
// and conservative (never lose the decision). Every fixture below therefore
// asserts THREE things through `assert_parity`: hyper == traditional == the
// logical verdict, with no `Unknown`.

/// `A ⊑ d1 ⊔ … ⊔ dn` with `A(i)`; every name in `closed` additionally gets
/// `⊑ owl:Nothing`.
fn fixture_e25_union(disjuncts: &[&str], closed: &[&str]) -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let i = df.named(format!("{EX}i"));
    let operands: Vec<_> = disjuncts
        .iter()
        .map(|name| df.class_ce(format!("{EX}{name}")))
        .collect();
    let mut axioms = vec![df.sub_class_of(a.clone(), df.union_of(operands))];
    for name in closed {
        axioms.push(df.sub_class_of(df.class_ce(format!("{EX}{name}")), df.owl_nothing()));
    }
    axioms.push(df.class_assertion(a, i));
    let mut ontology = df.build_ontology(axioms);
    df.auto_declare(&mut ontology);
    ontology
}

/// Same shape, but the **first** disjunct is the complement `¬d0`. The names
/// listed in `closed` are still closed with `⊑ owl:Nothing` (including the
/// complemented one), which is exactly the case a `¬`-stripping filter would
/// get wrong: `¬B1` is satisfiable precisely *because* `B1` is empty.
fn fixture_e25_union_with_complement(disjuncts: &[&str], closed: &[&str]) -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let i = df.named(format!("{EX}i"));
    let mut operands = vec![df.complement_of(df.class_ce(format!("{EX}{}", disjuncts[0])))];
    operands.extend(
        disjuncts[1..]
            .iter()
            .map(|name| df.class_ce(format!("{EX}{name}"))),
    );
    let mut axioms = vec![df.sub_class_of(a.clone(), df.union_of(operands))];
    for name in closed {
        axioms.push(df.sub_class_of(df.class_ce(format!("{EX}{name}")), df.owl_nothing()));
    }
    axioms.push(df.class_assertion(a, i));
    let mut ontology = df.build_ontology(axioms);
    df.auto_declare(&mut ontology);
    ontology
}

/// Debug witness that the E25 filter fired on **both** encodings of the same
/// n-ary union (the explicit disjunctive clause *and* the union label): if
/// either encoding still offered the closed disjunct first, that branch would
/// clash and force a backtrack, i.e. `checks > 0`.
#[cfg(debug_assertions)]
fn assert_filtered_without_backtracking(ont: &Ontology, label: &str) {
    let (result, checks) =
        dual_run_checks_for_consistency(ont).expect("hyper run under the test bridge");
    assert!(
        matches!(result, HyperResult::Satisfiable(_)),
        "[{label}] instrumented run: expected Satisfiable, got {result:?}"
    );
    assert_eq!(
        checks, 0,
        "[{label}] expected zero backtracks — the closed disjunct must be filtered \
         before a choice point is created"
    );
    println!("[{label}] dual-run checks {checks}");
}

/// Brief §2.1a + §2.3 (one-survivor fast path): `A ⊑ B1 ⊔ B2 ⊔ B3` with two
/// provably-empty operands (`B1`, `B2 ⊑ ⊥`) and `B3` open must decide
/// **consistent**, and the single survivor must be applied with **no**
/// backtracking (no time spent on the discarded branches).
#[test]
fn e25_two_closed_disjuncts_one_open_is_consistent_without_backtracking() -> Result<()> {
    let ont = fixture_e25_union(&["B1", "B2", "B3"], &["B1", "B2"]);
    report_disjunction(&ont, "e25_one_survivor")?;
    assert_parity(&ont, true, "e25_two_closed_disjuncts_one_open")?;
    #[cfg(debug_assertions)]
    assert_filtered_without_backtracking(&ont, "e25_two_closed_disjuncts_one_open");
    Ok(())
}

/// Brief §2.1b: the same 3-way union with **all three** operands closed is
/// logically **inconsistent** — a disjunction with no viable disjunct is
/// false, so the activation must be a real clash, not `Unknown`.
#[test]
fn e25_all_three_closed_disjuncts_is_inconsistent() -> Result<()> {
    let ont = fixture_e25_union(&["B1", "B2", "B3"], &["B1", "B2", "B3"]);
    report_disjunction(&ont, "e25_zero_survivor")?;
    assert_parity(&ont, false, "e25_all_three_closed_disjuncts")
}

/// Brief §2.1c: emptiness reached only through a **named chain**
/// (`B1 ⊑ D`, `D ⊑ E`, `E ⊑ ⊥`) must still be in the closure, so `B1` is
/// filtered and the run decides **consistent** with no backtrack.
#[test]
fn e25_named_chain_closed_disjunct_is_filtered() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b1 = df.class_ce(format!("{EX}B1"));
    let b2 = df.class_ce(format!("{EX}B2"));
    let d = df.class_ce(format!("{EX}D"));
    let e = df.class_ce(format!("{EX}E"));
    let i = df.named(format!("{EX}i"));
    let mut ontology = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b1.clone(), b2])),
        df.sub_class_of(b1, d.clone()),
        df.sub_class_of(d, e.clone()),
        df.sub_class_of(e, df.owl_nothing()),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ontology);

    assert_parity(&ontology, true, "e25_named_chain_closed_disjunct")?;
    #[cfg(debug_assertions)]
    assert_filtered_without_backtracking(&ontology, "e25_named_chain_closed_disjunct");
    Ok(())
}

/// Brief §2.1d: emptiness that needs a **GCI** (`B1 ⊓ E ⊑ ⊥`) must NOT put
/// `B1` in the filter set — `B1` is satisfiable on its own, and with `E(i)`
/// present the first branch really does clash. The engine must therefore
/// backtrack (the filter must leave `B1` in place) and still decide
/// **consistent** through `B2`.
#[test]
fn e25_gci_only_closed_disjunct_is_not_filtered() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b1 = df.class_ce(format!("{EX}B1"));
    let b2 = df.class_ce(format!("{EX}B2"));
    let e = df.class_ce(format!("{EX}E"));
    let i = df.named(format!("{EX}i"));
    let mut ontology = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b1.clone(), b2])),
        df.sub_class_of(df.intersection_of(vec![b1, e.clone()]), df.owl_nothing()),
        df.class_assertion(a, i.clone()),
        df.class_assertion(e, i),
    ]);
    df.auto_declare(&mut ontology);

    assert_parity(&ontology, true, "e25_gci_only_closed_disjunct")?;
    #[cfg(debug_assertions)]
    {
        let (result, checks) =
            dual_run_checks_for_consistency(&ontology).expect("hyper run under the test bridge");
        assert!(
            matches!(result, HyperResult::Satisfiable(_)),
            "[e25_gci_only_closed_disjunct] instrumented run: {result:?}"
        );
        assert!(
            checks > 0,
            "[e25_gci_only_closed_disjunct] B1 must NOT be filtered: selecting it has \
             to clash and backtrack, so the dual-run comparison count must be > 0"
        );
        println!("[e25_gci_only_closed_disjunct] dual-run checks {checks}");
    }
    Ok(())
}

/// Brief §2.1e: a disjunct under a **complement** (`A ⊑ ¬B1 ⊔ …`) must never
/// be filtered even when the complemented class is provably empty — `¬B1` is
/// satisfiable exactly *because* `B1` is empty. Both the binary (union-label
/// only) and the ternary (union label + explicit disjunctive clause) shapes
/// are checked; a filter that stripped the `¬` would turn the zero-survivor
/// clash on and make these inconsistent.
#[test]
fn e25_complement_disjunct_is_never_filtered() -> Result<()> {
    let binary = fixture_e25_union_with_complement(&["B1", "B2"], &["B1", "B2"]);
    report_disjunction(&binary, "e25_complement_binary")?;
    assert_parity(&binary, true, "e25_complement_binary")?;
    #[cfg(debug_assertions)]
    assert_filtered_without_backtracking(&binary, "e25_complement_binary");

    let ternary = fixture_e25_union_with_complement(&["B1", "B2", "B3"], &["B1", "B2", "B3"]);
    report_disjunction(&ternary, "e25_complement_ternary")?;
    assert_parity(&ternary, true, "e25_complement_ternary")?;
    #[cfg(debug_assertions)]
    assert_filtered_without_backtracking(&ternary, "e25_complement_ternary");
    Ok(())
}

/// Brief §2.1f: `owl:Nothing` **as a union operand** is itself provably empty
/// and must be filtered (the open sibling keeps the fixture consistent); the
/// all-empty variant (`Nothing ⊔ B2` with `B2 ⊑ ⊥`) must be a decided
/// **inconsistent**, never `Unknown`.
#[test]
fn e25_nothing_operand_is_filtered_and_all_empty_union_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b2 = df.class_ce(format!("{EX}B2"));
    let i = df.named(format!("{EX}i"));

    let mut open = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![df.owl_nothing(), b2.clone()])),
        df.class_assertion(a.clone(), i.clone()),
    ]);
    df.auto_declare(&mut open);
    assert_parity(&open, true, "e25_nothing_operand_open_sibling")?;
    #[cfg(debug_assertions)]
    assert_filtered_without_backtracking(&open, "e25_nothing_operand_open_sibling");

    let mut closed = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![df.owl_nothing(), b2.clone()])),
        df.sub_class_of(b2, df.owl_nothing()),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut closed);
    assert_parity(&closed, false, "e25_nothing_operand_all_empty")?;
    Ok(())
}

/// Brief §2.4 (duplicate encoding): `A ⊑ B1 ⊔ B2 ⊔ B3` with exactly **one**
/// unsatisfiable operand is carried by *two* encodings — the explicit
/// disjunctive clause and the union label. Both must filter `B1`, so the
/// verdict matches the traditional engine, and neither encoding may produce a
/// different answer (witnessed by zero backtracks: an unfiltered encoding
/// would try `B1` first, clash, and force at least one comparison). The
/// binary union (union-label encoding only) is checked alongside the ternary
/// one (both encodings) for the same reason.
#[test]
fn e25_single_closed_disjunct_agrees_across_both_encodings() -> Result<()> {
    let ternary = fixture_e25_union(&["B1", "B2", "B3"], &["B1"]);
    report_disjunction(&ternary, "e25_dup_encoding_ternary")?;
    assert_parity(&ternary, true, "e25_single_closed_disjunct_ternary")?;
    #[cfg(debug_assertions)]
    assert_filtered_without_backtracking(&ternary, "e25_single_closed_disjunct_ternary");

    let binary = fixture_e25_union(&["B1", "B2"], &["B1"]);
    report_disjunction(&binary, "e25_dup_encoding_binary")?;
    assert_parity(&binary, true, "e25_single_closed_disjunct_binary")?;
    #[cfg(debug_assertions)]
    assert_filtered_without_backtracking(&binary, "e25_single_closed_disjunct_binary");
    Ok(())
}

// ── §E23 — per-disjunct forward clauses: verdict matrix + adversarial ────────
//
// Independent QA of the E23 fix (all-named `⊔` in subclass / equivalence /
// `DisjointClasses` position → one grounded forward clause per disjunct, plus
// matching `concept_unfolding_rules` / `DisjointnessMap` entries for the
// traditional engine). Rows marked **report** are deliberately not asserted:
// the brief asks for the observed hyper / traditional / logical triple, and
// the traditional engine is a known-wrong oracle on some of these shapes.

/// Report-only matrix row: prints `hyper` / `traditional` / `logical` and
/// returns the hyper verdict. Never asserts — used where the brief asks to
/// *report* (fragment declines and known-wrong traditional fallbacks).
fn report_e23_row(ont: &Ontology, logical: bool, label: &str) -> Result<Verdict> {
    let hyper = hyper_verdict(ont)?;
    let traditional = traditional_verdict(ont)?;
    println!(
        "[{label}] hyper={} traditional={} logical_expectation={} (report-only)",
        hyper.label(),
        traditional,
        if logical {
            "consistent"
        } else {
            "inconsistent"
        },
    );
    Ok(hyper)
}

/// `DisjointClasses(B ⊔ C, D)`, `B(a)` **only** — logically consistent: `a`
/// lands in the union, so it simply must not be in `D`, and no `D` fact
/// exists. The per-disjunct constraints must not over-fire.
#[test]
fn e23_disjoint_union_operand_single_member_stays_consistent() -> Result<()> {
    let df = DF::new();
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.disjoint_classes(vec![df.union_of(vec![b.clone(), c]), d.clone()]),
        df.class_assertion(b, a),
    ]);
    df.auto_declare(&mut ont);
    report_disjunction(&ont, "e23_disjoint_single_member")?;
    assert_parity(&ont, true, "e23_disjoint_union_operand_single_member")
}

/// Nested shape: `(B ⊔ C ⊔ D) ⊑ E`, `A ⊑ B ⊔ C ⊔ D`, `A(a)`, `¬E(a)` —
/// logically inconsistent. The nested union subclass is a *guarded*
/// disjunctive clause (`B ∨ C ∨ D :- A`), so the engine has to pick a disjunct
/// and then fire the per-disjunct `⊑ E` clause.
#[test]
fn e23_nested_union_subclass_chain_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let e = df.class_ce(format!("{EX}E"));
    let i = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            df.union_of(vec![b.clone(), c.clone(), d.clone()]),
            e.clone(),
        ),
        df.sub_class_of(
            a_cls.clone(),
            df.union_of(vec![b.clone(), c.clone(), d.clone()]),
        ),
        df.class_assertion(a_cls, i.clone()),
        df.class_assertion(df.complement_of(e), i),
    ]);
    df.auto_declare(&mut ont);
    report_disjunction(&ont, "e23_nested")?;
    assert_parity(&ont, false, "e23_nested_union_subclass_chain")
}

/// 4-operand union subclass `(B ⊔ C ⊔ D ⊔ F) ⊑ E` — three variants, each
/// reported *and* asserted: (a) one member asserted only → consistent;
/// (b) one member asserted + `¬E(a)` → inconsistent; (c) one member closed with
/// `⊑ owl:Nothing`, another asserted, `¬E(a)` → inconsistent (the closed
/// member must be filtered, not chosen, and the surviving member still fires
/// `⊑ E`).
#[test]
fn e23_four_operand_union_subclass_decides_all_variants() -> Result<()> {
    let df = DF::new();
    let cls = |n: &str| df.class_ce(format!("{EX}{n}"));
    let (b, c, d, f, e) = (cls("B"), cls("C"), cls("D"), cls("F"), cls("E"));
    let a = df.named(format!("{EX}a"));

    // (a) control: one member asserted, no negative E fact.
    let mut control = df.build_ontology(vec![
        df.sub_class_of(
            df.union_of(vec![b.clone(), c.clone(), d.clone(), f.clone()]),
            e.clone(),
        ),
        df.class_assertion(b.clone(), a.clone()),
    ]);
    df.auto_declare(&mut control);
    report_e23_row(&control, true, "e23_four_operand_control")?;
    assert_parity(&control, true, "e23_four_operand_control")?;

    // (b) one member asserted + ¬E(a).
    let mut closed = df.build_ontology(vec![
        df.sub_class_of(
            df.union_of(vec![b.clone(), c.clone(), d.clone(), f.clone()]),
            e.clone(),
        ),
        df.class_assertion(b.clone(), a.clone()),
        df.class_assertion(df.complement_of(e.clone()), a.clone()),
    ]);
    df.auto_declare(&mut closed);
    report_e23_row(&closed, false, "e23_four_operand_closed")?;
    assert_parity(&closed, false, "e23_four_operand_closed")?;

    // (c) one member provably empty, a different member asserted, ¬E(a).
    let mut one_empty = df.build_ontology(vec![
        df.sub_class_of(
            df.union_of(vec![b.clone(), c.clone(), d.clone(), f.clone()]),
            e.clone(),
        ),
        df.sub_class_of(b, df.owl_nothing()),
        df.class_assertion(c, a.clone()),
        df.class_assertion(df.complement_of(e), a),
    ]);
    df.auto_declare(&mut one_empty);
    report_e23_row(&one_empty, false, "e23_four_operand_one_empty")?;
    assert_parity(&one_empty, false, "e23_four_operand_one_empty")
}

/// Fragment contract for a **complex** operand: the per-disjunct rewrite
/// requires every operand to be a named class, so
/// `(B ⊔ C ⊔ ∃R.C) ⊑ E` must keep the declinable ungrounded shape and the
/// hyper engine must answer `Unknown`. The traditional verdict is reported
/// only (known-wrong oracle on this shape).
#[test]
fn e23_complex_operand_ternary_union_is_fragment_declined() -> Result<()> {
    let df = DF::new();
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let e = df.class_ce(format!("{EX}E"));
    let r = df.obj_prop(format!("{EX}R"));
    let d = df.class_ce(format!("{EX}D"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            df.union_of(vec![b.clone(), c, df.some_values_from(r, d)]),
            e.clone(),
        ),
        df.class_assertion(b, a.clone()),
        df.class_assertion(df.complement_of(e), a),
    ]);
    df.auto_declare(&mut ont);
    assert_unknown_report_traditional(&ont, false, "e23_complex_operand_ternary")
}

/// Fragment contract for the **binary** complex-operand shape
/// `(B ⊔ ∃R.C) ⊑ E` with `B(a)`, `¬E(a)`. The brief expects a fragment
/// decline (`Unknown`); the shape actually falls through to a body-position
/// union pseudo-atom the matcher evaluates per disjunct, so hyper **decides**
/// `inconsistent` (sound — the brief's `Unknown` expectation is not met, which
/// is reported as a contract deviation, not a defect). The traditional verdict
/// is reported only: it answers `consistent`, which is wrong here.
#[test]
fn e23_complex_operand_binary_union_fragment_contract_reported() -> Result<()> {
    let df = DF::new();
    let b = df.class_ce(format!("{EX}B"));
    let e = df.class_ce(format!("{EX}E"));
    let r = df.obj_prop(format!("{EX}R"));
    let d = df.class_ce(format!("{EX}D"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            df.union_of(vec![b.clone(), df.some_values_from(r, d)]),
            e.clone(),
        ),
        df.class_assertion(b, a.clone()),
        df.class_assertion(df.complement_of(e), a),
    ]);
    df.auto_declare(&mut ont);
    let hyper = report_e23_row(&ont, false, "e23_complex_operand_binary")?;
    // Soundness floor regardless of the fragment contract: the hyper engine
    // must never answer `consistent` on this logically inconsistent fixture.
    assert_eq!(
        hyper,
        Verdict::Inconsistent,
        "[e23_complex_operand_binary] hyper must not answer consistent on an \
         inconsistent ontology (expected Unknown per the brief, observed a sound decision)"
    );
    Ok(())
}

/// Binary union in subclass position with the **second** disjunct asserted:
/// `(B ⊔ C) ⊑ E`, `C(a)`, `¬E(a)` — logically inconsistent, and it exercises
/// the `C ⊑ E` per-disjunct clause (the shipped fragment test only asserts the
/// first disjunct `B(a)`).
#[test]
fn e23_binary_subclass_union_second_disjunct_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let e = df.class_ce(format!("{EX}E"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(df.union_of(vec![b, c.clone()]), e.clone()),
        df.class_assertion(c, a.clone()),
        df.class_assertion(df.complement_of(e), a),
    ]);
    df.auto_declare(&mut ont);
    report_disjunction(&ont, "e23_binary_second_disjunct")?;
    assert_parity(&ont, false, "e23_binary_union_second_disjunct")
}

/// Equivalence with three named members where one member is itself a union:
/// `EquivalentClasses(A, B, C ⊔ D)`, `C(a)`, `¬B(a)` — logically
/// inconsistent (`C(a)` → `C ⊔ D(a)` → `A(a)` → `B(a)`), because pairwise
/// equivalence gives `A ≡ B`. Asserted in both engines.
#[test]
fn e23_equivalence_with_union_member_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let i = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.equivalent_classes(vec![
            a_cls.clone(),
            b.clone(),
            df.union_of(vec![c.clone(), d]),
        ]),
        df.class_assertion(c, i.clone()),
        df.class_assertion(df.complement_of(b), i),
    ]);
    df.auto_declare(&mut ont);
    report_disjunction(&ont, "e23_equiv_union_member")?;
    assert_parity(&ont, false, "e23_equiv_union_member")
}

/// Equivalence reverse direction: `A ≡ B ⊔ C ⊔ D`, `A(a)`, with
/// `B`, `C`, `D` all below `owl:Nothing`. Logically **inconsistent**: the
/// guarded `A ⊑ B ⊔ C ⊔ D` clause forces one disjunct, but every disjunct is
/// empty. This pins the direction the shipped `B ⊑ A` fixture does not
/// exercise.
#[test]
fn e23_equivalence_reverse_direction_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let i = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.equivalent_classes(vec![
            a_cls.clone(),
            df.union_of(vec![b.clone(), c.clone(), d.clone()]),
        ]),
        df.sub_class_of(b, df.owl_nothing()),
        df.sub_class_of(c, df.owl_nothing()),
        df.sub_class_of(d, df.owl_nothing()),
        df.class_assertion(a_cls, i),
    ]);
    df.auto_declare(&mut ont);
    report_disjunction(&ont, "e23_equiv_reverse")?;
    assert_parity(&ont, false, "e23_equivalence_reverse_direction")
}

/// Regression (over-derivation guard): `B ⊑ E`, `(B ⊔ C) ⊑ F`,
/// `E ⊑ ⊥`, `B(a)` — logically **inconsistent** (`B(a)` → `E(a)` → `⊥`), and
/// the per-disjunct `C ⊑ F` clause must not turn `C` into a subclass of `E`.
#[test]
fn e23_union_member_superclass_elsewhere_still_inconsistent() -> Result<()> {
    let df = DF::new();
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let e = df.class_ce(format!("{EX}E"));
    let f = df.class_ce(format!("{EX}F"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(b.clone(), e.clone()),
        df.sub_class_of(df.union_of(vec![b.clone(), c]), f),
        df.sub_class_of(e, df.owl_nothing()),
        df.class_assertion(b, a),
    ]);
    df.auto_declare(&mut ont);
    report_disjunction(&ont, "e23_shared_superclass")?;
    assert_parity(&ont, false, "e23_union_member_superclass_elsewhere")
}

/// Over-derivation probe: the same TBox but the *other* union member asserted
/// (`C(a)` instead of `B(a)`). Logically **consistent** — `B` is empty via
/// `B ⊑ E ⊑ ⊥`, but nothing derives `C ⊑ E`, so `C(a)` must not reach `⊥`.
/// A per-disjunct rule that wrongly broadcast `E` to every union member would
/// answer inconsistent here.
#[test]
fn e23_per_disjunct_rules_do_not_over_derive() -> Result<()> {
    let df = DF::new();
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let e = df.class_ce(format!("{EX}E"));
    let f = df.class_ce(format!("{EX}F"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(b.clone(), e.clone()),
        df.sub_class_of(df.union_of(vec![b.clone(), c.clone()]), f),
        df.sub_class_of(e.clone(), df.owl_nothing()),
        df.class_assertion(c, a),
    ]);
    df.auto_declare(&mut ont);
    assert_parity(&ont, true, "e23_no_over_derivation_consistent")?;

    // Direct entailment check through the OWL API surface: `C ⊑ E` must NOT
    // follow from `B ⊑ E`, `(B ⊔ C) ⊑ F`, `E ⊑ ⊥`.
    let onto_ref = df.onto_ref(ont);
    let factory = TableauReasonerFactory;
    let api = factory.create_reasoner(&onto_ref, &OWLReasonerConfiguration::default())?;
    let c_sub_e = df.sub_class_of(df.class_ce(format!("{EX}C")), e);
    let entailed = api.is_entailed(&c_sub_e)?;
    println!(
        "[e23_no_over_derivation] is_entailed(C ⊑ E)={} (must be false)",
        entailed
    );
    assert!(
        !entailed,
        "C ⊑ E must not be entailed — that would be an over-deriving per-disjunct rule"
    );
    Ok(())
}

/// Cycle / termination regression: `A ≡ B ⊔ C`, `B ⊑ A`, `C ⊑ A`, `A(a)` —
/// logically **consistent** and the run must terminate (the equivalence adds
/// `B ⊑ A` / `C ⊑ A` unfolding rules while the TBox already asserts them).
#[test]
fn e23_cyclic_equivalence_union_terminates_consistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let i = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.equivalent_classes(vec![a_cls.clone(), df.union_of(vec![b.clone(), c.clone()])]),
        df.sub_class_of(b.clone(), a_cls.clone()),
        df.sub_class_of(c.clone(), a_cls.clone()),
        df.class_assertion(a_cls, i),
    ]);
    df.auto_declare(&mut ont);
    let start = Instant::now();
    report_e23_row(&ont, true, "e23_cycle")?;
    assert_parity(&ont, true, "e23_cyclic_equivalence_union")?;
    println!(
        "[e23_cycle] both engines decided in {:.3} ms",
        start.elapsed().as_secs_f64() * 1000.0
    );
    Ok(())
}

/// Removed-unsound-coverage-clause probe 1: `DisjointClasses(B ⊔ C, D)`,
/// `B(a)`, `C ⊑ ⊥` — logically **consistent** (`a ∈ B ⊔ C`, `a ∉ D`; `C` being
/// empty constrains nothing). The old coverage disjunction
/// `B(x) ∨ C(x)` was *not* implied by disjointness and is gone; both engines
/// are reported.
#[test]
fn e23_disjoint_union_no_coverage_entailment() -> Result<()> {
    let df = DF::new();
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.disjoint_classes(vec![df.union_of(vec![b.clone(), c.clone()]), d.clone()]),
        df.class_assertion(b, a),
        df.sub_class_of(c, df.owl_nothing()),
    ]);
    df.auto_declare(&mut ont);
    report_disjunction(&ont, "e23_disjoint_no_coverage")?;
    report_e23_row(&ont, true, "e23_disjoint_no_coverage")?;
    Ok(())
}

/// Removed-unsound-coverage-clause probe 2 — the shape **only** the removed
/// clause could have decided: `DisjointClasses(B ⊔ C, D)`, `D(a)` and nothing
/// else. Logically **consistent** (disjointness only forbids `a` from being in
/// `B ⊔ C`; it does not force every individual into the union). The old
/// unconditional `B(x) ∨ C(x)` coverage clause would have made `a` a member of
/// `B ⊔ C` and then clashed with `D(a)` → `inconsistent`. Both engines must
/// answer `consistent`; the traditional verdict is asserted here precisely so
/// a regression that reinstates the coverage clause fails.
#[test]
fn e23_disjoint_union_coverage_clause_shape_stays_consistent() -> Result<()> {
    let df = DF::new();
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.disjoint_classes(vec![df.union_of(vec![b, c]), d.clone()]),
        df.class_assertion(d, a),
    ]);
    df.auto_declare(&mut ont);
    report_disjunction(&ont, "e23_coverage_shape")?;
    report_e23_row(&ont, true, "e23_coverage_shape_report")?;
    assert_parity(&ont, true, "e23_disjoint_union_coverage_shape")
}
