//! The settings API of the running server (docs/SETUP_API.md, sections 7 and 8): what an
//! administrator sees, which changes are taken, and that a change applies with the very next
//! request, without a restart.
//!
//! Every test sets a server up through the setup API first (SQLite and a local repository in
//! a data directory of its own), so the server under test is the one a real installation
//! runs: the same router, the same live settings.

use std::collections::HashMap;
use std::io::Cursor;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::Router;
use base64::Engine;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::config::load::{self, Options};
use simmer::ldap::fake::FakeDirectory;
use simmer::server::Shell;
use tower::ServiceExt;

const PASSWORD: &str = "correct horse battery";

/// One server is opened at a time: the tests share process-wide caches of the service.
static OPEN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

type Who = Vec<(String, String)>;

/// A server that was set up over the setup API, and its administrator's session.
struct Server {
    dir: tempfile::TempDir,
    opts: Options,
    env: HashMap<String, String>,
    app: Router,
    admin: Who,
    ldap: Arc<FakeDirectory>,
    /// The answer of `POST /api/setup/finish`.
    setup: Value,
    _one: tokio::sync::MutexGuard<'static, ()>,
}

impl Server {
    async fn new(pairs: &[(&str, &str)], set: Value) -> Self {
        let one = OPEN.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let opts = Options { data_dir: Some(dir.path().join("data")), config: None };
        let env: HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let shell = Shell::new();
        let state = shell.enter_setup(opts.clone(), env.clone()).unwrap();
        let ldap = Arc::new(FakeDirectory::new());
        let dir_for = ldap.clone();
        state.set_directory_factory(Arc::new(move |_| dir_for.clone()));
        let app = shell.router();
        let code = state.code().unwrap();
        let (s, _, v) = call(&app, "POST", "/api/setup/finish", &[("x-setup-code", &code)], json!({ "admin_password": PASSWORD, "set": set })).await;
        assert_eq!(s, 200, "setup: {v}");
        let admin = login(&app, "admin", PASSWORD).await.expect("the administrator logs in");
        Self { dir, opts, env, app, admin, ldap, setup: v, _one: one }
    }

    fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn config_text(&self) -> String {
        std::fs::read_to_string(self.data().join("config.toml")).unwrap()
    }

    /// The lines of the config file that are not comments.
    fn config_lines(&self) -> Vec<String> {
        self.config_text().lines().filter(|l| !l.starts_with('#') && !l.trim().is_empty()).map(str::to_string).collect()
    }

    async fn get(&self) -> Value {
        let (s, v) = as_user(&self.app, &self.admin, "GET", "/api/settings", Value::Null).await;
        assert_eq!(s, 200, "{v}");
        v
    }

    async fn put(&self, body: Value) -> (StatusCode, Value) {
        as_user(&self.app, &self.admin, "PUT", "/api/settings", body).await
    }

    /// A change that must be taken.
    async fn change(&self, body: Value) -> Value {
        let (s, v) = self.put(body.clone()).await;
        assert_eq!(s, 200, "{body}: {v}");
        v
    }

    async fn anon(&self, method: &str, uri: &str) -> (StatusCode, Value) {
        let (s, _, v) = call(&self.app, method, uri, &[], Value::Null).await;
        (s, v)
    }

    async fn me(&self, who: &Who) -> Value {
        as_user(&self.app, who, "GET", "/api/me", Value::Null).await.1
    }

    /// A local account of an ordinary user, logged in.
    async fn user(&self, name: &str) -> Who {
        let (s, v) = as_user(&self.app, &self.admin, "POST", "/api/accounts", json!({ "name": name, "password": "a user password", "role": "user" })).await;
        assert_eq!(s, 201, "{v}");
        login(&self.app, name, "a user password").await.unwrap()
    }
}

async fn call(app: &Router, method: &str, uri: &str, headers: &[(&str, &str)], body: Value) -> (StatusCode, HeaderMap, Value) {
    let mut b = Request::builder().method(method).uri(uri).header("content-type", "application/json");
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let req = b.body(if body.is_null() { Body::empty() } else { Body::from(body.to_string()) }).unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let (status, headers) = (resp.status(), resp.headers().clone());
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let v = serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    (status, headers, v)
}

async fn as_user(app: &Router, who: &Who, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
    let headers: Vec<(&str, &str)> = who.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let (s, _, v) = call(app, method, uri, &headers, body).await;
    (s, v)
}

/// Log in over the API: the headers of a logged-in request, or the refusal.
async fn login(app: &Router, uid: &str, password: &str) -> Result<Who, (StatusCode, Value)> {
    let (s, h, v) = call(app, "POST", "/api/login", &[], json!({ "uid": uid, "password": password })).await;
    if s != 200 {
        return Err((s, v));
    }
    let cookie = h.get("set-cookie").unwrap().to_str().unwrap().split(';').next().unwrap().to_string();
    Ok(vec![("cookie".into(), cookie), ("x-csrf-token".into(), v["csrf"].as_str().unwrap().to_string())])
}

fn mode(p: &Path) -> u32 {
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

fn field<'a>(settings: &'a Value, group: &str, key: &str) -> &'a Value {
    let f = &settings["groups"][group]["fields"][key];
    assert!(f.is_object(), "no field {key} in group {group}: {}", settings["groups"][group]);
    f
}

fn code(v: &Value) -> Option<&str> {
    v["error"]["code"].as_str()
}

// ----- who may ----------------------------------------------------------------------------------

#[tokio::test]
async fn only_a_real_administrator_reaches_the_settings_whatever_the_admin_level() {
    let s = Server::new(&[], json!({})).await;
    let user = s.user("ulla").await;
    let routes = [
        ("GET", "/api/settings"),
        ("PUT", "/api/settings"),
        ("POST", "/api/settings/test/database"),
        ("POST", "/api/settings/test/store"),
        ("POST", "/api/settings/test/ai"),
        ("POST", "/api/settings/test/ldap"),
        ("POST", "/api/settings/test/oidc"),
        ("GET", "/api/mcp/oidc/recent"),
    ];
    let before = s.config_text();
    for level in ["admin", "user", "off"] {
        s.change(json!({ "set": { "access.admin": level } })).await;
        for (method, uri) in routes {
            let body = json!({ "set": { "access.preset": "kiosk" } });
            let (st, _, v) = call(&s.app, method, uri, &[], body.clone()).await;
            assert_eq!((st, code(&v)), (StatusCode::UNAUTHORIZED, Some("unauthorized")), "nobody, admin level {level}: {method} {uri}: {v}");
            let (st, v) = as_user(&s.app, &user, method, uri, body).await;
            assert_eq!((st, code(&v)), (StatusCode::FORBIDDEN, Some("forbidden")), "an ordinary user, admin level {level}: {method} {uri}: {v}");
        }
        // the administrator is never locked out of the settings by the level
        assert_eq!(s.get().await["state"]["access"]["levels"]["admin"], level);
    }
    s.change(json!({ "unset": ["access.admin"] })).await;
    assert_eq!(s.config_text(), before, "nothing a stranger or a user sent was taken");
    // a change needs the CSRF token like every other
    let cookie_only: Who = s.admin.iter().filter(|(k, _)| k == "cookie").cloned().collect();
    let (st, v) = as_user(&s.app, &cookie_only, "PUT", "/api/settings", json!({ "set": { "access.preset": "kiosk" } })).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(s.get().await["state"]["access"]["preset"], "shared");
    // the setup API is finished on a running server, for an administrator as for anyone
    for path in ["/api/setup/finish", "/api/setup/test/database", "/api/setup/test/store", "/api/setup/test/ai", "/api/setup/test/ldap"] {
        let (st, v) = as_user(&s.app, &s.admin, "POST", path, json!({})).await;
        assert_eq!((st, code(&v)), (StatusCode::GONE, Some("setup_finished")), "{path}: {v}");
        let (st, _, v) = call(&s.app, "POST", path, &[("x-setup-code", "AAAA-AAAA-AAAA-AAAA")], json!({ "admin_password": PASSWORD })).await;
        assert_eq!((st, code(&v)), (StatusCode::GONE, Some("setup_finished")), "{path}, not logged in: {v}");
        assert!(v["error"]["message"].as_str().is_some_and(|m| m.contains("setup is finished")), "{v}");
    }
    // someone who is not logged in is told who must log in
    let (st, v) = s.anon("GET", "/api/settings").await;
    assert_eq!((st, code(&v)), (StatusCode::UNAUTHORIZED, Some("unauthorized")), "{v}");
    assert_eq!(v["error"]["message"], "log in to see or change the settings, as an administrator (missing or invalid credentials).");
    let (st, v) = s.anon("PUT", "/api/settings").await;
    assert_eq!((st, &v["error"]["message"]), (StatusCode::UNAUTHORIZED, &json!("log in to see or change the settings, as an administrator (missing or invalid credentials).")), "{v}");
}

// ----- what is shown ----------------------------------------------------------------------------

#[tokio::test]
async fn the_settings_are_shown_with_their_source_what_is_locked_and_never_a_secret() {
    let s = Server::new(&[("SIMMER_LLM_MODEL", "from-the-environment"), ("SIMMER_IMAGE_GEN_API_KEY", "sk-env-SECRET")], json!({ "access.remove": "admin" })).await;
    s.change(json!({ "set": { "ai.base_url": "http://127.0.0.1:9/v1" }, "secrets": { "ai.api_key": "sk-file-SECRET" } })).await;
    let v = s.get().await;
    assert_eq!(v["data_dir"], s.data().display().to_string());
    assert_eq!(v["config_file"], s.data().join("config.toml").display().to_string());
    assert_eq!(v["config_found"], true);
    assert_eq!(v["restart_pending"], json!([]));
    let groups: Vec<&str> = v["groups"].as_object().unwrap().keys().map(String::as_str).collect();
    for g in ["reach", "access", "database", "store", "ai", "mcp", "mcp_oidc", "ldap", "local_accounts", "video_tools"] {
        assert!(groups.contains(&g), "{g} in {groups:?}");
        assert!(v["groups"][g]["title"].is_string());
    }

    // from the file, from a variable, from the defaults
    let f = field(&v, "access", "access.remove");
    assert_eq!((&f["value"], &f["source"], &f["fixed"], &f["editable"], &f["applies"]), (&json!("admin"), &json!("file"), &json!(false), &json!(true), &json!("live")));
    let f = field(&v, "ai", "ai.model");
    assert_eq!((&f["value"], &f["source"], &f["fixed"], &f["variable"], &f["editable"]), (&json!("from-the-environment"), &json!("variable"), &json!(true), &json!("SIMMER_LLM_MODEL"), &json!(false)));
    let f = field(&v, "access", "access.preset");
    assert_eq!((&f["value"], &f["source"], &f["kind"]), (&json!("shared"), &json!("default"), &json!("text")));
    let f = field(&v, "reach", "server.trusted_proxies");
    assert_eq!((&f["kind"], &f["value"], &f["set"]), (&json!("list"), &Value::Null, &json!(false)), "{f}");
    let f = field(&v, "ai", "ai.enabled");
    assert_eq!((&f["kind"], &f["value"]), (&json!("boolean"), &json!(false)));
    assert!(f["help"].as_str().is_some_and(|h| !h.is_empty()));

    // secrets: set or not set, and where from; never the value
    let f = field(&v, "ai", "ai.api_key");
    assert_eq!((&f["secret"], &f["set"], &f["value"], &f["source"], &f["editable"]), (&json!(true), &json!(true), &Value::Null, &json!("file"), &json!(true)));
    let f = field(&v, "ai", "ai.picture_gen.api_key");
    assert_eq!((&f["set"], &f["value"], &f["source"], &f["fixed"]), (&json!(true), &Value::Null, &json!("variable"), &json!(true)));
    let f = field(&v, "ldap", "auth.ldap.bind_password");
    assert_eq!((&f["secret"], &f["set"], &f["value"]), (&json!(true), &json!(false), &Value::Null));
    let all = v.to_string();
    assert!(!all.contains("sk-file-SECRET") && !all.contains("sk-env-SECRET") && !all.contains(PASSWORD), "no secret anywhere in the answer");

    // the database and the store: shown, locked
    for (group, key) in [("database", "database.url"), ("store", "storage.repo_url"), ("store", "storage.repo_branch"), ("store", "storage.ssh_key")] {
        let f = field(&v, group, key);
        assert_eq!((&v["groups"][group]["applies"], &f["applies"], &f["editable"]), (&json!("locked"), &json!("locked"), &json!(false)), "{key}");
    }
    assert_eq!(field(&v, "database", "database.url")["value"], Value::Null, "the database address is a secret");
    assert_eq!(v["state"]["database"], json!({ "kind": "sqlite" }));
    assert_eq!(v["state"]["store"], json!({ "kind": "local", "branch": "main" }));

    // everything else: listed as needing a restart, not editable here
    let bind = &v["other"]["server.bind"];
    assert_eq!((&bind["applies"], &bind["editable"], &bind["restart_pending"]), (&json!("restart"), &json!(false), &json!(false)), "{bind}");
    assert!(v["other"]["ai.timeout_secs"].is_object() && v["other"]["storage.sync_interval_secs"].is_object());
    assert!(v["other"].as_object().unwrap().values().all(|f| f["applies"] == "restart" && f["editable"] == false));
    // every setting of the config file is in exactly one place
    let shown: usize = v["groups"].as_object().unwrap().values().map(|g| g["fields"].as_object().unwrap().len()).sum::<usize>() + v["other"].as_object().unwrap().len();
    // ... but the password file of a start (a secret given by file only), which no screen shows
    let keyed = simmer::config::settings::SETTINGS.iter().filter(|s| !s.key.is_empty() && !s.file_only).count();
    assert_eq!(shown, keyed, "every setting with a key in the file is shown once");
    assert!(!v.to_string().contains("admin_password"), "the password file is not on the settings page: {v}");
}

// ----- changes that apply at once ---------------------------------------------------------------

#[tokio::test]
async fn an_access_change_applies_with_the_next_request() {
    let s = Server::new(&[], json!({})).await;
    let user = s.user("ulla").await;
    let recipe = json!({ "cook": ">> title: Live Soup\n\nBoil @water{1%l}.\n" });
    assert_eq!(s.anon("GET", "/api/recipes").await.0, 200, "shared: anyone reads");

    // private: a login for everything, from the next request on
    let v = s.change(json!({ "set": { "access.preset": "private" } })).await;
    assert_eq!(v["changed"], json!(["access.preset"]));
    assert_eq!(v["state"]["access"]["preset"], "private");
    assert_eq!(v["generation"], 1);
    assert_eq!(s.anon("GET", "/api/recipes").await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(as_user(&s.app, &user, "GET", "/api/recipes", Value::Null).await.0, 200, "nobody was logged out by the change");
    assert_eq!(s.me(&vec![]).await["access"]["preset"], "private");

    // the levels: users may read but not add
    s.change(json!({ "set": { "access.add": "admin" } })).await;
    let (st, v) = as_user(&s.app, &user, "POST", "/api/recipes", recipe.clone()).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{v}");
    assert_eq!(s.me(&user).await["can"]["add"], false);
    s.change(json!({ "unset": ["access.add"] })).await;
    let (st, v) = as_user(&s.app, &user, "POST", "/api/recipes", recipe.clone()).await;
    assert_eq!(st, 201, "{v}");
    assert_eq!(s.me(&user).await["can"]["add"], true);

    // kiosk with adding switched off for everyone, the administrator included
    s.change(json!({ "set": { "access.preset": "kiosk", "access.add": "off" } })).await;
    assert_eq!(s.anon("GET", "/api/recipes").await.0, 200);
    let (st, v) = as_user(&s.app, &s.admin, "POST", "/api/recipes", recipe).await;
    assert_eq!((st, code(&v)), (StatusCode::FORBIDDEN, Some("switched_off")), "{v}");

    // the file holds exactly these choices, and loads to them
    // (a level that says what the preset says anyway is not written)
    assert_eq!(s.config_lines(), ["version = 1", "[access]", "preset = \"kiosk\"", "[mcp]", "mode = \"off\"", "[ai]", "enabled = false"]);
    let loaded = simmer::config::load_from(&s.opts, &s.env).unwrap();
    assert_eq!(json!(loaded.config.access.levels()), s.get().await["state"]["access"]["levels"]);
    assert_eq!(simmer::config::write::render(&load::read_file(&s.data().join("config.toml")).unwrap().unwrap(), &s.data()), s.config_text());
}

#[tokio::test]
async fn the_settings_carry_the_ai_provider_presets_and_read_the_file_each_time() {
    let s = Server::new(&[], json!({})).await;
    let file = s.data().join("ai-providers.toml");
    let v = s.get().await;
    let p = &v["ai_providers"];
    assert_eq!(p["file"], file.display().to_string());
    assert_eq!((&p["file_found"], &p["file_error"]), (&json!(false), &Value::Null));
    let ids: Vec<&str> = p["list"].as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["anthropic", "google", "mistral", "openai", "openrouter", "xai"]);
    assert_eq!(
        p["list"][4],
        json!({ "id": "openrouter", "name": "OpenRouter", "base_url": "https://openrouter.ai/api/v1",
                "needs_key": true, "key_url": "https://openrouter.ai/keys",
                "model": null, "vision_model": null, "pictures": true, "picture_model": null,
                "picture_path": "images", "picture_models_path": "images/models", "key_check_path": "key", "models_headers": {}, "quirks": [], "picture_quirks": [] })
    );
    assert_eq!(p["list"][0]["models_headers"], json!({ "anthropic-version": "2023-06-01" }), "Anthropic lists its models only with this header");

    // the file changes the list on the next request, without a restart
    std::fs::write(
        &file,
        "[[provider]]\nid = \"xai\"\nhidden = true\n\n[[provider]]\nid = \"office\"\nname = \"Office proxy\"\nbase_url = \"http://192.0.2.10:4000/v1\"\nneeds_key = false\nmodel = \"m1\"\nno_temperature = true\n",
    )
    .unwrap();
    let p = s.get().await["ai_providers"].clone();
    assert_eq!((&p["file_found"], &p["file_error"]), (&json!(true), &Value::Null));
    let ids: Vec<&str> = p["list"].as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["anthropic", "google", "mistral", "openai", "openrouter", "office"]);
    assert_eq!(
        p["list"][5],
        json!({ "id": "office", "name": "Office proxy", "base_url": "http://192.0.2.10:4000/v1",
                "needs_key": false, "key_url": null,
                "model": "m1", "vision_model": null, "pictures": false, "picture_model": null,
                "picture_path": null, "picture_models_path": null, "key_check_path": null, "models_headers": {}, "quirks": ["no_temperature"], "picture_quirks": [] })
    );

    // a file that is not valid: the built-in list, and the reason in plain words
    std::fs::write(&file, "[[provider]]\nid = \"office\"\nname = \"Office\"\nbase_url = \"ftp://192.0.2.10/v1\"\n").unwrap();
    let p = s.get().await["ai_providers"].clone();
    assert_eq!(p["file_found"], true);
    assert_eq!(p["list"].as_array().unwrap().len(), 6);
    let e = p["file_error"].as_str().unwrap();
    assert!(e.contains("entry 1 (id \"office\")") && e.contains("base_url"), "{e}");
}

/// An endpoint that lists models to the key `good-key` only.
async fn fake_ai() -> String {
    let app = Router::new()
        .route(
            "/v1/models",
            axum::routing::get(|h: HeaderMap| async move {
                if h.get("authorization").and_then(|v| v.to_str().ok()) == Some("Bearer good-key") {
                    (StatusCode::OK, axum::Json(json!({ "data": [{ "id": "small" }] })))
                } else {
                    (StatusCode::UNAUTHORIZED, axum::Json(json!({ "error": "no key" })))
                }
            }),
        )
        .route(
            "/v1/chat/completions",
            axum::routing::post(|h: HeaderMap, axum::Json(body): axum::Json<Value>| async move {
                if h.get("authorization").and_then(|v| v.to_str().ok()) != Some("Bearer good-key") {
                    return (StatusCode::UNAUTHORIZED, axum::Json(json!({ "error": "no key" })));
                }
                fake_chat(&body)
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

#[tokio::test]
async fn the_ai_switches_and_the_endpoint_apply_with_the_next_request() {
    let s = Server::new(&[], json!({})).await;
    let ai = fake_ai().await;
    let ask = || as_user(&s.app, &s.admin, "POST", "/api/ask", json!({ "question": "what is for dinner?" }));
    assert_eq!(s.me(&s.admin).await["ai"], json!({ "ask": false, "smart_scale": false, "drafts": false, "picture_gen": false, "shopping": false, "plan_suggest": false }));
    let (st, v) = ask().await;
    assert_eq!((st, code(&v)), (StatusCode::FORBIDDEN, Some("feature_off")), "{v}");

    // on, with an endpoint, a model and a key
    let v = s.change(json!({ "set": { "ai.enabled": true, "ai.base_url": format!("{ai}/v1"), "ai.model": "small" }, "secrets": { "ai.api_key": "good-key" } })).await;
    assert_eq!(v["state"]["ai"]["enabled"], true);
    assert_eq!(v["state"]["ai"]["configured"], true);
    assert!(!v.to_string().contains("good-key"), "the key is not in the answer");
    let me = s.me(&s.admin).await;
    assert_eq!((&me["ai"]["ask"], &me["ai"]["smart_scale"]), (&json!(true), &json!(true)), "{me}");
    let (st, v) = ask().await;
    assert_ne!(code(&v), Some("feature_off"), "the route is open now (the fake endpoint has no chat): {st} {v}");
    assert_eq!(mode(&s.data().join("secrets/ai-api-key")), 0o600);
    assert!(!s.config_text().contains("good-key"));

    // the Test call with nothing in it tries the saved endpoint with the saved key
    let (st, v) = as_user(&s.app, &s.admin, "POST", "/api/settings/test/ai", json!({})).await;
    assert_eq!((st, &v["ok"]), (StatusCode::OK, &json!(true)), "{v}");
    // ... and the saved key is never sent to another address
    let other = fake_ai().await;
    let (_, v) = as_user(&s.app, &s.admin, "POST", "/api/settings/test/ai", json!({ "base_url": format!("{other}/v1") })).await;
    assert_eq!(v["ok"], false, "the other endpoint got no key: {v}");
    assert!(v["summary"].as_str().unwrap().contains("401"));

    // one feature off
    s.change(json!({ "set": { "ai.features.ask": false } })).await;
    let me = s.me(&s.admin).await;
    assert_eq!((&me["ai"]["ask"], &me["ai"]["smart_scale"]), (&json!(false), &json!(true)));
    assert_eq!(code(&ask().await.1), Some("feature_off"));

    // the key removed: its file goes too, and the Test call has no key any more
    let v = s.change(json!({ "secrets": { "ai.api_key": null } })).await;
    assert_eq!(field(&v, "ai", "ai.api_key")["set"], false);
    assert!(!s.data().join("secrets/ai-api-key").exists());
    assert!(!s.config_text().contains("api_key_file"));
    let (_, v) = as_user(&s.app, &s.admin, "POST", "/api/settings/test/ai", json!({})).await;
    assert_eq!(v["ok"], false, "{v}");

    // the main switch off
    s.change(json!({ "set": { "ai.enabled": false } })).await;
    assert_eq!(s.me(&s.admin).await["ai"]["smart_scale"], false);
}

/// What a fake model answers to the settings Test's requests (src/setup/probe.rs): the text
/// task right; the test picture's colours for the model `eyes` only, which reads pictures.
/// Another model name than `small`, `m` and `eyes` is not served (404, as llama-swap answers).
fn fake_chat(body: &Value) -> (StatusCode, axum::Json<Value>) {
    let model = body["model"].as_str().unwrap_or_default();
    if !["small", "m", "eyes"].contains(&model) {
        return (StatusCode::NOT_FOUND, axum::Json(json!({ "error": "no router for requested model" })));
    }
    let picture = body.to_string().contains("image_url");
    let said = match (picture, model) {
        (true, "eyes") => json!({ "colours": ["red", "green", "blue"] }),
        (true, _) => json!({ "colours": [] }),
        (false, _) => json!({ "eggs": 1, "flour_g": 100 }),
    };
    (StatusCode::OK, axum::Json(json!({ "choices": [{ "message": { "content": said.to_string() } }] })))
}

/// An endpoint without a list of models; it counts the chat requests it gets.
async fn fake_ai_without_a_list() -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    let chats = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = chats.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            let seen = seen.clone();
            async move {
                seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                fake_chat(&body)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), chats)
}

#[tokio::test]
async fn the_model_list_is_read_without_asking_a_model_and_for_the_picture_endpoint_too() {
    let s = Server::new(&[], json!({})).await;
    let ai = fake_ai().await;
    let test = |body: Value| as_user(&s.app, &s.admin, "POST", "/api/settings/test/ai", body);
    s.change(json!({ "set": { "ai.enabled": true, "ai.base_url": format!("{ai}/v1"), "ai.model": "gone" }, "secrets": { "ai.api_key": "good-key" } })).await;

    // list only: the saved model is not checked, so a model the endpoint lost does not fail it
    let (_, v) = test(json!({})).await;
    assert_eq!(v["ok"], false, "the full test names the missing model: {v}");
    let (st, v) = test(json!({ "list_only": true })).await;
    assert_eq!((st, &v["ok"], &v["models"]), (StatusCode::OK, &json!(true), &json!(["small"])), "{v}");
    assert_eq!(v["checks"].as_array().unwrap().len(), 1, "only the endpoint is checked: {v}");

    // an endpoint without a list: list only sends no chat request; the full test sends one
    let (bare, chats) = fake_ai_without_a_list().await;
    let (_, v) = test(json!({ "base_url": format!("{bare}/v1"), "model": "m", "list_only": true })).await;
    assert_eq!(v["ok"], false, "{v}");
    assert!(v.get("models").is_none(), "{v}");
    assert_eq!(chats.load(std::sync::atomic::Ordering::SeqCst), 0, "no request to a model");
    let (_, v) = test(json!({ "base_url": format!("{bare}/v1"), "model": "m" })).await;
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(chats.load(std::sync::atomic::Ordering::SeqCst), 1);

    // the picture endpoint: its own saved address and key; the text key is not sent to it
    let (st, v) = test(json!({ "kind": "pictures", "list_only": true })).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "no picture endpoint is saved: {v}");
    let pictures = fake_ai().await;
    let (_, v) = test(json!({ "kind": "pictures", "base_url": format!("{pictures}/v1"), "list_only": true })).await;
    assert!(v["summary"].as_str().unwrap().contains("401"), "no key was sent: {v}");
    s.change(json!({ "set": { "ai.picture_gen.base_url": format!("{pictures}/v1"), "ai.picture_gen.model": "small" }, "secrets": { "ai.picture_gen.api_key": "good-key" } })).await;
    let (_, v) = test(json!({ "kind": "pictures", "list_only": true })).await;
    assert_eq!((&v["ok"], &v["models"]), (&json!(true), &json!(["small"])), "{v}");
    let (_, v) = test(json!({ "kind": "pictures" })).await;
    assert_eq!(v["ok"], true, "the saved picture model is listed: {v}");
    // a provider preset says where its picture models are listed (OpenRouter: /images/models)
    let app = Router::new().route("/v1/images/models", axum::routing::get(|| async { axum::Json(json!({ "data": [{ "id": "paint-2" }, { "id": "paint-1" }] })) }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let router_like = format!("http://{}/v1", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let file = s.get().await["ai_providers"]["file"].as_str().unwrap().to_string();
    std::fs::write(&file, format!("[[provider]]\nid = \"paint\"\nname = \"Paint\"\nbase_url = \"{router_like}\"\npictures = true\npicture_path = \"images\"\npicture_models_path = \"images/models\"\n")).unwrap();
    let (_, v) = test(json!({ "kind": "pictures", "base_url": router_like, "list_only": true })).await;
    assert_eq!(v["ok"], true, "{v}");
    let mut got: Vec<&str> = v["models"].as_array().unwrap().iter().map(|m| m.as_str().unwrap()).collect();
    got.sort();
    assert_eq!(got, ["paint-1", "paint-2"], "{v}");
    let (_, v) = test(json!({ "base_url": router_like, "list_only": true })).await;
    assert_eq!(v["ok"], false, "the text list is read at /models, whatever the preset says about pictures: {v}");
    std::fs::remove_file(&file).unwrap();
    // a picture model is never sent a chat request
    let (_, v) = test(json!({ "kind": "pictures", "base_url": format!("{bare}/v1"), "model": "m" })).await;
    assert_eq!(v["ok"], false, "{v}");
    assert_eq!(chats.load(std::sync::atomic::Ordering::SeqCst), 1, "still one");

    let (st, v) = test(json!({ "kind": "video" })).await;
    assert_eq!((st, code(&v)), (StatusCode::BAD_REQUEST, Some("bad_request")), "{v}");
}

/// A provider like OpenRouter: its model lists answer without a key, `GET /v1/key` answers 200
/// to the key `good-key` only, `/flaky/v1/key` answers 500, and `POST /v1/images` makes a
/// picture for `good-key`. Every `Authorization` header is kept, by path.
async fn fake_provider() -> (String, Arc<std::sync::Mutex<Vec<(String, Option<String>)>>>) {
    use axum::routing::{get, post};
    let seen: Arc<std::sync::Mutex<Vec<(String, Option<String>)>>> = Arc::default();
    let log = |seen: &Arc<std::sync::Mutex<Vec<(String, Option<String>)>>>, path: &str, h: &HeaderMap| {
        seen.lock().unwrap().push((path.to_string(), h.get("authorization").and_then(|v| v.to_str().ok()).map(str::to_string)));
        h.get("authorization").and_then(|v| v.to_str().ok()) == Some("Bearer good-key")
    };
    let (a, b, c, d, e) = (seen.clone(), seen.clone(), seen.clone(), seen.clone(), seen.clone());
    let picture = {
        let mut out = Cursor::new(vec![]);
        image::RgbImage::from_pixel(64, 48, image::Rgb([200, 120, 40])).write_to(&mut out, image::ImageFormat::Png).unwrap();
        base64::engine::general_purpose::STANDARD.encode(out.into_inner())
    };
    let app = Router::new()
        .route("/v1/models", get(move |h: HeaderMap| async move {
            log(&a, "/v1/models", &h);
            axum::Json(json!({ "data": [{ "id": "small" }] }))
        }))
        .route("/v1/images/models", get(move |h: HeaderMap| async move {
            log(&b, "/v1/images/models", &h);
            axum::Json(json!({ "data": [{ "id": "paint" }] }))
        }))
        .route("/v1/key", get(move |h: HeaderMap| async move {
            if log(&c, "/v1/key", &h) { (StatusCode::OK, axum::Json(json!({ "data": {} }))) } else { (StatusCode::UNAUTHORIZED, axum::Json(json!({ "error": "no" }))) }
        }))
        .route("/flaky/v1/models", get(|| async { axum::Json(json!({ "data": [{ "id": "small" }] })) }))
        .route("/v1/chat/completions", post(|axum::Json(body): axum::Json<Value>| async move { fake_chat(&body) }))
        .route("/flaky/v1/chat/completions", post(|axum::Json(body): axum::Json<Value>| async move { fake_chat(&body) }))
        .route("/flaky/v1/key", get(move |h: HeaderMap| async move {
            log(&d, "/flaky/v1/key", &h);
            StatusCode::INTERNAL_SERVER_ERROR
        }))
        .route("/v1/images", post(move |h: HeaderMap| {
            let (e, picture) = (e.clone(), picture.clone());
            async move {
                if log(&e, "/v1/images", &h) {
                    (StatusCode::OK, axum::Json(json!({ "data": [{ "b64_json": picture }] })))
                } else {
                    (StatusCode::UNAUTHORIZED, axum::Json(json!({ "error": { "message": "No auth credentials found" } })))
                }
            }
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), seen)
}

/// The provider file of `s` with the fake provider at `base` (key check `key`) and a flaky one.
fn provider_file(s: &Server, base: &str) {
    std::fs::write(
        s.data().join("ai-providers.toml"),
        format!(
            "[[provider]]\nid = \"router\"\nname = \"Router\"\nbase_url = \"{base}/v1\"\npictures = true\npicture_path = \"images\"\npicture_models_path = \"images/models\"\nkey_check_path = \"key\"\n\n\
             [[provider]]\nid = \"flaky\"\nname = \"Flaky\"\nbase_url = \"{base}/flaky/v1\"\nkey_check_path = \"key\"\n"
        ),
    )
    .unwrap();
}

fn notes(v: &Value) -> Vec<String> {
    v["notes"].as_array().map(|a| a.iter().map(|n| n.as_str().unwrap().to_string()).collect()).unwrap_or_default()
}

fn check<'a>(v: &'a Value, id: &str) -> &'a Value {
    v["checks"].as_array().unwrap().iter().find(|c| c["id"] == id).unwrap_or_else(|| panic!("no check {id}: {v}"))
}

#[tokio::test]
async fn the_endpoint_test_checks_the_key_where_the_provider_can_tell() {
    let s = Server::new(&[], json!({})).await;
    let (p, seen) = fake_provider().await;
    provider_file(&s, &p);
    let test = |body: Value| as_user(&s.app, &s.admin, "POST", "/api/settings/test/ai", body);

    // the model list answers without a key; the key check tells
    let (st, v) = test(json!({ "base_url": format!("{p}/v1"), "model": "small", "api_key": "good-key" })).await;
    assert_eq!((st, &v["ok"]), (StatusCode::OK, &json!(true)), "{v}");
    assert_eq!((&check(&v, "key")["ok"], &check(&v, "key")["message"]), (&json!(true), &json!("Router accepts the key")), "{v}");
    assert_eq!(notes(&v), ["No model for pictures is set, so drafts from pictures and video are off."], "only that no vision model was named: {v}");
    let (_, v) = test(json!({ "base_url": format!("{p}/v1"), "model": "small", "api_key": "wrong-key-SECRET" })).await;
    assert_eq!((&v["ok"], &check(&v, "endpoint")["ok"], &check(&v, "key")["ok"]), (&json!(false), &json!(true), &json!(false)), "{v}");
    assert_eq!(v["summary"], "Router answered 401: it does not accept this key");
    assert!(!v.to_string().contains("wrong-key-SECRET"));
    let asked = seen.lock().unwrap().len();
    let (_, v) = test(json!({ "base_url": format!("{p}/v1"), "model": "small" })).await;
    assert_eq!((&v["ok"], &v["summary"]), (&json!(false), &json!("no key is set for this endpoint, and Router needs one")), "{v}");
    assert!(!seen.lock().unwrap()[asked..].iter().any(|(path, _)| path == "/v1/key"), "without a key the key check is not asked");
    // the key check address is out of order: not checked, not failed
    let (_, v) = test(json!({ "base_url": format!("{p}/flaky/v1"), "model": "small", "api_key": "good-key" })).await;
    assert_eq!(v["ok"], true, "{v}");
    assert!(v["checks"].as_array().unwrap().iter().all(|c| c["id"] != "key"), "{v}");
    assert_eq!(notes(&v), ["the key was not checked: Flaky answered 500 when asked about it", "No model for pictures is set, so drafts from pictures and video are off."]);
    // only the list: no key check
    let asked = seen.lock().unwrap().len();
    let (_, v) = test(json!({ "base_url": format!("{p}/v1"), "list_only": true })).await;
    assert_eq!((&v["ok"], v["checks"].as_array().unwrap().len()), (&json!(true), 1), "{v}");
    assert!(!seen.lock().unwrap()[asked..].iter().any(|(path, _)| path == "/v1/key"));

    // the picture endpoint of the same provider: its own list, and the key check too
    let (_, v) = test(json!({ "kind": "pictures", "base_url": format!("{p}/v1"), "model": "paint", "api_key": "good-key" })).await;
    assert_eq!((&v["ok"], &check(&v, "model")["ok"], &check(&v, "key")["ok"]), (&json!(true), &json!(true), &json!(true)), "{v}");
    assert!(notes(&v).is_empty(), "{v}");
    let (_, v) = test(json!({ "kind": "pictures", "base_url": format!("{p}/v1"), "model": "paint" })).await;
    assert_eq!((&v["ok"], &check(&v, "key")["ok"]), (&json!(false), &json!(false)), "the picture list answers without a key, the test does not pass: {v}");
    // a picture endpoint whose key cannot be checked says so
    let plain = fake_ai().await;
    let (_, v) = test(json!({ "kind": "pictures", "base_url": format!("{plain}/v1"), "model": "small", "api_key": "good-key" })).await;
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(notes(&v), ["the key was not checked for certain: a provider can list its models without a key, and this test does not make a picture"]);
    // ... a text endpoint has no such note: its test asks the model itself
    let (_, v) = test(json!({ "base_url": format!("{plain}/v1"), "model": "small", "api_key": "good-key" })).await;
    assert_eq!(notes(&v), ["No model for pictures is set, so drafts from pictures and video are off."], "{v}");
}

/// Ask for a picture of a draft and follow the job to its end.
async fn picture(s: &Server) -> Value {
    let (st, v) = as_user(&s.app, &s.admin, "POST", "/api/images/generate", json!({ "draft": { "title": "Toast" } })).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{v}");
    let job = v["job"].as_str().unwrap().to_string();
    loop {
        let (st, v) = as_user(&s.app, &s.admin, "GET", &format!("/api/images/generate/{job}?wait=20"), Value::Null).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        if v["state"] != "running" {
            return v;
        }
    }
}

/// The `Authorization` headers of the picture requests since `from`.
fn picture_auth(seen: &std::sync::Mutex<Vec<(String, Option<String>)>>, from: usize) -> Vec<Option<String>> {
    seen.lock().unwrap()[from..].iter().filter(|(path, _)| path == "/v1/images").map(|(_, a)| a.clone()).collect()
}

#[tokio::test]
async fn the_picture_endpoint_at_the_text_address_uses_the_text_key_also_after_a_change() {
    let s = Server::new(&[], json!({})).await;
    let (p, seen) = fake_provider().await;
    provider_file(&s, &p);
    let test = |body: Value| as_user(&s.app, &s.admin, "POST", "/api/settings/test/ai", body);
    // the text endpoint with the key, the picture endpoint at the same address without one
    s.change(json!({ "set": { "ai.enabled": true, "ai.base_url": format!("{p}/v1"), "ai.model": "small",
                              "ai.picture_gen.base_url": format!("{p}/v1/"), "ai.picture_gen.model": "paint" },
                     "secrets": { "ai.api_key": "good-key" } })).await;
    let v = s.get().await;
    assert_eq!(field(&v, "ai", "ai.picture_gen.api_key")["set"], false, "the picture key is not set, and is not said to be");
    assert!(!v.to_string().contains("good-key"));

    let n = seen.lock().unwrap().len();
    let v = picture(&s).await;
    assert_eq!(v["state"], "done", "{v}");
    assert_eq!(picture_auth(&seen, n), [Some("Bearer good-key".to_string())]);
    // the test of the picture endpoint sends it too, and says so
    let (_, v) = test(json!({ "kind": "pictures" })).await;
    assert_eq!((&v["ok"], &check(&v, "key")["ok"]), (&json!(true), &json!(true)), "{v}");
    assert_eq!(notes(&v), ["no key is set for the picture endpoint, so the key of the AI endpoint above is used: the address is the same"]);
    // ... also with the address typed in the form
    let (_, v) = test(json!({ "kind": "pictures", "base_url": format!("{p}/v1"), "model": "paint" })).await;
    assert_eq!(v["ok"], true, "{v}");
    // ... and a key typed in the form wins
    let (_, v) = test(json!({ "kind": "pictures", "base_url": format!("{p}/v1"), "model": "paint", "api_key": "typed-key" })).await;
    assert_eq!(v["ok"], false, "{v}");
    assert!(notes(&v).is_empty(), "{v}");

    // the text key changes: the next picture uses the new one, without a restart
    s.change(json!({ "secrets": { "ai.api_key": "newer-key" } })).await;
    let n = seen.lock().unwrap().len();
    let v = picture(&s).await;
    assert_eq!((&v["state"], &v["error"]["code"], &v["error"]["status"]), (&json!("failed"), &json!("picture_key_refused"), &json!(502)), "{v}");
    assert_eq!(picture_auth(&seen, n), [Some("Bearer newer-key".to_string())]);
    s.change(json!({ "secrets": { "ai.api_key": "good-key" } })).await;

    // a picture key of its own wins
    s.change(json!({ "secrets": { "ai.picture_gen.api_key": "picture-key" } })).await;
    let n = seen.lock().unwrap().len();
    picture(&s).await;
    assert_eq!(picture_auth(&seen, n), [Some("Bearer picture-key".to_string())]);
    s.change(json!({ "secrets": { "ai.picture_gen.api_key": null } })).await;

    // the text endpoint moves elsewhere (the picture address only as its fallback): no key is sent
    let (other, other_seen) = fake_provider().await;
    s.change(json!({ "set": { "ai.base_url": format!("{other}/v1"), "ai.base_url_fallback": format!("{p}/v1") } })).await;
    let n = seen.lock().unwrap().len();
    let v = picture(&s).await;
    assert_eq!(v["error"]["code"], "picture_key_refused", "{v}");
    assert_eq!(picture_auth(&seen, n), [None]);
    let (_, v) = test(json!({ "kind": "pictures" })).await;
    assert_eq!((&v["ok"], &v["summary"]), (&json!(false), &json!("no key is set for this endpoint, and Router needs one")), "{v}");
    assert!(notes(&v).is_empty(), "{v}");
    let sent: Vec<_> = seen.lock().unwrap()[n..].iter().filter(|(_, a)| a.is_some()).cloned().collect();
    assert!(sent.is_empty(), "the text key never went to the picture address: {sent:?}");
    assert!(other_seen.lock().unwrap().iter().all(|(path, _)| path != "/v1/images"));
}

async fn mcp(app: &Router, token: &str, origin: Option<&str>, method: &str) -> (StatusCode, Value) {
    let mut headers = vec![("accept", "application/json, text/event-stream"), ("host", "localhost")];
    let bearer = format!("Bearer {token}");
    headers.push(("authorization", &bearer));
    if let Some(o) = origin {
        headers.push(("origin", o));
    }
    let (s, _, v) = call(app, "POST", "/mcp", &headers, json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": {} })).await;
    let v = match &v {
        // a server-sent event: the JSON is in its data line
        Value::String(text) => text.lines().filter_map(|l| l.strip_prefix("data:")).find_map(|l| serde_json::from_str(l.trim()).ok()).unwrap_or(v.clone()),
        _ => v,
    };
    (s, v)
}

fn tools(v: &Value) -> Vec<&str> {
    v["result"]["tools"].as_array().unwrap_or_else(|| panic!("no tool list: {v}")).iter().map(|t| t["name"].as_str().unwrap()).collect()
}

#[tokio::test]
async fn the_mcp_mode_and_its_allowed_origins_apply_with_the_next_request() {
    let s = Server::new(&[], json!({})).await;
    let token_file = s.data().join("secrets/mcp-token");
    assert!(!token_file.exists(), "MCP is off after setup: no token");
    assert_eq!(s.me(&s.admin).await["mcp"], json!({ "mode": "off", "token": false, "connect": false, "oidc": false }));

    // read-only: a token is generated, and the read tools are offered
    let v = s.change(json!({ "set": { "mcp.mode": "read-only" } })).await;
    assert_eq!((&v["mcp_token_generated"], &v["state"]["mcp"]), (&json!(true), &json!({ "mode": "read-only", "token_set": true, "token_fixed": false, "oidc": {
        "enabled": false, "issuer": null, "resource": null, "audience": [], "scope_read": null, "scope_write": null, "scopes_advertised": [],
        "groups_claim": null, "group_read": "simmer-reader", "group_write": "simmer-writer", "username_claim": null, "allowed_clients": [],
        "require_at_jwt": false, "require_https": true, "allow_insecure_provider": false, "shared_token": true,
        "provider": null, "providers": simmer::oidc::OidcSettings::default().state_json(simmer::features::McpMode::ReadOnly)["providers"].clone(),
    } })));
    let token = std::fs::read_to_string(&token_file).unwrap().trim().to_string();
    assert_eq!(mode(&token_file), 0o600);
    assert!(!v.to_string().contains(&token), "the token is shown in the connection dialog, not here");
    let (st, list) = mcp(&s.app, &token, None, "tools/list").await;
    assert_eq!(st, 200, "{list}");
    assert!(tools(&list).contains(&"recipes_search") && !tools(&list).contains(&"recipes_create"), "{:?}", tools(&list));
    assert_eq!(s.me(&s.admin).await["mcp"]["mode"], "read-only");

    // read-write: the same token, more tools, no new token
    let v = s.change(json!({ "set": { "mcp.mode": "read-write" } })).await;
    assert_eq!(v["mcp_token_generated"], false);
    assert!(tools(&mcp(&s.app, &token, None, "tools/list").await.1).contains(&"recipes_create"));

    // a browser on another site is refused until its origin is allowed
    let (st, v) = mcp(&s.app, &token, Some("https://inspector.example"), "tools/list").await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{v}");
    s.change(json!({ "set": { "mcp.allowed_origins": ["https://inspector.example"] } })).await;
    assert_eq!(mcp(&s.app, &token, Some("https://inspector.example"), "tools/list").await.0, 200);
    assert_eq!(mcp(&s.app, &token, Some("https://elsewhere.example"), "tools/list").await.0, StatusCode::FORBIDDEN);

    // off again: the token still names the caller, and the answer says MCP is off
    s.change(json!({ "set": { "mcp.mode": "off" } })).await;
    let (st, v) = mcp(&s.app, &token, None, "tools/list").await;
    assert_eq!((st, code(&v)), (StatusCode::FORBIDDEN, Some("mcp_off")), "{v}");
    assert!(s.config_lines().contains(&"allowed_origins = [\"https://inspector.example\"]".to_string()), "{:?}", s.config_lines());
}

#[tokio::test]
async fn ldap_and_the_local_accounts_switch_apply_with_the_next_login() {
    let s = Server::new(&[], json!({})).await;
    s.ldap.add_user("alice", "alice-pw");
    s.ldap.add_user("simmer", "service-pw-SECRET");
    s.ldap.add_member("cn=chefs,ou=groups,dc=example,dc=org", "alice");
    assert_eq!(login(&s.app, "alice", "alice-pw").await.unwrap_err().0, StatusCode::UNAUTHORIZED, "no LDAP yet");
    assert_eq!(s.get().await["state"]["ldap"], json!({ "method": "off" }));

    // the simple method
    let v = s.change(json!({ "set": { "auth.ldap.url": "ldap://ldap.example.org", "auth.ldap.name_pattern": "uid={name},ou=users,dc=example,dc=org" } })).await;
    assert_eq!((&v["state"]["ldap"]["method"], &v["state"]["login"]), (&json!("simple"), &json!({ "local": true, "ldap": true })));
    let alice = login(&s.app, "alice", "alice-pw").await.expect("alice logs in through LDAP");
    let me = s.me(&alice).await;
    assert_eq!((&me["uid"], &me["admin"], &me["local"]), (&json!("alice"), &json!(false), &json!(false)));
    assert_eq!(s.me(&vec![]).await["login"], json!({ "local": true, "ldap": true }));
    // the administrator's session is still good
    assert_eq!(s.me(&s.admin).await["admin"], true);

    // local accounts off would leave no administrator: the simple method has none
    let (st, v) = s.put(json!({ "set": { "auth.local.enabled": false } })).await;
    assert_eq!((st, code(&v)), (StatusCode::UNPROCESSABLE_ENTITY, Some("would_lock_out")), "{v}");
    assert_eq!(v["error"]["setting"], "auth.local.enabled", "the setting whose change locks out: {v}");
    assert_eq!(s.me(&vec![]).await["login"]["local"], true, "nothing changed");
    // two settings that together leave no login: both are named, in the order of the groups
    let (st, v) = s.put(json!({ "set": { "auth.local.enabled": false, "access.preset": "private" }, "unset": ["auth.ldap.name_pattern"] })).await;
    assert_eq!((st, code(&v)), (StatusCode::UNPROCESSABLE_ENTITY, Some("would_lock_out")), "{v}");
    assert_eq!((&v["error"]["settings"], &v["error"]["setting"]), (&json!(["auth.ldap.name_pattern", "auth.local.enabled"]), &Value::Null), "{v}");

    // the advanced method with an administrators' group: alice becomes an administrator on
    // her next request (the open session is checked again with the new settings)
    let v = s
        .change(json!({
            "set": { "auth.ldap.bind_dn": "uid=simmer,ou=users,dc=example,dc=org", "auth.ldap.user_base": "ou=users,dc=example,dc=org", "auth.ldap.admin_group": "cn=chefs,ou=groups,dc=example,dc=org" },
            "unset": ["auth.ldap.name_pattern"],
            "secrets": { "auth.ldap.bind_password": "service-pw-SECRET" },
        }))
        .await;
    assert_eq!(v["state"]["ldap"]["method"], "advanced");
    assert!(!v.to_string().contains("service-pw-SECRET") && !s.config_text().contains("service-pw-SECRET"));
    assert_eq!(mode(&s.data().join("secrets/ldap-bind-password")), 0o600);
    assert_eq!(s.me(&alice).await["admin"], true, "the session follows the new settings");
    assert_eq!(as_user(&s.app, &alice, "GET", "/api/settings", Value::Null).await.0, 200, "an LDAP administrator reaches the settings");

    // the LDAP Test call with the saved settings, as an administrator
    let (st, v) = as_user(&s.app, &s.admin, "POST", "/api/settings/test/ldap", json!({ "name": "alice" })).await;
    assert_eq!((st, &v["ok"], &v["admin"]), (StatusCode::OK, &json!(true), &json!(true)), "{v}");

    // now local accounts can go: an LDAP administrator is left
    let v = s.change(json!({ "set": { "auth.local.enabled": false } })).await;
    assert_eq!(v["state"]["login"], json!({ "local": false, "ldap": true }));
    assert_eq!(login(&s.app, "admin", PASSWORD).await.unwrap_err().0, StatusCode::UNAUTHORIZED, "the local account no longer logs in");
    // ... and LDAP off would leave no login at all
    let (st, v) = as_user(&s.app, &alice, "PUT", "/api/settings", json!({ "unset": ["auth.ldap.url"] })).await;
    assert_eq!((st, code(&v), &v["error"]["setting"]), (StatusCode::UNPROCESSABLE_ENTITY, Some("would_lock_out"), &json!("auth.ldap.url")), "{v}");
    // back on
    let (st, v) = as_user(&s.app, &alice, "PUT", "/api/settings", json!({ "unset": ["auth.local.enabled"] })).await;
    assert_eq!(st, 200, "{v}");
    login(&s.app, "admin", PASSWORD).await.expect("the local administrator logs in again");
}

#[tokio::test]
async fn the_reach_settings_apply_with_the_next_request() {
    let s = Server::new(&[], json!({})).await;
    let host = |h: &'static str| {
        let mut who = s.admin.clone();
        who.push(("host".into(), h.into()));
        who.push(("origin".into(), format!("https://{h}")));
        who
    };
    let https = json!({ "set": { "server.public_origin": "https://recipes.example.org", "server.cookie_secure": true } });

    // from an address the server would stop answering to: refused, or the administrator
    // would be cut off by their own change
    let (st, v) = as_user(&s.app, &host("192.168.1.20:8080"), "PUT", "/api/settings", https.clone()).await;
    assert_eq!((st, code(&v)), (StatusCode::UNPROCESSABLE_ENTITY, Some("would_lock_out")), "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("192.168.1.20:8080"));
    assert_eq!(v["error"]["setting"], "server.public_origin", "of the two settings sent, the one that locks out: {v}");
    assert_eq!(s.get().await["state"]["reach"], json!({ "mode": "http", "public_origin": null }));

    // from the public address itself
    let (st, v) = as_user(&s.app, &host("recipes.example.org"), "PUT", "/api/settings", https).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["state"]["reach"], json!({ "mode": "https_proxy", "public_origin": "https://recipes.example.org" }));
    // the Host check is on with the next request
    let (st, _, v) = call(&s.app, "GET", "/api/recipes", &[("host", "evil.example")], Value::Null).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{v}");
    let (st, _, _) = call(&s.app, "GET", "/api/recipes", &[("host", "recipes.example.org")], Value::Null).await;
    assert_eq!(st, 200);
    // the cookie of the next login is marked Secure
    let (st, h, _) = call(&s.app, "POST", "/api/login", &[("host", "recipes.example.org"), ("origin", "https://recipes.example.org")], json!({ "uid": "admin", "password": PASSWORD })).await;
    assert_eq!(st, 200);
    assert!(h.get("set-cookie").unwrap().to_str().unwrap().contains("Secure"));

    // one more host name, and logins over HTTPS only (which needs the proxy to be trusted)
    let (st, v) = as_user(&s.app, &host("recipes.example.org"), "PUT", "/api/settings", json!({ "set": { "server.allowed_hosts": ["recipes.lan"], "server.trusted_proxies": ["172.18.0.2"], "server.require_https_login": true } })).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(call(&s.app, "GET", "/api/recipes", &[("host", "recipes.lan")], Value::Null).await.0, 200);
    let (st, _, v) = call(&s.app, "POST", "/api/login", &[("host", "recipes.example.org"), ("origin", "https://recipes.example.org")], json!({ "uid": "admin", "password": PASSWORD })).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "not through the HTTPS proxy: {v}");
    assert_eq!(
        s.config_lines()[..7],
        ["version = 1", "[server]", "public_origin = \"https://recipes.example.org\"", "cookie_secure = true", "trusted_proxies = [\"172.18.0.2\"]", "require_https_login = true", "allowed_hosts = [\"recipes.lan\"]"],
        "{:?}",
        s.config_lines()
    );
}

// ----- changes that are refused -----------------------------------------------------------------

#[tokio::test]
async fn a_change_that_is_not_allowed_or_not_valid_changes_nothing() {
    let s = Server::new(&[], json!({})).await;
    let before = (s.config_text(), s.get().await["generation"].clone());
    let cases = [
        // chosen at setup only
        (json!({ "secrets": { "database.url": "postgres://u:pw-SECRET@db/simmer" } }), StatusCode::CONFLICT, "setting_locked"),
        (json!({ "set": { "storage.repo_url": "ssh://git@git.example.org/me/recipes.git" } }), StatusCode::CONFLICT, "setting_locked"),
        (json!({ "unset": ["storage.repo_branch"] }), StatusCode::CONFLICT, "setting_locked"),
        // changed in the file by hand, with a restart
        (json!({ "set": { "server.bind": "0.0.0.0:9000" } }), StatusCode::CONFLICT, "setting_not_editable"),
        (json!({ "set": { "ai.timeout_secs": 5 } }), StatusCode::CONFLICT, "setting_not_editable"),
        (json!({ "secrets": { "auth.session_secret": "a-new-session-secret-of-some-length" } }), StatusCode::CONFLICT, "setting_not_editable"),
        // not a change
        (json!({}), StatusCode::BAD_REQUEST, "bad_request"),
        (json!({ "set": { "access.everything": "anyone" } }), StatusCode::BAD_REQUEST, "unknown_setting"),
        (json!({ "set": { "DATABASE_URL": "x" } }), StatusCode::BAD_REQUEST, "unknown_setting"),
        (json!({ "set": { "ai.enabled": "true" } }), StatusCode::BAD_REQUEST, "invalid_value"),
        (json!({ "set": { "server.trusted_proxies": "127.0.0.1" } }), StatusCode::BAD_REQUEST, "invalid_value"),
        (json!({ "set": { "ai.api_key": "sk-in-set-SECRET" } }), StatusCode::BAD_REQUEST, "invalid_value"),
        (json!({ "secrets": { "ai.model": "small" } }), StatusCode::BAD_REQUEST, "invalid_value"),
        // each setting fine, the whole not: the loader's own checks
        (json!({ "set": { "access.preset": "open-house" } }), StatusCode::UNPROCESSABLE_ENTITY, "invalid_settings"),
        (json!({ "set": { "server.require_https_login": true } }), StatusCode::UNPROCESSABLE_ENTITY, "invalid_settings"),
        (json!({ "set": { "server.cookie_secure": true, "access.preset": "kiosk" } }), StatusCode::UNPROCESSABLE_ENTITY, "invalid_settings"),
        (json!({ "set": { "mcp.mode": "sometimes", "access.preset": "kiosk" } }), StatusCode::UNPROCESSABLE_ENTITY, "invalid_settings"),
        (json!({ "set": { "server.public_origin": "recipes.example.org/path" } }), StatusCode::UNPROCESSABLE_ENTITY, "invalid_settings"),
    ];
    for (body, status, want) in cases {
        let (st, v) = s.put(body.clone()).await;
        assert_eq!((st, code(&v)), (status, Some(want)), "{body}: {v}");
        assert!(!v.to_string().contains("SECRET"), "{v}");
    }
    // a body that is not the documented shape: the usual error shape, and which field
    for (body, field) in [(json!({ "settings": { "access.preset": "kiosk" } }), "settings"), (json!({ "set": "access.preset=kiosk" }), "set"), (json!({ "unset": [1] }), "unset[0]")] {
        let (st, v) = s.put(body.clone()).await;
        assert_eq!((st, code(&v), &v["error"]["field"]), (StatusCode::BAD_REQUEST, Some("bad_request"), &json!(field)), "{body}: {v}");
        assert!(v["error"]["message"].as_str().unwrap().contains(field.trim_end_matches("[0]")), "{v}");
    }
    let (st, v) = s.put(json!({ "settings": {} })).await;
    assert_eq!(v["error"]["message"], "the request body has a field that is not known: \"settings\" (the fields are \"set\", \"unset\", \"secrets\")", "{st}");
    let (st, v) = as_user(&s.app, &s.admin, "POST", "/api/settings/test/ai", json!({ "endpoint": "http://127.0.0.1:9/v1" })).await;
    assert_eq!((st, code(&v), &v["error"]["field"]), (StatusCode::BAD_REQUEST, Some("bad_request"), &json!("endpoint")), "{v}");
    let (st, _, v) = call(&s.app, "PUT", "/api/settings", &s.admin.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect::<Vec<_>>(), Value::String("not json".into())).await;
    assert_eq!((st, code(&v)), (StatusCode::BAD_REQUEST, Some("bad_request")), "{v}");
    assert_eq!((s.config_text(), s.get().await["generation"].clone()), before, "nothing was written and nothing was applied");
    assert_eq!(s.get().await["state"]["access"]["preset"], "shared");
    assert!(!std::fs::read_dir(s.data()).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().contains(".tmp")), "no half-written file");
    assert!(!s.data().join("secrets/database-url").exists() && !s.data().join("secrets/ai-api-key").exists());
}

#[tokio::test]
async fn a_setting_that_needs_a_restart_is_reported_until_the_restart() {
    let s = Server::new(&[], json!({})).await;
    // somebody edits the file by hand: the listening address, and a live setting
    let edited = s.config_text().replace("[mcp]", "[server]\nbind = \"127.0.0.1:9999\"\n\n[access]\nnote = \"admin\"\n\n[mcp]");
    std::fs::write(s.data().join("config.toml"), &edited).unwrap();
    let v = s.get().await;
    assert_eq!(v["restart_pending"], json!(["server.bind"]), "only what needs a restart is pending");
    let bind = &v["other"]["server.bind"];
    assert_eq!((&bind["value"], &bind["source"], &bind["restart_pending"], &bind["applies"]), (&json!("127.0.0.1:9999"), &json!("file"), &json!(true), &json!("restart")));
    assert_eq!(v["state"]["access"]["levels"]["note"], "user", "the running server has not read the file again");

    // the next change through the API keeps what was written by hand, and applies the live part of it
    let v = s.change(json!({ "set": { "access.remove": "admin" } })).await;
    assert_eq!(v["restart_pending"], json!(["server.bind"]));
    assert_eq!((&v["state"]["access"]["levels"]["note"], &v["state"]["access"]["levels"]["remove"]), (&json!("admin"), &json!("admin")));
    assert!(s.config_lines().contains(&"bind = \"127.0.0.1:9999\"".to_string()), "{:?}", s.config_lines());

    // a config file that is broken by hand: the API says so and changes nothing
    std::fs::write(s.data().join("config.toml"), "version = 1\n[access]\npreset = \n").unwrap();
    let (st, v) = s.put(json!({ "set": { "access.preset": "kiosk" } })).await;
    assert_eq!((st, code(&v)), (StatusCode::INTERNAL_SERVER_ERROR, Some("config_unreadable")), "{v}");
    assert_eq!(as_user(&s.app, &s.admin, "GET", "/api/settings", Value::Null).await.0, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(s.anon("GET", "/api/recipes").await.0, 200, "the server itself keeps running with what it has");
}

#[tokio::test]
async fn the_test_calls_of_a_running_server_use_what_it_runs_with() {
    let s = Server::new(&[], json!({})).await;
    let s = &s;
    let test = |name: &'static str, body: Value| async move { as_user(&s.app, &s.admin, "POST", &format!("/api/settings/test/{name}"), body).await };
    // the database and the store in use
    let (st, v) = test("database", json!({})).await;
    assert_eq!((st, &v["ok"], &v["backend"], &v["simmer_index"], &v["recipes"]), (StatusCode::OK, &json!(true), &json!("sqlite"), &json!(true), &json!(0)), "{v}");
    let (st, v) = test("store", json!({})).await;
    assert_eq!((st, &v["ok"], &v["kind"], &v["branches"]), (StatusCode::OK, &json!(true), &json!("local"), &json!(["main"])), "{v}");
    // other values, not saved by the test
    let before = s.config_text();
    let (_, v) = test("database", json!({ "kind": "postgres", "url": "postgres://simmer:pw-SECRET@127.0.0.1:1/x" })).await;
    assert_eq!(v["ok"], false);
    assert!(!v.to_string().contains("pw-SECRET"));
    let (st, v) = test("ai", json!({})).await;
    assert_eq!((st, code(&v)), (StatusCode::BAD_REQUEST, Some("bad_request")), "no endpoint is saved: {v}");
    let (st, v) = test("ldap", json!({ "name": "alice" })).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "no LDAP server is saved: {v}");
    assert_eq!(s.config_text(), before);
}

// ----- what a refusal and a save say -------------------------------------------------------------

/// No name of a variable (`PUBLIC_ORIGIN`, `ACCESS_ADD`) in a text for the screen: there a
/// setting is known by its key.
fn names_no_variable(text: &str) -> bool {
    !simmer::config::settings::SETTINGS.iter().filter(|s| s.name.contains('_')).any(|s| text.contains(s.name))
}

#[tokio::test]
async fn settings_that_are_not_valid_are_refused_with_the_setting_named_by_its_key() {
    let s = Server::new(&[], json!({})).await;
    let cases = [
        (json!({ "set": { "access.add": "everyone" } }), json!("access.add"), Value::Null),
        (json!({ "set": { "access.preset": "open-house" } }), json!("access.preset"), Value::Null),
        (json!({ "set": { "access.admin": "anyone" } }), json!("access.admin"), Value::Null),
        (json!({ "set": { "mcp.mode": "sometimes", "access.preset": "kiosk" } }), json!("mcp.mode"), Value::Null),
        (json!({ "set": { "server.public_origin": "recipes.example.org/path" } }), json!("server.public_origin"), Value::Null),
        (json!({ "set": { "mcp.allowed_origins": ["claude.ai"] } }), json!("mcp.allowed_origins"), Value::Null),
        (json!({ "set": { "server.trusted_proxies": ["the-proxy"] } }), json!("server.trusted_proxies"), Value::Null),
        (json!({ "set": { "auth.ldap.admin_group": "chefs" } }), json!("auth.ldap.admin_group"), Value::Null),
        (json!({ "set": { "auth.ldap.name_pattern": "uid=alice" } }), json!("auth.ldap.name_pattern"), Value::Null),
        // two settings that do not fit together: both are named
        (json!({ "set": { "server.cookie_secure": true } }), Value::Null, json!(["server.cookie_secure", "server.public_origin"])),
        (json!({ "set": { "server.require_https_login": true } }), Value::Null, json!(["server.require_https_login", "server.trusted_proxies"])),
    ];
    for (body, setting, settings) in cases {
        let (st, v) = s.put(body.clone()).await;
        assert_eq!((st, code(&v)), (StatusCode::UNPROCESSABLE_ENTITY, Some("invalid_settings")), "{body}: {v}");
        assert_eq!((&v["error"]["setting"], &v["error"]["settings"]), (&setting, &settings), "{body}: {v}");
        let message = v["error"]["message"].as_str().unwrap();
        assert!(names_no_variable(message), "{body}: the message names a variable: {message}");
        let named = if setting.is_null() { settings[0].as_str().unwrap() } else { setting.as_str().unwrap() };
        assert!(message.contains(named), "{body}: the message names the key: {message}");
    }
    let (_, v) = s.put(json!({ "set": { "access.add": "everyone" } })).await;
    assert_eq!(v["error"]["message"], "these settings are not valid: access.add = \"everyone\" is not an access level (use anyone, user, admin or off)");
}

#[tokio::test]
async fn a_save_lists_what_changed_in_the_order_of_the_groups_and_its_notes_in_plain_words() {
    let s = Server::new(&[], json!({})).await;
    let v = s
        .change(json!({
            "set": { "mcp.mode": "read-only", "auth.recheck_secs": 120, "ai.model": "small", "access.preset": "kiosk", "access.add": "anyone", "server.allowed_hosts": ["recipes.lan"], "ai.base_url": "http://127.0.0.1:9/v1" },
            "secrets": { "ai.api_key": "sk-SECRET" },
        }))
        .await;
    // as GET /api/settings lists them: reach, access, ai, mcp, ldap, and each group in its own order
    assert_eq!(v["changed"], json!(["server.allowed_hosts", "access.preset", "access.add", "ai.base_url", "ai.model", "ai.api_key", "mcp.mode", "auth.recheck_secs"]));
    let order: Vec<String> = v["groups"].as_object().unwrap().values().flat_map(|g| g["fields"].as_object().unwrap().keys().cloned().collect::<Vec<_>>()).collect();
    let at = |k: &Value| order.iter().position(|o| o == k.as_str().unwrap()).unwrap();
    assert!(v["changed"].as_array().unwrap().windows(2).all(|w| at(&w[0]) < at(&w[1])), "{}", v["changed"]);

    // the notes: plain words, the settings by key
    let notes: Vec<&str> = v["warnings"].as_array().unwrap().iter().map(|w| w.as_str().unwrap()).collect();
    assert!(notes.iter().any(|n| n.contains("People who are not logged in may change recipes (access.add = anyone)")), "{notes:?}");
    assert!(notes.iter().any(|n| n.contains("server.require_https_login is off")), "{notes:?}");
    assert!(notes.iter().any(|n| n.contains("server.public_origin is not set")), "{notes:?}");
    for n in &notes {
        assert!(names_no_variable(n), "a note names a variable: {n}");
        for jargon in ["cookie-authenticated", "CSRF", "SameSite", "DNS rebinding", "docs/"] {
            assert!(!n.contains(jargon), "{jargon} in a note: {n}");
        }
    }
    // and the descriptions of the settings the screens show
    for (_, g) in s.get().await["groups"].as_object().unwrap() {
        for (key, f) in g["fields"].as_object().unwrap() {
            let help = f["help"].as_str().unwrap();
            for jargon in ["cookie-authenticated", "CSRF", "SameSite", "Bearer", "[ai.features]"] {
                assert!(!help.contains(jargon), "{key}: {jargon} in {help}");
            }
            // another setting is named by its whole key, not by the last part of it
            for part in ["public_origin", "trusted_proxies", "allowed_users", "name_pattern", "bind_password", "base_url", "ssh_key", "known_hosts"] {
                let bare = help.match_indices(part).any(|(i, _)| !help[..i].ends_with('.') && !help[..i].ends_with('_'));
                assert!(!bare || key.ends_with(part), "{key}: {part} without its table in {help}");
            }
        }
    }
}

/// Settings that are taken although the feature cannot work as they are: the server treats
/// the feature as off, says so in `state`, and the save carries a note that names what is
/// missing (docs/SETUP_API.md section 7).
#[tokio::test]
async fn a_feature_that_is_on_and_cannot_work_is_saved_with_a_note() {
    let s = Server::new(&[], json!({})).await;
    assert!(!s.get().await.to_string().contains("AI is switched on"), "AI off at setup: nothing to say");
    // AI on, no endpoint
    let v = s.change(json!({ "set": { "ai.enabled": true } })).await;
    assert_eq!(v["state"]["ai"], json!({ "enabled": true, "configured": false, "features": { "ask": false, "smart_scale": false, "drafts": false, "picture_gen": false, "shopping": false, "plan_suggest": false } }));
    let notes = v["warnings"].to_string();
    assert!(notes.contains("AI is switched on (ai.enabled), but ai.base_url and ai.model are not set: the AI features stay off"), "{notes}");
    // an endpoint and no model
    let v = s.change(json!({ "set": { "ai.base_url": "http://127.0.0.1:9/v1" } })).await;
    assert!(v["warnings"].to_string().contains("AI is switched on (ai.enabled), but ai.model is not set"), "{}", v["warnings"]);
    // nothing about AI in the request, and AI still cannot work: the note stays, the endpoint is in the file
    let v = s.change(json!({ "set": { "access.remove": "admin" } })).await;
    assert!(v["warnings"].to_string().contains("but ai.model is not set"), "{}", v["warnings"]);
    // complete: the note is gone
    let v = s.change(json!({ "set": { "ai.model": "small" } })).await;
    assert_eq!(v["state"]["ai"]["configured"], true);
    assert!(!v["warnings"].to_string().contains("AI is switched on"), "{}", v["warnings"]);

    // an LDAP address and no method
    let v = s.change(json!({ "set": { "auth.ldap.url": "ldap://ldap.example.org" } })).await;
    assert_eq!((&v["state"]["ldap"]["method"], &v["state"]["login"]["ldap"]), (&json!("off"), &json!(false)));
    let notes = v["warnings"].to_string();
    assert!(notes.contains("LDAP login is off: auth.ldap.url is set, but neither auth.ldap.name_pattern") && notes.contains("auth.ldap.bind_password"), "{notes}");
    let v = s.change(json!({ "set": { "auth.ldap.name_pattern": "uid={name},ou=users,dc=example,dc=org" } })).await;
    assert_eq!(v["state"]["ldap"]["method"], "simple");
    assert!(!v["warnings"].to_string().contains("LDAP login is off"), "{}", v["warnings"]);
}

// ----- the reasoning of recipe drafts -----------------------------------------------------------

#[tokio::test]
async fn draft_reasoning_is_in_the_ai_group_and_changes_live() {
    let s = Server::new(&[], json!({})).await;
    let v = s.get().await;
    let f = field(&v, "ai", "ai.draft_reasoning");
    assert_eq!((&f["value"], &f["source"], &f["applies"], &f["editable"], &f["kind"]), (&json!("default"), &json!("default"), &json!("live"), &json!(true), &json!("text")), "{f}");
    assert!(f["help"].as_str().is_some_and(|h| h.contains("enable_thinking") && h.contains("reasoning_effort")), "{f}");
    let v = s.change(json!({ "set": { "ai.draft_reasoning": "off" } })).await;
    assert_eq!((&v["changed"], &v["restart_pending"]), (&json!(["ai.draft_reasoning"]), &json!([])), "{v}");
    assert!(s.config_lines().iter().any(|l| l == "draft_reasoning = \"off\""), "{:?}", s.config_lines());
    assert_eq!(field(&s.get().await, "ai", "ai.draft_reasoning")["value"], "off");
    // a word it does not take
    let (st, e) = s.put(json!({ "set": { "ai.draft_reasoning": "none" } })).await;
    assert_eq!(st, 422, "{e}");
    assert_eq!(e["error"]["setting"], "ai.draft_reasoning", "{e}");
    assert!(e["error"]["message"].as_str().is_some_and(|m| m.contains("default, off or low")), "{e}");
    // back to the default
    s.change(json!({ "unset": ["ai.draft_reasoning"] })).await;
    assert_eq!(field(&s.get().await, "ai", "ai.draft_reasoning")["value"], "default");
}

/// The setting reaches the running server: the very next draft carries its field, and no
/// longer after it is unset (reading the file and the settings answer would not show that).
#[tokio::test]
async fn draft_reasoning_is_sent_with_the_next_draft() {
    let bodies: Arc<std::sync::Mutex<Vec<Value>>> = Arc::default();
    let b = bodies.clone();
    // an AI endpoint that records what it is sent and finds no recipe
    let ai = Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            b.lock().unwrap().push(body);
            async { axum::Json(json!({ "choices": [{ "message": { "role": "assistant", "content": "{\"recipe\": null}" } }] })) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, ai).await.unwrap() });

    let s = Server::new(&[], json!({})).await;
    s.change(json!({ "set": { "ai.enabled": true, "ai.base_url": format!("http://{addr}/v1"), "ai.model": "small" } })).await;
    // one draft, and the body of its request
    let sent = || async {
        let before = bodies.lock().unwrap().len();
        let (st, v) = as_user(&s.app, &s.admin, "POST", "/api/recipes/draft", json!({ "source": "text", "text": "Pancakes: 2 cups flour, 2 eggs, milk. Whisk and fry." })).await;
        assert_eq!((st, code(&v)), (StatusCode::UNPROCESSABLE_ENTITY, Some("no_recipe_found")), "{v}");
        let all = bodies.lock().unwrap();
        assert_eq!(all.len(), before + 1, "one request for the draft");
        all[before].clone()
    };
    let body = sent().await;
    assert!(body.get("chat_template_kwargs").is_none() && body.get("reasoning_effort").is_none(), "{body}");
    s.change(json!({ "set": { "ai.draft_reasoning": "off" } })).await;
    let body = sent().await;
    assert_eq!(body["chat_template_kwargs"], json!({ "enable_thinking": false }), "{body}");
    s.change(json!({ "set": { "ai.draft_reasoning": "low" } })).await;
    let body = sent().await;
    assert_eq!(body["reasoning_effort"], "low", "{body}");
    assert!(body.get("chat_template_kwargs").is_none(), "{body}");
    s.change(json!({ "unset": ["ai.draft_reasoning"] })).await;
    let body = sent().await;
    assert!(body.get("chat_template_kwargs").is_none() && body.get("reasoning_effort").is_none(), "{body}");
}

// ----- the scheduled yt-dlp check ---------------------------------------------------------------

#[tokio::test]
async fn the_scheduled_yt_dlp_check_is_off_by_default_and_changes_live() {
    let s = Server::new(&[], json!({})).await;
    let v = s.get().await;
    let f = field(&v, "video_tools", "drafts.video_ytdlp_check");
    assert_eq!((&f["value"], &f["source"], &f["applies"], &f["editable"]), (&json!("off"), &json!("default"), &json!("live"), &json!(true)), "{f}");
    let status = |s: &Server| {
        let app = s.app.clone();
        let who = s.admin.clone();
        async move { as_user(&app, &who, "GET", "/api/settings/yt-dlp", Value::Null).await.1 }
    };
    let y = status(&s).await;
    // the serving process schedules; off asks nobody
    assert_eq!((&y["schedule"]["every"], &y["schedule"]["scheduler"], &y["schedule"]["next_at"]), (&json!("off"), &json!(true), &Value::Null), "{y}");

    // weekly, saved from the settings page: in the config file, and in use at once
    let v = s.change(json!({ "set": { "drafts.video_ytdlp_check": "weekly" } })).await;
    assert_eq!(v["changed"], json!(["drafts.video_ytdlp_check"]));
    assert!(s.config_lines().iter().any(|l| l == "video_ytdlp_check = \"weekly\""), "{:?}", s.config_lines());
    assert_eq!(status(&s).await["schedule"]["every"], "weekly");
    assert_eq!(s.get().await["restart_pending"], json!([]), "nothing waits for a restart");
    // a word it does not take
    let (st, e) = s.put(json!({ "set": { "drafts.video_ytdlp_check": "hourly" } })).await;
    assert_eq!(st, 422, "{e}");
    assert_eq!(e["error"]["setting"], "drafts.video_ytdlp_check", "{e}");
    // back to off
    s.change(json!({ "unset": ["drafts.video_ytdlp_check"] })).await;
    assert_eq!(status(&s).await["schedule"]["every"], "off");
}

// ----- shopping lists ----------------------------------------------------------------------------

#[tokio::test]
async fn shopping_lists_are_off_after_setup_unless_ticked_and_switch_live() {
    // setup without the tick box: off, and the group is in the settings, live
    let s = Server::new(&[], json!({})).await;
    let v = s.get().await;
    let f = field(&v, "shopping", "shopping.enabled");
    assert_eq!((&f["value"], &f["source"], &f["applies"], &f["editable"]), (&json!(false), &json!("default"), &json!("live"), &json!(true)), "{f}");
    assert_eq!(field(&v, "shopping", "shopping.unit_hint")["value"], "off");
    assert_eq!(field(&v, "ai", "ai.features.shopping")["value"], true);
    assert_eq!(field(&v, "access", "access.shopping_write")["applies"], "live");
    assert_eq!(s.me(&s.admin).await["shopping"], json!({ "enabled": false, "unit_hint": "off", "offline": false }));
    assert!(!s.config_text().contains("[shopping]"), "{}", s.config_text());

    // switched on in Settings: in the config file, and in use with the next request
    let v = s.change(json!({ "set": { "shopping.enabled": true, "shopping.unit_hint": "metric" } })).await;
    assert_eq!(v["changed"], json!(["shopping.enabled", "shopping.unit_hint"]));
    assert_eq!(v["restart_pending"], json!([]));
    assert!(s.config_lines().iter().any(|l| l == "enabled = true") && s.config_lines().iter().any(|l| l == "unit_hint = \"metric\""), "{:?}", s.config_lines());
    assert_eq!(s.me(&s.admin).await["shopping"], json!({ "enabled": true, "unit_hint": "metric", "offline": false }));
    // everyone sees it, also without a login; who may use the lists is in `can`
    let (_, anon) = s.anon("GET", "/api/me").await;
    assert_eq!((&anon["shopping"]["enabled"], &anon["can"]["shopping_read"]), (&json!(true), &json!(false)), "{anon}");
    let bob = s.user("bob").await;
    let me = s.me(&bob).await;
    assert_eq!((&me["can"]["shopping_read"], &me["can"]["shopping_write"]), (&json!(true), &json!(true)), "{me}");
    // a word it does not take
    let (st, e) = s.put(json!({ "set": { "shopping.unit_hint": "imperial" } })).await;
    assert_eq!(st, 422, "{e}");
    assert_eq!(e["error"]["setting"], "shopping.unit_hint", "{e}");
    // the lists without a connection: off by default, live, and GET /sw.js follows the switch
    let f = field(&s.get().await, "shopping", "shopping.offline").clone();
    assert_eq!((&f["value"], &f["source"], &f["applies"], &f["editable"]), (&json!(false), &json!("default"), &json!("live"), &json!(true)), "{f}");
    let worker = |s: &Server| {
        let app = s.app.clone();
        async move {
            let resp = app.oneshot(Request::builder().uri("/sw.js").body(Body::empty()).unwrap()).await.unwrap();
            assert_eq!(resp.status(), 200);
            String::from_utf8(resp.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap()
        }
    };
    assert!(worker(&s).await.contains("registration.unregister()"), "off: the worker that removes itself");
    let v = s.change(json!({ "set": { "shopping.offline": true } })).await;
    assert_eq!((&v["changed"], &v["restart_pending"]), (&json!(["shopping.offline"]), &json!([])), "{v}");
    assert!(s.config_lines().iter().any(|l| l == "offline = true"), "{:?}", s.config_lines());
    assert_eq!(s.me(&s.admin).await["shopping"]["offline"], true);
    assert_eq!(s.anon("GET", "/api/me").await.1["shopping"]["offline"], true, "said to anyone, like the switch of the lists");
    let on = worker(&s).await;
    assert!(on.contains("const BUILD = { shell: \"") && !on.contains("registration.unregister()"), "on: this build's worker");
    // the access groups change live too
    s.change(json!({ "set": { "access.shopping_write": "admin" } })).await;
    assert_eq!(s.me(&bob).await["can"]["shopping_write"], false);
    // off again
    s.change(json!({ "set": { "shopping.enabled": false } })).await;
    assert_eq!(s.me(&s.admin).await["shopping"]["enabled"], false);
    // and with the lists the copies: the setting stays, but nothing is kept for lists that are off
    assert_eq!(field(&s.get().await, "shopping", "shopping.offline")["value"], true);
    assert_eq!(s.me(&s.admin).await["shopping"]["offline"], false);
    assert!(worker(&s).await.contains("registration.unregister()"));
    drop(s);

    // setup with the tick box: `set` names shopping.enabled = true
    let s = Server::new(&[], json!({ "shopping.enabled": true })).await;
    assert_eq!(s.me(&s.admin).await["shopping"]["enabled"], true);
    assert!(s.config_lines().iter().any(|l| l == "[shopping]"), "{:?}", s.config_lines());
}

// ----- the meal plan -----------------------------------------------------------------------------

#[tokio::test]
async fn the_meal_plan_is_off_after_setup_unless_ticked_and_switches_live() {
    // setup without the tick box: off, the group of its two settings is live, and the access
    // groups are with the others
    let s = Server::new(&[], json!({})).await;
    assert_eq!(s.setup["meal_plan"], json!({ "enabled": false }), "{}", s.setup);
    let v = s.get().await;
    let f = field(&v, "meal_plan", "meal_plan.enabled");
    assert_eq!((&f["value"], &f["source"], &f["applies"], &f["editable"]), (&json!(false), &json!("default"), &json!("live"), &json!(true)), "{f}");
    assert_eq!(field(&v, "meal_plan", "meal_plan.week_start")["value"], "monday");
    assert_eq!(field(&v, "access", "access.meal_plan_read")["applies"], "live");
    assert_eq!(field(&v, "access", "access.meal_plan_write")["applies"], "live");
    assert_eq!(field(&v, "meal_plan", "meal_plan.home_today")["value"], false);
    assert_eq!(field(&v, "meal_plan", "meal_plan.home_today")["applies"], "live");
    assert_eq!(s.me(&s.admin).await["meal_plan"], json!({ "enabled": false, "week_start": "monday", "home_today": false, "feed_enabled": false }));
    assert!(!s.config_text().contains("[meal_plan]"), "{}", s.config_text());

    // switched on in Settings, with another first day: in the file and in use at once
    let v = s.change(json!({ "set": { "meal_plan.enabled": true, "meal_plan.week_start": "sunday" } })).await;
    assert_eq!((&v["changed"], &v["restart_pending"]), (&json!(["meal_plan.enabled", "meal_plan.week_start"]), &json!([])), "{v}");
    assert!(s.config_lines().iter().any(|l| l == "[meal_plan]") && s.config_lines().iter().any(|l| l == "week_start = \"sunday\""), "{:?}", s.config_lines());
    assert_eq!(s.me(&s.admin).await["meal_plan"], json!({ "enabled": true, "week_start": "sunday", "home_today": false, "feed_enabled": false }));
    // the Today line on Home: live, in the file, and carried by GET /api/me to everyone
    let v = s.change(json!({ "set": { "meal_plan.home_today": true } })).await;
    assert_eq!((&v["changed"], &v["restart_pending"]), (&json!(["meal_plan.home_today"]), &json!([])), "{v}");
    assert!(s.config_lines().iter().any(|l| l == "home_today = true"), "{:?}", s.config_lines());
    assert_eq!(s.me(&s.admin).await["meal_plan"]["home_today"], true);
    let (_, anon) = s.anon("GET", "/api/me").await;
    assert_eq!(anon["meal_plan"]["home_today"], true, "{anon}");
    let (st, e) = s.put(json!({ "set": { "meal_plan.home_today": "sometimes" } })).await;
    assert_eq!((st, &e["error"]["setting"]), (StatusCode::BAD_REQUEST, &json!("meal_plan.home_today")), "{e}");
    // everyone sees the switch; who may use the plan is in `can`, by the preset like the lists
    let (_, anon) = s.anon("GET", "/api/me").await;
    assert_eq!((&anon["meal_plan"]["enabled"], &anon["can"]["meal_plan_read"], &anon["can"]["meal_plan_write"]), (&json!(true), &json!(false), &json!(false)), "{anon}");
    let bob = s.user("bob").await;
    let me = s.me(&bob).await;
    assert_eq!((&me["can"]["meal_plan_read"], &me["can"]["meal_plan_write"]), (&json!(true), &json!(true)), "{me}");
    let (st, v) = as_user(&s.app, &bob, "GET", "/api/meal-plan/changes?since=0", Value::Null).await;
    assert_ne!(v["error"]["code"], "feature_off", "{st} {v}");
    // a first day it does not take
    let (st, e) = s.put(json!({ "set": { "meal_plan.week_start": "friday" } })).await;
    assert_eq!((st, &e["error"]["setting"]), (StatusCode::UNPROCESSABLE_ENTITY, &json!("meal_plan.week_start")), "{e}");
    // the access groups change live too, and the plan does not follow the lists
    s.change(json!({ "set": { "access.meal_plan_write": "admin", "shopping.enabled": false } })).await;
    let me = s.me(&bob).await;
    assert_eq!((&me["can"]["meal_plan_write"], &me["can"]["meal_plan_read"], &me["meal_plan"]["enabled"]), (&json!(false), &json!(true), &json!(true)), "{me}");
    // off again: the routes answer feature_off
    s.change(json!({ "set": { "meal_plan.enabled": false } })).await;
    assert_eq!(s.me(&s.admin).await["meal_plan"]["enabled"], false);
    let (st, v) = as_user(&s.app, &bob, "GET", "/api/meal-plan/changes?since=0", Value::Null).await;
    assert_eq!((st, &v["error"]["code"], &v["error"]["feature"]), (StatusCode::FORBIDDEN, &json!("feature_off"), &json!("meal_plan")), "{v}");
    drop(s);

    // setup with the tick box: `set` names meal_plan.enabled = true
    let s = Server::new(&[], json!({ "shopping.enabled": true, "meal_plan.enabled": true })).await;
    assert_eq!((&s.setup["meal_plan"], &s.setup["shopping"]), (&json!({ "enabled": true }), &json!({ "enabled": true })), "{}", s.setup);
    assert_eq!(s.me(&s.admin).await["meal_plan"]["enabled"], true);
    assert!(s.config_lines().iter().any(|l| l == "[meal_plan]"), "{:?}", s.config_lines());
}

/// A server like llama-swap behind a proxy: it lists names it does not serve (`org/small`),
/// says what some models are for, and has models that misbehave: `thinker` thinks and gives no
/// answer, `dunce` gets the task wrong, `plain` refuses `response_format` (400), as some
/// llama-server builds do. Chat requests are counted.
async fn fake_model_server() -> (String, Arc<std::sync::atomic::AtomicUsize>) {
    use axum::routing::{get, post};
    let chats: Arc<std::sync::atomic::AtomicUsize> = Arc::default();
    let seen = chats.clone();
    let app = Router::new()
        .route("/v1/models", get(|| async {
            axum::Json(json!({ "data": [
                { "id": "org/small", "architecture": { "modality": "text->text" }, "context_length": 4096 },
                { "id": "org/eyes", "capabilities": { "vision": true } },
                { "id": "small" },
                { "id": "eyes", "capabilities": { "vision": true } },
                { "id": "embed-1" },
                { "id": "paint", "architecture": { "input_modalities": ["text"], "output_modalities": ["image"] } },
                { "id": "thinker" }, { "id": "dunce" }, { "id": "plain", "context_length": 4096 },
            ] }))
        }))
        .route("/v1/chat/completions", post(move |axum::Json(body): axum::Json<Value>| {
            let seen = seen.clone();
            async move {
                seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let answer = |content: Value| (StatusCode::OK, axum::Json(json!({ "choices": [{ "message": content }] })));
                match body["model"].as_str().unwrap_or_default() {
                    "thinker" => answer(json!({ "content": "", "reasoning_content": "Let me think about eggs for a long while" })),
                    "dunce" => answer(json!({ "content": "{\"eggs\": 2, \"flour_g\": 200}" })),
                    "plain" if body.get("response_format").is_some() => (StatusCode::BAD_REQUEST, axum::Json(json!({ "error": "response_format is not supported" }))),
                    "plain" => answer(json!({ "content": "<think>half</think>{\"eggs\": \"1\", \"flour_g\": 100.0}" })),
                    _ => fake_chat(&body),
                }
            }
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), chats)
}

#[tokio::test]
async fn the_endpoint_test_sends_the_models_real_requests_and_says_what_works() {
    let s = Server::new(&[], json!({})).await;
    let (ai, chats) = fake_model_server().await;
    let base = format!("{ai}/v1");
    let test = |body: Value| as_user(&s.app, &s.admin, "POST", "/api/settings/test/ai", body);
    let message = |v: &Value, id: &str| check(v, id)["message"].as_str().unwrap().to_string();

    // a listed name the server does not serve, which it serves without the prefix: said, and
    // named in `better` for the screen
    let (st, v) = test(json!({ "base_url": base, "model": "org/small", "vision_model": "org/eyes" })).await;
    assert_eq!((st, &v["ok"], &check(&v, "endpoint")["ok"]), (StatusCode::OK, &json!(false), &json!(true)), "{v}");
    let m = message(&v, "model");
    assert!(m.starts_with("the endpoint lists org/small, but does not serve that name; it answers to small (correctly, in ") && m.ends_with("). Use small instead."), "{m}");
    assert!(message(&v, "vision").starts_with("the endpoint lists org/eyes, but does not serve that name; it answers to eyes"), "{v}");
    assert_eq!((&v["ready"], &v["better"]), (&json!({ "text": false, "vision": false }), &json!({ "model": "small", "vision_model": "eyes" })), "{v}");
    // ... and one it serves under no name: the server's own words, and a hint
    let (_, v) = test(json!({ "base_url": base, "model": "org/nothing" })).await;
    let m = message(&v, "model");
    assert!(m.contains("no router for requested model") && m.contains("does not serve a model by this name"), "{m}");
    assert!(v.get("better").is_none(), "{v}");
    assert_eq!(v["ready"], json!({ "text": false }), "{v}");

    // text and vision both work
    let (_, v) = test(json!({ "base_url": base, "model": "small", "vision_model": "eyes" })).await;
    assert_eq!((&v["ok"], &v["ready"]), (&json!(true), &json!({ "text": true, "vision": true })), "{v}");
    assert!(message(&v, "model").starts_with("the model small answered a test task correctly in "), "{v}");
    assert!(message(&v, "vision").starts_with("the model eyes read a test picture correctly in "), "{v}");
    // what the list says about the models
    let info = v["model_info"].as_array().unwrap();
    let kinds = |id: &str| info.iter().find(|m| m["id"] == id).map(|m| m["kinds"].clone());
    assert_eq!(kinds("eyes"), Some(json!(["text", "vision"])));
    assert_eq!(kinds("embed-1"), Some(json!(["embeddings"])));
    assert_eq!(kinds("paint"), Some(json!(["pictures"])));
    assert_eq!(kinds("small"), None, "nothing is known about it");

    // a text model as the vision model: it answers, but does not see the picture
    let (_, v) = test(json!({ "base_url": base, "model": "small", "vision_model": "small" })).await;
    assert_eq!((&v["ok"], &v["ready"]), (&json!(false), &json!({ "text": true, "vision": false })), "{v}");
    assert!(message(&v, "vision").contains("does not seem to read pictures"), "{v}");

    // models the list calls something else are not asked
    let before = chats.load(std::sync::atomic::Ordering::SeqCst);
    let (_, v) = test(json!({ "base_url": base, "model": "embed-1", "vision_model": "paint" })).await;
    assert_eq!(message(&v, "model"), "the endpoint lists embed-1 as a model for embeddings (search), not for text");
    assert_eq!(message(&v, "vision"), "the endpoint lists paint as a model for making pictures: it does not read pictures");
    assert_eq!(chats.load(std::sync::atomic::Ordering::SeqCst), before, "no request was sent");

    // a model that only thinks, and one that gets the task wrong
    let (_, v) = test(json!({ "base_url": base, "model": "thinker" })).await;
    assert!(message(&v, "model").contains("spent its whole answer on thinking"), "{v}");
    let (_, v) = test(json!({ "base_url": base, "model": "dunce" })).await;
    assert!(message(&v, "model").contains("got a simple task wrong"), "{v}");
    // the retry without response_format, as the drafts do; a think block and numbers as text are fine
    let (_, v) = test(json!({ "base_url": base, "model": "plain", "part": "text" })).await;
    assert_eq!(v["ok"], true, "{v}");
    // ... and its short context gets a note
    assert_eq!(notes(&v), ["The model plain takes 4096 tokens at a time. A long web page or pasted text (up to 60000 characters) may not fit; drafts from short pages are fine."], "{v}");

    // one part only: the chooser checks the model just picked
    let before = chats.load(std::sync::atomic::Ordering::SeqCst);
    let (_, v) = test(json!({ "base_url": base, "vision_model": "eyes", "part": "vision" })).await;
    assert_eq!((&v["ok"], &v["ready"]), (&json!(true), &json!({ "vision": true })), "{v}");
    assert!(v["checks"].as_array().unwrap().iter().all(|c| c["id"] != "model"), "{v}");
    assert!(v.get("notes").is_none(), "no note about the text model: {v}");
    assert_eq!(chats.load(std::sync::atomic::Ordering::SeqCst), before + 1);
    let (st, v) = test(json!({ "base_url": base, "part": "both" })).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");

    // the fallback address: tested too, and said to be the same machine
    let fallback = base.replace("127.0.0.1", "localhost");
    let (_, v) = test(json!({ "base_url": base, "model": "small", "base_url_fallback": fallback })).await;
    assert_eq!(v["ok"], true, "{v}");
    assert!(message(&v, "fallback").starts_with("the fallback address answers too: small answered the test task in "), "{v}");
    assert!(notes(&v).iter().any(|n| n.starts_with("The fallback address is the same machine")), "{v}");
    assert!(notes(&v).iter().any(|n| n.starts_with("No model for pictures is set")), "{v}");

    // the fallback alone: the text model at the second address, nothing else
    let (_, v) = test(json!({ "base_url": base, "model": "small", "vision_model": "eyes", "base_url_fallback": fallback, "part": "fallback" })).await;
    assert_eq!((&v["ok"], &v["ready"]), (&json!(true), &json!({ "text": true })), "{v}");
    let ids: Vec<&str> = v["checks"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["endpoint", "model"], "{v}");
    assert_eq!(notes(&v), ["The fallback address is the same machine as the main address, so it does not help when that machine is down."], "{v}");
    let (st, v) = test(json!({ "base_url": base, "model": "small", "part": "fallback" })).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "no second address: {v}");
    let (st, v) = test(json!({ "base_url": base, "model": "small", "base_url_fallback": format!("{base}/"), "part": "fallback" })).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "the same address twice: {v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("the same address as base_url"), "{v}");
    let (st, v) = test(json!({ "base_url": base, "base_url_fallback": fallback, "part": "fallback" })).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "no text model: {v}");

    // the saved settings, vision model included, with an empty request
    s.change(json!({ "set": { "ai.enabled": true, "ai.base_url": base, "ai.model": "small", "ai.vision_model": "eyes" } })).await;
    let (_, v) = test(json!({})).await;
    assert_eq!((&v["ok"], &v["ready"]), (&json!(true), &json!({ "text": true, "vision": true })), "{v}");
    // a form whose vision field was emptied names the text model only: no saved vision model
    let (_, v) = test(json!({ "model": "small" })).await;
    assert_eq!(v["ready"], json!({ "text": true }), "{v}");
}

#[tokio::test]
async fn the_picture_test_makes_a_picture_only_when_asked() {
    let s = Server::new(&[], json!({})).await;
    let (p, seen) = fake_provider().await;
    provider_file(&s, &p);
    let test = |body: Value| as_user(&s.app, &s.admin, "POST", "/api/settings/test/ai", body);
    let made = |from: usize| seen.lock().unwrap()[from..].iter().filter(|(path, _)| path == "/v1/images").count();

    let from = seen.lock().unwrap().len();
    let (_, v) = test(json!({ "kind": "pictures", "base_url": format!("{p}/v1"), "model": "paint", "api_key": "good-key" })).await;
    assert_eq!(v["ok"], true, "{v}");
    assert!(v.get("picture").is_none());
    assert_eq!(made(from), 0, "the plain test makes no picture");

    let (_, v) = test(json!({ "kind": "pictures", "base_url": format!("{p}/v1"), "model": "paint", "api_key": "good-key", "make_picture": true })).await;
    assert_eq!(v["ok"], true, "{v}");
    assert!(check(&v, "picture")["message"].as_str().unwrap().starts_with("the model paint made a test picture in "), "{v}");
    assert!(v["picture"].as_str().unwrap().starts_with("data:image/jpeg;base64,"), "{v}");
    assert_eq!(made(from), 1);

    // without the key the picture is not made: the key check fails first
    let (_, v) = test(json!({ "kind": "pictures", "base_url": format!("{p}/v1"), "model": "paint", "make_picture": true })).await;
    assert_eq!((&v["ok"], v.get("picture")), (&json!(false), None), "{v}");
    assert_eq!(made(from), 1);

    let (st, v) = test(json!({ "base_url": format!("{p}/v1"), "make_picture": true })).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
}
