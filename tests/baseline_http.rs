//! Baseline characterisation: HTTP gate, login rate limit, webhook signature, CORS and the
//! LLM client. No database or git: the pool is lazy and never connects, and the LLM is a
//! local fake server. Assertions pin CURRENT behaviour; defects carry `// DEFECT:`.
//!
//! Defects fixed since these tests were written are marked `// FIXED:` and assert
//! the corrected behaviour; remaining ones carry `// STILL PRESENT:`. Tests named `verify_*`
//! are adversarial checks of those fixes.
//!
//! The server is run with `into_make_service_with_connect_info` in production
//! (src/main.rs), so requests here carry a `ConnectInfo` socket peer, as real ones do. The
//! original tests sent none because the original code never looked at it.

use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use hmac::{Hmac, KeyInit, Mac};
use http_body_util::BodyExt;
use simmer::config::Config;
use simmer::routes;
use simmer::service::AppService;
use sha2::Sha256;
use tower::ServiceExt;

fn service() -> AppService {
    let url = "postgres://nobody:nothing@127.0.0.1:1/none";
    let pool: simmer::db::Pool = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(300)).connect_lazy(url).unwrap().into();
    AppService::from_parts(pool, Config::for_tests(url))
}

async fn send(app: &Router, req: Request<Body>) -> (StatusCode, axum::http::HeaderMap, String) {
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let headers = resp.headers().clone();
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    (status, headers, String::from_utf8_lossy(&body).to_string())
}

// ----- webhook signature ------------------------------------------------------------------------

fn sign(body: &[u8]) -> String {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(b"test-secret").unwrap();
    mac.update(body);
    hex::encode(mac.finalize().into_bytes())
}

fn hook(body: &[u8], header: &str, sig: &str) -> Request<Body> {
    Request::builder().method("POST").uri("/api/webhooks/forgejo").header(header, sig).body(Body::from(body.to_vec())).unwrap()
}

#[tokio::test]
async fn webhook_hmac_is_over_the_raw_body_and_accepts_three_headers() {
    let app = routes::app(service());
    // Other repository: handled before any database access.
    let body = br#"{"ref":"refs/heads/main","repository":{"full_name":"someone/else"}}"#;
    let sig = sign(body);
    for h in ["x-forgejo-signature", "x-gitea-signature", "x-hub-signature-256"] {
        let (s, _, b) = send(&app, hook(body, h, &sig)).await;
        assert_eq!(s, StatusCode::OK, "{h}");
        assert!(b.contains("ignored: other repository"), "{b}");
    }
    let (s, _, _) = send(&app, hook(body, "x-hub-signature-256", &format!("sha256={sig}"))).await;
    assert_eq!(s, StatusCode::OK, "sha256= prefix is stripped");
    // Same JSON, different bytes: the signature no longer matches (raw-body HMAC,
    // verify_slice is constant-time).
    let reformatted = br#"{ "ref": "refs/heads/main", "repository": {"full_name": "someone/else"} }"#;
    let (s, _, _) = send(&app, hook(reformatted, "x-forgejo-signature", &sig)).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    // If several signature headers are present only the first in the fixed order is checked.
    let req = Request::builder()
        .method("POST")
        .uri("/api/webhooks/forgejo")
        .header("x-forgejo-signature", "00")
        .header("x-hub-signature-256", &sig)
        .body(Body::from(body.to_vec()))
        .unwrap();
    assert_eq!(send(&app, req).await.0, StatusCode::UNAUTHORIZED);
}
