#!/usr/bin/env bash
# Restore drill: rebuild the whole service state from the recipes repository into a disposable
# database and check that it matches. Never point it at the production database.
#
# Usage:
#   restore-drill.sh --repo-url URL --database-url URL --confirm-disposable DBNAME
#                    [--binary PATH] [--workdir DIR] [--branch main] [--baseline DIR]
#                    [--ssh-key FILE --known-hosts FILE] [--reset] [--strict] [--user-state FILE]
#   restore-drill.sh --export-baseline DIR (--database-url URL | --env-file FILE)
#
# --repo-url may also be a bundle written by backup-recipes-repo.sh, which drills the backup.
# --env-file reads DATABASE_URL from a systemd EnvironmentFile instead of the command line.
#
# Drill steps:
#   1. refuse unless DBNAME matches the URL, is not in $PROTECTED_DBS (default "recipes") and
#      the database is empty (--reset drops its public schema first; schema user_state, the
#      local accounts, the shopping lists and the meal plan, is never dropped),
#   2. clone the repository independently (with --ssh-key, the host key must already be pinned
#      in --known-hosts: StrictHostKeyChecking=yes, which also exercises the pin),
#   3. run `simmer sync --full` against the empty database: migrations, clone, full index,
#   4. verify: indexed commit = repository head; every .cook file is indexed or reported as a
#      parse diagnostic; no extra rows; blob ids match Git; recipe ids are unique (a duplicate
#      that the server reports as an id_conflict identity diagnostic, e.g. a copied file, is a
#      WARN listing the paths; an unexplained one is a FAIL) and equal uuid_v5(path) for
#      un-normalised files and the file's `id` line for persistent ids (ID_SCHEME=none skips this);
#      with --baseline, (id, path) pairs and taxonomy match a baseline exported from production,
#      where database-only tags/categories are reported as the known, expected loss,
#   5. with --user-state FILE (a backup written by `simmer export-user-state`: the local
#      accounts, the shopping lists and the meal plan, which are not in the repository), restore
#      it with `simmer import-user-state` and check that every account of the file is in the
#      database exactly (name, role, password hash and times), that every shopping row of the
#      file (lists, lines, sources, recipes on a list with the plan's day and factor, staples,
#      stores, aisles, what was learned, settings, history, the plan entries a list declined) is
#      in the database by its key, and that every meal plan entry of the file is there by its
#      id, on its day (or on the shelf), of its kind, ticked when the file has it ticked
#      (user-state version 6) and not removed; a file without shopping lists (written
#      before they existed) is a WARN; a file without a meal plan (nothing was planned, or it
#      was written before user-state version 5) is said, not counted; without --user-state the
#      drill WARNs that user state was not drilled,
#   6. write a report to WORKDIR/report and exit 0 only if every check passed (--strict also
#      fails on parse diagnostics).
#
# --export-baseline only READS the given database (e.g. production) and writes recipes.tsv,
# taxonomy.tsv and indexed_head to DIR, for a later --baseline comparison.
# Overridable: PSQL, GIT, ID_SCHEME (path-v5|none), PROTECTED_DBS.
set -euo pipefail
here="$(dirname "$(readlink -f "${BASH_SOURCE[0]}")")"
# shellcheck source=lib/pg-lib.sh
. "$here/lib/pg-lib.sh"
GIT="${GIT:-git}"
ID_SCHEME="${ID_SCHEME:-path-v5}"
PROTECTED_DBS="${PROTECTED_DBS:-recipes}"

repo_url="" url="" env_file="" confirm="" binary="" workdir="" branch="main" baseline="" ssh_key="" known_hosts=""
reset=0 strict=0 export_baseline="" user_state=""
while [ $# -gt 0 ]; do
  case "$1" in
    --repo-url) repo_url="${2:?}"; shift ;;
    --database-url) url="${2:?}"; shift ;;
    --env-file) env_file="${2:?}"; shift ;;
    --confirm-disposable) confirm="${2:?}"; shift ;;
    --binary) binary="${2:?}"; shift ;;
    --workdir) workdir="${2:?}"; shift ;;
    --branch) branch="${2:?}"; shift ;;
    --baseline) baseline="${2:?}"; shift ;;
    --ssh-key) ssh_key="${2:?}"; shift ;;
    --known-hosts) known_hosts="${2:?}"; shift ;;
    --reset) reset=1 ;;
    --strict) strict=1 ;;
    --export-baseline) export_baseline="${2:?}"; shift ;;
    --user-state) user_state="${2:?}"; shift ;;
    -h|--help) sed -n '2,37p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
  shift
done
die() { echo "restore-drill: $*" >&2; exit 2; }
say() { echo "restore-drill: $*" >&2; }
if [ -n "$env_file" ]; then
  [ -z "$url" ] || die "give --env-file or --database-url, not both"
  url="$(read_env_file_var "$env_file" DATABASE_URL)" || die "no DATABASE_URL in $env_file"
fi
[ -n "$url" ] || die "--database-url or --env-file is required"
pg_use_url "$url"

export_tables() {  # DIR: recipes.tsv, taxonomy.tsv, indexed_head
  q -c "SELECT id, path FROM recipes" | LC_ALL=C sort -t $'\t' -k2 > "$1/recipes.tsv"
  q -c "SELECT t.kind, t.name, count(rt.tag_id) FROM tags t LEFT JOIN recipe_tags rt ON rt.tag_id = t.id GROUP BY t.kind, t.name" | LC_ALL=C sort > "$1/taxonomy.tsv"
  q -c "SELECT value FROM repo_state WHERE key = 'indexed_head'" > "$1/indexed_head"
}

if [ -n "$export_baseline" ]; then
  mkdir -p "$export_baseline"
  export_tables "$export_baseline"
  say "baseline of $PG_DBNAME written to $export_baseline ($(wc -l < "$export_baseline/recipes.tsv") recipes)"
  exit 0
fi

[ -n "$repo_url" ] || die "--repo-url is required"
[ -n "$confirm" ] || die "--confirm-disposable $PG_DBNAME is required"
[ "$confirm" = "$PG_DBNAME" ] || die "--confirm-disposable '$confirm' does not match the database in the URL"
for p in $PROTECTED_DBS; do
  [ "$PG_DBNAME" != "$p" ] || die "database '$p' is protected (production name); use a disposable database"
done
if [ -n "$user_state" ]; then
  [ -r "$user_state" ] || die "--user-state $user_state is not a readable file"
  user_state="$(readlink -f "$user_state")"
  [[ "$user_state" != *"'"* && "$user_state" != *'`'* ]] || die "--user-state path must not contain a quote or backtick"
fi
binary="${binary:-$(command -v simmer || true)}"
[ -n "$binary" ] && [ -x "$binary" ] || die "no simmer binary (--binary)"
binary="$(readlink -f "$binary")"

case "$(q -c 'SELECT 1' 2>/dev/null)" in 1) ;; *) die "cannot connect to database $PG_DBNAME" ;; esac
n_tables="$(q -c "SELECT count(*) FROM pg_tables WHERE schemaname = 'public'")"
if [ "$n_tables" != 0 ]; then
  [ "$reset" = 1 ] || die "database $PG_DBNAME is not empty ($n_tables tables); pass --reset to drop its public schema"
  say "dropping schema public of $PG_DBNAME (--reset)"
  q -c 'DROP SCHEMA public CASCADE' -c 'CREATE SCHEMA public'
fi

workdir="${workdir:-$(mktemp -d "${TMPDIR:-/tmp}/restore-drill.XXXXXX")}"
mkdir -p "$workdir"
workdir="$(cd "$workdir" && pwd)"
rm -rf "$workdir/verify" "$workdir/app-repo" "$workdir/report"
mkdir -p "$workdir/report" "$workdir/home"
report="$workdir/report"

export GIT_TERMINAL_PROMPT=0
if [ -n "$ssh_key" ]; then
  [ -n "$known_hosts" ] || die "--ssh-key needs --known-hosts (a pinned host key)"
  export GIT_SSH_COMMAND="ssh -o BatchMode=yes -o IdentitiesOnly=yes -o StrictHostKeyChecking=yes -i $ssh_key -o UserKnownHostsFile=$known_hosts"
fi

say "1/3 cloning $repo_url (branch $branch) for verification"
"$GIT" clone --quiet --branch "$branch" "$repo_url" "$workdir/verify"
head="$("$GIT" -C "$workdir/verify" rev-parse HEAD)"

say "2/3 migrations + clone + full index with $binary"
(
  # Settings under both names: SIMMER_* for this release, the old names for a binary from
  # before the prefix (which would otherwise fall back to its built-in repository address).
  export DATABASE_URL="$url" REPO_URL="$repo_url" REPO_DIR="$workdir/app-repo" REPO_BRANCH="$branch"
  export HOME="$workdir/home" RUST_LOG="${RUST_LOG:-warn}" IMPORT_ROOTS="$workdir/import"
  export SIMMER_DATA_DIR="$workdir/data" SIMMER_REPO_URL="$REPO_URL" SIMMER_REPO_DIR="$REPO_DIR" SIMMER_REPO_BRANCH="$REPO_BRANCH" SIMMER_IMPORT_ROOTS="$IMPORT_ROOTS"
  [ -n "$ssh_key" ] && export GIT_SSH_KEY="$ssh_key" GIT_KNOWN_HOSTS="$known_hosts" SIMMER_GIT_SSH_KEY="$ssh_key" SIMMER_GIT_KNOWN_HOSTS="$known_hosts"
  "$binary" sync --full
) > "$report/sync.json" 2> "$report/sync.log" || { cat "$report/sync.log" >&2; die "simmer sync failed"; }
"$binary" --version > "$report/binary-version"
user_state_rc=0
if [ -n "$user_state" ]; then
  say "2b/3 restoring user state from $user_state"
  (
    export DATABASE_URL="$url" REPO_DIR="$workdir/app-repo" HOME="$workdir/home" RUST_LOG="${RUST_LOG:-warn}"
    export SIMMER_DATA_DIR="$workdir/data" SIMMER_REPO_DIR="$REPO_DIR"
    "$binary" import-user-state "$user_state"
  ) > "$report/user-state-import.json" 2> "$report/user-state-import.log" || user_state_rc=$?
fi

say "3/3 verifying"
fails=0 warns=0
pass() { echo "PASS  $*" | tee -a "$report/SUMMARY.txt" >&2; }
fail() { echo "FAIL  $*" | tee -a "$report/SUMMARY.txt" >&2; fails=$((fails + 1)); }
warn() { echo "WARN  $*" | tee -a "$report/SUMMARY.txt" >&2; warns=$((warns + 1)); }
: > "$report/SUMMARY.txt"
export_tables "$report"

indexed="$(cat "$report/indexed_head")"
[ "$indexed" = "$head" ] && pass "indexed commit = repository head ($head)" || fail "indexed commit '$indexed' != repository head $head"

"$GIT" -C "$workdir/verify" ls-tree -r "$head" | awk -F'\t' '$2 ~ /\.cook$/ {split($1, m, " "); print $2 "\t" m[3]}' | LC_ALL=C sort > "$report/git-blobs.tsv"
q -c "SELECT path, blob_sha FROM recipes" | LC_ALL=C sort > "$report/db-blobs.tsv"
cut -f1 "$report/git-blobs.tsv" > "$report/git-paths"
cut -f1 "$report/db-blobs.tsv" > "$report/db-paths"
n_git="$(wc -l < "$report/git-paths")"
n_db="$(wc -l < "$report/db-paths")"

missing=0 diagnosed=0
while IFS= read -r p; do
  if grep -qF "\"$p: " "$report/sync.json"; then diagnosed=$((diagnosed + 1)); else missing=$((missing + 1)); echo "  not indexed and no diagnostic: $p" >&2; fi
done < <(LC_ALL=C comm -23 "$report/git-paths" "$report/db-paths")
extra="$(LC_ALL=C comm -13 "$report/git-paths" "$report/db-paths" | wc -l)"
[ "$missing" = 0 ] && pass "all $n_git .cook files indexed ($n_db) or diagnosed ($diagnosed)" || fail "$missing .cook file(s) neither indexed nor diagnosed"
[ "$extra" = 0 ] && pass "no index rows without a file" || fail "$extra index row(s) for paths not in the repository"
if [ "$diagnosed" -gt 0 ]; then
  if [ "$strict" = 1 ]; then fail "$diagnosed parse diagnostic(s) (--strict); see $report/sync.json"; else warn "$diagnosed parse diagnostic(s); see $report/sync.json"; fi
else
  pass "no parse diagnostics"
fi
bad_blobs="$(LC_ALL=C join -t $'\t' "$report/git-blobs.tsv" "$report/db-blobs.tsv" | awk -F'\t' '$2 != $3' | wc -l)"
[ "$bad_blobs" = 0 ] && pass "blob ids of indexed rows match Git" || fail "$bad_blobs row(s) with a blob id that differs from Git"

# Since stable ids a duplicate id is an expected state (a recipe copied in Forgejo keeps its `id`
# line): the server indexes both files, reports an id_conflict identity diagnostic and serves them
# by path. Such duplicates are a WARN listing the paths; a duplicate the identity diagnostics do
# not explain is a FAIL.
dup_list="$(cut -f1 "$report/recipes.tsv" | LC_ALL=C sort | uniq -d)"
has_diag="$(q -c "SELECT count(*) FROM information_schema.tables WHERE table_name = 'identity_diagnostics'")"
dup_explained=0 dup_unexplained=0
while IFS= read -r did; do
  [ -n "$did" ] || continue
  paths="$(awk -F'\t' -v id="$did" '$1 == id {print $2}' "$report/recipes.tsv" | paste -sd' ' -)"
  n_diag=0
  if [ "$has_diag" = 1 ]; then
    n_diag="$(q -c "SELECT count(*) FROM identity_diagnostics WHERE class = 'id_conflict' AND recipe_id::text = '$did'")"
  fi
  if [ "$n_diag" -gt 0 ]; then
    dup_explained=$((dup_explained + 1))
    warn "recipe id $did is carried by several files (id_conflict diagnostic; served by path): $paths"
  else
    dup_unexplained=$((dup_unexplained + 1))
    fail "recipe id $did is duplicated without an identity diagnostic: $paths"
  fi
done <<<"$dup_list"
[ "$dup_explained" = 0 ] && [ "$dup_unexplained" = 0 ] && pass "recipe ids unique"
uuid5() {  # uuid v5 in the namespace "recipe-server-v1" (src/db.rs UUID_NAMESPACE)
  local h
  h="$(printf 'recipe-server-v1%s' "$1" | sha1sum | cut -c1-32)"
  printf '%s-%s-5%s-%x%s-%s\n' "${h:0:8}" "${h:8:4}" "${h:13:3}" $(( (0x${h:16:2} & 0x3f) | 0x80 )) "${h:18:2}" "${h:20:12}"
}
if [ "$ID_SCHEME" = path-v5 ]; then
  # Since stable ids (migration 0006) a file may carry a persistent `id` in its front matter;
  # only un-normalised files (id_source = 'path') are addressed by uuid_v5(path). A persistent
  # id must be the `id` line of the file at the indexed commit.
  if [ "$(q -c "SELECT count(*) FROM information_schema.columns WHERE table_name = 'recipes' AND column_name = 'id_source'")" = 1 ]; then
    q -c "SELECT id, path, id_source FROM recipes" | LC_ALL=C sort -t $'\t' -k2 > "$report/recipe-ids.tsv"
  else
    awk -F'\t' '{print $1 "\t" $2 "\tpath"}' "$report/recipes.tsv" > "$report/recipe-ids.tsv"
  fi
  bad_ids=0 n_path=0 n_persistent=0
  while IFS=$'\t' read -r id p src; do
    if [ "$src" = persistent ]; then
      n_persistent=$((n_persistent + 1))
      "$GIT" -C "$workdir/verify" show "$head:$p" 2>/dev/null | grep -qiE "^(>> *)?id: *['\"]?${id}['\"]? *\$" ||
        { bad_ids=$((bad_ids + 1)); echo "  persistent id $id is not the id line of $p" >&2; }
    else
      n_path=$((n_path + 1))
      [ "$(uuid5 "$p")" = "$id" ] || { bad_ids=$((bad_ids + 1)); echo "  id $id does not match path $p" >&2; }
    fi
  done < "$report/recipe-ids.tsv"
  [ "$bad_ids" = 0 ] && pass "recipe ids = uuid_v5(path) for all $n_path un-normalised rows; $n_persistent persistent id(s) match their files" ||
    fail "$bad_ids recipe id(s) differ from uuid_v5(path) or from the file's id line"
fi

# user state (schema user_state, the local accounts): not in the repository, restored from its backup
if [ -n "$user_state" ]; then
  if [ "$user_state_rc" != 0 ]; then
    fail "user state: import-user-state failed (exit $user_state_rc; see $report/user-state-import.log)"
  else
    # psql reads the file itself (\set with backticks, from stdin so that variables are
    # interpolated); its content is on no command line
    us_check="$(q <<SQL
\\set doc \`cat '$user_state'\`
WITH f AS (SELECT e FROM jsonb_array_elements(coalesce((:'doc')::jsonb -> 'accounts', '[]'::jsonb)) AS e)
SELECT (SELECT count(*) FROM f),
       (SELECT count(*) FROM f WHERE NOT EXISTS (
          SELECT 1 FROM user_state.accounts a
          WHERE a.name_key = lower(f.e ->> 'name') AND a.name = f.e ->> 'name'
            AND a.role = f.e ->> 'role' AND a.password_hash = f.e ->> 'password_hash'
            AND (f.e ->> 'created_at' IS NULL OR a.created_at = (f.e ->> 'created_at')::timestamptz)
            AND (f.e ->> 'updated_at' IS NULL OR a.updated_at = (f.e ->> 'updated_at')::timestamptz))),
       (SELECT count(*) FROM user_state.accounts a
          WHERE NOT EXISTS (SELECT 1 FROM f WHERE lower(f.e ->> 'name') = a.name_key));
SQL
)" || us_check="error"
    if [ "$us_check" = error ]; then
      fail "user state: could not compare the database with $user_state"
    else
      IFS=$'\t' read -r us_rows us_bad us_extra <<<"$us_check"
      [ "$us_bad" = 0 ] && pass "user state: all $us_rows account(s) of the backup restored (names, roles, password hashes and times identical)" ||
        fail "user state: $us_bad of $us_rows account(s) of the backup are missing or differ after import-user-state"
      [ "$us_extra" = 0 ] || warn "user state: $us_extra account(s) in $PG_DBNAME that the backup does not have (schema user_state is never dropped, not even by --reset)"
    fi
    # the shopping lists: every row of the file is in the database by its key (an import keeps
    # rows the file does not have, and raises the revision of every list it touched)
    shop_check="$(q <<SQL
\\set doc \`cat '$user_state'\`
WITH d AS (SELECT (:'doc')::jsonb -> 'shopping' AS s),
rows(t, e) AS (
  SELECT k, e FROM d, jsonb_each(coalesce(d.s, '{}'::jsonb)) AS j(k, v), jsonb_array_elements(CASE WHEN jsonb_typeof(j.v) = 'array' THEN j.v ELSE '[]'::jsonb END) AS e
)
SELECT (SELECT d.s IS NOT NULL FROM d),
       (SELECT count(*) FROM rows WHERE t = 'lists'),
       (SELECT count(*) FROM rows WHERE t = 'items'),
       (SELECT count(*) FROM rows),
       (SELECT count(*) FROM rows r WHERE NOT CASE r.t
          WHEN 'stores' THEN EXISTS (SELECT 1 FROM user_state.shopping_store x WHERE x.id = (r.e ->> 'id')::uuid)
          WHEN 'aisles' THEN EXISTS (SELECT 1 FROM user_state.shopping_aisle x WHERE x.id = (r.e ->> 'id')::uuid)
          WHEN 'lists' THEN EXISTS (SELECT 1 FROM user_state.shopping_list x WHERE x.id = (r.e ->> 'id')::uuid AND x.name = r.e ->> 'name')
          WHEN 'list_recipes' THEN EXISTS (SELECT 1 FROM user_state.shopping_list_recipe x WHERE x.id = (r.e ->> 'id')::uuid
                                           AND (NOT r.e ? 'plan_day' OR x.plan_day IS NOT DISTINCT FROM (r.e ->> 'plan_day')::date)
                                           AND (NOT r.e ? 'plan_factor' OR x.plan_factor IS NOT DISTINCT FROM (r.e ->> 'plan_factor')::double precision))
          WHEN 'items' THEN EXISTS (SELECT 1 FROM user_state.shopping_item x WHERE x.id = (r.e ->> 'id')::uuid AND x.display_text = r.e ->> 'display_text'
                                    AND (x.removed_at IS NULL) = (r.e ->> 'removed_at' IS NULL) AND (x.checked_at IS NULL) = (r.e ->> 'checked_at' IS NULL))
          WHEN 'item_sources' THEN EXISTS (SELECT 1 FROM user_state.shopping_item_source x WHERE x.id = (r.e ->> 'id')::uuid)
          WHEN 'item_history' THEN EXISTS (SELECT 1 FROM user_state.shopping_item_history x WHERE x.id = (r.e ->> 'id')::uuid)
          WHEN 'staples' THEN EXISTS (SELECT 1 FROM user_state.shopping_staple x WHERE x.food_key = r.e ->> 'food_key')
          WHEN 'food_aisles' THEN EXISTS (SELECT 1 FROM user_state.shopping_food_aisle x WHERE x.food_key = r.e ->> 'food_key')
          WHEN 'food_conversions' THEN EXISTS (SELECT 1 FROM user_state.shopping_food_conversion x WHERE x.food_key = r.e ->> 'food_key'
                                               AND x.from_unit = r.e ->> 'from_unit' AND x.to_unit = r.e ->> 'to_unit')
          WHEN 'densities_confirmed' THEN EXISTS (SELECT 1 FROM user_state.shopping_density_confirmed x WHERE x.food_key = r.e ->> 'food_key')
          WHEN 'settings' THEN EXISTS (SELECT 1 FROM user_state.shopping_setting x WHERE x.key = r.e ->> 'key' AND x.value = r.e ->> 'value')
          WHEN 'plan_declined' THEN EXISTS (SELECT 1 FROM user_state.shopping_list_plan_declined x WHERE x.list_id = (r.e ->> 'list_id')::uuid
                                            AND x.plan_entry_id = r.e ->> 'plan_entry_id' AND x.why = r.e ->> 'why')
          ELSE true END);
SQL
)" || shop_check="error"
    if [ "$shop_check" = error ]; then
      fail "user state: could not compare the shopping lists of the database with $user_state"
    else
      IFS=$'\t' read -r sh_present sh_lists sh_items sh_rows sh_missing <<<"$shop_check"
      if [ "$sh_present" != t ]; then
        warn "user state: $user_state has no shopping lists (written by a Simmer older than user-state version 4); they were not drilled"
      elif [ "$sh_missing" = 0 ]; then
        pass "user state: all $sh_lists shopping list(s) and $sh_items line(s) of the backup restored ($sh_rows shopping row(s) in all, each found by its key)"
      else
        fail "user state: $sh_missing of $sh_rows shopping row(s) of the backup are missing or differ after import-user-state"
      fi
    fi
    # the meal plan (user-state version 5 on): every entry of the file is in the database by its
    # id, on its day or the shelf, of its kind, ticked or not as in the file (version 6) and not
    # removed (an import keeps the entries the file does not
    # have, raises the revision of those it replaces, and empties a leftovers link whose meal is
    # nowhere, so neither is compared)
    plan_check="$(q <<SQL
\\set doc \`cat '$user_state'\`
WITH d AS (SELECT (:'doc')::jsonb AS doc),
e AS (
  SELECT x FROM d, jsonb_array_elements(CASE WHEN (d.doc ->> 'version')::int >= 5 AND jsonb_typeof(d.doc #> '{meal_plan,entries}') = 'array'
                                             THEN d.doc #> '{meal_plan,entries}' ELSE '[]'::jsonb END) AS x
)
SELECT (SELECT (doc ->> 'version')::int >= 5 AND doc ? 'meal_plan' FROM d),
       (SELECT count(*) FROM e),
       (SELECT count(*) FROM e WHERE NOT EXISTS (
          SELECT 1 FROM user_state.meal_plan_entry m
          WHERE m.id = (e.x ->> 'id')::uuid AND m.day IS NOT DISTINCT FROM (e.x ->> 'day')::date AND m.kind = e.x ->> 'kind'
            AND m.removed_at IS NULL
            AND (NOT e.x ? 'done_at' OR (m.done_at IS NULL) = (e.x ->> 'done_at' IS NULL))));
SQL
)" || plan_check="error"
    if [ "$plan_check" = error ]; then
      fail "user state: could not compare the meal plan of the database with $user_state"
    else
      IFS=$'\t' read -r mp_present mp_rows mp_missing <<<"$plan_check"
      if [ "$mp_present" != t ]; then
        say "user state: $user_state has no meal plan (nothing was planned, or it was written before user-state version 5); not drilled"
      elif [ "$mp_missing" = 0 ]; then
        pass "user state: all $mp_rows meal plan entries of the backup restored (each found by its id, day and kind)"
      else
        fail "user state: $mp_missing of $mp_rows meal plan entries of the backup are missing or differ after import-user-state"
      fi
    fi
  fi
else
  warn "no --user-state given: the local accounts, the shopping lists and the meal plan (schema user_state, not in the repository) were not restored or checked"
fi

if [ -n "$baseline" ]; then
  if diff -u "$baseline/recipes.tsv" "$report/recipes.tsv" > "$report/recipes.diff"; then
    pass "recipe (id, path) pairs identical to the baseline"
  else
    fail "recipe ids/paths differ from the baseline (see $report/recipes.diff)"
  fi
  # taxonomy: rows with 0 recipes in the baseline are database-only definitions, expected to be lost
  awk -F'\t' '$3 != 0' "$baseline/taxonomy.tsv" > "$report/baseline-taxonomy-assigned.tsv"
  awk -F'\t' '$3 == 0' "$baseline/taxonomy.tsv" > "$report/baseline-db-only.tsv"
  if diff -u "$report/baseline-taxonomy-assigned.tsv" "$report/taxonomy.tsv" > "$report/taxonomy.diff"; then
    pass "taxonomy (tags/categories with recipes, and counts) identical to the baseline"
  else
    fail "taxonomy differs from the baseline (see $report/taxonomy.diff)"
  fi
  n_lost="$(wc -l < "$report/baseline-db-only.tsv")"
  [ "$n_lost" = 0 ] && pass "no database-only tags/categories in the baseline" ||
    warn "$n_lost database-only tag/category definition(s) are not in the repository and were not restored (see $report/baseline-db-only.tsv)"
else
  warn "no --baseline given: ids and taxonomy checked for consistency only, not against production"
fi

{ echo; echo "repository: $repo_url @ $head"; echo "database:   $PG_DBNAME"; echo "binary:     $(cat "$report/binary-version")"; echo "workdir:    $workdir"; } >> "$report/SUMMARY.txt"
say "report: $report/SUMMARY.txt ($fails failed, $warns warnings)"
[ "$fails" = 0 ] || exit 1
