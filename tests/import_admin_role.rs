//! Imports that use the server itself need the administrator role (docs/ACCESS.md,
//! docs/BACKUP.md): a folder on the server (`POST /api/import/dir`, `path` on
//! `POST /api/backup/import/source`), and a git repository read from the server's disk (a path
//! or a `file://` address) or over ssh with the server's own key. The role, not the level of
//! the `admin` group: with `access.admin = "user"` every user passes that group and is still
//! refused. An https or http address stays open to the `add` group.
//!
//! No test reaches the network: the addresses are private (127.0.0.1) and the server does not
//! allow private addresses here, so an address that gets past the role is refused as
//! `url_not_allowed`, which tells it apart from the role's `forbidden`.
//!
//! Needs TEST_DATABASE_URL (skips without it).

mod common;

use std::path::{Path, PathBuf};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{git, session, Fx, DB_LOCK};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::access::{Group, Level};
use simmer::config::Config;
use simmer::service::AppService;
use tower::ServiceExt;

const SOUP: &str = "---\ntitle: Leek soup\nservings: 4\n---\n\nMelt @butter{30%g}. Add @leeks{3}.\n";
const CAKE: &str = "---\ntitle: Cake\n---\n\nBake @flour{200%g}.\n";

macro_rules! fixture {
    ($roots:expr, $tweak:expr) => {{
        let guard = DB_LOCK.lock().await;
        let roots = $roots.to_path_buf();
        let tweak = $tweak;
        match Fx::with(&[("leek-soup.cook", SOUP)], move |c: &mut Config| {
            c.import_roots = vec![roots];
            tweak(c);
        })
        .await
        {
            Some(f) => (f, guard),
            None => {
                eprintln!("TEST_DATABASE_URL not set; skipping");
                return;
            }
        }
    }};
}

/// A folder with one recipe and a bare repository of it, both inside `roots`.
fn sources(roots: &Path) -> (PathBuf, PathBuf) {
    let folder = roots.join("folder");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("cake.cook"), CAKE).unwrap();
    git(&folder, &["init", "-q", "-b", "main"]);
    git(&folder, &["add", "-A"]);
    git(&folder, &["commit", "-q", "-m", "cake"]);
    let bare = roots.join("cake.git");
    git(roots, &["clone", "-q", "--bare", folder.to_str().unwrap(), bare.to_str().unwrap()]);
    (folder, bare)
}

fn admin_for_users(c: &mut Config) {
    c.access = c.access.clone().with(Group::Admin, Level::User);
}

struct Web {
    app: axum::Router,
    headers: Vec<(&'static str, String)>,
}

/// `uid` logged in (`Some(admin)`), or nobody (`None`).
fn web(svc: &AppService, who: Option<(&str, bool)>) -> Web {
    match who {
        Some((uid, admin)) => {
            let (svc, login) = session::offline(svc, uid, admin);
            Web { app: simmer::routes::app(svc), headers: login.headers() }
        }
        None => {
            let (svc, _) = session::offline(svc, "nobody", false);
            Web { app: simmer::routes::app(svc), headers: vec![] }
        }
    }
}

impl Web {
    async fn post(&self, uri: &str, body: Value) -> (StatusCode, Value) {
        let mut b = Request::builder().method("POST").uri(uri).header("content-type", "application/json");
        for (k, v) in &self.headers {
            b = b.header(*k, v);
        }
        let resp = self.app.clone().oneshot(b.body(Body::from(body.to_string())).unwrap()).await.unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }
}

fn code(v: &Value) -> Option<&str> {
    v["error"]["code"].as_str()
}

fn staging_entries(svc: &AppService) -> usize {
    std::fs::read_dir(svc.import_staging().dir()).map(|d| d.count()).unwrap_or(0)
}

/// The four ways in that use the server: (what, uri, body).
fn server_side(folder: &Path, bare: &Path) -> Vec<(&'static str, &'static str, Value)> {
    vec![
        ("a folder (import/dir)", "/api/import/dir", json!({ "path": folder.display().to_string(), "preview": true })),
        ("a folder (backup source)", "/api/backup/import/source", json!({ "path": folder.display().to_string() })),
        ("a file:// repository", "/api/backup/import/source", json!({ "git": { "url": format!("file://{}", bare.display()) } })),
        ("a repository path", "/api/backup/import/source", json!({ "git": { "url": bare.display().to_string() } })),
    ]
}

/// ssh addresses: the server's own key. Private, so that the administrator's request stops at
/// the address check, before the network.
const SSH: [&str; 2] = ["ssh://git@127.0.0.1:1/r.git", "git@127.0.0.1:r.git"];

#[tokio::test]
async fn a_user_is_refused_what_uses_the_server_and_an_administrator_is_not() {
    for (setting, tweak) in [("the default levels", (|_: &mut Config| {}) as fn(&mut Config)), ("admin = user", admin_for_users)] {
        let roots = tempfile::tempdir().unwrap();
        let (folder, bare) = sources(roots.path());
        let (fx, _guard) = fixture!(roots.path(), tweak);
        let user = web(&fx.svc, Some(("tester", false)));
        let admin = web(&fx.svc, Some(("boss", true)));

        for (what, uri, body) in server_side(&folder, &bare) {
            let staged = staging_entries(&fx.svc);
            let (s, v) = user.post(uri, body.clone()).await;
            assert_eq!((s, code(&v), v["error"]["group"].as_str()), (StatusCode::FORBIDDEN, Some("forbidden"), Some("admin")), "{setting}: {what}: {v}");
            if uri == "/api/backup/import/source" {
                let m = v["error"]["message"].as_str().unwrap();
                assert!(m.contains("https://") && m.contains("ask an administrator"), "{setting}: {what}: the refusal says what to do: {m}");
            }
            assert_eq!(staging_entries(&fx.svc), staged, "{setting}: {what}: nothing was read");

            let (s, v) = admin.post(uri, body).await;
            assert!(s.is_success(), "{setting}: {what}: an administrator may: {s} {v}");
        }
        for url in SSH {
            let (s, v) = user.post("/api/backup/import/source", json!({ "git": { "url": url } })).await;
            assert_eq!((s, code(&v)), (StatusCode::FORBIDDEN, Some("forbidden")), "{setting}: {url}: {v}");
            // past the role, the address check: the role is decided first
            let (s, v) = admin.post("/api/backup/import/source", json!({ "git": { "url": url } })).await;
            assert_eq!((s, code(&v)), (StatusCode::UNPROCESSABLE_ENTITY, Some("url_not_allowed")), "{setting}: {url}: {v}");
        }
    }
}

#[tokio::test]
async fn https_addresses_and_bad_addresses_answer_a_user_as_before() {
    let roots = tempfile::tempdir().unwrap();
    let (fx, _guard) = fixture!(roots.path(), admin_for_users);
    let user = web(&fx.svc, Some(("tester", false)));
    // an https or http address is the user's: it gets as far as the address check
    for url in ["https://127.0.0.1:1/r.git", "http://[::1]:1/r.git"] {
        let (s, v) = user.post("/api/backup/import/source", json!({ "git": { "url": url } })).await;
        assert_eq!((s, code(&v)), (StatusCode::UNPROCESSABLE_ENTITY, Some("url_not_allowed")), "{url}: {v}");
        assert!(v["error"]["message"].as_str().unwrap().contains("IMPORT_GIT_ALLOW_PRIVATE"), "{v}");
    }
    // an address that cannot be parsed is the parser's answer, for anyone
    for (url, status, want) in [("ftp://example.org/r.git", StatusCode::UNPROCESSABLE_ENTITY, "url_not_allowed"), ("-c", StatusCode::BAD_REQUEST, "bad_request")] {
        let (s, v) = user.post("/api/backup/import/source", json!({ "git": { "url": url } })).await;
        assert_eq!((s, code(&v)), (status, Some(want)), "{url}: {v}");
    }
}

#[tokio::test]
async fn open_adding_does_not_open_the_server_side_imports() {
    // `add = anyone`: a visitor without a session may upload, and is asked to log in for a folder
    let roots = tempfile::tempdir().unwrap();
    let (folder, bare) = sources(roots.path());
    let (fx, _guard) = fixture!(roots.path(), |c: &mut Config| c.access = c.access.clone().with(Group::Add, Level::Anyone));
    let nobody = web(&fx.svc, None);
    for (what, uri, body) in server_side(&folder, &bare) {
        let (s, v) = nobody.post(uri, body).await;
        assert_eq!((s, code(&v)), (StatusCode::UNAUTHORIZED, Some("unauthorized")), "{what}: {v}");
    }
    let (s, v) = nobody.post("/api/backup/import/source", json!({ "git": { "url": SSH[0] } })).await;
    assert_eq!((s, code(&v)), (StatusCode::UNAUTHORIZED, Some("unauthorized")), "{v}");
    let (s, v) = nobody.post("/api/backup/import/source", json!({ "git": { "url": "https://127.0.0.1:1/r.git" } })).await;
    assert_eq!((s, code(&v)), (StatusCode::UNPROCESSABLE_ENTITY, Some("url_not_allowed")), "{v}");

    // `add` switched off is off for the administrator too
    let off = fx.service_with({
        let mut c = fx.cfg.clone();
        c.access = c.access.clone().with(Group::Add, Level::Off);
        c
    });
    let admin = web(&off, Some(("boss", true)));
    for (what, uri, body) in server_side(&folder, &bare) {
        let (s, v) = admin.post(uri, body).await;
        assert_eq!((s, code(&v)), (StatusCode::FORBIDDEN, Some("switched_off")), "{what}: {v}");
    }
}

/// Every refused folder gets the same answer (security review S17): it names neither the path
/// nor a root, nor a file system error, so it tells nobody which paths exist on the server or
/// where links lead. A folder inside the roots still imports.
#[cfg(unix)]
#[tokio::test]
async fn a_refused_folder_always_gets_the_same_answer() {
    let roots = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let (folder, _) = sources(roots.path());
    std::fs::write(elsewhere.path().join("x.cook"), CAKE).unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), roots.path().join("link-out")).unwrap();
    let (fx, _guard) = fixture!(roots.path(), |_: &mut Config| {});
    let admin = web(&fx.svc, Some(("boss", true)));
    let root = roots.path().display().to_string();
    let missing = roots.path().join("no-such-folder").display().to_string();
    let cases = [
        ("a path that does not exist", missing),
        ("a file, not a folder", folder.join("cake.cook").display().to_string()),
        ("an existing folder outside the roots", elsewhere.path().display().to_string()),
        ("a `..` path that leaves the root", format!("{root}/folder/../..")),
        ("a link inside the root that leads out", roots.path().join("link-out").display().to_string()),
        ("a relative path", "folder".to_string()),
        ("a relative path with `..`", "../folder".to_string()),
    ];
    for (what, path) in &cases {
        for (uri, body) in [
            ("/api/import/dir", json!({ "path": path, "preview": true })),
            ("/api/backup/import/source", json!({ "path": path })),
        ] {
            let (s, v) = admin.post(uri, body).await;
            assert_eq!((s, code(&v)), (StatusCode::BAD_REQUEST, Some("bad_request")), "{what} ({uri}): {v}");
            assert_eq!(v["error"]["message"].as_str(), Some(simmer::service::IMPORT_DIR_REFUSED), "{what} ({uri}): {v}");
            let text = v.to_string();
            let tmp = std::env::temp_dir().display().to_string();
            assert!(!text.contains(&root) && !text.contains(&tmp) && !text.contains("no-such-folder"), "{what} ({uri}): a path in the answer: {v}");
        }
    }
    let message = simmer::service::IMPORT_DIR_REFUSED;
    assert!(!message.contains('/'), "the message names no path: {message}");
    assert_eq!(staging_entries(&fx.svc), 0, "nothing was read");

    // a folder inside the root is still read: its preview lists the recipe
    let (s, v) = admin.post("/api/import/dir", json!({ "path": folder.display().to_string(), "preview": true })).await;
    assert!(s.is_success(), "{s} {v}");
    assert!(v.to_string().contains("cake.cook"), "{v}");
}
