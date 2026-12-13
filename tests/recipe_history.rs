//! Per-recipe history and restore (docs/MCP.md, "History and restore"): the version list
//! (newest first, trailers, paging, renames), one version, the diff a commit made, and the
//! restore write (a new commit with trailers, revision check, idempotency, the recipe id kept,
//! pictures brought back from the old commit or dropped on request), the access groups and
//! the MCP tools.
//!
//! Uses throwaway bare repositories and `TEST_DATABASE_URL` (skips when unset).

use std::process::Command;

use axum::http::StatusCode;
use serde_json::{json, Value};
use simmer::access::{Group, Rule};
use simmer::models::{HistoryQuery, IdWriteRequest, RestoreRequest, WriteOptions};

mod common;
use common::*;

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/images/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn sha256(b: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(b))
}

/// Repository paths of a fixture picture and of a thumbnail stored for it.
fn pic(name: &str) -> String {
    let h = sha256(&fixture(name));
    let ext = name.rsplit('.').next().unwrap();
    format!("images/{}/{h}.{ext}", &h[..2])
}

fn thumb_for(full: &str, thumb_ext: &str) -> String {
    let (stem, _) = full.rsplit_once('.').unwrap();
    format!("{stem}.thumb.{thumb_ext}")
}

const PASTA_V1: &str = "---\ntitle: Pasta\n---\n\nBoil @pasta{200%g} in @water{2%l}.\n";
const PASTA_V2: &str = "---\ntitle: Pasta\n---\n\nBoil @pasta{250%g} in @water{2%l}.\n";
/// Long enough that a one-line change keeps git's rename detection (50 % similarity).
const LONG_V1: &str = "---\ntitle: Pasta\nservings: 2\n---\n\nBring @water{2%l} to the boil.\n\nSalt it with @salt{1%tbsp}.\n\nBoil @pasta{200%g} for ~{9%minutes}.\n\nDrain and toss with @butter{20%g}.\n\nGrate @parmesan{30%g} over it.\n\nServe at once.\n";
const PASTA_V3: &str = "---\ntitle: Pasta al dente\n---\n\nBoil @pasta{250%g} in @water{2%l} for ~{9%minutes}.\n";

impl Fx {
    fn remote_has(&self, path: &str) -> bool {
        Command::new("git").arg("-C").arg(&self.bare).args(["cat-file", "-e", &format!("main:{path}")]).status().unwrap().success()
    }

    fn blob_at(&self, commit: &str, path: &str) -> String {
        git(&self.bare, &["rev-parse", &format!("{commit}:{path}")]).trim().to_string()
    }

    async fn revision(&self, id: &str) -> String {
        self.svc.get_recipe(id).await.unwrap().summary.blob_sha
    }

    async fn sync(&self) {
        self.svc.sync_inner(false, "test").await.unwrap();
    }
}

/// Seed `pasta.cook` (v1, an external commit), then two web saves by `tester` (v2, v3).
/// Returns the app and the three commits, oldest first.
async fn three_versions(fx: &Fx) -> (axum::Router, Vec<String>) {
    let seed = fx.remote_head();
    let app = app(&fx.svc);
    for text in [PASTA_V2, PASTA_V3] {
        let rev = fx.revision("pasta").await;
        let (st, v) = http(&app, "PUT", "/api/recipes/pasta", &[], json!({"cook": text, "expected_revision": rev})).await;
        assert_eq!(st, StatusCode::OK, "{v}");
    }
    let log = git(&fx.bare, &["log", "--format=%H", "main"]);
    let mut commits: Vec<String> = log.lines().take(2).map(str::to_string).collect();
    commits.push(seed);
    commits.reverse();
    (app, commits)
}

#[tokio::test]
async fn history_lists_versions_newest_first_with_trailers_and_pages() {
    let (_g, fx) = fixture!(&[("pasta.cook", PASTA_V1), ("other.cook", ">> title: Other\n\nStir.\n")]);
    let (app, c) = three_versions(&fx).await;

    let (st, h) = http(&app, "GET", "/api/recipes/pasta/history", &[], Value::Null).await;
    assert_eq!(st, StatusCode::OK, "{h}");
    assert_eq!(h["recipe"]["path"], "pasta.cook");
    assert_eq!(h["recipe"]["slug"], "pasta");
    assert!(h["recipe"]["id"].is_string());
    assert_eq!(h["has_more"], false);
    let v = h["versions"].as_array().unwrap();
    assert_eq!(v.iter().map(|e| e["commit"].as_str().unwrap()).collect::<Vec<_>>(), vec![c[2].as_str(), c[1].as_str(), c[0].as_str()]);
    assert_eq!(v[0]["subject"], "Update recipe: Pasta al dente");
    assert_eq!(v[0]["created_by"], "tester");
    assert_eq!(v[0]["op_type"], "update");
    assert_eq!(v[0]["path"], "pasta.cook");
    assert_eq!(v[0]["revision"].as_str().unwrap(), fx.blob_at(&c[2], "pasta.cook"));
    assert_eq!(v[1]["revision"].as_str().unwrap(), fx.blob_at(&c[1], "pasta.cook"));
    // the seed commit was made by hand: it is listed, without trailer information
    assert_eq!(v[2]["subject"], "seed");
    assert_eq!(v[2]["created_by"], Value::Null);
    assert_eq!(v[2]["op_type"], Value::Null);
    assert!(v[0]["time"].as_str().unwrap().contains('T'), "RFC 3339 time: {}", v[0]["time"]);
    for e in v {
        assert!(!e["subject"].as_str().unwrap().contains("Recipe-Server"), "the subject never carries trailers");
    }

    // paging: limit and before (full or abbreviated)
    let p1 = fx.svc.recipe_history("pasta", HistoryQuery { limit: Some(1), before: None }).await.unwrap();
    assert_eq!((p1.versions.len(), p1.has_more), (1, true));
    let p2 = fx.svc.recipe_history("pasta", HistoryQuery { limit: Some(1), before: Some(c[2][..8].to_string()) }).await.unwrap();
    assert_eq!((p2.versions[0].commit.as_str(), p2.has_more), (c[1].as_str(), true));
    let p3 = fx.svc.recipe_history("pasta", HistoryQuery { limit: Some(5), before: Some(c[1].clone()) }).await.unwrap();
    assert_eq!((p3.versions.len(), p3.has_more), (1, false));
    let all = fx.svc.recipe_history("pasta", HistoryQuery { limit: Some(100_000), before: None }).await.unwrap();
    assert_eq!(all.versions.len(), 3, "the limit is capped, not refused");
    // the same through the query string
    let (st, h) = http(&app, "GET", &format!("/api/recipes/pasta/history?limit=1&before={}", &c[1][..10]), &[], Value::Null).await;
    assert_eq!((st, h["versions"][0]["commit"].as_str()), (StatusCode::OK, Some(c[0].as_str())), "{h}");

    // a before that is not in the history, or not a hex commit name: 404
    for bad in ["HEAD", "main", "zzzz", "--all", "0000000000"] {
        let e = fx.svc.recipe_history("pasta", HistoryQuery { limit: None, before: Some(bad.into()) }).await.unwrap_err();
        assert_eq!(e.code(), "not_found", "{bad}");
    }
    let other = fx.external_commit(&[("other.cook", Some(">> title: Other\n\nStir well.\n"))], "other only");
    fx.sync().await;
    let e = fx.svc.recipe_history("pasta", HistoryQuery { limit: None, before: Some(other) }).await.unwrap_err();
    assert_eq!(e.code(), "not_found", "a commit that did not change the recipe");
    assert_eq!(fx.svc.recipe_history("nope", HistoryQuery::default()).await.unwrap_err().code(), "not_found");
}

#[tokio::test]
async fn a_renamed_recipe_shows_both_paths_and_its_old_versions() {
    let (_g, fx) = fixture!(&[("pasta.cook", LONG_V1)]);
    let seed = fx.remote_head();
    fx.external(
        |d| {
            std::fs::remove_file(d.join("pasta.cook")).unwrap();
            std::fs::create_dir_all(d.join("mains")).unwrap();
            std::fs::write(d.join("mains/noodles.cook"), LONG_V1.replace("200%g", "220%g")).unwrap();
        },
        "move to mains",
    );
    let moved = fx.remote_head();
    fx.sync().await;

    let h = fx.svc.recipe_history("noodles", HistoryQuery::default()).await.unwrap();
    assert_eq!(h.recipe.path, "mains/noodles.cook");
    let paths: Vec<(&str, &str)> = h.versions.iter().map(|v| (v.commit.as_str(), v.path.as_str())).collect();
    assert_eq!(paths, vec![(moved.as_str(), "mains/noodles.cook"), (seed.as_str(), "pasta.cook")]);

    let old = fx.svc.recipe_version("noodles", &seed).await.unwrap();
    assert_eq!((old.detail.summary.path.as_str(), old.detail.summary.slug.as_str()), ("pasta.cook", "pasta"));
    assert_eq!(old.detail.cook_source, LONG_V1);
    assert_eq!(old.detail.summary.id, h.recipe.id, "the current id");

    let d = fx.svc.recipe_version_diff("noodles", &moved).await.unwrap();
    assert_eq!((d.path.as_str(), d.old_path.as_deref()), ("mains/noodles.cook", Some("pasta.cook")));
    assert!(d.diff.contains("rename from pasta.cook") && d.diff.contains("rename to mains/noodles.cook"), "{}", d.diff);
    assert!(d.diff.contains("-Boil @pasta{200%g}") && d.diff.contains("+Boil @pasta{220%g}"), "{}", d.diff);

    // restoring the version from before the move writes it at the current path
    let rev = fx.revision("noodles").await;
    let r = fx.svc.restore_recipe_opts("noodles", RestoreRequest { commit: seed.clone(), ..Default::default() }, rev_opts(&rev)).await.unwrap();
    assert_eq!(r.result.path.as_deref(), Some("mains/noodles.cook"));
    assert_eq!(fx.remote_file("mains/noodles.cook").as_deref(), Some(LONG_V1));
    assert!(!fx.remote_has("pasta.cook"));
}

fn rev_opts(r: &str) -> WriteOptions {
    WriteOptions { idempotency_key: None, expected_revision: Some(r.to_string()) }
}

#[tokio::test]
async fn one_version_and_its_diff() {
    let (_g, fx) = fixture!(&[("pasta.cook", PASTA_V1), ("other.cook", ">> title: Other\n\nStir.\n")]);
    let (app, c) = three_versions(&fx).await;

    let (st, v) = http(&app, "GET", &format!("/api/recipes/pasta/history/{}", c[1]), &[], Value::Null).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["title"], "Pasta");
    assert_eq!(v["cook_source"], PASTA_V2);
    assert_eq!(v["revision"].as_str().unwrap(), fx.blob_at(&c[1], "pasta.cook"));
    assert_eq!(v["blob_sha"], v["revision"]);
    assert_eq!(v["version"]["commit"].as_str().unwrap(), c[1]);
    assert_eq!(v["version"]["created_by"], "tester");
    assert_eq!(v["version"]["op_type"], "update");
    assert_eq!(v["version"]["subject"], "Update recipe: Pasta");
    assert_eq!(v["ingredients"][0]["name"], "pasta");
    assert_eq!(v["ingredients"][0]["quantity"], "250");
    assert!(v["steps"].as_array().is_some_and(|s| s.len() == 1), "{v}");
    assert!(v["metadata"].is_object());
    // the current recipe is unchanged by reading an old version
    let (_, cur) = http(&app, "GET", "/api/recipes/pasta", &[], Value::Null).await;
    assert_eq!(cur["title"], "Pasta al dente");
    assert_eq!(cur["id"], v["id"]);

    // abbreviated commit
    let (st, v2) = http(&app, "GET", &format!("/api/recipes/pasta/history/{}", &c[0][..7]), &[], Value::Null).await;
    assert_eq!((st, v2["cook_source"].as_str()), (StatusCode::OK, Some(PASTA_V1)));

    // the diff that commit made
    let (st, d) = http(&app, "GET", &format!("/api/recipes/pasta/history/{}?diff=true", c[2]), &[], Value::Null).await;
    assert_eq!(st, StatusCode::OK, "{d}");
    let diff = d["diff"].as_str().unwrap();
    assert!(diff.contains("-title: Pasta\n") && diff.contains("+title: Pasta al dente\n"), "{diff}");
    assert!(diff.contains("+Boil @pasta{250%g} in @water{2%l} for ~{9%minutes}."), "{diff}");
    // the first version: a diff against nothing
    let d0 = fx.svc.recipe_version_diff("pasta", &c[0]).await.unwrap();
    assert!(d0.diff.contains("new file mode") && d0.diff.contains("+Boil @pasta{200%g}"), "{}", d0.diff);

    // refused with 404: a commit that did not change the file, unknown, not hex, not an ancestor
    let other = fx.external_commit(&[("other.cook", Some(">> title: Other\n\nStir well.\n"))], "other only");
    fx.sync().await;
    git(&fx.helper, &["pull", "-q", "--rebase", "origin", "main"]);
    git(&fx.helper, &["checkout", "-q", "-b", "side"]);
    std::fs::write(fx.helper.join("pasta.cook"), "side branch\n").unwrap();
    git(&fx.helper, &["commit", "-q", "-am", "side"]);
    git(&fx.helper, &["push", "-q", "origin", "side"]);
    let side = git(&fx.helper, &["rev-parse", "HEAD"]).trim().to_string();
    git(&fx.clone, &["fetch", "-q", "origin", "side"]);
    for bad in [other.as_str(), "deadbeefdeadbeef", "HEAD", "HEAD~1", "main", side.as_str(), "abc"] {
        let (st, e) = http(&app, "GET", &format!("/api/recipes/pasta/history/{bad}"), &[], Value::Null).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{bad}: {e}");
        let (st, _) = http(&app, "GET", &format!("/api/recipes/pasta/history/{bad}?diff=true"), &[], Value::Null).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{bad} (diff)");
    }
}

#[tokio::test]
async fn restore_makes_a_new_commit_with_trailers_and_checks_the_revision() {
    let (_g, fx) = fixture!(&[("pasta.cook", PASTA_V1)]);
    let (app, c) = three_versions(&fx).await;
    let before = fx.commit_count();
    let head = fx.remote_head();
    let rev = fx.revision("pasta").await;

    // no revision: 428; a wrong one: 409 with the current revision
    let (st, e) = http(&app, "POST", "/api/recipes/pasta/restore", &[], json!({"commit": c[0]})).await;
    assert_eq!(st, StatusCode::PRECONDITION_REQUIRED, "{e}");
    let (st, e) = http(&app, "POST", "/api/recipes/pasta/restore", &[], json!({"commit": c[0], "expected_revision": fx.blob_at(&c[1], "pasta.cook")})).await;
    assert_eq!((st, e["error"]["code"].as_str(), e["error"]["current_revision"].as_str()), (StatusCode::CONFLICT, Some("conflict"), Some(rev.as_str())), "{e}");
    // a commit that is not in the history: 404
    let (st, _) = http(&app, "POST", "/api/recipes/pasta/restore", &[], json!({"commit": "HEAD~2", "expected_revision": rev})).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(fx.commit_count(), before, "nothing was written");

    let (st, r) = http(&app, "POST", "/api/recipes/pasta/restore", &[("idempotency-key", "restore-1")], json!({"commit": &c[0][..9], "expected_revision": rev})).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r["unchanged"], false);
    assert_eq!(r["changed"], true);
    assert_eq!(r["restored_from"].as_str().unwrap(), c[0]);
    assert_eq!(r["operation_id"], "restore-1");
    assert_eq!(r["outcome"], "saved_indexed");
    assert_eq!(r["restored_pictures"], json!([]));
    assert_eq!(r["dropped_pictures"], json!([]));
    assert_eq!(fx.commit_count(), before + 1);
    let new_head = fx.remote_head();
    assert_ne!(new_head, head);
    assert_eq!(r["commit"].as_str().unwrap(), new_head);
    // history is kept: the new commit's parent is the old head
    assert_eq!(git(&fx.bare, &["rev-parse", "main^"]).trim(), head);
    assert_eq!(fx.remote_file("pasta.cook").as_deref(), Some(PASTA_V1));
    assert_eq!(r["revision"].as_str().unwrap(), fx.blob_at(&c[0], "pasta.cook"), "the same content, the same blob");
    let msg = fx.last_message();
    let date = git(&fx.bare, &["log", "-1", "--format=%cs", &c[0]]).trim().to_string();
    assert!(msg.starts_with(&format!("Restore recipe: Pasta (version from {date})\n")), "{msg}");
    let trailers = fx.last_trailers();
    assert!(trailers.contains("Recipe-Server-Op-Type: restore"), "{trailers}");
    assert!(trailers.contains("Created-by: tester"), "{trailers}");
    assert!(trailers.contains("Recipe-Server-Op-Id: restore-1"), "{trailers}");
    assert!(trailers.contains("Recipe-Server-Caller: user:tester"), "{trailers}");
    // the index serves the restored text
    let (_, cur) = http(&app, "GET", "/api/recipes/pasta", &[], Value::Null).await;
    assert_eq!((cur["title"].as_str(), cur["blob_sha"].as_str()), (Some("Pasta"), r["revision"].as_str()));
    // and the history lists the restore first
    let h = fx.svc.recipe_history("pasta", HistoryQuery::default()).await.unwrap();
    assert_eq!((h.versions.len(), h.versions[0].op_type.as_deref(), h.versions[0].created_by.as_deref()), (4, Some("restore"), Some("tester")));

    // the same key again: the original result, no second commit
    let (st, again) = http(&app, "POST", "/api/recipes/pasta/restore", &[("idempotency-key", "restore-1")], json!({"commit": &c[0][..9], "expected_revision": rev})).await;
    assert_eq!((st, again["replayed"].as_bool(), again["commit"].as_str()), (StatusCode::OK, Some(true), r["commit"].as_str()), "{again}");
    assert_eq!(fx.commit_count(), before + 1);
    // the same key for another request
    let (st, e) = http(&app, "POST", "/api/recipes/pasta/restore", &[("idempotency-key", "restore-1")], json!({"commit": c[1], "expected_revision": r["revision"]})).await;
    assert_eq!((st, e["error"]["code"].as_str()), (StatusCode::UNPROCESSABLE_ENTITY, Some("idempotency_key_reused")), "{e}");

    // restoring what the file already is: 200, unchanged, no commit
    let (st, u) = http(&app, "POST", "/api/recipes/pasta/restore", &[], json!({"commit": c[0], "expected_revision": r["revision"]})).await;
    assert_eq!(st, StatusCode::OK, "{u}");
    assert_eq!((u["unchanged"].as_bool(), u["changed"].as_bool(), u["commit"].clone()), (Some(true), Some(false), Value::Null));
    assert_eq!(fx.commit_count(), before + 1);
    assert_eq!(fx.dirty(), "", "the clone's work tree is clean");
}

#[tokio::test]
async fn restore_keeps_the_current_recipe_id() {
    let (_g, fx) = fixture!(&[("pasta.cook", PASTA_V1)]);
    let seed = fx.remote_head();
    let rev = fx.revision("pasta").await;
    let report = fx.svc.normalize_recipe_id("pasta", IdWriteRequest { expected_revision: Some(rev), ..Default::default() }, WriteOptions::default()).await.unwrap();
    let id = fx.svc.get_recipe("pasta").await.unwrap().summary.id;
    assert!(fx.remote_file("pasta.cook").unwrap().contains(&format!("id: {id}")), "{report:?}");

    // the old version has no id line: the restored file gets the current one
    let rev = fx.revision("pasta").await;
    fx.svc.restore_recipe_opts("pasta", RestoreRequest { commit: seed, ..Default::default() }, rev_opts(&rev)).await.unwrap();
    let text = fx.remote_file("pasta.cook").unwrap();
    assert!(text.contains(&format!("id: {id}")) && text.contains("@pasta{200%g}"), "{text}");
    assert_eq!(fx.svc.get_recipe("pasta").await.unwrap().summary.id, id);

    // a version with another id: the id stays the current one
    let other = uuid::Uuid::new_v4();
    let rev = fx.revision("pasta").await;
    fx.svc
        .update_recipe_opts("pasta", cook(&format!("---\nid: {id}\ntitle: Pasta\n---\n\nBoil @pasta{{300%g}}.\n")), rev_opts(&rev))
        .await
        .unwrap();
    let foreign = fx.external_commit(&[("pasta.cook", Some(&format!("---\nid: {other}\ntitle: Pasta\n---\n\nBoil @pasta{{400%g}}.\n")))], "hand edit with another id");
    fx.external_commit(&[("pasta.cook", Some(&format!("---\nid: {id}\ntitle: Pasta\n---\n\nBoil @pasta{{500%g}}.\n")))], "hand edit back");
    fx.sync().await;
    let rev = fx.revision(&id.to_string()).await;
    let r = fx.svc.restore_recipe_opts(&id.to_string(), RestoreRequest { commit: foreign, ..Default::default() }, rev_opts(&rev)).await.unwrap();
    assert!(!r.unchanged);
    let text = fx.remote_file("pasta.cook").unwrap();
    assert!(text.contains(&format!("id: {id}")) && !text.contains(&other.to_string()), "{text}");
    assert!(text.contains("@pasta{400%g}"), "{text}");
    assert_eq!(fx.svc.get_recipe("pasta").await.unwrap().summary.id, id);
}

#[tokio::test]
async fn restore_brings_back_pictures_removed_since() {
    let jpg = pic("a.jpg");
    let thumb = thumb_for(&jpg, "jpg");
    let png = pic("b.png");
    let text = format!("---\ntitle: Toast\nimage: {jpg}\n---\n\nToast the bread. [- image: {png} -]\n\nServe.\n");
    let files: Vec<(&str, Vec<u8>)> =
        vec![("toast.cook", text.clone().into_bytes()), (jpg.as_str(), fixture("a.jpg")), (thumb.as_str(), fixture("a-thumb.jpg")), (png.as_str(), fixture("b.png"))];
    let _g = DB_LOCK.lock().await;
    let Some(fx) = Fx::with(&files, |_| {}).await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let seed = fx.remote_head();
    // an edit without the main picture: the save removes it and its thumbnail
    let rev = fx.revision("toast").await;
    fx.svc.update_recipe_opts("toast", cook(&format!("---\ntitle: Toast\n---\n\nToast the bread. [- image: {png} -]\n\nServe.\n")), rev_opts(&rev)).await.unwrap();
    assert!(!fx.remote_has(&jpg) && !fx.remote_has(&thumb), "removed with the reference");
    assert!(fx.remote_has(&png));

    // the old version marks the gone picture unavailable
    let v = fx.svc.recipe_version("toast", &seed).await.unwrap();
    let main = v.detail.summary.image.clone().unwrap();
    assert_eq!((main.path.as_str(), main.available), (jpg.as_str(), Some(false)));
    assert_eq!(v.detail.steps[0].images[0].available, Some(true), "the step picture is still there");
    let j = serde_json::to_value(&v).unwrap();
    assert_eq!(j["image"]["available"], false);
    // the current recipe has no `available` key
    let cur = serde_json::to_value(fx.svc.get_recipe("toast").await.unwrap()).unwrap();
    assert!(cur["steps"][0]["images"][0].get("available").is_none(), "{cur}");

    let rev = fx.revision("toast").await;
    let r = fx.svc.restore_recipe_opts("toast", RestoreRequest { commit: seed.clone(), ..Default::default() }, rev_opts(&rev)).await.unwrap();
    assert!(!r.unchanged);
    assert_eq!(r.restored_pictures, {
        let mut v = vec![jpg.clone(), thumb.clone()];
        v.sort();
        v
    });
    assert!(r.dropped_pictures.is_empty());
    assert_eq!(fx.remote_file("toast.cook").as_deref(), Some(text.as_str()));
    // one commit: the recipe and the picture files
    assert_eq!(fx.last_commit_status(), {
        let mut v = vec![format!("A {jpg}"), format!("A {thumb}"), "M toast.cook".to_string()];
        v.sort();
        v
    });
    // the index serves them again
    let d = fx.svc.get_recipe("toast").await.unwrap();
    let img = d.summary.image.unwrap();
    assert_eq!((img.width, img.thumb_url.is_some()), (Some(32), true), "{img:?}");
    // referenced, so gc-images keeps them
    let gc = fx.svc.gc_images(true).await.unwrap();
    assert!(gc.unreferenced.is_empty(), "{gc:?}");
}

#[tokio::test]
async fn a_picture_found_nowhere_is_refused_or_dropped_on_request() {
    let jpg = pic("a.jpg");
    let png = pic("b.png");
    let webp = pic("c.webp");
    // made by hand: references to pictures that were never committed
    let text = format!("---\ntitle: Soup\nimages:\n  - {jpg}\n  - {webp}\n---\n\nCook the soup. [- image: {png} -]\n\nServe.\n");
    let files: Vec<(&str, Vec<u8>)> = vec![("soup.cook", text.into_bytes()), (webp.as_str(), fixture("c.webp"))];
    let _g = DB_LOCK.lock().await;
    let Some(fx) = Fx::with(&files, |_| {}).await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let seed = fx.remote_head();
    let rev = fx.revision("soup").await;
    fx.svc.update_recipe_opts("soup", cook(&format!("---\ntitle: Soup\nimages:\n  - {webp}\n---\n\nCook the soup slowly.\n\nServe.\n")), rev_opts(&rev)).await.unwrap();
    let before = fx.commit_count();

    let app = app(&fx.svc);
    let rev = fx.revision("soup").await;
    let (st, e) = http(&app, "POST", "/api/recipes/soup/restore", &[], json!({"commit": seed, "expected_revision": rev})).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY, "{e}");
    assert_eq!(e["error"]["code"], "missing_pictures");
    let mut listed: Vec<String> = e["error"]["pictures"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    listed.sort();
    let mut want = vec![jpg.clone(), png.clone()];
    want.sort();
    assert_eq!(listed, want);
    assert_eq!(fx.commit_count(), before, "nothing was written");
    assert_eq!(fx.dirty(), "");

    let (st, r) = http(&app, "POST", "/api/recipes/soup/restore", &[], json!({"commit": seed, "expected_revision": rev, "drop_missing_pictures": true})).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let mut dropped: Vec<String> = r["dropped_pictures"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    dropped.sort();
    assert_eq!(dropped, want);
    let now = fx.remote_file("soup.cook").unwrap();
    assert!(!now.contains(&jpg) && !now.contains(&png), "{now}");
    assert!(now.contains(&webp) && now.contains("Cook the soup."), "{now}");
    assert_eq!(fx.commit_count(), before + 1);
}

#[test]
fn the_routes_name_their_groups_and_tools() {
    let rows = simmer::routes::table();
    let find = |m: &str, p: &str| rows.iter().map(|(e, _)| e).find(|e| e.method == m && e.path == p).unwrap_or_else(|| panic!("{m} {p} missing")).clone();
    let h = find("GET", "/api/recipes/{id}/history");
    assert_eq!((h.rule, h.tool), (Rule::Group(Group::Read), "recipes_history"));
    let v = find("GET", "/api/recipes/{id}/history/{commit}");
    assert_eq!((v.rule, v.tool), (Rule::Group(Group::Read), "recipes_history_get"));
    let r = find("POST", "/api/recipes/{id}/restore");
    assert_eq!((r.rule, r.tool), (Rule::Group(Group::Modify), "recipes_restore"));
    let tools = simmer::mcp::RecipeMcp::tools();
    let ro = |n: &str| tools.iter().find(|(t, _)| t == n).map(|(_, r)| *r);
    assert_eq!((ro("recipes_history"), ro("recipes_history_get"), ro("recipes_restore")), (Some(true), Some(true), Some(false)));
}

#[tokio::test]
async fn the_tools_over_mcp() {
    let (_g, fx) = fixture!(&[("pasta.cook", PASTA_V1)]);
    let (app, c) = three_versions(&fx).await;
    let (err, h) = mcp(&app, "recipes_history", json!({"id": "pasta", "limit": 2})).await;
    assert!(!err, "{h}");
    assert_eq!((h["versions"].as_array().unwrap().len(), h["has_more"].as_bool()), (2, Some(true)));
    let (err, v) = mcp(&app, "recipes_history_get", json!({"id": "pasta", "commit": c[0]})).await;
    assert!(!err, "{v}");
    assert_eq!(v["cook_source"], PASTA_V1);
    let (err, d) = mcp(&app, "recipes_history_get", json!({"id": "pasta", "commit": c[1], "diff": true})).await;
    assert!(!err && d["diff"].as_str().unwrap().contains("+Boil @pasta{250%g}"), "{d}");
    let (err, e) = mcp(&app, "recipes_history_get", json!({"id": "pasta", "commit": "HEAD"})).await;
    assert!(err && e["error"]["code"] == "not_found", "{e}");

    let rev = fx.revision("pasta").await;
    let (err, r) = mcp(&app, "recipes_restore", json!({"id": "pasta", "commit": c[1], "expected_revision": rev, "idempotency_key": "mcp-restore"})).await;
    assert!(!err, "{r}");
    assert_eq!((r["unchanged"].as_bool(), r["operation_id"].as_str()), (Some(false), Some("mcp-restore")));
    assert!(fx.last_trailers().contains("Recipe-Server-Caller: bearer"));
    assert!(fx.last_trailers().contains("Recipe-Server-Op-Type: restore"));
    let (err, e) = mcp(&app, "recipes_restore", json!({"id": "pasta", "commit": c[0], "expected_revision": rev})).await;
    assert!(err && e["error"]["code"] == "conflict", "{e}");
}
