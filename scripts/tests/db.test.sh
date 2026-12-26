#!/usr/bin/env bash
# End-to-end tests of restore-drill.sh and rebuild-index.sh with a real binary and Postgres,
# against a throwaway recipes repository. Skips unless TEST_DATABASE_URL, SIMMER_BIN and
# psql are available. It creates and drops its own databases (<test db>_drill, <test db>_rebuild)
# next to TEST_DATABASE_URL, so the role needs CREATEDB (the dev Postgres user has it).
set -euo pipefail
. "$(dirname "$0")/testlib.sh"

if [ -z "${TEST_DATABASE_URL:-}" ] || [ -z "${SIMMER_BIN:-}" ] || ! command -v psql >/dev/null 2>&1; then
  echo "db.test.sh: SKIP (needs TEST_DATABASE_URL, SIMMER_BIN and psql; see dev/test-scripts-docker.sh)"
  exit 0
fi
. "$SCRIPTS/lib/pg-lib.sh"
pg_use_url "$TEST_DATABASE_URL"
base_db="$PG_DBNAME"
admin_q() { PGDATABASE="$base_db" q "$@"; }
drill_db="${base_db}_drill"
rebuild_db="${base_db}_rebuild"
url_for() { printf '%s' "${TEST_DATABASE_URL%/*}/$1"; }
for d in "$drill_db" "$rebuild_db"; do
  admin_q -c "DROP DATABASE IF EXISTS \"$d\"" -c "CREATE DATABASE \"$d\"" || { echo "db.test.sh: SKIP (cannot create databases)"; exit 0; }
done
cleanup_dbs() { for d in "$drill_db" "$rebuild_db"; do admin_q -c "DROP DATABASE IF EXISTS \"$d\" WITH (FORCE)" >/dev/null 2>&1 || true; done; rm -rf "$TMP_ROOT"; }
trap cleanup_dbs EXIT

W="$TMP_ROOT/db"
mkdir -p "$W"
export GIT_AUTHOR_NAME=test GIT_AUTHOR_EMAIL=test@example.invalid GIT_COMMITTER_NAME=test GIT_COMMITTER_EMAIL=test@example.invalid
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
git init -q --bare -b main "$W/recipes.git"
git clone -q "$W/recipes.git" "$W/work" 2>/dev/null
cp "$REPO_ROOT"/tests/fixtures/*.cook "$W/work/"
mkdir -p "$W/work/soups" && cp "$REPO_ROOT/tests/fixtures/garlic-pasta.cook" "$W/work/soups/garlic-soup.cook"
echo "not a recipe" > "$W/work/README.md"
# a recipe picture (binary file, docs/IMAGES.md): never a diagnostic, indexed as a picture file
pic_hash="$(sha256sum "$REPO_ROOT/tests/fixtures/images/a.jpg" | cut -c1-64)"
mkdir -p "$W/work/images/${pic_hash:0:2}" && cp "$REPO_ROOT/tests/fixtures/images/a.jpg" "$W/work/images/${pic_hash:0:2}/$pic_hash.jpg"
git -C "$W/work" add -A && git -C "$W/work" commit -qm recipes && git -C "$W/work" push -q origin HEAD:main 2>/dev/null
REPO="file://$W/recipes.git"
DRILL="$SCRIPTS/restore-drill.sh"
OUT="$W/out"

t_begin "restore drill"
run_capture "$OUT" "$DRILL" --repo-url "$REPO" --database-url "$(url_for "$drill_db")" --confirm-disposable "$drill_db" \
  --binary "$SIMMER_BIN" --workdir "$W/drill1"
assert_eq 0 "$RC" "drill passes on a fresh database"
assert_contains "$W/drill1/report/SUMMARY.txt" "PASS  indexed commit = repository head" "indexed commit checked"
assert_contains "$W/drill1/report/SUMMARY.txt" "PASS  all 4 .cook files indexed (4)" "all recipes indexed"
assert_contains "$W/drill1/report/SUMMARY.txt" "PASS  recipe ids = uuid_v5(path)" "ids match the path-derived scheme"
assert_contains "$W/drill1/report/SUMMARY.txt" "PASS  blob ids of indexed rows match Git" "blob ids checked"
assert_not_contains "$W/drill1/report/SUMMARY.txt" "FAIL" "no failures"
assert_contains "$W/drill1/report/SUMMARY.txt" "WARN  no --user-state given" "says that user state was not drilled"
assert_eq "images/${pic_hash:0:2}/$pic_hash.jpg 32 20" "$(PGDATABASE="$drill_db" q -c "SELECT path || ' ' || width || ' ' || height FROM image_files")" "the picture file is indexed with its size"

t_begin "drill safety"
run_capture "$OUT" "$DRILL" --repo-url "$REPO" --database-url "$(url_for "$drill_db")" --confirm-disposable "$drill_db" \
  --binary "$SIMMER_BIN" --workdir "$W/drill2"
assert_eq 2 "$RC" "refuses a non-empty database without --reset"
assert_contains "$OUT" "not empty" "explains why"

t_begin "baseline"
PGDATABASE="$drill_db" q -c "INSERT INTO tags (name, kind, declared) VALUES ('Empty Tag', 'tag', true)"
run_capture "$OUT" "$DRILL" --export-baseline "$W/baseline" --database-url "$(url_for "$drill_db")"
assert_eq 0 "$RC" "baseline export"
assert_eq 4 "$(wc -l < "$W/baseline/recipes.tsv")" "baseline has 4 recipes"
run_capture "$OUT" "$DRILL" --repo-url "$REPO" --database-url "$(url_for "$rebuild_db")" --confirm-disposable "$rebuild_db" \
  --binary "$SIMMER_BIN" --workdir "$W/drill3" --baseline "$W/baseline"
assert_eq 0 "$RC" "drill against the baseline passes"
assert_contains "$W/drill3/report/SUMMARY.txt" "PASS  recipe (id, path) pairs identical to the baseline" "ids compared with baseline"
assert_contains "$W/drill3/report/SUMMARY.txt" "PASS  taxonomy" "taxonomy compared with baseline"
assert_contains "$W/drill3/report/SUMMARY.txt" "WARN  1 database-only tag/category" "database-only tag reported as the expected loss"
sed -i '1s/^./x/' "$W/baseline/recipes.tsv"
run_capture "$OUT" "$DRILL" --repo-url "$REPO" --database-url "$(url_for "$rebuild_db")" --confirm-disposable "$rebuild_db" \
  --binary "$SIMMER_BIN" --workdir "$W/drill4" --baseline "$W/baseline" --reset
assert_eq 1 "$RC" "drill fails when an id differs from the baseline"
assert_contains "$W/drill4/report/SUMMARY.txt" "FAIL  recipe ids/paths differ" "names the failed check"

t_begin "drill from a backup bundle"
run_capture "$OUT" "$SCRIPTS/backup-recipes-repo.sh" --repo-url "$REPO" --dest "$W/backup"
assert_eq 0 "$RC" "backup of the recipes repository"
bundle="$(find "$W/backup/bundles" -name '*.bundle' | head -n 1)"
run_capture "$OUT" "$DRILL" --repo-url "$bundle" --database-url "$(url_for "$rebuild_db")" --confirm-disposable "$rebuild_db" \
  --binary "$SIMMER_BIN" --workdir "$W/drill5" --reset
assert_eq 0 "$RC" "drill restoring from the bundle passes"
assert_contains "$W/drill5/report/SUMMARY.txt" "PASS  all 4 .cook files indexed (4)" "all recipes restored from the bundle"

t_begin "drill restoring user state from an export-user-state backup"
rs_cli() {  # DBNAME ARGS...: the binary under test against DBNAME (database only, no clone)
  local db="$1"; shift
  env DATABASE_URL="$(url_for "$db")" HOME="$W" REPO_DIR="$W/no-clone" RUST_LOG=warn "$SIMMER_BIN" "$@"
}
# two accounts written straight into the table (a syntactically valid Argon2id hash; nobody logs in here)
acct_hash='$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHRzb21lc2FsdA$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA'
PGDATABASE="$drill_db" q -c "INSERT INTO user_state.accounts (name_key, name, password_hash, role) VALUES ('alice', 'Alice', '$acct_hash', 'admin'), ('bob', 'bob', '$acct_hash', 'user')"
# a shopping list with a removed and a ticked line and a per-line setting: user state too
list_id=5b000000-0000-4000-8000-000000000001
PGDATABASE="$drill_db" q \
  -c "INSERT INTO user_state.shopping_list (id, name, is_default, created_by) VALUES ('$list_id', 'Groceries', true, 'alice')" \
  -c "INSERT INTO user_state.shopping_item (id, list_id, food_key, name, display_text, added_by, removed_at, checked_at) VALUES
        ('5d000000-0000-4000-8000-000000000001', '$list_id', 'leek', 'leeks', '3 leeks', 'alice', NULL, now()),
        ('5d000000-0000-4000-8000-000000000002', '$list_id', 'butter', 'butter', '60 g butter', 'alice', now(), NULL)" \
  -c "INSERT INTO user_state.shopping_setting (key, value) VALUES ('keep_apart:5d000000-0000-4000-8000-000000000001', '1')"
# a meal plan: a meal, its leftovers and a removed entry (not exported), and an entry the list declined
PGDATABASE="$drill_db" q \
  -c "INSERT INTO user_state.meal_plan_entry (id, day, kind, recipe_id, recipe_title, added_by, leftover_of, removed_at) VALUES
        ('7d000000-0000-4000-8000-000000000001', '2026-12-21', 'recipe', 'r', 'Soup', 'alice', NULL, NULL),
        ('7d000000-0000-4000-8000-000000000002', '2026-12-22', 'leftover', 'r', 'Soup', 'alice', '7d000000-0000-4000-8000-000000000001', NULL),
        ('7d000000-0000-4000-8000-000000000003', '2026-12-23', 'note', '', '', 'alice', NULL, now())" \
  -c "INSERT INTO user_state.shopping_list_plan_declined (list_id, plan_entry_id, why) VALUES ('$list_id', '7d000000-0000-4000-8000-000000000001', 'emptied')"
rs_cli "$drill_db" export-user-state > "$W/user-state.json"
assert_contains "$W/user-state.json" '"display_text": "60 g butter"' "export-user-state writes the shopping lists"
assert_contains "$W/user-state.json" '"name": "Alice"' "export-user-state writes the accounts"
assert_contains "$W/user-state.json" '"version": 5' "with a meal plan, user-state version 5"
assert_contains "$W/user-state.json" '"leftover_of": "7d000000-0000-4000-8000-000000000001"' "export-user-state writes the meal plan"
assert_not_contains "$W/user-state.json" '7d000000-0000-4000-8000-000000000003' "a removed plan entry is not exported"
assert_not_contains "$W/user-state.json" 'user_preferences' "no saved preferences in the export"
# a row that exists only in the drill database: --reset must not drop it (only public is dropped)
PGDATABASE="$rebuild_db" q -c "INSERT INTO user_state.accounts (name_key, name, password_hash, role) VALUES ('zed', 'zed', '$acct_hash', 'user')"
run_capture "$OUT" "$DRILL" --repo-url "$REPO" --database-url "$(url_for "$rebuild_db")" --confirm-disposable "$rebuild_db" \
  --binary "$SIMMER_BIN" --workdir "$W/drill-us" --reset --user-state "$W/user-state.json"
assert_eq 0 "$RC" "drill with --user-state passes"
assert_contains "$W/drill-us/report/SUMMARY.txt" "PASS  user state: all 2 account(s) of the backup restored" "every backed-up account restored exactly"
assert_contains "$W/drill-us/report/SUMMARY.txt" "WARN  user state: 1 account(s) in $rebuild_db that the backup does not have" "extra accounts reported"
assert_not_contains "$W/drill-us/report/SUMMARY.txt" "no --user-state given" "no warning about missing user state"
assert_contains "$W/drill-us/report/SUMMARY.txt" "PASS  user state: all 1 shopping list(s) and 2 line(s) of the backup restored (5 shopping row(s) in all" "the shopping lists survive the drill"
assert_contains "$W/drill-us/report/SUMMARY.txt" "PASS  user state: all 2 meal plan entries of the backup restored" "the meal plan survives the drill"
assert_eq "2" "$(PGDATABASE="$rebuild_db" q -c "SELECT count(*) FROM user_state.meal_plan_entry WHERE removed_at IS NULL")" "the plan is in the restored database"
assert_eq "Groceries true 2" "$(PGDATABASE="$rebuild_db" q -c "SELECT name || ' ' || is_default || ' ' || revision FROM user_state.shopping_list WHERE id = '$list_id'")" "the list is in the restored database, with a raised revision"
assert_eq "1" "$(PGDATABASE="$rebuild_db" q -c "SELECT count(*) FROM user_state.shopping_item WHERE removed_at IS NOT NULL")" "the removed line came along"
assert_eq "Alice admin" "$(PGDATABASE="$rebuild_db" q -c "SELECT name || ' ' || role FROM user_state.accounts WHERE name_key = 'alice'")" "alice's account is in the restored database"
assert_eq "1" "$(PGDATABASE="$rebuild_db" q -c "SELECT count(*) FROM user_state.accounts WHERE name_key = 'zed'")" "--reset kept schema user_state"
# a shelf meal and a ticked meal: the export is user-state version 6 and the drill finds both
PGDATABASE="$drill_db" q \
  -c "INSERT INTO user_state.meal_plan_entry (id, day, kind, recipe_id, recipe_title, added_by, position) VALUES
        ('7d000000-0000-4000-8000-000000000004', NULL, 'recipe', 'r', 'Soup', 'alice', 0)" \
  -c "UPDATE user_state.meal_plan_entry SET done_at = now() WHERE id = '7d000000-0000-4000-8000-000000000001'"
rs_cli "$drill_db" export-user-state > "$W/user-state-6.json"
assert_contains "$W/user-state-6.json" '"version": 6' "with a shelf meal or a tick, user-state version 6"
assert_contains "$W/user-state-6.json" '"day": null' "the shelf meal has no day"
run_capture "$OUT" "$DRILL" --repo-url "$REPO" --database-url "$(url_for "$rebuild_db")" --confirm-disposable "$rebuild_db" \
  --binary "$SIMMER_BIN" --workdir "$W/drill-us6" --reset --user-state "$W/user-state-6.json"
assert_eq 0 "$RC" "drill with a version 6 backup passes"
assert_contains "$W/drill-us6/report/SUMMARY.txt" "PASS  user state: all 3 meal plan entries of the backup restored" "the shelf meal and the tick survive the drill"
assert_eq "1 1" "$(PGDATABASE="$rebuild_db" q -c "SELECT count(*) FILTER (WHERE day IS NULL) || ' ' || count(*) FILTER (WHERE done_at IS NOT NULL) FROM user_state.meal_plan_entry WHERE removed_at IS NULL")" "one shelf meal and one tick in the restored database"
PGDATABASE="$drill_db" q -c "DELETE FROM user_state.meal_plan_entry WHERE id = '7d000000-0000-4000-8000-000000000004'" \
  -c "UPDATE user_state.meal_plan_entry SET done_at = NULL WHERE id = '7d000000-0000-4000-8000-000000000001'"
# an older export with saved colour themes still imports; the themes are ignored
echo '{"format": "recipe-server-user-state", "version": 1, "user_preferences": [{"uid": "x", "prefs": {"mode": "dark"}}]}' > "$W/user-state-old.json"
assert_contains "$(rs_cli "$rebuild_db" import-user-state "$W/user-state-old.json")" '"preferences_ignored": 1' "saved themes of an older export are ignored"
echo '{"format": "recipe-server-user-state", "version": 3, "accounts": [{"name": "x", "role": "owner", "password_hash": "x"}]}' > "$W/user-state-bad.json"
run_capture "$OUT" "$DRILL" --repo-url "$REPO" --database-url "$(url_for "$rebuild_db")" --confirm-disposable "$rebuild_db" \
  --binary "$SIMMER_BIN" --workdir "$W/drill-us2" --reset --user-state "$W/user-state-bad.json"
assert_eq 1 "$RC" "a backup that cannot be imported fails the drill"
assert_contains "$W/drill-us2/report/SUMMARY.txt" "FAIL  user state: import-user-state failed" "names the failed check"
run_capture "$OUT" "$DRILL" --repo-url "$REPO" --database-url "$(url_for "$rebuild_db")" --confirm-disposable "$rebuild_db" \
  --binary "$SIMMER_BIN" --workdir "$W/drill-us3" --reset --user-state "$W/does-not-exist.json"
assert_eq 2 "$RC" "a missing --user-state file is refused up front"
# a backup from before the shopping lists: the drill says they were not drilled
echo '{"format": "recipe-server-user-state", "version": 3, "accounts": []}' > "$W/user-state-v3.json"
run_capture "$OUT" "$DRILL" --repo-url "$REPO" --database-url "$(url_for "$rebuild_db")" --confirm-disposable "$rebuild_db" \
  --binary "$SIMMER_BIN" --workdir "$W/drill-us4" --reset --user-state "$W/user-state-v3.json"
assert_eq 0 "$RC" "a version 3 backup still drills"
assert_contains "$W/drill-us4/report/SUMMARY.txt" "WARN  user state: $W/user-state-v3.json has no shopping lists" "says the lists were not drilled"

t_begin "rebuild-index keeps the shopping lists"
run_capture "$OUT" env SYSTEMCTL=false REPO_URL="$REPO" REPO_DIR="$W/rebuild-clone" SIMMER_REPO_URL="$REPO" SIMMER_REPO_DIR="$W/rebuild-clone" \
  SIMMER_DATA_DIR="$W/rebuild-data" HOME="$W" "$SCRIPTS/rebuild-index.sh" --confirm "$rebuild_db" --database-url "$(url_for "$rebuild_db")" \
  --binary "$SIMMER_BIN" --export-dir "$W/rebuild-export"
assert_eq 0 "$RC" "rebuild-index passes"
assert_contains "$OUT" "shopping lists before: 1 lists, 2 lines, after: 1 lists, 2 lines (kept)" "lists and lines counted before and after"

t_begin "drill on a repository with a copied recipe (duplicate id)"
git init -q --bare -b main "$W/dup.git"
git clone -q "$W/dup.git" "$W/dupwork" 2>/dev/null
printf -- '---\ntitle: Soup\nid: 3f0e2a8c-5b1d-4c7e-9a2f-1d3b5c7e9f01\n---\n\nBoil.\n' > "$W/dupwork/soup.cook"
printf -- '---\ntitle: Soup copy\nid: 3f0e2a8c-5b1d-4c7e-9a2f-1d3b5c7e9f01\n---\n\nBoil.\n' > "$W/dupwork/soup-copy.cook"
git -C "$W/dupwork" add -A && git -C "$W/dupwork" commit -qm dup && git -C "$W/dupwork" push -q origin HEAD:main 2>/dev/null
run_capture "$OUT" "$DRILL" --repo-url "file://$W/dup.git" --database-url "$(url_for "$rebuild_db")" --confirm-disposable "$rebuild_db" \
  --binary "$SIMMER_BIN" --workdir "$W/drill6" --reset
assert_eq 0 "$RC" "a duplicate id the server diagnoses does not fail the drill"
assert_contains "$W/drill6/report/SUMMARY.txt" "WARN  recipe id 3f0e2a8c-5b1d-4c7e-9a2f-1d3b5c7e9f01 is carried by several files (id_conflict diagnostic; served by path): soup-copy.cook soup.cook" "WARN lists the paths"
assert_not_contains "$W/drill6/report/SUMMARY.txt" "FAIL" "no failures"
# a duplicate the identity diagnostics do not explain is a FAIL: psql wrapped so that the drill
# sees no id_conflict diagnostic
cat > "$W/psql-nodiag" <<'EOF'
#!/usr/bin/env bash
case "$*" in *"FROM identity_diagnostics WHERE class = 'id_conflict'"*) echo 0; exit 0 ;; esac
exec psql "$@"
EOF
chmod +x "$W/psql-nodiag"
run_capture "$OUT" env PSQL="$W/psql-nodiag" "$DRILL" --repo-url "file://$W/dup.git" --database-url "$(url_for "$rebuild_db")" \
  --confirm-disposable "$rebuild_db" --binary "$SIMMER_BIN" --workdir "$W/drill7" --reset
assert_eq 1 "$RC" "an unexplained duplicate id fails the drill"
assert_contains "$W/drill7/report/SUMMARY.txt" "FAIL  recipe id 3f0e2a8c-5b1d-4c7e-9a2f-1d3b5c7e9f01 is duplicated without an identity diagnostic: soup-copy.cook soup.cook" "FAIL lists the paths"

t_begin "rebuild-index"
# the drill database has 4 recipes, one database-only tag and two accounts
run_capture "$OUT" env SYSTEMCTL=false REPO_URL="$REPO" REPO_DIR="$W/rebuild-clone" HOME="$W" RUST_LOG=warn \
  "$SCRIPTS/rebuild-index.sh" --database-url "$(url_for "$drill_db")" --confirm "$drill_db" \
  --binary "$SIMMER_BIN" --export-dir "$W/export" --reimport-db-only-tags
assert_eq 0 "$RC" "rebuild succeeds"
assert_contains "$W/export/db-only-tags.csv" "tag,Empty Tag" "database-only tag exported first"
assert_contains "$OUT" "database-only tags/categories (not in the repository): 1" "says so"
assert_contains "$OUT" "recipes before: 4, after: 4" "same number of recipes"
assert_contains "$OUT" "taxonomy identical" "taxonomy identical after re-import"
assert_eq "t" "$(PGDATABASE="$drill_db" q -c "SELECT declared FROM tags WHERE name = 'Empty Tag'")" "tag re-created"
assert_eq "600" "$(stat -c %a "$W/export/db-only-tags.csv")" "exports are private (umask 077)"
assert_contains "$OUT" "accounts before: 2, after: 2 (kept)" "the accounts survive the rebuild"
assert_eq "alice,bob" "$(PGDATABASE="$drill_db" q -c "SELECT string_agg(name_key, ',' ORDER BY name_key) FROM user_state.accounts")" "the rows are still there"
run_capture "$OUT" env SYSTEMCTL=false REPO_URL="$REPO" REPO_DIR="$W/rebuild-clone" HOME="$W" \
  "$SCRIPTS/rebuild-index.sh" --database-url "$(url_for "$drill_db")" --confirm "$drill_db" \
  --binary "$SIMMER_BIN" --export-dir "$W/export2"
assert_eq 0 "$RC" "rebuild without re-import succeeds"
assert_contains "$OUT" "taxonomy differs" "reports the lost database-only tag"
assert_eq "" "$(PGDATABASE="$drill_db" q -c "SELECT name FROM tags WHERE name = 'Empty Tag'")" "tag gone without --reimport-db-only-tags"

t_summary
