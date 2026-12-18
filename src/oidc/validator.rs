//! Checking an OIDC access token at `/mcp` (plan section 6, steps 3 to 10).
//!
//! The [`Validator`] is built at start from `[mcp.oidc]` and lives until a settings change
//! alters those settings: then the next snapshot gets a new one ([`Validator::rebuilt`]),
//! whose key cache and memory of seen tokens start empty. A change of other settings keeps it
//! and its key cache. It contacts the provider only when a token needs keys it does not have:
//!
//! - the keys are kept for `jwks_cache_ttl_secs` and never used after that without a
//!   successful fetch;
//! - a fetch for missing keys or an unknown `kid` happens at most once per
//!   `jwks_min_refresh_secs`, one at a time; requests that arrive during a fetch wait for it
//!   and then look again;
//! - the cached keys are replaced only by a set that passed every check.
//!
//! A token is refused as `Invalid` for anything that is its own fault. When there are no usable
//! keys (the provider is down, or its documents failed a check), the answer is `Unavailable`:
//! the gate turns that into 503, which clients retry, where a 401 would make Home Assistant
//! ask for a new sign-in.
//!
//! Each token is logged once, the first time it is seen (plan section 8.1): the line holds
//! claims only when the signature and the issuer checked out; before that, the reason alone.
//! Never the token, never a header. The same values go into the record of recent sign-ins
//! ([`Validator::recent`]), which the settings page shows.
//!
//! An ID token is not an access token, even when its signature, issuer and audience are
//! right (with `audience` holding the client ID they are). After those checks a token is
//! refused when it has an `at_hash` or `c_hash` claim or a claim `typ` of `ID`. Otherwise it
//! counts as an access token when its header says `at+jwt` (RFC 9068), or when it carries a
//! `scope` or `scp` claim, which ID tokens do not have. `nonce` says nothing: Authentik copies
//! it into its access tokens.

use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jsonwebtoken::{Algorithm, Validation};
use serde_json::{Map, Value};

use super::claims;
use super::fetch::{self, FetchError};
use super::keys::{self, KeySet, Selection};
use super::probe::ProbeWait;
use super::recent::{Outcome, Recent, SignInEvent};
use super::seen::{self, Seen};
use super::{McpGrant, McpIdentity, OidcSettings};

/// The longest bearer value that is parsed at all.
pub const MAX_TOKEN_BYTES: usize = 16 * 1024;

/// What [`Validator::check`] says about a bearer value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// A valid token with a grant.
    Accepted(McpIdentity),
    /// A valid access token whose scopes and groups give no grant (the gate answers 403
    /// insufficient_scope).
    NoGrant,
    /// Anything else that is the token's fault (the gate answers 401 invalid_token).
    Invalid,
    /// No usable keys: the provider cannot be reached or its documents failed the checks (the
    /// gate answers 503 with Retry-After).
    Unavailable { retry_after_secs: u64 },
}

/// The keys as last fetched.
pub(super) struct CachedSet {
    pub keys: KeySet,
    pub fetched: Instant,
}

#[derive(Default)]
pub(super) struct Cache {
    pub set: Option<Arc<CachedSet>>,
    /// When the last fetch started, whatever its outcome: the rate limit counts from here.
    pub last_attempt: Option<Instant>,
    /// Grows by one with every finished fetch, so a request that waited for a fetch can tell
    /// that one happened while it waited.
    pub generation: u64,
}

/// The OIDC token validator of `/mcp` (module docs).
pub struct Validator {
    pub(super) settings: OidcSettings,
    /// `allowed_algs` without what Simmer never accepts (`none`, `HS*`, unknown names).
    pub(super) algs: Vec<(Algorithm, String)>,
    pub(super) timeout: Duration,
    /// Made on first use, so that a server with OIDC off never builds it. `Err` when
    /// `tls_ca` cannot be read.
    client: OnceLock<Result<reqwest::Client, String>>,
    pub(super) cache: RwLock<Cache>,
    fetching: tokio::sync::Mutex<()>,
    seen: Mutex<Seen>,
    /// The last tokens checked, for the settings page.
    recent: Mutex<Recent>,
    /// The 10-second wait of the Test button. Shared with the validators built from this one
    /// by [`Self::rebuilt`], so that it is one per server, not one per validator.
    pub(super) probe_wait: Arc<ProbeWait>,
}

impl std::fmt::Debug for Validator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let keys = self.cache.read().unwrap_or_else(|e| e.into_inner()).set.as_ref().map(|s| s.keys.keys.len());
        f.debug_struct("Validator").field("enabled", &self.settings.enabled).field("issuer", &self.settings.issuer).field("cached_keys", &keys).finish()
    }
}

/// Why a token was not accepted, kept for its log line.
enum Fail {
    Unavailable(u64),
    /// Before the signature and the issuer checked out: no claim may be logged.
    Early { reason: String, kid: Option<String>, alg: Option<String> },
    /// After: the claims are the provider's and may be logged.
    Late { reason: String, info: Info },
    NoGrant { reason: String, info: Info },
}

/// What the log line of a checked token says about it.
#[derive(Default)]
struct Info {
    principal: Option<String>,
    name: Option<String>,
    client: Option<String>,
    scopes: Vec<String>,
    groups: Option<Vec<String>>,
    /// How long to remember the token.
    keep: Duration,
}

impl Validator {
    /// Built at start and again for each change of `[mcp.oidc]`. Never contacts the provider
    /// and never fails: with OIDC off or a half-filled configuration it still exists (the Test
    /// button uses it). A `tls_ca` file
    /// that cannot be read shows up later as `Unavailable` (with a log line) and as a failed
    /// check of `probe`.
    pub fn new(settings: OidcSettings) -> Self {
        let mut algs: Vec<(Algorithm, String)> = Vec::new();
        for name in &settings.allowed_algs {
            if let Some(a) = keys::supported_alg(name)
                && !algs.iter().any(|(_, n)| n == name)
            {
                algs.push((a, name.clone()));
            }
        }
        Self {
            settings,
            algs,
            timeout: fetch::DEFAULT_TIMEOUT,
            client: OnceLock::new(),
            cache: RwLock::new(Cache::default()),
            fetching: tokio::sync::Mutex::new(()),
            seen: Mutex::new(Seen::default()),
            recent: Mutex::new(Recent::default()),
            probe_wait: Arc::default(),
        }
    }

    /// A new validator for other settings, as a settings change needs it: the time limit of a
    /// fetch and the wait of the Test button are kept, the key cache, the memory of the
    /// tokens seen and the record of recent sign-ins start empty.
    pub fn rebuilt(&self, settings: OidcSettings) -> Self {
        let mut v = Self::new(settings);
        v.timeout = self.timeout;
        v.probe_wait = self.probe_wait.clone();
        v
    }

    /// The same validator with another time limit for each fetch from the provider (the
    /// default is 10 seconds). For tests.
    pub fn with_fetch_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self.client = OnceLock::new();
        self
    }

    pub fn settings(&self) -> &OidcSettings {
        &self.settings
    }

    /// The last tokens checked (at most 8), newest first: one event per token, as its log
    /// line. A token refused for lack of keys (`Unavailable`) is not in it.
    pub fn recent(&self) -> Vec<SignInEvent> {
        self.recent.lock().unwrap_or_else(|e| e.into_inner()).list()
    }

    fn record(&self, event: SignInEvent) {
        self.recent.lock().unwrap_or_else(|e| e.into_inner()).push(event);
    }

    pub(super) fn client(&self) -> Result<&reqwest::Client, String> {
        self.client.get_or_init(|| fetch::client(&self.settings, self.timeout)).as_ref().map_err(Clone::clone)
    }

    /// Checks a bearer value that was not the shared token. With `settings.enabled == false`
    /// it answers `Invalid` without any work. Never logs the token.
    pub async fn check(&self, token: &str) -> Verdict {
        if !self.settings.enabled {
            return Verdict::Invalid;
        }
        match self.evaluate(token).await {
            Ok((identity, info)) => {
                if self.first_time(token, info.keep) {
                    tracing::info!(
                        target: "simmer::oidc",
                        principal = %identity.caller.principal,
                        name = %info.name.as_deref().unwrap_or("-"),
                        client = %info.client.as_deref().unwrap_or("-"),
                        scopes = %list(&info.scopes),
                        groups = %groups_text(&info.groups),
                        grant = identity.grant.as_str(),
                        "OIDC token accepted at /mcp"
                    );
                    self.record(event(Outcome::Accepted, None, Some(clean(&identity.caller.principal, 120)), &info, Some(identity.grant)));
                }
                Verdict::Accepted(identity)
            }
            Err(Fail::Unavailable(secs)) => Verdict::Unavailable { retry_after_secs: secs },
            Err(Fail::Early { reason, kid, alg }) => {
                if self.first_time(token, seen::REFUSED_FOR) {
                    tracing::warn!(
                        target: "simmer::oidc",
                        reason = %reason,
                        kid = %kid.as_deref().unwrap_or("-"),
                        alg = %alg.as_deref().unwrap_or("-"),
                        "OIDC token refused at /mcp"
                    );
                    self.record(event(Outcome::Refused, Some(reason), None, &Info::default(), None));
                }
                Verdict::Invalid
            }
            Err(Fail::Late { reason, info }) => {
                self.log_refused(token, Outcome::Refused, reason, &info);
                Verdict::Invalid
            }
            Err(Fail::NoGrant { reason, info }) => {
                self.log_refused(token, Outcome::NoGrant, reason, &info);
                Verdict::NoGrant
            }
        }
    }

    fn log_refused(&self, token: &str, outcome: Outcome, reason: String, info: &Info) {
        if self.first_time(token, info.keep) {
            tracing::warn!(
                target: "simmer::oidc",
                reason = %reason,
                principal = %info.principal.as_deref().unwrap_or("-"),
                name = %info.name.as_deref().unwrap_or("-"),
                client = %info.client.as_deref().unwrap_or("-"),
                scopes = %list(&info.scopes),
                groups = %groups_text(&info.groups),
                "OIDC token refused at /mcp"
            );
            self.record(event(outcome, Some(reason), info.principal.clone(), info, None));
        }
    }

    /// Whether this is the first time the token is seen (for its log line), and remembers it.
    pub(super) fn first_time(&self, token: &str, keep: Duration) -> bool {
        self.seen.lock().unwrap_or_else(|e| e.into_inner()).first_time(seen::fingerprint(token), keep, Instant::now())
    }

    async fn evaluate(&self, token: &str) -> Result<(McpIdentity, Info), Fail> {
        let s = &self.settings;
        let early = |reason: &str| Fail::Early { reason: reason.to_string(), kid: None, alg: None };
        if s.issuer.is_empty() || s.audience.is_empty() {
            return Err(early("mcp.oidc.issuer or mcp.oidc.audience is not set"));
        }
        if token.len() > MAX_TOKEN_BYTES {
            return Err(early("longer than 16 KiB"));
        }
        let parts: Vec<&str> = token.split('.').collect();
        if parts.len() != 3 || parts.iter().any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')) {
            return Err(early("not a JWT"));
        }
        let Some(header) = URL_SAFE_NO_PAD.decode(parts[0]).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).and_then(|v| match v {
            Value::Object(o) => Some(o),
            _ => None,
        }) else {
            return Err(early("the header cannot be read"));
        };

        // Header values go to the log cleaned and cut: whoever sent the token chose them.
        let kid_text = header.get("kid").map(|v| clean(&v.as_str().map_or_else(|| v.to_string(), str::to_string), 64));
        let alg_text = header.get("alg").map(|v| clean(&v.as_str().map_or_else(|| v.to_string(), str::to_string), 16));
        let fail = |reason: String| Fail::Early { reason, kid: kid_text.clone(), alg: alg_text.clone() };

        let Some(alg_name) = header.get("alg").and_then(Value::as_str) else {
            return Err(fail("no alg in the header".into()));
        };
        if alg_name.eq_ignore_ascii_case("none") || alg_name.get(..2).is_some_and(|p| p.eq_ignore_ascii_case("HS")) {
            return Err(fail("alg none and HMAC are never accepted".into()));
        }
        let Some(alg) = self.algs.iter().find(|(_, n)| n == alg_name).map(|(a, _)| *a) else {
            return Err(fail("alg is not in mcp.oidc.allowed_algs".into()));
        };
        match header.get("typ") {
            None if s.require_at_jwt => return Err(fail("no typ (require_at_jwt is on)".into())),
            None => {}
            Some(Value::String(t)) => {
                let t = t.to_ascii_lowercase();
                let at_jwt = t == "at+jwt" || t == "application/at+jwt";
                if !(at_jwt || (t == "jwt" && !s.require_at_jwt)) {
                    return Err(fail(if s.require_at_jwt { "typ is not at+jwt (require_at_jwt is on)".into() } else { "typ is not at+jwt or JWT".into() }));
                }
            }
            Some(_) => return Err(fail("typ is not a string".into())),
        }
        for field in ["jku", "x5u", "jwk"] {
            if header.contains_key(field) {
                return Err(fail(format!("the header names a key of its own ({field})")));
            }
        }
        let kid = match header.get("kid") {
            None => None,
            Some(Value::String(k)) => Some(k.as_str()),
            Some(_) => return Err(fail("kid is not a string".into())),
        };

        let key = match self.key_for(alg, alg_name, kid).await {
            Ok(k) => k,
            Err(KeyMiss::Unavailable(secs)) => return Err(Fail::Unavailable(secs)),
            Err(KeyMiss::NoKey(reason)) => return Err(fail(reason.into())),
        };

        // A Validation for this token's algorithm only: one of another family than the key
        // fails in the crate (InvalidAlgorithm). The crate's required claims replace its
        // default set, so exp is named again.
        let mut v = Validation::new(alg);
        v.leeway = s.clock_skew_secs;
        v.validate_exp = true;
        v.validate_nbf = true;
        v.validate_aud = true;
        v.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        v.set_issuer(&[s.issuer.as_str()]);
        v.set_audience(&s.audience);
        let claims = match jsonwebtoken::decode::<Map<String, Value>>(token, &key, &v) {
            Ok(d) => d.claims,
            Err(e) if matches!(e.kind(), jsonwebtoken::errors::ErrorKind::InvalidAudience) => return Err(fail(self.audience_reason(token, &key, &v))),
            Err(e) => return Err(fail(decode_reason(e.kind()))),
        };
        // The crate also takes an array `iss` that holds the issuer; one string, byte for byte.
        if claims.get("iss").and_then(Value::as_str) != Some(s.issuer.as_str()) {
            return Err(fail("wrong issuer".into()));
        }

        // From here the claims are the provider's, and the log line may show them.
        let now = jsonwebtoken::get_current_timestamp();
        let exp = claims.get("exp").and_then(Value::as_u64).unwrap_or(now);
        let mut info = Info {
            name: claims.get(s.username_claim.as_deref().unwrap_or("preferred_username")).or_else(|| claims.get("preferred_username")).and_then(Value::as_str).map(|n| clean(n, 64)),
            client: claims::client(&claims).ok().map(|c| clean(&c, 64)),
            scopes: claims::scopes(&claims),
            groups: s.groups_claim.as_deref().map(|g| claims::groups(&claims, g)),
            keep: Duration::from_secs(exp.saturating_add(s.clock_skew_secs).saturating_sub(now).max(60)),
            principal: None,
        };
        let late = |reason: &str, info: Info| Fail::Late { reason: reason.to_string(), info };

        match claims.get("iat") {
            None => {}
            Some(Value::Number(n)) if n.as_f64().is_some_and(|t| t <= now.saturating_add(s.clock_skew_secs) as f64) => {}
            Some(Value::Number(_)) => return Err(late("iat is in the future", info)),
            Some(_) => return Err(late("iat is not a number", info)),
        }
        let sub = match claims.get("sub") {
            Some(Value::String(x)) if !x.is_empty() => x.as_str(),
            _ => return Err(late("sub is empty or not a string", info)),
        };
        // An ID token, not an access token (module docs). `nonce` is not looked at.
        if let Some(c) = ["at_hash", "c_hash"].into_iter().find(|c| claims.contains_key(*c)) {
            return Err(late(&format!("an ID token, not an access token ({c})"), info));
        }
        if claims.get("typ").and_then(Value::as_str).is_some_and(|t| t.eq_ignore_ascii_case("ID")) {
            return Err(late("an ID token, not an access token (typ ID)", info));
        }
        let at_jwt = header.get("typ").and_then(Value::as_str).is_some_and(|t| t.eq_ignore_ascii_case("at+jwt") || t.eq_ignore_ascii_case("application/at+jwt"));
        let scope_claim = ["scope", "scp"].iter().any(|c| matches!(claims.get(*c), Some(Value::String(_) | Value::Array(_))));
        if !at_jwt && !scope_claim {
            return Err(late("not marked as an access token (no at+jwt type and no scope claim): an ID token?", info));
        }
        if !s.allowed_clients.is_empty() {
            match claims::client(&claims) {
                Err(why) => return Err(late(why, info)),
                Ok(c) if !s.allowed_clients.iter().any(|a| *a == c) => return Err(late("the client is not in mcp.oidc.allowed_clients", info)),
                Ok(_) => {}
            }
        }
        let caller = match claims::principal(s, &claims, sub) {
            Ok(c) => c,
            Err(why) => return Err(late(why, info)),
        };
        info.principal = Some(clean(&caller.principal, 120));
        let groups = info.groups.clone().unwrap_or_default();
        match claims::grant(s, &info.scopes, &groups) {
            Some(grant) => Ok((McpIdentity { caller, grant }, info)),
            None => {
                let reason = no_grant_reason(s, &info.scopes, &groups);
                Err(Fail::NoGrant { reason, info })
            }
        }
    }

    /// The reason for a token of another audience: which audience it is for, when its signature
    /// and its issuer check out without the audience. Otherwise plain `wrong audience`, so
    /// that nothing of a token from elsewhere is shown.
    fn audience_reason(&self, token: &str, key: &jsonwebtoken::DecodingKey, v: &Validation) -> String {
        let mut v = v.clone();
        v.validate_aud = false;
        let Ok(d) = jsonwebtoken::decode::<Map<String, Value>>(token, key, &v) else {
            return "wrong audience".into();
        };
        if d.claims.get("iss").and_then(Value::as_str) != Some(self.settings.issuer.as_str()) {
            return "wrong audience".into();
        }
        let values: Vec<&str> = match d.claims.get("aud") {
            Some(Value::String(a)) => vec![a.as_str()],
            Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect(),
            _ => vec![],
        };
        let values: Vec<String> = values.into_iter().map(|a| clean(a, 120)).filter(|a| !a.is_empty()).take(5).collect();
        format!("wrong audience (the token is for: {})", if values.is_empty() { "none".to_string() } else { values.join(", ") })
    }

    /// The keys, if there are any that may still be used, with the cache's generation.
    fn usable_set(&self) -> (Option<Arc<CachedSet>>, u64) {
        let c = self.cache.read().unwrap_or_else(|e| e.into_inner());
        let ttl = Duration::from_secs(self.settings.jwks_cache_ttl_secs);
        (c.set.clone().filter(|s| s.fetched.elapsed() < ttl), c.generation)
    }

    fn may_fetch(&self, c: &Cache) -> bool {
        c.last_attempt.is_none_or(|t| t.elapsed() >= Duration::from_secs(self.settings.jwks_min_refresh_secs))
    }

    /// Seconds until the next fetch is allowed, at least 1.
    fn retry_after(&self) -> u64 {
        let c = self.cache.read().unwrap_or_else(|e| e.into_inner());
        let window = Duration::from_secs(self.settings.jwks_min_refresh_secs);
        let left = c.last_attempt.map_or(Duration::ZERO, |t| window.saturating_sub(t.elapsed()));
        left.as_secs_f64().ceil().max(1.0) as u64
    }

    async fn key_for(&self, alg: Algorithm, name: &str, kid: Option<&str>) -> Result<jsonwebtoken::DecodingKey, KeyMiss> {
        let (set, generation) = self.usable_set();
        if let Some(set) = &set {
            match keys::select(&set.keys, alg, name, kid) {
                Selection::One(k) => return Ok(k.decoding.clone()),
                Selection::Many => return Err(KeyMiss::NoKey("more than one key fits")),
                Selection::None => {}
            }
        }
        {
            let _one_at_a_time = self.fetching.lock().await;
            let fetch = {
                let c = self.cache.read().unwrap_or_else(|e| e.into_inner());
                // Someone else fetched while this request waited: look at their result.
                c.generation == generation && self.may_fetch(&c)
            };
            if fetch {
                self.refresh().await;
            }
        }
        let (set, _) = self.usable_set();
        let Some(set) = set else {
            return Err(KeyMiss::Unavailable(self.retry_after()));
        };
        match keys::select(&set.keys, alg, name, kid) {
            Selection::One(k) => Ok(k.decoding.clone()),
            Selection::Many => Err(KeyMiss::NoKey("more than one key fits")),
            Selection::None if kid.is_some() => Err(KeyMiss::NoKey("no key with this kid fits")),
            Selection::None => Err(KeyMiss::NoKey("no key fits")),
        }
    }

    /// One fetch of the documents. Called with `fetching` held.
    async fn refresh(&self) {
        self.cache.write().unwrap_or_else(|e| e.into_inner()).last_attempt = Some(Instant::now());
        let result = self.fetch_keys().await;
        let mut c = self.cache.write().unwrap_or_else(|e| e.into_inner());
        c.generation += 1;
        match result {
            Ok((set, from)) => {
                tracing::info!(target: "simmer::oidc", host = %from, keys = set.keys.len(), skipped = set.skipped, "OIDC: the provider's keys were fetched");
                c.set = Some(Arc::new(CachedSet { keys: set, fetched: Instant::now() }));
            }
            Err(e) => {
                let kept = c.set.as_ref().is_some_and(|s| s.fetched.elapsed() < Duration::from_secs(self.settings.jwks_cache_ttl_secs));
                if kept {
                    tracing::warn!(target: "simmer::oidc", error = %e, "OIDC: the provider's keys could not be fetched again; the cached keys stay in use until they expire");
                } else {
                    tracing::warn!(target: "simmer::oidc", error = %e, "OIDC: the provider's keys could not be fetched; sign-in tokens at /mcp are answered with 503 until they can");
                }
            }
        }
    }

    /// The discovery document (unless `jwks_url` is set) and the key set, checked. Returns
    /// the keys and the host they came from.
    async fn fetch_keys(&self) -> Result<(KeySet, String), String> {
        let s = &self.settings;
        let client = self.client()?;
        let jwks = match &s.jwks_url {
            Some(u) => u.clone(),
            None => {
                let doc = fetch::get_json(client, &s.discovery_address(), s.allow_insecure_provider, "discovery document").await.map_err(|e| e.to_string())?;
                check_issuer(&doc, &s.issuer)?;
                match doc.get("jwks_uri") {
                    Some(Value::String(u)) => u.clone(),
                    _ => return Err("the discovery document has no jwks_uri".into()),
                }
            }
        };
        let doc = fetch::get_json(client, &jwks, s.allow_insecure_provider, "key set").await.map_err(|e: FetchError| e.to_string())?;
        let set = keys::parse_set(&doc)?;
        let host = fetch::host_of(&jwks);
        if !set.keys.iter().any(|k| self.algs.iter().any(|(a, n)| k.fits(*a, n))) {
            return Err(format!("the key set from {host} holds no key usable with mcp.oidc.allowed_algs ({} entries skipped)", set.skipped));
        }
        Ok((set, host))
    }
}

#[cfg(test)]
impl Validator {
    /// Puts a key set into the cache as if it had just been fetched.
    pub(super) fn install_keys(&self, doc: &Value) {
        let set = keys::parse_set(doc.as_object().unwrap()).unwrap();
        let mut c = self.cache.write().unwrap();
        c.set = Some(Arc::new(CachedSet { keys: set, fetched: Instant::now() }));
        c.last_attempt = Some(Instant::now());
        c.generation += 1;
    }
}

enum KeyMiss {
    Unavailable(u64),
    NoKey(&'static str),
}

/// The discovery document's `issuer` must equal the configured one, byte for byte: a document
/// from the wrong place could otherwise bring its own keys.
pub(super) fn check_issuer(doc: &Map<String, Value>, issuer: &str) -> Result<(), String> {
    match doc.get("issuer").and_then(Value::as_str) {
        Some(i) if i == issuer => Ok(()),
        Some(i) => Err(format!("the discovery document names the issuer {:?}, but mcp.oidc.issuer is {:?}; they must be equal byte for byte (a trailing slash counts)", clean(i, 200), issuer)),
        None => Err("the discovery document has no issuer".into()),
    }
}

fn decode_reason(kind: &jsonwebtoken::errors::ErrorKind) -> String {
    use jsonwebtoken::errors::ErrorKind as K;
    match kind {
        K::InvalidSignature => "bad signature".into(),
        K::ExpiredSignature => "expired".into(),
        K::ImmatureSignature => "not valid yet (nbf)".into(),
        K::InvalidIssuer => "wrong issuer".into(),
        K::InvalidAudience => "wrong audience".into(),
        K::MissingRequiredClaim(c) => format!("no {} claim", clean(c, 8)),
        K::InvalidClaimFormat(c) => format!("the {} claim cannot be read", clean(c, 8)),
        K::InvalidAlgorithm => "the algorithm does not fit the key".into(),
        _ => "the token cannot be read".into(),
    }
}

fn no_grant_reason(s: &OidcSettings, scopes: &[String], groups: &[String]) -> String {
    if !s.scopes_on() && !s.groups_on() {
        return "no grant: no permission rule is configured".into();
    }
    let mut why = Vec::new();
    if s.scopes_on() && claims::grant(&OidcSettings { groups_claim: None, ..s.clone() }, scopes, &[]).is_none() {
        why.push("no matching scope");
    }
    if s.groups_on() && claims::grant(&OidcSettings { scope_read: None, scope_write: None, ..s.clone() }, &[], groups).is_none() {
        why.push("no matching group");
    }
    format!("no grant: {}", why.join(", "))
}

/// One line, no control characters, at most `max` bytes (cut on a character boundary, with
/// an ellipsis): for anything that goes into a log line or a message from outside.
pub(crate) fn clean(s: &str, max: usize) -> String {
    let one: String = s.chars().map(|c| if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') { ' ' } else { c }).collect();
    let mut out = one.split_whitespace().collect::<Vec<_>>().join(" ");
    if out.len() > max {
        let mut end = max;
        while !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
        out.push('…');
    }
    out
}

/// A list for a log line: at most 20 items of at most 64 bytes, or `none`.
fn list(items: &[String]) -> String {
    if items.is_empty() {
        return "none".into();
    }
    let mut out = items.iter().take(20).map(|i| clean(i, 64)).collect::<Vec<_>>().join(", ");
    if items.len() > 20 {
        out.push_str(&format!(" (+{} more)", items.len() - 20));
    }
    out
}

/// A list for the record of recent sign-ins: at most 20 items of at most 64 bytes, as in the
/// log line.
fn short_list(items: &[String]) -> Vec<String> {
    items.iter().take(20).map(|i| clean(i, 64)).collect()
}

/// The record of one token, with the values of its log line.
fn event(outcome: Outcome, reason: Option<String>, principal: Option<String>, info: &Info, grant: Option<McpGrant>) -> SignInEvent {
    SignInEvent {
        at: chrono::Utc::now(),
        outcome,
        reason,
        principal,
        name: info.name.clone(),
        client: info.client.clone(),
        scopes: short_list(&info.scopes),
        groups: info.groups.as_deref().map(short_list),
        grant,
    }
}

fn groups_text(groups: &Option<Vec<String>>) -> String {
    match groups {
        None => "off".into(),
        Some(g) => list(g),
    }
}

#[cfg(test)]
#[path = "validator_tests.rs"]
mod tests;
