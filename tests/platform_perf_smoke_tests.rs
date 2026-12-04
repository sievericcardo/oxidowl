//! Cross-platform performance smoke — the owner parity gate.
//!
//! WHY: OxidOWL must have the **same performance model on macOS, Linux and
//! Windows**: one algorithmic path, sampled through *direct* OS APIs (procfs
//! read / libproc syscall / Win32 call) and never through a platform-specific
//! subprocess (`ps`, `vm_stat`, `sysctl`, `wmic`, …). This file turns that
//! invariant into a test:
//!
//! * **Sampling burst** — 200 memory snapshots must complete far below the
//!   cost of 200 subprocesses. Catches any platform reintroducing a fork/exec
//!   in `current_rss_bytes` or `get_system_available_memory` (macOS already
//!   paid this twice: `ps -o rss=` ≈ 5–6.5 % of a run, `vm_stat` per snapshot).
//! * **ORE workloads** — `ore_ont_10009` consistency, `ore_ont_10004`
//!   classification and consistency, plus a synthetic ~10k-axiom chain, each
//!   with a **generous ceiling** (see table below) *and* an asserted
//!   correctness verdict, so a fast-but-wrong answer fails too.
//!
//! Ceilings (release) are generous multiples of the measured macOS baseline
//! (docs/PERF-PROFILE.md §10) — they absorb 2–4× hardware/runner variance
//! while still failing any platform that pays seconds of per-sample or
//! per-iteration overhead:
//!
//! | Workload | macOS baseline (release) | Ceiling (release) |
//! |---|---|---|
//! | 200 memory snapshots | ≲ 10 ms | 500 ms |
//! | `ore_ont_10009` consistency | ≈ 0.1 s | 10 s |
//! | `ore_ont_10004` classification | ≈ 0.5 s | 15 s |
//! | `ore_ont_10004` consistency | ≈ 4–5 s | 30 s |
//!
//! (A synthetic workload was tried and deliberately dropped: a 10k-deep
//! subclass chain legitimately needs ~7 GB under the default cap, and 10k flat
//! axioms over 20k classes classify in ≈ 90 s — both are *workloads*, not
//! smokes. The committed ORE fixtures already provide the 10k-axiom scale.)
//!
//! Debug builds are ~10–30× slower, so ceilings are scaled ×10 under
//! `debug_assertions` (keeps local `cargo test` green without weakening the
//! release gate). Heavy workloads are `#[ignore]`d so the default suite stays
//! fast; the CI `perf-smoke` job runs them in release with `--include-ignored`:
//!
//! ```sh
//! cargo test --release --test platform_perf_smoke_tests -- --include-ignored --test-threads=1
//! ```
#![cfg(not(miri))]

use oxidowl::{
    ReasonerConfig, core::reasoner::Reasoner, parsers::parse_file_auto,
    performance::PerformanceMonitor,
};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

// ── helpers ─────────────────────────────────────────────────────────────────

/// Locate a tracked fixture relative to the package root (cargo test cwd) or
/// one level up. Panics when missing: these files are tracked in git, so a
/// missing fixture means a broken checkout and the gate must fail loudly.
fn fixture(rel: &str) -> PathBuf {
    for base in ["", "../"] {
        let p = Path::new(base).join(rel);
        if p.exists() {
            return p;
        }
    }
    panic!("fixture {rel} not found — tracked in git; run from the repository root");
}

/// Release ceilings are the enforced gate; debug builds are ~10–30× slower,
/// so scale locally without weakening what CI (release) actually checks.
fn ceiling(release_ceiling: Duration) -> Duration {
    if cfg!(debug_assertions) {
        release_ceiling.saturating_mul(10)
    } else {
        release_ceiling
    }
}

/// Parse a fixture and build a default-configured reasoner (the shipped
/// defaults also arm the in-process `max_memory_mb` guard, so the smoke
/// exercises the guarded path on every platform).
fn reasoner_for(path: &Path) -> Reasoner {
    let ontology =
        parse_file_auto(path).unwrap_or_else(|e| panic!("failed to parse {}: {e}", path.display()));
    let mut reasoner = Reasoner::new(ReasonerConfig::default()).expect("reasoner construction");
    reasoner
        .load_ontology(ontology)
        .unwrap_or_else(|e| panic!("failed to load {}: {e}", path.display()));
    reasoner
}

/// Assert one workload finished inside its ceiling, printing the measurement.
fn assert_within(elapsed: Duration, limit: Duration, what: &str) {
    println!("[perf-smoke] {what}: {elapsed:?} (ceiling {limit:?})");
    assert!(
        elapsed <= limit,
        "{what} took {elapsed:?}, ceiling is {limit:?} — a platform-specific \
         performance regression (subprocess fork, blocking syscall or divergent \
         algorithm) tripped the gate; see docs/PERF-PROFILE.md §10"
    );
}

// ── 1. Sampling burst (always on; fast on every platform and profile) ──────

#[test]
fn memory_sampling_is_subprocess_free_on_every_platform() {
    // 200 snapshots = 200 × (RSS sample + available-memory query) through the
    // public API. Direct APIs cost ~µs each (≲ 10 ms total); the historical
    // macOS path forked `ps` + `vm_stat` per sample (≥ 3 ms each ⇒ multi-second
    // total) and must never come back on any OS.
    let monitor = PerformanceMonitor::new(true);
    let limit = ceiling(Duration::from_millis(500));

    let start = Instant::now();
    for _ in 0..200 {
        let snapshot = monitor
            .snapshot_memory(0, 0)
            .expect("snapshot must succeed")
            .expect("enabled monitor must return a snapshot");
        assert!(
            snapshot.heap_allocated > 1024 * 1024,
            "RSS sample must be > 1 MB, got {}",
            snapshot.heap_allocated
        );
    }
    assert_within(start.elapsed(), limit, "200 memory snapshots");
}

// ── 2. ORE workloads: correctness verdict + ceiling ─────────────────────────

#[test]
fn ore_ont_10009_consistency_meets_ceiling() {
    let reasoner = reasoner_for(&fixture("ontologies-test/ore_ont_10009.owl"));
    let start = Instant::now();
    let consistent = reasoner
        .is_consistent()
        .expect("consistency must not error");
    let elapsed = start.elapsed();

    assert!(consistent, "ore_ont_10009 must be consistent");
    assert_within(
        elapsed,
        ceiling(Duration::from_secs(10)),
        "ore_10009 consistency",
    );
}

#[test]
#[ignore = "heavy release workload; CI perf-smoke runs it with --include-ignored"]
fn ore_ont_10004_classification_meets_ceiling() {
    let mut reasoner = reasoner_for(&fixture("ontologies-test/ore_ont_10004.owl"));
    let start = Instant::now();
    let result = reasoner.classify().expect("classification must not error");
    let elapsed = start.elapsed();

    assert!(
        !result.hierarchy.is_empty(),
        "ore_ont_10004 must classify into a non-empty hierarchy"
    );
    assert_within(
        elapsed,
        ceiling(Duration::from_secs(15)),
        "ore_10004 classification",
    );
}

#[test]
#[ignore = "heavy release workload; CI perf-smoke runs it with --include-ignored"]
fn ore_ont_10004_consistency_meets_ceiling() {
    let reasoner = reasoner_for(&fixture("ontologies-test/ore_ont_10004.owl"));
    let start = Instant::now();
    let consistent = reasoner
        .is_consistent()
        .expect("consistency must not error");
    let elapsed = start.elapsed();

    assert!(consistent, "ore_ont_10004 must be consistent");
    assert_within(
        elapsed,
        ceiling(Duration::from_secs(30)),
        "ore_10004 consistency",
    );
}
