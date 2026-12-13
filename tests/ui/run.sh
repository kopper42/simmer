#!/usr/bin/env bash
# Run the web UI test suite (Playwright + Chromium against a stub API). Exits non-zero on failure.
# Usage: tests/ui/run.sh [extra node --test args, e.g. --test-name-pattern=editor]
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
cd "$here"

# Find the playwright package: a local `npm install` here wins, else the globally installed CLI.
if [ ! -d node_modules/playwright ]; then
  if pw="$(command -v playwright 2>/dev/null)"; then
    nm="$(cd "$(dirname "$(readlink -f "$pw")")/.." && pwd)"
    [ -d "$nm/playwright" ] || { echo "playwright CLI found at $pw but no playwright package next to it" >&2; exit 2; }
    export NODE_PATH="$nm${NODE_PATH:+:$NODE_PATH}"
  else
    echo "playwright not found: run 'npm ci' in tests/ui (and 'npx playwright install chromium-headless-shell')" >&2
    exit 2
  fi
fi

files=()
args=()
for a in "$@"; do case "$a" in *.test.cjs) files+=("$a") ;; *) args+=("$a") ;; esac; done
[ ${#files[@]} -eq 0 ] && files=(./*.test.cjs)
exec node --test --test-concurrency=1 "${args[@]}" "${files[@]}"
