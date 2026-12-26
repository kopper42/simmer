use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde_json::{json, Map, Value};

/// Details of a write that was refused because the repository is not in the state the
/// caller expected. Rendered inside the error object of a 409 response.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct ConflictDetails {
    /// Machine-readable reason:
    /// * `revision_mismatch`: the file changed since the caller read it
    ///   (`current_revision` is the revision now in Git),
    /// * `deleted`: the caller sent a revision but the file no longer exists,
    /// * `already_exists`: a create targets a path that exists in Git,
    /// * `remote_busy`: the remote kept advancing and the bounded retries ran out,
    /// * `id_conflict`: the request named a recipe id that several files carry (`paths`);
    ///   address one of them by path.
    pub reason: String,
    pub path: Option<String>,
    pub expected_revision: Option<String>,
    /// The file's blob sha at the fetched remote head (`null` when it does not exist).
    pub current_revision: Option<String>,
    pub operation_id: Option<String>,
    /// `id_conflict`: every file that carries the id the request was addressed by.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
}

/// Every failure in the service maps to one of these; HTTP renders it as
/// `{"error": {"code": "...", "message": "...", ...details}}` and MCP as a structured tool error
/// with the same object.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("{0}")]
    BadRequest(String),
    /// A 400 `bad_request` whose error object carries more fields (`details`), such as the day
    /// of the entry a meal-plan rule names.
    #[error("{message}")]
    BadRequestWith { message: String, details: Box<Map<String, Value>> },
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Conflict(String),
    /// A precondition against the fetched Git state failed (409 with [`ConflictDetails`]).
    #[error("{message}")]
    StaleWrite { message: String, details: Box<ConflictDetails> },
    /// A multi-file operation's previewed target set no longer matches the fetched Git state
    /// (409). `details` is added to the error object: `reason`, `operation_id`,
    /// `preview_commit`, `current_commit`, `changed`, `appeared`, `disappeared`.
    #[error("{message}")]
    SetConflict { message: String, details: Box<Map<String, Value>> },
    /// A shopping-list preview no longer matches what a commit would do, or is older than its
    /// 15 minutes (409 `preview_expired`). `details` is added to the error object: `reason`
    /// (`expired` or `changed`) and `preview`, a fresh preview to show instead.
    #[error("{message}")]
    PreviewExpired { message: String, details: Box<Map<String, Value>> },
    /// A write that needs the caller to choose first (409 `choice_needed`): a shift of the meal
    /// plan that would carry meals past a free day. `details` is added to the error object
    /// (for the shift: `reason`, `free_day`, `before`, `after`).
    #[error("{message}")]
    ChoiceNeeded { message: String, details: Box<Map<String, Value>> },
    /// Update/delete without an expected revision while `REQUIRE_REVISION` is on (428).
    #[error("{0}")]
    RevisionRequired(String),
    /// An idempotency key was reused with a different request or by a different caller (422).
    #[error("{message}")]
    IdempotencyMismatch { message: String, operation_id: String },
    /// The push may or may not have reached the remote and the remote could not be
    /// checked. Resolve later with `GET /api/operations/{operation_id}` (502).
    #[error("{message}")]
    OutcomeUnknown { message: String, operation_id: String, commit: Option<String> },
    /// The remote definitely did not take the write (declined, or confirmed absent) (502).
    #[error("{message}")]
    NotSaved { message: String, operation_id: Option<String> },
    /// The request is well-formed but the content it needs cannot be used as it is (422): a
    /// recipe file that is not UTF-8 text, or metadata the editor cannot change safely.
    /// `reason` is machine-readable (`invalid_utf8`, `metadata_not_editable`, ...).
    #[error("{message}")]
    Unprocessable { message: String, reason: &'static str, path: Option<String> },
    /// 422 about a recipe's picture references (docs/IMAGES.md): `code` is
    /// `image_not_found` or `too_many_images`; `image` names the picture path.
    #[error("{message}")]
    ImageRefused { code: &'static str, message: String, image: Option<String> },
    /// 422 `missing_pictures`: a restore (docs/MCP.md) would reference pictures that are
    /// neither in the repository nor in the restored version; `pictures` lists them.
    #[error("{message}")]
    MissingPictures { message: String, pictures: Vec<String> },
    #[error("{0}")]
    Unauthorized(String),
    #[error("{0}")]
    Forbidden(String),
    /// Something an administrator switched off (403): an AI feature (`feature_off`, with
    /// `feature`), MCP (`mcp_off`), a writing MCP tool in read-only mode (`mcp_read_only`), or
    /// `/mcp` for web pages of other sites (`origin_not_allowed`). See [`crate::features`].
    #[error("{message}")]
    SwitchedOff { code: &'static str, message: String, feature: Option<&'static str> },
    #[error("{0}")]
    Busy(String),
    #[error("{0}")]
    Unavailable(String),
    /// 503 `unavailable` like [`AppError::Unavailable`], for a cause whose text can carry
    /// internal detail (git stderr with the remote's host, user and paths): clients see
    /// `message`; `detail` goes to the server log only (see [`AppError::public_message`]).
    #[error("{message}: {detail}")]
    UnavailableDetail { message: String, detail: String },
    /// 503 for load (src/overload.rs): `overloaded` (no free slot) or `timed_out` (no answer
    /// within the request timeout); `retry_after` becomes `Retry-After` when set.
    #[error("{message}")]
    Overloaded { code: &'static str, message: String, retry_after: Option<u64> },
    /// An upstream service answered, but with something unusable (e.g. an oversized LLM reply).
    #[error("{0}")]
    BadGateway(String),
    /// 502 like [`AppError::BadGateway`], with a `code` of its own that tells a client what to
    /// do: `picture_key_refused` (the picture service answered 401 or 403 to its key).
    #[error("{message}")]
    UpstreamRefused { code: &'static str, message: String },
    /// A request body, text or picture over its limit (413 `payload_too_large`).
    #[error("{0}")]
    PayloadTooLarge(String),
    /// A recipe draft found no recognisable recipe in the page, text or picture (422).
    #[error("{0}")]
    NoRecipeFound(String),
    /// A draft URL with a scheme other than http/https, or one that resolves to a private,
    /// loopback or link-local address (422).
    #[error("{0}")]
    UrlNotAllowed(String),
    /// A draft page could not be fetched: DNS, timeout, HTTP error, not HTML, too large (502).
    #[error("{0}")]
    FetchFailed(String),
    #[error("git: {0}")]
    Git(String),
    #[error("database: {0}")]
    Db(#[from] sqlx::Error),
    #[error("{0}")]
    Internal(String),
}

impl AppError {
    pub fn unauthorized() -> Self {
        AppError::Unauthorized("missing or invalid credentials".into())
    }

    pub fn stale(message: impl Into<String>, details: ConflictDetails) -> Self {
        AppError::StaleWrite { message: message.into(), details: Box::new(details) }
    }

    pub fn code(&self) -> &'static str {
        match self {
            AppError::BadRequest(_) | AppError::BadRequestWith { .. } => "bad_request",
            AppError::NotFound(_) => "not_found",
            AppError::Conflict(_) | AppError::StaleWrite { .. } | AppError::SetConflict { .. } => "conflict",
            AppError::PreviewExpired { .. } => "preview_expired",
            AppError::ChoiceNeeded { .. } => "choice_needed",
            AppError::RevisionRequired(_) => "revision_required",
            AppError::IdempotencyMismatch { .. } => "idempotency_key_reused",
            AppError::OutcomeUnknown { .. } => "outcome_unknown",
            AppError::NotSaved { .. } => "not_saved",
            AppError::Unprocessable { .. } => "unprocessable",
            AppError::ImageRefused { code, .. } | AppError::SwitchedOff { code, .. } | AppError::UpstreamRefused { code, .. } | AppError::Overloaded { code, .. } => code,
            AppError::MissingPictures { .. } => "missing_pictures",
            AppError::Unauthorized(_) => "unauthorized",
            AppError::Forbidden(_) => "forbidden",
            AppError::Busy(_) => "busy",
            AppError::Unavailable(_) | AppError::UnavailableDetail { .. } => "unavailable",
            AppError::BadGateway(_) => "bad_gateway",
            AppError::PayloadTooLarge(_) => "payload_too_large",
            AppError::NoRecipeFound(_) => "no_recipe_found",
            AppError::UrlNotAllowed(_) => "url_not_allowed",
            AppError::FetchFailed(_) => "fetch_failed",
            AppError::Git(_) => "git_error",
            AppError::Db(_) => "database_error",
            AppError::Internal(_) => "internal_error",
        }
    }

    pub fn status(&self) -> StatusCode {
        match self {
            AppError::BadRequest(_) | AppError::BadRequestWith { .. } => StatusCode::BAD_REQUEST,
            AppError::NotFound(_) => StatusCode::NOT_FOUND,
            AppError::Conflict(_) | AppError::StaleWrite { .. } | AppError::SetConflict { .. } | AppError::PreviewExpired { .. } | AppError::ChoiceNeeded { .. } => StatusCode::CONFLICT,
            AppError::RevisionRequired(_) => StatusCode::PRECONDITION_REQUIRED,
            AppError::IdempotencyMismatch { .. } => StatusCode::UNPROCESSABLE_ENTITY,
            AppError::OutcomeUnknown { .. } | AppError::NotSaved { .. } => StatusCode::BAD_GATEWAY,
            AppError::Unprocessable { .. } | AppError::ImageRefused { .. } | AppError::MissingPictures { .. } => StatusCode::UNPROCESSABLE_ENTITY,
            AppError::Unauthorized(_) => StatusCode::UNAUTHORIZED,
            AppError::Forbidden(_) | AppError::SwitchedOff { .. } => StatusCode::FORBIDDEN,
            AppError::Busy(_) => StatusCode::TOO_MANY_REQUESTS,
            AppError::Unavailable(_) | AppError::UnavailableDetail { .. } | AppError::Overloaded { .. } => StatusCode::SERVICE_UNAVAILABLE,
            AppError::BadGateway(_) | AppError::UpstreamRefused { .. } => StatusCode::BAD_GATEWAY,
            AppError::PayloadTooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            AppError::NoRecipeFound(_) | AppError::UrlNotAllowed(_) => StatusCode::UNPROCESSABLE_ENTITY,
            AppError::FetchFailed(_) => StatusCode::BAD_GATEWAY,
            AppError::Git(_) => StatusCode::BAD_GATEWAY,
            AppError::Db(_) | AppError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// The message a client may see. Errors whose text can carry internal detail (git
    /// stderr, database error text, file system paths, upstream URLs) get a stable public
    /// message plus an error id instead; the detail is logged once, server side, with the
    /// same id (`error_id` in the log line). Returns (message, error id).
    pub fn public_message(&self) -> (String, Option<String>) {
        let public = match self {
            AppError::Db(_) => Some("internal database error".to_string()),
            AppError::Internal(_) => Some("internal error".to_string()),
            AppError::Git(_) => Some("the recipe repository could not complete the operation".to_string()),
            AppError::UnavailableDetail { message, .. } => Some(message.clone()),
            AppError::NotSaved { .. } => Some("not saved: the recipe repository did not accept the change; nothing was written, and retrying is safe".to_string()),
            AppError::OutcomeUnknown { .. } => Some(
                "the change may or may not have been saved; resolve it with GET /api/operations/{operation_id} (MCP: operations_get) before retrying"
                    .to_string(),
            ),
            _ => None,
        };
        match public {
            None => (self.to_string(), None),
            Some(m) => {
                let id = new_error_id();
                tracing::error!(error_id = %id, code = self.code(), error = %self, "request failed");
                (format!("{m} (error id {id}; the details are in the server log)"), Some(id))
            }
        }
    }

    /// `{"error": {"code", "message", ...}}`. Structured errors add their fields to the
    /// error object: conflicts add `reason`, `path`, `expected_revision`, `current_revision`
    /// and `operation_id`; key reuse, unknown and not-saved outcomes add `operation_id`
    /// (and `outcome`, `commit` where relevant). Internal errors carry a public message and
    /// `error_id` (see [`AppError::public_message`]); the detail is only logged.
    pub fn to_json(&self) -> Value {
        let mut e = Map::new();
        let (message, error_id) = self.public_message();
        e.insert("code".into(), json!(self.code()));
        e.insert("message".into(), json!(message));
        if let Some(id) = error_id {
            e.insert("error_id".into(), json!(id));
        }
        match self {
            AppError::StaleWrite { details, .. } => {
                if let Ok(Value::Object(m)) = serde_json::to_value(details.as_ref()) {
                    e.extend(m);
                }
            }
            AppError::SetConflict { details, .. } | AppError::PreviewExpired { details, .. } | AppError::ChoiceNeeded { details, .. } | AppError::BadRequestWith { details, .. } => {
                e.extend(details.as_ref().clone());
            }
            AppError::IdempotencyMismatch { operation_id, .. } => {
                e.insert("operation_id".into(), json!(operation_id));
            }
            AppError::OutcomeUnknown { operation_id, commit, .. } => {
                e.insert("operation_id".into(), json!(operation_id));
                e.insert("outcome".into(), json!("unknown"));
                e.insert("commit".into(), json!(commit));
            }
            AppError::NotSaved { operation_id, .. } => {
                e.insert("operation_id".into(), json!(operation_id));
                e.insert("outcome".into(), json!("not_saved"));
            }
            AppError::Unprocessable { reason, path, .. } => {
                e.insert("reason".into(), json!(reason));
                if let Some(p) = path {
                    e.insert("path".into(), json!(p));
                }
            }
            AppError::ImageRefused { image: Some(p), .. } => {
                e.insert("image".into(), json!(p));
            }
            AppError::MissingPictures { pictures, .. } => {
                e.insert("pictures".into(), json!(pictures));
            }
            AppError::SwitchedOff { feature: Some(f), .. } => {
                e.insert("feature".into(), json!(f));
            }
            _ => {}
        }
        json!({ "error": Value::Object(e) })
    }
}

/// A short random id that ties a client-visible error to its server log line.
pub fn new_error_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..12].to_string()
}

/// Seconds a client is asked to wait (`Retry-After`) after a 429 `busy`.
pub const BUSY_RETRY_AFTER_SECS: u64 = 2;

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let mut r = (self.status(), axum::Json(self.to_json())).into_response();
        if matches!(self, AppError::Busy(_)) {
            r.headers_mut().insert(axum::http::header::RETRY_AFTER, axum::http::HeaderValue::from(BUSY_RETRY_AFTER_SECS));
        }
        if let AppError::Overloaded { retry_after: Some(secs), .. } = self {
            r.headers_mut().insert(axum::http::header::RETRY_AFTER, axum::http::HeaderValue::from(secs));
        }
        r
    }
}

impl From<std::io::Error> for AppError {
    fn from(e: std::io::Error) -> Self {
        AppError::Internal(format!("io: {e}"))
    }
}

pub type AppResult<T> = Result<T, AppError>;
