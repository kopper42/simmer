//! What a checked token's claims give: its scopes and groups, the grant (plan section 9),
//! its client and its principal.

use serde_json::{Map, Value};

use super::{McpGrant, OidcSettings};
use crate::models::Caller;

/// The scopes of `scope` and `scp`, each a space-separated string or an array of strings.
pub fn scopes(claims: &Map<String, Value>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in ["scope", "scp"] {
        let found: Vec<&str> = match claims.get(name) {
            Some(Value::String(s)) => s.split_whitespace().collect(),
            Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect(),
            _ => vec![],
        };
        for s in found {
            if !out.iter().any(|o| o == s) {
                out.push(s.to_string());
            }
        }
    }
    out
}

/// The groups of the configured claim: one string (one group), an array of strings, or JSON
/// `null` (no group: Authelia sends that for a user in none). Anything else counts as no
/// group, so the group rule fails closed.
pub fn groups(claims: &Map<String, Value>, claim: &str) -> Vec<String> {
    match claims.get(claim) {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(str::to_string).collect(),
        _ => vec![],
    }
}

/// The grant of a token, from the first table of plan section 9. Scope names say what the
/// client was given, group names what the user may do; with both configured the lower one
/// counts. Neither configured gives no grant (the loader refuses that at start).
pub fn grant(s: &OidcSettings, scopes: &[String], groups: &[String]) -> Option<McpGrant> {
    let has = |list: &[String], name: Option<&str>| name.is_some_and(|n| list.iter().any(|x| x == n));
    let by_scope = s.scopes_on().then(|| {
        if has(scopes, s.scope_write.as_deref()) {
            Some(McpGrant::ReadWrite)
        } else if has(scopes, s.scope_read.as_deref()) {
            Some(McpGrant::ReadOnly)
        } else {
            None
        }
    });
    let by_group = s.groups_on().then(|| {
        if has(groups, Some(&s.group_write)) {
            Some(McpGrant::ReadWrite)
        } else if has(groups, Some(&s.group_read)) {
            Some(McpGrant::ReadOnly)
        } else {
            None
        }
    });
    match (by_scope, by_group) {
        (Some(a), Some(b)) => McpGrant::lower(a, b),
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => None,
    }
}

/// The client of a token: `azp`, or `client_id` when `azp` is absent. `Err` with the reason
/// when neither is a string, or both are and differ.
pub fn client(claims: &Map<String, Value>) -> Result<String, &'static str> {
    let get = |name: &str| -> Result<Option<&str>, &'static str> {
        match claims.get(name) {
            None => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.as_str())),
            Some(_) => Err("a client claim that is not a string"),
        }
    };
    match (get("azp")?, get("client_id")?) {
        (Some(a), Some(c)) if a != c => Err("azp and client_id differ"),
        (Some(a), _) => Ok(a.to_string()),
        (None, Some(c)) => Ok(c.to_string()),
        (None, None) => Err("no azp or client_id claim"),
    }
}

/// The principal: `oidc:<sub>`, or `oidc:<value>` of `username_claim` when that is set and
/// the token has a string there. Absent or `null` falls back to `sub`; a value of another
/// type, or one [`Caller::oidc`] refuses, refuses the token, so that two subjects never
/// share a principal.
pub fn principal(s: &OidcSettings, claims: &Map<String, Value>, sub: &str) -> Result<Caller, &'static str> {
    if let Some(name) = &s.username_claim {
        match claims.get(name) {
            None | Some(Value::Null) => {}
            Some(Value::String(v)) => return Caller::oidc(v).ok_or("the username claim cannot be a principal (control characters, extra spaces, or too long)"),
            Some(_) => return Err("the username claim is not a string"),
        }
    }
    Caller::oidc(sub).ok_or("sub cannot be a principal (control characters, extra spaces, or too long)")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use McpGrant::*;

    fn m(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    fn scopes_only() -> OidcSettings {
        OidcSettings { scope_read: Some("simmer:read".into()), scope_write: Some("simmer:write".into()), ..Default::default() }
    }

    fn groups_only() -> OidcSettings {
        OidcSettings { groups_claim: Some("groups".into()), ..Default::default() }
    }

    fn both() -> OidcSettings {
        OidcSettings { groups_claim: Some("groups".into()), ..scopes_only() }
    }

    fn v(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn scopes_come_from_scope_and_scp_as_string_or_array() {
        assert_eq!(scopes(&m(json!({"scope": "openid simmer:read  simmer:write"}))), ["openid", "simmer:read", "simmer:write"]);
        assert_eq!(scopes(&m(json!({"scope": ["simmer:read", 7]}))), ["simmer:read"]);
        assert_eq!(scopes(&m(json!({"scp": ["simmer:read", "offline_access"]}))), ["simmer:read", "offline_access"]);
        assert_eq!(scopes(&m(json!({"scp": "simmer:write"}))), ["simmer:write"]);
        assert_eq!(scopes(&m(json!({"scope": "a b", "scp": ["b", "c"]}))), ["a", "b", "c"]);
        assert!(scopes(&m(json!({"scope": null}))).is_empty());
    }

    #[test]
    fn groups_come_as_string_array_or_null() {
        assert_eq!(groups(&m(json!({"groups": "simmer-writer"})), "groups"), ["simmer-writer"]);
        assert_eq!(groups(&m(json!({"groups": ["admin", "simmer-reader"]})), "groups"), ["admin", "simmer-reader"]);
        assert!(groups(&m(json!({"groups": null})), "groups").is_empty());
        assert!(groups(&m(json!({})), "groups").is_empty());
        assert!(groups(&m(json!({"groups": {"a": 1}})), "groups").is_empty());
        // a string is one group name, not a list
        assert_eq!(groups(&m(json!({"roles": "a b"})), "roles"), ["a b"]);
    }

    #[test]
    fn the_scope_rule() {
        let s = scopes_only();
        assert_eq!(grant(&s, &v(&["simmer:read", "simmer:write"]), &[]), Some(ReadWrite));
        assert_eq!(grant(&s, &v(&["simmer:write"]), &[]), Some(ReadWrite), "write implies read");
        assert_eq!(grant(&s, &v(&["simmer:read"]), &[]), Some(ReadOnly));
        assert_eq!(grant(&s, &v(&["openid", "profile"]), &v(&["simmer-writer"])), None, "groups are ignored without groups_claim");
        let read_only_rule = OidcSettings { scope_write: None, ..scopes_only() };
        assert_eq!(grant(&read_only_rule, &v(&["simmer:write"]), &[]), None);
        assert_eq!(grant(&read_only_rule, &v(&["simmer:read", "simmer:write"]), &[]), Some(ReadOnly));
    }

    #[test]
    fn the_group_rule_with_default_and_replaced_names() {
        let s = groups_only();
        assert_eq!(grant(&s, &[], &v(&["simmer-writer"])), Some(ReadWrite), "a writer need not be a reader");
        assert_eq!(grant(&s, &[], &v(&["simmer-reader"])), Some(ReadOnly));
        assert_eq!(grant(&s, &[], &v(&["simmer-reader", "simmer-writer"])), Some(ReadWrite));
        assert_eq!(grant(&s, &v(&["simmer:write"]), &[]), None, "a user in no group");
        assert_eq!(grant(&s, &[], &v(&["simmer-readers", "Simmer-Writer"])), None, "names compare exactly");
        let renamed = OidcSettings { group_read: "cooks".into(), group_write: "chefs".into(), ..groups_only() };
        assert_eq!(grant(&renamed, &[], &v(&["simmer-writer"])), None);
        assert_eq!(grant(&renamed, &[], &v(&["chefs"])), Some(ReadWrite));
        assert_eq!(grant(&renamed, &[], &v(&["cooks"])), Some(ReadOnly));
    }

    #[test]
    fn with_both_rules_the_lower_counts() {
        let s = both();
        assert_eq!(grant(&s, &v(&["simmer:read", "simmer:write"]), &v(&["simmer-reader"])), Some(ReadOnly), "a reader with the write scope");
        assert_eq!(grant(&s, &v(&["simmer:read"]), &v(&["simmer-writer"])), Some(ReadOnly), "a writer with the read scope");
        assert_eq!(grant(&s, &v(&["simmer:write"]), &v(&["simmer-writer"])), Some(ReadWrite));
        assert_eq!(grant(&s, &v(&["simmer:read", "simmer:write"]), &[]), None, "no group");
        assert_eq!(grant(&s, &[], &v(&["simmer-writer"])), None, "no scope");
        assert_eq!(grant(&s, &v(&["openid"]), &v(&["admin"])), None);
    }

    #[test]
    fn no_rule_configured_gives_no_grant() {
        assert_eq!(grant(&OidcSettings::default(), &v(&["simmer:read", "simmer:write"]), &v(&["simmer-writer"])), None);
    }

    #[test]
    fn the_client_is_azp_else_client_id() {
        assert_eq!(client(&m(json!({"azp": "ha"}))).unwrap(), "ha");
        assert_eq!(client(&m(json!({"client_id": "ha"}))).unwrap(), "ha");
        assert_eq!(client(&m(json!({"azp": "ha", "client_id": "ha"}))).unwrap(), "ha");
        assert!(client(&m(json!({"azp": "ha", "client_id": "other"}))).is_err());
        assert!(client(&m(json!({}))).is_err());
        assert!(client(&m(json!({"azp": 3}))).is_err());
    }

    #[test]
    fn the_principal_is_sub_or_the_username_claim() {
        let plain = OidcSettings::default();
        let claims = m(json!({"sub": "u-1", "preferred_username": "jane"}));
        assert_eq!(principal(&plain, &claims, "u-1").unwrap().principal, "oidc:u-1");
        let named = OidcSettings { username_claim: Some("preferred_username".into()), ..Default::default() };
        assert_eq!(principal(&named, &claims, "u-1").unwrap().principal, "oidc:jane");
        assert_eq!(principal(&named, &m(json!({"sub": "u-1"})), "u-1").unwrap().principal, "oidc:u-1", "absent: sub");
        assert_eq!(principal(&named, &m(json!({"preferred_username": null})), "u-1").unwrap().principal, "oidc:u-1", "null: sub");
        assert!(principal(&named, &m(json!({"preferred_username": "jane  doe"})), "u-1").is_err());
        assert!(principal(&named, &m(json!({"preferred_username": ["jane"]})), "u-1").is_err());
        assert!(principal(&plain, &m(json!({})), &"x".repeat(196)).is_err(), "200 bytes with the prefix");
        assert!(principal(&plain, &m(json!({})), "u\n1").is_err());
        // two subjects with the same display name stay two principals by default
        let a = principal(&plain, &m(json!({"preferred_username": "jane"})), "u-1").unwrap();
        let b = principal(&plain, &m(json!({"preferred_username": "jane"})), "u-2").unwrap();
        assert_ne!(a, b);
    }
}
