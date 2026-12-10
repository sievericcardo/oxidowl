# Observability — Prometheus metrics

OxidOWL can publish reasoning and process metrics in the Prometheus text format.
This lets an operator answer practical questions — is the server still answering
requests, are reasoning runs getting slower, how much memory is the process
using — without reading logs or instrumenting the caller.

Metrics are **opt-in**: they are compiled only with the `metrics` Cargo feature.
The `server` feature enables them automatically; the default build does not.
Collecting metrics does not change reasoning verdicts or hierarchy output. It is
not free, though: a fixed per-process cost dominates short runs, so the relative
cost falls as a run gets longer. See
[Overhead and overload behaviour](#overhead-and-overload-behaviour) for the
measurements and the reproduction harness.

This guide covers the server endpoint, the batch textfile exporter, every
published metric, and the limits you should know before building alerts.

## Quick start

### Server endpoint

Build with the server feature (which implies `metrics`) and start the REST
server. The default bind is `127.0.0.1`:

```bash
cargo build --release --features server
OXIDOWL_AUTH_TOKEN='a-long-random-token' \
  ./target/release/oxidowl --enable-server --server-bind 127.0.0.1 --server-port 8080 ontology.owl
```

`GET /metrics` is a **top-level** path on the same server and behind the same
authentication as the other routes:

```bash
# Without a token configured: loopback only, no Authorization header needed.
curl http://127.0.0.1:8080/metrics

# With OXIDOWL_AUTH_TOKEN configured: the bearer token is required.
curl -H "Authorization: Bearer a-long-random-token" http://127.0.0.1:8080/metrics
```

The response is `text/plain; version=0.0.4; charset=utf-8` with
`X-Content-Type-Options: nosniff`. A non-loopback bind (for example
`--server-bind 0.0.0.0`) **refuses to start** unless `OXIDOWL_AUTH_TOKEN` is
set. With a token configured, unauthenticated probes get `401` even when the
metrics endpoint has been disabled in the configuration; without a token, a
disabled endpoint returns `404`.

### Batch (one-shot CLI) runs

For command-line runs, write a Prometheus textfile after each command:

```bash
mkdir -p /var/lib/node_exporter/textfile_collector
oxidowl --metrics-file /var/lib/node_exporter/textfile_collector/oxidowl.prom \
  classification -i ontology.owl -o hierarchy.json
```

The file is written atomically on POSIX systems: a temporary file is created in
the **same directory**, flushed, and renamed over the target. A reader sees
either the complete old file or the complete new file, never a partial one.
If the parent directory does not exist, the command warns and continues
without writing a partial file. A failing reasoning command keeps its usual
exit code; metrics are still written. On Windows the rename replaces the file
but atomicity is **not claimed**.

## Configuration

Add an `[observability]` section to the reasoner configuration file. Every key
is optional; the section can be omitted entirely.

```toml
[observability]
enabled = true            # collect metrics at all (default: true)
endpoint_enabled = true   # register GET /metrics (default: true)
textfile_path = "/var/lib/node_exporter/textfile_collector/oxidowl.prom"  # default: none
```

| Key | Default | Meaning |
|---|---|---|
| `enabled` | `true` | Master switch. `false` installs no registry, no `GET /metrics` route and no textfile write. |
| `endpoint_enabled` | `true` | Registers the top-level `GET /metrics` route. Only meaningful when `enabled` is `true`; when `false` the route is absent (`404` with no token configured). |
| `textfile_path` | *unset* | Path of a Prometheus textfile. In server mode it is written at startup and graceful shutdown; in batch mode `--metrics-file` writes it after each command. |

Other switches that affect metrics:

| Setting | Effect |
|---|---|
| `--features metrics` | Compiles the metrics module. Nothing is wired into the server, but batch export via `--metrics-file` works. |
| `--features runtime-monitoring` | Compiles the optional runtime monitor and its two metric families; implies `metrics`. See [Runtime monitoring](#runtime-monitoring). |
| `--monitor-spec <PATH>` / `--no-runtime-monitoring` | Operator spec override and monitor disable switch; see [Runtime monitoring](#runtime-monitoring). |
| `--features server` | Implies `metrics` and adds the authenticated `GET /metrics` route. |
| `--metrics-file <PATH>` | Batch textfile target. An explicit flag overrides `[observability] enabled = false`. |
| `OXIDOWL_AUTH_TOKEN` | When set, enables bearer authentication on **all** server routes including `/metrics`; required for a non-loopback bind. When unset, server auth is a no-op and the bind must be loopback. |
| `[server] request_timeout` | Bounds a scrape like every other request; a scrape that outruns it fails rather than hanging the server. |

You still need a Prometheus scrape target or a `node_exporter` textfile
collector to actually collect the numbers — see below.

## Runtime monitoring

An optional runtime monitor can watch reasoner events while a command runs and
report rule violations as log warnings and metric samples. It is compiled only
with the `runtime-monitoring` Cargo feature (which implies `metrics` and is not
in the default build). Without the feature there is no monitor thread, no event
channel and no extra work on the reasoning path. Enabling it does not change
reasoning verdicts or hierarchy output: the W3C OWL 2 DL corpus scores
**532/532** with a feature-enabled release binary, byte-identical to a run with
monitoring off.

### Enabling and configuring

```toml
[observability.runtime_monitoring]
enabled = true
spec_path = "/etc/oxidowl/monitor.rtlola"   # optional; omit for the built-in spec
```

| Setting | Default | Meaning |
|---|---|---|
| `enabled` | `true` | Runs the monitor when the feature is compiled in. Set `false` to keep the monitor thread off. |
| `spec_path` | *unset* | Path to an operator spec, read as text with a bounded read. Unset uses the built-in spec. |
| `--monitor-spec <PATH>` | — | Command-line override that also enables monitoring. |
| `--no-runtime-monitoring` | — | Disables monitoring; authoritative over the config and the spec flag in either flag order. |

### Events and built-in rules

Events are small and bounded — no ontology text crosses the channel. An
operation end carries the operation kind, its duration in milliseconds and a
success flag or bounded error kind; the other events are a resident-memory
sample and a consistency verdict. They travel over a bounded channel of 4096
slots: a full channel drops the event, increments
`oxidowl_monitor_events_dropped_total` and warns once rather than blocking a
verdict. The interpreter is owned by a dedicated thread with a 16 MiB stack;
the spec is parsed exactly once, on the calling thread.

| Rule (metric label `rule`) | Condition |
|---|---|
| `slow_operation` | A boundary operation took longer than 1000 ms. |
| `error_burst` | More than two failures among the last ten events. |
| `high_memory` | A memory sample exceeded 1 GiB. |
| `inconsistency` | A consistency result was inconsistent. |
| `missed_success` | A failure occurred within the last ten events with no success after it. |

Violations increment `oxidowl_monitor_violations_total` and emit one
rate-limited warning. Built-in rules use the static labels above. A rule from an
operator spec is reported as `rule="custom"`; the operator's own rule name
appears only in the log, never in a metric label.

### Operator spec limits

An operator spec is untrusted input. These limits are checked in the text
**before** it is parsed; the window scan follows the spec grammar, so whitespace
or comments around a window bound cannot bypass it, and every occurrence is
checked.

| Limit | Value |
|---|---|
| File size | 256 KiB |
| Delimiter nesting depth | 32 |
| `if` expressions | 128 |
| Tokens | 2000 (each non-ASCII character outside strings counts as one token) |
| `over_discrete` / `over_time` window bound | at most 10000 |
| `include` | not allowed |

A spec that exceeds a limit, cannot be read or is malformed disables the
monitor, logs one warning and lets the reasoning command finish with its normal
verdict — fail-open behaviour.

**Residual limits.** Fail-open is precise, not absolute: a panic inside the
upstream spec parser or lowering under a `panic = "abort"` release profile
cannot be caught and still aborts the process; the text limits above are the
mitigation. They are a whitelist tied to this version of the spec engine:
**any engine upgrade requires re-running the adversarial probe matrix**. The
limits are fixed, not configurable; a legitimate non-ASCII identifier consumes
roughly one token per character. The dropped-event counter emits no numeric
sample until the first drop. Quiet mode suppresses the fail-open warning, and
at some verbosity levels that warning is one log record spanning several
physical lines. At default verbosity, monitor failure diagnostics are printed to
**stderr**; `-c` and `-k` runs are quiet for ordinary logging, but this
diagnostic is the exception and is still emitted. Failures after monitoring has
started (thread setup or evaluation) are logged through `tracing` and, like all
non-error diagnostics, are suppressed by the implicit quiet of `-c`/`-k`; they
never affect the reasoning result.

## Overhead and overload behaviour

### Measured overhead

Instrumentation adds a **fixed per-process cost** — installing the registry, and
with runtime monitoring enabled, starting the monitor thread and parsing the
spec. That fixed cost is amortised over reasoning work, so the *relative*
overhead falls as a run gets longer. Deltas below are against observability
**off**, on the same feature-on binary in every mode (one uncounted warm-up,
three counted runs, release profile):

| Fixture (baseline) | Metrics only (registry) | Metrics + runtime monitor |
|---|---|---|
| `simple_test.owl` (~25 ms) | −13.4 ms (noise) | +116 ms (startup-dominated, +447 %) |
| `greenhouse.ofn` (~0.32 s) | −36 ms (noise) | +66.4 ms (+20.7 %) |
| `ore_ont_10009.owl` (~0.61 s) | +9.1 ms (+1.5 %) | +42.4 ms (+6.9 %) |

**Conclusion — on the measured fixtures only.** The two columns make the split
explicit: the metrics registry is the small steady-state component, while
starting the monitor thread and parsing the spec add a further **~33 ms fixed
(~5.4 percentage points)** — a per-process charge that dominates short runs.
The negative metrics-only deltas on the two short fixtures are **measurement
noise, not speedups**. The blanket "≤2 %" claim was unconditional and is
superseded: because the cost is fixed, relative overhead falls as runs get
longer, so do not extrapolate a universal percentage from any single row.

Reproduce the numbers with the harness in [`tests/monitoring/`](../tests/monitoring/):
the smoke gate (checks A–L), the contract verifier, the six experiments and
their plots. [`experiments/README.md`](../tests/monitoring/experiments/README.md)
gives the exact commands; artifacts land in `target/monitoring-experiments/`.

### Overload behaviour

Runtime monitoring pushes events into a **bounded channel**. When a burst
saturates it, events are **dropped** rather than blocking a reasoning verdict;
the counter `oxidowl_monitor_events_dropped_total` is the signal to watch (it
has no numeric series until the first drop). In the synthetic flood experiment a
live monitor consumer drains 1,000 events with **0 drops**; beyond that the
producer outruns the consumer and the live-consumer mode records **92–94 % drops**
at 100,000 events and above. The separate **detached-sink** mode measures an
undrained channel (producer backpressure only); its higher drop figures are an
**upper bound**, not an operational drop rate. Hostile specs in the same harness
were **12/12** exit 0 with no abort.

## Metric families

There are **30 frozen families**. Names, types, label keys and their fixed label
values are a public contract. `HELP` text may change; changing histogram bucket
boundaries is a breaking change. All values use base units (seconds, bytes,
counts) — no scaling suffixes.

Families marked **projected** are written at scrape time as absolute values
taken from the reasoner's cumulative statistics; they are never incremented by
a counter call. Families marked **instrumented** are recorded when the event
happens. A family is never both.

### Counters (`_total`)

| Family | Type | Labels | Unit | Meaning | Source |
|---|---|---|---|---|---|
| `oxidowl_reasoner_consistency_checks_total` | counter | — | checks | Consistency checks performed. | projected at scrape |
| `oxidowl_reasoner_satisfiability_checks_total` | counter | — | checks | Satisfiability checks performed. | projected at scrape |
| `oxidowl_reasoner_subsumption_checks_total` | counter | — | checks | Subsumption checks performed. | projected at scrape |
| `oxidowl_reasoner_classification_runs_total` | counter | — | runs | Classification runs actually executed. | projected at scrape |
| `oxidowl_reasoner_instance_queries_total` | counter | — | queries | Instance queries served. | projected at scrape |
| `oxidowl_reasoner_consistency_cache_hits_total` | counter | — | answers | Consistency answers served from the memoisation cache. | projected at scrape |
| `oxidowl_reasoner_hyper_declines_total` | counter | — | checks | Checks declined by the alternative (hypertableau) engine, which then fall back. | projected at scrape |
| `oxidowl_reasoner_type_candidate_truncations_total` | counter | — | queries | Type queries truncated by the configured candidate limit. | projected at scrape |
| `oxidowl_reasoner_tableau_nodes_created_total` | counter | — | nodes | Tableau nodes created across **all completed tableau runs** — work units, not reasoner calls. | projected at scrape |
| `oxidowl_reasoner_backtracking_operations_total` | counter | — | operations | Backtracking operations across all completed tableau runs (work units, not reasoner calls). | projected at scrape |
| `oxidowl_reasoner_signature_recomputations_total` | counter | — | rebuilds | Node signature rebuilds across all completed tableau runs, including checks and their retries. | projected at scrape |
| `oxidowl_reasoner_tableau_expansion_iterations_total` | counter | — | steps | Tableau expansion steps across all completed tableau runs, including checks and their retries. | projected at scrape |
| `oxidowl_reasoner_tableau_blocking_passes_total` | counter | — | passes | Tableau blocking passes across all completed tableau runs, including checks and their retries. | projected at scrape |
| `oxidowl_reasoner_errors_total` | counter | `kind=` `input`, `reasoning`, `config`, `network`, `resource`, `internal` | errors | Errors at the reasoner boundary, grouped by fixed kind. No error message or identifier is ever a label. | instrumented |
| `oxidowl_monitor_violations_total` | counter | `rule` | violations | Emitted when runtime monitoring is enabled. `rule` is one of the five static built-in rule names (`slow_operation`, `error_burst`, `high_memory`, `inconsistency`, `missed_success`) or `custom` for an operator spec; the operator's rule name appears only in logs. | instrumented (feature `runtime-monitoring`) |
| `oxidowl_monitor_events_dropped_total` | counter | — | events | Monitoring events dropped because the monitor queue was full. | instrumented (feature `runtime-monitoring`) |
| `oxidowl_process_cpu_seconds_total` | counter | — | seconds | User plus system CPU seconds used by this process. Monotonic, but quantised to whole seconds. | instrumented (sampled at scrape/export) |

### Gauges

| Family | Type | Labels | Unit | Meaning | Source |
|---|---|---|---|---|---|
| `oxidowl_reasoner_engine_info` | gauge | `engine` | info (value `1`) | Engine that served the most recent reasoning run. | projected at scrape |
| `oxidowl_reasoner_last_success_timestamp_seconds` | gauge | — | unix seconds | When the last successful reasoning run finished; `0` before any success. | instrumented |
| `oxidowl_reasoner_tableau_max_depth` | gauge | — | tableau levels | Maximum tableau depth reached (high-water mark). | projected at scrape |
| `oxidowl_ontology_axioms` | gauge | — | axioms | Axioms in the **last successfully loaded** ontology. | instrumented |
| `oxidowl_ontology_classes` | gauge | — | classes | Classes in the last successfully loaded ontology. | instrumented |
| `oxidowl_ontology_individuals` | gauge | — | individuals | Individuals in the last successfully loaded ontology. | instrumented |
| `oxidowl_ontology_object_properties` | gauge | — | properties | Object properties in the last successfully loaded ontology. | instrumented |
| `oxidowl_ontology_data_properties` | gauge | — | properties | Data properties in the last successfully loaded ontology. | instrumented |
| `oxidowl_ontology_annotation_properties` | gauge | — | properties | Annotation properties in the last successfully loaded ontology. | instrumented |
| `oxidowl_process_resident_memory_bytes` | gauge | — | bytes | Resident set size of the process. | instrumented (sampled at scrape/export) |
| `oxidowl_process_start_time_seconds` | gauge | — | unix seconds | Approximate process start time, captured when observability initialises. | instrumented |
| `oxidowl_build_info` | gauge | `version` | info (value `1`) | Build information: the OxidOWL version. | instrumented |

### Histogram

| Family | Type | Labels | Unit | Meaning | Source |
|---|---|---|---|---|---|
| `oxidowl_reasoner_operation_duration_seconds` | histogram | `operation=` `load`, `classify`, `realize`, `consistency`, `materialize` | seconds | Duration of boundary operations. Fixed buckets (seconds): 0.001, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1, 2.5, 5, 10, 30, 60, plus `+Inf`. | instrumented |

Every family also emits the usual `# HELP` and `# TYPE` exposition lines.
Families with no samples yet are still declared — Prometheus text format 0.0.4
allows a `# TYPE` line without samples.

### Stability promise

- The 30 family names, their types, their label keys and the values those keys
  may take are fixed. No ontology data — no IRI, file path, class or individual
  name, and no error message — can ever become a label value; user-defined
  labels are not added.
- `HELP` text is prose and may be reworded.
- Histogram bucket boundaries are part of the contract; changing them is a
  breaking change and will be announced as such.
- The two monitor families (violations and dropped events) emit only when the
  opt-in `runtime-monitoring` feature is compiled in and the monitor is running.
  Without it they are declared with no samples. The dropped-event counter has no
  numeric sample until the first drop; do not assume a `0` series exists.

## Useful queries

Classification and consistency throughput (runs per second, 5-minute rate):

```promql
sum(rate(oxidowl_reasoner_classification_runs_total[5m]))
sum(rate(oxidowl_reasoner_consistency_checks_total[5m]))
```

95th-percentile operation latency, broken down by operation:

```promql
histogram_quantile(
  0.95,
  sum by (le, operation) (rate(oxidowl_reasoner_operation_duration_seconds_bucket[5m]))
)
```

Errors per second by kind:

```promql
sum by (kind) (rate(oxidowl_reasoner_errors_total[5m]))
```

Seconds since the last successful reasoning run (use this to spot a stuck
worker). A value that grows without bound means no successful run has been
recorded yet:

```promql
time() - oxidowl_reasoner_last_success_timestamp_seconds
```

Work done per second in the tableau — these count work units, so they are
naturally much larger than the number of `classify()` calls:

```promql
sum(rate(oxidowl_reasoner_tableau_nodes_created_total[5m]))
sum(rate(oxidowl_reasoner_backtracking_operations_total[5m]))
```

Ontology size and process memory:

```promql
oxidowl_ontology_classes
oxidowl_ontology_axioms
oxidowl_process_resident_memory_bytes / 1024 / 1024
```

CPU usage (the counter resets on restart, so use `rate`):

```promql
rate(oxidowl_process_cpu_seconds_total[5m])
```

## Suggested alerts

These are starting points, not universal thresholds — tune them to your
workload. They use the Prometheus rule-file format.

```yaml
groups:
  - name: oxidowl
    rules:
      - alert: OxidOwlHighErrorRate
        expr: |
          sum(rate(oxidowl_reasoner_errors_total[5m]))
          / clamp_min(sum(rate(oxidowl_reasoner_classification_runs_total[5m])
            + rate(oxidowl_reasoner_consistency_checks_total[5m])), 1) > 0.05
        for: 10m
        labels:
          severity: warning
        annotations:
          summary: OxidOWL is reporting an elevated error rate
          description: Check the kind label on oxidowl_reasoner_errors_total.

      - alert: OxidOwlNoRecentSuccess
        expr: time() - oxidowl_reasoner_last_success_timestamp_seconds > 900
        for: 5m
        labels:
          severity: warning
        annotations:
          summary: No successful OxidOWL reasoning run for over 15 minutes
          description: Either the worker is idle by design or reasoning is stuck.

      - alert: OxidOwlHighMemory
        expr: oxidowl_process_resident_memory_bytes > 2 * 1024 * 1024 * 1024
        for: 10m
        labels:
          severity: warning
        annotations:
          summary: OxidOWL resident memory above 2 GiB
          description: Consider the configured reasoning memory cap and ontology size.

      - alert: OxidOwlSlowOperations
        expr: |
          histogram_quantile(0.95,
            sum by (le, operation) (rate(oxidowl_reasoner_operation_duration_seconds_bucket[5m]))
          ) > 10
        for: 10m
        labels:
          severity: warning
        annotations:
          summary: OxidOWL operation p95 above 10 seconds
          description: Check the operation label to see which boundary operation is slow.
```

## Scraping the endpoint

```yaml
scrape_configs:
  - job_name: oxidowl
    metrics_path: /metrics
    scheme: http                 # deploy behind a TLS-terminating proxy for remote use
    scrape_interval: 30s
    authorization:
      type: Bearer
      credentials_file: /etc/prometheus/oxidowl-token   # omit when no token is configured
    static_configs:
      - targets: ['127.0.0.1:8080']
```

Keep the token file readable only by Prometheus. Plain HTTP is the default
transport, so a remote scrape should go through a TLS-terminating reverse
proxy. `GET /metrics` uses the same auth as the other server routes.

## node_exporter textfile collector

For batch jobs there is no long-lived endpoint. Point `node_exporter`'s
textfile collector at a directory and have each run write there:

```bash
node_exporter --collector.textfile.directory=/var/lib/node_exporter/textfile_collector
```

```bash
# Either per command:
oxidowl --metrics-file /var/lib/node_exporter/textfile_collector/oxidowl.prom \
  classification -i ontology.owl

# Or persistently via the configuration file:
# [observability]
# textfile_path = "/var/lib/node_exporter/textfile_collector/oxidowl.prom"
```

Create the directory before starting; a missing directory is a warning at write
time, not a startup error. The writer creates a uniquely named temporary file in
the same directory and renames it over the target, so `node_exporter` never
reads a half-written file. Files are mode `0644` on Unix. Atomicity of the
replace is a POSIX guarantee; it is not claimed on Windows.

## Grafana

A ready-to-use dashboard lives at
[`grafana/oxidowl-dashboard.json`](grafana/oxidowl-dashboard.json). Import it
into Grafana and select your Prometheus data source. It has eight panels:
classification/consistency throughput, operation p95 by operation, memory, CPU,
errors by kind, tableau work, ontology size and last-success age.

Notes when editing it:

- Use `histogram_quantile` with the `_bucket` series for percentiles; the
  `_sum`/`_count` series alone cannot give a percentile.
- Use `rate()` on counters such as `oxidowl_process_cpu_seconds_total` so a
  process restart does not produce a huge spike.
- Monitor families emit only with the opt-in `runtime-monitoring` feature; the
  dropped-event family has no numeric series until the first drop, so neither is
  paneled by default.
- The dashboard JSON was validated by parsing it with `python3 -m json.tool`;
  it has not been imported into a live Grafana instance.

## Semantics and limitations

Read these before trusting a number in a dashboard or alert.

1. **Projected versus instrumented.** Families derived from reasoning
   statistics are written at scrape time as absolute values and are never
   incremented by instrumentation. Operation duration, errors, last-success,
   ontology gauges and process metrics are recorded when things happen. A
   family is never done both ways.
2. **Tableau counters count work units.** The tableau node, backtracking,
   expansion and blocking counters cover **all completed tableau runs**,
   including consistency and subclass checks, subsumption-oracle probes and
   fallback re-asks. A value far above the number of `classify()` calls is
   expected; do not treat these as reasoner-call counters.
3. **Engine changes leave old series at zero.** `engine_info` reports the engine
   that served the most recent run. When the engine changes, the old series
   stays registered at `0` because Prometheus has no delete operation. Use the
   current `1` series, not the presence of a series.
4. **Ontology gauges are last-successful-load-wins.** They are `0` before any
   load, and describe only the most recently loaded ontology. They do not
   aggregate several ontologies; an unreadable ontology leaves the previous
   values unchanged.
5. **`loaded_ontologies` in `/api/v1/status` has a narrow scope.** It counts
   successful `ReasoningService::load_ontology` calls (the library/actor path).
   The REST route `POST /api/v1/ontology` is a pre-existing acknowledge-only
   stub and never calls it, so a bare REST server reports `0`. The field is not
   a count of ontology files uploaded over REST.
6. **CPU seconds are whole seconds.** `process_cpu_seconds_total` is monotonic
   but quantised to whole seconds: `0` does **not** mean no CPU was used, and
   the counter can lag true CPU by less than a second. Do not use it for
   sub-second CPU attribution. `process_start_time_seconds` is an approximation
   captured when observability initialises, not an exact process birth time.
7. **Textfile atomicity is POSIX-only.** The same-directory temporary-file plus
   rename is atomic on POSIX systems. On Windows the file is replaced, but no
   atomic replace is claimed.
8. **Label cardinality is fixed.** All label keys and values come from a small,
   compiled-in vocabulary. No ontology data, IRI, path, name or error text can
   become a label value, and user-defined labels are deliberately not supported.
   This keeps series counts bounded regardless of workload.

## References

- [Feature matrix](../README.md#feature-matrix) and [configuration](../README.md)
- [Security posture](../SECURITY.md)
- Source of truth for the family names: `src/observability/contract.rs`
