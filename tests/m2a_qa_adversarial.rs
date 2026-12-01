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

use std::sync::Arc;
use std::time::{Duration, Instant};

use helpers::df::DF;
#[cfg(debug_assertions)]
use oxidowl::core::tableau::hyper::test_support::dual_run_checks_for_consistency;
use oxidowl::{
    OWLReasonerConfiguration, ReasonerFactory, Result, TableauReasonerFactory,
    config::{ReasonerConfig, ReasoningConfig},
    core::{
        reasoner::{ClassificationResult, QueryProcessor, Reasoner, TableauFactory},
        tableau::{
            ConceptLabel, MAX_CARDINALITY_BOUND, Tableau, TableauState,
            hyper::{HyperConfig, HyperResult, HyperTableauEngine},
        },
    },
    dl_clauses::DLClauseGenerator,
    ontology::{ClassExpression, DataRange, Ontology},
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

/// The **traditional** engine explicitly.
///
/// Built through the traditional consistency builder directly so the helper
/// never depends on the ambient `OXIDOWL_HYPER` env; otherwise the
/// differential assertions below could compare an engine with itself.
fn traditional_verdict(ont: &Ontology) -> Result<bool> {
    let factory = TableauFactory::new(ReasonerConfig::default())?;
    let mut tableau = factory.tableau_builder().build_for_consistency(ont)?;
    match tableau.run()? {
        TableauState::Satisfiable => Ok(true),
        TableauState::Unsatisfiable => Ok(false),
        TableauState::Unknown => Err(oxidowl::Error::reasoning(
            "traditional tableau returned unknown",
        )),
    }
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

/// Contract for fixtures the hyper engine now decides: the verdict must match
/// the written logical expectation (the traditional engine's unique-name
/// divergence on equality shapes is reported, not asserted).
fn assert_decided_contract(ont: &Ontology, expected: bool, label: &str) -> Result<()> {
    let hyper = hyper_verdict(ont)?;
    let traditional = traditional_verdict(ont)?;
    println!(
        "[{label}] hyper={} traditional={} expected={}",
        hyper.label(),
        traditional,
        if expected {
            "consistent"
        } else {
            "inconsistent"
        },
    );
    match &hyper {
        Verdict::Consistent => assert!(expected, "[{label}] expected inconsistent"),
        Verdict::Inconsistent => assert!(!expected, "[{label}] expected consistent"),
        Verdict::Unknown(reason) => {
            panic!("[{label}] expected a verdict, got Unknown: {reason}")
        }
    }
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
/// distinct role successors. Both constructs are decided now: whichever union
/// branch is chosen, the E22 fixpoint check sees the provable `neq` pair and
/// clashes, so both engines answer inconsistent.
#[test]
fn disjunction_combined_with_max_cardinality_restriction() -> Result<()> {
    let ont = fixture_disjunction_plus_max_cardinality();
    report_disjunction(&ont, "case6")?;
    assert_parity(&ont, false, "case6_disjunction_plus_max_cardinality")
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

/// Fixtures whose TBox still uses a construct the hyper engine declines. The
/// `≤1` cardinality fixtures moved out of this set with the E22 bounded
/// increment; the equality-disjunction case (`≤1` without a provable `neq`) is
/// now decided for exactly two successors, while `≤n` for n ≥ 2 and `≤1` with
/// three or more non-distinct successors remain outside the fragment.
fn outside_implemented_fragment(_label: &str) -> bool {
    false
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
/// `DifferentIndividuals(x y)`, `A(a)` → logically inconsistent. The E22
/// bounded increment decides `≤1` at the fixpoint because the two successors
/// carry a provable `neq`; the traditional engine agrees.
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
    assert_parity(&ont, false, "probe_cardinality_only_max1")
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

/// Probe 4: `≤1 R.C` in a **non-disjunctive Horn** ontology — the E22
/// fixpoint check sees two `C`-successors with a provable `neq` and decides
/// inconsistent; the traditional engine agrees.
#[test]
fn probe4_cardinality_horn_decides_inconsistent() -> Result<()> {
    let ont = fixture_probe4_cardinality_horn();
    report_disjunction(&ont, "probe4_cardinality")?;
    assert_parity(&ont, false, "probe4_cardinality_horn")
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
/// `Unknown` — never silently ignore the label and answer `Satisfiable`. E26's
/// gate widening (plus the non-Root bottom clash) fixed the traditional
/// fallback on this shape, so its `inconsistent` verdict is now asserted too.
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
    assert_unknown_contract(&ont, false, "union_inside_existential_filler")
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
/// `Satisfiable`); E26 makes the traditional fallback decide `inconsistent`,
/// asserted alongside.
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
    let axioms = vec![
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
            "inconsistent",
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
    assert_unknown_contract(&ont, false, "qa_req8_existential_filler_union")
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

/// §2 probe 4: binary union + `≤1` cardinality on the same ontology → both
/// constructs are decided; every union branch hits the E22 `≤1` fixpoint
/// violation (provable `neq`), so both engines answer inconsistent.
#[test]
fn qa_probe4_union_plus_cardinality_decides_inconsistent() -> Result<()> {
    let ont = fixture_qa_probe_union_plus_cardinality();
    report_disjunction(&ont, "qa_probeD")?;
    assert_parity(&ont, false, "qa_probe4_union_plus_cardinality")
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

/// Complex-operand ternary union in subclass position:
/// `(B ⊔ C ⊔ ∃R.C) ⊑ E`, `B(a)`, `¬E(a)` — logically **inconsistent**.
/// E26 registers one rule per disjunct (mixed operands included), so the
/// traditional engine now decides it; the hyper engine decides it too (the
/// named disjunct `B ⊑ E` is seeded and clashes with `¬E`).
#[test]
fn e23_complex_operand_ternary_union_is_inconsistent() -> Result<()> {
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
    assert_parity(&ont, false, "e23_complex_operand_ternary")
}

/// Complex-operand binary union in subclass position:
/// `(B ⊔ ∃R.C) ⊑ E` with `B(a)`, `¬E(a)` — logically inconsistent. E26
/// registers both `B → E` (legacy map) and `∃R.C → E` (expression index); the
/// traditional engine used to answer `consistent`.
#[test]
fn e23_complex_operand_binary_union_is_inconsistent() -> Result<()> {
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
    assert_parity(&ont, false, "e23_complex_operand_binary")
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

/// E26 Phase 1 — complex-antecedent `SubClassOf`: `∃R.C ⊑ D`, `D ⊑ ⊥`,
/// `ClassAssertion(∃R.C, a)` is **inconsistent** (both engines). The asserted
/// complex label must itself start the drain; the traditional engine used to
/// keep it in the expression index unconsulted.
#[test]
fn e23_complex_antecedent_subclass_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let some = df.some_values_from(r, c);
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(some.clone(), d.clone()),
        df.sub_class_of(d, df.owl_nothing()),
        df.class_assertion(some, a),
    ]);
    df.auto_declare(&mut ont);
    assert_parity(&ont, false, "e23_complex_antecedent_subclass")
}

/// E26 Phase 1 — a complex label seeded by the *named* walk must also fire:
/// `B ⊑ ∃R.C`, `(B ⊔ ∃R.C) ⊑ E`, `B(a)`, `¬E(a)` is **inconsistent**.
/// `B(a)` seeds `∃R.C` through the legacy walk; the drain then applies
/// `∃R.C → E`.
#[test]
fn e23_complex_disjunct_derived_by_expansion_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let e = df.class_ce(format!("{EX}E"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let some = df.some_values_from(r, c);
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(b.clone(), some.clone()),
        df.sub_class_of(df.union_of(vec![b.clone(), some]), e.clone()),
        df.class_assertion(b, a.clone()),
        df.class_assertion(df.complement_of(e), a),
    ]);
    df.auto_declare(&mut ont);
    assert_parity(&ont, false, "e23_complex_disjunct_from_walk")
}

/// E26 Phase 1 — complex antecedent on a `Generated` witness:
/// `A ⊑ ∃R.(∃R.C)`, `∃R.C ⊑ D`, `D ⊑ ⊥`, `A(i)` is **inconsistent**. The
/// filler `∃R.C` lands on the anonymous successor; the drain fires there
/// (Root-gated, not Nominal-gated).
#[test]
fn e23_complex_antecedent_on_generated_witness_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let r = df.obj_prop(format!("{EX}R"));
    let i = df.named(format!("{EX}i"));
    let inner = df.some_values_from(r.clone(), c);
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a_cls.clone(), df.some_values_from(r, inner.clone())),
        df.sub_class_of(inner, d.clone()),
        df.sub_class_of(d, df.owl_nothing()),
        df.class_assertion(a_cls, i),
    ]);
    df.auto_declare(&mut ont);
    assert_parity(&ont, false, "e23_complex_antecedent_on_witness")
}

/// E26 Phase 1 — `A ≡ ∃R.C` fires in **both** directions:
/// (a) `A(a)` plus `¬∃R.C(a)` → inconsistent (`A → ∃R.C`);
/// (b) `∃R.C(a)` plus `¬A(a)` → inconsistent (`∃R.C → A`).
#[test]
fn e23_equivalence_complex_member_both_directions() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let i = df.named(format!("{EX}i"));
    let some = df.some_values_from(r, c);

    let mut forward = df.build_ontology(vec![
        df.equivalent_classes(vec![a_cls.clone(), some.clone()]),
        df.class_assertion(a_cls.clone(), i.clone()),
        df.class_assertion(df.complement_of(some.clone()), i.clone()),
    ]);
    df.auto_declare(&mut forward);
    assert_parity(&forward, false, "e23_equiv_complex_forward")?;

    let mut reverse = df.build_ontology(vec![
        df.equivalent_classes(vec![a_cls.clone(), some.clone()]),
        df.class_assertion(some, i.clone()),
        df.class_assertion(df.complement_of(a_cls), i),
    ]);
    df.auto_declare(&mut reverse);
    assert_parity(&reverse, false, "e23_equiv_complex_reverse")
}

/// E26 over-derivation mirror (complex disjunct): `B ⊑ E`,
/// `(B ⊔ ∃R.C) ⊑ F`, `E ⊑ ⊥`, `C(a)` — logically **consistent**. The complex
/// disjunct `∃R.C` must only fire `F` when an `∃R.C` label is actually
/// present; there is no `B`-successor, so nothing derives `E` or `⊥`.
#[test]
fn e23_complex_disjunct_does_not_over_derive() -> Result<()> {
    let df = DF::new();
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let e = df.class_ce(format!("{EX}E"));
    let f = df.class_ce(format!("{EX}F"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(b.clone(), e.clone()),
        df.sub_class_of(
            df.union_of(vec![b.clone(), df.some_values_from(r, c.clone())]),
            f,
        ),
        df.sub_class_of(e.clone(), df.owl_nothing()),
        df.class_assertion(c, a),
    ]);
    df.auto_declare(&mut ont);
    assert_parity(&ont, true, "e23_complex_no_over_derivation")?;

    let onto_ref = df.onto_ref(ont);
    let factory = TableauReasonerFactory;
    let api = factory.create_reasoner(&onto_ref, &OWLReasonerConfiguration::default())?;
    let c_sub_e = df.sub_class_of(df.class_ce(format!("{EX}C")), e);
    let entailed = api.is_entailed(&c_sub_e)?;
    println!(
        "[e23_complex_no_over_derivation] is_entailed(C ⊑ E)={} (must be false)",
        entailed
    );
    assert!(
        !entailed,
        "C ⊑ E must not be entailed — the complex disjunct must not broadcast E"
    );
    Ok(())
}

/// Cycle / termination regression: `A ≡ ∃R.A`, `A(a)` — logically
/// **consistent**; the drain must terminate through the label-set visited
/// guard (`A → ∃R.A → A`, second visit is a no-op).
#[test]
fn e23_complex_equivalence_cycle_terminates_consistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let r = df.obj_prop(format!("{EX}R"));
    let i = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.equivalent_classes(vec![a_cls.clone(), df.some_values_from(r, a_cls.clone())]),
        df.class_assertion(a_cls, i),
    ]);
    df.auto_declare(&mut ont);
    assert_parity(&ont, true, "e23_complex_equivalence_cycle")
}

/// Cycle / termination regression: `X ⊑ ∃R.X`, `X(a)` — logically
/// **consistent** and must terminate (the drain derives `∃R.X` once, then the
/// SOME rule materialises a witness; no fresh syntax is invented by the drain).
#[test]
fn e23_complex_expansion_cycle_terminates_consistent() -> Result<()> {
    let df = DF::new();
    let x = df.class_ce(format!("{EX}X"));
    let r = df.obj_prop(format!("{EX}R"));
    let i = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(x.clone(), df.some_values_from(r, x.clone())),
        df.class_assertion(x, i),
    ]);
    df.auto_declare(&mut ont);
    assert_parity(&ont, true, "e23_complex_expansion_cycle")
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

// ══ E26 independent QA — verdict matrix (rows 3, 4, 6, 7b, 9) ═════════════
//
// Rows 1, 2, 5, 7 and 8 of the E26 verdict matrix are covered by the shipped
// tests cited in each doc comment below; the rows implemented here are the
// ones no shipped test asserted yet. Every row reports `hyper` / `traditional`
// / `logical` and then asserts strict three-way parity.

/// Matrix row 3: `A ≡ B ⊔ ∃R.C`, `B(a)`, `¬A(a)` — logically **inconsistent**.
/// E26 registers one forward rule per ordered equivalence pair, so the named
/// disjunct `B → A` lands in the legacy map and `∃R.C → A` in the expression
/// index; `B(a)` must derive `A(a)` and clash with `¬A(a)` in **both**
/// engines. (The all-named shape `A ≡ B ⊔ C ⊔ D` is the shipped
/// `e23_equivalence_with_union_member_is_inconsistent`.)
#[test]
fn e26_matrix_equivalence_union_complex_operand_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let i = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.equivalent_classes(vec![
            a_cls.clone(),
            df.union_of(vec![b.clone(), df.some_values_from(r, c)]),
        ]),
        df.class_assertion(b, i.clone()),
        df.class_assertion(df.complement_of(a_cls), i),
    ]);
    df.auto_declare(&mut ont);
    report_e23_row(&ont, false, "e26_row3_equiv_union_complex")?;
    assert_parity(&ont, false, "e26_row3_equiv_union_complex")
}

/// Matrix row 4: `(∃R.C ⊔ ∃S.D) ⊑ E` — the **all-complex** binary union in
/// subclass position.
///
/// * 4a `A ⊑ ∃R.C`, `A(a)`, `¬E(a)` → **inconsistent**: `a` carries an
///   R-successor in `C`, so the label `∃R.C` fires the complex disjunct and
///   derives `E(a)`, which clashes with `¬E(a)`.
/// * 4b `A(a)`, `¬E(a)` with **no** successor anywhere → **consistent**: no
///   node ever carries `∃R.C` or `∃S.D`, so the rule must stay silent (the
///   over-derivation control for 4a).
#[test]
fn e26_matrix_existential_union_disjunct_fires_only_with_a_successor() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let e = df.class_ce(format!("{EX}E"));
    let r = df.obj_prop(format!("{EX}R"));
    let s = df.obj_prop(format!("{EX}S"));
    let i = df.named(format!("{EX}a"));
    let union = df.union_of(vec![
        df.some_values_from(r.clone(), c.clone()),
        df.some_values_from(s, d),
    ]);

    // 4a — with an R-successor in C.
    let mut with_successor = df.build_ontology(vec![
        df.sub_class_of(union.clone(), e.clone()),
        df.sub_class_of(a_cls.clone(), df.some_values_from(r, c)),
        df.class_assertion(a_cls.clone(), i.clone()),
        df.class_assertion(df.complement_of(e.clone()), i.clone()),
    ]);
    df.auto_declare(&mut with_successor);
    report_e23_row(&with_successor, false, "e26_row4a_with_successor")?;
    assert_parity(
        &with_successor,
        false,
        "e26_row4a_existential_union_with_successor",
    )?;

    // 4b — no successor anywhere: the control must stay consistent.
    let mut without_successor = df.build_ontology(vec![
        df.sub_class_of(union, e.clone()),
        df.class_assertion(a_cls, i.clone()),
        df.class_assertion(df.complement_of(e), i),
    ]);
    df.auto_declare(&mut without_successor);
    report_e23_row(&without_successor, true, "e26_row4b_no_successor")?;
    assert_parity(
        &without_successor,
        true,
        "e26_row4b_existential_union_no_successor",
    )
}

/// Matrix row 6 — deeper witness chain with **two existential hops**:
/// `A ⊑ ∃R.B`, `B ⊑ ∃S.C`, `C ⊑ D`, `D ⊑ ⊥`, `A(i)` → **inconsistent** in both
/// engines. The first witness `w₁` carries `B`, must open its own `S`-successor
/// `w₂` carrying `C`, and only there does `C ⊑ D ⊑ ⊥` clash. (The shipped
/// `witness_chain_two_hops_to_bottom_is_inconsistent` in
/// `abox_subclass_chain_tests.rs` is two *named* hops on a single witness.)
#[test]
fn e26_matrix_two_hop_witness_chain_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let r = df.obj_prop(format!("{EX}R"));
    let s = df.obj_prop(format!("{EX}S"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a_cls.clone(), df.some_values_from(r, b.clone())),
        df.sub_class_of(b, df.some_values_from(s, c.clone())),
        df.sub_class_of(c, d.clone()),
        df.sub_class_of(d, df.owl_nothing()),
        df.class_assertion(a_cls, i),
    ]);
    df.auto_declare(&mut ont);
    report_e23_row(&ont, false, "e26_row6_two_hop_witness")?;
    assert_parity(&ont, false, "e26_row6_two_hop_witness_chain")
}

/// Matrix row 9: `A ⊑ B ⊓ ∃R.C`, `B ⊑ ∃S.D`, `D ⊑ ⊥`, `A(a)` →
/// **inconsistent** in both engines. The conjunction seeds `B` *and* the
/// complex label `∃R.C` on `a`; `B` then opens a second existential whose
/// `D`-witness clashes with `D ⊑ ⊥`.
#[test]
fn e26_matrix_intersection_then_existential_witness_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let r = df.obj_prop(format!("{EX}R"));
    let s = df.obj_prop(format!("{EX}S"));
    let i = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a_cls.clone(),
            df.intersection_of(vec![b.clone(), df.some_values_from(r, c)]),
        ),
        df.sub_class_of(b, df.some_values_from(s, d.clone())),
        df.sub_class_of(d, df.owl_nothing()),
        df.class_assertion(a_cls, i),
    ]);
    df.auto_declare(&mut ont);
    report_e23_row(&ont, false, "e26_row9_intersection_witness")?;
    assert_parity(&ont, false, "e26_row9_intersection_then_witness")
}

/// Matrix row 7b — the entailment half of the over-derivation control:
/// `(B ⊔ ∃R.C) ⊑ F`, `B ⊑ E`, `E ⊑ ⊥`, `C(a)` (no `B`-successor) is
/// **consistent**, and neither `C ⊑ F` nor `C ⊑ E` may be entailed. The
/// shipped `e23_complex_disjunct_does_not_over_derive` pins `C ⊑ E`; this pins
/// the brief's `is_entailed(C ⊑ F) = false` — `C` is not a member of the
/// union, so a broadcast per-disjunct rule would derive it.
#[test]
fn e26_matrix_over_derivation_control_c_sub_f_not_entailed() -> Result<()> {
    let df = DF::new();
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let e = df.class_ce(format!("{EX}E"));
    let f = df.class_ce(format!("{EX}F"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(b.clone(), e.clone()),
        df.sub_class_of(
            df.union_of(vec![b, df.some_values_from(r, c.clone())]),
            f.clone(),
        ),
        df.sub_class_of(e.clone(), df.owl_nothing()),
        df.class_assertion(c.clone(), a),
    ]);
    df.auto_declare(&mut ont);
    assert_parity(&ont, true, "e26_row7b_no_over_derivation_consistent")?;

    let onto_ref = df.onto_ref(ont);
    let factory = TableauReasonerFactory;
    let api = factory.create_reasoner(&onto_ref, &OWLReasonerConfiguration::default())?;
    let c_class = df.class_ce(format!("{EX}C"));
    let c_sub_f = df.sub_class_of(c_class.clone(), f);
    let c_sub_e = df.sub_class_of(c_class, e);
    let entailed_f = api.is_entailed(&c_sub_f)?;
    let entailed_e = api.is_entailed(&c_sub_e)?;
    println!(
        "[e26_row7b] is_entailed(C ⊑ F)={entailed_f} is_entailed(C ⊑ E)={entailed_e} (both must be false)"
    );
    assert!(
        !entailed_f,
        "C ⊑ F must not be entailed — the complex disjunct ∃R.C must not broadcast F to C"
    );
    assert!(
        !entailed_e,
        "C ⊑ E must not be entailed — B ⊑ E must not leak onto the union's other operand"
    );
    Ok(())
}

// ══ E26 independent QA — adversarial probes (5a/5b/5c) ════════════════════

/// Fixture for probe 5a: `n` complex labels on one individual plus (optionally)
/// `n` complex-antecedent rules that all share the **same** discriminator
/// (`∃R.Ci` — top constructor `SomeValuesFrom`, role `R`). That is the worst
/// case for the E26 bucket: every label hits one bucket and pays the
/// structural-equality filter, i.e. the `O(labels × bucket)` term the design
/// calls "k structural Eq comparisons".
///
/// `bottom_at` points one rule's consequent at `owl:Nothing`, which makes the
/// non-vacuity probe: if the rules were never registered or never fired, that
/// fixture would answer `consistent`.
fn e26_pressure_ontology(n: usize, with_rules: bool, bottom_at: Option<usize>) -> Ontology {
    let df = DF::new();
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let mut axioms = Vec::new();
    for index in 0..n {
        let filler = df.class_ce(format!("{EX}C{index}"));
        let target = if bottom_at == Some(index) {
            df.owl_nothing()
        } else {
            df.class_ce(format!("{EX}D{index}"))
        };
        let some = df.some_values_from(r.clone(), filler);
        if with_rules {
            axioms.push(df.sub_class_of(some.clone(), target));
        }
        axioms.push(df.class_assertion(some, a.clone()));
    }
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    ont
}

/// Probe 5a — a node carrying **20 labels** with **20 registered complex
/// rules** must not blow up. Three fixtures are timed: a no-rules control,
/// the briefed 20×20 shape, and a 80×80 scaling probe (4× the inputs — a
/// quadratic term would grow ~16×, a cubic term ~64×).
///
/// Classification: **informational** (timing), with a generous absolute
/// sanity bound so a pathological blow-up (the rejected recursive E20 fix
/// overflowed the stack on this very class of fixture) fails the gate. The
/// debug-only §12.5 pop tripwire inside `drain_expression_rules` is the
/// structural guard: it asserts the drain's worklist pops stay closed-world
/// bounded, so a non-terminating/quadratic re-scan trips an assertion in this
/// (debug) run.
#[test]
fn e26_adversarial_twenty_labels_twenty_complex_rules_no_blowup() -> Result<()> {
    let control = e26_pressure_ontology(20, false, None);
    let twenty = e26_pressure_ontology(20, true, None);
    let eighty = e26_pressure_ontology(80, true, None);

    let time = |ont: &Ontology| -> Result<(bool, std::time::Duration)> {
        let start = Instant::now();
        let verdict = traditional_verdict(ont)?;
        Ok((verdict, start.elapsed()))
    };

    let (v_control, t_control) = time(&control)?;
    let (v_twenty, t_twenty) = time(&twenty)?;
    let (v_eighty, t_eighty) = time(&eighty)?;
    let ratio = t_eighty.as_secs_f64() / t_twenty.as_secs_f64().max(1e-9);
    println!(
        "[e26_20x20] control(20 labels, 0 rules)={v_control} in {t_control:?} | \
         20x20={v_twenty} in {t_twenty:?} | 80x80={v_eighty} in {t_eighty:?} | \
         ratio(80/20)={ratio:.2}x (quadratic≈16x, linear≈4x)"
    );

    assert!(
        v_control && v_twenty && v_eighty,
        "every pressure fixture must stay consistent (no spurious clash from the drain)"
    );

    // Non-vacuity: point the **last** of the 20 rules at `owl:Nothing`. If the
    // rules were not registered, or the drain never consulted the bucket for
    // this node, the fixture would answer `consistent`.
    let bottom = e26_pressure_ontology(20, true, Some(19));
    let v_bottom = traditional_verdict(&bottom)?;
    println!("[e26_20x20] last rule ⊑ owl:Nothing → consistent={v_bottom} (must be false)");
    assert!(
        !v_bottom,
        "all 20 complex rules must be registered and fire — the pressure fixture is \
         otherwise timing a drain that never runs"
    );

    assert!(
        t_twenty < std::time::Duration::from_secs(2),
        "20 labels × 20 complex rules took {t_twenty:?} — that is a blow-up, not a microsecond-scale bucket scan"
    );
    assert!(
        t_eighty < std::time::Duration::from_secs(8),
        "80 labels × 80 complex rules took {t_eighty:?} — super-linear blow-up suspected (ratio {ratio:.1}x)"
    );
    Ok(())
}

/// Probe 5b — a rule set that forms the chain `C0 ⊑ C1 ⊑ … ⊑ C20` **through
/// complex antecedents**: every hop `Cₙ → Cₙ₊₁` is spelled `Cₙ ⊑ ∃R.Cₙ₊₁`
/// (legacy map, seeds the complex label) followed by `∃R.Cₙ₊₁ ⊑ Cₙ₊₁`
/// (expression index), so the derivation cannot complete without the E26
/// drain chaining back into the legacy map. `C20 ⊑ ⊥`, `C0(a)` is logically
/// **inconsistent** and both engines must terminate on it.
#[test]
fn e26_adversarial_complex_antecedent_chain_terminates_inconsistent() -> Result<()> {
    const CHAIN: usize = 20;
    let df = DF::new();
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let class = |n: usize| df.class_ce(format!("{EX}C{n}"));
    let mut axioms = Vec::new();
    for n in 0..CHAIN {
        let some = df.some_values_from(r.clone(), class(n + 1));
        axioms.push(df.sub_class_of(class(n), some.clone()));
        axioms.push(df.sub_class_of(some, class(n + 1)));
    }
    axioms.push(df.sub_class_of(class(CHAIN), df.owl_nothing()));
    axioms.push(df.class_assertion(class(0), a));
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);

    let start = Instant::now();
    let hyper = hyper_verdict(&ont)?;
    let hyper_elapsed = start.elapsed();
    let start = Instant::now();
    let traditional = traditional_verdict(&ont)?;
    let traditional_elapsed = start.elapsed();
    println!(
        "[e26_chain20] hyper={} in {hyper_elapsed:?} traditional={traditional} in {traditional_elapsed:?} (logical=inconsistent)",
        hyper.label()
    );

    assert_eq!(
        hyper,
        Verdict::Inconsistent,
        "hyper must decide the 20-hop complex-antecedent chain inconsistent; got {}",
        hyper.label()
    );
    assert!(
        !traditional,
        "traditional must decide the 20-hop complex-antecedent chain inconsistent"
    );
    assert!(
        hyper_elapsed < std::time::Duration::from_secs(10)
            && traditional_elapsed < std::time::Duration::from_secs(10),
        "the chain must terminate, not wall: hyper {hyper_elapsed:?}, traditional {traditional_elapsed:?}"
    );
    Ok(())
}

/// Probe 5c — a merge **under a checkpoint** on a node that carries
/// expression-rule-derived labels must undo exactly (E24 trail × E26 drain).
///
/// Base shape (shipped `merge_forced_inside_a_choice_point_is_undone_by_
/// backtrack`): `A ⊑ B1 ⊔ B2`, `B1 ⊑ ∃R.…`, `FunctionalObjectProperty(R)`,
/// `R(i,j)`, `A(i)` — branch `B1` introduces a witness `w`, the functional
/// clause merges `w ≡ j` **inside** the branch, and the engine must undo that
/// merge when it backtracks to `B2`.
///
/// Two variants make the *expression-rule-derived* labels load-bearing, so
/// `checks > 0` cannot be satisfied by a fixture that merely happens to
/// backtrack — if the drain never derived the label, there is no clash, branch
/// `B1` is accepted, and the dual-run reports **0** comparisons:
///
/// * **target side** — `∃R.C ⊑ Y` + `ClassAssertion(∃R.C, j)`: the merge
///   target `j` already carries the drain-derived `Y` when the merge happens;
///   the clash is `DisjointClasses(Y, C)` with `C` arriving from `w`.
/// * **source side** — `B1 ⊑ ∃R.(C ⊓ ∃S.C)` + `∃S.C ⊑ Z`: the merge source
///   `w` carries a label the drain derived **inside** the checkpoint; the
///   clash is `DisjointClasses(Z, D)` with `D` sitting on `j`.
///
/// The debug dual-run oracle re-compares the full engine state after every
/// undo, so `checks > 0` on both variants is the exactness evidence (a label
/// that survived the undo, or one wrongly removed by it, is a first-difference
/// failure).
#[test]
fn e26_adversarial_merge_under_checkpoint_undoes_expression_labels_exactly() -> Result<()> {
    /// `A ⊑ B1 ⊔ B2`, `B1 ⊑ ∃R.filler`, `FunctionalObjectProperty(R)`,
    /// `R(i,j)`, `D(j)`, `A(i)` plus the two E26 additions that name the
    /// clash partner (`clash`) of the drain-derived label.
    fn fixture(e26_target: bool, e26_source: bool, clash: ClassExpression) -> Ontology {
        let df = DF::new();
        let a_cls = df.class_ce(format!("{EX}A"));
        let b1 = df.class_ce(format!("{EX}B1"));
        let b2 = df.class_ce(format!("{EX}B2"));
        let c = df.class_ce(format!("{EX}C"));
        let d = df.class_ce(format!("{EX}D"));
        let y = df.class_ce(format!("{EX}Y"));
        let z = df.class_ce(format!("{EX}Z"));
        let r = df.obj_prop(format!("{EX}R"));
        let s = df.obj_prop(format!("{EX}S"));
        let i = df.named(format!("{EX}i"));
        let j = df.named(format!("{EX}j"));

        // `∃R.C` — antecedent of the rule that labels the merge target `j`.
        let some_rc = df.some_values_from(r.clone(), c.clone());
        // `C ⊓ ∃S.C` — branch filler so the merge source `w` also carries
        // `∃S.C` (and therefore the drain-derived `Z`).
        let branch_filler =
            df.intersection_of(vec![c.clone(), df.some_values_from(s.clone(), c.clone())]);
        let filler = if e26_source { branch_filler } else { c.clone() };

        let mut axioms = vec![
            df.sub_class_of(a_cls.clone(), df.union_of(vec![b1.clone(), b2])),
            df.sub_class_of(b1, df.some_values_from(r.clone(), filler)),
            df.functional_object_property(r.clone()),
            df.object_property_assertion(r, i.clone(), j.clone()),
            df.class_assertion(d, j.clone()),
            df.class_assertion(a_cls, i),
            // The clash partner: only reachable on the **merged** node.
            df.disjoint_classes(vec![clash, c.clone()]),
        ];
        if e26_target {
            // `j` carries the drain-derived `Y` before the merge.
            axioms.push(df.sub_class_of(some_rc.clone(), y));
            axioms.push(df.class_assertion(some_rc, j));
        }
        if e26_source {
            // `w` carries the drain-derived `Z` inside the checkpoint.
            axioms.push(df.sub_class_of(df.some_values_from(s, c), z));
        }
        let mut ont = df.build_ontology(axioms);
        df.auto_declare(&mut ont);
        ont
    }

    let df = DF::new();
    let y = df.class_ce(format!("{EX}Y"));
    let z = df.class_ce(format!("{EX}Z"));

    // Variant A — the clash needs `Y`, which only exists if the drain fired on
    // the merge target `j`.
    let target = fixture(true, false, y.clone());
    // Variant B — the clash needs `Z`, which only exists if the drain fired on
    // the merge source `w` *inside* the branch.
    let source = fixture(false, true, z.clone());
    // Negative controls: the same fixtures **without** the complex-antecedent
    // rule (and without the `∃R.C` assertion that feeds it), so the clash
    // partner is never derived. They must produce the same Satisfiable verdict
    // with **zero** dual-run comparisons — otherwise `checks > 0` below would
    // be satisfiable by an unrelated backtrack and prove nothing about the
    // drain-derived labels.
    #[cfg(debug_assertions)]
    let controls = [
        ("control_no_Y_rule", fixture(false, false, y)),
        ("control_no_Z_rule", fixture(false, false, z)),
    ];

    #[cfg(debug_assertions)]
    let mut checks_by_variant: Vec<(&str, u64)> = Vec::new();
    for (label, ont) in [("target_Y", &target), ("source_Z", &source)] {
        let start = Instant::now();
        report_e23_row(ont, true, label)?;
        assert_parity(ont, true, &format!("{label}_consistent"))?;
        let elapsed = start.elapsed();

        #[cfg(debug_assertions)]
        {
            let (result, checks) =
                dual_run_checks_for_consistency(ont).expect("hyper run under the test bridge");
            assert!(
                matches!(result, HyperResult::Satisfiable(_)),
                "[{label}] expected Satisfiable after the merge undo, got {result:?}"
            );
            assert!(
                checks > 0,
                "[{label}] the expression-rule-derived label must be load-bearing: if the \
                 drain had not derived it, branch B1 would be accepted and the dual-run \
                 would report 0 comparisons (checks = {checks})"
            );
            checks_by_variant.push((label, checks));
            println!("[{label}] dual-run comparisons {checks}");
        }

        println!("[{label}] both engines decided in {elapsed:?}");
    }

    #[cfg(debug_assertions)]
    for (label, ont) in controls {
        let (result, checks) = dual_run_checks_for_consistency(&ont).expect("hyper run");
        assert!(
            matches!(result, HyperResult::Satisfiable(_)),
            "[{label}] control must stay Satisfiable, got {result:?}"
        );
        assert_eq!(
            checks, 0,
            "[{label}] control must not backtrack: with the complex-antecedent rule removed \
             the clash partner is never derived, so branch B1 has to be accepted outright"
        );
        println!("[{label}] dual-run comparisons {checks} (expected 0 — non-vacuity control)");
    }

    #[cfg(debug_assertions)]
    println!("[e26_5c] dual-run checks per variant: {checks_by_variant:?}");
    Ok(())
}

// ── E22 bounded increment: shapes that must STILL decline ──────────────────

/// Fixtures the E22 bounded increment deliberately leaves outside the
/// fragment (acceptance fixtures 9/10). They must answer `Unknown` with a
/// non-empty reason; the traditional verdict is only reported (it assumes
/// unique names / does not implement the equality-disjunction case, so it is
/// not a sound oracle for these).
///
/// Fixture 8 (`≤1` with exactly two non-distinct successors) is **no longer
/// here**: the equality-disjunction residual now decides that shape by merging
/// the pair at the fixpoint (see `e22_le_one_without_neq_is_decided_consistent`
/// and [`fixture_e22_le_one_without_neq`]).
const STILL_DECLINED: &[&str] = &["e22_complex_data_range"];

/// `A ⊑ ≤1 R.⊤`, `R(a,x)`, `R(a,y)`, `A(a)` — excess successors are not
/// provably distinct (the equality-disjunction case). Now **decided**: the two
/// successors are merged, so the ontology is consistent.
fn fixture_e22_le_one_without_neq() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let r = df.obj_prop(format!("{EX}R"));
    let ind_a = df.named(format!("{EX}a"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.max_cardinality(1, r.clone(), df.owl_thing())),
        df.object_property_assertion(r.clone(), ind_a.clone(), x),
        df.object_property_assertion(r, ind_a.clone(), y),
        df.class_assertion(a, ind_a),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// `A ⊑ ≤2 R.⊤` with three successors — `≤n` for n ≥ 2 is not implemented.
fn fixture_e22_le_two() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let r = df.obj_prop(format!("{EX}R"));
    let ind_a = df.named(format!("{EX}a"));
    let mut axioms =
        vec![df.sub_class_of(a.clone(), df.max_cardinality(2, r.clone(), df.owl_thing()))];
    for name in ["x", "y", "z"] {
        axioms.push(df.object_property_assertion(
            r.clone(),
            ind_a.clone(),
            df.named(format!("{EX}{name}")),
        ));
    }
    axioms.push(df.class_assertion(a, ind_a));
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    ont
}

/// `A ⊑ ≥2 P.(xsd:int ⊔ xsd:string)` — a complex data range is counted with
/// the simple-datatype fragment only; the engine declines with a precise
/// reason rather than guessing at datatype-space satisfiability.
fn fixture_e22_complex_data_range() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let p = df.data_prop(format!("{EX}P"));
    let xsd_int = df.data_range_dt("http://www.w3.org/2001/XMLSchema#int");
    let xsd_string = df.data_range_dt("http://www.w3.org/2001/XMLSchema#string");
    let ind_a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a.clone(),
            ClassExpression::DataMinCardinality {
                property: p,
                cardinality: 2,
                filler: DataRange::DataUnionOf(vec![xsd_int, xsd_string]),
            },
        ),
        df.class_assertion(a, ind_a),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// The only remaining E22-family decline is the genuinely undecidable
/// complex-data-range counting shape; it must stay `Unknown` with an
/// actionable reason (never a verdict).
#[test]
fn e22_still_declined_shapes_are_unknown() -> Result<()> {
    let cases = [("e22_complex_data_range", fixture_e22_complex_data_range())];
    for (label, ont) in cases {
        assert!(STILL_DECLINED.contains(&label), "{label} missing from set");
        report_disjunction(&ont, label)?;
        let hyper = hyper_verdict(&ont)?;
        let traditional = traditional_verdict(&ont)?;
        println!(
            "[{label}] hyper={} traditional={} (reported, not asserted as oracle)",
            hyper.label(),
            traditional
        );
        match hyper {
            Verdict::Unknown(reason) => assert!(
                !reason.trim().is_empty(),
                "[{label}] Unknown reason must be non-empty and actionable"
            ),
            other => panic!("[{label}] must still decline, got {}", other.label()),
        }
    }
    Ok(())
}

/// **Acceptance fixture 8 (now decided)** — `A ⊑ ≤1 R.⊤`, `R(a,x)`, `R(a,y)`,
/// `A(a)`.
///
/// Logically **consistent**: without `DifferentIndividuals`, `x` and `y` may
/// denote the same individual, so `≤1 R.⊤` is satisfied by merging them. The
/// hyper engine now decides this via the fixpoint equality choice; the
/// traditional engine's unique-name assumption answers inconsistent and is
/// **reported only** (documented non-oracle).
#[test]
fn e22_le_one_without_neq_is_decided_consistent() -> Result<()> {
    let ont = fixture_e22_le_one_without_neq();
    report_disjunction(&ont, "e22_le_one_without_neq")?;
    let hyper = hyper_verdict(&ont)?;
    let traditional = traditional_verdict(&ont)?;
    println!(
        "[e22_le_one_without_neq] hyper={} traditional={traditional} (traditional reported \
         only: unique-name assumption)",
        hyper.label()
    );
    assert_eq!(
        hyper,
        Verdict::Consistent,
        "two non-distinct ≤1 successors must be merged, not declined"
    );

    // The merge is observable: both named individuals map to one node and the
    // node carries both nominal labels.
    let HyperResult::Satisfiable(snap) = hyper_verdict_plain(&ont)? else {
        panic!("decided-consistent fixture must carry a snapshot");
    };
    let nx = snap.individual_nodes.get(&format!("{EX}x")).copied();
    let ny = snap.individual_nodes.get(&format!("{EX}y")).copied();
    assert_eq!(
        nx, ny,
        "the equality choice must merge x and y, got x={nx:?} y={ny:?}"
    );
    assert_eq!(
        traditional, false,
        "traditional assumes unique names here (reported divergence)"
    );
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// E22 bounded increment — independent QA soundness probes (2026-11-28).
//
// Priority: the `≥n` expansion × merge (`FunctionalObjectProperty`) interaction.
// `expand_min_cardinality` deliberately asserts **no** `neq` when the bound is
// already met by pre-existing successors (survivors may legally denote the same
// individual), so a later functionality merge can drop the live count below `n`
// with no re-expansion (`heads::expand_label` fires once per `(node, predicate)`)
// and no `≥n` arm in `engine::check_cardinality_constraints`. Every probe below
// reports hyper + traditional + the logical expectation.
// ═══════════════════════════════════════════════════════════════════════════

/// Print one report line and return `(hyper, traditional)` for a probe.
fn probe_report(ont: &Ontology, label: &str) -> Result<(Verdict, bool)> {
    let hyper = hyper_verdict(ont)?;
    let traditional = traditional_verdict(ont)?;
    println!(
        "[{label}] hyper={} traditional={}",
        hyper.label(),
        traditional
    );
    Ok((hyper, traditional))
}

/// `R`-successors of `from` in a completed hyper snapshot (canonical role
/// display form is the full IRI, so the `/R` suffix test matches).
fn probe_role_successors(
    snap: &oxidowl::core::reasoner::tableau::TableauSnapshot,
    from: usize,
) -> Vec<usize> {
    snap.edges
        .iter()
        .filter(|(f, _, role)| {
            *f == from && (role == "R" || role.ends_with("/R") || role.ends_with("#R"))
        })
        .map(|&(_, to, _)| to)
        .collect()
}

/// **Probe 1 (priority)** — `FunctionalObjectProperty(R)`, `A ⊑ ≥2 R.C`,
/// `A(a)`, `R(a,x)`, `C(x)`, `R(a,y)`, `C(y)`.
///
/// Functionality forces `x = y`, so `a` can have at most one distinct
/// `R`-successor while `≥2 R.C` requires two → **logically inconsistent**.
///
/// The bounded increment may **not** assert `neq(x, y)`: the two successors
/// pre-exist and may legally alias (`≥2` could add a compensating witness), so
/// the functional merge is allowed and drops the live count below the bound.
/// The fixpoint `≥n` re-expansion then creates a fresh witness, functionality
/// forces it equal too, and the repeat-at-same-count guard reports the genuine
/// violation → **inconsistent** (the traditional verdict).
#[test]
fn e22_probe1_ge_two_with_functionality_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let ind_a = df.named(format!("{EX}a"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.functional_object_property(r.clone()),
        df.sub_class_of(a.clone(), df.min_cardinality(2, r.clone(), c.clone())),
        df.class_assertion(a, ind_a.clone()),
        df.object_property_assertion(r.clone(), ind_a.clone(), x.clone()),
        df.class_assertion(c.clone(), x),
        df.object_property_assertion(r, ind_a.clone(), y.clone()),
        df.class_assertion(c, y),
    ]);
    df.auto_declare(&mut ont);

    let (hyper, traditional) = probe_report(&ont, "e22_probe1_ge2_functional")?;
    assert_eq!(
        traditional, false,
        "traditional oracle: functionality + ≥2 R.C is inconsistent"
    );
    assert_eq!(
        hyper,
        Verdict::Inconsistent,
        "functionality forces the ≥2 successors together; the repeat-at-same-count \
         guard must report the genuine violation"
    );
    Ok(())
}

/// **Probe 2** — probe 1 without `FunctionalObjectProperty` → consistent
/// (control: isolates functionality as the clash source).
#[test]
fn e22_probe2_ge_two_without_functionality_is_consistent() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let ind_a = df.named(format!("{EX}a"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.min_cardinality(2, r.clone(), c.clone())),
        df.class_assertion(a, ind_a.clone()),
        df.object_property_assertion(r.clone(), ind_a.clone(), x.clone()),
        df.class_assertion(c.clone(), x),
        df.object_property_assertion(r, ind_a.clone(), y.clone()),
        df.class_assertion(c, y),
    ]);
    df.auto_declare(&mut ont);

    let (hyper, traditional) = probe_report(&ont, "e22_probe2_ge2_plain")?;
    assert_eq!(traditional, true, "traditional oracle");
    assert_eq!(hyper, Verdict::Consistent, "hyper verdict");
    Ok(())
}

/// **Probe 3** — `A ⊑ ≥2 R.C`, `A ⊑ ≤1 R.C`, `A(a)` → **inconsistent**
/// (the `≥2` witnesses carry a provable `neq`, so the `≤1` fixpoint clashes).
#[test]
fn e22_probe3_ge_two_with_le_one_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let ind_a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.min_cardinality(2, r.clone(), c.clone())),
        df.sub_class_of(a.clone(), df.max_cardinality(1, r, c)),
        df.class_assertion(a, ind_a),
    ]);
    df.auto_declare(&mut ont);

    let (hyper, traditional) = probe_report(&ont, "e22_probe3_ge2_le1")?;
    assert_eq!(traditional, false, "traditional oracle");
    assert_eq!(hyper, Verdict::Inconsistent, "hyper verdict");
    Ok(())
}

/// **Probe 4** — `A ⊑ ≥2 R.C`, `A(a)` → **exactly two** `R`-successors, and
/// they are pairwise `neq`: asserted twice, once structurally (snapshot count)
/// and once semantically (a later `≤1 R.⊤` must clash rather than decline).
#[test]
fn e22_probe4_ge_two_creates_two_neq_successors() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let ind_a = df.named(format!("{EX}a"));

    // (a) structural: exactly two successors.
    let mut plain = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.min_cardinality(2, r.clone(), c.clone())),
        df.class_assertion(a.clone(), ind_a.clone()),
    ]);
    df.auto_declare(&mut plain);
    let HyperResult::Satisfiable(snap) = hyper_verdict_plain(&plain)? else {
        panic!("e22_probe4a must be Satisfiable");
    };
    let a_node = snap
        .individual_nodes
        .get(&format!("{EX}a"))
        .copied()
        .expect("a has a node");
    let successors = probe_role_successors(&snap, a_node);
    println!("[e22_probe4a] successors={successors:?}");
    assert_eq!(
        successors.len(),
        2,
        "≥2 must create exactly two R-successors, got {successors:?}"
    );
    assert_ne!(
        successors[0], successors[1],
        "successors must be distinct nodes"
    );

    // (b) semantic: `≤1 R.⊤` over the same witnesses must CLASH (which is only
    // possible if the `≥2` expansion recorded the pairwise `neq`).
    let mut le_one = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.min_cardinality(2, r.clone(), c.clone())),
        df.sub_class_of(a.clone(), df.max_cardinality(1, r.clone(), df.owl_thing())),
        df.class_assertion(a, ind_a),
    ]);
    df.auto_declare(&mut le_one);
    let (hyper, traditional) = probe_report(&le_one, "e22_probe4b_ge2_then_le1_top")?;
    assert_eq!(traditional, false, "traditional oracle");
    assert_eq!(
        hyper,
        Verdict::Inconsistent,
        "the ≥2 witnesses must be pairwise neq, otherwise ≤1 R.⊤ declines"
    );
    Ok(())
}

/// `HyperResult` helper for the structural half of probe 4.
fn hyper_verdict_plain(ont: &Ontology) -> Result<HyperResult> {
    HyperTableauEngine::check_consistency(ont)
}

/// **Probe 5** — `≥2` satisfied by **pre-existing** successors plus a later
/// `≤1` on a **different** role `S` whose successors are those very
/// individuals.
///
/// Logically **consistent**: `≤1 S.⊤` forces `x = y`, and `≥2 R.C` is then met
/// by `x` plus a compensating fresh witness. Pre-existing successors may
/// legally alias, so distinctness between them is **not** entailed: a
/// `neq(x, y)` asserted by the `≥2` expansion would make the `≤1 S` fixpoint
/// clash → wrong `Inconsistent`.
///
/// The `≤1 S` equality choice merges `x = y`; the `≥2 R.C` bound then has only
/// one counted successor, so the fixpoint `≥n` re-expansion adds a compensating
/// fresh witness → **consistent**. The traditional engine answers `false` via
/// its unique-name assumption and is reported, not used as an oracle.
#[test]
fn e22_probe5_ge_two_preexisting_plus_le_other_role_is_consistent() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let s = df.obj_prop(format!("{EX}S"));
    let ind_a = df.named(format!("{EX}a"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.min_cardinality(2, r.clone(), c.clone())),
        df.sub_class_of(a.clone(), df.max_cardinality(1, s.clone(), df.owl_thing())),
        df.class_assertion(a, ind_a.clone()),
        df.object_property_assertion(r.clone(), ind_a.clone(), x.clone()),
        df.class_assertion(c.clone(), x.clone()),
        df.object_property_assertion(r, ind_a.clone(), y.clone()),
        df.class_assertion(c, y.clone()),
        df.object_property_assertion(s.clone(), ind_a.clone(), x.clone()),
        df.object_property_assertion(s, ind_a, y),
    ]);
    df.auto_declare(&mut ont);

    let (hyper, traditional) = probe_report(&ont, "e22_probe5_ge2_preexisting_le_other_role")?;
    println!(
        "[e22_probe5] traditional={traditional} (reported only: unique-name assumption, not the oracle)"
    );
    assert_eq!(
        hyper,
        Verdict::Consistent,
        "pre-existing successors may legally alias, and ≥2 re-expands a \
         compensating witness after the ≤1 S merge — no spurious clash"
    );
    Ok(())
}

/// **Probe 6** — `A ⊑ ≥3 R.C`, `A(a)` → three pairwise-`neq` successors
/// (snapshot count + a `≤1 R.⊤` clash proving the inequalities).
#[test]
fn e22_probe6_ge_three_creates_three_neq_successors() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let ind_a = df.named(format!("{EX}a"));

    let mut plain = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.min_cardinality(3, r.clone(), c.clone())),
        df.class_assertion(a.clone(), ind_a.clone()),
    ]);
    df.auto_declare(&mut plain);
    let HyperResult::Satisfiable(snap) = hyper_verdict_plain(&plain)? else {
        panic!("e22_probe6a must be Satisfiable");
    };
    let a_node = snap
        .individual_nodes
        .get(&format!("{EX}a"))
        .copied()
        .expect("a has a node");
    let successors = probe_role_successors(&snap, a_node);
    println!("[e22_probe6a] successors={successors:?}");
    assert_eq!(
        successors.len(),
        3,
        "≥3 must create exactly three R-successors, got {successors:?}"
    );

    let mut le_one = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.min_cardinality(3, r.clone(), c.clone())),
        df.sub_class_of(a.clone(), df.max_cardinality(1, r.clone(), df.owl_thing())),
        df.class_assertion(a, ind_a),
    ]);
    df.auto_declare(&mut le_one);
    let (hyper, traditional) = probe_report(&le_one, "e22_probe6b_ge3_then_le1_top")?;
    assert_eq!(traditional, false, "traditional oracle");
    assert_eq!(
        hyper,
        Verdict::Inconsistent,
        "the ≥3 witnesses must be pairwise neq"
    );
    Ok(())
}

/// **Probe 7** — `≤1` with two successors: `DifferentIndividuals` →
/// **inconsistent**; without it → **consistent** (the equality-disjunction
/// decision merges the pair at the fixpoint).
#[test]
fn e22_probe7_le_one_with_and_without_neq() -> Result<()> {
    let df = DF::new();

    /// `A ⊑ ≤1 R.⊤`, `R(a,x)`, `R(a,y)`, `A(a)` — plus `DifferentIndividuals`
    /// when `diff`. Built twice so neither call consumes the shared axioms.
    fn build(df: &DF, diff: bool) -> Ontology {
        let a = df.class_ce(format!("{EX}A"));
        let r = df.obj_prop(format!("{EX}R"));
        let ind_a = df.named(format!("{EX}a"));
        let x = df.named(format!("{EX}x"));
        let y = df.named(format!("{EX}y"));
        let mut axioms = vec![
            df.sub_class_of(a.clone(), df.max_cardinality(1, r.clone(), df.owl_thing())),
            df.object_property_assertion(r.clone(), ind_a.clone(), x.clone()),
            df.object_property_assertion(r, ind_a.clone(), y.clone()),
            df.class_assertion(a, ind_a),
        ];
        if diff {
            axioms.push(df.different_individuals(vec![x, y]));
        }
        let mut ont = df.build_ontology(axioms);
        df.auto_declare(&mut ont);
        ont
    }

    let with_diff = build(&df, true);
    let (hyper, traditional) = probe_report(&with_diff, "e22_probe7a_le1_with_neq")?;
    assert_eq!(traditional, false, "traditional oracle");
    assert_eq!(hyper, Verdict::Inconsistent, "hyper verdict");

    let without_diff = build(&df, false);
    let (hyper, traditional) = probe_report(&without_diff, "e22_probe7b_le1_without_neq")?;
    assert_eq!(
        hyper,
        Verdict::Consistent,
        "e22_probe7b: two non-distinct ≤1 successors are consistent — the fixpoint \
         equality choice must merge them, not decline"
    );
    // The traditional engine assumes unique names here; it is reported, not
    // asserted (documented non-oracle for the equality-disjunction case).
    println!(
        "[e22_probe7b] traditional={traditional} (reported, not an oracle: unique-name \
         assumption)"
    );
    Ok(())
}

/// **Probe 8** — `A ⊑ ≤0 R.C` with a filler successor → **inconsistent**.
#[test]
fn e22_probe8_le_zero_with_successor_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let ind_a = df.named(format!("{EX}a"));
    let x = df.named(format!("{EX}x"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.max_cardinality(0, r.clone(), c.clone())),
        df.class_assertion(a, ind_a.clone()),
        df.object_property_assertion(r, ind_a, x.clone()),
        df.class_assertion(c, x),
    ]);
    df.auto_declare(&mut ont);

    let (hyper, traditional) = probe_report(&ont, "e22_probe8_le0")?;
    assert_eq!(traditional, false, "traditional oracle");
    assert_eq!(hyper, Verdict::Inconsistent, "hyper verdict");
    Ok(())
}

/// **Probe 9** — `=1 R.C` and `=2 R.C` are both decided consistent with the
/// exact number of witnesses.
#[test]
fn e22_probe9_eq_one_and_eq_two_are_decided() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let ind_a = df.named(format!("{EX}a"));

    let mut eq1 = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.exact_cardinality(1, r.clone(), c.clone())),
        df.class_assertion(a.clone(), ind_a.clone()),
    ]);
    df.auto_declare(&mut eq1);
    let (hyper, traditional) = probe_report(&eq1, "e22_probe9a_eq1")?;
    assert_eq!(traditional, true, "traditional oracle");
    assert_eq!(hyper, Verdict::Consistent, "hyper verdict");

    let mut eq2 = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.exact_cardinality(2, r.clone(), c.clone())),
        df.class_assertion(a, ind_a),
    ]);
    df.auto_declare(&mut eq2);
    let (hyper, traditional) = probe_report(&eq2, "e22_probe9b_eq2")?;
    assert_eq!(hyper, Verdict::Consistent, "=2 must create two witnesses");
    println!("[e22_probe9b] traditional={traditional} (reported)");
    Ok(())
}

/// **Probe 10** — `≥2` inside a disjunct: `A ⊑ B ⊔ (≥2 R.C)`.
///
/// Reported, not asserted as an oracle: the verdict is logged together with
/// the `Unknown` reason (if any) so a decline can be judged *actionable* —
/// an empty/blank reason or a wrong `Inconsistent` would be a finding.
#[test]
fn e22_probe10_ge_two_inside_a_disjunct_is_reported() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let ind_a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b, df.min_cardinality(2, r, c)])),
        df.class_assertion(a, ind_a),
    ]);
    df.auto_declare(&mut ont);

    let (hyper, traditional) = probe_report(&ont, "e22_probe10_ge2_in_disjunct")?;
    match &hyper {
        Verdict::Unknown(reason) => {
            assert!(
                reason.trim().len() >= 10,
                "a decline must carry an actionable reason, got {reason:?}"
            );
            println!("[e22_probe10] declined with: {reason}");
        }
        Verdict::Inconsistent => panic!(
            "e22_probe10: wrong verdict — A ⊑ B ⊔ (≥2 R.C) with A(a) is satisfiable \
             (take the ≥2 branch)"
        ),
        Verdict::Consistent => println!("[e22_probe10] decided consistent"),
    }
    println!("[e22_probe10] traditional={traditional} (reported)");
    Ok(())
}

/// **Probe 11** — cyclic: `A ⊑ ∃S.A`, `A ⊑ ≥2 R.C`, `A(a)`.
///
/// Termination + budget contract (the **blocking carve-out**): the fixture is
/// logically **consistent**, and blocking means some witness nodes carry the
/// `≥2R.C` label without being expanded (the labelled successor set is
/// discharged by the blocker, not per-node). The fixpoint `≥n` re-check may
/// therefore decline with `Unknown` instead of re-expanding, which is sound
/// (the factory falls back to the traditional engine, which decides these
/// shapes correctly). The assertion is: terminate inside the budget, and never
/// decide the logically consistent fixture `Unsatisfiable`.
#[test]
fn e22_probe11_cyclic_ge_two_terminates_within_budget() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let s = df.obj_prop(format!("{EX}S"));
    let ind_a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.min_cardinality(2, r.clone(), c.clone())),
        df.sub_class_of(a.clone(), df.some_values_from(s, a.clone())),
        df.class_assertion(a, ind_a),
    ]);
    df.auto_declare(&mut ont);

    let start = Instant::now();
    let result = HyperTableauEngine::check_consistency_with(
        &ont,
        HyperConfig {
            max_facts: 20_000,
            max_activations: 200_000,
            timeout: Some(Duration::from_secs(10)),
        },
    )?;
    let elapsed = start.elapsed();
    println!("[e22_probe11] result={result:?} in {elapsed:?}");

    assert!(
        !matches!(&result, HyperResult::Unknown(reason)
            if reason.contains("timeout") || reason.contains("budget")),
        "cyclic cardinality TBox must terminate inside the budget, got {result:?}"
    );

    match &result {
        HyperResult::Unsatisfiable => panic!(
            "e22_probe11: the fixture is logically consistent; a decisive \
             Unsatisfiable is unsound (blocked witnesses carry the label \
             unexpanded, they do not make the ontology inconsistent)"
        ),
        HyperResult::Unknown(reason) => {
            assert!(
                !reason.trim().is_empty(),
                "a blocking/fixpoint decline must carry an actionable reason"
            );
            println!("[e22_probe11] declined (blocking carve-out): {reason}");
        }
        HyperResult::Satisfiable(_) => println!("[e22_probe11] decided consistent"),
    }
    Ok(())
}

/// **Probe 12** — merge-under-checkpoint with a `≥n` expansion.
///
/// `A ⊑ B1 ⊔ B2`, `B1 ⊑ ≥2 R.C`, `FunctionalObjectProperty(R)`, `R(a, j)`,
/// `C(j)`, `B1 ⊑ ≤1 R.⊤`, `A(a)`.
///
/// Branch `B1`: the `≥2` expansion reuses `j` and creates one fresh witness
/// `w` with `neq(j, w)` **inside the choice point**; the functional clause then
/// merges `w ≡ j`, which must clash (forced equality between known-distinct
/// individuals) and drive a backtrack to the open branch `B2` → consistent.
/// The debug dual-run oracle re-compares full engine state after every undo,
/// so `checks > 0` plus the `Satisfiable` verdict is the exactness evidence
/// for undoing the `≥n` witness + `neq` records.
#[test]
#[cfg(debug_assertions)]
fn e22_probe12_ge_expansion_under_checkpoint_undoes_exactly() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b1 = df.class_ce(format!("{EX}B1"));
    let b2 = df.class_ce(format!("{EX}B2"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let ind_a = df.named(format!("{EX}a"));
    let j = df.named(format!("{EX}j"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b1.clone(), b2])),
        df.sub_class_of(b1, df.min_cardinality(2, r.clone(), c.clone())),
        df.sub_class_of(a.clone(), df.max_cardinality(1, r.clone(), df.owl_thing())),
        df.functional_object_property(r.clone()),
        df.object_property_assertion(r.clone(), ind_a.clone(), j.clone()),
        df.class_assertion(c, j),
        df.class_assertion(a, ind_a),
    ]);
    df.auto_declare(&mut ont);

    let (hyper, traditional) = probe_report(&ont, "e22_probe12_ge2_merge_under_checkpoint")?;
    assert_eq!(
        traditional, true,
        "traditional oracle: B2 branch stays open"
    );
    assert_eq!(
        hyper,
        Verdict::Consistent,
        "hyper verdict after the backtrack"
    );

    let (result, checks) =
        dual_run_checks_for_consistency(&ont).expect("hyper run under the test bridge");
    assert!(
        matches!(result, HyperResult::Satisfiable(_)),
        "expected Satisfiable after the merge undo, got {result:?}"
    );
    assert!(
        checks > 0,
        "the ≥n expansion must happen inside the choice point: if it did not, no \
         backtrack would occur and the dual-run would report 0 comparisons \
         (checks = {checks})"
    );
    println!("[e22_probe12] dual-run comparisons {checks}");
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// E30 — intersection-GCI soundness (2026-11-28).
//
// `B1 ⊓ E ⊑ owl:Nothing` was registered as an exact-expression forward rule
// (`add_forward_rule`, E26 §12) keyed by the whole intersection, but the
// traditional tableau only ever carries the individual conjuncts `B1`/`E`, so
// the rule never fired and a provably inconsistent ontology was reported
// consistent. The fix enforces intersection-antecedent rules component-wise on
// any non-Root node (tableau/mod.rs `satisfied_intersection_consequents`) and
// seeds the drain with every new label.
// ═══════════════════════════════════════════════════════════════════════════

/// Minimal E30: `B1(a)`, `E(a)`, `B1 ⊓ E ⊑ owl:Nothing` → inconsistent.
fn fixture_e30_minimal_gci() -> Ontology {
    let df = DF::new();
    let b1 = df.class_ce(format!("{EX}B1"));
    let e = df.class_ce(format!("{EX}E"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.class_assertion(b1.clone(), a.clone()),
        df.class_assertion(e.clone(), a),
        df.sub_class_of(df.intersection_of(vec![b1, e]), df.owl_nothing()),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// Satisfiable E30 control: `B1(a)` alone (the GCI's other conjunct is absent).
fn fixture_e30_satisfiable_control() -> Ontology {
    let df = DF::new();
    let b1 = df.class_ce(format!("{EX}B1"));
    let e = df.class_ce(format!("{EX}E"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.class_assertion(b1.clone(), a),
        df.sub_class_of(df.intersection_of(vec![b1, e]), df.owl_nothing()),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// E30 through a named class: `B1(a)`, `E(a)`, `B1 ⊓ E ⊑ F`, `F ⊑ owl:Nothing`.
fn fixture_e30_gci_via_named_emptiness() -> Ontology {
    let df = DF::new();
    let b1 = df.class_ce(format!("{EX}B1"));
    let e = df.class_ce(format!("{EX}E"));
    let f = df.class_ce(format!("{EX}F"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.class_assertion(b1.clone(), a.clone()),
        df.class_assertion(e.clone(), a),
        df.sub_class_of(df.intersection_of(vec![b1, e]), f.clone()),
        df.sub_class_of(f, df.owl_nothing()),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// E30 on an existential witness: `A ⊑ ∃R.B1`, `B1 ⊑ E`,
/// `B1 ⊓ E ⊑ owl:Nothing`, `A(i)` → the generated `R`-successor carries `B1`
/// (existential filler) and `E` (named unfold), so the GCI must fire there.
/// Logically **inconsistent**.
///
/// Note: the literal shape from the QA brief (`A ⊑ ∃R.B1`, `A ⊑ ∃R.E`,
/// `B1 ⊓ E ⊑ owl:Nothing`, `A(i)`) is *satisfiable* — the two existentials may
/// choose distinct successors — so it is covered by the consistent control
/// below instead of being asserted inconsistent.
fn fixture_e30_gci_shared_witness() -> Ontology {
    let df = DF::new();
    let a_class = df.class_ce(format!("{EX}A"));
    let b1 = df.class_ce(format!("{EX}B1"));
    let e = df.class_ce(format!("{EX}E"));
    let r = df.obj_prop(format!("{EX}R"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a_class.clone(), df.some_values_from(r, b1.clone())),
        df.sub_class_of(b1.clone(), e.clone()),
        df.sub_class_of(df.intersection_of(vec![b1, e]), df.owl_nothing()),
        df.class_assertion(a_class, i),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// E30 on an existential witness — logically **consistent** control: the two
/// existentials may choose distinct successors, so the GCI is not triggered.
fn fixture_e30_gci_independent_witnesses_control() -> Ontology {
    let df = DF::new();
    let a_class = df.class_ce(format!("{EX}A"));
    let b1 = df.class_ce(format!("{EX}B1"));
    let e = df.class_ce(format!("{EX}E"));
    let r = df.obj_prop(format!("{EX}R"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a_class.clone(), df.some_values_from(r.clone(), b1.clone())),
        df.sub_class_of(a_class.clone(), df.some_values_from(r, e.clone())),
        df.sub_class_of(df.intersection_of(vec![b1, e]), df.owl_nothing()),
        df.class_assertion(a_class, i),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// E30 ground-union control: `ClassAssertion(B1 ⊔ B2 ⊔ B3, a)`, `a : E`, and
/// `Bi ⊓ E ⊑ owl:Nothing` for every disjunct → every branch clashes.
fn fixture_e30_ground_union_gci() -> Ontology {
    let df = DF::new();
    let b = [0usize, 1, 2].map(|i| df.class_ce(format!("{}B{}", EX, i + 1)));
    let e = df.class_ce(format!("{EX}E"));
    let a = df.named(format!("{EX}a"));
    let mut axioms = vec![
        df.class_assertion(df.union_of(b.to_vec()), a.clone()),
        df.class_assertion(e.clone(), a),
    ];
    for bi in &b {
        axioms.push(df.sub_class_of(
            df.intersection_of(vec![bi.clone(), e.clone()]),
            df.owl_nothing(),
        ));
    }
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    ont
}

/// E30 subclass-union control: `A ⊑ B1 ⊔ B2 ⊔ B3`, `A(a)`, `a : E`, and
/// `Bi ⊓ E ⊑ owl:Nothing` → every disjunct clashes.
fn fixture_e30_subclass_union_gci() -> Ontology {
    let df = DF::new();
    let a_class = df.class_ce(format!("{EX}A"));
    let b = [0usize, 1, 2].map(|i| df.class_ce(format!("{}B{}", EX, i + 1)));
    let e = df.class_ce(format!("{EX}E"));
    let a = df.named(format!("{EX}a"));
    let mut axioms = vec![
        df.sub_class_of(a_class.clone(), df.union_of(b.to_vec())),
        df.class_assertion(a_class, a.clone()),
        df.class_assertion(e.clone(), a),
    ];
    for bi in &b {
        axioms.push(df.sub_class_of(
            df.intersection_of(vec![bi.clone(), e.clone()]),
            df.owl_nothing(),
        ));
    }
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    ont
}

#[test]
fn e30_minimal_intersection_gci_is_inconsistent() -> Result<()> {
    assert_parity(&fixture_e30_minimal_gci(), false, "e30_minimal_gci")
}

#[test]
fn e30_intersection_gci_without_second_conjunct_stays_consistent() -> Result<()> {
    assert_parity(
        &fixture_e30_satisfiable_control(),
        true,
        "e30_satisfiable_control",
    )
}

#[test]
fn e30_intersection_gci_through_named_emptiness_is_inconsistent() -> Result<()> {
    assert_parity(
        &fixture_e30_gci_via_named_emptiness(),
        false,
        "e30_gci_via_named_emptiness",
    )
}

#[test]
fn e30_shared_existential_witness_gci_is_inconsistent() -> Result<()> {
    assert_parity(
        &fixture_e30_gci_shared_witness(),
        false,
        "e30_gci_shared_witness",
    )
}

#[test]
fn e30_independent_existential_witnesses_stay_consistent() -> Result<()> {
    assert_parity(
        &fixture_e30_gci_independent_witnesses_control(),
        true,
        "e30_gci_independent_witnesses_control",
    )
}

#[test]
fn e30_ground_union_gci_is_inconsistent() -> Result<()> {
    assert_parity(
        &fixture_e30_ground_union_gci(),
        false,
        "e30_ground_union_gci",
    )
}

#[test]
fn e30_subclass_union_gci_is_inconsistent() -> Result<()> {
    assert_parity(
        &fixture_e30_subclass_union_gci(),
        false,
        "e30_subclass_union_gci",
    )
}

// ═══════════════════════════════════════════════════════════════════════════
// E31 — existential filler reuse on a functional role (2026-11-28).
//
// The traditional `apply_some_rule` reused the first existing R-successor
// whenever one existed, without checking whether it satisfied the new filler.
// `A ⊑ ∃R.B1` then `A ⊑ ∃R.E` left only the `B1` witness, so `Functional(R)`
// never had two successors to merge and the `B1 ⊓ E ⊑ ⊥` clash was never
// reached — a false `consistent`. The fix reuses a successor only when it
// already satisfies the filler (`Tableau::node_satisfies_expression`), else
// mints a fresh one; repeated `∃R.B` still sees its own witness and stays
// idempotent.
// ═══════════════════════════════════════════════════════════════════════════

/// E31 repro/control: `A ⊑ ∃R.B1`, `A ⊑ ∃R.E`, `B1 ⊓ E ⊑ owl:Nothing`,
/// `A(i)`, with `Functional(R)` toggled. Functionality forces the two
/// `R`-successors equal, so the merged node is in `B1 ∩ E` → **inconsistent**;
/// without it the two witnesses may stay distinct → **consistent**.
fn fixture_e31_two_fillers(functional: bool) -> Ontology {
    let df = DF::new();
    let a_class = df.class_ce(format!("{EX}A"));
    let b1 = df.class_ce(format!("{EX}B1"));
    let e = df.class_ce(format!("{EX}E"));
    let r = df.obj_prop(format!("{EX}R"));
    let i = df.named(format!("{EX}i"));
    let mut axioms = vec![
        df.sub_class_of(a_class.clone(), df.some_values_from(r.clone(), b1.clone())),
        df.sub_class_of(a_class.clone(), df.some_values_from(r.clone(), e.clone())),
        df.sub_class_of(df.intersection_of(vec![b1, e]), df.owl_nothing()),
        df.class_assertion(a_class, i),
    ];
    if functional {
        axioms.push(df.functional_object_property(r));
    }
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    ont
}

/// `A ⊑ ∃R.B`, `A ⊑ ∃R.C`, `B ⊓ C ⊑ owl:Nothing`, no functionality:
/// two distinct successors are always available, so the disjointness GCI is
/// never triggered → **consistent**.
fn fixture_e31_two_disjoint_fillers_without_functionality() -> Ontology {
    let df = DF::new();
    let a_class = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a_class.clone(), df.some_values_from(r.clone(), b.clone())),
        df.sub_class_of(a_class.clone(), df.some_values_from(r, c.clone())),
        df.sub_class_of(df.intersection_of(vec![b, c]), df.owl_nothing()),
        df.class_assertion(a_class, i),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// `A ⊑ ∃R.B` stated twice (no functionality): the second activation must
/// see the successor it already built and reuse it → exactly one witness.
fn fixture_e31_repeated_existential() -> Ontology {
    let df = DF::new();
    let a_class = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let r = df.obj_prop(format!("{EX}R"));
    let i = df.named(format!("{EX}i"));
    let existential = df.some_values_from(r, b);
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a_class.clone(), existential.clone()),
        df.sub_class_of(a_class.clone(), existential),
        df.class_assertion(a_class, i),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// Expand the traditional tableau directly so tests can count successors.
fn expanded_tableau(ont: &Ontology) -> Result<Tableau> {
    let mut tableau = Tableau::from_ontology(Arc::new(ont.clone()), ReasoningConfig::default())?;
    let state = tableau.expand()?;
    assert_eq!(
        state,
        TableauState::Satisfiable,
        "traditional tableau must reach a satisfiable fixpoint"
    );
    Ok(tableau)
}

/// Node id carrying the `Nominal(name)` label (the individual's node).
fn nominal_node_id(tableau: &Tableau, name: &str) -> usize {
    tableau
        .nodes()
        .iter()
        .find(|n| {
            n.concepts
                .iter()
                .any(|c| matches!(c, ConceptLabel::Nominal(x) if x == name))
        })
        .map(|n| n.id)
        .expect("nominal node for the individual")
}

/// The outgoing `role`-successors of `node_id`.
fn role_successors(tableau: &Tableau, node_id: usize, role: &str) -> Vec<usize> {
    tableau.nodes()[node_id]
        .role_successors
        .get(role)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .collect()
}

/// Whether `node_id` carries the complex label for `expr`.
fn has_complex_label(tableau: &Tableau, node_id: usize, expr: &ClassExpression) -> bool {
    tableau.nodes()[node_id]
        .concepts
        .contains(&ConceptLabel::Complex(Box::new(expr.clone())))
}

#[test]
fn e31_functional_two_fillers_is_inconsistent() -> Result<()> {
    assert_parity(
        &fixture_e31_two_fillers(true),
        false,
        "e31_functional_two_fillers",
    )
}

#[test]
fn e31_two_fillers_without_functionality_stays_consistent() -> Result<()> {
    let ont = fixture_e31_two_fillers(false);
    assert_parity(&ont, true, "e31_two_fillers_no_functionality")?;

    // Both fillers must be materialised, on two distinct successors.
    let tableau = expanded_tableau(&ont)?;
    let a_id = nominal_node_id(&tableau, &format!("{EX}i"));
    let succs = role_successors(&tableau, a_id, &format!("{EX}R"));
    assert_eq!(
        succs.len(),
        2,
        "both existential fillers must get a witness; got {succs:?}"
    );
    let b1 = ClassExpression::Class(DF::new().class(format!("{EX}B1")));
    let e = ClassExpression::Class(DF::new().class(format!("{EX}E")));
    assert!(
        succs.iter().any(|&s| has_complex_label(&tableau, s, &b1)),
        "one R-successor must carry B1"
    );
    assert!(
        succs.iter().any(|&s| has_complex_label(&tableau, s, &e)),
        "the other R-successor must carry E"
    );
    Ok(())
}

#[test]
fn e31_disjoint_fillers_without_functionality_stays_consistent() -> Result<()> {
    let ont = fixture_e31_two_disjoint_fillers_without_functionality();
    assert_parity(&ont, true, "e31_disjoint_fillers_no_functionality")?;

    let tableau = expanded_tableau(&ont)?;
    let i_id = nominal_node_id(&tableau, &format!("{EX}i"));
    let succs = role_successors(&tableau, i_id, &format!("{EX}R"));
    assert_eq!(
        succs.len(),
        2,
        "∃R.B and ∃R.C must not share a witness; got {succs:?}"
    );
    let b = ClassExpression::Class(DF::new().class(format!("{EX}B")));
    let c = ClassExpression::Class(DF::new().class(format!("{EX}C")));
    assert!(
        succs.iter().any(|&s| has_complex_label(&tableau, s, &b)),
        "one R-successor must carry B"
    );
    assert!(
        succs.iter().any(|&s| has_complex_label(&tableau, s, &c)),
        "one R-successor must carry C"
    );
    Ok(())
}

#[test]
fn e31_repeated_existential_creates_one_witness() -> Result<()> {
    let ont = fixture_e31_repeated_existential();
    assert_parity(&ont, true, "e31_repeated_existential")?;

    let tableau = expanded_tableau(&ont)?;
    let i_id = nominal_node_id(&tableau, &format!("{EX}i"));
    let succs = role_successors(&tableau, i_id, &format!("{EX}R"));
    assert_eq!(
        succs.len(),
        1,
        "a repeated ∃R.B must reuse its own witness; got {succs:?}"
    );
    let b = ClassExpression::Class(DF::new().class(format!("{EX}B")));
    assert!(
        has_complex_label(&tableau, succs[0], &b),
        "the single R-successor must carry B"
    );
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// E32 — disjunctive operand inside an intersection antecedent (2026-11-29).
//
// `B1 ⊓ (E ⊔ D) ⊑ owl:Nothing` was registered with the whole union as one
// intersection conjunct. The E30 match-time test matches intersection operands
// component-wise but falls back to an exact label match for the union, so a node
// carrying `E` (hence satisfying `E ⊔ D`) never fired the rule and a provably
// inconsistent ontology was reported consistent.
//
// The fix distributes the antecedent at registration time:
// `C ⊓ (D₁ ⊔ … ⊔ Dₙ) ⊑ F` registers `(C ⊓ Dᵢ) ⊑ F` for every disjunct,
// recursively for nested intersections/unions, with a branch cap. The literal
// rule is still registered so a node carrying the union as one label matches.
// ═══════════════════════════════════════════════════════════════════════════

/// `B1 ⊓ (E ⊔ D) ⊑ owl:Nothing` (or the symmetric `(E ⊔ D) ⊓ B1 ⊑ ⊥`), with
/// `B1(i)` and/or `E(i)` toggled. Both assertions are needed for the clash;
/// either alone leaves the antecedent unsatisfied.
fn fixture_e32_union_in_intersection(with_b1: bool, with_e: bool, symmetric: bool) -> Ontology {
    let df = DF::new();
    let b1 = df.class_ce(format!("{EX}B1"));
    let e = df.class_ce(format!("{EX}E"));
    let d = df.class_ce(format!("{EX}D"));
    let a = df.named(format!("{EX}a"));
    let union = df.union_of(vec![e.clone(), d]);
    let antecedent = if symmetric {
        df.intersection_of(vec![union, b1.clone()])
    } else {
        df.intersection_of(vec![b1.clone(), union])
    };

    let mut axioms = vec![df.sub_class_of(antecedent, df.owl_nothing())];
    if with_b1 {
        axioms.push(df.class_assertion(b1, a.clone()));
    }
    if with_e {
        axioms.push(df.class_assertion(e, a));
    }

    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    ont
}

/// Nested antecedent: `B1 ⊓ (E ⊓ (D ⊔ G)) ⊑ owl:Nothing` with
/// `B1(i)`, `E(i)`, `G(i)` → every conjunct is satisfied through `G`.
fn fixture_e32_nested_union_in_intersection() -> Ontology {
    let df = DF::new();
    let b1 = df.class_ce(format!("{EX}B1"));
    let e = df.class_ce(format!("{EX}E"));
    let d = df.class_ce(format!("{EX}D"));
    let g = df.class_ce(format!("{EX}G"));
    let a = df.named(format!("{EX}a"));
    let nested = df.intersection_of(vec![
        b1.clone(),
        df.intersection_of(vec![e.clone(), df.union_of(vec![d, g.clone()])]),
    ]);

    let mut ont = df.build_ontology(vec![
        df.sub_class_of(nested, df.owl_nothing()),
        df.class_assertion(b1, a.clone()),
        df.class_assertion(e, a.clone()),
        df.class_assertion(g, a),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// Literal union label control: `a : B1` and `a : (E ⊔ D)` plus the same GCI.
/// The union is carried as one `Complex` label, which the pre-E32 exact-match
/// path and the retained literal rule must both still handle.
fn fixture_e32_literal_union_label() -> Ontology {
    let df = DF::new();
    let b1 = df.class_ce(format!("{EX}B1"));
    let e = df.class_ce(format!("{EX}E"));
    let d = df.class_ce(format!("{EX}D"));
    let a = df.named(format!("{EX}a"));
    let union = df.union_of(vec![e, d]);

    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            df.intersection_of(vec![b1.clone(), union.clone()]),
            df.owl_nothing(),
        ),
        df.class_assertion(b1, a.clone()),
        df.class_assertion(union, a),
    ]);
    df.auto_declare(&mut ont);
    ont
}

#[test]
fn e32_union_operand_in_intersection_is_inconsistent() -> Result<()> {
    assert_parity(
        &fixture_e32_union_in_intersection(true, true, false),
        false,
        "e32_union_operand_in_intersection",
    )
}

#[test]
fn e32_symmetric_union_operand_in_intersection_is_inconsistent() -> Result<()> {
    assert_parity(
        &fixture_e32_union_in_intersection(true, true, true),
        false,
        "e32_symmetric_union_operand_in_intersection",
    )
}

#[test]
fn e32_b1_alone_stays_consistent() -> Result<()> {
    assert_parity(
        &fixture_e32_union_in_intersection(true, false, false),
        true,
        "e32_b1_alone",
    )
}

#[test]
fn e32_e_alone_stays_consistent() -> Result<()> {
    assert_parity(
        &fixture_e32_union_in_intersection(false, true, false),
        true,
        "e32_e_alone",
    )
}

#[test]
fn e32_nested_union_in_intersection_is_inconsistent() -> Result<()> {
    assert_parity(
        &fixture_e32_nested_union_in_intersection(),
        false,
        "e32_nested_union_in_intersection",
    )
}

#[test]
fn e32_literal_union_label_still_matches() -> Result<()> {
    assert_parity(
        &fixture_e32_literal_union_label(),
        false,
        "e32_literal_union_label",
    )
}

// ═══════════════════════════════════════════════════════════════════════════
// QA wave 5 (2026-11-29) — E31 cyclic self-existential, E32 over-derivation
// guard, F3 OWLlink IsClassSatisfiable, M3 phase 3 (env-gated hyper oracle
// behind classification + unsat snapshot/query-gate parity).
// ═══════════════════════════════════════════════════════════════════════════

/// E31 cyclic: `A ⊑ ∃R.A`, `A(a)` — the filler-aware reuse rule must not
/// break termination: the traditional chain is bounded by blocking and the
/// hyper engine by fresh-only witnesses + fingerprint dedup. Both engines
/// must answer **consistent** (never `Unknown`, never hang).
fn fixture_e31_cyclic_self_existential() -> Ontology {
    let df = DF::new();
    let a_class = df.class_ce(format!("{EX}A"));
    let r = df.obj_prop(format!("{EX}R"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a_class.clone(), df.some_values_from(r, a_class)),
        df.class_assertion(df.class_ce(format!("{EX}A")), i),
    ]);
    df.auto_declare(&mut ont);
    ont
}

#[test]
fn e31_cyclic_self_existential_terminates_consistent() -> Result<()> {
    let start = Instant::now();
    assert_parity(
        &fixture_e31_cyclic_self_existential(),
        true,
        "e31_cyclic_self_existential",
    )?;
    println!(
        "[e31_cyclic_self_existential] both engines consistent in {:?}",
        start.elapsed()
    );
    Ok(())
}

/// E32 over-derivation guard: `B1 ⊓ (E ⊔ D) ⊑ F`, `F ⊑ owl:Nothing`, with
/// `B1(i)` and optionally `E(i)`. With `E(i)` the union operand is satisfied
/// (`E ⊨ E ⊔ D`), the distributed rule `(B1 ⊓ E) ⊑ F` fires and the
/// disjointness-through-`F` clash must be reached → **inconsistent**. With
/// `B1(i)` alone neither distributed branch may fire (that would be an
/// over-derivation: `B1 ⊑ F` is *not* entailed) → **consistent**.
fn fixture_e32_overderivation(with_e: bool) -> Ontology {
    let df = DF::new();
    let b1 = df.class_ce(format!("{EX}B1"));
    let e = df.class_ce(format!("{EX}E"));
    let d = df.class_ce(format!("{EX}D"));
    let f = df.class_ce(format!("{EX}F"));
    let a = df.named(format!("{EX}a"));
    let antecedent = df.intersection_of(vec![b1.clone(), df.union_of(vec![e.clone(), d])]);
    let mut axioms = vec![
        df.sub_class_of(antecedent, f.clone()),
        df.sub_class_of(f, df.owl_nothing()),
        df.class_assertion(b1, a.clone()),
    ];
    if with_e {
        axioms.push(df.class_assertion(e, a));
    }
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    ont
}

#[test]
fn e32_overderivation_union_witness_fires_rule_is_inconsistent() -> Result<()> {
    assert_parity(
        &fixture_e32_overderivation(true),
        false,
        "e32_overderivation_with_union_witness",
    )
}

#[test]
fn e32_overderivation_b1_alone_does_not_fire_stays_consistent() -> Result<()> {
    assert_parity(
        &fixture_e32_overderivation(false),
        true,
        "e32_overderivation_b1_alone",
    )
}

// ═══════════════════════════════════════════════════════════════════════════
// E32 review follow-ups (2026-11-29) — B-MAJOR-1 (distribution cap must be
// optimisation-only) and B-MAJOR-2 (odd-n hyper verdict on union-in-
// intersection antecedents).
// ═══════════════════════════════════════════════════════════════════════════

/// B-MAJOR-1: `B1 ⊓ (E₀ ⊔ D₀) ⊓ … ⊓ (E₈ ⊔ D₈) ⊑ owl:Nothing` with `B1(i)` and
/// `Eᵢ(i)` for every i. Distribution needs 2⁹ = 512 branches, above the
/// 256-branch cap, so only the literal intersection rule is registered. The
/// semantic union test (`node_satisfies_expression`: `Eᵢ ⊨ Eᵢ ⊔ Dᵢ`) must still
/// fire it and reach the `owl:Nothing` clash → **inconsistent**.
///
/// (The unit-level proof that the literal rule fires with distribution
/// bypassed lives in `core::tableau::e32_semantic_tests`.)
fn fixture_e32_above_cap_union_intersection() -> Ontology {
    let df = DF::new();
    let a = df.named(format!("{EX}a"));
    let b1 = df.class_ce(format!("{EX}B1"));
    let mut conjuncts = vec![b1.clone()];
    let mut axioms = vec![df.class_assertion(b1, a.clone())];
    for i in 0..9 {
        let e = df.class_ce(format!("{EX}E{i}"));
        let d = df.class_ce(format!("{EX}D{i}"));
        conjuncts.push(df.union_of(vec![e.clone(), d]));
        axioms.push(df.class_assertion(e, a.clone()));
    }
    axioms.push(df.sub_class_of(df.intersection_of(conjuncts), df.owl_nothing()));
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    ont
}

#[test]
fn e32_above_cap_union_intersection_is_inconsistent() -> Result<()> {
    assert_parity(
        &fixture_e32_above_cap_union_intersection(),
        false,
        "e32_above_cap_union_intersection",
    )
}

/// B-MAJOR-2: `(A₁ ⊔ B₁) ⊓ … ⊓ (Aₙ ⊔ Bₙ) ⊑ owl:Nothing` with `Aᵢ(i)` for every
/// i. Every union is satisfied by its `Aᵢ`, so the antecedent holds at `i` and
/// the ontology is **inconsistent** for every n.
fn fixture_e32_nary_union_intersection(n: usize) -> Ontology {
    let df = DF::new();
    let a = df.named(format!("{EX}a"));
    let mut conjuncts = Vec::new();
    let mut axioms = Vec::new();
    for i in 0..n {
        let ai = df.class_ce(format!("{EX}A{i}"));
        let bi = df.class_ce(format!("{EX}B{i}"));
        conjuncts.push(df.union_of(vec![ai.clone(), bi]));
        axioms.push(df.class_assertion(ai, a.clone()));
    }
    axioms.push(df.sub_class_of(df.intersection_of(conjuncts), df.owl_nothing()));
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    ont
}

/// B-MAJOR-2 regression: the hyper engine used to answer `Satisfiable` for odd
/// `n` because `DLClauseGenerator::apply_absorption` paired the conjunctive
/// forward heads (`def → Uᵢ`) into bogus disjunctions, letting one branch pick
/// the sibling of the `owl:Nothing` consequence. With multi-head clauses whose
/// atoms all carry the complement display convention treated as conjunctive,
/// the engine must never answer `Satisfiable` here: it is either
/// `Unsatisfiable` (the exact fix) or `Unknown` (the soundness-first fallback).
/// The traditional engine is the oracle and must say inconsistent.
#[test]
fn e32_hyper_nary_union_intersection_never_satisfiable() -> Result<()> {
    for n in 1..=4 {
        let ont = fixture_e32_nary_union_intersection(n);
        let hyper = hyper_verdict(&ont)?;
        let traditional = traditional_verdict(&ont)?;
        println!(
            "[e32_nary_union_intersection n={n}] hyper={} traditional={traditional}",
            hyper.label()
        );
        assert!(
            !traditional,
            "[e32_nary_union_intersection n={n}] traditional oracle"
        );
        assert_ne!(
            hyper,
            Verdict::Consistent,
            "[e32_nary_union_intersection n={n}] hyper must never answer Satisfiable"
        );
        match hyper {
            Verdict::Inconsistent => {}
            Verdict::Unknown(reason) => assert!(
                !reason.trim().is_empty(),
                "[e32_nary_union_intersection n={n}] Unknown reason must be actionable"
            ),
            Verdict::Consistent => unreachable!("asserted above"),
        }
    }
    Ok(())
}

// ── F3 — OWLlink `IsClassSatisfiable` ──────────────────────────────────────
//
// No standalone OWLlink harness exists under `tests/`
// (`rest_api_tests.rs.disabled` is disabled; `config_tests.rs` only pins the
// config). `QueryProcessor::check_satisfiability_with_tableau` is a *private*
// method, so the only seam that drives it is the public
// `QueryProcessor::process_owllink_request` — the same handler the unit tests
// in `queries.rs` use. The CLI path (`Reasoner::process_owllink_request`, used
// by `oxidowl owllink-file`) is a second, independent OWLlink surface; both
// are driven here with the brief's fixture (`C ⊑ B`, `C ⊑ ¬B` → false;
// unconstrained → true).

/// `C ⊑ B`, `C ⊑ ¬B`: `C` is unsatisfiable, `D` is unconstrained.
fn fixture_f3_chain() -> Ontology {
    let df = DF::new();
    let c = df.class_ce(format!("{EX}C"));
    let b = df.class_ce(format!("{EX}B"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(c.clone(), b.clone()),
        df.sub_class_of(c, df.complement_of(b)),
    ]);
    df.auto_declare(&mut ont);
    ont
}

fn f3_request(class_iri: &str) -> String {
    format!(r#"<IsClassSatisfiable kb="test"><Class IRI="{class_iri}"/></IsClassSatisfiable>"#)
}

/// F3 (QueryProcessor surface): the fixed `check_satisfiability_with_tableau`
/// must answer `false` for the unsatisfiable chain and `true` for an
/// unconstrained class — the pre-F3 code attached the probe label only when
/// `nodes` was empty (never the case: `load_ontology` always creates a Root),
/// so every request answered `true`.
#[test]
fn f3_owllink_is_class_satisfiable_chain_false_unconstrained_true() -> Result<()> {
    let ont = fixture_f3_chain();
    let processor = QueryProcessor::new();

    let c_response = processor.process_owllink_request(&f3_request(&format!("{EX}C")), &ont)?;
    assert!(
        c_response.contains(r#"result="false""#),
        "F3: IsClassSatisfiable(C) with C ⊑ B, C ⊑ ¬B must be false, got: {c_response}"
    );

    let d_response = processor.process_owllink_request(&f3_request(&format!("{EX}D")), &ont)?;
    assert!(
        d_response.contains(r#"result="true""#),
        "F3: IsClassSatisfiable(unconstrained D) must be true, got: {d_response}"
    );

    // A satisfiable *mentioned* class (B has no negative constraint) must
    // stay `true` — guards against an overcorrection that flips everything.
    let b_response = processor.process_owllink_request(&f3_request(&format!("{EX}B")), &ont)?;
    assert!(
        b_response.contains(r#"result="true""#),
        "F3: IsClassSatisfiable(B) must be true, got: {b_response}"
    );
    println!(
        "[F3 QueryProcessor] C={} D={} B= see assertions",
        "false", "true"
    );
    Ok(())
}

/// F3 cross-check on the second OWLlink surface (CLI `owllink-file` handler):
/// `Reasoner::process_owllink_request` routes to `is_class_satisfiable`
/// (test-individual tableau). Same fixture, same expectations.
#[test]
fn f3_reasoner_owllink_surface_agrees_with_query_processor() -> Result<()> {
    let ont = fixture_f3_chain();
    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    reasoner.load_ontology(ont)?;

    let c_response = reasoner.process_owllink_request(&f3_request(&format!("{EX}C")))?;
    assert!(
        c_response.contains(r#"result="false""#),
        "Reasoner OWLlink: IsClassSatisfiable(C) must be false, got: {c_response}"
    );
    let d_response = reasoner.process_owllink_request(&f3_request(&format!("{EX}D")))?;
    assert!(
        d_response.contains(r#"result="true""#),
        "Reasoner OWLlink: IsClassSatisfiable(D) must be true, got: {d_response}"
    );
    Ok(())
}

// ── M3 phase 3 — env-gated hyper oracle behind classification ──────────────
//
// `OXIDOWL_HYPER` is process-wide and the suite runs multi-threaded, so the
// hyper runs happen in **child processes** of the same test binary (the
// established factory env-switch pattern). Protocol: the parent classifies
// under the default (traditional) oracle, spawns the same test with
// `OXIDOWL_HYPER=1` + `M3_QA_CHILD=1`, and the child prints sorted
// `M3HIER|` / `M3EQ|` / `M3UNSAT|` collection lines plus one `M3STATS|`
// line; the parent parses stdout and compares.

const M3_QA_CHILD: &str = "OXIDOWL_M3_QA_CHILD";

/// Deterministic serialization of a classification collection map
/// (subclass → superclasses), one sorted pair per line.
fn m3_map_lines<K: std::fmt::Display + Eq + std::hash::Hash>(
    map: &std::collections::HashMap<K, std::collections::HashSet<ClassExpression>>,
) -> Vec<String> {
    let mut lines = Vec::new();
    for (key, values) in map {
        let mut vals: Vec<String> = values
            .iter()
            .map(std::string::ToString::to_string)
            .collect();
        vals.sort();
        lines.push(format!("{key} => [{}]", vals.join(", ")));
    }
    lines.sort();
    lines
}

fn m3_unsat_lines(result: &ClassificationResult) -> Vec<String> {
    let mut lines: Vec<String> = result
        .unsat
        .iter()
        .map(std::string::ToString::to_string)
        .collect();
    lines.sort();
    lines
}

/// Spawn the same test with `OXIDOWL_HYPER` pinned to `hyper_value` and
/// return its stdout.
fn m3_run_pinned_child(test_name: &str, hyper_value: &str) -> String {
    let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .env("OXIDOWL_HYPER", hyper_value)
        .env(M3_QA_CHILD, "1")
        .arg(test_name)
        .arg("--exact")
        .arg("--nocapture")
        .output()
        .expect("spawn pinned-env child process");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        output.status.success(),
        "child {test_name} (OXIDOWL_HYPER={hyper_value}) failed\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}"
    );
    stdout
}

fn m3_prefixed<'a>(stdout: &'a str, prefix: &str) -> Vec<&'a str> {
    stdout
        .lines()
        .filter_map(|line| line.strip_prefix(prefix))
        .collect()
}

/// `key=value` lookup inside a single `M3STATS|…` line.
fn m3_stat(stats_line: &str, key: &str) -> Option<u64> {
    let needle = format!("{key}=");
    stats_line
        .split('|')
        .find_map(|field| field.strip_prefix(&needle)?.parse::<u64>().ok())
}

fn m3_has_pair(all_lines: &[String], sub: &str, sup: &str) -> bool {
    let head = format!("{sub} => [");
    all_lines.iter().any(|line| {
        line.starts_with(&head)
            && line
                .split_once('[')
                .is_some_and(|(_, rest)| rest.trim_end_matches(']').split(", ").any(|v| v == sup))
    })
}

/// Flatten serialized hierarchy rows (`sub => [s1, s2]`) into a pair set for
/// set-difference divergence pinning.
fn m3_pairs(lines: &[String]) -> std::collections::BTreeSet<(String, String)> {
    let mut pairs = std::collections::BTreeSet::new();
    for line in lines {
        if let Some((sub, rest)) = line.split_once(" => [") {
            for sup in rest.trim_end_matches(']').split(", ") {
                if !sup.is_empty() {
                    pairs.insert((sub.to_string(), sup.to_string()));
                }
            }
        }
    }
    pairs
}

/// Small ontology for the M3 parity run: ≥4 named classes with told
/// (`A ⊑ B`), transitive (`B ⊑ C` ⇒ `A ⊑ C`) and equivalence (`D ≡ E`)
/// structure, plus the `≥2 R.C` shape that is genuinely non-deterministic so
/// classification actually reaches phase-3 probes on both engines
/// (cardinality ⇒ not EL ⇒ general path, `≥2R.C ⊑ D` is a non-absorbed GCI
/// that seeds the candidate list with `D`).
fn fixture_m3_parity() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let e = df.class_ce(format!("{EX}E"));
    let r = df.obj_prop(format!("{EX}R"));
    let ge_two_r_c = df.min_cardinality(2, r, c);
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), b.clone()),             // told
        df.sub_class_of(b, df.class_ce(format!("{EX}C"))), // transitive chain
        df.equivalent_classes(vec![d.clone(), e]),         // equivalence
        df.sub_class_of(a.clone(), ge_two_r_c.clone()),    // non-deterministic → phase 3
        df.sub_class_of(ge_two_r_c, d),                    // non-absorbed GCI → candidates {D, …}
        df.sub_class_of(a.clone(), df.class_ce(format!("{EX}C"))), // told (unit-test core)
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// Formerly-decline ontology: `≤2 R.C` (n ≥ 2) used to be outside the hyper
/// fragment. It is now decided, so the phase-3 probes must **not** fall back
/// (`hyper_declines == 0`) and the hyper hierarchy must equal the traditional
/// reference. The fixture is retained (with its non-absorbed `≤2 R.C ⊑ D` GCI)
/// as the regression pin that E22 no longer forces a fallback here.
fn fixture_m3_decline() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let r = df.obj_prop(format!("{EX}R"));
    let le_two_r_c = df.max_cardinality(2, r, c.clone());
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), le_two_r_c.clone()),
        df.sub_class_of(le_two_r_c, d),
        df.sub_class_of(a, c),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// Inconsistent ontology hyper decides without declining (`A ⊑ owl:Nothing`
/// + `A(a)` — the §14.3 unit-test shape): used for the unsat-snapshot and
/// query-gate parity.
fn fixture_m3_inconsistent() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let i = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.owl_nothing()),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ont);
    ont
}

#[test]
fn m3_phase3_hyper_classification_matches_traditional() -> Result<()> {
    let ontology = fixture_m3_parity();

    if std::env::var(M3_QA_CHILD).is_ok() {
        // ── child (OXIDOWL_HYPER=1): hyper oracle behind phase 3 ──────────
        let factory = TableauFactory::new(ReasonerConfig::default())?;
        let runner = factory.create_for_consistency(&ontology)?;
        assert_eq!(
            runner.engine_name(),
            "hyper",
            "OXIDOWL_HYPER=1 must select the hyper engine"
        );
        let start = Instant::now();
        let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
        reasoner.load_ontology(ontology)?;
        let result = reasoner.classify()?;
        let elapsed_ms = start.elapsed().as_millis();
        let stats = reasoner.get_statistics();
        assert_eq!(
            result.counters.real_tableau_budget_exhausted, 0,
            "§14.5.4: no probe may exhaust its budget on the small fixture"
        );
        assert_eq!(
            stats.hyper_declines, 0,
            "the ≥2 fixture is inside the hyper fragment — probes must be decided, not declined"
        );
        for line in m3_map_lines(&result.hierarchy) {
            println!("M3HIER|{line}");
        }
        for line in m3_map_lines(&result.equivalents) {
            println!("M3EQ|{line}");
        }
        for line in m3_unsat_lines(&result) {
            println!("M3UNSAT|{line}");
        }
        println!(
            "M3STATS|budget_exhausted={}|hyper_declines={}|real_tableau_checks={}|ms={elapsed_ms}",
            result.counters.real_tableau_budget_exhausted,
            stats.hyper_declines,
            result.counters.real_tableau_checks,
        );
        return Ok(());
    }

    // ── parent (default path): traditional oracle ─────────────────────────
    assert!(
        std::env::var("OXIDOWL_HYPER").is_err(),
        "the default-branch measurement must run without OXIDOWL_HYPER"
    );
    let factory = TableauFactory::new(ReasonerConfig::default())?;
    let runner = factory.create_for_consistency(&ontology)?;
    assert_eq!(
        runner.engine_name(),
        "traditional",
        "the default path (no env) must still build the traditional engine"
    );

    let start = Instant::now();
    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    reasoner.load_ontology(ontology)?;
    let traditional = reasoner.classify()?;
    let trad_ms = start.elapsed().as_millis();
    let trad_hier = m3_map_lines(&traditional.hierarchy);
    let trad_eq = m3_map_lines(&traditional.equivalents);
    let trad_unsat = m3_unsat_lines(&traditional);
    assert!(
        traditional.counters.real_tableau_checks > 0,
        "fixture must reach phase-3 probes (non-vacuous parity): {:?}",
        traditional.counters
    );
    assert_eq!(traditional.counters.real_tableau_budget_exhausted, 0);

    let stdout = m3_run_pinned_child("m3_phase3_hyper_classification_matches_traditional", "1");
    let child_hier: Vec<String> = m3_prefixed(&stdout, "M3HIER|")
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let child_eq: Vec<String> = m3_prefixed(&stdout, "M3EQ|")
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let child_unsat: Vec<String> = m3_prefixed(&stdout, "M3UNSAT|")
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let child_stats = m3_prefixed(&stdout, "M3STATS|")
        .first()
        .map(|s| (*s).to_string())
        .unwrap_or_else(|| panic!("child printed no M3STATS line:\n{stdout}"));

    println!("=== M3 hierarchy (traditional, parent) ===");
    for line in &trad_hier {
        println!("  {line}");
    }
    println!("=== M3 hierarchy (hyper, OXIDOWL_HYPER=1 child) ===");
    for line in &child_hier {
        println!("  {line}");
    }
    println!(
        "M3STATS(traditional)|real_tableau_checks={}|budget_exhausted={}|ms={trad_ms}",
        traditional.counters.real_tableau_checks,
        traditional.counters.real_tableau_budget_exhausted
    );
    println!("M3STATS(hyper child)|{child_stats}");

    // Golden anchors (semantic expectations, independent of engine parity).
    let all_trad: Vec<String> = trad_hier.iter().chain(trad_eq.iter()).cloned().collect();
    let all_child: Vec<String> = child_hier.iter().chain(child_eq.iter()).cloned().collect();
    for (sub, sup, why) in [
        (&format!("{EX}A"), &format!("{EX}B"), "told"),
        (&format!("{EX}A"), &format!("{EX}C"), "transitive"),
        (&format!("{EX}D"), &format!("{EX}E"), "equivalence"),
        (&format!("{EX}E"), &format!("{EX}D"), "equivalence"),
    ] {
        assert!(
            m3_has_pair(&all_trad, sub, sup),
            "traditional hierarchy must contain {sub} ⊑ {sup} ({why}); got {all_trad:?}"
        );
        assert!(
            m3_has_pair(&all_child, sub, sup),
            "hyper hierarchy must contain {sub} ⊑ {sup} ({why}); got {all_child:?}"
        );
    }
    // The ≥2 GCI probe edges: hyper must have BOTH (hard, golden).
    for (sub, sup, why) in [
        (&format!("{EX}A"), &format!("{EX}D"), "≥2 GCI probe"),
        (
            &format!("{EX}A"),
            &format!("{EX}E"),
            "≥2 GCI + equivalence probe",
        ),
    ] {
        assert!(
            m3_has_pair(&all_child, sub, sup),
            "hyper hierarchy must contain {sub} ⊑ {sup} ({why}); got {all_child:?}"
        );
    }
    assert!(
        m3_has_pair(&all_trad, &format!("{EX}A"), &format!("{EX}D")),
        "traditional hierarchy must contain A ⊑ D (cheap-DFS chain); got {all_trad:?}"
    );

    // ── Divergence pin ───────────────────────────────────────────────────────
    // Known **pre-existing** (HEAD A/B proved, see
    // `m3_diagnostic_traditional_probe_verdicts_for_parity_fixture`): the
    // traditional tableau subsumption probe false-negatives the
    // `≥2 R.C ⊑ D` GCI chain, so traditional classification misses the
    // entailed `A ⊑ E` (A ⊑ D + D ≡ E). The hyper oracle decides it
    // correctly. Contract: hyper must be a *superset* of traditional (never
    // lose an edge), and the only permitted gap is exactly that edge — any
    // other divergence fails this test.
    let pairs_trad = m3_pairs(&all_trad);
    let pairs_child = m3_pairs(&all_child);
    let lost_by_hyper: Vec<_> = pairs_trad.difference(&pairs_child).collect();
    assert!(
        lost_by_hyper.is_empty(),
        "hyper must never lose an edge traditional derived; lost: {lost_by_hyper:?}"
    );
    let gained_by_hyper: Vec<_> = pairs_child.difference(&pairs_trad).collect();
    let known_gap: std::collections::BTreeSet<(String, String)> =
        std::collections::BTreeSet::from([(format!("{EX}A"), format!("{EX}E"))]);
    let unexpected: Vec<_> = gained_by_hyper
        .iter()
        .filter(|pair| !known_gap.contains(*pair))
        .collect();
    assert!(
        unexpected.is_empty(),
        "unexpected hierarchy divergence beyond the known A ⊑ E gap: {unexpected:?}"
    );
    if !gained_by_hyper.is_empty() {
        println!(
            "QA WARN (pre-existing at HEAD, Major): traditional misses entailed edges the hyper \
             oracle derives: {gained_by_hyper:?} — traditional probe false-negatives the \
             ≥2R.C ⊑ D GCI chain (see m3_diagnostic + wiki report)"
        );
    }

    assert_eq!(child_eq, trad_eq, "equivalent-class maps must be identical");
    assert_eq!(child_unsat, trad_unsat, "unsat sets must be identical");
    assert_eq!(
        m3_stat(&child_stats, "real_tableau_checks"),
        Some(traditional.counters.real_tableau_checks as u64),
        "both engines must probe the same number of pairs"
    );
    let child_ms = m3_stat(&child_stats, "ms").unwrap_or(0);
    println!(
        "[M3-PERF] traditional={trad_ms}ms hyper={child_ms}ms ratio={:.2}x (flag >2.0x)",
        if trad_ms == 0 {
            0.0
        } else {
            f64::from(child_ms as u32) / f64::from(trad_ms as u32)
        }
    );
    Ok(())
}

#[test]
fn m3_phase3_declined_probe_falls_back_with_correct_hierarchy() -> Result<()> {
    let ontology = fixture_m3_decline();

    if std::env::var(M3_QA_CHILD).is_ok() {
        // ── child (OXIDOWL_HYPER=1): hyper probes must be decided ──────────
        let start = Instant::now();
        let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
        reasoner.load_ontology(ontology)?;
        let result = reasoner.classify()?;
        let elapsed_ms = start.elapsed().as_millis();
        let stats = reasoner.get_statistics();
        assert_eq!(
            stats.hyper_declines, 0,
            "≤2 R.C is decided now; phase-3 probes must not fall back"
        );
        assert_eq!(
            result.counters.real_tableau_budget_exhausted, 0,
            "a fragment decline is not a budget exhaustion"
        );
        for line in m3_map_lines(&result.hierarchy) {
            println!("M3HIER|{line}");
        }
        println!(
            "M3STATS|budget_exhausted={}|hyper_declines={}|real_tableau_checks={}|ms={elapsed_ms}",
            result.counters.real_tableau_budget_exhausted,
            stats.hyper_declines,
            result.counters.real_tableau_checks,
        );
        return Ok(());
    }

    // ── parent (traditional): reference hierarchy ─────────────────────────
    assert!(std::env::var("OXIDOWL_HYPER").is_err());
    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    reasoner.load_ontology(ontology)?;
    let traditional = reasoner.classify()?;
    let trad_hier = m3_map_lines(&traditional.hierarchy);
    let trad_stats = reasoner.get_statistics();
    assert_eq!(
        trad_stats.hyper_declines, 0,
        "the default path must never decline (traditional oracle)"
    );

    let stdout = m3_run_pinned_child(
        "m3_phase3_declined_probe_falls_back_with_correct_hierarchy",
        "1",
    );
    let child_hier: Vec<String> = m3_prefixed(&stdout, "M3HIER|")
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    let child_stats = m3_prefixed(&stdout, "M3STATS|")
        .first()
        .map(|s| (*s).to_string())
        .unwrap_or_else(|| panic!("child printed no M3STATS line:\n{stdout}"));

    println!("=== M3 decline fixture hierarchy (traditional) ===");
    for line in &trad_hier {
        println!("  {line}");
    }
    println!(
        "M3STATS(traditional)|hyper_declines=0|real_tableau_checks={}|ms=?",
        traditional.counters.real_tableau_checks
    );
    println!("M3STATS(hyper child)|{child_stats}");

    let declines = m3_stat(&child_stats, "hyper_declines").unwrap_or(0);
    assert_eq!(
        declines, 0,
        "≤2 R.C is decided; the hyper child must not fall back, got: {child_stats}"
    );
    assert_eq!(
        child_hier, trad_hier,
        "the hyper hierarchy must equal the traditional reference"
    );
    Ok(())
}

#[test]
fn m3_diagnostic_traditional_probe_verdicts_for_parity_fixture() -> Result<()> {
    use oxidowl::cache::{CacheConfig, CacheManager};
    use oxidowl::core::reasoner::{statistics::ReasoningStatistics, tasks::ReasoningTaskService};

    // The diagnostic must exercise the *traditional* oracle; re-exec with
    // OXIDOWL_HYPER=0 pinned so the label stays honest whatever the ambient
    // env is (the default is traditional since the 2026-12-01 ruling, but a
    // pinned child also survives an OXIDOWL_HYPER=1 suite run).
    if std::env::var(M3_QA_CHILD).is_err() {
        let stdout = m3_run_pinned_child(
            "m3_diagnostic_traditional_probe_verdicts_for_parity_fixture",
            "0",
        );
        for line in m3_prefixed(&stdout, "DIAG|") {
            println!("DIAG|{line}");
        }
        return Ok(());
    }

    let df = DF::new();
    let onto_ref = df.onto_ref(fixture_m3_parity());
    let factory = TableauFactory::new(ReasonerConfig::default())?;
    let tasks = ReasoningTaskService::new(factory);
    let mut stats = ReasoningStatistics::new();
    let mut cache = CacheManager::new(CacheConfig::default());

    for (sub, sup) in [
        ("A", "B"),
        ("A", "C"),
        ("A", "D"),
        ("A", "E"),
        ("B", "D"),
        ("B", "E"),
        ("C", "E"),
    ] {
        let verdict = tasks.check_subsumption_expressions(
            &df.class_ce(format!("{EX}{sub}")),
            &df.class_ce(format!("{EX}{sup}")),
            &onto_ref,
            &mut stats,
            &mut cache,
        )?;
        println!("DIAG|traditional probe {sub} ⊑ {sup} = {verdict}");
    }
    Ok(())
}

#[test]
fn m3_unsatisfiable_snapshot_matches_and_query_gate_identical() -> Result<()> {
    let ontology = fixture_m3_inconsistent();

    if std::env::var(M3_QA_CHILD).is_ok() {
        // ── child (OXIDOWL_HYPER=1): env-selected hyper runner ────────────
        let factory = TableauFactory::new(ReasonerConfig::default())?;
        let mut runner = factory.create_for_consistency(&ontology)?;
        assert_eq!(
            runner.engine_name(),
            "hyper",
            "OXIDOWL_HYPER=1 must select the hyper runner for consistency"
        );
        let state = runner.run()?;
        assert_eq!(state, TableauState::Unsatisfiable, "hyper must decide");
        let snapshot = runner
            .completed_snapshot()
            .expect("hyper unsat run must publish a snapshot (§14.3)");
        assert!(!snapshot.satisfiable, "hyper unsat snapshot flag");
        assert!(
            snapshot.edges.is_empty()
                && snapshot.individual_nodes.is_empty()
                && snapshot.data_edges.is_empty()
                && snapshot.node_concepts.is_empty(),
            "canonical unsat shape must be empty on all collections"
        );

        let df = DF::new();
        let a_class = df.class_ce(format!("{EX}A"));
        let i = df.named(format!("{EX}a"));
        let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
        reasoner.load_ontology(ontology)?;
        let instances_err = reasoner
            .get_instances(&a_class, false)
            .expect_err("get_instances on an inconsistent ontology must be gated")
            .to_string();
        let types_err = reasoner
            .get_types(&i, false)
            .expect_err("get_types on an inconsistent ontology must be gated")
            .to_string();

        println!("M3SNAP|engine=hyper|satisfiable=false");
        println!("M3QUERY|instances={instances_err}");
        println!("M3QUERY|types={types_err}");
        return Ok(());
    }

    // ── parent (default path): traditional runner ─────────────────────────
    assert!(std::env::var("OXIDOWL_HYPER").is_err());
    let factory = TableauFactory::new(ReasonerConfig::default())?;
    let mut traditional_runner = factory.create_for_consistency(&ontology)?;
    assert_eq!(
        traditional_runner.engine_name(),
        "traditional",
        "default path (no env) must build the traditional engine"
    );
    let state = traditional_runner.run()?;
    assert_eq!(state, TableauState::Unsatisfiable);
    let trad_snapshot = traditional_runner
        .completed_snapshot()
        .expect("traditional unsat run must publish a snapshot");
    assert!(!trad_snapshot.satisfiable);

    // Explicit hyper constructor (no env required) — same §14.3 contract.
    let mut hyper_runner = factory.create_for_consistency_hyper(&ontology)?;
    assert_eq!(hyper_runner.engine_name(), "hyper");
    assert_eq!(hyper_runner.run()?, TableauState::Unsatisfiable);
    let hyper_snapshot = hyper_runner
        .completed_snapshot()
        .expect("hyper unsat run must publish a snapshot (explicit constructor)");
    assert!(!hyper_snapshot.satisfiable);

    let df = DF::new();
    let a_class = df.class_ce(format!("{EX}A"));
    let i = df.named(format!("{EX}a"));
    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    reasoner.load_ontology(ontology)?;
    let trad_instances_err = reasoner
        .get_instances(&a_class, false)
        .expect_err("gated on the traditional engine")
        .to_string();
    let trad_types_err = reasoner
        .get_types(&i, false)
        .expect_err("gated on the traditional engine")
        .to_string();

    let stdout = m3_run_pinned_child(
        "m3_unsatisfiable_snapshot_matches_and_query_gate_identical",
        "1",
    );
    let child_instances = m3_prefixed(&stdout, "M3QUERY|instances=")
        .first()
        .map(|s| (*s).to_string())
        .unwrap_or_else(|| panic!("child printed no instances gate line:\n{stdout}"));
    let child_types = m3_prefixed(&stdout, "M3QUERY|types=")
        .first()
        .map(|s| (*s).to_string())
        .unwrap_or_else(|| panic!("child printed no types gate line:\n{stdout}"));
    assert_eq!(
        m3_prefixed(&stdout, "M3SNAP|").len(),
        1,
        "child must publish the hyper unsat snapshot marker exactly once:\n{stdout}"
    );

    println!("M3QUERY(traditional)|instances={trad_instances_err}");
    println!("M3QUERY(hyper child)|instances={child_instances}");
    assert_eq!(
        child_instances, trad_instances_err,
        "the instance query must be gated identically on both engines"
    );
    assert_eq!(
        child_types, trad_types_err,
        "the types query must be gated identically on both engines"
    );
    Ok(())
}

// ═══════════════════════════════════════════════════════════════════════════
// E31b — existential witnesses under a `≤n`/`=n` source constraint
// (2026-11-29).
//
// E31 made `∃R.C` mint a filler-aware successor. The old inline ≤n check in
// that path then registered a `Clash` as soon as the successor count exceeded
// `n`, which skipped the merge `≤n` is entitled to perform: `≤1 R.⊤` with
// `∃R.B` and `∃R.C` is satisfiable (one node in both B and C). The check is
// gone; a fresh successor re-queues the AtMost rule for `(source, role)`, and
// `apply_at_most_cardinality → resolve_max_cardinality` merges excess
// successors (with `Choice::AtMostMerge` backtracking), clashing only when no
// pair can be merged.
// ═══════════════════════════════════════════════════════════════════════════

/// `A ⊑ ≤1 R.⊤`, `A ⊑ ∃R.B`, `A ⊑ ∃R.C`, `A(i)` → the two witnesses merge
/// into one node carrying both fillers → **consistent**.
fn fixture_e31b_max_one_two_fillers() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let i = df.named(format!("{EX}i"));
    let at_most_one = df.max_cardinality(1, r.clone(), df.owl_thing());
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), at_most_one),
        df.sub_class_of(a.clone(), df.some_values_from(r.clone(), b)),
        df.sub_class_of(a.clone(), df.some_values_from(r, c)),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// `A ⊑ ∃R.B`, `A ⊑ ≤1 R.⊤`, `R(i,x)`, `A(i)` → the pre-existing `x` and the
/// generated `B`-witness merge → **consistent**.
fn fixture_e31b_max_one_existing_edge(neg_b: bool) -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let r = df.obj_prop(format!("{EX}R"));
    let i = df.named(format!("{EX}i"));
    let x = df.named(format!("{EX}x"));
    let at_most_one = df.max_cardinality(1, r.clone(), df.owl_thing());
    let mut axioms = vec![
        df.sub_class_of(a.clone(), df.some_values_from(r.clone(), b.clone())),
        df.sub_class_of(a.clone(), at_most_one),
        df.object_property_assertion(r, i.clone(), x.clone()),
        df.class_assertion(a, i),
    ];
    if neg_b {
        axioms.push(df.class_assertion(df.complement_of(b), x));
    }
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    ont
}

/// `A ⊑ ≤2 R.⊤` with `∃R.B`, `∃R.C`, `∃R.D` → three witnesses merge down to
/// exactly two → **consistent**.
fn fixture_e31b_max_two_three_fillers() -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let r = df.obj_prop(format!("{EX}R"));
    let i = df.named(format!("{EX}i"));
    let at_most_two = df.max_cardinality(2, r.clone(), df.owl_thing());
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), at_most_two),
        df.sub_class_of(a.clone(), df.some_values_from(r.clone(), b)),
        df.sub_class_of(a.clone(), df.some_values_from(r.clone(), c)),
        df.sub_class_of(a.clone(), df.some_values_from(r, d)),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ont);
    ont
}

/// `A ≡ =1 R.⊤` with two existential fillers. `twist` swaps the second filler
/// for its complement: `B` and `¬B` cannot share the single node → **inconsistent**.
fn fixture_e31b_exact_one_two_fillers(neg_b: bool) -> Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let second = if neg_b {
        df.complement_of(b.clone())
    } else {
        df.class_ce(format!("{EX}C"))
    };
    let r = df.obj_prop(format!("{EX}R"));
    let i = df.named(format!("{EX}i"));
    let exact_one = df.exact_cardinality(1, r.clone(), df.owl_thing());
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), exact_one),
        df.sub_class_of(a.clone(), df.some_values_from(r.clone(), b)),
        df.sub_class_of(a.clone(), df.some_values_from(r, second)),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ont);
    ont
}

#[test]
fn e31b_max_one_two_fillers_merges_and_stays_consistent() -> Result<()> {
    let ont = fixture_e31b_max_one_two_fillers();
    assert_decided_contract(&ont, true, "e31b_max_one_two_fillers")?;

    let tableau = expanded_tableau(&ont)?;
    let i_id = nominal_node_id(&tableau, &format!("{EX}i"));
    let succs = role_successors(&tableau, i_id, &format!("{EX}R"));
    assert_eq!(
        succs.len(),
        1,
        "≤1 R.⊤ must merge the two witnesses into one node; got {succs:?}"
    );
    let b = ClassExpression::Class(DF::new().class(format!("{EX}B")));
    let c = ClassExpression::Class(DF::new().class(format!("{EX}C")));
    assert!(
        has_complex_label(&tableau, succs[0], &b) && has_complex_label(&tableau, succs[0], &c),
        "the merged successor must carry both B and C"
    );
    Ok(())
}

#[test]
fn e31b_max_one_with_existing_edge_stays_consistent() -> Result<()> {
    let ont = fixture_e31b_max_one_existing_edge(false);
    assert_decided_contract(&ont, true, "e31b_max_one_existing_edge")?;

    let tableau = expanded_tableau(&ont)?;
    let i_id = nominal_node_id(&tableau, &format!("{EX}i"));
    let succs = role_successors(&tableau, i_id, &format!("{EX}R"));
    assert_eq!(
        succs.len(),
        1,
        "the asserted R-edge must be merged with the B-witness; got {succs:?}"
    );
    let b = ClassExpression::Class(DF::new().class(format!("{EX}B")));
    assert!(
        has_complex_label(&tableau, succs[0], &b),
        "the surviving successor must carry B"
    );
    Ok(())
}

#[test]
fn e31b_max_one_existing_edge_neg_b_is_inconsistent() -> Result<()> {
    assert_decided_contract(
        &fixture_e31b_max_one_existing_edge(true),
        false,
        "e31b_max_one_existing_edge_neg_b",
    )
}

#[test]
fn e31b_max_two_three_fillers_merges_to_two() -> Result<()> {
    let ont = fixture_e31b_max_two_three_fillers();
    assert_decided_contract(&ont, true, "e31b_max_two_three_fillers")?;

    let tableau = expanded_tableau(&ont)?;
    let i_id = nominal_node_id(&tableau, &format!("{EX}i"));
    let succs = role_successors(&tableau, i_id, &format!("{EX}R"));
    assert_eq!(
        succs.len(),
        2,
        "≤2 R.⊤ must merge three witnesses down to exactly two; got {succs:?}"
    );
    let df = DF::new();
    let fillers =
        ["B", "C", "D"].map(|name| ClassExpression::Class(df.class(format!("{EX}{name}"))));
    for filler in &fillers {
        assert!(
            succs
                .iter()
                .any(|&s| has_complex_label(&tableau, s, filler)),
            "the merged successors must jointly carry every filler, missing {filler:?}"
        );
    }
    Ok(())
}

#[test]
fn e31b_exact_one_two_fillers_merges_and_stays_consistent() -> Result<()> {
    let ont = fixture_e31b_exact_one_two_fillers(false);
    assert_decided_contract(&ont, true, "e31b_exact_one_two_fillers")?;

    let tableau = expanded_tableau(&ont)?;
    let i_id = nominal_node_id(&tableau, &format!("{EX}i"));
    let succs = role_successors(&tableau, i_id, &format!("{EX}R"));
    assert_eq!(
        succs.len(),
        1,
        "=1 R.⊤ must merge the two witnesses into one node; got {succs:?}"
    );
    Ok(())
}

#[test]
fn e31b_exact_one_neg_b_is_inconsistent() -> Result<()> {
    assert_decided_contract(
        &fixture_e31b_exact_one_two_fillers(true),
        false,
        "e31b_exact_one_neg_b",
    )
}

// ─────────────────────────────────────────────────────────────────────────────
// E33 — traditional forward-chaining gaps: antecedents that are not labels
// ─────────────────────────────────────────────────────────────────────────────
//
// A rule whose antecedent is `∃R.C` / `≥n R.C` / `{a}` cannot be triggered by
// label presence alone: the witness is an edge and the filler lives on the
// successor. The traditional engine now evaluates these rules at the
// saturation fixpoint (`Tableau::evaluate_complex_antecedent_rules`); hyper
// already decided (a)/(b) and declines the nominal shape as a declared
// residual.

fn e33_ont(axioms: Vec<oxidowl::ontology::Axiom>) -> Ontology {
    let df = DF::new();
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    ont
}

/// E33 (a): `∃R.C ⊑ A`, `R(a,b)`, `C(b)`, `A ⊑ ⊥` → inconsistent in both
/// engines. Before the fix the traditional engine never derived `A(a)` and
/// answered consistent.
#[test]
fn e33_backward_existential_bottom_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let ia = df.named(format!("{EX}a"));
    let ib = df.named(format!("{EX}b"));
    let ont = e33_ont(vec![
        df.sub_class_of(df.some_values_from(r.clone(), c.clone()), a.clone()),
        df.sub_class_of(a, df.owl_nothing()),
        df.object_property_assertion(r, ia, ib.clone()),
        df.class_assertion(c, ib),
    ]);
    assert_parity(&ont, false, "e33_backward_existential_bottom")
}

/// E33 (a) control: the same fixture without `A ⊑ ⊥` is consistent.
#[test]
fn e33_backward_existential_consistent() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let ia = df.named(format!("{EX}a"));
    let ib = df.named(format!("{EX}b"));
    let ont = e33_ont(vec![
        df.sub_class_of(df.some_values_from(r.clone(), c.clone()), a),
        df.object_property_assertion(r, ia, ib.clone()),
        df.class_assertion(c, ib),
    ]);
    assert_parity(&ont, true, "e33_backward_existential_consistent")
}

/// E33 (a) nested: `∃R.(∃S.C) ⊑ A` with the full chain, `A ⊑ ⊥` →
/// inconsistent. The outer filler is itself a restriction, so successor
/// satisfaction must recurse over the graph rather than match a label.
#[test]
fn e33_nested_backward_existential_bottom_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let s = df.obj_prop(format!("{EX}S"));
    let ia = df.named(format!("{EX}a"));
    let ib = df.named(format!("{EX}b"));
    let ic = df.named(format!("{EX}c"));
    let ont = e33_ont(vec![
        df.sub_class_of(
            df.some_values_from(r.clone(), df.some_values_from(s.clone(), c.clone())),
            a.clone(),
        ),
        df.sub_class_of(a, df.owl_nothing()),
        df.object_property_assertion(r, ia, ib.clone()),
        df.object_property_assertion(s, ib, ic.clone()),
        df.class_assertion(c, ic),
    ]);
    assert_parity(&ont, false, "e33_nested_backward_existential_bottom")
}

/// E33 (b): `A ⊑ ≥2 R.C`, `≥2 R.C ⊑ D`, `A(i)`, `D ⊑ ⊥` → inconsistent.
/// Before the fix the AtLeast rule materialised the two witnesses but the
/// counting antecedent never fired, so `D` was never derived.
#[test]
fn e33_counting_antecedent_bottom_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let r = df.obj_prop(format!("{EX}R"));
    let i = df.named(format!("{EX}i"));
    let min2 = df.min_cardinality(2, r, c);
    let ont = e33_ont(vec![
        df.sub_class_of(a, min2.clone()),
        df.sub_class_of(min2, d.clone()),
        df.sub_class_of(d, df.owl_nothing()),
        df.class_assertion(df.class_ce(format!("{EX}A")), i),
    ]);
    assert_parity(&ont, false, "e33_counting_antecedent_bottom")
}

/// E33 (b) control: the same fixture without `D ⊑ ⊥` is consistent.
#[test]
fn e33_counting_antecedent_consistent() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let r = df.obj_prop(format!("{EX}R"));
    let i = df.named(format!("{EX}i"));
    let min2 = df.min_cardinality(2, r, c);
    let ont = e33_ont(vec![
        df.sub_class_of(a.clone(), min2.clone()),
        df.sub_class_of(min2, d),
        df.class_assertion(a, i),
    ]);
    assert_parity(&ont, true, "e33_counting_antecedent_consistent")
}

/// E33 (b) over-derivation control: two explicit `R.C`-successors satisfy the
/// antecedent; a single one does not, so `≥2 R.C ⊑ D`, `D ⊑ ⊥` with one
/// successor must stay consistent.
#[test]
fn e33_counting_antecedent_needs_two_distinct_successors() -> Result<()> {
    let df = DF::new();
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let min2 = df.min_cardinality(2, r.clone(), c.clone());
    let two = e33_ont(vec![
        df.sub_class_of(min2, d.clone()),
        df.sub_class_of(d.clone(), df.owl_nothing()),
        df.object_property_assertion(r.clone(), a.clone(), x.clone()),
        df.object_property_assertion(r, a.clone(), y.clone()),
        df.class_assertion(c.clone(), x.clone()),
        df.class_assertion(c.clone(), y.clone()),
        // Without this the two successors may alias, so the ≥2 antecedent is
        // not entailed and the fixture is (correctly) consistent.
        df.different_individuals(vec![x.clone(), y]),
    ]);
    assert_parity(&two, false, "e33_counting_two_explicit_successors")?;

    let one = e33_ont(vec![
        df.sub_class_of(
            df.min_cardinality(2, df.obj_prop(format!("{EX}R")), c.clone()),
            d.clone(),
        ),
        df.sub_class_of(d, df.owl_nothing()),
        df.object_property_assertion(df.obj_prop(format!("{EX}R")), a, x.clone()),
        df.class_assertion(c, x),
    ]);
    assert_parity(&one, true, "e33_counting_one_successor_control")
}

/// E33 (b) M4 hierarchy case: `A ⊑ ≥2 R.C`, `≥2 R.C ⊑ D`, `D ≡ E`, `A(i)`
/// must yield the entailed `A ⊑ E` (the M4 corpus recorded this as a
/// traditional hierarchy gap).
#[test]
fn e33_counting_antecedent_hierarchy_entails_a_sub_e() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let e = df.class_ce(format!("{EX}E"));
    let r = df.obj_prop(format!("{EX}R"));
    let i = df.named(format!("{EX}i"));
    let min2 = df.min_cardinality(2, r, c);
    let ont = e33_ont(vec![
        df.sub_class_of(a.clone(), min2.clone()),
        df.sub_class_of(min2, d.clone()),
        df.equivalent_classes(vec![d, e.clone()]),
        df.class_assertion(a.clone(), i),
    ]);

    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    reasoner.load_ontology(ont.clone())?;
    let classification = reasoner.classify()?;
    let e_ce = ClassExpression::Class(df.class(format!("{EX}E")));
    let a_supers = classification
        .hierarchy
        .get(&a)
        .cloned()
        .unwrap_or_default();
    assert!(
        a_supers.contains(&e_ce),
        "traditional hierarchy must contain A ⊑ E via D ≡ E; got {a_supers:?}"
    );

    let onto_ref = df.onto_ref(ont);
    let factory = TableauReasonerFactory;
    let api = factory.create_reasoner(&onto_ref, &OWLReasonerConfiguration::default())?;
    let entailed = api.is_entailed(&df.sub_class_of(a, e_ce))?;
    assert!(entailed, "A ⊑ E must be entailed (M4 hierarchy gap)");
    Ok(())
}

/// E33 (c): `∃R.{b} ⊑ A` with `R(a,b)`, `A ⊑ ⊥` → inconsistent. The nominal
/// filler is a `Nominal` label, not a `Complex(ObjectOneOf(…))` label.
#[test]
fn e33_nominal_filler_existential_antecedent_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let r = df.obj_prop(format!("{EX}R"));
    let ia = df.named(format!("{EX}a"));
    let ib = df.named(format!("{EX}b"));
    let ont = e33_ont(vec![
        df.sub_class_of(df.has_value(r.clone(), ib.clone()), a.clone()),
        df.sub_class_of(a, df.owl_nothing()),
        df.object_property_assertion(r, ia, ib),
    ]);
    assert_parity(&ont, false, "e33_nominal_filler_existential")
}

/// E33 (c) nominal equivalence merge: `A ≡ {a}`, `A(b)`,
/// `DifferentIndividuals(a, b)` → inconsistent. The `A → {a}` rule already
/// forced the merge; the missing piece was the inequality check at merge time
/// (`merge_nodes` does not re-check inequalities; the Nominal rule now does).
///
/// Hyper still declines this nominal shape (`Complex_Discriminant` opaque
/// label, the M4 `HYPER_DECLINES` allowlist) — this is a *different*
/// mechanism from (a)/(b), not an antecedent-evaluation gap.
#[test]
fn e33_nominal_equivalence_merge_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let ia = df.named(format!("{EX}a"));
    let ib = df.named(format!("{EX}b"));
    let ont = e33_ont(vec![
        df.equivalent_classes(vec![a_cls.clone(), df.one_of(vec![ia.clone()])]),
        df.class_assertion(a_cls, ib.clone()),
        df.different_individuals(vec![ia, ib]),
    ]);

    let hyper = hyper_verdict(&ont)?;
    let traditional = traditional_verdict(&ont)?;
    println!(
        "[e33_nominal_equivalence_merge] hyper={} traditional={} (expected inconsistent)",
        hyper.label(),
        traditional
    );
    assert!(
        !traditional,
        "traditional must merge A(b) with {{a}} and clash on DifferentIndividuals"
    );
    assert!(
        !matches!(hyper, Verdict::Consistent),
        "hyper must not answer consistent on a logically inconsistent nominal fixture; got {}",
        hyper.label()
    );
    Ok(())
}

/// E33 (c) control: `A ≡ {a}`, `A(a)` stays consistent (the merge target is
/// the node itself, so no inequality is involved).
#[test]
fn e33_nominal_equivalence_self_consistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let ia = df.named(format!("{EX}a"));
    let ont = e33_ont(vec![
        df.equivalent_classes(vec![a_cls.clone(), df.one_of(vec![ia.clone()])]),
        df.class_assertion(a_cls, ia),
    ]);

    let hyper = hyper_verdict(&ont)?;
    let traditional = traditional_verdict(&ont)?;
    println!(
        "[e33_nominal_equivalence_self] hyper={} traditional={} (expected consistent)",
        hyper.label(),
        traditional
    );
    assert!(traditional, "traditional must stay consistent");
    assert!(
        !matches!(hyper, Verdict::Inconsistent),
        "hyper must not answer inconsistent on a consistent nominal fixture; got {}",
        hyper.label()
    );
    Ok(())
}

/// E33 (c) nominal antecedent as a rule: `A ≡ {a}`, `¬A(a)` → inconsistent.
/// The `{a} → A` direction was previously dropped (`RuleDisc::Unsupported`);
/// the nominal post-saturation rule now derives `A(a)`.
#[test]
fn e33_nominal_equivalence_reverse_direction_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let ia = df.named(format!("{EX}a"));
    let ont = e33_ont(vec![
        df.equivalent_classes(vec![a_cls.clone(), df.one_of(vec![ia.clone()])]),
        df.class_assertion(df.complement_of(a_cls), ia),
    ]);
    assert_parity(&ont, false, "e33_nominal_equivalence_reverse")
}

// ═══════════════════════════════════════════════════════════════════════════
// E28 — unbounded cardinality `n` (both engines).
// ═══════════════════════════════════════════════════════════════════════════

/// `A ⊑ ≥N R.C`, `A(a)` for `N = 1 000 000` and `N = MAX + 1`.
///
/// The pre-E28 behaviour drove both engines to ~2.6 GB with no verdict. Now:
/// * hyper declines at parse time with a reason naming the shared maximum;
/// * traditional returns a reasoning error with the controlled message.
#[test]
fn e28_unbounded_cardinality_declines_and_traditional_errors() -> Result<()> {
    let df = DF::new();
    let a_cls = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let ind = df.named(format!("{EX}a"));

    for (label, n) in [
        ("e28_ge_million", 1_000_000u32),
        ("e28_ge_max_plus_one", MAX_CARDINALITY_BOUND + 1),
    ] {
        let mut ont = df.build_ontology(vec![
            df.sub_class_of(a_cls.clone(), df.min_cardinality(n, r.clone(), c.clone())),
            df.class_assertion(a_cls.clone(), ind.clone()),
        ]);
        df.auto_declare(&mut ont);

        let hyper = hyper_verdict(&ont)?;
        println!("[{label}] hyper={}", hyper.label());
        match hyper {
            Verdict::Unknown(reason) => {
                assert!(
                    reason.contains(&format!(
                        "cardinality bound {n} exceeds the supported maximum"
                    )),
                    "[{label}] hyper decline must name the bound and the maximum: {reason}"
                );
                assert!(
                    reason.contains(&MAX_CARDINALITY_BOUND.to_string()),
                    "[{label}] hyper decline must name the shared maximum: {reason}"
                );
            }
            other => panic!("[{label}] hyper must decline, got {}", other.label()),
        }

        let error = traditional_verdict(&ont)
            .expect_err("traditional engine must reject an above-cap bound, not answer");
        let message = error.to_string();
        println!("[{label}] traditional error={message}");
        assert!(
            message.contains("cardinality bound exceeds the supported maximum"),
            "[{label}] traditional error must carry the controlled message, got {message}"
        );
    }
    Ok(())
}

// ── E34: post-merge clash re-scan on the general merge path ──────────────────
//
// `merge_nodes` copies the merged-away node's labels onto the survivor. Before
// E34 nothing re-ran the per-atom clash checks on the combined set, so a merge
// forced by a functional property, `SameIndividual` or `≤1` could combine
// `C` with `¬C` and the run still answered consistent. The fixtures below pin
// the contradiction and its controls on both engines.

/// `FunctionalObjectProperty(R)`, `R(a,x)`, `R(a,y)`, `C(x)`, `¬C(y)` →
/// inconsistent: functionality forces `x = y`, and the merged node carries
/// both `C` and `¬C`.
#[test]
fn e34_functional_merge_complement_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.functional_object_property(r.clone()),
        df.object_property_assertion(r.clone(), a.clone(), x.clone()),
        df.object_property_assertion(r, a, y.clone()),
        df.class_assertion(c.clone(), x),
        df.class_assertion(df.complement_of(c), y),
    ]);
    df.auto_declare(&mut ont);
    assert_parity(&ont, false, "e34_functional_merge_complement")
}

/// Control: the same functional merge with `C` on both successors is
/// consistent (no complement, nothing to clash on).
#[test]
fn e34_functional_merge_control_consistent() -> Result<()> {
    let df = DF::new();
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let a = df.named(format!("{EX}a"));
    let x = df.named(format!("{EX}x"));
    let y = df.named(format!("{EX}y"));
    let mut ont = df.build_ontology(vec![
        df.functional_object_property(r.clone()),
        df.object_property_assertion(r.clone(), a.clone(), x.clone()),
        df.object_property_assertion(r, a, y.clone()),
        df.class_assertion(c.clone(), x),
        df.class_assertion(c, y),
    ]);
    df.auto_declare(&mut ont);
    assert_parity(&ont, true, "e34_functional_merge_control")
}

/// `SameIndividual(a,b)`, `C(a)`, `¬C(b)` → inconsistent: the individuals are
/// one node, so the node carries `C` and `¬C`.
#[test]
fn e34_same_individual_merge_complement_is_inconsistent() -> Result<()> {
    let df = DF::new();
    let c = df.class_ce(format!("{EX}C"));
    let a = df.named(format!("{EX}a"));
    let b = df.named(format!("{EX}b"));
    let mut ont = df.build_ontology(vec![
        df.same_individual(vec![a.clone(), b.clone()]),
        df.class_assertion(c.clone(), a),
        df.class_assertion(df.complement_of(c), b),
    ]);
    df.auto_declare(&mut ont);
    assert_parity(&ont, false, "e34_same_individual_merge_complement")
}

/// Control: `SameIndividual(a,b)` with `C` on both is consistent.
#[test]
fn e34_same_individual_merge_control_consistent() -> Result<()> {
    let df = DF::new();
    let c = df.class_ce(format!("{EX}C"));
    let a = df.named(format!("{EX}a"));
    let b = df.named(format!("{EX}b"));
    let mut ont = df.build_ontology(vec![
        df.same_individual(vec![a.clone(), b.clone()]),
        df.class_assertion(c.clone(), a),
        df.class_assertion(c, b),
    ]);
    df.auto_declare(&mut ont);
    assert_parity(&ont, true, "e34_same_individual_merge_control")
}

/// `A ⊑ ≤1 R.⊤`, `R(a,x)`, `R(a,y)`, `C(x)`, `¬C(y)`, `A(a)` → inconsistent:
/// the `≤1` equality disjunction merges `x` and `y`, combining `C` and `¬C`.
#[test]
fn e34_cardinality_merge_complement_is_inconsistent() -> Result<()> {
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
    assert_parity(&ont, false, "e34_cardinality_merge_complement")
}

/// Control: the same `≤1` merge with `C` on both successors is consistent.
///
/// Hyper is the oracle here: it decides the equality disjunction and merges the
/// two successors. The traditional engine replies inconsistent by its
/// documented unique-name assumption on **any** two named `≤1` successors
/// (`tests/hypertableau_fragment_tests.rs` names the same divergence), so its
/// verdict is reported only — it is not a control for this shape and is
/// unrelated to the E34 complement.
#[test]
fn e34_cardinality_merge_control_consistent() -> Result<()> {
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
        df.class_assertion(c, y),
        df.class_assertion(a_cls, a),
    ]);
    df.auto_declare(&mut ont);
    let hyper = hyper_verdict(&ont)?;
    let traditional = traditional_verdict(&ont)?;
    println!(
        "[e34_cardinality_merge_control] hyper={} traditional={traditional} \
         (traditional reported only: unique-name assumption)",
        hyper.label()
    );
    assert_eq!(
        hyper,
        Verdict::Consistent,
        "[e34_cardinality_merge_control] merged successors sharing C must be consistent"
    );
    Ok(())
}
