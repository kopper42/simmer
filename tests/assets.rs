//! `GET /assets/{*path}` and `GET /`: the web UI's scripts and styles, embedded from
//! static/assets at compile time, at their plain and their versioned addresses, and the page as
//! build.rs rewrites it. No database or git needed (the pool is lazy and never connects).

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use http_body_util::BodyExt;
use simmer::config::Config;
use simmer::routes;
use simmer::service::AppService;
use tower::ServiceExt;

#[path = "../src/css_min.rs"]
mod css_min;

fn app() -> axum::Router {
    app_with(|_| {})
}

fn app_with(tweak: impl FnOnce(&mut Config)) -> axum::Router {
    let url = "postgres://nobody:nothing@127.0.0.1:1/none";
    let pool: simmer::db::Pool = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(300)).connect_lazy(url).unwrap().into();
    let mut cfg = Config::for_tests(url);
    tweak(&mut cfg);
    // the complete app, with the auth gate: assets must be readable without a session
    routes::app(AppService::from_parts(pool, cfg))
}

/// The app with the shopping lists and their use without a connection switched on.
fn offline_app() -> axum::Router {
    app_with(|c| {
        c.shopping.enabled = true;
        c.shopping.offline = true;
    })
}

async fn call_on(app: axum::Router, method: &str, uri: &str, extra: &[(header::HeaderName, &str)]) -> Answer {
    let mut b = Request::builder().method(method).uri(uri);
    for (k, v) in extra {
        b = b.header(k, *v);
    }
    let resp = app.oneshot(b.body(Body::empty()).unwrap()).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let body = resp.into_body().collect().await.unwrap().to_bytes().to_vec();
    Answer { status, headers, body }
}

struct Answer {
    status: StatusCode,
    headers: axum::http::HeaderMap,
    body: Vec<u8>,
}

async fn call(method: &str, uri: &str, if_none_match: Option<&str>) -> Answer {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(v) = if_none_match {
        b = b.header(header::IF_NONE_MATCH, v);
    }
    let resp = app().oneshot(b.body(Body::empty()).unwrap()).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let body = resp.into_body().collect().await.unwrap().to_bytes().to_vec();
    Answer { status, headers, body }
}

fn assets_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("static").join("assets")
}

fn files_on_disk(dir: &Path, rel: &str, out: &mut BTreeSet<String>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let e = e.unwrap();
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let r = if rel.is_empty() { name } else { format!("{rel}/{name}") };
        if e.file_type().unwrap().is_dir() {
            files_on_disk(&e.path(), &r, out);
        } else {
            out.insert(r);
        }
    }
}

#[test]
fn every_file_under_static_assets_is_embedded() {
    let mut disk = BTreeSet::new();
    files_on_disk(&assets_dir(), "", &mut disk);
    let embedded: BTreeSet<String> = simmer::assets::paths().into_iter().map(str::to_string).collect();
    // plus the one file build.rs makes: the page's stylesheets in one (see below)
    disk.insert("css/app.css".to_string());
    assert_eq!(embedded, disk, "build.rs must embed exactly the files under static/assets, and css/app.css");
    for must in ["css/base.css", "css/components.css", "css/print.css", "js/main.js", "js/core/router.js", "js/views/login.js", "img/mark.svg"] {
        assert!(embedded.contains(must), "{must} is embedded");
    }
}

#[tokio::test]
async fn serves_css_js_and_svg_with_type_nosniff_etag_and_no_cache() {
    for (path, ctype) in [
        ("css/base.css", "text/css; charset=utf-8"),
        ("js/main.js", "text/javascript; charset=utf-8"),
        ("js/core/api.js", "text/javascript; charset=utf-8"),
        ("js/theme-boot.js", "text/javascript; charset=utf-8"),
        ("img/mark.svg", "image/svg+xml"),
        // home-screen install (iOS "Add to Home Screen", Android install)
        ("manifest.json", "application/json"),
        ("img/apple-touch-icon.png", "image/png"),
        ("img/icon-192.png", "image/png"),
        ("img/icon-512.png", "image/png"),
    ] {
        let a = call("GET", &format!("/assets/{path}"), None).await;
        assert_eq!(a.status, StatusCode::OK, "{path}");
        assert_eq!(a.headers[header::CONTENT_TYPE], ctype, "{path}");
        assert_eq!(a.headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff", "{path}");
        assert_eq!(a.headers[header::CACHE_CONTROL], "no-cache", "{path}");
        let etag = a.headers[header::ETAG].to_str().unwrap();
        assert!(etag.starts_with('"') && etag.ends_with('"') && etag.len() == 34, "strong etag for {path}: {etag}");
        assert_eq!(a.body, std::fs::read(assets_dir().join(path)).unwrap(), "{path} is served byte for byte");
    }
}

#[tokio::test]
async fn conditional_requests_get_304_and_a_changed_tag_gets_the_file() {
    let first = call("GET", "/assets/css/components.css", None).await;
    let etag = first.headers[header::ETAG].to_str().unwrap().to_string();
    for inm in [etag.clone(), format!("W/{etag}"), format!("\"other\", {etag}"), "*".to_string()] {
        let a = call("GET", "/assets/css/components.css", Some(&inm)).await;
        assert_eq!(a.status, StatusCode::NOT_MODIFIED, "If-None-Match: {inm}");
        assert!(a.body.is_empty());
        assert_eq!(a.headers[header::ETAG], etag.as_str());
        assert_eq!(a.headers[header::CACHE_CONTROL], "no-cache");
        assert_eq!(a.headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    }
    let a = call("GET", "/assets/css/components.css", Some("\"0000\"")).await;
    assert_eq!(a.status, StatusCode::OK);
    assert_eq!(a.body, first.body);
    // different files have different tags
    let other = call("GET", "/assets/css/base.css", None).await;
    assert_ne!(other.headers[header::ETAG], etag.as_str());
}

#[tokio::test]
async fn unknown_paths_and_traversal_are_404() {
    for uri in [
        "/assets/nope.js",
        "/assets/css",
        "/assets/css/",
        "/assets/../Cargo.toml",
        "/assets/css/../../Cargo.toml",
        "/assets/css/../js/main.js",
        "/assets/%2e%2e/%2e%2e/Cargo.toml",
        "/assets/..%2f..%2fCargo.toml",
        "/assets//etc/passwd",
        "/assets/js/main.js/",
        "/assets/JS/MAIN.JS",
        "/assets/index.html",
    ] {
        let a = call("GET", uri, None).await;
        assert_eq!(a.status, StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(a.headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff", "{uri}");
        assert!(!String::from_utf8_lossy(&a.body).contains("[package]"), "{uri} must not leak files");
    }
    // "/assets/" itself is not matched by the route at all
    assert_eq!(call("GET", "/assets/", None).await.status, StatusCode::NOT_FOUND);
}

/// The addresses the served page names under `/assets/`: (attribute value, path of the file).
fn page_refs(html: &str) -> Vec<(String, String)> {
    let v = format!("v/{}/", simmer::assets::version());
    html.split(['"', '\'']).filter_map(|part| part.strip_prefix("/assets/")).map(|p| (format!("/assets/{p}"), p.strip_prefix(&v).unwrap_or(p).to_string())).collect()
}

fn page() -> String {
    String::from_utf8(simmer::assets::index().bytes.to_vec()).unwrap()
}

fn source_page() -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("static/index.html")).unwrap()
}

#[tokio::test]
async fn index_html_is_only_a_shell_that_links_existing_assets() {
    let a = call("GET", "/", None).await;
    assert_eq!(a.status, StatusCode::OK);
    let html = String::from_utf8(a.body).unwrap();
    assert_eq!(html, page());
    let v = simmer::assets::version();
    assert!(!html.contains("<style"), "no inline style element");
    let scripts = html.matches("<script").count();
    assert_eq!(scripts, 2, "two script elements: the theme boot script and the app module");
    assert!(html.contains(&format!(r#"<script src="/assets/v/{v}/js/theme-boot.js"></script>"#)));
    assert!(html.contains(&format!(r#"<script type="module" src="/assets/v/{v}/js/main.js"></script>"#)));
    // every referenced asset exists in the binary
    let refs = page_refs(&html);
    for (href, p) in &refs {
        assert!(simmer::assets::get(p).is_some(), "index.html references {href}, which is not embedded");
    }
    assert!(refs.len() >= 5, "index.html links its CSS and the main script");
    // scripts and styles at the versioned addresses; icons and the manifest at their plain ones
    for (href, p) in &refs {
        let versioned = href.starts_with(&format!("/assets/v/{v}/"));
        assert_eq!(versioned, p.starts_with("js/") || p.starts_with("css/"), "{href}");
    }
    // home-screen install: the manifest and the icon iOS uses (it ignores the SVG favicon)
    assert!(html.contains(r#"<link rel="manifest" href="/assets/manifest.json">"#));
    assert!(html.contains(r#"<link rel="apple-touch-icon" href="/assets/img/apple-touch-icon.png">"#));
    let manifest: serde_json::Value = serde_json::from_slice(simmer::assets::get("manifest.json").unwrap().bytes).unwrap();
    assert_eq!(manifest["display"], "standalone");
    assert_eq!(manifest["start_url"], "/");
    for icon in manifest["icons"].as_array().unwrap() {
        let src = icon["src"].as_str().unwrap().strip_prefix("/assets/").expect("icon under /assets/");
        assert!(simmer::assets::get(src).is_some(), "manifest icon {src} is embedded");
    }
    // every CSS file is linked from static/index.html, and the served page links each one, in
    // css/app.css or on its own (print.css, for paper only)
    let source = source_page();
    let core = simmer::assets::core_css();
    for p in simmer::assets::paths().into_iter().filter(|p| p.starts_with("css/") && *p != "css/app.css") {
        assert!(source.contains(&format!("/assets/{p}\"")), "static/index.html links {p}");
        assert!(core.contains(&p) || html.contains(&format!("/assets/v/{v}/{p}\"")), "the page links {p}");
    }
    assert!(html.contains(&format!(r#"<link rel="stylesheet" href="/assets/v/{v}/css/print.css" media="print">"#)), "print.css is for paper only");
    assert_eq!(html.matches(r#"rel="stylesheet""#).count(), 2, "one stylesheet for the screen and print.css");
}

#[test]
fn app_css_is_the_linked_stylesheets_in_link_order() {
    // the order of the <link>s in static/index.html, without print.css (media="print")
    let source = source_page();
    let linked: Vec<&str> = source
        .lines()
        .filter_map(|l| l.trim().strip_prefix(r#"<link rel="stylesheet" href="/assets/"#))
        .filter_map(|l| l.strip_suffix(r#"">"#))
        .filter(|l| !l.contains('"'))
        .collect();
    assert_eq!(simmer::assets::core_css(), linked.as_slice(), "the cascade order is the link order");
    assert!(linked.len() >= 10 && !linked.contains(&"css/print.css"), "{linked:?}");
    assert!(source.contains(r#"<link rel="stylesheet" href="/assets/css/print.css" media="print">"#));
    // the concatenation: each file whole, after a comment naming it, in that order
    let mut want = Vec::new();
    for p in &linked {
        let bytes = simmer::assets::get(p).unwrap().bytes;
        want.extend_from_slice(format!("/* {p} */\n").as_bytes());
        want.extend_from_slice(bytes);
        if !bytes.ends_with(b"\n") {
            want.push(b'\n');
        }
    }
    let app = String::from_utf8(want).unwrap();
    let minified = css_min::minify_css(&app);
    assert_eq!(simmer::assets::get("css/app.css").unwrap().bytes, minified.as_bytes());
    // app.css sits next to the files, so a relative url(...) in any of them resolves the same
    for (i, line) in app.lines().enumerate() {
        if let Some(at) = line.find("url(") {
            let target = line[at + 4..].trim_start_matches(['"', '\'']);
            assert!(target.starts_with("data:") || target.starts_with('/') || target.starts_with("http"), "line {i}: a relative url() resolves against css/: {line}");
        }
    }
}

#[test]
fn the_page_preloads_its_start_up_modules_and_not_the_ones_loaded_on_demand() {
    let html = page();
    let v = simmer::assets::version();
    let preloaded: Vec<String> = html
        .lines()
        .filter_map(|l| l.strip_prefix(&format!(r#"<link rel="modulepreload" href="/assets/v/{v}/"#)))
        .filter_map(|l| l.strip_suffix(r#"">"#))
        .map(str::to_string)
        .collect();
    for must in ["js/shell.js", "js/core/api.js", "js/core/router.js", "js/core/state.js", "js/core/ui.js", "js/core/dom.js", "js/core/icons.js", "js/core/pictures.js", "js/core/install.js"] {
        assert!(preloaded.iter().any(|p| p == must), "{must} is preloaded: {preloaded:?}");
    }
    // the dialogs of the menu (the iPhone steps of "Install app" too), the QR encoder and the
    // views come later, with import()
    for never in ["js/views/share.js", "js/views/recipe-share.js", "js/views/mcp-connect.js", "js/views/theme-picker.js", "js/views/password.js", "js/views/timer-new.js", "js/views/install.js", "js/core/qr.js", "js/vendor/qrcode.js", "js/views/recipe.js", "js/views/home.js"] {
        assert!(!preloaded.iter().any(|p| p == never), "{never} is not part of the start-up: {preloaded:?}");
    }
    for p in &preloaded {
        assert!(simmer::assets::get(p).is_some(), "{p}");
    }
    // the preload links come before the module script
    let first = html.find("rel=\"modulepreload\"").unwrap();
    assert!(first < html.find("<script type=\"module\"").unwrap());
}

#[tokio::test]
async fn versioned_addresses_of_this_build_are_immutable_and_others_are_not_served() {
    let v = simmer::assets::version();
    assert!(v.len() == 16 && v.bytes().all(|b| b.is_ascii_hexdigit()), "{v}");
    for path in ["js/main.js", "css/app.css", "css/print.css", "js/vendor/qrcode.js", "img/mark.svg", "manifest.json"] {
        let plain = call("GET", &format!("/assets/{path}"), None).await;
        let a = call("GET", &format!("/assets/v/{v}/{path}"), None).await;
        assert_eq!(a.status, StatusCode::OK, "{path}");
        assert_eq!(a.headers[header::CACHE_CONTROL], "public, max-age=31536000, immutable", "{path}");
        assert_eq!(plain.headers[header::CACHE_CONTROL], "no-cache", "{path}: the plain address keeps no-cache");
        assert_eq!(a.body, plain.body, "{path}");
        assert_eq!(a.headers[header::ETAG], plain.headers[header::ETAG], "{path}");
        assert_eq!(a.headers[header::CONTENT_TYPE], plain.headers[header::CONTENT_TYPE], "{path}");
        assert_eq!(a.headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        // a revalidation (a browser that ignores immutable) still gets its 304
        let etag = a.headers[header::ETAG].to_str().unwrap().to_string();
        let again = call("GET", &format!("/assets/v/{v}/{path}"), Some(&etag)).await;
        assert_eq!(again.status, StatusCode::NOT_MODIFIED, "{path}");
        assert_eq!(again.headers[header::CACHE_CONTROL], "public, max-age=31536000, immutable");
    }
    // another build's version (a page opened before an upgrade), or no version: not served, and
    // the refusal is not kept by caches either
    let other = if v.starts_with('0') { "1".repeat(16) } else { "0".repeat(16) };
    for uri in [
        format!("/assets/v/{other}/js/main.js"),
        format!("/assets/v/{}/js/main.js", &v[..15]),
        format!("/assets/v/{v}"),
        format!("/assets/v/{v}/"),
        format!("/assets/v/{v}/nope.js"),
        format!("/assets/v/{v}/../js/main.js"),
        format!("/assets/v/{v}/v/{v}/js/main.js"),
        format!("/assets/v/{v}/%2e%2e/Cargo.toml"),
        "/assets/v/js/main.js".to_string(),
        "/assets/v//js/main.js".to_string(),
    ] {
        let a = call("GET", &uri, None).await;
        assert_eq!(a.status, StatusCode::NOT_FOUND, "{uri}");
        assert_eq!(a.headers[header::CACHE_CONTROL], "no-cache", "{uri}");
        assert_eq!(a.headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff", "{uri}");
    }
    let a = call("GET", &format!("/assets/v/{other}/js/main.js"), None).await;
    assert!(String::from_utf8_lossy(&a.body).contains("another version"), "says why");
}

#[tokio::test]
async fn the_page_is_revalidated_with_an_etag_and_answered_304() {
    let a = call("GET", "/", None).await;
    assert_eq!(a.status, StatusCode::OK);
    assert_eq!(a.headers[header::CACHE_CONTROL], "no-cache", "revalidated on every load, never run from a stale copy");
    let etag = a.headers[header::ETAG].to_str().unwrap().to_string();
    assert!(etag.starts_with('"') && etag.len() == 34, "{etag}");
    let again = call("GET", "/", Some(&etag)).await;
    assert_eq!(again.status, StatusCode::NOT_MODIFIED);
    assert!(again.body.is_empty());
    assert_eq!(again.headers[header::ETAG], etag.as_str());
    assert_eq!(again.headers[header::CACHE_CONTROL], "no-cache");
    assert_eq!(call("GET", "/", Some("\"0000\"")).await.status, StatusCode::OK);
    let head = call("HEAD", "/", Some(&etag)).await;
    assert_eq!(head.status, StatusCode::NOT_MODIFIED);
}

// ----- the service worker (GET /sw.js) -----------------------------------------------------------

/// The `precache: [...]` list of a worker script.
fn precache_of(script: &str) -> Vec<String> {
    let line = script.lines().find(|l| l.contains("// @simmer-build")).expect("the line build.rs writes");
    let list = line.split("precache: [").nth(1).unwrap().split(']').next().unwrap();
    list.split(',').map(|s| s.trim().trim_matches('"').to_string()).filter(|s| !s.is_empty()).collect()
}

#[tokio::test]
async fn the_worker_is_served_at_the_root_revalidated_and_only_with_the_setting_on() {
    let a = call_on(offline_app(), "GET", "/sw.js", &[]).await;
    assert_eq!(a.status, StatusCode::OK);
    assert_eq!(a.headers[header::CONTENT_TYPE], "text/javascript; charset=utf-8");
    assert_eq!(a.headers[header::CACHE_CONTROL], "no-cache", "a new build's worker must be found at the next visit");
    assert_eq!(a.headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert!(a.headers.get("service-worker-allowed").is_none(), "served at the root, so its scope needs no header");
    let body = String::from_utf8(a.body).unwrap();
    assert_eq!(body.as_bytes(), simmer::assets::sw().bytes);
    assert!(body.contains(&format!("const BUILD = {{ shell: \"{}\", assets: \"{}\", precache: [", simmer::assets::sw_shell(), simmer::assets::version())), "the build's line");
    assert!(!body.contains("shell: 'template'"), "the template's own line is replaced");
    assert!(body.contains("addEventListener('fetch'"));
    // revalidation
    let etag = a.headers[header::ETAG].to_str().unwrap().to_string();
    let again = call_on(offline_app(), "GET", "/sw.js", &[(header::IF_NONE_MATCH, &etag)]).await;
    assert_eq!((again.status, again.body.len()), (StatusCode::NOT_MODIFIED, 0));
    assert_eq!(again.headers[header::CACHE_CONTROL], "no-cache");
    let head = call_on(offline_app(), "HEAD", "/sw.js", &[]).await;
    assert_eq!((head.status, head.body.len()), (StatusCode::OK, 0));
    // compressed like the scripts, with the tag of that copy
    let gz = call_on(offline_app(), "GET", "/sw.js", &[(header::ACCEPT_ENCODING, "gzip")]).await;
    assert_eq!(gz.headers[header::CONTENT_ENCODING], "gzip");
    assert_eq!(gz.headers[header::VARY], "accept-encoding");
    assert_ne!(gz.headers[header::ETAG], etag.as_str());
    // no session is needed, and nothing else is written at that address
    for method in ["POST", "PUT", "DELETE"] {
        assert_eq!(call_on(offline_app(), method, "/sw.js", &[]).await.status, StatusCode::METHOD_NOT_ALLOWED, "{method}");
    }
}

#[tokio::test]
async fn with_the_setting_off_the_worker_is_the_one_that_removes_itself() {
    // off is the default; the lists on alone do not switch it on, and neither does the setting
    // while the lists are off
    let apps: [(&str, axum::Router); 3] = [
        ("default", app()),
        ("lists on", app_with(|c| c.shopping.enabled = true)),
        ("offline without lists", app_with(|c| c.shopping.offline = true)),
    ];
    let off = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("static/sw-off.js")).unwrap();
    for (what, app) in apps {
        let a = call_on(app, "GET", "/sw.js", &[]).await;
        assert_eq!(a.status, StatusCode::OK, "{what}");
        assert_eq!(a.headers[header::CACHE_CONTROL], "no-cache", "{what}");
        assert_eq!(a.headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff", "{what}");
        assert_eq!(a.body, off, "{what}");
    }
    let text = String::from_utf8(off).unwrap();
    assert!(text.contains("registration.unregister()") && text.contains("caches.delete(") && text.contains("deleteDatabase('simmer-offline')"));
    assert!(!text.contains("addEventListener('fetch'"), "it answers no request");
    // the two workers have different tags, so a browser that asks again gets the other one
    let on = call_on(offline_app(), "GET", "/sw.js", &[]).await;
    let etag = on.headers[header::ETAG].to_str().unwrap().to_string();
    let switched = call_on(app(), "GET", "/sw.js", &[(header::IF_NONE_MATCH, &etag)]).await;
    assert_eq!(switched.status, StatusCode::OK, "the tag of the real worker does not match the other");
}

#[test]
fn the_workers_list_is_the_page_and_everything_the_page_can_ask_for() {
    let script = std::str::from_utf8(simmer::assets::sw().bytes).unwrap();
    let list = precache_of(script);
    assert_eq!(list, simmer::assets::sw_precache().iter().map(|s| s.to_string()).collect::<Vec<_>>());
    let set: BTreeSet<&str> = list.iter().map(String::as_str).collect();
    assert_eq!(set.len(), list.len(), "no address twice");
    assert_eq!(list[0], "/");
    let v = simmer::assets::version();
    let core: BTreeSet<&str> = simmer::assets::core_css().iter().copied().collect();
    let mut on_disk = BTreeSet::new();
    files_on_disk(&assets_dir(), "", &mut on_disk);
    let mut want: BTreeSet<String> = BTreeSet::from(["/".to_string(), format!("/assets/v/{v}/css/app.css")]);
    for rel in &on_disk {
        if rel.ends_with(".js") || (rel.ends_with(".css") && !core.contains(rel.as_str())) {
            // every script (views are loaded on demand) and every style the page links
            want.insert(format!("/assets/v/{v}/{rel}"));
        } else if rel.starts_with("img/") || rel == "manifest.json" {
            // the icons and the manifest have plain addresses (static/index.html)
            want.insert(format!("/assets/{rel}"));
        }
    }
    assert_eq!(set, want.iter().map(String::as_str).collect::<BTreeSet<_>>());
    assert!(on_disk.iter().filter(|r| r.ends_with(".js")).count() > 40, "the scripts were found");
    // everything the served page links is in the list, at the address the page uses
    for (url, _) in page_refs(&page()) {
        if url.starts_with("/assets/") {
            assert!(set.contains(url.as_str()), "{url} is linked by the page and not kept");
        }
    }
    // and every address is one this server answers
    for url in &list {
        if let Some(rel) = url.strip_prefix(&format!("/assets/v/{v}/")).or_else(|| url.strip_prefix("/assets/")) {
            assert!(simmer::assets::get(rel).is_some(), "{url}");
        }
    }
    // nothing of the API, the pictures or MCP
    assert!(list.iter().all(|u| u == "/" || u.starts_with("/assets/")), "{list:?}");
}

#[tokio::test]
async fn every_address_of_the_workers_list_is_answered() {
    for url in simmer::assets::sw_precache() {
        let a = call("GET", url, None).await;
        assert_eq!(a.status, StatusCode::OK, "{url}");
    }
}

#[test]
fn the_workers_identity_follows_the_asset_version_and_the_page() {
    use sha2::{Digest, Sha256};
    // build.rs: the first 16 hex digits of SHA-256(asset version, a line feed, the page's
    // digest). So a change to any script or style (a new asset version) and a change to the
    // page alone (a new digest) each give a worker with another name and another cache.
    let page_digest = simmer::assets::index().etag.trim_matches('"').to_string();
    let shell_of = |version: &str, page: &str| {
        let mut h = Sha256::new();
        h.update(version.as_bytes());
        h.update(b"\n");
        h.update(page.as_bytes());
        hex::encode(h.finalize())[..16].to_string()
    };
    let shell = simmer::assets::sw_shell();
    assert_eq!(shell, shell_of(simmer::assets::version(), &page_digest));
    assert_ne!(shell, shell_of("0000000000000000", &page_digest), "another asset version");
    assert_ne!(shell, shell_of(simmer::assets::version(), "00000000000000000000000000000000"), "another page");
    assert_ne!(shell, simmer::assets::version(), "the page takes part");
    // the script carries both, and the versioned addresses carry the version
    let script = std::str::from_utf8(simmer::assets::sw().bytes).unwrap();
    assert!(script.contains(&format!("shell: \"{shell}\"")));
    assert!(precache_of(script).iter().any(|u| u == &format!("/assets/v/{}/js/main.js", simmer::assets::version())));
    // the template differs from the built worker only in the marked line
    let template = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("static/sw.js")).unwrap();
    let strip = |s: &str| s.lines().filter(|l| !l.contains("// @simmer-build")).collect::<Vec<_>>().join("\n");
    assert_eq!(strip(script), strip(&template));
    assert_eq!(template.lines().filter(|l| l.ends_with("// @simmer-build")).count(), 1);
}

#[tokio::test]
async fn me_says_whether_the_lists_are_kept_without_a_connection() {
    let me = |app: axum::Router| async move {
        let a = call_on(app, "GET", "/api/me", &[]).await;
        assert_eq!(a.status, StatusCode::OK);
        serde_json::from_slice::<serde_json::Value>(&a.body).unwrap()["shopping"].clone()
    };
    assert_eq!(me(app()).await["offline"], false);
    assert_eq!(me(app_with(|c| c.shopping.offline = true)).await["offline"], false, "not without the lists");
    assert_eq!(me(offline_app()).await, serde_json::json!({"enabled": true, "unit_hint": "off", "offline": true}));
}
