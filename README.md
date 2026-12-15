# <img src="oxidowl.webp" alt="OxidOWL Logo generated with Google Gemini" width="35"/> OxidOWL

A high-performance Description Logic reasoner for OWL 2 DL ontologies, implemented in Rust with tableau algorithms, parallel computation, and horned-owl integration developed with coding agents.

[![CI](https://github.com/sievericcardo/oxidowl/actions/workflows/ci.yml/badge.svg)](https://github.com/sievericcardo/oxidowl/actions/workflows/ci.yml)
[![Release](https://github.com/sievericcardo/oxidowl/actions/workflows/release.yml/badge.svg)](https://github.com/sievericcardo/oxidowl/actions/workflows/release.yml)
[![License: LGPL-3.0-or-later](https://img.shields.io/badge/License-LGPL%20v3%2B-blue.svg)](LICENSE)
[![Rust 1.88+](https://img.shields.io/badge/rust-1.88%2B-orange.svg)](https://www.rust-lang.org)
[![Version 4.0.1](https://img.shields.io/badge/version-4.0.1-green.svg)](Cargo.toml)

## Overview

OxidOWL is a tableau-based reasoner for the Description Logic SROIQV(D), supporting most of OWL 2 DL. It is built on [horned-owl](https://github.com/phillord/horned-owl) and was inspired by [HermiT](https://github.com/owlcs/hermit-reasoner) and [Konclude](https://github.com/konclude/Konclude).

**Current status — v4.0.1** (Rust edition 2024, MSRV 1.88):

- **Tests (v4.0.1 QA, 2026-12-09): full workspace 3 370 passed / 0 failed / 14 ignored; `--no-default-features` lib 856/0/0; W3C OWL 2 DL 532/532 on both engines.** The 3.0.0 audit remains the last target-by-target count: 128 test targets (125 `tests/*.rs` + lib + main + `performance_tests`) — raw **3033 passed / 0 failed / 13 ignored**, unique **2977** across **187 `test result:` lines** (the extra lines are self-spawn child re-executions); doctests 8 / 0 / 7 (artifact `target/qa/workspace-ci-final.log`; audit recorded in the 2026-12-06 CI wave). The full suite includes the finite pre-check (`core::finite` lib 22 + `tests/finite_precheck_tests` 12 fixture/control). Lint/format gates from that audit: `cargo fmt --all -- --check`; `cargo clippy --allow-dirty --fix -- -Wclippy::pedantic -Wclippy::correctness` applied (**32 files / ~113 fixes**) with pedantic+correctness warnings **22 → 0** (debug + release); CI-exact `-D warnings` exits 0; no blanket allows added.
- **Official W3C OWL 2 DL corpus: 266/266 (100 %) PASS on both engines** (traditional and hyper, zero engine divergence) via the sound finite-model pre-check (`src/core/finite/`; `tests/finite_precheck_tests` 12/0, `lib` 891/0) — HermiT/Konclude may time out or be wrong on the three former residuals; we match the W3C expected verdicts.
- Feature builds verified: default, `metrics`, `runtime-monitoring`, `server`, `server,sparql`, `ml`, `profiling`, `all-features`, and `cargo doc --no-deps`. Honest scope: reasoning core and CLI are stable; servers, OWLlink, distributed reasoning and ML are experimental — see [Known Limitations](#known-limitations--experimental-features).

## Table of Contents

- [ OxidOWL](#-oxidowl)
  - [Overview](#overview)
  - [Table of Contents](#table-of-contents)
  - [What's New in 4.0.1](#whats-new-in-401)
    - [What's New in 3.0.0](#whats-new-in-300)
    - [What's New in 2.1.1](#whats-new-in-211)
  - [Feature Matrix](#feature-matrix)
  - [Installation](#installation)
    - [Prerequisites](#prerequisites)
    - [From Source](#from-source)
    - [As a Library](#as-a-library)
    - [Cargo Feature Flags](#cargo-feature-flags)
  - [Quick Start](#quick-start)
    - [Command Line](#command-line)
    - [Resource Caps](#resource-caps)
    - [Import \& local-path posture](#import--local-path-posture)
  - [Observability](#observability)
  - [Runtime monitoring (opt-in)](#runtime-monitoring-opt-in)
  - [Library Usage](#library-usage)
  - [Algorithm Selection: Traditional vs Hypertableau](#algorithm-selection-traditional-vs-hypertableau)
  - [Performance](#performance)
  - [Supported Formats](#supported-formats)
  - [Testing](#testing)
  - [CI/CD](#cicd)
  - [Known Limitations / Experimental Features](#known-limitations--experimental-features)
  - [Design notes](#design-notes)
  - [Contributing](#contributing)
  - [Roadmap](#roadmap)
  - [Citation](#citation)
  - [License](#license)
  - [Acknowledgments](#acknowledgments)
  - [Support](#support)

## What's New in 4.0.1

The v4.0.1 programme (2026-12-08 → 2026-12-10) — the compatibility-breaking
dependency and query-semantics release:

- **Query semantics aligned with HermiT**: a reasoning query on an inconsistent
  ontology throws `Inconsistent ontology: this query cannot be answered` by
  default (`reasoning.throw_inconsistent_ontology_exception = true`); only
  `is_consistent` answers `false` and explanations keep working.
  `getDifferentIndividuals` and `getUnsatisfiableClasses` are **complete by
  default** — their optional safety bounds warn and increment a truncation
  counter instead of silently returning a subset. Unknown datatypes are
  **strict** in the core reasoner and CLI; setting
  `reasoning.ignore_unsupported_datatypes = true` restores HermiT-factory
  behaviour.
- **OWL API hierarchy semantics**: hierarchy queries return
  **equivalence-class nodes** (top/bottom include equivalents, a named class is
  always in its own node, grouping is order-independent); `getSubClasses` /
  `getSuperClasses` accept complex class expressions through on-demand
  named-signature probes, and `direct` is honoured for domains/ranges.
  Entailment-capability reporting matches `isEntailed` on all 38 axiom types;
  `performance.max_hierarchy_probe_candidates` bounds the probes (never an
  unsound answer).
- **Parsing completeness**: Functional Syntax `ObjectInverseOf` parses in every
  object-property-expression position (an inverse inside
  `Declaration(ObjectProperty(...))` stays invalid); OWL/XML `abbreviatedIRI`
  is supported on entity elements, with relative IRIs resolved against the
  ontology IRI.
- **Observability (opt-in `metrics`)**: zero-dependency Prometheus registry,
  authenticated `GET /metrics`, and an atomic `--metrics-file` textfile exporter
  for batch runs. `metrics` is not a default feature and `server` implies it;
  measured steady-state overhead is ≈1.5 % (registry only) and ≈6.9 % with the
  monitor on the ~0.61 s `ore_ont_10009.owl` run — no universal percentage, a
  fixed per-process cost dominates short runs.
- **Runtime monitoring (opt-in `runtime-monitoring`)**: RTLOla-based monitor
  over five built-in rules (slow operations, error bursts, high memory,
  inconsistent results, missed successes), with `--monitor-spec` override,
  bounded event delivery and fail-open behaviour; violations surface as
  rate-limited warnings and `oxidowl_monitor_*` counters, and never change a
  verdict.
- **`chrono` → `jiff`**: removes the unmaintained `chrono` stack
  (RUSTSEC-2026-0543). **Source-breaking:** `TemporalValue` payloads and the
  datetime builtin helpers now expose jiff types; semantics were pinned by
  red-before tests for `HH:MM`, fractional offsets, month clamping, `xsd:time`
  and leap seconds (now rejected fail-closed).
- **Correctness / robustness**: the virtual Tableau `Root` is excluded from
  individual successor/predecessor and role-constraint checks (no more false
  clashes with nominal witnesses and functional properties); disjoint fillers
  in functional `Root` GCIs are detected; inverse-property functionality
  constraints are normalized.
- **Supply chain / CI**: `cargo deny` now checks the default,
  `runtime-monitoring`, `server` and `all-features` graphs. Yanked `chacha20`
  and `spin` and the non-default-graph advisories are fixed (`zip 9.4.1`,
  `candle 0.11.1`, `ctutils`, `memmap2`), with only scoped CDDL/bzip2
  exceptions for opt-in features — no allow-list widening and `yanked = "deny"`
  intact.
- **Evidence**: full workspace **3 370 passed / 0 failed / 14 ignored**,
  `--no-default-features` **856/0/0**, W3C OWL 2 DL **532/532** on both engines,
  MSRV 1.88, and `cargo deny` green on all four feature graphs.

### What's New in 3.0.0

The v3.0.0 programme (2026-11-30 → 2026-12-05):

- **Official W3C OWL 2 DL conformance corpus + differential oracle harness**: the
  full W3C `owl-test` manifest (489 cases → **266 applicable DL**, hash-guarded)
  with a HermiT/Konclude side-by-side oracle. **Current (2026-12-06):
  266/266 (100 %) PASS on both engines — traditional and hyper, zero engine
  divergence** — via the sound **finite-model pre-check**
  (`src/core/finite/`: totality-aware cardinality/pigeonhole LP with
  Fourier–Motzkin, DPLL propositional abstraction with witness propagation),
  which decides `Consistent-but-all-unsat`, `one=two` and
  `WebOnt-description-logic-040` soundly and falls back to the tableau
  otherwise; negative controls prevent false positives (`tests/finite_precheck_tests`
  12/0, `core::finite` lib 22/0) — all part of the full workspace suite:
  **128 targets, raw 3033 passed / 0 failed / 13 ignored, unique 2977**
  (187 `test result:` lines; `target/qa/workspace-ci-final.log`). Honest note: **HermiT/Konclude
  may time out or be wrong on those three — we match the W3C expected
  verdicts.** Oracle: `greenhouse.ofn`, `ore_ont_10004/10009`,
  `test_arrow_iri.ofn` and `simple_test.owl` **AGREE** with HermiT + Konclude;
  `thing_gci` is a documented taxonomy-representation artifact (`DOCUMENTED`
  in the oracle). Harness scripts live in `scripts/` — local-only, not shipped.
- **Engine: traditional is the default (correctness-first)** — `OXIDOWL_HYPER=1`
  (or `true`) opts into the clause-driven hypertableau, now at **W3C parity
  (266/266 per engine, 532/532 rows)** with fast-decline fallback (µs-scale declines, no 60 s stalls); hyper fragment
  declines fall back to traditional. `TableauAlgorithm::ProfileOptimised` now
  genuinely selects the EL/RL/QL profile reasoners with sound guards + DL fallback
  (EL **32.7×**, RL **56.2×** on n=300 classification; consistency in µs); the
  OWL 2 QL engine answers conjunctive queries by rewriting (`ql-profile`),
  falling back to DL per ontology/query. `tableau_algorithm` is therefore **no
  longer fully inert** — `Traditional` and `Hypertableau` remain inert for
  engine choice.
- **Security hardening — verdict PASS WITH HARDENING NOTES (release-ready,
  zero Medium+, no open findings)**: remote `owl:imports` default-deny with DNS pinning and
  IP-range blocking, bearer auth with fail-closed non-loopback binds, CORS
  origin allowlist, SPARQL/body limits, `cargo deny` advisory gate in CI, and
  [`SECURITY.md`](SECURITY.md) — F5–F9 closed, F10 accepted, F13 (`im` → `imbl 7.0.2`) closed, F14
  action-pinning implemented (full-SHA `uses:` pins + an inline mutable-ref CI guard; the
  `dtolnay/rust-toolchain` ref is the documented exception) with the advisory-ignore
  calendar under the 2027-03-31 review date.
- **Security hardening wave (2026-12-07) — the single remaining note is
  closed**: the F-2 version-coupling tripwire is implemented and tested, so
  the verdict is **PASS WITH HARDENING NOTES with no open findings**.
  **F-1** — RDF-star quoted-triple nesting capped at **64** in N-Triples /
  Turtle and on the write side: the crash input (`<<` × 2000) now returns
  `Err`. **F-2** — the RDF/XML entity-expansion guard takes the **exact
  `Event::DocType` extent from `quick-xml 0.37.5`** (the same build
  `oxrdfxml` uses) via the renamed direct dependency `quick-xml-037 =
  "=0.37.5"` (**adds no new version; +1 lock edge**) and replays oxrdfxml's
  declaration semantics (1 MiB per declaration, 2× input, cycles, 64-chain);
  all six historical bypass classes — duplicate declarations, parameter
  entity, comment-anchored DOCTYPE, comment `]`, lone `]`, CDATA — are
  rejected **before `ox` runs**, while legitimate DOCTYPE/ENTITY still
  parses; a **CI tripwire** asserts the guard and `oxrdfxml` share one
  quick-xml build and fails on divergence. **F-3** —
  `max_real_tableau_time_ms = 0` (documented unlimited) now uses
  `checked_add` (`None` = no deadline), guarded by
  `ReasonerConfig::validate()` and the regression
  `unlimited_real_tableau_budget_does_not_panic_classify`. **Nits N-1…N-4** —
  the SHA guard compacts whitespace (`-  uses:`, `uses :` are counted and
  rejected), the JSON-LD reifying decode is indexed O(N), `release.yml` runs
  least-privilege (`contents: read` workflow-level, `write` on the `release`
  job only), JSON-LD gains `strict_rdf11_mode`. Evidence: W3C **532/532**,
  full workspace **3224 passed / 0 failed / 14 ignored**,
  `parser_hardening_tests` **19/0**, `cargo deny` exit 0 (6 time-boxed
  ignores, 2027-03-31), fmt + clippy debug/release clean, release build/doc,
  `--no-default-features` **836/0/0**.
- **Datatype / parser / query completeness**: exact numeric + temporal +
  `rdf:langString` datatype soundness; OWL/XML and Turtle/RDF fidelity (W3C
  parser-UNSUPPORTED 88 → 0); the B1–B5 soundness and API waves
  (unsatisfiable classes → `owl:Nothing`, tri-state `is_instance_of`, real
  horned-owl adapter); GitHub issues **#37–#40 fixed** with fixtures and tests.
- **Cyclic blocking solved (F37)**: textbook successor-correspondence blocking
  (iterative, visited-set bounded) — `tableau_blocking_tests` **12/0/0** with
  the 4 cyclic tests un-ignored, `dl-035`/`dl-905` PASS, no `mirrors_pair` livelock.
- **Tooling**: clippy pedantic/correctness auto-fix sweep (**32 files /
  ~113 fixes**), warnings **22 → 0** (debug + release), `cargo fmt --all --check`
  clean, CI-exact `-D warnings` exit 0 — no blanket allows added.
- **2026-12-07 wave — correctness, hardening and performance**: `∀owl:topObjectProperty.C`
  is now applied over all nodes and told `owl:bottom{Object,Data}Property`
  facts clash (W3C `New-Feature-{Top,Bottom}ObjectProperty-001` pass both
  engines), the latent `merge_nodes_trail` undo-journal bug is fixed, the
  `≤n` data merge no longer depends on rule order (`inconsistent` without
  `FunctionalDataProperty`), decimal range emptiness is decided (F25) and the
  real-tableau sweep caps are configurable (F33); the **RDF 1.2
  `rdf:reifies` write side is closed for all four formats**, and `serde_json`
  **1.0.151 → 1.0.157** closes RUSTSEC-2026-0649/0650 with **no new
  `deny.toml` ignore**.

### What's New in 2.1.1

- **Consistency parity (2.1.1)**: `TableauAlgorithm::Hypertableau` now always **delegates to the traditional tableau** for consistency/subsumption/satisfiability (one-time warning; the toy adapter is retained as experimental); ABox consistency enforces **`FunctionalObjectProperty` / `InverseFunctionalObjectProperty` / `FunctionalDataProperty`** and **`EquivalentDataProperties`** in the traditional RBox pass; a **query-time consistency gate** began here with `get_instances`/`get_types` and has since been broadened to all reasoning queries by default (HermiT parity; see [Known Limitations](#known-limitations--experimental-features)); functional-syntax **`,` is a real delimiter** outside `<...>`/strings (no comma-suffixed IRIs; commas inside IRIs/literals preserved); **numeric literals compare by value** (`"05"^^xsd:int == "5"^^xsd:int`, boolean `true`/`1`).
- **OWLReasoner surface completed**: type/relationship queries, same/different individuals, `precompute_inferences`, Declaration/AnnotationAssertion/Rule entailment, snapshot-backed property values (inverse, subproperty, chain, derived).
- **Recursive `owl:imports` closure** (`file://` + HTTP, cycle-safe, best-effort) resolved at load time.
- **DL-safe SWRL forward-chaining materializer** wired into ontology install (rules materialize before the first query) with an explicit `materialize_swrl_rules()` entry point.
- **ABox realisation fixes**: defined-subclass inference, complex GCIs, intersection decomposition, and a recursion guard that fixed a mutual-recursion hang.
- **Inferred object/data property hierarchies** (transitive closure, equivalents, inverses, top/bottom, direct filtering).
- **`check-entailment` CLI** (premise ⊨ conclusion, correct exit codes), anonymous individuals (`_:id`) on the query path, owl:Thing/owl:Nothing fast paths, and real caching/statistics (snapshot, consistency, classification caches).

**Correctness fixes**:

- CLI `query` JSON now always includes `instances`, `classes`, and `satisfiable` fields.
- Classification / full-reasoning hierarchy is complete under `target_profile=Auto` (the EL path seeds all signature classes plus owl:Thing and falls back to DL when incomplete).
- Functional-syntax default prefix `Prefix(:=…)` is preserved; `Auto` format detection now uses the shared parser (`.rdf`, `.jsonld`, `.n3`, `.html`, `.hdt`, `.brdf` all load correctly).

**Performance** (see [Performance](#performance)): greenhouse SMOL command went from a 300 s/900 s timeout to **9.33 s**; `tosemServices` from a hang to **2.85 s**; `get_instances` first query **14.6 ms**, cached **0.2–1.8 ms**.

## Feature Matrix

| Feature | Status | Notes |
|---|---|---|
| Tableau reasoner (SROIQV(D)) | **Stable** | Consistency, satisfiability, classification, realisation, instance queries, entailment; the **traditional engine is the default (owner ruling 2026-12-01, correctness-first)** — the clause-driven hypertableau engine (E19) is an explicit opt-in with `OXIDOWL_HYPER=1` (W3C OWL 2 DL corpus **current 2026-12-07: 266/266 (100 %) PASS on both engines — traditional and hyper, 532/532 rows, zero engine divergence**, via the sound finite-model pre-check `src/core/finite/`), and any hyper fragment decline falls back to traditional (soundness first). The declared fragment is a **74-row table** (`src/core/tableau/hyper/mod.rs`, machine-checked by `tests/hypertableau_fragment_table_tests.rs`): M2a–M2c families are **decided** (disjunctive backtracking with union-label splitting, equality-disjunction heads, full ABox/RBox clause atoms, cardinalities beyond E22's bounded increment — n ≥ 2, inverse, complex/nominal fillers, negated, body-position, simple-datatype data — seeded single-nominal merges, `HasKey`, positive-shape classification of opaque data-cardinality labels (E27)), and witness chains / complex-operand / named-operand unions are decided by both engines (E20/E23 closed via E26 expression-keyed forward chaining). Choice-point cost is an undo/trailing log (E24); provably-empty disjuncts are filtered before branching; **E25 stays `partial`** (phases 1–3 in HEAD since 2026-11-30 — binary-style compile, per-fact `u32` provenance, `backtrack_to` conflict dispatch; only phase 4, failure caching, open; dual-run 0 at every N). **E22, E27, E28 and E33 are `closed`**; **M3 phases 2/4 delivered with query parity** (phases 1–5 wired, phase 6 open) and M4 delivered; the product default is **traditional** — hyper classification 0.05–0.32× traditional and the M4 both-decide perf gate **0.046×** (≤1.5×). Remaining declines (chain-in-cardinality — outside OWL 2 DL —, complex data ranges, above-cap bounds, `HasValue`/`HasSelf`, data existentials/universals, negated composites, double negations, top/bottom role labels, SWRL, multi-nominal on the product path — documented `EngineDecides`, the direct engine decides it) fall back to traditional; since 2026-12-07 the `∀owl:topObjectProperty.C`, told `owl:bottom{Object,Data}Property` and `merge_nodes_trail` journal fixes make W3C `New-Feature-{Top,Bottom}ObjectProperty-001` pass on both engines — see [Algorithm Selection](#algorithm-selection-traditional-vs-hypertableau) |
| ABox consistency (functional / inverse-functional / data-functional) | **Stable** | Traditional RBox pass: distinct values on a functional/inverse-functional/data-functional property clash; equal/duplicate values stay consistent; sub-properties and `EquivalentDataProperties` covered |
| Query-time inconsistency policy | **Stable** | By default (HermiT parity) an inconsistent ontology makes reasoning queries fail with `Inconsistent ontology: this query cannot be answered` across the OWL API surface, core `classify`/`realize` and conjunctive queries; `is_consistent` still answers `false`, and explanations keep working. `reasoning.throw_inconsistent_ontology_exception` (default **true**) set to `false` restores vacuous/ex-falso answers everywhere. The CLI/core entailment check (`-E`) deliberately stays ex-falso to match the W3C corpus |
| CLI (18 subcommands + HermiT-style flags) | **Stable** | See [Quick Start](#quick-start); there is **no** `swrl` or `benchmark` subcommand (SWRL materializes at load time; benchmarks run via `cargo bench`) |
| Recursive `owl:imports` | **Stable** | `file://` + HTTP, cycle-safe, best-effort (failed import warns and continues) |
| SWRL materialization | **Stable (DL-safe subset)** | Forward chaining at load time / `materialize_swrl_rules()`; see [limitations](#known-limitations--experimental-features) |
| 20 input formats + `Auto` detection | **Stable** | See [Supported Formats](#supported-formats); extensionless files content-sniff (F36, 2026-12-06) |
| DL query engine (Manchester syntax) | **Stable** | Union queries, DisjointUnion detection, JSON output with `instances`/`classes`/`satisfiable` |
| OWL 2 profiles EL / QL / RL + validators | **Stable** | `TableauAlgorithm::ProfileOptimised` now genuinely selects the EL/RL/QL profile reasoners with sound guards + DL fallback (EL **32.7×**, RL **56.2×** on n=300 classification); the QL engine answers conjunctive queries by rewriting into unions of told queries (`ql-profile`) and falls back to DL for non-QL ontologies or out-of-fragment queries; EL auto-detection also remains available. Opt-in `ProfileOptimised` selection is guarded, not profile-suite certified |
| SHACL Core + SHACL-SPARQL subset | **Stable (subset, library)** | Backed by the embedded Oxigraph store; `sh:entailment` unsupported, no W3C SHACL suite score claimed |
| RDF-star / RDF 1.2 support | **Stable** | Quoted triples, SPARQL-star, directional literals, reification interop |
| Caching & statistics | **Stable** | Snapshot, consistency and classification caches; real reasoning statistics incl. the hot-path counters `expansion_iterations` / `blocking_passes` / `blocking_skips` / `signature_recomputations` and `ReasoningStatistics::type_candidate_truncations`; resource caps (`--timeout`, `--max-memory-mb`) fail gracefully instead of OOM-killing |
| Prometheus metrics (`metrics`) | **Stable (opt-in, not default)** | Zero-dependency registry; `server` implies it and exposes an authenticated `GET /metrics`; batch runs write an atomic `--metrics-file` textfile. Overhead is a fixed per-process cost (≈1.5 % registry-only on the measured ~0.61 s run) |
| Runtime monitoring (`runtime-monitoring`) | **Experimental (opt-in)** | RTLOla-based monitor over five built-in rules or `--monitor-spec`; bounded event queue, Prometheus `oxidowl_monitor_*` counters and rate-limited warnings; fail-open (never changes a verdict) |
| Formal verification (Kani) | **Stable (harnesses) + dispatch-only CI** | 128 `#[kani::proof]` harnesses — **103 structural + 25 symbolic `kani::any`** across `proofs::{core,ontology,owl_axioms,owl_expressions,owl_properties,rdf,swrl,abstract_el,abstract_alc,blocking}`; **no Kani on PRs** (cold build cannot fit the 30-min tier): the **5-harness smoke** (`.github/kani/smoke.txt`) is **dispatch-only** (`timeout 180` each, job cap 30 min), curated **53** (`.github/kani/fast.txt`, existence-validated via `cargo kani list`) on demand, and `kani-full` runs on manual dispatch only (never scheduled) over all **128** in **5 cost-aware shards** (600 s deadline/harness, 4050 s in-step, 90 min job cap; whole-process-group kill + 12 GiB memory cap), pinned `kani-verifier 0.65.0`, fail-closed; claims are **bounded only** (the finite pre-check is a target, not yet Kani-verified) |
| Distributed reasoning | **Library-only / experimental stubs** | Discovery and fault tolerance are stubs; no CLI/server surface, no correctness guarantee |
| ML-enhanced queries (Candle) | **Library-only / experimental** | Heuristic optimizer; no CLI/server surface |
| REST / OWLlink / SPARQL HTTP servers | **Experimental** | `server` feature; `/explain`, `/entailment`, `POST /ontology` are stubs; server mode ignores CLI input files; SPARQL HTTP endpoint requires `sparql` and is form-encoded |
| OWLlink file processing | **Experimental (broken)** | Does not load the ontology / deserialize requests — not a working protocol |
| Incremental reasoning | **Limitation** | Correct but full recompute — not incremental |
| Explanations | **Library heuristic** | Black-box/hitting-set justifications are library-only; no minimality or proof certificate; REST explain is a stub; the `explanations` flag is a no-op |
| `--no-default-features` builds | **Supported** | Compiles clean and the CLI works; the documented minimal test subset is `cargo test --no-default-features --lib` (integration tests in `tests/` assume the default feature set, e.g. SHACL needs `sparql-store`) |

## Installation

For Docker see [DOCKER.md](DOCKER.md); for Podman see [PODMAN.md](PODMAN.md).

### Prerequisites

- **Rust 1.88 or newer** (MSRV; edition 2024)
- **C++17-capable compiler and CMake** — Oxigraph's `rocksdb` feature compiles RocksDB from source (used by the default `sparql-store` feature)

**MSRV note:** the default features — and therefore the library, the CLI, and the opt-in `server` and `sparql` features — are MSRV **1.88** (that is what the CI `msrv` job verifies: `cargo check --workspace` and `cargo check --workspace --features server,sparql`); only the `ml` feature / `--all-features` need a newer stable toolchain, because candle-core uses a NEON intrinsic stabilized after 1.88 (`stdarch_neon_f16`).

```bash
# Ubuntu / Debian
sudo apt-get update && sudo apt-get install -y build-essential cmake clang libclang-dev
# Fedora / RHEL / Rocky
sudo dnf install gcc-c++ cmake clang clang-devel
# macOS
xcode-select --install && brew install cmake
# Windows: install Visual Studio Build Tools ("Desktop development with C++")
# workload + CMake — https://visualstudio.microsoft.com/visual-cpp-build-tools/
```

### From Source

```bash
git clone https://github.com/sievericcardo/oxidowl.git
cd oxidowl
cargo build --release
```

### As a Library

```toml
[dependencies]
oxidowl = "4.0"

# Or with specific (opt-in) features:
oxidowl = { version = "4.0", features = ["server", "sparql", "ml"] }
```

### Cargo Feature Flags

| Feature | Default | Description |
|---|---|---|
| `parallel` | ✅ | Rayon-based multi-threaded reasoning |
| `cache` | ✅ | DashMap-backed concurrent caches (incl. IRI interning) |
| `high-performance` | ✅ | mimalloc high-performance allocator |
| `http-imports` | ✅ | HTTP ontology import fetching (reqwest) |
| `sparql-store` | ✅ | In-process Oxigraph SPARQL store (pulls in RocksDB/C++) |
| `server` | ❌ | REST / OWLlink / SPARQL HTTP servers (**experimental**) |
| `sparql` | ❌ | HTTP SPARQL server endpoint (requires `server`) |
| `ml` | ❌ | Candle-backed ML query heuristics (library-only; needs a newer stable toolchain than MSRV 1.88 — candle-core uses a post-1.88 NEON intrinsic) |
| `zip-imports` | ❌ | Zip-archive ontology import support |
| `debug` | ❌ | Compiles parser diagnostics into the crate: every format-detection/routing decision logs at `tracing` `DEBUG` (visible with the CLI's `-v` or `RUST_LOG=oxidowl::parsers=debug`); without the feature the probes compile out entirely |
| `metrics` | ❌ | Prometheus metrics core (zero-dependency in-house registry); implied by `server`, which exposes the authenticated `GET /metrics` endpoint. Enables `--metrics-file` for batch runs |
| `profiling` | ❌ | pprof flamegraph + dhat heap profiling |
| `runtime-monitoring` | ❌ | Opt-in runtime verification of reasoning events; implies `metrics`; built-in spec plus `--monitor-spec` override. See [Runtime monitoring](#runtime-monitoring-opt-in). |

> `explanations` is a **reserved, currently no-op** flag and is not listed above. `--no-default-features` is **supported**: the crate and the CLI compile with every default feature off, and CI runs `cargo check --no-default-features` + `cargo test --no-default-features --lib` (the lib suite is the documented minimal subset — integration tests assume the default feature set).

## Quick Start

### Command Line

```bash
oxidowl consistency -i ontologies-test/greenhouse.owx            # consistency (HermiT-style: -k also works)
oxidowl classification -i ontologies-test/greenhouse.owx -P -o hierarchy.json   # classification + pretty hierarchy
oxidowl query -i ontologies-test/greenhouse.owx -q "Pump" -n "http://www.smolang.org/greenhouseDT#"  # JSON: instances/classes/satisfiable
oxidowl realisation -i ontologies-test/greenhouse.owx -o realisation.json       # aliases: instantiation, realization
oxidowl check-entailment --premise premise.owx --conclusion conclusion.owx      # premise ⊨ conclusion, exit 0 iff entailed
oxidowl full-reasoning ontologies-test/greenhouse.owx            # load → consistency → classification → property hierarchies
oxidowl consistency -i ontology-with-imports.ofn                 # recursive owl:imports (file:// + HTTP) resolved at load
```

The `full-reasoning` suite and every load automatically forward-chain SWRL rules present in the ontology (see [Library Usage](#library-usage) for the explicit entry point).

Other subcommands: `load`, `satisfiability`, `subclasses`, `superclasses`, `equivalent-classes`, `unsatisfiable-classes`, `classify-object-properties`, `classify-data-properties`, `print-prefixes`, `dump-clauses`, `owl-link-file`, `sparql-file`. Top-level HermiT-style flags: `-l -c -O -D -k -P -d -s -S -e -U`, `--check-entailment`, `--print-prefixes`, `--dump-clauses`, plus `--enable-server` / `--server-port` / `--server-bind` and the OWLlink/SPARQL server flags.

### Resource Caps

| Flag | Config key | Semantics |
|---|---|---|
| `--timeout <SECONDS>` | `reasoning.timeout` | Abort reasoning after N seconds (default: no timeout) |
| `--max-memory-mb <MB>` | `reasoning.max_memory_mb` | Abort with `Memory limit exceeded: …` (exit 1) once process RSS exceeds MB; `0`/absent = unlimited; config default 4096 |

The memory cap is enforced in-process by an RSS guard inside the tableau expansion loop, the classification/saturation loops and the EL worklist, so a pathological ontology fails gracefully instead of being OOM-killed.

### Import & local-path posture

`owl:imports` resolution is governed by the `[import]` section (see `ImportConfig`):

```toml
[import]
allow_remote_imports = false   # default: http(s) imports are denied until opted into
local_root = "/srv/ontologies" # optional: confine local imports (service posture)
```

| Key | Default | Semantics |
|---|---|---|
| `allow_remote_imports` | `false` | **Default-deny for remote imports.** Set `true` to opt in; the full guard set still applies on every hop (scheme allowlist, hostname/IP blocklist, DNS pinning against rebinding, manual redirect revalidation, timeout, streaming response-size cap). |
| `local_root` | *(unset)* | **Local-path confinement.** **Unset = local-CLI trust**: any `file://`, absolute or relative path a document declares in `owl:imports` is read as-is — the historical behaviour, right for an operator-driven CLI. **Set it for service deployments**: every local path is canonicalized (resolving `..` components *and* symlinks) and must live *under* the canonicalized root, otherwise the import is rejected with a clear error **before** the file is opened; a root that cannot be canonicalized refuses local imports (fail-closed). |

The confinement applies to every local read performed by the import stack: `ImportManager` file resolution, the async `ImportResolver`, `OntologyLoader` (both the `owl:imports` closure and its explicit `load_file`/`load_gzip`/`load_xz` calls) and `FileDocumentSource`/`GzipDocumentSource` when a root is attached with `with_local_root`.

## Observability

OxidOWL can export reasoning and process metrics in Prometheus text format — request throughput, operation timings, errors by kind, tableau work, ontology size and memory/CPU. Metrics are opt-in: the `metrics` feature enables the registry (the `server` feature implies it, including an authenticated top-level `GET /metrics`); the default build does not. Batch runs with the feature enabled write an atomic textfile with `--metrics-file`, suitable for the `node_exporter` textfile collector.

Instrumentation is not free: a fixed per-process cost (registry install, and with runtime monitoring the monitor thread and spec parse) dominates short runs. On the measured fixtures, steady state on the ~0.61 s `ore_ont_10009.owl` run adds **≈1.5 %** for the metrics registry alone and **≈6.9 %** with the monitor as well; a ~25 ms run is startup-dominated (**+447 %** with the monitor, with the metrics-only delta at noise level — not a speedup). Relative overhead falls as runs get longer: there is no universal percentage. Figures and the reproduction harness: [docs/OBSERVABILITY.md](docs/OBSERVABILITY.md#overhead-and-overload-behaviour) and [`tests/monitoring/experiments/`](tests/monitoring/experiments/).

```bash
# Server: GET /metrics on 127.0.0.1:8080 (bearer token required when configured)
OXIDOWL_AUTH_TOKEN='a-long-random-token' \
  oxidowl --enable-server --server-bind 127.0.0.1 --server-port 8080 ontology.owl
curl -H "Authorization: Bearer a-long-random-token" http://127.0.0.1:8080/metrics

# Batch: write a textfile after a CLI run
oxidowl --metrics-file /var/lib/node_exporter/textfile_collector/oxidowl.prom \
  classification -i ontology.owl
```

Configuration lives in the `[observability]` section (`enabled`, `endpoint_enabled`, `textfile_path`). See [docs/OBSERVABILITY.md](docs/OBSERVABILITY.md) for the full metric contract, limits, PromQL examples, alerts, scrape and `node_exporter` setup, and a ready-to-import [Grafana dashboard](docs/grafana/oxidowl-dashboard.json). Non-loopback servers require `OXIDOWL_AUTH_TOKEN`; see [SECURITY.md](SECURITY.md).

## Runtime monitoring (opt-in)

**Status: opt-in.** With `--features runtime-monitoring`, OxidOWL watches
boundary operations, memory samples and consistency verdicts against a built-in
five-rule specification (slow operations, error bursts, high memory,
inconsistent results and missed successes). Violations appear as rate-limited
warnings and as `oxidowl_monitor_violations_total`; overflow of the bounded
event queue is counted by `oxidowl_monitor_events_dropped_total`. Enabling the
feature does not change any verdict.

```bash
cargo build --release --features runtime-monitoring

# Built-in rules; --no-runtime-monitoring turns the monitor off (wins in any flag order).
./target/release/oxidowl consistency -i ontology.owl
./target/release/oxidowl --no-runtime-monitoring consistency -i ontology.owl

# Operator spec (256 KiB, 2000 tokens, window bounds ≤10000; `include` forbidden).
./target/release/oxidowl --monitor-spec /etc/oxidowl/monitor.rtlola consistency -i ontology.owl
```

Configuration lives in `[observability.runtime_monitoring]` (`enabled`,
`spec_path`); the monitor is off without the feature. The full rule table,
spec-author limits, behaviour and limits are in
[docs/OBSERVABILITY.md](docs/OBSERVABILITY.md#runtime-monitoring).

**Limits:** a malformed or oversized spec fails open (the reasoning verdict is
still produced), but fail-open is not absolute: under a `panic = "abort"` release
profile an upstream spec-parser panic can still abort the process. The spec
limits are fixed, not configurable, and are tied to the bundled specification
engine — an engine upgrade requires re-running the adversarial probes. The
dropped-event counter has no numeric series until the first drop. Under a burst
that saturates the bounded event channel, events are dropped rather than
blocking a verdict; `oxidowl_monitor_events_dropped_total` is the signal. In a
synthetic flood a live consumer drains 1,000 events with no drops, then sees
92–94 % drops at 100,000 and above as the producer outruns it; detached-sink
drop figures are an upper bound, not an operational rate. See
[docs/OBSERVABILITY.md](docs/OBSERVABILITY.md#overload-behaviour).

## Library Usage

```rust
use oxidowl::{
    core::reasoner::statistics::ReasoningStatistics,
    ontology::{Class, ClassExpression, IRI, Ontology, OntologyFormat},
    Reasoner, ReasonerConfig, Result,
};

fn main() -> Result<()> {
    let mut reasoner = Reasoner::new(ReasonerConfig::default())?;
    // Auto-detects the format, resolves the recursive owl:imports closure,
    // and forward-chains any SWRL rules before the ontology is installed.
    reasoner.load_ontology_from_file("ontologies-test/greenhouse.owx", OntologyFormat::Auto)?;

    // Consistency (memoised per ontology version)
    println!("consistent: {}", reasoner.is_consistent()?);
    // Classification (polynomial EL path with automatic DL fallback)
    let classification = reasoner.classify()?;
    println!("{} classes classified", classification.hierarchy.len());

    // Instance queries (single-tableau strategy + snapshot cache)
    let pump = ClassExpression::Class(Class::new(IRI::new(
        "http://www.smolang.org/greenhouseDT#Pump",
    )));
    for individual in reasoner.get_instances(&pump, false)? {
        println!("instance: {individual:?}");
    }

    // SWRL: rules are materialized at load time; call explicitly after add_axiom()
    let derived = reasoner.materialize_swrl_rules()?;
    println!("SWRL materialization added {derived} axiom(s)");

    // Entailment: premise ⊨ conclusion, checked axiom by axiom
    let conclusion = Ontology::from_file("conclusion.owx", None)?;
    let premise_ref = reasoner.get_ontology().cloned().expect("ontology loaded");
    let mut stats = ReasoningStatistics::new();
    for axiom in conclusion.axioms() {
        let entailed = reasoner.check_entailment(axiom, &premise_ref, &mut stats)?;
        println!("{axiom:?} entailed: {entailed}");
    }
    Ok(())
}
```

Runnable examples: [examples/library_usage.rs](examples/library_usage.rs), [examples/dl_query_example.rs](examples/dl_query_example.rs), [examples/server_example.rs](examples/server_example.rs), [examples/sparql_update_example.rs](examples/sparql_update_example.rs). More in [docs/EXAMPLES.md](docs/EXAMPLES.md).

## Algorithm Selection: Traditional vs Hypertableau

`config.reasoning.tableau_algorithm` accepts `Traditional`, `Hypertableau` and
`ProfileOptimised`. **It is no longer fully inert**: the
`OXIDOWL_HYPER` environment variable still selects the hyper/traditional
engine (owner ruling 2026-12-01, correctness-first; `ISSUE.md` F30), while
`ProfileOptimised` now genuinely selects the EL/RL/QL profile reasoners with
sound guards + DL fallback (the QL engine serves ontologies inside OWL 2 QL and
conjunctive queries inside its query fragment; everything else falls back with a
logged reason).
`Traditional` and `Hypertableau` remain inert for engine choice.
Hyper/traditional selection:

| `OXIDOWL_HYPER` | Engine |
|---|---|
| unset, empty, `0`, `false`, any other value | **traditional (the default)** |
| `1` or `true` (case-insensitive) | clause-driven hypertableau (E19) |

The rule exists for correctness: **current (2026-12-07) both engines score
266/266 (100 %) PASS** on the W3C OWL 2 DL corpus — **zero engine divergence**
(532/532 rows) — via the sound finite-model pre-check (`src/core/finite/`), and
the product default stays traditional per the owner ruling (`ISSUE.md` F30);
hyper is opt-in at parity with fast-decline fallback (µs-scale declines). The
factory builds the selected engine for consistency checking and for the
classification subsumption oracle; `create_for_consistency_hyper` still selects
hyper explicitly, and the legacy `TableauAlgorithm::Hypertableau` adapter
delegates to the traditional engine with a one-time warning (it never opts in).
When hyper is opted into, a hyper **fragment decline** (anything the engine does
not decide) is logged and **falls back to the traditional engine**, so the
engine never answers a construct it cannot decide and a decline is never a lost
answer; without the opt-in the traditional engine runs byte-for-byte as before.

**Declared fragment (as-built, 2026-12-07).** The contract is the **74-row
fragment table** in `src/core/tableau/hyper/mod.rs`, machine-checked by
`tests/hypertableau_fragment_table_tests.rs` (every row asserts the
direct-engine verdict, the product-runner verdict, the traditional fallback and
the written expectation), guarded in two layers — the axiom-level pre-scan
(`hyper/fragment.rs`, product runner + oracle probes) and the label/clause guard
(`hyper/support.rs`, direct engine and every derived label):

- **Decided:** M1 (existential-head clauses, Horn hyperresolution, ABox
  seeding) and M2a (disjunctive backtracking, real union-label splitting,
  default-deny guard); the **M2b/M2c families** — equality-disjunction heads,
  full ABox (incl. negative facts) and RBox clause atoms, cardinalities beyond
  E22's bounded increment (n ≥ 2, inverse, complex/nominal fillers, negated,
  body-position, simple-datatype data; `≥n`/`≤0`/`≤1`/`=1` with atomic
  non-inverse/non-chain roles since 2026-11-28), seeded single-nominal merges,
  `HasKey`; witness chains and complex-/named-operand unions in both engines
  (E20/E23 closed via E26 expression-keyed forward chaining, backed by the
  non-Root bottom-clash widening in `executor.rs`); and — 2026-12-07 —
  `∀owl:topObjectProperty.C` over all nodes, told
  `owl:bottomObjectProperty`/`owl:bottomDataProperty` clashes, and the latent
  `merge_nodes_trail` undo-journal pairing bug (W3C
  `New-Feature-{Top,Bottom}ObjectProperty-001` pass on both engines).
- **Declined with a named reason (→ traditional fallback):** chain-in-cardinality
  (outside OWL 2 DL), complex data ranges, above-cap bounds
  (`MAX_CARDINALITY_BOUND` = 10 000), `HasValue`/`HasSelf`,
  data existentials/universals, negated composites, double negations,
  top/bottom role labels, SWRL, opaque `ComplexExpr_*` labels (E27 guard),
  witness unions on an anonymous node, and multi-nominals **on the product
  path** — the direct engine decides them, but accepting the pre-scan
  relaxation made W3C `WebOnt-description-logic-501/502` time out at 10 s each,
  so the boundary is documented as `EngineDecides`.

**Tracked rows:** E20–E23, E26–E33 are `closed`; E24 is `implemented`
(undo/trailing log — `BranchSnapshot` survives only as a debug-build
per-backtrack equality oracle; deletion is a post-M4 change); **E25 stays
`partial`** — phases 1–3 (binary-style compile, per-fact `u32` provenance,
`backtrack_to(culprit)` conflict dispatch, commit `56af166` of 2026-11-30) are
in HEAD and only **phase 4 (failure caching)** is open; fresh recheck shared
N=50 **15.6 ms** / distinct N=50 **17.5 ms** (was 30.9/193.2 ms) with dual-run
comparisons **0 at every N**. **M3 phases 2/4 are delivered with query parity**
(`get_instances`/`get_types`/`is_instance_of`/property values identical under
both engines, one-tableau invariant; phases 1–5 wired, phase 6 perf-envelope
recording open) and M4 is delivered (differential corpus + perf gate + factory
documentation + `hypergraph` deprecation). No full-parity claim is made. The
old `src/core/hypergraph/` prototype is deprecated.

```rust
use oxidowl::config::{ReasonerConfig, TableauAlgorithm};

let mut config = ReasonerConfig::default();
// Hyper selection is env-only: `OXIDOWL_HYPER=1` (or `true`) opts into the
// hypertableau; unset / `0` / `false` (the default) selects the traditional
// engine. `tableau_algorithm` is inert for the hyper/traditional choice —
// except `ProfileOptimised`, which selects the EL/RL/QL profile reasoners
// (sound guards + DL fallback; the QL engine answers conjunctive queries).
config.reasoning.tableau_algorithm = TableauAlgorithm::ProfileOptimised; // selects EL/RL/QL with guards + fallback
// config.reasoning.tableau_algorithm = TableauAlgorithm::Hypertableau; // inert: delegates to traditional with a one-time warning
```

The hyper/traditional engine is selected by the `OXIDOWL_HYPER` predicate
(`1`/`true`, case-insensitive → hyper; everything else — including unset —
→ traditional), not by `tableau_algorithm`: the legacy
`TableauAlgorithm::Hypertableau` adapter still delegates to the traditional
engine with a one-time warning. The exception is
`TableauAlgorithm::ProfileOptimised`, which selects the EL/RL/QL profile
reasoners (sound guards + DL fallback; the QL engine declines non-QL
ontologies and out-of-fragment queries per query). See
`wiki backend/oxidowl-hypertableau-design` §14.7.

Historical benchmark figures comparing the two engines predate this delegation
and no longer describe distinguishable code paths — measure on your hardware.

## Performance

Wall-clock measurements from the 2026-11-15 realtime wave **on the development machine** — measure on your hardware:

| Benchmark | Before | After |
|---|---|---|
| Greenhouse SMOL command | Timeout at 300 s / 900 s | **9.33 s** (4× Healthy, 0 ERROR, 3 moist + 1 thirsty, 8 "Plant is Healthy") |
| `tosemServices` | Hang | **2.85 s** (17 ISSA + 3 SELECT, 4 states exact) |
| `oxidowl get_instances` probe | — | First query **14.6 ms**; cached **0.2–1.8 ms** |

**2.1.1 re-measurement (2026-11-26)** — same commands against the consumer `semantic-objects` build with local oxidowl **2.1.1** (historical 2.1.0 figures above unchanged):

| Benchmark | 2.1.1 wall | vs. 2.1.0 | Output check |
|---|---|---|---|
| Greenhouse SMOL command (exact 11 `-i` command) | **9.68 s** (exit 0, 2017 lines) | +3.7 % (9.33 s → within run noise) | 4 plants, 4 pumps, 4 Healthy / 0 ERROR, 3 moist + 1 thirsty, 8 "Plant is Healthy", 0 panics, **0 "Inconsistent ontology"** |
| `tosemServices` (`commands.txt` line 3, `-j rdfs` + Rust binary) | **2.62 s** (exit 0) | −8 % (2.85 s → within run noise) | 17 `execute ISSA` + 3 SELECT, 4 service states, 0 errors, **0 "Inconsistent ontology"** |

Both fixtures are **consistent**, so the 2.1.1 query-time consistency gate never fires on them (the `Inconsistent ontology` error is covered by oxidowl's own regression/CLI tests).

Techniques used: single-tableau `get_instances` + snapshot cache; blocking signature cache / label-version skip / root+nominal blocker exclusion; FNV-1a hashing + two-pointer subset checks; changed-node clause checks; functional-merge gating; fast clause LRU; fixed-pattern datatype regex cache; lazy consumer reasoner init.

**Cross-platform performance parity (2026-12-04)**: the performance model is
identical on **macOS, Linux and Windows** — one algorithmic path per operation
and memory sampling through *direct* OS APIs only (libproc `proc_pid_rusage`
and `host_statistics64` on macOS behind a target-gated `libc`, `/proc` reads on
Linux, `GetProcessMemoryInfo`/`GlobalMemoryStatusEx` on Windows); the
platform-specific `ps -o rss=`, `vm_stat` and query-probe `sysctl` subprocess
forks were removed after profiling measured them at **5–6.5 % of every
reasoning run** on macOS — the query-cost
probes now use `getloadavg(3)`/`num_cpus` and the shared
`/proc`/`host_statistics64`/`GlobalMemoryStatusEx` sampler. A CI **`perf-smoke`** job matrix
(ubuntu / macos-15 / windows-latest, release, single-threaded) runs deterministic
workloads — `ore_ont_10009` consistency, `ore_ont_10004` classification and
consistency — under generous ceilings **with the correctness verdict asserted**,
so a ceiling breach or a wrong answer fails the job on that OS
(`tests/platform_perf_smoke_tests.rs`). Absolute wall times differ by hardware;
what is enforced is the complexity path, the absence of subprocess overhead,
and correctness — the enforced ceilings live in `tests/platform_perf_smoke_tests.rs`.

## Supported Formats

**20 concrete formats + `Auto`** (extension table + content sniffing through the shared parser):

| Family | Formats |
|---|---|
| OWL syntaxes | Functional Syntax (`.ofn`/`.owx`), OWL/XML (`.owl`), Manchester (`.omn`), DL (`.dl`), KRSS (`.krss`), KRSS2, OBO (`.obo`), LaTeX (write-only) |
| RDF 1.1 / 1.2 | RDF/XML (`.rdf`), Turtle (`.ttl`), N-Triples (`.nt`), N-Quads (`.nq`), N3 (`.n3`), TriG, TriX, JSON-LD (`.jsonld`), RDF/JSON, RDFa/HTML (`.html`), Binary RDF (`.brdf`), HDT (`.hdt`) |
| Detection | `Auto` (default): B5 formats are library-loadable and auto-detected; explicit `-f` on the CLI exposes the core formats (OWL/XML, Functional, RDF/XML, Turtle, N-Triples, Manchester, Auto) |

## Testing

- **Tests (v4.0.1 QA, 2026-12-09): full workspace `cargo test --no-fail-fast` EXIT 0 — 3 370 passed / 0 failed / 14 ignored**, W3C `--engine both` **532/532 PASS**; `--no-default-features` lib suite **856/0/0**. The **3.0.0 audit baseline** remains the last target-by-target count: 128 targets (125 `tests/*.rs` + lib + main + `performance_tests`) — raw 3033 passed / 0 failed / 13 ignored, unique 2977 across 187 `test result:` lines (self-spawn children counted once more than targets); doctests 8 / 0 / 7; includes the finite pre-check (`core::finite` lib 22 + `tests/finite_precheck_tests` 12). Evidence: `target/qa/workspace-ci-final.log` (2026-12-06 CI audit; earlier snapshots are historical) and the 2026-12-09 F51 QA record.
- **Harnesses are local-only**: `scripts/oracle/` + `scripts/w3c/` (differential + W3C conformance loops) are git-ignored and not shipped (owner decision); `tests/fixtures/` remains tracked.
- **Lint/format:** `cargo clippy --allow-dirty --fix -- -Wclippy::pedantic -Wclippy::correctness` applied (**32 files / ~113 fixes**) plus a manual close-out — pedantic+correctness warnings **22 → 0** (debug + release); `cargo fmt --all -- --check` clean; CI-exact `cargo clippy --lib --bins -- -D warnings` exits 0; **no blanket allows added**.
- **MSRV after the sweep:** `clippy.toml` now carries **`msrv = "1.88"`** (clippy's standard MSRV mechanism — not an `#[allow]`); **MSRV 1.88 `cargo check --workspace`** and **`cargo check --workspace --features server,sparql`** pass after the clippy sweep, whose only 1.88-incompatible suggestion (`Duration::from_secs(1800)` → `Duration::from_mins(30)`) was reverted to `from_secs`. All **four clippy gates are 0 warnings**: debug/release × CI-exact `-D warnings` and pedantic+correctness.

Key suites: W3C OWL 2 conformance (`owl2_conformance_suite`, `owl2_conformance_extended_tests`), SWRL (`swrl_reasoning_tests`, `swrl_extended_tests`), imports (`imports_closure_tests`, `import_resolution_tests`), entailment (`check_entailment_tests`), instance queries (`instance_query_phase_a_tests`), plus RDF-star, SHACL, profile and format suites (JSON-LD, N3, RDFa, HDT, Binary RDF); and the finite pre-check (`finite_precheck_tests` 12/0, `core::finite` lib 22/0) behind the official W3C corpus **266/266 (100 %) PASS on both engines**.

```bash
cargo test --workspace --no-fail-fast   # full suite (what CI runs)
cargo fmt --all -- --check              # formatting gate
cargo clippy --lib --bins -- -D warnings  # lint gate (debug)
cargo clippy --release --lib -- -D warnings  # release-profile lint gate (added 2026-11-28)
cargo doc --no-deps                     # docs build
cargo check --all-features              # feature-matrix builds (CI also checks server,sparql / metrics / runtime-monitoring / ml / profiling)
cargo bench                             # criterion benchmarks
```

Kani formal verification (128 `#[kani::proof]` harnesses — 103 structural + 25
symbolic `kani::any` — **dispatch-only CI, no PR coverage, no schedule**, see
`src/proofs/README.md` for the exact bounds and what is *not* proved):

```bash
cargo kani list                                          # all harnesses (compile check)
cargo kani --harness proofs::core::dep_set_new_is_empty  # one harness
```

- **Smoke — `kani-fast` (dispatch-only; Kani does not run on PRs)**: pinned
  `kani-verifier 0.65.0`, executes the **5** harnesses in
  `.github/kani/smoke.txt` with a 180 s deadline each, job cap 30 min; also
  compile-checks all 128 via `cargo kani list` and fail-closes if any
  `smoke.txt` or `fast.txt` (**53** curated) entry vanished.
- **Full — `kani-full`** (manual dispatch only — one-shot, never scheduled):
  re-discovers every harness via `cargo kani list` (snapshot in
  `.github/kani/full.txt`, **128**) and runs them in **5 cost-aware shards**
  (documented upper-bound weights, greedy least-loaded; worst shard 1707 s =
  42.1 % of the 4050 s in-step budget at 1×, 84.3 % at 2×), each with a 600 s
  deadline and a 90 min job cap. On expiry the whole process group is
  terminated (no orphan `cargo-kani`/`kani-compiler`/`cbmc` can starve the
  runner) and each harness has a 12 GiB virtual-memory cap; both tiers are
  fail-closed.
- Both tiers are fail-closed: any counterexample, timeout or incomplete run
  fails the job. Do not run the full suite locally before a PR — the manual
  full-dispatch job owns it.

## CI/CD

**CI** (`.github/workflows/ci.yml`) — policy: **≤ 30 minutes wall-clock on PRs** (CI audit 2026-12-06: CI-ready with two documented risks):

- **PR tier — 4 jobs:** `quality-and-test` has a **30-minute soft budget** with hard `timeout-minutes: 45` (1800 s soft + 900 s margin; `msrv`, `supply-chain`, `windows-check` remain hard 30 min):
  - `quality-and-test` (one build): `cargo fmt --check`, `cargo clippy --locked` (lib+bins **debug + release**, `--tests -W clippy::correctness`) — **all four clippy gates are 0 warnings**; `clippy.toml` carries `msrv = "1.88"` so MSRV-incompatible suggestions are gated (the sweep's only one, `Duration::from_mins`, was reverted to `from_secs`); `cargo test --locked --workspace --no-fail-fast`; `cargo doc --locked --no-deps`. A **30-minute soft budget** (1800 s from `date +%s`, each command under the *remaining* time) now guards this job: each step has an inline clamp/classify block (`remaining = min(max(start+1800-now,1),1800)`, `timeout --signal=TERM --kill-after=30s --`), no helper/sentinel/skip, and advisory is a rendered literal so `$GITHUB_ENV` cannot forge it. On `workflow_dispatch` only exit 124 is an incomplete-but-not-failed green stop; on `push`/`pull_request` it stays red; 137/143 and all other nonzeros are named real failures everywhere. A forged start is clamped to 1–1800 s, so it can lengthen a late step but can never skip a gate, hide a failure, or flip the advisory decision (a rendered literal); a green advisory manual run can be truncated at the 30-minute soft budget, with the warning annotations and job summary as the authoritative record. Hard cap is 45 min = 1800 s soft + 900 s margin.
  - `msrv`: Rust 1.88 `cargo check --workspace` + `--features server,sparql` + `--features profiling`
  - `supply-chain`: cargo-deny (advisories/bans/licenses/sources)
  - `windows-check`: `cargo check` (best-effort, non-blocking)
- **Full depth (manual `workflow_dispatch` only — one-shot, never scheduled):** macOS full tests, feature matrix (`server,sparql` / `ml` / `profiling` / `all-features`, also under the 30-minute soft budget → advisory green stop at 30 min, hard cap 45 min), `perf-smoke` (ubuntu/macos/windows release matrix), `kani-full`.
- **Residual risk:** a *cold* Ubuntu `quality-and-test` builds RocksDB from source and may exceed 30 min on the first CI run (rust-cache warms later runs to ≈ 12–18 min) — accepted (2026-12-06 CI audit).

**Kani** (`.github/workflows/kani.yml`, separate workflow, read-only `GITHUB_TOKEN`): **no Kani on PRs** — the cold verification build cannot fit the 30-minute tier. The **5-harness smoke** (`.github/kani/smoke.txt`) is **dispatch-only** (180 s deadline each, job cap 30 min); curated **53** (`.github/kani/fast.txt`, existence-validated via `cargo kani list`) on demand; `kani-full` runs on manual dispatch only (never scheduled) over all **128** in **5 cost-aware deterministic shards** (600 s deadline per harness, 4050 s in-step budget, 90 min job cap, whole-process-group termination + 12 GiB virtual-memory cap). Installs the pinned `kani-verifier 0.65.0` (`cargo install --locked … --version` + `cargo kani setup`), caches `~/.kani` + `~/.cargo/{registry,git}` — deliberately **not** `target/kani` (11 GB measured vs the 10 GB repo cache quota), SHA-pinned actions per F14, fail-closed.

**Release** (`.github/workflows/release.yml`): pushing a `v*` tag publishes a GitHub Release with binaries for **Linux x86_64, macOS x86_64/aarch64, Windows x86_64** (built with `--features server,sparql`), packaged with SHA-256 checksums. The release workflow also builds the Docker image to validate the Dockerfile but never pushes it; publishing to `ghcr.io/sievericcardo/oxidowl` is a manual owner action.

## Known Limitations / Experimental Features

Known limitations and experimental features. Fixed items live in
[What's New in 4.0.1](#whats-new-in-401),
[What's New in 3.0.0](#whats-new-in-300) and [Performance](#performance);
by-design behaviour lives in [Design notes](#design-notes).

- **Incremental reasoning is not incremental**: changes trigger a full recompute. Correct, but not differential.
- **OWLlink (file + HTTP) is experimental/broken**: the ontology is not loaded and requests are not deserialized — do not rely on it as a protocol.
- **REST server is experimental/partial**: `/explain`, `/entailment` and `POST /ontology` are stubs; server mode currently ignores CLI input files; the SPARQL HTTP endpoint requires the `sparql` feature and is form-encoded.
- **Distributed reasoning and ML are library-only/experimental**: discovery stubs, ML heuristics, no CLI/server surface. The `explanations` flag is a **reserved no-op** (explanations compile unconditionally; REST explain is a stub).
- **Kani is bounded, in dispatch-only CI**: **128 `#[kani::proof]` harnesses — 103 structural + 25 symbolic `kani::any` (`proofs::{abstract_el,abstract_alc,blocking}`)** — run in `.github/workflows/kani.yml`: **no Kani on PRs** — the 5-harness smoke (`.github/kani/smoke.txt`) is **dispatch-only**, curated **53** on demand, and `kani-full` (all **128**, 5 shards) runs on manual dispatch only (never scheduled), pinned `kani-verifier 0.65.0`; every claim stays **bounded** (safety, panic-freedom, structural/rule laws within unwind bounds): no all-n results, no DL semantics, no per-answer certificates; the finite pre-check (`src/core/finite/`) is a bounded-proof **target, not yet Kani-verified**.
- **SWRL materializer (what remains)**: negative **head** atoms are impossible without a new `SWRLAtom` variant (decided and documented); complex class predicates stay exact-structural only (need tableau entailment/witnesses); anonymous individuals are excluded (named-only, HermiT-compatible, pinned by tests).
- **Realisation/query**: a *complex* derived type (complex domain/range class, cardinality/universal-headed GCI) is answered by `is_instance_of`/`get_instances` (full tableau check) but is **not enumerated** by `get_types`/`realize`, which list named candidate types plus asserted expressions. The candidate set is bounded by `performance.max_type_candidates` (default **1024**, `0` = unlimited) and truncates with `warn!` + `ReasoningStatistics::type_candidate_truncations` — never silently.
- **Hypertableau (E19) — remaining declines** (each named, µs-scale, falling back to the traditional engine; the engine itself is opt-in via `OXIDOWL_HYPER=1`): chain-in-cardinality (outside OWL 2 DL), complex data ranges, above-cap bounds (`MAX_CARDINALITY_BOUND` = 10 000), `HasValue`/`HasSelf`, data existentials/universals, negated composites, double negations, top/bottom role **labels**, SWRL, and multi-nominals **on the product path** (the direct engine decides them — accepting them made W3C `WebOnt-description-logic-501/502` time out at 10 s each, so the boundary is documented `EngineDecides`). **E25 phase 4** (failure caching) is the one open E25 phase. Residual gaps: `SubObjectPropertyOf(R owl:bottomObjectProperty)`-derived edges, and pure-TBox `∀top.C` with no ABox (no non-`Root` node to constrain).
- **RDF-star `rdf:reifies` (RDF 1.2)**: JSON-LD cannot express **nested** triple terms — serialization **errors loudly** instead of dropping them; N-Triples control-character escapes remain pre-existing (values with control characters/quotes round-trip via Turtle, not N-Triples).
- **Unknown datatypes**: the core reasoner and CLI are **strict** by default — an unrecognised datatype IRI or facet is a hard error (CLI exits non-zero with no verdict), matching HermiT's default `Configuration`. The OWLAPI `OWLReasonerFactory` path instead **ignores** unknown datatypes: membership is treated as arbitrary (no verdict is invented) and one warning is emitted per IRI, matching HermiT's factory. `reasoning.ignore_unsupported_datatypes` selects the ignore mode; the opt-in hypertableau engine still declines and falls back to the strict engine.
- **Functional Syntax inverse properties**: `ObjectInverseOf` now parses in every object-property-expression position (for example `FunctionalObjectProperty(ObjectInverseOf(:p))`); an inverse expression in `Declaration(ObjectProperty(...))` remains invalid, as required by OWL 2.
- **Different-individuals queries**: `getDifferentIndividuals` is **complete by default**; `performance.max_disjoint_individual_pair_checks` (default `0` = unlimited) is an optional safety bound — reaching it warns and increments a truncation counter instead of silently truncating the answer.
- **Unsatisfiable-class queries**: `getUnsatisfiableClasses` is **complete by default**; `performance.max_unsat_api_checks` (default `0` = unlimited) is an optional safety bound — reaching it warns, increments a truncation counter and returns a signalled subset instead of silently truncating the answer. This knob is separate from the classification budgets below, which still govern the published hierarchy only.
- **Inconsistent ontologies**: reasoning queries throw by default with `Inconsistent ontology: this query cannot be answered` (HermiT parity) — every OWL API query method, core `classify`/`realize` and conjunctive queries. Only `is_consistent` answers `false`, and explanations still work. `reasoning.throw_inconsistent_ontology_exception` (default **true**) set to `false` restores vacuous/ex-falso answers. CLI/core entailment checking (`-E`) is a deliberate, corpus-grounded exception that stays ex-falso to match the W3C case `WebOnt-I5.8-010` on both engines; the OWL API `isEntailed` methods throw.
- **Complex-expression hierarchy queries**: `getSubClasses`/`getSuperClasses` accept a complex class expression by probing the named signature on demand. `performance.max_hierarchy_probe_candidates` (default `0` = unlimited) is an optional latency bound for very large ontologies; reaching it warns and returns a lower bound, never an unsound answer. Simple named expressions come from the cached hierarchy and do not consume this budget.

The reasoning core is a traditional tableau for SROIQV(D): 266/266 W3C OWL 2 DL cases per engine (532/532 across both) and 102 agreements / 0 divergences in a differential run against HermiT.

- **Profiles (opt-in `ProfileOptimised`):** based on the W3C OWL 2 Profiles; conformance plus default-deny coverage guards and a canonical one-element-model consistency proof. **Verified with reservations** (2026-12-09 independent 19-fixture differential: 0 profile bugs, 0 unsound entailments, 19/19 consistency agreement with HermiT; profile publication is correct). Five valid entailments over complex-superclass / role-inclusion shapes are missing from the **general** engine's published hierarchy (confirmed by `check_entailment` and HermiT) and are tracked separately. Not HermiT-complete and no W3C profile-suite score; RL may publish a larger hierarchy on some inputs (documented).
- **Hypertableau (`OXIDOWL_HYPER=1`):** declared 74-row fragment (machine-checked); declines and falls back to the traditional engine; W3C 532/532 on both engines, but not a complete SROIQV(D) decision procedure.
- **Finite pre-check:** proof-only necessary constraints; defers to the tableau otherwise — not a general decision procedure.
- **SWRL:** DL-safe subset over named individuals, installed at load; complex class atoms, negative heads and anonymous individuals are excluded; not full SWRL. **Verified with reservations** (2026-12-09): HermiT confirms 7/7 rule-bearing entailments, brute-force grounding is exact on 3 tiny ABoxes, and unsafe rules and anonymous individuals derive nothing. The "rule heads entailed by the rule-free ontology" check was rejected as mis-specified — a rule head follows from the ontology with its rules.
- **Explanation / OWLlink:** black-box/hitting-set library justifications and heuristic entailment explanations, REST `/explain` a stub, no minimality claim; OWLlink is a demo (CLI server commented out, HTTP route experimental, substring-based file parser).
- **REST / SPARQL / SHACL / metrics / monitoring:** SPARQL via Oxigraph; SHACL Core + SPARQL subset with `sh:entailment` unsupported; several REST endpoints are stubs; metrics and monitoring are observational only (the monitor fails open, but not absolutely under `panic = "abort"`).
- **Modules / atomic decomposition:** syntactic locality and approximations; no entailment-preservation guarantee; not wired into reasoning.
- **Incremental / formats:** updates use full recompute; format stability means loading/serialization, and the RDF-to-OWL mapping is lossy for some constructs ([compatibility notes](docs/RDF_COMPATIBILITY.md)).
- **ML / distributed / structural helpers:** performance heuristics, stubs and non-logical utilities; library-only, smoke-tested, not a validated capability.

**Verification contract:** changes to any extra must keep W3C 532/532 with zero verdict deltas, the HermiT differential with zero unexplained divergences, and the SMOL baseline (3 SELECT / 17 ISSA / 4 states). An extra that can change a verdict needs differential fixtures and negative controls before it may be called verified; the profile engines and SWRL now have that evidence on the tested fixtures and are **verified with reservations**, not whole-corpus certified.

## Design notes

By-design behaviour and contractual guarantees — not defects:

- **Query gate contract (HermiT parity)**: with `reasoning.throw_inconsistent_ontology_exception = true` (the default), asking a reasoning query of an inconsistent ontology fails with `Inconsistent ontology: this query cannot be answered` — the OWL API read methods, core `classify`/`realize` and conjunctive queries, surfaced by CLI `query`, OWLlink, REST and `ReasoningService`. `is_consistent` still answers `false`; explanations and internal unchecked helpers keep answering. Setting the toggle to `false` restores the previous vacuous/ex-falso answers on **all** gated queries (including the three that were gated before the toggle existed). The one deliberate, corpus-grounded exception is entailment checking: the CLI/core `-E` path stays ex-falso because gating it broke the W3C `WebOnt-I5.8-010` entailment case on both engines, while the OWL API `isEntailed` methods throw.
- **Numeric literal equality**: same-datatype numerics compare through `f64` (integers > 2^53 with distinct lexical forms can compare value-equal — spec-appropriate), date/time literals stay lexical, and `"NaN"^^xsd:double` is unequal to itself (XSD-correct).
- **SMOL consumer `-j rdfs` / `-j owl`**: these are RDFS/OWL-RL **materialization** subsets, not full DL consistency checkers; the REPL `consistency` command and `owl_query` use `BridgedReasoner`/OxidOWL, which detects this class of inconsistency, and `rdf_mapping` maps `owl:FunctionalProperty`/`InverseFunctionalProperty`/`FunctionalDataProperty` correctly.
- **Budgeted unsat sweep (incomplete, never wrong)**: the F-32 sweep that publishes `C ⊑ owl:Nothing` runs one satisfiability probe per named class under `performance.unsat_sweep_probe_deadline_ms` (default **5 000 ms**) and `performance.unsat_sweep_total_deadline_ms` (default **60 000 ms**); the real-tableau caps are `performance.max_real_tableau_checks` (default **512**) and `performance.max_real_tableau_time_ms` (default **250**, `0` = unlimited), and a probe's effective deadline is `min(unsat_sweep_probe_deadline_ms, remaining max_real_tableau_time_ms)`. A probe that outruns its budget is aborted as `Unknown` and the class **stays unflagged** — a `⊑ owl:Nothing` edge only ever comes from a proof; raise a budget (or set it to `0`) for completeness. `ClassificationCounters::bottom_sweep_probe_deadline_hits` / `bottom_sweep_truncated` report aborts and truncation. These budgets apply to the **classification sweep only**: the explicit `getUnsatisfiableClasses` API is complete by default with its own optional `performance.max_unsat_api_checks` bound (see [Known Limitations](#known-limitations--experimental-features)).
- **OWL 2 QL scope**: `TableauAlgorithm::ProfileOptimised` selects EL, RL and the **QL** reasoner (`ql-profile`) with sound guards + DL fallback. The QL engine answers positive conjunctive queries over class/property assertions by rewriting into unions of told queries (subclass/intersection/equivalence conditions, property hierarchies incl. inverses, object/data domains and ranges); it declines — with a logged reason, never a wrong answer — complex class atoms, equality atoms, `owl:sameAs` ontologies, `DisjointObjectProperties` ontologies, and any query/ontology outside that fragment, which the full tableau then serves. The legacy DL query APIs (`get_instances`, `get_types`, SPARQL, `OWLlink`) keep the general engine.

## Contributing

We welcome contributions! Please see [CONTRIBUTING.md](CONTRIBUTING.md): fork the repository, create a feature branch, add tests, run `cargo test --workspace`, `cargo fmt --all -- --check`, `cargo clippy --lib --bins -- -D warnings` and `cargo clippy --release --lib -- -D warnings`, then open a pull request.

## Roadmap

**Implemented in 4.0.1** — see [What's New in 4.0.1](#whats-new-in-401).

**Implemented in 3.0.0**

- [x] Official W3C OWL 2 DL conformance corpus + HermiT/Konclude differential oracle — **266/266 (100 %) PASS, both engines, zero divergence** (sound finite-model pre-check `src/core/finite/` decides the 3 former residuals; HermiT/Konclude may be wrong/time out on those — we match the W3C expected verdicts)
- [x] Traditional default (correctness-first) with `OXIDOWL_HYPER=1` opt-in at full W3C parity (266/266 per engine) + fast-decline fallback; `ProfileOptimised` selects EL/RL with sound guards (EL 32.7×, RL 56.2×); `tableau_algorithm` not fully inert
- [x] GitHub issues **#37–#40 fixed** (fixtures + tests) and cyclic blocking **solved** (F37: successor-correspondence, `tableau_blocking_tests` 12/0/0); clippy pedantic/correctness sweep (32 files / ~113 fixes → 0 warnings) with a fmt-clean tree
- [x] Security hardening to PASS WITH HARDENING NOTES — release-ready, zero Medium+, **no open findings** (SSRF default-deny + DNS pinning, server auth/CORS/limits, `cargo deny` CI gate, `SECURITY.md`; 2026-12-07: F-1 nesting cap, F-2 version-coupling tripwire + entity-expansion guard, F-3 unlimited-budget fix, N-1…N-4)
- [x] Datatype / parser / query completeness waves (exact numerics + temporal + `rdf:langString`, syntax fidelity UNSUPPORTED 88 → 0, unsatisfiable classes → `owl:Nothing`, tri-state `is_instance_of`, real horned-owl adapter)

**Implemented in 2.1.1**

- [x] Consistency drift fix: Hypertableau delegation to the traditional engine, functional / inverse-functional / data-functional + `EquivalentDataProperties` ABox consistency, query-time inconsistency gate, functional-syntax comma delimiter, numeric literal value equality (2205 tests / 98 targets)
- [x] Realtime performance wave (single-tableau instance queries, snapshot caches, blocking/hash optimizations)
- [x] CI/CD: GitHub Actions CI + tagged releases with binaries and SHA-256 checksums (Docker image built but not pushed)
- [x] 20-format support with shared `Auto` detection (incl. JSON-LD, RDFa, HDT, Binary RDF, N3)

**Planned**

- [ ] True incremental reasoning (differential recompute instead of full recompute)
- [ ] Complete the experimental servers (REST/OWLlink/SPARQL) and OWLlink file handling
- [x] Wire Kani verification into CI — **dispatch-only policy shipped** (2026-12-05/06, hardened 2026-12-12; schedule removed): `kani-fast` **dispatch-only smoke** (5 harnesses in `.github/kani/smoke.txt`, 180 s deadline each; curated **53** on demand) + `kani-full` (manual dispatch only, never scheduled, all **128** discovered — 103 structural + 25 symbolic `kani::any`, 600 s deadline/harness, 5 cost-aware shards with whole-process-group kill + 12 GiB memory cap), pinned `kani-verifier 0.65.0`, fail-closed, cached — see `src/proofs/README.md`. *Remaining Kani ambition: the finite pre-check LP/DPLL (`src/core/finite/`) as a bounded-proof target — not yet Kani-verified*
- [ ] WebAssembly (WASM) / Python bindings, GPU acceleration, streaming ontology processing

## Citation

If you use OxidOWL, please cite it as below. Machine-readable citation metadata is provided in [`CITATION.cff`](CITATION.cff) (CFF 1.2.0) and [`CITATION.bib`](CITATION.bib).

```bibtex
@inproceedings{sieve2026dl,
  author       = {Riccardo Sieve},
  title        = {{OxidOWL}: Development and Maintenance of {OWL} {DL} Reasoners with
                  Coding Agents},
  booktitle    = {Proceedings of the 39th International Workshop on Description Logics
                  {(DL} 2026) co-located with the Federated Logic Conference ({FLoC} 2026),
                  Lisbon, Portugal, July 17-19, 2026},
  series       = {{CEUR} Workshop Proceedings},
  volume       = {4230},
  publisher    = {CEUR-WS.org},
  year         = {2026},
}
```

## License

This project is licensed under the GNU Lesser General Public License v3.0 or later (LGPL-3.0-or-later) — see the [LICENSE](LICENSE) file for details.

## Acknowledgments

- Inspired by the [HermiT](https://github.com/owlcs/hermit-reasoner/) and [Konclude](https://github.com/konclude/Konclude) reasoners; built on [horned-owl](https://github.com/phillord/horned-owl)
- Thanks to Eduard Kamburjan for his insightful feedback, and to Tobias John for the valuable discussions on language-based and mutation-based testing
- Thanks to the OWL and Semantic Web communities
- Thanks to [@leechuck](https://github.com/leechuck) for their contributions in spotting some issues and providing valuable feedback on the project

## Support

Please report issues or feature requests — contributions are welcome! [Documentation](docs/) · [Issue Tracker](https://github.com/sievericcardo/oxidowl/issues) · [Discussions](CONTRIBUTING.md)
