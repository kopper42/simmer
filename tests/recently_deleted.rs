//! Recently deleted recipes (docs/MCP.md, "Recently deleted recipes"): the list derived from
//! Git's log of deletions (renames left out, several deletions in one commit, other files
//! ignored, the still-deleted filter, paging, the kept scan following the indexed commit),
//! the preview, the undelete write (a new commit with trailers, ids, taken paths, pictures,
//! idempotency), the access group and the MCP tools.
//!
//! Uses throwaway bare repositories and `TEST_DATABASE_URL` (skips when unset).

use axum::http::StatusCode;
use serde_json::{json, Value};
use simmer::access::{Group, Rule};
use simmer::models::{DeletedQuery, UndeleteRequest, WriteOptions};

mod common;
use common::*;

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/images/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn pic(name: &str) -> String {
    use sha2::{Digest, Sha256};
    let h = hex::encode(Sha256::digest(fixture(name)));
    let ext = name.rsplit('.').next().unwrap();
    format!("images/{}/{h}.{ext}", &h[..2])
}

fn thumb_for(full: &str, ext: &str) -> String {
    let (stem, _) = full.rsplit_once('.').unwrap();
    format!("{stem}.thumb.{ext}")
}

/// Long enough that git sees a moved copy as a rename.
fn long(title: &str, extra: &str) -> String {
    format!(
        "---\ntitle: {title}\ntags: [dinner, quick]\n---\n\nBring @water{{2%l}} to the boil.\n\nSalt it with @salt{{1%tbsp}}.\n\nBoil @pasta{{200%g}} for ~{{9%minutes}}.\n\nDrain and toss with @butter{{20%g}}.\n\nGrate @parmesan{{30%g}} over it.\n\nServe at once.{extra}\n"
    )
}

fn with_id(id: &uuid::Uuid, title: &str, body: &str) -> String {
    format!("---\nid: {id}\ntitle: {title}\n---\n\n{body}\n")
}

impl Fx {
    async fn sync(&self) {
        self.svc.sync_inner(false, "test").await.unwrap();
    }

    async fn deleted(&self) -> Vec<(String, String)> {
        let l = self.svc.deleted_recipes(DeletedQuery { limit: Some(200), before: None }).await.unwrap();
        l.recipes.into_iter().map(|e| (e.path, e.title)).collect()
    }

    async fn deleted_paths(&self) -> Vec<String> {
        self.deleted().await.into_iter().map(|(p, _)| p).collect()
    }
}

fn undelete(commit: &str, path: &str) -> UndeleteRequest {
    UndeleteRequest { commit: commit.into(), path: path.into(), ..Default::default() }
}

fn none() -> WriteOptions {
    WriteOptions::default()
}

// ----- the list --------------------------------------------------------------------------------

#[tokio::test]
async fn the_list_reads_deletions_from_git_and_leaves_renames_and_other_files_out() {
    let (_g, fx) = fixture!(&[
        ("a.cook", "---\ntitle: Apple pie\ntags: [dessert]\n---\n\nBake @apples{3}.\n"),
        ("b.cook", long("Pasta", "").as_str()),
        ("c.cook", "Stir @flour{100%g}.\n"),
        ("sub/d.cook", ">> title: Dumplings\n\nFold.\n"),
        ("notes.txt", "a note\n"),
    ]);
    // a web delete, with trailers
    let app = app(&fx.svc);
    let rev = fx.svc.get_recipe("a").await.unwrap().summary.blob_sha;
    let (st, v) = http(&app, "DELETE", &format!("/api/recipes/a?expected_revision={rev}"), &[], Value::Null).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let web = fx.remote_head();
    // a rename by hand (the moved file is not a deletion), and a text file deleted
    fx.external(
        |d| {
            std::fs::rename(d.join("b.cook"), d.join("pasta.cook")).unwrap();
            std::fs::remove_file(d.join("notes.txt")).unwrap();
        },
        "move pasta, drop notes",
    );
    // two recipes deleted by hand in one commit
    let both = fx.external_commit(&[("c.cook", None), ("sub/d.cook", None)], "clean up");
    fx.sync().await;

    let l = fx.svc.deleted_recipes(DeletedQuery::default()).await.unwrap();
    assert!(!l.has_more && l.next_before.is_none());
    let got: Vec<(&str, &str, &str)> = l.recipes.iter().map(|e| (e.commit.as_str(), e.path.as_str(), e.title.as_str())).collect();
    // one commit can delete several files: each is its own entry, in git's order
    assert_eq!(got, vec![(both.as_str(), "c.cook", "C"), (both.as_str(), "sub/d.cook", "Dumplings"), (web.as_str(), "a.cook", "Apple pie")]);
    let a = &l.recipes[2];
    assert_eq!((a.deleted_by.as_deref(), a.op_type.as_deref(), a.subject.as_str()), (Some("tester"), Some("delete"), "Delete recipe: Apple pie"));
    assert_eq!(a.tags, vec!["dessert".to_string()]);
    assert_eq!(a.cursor, format!("{web}:a.cook"));
    assert!(a.id.is_none(), "the seed file had no id line");
    let c = &l.recipes[0];
    assert_eq!((c.deleted_by.as_deref(), c.op_type.as_deref(), c.subject.as_str()), (None, None, "clean up"));
}

#[tokio::test]
async fn the_still_deleted_filter() {
    let kept = uuid::Uuid::new_v4();
    let moved = uuid::Uuid::new_v4();
    let twice = uuid::Uuid::new_v4();
    let named = uuid::Uuid::new_v4();
    let (_g, fx) = fixture!(&[
        ("named.cook", with_id(&named, "Named", "Whisk.").as_str()),
        ("gone.cook", with_id(&kept, "Gone", "Stir.").as_str()),
        ("again.cook", "---\ntitle: Again\n---\n\nStir.\n"),
        ("moved.cook", with_id(&moved, "Moved", "Stir the pot slowly.").as_str()),
        ("twice.cook", with_id(&twice, "Twice", "Stir twice.").as_str()),
    ]);
    fx.external_commit(&[("gone.cook", None), ("again.cook", None)], "delete two");
    // a recipe with an id is deleted and another recipe takes its file name: still deleted
    fx.external_commit(&[("named.cook", None)], "delete named");
    fx.external_commit(&[("named.cook", Some(&with_id(&uuid::Uuid::new_v4(), "Another", "Fry it.")))], "another recipe under that name");
    // the path of a file without an id is used again
    fx.external_commit(&[("again.cook", Some("---\ntitle: Again, new\n---\n\nSomething else entirely.\n"))], "a new recipe at the old path");
    // moved by hand so that git sees delete plus add (the text changed a lot), keeping the id
    fx.external_commit(&[("moved.cook", None), ("elsewhere/new-name.cook", Some(&with_id(&moved, "Moved", "Completely rewritten: roast it instead.\n\nAnd serve.")))], "rewrite and move");
    // the same recipe deleted, put back, deleted again
    fx.external_commit(&[("twice.cook", None)], "first delete");
    fx.external_commit(&[("twice.cook", Some(&with_id(&twice, "Twice", "Stir twice.")))], "put back");
    let last = fx.external_commit(&[("twice.cook", None)], "second delete");
    fx.sync().await;

    let l = fx.svc.deleted_recipes(DeletedQuery::default()).await.unwrap();
    let got: Vec<(&str, &str)> = l.recipes.iter().map(|e| (e.path.as_str(), e.commit.as_str())).collect();
    assert_eq!(got.len(), 3, "{got:?}");
    assert_eq!(got[0], ("twice.cook", last.as_str()), "only the newest deletion of a recipe");
    assert_eq!(got[1].0, "named.cook", "its file name was taken by another recipe, its id was not");
    assert_eq!(l.recipes[1].id, Some(named));
    assert_eq!(got[2].0, "gone.cook");
    assert_eq!(l.recipes[2].id, Some(kept));
}

#[tokio::test]
async fn paging_is_exact_inside_a_commit_that_deleted_many_files() {
    let files: Vec<(String, String)> = (0..5).map(|i| (format!("r{i}.cook"), format!("---\ntitle: R{i}\n---\n\nStir {i}.\n"))).collect();
    let seed: Vec<(&str, &str)> = files.iter().map(|(p, c)| (p.as_str(), c.as_str())).chain([("solo.cook", "Stir solo.\n")]).collect();
    let (_g, fx) = fixture!(&seed);
    let solo = fx.external_commit(&[("solo.cook", None)], "delete solo");
    let dels: Vec<(&str, Option<&str>)> = files.iter().map(|(p, _)| (p.as_str(), None)).collect();
    let bulk = fx.external_commit(&dels, "delete five");
    fx.sync().await;

    let all = fx.deleted_paths().await;
    assert_eq!(all, vec!["r0.cook", "r1.cook", "r2.cook", "r3.cook", "r4.cook", "solo.cook"]);
    let mut seen = vec![];
    let mut before: Option<String> = None;
    let mut pages = 0;
    loop {
        let p = fx.svc.deleted_recipes(DeletedQuery { limit: Some(2), before: before.clone() }).await.unwrap();
        pages += 1;
        seen.extend(p.recipes.iter().map(|e| e.path.clone()));
        assert_eq!(p.has_more, p.next_before.is_some());
        if !p.has_more {
            break;
        }
        assert_eq!(p.next_before.as_deref(), p.recipes.last().map(|e| e.cursor.as_str()));
        before = p.next_before;
    }
    assert_eq!((seen, pages), (all.clone(), 3), "no entry lost or repeated across a commit boundary");

    // a bare commit continues after all of its deletions
    let p = fx.svc.deleted_recipes(DeletedQuery { limit: Some(5), before: Some(bulk.clone()) }).await.unwrap();
    assert_eq!(p.recipes.iter().map(|e| e.commit.as_str()).collect::<Vec<_>>(), vec![solo.as_str()]);
    // a cursor that names nothing in the list, or is not a cursor
    let e = fx.svc.deleted_recipes(DeletedQuery { limit: None, before: Some(format!("{bulk}:nope.cook")) }).await.unwrap_err();
    assert_eq!(e.code(), "not_found");
    for bad in ["HEAD", "abc:r1.cook", "--all"] {
        let e = fx.svc.deleted_recipes(DeletedQuery { limit: None, before: Some(bad.into()) }).await.unwrap_err();
        assert_eq!(e.code(), "bad_request", "{bad}");
    }
    let capped = fx.svc.deleted_recipes(DeletedQuery { limit: Some(100_000), before: None }).await.unwrap();
    assert_eq!(capped.recipes.len(), 6, "the limit is capped, not refused");
}

#[tokio::test]
async fn the_list_is_kept_for_the_indexed_commit_and_follows_it() {
    let (_g, fx) = fixture!(&[("a.cook", "Stir a.\n"), ("b.cook", "Stir b.\n")]);
    fx.external_commit(&[("a.cook", None)], "delete a");
    fx.sync().await;
    assert_eq!(fx.deleted_paths().await, vec!["a.cook"]);
    let before = simmer::git::spawn_counter::count(&fx.cfg.repo_dir);
    assert_eq!(fx.deleted_paths().await, vec!["a.cook"]);
    assert_eq!(simmer::git::spawn_counter::count(&fx.cfg.repo_dir), before, "an unchanged repository costs no git run");

    // a commit the index has not seen yet changes nothing
    fx.external_commit(&[("b.cook", None)], "delete b");
    assert_eq!(fx.deleted_paths().await, vec!["a.cook"]);
    // once indexed, the list follows
    fx.sync().await;
    assert_eq!(fx.deleted_paths().await, vec!["b.cook", "a.cook"]);
    // a write through the service moves the indexed commit too
    let r = fx.svc.undelete_recipe_opts(undelete(&fx.remote_head(), "b.cook"), none()).await.unwrap();
    assert!(r.result.indexed);
    assert_eq!(fx.deleted_paths().await, vec!["a.cook"]);
}

// ----- preview ---------------------------------------------------------------------------------

#[tokio::test]
async fn the_preview_shows_the_recipe_before_the_deletion() {
    let jpg = pic("a.jpg");
    let text = format!("---\ntitle: Toast\ndescription: Crisp.\nimage: {jpg}\n---\n\nToast the @bread{{2%slices}}.\n\nServe.\n");
    let files: Vec<(&str, Vec<u8>)> = vec![("toast.cook", text.clone().into_bytes()), (jpg.as_str(), fixture("a.jpg"))];
    let _g = DB_LOCK.lock().await;
    let Some(fx) = Fx::with(&files, |_| {}).await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let rev = fx.svc.get_recipe("toast").await.unwrap().summary.blob_sha;
    fx.svc.delete_recipe_opts("toast", rev_opts(&rev)).await.unwrap();
    let del = fx.remote_head();
    assert!(fx.remote_file(&jpg).is_none(), "the picture went with the recipe");

    let p = fx.svc.deleted_recipe_preview(&del[..10], "toast.cook").await.unwrap();
    assert_eq!(p.detail.cook_source, text);
    assert_eq!(p.detail.summary.title, "Toast");
    assert_eq!(p.detail.summary.description.as_deref(), Some("Crisp."));
    assert_eq!(p.detail.ingredients[0].ingredient.name, "bread");
    assert_eq!(p.detail.steps.len(), 2);
    assert_eq!(p.detail.summary.id_status, "deleted");
    assert_eq!(p.deleted.commit, del);
    let img = p.detail.summary.image.clone().unwrap();
    assert_eq!((img.path.as_str(), img.available), (jpg.as_str(), Some(false)));
    let j = serde_json::to_value(&p).unwrap();
    assert_eq!((j["image"]["available"].as_bool(), j["deleted"]["path"].as_str()), (Some(false), Some("toast.cook")));

    // not a deletion of that path: 404
    for (c, path) in [(del.as_str(), "other.cook"), ("HEAD", "toast.cook"), ("zzzz", "toast.cook"), (del.as_str(), "../toast.cook")] {
        let e = fx.svc.deleted_recipe_preview(c, path).await.unwrap_err();
        assert_eq!(e.code(), "not_found", "{c} {path}");
    }
    let seed = git(&fx.bare, &["rev-list", "--max-parents=0", "main"]).trim().to_string();
    assert_eq!(fx.svc.deleted_recipe_preview(&seed, "toast.cook").await.unwrap_err().code(), "not_found", "the seed added it");
}

fn rev_opts(r: &str) -> WriteOptions {
    WriteOptions { idempotency_key: None, expected_revision: Some(r.into()) }
}

// ----- undelete --------------------------------------------------------------------------------

#[tokio::test]
async fn undelete_writes_a_new_commit_and_is_idempotent() {
    let id = uuid::Uuid::new_v4();
    let text = with_id(&id, "Soup", "Cook the @leeks{2}.");
    let (_g, fx) = fixture!(&[("soup.cook", text.as_str())]);
    let rev = fx.svc.get_recipe("soup").await.unwrap().summary.blob_sha;
    fx.svc.delete_recipe_opts("soup", rev_opts(&rev)).await.unwrap();
    let del = fx.remote_head();
    let count = fx.commit_count();
    let app = admin_app(&fx.svc);

    let (st, r) = http(&app, "POST", "/api/admin/deleted/restore", &[("idempotency-key", "undel-1")], json!({"commit": &del[..8], "path": "soup.cook"})).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!((r["path"].as_str(), r["deleted_path"].as_str(), r["restored_from"].as_str()), (Some("soup.cook"), Some("soup.cook"), Some(del.as_str())));
    assert_eq!((r["id_kept"].as_bool(), r["id"].as_str(), r["outcome"].as_str()), (Some(true), Some(id.to_string().as_str()), Some("saved_indexed")));
    assert_eq!(fx.remote_file("soup.cook").as_deref(), Some(text.as_str()), "the text as it was");
    assert_eq!(fx.commit_count(), count + 1);
    assert_eq!(fx.last_message().lines().next(), Some("Restore deleted recipe: Soup"));
    let t = fx.last_trailers();
    assert!(t.contains("Recipe-Server-Op-Type: undelete") && t.contains("Created-by: tester") && t.contains("Recipe-Server-Op-Id: undel-1"), "{t}");
    assert_eq!(fx.svc.get_recipe(&id.to_string()).await.unwrap().summary.path, "soup.cook");
    assert!(fx.deleted_paths().await.is_empty(), "no longer deleted");

    // the same key again: the original result, no second commit
    let (st, again) = http(&app, "POST", "/api/admin/deleted/restore", &[("idempotency-key", "undel-1")], json!({"commit": &del[..8], "path": "soup.cook"})).await;
    assert_eq!((st, again["replayed"].as_bool(), again["commit"].as_str()), (StatusCode::OK, Some(true), r["commit"].as_str()), "{again}");
    assert_eq!(fx.commit_count(), count + 1);
    // the same key for another request
    let (st, e) = http(&app, "POST", "/api/admin/deleted/restore", &[("idempotency-key", "undel-1")], json!({"commit": del, "path": "soup.cook", "new_path": "x.cook"})).await;
    assert_eq!((st, e["error"]["code"].as_str()), (StatusCode::UNPROCESSABLE_ENTITY, Some("idempotency_key_reused")), "{e}");
    assert_eq!(fx.dirty(), "");
}

#[tokio::test]
async fn a_commit_that_did_not_delete_the_path_is_refused() {
    let (_g, fx) = fixture!(&[("a.cook", long("Pasta", "").as_str()), ("b.cook", "Stir b.\n")]);
    let edit = fx.external_commit(&[("b.cook", Some("Stir b well.\n"))], "edit b");
    fx.external(|d| std::fs::rename(d.join("a.cook"), d.join("moved.cook")).unwrap(), "rename a");
    let rename = fx.remote_head();
    fx.sync().await;
    let count = fx.commit_count();
    for (c, p) in [(edit.as_str(), "b.cook"), (rename.as_str(), "a.cook"), ("HEAD", "b.cook"), ("0000000000", "b.cook")] {
        let e = fx.svc.undelete_recipe_opts(undelete(c, p), none()).await.unwrap_err();
        assert_eq!(e.code(), "not_found", "{c} {p}");
    }
    for (c, p) in [(edit.as_str(), ""), (edit.as_str(), "../b.cook"), (edit.as_str(), "b.txt"), ("", "b.cook")] {
        let e = fx.svc.undelete_recipe_opts(undelete(c, p), none()).await.unwrap_err();
        assert_eq!(e.code(), "bad_request", "{c:?} {p:?}");
    }
    assert_eq!(fx.commit_count(), count);
    assert_eq!(fx.dirty(), "");
}

#[tokio::test]
async fn a_taken_path_is_refused_unless_a_new_path_is_sent() {
    let (_g, fx) = fixture!(&[("stew.cook", "---\ntitle: Stew\n---\n\nSimmer @beef{500%g}.\n")]);
    let del = fx.external_commit(&[("stew.cook", None)], "delete stew");
    fx.external_commit(&[("stew.cook", Some("---\ntitle: Other stew\n---\n\nSomething else.\n"))], "another stew");
    fx.sync().await;
    let app = admin_app(&fx.svc);
    let (st, e) = http(&app, "POST", "/api/admin/deleted/restore", &[], json!({"commit": del, "path": "stew.cook"})).await;
    assert_eq!((st, e["error"]["code"].as_str(), e["error"]["reason"].as_str()), (StatusCode::CONFLICT, Some("conflict"), Some("path_taken")), "{e}");
    // a new path that is taken too
    let (st, e) = http(&app, "POST", "/api/admin/deleted/restore", &[], json!({"commit": del, "path": "stew.cook", "new_path": "stew.cook"})).await;
    assert_eq!((st, e["error"]["reason"].as_str()), (StatusCode::CONFLICT, Some("path_taken")), "{e}");
    // an invalid new path
    let (st, e) = http(&app, "POST", "/api/admin/deleted/restore", &[], json!({"commit": del, "path": "stew.cook", "new_path": "../x.cook"})).await;
    assert_eq!((st, e["error"]["code"].as_str()), (StatusCode::BAD_REQUEST, Some("bad_request")), "{e}");

    let (st, r) = http(&app, "POST", "/api/admin/deleted/restore", &[], json!({"commit": del, "path": "stew.cook", "new_path": "/old/stew-2.cook"})).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!((r["path"].as_str(), r["deleted_path"].as_str()), (Some("old/stew-2.cook"), Some("stew.cook")));
    let restored = fx.remote_file("old/stew-2.cook").unwrap();
    assert!(restored.contains("@beef{500%g}"), "{restored}");
    // a file without an id gets one, as a new recipe does
    assert_eq!(r["id_kept"].as_bool(), Some(false));
    assert!(restored.contains(&format!("id: {}", r["id"].as_str().unwrap())), "{restored}");
    assert!(fx.remote_file("stew.cook").unwrap().contains("Other stew"), "the other recipe is untouched");
}

#[tokio::test]
async fn the_old_id_is_kept_unless_a_recipe_carries_it() {
    let id = uuid::Uuid::new_v4();
    let (_g, fx) = fixture!(&[("cake.cook", with_id(&id, "Cake", "Bake.").as_str())]);
    let del = fx.external_commit(&[("cake.cook", None)], "delete cake");
    // a copy with the same id appears elsewhere (so the entry is no longer listed)
    fx.external_commit(&[("copy.cook", Some(&with_id(&id, "Cake copy", "Something else to bake entirely.")))], "copy");
    fx.sync().await;
    assert!(fx.deleted_paths().await.is_empty(), "its id is in use: not listed");
    let r = fx.svc.undelete_recipe_opts(undelete(&del, "cake.cook"), none()).await.unwrap();
    assert_eq!(r.id_kept, Some(false));
    let new_id = r.result.id.unwrap();
    assert_ne!(new_id, id);
    let text = fx.remote_file("cake.cook").unwrap();
    assert!(text.contains(&format!("id: {new_id}")) && !text.contains(&id.to_string()), "{text}");
    assert!(text.contains("Bake."));
}

#[tokio::test]
async fn pictures_are_brought_back_or_refused_or_dropped() {
    let jpg = pic("a.jpg");
    let thumb = thumb_for(&jpg, "jpg");
    let png = pic("b.png");
    let text = format!("---\ntitle: Toast\nimage: {jpg}\n---\n\nToast the bread.\n\nServe.\n");
    // made by hand: a reference to a picture that was never committed
    let soup = format!("---\ntitle: Soup\n---\n\nCook the soup. [- image: {png} -]\n\nServe.\n");
    let files: Vec<(&str, Vec<u8>)> =
        vec![("toast.cook", text.clone().into_bytes()), ("soup.cook", soup.into_bytes()), (jpg.as_str(), fixture("a.jpg")), (thumb.as_str(), fixture("a-thumb.jpg"))];
    let _g = DB_LOCK.lock().await;
    let Some(fx) = Fx::with(&files, |_| {}).await else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let rev = fx.svc.get_recipe("toast").await.unwrap().summary.blob_sha;
    fx.svc.delete_recipe_opts("toast", rev_opts(&rev)).await.unwrap();
    let del = fx.remote_head();
    assert!(fx.remote_file(&jpg).is_none() && fx.remote_file(&thumb).is_none());
    let r = fx.svc.undelete_recipe_opts(undelete(&del, "toast.cook"), none()).await.unwrap();
    let mut want = vec![jpg.clone(), thumb.clone()];
    want.sort();
    assert_eq!(r.restored_pictures, want);
    assert!(r.dropped_pictures.is_empty());
    assert_eq!(fx.last_commit_status(), {
        let mut v = vec![format!("A {jpg}"), format!("A {thumb}"), "A toast.cook".to_string()];
        v.sort();
        v
    });
    let img = fx.svc.get_recipe("toast").await.unwrap().summary.image.unwrap();
    assert_eq!((img.width, img.thumb_url.is_some()), (Some(32), true), "{img:?}");

    let del = fx.external_commit(&[("soup.cook", None)], "delete soup");
    fx.sync().await;
    let count = fx.commit_count();
    let app = admin_app(&fx.svc);
    let (st, e) = http(&app, "POST", "/api/admin/deleted/restore", &[], json!({"commit": del, "path": "soup.cook"})).await;
    assert_eq!((st, e["error"]["code"].as_str()), (StatusCode::UNPROCESSABLE_ENTITY, Some("missing_pictures")), "{e}");
    assert_eq!(e["error"]["pictures"], json!([png]));
    assert_eq!(fx.commit_count(), count, "nothing was written");
    assert_eq!(fx.dirty(), "");
    let (st, r) = http(&app, "POST", "/api/admin/deleted/restore", &[], json!({"commit": del, "path": "soup.cook", "drop_missing_pictures": true})).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r["dropped_pictures"], json!([png]));
    let now = fx.remote_file("soup.cook").unwrap();
    assert!(!now.contains(&png) && now.contains("Cook the soup."), "{now}");
}

// ----- access and MCP ----------------------------------------------------------------------------

#[tokio::test]
async fn only_administrators_reach_the_endpoints() {
    let (_g, fx) = fixture!(&[("a.cook", "Stir a.\n")]);
    let del = fx.external_commit(&[("a.cook", None)], "delete a");
    fx.sync().await;
    let user = app(&fx.svc);
    for (m, uri, body) in [
        ("GET", "/api/admin/deleted".to_string(), Value::Null),
        ("GET", format!("/api/admin/deleted/preview?commit={del}&path=a.cook"), Value::Null),
        ("POST", "/api/admin/deleted/restore".to_string(), json!({"commit": del, "path": "a.cook"})),
    ] {
        let (st, e) = http(&user, m, &uri, &[], body).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{m} {uri}: {e}");
    }
    assert_eq!(fx.remote_file("a.cook"), None);
    let admin = admin_app(&fx.svc);
    let (st, l) = http(&admin, "GET", "/api/admin/deleted?limit=1", &[], Value::Null).await;
    assert_eq!((st, l["recipes"][0]["path"].as_str(), l["has_more"].as_bool()), (StatusCode::OK, Some("a.cook"), Some(false)), "{l}");
    let (st, p) = http(&admin, "GET", &format!("/api/admin/deleted/preview?commit={}&path=a.cook", &del[..12]), &[], Value::Null).await;
    assert_eq!((st, p["cook_source"].as_str()), (StatusCode::OK, Some("Stir a.\n")), "{p}");

    let rows = simmer::routes::table();
    for (m, path, tool) in [("GET", "/api/admin/deleted", "recipes_deleted"), ("GET", "/api/admin/deleted/preview", "recipes_deleted"), ("POST", "/api/admin/deleted/restore", "recipes_undelete")] {
        let e = rows.iter().map(|(e, _)| e).find(|e| e.method == m && e.path == path).unwrap();
        assert_eq!((e.rule, e.tool), (Rule::Group(Group::Admin), tool), "{m} {path}");
    }
    let tools = simmer::mcp::RecipeMcp::tools();
    let ro = |n: &str| tools.iter().find(|(t, _)| t == n).map(|(_, r)| *r);
    assert_eq!((ro("recipes_deleted"), ro("recipes_undelete")), (Some(true), Some(false)), "read-only MCP offers the list only");
}

#[tokio::test]
async fn the_tools_over_mcp() {
    let (_g, fx) = fixture!(&[("a.cook", "---\ntitle: A\n---\n\nStir a.\n"), ("b.cook", "Stir b.\n")]);
    let del = fx.external_commit(&[("a.cook", None), ("b.cook", None)], "delete both");
    fx.sync().await;
    let app = app(&fx.svc);
    let (err, l) = mcp(&app, "recipes_deleted", json!({"limit": 1})).await;
    assert!(!err, "{l}");
    assert_eq!((l["recipes"][0]["path"].as_str(), l["has_more"].as_bool()), (Some("a.cook"), Some(true)));
    let (err, l2) = mcp(&app, "recipes_deleted", json!({"before": l["next_before"]})).await;
    assert!(!err && l2["recipes"][0]["path"] == "b.cook", "{l2}");
    let (err, p) = mcp(&app, "recipes_deleted", json!({"commit": del, "path": "a.cook"})).await;
    assert!(!err && p["title"] == "A" && p["deleted"]["commit"] == del.as_str(), "{p}");
    let (err, e) = mcp(&app, "recipes_deleted", json!({"commit": del})).await;
    assert!(err && e["error"]["code"] == "bad_request", "{e}");

    let (err, r) = mcp(&app, "recipes_undelete", json!({"commit": del, "path": "b.cook", "idempotency_key": "mcp-undel"})).await;
    assert!(!err, "{r}");
    assert_eq!((r["operation_id"].as_str(), r["path"].as_str()), (Some("mcp-undel"), Some("b.cook")));
    assert!(fx.last_trailers().contains("Recipe-Server-Caller: bearer"));
    assert!(fx.last_trailers().contains("Recipe-Server-Op-Type: undelete"));
    let (err, e) = mcp(&app, "recipes_undelete", json!({"commit": del, "path": "b.cook"})).await;
    assert!(err && e["error"]["reason"] == "path_taken", "{e}");
}
