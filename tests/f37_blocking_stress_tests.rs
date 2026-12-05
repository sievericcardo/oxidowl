//! **F37 hardening — deterministic stress regression for cyclic blocking.**
//!
//! 2026-12-05 (gh40): a batch run livelocked for **2h54m at 100 % CPU** inside
//! `update_blocking → fallback_subset_blocker → HashSet<ConceptLabel>::is_subset`
//! with `m2a_qa_adversarial`'s `e23_complex_equivalence_cycle`,
//! `e23_complex_expansion_cycle` and `e31_cyclic_self_existential` spinning —
//! flaky and hash-order dependent (112 green runs after the kill).
//!
//! The two structural causes are fixed in `src/core/tableau/executor.rs`:
//! * the skip path re-ran a full `update_blocking` (touch + O(n²) fallback scan)
//!   on *every* blocked-rule skip — dead work now that F37 removed the drain;
//! * `fallback_subset_blocker` had no bound — it now carries a per-pass
//!   `visited (node,candidate)` set and a hard `budget`, returning `None`
//!   (no blocker ⇒ the node expands) on exhaustion.
//!
//! This test makes the guarantee observable: it runs a family of cyclic
//! blocking fixtures (the shapes that hung, plus the `tableau_blocking_tests`
//! cyclic cases) **many times in one process**, varying axiom insertion order,
//! each under a **hard per-iteration timeout** on a worker thread. A livelock
//! *fails* the test (panic) instead of hanging the harness.
//!
//! `mirrors_pair` / recursive bisimulation must never return (it livelocked in
//! `blocker_mirrors_successors` on 2026-12-04); the correspondence here stays
//! the iterative blocker-chain walk + O(1) inequality probe.

mod helpers;

use helpers::df::DF;
use oxidowl::{
    Result,
    config::{BlockingStrategy, ReasoningConfig},
    core::tableau::{Tableau, TableauState},
};
use std::sync::{Arc, mpsc};
use std::time::Duration;

const EX: &str = "http://ex.org/";

/// Cyclic blocking shapes — the fixtures that must terminate.
/// `reversed` flips axiom insertion order (hash/insertion-order sensitivity).
fn cyclic_fixture(shape: usize, reversed: bool) -> oxidowl::ontology::Ontology {
    let df = DF::new();
    let a = df.class_ce(format!("{EX}A"));
    let c = df.class_ce(format!("{EX}C"));
    let r = df.obj_prop(format!("{EX}R"));
    let i = df.named(format!("{EX}i"));

    let mut axioms = match shape {
        // `A ⊑ ∃R.A`, `A(i)` — plain cyclic chain (`tableau_blocking_tests`).
        0 => vec![
            df.sub_class_of(a.clone(), df.some_values_from(r, a.clone())),
            df.class_assertion(a, i),
        ],
        // `A ≡ ∃R.A`, `A ⊑ ∃R.A`, `A(i)` — strongly cyclic (both directions).
        1 => {
            let some_a = df.some_values_from(r, a.clone());
            vec![
                df.equivalent_classes(vec![a.clone(), some_a.clone()]),
                df.sub_class_of(a.clone(), some_a),
                df.class_assertion(a, i),
            ]
        }
        // `A ≡ ∃R.A`, `A(i)` — equivalence-only cycle (gh40 `e23_complex_equivalence`).
        2 => vec![
            df.equivalent_classes(vec![a.clone(), df.some_values_from(r, a.clone())]),
            df.class_assertion(a, i),
        ],
        // `C ⊑ ∃R.C`, `A ⊑ C`, `A(i)` — subclass-chained cycle.
        _ => vec![
            df.sub_class_of(c.clone(), df.some_values_from(r, c.clone())),
            df.sub_class_of(a, c),
            df.class_assertion(df.class_ce(format!("{EX}A")), i),
        ],
    };
    if reversed {
        axioms.reverse();
    }
    let mut ont = df.build_ontology(axioms);
    df.auto_declare(&mut ont);
    ont
}

/// Hard per-iteration budget; a genuine non-termination blows past this.
const PER_ITER: Duration = Duration::from_secs(10);

/// Run one cyclic fixture on a worker thread and require it to return a
/// *defined* tableau state within [`PER_ITER`].
fn run_bounded(shape: usize, reversed: bool) {
    let onto = cyclic_fixture(shape, reversed);
    let (tx, rx) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let outcome =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<TableauState> {
                let config = ReasoningConfig {
                    blocking_strategy: BlockingStrategy::Anywhere,
                    timeout: Some(PER_ITER),
                    ..Default::default()
                };
                let mut tableau = Tableau::from_ontology(Arc::new(onto), config)?;
                tableau.expand()
            }));
        let _ = tx.send(outcome);
    });

    match rx.recv_timeout(PER_ITER) {
        Ok(Ok(Ok(state))) => assert!(
            matches!(
                state,
                TableauState::Satisfiable | TableauState::Unsatisfiable | TableauState::Unknown
            ),
            "shape {shape} (reversed={reversed}): unexpected tableau state {state:?}"
        ),
        Ok(Ok(Err(e))) => panic!("shape {shape} (reversed={reversed}): tableau error {e}"),
        Ok(Err(_)) => panic!("shape {shape} (reversed={reversed}): tableau panicked"),
        Err(_) => panic!(
            "F37 NON-TERMINATION: shape {shape} (reversed={reversed}) did not return within \
             {PER_ITER:?} — blocking livelock in update_blocking/fallback_subset_blocker"
        ),
    }
    // Worker already returned (or the recv_timeout panicked); joining is safe.
    let _ = worker.join();
}

/// 100 iterations × 4 shapes × both insertion orders, every run must return.
///
/// A livelock fails here (panic on the hard timeout) rather than hanging the
/// test process — the property gh40 violated.
#[test]
fn f37_cyclic_blocking_terminates_under_stress() {
    const ITERS: usize = 100;
    for iter in 0..ITERS {
        let shape = iter % 4;
        let reversed = ((iter / 4) % 2) == 1;
        run_bounded(shape, reversed);
    }
}
