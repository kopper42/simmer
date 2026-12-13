#!/usr/bin/env bash
# Safety checks of scripts/e2e_live.py and scripts/mcp_live.py: no default target, a write run
# needs --disposable-target naming the target, production hosts are refused for writes, and the
# read-only guard refuses write requests. Nothing here opens a network connection (every case is
# refused during argument parsing, or the guard is called directly). Skips without python3.
set -euo pipefail
. "$(dirname "$0")/testlib.sh"
command -v python3 >/dev/null 2>&1 || { echo "live.test.sh: SKIP (no python3)"; exit 0; }
OUT="$TMP_ROOT/out"
for s in e2e_live mcp_live; do
  t_begin "$s"
  run_capture "$OUT" env TOKEN=x python3 "$SCRIPTS/$s.py"
  assert_eq 2 "$RC" "no target: refused"
  assert_contains "$OUT" "required: --target" "says --target is required"
  run_capture "$OUT" env TOKEN=x python3 "$SCRIPTS/$s.py" --target http://127.0.0.1:9/
  assert_eq 2 "$RC" "write run without --disposable-target: refused"
  assert_contains "$OUT" "needs --disposable-target" "says so"
  run_capture "$OUT" env TOKEN=x python3 "$SCRIPTS/$s.py" --target http://127.0.0.1:9/ --disposable-target 127.0.0.1:8080
  assert_eq 2 "$RC" "--disposable-target naming another server: refused"
  run_capture "$OUT" env TOKEN=x python3 "$SCRIPTS/$s.py" --target http://recipes:8080/ --disposable-target recipes:8080
  assert_eq 2 "$RC" "production host: refused even with the flag"
  for h in simmer.example.org 192.0.2.40; do
    run_capture "$OUT" env TOKEN=x SIMMER_PRODUCTION_HOSTS="simmer.example.org, 192.0.2.40" python3 "$SCRIPTS/$s.py" --target "http://$h:8080/" --disposable-target "$h:8080"
    assert_eq 2 "$RC" "SIMMER_PRODUCTION_HOSTS: production host $h refused even with the flag"
  done
  assert_contains "$OUT" "production host" "names the reason"
  run_capture "$OUT" env TOKEN=x RECIPE_PRODUCTION_HOSTS=staging.example python3 "$SCRIPTS/$s.py" --target https://staging.example/ --disposable-target staging.example:443
  assert_eq 2 "$RC" "the older name RECIPE_PRODUCTION_HOSTS adds production hosts too"
done
t_begin "read-only guard"
run_capture "$OUT" python3 -B -c "import sys; sys.path.insert(0, '$SCRIPTS'); import live_target as l; l.guard(False, 'x')
try:
    l.guard(True, 'POST /api/recipes'); print('sent')
except l.ReadOnlyViolation as e: print('refused:', e)"
assert_contains "$OUT" "refused: read-only run: refusing to send POST /api/recipes" "a write request raises in read-only mode"
t_summary
