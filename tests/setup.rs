//! Setup mode and the setup API (docs/SETUP_API.md): when a server needs setup, what it serves
//! until then, the setup code, the Test calls, and finishing, which turns the same process
//! into a working server.
//!
//! Every test has a data directory of its own with SQLite and a local repository in it, so the
//! file runs the same on a Postgres and on a SQLite run and needs no `TEST_DATABASE_URL` (the
//! one test that tries a PostgreSQL database skips without it).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::config::load::{self, Options};
use simmer::ldap::fake::FakeDirectory;
use simmer::server::Shell;
use simmer::setup::{self, SetupNeed, SetupState};
use tower::ServiceExt;

const BIN: &str = env!("CARGO_BIN_EXE_simmer");
const PASSWORD: &str = "correct horse battery";

/// One server is opened at a time: the tests share process-wide caches of the service.
static OPEN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

/// A process in setup mode, in a data directory of its own.
struct Install {
    dir: tempfile::TempDir,
    opts: Options,
    env: HashMap<String, String>,
    state: Arc<SetupState>,
    /// What the listener would serve: the setup API now, the app once setup is finished.
    app: Router,
    code: String,
    ldap: Arc<FakeDirectory>,
}

impl Install {
    fn new(pairs: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let opts = Options { data_dir: Some(dir.path().join("data")), config: None };
        let env = env(pairs);
        let loaded = simmer::config::load_from(&opts, &env).unwrap();
        assert_eq!(setup::needs_setup(&loaded.resolved, &loaded.config, &env), SetupNeed::Needed);
        let shell = Shell::new();
        let state = shell.enter_setup(opts.clone(), env.clone()).unwrap();
        let ldap = Arc::new(FakeDirectory::new());
        let dir_for = ldap.clone();
        state.set_directory_factory(Arc::new(move |_| dir_for.clone()));
        let code = state.code().expect("a code until setup is finished");
        Self { dir, opts, env, state, app: shell.router(), code, ldap }
    }

    fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn config_file(&self) -> PathBuf {
        self.data().join("config.toml")
    }

    /// A request with the setup code.
    async fn setup(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        let (s, _, v) = call(&self.app, method, uri, &[("x-setup-code", &self.code)], body).await;
        (s, v)
    }

    async fn finish(&self, body: Value) -> (StatusCode, Value) {
        self.setup("POST", "/api/setup/finish", body).await
    }

    /// Log in over the API; the headers of a logged-in request.
    async fn login(&self, uid: &str, password: &str) -> Vec<(String, String)> {
        let (s, h, v) = call(&self.app, "POST", "/api/login", &[], json!({ "uid": uid, "password": password })).await;
        assert_eq!(s, 200, "login of {uid}: {v}");
        let cookie = h.get("set-cookie").unwrap().to_str().unwrap().split(';').next().unwrap().to_string();
        vec![("cookie".into(), cookie), ("x-csrf-token".into(), v["csrf"].as_str().unwrap().to_string())]
    }
}

async fn send(app: &Router, req: Request<Body>) -> (StatusCode, HeaderMap, Value) {
    let resp = app.clone().oneshot(req).await.unwrap();
    let (status, headers) = (resp.status(), resp.headers().clone());
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let v = serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    (status, headers, v)
}

fn request(method: &str, uri: &str, headers: &[(&str, &str)], body: Value) -> Request<Body> {
    let mut b = Request::builder().method(method).uri(uri).header("content-type", "application/json");
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    b.body(if body.is_null() { Body::empty() } else { Body::from(body.to_string()) }).unwrap()
}

async fn call(app: &Router, method: &str, uri: &str, headers: &[(&str, &str)], body: Value) -> (StatusCode, HeaderMap, Value) {
    send(app, request(method, uri, headers, body)).await
}

async fn as_user(app: &Router, who: &[(String, String)], method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
    let headers: Vec<(&str, &str)> = who.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let (s, _, v) = call(app, method, uri, &headers, body).await;
    (s, v)
}

fn mode(p: &Path) -> u32 {
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

/// Everything in the data directory, as paths relative to it.
fn files(data: &Path) -> Vec<String> {
    fn walk(at: &Path, root: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(at).into_iter().flatten().flatten() {
            let p = e.path();
            out.push(p.strip_prefix(root).unwrap().display().to_string());
            if p.is_dir() && out.len() < 200 {
                walk(&p, root, out);
            }
        }
    }
    let mut out = vec![];
    walk(data, data, &mut out);
    out.sort();
    out
}

// ----- when a server needs setup ----------------------------------------------------------------

fn need(dir: &Path, pairs: &[(&str, &str)]) -> SetupNeed {
    let opts = Options { data_dir: Some(dir.to_path_buf()), config: None };
    let env = env(pairs);
    let loaded = simmer::config::load_from(&opts, &env).unwrap();
    setup::needs_setup(&loaded.resolved, &loaded.config, &env)
}

#[test]
fn a_server_needs_setup_until_it_has_a_config_file_or_its_variables_say_enough() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    // nothing configured
    assert_eq!(need(d, &[]), SetupNeed::Needed);
    // settings that can be changed later do not make a server "set up"
    assert_eq!(need(d, &[("SIMMER_BIND", "127.0.0.1:0"), ("SIMMER_ACCESS_PRESET", "private"), ("SIMMER_MCP_MODE", "off")]), SetupNeed::Needed);
    // one of the two choices of setup is still open
    assert_eq!(need(d, &[("SIMMER_DATABASE_URL", "postgres://u:p@db/simmer")]), SetupNeed::Needed);
    assert_eq!(need(d, &[("SIMMER_REPO_URL", "ssh://git@git.example.org/me/recipes.git")]), SetupNeed::Needed);

    // configured entirely by variables, no file: all that is left to ask is the administrator's
    // password, so it depends on whether the database holds an administrator (server::mode_of)
    let by_variables = [("SIMMER_DATABASE_URL", "postgres://u:p@db/simmer"), ("SIMMER_REPO_URL", "ssh://git@git.example.org/me/recipes.git")];
    assert_eq!(need(d, &by_variables), SetupNeed::IfNoAdministrator);
    // ... also with the variable names from before the prefix, and with the secret in a file
    assert_eq!(need(d, &[("DATABASE_URL", "postgres://u:p@db/simmer"), ("REPO_URL", "ssh://git@git.example.org/me/recipes.git")]), SetupNeed::IfNoAdministrator);
    let secret = d.join("db-url");
    std::fs::write(&secret, "postgres://u:p@db/simmer\n").unwrap();
    assert_eq!(need(d, &[("SIMMER_DATABASE_URL_FILE", secret.to_str().unwrap()), ("SIMMER_REPO_URL", "file:///srv/recipes.git")]), SetupNeed::IfNoAdministrator);
    let with = |more: &[(&'static str, &'static str)]| need(d, &[&by_variables[..], more].concat());
    // no local accounts: there is no administrator account to make
    assert!(matches!(with(&[("SIMMER_AUTH_LOCAL_ENABLED", "false"), ("SIMMER_ACCESS_PRESET", "kiosk")]), SetupNeed::NotNeeded(why) if why.contains("local accounts are off")));
    // the password comes in a file: the start makes the account
    let password = d.join("admin-password");
    std::fs::write(&password, format!("{PASSWORD}\n")).unwrap();
    let password: &'static str = Box::leak(password.display().to_string().into_boxed_str());
    assert!(matches!(with(&[("SIMMER_ADMIN_PASSWORD_FILE", password)]), SetupNeed::NotNeeded(why) if why.contains("password is in a file")));
    // the directory names the administrators (the advanced method only: the simple one makes none)
    let advanced = [("SIMMER_LDAP_URL", "ldap://ldap.example.org"), ("SIMMER_LDAP_BIND_DN", "uid=simmer,dc=example,dc=org"), ("SIMMER_LDAP_BIND_PASSWORD", "x"), ("SIMMER_LDAP_USER_BASE", "dc=example,dc=org")];
    assert!(matches!(with(&[&advanced[..], &[("SIMMER_ADMIN_USERS", "alice")]].concat()), SetupNeed::NotNeeded(why) if why.contains("directory names the administrators")));
    assert!(matches!(with(&[&advanced[..], &[("SIMMER_LDAP_ADMIN_GROUP", "cn=admins,dc=example,dc=org")]].concat()), SetupNeed::NotNeeded(_)));
    assert_eq!(with(&advanced), SetupNeed::IfNoAdministrator, "a directory without administrators");
    assert_eq!(with(&[("SIMMER_LDAP_URL", "ldap://ldap.example.org"), ("SIMMER_LDAP_NAME_PATTERN", "uid={name},dc=example,dc=org")]), SetupNeed::IfNoAdministrator, "the simple method");
    // the opt-out wins over all of it
    assert_eq!(with(&[("SIMMER_SETUP", "skip")]), SetupNeed::NotNeeded("SIMMER_SETUP=skip"));

    // the unattended install
    assert_eq!(need(d, &[("SIMMER_SETUP", "skip")]), SetupNeed::NotNeeded("SIMMER_SETUP=skip"));
    assert_eq!(need(d, &[("SIMMER_SETUP", "something else")]), SetupNeed::Needed);
    // SIMMER_SETUP is not reported as an unknown setting
    let e = env(&[("SIMMER_SETUP", "skip")]);
    let r = load::resolve(&Options { data_dir: Some(d.to_path_buf()), config: None }, &e).unwrap();
    assert!(r.warnings.is_empty(), "{:?}", r.warnings);

    // a config file, even one that sets nothing
    std::fs::write(d.join("config.toml"), "version = 1\n").unwrap();
    assert_eq!(need(d, &[]), SetupNeed::NotNeeded("the config file exists"));
}

// ----- setup mode -------------------------------------------------------------------------------

#[tokio::test]
async fn with_nothing_configured_only_the_setup_screen_is_served_and_nothing_is_opened() {
    let i = Install::new(&[]);
    // the page and its files
    let (s, _, page) = call(&i.app, "GET", "/", &[], Value::Null).await;
    assert_eq!(s, 200);
    assert!(page.as_str().unwrap().contains("<html"), "the web UI is served");
    // in its pre-compressed copies too (src/assets.rs), at the versioned addresses the page links
    // (immutable for this build, 404 for another), and the page itself revalidated with a 304
    let versioned = format!("/assets/v/{}/js/main.js", simmer::assets::version());
    assert!(page.as_str().unwrap().contains(&versioned), "the setup page links the versioned scripts");
    for uri in ["/", "/assets/js/main.js", versioned.as_str(), "/assets/v/0000000000000000/js/main.js"] {
        let (s, h, _) = call(&i.app, "GET", uri, &[("accept-encoding", "gzip, deflate, br, zstd")], Value::Null).await;
        let enc = h.get("content-encoding").map(|v| v.to_str().unwrap());
        let cache = h.get("cache-control").map(|v| v.to_str().unwrap());
        let want = match uri {
            "/" | "/assets/js/main.js" => (StatusCode::OK, Some("br"), Some("no-cache")),
            u if u == versioned => (StatusCode::OK, Some("br"), Some(simmer::assets::IMMUTABLE)),
            _ => (StatusCode::NOT_FOUND, None, Some("no-cache")),
        };
        assert_eq!((s, enc, cache), want, "{uri}");
        if uri == "/" {
            let etag = h.get("etag").expect("the page has an ETag").to_str().unwrap().to_string();
            let (s, _, _) = call(&i.app, "GET", "/", &[("accept-encoding", "gzip, deflate, br, zstd"), ("if-none-match", &etag)], Value::Null).await;
            assert_eq!(s, StatusCode::NOT_MODIFIED);
        }
    }
    // liveness yes, readiness no
    let (s, _, v) = call(&i.app, "GET", "/health", &[], Value::Null).await;
    assert_eq!((s, &v["status"], &v["setup_required"]), (StatusCode::OK, &json!("ok"), &json!(true)));
    let (s, _, v) = call(&i.app, "GET", "/ready", &[], Value::Null).await;
    assert_eq!((s, &v["ready"], &v["setup_required"], &v["reason"]), (StatusCode::SERVICE_UNAVAILABLE, &json!(false), &json!(true), &json!("setup_required")));
    // the UI learns it without a code
    let (s, _, v) = call(&i.app, "GET", "/api/setup/state", &[], Value::Null).await;
    assert_eq!(s, 200);
    assert_eq!(v, json!({ "setup_required": true, "code_required": true, "code_header": "X-Setup-Code" }), "nothing about the server without the code");

    // everything else: 503 setup_required, whatever the method and whoever asks
    for (method, uri) in [
        ("GET", "/api/me"),
        ("GET", "/api/recipes"),
        ("POST", "/api/recipes"),
        ("POST", "/api/login"),
        ("GET", "/api/version"),
        ("GET", "/api/settings"),
        ("PUT", "/api/settings"),
        ("POST", "/api/settings/test/ai"),
        ("GET", "/api/accounts"),
        ("POST", "/mcp"),
        ("GET", "/images/ab/x.jpg"),
        ("POST", "/api/webhook/forgejo"),
        ("GET", "/no/such/route"),
    ] {
        let (s, _, v) = call(&i.app, method, uri, &[("authorization", "Bearer anything"), ("x-setup-code", &i.code)], json!({})).await;
        assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE, "{method} {uri}: {v}");
        assert_eq!(v["error"]["code"], "setup_required", "{method} {uri}");
        assert_eq!(v["error"]["setup_required"], true);
    }

    // neither the database nor the repository was opened: the data directory holds nothing
    assert_eq!(files(&i.data()), Vec::<String>::new(), "setup mode writes nothing");
}

#[tokio::test]
async fn the_setup_state_shows_the_groups_the_request_and_what_variables_fix() {
    let i = Install::new(&[("SIMMER_ACCESS_PRESET", "private"), ("SIMMER_LLM_API_KEY", "sk-from-the-environment"), ("SIMMER_BIND", "127.0.0.1:0")]);
    let (s, _, v) = call(
        &i.app,
        "GET",
        "/api/setup/state",
        &[("x-setup-code", &i.code), ("host", "recipes.example.org"), ("x-forwarded-proto", "https"), ("x-forwarded-for", "203.0.113.7")],
        Value::Null,
    )
    .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["setup_required"], true);
    assert_eq!(v["data_dir"], i.data().display().to_string());
    assert_eq!(v["config_file"], i.config_file().display().to_string());
    assert_eq!(v["admin"], json!({ "name": "admin", "min_password_length": 8, "needed": true }));
    assert_eq!(v["defaults"]["set"], json!({ "mcp.mode": "off", "ai.enabled": false }));
    assert_eq!(v["existing"], json!({ "database": false, "repository": false }));

    // how the request came in, and the settings that fit
    let r = &v["request"];
    assert_eq!((&r["host"], &r["via_proxy"], &r["https"], &r["plain_http"]), (&json!("recipes.example.org"), &json!(true), &json!(true), &json!(false)));
    assert_eq!(r["forwarded"], json!({ "proto": "https", "host": null, "for": "203.0.113.7" }));
    assert_eq!(r["suggestion"]["mode"], "https_proxy");
    assert_eq!(r["suggestion"]["set"]["server.public_origin"], "https://recipes.example.org");
    assert_eq!(r["suggestion"]["set"]["server.cookie_secure"], true);

    // a setting a variable gives: fixed, with its source, and not editable
    let preset = &v["groups"]["access"]["fields"]["access.preset"];
    assert_eq!(preset["value"], "private");
    assert_eq!((&preset["source"], &preset["fixed"], &preset["variable"], &preset["editable"]), (&json!("variable"), &json!(true), &json!("SIMMER_ACCESS_PRESET"), &json!(false)));
    // a free one
    let add = &v["groups"]["access"]["fields"]["access.add"];
    assert_eq!((&add["source"], &add["fixed"], &add["editable"], &add["applies"]), (&json!("default"), &json!(false), &json!(true), &json!("live")));
    // the database and the store can be chosen now
    assert_eq!(v["groups"]["database"]["applies"], "setup");
    assert_eq!(v["groups"]["database"]["fields"]["database.url"]["editable"], true);
    assert_eq!(v["groups"]["store"]["fields"]["storage.repo_url"]["editable"], true);
    // a secret is "set" and nothing more
    let key = &v["groups"]["ai"]["fields"]["ai.api_key"];
    assert_eq!((&key["secret"], &key["set"], &key["value"], &key["fixed"]), (&json!(true), &json!(true), &Value::Null, &json!(true)));
    assert!(!v.to_string().contains("sk-from-the-environment"), "a secret is never in an answer");

    // one story about what a finish with nothing chosen writes: a setting among the defaults
    // is shown with that value, not with the default of a server that was never set up
    let field = |v: &Value, group: &str, key: &str| v["groups"][group]["fields"][key].clone();
    assert_eq!((field(&v, "ai", "ai.enabled")["value"].clone(), field(&v, "mcp", "mcp.mode")["value"].clone()), (json!(false), json!("off")), "{}", v["defaults"]);
    for (key, value) in v["defaults"]["set"].as_object().unwrap() {
        let group = key.split('.').next().unwrap();
        assert_eq!(&field(&v, group, key)["value"], value, "{key}");
        assert_eq!(field(&v, group, key)["source"], "default", "{key}");
    }
    // where an endpoint is given, AI is not switched off by a finish, and the state says so
    let with_ai = Install::new(&[("SIMMER_LLM_BASE_URL", "http://127.0.0.1:9/v1"), ("SIMMER_MCP_MODE", "read-only")]);
    let (_, w) = with_ai.setup("GET", "/api/setup/state", Value::Null).await;
    assert_eq!(w["defaults"]["set"], json!({}), "{w}");
    assert_eq!((field(&w, "ai", "ai.enabled")["value"].clone(), field(&w, "mcp", "mcp.mode")["value"].clone()), (json!(true), json!("read-only")));

    // plain HTTP: no suggestion, and the hint that passwords travel in the clear
    let (_, _, v) = call(&i.app, "GET", "/api/setup/state", &[("x-setup-code", &i.code), ("host", "192.168.1.20:8080")], Value::Null).await;
    assert_eq!(v["request"]["plain_http"], true);
    assert_eq!(v["request"]["suggestion"], json!({ "mode": "http", "public_origin": null, "set": {} }));
}

#[tokio::test]
async fn the_setup_state_carries_the_ai_provider_presets() {
    let i = Install::new(&[]);
    let (s, v) = i.setup("GET", "/api/setup/state", Value::Null).await;
    assert_eq!(s, 200, "{v}");
    let p = &v["ai_providers"];
    assert_eq!(p["file"], i.data().join("ai-providers.toml").display().to_string());
    assert_eq!((&p["file_found"], &p["file_error"]), (&json!(false), &Value::Null));
    let ids: Vec<&str> = p["list"].as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["anthropic", "google", "mistral", "openai", "openrouter", "xai"]);
    assert_eq!(p["list"][3]["pictures"], true);
    assert_eq!(p["list"][3]["quirks"], json!([]));
    assert_eq!(p["list"][3]["picture_quirks"], json!(["no_response_format"]));
    assert_eq!(p["list"][5]["picture_quirks"], json!(["no_size"]));

    std::fs::create_dir_all(i.data()).unwrap();
    std::fs::write(i.data().join("ai-providers.toml"), "[[provider]]\nid = \"openai\"\nname = \"OpenAI\"\nbase_url = \"https://api.openai.com/v1\"\nno_response_format = true\n").unwrap();
    let (_, v) = i.setup("GET", "/api/setup/state", Value::Null).await;
    let p = &v["ai_providers"];
    assert_eq!((&p["file_found"], &p["file_error"]), (&json!(true), &Value::Null));
    assert_eq!(p["list"][3]["id"], "openai");
    assert_eq!(p["list"][3]["quirks"], json!(["no_response_format"]));
    // the entry replaced the built-in whole: its picture quirk is gone too
    assert_eq!(p["list"][3]["picture_quirks"], json!([]));
    assert_eq!(p["list"][3]["key_url"], Value::Null);

    // without the code there is no list
    let (_, _, v) = call(&i.app, "GET", "/api/setup/state", &[], Value::Null).await;
    assert!(v.get("ai_providers").is_none(), "{v}");
}

// ----- the setup code ---------------------------------------------------------------------------

#[tokio::test]
async fn the_setup_code_is_required_by_every_setup_call() {
    let i = Install::new(&[]);
    assert_eq!(i.code.len(), 19, "four groups of four: {}", i.code.len());
    assert!(i.code.split('-').all(|g| g.len() == 4 && g.chars().all(|c| "ABCDEFGHJKMNPQRSTUVWXYZ23456789".contains(c))));
    assert_ne!(Install::new(&[]).code, i.code, "every start makes its own code");

    let calls = [
        ("POST", "/api/setup/finish"),
        ("POST", "/api/setup/test/database"),
        ("POST", "/api/setup/test/store"),
        ("POST", "/api/setup/test/ai"),
        ("POST", "/api/setup/test/ldap"),
    ];
    for (method, uri) in calls {
        let (s, _, v) = call(&i.app, method, uri, &[], json!({ "admin_password": PASSWORD })).await;
        assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("setup_code_required")), "{uri}");
        let (s, _, v) = call(&i.app, method, uri, &[("x-setup-code", "AAAA-BBBB-CCCC-DDDD")], json!({ "admin_password": PASSWORD })).await;
        assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("setup_code_invalid")), "{uri}");
    }
    // the state with a wrong code is an error too, not the open answer
    let (s, _, v) = call(&i.app, "GET", "/api/setup/state", &[("x-setup-code", "AAAA-BBBB-CCCC-DDDD")], Value::Null).await;
    assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("setup_code_invalid")));
    assert!(!i.config_file().exists(), "nothing was set up without the code");
    assert!(!i.state.finished());

    // as it is typed: case, dashes and spaces do not matter
    let typed = format!(" {} ", i.code.to_lowercase().replace('-', " "));
    let (s, _, v) = call(&i.app, "GET", "/api/setup/state", &[("x-setup-code", typed.trim())], Value::Null).await;
    assert_eq!(s, 200, "{v}");
    // a part of the code is not the code
    let (s, _, _) = call(&i.app, "GET", "/api/setup/state", &[("x-setup-code", &i.code[..14])], Value::Null).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}

fn from(addr: &str, mut req: Request<Body>) -> Request<Body> {
    req.extensions_mut().insert(ConnectInfo(addr.parse::<SocketAddr>().unwrap()));
    req
}

#[tokio::test]
async fn wrong_setup_codes_are_limited_per_address_and_never_block_the_right_code() {
    let i = Install::new(&[]);
    let state = |code: &str| request("GET", "/api/setup/state", &[("x-setup-code", code)], Value::Null);
    // one address: ten wrong codes, then the answer is "wait"
    for n in 0..setup::CODE_TRIES_PER_ADDRESS {
        let (s, _, v) = send(&i.app, from("192.0.2.1:4000", state("WRNG-WRNG-WRNG-WRNG"))).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "attempt {n}: {v}");
    }
    let (s, h, v) = send(&i.app, from("192.0.2.1:4001", state("WRNG-WRNG-WRNG-WRNG"))).await;
    assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::TOO_MANY_REQUESTS, Some("too_many_attempts")));
    let wait: u64 = h.get("retry-after").unwrap().to_str().unwrap().parse().unwrap();
    assert!((1..=setup::CODE_WINDOW_SECS).contains(&wait), "{wait}");
    // fresh addresses of the same IPv6 /64 share one count
    for n in 0..setup::CODE_TRIES_PER_ADDRESS {
        let (s, _, _) = send(&i.app, from(&format!("[2001:db8:1:2::{:x}]:4000", n + 1), state("WRNG-WRNG-WRNG-WRNG"))).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED);
    }
    let (s, _, _) = send(&i.app, from("[2001:db8:1:2::ffff]:4000", state("WRNG-WRNG-WRNG-WRNG"))).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
    // a missing or empty code is answered as before and not counted
    for code in [None, Some(" ")].into_iter().cycle().take(2 * setup::CODE_TRIES_PER_ADDRESS as usize) {
        let headers: Vec<(&str, &str)> = code.map(|c| ("x-setup-code", c)).into_iter().collect();
        let (s, _, v) = send(&i.app, from("192.0.2.3:4000", request("POST", "/api/setup/test/store", &headers, json!({})))).await;
        assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("setup_code_required")), "{v}");
    }
    let (s, _, v) = send(&i.app, from("192.0.2.3:4000", state("WRNG-WRNG-WRNG-WRNG"))).await;
    assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::UNAUTHORIZED, Some("setup_code_invalid")), "the first wrong code of this address");

    // many other addresses send wrong codes too (more than the old limit over all addresses)
    for n in 0..60u32 {
        let (s, _, _) = send(&i.app, from(&format!("198.51.100.{}:4000", n + 1), state("WRNG-WRNG-WRNG-WRNG"))).await;
        assert_eq!(s, StatusCode::UNAUTHORIZED, "each address has its own count");
    }
    // the right code still gets in, from the blocked address and from anywhere else
    for addr in ["192.0.2.1:4002", "[2001:db8:1:2::5]:4000", "192.0.2.2:4000", "198.51.100.1:4001"] {
        let (s, _, v) = send(&i.app, from(addr, state(&i.code))).await;
        assert_eq!(s, StatusCode::OK, "{addr}: {v}");
    }
    // and a right code is not counted
    for _ in 0..setup::CODE_TRIES_PER_ADDRESS + 2 {
        let (s, _, _) = send(&i.app, from("192.0.2.2:4000", state(&i.code))).await;
        assert_eq!(s, StatusCode::OK);
    }
    assert!(!i.config_file().exists());
}

// ----- finishing --------------------------------------------------------------------------------

#[tokio::test]
async fn a_full_setup_over_the_api_ends_in_a_working_server_without_a_restart() {
    let _one = OPEN.lock().await;
    let i = Install::new(&[]);
    let (s, v) = i
        .finish(json!({
            "admin_password": PASSWORD,
            "set": { "access.preset": "shared", "access.remove": "admin", "mcp.mode": "read-only", "ai.enabled": true, "ai.base_url": "http://127.0.0.1:9/v1", "ai.model": "test-model" },
            "secrets": { "ai.api_key": "sk-setup-SECRET-123" },
        }))
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!((&v["ok"], &v["setup_required"], &v["admin"]), (&json!(true), &json!(false), &json!("admin")));
    assert_eq!(v["login"], json!({ "local": true, "ldap": false }));
    assert_eq!(v["access"]["preset"], "shared");
    assert_eq!(v["access"]["levels"]["remove"], "admin");
    assert_eq!(v["mcp"], json!({ "mode": "read-only", "token_generated": true }));
    assert_eq!(v["restart_pending"], json!([]));
    assert!(!v.to_string().contains("sk-setup-SECRET-123") && !v.to_string().contains(PASSWORD), "no secret in the answer: {v}");

    // the same process, the same router: it serves the whole API now
    assert!(i.state.finished());
    let (s, _, v) = call(&i.app, "GET", "/api/setup/state", &[], Value::Null).await;
    assert_eq!((s, &v), (StatusCode::OK, &json!({ "setup_required": false })));
    let (s, _, v) = call(&i.app, "GET", "/ready", &[], Value::Null).await;
    assert_eq!((s, &v["ready"]), (StatusCode::OK, &json!(true)), "{v}");
    let (s, _, v) = call(&i.app, "GET", "/api/recipes", &[], Value::Null).await;
    assert_eq!(s, 200, "shared: anyone reads: {v}");
    // the setup API is finished, and the code with it: 410 in the usual error shape
    let (s, v) = i.finish(json!({ "admin_password": "another password" })).await;
    assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::GONE, Some("setup_finished")), "{v}");
    assert_eq!(i.state.code(), None);
    for name in ["database", "store", "ai", "ldap"] {
        let (s, v) = i.setup("POST", &format!("/api/setup/test/{name}"), json!({})).await;
        assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::GONE, Some("setup_finished")), "{name}: {v}");
    }
    let (s, _, v) = call(&i.app, "POST", "/api/setup/finish", &[], json!({ "admin_password": "another password" })).await;
    assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::GONE, Some("setup_finished")), "without a code as well: {v}");

    // the administrator logs in with the password of the screen, and may change things
    let (s, _, v) = call(&i.app, "POST", "/api/login", &[], json!({ "uid": "admin", "password": "not the password" })).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "{v}");
    let admin = i.login("admin", PASSWORD).await;
    let (s, me) = as_user(&i.app, &admin, "GET", "/api/me", Value::Null).await;
    assert_eq!((s, &me["uid"], &me["admin"], &me["local"]), (StatusCode::OK, &json!("admin"), &json!(true), &json!(true)));
    assert_eq!(me["mcp"]["mode"], "read-only");
    assert_eq!(me["mcp"]["token"], true);
    let (s, made) = as_user(&i.app, &admin, "POST", "/api/recipes", json!({ "cook": ">> title: Setup Soup\n\nBoil @water{1%l}.\n" })).await;
    assert_eq!(s, 201, "{made}");
    let (s, _, list) = call(&i.app, "GET", "/api/recipes", &[], Value::Null).await;
    assert_eq!((s, list["recipes"].as_array().map(Vec::len)), (StatusCode::OK, Some(1)), "{list}");

    // what was written: the config file, minimal and valid ...
    let data = i.data();
    let text = std::fs::read_to_string(i.config_file()).unwrap();
    let body: Vec<&str> = text.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()).collect();
    assert_eq!(
        body,
        [
            "version = 1",
            "[access]",
            "remove = \"admin\"",
            "[mcp]",
            "mode = \"read-only\"",
            "[ai]",
            "base_url = \"http://127.0.0.1:9/v1\"",
            "model = \"test-model\"",
            &format!("api_key_file = \"{}\"", data.join("secrets/ai-api-key").display()),
        ],
        "only what differs from the defaults (shared is the default preset, AI is on by default):\n{text}"
    );
    assert!(text.starts_with('#'), "a header comment says what the file is");
    assert_eq!(mode(&i.config_file()), 0o600);
    // ... that loads to the settings the server runs with
    let loaded = simmer::config::load_from(&i.opts, &i.env).unwrap();
    let c = &loaded.config;
    assert_eq!(c.access.levels(), v_levels(&me), "the file loads to what the running server does");
    assert_eq!((c.mcp.mode.as_str(), c.ai.enabled, c.llm_base_url.as_str(), c.llm_model.as_str()), ("read-only", true, "http://127.0.0.1:9/v1", "test-model"));
    assert_eq!(c.llm_api_key.as_deref(), Some("sk-setup-SECRET-123"));
    // ... and that the server writes the same way again
    let again = simmer::config::write::render(&load::read_file(&i.config_file()).unwrap().unwrap(), &data);
    assert_eq!(again, text, "reading the file and writing it gives the same file");

    // the secrets: files only the server reads, never in the config file
    assert_eq!(mode(&data.join("secrets")), 0o700);
    for f in ["ai-api-key", "mcp-token", "session-secret"] {
        assert_eq!(mode(&data.join("secrets").join(f)), 0o600, "{f}");
    }
    assert_eq!(std::fs::read_to_string(data.join("secrets/ai-api-key")).unwrap().trim(), "sk-setup-SECRET-123");
    assert!(!text.contains("sk-setup-SECRET-123") && !text.contains(PASSWORD));
    // the password is in no file at all (it is a hash in the database)
    for f in files(&data) {
        let p = data.join(&f);
        if p.is_file() && !f.ends_with(".db") {
            assert!(!String::from_utf8_lossy(&std::fs::read(&p).unwrap()).contains(PASSWORD), "{f}");
        }
    }
    assert!(data.join("simmer.db").is_file() && data.join("recipes.git/HEAD").is_file(), "SQLite and the local repository are in the data directory");
}

fn v_levels(me: &Value) -> Value {
    me["access"]["levels"].clone()
}

#[tokio::test]
async fn the_shortest_setup_is_a_password_and_gives_the_documented_defaults() {
    let _one = OPEN.lock().await;
    let i = Install::new(&[]);
    let (s, v) = i.finish(json!({ "admin_password": PASSWORD })).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["mcp"], json!({ "mode": "off", "token_generated": false }));
    // the notes of a default installation, in plain words
    let notes = v["warnings"].to_string();
    assert!(notes.contains("server.require_https_login is off") && notes.contains("server.public_origin is not set"), "{notes}");
    assert!(!notes.contains("REQUIRE_HTTPS_LOGIN") && !notes.contains("PUBLIC_ORIGIN") && !notes.contains("cookie-authenticated"), "{notes}");
    assert!(!notes.contains("AI is switched on") && !notes.contains("LDAP"), "nothing was asked for that cannot work: {notes}");
    let text = std::fs::read_to_string(i.config_file()).unwrap();
    let body: Vec<&str> = text.lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()).collect();
    assert_eq!(body, ["version = 1", "[mcp]", "mode = \"off\"", "[ai]", "enabled = false"], "{text}");
    let (_, _, me) = call(&i.app, "GET", "/api/me", &[], Value::Null).await;
    assert_eq!((&me["access"]["preset"], &me["mcp"]["mode"], &me["ai"]["ask"]), (&json!("shared"), &json!("off"), &json!(false)), "{me}");
    assert!(!i.data().join("secrets/mcp-token").exists(), "no token while MCP is off");
    // /mcp answers that it is off
    let (s, _, v) = call(&i.app, "POST", "/mcp", &[("authorization", "Bearer x")], json!({})).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "{v}");
}

#[tokio::test]
async fn finishing_with_samples_adds_the_sample_recipes_to_the_new_repository() {
    let _one = OPEN.lock().await;
    let i = Install::new(&[]);
    let (s, state) = i.setup("GET", "/api/setup/state", Value::Null).await;
    assert_eq!((s, &state["existing"]["repository"]), (StatusCode::OK, &json!(false)), "{state}");
    let (s, v) = i.finish(json!({ "admin_password": PASSWORD, "samples": true })).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["samples"], json!({ "added": 12, "skipped": 0 }), "{v}");
    let (s, _, list) = call(&i.app, "GET", "/api/recipes?tags=sample&limit=100", &[], Value::Null).await;
    assert_eq!(s, 200, "{list}");
    assert_eq!(list["total"], json!(12), "{list}");
    // the Import page's button afterwards adds nothing
    let admin = i.login("admin", PASSWORD).await;
    let (s, again) = as_user(&i.app, &admin, "POST", "/api/import/samples", Value::Null).await;
    assert_eq!((s, &again["summary"]["added"]), (StatusCode::OK, &json!(0)), "{again}");
    assert_eq!(again["commit"], Value::Null, "nothing to write: {again}");
}

#[tokio::test]
async fn finishing_without_samples_adds_no_recipes() {
    let _one = OPEN.lock().await;
    let i = Install::new(&[]);
    let (s, v) = i.finish(json!({ "admin_password": PASSWORD })).await;
    assert_eq!(s, 200, "{v}");
    assert!(v.get("samples").is_none(), "{v}");
    let (_, _, list) = call(&i.app, "GET", "/api/recipes?limit=100", &[], Value::Null).await;
    assert_eq!(list["total"], json!(0), "{list}");
}

#[tokio::test]
async fn a_finish_that_fails_leaves_no_config_and_setup_can_be_tried_again() {
    let _one = OPEN.lock().await;
    let i = Install::new(&[]);
    let untouched = |why: &str| {
        assert!(!i.config_file().exists(), "{why}: no config file");
        assert!(!i.data().join("secrets/ai-api-key").exists(), "{why}: no secret of the attempt");
        assert!(!i.data().join("simmer.db").exists() && !i.data().join("repo").exists() && !i.data().join("recipes.git").exists(), "{why}: nothing the attempt created: {:?}", files(&i.data()));
        assert!(!files(&i.data()).iter().any(|f| f.contains(".tmp")), "{why}: no half-written file: {:?}", files(&i.data()));
        assert_eq!(i.state.code().as_deref(), Some(i.code.as_str()), "{why}: the same code still works");
    };

    // no password
    let (s, v) = i.finish(json!({})).await;
    assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::BAD_REQUEST, Some("admin_password_required")), "{v}");
    let (s, v) = i.finish(json!({ "admin_password": "short" })).await;
    assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::BAD_REQUEST, Some("invalid_password")), "{v}");
    untouched("a bad password");

    // a request that is not well formed
    for (body, code) in [
        (json!({ "admin_password": PASSWORD, "set": { "no.such.key": 1 } }), "unknown_setting"),
        (json!({ "admin_password": PASSWORD, "set": { "ai.enabled": "yes" } }), "invalid_value"),
        (json!({ "admin_password": PASSWORD, "set": { "ai.api_key": "sk-in-the-wrong-place" } }), "invalid_value"),
        (json!({ "admin_password": PASSWORD, "set": { "storage.repo_url": "https://me:hunter2@git.example.org/me/recipes.git" } }), "invalid_value"),
    ] {
        let (s, v) = i.finish(body.clone()).await;
        assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::BAD_REQUEST, Some(code)), "{body}: {v}");
        assert!(!v.to_string().contains("hunter2") && !v.to_string().contains("sk-in-the-wrong-place"), "{v}");
    }
    untouched("a malformed request");

    // settings the loader refuses, exactly as `check-config` would
    let (s, v) = i.finish(json!({ "admin_password": PASSWORD, "set": { "access.preset": "wide-open" }, "secrets": { "ai.api_key": "sk-attempt-SECRET" } })).await;
    assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::UNPROCESSABLE_ENTITY, Some("invalid_settings")), "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("wide-open"), "the loader's own message: {v}");
    // the setting by its key, in a field and in the message
    assert_eq!(v["error"]["setting"], "access.preset", "{v}");
    assert_eq!(v["error"]["message"], "these settings are not valid: access.preset = \"wide-open\" is not a preset (use kiosk, shared or private)");
    let (s, v) = i.finish(json!({ "admin_password": PASSWORD, "set": { "server.cookie_secure": true } })).await;
    assert_eq!((s, &v["error"]["settings"]), (StatusCode::UNPROCESSABLE_ENTITY, &json!(["server.cookie_secure", "server.public_origin"])), "{v}");
    assert!(!v["error"]["message"].as_str().unwrap().contains("COOKIE_SECURE") && !v["error"]["message"].as_str().unwrap().contains("PUBLIC_ORIGIN"), "{v}");
    // an SSH file name that ssh would read as something else (security review S1)
    for (key, path, why) in [("storage.ssh_key", "~/.ssh/id_ed25519", "~"), ("storage.known_hosts", "/data/.ssh/known hosts", "white space"), ("storage.ssh_key", "/data/%h.key", "%")] {
        let (s, v) = i.finish(json!({ "admin_password": PASSWORD, "set": { key: path } })).await;
        assert_eq!((s, v["error"]["code"].as_str(), &v["error"]["setting"]), (StatusCode::UNPROCESSABLE_ENTITY, Some("invalid_settings"), &json!(key)), "{path}: {v}");
        assert!(v["error"]["message"].as_str().unwrap().contains(why), "{path}: {v}");
    }
    untouched("invalid settings");

    // a body of another shape: the usual error shape, and which field
    let (s, v) = i.finish(json!({ "password": PASSWORD })).await;
    assert_eq!((s, v["error"]["code"].as_str(), &v["error"]["field"]), (StatusCode::BAD_REQUEST, Some("bad_request"), &json!("password")), "{v}");
    assert_eq!(v["error"]["message"], "the request body has a field that is not known: \"password\" (the fields are \"admin_password\", \"set\", \"unset\", \"secrets\", \"samples\")");
    let (s, v) = i.finish(json!({ "admin_password": PASSWORD, "set": ["access.preset"] })).await;
    assert_eq!((s, v["error"]["code"].as_str(), &v["error"]["field"]), (StatusCode::BAD_REQUEST, Some("bad_request"), &json!("set")), "{v}");
    let (s, v) = i.setup("POST", "/api/setup/test/store", json!({ "kind": "git", "address": "ssh://git@git.example.org/r.git" })).await;
    assert_eq!((s, v["error"]["code"].as_str(), &v["error"]["field"]), (StatusCode::BAD_REQUEST, Some("bad_request"), &json!("address")), "{v}");
    untouched("a body of another shape");

    // settings that are valid, on a store that cannot be opened: the server starts for real,
    // fails, and everything is taken back
    let (s, v) = i
        .finish(json!({
            "admin_password": PASSWORD,
            "set": { "storage.repo_url": "file:///proc/simmer-no-such-place/recipes.git", "ai.base_url": "http://127.0.0.1:9/v1" },
            "secrets": { "ai.api_key": "sk-attempt-SECRET" },
        }))
        .await;
    assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::UNPROCESSABLE_ENTITY, Some("setup_failed")), "{v}");
    let why = v["error"]["message"].as_str().unwrap();
    assert!(why.contains("/proc/simmer-no-such-place") && why.contains("Nothing was saved"), "it says why: {why}");
    assert!(!v.to_string().contains("sk-attempt-SECRET"));
    untouched("a store that cannot be opened");

    // a git server that does not answer: a plain sentence, git's own words as a short
    // detail, and the setting to look at
    let (s, v) = i.finish(json!({ "admin_password": PASSWORD, "set": { "storage.repo_url": "ssh://git@127.0.0.1:1/me/recipes.git" } })).await;
    assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::UNPROCESSABLE_ENTITY, Some("setup_failed")), "{v}");
    let (why, detail) = (v["error"]["message"].as_str().unwrap(), v["error"]["detail"].as_str().unwrap_or(""));
    assert!(why.starts_with("setup could not be finished: the recipe store cannot be used") && why.ends_with("Nothing was saved; correct the settings and try again"), "{why}");
    assert!(!why.contains('\n') && !why.contains("Cloning into") && !why.contains("repository exists"), "no raw git output: {why}");
    assert!(!detail.contains('\n') && !detail.contains("repository exists") && detail.len() <= 210, "{detail}");
    assert_eq!(v["error"]["setting"], "storage.repo_url", "{v}");
    untouched("a git server that does not answer");

    // still in setup mode
    let (s, _, v) = call(&i.app, "GET", "/api/me", &[], Value::Null).await;
    assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::SERVICE_UNAVAILABLE, Some("setup_required")));
    assert!(!i.state.finished());

    // and the next attempt, corrected, works
    let (s, v) = i.finish(json!({ "admin_password": PASSWORD })).await;
    assert_eq!(s, 200, "{v}");
    i.login("admin", PASSWORD).await;
}

#[tokio::test]
async fn a_setting_given_by_a_variable_is_fixed_at_setup_and_afterwards() {
    let _one = OPEN.lock().await;
    let i = Install::new(&[("SIMMER_ACCESS_PRESET", "private"), ("SIMMER_MCP_MODE", "read-write")]);
    let (s, v) = i.finish(json!({ "admin_password": PASSWORD, "set": { "access.preset": "kiosk" } })).await;
    assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::CONFLICT, Some("setting_fixed")), "{v}");
    assert_eq!((&v["error"]["setting"], &v["error"]["variable"]), (&json!("access.preset"), &json!("SIMMER_ACCESS_PRESET")));
    // unsetting it is a change of it too
    let (s, v) = i.finish(json!({ "admin_password": PASSWORD, "unset": ["mcp.mode"] })).await;
    assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::CONFLICT, Some("setting_fixed")), "{v}");
    assert!(!i.config_file().exists());

    // without it, setup goes through, and the variable's value is what the server does
    let (s, v) = i.finish(json!({ "admin_password": PASSWORD, "set": { "access.add": "admin" } })).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!((&v["access"]["preset"], &v["mcp"]["mode"]), (&json!("private"), &json!("read-write")));
    let text = std::fs::read_to_string(i.config_file()).unwrap();
    assert!(!text.contains("preset") && !text.contains("[mcp]"), "a fixed setting is not written into the file: {text}");
    let (s, _, _) = call(&i.app, "GET", "/api/recipes", &[], Value::Null).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED, "private: a login for everything");

    // the settings API reports it fixed, and refuses to change it
    let admin = i.login("admin", PASSWORD).await;
    let (s, v) = as_user(&i.app, &admin, "GET", "/api/settings", Value::Null).await;
    assert_eq!(s, 200, "{v}");
    let preset = &v["groups"]["access"]["fields"]["access.preset"];
    assert_eq!((&preset["value"], &preset["source"], &preset["fixed"], &preset["variable"], &preset["editable"]), (&json!("private"), &json!("variable"), &json!(true), &json!("SIMMER_ACCESS_PRESET"), &json!(false)));
    let add = &v["groups"]["access"]["fields"]["access.add"];
    assert_eq!((&add["value"], &add["source"], &add["fixed"], &add["editable"]), (&json!("admin"), &json!("file"), &json!(false), &json!(true)));
    for body in [json!({ "set": { "access.preset": "shared" } }), json!({ "unset": ["access.preset"] }), json!({ "set": { "mcp.mode": "off", "access.add": "user" } })] {
        let (s, v) = as_user(&i.app, &admin, "PUT", "/api/settings", body.clone()).await;
        assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::CONFLICT, Some("setting_fixed")), "{body}: {v}");
    }
    assert_eq!(std::fs::read_to_string(i.config_file()).unwrap(), text, "a refused change writes nothing, also not its other settings");
    let (s, _, _) = call(&i.app, "GET", "/api/recipes", &[], Value::Null).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
}

// ----- the Test calls ---------------------------------------------------------------------------

fn check<'a>(v: &'a Value, id: &str) -> &'a Value {
    v["checks"].as_array().unwrap().iter().find(|c| c["id"] == id).unwrap_or_else(|| panic!("no check {id} in {v}"))
}

#[tokio::test]
async fn the_database_test_says_what_is_there_and_never_echoes_the_address() {
    let i = Install::new(&[]);
    // SQLite in the data directory, before anything exists: fine, and nothing is created
    let (s, v) = i.setup("POST", "/api/setup/test/database", json!({ "kind": "sqlite" })).await;
    assert_eq!((s, &v["ok"], &v["backend"], &v["exists"], &v["simmer_index"]), (StatusCode::OK, &json!(true), &json!("sqlite"), &json!(false), &json!(false)), "{v}");
    assert!(!i.data().join("simmer.db").exists(), "the test creates nothing");
    // the same with no body fields: the database the server is set to use
    let (_, same) = i.setup("POST", "/api/setup/test/database", json!({})).await;
    assert_eq!(same["file"], v["file"]);

    // a PostgreSQL server that is not there
    let (s, v) = i.setup("POST", "/api/setup/test/database", json!({ "kind": "postgres", "url": "postgres://simmer:hunter2-db-pass@127.0.0.1:1/recipes" })).await;
    assert_eq!((s, &v["ok"]), (StatusCode::OK, &json!(false)), "{v}");
    assert_eq!(check(&v, "connect")["ok"], false);
    assert_eq!(v["summary"], check(&v, "connect")["message"]);
    assert!(!v.to_string().contains("hunter2-db-pass") && !v.to_string().contains("simmer:"), "no part of the address with the password: {v}");

    // a request that is wrong is a 400, not a failed test
    for body in [json!({ "kind": "postgres" }), json!({ "kind": "mysql", "url": "mysql://x" }), json!({ "kind": "postgres", "url": "mysql://x" }), json!({ "sort": "sqlite" })] {
        let (s, v) = i.setup("POST", "/api/setup/test/database", body.clone()).await;
        assert!(s == StatusCode::BAD_REQUEST || s == StatusCode::UNPROCESSABLE_ENTITY, "{body}: {s} {v}");
    }
}

#[tokio::test]
async fn the_database_test_reads_a_real_database() {
    let i = Install::new(&[]);
    // a SQLite file that holds an index
    let file = i.dir.path().join("other.db");
    let url = format!("sqlite:{}", file.display());
    let pool = simmer::db::connect(&url).await.unwrap();
    simmer::db::migrate(&pool).await.unwrap();
    pool.close().await;
    let (s, v) = i.setup("POST", "/api/setup/test/database", json!({ "kind": "sqlite", "url": url })).await;
    assert_eq!((s, &v["ok"], &v["exists"], &v["simmer_index"], &v["recipes"]), (StatusCode::OK, &json!(true), &json!(true), &json!(true), &json!(0)), "{v}");
    assert!(v["version"].as_str().unwrap().starts_with("SQLite"), "{v}");

    // PostgreSQL, where this run has one
    let Some(pg) = std::env::var("TEST_DATABASE_URL").ok().filter(|u| u.starts_with("postgres")) else {
        eprintln!("no PostgreSQL TEST_DATABASE_URL; skipping the PostgreSQL half");
        return;
    };
    let (s, v) = i.setup("POST", "/api/setup/test/database", json!({ "kind": "postgres", "url": pg })).await;
    assert_eq!((s, &v["ok"], &v["backend"], &v["exists"]), (StatusCode::OK, &json!(true), &json!("postgres"), &json!(true)), "{v}");
    assert!(v["version"].as_str().unwrap().starts_with("PostgreSQL"), "{v}");
    assert!(!v.to_string().contains(&pg), "{v}");
    // the right server with the wrong password
    let parsed = url::Url::parse(&pg).unwrap();
    let mut wrong = parsed.clone();
    wrong.set_password(Some("certainly-not-the-password")).unwrap();
    // A server that trusts its clients (`trust` in pg_hba.conf) takes any password, so there is
    // no refusal to see. Whether it does is asked of the server directly, not of the code under
    // test; where passwords are checked (the dev database, CI) the refusal is always expected.
    let trusting = <sqlx::postgres::PgConnection as sqlx::Connection>::connect(wrong.as_str()).await.is_ok();
    let (_, v) = i.setup("POST", "/api/setup/test/database", json!({ "kind": "postgres", "url": wrong.as_str() })).await;
    if trusting {
        eprintln!("skipped the refusal of a wrong password: this PostgreSQL server accepts any password (trust in pg_hba.conf)");
    } else {
        assert_eq!(v["ok"], false, "{v}");
    }
    // the password is not echoed, whatever the server made of it
    assert!(!v.to_string().contains("certainly-not-the-password"), "{v}");
}

fn git(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "commit.gpgsign=false", "-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

#[tokio::test]
async fn the_store_test_reaches_the_repository_checks_the_branch_and_the_right_to_push() {
    let i = Install::new(&[]);
    let root = i.dir.path();
    // a repository that exists already, with one commit on main
    let bare = root.join("remote.git");
    let seed = root.join("seed");
    git(root, &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()]);
    git(root, &["init", "-q", "-b", "main", seed.to_str().unwrap()]);
    std::fs::write(seed.join("README.md"), "recipes\n").unwrap();
    git(&seed, &["add", "-A"]);
    git(&seed, &["commit", "-q", "-m", "first"]);
    git(&seed, &["push", "-q", bare.to_str().unwrap(), "main"]);
    let url = format!("file://{}", bare.display());
    let head = || std::fs::read_dir(bare.join("refs/heads")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect::<Vec<_>>();

    let (s, v) = i.setup("POST", "/api/setup/test/store", json!({ "kind": "git", "url": url, "branch": "main" })).await;
    assert_eq!((s, &v["ok"]), (StatusCode::OK, &json!(true)), "{v}");
    for id in ["reach", "branch", "push"] {
        assert_eq!(check(&v, id)["ok"], true, "{id}: {v}");
    }
    assert_eq!(v["branches"], json!(["main"]));
    assert_eq!(head(), ["main"], "the push check sent nothing");

    // a branch that is not there
    let (_, v) = i.setup("POST", "/api/setup/test/store", json!({ "kind": "git", "url": url, "branch": "recipes" })).await;
    assert_eq!((&v["ok"], &check(&v, "reach")["ok"], &check(&v, "branch")["ok"]), (&json!(false), &json!(true), &json!(false)), "{v}");
    assert!(v["summary"].as_str().unwrap().contains("main"), "it names the branches there are: {v}");
    // a place the server could not create a repository at
    let (_, v) = i.setup("POST", "/api/setup/test/store", json!({ "kind": "local", "url": "file:///proc/simmer-no-such-place/recipes.git" })).await;
    assert_eq!((&v["ok"], &check(&v, "reach")["ok"]), (&json!(false), &json!(false)), "{v}");
    // a key file that is not there is said before anything is contacted
    let (_, v) = i.setup("POST", "/api/setup/test/store", json!({ "kind": "git", "url": "ssh://git@127.0.0.1:1/me/recipes.git", "ssh_key": root.join("no-key").to_str().unwrap() })).await;
    assert_eq!((&v["ok"], &check(&v, "ssh_key")["ok"]), (&json!(false), &json!(false)), "{v}");
    // security review S1: a key file whose name holds a shell command. The name is accepted
    // with unbraced $IFS before the absolute path. The file is there, git runs ssh, and the command is not run.
    let marker = root.join("pwned");
    let key = PathBuf::from(format!("{}/k$(touch$IFS{})/key", root.display(), marker.display()));
    std::fs::create_dir_all(key.parent().unwrap()).unwrap();
    std::fs::write(&key, "not a key\n").unwrap();
    let (s, v) = i.setup("POST", "/api/setup/test/store", json!({ "kind": "git", "url": "ssh://git@127.0.0.1:1/me/recipes.git", "ssh_key": key.to_str().unwrap(), "known_hosts": key.to_str().unwrap() })).await;
    assert_eq!((s, &check(&v, "ssh_key")["ok"], &check(&v, "reach")["ok"]), (StatusCode::OK, &json!(true), &json!(false)), "{v}");
    assert!(!marker.exists(), "the shell ran a command from the key's file name: {v}");
    // names ssh would read as something else are refused before anything runs
    for (field, bad, why) in [
        ("ssh_key", "~/.ssh/id_ed25519", "~"),
        ("known_hosts", "/tmp/known hosts", "white space"),
        ("known_hosts", "/tmp/${HOME}/hosts", "${"),
        ("ssh_key", "/tmp/${USER}.key", "${"),
        ("ssh_key", "/tmp/%d.key", "%"),
        ("ssh_key", "-oProxyCommand=x", "-"),
    ] {
        let (s, v) = i.setup("POST", "/api/setup/test/store", json!({ "kind": "git", "url": "ssh://git@127.0.0.1:1/me/recipes.git", field: bad })).await;
        assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::BAD_REQUEST, Some("bad_request")), "{bad}: {v}");
        let m = v["error"]["message"].as_str().unwrap();
        assert!(m.starts_with(&format!("{field}: ")) && m.contains(why), "{bad}: {v}");
    }

    // the local repository of a new installation: nothing there yet, which is fine
    let (s, v) = i.setup("POST", "/api/setup/test/store", json!({ "kind": "local" })).await;
    assert_eq!((s, &v["ok"], &v["kind"]), (StatusCode::OK, &json!(true), &json!("local")), "{v}");
    assert!(!i.data().join("recipes.git").exists(), "the test creates nothing");
    // something else at that place
    std::fs::create_dir_all(i.data().join("recipes.git")).unwrap();
    std::fs::write(i.data().join("recipes.git/notes.txt"), "mine").unwrap();
    let (_, v) = i.setup("POST", "/api/setup/test/store", json!({ "kind": "local" })).await;
    assert_eq!(v["ok"], false, "{v}");

    // an address with a password, or of a kind git could be made to run commands with: 400
    for bad in ["https://me:hunter2@git.example.org/me/recipes.git", "ext::sh -c id", "--upload-pack=id"] {
        let (s, v) = i.setup("POST", "/api/setup/test/store", json!({ "kind": "git", "url": bad })).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}: {v}");
        assert!(!v.to_string().contains("hunter2"), "{v}");
    }
}

/// The answer of a model `small` to the settings Test's text task (src/setup/probe.rs); other
/// names are not served.
fn small_answers(b: &Value) -> (StatusCode, axum::Json<Value>) {
    if b["model"] == "small" {
        (StatusCode::OK, axum::Json(json!({ "choices": [{ "message": { "role": "assistant", "content": "{\"eggs\": 1, \"flour_g\": 100}" } }] })))
    } else {
        (StatusCode::NOT_FOUND, axum::Json(json!({ "error": "no such model" })))
    }
}

/// An endpoint that speaks just enough of the OpenAI API: `/v1/models` wants the key
/// `good-key`, and its chat answers for `small`; `/bare/v1` has no model list and answers a
/// chat request for `small`.
async fn fake_ai() -> String {
    use axum::routing::{get, post};
    let app = Router::new()
        .route(
            "/v1/models",
            get(|h: HeaderMap| async move {
                if h.get("authorization").and_then(|v| v.to_str().ok()) == Some("Bearer good-key") {
                    (StatusCode::OK, axum::Json(json!({ "data": [{ "id": "small" }, { "id": "large" }] })))
                } else {
                    (StatusCode::UNAUTHORIZED, axum::Json(json!({ "error": "no key" })))
                }
            }),
        )
        // as Anthropic: the list only with a version header, and in pages
        .route(
            "/strict/v1/models",
            get(|h: HeaderMap, q: axum::extract::RawQuery| async move {
                if h.get("x-list-version").and_then(|v| v.to_str().ok()) != Some("7") {
                    return (StatusCode::BAD_REQUEST, axum::Json(json!({ "type": "error", "error": { "type": "invalid_request_error", "message": "x-list-version: header is required" } })));
                }
                match q.0.as_deref() {
                    None => (StatusCode::OK, axum::Json(json!({ "data": [{ "id": "one" }, { "id": "two" }], "has_more": true, "last_id": "two" }))),
                    Some("limit=1000&after_id=two") => (StatusCode::OK, axum::Json(json!({ "data": [{ "id": "three" }], "has_more": false, "last_id": "three" }))),
                    Some(other) => (StatusCode::BAD_REQUEST, axum::Json(json!({ "error": format!("unexpected query {other}") }))),
                }
            }),
        )
        .route("/v1/chat/completions", post(|axum::Json(b): axum::Json<Value>| async move { small_answers(&b) }))
        .route("/bare/v1/chat/completions", post(|axum::Json(b): axum::Json<Value>| async move { small_answers(&b) }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

#[tokio::test]
async fn the_ai_test_asks_the_endpoint_for_its_models_and_never_echoes_the_key() {
    let i = Install::new(&[]);
    let ai = fake_ai().await;
    let test = |body: Value| i.setup("POST", "/api/setup/test/ai", body);

    let (s, v) = test(json!({ "base_url": format!("{ai}/v1"), "model": "small", "api_key": "good-key" })).await;
    assert_eq!((s, &v["ok"]), (StatusCode::OK, &json!(true)), "{v}");
    assert_eq!((&check(&v, "endpoint")["ok"], &check(&v, "model")["ok"], &v["models"]), (&json!(true), &json!(true), &json!(["small", "large"])));
    assert!(!v.to_string().contains("good-key"));
    // no model named: the endpoint alone
    let (_, v) = test(json!({ "base_url": format!("{ai}/v1/"), "api_key": "good-key" })).await;
    assert_eq!(v["ok"], true, "{v}");

    // a model the endpoint does not have
    let (_, v) = test(json!({ "base_url": format!("{ai}/v1"), "model": "huge", "api_key": "good-key" })).await;
    assert_eq!((&v["ok"], &check(&v, "endpoint")["ok"], &check(&v, "model")["ok"]), (&json!(false), &json!(true), &json!(false)), "{v}");
    // a key the endpoint does not accept, and no key
    for body in [json!({ "base_url": format!("{ai}/v1"), "api_key": "wrong-key-SECRET" }), json!({ "base_url": format!("{ai}/v1") })] {
        let (_, v) = test(body).await;
        assert_eq!((&v["ok"], &check(&v, "endpoint")["ok"]), (&json!(false), &json!(false)), "{v}");
        assert!(v["summary"].as_str().unwrap().contains("401") && !v.to_string().contains("wrong-key-SECRET"), "{v}");
    }
    // an endpoint without a list of models: one tiny request to the model
    let (_, v) = test(json!({ "base_url": format!("{ai}/bare/v1"), "model": "small" })).await;
    assert_eq!(v["ok"], true, "{v}");
    let (_, v) = test(json!({ "base_url": format!("{ai}/bare/v1"), "model": "huge" })).await;
    assert_eq!(v["ok"], false, "{v}");
    let (_, v) = test(json!({ "base_url": format!("{ai}/bare/v1") })).await;
    assert_eq!(v["ok"], false, "nothing to tell an endpoint from a wrong address: {v}");
    // nothing listens there
    let (s, v) = test(json!({ "base_url": "http://127.0.0.1:1/v1", "api_key": "good-key" })).await;
    assert_eq!((s, &v["ok"]), (StatusCode::OK, &json!(false)), "{v}");
    assert!(v["summary"].as_str().unwrap().contains("cannot connect"), "{v}");

    // not an endpoint: 400
    for bad in [json!({}), json!({ "base_url": "ftp://host/v1" }), json!({ "base_url": "http://user:pw-SECRET@host/v1" }), json!({ "base_url": "not a url" })] {
        let (s, v) = test(bad.clone()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}: {v}");
        assert!(!v.to_string().contains("pw-SECRET"));
    }
}

#[tokio::test]
async fn the_ai_test_sends_the_presets_headers_for_the_list_and_reads_every_page() {
    let i = Install::new(&[]);
    let ai = fake_ai().await;
    let test = |body: Value| i.setup("POST", "/api/setup/test/ai", body);
    let body = json!({ "base_url": format!("{ai}/strict/v1"), "list_only": true });

    // no preset has the address: the endpoint refuses, and the message says what it said
    let (s, v) = test(body.clone()).await;
    assert_eq!((s, &v["ok"]), (StatusCode::OK, &json!(false)), "{v}");
    assert_eq!(
        check(&v, "endpoint")["message"],
        "the endpoint answered 400 and no list of models (it said: \u{201c}x-list-version: header is required\u{201d}); is the address the one of the OpenAI-compatible API (it usually ends in /v1)?"
    );

    // a preset with the address names the header
    std::fs::create_dir_all(i.data()).unwrap();
    std::fs::write(i.data().join("ai-providers.toml"), format!("[[provider]]\nid = \"strict\"\nname = \"Strict\"\nbase_url = \"{ai}/strict/v1\"\nneeds_key = false\nmodels_headers = {{ X-List-Version = \"7\" }}\n")).unwrap();
    let (_, v) = test(body).await;
    assert_eq!((&v["ok"], &v["models"]), (&json!(true), &json!(["one", "two", "three"])), "{v}");
}

#[tokio::test]
async fn the_ldap_test_tries_a_name_with_both_methods() {
    let i = Install::new(&[]);
    i.ldap.add_user("alice", "alice-pw");
    i.ldap.add_user("bob", "bob-pw");
    i.ldap.add_member("cn=cooks,ou=groups,dc=example,dc=org", "alice");
    i.ldap.add_member("cn=cooks,ou=groups,dc=example,dc=org", "bob");
    i.ldap.add_member("cn=chefs,ou=groups,dc=example,dc=org", "alice");
    let test = |body: Value| i.setup("POST", "/api/setup/test/ldap", body);

    // the simple method: bind as the pattern with the name filled in
    let simple = json!({ "url": "ldap://ldap.example.org", "name_pattern": "uid={name},ou=users,dc=example,dc=org" });
    let with = |base: &Value, more: Value| {
        let mut b = base.clone();
        b.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        b
    };
    let (s, v) = test(with(&simple, json!({ "name": "alice", "password": "alice-pw" }))).await;
    assert_eq!((s, &v["ok"], &v["method"], &v["bind_as"]), (StatusCode::OK, &json!(true), &json!("simple"), &json!("uid=alice,ou=users,dc=example,dc=org")), "{v}");
    let (_, v) = test(with(&simple, json!({ "name": "alice", "password": "wrong-pw-SECRET" }))).await;
    assert_eq!((&v["ok"], &check(&v, "bind")["ok"]), (&json!(false), &json!(false)), "{v}");
    assert!(!v.to_string().contains("wrong-pw-SECRET"));
    let (_, v) = test(with(&simple, json!({ "name": "alice" }))).await;
    assert_eq!(v["ok"], false, "the simple method cannot say anything without the password: {v}");

    // the advanced method: found, allowed, administrator; the password only when one is sent
    let advanced = json!({
        "url": "ldap://ldap.example.org",
        "bind_dn": "uid=simmer,ou=services,dc=example,dc=org",
        "bind_password": "service-pw-SECRET",
        "user_base": "ou=users,dc=example,dc=org",
        "allowed_group": "cn=cooks,ou=groups,dc=example,dc=org",
        "admin_group": "cn=chefs,ou=groups,dc=example,dc=org",
    });
    let (s, v) = test(with(&advanced, json!({ "name": "alice" }))).await;
    assert_eq!((s, &v["ok"], &v["method"], &v["found"], &v["allowed"], &v["admin"]), (StatusCode::OK, &json!(true), &json!("advanced"), &json!(true), &json!(true), &json!(true)), "{v}");
    assert_eq!(v["dn"], "uid=alice,ou=users,dc=example,dc=org");
    assert!(!v.to_string().contains("service-pw-SECRET"));
    let (_, v) = test(with(&advanced, json!({ "name": "bob", "password": "bob-pw" }))).await;
    assert_eq!((&v["ok"], &v["allowed"], &v["admin"], &check(&v, "bind")["ok"]), (&json!(true), &json!(true), &json!(false), &json!(true)), "{v}");
    let (_, v) = test(with(&advanced, json!({ "name": "bob", "password": "not-bobs" }))).await;
    assert_eq!((&v["ok"], &check(&v, "find")["ok"], &check(&v, "bind")["ok"]), (&json!(false), &json!(true), &json!(false)), "{v}");
    // found, but not in the allowed group
    i.ldap.add_user("carol", "carol-pw");
    let (_, v) = test(with(&advanced, json!({ "name": "carol" }))).await;
    assert_eq!((&v["ok"], &v["found"], &v["allowed"]), (&json!(false), &json!(true), &json!(false)), "{v}");
    // nobody of that name
    let (_, v) = test(with(&advanced, json!({ "name": "nobody" }))).await;
    assert_eq!((&v["ok"], &v["found"]), (&json!(false), &json!(false)), "{v}");
    // the directory does not answer
    i.ldap.down.store(true, std::sync::atomic::Ordering::SeqCst);
    let (s, v) = test(with(&advanced, json!({ "name": "alice" }))).await;
    assert_eq!((s, &v["ok"]), (StatusCode::OK, &json!(false)), "{v}");
    i.ldap.down.store(false, std::sync::atomic::Ordering::SeqCst);

    // requests that cannot be a test
    for bad in [json!({ "name": "alice" }), with(&simple, json!({})), json!({ "url": "ldap://x", "name": "alice" }), json!({ "url": "http://x", "name_pattern": "uid={name},dc=x", "name": "alice" })] {
        let (s, v) = test(bad.clone()).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{bad}: {v}");
    }
}

// ----- the real binary --------------------------------------------------------------------------

struct Server {
    child: tokio::process::Child,
    addr: String,
    /// The log up to the line that was waited for.
    log: String,
}

/// Start `simmer serve` in `home` and read its log until `until` shows up.
async fn start(home: &Path, vars: &[(&str, String)], until: &str) -> Server {
    use tokio::io::AsyncBufReadExt;
    let mut child = tokio::process::Command::new(BIN)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", home)
        .env("SIMMER_BIND", "127.0.0.1:0")
        .env("NO_COLOR", "1")
        .envs(vars.iter().map(|(k, v)| (k.to_string(), v.clone())))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut lines = tokio::io::BufReader::new(child.stderr.take().unwrap()).lines();
    let mut log = String::new();
    let mut addr = None;
    let found = tokio::time::timeout(Duration::from_secs(120), async {
        while let Some(line) = lines.next_line().await.unwrap() {
            log.push_str(&line);
            log.push('\n');
            if line.contains("listening") {
                let at = line.find("127.0.0.1:").expect("the bound address is in the line");
                addr = Some(line[at..].split(|c: char| !(c.is_ascii_digit() || c == '.' || c == ':')).next().unwrap().to_string());
            }
            if addr.is_some() && line.contains(until) {
                return true;
            }
        }
        false
    })
    .await
    .unwrap_or(false);
    assert!(found, "the server did not get to {until:?}:\n{log}");
    // keep reading, so the server never blocks on a full pipe
    tokio::spawn(async move { while let Ok(Some(_)) = lines.next_line().await {} });
    Server { child, addr: addr.unwrap(), log }
}

async fn stop(mut s: Server) {
    let pid = s.child.id().unwrap() as i32;
    assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
    let status = tokio::time::timeout(Duration::from_secs(20), s.child.wait()).await.expect("the server stops on SIGTERM").unwrap();
    assert!(status.success(), "{status:?}");
}

/// The whole first run with the real binary: a new installation prints its setup code and
/// serves the setup screen only; finishing over HTTP makes it a working server in the same
/// process; a restart of it starts normally, with no setup and no code.
#[tokio::test]
async fn a_new_installation_is_set_up_over_http_and_serves_without_a_restart() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().join(".local/share/simmer");
    let server = start(home.path(), &[], "setup code").await;
    let line = server.log.lines().find(|l| l.contains("setup code")).unwrap();
    let code = line.split("setup code: ").nth(1).unwrap().split_whitespace().next().unwrap().to_string();
    assert!(server.log.contains("NOT SET UP YET") && line.trim() == format!("setup code: {code}") && code.len() == 19, "{}", server.log);
    assert!(!data.join("config.toml").exists() && !data.join("simmer.db").exists() && !data.join("recipes.git").exists(), "nothing is opened in setup mode");
    for f in files(&data) {
        let p = data.join(&f);
        assert!(!p.is_file() || !std::fs::read_to_string(&p).unwrap_or_default().contains(&code), "the code is not on disk: {f}");
    }

    let http = reqwest::Client::new();
    let at = |path: &str| format!("http://{}{path}", server.addr);
    let pid = server.child.id();
    assert_eq!(http.get(at("/health")).send().await.unwrap().status(), 200);
    assert_eq!(http.get(at("/ready")).send().await.unwrap().status(), 503);
    let me = http.get(at("/api/me")).send().await.unwrap();
    assert_eq!(me.status(), 503);
    assert_eq!(me.json::<Value>().await.unwrap()["error"]["code"], "setup_required");
    assert_eq!(http.get(at("/api/recipes")).send().await.unwrap().status(), 503);
    assert_eq!(http.get(at("/")).send().await.unwrap().status(), 200);
    // the state tells the screen where the request came from
    let state: Value = http.get(at("/api/setup/state")).header("x-setup-code", &code).send().await.unwrap().json().await.unwrap();
    assert_eq!((&state["request"]["peer"], &state["request"]["plain_http"]), (&json!("127.0.0.1"), &json!(true)), "{state}");
    // without the code: nothing
    let refused = http.post(at("/api/setup/finish")).json(&json!({ "admin_password": PASSWORD })).send().await.unwrap();
    assert_eq!(refused.status(), 401);

    let done = http.post(at("/api/setup/finish")).header("x-setup-code", &code).json(&json!({ "admin_password": PASSWORD, "set": { "access.preset": "private" } })).send().await.unwrap();
    let (status, body) = (done.status(), done.json::<Value>().await.unwrap());
    assert_eq!(status, 200, "{body}");

    // the same process serves the whole API at once
    assert_eq!(server.child.id(), pid);
    assert_eq!(http.get(at("/ready")).send().await.unwrap().status(), 200);
    assert_eq!(http.get(at("/api/recipes")).send().await.unwrap().status(), 401, "private");
    let login = http.post(at("/api/login")).json(&json!({ "uid": "admin", "password": PASSWORD })).send().await.unwrap();
    assert_eq!(login.status(), 200);
    let cookie = login.headers().get("set-cookie").unwrap().to_str().unwrap().split(';').next().unwrap().to_string();
    let csrf = login.json::<Value>().await.unwrap()["csrf"].as_str().unwrap().to_string();
    assert_eq!(http.get(at("/api/recipes")).header("cookie", &cookie).send().await.unwrap().status(), 200);
    let settings: Value = http.get(at("/api/settings")).header("cookie", &cookie).send().await.unwrap().json().await.unwrap();
    assert_eq!(settings["state"]["access"]["preset"], "private", "{settings}");
    // a change through the settings API, live
    let changed = http.put(at("/api/settings")).header("cookie", &cookie).header("x-csrf-token", &csrf).json(&json!({ "set": { "access.preset": "shared" } })).send().await.unwrap();
    assert_eq!(changed.status(), 200);
    assert_eq!(http.get(at("/api/recipes")).send().await.unwrap().status(), 200, "shared, with the next request");
    // the setup API is gone
    let gone = http.post(at("/api/setup/finish")).header("x-setup-code", &code).json(&json!({ "admin_password": PASSWORD })).send().await.unwrap();
    let (status, body) = (gone.status(), gone.text().await.unwrap());
    assert_eq!(status, 410, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["error"]["code"], "setup_finished", "{body}");
    assert!(data.join("config.toml").is_file() && data.join("simmer.db").is_file());
    stop(server).await;

    // the next start: no setup mode, no code, the same account
    let again = start(home.path(), &[], "listening").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!again.log.contains("setup code") && !again.log.contains("setup mode"), "{}", again.log);
    let at = |path: &str| format!("http://{}{path}", again.addr);
    assert_eq!(http.get(at("/ready")).send().await.unwrap().status(), 200);
    assert_eq!(http.get(at("/api/setup/state")).send().await.unwrap().json::<Value>().await.unwrap(), json!({ "setup_required": false }));
    assert_eq!(http.post(at("/api/login")).json(&json!({ "uid": "admin", "password": PASSWORD })).send().await.unwrap().status(), 200);
    stop(again).await;
}

/// The variables of a server that gets its database and its recipe store from outside, in
/// `place`: nothing is left for setup to choose but the administrator's password.
fn by_variables(place: &Path) -> Vec<(&'static str, String)> {
    std::fs::create_dir_all(place).unwrap();
    vec![
        ("SIMMER_DATA_DIR", place.join("data").display().to_string()),
        // the old name of the one and the new name of the other, as an installation from before the rename may have them
        ("DATABASE_URL", format!("sqlite:{}", place.join("index.db").display())),
        ("SIMMER_REPO_URL", format!("file://{}", place.join("recipes.git").display())),
    ]
}

/// A one-off command (or a start that must fail) with these variables: status, stdout, stderr.
fn run(home: &Path, vars: &[(&str, String)], args: &[&str], stdin: &str) -> (bool, String, String) {
    use std::io::Write;
    let mut child = std::process::Command::new(BIN)
        .args(args)
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", home)
        .env("SIMMER_BIND", "127.0.0.1:0")
        .env("NO_COLOR", "1")
        .envs(vars.iter().map(|(k, v)| (k.to_string(), v.clone())))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    (out.status.success(), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
}

async fn login_status(addr: &str, password: &str) -> u16 {
    reqwest::Client::new().post(format!("http://{addr}/api/login")).json(&json!({ "uid": "admin", "password": password })).send().await.unwrap().status().as_u16()
}

/// A server that gets its database and its recipe store from variables and has no
/// administrator yet starts in setup mode, and the screen has one thing to ask: the password.
/// Finishing makes the administrator and serves in the same process, on the data that is
/// there already; with `SIMMER_SETUP=skip` the same server starts without asking, as before.
#[tokio::test]
async fn a_server_configured_by_variables_asks_for_the_administrators_password_only() {
    let home = tempfile::tempdir().unwrap();
    let place = home.path().join("srv");
    let vars = by_variables(&place);
    let http = reqwest::Client::new();

    // the opt-out: a normal start with no administrator, no setup mode, no file written
    let skip = [&vars[..], &[("SIMMER_SETUP", "skip".to_string())]].concat();
    let server = start(home.path(), &skip, "listening").await;
    let at = |path: &str| format!("http://{}{path}", server.addr);
    assert_eq!(http.get(at("/ready")).send().await.unwrap().status(), 200, "{}", server.log);
    assert_eq!(http.get(at("/api/recipes")).send().await.unwrap().status(), 200);
    assert_eq!(http.get(at("/api/setup/state")).send().await.unwrap().json::<Value>().await.unwrap(), json!({ "setup_required": false }));
    let gone = http.post(at("/api/setup/finish")).json(&json!({ "admin_password": PASSWORD })).send().await.unwrap();
    assert_eq!(gone.status(), 410);
    assert_eq!(gone.json::<Value>().await.unwrap()["error"]["code"], "setup_finished");
    assert!(!server.log.contains("setup code") && !server.log.contains("setup mode"), "{}", server.log);
    assert_eq!(login_status(&server.addr, PASSWORD).await, 401, "nobody made an administrator");
    assert!(!place.join("data/config.toml").exists(), "no config file is written");
    stop(server).await;
    // that start made the database, the repository and the clone: the next one finds them
    assert!(place.join("index.db").is_file() && place.join("recipes.git").is_dir() && place.join("data/repo").is_dir());

    // without the opt-out: no administrator, so setup mode
    let server = start(home.path(), &vars, "setup code").await;
    assert!(server.log.contains("there is no administrator yet: starting in setup mode"), "{}", server.log);
    let code = server.log.lines().find(|l| l.contains("setup code")).unwrap().split("setup code: ").nth(1).unwrap().trim().to_string();
    let at = |path: &str| format!("http://{}{path}", server.addr);
    assert_eq!(http.get(at("/ready")).send().await.unwrap().status(), 503);
    assert_eq!(http.get(at("/api/recipes")).send().await.unwrap().status(), 503);
    // the state: the database and the store are fixed, the administrator is needed
    let state: Value = http.get(at("/api/setup/state")).header("x-setup-code", &code).send().await.unwrap().json().await.unwrap();
    let field = |group: &str, key: &str| state["groups"][group]["fields"][key].clone();
    assert_eq!((field("database", "database.url")["fixed"].clone(), field("database", "database.url")["variable"].clone()), (json!(true), json!("DATABASE_URL")), "{state}");
    assert_eq!((field("store", "storage.repo_url")["fixed"].clone(), field("store", "storage.repo_url")["variable"].clone()), (json!(true), json!("SIMMER_REPO_URL")));
    assert_eq!(state["admin"]["needed"], true);
    assert_eq!(state["existing"], json!({ "database": true, "repository": true }));
    // the fixed settings cannot be chosen here, and a password is still required
    let refused = http.post(at("/api/setup/finish")).header("x-setup-code", &code).json(&json!({ "admin_password": PASSWORD, "set": { "storage.repo_url": "file:///elsewhere.git" } })).send().await.unwrap();
    assert_eq!((refused.status().as_u16(), refused.json::<Value>().await.unwrap()["error"]["code"].clone()), (409, json!("setting_fixed")));
    let refused = http.post(at("/api/setup/finish")).header("x-setup-code", &code).json(&json!({})).send().await.unwrap();
    assert_eq!((refused.status().as_u16(), refused.json::<Value>().await.unwrap()["error"]["code"].clone()), (400, json!("admin_password_required")));
    assert!(!place.join("data/config.toml").exists());

    // the password alone finishes it: the same process serves, with the data that was there
    let pid = server.child.id();
    let done = http.post(at("/api/setup/finish")).header("x-setup-code", &code).json(&json!({ "admin_password": PASSWORD })).send().await.unwrap();
    let (status, body) = (done.status(), done.json::<Value>().await.unwrap());
    assert_eq!(status, 200, "{body}");
    assert_eq!((&body["admin"], &body["restart_pending"]), (&json!("admin"), &json!([])), "{body}");
    assert_eq!(server.child.id(), pid);
    assert_eq!(http.get(at("/ready")).send().await.unwrap().status(), 200);
    assert_eq!(http.get(at("/api/recipes")).send().await.unwrap().status(), 200);
    assert_eq!(login_status(&server.addr, PASSWORD).await, 200);
    // the config file holds what setup chose, and neither of the two settings a variable gives
    let text = std::fs::read_to_string(place.join("data/config.toml")).unwrap();
    assert!(text.contains("version = 1") && !text.contains("[database]") && !text.contains("[storage]") && !text.contains(PASSWORD), "{text}");
    stop(server).await;

    // the next start: the config file is there, so no setup, and the same administrator
    let again = start(home.path(), &vars, "listening").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!again.log.contains("setup code") && !again.log.contains("setup mode"), "{}", again.log);
    assert_eq!(login_status(&again.addr, PASSWORD).await, 200);
    stop(again).await;
}

/// The same server with an administrator that was made on the command line: it starts as it
/// always did, with no setup mode, no code and no file written.
#[tokio::test]
async fn a_server_configured_by_variables_that_has_an_administrator_starts_normally() {
    let home = tempfile::tempdir().unwrap();
    let place = home.path().join("srv");
    let vars = by_variables(&place);
    std::fs::create_dir_all(place.join("data")).unwrap();
    let (ok, out, err) = run(home.path(), &vars, &["set-admin-password"], &format!("{PASSWORD}\n"));
    assert!(ok && out.contains("was created"), "{out}{err}");

    let server = start(home.path(), &vars, "listening").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let http = reqwest::Client::new();
    let at = |path: &str| format!("http://{}{path}", server.addr);
    assert!(!server.log.contains("setup code") && !server.log.contains("setup mode"), "{}", server.log);
    assert_eq!(http.get(at("/ready")).send().await.unwrap().status(), 200, "{}", server.log);
    assert_eq!(http.get(at("/api/setup/state")).send().await.unwrap().json::<Value>().await.unwrap(), json!({ "setup_required": false }));
    assert_eq!(login_status(&server.addr, PASSWORD).await, 200);
    assert!(!place.join("data/config.toml").exists(), "no config file is written");
    stop(server).await;
}

/// A database that cannot be opened leaves the question "is there an administrator?" open:
/// the start fails and says why, instead of guessing either way.
#[test]
fn a_server_configured_by_variables_does_not_guess_when_its_database_is_down() {
    let home = tempfile::tempdir().unwrap();
    let place = home.path().join("srv");
    let mut vars = by_variables(&place);
    // nothing listens on port 1
    vars[1] = ("DATABASE_URL", "postgres://simmer:db-pass-5521@127.0.0.1:1/simmer".to_string());
    let (ok, _, err) = run(home.path(), &vars, &["serve"], "");
    assert!(!ok, "{err}");
    assert!(err.contains("cannot open the database to see whether this server has an administrator yet"), "{err}");
    assert!(err.contains("SIMMER_SETUP=skip") && !err.contains("setup code") && !err.contains("db-pass-5521"), "{err}");
    assert!(!place.join("data/config.toml").exists());
}

// ----- the password file ------------------------------------------------------------------------

/// `SIMMER_ADMIN_PASSWORD_FILE` on a server configured by variables: the start makes the
/// administrator, so there is no setup screen and the administrator can log in at once. A
/// later start leaves the account alone, whatever the file holds by then.
#[tokio::test]
async fn the_password_file_makes_the_administrator_at_the_first_start_and_never_changes_it() {
    let home = tempfile::tempdir().unwrap();
    let place = home.path().join("srv");
    let mut vars = by_variables(&place);
    let file = home.path().join("admin-password");
    std::fs::write(&file, format!("{PASSWORD}\n")).unwrap();
    vars.push(("SIMMER_ADMIN_PASSWORD_FILE", file.display().to_string()));

    let server = start(home.path(), &vars, "listening").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let http = reqwest::Client::new();
    assert!(!server.log.contains("setup code") && !server.log.contains("setup mode"), "{}", server.log);
    assert!(server.log.contains("the administrator account was created with the password from the password file"), "{}", server.log);
    assert!(!server.log.contains(PASSWORD), "the password is not in the log:\n{}", server.log);
    assert_eq!(http.get(format!("http://{}/ready", server.addr)).send().await.unwrap().status(), 200);
    assert_eq!(login_status(&server.addr, PASSWORD).await, 200);
    // the settings page does not show it, set or not
    let login = http.post(format!("http://{}/api/login", server.addr)).json(&json!({ "uid": "admin", "password": PASSWORD })).send().await.unwrap();
    let cookie = login.headers().get("set-cookie").unwrap().to_str().unwrap().split(';').next().unwrap().to_string();
    let settings = http.get(format!("http://{}/api/settings", server.addr)).header("cookie", &cookie).send().await.unwrap().text().await.unwrap();
    assert!(settings.contains("auth.local.enabled") && !settings.contains("admin_password") && !settings.contains(PASSWORD), "{settings}");
    assert!(!place.join("data/config.toml").exists(), "no config file is written");
    stop(server).await;
    // the password is nowhere in the data directory (the database holds a hash)
    for f in files(&place) {
        let p = place.join(&f);
        assert!(!p.is_file() || !String::from_utf8_lossy(&std::fs::read(&p).unwrap()).contains(PASSWORD), "the password is not on disk: {f}");
    }

    // another password in the file: the account exists, so the file is ignored
    std::fs::write(&file, "another password 9931\n").unwrap();
    let again = start(home.path(), &vars, "listening").await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(again.log.contains("was ignored: the administrator account exists already"), "{}", again.log);
    assert!(!again.log.contains("another password 9931"), "{}", again.log);
    assert_eq!(login_status(&again.addr, PASSWORD).await, 200, "the password is unchanged");
    assert_eq!(login_status(&again.addr, "another password 9931").await, 401);
    stop(again).await;
}

/// The password file on a new installation with nothing else configured: setup mode as ever
/// (the database and the store are still to choose), but the screen does not ask for a
/// password, and finishing makes the administrator from the file.
#[tokio::test]
async fn with_the_password_file_setup_does_not_ask_for_a_password() {
    let _one = OPEN.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("admin-password");
    std::fs::write(&file, format!("{PASSWORD}\n")).unwrap();
    let i = Install::new(&[("SIMMER_ADMIN_PASSWORD_FILE", file.to_str().unwrap())]);
    let (s, v) = i.setup("GET", "/api/setup/state", Value::Null).await;
    assert_eq!((s, &v["admin"]["needed"]), (StatusCode::OK, &json!(false)), "{v}");
    assert!(!v.to_string().contains("admin_password") && !v.to_string().contains(PASSWORD), "the password file is not among the settings: {v}");
    let (s, v) = i.finish(json!({})).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["admin"], "admin");
    i.login("admin", PASSWORD).await;
    assert!(!std::fs::read_to_string(i.config_file()).unwrap().contains("admin_password"));
}

/// A password file that cannot be read, or holds no usable password, stops the start with a
/// message that says which, and never with the password.
#[test]
fn a_password_file_that_cannot_be_used_stops_the_start() {
    let home = tempfile::tempdir().unwrap();
    let place = home.path().join("srv");
    let vars = by_variables(&place);
    let file = home.path().join("admin-password");
    let with = |name: &'static str, value: String| [&vars[..], &[(name, value)]].concat();
    for (text, why) in [(Some("short7\n"), "at least 8 characters"), (Some("\n"), "is empty"), (Some("first-line-5521\nsecond\n"), "one line"), (None, "cannot read the file")] {
        match text {
            Some(t) => std::fs::write(&file, t).unwrap(),
            None => std::fs::remove_file(&file).unwrap(),
        }
        let (ok, _, err) = run(home.path(), &with("SIMMER_ADMIN_PASSWORD_FILE", file.display().to_string()), &["serve"], "");
        assert!(!ok, "{text:?}: {err}");
        assert!(err.contains("ADMIN_PASSWORD_FILE") && err.contains(why), "{text:?}: {err}");
        assert!(!err.contains("short7") && !err.contains("first-line-5521") && !err.contains("listening"), "{text:?}: {err}");
    }
    // the password itself in a variable is not read
    let (ok, _, err) = run(home.path(), &with("SIMMER_ADMIN_PASSWORD", "first-line-5521".to_string()), &["serve"], "");
    assert!(!ok && err.contains("SIMMER_ADMIN_PASSWORD is not read") && err.contains("SIMMER_ADMIN_PASSWORD_FILE") && !err.contains("first-line-5521"), "{err}");
    assert!(!place.join("index.db").exists(), "nothing was opened");
}

/// Finish takes AI switched on without an endpoint and an LDAP address without a method, as
/// `PUT /api/settings` does: the server treats both as off, and the answer says so in a note
/// that names what is missing.
#[tokio::test]
async fn a_finish_with_a_feature_that_cannot_work_says_so_in_a_note() {
    let _one = OPEN.lock().await;
    let i = Install::new(&[]);
    let (s, v) = i.finish(json!({ "admin_password": PASSWORD, "set": { "ai.enabled": true, "auth.ldap.url": "ldap://ldap.example.org" } })).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["login"], json!({ "local": true, "ldap": false }));
    let notes = v["warnings"].to_string();
    assert!(notes.contains("AI is switched on (ai.enabled), but ai.base_url and ai.model are not set"), "{notes}");
    assert!(notes.contains("LDAP login is off: auth.ldap.url is set, but neither auth.ldap.name_pattern"), "{notes}");
    let (_, _, me) = call(&i.app, "GET", "/api/me", &[], Value::Null).await;
    assert_eq!((&me["ai"]["ask"], &me["login"]["ldap"]), (&json!(false), &json!(false)), "{me}");
}
