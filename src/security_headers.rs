//! The security headers of every answer: one layer ([`layer`]) on the app, on the setup
//! router and on the shell that dispatches between them.
//!
//! * `X-Content-Type-Options: nosniff`: a browser never guesses a type the answer does not
//!   name, so a text or JSON answer is never run as a script or shown as a page.
//! * `Referrer-Policy: same-origin`: a link out of the page (a recipe's source, a video)
//!   carries no address of this server; requests to the server itself keep `Referer`, which
//!   the cross-site check reads when a browser sends no `Origin` (src/auth.rs).
//! * `X-Frame-Options: DENY`, for browsers that do not read `frame-ancestors`, on every answer
//!   whose policy does not allow framing (see [`frames_allowed`]).
//! * `Content-Security-Policy`: the page and the service worker get [`PAGE_CSP`]
//!   ([`crate::assets::respond_index`], [`crate::assets::respond_sw`], also on their `304`
//!   answers, whose headers a browser copies into what it keeps); every other answer that sets
//!   none gets [`OTHER_CSP`], so a JSON, text or SVG answer opened on its own runs nothing and
//!   cannot be framed. A header a handler set is kept: pictures send `default-src 'none'`.
//!
//! None of these headers is replaced when a handler (or a layer inside) has set it already.
//!
//! **Framing for named sites.** With `server.frame_origins` set, the page (`/`, its `304`, every
//! coding) gets [`page_csp`]: [`PAGE_CSP`] with `frame-ancestors 'self' <origin>...` in place of
//! `frame-ancestors 'none'`, and no `X-Frame-Options` (it cannot name sites; `ALLOW-FROM` is
//! obsolete). Nothing else changes: `frame-ancestors` and `X-Frame-Options` are checked on a
//! document loaded into a frame, not on the scripts, styles, pictures and API answers the framed
//! page fetches, so every other answer keeps `DENY` and its own policy (the service worker too:
//! a worker is never shown in a frame). The rule that keeps the three layers in agreement is
//! stateless: [`layer`] adds `X-Frame-Options: DENY` only when the answer's policy does not let
//! anyone frame it, so an outer layer never puts it back on a page the inner code sent without
//! it. Setup mode never passes origins, so its page cannot be framed.

use axum::extract::Request;
use axum::http::{header, HeaderValue};
use axum::middleware::Next;
use axum::response::Response;

/// The policy of the page (`/`, in setup mode too) and of the service worker: scripts, styles
/// and everything else only from this server, pictures also from `blob:` (a picture chosen
/// for upload, before it is sent) and `data:` (the test picture in Settings). No plugins, no
/// `<base>`, no framing. The page has no inline script or style (docs/UI_HANDBOOK.md); the UI
/// tests send the same policy from their stub server (`CSP` in tests/ui/lib/stub-server.cjs,
/// kept equal by tests/security_headers.rs).
pub const PAGE_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' blob: data:; object-src 'none'; base-uri 'none'; frame-ancestors 'none'";

/// The policy of every other answer that sets none: nothing may load or run, nothing may frame it.
pub const OTHER_CSP: &str = "default-src 'none'; frame-ancestors 'none'";

/// `Referrer-Policy` of every answer.
pub const REFERRER_POLICY: &str = "same-origin";

/// The page's policy for these frame origins (`server.frame_origins`, already checked by
/// [`crate::config::normalize_frame_origin`]): [`PAGE_CSP`] itself when there are none, else
/// [`PAGE_CSP`] with `frame-ancestors 'self' <origin>...` in place of `frame-ancestors 'none'`.
pub fn page_csp(frame_origins: &[String]) -> HeaderValue {
    if frame_origins.is_empty() {
        return HeaderValue::from_static(PAGE_CSP);
    }
    let rest = PAGE_CSP.strip_suffix("frame-ancestors 'none'").expect("PAGE_CSP ends with frame-ancestors 'none'");
    let value = format!("{rest}frame-ancestors 'self' {}", frame_origins.join(" "));
    // the loader lets through nothing a header cannot carry; if it ever did, frame nothing
    HeaderValue::from_str(&value).unwrap_or(HeaderValue::from_static(PAGE_CSP))
}

/// True when this `Content-Security-Policy` value lets some page frame the answer: it has a
/// `frame-ancestors` directive whose sources are anything but `'none'`. A policy without the
/// directive, or one that cannot be read, counts as not allowing it.
pub fn frames_allowed(csp: &HeaderValue) -> bool {
    let Ok(text) = csp.to_str() else { return false };
    text.split([';', ',']).map(str::trim).any(|d| {
        let mut words = d.split_ascii_whitespace();
        words.next().is_some_and(|n| n.eq_ignore_ascii_case("frame-ancestors")) && words.any(|w| !w.eq_ignore_ascii_case("'none'"))
    })
}

/// The middleware: adds each header that the answer does not carry yet; `X-Frame-Options:
/// DENY` only when the answer's policy (its own, or [`OTHER_CSP`]) does not allow framing.
pub async fn layer(req: Request, next: Next) -> Response {
    let mut resp = next.run(req).await;
    let h = resp.headers_mut();
    h.entry(header::X_CONTENT_TYPE_OPTIONS).or_insert(HeaderValue::from_static("nosniff"));
    h.entry(header::REFERRER_POLICY).or_insert(HeaderValue::from_static(REFERRER_POLICY));
    let csp = h.entry(header::CONTENT_SECURITY_POLICY).or_insert(HeaderValue::from_static(OTHER_CSP));
    if !frames_allowed(csp) {
        h.entry(header::X_FRAME_OPTIONS).or_insert(HeaderValue::from_static("DENY"));
    }
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_policy_names_the_frame_origins_and_nothing_else_changes() {
        assert_eq!(page_csp(&[]), PAGE_CSP);
        let two = ["https://dash.example.org".to_string(), "http://10.0.0.5:8123".to_string()];
        let v = page_csp(&two);
        assert_eq!(
            v.to_str().unwrap(),
            "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' blob: data:; object-src 'none'; base-uri 'none'; frame-ancestors 'self' https://dash.example.org http://10.0.0.5:8123"
        );
        assert!(frames_allowed(&v));
        for none in [PAGE_CSP, OTHER_CSP, "default-src 'none'", "frame-ancestors  'NONE' ", "", "default-src 'none'; frame-ancestorsx https://a.example"] {
            assert!(!frames_allowed(&HeaderValue::from_static(none)), "{none:?}");
        }
        assert!(frames_allowed(&HeaderValue::from_static("default-src 'none'; FRAME-ANCESTORS 'self'")));
    }
}

/// `Cache-Control: no-store` on an answer that carries a secret (the MCP token, the settings),
/// for a route's `.layer(axum::middleware::map_response(no_store))`.
pub async fn no_store(mut resp: Response) -> Response {
    resp.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}
