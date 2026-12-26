//! AI feature switches (`[ai] enabled`, `[ai.features]`; src/features.rs).
//!
//! The "AI host" is one stub on 127.0.0.1 that answers the text model and the picture model
//! and counts every request it gets, so "nothing was sent to the AI host" is a number. The
//! REST endpoints are called through the route table without the login gate (the switches
//! are below it); the MCP tools through `/mcp` with the token. Tests that need recipes use a
//! throwaway repository and `TEST_DATABASE_URL` (they skip when it is unset).

use std::io::Cursor;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::config::{Config, ImageGenConfig};
use simmer::features::{AiSwitches, Availability, Feature};
use simmer::models::{ScaleMode, ScaleRequest};
use simmer::routes;
use simmer::service::AppService;
use tokio::net::TcpListener;
use tower::ServiceExt;

mod common;
use common::*;

static DB_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const SOUP: &str = "---\ntitle: Leek soup\ntags: [soup]\n---\n\nMelt @butter{30%g} in a #pot{}. Add @leeks{3}(sliced).\n\nPour in @water{1%l} and simmer ~{20%minutes}.\n";

const PAGE: &str = r#"<html><head><script type="application/ld+json">{"@type":"Recipe","name":"Garlic Toast","recipeYield":"2",
 "recipeIngredient":["4 slices bread","2 cloves garlic","3 tbsp butter"],
 "recipeInstructions":["Mash the garlic into the butter.","Spread on the bread and toast."]}</script></head><body></body></html>"#;
const PLAIN_PAGE: &str = "<html><head><title>Granny's Soup</title></head><body><article><h1>Granny's Soup</h1><ul><li>1 onion</li><li>2 carrots</li></ul>\
<p>Chop the onion and carrots, simmer in the stock for 20 minutes, then serve it hot.</p></article></body></html>";

fn png() -> Vec<u8> {
    let img = image::RgbImage::from_fn(64, 48, |x, y| image::Rgb([(x * 3) as u8, (y * 5) as u8, 120]));
    let mut out = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img).write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

/// The AI host: text model, picture model, and two web pages (which are not AI). `hits`
/// counts the requests to the two model endpoints and to any path that is not a page.
struct AiHost {
    origin: String,
    hits: Arc<AtomicUsize>,
}

impl AiHost {
    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }
}

async fn ai_host() -> AiHost {
    let hits: Arc<AtomicUsize> = Arc::default();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let (h1, h2, h3) = (hits.clone(), hits.clone(), hits.clone());
    let app = axum::Router::new()
        .route(
            "/v1/chat/completions",
            axum::routing::post(move || {
                h1.fetch_add(1, Ordering::SeqCst);
                async { ([("content-type", "application/json")], json!({"choices": [{"message": {"role": "assistant", "content": "Use a little less salt."}}]}).to_string()) }
            }),
        )
        .route(
            "/v1/images/generations",
            axum::routing::post(move || {
                h2.fetch_add(1, Ordering::SeqCst);
                async { ([("content-type", "application/json")], json!({"created": 1, "data": [{"b64_json": b64(&png())}]}).to_string()) }
            }),
        )
        .route("/page", axum::routing::get(|| async { ([("content-type", "text/html")], PAGE) }))
        .route("/plain", axum::routing::get(|| async { ([("content-type", "text/html")], PLAIN_PAGE) }))
        .fallback(move || {
            h3.fetch_add(1, Ordering::SeqCst);
            async { StatusCode::NOT_FOUND }
        });
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    AiHost { origin, hits }
}

/// Every model configured on the stub host; the switches are what a test varies.
fn configure(c: &mut Config, host: &AiHost, switches: AiSwitches) {
    c.llm_base_url = format!("{}/v1", host.origin);
    c.llm_base_url_fallback = String::new();
    c.llm_model = "text-test".into();
    c.llm_vision_model = Some("vision-test".into());
    c.image_gen = ImageGenConfig { base_url: Some(format!("{}/v1", host.origin)), model: Some("picture-test".into()), ..Default::default() };
    c.drafts.url_allow_private = true;
    c.ai = switches;
}

fn only_off(f: Feature) -> AiSwitches {
    let mut s = AiSwitches::default();
    match f {
        Feature::Ask => s.ask = false,
        Feature::SmartScale => s.smart_scale = false,
        Feature::Drafts => s.drafts = false,
        Feature::PictureGen => s.picture_gen = false,
        Feature::Shopping => s.shopping = false,
        Feature::PlanSuggest => s.plan_suggest = false,
    }
    s
}

fn lazy_service(cfg: Config) -> AppService {
    let pool = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(300)).connect_lazy(&cfg.database_url).unwrap().into();
    AppService::from_parts(pool, cfg)
}

/// A request to the REST routes, without the login gate.
async fn api(svc: &AppService, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
    let mut b = Request::builder().method(method).uri(uri);
    if !body.is_null() {
        b = b.header("content-type", "application/json");
    }
    let req = b.body(if body.is_null() { Body::empty() } else { Body::from(body.to_string()) }).unwrap();
    let resp = routes::api_router(svc.clone()).oneshot(req).await.unwrap();
    let st = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    if st == StatusCode::ACCEPTED && uri == "/api/images/generate" {
        // a picture is made by a background job: follow it to its end, so that every request
        // to the AI host has been made when this returns
        return follow_picture_job(svc, v["job"].as_str().unwrap()).await;
    }
    if st == StatusCode::ACCEPTED && uri == "/api/meal-plan/suggest" {
        // so are suggestions for the meal plan
        return follow_job(svc, &format!("/api/meal-plan/suggest/{}", v["job"].as_str().unwrap())).await;
    }
    (st, v)
}

/// `GET /api/images/generate/{job}?wait=20` until the job has ended; its last answer.
async fn follow_picture_job(svc: &AppService, job: &str) -> (StatusCode, Value) {
    follow_job(svc, &format!("/api/images/generate/{job}")).await
}

async fn follow_job(svc: &AppService, job: &str) -> (StatusCode, Value) {
    let start = std::time::Instant::now();
    loop {
        let req = Request::builder().uri(format!("{job}?wait=20")).body(Body::empty()).unwrap();
        let resp = routes::api_router(svc.clone()).oneshot(req).await.unwrap();
        let st = resp.status();
        let v: Value = serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap_or(Value::Null);
        if st != StatusCode::OK || v["state"] != "running" {
            return (st, v);
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(60), "picture job {job} still running");
    }
}

fn code(v: &Value) -> &str {
    v["error"]["code"].as_str().unwrap_or("")
}

/// The answer of a switched-off feature: 403, `feature_off`, the feature's key, and a message
/// that says so in words.
fn assert_off(what: &str, st: StatusCode, v: &Value, f: Feature) {
    assert_eq!((st, code(v), v["error"]["feature"].as_str()), (StatusCode::FORBIDDEN, "feature_off", Some(f.key())), "{what}: {v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("switched off"), "{what}: {v}");
}

/// The AI requests of the REST API, each with the feature it belongs to.
fn rest_requests(host: &AiHost) -> Vec<(&'static str, Feature, &'static str, String, Value)> {
    let img = json!([{"media_type": "image/png", "data": b64(&png())}]);
    vec![
        ("ask about a recipe", Feature::Ask, "POST", "/api/recipes/leek-soup/ask".to_string(), json!({"question": "Less salt?"})),
        ("general ask", Feature::Ask, "POST", "/api/ask".to_string(), json!({"question": "How long do I boil an egg?"})),
        ("smart scaling", Feature::SmartScale, "POST", "/api/recipes/leek-soup/scale".to_string(), json!({"mode": "ai", "ingredient": "butter", "quantity": "60", "unit": "g"})),
        ("draft from text", Feature::Drafts, "POST", "/api/recipes/draft".to_string(), json!({"source": "text", "text": "Soup: boil 1 onion in 1 l water for 20 minutes."})),
        ("draft from a picture", Feature::Drafts, "POST", "/api/recipes/draft".to_string(), json!({"source": "image", "images": img})),
        ("draft from a page without recipe data", Feature::Drafts, "POST", "/api/recipes/draft".to_string(), json!({"source": "url", "url": format!("{}/plain", host.origin)})),
        ("picture", Feature::PictureGen, "POST", "/api/images/generate".to_string(), json!({"draft": {"title": "Leek soup"}})),
        // days no other test plans on, so the model is asked
        ("meal plan suggestions", Feature::PlanSuggest, "POST", "/api/meal-plan/suggest".to_string(), json!({"from": "2031-03-03", "to": "2031-03-09", "days": ["2031-03-09"], "skip_recent": false})),
    ]
}

/// The AI tools of MCP, each with the feature it belongs to.
fn mcp_requests(host: &AiHost) -> Vec<(&'static str, Feature, Value)> {
    vec![
        // a variation needs Drafts and Ask; Drafts is checked first
        ("recipes_draft_variation", Feature::Drafts, json!({"recipe": "leek-soup", "instruction": "Less salt"})),
        ("recipes_scale", Feature::SmartScale, json!({"id": "leek-soup", "mode": "ai", "ingredient": "butter", "quantity": "60", "unit": "g"})),
        ("recipes_draft", Feature::Drafts, json!({"source": "text", "text": "Soup: boil 1 onion in 1 l water for 20 minutes."})),
        ("recipes_draft", Feature::Drafts, json!({"source": "url", "url": format!("{}/plain", host.origin)})),
        ("images_generate", Feature::PictureGen, json!({"draft": {"title": "Leek soup"}})),
    ]
}

// ----- the availability report ------------------------------------------------------------------

#[tokio::test]
async fn me_reports_each_feature_and_keeps_the_fields_the_ui_reads() {
    let host = ai_host().await;
    let me = |switches: AiSwitches, tweak: fn(&mut Config)| {
        let mut cfg = Config::for_tests("postgres://nobody:nothing@127.0.0.1:1/none");
        configure(&mut cfg, &host, switches);
        tweak(&mut cfg);
        async move { api(&lazy_service(cfg), "GET", "/api/me", Value::Null).await.1 }
    };
    // everything on and configured
    let v = me(AiSwitches::default(), |_| {}).await;
    assert_eq!(v["ai"], json!({"ask": true, "smart_scale": true, "drafts": true, "picture_gen": true, "shopping": true, "plan_suggest": true}));
    // shopping lists are a switch of their own, off unless set
    assert_eq!(v["shopping"], json!({"enabled": false, "unit_hint": "off", "offline": false}));
    // so is the meal plan, with the first day of its week
    assert_eq!(v["meal_plan"], json!({"enabled": false, "week_start": "monday", "home_today": false, "feed_enabled": false}));
    // the fields from before the switches are all still there
    assert_eq!(v["drafts"], json!({"url": true, "text": true, "image": true, "video": false, "max_images": 4, "max_image_bytes": 6291456, "max_text_chars": 60000}));
    assert_eq!(v["images"]["generate"], true);
    assert_eq!(v["images"]["max_bytes"], 3_145_728);
    assert_eq!((v["uid"].clone(), v["csrf"].clone(), v["admin"].clone()), (Value::Null, Value::Null, json!(false)));

    // the master switch turns all six off, and the draft sources and picture generation with them
    let v = me(AiSwitches { enabled: false, ..Default::default() }, |_| {}).await;
    assert_eq!(v["ai"], json!({"ask": false, "smart_scale": false, "drafts": false, "picture_gen": false, "shopping": false, "plan_suggest": false}));
    assert_eq!((v["drafts"]["url"].clone(), v["drafts"]["text"].clone(), v["drafts"]["image"].clone(), v["drafts"]["video"].clone()), (json!(true), json!(false), json!(false), json!(false)));
    assert_eq!(v["images"]["generate"], false);

    // one switch turns off one feature
    for f in Feature::ALL {
        let v = me(only_off(f), |_| {}).await;
        for g in Feature::ALL {
            assert_eq!(v["ai"][g.key()], json!(g != f), "{f:?} off, {g:?}: {v}");
        }
        assert_eq!(v["drafts"]["text"], json!(f != Feature::Drafts));
        assert_eq!(v["drafts"]["image"], json!(f != Feature::Drafts));
        assert_eq!(v["images"]["generate"], json!(f != Feature::PictureGen));
    }

    // a fresh install: every switch on (not set), nothing configured, so nothing is available
    let v = me(AiSwitches::default(), |c| {
        c.llm_base_url.clear();
        c.llm_model.clear();
        c.llm_vision_model = None;
        c.image_gen = ImageGenConfig::default();
    })
    .await;
    assert_eq!(v["ai"], json!({"ask": false, "smart_scale": false, "drafts": false, "picture_gen": false, "shopping": false, "plan_suggest": false}));
    assert_eq!(host.hits(), 0, "reporting never contacts the AI host");
}

/// The meal plan's switch (`[meal_plan] enabled`): off, every route of the plan answers 403
/// `feature_off` with `feature: "meal_plan"` before it reads anything (the database here does
/// not exist); on, the request reaches the database. The calendar feed's file is the exception
/// (docs/MEAL_PLAN.md 14.7): off it answers 404, and never says `feature_off`.
#[tokio::test]
async fn the_meal_plan_switched_off_answers_feature_off_on_every_route() {
    const FILE: &str = "/api/meal-plan/feed/{file}";
    let all: Vec<_> = routes::table().into_iter().map(|(e, _)| e).filter(|e| e.path.starts_with("/api/meal-plan")).collect();
    assert_eq!(all.len(), 15, "the routes of the plan");
    let rows: Vec<_> = all.iter().filter(|e| e.path != FILE).cloned().collect();
    for on in [false, true] {
        let mut cfg = Config::for_tests("postgres://nobody:nothing@127.0.0.1:1/none");
        cfg.meal_plan.enabled = on;
        cfg.meal_plan.feed_enabled = true;
        let svc = lazy_service(cfg);
        let (st, v) = api(&svc, "GET", "/api/meal-plan/feed/aaaa.ics", Value::Null).await;
        if on {
            // the token is looked up: the database that does not exist answers
            assert_ne!(st, StatusCode::OK, "{v}");
            assert_ne!(code(&v), "feature_off", "{v}");
        } else {
            assert_eq!((st, code(&v)), (StatusCode::NOT_FOUND, "not_found"), "{v}");
        }
    }
    let body = |m: &str, p: &str| match (m, p) {
        ("POST", "/api/meal-plan/entries") => json!({"day": "2026-12-21", "note": "x"}),
        ("POST", "/api/meal-plan/batch") => json!({"remove": []}),
        ("POST", "/api/meal-plan/shift") => json!({"from": "2026-12-21"}),
        ("POST", "/api/meal-plan/suggest") => json!({"from": "2026-12-21", "to": "2026-12-27", "days": ["2026-12-27"]}),
        ("PATCH", _) => json!({"note": "x"}),
        _ => Value::Null,
    };
    let uri = |p: &str| p.replace("{id}", "11111111-2222-4333-8444-555555555555").replace("{job}", "0123456789abcdef0123456789abcdef");
    for on in [false, true] {
        let mut cfg = Config::for_tests("postgres://nobody:nothing@127.0.0.1:1/none");
        cfg.meal_plan.enabled = on;
        let svc = lazy_service(cfg);
        for e in &rows {
            let (st, v) = api(&svc, e.method, &uri(e.path), body(e.method, e.path)).await;
            if on {
                assert_ne!(code(&v), "feature_off", "{} {}: {v}", e.method, e.path);
            } else {
                assert_eq!((st, code(&v), v["error"]["feature"].as_str()), (StatusCode::FORBIDDEN, "feature_off", Some("meal_plan")), "{} {}: {v}", e.method, e.path);
                assert!(v["error"]["message"].as_str().unwrap().contains("meal_plan.enabled"), "{v}");
            }
        }
    }
}

#[test]
fn the_switches_are_settings_and_a_switch_that_is_not_set_is_on() {
    let dir = tempfile::tempdir().unwrap();
    let load = |pairs: &[(&str, &str)]| {
        let mut env: std::collections::HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        env.insert("DATABASE_URL".into(), "postgres://x".into());
        simmer::config::load_from(&simmer::config::load::Options { data_dir: Some(dir.path().to_path_buf()), config: None }, &env).map(|l| l.config)
    };
    // nothing set: every switch on, and AI still off because no endpoint is configured
    let c = load(&[]).unwrap();
    assert_eq!(c.ai, AiSwitches::default());
    for f in Feature::ALL {
        assert_eq!(c.feature(f), Availability::NotConfigured, "{f:?}");
    }
    // variables
    let c = load(&[("SIMMER_AI_ENABLED", "false")]).unwrap();
    assert!(!c.ai.enabled && c.ai.ask);
    let c = load(&[("SIMMER_AI_FEATURE_ASK", "off"), ("SIMMER_AI_FEATURE_PICTURE_GEN", "no"), ("SIMMER_LLM_BASE_URL", "http://127.0.0.1:1/v1"), ("SIMMER_LLM_MODEL", "m")]).unwrap();
    assert_eq!(c.ai, AiSwitches { ask: false, picture_gen: false, ..Default::default() });
    assert_eq!((c.feature(Feature::Ask), c.feature(Feature::SmartScale), c.feature(Feature::Drafts)), (Availability::SwitchedOff, Availability::Available, Availability::Available));
    assert!(load(&[("SIMMER_AI_ENABLED", "maybe")]).is_err());
    // the config file
    std::fs::write(dir.path().join("config.toml"), "version = 1\n[ai]\nenabled = true\n[ai.features]\nask = true\nsmart_scale = false\ndrafts = false\npicture_gen = true\n").unwrap();
    let c = load(&[]).unwrap();
    assert_eq!(c.ai, AiSwitches { smart_scale: false, drafts: false, ..Default::default() });
    // a variable wins over the file
    let c = load(&[("SIMMER_AI_FEATURE_DRAFTS", "true")]).unwrap();
    assert!(c.ai.drafts && !c.ai.smart_scale);
    std::fs::write(dir.path().join("config.toml"), "version = 1\n[ai.features]\nasks = true\n").unwrap();
    let e = load(&[]).unwrap_err().to_string();
    assert!(e.contains("unknown setting") && e.contains("ask, smart_scale, drafts, picture_gen, shopping"), "{e}");
}

// ----- off: the answer, and nothing sent ---------------------------------------------------------

#[tokio::test]
async fn a_switched_off_feature_answers_feature_off_and_sends_nothing_to_the_ai_host() {
    let _g = DB_LOCK.lock().await;
    let host = ai_host().await;
    let Some(fx) = Fx::with(&[("leek-soup.cook", SOUP)], |c| {
        configure(c, &host, AiSwitches::default());
        // for the plan's suggestions
        c.meal_plan.enabled = true;
    })
    .await
    else {
        return;
    };
    let with = |switches: AiSwitches| {
        let mut cfg = fx.cfg.clone();
        cfg.ai = switches;
        fx.service_with(cfg)
    };

    // The master switch: every AI endpoint and every AI tool, whatever the own switches say.
    for switches in [AiSwitches { enabled: false, ..Default::default() }, AiSwitches::all_off()] {
        let svc = with(switches);
        for (what, f, method, uri, body) in rest_requests(&host) {
            let (st, v) = api(&svc, method, &uri, body).await;
            assert_off(what, st, &v, f);
            assert!(v["error"]["message"].as_str().unwrap().contains("ai.enabled"), "{what}: {v}");
        }
        let app = routes::app(svc.clone());
        for (tool, f, args) in mcp_requests(&host) {
            let (is_error, v) = mcp(&app, tool, args).await;
            assert!(is_error, "{tool}: {v}");
            assert_off(tool, StatusCode::FORBIDDEN, &v, f);
        }
        // also below the endpoints, in the service
        let e = svc.scale_recipe("leek-soup", ScaleRequest { mode: ScaleMode::Ai, ingredient: "butter".into(), quantity: "60".into(), unit: Some("g".into()), ..Default::default() }, true).await.unwrap_err();
        assert_eq!(e.code(), "feature_off");
        // and the picture description is not written by the text model
        let facts = simmer::imagegen::DishFacts::new("Leek soup", None, &[], &[], &[]).unwrap();
        assert_eq!(svc.picture_prompt(&facts).await, simmer::imagegen::template_prompt(&facts));
    }
    assert_eq!(host.hits(), 0, "with AI switched off nothing reaches the AI host");

    // One feature's own switch: that feature is off, and it alone.
    for off in Feature::ALL {
        let svc = with(only_off(off));
        let before = host.hits();
        for (what, f, method, uri, body) in rest_requests(&host).into_iter().filter(|r| r.1 == off) {
            let (st, v) = api(&svc, method, &uri, body).await;
            assert_off(what, st, &v, f);
            assert!(v["error"]["message"].as_str().unwrap().contains(&format!("ai.features.{}", f.key())), "{what}: {v}");
        }
        let app = routes::app(svc.clone());
        for (tool, f, args) in mcp_requests(&host).into_iter().filter(|r| r.1 == off) {
            let (is_error, v) = mcp(&app, tool, args).await;
            assert!(is_error, "{tool}: {v}");
            assert_off(tool, StatusCode::FORBIDDEN, &v, f);
        }
        assert_eq!(host.hits(), before, "{off:?} off: nothing was sent");
        // the other features are not switched off (anonymous smart scaling still asks for a login)
        for (what, _, method, uri, body) in rest_requests(&host).into_iter().filter(|r| r.1 != off) {
            let (_, v) = api(&svc, method, &uri, body).await;
            assert_ne!(code(&v), "feature_off", "{off:?} off, {what}: {v}");
        }
        assert!(host.hits() > before, "{off:?} off: the other features reached the stub");
    }

    // Everything on: every request reaches the stub (so the zeros above mean something).
    let svc = with(AiSwitches::default());
    for (what, _, method, uri, body) in rest_requests(&host) {
        let before = host.hits();
        let (st, v) = api(&svc, method, &uri, body).await;
        if what == "smart scaling" {
            // without a login the endpoint refuses AI scaling; the service does the work
            assert_eq!(st, StatusCode::UNAUTHORIZED, "{v}");
            svc.scale_recipe("leek-soup", ScaleRequest { mode: ScaleMode::Ai, ingredient: "butter".into(), quantity: "60".into(), unit: Some("g".into()), ..Default::default() }, true).await.unwrap();
        }
        assert_ne!(code(&v), "feature_off", "{what}: {v}");
        assert!(host.hits() > before, "{what} reaches the AI host when it is on: {v}");
    }
    let (st, v) = api(&svc, "POST", "/api/recipes/leek-soup/ask", json!({"question": "Less salt?"})).await;
    assert_eq!((st, v["answer"].as_str()), (StatusCode::OK, Some("Use a little less salt.")), "{v}");
}

#[tokio::test]
async fn on_but_not_configured_is_unavailable_not_feature_off() {
    // a fresh install: the switches are on, no endpoint is set
    let mut cfg = Config::for_tests("postgres://nobody:nothing@127.0.0.1:1/none");
    cfg.llm_base_url.clear();
    cfg.llm_base_url_fallback.clear();
    cfg.llm_model.clear();
    cfg.meal_plan.enabled = true;
    let svc = lazy_service(cfg);
    for (uri, body) in [
        ("/api/meal-plan/suggest", json!({"from": "2026-12-21", "to": "2026-12-27", "days": ["2026-12-27"]})),
        ("/api/ask", json!({"question": "How long do I boil an egg?"})),
        ("/api/recipes/x/ask", json!({"question": "Less salt?"})),
        ("/api/recipes/draft", json!({"source": "text", "text": "Soup: boil 1 onion."})),
        ("/api/images/generate", json!({"draft": {"title": "Soup"}})),
    ] {
        let (st, v) = api(&svc, "POST", uri, body).await;
        assert_eq!((st, code(&v)), (StatusCode::SERVICE_UNAVAILABLE, "unavailable"), "{uri}: {v}");
    }
}

/// AI drafts withheld from one request (the draft route does this for a visitor without the
/// access group `ai`): a draft that needs no model is made, one that needs it is refused with
/// nothing sent, and "switched off" and "not set up" are answered first, as to everybody.
#[tokio::test]
async fn withheld_drafts_are_made_without_the_model_and_refused_where_they_need_it() {
    let host = ai_host().await;
    let config = |tweak: &dyn Fn(&mut Config)| {
        let mut cfg = Config::for_tests("postgres://nobody:nothing@127.0.0.1:1/none");
        configure(&mut cfg, &host, AiSwitches { drafts_withheld: true, ..Default::default() });
        tweak(&mut cfg);
        cfg
    };
    let with = |tweak: &dyn Fn(&mut Config)| lazy_service(config(tweak));
    let draft = |svc: AppService, body: Value| async move { api(&svc, "POST", "/api/recipes/draft", body).await };
    let page = |name: &str| json!({"source": "url", "url": format!("{}/{name}", host.origin)});
    let text = json!({"source": "text", "text": "Soup: boil 1 onion in 1 l water for 20 minutes."});
    let picture = json!({"source": "image", "images": [{"media_type": "image/png", "data": b64(&png())}]});

    // everything set up: the page with recipe data is drafted, the rest is withheld
    let svc = with(&|_| {});
    let (st, v) = draft(svc.clone(), page("page")).await;
    assert_eq!((st, v["method"].as_str()), (StatusCode::OK, Some("structured_data")), "{v}");
    for body in [page("plain"), text.clone(), picture.clone()] {
        let (st, v) = draft(svc.clone(), body.clone()).await;
        assert_eq!((st, code(&v)), (StatusCode::FORBIDDEN, simmer::features::WITHHELD), "{body}: {v}");
    }
    // it is no feature of its own in the report, and the other features are not touched
    assert_eq!(config(&|_| {}).feature(Feature::Drafts), Availability::Withheld);
    assert_eq!(config(&|_| {}).feature(Feature::Ask), Availability::Available);
    assert_eq!(svc.ai_features()["drafts"], json!(false));

    // switched off: that is the answer
    let svc = with(&|c| c.ai.drafts = false);
    for body in [page("plain"), text.clone(), picture.clone()] {
        let (st, v) = draft(svc.clone(), body.clone()).await;
        assert_off("withheld and switched off", st, &v, Feature::Drafts);
    }
    // no text model: that is the answer (a page without recipe data: 422, as with AI drafts on)
    let svc = with(&|c| {
        c.llm_model.clear();
        c.llm_vision_model = None;
    });
    let (st, v) = draft(svc.clone(), page("plain")).await;
    assert_eq!((st, code(&v)), (StatusCode::UNPROCESSABLE_ENTITY, "no_recipe_found"), "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("no AI model is configured"), "{v}");
    for body in [text, picture] {
        let (st, v) = draft(svc.clone(), body.clone()).await;
        assert_eq!((st, code(&v)), (StatusCode::SERVICE_UNAVAILABLE, "unavailable"), "{body}: {v}");
    }
    assert_eq!(host.hits(), 0, "a withheld draft never reaches the AI host");
}

// ----- what keeps working with AI off -------------------------------------------------------------

#[tokio::test]
async fn with_ai_off_the_rest_of_the_server_keeps_working() {
    let _g = DB_LOCK.lock().await;
    let host = ai_host().await;
    let Some(fx) = Fx::with(&[("leek-soup.cook", SOUP)], |c| configure(c, &host, AiSwitches::all_off())).await else { return };
    let svc = &fx.svc;

    // create
    let (st, v) = api(svc, "POST", "/api/recipes", json!({"title": "Toast", "steps": ["Toast the @bread{2%slices}."], "tags": ["quick"]})).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let id = v["id"].as_str().unwrap_or_else(|| panic!("{v}")).to_string();
    // edit
    let (st, r) = api(svc, "GET", &format!("/api/recipes/{id}"), Value::Null).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    let (st, v) = api(svc, "PUT", &format!("/api/recipes/{id}"), json!({"title": "Toast", "steps": ["Toast the @bread{4%slices}."], "expected_revision": r["blob_sha"]})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(fx.remote_file("toast.cook").unwrap().contains("@bread{4%slices}"));
    // file import (preview, then apply)
    let files = json!([{"name": "tea.cook", "content": "---\ntitle: Tea\n---\n\nSteep the @tea{1%tsp} in @water{250%ml}.\n"}]);
    let (st, p) = api(svc, "POST", "/api/import", json!({"files": files, "preview": true})).await;
    assert_eq!(st, StatusCode::OK, "{p}");
    let (st, v) = api(svc, "POST", "/api/import", json!({"files": files, "preview_token": p["preview_token"]})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(fx.remote_file("tea.cook").is_some(), "{v}");
    // tags
    let (st, v) = api(svc, "POST", "/api/recipes/tea/tags", json!({"name": "drinks"})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, v) = api(svc, "GET", "/api/tags", Value::Null).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(v.to_string().contains("\"drinks\""), "{v}");
    // search
    let (st, v) = api(svc, "GET", "/api/recipes?q=leek", Value::Null).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(v.to_string().contains("Leek soup"), "{v}");
    // add from a web link that carries structured recipe data
    let (st, v) = api(svc, "POST", "/api/recipes/draft", json!({"source": "url", "url": format!("{}/page", host.origin)})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((v["kind"].as_str(), v["method"].as_str(), v["draft"]["title"].as_str()), (Some("draft"), Some("structured_data"), Some("Garlic Toast")), "{v}");
    // ... also as the MCP tool
    let (is_error, v) = mcp(&routes::app(svc.clone()), "recipes_draft", json!({"source": "url", "url": format!("{}/page", host.origin)})).await;
    assert!(!is_error && v["method"] == "structured_data", "{v}");
    // linear scaling
    let (st, v) = api(svc, "POST", "/api/recipes/leek-soup/scale", json!({"mode": "linear", "ingredient": "butter", "quantity": "60", "unit": "g"})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(v.to_string().contains("\"6\""), "3 leeks become 6: {v}");
    // picture upload
    let (st, v) = api(svc, "POST", "/api/images", json!({"media_type": "image/png", "data": b64(&png())})).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert!(v["path"].as_str().is_some_and(|p| p.starts_with("images/")), "{v}");

    assert_eq!(host.hits(), 0, "none of this contacts the AI host");
}
