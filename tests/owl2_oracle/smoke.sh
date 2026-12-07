#!/usr/bin/env bash
# smoke.sh — smoke-test the differential oracle harness.
#
# 1. consistency + classification over five small ontologies-test fixtures
# 2. entailment over a true and a false fixture pair
#
# Exit codes: 0 = no divergence and no inconclusive row, 1 = divergence,
# 2 = inconclusive row only, 64 = setup problem.

set -u

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
DIFF="$REPO_ROOT/scripts/oracle/diff_oxidowl.sh"

cd "$REPO_ROOT" || exit 64

for bin in \
  "${OXIDOWL_BIN:-$REPO_ROOT/target/release/oxidowl}" \
  "${HERMIT_JAR:-$REPO_ROOT/test-reasoners/org.semanticweb.hermit-packaged-1.4.6.519-SNAPSHOT.jar}"; do
  [ -e "$bin" ] || { echo "smoke: missing prerequisite: $bin" >&2; echo "smoke: build oxidowl (cargo build --release); see scripts/oracle/README.md" >&2; exit 64; }
done
KONCLUDE_BIN="${KONCLUDE_BIN:-$REPO_ROOT/test-reasoners/Konclude/build/Release/Konclude.app/Contents/MacOS/Konclude}"
if [ ! -x "$KONCLUDE_BIN" ]; then
  echo "smoke: Konclude binary not found ($KONCLUDE_BIN) - konclude cells will be UNSUPPORTED" >&2
  echo "smoke: build recipe: see scripts/oracle/README.md 'Building Konclude'" >&2
fi

FIXTURES=(
  ontologies-test/greenhouse.ofn
  ontologies-test/test_arrow_iri.ofn
  ontologies-test/test_arrow_in_iri.owl
  ontologies-test/test_ontology.owl
  ontologies-test/simple_test.owl
)

rc=0

echo "=== consistency ==="
bash "$DIFF" consistency "${FIXTURES[@]}" || rc=$?

echo
echo "=== classification ==="
bash "$DIFF" classification "${FIXTURES[@]}" || { [ $? -eq 1 ] && rc=1 || true; }

echo
echo "=== entailment (true pair) ==="
bash "$DIFF" entailment \
  tests/owl2_oracle/fixtures/entail-premise.ofn \
  tests/owl2_oracle/fixtures/entail-conclusion.ofn || { [ $? -eq 1 ] && rc=1 || true; }

echo
echo "=== entailment (false pair) ==="
bash "$DIFF" entailment \
  tests/owl2_oracle/fixtures/entail-premise.ofn \
  tests/owl2_oracle/fixtures/entail-not.ofn || { [ $? -eq 1 ] && rc=1 || true; }

echo
echo "smoke: overall exit $rc (0=all AGREE, 1=DIVERGE present, 2=INCONCLUSIVE only)"
exit "$rc"
