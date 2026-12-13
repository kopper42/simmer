#!/usr/bin/env bash
# Run the tests of the operational shell scripts.
#
# Usage: scripts/test-scripts.sh
#
# Always runs (no root, no network, no database; needs bash, git, tar, coreutils):
#   scripts/tests/build.test.sh     dirty-tree refusal of build-release.sh (no container started)
#   scripts/tests/release.test.sh   install-release.sh / rollback.sh with fake systemctl and curl
#   scripts/tests/migrate.test.sh   migrate-from-recipe-server.sh on a fake installation under the old names
#   scripts/tests/stdio.test.sh     the environment deploy/simmer-mcp-stdio passes on
#   scripts/tests/live.test.sh      target safety checks of e2e_live.py and mcp_live.py (no network)
#   scripts/tests/backup.test.sh    backup-recipes-repo.sh against a temp bare repository
#   scripts/tests/pg-lib.test.sh    URL parsing and safety checks of the database scripts
#   scripts/tests/publishable.test.sh  check-publishable.sh on a throwaway directory
#   scripts/tests/public-tree.test.sh  make-public-tree.sh on a throwaway repository
#   scripts/tests/release-tags.test.sh  image tags of a release; one version everywhere
#   scripts/tests/workflows.test.sh  the Forgejo and GitHub copies of the test workflow agree
#   scripts/check-publishable.sh    this repository holds no names or paths of one particular site
# Runs when its prerequisites are present, otherwise reports SKIP:
#   scripts/tests/db.test.sh        restore-drill.sh and rebuild-index.sh end to end; needs
#                                   TEST_DATABASE_URL (a disposable database), SIMMER_BIN
#                                   (a built binary) and psql. dev/test-scripts-docker.sh
#                                   provides all three against the dev Postgres.
#   ShellCheck lint                 of every script, when shellcheck is installed
set -uo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
failed=0

for t in build release migrate stdio live backup pg-lib publishable public-tree release-tags workflows db; do
  echo "== $t"
  bash "$root/scripts/tests/$t.test.sh" || failed=1
done

echo "== check-publishable"
bash "$root/scripts/check-publishable.sh" || failed=1

echo "== shellcheck"
if command -v shellcheck >/dev/null 2>&1; then
  if shellcheck -x -P "$root/scripts" -S warning \
      "$root"/scripts/*.sh "$root"/scripts/lib/*.sh "$root"/scripts/tests/*.sh \
      "$root"/deploy/simmer-mcp-stdio "$root"/dev/*.sh; then
    echo "shellcheck: clean"
  else
    failed=1
  fi
else
  echo "shellcheck: SKIP (not installed)"
fi

if [ "$failed" = 0 ]; then echo "ALL SCRIPT TESTS PASSED"; else echo "SCRIPT TESTS FAILED"; fi
exit "$failed"
