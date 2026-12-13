//! Manual, read-only checks of recipe drafts against a REAL model and REAL
//! public recipe pages. Ignored by default: the normal suite never needs the network.
//!
//! ```text
//! cargo test --test drafts_live -- --ignored --nocapture --test-threads=1
//! ```
//!
//! Environment:
//! * `DRAFT_LIVE_LLM_URL` (required: the OpenAI-compatible endpoint, e.g. `http://127.0.0.1:8080/v1`),
//!   `DRAFT_LIVE_LLM_FALLBACK` (default: the same endpoint),
//! * `DRAFT_LIVE_TEXT_MODEL` (required), `DRAFT_LIVE_VISION_MODEL` (needed by the picture check),
//! * `DRAFT_LIVE_IMAGES`: comma separated picture files (PNG or JPEG) for the picture check,
//! * `DRAFT_LIVE_URLS`: comma separated recipe pages for the URL check.
//!
//! Each check prints the draft, the method, the warnings and whether the preview parses.

use std::time::{Duration, Instant};

use base64::Engine;
use simmer::config::Config;
use simmer::draft::{DraftImage, DraftRequest};
use simmer::service::AppService;

fn env_or(name: &str, default: &str) -> String {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty()).unwrap_or_else(|| default.to_string())
}

fn required(name: &str) -> String {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty()).unwrap_or_else(|| panic!("set {name} to run the live draft checks"))
}

fn service() -> AppService {
    let url = "postgres://nobody:nothing@127.0.0.1:1/none";
    let pool: simmer::db::Pool = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(200)).connect_lazy(url).unwrap().into();
    let mut cfg = Config::for_tests(url);
    cfg.llm_base_url = required("DRAFT_LIVE_LLM_URL");
    cfg.llm_base_url_fallback = env_or("DRAFT_LIVE_LLM_FALLBACK", &cfg.llm_base_url);
    cfg.llm_model = required("DRAFT_LIVE_TEXT_MODEL");
    cfg.llm_vision_model = std::env::var("DRAFT_LIVE_VISION_MODEL").ok().filter(|v| !v.trim().is_empty());
    cfg.llm_timeout_secs = 300;
    cfg.llm_limits.max_response_bytes = 1024 * 1024;
    AppService::from_parts(pool, cfg)
}

async fn run(label: &str, req: DraftRequest) {
    let svc = service();
    let start = Instant::now();
    let r = svc.draft_recipe(req).await;
    let secs = start.elapsed().as_secs_f64();
    println!("\n===== {label} ({secs:.1} s) =====");
    match r {
        Ok(simmer::draft::DraftAnswer::Choose(c)) => println!("choose ({}): {:?}", c.method, c.choices.iter().map(|c| c.title.clone()).collect::<Vec<_>>()),
        Ok(simmer::draft::DraftAnswer::Draft(d)) => {
            println!("method: {}  model: {:?}", d.method, d.model);
            println!("draft: {}", serde_json::to_string_pretty(&d.draft).unwrap());
            println!("warnings: {}", serde_json::to_string_pretty(&d.warnings).unwrap());
            println!(
                "preview: ok={} ingredients={} steps={} errors={:?}",
                d.preview.ok,
                d.preview.ingredients.len(),
                d.preview.steps.len(),
                d.preview.errors.iter().map(|e| e.message.clone()).collect::<Vec<_>>()
            );
        }
        Err(e) => println!("ERROR {} {}: {}", e.status().as_u16(), e.code(), e),
    }
}

const PASTED: &str = "Lemon Drizzle Cake (from my aunt Margit)

Makes one loaf, about 10 slices. Prep 20 min, bake 45-50 min.

225g unsalted butter, softened
225g caster sugar
4 eggs
zest of 1 lemon
225g self-raising flour

For the drizzle: juice of 1½ lemons, 85g caster sugar

Heat the oven to 180C (160C fan). Beat the butter and sugar until pale and creamy, then add the eggs one at a time, slowly mixing through. Sift in the flour, add the lemon zest and mix until well combined. Line a loaf tin with baking parchment, spoon in the mixture and level the top with a spoon.
Bake for 45-50 mins until a thin skewer comes out clean.
While the cake is cooling in its tin, mix the lemon juice and sugar to make the drizzle. Prick the warm cake all over with a skewer, then pour over the drizzle. Leave in the tin until completely cool.";

#[tokio::test]
#[ignore = "contacts a real AI host"]
async fn live_text() {
    run("text", DraftRequest { source: "text".into(), url: None, text: Some(PASTED.into()), images: vec![], ..Default::default() }).await;
}

#[tokio::test]
#[ignore = "contacts a real AI host"]
async fn live_no_recipe_text() {
    run("text without a recipe", DraftRequest { source: "text".into(), url: None, text: Some("Shopping: milk, bread, 6 eggs. Call the plumber on Tuesday.".into()), images: vec![], ..Default::default() }).await;
}

#[tokio::test]
#[ignore = "contacts a real AI host"]
async fn live_images() {
    let files = env_or("DRAFT_LIVE_IMAGES", "");
    if files.is_empty() {
        println!("DRAFT_LIVE_IMAGES is not set; skipped");
        return;
    }
    for f in files.split(',') {
        let bytes = std::fs::read(f.trim()).expect("picture file");
        let media_type = if bytes.starts_with(&[0x89, b'P']) { "image/png" } else { "image/jpeg" };
        let img = DraftImage { media_type: media_type.into(), data: base64::engine::general_purpose::STANDARD.encode(&bytes) };
        run(&format!("picture {f} ({} bytes)", bytes.len()), DraftRequest { source: "image".into(), url: None, text: None, images: vec![img], ..Default::default() }).await;
    }
}

#[tokio::test]
#[ignore = "contacts real public web pages (and the AI host when a page has no structured data)"]
async fn live_urls() {
    let urls = env_or("DRAFT_LIVE_URLS", "");
    if urls.is_empty() {
        println!("DRAFT_LIVE_URLS is not set; skipped");
        return;
    }
    for u in urls.split(',') {
        run(&format!("url {u}"), DraftRequest { source: "url".into(), url: Some(u.trim().into()), text: None, images: vec![], ..Default::default() }).await;
    }
}
