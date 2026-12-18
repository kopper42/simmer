//! The `[mcp.oidc]` settings.
//!
//! Most of them are live: an administrator changes them on the settings page, and the next
//! request uses them (`setup::change::live_merge` takes them over with
//! [`OidcSettings::live_merge`], and the service builds a new validator). The rest are about
//! fetching keys and checking tokens in detail and are read at start only; they are changed in
//! the config file and need a restart ([`OidcSettings::live_merge`] names both kinds).
//! `mcp.mode` is a setting of its own, which is why the functions that depend on the mode take
//! it as an argument.

use std::path::PathBuf;

use serde_json::{json, Value};

use super::providers::Provider;
use crate::features::McpMode;

/// The path of the RFC 9728 document for `/mcp`. The root form is [`METADATA_PATH_ROOT`].
pub const METADATA_PATH: &str = "/.well-known/oauth-protected-resource/mcp";
pub const METADATA_PATH_ROOT: &str = "/.well-known/oauth-protected-resource";

pub const DEFAULT_GROUP_READ: &str = "simmer-reader";
pub const DEFAULT_GROUP_WRITE: &str = "simmer-writer";
pub const DEFAULT_ALGS: &[&str] = &["RS256", "ES256", "EdDSA"];

/// `[mcp.oidc]` as the process uses it. With `enabled = false` nothing about `/mcp`
/// changes; the other fields are still loaded, so that the Test button of the settings page
/// can try a configuration before it is switched on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OidcSettings {
    pub enabled: bool,
    /// The provider in use, when it is one Simmer was tried with (`mcp.oidc.provider`). It
    /// sets the default of the advertised scopes, the notes of the Test button and the
    /// examples on the settings page; checking a token does not depend on it.
    pub provider: Option<Provider>,
    /// Must equal the token's `iss` and the discovery document's `issuer`, byte for byte.
    /// Empty when unset.
    pub issuer: String,
    /// Unset: `issuer` + `/.well-known/openid-configuration` ([`Self::discovery_address`]).
    pub discovery_url: Option<String>,
    /// Unset: the `jwks_uri` of the discovery document.
    pub jwks_url: Option<String>,
    /// The audiences a token may carry. Unset: `resource` alone, worked out by the loader.
    /// Required when enabled.
    pub audience: Vec<String>,
    /// The address of `/mcp` as clients type it: `mcp.oidc.resource`, else `PUBLIC_ORIGIN` +
    /// `/mcp`. Worked out once by the loader, never from a request's `Host`. `None` when
    /// neither is set (then OIDC cannot be enabled).
    pub resource: Option<String>,
    pub allowed_algs: Vec<String>,
    pub require_at_jwt: bool,
    pub jwks_cache_ttl_secs: u64,
    pub jwks_min_refresh_secs: u64,
    pub clock_skew_secs: u64,
    /// The scope names that authorize. No defaults: unset means scopes give no grant rule.
    pub scope_read: Option<String>,
    pub scope_write: Option<String>,
    /// What clients are told to request. Unset: see [`Self::advertised_scopes`].
    pub scopes_advertised: Option<Vec<String>>,
    /// Setting this switches the group mapping on.
    pub groups_claim: Option<String>,
    pub group_read: String,
    pub group_write: String,
    /// Unset: the principal is `oidc:<sub>`.
    pub username_claim: Option<String>,
    /// Allowlist for `azp` / `client_id`. Empty: not checked.
    pub allowed_clients: Vec<String>,
    /// A private CA for fetching the discovery document and the keys.
    pub tls_ca: Option<PathBuf>,
    /// Inbound rule (clients to Simmer). `false` waives both the start-up check of
    /// `resource` and the per-request check behind a trusted proxy.
    pub require_https: bool,
    /// Outbound rule (Simmer to the provider): `true` allows `http://` beyond loopback.
    pub allow_insecure_provider: bool,
    /// `false`: while OIDC is on, the shared token is not accepted and not generated.
    /// Read it through [`Self::shared_token_on`].
    pub shared_token: bool,
}

impl Default for OidcSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            provider: None,
            issuer: String::new(),
            discovery_url: None,
            jwks_url: None,
            audience: vec![],
            resource: None,
            allowed_algs: DEFAULT_ALGS.iter().map(|a| a.to_string()).collect(),
            require_at_jwt: false,
            jwks_cache_ttl_secs: 3600,
            jwks_min_refresh_secs: 60,
            clock_skew_secs: 60,
            scope_read: None,
            scope_write: None,
            scopes_advertised: None,
            groups_claim: None,
            group_read: DEFAULT_GROUP_READ.into(),
            group_write: DEFAULT_GROUP_WRITE.into(),
            username_claim: None,
            allowed_clients: vec![],
            tls_ca: None,
            require_https: true,
            allow_insecure_provider: false,
            shared_token: true,
        }
    }
}

impl OidcSettings {
    /// Whether the shared token is a way into `/mcp`. It always is while OIDC is off: the
    /// switch `mcp.oidc.shared_token` counts only together with `enabled`.
    pub fn shared_token_on(&self) -> bool {
        !self.enabled || self.shared_token
    }

    /// These settings with the live part of `new` in them: the settings an administrator
    /// changes on the settings page follow `new`, the ones that are read at start only keep
    /// the value of `self` (what the process started with). `new` comes from the loader, so its
    /// `resource` and `audience` are the values the loader worked out.
    ///
    /// Live (the group `mcp_oidc` of `crate::setup::change::GROUPS`): `enabled`, `provider`, `issuer`,
    /// `resource`, `scope_read`, `scope_write`, `scopes_advertised`, `groups_claim`,
    /// `group_read`, `group_write`, `username_claim`, `shared_token`, `audience`,
    /// `require_at_jwt`, `tls_ca`. At start only: `discovery_url`, `jwks_url`,
    /// `allowed_algs`, `jwks_cache_ttl_secs`, `jwks_min_refresh_secs`, `clock_skew_secs`,
    /// `allowed_clients`, `require_https`, `allow_insecure_provider`.
    pub fn live_merge(&self, new: &OidcSettings) -> OidcSettings {
        // spelled out field by field, so that a new field cannot be forgotten here
        let OidcSettings {
            enabled,
            provider,
            issuer,
            discovery_url: _,
            jwks_url: _,
            audience,
            resource,
            allowed_algs: _,
            require_at_jwt,
            jwks_cache_ttl_secs: _,
            jwks_min_refresh_secs: _,
            clock_skew_secs: _,
            scope_read,
            scope_write,
            scopes_advertised,
            groups_claim,
            group_read,
            group_write,
            username_claim,
            allowed_clients: _,
            tls_ca,
            require_https: _,
            allow_insecure_provider: _,
            shared_token,
        } = new.clone();
        OidcSettings {
            enabled,
            provider,
            issuer,
            audience,
            resource,
            require_at_jwt,
            scope_read,
            scope_write,
            scopes_advertised,
            groups_claim,
            group_read,
            group_write,
            username_claim,
            tls_ca,
            shared_token,
            ..self.clone()
        }
    }

    /// Whether group names take part in the grant (`groups_claim` is set).
    pub fn groups_on(&self) -> bool {
        self.groups_claim.is_some()
    }

    /// Whether scope names take part in the grant (at least one scope name is set).
    pub fn scopes_on(&self) -> bool {
        self.scope_read.is_some() || self.scope_write.is_some()
    }

    /// Where the discovery document is fetched: `discovery_url`, else the issuer with
    /// `/.well-known/openid-configuration`, joined with exactly one slash.
    pub fn discovery_address(&self) -> String {
        match &self.discovery_url {
            Some(u) => u.clone(),
            None => format!("{}/.well-known/openid-configuration", self.issuer.trim_end_matches('/')),
        }
    }

    /// What clients are told to request: `scopes_advertised` when set, else the read scope,
    /// plus the write scope while the server's mode is read-write, followed by the scopes of
    /// the chosen provider ([`super::providers::ProviderInfo::scopes`]), each once.
    pub fn advertised_scopes(&self, mode: McpMode) -> Vec<String> {
        if let Some(list) = &self.scopes_advertised {
            return list.clone();
        }
        let mut out = Vec::new();
        if let Some(r) = &self.scope_read {
            out.push(r.clone());
        }
        if mode == McpMode::ReadWrite {
            if let Some(w) = &self.scope_write {
                if !out.contains(w) {
                    out.push(w.clone());
                }
            }
        }
        for extra in self.provider.map_or(&[][..], |p| p.info().scopes) {
            if !out.iter().any(|o| o == extra) {
                out.push(extra.to_string());
            }
        }
        out
    }

    /// The address of the RFC 9728 document: the origin of `resource` (not `PUBLIC_ORIGIN`,
    /// in case the two differ) with [`METADATA_PATH`]. `None` without a usable `resource`.
    pub fn metadata_url(&self) -> Option<String> {
        let u = url::Url::parse(self.resource.as_deref()?).ok()?;
        let origin = u.origin();
        origin.is_tuple().then(|| format!("{}{METADATA_PATH}", origin.ascii_serialization()))
    }

    /// The RFC 9728 document. `None` while OIDC is off (the routes then answer 404).
    pub fn metadata(&self, mode: McpMode) -> Option<Value> {
        if !self.enabled {
            return None;
        }
        Some(json!({
            "resource": self.resource.as_deref()?,
            "authorization_servers": [self.issuer],
            "scopes_supported": self.advertised_scopes(mode),
            "bearer_methods_supported": ["header"],
            "resource_name": "Simmer",
        }))
    }

    /// The value of `WWW-Authenticate` for `/mcp`.
    ///
    /// - OIDC off, or `mode` is `Off`: the bare `Bearer`, as before OIDC existed. With the
    ///   mode off a sign-in would only end at 403 `mcp_off`.
    /// - Otherwise: `Bearer realm="simmer"`, then `error` (`invalid_token` when a token was
    ///   sent and refused, `insufficient_scope` for a token without a grant, `None` when no
    ///   token was sent), then `resource_metadata` and `scope` (left out when the list is
    ///   empty), both always in double quotes.
    pub fn challenge(&self, mode: McpMode, error: Option<&str>) -> String {
        let Some(meta) = self.metadata_url().filter(|_| self.enabled && mode != McpMode::Off) else {
            return "Bearer".into();
        };
        let mut out = String::from("Bearer realm=\"simmer\"");
        if let Some(e) = error {
            out.push_str(&format!(", error=\"{}\"", quoted(e)));
        }
        out.push_str(&format!(", resource_metadata=\"{}\"", quoted(&meta)));
        let scopes = self.advertised_scopes(mode);
        if !scopes.is_empty() {
            out.push_str(&format!(", scope=\"{}\"", quoted(&scopes.join(" "))));
        }
        out
    }

    /// The `oidc` field of `GET /api/mcp/connection`. Only what the metadata document
    /// already makes public.
    ///
    /// `{"enabled": bool, "issuer": text or null, "shared_token": bool}`; `issuer` is null
    /// while OIDC is off, and `shared_token` is [`Self::shared_token_on`].
    pub fn connection_json(&self) -> Value {
        json!({
            "enabled": self.enabled,
            "issuer": self.enabled.then(|| self.issuer.clone()),
            "shared_token": self.shared_token_on(),
        })
    }

    /// The `oidc` field of the settings page's state (`state.mcp.oidc`, administrators
    /// only): the settings the server uses now, with the values it works out itself
    /// (`resource`, `audience`) filled in. No setting here is a secret.
    ///
    /// `provider` is the chosen id or null; `providers` is the table of
    /// [`super::providers`], in the order of [`Provider::ALL`]: `{id, name, issuer_example,
    /// issuer_hint, at_jwt, scopes, audience ("resource" or "client_id"), groups_claim,
    /// username_claim, setup}`. `scopes_advertised` is the list in effect.
    pub fn state_json(&self, mode: McpMode) -> Value {
        let opt = |v: &Option<String>| v.clone().map(Value::String).unwrap_or(Value::Null);
        let providers: Vec<Value> = Provider::ALL
            .iter()
            .map(|p| {
                let i = p.info();
                json!({
                    "id": i.id,
                    "name": i.name,
                    "issuer_example": i.issuer_example,
                    "issuer_hint": i.issuer_hint,
                    "at_jwt": i.at_jwt,
                    "scopes": i.scopes,
                    "audience": i.audience.as_str(),
                    "groups_claim": i.groups_claim,
                    "username_claim": i.username_claim,
                    "setup": i.setup,
                })
            })
            .collect();
        json!({
            "enabled": self.enabled,
            "provider": self.provider.map(Provider::id),
            "providers": providers,
            "issuer": if self.issuer.is_empty() { Value::Null } else { Value::String(self.issuer.clone()) },
            "resource": opt(&self.resource),
            "audience": self.audience,
            "scope_read": opt(&self.scope_read),
            "scope_write": opt(&self.scope_write),
            "scopes_advertised": self.advertised_scopes(mode),
            "groups_claim": opt(&self.groups_claim),
            "group_read": self.group_read,
            "group_write": self.group_write,
            "username_claim": opt(&self.username_claim),
            "allowed_clients": self.allowed_clients,
            "require_at_jwt": self.require_at_jwt,
            "require_https": self.require_https,
            "allow_insecure_provider": self.allow_insecure_provider,
            "shared_token": self.shared_token_on(),
        })
    }
}

/// Every algorithm `mcp.oidc.allowed_algs` may name: the ones the validator checks signatures
/// with. Asymmetric ones only, written as there.
pub const KNOWN_ALGS: &[&str] = super::SUPPORTED_ALGS;

/// The largest `mcp.oidc.clock_skew_secs`: ten minutes. More would keep an expired token
/// usable for longer than any provider means.
pub const MAX_CLOCK_SKEW_SECS: u64 = 600;

impl OidcSettings {
    /// Read `[mcp.oidc]`. `get` gives a setting's value by its name (`MCP_OIDC_ISSUER`; an
    /// empty value counts as unset), `public_origin` is the normalised `PUBLIC_ORIGIN`, from
    /// which `resource` is worked out when `mcp.oidc.resource` is unset. An unset `audience`
    /// is `resource` alone, when that is known.
    ///
    /// Only the syntax of values is refused here (a number that is no number, a boolean that is
    /// no boolean). Whether the settings make sense together is [`Self::problems`]; the loader
    /// refuses them through [`Self::validate`], only while `enabled` is true.
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>, public_origin: Option<&str>) -> anyhow::Result<Self> {
        use crate::config::{parse_bool, parse_list, parse_num};
        let d = Self::default();
        let get = |name: &str| get(name).filter(|v| !v.trim().is_empty());
        let text = |name: &str| get(name).map(|v| v.trim().to_string());
        let list = |name: &str| get(name).map(|v| parse_list(Some(v)));
        let flag = |name: &str, default: bool| match get(name) {
            None => Ok(default),
            v => parse_bool(name, v),
        };
        let resource = text("MCP_OIDC_RESOURCE").or_else(|| public_origin.map(|o| format!("{}/mcp", o.trim_end_matches('/'))));
        Ok(Self {
            enabled: flag("MCP_OIDC_ENABLED", d.enabled)?,
            provider: match text("MCP_OIDC_PROVIDER") {
                None => None,
                Some(v) => Some(Provider::parse(&v).ok_or_else(|| anyhow::anyhow!("MCP_OIDC_PROVIDER={v:?} is not one of {}; leave it empty for another provider", Provider::ids()))?),
            },
            issuer: text("MCP_OIDC_ISSUER").unwrap_or_default(),
            discovery_url: text("MCP_OIDC_DISCOVERY_URL"),
            jwks_url: text("MCP_OIDC_JWKS_URL"),
            audience: list("MCP_OIDC_AUDIENCE").filter(|l| !l.is_empty()).unwrap_or_else(|| resource.iter().cloned().collect()),
            resource,
            allowed_algs: list("MCP_OIDC_ALLOWED_ALGS").unwrap_or(d.allowed_algs),
            require_at_jwt: flag("MCP_OIDC_REQUIRE_AT_JWT", d.require_at_jwt)?,
            jwks_cache_ttl_secs: parse_num("MCP_OIDC_JWKS_CACHE_TTL_SECS", get("MCP_OIDC_JWKS_CACHE_TTL_SECS"), d.jwks_cache_ttl_secs)?,
            jwks_min_refresh_secs: parse_num("MCP_OIDC_JWKS_MIN_REFRESH_SECS", get("MCP_OIDC_JWKS_MIN_REFRESH_SECS"), d.jwks_min_refresh_secs)?,
            clock_skew_secs: parse_num("MCP_OIDC_CLOCK_SKEW_SECS", get("MCP_OIDC_CLOCK_SKEW_SECS"), d.clock_skew_secs)?,
            scope_read: text("MCP_OIDC_SCOPE_READ"),
            scope_write: text("MCP_OIDC_SCOPE_WRITE"),
            scopes_advertised: list("MCP_OIDC_SCOPES_ADVERTISED").filter(|l| !l.is_empty()),
            groups_claim: text("MCP_OIDC_GROUPS_CLAIM"),
            group_read: text("MCP_OIDC_GROUP_READ").unwrap_or(d.group_read),
            group_write: text("MCP_OIDC_GROUP_WRITE").unwrap_or(d.group_write),
            username_claim: text("MCP_OIDC_USERNAME_CLAIM"),
            allowed_clients: list("MCP_OIDC_ALLOWED_CLIENTS").unwrap_or_default(),
            tls_ca: text("MCP_OIDC_TLS_CA").map(PathBuf::from),
            require_https: flag("MCP_OIDC_REQUIRE_HTTPS", d.require_https)?,
            allow_insecure_provider: flag("MCP_OIDC_ALLOW_INSECURE_PROVIDER", d.allow_insecure_provider)?,
            shared_token: flag("MCP_OIDC_SHARED_TOKEN", d.shared_token)?,
        })
    }

    /// What is wrong with these settings for switching OIDC on, one sentence each; empty
    /// when nothing is. It does not look at `enabled` (the Test button asks it of a
    /// configuration that is still off) and contacts nothing.
    pub fn problems(&self) -> Vec<String> {
        let mut p = Vec::new();
        if self.issuer.is_empty() {
            p.push("mcp.oidc.issuer is not set: it is the address of the OIDC provider".to_string());
        }
        // the address of /mcp before the audience: an unset audience is that address, so with
        // neither known the address is the one thing to set
        match self.resource.as_deref() {
            None => p.push("mcp.oidc.resource is not set and neither is PUBLIC_ORIGIN, so the address of /mcp is not known: set one of them".to_string()),
            Some(r) => {
                p.extend(self.resource_problem(r));
                if self.audience.is_empty() {
                    p.push("mcp.oidc.audience is empty: name the audience the provider puts into its tokens, usually the address of /mcp".to_string());
                }
            }
        }
        for (key, value) in [("mcp.oidc.issuer", Some(self.issuer.as_str()).filter(|v| !v.is_empty())), ("mcp.oidc.discovery_url", self.discovery_url.as_deref()), ("mcp.oidc.jwks_url", self.jwks_url.as_deref())] {
            if let Some(v) = value {
                p.extend(self.provider_address_problem(key, v));
            }
        }
        if !self.scopes_on() && !self.groups_on() {
            p.push("no permission rule is set: set mcp.oidc.scope_read or mcp.oidc.scope_write, or mcp.oidc.groups_claim. Without one no token could be granted anything".to_string());
        }
        if self.allowed_algs.is_empty() {
            p.push(format!("mcp.oidc.allowed_algs is empty: name at least one of {}", KNOWN_ALGS.join(", ")));
        }
        for alg in &self.allowed_algs {
            if KNOWN_ALGS.contains(&alg.as_str()) {
                continue;
            }
            p.push(if alg.eq_ignore_ascii_case("none") {
                "mcp.oidc.allowed_algs names none: an unsigned token proves nothing and is never accepted".to_string()
            } else if alg.to_ascii_uppercase().starts_with("HS") {
                format!("mcp.oidc.allowed_algs names {alg}: it is a symmetric algorithm, whose key is a shared secret, and is not accepted")
            } else {
                format!("mcp.oidc.allowed_algs names {alg:?}, which is not one of {} (written exactly so)", KNOWN_ALGS.join(", "))
            });
        }
        if self.groups_on() {
            if self.group_read.is_empty() {
                p.push("mcp.oidc.group_read is empty while mcp.oidc.groups_claim is set".to_string());
            }
            if self.group_write.is_empty() {
                p.push("mcp.oidc.group_write is empty while mcp.oidc.groups_claim is set".to_string());
            }
        }
        if self.jwks_cache_ttl_secs < 1 {
            p.push("mcp.oidc.jwks_cache_ttl_secs must be at least 1".to_string());
        }
        if self.jwks_min_refresh_secs < 1 {
            p.push("mcp.oidc.jwks_min_refresh_secs must be at least 1".to_string());
        }
        if self.clock_skew_secs > MAX_CLOCK_SKEW_SECS {
            p.push(format!("mcp.oidc.clock_skew_secs is {}: it may be at most {MAX_CLOCK_SKEW_SECS}", self.clock_skew_secs));
        }
        p
    }

    /// Refuse the settings when OIDC is on and [`Self::problems`] finds anything. With
    /// `enabled = false` a half-filled configuration loads.
    pub fn validate(&self) -> anyhow::Result<()> {
        if !self.enabled {
            return Ok(());
        }
        let p = self.problems();
        if p.is_empty() {
            return Ok(());
        }
        // what is missing comes first and the switch last: the settings page marks the first
        // setting a refusal names, and the switch is the least useful one to point at
        anyhow::bail!("sign-in with an OIDC provider cannot be on with these settings: {} (mcp.oidc.enabled is true)", p.join("; "))
    }

    /// What `check-config` and the start-up log say about these settings.
    pub fn warnings(&self) -> Vec<String> {
        let mut w = Vec::new();
        if !self.enabled {
            return w;
        }
        if !self.require_https {
            w.push("mcp.oidc.require_https is false: sign-in tokens for /mcp may travel unencrypted on this install".to_string());
        }
        if self.allow_insecure_provider {
            w.push("mcp.oidc.allow_insecure_provider is true: the provider's keys may be fetched without TLS, so anyone on the way could swap them".to_string());
        }
        w
    }

    fn resource_problem(&self, r: &str) -> Option<String> {
        let Ok(u) = url::Url::parse(r) else {
            return Some(format!("mcp.oidc.resource {r:?} is not an address"));
        };
        if !matches!(u.scheme(), "http" | "https") || u.host().is_none() {
            return Some(format!("mcp.oidc.resource {r:?} must be an http:// or https:// address with a host"));
        }
        if !u.username().is_empty() || u.password().is_some() || u.query().is_some() || u.fragment().is_some() {
            return Some(format!("mcp.oidc.resource {r:?} may not hold a user name, a password, a query (?) or a fragment (#)"));
        }
        if self.require_https && u.scheme() != "https" {
            return Some(format!(
                "mcp.oidc.resource {r:?} must be an https:// address. On a private network without HTTPS, set mcp.oidc.require_https = false (sign-in tokens then travel unencrypted)"
            ));
        }
        None
    }

    fn provider_address_problem(&self, key: &str, v: &str) -> Option<String> {
        let Ok(u) = url::Url::parse(v) else {
            return Some(format!("{key} {v:?} is not an address"));
        };
        if !matches!(u.scheme(), "http" | "https") || u.host().is_none() {
            return Some(format!("{key} {v:?} must be an https:// address with a host"));
        }
        if !u.username().is_empty() || u.password().is_some() {
            return Some(format!("{key} {v:?} may not hold a user name or a password"));
        }
        if u.scheme() == "http" && !self.allow_insecure_provider && !is_loopback(&u) {
            return Some(format!(
                "{key} {v:?} must be an https:// address: the keys that prove a token is genuine come from there. Only localhost may use http://, unless mcp.oidc.allow_insecure_provider = true"
            ));
        }
        None
    }
}

/// `localhost`, `127.0.0.0/8` or `::1`.
fn is_loopback(u: &url::Url) -> bool {
    match u.host() {
        Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(a)) => a.is_loopback(),
        Some(url::Host::Ipv6(a)) => a.is_loopback(),
        None => false,
    }
}

/// A value for a quoted-string of an HTTP header: without the characters that would end it
/// or start an escape. The values come from the settings, so this only keeps a mistyped
/// setting from breaking the header.
fn quoted(s: &str) -> String {
    s.chars().filter(|c| !matches!(c, '"' | '\\') && !c.is_control()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on() -> OidcSettings {
        OidcSettings {
            enabled: true,
            issuer: "https://idp.example.org/".into(),
            audience: vec!["https://simmer.example.org/mcp".into()],
            resource: Some("https://simmer.example.org/mcp".into()),
            scope_read: Some("simmer:read".into()),
            scope_write: Some("simmer:write".into()),
            ..Default::default()
        }
    }

    #[test]
    fn the_default_discovery_address_has_no_doubled_slash() {
        let mut s = on();
        assert_eq!(s.discovery_address(), "https://idp.example.org/.well-known/openid-configuration");
        s.issuer = "https://idp.example.org/application/o/simmer".into();
        assert_eq!(s.discovery_address(), "https://idp.example.org/application/o/simmer/.well-known/openid-configuration");
        s.discovery_url = Some("http://idp.internal.example:9000/d".into());
        assert_eq!(s.discovery_address(), "http://idp.internal.example:9000/d");
    }

    #[test]
    fn advertised_scopes_follow_the_mode_unless_set() {
        let mut s = on();
        assert_eq!(s.advertised_scopes(McpMode::ReadWrite), ["simmer:read", "simmer:write"]);
        assert_eq!(s.advertised_scopes(McpMode::ReadOnly), ["simmer:read"]);
        s.scopes_advertised = Some(vec!["offline_access".into(), "groups".into()]);
        assert_eq!(s.advertised_scopes(McpMode::ReadOnly), ["offline_access", "groups"]);
        let groups_only = OidcSettings { scope_read: None, scope_write: None, ..on() };
        assert!(groups_only.advertised_scopes(McpMode::ReadWrite).is_empty());
    }

    #[test]
    fn a_provider_adds_its_scopes_to_the_default_only() {
        let s = OidcSettings { provider: Some(Provider::Authelia), ..on() };
        assert_eq!(s.advertised_scopes(McpMode::ReadWrite), ["simmer:read", "simmer:write", "offline_access", "groups", "profile"]);
        assert_eq!(s.advertised_scopes(McpMode::ReadOnly), ["simmer:read", "offline_access", "groups", "profile"]);
        // each scope once, even when a rule's scope is one of the provider's
        let k = OidcSettings { provider: Some(Provider::Keycloak), scope_read: Some("profile".into()), scope_write: None, ..on() };
        assert_eq!(k.advertised_scopes(McpMode::ReadWrite), ["profile", "openid"]);
        let groups_only = OidcSettings { provider: Some(Provider::Authentik), scope_read: None, scope_write: None, ..on() };
        assert_eq!(groups_only.advertised_scopes(McpMode::ReadWrite), ["openid", "profile", "offline_access"]);
        // a list that is set is used as it is
        let set = OidcSettings { scopes_advertised: Some(vec!["simmer:read".into()]), ..s };
        assert_eq!(set.advertised_scopes(McpMode::ReadWrite), ["simmer:read"]);
    }

    #[test]
    fn the_state_names_the_provider_and_holds_the_table() {
        let st = OidcSettings::default().state_json(McpMode::ReadWrite);
        assert_eq!(st["provider"], Value::Null);
        let ids: Vec<&str> = st["providers"].as_array().unwrap().iter().map(|p| p["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["authelia", "authentik", "keycloak", "pocket-id"]);
        let st = OidcSettings { provider: Some(Provider::Authentik), ..on() }.state_json(McpMode::ReadOnly);
        assert_eq!(st["provider"], "authentik");
        assert_eq!(st["scopes_advertised"], json!(["simmer:read", "openid", "profile", "offline_access"]));
        let a = &st["providers"][1];
        let mut keys: Vec<&str> = a.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort();
        let mut want = vec!["id", "name", "issuer_example", "issuer_hint", "at_jwt", "scopes", "audience", "groups_claim", "username_claim", "setup"];
        want.sort();
        assert_eq!(keys, want);
        assert_eq!((a["name"].clone(), a["at_jwt"].clone(), a["audience"].clone()), (json!("Authentik"), json!(false), json!("client_id")));
        assert_eq!(a["scopes"], json!(["openid", "profile", "offline_access"]));
        assert_eq!(a["issuer_example"], "https://auth.example.org/application/o/simmer/");
        assert!(a["setup"].as_array().unwrap().iter().all(Value::is_string));
        assert_eq!(st["providers"][0]["audience"], "resource");
    }

    #[test]
    fn the_challenge_is_bare_while_oidc_or_mcp_is_off() {
        assert_eq!(OidcSettings::default().challenge(McpMode::ReadWrite, None), "Bearer");
        assert_eq!(on().challenge(McpMode::Off, Some("invalid_token")), "Bearer");
    }

    #[test]
    fn the_challenge_names_the_metadata_and_the_scopes_in_quotes() {
        let s = on();
        assert_eq!(
            s.challenge(McpMode::ReadWrite, None),
            "Bearer realm=\"simmer\", resource_metadata=\"https://simmer.example.org/.well-known/oauth-protected-resource/mcp\", scope=\"simmer:read simmer:write\""
        );
        assert_eq!(
            s.challenge(McpMode::ReadOnly, Some("invalid_token")),
            "Bearer realm=\"simmer\", error=\"invalid_token\", resource_metadata=\"https://simmer.example.org/.well-known/oauth-protected-resource/mcp\", scope=\"simmer:read\""
        );
        let groups_only = OidcSettings { scope_read: None, scope_write: None, ..on() };
        assert_eq!(
            groups_only.challenge(McpMode::ReadWrite, Some("insufficient_scope")),
            "Bearer realm=\"simmer\", error=\"insufficient_scope\", resource_metadata=\"https://simmer.example.org/.well-known/oauth-protected-resource/mcp\""
        );
    }

    #[test]
    fn the_metadata_address_uses_the_origin_of_the_resource() {
        let s = OidcSettings { resource: Some("http://192.0.2.10:8080/mcp".into()), ..on() };
        assert_eq!(s.metadata_url().as_deref(), Some("http://192.0.2.10:8080/.well-known/oauth-protected-resource/mcp"));
        assert_eq!(OidcSettings::default().metadata_url(), None);
    }

    #[test]
    fn the_metadata_document_repeats_the_settings() {
        assert_eq!(OidcSettings::default().metadata(McpMode::ReadWrite), None);
        let doc = on().metadata(McpMode::ReadOnly).unwrap();
        assert_eq!(doc["resource"], "https://simmer.example.org/mcp");
        assert_eq!(doc["authorization_servers"], json!(["https://idp.example.org/"]));
        assert_eq!(doc["scopes_supported"], json!(["simmer:read"]));
        assert_eq!(doc["bearer_methods_supported"], json!(["header"]));
        assert_eq!(doc["resource_name"], "Simmer");
    }

    #[test]
    fn the_shared_token_switch_counts_only_with_oidc_on() {
        let off = OidcSettings { shared_token: false, ..Default::default() };
        assert!(off.shared_token_on());
        assert!(on().shared_token_on());
        let no_token = OidcSettings { shared_token: false, ..on() };
        assert!(!no_token.shared_token_on());
        assert_eq!(no_token.connection_json(), json!({"enabled": true, "issuer": "https://idp.example.org/", "shared_token": false}));
        assert_eq!(off.connection_json(), json!({"enabled": false, "issuer": null, "shared_token": true}));
    }
}

#[cfg(test)]
mod loader_tests {
    use super::*;
    use std::collections::HashMap;

    fn load(pairs: &[(&str, &str)], origin: Option<&str>) -> anyhow::Result<OidcSettings> {
        let m: HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        OidcSettings::from_lookup(|n| m.get(n).cloned(), origin)
    }

    /// A working configuration, on.
    const GOOD: &[(&str, &str)] = &[
        ("MCP_OIDC_ENABLED", "true"),
        ("MCP_OIDC_ISSUER", "https://idp.example.org/o/simmer/"),
        ("MCP_OIDC_AUDIENCE", "https://recipes.example.org/mcp"),
        ("MCP_OIDC_SCOPE_READ", "simmer:read"),
    ];

    fn with(over: &[(&'static str, &'static str)]) -> Vec<(&'static str, &'static str)> {
        let mut v: Vec<_> = GOOD.iter().filter(|(k, _)| !over.iter().any(|(o, _)| o == k)).copied().collect();
        v.extend(over.iter().copied());
        v
    }

    fn problems(over: &[(&'static str, &'static str)]) -> String {
        let s = load(&with(over), Some("https://recipes.example.org")).unwrap();
        let e = s.validate().expect_err("should be refused").to_string();
        assert_eq!(e, format!("sign-in with an OIDC provider cannot be on with these settings: {} (mcp.oidc.enabled is true)", s.problems().join("; ")));
        e
    }

    #[test]
    fn nothing_set_gives_the_defaults() {
        assert_eq!(load(&[], None).unwrap(), OidcSettings::default());
        // blanks count as unset
        let blank = load(&[("MCP_OIDC_GROUP_READ", "  "), ("MCP_OIDC_ALLOWED_ALGS", ""), ("MCP_OIDC_REQUIRE_HTTPS", " ")], None).unwrap();
        assert_eq!(blank, OidcSettings::default());
    }

    #[test]
    fn every_value_is_read_and_text_is_trimmed() {
        let s = load(
            &[
                ("MCP_OIDC_ENABLED", "yes"),
                ("MCP_OIDC_PROVIDER", " Pocket-ID "),
                ("MCP_OIDC_ISSUER", " https://idp.example.org/o/simmer "),
                ("MCP_OIDC_DISCOVERY_URL", "https://idp.example.org/d"),
                ("MCP_OIDC_JWKS_URL", "https://idp.example.org/k"),
                ("MCP_OIDC_AUDIENCE", "a, b"),
                ("MCP_OIDC_RESOURCE", "https://r.example.org/mcp"),
                ("MCP_OIDC_ALLOWED_ALGS", "RS256,PS256"),
                ("MCP_OIDC_REQUIRE_AT_JWT", "true"),
                ("MCP_OIDC_JWKS_CACHE_TTL_SECS", "10"),
                ("MCP_OIDC_JWKS_MIN_REFRESH_SECS", "5"),
                ("MCP_OIDC_CLOCK_SKEW_SECS", "0"),
                ("MCP_OIDC_SCOPE_READ", "r"),
                ("MCP_OIDC_SCOPE_WRITE", "w"),
                ("MCP_OIDC_SCOPES_ADVERTISED", "r w offline_access"),
                ("MCP_OIDC_GROUPS_CLAIM", "groups"),
                ("MCP_OIDC_GROUP_READ", "Cooks"),
                ("MCP_OIDC_GROUP_WRITE", "Chefs"),
                ("MCP_OIDC_USERNAME_CLAIM", "preferred_username"),
                ("MCP_OIDC_ALLOWED_CLIENTS", "c1"),
                ("MCP_OIDC_TLS_CA", "/data/ca.crt"),
                ("MCP_OIDC_REQUIRE_HTTPS", "false"),
                ("MCP_OIDC_ALLOW_INSECURE_PROVIDER", "on"),
                ("MCP_OIDC_SHARED_TOKEN", "off"),
            ],
            Some("https://ignored.example.org"),
        )
        .unwrap();
        let want = OidcSettings {
            enabled: true,
            provider: Some(Provider::PocketId),
            issuer: "https://idp.example.org/o/simmer".into(),
            discovery_url: Some("https://idp.example.org/d".into()),
            jwks_url: Some("https://idp.example.org/k".into()),
            audience: vec!["a".into(), "b".into()],
            resource: Some("https://r.example.org/mcp".into()),
            allowed_algs: vec!["RS256".into(), "PS256".into()],
            require_at_jwt: true,
            jwks_cache_ttl_secs: 10,
            jwks_min_refresh_secs: 5,
            clock_skew_secs: 0,
            scope_read: Some("r".into()),
            scope_write: Some("w".into()),
            scopes_advertised: Some(vec!["r".into(), "w".into(), "offline_access".into()]),
            groups_claim: Some("groups".into()),
            group_read: "Cooks".into(),
            group_write: "Chefs".into(),
            username_claim: Some("preferred_username".into()),
            allowed_clients: vec!["c1".into()],
            tls_ca: Some(PathBuf::from("/data/ca.crt")),
            require_https: false,
            allow_insecure_provider: true,
            shared_token: false,
        };
        assert_eq!(s, want);
        assert!(!s.shared_token_on());
        assert!(s.validate().is_ok());
    }

    #[test]
    fn the_audience_defaults_to_the_address_of_mcp() {
        let no_aud: Vec<_> = GOOD.iter().filter(|(k, _)| *k != "MCP_OIDC_AUDIENCE").copied().collect();
        assert_eq!(load(&no_aud, Some("https://recipes.example.org/")).unwrap().audience, ["https://recipes.example.org/mcp"]);
        let mut explicit = no_aud.clone();
        explicit.push(("MCP_OIDC_RESOURCE", "https://other.example.org/mcp"));
        assert_eq!(load(&explicit, Some("https://recipes.example.org")).unwrap().audience, ["https://other.example.org/mcp"]);
        // a value that is set wins
        assert_eq!(load(GOOD, Some("https://other.example.org")).unwrap().audience, ["https://recipes.example.org/mcp"]);
        // neither: no audience, and the problem says what to set
        assert!(load(&no_aud, None).unwrap().audience.is_empty());
    }

    #[test]
    fn a_live_merge_takes_the_live_fields_and_keeps_the_rest() {
        let running = OidcSettings {
            discovery_url: Some("https://idp.example.org/d".into()),
            jwks_url: Some("https://idp.example.org/k".into()),
            allowed_algs: vec!["ES256".into()],
            jwks_cache_ttl_secs: 10,
            jwks_min_refresh_secs: 5,
            clock_skew_secs: 0,
            allowed_clients: vec!["c1".into()],
            require_https: false,
            allow_insecure_provider: true,
            ..Default::default()
        };
        let new = OidcSettings {
            enabled: true,
            provider: Some(Provider::Keycloak),
            issuer: "https://new.example.org/".into(),
            audience: vec!["a".into()],
            resource: Some("https://r.example.org/mcp".into()),
            require_at_jwt: true,
            scope_read: Some("r".into()),
            scope_write: Some("w".into()),
            scopes_advertised: Some(vec!["r".into()]),
            groups_claim: Some("groups".into()),
            group_read: "Cooks".into(),
            group_write: "Chefs".into(),
            username_claim: Some("preferred_username".into()),
            tls_ca: Some(PathBuf::from("/data/ca.crt")),
            shared_token: false,
            // restart-only: not taken over
            discovery_url: None,
            jwks_url: None,
            allowed_algs: vec!["RS256".into()],
            jwks_cache_ttl_secs: 99,
            jwks_min_refresh_secs: 99,
            clock_skew_secs: 99,
            allowed_clients: vec![],
            require_https: true,
            allow_insecure_provider: false,
        };
        let m = running.live_merge(&new);
        let want = OidcSettings {
            discovery_url: running.discovery_url.clone(),
            jwks_url: running.jwks_url.clone(),
            allowed_algs: running.allowed_algs.clone(),
            jwks_cache_ttl_secs: 10,
            jwks_min_refresh_secs: 5,
            clock_skew_secs: 0,
            allowed_clients: running.allowed_clients.clone(),
            require_https: false,
            allow_insecure_provider: true,
            ..new.clone()
        };
        assert_eq!(m, want);
    }

    #[test]
    fn an_unknown_provider_is_refused_with_the_four_named() {
        let e = load(&[("MCP_OIDC_PROVIDER", "zitadel")], None).unwrap_err().to_string();
        assert_eq!(e, "MCP_OIDC_PROVIDER=\"zitadel\" is not one of authelia, authentik, keycloak, pocket-id; leave it empty for another provider");
        assert_eq!(load(&[("MCP_OIDC_PROVIDER", " ")], None).unwrap().provider, None);
        assert_eq!(load(&[("MCP_OIDC_PROVIDER", "KEYCLOAK")], None).unwrap().provider, Some(Provider::Keycloak));
    }

    #[test]
    fn the_issuer_keeps_its_slash() {
        assert_eq!(load(GOOD, None).unwrap().issuer, "https://idp.example.org/o/simmer/");
    }

    #[test]
    fn bad_syntax_is_refused_by_name() {
        assert!(load(&[("MCP_OIDC_CLOCK_SKEW_SECS", "a minute")], None).unwrap_err().to_string().contains("MCP_OIDC_CLOCK_SKEW_SECS"));
        assert!(load(&[("MCP_OIDC_SHARED_TOKEN", "maybe")], None).unwrap_err().to_string().contains("MCP_OIDC_SHARED_TOKEN"));
    }

    #[test]
    fn the_resource_comes_from_the_setting_or_the_public_origin() {
        assert_eq!(load(GOOD, Some("https://recipes.example.org")).unwrap().resource.as_deref(), Some("https://recipes.example.org/mcp"));
        let explicit = with(&[("MCP_OIDC_RESOURCE", "https://other.example.org/mcp")]);
        assert_eq!(load(&explicit, Some("https://recipes.example.org")).unwrap().resource.as_deref(), Some("https://other.example.org/mcp"));
        assert_eq!(load(GOOD, None).unwrap().resource, None);
        let e = load(GOOD, None).unwrap().validate().unwrap_err().to_string();
        assert!(e.contains("mcp.oidc.resource") && e.contains("PUBLIC_ORIGIN"), "{e}");
    }

    #[test]
    fn a_good_configuration_passes_and_off_refuses_nothing() {
        let s = load(GOOD, Some("https://recipes.example.org")).unwrap();
        assert_eq!(s.problems(), Vec::<String>::new());
        s.validate().unwrap();
        assert!(s.warnings().is_empty());
        // half filled and off: it loads, and the Test button can still list what is missing
        let half = load(&[("MCP_OIDC_ISSUER", "http://idp.example.org"), ("MCP_OIDC_ALLOWED_ALGS", "HS256")], None).unwrap();
        half.validate().unwrap();
        assert!(half.problems().len() >= 4, "{:?}", half.problems());
        assert!(half.warnings().is_empty());
    }

    #[test]
    fn each_start_up_check_refuses() {
        assert!(problems(&[("MCP_OIDC_ISSUER", "")]).contains("mcp.oidc.issuer is not set"));
        // no audience: the address of /mcp stands in for it; without that address it is missing
        let s = load(&with(&[("MCP_OIDC_AUDIENCE", "")]), Some("https://recipes.example.org")).unwrap();
        assert_eq!((s.audience.clone(), s.problems()), (vec!["https://recipes.example.org/mcp".to_string()], Vec::<String>::new()));
        let s = load(&with(&[("MCP_OIDC_AUDIENCE", "")]), None).unwrap();
        let e = s.validate().unwrap_err().to_string();
        assert!(e.contains("mcp.oidc.resource is not set and neither is PUBLIC_ORIGIN") && !e.contains("mcp.oidc.audience"), "{e}");
        // resource
        let e = problems(&[("MCP_OIDC_RESOURCE", "http://recipes.example.org/mcp")]);
        assert!(e.contains("mcp.oidc.require_https = false"), "{e}");
        for bad in ["ftp://recipes.example.org/mcp", "https://u:p@recipes.example.org/mcp", "https://recipes.example.org/mcp?x=1", "https://recipes.example.org/mcp#f", "not an address"] {
            let s = load(&with(&[("MCP_OIDC_RESOURCE", bad)]), None).unwrap();
            assert!(s.validate().unwrap_err().to_string().contains("mcp.oidc.resource"), "{bad}");
        }
        let plain = load(&with(&[("MCP_OIDC_RESOURCE", "http://192.0.2.10:8080/mcp"), ("MCP_OIDC_REQUIRE_HTTPS", "false")]), None).unwrap();
        plain.validate().unwrap();
        assert_eq!(plain.warnings().len(), 1);
        assert!(plain.warnings()[0].contains("unencrypted"));
        // the outbound rule
        let e = problems(&[("MCP_OIDC_ISSUER", "http://idp.example.org/")]);
        assert!(e.contains("mcp.oidc.issuer") && e.contains("mcp.oidc.allow_insecure_provider = true"), "{e}");
        assert!(problems(&[("MCP_OIDC_DISCOVERY_URL", "http://idp.example.org/d")]).contains("mcp.oidc.discovery_url"));
        assert!(problems(&[("MCP_OIDC_JWKS_URL", "http://192.0.2.7/k")]).contains("mcp.oidc.jwks_url"));
        assert!(problems(&[("MCP_OIDC_JWKS_URL", "https://me:secret@idp.example.org/k")]).contains("user name"));
        for local in ["http://localhost:9000/", "http://127.0.0.5/", "http://[::1]:9000/"] {
            let s = load(&with(&[("MCP_OIDC_ISSUER", local)]), Some("https://recipes.example.org")).unwrap();
            assert_eq!(s.problems(), Vec::<String>::new(), "{local}");
        }
        let insecure = load(&with(&[("MCP_OIDC_ISSUER", "http://idp.example.org/"), ("MCP_OIDC_ALLOW_INSECURE_PROVIDER", "true")]), Some("https://recipes.example.org")).unwrap();
        insecure.validate().unwrap();
        assert!(insecure.warnings().iter().any(|w| w.contains("without TLS")));
        // a permission rule
        assert!(problems(&[("MCP_OIDC_SCOPE_READ", "")]).contains("no permission rule"));
        let groups = load(&with(&[("MCP_OIDC_SCOPE_READ", ""), ("MCP_OIDC_GROUPS_CLAIM", "groups")]), Some("https://recipes.example.org")).unwrap();
        groups.validate().unwrap();
        let writer = load(&with(&[("MCP_OIDC_SCOPE_READ", ""), ("MCP_OIDC_SCOPE_WRITE", "w")]), Some("https://recipes.example.org")).unwrap();
        writer.validate().unwrap();
        // algorithms
        assert!(problems(&[("MCP_OIDC_ALLOWED_ALGS", "RS256, none")]).contains("unsigned"));
        assert!(problems(&[("MCP_OIDC_ALLOWED_ALGS", "HS256")]).contains("symmetric"));
        assert!(problems(&[("MCP_OIDC_ALLOWED_ALGS", "rs256")]).contains("written exactly so"));
        let all = load(&with(&[("MCP_OIDC_ALLOWED_ALGS", "RS256 RS384 RS512 PS256 PS384 PS512 ES256 ES384 EdDSA")]), Some("https://recipes.example.org")).unwrap();
        all.validate().unwrap();
        let none = OidcSettings { allowed_algs: vec![], ..load(GOOD, Some("https://recipes.example.org")).unwrap() };
        assert!(none.validate().unwrap_err().to_string().contains("allowed_algs is empty"));
        // group names, given blank past the loader
        let blank = OidcSettings { groups_claim: Some("groups".into()), group_write: String::new(), ..load(GOOD, Some("https://recipes.example.org")).unwrap() };
        assert!(blank.validate().unwrap_err().to_string().contains("mcp.oidc.group_write is empty"));
        // numbers
        assert!(problems(&[("MCP_OIDC_JWKS_CACHE_TTL_SECS", "0")]).contains("jwks_cache_ttl_secs must be at least 1"));
        assert!(problems(&[("MCP_OIDC_JWKS_MIN_REFRESH_SECS", "0")]).contains("jwks_min_refresh_secs must be at least 1"));
        assert!(problems(&[("MCP_OIDC_CLOCK_SKEW_SECS", "601")]).contains("at most 600"));
    }
}
