# <img src="oxidowl.webp" alt="OxidOWL Logo generated with Google Gemini" width="35"/> OxidOWL

A high-performance Description Logic reasoner for OWL 2 DL ontologies, implemented in Rust with tableau algorithms, parallel computation, and horned-owl integration developed with coding agents.

[![CI](https://github.com/sievericcardo/oxidowl/actions/workflows/ci.yml/badge.svg)](https://github.com/sievericcardo/oxidowl/actions/workflows/ci.yml)
[![Release](https://github.com/sievericcardo/oxidowl/actions/workflows/release.yml/badge.svg)](https://github.com/sievericcardo/oxidowl/actions/workflows/release.yml)
[![License: LGPL-3.0-or-later](https://img.shields.io/badge/License-LGPL%20v3%2B-blue.svg)](LICENSE)
[![Rust 1.88+](https://img.shields.io/badge/rust-1.88%2B-orange.svg)](https://www.rust-lang.org)
[![Version 3.0.0](https://img.shields.io/badge/version-3.0.0-green.svg)](Cargo.toml)

## Overview

OxidOWL is a tableau-based reasoner for the Description Logic SROIQV(D), supporting most of OWL 2 DL. It is built on [horned-owl](https://github.com/phillord/horned-owl) and was inspired by [HermiT](https://github.com/owlcs/hermit-reasoner) and [Konclude](https://github.com/konclude/Konclude).

**Current status — v3.0.0** (Rust edition 2024, MSRV 1.88):

- **Tests (v3.0.0 final, CI audit): 128 test targets (125 `tests/*.rs` + lib + main + `performance_tests`) — raw **3033 passed / 0 failed / 13 ignored**, unique **2977** across **187 `test result:` lines** (the extra lines are self-spawn child re-executions); doctests 8 / 0 / 7** (artifact `target/qa/workspace-ci-final.log`; audit recorded in the 2026-12-06 CI wave; the earlier `all-binaries-summary.txt` 126/2923 and `workspace-finite-final.log` snapshots are historical). The full suite includes the finite pre-check (`core::finite` lib 22 + `tests/finite_precheck_tests` 12 fixture/control). Gates clean: `cargo fmt --all -- --check`; `cargo clippy --allow-dirty --fix -- -Wclippy::pedantic -Wclippy::correctness` applied (**32 files / ~113 fixes**) with pedantic+correctness warnings **22 → 0** (debug + release); CI-exact `-D warnings` exits 0; no blanket allows added.
- **Official W3C OWL 2 DL corpus: 266/266 (100 %) PASS on both engines** (traditional and hyper, zero engine divergence) via the sound finite-model pre-check (`src/core/finite/`; `tests/finite_precheck_tests` 12/0, `lib` 891/0) — HermiT/Konclude may time out or be wrong on the three former residuals; we match the W3C expected verdicts.
- Feature builds verified: default, `server`, `server,sparql`, `ml`, `profiling`, `all-features`, and `cargo doc --no-deps`. Honest scope: reasoning core and CLI are stable; servers, OWLlink, distributed reasoning and ML are experimental — see [Known Limitations](#known-limitations--experimental-features).

## Table of Contents

- [ OxidOWL](#-oxidowl)
  - [Overview](#overview)
  - [Table of Contents](#table-of-contents)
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
  - [Library Usage](#library-usage)
  - [Algorithm Selection: Traditional vs Hypertableau](#algorithm-selection-traditional-vs-hypertableau)
  - [Performance](#performance)
  - [Supported Formats](#supported-formats)
  - [Testing](#testing)
  - [CI/CD](#cicd)
  - [Known Limitations / Experimental Features](#known-limitations--experimental-features)
  - [Contributing](#contributing)
  - [Roadmap](#roadmap)
  - [Citation](#citation)
  - [License](#license)
  - [Acknowledgments](#acknowledgments)
  - [Support](#support)

## What's New in 3.0.0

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
  large-ORE *consistency* remains throughput-bound (e.g. `ore_ont_10006`
  ≈ 606 s) — a performance residual (ISSUE F4), not a correctness one
  (classification now 2.83 s / 2.90 s / 12.5 s);
  `thing_gci` is a documented taxonomy-representation artifact (`DOCUMENTED`
  in the oracle). Harness scripts live in `scripts/` — local-only, not shipped.
- **Engine: traditional is the default (correctness-first)** — `OXIDOWL_HYPER=1`
  (or `true`) opts into the clause-driven hypertableau, now at **263 parity**
  with fast-decline fallback (µs-scale declines, no 60 s stalls); hyper fragment
  declines fall back to traditional. `TableauAlgorithm::ProfileOptimised` now
  genuinely selects the EL/RL/QL profile reasoners with sound guards + DL fallback
  (EL **32.7×**, RL **56.2×** on n=300 classification; consistency in µs); the
  OWL 2 QL engine answers conjunctive queries by rewriting (`ql-profile`),
  falling back to DL per ontology/query. `tableau_algorithm` is therefore **no
  longer fully inert** — `Traditional` and `Hypertableau` remain inert for
  engine choice.
- **Security hardening — verdict PASS WITH HARDENING NOTES (release-ready,
  zero Medium+)**: remote `owl:imports` default-deny with DNS pinning and
  IP-range blocking, bearer auth with fail-closed non-loopback binds, CORS
  origin allowlist, SPARQL/body limits, `cargo deny` advisory gate in CI, and
  [`SECURITY.md`](SECURITY.md) — F5–F9 closed, F10 accepted, F13 (`im` → `imbl 7.0.2`) closed, F14 tracked
  under the 2027-03-31 calendar.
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

### What's New in 2.1.1

- **Consistency parity (2.1.1)**: `TableauAlgorithm::Hypertableau` now always **delegates to the traditional tableau** for consistency/subsumption/satisfiability (one-time warning; the toy adapter is retained as experimental); ABox consistency enforces **`FunctionalObjectProperty` / `InverseFunctionalObjectProperty` / `FunctionalDataProperty`** and **`EquivalentDataProperties`** in the traditional RBox pass; a **query-time consistency gate** makes `get_instances`/`get_types` (core and OWL API) return `Err("Inconsistent ontology: this query cannot be answered")` on an inconsistent ontology (HermiT-style) while `is_instance_of`/`is_entailed`/`has_type` stay vacuous; functional-syntax **`,` is a real delimiter** outside `<...>`/strings (no comma-suffixed IRIs; commas inside IRIs/literals preserved); **numeric literals compare by value** (`"05"^^xsd:int == "5"^^xsd:int`, boolean `true`/`1`).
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
| Tableau reasoner (SROIQV(D)) | **Stable** | Consistency, satisfiability, classification, realisation, instance queries, entailment; the **traditional engine is the default (owner ruling 2026-12-01, correctness-first)** — the clause-driven hypertableau engine (E19) is an explicit opt-in with `OXIDOWL_HYPER=1` (W3C OWL 2 DL corpus **current 2026-12-06: 266/266 (100 %) PASS on both engines — traditional and hyper, zero engine divergence**, via the sound finite-model pre-check `src/core/finite/`), and any hyper fragment decline falls back to traditional (soundness first). M2a adds disjunctive backtracking with real union-label splitting plus a **default-deny fragment guard** that declines what is not yet implemented (cardinalities beyond E22's bounded increment, opaque data-cardinality `ComplexExpr_*` labels (E27), witness unions) and falls back to the traditional engine; **witness chains and complex-operand union ancestors plus named-operand unions are decided by both engines (E20/E23 closed via E26 expression-keyed forward chaining; the E27 guard hardening makes data-cardinality labels decline instead of being accepted inert)**; choice-point cost was replaced by an undo/trailing log (E24) instead of whole-state snapshots, and provably-empty disjuncts are now filtered before branching (E25 `partial` — the measured exponential wall is gone for the tested shapes; residual: the duplicate encoding was unified by layer-2 phase 0 (2026-11-28, `wiki backend/oxidowl-hypertableau-design` §13) — one decision per n-ary union — but E25 phases 1–4 (backjumping) are designed in §13 and deferred: no general backjumping yet, and the distinct-clause shape remains quadratic); M2b/M2c residuals pending; **M3 phases 1+3 and M4 delivered (2026-11-29); the 2026-11-30 hyper default was reverted by the 2026-12-01 owner ruling (traditional default, hyper opt-in `OXIDOWL_HYPER=1`)** — hyper classification 0.05–0.32× traditional and the M4 both-decide perf gate **0.046×** (≤1.5×); residuals: **E28** (unbounded cardinality `n`), **E25 phases 1–4** (designed in `wiki backend/oxidowl-hypertableau-design` §13, deferred); **E33 closed (2026-11-29, §12.10)** — traditional backward-existential / `≥2` / nominal-merge gaps fixed by the post-saturation pass, M4 now `TRADITIONAL_WRONG=0` — see [Algorithm Selection](#algorithm-selection-traditional-vs-hypertableau) |
| ABox consistency (functional / inverse-functional / data-functional) | **Stable** | Traditional RBox pass: distinct values on a functional/inverse-functional/data-functional property clash; equal/duplicate values stay consistent; sub-properties and `EquivalentDataProperties` covered |
| Query-time inconsistency policy | **Stable** | `get_instances`/`get_types` (core + OWL API) return `Err("Inconsistent ontology: this query cannot be answered")` on an inconsistent ontology; `is_instance_of`/`is_entailed`/`has_type` stay vacuous; `explain_inconsistency` uses the unchecked path |
| CLI (18 subcommands + HermiT-style flags) | **Stable** | See [Quick Start](#quick-start); there is **no** `swrl` or `benchmark` subcommand (SWRL materializes at load time; benchmarks run via `cargo bench`) |
| Recursive `owl:imports` | **Stable** | `file://` + HTTP, cycle-safe, best-effort (failed import warns and continues) |
| SWRL materialization | **Stable (DL-safe subset)** | Forward chaining at load time / `materialize_swrl_rules()`; see [limitations](#known-limitations--experimental-features) |
| 20 input formats + `Auto` detection | **Stable** | See [Supported Formats](#supported-formats); extensionless files content-sniff (F36, 2026-12-06) |
| DL query engine (Manchester syntax) | **Stable** | Union queries, DisjointUnion detection, JSON output with `instances`/`classes`/`satisfiable` |
| OWL 2 profiles EL / QL / RL + validators | **Stable** | `TableauAlgorithm::ProfileOptimised` now genuinely selects the EL/RL/QL profile reasoners with sound guards + DL fallback (EL **32.7×**, RL **56.2×** on n=300 classification); the QL engine answers conjunctive queries by rewriting into unions of told queries (`ql-profile`) and falls back to DL for non-QL ontologies or out-of-fragment queries; EL auto-detection also remains available |
| SHACL Core + SHACL-SPARQL | **Stable (library)** | Backed by the embedded Oxigraph store |
| RDF-star / RDF 1.2 support | **Stable** | Quoted triples, SPARQL-star, directional literals, reification interop |
| Caching & statistics | **Stable** | Snapshot, consistency and classification caches; real reasoning statistics; resource caps (`--timeout`, `--max-memory-mb`) fail gracefully instead of OOM-killing |
| Formal verification (Kani) | **Stable (harnesses) + dispatch/nightly CI** | 126 `#[kani::proof]` harnesses — **103 structural + 23 symbolic `kani::any`** across `proofs::{core,ontology,owl_axioms,owl_expressions,owl_properties,rdf,swrl,abstract_el,abstract_alc,blocking}`; **no Kani on PRs** (cold build cannot fit the 30-min tier): the **5-harness smoke** (`.github/kani/smoke.txt`) is **dispatch-only** (`timeout 180` each, job cap 30 min), curated **53** (`.github/kani/fast.txt`, existence-validated via `cargo kani list`) on demand, and `kani-full` runs nightly/on dispatch over all **126** (`timeout 600` each, ≤ 300 min), pinned `kani-verifier 0.65.0`, fail-closed; claims are **bounded only** (the finite pre-check is a target, not yet Kani-verified) |
| Distributed reasoning | **Library-only / experimental** | Discovery stubs; no CLI/server surface |
| ML-enhanced queries (Candle) | **Library-only / experimental** | Heuristic optimizer; no CLI/server surface |
| REST / OWLlink / SPARQL HTTP servers | **Experimental** | `server` feature; `/explain`, `/entailment`, `POST /ontology` are stubs; server mode ignores CLI input files; SPARQL HTTP endpoint requires `sparql` and is form-encoded |
| OWLlink file processing | **Experimental (broken)** | Does not load the ontology / deserialize requests — not a working protocol |
| Incremental reasoning | **Limitation** | Correct but full recompute (A9) — not incremental |
| Explanations | **Reserved** | The `explanations` flag is currently a no-op (explanations compile unconditionally; REST explain is a stub) |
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
oxidowl = "3.0"

# Or with specific (opt-in) features:
oxidowl = { version = "3.0", features = ["server", "sparql", "ml"] }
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
| `profiling` | ❌ | pprof flamegraph + dhat heap profiling |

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
`ProfileOptimised`. **As of v3.0.0 it is no longer fully inert**: the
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

The rule exists for correctness: **current (2026-12-06) both engines score
266/266 (100 %) PASS** on the W3C OWL 2 DL corpus — **zero engine
divergence**, via the sound finite-model pre-check (`src/core/finite/`) — and the product default stays traditional per the
owner ruling (`ISSUE.md` F30); hyper is opt-in at parity with fast-decline
fallback (µs-scale declines). The factory builds the selected engine for consistency
checking and for the classification subsumption oracle;
`create_for_consistency_hyper` still selects hyper explicitly, and the legacy
`TableauAlgorithm::Hypertableau` adapter delegates to the traditional engine
with a one-time warning (it never opts in). When hyper is opted into, a hyper
**fragment decline** (anything the engine does not yet implement — cardinality
restrictions beyond E22's bounded increment (`≥n`/`≤0`/`≤1`/`=1`
with atomic non-inverse/non-chain roles are **decided** since 2026-11-28 — E22 `partial`;
equality disjunction, n ≥ 2, negated, inverse/chain, body-position and data cardinalities
still decline), opaque data-cardinality
`ComplexExpr_*` labels (E27 — the guard now classifies by positive shape instead
of accepting any `foo(...)` label as a data range), and a union label on an anonymous
(witness) node) is logged and **falls back to the traditional engine**, so the
engine never answers a construct it cannot decide and a decline is never a lost
answer. Without the opt-in, the traditional engine runs byte-for-byte as before.
**E20 and E23 are `closed` (2026-11-28) via E26 expression-keyed forward
chaining**: witness chains to `owl:Nothing` on existential witnesses and
complex-operand union subclasses/equivalences (`(B ⊔ ∃R.C) ⊑ E`,
`(B⊔C⊔∃R.C) ⊑ E`, `A ≡ B ⊔ ∃R.C`) are now **inconsistent in both engines**
(per-disjunct forward clauses + expression-keyed rules; over-derivation controls
and cycle pins green); M1's 69-case differential table now carries **no**
fragment-declined case (`min_cardinality_consistent` is decided since the E22
bounded increment). The remaining known declines/limits are the **E22 `partial`
residuals** (equality disjunction, fixpoint under-satisfaction, n ≥ 2, inverse/
chain/nominal/complex fillers, negated, body-position, data), **E28**
(unbounded cardinality `n`), and **E25 layer 2** (phase 0 unified the
duplicate encoding; phases 1–4 backjumping designed in §13, deferred;
distinct shape still ~quadratic).
Choice-point cost was replaced by an undo/trailing log (E24): each choice point
marks an append-only trail instead of cloning the whole mutable state, and
`BranchSnapshot` survives only as a debug-build per-backtrack equality oracle
(retained for the M4 soak; deletion is a post-M4 change). Disjunctive scaling was a known
limit (E25): independent disjunctions multiplied rather than add (4 → 40 → 364 → 3280 →
22911 dual-run comparisons for N = 1…5, then a 60 s budget `Unknown(timeout)` from N = 6) —
**layer-1 mitigation applied (`E25 partial`)**: provably-empty disjuncts are now filtered
before branching (conservative `owl:Nothing` named-superclass closure, both clause and
union-label encodings), so dual-run comparisons are 0 at every N on the probe shapes and the
60 s burn is gone; residual: the duplicate encoding was unified by layer-2 phase 0
(2026-11-28, `wiki backend/oxidowl-hypertableau-design` §13) — one decision per n-ary union —
while E25 phases 1–4 (binary-style compile, per-fact `u32` provenance,
`backtrack_to`, failure caching) are designed in §13 and deferred; no general
backjumping yet, and the distinct-clause shape remains quadratic. No full-parity claim is
made. M2b/M2c residuals (equality-disjunction heads, full ABox/RBox
clause atoms, cardinalities beyond the E22 bounded increment,
HasValue/HasSelf/nominals/datatypes, blocking and witness reuse) remain;
**M3 phases 1 + 3 and M4 are implemented (2026-11-29); the factory default
flipped to hyper on 2026-11-30 and was reverted to traditional by the
2026-12-01 owner ruling (hyper is opt-in via `OXIDOWL_HYPER=1`)** — the 51-case
differential corpus is green (**AGREE 46, HYPER_DECLINES 5 (all allowlisted),
HYPER_WRONG 0, TRADITIONAL_WRONG 0** — E33 closed), the
both-decide perf gate measures **0.046×** traditional (hyper median 0.167 ms
vs 3.596 ms; gate ≤1.5×) and hyper classification measures 0.05–0.32×; the
default is traditional with `OXIDOWL_HYPER=1` as the explicit hyper opt-in
and decline fallback. Residuals: **E28** (unbounded cardinality `n`),
**E25 phases 1–4** (designed in `wiki backend/oxidowl-hypertableau-design` §13, deferred); **E33 is
closed (2026-11-29, `wiki backend/oxidowl-hypertableau-design` §12.10)** — the post-saturation pass
decides backward-existential, `≥2 R.C` and nominal antecedents, with the
nominal-equivalence hyper decline left as an M2c residual. The old `src/core/hypergraph/` prototype
is deprecated.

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

> **v3.0.0 measured (authoritative):** macOS `ps`/`vm_stat`/`ml_core sysctl`
> forks removed — **MemoryGuard −7.6 %** on `ore_ont_10004` consistency and
> `vm_stat` sampling **3 ms → <1 µs**; cross-platform direct RSS/memory APIs;
> fail-closed `perf-smoke` CI matrix (ubuntu / macos / windows).
> **Post-freeze wins:** DL clause generation on `ore_ont_10008` **154.8 s →
> <0.5 s** (164,123 clauses, size-gated `SUBSUMPTION_PRUNE_LIMIT`, identical
> clause counts); `get_instances` on `ore_ont_10004` **148 ms → 96 ms**; and
> the **ELReasoner large-ontology fix** — `ore_ont_10008` classification
> **580.2 s → 11.5 s**, `ore_ont_14543` **891 s → 37.0 s** (both JSONs
> byte-identical SHA-256, W3C 266/266 parity, oracle AGREE; root cause:
> `ExistentialRule::apply` scanned the whole subsumption set per inference →
> exact `existential_partners` index, single writer `register_pair`), then the
> `Ontology::signature()` `push_class` O(n²) cost (**4.4 s / 17.0 s**, called
> twice) was fixed (order-preserving HashSet dedup): `ore_ont_10008`
> classification **11.66 → 2.83 s**, `ore_ont_14543` **37.44 → 2.90 s**.
> **Residual (tracked, not a release blocker — ISSUE F4):** large-ORE
> throughput is **improved but still above the <1 s realtime target**
> (classification now **2.83 s / 2.90 s / 12.5 s** for 10008/14543/10006;
> large-ORE **consistency** remains expansion-bound — `ore_ont_10006`
> **606 s**) — hotspot `update_blocking → refresh_all → NodeSignature::build`
> (clone/hash/sort).
> **Decision
> (2026-12-05): the incremental `NodeSignature` was investigated and
> deliberately not shipped** — the hook set is unclosable (`TableauNode::concepts`
> is `pub` with 11 write sites plus snapshot-restore/merge/trail writers), so a
> debug-only oracle would miss unexercised writers and a stale signature in
> release would corrupt blocking/verdicts. Kept: parallel `refresh_all`
> (stale-nodes-only, rayon, deterministic) + conditional prune (verdict-neutral);
> `get_instances` (10004) 148 → 96 ms. Future path: private `concepts` behind a
> single mutation API with the signature carried in snapshot/trail records →
> exhaustive oracle by construction. **ORE realtime is not claimed.** The
> former W3C slow cases `040`/`one=two` are now decided soundly by the
> finite-model pre-check (`src/core/finite/`) — no >120 s search needed.
> Figures below predate the programme — historical.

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

- **Tests (v3.0.0 final, CI audit): 128 targets (125 `tests/*.rs` + lib + main + `performance_tests`) — raw 3033 passed / 0 failed / 13 ignored, unique 2977** across **187 `test result:` lines** (self-spawn children counted once more than targets); doctests 8 / 0 / 7; includes the finite pre-check (`core::finite` lib 22 + `tests/finite_precheck_tests` 12). Evidence: `target/qa/workspace-ci-final.log` + the 2026-12-06 CI readiness audit (removed with the docs purge; the earlier `all-binaries-summary.txt` 126/2923 snapshot is historical).
- **Harnesses are local-only**: `scripts/oracle/` + `scripts/w3c/` (differential + W3C conformance loops) are git-ignored and not shipped (owner decision); `tests/fixtures/` remains tracked.
- **Lint/format (v3.0.0 final):** `cargo clippy --allow-dirty --fix -- -Wclippy::pedantic -Wclippy::correctness` applied (**32 files / ~113 fixes**) plus a manual close-out — pedantic+correctness warnings **22 → 0** (debug + release); `cargo fmt --all -- --check` clean; CI-exact `cargo clippy --lib --bins -- -D warnings` exits 0; **no blanket allows added**.
- **MSRV after the sweep:** `clippy.toml` now carries **`msrv = "1.88"`** (clippy's standard MSRV mechanism — not an `#[allow]`); **MSRV 1.88 `cargo check --workspace`** and **`cargo check --workspace --features server,sparql`** pass after the clippy sweep, whose only 1.88-incompatible suggestion (`Duration::from_secs(1800)` → `Duration::from_mins(30)`) was reverted to `from_secs`. All **four clippy gates are 0 warnings**: debug/release × CI-exact `-D warnings` and pedantic+correctness.

Key suites: W3C OWL 2 conformance (`owl2_conformance_suite`, `owl2_conformance_extended_tests`), SWRL (`swrl_reasoning_tests`, `swrl_extended_tests`), imports (`imports_closure_tests`, `import_resolution_tests`), entailment (`check_entailment_tests`), instance queries (`instance_query_phase_a_tests`), plus RDF-star, SHACL, profile and format suites (JSON-LD, N3, RDFa, HDT, Binary RDF); and the finite pre-check (`finite_precheck_tests` 12/0, `core::finite` lib 22/0) behind the official W3C corpus **266/266 (100 %) PASS on both engines**.

```bash
cargo test --workspace --no-fail-fast   # full suite (what CI runs)
cargo fmt --all -- --check              # formatting gate
cargo clippy --lib --bins -- -D warnings  # lint gate (debug)
cargo clippy --release --lib -- -D warnings  # release-profile lint gate (added 2026-11-28)
cargo doc --no-deps                     # docs build
cargo check --all-features              # feature-matrix builds (CI also checks server,sparql / ml / profiling)
cargo bench                             # criterion benchmarks
```

Kani formal verification (126 `#[kani::proof]` harnesses — 103 structural + 23
symbolic `kani::any` — **dispatch/nightly CI, no PR coverage**, see
`src/proofs/README.md` for the exact bounds and what is *not* proved):

```bash
cargo kani list                                          # all harnesses (compile check)
cargo kani --harness proofs::core::dep_set_new_is_empty  # one harness
```

- **Smoke — `kani-fast` (dispatch-only; Kani does not run on PRs)**: pinned
  `kani-verifier 0.65.0`, executes the **5** harnesses in
  `.github/kani/smoke.txt` with `timeout 180` each, job cap 30 min; also
  compile-checks all 126 via `cargo kani list` and fail-closes if any
  `smoke.txt` or `fast.txt` (**53** curated) entry vanished.
- **Full — `kani-full`** (nightly `17 3 * * *` UTC + manual dispatch):
  re-discovers every harness via `cargo kani list` (snapshot in
  `.github/kani/full.txt`, **126**) and runs each with `timeout 600`, ≤ 300 min.
- Both tiers are fail-closed: any counterexample, timeout or incomplete run
  fails the job. Do not run the full suite locally before a PR — the nightly
  owns it.

## CI/CD

**CI** (`.github/workflows/ci.yml`) — policy: **≤ 30 minutes wall-clock on PRs** (CI audit 2026-12-06: CI-ready with two documented risks):

- **PR tier — 4 jobs, every job `timeout-minutes: 30`:**
  - `quality-and-test` (one build): `cargo fmt --check`, `cargo clippy --locked` (lib+bins **debug + release**, `--tests -W clippy::correctness`) — **all four clippy gates are 0 warnings**; `clippy.toml` carries `msrv = "1.88"` so MSRV-incompatible suggestions are gated (the sweep's only one, `Duration::from_mins`, was reverted to `from_secs`); `timeout 1500 cargo test --locked --workspace --no-fail-fast`; `cargo doc --locked --no-deps`
  - `msrv`: Rust 1.88 `cargo check --workspace` + `--features server,sparql` + `--features profiling`
  - `supply-chain`: cargo-deny (advisories/bans/licenses/sources)
  - `windows-check`: `cargo check` (best-effort, non-blocking)
- **Nightly / dispatch:** macOS full tests, feature matrix (`server,sparql` / `ml` / `profiling` / `all-features`), `perf-smoke` (ubuntu/macos/windows release matrix), `kani-full`.
- **Residual risk:** a *cold* Ubuntu `quality-and-test` builds RocksDB from source and may exceed 30 min on the first CI run (rust-cache warms later runs to ≈ 12–18 min) — accepted (2026-12-06 CI audit).

**Kani** (`.github/workflows/kani.yml`, separate workflow, read-only `GITHUB_TOKEN`): **no Kani on PRs** — the cold verification build cannot fit the 30-minute tier. The **5-harness smoke** (`.github/kani/smoke.txt`) is **dispatch-only** (`timeout 180` each, job cap 30 min); curated **53** (`.github/kani/fast.txt`, existence-validated via `cargo kani list`) on demand; `kani-full` nightly/on dispatch runs all **126** (`timeout 600` each, job cap 300 min). Installs the pinned `kani-verifier 0.65.0` (`cargo install --locked … --version` + `cargo kani setup`), caches `~/.kani` + `~/.cargo/{registry,git}` — deliberately **not** `target/kani` (11 GB measured vs the 10 GB repo cache quota), SHA-pinned actions per F14, fail-closed.

**Release** (`.github/workflows/release.yml`): pushing a `v*` tag publishes a GitHub Release with binaries for **Linux x86_64, macOS x86_64/aarch64, Windows x86_64** (built with `--features server,sparql`), packaged with SHA-256 checksums. The release workflow also builds the Docker image to validate the Dockerfile but never pushes it; publishing to `ghcr.io/sievericcardo/oxidowl` is a manual owner action.

## Known Limitations / Experimental Features

- **Incremental reasoning is not incremental**: changes trigger a full recompute (A9). Correct, but not differential.
- **OWLlink (file + HTTP) is experimental/broken**: the ontology is not loaded and requests are not deserialized — do not rely on it as a protocol.
- **REST server is experimental/partial**: `/explain`, `/entailment` and `POST /ontology` are stubs; server mode currently ignores CLI input files; the SPARQL HTTP endpoint requires the `sparql` feature and is form-encoded.
- **Distributed reasoning and ML are library-only/experimental**: discovery stubs, ML heuristics, no CLI/server surface. The `explanations` flag is a **reserved no-op** (explanations compile unconditionally; REST explain is a stub).
- **Kani is bounded, in dispatch/nightly CI**: **126 `#[kani::proof]` harnesses — 103 structural + 23 symbolic `kani::any` (`proofs::{abstract_el,abstract_alc,blocking}`)** — run in `.github/workflows/kani.yml`: **no Kani on PRs** — the 5-harness smoke (`.github/kani/smoke.txt`) is **dispatch-only**, curated **53** on demand, and `kani-full` (all **126**) nightly + on dispatch, pinned `kani-verifier 0.65.0`; every claim stays **bounded** (safety, panic-freedom, structural/rule laws within unwind bounds): no all-n results, no DL semantics, no per-answer certificates; the finite pre-check (`src/core/finite/`) is a bounded-proof **target, not yet Kani-verified**.
- **SWRL materializer**: DL-safe subset — **5/6 in-scope items fixed (2026-12-06 wave)**: property chains as body predicates, builtin output binding, role characteristics (symmetric/transitive/domain/range) applied in the fact index, and negative-assertion indexing; **remain**: negative **head** atoms (impossible without a new `SWRLAtom` variant — decided and documented) and complex class predicates (R1, exact-structural); anonymous individuals stay excluded (named-only, HermiT-compatible, pinned by tests).
- **Realisation/query residuals (2026-12-06: resolved, with one documented fallback)**: anonymous/complex-headed complex GCIs (`∃R.C ⊑ D`, `A ⊓ B ⊑ D`), named intersection-superclass conjuncts (`E ⊑ D ⊓ F`) and domain/range heads now reach `get_types`/`realize`/`get_instances`; the `getTypes` candidate policy is explicitly bounded by `performance.max_type_candidates` (default **1024**, `0` = unlimited) and truncates with a `warn!` + `ReasoningStatistics::type_candidate_truncations` signal — never silently; F32 data-min membership from told values and the QL-wave gaps (`domain(inverse(P))` membership, `P ⊑ inverse(Q)` property-assertion probes) are fixed in the reasoner layer. **Remaining sound fallback:** a *complex* derived type (complex domain/range class, cardinality/universal-headed GCI) is answered by `is_instance_of`/`get_instances` (full tableau check) but is not enumerated by `get_types`/`realize`, which list named candidate types plus asserted expressions. `getInstances` `direct` flag is honoured since B5 (2026-12-01).
- **Hypertableau (E19)**: the old `src/core/hypergraph/` prototype is deprecated. A true clause-driven engine is under implementation: M1 (existential-head clauses + Horn-fragment hyperresolution + ABox seeding) and M2a (disjunctive backtracking, real union-label splitting, default-deny fragment guard) are **opt-in** since the 2026-12-01 owner ruling (`OXIDOWL_HYPER=1` opts in — traditional is the default; `create_for_consistency_hyper` selects hyper explicitly). The guard declines what is not yet implemented — cardinality restrictions beyond **E22's bounded increment** (`≥n`/`≤0`/`≤1`/`=1` with atomic non-inverse/non-chain roles are **decided** since 2026-11-28 — E22 `partial` (see below); equality disjunction, n ≥ 2, negated, inverse/chain, body-position and data cardinalities still decline), opaque data-cardinality `ComplexExpr_*` labels (**E27** — positive shape classification: `ComplexExpr_*`/`Complex_*` rejected, data-range functors narrowed to IRI-shaped `functor(var)`, only the inert `atMost(1,R,⊤)` marker accepted), and a union label on an anonymous witness — and falls back to the traditional engine, so no full-parity claim is made (M1's 69-case differential table now carries **no** fragment-declined case — `min_cardinality_consistent` is decided since the E22 bounded increment). **E20 and E23 are `closed` (2026-11-28) via E26 expression-keyed forward chaining**: named antecedents stay in `concept_unfolding_rules`, complex antecedents live in a structurally-keyed `expression_rules` index drained iteratively at the two sanctioned choke points; witness chains (`A ⊑ ∃R.C`, `C ⊑ D`, `D ⊑ ⊥`, `A(i)`) and complex-operand unions (`(B ⊔ ∃R.C) ⊑ E`, `(B⊔C⊔∃R.C) ⊑ E`, `A ≡ B ⊔ ∃R.C`) are now inconsistent in **both** engines, backed by the non-Root bottom-clash widening in `executor.rs` (Root exempt). **E22 `partial` (2026-11-28)**: object cardinalities with atomic non-inverse/non-chain roles are decided for `≥n`, `≤0`, `≤1`/`=1` (post-saturation check) and `=0`/`=1` — `≥n` creates missing witnesses and certifies distinctness only among **created** witnesses; residuals decline to `Unknown`: equality disjunction (`≤1`/`=1` with ≥2 successors and no provable inequality), `≥n` under-satisfied at the fixpoint, n ≥ 2, inverse/chain/nominal/complex fillers, negated `¬≥/¬≤/¬=`, body-position `≤1`/`=1`, data cardinalities (E27). When hyper declines, the traditional fallback decides — including via its documented unique-name assumption, so a logically consistent equality-disjunction shape can surface as `inconsistent` at the product level (a known limitation of the fallback, not of E22's fragment). **E28 `open` (medium)**: `A ⊑ ≥1000000 R.C` + `A(a)` drives both engines to ~2.6 GB with no verdict in 30–40 s (unbounded `O(n²)` `neq` loop, no `n` cap; pre-existing, not introduced by E22) — candidate fix is a parse-time cap plus a periodic budget check on both engines. **Residual list after E22/E26/E27:** the E22 `partial` residuals above, **E28**, **E25 layer 2** (phase 0 unified the duplicate encoding 2026-11-28; phases 1–4 — binary-style compile, per-fact `u32` provenance, `backtrack_to`, failure caching — designed in §13 and deferred; no general backjumping / conflict analysis yet, distinct-clause shape ~quadratic), and the declared `Unknown` declines (residual E22 cardinals, witness unions, opaque labels, complement-of-union). Choice-point cost is an undo/trailing log (E24) — the whole-state `BranchSnapshot` is retained only as a debug-build per-backtrack equality oracle until after M4. Disjunctive scaling was a known limit (E25): independent disjunctions multiplied rather than add, burning the full 60 s budget from N ≥ 6 before `Unknown(timeout)` → traditional fallback. **Layer-1 mitigation applied (E25 `partial`)**: provably-empty disjuncts are filtered before branching, so dual-run comparisons are 0 at every N on the probe shapes and the 60 s burn is gone for those shapes; residual in one clause — the duplicate encoding was unified by layer-2 phase 0 (2026-11-28, `wiki backend/oxidowl-hypertableau-design` §13), but E25 phases 1–4 (binary-style compile, per-fact `u32` provenance, `backtrack_to`, failure caching) are designed in §13 and deferred: no general backjumping / conflict analysis yet, and the distinct-clause shape remains ~quadratic. M2b/M2c residuals (equality-disjunction heads, full ABox/RBox clause atoms, cardinalities beyond the E22 bounded increment, HasValue/HasSelf/nominals/datatypes, blocking/witness reuse) remain; M3 realisation/property-value depth is partial (phases 1 + 3 delivered 2026-11-29) and M4 is **implemented** (differential corpus + perf gate + factory documentation + hypergraph deprecation) and the product default is **traditional** (2026-12-01 owner ruling — `OXIDOWL_HYPER=1` opts in; hyper declines fall back to traditional). **E33 `closed` (2026-11-29)** — traditional forward-chaining gaps exposed by M4 (backward existential `∃R.C ⊑ A`; `≥2 R.C ⊑ D` chains; nominal equivalence merge) are fixed by a role-keyed post-saturation pass plus a Nominal-rule inequality check (`wiki backend/oxidowl-hypertableau-design` §12.10); the nominal shape remains a hyper decline (M2c residual). Residuals: **E28** unbounded cardinality `n`; **E25 phases 1–4** deferred (§13).
- **Query gate contract (2.1.1)**: on an inconsistent ontology `get_instances`/`get_types` fail with `Inconsistent ontology: this query cannot be answered` (HermiT-style) — CLI `query`, OWLlink, REST and `ReasoningService` surface the error, while `is_instance_of`/`is_entailed`/`has_type` remain vacuous and `explain_inconsistency` still answers.
- **First-query consistency tableau + O(n²) blocking (R3)**: the first query per reasoner runs one memoised consistency tableau (published afterwards as the realisation snapshot — at most one tableau per reasoner); a pathological 2000-link subclass chain still costs 8.13–8.18 s in debug builds (O(n²) blocking-signature rebuild; improved from 9.12–9.21 s by E26, −10.6 %) — a separate performance workstream.
- **`≤n` data rule vs §8b race (R6)**: the `≤n` cardinality rule still merges value-distinct data successors, but the functional clash wins the race because role rules run before the queued rule on every expansion-loop iteration.
- **Numeric literal equality residuals**: same-datatype numerics compare through `f64` (integers > 2^53 with distinct lexical forms can compare value-equal — spec-appropriate), date/time literals stay lexical, and `"NaN"^^xsd:double` is now unequal to itself (XSD-correct).
- **SMOL consumer `-j rdfs` / `-j owl`**: these are RDFS/OWL-RL **materialization** subsets, not full DL consistency checkers; the REPL `consistency` command and `owl_query` use `BridgedReasoner`/OxidOWL, which now detects this class of inconsistency, and `rdf_mapping` maps `owl:FunctionalProperty`/`InverseFunctionalProperty`/`FunctionalDataProperty` correctly.
- **Other build/hot-path limits**: the tableau is effectively single-threaded on measured workloads (429 static-node iterations on `tosemServices` is a future short-circuit target). `--no-default-features` compiles and runs (minimal subset: `cargo check` + `cargo test --lib`; SHACL, the SPARQL store, rayon parallelism, DashMap caches, mimalloc and HTTP imports are the features that switch off).
- **`scripts/` is local-only**: the differential/W3C harness scripts (`scripts/oracle/`, `scripts/w3c/`) are git-ignored and not shipped with the repository (owner decision); `tests/fixtures/` remains tracked.
- **W3C corpus: 266/266 (100 %) PASS on both engines — solved by the sound finite-model pre-check (2026-12-06)**: `src/core/finite/` — a totality-aware cardinality/pigeonhole LP with Fourier–Motzkin (`cardinality.rs`/`lp.rs`) and a bounded DPLL propositional abstraction with witness propagation (`propositional.rs`) — soundly decides the three former residuals `Consistent-but-all-unsat`, `one=two` and `WebOnt-description-logic-040`, falling back to the tableau (`None`) outside the fragment; **negative controls prevent false positives** (`tests/finite_precheck_tests` 12/0, `core::finite` lib 22/0, `lib` 891/0). Honest note: **HermiT/Konclude may time out or be wrong on those three — we match the W3C expected verdicts** (why the LP must be totality-aware: the parity analysis in this backlog). Previously 3 documented residuals at the v3.0.0 freeze (263/1/2).
- **Cyclic blocking termination (ISSUE F37) — solved in v3.0.0**: textbook successor-correspondence blocking (iterative, visited-set bounded) replaced the quarantine — `tableau_blocking_tests` **12/0/0** with the 4 cyclic tests un-ignored, `dl-035`/`dl-905` PASS, and the `mirrors_pair` livelock did not return.
- **Large-ORE throughput (ISSUE F4) — improved, still above target; tracked residual (not a release blocker)**: the **ELReasoner large-ontology fix** cut `ore_ont_10008` classification **580.2 s → 11.5 s** and `ore_ont_14543` **891 s → 37.0 s** (both classification JSONs **byte-identical SHA-256**, W3C 266/266 parity, oracle AGREE; root cause `ExistentialRule::apply` scanned the whole subsumption set per inference → exact `existential_partners` index, single writer `register_pair`) — then the `Ontology::signature()` `push_class` O(n²) cost (**4.4 s / 17.0 s**, called twice) was fixed with an order-preserving `HashSet` dedup (signature phase **4.4 s → 10 ms** / **17.0 s → 21 ms**), giving `10008` **11.66 → 2.83 s**, `14543` **37.44 → 2.90 s**; `ore_ont_10006` sweep budget landed at **645 s → 12.49 s** (classification now **2.83 / 2.90 / 12.5 s**) — still **above the <1 s ORE realtime target** — while large-ORE **consistency** remains expansion-bound (`ore_ont_10006` **606 s**, oracle-INCONCLUSIVE by throughput with no divergence — performance, not correctness). Hotspot: `update_blocking → refresh_all → NodeSignature::build` (clone/hash/sort). **Decision (2026-12-05): the incremental `NodeSignature` was investigated and deliberately not shipped** — the hook set is unclosable (`TableauNode::concepts` is `pub` with 11 write sites plus wholesale snapshot restore, merge clear and the E24 trail), so a debug-only oracle would not cover unexercised writers and a stale signature in release yields wrong blocking/verdicts. **Kept:** parallel `refresh_all` (stale nodes only, rayon, deterministic) + conditional prune — verdict-neutral. **Future path:** make `concepts` private behind a single mutation API and carry the signature in snapshot/trail records, then the oracle becomes exhaustive by construction. Clause generation itself is fixed (**154.8 s → <0.5 s** on `ore_ont_10008`, identical clause counts) and `get_instances` (10004) went **148 ms → 96 ms**; **ORE realtime is not claimed**.
- **Budgeted unsat sweep (incomplete, never wrong)**: the F-32 sweep that publishes `C ⊑ owl:Nothing` runs one satisfiability probe per named class under `performance.unsat_sweep_probe_deadline_ms` (default **5 000 ms**) and `performance.unsat_sweep_total_deadline_ms` (default **60 000 ms**), alongside the pre-existing 512-check / 250 ms caps. A probe that outruns its budget is aborted as `Unknown` and the class **stays unflagged** — a class whose unsatisfiability proof exceeds the budget may therefore remain unflagged (incomplete, never wrong: a `⊑ owl:Nothing` edge only ever comes from a proof). Raise the budget — or set the field to `0` — for completeness. `ClassificationCounters::bottom_sweep_probe_deadline_hits` reports how many probes were aborted and `bottom_sweep_truncated` reports any budget truncation. This is what keeps `ontologies-test/ore_ont_10006.owl` classification at **~18 s instead of 645 s** (one probe alone was 636 s); `consistency` on the same ontology is unaffected and still spends **>600 s** in the tableau executor (B2, tracked as the large-ORE residual above).
- **OWL 2 QL scope**: `TableauAlgorithm::ProfileOptimised` selects EL, RL and now the **QL** reasoner (`ql-profile`) with sound guards + DL fallback. The QL engine answers positive conjunctive queries over class/property assertions by rewriting into unions of told queries (subclass/intersection/equivalence conditions, property hierarchies incl. inverses, object/data domains and ranges); it declines — with a logged reason, never a wrong answer — complex class atoms, equality atoms, `owl:sameAs` ontologies, `DisjointObjectProperties` ontologies, and any query/ontology outside that fragment, which the full tableau then serves. The legacy DL query APIs (`get_instances`, `get_types`, SPARQL, `OWLlink`) keep the general engine.
- **Supply chain**: **F13 fixed** — `im` → **`imbl 7.0.2`** (pure subtree swap; `sized-chunks`/`bitmaps` off-graph), `deny.toml` ignores **11 → 6** (RUSTSEC-2023-0126/2026-0255 removed), `cargo deny` exit 0, no perf regression. F14 (GitHub Actions full-SHA pinning + advisory-ignore expiry calendar for the 6 remaining ignores) remains open under the **2027-03-31** review date (see [`SECURITY.md`](SECURITY.md)).
- **RDF-star `rdf:reifies` (RDF 1.2 `rdf:parseType="Triple"`)**: parser and RDF/XML writer implemented with a lossless round-trip (`6/0`); **Turtle / N-Triples / JSON-LD serializers still omit graph-reifying triples** (RDF/XML only) — read-side complete, write-side partial.

## Contributing

We welcome contributions! Please see [CONTRIBUTING.md](CONTRIBUTING.md): fork the repository, create a feature branch, add tests, run `cargo test --workspace`, `cargo fmt --all -- --check`, `cargo clippy --lib --bins -- -D warnings` and `cargo clippy --release --lib -- -D warnings`, then open a pull request.

## Roadmap

**Implemented in 3.0.0**

- [x] Official W3C OWL 2 DL conformance corpus + HermiT/Konclude differential oracle — **266/266 (100 %) PASS, both engines, zero divergence** (sound finite-model pre-check `src/core/finite/` decides the 3 former residuals; HermiT/Konclude may be wrong/time out on those — we match the W3C expected verdicts)
- [x] Traditional default (correctness-first) with `OXIDOWL_HYPER=1` opt-in at 263 parity + fast-decline fallback; `ProfileOptimised` selects EL/RL with sound guards (EL 32.7×, RL 56.2×); `tableau_algorithm` not fully inert
- [x] GitHub issues **#37–#40 fixed** (fixtures + tests) and cyclic blocking **solved** (F37: successor-correspondence, `tableau_blocking_tests` 12/0/0); clippy pedantic/correctness sweep (32 files / ~113 fixes → 0 warnings) with a fmt-clean tree
- [x] Security hardening to PASS WITH HARDENING NOTES — release-ready, zero Medium+ (SSRF default-deny + DNS pinning, server auth/CORS/limits, `cargo deny` CI gate, `SECURITY.md`)
- [x] Datatype / parser / query completeness waves (exact numerics + temporal + `rdf:langString`, syntax fidelity UNSUPPORTED 88 → 0, unsatisfiable classes → `owl:Nothing`, tri-state `is_instance_of`, real horned-owl adapter)

**Implemented in 2.1.1**

- [x] HermiT consistency drift fix: Hypertableau delegation to the traditional engine, functional / inverse-functional / data-functional + `EquivalentDataProperties` ABox consistency, query-time inconsistency gate, functional-syntax comma delimiter, numeric literal value equality (2205 tests / 98 targets)
- [x] Realtime performance wave (single-tableau instance queries, snapshot caches, blocking/hash optimizations)
- [x] CI/CD: GitHub Actions CI + tagged releases with binaries and SHA-256 checksums (Docker image built but not pushed)
- [x] 20-format support with shared `Auto` detection (incl. JSON-LD, RDFa, HDT, Binary RDF, N3)

**Planned**

- [ ] True incremental reasoning (differential recompute instead of A9 full recompute)
- [ ] Complete the experimental servers (REST/OWLlink/SPARQL) and OWLlink file handling
- [x] Wire Kani verification into CI — **dispatch/nightly policy shipped** (2026-12-05/06): `kani-fast` **dispatch-only smoke** (5 harnesses in `.github/kani/smoke.txt`, `timeout 180` each; curated **53** on demand) + `kani-full` (nightly + dispatch, all **126** discovered — 103 structural + 23 symbolic `kani::any`, `timeout 600`/harness), pinned `kani-verifier 0.65.0`, fail-closed, cached — see `src/proofs/README.md`. *Remaining Kani ambition: the finite pre-check LP/DPLL (`src/core/finite/`) as a bounded-proof target — not yet Kani-verified*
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

## Support

Please report issues or feature requests — contributions are welcome! [Documentation](docs/) · [Issue Tracker](https://github.com/sievericcardo/oxidowl/issues) · [Discussions](CONTRIBUTING.md)
