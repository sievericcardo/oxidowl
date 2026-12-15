# GitHub Actions workflows

Three workflows, each using **only the default `GITHUB_TOKEN`** — no PAT or
other repository secrets are required.

**Final v3.0.0 suite evidence (2026-12-06 CI audit):** **128 test targets — raw 3033 passed / 0 failed / 13 ignored, unique 2977** across **187 `test result:` lines** (self-spawn child re-executions); doctests 8 / 0 / 7 — `target/qa/workspace-ci-final.log`. **Latest full workspace re-run (2026-12-07, after the security wave): 3 224 passed / 0 failed / 14 ignored**; W3C `--engine both` **532/532 PASS**, `--no-default-features` lib suite **836/0/0** (the earlier 3 202 / 0 / 14 run is `target/qa/full-test-topbottom-v2.log`).

## Action pinning (F14)

Every third-party `uses:` across all three workflows is pinned to a full
40-character commit SHA with a trailing human-readable version comment
(`actions/checkout@11d5960…  # v4.4.0`). The `supply-chain` job in `ci.yml`
enforces this with an inline guard step (no `scripts/` dependency) that fails
the PR run on any mutable ref (`@vN`, `@vN.N`, `@main`, `@master`, `@latest`,
a moving branch) or on a pin missing its version comment.

Sole documented exception (`SECURITY.md` § Supply chain): **`dtolnay/
rust-toolchain`** keeps a version/channel ref (`1.100.0`, `1.88`, `stable`) —
for that action the ref *is* the Rust toolchain selector, not an action
release tag, and the guard allow-lists exactly `dtolnay/rust-toolchain@<toolchain>`.
Bumping a pinned action means changing the SHA and its comment together.

### Dependency tripwire: `oxrdfxml` ↔ `quick-xml-037` (F-2)

The `supply-chain` job also runs an inline **DocType tripwire** for F-2
(entity-expansion DoS): `src/parsers/rdf_xml.rs` reads the DocType extent with
the `quick-xml-037` alias (`=0.37.5`) so the guard replays exactly the bytes
`oxrdfxml` parses — correct **only** while both sides use the *same*
`quick-xml` build. The step runs `cargo metadata --format-version 1 --locked`
(offline-first; falls back to a networked `--locked` run on a cold runner; it
never re-resolves) plus inline `python3`, and fails the PR when:

1. `oxrdfxml` does not resolve `quick-xml` to **0.37.5**;
2. the workspace's direct `quick-xml-037` alias is not **`=0.37.5`**;
3. `oxrdfxml` gains any other `quick-xml` edge — `>= 0.41` or a second
   `0.3x`/`0.4x` line (which would silently split guard from parser and reopen
   the DoS with no test failing).

No `scripts/` dependency; the failure messages name F-2 and the DocType extent.

## `ci.yml` — continuous integration (two tiers)

Runs on pushes to `main`/`master`/`dev`/`develop`, on pull requests, and on
manual dispatch. There is no scheduled/nightly trigger — the full-depth tier
runs only once per explicit `workflow_dispatch`. Never runs on tags (releases
own tags).

**PR tier — policy: ≤ 30 minutes wall-clock, minimum billed action-minutes.**
Every PR job is still capped at 30 minutes of *soft* work; `quality-and-test`
now carries a **hard `timeout-minutes: 45`** so GitHub cannot pre-empt the
graceful 30-minute stop (45 = 1800 s soft + 900 s margin). All
build/check/test/doc commands pass `--locked`.

| Job               | Runner         | What it does                                                                 |
| ----------------- | -------------- | ---------------------------------------------------------------------------- |
| `quality-and-test`| ubuntu-latest  | ONE job so the native build is paid once: `cargo fmt --all -- --check`, `cargo clippy --locked` (lib+bins, **release**, `--tests -W clippy::correctness`), `cargo test --locked --workspace --no-fail-fast -- --test-threads=8`, `cargo doc --locked --no-deps`; every step has its own inline clamp/classify block under the **remaining 1800 s soft budget** (prelude from `date +%s`), no helper/sentinel/skip, hard cap 45 min |
| `msrv`            | ubuntu-latest  | `cargo +1.88 check --locked --workspace` **+** `--features server,sparql` **+** `--features profiling` (no `ml`/`--all-features` — candle needs a post-1.88 toolchain) |
| `supply-chain`    | ubuntu-latest  | **(1)** inline F14 mutable-ref guard: every `uses:` in `.github/workflows/**` must be a 40-hex commit SHA with a trailing version comment (fails on `@v4`, `@v4.2`, `@main`, `@master`, `@latest`, moving branches, a pin without a comment; sole exception `dtolnay/rust-toolchain@<toolchain>`) — no `scripts/` dependency, runs on the fresh checkout; **(2)** inline F-2 DocType tripwire: `cargo metadata --locked` + `python3` asserts `oxrdfxml` and the `quick-xml-037` alias share the one `quick-xml 0.37.5` build; **(3)** `cargo deny check advisories bans licenses sources` (cargo-deny pinned 0.20.2; metadata only, no compilation) |
| `windows-check`   | windows-latest | `cargo check --locked --workspace` (best-effort, `continue-on-error`, RocksDB/MSVC) |

**Full depth — `workflow_dispatch` only (one-shot, never scheduled), never on
a PR** (gated with `if: github.event_name == 'workflow_dispatch'`):

| Job                    | Runner                          | What it does                                                                 |
| ---------------------- | ------------------------------- | ---------------------------------------------------------------------------- |
| `full-macos-test`      | macos-latest                    | `timeout 1500 cargo test --locked --workspace --no-fail-fast` (macOS bills 10x) |
| `full-feature-matrix`  | ubuntu-latest                   | `cargo check --locked` for server,sparql / ml / profiling / all-features **+** E24 `cargo test --locked --release --lib core::tableau::hyper::trail`; same **1800 s soft budget**, hard cap 45 min |
| `full-perf-smoke`      | ubuntu-latest, macos-15, windows-latest | `cargo test --locked --release --test platform_perf_smoke_tests -- --include-ignored --test-threads=1` (60-min cap, three-OS release build) |

**Time budgets (soft vs hard).** `quality-and-test` and
`full-feature-matrix` compute a 30-minute (1800 s) plan once in a prelude
step from `date +%s`, then EVERY budgeted step carries the same inline
clamp/classify block (byte-identical across all 14 steps, apart from its step
label and command): `remaining = min(max(start + 1800 - now, 1), 1800)` and
`timeout --signal=TERM --kill-after=30s -- <remaining> <command>`. There is NO
helper file, NO sentinel, NO skip path and NO aggregate summary: each step
always runs its command and self-reports "completed" or "budget exhausted"
into `$GITHUB_STEP_SUMMARY`. The advisory decision is a **rendered literal**
(`${{ github.event_name == 'workflow_dispatch' }}`)
inside each step's own script, so `$GITHUB_ENV` cannot override it. Advisory =
`workflow_dispatch` only for both jobs: exit **124 only** emits
`::warning::` and ends that step green (incomplete, not failed);
`quality-and-test` is fail-closed on `push`/`pull_request` (exit 1). **137/143
and every other nonzero are named real failures on ALL events.** GNU timeout
9.4 probe: `timeout --signal=TERM --kill-after=30s 1 bash -c 'trap "" TERM;
sleep 60'` → **137** after 31 s; without the TERM trap → **124** after 1 s. The
clamp makes `timeout 0`/-N impossible (max 1800 s, min 1 s). **Accepted
residual:** a forged `CI_BUDGET_START` is clamped to 1–1800 s, so it can
lengthen a late step but can never skip a gate, hide a failure, or flip the
advisory decision (which is a rendered literal). A green advisory manual run
can be truncated at the 30-minute soft budget; the run page's warning
annotations and the job summary are the authoritative record — a green check
alone does not mean every step completed. Both jobs have hard
`timeout-minutes: 45` (1800 s soft + 900 s = 15 min margin). `msrv`,
`supply-chain`, `windows-check`, `full-macos-test` (30 min) and
`full-perf-smoke` (60 min)
budgets are unchanged; the only `continue-on-error` remains `windows-check`.

The former `conformance` job was folded into `quality-and-test`: its suites
(`owl2_conformance_suite`, `owl2_conformance_extended_tests`,
`differential_parity_tests`, `parity_tests`, `imports_closure_tests`,
`swrl_reasoning_tests`) are workspace test targets and already run there.

Linux jobs install `build-essential cmake clang libclang-dev` because RocksDB
is compiled from source via Oxigraph (`sparql-store` default feature).
`--no-default-features` **is supported and tested**: the `quality-and-test`
job runs `cargo check --no-default-features` and
`cargo test --no-default-features --lib` (the lib suite is the documented
minimal subset — integration tests assume the default feature set).

## `release.yml` — binaries, GitHub Release, Docker build (no push)

Triggers on `v*` tag pushes (and manual dispatch with an optional `tag`
input). Only the default `GITHUB_TOKEN` is used (`contents: write` for the
release); no PAT and no container-registry auth — nothing is pushed to
ghcr.io.

| Job         | What it does                                                                 |
| ----------- | ---------------------------------------------------------------------------- |
| `meta`      | Resolves the release tag (push ref or dispatch input)                        |
| `build`     | Native `cargo build --release --locked --features server,sparql` for 4 targets: `x86_64-unknown-linux-gnu`, `x86_64-apple-darwin` (macos-15-intel), `aarch64-apple-darwin` (macos-15 arm64 — the `macos-14` label was retired on 2026-11-02 and must not be reintroduced), `x86_64-pc-windows-msvc`; packages `oxidowl-<tag>-<target>.tar.gz` (`.zip` on Windows) with binary + README + LICENSE and SHA-256 checksums |
| `release`   | Creates the GitHub Release via `softprops/action-gh-release@v2` with all artifacts and auto-generated notes |
| `docker`    | Builds the `linux/amd64` image to validate the Dockerfile; **never pushes** (arm64 would need QEMU emulation for the RocksDB source build). Publishing is a manual owner action |

crates.io publishing is deliberately **commented out** in `release.yml`;
`cargo publish` is permanent, so it must stay a manual step (needs a
`CARGO_REGISTRY_TOKEN` secret if ever automated).

## `kani.yml` — Kani formal verification (two tiers)

Separate workflow, read-only (`contents: read`), no secrets. Existing
workflows are untouched. Full documentation, exact bounds and limitations:
`src/proofs/README.md`.

| Job         | Trigger             | What it does |
| ----------- | ------------------- | ------------ |
| `kani-fast` | `workflow_dispatch` only (manual smoke — **no Kani on PRs**: the cold verification build cannot fit the 30-min PR tier, accepted per the 2026-12-06 CI audit) | Smoke tier: installs pinned `kani-verifier 0.65.0` (`cargo install --locked … --version` + `cargo kani setup`) and executes only the **5 harnesses in `.github/kani/smoke.txt`** (2 EL rules + 1 ALC rule + 1 blocking + 1 structural), one 180 s deadline per harness, in-step budget 15 min, **job cap 30 min**; `cargo kani list` still compile-checks **all 128 harnesses (103 structural + 25 symbolic)** and the job fail-closes if any `smoke.txt` **or** `fast.txt` (**53** = 41 structural + 12 bounded-symbolic) entry disappeared |
| `kani-full` | `workflow_dispatch` only (one-shot, never scheduled) | Re-discovers every harness with `cargo kani list` (warns once, shard 0, on drift vs `.github/kani/full.txt`, **128 entries = 103 structural + 25 symbolic**), then **5 shards** via a cost-aware deterministic greedy assignment from documented upper-bound weights (440/215/286/93/175/121/95 s for the named heavy proofs — `sound_construction` re-derived 2026-12-14 from 385.55 s local at `unwind(45)`; other symbolic 180 s, structural 37 s): loads 1698/1698/1707/1696/1677 s, counts 25/26/26/25/26 = 128; worst shard 2 = 1707 s = 42.1 % of the 4050 s in-step budget at 1×, 84.3 % at 2× (4 shards failed the 50 % gate at 52.7 %). Each harness runs with a 600 s deadline (justified by the re-derived 440 s upper bound, 1.36× headroom), **4050 s in-step budget, 90 min job cap** — this tier is where `fast.txt` (53) is *executed* |

Both tiers additionally run every harness in its own session/process group:
on expiry the watchdog `kill -TERM -- -PGID` then `kill -KILL`s the whole tree
and sweeps exact-name `cbmc`/`kani-compiler`/`cargo-kani` stragglers, so no
orphan can starve the runner or force a false timeout on the next harness. A
`ulimit -v 12582912` (12 GiB) per harness bounds virtual memory (measured peak
RSS ≤ 8.67 GiB; ~4 GiB of the 16 GiB runner left for the agent), and exceeding
it is a normal fail of that named harness.

Both jobs are fail-closed — a counterexample, a timeout or an incomplete run
fails the job (no error-tolerance settings). Both cache `~/.kani` (Kani/CBMC
bundle, ~300 MB) and the cargo registry. `target/kani` is **deliberately not
cached**: it measured 11 GB locally against GitHub's 10 GB per-repository cache
quota, so it would not fit and would evict every other entry — verification
artifacts are rebuilt each run instead (`CARGO_INCREMENTAL=0`).
Actions are SHA-pinned per F14 (`actions/checkout@11d5960…` v4.4.0,
`actions/cache@0057852…` v4.3.0); `dtolnay/rust-toolchain@stable` keeps a
channel ref on purpose (the ref *is* the toolchain selector) and is only used
to `cargo install` the pinned verifier — verification builds use Kani's own
pinned nightly toolchain.

Harness lists (one name per line, `#` comments ignored):
`.github/kani/fast.txt` (curated — add cheap/structural harnesses here) and
`.github/kani/full.txt` (snapshot — regenerate with `cargo kani list`).
