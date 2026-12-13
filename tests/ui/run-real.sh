#!/usr/bin/env bash
# Run the browser tests that use the REAL server (tests/ui/real/*.test.cjs): each test starts
# examples/ui_server.rs through dev/cargo.sh (dev Postgres, DEV_DB, default dev_glue; it
# TRUNCATEs that database's recipe tables) and a throwaway Git remote. The first run compiles
# the example. Do not run it at the same time as `cargo test` on the same DEV_DB.
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
files=()
args=()
for a in "$@"; do case "$a" in *.test.cjs) files+=("$a") ;; *) args+=("$a") ;; esac; done
[ ${#files[@]} -eq 0 ] && files=(./real/*.test.cjs)
exec "$here/run.sh" "${args[@]}" "${files[@]}"
