#!/usr/bin/env bash
# Run cargo for the recipe server inside a Rust container (no local Rust toolchain needed).
#
# Usage: dev/cargo.sh <cargo args...>      run from inside a checkout or a git worktree
#   e.g. dev/cargo.sh test
#        DEV_DB=mybranch dev/cargo.sh test
#
#        DEV_BACKEND=sqlite dev/cargo.sh test      the same suite on SQLite
#
# The container joins the docker network of the throwaway Postgres started by dev/pg.sh, and
# DATABASE_URL / TEST_DATABASE_URL point at database $DEV_DB on it (create it with
# `dev/pg.sh createdb $DEV_DB`). Tests that need Postgres skip cleanly when it is unreachable.
#
# With DEV_BACKEND=sqlite both variables name a SQLite file instead (/tmp/$DEV_DB.sqlite inside
# the container, so it is gone when the command ends; no Postgres is needed). The tests that
# are about Postgres itself say "skipped on SQLite: <reason>" and pass.
#
# Environment (all optional):
#   DEV_BACKEND     postgres or sqlite                          (default postgres)
#   DEV_DB          database name on the dev Postgres          (default recipes_dev)
#   DEV_NETWORK     docker network shared with the dev Postgres (default recipe-dev)
#   DEV_PG_HOST     dev Postgres container name                 (default recipe-dev-pg)
#   DEV_PG_USER / DEV_PG_PASSWORD   credentials of the throwaway Postgres (default recipes/recipes)
#   DEV_RUST_IMAGE  Rust image for development builds           (default rust:1.100.1-bookworm,
#                   the Rust release of the Dockerfile and the test workflows)
#   DEV_CARGO_CACHE host directory for the cargo registry cache (default ~/.cache/recipe-dev/cargo)
#   DEV_BUILD_ROOT  host directory for everything cargo builds  (default /build/cargo when that
#                   exists and is writable, else ~/.cache/recipe-dev/build)
#   DEV_INCREMENTAL 1 switches incremental compilation on       (default off)
#   DEV_SCCACHE     0 builds without sccache                    (default: used when installed)
#   DEV_SCCACHE_SIZE  upper size of the sccache directory       (default 10G)
#   DOCKER          container CLI                               (default docker; podman works)
#
# Where the build goes. Nothing is built inside the checkout:
#   $DEV_BUILD_ROOT/target/<id>   cargo's target directory of this checkout; <id> is a hash of the
#                                 checkout's path, and the file .worktree in it names the checkout
#   $DEV_BUILD_ROOT/sccache       compiled dependencies, shared by all checkouts (see below)
# `target` in the checkout is a symlink to the first one, so target/debug/simmer is where it
# always was. dev/reap-build-dirs.sh removes the directories of checkouts that are gone or idle
# (a daily timer runs it, see dev/README.md).
#
# Dependencies compile once per machine when sccache is there: if $DEV_CARGO_CACHE/bin/sccache
# exists it is used as the rustc wrapper (DEV_SCCACHE=0 switches it off). Install it once with
#   DEV_SCCACHE=0 dev/cargo.sh install sccache --locked --no-default-features --root /cargo
# One build directory for all checkouts (cargo's build.build-dir) would also share them, but
# cargo names this package's own files the same in every checkout, so two worktrees would
# overwrite each other's test binaries while they run. Hence one directory per checkout.
#
# Incremental compilation is off because nearly all runs here are one-shot (an agent or a person
# running the tests once after a change): it would write gigabytes of incremental state per
# checkout that the next run rarely uses. DEV_INCREMENTAL=1 is for an edit-compile loop (sccache
# is then not used: it cannot cache incremental builds).
#
# The checkout (and, for a worktree, the shared .git directory) is mounted at the same path inside
# the container, so `git` works there and build.rs can embed the commit. Release artifacts are
# built differently, with a pinned Debian 13 image: see scripts/build-release.sh.
set -euo pipefail
top="$(git rev-parse --show-toplevel)"
common="$(cd "$top" && cd "$(git rev-parse --git-common-dir)" && pwd)"
db="${DEV_DB:-recipes_dev}"
net="${DEV_NETWORK:-recipe-dev}"
pg="${DEV_PG_HOST:-recipe-dev-pg}"
pg_user="${DEV_PG_USER:-recipes}"
pg_pass="${DEV_PG_PASSWORD:-recipes}"
image="${DEV_RUST_IMAGE:-rust:1.100.1-bookworm}"
cache="${DEV_CARGO_CACHE:-${XDG_CACHE_HOME:-$HOME/.cache}/recipe-dev/cargo}"
docker="${DOCKER:-docker}"
if [ -n "${DEV_BUILD_ROOT:-}" ]; then
  root="$DEV_BUILD_ROOT"
elif [ -d /build/cargo ] && [ -w /build/cargo ]; then
  root=/build/cargo
else
  root="${XDG_CACHE_HOME:-$HOME/.cache}/recipe-dev/build"
fi
id="$(printf '%s' "$top" | sha256sum | cut -c1-12)"
target="$root/target/$id"
mkdir -p "$cache" "$target" "$root/sccache"
root="$(cd "$root" && pwd)"
target="$root/target/$id"
printf '%s\n' "$top" > "$target/.worktree"
# The symlink in the checkout. A real target/ directory from before this layout is left alone
# (cargo no longer writes to it; delete it to get the symlink).
if [ -L "$top/target" ] || [ ! -e "$top/target" ]; then
  ln -sfn "$target" "$top/target"
fi
build_env=(-e CARGO_TARGET_DIR="$target")
if [ "${DEV_INCREMENTAL:-0}" != 1 ]; then
  build_env+=(-e CARGO_INCREMENTAL=0)
  if [ "${DEV_SCCACHE:-1}" != 0 ] && [ -x "$cache/bin/sccache" ]; then
    build_env+=(-e RUSTC_WRAPPER=/cargo/bin/sccache -e SCCACHE_DIR="$root/sccache"
      -e SCCACHE_CACHE_SIZE="${DEV_SCCACHE_SIZE:-10G}")
  fi
fi
case "${DEV_BACKEND:-postgres}" in
  postgres) url="postgres://${pg_user}:${pg_pass}@${pg}/${db}" ;;
  sqlite) url="sqlite:/tmp/${db}.sqlite" ;;
  *) echo "DEV_BACKEND must be postgres or sqlite" >&2; exit 2 ;;
esac
tty=()
[ -t 0 ] && [ -t 1 ] && tty=(-it)
exec "$docker" run --rm "${tty[@]}" -u "$(id -u):$(id -g)" --network "$net" \
  -e CARGO_HOME=/cargo -e HOME=/tmp -e DATABASE_URL="$url" -e TEST_DATABASE_URL="$url" \
  "${build_env[@]}" \
  -v "$cache:/cargo" -v "$top:$top" -v "$common:$common" -v "$root:$root" -w "$PWD" \
  "$image" cargo "$@"
