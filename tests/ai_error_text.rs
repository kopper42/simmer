//! The AI service's error answer does not reach the people who use the AI features (security
//! review S18): it can name internal hosts, echo the prompt or the API key. They see the status
//! only; the answer goes to the log, cleaned. The administrators' settings Test still shows its
//! start, the key masked, since it says why the model failed.
//! Local servers on 127.0.0.1 only; no database needed.

use std::time::Duration;

use axum::http::StatusCode;
use axum::routing::{get, post};
use serde_json::json;
use simmer::error::AppError;
use simmer::llm::{LlmClient, LlmLimits, LlmSettings};
use simmer::setup::probe::{test_ai, AiPart, AiTarget};
use tokio::net::TcpListener;

const KEY: &str = "sk-test-key-0123456789abcdef";
const MARKER: &str = "internal-host.example.org";
/// A control character an attacker could use to forge a log line or a terminal escape.
const CONTROL: char = '\u{1b}';

/// A server that lists one model and answers every chat request with `status` and `body`.
async fn failing(status: StatusCode, body: String) -> String {
    let app = axum::Router::new()
        .route("/v1/models", get(|| async { axum::Json(json!({"data": [{"id": "test-model"}]})) }))
        .route("/v1/chat/completions", post(move || async move { (status, body) }));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}/v1")
}

fn error_body() -> String {
    format!("{{\"error\":\"upstream {MARKER} refused{CONTROL}[31m the key {KEY} for the prompt\"}}")
}

fn client(base: &str) -> LlmClient {
    LlmClient::with_settings(LlmSettings {
        base_url: base.into(),
        fallback_url: String::new(),
        model: "test-model".into(),
        api_key: Some(KEY.into()),
        budget: Duration::from_secs(10),
        limits: LlmLimits::default(),
    })
}

fn msgs() -> Vec<(String, String)> {
    vec![("user".to_string(), "a family recipe".to_string())]
}

/// The error as the API answers it: its message and its JSON.
fn shown(err: &AppError) -> String {
    format!("{err} {}", err.to_json())
}

fn assert_clean(text: &str) {
    assert!(!text.contains(MARKER), "the body reached the user: {text}");
    assert!(!text.contains(KEY) && !text.contains("sk-test"), "the key reached the user: {text}");
    assert!(!text.contains(CONTROL) && !text.contains("\\u001b"), "a control character reached the user: {text}");
}

#[tokio::test]
async fn a_user_sees_the_status_and_not_the_error_body() {
    let base = failing(StatusCode::INTERNAL_SERVER_ERROR, error_body()).await;
    let err = client(&base).chat_text("sys", &msgs()).await.unwrap_err();
    assert!(matches!(err, AppError::Unavailable(_)), "{err:?}");
    assert_eq!(err.to_string(), "The AI service returned 500 Internal Server Error.");
    assert_clean(&shown(&err));
}

#[tokio::test]
async fn the_json_drafts_see_the_status_only_too() {
    let base = failing(StatusCode::SERVICE_UNAVAILABLE, error_body()).await;
    let c = client(&base);
    let err = c.chat_json("sys", "a family recipe").await.unwrap_err();
    assert_eq!(err.to_string(), "The AI service returned 503 Service Unavailable.");
    assert_clean(&shown(&err));
    let err = c.chat_json_repair("test-model", "sys", json!("a family recipe"), 1, Ok::<_, String>).await.unwrap_err();
    assert_eq!(err.to_string(), "The AI service returned 503 Service Unavailable.");
    assert_clean(&shown(&err));
}

#[tokio::test]
async fn a_non_json_answer_is_a_fixed_message() {
    let base = failing(StatusCode::OK, format!("not json {MARKER} {KEY}{CONTROL}")).await;
    let err = client(&base).chat_text("sys", &msgs()).await.unwrap_err();
    assert!(matches!(err, AppError::BadGateway(_)), "{err:?}");
    assert_eq!(err.to_string(), "The AI service's answer is not JSON");
    assert_clean(&shown(&err));
}

#[tokio::test]
async fn the_settings_test_still_says_why_with_the_key_masked() {
    let base = failing(StatusCode::NOT_FOUND, format!("{{\"error\":\"no router for requested model {KEY}{CONTROL}\"}}")).await;
    let target = AiTarget {
        base_url: base,
        model: Some("test-model".into()),
        vision_model: None,
        fallback_url: None,
        fallback_key: None,
        main_url: None,
        api_key: Some(KEY.into()),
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
    let text = report.to_string();
    assert!(text.contains("The AI service returned 404 Not Found: {\\\"error\\\":\\\"no router for requested model ***"), "{report}");
    assert!(text.contains("does not serve a model by this name"), "{report}");
    assert!(!text.contains(KEY) && !text.contains("\\u001b"), "{report}");
}
