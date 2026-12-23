//! Import from a git repository or a folder on the server (docs/BACKUP.md, "From a git
//! repository or a folder"): both land in the Import staging area, so the preview, the
//! choices and the apply step are the ones of an uploaded archive. Also: the confinement to
//! IMPORT_ROOTS, the refusal of private addresses and of addresses with user info, the size
//! limits, and credentials that never reach the staging area, the report or an error.

mod common;

use std::net::{Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::*;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use simmer::models::BulkOptions;
use simmer::service::{AppService, BackupImportReport, BackupImportRequest, CloneHooks, GitSource, ImportRights, ImportSource, SourceRules};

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

const ID_SOUP: &str = "11111111-1111-4111-8111-111111111111";
const ID_CAKE: &str = "44444444-4444-4444-8444-444444444444";
const WEB: SourceRules = SourceRules { allow_private: false, any_path: false };

fn recipe(id: Option<&str>, title: &str, extra: &str, body: &str) -> String {
    let id = id.map(|i| format!("id: {i}\n")).unwrap_or_default();
    format!("---\n{id}title: {title}\n{extra}---\n\n{body}\n")
}

fn soup() -> String {
    recipe(Some(ID_SOUP), "Soup", "", "Boil @water{1%l}.")
}

fn fixture_bytes(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/fixtures/images/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// The files of another collection: a recipe with a picture, one without an id, the soup
/// changed there, a definitions file, a README and a link.
fn other_collection() -> Vec<(String, Vec<u8>)> {
    let hash = hex::encode(Sha256::digest(fixture_bytes("a.jpg")));
    let (pic, thumb) = (format!("images/{}/{hash}.jpg", &hash[..2]), format!("images/{}/{hash}.thumb.jpg", &hash[..2]));
    vec![
        ("cake.cook".into(), recipe(Some(ID_CAKE), "Cake", &format!("image: {pic}\n"), "Bake @flour{200%g}.").into_bytes()),
        ("baking/rolls.cook".into(), recipe(None, "Rolls", "", "Shape @dough{1}.").into_bytes()),
        ("soup.cook".into(), recipe(Some(ID_SOUP), "Soup", "", "Boil @water{2%l} and @salt.").into_bytes()),
        (pic, fixture_bytes("a.jpg")),
        (thumb, fixture_bytes("a-thumb.jpg")),
        ("recipe-taxonomy.json".into(), b"{\n  \"version\": 2,\n  \"tags\": [\"spicy\"],\n  \"categories\": [\"Baking\"]\n}\n".to_vec()),
        ("README.md".into(), b"recipes\n".to_vec()),
    ]
}

/// A working tree with `files` committed, and a bare clone of it. Returns (work, bare, sha).
fn source_repo(at: &Path, files: &[(String, Vec<u8>)]) -> (PathBuf, PathBuf, String) {
    let work = at.join("work");
    let bare = at.join("src.git");
    git(at, &["init", "-q", "-b", "main", work.to_str().unwrap()]);
    for (p, b) in files {
        let f = work.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, b).unwrap();
    }
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-q", "-m", "their recipes"]);
    git(at, &["clone", "-q", "--bare", work.to_str().unwrap(), bare.to_str().unwrap()]);
    let sha = git(&work, &["rev-parse", "HEAD"]).trim().to_string();
    (work, bare, sha)
}

fn roots_tweak(roots: &Path) -> impl FnOnce(&mut simmer::config::Config) {
    let roots = roots.to_path_buf();
    move |c| c.import_roots = vec![roots]
}

async fn preview_of(svc: &AppService, id: &str) -> BackupImportReport {
    svc.backup_import(id, BackupImportRequest::default(), ImportRights::all(), BulkOptions { preview: true, ..Default::default() }).await.unwrap()
}

fn item<'a>(r: &'a BackupImportReport, name: &str) -> &'a simmer::backup::ItemReport {
    r.items.iter().find(|i| i.name == name).unwrap_or_else(|| panic!("no item {name} in {:?}", r.items))
}

fn git_source(url: &str) -> ImportSource {
    ImportSource::Git(GitSource { url: url.into(), ..Default::default() })
}

fn staging_entries(svc: &AppService) -> usize {
    std::fs::read_dir(svc.import_staging().dir()).map(|d| d.count()).unwrap_or(0)
}

/// The preview of another collection: three recipes, the picture with its thumbnail, the
/// definitions, the README left out.
fn check_preview(r: &BackupImportReport) {
    assert_eq!(r.items.iter().filter(|i| i.index.is_some()).count(), 3, "{:?}", r.items);
    assert_eq!(item(r, "cake.cook").kind, Some("new"));
    assert_eq!(item(r, "baking/rolls.cook").kind, Some("new"));
    assert_eq!(item(r, "soup.cook").kind, Some("certain"));
    assert_eq!(item(r, "README.md").result, "skipped");
    assert_eq!(r.pictures.added, 2, "{:?}", r.pictures);
    assert!(r.definitions.present && r.definitions.added_tags == ["spicy"], "{:?}", r.definitions);
}

// ----- the two sources, end to end --------------------------------------------------------------

#[tokio::test]
async fn a_git_repository_inside_the_import_roots_is_previewed_and_applied() {
    let roots = tempfile::tempdir().unwrap();
    let (_work, bare, sha) = source_repo(roots.path(), &other_collection());
    let (fx, _guard) = fixture_with!(&[("soup.cook", soup())], roots_tweak(roots.path()));

    let url = format!("file://{}", bare.display());
    let staged = fx.svc.stage_import_source(git_source(&url), WEB).await.unwrap();
    assert_eq!(staged.kind, "git");
    let origin = staged.origin.clone().unwrap();
    assert_eq!(origin.commit.as_deref(), Some(sha.as_str()));
    assert_eq!(origin.url.as_deref(), Some(format!("file://{}", std::fs::canonicalize(&bare).unwrap().display()).as_str()));
    // the clone is gone once it is read; only what Import uses is kept
    assert!(!fx.svc.import_staging().file(&staged.id, "raw").exists());

    let p = preview_of(&fx.svc, &staged.id).await;
    check_preview(&p);
    assert_eq!(p.upload.kind, "git");
    assert_eq!(p.upload.origin.as_ref().and_then(|o| o.commit.as_deref()), Some(sha.as_str()));
    let v = serde_json::to_value(&p).unwrap();
    assert_eq!(v["upload"]["origin"]["commit"], sha.as_str(), "{}", v["upload"]);

    let token = p.preview_token.clone().unwrap();
    let req = BackupImportRequest { choices: simmer::backup::Choices { on_certain: Some(simmer::backup::Choice::UseImported), ..Default::default() }, accounts: false };
    let done = fx.svc.backup_import(&staged.id, req, ImportRights::all(), with_token(&token)).await.unwrap();
    assert_eq!((done.summary.added, done.summary.replaced, done.summary.failed), (2, 1, 0), "{:?}", done.items);
    assert!(done.commit.is_some());
    let message = git(&fx.bare, &["log", "-1", "--format=%B", "main"]);
    let line = format!("Imported from file://{} at {}", std::fs::canonicalize(&bare).unwrap().display(), &sha[..12]);
    assert!(message.contains(&line), "{message}");
    let tree = git(&fx.bare, &["ls-tree", "-r", "--name-only", "main"]);
    for p in ["cake.cook", "baking/rolls.cook", "recipe-taxonomy.json"] {
        assert!(tree.lines().any(|l| l == p), "{p} in {tree}");
    }
    assert_eq!(tree.lines().filter(|l| l.starts_with("images/")).count(), 2, "{tree}");
}

#[tokio::test]
async fn a_folder_inside_the_import_roots_is_read_in_place() {
    let roots = tempfile::tempdir().unwrap();
    let (work, _bare, sha) = source_repo(roots.path(), &other_collection());
    // a link in the folder is reported and never followed
    std::os::unix::fs::symlink("/etc/passwd", work.join("passwd.cook")).unwrap();
    let (fx, _guard) = fixture_with!(&[("soup.cook", soup())], roots_tweak(roots.path()));

    let src = ImportSource::Directory { path: work.display().to_string(), subdir: None };
    let staged = fx.svc.stage_import_source(src, WEB).await.unwrap();
    assert_eq!(staged.kind, "directory");
    let origin = staged.origin.clone().unwrap();
    assert_eq!(origin.commit.as_deref(), Some(sha.as_str()), "a git working tree: its HEAD");
    assert_eq!(origin.path.as_deref(), Some(std::fs::canonicalize(&work).unwrap().display().to_string().as_str()));
    assert!(work.join("cake.cook").exists(), "the folder is read, not moved");

    let p = preview_of(&fx.svc, &staged.id).await;
    check_preview(&p);
    assert_eq!(item(&p, "passwd.cook").result, "failed");
    assert!(!p.items.iter().any(|i| i.name.starts_with(".git")), "{:?}", p.items);

    let done = fx.svc.backup_import(&staged.id, BackupImportRequest::default(), ImportRights::all(), with_token(p.preview_token.as_deref().unwrap())).await.unwrap();
    assert_eq!((done.summary.added, done.summary.kept), (2, 1), "{:?}", done.items);
    let message = git(&fx.bare, &["log", "-1", "--format=%B", "main"]);
    assert!(message.contains(&format!("Imported from {} at {}", origin.path.unwrap(), &sha[..12])), "{message}");

    // a folder inside it, over HTTP (a folder on the server: the administrator role)
    let app = admin_app(&fx.svc);
    let (s, v) = http(&app, "POST", "/api/backup/import/source", &[], json!({ "path": work.display().to_string(), "subdir": "baking" })).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert_eq!(v["upload"]["kind"], "directory");
    assert_eq!(v["upload"]["origin"]["subdir"], "baking");
    assert_eq!(v["preview"], true);
    let names: Vec<&str> = v["items"].as_array().unwrap().iter().map(|i| i["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["rolls.cook"], "{v}");
    // and the ordinary apply route takes it from there
    let id = v["upload"]["id"].as_str().unwrap();
    let (s, r) = http(&app, "POST", &format!("/api/backup/import/{id}"), &[], json!({ "preview_token": v["preview_token"] })).await;
    assert_eq!(s, StatusCode::OK, "{r}");
    assert_eq!(r["summary"]["skipped"], 1, "rolls are there already: {r}");
}

// ----- what is refused --------------------------------------------------------------------------

#[tokio::test]
async fn paths_outside_the_import_roots_and_bad_bodies_are_bad_requests() {
    let roots = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let (work, bare, _) = source_repo(elsewhere.path(), &other_collection());
    let (fx, _guard) = fixture_with!(&[("soup.cook", soup())], roots_tweak(roots.path()));
    // an administrator: folders and repositories on the server are theirs (tests/import_admin_role.rs)
    let app = admin_app(&fx.svc);
    let cases = [
        json!({ "path": work.display().to_string() }),
        json!({ "path": format!("{}/..", roots.path().display()) }),
        json!({ "git": { "url": format!("file://{}", bare.display()) } }),
        json!({ "git": { "url": bare.display().to_string() } }),
        json!({ "path": roots.path().display().to_string(), "subdir": "../.." }),
        json!({}),
        json!({ "path": roots.path().display().to_string(), "git": { "url": "https://example.org/r.git" } }),
        json!({ "git": { "url": "https://example.org/r.git" }, "subdir": "x" }),
        json!({ "git": { "url": "https://example.org/r.git", "ref": "--upload-pack=touch /tmp/x" } }),
        json!({ "git": { "url": "-c" } }),
    ];
    for body in cases {
        let (s, v) = http(&app, "POST", "/api/backup/import/source", &[], body.clone()).await;
        assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::BAD_REQUEST, Some("bad_request")), "{body}: {v}");
    }
    // a link inside the roots that leads out of them
    std::os::unix::fs::symlink(&work, roots.path().join("link")).unwrap();
    let (s, v) = http(&app, "POST", "/api/backup/import/source", &[], json!({ "path": roots.path().join("link").display().to_string() })).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(staging_entries(&fx.svc), 0, "nothing is left in the staging area");
}

#[tokio::test]
async fn private_addresses_need_the_setting_and_user_info_is_refused() {
    let (fx, _guard) = fixture_with!(&[("soup.cook", soup())], |_| {});
    // an administrator, for the ssh forms (tests/import_admin_role.rs)
    let app = admin_app(&fx.svc);
    for url in ["https://127.0.0.1:1/r.git", "http://[::1]:1/r.git", "ssh://git@127.0.0.1:1/r.git", "git@127.0.0.1:r.git", "https://10.1.2.3/r.git"] {
        let (s, v) = http(&app, "POST", "/api/backup/import/source", &[], json!({ "git": { "url": url } })).await;
        assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::UNPROCESSABLE_ENTITY, Some("url_not_allowed")), "{url}: {v}");
        assert!(v["error"]["message"].as_str().unwrap().contains("IMPORT_GIT_ALLOW_PRIVATE"), "{v}");
    }
    for url in ["https://cook:secret@example.org/r.git", "https://cook@example.org/r.git", "git://example.org/r.git", "ext::sh -c touch% /tmp/pwned", "ftp://example.org/r.git"] {
        let (s, v) = http(&app, "POST", "/api/backup/import/source", &[], json!({ "git": { "url": url } })).await;
        assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::UNPROCESSABLE_ENTITY, Some("url_not_allowed")), "{url}: {v}");
        assert!(!v.to_string().contains("secret"), "{v}");
    }

    // with the setting on, the address is tried, and the failed clone is a 502
    let mut cfg = (*fx.svc.cfg).clone();
    cfg.security.import_git_allow_private = true;
    let open = app_for(&fx.service_with(cfg));
    let (s, v) = http(&open, "POST", "/api/backup/import/source", &[], json!({ "git": { "url": "https://127.0.0.1:1/r.git" } })).await;
    assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::BAD_GATEWAY, Some("fetch_failed")), "{v}");
    // a fixed sentence: git's words ("Failed to connect to 127.0.0.1 port 1 ...") stay in the log
    assert_eq!(v["error"]["message"], "the repository https://127.0.0.1:1/r.git could not be reached or could not be cloned; nothing was imported", "{v}");
    assert_eq!(staging_entries(&fx.svc), 0);
}

fn app_for(svc: &AppService) -> axum::Router {
    app(svc)
}

#[tokio::test]
async fn a_tree_over_the_entry_limit_is_payload_too_large() {
    let roots = tempfile::tempdir().unwrap();
    let files: Vec<(String, Vec<u8>)> = (0..8).map(|i| (format!("r{i}.cook"), recipe(None, &format!("R{i}"), "", "Stir.").into_bytes())).collect();
    let (work, bare, _) = source_repo(roots.path(), &files);
    let r = roots.path().to_path_buf();
    let (fx, _guard) = fixture_with!(&[("soup.cook", soup())], move |c: &mut simmer::config::Config| {
        c.import_roots = vec![r];
        c.security.import_archive_max_entries = 5;
    });
    let e = fx.svc.stage_import_source(git_source(&format!("file://{}", bare.display())), WEB).await.unwrap_err();
    assert_eq!(error_json(&e)["code"], "payload_too_large", "{e}");
    let e = fx.svc.stage_import_source(ImportSource::Directory { path: work.display().to_string(), subdir: None }, WEB).await.unwrap_err();
    assert_eq!(error_json(&e)["code"], "payload_too_large", "{e}");
    assert!(e.to_string().contains("IMPORT_ARCHIVE_MAX_ENTRIES"), "{e}");
    assert_eq!(staging_entries(&fx.svc), 0, "the clone and the upload are removed");

    // the bytes too
    let mut cfg = (*fx.svc.cfg).clone();
    cfg.security.import_archive_max_entries = 100;
    cfg.security.import_unpacked_max_bytes = 100;
    let e = fx.service_with(cfg).stage_import_source(git_source(&format!("file://{}", bare.display())), WEB).await.unwrap_err();
    assert_eq!(error_json(&e)["code"], "payload_too_large", "{e}");
    assert!(e.to_string().contains("IMPORT_UNPACKED_MAX_BYTES"), "{e}");
}

// ----- credentials ------------------------------------------------------------------------------

const USER: &str = "cook";
const PASSWORD: &str = "tok-ABC123-secret";

/// A git server over HTTP (`git http-backend` as a CGI program) that wants a user name and
/// password. Records every Authorization header it gets. Returns its address.
async fn git_http_server(project_root: PathBuf, seen: Arc<Mutex<Vec<String>>>) -> String {
    use axum::response::IntoResponse;
    let expected = format!("Basic {}", base64::Engine::encode(&base64::engine::general_purpose::STANDARD, format!("{USER}:{PASSWORD}")));
    let handler = move |req: Request<Body>| {
        let (root, seen, expected) = (project_root.clone(), seen.clone(), expected.clone());
        async move {
            let auth = req.headers().get("authorization").and_then(|v| v.to_str().ok()).map(str::to_string);
            seen.lock().unwrap().push(auth.clone().unwrap_or_default());
            if auth.as_deref() != Some(expected.as_str()) {
                return (StatusCode::UNAUTHORIZED, [("www-authenticate", "Basic realm=\"git\"")], "").into_response();
            }
            let method = req.method().to_string();
            let path = req.uri().path().to_string();
            let query = req.uri().query().unwrap_or("").to_string();
            let (ctype, encoding, protocol) = {
                let header = |n: &str| req.headers().get(n).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
                (header("content-type"), header("content-encoding"), header("git-protocol"))
            };
            let body = axum::body::to_bytes(req.into_body(), 64 << 20).await.unwrap();
            let out = tokio::task::spawn_blocking(move || {
                use std::io::Write;
                let mut child = std::process::Command::new("git")
                    .arg("http-backend")
                    .env("GIT_PROJECT_ROOT", &root)
                    .env("GIT_HTTP_EXPORT_ALL", "1")
                    .env("PATH_INFO", &path)
                    .env("REQUEST_METHOD", &method)
                    .env("QUERY_STRING", &query)
                    .env("CONTENT_TYPE", &ctype)
                    .env("HTTP_CONTENT_ENCODING", &encoding)
                    .env("GIT_PROTOCOL", &protocol)
                    .env("REMOTE_USER", USER)
                    .env("REMOTE_ADDR", "127.0.0.1")
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .spawn()
                    .unwrap();
                child.stdin.take().unwrap().write_all(&body).unwrap();
                child.wait_with_output().unwrap().stdout
            })
            .await
            .unwrap();
            // CGI: headers, an empty line, the body
            let split = out.windows(4).position(|w| w == b"\r\n\r\n").map(|i| (i, 4)).or_else(|| out.windows(2).position(|w| w == b"\n\n").map(|i| (i, 2))).unwrap();
            let head = String::from_utf8_lossy(&out[..split.0]).to_string();
            let mut resp = axum::response::Response::new(Body::from(out[split.0 + split.1..].to_vec()));
            for line in head.lines() {
                let Some((k, v)) = line.split_once(':') else { continue };
                if k.eq_ignore_ascii_case("status") {
                    *resp.status_mut() = StatusCode::from_u16(v.trim()[..3].parse().unwrap()).unwrap();
                } else if let (Ok(k), Ok(v)) = (axum::http::HeaderName::try_from(k.trim()), axum::http::HeaderValue::try_from(v.trim())) {
                    resp.headers_mut().insert(k, v);
                }
            }
            resp
        }
    };
    let app = axum::Router::new().fallback(handler);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

#[tokio::test]
async fn credentials_reach_git_and_nothing_else() {
    let roots = tempfile::tempdir().unwrap();
    let (_work, bare, sha) = source_repo(roots.path(), &other_collection());
    let (fx, _guard) = fixture_with!(&[("soup.cook", soup())], |c: &mut simmer::config::Config| c.security.import_git_allow_private = true);
    let seen = Arc::new(Mutex::new(vec![]));
    let base = git_http_server(roots.path().to_path_buf(), seen.clone()).await;
    let url = format!("{base}/{}", bare.file_name().unwrap().to_str().unwrap());
    let rules = SourceRules { allow_private: true, any_path: false };

    // without them the server refuses, and the clone fails
    let e = fx.svc.stage_import_source(git_source(&url), rules).await.unwrap_err();
    assert_eq!(error_json(&e)["code"], "fetch_failed", "{e}");

    // with them it works; they are in an Authorization header and nowhere else
    let src = |password: &str| ImportSource::Git(GitSource { url: url.clone(), username: Some(USER.into()), password: Some(password.into()), ..Default::default() });
    let staged = fx.svc.stage_import_source(src(PASSWORD), rules).await.unwrap();
    assert!(seen.lock().unwrap().iter().any(|h| h.starts_with("Basic ")), "the helper gave git the password");
    let origin = staged.origin.clone().unwrap();
    assert_eq!(origin.commit.as_deref(), Some(sha.as_str()));
    assert_eq!(origin.url.as_deref(), Some(url.as_str()), "the address as given, without user info");
    let upload_json = std::fs::read_to_string(fx.svc.import_staging().file(&staged.id, "upload.json")).unwrap();
    let report = serde_json::to_string(&preview_of(&fx.svc, &staged.id).await).unwrap();
    for text in [&upload_json, &report] {
        assert!(!text.contains(PASSWORD), "{text}");
        assert!(!text.contains(&format!("{USER}@")), "{text}");
    }
    check_preview(&preview_of(&fx.svc, &staged.id).await);

    // a wrong password: refused, and the error does not repeat it
    let e = fx.svc.stage_import_source(src("wrong-password-xyz"), rules).await.unwrap_err();
    assert_eq!(error_json(&e)["code"], "fetch_failed", "{e}");
    assert!(!e.to_json().to_string().contains("wrong-password-xyz"), "{e}");

    // over HTTP the same, through the route; plain http needs the setting (it is on here)
    let app = app(&fx.svc);
    let (s, v) = http(&app, "POST", "/api/backup/import/source", &[], json!({ "git": { "url": url, "username": USER, "password": PASSWORD } })).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert!(!v.to_string().contains(PASSWORD));
    assert_eq!(v["upload"]["kind"], "git");

    // without the setting a password is not sent over plain http
    let mut cfg = (*fx.svc.cfg).clone();
    cfg.security.import_git_allow_private = false;
    let e = fx.service_with(cfg).stage_import_source(src(PASSWORD), WEB).await.unwrap_err();
    assert!(matches!(error_json(&e)["code"].as_str(), Some("bad_request" | "url_not_allowed")), "{e}");
}

#[tokio::test]
async fn a_backup_layout_in_a_repository_is_read_as_a_backup() {
    let roots = tempfile::tempdir().unwrap();
    let (fx0, _guard) = fixture_with!(&[("soup.cook", soup()), ("cake.cook", recipe(Some(ID_CAKE), "Cake", "", "Bake."))], roots_tweak(roots.path()));
    // an export, unpacked into a folder
    let archive = roots.path().join("b.zip");
    fx0.svc.export_backup_to_file(&archive, false).await.unwrap();
    let dir = roots.path().join("unpacked");
    let mut z = zip::ZipArchive::new(std::fs::File::open(&archive).unwrap()).unwrap();
    z.extract(&dir).unwrap();
    let src = ImportSource::Directory { path: dir.display().to_string(), subdir: None };
    let staged = fx0.svc.stage_import_source(src, WEB).await.unwrap();
    assert_eq!(staged.kind, "directory");
    assert!(staged.manifest.is_some());
    assert!(staged.origin.as_ref().unwrap().commit.is_none(), "not a git working tree");
    let p = preview_of(&fx0.svc, &staged.id).await;
    let names: Vec<&str> = p.items.iter().map(|i| i.name.as_str()).collect();
    assert!(names.contains(&"cake.cook") && names.contains(&"soup.cook"), "{names:?}");
    assert!(p.items.iter().all(|i| i.result == "skipped"), "all present already: {:?}", p.items);
    let v: Value = serde_json::to_value(&p).unwrap();
    assert!(v["upload"]["origin"].get("commit").is_none(), "{v}");
}

#[tokio::test]
async fn the_command_reads_any_repository_and_its_dry_run_changes_nothing() {
    // `simmer import --git`: the operator's command, so IMPORT_ROOTS does not apply
    let elsewhere = tempfile::tempdir().unwrap();
    let (_work, bare, sha) = source_repo(elsewhere.path(), &other_collection());
    let (fx, _guard) = fixture_with!(&[("soup.cook", soup())], |_| {});
    let head = git(&fx.bare, &["rev-parse", "main"]);
    let src = || ImportSource::Git(GitSource { url: bare.display().to_string(), git_ref: Some("main".into()), ..Default::default() });
    let r = fx.svc.import_source(src(), BackupImportRequest::default(), true).await.unwrap();
    assert!(r.preview);
    check_preview(&r);
    assert_eq!(r.upload.origin.as_ref().unwrap().git_ref.as_deref(), Some("main"));
    assert_eq!(git(&fx.bare, &["rev-parse", "main"]), head, "a dry run changes nothing");
    assert_eq!(staging_entries(&fx.svc), 0);
    let r = fx.svc.import_source(src(), BackupImportRequest::default(), false).await.unwrap();
    assert_eq!((r.preview, r.summary.added), (false, 2));
    assert!(git(&fx.bare, &["log", "-1", "--format=%B", "main"]).contains(&format!("(main) at {}", &sha[..12])));
    // a branch that is not there
    let e = fx.svc.import_source(ImportSource::Git(GitSource { url: bare.display().to_string(), git_ref: Some("nope".into()), ..Default::default() }), BackupImportRequest::default(), true).await.unwrap_err();
    assert_eq!(error_json(&e)["code"], "fetch_failed", "{e}");
    assert!(e.to_string().contains("has no branch or tag nope"), "{e}");
}

// ----- the checked address is the one git connects to (S7) --------------------------------------

/// A listener that records the first line and the Host header of every request and answers
/// 404. `None` when it cannot listen there.
async fn recorder(at: SocketAddr) -> Option<(SocketAddr, Arc<Mutex<Vec<String>>>)> {
    let l = tokio::net::TcpListener::bind(at).await.ok()?;
    let at = l.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(vec![]));
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut c, _)) = l.accept().await {
            let log = log.clone();
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let (mut buf, mut chunk) = (Vec::new(), [0u8; 1024]);
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 64 << 10 {
                    match c.read(&mut chunk).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                let text = String::from_utf8_lossy(&buf).to_string();
                let host = text.lines().find_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case("host")).map(|(_, v)| v.trim().to_string())).unwrap_or_default();
                log.lock().unwrap().push(format!("{} host={host}", text.lines().next().unwrap_or("")));
                let _ = c.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
            });
        }
    });
    Some((at, seen))
}

fn seen(log: &Arc<Mutex<Vec<String>>>) -> Vec<String> {
    log.lock().unwrap().clone()
}

/// Clone `url` with git told `pin` as the checked address (the server takes it from check_host).
async fn clone_pinned(svc: &AppService, url: &str, pin: SocketAddr) -> simmer::error::AppError {
    let into = tempfile::tempdir().unwrap();
    let g = GitSource { url: url.into(), ..Default::default() };
    svc.clone_source_with(&g, WEB, &into.path().join("clone"), CloneHooks { pin: Some(pin), git_version: None }).await.unwrap_err()
}

#[tokio::test]
async fn an_http_clone_connects_to_the_checked_address_not_where_the_name_resolves() {
    let (fx, _guard) = fixture_with!(&[("soup.cook", soup())], |_| {});
    // the checked address: 127.0.0.2; the name `localhost` resolves to 127.0.0.1 (and ::1),
    // where decoys listen on the same port
    let Some((pinned, at_pin)) = recorder("127.0.0.2:0".parse().unwrap()).await else {
        eprintln!("skipped: cannot listen on 127.0.0.2");
        return;
    };
    let port = pinned.port();
    let decoys: Vec<_> = [SocketAddr::from(([127, 0, 0, 1], port)), SocketAddr::from((Ipv6Addr::LOCALHOST, port))].into_iter().collect();
    let mut decoy_logs = vec![];
    for d in decoys {
        match recorder(d).await {
            Some((_, log)) => decoy_logs.push(log),
            None => eprintln!("no decoy on {d} (taken or no such address)"),
        }
    }
    assert!(!decoy_logs.is_empty(), "no decoy could listen where localhost resolves");
    let url = format!("http://localhost:{port}/r.git");
    let e = clone_pinned(&fx.svc, &url, pinned).await;
    assert_eq!(error_json(&e)["code"], "fetch_failed", "{e}");
    let got = seen(&at_pin);
    assert!(got.iter().any(|l| l.ends_with(&format!("host=localhost:{port}"))), "git connected to the checked address, with the name of the address: {got:?}");
    for log in &decoy_logs {
        assert!(seen(log).is_empty(), "nothing reached where the name resolves: {:?}", seen(log));
    }
    // the 404 is a fixed sentence, not git's words
    assert_eq!(e.to_string(), format!("the repository {url} was not found, or the server refused access to it (check the address, the user name and the password); nothing was imported"));
}

#[tokio::test]
async fn a_name_that_does_not_resolve_reaches_the_checked_address_v4_and_v6() {
    let (fx, _guard) = fixture_with!(&[("soup.cook", soup())], |_| {});
    for at in [SocketAddr::from(([127, 0, 0, 1], 0)), SocketAddr::from((Ipv6Addr::LOCALHOST, 0))] {
        let Some((pinned, log)) = recorder(at).await else {
            eprintln!("skipped: this machine cannot listen on {at} (no IPv6 loopback?)");
            continue;
        };
        let url = format!("http://pinned.invalid:{}/r.git", pinned.port());
        let e = clone_pinned(&fx.svc, &url, pinned).await;
        assert_eq!(error_json(&e)["code"], "fetch_failed", "{e}");
        let got = seen(&log);
        assert!(got.iter().any(|l| l.ends_with(&format!("host=pinned.invalid:{}", pinned.port()))), "{at}: {got:?} ({e})");
    }
}

#[tokio::test]
async fn a_git_that_cannot_pin_refuses_https_but_not_ssh() {
    let (fx, _guard) = fixture_with!(&[("soup.cook", soup())], |_| {});
    let Some((pinned, log)) = recorder("127.0.0.1:0".parse().unwrap()).await else { panic!("cannot listen on 127.0.0.1") };
    let into = tempfile::tempdir().unwrap();
    for version in [Some((2, 36, 1)), None] {
        let g = GitSource { url: format!("http://pinned.invalid:{}/r.git", pinned.port()), ..Default::default() };
        let e = fx.svc.clone_source_with(&g, WEB, &into.path().join("c"), CloneHooks { pin: Some(pinned), git_version: Some(version) }).await.unwrap_err();
        assert_eq!(error_json(&e)["code"], "unavailable", "{e}");
        assert!(e.to_string().contains("git 2.37 or newer"), "{e}");
        // the ssh form is not pinned and not refused for it: it goes on to its own checks
        let g = GitSource { url: "ssh://git@127.0.0.1:1/r.git".into(), ..Default::default() };
        let e = fx.svc.clone_source_with(&g, WEB, &into.path().join("c"), CloneHooks { pin: None, git_version: Some(version) }).await.unwrap_err();
        assert_eq!(error_json(&e)["code"], "url_not_allowed", "{e}");
    }
    assert!(seen(&log).is_empty(), "nothing was tried: {:?}", seen(&log));
    // a git that can pin goes ahead
    let g = GitSource { url: format!("http://pinned.invalid:{}/r.git", pinned.port()), ..Default::default() };
    let e = fx.svc.clone_source_with(&g, WEB, &into.path().join("c"), CloneHooks { pin: Some(pinned), git_version: Some(Some((2, 37, 0))) }).await.unwrap_err();
    assert_eq!(error_json(&e)["code"], "fetch_failed", "{e}");
    assert!(!seen(&log).is_empty());
}
