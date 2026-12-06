# GitHub Actions workflows

Three workflows, each using **only the default `GITHUB_TOKEN`** — no PAT or
other repository secrets are required.

## `ci.yml` — continuous integration

Runs on pushes to `main`/`master`/`dev`/`develop`, on pull requests, and on
manual dispatch. Never runs on tags (releases own tags).

| Job          | Runner             | What it does                                              |
| ------------ | ------------------ | --------------------------------------------------------- |
| `fmt`        | ubuntu-latest      | `cargo fmt --all -- --check`                              |
| `clippy`     | ubuntu-latest      | `cargo clippy --lib --bins -- -D warnings` + `--tests`    |
| `test`       | ubuntu + macos     | `cargo test --workspace --no-fail-fast` (matrix, no fail-fast) |
| `windows-check` | windows-latest   | `cargo check --workspace` (best-effort, RocksDB/MSVC)     |
| `conformance`| ubuntu-latest      | OWL2 conformance, parity, imports-closure and SWRL suites |
| `features`   | ubuntu-latest      | `cargo check` for default / server,sparql / ml / profiling / all-features + `cargo doc` |
| `msrv`       | ubuntu-latest      | `cargo check --workspace` **and** `--features server,sparql` on Rust 1.88 (MSRV; no `--all-features` — candle needs newer) |

Linux jobs install `build-essential cmake clang libclang-dev` because RocksDB
is compiled from source via Oxigraph (`sparql-store` default feature).
`--no-default-features` is known-broken and intentionally not tested.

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
[`docs/KANI.md`](../../docs/KANI.md).

| Job         | Trigger             | What it does |
| ----------- | ------------------- | ------------ |
| `kani-fast` | `push` (main/master/dev/develop), `pull_request`, `workflow_dispatch` | Installs pinned `kani-verifier 0.65.0` (`cargo install --locked … --version` + `cargo kani setup`), runs the curated structural list `.github/kani/fast.txt` (41 harnesses), one `timeout 180` per harness, in-step budget 45 min, job cap 60 min; `cargo kani list` doubles as the compile check for **all** 103 harnesses and every `fast.txt` entry must exist |
| `kani-full` | nightly `17 3 * * *` UTC, `workflow_dispatch` | Re-discovers every harness with `cargo kani list` (warns on drift vs the tracked snapshot `.github/kani/full.txt`, 103 entries) and runs each with `timeout 600`, in-step budget 270 min, job cap 300 min |

Both jobs are fail-closed — a counterexample, a timeout or an incomplete run
fails the job (no error-tolerance settings). Both cache `~/.kani` (Kani/CBMC
bundle), `target/kani` (verification artifacts) and the cargo registry.
Actions are SHA-pinned per F14 (`actions/checkout@11d5960…` v4.4.0,
`actions/cache@0057852…` v4.3.0); `dtolnay/rust-toolchain@stable` keeps a
channel ref on purpose (the ref *is* the toolchain selector) and is only used
to `cargo install` the pinned verifier — verification builds use Kani's own
pinned nightly toolchain.

Harness lists (one name per line, `#` comments ignored):
`.github/kani/fast.txt` (curated — add cheap/structural harnesses here) and
`.github/kani/full.txt` (snapshot — regenerate with `cargo kani list`, see
`docs/KANI.md` §6).
