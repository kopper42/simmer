//! Static web UI assets (`static/assets/**`) and the page at `/` (`static/index.html`),
//! embedded at compile time and served by `GET /assets/{*path}` and `GET /`.
//!
//! build.rs walks `static/assets` and generates the list (`$OUT_DIR/assets.rs`), so adding a
//! CSS or JS file needs no Rust change. Lookups are exact matches against the embedded list, so
//! `..`, absolute paths, encoded separators and anything else not embedded is a plain `404`.
//! Every asset answer carries `X-Content-Type-Options: nosniff`, and a matching
//! `If-None-Match` is answered `304`.
//!
//! **Caching.** Each file has two addresses:
//! * `/assets/<path>`: `Cache-Control: no-cache` (the browser keeps a copy but revalidates it on
//!   every use, so a new release is picked up at once). Icons, the manifest and anything a
//!   bookmark or another site may hold use this one.
//! * `/assets/v/<version>/<path>`, where `<version>` is [`version()`], one value for the whole
//!   build that changes whenever any file changes (build.rs): `Cache-Control: public,
//!   max-age=31536000, immutable`, so a browser uses its copy without asking again. The page
//!   links its scripts and styles at these addresses (build.rs rewrites them into the page), and
//!   the modules import each other with relative specifiers, so everything the page loads stays
//!   under one version. A request for any other version is `404` with `Cache-Control: no-cache`:
//!   the files of an earlier build are not kept, and serving today's file under yesterday's
//!   version would mix two builds in one page (and could leave today's file cached forever under
//!   the old name). A page opened before an upgrade keeps working with what it has already
//!   loaded; a module it loads later fails to load, and the page says so and offers to reload
//!   (`withModule` in core/ui.js, the router's "could not be loaded" banner).
//! * The page itself (`GET /`) has an `ETag` per representation and `Cache-Control: no-cache`,
//!   so a browser always revalidates it and never runs an old page that names files of a build
//!   that is gone; a matching `If-None-Match` gets `304`. It carries the page's
//!   `Content-Security-Policy` (src/security_headers.rs), on the `304` too, as does the worker.
//!
//! **The service worker** (`GET /sw.js`, [`respond_sw`]). While `[shopping] offline` is on, the
//! answer is the worker build.rs made from `static/sw.js`: it keeps `/` and every address in
//! [`sw_precache`] so the page opens without the server (docs/SHOPPING_LISTS.md section 8a).
//! While it is off (the default), the answer is `static/sw-off.js`, a worker that unregisters
//! itself and deletes what was kept: a browser asks for `/sw.js` again whenever the page is
//! opened, so switching the setting off cleans every browser that comes back. Both are
//! `Cache-Control: no-cache` with an `ETag`, so a browser never runs an old worker from its HTTP
//! cache. The worker is served at the root because a worker controls only the paths below its
//! own address.
//!
//! **Compression.** Text files of 1 KiB or more are also embedded as gzip and Brotli copies,
//! made once by build.rs. The answer is the one representation the request's `Accept-Encoding`
//! prefers ([`negotiate`]), with `Content-Encoding` and `Vary: Accept-Encoding`. Each
//! representation has its own strong `ETag` (`"<digest>"`, `"<digest>-gz"`, `"<digest>-br"`),
//! and `If-None-Match` is compared with the tag of the representation that would be sent, so a
//! `304` always refers to the body the client holds. The response compression layer
//! (src/routes/compression.rs) leaves these routes alone.

use std::collections::HashMap;
use std::sync::OnceLock;

use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};

/// One generated entry: (path, bytes, first 32 hex digits of their SHA-256, gzip copy,
/// Brotli copy).
type Generated = (&'static str, &'static [u8], &'static str, Option<&'static [u8]>, Option<&'static [u8]>);

mod generated {
    use super::Generated;
    include!(concat!(env!("OUT_DIR"), "/assets.rs"));
}

/// A content coding this module can send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Coding {
    Identity,
    Gzip,
    Brotli,
}

impl Coding {
    fn header(self) -> Option<HeaderValue> {
        match self {
            Coding::Identity => None,
            Coding::Gzip => Some(HeaderValue::from_static("gzip")),
            Coding::Brotli => Some(HeaderValue::from_static("br")),
        }
    }
}

/// One stored representation of a file: its bytes and its strong validator.
#[derive(Debug)]
pub struct Representation {
    pub bytes: &'static [u8],
    /// `"` + digest of the uncompressed file + `-gz` / `-br` for a compressed copy + `"`.
    pub etag: String,
}

/// One embedded file.
#[derive(Debug)]
pub struct Asset {
    pub bytes: &'static [u8],
    pub content_type: &'static str,
    /// Strong validator of the uncompressed bytes: `"` + the first 32 hex digits of their
    /// SHA-256 + `"`.
    pub etag: String,
    pub gzip: Option<Representation>,
    pub br: Option<Representation>,
}

impl Asset {
    fn from_generated(&(path, bytes, digest, gz, br): &Generated) -> Asset {
        let rep = |b: Option<&'static [u8]>, suffix: &str| b.map(|bytes| Representation { bytes, etag: format!("\"{digest}-{suffix}\"") });
        Asset { bytes, content_type: content_type_for(path), etag: format!("\"{digest}\""), gzip: rep(gz, "gz"), br: rep(br, "br") }
    }

    /// True when there is more than one representation, so the answer depends on
    /// `Accept-Encoding` and must say so in `Vary`.
    pub fn varies(&self) -> bool {
        self.gzip.is_some() || self.br.is_some()
    }

    /// The representation to send for these request headers: its coding, bytes and `ETag`.
    pub fn select(&self, headers: &HeaderMap) -> (Coding, &'static [u8], &str) {
        match negotiate(headers, self.gzip.is_some(), self.br.is_some()) {
            Coding::Brotli => {
                let r = self.br.as_ref().expect("negotiated only when present");
                (Coding::Brotli, r.bytes, &r.etag)
            }
            Coding::Gzip => {
                let r = self.gzip.as_ref().expect("negotiated only when present");
                (Coding::Gzip, r.bytes, &r.etag)
            }
            Coding::Identity => (Coding::Identity, self.bytes, &self.etag),
        }
    }
}

/// The `Content-Type` for a file name, by extension. Unknown extensions are served as
/// `application/octet-stream` (with `nosniff`, the browser will not execute them).
pub fn content_type_for(path: &str) -> &'static str {
    let ext = path.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "css" => "text/css; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "svg" => "image/svg+xml",
        "json" => "application/json",
        "html" => "text/html; charset=utf-8",
        "txt" => "text/plain; charset=utf-8",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    }
}

fn table() -> &'static HashMap<&'static str, Asset> {
    static TABLE: OnceLock<HashMap<&'static str, Asset>> = OnceLock::new();
    TABLE.get_or_init(|| generated::ASSETS.iter().map(|g| (g.0, Asset::from_generated(g))).collect())
}

/// The embedded file at `path` (relative to `static/assets`, `/`-separated), if any.
pub fn get(path: &str) -> Option<&'static Asset> {
    table().get(path)
}

/// The asset version of this build: `/assets/v/<version>/...` (see the module comment).
pub fn version() -> &'static str {
    generated::ASSET_VERSION
}

/// The stylesheets that build.rs concatenated into `css/app.css`, in cascade order (the order
/// `static/index.html` links them).
pub fn core_css() -> &'static [&'static str] {
    generated::CORE_CSS
}

/// The page at `/` (`static/index.html` as build.rs rewrote it).
pub fn index() -> &'static Asset {
    static INDEX: OnceLock<Asset> = OnceLock::new();
    INDEX.get_or_init(|| Asset::from_generated(&generated::INDEX))
}

/// The service worker of this build (`static/sw.js` as build.rs filled it in).
pub fn sw() -> &'static Asset {
    static SW: OnceLock<Asset> = OnceLock::new();
    SW.get_or_init(|| Asset::from_generated(&generated::SW))
}

/// The worker that unregisters itself and deletes what was kept (`static/sw-off.js`).
pub fn sw_off() -> &'static Asset {
    static SW_OFF: OnceLock<Asset> = OnceLock::new();
    SW_OFF.get_or_init(|| Asset::from_generated(&generated::SW_OFF))
}

/// The identity of this build's service worker, which names its cache: made from the asset
/// version and the digest of the page, so it changes when either does.
pub fn sw_shell() -> &'static str {
    generated::SW_SHELL
}

/// Every address the service worker keeps: `/`, then the styles and every script at their
/// versioned addresses, and the icons and the manifest at their plain ones.
pub fn sw_precache() -> &'static [&'static str] {
    generated::SW_PRECACHE
}

/// Every embedded path, sorted (for tests and diagnostics).
pub fn paths() -> Vec<&'static str> {
    let mut v: Vec<_> = table().keys().copied().collect();
    v.sort_unstable();
    v
}

/// True when an `If-None-Match` header value matches `etag` (`*`, or a comma-separated list
/// of entity tags, weak or strong; comparison is weak as RFC 9110 requires for this header).
pub(crate) fn none_match(header_value: &str, etag: &str) -> bool {
    header_value.split(',').map(str::trim).any(|t| t == "*" || t.trim_start_matches("W/") == etag)
}

/// The coding to send, from `Accept-Encoding` (RFC 9110 section 12.5.3), given which copies
/// exist: the acceptable coding with the highest q-value, Brotli before gzip before identity
/// when they tie. `*` stands for every coding not named. No header, or one that names nothing
/// usable, means identity. When even identity is refused (`identity;q=0` or `*;q=0`) and no
/// copy fits, identity is sent anyway (the response compression layer in front answers such a
/// request `406` before this matters).
pub fn negotiate(headers: &HeaderMap, gzip: bool, br: bool) -> Coding {
    let mut q_br = None;
    let mut q_gzip = None;
    let mut q_identity = None;
    let mut q_any = None;
    for part in headers.get_all(header::ACCEPT_ENCODING).iter().filter_map(|v| v.to_str().ok()).flat_map(|s| s.split(',')) {
        let mut it = part.split(';');
        let coding = it.next().unwrap_or("").trim();
        let mut q = 1.0f32;
        for param in it {
            if let Some((k, v)) = param.split_once('=')
                && k.trim().eq_ignore_ascii_case("q")
            {
                q = v.trim().parse().unwrap_or(0.0);
            }
        }
        // codings are case-insensitive (RFC 9110 section 8.4.1); compared without a lowercase copy
        let is = |c: &str| coding.eq_ignore_ascii_case(c);
        let slot = if is("br") {
            &mut q_br
        } else if is("gzip") || is("x-gzip") {
            &mut q_gzip
        } else if is("identity") {
            &mut q_identity
        } else if coding == "*" {
            &mut q_any
        } else {
            continue;
        };
        *slot = Some(slot.map_or(q, |old: f32| old.max(q)));
    }
    let any = q_any.unwrap_or(0.0);
    let q_br = if br { q_br.unwrap_or(any) } else { 0.0 };
    let q_gzip = if gzip { q_gzip.unwrap_or(any) } else { 0.0 };
    // identity is acceptable unless refused by name, or by `*;q=0` without being named
    let q_identity = q_identity.unwrap_or(if q_any == Some(0.0) { 0.0 } else { 0.001 });
    let best = q_br.max(q_gzip).max(q_identity);
    if best <= 0.0 {
        Coding::Identity
    } else if q_br == best {
        Coding::Brotli
    } else if q_gzip == best {
        Coding::Gzip
    } else {
        Coding::Identity
    }
}

/// The negotiated representation of `asset` with `extra` headers, or `304` when
/// `If-None-Match` matches its `ETag`.
fn answer(asset: &'static Asset, headers: &HeaderMap, extra: &[(header::HeaderName, HeaderValue)]) -> Response {
    answer_tagged(asset, headers, extra, "")
}

/// [`answer`] with `suffix` added inside the quotes of each `ETag` (empty: the tag as built).
fn answer_tagged(asset: &'static Asset, headers: &HeaderMap, extra: &[(header::HeaderName, HeaderValue)], suffix: &str) -> Response {
    let (coding, bytes, tag) = asset.select(headers);
    let tagged;
    let tag = if suffix.is_empty() {
        tag
    } else {
        tagged = format!("{}-{suffix}\"", tag.trim_end_matches('"'));
        tagged.as_str()
    };
    let mut h = HeaderMap::new();
    for (k, v) in extra {
        h.insert(k.clone(), v.clone());
    }
    if asset.varies() {
        h.insert(header::VARY, HeaderValue::from_static("accept-encoding"));
    }
    h.insert(header::ETAG, HeaderValue::from_str(tag).expect("hex etag is a valid header value"));
    if let Some(inm) = headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok())
        && none_match(inm, tag)
    {
        return (StatusCode::NOT_MODIFIED, h).into_response();
    }
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(asset.content_type));
    if let Some(enc) = coding.header() {
        h.insert(header::CONTENT_ENCODING, enc);
    }
    (StatusCode::OK, h, bytes).into_response()
}

/// `Cache-Control` of a versioned address of the current build.
pub const IMMUTABLE: &str = "public, max-age=31536000, immutable";

/// Answer `GET`/`HEAD /assets/{path}`: `path` is a file (`no-cache`) or `v/<version>/` and a
/// file (`immutable` for this build's version, `404` for any other).
pub fn respond(path: &str, headers: &HeaderMap) -> Response {
    let nosniff = (header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    let no_cache = (header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    let not_found = |message: &'static str| {
        (StatusCode::NOT_FOUND, [nosniff.clone(), no_cache.clone(), (header::CONTENT_TYPE, HeaderValue::from_static("text/plain; charset=utf-8"))], message).into_response()
    };
    let (file, cache) = match path.strip_prefix("v/") {
        Some(rest) => match rest.split_once('/') {
            Some((v, file)) if v == version() => (file, HeaderValue::from_static(IMMUTABLE)),
            // another build's files are not kept (see the module comment)
            Some(_) => return not_found("not found: this file belongs to another version of Simmer; reload the page\n"),
            None => return not_found("not found\n"),
        },
        None => (path, HeaderValue::from_static("no-cache")),
    };
    let Some(asset) = get(file) else {
        return not_found("not found\n");
    };
    answer(asset, headers, &[nosniff, (header::CACHE_CONTROL, cache)])
}

/// Answer `GET`/`HEAD /`: the web UI's page in the negotiated coding, with its `ETag` and
/// `Cache-Control: no-cache` (revalidated on every load), `304` on a matching `If-None-Match`.
///
/// `frame_origins` (`server.frame_origins`; setup mode passes none) are the sites that may
/// frame the page: its policy is then [`crate::security_headers::page_csp`] of them, and the
/// security layer adds no `X-Frame-Options`. They are also folded into the `ETag`
/// (`"<digest>[-gz|-br]-f<hash>"`): a browser that kept the page from before the setting
/// changed gets a full `200` with the current headers, not a `304`. A `304` replaces only the
/// headers it carries in what the browser kept, so a `304` would leave a kept
/// `X-Frame-Options: DENY` in place (browsers ignore it next to a `frame-ancestors`, by the
/// HTML standard, but the new tag does not rely on that). With no origins the tag and the
/// headers are exactly those of before.
pub fn respond_index(headers: &HeaderMap, frame_origins: &[String]) -> Response {
    let csp = (header::CONTENT_SECURITY_POLICY, crate::security_headers::page_csp(frame_origins));
    let suffix = frame_tag(frame_origins);
    answer_tagged(index(), headers, &[(header::CACHE_CONTROL, HeaderValue::from_static("no-cache")), csp], &suffix)
}

/// The `ETag` suffix of the page for these frame origins: empty for none, else `f` and the first
/// 16 hex digits of the SHA-256 of the origins, one per line.
fn frame_tag(frame_origins: &[String]) -> String {
    use sha2::{Digest, Sha256};
    if frame_origins.is_empty() {
        return String::new();
    }
    let digest = Sha256::digest(frame_origins.join("\n").as_bytes());
    let hex: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    format!("f{hex}")
}

/// Answer `GET`/`HEAD /sw.js`: this build's service worker when `offline` (the setting
/// `[shopping] offline`, with the lists on), else the worker that removes itself. Always
/// `Cache-Control: no-cache` and `nosniff`, with an `ETag` and `304` on a matching
/// `If-None-Match`; see the module comment.
pub fn respond_sw(offline: bool, headers: &HeaderMap) -> Response {
    let worker = if offline { sw() } else { sw_off() };
    answer(worker, headers, &[(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")), (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")), page_csp()])
}

/// The page's `Content-Security-Policy` ([`crate::security_headers::PAGE_CSP`]), sent with the
/// worker on `200` and `304` alike (and with the page when no site may frame it, through
/// [`crate::security_headers::page_csp`]): a browser copies the headers of a `304` into
/// the copy it keeps, so a `304` without it would leave the kept page with another policy.
fn page_csp() -> (header::HeaderName, HeaderValue) {
    (header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(crate::security_headers::PAGE_CSP))
}
