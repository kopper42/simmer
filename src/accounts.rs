//! Local accounts: people who log in with a name and a password kept by this server
//! (docs/LOGIN.md).
//!
//! * A password is stored as an Argon2id hash in PHC string form (the salt and the cost
//!   settings are inside the string). The password itself is never stored and neither a
//!   password nor a hash is ever logged.
//! * Hashing and checking run on the blocking pool, at most [`HASH_SLOTS`] at a time (each
//!   one uses [`ARGON2_M_KIB`] KiB of memory).
//! * Names follow the rules of an LDAP uid ([`crate::auth::valid_uid`]) and compare without
//!   case. The account named [`ADMIN`] is the fallback administrator: it is always an
//!   administrator, it cannot be removed, and a directory user of that name can never log in.
//! * The last administrator among the local accounts cannot be removed or demoted.
//! * Changing an account's password or role, removing it, or creating it ends the sessions of
//!   that name: the session epoch is raised in the same transaction (see [`crate::auth`]).
//!
//! The accounts are user state, like the colour themes: they survive an index rebuild and
//! are part of `simmer export-user-state` (hashes only).

use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::{json, Value};

use crate::auth::valid_uid;
use crate::db::accounts::AccountRow;
use crate::db::{self, Pool};
use crate::error::{AppError, AppResult};

/// The reserved name of the fallback administrator.
pub const ADMIN: &str = "admin";
/// Shortest password accepted, in characters.
pub const MIN_PASSWORD_CHARS: usize = 8;
/// Longest password accepted, in bytes (hashing megabytes of input would be a way to keep the
/// server busy).
pub const MAX_PASSWORD_BYTES: usize = 1024;

/// Argon2id memory cost in KiB (19 MiB).
pub const ARGON2_M_KIB: u32 = 19_456;
/// Argon2id passes.
pub const ARGON2_T: u32 = 2;
/// Argon2id lanes.
pub const ARGON2_P: u32 = 1;
/// Length of the hash in bytes.
pub const ARGON2_OUT_BYTES: usize = 32;
/// Length of the random salt in bytes.
pub const SALT_BYTES: usize = 16;
/// Password hashes computed at the same time.
pub const HASH_SLOTS: usize = 4;

static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(HASH_SLOTS);

/// What an account may do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Admin,
}

impl Role {
    pub fn name(self) -> &'static str {
        match self {
            Role::User => "user",
            Role::Admin => "admin",
        }
    }

    pub fn parse(s: &str) -> Option<Role> {
        match s {
            "user" => Some(Role::User),
            "admin" => Some(Role::Admin),
            _ => None,
        }
    }

    fn of_request(s: &str) -> AppResult<Role> {
        Role::parse(s).ok_or_else(|| AppError::BadRequest("role must be \"user\" or \"admin\"".into()))
    }
}

/// An account as the API shows it. There is no hash in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Account {
    pub name: String,
    pub role: Role,
    pub created_at: DateTime<Utc>,
    /// Last change of the password or the role.
    pub updated_at: DateTime<Utc>,
}

/// An account with its password hash, for the login check only.
#[derive(Clone)]
pub struct StoredAccount {
    pub account: Account,
    password_hash: String,
}

// no Debug that could print the hash
impl std::fmt::Debug for StoredAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredAccount").field("account", &self.account).finish_non_exhaustive()
    }
}

impl StoredAccount {
    /// Is `password` this account's password? Constant-time comparison, off the async threads.
    pub async fn verify(&self, password: &str) -> bool {
        verify_password(self.password_hash.clone(), password.to_string()).await
    }
}

fn account_of(r: &AccountRow) -> Account {
    // a role the table's CHECK does not allow cannot be stored; anything unreadable is a user
    Account { name: r.name.clone(), role: Role::parse(&r.role).unwrap_or(Role::User), created_at: r.created_at, updated_at: r.updated_at }
}

/// The key of a name: without surrounding blanks, in lowercase.
pub fn key(name: &str) -> String {
    name.trim().to_ascii_lowercase()
}

/// Is this the reserved name of the fallback administrator?
pub fn is_reserved(name: &str) -> bool {
    key(name) == ADMIN
}

/// A usable account name: the rules of an LDAP uid (letters, digits, dot, underscore, hyphen;
/// 1 to 64 characters). Returns the name without surrounding blanks.
pub fn check_name(name: &str) -> AppResult<String> {
    let n = name.trim();
    if !valid_uid(n) {
        return Err(AppError::BadRequest("a name is 1 to 64 letters, digits, dots, underscores or hyphens".into()));
    }
    Ok(n.to_string())
}

/// A usable new password. The message never repeats the password.
pub fn check_password(password: &str) -> AppResult<()> {
    if password.chars().count() < MIN_PASSWORD_CHARS {
        return Err(AppError::BadRequest(format!("the password must be at least {MIN_PASSWORD_CHARS} characters long")));
    }
    if password.len() > MAX_PASSWORD_BYTES {
        return Err(AppError::BadRequest(format!("the password must be at most {MAX_PASSWORD_BYTES} bytes long")));
    }
    Ok(())
}

// ----- hashing --------------------------------------------------------------------------------

fn argon2() -> Argon2<'static> {
    let params = Params::new(ARGON2_M_KIB, ARGON2_T, ARGON2_P, Some(ARGON2_OUT_BYTES)).expect("valid Argon2 parameters");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

/// Random bytes from the operating system.
pub(crate) fn random_bytes(buf: &mut [u8]) -> std::io::Result<()> {
    use std::io::Read;
    std::fs::File::open("/dev/urandom")?.read_exact(buf)
}

/// Hash `password` with a new random salt (blocking; about 20 MiB of memory).
pub fn hash_blocking(password: &str) -> AppResult<String> {
    let mut salt = [0u8; SALT_BYTES];
    random_bytes(&mut salt).map_err(|e| AppError::Internal(format!("cannot read random bytes for a password salt: {e}")))?;
    let salt = SaltString::encode_b64(&salt).map_err(|_| AppError::Internal("cannot encode a password salt".into()))?;
    let hash = argon2().hash_password(password.as_bytes(), &salt).map_err(|_| AppError::Internal("cannot hash the password".into()))?;
    Ok(hash.to_string())
}

/// Is `password` the password behind `hash`? Blocking. The cost settings are the ones in the
/// hash; the comparison of the result is constant-time. A hash that cannot be read matches
/// nothing.
pub fn verify_blocking(hash: &str, password: &str) -> bool {
    if check_hash(hash).is_err() {
        return false;
    }
    match PasswordHash::new(hash) {
        Ok(parsed) => Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok(),
        Err(_) => false,
    }
}

/// Is `hash` an Argon2id PHC string this server would check? The limits keep a hash from an
/// imported file from asking for unreasonable amounts of memory or time.
pub fn check_hash(hash: &str) -> Result<(), &'static str> {
    let parsed = PasswordHash::new(hash).map_err(|_| "not a PHC hash string")?;
    if parsed.algorithm.as_str() != "argon2id" {
        return Err("not an Argon2id hash");
    }
    if parsed.salt.is_none() || parsed.hash.is_none() {
        return Err("the hash has no salt or no value");
    }
    let params = Params::try_from(&parsed).map_err(|_| "the Argon2 settings cannot be read")?;
    if params.m_cost() > 1_048_576 || params.t_cost() > 16 || params.p_cost() > 16 {
        return Err("the Argon2 settings are larger than this server accepts (m 1 GiB, t 16, p 16)");
    }
    Ok(())
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> AppResult<T> {
    let _slot = SLOTS.acquire().await.map_err(|_| AppError::Internal("password hashing is not available".into()))?;
    tokio::task::spawn_blocking(work).await.map_err(|_| AppError::Internal("password hashing failed".into()))
}

/// [`hash_blocking`] on the blocking pool.
pub async fn hash_password(password: String) -> AppResult<String> {
    blocking(move || hash_blocking(&password)).await?
}

/// [`verify_blocking`] on the blocking pool. Any failure is "no".
pub async fn verify_password(hash: String, password: String) -> bool {
    blocking(move || verify_blocking(&hash, &password)).await.unwrap_or(false)
}

/// Spend the time of one password check without an account: a login for a name that has no
/// account then takes as long as one with a wrong password.
pub async fn verify_dummy(password: String) {
    static DUMMY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let _ = blocking(move || {
        let hash = DUMMY.get_or_init(|| hash_blocking("no account has this password").unwrap_or_default());
        verify_blocking(hash, &password)
    })
    .await;
}

// ----- reading --------------------------------------------------------------------------------

/// The account of `name`, with its hash.
pub async fn find(pool: &Pool, name: &str) -> AppResult<Option<StoredAccount>> {
    Ok(db::accounts::find(pool, &key(name)).await?.map(|r| StoredAccount { account: account_of(&r), password_hash: r.password_hash }))
}

/// Every account, ordered by name. No hashes.
pub async fn list(pool: &Pool) -> AppResult<Vec<Account>> {
    Ok(db::accounts::list(pool).await?.iter().map(account_of).collect())
}

fn no_such(name: &str) -> AppError {
    AppError::NotFound(format!("there is no local account named {}", name.trim()))
}

// ----- changes --------------------------------------------------------------------------------

/// Add an account. The name must be free; the account named `admin` is always an
/// administrator. Sessions of a directory user of the same name end, because the name now
/// belongs to the local account.
pub async fn create(pool: &Pool, name: &str, password: &str, role: &str) -> AppResult<Account> {
    let name = check_name(name)?;
    let role = Role::of_request(role)?;
    check_password(password)?;
    let k = key(&name);
    if k == ADMIN && role != Role::Admin {
        return Err(AppError::BadRequest("the account named admin is always an administrator".into()));
    }
    let hash = hash_password(password.to_string()).await?;
    let mut tx = db::begin(pool).await?;
    db::accounts::lock(&mut tx).await?;
    if !db::accounts::insert(&mut tx, &k, &name, &hash, role.name()).await? {
        return Err(AppError::Conflict(format!("there is already a local account named {name}")));
    }
    db::accounts::bump_epoch(&mut tx, &k).await?;
    let row = db::accounts::find_on(&mut tx, &k).await?.ok_or_else(|| AppError::Internal("the new account cannot be read back".into()))?;
    db::commit(tx).await?;
    tracing::info!(account = %name, role = role.name(), "local account created");
    Ok(account_of(&row))
}

/// Give an account a new password and end its sessions.
pub async fn set_password(pool: &Pool, name: &str, password: &str) -> AppResult<()> {
    check_password(password)?;
    let k = key(name);
    let hash = hash_password(password.to_string()).await?;
    let mut tx = db::begin(pool).await?;
    if !db::accounts::set_password(&mut tx, &k, &hash).await? {
        return Err(no_such(name));
    }
    db::accounts::bump_epoch(&mut tx, &k).await?;
    db::commit(tx).await?;
    tracing::info!(account = %k, "password of a local account changed; its sessions are ended");
    Ok(())
}

/// A logged-in local user changes their own password: the old one must be right. Ends the
/// account's sessions (the caller issues a new one for the browser that asked).
pub async fn change_own_password(pool: &Pool, name: &str, old: &str, new: &str) -> AppResult<()> {
    check_password(new)?;
    let acc = find(pool, name).await?.ok_or_else(|| no_such(name))?;
    if !acc.verify(old).await {
        tracing::info!(account = %key(name), "password change refused: the current password is wrong");
        return Err(AppError::Forbidden("the current password is wrong".into()));
    }
    set_password(pool, name, new).await
}

/// Change an account's role and end its sessions. The account named `admin` stays an
/// administrator, and the last administrator cannot be made a user.
pub async fn set_role(pool: &Pool, name: &str, role: &str) -> AppResult<Account> {
    let role = Role::of_request(role)?;
    let k = key(name);
    let mut tx = db::begin(pool).await?;
    db::accounts::lock(&mut tx).await?;
    let cur = db::accounts::find_on(&mut tx, &k).await?.ok_or_else(|| no_such(name))?;
    if cur.role == role.name() {
        return Ok(account_of(&cur));
    }
    if k == ADMIN {
        return Err(AppError::Conflict("the account named admin is always an administrator".into()));
    }
    if cur.role == Role::Admin.name() && db::accounts::count_admins(&mut tx).await? <= 1 {
        return Err(AppError::Conflict(format!("{} is the last administrator; make another account an administrator first", cur.name)));
    }
    db::accounts::set_role(&mut tx, &k, role.name()).await?;
    db::accounts::bump_epoch(&mut tx, &k).await?;
    let row = db::accounts::find_on(&mut tx, &k).await?.ok_or_else(|| no_such(name))?;
    db::commit(tx).await?;
    tracing::info!(account = %k, role = role.name(), "role of a local account changed; its sessions are ended");
    Ok(account_of(&row))
}

/// Remove an account and end its sessions. The account named `admin` and the last
/// administrator cannot be removed.
pub async fn remove(pool: &Pool, name: &str) -> AppResult<()> {
    let k = key(name);
    let mut tx = db::begin(pool).await?;
    db::accounts::lock(&mut tx).await?;
    let cur = db::accounts::find_on(&mut tx, &k).await?.ok_or_else(|| no_such(name))?;
    if k == ADMIN {
        return Err(AppError::Conflict("the account named admin cannot be removed; its password can be changed".into()));
    }
    if cur.role == Role::Admin.name() && db::accounts::count_admins(&mut tx).await? <= 1 {
        return Err(AppError::Conflict(format!("{} is the last administrator and cannot be removed", cur.name)));
    }
    db::accounts::delete(&mut tx, &k).await?;
    // the places the name logged in from belong to the person who had it (the login limit)
    db::known_logins::forget_on(&mut tx, &k).await?;
    db::accounts::bump_epoch(&mut tx, &k).await?;
    db::commit(tx).await?;
    tracing::info!(account = %k, "local account removed; its sessions are ended");
    Ok(())
}

/// `simmer set-admin-password`: create the account named `admin`, or give it a new password.
/// Its sessions end. True when the account was created.
pub async fn set_admin_password(pool: &Pool, password: &str) -> AppResult<bool> {
    check_password(password)?;
    let hash = hash_password(password.to_string()).await?;
    let mut tx = db::begin(pool).await?;
    db::accounts::lock(&mut tx).await?;
    let created = db::accounts::insert(&mut tx, ADMIN, ADMIN, &hash, Role::Admin.name()).await?;
    if !created {
        db::accounts::set_password(&mut tx, ADMIN, &hash).await?;
        // an account edited by hand could have lost the role
        db::accounts::set_role(&mut tx, ADMIN, Role::Admin.name()).await?;
    }
    db::accounts::bump_epoch(&mut tx, ADMIN).await?;
    db::commit(tx).await?;
    Ok(created)
}

/// The password file of a start (`auth.local.admin_password_file`): create the account named
/// `admin` with this password when there is no such account. An account that exists is left
/// exactly as it is. True when the account was created.
pub async fn create_admin_if_missing(pool: &Pool, password: &str) -> AppResult<bool> {
    check_password(password)?;
    if db::accounts::find(pool, ADMIN).await?.is_some() {
        return Ok(false);
    }
    let hash = hash_password(password.to_string()).await?;
    let mut tx = db::begin(pool).await?;
    db::accounts::lock(&mut tx).await?;
    // false: another process made the account in the meantime; its password stands
    let created = db::accounts::insert(&mut tx, ADMIN, ADMIN, &hash, Role::Admin.name()).await?;
    db::commit(tx).await?;
    Ok(created)
}

/// Is there a local account that is an administrator?
pub async fn administrator_exists(pool: &Pool) -> AppResult<bool> {
    let mut tx = db::begin(pool).await?;
    let n = db::accounts::count_admins(&mut tx).await?;
    db::commit(tx).await?;
    Ok(n > 0)
}

// ----- export and import (part of `export-user-state`) -----------------------------------------

/// Every account as the export writes it: `{"name", "password_hash", "role", "created_at",
/// "updated_at"}`, ordered by name. The hash is the only form of the password there is.
pub async fn export_rows(pool: &Pool) -> AppResult<Value> {
    let rows = db::accounts::list(pool).await?;
    Ok(Value::Array(
        rows.iter()
            .map(|r| {
                json!({
                    "name": r.name,
                    "password_hash": r.password_hash,
                    "role": r.role,
                    "created_at": r.created_at.to_rfc3339(),
                    "updated_at": r.updated_at.to_rfc3339(),
                })
            })
            .collect(),
    ))
}

/// Check the `accounts` array of an export. The messages name a row by its position and never
/// quote a hash.
pub fn check_import(rows: &[Value]) -> Result<Vec<AccountRow>, String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(rows.len());
    let now = Utc::now();
    for (i, r) in rows.iter().enumerate() {
        let r = r.as_object().ok_or_else(|| format!("accounts[{i}] is not an object"))?;
        let name = r.get("name").and_then(Value::as_str).map(str::trim).filter(|n| valid_uid(n));
        let name = name.ok_or_else(|| format!("accounts[{i}].name must be 1 to 64 letters, digits, dots, underscores or hyphens"))?;
        if !seen.insert(key(name)) {
            return Err(format!("accounts[{i}]: the name {name:?} occurs more than once"));
        }
        let role = r.get("role").and_then(Value::as_str).and_then(Role::parse).ok_or_else(|| format!("accounts[{i}].role must be \"user\" or \"admin\""))?;
        if key(name) == ADMIN && role != Role::Admin {
            return Err(format!("accounts[{i}]: the account named admin is always an administrator"));
        }
        let hash = r.get("password_hash").and_then(Value::as_str).ok_or_else(|| format!("accounts[{i}].password_hash must be a string"))?;
        check_hash(hash).map_err(|why| format!("accounts[{i}].password_hash: {why}"))?;
        let time = |field: &str| -> Result<DateTime<Utc>, String> {
            match r.get(field) {
                None | Some(Value::Null) => Ok(now),
                Some(Value::String(s)) => DateTime::parse_from_rfc3339(s).map(|t| t.with_timezone(&Utc)).map_err(|_| format!("accounts[{i}].{field} must be an RFC 3339 timestamp")),
                Some(_) => Err(format!("accounts[{i}].{field} must be an RFC 3339 timestamp")),
            }
        };
        out.push(AccountRow { name: name.to_string(), password_hash: hash.to_string(), role: role.name().to_string(), created_at: time("created_at")?, updated_at: time("updated_at")? });
    }
    Ok(out)
}

/// Store the accounts of an export in one transaction: an account in the file replaces the
/// stored account of the same name, others are kept. The sessions of every account in the
/// file end (its password or role may have changed). Returns (inserted, replaced).
pub async fn import_rows(pool: &Pool, rows: &[AccountRow]) -> AppResult<(usize, usize)> {
    if rows.is_empty() {
        return Ok((0, 0));
    }
    let mut tx = db::begin(pool).await?;
    db::accounts::lock(&mut tx).await?;
    let mut inserted = 0;
    for r in rows {
        let k = key(&r.name);
        if db::accounts::upsert(&mut tx, &k, r).await? {
            inserted += 1;
        }
        db::accounts::bump_epoch(&mut tx, &k).await?;
    }
    db::commit(tx).await?;
    Ok((inserted, rows.len() - inserted))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hash_is_argon2id_phc_with_its_own_salt_and_verifies() {
        let h = hash_blocking("correct horse battery").unwrap();
        assert!(h.starts_with(&format!("$argon2id$v=19$m={ARGON2_M_KIB},t={ARGON2_T},p={ARGON2_P}$")), "{h}");
        assert!(check_hash(&h).is_ok());
        assert!(verify_blocking(&h, "correct horse battery"));
        assert!(!verify_blocking(&h, "correct horse batterz"));
        assert!(!verify_blocking(&h, ""));
        let again = hash_blocking("correct horse battery").unwrap();
        assert_ne!(h, again, "a new salt for every hash");
        assert!(verify_blocking(&again, "correct horse battery"));
        assert!(!h.contains("correct"), "the password is not in the hash string");
    }

    #[test]
    fn unusable_hashes_match_nothing() {
        for bad in ["", "plain", "$argon2i$v=19$m=16,t=2,p=1$c29tZXNhbHQ$aGFzaGhhc2hoYXNoaGFzaA", "$argon2id$v=19$m=99999999,t=2,p=1$c29tZXNhbHQ$aGFzaGhhc2hoYXNoaGFzaA"] {
            assert!(check_hash(bad).is_err(), "{bad}");
            assert!(!verify_blocking(bad, "anything"), "{bad}");
        }
    }

    #[tokio::test]
    async fn async_hashing_runs_off_the_async_threads_and_agrees() {
        let h = hash_password("a password of mine".into()).await.unwrap();
        assert!(verify_password(h.clone(), "a password of mine".into()).await);
        assert!(!verify_password(h, "another password".into()).await);
        verify_dummy("whatever".into()).await;
    }

    #[test]
    fn names_and_passwords() {
        assert_eq!(check_name("  Alice ").unwrap(), "Alice");
        assert_eq!(key(" Alice "), "alice");
        assert!(check_name("a b").is_err() && check_name("").is_err() && check_name("uid=x,dc=y").is_err());
        assert!(is_reserved("Admin") && is_reserved(" ADMIN ") && !is_reserved("administrator"));
        assert!(check_password("1234567").is_err());
        assert!(check_password("12345678").is_ok());
        assert!(check_password("äöüäöüäö").is_ok(), "eight characters, counted as characters");
        assert!(check_password(&"x".repeat(MAX_PASSWORD_BYTES + 1)).is_err());
        let e = check_password("short").unwrap_err().to_string();
        assert!(!e.contains("short"), "the message does not repeat the password");
    }

    #[test]
    fn import_rows_are_checked() {
        let h = hash_blocking("password-1").unwrap();
        let ok = check_import(&[json!({ "name": "Alice", "password_hash": h, "role": "admin", "created_at": "2026-01-02T03:04:05+00:00" })]).unwrap();
        assert_eq!((ok[0].name.as_str(), ok[0].role.as_str()), ("Alice", "admin"));
        assert!(check_import(&[json!({ "name": "a b", "password_hash": h, "role": "user" })]).is_err());
        assert!(check_import(&[json!({ "name": "bob", "password_hash": h, "role": "owner" })]).is_err());
        assert!(check_import(&[json!({ "name": "admin", "password_hash": h, "role": "user" })]).is_err());
        assert!(check_import(&[json!({ "name": "bob", "password_hash": h, "role": "user" }), json!({ "name": "BOB", "password_hash": h, "role": "user" })]).is_err());
        let e = check_import(&[json!({ "name": "bob", "password_hash": "hunter2-not-a-hash", "role": "user" })]).unwrap_err();
        assert!(!e.contains("hunter2"), "{e}");
    }
}
