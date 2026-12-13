#!/usr/bin/env bash
# Wrapper for screenshot.cjs that finds Playwright the same way tests/ui/run.sh does.
# Example: tests/ui/tools/screenshot.sh --route '#/r/garlic-pasta' --login alice --out /tmp/shots
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ui="$(cd "$here/.." && pwd)"
if [ ! -d "$ui/node_modules/playwright" ]; then
  if pw="$(command -v playwright 2>/dev/null)"; then
    nm="$(cd "$(dirname "$(readlink -f "$pw")")/.." && pwd)"
    export NODE_PATH="$nm${NODE_PATH:+:$NODE_PATH}"
  else
    echo "playwright not found: run 'npm install' in tests/ui" >&2; exit 2
  fi
fi
exec node "$here/screenshot.cjs" "$@"
