//! Removing several recipes at once (`POST /api/remove`, `recipes_delete_many`) and exporting a
//! selection (`POST /api/backup/export`, `recipes_export` with `recipes`): the multi-file
//! contract (preview, one commit with the trailers, 409 when the set moved, replay), the
//! pictures that go and the ones that stay, the warnings, unknown references, the access
//! rules, and an exported selection going back in through Import.
//!
//! Throwaway bare repositories and `TEST_DATABASE_URL` (skips when unset).

mod common;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::*;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use simmer::access::{Group, Level};
use simmer::error::AppError;
use simmer::models::*;
use simmer::service::{AppService, BackupImportRequest};
use tower::ServiceExt;

macro_rules! fixture_with {
    ($files:expr, $tweak:expr) => {{
        let guard = DB_LOCK.lock().await;
        match Fx::with($files, $tweak).await {
            Some(f) => (f, guard),
            None => {
                eprintln!("TEST_DATABASE_URL not set; skipping");
                return;
            }
        }
    }};
}

const ID_A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const ID_B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

fn fixture_bytes(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/images/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// The repository path of a fixture picture, and of a thumbnail of it.
fn pic(name: &str, ext: &str) -> (String, String) {
    let hash = hex::encode(Sha256::digest(fixture_bytes(name)));
    (format!("images/{}/{hash}.{ext}", &hash[..2]), format!("images/{}/{hash}.thumb.jpg", &hash[..2]))
}

/// a and c share picture one; b alone uses picture two (with a thumbnail); d uses b as an
/// ingredient; e is a variation of a; f is unrelated.
fn seed() -> Vec<(String, Vec<u8>)> {
    let (one, one_thumb) = pic("a.jpg", "jpg");
    let (two, two_thumb) = pic("b.png", "png");
    vec![
        ("a.cook".into(), format!("---\nid: {ID_A}\ntitle: Apple Pie\nimage: {one}\ntags: [sample]\n---\n\nBake @apples{{3}}.\n").into_bytes()),
        ("b.cook".into(), format!("---\nid: {ID_B}\ntitle: Brown Butter\nimage: {two}\ntags: [sample]\n---\n\nMelt @butter{{100%g}}.\n").into_bytes()),
        ("c.cook".into(), format!("---\ntitle: Cake\nimage: {one}\n---\n\nMix @flour{{200%g}}.\n").into_bytes()),
        ("d.cook".into(), b"---\ntitle: Dumplings\n---\n\nServe with @./b{1%batch}.\n".to_vec()),
        ("e.cook".into(), format!("---\ntitle: Easy Apple Pie\nadapted_from: {ID_A}\n---\n\nBake @apples{{2}}.\n").into_bytes()),
        ("f.cook".into(), b"---\ntitle: Fudge\n---\n\nStir @sugar{200%g}.\n".to_vec()),
        (one, fixture_bytes("a.jpg")),
        (one_thumb, fixture_bytes("a-thumb.jpg")),
        (two, fixture_bytes("b.png")),
        (two_thumb, fixture_bytes("a-thumb.jpg")),
    ]
}

fn borrowed(v: &[(String, Vec<u8>)]) -> Vec<(&str, &[u8])> {
    v.iter().map(|(p, b)| (p.as_str(), b.as_slice())).collect()
}

fn req(refs: &[&str]) -> RecipesRemove {
    RecipesRemove { recipes: refs.iter().map(|r| r.to_string()).collect() }
}

fn detail(p: &BulkPreview) -> Value {
    p.detail.clone().expect("a remove preview has detail")
}

#[tokio::test]
async fn preview_then_execute_removes_the_recipes_and_their_unused_pictures_in_one_commit() {
    let seed = seed();
    let (fx, _guard) = fixture_with!(&borrowed(&seed), |_| {});
    let (one, one_thumb) = pic("a.jpg", "jpg");
    let (two, two_thumb) = pic("b.png", "png");
    let head = fx.remote_head();

    // the ids, a slug and a path all name recipes; an unknown one is an error item
    let p = as_preview(fx.svc.remove_recipes_opts(req(&[ID_A, "b.cook", "nope"]), preview()).await.unwrap());
    assert_eq!((p.op_type.as_str(), p.commit.as_str()), ("recipes_remove", head.as_str()));
    let mut paths: Vec<&str> = p.targets.iter().map(|t| t.path.as_str()).collect();
    paths.sort();
    let mut want = vec!["a.cook", "b.cook", two.as_str(), two_thumb.as_str()];
    want.sort();
    assert_eq!(paths, want, "picture one stays: the cake still uses it");
    assert!(p.targets.iter().all(|t| t.action == "remove"));
    assert_eq!(p.changed_recipes, 2);
    assert_eq!(p.targets.iter().find(|t| t.path == "a.cook").unwrap().revision.as_deref(), Some(fx.remote_blob("a.cook").as_str()));
    let d = detail(&p);
    let items = d["recipes"].as_array().unwrap();
    // in the request's canonical order (sorted)
    let by_ref = |r: &str| items.iter().find(|i| i["reference"] == r).unwrap_or_else(|| panic!("no item {r}: {d}")).clone();
    assert_eq!((by_ref(ID_A)["status"].as_str(), by_ref(ID_A)["path"].as_str(), by_ref(ID_A)["title"].as_str()), (Some("remove"), Some("a.cook"), Some("Apple Pie")));
    assert_eq!(by_ref("b.cook")["title"], "Brown Butter");
    assert_eq!(by_ref("nope")["status"], "error");
    assert!(by_ref("nope")["error"].as_str().unwrap().contains("not found"), "{d}");
    let mut pictures: Vec<&str> = d["pictures"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    pictures.sort();
    let mut want_pics = vec![two.as_str(), two_thumb.as_str()];
    want_pics.sort();
    assert_eq!(pictures, want_pics);
    let warnings = d["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 2, "{d}");
    let w = |kind: &str| warnings.iter().find(|w| w["kind"] == kind).unwrap_or_else(|| panic!("no {kind} warning: {d}")).clone();
    assert_eq!((w("reference")["path"].as_str(), w("reference")["title"].as_str(), w("reference")["target_path"].as_str(), w("reference")["target_title"].as_str()), (Some("d.cook"), Some("Dumplings"), Some("b.cook"), Some("Brown Butter")));
    assert_eq!((w("variation")["path"].as_str(), w("variation")["target_path"].as_str()), (Some("e.cook"), Some("a.cook")));
    assert_eq!(fx.remote_head(), head, "a preview changes nothing");

    let n = fx.commit_count();
    let rep = as_done(fx.svc.remove_recipes_opts(req(&[ID_A, "b.cook", "nope"]), with_token_key(&p.preview_token, "k-remove")).await.unwrap());
    assert!(rep.changed && !rep.replayed);
    assert_eq!(rep.outcome, Some(Outcome::SavedIndexed));
    assert_eq!(rep.removed, 2);
    assert_eq!(rep.detail.warnings.len(), 2, "the report repeats the warnings");
    assert_eq!(fx.commit_count(), n + 1, "one commit");
    let mut files = fx.last_commit_files();
    files.sort();
    assert_eq!(files, want);
    for gone in ["a.cook", "b.cook", two.as_str(), two_thumb.as_str()] {
        assert!(fx.remote_file(gone).is_none(), "{gone} is still there");
    }
    for kept in ["c.cook", "d.cook", "e.cook", "f.cook", one.as_str(), one_thumb.as_str()] {
        assert!(common::git_ok(&fx.bare, &["cat-file", "-e", &format!("main:{kept}")]).is_some(), "{kept} was removed");
    }
    let msg = fx.last_message();
    for t in ["Remove recipes\n\n- a.cook (remove Apple Pie)", "Recipe-Server-Op-Id: k-remove", "Recipe-Server-Caller: bearer", "Recipe-Server-Op-Type: recipes_remove", "Recipe-Server-Request-Hash: "] {
        assert!(msg.contains(t), "{t} missing in {msg}");
    }
    assert!(matches!(fx.svc.get_recipe("a").await.unwrap_err(), AppError::NotFound(_)));
    assert!(matches!(fx.svc.get_recipe(ID_B).await.unwrap_err(), AppError::NotFound(_)));
    assert!(fx.svc.get_recipe("c").await.is_ok());
    assert!(fx.dirty().is_empty());

    // replay with the same key, also once the operations cache is empty: no second commit
    let again = as_done(fx.svc.remove_recipes_opts(req(&["nope", "b.cook", ID_A]), with_token_key(&p.preview_token, "k-remove")).await.unwrap());
    assert!(again.replayed && again.changed);
    assert_eq!((again.commit.as_ref(), again.removed), (rep.commit.as_ref(), 2));
    assert_eq!(again.detail, rep.detail, "the report is rebuilt from Git");
    fx.truncate_operations().await;
    let third = as_done(fx.svc.remove_recipes_opts(req(&[ID_A, "b.cook", "nope"]), with_token_key(&p.preview_token, "k-remove")).await.unwrap());
    assert!(third.replayed);
    assert_eq!(third.detail, rep.detail);
    assert_eq!(fx.commit_count(), n + 1);
    let st = fx.svc.operation_status("k-remove").await.unwrap();
    assert_eq!((st.status.as_str(), st.op_type.as_deref()), ("saved", Some("recipes_remove")));
    // the same key for another request
    let e = fx.svc.remove_recipes_opts(req(&["f"]), BulkOptions { idempotency_key: Some("k-remove".into()), latest: true, ..Default::default() }).await.unwrap_err();
    assert!(matches!(e, AppError::IdempotencyMismatch { .. }), "{e}");
}

#[tokio::test]
async fn a_change_after_the_preview_is_a_409_and_nothing_is_removed() {
    let seed = seed();
    let (fx, _guard) = fixture_with!(&borrowed(&seed), |_| {});
    let (two, _) = pic("b.png", "png");

    // a removed recipe was edited
    let p = as_preview(fx.svc.remove_recipes_opts(req(&["a", "f"]), preview()).await.unwrap());
    let old = fx.remote_blob("f.cook");
    let head = fx.external_commit(&[("f.cook", Some("---\ntitle: Fudge\n---\n\nStir @sugar{250%g}.\n"))], "edit f");
    let e = fx.svc.remove_recipes_opts(req(&["a", "f"]), with_token(&p.preview_token)).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::CONFLICT);
    let j = error_json(&e);
    assert_eq!((j["code"].as_str(), j["reason"].as_str()), (Some("conflict"), Some("target_set_changed")));
    assert_eq!(conflict_paths(&e, "changed"), ["f.cook"]);
    assert_eq!(j["changed"][0]["expected_revision"], old.as_str());
    assert_eq!(fx.remote_head(), head, "nothing applied");
    assert!(fx.remote_file("a.cook").is_some());

    // a picture that would go is used by a recipe added since: it leaves the set
    let p = as_preview(fx.svc.remove_recipes_opts(req(&["b"]), preview()).await.unwrap());
    assert!(p.targets.iter().any(|t| t.path == two));
    let head = fx.external_commit(&[("g.cook", Some(&format!("---\ntitle: Ginger\nimage: {two}\n---\n\nGrate @ginger.\n")))], "g uses picture two");
    let e = fx.svc.remove_recipes_opts(req(&["b"]), with_token(&p.preview_token)).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::CONFLICT);
    assert!(conflict_paths(&e, "disappeared").contains(&two), "{:?}", error_json(&e));
    assert_eq!(fx.remote_head(), head);
    // preview again: the picture stays now, and the removal goes through
    let p = as_preview(fx.svc.remove_recipes_opts(req(&["b"]), preview()).await.unwrap());
    assert_eq!(p.targets.iter().map(|t| t.path.as_str()).collect::<Vec<_>>(), ["b.cook"]);
    let rep = as_done(fx.svc.remove_recipes_opts(req(&["b"]), with_token(&p.preview_token)).await.unwrap());
    assert_eq!((rep.removed, rep.detail.pictures.len()), (1, 0));
    assert!(common::git_ok(&fx.bare, &["cat-file", "-e", &format!("main:{two}")]).is_some(), "the picture ginger uses stays");
    assert!(fx.dirty().is_empty());
}

#[tokio::test]
async fn requests_without_a_preview_or_without_recipes_are_refused() {
    let seed = seed();
    let (fx, _guard) = fixture_with!(&borrowed(&seed), |_| {});
    let head = fx.remote_head();
    let e = fx.svc.remove_recipes_opts(req(&["a"]), BulkOptions::default()).await.unwrap_err();
    assert_eq!((e.status(), e.code()), (StatusCode::PRECONDITION_REQUIRED, "revision_required"));
    let e = fx.svc.remove_recipes_opts(req(&[" ", ""]), preview()).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::BAD_REQUEST);
    // a token for other recipes
    let p = as_preview(fx.svc.remove_recipes_opts(req(&["a"]), preview()).await.unwrap());
    let e = fx.svc.remove_recipes_opts(req(&["f"]), with_token(&p.preview_token)).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::BAD_REQUEST);
    assert_eq!(fx.remote_head(), head);
    // the same recipes in another order and repeated are the same request
    let p = as_preview(fx.svc.remove_recipes_opts(req(&["f", "c"]), preview()).await.unwrap());
    let rep = as_done(fx.svc.remove_recipes_opts(req(&["c", "f", "c"]), with_token(&p.preview_token)).await.unwrap());
    assert_eq!(rep.removed, 2);
    // only unknown references: nothing to remove, no commit
    let n = fx.commit_count();
    let p = as_preview(fx.svc.remove_recipes_opts(req(&["zzz"]), preview()).await.unwrap());
    assert!(p.targets.is_empty());
    let rep = as_done(fx.svc.remove_recipes_opts(req(&["zzz"]), with_token(&p.preview_token)).await.unwrap());
    assert!(!rep.changed && rep.commit.is_none());
    assert_eq!(rep.detail.recipes[0].status, "error");
    assert_eq!(fx.commit_count(), n);
}

// ----- HTTP, MCP and the access rules -----------------------------------------------------------

struct Web {
    app: axum::Router,
    login: session::Login,
}

fn web(svc: &AppService, uid: &str, admin: bool) -> Web {
    let (svc, login) = session::offline(svc, uid, admin);
    Web { app: simmer::routes::app(svc), login }
}

impl Web {
    async fn send(&self, method: &str, uri: &str, headers: &[(&str, &str)], body: Value) -> (StatusCode, Vec<u8>, Option<String>) {
        let mut b = Request::builder().method(method).uri(uri).header("content-type", "application/json");
        for (k, v) in self.login.headers() {
            b = b.header(k, v);
        }
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        let resp = self.app.clone().oneshot(b.body(if body.is_null() { Body::empty() } else { Body::from(body.to_string()) }).unwrap()).await.unwrap();
        let status = resp.status();
        let ct = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).map(str::to_string);
        (status, resp.into_body().collect().await.unwrap().to_bytes().to_vec(), ct)
    }

    async fn json(&self, method: &str, uri: &str, headers: &[(&str, &str)], body: Value) -> (StatusCode, Value) {
        let (s, b, _) = self.send(method, uri, headers, body).await;
        (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
    }
}

#[tokio::test]
async fn the_route_follows_remove_and_the_tool_works_like_it() {
    let seed = seed();
    let (fx, _guard) = fixture_with!(&borrowed(&seed), |c: &mut simmer::config::Config| {
        c.access = c.access.clone().with(Group::Remove, Level::Admin);
    });
    let user = web(&fx.svc, "tester", false);
    let admin = web(&fx.svc, "boss", true);
    let head = fx.remote_head();
    let (s, e) = user.json("POST", "/api/remove", &[], json!({ "recipes": ["f"], "preview": true })).await;
    assert_eq!((s, e["error"]["group"].as_str()), (StatusCode::FORBIDDEN, Some("remove")), "{e}");
    let (s, me) = user.json("GET", "/api/me", &[], Value::Null).await;
    assert_eq!((s, me["can"]["remove"].as_bool()), (StatusCode::OK, Some(false)));

    let (s, p) = admin.json("POST", "/api/remove", &[], json!({ "recipes": ["f", "missing"], "preview": true })).await;
    assert_eq!(s, StatusCode::OK, "{p}");
    assert_eq!((p["preview"].as_bool(), p["changed_recipes"].as_u64()), (Some(true), Some(1)));
    assert_eq!(p["detail"]["recipes"].as_array().unwrap().iter().filter(|i| i["status"] == "error").count(), 1, "{p}");
    let (s, e) = admin.json("POST", "/api/remove", &[], json!({ "recipes": ["f", "missing"] })).await;
    assert_eq!((s, e["error"]["code"].as_str()), (StatusCode::PRECONDITION_REQUIRED, Some("revision_required")), "{e}");
    assert_eq!(fx.remote_head(), head);
    let (s, r) = admin.json("POST", "/api/remove", &[("idempotency-key", "web-remove")], json!({ "recipes": ["f", "missing"], "preview_token": p["preview_token"] })).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!((r["removed"].as_u64(), r["changed"].as_bool(), r["operation_id"].as_str()), (Some(1), Some(true), Some("web-remove")));
    assert!(fx.last_trailers().contains("user:boss"), "{}", fx.last_trailers());
    assert!(fx.remote_file("f.cook").is_none());

    // the MCP tool: preview, then the token
    let app = common::app(&fx.svc);
    let (err, p) = mcp(&app, "recipes_delete_many", json!({ "recipes": ["c"], "preview": true })).await;
    assert!(!err, "{p}");
    assert_eq!(p["targets"][0]["path"], "c.cook");
    assert_eq!(p["detail"]["recipes"][0]["title"], "Cake");
    let (err, r) = mcp(&app, "recipes_delete_many", json!({ "recipes": ["c"], "preview_token": p["preview_token"] })).await;
    assert!(!err, "{r}");
    assert_eq!(r["removed"], 1);
    assert!(fx.remote_file("c.cook").is_none());
}

// ----- exporting a selection --------------------------------------------------------------------

fn zip_names(bytes: &[u8]) -> Vec<String> {
    let z = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut v: Vec<String> = z.file_names().map(|n| n.unwrap().to_string()).collect();
    v.sort();
    v
}

#[tokio::test]
async fn an_exported_selection_goes_back_in_through_import() {
    let mut seed = seed();
    seed.push(("recipe-taxonomy.json".into(), b"{\"version\": 1, \"tags\": [\"sample\"], \"categories\": []}\n".to_vec()));
    let (a, _guard) = fixture_with!(&borrowed(&seed), |_| {});
    let (one, one_thumb) = pic("a.jpg", "jpg");
    let (two, two_thumb) = pic("b.png", "png");

    let archive = a.tmp.path().join("selection.zip");
    let file = std::fs::File::create(&archive).unwrap();
    let (manifest, _) = a.svc.export_selection(file, &[ID_A.to_string(), "b".to_string(), "a.cook".to_string()]).await.unwrap();
    assert_eq!((manifest.counts.recipes, manifest.counts.pictures, manifest.counts.definitions, manifest.accounts), (2, 4, 0, false));
    let bytes = std::fs::read(&archive).unwrap();
    let mut want = vec![
        "simmer-backup.json".to_string(),
        "recipes/a.cook".into(),
        "recipes/b.cook".into(),
        format!("recipes/{one}"),
        format!("recipes/{one_thumb}"),
        format!("recipes/{two}"),
        format!("recipes/{two_thumb}"),
    ];
    want.sort();
    assert_eq!(zip_names(&bytes), want, "only the chosen recipes and their pictures; no definitions, no accounts");
    // an unknown reference refuses the export
    let e = a.svc.export_selection(std::io::Cursor::new(Vec::new()), &["a".to_string(), "nope".to_string()]).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::NOT_FOUND, "{e}");

    // over HTTP: a POST with the list, answered with the archive
    let user = web(&a.svc, "tester", false);
    let (s, body, ct) = user.send("POST", "/api/backup/export", &[], json!({ "recipes": [ID_A, "b"] })).await;
    assert_eq!((s, ct.as_deref()), (StatusCode::OK, Some("application/zip")));
    assert_eq!(zip_names(&body), want);
    let (s, e) = user.json("POST", "/api/backup/export", &[], json!({ "recipes": ["nope"] })).await;
    assert_eq!(s, StatusCode::NOT_FOUND, "{e}");
    // the MCP tool takes the same list
    let app = common::app(&a.svc);
    let (err, r) = mcp(&app, "recipes_export", json!({ "recipes": ["b", ID_A] })).await;
    assert!(!err, "{r}");
    assert_eq!((r["count"].as_u64(), r["files"][0]["path"].as_str()), (Some(2), Some("a.cook")));

    // into an empty collection
    let Some(b) = Fx::new(&[]).await else { return };
    let r = b.svc.import_file(&archive, BackupImportRequest::default(), false).await.unwrap();
    assert_eq!((r.summary.added, r.summary.failed), (2, 0), "{:?}", r.items);
    assert_eq!((r.pictures.added, r.pictures.missing), (4, 0));
    for path in ["a.cook", "b.cook", one.as_str(), one_thumb.as_str(), two.as_str(), two_thumb.as_str()] {
        assert_eq!(a.remote_blob(path), b.remote_blob(path), "{path} is identical");
    }
    assert!(b.remote_file("c.cook").is_none() && b.remote_file("recipe-taxonomy.json").is_none());
    assert_eq!(b.svc.get_recipe(ID_A).await.unwrap().summary.title, "Apple Pie");
    // and a second import finds both already there
    let again = b.svc.import_file(&archive, BackupImportRequest::default(), false).await.unwrap();
    assert_eq!((again.summary.added, again.summary.skipped, again.changed), (0, 2, false), "{:?}", again.items);
}
