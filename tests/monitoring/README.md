# Monitoring verification harness

This directory contains **test scripts only**. Nothing here is production code;
none of it edits `src/`, `tests/`-Rust, `Cargo.toml`, migrations or `.github/`.
All network access is to `127.0.0.1` on an automatically chosen free port.

## What it verifies

`run_monitoring_smoke.sh` runs checks **A–L**, each reported as `PASS <check>`
or `FAIL <check>` (a failure line includes the exact command and the observed
output):

| Check | Assertion |
|-------|-----------|
| A | `cargo build --features server,runtime-monitoring` (or `--binary`), SHA-256 recorded |
| B | Server on a free loopback port, no token: `GET /api/v1/health`, `GET /api/v1/status` → 200 valid JSON |
| C | `GET /metrics` → 200, exact `Content-Type`/`X-Content-Type-Options`, body starts `#`, **30 families** via `verify_metrics.py`, `oxidowl_build_info{version=…} 1`, process RSS > 0 |
| D | With `OXIDOWL_AUTH_TOKEN`: no header → 401, wrong Bearer → 401, correct → 200; `HEAD` → 401; `OPTIONS` preflight → no metrics body |
| E | `[observability] endpoint_enabled = false`: 404 without token, 401 unauthenticated with token |
| F | `-c -f functional … --metrics-file …`: exit 0, verifier passes, `classification_runs_total` present, no `.tmp` leftovers |
| G | Each hostile spec: exit 0, **exactly one** stderr line `warning: runtime monitoring disabled:`, no abort, normal verdict on stdout |
| H | Same specs with `--no-runtime-monitoring`: exit 0, no diagnostic |
| I | Valid custom spec: violations family present, no spec string leaked as a label |
| J | Feature-off binary has no `--metrics-file`/`--monitor-spec`/`--no-runtime-monitoring` in `--help` |
| K | 20 parallel `GET /metrics`: all 200, identical bodies modulo numeric values, server healthy afterwards |
| L | Server killed, no stray PIDs, no `.tmp` leftovers |

`verify_metrics.py` independently pins the frozen contract: the **exact 30
families** (1 `build_info`, 2 monitor, 6 ontology, 3 process, 18 reasoner — the
code's `FAMILY_TABLE`; the brief's "17 reasoner" is off by one), one `# HELP`
and one `# TYPE` per family with the frozen text and type, `_total` on counters,
cumulative histogram buckets including `le="+Inf"` and the fixed 14-bucket
set, and a strict bounded-label allowlist (`version`, `engine`, `operation`,
`kind`, `rule`, `le`). IRIs, paths, auth headers, internal IDs (`F\d+`, `T\d+`,
`ADR-`, `§`, `backlog`, `sprint`, `ruling`) and ontology/individual-looking
names are rejected in names, HELP and label values. Exit 1 prints a precise
message such as `FAIL file: line 42: forbidden label key 'iri'`.

## Prerequisites

- Rust/Cargo (the repo's MSRV 1.88+), `python3`, `curl`, `shasum`, `/bin/bash`.
- No network beyond localhost. No third-party Python packages for the smoke.

## Exact commands

From the repository root:

```bash
# Full run (builds debug feature-on, then a --no-default-features binary for J)
bash tests/monitoring/run_monitoring_smoke.sh
bash tests/monitoring/run_monitoring_smoke.sh --verbose

# Fast run against an already-built binary (J needs a feature-off binary):
bash tests/monitoring/run_monitoring_smoke.sh --skip-build \
  --binary target/debug/oxidowl            # omit --port => auto free port

# Supply the feature-off binary explicitly in --skip-build mode:
MONITOR_FEATURE_OFF_BINARY=target/debug/oxidowl-no-default \
  bash tests/monitoring/run_monitoring_smoke.sh --skip-build \
  --binary target/debug/oxidowl

# Verifier on a saved exposition body / textfile:
python3 tests/monitoring/verify_metrics.py /path/to/metrics.prom
python3 tests/monitoring/verify_metrics.py /path/to/textfile.prom \
  --require-histogram-samples
cat /path/to/metrics.prom | python3 tests/monitoring/verify_metrics.py -
```

`--port N` pins a port; without it a free loopback port is chosen. `--verbose`
prints every command. `--binary PATH` skips the feature build for the main
binary. `--skip-build` skips all builds; then check J uses
`$MONITOR_FEATURE_OFF_BINARY` if set/executable, otherwise it fails with a
precise message.

## Exit codes

- Smoke: `0` = all checks A–L pass; `1` = at least one check failed; `2` = bad
  CLI option. Any failure exits non-zero. An `EXIT`/`INT`/`TERM` trap always
  kills the server and removes the temp directory.
- `verify_metrics.py`: `0` = valid frozen exposition; `1` = precise failure.

## Fixtures

`fixtures/bad_include.rtlola` (forbidden keyword), `bad_deep_ternary.rtlola`
(300 nested `if`), `bad_huge_window.rtlola` (`over_discrete: 1000000000`),
`bad_unicode_ops.rtlola` (5000 `∧`), `good_custom.rtlola` (valid spec whose
`op_kind > 0` trigger fires on CLI load/classify events), `ontology.ofn`
(tiny consistent ontology used for all batch runs).

## Experiments (separate suite)

See [`experiments/README.md`](experiments/README.md) for the measurement
runner (overhead, fail-open latency, scrape latency, process series, monitor
drops, warning visibility) and plotting.
