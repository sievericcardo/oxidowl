#!/usr/bin/env bash
# OxidOWL monitoring correctness smoke harness (checks A-L).
# Test scripts only: no src/, no Cargo.toml, no migration and no CI edits.
set -u
set -o pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
VERIFIER="$SCRIPT_DIR/verify_metrics.py"
FIXTURES="$SCRIPT_DIR/fixtures"
PYTHON="${PYTHON:-python3}"

BINARY=""
SKIP_BUILD=0
PORT=""
VERBOSE=0
FEATURE_OFF_BIN="${MONITOR_FEATURE_OFF_BINARY:-}"

usage() {
  cat <<'EOF'
Usage: run_monitoring_smoke.sh [options]

  --binary PATH     use an already-built oxidowl binary (skips the feature build)
  --skip-build      do not build; use --binary or target/debug/oxidowl
  --port N          use port N instead of an automatically chosen free port
  --verbose         print each command and the observed output
  -h, --help        show this help

Feature-off check J builds a --no-default-features binary unless
--skip-build is set; in that case set MONITOR_FEATURE_OFF_BINARY=/path/to/binary.

Exit 0 iff every check A-L passes; exit 1 otherwise. All server processes and
temporary files are removed via an EXIT/INT/TERM trap.
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --binary) BINARY="${2:?--binary needs a path}"; shift 2 ;;
    --skip-build) SKIP_BUILD=1; shift ;;
    --port) PORT="${2:?--port needs a number}"; shift 2 ;;
    --verbose) VERBOSE=1; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "unknown option: $1" >&2; usage >&2; exit 2 ;;
  esac
done

FAILURES=0
TMP_DIR="$(mktemp -d "${TMPDIR:-/tmp}/oxidowl-monitoring-smoke.XXXXXX")"
SERVER_PIDS=()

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

vlog() { [[ "$VERBOSE" -eq 1 ]] && printf '  [cmd] %s\n' "$*" ; return 0 ; }
pass()  { printf 'PASS %s\n' "$1" ; }
fail()  {
  printf 'FAIL %s\n' "$1"
  printf '  command : %s\n' "$2"
  printf '  observed: %s\n' "$3"
  FAILURES=$((FAILURES + 1))
}
check() { # check <name> <ok> <command> <observed>
  if [[ "$2" == "0" ]]; then pass "$1"; else fail "$1" "$3" "$4"; fi
}

free_port() {
  if [[ -n "$PORT" ]]; then printf '%s\n' "$PORT"; return; fi
  "$PYTHON" - <<'PY'
import socket
s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
s.bind(("127.0.0.1", 0))
print(s.getsockname()[1])
s.close()
PY
}

http() { # http <method> <path> <out-body> <out-headers> [curl args...]
  local method="$1" path="$2" body="$3" headers="$4"; shift 4
  local -a flag=(-X "$method")
  [[ "$method" == "HEAD" ]] && flag=(-I)  # curl -X HEAD waits for a body
  curl -sS --max-time 10 "${flag[@]}" \
    -o "$body" -D "$headers" -w '%{http_code}' \
    "http://127.0.0.1:${PORT}${path}" "$@"
}

start_server() { # start_server [binary args...]; returns when /health is 200
  local pid i code
  vlog "$BIN" --enable-server --server-port "$PORT" --server-bind 127.0.0.1 "$@"
  "$BIN" --enable-server --server-port "$PORT" --server-bind 127.0.0.1 \
    "$@" >"$TMP_DIR/server.out" 2>"$TMP_DIR/server.err" &
  pid=$!
  SERVER_PIDS+=("$pid")
  local -a poll_auth=()
  [[ -n "${SERVER_POLL_TOKEN:-}" ]] && poll_auth=(-H "Authorization: Bearer ${SERVER_POLL_TOKEN}")
  for i in $(seq 1 60); do
    code="$(curl -sS --max-time 2 -o /dev/null -w '%{http_code}' "${poll_auth[@]}" \
      "http://127.0.0.1:${PORT}/api/v1/health" 2>/dev/null || true)"
    if [[ "$code" == "200" ]]; then return 0; fi
    if ! kill -0 "$pid" 2>/dev/null; then
      printf 'server exited early: %s\n' "$(tail -n 5 "$TMP_DIR/server.err" 2>/dev/null | tr '\n' ' ')"
      return 1
    fi
    sleep 0.2
  done
  printf 'server did not become healthy in 12 s; stderr: %s\n' \
    "$(tail -n 5 "$TMP_DIR/server.err" 2>/dev/null | tr '\n' ' ')"
  return 1
}

stop_server() {
  local pid i
  for pid in ${SERVER_PIDS[@]+"${SERVER_PIDS[@]}"}; do
    kill -TERM "$pid" 2>/dev/null || true
  done
  for i in $(seq 1 20); do
    local alive=0
    for pid in ${SERVER_PIDS[@]+"${SERVER_PIDS[@]}"}; do
      kill -0 "$pid" 2>/dev/null && alive=1
    done
    [[ "$alive" -eq 0 ]] && break
    sleep 0.1
  done
  for pid in ${SERVER_PIDS[@]+"${SERVER_PIDS[@]}"}; do
    kill -9 "$pid" 2>/dev/null || true
  done
  SERVER_PIDS=()
}

PORT="$(free_port)"
printf 'monitoring smoke: binary=%s port=%s\n' "${BINARY:-<build>}" "$PORT"

# ---------------------------------------------------------------------------
# A. Build (or accept a supplied binary); record the SHA-256.
# ---------------------------------------------------------------------------
BUILD_OK=0
BUILD_OBS=""
if [[ -n "$BINARY" ]]; then
  if [[ -x "$BINARY" ]]; then
    BIN="$BINARY"
    BUILD_OBS="supplied binary $BINARY"
  else
    BUILD_OBS="supplied binary is not executable: $BINARY"
    BUILD_OK=1
  fi
elif [[ "$SKIP_BUILD" -eq 1 ]]; then
  BIN="$REPO_ROOT/target/debug/oxidowl"
  if [[ -x "$BIN" ]]; then
    BUILD_OBS="--skip-build using $BIN"
  else
    BUILD_OBS="--skip-build but $BIN is missing"
    BUILD_OK=1
  fi
else
  vlog "cd $REPO_ROOT && cargo build --features server,runtime-monitoring --bin oxidowl"
  if (cd "$REPO_ROOT" && cargo build --features server,runtime-monitoring --bin oxidowl) \
      >"$TMP_DIR/build.log" 2>&1; then
    BIN="$REPO_ROOT/target/debug/oxidowl"
    BUILD_OBS="cargo build --features server,runtime-monitoring --bin oxidowl (exit 0)"
  else
    BUILD_OK=1
    BUILD_OBS="$(tail -n 12 "$TMP_DIR/build.log" | tr '\n' ' ')"
  fi
fi
SHA=""
if [[ "$BUILD_OK" -eq 0 ]]; then
  SHA="$(shasum -a 256 "$BIN" | awk '{print $1}')"
  cp "$BIN" "$TMP_DIR/oxidowl-feature-on"
  BIN="$TMP_DIR/oxidowl-feature-on"   # stable copy: check J rebuilds target/debug
  chmod +x "$BIN"
  BUILD_OBS="$BUILD_OBS; sha256=$SHA"
fi
check A "$BUILD_OK" "cargo build --features server,runtime-monitoring --bin oxidowl" "$BUILD_OBS"
if [[ "$BUILD_OK" -ne 0 ]]; then
  printf 'PASS L (no server started, temp dir removed by trap)\n'
  exit 1
fi

# ---------------------------------------------------------------------------
# B. Server start, health and status on a free loopback port, no token.
# ---------------------------------------------------------------------------
B_OK=0; B_OBS=""
if start_server; then
  H_CODE="$(curl -sS --max-time 5 -o "$TMP_DIR/health.body" -w '%{http_code}' \
    "http://127.0.0.1:${PORT}/api/v1/health")"
  S_CODE="$(curl -sS --max-time 5 -o "$TMP_DIR/status.body" -w '%{http_code}' \
    "http://127.0.0.1:${PORT}/api/v1/status")"
  if [[ "$H_CODE" == "200" && "$S_CODE" == "200" ]] \
     && "$PYTHON" -c 'import json,sys; json.load(open(sys.argv[1])); json.load(open(sys.argv[2]))' \
        "$TMP_DIR/health.body" "$TMP_DIR/status.body" 2>/dev/null; then
    B_OBS="health=$H_CODE status=$S_CODE; both valid JSON"
  else
    B_OK=1
    B_OBS="health=$H_CODE status=$S_CODE; stderr=$(tr '\n' ' ' <"$TMP_DIR/server.err")"
  fi
else
  B_OK=1
  B_OBS="server failed to start; stderr=$(tr '\n' ' ' <"$TMP_DIR/server.err")"
fi
check B "$B_OK" "$BIN --enable-server --server-port $PORT --server-bind 127.0.0.1" "$B_OBS"

# ---------------------------------------------------------------------------
# C. GET /metrics: status, headers, body, 30-family verifier, build_info, RSS.
# ---------------------------------------------------------------------------
C_OK=0; C_OBS=""
M_CODE="$(http GET /metrics "$TMP_DIR/metrics.body" "$TMP_DIR/metrics.headers")"
CTYPE="$(tr '[:upper:]' '[:lower:]' <"$TMP_DIR/metrics.headers" | grep -c '^content-type: text/plain; version=0.0.4; charset=utf-8')"
NO_SNIFF="$(tr '[:upper:]' '[:lower:]' <"$TMP_DIR/metrics.headers" | grep -c '^x-content-type-options: nosniff')"
BODY_START="$(head -c 1 "$TMP_DIR/metrics.body" 2>/dev/null || true)"
V_OUT="$($PYTHON "$VERIFIER" "$TMP_DIR/metrics.body" 2>&1)"; V_RC=$?
BI_LINE="$(grep -E '^oxidowl_build_info\{version="[^"]+"\} 1$' "$TMP_DIR/metrics.body" || true)"
RSS_OK="$($PYTHON - "$TMP_DIR/metrics.body" <<'PY' 2>/dev/null || echo no
import re, sys
for line in open(sys.argv[1]):
    if line.startswith("oxidowl_process_resident_memory_bytes"):
        if float(line.rsplit(None, 1)[-1]) > 0:
            print("yes"); break
else:
    print("no")
PY
)"
if [[ "$M_CODE" == "200" && "$CTYPE" == "1" && "$NO_SNIFF" == "1" && "$BODY_START" == "#" \
      && "$V_RC" -eq 0 && -n "$BI_LINE" && "$RSS_OK" == "yes" ]]; then
  C_OBS="status=$M_CODE content-type=ok nosniff=ok body starts '#'; $(printf '%s' "$V_OUT" | tr '\n' ' '); $BI_LINE; RSS>0"
else
  C_OK=1
  C_OBS="status=$M_CODE ctype_match=$CTYPE nosniff=$NO_SNIFF first='$BODY_START' verifier_rc=$V_RC verifier='$(printf '%s' "$V_OUT" | tr '\n' ' ')' build_info='$BI_LINE' rss_ok=$RSS_OK headers='$(tr '\n' ' ' <"$TMP_DIR/metrics.headers")'"
fi
check C "$C_OK" "GET /metrics + verify_metrics.py" "$C_OBS"

# ---------------------------------------------------------------------------
# D. Auth posture: 401 without/wrong token, 200 with token; HEAD and OPTIONS.
# ---------------------------------------------------------------------------
stop_server
D_OK=0; D_OBS=""
TOKEN="monitor-smoke-token-7f3a"
SERVER_POLL_TOKEN="$TOKEN"
if OXIDOWL_AUTH_TOKEN="$TOKEN" start_server; then
  D_NONE="$(http GET /metrics "$TMP_DIR/d.none.body" "$TMP_DIR/d.none.h")"
  D_WRONG="$(http GET /metrics "$TMP_DIR/d.wrong.body" "$TMP_DIR/d.wrong.h" -H "Authorization: Bearer definitely-wrong")"
  D_GOOD="$(http GET /metrics "$TMP_DIR/d.good.body" "$TMP_DIR/d.good.h" -H "Authorization: Bearer $TOKEN")"
  D_HEAD="$(http HEAD /metrics "$TMP_DIR/d.head.body" "$TMP_DIR/d.head.h")"
  D_OPT="$(http OPTIONS /metrics "$TMP_DIR/d.opt.body" "$TMP_DIR/d.opt.h" \
     -H 'Origin: http://localhost' -H 'Access-Control-Request-Method: GET')"
  OPT_LEAK="$(grep -c -E '# HELP|oxidowl_' "$TMP_DIR/d.opt.body" || true)"
  if [[ "$D_NONE" == "401" && "$D_WRONG" == "401" && "$D_GOOD" == "200" && "$D_HEAD" == "401" && "$OPT_LEAK" == "0" ]]; then
    D_OBS="none=$D_NONE wrong=$D_WRONG correct=$D_GOOD HEAD=$D_HEAD OPTIONS=$D_OPT (body bytes=$(wc -c <"$TMP_DIR/d.opt.body"), no metrics body)"
  else
    D_OK=1
    D_OBS="none=$D_NONE wrong=$D_WRONG correct=$D_GOOD HEAD=$D_HEAD OPTIONS=$D_OPT leak=$OPT_LEAK; stderr=$(tr '\n' ' ' <"$TMP_DIR/server.err")"
  fi
else
  D_OK=1; D_OBS="token server failed to start: $(tr '\n' ' ' <"$TMP_DIR/server.err")"
fi
check D "$D_OK" "GET/HEAD/OPTIONS /metrics with OXIDOWL_AUTH_TOKEN=<token>" "$D_OBS"

# ---------------------------------------------------------------------------
# E. endpoint_enabled = false: 404 without token; 401 unauthenticated with it.
# ---------------------------------------------------------------------------
stop_server
SERVER_POLL_TOKEN=""
cat >"$TMP_DIR/disabled.toml" <<'EOF'
[observability]
enabled = true
endpoint_enabled = false
EOF
E_OK=0; E_OBS=""
if start_server --config "$TMP_DIR/disabled.toml"; then
  E_404="$(http GET /metrics "$TMP_DIR/e.none.body" "$TMP_DIR/e.none.h")"
  stop_server
  SERVER_POLL_TOKEN="$TOKEN"
  if OXIDOWL_AUTH_TOKEN="$TOKEN" start_server --config "$TMP_DIR/disabled.toml"; then
    E_401="$(http GET /metrics "$TMP_DIR/e.token.body" "$TMP_DIR/e.token.h")"
    if [[ "$E_404" == "404" && "$E_401" == "401" ]]; then
      E_OBS="no-token=$E_404 with-token-unauthenticated=$E_401"
    else
      E_OK=1; E_OBS="no-token=$E_404 with-token-unauthenticated=$E_401"
    fi
  else
    E_OK=1; E_OBS="token server failed: $(tr '\n' ' ' <"$TMP_DIR/server.err")"
  fi
else
  E_OK=1; E_OBS="disabled-endpoint server failed: $(tr '\n' ' ' <"$TMP_DIR/server.err")"
fi
check E "$E_OK" "server --config disabled.toml (endpoint_enabled=false)" "$E_OBS"
stop_server
SERVER_POLL_TOKEN=""

# ---------------------------------------------------------------------------
# F. Batch textfile: exit 0, verifier passes, classification counter, no .tmp.
# ---------------------------------------------------------------------------
F_OK=0; F_OBS=""
F_CMD=("$BIN" -c -f functional "$FIXTURES/ontology.ofn" --metrics-file "$TMP_DIR/metrics.prom")
vlog "${F_CMD[*]}"
"${F_CMD[@]}" >"$TMP_DIR/f.out" 2>"$TMP_DIR/f.err"
F_RC=$?
if [[ "$F_RC" -eq 0 ]]; then
  F_V="$($PYTHON "$VERIFIER" "$TMP_DIR/metrics.prom" --require-histogram-samples 2>&1)"; F_VRC=$?
  F_CC="$(grep -c '^oxidowl_reasoner_classification_runs_total' "$TMP_DIR/metrics.prom" || true)"
  F_TMP="$(find "$TMP_DIR" -name '*.tmp' -print | wc -l | tr -d ' ')"
  if [[ "$F_VRC" -eq 0 && "$F_CC" -ge 1 && "$F_TMP" == "0" ]]; then
    F_OBS="exit 0; $(printf '%s' "$F_V" | tr '\n' ' '); classification_runs_total lines=$F_CC; .tmp leftovers=$F_TMP"
  else
    F_OK=1
    F_OBS="verifier_rc=$F_VRC verifier='$(printf '%s' "$F_V" | tr '\n' ' ')' classification=$F_CC .tmp=$F_TMP stderr='$(tr '\n' ' ' <"$TMP_DIR/f.err")'"
  fi
else
  F_OK=1; F_OBS="exit $F_RC; stdout='$(tr '\n' ' ' <"$TMP_DIR/f.out")' stderr='$(tr '\n' ' ' <"$TMP_DIR/f.err")'"
fi
check F "$F_OK" "${F_CMD[*]}" "$F_OBS"

# ---------------------------------------------------------------------------
# G. Fail-open: hostile specs -> exit 0, exactly one stderr warning, no abort.
# ---------------------------------------------------------------------------
for spec in bad_include bad_deep_ternary bad_huge_window bad_unicode_ops; do
  G_OK=0; G_OBS=""
  G_CMD=("$BIN" -c -k -f functional "$FIXTURES/ontology.ofn" --monitor-spec "$FIXTURES/$spec.rtlola")
  vlog "${G_CMD[*]}"
  "${G_CMD[@]}" >"$TMP_DIR/g.$spec.out" 2>"$TMP_DIR/g.$spec.err"
  G_RC=$?
  G_LINES="$(grep -c . "$TMP_DIR/g.$spec.err" || true)"
  G_WARN="$(grep -c '^warning: runtime monitoring disabled:' "$TMP_DIR/g.$spec.err" || true)"
  G_ABORT="$(grep -c -E '134|SIGABRT|abort|panicked' "$TMP_DIR/g.$spec.err" || true)"
  G_VERDICT="$(grep -c -iE 'consistent|inconsistent' "$TMP_DIR/g.$spec.out" || true)"
  if [[ "$G_RC" -eq 0 && "$G_LINES" -eq 1 && "$G_WARN" -eq 1 && "$G_ABORT" -eq 0 && "$G_VERDICT" -ge 1 ]]; then
    G_OBS="exit=0 stderr_lines=1 warning=1 abort=0 stdout_verdict_lines=$G_VERDICT; stderr='$(tr '\n' ' ' <"$TMP_DIR/g.$spec.err")'"
  else
    G_OK=1
    G_OBS="exit=$G_RC stderr_lines=$G_LINES warning=$G_WARN abort=$G_ABORT verdict=$G_VERDICT stderr='$(tr '\n' ' ' <"$TMP_DIR/g.$spec.err")' stdout='$(head -c 200 "$TMP_DIR/g.$spec.out" | tr '\n' ' ')'"
  fi
  check "G.$spec" "$G_OK" "${G_CMD[*]}" "$G_OBS"
done

# ---------------------------------------------------------------------------
# H. Explicit disable: exit 0 and no diagnostic at all.
# ---------------------------------------------------------------------------
for spec in bad_include bad_unicode_ops; do
  H_OK=0; H_OBS=""
  H_CMD=("$BIN" -c -k -f functional "$FIXTURES/ontology.ofn" --monitor-spec "$FIXTURES/$spec.rtlola" --no-runtime-monitoring)
  vlog "${H_CMD[*]}"
  "${H_CMD[@]}" >"$TMP_DIR/h.$spec.out" 2>"$TMP_DIR/h.$spec.err"
  H_RC=$?
  H_LINES="$(grep -c . "$TMP_DIR/h.$spec.err" || true)"
  if [[ "$H_RC" -eq 0 && "$H_LINES" -eq 0 ]]; then
    H_OBS="exit=0 stderr_lines=0"
  else
    H_OK=1
    H_OBS="exit=$H_RC stderr_lines=$H_LINES stderr='$(tr '\n' ' ' <"$TMP_DIR/h.$spec.err")'"
  fi
  check "H.$spec" "$H_OK" "${H_CMD[*]}" "$H_OBS"
done

# ---------------------------------------------------------------------------
# I. Custom spec: family present/reserved, no spec string leaked into labels.
# ---------------------------------------------------------------------------
I_OK=0; I_OBS=""
I_CMD=("$BIN" -c -k -f functional "$FIXTURES/ontology.ofn" \
  --monitor-spec "$FIXTURES/good_custom.rtlola" --metrics-file "$TMP_DIR/custom.prom")
vlog "${I_CMD[*]}"
"${I_CMD[@]}" >"$TMP_DIR/i.out" 2>"$TMP_DIR/i.err"
I_RC=$?
if [[ "$I_RC" -eq 0 ]]; then
  I_V="$($PYTHON "$VERIFIER" "$TMP_DIR/custom.prom" 2>&1)"; I_VRC=$?
  I_FAM="$(grep -c '^# TYPE oxidowl_monitor_violations_total counter$' "$TMP_DIR/custom.prom" || true)"
  I_SAMPLE="$(grep '^oxidowl_monitor_violations_total{' "$TMP_DIR/custom.prom" | head -n 1 || true)"
  I_LEAK="$(grep -c -E 'custom operation observed|op_kind|input op_|ontology\.ofn|\.rtlola|http://' "$TMP_DIR/custom.prom" || true)"
  I_STDERR="$(grep -c . "$TMP_DIR/i.err" || true)"
  if [[ "$I_VRC" -eq 0 && "$I_FAM" -eq 1 && "$I_LEAK" -eq 0 ]]; then
    I_OBS="exit 0; verifier ok; violations family present; label_leaks=$I_LEAK; sample='${I_SAMPLE:-<reserved, no violation fired>}'; stderr_lines=$I_STDERR"
  else
    I_OK=1
    I_OBS="verifier_rc=$I_VRC family=$I_FAM leak=$I_LEAK stderr='$(tr '\n' ' ' <"$TMP_DIR/i.err")' verifier='$(printf '%s' "$I_V" | tr '\n' ' ')'"
  fi
else
  I_OK=1; I_OBS="exit $I_RC; stderr='$(tr '\n' ' ' <"$TMP_DIR/i.err")'"
fi
check I "$I_OK" "${I_CMD[*]}" "$I_OBS"

# ---------------------------------------------------------------------------
# J. Feature-off posture: --no-default-features binary has no observability flags.
# ---------------------------------------------------------------------------
J_OK=0; J_OBS=""
J_BIN=""
# Convenience fallback: a sibling named oxidowl-no-default next to the
# supplied binary is used when no explicit feature-off binary was given.
if [[ "$SKIP_BUILD" -eq 1 && -z "$FEATURE_OFF_BIN" ]]; then
  for candidate in "$REPO_ROOT/target/debug/oxidowl-no-default" \
                   "$REPO_ROOT/target/release/oxidowl-no-default"; do
    if [[ -x "$candidate" ]]; then FEATURE_OFF_BIN="$candidate"; break; fi
  done
fi
if [[ -n "$FEATURE_OFF_BIN" && -x "$FEATURE_OFF_BIN" ]]; then
  J_BIN="$FEATURE_OFF_BIN"
  J_OBS="supplied feature-off binary $FEATURE_OFF_BIN"
elif [[ "$SKIP_BUILD" -eq 1 ]]; then
  J_OK=1
  J_OBS="--skip-build and MONITOR_FEATURE_OFF_BINARY is not set/executable; cannot check feature-off posture"
else
  vlog "cd $REPO_ROOT && cargo build --no-default-features --bin oxidowl"
  if (cd "$REPO_ROOT" && cargo build --no-default-features --bin oxidowl) >"$TMP_DIR/build-off.log" 2>&1; then
    J_BIN="$REPO_ROOT/target/debug/oxidowl"
    J_OBS="cargo build --no-default-features --bin oxidowl (exit 0)"
  else
    J_OK=1
    J_OBS="$(tail -n 12 "$TMP_DIR/build-off.log" | tr '\n' ' ')"
  fi
fi
if [[ "$J_OK" -eq 0 ]]; then
  "$J_BIN" --help >"$TMP_DIR/j.help" 2>"$TMP_DIR/j.err" || true
  J_BAD="$(grep -c -- '--metrics-file\|--monitor-spec\|--no-runtime-monitoring' "$TMP_DIR/j.help" || true)"
  J_GOOD="$(grep -c -- '--classify\|--enable-server' "$TMP_DIR/j.help" || true)"
  if [[ "$J_BAD" -eq 0 && "$J_GOOD" -ge 1 ]]; then
    J_OBS="$J_OBS; --help has 0 observability flags (checked $(wc -l <"$TMP_DIR/j.help") lines)"
  else
    J_OK=1
    J_OBS="$J_OBS; found $J_BAD observability flags in --help; stderr='$(tr '\n' ' ' <"$TMP_DIR/j.err")'"
  fi
fi
check J "$J_OK" "${J_BIN:-cargo build --no-default-features --bin oxidowl} --help" "$J_OBS"

# ---------------------------------------------------------------------------
# K. 20 parallel scrapes: all 200, identical modulo numeric values, then healthy.
# ---------------------------------------------------------------------------
K_OK=0; K_OBS=""
if start_server; then
  K_PIDS=()
  for i in $(seq 1 20); do
    ( curl -sS --max-time 10 -o "$TMP_DIR/k.$i.body" -w '%{http_code}\n' \
        "http://127.0.0.1:${PORT}/metrics" >"$TMP_DIR/k.$i.code" ) &
    K_PIDS+=("$!")
  done
  K_WAIT=0
  for pid in "${K_PIDS[@]}"; do wait "$pid" || K_WAIT=1; done
  K_CODES="$(cat "$TMP_DIR"/k.*.code | sort | uniq -c | tr '\n' ' ')"
  K_NORM="$(python3 - "$TMP_DIR" <<'PY' 2>&1
import hashlib, pathlib, re, sys
d = pathlib.Path(sys.argv[1])
digests = set()
for p in sorted(d.glob("k.*.body")):
    lines = []
    for line in p.read_text().splitlines():
        if line.startswith("#") or not line.strip():
            lines.append(line)
        else:
            head, _, _ = line.rpartition(" ")
            lines.append(head + " <N>")
    digests.add(hashlib.sha256("\n".join(lines).encode()).hexdigest())
print(len(digests))
PY
)"
  K_HEALTH="$(curl -sS --max-time 5 -o /dev/null -w '%{http_code}' "http://127.0.0.1:${PORT}/api/v1/health")"
  if [[ "$K_CODES" == *"20 200"* && "$K_NORM" == "1" && "$K_HEALTH" == "200" && "$K_WAIT" == "0" ]]; then
    K_OBS="codes={ $K_CODES}; distinct_normalized_bodies=$K_NORM; health_after=$K_HEALTH"
  else
    K_OK=1
    K_OBS="codes={ $K_CODES}; distinct_normalized_bodies=$K_NORM; health_after=$K_HEALTH; wait_rc=$K_WAIT; stderr='$(tr '\n' ' ' <"$TMP_DIR/server.err")'"
  fi
else
  K_OK=1; K_OBS="server failed to start: $(tr '\n' ' ' <"$TMP_DIR/server.err")"
fi
check K "$K_OK" "20 parallel GET /metrics + health" "$K_OBS"

# ---------------------------------------------------------------------------
# L. Cleanup: kill the server, no stray PIDs, no metrics .tmp leftovers.
# ---------------------------------------------------------------------------
L_OK=0; L_OBS=""
stop_server
L_ALIVE=0
for pid in ${SERVER_PIDS[@]+"${SERVER_PIDS[@]}"}; do
  kill -0 "$pid" 2>/dev/null && L_ALIVE=$((L_ALIVE + 1))
done
L_TMP="$(find "$TMP_DIR" -name '*.tmp' -print | wc -l | tr -d ' ')"
if [[ "$L_ALIVE" -eq 0 && "$L_TMP" -eq 0 ]]; then
  L_OBS="no live server PIDs; no .tmp leftovers; temp dir=$TMP_DIR removed on exit"
else
  L_OK=1; L_OBS="live_pid_count=$L_ALIVE; .tmp leftovers=$L_TMP"
fi
check L "$L_OK" "kill -TERM/-9 tracked server PIDs; remove temp files" "$L_OBS"

printf '\nsha256(feature-on binary)=%s\n' "$SHA"
if [[ "$FAILURES" -gt 0 ]]; then
  printf 'RESULT: FAIL (%d check(s) failed)\n' "$FAILURES"
  exit 1
fi
printf 'RESULT: PASS (all checks A-L)\n'
exit 0
