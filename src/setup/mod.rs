//! First-run setup: the mode a new server starts in, and the API of the setup screen
//! (docs/SETUP_API.md).
//!
//! # When a server needs setup
//!
//! [`needs_setup`] decides it from the settings alone, before anything is opened. `simmer
//! serve` starts in setup mode unless one of these holds:
//!
//! 1. the variable `SIMMER_SETUP=skip` is set (unattended installs);
//! 2. the config file exists (a valid one; an invalid one stops the start as always);
//! 3. the database **and** the recipe store are both named by environment variables, and
//!    the server has an administrator, or a way to one that needs no setup screen.
//!
//! The database and the recipe store are the two things only setup can choose, so a server
//! that gets both from its environment has one thing left to ask: the password of its
//! administrator. For such a server the answer is, in this order:
//!
//! * local accounts are switched off by a variable: no setup (there is no account to make);
//! * a password file is named (`SIMMER_ADMIN_PASSWORD_FILE`): no setup; the start makes
//!   the account ([`crate::server::open`]);
//! * the directory names administrators (the advanced LDAP method with `auth.admin_users`
//!   or `auth.ldap.admin_group`): no setup;
//! * otherwise [`SetupNeed::IfNoAdministrator`]: the caller ([`crate::server::mode_of`])
//!   opens the database and looks for a local administrator account. One exists: a normal
//!   start, as before. None: setup mode, where the screen asks for the password only
//!   (everything else it would ask is fixed). The database is closed again before setup
//!   mode starts.
//!
//! Everything else about such a server (access, AI, MCP, LDAP) can be changed later on the
//! settings page. `simmer set-admin-password` still makes or resets the administrator at
//! any time.
//!
//! # Setup mode
//!
//! Only the page, its assets, `/health`, `/ready` and `/api/setup/*` are served. The
//! database and the repository are not opened. Every other route answers 503
//! `setup_required`.
//!
//! Every setup call but `GET /api/setup/state` without a code needs the **setup code** in
//! the header `X-Setup-Code`. The code is made from the system's random source at each
//! start, printed in the log, kept in memory only, compared in constant time, and wrong
//! codes are limited per client address (the right code is always let in). It is thrown away when setup is
//! finished, and a restart before that makes a new one.
//!
//! # Finishing
//!
//! [`SetupState::finish`]: the request is checked as a whole exactly as `check-config`
//! would check the resulting file; secrets are written to `<data directory>/secrets/`, the
//! config file is written atomically, and the server then starts for real (database,
//! migrations, the administrator, the repository) and takes over the listening socket's
//! requests without a restart. When any step fails, the config file, the secrets and
//! whatever this attempt created in the data directory are removed again, the answer says
//! why, and the server stays in setup mode.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use axum::extract::rejection::JsonRejection;
use axum::extract::{ConnectInfo, DefaultBodyLimit, Extension, FromRequest, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::config::load::{Options, Resolved};
use crate::config::Config;
use crate::error::AppError;
use crate::fixed_window::{Bucket, FixedWindow, WhenFull};
use crate::service::live::{Boot, DirectoryFactory, Live};

pub mod change;
pub mod probe;
pub mod settings;

use change::{ChangeBody, Phase};

/// What a server in setup mode prints at its start: a block that stands out in a log, with
/// the code on a line of its own. It is written straight to stderr, not through the logger,
/// so no log level hides it and no prefix sits in front of the code. Exactly one line holds
/// `setup code: <code>`: the documents and the tests find the code with that.
fn announcement(addr: &str, code: &str) -> String {
    let bar = "=".repeat(72);
    format!(
        "\n{bar}\n\
         \n\
         \x20   SIMMER IS NOT SET UP YET\n\
         \n\
         \x20   1. Open http://{addr}/ in a browser\n\
         \x20      (or the address your proxy gives it)\n\
         \x20   2. Type in this code when the page asks for it:\n\
         \n\
         \x20          setup code: {code}\n\
         \n\
         \x20   The code works until setup is finished or the server restarts.\n\
         \x20   To skip the setup screen, set SIMMER_SETUP=skip.\n\
         \n\
         {bar}\n\n"
    )
}

/// The header that carries the setup code.
pub const CODE_HEADER: &str = "x-setup-code";
/// The variable that says a server needs no setup (`skip`).
pub const SETUP_VAR: &str = "SIMMER_SETUP";

// ----- errors -----------------------------------------------------------------------------------

/// An error of the setup and settings API, rendered like every other error of the server:
/// `{"error": {"code", "message", ...}}`.
#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
    pub extra: Map<String, Value>,
    pub retry_after: Option<u64>,
}

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self { status, code, message: message.into(), extra: Map::new(), retry_after: None }
    }

    pub fn with(mut self, key: &str, value: Value) -> Self {
        self.extra.insert(key.to_string(), value);
        self
    }

    pub fn to_json(&self) -> Value {
        let mut e = Map::new();
        e.insert("code".into(), json!(self.code));
        e.insert("message".into(), json!(self.message));
        e.extend(self.extra.clone());
        json!({ "error": Value::Object(e) })
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut r = (self.status, Json(self.to_json())).into_response();
        if let Some(secs) = self.retry_after {
            r.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from(secs));
        }
        r
    }
}

impl From<AppError> for ApiError {
    fn from(e: AppError) -> Self {
        let (message, _) = e.public_message();
        ApiError::new(e.status(), e.code(), message)
    }
}

/// 410 for the setup API once setup is finished. The setup router answers with it to a
/// request that was on its way while setup finished, and the running server answers with it
/// on the paths of the setup API ([`crate::routes`]).
pub fn setup_finished() -> ApiError {
    ApiError::new(StatusCode::GONE, "setup_finished", "setup is finished: the setup code no longer works. Log in as an administrator and use the settings page")
}

/// A JSON request body of the setup and settings API. As [`axum::Json`], but a body that is
/// not of the documented shape is refused in the shape every other error has (400
/// `bad_request`), with the field that is wrong, where the framework would answer in plain
/// text.
pub struct Body<T>(pub T);

impl<S: Send + Sync, T: serde::de::DeserializeOwned> FromRequest<S> for Body<T> {
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, ApiError> {
        match Json::<T>::from_request(req, state).await {
            Ok(Json(v)) => Ok(Body(v)),
            Err(r) => Err(bad_body(&r)),
        }
    }
}

/// The refusal of a body [`Body`] could not read.
fn bad_body(r: &JsonRejection) -> ApiError {
    let bad = |message: String| ApiError::new(StatusCode::BAD_REQUEST, "bad_request", message);
    match r {
        JsonRejection::JsonDataError(_) => {
            let (field, why) = shape_error(&r.body_text());
            let known = |s: &str| s.replace('`', "\"");
            let message = match (&field, why.strip_prefix("unknown field ")) {
                (Some(f), Some(rest)) => {
                    let fields = rest.split_once(", ").map(|(_, expected)| expected.trim_start_matches("expected one of ").trim_start_matches("expected ")).unwrap_or("");
                    let fields = if fields.is_empty() || fields.starts_with("there are no fields") { String::new() } else { format!(" (the fields are {})", known(fields)) };
                    format!("the request body has a field that is not known: \"{f}\"{fields}")
                }
                (Some(f), None) => format!("the field \"{f}\" of the request body is not right: {}", known(&why)),
                // the name of a type of ours tells the caller nothing
                (None, _) if why.contains("expected struct ") => "the request body must be a JSON object with the documented fields".to_string(),
                (None, _) => format!("the request body is not right: {}", known(&why)),
            };
            match field {
                Some(f) => bad(message).with("field", json!(f)),
                None => bad(message),
            }
        }
        JsonRejection::JsonSyntaxError(_) => bad("the request body is not valid JSON".into()),
        JsonRejection::MissingJsonContentType(_) => {
            ApiError::new(StatusCode::UNSUPPORTED_MEDIA_TYPE, "bad_request", "send the request body as JSON, with the header Content-Type: application/json")
        }
        other => ApiError::new(other.status(), "bad_request", other.body_text()),
    }
}

/// The field and the reason in the framework's sentence about a body of the wrong shape
/// (`... into the target type: set: invalid type: string "x", expected a map at line 1 column 9`).
fn shape_error(text: &str) -> (Option<String>, String) {
    let why = text.split_once("into the target type: ").map(|(_, w)| w).unwrap_or(text);
    // where in the text it was is of no use to the caller
    let why = match why.rfind(" at line ") {
        Some(i) if why[i..].contains(" column ") => &why[..i],
        _ => why,
    };
    let path = |p: &str| !p.is_empty() && p != "." && p != "?" && p.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-' | '[' | ']'));
    match why.split_once(": ") {
        Some((p, rest)) if path(p) => (Some(p.to_string()), rest.to_string()),
        _ => (None, why.to_string()),
    }
}

/// The 503 every route but the setup API answers in setup mode.
pub fn setup_required() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "setup_required",
        "this server is not set up yet. Open its address in a browser and enter the setup code from the server's log",
    )
    .with("setup_required", json!(true))
}

// ----- does this server need setup? -------------------------------------------------------------

/// The answer of [`needs_setup`], with the reason for the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetupNeed {
    Needed,
    NotNeeded(&'static str),
    /// The database and the recipe store are set by variables: setup is needed only while
    /// the database holds no administrator account. [`crate::server::mode_of`] finds out.
    IfNoAdministrator,
}

/// Why [`crate::server::mode_of`] starts a server normally after it looked into the database.
pub const BY_VARIABLES_WITH_ADMIN: &str = "the database and the recipe store are both set by environment variables, and there is an administrator";

/// Are the database and the recipe store both given by variables (or flags)?
pub fn fixed_from_outside(resolved: &Resolved) -> bool {
    let by_variable = |name: &str| resolved.entry(name).is_some_and(|e| change::fixed_by(&e.source).is_some());
    by_variable("DATABASE_URL") && by_variable("REPO_URL")
}

/// Does a server with these settings start in setup mode? The rule is in the module docs.
/// Nothing is opened to decide it.
pub fn needs_setup(resolved: &Resolved, cfg: &Config, env: &HashMap<String, String>) -> SetupNeed {
    if env.get(SETUP_VAR).is_some_and(|v| v.trim().eq_ignore_ascii_case("skip")) {
        return SetupNeed::NotNeeded("SIMMER_SETUP=skip");
    }
    if resolved.config_found {
        return SetupNeed::NotNeeded("the config file exists");
    }
    if !fixed_from_outside(resolved) {
        return SetupNeed::Needed;
    }
    // all that is left to ask is the administrator's password
    if !cfg.auth_local_enabled {
        return SetupNeed::NotNeeded("the database and the recipe store are both set by environment variables, and local accounts are off");
    }
    if cfg.admin_password.is_some() {
        return SetupNeed::NotNeeded("the database and the recipe store are both set by environment variables, and the administrator's password is in a file");
    }
    if cfg.ldap_method() == crate::ldap::LdapMethod::Search && (!cfg.security.admin_users.is_empty() || cfg.security.ldap_admin_group.is_some()) {
        return SetupNeed::NotNeeded("the database and the recipe store are both set by environment variables, and the directory names the administrators");
    }
    SetupNeed::IfNoAdministrator
}

// ----- the setup code ---------------------------------------------------------------------------

/// Letters and digits of a setup code: no 0/O, 1/I/L, so it can be read off a log and typed.
const CODE_ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
/// Characters in a code (about 79 bits).
const CODE_LEN: usize = 16;

/// A new random code, in groups of four: `K7QM-2XWD-9RTA-HB4N`.
fn new_code() -> std::io::Result<String> {
    let mut out = String::new();
    let limit = (256 / CODE_ALPHABET.len()) * CODE_ALPHABET.len();
    while out.chars().filter(|c| *c != '-').count() < CODE_LEN {
        let mut b = [0u8; 32];
        getrandom::fill(&mut b).map_err(|e| std::io::Error::other(format!("the system's random source failed: {e}")))?;
        for x in b {
            // leave out the bytes that would make some characters more likely than others
            if (x as usize) < limit && out.chars().filter(|c| *c != '-').count() < CODE_LEN {
                let n = out.chars().filter(|c| *c != '-').count();
                if n > 0 && n % 4 == 0 {
                    out.push('-');
                }
                out.push(CODE_ALPHABET[x as usize % CODE_ALPHABET.len()] as char);
            }
        }
    }
    Ok(out)
}

/// A code as it is compared: capitals, without dashes and spaces.
fn normal_code(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace() && *c != '-').map(|c| c.to_ascii_uppercase()).collect()
}

/// Wrong codes one client address may send per window.
pub const CODE_TRIES_PER_ADDRESS: u32 = 10;
/// Length of the window in seconds.
pub const CODE_WINDOW_SECS: u64 = 60;
const CODE_MAX_ADDRESSES: usize = 4096;
const CODE_BUCKET: Bucket = Bucket { limit: CODE_TRIES_PER_ADDRESS, window: CODE_WINDOW_SECS };

/// Wrong setup codes per address key ([`crate::auth::login_addr_key`]). Addresses that find
/// no room in a full table share one count ([`WhenFull::Shared`]). Only answers are slowed
/// down: the right code is always let in, so a stranger sending wrong codes cannot lock the
/// owner out, and guessing 16 random characters is hopeless anyway.
struct Attempts(FixedWindow);

impl Default for Attempts {
    fn default() -> Self {
        Self(FixedWindow::new(CODE_MAX_ADDRESSES, WhenFull::Shared))
    }
}

impl Attempts {
    /// Count a wrong code from `addr`: `Err(seconds)` when the address is over its limit.
    fn wrong(&mut self, now: u64, addr: &str) -> Result<(), u64> {
        self.0.hit(now, &crate::auth::login_addr_key(addr), CODE_BUCKET)
    }
}

// ----- the state of setup mode ------------------------------------------------------------------

/// What the server does once setup is finished: it is handed the opened service and serves
/// it from then on. `crate::server` gives the real one; tests give their own.
pub type Takeover = Arc<dyn Fn(Live) + Send + Sync>;

/// Setup mode: the code, the count of wrong codes, and how the settings of this process load.
pub struct SetupState {
    pub opts: Options,
    pub env: HashMap<String, String>,
    /// `None` once setup is finished.
    code: Mutex<Option<String>>,
    attempts: Mutex<Attempts>,
    /// One finish at a time.
    finishing: tokio::sync::Mutex<()>,
    takeover: Takeover,
    directory: Mutex<Option<DirectoryFactory>>,
    clock: Box<dyn Fn() -> u64 + Send + Sync>,
}

impl SetupState {
    /// Setup mode for a process whose settings load from `opts` and `env`. `takeover` is
    /// called once, when setup is finished and the server is open.
    pub fn new(opts: Options, env: HashMap<String, String>, takeover: Takeover) -> std::io::Result<Arc<Self>> {
        Ok(Arc::new(Self {
            opts,
            env,
            code: Mutex::new(Some(new_code()?)),
            attempts: Mutex::new(Attempts::default()),
            finishing: tokio::sync::Mutex::new(()),
            takeover,
            directory: Mutex::new(None),
            clock: Box::new(crate::auth::now),
        }))
    }

    /// The code, to print it in the log. `None` once setup is finished.
    pub fn code(&self) -> Option<String> {
        self.code.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn finished(&self) -> bool {
        self.code().is_none()
    }

    /// Use this directory for LDAP tests and for the server that setup starts (tests).
    pub fn set_directory_factory(&self, f: DirectoryFactory) {
        *self.directory.lock().unwrap_or_else(|e| e.into_inner()) = Some(f);
    }

    fn directory_factory(&self) -> Option<DirectoryFactory> {
        self.directory.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Print how to get to the setup screen, with the code. Called at each start in setup mode.
    pub fn announce(&self, addr: &str) {
        let Some(code) = self.code() else { return };
        eprint!("{}", announcement(addr, &code));
    }

    /// Is `presented` the setup code? The code is compared first: the right one is always let
    /// in. Wrong codes are counted per address; past the limit they are answered 429 instead
    /// of 401, so a guesser learns nothing new and the owner is never blocked.
    pub fn check_code(&self, presented: Option<&str>, addr: &str) -> Result<(), ApiError> {
        let Some(code) = self.code() else {
            return Err(setup_finished());
        };
        let Some(presented) = presented.map(normal_code).filter(|p| !p.is_empty()) else {
            return Err(ApiError::new(StatusCode::UNAUTHORIZED, "setup_code_required", "send the setup code from the server's log in the X-Setup-Code header"));
        };
        if crate::auth::ct_eq(normal_code(&code).as_bytes(), presented.as_bytes()) {
            return Ok(());
        }
        let now = (self.clock)();
        let counted = self.attempts.lock().unwrap_or_else(|e| e.into_inner()).wrong(now, addr);
        tracing::warn!(target: "simmer::setup", client = addr, "wrong setup code");
        if let Err(wait) = counted {
            let mut e = ApiError::new(StatusCode::TOO_MANY_REQUESTS, "too_many_attempts", format!("too many wrong setup codes; try again in {wait} seconds"));
            e.retry_after = Some(wait);
            return Err(e);
        }
        Err(ApiError::new(StatusCode::UNAUTHORIZED, "setup_code_invalid", "that is not the setup code; it is in the server's log, printed at start"))
    }

    /// The settings as they load now.
    fn resolved(&self) -> Result<Resolved, ApiError> {
        change::resolve_now(&self.opts, &self.env)
    }

    /// The settings a test call fills its gaps from: what the server would run with now.
    fn config(&self) -> Result<Config, ApiError> {
        let r = self.resolved()?;
        Config::from_resolved(&r).map(|(c, _)| c).map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "config_unreadable", format!("the settings given to the server are not valid: {e}")))
    }
}

// ----- what the request reveals about how the server is reached ---------------------------------

/// The last value of a forwarded header: the one the nearest proxy added.
fn last_token(v: Option<&HeaderValue>) -> Option<String> {
    v.and_then(|v| v.to_str().ok()).and_then(|v| v.split(',').next_back()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty() && s.len() <= 255)
}

/// A host name as a request may claim it: letters, digits, dots, dashes, colons, brackets.
fn plausible_host(h: &str) -> bool {
    !h.is_empty() && h.len() <= 255 && h.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']'))
}

/// How this request reached the server, and the settings that would fit. Nothing here is
/// trusted (no proxy is trusted yet): it is a suggestion for the first step of the screen.
pub fn reach_of(headers: &HeaderMap, peer: Option<IpAddr>) -> Value {
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).map(|h| h.trim().to_ascii_lowercase()).filter(|h| plausible_host(h));
    let mut proto = last_token(headers.get("x-forwarded-proto")).map(|p| p.to_ascii_lowercase());
    let mut fwd_host = last_token(headers.get("x-forwarded-host")).map(|h| h.to_ascii_lowercase());
    let fwd_for = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()).map(|s| s.chars().take(200).collect::<String>());
    // RFC 7239: Forwarded: for=...;proto=https;host=...
    if let Some(f) = headers.get("forwarded").and_then(|v| v.to_str().ok()).and_then(|v| v.split(',').next_back()) {
        for part in f.split(';') {
            if let Some((k, v)) = part.trim().split_once('=') {
                let v = v.trim().trim_matches('"').to_ascii_lowercase();
                match k.trim().to_ascii_lowercase().as_str() {
                    "proto" if proto.is_none() => proto = Some(v),
                    "host" if fwd_host.is_none() => fwd_host = Some(v),
                    _ => {}
                }
            }
        }
    }
    let proto = proto.filter(|p| p == "https" || p == "http");
    let fwd_host = fwd_host.filter(|h| plausible_host(h));
    let via_proxy = proto.is_some() || fwd_host.is_some() || fwd_for.is_some() || headers.contains_key("forwarded");
    let https = proto.as_deref() == Some("https");
    let public_host = fwd_host.clone().or_else(|| host.clone());
    let peer = peer.map(|p| p.to_canonical());
    let suggestion = match (&public_host, via_proxy && https) {
        (Some(h), true) => {
            let mut set = Map::new();
            set.insert("server.public_origin".into(), json!(format!("https://{h}")));
            set.insert("server.cookie_secure".into(), json!(true));
            if let Some(p) = peer {
                // only the proxy can vouch for "this login came over HTTPS"
                set.insert("server.trusted_proxies".into(), json!([p.to_string()]));
                set.insert("server.require_https_login".into(), json!(true));
            }
            json!({ "mode": "https_proxy", "public_origin": format!("https://{h}"), "set": set })
        }
        _ => json!({ "mode": "http", "public_origin": Value::Null, "set": {} }),
    };
    json!({
        "host": host,
        "peer": peer.map(|p| p.to_string()),
        "via_proxy": via_proxy,
        "forwarded": { "proto": proto, "host": fwd_host, "for": fwd_for },
        "https": https,
        // passwords typed into the screen travel unencrypted on this network
        "plain_http": !https,
        "suggestion": suggestion,
    })
}

// ----- the API ----------------------------------------------------------------------------------

type Shared = Arc<SetupState>;

fn peer_of(conn: &Option<Extension<ConnectInfo<SocketAddr>>>) -> Option<IpAddr> {
    conn.as_ref().map(|Extension(ConnectInfo(a))| a.ip().to_canonical())
}

fn addr_key(peer: Option<IpAddr>) -> String {
    peer.map(|p| p.to_string()).unwrap_or_else(|| "unknown".to_string())
}

/// The guard of the setup API: the code, and the limit on wrong ones. Forwarded headers are
/// not believed here (no proxy is trusted yet), so behind a proxy every visitor shares the
/// proxy's count of wrong codes. That count never blocks the right code.
async fn require_code(State(state): State<Shared>, req: Request, next: Next) -> Response {
    let peer = req.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip().to_canonical());
    let presented = req.headers().get(CODE_HEADER).and_then(|v| v.to_str().ok()).map(str::to_string);
    match state.check_code(presented.as_deref(), &addr_key(peer)) {
        Ok(()) => next.run(req).await,
        Err(e) => e.into_response(),
    }
}

/// The settings a new installation gets when the request says nothing about them and no
/// variable does: MCP off and AI off.
fn new_install_defaults(resolved: &Resolved, c: &mut change::Change) {
    let free = |name: &str| resolved.entry(name).is_some_and(|e| change::fixed_by(&e.source).is_none());
    if free("MCP_MODE") {
        c.set_default("MCP_MODE", "off");
    }
    // AI stays off until an endpoint is filled in
    let endpoint = c.set.contains_key("LLM_BASE_URL") || resolved.get("LLM_BASE_URL").is_some_and(|v| !v.trim().is_empty());
    if free("AI_ENABLED") && !endpoint {
        c.set_default("AI_ENABLED", "false");
    }
}

/// `GET /api/setup/state`: without the code, only that setup is needed; with it, everything
/// the screen shows. A wrong code is an error (and counted).
async fn state(State(state): State<Shared>, conn: Option<Extension<ConnectInfo<SocketAddr>>>, headers: HeaderMap) -> Result<Json<Value>, ApiError> {
    let peer = peer_of(&conn);
    let presented = headers.get(CODE_HEADER).and_then(|v| v.to_str().ok()).map(str::trim).filter(|v| !v.is_empty());
    let Some(presented) = presented else {
        return Ok(Json(json!({ "setup_required": true, "code_required": true, "code_header": "X-Setup-Code" })));
    };
    state.check_code(Some(presented), &addr_key(peer))?;
    let resolved = state.resolved()?;
    let mut defaults = change::Change::default();
    new_install_defaults(&resolved, &mut defaults);
    let default_set: Map<String, Value> = defaults
        .set
        .iter()
        .filter_map(|(name, text)| crate::config::settings::by_name(name).map(|s| (s.key.to_string(), change::to_json(s, text))))
        .collect();
    let data_dir = &resolved.data_dir;
    let cfg = Config::from_resolved(&resolved).ok().map(|(c, _)| c);
    let local_repo = cfg.as_ref().and_then(|c| crate::git::local_remote_path(&c.repo_url));
    let sqlite = cfg.as_ref().and_then(|c| c.database_url.strip_prefix("sqlite:").map(PathBuf::from));
    Ok(Json(json!({
        "setup_required": true,
        "code_required": true,
        "version": env!("CARGO_PKG_VERSION"),
        "data_dir": data_dir.display().to_string(),
        "config_file": resolved.config_path.display().to_string(),
        "request": reach_of(&headers, peer),
        "admin": { "name": crate::accounts::ADMIN, "min_password_length": 8, "needed": cfg.as_ref().is_none_or(|c| c.auth_local_enabled && c.admin_password.is_none()) },
        // what finishing writes for a new installation when the request does not name these keys
        "defaults": { "set": default_set },
        // data from an earlier installation that finishing would keep and use
        "existing": {
            "database": sqlite.as_ref().is_some_and(|f| f.exists()),
            "repository": local_repo.as_ref().is_some_and(|p| p.exists()),
        },
        // a setting among the defaults is shown with the value finishing would write
        "groups": change::describe_groups(&resolved, Phase::Setup, None, Some(&defaults)),
        // presets for hosted AI models, read from the data directory on every request
        "ai_providers": crate::providers::load(data_dir).to_json(),
    })))
}

async fn test_database(State(state): State<Shared>, Body(req): Body<probe::DatabaseTest>) -> Result<Json<Value>, ApiError> {
    let url = probe::database_url(&req, &state.config()?)?;
    Ok(Json(probe::test_database(&url).await.to_json()))
}

async fn test_store(State(state): State<Shared>, Body(req): Body<probe::StoreTest>) -> Result<Json<Value>, ApiError> {
    let store = probe::store_of(&req, &state.config()?)?;
    Ok(Json(probe::test_store(&store).await.to_json()))
}

async fn test_ai(State(state): State<Shared>, Body(req): Body<probe::AiTest>) -> Result<Json<Value>, ApiError> {
    let target = probe::ai_target(&req, &state.config()?)?;
    Ok(Json(probe::test_ai(&target).await.to_json()))
}

async fn test_ldap(State(state): State<Shared>, Body(req): Body<probe::LdapTest>) -> Result<Json<Value>, ApiError> {
    let cfg = probe::ldap_settings(&req, &state.config()?)?;
    let name = req.name.as_deref().map(str::trim).filter(|n| !n.is_empty()).ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "bad_request", "name is required: the user name to try"))?;
    let dir: Arc<dyn crate::ldap::Directory> = match state.directory_factory() {
        Some(f) => f(&cfg),
        None => Arc::new(crate::ldap::LdapDirectory::from_config(&cfg)),
    };
    Ok(Json(probe::test_ldap(&cfg, dir.as_ref(), name, req.password.as_deref()).await.to_json()))
}

/// The body of `POST /api/setup/finish`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FinishBody {
    /// The password of the local administrator `admin`. Required while local accounts are on.
    pub admin_password: Option<String>,
    #[serde(default)]
    pub set: Map<String, Value>,
    #[serde(default)]
    pub unset: Vec<String>,
    #[serde(default)]
    pub secrets: Map<String, Value>,
    /// Add the sample recipes once the server runs (docs/SETUP_API.md). A failure does not
    /// fail setup; the answer says so.
    #[serde(default)]
    pub samples: bool,
}

async fn finish(State(state): State<Shared>, Body(body): Body<FinishBody>) -> Result<Json<Value>, ApiError> {
    state.finish(body).await.map(Json)
}

/// What a finish attempt may have created in the data directory, to remove it again when
/// the attempt fails. Only what did not exist before and lies inside the data directory.
struct Created {
    data_dir: PathBuf,
    paths: Vec<PathBuf>,
}

impl Created {
    fn watch(cfg: &Config) -> Self {
        let mut candidates: Vec<PathBuf> = vec![];
        if let Some(file) = cfg.database_url.trim().strip_prefix("sqlite:") {
            let file = file.trim_start_matches("//").split('?').next().unwrap_or_default().to_string();
            for suffix in ["", "-wal", "-shm"] {
                candidates.push(PathBuf::from(format!("{file}{suffix}")));
            }
        }
        if let Some(repo) = crate::git::local_remote_path(&cfg.repo_url) {
            candidates.push(repo);
        }
        candidates.push(cfg.repo_dir.clone());
        candidates.push(PathBuf::from(format!("{}.lock", cfg.repo_dir.display())));
        candidates.push(cfg.pending_dir());
        let paths = candidates.into_iter().filter(|p| p.starts_with(&cfg.data_dir) && p != &cfg.data_dir && !p.exists()).collect();
        Self { data_dir: cfg.data_dir.clone(), paths }
    }

    fn remove(&self) {
        for p in &self.paths {
            if !p.starts_with(&self.data_dir) {
                continue;
            }
            let removed = if p.is_dir() { std::fs::remove_dir_all(p) } else if p.exists() { std::fs::remove_file(p) } else { Ok(()) };
            if let Err(e) = removed {
                tracing::warn!(target: "simmer::setup", path = %p.display(), error = %e, "cannot remove what the failed setup attempt created");
            }
        }
    }
}

impl SetupState {
    /// Finish setup (module docs). The answer of a success is what the screen shows last.
    pub async fn finish(self: &Arc<Self>, body: FinishBody) -> Result<Value, ApiError> {
        let _one = self.finishing.lock().await;
        if self.finished() {
            return Err(setup_finished());
        }
        let before = self.resolved()?;
        let mut change = change::parse(&ChangeBody { set: body.set, unset: body.unset, secrets: body.secrets }, Phase::Setup)?;
        new_install_defaults(&before, &mut change);
        if let Some(url) = change.set.get("REPO_URL") {
            probe::check_repo_url(url).map_err(|why| ApiError::new(StatusCode::BAD_REQUEST, "invalid_value", format!("storage.repo_url: {why}")).with("setting", json!("storage.repo_url")))?;
        }
        let plan = change::plan(&self.opts, &self.env, &change)?;

        // the administrator
        let password = body.admin_password.filter(|p| !p.is_empty());
        match (&password, plan.config.auth_local_enabled) {
            (Some(p), true) => crate::accounts::check_password(p).map_err(|e| ApiError::new(StatusCode::BAD_REQUEST, "invalid_password", e.to_string()))?,
            // the start that follows makes the account from the password file
            (None, true) if plan.config.admin_password.is_some() => {}
            (None, true) => {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    "admin_password_required",
                    "choose a password for the administrator account (admin); it is the way back to the settings",
                ));
            }
            (Some(_), false) => {
                return Err(ApiError::new(StatusCode::BAD_REQUEST, "invalid_settings", "local accounts are switched off (auth.local.enabled), so there is no administrator account to give a password to")
                    .with("setting", json!("auth.local.enabled")));
            }
            (None, false) => {}
        }

        // from here on things are written; everything is taken back when a step fails
        let created = Created::watch(&plan.config);
        let secrets: Vec<String> = change.secrets.values().flatten().cloned().collect();
        let undo = plan.commit()?;
        match self.open(password.as_deref(), &change.names(), body.samples).await {
            Ok((live, answer)) => {
                *self.code.lock().unwrap_or_else(|e| e.into_inner()) = None;
                tracing::info!(target: "simmer::setup", config = %plan.config_path.display(), "setup is finished; the server is running with the new settings");
                (self.takeover)(live);
                Ok(answer)
            }
            Err(e) => {
                undo.undo();
                created.remove();
                let mut why = e.to_string();
                for s in &secrets {
                    why = why.replace(s.as_str(), "***");
                }
                tracing::error!(target: "simmer::setup", error = %why, "setup could not be finished; nothing was saved");
                let failure = probe::explain_start_failure(&why);
                let mut e = ApiError::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "setup_failed",
                    format!("setup could not be finished: {}. Nothing was saved; correct the settings and try again", failure.plain),
                );
                if let Some(d) = failure.detail {
                    e = e.with("detail", json!(d));
                }
                if let Some(k) = failure.setting {
                    e = e.with("setting", json!(k));
                }
                Err(e)
            }
        }
    }

    /// Start the server for real from the settings just written: load them as a start
    /// would, open the database and the repository, make the administrator.
    async fn open(&self, admin_password: Option<&str>, named: &[&str], samples: bool) -> anyhow::Result<(Live, Value)> {
        let loaded = crate::config::load_from(&self.opts, &self.env)?;
        let (svc, _) = crate::server::open(loaded.config.clone(), true).await?;
        let made = async {
            if let Some(p) = admin_password {
                crate::accounts::set_admin_password(&svc.pool, p).await?;
            }
            let mut token_generated = false;
            // not while mcp.oidc.shared_token switches the shared token off: assistants sign in then
            if svc.cfg.mcp.mode != crate::features::McpMode::Off && svc.cfg.mcp_oidc.shared_token_on() && !svc.mcp_tokens.is_set() {
                svc.mcp_tokens.generate(false)?;
                token_generated = true;
            }
            Ok::<_, AppError>(token_generated)
        }
        .await;
        let token_generated = match made {
            Ok(t) => t,
            Err(e) => {
                svc.pool.close().await;
                return Err(anyhow::anyhow!("{e}"));
            }
        };
        // the server runs: the sample recipes, if asked for; setup succeeds without them
        let samples = if samples { Some(sample_summary(&svc).await) } else { None };
        let cfg = svc.cfg.clone();
        // The process listens where it was started: an address chosen at setup applies after a
        // restart, and the settings page must keep saying so.
        let mut boot = loaded.resolved.clone();
        if let Some(before) = self.resolved_before_file()
            && let (Some(now), Some(then)) = (boot.entries.iter_mut().find(|e| e.setting.name == "BIND"), before.entry("BIND"))
        {
            *now = then.clone();
        }
        let restart = change::restart_pending(&loaded.resolved, &boot);
        let live = Live::with_boot(svc, Boot { opts: self.opts.clone(), env: self.env.clone(), resolved: boot });
        if let Some(f) = self.directory_factory() {
            live.set_directory_factory(f);
        }
        let answer = json!({
            "ok": true,
            "setup_required": false,
            "admin": (admin_password.is_some() || loaded.config.admin_password.is_some()).then_some(crate::accounts::ADMIN),
            "login": { "local": cfg.auth_local_enabled, "ldap": cfg.ldap_method().is_on() },
            "access": { "preset": cfg.access.preset.name(), "levels": cfg.access.levels() },
            "mcp": { "mode": cfg.mcp.mode.as_str(), "token_generated": token_generated },
            "shopping": { "enabled": cfg.shopping.enabled },
            "meal_plan": { "enabled": cfg.meal_plan.enabled },
            "restart_pending": restart,
            "warnings": change::notes(&cfg, &loaded.resolved, named),
        });
        let mut answer = answer;
        if let Some(v) = samples {
            answer["samples"] = v;
        }
        Ok((live, answer))
    }

    /// The settings as they loaded before the config file existed: what the process that is
    /// listening was started with.
    fn resolved_before_file(&self) -> Option<Resolved> {
        let none: HashMap<&'static str, String> = HashMap::new();
        let empty = format!("version = {}\n", crate::config::settings::CONFIG_VERSION);
        crate::config::load::resolve_candidate(&self.opts, &self.env, &crate::config::load::Candidate { text: &empty, secrets: &none }).ok()
    }
}

/// Import the sample recipes into the new server and say how it went, for the answer of
/// finish: `{added, skipped}` (skipped counts every recipe that was not added), or
/// `{error}`. Never an error itself: the recipes can be added from the Import page later.
async fn sample_summary(svc: &crate::service::AppService) -> Value {
    match svc.import_samples(crate::service::ImportRights::all(), false).await {
        Ok(r) if r.summary.failed == 0 => json!({ "added": r.summary.added, "skipped": r.summary.skipped + r.summary.kept }),
        Ok(r) => {
            let why = r.items.iter().find(|i| i.result == "failed").and_then(|i| i.reason.clone()).unwrap_or_default();
            tracing::warn!(target: "simmer::setup", failed = r.summary.failed, reason = %why, "some sample recipes were not added; the Import page can add them later");
            json!({ "added": r.summary.added, "skipped": r.summary.skipped + r.summary.kept + r.summary.failed, "error": format!("{} sample recipe(s) could not be added ({why}); the Import page can add them later", r.summary.failed) })
        }
        Err(e) => {
            tracing::warn!(target: "simmer::setup", error = %e, "the sample recipes were not added; setup is finished all the same, and the Import page can add them later");
            json!({ "error": format!("the sample recipes were not added: {e}. Setup is finished; the Import page can add them later") })
        }
    }
}

/// `/health` in setup mode: the process is up.
async fn health() -> Json<Value> {
    Json(json!({ "status": "ok", "version": env!("CARGO_PKG_VERSION"), "commit": env!("SIMMER_GIT_SHA"), "setup_required": true }))
}

/// `/ready` in setup mode: not ready, and why.
async fn ready() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({
            "ready": false,
            "setup_required": true,
            "reason": "setup_required",
            "message": "this server is not set up yet: open it in a browser and enter the setup code from the server's log",
        })),
    )
        .into_response()
}

/// Everything a server in setup mode serves.
pub fn router(state: Arc<SetupState>) -> Router {
    let guarded = Router::<Shared>::new()
        .route("/api/setup/test/database", post(test_database))
        .route("/api/setup/test/store", post(test_store))
        .route("/api/setup/test/ai", post(test_ai))
        .route("/api/setup/test/ldap", post(test_ldap))
        .route("/api/setup/finish", post(finish))
        .route_layer(middleware::from_fn_with_state(state.clone(), require_code));
    Router::new()
        .route("/", get(|headers: HeaderMap| async move { crate::assets::respond_index(&headers, &[]) }))
        // a browser that kept the page for offline use on an earlier installation is cleaned
        .route("/sw.js", get(|headers: HeaderMap| async move { crate::assets::respond_sw(false, &headers) }))
        .route("/assets/{*path}", get(|axum::extract::Path(path): axum::extract::Path<String>, headers: HeaderMap| async move { crate::assets::respond(&path, &headers) }))
        .route("/health", get(health))
        .route("/ready", get(ready))
        .route("/api/setup/state", get(self::state))
        .merge(guarded)
        .fallback(|| async { setup_required() })
        .layer(DefaultBodyLimit::max(64 * 1024))
        .layer(middleware::from_fn(crate::security_headers::layer))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_announcement_has_the_code_on_one_line_of_its_own_that_the_documents_can_grep() {
        let text = announcement("0.0.0.0:8080", "ABCD-EFGH-JKLM-NPQR");
        let with_code: Vec<&str> = text.lines().filter(|l| l.contains("setup code")).collect();
        assert_eq!(with_code.len(), 1, "{text}");
        assert_eq!(with_code[0].trim(), "setup code: ABCD-EFGH-JKLM-NPQR");
        assert!(text.contains("http://0.0.0.0:8080/"));
        assert!(text.lines().all(|l| l.len() <= 72), "{text}");
    }

    #[test]
    fn a_code_is_sixteen_characters_in_four_groups_and_compares_as_typed() {
        let a = new_code().unwrap();
        assert_eq!(a.len(), 19);
        assert!(a.split('-').count() == 4 && a.split('-').all(|g| g.len() == 4 && g.bytes().all(|c| CODE_ALPHABET.contains(&c))), "{a}");
        assert_ne!(a, new_code().unwrap());
        assert_eq!(normal_code(" k7qm 2xwd-9rta-HB4N\n"), "K7QM2XWD9RTAHB4N");
    }

    #[test]
    fn wrong_codes_are_counted_in_a_window_that_ends() {
        let mut a = Attempts::default();
        let t = 1_000;
        for _ in 0..CODE_TRIES_PER_ADDRESS {
            assert_eq!(a.wrong(t, "192.0.2.1"), Ok(()));
        }
        assert_eq!(a.wrong(t, "192.0.2.1"), Err(CODE_WINDOW_SECS));
        assert_eq!(a.wrong(t + 20, "192.0.2.1"), Err(CODE_WINDOW_SECS - 20), "the wait counts down");
        assert_eq!(a.wrong(t, "::ffff:192.0.2.1"), Err(CODE_WINDOW_SECS), "an IPv4-mapped address is the same address");
        assert_eq!(a.wrong(t, "192.0.2.2"), Ok(()), "another address is free");
        // the window ends: the address may try again, and its count starts over
        assert_eq!(a.wrong(t + CODE_WINDOW_SECS, "192.0.2.1"), Ok(()));

        // fresh addresses of one IPv6 /64 share a count
        let mut a = Attempts::default();
        for n in 0..CODE_TRIES_PER_ADDRESS {
            assert_eq!(a.wrong(t, &format!("2001:db8:1:2::{:x}", n + 1)), Ok(()));
        }
        assert!(a.wrong(t, "2001:db8:1:2::ffff").is_err());
        assert!(a.wrong(t, "2001:db8:1:3::1").is_ok());

        // a full table: addresses without room share one count
        let mut a = Attempts::default();
        for n in 0..CODE_MAX_ADDRESSES {
            assert!(a.wrong(t, &format!("10.0.{}.{}", n / 256, n % 256)).is_ok());
        }
        for n in 0..CODE_TRIES_PER_ADDRESS {
            assert!(a.wrong(t, &format!("10.9.0.{n}")).is_ok(), "{n}");
        }
        assert!(a.wrong(t, "10.9.1.1").is_err(), "the shared count is full");
        assert!(a.wrong(t, "10.0.0.1").is_ok(), "an address in the table keeps its own count");
        assert!(a.wrong(t + CODE_WINDOW_SECS, "10.9.1.1").is_ok(), "expired entries make room");
    }

    #[test]
    fn the_reach_suggestion_follows_the_forwarded_headers() {
        let headers = |pairs: &[(&'static str, &str)]| {
            let mut h = HeaderMap::new();
            for (k, v) in pairs {
                h.insert(*k, HeaderValue::from_str(v).unwrap());
            }
            h
        };
        let peer = Some("172.18.0.2".parse().unwrap());
        let v = reach_of(&headers(&[("host", "Recipes.Example.org"), ("x-forwarded-proto", "https")]), peer);
        assert_eq!(v["suggestion"]["set"], json!({ "server.public_origin": "https://recipes.example.org", "server.cookie_secure": true, "server.trusted_proxies": ["172.18.0.2"], "server.require_https_login": true }));
        // RFC 7239, and the proxy's own host name for the server
        let v = reach_of(&headers(&[("host", "simmer:8080"), ("forwarded", "for=203.0.113.7;proto=https;host=recipes.example.org")]), peer);
        assert_eq!(v["suggestion"]["public_origin"], "https://recipes.example.org");
        // a proxy that speaks plain HTTP to the browser, and no proxy at all
        for h in [headers(&[("host", "recipes.lan"), ("x-forwarded-proto", "http")]), headers(&[("host", "192.168.1.20:8080")])] {
            let v = reach_of(&h, peer);
            assert_eq!((&v["plain_http"], &v["suggestion"]["mode"], &v["suggestion"]["set"]), (&json!(true), &json!("http"), &json!({})));
        }
        // a Host that is no host name is not offered back
        let v = reach_of(&headers(&[("host", "a b<script>"), ("x-forwarded-proto", "https")]), peer);
        assert_eq!((&v["host"], &v["suggestion"]["mode"]), (&Value::Null, &json!("http")));
    }
}
