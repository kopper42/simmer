#!/usr/bin/env bash
# Tests of deploy/simmer-mcp-stdio: the environment it hands to `simmer mcp-stdio`
# (unit Environment= values, then the env file, minus the HTTP-only secrets), that the env file
# is parsed and never executed, and that no secret travels on a command line. Fake systemctl,
# runuser and binary; no root needed.
set -euo pipefail
. "$(dirname "$0")/testlib.sh"

WRAPPER="$REPO_ROOT/deploy/simmer-mcp-stdio"
W="$TMP_ROOT/stdio"
mkdir -p "$W/home"
OUT="$W/out"

cat > "$W/systemctl" <<EOF
#!/usr/bin/env bash
[ "\$1" = show ] || exit 1
if [ "\$3" = User ]; then printf '%s\n' "\${FAKE_UNIT_USER-svcuser}"; exit 0; fi
printf '%s\n' 'HOME=$W/home BIND=0.0.0.0:8080 "SPACED=a b c" RUST_LOG=info REPO_DIR=/var/lib/simmer/repo SESSION_SECRET_FILE=/etc/simmer/session-secret LLM_MODEL=from-unit SIMMER_LDAP_BIND_PASSWORD_FILE=/etc/simmer/ldap-bind-password SIMMER_REPO_BRANCH=main'
EOF
cat > "$W/runuser" <<EOF
#!/usr/bin/env bash
printf '%s\n' "\$*" > "$W/runuser.argv"
while [ \$# -gt 0 ] && [ "\$1" != -- ]; do shift; done
shift
exec "\$@"
EOF
cat > "$W/simmer" <<EOF
#!/usr/bin/env bash
printf '%s\n' "\$*" > "$W/bin.argv"
env | LC_ALL=C sort > "$W/bin.env"
pwd > "$W/bin.pwd"
EOF
chmod +x "$W/systemctl" "$W/runuser" "$W/simmer"
cat > "$W/env" <<EOF
# service environment
DATABASE_URL=postgres://recipes:S3cretPassw0rd@127.0.0.1:5432/recipes
MCP_TOKEN=tok-must-not-pass
WEBHOOK_SECRET=hook-must-not-pass
LDAP_BIND_PASSWORD=ldap-must-not-pass
  LLM_MODEL = "from-env-file"
QUOTED='single quoted'
EVIL=\$(touch $W/pwned)
; another comment
BIND=127.0.0.1:8080
REQUIRE_REVISION=false
SIMMER_MCP_TOKEN=tok2-must-not-pass
SIMMER_SESSION_SECRET=sess-must-not-pass
EOF
chmod 600 "$W/env"

run_wrapper() {
  run_capture "$OUT" env SSH_AUTH_SOCK=/tmp/agent.sock CALLER_SECRET=x SUDO_USER=alice \
    SIMMER_ENV_FILE="$W/env" SIMMER_BIN="$W/simmer" SYSTEMCTL="$1" RUNUSER="$W/runuser" \
    SIMMER_UNIT_FILE="$2" "$WRAPPER"
}
val() { sed -n "s/^$1=//p" "$W/bin.env"; }

t_begin "environment from the unit and the env file"
run_wrapper "$W/systemctl" /nonexistent
assert_eq 0 "$RC" "wrapper runs"
assert_eq "-u svcuser -m -- $W/simmer mcp-stdio" "$(cat "$W/runuser.argv")" "runuser -m as the User= systemd reports, nothing else on the command line"
assert_eq "mcp-stdio" "$(cat "$W/bin.argv")" "the binary's argv is only the subcommand"
assert_eq "postgres://recipes:S3cretPassw0rd@127.0.0.1:5432/recipes" "$(val DATABASE_URL)" "DATABASE_URL from the env file"
assert_eq "/var/lib/simmer/repo" "$(val REPO_DIR)" "REPO_DIR from the unit"
assert_eq "a b c" "$(val SPACED)" "quoted unit values with spaces"
assert_eq "from-env-file" "$(val LLM_MODEL)" "the env file overrides the unit (like EnvironmentFile=)"
assert_eq "single quoted" "$(val QUOTED)" "quotes are stripped"
assert_eq "127.0.0.1:8080" "$(val BIND)" "BIND from the env file"
assert_eq "warn" "$(val RUST_LOG)" "RUST_LOG=warn unless the env file sets it"
assert_eq "stdio:alice" "$(val SIMMER_MCP_STDIO_ACTOR)" "actor from SUDO_USER"
assert_eq "main" "$(val SIMMER_REPO_BRANCH)" "a SIMMER_ setting from the unit"
assert_eq "true" "$(val SIMMER_REQUIRE_REVISION)" "stdio always requires revisions"
assert_eq "$W/home" "$(cat "$W/bin.pwd")" "runs in the service HOME"
for s in REQUIRE_REVISION MCP_TOKEN WEBHOOK_SECRET LDAP_BIND_PASSWORD SESSION_SECRET_FILE SIMMER_MCP_TOKEN SIMMER_SESSION_SECRET \
  SIMMER_LDAP_BIND_PASSWORD_FILE MCP_STDIO_ACTOR SSH_AUTH_SOCK CALLER_SECRET SUDO_USER SIMMER_ENV_FILE; do
  assert_eq "" "$(val "$s")" "$s is not passed on"
done
assert_false "the env file is parsed, not executed" test -e "$W/pwned"
assert_eq "\$(touch $W/pwned)" "$(val EVIL)" "a command substitution stays literal text"
assert_not_contains "$OUT" "S3cretPassw0rd" "nothing secret printed"

t_begin "an actor named in the env file wins, under the new or the old name"
for name in SIMMER_MCP_STDIO_ACTOR MCP_STDIO_ACTOR; do
  cp "$W/env" "$W/env.orig"
  echo "$name=stdio:ops" >> "$W/env"
  run_wrapper "$W/systemctl" /nonexistent
  assert_eq "stdio:ops" "$(val "$name")" "$name from the env file"
  assert_eq 1 "$(grep -c 'MCP_STDIO_ACTOR=' "$W/bin.env")" "only $name is set, so the two cannot disagree"
  mv "$W/env.orig" "$W/env"
  chmod 600 "$W/env"
done

t_begin "fallback to the unit file when systemd cannot answer"
run_wrapper false "$REPO_ROOT/deploy/simmer.service"
assert_eq 0 "$RC" "wrapper runs"
assert_eq "-u simmer -m -- $W/simmer mcp-stdio" "$(cat "$W/runuser.argv")" "the user from the unit file's User= line"
assert_eq "/var/lib/simmer" "$(val HOME)" "unit values read from the file"
assert_eq "" "$(val SIMMER_LDAP_URL)" "the unit names no site: nothing of a directory server"
assert_eq "" "$(val SIMMER_REPO_URL)" "the unit names no site: no repository address"
assert_eq "/var/lib/simmer" "$(val SIMMER_DATA_DIR)" "the data directory from the unit file"
assert_eq "" "$(val SIMMER_SESSION_SECRET_FILE)" "SIMMER_SESSION_SECRET_FILE still removed"
assert_eq "postgres://recipes:S3cretPassw0rd@127.0.0.1:5432/recipes" "$(val DATABASE_URL)" "DATABASE_URL from the env file"

t_begin "the service's user"
run_capture "$OUT" env SIMMER_ENV_FILE="$W/env" SIMMER_BIN="$W/simmer" SYSTEMCTL="$W/systemctl" RUNUSER="$W/runuser" \
  SIMMER_USER=override "$WRAPPER"
assert_eq 0 "$RC" "wrapper runs"
assert_eq "-u override -m -- $W/simmer mcp-stdio" "$(cat "$W/runuser.argv")" "SIMMER_USER wins over systemd"
printf '[Service]\n#User=commented\nUser=fromfile\nEnvironment=HOME=%s\n' "$W/home" > "$W/unit"
run_capture "$OUT" env FAKE_UNIT_USER= SIMMER_ENV_FILE="$W/env" SIMMER_BIN="$W/simmer" SYSTEMCTL="$W/systemctl" RUNUSER="$W/runuser" \
  SIMMER_UNIT_FILE="$W/unit" "$WRAPPER"
assert_eq 0 "$RC" "wrapper runs"
assert_eq "-u fromfile -m -- $W/simmer mcp-stdio" "$(cat "$W/runuser.argv")" "systemd knows no User=: the unit file's line, not a commented one"
rm -f "$W/runuser.argv"
printf '[Service]\n#User=commented\n' > "$W/unit"
run_capture "$OUT" env FAKE_UNIT_USER= SIMMER_ENV_FILE="$W/env" SIMMER_BIN="$W/simmer" SYSTEMCTL="$W/systemctl" RUNUSER="$W/runuser" \
  SIMMER_UNIT_FILE="$W/unit" "$WRAPPER"
assert_eq 1 "$RC" "no user anywhere: refuses"
assert_contains "$OUT" "SIMMER_USER" "says how to name the user"
assert_false "and runs nothing" test -e "$W/runuser.argv"

t_begin "a CLI subcommand with the same environment"
run_capture "$OUT" env SIMMER_ENV_FILE="$W/env" SIMMER_BIN="$W/simmer" SYSTEMCTL="$W/systemctl" RUNUSER="$W/runuser" "$WRAPPER" assign-ids --dry-run
assert_eq 0 "$RC" "wrapper runs"
assert_eq "assign-ids --dry-run" "$(cat "$W/bin.argv")" "the subcommand and its arguments are passed"
assert_eq "postgres://recipes:S3cretPassw0rd@127.0.0.1:5432/recipes" "$(val DATABASE_URL)" "with DATABASE_URL from the env file"
assert_eq "" "$(val MCP_TOKEN)" "without the HTTP secrets"

t_begin "under the name simmer-admin"
ln -sf "$WRAPPER" "$W/simmer-admin"
run_capture "$OUT" env SIMMER_ENV_FILE="$W/env" SIMMER_BIN="$W/simmer" SYSTEMCTL="$W/systemctl" RUNUSER="$W/runuser" "$W/simmer-admin"
assert_eq 2 "$RC" "no command: usage, not an MCP session"
assert_contains "$OUT" "usage: simmer-admin COMMAND" "says how to use it"
run_capture "$OUT" env SIMMER_ENV_FILE="$W/env" SIMMER_BIN="$W/simmer" SYSTEMCTL="$W/systemctl" RUNUSER="$W/runuser" "$W/simmer-admin" set-admin-password
assert_eq 0 "$RC" "a command runs"
assert_eq "set-admin-password" "$(cat "$W/bin.argv")" "the command is passed on"
assert_eq "postgres://recipes:S3cretPassw0rd@127.0.0.1:5432/recipes" "$(val DATABASE_URL)" "with the service's database"

t_begin "unreadable env file"
run_capture "$OUT" env SIMMER_ENV_FILE="$W/missing" SIMMER_BIN="$W/simmer" SYSTEMCTL="$W/systemctl" RUNUSER="$W/runuser" "$WRAPPER"
assert_eq 1 "$RC" "refuses"
assert_contains "$OUT" "cannot read $W/missing" "says why"

t_summary
