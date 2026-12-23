#!/usr/bin/env bash
# Run the container image and check what docs/INSTALL.md promises about it.
#
# Usage: scripts/image-test.sh [IMAGE]            default image: simmer:dev
#   scripts/build-image.sh && scripts/image-test.sh
#   DOCKER=podman scripts/build-image.sh -t simmer:dev && DOCKER=podman scripts/image-test.sh
#
# Environment:
#   DOCKER   container CLI (default docker; podman works, rootless too)
#   PREFIX   start of every container and volume name it makes (default simmer-m11-)
#   KEEP=1   leave the containers and volumes behind for a look
#
# Needs curl on this machine. Ports are published on 127.0.0.1 only, on numbers the container
# engine picks. Everything it makes is removed at the end. Nothing is pulled or pushed.
#
# What is checked (each line below prints "ok" or "FAIL"):
#   the version, the commit and the labels agree with Cargo.toml
#   check-config and other subcommands run as `IMAGE <subcommand>`
#   a start on an empty volume waits at the setup screen (healthy); finishing setup with the
#   code from the log makes the database and the repository in /data, without a restart
#   a recipe can be saved (a git commit and push inside the container)
#   the health check turns healthy
#   stop ends it within a few seconds with exit status 0
#   a restart, and a new container on the same volume, find the recipe again
#   it runs as another user id (12345:12345) on a folder that user owns
#   it runs with a read-only root file system (only /data and /tmp writable), no capabilities
#   and no-new-privileges, as the compose examples run it
#   yt-dlp and its JavaScript runtime start
set -uo pipefail
cd "$(dirname "$(readlink -f "${BASH_SOURCE[0]}")")/.." || exit 2
image="${1:-simmer:dev}"
docker="${DOCKER:-docker}"
prefix="${PREFIX:-simmer-m11-}"
pass=0
fail=0
work="$(mktemp -d "${TMPDIR:-/tmp}/simmer-image-test.XXXXXX")"
password="image-test-$$-password"

ok() { pass=$((pass + 1)); printf '  ok   %s\n' "$1"; }
bad() { fail=$((fail + 1)); printf '  FAIL %s\n' "$1"; }
check() { local m="$1"; shift; if "$@" >/dev/null 2>&1; then ok "$m"; else bad "$m"; fi; }
eq() { if [ "$1" = "$2" ]; then ok "$3"; else bad "$3 (expected '$1', got '$2')"; fi; }
has() { if [[ "$1" == *"$2"* ]]; then ok "$3"; else bad "$3 (no '$2' in: $(printf '%s' "$1" | tail -n 5))"; fi; }
section() { printf '== %s\n' "$1"; }

containers=()
volumes=()
cleanup() {
  if [ "${KEEP:-}" = 1 ]; then
    echo "KEEP=1: left behind: ${containers[*]} ${volumes[*]}"
  else
    for c in "${containers[@]}"; do "$docker" rm -f "$c" >/dev/null 2>&1; done
    for v in "${volumes[@]}"; do "$docker" volume rm -f "$v" >/dev/null 2>&1; done
  fi
  rm -rf "$work"
}
trap cleanup EXIT

is_podman=false
case "$("$docker" --version 2>/dev/null)" in *podman*) is_podman=true ;; esac
"$docker" image inspect "$image" >/dev/null 2>&1 || { echo "image-test.sh: no image $image here (scripts/build-image.sh builds simmer:dev)" >&2; exit 2; }
command -v curl >/dev/null || { echo "image-test.sh: curl is needed" >&2; exit 2; }

new_volume() {  # name
  "$docker" volume rm -f "$1" >/dev/null 2>&1
  "$docker" volume create "$1" >/dev/null
  volumes+=("$1")
}
# start NAME VOLUME [extra run args...]: a detached server with the volume at /data
start() {
  local name="$1" vol="$2"; shift 2
  "$docker" rm -f "$name" >/dev/null 2>&1
  containers+=("$name")
  "$docker" run -d --name "$name" -v "$vol:/data" -p 127.0.0.1::8080 "$@" "$image" >/dev/null
}
base_url() { echo "http://$("$docker" port "$1" 8080/tcp | head -n 1 | sed 's/^0\.0\.0\.0/127.0.0.1/')"; }
# wait_ready NAME: up to 60 seconds for /ready to answer 200
wait_ready() {
  local url
  for _ in $(seq 1 120); do
    url="$(base_url "$1" 2>/dev/null)"
    if [ "$url" != "http://" ] && [ "$(curl -s -o /dev/null -w '%{http_code}' --max-time 2 "$url/ready")" = 200 ]; then return 0; fi
    [ "$("$docker" inspect -f '{{.State.Running}}' "$1" 2>/dev/null)" = true ] || break
    sleep 0.5
  done
  echo "    --- logs of $1" >&2; "$docker" logs "$1" 2>&1 | tail -n 20 | sed 's/^/    | /' >&2
  return 1
}
# finish_setup NAME: a new installation starts at its setup screen. Wait for it, read the
# setup code from the log and finish setup with the defaults and the administrator's
# password, as the screen does. Prints the HTTP status of the finish call.
finish_setup() {
  local url code
  for _ in $(seq 1 120); do
    url="$(base_url "$1" 2>/dev/null)"
    if [ "$url" != "http://" ] && [ "$(curl -s --max-time 2 "$url/api/setup/state" | json 'd["setup_required"]')" = True ]; then break; fi
    [ "$("$docker" inspect -f '{{.State.Running}}' "$1" 2>/dev/null)" = true ] || break
    sleep 0.5
  done
  code="$("$docker" logs "$1" 2>&1 | sed -n 's/.*setup code: \([A-Z0-9-]*\).*/\1/p' | tail -n 1)"
  [ -n "$code" ] || { echo "no-code"; "$docker" logs "$1" 2>&1 | tail -n 20 | sed 's/^/    | /' >&2; return; }
  curl -s -o "$work/finish.out" -w '%{http_code}' -H 'content-type: application/json' -H "X-Setup-Code: $code" \
    -d "{\"admin_password\":\"$password\"}" "$url/api/setup/finish"
}
# stop_clean NAME: stop it; say how long it took and with what status it ended
stop_clean() {
  local t0 t1
  t0="$(date +%s)"
  "$docker" stop "$1" >/dev/null
  t1="$(date +%s)"
  STOP_SECS=$((t1 - t0))
  STOP_CODE="$("$docker" inspect -f '{{.State.ExitCode}}' "$1")"
}
json() { python3 -c 'import json,sys; d=json.load(sys.stdin); print(eval(sys.argv[1], {"d": d}))' "$1" 2>/dev/null; }
# save_recipe NAME TITLE: log in as the administrator and save one recipe; prints the HTTP status
save_recipe() {
  local url jar csrf
  url="$(base_url "$1")"
  jar="$work/jar.$1"
  if [ ! -s "$jar" ]; then
    printf '%s\n' "$password" | "$docker" exec -i "$1" simmer set-admin-password >/dev/null 2>"$work/setpw.err" || { cat "$work/setpw.err" >&2; echo "no-password"; return; }
  fi
  csrf="$(curl -s -c "$jar" -H 'content-type: application/json' -d "{\"uid\":\"admin\",\"password\":\"$password\"}" "$url/api/login" | json 'd["csrf"]')"
  curl -s -o "$work/save.out" -w '%{http_code}' -b "$jar" -H 'content-type: application/json' -H "X-CSRF-Token: $csrf" \
    -d "{\"cook\":\"---\\ntitle: $2\\n---\\n\\nMix @flour{100%g} with @water{60%ml}.\\n\"}" "$url/api/recipes"
}
recipe_count() { curl -s "$(base_url "$1")/api/recipes" | json 'd["total"]'; }

version="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -n 1)"

section "version and labels"
out="$("$docker" run --rm "$image" --version 2>/dev/null)"
has "$out" "simmer $version " "--version says $version (Cargo.toml): $out"
label() { "$docker" image inspect -f "{{index .Config.Labels \"org.opencontainers.image.$1\"}}" "$image"; }
eq "$version" "$(label version)" "the version label is the version in Cargo.toml"
rev="$(label revision)"
if [ "${#rev}" = 40 ]; then has "$out" "commit ${rev:0:12}" "--version names the commit of the revision label"; else bad "the revision label is a commit id (got '$rev'; build with scripts/build-image.sh)"; fi
check "the created label is a time" grep -Eq '^[0-9]{4}-[0-9]{2}-[0-9]{2}T' <<<"$(label created)"
eq "10001:10001" "$("$docker" image inspect -f '{{.Config.User}}' "$image")" "the image's user is a number, not root"
eq "SIGTERM" "$("$docker" image inspect -f '{{.Config.StopSignal}}' "$image")" "the stop signal is SIGTERM"
# (docker and podman name the field differently, so the whole description is searched)
image_health=true
"$docker" image inspect "$image" | tr -d ' \n' | grep -q '"simmer","healthcheck"' || image_health=false
if $image_health; then
  ok "the image carries the health check"
elif $is_podman; then
  # An image in OCI format has no health check for podman (one built with
  # `podman build --format docker`, as scripts/build-image.sh does, has). The check itself is
  # still tested below, given on the command line.
  echo "  note the image carries no health check that podman reads (OCI format); testing the command with --health-cmd"
else
  bad "the image carries the health check"
fi

section "subcommands"
out="$("$docker" run --rm "$image" check-config 2>&1)"; rc=$?
eq 0 "$rc" "check-config exits with status 0"
has "$out" "/data" "check-config shows the data directory /data"
has "$out" "file:///data/recipes.git" "check-config shows the local recipe repository in /data"
out="$("$docker" run --rm -e SIMMER_SYNC_INTERVAL_SECS=nonsense "$image" check-config 2>&1)"; rc=$?
eq 1 "$rc" "check-config exits with status 1 for a setting that is not valid"
out="$("$docker" run --rm "$image" settings-doc --example 2>&1)"
has "$out" "version = 1" "another subcommand (settings-doc --example) runs"
out="$("$docker" run --rm "$image" healthcheck 2>&1)"; rc=$?
eq 1 "$rc" "healthcheck exits with status 1 when no server runs"
has "$out" "not ready" "healthcheck says why"

section "first start on an empty volume"
new_volume "${prefix}data"
health_args=()
$image_health || health_args=(--health-cmd "simmer healthcheck" --health-interval 15s)
start "${prefix}a" "${prefix}data" "${health_args[@]}"
# a new installation: the setup screen, nothing opened yet, and healthy all the same
for _ in $(seq 1 60); do
  url="$(base_url "${prefix}a" 2>/dev/null)"
  [ "$(curl -s -o /dev/null -w '%{http_code}' --max-time 2 "$url/ready")" = 503 ] && break
  sleep 0.5
done
has "$(curl -s "$url/ready")" '"setup_required":true' "a new installation says on /ready that it waits for setup"
has "$(curl -s "$url/")" "<html" "the web UI is served in setup mode"
eq 503 "$(curl -s -o /dev/null -w '%{http_code}' "$url/api/recipes")" "nothing else is served before setup"
check "no database before setup" "$docker" exec "${prefix}a" test ! -e /data/simmer.db
check "simmer healthcheck exits 0 at the setup screen" "$docker" exec "${prefix}a" simmer healthcheck
eq 401 "$(curl -s -o /dev/null -w '%{http_code}' -H 'content-type: application/json' -H 'X-Setup-Code: AAAA-AAAA-AAAA-AAAA' -d '{}' "$url/api/setup/finish")" "a wrong setup code is refused"
eq 200 "$(finish_setup "${prefix}a")" "setup is finished with the code from the log"
check "answers 200 on /ready without a restart" wait_ready "${prefix}a"
check "/data/config.toml was written" "$docker" exec "${prefix}a" test -s /data/config.toml
check "the setup API is gone after setup" test "$(curl -s -o /dev/null -w '%{http_code}' -H 'content-type: application/json' -H 'X-Setup-Code: AAAA-AAAA-AAAA-AAAA' -d '{}' "$url/api/setup/finish")" != 200
eq False "$(curl -s "$url/api/setup/state" | json 'd["setup_required"]')" "/api/setup/state says no setup is needed"
has "$(curl -s "$url/api/version")" "\"$version\"" "/api/version says $version"
has "$(curl -s "$url/")" "<html" "the web UI is served (it is inside the binary)"
eq 10001 "$("$docker" exec "${prefix}a" id -u)" "the server runs as user 10001"
for f in simmer.db recipes.git/HEAD repo/.git; do
  check "/data/$f exists" "$docker" exec "${prefix}a" test -e "/data/$f"
done
check "nothing was written outside /data and /tmp" test -z "$("$docker" diff "${prefix}a" 2>/dev/null | grep -v -E '^[AC] /(tmp|data|run)(/|$)|^C /etc$')"
eq 201 "$(save_recipe "${prefix}a" "First start")" "a recipe is saved (git commit and push in the container)"
eq 1 "$(recipe_count "${prefix}a")" "the recipe is listed"
check "the commit is in the repository in /data" "$docker" exec "${prefix}a" sh -c 'git --git-dir=/data/recipes.git log --format=%s | grep -q .'

section "health check"
if $is_podman; then
  # podman runs the check from a systemd timer, which a test cannot count on; run it by hand
  check "podman healthcheck run reports healthy" "$docker" healthcheck run "${prefix}a"
else
  status=""
  for _ in $(seq 1 60); do
    status="$("$docker" inspect -f '{{.State.Health.Status}}' "${prefix}a")"
    [ "$status" = healthy ] && break
    sleep 1
  done
  eq healthy "$status" "the container turns healthy"
fi
check "simmer healthcheck exits 0 inside the running container" "$docker" exec "${prefix}a" simmer healthcheck

section "stop and restart"
stop_clean "${prefix}a"
eq 0 "$STOP_CODE" "stop: exit status 0"
check "stop took under 8 seconds (took $STOP_SECS)" test "$STOP_SECS" -lt 8
has "$("$docker" logs "${prefix}a" 2>&1 | tail -n 5)" "stopped" "the log says it stopped by itself"
"$docker" start "${prefix}a" >/dev/null
check "the same container starts again and answers on /ready" wait_ready "${prefix}a"
eq 1 "$(recipe_count "${prefix}a")" "the recipe is still there"
"$docker" rm -f "${prefix}a" >/dev/null
start "${prefix}b" "${prefix}data"
check "a new container on the same volume answers on /ready" wait_ready "${prefix}b"
eq 1 "$(recipe_count "${prefix}b")" "the recipe is still there"
check "no copy of the database was made (nothing was migrated)" "$docker" exec "${prefix}b" test ! -e /data/backups
stop_clean "${prefix}b"
eq 0 "$STOP_CODE" "stop: exit status 0"

section "another user id (--user 12345:12345) on a folder that user owns"
# A folder of this machine mounted at /data, as a NAS does it. It is handed to user 12345 by
# a root process of the same image, and removed the same way at the end.
mkdir "$work/data-uid"
as_root() { "$docker" run --rm --user 0:0 -v "$work:/w" --entrypoint "$1" "$image" "${@:2}"; }
as_root chown 12345:12345 /w/data-uid
start "${prefix}uid" "$work/data-uid" --user 12345:12345
eq 200 "$(finish_setup "${prefix}uid")" "setup is finished"
check "answers 200 on /ready" wait_ready "${prefix}uid"
eq 12345 "$("$docker" exec "${prefix}uid" id -u)" "the server runs as user 12345"
eq "12345:12345" "$("$docker" exec "${prefix}uid" stat -c '%u:%g' /data/simmer.db)" "the database belongs to that user"
eq 201 "$(save_recipe "${prefix}uid" "Other user")" "a recipe is saved (git works for a user without a name)"
eq 1 "$(recipe_count "${prefix}uid")" "the recipe is listed"
stop_clean "${prefix}uid"
eq 0 "$STOP_CODE" "stop: exit status 0"
"$docker" rm -f "${prefix}uid" >/dev/null
as_root rm -rf /w/data-uid
# A new, empty named volume always belongs to the image's own user (the container engine
# copies that from the image), so another user cannot use it: the server says so and stops.
if ! $is_podman; then
  new_volume "${prefix}foreign"
  start "${prefix}foreign" "${prefix}foreign" --user 12345:12345
  for _ in $(seq 1 20); do [ "$("$docker" inspect -f '{{.State.Running}}' "${prefix}foreign")" = false ] && break; sleep 0.5; done
  eq false "$("$docker" inspect -f '{{.State.Running}}' "${prefix}foreign")" "a data directory owned by someone else: the server does not start"
  has "$("$docker" logs "${prefix}foreign" 2>&1)" "/data" "and names the directory"
fi

section "read-only root file system, no capabilities (--read-only --tmpfs /tmp --cap-drop ALL --security-opt no-new-privileges)"
new_volume "${prefix}ro"
start "${prefix}ro" "${prefix}ro" --read-only --tmpfs /tmp --cap-drop ALL --security-opt no-new-privileges
eq 200 "$(finish_setup "${prefix}ro")" "setup is finished"
check "answers 200 on /ready" wait_ready "${prefix}ro"
eq 201 "$(save_recipe "${prefix}ro" "Read only")" "a recipe is saved"
check "simmer healthcheck exits 0" "$docker" exec "${prefix}ro" simmer healthcheck
check "the root file system is read-only" "$docker" exec "${prefix}ro" sh -c '! touch /usr/local/bin/x 2>/dev/null'
eq "0000000000000000" "$("$docker" exec "${prefix}ro" sh -c 'sed -n "s/^CapBnd:[[:space:]]*//p" /proc/1/status')" "no capability is left, not even in the bounding set"
eq 1 "$("$docker" exec "${prefix}ro" sh -c 'sed -n "s/^NoNewPrivs:[[:space:]]*//p" /proc/1/status')" "no-new-privileges is in force"
stop_clean "${prefix}ro"
eq 0 "$STOP_CODE" "stop: exit status 0"

section "yt-dlp and its JavaScript runtime (read-only, no capabilities, as user 12345)"
hard=(--read-only --tmpfs /tmp --cap-drop ALL --security-opt no-new-privileges --user 12345:12345)
pinned="$(sed -n 's/^ARG YTDLP_VERSION=//p' Dockerfile)"
eq "$pinned" "$("$docker" run --rm "${hard[@]}" --entrypoint yt-dlp "$image" --version 2>/dev/null)" "yt-dlp --version is the pinned $pinned"
pinned="$(sed -n 's/^ARG DENO_VERSION=//p' Dockerfile)"
has "$("$docker" run --rm "${hard[@]}" --entrypoint deno "$image" --version 2>/dev/null | head -n 1)" "deno $pinned" "deno --version is the pinned $pinned"
eq 4 "$("$docker" run --rm "${hard[@]}" --entrypoint deno "$image" eval 'console.log(2+2)' 2>/dev/null)" "deno runs a script"
has "$("$docker" run --rm --entrypoint sh "$image" -c 'echo $SIMMER_DRAFT_VIDEO_YTDLP')" "/usr/local/bin/yt-dlp" "the server is told where yt-dlp is"

size="$("$docker" image inspect -f '{{.Size}}' "$image")"
printf 'image %s: %s MB, %s\n' "$image" "$((size / 1000000))" "$("$docker" image inspect -f '{{.Os}}/{{.Architecture}}' "$image")"
printf 'image-test.sh (%s): %d passed, %d failed\n' "$docker" "$pass" "$fail"
[ "$fail" = 0 ]
