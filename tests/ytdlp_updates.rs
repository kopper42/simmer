//! yt-dlp updates from Settings, Video import tools (src/ytdlp.rs, docs/VIDEO_TOOLS.md): who may
//! use them, a check, an update that is checked and tried before it is used, the failures that
//! leave the copy in use alone, restore, a restart, a copy changed on disk, two updates at once,
//! and the video reader running the copy that is active; the signature of the checksum file, by
//! the release key or the additional key, and every way it can be missing or wrong. Releases come
//! from a stub on 127.0.0.1, signed with the test keys of tests/fixtures/ytdlp-sig; the
//! "programs" are shell scripts. Never the network, never a database.

#[path = "common/session.rs"]
mod session;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Path as AxPath, State};
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::Router;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use simmer::config::Config;
use simmer::routes;
use simmer::service::AppService;
use simmer::service::live::Live;
use simmer::ytdlp::{tools_dir, CheckEvery, ScheduleTiming, Selection, UpdateMode, Upstream, YtdlpManager};
use tokio::net::TcpListener;
use tower::ServiceExt;

const DEAD_DB: &str = "postgres://nobody:nothing@127.0.0.1:1/none";
const BUNDLED: &str = "2026.12.06";
const NEW: &str = "2026.12.20";
const NEWER: &str = "2027.01.10";

// ----- programs -------------------------------------------------------------------------------

/// A fake yt-dlp: `--version` (after an optional `--ignore-config`) prints `reports`; any other
/// call appends `name` to `<marker>` and fails, so a draft shows which program ran.
fn program_text(reports: &str, name: &str, marker: &Path) -> String {
    format!(
        "#!/bin/sh\n[ \"$1\" = --ignore-config ] && shift\nif [ \"$1\" = --version ]; then echo '{reports}'; exit 0; fi\necho '{name}' >> '{}'\necho 'ERROR: fake' >&2\nexit 1\n",
        marker.display()
    )
}

fn write_program(path: &Path, text: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, text).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn sha(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

// ----- signatures -----------------------------------------------------------------------------

fn fixture(name: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ytdlp-sig").join(name)).unwrap()
}

/// The key the stub's releases are signed with, in the place of yt-dlp's release key.
fn release_key() -> String {
    fixture("release.pub.asc")
}

/// A binary detached signature of `data` by the test secret key `name` (`release`, `extra`,
/// `other`).
fn sign(name: &str, data: &[u8]) -> Vec<u8> {
    use pgp::composed::{Deserializable, DetachedSignature, SignedSecretKey};
    let (key, _) = SignedSecretKey::from_armor_single(fixture(&format!("{name}.sec.asc")).as_bytes()).unwrap();
    let sig = DetachedSignature::sign_binary_data(&mut rand::rng(), &key.primary_key, &pgp::types::Password::empty(), pgp::crypto::hash::HashAlgorithm::Sha256, data).unwrap();
    pgp::ser::Serialize::to_bytes(&sig).unwrap()
}

/// What the stub serves as SHA2-256SUMS.sig.
#[derive(Clone, Default)]
enum Sig {
    /// Signed with the release key.
    #[default]
    Release,
    /// Signed with this test key instead.
    By(&'static str),
    /// No such file (404).
    Missing,
    /// These bytes.
    Bytes(Vec<u8>),
    /// A good signature, but over other bytes than the SHA2-256SUMS that is served.
    OverOther,
}

// ----- the release stub -----------------------------------------------------------------------

#[derive(Clone, Default)]
struct Release {
    version: String,
    program: Vec<u8>,
    /// What SHA2-256SUMS says for `yt-dlp` (None: the right hash).
    sums_override: Option<String>,
    /// `/latest` answers a redirect to this address instead.
    redirect: Option<String>,
    /// The program download waits this long.
    delay: Duration,
    sig: Sig,
}

#[derive(Clone, Default)]
struct Stub {
    release: Arc<Mutex<Release>>,
    hits: Arc<Mutex<Vec<String>>>,
}

impl Stub {
    fn set(&self, f: impl FnOnce(&mut Release)) {
        f(&mut self.release.lock().unwrap());
    }
    fn hits(&self) -> Vec<String> {
        self.hits.lock().unwrap().clone()
    }
}

async fn latest(State(st): State<Stub>) -> Response {
    st.hits.lock().unwrap().push("latest".into());
    let r = st.release.lock().unwrap().clone();
    if let Some(to) = r.redirect {
        return Redirect::temporary(&to).into_response();
    }
    release_body(&r)
}

/// `/hop/<n>`: `n` more redirects, then the release.
async fn hop(State(st): State<Stub>, AxPath(n): AxPath<u32>) -> Response {
    st.hits.lock().unwrap().push(format!("hop {n}"));
    if n > 0 {
        return Redirect::temporary(&format!("/hop/{}", n - 1)).into_response();
    }
    let r = st.release.lock().unwrap().clone();
    release_body(&r)
}

fn release_body(r: &Release) -> Response {
    axum::Json(json!({
        "tag_name": r.version, "name": format!("yt-dlp {}", r.version), "draft": false, "prerelease": false,
        "published_at": "2026-12-20T08:00:00Z", "html_url": "https://evil.example.org/",
        "body": format!("#### Changes in {}\n- Fixed a site\n- <script>alert(1)</script>", r.version),
    }))
    .into_response()
}

async fn download(State(st): State<Stub>, AxPath((v, file)): AxPath<(String, String)>) -> Response {
    st.hits.lock().unwrap().push(format!("{v}/{file}"));
    let r = st.release.lock().unwrap().clone();
    if v != r.version {
        return StatusCode::NOT_FOUND.into_response();
    }
    match file.as_str() {
        "SHA2-256SUMS" => sums_of(&r).into_response(),
        "SHA2-256SUMS.sig" => {
            let sums = sums_of(&r);
            match r.sig {
                Sig::Release => sign("release", sums.as_bytes()).into_response(),
                Sig::By(key) => sign(key, sums.as_bytes()).into_response(),
                Sig::Missing => StatusCode::NOT_FOUND.into_response(),
                Sig::Bytes(b) => b.into_response(),
                Sig::OverOther => sign("release", format!("{sums}{}  evil\n", "2".repeat(64)).as_bytes()).into_response(),
            }
        }
        "yt-dlp" => {
            tokio::time::sleep(r.delay).await;
            r.program.into_response()
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

/// The SHA2-256SUMS of a release.
fn sums_of(r: &Release) -> String {
    let h = r.sums_override.clone().unwrap_or_else(|| sha(&r.program));
    format!("{}  yt-dlp.exe\n{h}  yt-dlp\n{}  yt-dlp_linux\n", "0".repeat(64), "1".repeat(64))
}

async fn stub() -> (Stub, String) {
    let st = Stub::default();
    let app = Router::new().route("/latest", get(latest)).route("/hop/{n}", get(hop)).route("/download/{v}/{file}", get(download)).with_state(st.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (st, format!("http://{addr}"))
}

// ----- the server under test ------------------------------------------------------------------

struct World {
    data: tempfile::TempDir,
    bin: tempfile::TempDir,
    bundled: PathBuf,
    marker: PathBuf,
    stub: Stub,
    base: String,
}

impl World {
    async fn new() -> Self {
        let data = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let marker = bin.path().join("ran.txt");
        let bundled = bin.path().join("yt-dlp");
        write_program(&bundled, &program_text(BUNDLED, "bundled", &marker));
        let (stub, base) = stub().await;
        let w = Self { data, bin, bundled, marker, stub, base };
        w.publish(NEW);
        w
    }

    /// A release whose program reports its own version and records `managed <version>`.
    fn publish(&self, v: &str) {
        let program = program_text(v, &format!("managed {v}"), &self.marker).into_bytes();
        self.stub.set(|r| *r = Release { version: v.into(), program, ..Default::default() });
    }

    fn service(&self, mode: UpdateMode) -> AppService {
        self.service_with(mode, |_| {})
    }

    /// [`Self::service`] with more settings changed.
    fn service_with(&self, mode: UpdateMode, more: impl FnOnce(&mut Config)) -> AppService {
        let pool = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(200)).connect_lazy(DEAD_DB).unwrap().into();
        let mut cfg = Config::for_tests(DEAD_DB);
        cfg.data_dir = self.data.path().to_path_buf();
        cfg.drafts.video_ytdlp = Some(self.bundled.clone());
        cfg.drafts.video_ytdlp_updates = mode;
        cfg.drafts.url_allow_private = true;
        cfg.llm_model = String::new();
        cfg.llm_base_url_fallback = String::new();
        more(&mut cfg);
        let svc = AppService::from_parts(pool, cfg);
        svc.ytdlp.set_upstream(Upstream::for_tests(&self.base).with_release_key(&release_key()));
        svc
    }

    fn ran(&self) -> Vec<String> {
        std::fs::read_to_string(&self.marker).unwrap_or_default().lines().map(str::to_string).collect()
    }

    fn tools(&self) -> PathBuf {
        tools_dir(self.data.path())
    }
}

/// The app with the gate, and an administrator's session on it.
fn admin_app(svc: &AppService) -> (Router, session::Login) {
    let (svc, login) = session::offline(svc, "boss", true);
    (routes::app(svc), login)
}

async fn call(app: &Router, method: &str, uri: &str, headers: &[(&str, String)]) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri).header("content-type", "application/json");
    for (k, v) in headers {
        b = b.header(*k, v);
    }
    let resp = app.clone().oneshot(b.body(Body::empty()).unwrap()).await.unwrap();
    let st = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn as_admin(app: &Router, login: &session::Login, method: &str, uri: &str) -> (StatusCode, Value) {
    call(app, method, uri, &login.headers()).await
}

/// Wait for the running update to end; the status after it.
async fn settle(app: &Router, login: &session::Login) -> Value {
    for _ in 0..200 {
        let (st, v) = as_admin(app, login, "GET", "/api/settings/yt-dlp").await;
        assert_eq!(st, StatusCode::OK, "{v}");
        if v["job"]["state"] == "idle" {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the update did not end");
}

fn code(v: &Value) -> &str {
    v["error"]["code"].as_str().unwrap_or("")
}

async fn draft_video(svc: &AppService) -> (StatusCode, Value) {
    let (svc, login) = session::offline(svc, session::USER, false);
    let req = Request::builder()
        .method("POST")
        .uri("/api/recipes/draft")
        .header("content-type", "application/json")
        .header("cookie", &login.cookie)
        .header("x-csrf-token", &login.csrf)
        .body(Body::from(json!({"source": "url", "url": "https://youtu.be/Upd8Test001"}).to_string()))
        .unwrap();
    let resp = routes::app(svc).oneshot(req).await.unwrap();
    let st = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (st, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

// ----- who may ----------------------------------------------------------------------------------

#[tokio::test]
async fn only_an_administrator_with_the_csrf_token_reaches_the_routes() {
    let w = World::new().await;
    let svc = w.service(UpdateMode::Managed);
    let routes_list = [("GET", "/api/settings/yt-dlp"), ("POST", "/api/settings/yt-dlp/check"), ("POST", "/api/settings/yt-dlp/update"), ("POST", "/api/settings/yt-dlp/restore")];

    // nobody logged in: 401, and the message says an administrator must log in
    let app = routes::app(svc.clone());
    for (m, p) in routes_list {
        let (st, v) = call(&app, m, p, &[]).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "{m} {p}: {v}");
    }
    // an ordinary user: 403
    let (user_svc, user) = session::offline(&svc, "alex", false);
    let user_app = routes::app(user_svc);
    for (m, p) in routes_list {
        let (st, v) = call(&user_app, m, p, &user.headers()).await;
        assert_eq!((st, code(&v)), (StatusCode::FORBIDDEN, "forbidden"), "{m} {p}: {v}");
    }
    // an administrator without the CSRF token: refused for every POST
    let (app, login) = admin_app(&svc);
    for (m, p) in routes_list.iter().filter(|(m, _)| *m == "POST") {
        let (st, v) = call(&app, m, p, &[("cookie", login.cookie.clone())]).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{m} {p}: {v}");
        let (st, v) = call(&app, m, p, &[("cookie", login.cookie.clone()), ("x-csrf-token", "wrong".into())]).await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{m} {p}: {v}");
    }
    assert!(w.stub.hits().is_empty(), "nothing was asked of GitHub: {:?}", w.stub.hits());
    assert!(!w.tools().exists(), "nothing was written");
    // and the administrator with it
    let (st, v) = as_admin(&app, &login, "GET", "/api/settings/yt-dlp").await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((v["mode"].as_str(), v["active"]["source"].as_str(), v["active"]["version"].as_str()), (Some("managed"), Some("bundled"), Some(BUNDLED)));
    assert_eq!(v["bundled"]["path"], json!(w.bundled.display().to_string()));
    assert_eq!((v["can_update"].as_bool(), v["can_restore"].as_bool(), v["update_available"].as_bool()), (Some(true), Some(false), Some(false)));
    assert!(v["last_check"].is_null() && v["previous"].is_null() && v["problem"].is_null(), "{v}");
}

// ----- check, update, restore, restart ---------------------------------------------------------

#[tokio::test]
async fn check_update_restore_and_restart() {
    let w = World::new().await;
    let svc = w.service(UpdateMode::Managed);
    let (app, login) = admin_app(&svc);

    // check: the latest release, its notes as text, the page address built from the version
    let (st, v) = as_admin(&app, &login, "POST", "/api/settings/yt-dlp/check").await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["latest"]["version"], NEW);
    assert_eq!(v["latest"]["url"], json!(format!("{}/tag/{NEW}", w.base)));
    assert!(v["latest"]["notes"].as_str().unwrap().contains("- Fixed a site"), "{v}");
    assert_eq!(v["update_available"], true);
    assert!(v["last_check"]["at"].is_string() && v["last_check"]["error"].is_null(), "{v}");
    assert_eq!(w.stub.hits(), vec!["latest"], "a check downloads nothing");

    // before: the bundled program reads videos
    let _ = draft_video(&svc).await;
    assert_eq!(w.ran(), vec!["bundled"]);

    // update: 202 at once, then the job; the new copy is checked, tried and switched to
    let (st, v) = as_admin(&app, &login, "POST", "/api/settings/yt-dlp/update").await;
    assert_eq!(st, StatusCode::ACCEPTED, "{v}");
    assert_eq!(v["job"]["state"], "running", "{v}");
    let v = settle(&app, &login).await;
    assert_eq!(v["last_action"]["ok"], true, "{v}");
    assert_eq!(v["last_action"]["message"], json!(format!("yt-dlp {NEW} is installed and used from now on.")));
    assert_eq!(v["last_action"]["by"], "boss");
    assert_eq!((v["active"]["source"].as_str(), v["active"]["version"].as_str()), (Some("managed"), Some(NEW)), "{v}");
    assert_eq!((v["previous"]["source"].as_str(), v["can_restore"].as_bool(), v["update_available"].as_bool()), (Some("bundled"), Some(true), Some(false)), "{v}");
    let program = w.tools().join("versions").join(NEW).join("yt-dlp");
    assert_eq!(v["active"]["path"], json!(program.display().to_string()));
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&w.tools()).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(std::fs::metadata(&program).unwrap().permissions().mode() & 0o777, 0o755);
    }
    let names: Vec<String> = std::fs::read_dir(w.tools()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
    assert!(names.iter().all(|n| n == "state.json" || n == "versions" || n == ".lock"), "no staging or temporary file is left: {names:?}");
    // the bundled file was not touched
    assert_eq!(std::fs::read_to_string(&w.bundled).unwrap(), program_text(BUNDLED, "bundled", &w.marker));

    // the video reader runs the new copy
    let (st, v) = draft_video(&svc).await;
    assert_eq!(st, StatusCode::BAD_GATEWAY, "{v}");
    assert_eq!(w.ran(), vec!["bundled".to_string(), format!("managed {NEW}")]);

    // updating again with nothing newer changes nothing
    let (st, v) = as_admin(&app, &login, "POST", "/api/settings/yt-dlp/update").await;
    assert_eq!(st, StatusCode::ACCEPTED, "{v}");
    let v = settle(&app, &login).await;
    assert_eq!((v["last_action"]["ok"].as_bool(), v["active"]["version"].as_str()), (Some(true), Some(NEW)), "{v}");
    assert!(v["last_action"]["message"].as_str().unwrap().contains("already the latest"), "{v}");
    assert_eq!(w.stub.hits().iter().filter(|h| h.ends_with("/yt-dlp")).count(), 1, "nothing downloaded the second time");

    // a newer release: the copy before it stays as the previous one, the bundled is no longer kept as previous
    w.publish(NEWER);
    as_admin(&app, &login, "POST", "/api/settings/yt-dlp/update").await;
    let v = settle(&app, &login).await;
    assert_eq!((v["active"]["version"].as_str(), v["previous"]["version"].as_str()), (Some(NEWER), Some(NEW)), "{v}");

    // a restart keeps all of it
    let again = w.service(UpdateMode::Managed);
    let (app2, login2) = admin_app(&again);
    let v = as_admin(&app2, &login2, "GET", "/api/settings/yt-dlp").await.1;
    assert_eq!((v["active"]["version"].as_str(), v["previous"]["version"].as_str(), v["latest"]["version"].as_str()), (Some(NEWER), Some(NEW), Some(NEWER)), "{v}");
    assert!(v["problem"].is_null(), "{v}");

    // restore: the previous copy, checked, becomes active; the one before it is the previous one now
    let (st, v) = as_admin(&app2, &login2, "POST", "/api/settings/yt-dlp/restore").await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((v["active"]["version"].as_str(), v["previous"]["version"].as_str()), (Some(NEW), Some(NEWER)), "{v}");
    assert_eq!(v["last_action"]["action"], "restore");
    let _ = draft_video(&again).await;
    assert_eq!(w.ran().last().unwrap(), &format!("managed {NEW}"));
    // and back again
    let (_, v) = as_admin(&app2, &login2, "POST", "/api/settings/yt-dlp/restore").await;
    assert_eq!(v["active"]["version"], NEWER, "{v}");
    let versions: Vec<String> = std::fs::read_dir(w.tools().join("versions")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
    assert_eq!(versions.len(), 2, "only the active and the previous copy are kept: {versions:?}");
}

// ----- failures that change nothing -----------------------------------------------------------

async fn failed_update(w: &World, svc: &AppService) -> Value {
    let (app, login) = admin_app(svc);
    let (st, v) = as_admin(&app, &login, "POST", "/api/settings/yt-dlp/update").await;
    assert_eq!(st, StatusCode::ACCEPTED, "{v}");
    let v = settle(&app, &login).await;
    assert_eq!(v["last_action"]["ok"], false, "{v}");
    assert_eq!((v["active"]["source"].as_str(), v["active"]["version"].as_str()), (Some("bundled"), Some(BUNDLED)), "the copy in use is unchanged: {v}");
    assert!(!w.tools().join("versions").join(NEW).exists(), "nothing was installed");
    let left: Vec<String> = std::fs::read_dir(w.tools()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).filter(|n| n.starts_with("staging-") || n.starts_with(".state")).collect();
    assert!(left.is_empty(), "{left:?}");
    let _ = draft_video(svc).await;
    assert_eq!(w.ran().last().map(String::as_str), Some("bundled"), "videos are still read with the bundled program");
    v
}

#[tokio::test]
async fn a_download_that_does_not_match_the_checksum_is_never_run() {
    let w = World::new().await;
    let tripwire = w.bin.path().join("tripwire");
    // a program that would leave a trace if it were run at all
    let evil = format!("#!/bin/sh\ntouch '{}'\necho {NEW}\n", tripwire.display());
    w.stub.set(|r| {
        r.program = evil.into_bytes();
        r.sums_override = Some("a".repeat(64));
    });
    let svc = w.service(UpdateMode::Managed);
    let v = failed_update(&w, &svc).await;
    let msg = v["last_action"]["message"].as_str().unwrap();
    assert!(msg.contains("does not match the release's checksum") && msg.contains("was not changed"), "{msg}");
    assert!(!tripwire.exists(), "the file was run");
}

#[tokio::test]
async fn an_update_needs_a_signature_that_verifies_and_never_falls_back_to_the_checksum() {
    let w = World::new().await;
    let tripwire = w.bin.path().join("tripwire");
    // a program that would leave a trace if it were run at all; its checksum is right
    let evil = format!("#!/bin/sh\ntouch '{}'\necho {NEW}\n", tripwire.display());
    let svc = w.service(UpdateMode::Managed);
    let not_verified = "the signature of the release's checksum file does not verify with yt-dlp's release key or the additional key; the update is refused";
    let cases: [(Sig, &str); 6] = [
        (Sig::Missing, "the release has no signature of its checksum file (SHA2-256SUMS.sig), or it could not be downloaded; without it the update is refused"),
        (Sig::By("other"), not_verified),
        // the extra key is trusted only when its file is named
        (Sig::By("extra"), not_verified),
        (Sig::OverOther, not_verified),
        (Sig::Bytes(b"garbage, not a signature".to_vec()), "the signature of the release's checksum file (SHA2-256SUMS.sig) is not an OpenPGP signature that can be read; the update is refused"),
        (Sig::Bytes(sign("release", b"x")[..40].to_vec()), "the signature of the release's checksum file (SHA2-256SUMS.sig) is not an OpenPGP signature that can be read; the update is refused"),
    ];
    for (sig, why) in cases {
        let program = evil.clone().into_bytes();
        w.stub.set(|r| {
            r.program = program;
            r.sig = sig;
        });
        let v = failed_update(&w, &svc).await;
        assert_eq!(v["last_action"]["message"], json!(format!("The update failed, and the yt-dlp in use was not changed: {why}")), "{v}");
        assert!(!tripwire.exists(), "the file was run");
        assert!(!w.stub.hits().iter().any(|h| h.ends_with("/yt-dlp")), "the program was not even downloaded: {:?}", w.stub.hits());
    }
    // a truncated signature can also parse as nothing at all: refused the same way
    let full = sign("release", sums_of(&w.stub.release.lock().unwrap()).as_bytes());
    w.stub.set(|r| r.sig = Sig::Bytes(full[..full.len() - 1].to_vec()));
    let v = failed_update(&w, &svc).await;
    assert!(v["last_action"]["message"].as_str().unwrap().ends_with("the update is refused"), "{v}");

    // the right signature: installed
    w.publish(NEW);
    let (app, login) = admin_app(&svc);
    let (st, _) = as_admin(&app, &login, "POST", "/api/settings/yt-dlp/update").await;
    assert_eq!(st, StatusCode::ACCEPTED);
    let v = settle(&app, &login).await;
    assert_eq!((v["last_action"]["ok"].as_bool(), v["active"]["version"].as_str()), (Some(true), Some(NEW)), "{v}");
    assert!(v["release_keys"]["builtin"].is_string() && v["release_keys"]["extra"].is_null(), "{v}");
}

#[tokio::test]
async fn the_additional_key_is_trusted_and_a_file_that_cannot_be_used_refuses_every_update() {
    let w = World::new().await;
    let svc = w.service(UpdateMode::Managed);
    let (app, login) = admin_app(&svc);
    let key = w.bin.path().join("extra.asc");

    // named but missing: refused, even with a release signed by the release key
    svc.ytdlp.set_extra_key(Some(key.clone()));
    let v = failed_update(&w, &svc).await;
    assert_eq!(
        v["last_action"]["message"],
        "The update failed, and the yt-dlp in use was not changed: the additional release key (drafts.video_ytdlp_extra_key) cannot be read; fix or remove the setting. The update is refused"
    );
    assert_eq!(v["release_keys"]["extra"]["problem"], "the additional release key (drafts.video_ytdlp_extra_key) cannot be read; fix or remove the setting. The update is refused");
    // not a key
    std::fs::write(&key, "this is not a key\n").unwrap();
    let v = failed_update(&w, &svc).await;
    assert!(v["last_action"]["message"].as_str().unwrap().contains("is not a usable OpenPGP public key"), "{v}");

    // the key file put right: a release signed by the extra key is installed
    std::fs::write(&key, fixture("extra.pub.asc")).unwrap();
    w.stub.set(|r| r.sig = Sig::By("extra"));
    let (st, _) = as_admin(&app, &login, "POST", "/api/settings/yt-dlp/update").await;
    assert_eq!(st, StatusCode::ACCEPTED);
    let v = settle(&app, &login).await;
    assert_eq!((v["last_action"]["ok"].as_bool(), v["active"]["version"].as_str()), (Some(true), Some(NEW)), "{v}");
    assert!(v["release_keys"]["extra"]["fingerprint"].as_str().is_some_and(|f| f.len() == 40) && v["release_keys"]["extra"]["problem"].is_null(), "{v}");

    // and one signed by the release key still is
    w.publish(NEWER);
    let (st, _) = as_admin(&app, &login, "POST", "/api/settings/yt-dlp/update").await;
    assert_eq!(st, StatusCode::ACCEPTED);
    let v = settle(&app, &login).await;
    assert_eq!((v["last_action"]["ok"].as_bool(), v["active"]["version"].as_str()), (Some(true), Some(NEWER)), "{v}");
}

#[tokio::test]
async fn a_program_that_reports_another_version_or_does_not_run_is_refused() {
    let w = World::new().await;
    let svc = w.service(UpdateMode::Managed);
    let wrong = program_text("2020.01.01", "wrong", &w.marker).into_bytes();
    w.stub.set(|r| r.program = wrong);
    let v = failed_update(&w, &svc).await;
    assert!(v["last_action"]["message"].as_str().unwrap().contains("says it is version \"2020.01.01\""), "{v}");

    let broken = b"#!/bin/sh\necho 'Python 3.10+ is required' >&2\nexit 2\n".to_vec();
    w.stub.set(|r| r.program = broken);
    let v = failed_update(&w, &svc).await;
    let msg = v["last_action"]["message"].as_str().unwrap();
    assert!(msg.contains("did not run here") && msg.contains("Python 3.10+ is required"), "{msg}");
}

#[tokio::test]
async fn bad_releases_and_redirects_elsewhere_are_refused() {
    let w = World::new().await;
    let svc = w.service(UpdateMode::Managed);
    let (app, login) = admin_app(&svc);

    // a version that could name a path
    w.stub.set(|r| r.version = "../../../bin".into());
    let (st, v) = as_admin(&app, &login, "POST", "/api/settings/yt-dlp/check").await;
    assert_eq!((st, code(&v)), (StatusCode::BAD_GATEWAY, "bad_gateway"), "{v}");
    let v = failed_update(&w, &svc).await;
    assert!(v["last_check"]["error"].as_str().unwrap().contains("version this server does not accept"), "{v}");
    assert!(w.stub.hits().iter().all(|h| h == "latest"), "nothing downloaded: {:?}", w.stub.hits());

    // a redirect to a host that is not GitHub's (here: the same stub under another name)
    w.publish(NEW);
    let elsewhere = w.base.replace("127.0.0.1", "localhost");
    w.stub.set(|r| r.redirect = Some(format!("{elsewhere}/latest")));
    let (st, v) = as_admin(&app, &login, "POST", "/api/settings/yt-dlp/check").await;
    assert_eq!(st, StatusCode::BAD_GATEWAY, "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("redirected somewhere that is not allowed"), "{v}");
    // the failed check is recorded, and the release seen before is kept
    let v = as_admin(&app, &login, "GET", "/api/settings/yt-dlp").await.1;
    assert!(v["last_check"]["error"].is_string(), "{v}");
}

#[tokio::test]
async fn at_most_five_redirects_are_followed() {
    let w = World::new().await;
    let svc = w.service(UpdateMode::Managed);
    let (app, login) = admin_app(&svc);
    // /latest -> /hop/4 -> ... -> /hop/0: five redirects, as docs/VIDEO_TOOLS.md allows
    w.stub.set(|r| r.redirect = Some(format!("{}/hop/4", w.base)));
    let (st, v) = as_admin(&app, &login, "POST", "/api/settings/yt-dlp/check").await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["latest"]["version"], NEW, "{v}");
    // six: refused
    w.stub.set(|r| r.redirect = Some(format!("{}/hop/5", w.base)));
    let (st, v) = as_admin(&app, &login, "POST", "/api/settings/yt-dlp/check").await;
    assert_eq!((st, code(&v)), (StatusCode::BAD_GATEWAY, "bad_gateway"), "{v}");
    let last_hops = |hits: Vec<String>| hits.iter().filter(|h| *h == "hop 0").count();
    assert_eq!(last_hops(w.stub.hits()), 1, "the sixth redirect is not followed: {:?}", w.stub.hits());
}

#[tokio::test]
async fn a_data_directory_that_cannot_be_written_is_reported() {
    let w = World::new().await;
    // in place of the tools directory, a file: nothing can be created below it (as root too)
    std::fs::create_dir_all(w.data.path().join("tools")).unwrap();
    std::fs::write(w.tools(), "not a directory").unwrap();
    let svc = w.service(UpdateMode::Managed);
    let (app, login) = admin_app(&svc);
    // the check is shown although state.json cannot be written
    let (st, v) = as_admin(&app, &login, "POST", "/api/settings/yt-dlp/check").await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((v["latest"]["version"].as_str(), v["update_available"].as_bool()), (Some(NEW), Some(true)), "{v}");
    // and so is the failed update, with the copy in use unchanged
    let (st, v) = as_admin(&app, &login, "POST", "/api/settings/yt-dlp/update").await;
    assert_eq!(st, StatusCode::ACCEPTED, "{v}");
    let v = settle(&app, &login).await;
    assert_eq!(v["last_action"]["ok"], false, "{v}");
    assert!(v["last_action"]["message"].as_str().unwrap().contains("the yt-dlp in use was not changed: cannot create"), "{v}");
    assert_eq!((v["active"]["source"].as_str(), v["active"]["version"].as_str()), (Some("bundled"), Some(BUNDLED)), "{v}");
    assert_eq!(std::fs::read_to_string(w.tools()).unwrap(), "not a directory");
    let _ = draft_video(&svc).await;
    assert_eq!(w.ran(), vec!["bundled"]);
}

#[tokio::test]
async fn a_program_over_the_size_cap_is_refused() {
    let w = World::new().await;
    let big = vec![b'#'; simmer::ytdlp::PROGRAM_MAX as usize + 1];
    w.stub.set(|r| r.program = big);
    let svc = w.service(UpdateMode::Managed);
    let v = failed_update(&w, &svc).await;
    assert!(v["last_action"]["message"].as_str().unwrap().contains("larger than"), "{v}");
}

// ----- one at a time, and videos read meanwhile ---------------------------------------------

#[tokio::test]
async fn one_update_at_a_time_and_a_video_read_meanwhile_keeps_working() {
    let w = World::new().await;
    w.stub.set(|r| r.delay = Duration::from_millis(800));
    let svc = w.service(UpdateMode::Managed);
    let (app, login) = admin_app(&svc);
    let (st, _) = as_admin(&app, &login, "POST", "/api/settings/yt-dlp/update").await;
    assert_eq!(st, StatusCode::ACCEPTED);
    // a second update and a restore while it runs: 409
    let (st, v) = as_admin(&app, &login, "POST", "/api/settings/yt-dlp/update").await;
    assert_eq!((st, code(&v)), (StatusCode::CONFLICT, "conflict"), "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("already running"), "{v}");
    let (st, _) = as_admin(&app, &login, "POST", "/api/settings/yt-dlp/restore").await;
    assert_eq!(st, StatusCode::CONFLICT);
    let v = as_admin(&app, &login, "GET", "/api/settings/yt-dlp").await.1;
    assert_eq!((v["job"]["state"].as_str(), v["can_update"].as_bool()), (Some("running"), Some(false)), "{v}");
    assert!(v["job"]["step"].is_string(), "{v}");
    // a video read during the update uses the copy in use
    let _ = draft_video(&svc).await;
    assert_eq!(w.ran(), vec!["bundled"]);
    let v = settle(&app, &login).await;
    assert_eq!(v["active"]["version"], NEW, "{v}");
    assert_eq!(w.stub.hits().iter().filter(|h| h.ends_with("/yt-dlp")).count(), 1);
}

#[tokio::test]
async fn a_held_lease_keeps_the_old_copy_on_disk() {
    let w = World::new().await;
    let svc = w.service(UpdateMode::Managed);
    let (app, login) = admin_app(&svc);
    as_admin(&app, &login, "POST", "/api/settings/yt-dlp/update").await;
    settle(&app, &login).await;
    // a run of NEW is in flight while two more updates happen
    let lease = svc.ytdlp.lease(&w.bundled).await;
    assert!(lease.path.ends_with(format!("versions/{NEW}/yt-dlp")), "{}", lease.path.display());
    for v in ["2027.01.10", "2027.02.01"] {
        w.publish(v);
        as_admin(&app, &login, "POST", "/api/settings/yt-dlp/update").await;
        let s = settle(&app, &login).await;
        assert_eq!(s["active"]["version"], v, "{s}");
    }
    assert!(lease.path.is_file(), "the copy a run uses is not removed under it");
    drop(lease);
    // removed by the next update that finds no run in flight
    w.publish("2027.03.01");
    as_admin(&app, &login, "POST", "/api/settings/yt-dlp/update").await;
    settle(&app, &login).await;
    assert!(!w.tools().join("versions").join(NEW).exists());
}

// ----- the copy on disk, restart, external ---------------------------------------------------

#[tokio::test]
async fn a_copy_changed_on_disk_is_not_run_after_a_restart() {
    let w = World::new().await;
    let svc = w.service(UpdateMode::Managed);
    let (app, login) = admin_app(&svc);
    as_admin(&app, &login, "POST", "/api/settings/yt-dlp/update").await;
    settle(&app, &login).await;
    let program = w.tools().join("versions").join(NEW).join("yt-dlp");
    write_program(&program, &program_text(NEW, "tampered", &w.marker));

    let again = w.service(UpdateMode::Managed);
    let (app2, login2) = admin_app(&again);
    let v = as_admin(&app2, &login2, "GET", "/api/settings/yt-dlp").await.1;
    assert_eq!(v["active"]["source"], "bundled", "{v}");
    assert!(v["problem"].as_str().unwrap().contains("was changed on disk"), "{v}");
    let _ = draft_video(&again).await;
    assert_eq!(w.ran(), vec!["bundled"], "the changed copy is never run");
    // an update repairs it
    as_admin(&app2, &login2, "POST", "/api/settings/yt-dlp/update").await;
    let v = settle(&app2, &login2).await;
    assert_eq!((v["active"]["source"].as_str(), v["problem"].is_null()), (Some("managed"), true), "{v}");
    let _ = draft_video(&again).await;
    assert_eq!(w.ran().last().unwrap(), &format!("managed {NEW}"));
}

#[tokio::test]
async fn an_unreadable_state_file_falls_back_to_the_bundled_program() {
    let w = World::new().await;
    std::fs::create_dir_all(w.tools()).unwrap();
    std::fs::write(w.tools().join("state.json"), "{ not json").unwrap();
    let svc = w.service(UpdateMode::Managed);
    let (app, login) = admin_app(&svc);
    let v = as_admin(&app, &login, "GET", "/api/settings/yt-dlp").await.1;
    assert_eq!(v["active"]["source"], "bundled");
    assert!(v["problem"].as_str().unwrap().contains("could not be read"), "{v}");
    // a state that names a path instead of a version is not read either
    std::fs::write(w.tools().join("state.json"), r#"{"format":1,"active":"../../../bin/sh","previous":null}"#).unwrap();
    let svc = w.service(UpdateMode::Managed);
    let _ = draft_video(&svc).await;
    assert_eq!(w.ran(), vec!["bundled"]);
}

#[tokio::test]
async fn a_newer_bundled_program_wins_over_an_older_managed_copy() {
    let w = World::new().await;
    let svc = w.service(UpdateMode::Managed);
    let (app, login) = admin_app(&svc);
    as_admin(&app, &login, "POST", "/api/settings/yt-dlp/update").await;
    settle(&app, &login).await;
    // a new image brings a newer bundled yt-dlp
    write_program(&w.bundled, &program_text("2027.06.01", "bundled", &w.marker));
    let again = w.service(UpdateMode::Managed);
    let (app2, login2) = admin_app(&again);
    let v = as_admin(&app2, &login2, "GET", "/api/settings/yt-dlp").await.1;
    assert_eq!((v["active"]["source"].as_str(), v["active"]["version"].as_str()), (Some("bundled"), Some("2027.06.01")), "{v}");
    assert!(v["note"].as_str().unwrap().contains("newer than the installed copy"), "{v}");
    let _ = draft_video(&again).await;
    assert_eq!(w.ran(), vec!["bundled"]);
}

#[tokio::test]
async fn externally_managed_checks_but_never_installs() {
    let w = World::new().await;
    let svc = w.service(UpdateMode::External);
    let (app, login) = admin_app(&svc);
    let (st, v) = as_admin(&app, &login, "POST", "/api/settings/yt-dlp/check").await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((v["mode"].as_str(), v["latest"]["version"].as_str(), v["update_available"].as_bool()), (Some("external"), Some(NEW), Some(true)));
    assert_eq!((v["can_update"].as_bool(), v["can_restore"].as_bool()), (Some(false), Some(false)));
    for p in ["/api/settings/yt-dlp/update", "/api/settings/yt-dlp/restore"] {
        let (st, v) = as_admin(&app, &login, "POST", p).await;
        assert_eq!((st, code(&v)), (StatusCode::CONFLICT, "conflict"), "{p}: {v}");
        assert!(v["error"]["message"].as_str().unwrap().contains("managed outside Simmer"), "{v}");
    }
    assert!(!w.tools().join("versions").exists());
    assert!(w.stub.hits().iter().all(|h| h == "latest"));

    // a managed copy installed before the switch to external is not used
    let managed = w.service(UpdateMode::Managed);
    let (app, login) = admin_app(&managed);
    as_admin(&app, &login, "POST", "/api/settings/yt-dlp/update").await;
    settle(&app, &login).await;
    let ext = w.service(UpdateMode::External);
    let _ = draft_video(&ext).await;
    assert_eq!(w.ran(), vec!["bundled"]);
}

#[tokio::test]
async fn no_update_while_video_links_are_off() {
    let w = World::new().await;
    let mut svc = w.service(UpdateMode::Managed);
    let mut cfg = (*svc.cfg).clone();
    cfg.drafts.video_ytdlp = None;
    svc.cfg = Arc::new(cfg);
    let (app, login) = admin_app(&svc);
    let v = as_admin(&app, &login, "GET", "/api/settings/yt-dlp").await.1;
    assert_eq!((v["enabled"].as_bool(), v["can_update"].as_bool(), &v["active"]), (Some(false), Some(false), &Value::Null), "{v}");
    let (st, v) = as_admin(&app, &login, "POST", "/api/settings/yt-dlp/update").await;
    assert_eq!((st, code(&v)), (StatusCode::CONFLICT, "conflict"), "{v}");
    assert!(w.stub.hits().is_empty());
}

#[tokio::test]
async fn restore_without_a_previous_copy_is_409() {
    let w = World::new().await;
    let svc = w.service(UpdateMode::Managed);
    let (app, login) = admin_app(&svc);
    let (st, v) = as_admin(&app, &login, "POST", "/api/settings/yt-dlp/restore").await;
    assert_eq!((st, code(&v)), (StatusCode::CONFLICT, "conflict"), "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("no previous version"), "{v}");
}

#[tokio::test]
async fn update_after_image_upgrade_restores_the_copy_that_was_in_use() {
    let w = World::new().await;
    let svc = w.service(UpdateMode::Managed);
    let (app, login) = admin_app(&svc);
    as_admin(&app, &login, "POST", "/api/settings/yt-dlp/update").await;
    settle(&app, &login).await;
    write_program(&w.bundled, &program_text(NEWER, "new bundled", &w.marker));
    let again = w.service(UpdateMode::Managed);
    let (app, login) = admin_app(&again);
    w.publish("2027.02.01");
    as_admin(&app, &login, "POST", "/api/settings/yt-dlp/update").await;
    let v = settle(&app, &login).await;
    assert_eq!(v["previous"]["source"], "bundled", "{v}");
    assert_eq!(v["previous"]["version"], NEWER, "{v}");
    let (st, v) = as_admin(&app, &login, "POST", "/api/settings/yt-dlp/restore").await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["active"]["version"], NEWER, "{v}");
}

#[tokio::test]
async fn restoring_a_copy_older_than_the_bundled_one_says_the_bundled_one_stays_in_use() {
    let w = World::new().await;
    let svc = w.service(UpdateMode::Managed);
    let (app, login) = admin_app(&svc);
    as_admin(&app, &login, "POST", "/api/settings/yt-dlp/update").await;
    settle(&app, &login).await;
    // a new image: the bundled program is newer than the installed copy, which stays active
    write_program(&w.bundled, &program_text(NEWER, "new bundled", &w.marker));
    let again = w.service(UpdateMode::Managed);
    let (app, login) = admin_app(&again);
    let (st, v) = as_admin(&app, &login, "POST", "/api/settings/yt-dlp/restore").await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["last_action"]["message"], "Restored the bundled yt-dlp; it is used from now on.", "{v}");
    assert_eq!((v["previous"]["source"].as_str(), v["previous"]["version"].as_str()), (Some("managed"), Some(NEW)), "{v}");
    // back to the installed copy: restored, but the newer bundled program is still what runs
    let (st, v) = as_admin(&app, &login, "POST", "/api/settings/yt-dlp/restore").await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((v["active"]["source"].as_str(), v["active"]["version"].as_str()), (Some("bundled"), Some(NEWER)), "{v}");
    assert_eq!(v["last_action"]["message"], json!(format!("Restored yt-dlp {NEW}, but the bundled yt-dlp ({NEWER}) is newer, so the bundled one is still used.")), "{v}");
    let _ = draft_video(&again).await;
    assert_eq!(w.ran().last().unwrap(), "new bundled");
}

// ----- a second process on the same data directory (`simmer mcp-stdio`) -----------------------

/// A manager of its own on the world's data directory, as a second process has.
fn process(w: &World) -> Arc<YtdlpManager> {
    let m = Arc::new(YtdlpManager::open(w.data.path(), UpdateMode::Managed));
    m.set_upstream(Upstream::for_tests(&w.base).with_release_key(&release_key()));
    m
}

/// Run an update on `m` and wait for it; the status after it.
async fn update_on(m: &Arc<YtdlpManager>, w: &World) -> Value {
    m.start_update(Some(w.bundled.clone()), Some("boss".into())).unwrap();
    for _ in 0..200 {
        let v = m.status(Some(&w.bundled)).await;
        if v["job"]["state"] == "idle" {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the update did not end");
}

#[tokio::test]
async fn a_second_process_follows_updates_and_keeps_its_copy_while_it_runs() {
    let w = World::new().await;
    let server = process(&w);
    let stdio = process(&w);
    // the bundled program: no lock file, nothing written
    let lease = stdio.lease(&w.bundled).await;
    assert_eq!(lease.source, Selection::Bundled);
    drop(lease);
    assert!(!w.tools().exists());

    let v = update_on(&server, &w).await;
    assert_eq!(v["active"]["version"], NEW, "{v}");
    // the stdio process uses the new copy without a restart
    let lease = stdio.lease(&w.bundled).await;
    assert_eq!(lease.source, Selection::Managed(NEW.into()));
    // two more updates: NEW is neither active nor previous, and would be removed
    for v in [NEWER, "2027.02.01"] {
        w.publish(v);
        let s = update_on(&server, &w).await;
        assert_eq!(s["active"]["version"], v, "{s}");
    }
    assert!(lease.path.is_file(), "the copy the other process runs is not removed under it");
    // and its next run follows the latest update (it used to fall back to the bundled program)
    assert_eq!(stdio.lease(&w.bundled).await.source, Selection::Managed("2027.02.01".into()));
    drop(lease);
    // removed by the next update that finds no run in flight in either process
    w.publish("2027.03.01");
    update_on(&server, &w).await;
    assert!(!w.tools().join("versions").join(NEW).exists());
    assert!(w.tools().join(".lock").is_file(), "the lock file stays");
}

#[tokio::test]
async fn a_broken_copy_is_not_replaced_while_another_process_runs_it() {
    let w = World::new().await;
    let server = process(&w);
    update_on(&server, &w).await;
    let reader = process(&w);
    let lease = reader.lease(&w.bundled).await;
    assert_eq!(lease.source, Selection::Managed(NEW.into()));
    // the copy is changed on disk; a restarted server refuses it and installs it again
    let program = w.tools().join("versions").join(NEW).join("yt-dlp");
    write_program(&program, &program_text(NEW, "tampered", &w.marker));
    let repair = process(&w);
    let v = update_on(&repair, &w).await;
    assert_eq!(v["last_action"]["ok"], false, "{v}");
    let msg = v["last_action"]["message"].as_str().unwrap();
    assert!(msg.contains("was not changed") && msg.contains("a video is being read right now; try again"), "{msg}");
    assert!(std::fs::read_to_string(&program).unwrap().contains("tampered"), "not removed under the run");
    let left: Vec<String> = std::fs::read_dir(w.tools()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).filter(|n| n.starts_with("staging-")).collect();
    assert!(left.is_empty(), "{left:?}");
    // once the run is over, the update replaces it
    drop(lease);
    let v = update_on(&repair, &w).await;
    assert_eq!((v["last_action"]["ok"].as_bool(), v["active"]["source"].as_str(), v["problem"].is_null()), (Some(true), Some("managed"), true), "{v}");
    assert!(!std::fs::read_to_string(&program).unwrap().contains("tampered"));
}

// ----- the scheduled check (drafts.video_ytdlp_check) -------------------------------------------

/// A scheduler that starts at once and looks often, so a test waits milliseconds, not a day.
fn fast() -> ScheduleTiming {
    ScheduleTiming { start_delay: Duration::ZERO, jitter: Duration::ZERO, tick: Duration::from_millis(20) }
}

/// Video links available: the program is set (by [`World::service`]) and AI drafts are on.
fn video_on(every: CheckEvery) -> impl FnOnce(&mut Config) {
    move |c| {
        c.llm_model = "test-model".into();
        c.drafts.video_ytdlp_check = every;
    }
}

/// The service as a serving process runs it: with its background work, the scheduler included.
fn serving(svc: &AppService) -> Live {
    svc.ytdlp.set_schedule_timing(fast());
    let live = Live::new(svc.clone());
    simmer::server::background(&live, false);
    live
}

/// Wait until the release stub was asked `n` times (at most two seconds).
async fn asked(w: &World, n: usize) {
    for _ in 0..100 {
        if w.stub.hits().len() >= n {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the release was asked {} times, not {n}", w.stub.hits().len());
}

/// Give a scheduler that should not check time to do so anyway.
async fn quiet_period() {
    tokio::time::sleep(Duration::from_millis(300)).await;
}

#[tokio::test]
async fn the_scheduled_check_is_off_by_default_and_asks_nobody() {
    let w = World::new().await;
    // video links on, nothing said about the schedule
    let svc = w.service_with(UpdateMode::Managed, |c| c.llm_model = "test-model".into());
    assert_eq!(svc.cfg.drafts.video_ytdlp_check, CheckEvery::Off, "the default is off");
    let _live = serving(&svc);
    assert!(svc.ytdlp.schedule_start().is_some(), "the serving process runs the scheduler");
    quiet_period().await;
    assert!(w.stub.hits().is_empty(), "nobody was asked: {:?}", w.stub.hits());
    assert!(!w.tools().exists(), "nothing was written");
    // the section says so, and opening it or a page asks nobody either
    let (app, login) = admin_app(&svc);
    let v = as_admin(&app, &login, "GET", "/api/settings/yt-dlp").await.1;
    assert_eq!(v["schedule"], json!({ "every": "off", "scheduler": true, "next_at": null }), "{v}");
    let me = as_admin(&app, &login, "GET", "/api/me").await.1;
    assert_eq!(me["ytdlp_update"], Value::Null, "{me}");
    quiet_period().await;
    assert!(w.stub.hits().is_empty(), "{:?}", w.stub.hits());
}

#[tokio::test]
async fn only_the_serving_process_schedules_and_a_check_is_due_from_the_last_one() {
    let w = World::new().await;
    let svc = w.service_with(UpdateMode::Managed, video_on(CheckEvery::Daily));
    svc.ytdlp.set_schedule_timing(fast());
    // a service as `simmer mcp-stdio` and the other commands build it: no scheduler
    quiet_period().await;
    assert!(w.stub.hits().is_empty(), "{:?}", w.stub.hits());
    assert!(svc.ytdlp.schedule_start().is_none());
    let (app, login) = admin_app(&svc);
    let v = as_admin(&app, &login, "GET", "/api/settings/yt-dlp").await.1;
    assert_eq!(v["schedule"], json!({ "every": "daily", "scheduler": false, "next_at": null }), "{v}");

    // the serving process: one check, recorded as the schedule's, nothing downloaded
    let _live = serving(&svc);
    asked(&w, 1).await;
    quiet_period().await;
    assert_eq!(w.stub.hits(), vec!["latest"], "one check, and not again before a day has passed");
    let v = as_admin(&app, &login, "GET", "/api/settings/yt-dlp").await.1;
    assert_eq!((v["last_check"]["by"].as_str(), v["latest"]["version"].as_str(), v["update_available"].as_bool()), (Some("schedule"), Some(NEW), Some(true)), "{v}");
    assert_eq!((v["active"]["source"].as_str(), v["active"]["version"].as_str()), (Some("bundled"), Some(BUNDLED)), "nothing installed: {v}");
    assert!(!w.tools().join("versions").exists(), "nothing downloaded");
    // the next one is due a day after the last check
    let at = chrono::DateTime::parse_from_rfc3339(v["last_check"]["at"].as_str().unwrap()).unwrap();
    let next = chrono::DateTime::parse_from_rfc3339(v["schedule"]["next_at"].as_str().unwrap()).unwrap();
    assert_eq!(next - at, chrono::Duration::days(1), "{v}");

    // a restart: the recorded check counts, so no new one
    let again = w.service_with(UpdateMode::Managed, video_on(CheckEvery::Daily));
    let _live2 = serving(&again);
    quiet_period().await;
    assert_eq!(w.stub.hits().len(), 1, "{:?}", w.stub.hits());

    // the timing itself, without waiting: due one interval after the last check
    let now = chrono::Utc::now();
    let base = Some(w.bundled.as_path());
    assert!(again.ytdlp.scheduled_tick(CheckEvery::Daily, base, now + chrono::Duration::hours(23)).await.is_none());
    assert!(again.ytdlp.scheduled_tick(CheckEvery::Weekly, base, now + chrono::Duration::days(6)).await.is_none());
    assert!(again.ytdlp.scheduled_tick(CheckEvery::Off, base, now + chrono::Duration::days(60)).await.is_none());
    assert!(again.ytdlp.scheduled_tick(CheckEvery::Daily, base, now + chrono::Duration::hours(25)).await.unwrap().is_ok());
    assert_eq!(w.stub.hits().len(), 2);
}

#[tokio::test]
async fn no_scheduled_check_while_video_links_are_off() {
    let w = World::new().await;
    // no program
    let svc = w.service_with(UpdateMode::Managed, |c| {
        video_on(CheckEvery::Daily)(c);
        c.drafts.video_ytdlp = None;
    });
    let _live = serving(&svc);
    // a program, but AI drafts are not available (no model)
    let svc2 = w.service_with(UpdateMode::External, |c| c.drafts.video_ytdlp_check = CheckEvery::Daily);
    let _live2 = serving(&svc2);
    quiet_period().await;
    assert!(w.stub.hits().is_empty(), "{:?}", w.stub.hits());
    let (app, login) = admin_app(&svc2);
    let v = as_admin(&app, &login, "GET", "/api/settings/yt-dlp").await.1;
    assert_eq!(v["schedule"]["next_at"], Value::Null, "{v}");
}

#[tokio::test]
async fn a_setting_change_applies_without_a_restart() {
    let w = World::new().await;
    let svc = w.service_with(UpdateMode::External, video_on(CheckEvery::Off));
    let live = serving(&svc);
    quiet_period().await;
    assert!(w.stub.hits().is_empty());
    // off to weekly: the next tick checks (the external mode checks too, and only tells)
    let mut cfg = (*live.cfg()).clone();
    cfg.drafts.video_ytdlp_check = CheckEvery::Weekly;
    live.apply(cfg.clone());
    asked(&w, 1).await;
    // what the section shows, with the settings of this moment (each request takes the current ones)
    let shown = || async {
        let (app, login) = admin_app(&live.current());
        as_admin(&app, &login, "GET", "/api/settings/yt-dlp").await.1
    };
    let v = shown().await;
    assert_eq!((v["mode"].as_str(), v["last_check"]["by"].as_str(), v["schedule"]["every"].as_str()), (Some("external"), Some("schedule"), Some("weekly")), "{v}");
    let weekly = chrono::DateTime::parse_from_rfc3339(v["schedule"]["next_at"].as_str().unwrap()).unwrap();
    // weekly to daily: due earlier, without a restart
    cfg.drafts.video_ytdlp_check = CheckEvery::Daily;
    live.apply(cfg.clone());
    let v = shown().await;
    let daily = chrono::DateTime::parse_from_rfc3339(v["schedule"]["next_at"].as_str().unwrap()).unwrap();
    assert_eq!(weekly - daily, chrono::Duration::days(6), "{v}");
    // back to off: no next check
    cfg.drafts.video_ytdlp_check = CheckEvery::Off;
    live.apply(cfg);
    let v = shown().await;
    assert_eq!((v["schedule"]["every"].as_str(), &v["schedule"]["next_at"]), (Some("off"), &Value::Null), "{v}");
    assert_eq!(w.stub.hits().len(), 1);
}

#[tokio::test]
async fn switching_to_off_stops_a_check_that_was_coming() {
    let w = World::new().await;
    let svc = w.service_with(UpdateMode::Managed, video_on(CheckEvery::Weekly));
    // the first check would be due after the start delay
    svc.ytdlp.set_schedule_timing(ScheduleTiming { start_delay: Duration::from_millis(400), ..fast() });
    let live = Live::new(svc.clone());
    simmer::server::background(&live, false);
    let mut cfg = (*live.cfg()).clone();
    cfg.drafts.video_ytdlp_check = CheckEvery::Off;
    live.apply(cfg);
    tokio::time::sleep(Duration::from_millis(800)).await;
    assert!(w.stub.hits().is_empty(), "{:?}", w.stub.hits());
}

#[tokio::test]
async fn a_failed_scheduled_check_is_quiet_and_waits_the_usual_interval() {
    let w = World::new().await;
    let svc = w.service_with(UpdateMode::Managed, video_on(CheckEvery::Daily));
    svc.ytdlp.set_schedule_timing(fast());
    // GitHub cannot be reached
    svc.ytdlp.set_upstream(Upstream::for_tests("http://127.0.0.1:1"));
    let now = chrono::Utc::now();
    svc.ytdlp.start_schedule(now);
    let base = Some(w.bundled.as_path());
    let r = svc.ytdlp.scheduled_tick(CheckEvery::Daily, base, now).await.expect("due at once");
    assert!(r.is_err());
    let (app, login) = admin_app(&svc);
    let v = as_admin(&app, &login, "GET", "/api/settings/yt-dlp").await.1;
    assert_eq!(v["last_check"]["by"], "schedule", "{v}");
    assert!(v["last_check"]["error"].as_str().unwrap().contains("GitHub did not answer"), "{v}");
    // not tried again an hour later, but a day later
    assert!(svc.ytdlp.scheduled_tick(CheckEvery::Daily, base, now + chrono::Duration::hours(1)).await.is_none());
    assert!(svc.ytdlp.scheduled_tick(CheckEvery::Daily, base, now + chrono::Duration::hours(23)).await.is_none());
    assert!(svc.ytdlp.scheduled_tick(CheckEvery::Daily, base, now + chrono::Duration::hours(24) + chrono::Duration::minutes(1)).await.is_some());
    // a pressed check that fails is the administrator's: 502, recorded as theirs
    let (st, e) = as_admin(&app, &login, "POST", "/api/settings/yt-dlp/check").await;
    assert_eq!((st, code(&e)), (StatusCode::BAD_GATEWAY, "bad_gateway"), "{e}");
    let v = as_admin(&app, &login, "GET", "/api/settings/yt-dlp").await.1;
    assert_eq!(v["last_check"]["by"], "admin", "{v}");
}

#[tokio::test]
async fn no_scheduled_check_while_an_update_runs() {
    let w = World::new().await;
    w.stub.set(|r| r.delay = Duration::from_millis(600));
    let svc = w.service_with(UpdateMode::Managed, video_on(CheckEvery::Daily));
    let (app, login) = admin_app(&svc);
    let (st, _) = as_admin(&app, &login, "POST", "/api/settings/yt-dlp/update").await;
    assert_eq!(st, StatusCode::ACCEPTED);
    let now = chrono::Utc::now();
    svc.ytdlp.start_schedule(now - chrono::Duration::hours(1));
    // the update asked for the release itself; wait until it downloads
    for _ in 0..100 {
        if w.stub.hits().iter().any(|h| h.ends_with("/yt-dlp")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let before = w.stub.hits().len();
    assert!(svc.ytdlp.scheduled_tick(CheckEvery::Daily, Some(w.bundled.as_path()), now + chrono::Duration::days(2)).await.is_none());
    assert_eq!(w.stub.hits().len(), before, "{:?}", w.stub.hits());
    settle(&app, &login).await;
}

#[tokio::test]
async fn the_marker_on_settings_costs_no_request_and_runs_no_program() {
    let w = World::new().await;
    let tripwire = w.bin.path().join("version-asked");
    // a bundled program that leaves a trace whenever it is run, --version included
    write_program(&w.bundled, &format!("#!/bin/sh\necho x >> '{}'\n[ \"$1\" = --ignore-config ] && shift\n[ \"$1\" = --version ] && echo {BUNDLED} && exit 0\nexit 1\n", tripwire.display()));
    let svc = w.service(UpdateMode::Managed);
    let (app, login) = admin_app(&svc);
    let runs = || std::fs::read_to_string(&tripwire).unwrap_or_default().lines().count();
    // a check that ran no program (the scheduled check would have asked --version after it)
    svc.ytdlp.check().await.unwrap();
    let hits = w.stub.hits().len();
    let me = as_admin(&app, &login, "GET", "/api/me").await.1;
    assert_eq!(me["ytdlp_update"], Value::Null, "the version in use is not known without running it: {me}");
    assert_eq!(runs(), 0, "a page load ran nothing");
    // once the section has asked the program (remembered until the file changes)
    as_admin(&app, &login, "GET", "/api/settings/yt-dlp").await;
    let n = runs();
    assert!(n >= 1);
    for _ in 0..3 {
        let me = as_admin(&app, &login, "GET", "/api/me").await.1;
        assert_eq!(me["ytdlp_update"], NEW, "{me}");
    }
    assert_eq!(runs(), n, "page loads ran nothing");
    assert_eq!(w.stub.hits().len(), hits, "and asked nobody");
    // an ordinary user is told nothing
    let (user_svc, user) = session::offline(&svc, "alex", false);
    let me = call(&routes::app(user_svc), "GET", "/api/me", &user.headers()).await.1;
    assert!(me.get("ytdlp_update").is_none(), "{me}");
}

#[tokio::test]
async fn the_marker_is_back_after_a_restart_without_opening_the_section() {
    let w = World::new().await;
    // a check found a newer release; then the server is started again (schedule off)
    w.service(UpdateMode::Managed).ytdlp.check().await.unwrap();
    let hits = w.stub.hits().len();
    let svc = w.service(UpdateMode::Managed);
    let (app, login) = admin_app(&svc);
    let me = as_admin(&app, &login, "GET", "/api/me").await.1;
    assert_eq!(me["ytdlp_update"], Value::Null, "{me}");
    let _live = serving(&svc);
    for _ in 0..100 {
        if as_admin(&app, &login, "GET", "/api/me").await.1["ytdlp_update"] == NEW {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let me = as_admin(&app, &login, "GET", "/api/me").await.1;
    assert_eq!(me["ytdlp_update"], NEW, "{me}");
    assert_eq!(w.stub.hits().len(), hits, "and nobody was asked");
}

/// A newer yt-dlp does not help against YouTube's bot check, so that failure keeps its plain
/// words and gets no hint (docs/VIDEO_TOOLS.md).
#[tokio::test]
async fn youtubes_refusal_gets_no_hint_about_a_newer_yt_dlp() {
    let w = World::new().await;
    // the bundled program fails as usual until the file `refuse` exists, then as YouTube's bot check
    let refuse = w.bin.path().join("refuse");
    write_program(
        &w.bundled,
        &format!(
            "#!/bin/sh\n[ \"$1\" = --ignore-config ] && shift\nif [ \"$1\" = --version ]; then echo '{BUNDLED}'; exit 0; fi\nif [ -e '{}' ]; then echo \"ERROR: [youtube] Upd8Test001: Sign in to confirm you're not a bot.\" >&2; else echo 'ERROR: fake' >&2; fi\nexit 1\n",
            refuse.display()
        ),
    );
    let svc = w.service(UpdateMode::Managed);
    let (app, login) = admin_app(&svc);
    let (st, _) = as_admin(&app, &login, "POST", "/api/settings/yt-dlp/check").await;
    assert_eq!(st, StatusCode::OK);
    let (_, v) = draft_video(&svc).await;
    assert!(v["error"]["message"].as_str().unwrap().contains("A newer yt-dlp"), "the hint is known: {v}");
    std::fs::write(&refuse, "").unwrap();
    let (st, v) = draft_video(&svc).await;
    assert_eq!((st, code(&v)), (StatusCode::BAD_GATEWAY, "fetch_failed"), "{v}");
    assert_eq!(v["error"]["message"], simmer::draft::video::YOUTUBE_REFUSAL, "no hint");
}

#[tokio::test]
async fn a_failed_video_read_says_when_a_newer_yt_dlp_is_known() {
    let w = World::new().await;
    for (mode, says) in [
        (UpdateMode::Managed, format!("A newer yt-dlp ({NEW}) is available; an administrator can install it in Settings, Video import tools.")),
        (UpdateMode::External, format!("A newer yt-dlp ({NEW}) is available; it should be updated the way it was installed.")),
    ] {
        let data = tempfile::tempdir().unwrap();
        let svc = w.service_with(mode, |c| c.data_dir = data.path().to_path_buf());
        // nothing known: the message as before
        let (st, v) = draft_video(&svc).await;
        assert_eq!((st, code(&v)), (StatusCode::BAD_GATEWAY, "fetch_failed"), "{v}");
        assert!(!v["error"]["message"].as_str().unwrap().contains("newer yt-dlp"), "{v}");
        // after a check that found a newer release (pressed: the section knows the version in
        // use): one more sentence, and nobody asked now
        let (app, login) = admin_app(&svc);
        let (st, _) = as_admin(&app, &login, "POST", "/api/settings/yt-dlp/check").await;
        assert_eq!(st, StatusCode::OK);
        let ran = w.ran().len();
        let hits = w.stub.hits().len();
        let (st, v) = draft_video(&svc).await;
        assert_eq!((st, code(&v)), (StatusCode::BAD_GATEWAY, "fetch_failed"), "{v}");
        let msg = v["error"]["message"].as_str().unwrap();
        assert!(msg.starts_with("the video could not be read") && msg.ends_with(&says), "{msg}");
        assert_eq!(w.stub.hits().len(), hits, "GitHub is not asked when a video fails");
        assert_eq!(w.ran().len(), ran + 1, "only the video read ran yt-dlp");
    }
}
