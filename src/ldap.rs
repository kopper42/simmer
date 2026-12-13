//! Read-only LDAP authentication and authorization (StartTLS, pinned CA). There are two
//! methods ([`LdapMethod`], docs/LOGIN.md):
//!
//! * Simple (direct bind): the name typed at login is put into a name pattern
//!   (`uid={name},ou=users,dc=example,dc=org`, or `{name}@example.org`) and the server binds
//!   as that. No service account, no search, no groups: everyone the directory accepts is a
//!   user, nobody is an administrator, and an open session is not checked again.
//! * Advanced (search, then bind), used when the service account is configured: bind as the
//!   service account, search the users base for the uid, then bind as that user's DN with the
//!   submitted password.
//!
//! Authorization is a separate step ([`authorize`]): an optional allow-list
//! (`LDAP_ALLOWED_USERS`) and/or group (`LDAP_ALLOWED_GROUP`), plus optional admin
//! list/group. Group membership is a read-only base-scope search on the group entry
//! with `(|(memberUid=<uid>)(member=<dn>)(uniqueMember=<dn>))`, so posixGroup and
//! groupOfNames/groupOfUniqueNames all work. The directory is never written.
//!
//! The directory is reached through the [`Directory`] trait so the policy logic can be
//! tested with [`fake::FakeDirectory`]; [`LdapDirectory`] is the real implementation.

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::time::Duration;

use ldap3::{LdapConnAsync, LdapConnSettings, Scope, SearchEntry};
use native_tls::{Certificate, TlsConnector};

use crate::auth::valid_uid;
use crate::config::Config;
use crate::error::{AppError, AppResult};

pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A user entry found by the service-bind search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserEntry {
    pub dn: String,
    /// The uid as stored in the directory (falls back to the submitted uid).
    pub uid: String,
}

/// The read-only directory operations the server needs.
pub trait Directory: Send + Sync {
    /// Service-bind search for a login-eligible user. `Ok(None)` = no such user.
    fn find_user<'a>(&'a self, uid: &'a str) -> BoxFut<'a, AppResult<Option<UserEntry>>>;
    /// Bind as `dn` with `password`. `Ok(false)` = wrong credentials; `Err` = infrastructure.
    fn verify_password<'a>(&'a self, dn: &'a str, password: &'a str) -> BoxFut<'a, AppResult<bool>>;
    /// Is the user a member of the group entry `group_dn`?
    fn is_member<'a>(&'a self, group_dn: &'a str, user: &'a UserEntry) -> BoxFut<'a, AppResult<bool>>;
    /// This directory for one login or one membership re-check. The service account's
    /// operations made through the scope (`find_user`, `is_member`) share one connection,
    /// opened and bound on first use; `verify_password` always binds on a connection of its
    /// own, so the shared one is never bound as a user. The scope is used by one task, is
    /// never shared between two logins, and its connection ends with [`Directory::close`]
    /// (or when the scope is dropped). After a failed operation the shared connection is
    /// dropped, never reused.
    fn scope(&self) -> Box<dyn Directory + '_>;
    /// End what a scope holds (unbind its connection). Nothing for a directory that holds nothing.
    fn close(&self) -> BoxFut<'_, ()> {
        Box::pin(async {})
    }
}

/// A borrowed directory is a directory (a scope of a directory that holds no connection is
/// the directory itself).
impl<T: Directory + ?Sized> Directory for &T {
    fn find_user<'a>(&'a self, uid: &'a str) -> BoxFut<'a, AppResult<Option<UserEntry>>> {
        (**self).find_user(uid)
    }
    fn verify_password<'a>(&'a self, dn: &'a str, password: &'a str) -> BoxFut<'a, AppResult<bool>> {
        (**self).verify_password(dn, password)
    }
    fn is_member<'a>(&'a self, group_dn: &'a str, user: &'a UserEntry) -> BoxFut<'a, AppResult<bool>> {
        (**self).is_member(group_dn, user)
    }
    fn scope(&self) -> Box<dyn Directory + '_> {
        (**self).scope()
    }
    fn close(&self) -> BoxFut<'_, ()> {
        (**self).close()
    }
}

/// The login methods the directory offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LdapMethod {
    /// No LDAP login.
    Off,
    /// Simple: bind directly as the name pattern with the name filled in.
    Direct(String),
    /// Advanced: the service account searches for the user, then the server binds as the user.
    Search,
}

/// Placeholder of the name in `auth.ldap.name_pattern`.
pub const NAME_PLACEHOLDER: &str = "{name}";

impl LdapMethod {
    /// The method these settings ask for. The service account wins over the name pattern.
    pub fn from_config(cfg: &Config) -> Self {
        if cfg.ldap_url.trim().is_empty() {
            LdapMethod::Off
        } else if cfg.ldap_bind_password.as_deref().is_some_and(|p| !p.is_empty()) {
            LdapMethod::Search
        } else if !cfg.ldap_name_pattern.trim().is_empty() {
            LdapMethod::Direct(cfg.ldap_name_pattern.trim().to_string())
        } else {
            LdapMethod::Off
        }
    }

    pub fn is_on(&self) -> bool {
        *self != LdapMethod::Off
    }

    /// `off`, `simple` or `advanced`.
    pub fn name(&self) -> &'static str {
        match self {
            LdapMethod::Off => "off",
            LdapMethod::Direct(_) => "simple",
            LdapMethod::Search => "advanced",
        }
    }
}

/// Why `pattern` cannot be used as `auth.ldap.name_pattern`, if it cannot.
pub fn check_name_pattern(pattern: &str) -> Result<(), String> {
    let p = pattern.trim();
    if p.matches(NAME_PLACEHOLDER).count() != 1 {
        return Err(format!("it must contain {NAME_PLACEHOLDER} exactly once, for example uid={NAME_PLACEHOLDER},ou=users,dc=example,dc=org or {NAME_PLACEHOLDER}@example.org"));
    }
    if p.chars().any(|c| c.is_control()) {
        return Err("it contains a control character".into());
    }
    Ok(())
}

/// RFC 4514 escaping of an attribute value inside a distinguished name: `" + , ; < > = \` and
/// NUL anywhere, `#` or a space at the start, a space at the end.
pub fn escape_dn_value(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let last = s.chars().count().saturating_sub(1);
    for (i, c) in s.chars().enumerate() {
        match c {
            '"' | '+' | ',' | ';' | '<' | '>' | '\\' | '=' => {
                out.push('\\');
                out.push(c);
            }
            '\0' => out.push_str("\\00"),
            '#' | ' ' if i == 0 => {
                out.push('\\');
                out.push(c);
            }
            ' ' if i == last => out.push_str("\\ "),
            _ => out.push(c),
        }
    }
    out
}

/// What the server binds as for `name` under the name pattern. In a pattern that is a
/// distinguished name (it contains `=`) the name is escaped as a DN attribute value, so it
/// can never add a component or leave its own; in any other pattern (`{name}@example.org`)
/// it is put in as it is, which is safe because a name has passed
/// [`crate::auth::valid_uid`] (letters, digits, dot, underscore, hyphen).
pub fn bind_name(pattern: &str, name: &str) -> String {
    let value = if pattern.contains('=') { escape_dn_value(name) } else { name.to_string() };
    pattern.replace(NAME_PLACEHOLDER, &value)
}

/// RFC 4515 escaping of a filter assertion value. Every byte outside printable ASCII,
/// and `( ) * \`, is written as `\xx`.
pub fn escape_filter(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'(' | b')' | b'*' | b'\\' | 0x00..=0x1f | 0x7f..=0xff => out.push_str(&format!("\\{b:02x}")),
            _ => out.push(b as char),
        }
    }
    out
}

/// The user search filter with `%s` replaced by the escaped uid.
pub fn user_filter(template: &str, uid: &str) -> String {
    template.replace("%s", &escape_filter(uid))
}

/// Base-scope filter that matches a group entry listing the user by uid or DN.
pub fn group_filter(user: &UserEntry) -> String {
    let uid = escape_filter(&user.uid);
    let dn = escape_filter(&user.dn);
    format!("(|(memberUid={uid})(member={dn})(uniqueMember={dn}))")
}

/// Who may log in, and who is an admin.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuthzPolicy {
    pub allowed_group: Option<String>,
    /// lowercase uids
    pub allowed_users: Vec<String>,
    pub admin_group: Option<String>,
    /// lowercase uids
    pub admin_users: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decision {
    pub allowed: bool,
    pub admin: bool,
}

impl AuthzPolicy {
    pub fn from_config(cfg: &Config) -> Self {
        let s = &cfg.security;
        Self {
            allowed_group: s.ldap_allowed_group.clone(),
            allowed_users: s.ldap_allowed_users.clone(),
            admin_group: s.ldap_admin_group.clone(),
            admin_users: s.admin_users.clone(),
        }
    }

    /// True when login is restricted beyond "any account the user search finds".
    pub fn restricts(&self) -> bool {
        self.allowed_group.is_some() || !self.allowed_users.is_empty()
    }

    /// True when deciding needs a directory lookup (a group is configured).
    pub fn uses_groups(&self) -> bool {
        self.allowed_group.is_some() || self.admin_group.is_some()
    }

    /// True when there is nothing to check at all (the historical behaviour).
    pub fn is_open(&self) -> bool {
        !self.restricts() && self.admin_group.is_none() && self.admin_users.is_empty()
    }
}

/// Decide whether an authenticated user may use the server, and whether they are an admin.
///
/// Rules: admins are always allowed. If neither an allowed group nor an allow-list is
/// configured, everyone the user search finds is allowed. Otherwise the user must be in
/// the allow-list OR the allowed group (union). Group lookups are skipped when the
/// answer is already known.
pub async fn authorize(policy: &AuthzPolicy, dir: &dyn Directory, user: &UserEntry) -> AppResult<Decision> {
    let uid = user.uid.to_ascii_lowercase();
    let mut admin = policy.admin_users.contains(&uid);
    if !admin && let Some(g) = &policy.admin_group {
        admin = dir.is_member(g, user).await?;
    }
    let mut allowed = admin || !policy.restricts() || policy.allowed_users.contains(&uid);
    if !allowed && let Some(g) = &policy.allowed_group {
        allowed = dir.is_member(g, user).await?;
    }
    Ok(Decision { allowed, admin: admin && allowed })
}

/// Authenticate `uid` with `password` against `dir`.
/// Failures use one generic message so the response does not reveal whether the account exists.
/// Infrastructure failures stay `Internal` so an outage is not reported as a bad password.
pub async fn authenticate(dir: &dyn Directory, uid: &str, password: &str) -> AppResult<UserEntry> {
    let bad = || AppError::Unauthorized("invalid username or password".into());
    let uid = uid.trim();
    if !valid_uid(uid) || password.is_empty() {
        return Err(bad());
    }
    let user = match dir.find_user(uid).await {
        Ok(Some(u)) => u,
        Ok(None) => return Err(bad()),
        Err(e) => {
            tracing::warn!(uid = %uid, error = %e, "LDAP user search failed");
            return Err(AppError::Internal("cannot reach the login directory right now".into()));
        }
    };
    match dir.verify_password(&user.dn, password).await {
        Ok(true) => {
            tracing::info!(uid = %user.uid, "LDAP login ok");
            Ok(user)
        }
        Ok(false) => Err(bad()),
        Err(e) => {
            tracing::warn!(uid = %uid, error = %e, "LDAP user bind failed");
            Err(AppError::Internal("cannot reach the login directory right now".into()))
        }
    }
}

/// Authenticate `name` with `password` by binding directly as the name pattern (the simple
/// method). The same generic failure as [`authenticate`]. The uid of the session is the name
/// in lowercase: without a search there is no directory spelling to take, and a directory
/// compares names without case.
pub async fn authenticate_direct(dir: &dyn Directory, pattern: &str, name: &str, password: &str) -> AppResult<UserEntry> {
    let bad = || AppError::Unauthorized("invalid username or password".into());
    let name = name.trim();
    if !valid_uid(name) || password.is_empty() {
        return Err(bad());
    }
    let dn = bind_name(pattern, name);
    match dir.verify_password(&dn, password).await {
        Ok(true) => {
            tracing::info!(uid = %name, "LDAP login ok (direct bind)");
            Ok(UserEntry { dn, uid: name.to_ascii_lowercase() })
        }
        Ok(false) => Err(bad()),
        Err(e) => {
            tracing::warn!(uid = %name, error = %e, "LDAP direct bind failed");
            Err(AppError::Internal("cannot reach the login directory right now".into()))
        }
    }
}

// ----- real LDAP -------------------------------------------------------------------------

/// How long one step of the conversation with the directory may take: opening the connection
/// (TCP and StartTLS, or the TLS of `ldaps://`), each bind, each search. A step that takes
/// longer fails as the directory being unreachable, never as a wrong password.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

/// The OpenLDAP directory configured by `LDAP_*`.
///
/// The TLS settings (the CA file of `LDAP_TLS_CA`, or the system's trusted certificates) are
/// read once, when the directory is made from the settings: at start and when a settings
/// change touches the directory settings (`crate::service::live`). A CA file replaced on disk
/// is used from the next such change or restart (docs/LOGIN.md). A CA that cannot be read
/// does not stop the server: every connection fails with the same error until it is fixed.
pub struct LdapDirectory {
    url: String,
    bind_dn: String,
    bind_password: Option<String>,
    /// the connector of every connection, or why there is none
    tls: Result<TlsConnector, String>,
    user_base: String,
    user_filter: String,
    timeout: Duration,
}

impl LdapDirectory {
    pub fn from_config(cfg: &Config) -> Self {
        let tls = if cfg.ldap_url.trim().is_empty() {
            Err("LDAP is not configured on this server".to_string())
        } else {
            tls_connector(cfg.ldap_tls_ca.as_deref()).inspect_err(|e| tracing::warn!(error = %e, "LDAP TLS settings are not usable; every LDAP login fails until they are fixed and the settings are loaded again"))
        };
        Self {
            url: cfg.ldap_url.clone(),
            bind_dn: cfg.ldap_bind_dn.clone(),
            bind_password: cfg.ldap_bind_password.clone().filter(|s| !s.is_empty()),
            tls,
            user_base: cfg.ldap_user_base.clone(),
            user_filter: cfg.ldap_user_filter.clone(),
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// Another limit for each step than [`DEFAULT_TIMEOUT`] (tests).
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// `fut`, or an infrastructure error when it takes longer than the limit of one step.
    async fn timed<T>(&self, what: &str, fut: impl Future<Output = T>) -> AppResult<T> {
        tokio::time::timeout(self.timeout, fut)
            .await
            .map_err(|_| AppError::Internal(format!("LDAP {what} timed out after {} ms", self.timeout.as_millis())))
    }

    async fn connect(&self) -> AppResult<ldap3::Ldap> {
        if self.url.trim().is_empty() {
            return Err(AppError::Internal("LDAP is not configured on this server".into()));
        }
        let connector = self.tls.clone().map_err(AppError::Internal)?;
        let settings = LdapConnSettings::new()
            .set_starttls(true)
            .set_connector(connector)
            .set_conn_timeout(self.timeout);
        // set_conn_timeout bounds the TCP connection and the TLS handshake; this bounds the rest
        let (conn, ldap) = self
            .timed("connection", LdapConnAsync::with_settings(settings, &self.url))
            .await?
            .map_err(|e| AppError::Internal(format!("cannot reach LDAP: {e}")))?;
        ldap3::drive!(conn);
        Ok(ldap)
    }

    /// A new connection bound as the service account.
    async fn service_conn(&self) -> AppResult<ldap3::Ldap> {
        let pw = self
            .bind_password
            .as_deref()
            .ok_or_else(|| AppError::Internal("LDAP is not configured on this server".into()))?;
        let mut ldap = self.connect().await?;
        self.timed("service bind", ldap.simple_bind(&self.bind_dn, pw))
            .await?
            .map_err(|e| AppError::Internal(format!("LDAP service bind failed: {e}")))?
            .success()
            .map_err(|e| AppError::Internal(format!("LDAP service bind rejected: {e}")))?;
        Ok(ldap)
    }

    /// The user search, on a connection bound as the service account.
    async fn search_user(&self, ldap: &mut ldap3::Ldap, uid: &str) -> AppResult<Option<UserEntry>> {
        let filter = user_filter(&self.user_filter, uid);
        let (rs, _res) = self
            .timed("search", ldap.search(&self.user_base, Scope::Subtree, &filter, vec!["uid"]))
            .await?
            .map_err(|e| AppError::Internal(format!("LDAP search failed: {e}")))?
            .success()
            .map_err(|e| AppError::Internal(format!("LDAP search rejected: {e}")))?;
        // exactly one match, or treat as unknown (ambiguous uid must not pick an arbitrary entry)
        if rs.len() != 1 {
            return Ok(None);
        }
        let entry = SearchEntry::construct(rs.into_iter().next().unwrap());
        let dir_uid = entry
            .attrs
            .get("uid")
            .and_then(|v| v.iter().find(|u| u.eq_ignore_ascii_case(uid)))
            .cloned()
            .unwrap_or_else(|| uid.to_string());
        Ok(Some(UserEntry { dn: entry.dn, uid: dir_uid }))
    }

    /// The group check, on a connection bound as the service account.
    async fn search_member(&self, ldap: &mut ldap3::Ldap, group_dn: &str, user: &UserEntry) -> AppResult<bool> {
        let (rs, _res) = self
            .timed("group search", ldap.search(group_dn, Scope::Base, &group_filter(user), vec!["1.1"]))
            .await?
            .map_err(|e| AppError::Internal(format!("LDAP group search failed: {e}")))?
            .success()
            .map_err(|e| AppError::Internal(format!("LDAP group search for {group_dn} rejected (does the group exist?): {e}")))?;
        Ok(!rs.is_empty())
    }

    fn new_scope(&self) -> LdapScope<'_> {
        LdapScope { dir: self, conn: tokio::sync::Mutex::new(None) }
    }
}

/// The operations of one login or re-check ([`Directory::scope`]): one service-account
/// connection, opened on first use, for every search.
pub struct LdapScope<'a> {
    dir: &'a LdapDirectory,
    conn: tokio::sync::Mutex<Option<ldap3::Ldap>>,
}

impl LdapScope<'_> {
    /// The service connection, opened and bound first if needed. The caller sets the guard
    /// to `None` when an operation on it fails: whatever state the connection was left in,
    /// it is not used again.
    async fn service(&self) -> AppResult<tokio::sync::MutexGuard<'_, Option<ldap3::Ldap>>> {
        let mut conn = self.conn.lock().await;
        if conn.is_none() {
            *conn = Some(self.dir.service_conn().await?);
        }
        Ok(conn)
    }
}

impl Directory for LdapScope<'_> {
    fn find_user<'a>(&'a self, uid: &'a str) -> BoxFut<'a, AppResult<Option<UserEntry>>> {
        Box::pin(async move {
            if !valid_uid(uid) {
                return Ok(None);
            }
            let mut conn = self.service().await?;
            let r = self.dir.search_user(conn.as_mut().expect("opened by service()"), uid).await;
            if r.is_err() {
                *conn = None;
            }
            r
        })
    }

    fn verify_password<'a>(&'a self, dn: &'a str, password: &'a str) -> BoxFut<'a, AppResult<bool>> {
        // never on the shared connection
        self.dir.verify_password(dn, password)
    }

    fn is_member<'a>(&'a self, group_dn: &'a str, user: &'a UserEntry) -> BoxFut<'a, AppResult<bool>> {
        Box::pin(async move {
            let mut conn = self.service().await?;
            let r = self.dir.search_member(conn.as_mut().expect("opened by service()"), group_dn, user).await;
            if r.is_err() {
                *conn = None;
            }
            r
        })
    }

    fn scope(&self) -> Box<dyn Directory + '_> {
        Box::new(self)
    }

    fn close(&self) -> BoxFut<'_, ()> {
        Box::pin(async move {
            if let Some(mut ldap) = self.conn.lock().await.take() {
                let _ = self.dir.timed("unbind", ldap.unbind()).await;
            }
        })
    }
}

/// Without a scope every operation has a connection of its own, closed when it is done.
impl Directory for LdapDirectory {
    fn find_user<'a>(&'a self, uid: &'a str) -> BoxFut<'a, AppResult<Option<UserEntry>>> {
        Box::pin(async move {
            let scope = self.new_scope();
            let r = scope.find_user(uid).await;
            scope.close().await;
            r
        })
    }

    fn verify_password<'a>(&'a self, dn: &'a str, password: &'a str) -> BoxFut<'a, AppResult<bool>> {
        Box::pin(async move {
            if password.is_empty() {
                // an empty password would be an unauthenticated bind, which "succeeds"
                return Ok(false);
            }
            let mut ldap = self.connect().await?;
            // a refusal, and an error of the bind itself, is a wrong password (as it always
            // was); a bind that does not answer in time is the directory being unreachable
            let ok = match self.timed("bind", ldap.simple_bind(dn, password)).await? {
                Ok(r) => r.success().is_ok(),
                Err(_) => false,
            };
            let _ = self.timed("unbind", ldap.unbind()).await;
            Ok(ok)
        })
    }

    fn is_member<'a>(&'a self, group_dn: &'a str, user: &'a UserEntry) -> BoxFut<'a, AppResult<bool>> {
        Box::pin(async move {
            let scope = self.new_scope();
            let r = scope.is_member(group_dn, user).await;
            scope.close().await;
            r
        })
    }

    fn scope(&self) -> Box<dyn Directory + '_> {
        Box::new(self.new_scope())
    }
}

fn tls_connector(ca: Option<&Path>) -> Result<TlsConnector, String> {
    let mut b = TlsConnector::builder();
    if let Some(path) = ca {
        let pem = std::fs::read(path).map_err(|e| format!("cannot read LDAP TLS CA {}: {e}", path.display()))?;
        let cert = Certificate::from_pem(&pem).map_err(|e| format!("LDAP TLS CA is not a valid PEM certificate: {e}"))?;
        b.add_root_certificate(cert);
    }
    b.build().map_err(|e| format!("TLS connector: {e}"))
}

// ----- fake directory for tests ------------------------------------------------------------

pub mod fake {
    //! An in-memory [`Directory`] for tests. Not used by the server.

    use std::collections::{HashMap, HashSet};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use super::{BoxFut, Directory, UserEntry};
    use crate::error::{AppError, AppResult};

    #[derive(Default)]
    pub struct FakeDirectory {
        /// lowercase uid -> (entry, password)
        users: Mutex<HashMap<String, (UserEntry, String)>>,
        /// group dn -> member uids and/or member DNs
        groups: Mutex<HashMap<String, HashSet<String>>>,
        /// make every call fail with an infrastructure error
        pub down: AtomicBool,
        /// number of directory calls made
        pub calls: AtomicUsize,
        /// every DN a password was checked for, in order
        pub binds: Mutex<Vec<String>>,
        /// number of user searches made (the service account's)
        pub searches: AtomicUsize,
        /// number of scopes made ([`Directory::scope`]) and closed
        pub scopes: AtomicUsize,
        pub closes: AtomicUsize,
    }

    impl FakeDirectory {
        pub fn new() -> Self {
            Self::default()
        }

        pub fn add_user(&self, uid: &str, password: &str) {
            let dn = format!("uid={uid},ou=users,dc=example,dc=org");
            self.users.lock().unwrap().insert(uid.to_ascii_lowercase(), (UserEntry { dn, uid: uid.to_string() }, password.to_string()));
        }

        /// Add a member to a group: either a uid (posixGroup memberUid) or a full DN (member/uniqueMember).
        pub fn add_member(&self, group: &str, member: &str) {
            self.groups.lock().unwrap().entry(group.to_string()).or_default().insert(member.to_string());
        }

        pub fn remove_member(&self, group: &str, member: &str) {
            if let Some(g) = self.groups.lock().unwrap().get_mut(group) {
                g.remove(member);
            }
        }

        /// A user at a DN of the caller's choosing (for the direct bind).
        pub fn add_user_at(&self, uid: &str, dn: &str, password: &str) {
            self.users.lock().unwrap().insert(uid.to_ascii_lowercase(), (UserEntry { dn: dn.to_string(), uid: uid.to_string() }, password.to_string()));
        }

        pub fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }

        /// The DNs a password was checked for, in order.
        pub fn binds(&self) -> Vec<String> {
            self.binds.lock().unwrap().clone()
        }

        pub fn searches(&self) -> usize {
            self.searches.load(Ordering::SeqCst)
        }

        /// (scopes made, scopes closed)
        pub fn scopes(&self) -> (usize, usize) {
            (self.scopes.load(Ordering::SeqCst), self.closes.load(Ordering::SeqCst))
        }

        fn enter(&self) -> AppResult<()> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.down.load(Ordering::SeqCst) {
                return Err(AppError::Internal("fake directory is down".into()));
            }
            Ok(())
        }
    }

    impl Directory for FakeDirectory {
        fn find_user<'a>(&'a self, uid: &'a str) -> BoxFut<'a, AppResult<Option<UserEntry>>> {
            Box::pin(async move {
                self.enter()?;
                self.searches.fetch_add(1, Ordering::SeqCst);
                Ok(self.users.lock().unwrap().get(&uid.to_ascii_lowercase()).map(|(e, _)| e.clone()))
            })
        }

        fn verify_password<'a>(&'a self, dn: &'a str, password: &'a str) -> BoxFut<'a, AppResult<bool>> {
            Box::pin(async move {
                self.enter()?;
                self.binds.lock().unwrap().push(dn.to_string());
                Ok(!password.is_empty() && self.users.lock().unwrap().values().any(|(e, p)| e.dn == dn && p == password))
            })
        }

        fn is_member<'a>(&'a self, group_dn: &'a str, user: &'a UserEntry) -> BoxFut<'a, AppResult<bool>> {
            Box::pin(async move {
                self.enter()?;
                let groups = self.groups.lock().unwrap();
                let Some(g) = groups.get(group_dn) else {
                    return Err(AppError::Internal(format!("no such group {group_dn}")));
                };
                Ok(g.contains(&user.uid) || g.contains(&user.dn))
            })
        }

        /// Holds no connection: the scope is a counted view of the directory itself.
        fn scope(&self) -> Box<dyn Directory + '_> {
            self.scopes.fetch_add(1, Ordering::SeqCst);
            Box::new(Scope(self))
        }
    }

    struct Scope<'a>(&'a FakeDirectory);

    impl Directory for Scope<'_> {
        fn find_user<'a>(&'a self, uid: &'a str) -> BoxFut<'a, AppResult<Option<UserEntry>>> {
            self.0.find_user(uid)
        }
        fn verify_password<'a>(&'a self, dn: &'a str, password: &'a str) -> BoxFut<'a, AppResult<bool>> {
            self.0.verify_password(dn, password)
        }
        fn is_member<'a>(&'a self, group_dn: &'a str, user: &'a UserEntry) -> BoxFut<'a, AppResult<bool>> {
            self.0.is_member(group_dn, user)
        }
        fn scope(&self) -> Box<dyn Directory + '_> {
            Box::new(self)
        }
        fn close(&self) -> BoxFut<'_, ()> {
            self.0.closes.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {})
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::FakeDirectory;
    use super::*;

    #[test]
    fn uid_filter_cannot_be_injected() {
        let tpl = "(&(objectClass=posixAccount)(uid=%s))";
        let f = user_filter(tpl, "*)(uid=*))(|(uid=*");
        assert_eq!(f, "(&(objectClass=posixAccount)(uid=\\2a\\29\\28uid=\\2a\\29\\29\\28|\\28uid=\\2a))");
        // the escaped value contains no filter metacharacters, so the structure is unchanged
        let inner = &f["(&(objectClass=posixAccount)(uid=".len()..f.len() - 2];
        assert!(!inner.contains(['(', ')', '*']));
    }

    #[test]
    fn group_filter_values_cannot_be_injected() {
        let u = UserEntry { dn: "uid=a(b)*\\,ou=users".into(), uid: "a*)(".into() };
        assert_eq!(group_filter(&u), "(|(memberUid=a\\2a\\29\\28)(member=uid=a\\28b\\29\\2a\\5c,ou=users)(uniqueMember=uid=a\\28b\\29\\2a\\5c,ou=users))");
    }

    #[test]
    fn dn_values_are_escaped() {
        assert_eq!(escape_dn_value("alex"), "alex");
        assert_eq!(escape_dn_value("a,b+c"), "a\\,b\\+c");
        assert_eq!(escape_dn_value("x,ou=admins"), "x\\,ou\\=admins");
        assert_eq!(escape_dn_value("#lead trail "), "\\#lead trail\\ ");
        assert_eq!(escape_dn_value(" x"), "\\ x");
        assert_eq!(escape_dn_value("q\"u<o>t;e\\"), "q\\\"u\\<o\\>t\\;e\\\\");
        assert_eq!(escape_dn_value("nul\0"), "nul\\00");
    }

    #[test]
    fn the_name_pattern_is_filled_in_for_its_kind() {
        let dn = "uid={name},ou=users,dc=example,dc=org";
        assert_eq!(bind_name(dn, "alex"), "uid=alex,ou=users,dc=example,dc=org");
        // a name that tried to add a component stays one attribute value
        assert_eq!(bind_name(dn, "x,ou=admins"), "uid=x\\,ou\\=admins,ou=users,dc=example,dc=org");
        assert_eq!(bind_name("{name}@example.org", "alex"), "alex@example.org");
        assert!(check_name_pattern(dn).is_ok() && check_name_pattern("{name}@example.org").is_ok());
        assert!(check_name_pattern("uid=alex,dc=example").is_err(), "no placeholder");
        assert!(check_name_pattern("uid={name},cn={name}").is_err(), "twice");
    }

    #[tokio::test]
    async fn direct_bind_needs_no_search_and_keeps_the_uid_rules() {
        let d = dir();
        let p = "uid={name},ou=users,dc=example,dc=org";
        let u = authenticate_direct(&d, p, "alex", "pw").await.unwrap();
        assert_eq!((u.uid.as_str(), u.dn.as_str()), ("alex", "uid=alex,ou=users,dc=example,dc=org"));
        assert_eq!(d.binds(), ["uid=alex,ou=users,dc=example,dc=org"]);
        // the uid of the session is the name in lowercase
        d.add_user_at("mara", "uid=MARA,ou=users,dc=example,dc=org", "pw");
        assert_eq!(authenticate_direct(&d, p, " MARA ", "pw").await.unwrap().uid, "mara");
        // an address pattern (Active Directory)
        d.add_user_at("nils", "nils@example.org", "pw");
        assert_eq!(authenticate_direct(&d, "{name}@example.org", "nils", "pw").await.unwrap().dn, "nils@example.org");
        assert_eq!(d.searches(), 0, "no service account search");
        assert!(matches!(authenticate_direct(&d, p, "alex", "nope").await, Err(AppError::Unauthorized(_))));
        assert!(matches!(authenticate_direct(&d, p, "alex", "").await, Err(AppError::Unauthorized(_))), "an empty password is never sent");
        let before = d.calls();
        assert!(matches!(authenticate_direct(&d, p, "x,ou=admins", "pw").await, Err(AppError::Unauthorized(_))));
        assert_eq!(d.calls(), before, "a name that is not a valid uid never reaches the directory");
        d.down.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(matches!(authenticate_direct(&d, p, "alex", "pw").await, Err(AppError::Internal(_))), "outage is not a bad password");
    }

    const G: &str = "cn=recipes,ou=groups,dc=example,dc=org";
    const A: &str = "cn=recipe-admins,ou=groups,dc=example,dc=org";

    fn dir() -> FakeDirectory {
        let d = FakeDirectory::new();
        for u in ["alex", "sam", "backup"] {
            d.add_user(u, "pw");
        }
        d.add_member(G, "sam"); // posixGroup memberUid
        d.add_member(G, "uid=alex,ou=users,dc=example,dc=org"); // member DN
        d.add_member(A, "alex");
        d
    }

    async fn decide(policy: &AuthzPolicy, d: &FakeDirectory, uid: &str) -> Decision {
        let u = d.find_user(uid).await.unwrap().unwrap();
        authorize(policy, d, &u).await.unwrap()
    }

    #[tokio::test]
    async fn open_policy_allows_everyone_without_directory_calls() {
        let d = dir();
        let u = d.find_user("backup").await.unwrap().unwrap();
        let before = d.calls();
        let dec = authorize(&AuthzPolicy::default(), &d, &u).await.unwrap();
        assert_eq!(dec, Decision { allowed: true, admin: false });
        assert_eq!(d.calls(), before);
    }

    #[tokio::test]
    async fn group_membership_by_memberuid_and_dn() {
        let d = dir();
        let p = AuthzPolicy { allowed_group: Some(G.into()), ..Default::default() };
        assert!(decide(&p, &d, "sam").await.allowed, "memberUid");
        assert!(decide(&p, &d, "alex").await.allowed, "member DN");
        assert!(!decide(&p, &d, "backup").await.allowed, "utility account not in group");
        d.remove_member(G, "sam");
        assert!(!decide(&p, &d, "sam").await.allowed, "removed from group");
    }

    #[tokio::test]
    async fn allow_list_and_union_with_group() {
        let d = dir();
        let p = AuthzPolicy { allowed_users: vec!["backup".into()], ..Default::default() };
        assert!(decide(&p, &d, "backup").await.allowed);
        assert!(!decide(&p, &d, "sam").await.allowed);
        let p = AuthzPolicy { allowed_users: vec!["backup".into()], allowed_group: Some(G.into()), ..Default::default() };
        assert!(decide(&p, &d, "backup").await.allowed);
        assert!(decide(&p, &d, "sam").await.allowed);
    }

    #[tokio::test]
    async fn admin_flag() {
        let d = dir();
        let p = AuthzPolicy { admin_group: Some(A.into()), ..Default::default() };
        assert_eq!(decide(&p, &d, "alex").await, Decision { allowed: true, admin: true });
        assert_eq!(decide(&p, &d, "sam").await, Decision { allowed: true, admin: false });
        let p = AuthzPolicy { admin_users: vec!["sam".into()], allowed_users: vec!["alex".into()], ..Default::default() };
        assert_eq!(decide(&p, &d, "sam").await, Decision { allowed: true, admin: true }, "admins are allowed");
        assert_eq!(decide(&p, &d, "alex").await, Decision { allowed: true, admin: false });
    }

    #[tokio::test]
    async fn missing_group_is_an_error_not_a_silent_allow() {
        let d = dir();
        let p = AuthzPolicy { allowed_group: Some("cn=typo,dc=example,dc=org".into()), ..Default::default() };
        let u = d.find_user("sam").await.unwrap().unwrap();
        assert!(authorize(&p, &d, &u).await.is_err());
    }

    #[tokio::test]
    async fn authenticate_generic_errors() {
        let d = dir();
        assert_eq!(authenticate(&d, "alex", "pw").await.unwrap().uid, "alex");
        assert!(matches!(authenticate(&d, "alex", "nope").await, Err(AppError::Unauthorized(_))));
        assert!(matches!(authenticate(&d, "ghost", "pw").await, Err(AppError::Unauthorized(_))));
        assert!(matches!(authenticate(&d, "alex", "").await, Err(AppError::Unauthorized(_))));
        assert!(matches!(authenticate(&d, "k)(uid=*", "pw").await, Err(AppError::Unauthorized(_))));
        d.down.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(matches!(authenticate(&d, "alex", "pw").await, Err(AppError::Internal(_))), "outage is not a bad password");
    }
}
