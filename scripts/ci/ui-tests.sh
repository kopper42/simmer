#!/usr/bin/env bash
# CI job "ui": the browser tests of the web UI against the stub API (tests/ui/run.sh).
#
# Usage: scripts/ci/ui-tests.sh [extra tests/ui/run.sh args]    run from the repository root
# Needs: a container with Node 20+ and npm. The workflow uses the Playwright image whose tag is
#   the version pinned in tests/ui/package.json; it already holds that version's Chromium.
#   In any other image (node:22-bookworm, say) this script downloads Chromium and the libraries
#   it needs, which takes a root user and apt.
# No database and no Rust build. Network: the npm registry (and the browser download, if needed).
# How to run it by hand and how to read its output: docs/CI.md.
set -euo pipefail
cd "$(dirname "$0")/../.."
. scripts/ci/lib.sh

command -v node >/dev/null 2>&1 || { echo "ci: node not found; run this in a Node or Playwright image" >&2; exit 2; }
command -v npm >/dev/null 2>&1 || { echo "ci: npm not found" >&2; exit 2; }

cd tests/ui
# The version the suite expects is the exact one in package.json, and package-lock.json fixes
# the whole tree: `npm ci` installs exactly that and fails when the two disagree.
want="$(node -p 'require("./package.json").devDependencies.playwright')"
case "$want" in [0-9]*.[0-9]*.[0-9]*) ;; *) echo "ci: tests/ui/package.json must pin an exact playwright version, found '$want'" >&2; exit 2 ;; esac
have="$(node -p 'try { require("./node_modules/playwright/package.json").version } catch (e) { "" }')"
if [ "$have" != "$want" ]; then
  echo "ci: installing playwright $want (npm ci)"
  npm ci --no-audit --no-fund --loglevel=error
fi
have="$(node -p 'require("./node_modules/playwright/package.json").version')"
[ "$have" = "$want" ] || { echo "ci: playwright $have installed, $want wanted" >&2; exit 2; }

# The browser build belongs to the playwright version. Use the one in the image when it is the
# right one, otherwise download it.
if ! node -e 'process.exit(require("fs").existsSync(require("playwright").chromium.executablePath()) ? 0 : 1)'; then
  # In CI the image tag and package.json must agree; a download would hide that they do not.
  if [ -n "${CI:-}" ] && [ "${CI_ALLOW_BROWSER_DOWNLOAD:-0}" != 1 ]; then
    echo "ci: the image has no Chromium for playwright $want: the workflow's Playwright image tag and tests/ui/package.json disagree" >&2
    exit 2
  fi
  echo "ci: no Chromium for playwright $want in this image; downloading it"
  if [ "$(id -u)" = 0 ] && command -v apt-get >/dev/null 2>&1; then
    npx playwright install --with-deps chromium-headless-shell chromium
  else
    npx playwright install chromium-headless-shell chromium
  fi
fi
echo "ci: node $(node --version), playwright $have, $(node -p 'require("playwright").chromium.executablePath()')"

cd ../..
# The hosted runners have 2 cores: give a wait 15 s instead of 5 before it counts as a failure.
export UI_TEST_TIMEOUT_MS="${UI_TEST_TIMEOUT_MS:-15000}"
exec bash tests/ui/run.sh "$@"
