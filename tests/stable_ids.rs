//! Stable recipe ids: identity resolution at index time, moves and swaps,
//! duplicate ids (conflict, winner from history, blocked id-addressed writes, repair),
//! normalisation (single and the one-time bulk migration), ids of new recipes, and
//! preservation of the id by the edit paths.
//!
//! Uses throwaway bare repositories and `TEST_DATABASE_URL` (skips when unset).

use std::collections::BTreeMap;

use simmer::db;
use simmer::error::AppError;
use simmer::identity::{self, path_id};
use simmer::models::*;
use uuid::Uuid;

mod common;
use common::*;

fn with_id(id: &str, title: &str, body: &str) -> String {
    format!("---\ntitle: {title}\nid: {id}\n---\n{body}")
}

const X: &str = "5f0c1d2e-3b4a-4c5d-8e6f-7a8b9c0d1e2f";
const Y: &str = "6a1b2c3d-4e5f-4a6b-9c7d-8e9f0a1b2c3d";

enum Ext<'a> {
    Write(&'a str, &'a str),
    Remove(&'a str),
    Mv(&'a str, &'a str),
    Cp(&'a str, &'a str),
}

/// What these tests add to the shared fixture.
impl Fx {
    /// One external commit (as if made in Forgejo), pushed to the remote.
    fn ext(&self, ops: &[Ext], msg: &str) -> String {
        let h = &self.helper;
        git(h, &["fetch", "-q", "origin"]);
        git(h, &["reset", "-q", "--hard", "origin/main"]);
        for op in ops {
            match op {
                Ext::Write(p, c) => {
                    let f = h.join(p);
                    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
                    std::fs::write(f, c).unwrap();
                }
                Ext::Remove(p) => {
                    git(h, &["rm", "-q", p]);
                }
                Ext::Mv(a, b) => {
                    if let Some(parent) = h.join(b).parent() {
                        std::fs::create_dir_all(parent).unwrap();
                    }
                    git(h, &["mv", a, b]);
                }
                Ext::Cp(a, b) => {
                    std::fs::create_dir_all(h.join(b).parent().unwrap()).unwrap();
                    std::fs::copy(h.join(a), h.join(b)).unwrap();
                }
            }
        }
        git(h, &["add", "-A"]);
        git(h, &["commit", "-q", "-m", msg]);
        git(h, &["push", "-q", "origin", "main"]);
        self.remote_head()
    }

    async fn sync(&self) -> SyncReport {
        self.svc.sync(SyncRequest::default()).await.expect("sync")
    }

    async fn ids(&self) -> BTreeMap<String, (Uuid, String, String)> {
        let l = self.svc.list_recipes(ListQuery { limit: Some(200), ..Default::default() }).await.unwrap();
        l.recipes.into_iter().map(|r| (r.path, (r.id, r.id_source, r.id_status))).collect()
    }
}

fn conflict_paths(e: &AppError) -> Option<Vec<String>> {
    match e {
        AppError::StaleWrite { details, .. } if details.reason == "id_conflict" => Some(details.paths.clone()),
        _ => None,
    }
}

const PASTA: &str = "---\ntitle: Garlic Pasta\n---\nBoil @pasta{200%g}. Fry @garlic{2%cloves}.\n";

// ----- un-normalised files: unchanged behaviour ---------------------------------------------

#[tokio::test]
async fn reference_ids_from_the_audit_are_reproduced_for_unnormalised_files() {
    let files = [
        ("garlic-pasta.cook", PASTA),
        ("timer-test.cook", "Wait ~{1%minute}.\n"),
        ("countdown-test.cook", ">> title: Countdown\n\nWait ~{2%minutes}.\n"),
    ];
    let (_g, fx) = fixture!(&files);
    let want = [
        ("garlic-pasta.cook", "4380bdd6-9afa-53d0-b469-947a22366a98"),
        ("timer-test.cook", "fadf5cb8-44d9-516a-8f0e-78bffdba75b9"),
        ("countdown-test.cook", "8da10927-8609-55ac-8f3f-f65d1598e04d"),
    ];
    let ids = fx.ids().await;
    for (p, id) in want {
        assert_eq!(path_id(p).to_string(), id);
        assert_eq!(db::recipe_id(p).to_string(), id);
        assert_eq!(ids[p], (Uuid::parse_str(id).unwrap(), "path".to_string(), "unique".to_string()), "{p}");
        let r = fx.svc.get_recipe(id).await.unwrap();
        assert_eq!(r.summary.path, p);
    }
}

// ----- persistent ids: moves and swaps --------------------------------------------------------

#[tokio::test]
async fn rename_keeps_the_id_and_the_row() {
    let a = with_id(X, "Alpha", "Boil @water{1%l}. Add @salt{}.\n");
    let (_g, fx) = fixture!(&[("a.cook", a.as_str())]);
    let before = fx.svc.get_recipe(X).await.unwrap();
    assert_eq!((before.summary.path.as_str(), before.summary.id_source.as_str()), ("a.cook", "persistent"));
    fx.ext(&[Ext::Mv("a.cook", "sub/b.cook")], "rename");
    let rep = fx.sync().await;
    assert_eq!((rep.added, rep.deleted), (0, 0), "a move of a recipe with an id is not a delete plus an add: {rep:?}");
    let after = fx.svc.get_recipe(X).await.unwrap();
    assert_eq!(after.summary.path, "sub/b.cook");
    assert_eq!(after.summary.slug, "b");
    assert_eq!(after.created_at, before.created_at, "same row");
    assert_eq!(after.ingredients.len(), 2);
    let n = simmer::db::testing::int(&fx.svc.pool, "SELECT count(*) FROM ingredients WHERE recipe_path = 'sub/b.cook'", &[]).await;
    assert_eq!(n, 2, "child rows follow the move");
    let orphans = simmer::db::testing::int(&fx.svc.pool, "SELECT count(*) FROM ingredients WHERE recipe_path = 'a.cook'", &[]).await;
    assert_eq!(orphans, 0);
    assert!(matches!(fx.svc.get_recipe("a.cook").await.unwrap_err(), AppError::NotFound(_)));
    assert!(matches!(fx.svc.get_recipe(&path_id("sub/b.cook").to_string()).await.unwrap_err(), AppError::NotFound(_)), "the new path's derived id is not an address");
    assert!(db::list_identity_diagnostics(&fx.svc.pool).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_swap_keeps_both_ids_with_their_content() {
    let a = with_id(X, "Alpha", "Boil @water{1%l}.\n");
    let b = with_id(Y, "Bravo", "Fry @egg{2}.\n");
    let (_g, fx) = fixture!(&[("a.cook", a.as_str()), ("b.cook", b.as_str())]);
    let ca = fx.svc.get_recipe(X).await.unwrap().created_at;
    fx.ext(&[Ext::Mv("a.cook", "tmp.cook"), Ext::Mv("b.cook", "a.cook"), Ext::Mv("tmp.cook", "b.cook")], "swap");
    fx.sync().await;
    let x = fx.svc.get_recipe(X).await.unwrap();
    let y = fx.svc.get_recipe(Y).await.unwrap();
    assert_eq!((x.summary.path.as_str(), x.summary.title.as_str()), ("b.cook", "Alpha"));
    assert_eq!((y.summary.path.as_str(), y.summary.title.as_str()), ("a.cook", "Bravo"));
    assert_eq!(x.created_at, ca, "the row followed its id");
    assert_eq!(x.ingredients[0].name, "water");
    assert_eq!(y.ingredients[0].name, "egg");
    assert!(db::list_identity_diagnostics(&fx.svc.pool).await.unwrap().is_empty());
}

// ----- duplicates ---------------------------------------------------------------------------------

#[tokio::test]
async fn a_copy_creates_a_conflict_writes_by_id_are_blocked_and_repair_resolves_it() {
    let a = with_id(X, "Alpha", "Boil @water{1%l}.\n");
    let (_g, fx) = fixture!(&[("a.cook", a.as_str())]);
    let head = fx.ext(&[Ext::Cp("a.cook", "c.cook")], "copy in Forgejo");
    let rep = fx.sync().await;
    assert_eq!(db::get_state(&fx.svc.pool, "indexed_head").await.unwrap().as_deref(), Some(head.as_str()), "the marker advances");
    assert!(rep.errors.iter().any(|e| e.contains(X) && e.contains("a.cook") && e.contains("c.cook")), "{rep:?}");

    // a diagnostic naming every path; a.cook carried the id first and keeps it for reads
    let diags = db::list_identity_diagnostics(&fx.svc.pool).await.unwrap();
    assert_eq!(diags.len(), 2, "{diags:?}");
    for d in &diags {
        assert_eq!((d.class.as_str(), d.severity.as_str()), ("id_conflict", "error"));
        assert_eq!(d.paths, vec!["a.cook", "c.cook"]);
        assert_eq!(d.winner.as_deref(), Some("a.cook"));
    }
    let ids = fx.ids().await;
    assert_eq!(ids["a.cook"].2, "winner");
    assert_eq!(ids["c.cook"].2, "loser");
    assert_eq!(fx.svc.get_recipe(X).await.unwrap().summary.path, "a.cook");

    // both readable by path, with their raw source
    for p in ["a.cook", "c.cook"] {
        let r = fx.svc.get_recipe(p).await.unwrap();
        assert_eq!(r.cook_source, a);
        assert_eq!(r.summary.id_conflict_paths.len(), 1);
        assert_eq!(fx.svc.get_cook(p, false).await.unwrap().1, a);
    }

    // writes addressed by the ambiguous id are refused with the paths; by path they work
    let rev_a = fx.remote_blob("a.cook");
    let e = fx.svc.update_recipe_opts(X, cook("---\ntitle: Alpha\n---\nBoil @water{2%l}.\n"), rev(&rev_a)).await.unwrap_err();
    assert_eq!(conflict_paths(&e), Some(vec!["a.cook".to_string(), "c.cook".to_string()]), "{e}");
    let j = e.to_json();
    assert_eq!(j["error"]["reason"], "id_conflict");
    assert_eq!(e.status(), axum::http::StatusCode::CONFLICT);
    let e = fx.svc.delete_recipe_opts(X, rev(&rev_a)).await.unwrap_err();
    assert!(conflict_paths(&e).is_some(), "{e}");
    let e = fx.svc.assign_tag(X, "tag", "quick", true).await.unwrap_err();
    assert!(conflict_paths(&e).is_some(), "{e}");
    let ok = fx.svc.assign_tag("c.cook", "tag", "quick", true).await.unwrap();
    assert!(ok.changed);
    assert!(fx.remote_file("c.cook").unwrap().contains(&format!("id: {X}")), "the tag edit keeps the id");

    // repair: give c.cook a new id
    let c_before = fx.remote_file("c.cook").unwrap();
    let n = fx.commit_count();
    let r = fx.svc.assign_new_recipe_id("c.cook", IdWriteRequest::default(), WriteOptions::default()).await.unwrap();
    assert_eq!(fx.commit_count(), n + 1);
    assert_eq!(r.files.len(), 1);
    let new_id = r.files[0].new_id.unwrap();
    assert_eq!(new_id.get_version_num(), 4);
    assert_eq!(r.outcome, Some(Outcome::SavedIndexed));
    assert!(db::list_identity_diagnostics(&fx.svc.pool).await.unwrap().is_empty());
    assert_eq!(fx.svc.get_recipe(X).await.unwrap().summary.path, "a.cook");
    let c = fx.svc.get_recipe(&new_id.to_string()).await.unwrap();
    assert_eq!((c.summary.path.as_str(), c.summary.id_status.as_str()), ("c.cook", "unique"));
    // the repaired file changed only in its id line
    let c_text = fx.remote_file("c.cook").unwrap();
    assert_eq!(c_text, c_before.replace(X, &new_id.to_string()));
    // now id-addressed writes work again
    let r = fx.svc.assign_tag(X, "tag", "again", true).await.unwrap();
    assert_eq!(r.path.as_deref(), Some("a.cook"));
}

/// Rows and diagnostics of the projection that must not depend on how it was built.
async fn snapshot(pool: &simmer::db::Pool) -> (Vec<String>, Vec<String>) {
    let pool = match pool {
        simmer::db::Pool::Pg(p) => p,
        sqlite => return snapshot_sqlite(sqlite).await,
    };
    let rows: Vec<String> = sqlx::query_scalar(
        "SELECT row_to_json(x)::text FROM (
            SELECT r.path, r.id, r.id_source, r.id_state, r.id_error, r.slug, r.title, r.blob_sha, r.stale, r.source_text,
                   (SELECT json_agg(i.name ORDER BY i.position) FROM ingredients i WHERE i.recipe_path = r.path) AS ingredients,
                   (SELECT json_agg(t.name ORDER BY t.name) FROM recipe_tags rt JOIN tags t ON t.id = rt.tag_id WHERE rt.recipe_path = r.path) AS tags
            FROM recipes r ORDER BY r.path COLLATE \"C\") x",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    let diags: Vec<String> = sqlx::query_scalar(
        "SELECT row_to_json(x)::text FROM (
            SELECT path, class, severity, recipe_id, paths, winner, message, commit_sha FROM identity_diagnostics
            WHERE class <> 'moved_unnormalised'
            UNION ALL SELECT path, class, severity, NULL, '{}', NULL, message, NULL FROM index_diagnostics
            ORDER BY 1, 2) x",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    (rows, diags)
}

/// The same content read from SQLite (one JSON object per row; arrays in the same order).
async fn snapshot_sqlite(pool: &simmer::db::Pool) -> (Vec<String>, Vec<String>) {
    let rows = simmer::db::testing::strings(
        pool,
        "SELECT json_object('path', r.path, 'id', r.id, 'id_source', r.id_source, 'id_state', r.id_state, 'id_error', r.id_error,
                'slug', r.slug, 'title', r.title, 'blob_sha', r.blob_sha, 'stale', r.stale, 'source_text', r.source_text,
                'ingredients', (SELECT json_group_array(i.name ORDER BY i.position) FROM ingredients i WHERE i.recipe_path = r.path),
                'tags', (SELECT json_group_array(t.name ORDER BY t.name) FROM recipe_tags rt JOIN tags t ON t.id = rt.tag_id WHERE rt.recipe_path = r.path))
           FROM recipes r ORDER BY r.path",
        &[],
    )
    .await;
    let diags = simmer::db::testing::strings(
        pool,
        "SELECT json_object('path', path, 'class', class, 'severity', severity, 'recipe_id', recipe_id, 'paths', json(paths),
                'winner', winner, 'message', message, 'commit_sha', commit_sha)
           FROM (SELECT path, class, severity, recipe_id, paths, winner, message, commit_sha FROM identity_diagnostics
                  WHERE class <> 'moved_unnormalised'
                 UNION ALL SELECT path, class, severity, NULL, '[]', NULL, message, NULL FROM index_diagnostics
                 ORDER BY 1, 2)",
        &[],
    )
    .await;
    (rows, diags)
}

#[tokio::test]
async fn incremental_sync_and_a_rebuild_from_an_empty_database_agree_on_conflicts_and_winners() {
    let a = with_id(X, "Alpha", "Boil @water{1%l}.\n");
    let (_g, fx) = fixture!(&[("m.cook", a.as_str()), ("plain.cook", PASTA)]);
    // copy (m.cook carried X first), then a later copy into a subdirectory
    fx.ext(&[Ext::Cp("m.cook", "b.cook")], "copy 1");
    fx.sync().await;
    fx.ext(&[Ext::Cp("m.cook", "sub/a.cook"), Ext::Write("plain.cook", &PASTA.replace("200", "250"))], "copy 2");
    fx.sync().await;
    // two new files with the same id in one commit: a tie, broken by path order
    let y1 = with_id(Y, "Y one", "Stir @milk{}.\n");
    let y2 = with_id(Y, "Y two", "Stir @cream{}.\n");
    fx.ext(&[Ext::Write("z2.cook", &y2), Ext::Write("z1.cook", &y1)], "two at once");
    fx.sync().await;
    // and a move of the original holder of X: it keeps its place in history only by path,
    // so the winner is now decided again from the files that carry X
    fx.ext(&[Ext::Mv("m.cook", "moved/m.cook")], "move the original");
    fx.sync().await;
    // copy plus delete of the source in one commit is a move too
    fx.ext(&[Ext::Cp("b.cook", "b2.cook"), Ext::Remove("b.cook")], "copy and delete");
    fx.sync().await;

    let ids = fx.ids().await;
    assert_eq!(ids["z1.cook"].2, "winner", "{ids:?}");
    assert_eq!(ids["z2.cook"].2, "loser");
    let incremental = snapshot(&fx.svc.pool).await;
    assert!(incremental.1.iter().any(|d| d.contains("id_conflict")), "{:?}", incremental.1);

    // rebuild from an empty database (and an empty winner cache)
    Fx::wipe(&fx.svc).await;
    identity::clear_winner_cache();
    fx.svc.sync(SyncRequest { full: true }).await.unwrap();
    let rebuilt = snapshot(&fx.svc.pool).await;
    assert_eq!(incremental.0, rebuilt.0, "rows differ");
    assert_eq!(incremental.1, rebuilt.1, "diagnostics differ");
    // a second incremental run changes nothing
    fx.sync().await;
    assert_eq!(snapshot(&fx.svc.pool).await, rebuilt);
}

// ----- normalisation --------------------------------------------------------------------------------

const FM: &str = "---\ntitle: Front Matter\nservings: 2\n---\n\nBoil @water{1%l}.\n";
const BARE: &str = "Boil @water{1%l}.\n";
const META_ONLY: &str = ">> title: Meta Lines\n>> servings: 2\n\nBoil @water{1%l}.\n";
const BOTH: &str = "---\ntitle: Both\n---\n>> source: grandma\n\nBoil @water{1%l}.\n";
const MALFORMED: &str = "---\ntitle: [unclosed\n---\n\nBoil @water{1%l}.\n";
const DUP: &str = "---\ntitle: A\ntitle: B\n---\n\nBoil @water{1%l}.\n";
const BAD_ID: &str = "---\ntitle: Bad\nid: not-a-uuid\n---\n\nBoil @water{1%l}.\n";
const CRLF: &str = "---\r\ntitle: Windows\r\n---\r\n\r\nBoil @water{1%l}.\r\n";

#[tokio::test]
async fn bulk_migration_preserves_every_id_and_adds_only_the_id_line() {
    let has = with_id(X, "Has", "Boil @water{1%l}.\n");
    let files = [
        ("fm.cook", FM),
        ("bare.cook", BARE),
        ("meta-only.cook", META_ONLY),
        ("both.cook", BOTH),
        ("malformed.cook", MALFORMED),
        ("dup.cook", DUP),
        ("bad-id.cook", BAD_ID),
        ("crlf.cook", CRLF),
        ("sub/nested.cook", FM),
        ("has.cook", has.as_str()),
    ];
    let (_g, fx) = fixture!(&files);
    let before = fx.ids().await;
    let originals: BTreeMap<String, String> = files.iter().map(|(p, c)| (p.to_string(), c.to_string())).collect();

    // dry run: every path, its current id, the id to write, skips with reasons; nothing written
    let n = fx.commit_count();
    let dry = fx.svc.assign_ids(AssignIdsRequest { dry_run: true, convert_meta_lines: false }, None).await.unwrap();
    assert_eq!(fx.commit_count(), n);
    assert!(dry.dry_run && dry.commit.is_none());
    let by: BTreeMap<&str, &IdChange> = dry.files.iter().map(|f| (f.path.as_str(), f)).collect();
    assert_eq!(by.len(), files.len());
    for p in ["fm.cook", "bare.cook", "both.cook", "crlf.cook", "sub/nested.cook"] {
        assert_eq!(by[p].action, "assign_path_id", "{p}");
        assert_eq!(by[p].new_id, Some(path_id(p)), "{p}");
        assert_eq!((by[p].current_id, by[p].current_id_source.as_str()), (path_id(p), "path"), "{p}");
    }
    for p in ["meta-only.cook", "malformed.cook", "dup.cook", "bad-id.cook"] {
        assert_eq!(by[p].action, "skip", "{p}");
        assert!(by[p].reason.as_deref().is_some_and(|r| !r.is_empty()), "{p}");
        assert_eq!(by[p].new_id, None);
    }
    assert!(by["meta-only.cook"].reason.as_deref().unwrap().contains(">>"));
    assert_eq!(by["has.cook"].action, "already_persistent");
    assert_eq!((dry.assigned, dry.skipped, dry.already_persistent, dry.random), (5, 4, 1, 0));

    // the real run: one commit, idempotent by key
    let key = Some("migrate-ids-1".to_string());
    let req = AssignIdsRequest { dry_run: false, convert_meta_lines: false };
    let done = fx.svc.assign_ids(req.clone(), key.clone()).await.unwrap();
    assert_eq!(fx.commit_count(), n + 1, "one commit for all files");
    assert_eq!(done.outcome, Some(Outcome::SavedIndexed));
    assert_eq!(done.assigned, 5);
    let again = fx.svc.assign_ids(req.clone(), key).await.unwrap();
    assert!(again.replayed);
    assert_eq!(again.commit, done.commit);
    assert_eq!(fx.commit_count(), n + 1, "a retry with the same key does not commit again");
    let rerun = fx.svc.assign_ids(req, None).await.unwrap();
    assert!(rerun.commit.is_none() && rerun.assigned == 0);
    assert_eq!(fx.commit_count(), n + 1);

    // byte-level: each changed file gained exactly its id line (front matter created for a
    // file without metadata); every skipped file is untouched
    for (p, old) in &originals {
        let new = fx.remote_file(p).unwrap();
        let id = path_id(p);
        match p.as_str() {
            "bare.cook" => assert_eq!(new, format!("---\nid: {id}\n---\n{old}")),
            "crlf.cook" => assert_eq!(new, old.replace("title: Windows\r\n", &format!("title: Windows\r\nid: {id}\r\n"))),
            "fm.cook" | "sub/nested.cook" => assert_eq!(new, old.replace("servings: 2\n", &format!("servings: 2\nid: {id}\n"))),
            "both.cook" => assert_eq!(new, old.replace("title: Both\n", &format!("title: Both\nid: {id}\n"))),
            _ => assert_eq!(&new, old, "{p} must be unchanged"),
        }
    }
    let diff = git(&fx.bare, &["diff", "--numstat", "main^", "main"]);
    for line in diff.lines() {
        let cols: Vec<&str> = line.split('\t').collect();
        let (added, removed, path) = (cols[0], cols[1], cols[2]);
        assert_eq!(removed, "0", "{path}: nothing removed");
        assert_eq!(added, if path == "bare.cook" { "3" } else { "1" }, "{path}");
    }

    // every id is unchanged; the assigned files are persistent now
    let after = fx.ids().await;
    for (p, (id, _, _)) in &before {
        assert_eq!(after[p].0, *id, "{p}: id changed");
    }
    for p in ["fm.cook", "bare.cook", "both.cook", "crlf.cook", "sub/nested.cook", "has.cook"] {
        assert_eq!(after[p].1, "persistent", "{p}");
    }
    assert_eq!(after["meta-only.cook"].1, "path");
}

#[tokio::test]
async fn meta_lines_only_files_are_converted_only_on_request() {
    let (_g, fx) = fixture!(&[("m.cook", META_ONLY)]);
    let e = fx.svc.normalize_recipe_id("m.cook", IdWriteRequest::default(), WriteOptions::default()).await.unwrap_err();
    assert!(matches!(&e, AppError::BadRequest(m) if m.contains(">>")), "{e}");
    let r = fx
        .svc
        .normalize_recipe_id("m", IdWriteRequest { convert_meta_lines: true, expected_revision: None }, WriteOptions::default())
        .await
        .unwrap();
    assert!(r.files[0].converted_meta_lines);
    let id = path_id("m.cook");
    assert_eq!(fx.remote_file("m.cook").unwrap(), format!("---\ntitle: Meta Lines\nservings: 2\nid: {id}\n---\n\nBoil @water{{1%l}}.\n"));
    let got = fx.svc.get_recipe(&id.to_string()).await.unwrap();
    assert_eq!((got.summary.title.as_str(), got.summary.servings, got.summary.id_source.as_str()), ("Meta Lines", Some(2), "persistent"));
}

#[tokio::test]
async fn rename_then_recreate_keeps_old_links_and_never_collides() {
    let (_g, fx) = fixture!(&[("a.cook", FM)]);
    let old = path_id("a.cook");
    // normalise: the persistent id is the old path-derived id (identical by construction)
    let r = fx.svc.normalize_recipe_id(&old.to_string(), IdWriteRequest::default(), WriteOptions::default()).await.unwrap();
    assert_eq!((r.files[0].action.as_str(), r.files[0].new_id), ("assign_path_id", Some(old)));
    assert_eq!(fx.svc.get_recipe(&old.to_string()).await.unwrap().summary.id_source, "persistent");

    // rename: the old link still works; the new path's derived id does not resolve
    fx.ext(&[Ext::Mv("a.cook", "b.cook")], "rename");
    fx.sync().await;
    assert_eq!(fx.svc.get_recipe(&old.to_string()).await.unwrap().summary.path, "b.cook");
    assert!(matches!(fx.svc.get_recipe(&path_id("b.cook").to_string()).await.unwrap_err(), AppError::NotFound(_)));

    // a new un-normalised file appears at the old path: the old link still means b.cook
    fx.ext(&[Ext::Write("a.cook", PASTA)], "recreate a.cook");
    let rep = fx.sync().await;
    assert_eq!(rep.failed, 0);
    assert_eq!(fx.svc.get_recipe(&old.to_string()).await.unwrap().summary.path, "b.cook");
    let a = fx.svc.get_recipe("a.cook").await.unwrap();
    assert_eq!((a.summary.id_source.as_str(), a.summary.id_status.as_str()), ("path", "shadowed"));
    let diags = db::list_identity_diagnostics(&fx.svc.pool).await.unwrap();
    assert!(diags.iter().any(|d| d.class == "id_shadowed" && d.path == "a.cook"), "{diags:?}");
    // writes by the old id go to b.cook, not to the new a.cook
    let rev_b = fx.remote_blob("b.cook");
    let r = fx.svc.assign_tag_opts(&old.to_string(), "tag", "moved", true, rev(&rev_b)).await.unwrap();
    assert_eq!(r.path.as_deref(), Some("b.cook"));
    assert_eq!(r.id, Some(old));

    // normalise when the derived id is already taken: a random id, reported
    let dry = fx.svc.assign_ids(AssignIdsRequest { dry_run: true, convert_meta_lines: false }, None).await.unwrap();
    let f = dry.files.iter().find(|f| f.path == "a.cook").unwrap();
    assert_eq!(f.action, "assign_random_id");
    assert!(f.reason.as_deref().unwrap().contains("already"));
    let r = fx.svc.normalize_recipe_id("a.cook", IdWriteRequest::default(), WriteOptions::default()).await.unwrap();
    assert_eq!(r.random, 1);
    let new_id = r.files[0].new_id.unwrap();
    assert_ne!(new_id, old);
    assert_eq!(new_id.get_version_num(), 4);
    assert_eq!(fx.svc.get_recipe(&old.to_string()).await.unwrap().summary.path, "b.cook");
    assert_eq!(fx.svc.get_recipe(&new_id.to_string()).await.unwrap().summary.path, "a.cook");
    assert!(db::list_identity_diagnostics(&fx.svc.pool).await.unwrap().is_empty());
}

// ----- new recipes --------------------------------------------------------------------------------

#[tokio::test]
async fn a_new_recipe_gets_a_random_id_and_may_not_bring_its_own() {
    let (_g, fx) = fixture!(&[]);
    let r = fx.svc.create_recipe(cook("---\ntitle: Soup\n---\nBoil @water{1%l}.\n")).await.unwrap();
    let id = r.id.unwrap();
    assert_eq!(id.get_version_num(), 4, "random, never path-derived");
    assert_ne!(id, path_id("soup.cook"));
    let text = fx.remote_file("soup.cook").unwrap();
    assert_eq!(text, format!("---\ntitle: Soup\nid: {id}\n---\nBoil @water{{1%l}}.\n"));
    let got = fx.svc.get_recipe(&id.to_string()).await.unwrap();
    assert_eq!((got.summary.path.as_str(), got.summary.id_source.as_str()), ("soup.cook", "persistent"));
    assert_eq!(r.recipe.unwrap().summary.id, id);

    // structured create and a `>>`-only text create get ids too
    let s = fx
        .svc
        .create_recipe(RecipeInput { title: Some("Stew".into()), steps: vec![StepInput::Text("Simmer @beans{}.".into())], ..Default::default() })
        .await
        .unwrap();
    assert_eq!(s.id.unwrap().get_version_num(), 4);
    let m = fx.svc.create_recipe(cook(">> title: Tea\n\nSteep @tea{1%bag}.\n")).await.unwrap();
    let tea = fx.remote_file("tea.cook").unwrap();
    assert!(tea.starts_with("---\ntitle: Tea\nid: "), "{tea}");
    assert_eq!(identity::effective_id("tea.cook", &tea).0, m.id.unwrap());

    // "save as new" with the id still in the text is refused with a clear message
    let e = fx.svc.create_recipe(cook(&text.replace("title: Soup", "title: Soup Two"))).await.unwrap_err();
    assert!(matches!(&e, AppError::BadRequest(m) if m.contains("Save as new") && m.contains("`id`")), "{e}");
}

// ----- edits keep the id -----------------------------------------------------------------------------

#[tokio::test]
async fn tag_category_and_multi_file_edits_keep_the_id() {
    let a = format!("---\ntitle: Alpha\nid: {X}\ntags: [old]\n---\nBoil @water{{1%l}} with @salt{{}}.\n");
    let (_g, fx) = fixture!(&[("a.cook", a.as_str())]);
    let keeps = |fx: &Fx| assert!(fx.remote_file("a.cook").unwrap().contains(&format!("id: {X}")), "{}", fx.remote_file("a.cook").unwrap());
    fx.svc.assign_tag(X, "tag", "quick", true).await.unwrap();
    keeps(&fx);
    fx.svc.assign_tag(X, "category", "dinner", true).await.unwrap();
    keeps(&fx);
    fx.svc.assign_tag(X, "tag", "quick", false).await.unwrap();
    keeps(&fx);
    fx.svc.rename_tag("tag", "old", TagRename { new_name: "new".into() }).await.unwrap();
    keeps(&fx);
    fx.svc.merge_tags("category", TagMerge { sources: vec!["dinner".into()], target: "supper".into() }).await.unwrap();
    keeps(&fx);
    fx.svc.delete_tag("tag", "new").await.unwrap();
    keeps(&fx);
    fx.svc.rename_ingredient(IngredientRename { from: "salt".into(), to: "sea salt".into() }).await.unwrap();
    keeps(&fx);
    fx.svc.create_tag("tag", TagCreate { name: "fresh".into(), recipes: vec![X.into()] }).await.unwrap();
    keeps(&fx);
    let r = fx.svc.get_recipe(X).await.unwrap();
    assert_eq!(r.summary.path, "a.cook");
    assert_eq!(r.summary.tags, vec!["fresh"]);
    // an import never overwrites (multi-file operation contract): a different
    // file at the path is a conflict and the recipe, with its id, is left alone
    let rep = fx.svc.import_files(vec![ImportFile { name: "a.cook".into(), content: "---\ntitle: Alpha\n---\nBoil @water{9%l}.\n".into() }]).await.unwrap();
    assert_eq!((rep.updated, rep.conflicts), (0, 1), "{rep:?}");
    assert_eq!(rep.files[0].id, Some(Uuid::parse_str(X).unwrap()), "{rep:?}");
    keeps(&fx);
    // re-importing the file as it is now, without its id line, is recognised as unchanged
    let now = fx.remote_file("a.cook").unwrap();
    let without = now.replace(&format!("id: {X}\n"), "");
    let rep = fx.svc.import_files(vec![ImportFile { name: "a.cook".into(), content: without }]).await.unwrap();
    assert_eq!(rep.unchanged, 1, "{rep:?}");
    keeps(&fx);
}

/// Full-text and form updates must keep the id: the update
/// path builds the new text from the file's text in Git at the fetched head
/// (`build_source_with_existing`), so a full-text save that omits the id gets it written
/// back, one that carries the same id is accepted, one that carries a different id is refused
/// with a clear error, and structured (form/steps) updates keep it.
#[tokio::test]
async fn full_text_and_form_updates_keep_the_id() {
    let x = Uuid::parse_str(X).unwrap();
    let a = with_id(X, "Alpha", "Boil @water{1%l}.\n");
    let (_g, fx) = fixture!(&[("a.cook", a.as_str()), ("c.cook", "---\ntitle: Gamma\n---\nMix.\n")]);
    let keeps = |fx: &Fx| {
        let t = fx.remote_file("a.cook").unwrap();
        assert_eq!(identity::effective_id("a.cook", &t), (x, identity::IdSource::Persistent), "{t}");
    };
    // the client sends the text back with the id (as read)
    let r = fx.svc.update_recipe_opts(X, cook(&a.replace("1%l", "2%l")), rev(&fx.remote_blob("a.cook"))).await.unwrap();
    assert_eq!(r.id, Some(x));
    assert!(r.changed);
    keeps(&fx);
    // the client drops the id line: it is written back
    let r = fx.svc.update_recipe_opts(X, cook("---\ntitle: Alpha\n---\nBoil @water{3%l}.\n"), rev(&fx.remote_blob("a.cook"))).await.unwrap();
    assert!(fx.remote_file("a.cook").unwrap().contains(&format!("id: {X}")));
    assert_eq!(r.id, Some(x));
    // ... also when the client rewrote the front matter as `>>` lines
    let r = fx.svc.update_recipe_opts(X, cook(">> title: Alpha\n\nBoil @water{5%l}.\n"), rev(&fx.remote_blob("a.cook"))).await.unwrap();
    assert_eq!(r.id, Some(x));
    keeps(&fx);
    // a different id is refused with a clear error, and nothing changes
    let before = fx.remote_head();
    let other = fx.remote_file("a.cook").unwrap().replace(X, Y);
    let e = fx.svc.update_recipe_opts(X, cook(&other), rev(&fx.remote_blob("a.cook"))).await.unwrap_err();
    assert!(matches!(&e, AppError::BadRequest(m) if m.contains("cannot change a recipe's id") && m.contains(X) && m.contains(Y)), "{e}");
    assert_eq!(fx.remote_head(), before);
    // a form update (body + fields)
    let form = RecipeInput { title: Some("Alpha".into()), body: Some("Boil @water{4%l}.\n".into()), ..Default::default() };
    let r = fx.svc.update_recipe_opts(X, form, rev(&fx.remote_blob("a.cook"))).await.unwrap();
    assert_eq!(r.id, Some(x));
    keeps(&fx);
    // a steps update
    let steps = RecipeInput { title: Some("Alpha".into()), steps: vec![StepInput::Text("Boil @water{6%l}.".into())], ..Default::default() };
    let r = fx.svc.update_recipe_opts(X, steps, rev(&fx.remote_blob("a.cook"))).await.unwrap();
    assert_eq!(r.id, Some(x));
    keeps(&fx);
    assert!(fx.remote_file("a.cook").unwrap().contains("6%l"));
    // a recipe created through the application gets an id, and the same rule protects it
    let created = fx.svc.create_recipe(cook("---\ntitle: Beta\n---\nStir.\n")).await.unwrap();
    let beta = created.path.unwrap();
    let text = fx.remote_file(&beta).unwrap();
    assert_eq!(identity::effective_id(&beta, &text), (created.id.unwrap(), identity::IdSource::Persistent));
    let e = fx.svc.update_recipe_opts(&beta, cook(&text.replace(&created.id.unwrap().to_string(), Y)), rev(&fx.remote_blob(&beta))).await.unwrap_err();
    assert!(e.to_string().contains("cannot change a recipe's id"), "{e}");
    // an un-normalised recipe: an edit cannot add an id (normalisation does that)
    let e = fx.svc.update_recipe_opts(&path_id("c.cook").to_string(), cook(&with_id(Y, "Gamma", "Mix.\n")), rev(&fx.remote_blob("c.cook"))).await.unwrap_err();
    assert!(e.to_string().contains("cannot add one") && e.to_string().contains("normalize-id"), "{e}");
}

#[tokio::test]
async fn writes_by_path_derived_id_still_work_for_unnormalised_files() {
    let (_g, fx) = fixture!(&[("garlic-pasta.cook", PASTA)]);
    let id = path_id("garlic-pasta.cook").to_string();
    let r = fx.svc.assign_tag(&id, "tag", "quick", true).await.unwrap();
    assert_eq!((r.path.as_deref(), r.id), (Some("garlic-pasta.cook"), Some(path_id("garlic-pasta.cook"))));
    let d = fx.svc.delete_recipe_opts(&id, rev(&fx.remote_blob("garlic-pasta.cook"))).await.unwrap();
    assert!(d.changed);
    assert_eq!(d.id, Some(path_id("garlic-pasta.cook")));
}
