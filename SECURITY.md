# Security Policy

## Supported versions

The current release line only — **4.0.0** (current release **4.0.0**, see
`Cargo.toml`). Older lines receive no security backports.

## Reporting a vulnerability

Use **GitHub private vulnerability reporting** on this repository
(Security Advisories → *Report a vulnerability*). This is a placeholder channel:
no email address is published by design — the maintainer must wire in a
preferred private channel before any public release. **Do not open a public
issue** for an exploitable vulnerability.

## Security posture and defaults

### Servers (REST / OWLlink / SPARQL — opt-in `server` feature)

- Servers bind **`127.0.0.1` by default**.
- A **non-loopback bind fails closed** unless `OXIDOWL_AUTH_TOKEN` is set:
  the bind address is validated before any listener starts
  (`ensure_bind_is_safe`, `src/server/guards.rs`).
- When `OXIDOWL_AUTH_TOKEN` is set, **every route of all three servers**
  (including `GET /api/v1/health`) requires `Authorization: Bearer <token>`;
  token comparison is constant-time (`constant_time_eq`).
- **CORS is an explicit origin allowlist** (`OXIDOWL_ALLOWED_ORIGINS`,
  comma-separated) — never `*` (the wildcard is rejected at parse time); a
  granted origin still needs the bearer token to act.

### Metrics endpoint

The optional top-level `GET /metrics` (enabled with the `metrics` feature; the
`server` feature implies it) sits inside the **same authentication filter as
every other route**. With `OXIDOWL_AUTH_TOKEN` set, unauthenticated probes get
`401`, including when the endpoint is disabled — there is no endpoint-existence
oracle; with no token, auth is a no-op and the default bind is loopback
(`127.0.0.1`). A non-loopback bind **refuses to start** without a token. The
metrics carry **no user data**: label keys and values come from a fixed,
compiled-in vocabulary, so no IRI, file path, class/individual name or error
message can appear on the wire. The optional Prometheus textfile is
**operator-controlled**: `--metrics-file <PATH>` or `[observability]
textfile_path` writes an atomically renamed `0644` file on POSIX (no atomicity
claim on Windows) into a directory the operator chooses. As with the other
routes, deploy behind a TLS-terminating reverse proxy for remote scraping.

### Ontology loading

- **Remote `owl:imports` are denied by default** (`allow_remote_imports =
  false`). When explicitly enabled:
  - **scheme allowlist** (`http`/`https` only, configurable);
  - **address blocking**: private / link-local / loopback / CGNAT `100.64/10` /
    NAT64 `64:ff9b::/96` / site-local `fec0::/10` / `0.0.0.0/8` and other
    reserved ranges (9 IPv4 + 6 IPv6 prefixes; default-deny outside `2000::/3`);
  - **DNS pinning**: each hop resolves once, every resolved address is
    validated and pinned into the client (`resolve_and_pin`) — closes the
    DNS-rebinding TOCTOU;
  - **redirect revalidation** on every hop, with a redirect budget
    (`import_max_redirects`, default 3);
  - **timeouts and streaming size caps** (`import_timeout_secs` default 30 s,
    `import_max_bytes` default 16 MiB — the body is never buffered past the
    limit).
- JSON-LD remote `@context` fetching is **off by default**
  (`remote_contexts = false`); when enabled it uses the same guarded fetch
  (10 s / 5 MiB caps).
- **Local (`file://` / relative) imports are local trust by default**: a
  document's `owl:imports` may name any path the process can read — correct
  for local CLI use where the operator controls the files. Optional
  **`[import] local_root` confinement** (**F8, implemented** 2026-12-02): when
  set, every local import path is canonicalized and must live under that root
  (fail-closed on a missing/unreadable root); default `None` = local trust.

### Supply chain

- CI runs **`cargo deny check advisories bans licenses sources`**
  (pinned cargo-deny 0.20.2, fresh advisory database, fail-closed job — no
  `continue-on-error`) on **four feature graphs**: default,
  `runtime-monitoring`, `server` (the shipped release graph — `sparql-store`
  is in `default`) and `all-features`, each linted through its own
  `cargo metadata --locked --format-version 1` graph via `--metadata-path`;
  the `all-features` step additionally denies
  `license-exception-not-encountered`. Two **scoped, crate-and-licence**
  exceptions exist, both for opt-in features absent from the release graph:
  `inferno` under `CDDL-1.0` (opt-in `profiling`) and `libbz2-rs-sys` under
  `bzip2-1.0.6` (opt-in `zip-imports`). Re-review these exceptions and all
  time-boxed ignores on **2027-03-31**. Yanked crates are still rejected —
  `yanked = "deny"` is unchanged — and advisories are fixed by upgrading
  dependencies, never by widening allow-lists.
- Acknowledged advisories are ignored only with an **ID-scoped reason and a
  time box**: quick-xml (fix blocked behind horned-owl/oxrdfxml),
  `chrono`, and other unmaintained transitive
  crates — each entry carries `EXPIRY: 2027-03-31` plus a removal condition.
  **Re-review all ignores on 2027-03-31** (6 ignores remain after the F13
  migration removed the `im`/`sized-chunks`/`bitmaps` entries).
- **`im` → `imbl 7.0.2` migration is complete (ISSUE F13, closed
  2026-12-06)** — the `im`/`sized-chunks`/`bitmaps` advisory ignores were
  deleted with the migration (6 ignores remain, all under the expiry
  calendar). Tracked: the advisory-ignore expiry calendar (ISSUE F14).
- **Advisories are fixed by upgrading, not by ignoring (2026-12-07)**:
  `serde_json` **1.0.151 → 1.0.157** closes **RUSTSEC-2026-0649**
  (`RawValue` deserialization skips validation) and **RUSTSEC-2026-0650**
  (Value parsing stack overflow), both fixed in ≥ 1.0.157. The `Cargo.lock`
  diff is **2 lines** (version + checksum), the `imbl` tree and feature
  wiring are untouched, **no `deny.toml` ignore was added** — `deny.toml` is
  byte-identical (**6** RUSTSEC ignores, each `EXPIRY: 2027-03-31`, **0**
  `unused-ignored-advisory`) — and `cargo deny check advisories bans
  licenses sources` → **exit 0**. Full re-gate after the upgrade: workspace
  **3 202 passed / 0 failed / 14 ignored**, W3C **532/532**, fmt + clippy
  debug/release clean, release build green.
- **Version-coupling tripwire (F-2, closed 2026-12-07)**: the RDF/XML
  entity-expansion guard must parse DOCTYPE declarations with the **same
  `quick-xml` build `oxrdfxml` uses**, otherwise its extent semantics would
  silently drift from `ox`'s. The guard therefore depends on the renamed
  direct dependency **`quick-xml-037 = "=0.37.5"`** — the exact version
  `oxrdfxml` is built against (**adds no new version; +1 lock edge**) — and
  replays oxrdfxml's declaration semantics: the exact `Event::DocType`
  extent, **1 MiB per declaration, 2× input, cycle and 64-chain caps**. All
  six historical bypass classes (duplicate declarations, parameter entity,
  comment-anchored DOCTYPE, comment `]`, lone `]`, CDATA) are rejected
  **before `ox` runs**, while legitimate DOCTYPE/ENTITY still parses; a
  **CI tripwire** asserts the guard and `oxrdfxml` share one quick-xml build
  and **fails the run on divergence**. Evidence: `parser_hardening_tests`
  **19/0**.
- **GitHub Actions are pinned to full commit SHAs** in
  `.github/workflows/**`, each with a trailing human-readable version
  comment (Dependabot style), so a mutable major tag (`v4`, `v2`, …) can
  never be silently re-pointed under a release build. The single
  documented exception is **`dtolnay/rust-toolchain`**, which keeps a
  version/channel ref (`1.100.0`, `1.88`, `stable`) on purpose: for that
  action the ref *is* the Rust toolchain selector, not an action release
  tag — pinning it to a SHA would obscure which toolchain is installed.
  Bumping a pinned action means changing the SHA and its comment together.

### Transport and query limits

- **Plain HTTP by default — deploy behind a TLS-terminating reverse proxy.**
  Non-loopback deployments must also set `OXIDOWL_AUTH_TOKEN`.
- **SPARQL**: query timeout (default 10 s, `OXIDOWL_SPARQL_QUERY_TIMEOUT_SECS`)
  and result row cap (default 10 000, `OXIDOWL_SPARQL_MAX_ROWS`).
- **Request bodies** are capped (default 50 MiB, 30 s request timeout);
  OWLlink XML nesting depth is capped (64).

## Environment variables

| Variable | Default | Effect |
|---|---|---|
| `OXIDOWL_AUTH_TOKEN` | unset | unset → loopback-only binds; **required for any non-loopback bind** and enables bearer auth on all server routes |
| `OXIDOWL_ALLOWED_ORIGINS` | unset (no cross-origin grants) | comma-separated CORS origin allowlist — never `*` |
| `OXIDOWL_SPARQL_QUERY_TIMEOUT_SECS` | `10` | SPARQL query timeout |
| `OXIDOWL_SPARQL_MAX_ROWS` | `10000` | SPARQL result row cap |
| `OXIDOWL_HYPER` | unset (= traditional) | `1`/`true` opts into the experimental hypertableau engine; unset/`0`/`false` = traditional (correctness-first default, 2026-12-01) |

## Audit trail and open items

- Final verdict: **PASS WITH HARDENING NOTES — release-ready, zero Medium+,
  no open findings (2026-12-07)** — the single remaining note (the F-2
  version-coupling tripwire) is implemented and tested
  (`wiki/qa/security/oxidowl-security-final-2026-12-02.md`, internal), with
  the earlier re-audits under `wiki/qa/security/` (internal).
- **2026-12-07 hardening wave — no open findings:** **F-1** RDF-star
  quoted-triple nesting capped at 64 in N-Triples/Turtle and on the write
  side (crash input `<<` × 2000 now returns `Err`); **F-2** entity-expansion
  guard on the exact `quick-xml 0.37.5` `Event::DocType` extent +
  version-coupling tripwire (see Supply chain above); **F-3**
  `max_real_tableau_time_ms = 0` (documented unlimited) uses `checked_add`
  (`None` = no deadline) with `ReasonerConfig::validate()` and regression
  `unlimited_real_tableau_budget_does_not_panic_classify`; nits **N-1**
  (SHA guard compacts whitespace — `-  uses:`/`uses :` counted and
  rejected), **N-2** (JSON-LD reifying decode indexed O(N)), **N-3**
  (`release.yml` least privilege: `contents: read` workflow-level, `write`
  on the `release` job only), **N-4** (JSON-LD `strict_rdf11_mode`). Gates:
  W3C **532/532**, full workspace **3 224 / 0 / 14**,
  `parser_hardening_tests` **19/0**, `cargo deny` exit 0 (6 time-boxed
  ignores, 2027-03-31), fmt + clippy debug/release clean, `--no-default-features`
  **836/0/0**.
- **2026-12-07:** `serde_json` **1.0.151 → 1.0.157** for
  **RUSTSEC-2026-0649/0650** — fixed by dependency upgrade, **no new ignore**
  (still 6, all under 2027-03-31); `cargo deny` exit 0, full re-gate green
  (workspace 3 202 / 0 / 14, W3C 532/532).
- Remaining tracked items in `ISSUE.md`: **F14**
  (action SHA pinning — **implemented 2026-12-03** — plus ignore-expiry
  calendar for the **6 remaining ignores**), under the **2027-03-31** review calendar. **F13 (`im` → `imbl 7.0.2`) is closed (2026-12-06)** —
  the im/sized-chunks/bitmaps advisories were removed with the migration. **F10** (low/info hardening) is formally
  **accepted**; **F31** docs are implemented with two trivial source-comment
  items left.
