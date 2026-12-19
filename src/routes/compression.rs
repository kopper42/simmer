//! Response compression for dynamic answers (the JSON API, `/mcp`, error pages):
//! docs/HTTPS_ROLLOUT.md, section 1b.
//!
//! **Levels.** One level applies to every coding (tower-http has one setting), and the client's
//! preference picks the coding (zstd, then Brotli, then gzip when they tie: current Chrome and
//! Firefox get zstd, Safari Brotli, curl and most libraries gzip). Measured in release mode on a
//! Ryzen 9 5900X, through this layer, on the real bodies of a 200-recipe library (CPU per
//! response; size as a share of the 40,054-byte `GET /api/recipes?limit=50`):
//!
//! | level | zstd           | Brotli          | gzip           |
//! |------:|----------------|-----------------|----------------|
//! |     1 | 31 µs, 12.5 %  | 92 µs, 13.2 %   | 45 µs, 19.2 %  |
//! |     2 | 37 µs, 12.6 %  | 650 µs, 12.7 %  | 64 µs, 13.8 %  |
//! |     3 | 63 µs, 12.5 %  | 660 µs, 12.4 %  | 96 µs, 13.3 %  |
//! |     4 | 360 µs, 12.5 % | 230 µs, 12.1 %  | 120 µs, 13.1 % |
//! |     6 | 400 µs, 11.9 % | 710 µs, 11.7 %  | 150 µs, 12.6 % |
//!
//! Level 1 keeps every coding under 0.1 ms, against 4 to 15 ms for the request itself; any
//! higher level makes one of the three several times dearer (Brotli 2 and 3, zstd from 4 on)
//! for a few hundred bytes. On the 14,680-byte `GET /api/recipes/{id}` level 1 costs 16 to
//! 40 µs (17.6 % zstd, 18.8 % Brotli, 22.5 % gzip).
//!
//! **Left alone:** bodies under [`MIN_BYTES`]; anything with `Content-Encoding` already (the
//! layer never encodes twice, and a proxy in front passes such answers through); the web UI's
//! page and assets (src/assets.rs sends its own pre-compressed copies) and recipe pictures, by
//! path ([`mark_uncompressed`]); downloads (`Content-Disposition: attachment`: the export and
//! backup zips); already-compressed or streaming types ([`incompressible_type`]).

use axum::extract::Request;
use axum::http::{header, Response};
use axum::middleware::Next;
use tower_http::compression::predicate::Predicate;
use tower_http::compression::{CompressionLayer, CompressionLevel};

/// Smallest body worth compressing: a smaller one fits in one packet either way. The same
/// threshold applies to the pre-compressed assets (build.rs).
pub const MIN_BYTES: u64 = 1024;

/// Response extension: never compress this answer.
#[derive(Debug, Clone, Copy)]
pub struct Uncompressed;

/// Paths whose answers this layer must not touch: `/`, `/sw.js` and `/assets/*` negotiate their
/// own pre-compressed copies (src/assets.rs), `/images/*` are JPEG, PNG and WebP pictures.
pub fn skipped_path(path: &str) -> bool {
    path == "/" || path == "/sw.js" || path.starts_with("/assets/") || path.starts_with("/images/")
}

/// Middleware (inside the compression layer): marks the answers of [`skipped_path`]s.
pub async fn mark_uncompressed(req: Request, next: Next) -> axum::response::Response {
    let skip = skipped_path(req.uri().path());
    let mut res = next.run(req).await;
    if skip {
        res.extensions_mut().insert(Uncompressed);
    }
    res
}

/// Content types that are compressed already, or streamed (Server-Sent Events must reach
/// the client event by event, not when a compressor's buffer fills).
pub fn incompressible_type(content_type: &str) -> bool {
    // compared without regard to ASCII case, and without a lowercase copy per answer
    let ct = content_type.split(';').next().unwrap_or("").trim();
    let is = |t: &str| ct.eq_ignore_ascii_case(t);
    let starts = |p: &str| starts_with_ignore_ascii_case(ct, p);
    (starts("image/") && !is("image/svg+xml"))
        || starts("audio/")
        || starts("video/")
        || starts("font/")
        || is("text/event-stream")
        || starts("application/grpc")
        || ["application/zip", "application/gzip", "application/x-gzip", "application/zstd", "application/octet-stream"].iter().any(|t| is(t))
}

/// `s.to_ascii_lowercase().starts_with(prefix)` for a lowercase `prefix`, without the copy.
fn starts_with_ignore_ascii_case(s: &str, prefix: &str) -> bool {
    s.len() >= prefix.len() && s.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

/// Which answers [`layer`] compresses (see the module comment).
#[derive(Debug, Clone, Copy)]
pub struct Compressible;

impl Predicate for Compressible {
    fn should_compress<B>(&self, res: &Response<B>) -> bool
    where
        B: axum::body::HttpBody,
    {
        if res.extensions().get::<Uncompressed>().is_some() {
            return false;
        }
        let h = res.headers();
        if h.get(header::CONTENT_DISPOSITION).and_then(|v| v.to_str().ok()).is_some_and(|v| starts_with_ignore_ascii_case(v.trim_start(), "attachment")) {
            return false;
        }
        if h.get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(incompressible_type) {
            return false;
        }
        // Content-Length first: an answer to HEAD has an empty body but the length of the GET
        // body, and must carry the same headers as the GET would.
        let size = h.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok()).or_else(|| res.body().size_hint().exact());
        // unknown size (a streamed body): compress
        size.is_none_or(|n| n >= MIN_BYTES)
    }
}

/// The layer: gzip, Brotli and zstd at level 1 (measured, see the module comment), for the
/// answers [`Compressible`] accepts. tower-http itself skips answers that already carry
/// `Content-Encoding` or `Content-Range`, and adds `Vary: Accept-Encoding` to what it compresses.
pub fn layer() -> CompressionLayer<Compressible> {
    CompressionLayer::new().gzip(true).br(true).zstd(true).quality(CompressionLevel::Precise(1)).compress_when(Compressible)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{HeaderValue, Request, StatusCode};
    use axum::response::IntoResponse;
    use axum::routing::get;
    use axum::Router;
    use tower::ServiceExt;

    fn res(ct: &str, len: usize) -> Response<Body> {
        ([(header::CONTENT_TYPE, ct.to_string())], vec![b'a'; len]).into_response()
    }

    #[test]
    fn the_predicate() {
        let p = Compressible;
        assert!(p.should_compress(&res("application/json", 1024)));
        assert!(p.should_compress(&res("text/html; charset=utf-8", 5000)));
        assert!(p.should_compress(&res("image/svg+xml", 5000)));
        assert!(!p.should_compress(&res("application/json", 1023)), "small bodies");
        for ct in ["image/jpeg", "image/png", "image/webp", "application/zip", "application/gzip", "text/event-stream", "font/woff2", "application/octet-stream", "Application/ZIP"] {
            assert!(!p.should_compress(&res(ct, 100_000)), "{ct}");
        }
        let mut r = res("application/json", 100_000);
        r.headers_mut().insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("attachment; filename=\"x.json\""));
        assert!(!p.should_compress(&r), "downloads");
        let mut r = res("text/plain", 100_000);
        r.headers_mut().insert(header::CONTENT_DISPOSITION, HeaderValue::from_static("inline; filename=\"x.cook\""));
        assert!(p.should_compress(&r), "inline text is an ordinary answer");
        let mut r = res("application/json", 100_000);
        r.extensions_mut().insert(Uncompressed);
        assert!(!p.should_compress(&r), "marked by path");
        // HEAD: empty body, Content-Length of the GET
        let mut r = res("application/json", 0);
        r.headers_mut().insert(header::CONTENT_LENGTH, HeaderValue::from_static("40000"));
        assert!(p.should_compress(&r));
        // a stream of unknown length
        let r = ([(header::CONTENT_TYPE, "application/json")], Body::from_stream(futures_util::stream::iter([Ok::<_, std::io::Error>(vec![b'a'; 10])]))).into_response();
        assert!(p.should_compress(&r));
    }

    #[test]
    fn skipped_paths() {
        for p in ["/", "/sw.js", "/assets/js/main.js", "/images/ab/cd.jpg"] {
            assert!(skipped_path(p), "{p}");
        }
        for p in ["/api/recipes", "/mcp", "/health", "/assetsx", "/api/images"] {
            assert!(!skipped_path(p), "{p}");
        }
    }

    async fn through_layer(router: Router, uri: &str, accept: &str) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        use http_body_util::BodyExt;
        let app = router.layer(axum::middleware::from_fn(mark_uncompressed)).layer(layer());
        let r = app.oneshot(Request::get(uri).header(header::ACCEPT_ENCODING, accept).body(Body::empty()).unwrap()).await.unwrap();
        let (parts, body) = r.into_parts();
        (parts.status, parts.headers, body.collect().await.unwrap().to_bytes().to_vec())
    }

    #[tokio::test]
    async fn the_layer_skips_marked_paths_and_encoded_answers() {
        let text = || async { ([(header::CONTENT_TYPE, "text/plain")], "hello ".repeat(1000)) };
        let router = Router::new().route("/api/x", get(text)).route("/images/x", get(text)).route("/assets/x", get(text));
        let (_, h, b) = through_layer(router.clone(), "/api/x", "gzip").await;
        assert_eq!(h.get(header::CONTENT_ENCODING).unwrap(), "gzip");
        assert!(b.len() < 1000);
        for uri in ["/images/x", "/assets/x"] {
            let (_, h, b) = through_layer(router.clone(), uri, "gzip, br, zstd").await;
            assert!(h.get(header::CONTENT_ENCODING).is_none(), "{uri}");
            assert_eq!(b.len(), 6000, "{uri}");
        }
        // an answer that is encoded already is passed through byte for byte
        let encoded: &'static [u8] = b"\x1f\x8b pretend this is gzip, longer than the minimum size ...........";
        let body = encoded.repeat(20);
        let b2 = body.clone();
        let router = Router::new().route("/api/enc", get(move || async move { ([(header::CONTENT_TYPE, "application/json"), (header::CONTENT_ENCODING, "gzip")], b2) }));
        let (_, h, b) = through_layer(router, "/api/enc", "zstd, br").await;
        assert_eq!(h.get_all(header::CONTENT_ENCODING).iter().collect::<Vec<_>>(), vec!["gzip"]);
        assert_eq!(b, body);
    }
}
