#!/usr/bin/env bash
# OxidOWL monitoring experiment runner + plotter driver.
# Test scripts only: no src/, no Cargo.toml, no migration and no .github/ edits.
set -u
set -o pipefail

EXP_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
MON_DIR="$(cd "$EXP_DIR/.." && pwd)"
REPO_ROOT="$(cd "$EXP_DIR/../../.." && pwd)"
SMOKE="$MON_DIR/run_monitoring_smoke.sh"
PLOTTER="$EXP_DIR/plot_results.py"
FIXTURES="$MON_DIR/fixtures"
PYTHON="${PYTHON:-python3}"

OUT="target/monitoring-experiments"
BINARY=""
SKIP_BUILD=0
SKIP_SMOKE=0
REPS=5
DURATION=15

usage() {
  cat <<'EOF'
Usage: run_experiments.sh [options]

  --binary PATH     feature-on release binary (server,runtime-monitoring)
  --skip-build      use existing $OUT/bin/oxidowl-metrics and oxidowl-default
  --out DIR         output directory (default: target/monitoring-experiments)
  --reps N          repetitions per CLI measurement (default: 5)
  --duration S      process-series sampling seconds (default: 15)
  --skip-smoke      do not run run_monitoring_smoke.sh first
  -h, --help        show this help

Builds --release --features server,runtime-monitoring and --release (default
features, no metrics) unless --skip-build. Writes one CSV per experiment into
$OUT, then calls plot_results.py. All subprocesses are time-bounded; the server
and temporary files are removed via an EXIT/INT/TERM trap. Only 127.0.0.1 is
contacted.
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --binary) BINARY="${2:?--binary needs a path}"; shift 2 ;;
    --skip-build) SKIP_BUILD=1; shift ;;
    --skip-smoke) SKIP_SMOKE=1; shift ;;
    --out) OUT="${2:?--out needs a directory}"; shift 2 ;;
    --reps) REPS="${2:?--reps needs a number}"; shift 2 ;;
    --duration) DURATION="${2:?--duration needs a number}"; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "unknown option: $1" >&2; usage >&2; exit 2 ;;
  esac
done

mkdir -p "$OUT/bin" "$OUT/_helpers"
OUT="$(cd "$OUT" && pwd)"
TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/oxidowl-experiments.XXXXXX")"
SERVER_PIDS=()
PORT=""

cleanup() {
  local pid
  for pid in ${SERVER_PIDS[@]+"${SERVER_PIDS[@]}"}; do
    kill -TERM "$pid" 2>/dev/null || true
  done
  if [[ ${#SERVER_PIDS[@]} -gt 0 ]]; then
    sleep 0.3
    for pid in ${SERVER_PIDS[@]+"${SERVER_PIDS[@]}"}; do
      kill -9 "$pid" 2>/dev/null || true
    done
  fi
  rm -rf "$TMP_DIR"
}
trap cleanup EXIT INT TERM

log() { printf '%s\n' "$*" ; }
cmdlog() { printf '%s\n' "$*" >>"$OUT/commands.log" ; }
: >"$OUT/commands.log"

free_port() {
  "$PYTHON" - <<'PY'
import socket
s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
s.bind(("127.0.0.1", 0))
print(s.getsockname()[1])
s.close()
PY
}

# ---- helper: one timed CLI invocation (portable RSS via getrusage) ---------
cat >"$OUT/_helpers/timed.py" <<'PY'
#!/usr/bin/env python3
"""Run one command with a timeout; print rc|elapsed_s|peak_rss_mb|stderr_lines."""
import resource, subprocess, sys, time
stdout_path, stderr_path, timeout_s = sys.argv[1], sys.argv[2], float(sys.argv[3])
cmd = sys.argv[4:]
start = time.perf_counter()
rc = 124
try:
    with open(stdout_path, "wb") as out, open(stderr_path, "wb") as err:
        proc = subprocess.Popen(cmd, stdout=out, stderr=err)
        try:
            rc = proc.wait(timeout=timeout_s)
        except subprocess.TimeoutExpired:
            proc.kill(); proc.wait(); rc = 124
except OSError:
    rc = 127
elapsed = time.perf_counter() - start
maxrss = resource.getrusage(resource.RUSAGE_CHILDREN).ru_maxrss
rss_mb = ""
if maxrss:
    rss_mb = (maxrss / (1024 * 1024)) if sys.platform == "darwin" else (maxrss / 1024)
lines = sum(1 for line in open(stderr_path, "rb") if line.strip())
print(f"{rc}|{elapsed:.6f}|{rss_mb:.2f}|{lines}")
PY
chmod +x "$OUT/_helpers/timed.py"

# ---- helper: HTTP scrape/series probe (stdlib urllib, localhost only) ------
cat >"$OUT/_helpers/http_probe.py" <<'PY'
#!/usr/bin/env python3
"""Localhost-only HTTP probes for /metrics, /api/v1/health and /api/v1/status."""
import csv, json, re, sys, threading, time, urllib.request
from concurrent.futures import ThreadPoolExecutor

def fetch(port, path):
    url = f"http://127.0.0.1:{port}{path}"
    t0 = time.perf_counter()
    try:
        with urllib.request.urlopen(url, timeout=10) as resp:
            body = resp.read()
            return resp.status, (time.perf_counter() - t0) * 1000.0, len(body), body
    except Exception as exc:  # noqa: BLE001 - report the status as the exception class
        return type(exc).__name__, (time.perf_counter() - t0) * 1000.0, 0, b""

def scrape(port, csv_path, sequential, batches, batch_size):
    rows = []
    for i in range(sequential):
        st, ms, n, _ = fetch(port, "/metrics")
        rows.append(("sequential", f"s{i+1}", st, f"{ms:.3f}", n))
    def one(args):
        b, i = args
        st, ms, n, _ = fetch(port, "/metrics")
        return ("concurrent", f"b{b}-r{i}", st, f"{ms:.3f}", n)
    with ThreadPoolExecutor(max_workers=batch_size) as pool:
        for b in range(batches):
            rows.extend(pool.map(one, [(b + 1, i + 1) for i in range(batch_size)]))
    with open(csv_path, "w", newline="", encoding="utf-8") as fh:
        w = csv.writer(fh)
        w.writerow(["phase", "request", "status", "elapsed_ms", "bytes"])
        w.writerows(rows)
    print(f"rows={len(rows)}")

def scalar(body, name):
    text = body.decode("utf-8", "replace")
    for line in text.splitlines():
        if line.startswith(name + " "):
            try:
                return float(line.rsplit(None, 1)[-1])
            except ValueError:
                return None
    return None

def series(port, csv_path, duration):
    state = {"health": "", "status": ""}
    stop = threading.Event()
    def traffic():
        while not stop.is_set():
            state["health"] = str(fetch(port, "/api/v1/health")[0])
            state["status"] = str(fetch(port, "/api/v1/status")[0])
            stop.wait(0.2)
    th = threading.Thread(target=traffic, daemon=True)
    th.start()
    rows = []
    for t in range(duration):
        st, _, n, body = fetch(port, "/metrics")
        cpu = scalar(body, "oxidowl_process_cpu_seconds_total")
        rss = scalar(body, "oxidowl_process_resident_memory_bytes")
        rss_mb = (rss / (1024 * 1024)) if rss is not None else ""
        rows.append([t, f"{cpu:.6f}" if cpu is not None else "",
                     f"{rss_mb:.2f}" if rss_mb != "" else "", state["health"]])
        time.sleep(1.0)
    stop.set(); th.join(timeout=2)
    with open(csv_path, "w", newline="", encoding="utf-8") as fh:
        w = csv.writer(fh)
        w.writerow(["t_s", "cpu_s", "rss_mb", "health_status"])
        w.writerows(rows)
    print(f"rows={len(rows)}")

if __name__ == "__main__":
    if sys.argv[1] == "scrape":
        scrape(int(sys.argv[2]), sys.argv[3], int(sys.argv[4]), int(sys.argv[5]), int(sys.argv[6]))
    elif sys.argv[1] == "series":
        series(int(sys.argv[2]), sys.argv[3], int(sys.argv[4]))
PY
chmod +x "$OUT/_helpers/http_probe.py"

# ---- binaries ---------------------------------------------------------------
log "[setup] preparing release binaries (out=$OUT)"
if [[ "$SKIP_BUILD" -eq 1 ]]; then
  METRICS_BIN="${BINARY:-$OUT/bin/oxidowl-metrics}"
  DEFAULT_BIN="$OUT/bin/oxidowl-default"
  [[ -x "$METRICS_BIN" ]] || { log "missing metrics binary: $METRICS_BIN"; exit 1; }
  [[ -x "$DEFAULT_BIN" ]] || { log "missing default binary: $DEFAULT_BIN (build without --skip-build)"; exit 1; }
else
  if [[ -n "$BINARY" ]]; then
    METRICS_BIN="$BINARY"
  else
    cmdlog "build: cargo build --release --features server,runtime-monitoring --bin oxidowl"
    (cd "$REPO_ROOT" && cargo build --release --features server,runtime-monitoring --bin oxidowl) \
      >"$TMP_DIR/build-metrics.log" 2>&1 || { tail -n 20 "$TMP_DIR/build-metrics.log"; exit 1; }
    METRICS_BIN="$REPO_ROOT/target/release/oxidowl"
  fi
  cp "$METRICS_BIN" "$OUT/bin/oxidowl-metrics"; chmod +x "$OUT/bin/oxidowl-metrics"
  # Pin to the saved copy: the next build overwrites target/release/oxidowl.
  METRICS_BIN="$OUT/bin/oxidowl-metrics"
  cmdlog "build: cargo build --release --bin oxidowl  (default features, no metrics)"
  (cd "$REPO_ROOT" && cargo build --release --bin oxidowl) >"$TMP_DIR/build-default.log" 2>&1 \
    || { tail -n 20 "$TMP_DIR/build-default.log"; exit 1; }
  cp "$REPO_ROOT/target/release/oxidowl" "$OUT/bin/oxidowl-default"
  chmod +x "$OUT/bin/oxidowl-default"
  DEFAULT_BIN="$OUT/bin/oxidowl-default"
fi
# The feature-on copy is used everywhere from now on (a later build may
# overwrite target/release/oxidowl).
cp "$METRICS_BIN" "$TMP_DIR/oxidowl-metrics"; METRICS_BIN="$TMP_DIR/oxidowl-metrics"
chmod +x "$METRICS_BIN"
log "[setup] metrics sha256=$(shasum -a 256 "$METRICS_BIN" | awk '{print $1}')"

# ---- smoke gate -------------------------------------------------------------
if [[ "$SKIP_SMOKE" -eq 0 ]]; then
  log "[gate] running correctness smoke (this is mandatory unless --skip-smoke)"
  cmdlog "gate: MONITOR_FEATURE_OFF_BINARY=$DEFAULT_BIN $SMOKE --skip-build --binary $METRICS_BIN"
  if MONITOR_FEATURE_OFF_BINARY="$DEFAULT_BIN" "$SMOKE" --skip-build --binary "$METRICS_BIN" \
      >"$OUT/smoke.log" 2>&1; then
    log "[gate] PASS: correctness smoke"
  else
    rc=$?; tail -n 30 "$OUT/smoke.log"; log "[gate] FAIL: correctness smoke (exit $rc)"; exit "$rc"
  fi
else
  log "[gate] SKIPPED by --skip-smoke"
fi

# ---- A. instrumentation overhead (same feature-on binary for every mode) ----
# Methodology: one uncounted warm-up per fixture/mode, then --reps measured
# runs. `default-binary` is a reference only — it is NOT part of the
# instrumentation comparison (different feature set, different startup cost).
A_CSV="$OUT/overhead_textfile.csv"
printf 'fixture,mode,run,elapsed_s,peak_rss_mb\n' >"$A_CSV"
cat >"$TMP_DIR/obs-off.toml" <<'EOF'
[observability]
enabled = false
EOF
cat >"$TMP_DIR/metrics-only.toml" <<'EOF'
[observability]
enabled = true
[observability.runtime_monitoring]
enabled = false
EOF
# `ore_ont_10009.owl` is the largest ontologies-test fixture that stays under
# ~5 s at release (baseline ~0.67 s); the 8/13/15 MB ORE files exceed 30 s.
for fixture in simple_test.owl greenhouse.ofn ore_ont_10009.owl; do
  FIXTURE_PATH="$REPO_ROOT/ontologies-test/$fixture"
  for mode in obs-off metrics-only metrics+monitor-no-file metrics+monitor-file default-binary; do
    case "$mode" in
      obs-off) args=("$METRICS_BIN" --config "$TMP_DIR/obs-off.toml" -c "$FIXTURE_PATH") ;;
      metrics-only) args=("$METRICS_BIN" --config "$TMP_DIR/metrics-only.toml" -c "$FIXTURE_PATH") ;;
      metrics+monitor-no-file) args=("$METRICS_BIN" -c "$FIXTURE_PATH") ;;
      metrics+monitor-file) args=("$METRICS_BIN" -c "$FIXTURE_PATH" \
                                  --metrics-file "$TMP_DIR/a-$fixture-$mode.prom") ;;
      default-binary) args=("$DEFAULT_BIN" -c "$FIXTURE_PATH") ;;
    esac
    # Uncounted warm-up (warm page cache, JIT-like effects, etc.).
    cmdlog "A[warmup,$fixture,$mode]: ${args[*]}"
    $PYTHON "$OUT/_helpers/timed.py" "$TMP_DIR/a.out" "$TMP_DIR/a.err" 120 "${args[@]}" >/dev/null
    for run in $(seq 1 "$REPS"); do
      cmdlog "A[$fixture,$mode,$run]: ${args[*]}"
      line="$($PYTHON "$OUT/_helpers/timed.py" "$TMP_DIR/a.out" "$TMP_DIR/a.err" 120 "${args[@]}")"
      IFS='|' read -r rc elapsed rss errlines <<<"$line"
      printf '%s,%s,%s,%s,%s\n' "$fixture" "$mode" "$run" "$elapsed" "$rss" >>"$A_CSV"
      log "[A] $fixture $mode run $run: rc=$rc elapsed=${elapsed}s rss=${rss}MB"
    done
  done
done

# ---- B. fail-open latency ---------------------------------------------------
B_CSV="$OUT/fail_open_latency.csv"
printf 'spec,run,exit_code,elapsed_s,stderr_lines,aborted\n' >"$B_CSV"
for spec in bad_include bad_deep_ternary bad_huge_window bad_unicode_ops; do
  for run in $(seq 1 "$REPS"); do
    args=("$METRICS_BIN" -c -k -f functional "$FIXTURES/ontology.ofn" \
          --monitor-spec "$FIXTURES/$spec.rtlola")
    cmdlog "B[$spec,$run]: ${args[*]}  (timeout 30s)"
    line="$($PYTHON "$OUT/_helpers/timed.py" "$TMP_DIR/b.out" "$TMP_DIR/b.err" 30 "${args[@]}")"
    IFS='|' read -r rc elapsed rss errlines <<<"$line"
    aborted=0; [[ "$rc" == "134" || "$rc" == "-6" ]] && aborted=1
    printf '%s,%s,%s,%s,%s,%s\n' "$spec" "$run" "$rc" "$elapsed" "$errlines" "$aborted" >>"$B_CSV"
    log "[B] $spec run $run: rc=$rc elapsed=${elapsed}s stderr_lines=$errlines aborted=$aborted"
  done
done

# ---- start the metrics server for C and D ----------------------------------
PORT="$(free_port)"
log "[server] starting $METRICS_BIN on 127.0.0.1:$PORT"
cmdlog "server: $METRICS_BIN --enable-server --server-port $PORT --server-bind 127.0.0.1"
"$METRICS_BIN" --enable-server --server-port "$PORT" --server-bind 127.0.0.1 \
  >"$TMP_DIR/server.out" 2>"$TMP_DIR/server.err" &
SERVER_PIDS+=("$!")
SRV_OK=0
for i in $(seq 1 60); do
  code="$(curl -s --max-time 2 -o /dev/null -w '%{http_code}' "http://127.0.0.1:$PORT/api/v1/health" 2>/dev/null || true)"
  [[ "$code" == "200" ]] && { SRV_OK=1; break; }
  sleep 0.2
done
if [[ "$SRV_OK" -eq 0 ]]; then
  tail -n 20 "$TMP_DIR/server.err"
  log "[server] FAILED to become healthy; exiting"
  exit 1
fi

# ---- C. scrape latency ------------------------------------------------------
C_CSV="$OUT/scrape_latency.csv"
cmdlog "C: python3 $OUT/_helpers/http_probe.py scrape $PORT $C_CSV 100 10 20"
C_OUT="$($PYTHON "$OUT/_helpers/http_probe.py" scrape "$PORT" "$C_CSV" 100 10 20)"
log "[C] scrape probe: $C_OUT"

# ---- D. process series ------------------------------------------------------
D_CSV="$OUT/process_series.csv"
cmdlog "D: python3 $OUT/_helpers/http_probe.py series $PORT $D_CSV $DURATION"
D_OUT="$($PYTHON "$OUT/_helpers/http_probe.py" series "$PORT" "$D_CSV" "$DURATION")"
log "[D] process series: $D_OUT"

# ---- E. monitor drops: two clearly-labelled modes --------------------------
# detached-nondraining: the public detached_sink_for_tests(capacity) sink has
#   NO consumer thread; measured drops are producer `try_send` backpressure
#   only and are an UPPER BOUND, not a live-monitor consumer measurement.
# live-consumer: the real monitor thread is started via the public start()
#   API with a no-trigger spec; it drains the channel while the producer emits.
E_CSV="$OUT/monitor_drops.csv"
printf 'mode,capacity,events,drops,elapsed_ms,notes\n' >"$E_CSV"
printf '# detached-nondraining = public detached_sink_for_tests(capacity), no consumer thread: producer try_send backpressure only (upper bound)\n' >>"$E_CSV"
printf '# live-consumer = public monitor::start() with a no-trigger spec; a real monitor thread drains the bounded channel\n' >>"$E_CSV"
LG="$OUT/loadgen"
mkdir -p "$LG/src"
cat >"$LG/Cargo.toml" <<EOF
[package]
name = "oxidowl-loadgen"
version = "0.1.0"
edition = "2021"

[dependencies]
oxidowl = { path = "$REPO_ROOT", features = ["runtime-monitoring"] }

[workspace]
EOF
cat >"$LG/no_triggers.rtlola" <<'RTL'
// No triggers: the live monitor drains events without ever reporting a rule.
input op_duration_ms: UInt64
input op_kind: UInt64
input op_ok: UInt64
input op_error: UInt64
input memory_bytes: UInt64
input consistency: UInt64
output probe := op_kind > 0
RTL
cat >"$LG/src/main.rs" <<'RS'
use oxidowl::config::ObservabilityConfig;
use oxidowl::observability::monitor::{
    detached_sink_for_tests, dropped_events, start, MonitorEvent, MonitorStart,
};
use std::path::PathBuf;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args[1].as_str();
    let capacity: usize = args[2].parse().expect("capacity");
    let events: usize = args[3].parse().expect("events");
    let spec = PathBuf::from(&args[4]);
    let before = dropped_events();
    match mode {
        "detached" => {
            let sink = detached_sink_for_tests(capacity);
            let t0 = Instant::now();
            for _ in 0..events {
                sink.emit(MonitorEvent::MemorySample { bytes: 1024 });
            }
            println!("{},{}", dropped_events() - before, t0.elapsed().as_millis());
        }
        "live" => {
            let mut cfg = ObservabilityConfig::default();
            cfg.runtime_monitoring.enabled = true;
            cfg.runtime_monitoring.spec_path = Some(spec);
            let sink = match start(&cfg) {
                MonitorStart::Running(s) => s,
                other => {
                    eprintln!("live monitor did not start: {other:?}");
                    std::process::exit(2);
                }
            };
            let t0 = Instant::now();
            for _ in 0..events {
                sink.emit(MonitorEvent::MemorySample { bytes: 1024 });
            }
            let elapsed = t0.elapsed().as_millis();
            let drops = dropped_events() - before;
            sink.shutdown();
            println!("{drops},{elapsed}");
        }
        other => {
            eprintln!("unknown mode {other}");
            std::process::exit(2);
        }
    }
}
RS
cmdlog "E: CARGO_TARGET_DIR=$REPO_ROOT/target cargo build --release --offline --manifest-path $LG/Cargo.toml"
LG_BIN="$REPO_ROOT/target/release/oxidowl-loadgen"
E_BUILD=0
if CARGO_TARGET_DIR="$REPO_ROOT/target" cargo build --release --offline \
    --manifest-path "$LG/Cargo.toml" >"$TMP_DIR/e-build.log" 2>&1; then
  E_BUILD=0
else
  E_BUILD=1
fi
run_e() { # run_e <rust-mode> <label> <capacity> <events> <timeout> <note>
  local rust_mode="$1" label="$2" cap="$3" ev="$4" tmo="$5" note="$6"
  local line rc elapsed rss errlines result drops ms
  cmdlog "E: timeout ${tmo}s $LG_BIN $rust_mode $cap $ev $LG/no_triggers.rtlola"
  line="$($PYTHON "$OUT/_helpers/timed.py" "$TMP_DIR/e.out" "$TMP_DIR/e.err" "$tmo" \
          "$LG_BIN" "$rust_mode" "$cap" "$ev" "$LG/no_triggers.rtlola")"
  IFS='|' read -r rc elapsed rss errlines <<<"$line"
  result="$(head -n 1 "$TMP_DIR/e.out" 2>/dev/null || true)"
  if [[ "$rc" == "0" && "$result" == *,* ]]; then
    drops="${result%%,*}"; ms="${result##*,}"
  else
    drops=""; ms=""
    note="SKIPPED: $note (rc=$rc; $(tail -n 1 "$TMP_DIR/e.err" 2>/dev/null | tr '\n' ' '))"
  fi
  printf '%s,%s,%s,%s,%s,"%s"\n' "$label" "$cap" "$ev" "$drops" "$ms" "$note" >>"$E_CSV"
  log "[E] $label cap=$cap events=$ev drops=${drops:-n/a} elapsed=${ms:-n/a}ms note=$note"
}
if [[ "$E_BUILD" -eq 0 && -x "$LG_BIN" ]]; then
  for capacity in 8 4096 65536; do
    for events in 1000 10000 100000 200000 1000000; do
      run_e detached detached-nondraining "$capacity" "$events" 60 \
        "detached non-draining sink; producer try_send backpressure only; upper bound"
    done
  done
  for capacity in 8 4096 65536; do
    for events in 1000 10000 100000 200000 1000000; do
      run_e live live-consumer "$capacity" "$events" 60 \
        "live draining monitor via public start() with a no-trigger spec"
    done
  done
else
  reason="$(tail -n 3 "$TMP_DIR/e-build.log" 2>/dev/null | tr '\n' ' ')"
  for mode in detached-nondraining live-consumer; do
    printf '%s,0,0,,,"SKIPPED: public test seam could not be built: %s"\n' "$mode" "$reason" >>"$E_CSV"
  done
  log "[E] SKIPPED both modes: $LG/src/main.rs could not be built against $REPO_ROOT (see $E_CSV)"
fi

# ---- F. warning visibility --------------------------------------------------
F_CSV="$OUT/fail_open_warning_visibility.csv"
printf 'spec,mode,stderr_lines,exit_code\n' >"$F_CSV"
for spec in bad_include bad_deep_ternary bad_huge_window bad_unicode_ops; do
  for mode in default verbose; do
    if [[ "$mode" == "verbose" ]]; then vflag=(-v); else vflag=(); fi
    args=("$METRICS_BIN" -c -k -f functional "$FIXTURES/ontology.ofn" \
          --monitor-spec "$FIXTURES/$spec.rtlola" "${vflag[@]}")
    cmdlog "F[$spec,$mode]: ${args[*]}  (timeout 30s)"
    line="$($PYTHON "$OUT/_helpers/timed.py" "$TMP_DIR/f.out" "$TMP_DIR/f.err" 30 "${args[@]}")"
    IFS='|' read -r rc elapsed rss errlines <<<"$line"
    printf '%s,%s,%s,%s\n' "$spec" "$mode" "$errlines" "$rc" >>"$F_CSV"
    log "[F] $spec $mode: stderr_lines=$errlines rc=$rc"
  done
done

# ---- G. spec variance via the public monitor event-feeding seam -------------
# Method: an external crate starts a real monitor with monitor::start() using
# each fixture as a spec file, feeds a fixed 10-event synthetic sequence via
# MonitorSink::emit(), and reads MonitorStats::total_violations. No CLI/HTTP
# involved; no production API was added.
G_CSV="$OUT/spec_variance.csv"
printf 'spec,rep,setup_ms,feed_ms,violations,ok\n' >"$G_CSV"
printf '# method: oxidowl::observability::monitor::start() + MonitorSink::emit(), fixed 10-event sequence; counts from MonitorStats::total_violations\n' >>"$G_CSV"
printf '# spec_missed_success uses the fixed 4-event error-first sequence (no success in window); all others use the 10-event mixed sequence\n' >>"$G_CSV"
printf '# invalid specs are recorded separately by checks G/H of run_monitoring_smoke.sh (bad_*.rtlola are rejected lexically before parse)\n' >>"$G_CSV"
SB="$OUT/specbench"
mkdir -p "$SB/src"
cat >"$SB/Cargo.toml" <<EOF
[package]
name = "oxidowl-specbench"
version = "0.1.0"
edition = "2021"

[dependencies]
oxidowl = { path = "$REPO_ROOT", features = ["runtime-monitoring"] }

[workspace]
EOF
cat >"$SB/src/main.rs" <<'RS'
use oxidowl::config::ObservabilityConfig;
use oxidowl::observability::monitor::{
    start, MonitorEvent, MonitorOutcome, MonitorStart, Operation,
};
use oxidowl::observability::ErrorKind;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let name = args[1].clone();
    let spec = PathBuf::from(&args[2]);
    let t0 = Instant::now();
    let mut cfg = ObservabilityConfig::default();
    cfg.runtime_monitoring.spec_path = Some(spec);
    let sink = match start(&cfg) {
        MonitorStart::Running(s) => s,
        other => {
            println!("{name},0,0,{},0", t0.elapsed().as_millis());
            eprintln!("monitor did not start: {other:?}");
            return;
        }
    };
    let setup_ms = t0.elapsed().as_millis();
    let events = [
        MonitorEvent::OpEnd { operation: Operation::Load, duration: Duration::from_millis(10), outcome: MonitorOutcome::Ok },
        MonitorEvent::OpEnd { operation: Operation::Classify, duration: Duration::from_millis(1500), outcome: MonitorOutcome::Ok },
        MonitorEvent::OpEnd { operation: Operation::Consistency, duration: Duration::from_millis(5), outcome: MonitorOutcome::Err(ErrorKind::Reasoning) },
        MonitorEvent::OpEnd { operation: Operation::Realize, duration: Duration::from_millis(5), outcome: MonitorOutcome::Err(ErrorKind::Reasoning) },
        MonitorEvent::MemorySample { bytes: 2 * 1024 * 1024 * 1024 },
        MonitorEvent::ConsistencyResult { consistent: false },
        MonitorEvent::OpEnd { operation: Operation::Materialize, duration: Duration::from_millis(5), outcome: MonitorOutcome::Err(ErrorKind::Reasoning) },
        MonitorEvent::OpEnd { operation: Operation::Classify, duration: Duration::from_millis(5), outcome: MonitorOutcome::Ok },
        MonitorEvent::OpEnd { operation: Operation::Load, duration: Duration::from_millis(5), outcome: MonitorOutcome::Ok },
        MonitorEvent::OpEnd { operation: Operation::Classify, duration: Duration::from_millis(5), outcome: MonitorOutcome::Ok },
    ];
    // spec_missed_success needs a window with errors but no success: use the
    // same fixed 4-event error-first sequence as the deterministic Rust test.
    let error_first: Vec<MonitorEvent> = vec![
        MonitorEvent::OpEnd { operation: Operation::Load, duration: Duration::from_millis(5), outcome: MonitorOutcome::Err(ErrorKind::Reasoning) },
        MonitorEvent::MemorySample { bytes: 1024 },
        MonitorEvent::OpEnd { operation: Operation::Classify, duration: Duration::from_millis(5), outcome: MonitorOutcome::Err(ErrorKind::Reasoning) },
        MonitorEvent::ConsistencyResult { consistent: false },
    ];
    let feed: &[MonitorEvent] = if name == "spec_missed_success" { &error_first } else { &events };
    let t1 = Instant::now();
    for event in feed {
        sink.emit(*event);
    }
    thread::sleep(Duration::from_millis(30)); // bounded settle for the worker thread
    let feed_ms = t1.elapsed().as_millis();
    let violations = sink.stats().total_violations;
    sink.shutdown();
    println!("{name},1,{violations},{setup_ms},{feed_ms}");
}
RS
cmdlog "G: CARGO_TARGET_DIR=$REPO_ROOT/target cargo build --release --offline --manifest-path $SB/Cargo.toml"
SB_BIN="$REPO_ROOT/target/release/oxidowl-specbench"
G_BUILD=0
CARGO_TARGET_DIR="$REPO_ROOT/target" cargo build --release --offline \
  --manifest-path "$SB/Cargo.toml" >"$TMP_DIR/g-build.log" 2>&1 || G_BUILD=1
if [[ "$G_BUILD" -eq 0 && -x "$SB_BIN" ]]; then
  for spec_file in "$FIXTURES/specs"/*.rtlola; do
    spec_name="$(basename "$spec_file" .rtlola)"
    for rep in $(seq 1 "$REPS"); do
      cmdlog "G: timeout 60s $SB_BIN $spec_name $spec_file"
      line="$($PYTHON "$OUT/_helpers/timed.py" "$TMP_DIR/g.out" "$TMP_DIR/g.err" 60 \
              "$SB_BIN" "$spec_name" "$spec_file")"
      IFS='|' read -r grc elapsed rss errlines <<<"$line"
      result="$(head -n 1 "$TMP_DIR/g.out" 2>/dev/null || true)"
      # harness prints: spec,ok,violations,setup_ms,feed_ms
      IFS=',' read -r rname rok rviol rsetup rfeed <<<"$result"
      if [[ "$grc" == "0" && -n "$rname" ]]; then
        printf '%s,%s,%s,%s,%s,%s\n' "$spec_name" "$rep" "${rsetup:-0}" "${rfeed:-0}" "${rviol:-0}" "${rok:-0}" >>"$G_CSV"
        log "[G] $spec_name rep $rep: setup=${rsetup}ms feed=${rfeed}ms violations=${rviol} ok=${rok}"
      else
        printf '%s,%s,0,0,0,0\n' "$spec_name" "$rep" >>"$G_CSV"
        log "[G] $spec_name rep $rep: FAILED rc=$grc err='$(tail -n 1 "$TMP_DIR/g.err" | tr '\n' ' ')'"
      fi
    done
  done
else
  reason="$(tail -n 3 "$TMP_DIR/g-build.log" 2>/dev/null | tr '\n' ' ')"
  printf '# SKIPPED: specbench could not be built: %s\n' "$reason" >>"$G_CSV"
  log "[G] SKIPPED: specbench build failed: $reason"
fi

# ---- stop server, then plot -------------------------------------------------
for pid in ${SERVER_PIDS[@]+"${SERVER_PIDS[@]}"}; do kill -TERM "$pid" 2>/dev/null || true; done
sleep 0.3
for pid in ${SERVER_PIDS[@]+"${SERVER_PIDS[@]}"}; do kill -9 "$pid" 2>/dev/null || true; done
SERVER_PIDS=()

log "[plot] python3 $PLOTTER --out $OUT"
cmdlog "plot: python3 $PLOTTER --out $OUT"
"$PYTHON" "$PLOTTER" --out "$OUT" || log "[plot] plotter returned non-zero"

log "[done] CSVs and PNGs in $OUT"
ls -1 "$OUT"/*.csv "$OUT"/*.png "$OUT"/summary.md 2>/dev/null || true
exit 0
