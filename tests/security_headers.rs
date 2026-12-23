//! The security headers of the server's answers (src/security_headers.rs): the page's
//! `Content-Security-Policy`, `nosniff`, `Referrer-Policy` and frame protection on every
//! answer, the stricter policy of pictures kept, and `Cache-Control: no-store` on the two
//! answers that carry secrets. Through the shell, as `simmer serve` answers: setup mode first,
//! then the app after setup (SQLite in a temporary data directory, no network).

use std::collections::HashMap;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::Router;
use base64::Engine;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::config::load::Options;
use simmer::security_headers::{OTHER_CSP, PAGE_CSP};
use simmer::server::Shell;
use tower::ServiceExt;

const PASSWORD: &str = "correct horse battery";

/// One server at a time in this file: setup reads and writes process-wide state.
static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn call(app: &Router, method: &str, uri: &str, headers: &[(&str, &str)], body: Option<Value>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let mut b = Request::builder().method(method).uri(uri).header("host", "localhost:8080");
    if body.is_some() {
        b = b.header("content-type", "application/json");
    }
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let req = b.body(body.map(|v| Body::from(v.to_string())).unwrap_or_else(Body::empty)).unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (status, headers) = (resp.status(), resp.headers().clone());
    (status, headers, resp.into_body().collect().await.unwrap().to_bytes().to_vec())
}

fn get<'a>(h: &'a HeaderMap, name: &str) -> Option<&'a str> {
    h.get(name).map(|v| v.to_str().unwrap())
}

/// The headers every answer carries, and its policy.
#[track_caller]
fn assert_common(what: &str, h: &HeaderMap, csp: &str) {
    assert_eq!(get(h, "x-content-type-options"), Some("nosniff"), "{what}: nosniff");
    assert_eq!(get(h, "referrer-policy"), Some("same-origin"), "{what}: Referrer-Policy");
    assert_eq!(get(h, "x-frame-options"), Some("DENY"), "{what}: X-Frame-Options");
    assert_eq!(h.get_all("content-security-policy").iter().count(), 1, "{what}: one Content-Security-Policy");
    assert_eq!(get(h, "content-security-policy"), Some(csp), "{what}: Content-Security-Policy");
}

#[test]
fn the_page_policy_is_the_one_the_ui_tests_run_under() {
    let stub = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/ui/lib/stub-server.cjs")).unwrap();
    let line = stub.lines().find(|l| l.starts_with("const CSP = ")).expect("the CSP constant of the stub server");
    let value = line.trim_start_matches("const CSP = ").trim_end_matches(';').trim_matches('"');
    assert_eq!(value, PAGE_CSP, "tests/ui/lib/stub-server.cjs sends the policy the server sends");
    assert!(PAGE_CSP.contains("frame-ancestors 'none'") && OTHER_CSP.contains("frame-ancestors 'none'"));
    assert!(OTHER_CSP.starts_with("default-src 'none'"));
}

#[tokio::test]
async fn every_answer_carries_the_security_headers_in_setup_mode_and_after() {
    let _one = ONE.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let opts = Options { data_dir: Some(dir.path().join("data")), config: None };
    let shell = Shell::new();
    let app = shell.router();

    // still starting: the shell's own 503
    let (s, h, _) = call(&app, "GET", "/", &[], None).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
    assert_common("starting", &h, OTHER_CSP);

    // setup mode: the page, its 304, an asset, the setup API and a refused route
    let state = shell.enter_setup(opts, HashMap::new()).unwrap();
    let (s, h, _) = call(&app, "GET", "/", &[], None).await;
    assert_eq!(s, 200);
    assert_common("setup page", &h, PAGE_CSP);
    let etag = get(&h, "etag").unwrap().to_string();
    let (s, h, _) = call(&app, "GET", "/", &[("if-none-match", &etag)], None).await;
    assert_eq!(s, StatusCode::NOT_MODIFIED);
    assert_common("setup page, 304", &h, PAGE_CSP);
    let (s, h, _) = call(&app, "GET", "/sw.js", &[], None).await;
    assert_eq!(s, 200);
    assert_common("setup worker", &h, PAGE_CSP);
    let (s, h, _) = call(&app, "GET", "/api/setup/state", &[], None).await;
    assert_eq!(s, 200);
    assert_common("setup state", &h, OTHER_CSP);
    let (s, h, _) = call(&app, "GET", "/api/recipes", &[], None).await;
    assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
    assert_common("setup required", &h, OTHER_CSP);

    let code = state.code().unwrap();
    let (s, _, b) = call(&app, "POST", "/api/setup/finish", &[("x-setup-code", &code)], Some(json!({ "admin_password": PASSWORD, "set": {} }))).await;
    assert_eq!(s, 200, "setup: {}", String::from_utf8_lossy(&b));

    // normal operation
    let (s, h, b) = call(&app, "POST", "/api/login", &[], Some(json!({ "uid": "admin", "password": PASSWORD }))).await;
    assert_eq!(s, 200);
    assert_common("login", &h, OTHER_CSP);
    let cookie = get(&h, "set-cookie").unwrap().split(';').next().unwrap().to_string();
    let csrf = serde_json::from_slice::<Value>(&b).unwrap()["csrf"].as_str().unwrap().to_string();
    let admin: [(&str, &str); 2] = [("cookie", &cookie), ("x-csrf-token", &csrf)];

    let (s, h, _) = call(&app, "GET", "/", &[], None).await;
    assert_eq!(s, 200);
    assert_eq!(get(&h, "content-type"), Some("text/html; charset=utf-8"));
    assert_common("page", &h, PAGE_CSP);
    let etag = get(&h, "etag").unwrap().to_string();
    let (s, h, _) = call(&app, "GET", "/", &[("if-none-match", &etag), ("accept-encoding", "identity")], None).await;
    assert_eq!(s, StatusCode::NOT_MODIFIED);
    assert_common("page, 304", &h, PAGE_CSP);
    let (s, h, _) = call(&app, "GET", "/", &[("accept-encoding", "br, gzip")], None).await;
    assert_eq!(s, 200);
    assert_common("page, compressed", &h, PAGE_CSP);
    let (s, h, _) = call(&app, "GET", "/sw.js", &[], None).await;
    assert_eq!(s, 200);
    assert_common("worker", &h, PAGE_CSP);
    let (s, h, _) = call(&app, "GET", "/assets/manifest.json", &[], None).await;
    assert_eq!(s, 200);
    assert_common("asset", &h, OTHER_CSP);

    let (s, h, _) = call(&app, "GET", "/api/recipes", &[], None).await;
    assert_eq!(s, 200);
    assert_common("API answer", &h, OTHER_CSP);
    let (s, h, _) = call(&app, "GET", "/api/no-such-route", &[], None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_common("404", &h, OTHER_CSP);
    let (s, h, _) = call(&app, "GET", "/no/such/page", &[], None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_common("404 outside the API", &h, OTHER_CSP);
    let (s, h, _) = call(&app, "POST", "/api/recipes", &[], Some(json!({}))).await;
    assert!(s.is_client_error(), "{s}");
    assert_common("refused change", &h, OTHER_CSP);

    // a picture keeps its own, stricter policy: on the picture, its 304 and an unknown picture
    let jpg = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/images/a.jpg")).unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode(&jpg);
    let (s, _, b) = call(&app, "POST", "/api/images", &admin, Some(json!({ "media_type": "image/jpeg", "data": data }))).await;
    assert!(s == StatusCode::CREATED || s == StatusCode::OK, "{s} {}", String::from_utf8_lossy(&b));
    let path = serde_json::from_slice::<Value>(&b).unwrap()["path"].as_str().unwrap().to_string();
    let (s, h, _) = call(&app, "GET", &format!("/{path}"), &admin, None).await;
    assert_eq!(s, 200);
    assert_common("picture", &h, "default-src 'none'");
    let etag = get(&h, "etag").unwrap().to_string();
    let (s, h, _) = call(&app, "GET", &format!("/{path}"), &[admin[0], admin[1], ("if-none-match", &etag)], None).await;
    assert_eq!(s, StatusCode::NOT_MODIFIED);
    assert_common("picture, 304", &h, "default-src 'none'");
    let (s, h, _) = call(&app, "GET", &format!("/images/00/{}.jpg", "0".repeat(64)), &admin, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_common("unknown picture", &h, "default-src 'none'");

    // the answers that carry secrets are never stored
    for uri in ["/api/mcp/connection", "/api/settings"] {
        let (s, h, b) = call(&app, "GET", uri, &admin, None).await;
        assert_eq!(s, 200, "{uri}: {}", String::from_utf8_lossy(&b));
        assert_common(uri, &h, OTHER_CSP);
        assert_eq!(get(&h, "cache-control"), Some("no-store"), "{uri}");
        assert!(get(&h, "etag").is_none(), "{uri}: no conditional GET");
    }
    let (s, h, b) = call(&app, "POST", "/api/mcp/token", &admin, Some(json!({}))).await;
    assert_eq!(s, 200, "{}", String::from_utf8_lossy(&b));
    assert!(serde_json::from_slice::<Value>(&b).unwrap()["token"].is_string());
    assert_common("token made", &h, OTHER_CSP);
    let (s, h, b) = call(&app, "GET", "/api/mcp/connection", &admin, None).await;
    assert_eq!(s, 200);
    assert!(serde_json::from_slice::<Value>(&b).unwrap()["token"].is_string(), "the answer carries the token");
    assert_eq!(get(&h, "cache-control"), Some("no-store"));
}

// ----- server.frame_origins: the sites that may show the page in a frame -------------------------

/// The configuration loaded from this file and these variables, in an empty data directory.
fn loaded(config: &str, vars: &[(&str, &str)]) -> anyhow::Result<simmer::config::Loaded> {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.toml"), config).unwrap();
    let mut env: HashMap<String, String> = vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    env.insert("DATABASE_URL".into(), "postgres://simmer:pw@db.example.org/simmer".into());
    simmer::config::load_from(&Options { data_dir: Some(dir.path().to_path_buf()), config: None }, &env)
}

/// Every kind of entry that may not be a frame origin, with a word the refusal must say.
const BAD_FRAME_ORIGINS: &[(&str, &str)] = &[
    ("dashboard.example.org", "https:// or http://"),
    ("ftp://dashboard.example.org", "https:// or http://"),
    ("https://", "host name"),
    ("https://dash.example.org/lovelace", "no path"),
    ("https://dash.example.org?x=1", "no path"),
    ("https://dash.example.org#top", "no path"),
    ("https://me@dash.example.org", "user info"),
    ("https://*.example.org", "`*`"),
    ("*", "https:// or http://"),
    ("'self'", "https:// or http://"),
    ("'none'", "https:// or http://"),
    ("https://'none'", "host name"),
    ("https://dash.example.org;", "host name"),
    ("https://dash\"example.org", "host name"),
    ("https://dash.example.org:0", "port"),
    ("https://dash.example.org:99999", "port"),
    ("https://dash.example.org:80a", "port"),
    ("https://dash..example.org", "host name"),
    ("https://-dash.example.org", "host name"),
    ("https://[fe80::1", "IPv6"),
    ("https://dash.example.org:", "port"),
];

#[test]
fn frame_origins_are_checked_and_normalised_when_the_settings_are_loaded() {
    let fo = |l: simmer::config::Loaded| l.config.security.frame_origins;
    assert!(fo(loaded("version = 1\n", &[]).unwrap()).is_empty(), "none by default");
    let l = loaded("version = 1\n[server]\nframe_origins = [\"HTTPS://Dash.Example.org/\", \"http://10.0.0.5:8123\", \"https://[fd00::5]:8443\", \"https://dash.example.org\"]\n", &[]).unwrap();
    assert_eq!(fo(l), ["https://dash.example.org", "http://10.0.0.5:8123", "https://[fd00::5]:8443"], "lower case, no trailing slash, repeats dropped");
    let l = loaded("version = 1\n", &[("SIMMER_FRAME_ORIGINS", "https://a.example.org, https://b.example.org")]).unwrap();
    assert_eq!(fo(l), ["https://a.example.org", "https://b.example.org"], "a variable: separated by commas or spaces");

    for (entry, why) in BAD_FRAME_ORIGINS {
        let file = format!("version = 1\n[server]\nframe_origins = [{}]\n", toml_string(entry));
        let e = format!("{:#}", loaded(&file, &[]).err().unwrap_or_else(|| panic!("{entry:?} must be refused")));
        assert!(e.contains("frame_origins") || e.contains("FRAME_ORIGINS"), "{entry:?}: names the setting: {e}");
        assert!(e.contains(why), "{entry:?}: says {why:?}: {e}");
    }
    // an attempt to add a directive: the variable is split at spaces, the file keeps the entry whole; refused both ways
    let inject = "https://a.example.org; script-src *";
    let e = format!("{:#}", loaded("version = 1\n", &[("SIMMER_FRAME_ORIGINS", inject)]).unwrap_err());
    assert!(e.contains("\"https://a.example.org;\""), "{e}");
    let e = format!("{:#}", loaded(&format!("version = 1\n[server]\nframe_origins = [{}]\n", toml_string(inject)), &[]).unwrap_err());
    assert!(e.contains("FRAME_ORIGINS") || e.contains("frame_origins"), "{e}");
    // at most 20
    let many: Vec<String> = (1..=21).map(|n| format!("https://s{n}.example.org")).collect();
    let e = format!("{:#}", loaded("version = 1\n", &[("SIMMER_FRAME_ORIGINS", &many.join(","))]).unwrap_err());
    assert!(e.contains("at most 20"), "{e}");
    assert_eq!(fo(loaded("version = 1\n", &[("SIMMER_FRAME_ORIGINS", &many[..20].join(","))]).unwrap()).len(), 20);

    // a warning when anyone may change things
    let warn = |l: &simmer::config::Loaded| l.warnings.iter().any(|w| w.contains("FRAME_ORIGINS lets https://dash.example.org show this server in a frame"));
    let open = loaded("version = 1\n[server]\nframe_origins = [\"https://dash.example.org\"]\n[access]\nadd = \"anyone\"\n", &[]).unwrap();
    assert!(warn(&open), "{:?}", open.warnings);
    let closed = loaded("version = 1\n[server]\nframe_origins = [\"https://dash.example.org\"]\n", &[]).unwrap();
    assert!(!warn(&closed), "{:?}", closed.warnings);
}

fn toml_string(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The page's headers when these sites may frame it.
#[track_caller]
fn assert_framed_page(what: &str, h: &HeaderMap, origins: &str) {
    assert_eq!(get(h, "x-content-type-options"), Some("nosniff"), "{what}: nosniff");
    assert_eq!(get(h, "referrer-policy"), Some("same-origin"), "{what}: Referrer-Policy");
    assert_eq!(get(h, "x-frame-options"), None, "{what}: no X-Frame-Options");
    assert_eq!(h.get_all("content-security-policy").iter().count(), 1, "{what}: one Content-Security-Policy");
    let want = format!("{}frame-ancestors 'self' {origins}", PAGE_CSP.strip_suffix("frame-ancestors 'none'").unwrap());
    assert_eq!(get(h, "content-security-policy"), Some(want.as_str()), "{what}: Content-Security-Policy");
}

#[tokio::test]
async fn named_sites_may_frame_the_page_and_nothing_else_and_a_change_applies_at_once() {
    let _one = ONE.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let opts = Options { data_dir: Some(dir.path().join("data")), config: None };
    let shell = Shell::new();
    let app = shell.router();
    let state = shell.enter_setup(opts, HashMap::new()).unwrap();
    let code = state.code().unwrap();

    // setup mode never allows framing, whatever finishing will set
    let (s, h, _) = call(&app, "GET", "/", &[], None).await;
    assert_eq!(s, 200);
    assert_common("setup page", &h, PAGE_CSP);
    let set = json!({ "server.frame_origins": ["https://dash.example.org"] });
    let (s, _, b) = call(&app, "POST", "/api/setup/finish", &[("x-setup-code", &code)], Some(json!({ "admin_password": PASSWORD, "set": set }))).await;
    assert_eq!(s, 200, "setup: {}", String::from_utf8_lossy(&b));

    let (s, h, b) = call(&app, "POST", "/api/login", &[], Some(json!({ "uid": "admin", "password": PASSWORD }))).await;
    assert_eq!(s, 200);
    let cookie = get(&h, "set-cookie").unwrap().split(';').next().unwrap().to_string();
    let csrf = serde_json::from_slice::<Value>(&b).unwrap()["csrf"].as_str().unwrap().to_string();
    let admin: [(&str, &str); 2] = [("cookie", &cookie), ("x-csrf-token", &csrf)];

    // the page: 200, 304 and each coding, through the shell
    let (s, h, _) = call(&app, "GET", "/", &[("accept-encoding", "identity")], None).await;
    assert_eq!(s, 200);
    assert_framed_page("page", &h, "https://dash.example.org");
    let etag = get(&h, "etag").unwrap().to_string();
    assert!(etag.contains("-f"), "the frame origins are in the tag: {etag}");
    let (s, h, _) = call(&app, "GET", "/", &[("if-none-match", &etag), ("accept-encoding", "identity")], None).await;
    assert_eq!(s, StatusCode::NOT_MODIFIED);
    assert_framed_page("page, 304", &h, "https://dash.example.org");
    for coding in ["gzip", "br"] {
        let (s, h, _) = call(&app, "GET", "/", &[("accept-encoding", coding)], None).await;
        assert_eq!(s, 200);
        assert_eq!(get(&h, "content-encoding"), Some(coding));
        assert_framed_page(coding, &h, "https://dash.example.org");
        let tag = get(&h, "etag").unwrap().to_string();
        let (s, h, _) = call(&app, "GET", "/", &[("if-none-match", &tag), ("accept-encoding", coding)], None).await;
        assert_eq!(s, StatusCode::NOT_MODIFIED);
        assert_framed_page(&format!("{coding}, 304"), &h, "https://dash.example.org");
    }

    // every other answer: as before, DENY
    let (s, h, _) = call(&app, "GET", "/sw.js", &[], None).await;
    assert_eq!(s, 200);
    assert_common("worker", &h, PAGE_CSP);
    let (s, h, _) = call(&app, "GET", "/assets/manifest.json", &[], None).await;
    assert_eq!(s, 200);
    assert_common("asset", &h, OTHER_CSP);
    let (s, h, _) = call(&app, "GET", "/api/recipes", &[], None).await;
    assert_eq!(s, 200);
    assert_common("API answer", &h, OTHER_CSP);
    let (s, h, _) = call(&app, "GET", "/no/such/page", &[], None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_common("404", &h, OTHER_CSP);
    let (s, h, _) = call(&app, "GET", &format!("/images/00/{}.jpg", "0".repeat(64)), &admin, None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    assert_common("picture", &h, "default-src 'none'");

    // the settings page shows it, editable and live
    let (s, _, b) = call(&app, "GET", "/api/settings", &admin, None).await;
    assert_eq!(s, 200);
    let v: Value = serde_json::from_slice(&b).unwrap();
    let f = &v["groups"]["reach"]["fields"]["server.frame_origins"];
    assert_eq!((&f["value"], &f["editable"], &f["applies"], &f["kind"]), (&json!(["https://dash.example.org"]), &json!(true), &json!("live"), &json!("list")), "{f}");

    // every bad entry is refused on save, naming the entry, and nothing changes
    for (entry, why) in BAD_FRAME_ORIGINS.iter().chain([("https://a.example.org; script-src *", "separator character")].iter()) {
        let (s, _, b) = call(&app, "PUT", "/api/settings", &admin, Some(json!({ "set": { "server.frame_origins": ["https://ok.example.org", entry] } }))).await;
        let v: Value = serde_json::from_slice(&b).unwrap();
        assert!(s.is_client_error(), "{entry:?}: {s} {v}");
        let m = v["error"]["message"].as_str().unwrap_or_default();
        assert!(m.contains(why) && m.contains("frame_origins"), "{entry:?}: {m}");
    }
    let many: Vec<String> = (1..=21).map(|n| format!("https://s{n}.example.org")).collect();
    let (s, _, b) = call(&app, "PUT", "/api/settings", &admin, Some(json!({ "set": { "server.frame_origins": many } }))).await;
    assert!(s.is_client_error() && String::from_utf8_lossy(&b).contains("at most 20"), "{s} {}", String::from_utf8_lossy(&b));
    let (_, h, _) = call(&app, "GET", "/", &[], None).await;
    assert_framed_page("page after refused changes", &h, "https://dash.example.org");

    // a change applies to the next request, without a restart, and a kept page gets a new tag
    let (s, _, b) = call(&app, "PUT", "/api/settings", &admin, Some(json!({ "set": { "server.frame_origins": ["https://Dash.example.org/", "http://ha.example.org:8123"] } }))).await;
    assert_eq!(s, 200, "{}", String::from_utf8_lossy(&b));
    let (s, h, _) = call(&app, "GET", "/", &[("if-none-match", &etag), ("accept-encoding", "identity")], None).await;
    assert_eq!(s, 200, "the tag of the old setting no longer matches");
    assert_framed_page("page, changed", &h, "https://dash.example.org http://ha.example.org:8123");
    assert_ne!(get(&h, "etag").unwrap(), etag);

    // empty again: exactly the headers and the tag of a server that never had it
    let (s, _, b) = call(&app, "PUT", "/api/settings", &admin, Some(json!({ "unset": ["server.frame_origins"] }))).await;
    assert_eq!(s, 200, "{}", String::from_utf8_lossy(&b));
    let (s, h, _) = call(&app, "GET", "/", &[("accept-encoding", "identity")], None).await;
    assert_eq!(s, 200);
    assert_common("page, none again", &h, PAGE_CSP);
    let plain = get(&h, "etag").unwrap().to_string();
    assert!(!plain.contains("-f"), "{plain}");
    assert_eq!(plain, simmer::assets::index().etag, "the page's own tag");
    let (s, h, _) = call(&app, "GET", "/", &[("if-none-match", &etag), ("accept-encoding", "identity")], None).await;
    assert_eq!(s, 200);
    assert_common("page, none again, old tag", &h, PAGE_CSP);
}
