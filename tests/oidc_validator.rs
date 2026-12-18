//! The OIDC validator against the mock provider of `tests/common/oidc.rs`: fetching, the key
//! cache and its limits, the provider's failures, the log line per new token, and the Test
//! button (`Validator::probe`). The token checks themselves are unit tests in `src/oidc/`.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::oidc::{MockProvider, TestKey, ABSENT};
use serde_json::{json, Value};
use simmer::features::McpMode;
use simmer::oidc::{McpGrant, OidcSettings, Validator, Verdict};

const RESOURCE: &str = "https://simmer.example.org/mcp";

fn quick(s: OidcSettings) -> OidcSettings {
    OidcSettings { jwks_min_refresh_secs: 1, ..s }
}

fn accepted(v: &Verdict) -> bool {
    matches!(v, Verdict::Accepted(_))
}

fn unavailable(v: &Verdict) -> bool {
    matches!(v, Verdict::Unavailable { retry_after_secs } if *retry_after_secs >= 1)
}

async fn past_the_window() {
    tokio::time::sleep(Duration::from_millis(1100)).await;
}

#[tokio::test]
async fn keys_are_fetched_on_first_use_and_kept() {
    let p = MockProvider::start().await;
    let v = Validator::new(p.settings(RESOURCE));
    assert_eq!((p.discovery_fetches(), p.key_fetches()), (0, 0), "nothing is fetched at construction");
    let t = p.token(json!({"scope": "simmer:read"}));
    match v.check(&t).await {
        Verdict::Accepted(id) => {
            assert_eq!(id.caller.principal, "oidc:test-subject");
            assert_eq!(id.grant, McpGrant::ReadOnly);
        }
        other => panic!("{other:?}"),
    }
    for _ in 0..5 {
        assert!(accepted(&v.check(&p.token(json!({}))).await));
    }
    assert_eq!((p.discovery_fetches(), p.key_fetches()), (1, 1));
}

#[tokio::test]
async fn with_jwks_url_the_discovery_document_is_not_needed() {
    let p = MockProvider::start().await;
    let v = Validator::new(OidcSettings { jwks_url: Some(p.jwks_url()), ..p.settings(RESOURCE) });
    p.set_document_issuer(Some("https://wrong.example.org"));
    assert!(accepted(&v.check(&p.token(json!({}))).await));
    assert_eq!((p.discovery_fetches(), p.key_fetches()), (0, 1));
}

#[tokio::test]
async fn an_unknown_kid_causes_one_refresh_per_window() {
    let p = MockProvider::start().await;
    let v = Validator::new(quick(p.settings(RESOURCE)));
    assert!(accepted(&v.check(&p.token(json!({}))).await));
    assert_eq!(p.key_fetches(), 1);
    p.rotate();
    let new = p.token(json!({}));
    // Inside the window of the first fetch the new kid is not fetched for: refused.
    assert_eq!(v.check(&new).await, Verdict::Invalid);
    assert_eq!(p.key_fetches(), 1);
    past_the_window().await;
    assert!(accepted(&v.check(&p.token(json!({"sub": "after-rotation"}))).await));
    assert_eq!(p.key_fetches(), 2, "one refresh for the new kid");
    // Random kids inside the window do not fetch again.
    for i in 0..5 {
        let t = p.token_with(p.signing_key(), json!({"kid": format!("random-{i}")}), json!({}));
        assert_eq!(v.check(&t).await, Verdict::Invalid);
    }
    assert_eq!(p.key_fetches(), 2);
    // The old key is gone with the rotation.
    let old = p.token_with(TestKey::RsaA, json!({}), json!({"sub": "old"}));
    assert_eq!(v.check(&old).await, Verdict::Invalid);
}

#[tokio::test]
async fn concurrent_requests_with_a_new_kid_share_one_fetch() {
    let p = MockProvider::start().await;
    let v = Arc::new(Validator::new(quick(p.settings(RESOURCE))));
    assert!(accepted(&v.check(&p.token(json!({}))).await));
    p.rotate();
    past_the_window().await;
    p.set_delay(Duration::from_millis(300));
    let before = p.key_fetches();
    let mut set = tokio::task::JoinSet::new();
    for i in 0..8 {
        let v = v.clone();
        let t = p.token(json!({"sub": format!("user-{i}")}));
        set.spawn(async move { v.check(&t).await });
    }
    while let Some(r) = set.join_next().await {
        let verdict = r.unwrap();
        assert!(accepted(&verdict), "{verdict:?}");
    }
    assert_eq!(p.key_fetches() - before, 1);
}

#[tokio::test]
async fn a_provider_down_at_first_use_is_used_once_it_is_up() {
    let p = MockProvider::start().await;
    let v = Validator::new(quick(p.settings(RESOURCE)));
    p.stop();
    let t = p.token(json!({}));
    assert!(unavailable(&v.check(&t).await));
    assert!(unavailable(&v.check(&t).await), "inside the window: no fetch, still unavailable");
    p.restart().await;
    past_the_window().await;
    assert!(accepted(&v.check(&t).await), "the same validator recovers");
}

#[tokio::test]
async fn expired_keys_and_a_provider_down_mean_unavailable_never_invalid() {
    let p = MockProvider::start().await;
    let v = Validator::new(OidcSettings { jwks_cache_ttl_secs: 1, ..quick(p.settings(RESOURCE)) });
    let t = p.token(json!({}));
    assert!(accepted(&v.check(&t).await));
    p.stop();
    assert!(accepted(&v.check(&t).await), "the cached keys serve while they are valid");
    past_the_window().await;
    let verdict = v.check(&t).await;
    assert!(unavailable(&verdict), "{verdict:?}");
    // A token with an unknown kid is no different while there are no keys.
    let other = p.token_with(TestKey::RsaA, json!({"kid": "unknown"}), json!({}));
    assert!(unavailable(&v.check(&other).await));
    p.restart().await;
    past_the_window().await;
    assert!(accepted(&v.check(&t).await));
}

#[tokio::test]
async fn a_discovery_document_with_another_issuer_gives_no_keys() {
    let p = MockProvider::start().await;
    p.set_document_issuer(Some(&format!("{}/", p.issuer())));
    let v = Validator::new(p.settings(RESOURCE));
    assert!(unavailable(&v.check(&p.token(json!({}))).await));
    assert_eq!((p.discovery_fetches(), p.key_fetches()), (1, 0), "its keys were never fetched");
}

#[tokio::test]
async fn redirects_are_not_followed() {
    for (discovery, keys) in [(true, false), (false, true)] {
        let p = MockProvider::start().await;
        p.set_redirect(discovery, keys);
        let v = Validator::new(p.settings(RESOURCE));
        assert!(unavailable(&v.check(&p.token(json!({}))).await));
        assert_eq!(p.elsewhere_hits(), 0, "discovery {discovery}, keys {keys}");
    }
}

#[tokio::test]
async fn a_slow_provider_hits_the_time_limit() {
    let p = MockProvider::start().await;
    p.set_delay(Duration::from_secs(3));
    let v = Validator::new(p.settings(RESOURCE)).with_fetch_timeout(Duration::from_millis(300));
    let started = Instant::now();
    assert!(unavailable(&v.check(&p.token(json!({}))).await));
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());
}

#[tokio::test]
async fn an_oversized_key_set_is_refused() {
    let p = MockProvider::start().await;
    p.set_oversized_keys(true);
    let v = Validator::new(quick(p.settings(RESOURCE)));
    assert!(unavailable(&v.check(&p.token(json!({}))).await));
    // The same set at its normal size is fine.
    p.set_oversized_keys(false);
    past_the_window().await;
    assert!(accepted(&v.check(&p.token(json!({}))).await));
}

#[tokio::test]
async fn a_key_set_without_a_usable_key_keeps_the_old_keys() {
    let p = MockProvider::start().await;
    let v = Validator::new(quick(p.settings(RESOURCE)));
    assert!(accepted(&v.check(&p.token(json!({}))).await));
    // The provider now publishes only an encryption key; a refresh is caused by a new kid.
    let mut enc = TestKey::RsaB.jwk();
    enc["use"] = json!("enc");
    enc["alg"] = json!("RSA-OAEP");
    p.set_jwks_body(Some(json!({"keys": [enc]})));
    past_the_window().await;
    let unknown = p.token_with(TestKey::RsaB, json!({}), json!({}));
    assert_eq!(v.check(&unknown).await, Verdict::Invalid);
    assert_eq!(p.key_fetches(), 2);
    assert!(accepted(&v.check(&p.token(json!({"sub": "still"}))).await), "the checked set stays");
}

#[tokio::test]
async fn nothing_is_fetched_while_oidc_is_off() {
    let p = MockProvider::start().await;
    let v = Validator::new(OidcSettings { enabled: false, ..p.settings(RESOURCE) });
    assert_eq!(v.check(&p.token(json!({}))).await, Verdict::Invalid);
    assert_eq!((p.discovery_fetches(), p.key_fetches()), (0, 0));
}

// ----- the log line per new token ------------------------------------------------------------

thread_local! {
    static CAPTURING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// One process-wide subscriber that keeps only the events of a thread that is capturing. A
/// scoped subscriber (`set_default`) misses lines here: tracing caches per call site whether
/// anyone listens, and while only one subscriber exists it asks the default of whichever
/// thread reaches a call site first, which for the other tests' threads is nobody. For the
/// same reason the filter is a dynamic one, which tracing asks on every event.
fn captured() -> &'static Arc<simmer::logbuf::LogBuffer> {
    static BUF: std::sync::OnceLock<Arc<simmer::logbuf::LogBuffer>> = std::sync::OnceLock::new();
    BUF.get_or_init(|| {
        use tracing_subscriber::layer::{Layer, SubscriberExt};
        let buf = Arc::new(simmer::logbuf::LogBuffer::new());
        let only_capturing = tracing_subscriber::filter::dynamic_filter_fn(|_, _| CAPTURING.with(|c| c.get()));
        let subscriber = tracing_subscriber::registry().with(simmer::logbuf::CaptureLayer::new(buf.clone()).with_filter(only_capturing));
        tracing::subscriber::set_global_default(subscriber).expect("no other subscriber in this test binary");
        tracing::callsite::rebuild_interest_cache();
        buf
    })
}

/// The `simmer::oidc` lines about tokens logged on this thread while `f` runs (the test runs
/// on a current-thread runtime, so the validator logs on this thread).
async fn lines_of<F: std::future::Future<Output = ()>>(f: F) -> Vec<(String, Vec<(String, String)>)> {
    let buf = captured();
    let after = buf.snapshot(0, None, 1).last_seq;
    CAPTURING.with(|c| c.set(true));
    f.await;
    CAPTURING.with(|c| c.set(false));
    buf.snapshot(after, None, 1000).entries.into_iter().filter(|r| r.target == "simmer::oidc" && r.message.contains("token")).map(|r| (r.message, r.fields)).collect()
}

fn field<'a>(fields: &'a [(String, String)], name: &str) -> Option<&'a str> {
    fields.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

#[tokio::test]
async fn each_new_token_is_logged_once() {
    let p = MockProvider::start().await;
    let v = Validator::new(OidcSettings { groups_claim: Some("groups".into()), ..p.settings(RESOURCE) });
    let writer = p.token(json!({"scope": ABSENT, "scp": ["simmer:read", "simmer:write"], "groups": ["simmer-writer"], "preferred_username": "jane"}));
    let nobody = p.token(json!({"scope": ABSENT, "scp": ["simmer:read", "simmer:write"], "groups": null, "sub": "u-2"}));
    let forged = {
        let t = p.token_with(TestKey::RsaA, json!({}), json!({"sub": "u-3", "groups": ["simmer-writer"]}));
        // another first character: the signature's first bits change, its length does not
        let (head, sig) = t.rsplit_once('.').unwrap();
        let first = if sig.starts_with('A') { 'B' } else { 'A' };
        format!("{head}.{first}{}", &sig[1..])
    };
    let got = lines_of(async {
        for _ in 0..3 {
            assert!(accepted(&v.check(&writer).await));
            assert_eq!(v.check(&nobody).await, Verdict::NoGrant);
            assert_eq!(v.check(&forged).await, Verdict::Invalid);
        }
    })
    .await;
    assert_eq!(got.len(), 3, "{got:#?}");

    let (msg, f) = &got[0];
    assert_eq!(msg, "OIDC token accepted at /mcp");
    assert_eq!(field(f, "principal"), Some("oidc:test-subject"));
    assert_eq!(field(f, "name"), Some("jane"));
    assert_eq!(field(f, "client"), Some("test-client"));
    assert_eq!(field(f, "scopes"), Some("simmer:read, simmer:write"));
    assert_eq!(field(f, "groups"), Some("simmer-writer"));
    assert_eq!(field(f, "grant"), Some("read-write"));

    let (msg, f) = &got[1];
    assert_eq!(msg, "OIDC token refused at /mcp");
    assert_eq!(field(f, "reason"), Some("no grant: no matching group"));
    assert_eq!(field(f, "groups"), Some("none"));

    let (msg, f) = &got[2];
    assert_eq!(msg, "OIDC token refused at /mcp");
    assert_eq!(field(f, "reason"), Some("bad signature"));
    assert_eq!(field(f, "kid"), Some("rsa-a"));
    assert_eq!(field(f, "alg"), Some("RS256"));
    assert_eq!(field(f, "groups"), None, "no claim of an unverified token");
    assert_eq!(field(f, "principal"), None);

    for (_, f) in got.iter() {
        for (_, value) in f {
            for t in [&writer, &nobody, &forged] {
                assert!(!value.contains(t.as_str()), "a token in the log");
            }
        }
    }
}

// ----- the Test button -------------------------------------------------------------------------

fn check<'a>(report: &'a Value, id: &str) -> Option<&'a Value> {
    report["checks"].as_array().unwrap().iter().find(|c| c["id"] == id)
}

fn ok(report: &Value, id: &str) -> bool {
    check(report, id).unwrap_or_else(|| panic!("no check {id} in {report:#}"))["ok"] == true
}

#[tokio::test]
async fn probe_with_a_good_provider() {
    let p = MockProvider::start().await;
    let s = OidcSettings { scopes_advertised: Some(vec!["simmer:read".into(), "simmer:write".into(), "offline_access".into(), "groups".into()]), groups_claim: Some("groups".into()), ..p.settings(RESOURCE) };
    let v = Validator::new(s);
    let r = v.probe(McpMode::ReadWrite).await.to_json();
    assert_eq!(r["ok"], true, "{r:#}");
    for id in ["settings", "discovery", "issuer", "keys", "resource"] {
        assert!(ok(&r, id), "{id}: {r:#}");
    }
    assert_eq!(r["keys"], json!([{"kid": "rsa-a", "alg": "RS256", "type": "RSA", "usable": true}]));
    assert_eq!(r["rules"], "scopes: read simmer:read, write simmer:write; groups: claim groups, read simmer-reader, write simmer-writer (the lower of the two counts)");
    let notes = r["notes"].to_string();
    assert!(notes.contains("shared token is on"), "{notes}");
    assert!(!notes.contains("client_secret_post") && !notes.contains("offline_access") && !notes.contains("groups scope"), "{notes}");
    assert_eq!((p.discovery_fetches(), p.key_fetches()), (1, 1));
    // The probe leaves the validator's own key cache alone.
    assert!(accepted(&v.check(&p.token(json!({"scope": "simmer:read", "groups": ["simmer-reader"]}))).await));
    assert_eq!(p.key_fetches(), 2);
}

#[tokio::test]
async fn probe_gives_hints_that_do_not_fail() {
    let p = MockProvider::start().await;
    p.set_discovery_fields(json!({"token_endpoint_auth_methods_supported": ["client_secret_basic"], "code_challenge_methods_supported": ABSENT}));
    let v = Validator::new(OidcSettings { groups_claim: Some("groups".into()), shared_token: false, require_https: false, ..p.settings(RESOURCE) });
    let r = v.probe(McpMode::ReadWrite).await.to_json();
    assert_eq!(r["ok"], true, "{r:#}");
    let notes = r["notes"].to_string();
    for hint in ["client_secret_post", "S256", "offline_access", "group scopes the provider offers (groups)", "shared token is off", "unencrypted"] {
        assert!(notes.contains(hint), "{hint} in {notes}");
    }
}

#[tokio::test]
async fn probe_with_an_unreachable_provider() {
    let p = MockProvider::start().await;
    p.stop();
    let r = Validator::new(p.settings(RESOURCE)).probe(McpMode::ReadWrite).await.to_json();
    assert_eq!(r["ok"], false);
    assert!(!ok(&r, "discovery"));
    assert!(check(&r, "discovery").unwrap()["message"].as_str().unwrap().contains("cannot connect"), "{r:#}");
    assert!(!ok(&r, "keys"));
    assert!(ok(&r, "settings"));
}

#[tokio::test]
async fn probe_with_another_issuer() {
    let p = MockProvider::start().await;
    p.set_document_issuer(Some("https://idp.example.org"));
    let r = Validator::new(p.settings(RESOURCE)).probe(McpMode::ReadWrite).await.to_json();
    assert_eq!(r["ok"], false);
    assert!(ok(&r, "discovery"));
    assert!(!ok(&r, "issuer"));
    assert!(check(&r, "issuer").unwrap()["message"].as_str().unwrap().contains("byte for byte"));
}

#[tokio::test]
async fn probe_without_a_usable_key() {
    let p = MockProvider::start().await;
    p.set_keys(&[TestKey::Ec384], TestKey::Ec384);
    let r = Validator::new(p.settings(RESOURCE)).probe(McpMode::ReadWrite).await.to_json();
    assert_eq!(r["ok"], false);
    assert!(!ok(&r, "keys"));
    let m = check(&r, "keys").unwrap()["message"].as_str().unwrap();
    assert!(m.contains("ec-p384") && m.contains("ES384"), "{m}");
    assert_eq!(r["keys"], json!([{"kid": "ec-p384", "alg": "ES384", "type": "EC P-384", "usable": false}]));
}

#[tokio::test]
async fn probe_while_oidc_is_off_and_its_rate_limit() {
    let p = MockProvider::start().await;
    let v = Validator::new(OidcSettings { enabled: false, ..p.settings(RESOURCE) });
    let r = v.probe(McpMode::ReadOnly).await.to_json();
    assert_eq!(r["ok"], true, "{r:#}");
    assert!(check(&r, "resource").unwrap()["message"].as_str().unwrap().contains("only once OIDC is on"));
    assert!(r["notes"].to_string().contains("OIDC is off"));
    assert_eq!(p.discovery_fetches(), 1);

    let again = v.probe(McpMode::ReadOnly).await.to_json();
    assert_eq!(again["ok"], false);
    assert_eq!(again["checks"].as_array().unwrap().len(), 1);
    assert!(!ok(&again, "wait"));
    assert!(again["summary"].as_str().unwrap().contains("10 seconds"));
    assert_eq!(p.discovery_fetches(), 1, "no fetch inside the 10 seconds");
}

#[tokio::test]
async fn probe_names_a_tls_ca_that_cannot_be_read() {
    let p = MockProvider::start().await;
    let v = Validator::new(OidcSettings { tls_ca: Some("/nonexistent/oidc-ca.pem".into()), ..p.settings(RESOURCE) });
    let r = v.probe(McpMode::ReadWrite).await.to_json();
    assert!(!ok(&r, "tls_ca"), "{r:#}");
    assert!(!ok(&r, "discovery"));
    // and the token check answers 503, not 401
    let v = Validator::new(OidcSettings { tls_ca: Some("/nonexistent/oidc-ca.pem".into()), ..p.settings(RESOURCE) });
    assert!(unavailable(&v.check(&p.token(json!({}))).await));
}

/// A provider over TLS with the certificate of `tests/fixtures/ldap/` (for 127.0.0.1, signed by
/// the test CA there), answering every request with its discovery document. Returns the
/// issuer, `https://127.0.0.1:<port>`.
fn tls_provider() -> String {
    use std::io::{Read, Write};
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ldap");
    let identity = native_tls::Identity::from_pkcs8(&std::fs::read(dir.join("server.pem")).unwrap(), &std::fs::read(dir.join("server.key")).unwrap()).unwrap();
    let acceptor = native_tls::TlsAcceptor::new(identity).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let issuer = format!("https://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let doc = json!({"issuer": issuer, "jwks_uri": format!("{issuer}/jwks")}).to_string();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let Ok(mut tls) = acceptor.accept(stream) else { continue };
            let mut buf = [0u8; 4096];
            let _ = tls.read(&mut buf);
            let _ = write!(tls, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{doc}", doc.len());
            let _ = tls.shutdown();
        }
    });
    issuer
}

#[tokio::test]
async fn probe_names_a_certificate_that_does_not_verify() {
    let issuer = tls_provider();
    let s = OidcSettings { enabled: true, issuer: issuer.clone(), audience: vec![RESOURCE.into()], resource: Some(RESOURCE.into()), scope_read: Some("simmer:read".into()), ..Default::default() };
    let r = Validator::new(s.clone()).probe(McpMode::ReadOnly).await.to_json();
    let m = check(&r, "discovery").unwrap()["message"].as_str().unwrap().to_string();
    assert!(!ok(&r, "discovery"));
    assert!(m.contains("did not verify") && m.contains("mcp.oidc.tls_ca"), "{m}");
    // With the test CA as tls_ca the document is read.
    let ca = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ldap/ca.pem");
    let r = Validator::new(OidcSettings { tls_ca: Some(ca), ..s }).probe(McpMode::ReadOnly).await.to_json();
    assert!(ok(&r, "tls_ca") && ok(&r, "discovery") && ok(&r, "issuer"), "{r:#}");
}

// ----- the service keeps the validator -----------------------------------------------------------

#[tokio::test]
async fn a_settings_change_keeps_the_validator_and_its_keys() {
    let (_guard, fx) = fixture!(&[]);
    let live = simmer::service::live::Live::new(fx.svc.clone());
    let before = live.current().oidc.clone();
    let mut cfg = (*fx.svc.cfg).clone();
    cfg.mcp.mode = McpMode::ReadOnly;
    let after = live.apply(cfg);
    assert!(Arc::ptr_eq(&before, &after.oidc));
    assert!(Arc::ptr_eq(&before, &live.current().oidc));
    assert!(Arc::ptr_eq(&fx.svc.oidc, &fx.svc.as_caller(simmer::models::Caller::bearer()).oidc));
}
