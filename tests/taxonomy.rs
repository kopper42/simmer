//! Repository-backed taxonomy definitions: the definitions file
//! `recipe-taxonomy.json`, its revision rule, ad-hoc labels, graceful degradation when the
//! file is invalid, rebuild from an empty database, and the migration of database-only
//! definitions.

mod common;

use axum::http::StatusCode;
use common::*;
use simmer::models::*;
use simmer::taxonomy::{ABSENT_REVISION, DEFINITIONS_PATH};
use serde_json::json;

const USES_X: &str = "---\ntitle: A\ntags: [x]\n---\n\nStep a.\n";

fn names(t: &[TagInfo]) -> Vec<(String, i64, bool)> {
    t.iter().map(|t| (t.name.clone(), t.recipes, t.defined)).collect()
}

fn create(name: &str, rev: Option<&str>) -> (TagCreate, BulkOptions) {
    (TagCreate { name: name.into(), recipes: vec![] }, BulkOptions { expected_revision: rev.map(str::to_string), ..Default::default() })
}

#[tokio::test]
async fn creating_an_empty_tag_writes_a_definition_in_one_commit() {
    let (_g, fx) = fixture!(&[("a.cook", USES_X)]);
    let l = fx.svc.tag_listing("tag").await.unwrap();
    assert_eq!(l.definitions.revision, ABSENT_REVISION);
    assert!(!l.definitions.exists);
    let n = fx.commit_count();
    let (req, opts) = create("Empty", Some(&l.definitions.revision));
    let r = as_done(fx.svc.create_tag_opts("tag", req, opts).await.unwrap());
    assert_eq!(r["recipes"], json!(0));
    assert_eq!(r["defined"], json!(true));
    assert_eq!(fx.commit_count(), n + 1);
    assert_eq!(fx.last_commit_files(), [DEFINITIONS_PATH]);
    assert_eq!(fx.remote_file(DEFINITIONS_PATH).unwrap(), "{\n  \"version\": 1,\n  \"tags\": [\n    \"Empty\"\n  ],\n  \"categories\": []\n}\n");
    assert!(fx.last_message().contains("Recipe-Server-Op-Type: tag_create"));
    let l = fx.svc.tag_listing("tag").await.unwrap();
    assert_eq!(names(&l.items), [("Empty".into(), 0, true), ("x".into(), 1, false)]);
    assert_eq!(l.definitions.revision, fx.remote_blob(DEFINITIONS_PATH));
    assert_eq!(l.definitions.source, "file");
    assert!(l.diagnostics.iter().any(|d| d.contains("\"x\"") && d.contains("ad-hoc")), "{:?}", l.diagnostics);
    // creating it again is a conflict
    let (req, opts) = create("empty", Some(&l.definitions.revision));
    let e = fx.svc.create_tag_opts("tag", req, opts).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::CONFLICT);
    // a category, with a recipe, in one commit: definition + assignment
    let r = fx.svc.create_tag("category", TagCreate { name: "Dinner".into(), recipes: vec!["a".into()] }).await.unwrap();
    assert_eq!(r["recipes"], json!(1));
    assert_eq!(fx.last_commit_files(), ["a.cook", DEFINITIONS_PATH]);
    assert!(fx.remote_file("a.cook").unwrap().contains("category: [Dinner]"));
}

#[tokio::test]
async fn concurrent_definition_changes_with_a_stale_revision_are_refused() {
    let (_g, fx) = fixture!(&[]);
    let rev0 = fx.svc.tag_listing("tag").await.unwrap().definitions.revision;
    let (req, opts) = create("first", Some(&rev0));
    as_done(fx.svc.create_tag_opts("tag", req, opts).await.unwrap());
    let head = fx.remote_head();
    // a second client still holding the old revision
    let (req, opts) = create("second", Some(&rev0));
    let e = fx.svc.create_tag_opts("tag", req, opts).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::CONFLICT);
    let j = error_json(&e);
    assert_eq!(j["reason"], "revision_mismatch");
    assert_eq!(j["path"], DEFINITIONS_PATH);
    assert_eq!(j["current_revision"], fx.remote_blob(DEFINITIONS_PATH).as_str());
    assert_eq!(fx.remote_head(), head);
    // an external edit of the file also invalidates a held revision
    let rev1 = fx.svc.tag_listing("tag").await.unwrap().definitions.revision;
    fx.external_commit(&[(DEFINITIONS_PATH, Some("{\"version\": 1, \"tags\": [\"first\", \"hand\"]}\n"))], "hand edit");
    let (req, opts) = create("second", Some(&rev1));
    assert_eq!(fx.svc.create_tag_opts("tag", req, opts).await.unwrap_err().status(), StatusCode::CONFLICT);
    // no revision and no preview: 428 while revisions are required
    let (req, _) = create("second", None);
    let e = fx.svc.create_tag_opts("tag", req, BulkOptions::default()).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::PRECONDITION_REQUIRED);
    // the same over HTTP: the list response carries the revision (as of the index) to send
    fx.svc.sync(SyncRequest::default()).await.unwrap();
    let app = common::app(&fx.svc);
    let (st, l) = http(&app, "GET", "/api/tags", &[], serde_json::Value::Null).await;
    assert_eq!(st, StatusCode::OK);
    let rev = l["definitions"]["revision"].as_str().unwrap().to_string();
    let (st, r) = http(&app, "POST", "/api/tags", &[], json!({ "name": "second", "expected_revision": rev })).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let (st, _) = http(&app, "POST", "/api/tags", &[], json!({ "name": "third", "expected_revision": rev })).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let defs = fx.remote_file(DEFINITIONS_PATH).unwrap();
    assert!(defs.contains("\"hand\"") && defs.contains("\"second\"") && !defs.contains("third"), "{defs}");
}

#[tokio::test]
async fn rename_updates_the_definitions_and_the_recipes_in_one_commit() {
    let (_g, fx) = fixture!(&[("a.cook", "---\ntitle: A\ntags: [old]\n---\n\nStep.\n"), (DEFINITIONS_PATH, "{\"version\": 1, \"tags\": [\"keep\", \"old\"]}\n")]);
    let p = as_preview(fx.svc.rename_tag_opts("tag", "old", TagRename { new_name: "new".into() }, preview()).await.unwrap());
    assert_eq!(p.targets.iter().map(|t| (t.path.as_str(), t.action.as_str())).collect::<Vec<_>>(), [("a.cook", "modify"), (DEFINITIONS_PATH, "definitions")]);
    assert!(p.definitions_changed);
    assert_eq!(p.targets[1].revision.as_deref(), Some(fx.remote_blob(DEFINITIONS_PATH).as_str()));
    // a concurrent change of the definitions file is a change of the target set
    fx.external_commit(&[(DEFINITIONS_PATH, Some("{\"version\": 1, \"tags\": [\"keep\", \"old\", \"more\"]}\n"))], "define more");
    let e = fx.svc.rename_tag_opts("tag", "old", TagRename { new_name: "new".into() }, with_token(&p.preview_token)).await.unwrap_err();
    assert_eq!(conflict_paths(&e, "changed"), [DEFINITIONS_PATH]);
    let p = as_preview(fx.svc.rename_tag_opts("tag", "old", TagRename { new_name: "new".into() }, preview()).await.unwrap());
    let n = fx.commit_count();
    let rep = as_done(fx.svc.rename_tag_opts("tag", "old", TagRename { new_name: "new".into() }, with_token(&p.preview_token)).await.unwrap());
    assert!(rep.definitions_changed);
    assert_eq!(fx.commit_count(), n + 1);
    assert_eq!(fx.last_commit_files(), ["a.cook", DEFINITIONS_PATH]);
    assert!(fx.remote_file(DEFINITIONS_PATH).unwrap().contains("\"keep\",\n    \"new\",\n    \"more\""));
    // deleting a defined tag removes the definition; the recipe assignment goes too
    fx.svc.delete_tag("tag", "new").await.unwrap();
    assert!(!fx.remote_file(DEFINITIONS_PATH).unwrap().contains("\"new\""));
    assert!(!fx.remote_file("a.cook").unwrap().contains("new"));
    let tags = fx.svc.list_tags("tag").await.unwrap();
    assert_eq!(names(&tags), [("keep".into(), 0, true), ("more".into(), 0, true)]);
    // deleting a definition nobody uses: only the file changes
    let rep = fx.svc.delete_tag("tag", "more").await.unwrap();
    assert_eq!((rep.changed_recipes, rep.definitions_changed), (0, true));
    assert_eq!(names(&fx.svc.list_tags("tag").await.unwrap()), [("keep".into(), 0, true)]);
}

#[tokio::test]
async fn ad_hoc_labels_are_listed_never_written_and_vanish_with_their_last_use() {
    let (_g, fx) = fixture!(&[("a.cook", USES_X), (DEFINITIONS_PATH, "{\"version\": 1, \"tags\": [\"defined\"]}\n")]);
    let l = fx.svc.tag_listing("tag").await.unwrap();
    assert_eq!(names(&l.items), [("defined".into(), 0, true), ("x".into(), 1, false)]);
    let before = fx.remote_file(DEFINITIONS_PATH).unwrap();
    fx.svc.sync(SyncRequest { full: true }).await.unwrap();
    assert_eq!(fx.remote_file(DEFINITIONS_PATH).unwrap(), before, "synchronization never writes definitions");
    // the last use of the ad-hoc label goes away: so does the label; the defined one stays
    fx.external_commit(&[("a.cook", Some("---\ntitle: A\n---\n\nStep a.\n"))], "untag");
    fx.svc.sync(SyncRequest::default()).await.unwrap();
    assert_eq!(names(&fx.svc.list_tags("tag").await.unwrap()), [("defined".into(), 0, true)]);
    // a definition removed from the file stops being defined (the flag is a projection)
    fx.external_commit(&[(DEFINITIONS_PATH, Some("{\"version\": 1}\n"))], "drop all");
    fx.svc.sync(SyncRequest::default()).await.unwrap();
    assert!(fx.svc.list_tags("tag").await.unwrap().is_empty());
}

#[tokio::test]
async fn an_invalid_definitions_file_degrades_gracefully_and_recovers() {
    let (_g, fx) = fixture!(&[("a.cook", USES_X), (DEFINITIONS_PATH, "{\"version\": 1, \"tags\": [\"keep\"]}\n")]);
    for (bad, why) in [
        ("{\"version\": 1, \"tags\": [\"keep\",]}\n", "not a valid definitions file"),
        ("{\"version\": 3, \"tags\": []}\n", "unsupported format version"),
        ("{\"version\": 1, \"tags\": [\"a\", \"A\"]}\n", "more than once"),
    ] {
        let head = fx.external_commit(&[(DEFINITIONS_PATH, Some(bad))], "break it");
        let rep = fx.svc.sync(SyncRequest::default()).await.unwrap();
        assert_eq!(rep.new_head, head, "indexing is not blocked");
        let l = fx.svc.tag_listing("tag").await.unwrap();
        assert!(l.definitions.stale && !l.definitions.valid, "{:?}", l.definitions);
        assert!(l.definitions.error.as_deref().unwrap().contains(why), "{:?}", l.definitions.error);
        assert_eq!(names(&l.items), [("keep".into(), 0, true), ("x".into(), 1, false)], "the last valid definitions stay");
        let st = fx.svc.sync_status().await.unwrap();
        let diag = st["diagnostics"].as_array().unwrap().iter().find(|d| d["path"] == DEFINITIONS_PATH).cloned().expect("a diagnostic");
        assert_eq!(diag["class"], "taxonomy");
        assert_eq!(diag["severity"], "error");
        assert_eq!(fx.svc.list_recipes(ListQuery::default()).await.unwrap().recipes.len(), 1, "recipes stay available");
        // label operations refuse to guess
        let e = fx.svc.delete_tag("tag", "x").await.unwrap_err();
        assert_eq!(error_json(&e)["reason"], "definitions_invalid");
        // a full reindex keeps the diagnostic and the stale definitions
        fx.svc.sync(SyncRequest { full: true }).await.unwrap();
        assert!(fx.svc.tag_listing("tag").await.unwrap().definitions.stale);
    }
    // a symbolic link is not followed
    common::git(&fx.helper, &["pull", "-q", "--rebase", "origin", "main"]);
    std::fs::remove_file(fx.helper.join(DEFINITIONS_PATH)).unwrap();
    std::os::unix::fs::symlink("/etc/passwd", fx.helper.join(DEFINITIONS_PATH)).unwrap();
    common::git(&fx.helper, &["add", "-A"]);
    common::git(&fx.helper, &["commit", "-q", "-m", "symlink"]);
    common::git(&fx.helper, &["push", "-q", "origin", "HEAD:main"]);
    fx.svc.sync(SyncRequest::default()).await.unwrap();
    let l = fx.svc.tag_listing("tag").await.unwrap();
    assert!(l.definitions.error.as_deref().unwrap().contains("symbolic link"), "{:?}", l.definitions);
    // fixed: recovered, diagnostic gone
    fx.external_commit(&[(DEFINITIONS_PATH, Some("{\"version\": 1, \"tags\": [\"fixed\"]}\n"))], "fix it");
    fx.svc.sync(SyncRequest::default()).await.unwrap();
    let l = fx.svc.tag_listing("tag").await.unwrap();
    assert!(!l.definitions.stale && l.definitions.valid);
    assert_eq!(names(&l.items), [("fixed".into(), 0, true), ("x".into(), 1, false)]);
    let st = fx.svc.sync_status().await.unwrap();
    assert!(!st["diagnostics"].as_array().unwrap().iter().any(|d| d["path"] == DEFINITIONS_PATH));
}

#[tokio::test]
async fn a_rebuild_from_an_empty_database_reproduces_the_definitions() {
    let (_g, fx) = fixture!(&[("a.cook", USES_X), ("b.cook", "---\ntitle: B\ncategory: Dinner\n---\n\nStep.\n")]);
    fx.svc.create_tag("tag", TagCreate { name: "Empty".into(), recipes: vec![] }).await.unwrap();
    fx.svc.create_tag("category", TagCreate { name: "Lunch".into(), recipes: vec![] }).await.unwrap();
    fx.svc.create_tag("tag", TagCreate { name: "X".into(), recipes: vec![] }).await.unwrap();
    let tags = fx.svc.tag_listing("tag").await.unwrap();
    let cats = fx.svc.tag_listing("category").await.unwrap();
    assert_eq!(names(&tags.items), [("Empty".into(), 0, true), ("X".into(), 1, true)], "the definition's spelling wins");
    Fx::wipe(&fx.svc).await;
    fx.svc.sync(SyncRequest { full: true }).await.unwrap();
    let tags2 = fx.svc.tag_listing("tag").await.unwrap();
    let cats2 = fx.svc.tag_listing("category").await.unwrap();
    assert_eq!(names(&tags2.items), names(&tags.items));
    assert_eq!(names(&cats2.items), names(&cats.items));
    assert_eq!(names(&cats2.items), [("Dinner".into(), 1, false), ("Lunch".into(), 0, true)]);
    assert_eq!(tags2.definitions.revision, tags.definitions.revision);
    assert_eq!(tags2.definitions.source, "file");
}

#[tokio::test]
async fn database_only_definitions_are_migrated_with_a_dry_run_and_a_comparison() {
    let (_g, fx) = fixture!(&[("a.cook", USES_X)]);
    // the state an older release leaves behind: declared rows that exist only in Postgres
    for (name, kind) in [("Legacy", "tag"), ("x", "tag"), ("Old Course", "category")] {
        let sql = fx.svc.pool.pick(
            "INSERT INTO tags (name, kind, declared) VALUES ($1, $2, true) ON CONFLICT (kind, lower(name)) DO UPDATE SET declared = true",
            "INSERT INTO tags (name, kind, declared, name_key) VALUES ($1, $2, true, $3) ON CONFLICT (kind, name_key) DO UPDATE SET declared = true",
        );
        // the third value is the lowercase name, which only the SQLite statement uses
        let key = name.to_lowercase();
        let values = [name, kind, key.as_str()];
        simmer::db::testing::execute(&fx.svc.pool, sql, if fx.svc.pool.is_sqlite() { &values } else { &values[..2] }).await;
    }
    let before_tags = names(&fx.svc.list_tags("tag").await.unwrap());
    assert_eq!(before_tags, [("Legacy".into(), 0, true), ("x".into(), 1, true)]);
    // incremental and full syncs keep them (legacy mode)
    fx.svc.sync(SyncRequest { full: true }).await.unwrap();
    assert_eq!(names(&fx.svc.list_tags("tag").await.unwrap()), before_tags);
    let l = fx.svc.tag_listing("tag").await.unwrap();
    assert_eq!(l.definitions.source, "legacy");
    // anything that would create the file or touch a legacy definition first is refused
    let e = fx.svc.create_tag("tag", TagCreate { name: "New".into(), recipes: vec![] }).await.unwrap_err();
    assert_eq!(error_json(&e)["reason"], "taxonomy_migration_required");
    let e = fx.svc.delete_tag("tag", "Legacy").await.unwrap_err();
    assert_eq!(error_json(&e)["reason"], "taxonomy_migration_required");
    let head = fx.remote_head();

    // dry run
    let p = as_preview(fx.svc.export_taxonomy_opts(preview()).await.unwrap());
    assert_eq!(p.targets.len(), 1);
    assert_eq!(p.targets[0].path, DEFINITIONS_PATH);
    assert_eq!(p.targets[0].occurrences, 3);
    let detail = p.detail.clone().unwrap();
    assert_eq!(detail["definitions"]["tags"], json!(["Legacy", "x"]));
    assert_eq!(detail["definitions"]["categories"], json!(["Old Course"]));
    assert_eq!(fx.remote_head(), head, "a dry run changes nothing");

    // apply
    let r = as_done(fx.svc.export_taxonomy_opts(with_token(&p.preview_token)).await.unwrap());
    assert!(r.edit.changed && r.edit.definitions_changed);
    assert_eq!(fx.last_commit_files(), [DEFINITIONS_PATH]);
    assert!(r.comparison.compared && r.comparison.identical, "{:?}", r.comparison);
    assert_eq!(r.exported.len(), 3);
    assert_eq!(fx.svc.tag_listing("tag").await.unwrap().definitions.source, "file");
    // the definitions now survive a rebuild
    Fx::wipe(&fx.svc).await;
    fx.svc.sync(SyncRequest { full: true }).await.unwrap();
    assert_eq!(names(&fx.svc.list_tags("tag").await.unwrap()), before_tags);
    assert_eq!(names(&fx.svc.list_tags("category").await.unwrap()), [("Old Course".to_string(), 0, true)]);
    // running it again changes nothing
    let again = as_done(fx.svc.export_taxonomy_opts(BulkOptions::latest()).await.unwrap());
    assert!(!again.edit.changed && again.comparison.identical);
    // and the declared flag is now cleared when a definition is removed
    fx.svc.delete_tag("tag", "Legacy").await.unwrap();
    assert_eq!(names(&fx.svc.list_tags("tag").await.unwrap()), [("x".into(), 1, true)]);
}

#[tokio::test]
async fn a_hand_made_file_does_not_discard_unmigrated_definitions() {
    let (_g, fx) = fixture!(&[("a.cook", USES_X)]);
    let legacy = fx.svc.pool.pick(
        "INSERT INTO tags (name, kind, declared) VALUES ('Legacy', 'tag', true)",
        "INSERT INTO tags (name, name_key, kind, declared) VALUES ('Legacy', 'legacy', 'tag', true)",
    );
    simmer::db::testing::execute(&fx.svc.pool, legacy, &[]).await;
    fx.external_commit(&[(DEFINITIONS_PATH, Some("{\"version\": 1, \"tags\": [\"hand\"]}\n"))], "hand-made file");
    fx.svc.sync(SyncRequest::default()).await.unwrap();
    assert_eq!(names(&fx.svc.list_tags("tag").await.unwrap()), [("hand".into(), 0, true), ("Legacy".into(), 0, true), ("x".into(), 1, false)]);
    let st = fx.svc.sync_status().await.unwrap();
    let d = st["diagnostics"].as_array().unwrap().iter().find(|d| d["path"] == DEFINITIONS_PATH).cloned().unwrap();
    assert_eq!(d["severity"], "warning");
    assert!(d["message"].as_str().unwrap().contains("Legacy"));
    let r = fx.svc.export_taxonomy_opts(BulkOptions::latest()).await.unwrap();
    let r = as_done(r);
    assert!(r.comparison.identical, "{:?}", r.comparison);
    assert!(fx.remote_file(DEFINITIONS_PATH).unwrap().contains("\"hand\",\n    \"Legacy\""));
    assert_eq!(fx.svc.tag_listing("tag").await.unwrap().definitions.source, "file");
}
