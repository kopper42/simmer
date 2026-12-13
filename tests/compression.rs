//! Compression (docs/HTTPS_ROLLOUT.md, section 1b): the pre-compressed web UI assets and page
//! (src/assets.rs) and the response compression layer for everything else
//! (src/routes/compression.rs).
//!
//! The asset tests need no database (the pool is lazy and never connects). The API tests use a
//! throwaway repository and `TEST_DATABASE_URL` (they skip when it is unset).

use std::io::Read;
use std::time::Duration;

use axum::body::Body;
use axum::http::{header, HeaderMap, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use simmer::config::Config;
use simmer::routes;
use simmer::service::AppService;
use tower::ServiceExt;

mod common;
use common::*;

fn offline_app() -> axum::Router {
    let url = "postgres://nobody:nothing@127.0.0.1:1/none";
    let pool: simmer::db::Pool = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(300)).connect_lazy(url).unwrap().into();
    routes::app(AppService::from_parts(pool, Config::for_tests(url)))
}

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Answer {
    fn h(&self, name: header::HeaderName) -> Option<&str> {
        self.headers.get(name).map(|v| v.to_str().unwrap())
    }
    fn encoding(&self) -> Option<&str> {
        self.h(header::CONTENT_ENCODING)
    }
    fn varies(&self) -> bool {
        self.headers.get_all(header::VARY).iter().any(|v| v.to_str().unwrap().to_ascii_lowercase().contains("accept-encoding"))
    }
    /// The body with its `Content-Encoding` undone (exactly one coding).
    fn decoded(&self) -> Vec<u8> {
        assert!(self.headers.get_all(header::CONTENT_ENCODING).iter().count() <= 1, "one Content-Encoding at most");
        decode(self.encoding(), &self.body)
    }
}

fn decode(coding: Option<&str>, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    match coding {
        None => out.extend_from_slice(body),
        Some("gzip") => {
            flate2::read::GzDecoder::new(body).read_to_end(&mut out).unwrap();
        }
        Some("br") => {
            brotli::Decompressor::new(body, 4096).read_to_end(&mut out).unwrap();
        }
        Some("zstd") => out = zstd::stream::decode_all(body).unwrap(),
        Some(other) => panic!("unexpected Content-Encoding {other}"),
    }
    out
}

async fn call(app: &axum::Router, method: &str, uri: &str, headers: &[(&str, &str)]) -> Answer {
    let mut b = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let resp = app.clone().oneshot(b.body(Body::empty()).unwrap()).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let body = resp.into_body().collect().await.unwrap().to_bytes().to_vec();
    Answer { status, headers, body }
}

async fn get(uri: &str, accept: Option<&str>) -> Answer {
    let h: Vec<(&str, &str)> = accept.map(|a| vec![("accept-encoding", a)]).unwrap_or_default();
    call(&offline_app(), "GET", uri, &h).await
}

fn raw(path: &str) -> &'static [u8] {
    simmer::assets::get(path).unwrap().bytes
}

const BIG: &str = "js/main.js"; // over 1 KiB: has gzip and Brotli copies

// ----- the pre-compressed assets ------------------------------------------------------------

#[test]
fn text_assets_of_a_kilobyte_or_more_have_both_copies_and_the_others_none() {
    for path in simmer::assets::paths() {
        let a = simmer::assets::get(path).unwrap();
        let text = [".js", ".css", ".svg", ".json", ".html"].iter().any(|e| path.ends_with(e));
        if text && a.bytes.len() >= 1024 {
            let gz = a.gzip.as_ref().unwrap_or_else(|| panic!("{path} has a gzip copy"));
            let br = a.br.as_ref().unwrap_or_else(|| panic!("{path} has a Brotli copy"));
            assert_eq!(decode(Some("gzip"), gz.bytes), a.bytes, "{path}: gzip copy");
            assert_eq!(decode(Some("br"), br.bytes), a.bytes, "{path}: Brotli copy");
            assert!(gz.bytes.len() < a.bytes.len() && br.bytes.len() < a.bytes.len(), "{path}: copies are smaller");
            assert!(a.varies());
        } else {
            assert!(a.gzip.is_none() && a.br.is_none() && !a.varies(), "{path}: no copies (binary or under 1 KiB)");
        }
    }
    // the page as build.rs rewrote it (versioned addresses, css/app.css)
    let index = simmer::assets::index();
    let html = index.bytes;
    assert!(String::from_utf8_lossy(html).contains(&format!("/assets/v/{}/", simmer::assets::version())));
    assert_eq!(decode(Some("br"), index.br.as_ref().unwrap().bytes), html);
    assert_eq!(decode(Some("gzip"), index.gzip.as_ref().unwrap().bytes), html);
}

#[tokio::test]
async fn accept_encoding_picks_one_representation() {
    // (Accept-Encoding, expected Content-Encoding)
    let cases: &[(Option<&str>, Option<&str>)] = &[
        (None, None),
        (Some(""), None),
        (Some("gzip"), Some("gzip")),
        (Some("x-gzip"), Some("gzip")),
        (Some("br"), Some("br")),
        (Some("gzip, deflate, br, zstd"), Some("br")), // a current browser: Brotli is preferred on a tie
        (Some("gzip, deflate"), Some("gzip")),        // older Safari / curl --compressed
        (Some("zstd"), None),                          // no zstd copies are stored
        (Some("deflate"), None),
        (Some("identity"), None),
        (Some("*"), Some("br")),
        (Some("br;q=0, gzip"), Some("gzip")),
        (Some("br;q=0.4, gzip;q=0.5"), Some("gzip")),
        (Some("br;q=0, gzip;q=0"), None),
        (Some("GZIP;Q=1.0"), Some("gzip")),
        (Some("identity;q=0, gzip"), Some("gzip")),
        (Some("*;q=0, identity"), None),
    ];
    for &(accept, want) in cases {
        let a = get(&format!("/assets/{BIG}"), accept).await;
        assert_eq!(a.status, StatusCode::OK, "{accept:?}");
        assert_eq!(a.encoding(), want, "Accept-Encoding {accept:?}");
        assert!(a.varies(), "Vary: Accept-Encoding on every answer of a file with copies ({accept:?})");
        assert_eq!(a.decoded(), raw(BIG), "{accept:?}: the body decodes to the file");
        assert_eq!(a.h(header::CONTENT_TYPE), Some("text/javascript; charset=utf-8"));
        assert_eq!(a.h(header::CACHE_CONTROL), Some("no-cache"), "the caching policy is unchanged");
        assert_eq!(a.h(header::X_CONTENT_TYPE_OPTIONS), Some("nosniff"));
        assert_eq!(a.h(header::CONTENT_LENGTH).map(|v| v.parse::<usize>().unwrap()), Some(a.body.len()), "{accept:?}: Content-Length of the sent body");
    }
}

#[tokio::test]
async fn refusing_every_coding_including_identity_is_406() {
    // tower-http's layer answers 406 when nothing is acceptable (RFC 9110 section 12.5.3); the
    // assets sit behind it like every other route
    for accept in ["identity;q=0", "*;q=0", "zstd;q=0, identity;q=0"] {
        let a = get(&format!("/assets/{BIG}"), Some(accept)).await;
        assert_eq!(a.status, StatusCode::NOT_ACCEPTABLE, "{accept}");
        assert_eq!(a.encoding(), None, "{accept}");
    }
}

#[tokio::test]
async fn every_representation_has_its_own_etag_and_304s_work_per_encoding() {
    let asset = simmer::assets::get(BIG).unwrap();
    let identity = get(&format!("/assets/{BIG}"), None).await;
    let gz = get(&format!("/assets/{BIG}"), Some("gzip")).await;
    let br = get(&format!("/assets/{BIG}"), Some("br")).await;
    let (ti, tg, tb) = (identity.h(header::ETAG).unwrap(), gz.h(header::ETAG).unwrap(), br.h(header::ETAG).unwrap());
    assert_eq!(ti, asset.etag, "the identity tag is the one it always was");
    assert!(!ti.starts_with("W/") && !tg.starts_with("W/") && !tb.starts_with("W/"), "strong validators");
    assert!(ti != tg && tg != tb && ti != tb, "no two representations share a strong ETag: {ti} {tg} {tb}");
    assert_eq!(tg, format!("{}-gz\"", ti.trim_end_matches('"')));
    assert_eq!(tb, format!("{}-br\"", ti.trim_end_matches('"')));

    let app = offline_app();
    for (accept, tag) in [(None, ti), (Some("gzip"), tg), (Some("br"), tb), (Some("gzip, deflate, br, zstd"), tb)] {
        let mut h = vec![("if-none-match", tag)];
        if let Some(a) = accept {
            h.push(("accept-encoding", a));
        }
        let a = call(&app, "GET", &format!("/assets/{BIG}"), &h).await;
        assert_eq!(a.status, StatusCode::NOT_MODIFIED, "{accept:?} with its own tag");
        assert!(a.body.is_empty());
        assert_eq!(a.h(header::ETAG), Some(tag));
        assert!(a.varies(), "a 304 carries the Vary of the 200");
        assert_eq!(a.encoding(), None);
        assert_eq!(a.h(header::CACHE_CONTROL), Some("no-cache"));
        // weak comparison, and a list
        let weak = format!("\"other\", W/{tag}");
        h[0] = ("if-none-match", &weak);
        assert_eq!(call(&app, "GET", &format!("/assets/{BIG}"), &h).await.status, StatusCode::NOT_MODIFIED, "{accept:?} weak");
    }
    // a tag of another representation is not a match: the client gets the body it asked for
    for (accept, other, want) in [(Some("br"), tg, "br"), (Some("gzip"), tb, "gzip"), (Some("gzip"), ti, "gzip"), (None, tb, "")] {
        let mut h = vec![("if-none-match", other)];
        if let Some(a) = accept {
            h.push(("accept-encoding", a));
        }
        let a = call(&app, "GET", &format!("/assets/{BIG}"), &h).await;
        assert_eq!(a.status, StatusCode::OK, "{accept:?} with {other}");
        assert_eq!(a.encoding().unwrap_or(""), want);
        assert_eq!(a.decoded(), raw(BIG));
    }
}

#[tokio::test]
async fn head_answers_carry_the_headers_of_the_get() {
    let app = offline_app();
    for accept in [None, Some("gzip"), Some("br")] {
        let h: Vec<(&str, &str)> = accept.map(|a| vec![("accept-encoding", a)]).unwrap_or_default();
        let g = call(&app, "GET", &format!("/assets/{BIG}"), &h).await;
        let head = call(&app, "HEAD", &format!("/assets/{BIG}"), &h).await;
        assert_eq!(head.status, StatusCode::OK);
        assert!(head.body.is_empty(), "{accept:?}");
        for name in [header::CONTENT_ENCODING, header::CONTENT_LENGTH, header::ETAG, header::VARY, header::CONTENT_TYPE] {
            assert_eq!(head.h(name.clone()), g.h(name.clone()), "{accept:?}: {name}");
        }
    }
}

#[tokio::test]
async fn small_and_binary_assets_are_sent_as_they_are() {
    for path in ["img/mark.svg", "css/login.css", "manifest.json", "img/icon-192.png"] {
        let a = get(&format!("/assets/{path}"), Some("gzip, deflate, br, zstd")).await;
        assert_eq!(a.status, StatusCode::OK, "{path}");
        assert_eq!(a.encoding(), None, "{path}: not compressed by the handler nor by the layer");
        assert!(!a.varies(), "{path}: one representation, no Vary");
        assert_eq!(a.body, raw(path), "{path}");
        assert_eq!(a.h(header::ETAG), Some(simmer::assets::get(path).unwrap().etag.as_str()));
    }
    let a = get("/assets/no/such/file.js", Some("gzip")).await;
    assert_eq!(a.status, StatusCode::NOT_FOUND);
    assert_eq!(a.encoding(), None);
}

#[tokio::test]
async fn the_page_is_negotiated_too() {
    let html = simmer::assets::index().bytes;
    let app = offline_app();
    let mut tags = vec![];
    for (accept, want) in [(None, None), (Some("gzip"), Some("gzip")), (Some("gzip, deflate, br, zstd"), Some("br")), (Some("zstd"), None)] {
        let a = get("/", accept).await;
        assert_eq!(a.status, StatusCode::OK);
        assert_eq!(a.encoding(), want, "{accept:?}");
        assert!(a.varies());
        assert_eq!(a.decoded(), html, "{accept:?}");
        assert_eq!(a.h(header::CONTENT_TYPE), Some("text/html; charset=utf-8"));
        assert_eq!(a.h(header::CACHE_CONTROL), Some("no-cache"), "revalidated on every load");
        let tag = a.h(header::ETAG).expect("an ETag per representation").to_string();
        // a 304 for the representation the client holds, and only for that one
        let mut h = vec![("if-none-match", tag.as_str())];
        if let Some(a) = accept {
            h.push(("accept-encoding", a));
        }
        let again = call(&app, "GET", "/", &h).await;
        assert_eq!(again.status, StatusCode::NOT_MODIFIED, "{accept:?}");
        assert!(again.varies(), "{accept:?}: a 304 carries the Vary of the 200");
        tags.push((want, tag));
    }
    let (identity, gzip, br) = (&tags[0].1, &tags[1].1, &tags[2].1);
    assert!(identity != gzip && gzip != br && identity != br, "the ETag differs per encoding: {tags:?}");
    assert_eq!(&tags[3].1, identity, "zstd is not stored: identity, with its tag");
    let a = call(&app, "GET", "/", &[("if-none-match", br), ("accept-encoding", "gzip")]).await;
    assert_eq!((a.status, a.encoding()), (StatusCode::OK, Some("gzip")), "the Brotli tag does not match the gzip copy");
}

#[tokio::test]
async fn versioned_assets_are_sent_pre_compressed_and_left_alone_by_the_layer() {
    let path = format!("/assets/v/{}/{BIG}", simmer::assets::version());
    let asset = simmer::assets::get(BIG).unwrap();
    for (accept, want, tag) in [(None, None, &asset.etag), (Some("gzip"), Some("gzip"), &asset.gzip.as_ref().unwrap().etag), (Some("gzip, deflate, br, zstd"), Some("br"), &asset.br.as_ref().unwrap().etag)] {
        let a = get(&path, accept).await;
        assert_eq!(a.status, StatusCode::OK, "{accept:?}");
        assert_eq!(a.encoding(), want, "{accept:?}: the stored copy, not the layer's zstd");
        assert_eq!(a.h(header::ETAG), Some(tag.as_str()), "{accept:?}");
        assert_eq!(a.decoded(), raw(BIG));
        assert!(a.varies());
        assert_eq!(a.h(header::CACHE_CONTROL), Some(simmer::assets::IMMUTABLE));
    }
    // css/app.css, the page's one stylesheet, has its copies too
    let a = get(&format!("/assets/v/{}/css/app.css", simmer::assets::version()), Some("br")).await;
    assert_eq!((a.status, a.encoding()), (StatusCode::OK, Some("br")));
    assert_eq!(a.decoded(), raw("css/app.css"));
}

// ----- the compression layer on the API ------------------------------------------------------

fn recipes(n: usize) -> Vec<(String, String)> {
    (0..n)
        .map(|i| {
            (
                format!("recipes/dish-{i:03}.cook"),
                format!(
                    "---\ntitle: Roasted dish number {i}\ndescription: A long enough description of dish {i} so the list is well over a kilobyte.\ntags: [quick, weeknight, tag-{t}]\ncategory: Dinner\nservings: 4\n---\n\nDice @garlic{{2%cloves}} and @onion{{1}}.\n\nFry in @olive oil{{2%tbsp}} for ~{{5%minutes}}.\n",
                    t = i % 7
                ),
            )
        })
        .collect()
}

async fn api_fixture() -> Option<(Fx, axum::Router)> {
    let files = recipes(30);
    let refs: Vec<(&str, &str)> = files.iter().map(|(p, c)| (p.as_str(), c.as_str())).collect();
    let fx = Fx::new(&refs).await?;
    let app = routes::app(fx.svc.clone());
    Some((fx, app))
}

#[tokio::test]
async fn json_answers_are_compressed_by_accept_encoding() {
    let _g = DB_LOCK.lock().await;
    let Some((_fx, app)) = api_fixture().await else { return };
    let plain = call(&app, "GET", "/api/recipes?limit=50", &[]).await;
    assert_eq!(plain.status, StatusCode::OK);
    assert_eq!(plain.encoding(), None, "no Accept-Encoding: identity");
    assert!(plain.body.len() > 4096, "the list is big enough to compress: {} bytes", plain.body.len());
    assert!(plain.varies(), "the answer depends on Accept-Encoding even when it is identity");
    let want: Value = serde_json::from_slice(&plain.body).unwrap();
    for (accept, coding) in [("gzip", "gzip"), ("br", "br"), ("zstd", "zstd"), ("gzip, deflate, br, zstd", "zstd"), ("gzip, deflate, br", "br"), ("br;q=0.5, gzip", "gzip")] {
        let a = call(&app, "GET", "/api/recipes?limit=50", &[("accept-encoding", accept)]).await;
        assert_eq!(a.status, StatusCode::OK, "{accept}");
        assert_eq!(a.encoding(), Some(coding), "{accept}");
        assert!(a.varies(), "{accept}");
        assert!(a.body.len() * 3 < plain.body.len(), "{accept}: {} -> {} bytes", plain.body.len(), a.body.len());
        let got: Value = serde_json::from_slice(&a.decoded()).unwrap();
        assert_eq!(got, want, "{accept}");
    }
    // HEAD: the headers of the GET, no body sent
    let head = call(&app, "HEAD", "/api/recipes?limit=50", &[("accept-encoding", "gzip")]).await;
    assert_eq!(head.status, StatusCode::OK);
    assert_eq!(head.encoding(), Some("gzip"));
    assert!(head.varies());
}

#[tokio::test]
async fn small_json_answers_are_left_alone() {
    let _g = DB_LOCK.lock().await;
    let Some((_fx, app)) = api_fixture().await else { return };
    let a = call(&app, "GET", "/api/version", &[("accept-encoding", "gzip, br, zstd")]).await;
    assert_eq!(a.status, StatusCode::OK);
    assert!(a.body.len() < 1024, "{} bytes", a.body.len());
    assert_eq!(a.encoding(), None);
    assert!(!a.varies());
    serde_json::from_slice::<Value>(&a.body).unwrap();
}

#[tokio::test]
async fn downloads_are_not_compressed_again() {
    let _g = DB_LOCK.lock().await;
    let Some((_fx, app)) = api_fixture().await else { return };
    for uri in ["/api/export", "/api/export?format=zip", "/api/backup/export"] {
        let a = call(&app, "GET", uri, &[("accept-encoding", "gzip, deflate, br, zstd")]).await;
        assert_eq!(a.status, StatusCode::OK, "{uri}: {}", String::from_utf8_lossy(&a.body));
        assert_eq!(a.h(header::CONTENT_TYPE), Some("application/zip"), "{uri}");
        assert_eq!(a.encoding(), None, "{uri}: a zip is sent as it is");
        assert_eq!(&a.body[..2], b"PK", "{uri}: the body is the zip itself");
    }
    // the JSON export is an ordinary answer
    let a = call(&app, "GET", "/api/export?format=json", &[("accept-encoding", "gzip")]).await;
    assert_eq!(a.status, StatusCode::OK);
    assert_eq!(a.encoding(), Some("gzip"));
    serde_json::from_slice::<Value>(&a.decoded()).unwrap();
}

/// A noisy JPEG well over the compression threshold.
fn big_jpeg() -> Vec<u8> {
    let img = image::RgbImage::from_fn(160, 120, |x, y| image::Rgb([(x * 7 + y * 13) as u8, (x * y) as u8, (x ^ y) as u8]));
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
    out.into_inner()
}

#[tokio::test]
async fn pictures_are_not_compressed() {
    let _g = DB_LOCK.lock().await;
    use sha2::{Digest, Sha256};
    let jpeg = big_jpeg();
    assert!(jpeg.len() > 2048, "{} bytes", jpeg.len());
    let h = hex::encode(Sha256::digest(&jpeg));
    let path = format!("images/{}/{h}.jpg", &h[..2]);
    let recipe = format!("---\ntitle: Soup\nimage: {path}\n---\n\nBoil @water{{1%l}}.\n");
    let files: Vec<(&str, &[u8])> = vec![("soup.cook", recipe.as_bytes()), (path.as_str(), jpeg.as_slice())];
    let Some(fx) = Fx::with(&files, |_| {}).await else { return };
    let app = routes::app(fx.svc.clone());
    let a = call(&app, "GET", &format!("/{path}"), &[("accept-encoding", "gzip, deflate, br, zstd")]).await;
    assert_eq!(a.status, StatusCode::OK);
    assert_eq!(a.encoding(), None);
    assert_eq!(a.body, jpeg);
    assert!(!a.varies());
}

#[tokio::test]
async fn an_answer_that_is_already_encoded_passes_through_untouched() {
    // what a proxy in front sees: Simmer's own encoding, once
    let a = get(&format!("/assets/{BIG}"), Some("gzip, deflate, br, zstd")).await;
    assert_eq!(a.encoding(), Some("br"), "the handler's copy, not the layer's zstd");
    assert_eq!(a.body, simmer::assets::get(BIG).unwrap().br.as_ref().unwrap().bytes, "byte for byte the stored copy");
}
