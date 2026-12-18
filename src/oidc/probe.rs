//! The Test button of the settings page for `[mcp.oidc]` (plan section 8.1).
//!
//! It tests the settings of one validator: the running one for the settings in use, or one
//! built for the purpose from the values of the settings form before they are saved
//! (`crate::setup::settings::test_oidc`). It works also while `enabled = false`, with one
//! fresh fetch of the provider's documents per press and at most one press every 10 seconds
//! per server ([`ProbeWait`], shared by every validator the server builds), so the button
//! cannot be used to load the provider. It never touches the key cache of the running
//! validator. Nothing in the answer is a secret: the settings hold none, and no token is
//! involved.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use super::fetch::{self, FetchError};
use super::keys;
use super::providers::{AudienceKind, Provider};
use super::validator::{check_issuer, clean, Validator};
use crate::features::McpMode;
use crate::setup::probe::Report;

/// The shortest time between two presses that fetch.
pub const PROBE_INTERVAL: Duration = Duration::from_secs(10);

/// When the Test button last fetched. One per server: [`Validator::rebuilt`] hands it on, so
/// it holds across settings changes and across tests of unsaved values.
#[derive(Debug, Default)]
pub struct ProbeWait(Mutex<Option<Instant>>);

impl Validator {
    /// The Test button (plan 8.1). Works with `enabled == false`. `mode` is the server's
    /// current `mcp.mode` (for the advertised scopes and the hints).
    ///
    /// Checks, by id: `wait` (only when pressed again within 10 seconds, and then alone),
    /// `settings`, `tls_ca` (when set), `discovery`, `issuer`, `keys`, `resource`. Details:
    /// `rules` (the permission rules in force, one sentence), `provider` (the id of
    /// `mcp.oidc.provider`, or null) and `keys` (a list of `{kid, alg, type, usable}`). Hints
    /// are notes and never fail the test; with a provider chosen they come from its row of
    /// [`super::providers`] ([`hints`]).
    pub async fn probe(&self, mode: McpMode) -> Report {
        let mut r = Report::default();
        {
            let mut last = self.probe_wait.0.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(t) = *last
                && t.elapsed() < PROBE_INTERVAL
            {
                let left = PROBE_INTERVAL.saturating_sub(t.elapsed()).as_secs_f64().ceil().max(1.0) as u64;
                r.fail("wait", format!("the test ran less than 10 seconds ago; wait {left} s and press it again"));
                return r;
            }
            *last = Some(Instant::now());
        }
        let s = &self.settings;
        r.detail("rules", json!(rules_text(s)));
        r.detail("provider", json!(s.provider.map(Provider::id)));
        if !s.enabled {
            r.note("OIDC is off (mcp.oidc.enabled = false): this tests the configuration only; /mcp takes no sign-in tokens until it is switched on and saved.");
        }

        // The rules a start with OIDC on would check (they refuse nothing while it is off).
        let problems = s.problems();
        if problems.is_empty() {
            r.pass("settings", "the settings are complete");
        } else {
            r.fail("settings", problems.join("; "));
        }

        if let Some(ca) = &s.tls_ca {
            match self.client() {
                Ok(_) => r.pass("tls_ca", format!("the CA certificate {} is read", ca.display())),
                Err(e) => r.fail("tls_ca", e),
            }
        }

        // Discovery: needed for validation unless jwks_url is set; read for the hints anyway.
        let mut discovery: Option<Map<String, Value>> = None;
        if s.issuer.is_empty() && s.discovery_url.is_none() {
            r.fail("discovery", "no discovery address: mcp.oidc.issuer is not set");
        } else {
            let address = s.discovery_address();
            match self.fetch(&address, "discovery document").await {
                Ok(doc) => {
                    r.pass("discovery", format!("the discovery document was read from {}", fetch::host_of(&address)));
                    match check_issuer(&doc, &s.issuer) {
                        Ok(()) => r.pass("issuer", format!("the document's issuer is {}", s.issuer)),
                        Err(e) => r.fail("issuer", e),
                    }
                    discovery = Some(doc);
                }
                Err(e) if s.jwks_url.is_some() => r.note(format!("The discovery document could not be read ({e}). Simmer does not need it, because mcp.oidc.jwks_url is set, but clients such as Home Assistant do.")),
                Err(e) => r.fail("discovery", e.to_string()),
            }
        }

        // Keys: jwks_url, else the document's jwks_uri.
        let mut no_usable_key = false;
        let jwks = s.jwks_url.clone().or_else(|| discovery.as_ref().and_then(|d| d.get("jwks_uri")).and_then(Value::as_str).map(str::to_string));
        match jwks {
            None if discovery.is_some() => r.fail("keys", "the discovery document has no jwks_uri"),
            None => r.fail("keys", "the keys were not fetched: there is no key address"),
            Some(address) => match self.fetch(&address, "key set").await {
                Err(e) => r.fail("keys", e.to_string()),
                Ok(doc) => match keys::parse_set(&doc) {
                    Err(e) => r.fail("keys", e),
                    Ok(set) => {
                        let mut listed = Vec::new();
                        let mut usable = 0;
                        for k in &set.keys {
                            let fits: Vec<&str> = self.algs.iter().filter(|(a, n)| k.fits(*a, n)).map(|(_, n)| n.as_str()).collect();
                            if !fits.is_empty() {
                                usable += 1;
                            }
                            listed.push(json!({
                                "kid": k.kid.as_deref().map(|x| clean(x, 64)),
                                "alg": k.alg.clone().unwrap_or_else(|| fits.join(" ")),
                                "type": k.kind.as_str(),
                                "usable": !fits.is_empty(),
                            }));
                        }
                        let names = set.keys.iter().map(|k| format!("{} ({})", k.kid.as_deref().map_or("no kid".into(), |x| clean(x, 64)), k.alg.clone().unwrap_or_else(|| k.kind.as_str().to_string()))).collect::<Vec<_>>().join(", ");
                        r.detail("keys", Value::Array(listed));
                        let skipped = if set.skipped > 0 { format!("; {} other entries are not signing keys Simmer uses", set.skipped) } else { String::new() };
                        let algs = self.algs.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>().join(", ");
                        if usable > 0 {
                            r.pass("keys", format!("{usable} of {} keys from {} can check tokens with {algs}: {names}{skipped}", set.keys.len(), fetch::host_of(&address)));
                        } else {
                            no_usable_key = true;
                            let found = if names.is_empty() { "none".to_string() } else { names };
                            r.fail("keys", format!("no key from {} can check tokens with mcp.oidc.allowed_algs ({algs}); keys found: {found}{skipped}", fetch::host_of(&address)));
                        }
                    }
                },
            },
        }

        // The address clients use, and Simmer's own metadata document.
        match &s.resource {
            None => r.fail("resource", "there is no resource address (set mcp.oidc.resource or PUBLIC_ORIGIN)"),
            Some(res) if !res.starts_with("https://") && s.require_https => r.fail("resource", format!("{res} is not https:// (mcp.oidc.require_https = false waives this)")),
            Some(res) if !s.enabled => r.pass("resource", format!("clients will be told to use {res}; the metadata document is served only once OIDC is on")),
            Some(res) => match s.metadata(mode) {
                Some(doc) if doc["resource"] == json!(res) => r.pass("resource", format!("the metadata document names {res}")),
                _ => r.fail("resource", format!("the metadata document does not name {res}")),
            },
        }

        // Hints.
        for n in hints(s, mode, discovery.as_ref(), no_usable_key) {
            r.note(n);
        }
        r
    }

    async fn fetch(&self, address: &str, what: &str) -> Result<Map<String, Value>, FetchError> {
        let client = self.client().map_err(FetchError::Client)?;
        fetch::get_json(client, address, self.settings.allow_insecure_provider, what).await
    }
}

fn lists(doc: &Map<String, Value>, field: &str, value: &str) -> bool {
    doc.get(field).and_then(Value::as_array).is_some_and(|a| a.iter().any(|v| v == value))
}

/// The notes of the Test after the checks, in order. `discovery` is the provider's document
/// when it was read; `no_usable_key` is true when the keys were read and none can check a
/// token.
fn hints(s: &super::OidcSettings, mode: McpMode, discovery: Option<&Map<String, Value>>, no_usable_key: bool) -> Vec<String> {
    let mut n = Vec::new();
    let info = s.provider.map(Provider::info);
    let advertised = s.advertised_scopes(mode);
    if let Some(d) = discovery {
        if !lists(d, "token_endpoint_auth_methods_supported", "client_secret_post") {
            n.push("The provider does not list client_secret_post in token_endpoint_auth_methods_supported; Home Assistant needs it.".to_string());
        }
        if !lists(d, "code_challenge_methods_supported", "S256") {
            n.push("The provider does not list S256 in code_challenge_methods_supported; Home Assistant needs PKCE with S256.".to_string());
        }
    }
    // Keycloak gave a refresh token without offline_access
    if !advertised.iter().any(|a| a == "offline_access") && s.provider != Some(Provider::Keycloak) {
        n.push("The advertised scopes lack offline_access; some providers then issue no refresh token, and clients must sign in again when their token expires.".to_string());
    }
    let supported: Option<Vec<&str>> = discovery.and_then(|d| d.get("scopes_supported")).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect());
    match (s.provider, info) {
        (Some(p), Some(i)) => {
            let name = i.name;
            if !i.at_jwt && s.require_at_jwt {
                n.push(format!("{name} does not mark its access tokens as at+jwt, so with mcp.oidc.require_at_jwt on every token will be refused. Switch it off."));
            } else if i.at_jwt && !s.require_at_jwt {
                n.push(format!("{name} marks its access tokens as at+jwt: mcp.oidc.require_at_jwt can be switched on, so that no other kind of token is taken."));
            }
            if i.audience == AudienceKind::ClientId && s.audience.iter().all(|a| Some(a) == s.resource.as_ref()) {
                n.push(format!("{name} puts the client ID into its tokens, not the address of /mcp, so every token will be refused as \"wrong audience\" until the Client ID is entered in mcp.oidc.audience (\"Audiences a token may carry\")."));
            }
            if i.lists_scopes
                && let Some(known) = &supported
            {
                let unknown: Vec<&str> = advertised.iter().map(String::as_str).filter(|a| !known.contains(a)).collect();
                if !unknown.is_empty() {
                    n.push(format!("{name} refuses a sign-in that asks for a scope it does not know, and it does not list these advertised scopes: {}. Set them up at {name}, or take them out of mcp.oidc.scopes_advertised.", unknown.join(", ")));
                }
            }
            if no_usable_key && p == Provider::Authentik {
                n.push("Authentik publishes no key Simmer can use: choose a signing key on the OAuth2 provider. Without one it signs with a shared secret (HS256), which Simmer refuses.".to_string());
            }
            if s.groups_on() {
                let has = |scope: &str| advertised.iter().any(|a| a == scope);
                match p {
                    Provider::Authelia if !has("groups") => n.push("The group rule is on, but the advertised scopes lack groups: Authelia puts the groups into the access token only when that scope is asked for, so every token arrives without groups and is refused.".to_string()),
                    Provider::Authentik if !has("profile") => n.push("The group rule is on, but the advertised scopes lack profile: Authentik sends the groups only with that scope, so every token arrives without groups and is refused.".to_string()),
                    Provider::Keycloak => n.push("The group rule is on: Keycloak puts the groups into the access token only with a \"Group Membership\" mapper on the client, claim name groups, full group path off.".to_string()),
                    Provider::PocketId => n.push("The group rule is on: Pocket ID puts the groups into the access token only with a claim mapping that includes groups, assigned to the client.".to_string()),
                    _ => {}
                }
            }
        }
        _ => {
            if s.groups_on() {
                let offered: Vec<&str> = supported.unwrap_or_default().into_iter().filter(|x| x.to_ascii_lowercase().contains("group")).collect();
                if !offered.is_empty() && !advertised.iter().any(|a| offered.contains(&a.as_str())) {
                    n.push(format!("The group rule is on, but the advertised scopes hold none of the group scopes the provider offers ({}); at some providers tokens then arrive without groups and are refused.", offered.join(", ")));
                }
            }
        }
    }
    if s.shared_token_on() {
        n.push("The shared token is on: it still opens /mcp, with the server's mode.".to_string());
    } else {
        n.push("The shared token is off: only sign-in tokens open /mcp.".to_string());
    }
    if !s.require_https {
        n.push("mcp.oidc.require_https is off: sign-in tokens may travel unencrypted to this server.".to_string());
    }
    n.push("This test reads the provider's documents and sees no token: whether tokens carry the audience and the groups Simmer looks for shows only when an assistant signs in. The settings page lists the recent sign-ins, with the reason of a refusal.".to_string());
    n
}

/// The permission rules in force, in one sentence.
fn rules_text(s: &super::OidcSettings) -> String {
    let scopes = if s.scopes_on() {
        let part = |label: &str, v: &Option<String>| v.as_deref().map(|n| format!("{label} {n}"));
        let parts: Vec<String> = [part("read", &s.scope_read), part("write", &s.scope_write)].into_iter().flatten().collect();
        format!("scopes: {}", parts.join(", "))
    } else {
        "scopes: off".to_string()
    };
    let groups = match &s.groups_claim {
        Some(c) => format!("groups: claim {c}, read {}, write {}", s.group_read, s.group_write),
        None => "groups: off".to_string(),
    };
    let both = if s.scopes_on() && s.groups_on() { " (the lower of the two counts)" } else { "" };
    format!("{scopes}; {groups}{both}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oidc::OidcSettings;

    #[test]
    fn the_rules_are_summed_up() {
        let s = OidcSettings { scope_read: Some("simmer:read".into()), scope_write: Some("simmer:write".into()), ..Default::default() };
        assert_eq!(rules_text(&s), "scopes: read simmer:read, write simmer:write; groups: off");
        let g = OidcSettings { groups_claim: Some("groups".into()), ..s.clone() };
        assert_eq!(rules_text(&g), "scopes: read simmer:read, write simmer:write; groups: claim groups, read simmer-reader, write simmer-writer (the lower of the two counts)");
        let only = OidcSettings { groups_claim: Some("roles".into()), ..Default::default() };
        assert_eq!(rules_text(&only), "scopes: off; groups: claim roles, read simmer-reader, write simmer-writer");
    }

    fn base() -> OidcSettings {
        OidcSettings {
            issuer: "https://idp.example.org".into(),
            resource: Some("https://simmer.example.org/mcp".into()),
            audience: vec!["https://simmer.example.org/mcp".into()],
            scope_read: Some("simmer:read".into()),
            scope_write: Some("simmer:write".into()),
            ..Default::default()
        }
    }

    fn doc(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    /// The notes, each cut to its first few words, without the three that are always there.
    fn notes(s: &OidcSettings, d: Option<&Map<String, Value>>, no_key: bool) -> Vec<String> {
        let all = hints(s, McpMode::ReadWrite, d, no_key);
        assert!(all.last().unwrap().starts_with("This test reads the provider's documents and sees no token"), "{all:?}");
        all.into_iter().filter(|n| !n.starts_with("The shared token is") && !n.starts_with("This test reads")).collect()
    }

    fn has(all: &[String], part: &str) -> bool {
        all.iter().any(|n| n.contains(part))
    }

    #[test]
    fn without_a_provider_the_group_note_needs_a_group_scope_the_provider_lists() {
        let g = OidcSettings { groups_claim: Some("groups".into()), scopes_advertised: Some(vec!["simmer:read".into(), "offline_access".into()]), ..base() };
        // no scopes_supported, or none with "group" in it: no guess
        assert!(notes(&g, None, false).is_empty());
        let plain = doc(json!({"scopes_supported": ["openid", "profile"], "token_endpoint_auth_methods_supported": ["client_secret_post"], "code_challenge_methods_supported": ["S256"]}));
        assert!(notes(&g, Some(&plain), false).is_empty());
        let grouped = doc(json!({"scopes_supported": ["openid", "Groups", "my_groups"], "token_endpoint_auth_methods_supported": ["client_secret_post"], "code_challenge_methods_supported": ["S256"]}));
        let n = notes(&g, Some(&grouped), false);
        assert_eq!(n, ["The group rule is on, but the advertised scopes hold none of the group scopes the provider offers (Groups, my_groups); at some providers tokens then arrive without groups and are refused."]);
        let asked = OidcSettings { scopes_advertised: Some(vec!["my_groups".into(), "offline_access".into()]), ..g };
        assert!(notes(&asked, Some(&grouped), false).is_empty());
    }

    #[test]
    fn the_last_note_says_what_the_test_cannot_see() {
        let all = hints(&base(), McpMode::ReadWrite, None, false);
        assert_eq!(
            all.last().unwrap(),
            "This test reads the provider's documents and sees no token: whether tokens carry the audience and the groups Simmer looks for shows only when an assistant signs in. The settings page lists the recent sign-ins, with the reason of a refusal."
        );
    }

    #[test]
    fn the_at_jwt_notes_follow_the_table() {
        let k = OidcSettings { provider: Some(Provider::Keycloak), require_at_jwt: true, ..base() };
        assert!(has(&notes(&k, None, false), "Keycloak does not mark its access tokens as at+jwt, so with mcp.oidc.require_at_jwt on every token will be refused"));
        let k_off = OidcSettings { require_at_jwt: false, ..k };
        assert!(!has(&notes(&k_off, None, false), "at+jwt"));
        let p = OidcSettings { provider: Some(Provider::PocketId), ..base() };
        assert!(has(&notes(&p, None, false), "Pocket ID marks its access tokens as at+jwt: mcp.oidc.require_at_jwt can be switched on"));
        let p_on = OidcSettings { require_at_jwt: true, ..p };
        assert!(!has(&notes(&p_on, None, false), "at+jwt"));
        // no provider: no note about it
        assert!(!has(&notes(&OidcSettings { require_at_jwt: true, ..base() }, None, false), "at+jwt"));
    }

    #[test]
    fn authentik_needs_the_client_id_as_audience_and_a_signing_key() {
        let a = OidcSettings { provider: Some(Provider::Authentik), ..base() };
        let n = notes(&a, None, true);
        assert!(has(&n, "Authentik puts the client ID into its tokens, not the address of /mcp, so every token will be refused as \"wrong audience\" until the Client ID is entered in mcp.oidc.audience"), "{n:?}");
        assert!(has(&n, "Authentik publishes no key Simmer can use: choose a signing key on the OAuth2 provider"), "{n:?}");
        let with_id = OidcSettings { audience: vec!["https://simmer.example.org/mcp".into(), "simmer-ha".into()], ..a.clone() };
        let n = notes(&with_id, None, false);
        assert!(!has(&n, "wrong audience") && !has(&n, "signing key"), "{n:?}");
        // the key note is Authentik's only
        assert!(!has(&notes(&OidcSettings { provider: Some(Provider::Keycloak), ..base() }, None, true), "signing key"));
    }

    #[test]
    fn keycloak_names_the_scopes_it_does_not_list_and_needs_no_offline_access() {
        let k = OidcSettings { provider: Some(Provider::Keycloak), ..base() };
        let d = doc(json!({"scopes_supported": ["openid", "profile", "simmer:read"], "token_endpoint_auth_methods_supported": ["client_secret_post"], "code_challenge_methods_supported": ["S256"]}));
        let n = notes(&k, Some(&d), false);
        assert_eq!(n, ["Keycloak refuses a sign-in that asks for a scope it does not know, and it does not list these advertised scopes: simmer:write. Set them up at Keycloak, or take them out of mcp.oidc.scopes_advertised."]);
        // without scopes_supported there is nothing to compare
        assert!(notes(&k, None, false).is_empty());
        // other providers without offline_access get the note
        let p = OidcSettings { provider: Some(Provider::PocketId), scopes_advertised: Some(vec!["simmer:read".into()]), require_at_jwt: true, ..base() };
        assert!(has(&notes(&p, None, false), "lack offline_access"));
    }

    #[test]
    fn the_group_note_comes_from_the_table() {
        let g = |p: Provider, adv: Option<&[&str]>| {
            let s = OidcSettings { provider: Some(p), groups_claim: Some("groups".into()), scopes_advertised: adv.map(|l| l.iter().map(|x| x.to_string()).collect()), require_at_jwt: p.info().at_jwt, audience: vec!["x".into()], ..base() };
            notes(&s, None, false).into_iter().filter(|n| n.contains("group rule")).collect::<Vec<_>>()
        };
        // the defaults of Authelia and Authentik hold the scope they need
        assert!(g(Provider::Authelia, None).is_empty());
        assert!(g(Provider::Authentik, None).is_empty());
        assert_eq!(g(Provider::Authelia, Some(&["profile", "offline_access"])), ["The group rule is on, but the advertised scopes lack groups: Authelia puts the groups into the access token only when that scope is asked for, so every token arrives without groups and is refused."]);
        assert_eq!(g(Provider::Authentik, Some(&["groups", "offline_access"])), ["The group rule is on, but the advertised scopes lack profile: Authentik sends the groups only with that scope, so every token arrives without groups and is refused."]);
        assert_eq!(g(Provider::Keycloak, None), ["The group rule is on: Keycloak puts the groups into the access token only with a \"Group Membership\" mapper on the client, claim name groups, full group path off."]);
        assert_eq!(g(Provider::PocketId, None), ["The group rule is on: Pocket ID puts the groups into the access token only with a claim mapping that includes groups, assigned to the client."]);
        // a provider is never second-guessed from the discovery document
        let k = OidcSettings { provider: Some(Provider::Keycloak), groups_claim: Some("groups".into()), ..base() };
        let d = doc(json!({"scopes_supported": ["openid", "profile", "groups", "simmer:read", "simmer:write"], "token_endpoint_auth_methods_supported": ["client_secret_post"], "code_challenge_methods_supported": ["S256"]}));
        assert!(!has(&notes(&k, Some(&d), false), "group scopes the provider offers"));
    }
}
