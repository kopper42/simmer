//! Security tests of the parsers: parser cost (anonymous preview), a small fuzz
//! loop over the Cooklang parser, the linter and the metadata editor, and front-matter
//! injection through client fields.
//!
//! `// VULN:` tests assert the current vulnerable behaviour so the suite stays green; fixed
//! findings are marked `// FIXED:` and assert the corrected behaviour.

#[path = "common/session.rs"]
mod session;

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use simmer::config::Config;
use simmer::identity::{self, DeclaredId};
use simmer::metadata_edit::{self as me, ListKey, ReadValue};
use simmer::models::RecipeInput;
use simmer::service::{build_source, AppService};
use simmer::{cooklang, routes};
use serde_json::{json, Map, Value};
use tower::ServiceExt;

fn secs<F: FnOnce()>(f: F) -> f64 {
    let t = Instant::now();
    f();
    t.elapsed().as_secs_f64()
}

/// Smallest of three runs (less noise from a busy test machine).
fn best<F: Fn()>(f: F) -> f64 {
    (0..3).map(|_| secs(&f)).fold(f64::MAX, f64::min)
}

// ----- quadratic parser and linter behind the anonymous preview ---------------------------

#[tokio::test]
async fn anonymous_preview_runs_quadratic_parse_and_lint_on_attacker_text() {
    // FIXED: `cooklang::parse` on a line of ingredient tokens without braces and
    // `cooklang::lint` on timers without braces are linear now (four times the input used to
    // cost about sixteen times the time).
    let small = "@a ".repeat(20_000);
    let large = "@a ".repeat(80_000);
    let (p1, p4) = (best(|| drop(cooklang::parse(&small))).max(0.002), best(|| drop(cooklang::parse(&large))));
    assert!(p4 / p1 < 10.0, "parse: x4 input took x{:.1} time ({p1:.4}s -> {p4:.4}s); linear would be ~x4", p4 / p1);
    let small = "~a ".repeat(20_000);
    let large = "~a ".repeat(80_000);
    let (l1, l4) = (best(|| drop(cooklang::lint(&small))).max(0.002), best(|| drop(cooklang::lint(&large))));
    assert!(l4 / l1 < 10.0, "lint: x4 input took x{:.1} time ({l1:.4}s -> {l4:.4}s)", l4 / l1);
    // FIXED: the linter reports at most MAX_LINT_ISSUES issues plus one summary
    assert_eq!(cooklang::lint(&large).len(), cooklang::MAX_LINT_ISSUES + 1);

    // The endpoint stays open to anonymous callers, but with its own small body limit
    // (PREVIEW_MAX_BYTES, checked before the body is read), a concurrency cap, the parse on
    // the blocking pool, and a capped error list.
    let url = "postgres://nobody:nothing@127.0.0.1:1/none";
    let pool: simmer::db::Pool = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(200)).connect_lazy(url).unwrap().into();
    let cfg = Config::for_tests(url);
    let limit = cfg.security.preview_max_bytes;
    let (svc, login) = session::offline(&AppService::from_parts(pool, cfg), session::USER, false);
    let app = routes::app(svc);
    let anon = |body: String| {
        let mut req = Request::builder().method("POST").uri("/api/recipes/preview").header("content-type", "application/json").body(Body::from(body)).unwrap();
        req.extensions_mut().insert(ConnectInfo("192.168.1.66:4000".parse::<SocketAddr>().unwrap()));
        req
    };
    let resp = app.clone().oneshot(anon(json!({ "cook": "~a ".repeat(2_000) }).to_string())).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "anonymous preview is served");
    let v: Value = serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(v["errors"].as_array().unwrap().len(), cooklang::MAX_LINT_ISSUES + 1, "the issue list is capped");
    // FIXED: an anonymous body over PREVIEW_MAX_BYTES is refused with 413 before it is parsed
    let resp = app.clone().oneshot(anon(json!({ "cook": "@a ".repeat(limit / 3 + 10) }).to_string())).await.unwrap();
    assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
    // the access token is for /mcp only: with it the caller is still anonymous here
    let mut req = anon(json!({ "cook": "@a ".repeat(limit / 3 + 10) }).to_string());
    req.headers_mut().insert("authorization", "Bearer test-token".parse().unwrap());
    assert_eq!(app.clone().oneshot(req).await.unwrap().status(), StatusCode::PAYLOAD_TOO_LARGE);
    // ... and for a logged-in user the larger MAX_RECIPE_BYTES applies (2 MB of text: refused
    // without being parsed, reported as a preview error)
    let mut req = anon(json!({ "cook": "@a ".repeat(700_000) }).to_string());
    for (k, v) in login.headers() {
        req.headers_mut().insert(k, v.parse().unwrap());
    }
    let t = std::time::Instant::now();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v: Value = serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(v["ok"], json!(false));
    assert!(v["errors"][0]["message"].as_str().unwrap().contains("MAX_RECIPE_BYTES"), "{}", v["errors"]);
    assert!(t.elapsed() < Duration::from_secs(10));
}

// ----- fuzz loop: no panics, set/get round trips, no key injection --------------------------

/// xorshift64*: deterministic, no dependency.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn pick<'a>(&mut self, v: &'a [&'a str]) -> &'a str {
        v[(self.next() % v.len() as u64) as usize]
    }
}

const PIECES: &[&str] = &[
    "@", "#", "~", "{", "}", "%", "[-", "-]", "--", ">>", ">> id:", ":", ": ", "---", "---\n", "\n", "\r\n", "\r", " ", "\t", "a", "Zz",
    "é", "\u{85}", "\u{2028}", "\u{feff}", "\"", "'", "\\", "[", "]", ",", "-", "- ", "= ", "&", "*", "!", "|", ">", "?", "`", "id", "tags",
    "title", "0", "1/2", "=", "@&", "./", "#!", "{{", "}}", "\u{0}", "\u{1b}[31m", "  ", "\n  - ", "\n---\n",
    "550e8400-e29b-41d4-a716-446655440000",
];

fn random_text(r: &mut Rng, max: usize) -> String {
    let n = (r.next() % max as u64) as usize;
    (0..n).map(|_| r.pick(PIECES)).collect()
}

const BASE: &str = "---\ntitle: Soup\ntags: [a, b]\n---\nBoil @water{1%l} for ~{5%minutes}.\n";

fn keys(src: &str) -> Vec<String> {
    me::read_front_matter(src).map(|(_, e)| e.into_iter().map(|(k, _)| k.to_ascii_lowercase()).collect()).unwrap_or_default()
}

#[test]
fn fuzz_parser_linter_and_metadata_editor_for_panics_and_injection() {
    let mut r = Rng(0x5eed_1234_abcd_ef01);
    let tags = ListKey { canonical: "tags", aliases: &["tags", "tag"] };
    for i in 0..4_000 {
        // 1. arbitrary documents: nothing may panic
        let doc = random_text(&mut r, 60);
        let _ = cooklang::parse(&doc);
        let _ = cooklang::lint(&doc);
        let _ = me::read_front_matter(&doc);
        let _ = me::get_recipe_id(&doc);
        let _ = me::move_meta_lines_to_front_matter(&doc);
        let _ = me::list(&doc, &tags);
        let _ = me::set(&doc, "title", "x");
        let _ = me::add_list_value(&doc, &tags, "x");

        // 2. arbitrary client values written into a well-formed file
        let v = random_text(&mut r, 12);
        if let Ok(out) = me::set(BASE, "title", &v) {
            let got = me::get(&out, "title").unwrap().unwrap_or_default();
            assert!(got == v || got == v.trim(), "#{i}: title {v:?} read back as {got:?} from {out:?}");
            assert_eq!(keys(&out), keys(BASE), "#{i}: title {v:?} changed the key set: {out:?}");
            assert_eq!(identity::declared_id(&out), DeclaredId::Absent, "#{i}: title {v:?} injected an id: {out:?}");
        }
        if let Ok(out) = me::add_list_value(BASE, &tags, &v) {
            assert_eq!(keys(&out), keys(BASE), "#{i}: tag {v:?} changed the key set: {out:?}");
            assert_eq!(identity::declared_id(&out), DeclaredId::Absent, "#{i}: tag {v:?} injected an id: {out:?}");
            let listed = me::list(&out, &tags).unwrap();
            // the two existing values stay, at most the one new value is added
            assert!(listed.len() <= 3 && listed[..2] == ["a", "b"], "#{i}: tag {v:?} became {listed:?} in {out:?}");
        }
    }
}

#[test]
fn client_fields_cannot_inject_front_matter_keys_or_an_id() {
    let id = "550e8400-e29b-41d4-a716-446655440000";
    let nasty = [
        format!("Soup\nid: {id}"),
        format!("Soup\r\nid: {id}"),
        format!("Soup\u{85}id: {id}"),
        format!("Soup\u{2028}id: {id}"),
        format!("Soup\n---\nid: {id}"),
        format!("\"Soup\"\nid: {id}"),
        "Soup # comment".into(),
        "[Soup, id]".into(),
        "{id: x}".into(),
        "&anchor Soup".into(),
        "*alias".into(),
        "!!binary c291cA==".into(),
        "| \n  id: x".into(),
    ];
    for v in &nasty {
        let mut metadata = Map::new();
        metadata.insert("notes".into(), json!(v));
        let input = RecipeInput {
            title: Some(v.clone()),
            description: Some(v.clone()),
            source: Some(v.clone()),
            tags: vec![v.replace(['\n', '\r', ','], " ")],
            categories: vec![v.replace(['\n', '\r', ','], " ")],
            metadata,
            body: Some("Boil @water{1%l}.".into()),
            ..Default::default()
        };
        let Ok(src) = build_source(&input) else { continue };
        assert_eq!(identity::declared_id(&src), DeclaredId::Absent, "{v:?} injected an id:\n{src}");
        let ks = keys(&src);
        assert!(!ks.iter().any(|k| k == "id"), "{v:?} injected a key:\n{src}");
        let fm = me::read_front_matter(&src).unwrap().1;
        for (k, val) in fm {
            if matches!(k.as_str(), "title" | "description" | "source" | "notes")
                && let ReadValue::Scalar(s) = val
            {
                assert!(s == *v || s == v.trim(), "{k}: {v:?} read back as {s:?}:\n{src}");
            }
        }
    }
    // a client metadata key is validated: reserved and malformed keys are refused
    for k in ["id", "ID", "a: b", "a\nid", "", "tags\n"] {
        let mut metadata = Map::new();
        metadata.insert(k.into(), json!("x"));
        let input = RecipeInput { title: Some("T".into()), body: Some("x".into()), metadata, ..Default::default() };
        match build_source(&input) {
            Err(_) => {}
            Ok(src) => assert_eq!(identity::declared_id(&src), DeclaredId::Absent, "key {k:?}:\n{src}"),
        }
    }
}
