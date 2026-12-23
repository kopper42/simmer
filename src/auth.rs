//! Signed HttpOnly session cookies and CSRF tokens for the web UI.
//!
//! The session cookie is HMAC-SHA256 signed JSON (`payload.signature`, both
//! base64url). It is HttpOnly, SameSite=Strict, host-only, and gets `Secure` when
//! `COOKIE_SECURE=true`. State-changing requests that authenticate with the cookie
//! must also send the CSRF token in the `X-CSRF-Token` header and, when
//! `PUBLIC_ORIGIN` is set, a matching `Origin`/`Referer`; bearer-token API calls skip both.
//!
//! Revocation: the cookie carries the per-user and global session epochs it was issued
//! under ([`EpochStore`]); a session is only valid while both are current. Allow-list and
//! group membership are re-checked every `AUTHZ_RECHECK_SECS` ([`AuthState`]).
//!
//! Who logged in ([`SessionSource`]): a local account ([`crate::accounts`]) or a directory
//! user ([`crate::ldap`]). The cookie records which, and a session is only ever checked
//! against its own kind: a local session against the accounts table (the role is read there
//! on every request), a directory session against the directory's rules. A name that has a
//! local account is checked against that account only and never sent to the directory, and
//! the reserved name `admin` is never sent there at all (docs/LOGIN.md).
//!
//! Client address: [`ClientAddr::derive`] believes `X-Forwarded-For`/`X-Forwarded-Proto`
//! only when the socket peer is in `TRUSTED_PROXIES`.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::http::{header, HeaderMap};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use uuid::Uuid;

use crate::config::{Config, IpNet};
use crate::db::{self, Pool};
use crate::error::{AppError, AppResult};
use crate::fixed_window::{Bucket, FixedWindow, WhenFull};
use crate::ldap::{authorize, AuthzPolicy, BoxFut, Decision, Directory, LdapDirectory, LdapMethod};

pub const SESSION_COOKIE: &str = "simmer_session";
pub const CSRF_HEADER: &str = "x-csrf-token";
pub const SESSION_TTL_SECS: u64 = 7 * 24 * 60 * 60;

/// Where the account of a session lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionSource {
    /// A directory (LDAP) user. Also what a cookie from before local accounts existed means.
    #[default]
    Directory,
    /// A local account.
    Local,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Session {
    pub uid: String,
    pub csrf: String,
    pub iat: u64,
    pub exp: u64,
    /// Per-user session epoch at issue time (cookies from before epochs existed decode as 0).
    #[serde(default)]
    pub uep: i64,
    /// Global session epoch at issue time.
    #[serde(default)]
    pub gep: i64,
    /// Admin flag at issue time (the live value comes from the authorization cache).
    #[serde(default)]
    pub admin: bool,
    /// Local account or directory user (a cookie without the field is a directory user's).
    #[serde(default)]
    pub src: SessionSource,
}

/// Who is making a request: a logged-in user, the bearer token (on `/mcp` only), or a
/// visitor who is not logged in and is let through by the access settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Actor {
    Api,
    User(String),
    Visitor,
}

impl Actor {
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// A session with epochs 0/0 and no admin flag (see [`new_session_with`]).
pub fn new_session(uid: &str) -> Session {
    new_session_with(uid, Epochs { user: 0, global: 0 }, false)
}

/// A directory user's session (see [`new_session_from`] for the session of a login).
pub fn new_session_with(uid: &str, epochs: Epochs, admin: bool) -> Session {
    new_session_of(uid, epochs, admin, SessionSource::Directory)
}

/// The session of a successful login.
pub fn new_session_from(out: &LoginOutcome) -> Session {
    new_session_of(&out.uid, out.epochs, out.admin, out.source)
}

pub fn new_session_of(uid: &str, epochs: Epochs, admin: bool, src: SessionSource) -> Session {
    let iat = now();
    Session {
        uid: uid.to_string(),
        csrf: Uuid::new_v4().to_string(),
        iat,
        exp: iat + SESSION_TTL_SECS,
        uep: epochs.user,
        gep: epochs.global,
        admin,
        src,
    }
}

/// base64url without padding (cookie and CSRF token text).
fn b64(data: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(data)
}

fn b64_decode(s: &str) -> Option<Vec<u8>> {
    URL_SAFE_NO_PAD.decode(s).ok()
}

fn sign(secret: &str, payload: &str) -> String {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(secret.as_bytes()).expect("hmac key");
    mac.update(payload.as_bytes());
    b64(&mac.finalize().into_bytes())
}

pub fn encode(secret: &str, session: &Session) -> String {
    let payload = b64(serde_json::to_vec(session).expect("session json").as_slice());
    let sig = sign(secret, &payload);
    format!("{payload}.{sig}")
}

pub fn decode(secret: &str, token: &str) -> AppResult<Session> {
    let (payload, sig) = token.split_once('.').ok_or_else(AppError::unauthorized)?;
    let expected = sign(secret, payload);
    if !ct_eq(expected.as_bytes(), sig.as_bytes()) {
        return Err(AppError::unauthorized());
    }
    let bytes = b64_decode(payload).ok_or_else(AppError::unauthorized)?;
    let session: Session = serde_json::from_slice(&bytes).map_err(|_| AppError::unauthorized())?;
    if session.uid.is_empty() || session.exp <= now() {
        return Err(AppError::unauthorized());
    }
    Ok(session)
}

/// Constant-time equality for secrets (bearer token, CSRF token, cookie signature).
///
/// Both inputs are hashed with SHA-256 first, so the comparison loop always runs over
/// 32 bytes and its timing depends neither on where the inputs differ nor on their
/// lengths. Equal digests imply equal inputs (SHA-256 collision resistance).
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    use sha2::Digest;
    let (ha, hb) = (Sha256::digest(a), Sha256::digest(b));
    let mut diff = 0u8;
    for (x, y) in ha.iter().zip(hb.iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

/// Pull a named cookie from a Cookie header value.
pub fn cookie_value(header: &str, name: &str) -> Option<String> {
    for part in header.split(';') {
        let part = part.trim();
        if let Some((k, v)) = part.split_once('=')
            && k.trim() == name
        {
            return Some(v.trim().to_string());
        }
    }
    None
}

pub fn session_set_cookie(token: &str, secure: bool) -> String {
    let sec = if secure { "; Secure" } else { "" };
    format!("{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age={SESSION_TTL_SECS}{sec}")
}

pub fn session_clear_cookie(secure: bool) -> String {
    let sec = if secure { "; Secure" } else { "" };
    format!("{SESSION_COOKIE}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0{sec}")
}

/// A valid user name (an LDAP uid, or the name of a local account): letters, digits, dot,
/// underscore, hyphen; 1–64 chars.
pub fn valid_uid(uid: &str) -> bool {
    let u = uid.trim();
    !u.is_empty()
        && u.len() <= 64
        && u.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

// ----- the session secret of a server that was given none ------------------------------------

/// Where the server keeps the session secret it made itself: `<data directory>/secrets/session-secret`.
pub fn session_secret_path(data_dir: &std::path::Path) -> std::path::PathBuf {
    data_dir.join("secrets").join("session-secret")
}

/// The secret in that file, if the file exists and holds one.
pub fn read_session_secret(data_dir: &std::path::Path) -> std::io::Result<Option<String>> {
    match std::fs::read_to_string(session_secret_path(data_dir)) {
        Ok(s) => Ok(Some(s.trim().to_string()).filter(|s| s.len() >= 32)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// The session secret of a server whose settings name none: read from
/// `<data directory>/secrets/session-secret`, which is created on the first call with 32
/// random bytes (as 64 hex digits), readable by the server's user only (mode 600, in a
/// directory of mode 700), and reused ever after. A configured secret always wins; this is
/// only called when there is none.
///
/// Created once even when two processes start together: the secret is written to a
/// temporary file and linked into place, which fails when the file already exists, and the
/// file that is there is then the one both use.
pub fn ensure_session_secret(data_dir: &std::path::Path) -> std::io::Result<String> {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    if let Some(s) = read_session_secret(data_dir)? {
        return Ok(s);
    }
    let path = session_secret_path(data_dir);
    let dir = path.parent().unwrap_or(data_dir);
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let mut bytes = [0u8; 32];
    crate::accounts::random_bytes(&mut bytes)?;
    let tmp = dir.join(format!(".session-secret.{}.tmp", Uuid::new_v4().simple()));
    let written = (|| {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
        f.write_all(hex::encode(bytes).as_bytes())?;
        f.write_all(b"\n")?;
        f.sync_all()
    })();
    let linked = written.and_then(|()| match std::fs::hard_link(&tmp, &path) {
        // an unusable file left behind (empty, cut short): replace it
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && matches!(read_session_secret(data_dir), Ok(None)) => std::fs::rename(&tmp, &path),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        other => other,
    });
    let _ = std::fs::remove_file(&tmp);
    linked?;
    read_session_secret(data_dir)?.ok_or_else(|| std::io::Error::other(format!("{} does not hold a session secret", path.display())))
}

// ----- client address behind a reverse proxy ------------------------------------------------

/// Where a request came from, as far as the server can tell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientAddr {
    /// The client address used for rate limiting and logs.
    pub ip: Option<IpAddr>,
    /// The socket peer (None when the server runs without connect info, e.g. in tests).
    pub peer: Option<IpAddr>,
    /// The socket peer is a trusted proxy.
    pub via_trusted_proxy: bool,
    /// A trusted proxy said the original request was HTTPS.
    pub https: bool,
}

fn parse_hop(s: &str) -> Option<IpAddr> {
    let s = s.trim();
    s.parse::<IpAddr>()
        .ok()
        .or_else(|| s.parse::<std::net::SocketAddr>().ok().map(|a| a.ip()))
        .or_else(|| s.strip_prefix('[').and_then(|r| r.strip_suffix(']')).and_then(|r| r.parse().ok()))
        .map(|ip| ip.to_canonical())
}

impl ClientAddr {
    /// Derive the client address.
    ///
    /// * No peer known: unknown client.
    /// * Peer not in `trusted`: the peer itself; forwarded headers are ignored (cannot be spoofed).
    /// * Peer trusted: walk `X-Forwarded-For` from the right, skipping trusted hops, and take
    ///   the first untrusted address (if every hop is trusted, the left-most). An unparseable
    ///   entry stops the walk at the last trusted hop. `https` is true only when the right-most
    ///   `X-Forwarded-Proto` value is `https`.
    pub fn derive(peer: Option<IpAddr>, headers: &HeaderMap, trusted: &[IpNet]) -> Self {
        let peer = peer.map(|p| p.to_canonical());
        let is_trusted = |ip: &IpAddr| trusted.iter().any(|n| n.contains(ip));
        let Some(p) = peer else {
            return Self { ip: None, peer: None, via_trusted_proxy: false, https: false };
        };
        if !is_trusted(&p) {
            return Self { ip: Some(p), peer, via_trusted_proxy: false, https: false };
        }
        let joined = headers
            .get_all("x-forwarded-for")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .collect::<Vec<_>>()
            .join(",");
        let mut client = p;
        for hop in joined.split(',').map(str::trim).filter(|h| !h.is_empty()).rev() {
            match parse_hop(hop) {
                Some(ip) => {
                    client = ip;
                    if !is_trusted(&ip) {
                        break;
                    }
                }
                None => break,
            }
        }
        let proto = headers
            .get_all("x-forwarded-proto")
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .last()
            .unwrap_or("");
        Self { ip: Some(client), peer, via_trusted_proxy: true, https: proto.eq_ignore_ascii_case("https") }
    }

    /// Rate-limit key part.
    pub fn key(&self) -> String {
        self.ip.map(|i| i.to_string()).unwrap_or_else(|| "unknown".into())
    }
}

// ----- login rate limit ----------------------------------------------------------------------
//
// The policy is described at `AppService::check_login_rate`; the numbers are provisional.

/// Window of the two limits per address, in seconds.
pub const LOGIN_RATE_WINDOW_SECS: u64 = 300;
/// Attempts per address key ([`login_addr_key`]) + user name per window.
pub const LOGIN_RATE_MAX_PER_USER: u32 = 8;
/// Attempts per address key per window (not applied to shared addresses, see
/// [`is_shared_client_key`]). Room for a household behind one IPv4 address or one IPv6 /64.
pub const LOGIN_RATE_MAX_PER_ADDR: u32 = 30;
/// Window of the limit per user name across all addresses, in seconds. Also the longest time
/// an attacker who stops can keep a name refused.
pub const LOGIN_RATE_NAME_WINDOW_SECS: u64 = 900;
/// Attempts per user name per [`LOGIN_RATE_NAME_WINDOW_SECS`] from addresses the name has not
/// logged in from before. So at most 20 × 96 = 1920 guesses a day against one name.
pub const LOGIN_RATE_MAX_PER_NAME: u32 = 20;
/// Most keys the limiter keeps. Each key is short (an address key plus a valid uid of at most
/// 64 bytes), so the map stays well under a few MiB.
pub const LOGIN_RATE_MAX_ENTRIES: usize = 10_000;
/// Address keys remembered per user name ([`crate::db::known_logins`]): the most recent ones.
pub const KNOWN_ADDR_KEEP: i64 = 32;
/// A remembered address key whose last successful login is older than this no longer counts.
pub const KNOWN_ADDR_MAX_AGE_SECS: u64 = 180 * 24 * 3600;

/// A client key ([`ClientAddr::key`]) that many different people may share: loopback (a
/// same-host reverse proxy that is not in `TRUSTED_PROXIES`, or someone on the host) or
/// `unknown` (no socket peer). The per-address bucket is not applied to these.
pub fn is_shared_client_key(key: &str) -> bool {
    key == "unknown" || key.parse::<IpAddr>().map(|ip| ip.to_canonical().is_loopback()).unwrap_or(false)
}

/// The address part of every login limit key, from a client key ([`ClientAddr::key`]): an IPv4
/// address as it is (an IPv4-mapped IPv6 address counts as its IPv4 address), an IPv6 address
/// as its /64 network (`2001:db8:1:2::/64`), because one home line gets a whole /64 and could
/// otherwise send each attempt from a fresh address. IPv6 loopback stays `::1`, so it is still
/// a shared key. Anything else (`unknown`) is kept, cut to 64 characters.
pub fn login_addr_key(addr: &str) -> String {
    let addr = addr.trim();
    match addr.parse::<IpAddr>().map(|ip| ip.to_canonical()) {
        Ok(IpAddr::V4(v4)) => v4.to_string(),
        Ok(IpAddr::V6(v6)) if v6.is_loopback() => v6.to_string(),
        Ok(IpAddr::V6(v6)) => {
            let net = std::net::Ipv6Addr::from(u128::from(v6) & !((1u128 << 64) - 1));
            format!("{net}/64")
        }
        Err(_) => addr.chars().take(64).collect(),
    }
}

/// The user name part of the limit keys: the name without blanks, in lowercase (the key of a
/// local account, [`crate::accounts::key`]). `None` for a name that is not a valid uid: such a
/// login is refused anyway, and has no bucket of its own.
pub fn login_name_key(uid: &str) -> Option<String> {
    valid_uid(uid).then(|| uid.trim().to_ascii_lowercase())
}

/// A login attempt the limiter refused: answered 429 `busy` with `Retry-After`, the seconds
/// until the window of the refusing limit ends (never more than that window). The message does
/// not say which limit refused or whether the name exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoginRefused {
    pub retry_after: u64,
}

impl LoginRefused {
    pub fn message(&self) -> String {
        let minutes = self.retry_after.div_ceil(60).max(1);
        let unit = if minutes == 1 { "minute" } else { "minutes" };
        format!("too many login attempts; try again in {minutes} {unit}")
    }
}

impl axum::response::IntoResponse for LoginRefused {
    fn into_response(self) -> axum::response::Response {
        let mut r = AppError::Busy(self.message()).into_response();
        r.headers_mut().insert(header::RETRY_AFTER, axum::http::HeaderValue::from(self.retry_after));
        r
    }
}

/// The limiter for logins, empty. A full table of live entries refuses a new key rather than
/// forget a live lock-out ([`WhenFull::Refuse`]).
pub fn login_limiter() -> FixedWindow {
    FixedWindow::new(LOGIN_RATE_MAX_ENTRIES, WhenFull::Refuse)
}

const ADDR_BUCKET: Bucket = Bucket { limit: LOGIN_RATE_MAX_PER_ADDR, window: LOGIN_RATE_WINDOW_SECS };
const USER_BUCKET: Bucket = Bucket { limit: LOGIN_RATE_MAX_PER_USER, window: LOGIN_RATE_WINDOW_SECS };
const NAME_BUCKET: Bucket = Bucket { limit: LOGIN_RATE_MAX_PER_NAME, window: LOGIN_RATE_NAME_WINDOW_SECS };

/// The limits of one address: count an attempt from client `addr` for `uid` at `now` in the
/// limiter ([`login_limiter`]), first per address key (not for a shared one), then per address
/// key + name. An attempt the first refuses is not counted in the second. `Err(seconds)` when
/// refused. The limit per name is [`login_rate_hit_name`].
pub fn login_rate_hit_here(m: &mut FixedWindow, now: u64, addr: &str, uid: &str) -> Result<(), u64> {
    // bound the key parts before they are used: an address key is an IP, a /64 or "unknown"
    // (cut anyway), a uid must be valid or it shares one bucket
    let addr = login_addr_key(addr);
    let uid = login_name_key(uid).unwrap_or_else(|| "<invalid>".to_string());
    if !is_shared_client_key(&addr) {
        m.hit(now, &format!("addr:{addr}"), ADDR_BUCKET)?;
    }
    m.hit(now, &format!("user:{addr}|{uid}"), USER_BUCKET)
}

/// The limit per user name across all addresses: count an attempt for `name` (a
/// [`login_name_key`]) at `now`. Only for an attempt from an address key the name has not
/// logged in from before (`AppService::check_login_rate`). `Err(seconds)` when refused.
pub fn login_rate_hit_name(m: &mut FixedWindow, now: u64, name: &str) -> Result<(), u64> {
    m.hit(now, &format!("name:{name}"), NAME_BUCKET)
}

/// One whole attempt, as `AppService::check_login_rate` makes it: the limits of the address,
/// then, unless the name has logged in from this address key before (`known`), the limit of
/// the name. `Err(seconds)` when refused.
pub fn login_rate_hit(m: &mut FixedWindow, now: u64, addr: &str, uid: &str, known: bool) -> Result<(), u64> {
    login_rate_hit_here(m, now, addr, uid)?;
    match login_name_key(uid) {
        Some(name) if !known => login_rate_hit_name(m, now, &name),
        _ => Ok(()),
    }
}

/// Startup warnings for a deployment where the login rate limit cannot tell clients apart:
/// `TRUSTED_PROXIES` is empty while the server listens on loopback (so a same-host proxy is
/// the only way in) or `PUBLIC_ORIGIN` is set (so it is presumably behind a proxy). Every
/// client then has the proxy's address. The limiter does not apply its per-address bucket to
/// loopback (so this cannot lock everyone out), but per-username limits are then shared by
/// everyone behind the proxy and the logs show the proxy instead of the client.
pub fn proxy_warnings(cfg: &Config) -> Vec<String> {
    let sec = &cfg.security;
    if !sec.trusted_proxies.is_empty() {
        return vec![];
    }
    let host = cfg.bind.rsplit_once(':').map(|(h, _)| h).unwrap_or(&cfg.bind).trim_matches(['[', ']']);
    let loopback = host == "localhost" || host.parse::<IpAddr>().map(|ip| ip.is_loopback()).unwrap_or(false);
    let mut w = vec![];
    if loopback {
        w.push(format!(
            "BIND={} is a loopback address but TRUSTED_PROXIES is empty: if a reverse proxy on this host forwards to it, every client \
             appears as the proxy's address. Set TRUSTED_PROXIES=127.0.0.1,::1 (docs/HTTPS_ROLLOUT.md); until then login rate limits \
             are per username only and logs show the proxy address",
            cfg.bind
        ));
    }
    if let Some(o) = &sec.public_origin {
        w.push(format!(
            "PUBLIC_ORIGIN={o} is set but TRUSTED_PROXIES is empty: behind a reverse proxy every client appears as the proxy's address, \
             X-Forwarded-For is ignored, and login rate limits cannot tell clients apart. Set TRUSTED_PROXIES to the proxy's address"
        ));
    }
    w
}

// ----- Origin / Referer checks ----------------------------------------------------------------

fn header_origin(headers: &HeaderMap) -> Option<String> {
    headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()).map(|v| v.trim().trim_end_matches('/').to_ascii_lowercase())
}

fn referer_matches(headers: &HeaderMap, origin: &str) -> Option<bool> {
    let r = headers.get(header::REFERER).and_then(|v| v.to_str().ok())?.trim().to_ascii_lowercase();
    Some(r == origin || r.starts_with(&format!("{origin}/")))
}

/// For cookie-authenticated writes: with `PUBLIC_ORIGIN` set, `Origin` must equal it, or, when
/// no `Origin` is sent, `Referer` must be on it. A request with neither is refused.
pub fn origin_ok(headers: &HeaderMap, public_origin: Option<&str>) -> bool {
    let Some(want) = public_origin else { return true };
    match header_origin(headers) {
        Some(o) => o == want,
        None => referer_matches(headers, want).unwrap_or(false),
    }
}

/// For login (no session yet): refuse only an `Origin`/`Referer` that is present and foreign,
/// so non-browser clients without those headers still work.
pub fn origin_foreign(headers: &HeaderMap, public_origin: Option<&str>) -> bool {
    let Some(want) = public_origin else { return false };
    match header_origin(headers) {
        Some(o) => o != want,
        None => referer_matches(headers, want) == Some(false),
    }
}

// ----- session epochs (revocation) -------------------------------------------------------------

/// The epochs a session must match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Epochs {
    pub user: i64,
    pub global: i64,
}

/// Key of the global epoch row (not a valid uid, so it cannot collide with a user).
pub const GLOBAL_EPOCH_KEY: &str = "*";

/// Per-user and global session epochs. A missing per-user row means epoch 0.
pub trait EpochStore: Send + Sync {
    /// Current epochs for `uid` (lowercase).
    fn current<'a>(&'a self, uid: &'a str) -> BoxFut<'a, AppResult<Epochs>>;
    /// Invalidate every session of `uid`; returns the new epoch.
    fn bump_user<'a>(&'a self, uid: &'a str) -> BoxFut<'a, AppResult<i64>>;
    /// Invalidate every session; returns the new global epoch.
    fn bump_global(&self) -> BoxFut<'_, AppResult<i64>>;
    /// The epochs of `uid` and the role of its local account in `accounts` (`None`: there is
    /// no account), read in one query, when this store keeps its epochs in that same database.
    /// `None` when it does not; the caller then reads the two one after the other.
    fn current_with_role<'a>(&'a self, _uid: &'a str, _accounts: &'a Pool) -> Option<BoxFut<'a, AppResult<(Epochs, Option<crate::accounts::Role>)>>> {
        None
    }
}

/// Epochs in the `session_epochs` table (migration 0002). This table is operational state, not
/// part of the rebuildable index.
///
/// The global epoch starts at a random value (set by the migration, or re-created here if the row
/// is missing). A rebuilt database therefore has a different global epoch and every cookie issued
/// before the rebuild is rejected: rebuilding the database deliberately logs everyone out, instead
/// of silently resurrecting sessions that had been revoked (per-user rows would be back at 0).
pub struct PgEpochStore {
    pool: Pool,
}

impl PgEpochStore {
    pub fn new(pool: Pool) -> Self {
        Self { pool }
    }
}

impl EpochStore for PgEpochStore {
    fn current<'a>(&'a self, uid: &'a str) -> BoxFut<'a, AppResult<Epochs>> {
        Box::pin(async move {
            for _ in 0..2 {
                let rows = db::epochs::read(&self.pool, uid, GLOBAL_EPOCH_KEY).await?;
                let user = rows.iter().find(|(u, _)| u == uid).map(|r| r.1).unwrap_or(0);
                if let Some(global) = rows.iter().find(|(u, _)| u == GLOBAL_EPOCH_KEY).map(|r| r.1) {
                    return Ok(Epochs { user, global });
                }
                tracing::warn!("global session epoch row is missing; creating a new random one (all existing sessions become invalid)");
                db::epochs::create_global(&self.pool, GLOBAL_EPOCH_KEY).await?;
            }
            Err(AppError::Internal("global session epoch could not be created".into()))
        })
    }

    fn bump_user<'a>(&'a self, uid: &'a str) -> BoxFut<'a, AppResult<i64>> {
        Box::pin(db::epochs::bump_user(&self.pool, uid))
    }

    fn bump_global(&self) -> BoxFut<'_, AppResult<i64>> {
        Box::pin(db::epochs::bump_global(&self.pool, GLOBAL_EPOCH_KEY))
    }

    fn current_with_role<'a>(&'a self, uid: &'a str, accounts: &'a Pool) -> Option<BoxFut<'a, AppResult<(Epochs, Option<crate::accounts::Role>)>>> {
        // `accounts::find` looks the account up by `accounts::key`; a uid that is not already
        // its own key (never one `validate` passes) keeps the two separate reads
        if !self.pool.same_pool(accounts) || crate::accounts::key(uid) != uid {
            return None;
        }
        Some(Box::pin(async move {
            // the same rules as `current` (a missing user row is epoch 0, a missing global row
            // is created once) and as `accounts::find` (an unreadable role is a user)
            for _ in 0..2 {
                let (user, global, role) = db::epochs::read_with_role(&self.pool, uid, GLOBAL_EPOCH_KEY).await?;
                if let Some(global) = global {
                    let role = role.map(|r| crate::accounts::Role::parse(&r).unwrap_or(crate::accounts::Role::User));
                    return Ok((Epochs { user: user.unwrap_or(0), global }, role));
                }
                tracing::warn!("global session epoch row is missing; creating a new random one (all existing sessions become invalid)");
                db::epochs::create_global(&self.pool, GLOBAL_EPOCH_KEY).await?;
            }
            Err(AppError::Internal("global session epoch could not be created".into()))
        }))
    }
}

/// In-memory epochs, for tests.
pub struct MemEpochStore {
    map: Mutex<HashMap<String, i64>>,
    /// make every call fail
    pub down: std::sync::atomic::AtomicBool,
}

impl MemEpochStore {
    pub fn new(global: i64) -> Self {
        let mut m = HashMap::new();
        m.insert(GLOBAL_EPOCH_KEY.to_string(), global);
        Self { map: Mutex::new(m), down: Default::default() }
    }

    fn check(&self) -> AppResult<()> {
        if self.down.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(AppError::Unavailable("epoch store is down".into()));
        }
        Ok(())
    }
}

impl EpochStore for MemEpochStore {
    fn current<'a>(&'a self, uid: &'a str) -> BoxFut<'a, AppResult<Epochs>> {
        Box::pin(async move {
            self.check()?;
            let m = self.map.lock().unwrap();
            Ok(Epochs { user: m.get(uid).copied().unwrap_or(0), global: m[GLOBAL_EPOCH_KEY] })
        })
    }

    fn bump_user<'a>(&'a self, uid: &'a str) -> BoxFut<'a, AppResult<i64>> {
        Box::pin(async move {
            self.check()?;
            let mut m = self.map.lock().unwrap();
            let e = m.entry(uid.to_string()).or_insert(0);
            *e += 1;
            Ok(*e)
        })
    }

    fn bump_global(&self) -> BoxFut<'_, AppResult<i64>> {
        Box::pin(async move {
            self.check()?;
            let mut m = self.map.lock().unwrap();
            let e = m.get_mut(GLOBAL_EPOCH_KEY).unwrap();
            *e += 1;
            Ok(*e)
        })
    }
}

// ----- authentication + authorization state ----------------------------------------------------

/// Result of validating a decoded, signature-checked session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionCheck {
    Valid { admin: bool },
    /// revoked, or no longer authorized
    Invalid(&'static str),
    /// the epoch store or directory could not be asked
    Unavailable(String),
}

/// A successful login.
#[derive(Debug, Clone)]
pub struct LoginOutcome {
    pub uid: String,
    pub admin: bool,
    pub epochs: Epochs,
    /// Local account or directory user.
    pub source: SessionSource,
}

type Clock = Arc<dyn Fn() -> u64 + Send + Sync>;

/// Most entries of the membership re-check cache ([`AuthState`]): beyond this, answers past
/// their grace time go first, then the oldest.
pub const DECISION_CACHE_MAX: usize = 4096;

/// One epoch read that is under way, shared by the requests that ask for the same key
/// meanwhile ([`coalesced`]). The error is kept as its message (what the answer shows).
type InFlight<T> = Mutex<HashMap<String, Arc<tokio::sync::OnceCell<Result<T, String>>>>>;

/// Removes an in-flight entry when its read is over (also when the request that ran it is
/// dropped), so the next request reads again.
struct InFlightDone<'a, T> {
    map: &'a InFlight<T>,
    key: &'a str,
    cell: Arc<tokio::sync::OnceCell<Result<T, String>>>,
}

impl<T> Drop for InFlightDone<'_, T> {
    fn drop(&mut self) {
        let mut m = self.map.lock().unwrap_or_else(|e| e.into_inner());
        if m.get(self.key).is_some_and(|c| Arc::ptr_eq(c, &self.cell)) {
            m.remove(self.key);
        }
    }
}

/// Run `read` for `key`, unless a read for the same key is already under way: then wait for
/// that one and take its answer. A burst of requests with one session (a page of thumbnails)
/// asks the database once per round instead of once per request, and nothing is kept after
/// the read: a request that starts after it has ended reads again, so a revocation (or a
/// change made directly in the database) still applies to the next request.
async fn coalesced<T: Clone>(map: &InFlight<T>, key: &str, read: impl std::future::Future<Output = AppResult<T>>) -> Result<T, String> {
    let cell = map.lock().unwrap_or_else(|e| e.into_inner()).entry(key.to_string()).or_default().clone();
    let _done = InFlightDone { map, key, cell: cell.clone() };
    cell.get_or_init(|| async move { read.await.map_err(|e| e.to_string()) }).await.clone()
}

/// Directory, epoch store, authorization policy and the membership re-check cache.
pub struct AuthState {
    pub directory: Arc<dyn Directory>,
    pub epochs: Arc<dyn EpochStore>,
    pub policy: AuthzPolicy,
    pub recheck_secs: u64,
    clock: Clock,
    /// lowercase uid -> (checked at, decision); at most [`DECISION_CACHE_MAX`] entries
    cache: Mutex<HashMap<String, (u64, Decision)>>,
    /// Epoch reads under way ([`coalesced`]): of a local account with its role, and plain.
    reading_with_role: InFlight<(Epochs, Option<crate::accounts::Role>)>,
    reading: InFlight<Epochs>,
    /// The database of the local accounts; `None` when local accounts are switched off
    /// (`auth.local.enabled = false`).
    pub local: Option<Pool>,
    /// How directory users log in, if at all.
    pub ldap: LdapMethod,
}

impl AuthState {
    /// The production wiring: the local accounts and the epochs in the database, and the
    /// LDAP directory with the method the settings ask for.
    pub fn new(cfg: &Config, pool: Pool) -> Self {
        let mut s = Self::with_parts(
            AuthzPolicy::from_config(cfg),
            cfg.security.authz_recheck_secs,
            Arc::new(LdapDirectory::from_config(cfg)),
            Arc::new(PgEpochStore::new(pool.clone())),
        );
        s.local = cfg.auth_local_enabled.then_some(pool);
        s.ldap = LdapMethod::from_config(cfg);
        s
    }

    /// A directory with the advanced method (search, then bind) and no local accounts: what
    /// the server was before local accounts existed. See [`Self::with_local`] and
    /// [`Self::with_ldap`].
    pub fn with_parts(policy: AuthzPolicy, recheck_secs: u64, directory: Arc<dyn Directory>, epochs: Arc<dyn EpochStore>) -> Self {
        Self {
            directory,
            epochs,
            policy,
            recheck_secs,
            clock: Arc::new(now),
            cache: Mutex::new(HashMap::new()),
            reading_with_role: Mutex::new(HashMap::new()),
            reading: Mutex::new(HashMap::new()),
            local: None,
            ldap: LdapMethod::Search,
        }
    }

    /// Switch local accounts on, kept in this database.
    pub fn with_local(mut self, pool: Pool) -> Self {
        self.local = Some(pool);
        self
    }

    /// Choose how directory users log in.
    pub fn with_ldap(mut self, method: LdapMethod) -> Self {
        self.ldap = method;
        self
    }

    /// Replace the clock (seconds), for tests.
    pub fn with_clock(mut self, clock: impl Fn() -> u64 + Send + Sync + 'static) -> Self {
        self.clock = Arc::new(clock);
        self
    }

    /// Authenticate, authorize, and read the epochs to put in the new session.
    ///
    /// The order (docs/LOGIN.md):
    /// 1. A name with a local account is checked against that account and nothing else. A
    ///    wrong password is a refusal; the directory is never asked about that name.
    /// 2. The reserved name `admin` is never sent to the directory.
    /// 3. Every other name goes to the directory, with the method in use.
    ///
    /// With local accounts on, every attempt costs one password hash: a name without an
    /// account is checked against a dummy hash, so the time does not tell which names have a
    /// local account.
    pub async fn login(&self, uid: &str, password: &str) -> AppResult<LoginOutcome> {
        let bad = || AppError::Unauthorized("invalid username or password".into());
        let name = uid.trim();
        if !valid_uid(name) || password.is_empty() {
            return Err(bad());
        }
        let key = name.to_ascii_lowercase();
        if let Some(pool) = &self.local {
            // a database that cannot be asked is an outage, never a reason to try the directory
            let found = crate::accounts::find(pool, &key).await.map_err(|e| {
                tracing::warn!(error = %e, "cannot read the local accounts");
                AppError::Unavailable("cannot check the login right now (the accounts cannot be read)".into())
            })?;
            match found {
                Some(acc) => {
                    // the epochs are read before the password is checked: a password change
                    // that happens meanwhile raises the epoch and ends this session too
                    let epochs = self.session_epochs(&key).await?;
                    if !acc.verify(password).await {
                        tracing::info!(uid = %key, "local login refused");
                        return Err(bad());
                    }
                    tracing::info!(uid = %acc.account.name, "local login ok");
                    let admin = acc.account.role == crate::accounts::Role::Admin;
                    return Ok(LoginOutcome { uid: acc.account.name, admin, epochs, source: SessionSource::Local });
                }
                None => crate::accounts::verify_dummy(password.to_string()).await,
            }
        }
        if crate::accounts::is_reserved(&key) {
            return Err(bad());
        }
        let (user, decision) = match &self.ldap {
            LdapMethod::Off => return Err(bad()),
            LdapMethod::Direct(pattern) => {
                // everyone the directory accepts is a user; nobody from it is an administrator
                let user = crate::ldap::authenticate_direct(self.directory.as_ref(), pattern, name, password).await?;
                (user, Decision { allowed: true, admin: false })
            }
            LdapMethod::Search => {
                // one service-account connection for the user search and the group checks of
                // this login; the user's own bind has a connection of its own (Directory::scope)
                let dir = self.directory.scope();
                let result = async {
                    let user = crate::ldap::authenticate(dir.as_ref(), name, password).await?;
                    let decision = authorize(&self.policy, dir.as_ref(), &user).await.map_err(|e| {
                        tracing::warn!(uid = %user.uid, error = %e, "authorization check failed");
                        AppError::Internal("cannot check Simmer access right now".into())
                    })?;
                    Ok::<_, AppError>((user, decision))
                }
                .await;
                dir.close().await;
                result?
            }
        };
        if !decision.allowed {
            tracing::info!(uid = %user.uid, "login refused: not in the allowed users/group");
            return Err(AppError::Forbidden("this account is not allowed to use the recipe server".into()));
        }
        let key = user.uid.to_ascii_lowercase();
        let epochs = self.session_epochs(&key).await?;
        self.remember(key, (self.clock)(), decision);
        Ok(LoginOutcome { uid: user.uid, admin: decision.admin, epochs, source: SessionSource::Directory })
    }

    async fn session_epochs(&self, key: &str) -> AppResult<Epochs> {
        self.epochs.current(key).await.map_err(|e| {
            tracing::warn!(error = %e, "session epoch store unavailable");
            AppError::Unavailable("cannot start a session right now (session store unavailable)".into())
        })
    }

    /// Is this (signature-valid, unexpired) session still good?
    pub async fn validate(&self, sess: &Session) -> SessionCheck {
        let key = sess.uid.to_ascii_lowercase();
        // A local account's session in the production wiring (epochs and accounts in one
        // database): the epochs and the account are read by one query, with the same outcomes
        // and the same order of checks as the two reads below.
        if sess.src == SessionSource::Local
            && let Some(pool) = &self.local
            && let Some(read) = self.epochs.current_with_role(&key, pool)
        {
            return match coalesced(&self.reading_with_role, &key, read).await {
                Ok((e, _)) if e.user != sess.uep || e.global != sess.gep => SessionCheck::Invalid("session was revoked"),
                Ok((_, Some(role))) => SessionCheck::Valid { admin: role == crate::accounts::Role::Admin },
                Ok((_, None)) => SessionCheck::Invalid("the account no longer exists"),
                Err(e) => SessionCheck::Unavailable(format!("session store unavailable: {e}")),
            };
        }
        match coalesced(&self.reading, &key, self.epochs.current(&key)).await {
            Ok(e) if e.user == sess.uep && e.global == sess.gep => {}
            Ok(_) => return SessionCheck::Invalid("session was revoked"),
            Err(e) => return SessionCheck::Unavailable(format!("session store unavailable: {e}")),
        }
        match sess.src {
            SessionSource::Local => return self.validate_local(&key).await,
            // a cookie that says "directory" is never given a local account's role
            SessionSource::Directory if crate::accounts::is_reserved(&key) => return SessionCheck::Invalid("the name is reserved for the local administrator"),
            SessionSource::Directory => {}
        }
        match &self.ldap {
            LdapMethod::Off => return SessionCheck::Invalid("LDAP login is switched off"),
            // no service account, so nothing can be looked up again: the session lasts until
            // it expires or is revoked, and nobody from the directory is an administrator
            LdapMethod::Direct(_) => return SessionCheck::Valid { admin: false },
            LdapMethod::Search => {}
        }
        if self.policy.is_open() {
            return SessionCheck::Valid { admin: false };
        }
        let now = (self.clock)();
        let cached = self.cache.lock().unwrap().get(&key).copied();
        if let Some((at, d)) = cached
            && now.saturating_sub(at) < self.recheck_secs
        {
            return if d.allowed { SessionCheck::Valid { admin: d.admin } } else { SessionCheck::Invalid("no longer authorized") };
        }
        match self.recheck(&sess.uid).await {
            Ok(d) => {
                self.remember(key, now, d);
                if d.allowed {
                    SessionCheck::Valid { admin: d.admin }
                } else {
                    tracing::info!(uid = %sess.uid, "session ended: no longer in the allowed users/group");
                    SessionCheck::Invalid("no longer authorized")
                }
            }
            Err(e) => {
                // grace: keep a recent positive answer for one more interval while the directory is down
                if let Some((at, d)) = cached
                    && d.allowed
                    && now.saturating_sub(at) < self.recheck_secs.saturating_mul(2)
                {
                    tracing::warn!(uid = %sess.uid, error = %e, "membership re-check failed; using the previous result");
                    return SessionCheck::Valid { admin: d.admin };
                }
                SessionCheck::Unavailable(format!("cannot re-check access right now: {e}"))
            }
        }
    }

    /// Keep a membership decision, within [`DECISION_CACHE_MAX`] entries: when full, answers
    /// past their grace time (twice the re-check interval) go first, then the oldest.
    fn remember(&self, key: String, at: u64, d: Decision) {
        let mut c = self.cache.lock().unwrap();
        if c.len() >= DECISION_CACHE_MAX && !c.contains_key(&key) {
            let keep = self.recheck_secs.saturating_mul(2);
            c.retain(|_, (t, _)| at.saturating_sub(*t) < keep);
            while c.len() >= DECISION_CACHE_MAX {
                let Some(oldest) = c.iter().min_by_key(|(_, (t, _))| *t).map(|(k, _)| k.clone()) else { break };
                c.remove(&oldest);
            }
        }
        c.insert(key, (at, d));
    }

    /// A local account's session: the account must still exist, and its role is the one in
    /// the table now. (A change of the role or the password, and a removal, also raise the
    /// account's epoch, which the caller has already compared.)
    async fn validate_local(&self, key: &str) -> SessionCheck {
        let Some(pool) = &self.local else {
            return SessionCheck::Invalid("local accounts are switched off");
        };
        match crate::accounts::find(pool, key).await {
            Ok(Some(acc)) => SessionCheck::Valid { admin: acc.account.role == crate::accounts::Role::Admin },
            Ok(None) => SessionCheck::Invalid("the account no longer exists"),
            Err(e) => SessionCheck::Unavailable(format!("cannot read the local accounts: {e}")),
        }
    }

    async fn recheck(&self, uid: &str) -> AppResult<Decision> {
        if self.policy.uses_groups() {
            // one service-account connection for the search and the group checks, as at login
            let dir = self.directory.scope();
            let result = match dir.find_user(uid).await {
                Ok(Some(u)) => authorize(&self.policy, dir.as_ref(), &u).await,
                Ok(None) => Ok(Decision { allowed: false, admin: false }),
                Err(e) => Err(e),
            };
            dir.close().await;
            result
        } else {
            // allow-list / admin list only: no directory call needed
            let u = crate::ldap::UserEntry { dn: String::new(), uid: uid.to_string() };
            authorize(&self.policy, self.directory.as_ref(), &u).await
        }
    }

    /// End every session of `uid`.
    pub async fn revoke_user(&self, uid: &str) -> AppResult<i64> {
        let key = uid.trim().to_ascii_lowercase();
        if !valid_uid(&key) {
            return Err(AppError::BadRequest("invalid uid".into()));
        }
        let e = self.epochs.bump_user(&key).await?;
        self.cache.lock().unwrap().remove(&key);
        tracing::info!(uid = %key, epoch = e, "sessions revoked for user");
        Ok(e)
    }

    /// End every session of every user.
    pub async fn revoke_all(&self) -> AppResult<i64> {
        let e = self.epochs.bump_global().await?;
        self.cache.lock().unwrap().clear();
        tracing::info!(epoch = e, "all sessions revoked");
        Ok(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_tampering_and_wrong_secret() {
        let tok = encode("secret", &new_session("alex"));
        assert!(decode("other", &tok).is_err());
        let (p, s) = tok.split_once('.').unwrap();
        assert!(decode("secret", &format!("{p}.xxxx{s}")).is_err());
        assert!(decode("secret", "not-a-token").is_err());
    }

    #[test]
    fn rejects_expired() {
        let mut s = new_session("alex");
        s.exp = now() - 1;
        assert!(decode("secret", &encode("secret", &s)).is_err());
    }

    #[test]
    fn uid_rules() {
        assert!(valid_uid("alex"));
        assert!(valid_uid("lxc-root"));
        assert!(!valid_uid(""));
        assert!(!valid_uid("uid=alex,ou=users"));
        assert!(!valid_uid("alex)(uid=*"));
    }

    // ----- client address ------------------------------------------------------------------

    fn hdrs(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.append(axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(), v.parse().unwrap());
        }
        h
    }

    fn ip(s: &str) -> Option<IpAddr> {
        Some(s.parse().unwrap())
    }

    fn nets(v: &[&str]) -> Vec<IpNet> {
        v.iter().map(|s| IpNet::parse(s).unwrap()).collect()
    }

    #[test]
    fn trusted_proxy_header_is_used() {
        let h = hdrs(&[("x-forwarded-for", "192.168.1.20"), ("x-forwarded-proto", "https")]);
        let c = ClientAddr::derive(ip("127.0.0.1"), &h, &nets(&["127.0.0.1"]));
        assert_eq!(c.ip, ip("192.168.1.20"));
        assert!(c.https && c.via_trusted_proxy);
        // v4-mapped peer on a dual-stack socket is still recognised
        let c = ClientAddr::derive(ip("::ffff:127.0.0.1"), &h, &nets(&["127.0.0.1"]));
        assert_eq!(c.ip, ip("192.168.1.20"));
    }

    #[test]
    fn multiple_hops_take_rightmost_untrusted() {
        let trusted = nets(&["127.0.0.1", "10.0.0.0/8"]);
        // client forged "1.1.1.1"; real client 192.168.1.20; then an inner trusted proxy 10.0.0.5
        let h = hdrs(&[("x-forwarded-for", "1.1.1.1, 192.168.1.20"), ("x-forwarded-for", "10.0.0.5")]);
        let c = ClientAddr::derive(ip("127.0.0.1"), &h, &trusted);
        assert_eq!(c.ip, ip("192.168.1.20"));
        // all hops trusted: left-most
        let h = hdrs(&[("x-forwarded-for", "10.0.0.9, 10.0.0.5")]);
        assert_eq!(ClientAddr::derive(ip("127.0.0.1"), &h, &trusted).ip, ip("10.0.0.9"));
        // garbage stops at the last trusted hop
        let h = hdrs(&[("x-forwarded-for", "1.1.1.1, nonsense, 10.0.0.5")]);
        assert_eq!(ClientAddr::derive(ip("127.0.0.1"), &h, &trusted).ip, ip("10.0.0.5"));
        // ports and brackets
        let h = hdrs(&[("x-forwarded-for", "[2001:db8::1]:4711")]);
        assert_eq!(ClientAddr::derive(ip("127.0.0.1"), &h, &trusted).ip, ip("2001:db8::1"));
        // no header from a trusted proxy: the proxy itself
        assert_eq!(ClientAddr::derive(ip("127.0.0.1"), &HeaderMap::new(), &trusted).ip, ip("127.0.0.1"));
        // proto: right-most value wins
        let h = hdrs(&[("x-forwarded-proto", "https, http")]);
        assert!(!ClientAddr::derive(ip("127.0.0.1"), &h, &trusted).https);
    }

    #[test]
    fn origin_checks() {
        let o = Some("https://recipes.example");
        assert!(origin_ok(&HeaderMap::new(), None));
        assert!(origin_ok(&hdrs(&[("origin", "https://recipes.example")]), o));
        assert!(!origin_ok(&hdrs(&[("origin", "https://evil.example")]), o));
        assert!(!origin_ok(&hdrs(&[("origin", "null")]), o));
        assert!(!origin_ok(&hdrs(&[("origin", "http://recipes.example")]), o), "scheme matters");
        assert!(origin_ok(&hdrs(&[("referer", "https://recipes.example/#/new")]), o));
        assert!(!origin_ok(&hdrs(&[("referer", "https://recipes.example.evil.example/")]), o));
        assert!(!origin_ok(&HeaderMap::new(), o), "neither header: refused");
        assert!(!origin_foreign(&HeaderMap::new(), o), "login without headers is allowed");
        assert!(origin_foreign(&hdrs(&[("origin", "https://evil.example")]), o));
        assert!(!origin_foreign(&hdrs(&[("origin", "https://evil.example")]), None));
    }

    // ----- epochs and re-check ----------------------------------------------------------------

    use crate::ldap::fake::FakeDirectory;
    use std::sync::atomic::{AtomicU64, Ordering};

    const G: &str = "cn=recipes,ou=groups,dc=example,dc=org";

    fn state(policy: AuthzPolicy) -> (Arc<FakeDirectory>, Arc<MemEpochStore>, Arc<AtomicU64>, AuthState) {
        let dir = Arc::new(FakeDirectory::new());
        dir.add_user("alex", "pw");
        dir.add_user("sam", "pw");
        dir.add_member(G, "alex");
        dir.add_member(G, "sam");
        let store = Arc::new(MemEpochStore::new(77));
        let clock = Arc::new(AtomicU64::new(1_000));
        let c2 = clock.clone();
        let st = AuthState::with_parts(policy, 900, dir.clone(), store.clone()).with_clock(move || c2.load(Ordering::SeqCst));
        (dir, store, clock, st)
    }

    #[test]
    fn the_decision_cache_is_bounded() {
        let st = AuthState::with_parts(AuthzPolicy::default(), 100_000, Arc::new(FakeDirectory::new()), Arc::new(MemEpochStore::new(1)));
        let yes = Decision { allowed: true, admin: false };
        // old answers (past the grace time, twice the interval) go first when the cache is full
        st.remember("stale".into(), 0, yes);
        for i in 0..DECISION_CACHE_MAX {
            st.remember(format!("u{i}"), 300_000 + i as u64, yes);
        }
        let c = st.cache.lock().unwrap();
        assert_eq!(c.len(), DECISION_CACHE_MAX);
        assert!(!c.contains_key("stale"));
        drop(c);
        // then the oldest
        st.remember("new".into(), 310_000, yes);
        let c = st.cache.lock().unwrap();
        assert_eq!(c.len(), DECISION_CACHE_MAX);
        assert!(c.contains_key("new") && !c.contains_key("u0"));
    }

    #[tokio::test]
    async fn concurrent_epoch_reads_share_one_read_and_the_next_request_reads_again() {
        let map: InFlight<i64> = Mutex::new(HashMap::new());
        let counter = AtomicU64::new(0);
        let calls = &counter;
        let read = move || async move {
            calls.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            Ok::<i64, AppError>(7)
        };
        let all = tokio::join!(coalesced(&map, "k", read()), coalesced(&map, "k", read()), coalesced(&map, "k", read()), coalesced(&map, "k", read()));
        assert_eq!(all, (Ok(7), Ok(7), Ok(7), Ok(7)));
        assert_eq!(calls.load(Ordering::SeqCst), 1, "one read for the burst");
        assert!(map.lock().unwrap().is_empty(), "nothing is kept after the read");
        assert_eq!(coalesced(&map, "k", read()).await, Ok(7));
        assert_eq!(calls.load(Ordering::SeqCst), 2, "a later request reads again");
    }

    async fn session_for(st: &AuthState, uid: &str) -> Session {
        let o = st.login(uid, "pw").await.unwrap();
        new_session_from(&o)
    }

    /// A login and a membership re-check each go through one directory scope (one service
    /// connection) and close it, also when they fail.
    #[tokio::test]
    async fn a_login_and_a_recheck_use_one_scope_each_and_close_it() {
        let policy = AuthzPolicy { allowed_group: Some(G.into()), ..Default::default() };
        let (dir, _store, clock, st) = state(policy);
        let sess = session_for(&st, "sam").await;
        assert_eq!(dir.scopes(), (1, 1));
        assert!(matches!(st.login("sam", "nope").await, Err(AppError::Unauthorized(_))));
        assert_eq!(dir.scopes(), (2, 2));
        clock.fetch_add(901, Ordering::SeqCst);
        assert_eq!(st.validate(&sess).await, SessionCheck::Valid { admin: false });
        assert_eq!(dir.scopes(), (3, 3));
        dir.down.store(true, Ordering::SeqCst);
        assert!(matches!(st.login("sam", "pw").await, Err(AppError::Internal(_))));
        assert_eq!(dir.scopes(), (4, 4));
        clock.fetch_add(10_000, Ordering::SeqCst);
        assert!(matches!(st.validate(&sess).await, SessionCheck::Unavailable(_)));
        assert_eq!(dir.scopes(), (5, 5));
    }

    #[test]
    fn a_cookie_from_before_local_accounts_is_a_directory_session() {
        let mut v = serde_json::to_value(new_session("alex")).unwrap();
        assert_eq!(v["src"], "directory");
        v.as_object_mut().unwrap().remove("src");
        let old: Session = serde_json::from_value(v).unwrap();
        assert_eq!(old.src, SessionSource::Directory);
        let local = new_session_of("alice", Epochs { user: 0, global: 1 }, true, SessionSource::Local);
        assert_eq!(serde_json::to_value(&local).unwrap()["src"], "local");
    }

    #[test]
    fn the_session_secret_is_made_once_and_kept_private() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        assert_eq!(read_session_secret(&data).unwrap(), None, "nothing is created by reading");
        assert!(!data.exists());
        let first = ensure_session_secret(&data).unwrap();
        assert_eq!(first.len(), 64);
        assert!(first.chars().all(|c| c.is_ascii_hexdigit()));
        let path = session_secret_path(&data);
        assert_eq!(path, data.join("secrets/session-secret"));
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(path.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(ensure_session_secret(&data).unwrap(), first, "reused, not made again");
        assert_eq!(read_session_secret(&data).unwrap().as_deref(), Some(first.as_str()));
        let names: Vec<_> = std::fs::read_dir(path.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names.len(), 1, "no temporary file is left: {names:?}");
        // another data directory gets another secret
        assert_ne!(ensure_session_secret(&tmp.path().join("other")).unwrap(), first);
        // a file cut short is replaced by a usable one
        std::fs::write(&path, "").unwrap();
        let again = ensure_session_secret(&data).unwrap();
        assert_eq!(again.len(), 64);
        assert_ne!(again, first);
    }

    #[tokio::test]
    async fn direct_bind_users_are_users_and_are_not_checked_again() {
        let (dir, _s, clock, st) = state(AuthzPolicy { admin_users: vec!["alex".into()], allowed_users: vec!["alex".into()], ..Default::default() });
        let st = st.with_ldap(LdapMethod::Direct("uid={name},ou=users,dc=example,dc=org".into()));
        let k = session_for(&st, "alex").await;
        assert!(!k.admin, "nobody from the directory is an administrator with the simple method");
        assert_eq!(k.src, SessionSource::Directory);
        assert_eq!(dir.searches(), 0, "no service account search");
        // the allow list belongs to the advanced method: everyone the directory accepts is a user
        assert!(st.login("sam", "pw").await.is_ok());
        let calls = dir.calls();
        dir.down.store(true, Ordering::SeqCst);
        clock.fetch_add(100_000, Ordering::SeqCst);
        assert_eq!(st.validate(&k).await, SessionCheck::Valid { admin: false }, "no periodic re-check");
        assert_eq!(dir.calls(), calls);
    }

    #[tokio::test]
    async fn the_reserved_name_and_a_switched_off_directory() {
        let (dir, _s, _c, st) = state(AuthzPolicy { admin_users: vec!["admin".into()], ..Default::default() });
        dir.add_user("admin", "pw");
        let calls = dir.calls();
        assert!(matches!(st.login("admin", "pw").await, Err(AppError::Unauthorized(_))), "a directory user named admin can never log in");
        assert!(matches!(st.login(" Admin ", "pw").await, Err(AppError::Unauthorized(_))));
        assert_eq!(dir.calls(), calls, "the name is never sent to the directory");
        // a forged or old directory session under that name is not accepted either
        let forged = new_session_with("admin", Epochs { user: 0, global: 77 }, true);
        assert!(matches!(st.validate(&forged).await, SessionCheck::Invalid(_)));
        // a local session where local accounts are off
        let local = new_session_of("alex", Epochs { user: 0, global: 77 }, true, SessionSource::Local);
        assert!(matches!(st.validate(&local).await, SessionCheck::Invalid(_)));
        // LDAP switched off: nobody from the directory logs in, and open sessions end
        let k = session_for(&st, "alex").await;
        let st = st.with_ldap(LdapMethod::Off);
        assert!(matches!(st.login("alex", "pw").await, Err(AppError::Unauthorized(_))));
        assert!(matches!(st.validate(&k).await, SessionCheck::Invalid(_)));
    }

    #[tokio::test]
    async fn store_down_is_unavailable_not_valid() {
        let (_d, store, _c, st) = state(AuthzPolicy::default());
        let k = session_for(&st, "alex").await;
        store.down.store(true, Ordering::SeqCst);
        assert!(matches!(st.validate(&k).await, SessionCheck::Unavailable(_)));
    }

    #[tokio::test]
    async fn directory_outage_grace_then_unavailable() {
        let (dir, _s, clock, st) = state(AuthzPolicy { allowed_group: Some(G.into()), ..Default::default() });
        let k = session_for(&st, "alex").await;
        dir.down.store(true, Ordering::SeqCst);
        clock.fetch_add(1000, Ordering::SeqCst);
        assert_eq!(st.validate(&k).await, SessionCheck::Valid { admin: false }, "grace within 2x interval");
        clock.fetch_add(1000, Ordering::SeqCst);
        assert!(matches!(st.validate(&k).await, SessionCheck::Unavailable(_)));
    }

    #[tokio::test]
    async fn allow_list_recheck_needs_no_directory() {
        let (dir, _s, clock, mut st) = state(AuthzPolicy { allowed_users: vec!["alex".into()], admin_users: vec!["alex".into()], ..Default::default() });
        let k = session_for(&st, "alex").await;
        assert!(k.admin);
        assert!(matches!(st.login("sam", "pw").await, Err(AppError::Forbidden(_))));
        let calls = dir.calls();
        clock.fetch_add(5000, Ordering::SeqCst);
        assert_eq!(st.validate(&k).await, SessionCheck::Valid { admin: true });
        assert_eq!(dir.calls(), calls);
        // owner edits the allow-list and restarts: the old cookie stops working at the next check
        st.policy.allowed_users.clear();
        st.policy.admin_users.clear();
        st.policy.allowed_users.push("sam".into());
        clock.fetch_add(5000, Ordering::SeqCst);
        assert!(matches!(st.validate(&k).await, SessionCheck::Invalid(_)));
    }
}


#[cfg(test)]
mod login_rate_tests {
    use super::*;

    /// One attempt from `addr` for `uid` at `now`, from an address the name has not logged in from.
    fn hit(m: &mut FixedWindow, now: u64, addr: &str, uid: &str) -> bool {
        login_rate_hit(m, now, addr, uid, false).is_ok()
    }

    #[test]
    fn per_user_and_per_address_limits() {
        let mut m = login_limiter();
        for _ in 0..8 {
            assert!(hit(&mut m, 1000, "192.0.2.1", "alice"));
        }
        assert!(!hit(&mut m, 1000, "192.0.2.1", "alice"), "9th attempt for alice");
        assert!(hit(&mut m, 1000, "192.0.2.1", "bob"), "bob from the same address is not locked out by alice's bucket");
        assert!(hit(&mut m, 1000, "192.0.2.2", "alice"), "alice from another address");
        // spraying usernames from one routable address hits the per-address limit
        let mut m = login_limiter();
        let ok = (0..40).filter(|i| hit(&mut m, 1000, "192.0.2.9", &format!("u{i}"))).count();
        assert_eq!(ok, LOGIN_RATE_MAX_PER_ADDR as usize);
        // the window is over once its length has passed, not a second later
        assert!(!hit(&mut m, 1000 + LOGIN_RATE_WINDOW_SECS - 1, "192.0.2.9", "u98"));
        assert!(hit(&mut m, 1000 + LOGIN_RATE_WINDOW_SECS, "192.0.2.9", "u99"));
    }

    #[test]
    fn a_shared_loopback_address_never_locks_out_other_usernames() {
        let mut m = login_limiter();
        for i in 0..100 {
            hit(&mut m, 1000, "127.0.0.1", &format!("guess{i}"));
        }
        assert!(hit(&mut m, 1000, "127.0.0.1", "alex"), "behind an unconfigured same-host proxy");
        assert!(hit(&mut m, 1000, "::1", "alex"));
        assert!(hit(&mut m, 1000, "unknown", "alex"));
        for _ in 0..8 {
            hit(&mut m, 1000, "127.0.0.1", "victim");
        }
        assert!(!hit(&mut m, 1000, "127.0.0.1", "victim"), "the per-username limit still applies");
        assert!(is_shared_client_key("::ffff:127.0.0.1") && !is_shared_client_key("192.0.2.1"));
        assert!(is_shared_client_key(&login_addr_key("::1")) && is_shared_client_key(&login_addr_key("::ffff:127.0.0.1")));
    }

    #[test]
    fn address_keys_are_ipv4_exact_and_ipv6_by_64() {
        assert_eq!(login_addr_key("192.0.2.7"), "192.0.2.7");
        assert_eq!(login_addr_key("::ffff:192.0.2.7"), "192.0.2.7", "an IPv4-mapped address is its IPv4 address");
        assert_eq!(login_addr_key("2001:db8:1:2:aaaa:bbbb:cccc:dddd"), "2001:db8:1:2::/64");
        assert_eq!(login_addr_key("2001:db8:1:2::1"), login_addr_key("2001:db8:1:2:ffff::9"));
        assert_ne!(login_addr_key("2001:db8:1:2::1"), login_addr_key("2001:db8:1:3::1"));
        assert_eq!(login_addr_key("::1"), "::1");
        assert_eq!(login_addr_key("unknown"), "unknown");
        assert_eq!(login_addr_key(&"x".repeat(200)).len(), 64);
    }

    #[test]
    fn fresh_ipv6_addresses_in_one_64_share_the_limits() {
        let mut m = login_limiter();
        // a new address of the same /64 for every attempt
        let ok = (0..20).filter(|i| hit(&mut m, 1000, &format!("2001:db8:1:2::{:x}", i + 1), "alice")).count();
        assert_eq!(ok, LOGIN_RATE_MAX_PER_USER as usize);
        assert!(hit(&mut m, 1000, "2001:db8:1:3::1", "alice"), "another /64 is another address");
        // spraying names from fresh addresses of one /64 meets the per-address limit
        let mut m = login_limiter();
        let ok = (0..40).filter(|i| hit(&mut m, 1000, &format!("2001:db8:9:9::{:x}", i + 1), &format!("u{i}"))).count();
        assert_eq!(ok, LOGIN_RATE_MAX_PER_ADDR as usize);
    }

    #[test]
    fn a_name_is_limited_across_addresses() {
        let mut m = login_limiter();
        let ok = (0..30).filter(|i| hit(&mut m, 1000, &format!("198.51.100.{i}"), "admin")).count();
        assert_eq!(ok, LOGIN_RATE_MAX_PER_NAME as usize, "20 from many addresses, then the name is refused");
        let retry = login_rate_hit(&mut m, 1000 + 60, "203.0.113.1", "admin", false).unwrap_err();
        assert_eq!(retry, LOGIN_RATE_NAME_WINDOW_SECS - 60, "Retry-After is the time until the window ends");
        assert!(retry <= LOGIN_RATE_NAME_WINDOW_SECS);
        // another name is not touched, and the window ends
        assert!(hit(&mut m, 1000, "203.0.113.1", "bob"));
        assert!(hit(&mut m, 1000 + LOGIN_RATE_NAME_WINDOW_SECS + 1, "203.0.113.2", "admin"));
    }

    #[test]
    fn a_known_address_is_spared_by_the_name_limit_and_not_counted_in_it() {
        let mut m = login_limiter();
        for i in 0..LOGIN_RATE_MAX_PER_NAME {
            assert!(hit(&mut m, 1000, &format!("198.51.100.{i}"), "admin"));
        }
        assert!(!hit(&mut m, 1000, "198.51.100.200", "admin"), "the name is full for unknown addresses");
        assert!(login_rate_hit(&mut m, 1000, "192.0.2.50", "admin", true).is_ok(), "the owner's known address still gets in");
        // a known address counts only in its own buckets, never in the name's
        let mut m = login_limiter();
        for _ in 0..LOGIN_RATE_MAX_PER_USER {
            assert!(login_rate_hit(&mut m, 1000, "192.0.2.50", "admin", true).is_ok());
        }
        assert!(login_rate_hit(&mut m, 1000, "192.0.2.50", "admin", true).is_err(), "the 8 per address + name still hold for a known address");
        assert_eq!(m.count(1000, "name:admin"), 0, "nothing was counted against the name");
    }

    #[test]
    fn a_refused_address_does_not_lock_the_name_elsewhere() {
        let mut m = login_limiter();
        for _ in 0..50 {
            hit(&mut m, 1000, "198.51.100.1", "alice");
        }
        assert_eq!(m.count(1000, "name:alice"), LOGIN_RATE_MAX_PER_USER, "only the attempts the address let through count against the name");
        assert!(hit(&mut m, 1000, "198.51.100.2", "alice"), "alice from another address");
        // an attempt the address bucket refused is not counted per address + name
        let mut m = login_limiter();
        for i in 0..LOGIN_RATE_MAX_PER_ADDR {
            hit(&mut m, 1000, "198.51.100.3", &format!("u{i}"));
        }
        assert!(!hit(&mut m, 1000, "198.51.100.3", "carol"));
        assert_eq!(m.count(1000, "user:198.51.100.3|carol"), 0);
    }

    #[test]
    fn the_map_stays_bounded() {
        let mut m = login_limiter();
        // fresh /64s and fresh names: every attempt makes three keys (enough to fill the map)
        for i in 0..(LOGIN_RATE_MAX_ENTRIES as u32 / 3 + 200) {
            let _ = hit(&mut m, 1000, &format!("2001:db8:{:x}:{:x}::1", i >> 16, i & 0xffff), &format!("n{i}"));
            assert!(m.len() <= LOGIN_RATE_MAX_ENTRIES);
        }
        assert_eq!(m.len(), LOGIN_RATE_MAX_ENTRIES);
        // the entries below their limit made room: a name at its limit is kept
        let mut m = login_limiter();
        for i in 0..LOGIN_RATE_MAX_PER_NAME {
            hit(&mut m, 1000, &format!("198.51.100.{i}"), "admin");
        }
        for i in 0..(LOGIN_RATE_MAX_ENTRIES as u32 / 3 + 200) {
            let _ = hit(&mut m, 1001, &format!("10.{}.{}.{}", i >> 16, (i >> 8) & 0xff, i & 0xff), &format!("x{i}"));
        }
        assert!(m.len() <= LOGIN_RATE_MAX_ENTRIES);
        assert!(!hit(&mut m, 1002, "203.0.113.9", "admin"), "a name at its limit is never dropped to make room");
    }

    #[test]
    fn the_refusal_names_the_wait_and_not_the_limit() {
        assert_eq!(LoginRefused { retry_after: 1 }.message(), "too many login attempts; try again in 1 minute");
        assert_eq!(LoginRefused { retry_after: 61 }.message(), "too many login attempts; try again in 2 minutes");
        let r = axum::response::IntoResponse::into_response(LoginRefused { retry_after: 120 });
        assert_eq!(r.status(), axum::http::StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(r.headers()[header::RETRY_AFTER], "120");
    }

    #[test]
    fn proxy_warning_when_loopback_or_public_origin_without_trusted_proxies() {
        let mut cfg = Config::for_tests("postgres://unused");
        cfg.bind = "127.0.0.1:8080".into();
        assert_eq!(proxy_warnings(&cfg).len(), 1);
        cfg.bind = "0.0.0.0:8080".into();
        assert!(proxy_warnings(&cfg).is_empty());
        cfg.security.public_origin = Some("https://recipes.example".into());
        assert_eq!(proxy_warnings(&cfg).len(), 1);
        cfg.security.trusted_proxies = vec![IpNet::parse("127.0.0.1").unwrap()];
        assert!(proxy_warnings(&cfg).is_empty());
    }
}
