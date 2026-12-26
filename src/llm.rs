//! OpenAI-compatible client for the AI service (for example llama-swap). One in-flight request at a time.
//!
//! Contract:
//! * One inference slot; a second concurrent call gets 429 (`Busy`).
//! * One total time budget per call (`LLM_TIMEOUT_SECS`, default 180 s), shared by the primary
//!   endpoint, the fallback endpoint and the retries without fields the endpoint refused
//!   (the reasoning fields of [`DraftReasoning`], `response_format`; see `LlmClient::attempt`).
//!   The slot is never held longer than that budget.
//! * Upstream bodies larger than `LLM_MAX_RESPONSE_BYTES` are refused with 502.
//! * Cancellation: everything runs inside the caller's future. When Axum drops the handler future
//!   (client disconnected), the in-flight reqwest future is dropped, which closes the upstream
//!   connection, and the semaphore permit is released. Nothing is spawned.
//! * Provider quirks ([`crate::providers`]): an endpoint whose address is a preset's leaves
//!   out the request fields that preset refuses, for that endpoint only. The presets are read
//!   from the data directory when the client is built (at start, and when a setting of the
//!   text model changes, [`crate::service::live`]), so a changed `ai-providers.toml` takes
//!   effect then.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::Semaphore;

use crate::config::Config;
use crate::error::{AppError, AppResult};
use crate::models::ChatTurn;
use crate::providers::{self, Provider, Quirks};

/// Size limits for Q&A input and model output (the `LLM_MAX_*` settings, read in `config`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlmLimits {
    /// `LLM_MAX_QUESTION_CHARS` (default 2000).
    pub max_question_chars: usize,
    /// `LLM_MAX_HISTORY_TURNS` (default 8, what the web UI keeps).
    pub max_history_turns: usize,
    /// `LLM_MAX_HISTORY_CHARS`: total characters over all history turns (default 16000).
    pub max_history_chars: usize,
    /// `LLM_MAX_RESPONSE_BYTES`: largest upstream response body accepted (default 256 KiB).
    pub max_response_bytes: usize,
}

impl Default for LlmLimits {
    fn default() -> Self {
        Self { max_question_chars: 2000, max_history_turns: 8, max_history_chars: 16_000, max_response_bytes: 256 * 1024 }
    }
}

/// Validate a Q&A request and turn it into chat messages (history first, question last).
/// Only `user` and `assistant` roles are accepted; sizes are capped by `limits`.
pub fn ask_messages(limits: &LlmLimits, question: &str, history: &[ChatTurn]) -> AppResult<Vec<(String, String)>> {
    let q = question.trim();
    if q.is_empty() {
        return Err(AppError::BadRequest("the question is empty".into()));
    }
    let q_len = q.chars().count();
    if q_len > limits.max_question_chars {
        return Err(AppError::BadRequest(format!("the question is too long ({q_len} characters; the limit is {})", limits.max_question_chars)));
    }
    if history.len() > limits.max_history_turns {
        return Err(AppError::BadRequest(format!("history has {} turns; send at most the last {}", history.len(), limits.max_history_turns)));
    }
    let mut total = 0usize;
    let mut messages = Vec::with_capacity(history.len() + 1);
    for (n, t) in history.iter().enumerate() {
        if t.role != "user" && t.role != "assistant" {
            return Err(AppError::BadRequest(format!("history turn {n} has role {:?}; only \"user\" and \"assistant\" are allowed", t.role)));
        }
        total += t.content.chars().count();
        if !t.content.trim().is_empty() {
            messages.push((t.role.clone(), t.content.clone()));
        }
    }
    if total > limits.max_history_chars {
        return Err(AppError::BadRequest(format!("history is too long ({total} characters; the limit is {}); drop older turns", limits.max_history_chars)));
    }
    messages.push(("user".into(), q.to_string()));
    Ok(messages)
}

/// `ai.draft_reasoning` (`LLM_DRAFT_REASONING`): what the recipe-draft requests
/// ([`LlmClient::draft_json_held`]) ask of the model's reasoning. Every other request is
/// sent without these fields.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DraftReasoning {
    /// Nothing is added: the model reasons as its server is set up to.
    #[default]
    Default,
    /// `"chat_template_kwargs": {"enable_thinking": false}` (llama.cpp's llama-server and
    /// others that pass it to the chat template).
    Off,
    /// `"reasoning_effort": "low"`.
    Low,
}

/// The request fields [`DraftReasoning`] may add. On a 400 or 422 they are left out of the
/// retry.
pub const REASONING_FIELDS: &[&str] = &["chat_template_kwargs", "reasoning_effort"];
/// Left out of the last retry: llama-server may not support it.
const FORMAT_FIELD: &[&str] = &["response_format"];

impl DraftReasoning {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "default" | "" => Ok(DraftReasoning::Default),
            "off" => Ok(DraftReasoning::Off),
            "low" => Ok(DraftReasoning::Low),
            _ => Err(format!("LLM_DRAFT_REASONING={:?} must be default, off or low", s.trim())),
        }
    }

    /// The field this value adds at the end of a draft request.
    fn field(self) -> Option<(&'static str, Value)> {
        match self {
            DraftReasoning::Default => None,
            DraftReasoning::Off => Some(("chat_template_kwargs", json!({"enable_thinking": false}))),
            DraftReasoning::Low => Some(("reasoning_effort", json!("low"))),
        }
    }
}

/// The first request body of a call that asks for a JSON object ([`LlmClient::draft_json_held`],
/// [`LlmClient::probe_json`]), with the field of `reasoning` last.
fn draft_body(model: &str, system: &str, user: Value, reasoning: DraftReasoning) -> Value {
    let mut body = json!({
        "model": model,
        "messages": [{"role": "system", "content": system}, {"role": "user", "content": user}],
        "temperature": 0.1,
        "response_format": {"type": "json_object"},
    });
    if let Some((k, v)) = reasoning.field() {
        body[k] = v;
    }
    body
}

/// Endpoint and tuning settings for [`LlmClient`].
#[derive(Debug, Clone)]
pub struct LlmSettings {
    pub base_url: String,
    pub fallback_url: String,
    pub model: String,
    pub api_key: Option<String>,
    /// Total time budget per call, across all endpoints and retries.
    pub budget: Duration,
    pub limits: LlmLimits,
}

impl LlmSettings {
    pub fn from_config(cfg: &Config) -> Self {
        Self {
            base_url: cfg.llm_base_url.clone(),
            fallback_url: cfg.llm_base_url_fallback.clone(),
            model: cfg.llm_model.clone(),
            api_key: cfg.llm_api_key.clone(),
            budget: Duration::from_secs(cfg.llm_timeout_secs.max(1)),
            limits: cfg.llm_limits.clone(),
        }
    }
}

/// One endpoint: its address (without a trailing `/`) and the quirks of its preset.
struct Endpoint {
    url: String,
    quirks: Quirks,
}

pub struct LlmClient {
    http: reqwest::Client,
    endpoints: Vec<Endpoint>,
    pub model: String,
    /// `LLM_VISION_MODEL`: the model picture drafts are sent to (same endpoints, slot and
    /// budget as the text model). `None`: picture drafts are unavailable.
    pub vision_model: Option<String>,
    api_key: Option<String>,
    budget: Duration,
    pub limits: LlmLimits,
    slot: Arc<Semaphore>,
}

/// The inference slot, held across several calls ([`LlmClient::take_slot`]).
pub struct HeldSlot {
    _permit: tokio::sync::OwnedSemaphorePermit,
    deadline: tokio::time::Instant,
}

/// Who reads an error message of the AI service: anyone who may use an AI feature (`User`),
/// or an administrator running the settings Test (`Admin`), who also sees the start of the
/// service's error answer (cleaned, the key masked), since it says why the model failed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Detail {
    User,
    Admin,
}

/// Characters of an error answer the log keeps ([`clean_body`]).
const LOGGED_BODY_CHARS: usize = 500;
/// Characters of an error answer the settings Test shows.
const SHOWN_BODY_CHARS: usize = 300;
/// The message when the AI service's answer could not be read (the detail is logged).
const UNREADABLE_ANSWER: &str = "The AI service's answer could not be read";
/// The message when the AI service's answer is not JSON (the detail is logged).
const NOT_JSON_ANSWER: &str = "The AI service's answer is not JSON";

/// Why one attempt against one endpoint failed.
enum Attempt {
    /// Upstream answered with a non-success status.
    Status(u16, AppError),
    /// Anything else (connect error, unreadable body, oversized body, non-JSON envelope).
    Other(AppError),
}

impl Attempt {
    fn into_error(self) -> AppError {
        match self {
            Attempt::Status(_, e) | Attempt::Other(e) => e,
        }
    }
}

impl LlmClient {
    /// The client of a server's settings. With the master switch off (`[ai] enabled = false`)
    /// it has no endpoint at all, so nothing can reach the AI host even if a caller forgets to
    /// ask [`Config::feature`]; the per-feature switches are checked by the callers.
    pub fn new(cfg: &Config) -> Self {
        let mut s = LlmSettings::from_config(cfg);
        if !cfg.ai.enabled {
            s.base_url.clear();
            s.fallback_url.clear();
        }
        let off = s.base_url.trim().is_empty() && s.fallback_url.trim().is_empty();
        let client = Self::with_settings(s).with_vision_model(cfg.llm_vision_model.clone());
        if off {
            return client;
        }
        client.with_providers(&providers::load(&cfg.data_dir).list)
    }

    /// Give each endpoint the quirks of the preset with its address ([`providers::quirks_for`]).
    /// A client built with [`Self::with_settings`] alone has no quirks.
    pub fn with_providers(mut self, list: &[Provider]) -> Self {
        for e in &mut self.endpoints {
            e.quirks = providers::quirks_for(list, &e.url);
        }
        self
    }

    /// Set the vision model (see [`LlmClient::vision_model`]).
    pub fn with_vision_model(mut self, model: Option<String>) -> Self {
        self.vision_model = model.map(|m| m.trim().to_string()).filter(|m| !m.is_empty());
        self
    }

    pub fn with_settings(s: LlmSettings) -> Self {
        // No overall reqwest timeout: the per-call budget below covers every attempt. Never follow
        // a redirect: a 307 would send the prompt, its pictures and the key to another host
        // (a redirect answer is an error, see `post_one`).
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15).min(s.budget))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("reqwest client");
        Self {
            http,
            endpoints: unique_urls(s.base_url.trim_end_matches('/'), s.fallback_url.trim_end_matches('/'))
                .into_iter()
                .map(|url| Endpoint { url, quirks: Quirks::default() })
                .collect(),
            model: s.model,
            vision_model: None,
            api_key: s.api_key,
            budget: s.budget,
            limits: s.limits,
            slot: Arc::new(Semaphore::new(1)),
        }
    }

    /// Free inference slots (1 when idle). For tests and diagnostics.
    pub fn available_slots(&self) -> usize {
        self.slot.available_permits()
    }

    /// Take the slot, then try the endpoints within one total budget.
    async fn post_chat(&self, body: Value, detail: Detail) -> AppResult<Value> {
        let _permit = self
            .slot
            .clone()
            .try_acquire_owned()
            .map_err(|_| AppError::Busy("the kitchen brain is already busy; try again in a moment".into()))?;
        let mut body = body;
        match tokio::time::timeout(self.budget, self.try_endpoints(&mut body, detail)).await {
            Ok(r) => r,
            Err(_) => Err(AppError::Unavailable(format!(
                "The AI service did not answer within {} s (one budget shared by all endpoints; the model may still be loading, try again)",
                self.budget.as_secs_f64()
            ))),
        }
        // `_permit` is dropped here, or when this future is dropped (client disconnect).
    }

    /// Send `body` to each endpoint in turn until one answers. `body` is borrowed mutably only
    /// to leave fields out of one request: the fields an endpoint's quirks name, and the
    /// fields left out of a retry ([`Self::attempt`]). Each is taken out for that request and put
    /// back at its place, so the next endpoint (and the caller) get the body exactly as it
    /// was, without a copy of a conversation that may hold pictures.
    async fn try_endpoints(&self, body: &mut Value, detail: Detail) -> AppResult<Value> {
        if self.endpoints.is_empty() {
            return Err(AppError::Unavailable("the AI features are not set up on this server (no AI endpoint is configured)".into()));
        }
        let mut last = AppError::Unavailable("The AI service is not reachable".into());
        for ep in &self.endpoints {
            let taken = take_fields(body, &ep.quirks.omitted_fields());
            let r = self.attempt(&ep.url, body, detail).await;
            put_back(body, taken);
            match r {
                Ok(v) => return Ok(v),
                Err(Attempt::Other(e @ AppError::BadGateway(_))) => {
                    // the endpoint answered but the answer is unusable; do not spend the budget again
                    return Err(e);
                }
                Err(e) => {
                    let e = e.into_error();
                    tracing::warn!(url = %crate::draft::fetch::loggable_str(&ep.url), error = %e, "LLM request failed");
                    last = e;
                }
            }
        }
        Err(last)
    }

    /// One endpoint: the request, and while it is refused with 400 or 422 at most two retries
    /// on this endpoint, each leaving out more of the fields an endpoint may not know:
    ///
    /// 1. the reasoning fields ([`DraftReasoning`]), when the body has any, `response_format`
    ///    kept;
    /// 2. `response_format` too, when the body has it (llama-server may not support it).
    ///
    /// So an endpoint that refuses only `response_format` while reasoning fields are sent gets
    /// its answer at the second retry, without both. Each retry is logged at info once. Every
    /// field goes back at its place afterwards.
    async fn attempt(&self, url: &str, body: &mut Value, detail: Detail) -> Result<Value, Attempt> {
        let mut r = self.post_one(url, body, detail).await;
        let mut left_out = vec![];
        for (fields, what) in [(REASONING_FIELDS, "the reasoning fields"), (FORMAT_FIELD, "response_format")] {
            let Err(Attempt::Status(400 | 422, e)) = &r else { break };
            let taken = take_fields(body, fields);
            if taken.is_empty() {
                continue;
            }
            tracing::info!(url = %crate::draft::fetch::loggable_str(url), error = %e, "retrying LLM call without {what}");
            // the fields taken later go back first, so each finds its old place
            left_out.splice(0..0, [taken]);
            r = self.post_one(url, body, detail).await;
        }
        for taken in left_out {
            put_back(body, taken);
        }
        r
    }

    async fn post_one(&self, base: &str, body: &Value, detail: Detail) -> Result<Value, Attempt> {
        let url = format!("{base}/chat/completions");
        let mut req = self.http.post(&url).json(body);
        if let Some(k) = &self.api_key {
            req = req.bearer_auth(k);
        }
        let res = req.send().await.map_err(|e| Attempt::Other(classify_reqwest(e, base)))?;
        let status = res.status();
        if status.is_redirection() {
            // the target goes to the log only: users of the AI features see this message, and
            // the address may name an internal host. Not retried on this endpoint; the
            // fallback address is still tried, as after any other refusal.
            let to = res
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|l| res.url().join(l).ok())
                .map(|u| crate::draft::fetch::loggable(&u))
                .unwrap_or_default();
            tracing::warn!(endpoint = %crate::draft::fetch::loggable_str(base), %status, location = %to, "the AI address answered with a redirect, which is not followed");
            return Err(Attempt::Status(status.as_u16(), AppError::Unavailable(redirect_message(status))));
        }
        let max = self.limits.max_response_bytes;
        let buf = read_capped(res, max).await.map_err(|e| {
            Attempt::Other(match e {
                BodyError::TooLarge => AppError::BadGateway(format!("The AI service's response exceeded the {max}-byte limit")),
                BodyError::Read(e) => {
                    tracing::warn!(endpoint = %crate::draft::fetch::loggable_str(base), %status, error = %e.without_url(), "the AI service's answer could not be read");
                    AppError::Unavailable(UNREADABLE_ANSWER.into())
                }
            })
        })?;
        let text = String::from_utf8_lossy(&buf);
        let key = self.api_key.as_deref();
        if !status.is_success() {
            // The body can name internal hosts, echo the prompt or the key: it goes to the log
            // (cleaned), and to the message only for the administrators' settings Test.
            tracing::warn!(endpoint = %crate::draft::fetch::loggable_str(base), %status, body = %clean_body(&text, key, LOGGED_BODY_CHARS), "the AI service answered with an error");
            let message = match detail {
                Detail::Admin => format!("The AI service returned {status}: {}", clean_body(&text, key, SHOWN_BODY_CHARS)),
                Detail::User => format!("The AI service returned {status}."),
            };
            return Err(Attempt::Status(status.as_u16(), AppError::Unavailable(message)));
        }
        serde_json::from_str(&text).map_err(|e| {
            // a serde error can quote a piece of the body
            tracing::warn!(endpoint = %crate::draft::fetch::loggable_str(base), %status, error = %e, body = %clean_body(&text, key, LOGGED_BODY_CHARS), "the AI service's answer is not JSON");
            Attempt::Other(AppError::BadGateway(match detail {
                Detail::Admin => format!("{NOT_JSON_ANSWER}: {}", clean_body(&e.to_string(), key, SHOWN_BODY_CHARS)),
                Detail::User => NOT_JSON_ANSWER.into(),
            }))
        })
    }

    /// Ask for a JSON object. The outer error is transport/availability (429/502/503); the inner
    /// `Err` means the model answered but its content was not a JSON value (callers fall back).
    pub async fn chat_json(&self, system: &str, user: &str) -> AppResult<Result<Value, String>> {
        let body = json!({
            "model": self.model,
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": user},
            ],
            "temperature": 0.2,
            "response_format": {"type": "json_object"},
        });
        let v = self.post_chat(body, Detail::User).await?;
        Ok(extract_json(&v))
    }

    /// Ask `model` for a JSON object and let `check` accept it, with at most `repairs` more
    /// rounds in the same conversation: when `check` refuses an answer, its reason goes back
    /// to the model as the next user turn. Every round runs inside ONE inference slot and ONE
    /// total time budget (the slot is taken once; a concurrent call gets 429 `busy`).
    ///
    /// `user` is the first user message's `content`: a string, or an array of OpenAI-style
    /// content parts (`{"type": "text", ...}`, `{"type": "image_url", ...}`).
    ///
    /// The outer error is transport/availability (429/502/503); the inner `Err` is the last
    /// reason `check` gave when no round produced an acceptable answer.
    ///
    pub async fn chat_json_repair<T>(
        &self,
        model: &str,
        system: &str,
        user: Value,
        repairs: usize,
        check: impl FnMut(Result<Value, String>) -> Result<T, String>,
    ) -> AppResult<Result<T, String>> {
        let slot = self.take_slot()?;
        self.chat_json_repair_held(&slot, model, system, user, repairs, check).await
    }

    /// Take the inference slot for several calls in a row (429 `busy` when it is taken). The
    /// slot is released when the returned [`HeldSlot`] is dropped, and every call made with it
    /// shares ONE time budget that starts now, so the slot is never held longer than
    /// `LLM_TIMEOUT_SECS`.
    pub fn take_slot(&self) -> AppResult<HeldSlot> {
        let permit = self
            .slot
            .clone()
            .try_acquire_owned()
            .map_err(|_| AppError::Busy("the kitchen brain is already busy; try again in a moment".into()))?;
        Ok(HeldSlot { _permit: permit, deadline: tokio::time::Instant::now() + self.budget })
    }

    /// [`Self::chat_json_repair`] inside a slot the caller already holds ([`Self::take_slot`]),
    /// so a follow-up question cannot lose the slot to another request between two calls.
    /// The time limit is what is left of the held slot's budget.
    pub async fn chat_json_repair_held<T>(
        &self,
        slot: &HeldSlot,
        model: &str,
        system: &str,
        user: Value,
        repairs: usize,
        check: impl FnMut(Result<Value, String>) -> Result<T, String>,
    ) -> AppResult<Result<T, String>> {
        self.draft_json_held(slot, DraftReasoning::Default, model, system, user, repairs, check).await
    }

    /// [`Self::chat_json_repair_held`] for a recipe draft: the request also carries the field
    /// of `reasoning` (`ai.draft_reasoning`), which no other request does.
    #[allow(clippy::too_many_arguments)]
    pub async fn draft_json_held<T>(
        &self,
        slot: &HeldSlot,
        reasoning: DraftReasoning,
        model: &str,
        system: &str,
        user: Value,
        repairs: usize,
        mut check: impl FnMut(Result<Value, String>) -> Result<T, String>,
    ) -> AppResult<Result<T, String>> {
        let rounds = async {
            // one request body for every round: a repair round appends two messages to it
            // instead of building it again from a deep copy of the conversation (the first user
            // message can hold pictures of several MiB)
            let mut body = draft_body(model, system, user, reasoning);
            let mut round = 0usize;
            loop {
                let v = self.try_endpoints(&mut body, Detail::User).await?;
                let parsed = extract_json(&v);
                let said = message_content(&v).map(|c| strip_think(&c)).unwrap_or_default();
                match check(parsed) {
                    Ok(t) => return Ok(Ok(t)),
                    Err(why) if round < repairs => {
                        round += 1;
                        let messages = body["messages"].as_array_mut().expect("the messages list built above");
                        messages.push(json!({"role": "assistant", "content": said}));
                        messages.push(json!({"role": "user", "content": format!(
                            "Your answer could not be used: {why}\nReply again with the complete corrected JSON object only, following every rule of the first message."
                        )}));
                    }
                    Err(why) => return Ok(Err(why)),
                }
            }
        };
        match tokio::time::timeout_at(slot.deadline, rounds).await {
            Ok(r) => r,
            Err(_) => Err(AppError::Unavailable(format!(
                "The AI service did not answer within {} s (one budget shared by all endpoints and retries; the model may still be loading, try again)",
                self.budget.as_secs_f64()
            ))),
        }
    }

    /// One request in the form the drafts and smart scaling send ([`Self::chat_json_repair`]:
    /// a JSON object asked for, the retry without `response_format`, the endpoints' quirks),
    /// without repair rounds and without the fields of `ai.draft_reasoning`, for the settings
    /// Test ([`crate::setup::probe`]). `user` is a string or a list of content parts, as there.
    pub async fn probe_json(&self, model: &str, system: &str, user: Value) -> AppResult<ProbeAnswer> {
        let v = self.post_chat(draft_body(model, system, user, DraftReasoning::Default), Detail::Admin).await?;
        let raw = message_content(&v).unwrap_or_default();
        let said = strip_think(&raw);
        let message = &v["choices"][0]["message"];
        let reasoned = raw.contains("<think>")
            || ["reasoning_content", "reasoning"].iter().any(|k| message[*k].as_str().is_some_and(|s| !s.trim().is_empty()));
        Ok(ProbeAnswer { json: extract_json(&v), thought_only: said.is_empty() && reasoned, said })
    }

    /// Plain-text chat. `messages` must already be validated (see [`ask_messages`]).
    pub async fn chat_text(&self, system: &str, messages: &[(String, String)]) -> AppResult<String> {
        let mut msgs = vec![json!({"role": "system", "content": system})];
        for (role, content) in messages {
            if role != "user" && role != "assistant" {
                return Err(AppError::BadRequest(format!("role {role:?} is not allowed")));
            }
            msgs.push(json!({"role": role, "content": content}));
        }
        let body = json!({
            "model": self.model,
            "messages": msgs,
            "temperature": 0.4,
        });
        let v = self.post_chat(body, Detail::User).await?;
        let answer = strip_think(&message_content(&v)?);
        if answer.trim().is_empty() {
            return Err(AppError::BadGateway("The AI service returned an empty answer".into()));
        }
        Ok(answer)
    }
}

/// What a model answered to one test request ([`LlmClient::probe_json`]).
#[derive(Debug)]
pub struct ProbeAnswer {
    /// The answer read as JSON, or why it could not be.
    pub json: Result<Value, String>,
    /// The visible answer, without a think block.
    pub said: String,
    /// The model thought (a think block or a reasoning field) but gave no visible answer.
    pub thought_only: bool,
}

/// Fields taken out of a request body: name, place and value, in the order they were taken.
type Taken = Vec<(&'static str, usize, Value)>;

/// Take `keys` out of `body` (an object), remembering where each was.
fn take_fields(body: &mut Value, keys: &[&'static str]) -> Taken {
    let mut taken = vec![];
    if let Some(o) = body.as_object_mut() {
        for &k in keys {
            if let Some(at) = o.keys().position(|x| x == k) {
                let v = o.shift_remove(k).expect("the key was just found");
                taken.push((k, at, v));
            }
        }
    }
    taken
}

/// Put back what [`take_fields`] took, each at its old place.
fn put_back(body: &mut Value, taken: Taken) {
    if let Some(o) = body.as_object_mut() {
        for (k, at, v) in taken.into_iter().rev() {
            o.shift_insert(at.min(o.len()), k.to_string(), v);
        }
    }
}

fn unique_urls(primary: &str, fallback: &str) -> Vec<String> {
    // an unset endpoint is the empty string: no URL at all means the AI features are off
    let mut v = vec![];
    if !primary.is_empty() {
        v.push(primary.to_string());
    }
    if fallback != primary && !fallback.is_empty() {
        v.push(fallback.to_string());
    }
    v
}

/// The error for a redirect from the AI address (shared with the settings Test,
/// [`crate::setup::probe`]): redirects are not followed, the address must be the final one.
pub fn redirect_message(status: reqwest::StatusCode) -> String {
    format!(
        "The AI service answered with a redirect ({status}); Simmer does not follow redirects, so an administrator must set the address it points to as the AI address"
    )
}

/// The endpoint URL and the transport error text are logged, not shown to clients (they
/// name internal hosts).
fn classify_reqwest(e: reqwest::Error, base: &str) -> AppError {
    // without the address: a query or a user name in it can carry a key
    let e = e.without_url();
    tracing::warn!(endpoint = %crate::draft::fetch::loggable_str(base), error = %e, "LLM request failed");
    if e.is_timeout() {
        AppError::Unavailable("The AI service timed out (the model may still be loading; try again)".into())
    } else if e.is_connect() {
        AppError::Unavailable("cannot reach the AI service".into())
    } else {
        AppError::Unavailable("The AI service request failed".into())
    }
}

fn message_content(v: &Value) -> AppResult<String> {
    let content = &v["choices"][0]["message"]["content"];
    if let Some(s) = content.as_str() {
        return Ok(s.to_string());
    }
    // some servers return an array of parts
    if let Some(arr) = content.as_array() {
        let s: String = arr.iter().filter_map(|p| p.get("text").and_then(|t| t.as_str()).or(p.as_str())).collect();
        if !s.is_empty() {
            return Ok(s);
        }
    }
    Err(AppError::BadGateway("The AI service returned no message content".into()))
}

fn extract_json(v: &Value) -> Result<Value, String> {
    let text = strip_think(&message_content(v).map_err(|e| e.to_string())?);
    let text = text.trim();
    // allow a fenced block if the model ignored instructions
    let text = text.strip_prefix("```json").or_else(|| text.strip_prefix("```")).unwrap_or(text);
    let text = text.strip_suffix("```").unwrap_or(text).trim();
    serde_json::from_str(text).map_err(|e| format!("The AI service did not return JSON: {e}"))
}

pub fn strip_think(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(start) = rest.find("<think>") {
        out.push_str(&rest[..start]);
        if let Some(end) = rest[start..].find("</think>") {
            rest = &rest[start + end + "</think>".len()..];
        } else {
            // drop the unclosed think block
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out.trim().to_string()
}

fn truncate(s: &str, n: usize) -> String {
    let mut t: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        t.push('…');
    }
    t
}

/// An AI service's error answer made fit for the log: the API key replaced by `***` first (so
/// the cut cannot leave a part of it), every control character replaced by a blank (one line,
/// no forged log lines), then cut to `max` characters.
fn clean_body(text: &str, key: Option<&str>, max: usize) -> String {
    let masked = match key.map(str::trim).filter(|k| !k.is_empty()) {
        Some(k) => text.replace(k, "***"),
        None => text.to_string(),
    };
    let one_line: String = masked.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    truncate(one_line.trim(), max)
}

/// Why [`read_capped`] gave up.
pub(crate) enum BodyError {
    /// More than the cap, by `Content-Length` or while reading.
    TooLarge,
    Read(reqwest::Error),
}

/// Read a response body of at most `cap` bytes. A larger declared length is refused before
/// anything is read.
pub(crate) async fn read_capped(mut res: reqwest::Response, cap: usize) -> Result<Vec<u8>, BodyError> {
    if res.content_length().is_some_and(|n| n > cap as u64) {
        return Err(BodyError::TooLarge);
    }
    // room for the declared length (never more than the cap; a body longer than declared
    // grows the buffer and is still held to the cap below), so a large answer is not copied
    // again and again while it arrives
    let mut buf = Vec::with_capacity(initial_capacity(res.content_length(), cap));
    while let Some(chunk) = res.chunk().await.map_err(BodyError::Read)? {
        if buf.len() + chunk.len() > cap {
            return Err(BodyError::TooLarge);
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

/// The buffer to start [`read_capped`] with: the declared length, at most the cap.
fn initial_capacity(declared: Option<u64>, cap: usize) -> usize {
    declared.map_or(0, |n| n.min(cap as u64) as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_buffer_never_starts_larger_than_the_cap() {
        assert_eq!(initial_capacity(None, 100), 0);
        assert_eq!(initial_capacity(Some(40), 100), 40);
        assert_eq!(initial_capacity(Some(u64::MAX), 100), 100);
    }

    #[test]
    fn fields_taken_out_go_back_in_their_place() {
        let mut body = json!({"model": "m", "messages": [], "temperature": 0.1, "response_format": {"type": "json_object"}, "x": 1});
        let before = body.to_string();
        let taken = take_fields(&mut body, &["temperature", "response_format", "absent"]);
        assert_eq!(body.to_string(), r#"{"model":"m","messages":[],"x":1}"#);
        put_back(&mut body, taken);
        assert_eq!(body.to_string(), before);
        let taken = take_fields(&mut body, &[]);
        put_back(&mut body, taken);
        assert_eq!(body.to_string(), before);
    }

    #[test]
    fn the_draft_reasoning_setting_reads_three_words() {
        assert_eq!(DraftReasoning::parse("default"), Ok(DraftReasoning::Default));
        assert_eq!(DraftReasoning::parse(" OFF "), Ok(DraftReasoning::Off));
        assert_eq!(DraftReasoning::parse("low"), Ok(DraftReasoning::Low));
        let e = DraftReasoning::parse("none").unwrap_err();
        assert_eq!(e, "LLM_DRAFT_REASONING=\"none\" must be default, off or low");
        assert_eq!(DraftReasoning::default(), DraftReasoning::Default);
    }

    #[test]
    fn the_draft_body_carries_the_fields_of_the_setting_and_nothing_else() {
        let base = r#""model":"m","messages":[{"role":"system","content":"sys"},{"role":"user","content":"u"}],"temperature":0.1,"response_format":{"type":"json_object"}"#;
        let body = |r| draft_body("m", "sys", json!("u"), r).to_string();
        assert_eq!(body(DraftReasoning::Default), format!("{{{base}}}"), "default: the body as before the setting");
        assert_eq!(body(DraftReasoning::Off), format!(r#"{{{base},"chat_template_kwargs":{{"enable_thinking":false}}}}"#));
        assert_eq!(body(DraftReasoning::Low), format!(r#"{{{base},"reasoning_effort":"low"}}"#));
    }

    #[test]
    fn strips_think_blocks() {
        assert_eq!(strip_think("<think>secret chain</think>\nHello"), "Hello");
        assert_eq!(strip_think("A <think>x</think> B <think>y</think> C"), "A  B  C");
        assert_eq!(strip_think("<think>unclosed"), "");
        assert_eq!(strip_think("just text"), "just text");
    }

    #[test]
    fn clean_body_removes_control_characters() {
        assert_eq!(clean_body("a\nb\r\tc\u{1b}[31md\u{7f}", None, 100), "a b  c [31md");
        assert_eq!(clean_body("  \n x \n ", None, 100), "x");
    }

    #[test]
    fn clean_body_cuts_to_the_length() {
        let long = "x".repeat(600);
        let c = clean_body(&long, None, 500);
        assert_eq!(c.chars().count(), 501, "500 characters and the ellipsis");
        assert!(c.ends_with('…'));
        assert_eq!(clean_body("short", None, 500), "short");
        // characters, not bytes: no panic on a multi-byte cut
        assert_eq!(clean_body("ééé", None, 2), "éé…");
    }

    #[test]
    fn clean_body_masks_the_key() {
        let key = "sk-secret-0123456789";
        let body = format!("{{\"error\":\"bad key {key}\", \"again\":\"{key}\"}}");
        let c = clean_body(&body, Some(key), 500);
        assert!(!c.contains(key) && !c.contains("sk-secret"), "{c}");
        assert_eq!(c.matches("***").count(), 2);
        // no key, an empty key or one of blanks: nothing is masked
        assert_eq!(clean_body("a b", Some(""), 10), "a b");
        assert_eq!(clean_body("a b", Some("  "), 10), "a b");
        assert_eq!(clean_body("a b", None, 10), "a b");
    }

    #[test]
    fn clean_body_masks_before_cutting() {
        // the cut falls inside the key: no part of the key may be left before it
        let key = "sk-secret-0123456789";
        let body = format!("{}{key} tail", "y".repeat(10));
        let c = clean_body(&body, Some(key), 13);
        assert!(!c.contains("sk-"), "{c}");
        assert_eq!(c, format!("{}***…", "y".repeat(10)));
    }
}
