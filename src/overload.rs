//! What the server does under load: how long a request may take before its answer starts, how
//! many requests are served at once (and how many of them may come from visitors without a
//! session), and the small limits that keep one kind of request from piling up. The
//! connection-level limits (the time to send a request head, the number of open connections)
//! are in [`crate::listen`]; their numbers are here too, so every number is in one place.
//!
//! All numbers are provisional, chosen for a household server on a small machine
//! (docs/OPERATIONS.md, "Limits and overload", says what a client sees for each).
//!
//! The pieces, from the outside in (src/routes.rs `app_live`):
//!
//! 1. [`admit`]: every request but `/health` and `/ready` takes a slot of [`MAX_IN_FLIGHT`];
//!    a request without a session also takes one of [`MAX_IN_FLIGHT_ANONYMOUS`]. When either
//!    is used up the request is answered 503 `overloaded` with `Retry-After` at once: nothing
//!    queues. Whether a request has a session is decided before any handler runs, without the
//!    database: see [`has_credential`].
//! 2. [`cut_off`], per route (src/routes.rs `table_router`): an ordinary route must have its
//!    answer's head ready within [`REQUEST_TIMEOUT`]; the routes of [`LONG_ROUTES`] have no
//!    such limit. A read that takes longer is dropped and answered 503 `timed_out`. A change
//!    (any method but GET and HEAD) is not dropped: it runs in a task of its own to its end, and
//!    only the wait for it ends (503 `timed_out`, saying the change may still be saved).

use std::sync::{Arc, Mutex, Weak};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::{Body, Bytes, HttpBody};
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, Method};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tracing::Instrument;

use crate::error::{AppError, AppResult};
use crate::service::live::Live;

// ----- the numbers ---------------------------------------------------------------------------

/// How long an ordinary route may take until its answer's head (status and headers) is ready.
/// Covers reading the request body, the gate (session check) and the handler. The body of
/// the answer is not bounded by it. The routes of [`LONG_ROUTES`] have no such limit.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Requests served at once, of every kind but `/health` and `/ready`. One more is answered
/// 503 `overloaded` with `Retry-After`; it does not wait for a free slot.
pub const MAX_IN_FLIGHT: usize = 256;

/// Of [`MAX_IN_FLIGHT`], how many may come from requests without a session (no valid signed
/// session cookie, and on `/mcp` no accepted token). A flood of anonymous requests fills this
/// part and leaves the rest to logged-in users, the administrator and assistants.
pub const MAX_IN_FLIGHT_ANONYMOUS: usize = 64;

/// `Retry-After` of an answer refused for load (503 `overloaded`), and of a history read that
/// found no free slot.
pub const OVERLOAD_RETRY_AFTER_SECS: u64 = 2;

/// How long an answer whose body is streamed (a picture read from a file, an export, a
/// server-sent event stream of `/mcp`) keeps its request's slots after its head was sent. A
/// body that ends sooner gives them back when it ends. Long enough to count a download that
/// is under way; short enough that a client that reads slowly, or a stream that never ends,
/// does not keep the slots for ever. Answers whose body is already in memory give their slots
/// back with the head.
pub const STREAM_SLOT_HOLD: Duration = Duration::from_secs(30);

/// Time a client has to send a whole request head (HTTP/1.1) before its connection is
/// closed; also how long an idle keep-alive connection stays open. [`crate::listen`].
pub const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(10);

/// Open connections at once. Further connections wait in the system's listen queue until one
/// closes. [`crate::listen`].
pub const MAX_CONNECTIONS: usize = 1024;

/// Body limit of `POST /api/webhooks/forgejo`. A push event of Forgejo or Gitea with many
/// commits stays well under it.
pub const WEBHOOK_BODY_LIMIT: usize = 1024 * 1024;

/// History reads (a recipe's versions, one version, a diff: each forks git and may read the
/// file's whole history) that run at once.
pub const HISTORY_READS_AT_ONCE: usize = 2;

/// How long a history read waits for one of the [`HISTORY_READS_AT_ONCE`] slots before it is
/// answered 503 `overloaded` with `Retry-After`.
pub const HISTORY_WAIT: Duration = Duration::from_secs(3);

/// Room for the JSON-RPC envelope around a tool's arguments in a `/mcp` body: the largest
/// body is the largest tool input (see [`mcp_body_limit`]) plus this.
pub const MCP_ENVELOPE_BYTES: usize = 64 * 1024;

// ----- the routes without a request timeout --------------------------------------------------

/// The routes that are long by design and have no [`REQUEST_TIMEOUT`]: the AI (a model may
/// take minutes), pictures being made or uploaded, imports, exports and backups (their own
/// limits are in src/routes/backup.rs and src/export_lane.rs), the sync with the recipe store,
/// tests of settings that contact other services, yt-dlp updates, the shopping lists'
/// destination (another server), collection-wide changes (they rewrite every recipe in one
/// commit), and the long polls (`?wait=`). `/mcp` is not in the table and has no timeout
/// either (a tool call can be any of the above). Every other route of the table is ordinary.
///
/// tests/overload.rs checks that every entry is a route of the table, and that a route whose
/// documentation speaks of the AI, an import, an export, a sync, a stream or a wait is either
/// listed here or named in its list of ordinary routes, so a new long route is not forgotten.
pub const LONG_ROUTES: &[(&str, &str)] = &[
    // the AI
    ("POST", "/api/recipes/{id}/ask"),
    ("POST", "/api/ask"),
    ("POST", "/api/recipes/{id}/scale"),
    ("POST", "/api/recipes/draft"),
    // pictures
    ("POST", "/api/images"),
    ("POST", "/api/images/generate"),
    ("GET", "/api/images/generate/{job}"),
    // meal plan suggestions (the start takes the model's slot; the poll waits)
    ("POST", "/api/meal-plan/suggest"),
    ("GET", "/api/meal-plan/suggest/{job}"),
    // imports
    ("POST", "/api/import"),
    ("POST", "/api/import/upload"),
    ("POST", "/api/import/dir"),
    ("POST", "/api/import/samples"),
    ("POST", "/api/backup/import"),
    ("POST", "/api/backup/import/source"),
    ("POST", "/api/backup/import/urls"),
    ("POST", "/api/backup/import/{id}"),
    // exports and backups
    ("GET", "/api/export"),
    ("GET", "/api/backup/export"),
    ("POST", "/api/backup/export"),
    ("GET", "/api/backup/export/full"),
    ("POST", "/api/taxonomy/export"),
    // the recipe store
    ("POST", "/api/sync"),
    // collection-wide changes
    ("POST", "/api/admin/assign-ids"),
    ("POST", "/api/remove"),
    ("POST", "/api/ingredients/rename"),
    ("POST", "/api/ingredients/merge"),
    ("POST", "/api/tags"),
    ("PUT", "/api/tags/{name}"),
    ("DELETE", "/api/tags/{name}"),
    ("POST", "/api/tags/merge"),
    ("POST", "/api/categories"),
    ("PUT", "/api/categories/{name}"),
    ("DELETE", "/api/categories/{name}"),
    ("POST", "/api/categories/merge"),
    // settings that reconnect or contact other services
    ("PUT", "/api/settings"),
    ("POST", "/api/settings/test/database"),
    ("POST", "/api/settings/test/store"),
    ("POST", "/api/settings/test/ai"),
    ("POST", "/api/settings/test/ldap"),
    ("POST", "/api/settings/test/oidc"),
    ("POST", "/api/settings/yt-dlp/check"),
    ("POST", "/api/settings/yt-dlp/update"),
    ("POST", "/api/settings/yt-dlp/restore"),
    // the shopping lists' destination (another server) and the long poll of a list's sync
    ("POST", "/api/shopping/destination/test"),
    ("GET", "/api/shopping/destination/lists"),
    ("POST", "/api/shopping/lists/{list}/sync"),
];

/// The request timeout of a route of the table: `None` for the routes of [`LONG_ROUTES`].
pub fn request_timeout(method: &str, path: &str) -> Option<Duration> {
    if LONG_ROUTES.iter().any(|(m, p)| *m == method && *p == path) { None } else { Some(REQUEST_TIMEOUT) }
}

// ----- the slots of a request ----------------------------------------------------------------

/// The two pools [`admit`] takes slots from. Built once per app; tests build small ones.
pub struct Limits {
    /// All requests but `/health` and `/ready`.
    pub total: Arc<Semaphore>,
    /// Requests without a session.
    pub anonymous: Arc<Semaphore>,
    /// How long a streamed answer keeps its slots ([`STREAM_SLOT_HOLD`]).
    pub stream_hold: Duration,
}

impl Limits {
    pub fn new(total: usize, anonymous: usize, stream_hold: Duration) -> Self {
        Self { total: Arc::new(Semaphore::new(total)), anonymous: Arc::new(Semaphore::new(anonymous)), stream_hold }
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self::new(MAX_IN_FLIGHT, MAX_IN_FLIGHT_ANONYMOUS, STREAM_SLOT_HOLD)
    }
}

/// The slots one request holds. Shared: the request carries a copy (a change that outlives
/// its timeout keeps it in its task), a streamed answer's body another; the slots are given
/// back when the last copy goes, or earlier by [`Slot::release`].
#[derive(Clone)]
pub struct Slot(Arc<Held>);

struct Held {
    total: Mutex<Option<OwnedSemaphorePermit>>,
    anonymous: Mutex<Option<OwnedSemaphorePermit>>,
}

impl Slot {
    fn new(total: OwnedSemaphorePermit, anonymous: Option<OwnedSemaphorePermit>) -> Self {
        Slot(Arc::new(Held { total: Mutex::new(Some(total)), anonymous: Mutex::new(anonymous) }))
    }

    /// The request turned out to have a session (a sign-in token accepted at `/mcp`): it no
    /// longer counts as anonymous.
    pub fn leave_anonymous(&self) {
        take(&self.0.anonymous);
    }

    /// Give both slots back now.
    pub fn release(&self) {
        Held::release(&self.0);
    }
}

impl Held {
    fn release(&self) {
        take(&self.anonymous);
        take(&self.total);
    }
}

fn take(m: &Mutex<Option<OwnedSemaphorePermit>>) {
    drop(m.lock().unwrap_or_else(|e| e.into_inner()).take());
}

/// What [`admit`] needs: the pools and the live settings (for the session key and the token).
#[derive(Clone)]
pub struct Admission {
    pub limits: Arc<Limits>,
    pub live: Live,
}

/// Paths outside both limits: the container's and the proxy's health checks must keep
/// working while the server is full.
fn exempt(path: &str) -> bool {
    matches!(path, "/health" | "/ready")
}

/// Does this request come with a session, as far as can be told without the database? A
/// session cookie whose signature is valid and that has not expired, or on `/mcp` the shared
/// token. The session's epochs and the user's authorization are checked later by the gate
/// (with the database): a cookie that passes here but was revoked counts as a session for the
/// limit and is still refused by the gate. Only someone who once logged in on this server can
/// have such a cookie. A sign-in token (OIDC) at `/mcp` cannot be checked cheaply (signature,
/// perhaps the provider's keys): it counts as anonymous until `mcp_auth` accepts it, which
/// then gives the anonymous slot back ([`Slot::leave_anonymous`]). A bearer token anywhere
/// else is not a credential (the web API does not look at it).
pub fn has_credential(live: &Live, path: &str, headers: &HeaderMap) -> bool {
    let cfg = live.cfg();
    if let Some(secret) = cfg.session_secret.as_deref()
        && let Some(raw) = headers.get(header::COOKIE).and_then(|v| v.to_str().ok()).and_then(|c| crate::auth::cookie_value(c, crate::auth::SESSION_COOKIE))
        && crate::auth::decode(secret, &raw).is_ok()
    {
        return true;
    }
    if path == "/mcp"
        && cfg.mcp_oidc.shared_token_on()
        && let Some(token) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer "))).map(str::trim).filter(|t| !t.is_empty())
    {
        return live.current().mcp_tokens.matches(token);
    }
    false
}

/// 503 `overloaded` with `Retry-After`.
fn overloaded(message: &str) -> Response {
    AppError::Overloaded { code: "overloaded", message: message.into(), retry_after: Some(OVERLOAD_RETRY_AFTER_SECS) }.into_response()
}

/// The admission of a request ([`Limits`]); see the module documentation.
pub async fn admit(State(a): State<Admission>, mut req: Request, next: Next) -> Response {
    if exempt(req.uri().path()) {
        return next.run(req).await;
    }
    let Ok(total) = a.limits.total.clone().try_acquire_owned() else {
        tracing::warn!(path = %crate::service::meal_plan::feed::log_path(req.uri().path()), "request refused: the server is serving as many requests as it may (overload)");
        return overloaded("the server is busy; try again in a moment");
    };
    let anonymous = if has_credential(&a.live, req.uri().path(), req.headers()) {
        None
    } else {
        match a.limits.anonymous.clone().try_acquire_owned() {
            Ok(p) => Some(p),
            Err(_) => {
                tracing::warn!(path = %crate::service::meal_plan::feed::log_path(req.uri().path()), "request refused: as many requests without a login are served as may be (overload)");
                return overloaded("the server is busy with requests from visitors who are not logged in; try again in a moment (logged-in users are still served)");
            }
        }
    };
    let slot = Slot::new(total, anonymous);
    req.extensions_mut().insert(slot.clone());
    let resp = next.run(req).await;
    let (parts, body) = resp.into_parts();
    // a body already in memory: the slots go back with the head
    if body.size_hint().exact().is_some() {
        return Response::from_parts(parts, body);
    }
    // a streamed body keeps them until it ends, or for `stream_hold` at most
    let weak: Weak<Held> = Arc::downgrade(&slot.0);
    let hold = a.limits.stream_hold;
    tokio::spawn(async move {
        tokio::time::sleep(hold).await;
        if let Some(h) = weak.upgrade() {
            h.release();
        }
    });
    Response::from_parts(parts, Body::new(SlotBody { inner: body, slot: Some(slot), ended: false }))
}

/// A streamed answer's body with its request's slots, given back when it ends or is dropped.
struct SlotBody {
    inner: Body,
    slot: Option<Slot>,
    ended: bool,
}

impl HttpBody for SlotBody {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(mut self: std::pin::Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Result<hyper::body::Frame<Bytes>, Self::Error>>> {
        // the inner body is never polled again once it has ended (some streams panic then)
        if self.ended {
            return Poll::Ready(None);
        }
        let r = std::pin::Pin::new(&mut self.inner).poll_frame(cx);
        if matches!(r, Poll::Ready(None) | Poll::Ready(Some(Err(_)))) {
            self.ended = true;
            if let Some(s) = self.slot.take() {
                s.release();
            }
        }
        r
    }

    fn is_end_stream(&self) -> bool {
        self.ended || self.inner.is_end_stream()
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        self.inner.size_hint()
    }
}

impl Drop for SlotBody {
    fn drop(&mut self) {
        if let Some(s) = self.slot.take() {
            s.release();
        }
    }
}

// ----- the request timeout -------------------------------------------------------------------

/// The request timeout of one route ([`request_timeout`]); see the module documentation.
///
/// A read (GET, HEAD) is dropped when its time is up: git and yt-dlp children of a dropped
/// request are killed (`kill_on_drop`), and work on the blocking pool runs to its end under its
/// lane's permit (src/blocking.rs). A change is never dropped half-way: it runs in a task of its
/// own, which keeps the request's slots ([`Slot`]) until it ends, and only the answer is given
/// up.
pub async fn cut_off(State(limit): State<Duration>, req: Request, next: Next) -> Response {
    let read = matches!(*req.method(), Method::GET | Method::HEAD);
    let path = req.uri().path().to_string();
    if read {
        return match tokio::time::timeout(limit, next.run(req)).await {
            Ok(r) => r,
            Err(_) => {
                tracing::warn!(path = %crate::service::meal_plan::feed::log_path(&path), seconds = limit.as_secs_f32(), "request cut off: no answer within the request timeout");
                AppError::Overloaded {
                    code: "timed_out",
                    message: "the server took too long to answer this request; try again in a moment".into(),
                    retry_after: Some(OVERLOAD_RETRY_AFTER_SECS),
                }
                .into_response()
            }
        };
    }
    // the task keeps a copy of the request's slots (the request carries one)
    let slot = req.extensions().get::<Slot>().cloned();
    let task = tokio::spawn(
        async move {
            let _slot = slot;
            next.run(req).await
        }
        .instrument(tracing::Span::current()),
    );
    let mut task = task;
    match tokio::time::timeout(limit, &mut task).await {
        Ok(Ok(r)) => r,
        Ok(Err(e)) if e.is_panic() => std::panic::resume_unwind(e.into_panic()),
        Ok(Err(e)) => AppError::Internal(format!("the request's task ended: {e}")).into_response(),
        Err(_) => {
            tracing::warn!(path = %crate::service::meal_plan::feed::log_path(&path), seconds = limit.as_secs_f32(), "no answer within the request timeout; the change goes on in the background");
            AppError::Overloaded {
                code: "timed_out",
                message: "the server took too long to answer; the change goes on in the background and may still be saved. Reload to see whether it was, before you send it again".into(),
                retry_after: None,
            }
            .into_response()
        }
    }
}

// ----- slots that wait a little --------------------------------------------------------------

/// A few slots for one kind of request that is costly to run many times at once; a request
/// waits for one for a short time and is then answered 503 `overloaded` with `Retry-After`.
pub struct WaitLane {
    slots: Semaphore,
    wait_ms: std::sync::atomic::AtomicU64,
    what: &'static str,
}

impl WaitLane {
    pub const fn new(slots: usize, wait: Duration, what: &'static str) -> Self {
        WaitLane { slots: Semaphore::const_new(slots), wait_ms: std::sync::atomic::AtomicU64::new(wait.as_millis() as u64), what }
    }

    /// A slot, or 503 `overloaded` when none came free within the lane's wait.
    pub async fn enter(&self) -> AppResult<tokio::sync::SemaphorePermit<'_>> {
        let wait = Duration::from_millis(self.wait_ms.load(std::sync::atomic::Ordering::Relaxed));
        match tokio::time::timeout(wait, self.slots.acquire()).await {
            Ok(Ok(p)) => Ok(p),
            Ok(Err(_)) => Err(AppError::Internal(format!("the {} slots are closed", self.what))),
            Err(_) => {
                tracing::warn!(what = self.what, "refused: every slot is taken (overload)");
                Err(AppError::Overloaded {
                    code: "overloaded",
                    message: format!("the server is busy with other {}; try again in a moment", self.what),
                    retry_after: Some(OVERLOAD_RETRY_AFTER_SECS),
                })
            }
        }
    }

    /// Take every slot (tests: a full lane).
    pub async fn hold_all(&self) -> tokio::sync::SemaphorePermit<'_> {
        let n = self.slots.available_permits() as u32;
        self.slots.acquire_many(n).await.expect("never closed")
    }

    /// Change the wait (tests use a short one).
    pub fn set_wait(&self, wait: Duration) {
        self.wait_ms.store(wait.as_millis() as u64, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The history reads: `GET /api/recipes/{id}/history`, `.../history/{commit}` (with or without
/// `?diff=true`) and the MCP tools `recipes_history` and `recipes_history_get`, which share
/// the service functions.
pub static HISTORY_READS: WaitLane = WaitLane::new(HISTORY_READS_AT_ONCE, HISTORY_WAIT, "history reads");

// ----- the body limit of /mcp ----------------------------------------------------------------

/// The largest `/mcp` body these settings allow: the largest tool input plus the JSON-RPC
/// envelope ([`MCP_ENVELOPE_BYTES`]). The largest inputs are a draft with pictures
/// (`recipes_draft`, `DRAFT_MAX_IMAGES` pictures of `DRAFT_MAX_IMAGE_BYTES` in base64, the same
/// limit as `POST /api/recipes/draft`: about 32 MiB by default), a picture with its thumbnail
/// (`images_upload`, as `POST /api/images`) and `.cook` files (`recipes_import`, the body limit
/// of `POST /api/import`).
pub fn mcp_body_limit(cfg: &crate::config::Config) -> usize {
    cfg.drafts.body_limit().max(cfg.images.upload_body_limit()).max(crate::routes::GLOBAL_BODY_LIMIT) + MCP_ENVELOPE_BYTES
}

/// The body limit of `/mcp` ([`mcp_body_limit`] of the request's settings). rmcp reads the body
/// itself, past axum's `DefaultBodyLimit`, so the body is read here, with that cap (a declared
/// `Content-Length` over it is refused before anything is read), and handed on in memory, as
/// rmcp would hold it anyway. Over the limit: 413 `payload_too_large`.
pub async fn mcp_body_cap(State(live): State<Live>, req: Request, next: Next) -> Response {
    if req.method() != Method::POST {
        return next.run(req).await;
    }
    let limit = mcp_body_limit(&live.cfg());
    let too_large = || AppError::PayloadTooLarge(format!("request body larger than {limit} bytes (the largest tool input plus the JSON-RPC envelope)")).into_response();
    let declared = req.headers().get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<u64>().ok());
    if declared.is_some_and(|n| n > limit as u64) {
        return too_large();
    }
    let (parts, body) = req.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, limit).await else { return too_large() };
    next.run(Request::from_parts(parts, Body::from(bytes))).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_full_wait_lane_refuses_after_its_wait() {
        static LANE: WaitLane = WaitLane::new(2, Duration::from_millis(50), "test reads");
        let held = LANE.hold_all().await;
        let started = std::time::Instant::now();
        let e = LANE.enter().await.unwrap_err();
        assert!(started.elapsed() >= Duration::from_millis(50));
        let r = e.into_response();
        assert_eq!(r.status(), axum::http::StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(r.headers().get(header::RETRY_AFTER).unwrap(), "2");
        drop(held);
        let _a = LANE.enter().await.unwrap();
        let _b = LANE.enter().await.unwrap();
    }

    #[test]
    fn released_slots_go_back() {
        let l = Limits::new(2, 1, Duration::from_secs(1));
        let s = Slot::new(l.total.clone().try_acquire_owned().unwrap(), Some(l.anonymous.clone().try_acquire_owned().unwrap()));
        let copy = s.clone();
        assert_eq!((l.total.available_permits(), l.anonymous.available_permits()), (1, 0));
        s.leave_anonymous();
        assert_eq!((l.total.available_permits(), l.anonymous.available_permits()), (1, 1));
        drop(s);
        assert_eq!(l.total.available_permits(), 1, "a copy still holds it");
        copy.release();
        assert_eq!(l.total.available_permits(), 2);
    }
}
