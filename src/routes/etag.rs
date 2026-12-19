//! Conditional `GET` for the read-only index endpoints (`/api/tags`, `/api/categories`,
//! `/api/facets`, `/api/recipes`, `/api/recipes/{id}`): a weak `ETag`, and `304 Not Modified`
//! for a matching `If-None-Match` (docs/MCP.md, "Conditional requests").
//!
//! **What the validator is made of.** Every input of these bodies is a row of the index (the
//! recipes, their child rows and diagnostics, the tags, `image_files`, the taxonomy's
//! projection in `repo_state`), plus, for the tag listing, the definitions file read from Git
//! at the indexed commit when the index predates its revision key. None depends on the caller,
//! the access settings, the pending uploads, the AI settings or the clock. All of it is
//! written in one transaction (`AppService::apply_plan`), which raises
//! [`db::STATE_INDEX_GENERATION`]. The validator hashes:
//!
//! * the build ([`BUILD`]: version, commit, dirty flag, build time) and
//!   [`db::INDEX_FORMAT_VERSION`]: a new binary over an unchanged index answers anew (its
//!   serialization may differ);
//! * [`db::IndexValidatorState`]: the generation, the stored format version, the indexed
//!   commit and the time of the last index write (two databases, or a restored backup, at the
//!   same generation still differ there);
//! * the route and its normalized parameters (the parsed query, the recipe reference), plus
//!   the clone's directory for the tag listing.
//!
//! **Read order.** The state is read before the payload, in one statement. A reindex that
//! commits in between gives a body newer than its tag; the next revalidation sends that older
//! tag, which no longer matches, and costs one full answer. The reverse (an older body under a
//! newer tag, which would be revalidated for ever) cannot happen: every payload statement
//! starts after the state statement, so it sees at least that commit, on PostgreSQL (each
//! statement takes a new snapshot) and on SQLite (each read outside a transaction sees the
//! last commit of the WAL).
//!
//! **Weak only.** The compression layer in front (src/routes/compression.rs) sends identity
//! and compressed bodies of the same answer, which cannot share a strong tag. It leaves `ETag`
//! and `304` answers alone and does not add a second `Accept-Encoding` to `Vary`.
//!
//! **Who may ask.** The gate (`routes::auth`) has authorized the request before a handler
//! runs, so a refused, logged-out or revoked caller gets the gate's 401/403, never a 304. With
//! `access.read` open to anyone the answer is the same for everyone and needs no credential:
//! `Cache-Control: no-cache` (a shared cache may keep it but asks again every time, so a later
//! change of the access settings takes effect at once). Otherwise
//! `Cache-Control: private, no-cache` and `Vary: Cookie, Accept-Encoding`.

use std::future::Future;

use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::access::{Group, Level};
use crate::db;
use crate::error::AppResult;
use crate::models::ListQuery;
use crate::service::AppService;

/// The build, as far as it can change a body: version, commit, dirty flag and build time.
pub const BUILD: &str = concat!(env!("CARGO_PKG_VERSION"), "/", env!("SIMMER_GIT_SHA"), "/", env!("SIMMER_GIT_DIRTY"), "/", env!("SIMMER_BUILD_TIME"));

/// The weak validator (`W/"…"`, 32 hex digits) of one answer. `route` names the endpoint,
/// `params` its normalized parameters.
pub fn validator(build: &str, format_version: i32, state: &db::IndexValidatorState, route: &str, params: &[&str]) -> String {
    // Each field goes into the hash as is, with its length in front (and a presence byte for
    // an optional one, a count for the parameters), so no two different inputs feed the same
    // bytes; no JSON text is built for it.
    fn text(h: &mut Sha256, s: &str) {
        h.update((s.len() as u64).to_le_bytes());
        h.update(s.as_bytes());
    }
    fn opt(h: &mut Sha256, s: Option<&str>) {
        match s {
            None => h.update([0u8]),
            Some(s) => {
                h.update([1u8]);
                text(h, s);
            }
        }
    }
    let mut h = Sha256::new();
    text(&mut h, "simmer-index-etag-2");
    text(&mut h, build);
    h.update(format_version.to_le_bytes());
    opt(&mut h, state.generation.as_deref());
    opt(&mut h, state.format_version.as_deref());
    opt(&mut h, state.indexed_head.as_deref());
    opt(&mut h, state.last_indexed_at.as_deref());
    text(&mut h, route);
    h.update((params.len() as u64).to_le_bytes());
    for p in params {
        text(&mut h, p);
    }
    let digest = h.finalize();
    format!("W/\"{}\"", hex::encode(&digest[..16]))
}

/// The identity of a recipe-list query: its fields in a fixed order (so the order of the
/// parameters in the URL and unknown parameters do not matter). `paging`: `limit` and
/// `offset` count (the facets ignore them).
pub fn list_query_identity(q: &ListQuery, paging: bool) -> String {
    let (limit, offset) = if paging { (q.limit, q.offset) } else { (None, None) };
    serde_json::json!([q.q, q.tag, q.tags, q.category, q.ingredient, q.variation, q.adapted_from, limit, offset]).to_string()
}

/// What `If-None-Match` asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Condition {
    /// No header (or none that could be read).
    Absent,
    /// `*`: any current representation.
    Any,
    /// A list of entity tags, as opaque tags with their quotes (weak or strong: the comparison
    /// is weak).
    Tags(Vec<String>),
}

impl Condition {
    pub fn from_headers(headers: &HeaderMap) -> Self {
        let mut tags = vec![];
        let mut seen = false;
        for v in headers.get_all(header::IF_NONE_MATCH) {
            let Ok(s) = v.to_str() else { continue };
            seen = true;
            match parse_list(s) {
                None => return Condition::Any,
                Some(mut t) => tags.append(&mut t),
            }
        }
        if seen {
            Condition::Tags(tags)
        } else {
            Condition::Absent
        }
    }

    /// Weak comparison (RFC 9110 section 8.8.3.2): the opaque tags are equal, whether either
    /// is weak or not.
    pub fn matches(&self, etag: &str) -> bool {
        let opaque = etag.strip_prefix("W/").unwrap_or(etag);
        match self {
            Condition::Tags(t) => t.iter().any(|x| x == opaque),
            _ => false,
        }
    }
}

/// The entity tags of one `If-None-Match` field value (`#entity-tag`, RFC 9110 section
/// 13.1.2), as opaque tags. `None` for `*`. Parsing stops at the first element that is not an
/// entity tag; the tags before it count. Commas inside a quoted tag are part of the tag.
fn parse_list(s: &str) -> Option<Vec<String>> {
    if s.trim() == "*" {
        return None;
    }
    let mut out = vec![];
    let mut rest = s;
    loop {
        rest = rest.trim_start_matches([' ', '\t', ',']);
        if rest.is_empty() {
            break;
        }
        if rest.starts_with('*') {
            return None;
        }
        let body = rest.strip_prefix("W/").unwrap_or(rest);
        let Some(inner) = body.strip_prefix('"') else { break };
        let Some(end) = inner.find('"') else { break };
        let tag = &inner[..end];
        if !tag.bytes().all(|b| b == 0x21 || (0x23..=0x7e).contains(&b) || b >= 0x80) {
            break;
        }
        out.push(format!("\"{tag}\""));
        rest = &inner[end + 1..];
        // an element ends at a comma (or the end); anything else is malformed
        let after = rest.trim_start_matches([' ', '\t']);
        if !(after.is_empty() || after.starts_with(',')) {
            break;
        }
    }
    Some(out)
}

/// `Cache-Control` and `Vary` of these answers (200 and 304 alike).
fn cache_headers(h: &mut HeaderMap, private: bool) {
    if private {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-cache"));
        h.insert(header::VARY, HeaderValue::from_static("Cookie, Accept-Encoding"));
    } else {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        h.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    }
}

fn not_modified(etag: &HeaderValue, private: bool) -> Response {
    let mut r = StatusCode::NOT_MODIFIED.into_response();
    r.headers_mut().insert(header::ETAG, etag.clone());
    cache_headers(r.headers_mut(), private);
    r
}

/// Answer one read of an index endpoint: `304` when `If-None-Match` matches the current
/// validator (no payload query, no serialization), else the payload as JSON with its `ETag`.
/// An error of the payload is answered as before, without validator headers. When the
/// validator state cannot be read the answer is the plain payload, without `ETag`.
pub async fn conditional<T, F, Fut>(s: &AppService, headers: &HeaderMap, route: &str, params: &[&str], payload: F) -> Response
where
    T: Serialize,
    F: FnOnce() -> Fut,
    Fut: Future<Output = AppResult<T>>,
{
    let private = s.cfg.access.level(Group::Read) != Level::Anyone;
    let condition = Condition::from_headers(headers);
    // the state BEFORE the payload (see the module comment)
    let etag = match db::index_validator_state(&s.pool).await {
        Ok(st) => HeaderValue::from_str(&validator(BUILD, db::INDEX_FORMAT_VERSION, &st, route, params)).ok(),
        Err(e) => {
            tracing::warn!(error = %e, route, "index validator state unavailable; answering without ETag");
            None
        }
    };
    if let Some(tag) = &etag
        && condition.matches(tag.to_str().unwrap_or_default())
    {
        return not_modified(tag, private);
    }
    let body = match payload().await {
        Ok(b) => b,
        Err(e) => return e.into_response(),
    };
    if let Some(tag) = &etag
        && condition == Condition::Any
    {
        // a current representation exists (the payload answered)
        return not_modified(tag, private);
    }
    let mut r = Json(body).into_response();
    if r.status() == StatusCode::OK {
        if let Some(tag) = etag {
            r.headers_mut().insert(header::ETAG, tag);
        }
        cache_headers(r.headers_mut(), private);
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cond(values: &[&str]) -> Condition {
        let mut h = HeaderMap::new();
        for v in values {
            h.append(header::IF_NONE_MATCH, HeaderValue::from_str(v).unwrap());
        }
        Condition::from_headers(&h)
    }

    fn state(generation: &str) -> db::IndexValidatorState {
        db::IndexValidatorState {
            generation: Some(generation.into()),
            format_version: Some(db::INDEX_FORMAT_VERSION.to_string()),
            indexed_head: Some("abc".into()),
            last_indexed_at: Some("2026-12-09T10:00:00Z".into()),
        }
    }

    #[test]
    fn weak_comparison_per_rfc_9110() {
        let tag = "W/\"0123abcd\"";
        // weak and strong forms of the same opaque tag match
        assert!(cond(&["W/\"0123abcd\""]).matches(tag));
        assert!(cond(&["\"0123abcd\""]).matches(tag));
        // the opaque tag is compared exactly (case, quotes)
        assert!(!cond(&["W/\"0123ABCD\""]).matches(tag));
        assert!(!cond(&["0123abcd"]).matches(tag));
        assert!(!cond(&["w/\"0123abcd\""]).matches(tag));
        // lists, in one field and across fields, with and without spaces
        assert!(cond(&["\"x\", W/\"0123abcd\""]).matches(tag));
        assert!(cond(&["\"x\",W/\"0123abcd\",\"y\""]).matches(tag));
        assert!(cond(&["\"x\"", "W/\"0123abcd\""]).matches(tag));
        assert!(!cond(&["\"x\", \"y\""]).matches(tag));
        // a comma inside a tag belongs to the tag
        assert!(!cond(&["\"0123abcd,x\""]).matches(tag));
        assert!(cond(&["\"a,b\", \"0123abcd\""]).matches(tag));
        // garbage stops the parse; the tags before it still count
        assert!(cond(&["\"0123abcd\" junk"]).matches(tag));
        assert!(cond(&["\"0123abcd\", junk"]).matches(tag));
        assert!(!cond(&["junk, \"0123abcd\""]).matches(tag));
        // empty elements are allowed
        assert!(cond(&[" , ,\"0123abcd\""]).matches(tag));
        // `*`
        assert_eq!(cond(&["*"]), Condition::Any);
        assert_eq!(cond(&[" * "]), Condition::Any);
        assert!(!Condition::Any.matches(tag), "`*` is decided by the handler, which knows whether the resource exists");
        assert_eq!(cond(&[]), Condition::Absent);
        assert_eq!(cond(&[""]), Condition::Tags(vec![]));
    }

    #[test]
    fn the_validator_changes_with_each_of_its_inputs() {
        let base = validator("b1", 9, &state("4"), "/api/tags", &["x"]);
        assert!(base.starts_with("W/\"") && base.ends_with('"') && base.len() == 2 + 1 + 32 + 1, "{base}");
        assert_eq!(base, validator("b1", 9, &state("4"), "/api/tags", &["x"]), "deterministic");
        let others = [
            validator("b2", 9, &state("4"), "/api/tags", &["x"]),
            validator("b1", 10, &state("4"), "/api/tags", &["x"]),
            validator("b1", 9, &state("5"), "/api/tags", &["x"]),
            validator("b1", 9, &db::IndexValidatorState { indexed_head: Some("def".into()), ..state("4") }, "/api/tags", &["x"]),
            validator("b1", 9, &db::IndexValidatorState { format_version: Some("8".into()), ..state("4") }, "/api/tags", &["x"]),
            validator("b1", 9, &db::IndexValidatorState { last_indexed_at: None, ..state("4") }, "/api/tags", &["x"]),
            validator("b1", 9, &state("4"), "/api/categories", &["x"]),
            validator("b1", 9, &state("4"), "/api/tags", &["y"]),
            validator("b1", 9, &state("4"), "/api/tags", &["x", ""]),
        ];
        for o in &others {
            assert_ne!(&base, o);
        }
    }

    #[test]
    fn query_identity_is_normalized() {
        let a = ListQuery { q: Some("garlic".into()), limit: Some(50), ..Default::default() };
        let b = ListQuery { q: Some("garlic".into()), limit: Some(50), ..Default::default() };
        assert_eq!(list_query_identity(&a, true), list_query_identity(&b, true));
        let c = ListQuery { q: Some("garlic".into()), limit: Some(20), ..Default::default() };
        assert_ne!(list_query_identity(&a, true), list_query_identity(&c, true));
        assert_eq!(list_query_identity(&a, false), list_query_identity(&c, false), "the facets ignore paging");
        // a value cannot slide into the next field
        let d = ListQuery { tag: Some("a".into()), ..Default::default() };
        let e = ListQuery { tags: Some("a".into()), ..Default::default() };
        assert_ne!(list_query_identity(&d, true), list_query_identity(&e, true));
        // the variation filters are part of the key
        let all = ListQuery::default();
        let only = ListQuery { variation: Some(true), ..Default::default() };
        let none = ListQuery { variation: Some(false), ..Default::default() };
        let of = ListQuery { adapted_from: Some("pancakes".into()), ..Default::default() };
        let keys = [&all, &only, &none, &of].map(|q| list_query_identity(q, true));
        for (i, a) in keys.iter().enumerate() {
            for b in &keys[i + 1..] {
                assert_ne!(a, b);
            }
        }
        assert_ne!(list_query_identity(&all, false), list_query_identity(&only, false), "the facets too");
    }
}
