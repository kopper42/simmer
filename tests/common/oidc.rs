//! A mock OIDC provider for the tests of `/mcp` with sign-in tokens.
//!
//! An axum server on `127.0.0.1` with a random port, plain HTTP (loopback is exempt from the
//! outbound HTTPS rule). It serves `/.well-known/openid-configuration` and a key set at
//! `/jwks`, signs tokens with the fixed test keys of `tests/fixtures/oidc/`, and can be made
//! to misbehave. Every response carries `Connection: close`, so that [`MockProvider::stop`]
//! really leaves nothing to talk to.
//!
//! ```ignore
//! let p = MockProvider::start().await;
//! let settings = p.settings("https://simmer.example.org/mcp"); // enabled, issuer, audience, scopes
//! let v = simmer::oidc::Validator::new(settings);
//! let t = p.token(json!({"scope": "simmer:read"}));            // defaults fill iss, aud, sub, exp, iat
//! assert!(matches!(v.check(&t).await, Verdict::Accepted(_)));
//! ```
//!
//! API:
//! - [`MockProvider::start`]; [`issuer`](MockProvider::issuer) (`http://127.0.0.1:<port>`, no
//!   trailing slash), [`discovery_url`](MockProvider::discovery_url),
//!   [`jwks_url`](MockProvider::jwks_url).
//! - [`settings(resource)`](MockProvider::settings): `OidcSettings` with `enabled: true`, this
//!   issuer, `audience = [resource]`, `resource`, `scope_read = simmer:read`,
//!   `scope_write = simmer:write`; everything else at its default (so `jwks_min_refresh_secs`
//!   is 60: lower it in tests that need a second fetch soon).
//! - Tokens: [`token(claims)`](MockProvider::token) signs with the current key (RS256, header
//!   `{alg, typ: at+jwt, kid}`); [`token_with(key, header, claims)`](MockProvider::token_with)
//!   with any fixture key, the header fields of `header` put over the usual ones. Claims not
//!   given are filled: `iss`, `aud` (the audience of the last `settings` call, else
//!   `https://simmer.example.org/mcp`), `sub` (`test-subject`), `exp` (now + 300), `iat` (now),
//!   `client_id` (`test-client`), `scope` (`simmer:read simmer:write`, so a token is accepted
//!   read-write with [`MockProvider::settings`]). The value [`ABSENT`] removes a field (header or claims); a
//!   JSON `null` is kept as `null`. [`claims(over)`](MockProvider::claims) gives the filled
//!   claims without signing.
//! - Keys: [`rotate`](MockProvider::rotate) switches between the RSA keys `rsa-a` and `rsa-b`
//!   (only the new one is published and it signs from then on);
//!   [`set_keys(published, signing)`](MockProvider::set_keys);
//!   [`set_jwks_body(Some(json))`](MockProvider::set_jwks_body) serves that document as the
//!   key set instead.
//! - Failures: [`stop`](MockProvider::stop) and [`restart`](MockProvider::restart) (same port),
//!   [`set_delay`](MockProvider::set_delay) (both documents answer late),
//!   [`set_redirect(discovery, keys)`](MockProvider::set_redirect) (302 to `/elsewhere`, which
//!   counts its hits in [`elsewhere_hits`](MockProvider::elsewhere_hits)),
//!   [`set_document_issuer`](MockProvider::set_document_issuer) (another `issuer` in the
//!   discovery document), [`set_discovery_fields`](MockProvider::set_discovery_fields) (fields
//!   put over the document, [`ABSENT`] removes one), [`set_oversized_keys`](MockProvider::set_oversized_keys)
//!   (a key set of 2 MiB, sent in chunks without a length).
//! - Counters: [`discovery_fetches`](MockProvider::discovery_fetches),
//!   [`key_fetches`](MockProvider::key_fetches).
#![allow(dead_code)]

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use serde_json::{json, Value};
use simmer::oidc::OidcSettings;

// re-exported for the tests that use this module; most test binaries do not
#[allow(unused_imports)]
pub use simmer::oidc::testing::{merge, TestKey, ABSENT};

pub const DEFAULT_AUDIENCE: &str = "https://simmer.example.org/mcp";

struct MockState {
    published: Vec<TestKey>,
    signing: TestKey,
    audience: String,
    document_issuer: Option<String>,
    discovery_fields: Value,
    jwks_body: Option<Value>,
    delay: Duration,
    redirect_discovery: bool,
    redirect_keys: bool,
    oversized_keys: bool,
    discovery_fetches: usize,
    key_fetches: usize,
    elsewhere_hits: usize,
}

struct Inner {
    addr: SocketAddr,
    st: Mutex<MockState>,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

/// The mock provider (module docs). Cheap to clone; all clones are the same provider.
#[derive(Clone)]
pub struct MockProvider {
    inner: Arc<Inner>,
}

impl MockProvider {
    pub async fn start() -> MockProvider {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let st = MockState {
            published: vec![TestKey::RsaA],
            signing: TestKey::RsaA,
            audience: DEFAULT_AUDIENCE.into(),
            document_issuer: None,
            discovery_fields: json!({}),
            jwks_body: None,
            delay: Duration::ZERO,
            redirect_discovery: false,
            redirect_keys: false,
            oversized_keys: false,
            discovery_fetches: 0,
            key_fetches: 0,
            elsewhere_hits: 0,
        };
        let p = MockProvider { inner: Arc::new(Inner { addr, st: Mutex::new(st), task: Mutex::new(None) }) };
        p.serve(listener);
        p
    }

    fn serve(&self, listener: tokio::net::TcpListener) {
        let app = Router::new()
            .route("/.well-known/openid-configuration", get(discovery))
            .route("/jwks", get(jwks))
            .route("/elsewhere", get(elsewhere))
            .layer(axum::middleware::map_response(|mut r: Response| async move {
                r.headers_mut().insert(header::CONNECTION, header::HeaderValue::from_static("close"));
                r
            }))
            .with_state(self.clone());
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        *self.inner.task.lock().unwrap() = Some(task);
    }

    fn st(&self) -> std::sync::MutexGuard<'_, MockState> {
        self.inner.st.lock().unwrap()
    }

    /// `http://127.0.0.1:<port>`.
    pub fn issuer(&self) -> String {
        format!("http://{}", self.inner.addr)
    }

    pub fn discovery_url(&self) -> String {
        format!("{}/.well-known/openid-configuration", self.issuer())
    }

    pub fn jwks_url(&self) -> String {
        format!("{}/jwks", self.issuer())
    }

    /// Ready settings for a server whose `/mcp` is at `resource` (module docs).
    pub fn settings(&self, resource: &str) -> OidcSettings {
        self.st().audience = resource.to_string();
        OidcSettings {
            enabled: true,
            issuer: self.issuer(),
            audience: vec![resource.to_string()],
            resource: Some(resource.to_string()),
            scope_read: Some("simmer:read".into()),
            scope_write: Some("simmer:write".into()),
            ..Default::default()
        }
    }

    /// The claims of a token: the defaults with `over` put in.
    pub fn claims(&self, over: Value) -> Value {
        let now = simmer::oidc::testing::now();
        let aud = self.st().audience.clone();
        merge(&json!({"iss": self.issuer(), "aud": [aud], "sub": "test-subject", "exp": now + 300, "iat": now, "client_id": "test-client", "scope": "simmer:read simmer:write"}), &over)
    }

    /// A token signed with the current key.
    pub fn token(&self, claims: Value) -> String {
        let key = self.signing_key();
        self.token_with(key, json!({}), claims)
    }

    /// A token signed with `key` (its default algorithm), with `header` put over the usual
    /// header and `claims` over the default claims.
    pub fn token_with(&self, key: TestKey, header: Value, claims: Value) -> String {
        let h = merge(&simmer::oidc::testing::header(key), &header);
        simmer::oidc::testing::sign(&h, &self.claims(claims), key, key.alg())
    }

    pub fn signing_key(&self) -> TestKey {
        self.st().signing
    }

    /// Switches between `rsa-a` and `rsa-b`: only the new key is published, and it signs.
    pub fn rotate(&self) -> TestKey {
        let mut st = self.st();
        let next = if st.signing == TestKey::RsaA { TestKey::RsaB } else { TestKey::RsaA };
        st.published = vec![next];
        st.signing = next;
        next
    }

    pub fn set_keys(&self, published: &[TestKey], signing: TestKey) {
        let mut st = self.st();
        st.published = published.to_vec();
        st.signing = signing;
    }

    /// Serve this document as the key set (`None`: the published keys again).
    pub fn set_jwks_body(&self, body: Option<Value>) {
        self.st().jwks_body = body;
    }

    /// Stop answering: the port is closed until [`Self::restart`].
    pub fn stop(&self) {
        if let Some(t) = self.inner.task.lock().unwrap().take() {
            t.abort();
        }
    }

    /// Answer again on the same port.
    pub async fn restart(&self) {
        self.stop();
        let mut tries = 0;
        let listener = loop {
            match tokio::net::TcpListener::bind(self.inner.addr).await {
                Ok(l) => break l,
                Err(e) if tries < 50 => {
                    tries += 1;
                    let _ = e;
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Err(e) => panic!("cannot bind {} again: {e}", self.inner.addr),
            }
        };
        self.serve(listener);
    }

    pub fn set_delay(&self, d: Duration) {
        self.st().delay = d;
    }

    /// Answer the discovery document and/or the key set with a 302 to `/elsewhere`.
    pub fn set_redirect(&self, discovery: bool, keys: bool) {
        let mut st = self.st();
        st.redirect_discovery = discovery;
        st.redirect_keys = keys;
    }

    /// Name another `issuer` in the discovery document (`None`: the real one).
    pub fn set_document_issuer(&self, issuer: Option<&str>) {
        self.st().document_issuer = issuer.map(str::to_string);
    }

    /// Fields put over the discovery document; [`ABSENT`] removes one.
    pub fn set_discovery_fields(&self, fields: Value) {
        self.st().discovery_fields = fields;
    }

    pub fn set_oversized_keys(&self, on: bool) {
        self.st().oversized_keys = on;
    }

    pub fn discovery_fetches(&self) -> usize {
        self.st().discovery_fetches
    }

    pub fn key_fetches(&self) -> usize {
        self.st().key_fetches
    }

    pub fn elsewhere_hits(&self) -> usize {
        self.st().elsewhere_hits
    }
}

fn json_response(v: &Value) -> Response {
    ([(header::CONTENT_TYPE, "application/json")], v.to_string()).into_response()
}

fn redirect(to: String) -> Response {
    (StatusCode::FOUND, [(header::LOCATION, to)]).into_response()
}

async fn discovery(State(p): State<MockProvider>) -> Response {
    let (delay, redirect_to, doc) = {
        let mut st = p.st();
        st.discovery_fetches += 1;
        let issuer = st.document_issuer.clone().unwrap_or_else(|| p.issuer());
        let base = json!({
            "issuer": issuer,
            "authorization_endpoint": format!("{}/authorize", p.issuer()),
            "token_endpoint": format!("{}/token", p.issuer()),
            "jwks_uri": p.jwks_url(),
            "response_types_supported": ["code"],
            "grant_types_supported": ["authorization_code", "refresh_token"],
            "token_endpoint_auth_methods_supported": ["client_secret_basic", "client_secret_post"],
            "code_challenge_methods_supported": ["S256"],
            "scopes_supported": ["openid", "profile", "groups", "offline_access", "simmer:read", "simmer:write"],
        });
        (st.delay, st.redirect_discovery.then(|| format!("{}/elsewhere", p.issuer())), merge(&base, &st.discovery_fields))
    };
    tokio::time::sleep(delay).await;
    match redirect_to {
        Some(to) => redirect(to),
        None => json_response(&doc),
    }
}

async fn jwks(State(p): State<MockProvider>) -> Response {
    let (delay, redirect_to, oversized, doc) = {
        let mut st = p.st();
        st.key_fetches += 1;
        let doc = st.jwks_body.clone().unwrap_or_else(|| json!({"keys": st.published.iter().map(|k| k.jwk()).collect::<Vec<_>>()}));
        (st.delay, st.redirect_keys.then(|| format!("{}/elsewhere", p.issuer())), st.oversized_keys, doc)
    };
    tokio::time::sleep(delay).await;
    if let Some(to) = redirect_to {
        return redirect(to);
    }
    if oversized {
        // 2 MiB in 64 KiB chunks, without a Content-Length, so only a cap on the stream stops it.
        let mut text = doc.to_string();
        text.pop();
        text.push_str(",\"pad\":\"");
        let chunks: Vec<Result<Vec<u8>, std::io::Error>> = std::iter::once(Ok(text.into_bytes())).chain((0..32).map(|_| Ok(vec![b'x'; 64 * 1024]))).chain(std::iter::once(Ok(b"\"}".to_vec()))).collect();
        let body = Body::from_stream(futures_util::stream::iter(chunks));
        return ([(header::CONTENT_TYPE, "application/json")], body).into_response();
    }
    json_response(&doc)
}

async fn elsewhere(State(p): State<MockProvider>) -> Response {
    p.st().elsewhere_hits += 1;
    json_response(&json!({"issuer": p.issuer(), "jwks_uri": p.jwks_url(), "keys": []}))
}
