# Helpers shared by the scripts in scripts/ci. Sourced, not run.
# shellcheck shell=bash

# apt_install PKG... : install Debian packages when the container allows it (root, apt-get).
# Does nothing when CI_SKIP_APT=1, so the scripts also run where the tools are already there.
apt_install() {
  [ "${CI_SKIP_APT:-0}" = 1 ] && return 0
  command -v apt-get >/dev/null 2>&1 || { echo "ci: no apt-get here; expecting these to be installed: $*" >&2; return 0; }
  [ "$(id -u)" = 0 ] || { echo "ci: not root; expecting these to be installed: $*" >&2; return 0; }
  echo "ci: installing $*"
  export DEBIAN_FRONTEND=noninteractive
  apt-get update -qq
  apt-get install -y -qq --no-install-recommends "$@" >/dev/null
}

# need CMD PKG : install PKG when CMD is missing, then insist that CMD exists.
need() {
  command -v "$1" >/dev/null 2>&1 || apt_install "$2"
  command -v "$1" >/dev/null 2>&1 || { echo "ci: '$1' is missing (package $2)" >&2; exit 2; }
}

# wait_for_postgres URL [SECONDS] : wait until the server in a postgres:// URL accepts TCP
# connections. A service container is started together with the job, not before it. The official
# image listens on TCP only after its first-start setup, so an open port means "ready".
wait_for_postgres() {
  local url="$1" tries="${2:-90}" rest hostport host port
  rest="${url#*://}"; rest="${rest%%/*}"; hostport="${rest##*@}"
  host="${hostport%%:*}"; port=5432
  [ "$hostport" != "$host" ] && port="${hostport##*:}"
  for _ in $(seq 1 "$tries"); do
    if (exec 3<>"/dev/tcp/$host/$port") 2>/dev/null; then
      echo "ci: Postgres answers on $host:$port"
      return 0
    fi
    sleep 1
  done
  echo "ci: no Postgres on $host:$port after ${tries}s" >&2
  return 1
}
