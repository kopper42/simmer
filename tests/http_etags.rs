//! Conditional GET on the read-only index endpoints (plan 2.3.4, src/routes/etag.rs): weak
//! `ETag`, `304 Not Modified` on a matching `If-None-Match`, the cache headers, and every way
//! the index can change under a validator a client holds. Runs on the backend of
//! `TEST_DATABASE_URL` (PostgreSQL or SQLite).

mod common;

use std::io::Read;

use axum::body::Body;
use axum::http::{header, HeaderMap, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::Value;
use simmer::access::{AccessConfig, Group, Level};
use simmer::db;
use simmer::models::*;
use simmer::routes::etag;
use simmer::service::AppService;
use simmer::taxonomy::TagGroup;
use tower::ServiceExt;

use common::session::{self, Login};
use common::*;

fn recipe(title: &str, tags: &str, category: &str) -> String {
    // a long description, so that the list body is above the compression threshold
    let words = "slowly simmered with garlic, thyme and a splash of wine until tender; ".repeat(6);
    format!("---\ntitle: {title}\ndescription: {words}\ntags: [{tags}]\ncategory: {category}\n---\n\nCook @garlic{{2%cloves}} with @onion{{1}}.\n")
}

fn files() -> Vec<(&'static str, String)> {
    vec![
        ("soup.cook", recipe("Soup", "quick, vegetarian", "Dinner")),
        ("stew.cook", recipe("Stew", "slow", "Dinner")),
        ("salad.cook", recipe("Salad", "quick", "Lunch")),
    ]
}

const DEFINITIONS: &str = "{\"version\": 2, \"tags\": [], \"tag_groups\": [{\"name\": \"Speed\", \"tags\": [\"quick\", \"slow\"]}]}\n";

async fn fx_with(tweak: impl FnOnce(&mut simmer::config::Config)) -> Option<(tokio::sync::MutexGuard<'static, ()>, Fx)> {
    let guard = DB_LOCK.lock().await;
    let owned = files();
    let mut fs: Vec<(&str, &str)> = owned.iter().map(|(p, c)| (*p, c.as_str())).collect();
    fs.push(("recipe-taxonomy.json", DEFINITIONS));
    let fx = Fx::with(&fs, tweak).await?;
    Some((guard, fx))
}

macro_rules! fx {
    ($tweak:expr) => {
        match fx_with($tweak).await {
            Some(x) => x,
            None => {
                eprintln!("TEST_DATABASE_URL not set; skipping");
                return;
            }
        }
    };
}

fn private(c: &mut simmer::config::Config) {
    c.access = AccessConfig::default().with(Group::Read, Level::User);
}

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
}

impl Answer {
    fn h(&self, name: header::HeaderName) -> Option<String> {
        self.headers.get(name).map(|v| v.to_str().unwrap().to_string())
    }
    fn etag(&self) -> String {
        self.h(header::ETAG).unwrap_or_else(|| panic!("no ETag (status {})", self.status))
    }
    fn json(&self) -> Value {
        let mut out = Vec::new();
        match self.h(header::CONTENT_ENCODING).as_deref() {
            None => out.extend_from_slice(&self.body),
            Some("gzip") => {
                flate2::read::GzDecoder::new(&self.body[..]).read_to_end(&mut out).unwrap();
            }
            Some(other) => panic!("unexpected coding {other}"),
        }
        serde_json::from_slice(&out).unwrap()
    }
    /// Every `Vary` field, split into lowercase names.
    fn vary(&self) -> Vec<String> {
        self.headers.get_all(header::VARY).iter().flat_map(|v| v.to_str().unwrap().split(',').map(|s| s.trim().to_ascii_lowercase()).collect::<Vec<_>>()).collect()
    }
}

async fn call(app: &axum::Router, method: &str, uri: &str, login: Option<&Login>, headers: &[(&str, &str)]) -> Answer {
    let mut b = Request::builder().method(method).uri(uri);
    if let Some(l) = login {
        for (k, v) in l.headers() {
            b = b.header(k, v);
        }
    }
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let resp = app.clone().oneshot(b.body(Body::empty()).unwrap()).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let body = resp.into_body().collect().await.unwrap().to_bytes().to_vec();
    Answer { status, headers, body }
}

async fn get(app: &axum::Router, uri: &str, login: Option<&Login>) -> Answer {
    call(app, "GET", uri, login, &[]).await
}

async fn get_if(app: &axum::Router, uri: &str, login: Option<&Login>, inm: &str) -> Answer {
    call(app, "GET", uri, login, &[("if-none-match", inm)]).await
}

/// The five endpoints (and two variants), with the detail of `soup.cook`.
async fn endpoints(svc: &AppService) -> Vec<String> {
    let id = svc.get_recipe("soup.cook").await.unwrap().summary.id;
    vec![
        "/api/tags".into(),
        "/api/categories".into(),
        "/api/facets".into(),
        "/api/facets?q=garlic&tag=quick".into(),
        "/api/recipes".into(),
        "/api/recipes?tag=quick&limit=10".into(),
        format!("/api/recipes/{id}"),
        "/api/recipes/soup".into(),
    ]
}

/// Collect the current validator of every endpoint (a full answer each).
async fn tags_of(app: &axum::Router, uris: &[String], login: Option<&Login>) -> Vec<String> {
    let mut out = vec![];
    for u in uris {
        let a = get(app, u, login).await;
        assert_eq!(a.status, StatusCode::OK, "{u}");
        out.push(a.etag());
    }
    out
}

/// Every old validator is answered in full now, with a new validator.
async fn all_refetched(app: &axum::Router, uris: &[String], old: &[String], login: Option<&Login>, why: &str) {
    for (u, t) in uris.iter().zip(old) {
        let a = get_if(app, u, login, t).await;
        assert_eq!(a.status, StatusCode::OK, "{why}: {u} must answer in full");
        assert_ne!(&a.etag(), t, "{why}: {u} must have a new validator");
    }
}

// ----- the basics --------------------------------------------------------------------------------

#[tokio::test]
async fn weak_etags_304s_and_cache_headers_on_an_open_server() {
    let (_g, fx) = fx!(|_| {});
    let app = simmer::routes::app(fx.svc.clone());
    let uris = endpoints(&fx.svc).await;
    for u in &uris {
        let a = get(&app, u, None).await;
        assert_eq!(a.status, StatusCode::OK, "{u}");
        let tag = a.etag();
        assert!(tag.starts_with("W/\"") && tag.ends_with('"'), "{u}: weak validator, got {tag}");
        // read open to anyone: the same for everyone, revalidated on every use
        assert_eq!(a.h(header::CACHE_CONTROL).as_deref(), Some("no-cache"), "{u}");
        assert_eq!(a.vary(), vec!["accept-encoding"], "{u}");
        let body = a.json();

        // the same validator on a second read
        assert_eq!(get(&app, u, None).await.etag(), tag, "{u}: stable");

        // 304: no body, the same validator and cache headers
        let n = get_if(&app, u, None, &tag).await;
        assert_eq!(n.status, StatusCode::NOT_MODIFIED, "{u}");
        assert!(n.body.is_empty(), "{u}: a 304 has no body");
        assert_eq!(n.etag(), tag);
        assert_eq!(n.h(header::CACHE_CONTROL).as_deref(), Some("no-cache"));
        assert_eq!(n.vary(), vec!["accept-encoding"]);
        assert!(n.h(header::CONTENT_TYPE).is_none(), "{u}");

        // weak comparison: the strong form of the same opaque tag matches
        let strong = tag.trim_start_matches("W/").to_string();
        assert_eq!(get_if(&app, u, None, &strong).await.status, StatusCode::NOT_MODIFIED, "{u}");
        // lists, in one field and in two
        let listed = format!("\"nope\", {tag}, W/\"other\"");
        assert_eq!(get_if(&app, u, None, &listed).await.status, StatusCode::NOT_MODIFIED, "{u}");
        let two = call(&app, "GET", u, None, &[("if-none-match", "\"nope\""), ("if-none-match", &tag)]).await;
        assert_eq!(two.status, StatusCode::NOT_MODIFIED, "{u}");
        // `*`: a current representation exists
        assert_eq!(get_if(&app, u, None, "*").await.status, StatusCode::NOT_MODIFIED, "{u}");
        // a list without it, a modified tag, garbage: the full answer, unchanged
        for other in ["W/\"nope\", \"also-not\"", &tag.to_uppercase(), "garbage", ""] {
            let a = get_if(&app, u, None, other).await;
            assert_eq!(a.status, StatusCode::OK, "{u} with If-None-Match {other:?}");
            assert_eq!(a.json(), body, "{u}");
            assert_eq!(a.etag(), tag);
        }
        // HEAD answers like GET
        let h = call(&app, "HEAD", u, None, &[("if-none-match", &tag)]).await;
        assert_eq!(h.status, StatusCode::NOT_MODIFIED, "HEAD {u}");
    }
    // the endpoints and their parameters have validators of their own
    let all = tags_of(&app, &uris, None).await;
    let mut distinct = all.clone();
    distinct.sort();
    distinct.dedup();
    // (`/api/recipes/{uuid}` and `/api/recipes/soup` too: the reference is part of the route)
    assert_eq!(distinct.len(), all.len(), "{all:?}");
    // a parameter order or an unknown parameter does not change the validator
    let a = get(&app, "/api/recipes?tag=quick&limit=10", None).await.etag();
    let b = get(&app, "/api/recipes?limit=10&junk=1&tag=quick", None).await.etag();
    assert_eq!(a, b);
}

#[tokio::test]
async fn errors_and_missing_recipes_never_get_a_304() {
    let (_g, fx) = fx!(|_| {});
    let app = simmer::routes::app(fx.svc.clone());
    let a = get(&app, "/api/recipes/no-such-recipe", None).await;
    assert_eq!(a.status, StatusCode::NOT_FOUND);
    assert!(a.h(header::ETAG).is_none());
    assert!(a.h(header::CACHE_CONTROL).is_none(), "errors are answered as before");
    // `*` asks for any current representation; there is none
    assert_eq!(get_if(&app, "/api/recipes/no-such-recipe", None, "*").await.status, StatusCode::NOT_FOUND);
    // a validator of another route does not open this one
    let tag = get(&app, "/api/recipes/soup", None).await.etag();
    assert_eq!(get_if(&app, "/api/recipes/no-such-recipe", None, &tag).await.status, StatusCode::NOT_FOUND);
    // a bad query is refused before anything else, as before
    assert_eq!(get_if(&app, "/api/recipes?limit=abc", None, "*").await.status, StatusCode::BAD_REQUEST);
}

// ----- who may ask -------------------------------------------------------------------------------

#[tokio::test]
async fn private_server_authorizes_before_the_condition_and_bodies_do_not_depend_on_the_caller() {
    let (_g, fx) = fx!(private);
    // sessions in memory, revocable through the service's own auth state
    let svc = session::offline_service(&fx.svc, &["bob"]);
    let alice = session::offline_login(&svc, "alice");
    let bob = session::offline_login(&svc, "bob");
    let app = simmer::routes::app(svc.clone());
    let uris = endpoints(&fx.svc).await;
    let mut held = vec![];
    for u in &uris {
        let a = get(&app, u, Some(&alice)).await;
        let b = get(&app, u, Some(&bob)).await;
        assert_eq!(a.status, StatusCode::OK, "{u}");
        assert_eq!(b.status, StatusCode::OK, "{u}");
        // two principals (an ordinary user and an administrator): the same body and validator
        assert_eq!(a.body, b.body, "{u}: the body must not depend on the caller");
        assert_eq!(a.etag(), b.etag(), "{u}");
        assert_eq!(a.h(header::CACHE_CONTROL).as_deref(), Some("private, no-cache"), "{u}");
        assert_eq!(a.vary(), vec!["cookie", "accept-encoding"], "{u}");
        let tag = a.etag();
        // one principal's validator revalidates for the other
        let n = get_if(&app, u, Some(&bob), &tag).await;
        assert_eq!(n.status, StatusCode::NOT_MODIFIED, "{u}");
        assert_eq!(n.h(header::CACHE_CONTROL).as_deref(), Some("private, no-cache"));
        assert_eq!(n.vary(), vec!["cookie", "accept-encoding"]);
        // nobody logged in: the gate's 401, never a 304
        for inm in [tag.as_str(), "*"] {
            let anon = get_if(&app, u, None, inm).await;
            assert_eq!(anon.status, StatusCode::UNAUTHORIZED, "{u}: anonymous with {inm}");
            assert!(anon.h(header::ETAG).is_none());
        }
        held.push(tag);
    }
    // a revoked session with a conditional request: refused, not 304
    svc.auth.revoke_user("alice").await.unwrap();
    for (u, tag) in uris.iter().zip(&held) {
        let a = get_if(&app, u, Some(&alice), tag).await;
        assert_eq!(a.status, StatusCode::UNAUTHORIZED, "{u}: revoked session");
        assert!(a.h(header::ETAG).is_none());
        // the other user still revalidates
        assert_eq!(get_if(&app, u, Some(&bob), tag).await.status, StatusCode::NOT_MODIFIED, "{u}");
    }
    // everyone revoked
    svc.auth.revoke_all().await.unwrap();
    for (u, tag) in uris.iter().zip(&held) {
        assert_eq!(get_if(&app, u, Some(&bob), tag).await.status, StatusCode::UNAUTHORIZED, "{u}: after revoke-all");
    }
}

#[tokio::test]
async fn compression_keeps_the_weak_etag_and_the_304() {
    let (_g, fx) = fx!(private);
    let svc = session::offline_service(&fx.svc, &[]);
    let alice = session::offline_login(&svc, "alice");
    let app = simmer::routes::app(svc.clone());
    for u in ["/api/recipes", "/api/recipes/soup"] {
        let plain = get(&app, u, Some(&alice)).await;
        let gz = call(&app, "GET", u, Some(&alice), &[("accept-encoding", "gzip")]).await;
        assert_eq!(gz.status, StatusCode::OK);
        assert_eq!(gz.h(header::CONTENT_ENCODING).as_deref(), Some("gzip"), "{u}: big enough to be compressed ({} bytes)", plain.body.len());
        // one weak validator for both codings
        assert_eq!(gz.etag(), plain.etag(), "{u}");
        assert_eq!(gz.json(), plain.json());
        // `Vary` merged: accept-encoding once, cookie kept
        assert_eq!(gz.vary(), vec!["cookie", "accept-encoding"], "{u}");
        assert_eq!(gz.h(header::CACHE_CONTROL).as_deref(), Some("private, no-cache"));
        // the identity validator revalidates the compressed answer, and the reverse
        for (enc, tag) in [("gzip", plain.etag()), ("identity", gz.etag()), ("br, zstd, gzip", plain.etag())] {
            let n = call(&app, "GET", u, Some(&alice), &[("accept-encoding", enc), ("if-none-match", &tag)]).await;
            assert_eq!(n.status, StatusCode::NOT_MODIFIED, "{u} {enc}");
            assert!(n.h(header::CONTENT_ENCODING).is_none(), "a 304 is not encoded");
            assert!(n.body.is_empty());
            assert_eq!(n.etag(), tag);
            assert_eq!(n.vary(), vec!["cookie", "accept-encoding"]);
        }
    }
}

// ----- every way the index can change ------------------------------------------------------------

#[tokio::test]
async fn a_recipe_update_changes_every_validator() {
    let (_g, fx) = fx!(|_| {});
    let app = simmer::routes::app(fx.svc.clone());
    let uris = endpoints(&fx.svc).await;
    let old = tags_of(&app, &uris, None).await;
    let before = get(&app, "/api/recipes/soup", None).await.json();
    let cur = fx.svc.get_recipe("soup.cook").await.unwrap();
    fx.svc.update_recipe_opts("soup.cook", cook(&recipe("Soup", "quick, vegetarian, winter", "Dinner")), rev(&cur.summary.blob_sha)).await.unwrap();
    all_refetched(&app, &uris, &old, None, "after a recipe update").await;
    let after = get_if(&app, "/api/recipes/soup", None, &old[6]).await;
    assert_ne!(after.json(), before, "the new body, not the old one");
    assert!(after.json()["tags"].as_array().unwrap().iter().any(|t| t == "winter"));
}

#[tokio::test]
async fn a_forced_reindex_of_the_same_head_changes_every_validator() {
    let (_g, fx) = fx!(|_| {});
    let app = simmer::routes::app(fx.svc.clone());
    let uris = endpoints(&fx.svc).await;
    let head = fx.indexed_head().await;
    let old = tags_of(&app, &uris, None).await;
    // nothing changed: an ordinary sync writes nothing and the validators stay
    fx.svc.sync(SyncRequest { full: false }).await.unwrap();
    assert_eq!(tags_of(&app, &uris, None).await, old, "a no-op sync keeps the validators");
    let st = db::index_validator_state(&fx.svc.pool).await.unwrap();
    fx.svc.sync(SyncRequest { full: true }).await.unwrap();
    assert_eq!(fx.indexed_head().await, head, "same head");
    let st2 = db::index_validator_state(&fx.svc.pool).await.unwrap();
    let n = |s: &db::IndexValidatorState| s.generation.as_deref().unwrap().parse::<i64>().unwrap();
    assert_eq!(n(&st2), n(&st) + 1, "the generation is raised by the forced reindex");
    all_refetched(&app, &uris, &old, None, "after a forced same-head reindex").await;
}

#[tokio::test]
async fn an_index_format_change_changes_every_validator() {
    let (_g, fx) = fx!(|_| {});
    let app = simmer::routes::app(fx.svc.clone());
    let uris = endpoints(&fx.svc).await;
    let old = tags_of(&app, &uris, None).await;
    // the index as an older release wrote it: another stored format version
    let older = (db::INDEX_FORMAT_VERSION - 1).to_string();
    let mut tx = db::begin(&fx.svc.pool).await.unwrap();
    db::set_state(&mut tx, "index_format_version", &older).await.unwrap();
    db::commit(tx).await.unwrap();
    all_refetched(&app, &uris, &old, None, "an index written with another format version").await;
    let mid = tags_of(&app, &uris, None).await;
    // the next sync rebuilds it with this release's format, and the validators move again
    let rep = fx.svc.sync(SyncRequest { full: false }).await.unwrap();
    assert!(rep.full, "a format change forces a full reindex: {rep:?}");
    assert_eq!(db::get_state(&fx.svc.pool, "index_format_version").await.unwrap(), Some(db::INDEX_FORMAT_VERSION.to_string()));
    all_refetched(&app, &uris, &mid, None, "after the rebuild").await;
    all_refetched(&app, &uris, &old, None, "after the rebuild, the first validators").await;
}

#[tokio::test]
async fn an_upgrade_over_an_unchanged_repository_changes_every_validator() {
    let (_g, fx) = fx!(|_| {});
    let app = simmer::routes::app(fx.svc.clone());
    let st = db::index_validator_state(&fx.svc.pool).await.unwrap();
    // what this build hands out for `/api/tags` is the validator of this build ...
    let dir = fx.cfg.repo_dir.to_string_lossy().into_owned();
    let ours = etag::validator(etag::BUILD, db::INDEX_FORMAT_VERSION, &st, "/api/tags", &[&dir]);
    assert_eq!(get(&app, "/api/tags", None).await.etag(), ours);
    // ... so the validator an older build gave out for the same index (another build, or
    // another format version compiled in) is answered in full
    for (build, version) in [("0.0.1/older/false/then", db::INDEX_FORMAT_VERSION), (etag::BUILD, db::INDEX_FORMAT_VERSION - 1)] {
        let theirs = etag::validator(build, version, &st, "/api/tags", &[&dir]);
        assert_ne!(theirs, ours);
        let a = get_if(&app, "/api/tags", None, &theirs).await;
        assert_eq!(a.status, StatusCode::OK, "build {build}, format {version}");
        assert_eq!(a.etag(), ours);
    }
    // the same for the others: the list with its query identity, the detail with its reference
    let key = etag::list_query_identity(&ListQuery::default(), true);
    let theirs = etag::validator("0.0.1/older/false/then", db::INDEX_FORMAT_VERSION, &st, "/api/recipes", &[&key]);
    assert_eq!(get_if(&app, "/api/recipes", None, &theirs).await.status, StatusCode::OK);
    let ours = etag::validator(etag::BUILD, db::INDEX_FORMAT_VERSION, &st, "/api/recipes", &[&key]);
    assert_eq!(get_if(&app, "/api/recipes", None, &ours).await.status, StatusCode::NOT_MODIFIED);
    // and nothing in the index moved meanwhile
    assert_eq!(db::index_validator_state(&fx.svc.pool).await.unwrap(), st);
}

#[tokio::test]
async fn a_tag_group_change_changes_the_tag_and_facet_validators() {
    let (_g, fx) = fx!(|_| {});
    let app = simmer::routes::app(fx.svc.clone());
    let uris: Vec<String> = vec!["/api/tags".into(), "/api/categories".into(), "/api/facets".into(), "/api/facets?q=garlic&tag=quick".into()];
    let old = tags_of(&app, &uris, None).await;
    let facets_before = get(&app, "/api/facets", None).await.json();
    let l = fx.svc.tag_listing("tag").await.unwrap();
    let groups = vec![TagGroup { name: "Diet".into(), tags: vec!["vegetarian".into()] }];
    as_done(
        fx.svc
            .set_tag_groups_opts(TagGroupsSet { groups }, BulkOptions { expected_revision: Some(l.definitions.revision.clone()), ..Default::default() })
            .await
            .unwrap(),
    );
    all_refetched(&app, &uris, &old, None, "after a tag group change").await;
    let facets = get_if(&app, "/api/facets", None, &old[2]).await.json();
    assert_ne!(facets, facets_before);
    assert_eq!(facets["groups"][0]["name"], "Diet");
}

#[tokio::test]
async fn a_sync_while_a_conditional_request_is_in_flight_never_pins_a_stale_body() {
    let (_g, fx) = fx!(|_| {});
    let app = simmer::routes::app(fx.svc.clone());
    let q = ListQuery::default();
    let key = etag::list_query_identity(&q, true);
    let first = get(&app, "/api/recipes", None).await;

    // 1. A sync commits between the validator read and the payload read: the answer carries
    //    the validator of the state before, with the body of the state after.
    let mut headers = HeaderMap::new();
    headers.insert(header::IF_NONE_MATCH, "\"not-this\"".parse().unwrap());
    let svc = fx.svc.clone();
    let resp = etag::conditional(&fx.svc, &headers, "/api/recipes", &[&key], || async {
        fx.external_commit(&[("pie.cook", Some(&recipe("Pie", "slow", "Dessert")))], "add pie");
        svc.sync(SyncRequest { full: false }).await.unwrap();
        svc.list_recipes(q.clone()).await
    })
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let in_flight_tag = resp.headers().get(header::ETAG).unwrap().to_str().unwrap().to_string();
    let in_flight: Value = serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(in_flight_tag, first.etag(), "the validator read before the payload");
    assert_eq!(in_flight["total"], 4, "the body read after the sync");
    // revalidating with it costs one full answer, never a 304 for an older body
    let next = get_if(&app, "/api/recipes", None, &in_flight_tag).await;
    assert_eq!(next.status, StatusCode::OK);
    assert_ne!(next.etag(), in_flight_tag);
    assert_eq!(next.json(), in_flight);
    assert_eq!(get_if(&app, "/api/recipes", None, &next.etag()).await.status, StatusCode::NOT_MODIFIED);

    // 2. Truly concurrent: conditional requests while syncs run. Every (validator, body) pair a
    //    client saw must be such that, if the validator is still current at the end, the body
    //    is the current body.
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, Value)>::new()));
    let reader = {
        let (app, seen) = (app.clone(), seen.clone());
        tokio::spawn(async move {
            let mut tag = String::from("\"none\"");
            for _ in 0..60 {
                let a = get_if(&app, "/api/recipes", None, &tag).await;
                if a.status == StatusCode::OK {
                    tag = a.etag();
                    seen.lock().unwrap().push((tag.clone(), a.json()));
                } else {
                    assert_eq!(a.status, StatusCode::NOT_MODIFIED);
                }
            }
        })
    };
    for i in 0..4 {
        fx.external_commit(&[(&format!("extra-{i}.cook"), Some(&recipe(&format!("Extra {i}"), "quick", "Lunch")))], "add one");
        fx.svc.sync(SyncRequest { full: i % 2 == 1 }).await.unwrap();
    }
    reader.await.unwrap();
    let last = get(&app, "/api/recipes", None).await;
    assert_eq!(last.json()["total"], 8);
    for (tag, body) in seen.lock().unwrap().iter() {
        if *tag == last.etag() {
            assert_eq!(body, &last.json(), "a current validator must come with the current body");
        } else {
            assert_eq!(get_if(&app, "/api/recipes", None, tag).await.status, StatusCode::OK, "an old validator is answered in full");
        }
    }
}
