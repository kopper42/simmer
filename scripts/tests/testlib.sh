# shellcheck shell=bash
# shellcheck disable=SC2034  # SCRIPTS and RC are used by the test files
# Minimal test helpers for the shell script tests. Sourced by scripts/tests/*.test.sh.

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
SCRIPTS="$REPO_ROOT/scripts"
T_PASS=0
T_FAIL=0
T_CURRENT=""

TMP_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/recipe-script-tests.XXXXXX")"
trap 'rm -rf "$TMP_ROOT"' EXIT

t_begin() { T_CURRENT="$1"; }
t_ok() { T_PASS=$((T_PASS + 1)); printf '  ok   %s: %s\n' "$T_CURRENT" "$1"; }
t_bad() { T_FAIL=$((T_FAIL + 1)); printf '  FAIL %s: %s\n' "$T_CURRENT" "$1"; }

assert_eq() {  # expected actual message
  if [ "$1" = "$2" ]; then t_ok "$3"; else t_bad "$3 (expected '$1', got '$2')"; fi
}
assert_true() {  # message command...
  local m="$1"; shift
  if "$@"; then t_ok "$m"; else t_bad "$m"; fi
}
assert_false() {
  local m="$1"; shift
  if "$@"; then t_bad "$m"; else t_ok "$m"; fi
}
assert_contains() {  # file-or-string needle message
  local hay="$1"
  [ -f "$hay" ] && hay="$(cat "$hay")"
  if [[ "$hay" == *"$2"* ]]; then t_ok "$3"; else t_bad "$3 (missing '$2')"; printf '%s\n' "$hay" | sed 's/^/        | /' | tail -n 20; fi
}
assert_not_contains() {
  local hay="$1"
  [ -f "$hay" ] && hay="$(cat "$hay")"
  if [[ "$hay" != *"$2"* ]]; then t_ok "$3"; else t_bad "$3 (unexpected '$2')"; fi
}

# run_capture OUTFILE command...: run, capture stdout+stderr, return the exit code in $RC
run_capture() {
  local out="$1"; shift
  set +e
  "$@" > "$out" 2>&1
  RC=$?
  set -e
}

t_summary() {
  printf '%s: %d passed, %d failed\n' "$(basename "$0")" "$T_PASS" "$T_FAIL"
  [ "$T_FAIL" = 0 ]
}
