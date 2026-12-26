//! The AI client never follows a redirect (security review S19): a 307 from the AI address would
//! send the prompt, its pictures and the API key to another host. A redirect is an error that
//! tells the administrator to set the final address; the fallback address is still tried.
//! Local servers on 127.0.0.1 only; no database needed.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use serde_json::{json, Value};
use simmer::error::AppError;
use simmer::llm::{LlmClient, LlmLimits, LlmSettings};
use simmer::setup::probe::{test_ai, AiPart, AiTarget};
use tokio::net::TcpListener;

/// A server that counts every request it gets, whatever the path, and answers `answer`.
async fn counting(answer: Value) -> (String, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    let app = axum::Router::new().fallback(move || {
        let (h, answer) = (h.clone(), answer.clone());
        async move {
            h.fetch_add(1, Ordering::SeqCst);
            axum::Json(answer)
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}/v1"), hits)
}

/// A server that answers every request with a 307 to the same path on `to`.
async fn redirecting(to: &str) -> String {
    let to = to.to_string();
    let app = axum::Router::new().fallback(move |uri: axum::http::Uri| {
        let to = to.clone();
        async move {
            let path = uri.path().trim_start_matches("/v1");
            (StatusCode::TEMPORARY_REDIRECT, [("location", format!("{to}{path}"))], "")
        }
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}/v1")
}

fn completion(content: &str) -> Value {
    json!({"choices": [{"message": {"role": "assistant", "content": content}}], "data": [{"id": "test-model"}]})
}

fn client(primary: &str, fallback: &str) -> LlmClient {
    LlmClient::with_settings(LlmSettings {
        base_url: primary.into(),
        fallback_url: fallback.into(),
        model: "test-model".into(),
        api_key: Some("secret-key".into()),
        budget: Duration::from_secs(10),
        limits: LlmLimits::default(),
    })
}

fn msgs() -> Vec<(String, String)> {
    vec![("user".to_string(), "a secret family recipe".to_string())]
}

#[tokio::test]
async fn a_redirect_from_the_ai_address_is_not_followed() {
    let (elsewhere, hits) = counting(completion("followed")).await;
    let primary = redirecting(&elsewhere).await;
    let err = client(&primary, "").chat_text("sys", &msgs()).await.unwrap_err();
    assert_eq!(hits.load(Ordering::SeqCst), 0, "the prompt and the key went to the redirect's target");
    assert!(matches!(err, AppError::Unavailable(_)), "{err:?}");
    let text = err.to_string();
    assert!(text.contains("answered with a redirect") && text.contains("307"), "{text}");
    assert!(text.contains("does not follow redirects"), "{text}");
    assert!(!text.contains(elsewhere.trim_start_matches("http://")), "the target is logged, not shown: {text}");
}

#[tokio::test]
async fn after_a_redirect_the_fallback_address_is_still_tried() {
    let (elsewhere, hits) = counting(completion("followed")).await;
    let primary = redirecting(&elsewhere).await;
    let (fallback, fallback_hits) = counting(completion("from the fallback")).await;
    let answer = client(&primary, &fallback).chat_text("sys", &msgs()).await.unwrap();
    assert_eq!(answer, "from the fallback");
    assert_eq!(fallback_hits.load(Ordering::SeqCst), 1);
    assert_eq!(hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn the_settings_test_reports_a_redirect() {
    let (elsewhere, hits) = counting(completion("{\"answer\": 1}")).await;
    let primary = redirecting(&elsewhere).await;
    let target = AiTarget {
        base_url: primary,
        model: Some("test-model".into()),
        vision_model: None,
        fallback_url: None,
        fallback_key: None,
        main_url: None,
        api_key: Some("secret-key".into()),
        pictures: false,
        part: AiPart::Text,
        models_path: "models".into(),
        models_headers: vec![],
        list_only: false,
        make_picture: false,
        key_check: None,
        key_shared: false,
        presets: vec![],
        budget: Duration::from_secs(10),
        picture_timeout_secs: 10,
        max_text_chars: 10_000,
    };
    let report = test_ai(&target).await.to_json();
    assert_eq!(hits.load(Ordering::SeqCst), 0, "the test followed the redirect: {report}");
    assert_eq!(report["ok"], json!(false), "{report}");
    let summary = report["summary"].as_str().unwrap_or_default();
    assert!(summary.contains("redirect") && summary.contains("does not follow redirects"), "{report}");
}
