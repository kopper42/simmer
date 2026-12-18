//! Unit tests of the token checks (plan section 12.1), with the fixture keys put straight
//! into the key cache: nothing here contacts a provider. The fetching, the cache and the
//! probe are tested against a mock provider in `tests/oidc_validator.rs`.

use serde_json::{json, Value};

use super::*;
use crate::oidc::testing::{self, merge, sign, TestKey, ABSENT};
use crate::oidc::McpGrant;

const ISS: &str = "https://idp.example.org";
const AUD: &str = "https://simmer.example.org/mcp";

fn settings() -> OidcSettings {
    OidcSettings {
        enabled: true,
        issuer: ISS.into(),
        audience: vec![AUD.into()],
        resource: Some(AUD.into()),
        scope_read: Some("simmer:read".into()),
        scope_write: Some("simmer:write".into()),
        allowed_algs: keys::SUPPORTED_ALGS.iter().map(|a| a.to_string()).collect(),
        ..Default::default()
    }
}

fn jwks(keys: &[TestKey]) -> Value {
    json!({ "keys": keys.iter().map(|k| k.jwk()).collect::<Vec<_>>() })
}

fn validator_with(s: OidcSettings, keys: &Value) -> Validator {
    let v = Validator::new(s);
    v.install_keys(keys);
    v
}

fn validator(s: OidcSettings) -> Validator {
    validator_with(s, &jwks(&TestKey::ALL))
}

fn claims(over: Value) -> Value {
    let now = testing::now();
    merge(&json!({"iss": ISS, "aud": [AUD], "sub": "user-1", "exp": now + 300, "iat": now, "scope": "simmer:read simmer:write", "client_id": "ha"}), &over)
}

fn token_with(key: TestKey, header: Value, over: Value) -> String {
    sign(&merge(&testing::header(key), &header), &claims(over), key, key.alg())
}

fn token(over: Value) -> String {
    token_with(TestKey::RsaA, json!({}), over)
}

async fn grant_of(v: &Validator, t: &str) -> Option<McpGrant> {
    match v.check(t).await {
        Verdict::Accepted(id) => Some(id.grant),
        _ => None,
    }
}

fn accepted(principal: &str, grant: McpGrant) -> Verdict {
    Verdict::Accepted(McpIdentity { caller: crate::models::Caller::oidc(principal.strip_prefix("oidc:").unwrap()).unwrap(), grant })
}

#[tokio::test]
async fn valid_tokens_of_every_supported_algorithm_are_accepted() {
    let v = validator(settings());
    for key in TestKey::ALL {
        assert_eq!(v.check(&token_with(key, json!({}), json!({}))).await, accepted("oidc:user-1", McpGrant::ReadWrite), "{key:?}");
    }
    // The other RSA algorithms, with a key that names none.
    let mut no_alg = TestKey::RsaA.jwk();
    no_alg.as_object_mut().unwrap().remove("alg");
    let v = validator_with(settings(), &json!({"keys": [no_alg]}));
    for alg in [Algorithm::RS256, Algorithm::RS384, Algorithm::RS512, Algorithm::PS256, Algorithm::PS384, Algorithm::PS512] {
        let header = merge(&testing::header(TestKey::RsaA), &json!({"alg": testing::alg_name(alg)}));
        let t = sign(&header, &claims(json!({})), TestKey::RsaA, alg);
        assert!(matches!(v.check(&t).await, Verdict::Accepted(_)), "{alg:?}");
    }
}

#[tokio::test]
async fn nothing_is_accepted_while_oidc_is_off() {
    let v = validator(OidcSettings { enabled: false, ..settings() });
    assert_eq!(v.check(&token(json!({}))).await, Verdict::Invalid);
}

#[tokio::test]
async fn broken_and_forged_tokens_are_invalid() {
    let v = validator(settings());
    let good = token(json!({}));
    let (h, rest) = good.split_once('.').unwrap();
    let (_, sig) = rest.split_once('.').unwrap();

    let tampered = format!("{h}.{}.{sig}", testing::part(&claims(json!({"sub": "someone-else"}))));
    assert_eq!(v.check(&tampered).await, Verdict::Invalid, "tampered payload");

    let wrong_key = sign(&testing::header(TestKey::RsaA), &claims(json!({})), TestKey::RsaB, Algorithm::RS256);
    assert_eq!(v.check(&wrong_key).await, Verdict::Invalid, "signed by another key under the kid");

    let p = testing::part(&claims(json!({})));
    let none_header = testing::part(&json!({"alg": "none", "typ": "JWT"}));
    assert_eq!(v.check(&format!("{none_header}.{p}.")).await, Verdict::Invalid, "alg none without a signature");
    assert_eq!(v.check(&format!("{none_header}.{p}.{sig}")).await, Verdict::Invalid, "alg none with a signature");

    // HS256 with the RSA public key as the secret (the classic key confusion).
    let public = TestKey::RsaA.jwk()["n"].as_str().unwrap().to_string();
    let hs_header = json!({"alg": "HS256", "typ": "JWT", "kid": "rsa-a"});
    let message = format!("{}.{p}", testing::part(&hs_header));
    let hs_sig = jsonwebtoken::crypto::sign(message.as_bytes(), &jsonwebtoken::EncodingKey::from_secret(public.as_bytes()).unwrap(), Algorithm::HS256).unwrap();
    assert_eq!(v.check(&format!("{message}.{hs_sig}")).await, Verdict::Invalid, "HS256 with the public key");
    let all_algs = OidcSettings { allowed_algs: vec!["HS256".into(), "RS256".into()], ..settings() };
    assert_eq!(validator(all_algs).check(&format!("{message}.{hs_sig}")).await, Verdict::Invalid, "HS256 even when configured");

    for bad in ["", "abc", "a.b", "a.b.c.d", "a..c", "a.b.c d", "a+b.c.d", "eyJ.e30.x"] {
        assert_eq!(v.check(bad).await, Verdict::Invalid, "{bad:?}");
    }
    let long = token(json!({"pad": "x".repeat(MAX_TOKEN_BYTES)}));
    assert!(long.len() > MAX_TOKEN_BYTES);
    assert_eq!(v.check(&long).await, Verdict::Invalid, "over the size cap");
}

#[tokio::test]
async fn the_algorithm_must_be_allowed_and_fit_the_key() {
    let only_rs = OidcSettings { allowed_algs: vec!["RS256".into()], ..settings() };
    let v = validator(only_rs);
    assert!(matches!(v.check(&token(json!({}))).await, Verdict::Accepted(_)));
    assert_eq!(v.check(&token_with(TestKey::Ec256, json!({}), json!({}))).await, Verdict::Invalid, "ES256 not allowed");
    // An RS256 header with the EC key's kid: no key fits.
    let v = validator(settings());
    let t = sign(&json!({"alg": "RS256", "kid": "ec-p256"}), &claims(json!({})), TestKey::RsaA, Algorithm::RS256);
    assert_eq!(v.check(&t).await, Verdict::Invalid);
}

#[tokio::test]
async fn header_rules() {
    let v = validator(settings());
    for (h, ok) in [
        (json!({"typ": "at+jwt"}), true),
        (json!({"typ": "application/at+jwt"}), true),
        (json!({"typ": "AT+JWT"}), true),
        (json!({"typ": "JWT"}), true),
        (json!({"typ": ABSENT}), true),
        (json!({"typ": "JWE"}), false),
        (json!({"typ": "secevent+jwt"}), false),
        (json!({"typ": 1}), false),
        (json!({"jku": "https://evil.example.org/keys"}), false),
        (json!({"x5u": "https://evil.example.org/cert"}), false),
        (json!({"jwk": TestKey::RsaB.jwk()}), false),
        (json!({"kid": 5}), false),
        (json!({"kid": "unknown"}), false),
    ] {
        let got = v.check(&token_with(TestKey::RsaA, h.clone(), json!({}))).await;
        assert_eq!(matches!(got, Verdict::Accepted(_)), ok, "{h}");
    }
    let strict = validator(OidcSettings { require_at_jwt: true, ..settings() });
    for (typ, ok) in [(json!("at+jwt"), true), (json!("application/at+jwt"), true), (json!("JWT"), false), (json!(ABSENT), false)] {
        let got = strict.check(&token_with(TestKey::RsaA, json!({"typ": typ}), json!({}))).await;
        assert_eq!(matches!(got, Verdict::Accepted(_)), ok, "require_at_jwt, typ {typ}");
    }
}

#[tokio::test]
async fn a_token_without_kid_needs_exactly_one_fitting_key() {
    let one = validator_with(settings(), &jwks(&[TestKey::RsaA, TestKey::Ec256]));
    assert!(matches!(one.check(&token_with(TestKey::RsaA, json!({"kid": ABSENT}), json!({}))).await, Verdict::Accepted(_)));
    let two = validator_with(settings(), &jwks(&[TestKey::RsaA, TestKey::RsaB]));
    assert_eq!(two.check(&token_with(TestKey::RsaA, json!({"kid": ABSENT}), json!({}))).await, Verdict::Invalid);
}

#[tokio::test]
async fn a_key_set_with_odd_entries_still_works_but_a_doubled_kid_does_not() {
    let mut twin = TestKey::RsaB.jwk();
    twin["kid"] = json!("rsa-a");
    let mut enc = TestKey::RsaB.jwk();
    enc["kid"] = json!("enc");
    enc["use"] = json!("enc");
    enc["alg"] = json!("RSA-OAEP");
    let doc = json!({"keys": [TestKey::RsaA.jwk(), enc, {"kty": "XYZ", "kid": "odd"}, TestKey::Ec256.jwk()]});
    let v = validator_with(settings(), &doc);
    assert!(matches!(v.check(&token(json!({}))).await, Verdict::Accepted(_)));
    assert!(matches!(v.check(&token_with(TestKey::Ec256, json!({}), json!({}))).await, Verdict::Accepted(_)));
    let doubled = validator_with(settings(), &json!({"keys": [TestKey::RsaA.jwk(), twin]}));
    assert_eq!(doubled.check(&token(json!({}))).await, Verdict::Invalid, "two keys with the token's kid");
}

#[tokio::test]
async fn claim_rules() {
    let v = validator(settings());
    let now = testing::now();
    for (over, why) in [
        (json!({"exp": now - 120}), "expired"),
        (json!({"exp": ABSENT}), "no exp"),
        (json!({"exp": "tomorrow"}), "exp not a number"),
        (json!({"nbf": now + 120}), "not valid yet"),
        (json!({"iat": now + 120}), "issued in the future"),
        (json!({"iat": "now"}), "iat not a number"),
        (json!({"iss": "https://other.example.org"}), "wrong iss"),
        (json!({"iss": "https://idp.example.org/"}), "iss with a trailing slash"),
        (json!({"iss": [ISS]}), "iss as an array"),
        (json!({"iss": ABSENT}), "no iss"),
        (json!({"aud": ["https://other.example.org/mcp"]}), "wrong aud"),
        (json!({"aud": ABSENT}), "no aud"),
        (json!({"aud": []}), "empty aud"),
        (json!({"sub": ABSENT}), "no sub"),
        (json!({"sub": ""}), "empty sub"),
        (json!({"sub": 42}), "sub not a string"),
        (json!({"sub": "user  1"}), "sub cleaning would change"),
    ] {
        assert_eq!(v.check(&token(over.clone())).await, Verdict::Invalid, "{why}: {over}");
    }
    assert!(matches!(v.check(&token(json!({"aud": AUD}))).await, Verdict::Accepted(_)), "aud as a string");
    assert!(matches!(v.check(&token(json!({"aud": ["ha", AUD]}))).await, Verdict::Accepted(_)), "aud with another value");
    assert!(matches!(v.check(&token(json!({"nbf": now - 10}))).await, Verdict::Accepted(_)));
    let slash = validator(OidcSettings { issuer: format!("{ISS}/"), ..settings() });
    assert_eq!(slash.check(&token(json!({}))).await, Verdict::Invalid, "the configured issuer has a slash, the token not");
    assert!(matches!(slash.check(&token(json!({"iss": format!("{ISS}/")}))).await, Verdict::Accepted(_)));
}

#[tokio::test]
async fn clock_skew_boundaries() {
    let v = validator(OidcSettings { clock_skew_secs: 60, ..settings() });
    let now = testing::now();
    // a few seconds of margin on each side, so a second ticking over cannot flip a result
    assert!(matches!(v.check(&token(json!({"exp": now - 55}))).await, Verdict::Accepted(_)), "expired within the skew");
    assert_eq!(v.check(&token(json!({"exp": now - 65}))).await, Verdict::Invalid, "expired beyond the skew");
    assert!(matches!(v.check(&token(json!({"nbf": now + 55}))).await, Verdict::Accepted(_)));
    assert_eq!(v.check(&token(json!({"nbf": now + 65}))).await, Verdict::Invalid);
    assert!(matches!(v.check(&token(json!({"iat": now + 55}))).await, Verdict::Accepted(_)));
    assert_eq!(v.check(&token(json!({"iat": now + 65}))).await, Verdict::Invalid);
    let none = validator(OidcSettings { clock_skew_secs: 0, ..settings() });
    assert_eq!(none.check(&token(json!({"exp": now - 5}))).await, Verdict::Invalid);
}

/// The reason of the newest event in the record.
fn last_reason(v: &Validator) -> Option<String> {
    v.recent().first().and_then(|e| e.reason.clone())
}

#[tokio::test]
async fn id_tokens_are_refused_with_every_permission_setting() {
    let groups = OidcSettings { groups_claim: Some("groups".into()), ..settings() };
    let groups_only = OidcSettings { scope_read: None, scope_write: None, ..groups.clone() };
    let client_aud = OidcSettings { audience: vec!["ha".into(), AUD.into()], ..groups.clone() };
    for s in [settings(), groups, groups_only, client_aud] {
        let v = validator(s);
        let base = json!({"groups": ["simmer-writer"], "azp": "ha"});
        assert!(matches!(v.check(&token(base.clone())).await, Verdict::Accepted(_)), "the access token itself passes");
        for (marker, why) in [(json!({"at_hash": "x"}), "(at_hash)"), (json!({"c_hash": "x"}), "(c_hash)"), (json!({"typ": "ID"}), "(typ ID)"), (json!({"typ": "id"}), "(typ ID)")] {
            let t = token_with(TestKey::RsaA, json!({"typ": "JWT"}), merge(&merge(&base, &marker), &json!({"aud": "ha"})));
            assert_eq!(v.check(&t).await, Verdict::Invalid, "{marker} with the client as audience");
            let t = token(merge(&base, &marker));
            assert_eq!(v.check(&t).await, Verdict::Invalid, "{marker} with the resource as audience, header typ at+jwt");
            assert_eq!(last_reason(&v), Some(format!("an ID token, not an access token {why}")));
        }
    }
}

#[tokio::test]
async fn an_authentik_id_token_is_refused_under_the_group_rule_alone() {
    // header typ JWT, the client ID as audience, the writer group, no scope claim, no nonce
    let s = OidcSettings { scope_read: None, scope_write: None, groups_claim: Some("groups".into()), audience: vec!["ha".into(), AUD.into()], ..settings() };
    let v = validator(s);
    let id_token = json!({
        "aud": "ha", "auth_time": testing::now() - 5, "acr": "goauthentik.io/providers/oauth2/default", "amr": ["pwd"],
        "sid": "s-1", "jti": "j-1", "groups": ["simmer-writer"], "preferred_username": "wanda", "scope": ABSENT, "client_id": ABSENT,
    });
    for typ in [json!("JWT"), json!(ABSENT)] {
        assert_eq!(v.check(&token_with(TestKey::RsaA, json!({"typ": typ}), id_token.clone())).await, Verdict::Invalid, "typ {typ}");
        assert_eq!(last_reason(&v).as_deref(), Some("not marked as an access token (no at+jwt type and no scope claim): an ID token?"));
    }
    // a scope claim of the wrong kind does not count
    assert_eq!(v.check(&token_with(TestKey::RsaA, json!({"typ": "JWT"}), merge(&id_token, &json!({"scope": null})))).await, Verdict::Invalid);
    // an empty one does
    let empty = merge(&id_token, &json!({"scope": ""}));
    assert_eq!(grant_of(&v, &token_with(TestKey::RsaA, json!({"typ": "JWT"}), empty)).await, Some(McpGrant::ReadWrite));
    let empty = merge(&id_token, &json!({"scp": []}));
    assert_eq!(grant_of(&v, &token_with(TestKey::RsaA, json!({"typ": "JWT"}), empty)).await, Some(McpGrant::ReadWrite));
}

#[tokio::test]
async fn a_nonce_does_not_make_an_id_token() {
    // Authentik copies the client's nonce into the access token.
    let v = validator(settings());
    let authentik = json!({"azp": "ha", "client_id": ABSENT, "uid": "u-1", "nonce": "n-1", "scope": "openid simmer:read simmer:write"});
    assert_eq!(grant_of(&v, &token_with(TestKey::RsaA, json!({"typ": "JWT"}), authentik.clone())).await, Some(McpGrant::ReadWrite));
    let scp = json!({"azp": "ha", "client_id": ABSENT, "nonce": "n-1", "scope": ABSENT, "scp": ["simmer:read"]});
    assert_eq!(grant_of(&v, &token_with(TestKey::RsaA, json!({"typ": "JWT"}), scp)).await, Some(McpGrant::ReadOnly));
    // header typ at+jwt with a nonce and no scope claim, under the group rule
    let groups = validator(OidcSettings { scope_read: None, scope_write: None, groups_claim: Some("groups".into()), ..settings() });
    for typ in ["at+jwt", "application/at+jwt", "AT+JWT"] {
        let t = token_with(TestKey::RsaA, json!({"typ": typ}), json!({"nonce": "n-1", "scope": ABSENT, "groups": ["simmer-writer"]}));
        assert_eq!(grant_of(&groups, &t).await, Some(McpGrant::ReadWrite), "typ {typ}");
    }
}

#[tokio::test]
async fn the_wrong_audience_reason_names_the_tokens_audience() {
    let v = validator(settings());
    for (aud, says) in [
        (json!("ha"), "ha"),
        (json!(["ha", "other"]), "ha, other"),
        (json!(["a", "b", "c", "d", "e", "f"]), "a, b, c, d, e"),
        (json!([]), "none"),
        (json!(["line\nbreak"]), "line break"),
    ] {
        assert_eq!(v.check(&token(json!({"aud": aud}))).await, Verdict::Invalid, "{aud}");
        assert_eq!(last_reason(&v), Some(format!("wrong audience (the token is for: {says})")), "{aud}");
    }
    let long = "x".repeat(200);
    assert_eq!(v.check(&token(json!({"aud": long}))).await, Verdict::Invalid);
    assert_eq!(last_reason(&v), Some(format!("wrong audience (the token is for: {}…)", "x".repeat(120))));
    // with the issuer wrong too, nothing of the token is shown: the crate finds the issuer first,
    // and an array that holds the issuer passes it but is not the issuer byte for byte
    assert_eq!(v.check(&token(json!({"aud": "ha", "iss": "https://other.example.org"}))).await, Verdict::Invalid);
    assert_eq!(last_reason(&v).as_deref(), Some("wrong issuer"));
    assert_eq!(v.check(&token(json!({"aud": "ha", "iss": [ISS]}))).await, Verdict::Invalid);
    assert_eq!(last_reason(&v).as_deref(), Some("wrong audience"));
    // nor when the signature is bad
    let forged = sign(&testing::header(TestKey::RsaA), &claims(json!({"aud": "ha"})), TestKey::RsaB, Algorithm::RS256);
    assert_eq!(v.check(&forged).await, Verdict::Invalid);
    assert!(last_reason(&v).is_some_and(|r| !r.contains("ha")), "{:?}", last_reason(&v));
    // an early refusal has a reason and nothing else
    let e = &v.recent()[0];
    assert_eq!((e.principal.as_deref(), e.name.as_deref(), e.client.as_deref(), e.scopes.len(), e.groups.as_ref(), e.grant), (None, None, None, 0, None, None));
}

#[tokio::test]
async fn the_record_of_recent_sign_ins() {
    use crate::oidc::Outcome;
    let s = OidcSettings { groups_claim: Some("groups".into()), username_claim: Some("preferred_username".into()), ..settings() };
    let v = validator(s.clone());
    assert!(v.recent().is_empty());
    let good = token(json!({"preferred_username": "wanda", "groups": ["simmer-writer"], "azp": "ha", "client_id": ABSENT}));
    let refused = token(json!({"preferred_username": "rita", "at_hash": "x", "groups": ABSENT}));
    let no_grant = token(json!({"preferred_username": "nina", "scope": "openid", "groups": ["simmer-reader"]}));
    for t in [&good, &refused, &no_grant, &good, &refused] {
        v.check(t).await;
    }
    let r = v.recent();
    assert_eq!(r.len(), 3, "a token sent twice appears once: {r:?}");
    assert_eq!(r.iter().map(|e| e.outcome).collect::<Vec<_>>(), [Outcome::NoGrant, Outcome::Refused, Outcome::Accepted], "newest first");

    let n = &r[0];
    assert_eq!(n.reason.as_deref(), Some("no grant: no matching scope"));
    assert_eq!((n.principal.as_deref(), n.name.as_deref(), n.client.as_deref(), n.grant), (Some("oidc:nina"), Some("nina"), Some("ha"), None));
    assert_eq!(n.scopes, ["openid"]);
    assert_eq!(n.groups, Some(vec!["simmer-reader".to_string()]));

    let f = &r[1];
    assert_eq!(f.reason.as_deref(), Some("an ID token, not an access token (at_hash)"));
    assert_eq!((f.principal.as_deref(), f.name.as_deref(), f.grant), (None, Some("rita"), None), "refused before the principal was worked out");
    assert_eq!(f.groups, Some(vec![]), "the group rule is on, the token has none");

    let a = &r[2];
    assert_eq!(a.reason, None);
    assert_eq!((a.principal.as_deref(), a.name.as_deref(), a.client.as_deref(), a.grant), (Some("oidc:wanda"), Some("wanda"), Some("ha"), Some(McpGrant::ReadWrite)));
    assert_eq!(a.scopes, ["simmer:read", "simmer:write"]);
    assert_eq!(a.to_json()["grant"], "read-write");
    assert!(a.at <= chrono::Utc::now());

    // without the group rule the groups are None
    let plain = validator(settings());
    plain.check(&token(json!({"groups": ["x"]}))).await;
    assert_eq!(plain.recent()[0].groups, None);

    // lists are cut as in the log line
    let many: Vec<String> = (0..30).map(|i| format!("{i}-{}", "s".repeat(80))).collect();
    plain.check(&token(json!({"scope": many.join(" ")}))).await;
    let e = &plain.recent()[0];
    assert_eq!(e.scopes.len(), 20);
    assert!(e.scopes.iter().all(|x| x.len() <= 64 + '…'.len_utf8()), "{:?}", e.scopes);

    // at most 8; the oldest go first
    for i in 0..10 {
        v.check(&format!("a.b{i}")).await;
    }
    let r = v.recent();
    assert_eq!(r.len(), 8);
    assert!(r.iter().all(|e| e.outcome == Outcome::Refused && e.reason.as_deref() == Some("not a JWT")));

    // no keys: not recorded
    let down = validator(OidcSettings { jwks_cache_ttl_secs: 0, ..settings() });
    assert!(matches!(down.check(&good).await, Verdict::Unavailable { .. }));
    assert!(down.recent().is_empty());

    // a rebuilt validator starts empty
    assert!(v.rebuilt(s).recent().is_empty());
}

#[tokio::test]
async fn allowed_clients() {
    let v = validator(OidcSettings { allowed_clients: vec!["ha".into()], ..settings() });
    let no_client = json!({"client_id": ABSENT});
    for (over, ok) in [
        (json!({"azp": "ha", "client_id": ABSENT}), true),
        (json!({"client_id": "ha"}), true),
        (json!({"azp": "ha", "client_id": "ha"}), true),
        (json!({"azp": "ha", "client_id": "other"}), false),
        (json!({"azp": "other", "client_id": "ha"}), false),
        (json!({"client_id": "other"}), false),
        (no_client, false),
    ] {
        assert_eq!(matches!(v.check(&token(over.clone())).await, Verdict::Accepted(_)), ok, "{over}");
    }
    // Without the setting the client is not checked.
    assert!(matches!(validator(settings()).check(&token(json!({"client_id": ABSENT}))).await, Verdict::Accepted(_)));
}

#[tokio::test]
async fn grants_through_the_whole_check() {
    let scopes = validator(settings());
    assert_eq!(grant_of(&scopes, &token(json!({"scope": ABSENT, "scp": ["simmer:read"]}))).await, Some(McpGrant::ReadOnly), "Authelia's scp array");
    assert_eq!(grant_of(&scopes, &token(json!({"scope": "simmer:write"}))).await, Some(McpGrant::ReadWrite));
    assert_eq!(scopes.check(&token(json!({"scope": "openid profile", "groups": ["simmer-writer"]}))).await, Verdict::NoGrant, "groups ignored without groups_claim");

    let both = validator(OidcSettings { groups_claim: Some("groups".into()), ..settings() });
    // The four test users of plan section 15.2: both scopes, and their groups.
    let authelia = |groups: Value| token(json!({"scope": ABSENT, "scp": ["simmer:read", "simmer:write", "offline_access"], "groups": groups}));
    assert_eq!(both.check(&authelia(Value::Null)).await, Verdict::NoGrant, "groups: null");
    assert_eq!(grant_of(&both, &authelia(json!(["simmer-reader"]))).await, Some(McpGrant::ReadOnly));
    assert_eq!(grant_of(&both, &authelia(json!(["simmer-writer"]))).await, Some(McpGrant::ReadWrite));
    assert_eq!(grant_of(&both, &authelia(json!(["simmer-reader", "simmer-writer"]))).await, Some(McpGrant::ReadWrite));
    assert_eq!(grant_of(&both, &authelia(json!("simmer-writer"))).await, Some(McpGrant::ReadWrite), "groups as one string");
    assert_eq!(both.check(&token(json!({"scope": "openid", "groups": ["admin"]}))).await, Verdict::NoGrant);

    let none = validator(OidcSettings { scope_read: None, scope_write: None, groups_claim: None, ..settings() });
    assert_eq!(none.check(&token(json!({"groups": ["simmer-writer"]}))).await, Verdict::NoGrant, "no rule fails closed");
}

#[tokio::test]
async fn the_principal() {
    let v = validator(settings());
    assert_eq!(v.check(&token(json!({"preferred_username": "jane"}))).await, accepted("oidc:user-1", McpGrant::ReadWrite));
    let named = validator(OidcSettings { username_claim: Some("preferred_username".into()), ..settings() });
    assert_eq!(named.check(&token(json!({"preferred_username": "jane"}))).await, accepted("oidc:jane", McpGrant::ReadWrite));
    assert_eq!(named.check(&token(json!({}))).await, accepted("oidc:user-1", McpGrant::ReadWrite), "claim absent: sub");
    assert_eq!(named.check(&token(json!({"preferred_username": "jane\tdoe"}))).await, Verdict::Invalid);
    assert_eq!(named.check(&token(json!({"preferred_username": "j".repeat(196)}))).await, Verdict::Invalid, "201 bytes with the prefix");
    assert!(matches!(named.check(&token(json!({"preferred_username": "j".repeat(195)}))).await, Verdict::Accepted(_)));
    let a = v.check(&token(json!({"sub": "u-1", "preferred_username": "jane"}))).await;
    let b = v.check(&token(json!({"sub": "u-2", "preferred_username": "jane"}))).await;
    assert_ne!(a, b, "same display name, two subjects");
}

#[tokio::test]
async fn expired_cached_keys_are_not_used() {
    let v = validator(OidcSettings { jwks_cache_ttl_secs: 0, ..settings() });
    // The keys are past their lifetime and the rate limit forbids a fetch: no keys, not a bad token.
    assert!(matches!(v.check(&token(json!({}))).await, Verdict::Unavailable { retry_after_secs } if retry_after_secs >= 1));
}

#[tokio::test]
async fn each_token_counts_as_new_once() {
    let v = validator(settings());
    let t = token(json!({}));
    assert!(matches!(v.check(&t).await, Verdict::Accepted(_)));
    assert!(!v.first_time(&t, Duration::from_secs(60)), "the check remembered it");
    let bad = "not.a.jwt";
    assert_eq!(v.check(bad).await, Verdict::Invalid);
    assert!(!v.first_time(bad, Duration::from_secs(60)), "refused ones too");
    assert!(v.first_time("another.token.value", Duration::from_secs(60)));
}

#[test]
fn clean_makes_one_short_line() {
    assert_eq!(clean("a\nb\tc  d\u{2028}e", 100), "a b c d e");
    assert_eq!(clean("ééé", 3), "é…");
    assert_eq!(clean("abc", 3), "abc");
    assert_eq!(list(&[]), "none");
    let many: Vec<String> = (0..25).map(|i| format!("g{i}")).collect();
    assert!(list(&many).ends_with("(+5 more)"));
}

#[test]
fn the_no_grant_reason_names_the_rule() {
    let s = OidcSettings { groups_claim: Some("groups".into()), ..settings() };
    assert_eq!(no_grant_reason(&s, &["simmer:read".into()], &[]), "no grant: no matching group");
    assert_eq!(no_grant_reason(&s, &[], &["simmer-reader".into()]), "no grant: no matching scope");
    assert_eq!(no_grant_reason(&s, &[], &[]), "no grant: no matching scope, no matching group");
}
