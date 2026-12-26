//! Baseline characterisation against a real Postgres (TEST_DATABASE_URL) and throwaway git
//! repositories. Each test pins CURRENT behaviour of the write path; where the behaviour is a
//! defect the test says what correct behaviour would be in a `// DEFECT:` comment. Tests
//! skip (pass without doing anything) when TEST_DATABASE_URL is unset.
//!
//! Defects fixed since these tests were written are marked `// FIXED:` and assert
//! the corrected behaviour; remaining ones carry `// STILL PRESENT:` and keep asserting the
//! current behaviour. Adversarial checks of the first fixes are in baseline_verify.rs,
//! later probes in baseline_final.rs.

mod baseline_support;

use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use baseline_support::{cook, git, rev, Fixture, DB_LOCK};
use http_body_util::BodyExt;
use simmer::models::*;
use simmer::routes;
use serde_json::{json, Value};
use tower::ServiceExt;

macro_rules! fixture {
    ($files:expr) => {{
        let guard = DB_LOCK.lock().await;
        match Fixture::new($files).await {
            Some(f) => (f, guard),
            None => {
                eprintln!("TEST_DATABASE_URL not set; skipping");
                return;
            }
        }
    }};
}

// ----- identity ------------------------------------------------------------------------------------

#[tokio::test]
async fn non_ascii_titles_all_map_to_recipe_cook() {
    let (fx, _g) = fixture!(&[]);
    let r = fx.svc.create_recipe(cook("---\ntitle: 麻婆豆腐\n---\n\nCook @tofu{400%g}.\n")).await.unwrap();
    // DEFECT: a second recipe with a non-ASCII title collides with the first.
    // FIXED: a title without Latin letters gets a stable hash-based name
    // (`recipe-<8 hex of the title's SHA-256>`), so a second such recipe gets its own file.
    let first = r.recipe.unwrap().summary.path;
    assert_eq!(first, format!("{}.cook", simmer::service::fallback_stem("麻婆豆腐")));
    let r = fx.svc.create_recipe(cook("---\ntitle: 寿司\n---\n\nRoll @rice{300%g}.\n")).await.unwrap();
    let second = r.path.unwrap();
    assert!(second.starts_with("recipe-") && second != first, "{second}");
    // the same title again is a real collision (409 already_exists, nothing written)
    let n = fx.commit_count();
    let e = fx.svc.create_recipe(cook("---\ntitle: 寿司\n---\n\nOther @rice{1%g}.\n")).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::CONFLICT);
    let j = e.to_json();
    assert_eq!((j["error"]["reason"].as_str(), j["error"]["path"].as_str()), (Some("already_exists"), Some(second.as_str())), "{j}");
    assert_eq!(fx.commit_count(), n);
    // An explicit ASCII slug from the client still wins.
    let input = RecipeInput { slug: Some("sushi".into()), ..cook("---\ntitle: 寿司\n---\n\nRoll @rice{300%g}.\n") };
    assert_eq!(fx.svc.create_recipe(input).await.unwrap().path.as_deref(), Some("sushi.cook"));
    // Accented Latin titles are transliterated
    let r = fx.svc.create_recipe(cook("---\ntitle: Crème Brûlée\n---\n\nBake.\n")).await.unwrap();
    assert_eq!(r.path.as_deref(), Some("creme-brulee.cook"));
}

#[tokio::test]
async fn ambiguous_slug_silently_resolves_to_the_lexicographically_first_path() {
    let (fx, _g) = fixture!(&[("x/pasta.cook", "---\ntitle: X\n---\n\nStep.\n"), ("y/pasta.cook", "---\ntitle: Y\n---\n\nStep.\n")]);
    // DEFECT: a write by an ambiguous slug picks one file without telling the caller.
    // FIXED for writes (service/write.rs resolve_in_git): every write addressed by a slug that
    // matches several files is refused with 409 `ambiguous_slug` naming them, and nothing is written.
    let head = fx.remote_head();
    let x_rev = fx.remote_blob("x/pasta.cook");
    let e = fx.svc.delete_recipe_opts("pasta", rev(&x_rev)).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::CONFLICT);
    assert!(e.to_string().contains("x/pasta.cook") && e.to_string().contains("y/pasta.cook"), "{e}");
    let e = fx.svc.update_recipe_opts("pasta", cook(">> title: Z\n\nStep.\n"), rev(&x_rev)).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::CONFLICT);
    let e = fx.svc.assign_tag("pasta", "tag", "t", true).await.unwrap_err();
    assert_eq!(e.status(), StatusCode::CONFLICT);
    assert_eq!(fx.remote_head(), head);
    assert!(fx.remote_file("x/pasta.cook").is_some() && fx.remote_file("y/pasta.cook").is_some());
    // FIXED for reads (db::resolve): GET by the ambiguous slug (and scale, ask, the
    // .cook download) is refused with 409 `ambiguous_slug` listing both paths.
    let e = fx.svc.get_recipe("pasta").await.unwrap_err();
    assert_eq!(e.status(), StatusCode::CONFLICT);
    let j = e.to_json();
    assert_eq!(j["error"]["reason"], "ambiguous_slug", "{j}");
    assert_eq!(j["error"]["paths"], serde_json::json!(["x/pasta.cook", "y/pasta.cook"]), "{j}");
    assert_eq!(fx.svc.get_cook("pasta", false).await.unwrap_err().status(), StatusCode::CONFLICT);
    // By path both work.
    assert_eq!(fx.svc.get_recipe("x/pasta.cook").await.unwrap().summary.path, "x/pasta.cook");
    assert!(fx.svc.delete_recipe_opts("x/pasta.cook", rev(&x_rev)).await.unwrap().changed);
    assert_eq!(fx.svc.get_recipe("pasta").await.unwrap().summary.path, "y/pasta.cook");
}

// ----- webhook processing --------------------------------------------------------------------------------

#[tokio::test]
async fn webhook_trusts_head_commit_author_and_coalesces_deliveries() {
    let (fx, _g) = fixture!(&[]);
    // our own push is recognised by its commit id (the server knows what it pushed)
    let own = fx.svc.create_recipe(simmer::models::RecipeInput { cook: Some("---\ntitle: Own\n---\n\nStep.\n".into()), ..Default::default() }).await.unwrap();
    let own_payload = json!({"ref": "refs/heads/main", "after": own.commit, "repository": {"full_name": "alex/recipes"},
                             "head_commit": {"author": {"email": "someone@example.invalid"}}});
    assert_eq!(fx.svc.handle_push_webhook(&own_payload).await.unwrap(), "ignored: own push or already indexed");
    assert!(fx.svc.git.pushed_by_us(own.commit.as_deref().unwrap()));
    let head = fx.external_commit(&[("w.cook", Some(b"---\ntitle: W\n---\n\nStep.\n"))], "foreign");
    let payload = |email: &str| {
        json!({"ref": "refs/heads/main", "after": head, "repository": {"full_name": "alex/recipes"},
               "head_commit": {"author": {"email": email}}})
    };
    // FIXED: a push whose head commit merely claims the bot's email is NOT treated as
    // our own: "own" means a commit id this server pushed, so a foreign push is indexed now
    // rather than at the next poll.
    let r = fx.svc.handle_push_webhook(&payload("simmer@example.org")).await.unwrap();
    assert_eq!(r, "accepted: sync started");
    assert!(!fx.svc.git.pushed_by_us(&head));
    // FIXED: duplicate deliveries no longer each spawn a sync: while a webhook sync runs a
    // delivery is queued (one more run follows), so each answer is one of the two
    // (tests/sync_import_limits.rs counts the runs).
    let p = payload("someone@example.invalid");
    for _ in 0..2 {
        let r = fx.svc.handle_push_webhook(&p).await.unwrap();
        assert!(r == "accepted: sync started" || r == simmer::service::WEBHOOK_QUEUED || r == "ignored: own push or already indexed", "{r}");
    }
    for _ in 0..100 {
        if fx.indexed_head().await.as_deref() == Some(head.as_str()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(fx.indexed_head().await.as_deref(), Some(head.as_str()));
    assert_eq!(fx.svc.handle_push_webhook(&p).await.unwrap(), "ignored: own push or already indexed");
}

// ----- questions 8 and 11: identity and auth through the real router ---------------------------------------

async fn call(app: &axum::Router, method: &str, uri: &str, auth: &[(&str, String)], body: Value) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri).header("content-type", "application/json");
    for (k, v) in auth {
        b = b.header(*k, v);
    }
    let resp = app.clone().oneshot(b.body(Body::from(body.to_string())).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

#[tokio::test]
async fn only_session_create_update_delete_carry_a_trailer() {
    let (fx, _g) = fixture!(&[]);
    let app = routes::app(fx.svc.clone());
    // A session cookie must carry the current session epochs (session revocation).
    let session = fx.session_headers("alex").await;
    let bearer = vec![("authorization", "Bearer test-token".to_string())];
    let trailer = || git(&fx.bare, &["log", "-1", "--format=%(trailers:key=Created-by,valueonly)", "main"]).trim().to_string();
    let caller = || git(&fx.bare, &["log", "-1", "--format=%(trailers:key=Recipe-Server-Caller,valueonly)", "main"]).trim().to_string();

    let (s, v) = call(&app, "POST", "/api/recipes", &session, json!({"cook": ">> title: Web\n\nStep.\n"})).await;
    assert_eq!(s, StatusCode::CREATED, "{v}");
    assert_eq!((trailer(), caller()), ("alex".to_string(), "user:alex".to_string()));
    // Access rules: the access token is for /mcp only. On the web API it is
    // not a credential, so nothing is written and the last commit is still the session's.
    let (s, _) = call(&app, "POST", "/api/recipes", &bearer, json!({"cook": ">> title: Api\n\nStep.\n"})).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert_eq!((trailer(), caller()), ("alex".to_string(), "user:alex".to_string()));
    // DEFECT: web-session imports and taxonomy edits are not attributed (routes.rs does not
    // pass the actor; service.rs uses finish(), not finish_as()).
    // FIXED (routes.rs caller_of + Caller on the service; every commit carries
    // Recipe-Server-Caller and, for a web session, Created-by): session imports, tag
    // assignment and multi-file taxonomy edits are attributed to the user.
    // A multi-file operation over HTTP is a preview, then the execution with the
    // preview token (428 revision_required without one).
    let files = json!({"files": [{"name": "imp", "content": ">> title: Imp\n\nStep.\n"}]});
    let (s, v) = call(&app, "POST", "/api/import", &session, files.clone()).await;
    assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::PRECONDITION_REQUIRED, Some("revision_required")), "{v}");
    let (s, p) = call(&app, "POST", "/api/import", &session, json!({"files": files["files"], "preview": true})).await;
    assert_eq!(s, StatusCode::OK, "{p}");
    let (s, v) = call(&app, "POST", "/api/import", &session, json!({"files": files["files"], "preview_token": p["preview_token"]})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["created"], json!(1), "{v}");
    assert_eq!((trailer(), caller()), ("alex".to_string(), "user:alex".to_string()));
    let (s, v) = call(&app, "POST", "/api/recipes/web/tags", &session, json!({"name": "x"})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((trailer(), caller()), ("alex".to_string(), "user:alex".to_string()));
    let (s, p) = call(&app, "PUT", "/api/tags/x", &session, json!({"new_name": "y", "preview": true})).await;
    assert_eq!(s, StatusCode::OK, "{p}");
    let (s, v) = call(&app, "PUT", "/api/tags/x", &session, json!({"new_name": "y", "preview_token": p["preview_token"]})).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!((trailer(), caller()), ("alex".to_string(), "user:alex".to_string()));

    // mode=ai: unauthenticated -> 401; cookie without CSRF -> 401 (open route, no actor);
    // the access token -> 401 (not a login); a session -> passes the check, then 503 because
    // the test LLM URL is unreachable.
    let ai = json!({"mode": "ai", "ingredient": "x", "quantity": "1"});
    let src = json!({"cook": ">> title: Scal\n\nUse @x{2%g}.\n"});
    assert_eq!(call(&app, "POST", "/api/recipes", &session, src).await.0, StatusCode::CREATED);
    assert_eq!(call(&app, "POST", "/api/recipes/scal/scale", &[], ai.clone()).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(call(&app, "POST", "/api/recipes/scal/scale", &session[..1], ai.clone()).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(call(&app, "POST", "/api/recipes/scal/scale", &bearer, ai.clone()).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(call(&app, "POST", "/api/recipes/scal/scale", &session, ai).await.0, StatusCode::SERVICE_UNAVAILABLE);
    let lin = json!({"mode": "linear", "ingredient": "x", "quantity": "4"});
    assert_eq!(call(&app, "POST", "/api/recipes/scal/scale", &[], lin).await.0, StatusCode::OK);
    // Intentionally unchanged (docs/MCP.md): MCP recipes_scale allows mode=ai without a login
    // (the bearer token or stdio access is the credential).
}
