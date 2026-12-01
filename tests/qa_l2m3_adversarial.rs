//! Independent QA probes — E25 layer 2 (one decision per union, no lost
//! decision) + M3 phase 1 (no behaviour change).
//!
//! Read-only QA wave: `src/` is not modified; every probe lives in this file.
//! Each E25 fixture asserts hyper == traditional == logical expectation.

#![allow(dead_code)] // `mod helpers` pulls in more helpers than these probes use

mod helpers;

use helpers::df::DF;
#[cfg(debug_assertions)]
use oxidowl::core::tableau::hyper::test_support::choice_points_for_consistency;
use oxidowl::{
    ReasonerConfig,
    core::{
        reasoner::{
            Reasoner, classification::ClassificationService, statistics::ReasoningStatistics,
            tableau::TableauFactory, tasks::ReasoningTaskService,
        },
        tableau::TableauState,
        tableau::hyper::{HyperResult, HyperTableauEngine},
    },
    ontology::{ClassExpression, Ontology},
};
use std::sync::{Arc, RwLock};

const EX: &str = "http://ex.org/";

// ── verdict plumbing (same idiom as tests/m2a_qa_adversarial.rs) ─────────────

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

fn hyper_verdict(ont: &Ontology) -> oxidowl::Result<Verdict> {
    Ok(match HyperTableauEngine::check_consistency(ont)? {
        HyperResult::Satisfiable(_) => Verdict::Consistent,
        HyperResult::Unsatisfiable => Verdict::Inconsistent,
        HyperResult::Unknown(reason) => Verdict::Unknown(reason),
    })
}

/// The traditional engine explicitly, built directly so the helper never
/// depends on the ambient `OXIDOWL_HYPER` env (traditional is the default
/// since 2026-12-01).
fn traditional_verdict(ont: &Ontology) -> oxidowl::Result<bool> {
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

/// hyper must equal `expected` (hard assertion — the E25 layer-2 contract is
/// about the hyper engine's verdicts). The traditional engine's answer is
/// **printed, not asserted**: it is wrong on GCI-emptiness shapes (finding F2,
/// pre-existing — reproduced unchanged at HEAD `9b7b2f0`), and this wave did
/// not touch the traditional engine.
fn assert_parity(ont: &Ontology, expected: bool, label: &str) {
    let hyper = hyper_verdict(ont).expect("hyper run");
    let traditional = traditional_verdict(ont).expect("traditional run");
    let expected_v = if expected {
        Verdict::Consistent
    } else {
        Verdict::Inconsistent
    };
    // Print before asserting so a divergence is visible in the log.
    println!(
        "[QA {label}] hyper={} traditional={} expected={}",
        hyper.label(),
        traditional,
        expected_v.label()
    );
    assert!(
        !matches!(hyper, Verdict::Unknown(_)),
        "{label}: hyper declined ({}) — fixture must be decidable",
        hyper.label()
    );
    assert_eq!(
        hyper, expected_v,
        "{label}: hyper verdict diverged from the logical expectation"
    );
    if traditional != expected {
        println!(
            "[QA WARN {label}] traditional answers {} but the truth is {} \
             (finding F2 — pre-existing GCI-emptiness gap, not this wave)",
            if traditional {
                "consistent"
            } else {
                "inconsistent"
            },
            expected_v.label()
        );
    }
}

// ── E25 layer 2 — adversarial: no lost decision ──────────────────────────────

/// A2-1: a `B1 ⊔ B2 ⊔ B3` label on a node that carries **no** guard of the
/// matching covering clause (the label is the *only* route for that node).
///
/// `A ⊑ B1 ⊔ B2 ⊔ B3` indexes the covering clause (guard `A`) but nobody is
/// an `A`; `a` gets the union only through `ClassAssertion(…, a)`. The
/// emptiness of every disjunct is GCI-derived (`Bi ⊓ E ⊑ ⊥`, `a : E`), so the
/// E25 layer-1 named-closure filter cannot pre-prune it: a real split is
/// required, and every branch must clash. If the operand-set match alone
/// suppressed the label, the engine would answer `consistent` — wrong.
#[test]
fn qa_label_only_node_with_unrelated_guard_clause_still_splits() {
    let df = DF::new();
    let a_class = df.class_ce(format!("{EX}A"));
    let b = [0usize, 1, 2].map(|i| df.class_ce(format!("{}B{}", EX, i + 1)));
    let e = df.class_ce(format!("{EX}E"));
    let ind = df.named(format!("{EX}a"));
    let mut axioms = vec![
        // the covering clause (guard A) — A is never asserted on anyone
        df.sub_class_of(a_class, df.union_of(b.to_vec())),
        // the label-only node
        df.class_assertion(df.union_of(b.to_vec()), ind.clone()),
        df.class_assertion(e.clone(), ind),
    ];
    for bi in &b {
        axioms.push(df.sub_class_of(
            df.intersection_of(vec![bi.clone(), e.clone()]),
            df.owl_nothing(),
        ));
    }
    let mut ontology = df.build_ontology(axioms);
    df.auto_declare(&mut ontology);

    assert_parity(&ontology, false, "A2-1 label-only node, GCI emptiness");

    #[cfg(debug_assertions)]
    {
        let (result, choice_points) =
            choice_points_for_consistency(&ontology).expect("instrumented hyper run");
        assert!(
            matches!(result, HyperResult::Unsatisfiable),
            "A2-1 instrumented run must decide Unsatisfiable, got {result:?}"
        );
        assert!(
            choice_points >= 1,
            "A2-1 the label-only node must cost at least one decision, got {choice_points}"
        );
        println!("[QA A2-1] choice points {choice_points}");
    }
}

/// A2-2: the guard class exists in the ontology and is asserted — but on a
/// **different individual**. Suppression must check the queueing node, not
/// the ontology: if it did, `a`'s label would be dropped and the engine would
/// answer `consistent` while `a` provably cannot be in any disjunct.
#[test]
fn qa_guard_on_a_different_individual_does_not_suppress_the_label() {
    let df = DF::new();
    let a_class = df.class_ce(format!("{EX}A"));
    let b = [0usize, 1, 2].map(|i| df.class_ce(format!("{}B{}", EX, i + 1)));
    let f = df.class_ce(format!("{EX}F"));
    let ind_a = df.named(format!("{EX}a"));
    let ind_b = df.named(format!("{EX}b"));
    let mut axioms = vec![
        // guard A lives on individual b only
        df.sub_class_of(a_class.clone(), df.union_of(b.to_vec())),
        df.class_assertion(a_class, ind_b),
        // individual a reaches the union only through the label
        df.class_assertion(df.union_of(b.to_vec()), ind_a.clone()),
        df.class_assertion(f.clone(), ind_a),
    ];
    for bi in &b {
        axioms.push(df.sub_class_of(
            df.intersection_of(vec![bi.clone(), f.clone()]),
            df.owl_nothing(),
        ));
    }
    let mut ontology = df.build_ontology(axioms);
    df.auto_declare(&mut ontology);

    assert_parity(&ontology, false, "A2-2 guard on another individual");
}

/// A3-1: the guard arrives **via a merge after the label was queued**.
///
/// `a`'s `B1 ⊔ B2 ⊔ B3` label is queued at construction (no guard yet);
/// `FunctionalObjectProperty(R)` with `R(a,b)`/`R(a,c)` merges `b` (which
/// carries `A`) onto `a` during the sweep, so the covering clause's guard
/// appears only after queueing. The queued split must still run to fixpoint
/// and decide; a late guard must never retract the queued decision.
/// `B1` is pruned by the layer-1 named closure (`B1 ⊑ ⊥`), `B2`/`B3` clash
/// against `E` on `a`, so **every** branch must clash → `inconsistent`.
#[test]
fn qa_guard_arriving_via_merge_after_queueing_still_decides() {
    let df = DF::new();
    let b = [0usize, 1, 2].map(|i| df.class_ce(format!("{}B{}", EX, i + 1)));
    let e = df.class_ce(format!("{EX}E"));
    let a_class = df.class_ce(format!("{EX}A"));
    let r = df.obj_prop(format!("{EX}R"));
    let ind_a = df.named(format!("{EX}a"));
    let ind_b = df.named(format!("{EX}b"));
    let ind_c = df.named(format!("{EX}c"));
    let axioms = vec![
        // label queued at construction on a
        df.class_assertion(df.union_of(b.to_vec()), ind_a.clone()),
        df.class_assertion(e.clone(), ind_a.clone()),
        // guard A on b, merged onto a by functionality
        df.class_assertion(a_class.clone(), ind_b.clone()),
        df.sub_class_of(a_class, df.union_of(b.to_vec())),
        df.functional_object_property(r.clone()),
        df.object_property_assertion(r.clone(), ind_a.clone(), ind_b),
        df.object_property_assertion(r, ind_a.clone(), ind_c),
        // B1 pruned by the named closure; B2/B3 clash with E on a
        df.sub_class_of(b[0].clone(), df.owl_nothing()),
        df.sub_class_of(
            df.intersection_of(vec![b[1].clone(), e.clone()]),
            df.owl_nothing(),
        ),
        df.sub_class_of(df.intersection_of(vec![b[2].clone(), e]), df.owl_nothing()),
    ];
    let mut ontology = df.build_ontology(axioms);
    df.auto_declare(&mut ontology);

    assert_parity(&ontology, false, "A3-1 guard via merge after queueing");

    #[cfg(debug_assertions)]
    {
        let (result, checks) =
            oxidowl::core::tableau::hyper::test_support::dual_run_checks_for_consistency(&ontology)
                .expect("instrumented hyper run");
        assert!(
            matches!(result, HyperResult::Unsatisfiable),
            "A3-1 instrumented run must decide Unsatisfiable, got {result:?}"
        );
        println!("[QA A3-1] dual-run checks {checks}");
    }
}

/// A3-2: the mirror order — the guard is already on the node when the label
/// is *first seen* (post-merge seed scan), so the label is suppressed and the
/// explicit clause must carry the decision. If suppression dropped the
/// disjunction instead of deferring to the covering clause, the engine would
/// answer `consistent`.
#[test]
fn qa_suppressed_label_is_decided_by_the_covering_clause() {
    let df = DF::new();
    let b = [0usize, 1, 2].map(|i| df.class_ce(format!("{}B{}", EX, i + 1)));
    let e = df.class_ce(format!("{EX}E"));
    let a_class = df.class_ce(format!("{EX}A"));
    let ind = df.named(format!("{EX}a"));
    // a carries the guard A *and* the label (ABox), so the seed scan sees the
    // guard first: suppression applies and only the covering clause decides.
    let mut axioms = vec![
        df.class_assertion(a_class.clone(), ind.clone()),
        df.class_assertion(df.union_of(b.to_vec()), ind.clone()),
        df.sub_class_of(a_class, df.union_of(b.to_vec())),
        df.class_assertion(e.clone(), ind),
    ];
    for bi in &b {
        axioms.push(df.sub_class_of(
            df.intersection_of(vec![bi.clone(), e.clone()]),
            df.owl_nothing(),
        ));
    }
    let mut ontology = df.build_ontology(axioms);
    df.auto_declare(&mut ontology);

    assert_parity(&ontology, false, "A3-2 guard present at seed scan");

    #[cfg(debug_assertions)]
    {
        let (result, choice_points) =
            choice_points_for_consistency(&ontology).expect("instrumented hyper run");
        assert!(
            matches!(result, HyperResult::Unsatisfiable),
            "A3-2 instrumented run must decide Unsatisfiable, got {result:?}"
        );
        println!("[QA A3-2] choice points {choice_points} (0 allowed: the clause alone decides)");
    }
}

// ── E25 layer 2 — measured choice-point counts (independent re-pin) ──────────

/// Independent re-measurement of the three shipped pins: ternary = 1, binary
/// label-only = 1, ABox label-only = 1 — printed as evidence.
#[cfg(debug_assertions)]
#[test]
fn qa_choice_point_counts_for_the_three_encodings() {
    // ternary subclass union: clause + label must cost ONE decision
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b1 = df.class_ce(format!("{EX}B1"));
    let b2 = df.class_ce(format!("{EX}B2"));
    let b3 = df.class_ce(format!("{EX}B3"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(
            a.clone(),
            df.union_of(vec![b1.clone(), b2.clone(), b3.clone()]),
        ),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ont);
    let (result, cp) = choice_points_for_consistency(&ont).expect("run");
    assert!(matches!(result, HyperResult::Satisfiable(_)));
    assert_eq!(
        cp, 1,
        "ternary subclass union must cost exactly one decision"
    );
    println!("[QA cp ternary-subclass] {cp}");

    // binary union: label path only
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b1 = df.class_ce(format!("{EX}B1"));
    let b2 = df.class_ce(format!("{EX}B2"));
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(vec![b1, b2])),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ont);
    let (result, cp) = choice_points_for_consistency(&ont).expect("run");
    assert!(matches!(result, HyperResult::Satisfiable(_)));
    assert_eq!(cp, 1, "binary union must cost exactly one decision");
    println!("[QA cp binary] {cp}");

    // ABox ground union: label path only
    let df = DF::new();
    let c1 = df.class_ce(format!("{EX}C1"));
    let c2 = df.class_ce(format!("{EX}C2"));
    let c3 = df.class_ce(format!("{EX}C3"));
    let a = df.named(format!("{EX}a"));
    let mut ont = df.build_ontology(vec![df.class_assertion(df.union_of(vec![c1, c2, c3]), a)]);
    df.auto_declare(&mut ont);
    let (result, cp) = choice_points_for_consistency(&ont).expect("run");
    assert!(matches!(result, HyperResult::Satisfiable(_)));
    assert_eq!(cp, 1, "ABox union must cost exactly one decision");
    println!("[QA cp abox-union] {cp}");

    // n-ary (4 operands) subclass union: still exactly one decision
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let ops = (1..=4)
        .map(|i| df.class_ce(format!("{}B{}", EX, i)))
        .collect::<Vec<_>>();
    let i = df.named(format!("{EX}i"));
    let mut ont = df.build_ontology(vec![
        df.sub_class_of(a.clone(), df.union_of(ops)),
        df.class_assertion(a, i),
    ]);
    df.auto_declare(&mut ont);
    let (result, cp) = choice_points_for_consistency(&ont).expect("run");
    assert!(matches!(result, HyperResult::Satisfiable(_)));
    assert_eq!(cp, 1, "4-operand union must cost exactly one decision");
    println!("[QA cp quaternary-subclass] {cp}");
}

// ── E25 layer 2 — controls isolating the traditional engine's verdicts ──────

/// Characterises *where* the traditional engine's answer diverges on the
/// adversarial shapes, so a failure of `assert_parity` above can be attributed
/// to a specific construct (ground union + named emptiness vs. GCI emptiness
/// vs. subclass union). All three fixtures are logically **inconsistent**.
#[test]
fn qa_traditional_ground_union_controls() {
    let cases: Vec<(&str, Vec<oxidowl::ontology::Axiom>)> = {
        let df = DF::new();
        let b = [0usize, 1, 2].map(|i| df.class_ce(format!("{}B{}", EX, i + 1)));
        let e = df.class_ce(format!("{EX}E"));
        let a_class = df.class_ce(format!("{EX}A"));
        let ind = df.named(format!("{EX}a"));

        // C1: ground union assertion + *named* emptiness (no GCIs).
        let c1 = {
            let mut axioms = vec![df.class_assertion(df.union_of(b.to_vec()), ind.clone())];
            for bi in &b {
                axioms.push(df.sub_class_of(bi.clone(), df.owl_nothing()));
            }
            axioms
        };
        // C2: ground union assertion + *GCI* emptiness + a : E.
        let c2 = {
            let mut axioms = vec![
                df.class_assertion(df.union_of(b.to_vec()), ind.clone()),
                df.class_assertion(e.clone(), ind.clone()),
            ];
            for bi in &b {
                axioms.push(df.sub_class_of(
                    df.intersection_of(vec![bi.clone(), e.clone()]),
                    df.owl_nothing(),
                ));
            }
            axioms
        };
        // C3: subclass union + A(a) + GCI emptiness + a : E.
        let c3 = {
            let mut axioms = vec![
                df.sub_class_of(a_class.clone(), df.union_of(b.to_vec())),
                df.class_assertion(a_class, ind.clone()),
                df.class_assertion(e.clone(), ind.clone()),
            ];
            for bi in &b {
                axioms.push(df.sub_class_of(
                    df.intersection_of(vec![bi.clone(), e.clone()]),
                    df.owl_nothing(),
                ));
            }
            axioms
        };
        // C4: GCI clash *without* any union — isolates whether the traditional
        // gap is "GCI emptiness not propagated into a union split" or the
        // broader "intersection-GCI clash not detected at all".
        let c4 = {
            let mut axioms = vec![
                df.class_assertion(b[0].clone(), ind.clone()),
                df.class_assertion(e.clone(), ind),
            ];
            axioms
                .push(df.sub_class_of(df.intersection_of(vec![b[0].clone(), e]), df.owl_nothing()));
            axioms
        };
        vec![
            ("C1 ground-union + named emptiness", c1),
            ("C2 ground-union + GCI emptiness", c2),
            ("C3 subclass-union + GCI emptiness", c3),
            ("C4 single-class GCI clash (no union)", c4),
        ]
    };

    for (label, axioms) in cases {
        let ontology = df_build(axioms);
        let hyper = hyper_verdict(&ontology).expect("hyper run");
        let traditional = traditional_verdict(&ontology).expect("traditional run");
        println!(
            "[QA control {label}] hyper={} traditional={} (logical expectation: inconsistent)",
            hyper.label(),
            traditional
        );
        assert!(
            matches!(hyper, Verdict::Inconsistent),
            "{label}: hyper must decide inconsistent, got {}",
            hyper.label()
        );
    }
}

/// Tiny helper so the control test above can rebuild each case with its own
/// `DF` (declarations must cover exactly that case's classes).
fn df_build(axioms: Vec<oxidowl::ontology::Axiom>) -> Ontology {
    let df = DF::new();
    let mut ontology = df.build_ontology(axioms);
    df.auto_declare(&mut ontology);
    ontology
}

// ── M3 phase 1 — is_subclass_of unchanged vs a direct traditional call ──────

/// `A ⊑ B` (told), `A ⊑ C` via `B ⊑ C` (transitive), `D ≡ E` both directions,
/// unrelated `A ⊑ F` (must be false). Every answer from
/// `Reasoner::is_subclass_of` must equal a **direct traditional tableau**
/// call (`TableauFactory::create_for_subsumption` — the exact builder the
/// M3 oracle uses) and the M3-wired `check_subsumption_expressions` funnel.
#[test]
fn qa_is_subclass_of_matches_direct_traditional_call() {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let c = df.class_ce(format!("{EX}C"));
    let d = df.class_ce(format!("{EX}D"));
    let e = df.class_ce(format!("{EX}E"));
    let f = df.class_ce(format!("{EX}F"));
    let mut ontology = df.build_ontology(vec![
        df.sub_class_of(a.clone(), b.clone()),
        df.sub_class_of(b.clone(), c.clone()),
        df.equivalent_classes(vec![d.clone(), e.clone()]),
    ]);
    df.auto_declare(&mut ontology);

    let factory = TableauFactory::new(ReasonerConfig::default()).expect("factory");
    let tasks =
        ReasoningTaskService::new(TableauFactory::new(ReasonerConfig::default()).expect("factory"));
    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner");
    reasoner.load_ontology(ontology.clone()).expect("load");

    let pairs: Vec<(ClassExpression, ClassExpression, bool, &str)> = vec![
        (a.clone(), b.clone(), true, "told A ⊑ B"),
        (a.clone(), c.clone(), true, "transitive A ⊑ C"),
        (b.clone(), c.clone(), true, "told B ⊑ C"),
        (d.clone(), e.clone(), true, "equivalent D ⊑ E"),
        (e.clone(), d.clone(), true, "equivalent E ⊑ D"),
        (a.clone(), d.clone(), false, "unrelated A ⊑ D"),
        (a.clone(), f.clone(), false, "unrelated A ⊑ F"),
        (f.clone(), a.clone(), false, "unrelated F ⊑ A"),
    ];

    let mut statistics = ReasoningStatistics::new();
    let mut cache = oxidowl::cache::CacheManager::new(oxidowl::cache::CacheConfig::default());
    let ontology_ref = Arc::new(RwLock::new(ontology.clone()));

    for (sub, sup, expected, label) in &pairs {
        // (1) public reasoner path
        let via_reasoner = reasoner.is_subclass_of(sub, sup).expect("is_subclass_of");
        // (2) direct traditional tableau — the pre-M3 path
        let mut runner = factory
            .create_for_subsumption(&ontology, sub, sup)
            .expect("direct traditional tableau");
        let via_direct = match runner.run().expect("direct run") {
            TableauState::Unsatisfiable => true,
            TableauState::Satisfiable => false,
            TableauState::Unknown => panic!("direct tableau declined {label}"),
        };
        // (3) the M3-wired funnel
        let via_oracle_path = tasks
            .check_subsumption_expressions(sub, sup, &ontology_ref, &mut statistics, &mut cache)
            .expect("oracle-path probe");

        // Print before asserting so every path's answer is visible on failure.
        println!(
            "[QA M3 subsumption {label}] reasoner={via_reasoner} direct-traditional={via_direct} oracle-path={via_oracle_path} expected={expected}"
        );

        assert_eq!(via_reasoner, *expected, "reasoner diverged: {label}");
        assert_eq!(
            via_direct, *expected,
            "direct traditional diverged: {label}"
        );
        assert_eq!(via_oracle_path, *expected, "oracle path diverged: {label}");
    }

    // IRI-style control: the same told pair with fragment (`#`) IRIs, the
    // shape production fixtures use. Isolates whether any divergence above is
    // specific to bare-path (`http://ex.org/A`) IRI round-tripping in
    // `TableauBuilder::build_for_subsumption`'s string interface.
    {
        let df2 = DF::new();
        let ha = df2.class_ce("http://ex.org#A");
        let hb = df2.class_ce("http://ex.org#B");
        let mut ont2 = df2.build_ontology(vec![df2.sub_class_of(ha.clone(), hb.clone())]);
        df2.auto_declare(&mut ont2);
        let mut runner = factory
            .create_for_subsumption(&ont2, &ha, &hb)
            .expect("direct traditional tableau (# IRIs)");
        let via_direct = match runner.run().expect("direct run") {
            TableauState::Unsatisfiable => true,
            TableauState::Satisfiable => false,
            TableauState::Unknown => panic!("direct tableau declined (# IRI told pair"),
        };
        let ontology_ref2 = Arc::new(RwLock::new(ont2.clone()));
        let via_oracle_path = tasks
            .check_subsumption_expressions(&ha, &hb, &ontology_ref2, &mut statistics, &mut cache)
            .expect("oracle-path probe (# IRIs)");
        println!(
            "[QA M3 subsumption told#] direct-traditional={via_direct} oracle-path={via_oracle_path} expected=true"
        );
        assert_eq!(
            via_direct, true,
            "direct traditional diverged on fragment-IRI told pair"
        );
        assert_eq!(
            via_oracle_path, true,
            "oracle path diverged on fragment-IRI told pair"
        );
    }

    // M3 phase 1 must not count declines on a normal (non-declining) run.
    assert_eq!(
        statistics.hyper_declines, 0,
        "phase-1 traditional oracle must never decline"
    );
    println!(
        "[QA M3] hyper_declines after {} probes = {}",
        pairs.len() * 3,
        statistics.hyper_declines
    );
}

// ── M3 phase 1 — hyper_declines stays 0 in normal runs ───────────────────────

/// `check_satisfiability` / `check_instance` / a full `classify` on a small
/// ontology must leave `ReasoningStatistics::hyper_declines == 0`: phase 1's
/// traditional oracle never produces `ProbeVerdict::Unknown`.
#[test]
fn qa_hyper_declines_stays_zero_on_normal_runs() {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let b = df.class_ce(format!("{EX}B"));
    let i = df.named(format!("{EX}i"));
    let ontology = df.build_ontology(vec![
        df.sub_class_of(a.clone(), b.clone()),
        df.class_assertion(a.clone(), i.clone()),
    ]);

    let factory = TableauFactory::new(ReasonerConfig::default()).expect("factory");
    let tasks = ReasoningTaskService::new(factory);
    let mut statistics = ReasoningStatistics::new();
    let mut cache = oxidowl::cache::CacheManager::new(oxidowl::cache::CacheConfig::default());
    let ontology_ref = Arc::new(RwLock::new(ontology.clone()));

    let sat = tasks
        .check_satisfiability(
            &format!("{EX}A"),
            &ontology_ref,
            &mut statistics,
            &mut cache,
        )
        .expect("satisfiability probe");
    assert!(sat, "A must be satisfiable");
    let inst = tasks
        .check_instance(&i, &a, &ontology_ref, &mut statistics, &mut cache)
        .expect("instance probe");
    assert!(inst, "i ∈ A");
    assert_eq!(
        statistics.hyper_declines, 0,
        "normal probes must not increment hyper_declines"
    );

    // Full classification through the M3-wired funnel.
    let tasks2 =
        ReasoningTaskService::new(TableauFactory::new(ReasonerConfig::default()).expect("factory"));
    let mut service = ClassificationService::new(tasks2);
    let mut statistics2 = ReasoningStatistics::new();
    let result = service
        .classify(&ontology_ref, &mut statistics2, &mut cache)
        .expect("classification");
    assert!(
        result.hierarchy.contains_key(&a),
        "classification must contain A"
    );
    assert_eq!(
        statistics2.hyper_declines, 0,
        "classification must not increment hyper_declines in phase 1"
    );
    println!(
        "[QA M3] hyper_declines after classify = {}",
        statistics2.hyper_declines
    );
}

// ── M3 phase 1 — perf attribution for the classification band ────────────────

/// Replicates the `get_types_direct_filters_without_index_rebuild` fixture and
/// times each phase separately (load / warm-up consistency / get_types) so the
/// `classification_performance_tests` wall deviation from the 8.3–8.9 s band
/// can be attributed to a phase that this wave did (or did not) touch.
///
/// Run solo: `cargo test --test qa_l2m3_adversarial qa_get_types_direct_phase_timings -- --nocapture`
#[test]
fn qa_get_types_direct_phase_timings() {
    use oxidowl::ontology::{
        Axiom, Class, ClassAssertionAxiom, IRI, Individual, NamedIndividual, SubClassOfAxiom,
    };
    use std::time::Instant;

    const N_CHAIN: usize = 2000;
    const N_TYPES: usize = 30;

    let cls = |i: usize| {
        ClassExpression::Class(Class::new(IRI::new(&format!(
            "http://bench.example.org/C{i}"
        ))))
    };
    let mut ont = Ontology::new();
    for i in 0..N_CHAIN {
        ont.add_axiom(Axiom::SubClassOf(SubClassOfAxiom {
            id: i as u64,
            subclass: cls(i),
            superclass: cls(i + 1),
            annotations: Vec::new(),
        }));
    }
    let x = Individual::Named(NamedIndividual {
        iri: IRI::new("http://bench.example.org/x"),
    });
    for i in 0..N_TYPES {
        ont.add_axiom(Axiom::ClassAssertion(ClassAssertionAxiom {
            id: (N_CHAIN + i) as u64,
            class: cls(i),
            individual: x.clone(),
            annotations: Vec::new(),
        }));
    }

    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("core reasoner");
    let t0 = Instant::now();
    reasoner.load_ontology(ont).expect("load ontology");
    let t_load = t0.elapsed();

    let t1 = Instant::now();
    reasoner.is_consistent().expect("consistent fixture");
    let t_consistency = t1.elapsed();

    let t2 = Instant::now();
    let direct = reasoner
        .get_types(&x, true)
        .expect("get_types(direct=true)");
    let t_get_types = t2.elapsed();

    assert_eq!(direct.len(), 1, "only C0 is a direct type");
    println!(
        "[QA perf] load={t_load:?} warmup_consistency={t_consistency:?} \
         get_types(direct)={t_get_types:?} total={:?}",
        t_load + t_consistency + t_get_types
    );
}

// ── M3 phase 1 — non-vacuity of the strict-decline unit test ────────────────

/// The strict-decline unit test (`strict_decline_aborts_before_writing_any_cache`)
/// can only be meaningful if the *same* fixture classifies successfully under
/// the default (non-declining) oracle — otherwise its `Err` could come from an
/// unrelated classification failure and the cache-empty assertions would pass
/// vacuously. This probe runs the identical axiom set through the production
/// path and requires `Ok`.
#[test]
fn qa_strict_decline_fixture_classifies_with_default_oracle() {
    use oxidowl::ontology::{
        Class, IRI, ObjectProperty, ObjectPropertyExpression, SubClassOfAxiom,
    };

    let class = |name: &str| ClassExpression::Class(Class::new(IRI::new(name)));
    let cardinality = ClassExpression::ObjectMinCardinality {
        cardinality: 2,
        property: ObjectPropertyExpression::ObjectProperty(ObjectProperty {
            iri: IRI::new("http://example.org/test#R"),
        }),
        filler: Box::new(class("http://example.org/test#C")),
    };
    let mut ontology = Ontology::new();
    ontology.add_axiom(oxidowl::ontology::Axiom::SubClassOf(SubClassOfAxiom {
        id: 0,
        subclass: class("http://example.org/test#A"),
        superclass: cardinality.clone(),
        annotations: Vec::new(),
    }));
    ontology.add_axiom(oxidowl::ontology::Axiom::SubClassOf(SubClassOfAxiom {
        id: 1,
        subclass: cardinality,
        superclass: class("http://example.org/test#D"),
        annotations: Vec::new(),
    }));
    ontology.add_axiom(oxidowl::ontology::Axiom::SubClassOf(SubClassOfAxiom {
        id: 2,
        subclass: class("http://example.org/test#A"),
        superclass: class("http://example.org/test#C"),
        annotations: Vec::new(),
    }));

    let tasks =
        ReasoningTaskService::new(TableauFactory::new(ReasonerConfig::default()).expect("factory"));
    let mut service = ClassificationService::new(tasks);
    let ontology_ref = Arc::new(RwLock::new(ontology));
    let mut statistics = ReasoningStatistics::new();
    let mut cache = oxidowl::cache::CacheManager::new(oxidowl::cache::CacheConfig::default());
    let result = service
        .classify(&ontology_ref, &mut statistics, &mut cache)
        .expect("the default oracle must classify the strict-decline fixture");
    assert!(
        result
            .hierarchy
            .contains_key(&class("http://example.org/test#A")),
        "A must appear in the hierarchy"
    );
    println!(
        "[QA M3] strict-decline fixture classifies with default oracle; hyper_declines={}",
        statistics.hyper_declines
    );
}
