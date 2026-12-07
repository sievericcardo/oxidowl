//! Integration tests for tableau blocking (workstream A1).
//!
//! These tests verify that:
//! 1. Cyclic existential `TBoxes` (e.g. `A ⊑ ∃R.A`) terminate and stay consistent.
//! 2. Blocking actually marks nodes and prevents re-expansion of blocked nodes.
//! 3. Nominal nodes are never wrongly blocked.
//! 4. The configured `BlockingStrategy` is respected by the executor.

use oxidowl::{
    Result,
    config::{BlockingStrategy, ReasonerConfig, ReasoningConfig},
    core::{
        reasoner::Reasoner,
        tableau::{NodeType, Tableau, TableauState},
    },
    ontology::{
        Axiom, Class, ClassAssertionAxiom, ClassExpression, DisjointClassesAxiom,
        EquivalentClassesAxiom, IRI, Individual, NamedIndividual, ObjectProperty,
        ObjectPropertyExpression, Ontology, SubClassOfAxiom,
    },
};
use std::sync::Arc;
use std::time::Duration;

// ──────────────────────────────────────────────────────────────────────────────
// Helpers
// ──────────────────────────────────────────────────────────────────────────────

fn cls(iri: &str) -> ClassExpression {
    ClassExpression::Class(Class::new(IRI::new(iri)))
}

fn prop(iri: &str) -> ObjectPropertyExpression {
    ObjectPropertyExpression::ObjectProperty(ObjectProperty { iri: IRI::new(iri) })
}

fn some(p: &str, filler: ClassExpression) -> ClassExpression {
    ClassExpression::ObjectSomeValuesFrom {
        property: prop(p),
        filler: Box::new(filler),
    }
}

fn subclass(sub: ClassExpression, sup: ClassExpression) -> Axiom {
    Axiom::SubClassOf(SubClassOfAxiom {
        id: 1,
        subclass: sub,
        superclass: sup,
        annotations: vec![],
    })
}

fn equiv(a: ClassExpression, b: ClassExpression) -> Axiom {
    Axiom::EquivalentClasses(EquivalentClassesAxiom {
        id: 1,
        classes: vec![a, b],
        annotations: vec![],
    })
}

fn disjoint(a: ClassExpression, b: ClassExpression) -> Axiom {
    Axiom::DisjointClasses(DisjointClassesAxiom {
        id: 1,
        classes: vec![a, b],
        annotations: vec![],
    })
}

fn assert_class(individual_iri: &str, class: ClassExpression) -> Axiom {
    Axiom::ClassAssertion(ClassAssertionAxiom {
        id: 1,
        class,
        individual: Individual::Named(NamedIndividual {
            iri: IRI::new(individual_iri),
        }),
        annotations: vec![],
    })
}

fn ontology(axioms: Vec<Axiom>) -> Ontology {
    let mut o = Ontology::new();
    for axiom in axioms {
        o.add_axiom(axiom);
    }
    o
}

fn config_with_timeout(strategy: BlockingStrategy, timeout_ms: u64) -> ReasoningConfig {
    ReasoningConfig {
        blocking_strategy: strategy,
        timeout: Some(Duration::from_millis(timeout_ms)),
        ..Default::default()
    }
}

fn build_tableau(strategy: BlockingStrategy, onto: Ontology, timeout_ms: u64) -> Result<Tableau> {
    Tableau::from_ontology(Arc::new(onto), config_with_timeout(strategy, timeout_ms))
}

/// Default blocking strategy: `Anywhere` is the configured default in
/// `ReasoningConfig::default()`. It is sound for SHI-termination: every unblocked
/// node has a label strictly incomparable with (or larger than) all earlier labels,
/// and labels are drawn from the finite set of ontology subexpressions, so the
/// number of unblocked nodes is bounded and blocked nodes never expand.
#[test]
fn default_blocking_strategy_is_anywhere() {
    assert_eq!(
        ReasoningConfig::default().blocking_strategy,
        BlockingStrategy::Anywhere
    );
}

// ──────────────────────────────────────────────────────────────────────────────
// Cyclic existential chains
// ──────────────────────────────────────────────────────────────────────────────

/// `A ⊑ ∃R.A` with an `ABox` individual `a : A`. Without blocking, a cyclic
/// existential chain would expand unboundedly; with blocking it must terminate
/// quickly and report the ontology as consistent.
#[test]
fn cyclic_existential_chain_terminates_and_consistent() -> Result<()> {
    let a = cls("http://example.org/A");
    let onto = ontology(vec![
        subclass(a.clone(), some("http://example.org/R", a.clone())),
        assert_class("http://example.org/a", a.clone()),
    ]);

    let mut tableau = build_tableau(BlockingStrategy::Anywhere, onto, 5000)?;
    let state = tableau.expand()?;
    assert_eq!(
        state,
        TableauState::Satisfiable,
        "A ⊑ ∃R.A with a:A should be consistent and terminate"
    );
    // The expansion must remain bounded — blocking must prevent an unbounded chain.
    assert!(
        tableau.nodes().len() <= 10,
        "node count blew up for cyclic chain: {}",
        tableau.nodes().len()
    );
    Ok(())
}

/// The same cyclic `TBox` must terminate for every supported blocking strategy.
#[test]
fn cyclic_chain_terminates_for_all_strategies() -> Result<()> {
    let a = cls("http://example.org/A");
    let onto = ontology(vec![
        subclass(a.clone(), some("http://example.org/R", a.clone())),
        assert_class("http://example.org/a", a.clone()),
    ]);

    for strategy in [
        BlockingStrategy::Anywhere,
        BlockingStrategy::Ancestor,
        BlockingStrategy::Pairwise,
        BlockingStrategy::Single,
        BlockingStrategy::Core,
        BlockingStrategy::Dynamic,
        BlockingStrategy::Optimal,
        BlockingStrategy::Indexed,
    ] {
        let mut tableau = build_tableau(strategy, onto.clone(), 5000)?;
        assert_eq!(
            tableau.blocking_strategy, strategy,
            "tableau must honour the configured blocking strategy"
        );
        let state = tableau.expand()?;
        assert_eq!(
            state,
            TableauState::Satisfiable,
            "strategy {strategy:?} failed to terminate/be consistent on cyclic chain"
        );
    }
    Ok(())
}

/// `C ⊑ ∃R.C`, `A ⊑ C`: the subclass `A` must remain satisfiable and the whole
/// ontology consistent, terminating within the timeout.
#[test]
fn cyclic_with_subclass_a_satisfiable() -> Result<()> {
    let a = cls("http://example.org/A");
    let c = cls("http://example.org/C");
    let onto = ontology(vec![
        subclass(c.clone(), some("http://example.org/R", c.clone())),
        subclass(a.clone(), c.clone()),
    ]);

    let mut r = Reasoner::new(ReasonerConfig {
        reasoning: config_with_timeout(BlockingStrategy::Anywhere, 5000),
        ..Default::default()
    })?;
    r.load_ontology(onto)?;

    assert!(
        r.is_class_satisfiable(&a)?,
        "A should be satisfiable with C ⊑ ∃R.C, A ⊑ C"
    );
    assert!(
        r.is_consistent()?,
        "ontology with C ⊑ ∃R.C, A ⊑ C should be consistent"
    );
    Ok(())
}

// ──────────────────────────────────────────────────────────────────────────────
// Blocking actually marks nodes
// ──────────────────────────────────────────────────────────────────────────────

/// Two `∃R.C` restrictions rooted at two individuals produce two R-successors
/// with identical labels `{C}`. Anywhere blocking must mark the later successor
/// as blocked by the earlier one, and the expansion must stay bounded.
#[test]
fn identical_successor_is_blocked() -> Result<()> {
    let a = cls("http://example.org/A");
    let b = cls("http://example.org/B");
    let c = cls("http://example.org/C");
    let onto = ontology(vec![
        subclass(a.clone(), some("http://example.org/R", c.clone())),
        subclass(b.clone(), some("http://example.org/R", c.clone())),
        assert_class("http://example.org/a", a),
        assert_class("http://example.org/b", b),
    ]);

    let mut tableau = build_tableau(BlockingStrategy::Anywhere, onto, 5000)?;
    let state = tableau.expand()?;
    assert_eq!(state, TableauState::Satisfiable);

    let generated: Vec<_> = tableau
        .nodes()
        .iter()
        .filter(|n| n.node_type == NodeType::Generated)
        .collect();
    assert!(
        generated.len() >= 2,
        "expected at least two generated R-successors, got {}",
        generated.len()
    );

    let blocked: Vec<_> = generated.iter().filter(|n| n.is_blocked()).collect();
    assert!(
        !blocked.is_empty(),
        "expected at least one generated node to be blocked; nodes: {:?}",
        tableau
            .nodes()
            .iter()
            .map(|n| (n.id, n.node_type, n.is_blocked(), n.blocking_info.blocker))
            .collect::<Vec<_>>()
    );

    // The blocker must be an earlier generated node (never the root / a nominal).
    for node in blocked {
        let blocker = node
            .blocking_info
            .blocker
            .expect("blocked node must record its blocker");
        assert!(
            blocker < node.id,
            "blocker {} must precede blocked node {}",
            blocker,
            node.id
        );
        assert!(
            matches!(
                tableau.nodes()[blocker].node_type,
                NodeType::Generated | NodeType::Individual
            ),
            "blocker of node {} should be a non-root, non-nominal node",
            node.id
        );
    }
    Ok(())
}

/// Blocking must stop expansion even when the ontology also contains
/// disjointness constraints on the originating classes (a configuration that
/// would otherwise keep generating successors in a non-blocking tableau).
#[test]
fn blocking_vs_disjointness_terminates() -> Result<()> {
    let a = cls("http://example.org/A");
    let b = cls("http://example.org/B");
    let c = cls("http://example.org/C");
    let onto = ontology(vec![
        subclass(a.clone(), some("http://example.org/R", c.clone())),
        subclass(b.clone(), some("http://example.org/R", c.clone())),
        disjoint(a.clone(), b.clone()),
        assert_class("http://example.org/a", a),
        assert_class("http://example.org/b", b),
    ]);

    let mut tableau = build_tableau(BlockingStrategy::Anywhere, onto, 5000)?;
    let state = tableau.expand()?;
    assert_eq!(state, TableauState::Satisfiable);
    assert!(
        tableau.nodes().len() <= 10,
        "node count blew up: {}",
        tableau.nodes().len()
    );
    Ok(())
}

// ──────────────────────────────────────────────────────────────────────────────
// Nominal safety
// ──────────────────────────────────────────────────────────────────────────────

/// Nominal (named-individual) nodes must never be marked blocked, even in a
/// cyclic ontology where generated successors are blocked.
#[test]
fn nominal_nodes_never_blocked() -> Result<()> {
    let a = cls("http://example.org/A");
    let onto = ontology(vec![
        subclass(a.clone(), some("http://example.org/R", a.clone())),
        assert_class("http://example.org/a", a.clone()),
        assert_class("http://example.org/b", a.clone()),
    ]);

    let mut tableau = build_tableau(BlockingStrategy::Anywhere, onto, 5000)?;
    let state = tableau.expand()?;
    assert_eq!(state, TableauState::Satisfiable);

    let nominals: Vec<_> = tableau
        .nodes()
        .iter()
        .filter(|n| n.node_type == NodeType::Nominal)
        .collect();
    assert!(
        !nominals.is_empty(),
        "expected nominal nodes in the tableau"
    );
    for n in nominals {
        assert!(
            !n.is_blocked(),
            "nominal node {} must never be blocked",
            n.id
        );
    }

    // The chain generated successors (a : A unfolds to ∃R.A), and at least one
    // generated node is blocked, proving the blocking machinery ran alongside
    // the nominal nodes.
    let blocked_generated = tableau
        .nodes()
        .iter()
        .filter(|n| n.node_type == NodeType::Generated && n.is_blocked())
        .count();
    assert!(
        blocked_generated >= 1,
        "expected at least one blocked generated node; nodes: {:?}",
        tableau
            .nodes()
            .iter()
            .map(|n| (n.id, n.node_type, n.is_blocked()))
            .collect::<Vec<_>>()
    );
    Ok(())
}

// ──────────────────────────────────────────────────────────────────────────────
// Termination guarantee
// ──────────────────────────────────────────────────────────────────────────────

/// Termination guard: a strongly cyclic `TBox` (`A ≡ ∃R.A` plus `A ⊑ ∃R.A`) with an
/// `ABox` individual is the worst case for unbounded expansion. It must return a
/// completed state (never time out / hang), and do so quickly.
#[test]
fn strongly_cyclic_terminates_within_timeout() -> Result<()> {
    let a = cls("http://example.org/A");
    let some_a = some("http://example.org/R", a.clone());
    let onto = ontology(vec![
        equiv(a.clone(), some_a.clone()),
        subclass(a.clone(), some_a.clone()),
        assert_class("http://example.org/a", a.clone()),
    ]);

    let mut tableau = build_tableau(BlockingStrategy::Anywhere, onto, 3000)?;
    let start = std::time::Instant::now();
    let state = tableau.expand()?;
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "strongly cyclic expansion took too long (potential hang)"
    );
    assert_eq!(
        state,
        TableauState::Satisfiable,
        "strongly cyclic ontology should terminate and be consistent"
    );
    Ok(())
}

/// **F37 bounded no-hang regression (NOT ignored).**
///
/// **F37 (2026-12-04) is fixed** — the four verdict-specific cyclic tests above
/// are *not* ignored and now pass: `existential_obligations_covered` lets a
/// cyclic witness whose blocker already discharged the same `∃` stay blocked
/// (chain stops → `Satisfiable`), while a `dl-035` witness whose blocker has not
/// is *not* blocked and its pending rule fires. The per-node "drain" that used to
/// un-block blocked nodes (letting every chain node expand once) is gone, and the
/// recursive `mirrors_pair` bisimulation — which livelocked in
/// `update_blocking → blocker_is_valid → blocker_mirrors_successors` on
/// 2026-12-04 — is reverted (must not return).
///
/// This test is the standing **no-hang watchdog**: whatever blocking does, the
/// reasoner must *return*. It runs on a worker thread awaited by a hard
/// `recv_timeout`, so a livelock **fails** rather than hangs the harness, and the
/// generous 30 s bound (20× the configured 1.5 s budget) cannot false-fail a
/// slow-but-terminating run.
#[test]
fn cyclic_blocking_returns_within_hard_bound() -> Result<()> {
    let a = cls("http://example.org/A");
    let onto = ontology(vec![
        subclass(a.clone(), some("http://example.org/R", a.clone())),
        assert_class("http://example.org/a", a),
    ]);

    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        // Budget the tableau itself, but the *hard* timeout is the receiver's.
        let outcome = (|| -> Result<TableauState> {
            let mut tableau = build_tableau(BlockingStrategy::Anywhere, onto, 1500)?;
            tableau.expand()
        })();
        let _ = tx.send(outcome);
    });

    let hard_bound = Duration::from_secs(30);
    match rx.recv_timeout(hard_bound) {
        Ok(Ok(state)) => {
            // Returned a verdict or `Unknown` — termination holds.
            assert!(
                matches!(
                    state,
                    TableauState::Satisfiable | TableauState::Unsatisfiable | TableauState::Unknown
                ),
                "expand() must resolve to a defined state, got {state:?}"
            );
            let _ = worker.join();
        }
        Ok(Err(e)) => {
            let _ = worker.join();
            return Err(e);
        }
        Err(_) => {
            // Deliberately no join: the worker is livelocked; fail fast.
            panic!(
                "cyclic blocking did not return within {hard_bound:?} — livelock in \
                 update_blocking/blocker_mirrors_successors (F37 termination regression)"
            );
        }
    }
    Ok(())
}

// ──────────────────────────────────────────────────────────────────────────────
// Phase A: cached signatures must not change blocking semantics
// ──────────────────────────────────────────────────────────────────────────────

/// Phase A rewrite: per-node signatures are now cached and keyed by
/// `label_version` instead of being re-cloned/re-hashed for every pairwise
/// comparison. On a cyclic existential `TBox` with an `ABox` every one of the
/// 8 strategies must still terminate, report the ontology consistent, and
/// keep the node count bounded — i.e. the cache changes the *cost* of
/// blocking, never its decisions.
#[test]
fn cyclic_existential_bounded_for_all_strategies_with_cached_signatures() -> Result<()> {
    let a = cls("http://example.org/A");
    let onto = ontology(vec![
        subclass(a.clone(), some("http://example.org/R", a.clone())),
        assert_class("http://example.org/a", a.clone()),
        assert_class("http://example.org/b", a),
    ]);

    for strategy in [
        BlockingStrategy::Anywhere,
        BlockingStrategy::Ancestor,
        BlockingStrategy::Pairwise,
        BlockingStrategy::Single,
        BlockingStrategy::Core,
        BlockingStrategy::Dynamic,
        BlockingStrategy::Optimal,
        BlockingStrategy::Indexed,
    ] {
        let mut tableau = build_tableau(strategy, onto.clone(), 5000)?;
        let start = std::time::Instant::now();
        let state = tableau.expand()?;
        let elapsed = start.elapsed();
        assert_eq!(
            state,
            TableauState::Satisfiable,
            "strategy {strategy:?} must terminate and be consistent"
        );
        assert!(
            tableau.nodes().len() <= 16,
            "strategy {strategy:?}: node count blew up with cached signatures: {}",
            tableau.nodes().len()
        );
        assert!(
            elapsed < Duration::from_secs(3),
            "strategy {strategy:?} took {elapsed:?} (potential non-termination)"
        );
    }
    Ok(())
}

/// The cache must not silently *disable* blocking: with two individuals
/// unfolding the same `∃R.A`, the two generated R-successors carry identical
/// labels and the later one must still be blocked by the earlier one.
#[test]
fn cached_signatures_still_block_identical_successors() -> Result<()> {
    let a = cls("http://example.org/A");
    let onto = ontology(vec![
        subclass(a.clone(), some("http://example.org/R", a.clone())),
        assert_class("http://example.org/a", a.clone()),
        assert_class("http://example.org/b", a),
    ]);

    let mut tableau = build_tableau(BlockingStrategy::Anywhere, onto, 5000)?;
    let state = tableau.expand()?;
    assert_eq!(state, TableauState::Satisfiable);

    let blocked_generated = tableau
        .nodes()
        .iter()
        .filter(|n| n.node_type == NodeType::Generated && n.is_blocked())
        .count();
    assert!(
        blocked_generated >= 1,
        "expected at least one blocked generated node with cached signatures; nodes: {:?}",
        tableau
            .nodes()
            .iter()
            .map(|n| (n.id, n.node_type, n.is_blocked(), n.blocking_info.blocker))
            .collect::<Vec<_>>()
    );
    Ok(())
}

// ──────────────────────────────────────────────────────────────────────────────
// Phase E: blocker candidacy (Root/Nominal nodes are never blockers)
// ──────────────────────────────────────────────────────────────────────────────

/// Phase E: across every strategy, no node may ever be blocked by a `Root` or
/// `Nominal` node — the checkers skip those candidates in the pairwise scan
/// (`blocking::may_be_blocker`) and the executor post-filter rejects them.
/// Nominals are still present in the tableau (the two `a`/`b` individuals),
/// so this exercises exactly the "nominal candidates exist" workload.
#[test]
fn blockers_are_never_root_or_nominal_nodes() -> Result<()> {
    let a = cls("http://example.org/A");
    let onto = ontology(vec![
        subclass(a.clone(), some("http://example.org/R", a.clone())),
        assert_class("http://example.org/a", a.clone()),
        assert_class("http://example.org/b", a),
    ]);

    for strategy in [
        BlockingStrategy::Anywhere,
        BlockingStrategy::Ancestor,
        BlockingStrategy::Pairwise,
        BlockingStrategy::Single,
        BlockingStrategy::Core,
        BlockingStrategy::Dynamic,
        BlockingStrategy::Optimal,
        BlockingStrategy::Indexed,
    ] {
        let mut tableau = build_tableau(strategy, onto.clone(), 5000)?;
        let state = tableau.expand()?;
        assert_eq!(state, TableauState::Satisfiable, "strategy {strategy:?}");

        for node in tableau.nodes() {
            if let Some(blocker) = node.blocking_info.blocker {
                let blocker_type = tableau.nodes()[blocker].node_type;
                assert!(
                    matches!(blocker_type, NodeType::Generated | NodeType::Individual),
                    "strategy {strategy:?}: node {} is blocked by {blocker_type:?} node {blocker}",
                    node.id
                );
            }
        }
    }
    Ok(())
}

// ──────────────────────────────────────────────────────────────────────────────
// R3 — the pathological subclass chain must not rebuild unread signatures
// ──────────────────────────────────────────────────────────────────────────────

/// `C0 ⊑ C1 ⊑ … ⊑ C{n}` plus `x : C0…C{types-1}` — the R3 fixture.
///
/// The TBox-encoding `Root` accumulates every chain label (n+1 labels) and is
/// re-touched by most rule applications, while the tableau holds **no**
/// blocker-candidate node at all (only `Root` + one `Nominal`), so no signature
/// can ever be read.
fn subclass_chain_ontology(n_chain: usize, n_types: usize) -> Ontology {
    let cls = |i: usize| {
        ClassExpression::Class(Class::new(IRI::new(&format!(
            "http://bench.example.org/chain{n_chain}/C{i}"
        ))))
    };
    let mut onto = Ontology::new();
    for i in 0..n_chain {
        onto.add_axiom(Axiom::SubClassOf(SubClassOfAxiom {
            id: i as u64,
            subclass: cls(i),
            superclass: cls(i + 1),
            annotations: vec![],
        }));
    }
    let x = Individual::Named(NamedIndividual {
        iri: IRI::new("http://bench.example.org/chain/x"),
    });
    for i in 0..n_types {
        onto.add_axiom(Axiom::ClassAssertion(ClassAssertionAxiom {
            id: (n_chain + i) as u64,
            class: cls(i),
            individual: x.clone(),
            annotations: vec![],
        }));
    }
    onto
}

/// **R3 regression (counter + timing bound).**
///
/// The 2 000-link chain is the pathological fixture behind the documented
/// "first-query consistency tableau ≈ 8–10 s debug" residual. Measured A/B on
/// the same machine (debug):
///
/// | | `signature_recomputations` | label-hashes | `is_consistent` |
/// |---|---|---|---|
/// | before the blocker-candidacy filter | 7 500 (node 0 = Root) | 42 515 012 | **9.93 s** (n=4000: 39.9 s ⇒ clean n²) |
/// | after (F4) | **0** | **0** | **0.72 s** (n=4000: 2.49 s) |
///
/// Both lines fail the assertions below: the counter is deterministic (the
/// fixture has no blocker-candidate node, so *zero* signatures may be hashed)
/// and the 4 s debug bound sits well under the 9.93 s quadratic cost while
/// leaving ≈5× headroom over the measured 0.72 s.
#[test]
fn subclass_chain_consistency_rebuilds_no_signatures() -> Result<()> {
    let onto = subclass_chain_ontology(2000, 30);
    let mut tableau = build_tableau(BlockingStrategy::Anywhere, onto, 120_000)?;

    let start = std::time::Instant::now();
    let state = tableau.expand()?;
    let elapsed = start.elapsed();

    assert_eq!(
        state,
        TableauState::Satisfiable,
        "the chain fixture is satisfiable"
    );

    let stats = tableau.statistics();
    assert_eq!(
        stats.signature_recomputations, 0,
        "no node in this fixture may serve as a blocker candidate (only Root + one \
         Nominal), so rebuilding {} signature(s) means an unread signature was hashed \
         again — the O(n²) R3 cost",
        stats.signature_recomputations
    );

    let bound = if cfg!(debug_assertions) {
        Duration::from_secs(4)
    } else {
        Duration::from_secs(2)
    };
    assert!(
        elapsed < bound,
        "the {elapsed:?} consistency tableau on a 2000-link chain exceeds the {bound:?} \
         bound (pre-F4: 9.93 s debug — quadratic signature rebuild)"
    );
    Ok(())
}

// ──────────────────────────────────────────────────────────────────────────────
// Single-threaded hot path — the iteration counters (documented residual)
// ──────────────────────────────────────────────────────────────────────────────

/// The documented residual ("the tableau is effectively single-threaded; 429
/// static-node expansion iterations on `tosemServices`") is now **measurable in
/// tree** through `TableauStatistics::{expansion_iterations, blocking_passes,
/// blocking_skips}`.
///
/// On this fixture every loop turn after the first only re-touches `Root`
/// labels (the chain's TBox encoding) and pops one rule — the node/edge shape
/// never moves — so the blocking-content gate (Phase D2) must short-circuit the
/// O(n²) pairwise pass on (almost) every turn instead of paying it 500 times.
/// Before the gate: `blocking_passes = 501`, `blocking_skips = 0`.
#[test]
fn tbox_label_churn_short_circuits_blocking_passes() -> Result<()> {
    let onto = subclass_chain_ontology(500, 30);
    let mut tableau = build_tableau(BlockingStrategy::Anywhere, onto, 60_000)?;
    let state = tableau.expand()?;
    assert_eq!(state, TableauState::Satisfiable);

    let stats = tableau.statistics();
    assert!(
        stats.expansion_iterations > 400,
        "expected one loop turn per chain link, got {}",
        stats.expansion_iterations
    );
    assert!(
        stats.blocking_skips > 400,
        "TBox-only label churn must be short-circuited, got {} skips / {} passes",
        stats.blocking_skips,
        stats.blocking_passes
    );
    assert!(
        stats.blocking_passes < 100,
        "the pairwise blocking pass must not run once per iteration: {} passes",
        stats.blocking_passes
    );
    Ok(())
}
