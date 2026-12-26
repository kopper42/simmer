//! Access rules (docs/ACCESS.md): every route names its group, the gate looks the level up,
//! the three presets, the token is for `/mcp` only, what `/api/me` reports, and the
//! protection of open editing. Most tests use a pool that never connects: a request the gate
//! lets through fails later in its handler, which is told apart from the gate's own refusals.

mod common;

use std::net::SocketAddr;
use std::time::Duration;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode};
use axum::Router;
use common::session::{self, Login};
use common::{Fx, DB_LOCK};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::access::{AccessConfig, Group, Level, Preset, Rule, Visitor, CHANGES};
use simmer::config::{doc, load_from, Config};
use simmer::features::AiSwitches;
use simmer::routes;
use simmer::service::AppService;
use tower::ServiceExt;

const DEAD_DB: &str = "postgres://nobody:nothing@127.0.0.1:1/none";

// ----- 1. the table: endpoint -> group ---------------------------------------------------------

/// Every endpoint and who may call it, written out by hand. A route that is added to the
/// table without a line here, or whose rule is changed without changing this list, fails
/// [`every_route_names_its_group`].
fn expected() -> Vec<(&'static str, &'static str, Rule)> {
    use Group::*;
    let g = Rule::Group;
    let mut v = vec![
        // reachable whatever the settings: the page, its assets, probes, login and logout,
        // and what a login page reads
        ("GET", "/", Rule::Always),
        // the service worker: like the page, it must load before any login
        ("GET", "/sw.js", Rule::Always),
        ("GET", "/assets/{*path}", Rule::Always),
        ("GET", "/health", Rule::Always),
        ("GET", "/ready", Rule::Always),
        // what an MCP client needs to sign in (RFC 9728): only repeats settings
        ("GET", "/.well-known/oauth-protected-resource/mcp", Rule::Always),
        ("GET", "/.well-known/oauth-protected-resource", Rule::Always),
        ("GET", "/api/version", Rule::Always),
        ("POST", "/api/login", Rule::Always),
        ("POST", "/api/logout", Rule::Always),
        ("GET", "/api/me", Rule::Always),
        // signed by the git server
        ("POST", "/api/webhooks/forgejo", Rule::Signed),
        // the logged-in user's own account
        ("PUT", "/api/me/password", Rule::Account),
        // read
        ("GET", "/images/{hh}/{file}", g(Read)),
        ("GET", "/api/recipes", g(Read)),
        ("GET", "/api/recipes/{id}", g(Read)),
        ("GET", "/api/recipes/draft", g(Read)),
        ("GET", "/api/recipes/{id}/cook", g(Read)),
        ("GET", "/api/recipes/{id}/history", g(Read)),
        ("GET", "/api/recipes/{id}/history/{commit}", g(Read)),
        ("POST", "/api/recipes/preview", g(Read)),
        ("POST", "/api/recipes/{id}/scale", g(Read)),
        ("GET", "/api/export", g(Read)),
        ("GET", "/api/backup/export", g(Read)),
        ("POST", "/api/backup/export", g(Read)),
        // the accounts' password hashes: the administrator role, also where `admin = "user"`
        ("GET", "/api/backup/export/full", Rule::Administrator(&[Read, Admin])),
        ("POST", "/api/backup/import", g(Add)),
        // its handler asks for the administrator role for a folder, an ssh or a local address
        ("POST", "/api/backup/import/source", g(Add)),
        ("POST", "/api/backup/import/urls", g(Add)),
        ("GET", "/api/backup/import/{id}/progress", g(Add)),
        ("POST", "/api/import/samples", g(Add)),
        ("POST", "/api/backup/import/{id}", g(Add)),
        ("DELETE", "/api/backup/import/{id}", g(Add)),
        ("GET", "/api/backup/import/{id}/recipes/{index}", g(Add)),
        ("GET", "/api/tags", g(Read)),
        ("GET", "/api/categories", g(Read)),
        ("GET", "/api/ingredients", g(Read)),
        ("GET", "/api/ingredients/{name}/recipes", g(Read)),
        ("GET", "/api/facets", g(Read)),
        ("GET", "/api/sync/status", g(Read)),
        ("GET", "/api/ai/status", g(Read)),
        // add; import follows it
        ("POST", "/api/recipes", g(Add)),
        ("POST", "/api/import", g(Add)),
        ("POST", "/api/import/upload", g(Add)),
        // a folder on the server's disk: the administrator role, also where `admin = "user"`
        ("POST", "/api/import/dir", Rule::Administrator(&[Add])),
        // modify; pictures, ids, bulk edits and the reindex follow it
        ("PUT", "/api/recipes/{id}", g(Modify)),
        ("POST", "/api/recipes/{id}/restore", g(Modify)),
        ("POST", "/api/images", g(Modify)),
        ("POST", "/api/recipes/{id}/normalize-id", g(Modify)),
        ("POST", "/api/recipes/{id}/new-id", g(Modify)),
        ("POST", "/api/ingredients/rename", g(Modify)),
        ("POST", "/api/ingredients/merge", g(Modify)),
        ("PUT", "/api/tag-groups", g(Modify)),
        ("POST", "/api/taxonomy/export", g(Modify)),
        ("POST", "/api/sync", g(Modify)),
        // remove, note
        ("DELETE", "/api/recipes/{id}", g(Remove)),
        ("POST", "/api/remove", g(Remove)),
        ("POST", "/api/recipes/{id}/notes", g(Note)),
        // AI
        ("POST", "/api/ask", g(Ai)),
        ("POST", "/api/recipes/{id}/ask", Rule::AllOf(&[Read, Ai])),
        ("POST", "/api/recipes/draft", g(Add)),
        ("POST", "/api/images/generate", Rule::AllOf(&[Modify, Ai])),
        ("GET", "/api/images/generate/{job}", Rule::AllOf(&[Modify, Ai])),
        ("DELETE", "/api/images/generate/{job}", Rule::AllOf(&[Modify, Ai])),
        // whoever may change something may ask what became of the change
        ("GET", "/api/operations/{id}", Rule::AnyOf(CHANGES)),
        // admin
        ("POST", "/api/sessions/revoke", g(Admin)),
        ("POST", "/api/sessions/revoke-all", g(Admin)),
        ("GET", "/api/mcp/connection", g(Admin)),
        ("POST", "/api/mcp/token", g(Admin)),
        ("POST", "/api/mcp/token/replace", g(Admin)),
        ("POST", "/api/admin/assign-ids", g(Admin)),
        ("GET", "/api/admin/deleted", g(Admin)),
        ("GET", "/api/admin/deleted/preview", g(Admin)),
        ("POST", "/api/admin/deleted/restore", g(Admin)),
        ("GET", "/api/admin/densities", g(Admin)),
        ("PUT", "/api/admin/densities/{name}", g(Admin)),
        ("DELETE", "/api/admin/densities/{name}", g(Admin)),
        // admin: the local accounts (their handlers ask for an administrator again)
        ("GET", "/api/accounts", g(Admin)),
        ("POST", "/api/accounts", g(Admin)),
        ("PUT", "/api/accounts/{name}/role", g(Admin)),
        ("PUT", "/api/accounts/{name}/password", g(Admin)),
        ("DELETE", "/api/accounts/{name}", g(Admin)),
        // setup and settings (docs/SETUP_API.md): whether setup is needed is open; the settings
        // need a login here and an administrator in their handlers, whatever the admin level
        ("GET", "/api/setup/state", Rule::Always),
        // the rest of the setup API on a server that is set up: 410 for everyone
        ("POST", "/api/setup/finish", Rule::Always),
        ("POST", "/api/setup/test/database", Rule::Always),
        ("POST", "/api/setup/test/store", Rule::Always),
        ("POST", "/api/setup/test/ai", Rule::Always),
        ("POST", "/api/setup/test/ldap", Rule::Always),
        ("GET", "/api/settings", Rule::Account),
        ("PUT", "/api/settings", Rule::Account),
        ("POST", "/api/settings/test/database", Rule::Account),
        ("POST", "/api/settings/test/store", Rule::Account),
        ("POST", "/api/settings/test/ai", Rule::Account),
        ("POST", "/api/settings/test/ldap", Rule::Account),
        ("POST", "/api/settings/test/oidc", Rule::Account),
        ("GET", "/api/mcp/oidc/recent", Rule::Account),
        ("GET", "/api/settings/yt-dlp", Rule::Account),
        ("POST", "/api/settings/yt-dlp/check", Rule::Account),
        ("POST", "/api/settings/yt-dlp/update", Rule::Account),
        ("POST", "/api/settings/yt-dlp/restore", Rule::Account),
        // shopping lists (docs/SHOPPING_API.md): reads and changes
        ("GET", "/api/shopping/lists", g(ShoppingRead)),
        ("GET", "/api/shopping/lists/{list}", g(ShoppingRead)),
        ("GET", "/api/shopping/lists/{list}/changes", g(ShoppingRead)),
        ("GET", "/api/shopping/lists/{list}/text", g(ShoppingRead)),
        ("GET", "/api/shopping/staples", g(ShoppingRead)),
        ("GET", "/api/shopping/aisles", g(ShoppingRead)),
        ("GET", "/api/shopping/foods", g(ShoppingRead)),
        ("POST", "/api/shopping/lists", g(ShoppingWrite)),
        ("PATCH", "/api/shopping/lists/{list}", g(ShoppingWrite)),
        ("DELETE", "/api/shopping/lists/{list}", g(ShoppingWrite)),
        ("POST", "/api/shopping/lists/{list}/items", g(ShoppingWrite)),
        ("PATCH", "/api/shopping/items/{item}", g(ShoppingWrite)),
        ("POST", "/api/shopping/items/{item}/answer", g(ShoppingWrite)),
        ("DELETE", "/api/shopping/items/{item}", g(ShoppingWrite)),
        ("POST", "/api/shopping/items/{item}/restore", g(ShoppingWrite)),
        ("POST", "/api/shopping/lists/{list}/preview", g(ShoppingWrite)),
        ("POST", "/api/shopping/lists/{list}/recipes", g(ShoppingWrite)),
        ("PATCH", "/api/shopping/lists/{list}/recipes/{list_recipe}", g(ShoppingWrite)),
        ("DELETE", "/api/shopping/lists/{list}/recipes/{list_recipe}", g(ShoppingWrite)),
        ("POST", "/api/shopping/lists/{list}/recipes/{list_recipe}/refresh", g(ShoppingWrite)),
        ("POST", "/api/shopping/lists/{list}/check", g(ShoppingWrite)),
        ("POST", "/api/shopping/lists/{list}/clear-checked", g(ShoppingWrite)),
        ("PUT", "/api/shopping/staples/{name}", g(ShoppingWrite)),
        ("DELETE", "/api/shopping/staples/{name}", g(ShoppingWrite)),
        ("POST", "/api/shopping/staples/dismiss", g(ShoppingWrite)),
        ("PUT", "/api/shopping/settings", g(ShoppingWrite)),
        ("PUT", "/api/shopping/aisles", g(ShoppingWrite)),
        ("PUT", "/api/shopping/foods/{name}/aisle", g(ShoppingWrite)),
        ("PATCH", "/api/shopping/stores/{store}", g(ShoppingWrite)),
        ("DELETE", "/api/shopping/stores/{store}", g(ShoppingWrite)),
        // shopping lists: the destination (administration) and asking for a sync (a change)
        ("GET", "/api/shopping/destination", g(Admin)),
        ("POST", "/api/shopping/destination/test", g(Admin)),
        ("GET", "/api/shopping/destination/lists", g(Admin)),
        ("PUT", "/api/shopping/lists/{list}/destination", g(Admin)),
        ("DELETE", "/api/shopping/lists/{list}/destination", g(Admin)),
        ("POST", "/api/shopping/lists/{list}/sync", g(ShoppingWrite)),
        // the meal plan (docs/MEAL_PLAN.md): reads and changes
        ("GET", "/api/meal-plan", g(MealPlanRead)),
        ("GET", "/api/meal-plan/changes", g(MealPlanRead)),
        ("GET", "/api/meal-plan/recent", g(MealPlanRead)),
        ("POST", "/api/meal-plan/entries", g(MealPlanWrite)),
        ("PATCH", "/api/meal-plan/entries/{id}", g(MealPlanWrite)),
        ("DELETE", "/api/meal-plan/entries/{id}", g(MealPlanWrite)),
        ("POST", "/api/meal-plan/entries/{id}/restore", g(MealPlanWrite)),
        ("POST", "/api/meal-plan/batch", g(MealPlanWrite)),
        ("POST", "/api/meal-plan/shift", g(MealPlanWrite)),
        // the calendar feed (docs/MEAL_PLAN.md 14.7): the file by its token, the address, a new one
        ("GET", "/api/meal-plan/feed/{file}", Rule::Token),
        ("GET", "/api/meal-plan/feed", g(MealPlanRead)),
        ("POST", "/api/meal-plan/feed/replace", Rule::Administrator(&[])),
        ("POST", "/api/meal-plan/suggest", Rule::AllOf(&[MealPlanRead, MealPlanWrite, Read, Ai])),
        ("GET", "/api/meal-plan/suggest/{job}", Rule::AllOf(&[MealPlanRead, MealPlanWrite, Read, Ai])),
        ("DELETE", "/api/meal-plan/suggest/{job}", Rule::AllOf(&[MealPlanRead, MealPlanWrite, Read, Ai])),
        ("GET", "/api/settings/logs", Rule::Account),
    ];
    // tags and categories follow modify
    for (base, plural) in [("/api/tags", "tags"), ("/api/categories", "categories")] {
        let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
        v.push(("POST", base, g(Modify)));
        v.push(("PUT", leak(format!("{base}/{{name}}")), g(Modify)));
        v.push(("DELETE", leak(format!("{base}/{{name}}")), g(Modify)));
        v.push(("POST", leak(format!("{base}/merge")), g(Modify)));
        v.push(("POST", leak(format!("/api/recipes/{{id}}/{plural}")), g(Modify)));
        v.push(("DELETE", leak(format!("/api/recipes/{{id}}/{plural}/{{name}}")), g(Modify)));
    }
    v
}

#[test]
fn every_route_names_its_group() {
    let want = expected();
    let table = routes::table();
    let mut seen = std::collections::BTreeSet::new();
    for (e, _) in &table {
        assert!(seen.insert((e.method, e.path)), "{} {} is in the table twice", e.method, e.path);
        let Some((_, _, rule)) = want.iter().find(|(m, p, _)| *m == e.method && *p == e.path) else {
            panic!("{} {} has no group in tests/access_rules.rs::expected(): decide who may call it and add it there", e.method, e.path);
        };
        assert_eq!(e.rule, *rule, "{} {}: the table and the expected list disagree", e.method, e.path);
    }
    for (m, p, _) in &want {
        assert!(seen.contains(&(*m, *p)), "{m} {p} is expected but is not in the route table");
    }
    // the fixed floors
    for (e, _) in &table {
        let open = e.rule.decide(&AccessConfig::preset(Preset::Private), Visitor::Anonymous).allowed();
        let should = matches!(e.path, "/" | "/sw.js" | "/assets/{*path}" | "/health" | "/ready" | "/.well-known/oauth-protected-resource/mcp" | "/.well-known/oauth-protected-resource" | "/api/version" | "/api/login" | "/api/logout" | "/api/me" | "/api/webhooks/forgejo"
            // the meal plan's calendar feed: the token in the address is the credential (docs/MEAL_PLAN.md 14.7)
            | "/api/meal-plan/feed/{file}")
            // answers the constant {"setup_required": false}: the page asks it before any login;
            // the other setup paths answer the constant 410 setup_finished
            || e.path.starts_with("/api/setup/");
        assert_eq!(open, should, "{} {}: reachable without a login on a private server", e.method, e.path);
        if !matches!(e.method, "GET" | "HEAD") && !matches!(e.path, "/api/recipes/preview" | "/api/recipes/{id}/scale" | "/api/backup/export" | "/api/login" | "/api/logout" | "/api/webhooks/forgejo") && !e.path.starts_with("/api/setup/") {
            assert!(e.rule != Rule::Group(Group::Read) && e.rule != Rule::Always, "{} {} changes something but is only a read", e.method, e.path);
        }
        if e.path.starts_with("/api/admin/") || e.path.starts_with("/api/sessions/") {
            assert_eq!(e.rule, Rule::Group(Group::Admin), "{} {}", e.method, e.path);
        }
    }
}

// ----- helpers ---------------------------------------------------------------------------------

struct Env {
    app: Router,
    user: Login,
    admin: Login,
}

fn dead_pool() -> simmer::db::Pool {
    sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(40)).connect_lazy(DEAD_DB).unwrap().into()
}

/// The service before [`Env::on`] gives it sessions. Building it takes about 0.1 s (mostly the
/// HTTP clients of the AI models), so a test that wants many servers builds it once.
fn service(tweak: impl FnOnce(&mut Config)) -> AppService {
    let mut cfg = Config::for_tests(DEAD_DB);
    tweak(&mut cfg);
    AppService::from_parts(dead_pool(), cfg)
}

fn access_service(access: AccessConfig) -> AppService {
    access.validate().unwrap();
    service(|c| c.access = access)
}

impl Env {
    /// A server of its own on `base`: its own pool, sessions, session epochs and gate (with
    /// the limit on changes without a login), so logging out and ending sessions on it touch
    /// no other server. Takes a few milliseconds.
    fn on(base: &AppService) -> Env {
        let mut base = base.clone();
        base.pool = dead_pool();
        let svc = session::offline_service(&base, &["alice"]);
        Env { user: session::offline_login(&svc, "bob"), admin: session::offline_login(&svc, "alice"), app: routes::app(svc) }
    }
}

fn env(tweak: impl FnOnce(&mut Config)) -> Env {
    Env::on(&service(tweak))
}

fn with_access(access: AccessConfig) -> Env {
    Env::on(&access_service(access))
}

struct Reply {
    status: StatusCode,
    body: Value,
    retry_after: Option<String>,
}

impl Reply {
    fn code(&self) -> &str {
        self.body["error"]["code"].as_str().unwrap_or("")
    }
    fn message(&self) -> &str {
        self.body["error"]["message"].as_str().unwrap_or("")
    }
    /// The gate's own refusals: "log in", "not allowed for you", "switched off".
    fn refusal(&self) -> Option<&'static str> {
        match (self.status, self.code()) {
            (StatusCode::UNAUTHORIZED, "unauthorized") if self.message().starts_with("log in to ") => Some("login"),
            (StatusCode::FORBIDDEN, "forbidden") if self.body["error"]["group"].is_string() => Some("forbidden"),
            (StatusCode::FORBIDDEN, "switched_off") => Some("off"),
            _ => None,
        }
    }
}

async fn send(app: &Router, method: &str, uri: &str, headers: &[(&str, String)], body: Option<Value>, peer: &str) -> Reply {
    let mut b = Request::builder().method(method).uri(uri);
    if body.is_some() && !headers.iter().any(|(k, _)| *k == "content-type") {
        b = b.header("content-type", "application/json");
    }
    for (k, v) in headers {
        b = b.header(*k, v);
    }
    let mut req = b.body(body.map(|v| Body::from(v.to_string())).unwrap_or_else(Body::empty)).unwrap();
    req.extensions_mut().insert(ConnectInfo(peer.parse::<SocketAddr>().unwrap()));
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let retry_after = resp.headers().get("retry-after").and_then(|v| v.to_str().ok()).map(str::to_string);
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    Reply { status, body: serde_json::from_slice(&bytes).unwrap_or(Value::Null), retry_after }
}

const PEER: &str = "192.168.1.20:50000";

fn concrete(path: &str) -> String {
    path.replace("{list}", "default").replace("{item}", "00000000-0000-4000-8000-000000000000").replace("{list_recipe}", "00000000-0000-4000-8000-000000000001").replace("{id}", "some-recipe").replace("{name}", "some-name").replace("{hh}", "ab").replace("{file}", "x.jpg").replace("{commit}", "abcdef12").replace("{*path}", "css/none.css")
}

// ----- 2. every route, under each preset, for each kind of visitor --------------------------------

/// What the settings say, written without the code under test: the level of a group as a
/// word, and what a visitor gets from it.
fn outcome(level: &str, visitor: Visitor) -> &'static str {
    match (level, visitor) {
        ("anyone", _) => "allow",
        ("user", Visitor::Anonymous) | ("admin", Visitor::Anonymous) => "login",
        ("user", _) => "allow",
        ("admin", Visitor::Admin) => "allow",
        ("admin", Visitor::User) => "forbidden",
        ("off", _) => "off",
        other => panic!("{other:?}"),
    }
}

fn expected_outcome(rule: &Rule, levels: &[(Group, &'static str)], visitor: Visitor) -> &'static str {
    let level = |g: &Group| levels.iter().find(|(x, _)| x == g).unwrap().1;
    let of = |g: &Group| outcome(level(g), visitor);
    match rule {
        Rule::Always | Rule::Signed | Rule::Token => "allow",
        Rule::Account => {
            if visitor == Visitor::Anonymous {
                "login"
            } else {
                "allow"
            }
        }
        Rule::Group(g) => of(g),
        Rule::AllOf(gs) => {
            let all: Vec<_> = gs.iter().map(of).collect();
            ["off", "login", "forbidden"].into_iter().find(|o| all.contains(o)).unwrap_or("allow")
        }
        Rule::AnyOf(gs) => {
            let all: Vec<_> = gs.iter().map(of).collect();
            ["allow", "login", "forbidden", "off"].into_iter().find(|o| all.contains(o)).unwrap()
        }
        // the role from the session, never the level of `admin`; a group switched off is off
        // for the administrator too
        Rule::Administrator(gs) if gs.iter().any(|g| level(g) == "off") => "off",
        Rule::Administrator(_) => match visitor {
            Visitor::Anonymous => "login",
            Visitor::User => "forbidden",
            Visitor::Admin => "allow",
        },
    }
}

/// The settings to walk: the three presets as documented, and two with every answer in them.
fn settings() -> Vec<(&'static str, AccessConfig, Vec<(Group, &'static str)>)> {
    use Group::*;
    let table = |l: [&'static str; 11]| Group::ALL.into_iter().zip(l).collect::<Vec<_>>();
    vec![
        // read add modify remove note ai admin shopping_read shopping_write meal_plan_read meal_plan_write
        ("shared (the default)", AccessConfig::default(), table(["anyone", "user", "user", "user", "user", "user", "admin", "user", "user", "user", "user"])),
        ("shared", AccessConfig::preset(Preset::Shared), table(["anyone", "user", "user", "user", "user", "user", "admin", "user", "user", "user", "user"])),
        ("kiosk", AccessConfig::preset(Preset::Kiosk), table(["anyone", "off", "off", "off", "off", "user", "admin", "off", "off", "off", "off"])),
        ("private", AccessConfig::preset(Preset::Private), table(["user", "user", "user", "user", "user", "user", "admin", "user", "user", "user", "user"])),
        (
            "kiosk with open adding and notes, and a kitchen tablet's lists and plan",
            AccessConfig::preset(Preset::Kiosk)
                .with(Add, Level::Anyone)
                .with(Note, Level::Anyone)
                .with(Ai, Level::Anyone)
                .with(ShoppingRead, Level::Anyone)
                .with(ShoppingWrite, Level::Anyone)
                .with(MealPlanRead, Level::Anyone)
                .with(MealPlanWrite, Level::Anyone),
            table(["anyone", "anyone", "off", "off", "anyone", "anyone", "admin", "anyone", "anyone", "anyone", "anyone"]),
        ),
        (
            "private, removing for admins, notes off, admin features for users, lists for admins, the plan's reading off",
            AccessConfig::preset(Preset::Private)
                .with(Remove, Level::Admin)
                .with(Note, Level::Off)
                .with(Ai, Level::Admin)
                .with(Admin, Level::User)
                .with(ShoppingRead, Level::Admin)
                .with(ShoppingWrite, Level::Off)
                .with(MealPlanRead, Level::Off)
                .with(MealPlanWrite, Level::Admin),
            table(["user", "user", "user", "admin", "off", "admin", "user", "admin", "off", "off", "admin"]),
        ),
        (
            "shared, the administration features switched off",
            AccessConfig::preset(Preset::Shared).with(Admin, Level::Off),
            table(["anyone", "user", "user", "user", "user", "user", "off", "user", "user", "user", "user"]),
        ),
    ]
}

#[tokio::test]
async fn every_route_under_every_preset_admits_and_refuses_as_the_levels_say() {
    // about 2,700 requests, run side by side: an admitted one waits on the database that
    // does not answer. Each request names its setting, method, path and visitor when it fails.
    let mut requests = tokio::task::JoinSet::new();
    for (name, access, levels) in settings() {
        // the levels this test expects are the levels the settings give
        for (g, level) in &levels {
            assert_eq!(access.level(*g).name(), *level, "{name}: {}", g.name());
        }
        let base = access_service(access);
        for (ep, _) in routes::table() {
            if ep.path == "/api/login" {
                continue; // would count against the login limit; reachable by its rule, checked below
            }
            for visitor in Visitor::ALL {
                // a server of its own for every request: logging out and ending sessions work here
                let e = Env::on(&base);
                let (ep, levels) = (ep.clone(), levels.clone());
                requests.spawn(async move {
                    let headers = match visitor {
                        Visitor::Anonymous => vec![],
                        Visitor::User => e.user.headers(),
                        Visitor::Admin => e.admin.headers(),
                    };
                    let r = send(&e.app, ep.method, &concrete(ep.path), &headers, Some(json!({ "uid": "nobody" })), PEER).await;
                    let want = expected_outcome(&ep.rule, &levels, visitor);
                    let got = r.refusal().unwrap_or("allow");
                    assert_eq!(got, want, "{name}: {} {} as {visitor:?}: {} {}", ep.method, ep.path, r.status, r.body);
                    match want {
                        "login" => assert_eq!(r.status, StatusCode::UNAUTHORIZED, "{name}: {} {} as {visitor:?}", ep.method, ep.path),
                        "forbidden" | "off" => assert_eq!(r.status, StatusCode::FORBIDDEN, "{name}: {} {} as {visitor:?}", ep.method, ep.path),
                        _ => {}
                    }
                    if want == "off" {
                        assert!(r.message().contains("switched off") && r.message().contains("= off"), "{name}: {} {} as {visitor:?}: {}", ep.method, ep.path, r.body);
                    }
                    (name, want)
                });
            }
        }
        let e = Env::on(&base);
        let r = send(&e.app, "POST", "/api/login", &[], Some(json!({ "uid": "nobody", "password": "x" })), PEER).await;
        assert!(r.refusal().is_none(), "{name}: the login itself is always reachable: {} {}", r.status, r.body);
    }
    let mut seen = std::collections::BTreeMap::<&str, std::collections::BTreeSet<&str>>::new();
    while let Some(done) = requests.join_next().await {
        let (name, want) = done.unwrap_or_else(|e| std::panic::resume_unwind(e.into_panic()));
        seen.entry(name).or_default().insert(want);
    }
    for (name, _, _) in settings() {
        let seen = &seen[name];
        assert!(seen.contains("allow") && seen.contains("login"), "{name}: {seen:?}");
    }
}

#[tokio::test]
async fn the_page_the_probes_and_the_session_answer_stay_reachable_on_a_private_server() {
    let e = with_access(AccessConfig::preset(Preset::Private));
    for uri in ["/", "/sw.js", "/health", "/api/version", "/api/me"] {
        assert_eq!(send(&e.app, "GET", uri, &[], None, PEER).await.status, StatusCode::OK, "{uri}");
    }
    // readiness answers (503: this test has no database), it is not refused
    assert_eq!(send(&e.app, "GET", "/ready", &[], None, PEER).await.status, StatusCode::SERVICE_UNAVAILABLE);
    let r = send(&e.app, "GET", "/assets/css/none.css", &[], None, PEER).await;
    assert!(r.refusal().is_none() && r.status == StatusCode::NOT_FOUND, "{}", r.status);
    // logging out without a session is an ordinary answer
    assert_eq!(send(&e.app, "POST", "/api/logout", &[], Some(json!({})), PEER).await.status, StatusCode::OK);
    // reading is not: the list, a recipe and a picture need the login, and a login gets past the gate
    for uri in ["/api/recipes", "/api/recipes/x", "/images/ab/x.jpg", "/api/export", "/api/tags"] {
        let r = send(&e.app, "GET", uri, &[], None, PEER).await;
        assert_eq!((r.status, r.refusal(), r.body["error"]["group"].as_str()), (StatusCode::UNAUTHORIZED, Some("login"), Some("read")), "{uri}");
        // a GET needs the cookie only, not the CSRF token
        assert!(send(&e.app, "GET", uri, &e.user.headers()[..1], None, PEER).await.refusal().is_none(), "{uri}");
    }
    // a method the table does not list is not served
    assert_eq!(send(&e.app, "DELETE", "/api/me", &e.admin.headers(), None, PEER).await.status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(send(&e.app, "GET", "/api/nothing-here", &[], None, PEER).await.status, StatusCode::NOT_FOUND);
}

// ----- 3. the token is for /mcp only -----------------------------------------------------------

#[tokio::test]
async fn the_token_works_on_mcp_and_nowhere_on_the_web_api() {
    let e = env(|_| {});
    let token = vec![("authorization", "Bearer test-token".to_string())];
    let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
    let mcp = |headers: Vec<(&'static str, String)>| {
        let mut h = headers;
        h.push(("accept", "application/json, text/event-stream".to_string()));
        h.push(("host", "localhost".to_string()));
        h
    };
    let r = send(&e.app, "POST", "/mcp", &mcp(token.clone()), Some(list.clone()), PEER).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    for (what, headers) in [("no token", vec![]), ("a wrong token", vec![("authorization", "Bearer test-tokem".to_string())]), ("an admin session", e.admin.headers())] {
        assert_eq!(send(&e.app, "POST", "/mcp", &mcp(headers), Some(list.clone()), PEER).await.status, StatusCode::UNAUTHORIZED, "{what}");
    }
    // on the web API the token's holder is a visitor who is not logged in
    for (ep, _) in routes::table() {
        if ep.path == "/api/login" {
            continue;
        }
        let uri = concrete(ep.path);
        let with = send(&e.app, ep.method, &uri, &token, Some(json!({})), PEER).await;
        let open = ep.rule.decide(&AccessConfig::default(), Visitor::Anonymous).allowed();
        assert_eq!(with.refusal().is_none(), open, "{} {uri}: {} {}", ep.method, with.status, with.body);
        if !open {
            assert_eq!(with.status, StatusCode::UNAUTHORIZED, "{} {uri}", ep.method);
            assert!(with.message().contains("The access token is for /mcp only"), "{}", with.body);
        }
    }
    // it does not make an administrator either
    let r = send(&e.app, "GET", "/api/me", &token, None, PEER).await;
    assert_eq!((r.body["uid"].clone(), r.body["admin"].clone(), r.body["can"]["add"].clone()), (Value::Null, json!(false), json!(false)));
    // and smart scaling with it is refused like anyone's
    let r = send(&e.app, "POST", "/api/recipes/x/scale", &token, Some(json!({"mode": "ai", "ingredient": "x", "quantity": "1"})), PEER).await;
    assert_eq!((r.status, r.refusal()), (StatusCode::UNAUTHORIZED, Some("login")), "{}", r.body);
}

// ----- 4. what the visitor may do ----------------------------------------------------------------

#[tokio::test]
async fn me_reports_what_the_visitor_may_do_and_keeps_its_fields() {
    let all = |v: bool| json!({"read": v, "add": v, "modify": v, "remove": v, "note": v, "ai": v, "admin": v, "shopping_read": v, "shopping_write": v, "meal_plan_read": v, "meal_plan_write": v});
    let e = env(|_| {});
    let anon = send(&e.app, "GET", "/api/me", &[], None, PEER).await.body;
    // every field the web UI reads today is still there
    for key in ["uid", "csrf", "admin", "drafts", "images"] {
        assert!(anon.get(key).is_some(), "{key} is missing: {anon}");
    assert!(anon.get("preferences").is_none(), "the colour theme is kept by the browser, not by the server: {anon}");
    }
    assert_eq!((anon["uid"].clone(), anon["csrf"].clone(), anon["admin"].clone()), (Value::Null, Value::Null, json!(false)));
    assert_eq!(anon["can"], json!({"read": true, "add": false, "modify": false, "remove": false, "note": false, "ai": false, "admin": false, "shopping_read": false, "shopping_write": false, "meal_plan_read": false, "meal_plan_write": false}));
    assert_eq!(
        anon["access"],
        json!({"preset": "shared", "login": true, "levels": {"read": "anyone", "add": "user", "modify": "user", "remove": "user", "note": "user", "ai": "user", "admin": "admin", "shopping_read": "user", "shopping_write": "user", "meal_plan_read": "user", "meal_plan_write": "user"}})
    );
    // shopping lists are off unless switched on, and the answer says so to anyone
    assert_eq!(anon["shopping"], json!({"enabled": false, "unit_hint": "off", "offline": false}));
    assert_eq!(anon["meal_plan"], json!({"enabled": false, "week_start": "monday", "home_today": false, "feed_enabled": false}));
    let user = send(&e.app, "GET", "/api/me", &e.user.headers()[..1], None, PEER).await.body;
    assert_eq!((user["uid"].clone(), user["admin"].clone(), user["csrf"].clone()), (json!("bob"), json!(false), json!(e.user.csrf)));
    assert_eq!(user["can"], json!({"read": true, "add": true, "modify": true, "remove": true, "note": true, "ai": true, "admin": false, "shopping_read": true, "shopping_write": true, "meal_plan_read": true, "meal_plan_write": true}));
    let admin = send(&e.app, "GET", "/api/me", &e.admin.headers()[..1], None, PEER).await.body;
    assert_eq!((admin["uid"].clone(), admin["admin"].clone()), (json!("alice"), json!(true)));
    assert_eq!(admin["can"], all(true));

    // a kiosk where anyone may add: the visitor may, without a login
    let e = with_access(AccessConfig::preset(Preset::Kiosk).with(Group::Add, Level::Anyone));
    let anon = send(&e.app, "GET", "/api/me", &[], None, PEER).await.body;
    assert_eq!(anon["can"], json!({"read": true, "add": true, "modify": false, "remove": false, "note": false, "ai": false, "admin": false, "shopping_read": false, "shopping_write": false, "meal_plan_read": false, "meal_plan_write": false}));
    assert_eq!((anon["access"]["preset"].clone(), anon["access"]["levels"]["modify"].clone()), (json!("kiosk"), json!("off")));
    let admin = send(&e.app, "GET", "/api/me", &e.admin.headers()[..1], None, PEER).await.body;
    assert_eq!(
        admin["can"],
        json!({"read": true, "add": true, "modify": false, "remove": false, "note": false, "ai": true, "admin": true, "shopping_read": false, "shopping_write": false, "meal_plan_read": false, "meal_plan_write": false}),
        "off is off for an administrator too"
    );

    // a kitchen tablet: the lists open to anyone, set explicitly, and switched on
    let e = env(|c| {
        c.access = AccessConfig::preset(Preset::Kiosk).with(Group::ShoppingRead, Level::Anyone).with(Group::ShoppingWrite, Level::Anyone);
        c.shopping.enabled = true;
        c.shopping.unit_hint = simmer::features::UnitHint::Metric;
    });
    let anon = send(&e.app, "GET", "/api/me", &[], None, PEER).await.body;
    assert_eq!((anon["can"]["shopping_read"].clone(), anon["can"]["shopping_write"].clone(), anon["can"]["add"].clone()), (json!(true), json!(true), json!(false)));
    assert_eq!(anon["shopping"], json!({"enabled": true, "unit_hint": "metric", "offline": false}));

    // private: nothing without a login, and the answer itself is still given
    let e = with_access(AccessConfig::preset(Preset::Private));
    let anon = send(&e.app, "GET", "/api/me", &[], None, PEER).await.body;
    assert_eq!((anon["can"].clone(), anon["access"]["preset"].clone()), (all(false), json!("private")));

    // no session key: nobody can log in, and the answer says so
    let mut cfg = Config::for_tests(DEAD_DB);
    cfg.session_secret = None;
    let app = routes::app(AppService::from_parts(sqlx::postgres::PgPoolOptions::new().connect_lazy(DEAD_DB).unwrap().into(), cfg));
    assert_eq!(send(&app, "GET", "/api/me", &[], None, PEER).await.body["access"]["login"], json!(false));
}

// ----- 5. smart scaling asks for the AI group ----------------------------------------------------

#[tokio::test]
async fn smart_scaling_needs_the_ai_group_and_plain_scaling_does_not() {
    let ai = json!({"mode": "ai", "ingredient": "x", "quantity": "1"});
    let linear = json!({"mode": "linear", "ingredient": "x", "quantity": "1"});
    let scale = "/api/recipes/x/scale";
    let e = env(|_| {});
    assert!(send(&e.app, "POST", scale, &[], Some(linear.clone()), PEER).await.refusal().is_none(), "plain scaling is part of reading");
    let r = send(&e.app, "POST", scale, &[], Some(ai.clone()), PEER).await;
    assert_eq!((r.refusal(), r.body["error"]["group"].as_str()), (Some("login"), Some("ai")), "{}", r.body);
    assert!(send(&e.app, "POST", scale, &e.user.headers(), Some(ai.clone()), PEER).await.refusal().is_none());

    let e = with_access(AccessConfig::default().with(Group::Ai, Level::Admin));
    assert_eq!(send(&e.app, "POST", scale, &e.user.headers(), Some(ai.clone()), PEER).await.refusal(), Some("forbidden"));
    assert!(send(&e.app, "POST", scale, &e.admin.headers(), Some(ai.clone()), PEER).await.refusal().is_none());
    assert!(send(&e.app, "POST", scale, &e.user.headers(), Some(linear.clone()), PEER).await.refusal().is_none());

    let e = with_access(AccessConfig::default().with(Group::Ai, Level::Off));
    let r = send(&e.app, "POST", scale, &e.admin.headers(), Some(ai), PEER).await;
    assert_eq!((r.status, r.code(), r.refusal()), (StatusCode::FORBIDDEN, "switched_off", Some("off")), "{}", r.body);
    assert!(send(&e.app, "POST", scale, &[], Some(linear), PEER).await.refusal().is_none());
}

/// The draft route needs `add`. Only a draft that needs the AI also needs `ai`: the route
/// stays reachable for a web link without it (whose page may carry structured recipe data).
#[tokio::test]
async fn a_draft_needs_the_ai_group_only_when_it_needs_the_ai() {
    let text = json!({"source": "text", "text": "Garlic toast. Toast bread, rub with garlic."});
    let link = json!({"source": "url", "url": "http://127.0.0.1:9/recipe"});
    let draft = "/api/recipes/draft";

    let e = with_access(AccessConfig::default().with(Group::Ai, Level::Off));
    let r = send(&e.app, "POST", draft, &e.user.headers(), Some(text.clone()), PEER).await;
    assert_eq!((r.status, r.code(), r.refusal(), r.body["error"]["group"].as_str()), (StatusCode::FORBIDDEN, "switched_off", Some("off"), Some("ai")), "{}", r.body);
    // the link is looked at (and refused for its private address), not turned away for the ai group
    let r = send(&e.app, "POST", draft, &e.user.headers(), Some(link.clone()), PEER).await;
    assert_eq!((r.refusal(), r.code()), (None, "url_not_allowed"), "{}", r.body);

    let e = with_access(AccessConfig::default().with(Group::Ai, Level::Admin));
    assert_eq!(send(&e.app, "POST", draft, &e.user.headers(), Some(text.clone()), PEER).await.refusal(), Some("forbidden"));
    assert!(send(&e.app, "POST", draft, &e.admin.headers(), Some(text.clone()), PEER).await.refusal().is_none());

    // and without the add group nothing is drafted at all
    let e = with_access(AccessConfig::default().with(Group::Add, Level::Admin));
    assert_eq!(send(&e.app, "POST", draft, &e.user.headers(), Some(link), PEER).await.refusal(), Some("forbidden"));
}

/// "Log in" is the answer only where a login would help. Where AI drafts are switched off or
/// not set up, a visitor without the `ai` group is told that, like everybody else.
#[tokio::test]
async fn a_draft_that_cannot_use_the_ai_says_so_also_to_a_visitor_without_the_ai_group() {
    let text = json!({"source": "text", "text": "Garlic toast. Toast bread, rub with garlic."});
    let picture = json!({"source": "image", "images": [{"media_type": "image/png", "data": png_base64()}]});
    let variation = json!({"source": "variation", "recipe": "x", "instruction": "less salt"});
    let draft = "/api/recipes/draft";
    // anybody may add, the AI is for people who are logged in: a server set up without accounts
    let open = || AccessConfig::preset(Preset::Kiosk).with(Group::Add, Level::Anyone);
    let anon = h(&[J]);

    // the AI is set up: logging in would help, and the answer says so
    let e = env(|c| {
        c.access = open();
        c.llm_vision_model = Some("test-vision".into());
    });
    for body in [&text, &picture, &variation] {
        let r = send(&e.app, "POST", draft, &anon, Some(body.clone()), PEER).await;
        assert_eq!((r.status, r.refusal(), r.body["error"]["group"].as_str()), (StatusCode::UNAUTHORIZED, Some("login"), Some("ai")), "{body}: {}", r.body);
    }

    // switched off, by the master switch or by the feature's own: 403 feature_off, not "log in"
    for (off, setting) in [(AiSwitches { enabled: false, ..Default::default() }, "ai.enabled"), (AiSwitches { drafts: false, ..Default::default() }, "ai.features.drafts")] {
        let e = env(|c| {
            c.access = open();
            c.llm_vision_model = Some("test-vision".into());
            c.ai = off.clone();
        });
        for body in [&text, &picture, &variation] {
            let r = send(&e.app, "POST", draft, &anon, Some(body.clone()), PEER).await;
            assert_eq!((r.status, r.code(), r.refusal(), r.body["error"]["feature"].as_str()), (StatusCode::FORBIDDEN, "feature_off", None, Some("drafts")), "{body}: {}", r.body);
            assert!(r.body["error"]["message"].as_str().unwrap().contains(setting), "{}", r.body);
        }
    }
    // a variation needs Ask too: that switch is named when it is the one that is off
    let e = env(|c| {
        c.access = open();
        c.ai.ask = false;
    });
    let r = send(&e.app, "POST", draft, &anon, Some(variation.clone()), PEER).await;
    assert_eq!((r.code(), r.body["error"]["feature"].as_str()), ("feature_off", Some("ask")), "{}", r.body);

    // no model is configured: 503, with the reason
    let e = env(|c| {
        c.access = open();
        c.llm_model = String::new();
        c.llm_vision_model = None;
    });
    for (body, reason) in [(&text, "no AI model is configured"), (&picture, "vision model"), (&variation, "not set up")] {
        let r = send(&e.app, "POST", draft, &anon, Some(body.clone()), PEER).await;
        assert_eq!((r.status, r.code(), r.refusal()), (StatusCode::SERVICE_UNAVAILABLE, "unavailable", None), "{body}: {}", r.body);
        assert!(r.body["error"]["message"].as_str().unwrap().contains(reason), "{}", r.body);
    }
    // a vision model without a text model: pictures could be read, so for them "log in" is the answer
    let e = env(|c| {
        c.access = open();
        c.llm_model = String::new();
        c.llm_vision_model = Some("test-vision".into());
    });
    let r = send(&e.app, "POST", draft, &anon, Some(picture.clone()), PEER).await;
    assert_eq!((r.status, r.refusal()), (StatusCode::UNAUTHORIZED, Some("login")), "{}", r.body);
    assert_eq!(send(&e.app, "POST", draft, &anon, Some(text.clone()), PEER).await.code(), "unavailable");
}

/// Import from web addresses needs `add`; the model needs `ai`, as on the draft route. A
/// visitor who may add but may not use the AI gets the pages that carry recipe data, and the
/// others as failed items that say why: the model is not asked. Where the `ai` group is open to
/// the same visitor, the same list goes to the model.
#[tokio::test]
async fn a_batch_of_web_addresses_reaches_the_model_only_for_the_ai_group() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    const WITH_DATA: &str = r#"<!doctype html><html><head><title>Flatbread</title><script type="application/ld+json">{"@context":"https://schema.org","@type":"Recipe","name":"Flatbread","recipeYield":"2","recipeIngredient":["2 cups flour","1 cup water"],"recipeInstructions":[{"@type":"HowToStep","text":"Mix the flour and the water."},{"@type":"HowToStep","text":"Bake for 10 minutes."}]}</script></head><body>x</body></html>"#;
    const WITHOUT_DATA: &str = "<html><head><title>Soup</title></head><body><article><h1>Soup</h1><ul><li>1 onion</li><li>2 carrots</li><li>1 l stock</li></ul><p>Chop the onion and carrots, simmer in the stock for 20 minutes.</p></article></body></html>";
    // the pages, and a model that counts what it is asked
    let calls: Arc<AtomicUsize> = Arc::default();
    let c = calls.clone();
    let html = |s: &'static str| move || async move { ([("content-type", "text/html; charset=utf-8")], s) };
    let stubs = Router::new()
        .route("/flatbread", axum::routing::get(html(WITH_DATA)))
        .route("/soup", axum::routing::get(html(WITHOUT_DATA)))
        .route(
            "/v1/chat/completions",
            axum::routing::post(move || {
                c.fetch_add(1, Ordering::SeqCst);
                let recipe = json!({"title": "Soup", "servings": null, "source": null, "tags": [], "categories": [], "body": "Chop the @onion{1} and @carrots{2}, simmer in the @stock{1%l} for ~{20%minutes}.\n"});
                let content = json!({"recipe": recipe, "warnings": []}).to_string();
                async move { ([("content-type", "application/json")], json!({"choices": [{"message": {"role": "assistant", "content": content}}]}).to_string()) }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, stubs).await.unwrap() });
    let urls = json!({ "urls": [format!("{base}/flatbread"), format!("{base}/soup")] });
    let anon = h(&[J]);

    // nobody is logged in; `ai`: the level of the AI group on this server
    let read = |ai: Level| {
        let (urls, anon, base) = (urls.clone(), anon.clone(), base.clone());
        async move {
            let tmp = tempfile::tempdir().unwrap();
            let e = env(|c| {
                c.data_dir = tmp.path().to_path_buf();
                c.repo_dir = tmp.path().join("repo");
                c.drafts.url_allow_private = true;
                c.llm_base_url = format!("{base}/v1");
                c.llm_base_url_fallback = String::new();
                c.access = AccessConfig::preset(Preset::Kiosk).with(Group::Add, Level::Anyone).with(Group::Ai, ai);
            });
            let r = send(&e.app, "POST", "/api/backup/import/urls", &anon, Some(urls), PEER).await;
            assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
            let progress = format!("/api/backup/import/{}/progress", r.body["upload"]["id"].as_str().unwrap());
            for _ in 0..300 {
                let r = send(&e.app, "GET", &progress, &anon, None, PEER).await;
                assert_eq!(r.status, StatusCode::OK, "{}", r.body);
                if r.body["state"] != "reading" {
                    return r.body;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            panic!("the batch was still being read after 30 s");
        }
    };

    // anybody may add, the AI is for people who are logged in: a server set up without accounts
    let p = read(Level::User).await;
    assert_eq!(p["state"], "ready", "{p}");
    assert_eq!((p["items"][0]["status"].as_str(), p["items"][0]["method"].as_str()), (Some("done"), Some("structured_data")), "{p}");
    assert_eq!(p["items"][1]["status"], "failed", "{p}");
    let reason = p["items"][1]["reason"].as_str().unwrap();
    assert!(reason.contains("AI model") && reason.contains("may not use") && reason.contains("access group ai"), "{reason}");
    assert_eq!(calls.load(Ordering::SeqCst), 0, "nothing of this visitor's batch goes to the model");

    let p = read(Level::Anyone).await;
    assert_eq!((p["items"][1]["status"].as_str(), p["items"][1]["method"].as_str()), (Some("done"), Some("ai")), "{p}");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

/// Where anybody may add, the reads of an import are open to everyone too, and they are
/// answered only to the one who started it. A logged-in user's batch is theirs there as well:
/// the gate looks at the session for these reads, so the user is not taken for a visitor.
#[tokio::test]
async fn a_logged_in_user_follows_their_own_batch_where_adding_is_open_to_everyone() {
    let tmp = tempfile::tempdir().unwrap();
    let e = env(|c| {
        c.data_dir = tmp.path().to_path_buf();
        c.repo_dir = tmp.path().join("repo");
        c.drafts.url_allow_private = true;
        c.access = AccessConfig::preset(Preset::Kiosk).with(Group::Add, Level::Anyone);
    });
    // nothing listens there: the address fails at once, which is all this batch needs
    let urls = json!({ "urls": ["http://127.0.0.1:9/recipe"] });
    let anon = h(&[J]);
    for (who, other) in [(e.user.headers(), anon.clone()), (anon.clone(), e.user.headers())] {
        let r = send(&e.app, "POST", "/api/backup/import/urls", &who, Some(urls.clone()), PEER).await;
        assert_eq!(r.status, StatusCode::ACCEPTED, "{}", r.body);
        let progress = format!("/api/backup/import/{}/progress", r.body["upload"]["id"].as_str().unwrap());
        let r = send(&e.app, "GET", &progress, &who, None, PEER).await;
        assert_eq!((r.status, r.body["total"].as_u64()), (StatusCode::OK, Some(1)), "the one who started it: {}", r.body);
        // and nobody else's
        assert_eq!(send(&e.app, "GET", &progress, &other, None, PEER).await.status, StatusCode::NOT_FOUND);
    }
}

fn png_base64() -> String {
    use base64::Engine;
    let img = image::RgbImage::from_fn(64, 48, |x, y| image::Rgb([(x * 3) as u8, (y * 5) as u8, 120]));
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img).write_to(&mut out, image::ImageFormat::Png).unwrap();
    base64::engine::general_purpose::STANDARD.encode(out.into_inner())
}

// ----- 6. open editing --------------------------------------------------------------------------

const J: (&str, &str) = ("content-type", "application/json");

fn h(pairs: &[(&'static str, &str)]) -> Vec<(&'static str, String)> {
    pairs.iter().map(|(k, v)| (*k, v.to_string())).collect()
}

fn open_adding(limit: u32) -> AccessConfig {
    let mut a = AccessConfig::preset(Preset::Kiosk).with(Group::Add, Level::Anyone).with(Group::Remove, Level::Anyone);
    a.open_write_limit = limit;
    a
}

#[tokio::test]
async fn a_change_without_a_login_must_not_come_from_another_site() {
    let e = with_access(open_adding(1000));
    let recipe = &json!({"cook": ">> title: Soup\n\nBoil.\n"});
    let app = &e.app;
    let post = move |headers: Vec<(&'static str, String)>| async move { send(app, "POST", "/api/recipes", &headers, Some(recipe.clone()), PEER).await };
    let through = |r: &Reply| r.status != StatusCode::FORBIDDEN && r.status != StatusCode::UNAUTHORIZED && r.status != StatusCode::TOO_MANY_REQUESTS;

    // a script, and the server's own page (same host in Origin, or in Referer when there is no Origin)
    assert!(through(&post(h(&[J])).await));
    assert!(through(&post(h(&[J, ("host", "kitchen.local:8080"), ("origin", "http://kitchen.local:8080")])).await));
    assert!(through(&post(h(&[J, ("host", "kitchen.local:8080"), ("referer", "http://kitchen.local:8080/#/new")])).await));
    assert!(through(&post(h(&[J, ("host", "kitchen.local:8080"), ("origin", "http://kitchen.local:8080"), ("sec-fetch-site", "same-origin")])).await));

    // another site's page
    for headers in [
        h(&[J, ("host", "kitchen.local:8080"), ("origin", "https://evil.example")]),
        h(&[J, ("host", "kitchen.local:8080"), ("origin", "null")]),
        h(&[J, ("host", "kitchen.local:8080"), ("referer", "https://evil.example/page")]),
        h(&[J, ("host", "kitchen.local:8080"), ("sec-fetch-site", "cross-site")]),
    ] {
        let r = post(headers.clone()).await;
        assert_eq!((r.status, r.code()), (StatusCode::FORBIDDEN, "forbidden"), "{headers:?}: {}", r.body);
        assert!(r.message().contains("another web site"), "{}", r.body);
    }
    // a plain form (the three content types a form can send), and a body-less request with no header of its own
    for ct in ["application/x-www-form-urlencoded", "multipart/form-data; boundary=x", "text/plain"] {
        let r = post(h(&[("content-type", ct)])).await;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "{ct}");
        assert!(r.message().contains("plain web form"), "{}", r.body);
    }
    let del = move |headers: Vec<(&'static str, String)>| async move { send(app, "DELETE", "/api/recipes/x?expected_revision=abc", &headers, None, PEER).await };
    assert_eq!(del(vec![]).await.status, StatusCode::FORBIDDEN);
    assert!(through(&del(h(&[("idempotency-key", "k1")])).await), "the web UI's delete carries Idempotency-Key");
    assert!(through(&del(h(&[("x-requested-with", "fetch")])).await));
    let upload = move |headers: Vec<(&'static str, String)>| async move { send(app, "POST", "/api/import/upload", &headers, None, PEER).await };
    assert_eq!(upload(h(&[("content-type", "multipart/form-data; boundary=x")])).await.status, StatusCode::FORBIDDEN);
    assert!(through(&upload(h(&[("content-type", "multipart/form-data; boundary=x"), ("x-requested-with", "fetch")])).await));

    // a logged-in user's browser sent across sites has no CSRF token: it counts as nobody, and is refused the same way
    let mut forged = h(&[J, ("host", "kitchen.local:8080"), ("origin", "https://evil.example")]);
    forged.push(("cookie", e.user.cookie.clone()));
    assert_eq!(post(forged).await.status, StatusCode::FORBIDDEN);

    // what stays closed stays closed, and reading is not affected
    let r = send(&e.app, "PUT", "/api/recipes/x", &h(&[J]), Some(json!({})), PEER).await;
    assert_eq!(r.refusal(), Some("off"));
    let r = send(&e.app, "GET", "/api/recipes", &h(&[("host", "kitchen.local"), ("origin", "https://evil.example")]), None, PEER).await;
    assert!(through(&r) && r.refusal().is_none());
    let r = send(&e.app, "POST", "/api/recipes/preview", &h(&[J, ("host", "kitchen.local"), ("origin", "https://evil.example")]), Some(json!({"cook": "x"})), PEER).await;
    assert_eq!(r.status, StatusCode::OK, "a preview changes nothing");

    // with PUBLIC_ORIGIN that is the address to match
    let e = env(|c| {
        c.access = open_adding(1000);
        c.security.public_origin = Some("https://recipes.example".into());
    });
    let app = &e.app;
    let post = move |headers: Vec<(&'static str, String)>| async move { send(app, "POST", "/api/recipes", &headers, Some(recipe.clone()), PEER).await };
    assert!(through(&post(h(&[J, ("host", "recipes.example"), ("origin", "https://recipes.example")])).await));
    assert!(through(&post(h(&[J, ("host", "recipes.example")])).await), "no Origin: not a browser");
    assert_eq!(post(h(&[J, ("host", "recipes.example"), ("origin", "http://recipes.example")])).await.status, StatusCode::FORBIDDEN);
    assert_eq!(post(h(&[J, ("host", "recipes.example"), ("origin", "https://evil.example")])).await.status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn changes_without_a_login_are_limited_per_address() {
    let e = with_access(open_adding(3));
    let recipe = json!({"cook": ">> title: Soup\n\nBoil.\n"});
    let a = "192.168.1.20:50000";
    for i in 0..3 {
        let r = send(&e.app, "POST", "/api/recipes", &[], Some(recipe.clone()), a).await;
        assert_ne!(r.status, StatusCode::TOO_MANY_REQUESTS, "change {i}");
    }
    let r = send(&e.app, "POST", "/api/recipes", &[], Some(recipe.clone()), a).await;
    assert_eq!((r.status, r.code()), (StatusCode::TOO_MANY_REQUESTS, "busy"), "{}", r.body);
    let wait: u64 = r.retry_after.as_deref().expect("Retry-After").parse().unwrap();
    assert!((1..=60).contains(&wait), "{wait}");
    // the same address on another port is the same client; deleting counts in the same total
    let r = send(&e.app, "DELETE", "/api/recipes/x", &h(&[("idempotency-key", "k")]), None, "192.168.1.20:50001").await;
    assert_eq!(r.status, StatusCode::TOO_MANY_REQUESTS);
    // another address has its own count
    assert_ne!(send(&e.app, "POST", "/api/recipes", &[], Some(recipe.clone()), "192.168.1.21:50000").await.status, StatusCode::TOO_MANY_REQUESTS);
    // a refused request (another site's) is not counted, reading is not limited, and a login is not limited
    for _ in 0..5 {
        let r = send(&e.app, "POST", "/api/recipes", &h(&[J, ("host", "k"), ("origin", "http://evil.example")]), Some(recipe.clone()), "192.168.1.22:1").await;
        assert_eq!(r.status, StatusCode::FORBIDDEN);
        assert_eq!(send(&e.app, "GET", "/api/version", &[], None, a).await.status, StatusCode::OK);
        assert_ne!(send(&e.app, "POST", "/api/recipes", &e.user.headers(), Some(recipe.clone()), a).await.status, StatusCode::TOO_MANY_REQUESTS);
    }
    assert_ne!(send(&e.app, "POST", "/api/recipes", &[], Some(recipe.clone()), "192.168.1.22:1").await.status, StatusCode::TOO_MANY_REQUESTS);

    // behind a trusted proxy the limit follows the forwarded client address, not the proxy's
    let e = env(|c| {
        c.access = open_adding(1);
        c.security.trusted_proxies = vec![simmer::config::IpNet::parse("127.0.0.1").unwrap()];
    });
    let (app, recipe) = (&e.app, &recipe);
    let via = move |client: &'static str| async move { send(app, "POST", "/api/recipes", &h(&[J, ("x-forwarded-for", client)]), Some(recipe.clone()), "127.0.0.1:9").await };
    assert_ne!(via("203.0.113.5").await.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(via("203.0.113.5").await.status, StatusCode::TOO_MANY_REQUESTS);
    assert_ne!(via("203.0.113.6").await.status, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn a_visitor_s_change_is_saved_and_attributed_to_a_visitor() {
    let _g = DB_LOCK.lock().await;
    let Some(fx) = Fx::with(&[("soup.cook", "---\ntitle: Soup\n---\nBoil @water{1%l}.\n")], |c| {
        c.access = AccessConfig::preset(Preset::Kiosk).with(Group::Add, Level::Anyone).with(Group::Note, Level::Anyone);
    })
    .await
    else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let app = routes::app(fx.svc.clone());
    let n = fx.commit_count();
    let r = send(&app, "POST", "/api/recipes", &h(&[("idempotency-key", "visitor-1")]), Some(json!({"cook": ">> title: Stew\n\nSimmer.\n"})), PEER).await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.body);
    assert_eq!(fx.commit_count(), n + 1);
    let trailers = fx.last_trailers();
    assert!(trailers.contains("Recipe-Server-Caller: visitor") && !trailers.contains("Created-by"), "{trailers}");
    // whoever may change something may ask what became of the change
    let r = send(&app, "GET", "/api/operations/visitor-1", &[], None, PEER).await;
    assert_eq!((r.status, r.body["status"].as_str()), (StatusCode::OK, Some("saved")), "{}", r.body);
    // a note, without a name in its line
    let r = send(&app, "POST", "/api/recipes/soup/notes", &[], Some(json!({"text": "More salt."})), PEER).await;
    assert_eq!(r.status, StatusCode::OK, "{}", r.body);
    assert!(fx.remote_file("soup.cook").unwrap().contains(": More salt.\n") || fx.remote_file("soup.cook").unwrap().contains("More salt."), "{:?}", fx.remote_file("soup.cook"));
    // changing and deleting stay off, for the visitor and for anyone
    let r = send(&app, "DELETE", "/api/recipes/soup?expected_revision=x", &h(&[("idempotency-key", "visitor-2")]), None, PEER).await;
    assert_eq!((r.status, r.code()), (StatusCode::FORBIDDEN, "switched_off"));
    assert_eq!(fx.commit_count(), n + 2);
}

// ----- 7. the settings -------------------------------------------------------------------------

const DB: (&str, &str) = ("DATABASE_URL", "postgres://simmer:pw@db.example.org/simmer");

fn loaded(config: &str, vars: &[(&str, &str)]) -> anyhow::Result<simmer::config::Loaded> {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.toml"), config).unwrap();
    let mut env: std::collections::HashMap<String, String> = vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    env.insert(DB.0.into(), DB.1.into());
    load_from(&simmer::config::load::Options { data_dir: Some(dir.path().to_path_buf()), config: None }, &env)
}

fn levels(a: &AccessConfig) -> String {
    Group::ALL.iter().map(|g| a.level(*g).name()).collect::<Vec<_>>().join(" ")
}

#[test]
fn the_access_table_of_the_config_file() {
    // nothing set: today's behaviour, which is the preset `shared`
    let l = loaded("version = 1\n", &[]).unwrap();
    assert_eq!(l.config.access, AccessConfig::default());
    assert_eq!(l.config.access, AccessConfig::preset(Preset::Shared));
    assert_eq!((l.config.access.preset, levels(&l.config.access).as_str()), (Preset::Shared, "anyone user user user user user admin user user user user"));
    assert_eq!((l.config.access.open_write_limit, l.config.access.open_write_window_secs), (60, 60));
    assert!(!l.warnings.iter().any(|w| w.contains("access") || w.contains("open editing")), "{:?}", l.warnings);
    assert_eq!(Config::for_tests("postgres://x").access, AccessConfig::default());

    // a preset sets the defaults, a group's key overrides it
    let l = loaded("version = 1\n[access]\npreset = \"kiosk\"\nadd = \"anyone\"\nnote = \"user\"\nopen_write_limit = 10\nopen_write_window_secs = 120\n", &[]).unwrap();
    assert_eq!((l.config.access.preset, levels(&l.config.access).as_str()), (Preset::Kiosk, "anyone anyone off off user user admin off off off off"));
    assert_eq!((l.config.access.open_write_limit, l.config.access.open_write_window_secs), (10, 120));
    let w = l.warnings.join("\n");
    assert!(w.contains("open editing: people who are not logged in may change recipes (access: add = anyone)") && w.contains("limited to 10 per 120 seconds"), "{w}");
    assert!(w.contains("open editing without PUBLIC_ORIGIN"), "{w}");
    let l = loaded("version = 1\n[access]\npreset = \"private\"\n", &[]).unwrap();
    assert_eq!(levels(&l.config.access), "user user user user user user admin user user user user");
    // the shopping lists: never anyone through a preset, also in a kiosk where reading is open;
    // an administrator may open them, which is warned about like other open changes
    let l = loaded("version = 1\n[access]\npreset = \"kiosk\"\n", &[]).unwrap();
    assert_eq!((l.config.access.level(Group::ShoppingRead), l.config.access.level(Group::ShoppingWrite)), (Level::Off, Level::Off));
    let l = loaded("version = 1\n[access]\npreset = \"private\"\nshopping_read = \"anyone\"\nshopping_write = \"anyone\"\n", &[("SIMMER_PUBLIC_ORIGIN", "https://recipes.example.org")]).unwrap();
    assert_eq!(levels(&l.config.access), "user user user user user user admin anyone anyone user user");
    let w = l.warnings.join("\n");
    assert!(w.contains("open editing: people who are not logged in may change the shopping lists (access: shopping_write = anyone)"), "{w}");
    assert!(w.contains("shopping_read = anyone: people who are not logged in may see the shopping lists"), "{w}");
    assert!(!w.contains("more people than read"), "{w}");
    // the meal plan: the same, in its own words
    let l = loaded("version = 1\n[access]\npreset = \"kiosk\"\n", &[]).unwrap();
    assert_eq!((l.config.access.level(Group::MealPlanRead), l.config.access.level(Group::MealPlanWrite)), (Level::Off, Level::Off));
    let l = loaded("version = 1\n[access]\npreset = \"private\"\nmeal_plan_read = \"anyone\"\nmeal_plan_write = \"anyone\"\n", &[("SIMMER_PUBLIC_ORIGIN", "https://recipes.example.org")]).unwrap();
    assert_eq!(levels(&l.config.access), "user user user user user user admin user user anyone anyone");
    let w = l.warnings.join("\n");
    assert!(w.contains("open editing: people who are not logged in may change the meal plan (access: meal_plan_write = anyone)"), "{w}");
    assert!(w.contains("meal_plan_read = anyone: people who are not logged in may see the meal plan"), "{w}");
    assert!(!w.contains("more people than read"), "{w}");
    let l = loaded("version = 1\n", &[("SIMMER_ACCESS_SHOPPING_WRITE", "admin")]).unwrap();
    assert_eq!(l.config.access.level(Group::ShoppingWrite), Level::Admin);
    assert!(loaded("version = 1\n[access]\nshopping_read = \"everybody\"\n", &[]).unwrap_err().to_string().contains("ACCESS_SHOPPING_READ"));

    // a variable wins over the file
    let l = loaded("version = 1\n[access]\npreset = \"kiosk\"\nadd = \"anyone\"\n", &[("SIMMER_ACCESS_ADD", "admin"), ("SIMMER_ACCESS_PRESET", "private")]).unwrap();
    assert_eq!((l.config.access.preset, levels(&l.config.access).as_str()), (Preset::Private, "user admin user user user user admin user user user user"));

    // refused at start
    for (config, needle) in [
        ("[access]\nadmin = \"anyone\"\n", "ACCESS_ADMIN=anyone is refused"),
        ("[access]\npreset = \"open\"\n", "is not a preset (use kiosk, shared or private)"),
        ("[access]\nremove = \"everybody\"\n", "is not an access level (use anyone, user, admin or off)"),
        ("[access]\nopen_write_limit = 0\n", "ACCESS_OPEN_WRITE_LIMIT must be at least 1"),
        ("[access]\nwrite = \"user\"\n", "write"),
    ] {
        let e = loaded(&format!("version = 1\n{config}"), &[]).err().unwrap_or_else(|| panic!("{config} should be refused")).to_string();
        assert!(e.contains(needle), "{config}: {e}");
    }
    assert!(loaded("version = 1\n", &[("SIMMER_ACCESS_ADMIN", "anyone")]).is_err());
}

#[test]
fn check_config_shows_the_levels_and_refuses_open_admin_features() {
    let check = |config: &str| {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("config.toml"), config).unwrap();
        let env = [(DB.0.to_string(), DB.1.to_string())].into_iter().collect();
        doc::check(&simmer::config::load::Options { data_dir: Some(dir.path().to_path_buf()), config: None }, &env)
    };
    let (text, ok) = check("version = 1\n[access]\npreset = \"kiosk\"\nnote = \"anyone\"\n");
    assert!(ok, "{text}");
    assert!(text.contains("Who may do what (preset kiosk):"), "{text}");
    let line = |group: &str| text.lines().find(|l| l.trim_start().starts_with(group) && !l.contains('=')).map(|l| l.split_whitespace().collect::<Vec<_>>().join(" ")).unwrap_or_default();
    assert_eq!((line("read"), line("add"), line("note"), line("ai"), line("admin")), ("read anyone".into(), "add off".into(), "note anyone".into(), "ai user".into(), "admin admin".into()), "{text}");
    assert_eq!((line("shopping_read"), line("shopping_write")), ("shopping_read off".into(), "shopping_write off".into()), "{text}");
    assert!(text.contains("open editing: people who are not logged in may change recipes (access: note = anyone)"), "{text}");

    let (text, ok) = check("version = 1\n[access]\nadmin = \"anyone\"\n");
    assert!(!ok, "{text}");
    assert!(text.contains("The settings are NOT valid") && text.contains("ACCESS_ADMIN=anyone is refused"), "{text}");
}
