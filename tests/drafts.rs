//! Recipe drafts (`POST /api/recipes/draft`, docs/DRAFTS.md) against local stubs only: a
//! page server and an OpenAI-style model server, both on 127.0.0.1 with ephemeral ports.
//! No database (the pool is lazy and never connects), no real network, no real AI.

#[path = "common/session.rs"]
mod session;

use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::response::IntoResponse;
use base64::Engine;
use http_body_util::BodyExt;
use simmer::config::Config;
use simmer::draft::fetch::FetchSettings;
use simmer::draft::DraftRequest;
use simmer::error::AppError;
use simmer::routes;
use simmer::service::AppService;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tower::ServiceExt;

// ----- stubs ----------------------------------------------------------------------------------

const LD_GRAPH: &str = r#"<!doctype html><html><head><title>Pancakes | Site</title>
<script type="application/ld+json">{"@context":"https://schema.org","@graph":[{"@type":"WebSite","name":"Site"},
{"@type":["Recipe"],"name":"Weekend Pancakes","description":"Fluffy &amp; light.","author":{"@type":"Person","name":"Ann Example"},
 "recipeYield":["4","4 servings"],"prepTime":"PT10M","cookTime":"PT15M","keywords":"breakfast, pancakes","recipeCategory":"Breakfast",
 "recipeIngredient":["2 cups all-purpose flour","2 eggs","1 1/2 cups milk","1 tsp vanilla extract","Salt to taste"],
 "recipeInstructions":[{"@type":"HowToSection","name":"Batter","itemListElement":[
    {"@type":"HowToStep","text":"Whisk the flour, eggs and milk in a bowl."}]},
  {"@type":"HowToSection","name":"Cooking","itemListElement":[{"@type":"HowToStep","text":"Fry for 3 minutes per side."}]}]}]}
</script></head><body><nav>Home</nav><p>Story...</p></body></html>"#;

const LD_ARRAY: &str = r#"<html><head><script type="application/ld+json">[{"@type":"Organization","name":"X"},
{"@type":"Recipe","name":"Garlic Toast","recipeYield":"Serves 2-3","totalTime":"PT12M",
 "recipeIngredient":["4 slices bread","2 cloves garlic","3 tbsp butter, softened"],
 "recipeInstructions":["Mash the garlic into the butter.","Spread on the bread and toast."]}]</script></head><body></body></html>"#;

const LD_NESTED: &str = r#"<html><head><script type="application/ld+json">{"@type":"WebPage","mainEntity":{"@type":"Recipe","name":"Tea",
 "recipeYield":"1 pot","recipeIngredient":["1 tsp loose tea","500 ml water"],"recipeInstructions":"Boil the water.\nSteep the tea for 4 minutes."}}</script></head></html>"#;

/// A Tasty Recipes card: the notes are only in the page's HTML (schema.org has no notes field).
const LD_NOTES: &str = r#"<html><head><script type="application/ld+json">{"@type":"Recipe","name":"Lentil Curry","recipeYield":"4",
 "recipeIngredient":["1 cup red lentils","1 onion"],"recipeInstructions":["Cook the red lentils with the onion."]}</script></head><body>
<div class="tasty-recipes-notes"><h3>Notes</h3>
<p><strong>To Use Onion Powder:</strong> Swap the onion for 1 teaspoon of onion powder and add it in step #3.</p>
<p><strong>To Store:</strong> Keeps 4 days.</p></div></body></html>"#;

const NO_LD: &str = r#"<html><head><title>Granny's Soup</title><script>var x=1;</script></head><body><nav>Home | About</nav>
<article><h1>Granny's Soup</h1><ul><li>1 onion</li><li>2 carrots</li><li>1 l stock</li></ul>
<p>Chop the onion and carrots, simmer in the stock for 20 minutes.</p></article><footer>(c)</footer></body></html>"#;

struct Pages {
    base: String,
    hits: Arc<AtomicUsize>,
}

async fn page_server() -> Pages {
    use axum::routing::get;
    let hits: Arc<AtomicUsize> = Arc::default();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let port = addr.port();
    let h = hits.clone();
    let html = |s: &'static str| move || async move { ([("content-type", "text/html; charset=utf-8")], s) };
    let app = axum::Router::new()
        .route("/ld-graph", get(html(LD_GRAPH)))
        .route("/ld-array", get(html(LD_ARRAY)))
        .route("/ld-nested", get(html(LD_NESTED)))
        .route("/no-ld", get(html(NO_LD)))
        .route("/ld-notes", get(html(LD_NOTES)))
        .route("/redirect", get(|| async { (StatusCode::FOUND, [("location", "/ld-graph")]) }))
        .route(
            "/redirect/{n}",
            get(|axum::extract::Path(n): axum::extract::Path<u32>| async move {
                let to = if n == 0 { "/ld-graph".to_string() } else { format!("/redirect/{}", n - 1) };
                (StatusCode::MOVED_PERMANENTLY, [("location", to)])
            }),
        )
        .route("/redirect-private", get(move || async move { (StatusCode::FOUND, [("location", format!("http://127.0.0.2:{port}/ld-graph"))]) }))
        .route("/redirect-metadata", get(|| async { (StatusCode::TEMPORARY_REDIRECT, [("location", "http://169.254.169.254/latest/meta-data/")]) }))
        .route("/redirect-mapped", get(|| async { (StatusCode::FOUND, [("location", "http://[::ffff:10.0.0.1]/")]) }))
        .route("/redirect-file", get(|| async { (StatusCode::FOUND, [("location", "file:///etc/passwd")]) }))
        .route("/big", get(|| async { ([("content-type", "text/html")], "x".repeat(5000)) }))
        .route(
            "/big-stream",
            get(|| async {
                let chunks = (0..10).map(|_| Ok::<_, std::io::Error>(axum::body::Bytes::from(vec![b'y'; 1000])));
                ([("content-type", "text/html")], Body::from_stream(futures_stream(chunks.collect()))).into_response()
            }),
        )
        .route("/json", get(|| async { ([("content-type", "application/json")], r#"{"@type":"Recipe"}"#) }))
        .route("/missing", get(|| async { (StatusCode::NOT_FOUND, [("content-type", "text/html")], "<p>nope</p>") }))
        .route("/slow", get(|| async {
            tokio::time::sleep(Duration::from_secs(10)).await;
            ([("content-type", "text/html")], "<p>late</p>")
        }))
        .layer(axum::middleware::from_fn(move |req: axum::extract::Request, next: axum::middleware::Next| {
            let h = h.clone();
            async move {
                h.fetch_add(1, Ordering::SeqCst);
                next.run(req).await
            }
        }));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Pages { base: format!("http://127.0.0.1:{port}"), hits }
}

/// A stream over ready chunks.
fn futures_stream(items: Vec<Result<axum::body::Bytes, std::io::Error>>) -> futures_util::stream::Iter<std::vec::IntoIter<Result<axum::body::Bytes, std::io::Error>>> {
    futures_util::stream::iter(items)
}

type Responder = Arc<dyn Fn(usize, &Value) -> (u16, String) + Send + Sync>;

struct Model {
    url: String,
    bodies: Arc<Mutex<Vec<Value>>>,
}

/// OpenAI-style stub: `respond(n, body)` answers the n-th request (0-based).
async fn model_server(respond: impl Fn(usize, &Value) -> (u16, String) + Send + Sync + 'static) -> Model {
    let bodies: Arc<Mutex<Vec<Value>>> = Arc::default();
    let respond: Responder = Arc::new(respond);
    let (b, r) = (bodies.clone(), respond.clone());
    let app = axum::Router::new()
        .route(
            "/v1/chat/completions",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
                let (b, r) = (b.clone(), r.clone());
                async move {
                    let n = {
                        let mut g = b.lock().unwrap();
                        g.push(body.clone());
                        g.len() - 1
                    };
                    let (status, text) = r(n, &body);
                    (StatusCode::from_u16(status).unwrap(), [("content-type", "application/json")], text)
                }
            }),
        )
        .layer(axum::extract::DefaultBodyLimit::max(64 * 1024 * 1024));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Model { url: format!("http://{addr}/v1"), bodies }
}

fn completion(content: &Value) -> String {
    json!({"choices": [{"message": {"role": "assistant", "content": content.to_string()}}]}).to_string()
}

fn good_recipe() -> Value {
    json!({"recipe": {"title": "Grandma's Pancakes", "description": null, "servings": 4, "prep_minutes": null, "cook_minutes": 15,
        "source": "Grandma", "tags": ["breakfast"], "categories": [],
        "body": "Mix @flour{2%cups} and @eggs{2} in a #bowl{}.\n\nFry for ~{3%minutes} per side.\n"}, "warnings": []})
}

const PASTED: &str = "Grandma's pancakes (serves 4)\n2 cups flour\n2 eggs\nMix in a bowl, fry 3 minutes per side. Cook time 15 minutes.";

// ----- service and requests -------------------------------------------------------------------

fn service_with(f: impl FnOnce(&mut Config)) -> AppService {
    let url = "postgres://nobody:nothing@127.0.0.1:1/none";
    let pool: simmer::db::Pool = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(200)).connect_lazy(url).unwrap().into();
    let mut cfg = Config::for_tests(url);
    f(&mut cfg);
    AppService::from_parts(pool, cfg)
}

async fn post(svc: &AppService, body: impl Into<Body>, auth: bool) -> (StatusCode, Value) {
    let (svc, login) = session::offline(svc, session::USER, false);
    let app = routes::app(svc);
    let mut b = Request::builder().method("POST").uri("/api/recipes/draft").header("content-type", "application/json");
    if auth {
        b = b.header("cookie", &login.cookie).header("x-csrf-token", &login.csrf);
    }
    let resp = app.oneshot(b.body(body.into()).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

async fn draft(svc: &AppService, body: Value) -> (StatusCode, Value) {
    post(svc, body.to_string(), true).await
}

fn code(v: &Value) -> &str {
    v["error"]["code"].as_str().unwrap_or("")
}

fn local_only() -> FetchSettings {
    FetchSettings { max_bytes: 2 * 1024 * 1024, timeout: Duration::from_secs(5), allow_private: false, extra_allowed: vec!["127.0.0.1".parse::<IpAddr>().unwrap()] }
}

fn png_bytes() -> Vec<u8> {
    let mut v = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    v.extend_from_slice(&[0u8; 64]);
    v
}

fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

// ----- source=url: structured data -------------------------------------------------------------

#[tokio::test]
async fn url_with_json_ld_graph_converts_without_ai() {
    let pages = page_server().await;
    let svc = service_with(|c| c.drafts.url_allow_private = true);
    let url = format!("{}/ld-graph", pages.base);
    let (st, v) = draft(&svc, json!({"source": "url", "url": url})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["kind"], "draft");
    assert_eq!(v["method"], "structured_data");
    assert_eq!(v["model"], Value::Null);
    let d = &v["draft"];
    assert_eq!(d["title"], "Weekend Pancakes");
    assert_eq!(d["description"], "Fluffy & light.");
    assert_eq!((d["servings"].as_i64(), d["prep_minutes"].as_i64(), d["cook_minutes"].as_i64()), (Some(4), Some(10), Some(15)));
    assert_eq!(d["source"], url);
    assert_eq!(d["tags"], json!(["breakfast", "pancakes"]));
    assert_eq!(d["categories"], json!(["Breakfast"]));
    // the schema.org author is the draft's `author`
    // field (front matter `author:`), no longer a "> Recipe by" note in the method
    assert_eq!(d["author"], "Ann Example");
    assert_eq!(d["servings_text"], Value::Null, "\"4 servings\" is one plain number of servings");
    assert_eq!((d["suggested_tags"].clone(), d["suggested_categories"].clone()), (json!([]), json!([])));
    let body = d["body"].as_str().unwrap();
    assert_eq!(
        body,
        "Gather @vanilla extract{1%tsp}, @salt{}(to taste).\n\n== Batter ==\n\n\
         Whisk the @all-purpose flour{2%cups}, @eggs{2} and @milk{1 1/2%cups} in a bowl.\n\n== Cooking ==\n\nFry for 3 minutes per side.\n"
    );
    assert!(d.get("id").is_none());
    let w = v["warnings"].as_array().unwrap().iter().map(|w| w.as_str().unwrap()).collect::<Vec<_>>().join("\n");
    assert!(w.contains("without AI") && w.contains("vanilla extract, salt") && w.contains("all-purpose flour (as \"flour\")"), "{w}");
    // the preview is the preview endpoint's object for this draft
    let p = &v["preview"];
    assert_eq!(p["ok"], true, "{p}");
    assert_eq!(p["title"], "Weekend Pancakes");
    assert_eq!(p["ingredients"].as_array().unwrap().len(), 5);
    assert_eq!(p["slug"], "weekend-pancakes");
}

#[tokio::test]
async fn url_with_recipe_card_notes_keeps_them_as_notes() {
    let pages = page_server().await;
    let svc = service_with(|c| c.drafts.url_allow_private = true);
    let (st, v) = draft(&svc, json!({"source": "url", "url": format!("{}/ld-notes", pages.base)})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["method"], "structured_data");
    assert_eq!(
        v["draft"]["body"],
        "Cook the @red lentils{1%cup} with the @onion{1}.\n\n\
         > To Use Onion Powder: Swap the onion for 1 teaspoon of onion powder and add it in step #3.\n\n\
         > To Store: Keeps 4 days.\n"
    );
    let p = &v["preview"];
    assert_eq!(p["ok"], true, "{p}");
    assert_eq!(p["ingredients"].as_array().unwrap().len(), 2, "{p}");
    assert_eq!(p["cookware"].as_array().map_or(0, Vec::len), 0, "{p}");
}

#[tokio::test]
async fn url_redirects_are_followed_up_to_five() {
    let pages = page_server().await;
    let svc = service_with(|c| c.drafts.url_allow_private = true);
    let (st, v) = draft(&svc, json!({"source": "url", "url": format!("{}/redirect", pages.base)})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["draft"]["source"], format!("{}/ld-graph", pages.base), "source is the page finally read");
    let (st, _) = draft(&svc, json!({"source": "url", "url": format!("{}/redirect/4", pages.base)})).await;
    assert_eq!(st, StatusCode::OK, "5 redirects are allowed");
    let (st, v) = draft(&svc, json!({"source": "url", "url": format!("{}/redirect/5", pages.base)})).await;
    assert_eq!((st, code(&v)), (StatusCode::BAD_GATEWAY, "fetch_failed"), "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("more than 5"));
}

#[tokio::test]
async fn url_fetch_failures() {
    let pages = page_server().await;
    let svc = service_with(|c| {
        c.drafts.url_allow_private = true;
        c.drafts.fetch_max_bytes = 4096;
        c.drafts.fetch_timeout_secs = 1;
    });
    for (path, needle) in [
        ("/big", "larger than 4096"),
        ("/big-stream", "larger than 4096"),
        ("/json", "not return an HTML page (content type application/json)"),
        ("/missing", "HTTP 404"),
        ("/slow", "within 1 s"),
    ] {
        let (st, v) = draft(&svc, json!({"source": "url", "url": format!("{}{path}", pages.base)})).await;
        assert_eq!((st, code(&v)), (StatusCode::BAD_GATEWAY, "fetch_failed"), "{path}: {v}");
        assert!(v["error"]["message"].as_str().unwrap().contains(needle), "{path}: {v}");
    }
    // a port nobody listens on
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead = l.local_addr().unwrap();
    drop(l);
    let (st, v) = draft(&svc, json!({"source": "url", "url": format!("http://{dead}/")})).await;
    assert_eq!((st, code(&v)), (StatusCode::BAD_GATEWAY, "fetch_failed"), "{v}");
}

// ----- source=url: address rules ---------------------------------------------------------------

#[tokio::test]
async fn private_addresses_are_refused_by_default() {
    let pages = page_server().await;
    let svc = service_with(|_| {});
    assert!(!svc.cfg.drafts.url_allow_private);
    let port = pages.base.rsplit(':').next().unwrap().to_string();
    for url in [
        format!("{}/ld-graph", pages.base),
        format!("http://localhost:{port}/ld-graph"),
        format!("http://[::1]:{port}/ld-graph"),
        format!("http://[::ffff:127.0.0.1]:{port}/ld-graph"),
        "http://10.0.0.1/".to_string(),
        "http://192.168.1.10/recipes".to_string(),
        "http://169.254.169.254/latest/meta-data/".to_string(),
        "http://[fd00::1]/".to_string(),
        "http://[fe80::1]/".to_string(),
        "http://0.0.0.0/".to_string(),
        "http://2130706433/".to_string(), // 127.0.0.1 as one number
    ] {
        let (st, v) = draft(&svc, json!({"source": "url", "url": url})).await;
        assert_eq!((st, code(&v)), (StatusCode::UNPROCESSABLE_ENTITY, "url_not_allowed"), "{url}: {v}");
    }
    assert_eq!(pages.hits.load(Ordering::SeqCst), 0, "a refused address is never contacted");
    for url in ["ftp://example.com/r", "file:///etc/passwd", "gopher://example.com/"] {
        let (st, v) = draft(&svc, json!({"source": "url", "url": url})).await;
        assert_eq!((st, code(&v)), (StatusCode::UNPROCESSABLE_ENTITY, "url_not_allowed"), "{url}: {v}");
    }
    for url in ["https://user:secret@example.com/r", "not a url", "", "/relative"] {
        let (st, v) = draft(&svc, json!({"source": "url", "url": url})).await;
        assert_eq!((st, code(&v)), (StatusCode::BAD_REQUEST, "bad_request"), "{url}: {v}");
        assert!(!v.to_string().contains("secret"), "credentials are not echoed: {v}");
    }
    let (st, _) = draft(&svc, json!({"source": "url", "url": format!("https://example.com/{}", "a".repeat(2000))})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn redirects_to_private_addresses_are_refused() {
    // only the stub's own address is allowed; every redirect target is checked again
    let pages = page_server().await;
    let svc = service_with(|_| {});
    let ok = svc.draft_recipe_with(DraftRequest { source: "url".into(), url: Some(format!("{}/ld-graph", pages.base)), text: None, images: vec![], ..Default::default() }, local_only()).await;
    assert!(ok.is_ok(), "{:?}", ok.err());
    for path in ["/redirect-private", "/redirect-metadata", "/redirect-mapped", "/redirect-file"] {
        let r = svc.draft_recipe_with(DraftRequest { source: "url".into(), url: Some(format!("{}{path}", pages.base)), text: None, images: vec![], ..Default::default() }, local_only()).await;
        assert!(matches!(r, Err(AppError::UrlNotAllowed(_))), "{path}: {:?}", r.err());
    }
}

#[tokio::test]
async fn page_without_structured_data() {
    let pages = page_server().await;
    let url = format!("{}/no-ld", pages.base);
    // no AI configured: 422 with a plain message
    let svc = service_with(|c| {
        c.drafts.url_allow_private = true;
        c.llm_model = String::new();
    });
    let (st, v) = draft(&svc, json!({"source": "url", "url": url})).await;
    assert_eq!((st, code(&v)), (StatusCode::UNPROCESSABLE_ENTITY, "no_recipe_found"), "{v}");
    let m = v["error"]["message"].as_str().unwrap();
    assert!(m.contains("no structured recipe data") && m.contains("no AI model is configured"), "{m}");

    // with AI: the readable text goes to the model, and source is the page
    let model = model_server(|_, _| {
        (200, completion(&json!({"recipe": {"title": "Granny's Soup", "servings": null, "source": "somewhere else", "tags": [], "categories": [],
            "body": "Chop the @onion{1} and @carrots{2}, simmer in the @stock{1%l} for ~{20%minutes}.\n\nAdd @salt{3%tbsp}."}})))
    })
    .await;
    let svc = service_with(|c| {
        c.drafts.url_allow_private = true;
        c.llm_base_url = model.url.clone();
        c.llm_base_url_fallback = String::new();
    });
    let (st, v) = draft(&svc, json!({"source": "url", "url": url})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["method"], "ai");
    assert_eq!(v["model"], "test-model");
    assert_eq!(v["draft"]["source"], url);
    assert!(v["warnings"].to_string().contains("do not appear in the page's text; check them: salt 3"), "{}", v["warnings"]);
    let sent = model.bodies.lock().unwrap()[0].clone();
    let user = sent["messages"][1]["content"].as_str().unwrap();
    assert!(user.contains("- 1 onion\n- 2 carrots") && user.contains("Granny's Soup"), "{user}");
    assert!(!user.contains("var x") && !user.contains("Home | About") && !user.contains("(c)"), "scripts, navigation and footers are stripped: {user}");
}

// ----- source=text and source=image ------------------------------------------------------------

fn ai_service(model: &Model, vision: Option<&str>) -> AppService {
    let url = model.url.clone();
    let vision = vision.map(str::to_string);
    service_with(move |c| {
        c.llm_base_url = url;
        c.llm_base_url_fallback = String::new();
        c.llm_vision_model = vision;
    })
}

#[tokio::test]
async fn text_draft_uses_the_prompt_contract() {
    let model = model_server(|_, _| (200, completion(&good_recipe()))).await;
    let svc = ai_service(&model, None);
    let (st, v) = draft(&svc, json!({"source": "text", "text": PASTED})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["kind"], "draft");
    assert_eq!(v["method"], "ai");
    assert_eq!(v["model"], "test-model");
    assert_eq!(
        v["draft"],
        // author, servings_text and the label suggestions are always present (the the
        // stub answer has none, and without a database nothing could be suggested anyway)
        json!({"title": "Grandma's Pancakes", "description": null, "author": null, "servings": 4, "servings_text": null, "prep_minutes": null,
            "cook_minutes": 15, "source": "Grandma", "tags": ["breakfast"], "categories": [], "suggested_tags": [], "suggested_categories": [],
            "body": "Mix @flour{2%cups} and @eggs{2} in a #bowl{}.\n\nFry for ~{3%minutes} per side.\n"})
    );
    assert_eq!(v["preview"]["ok"], true, "{}", v["preview"]);
    assert_eq!(v["preview"]["ingredients"].as_array().unwrap().len(), 2);
    let sent = model.bodies.lock().unwrap()[0].clone();
    assert_eq!(sent["model"], "test-model");
    assert_eq!(sent["response_format"]["type"], "json_object");
    let system = sent["messages"][0]["content"].as_str().unwrap();
    for rule in ["Copy every quantity and unit exactly as written", "Never invent ingredients", "Use null", "\"recipe\": null", "@name{quantity%unit}"] {
        assert!(system.contains(rule), "system prompt lacks {rule:?}");
    }
    assert!(sent["messages"][1]["content"].as_str().unwrap().contains(PASTED));
    assert_eq!(svc.llm.available_slots(), 1);
}

#[tokio::test]
async fn image_draft_sends_the_pictures_to_the_vision_model() {
    let model = model_server(|_, _| (200, completion(&good_recipe()))).await;
    let svc = ai_service(&model, Some("vision-test"));
    let png = png_bytes();
    let jpeg = [0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3, 4];
    let (st, v) = draft(&svc, json!({"source": "image", "images": [{"media_type": "image/png", "data": b64(&png)}, {"media_type": "image/jpeg", "data": b64(&jpeg)}]})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["model"], "vision-test");
    let sent = model.bodies.lock().unwrap()[0].clone();
    assert_eq!(sent["model"], "vision-test");
    let parts = sent["messages"][1]["content"].as_array().expect("content parts");
    assert_eq!(parts[0]["type"], "text");
    assert!(parts[0]["text"].as_str().unwrap().contains("2 photos of the same recipe, in reading order"));
    assert_eq!(parts[1]["type"], "image_url");
    assert_eq!(parts[1]["image_url"]["url"], format!("data:image/png;base64,{}", b64(&png)));
    assert_eq!(parts[2]["image_url"]["url"], format!("data:image/jpeg;base64,{}", b64(&jpeg)));

    // no vision model: 503, the model is not asked
    let model2 = model_server(|_, _| (200, completion(&good_recipe()))).await;
    let svc = ai_service(&model2, None);
    let (st, v) = draft(&svc, json!({"source": "image", "images": [{"media_type": "image/png", "data": b64(&png)}]})).await;
    assert_eq!((st, code(&v)), (StatusCode::SERVICE_UNAVAILABLE, "unavailable"), "{v}");
    assert!(model2.bodies.lock().unwrap().is_empty());
}

#[tokio::test]
async fn picture_checks_never_echo_the_data() {
    let model = model_server(|_, _| (200, completion(&good_recipe()))).await;
    let svc = ai_service(&model, Some("vision-test"));
    let secret = b64(b"GIF89a-secret-picture-bytes");
    for (img, status, c) in [
        (json!({"media_type": "image/gif", "data": secret}), StatusCode::BAD_REQUEST, "bad_request"),
        (json!({"media_type": "image/png", "data": secret}), StatusCode::BAD_REQUEST, "bad_request"),
        (json!({"media_type": "image/png", "data": "!!not-base64!!"}), StatusCode::BAD_REQUEST, "bad_request"),
    ] {
        let (st, v) = draft(&svc, json!({"source": "image", "images": [img]})).await;
        assert_eq!((st, code(&v)), (status, c), "{v}");
        assert!(!v.to_string().contains(&secret) && !v.to_string().contains("not-base64"), "{v}");
    }
    let (st, v) = draft(&svc, json!({"source": "image", "images": []})).await;
    assert_eq!((st, code(&v)), (StatusCode::BAD_REQUEST, "bad_request"), "{v}");
    assert!(model.bodies.lock().unwrap().is_empty());
}

#[tokio::test]
async fn no_recipe_is_422() {
    let model = model_server(|_, _| (200, completion(&json!({"recipe": null, "reason": "This is a shopping list."})))).await;
    let svc = ai_service(&model, Some("vision-test"));
    let (st, v) = draft(&svc, json!({"source": "text", "text": "milk, eggs, bread, call mum"})).await;
    assert_eq!((st, code(&v)), (StatusCode::UNPROCESSABLE_ENTITY, "no_recipe_found"), "{v}");
    assert!(!v.to_string().contains("call mum"), "pasted text is not echoed: {v}");
    let (st, v) = draft(&svc, json!({"source": "image", "images": [{"media_type": "image/png", "data": b64(&png_bytes())}]})).await;
    assert_eq!((st, code(&v)), (StatusCode::UNPROCESSABLE_ENTITY, "no_recipe_found"), "{v}");
    assert!(v["error"]["message"].as_str().unwrap().contains("picture"));
}

#[tokio::test]
async fn invalid_answer_is_repaired_with_one_retry() {
    let model = model_server(|n, _| match n {
        0 => (200, completion(&json!({"recipe": {"title": "Pancakes", "body": "Mix @flour{2%cups and fry."}}))),
        _ => (200, completion(&good_recipe())),
    })
    .await;
    let svc = ai_service(&model, None);
    let (st, v) = draft(&svc, json!({"source": "text", "text": PASTED})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["draft"]["title"], "Grandma's Pancakes");
    let bodies = model.bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 2);
    let msgs = bodies[1]["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 4, "system, user, the first answer, the problems");
    assert_eq!(msgs[2]["role"], "assistant");
    let fix = msgs[3]["content"].as_str().unwrap();
    assert!(fix.starts_with("Your answer could not be used:") && fix.contains("Cooklang problem in body"), "{fix}");
    assert_eq!(svc.llm.available_slots(), 1);
}

#[tokio::test]
async fn invalid_twice_is_the_ai_failure_error() {
    let model = model_server(|_, _| (200, completion(&json!({"recipe": {"title": "", "body": ""}})))).await;
    let svc = ai_service(&model, None);
    let (st, v) = draft(&svc, json!({"source": "text", "text": PASTED})).await;
    assert_eq!((st, code(&v)), (StatusCode::BAD_GATEWAY, "bad_gateway"), "{v}");
    assert_eq!(model.bodies.lock().unwrap().len(), 2, "exactly one retry");
    assert!(!v.to_string().contains("Grandma"), "{v}");

    // not JSON at all, twice
    let model = model_server(|_, _| (200, json!({"choices": [{"message": {"content": "Sure! Here is your recipe..."}}]}).to_string())).await;
    let svc = ai_service(&model, None);
    let (st, v) = draft(&svc, json!({"source": "text", "text": PASTED})).await;
    assert_eq!((st, code(&v)), (StatusCode::BAD_GATEWAY, "bad_gateway"), "{v}");
}

#[tokio::test]
async fn front_matter_id_and_bad_fields_are_stripped() {
    let model = model_server(|_, _| {
        (200, completion(&json!({"recipe": {"id": "7f1c0d9e-0000-4000-8000-000000000000", "title": "Soup", "servings": 9999, "prep_minutes": "ten",
            "cook_minutes": 20, "tags": ["soup", "a/b", "x,y", "Soup"], "categories": ["Dinner"],
            "body": "```\n---\nid: 7f1c0d9e-0000-4000-8000-000000000000\ntitle: Soup\n---\n>> servings: 4\n\nSimmer @water{1%l} for ~{20%minutes}.\n```"}})))
    })
    .await;
    let svc = ai_service(&model, None);
    let (st, v) = draft(&svc, json!({"source": "text", "text": "Soup: simmer 1 l water for 20 minutes."})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let d = &v["draft"];
    assert!(d.get("id").is_none());
    assert_eq!(d["body"], "Simmer @water{1%l} for ~{20%minutes}.\n");
    assert_eq!((d["servings"].clone(), d["prep_minutes"].clone(), d["cook_minutes"].clone()), (Value::Null, Value::Null, json!(20)));
    assert_eq!(d["tags"], json!(["soup"]));
    assert_eq!(d["categories"], json!(["Dinner"]));
    assert!(!v["preview"]["source"].as_str().unwrap().contains("7f1c0d9e"), "no id reaches the previewed file");
    let w = v["warnings"].to_string();
    for needle in ["recipe id", "front matter", "metadata lines", "servings", "prep time", "a/b"] {
        assert!(w.contains(needle), "warning about {needle:?} missing: {w}");
    }
}

// ----- authentication, limits, request shape ---------------------------------------------------

#[tokio::test]
async fn limits_are_413() {
    let model = model_server(|_, _| (200, completion(&good_recipe()))).await;
    let url = model.url.clone();
    let svc = service_with(move |c| {
        c.llm_base_url = url;
        c.llm_vision_model = Some("vision-test".into());
        c.drafts.max_text_chars = 100;
        c.drafts.max_images = 2;
        c.drafts.max_image_bytes = 1024;
    });
    let (st, v) = draft(&svc, json!({"source": "text", "text": "é".repeat(101)})).await;
    assert_eq!((st, code(&v)), (StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large"), "{v}");
    let (st, _) = draft(&svc, json!({"source": "text", "text": "é".repeat(100)})).await;
    assert_eq!(st, StatusCode::OK, "100 characters (200 bytes) are within the limit");
    let mut big = png_bytes();
    big.resize(1025, 0);
    let (st, v) = draft(&svc, json!({"source": "image", "images": [{"media_type": "image/png", "data": b64(&big)}]})).await;
    assert_eq!((st, code(&v)), (StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large"), "{v}");
    let one = json!({"media_type": "image/png", "data": b64(&png_bytes())});
    let (st, v) = draft(&svc, json!({"source": "image", "images": [one, one, one]})).await;
    assert_eq!((st, code(&v)), (StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large"), "{v}");
    // the route's body limit, by Content-Length and while reading
    let limit = svc.cfg.drafts.body_limit();
    let (st, v) = post(&svc, "x".repeat(limit + 1), true).await;
    assert_eq!((st, code(&v)), (StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large"), "{v}");
    let stream = Body::from_stream(futures_stream((0..(limit / 1000 + 2)).map(|_| Ok(axum::body::Bytes::from(vec![b' '; 1000]))).collect()));
    let (st, v) = post(&svc, stream, true).await;
    assert_eq!((st, code(&v)), (StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large"), "{v}");
    assert_eq!(model.bodies.lock().unwrap().len(), 1, "only the request within the limits reached the model");
}

#[tokio::test]
async fn me_reports_draft_features_to_anonymous_callers() {
    let svc = service_with(|c| c.llm_vision_model = Some("vision-test".into()));
    let req = Request::builder().uri("/api/me").body(Body::empty()).unwrap();
    let resp = routes::app(svc).oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let v: Value = serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(v["uid"], Value::Null);
    assert_eq!(v["drafts"], json!({"url": true, "text": true, "image": true, "video": false, "max_images": 4, "max_image_bytes": 6291456, "max_text_chars": 60000}));
    let svc = service_with(|c| c.llm_model = String::new());
    let req = Request::builder().uri("/api/me").body(Body::empty()).unwrap();
    let v: Value = serde_json::from_slice(&routes::app(svc).oneshot(req).await.unwrap().into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!((v["drafts"]["text"].clone(), v["drafts"]["image"].clone(), v["drafts"]["video"].clone()), (json!(false), json!(false), json!(false)));
}

// ----- several recipes: choices, pick, combine -------------------------------------------------

fn two_recipes() -> Value {
    json!({"recipes": [{"title": "Grandma's Pancakes", "start": "0:45", "end": "6:10"}, {"title": "Waffles", "start": null, "end": null}]})
}

/// The first user message of the n-th request to the stub model.
fn user_message(model: &Model, n: usize) -> String {
    model.bodies.lock().unwrap()[n]["messages"][1]["content"].as_str().unwrap().to_string()
}

const ALLOW_LIST: &str = "If the material holds several separate recipes, you may answer with the recipes list.";

#[tokio::test]
async fn choices_true_answers_choose() {
    let model = model_server(|_, _| (200, completion(&two_recipes()))).await;
    let svc = ai_service(&model, None);
    let (st, v) = draft(&svc, json!({"source": "text", "text": PASTED, "choices": true})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["kind"], "choose");
    assert_eq!(v["method"], "ai");
    assert_eq!(v["model"], "test-model");
    assert_eq!(v["warnings"], json!([]));
    // times are only for a video; the index is unavailable here, so `existing` is null
    assert_eq!(
        v["choices"],
        json!([
            {"title": "Grandma's Pancakes", "hint": null, "start_secs": null, "end_secs": null, "url": null, "existing": null},
            {"title": "Waffles", "hint": null, "start_secs": null, "end_secs": null, "url": null, "existing": null}
        ])
    );
    assert!(v.get("draft").is_none());
    assert_eq!(model.bodies.lock().unwrap().len(), 1);
    let sent = model.bodies.lock().unwrap()[0].clone();
    let system = sent["messages"][0]["content"].as_str().unwrap();
    assert!(system.contains(r#"{"recipes": [{"title""#) && system.contains("belong to ONE recipe as sections") && system.contains("separate recipes"), "{system}");
    assert!(user_message(&model, 0).ends_with(ALLOW_LIST));

    // a page without structured data can answer with choices too
    let pages = page_server().await;
    let model = model_server(|_, _| (200, completion(&two_recipes()))).await;
    let url = model.url.clone();
    let svc = service_with(move |c| {
        c.drafts.url_allow_private = true;
        c.llm_base_url = url;
        c.llm_base_url_fallback = String::new();
    });
    let (st, v) = draft(&svc, json!({"source": "url", "url": format!("{}/no-ld", pages.base), "choices": true})).await;
    assert_eq!((st, v["kind"].as_str()), (StatusCode::OK, Some("choose")), "{v}");
    assert_eq!(v["choices"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn without_choices_the_first_recipe_is_drafted_with_a_warning() {
    let model = model_server(|n, _| match n {
        0 => (200, completion(&two_recipes())),
        _ => (200, completion(&good_recipe())),
    })
    .await;
    let svc = ai_service(&model, None);
    let (st, v) = draft(&svc, json!({"source": "text", "text": PASTED})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["kind"], "draft");
    assert_eq!(v["draft"]["title"], "Grandma's Pancakes");
    assert_eq!(
        v["warnings"][0],
        "The material holds 2 recipes: Grandma's Pancakes, Waffles. This draft is Grandma's Pancakes; ask again with \"pick\" to draft another."
    );
    let bodies = model.bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 2, "one more question, not a repair round");
    assert_eq!(bodies[1]["messages"].as_array().unwrap().len(), 2, "a fresh conversation");
    let again = user_message(&model, 1);
    assert!(again.contains("Draft only the recipe titled \"Grandma's Pancakes\"") && !again.contains(ALLOW_LIST), "{again}");
    assert_eq!(svc.llm.available_slots(), 1);
}

#[tokio::test]
async fn pick_by_title_drafts_only_that_recipe() {
    // the model first ignores the instruction and lists the recipes: that is repaired
    let model = model_server(|n, _| match n {
        0 => (200, completion(&two_recipes())),
        _ => (200, completion(&good_recipe())),
    })
    .await;
    let svc = ai_service(&model, None);
    // a choice sent back unchanged (with hint and existing) is a valid pick
    let pick = json!({"title": "Waffles", "hint": null, "start_secs": null, "end_secs": null, "url": null, "existing": null});
    let (st, v) = draft(&svc, json!({"source": "text", "text": PASTED, "choices": true, "pick": pick})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["kind"], "draft", "a pick is never answered with choose");
    let first = user_message(&model, 0);
    assert!(first.contains("Draft only the recipe titled \"Waffles\"") && !first.contains(ALLOW_LIST), "{first}");
    let bodies = model.bodies.lock().unwrap().clone();
    assert_eq!(bodies.len(), 2);
    let fix = bodies[1]["messages"][3]["content"].as_str().unwrap();
    assert!(fix.contains("not a \"recipes\" list"), "{fix}");
}

#[tokio::test]
async fn combine_treats_the_material_as_one_recipe() {
    let model = model_server(|n, _| match n {
        0 => (200, completion(&two_recipes())),
        _ => (200, completion(&good_recipe())),
    })
    .await;
    let svc = ai_service(&model, None);
    let (st, v) = draft(&svc, json!({"source": "text", "text": PASTED, "combine": true, "choices": true})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["kind"], "draft", "combine is never answered with choose");
    let first = user_message(&model, 0);
    assert!(first.contains("Treat all of the material as one recipe") && !first.contains(ALLOW_LIST), "{first}");
    assert_eq!(model.bodies.lock().unwrap().len(), 2, "the list was sent back for repair");
}

