#!/usr/bin/env bash
# The two copies of the test workflow, .forgejo/workflows/test.yml and
# .github/workflows/test.yml, are the same except for their runs-on lines (docs/CI.md).
set -euo pipefail
. "$(dirname "$0")/testlib.sh"
f="$REPO_ROOT/.forgejo/workflows/test.yml"
g="$REPO_ROOT/.github/workflows/test.yml"

t_begin "workflow copies"
if [ ! -f "$f" ] || [ ! -f "$g" ]; then
  assert_true "both copies exist" test -f "$f" -a -f "$g"
else
  strip() { sed -E 's/^( *runs-on: ).*/\1RUNNER/' "$1"; }
  if diff <(strip "$f") <(strip "$g") > "$TMP_ROOT/diff"; then
    t_ok "the copies differ in runs-on only"
  else
    t_bad "the copies differ in more than runs-on:"
    sed 's/^/        | /' "$TMP_ROOT/diff"
  fi
  assert_eq "$(grep -c 'runs-on:' "$f")" "$(grep -c 'runs-on:' "$g")" "the same number of jobs"
  assert_false "the GitHub copy does not use the Forgejo runner label" grep -qE '^ *runs-on: docker$' "$g"
fi

echo "workflows.test.sh: $T_PASS passed, $T_FAIL failed"
[ "$T_FAIL" = 0 ]
