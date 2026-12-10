# Monitoring experiments

Measurement harness (test scripts only: no `src/`, no Rust tests, no Cargo
changes, no `.github/` edits). All HTTP traffic is to `127.0.0.1` on a free
port; every subprocess is time-bounded; the server and temporary files are
removed on `EXIT`/`INT`/`TERM`.

## What each experiment measures

| ID | CSV | Measurement |
|----|-----|-------------|
| A | `overhead_textfile.csv` | Classification wall time on **three fixtures** (`ontologies-test/simple_test.owl` small, `ontologies-test/greenhouse.ofn` medium, `ontologies-test/ore_ont_10009.owl` larger, ~0.67 s baseline) with the **same feature-on release binary** in modes `obs-off`, `metrics-only` (`[observability] enabled = true` + `[observability.runtime_monitoring] enabled = false`), `metrics+monitor-no-file`, `metrics+monitor-file` (`--metrics-file`), plus `default-binary` as a separate labelled reference (different feature set; excluded from the comparison). One uncounted warm-up per fixture/mode, then `--reps` counted runs. `fixture,mode,run,elapsed_s,peak_rss_mb`; RSS from a portable `getrusage(RUSAGE_CHILDREN)` parser, blank when unavailable. |
| B | `fail_open_latency.csv` | Each hostile spec × `--reps`, 30 s timeout: `spec,run,exit_code,elapsed_s,stderr_lines,aborted` (`aborted` = 134/SIGABRT). |
| C | `scrape_latency.csv` | 100 sequential + 10 batches of 20 concurrent `GET /metrics`: `phase,request,status,elapsed_ms,bytes`. |
| D | `process_series.csv` | Scrape `/metrics` every second for `--duration` s while `GET /api/v1/health` + `/api/v1/status` run at ~5 Hz: `t_s,cpu_s,rss_mb,health_status`. |
| E | `monitor_drops.csv` | External loadgen crate under `$OUT/loadgen`, capacities `{8, 4096, 65536}`, events `{1k, 10k, 100k, 200k, 1M}`. `mode,capacity,events,drops,elapsed_ms,notes`. Two clearly-labelled modes: **`detached-nondraining`** (public `detached_sink_for_tests(capacity)` — a non-draining sink with no consumer thread, so drops reflect producer `try_send` backpressure only and are an **upper bound**) and **`live-consumer`** (the real monitor thread from public `start()` with a no-trigger spec drains the queue). If a mode cannot be built/run it is marked `SKIPPED` in `notes`. |
| F | `fail_open_warning_visibility.csv` | Each hostile spec at default verbosity and with `-v`: `spec,mode,stderr_lines,exit_code`. |
| G | `spec_variance.csv` | Ten valid specs from `../fixtures/specs/` × `--reps`, measured in an external `$OUT/specbench` crate that starts a real monitor with `monitor::start()`, feeds a fixed 10-event sequence via `MonitorSink::emit()` and reads `MonitorStats::total_violations`: `spec,rep,setup_ms,feed_ms,violations,ok`. Invalid `bad_*.rtlola` specs are recorded separately by smoke checks G/H. |

### Methodology notes

- **A separates the two costs and isolates them from binaries.** All four
  observed modes run the *same* `server,runtime-monitoring` release binary:
  `obs-off` (temp `[observability] enabled = false`), `metrics-only` (metrics
  enabled, `[observability.runtime_monitoring] enabled = false`), and
  `metrics+monitor-{no-file,file}` (both enabled). `default-binary` is a
  clearly-labelled reference with a different feature set and startup cost; it
  is excluded from the derived `fixed cost (ms) = obs-on − obs-off` and the
  `metrics-only %` / `metrics+monitor %`. Each fixture/mode gets one uncounted
  warm-up. Three run lengths are reported: the ~20 ms small run is
  **startup-dominated**, the medium run is intermediate, and the ~0.67 s
  `ore_ont_10009.owl` run gives the **steady-state** percentage (the same fixed
  per-process cost amortized). No `ontologies-test` fixture lands in 1–5 s; the
  8/13/15 MB ORE files exceed 30 s, so 10009 is the largest under 5 s.
- **G uses the public event-feeding seam.** No production API was added:
  `monitor::start()` yields a `MonitorSink`, and `MonitorSink::emit()` feeds
  synthetic events to the real interpreter thread. The same path is used by
  `tests/f49_monitor_specs_tests.rs`; custom triggers always resolve to the
  frozen `rule="custom"` label, while the built-in spec uses its five static
  message-to-label mappings. `spec_time_window.rtlola` uses `over_discrete`
  because rtlola-interpreter 0.12 rejects `over_time` in offline mode.
- **E states what it measures.** The `detached-nondraining` sink is deliberately
  never drained: its drops quantify bounded-channel `try_send` backpressure at
  the producer and are an **upper bound**, not the behaviour of a live monitor
  consumer. The `live-consumer` mode uses the public `start()` entry point with
  a no-trigger spec, so an actual monitor thread drains the queue while events
  are emitted. Both are labelled in the CSV (`mode` + `notes` columns), in the
  plot title/annotation and in `summary.md`.

The runner **first executes `../run_monitoring_smoke.sh`** and exits non-zero
if it fails, unless `--skip-smoke` is given. The smoke is invoked with
`--skip-build --binary <metrics-binary>` and
`MONITOR_FEATURE_OFF_BINARY=<default-binary>` (the default-feature build has no
observability flags, so check J passes).

## How to run

From the repository root:

```bash
# Build release binaries + smoke gate + experiments + plots (default reps=5,
# duration=15):
bash tests/monitoring/experiments/run_experiments.sh

# Verification settings used in the report (3 repetitions, 10 s series):
bash tests/monitoring/experiments/run_experiments.sh --reps 3 --duration 10

# Reuse already-built binaries in OUT/bin and skip the smoke gate:
bash tests/monitoring/experiments/run_experiments.sh --skip-build --skip-smoke \
  --out target/monitoring-experiments --reps 3 --duration 10

# Plot CSVs again (PNG + PDF), PNG only, or missing-dependency path:
python3 tests/monitoring/experiments/plot_results.py --out target/monitoring-experiments
python3 tests/monitoring/experiments/plot_results.py --out <dir> --formats png
python3 tests/monitoring/experiments/plot_results.py --out <dir> --no-plots
```

Options: `--binary PATH`, `--skip-build`, `--out DIR`, `--reps N`,
`--duration S`, `--skip-smoke`, `--help`.

The two release builds are `--release --features server,runtime-monitoring
--bin oxidowl` (metrics) and plain `--release --bin oxidowl` (default features,
no metrics). `target/` is gitignored, so artifacts stay out of git. The loadgen
crate reuses `$REPO_ROOT/target` and builds with `--offline`.

## Outputs

All artifacts go to `--out` (default `target/monitoring-experiments/`):

- seven CSVs above (header + data; comment lines record measurement method /
  SKIPPED reasons),
- `overhead.png/.pdf`, `fail_open_latency.png/.pdf`, `scrape_latency.png/.pdf`,
  `process_series.png/.pdf`, `monitor_drops.png/.pdf`, `warning_visibility.png/.pdf`,
  `spec_variance.png/.pdf` — publication style (DejaVu Sans 10–11 pt, light grid,
  no top/right spines, Okabe-Ito palette, error bars, n annotations), PNG 300 dpi
  and vector PDF, `bbox_inches='tight'`,
- `commands.log`: the exact command for every measurement,
- `smoke.log`: the correctness-smoke output,
- `summary.md`: medians/p95s, exit-code table, drop rates, fixed costs, a
  *Figures* section mapping each figure to its CSV and command, exact commands.

`plot_results.py` uses matplotlib only (Agg backend) with deterministic
filenames and titles. If matplotlib is missing it prints
`python3 -m pip install matplotlib` and still succeeds, leaving CSVs intact.

## Expected runtime

- First run with both release builds: roughly 6–10 minutes (dominated by
  compilation; the builds are cached afterwards).
- `--skip-build` with `--reps 5 --duration 15`: about 1–2 minutes plus the
  smoke gate (~15 s) and the offline loadgen build (~30 s).
- `--reps 3 --duration 10`: noticeably faster; experiment D is exactly
  `--duration` seconds.

Exit code: `0` when all experiments completed (including a documented E
`SKIPPED`), non-zero on a smoke-gate failure, a missing binary in
`--skip-build` mode, or a server that fails to start.
