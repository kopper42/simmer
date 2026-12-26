//! Video drafts end to end (`POST /api/recipes/draft` with a YouTube or Facebook video address,
//! docs/DRAFTS.md): a fake `yt-dlp` shell script written into a temp dir (it
//! records its arguments and writes the info.json and captions a test gives it), a stub page
//! server and an OpenAI-style stub model server, both on 127.0.0.1 with ephemeral ports.
//! Never the real yt-dlp, never the network. Only the thumbnail-success test uses
//! `TEST_DATABASE_URL` (the pending picture store checks the index); it skips when unset.

#[path = "common/session.rs"]
mod session;

use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use simmer::config::Config;
use simmer::draft::fetch::FetchSettings;
use simmer::draft::video::{VIMEO_LOGIN, YOUTUBE_REFUSAL};
use simmer::draft::DraftRequest;
use simmer::routes;
use simmer::service::AppService;
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tower::ServiceExt;

// ----- the fake yt-dlp ------------------------------------------------------------------------

const CALL_END: &str = "--END-OF-CALL--";

/// A fake `yt-dlp`: appends its argv (one per line, then [`CALL_END`]) to `args.txt`, then
/// runs `body` with `$dir` (the `-o` directory) and `$id` (from the last argument) set.
struct FakeYtdlp {
    dir: TempDir,
    program: PathBuf,
}

impl FakeYtdlp {
    fn script(body: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        Self::script_in(dir, body)
    }

    fn script_in(dir: TempDir, body: &str) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let args = dir.path().join("args.txt");
        let program = dir.path().join("yt-dlp");
        let text = format!(
            r#"#!/bin/sh
{{ printf '%s\n' "$@"; echo '{CALL_END}'; }} >> '{}'
out=""; prev=""; last=""
for a in "$@"; do
  if [ "$prev" = "-o" ]; then out="$a"; fi
  prev="$a"; last="$a"
done
dir="${{out%/*}}"
id="${{last##*v=}}"
{body}
"#,
            args.display()
        );
        std::fs::write(&program, text).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self { dir, program }
    }

    /// Writes `info` as `<id>.info.json` and, when given, `vtt` as `<id>.en.vtt`.
    fn writing(info: &Value, vtt: Option<&str>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let info_file = dir.path().join("info.json");
        std::fs::write(&info_file, info.to_string()).unwrap();
        let mut body = format!("cp '{}' \"$dir/$id.info.json\"\n", info_file.display());
        if let Some(v) = vtt {
            let vtt_file = dir.path().join("sub.vtt");
            std::fs::write(&vtt_file, v).unwrap();
            body.push_str(&format!("cp '{}' \"$dir/$id.en.vtt\"\n", vtt_file.display()));
        }
        body.push_str("exit 0\n");
        Self::script_in(dir, &body)
    }

    /// Every call's argument list, in order.
    fn calls(&self) -> Vec<Vec<String>> {
        let text = std::fs::read_to_string(self.dir.path().join("args.txt")).unwrap_or_default();
        let mut calls = vec![];
        let mut cur = vec![];
        for l in text.lines() {
            if l == CALL_END {
                calls.push(std::mem::take(&mut cur));
            } else {
                cur.push(l.to_string());
            }
        }
        calls
    }

    fn raw_args(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("args.txt")).unwrap_or_default()
    }
}

fn fixture_vtt() -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/video/Gk3vR9xQe2A.en.vtt")).unwrap()
}

/// Manual subtitles: one cue every 10 seconds from 0 to `last`, each saying `markerNNN.`
fn marker_vtt(last: u32) -> String {
    let mut s = "WEBVTT\n\n".to_string();
    let mut t = 0;
    while t <= last {
        s.push_str(&format!("00:{:02}:{:02}.000 --> 00:{:02}:{:02}.000\nmarker{t:03}.\n\n", t / 60, t % 60, (t + 9) / 60, (t + 9) % 60));
        t += 10;
    }
    s
}

/// A yt-dlp info.json. `manual`: the English captions are manual subtitles.
fn info_json(id: &str, description: &str, pinned: Option<&str>, thumbnail: Option<&str>, chapters: Value, manual: bool) -> Value {
    let mut comments = vec![json!({"id": "c1", "text": "Great video!", "author": "@viewer", "author_is_uploader": false, "is_pinned": false})];
    if let Some(p) = pinned {
        comments.push(json!({"id": "c2", "text": p, "author": "@simmerkitchen", "author_is_uploader": true, "is_pinned": true}));
    }
    let caps = json!({"en": [{"ext": "vtt", "url": "https://www.youtube.com/api/timedtext?v=x&lang=en&fmt=vtt"}]});
    json!({
        "id": id,
        "title": "Garlic Confit & Confit Garlic Pasta",
        "channel": "Simmer Kitchen",
        "uploader": "Simmer Kitchen Uploads",
        "description": description,
        "duration": 200,
        "thumbnail": thumbnail,
        "chapters": chapters,
        "subtitles": if manual { caps.clone() } else { json!({}) },
        "automatic_captions": if manual { json!({}) } else { caps },
        "comments": comments,
    })
}

fn two_chapters() -> Value {
    json!([
        {"start_time": 0.0, "end_time": 20.0, "title": "Intro"},
        {"start_time": 20.0, "end_time": 70.0, "title": "Garlic confit"},
        {"start_time": 70.0, "end_time": 120.0, "title": "Confit garlic pasta"},
        {"start_time": 120.0, "end_time": 200.0, "title": "Tasting"}
    ])
}

// ----- stubs ----------------------------------------------------------------------------------

const LD_GRAPH: &str = r#"<!doctype html><html><head><title>Pancakes | Site</title>
<script type="application/ld+json">{"@context":"https://schema.org","@graph":[{"@type":"WebSite","name":"Site"},
{"@type":["Recipe"],"name":"Weekend Pancakes","recipeYield":"4","recipeIngredient":["2 cups flour","2 eggs","1 1/2 cups milk"],
 "recipeInstructions":[{"@type":"HowToStep","text":"Whisk the flour, eggs and milk in a bowl."},{"@type":"HowToStep","text":"Fry for 3 minutes per side."}]}]}
</script></head><body><p>Story...</p></body></html>"#;

const LD_ARRAY: &str = r#"<html><head><script type="application/ld+json">[{"@type":"Organization","name":"X"},
{"@type":"Recipe","name":"Garlic Toast","recipeYield":"2","recipeIngredient":["4 slices bread","2 cloves garlic","3 tbsp butter, softened"],
 "recipeInstructions":["Mash the garlic into the butter.","Spread on the bread and toast."]}]</script></head><body></body></html>"#;

const NO_LD: &str = "<html><head><title>About us</title></head><body><p>We are a small kitchen blog with no recipe on this page at all, just words.</p></body></html>";

struct Pages {
    base: String,
    hits: Arc<Mutex<Vec<String>>>,
}

impl Pages {
    fn hits_of(&self, path: &str) -> usize {
        self.hits.lock().unwrap().iter().filter(|p| *p == path).count()
    }
}

fn jpeg() -> Vec<u8> {
    std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/images/a.jpg")).unwrap()
}

async fn page_server() -> Pages {
    use axum::routing::get;
    let hits: Arc<Mutex<Vec<String>>> = Arc::default();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let h = hits.clone();
    let html = |s: &'static str| move || async move { ([("content-type", "text/html; charset=utf-8")], s) };
    let app = axum::Router::new()
        .route("/ld-graph", get(html(LD_GRAPH)))
        .route("/ld-array", get(html(LD_ARRAY)))
        .route("/no-ld", get(html(NO_LD)))
        // a second address of the recipe page, and a redirect to a page that is gone
        .route("/moved", get(|| async { axum::response::Redirect::temporary("/ld-graph") }))
        .route("/go", get(|| async { axum::response::Redirect::temporary("/gone") }))
        .route("/thumb.jpg", get(|| async { ([("content-type", "image/jpeg")], jpeg()) }))
        .route("/missing.jpg", get(|| async { (StatusCode::NOT_FOUND, [("content-type", "text/html")], "<p>nope</p>") }))
        .layer(axum::middleware::from_fn(move |req: axum::extract::Request, next: axum::middleware::Next| {
            let h = h.clone();
            async move {
                h.lock().unwrap().push(req.uri().path().to_string());
                next.run(req).await
            }
        }));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Pages { base: format!("http://{addr}"), hits }
}

struct Model {
    url: String,
    bodies: Arc<Mutex<Vec<Value>>>,
}

impl Model {
    fn count(&self) -> usize {
        self.bodies.lock().unwrap().len()
    }

    /// The first user message of the n-th request.
    fn user(&self, n: usize) -> String {
        self.bodies.lock().unwrap()[n]["messages"][1]["content"].as_str().unwrap().to_string()
    }
}

/// OpenAI-style stub: `respond(n)` gives the content of the n-th answer (0-based).
async fn model_server(respond: impl Fn(usize) -> Value + Send + Sync + 'static) -> Model {
    let bodies: Arc<Mutex<Vec<Value>>> = Arc::default();
    let respond = Arc::new(respond);
    let b = bodies.clone();
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
            let (b, r) = (b.clone(), respond.clone());
            async move {
                let n = {
                    let mut g = b.lock().unwrap();
                    g.push(body);
                    g.len() - 1
                };
                let content = r(n);
                ([("content-type", "application/json")], json!({"choices": [{"message": {"role": "assistant", "content": content.to_string()}}]}).to_string())
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Model { url: format!("http://{addr}/v1"), bodies }
}

fn confit_recipe() -> Value {
    json!({"recipe": {"title": "Garlic Confit", "description": null, "servings": null, "prep_minutes": null, "cook_minutes": null,
        "source": "somewhere else", "tags": [], "categories": [],
        "body": "Peel @garlic{3%heads} and cover with @olive oil{300%ml}.\n\nCook gently for ~{40%minutes} and add @salt.\n"}, "warnings": []})
}

/// The first warning of an AI draft from a video with few ingredients or no amounts.
const FRAGMENT_WARNING: &str = "The video gives only part of a recipe (few ingredients or no amounts); treat this draft as a starting point.";
const NO_RECIPE: &str = "no recognisable recipe was found in the video's description or transcript";

// ----- service and requests -------------------------------------------------------------------

/// A service without a database (the pool is lazy and never connects); 127.0.0.1 pages are
/// allowed; `model` is the text model (None = no model configured).
fn service(yt: Option<&FakeYtdlp>, model: Option<&Model>, f: impl FnOnce(&mut Config)) -> AppService {
    let url = "postgres://nobody:nothing@127.0.0.1:1/none";
    let pool: simmer::db::Pool = sqlx::postgres::PgPoolOptions::new().acquire_timeout(Duration::from_millis(200)).connect_lazy(url).unwrap().into();
    let mut cfg = Config::for_tests(url);
    cfg.drafts.url_allow_private = true;
    cfg.drafts.video_ytdlp = yt.map(|y| y.program.clone());
    cfg.llm_base_url_fallback = String::new();
    match model {
        Some(m) => cfg.llm_base_url = m.url.clone(),
        None => cfg.llm_model = String::new(),
    }
    f(&mut cfg);
    AppService::from_parts(pool, cfg)
}

async fn draft(svc: &AppService, body: Value) -> (StatusCode, Value) {
    let (svc, login) = session::offline(svc, session::USER, false);
    let app = routes::app(svc);
    let req = Request::builder()
        .method("POST")
        .uri("/api/recipes/draft")
        .header("content-type", "application/json")
        .header("cookie", &login.cookie)
        .header("x-csrf-token", &login.csrf)
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

fn code(v: &Value) -> &str {
    v["error"]["code"].as_str().unwrap_or("")
}

fn warnings(v: &Value) -> Vec<String> {
    v["warnings"].as_array().map(|a| a.iter().map(|w| w.as_str().unwrap_or("").to_string()).collect()).unwrap_or_default()
}

const VIDEO_WARNING: &str = "Drafted from a video's spoken words and description; check the amounts.";
const CUT_WARNING: &str = "The video's text was too long; only its first part was read.";
const ALLOW_LIST: &str = "If the material holds several separate recipes, you may answer with the recipes list.";

// ----- 1. URL forms ---------------------------------------------------------------------------

#[tokio::test]
async fn every_youtube_form_runs_ytdlp_once_with_the_canonical_url_only() {
    let info = info_json("ignored0000", "Garlic confit.", None, None, json!([]), false);
    let yt = FakeYtdlp::writing(&info, Some(&fixture_vtt()));
    let model = model_server(|_| confit_recipe()).await;
    let svc = service(Some(&yt), Some(&model), |_| {});
    let forms = [
        ("https://www.youtube.com/watch?v=Watch000001&si=ORIGSTRING&t=42s", "Watch000001"),
        ("https://youtu.be/Youtu000002?si=ORIGSTRING", "Youtu000002"),
        ("https://www.youtube.com/shorts/Short000003?feature=ORIGSTRING", "Short000003"),
        ("http://m.youtube.com/watch?feature=ORIGSTRING&v=Mobil000004", "Mobil000004"),
        ("https://music.youtube.com/watch?v=Music000005&list=ORIGSTRING", "Music000005"),
        ("https://youtube.com/live/Liveo000006?ORIGSTRING", "Liveo000006"),
        ("https://www.youtube.com/embed/Embed000007/?ORIGSTRING=1", "Embed000007"),
        ("  https://WWW.YouTube.com/watch?v=Upper000008#ORIGSTRING  ", "Upper000008"),
    ];
    for (i, (url, id)) in forms.iter().enumerate() {
        let (st, v) = draft(&svc, json!({"source": "url", "url": url})).await;
        assert_eq!(st, StatusCode::OK, "{url}: {v}");
        assert_eq!(v["draft"]["source"], format!("https://www.youtube.com/watch?v={id}"), "{url}");
        let calls = yt.calls();
        assert_eq!(calls.len(), i + 1, "{url}: one yt-dlp run per request");
        let args = &calls[i];
        let n = args.len();
        assert_eq!(&args[n - 2..], ["--".to_string(), format!("https://www.youtube.com/watch?v={id}")], "{url}");
        assert_eq!(args.iter().filter(|a| a.as_str() == "--").count(), 1, "{url}");
        assert!(args.iter().all(|a| !a.contains("youtu.be") && !a.contains("shorts")), "{url}: {args:?}");
    }
    let raw = yt.raw_args();
    assert!(!raw.contains("ORIGSTRING") && !raw.contains("si=") && !raw.contains("list="), "nothing the user typed reaches yt-dlp:\n{raw}");
    // the full, exact argument list of one run
    let first = &yt.calls()[0];
    let out = first.iter().position(|a| a == "-o").unwrap();
    assert!(first[out + 1].ends_with("/%(id)s.%(ext)s") && first[out + 1].contains("recipe-video-"), "{first:?}");
    let mut expected: Vec<String> = [
        "--ignore-config", "--no-playlist", "--skip-download", "--no-progress", "--no-warnings", "--ignore-errors", "--write-info-json",
        "--write-subs",
        "--write-auto-subs", "--sub-format", "vtt", "--sub-langs", "en.*,en,-live_chat", "--write-comments", "--extractor-args",
        "youtube:max_comments=20,all,0,0;comment_sort=top", "-o",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    expected.push(first[out + 1].clone());
    expected.push("--".into());
    expected.push("https://www.youtube.com/watch?v=Watch000001".into());
    assert_eq!(first, &expected);
    assert_eq!(model.count(), forms.len());
}

// ----- 2. AI draft from a video ---------------------------------------------------------------

const DESCRIPTION: &str = "Garlic confit: 3 heads of garlic, 300 ml olive oil.\nNo printable recipe, sorry.\nMy knife: https://amzn.to/3xYzAbc";
const PINNED: &str = "Correction: the confit needs 300 ml oil, not 250 ml. Shop: https://www.instagram.com/simmer.kitchen/";

/// A fake yt-dlp that writes `info` as `<name>.info.json`, whatever address it is given.
fn facebook_ytdlp(name: &str, info: &Value) -> FakeYtdlp {
    let dir = tempfile::tempdir().unwrap();
    let info_file = dir.path().join("info.json");
    std::fs::write(&info_file, info.to_string()).unwrap();
    let body = format!("cp '{}' \"$dir/{name}.info.json\"\nexit 0\n", info_file.display());
    FakeYtdlp::script_in(dir, &body)
}

/// What yt-dlp gives for a Facebook reel: the counts and the page name around the title, no
/// channel, no captions, no chapters, no comments.
fn facebook_info() -> Value {
    json!({
        "id": "1834574887663460",
        "_type": "video",
        "extractor": "facebook",
        "extractor_key": "Facebook",
        "title": "2.9K reactions · 577 shares | Garlic confit, slow and soft | Simmer Kitchen",
        "uploader": "Simmer Kitchen",
        "channel": null,
        "description": DESCRIPTION,
        "duration": 72.312,
        "thumbnail": null,
        "subtitles": {},
        "automatic_captions": {},
        "webpage_url": "https://m.facebook.com/watch/?v=1834574887663460&_rdr",
    })
}

#[tokio::test]
async fn every_facebook_form_runs_ytdlp_once_with_the_canonical_url_only() {
    let yt = facebook_ytdlp("1834574887663460", &facebook_info());
    let model = model_server(|_| confit_recipe()).await;
    let svc = service(Some(&yt), Some(&model), |_| {});
    let reel = "https://www.facebook.com/reel/1834574887663460";
    let forms = [
        // (the address asked for, the canonical address, read from the cache)
        ("https://www.facebook.com/reel/1834574887663460/?mibextid=ORIGSTRING", reel, false),
        ("http://m.facebook.com/watch/?ref=ORIGSTRING&v=1834574887663460", reel, true),
        ("https://web.facebook.com/Some.Page/videos/a-title-ORIGSTRING/1834574887663460/#ORIGSTRING", reel, true),
        ("  https://WWW.Facebook.com/share/r/1AbC_d-9xZ/?mibextid=ORIGSTRING  ", "https://www.facebook.com/share/r/1AbC_d-9xZ/", false),
        ("https://facebook.com/share/v/16xYzAbCdE?ORIGSTRING", "https://www.facebook.com/share/v/16xYzAbCdE/", false),
        ("https://fb.watch/qR5tUv-W_x/?mibextid=ORIGSTRING", "https://fb.watch/qR5tUv-W_x/", false),
    ];
    let mut runs = 0;
    for (url, canonical, cached) in forms {
        let (st, v) = draft(&svc, json!({"source": "url", "url": url, "pick": {"title": "Garlic confit", "start_secs": 30}})).await;
        assert_eq!(st, StatusCode::OK, "{url}: {v}");
        assert_eq!(v["draft"]["source"], canonical, "{url}: the canonical address, and no `&t=` on Facebook");
        assert_eq!(v["draft"]["author"], "Simmer Kitchen", "{url}: the uploader, as there is no channel");
        assert_eq!(warnings(&v).last().map(String::as_str), Some(VIDEO_WARNING), "{url}");
        if !cached {
            runs += 1;
        }
        let calls = yt.calls();
        assert_eq!(calls.len(), runs, "{url}: one yt-dlp run per video");
        let args = calls.last().unwrap();
        let n = args.len();
        if !cached {
            assert_eq!(&args[n - 2..], ["--".to_string(), canonical.to_string()], "{url}");
        }
        assert_eq!(args.iter().filter(|a| a.as_str() == "--").count(), 1, "{url}");
    }
    let raw = yt.raw_args();
    assert!(!raw.contains("ORIGSTRING") && !raw.contains("mibextid") && !raw.contains("videos") && !raw.contains("youtube"), "nothing the user typed reaches yt-dlp:\n{raw}");
    // the full, exact argument list of one run: as for YouTube, without its extractor arguments
    let first = &yt.calls()[0];
    let out = first.iter().position(|a| a == "-o").unwrap();
    let mut expected: Vec<String> = [
        "--ignore-config", "--no-playlist", "--skip-download", "--no-progress", "--no-warnings", "--ignore-errors", "--write-info-json",
        "--write-subs", "--write-auto-subs", "--sub-format", "vtt", "--sub-langs", "en.*,en,-live_chat", "--write-comments", "-o",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    expected.push(first[out + 1].clone());
    expected.push("--".into());
    expected.push(reel.into());
    assert_eq!(first, &expected);
    // what the model reads: the title without Facebook's counts and page name
    let user = model.user(0);
    for needle in [
        "the video https://www.facebook.com/reel/1834574887663460",
        "Video: Garlic confit, slow and soft\n",
        "Channel: Simmer Kitchen\n",
        &format!("Description:\n{DESCRIPTION}\n"),
    ] {
        assert!(user.contains(needle), "material lacks {needle:?}:\n{user}");
    }
    assert!(!user.contains("reactions") && !user.contains("Transcript") && !user.contains("Chapters:"), "{user}");
}

/// What yt-dlp gives for a video of `site` (its `extractor_key`), as `<name>.info.json`.
fn site_info(site: &str, name: &str, title: &str) -> Value {
    json!({
        "id": name, "_type": "video", "extractor": site.to_lowercase(), "extractor_key": site, "title": title,
        "uploader": "simmer.kitchen", "channel": "Simmer Kitchen", "description": format!("Garlic confit, slow and soft\n{DESCRIPTION}"),
        "duration": 41.2, "thumbnail": null, "subtitles": {}, "automatic_captions": {},
    })
}

/// Every form of one site's addresses: one yt-dlp run per video, given only `fetched` (the
/// canonical address unless said otherwise); the draft's source is the canonical address.
/// `forms`: (the address asked for, the canonical address, the address yt-dlp is given, read
/// from the cache). Returns what the model was sent for the first form.
async fn site_forms(site: &str, name: &str, title: &str, forms: &[(&str, &str, &str, bool)], never: &[&str]) -> String {
    let yt = facebook_ytdlp(name, &site_info(site, name, title));
    let model = model_server(|_| confit_recipe()).await;
    let svc = service(Some(&yt), Some(&model), |_| {});
    let mut runs = 0;
    for (url, canonical, fetched, cached) in forms {
        let (st, v) = draft(&svc, json!({"source": "url", "url": url, "pick": {"title": "Garlic confit", "start_secs": 30}})).await;
        assert_eq!(st, StatusCode::OK, "{url}: {v}");
        assert_eq!(v["draft"]["source"], *canonical, "{url}: the canonical address, without `&t=`");
        assert_eq!(v["draft"]["author"], "Simmer Kitchen", "{url}");
        assert_eq!(warnings(&v).last().map(String::as_str), Some(VIDEO_WARNING), "{url}");
        if !cached {
            runs += 1;
        }
        let calls = yt.calls();
        assert_eq!(calls.len(), runs, "{url}: one yt-dlp run per video");
        let args = calls.last().unwrap();
        let n = args.len();
        if !cached {
            assert_eq!(&args[n - 2..], ["--".to_string(), fetched.to_string()], "{url}");
        }
        assert_eq!(args.iter().filter(|a| a.as_str() == "--").count(), 1, "{url}");
        assert!(!args.iter().any(|a| a == "--extractor-args"), "{url}: YouTube's comment limits are not sent");
    }
    let raw = yt.raw_args();
    for word in ["ORIGSTRING", "youtube", "facebook"].iter().chain(never) {
        assert!(!raw.contains(word), "{word} reached yt-dlp:\n{raw}");
    }
    let user = model.user(0);
    assert!(user.contains(&format!("the video {}", forms[0].1)), "{user}");
    assert!(user.contains("Channel: Simmer Kitchen\n") && user.contains(DESCRIPTION), "{user}");
    user
}

#[tokio::test]
async fn every_tiktok_form_runs_ytdlp_once_with_the_canonical_url_only() {
    let video = "https://www.tiktok.com/@_/video/7716282466570407190";
    let user = site_forms(
        "TikTok",
        "7716282466570407190",
        "Garlic confit, slow and so...",
        &[
            ("https://www.tiktok.com/@some.cook/video/7716282466570407190?is_from_webapp=ORIGSTRING&sender_device=pc", video, video, false),
            ("  http://TikTok.com/@other_name/video/7716282466570407190/#ORIGSTRING ", video, video, true),
            ("https://m.tiktok.com/v/7716282466570407190.html?ORIGSTRING", video, video, true),
            ("https://www.tiktok.com/t/ZTRabc12X/?_t=ORIGSTRING", "https://www.tiktok.com/t/ZTRabc12X/", "https://www.tiktok.com/t/ZTRabc12X/", false),
            ("https://vm.tiktok.com/ZMabc12Xy/?k=ORIGSTRING", "https://vm.tiktok.com/ZMabc12Xy/", "https://vm.tiktok.com/ZMabc12Xy/", false),
            ("http://vt.tiktok.com/ZSabc12Xy", "https://vt.tiktok.com/ZSabc12Xy/", "https://vt.tiktok.com/ZSabc12Xy/", false),
        ],
        &["some.cook", "other_name", "is_from_webapp", ".html"],
    )
    .await;
    // TikTok has no titles: the first line of the caption, not yt-dlp's shortened one
    assert!(user.contains("Video: Garlic confit, slow and soft\n") && !user.contains("slow and so..."), "{user}");
}

#[tokio::test]
async fn every_instagram_form_runs_ytdlp_once_with_the_canonical_url_only() {
    let reel = "https://www.instagram.com/reel/DaSCSoWCdAx/";
    let user = site_forms(
        "Instagram",
        "DaSCSoWCdAx",
        "Video by simmer.kitchen",
        &[
            ("https://www.instagram.com/reel/DaSCSoWCdAx/?igsh=ORIGSTRING", reel, reel, false),
            ("http://instagram.com/reels/DaSCSoWCdAx#ORIGSTRING", reel, reel, true),
            ("https://www.instagram.com/p/DaSCSoWCdAx/?utm_source=ORIGSTRING", reel, reel, true),
            ("https://www.instagram.com/tv/DaSCSoWCdAx/", reel, reel, true),
            ("https://WWW.Instagram.com/some.cook/reel/DaSCSoWCdAx/?ORIGSTRING", reel, reel, true),
        ],
        &["some.cook", "igsh", "/p/", "/tv/", "reels"],
    )
    .await;
    assert!(user.contains("Video: Garlic confit, slow and soft\n") && !user.contains("Video by"), "{user}");
}

#[tokio::test]
async fn every_vimeo_form_runs_ytdlp_once_with_the_player_address_only() {
    let (page, player) = ("https://vimeo.com/76979871", "https://player.vimeo.com/video/76979871");
    let (unlisted, unlisted_player) = ("https://vimeo.com/76979871/8272103f6e", "https://player.vimeo.com/video/76979871?h=8272103f6e");
    let user = site_forms(
        "Vimeo",
        "76979871",
        "Garlic confit on Vimeo",
        &[
            ("https://vimeo.com/76979871?share=ORIGSTRING", page, player, false),
            ("http://www.vimeo.com/video/76979871/", page, player, true),
            ("https://player.vimeo.com/video/76979871?autoplay=1&ORIGSTRING", page, player, true),
            ("https://vimeo.com/channels/ORIGSTRING/76979871", page, player, true),
            ("https://vimeo.com/groups/ORIGSTRING/videos/76979871", page, player, true),
            // an unlisted video is another address: its hash is kept
            ("https://vimeo.com/76979871/8272103f6e?share=ORIGSTRING", unlisted, unlisted_player, false),
            ("https://player.vimeo.com/video/76979871?badge=ORIGSTRING&h=8272103f6e", unlisted, unlisted_player, true),
        ],
        &["channels", "groups", "autoplay", "share", "badge"],
    )
    .await;
    assert!(user.contains("Video: Garlic confit on Vimeo\n"), "the site's own title is kept:\n{user}");
}

#[tokio::test]
async fn every_dailymotion_form_runs_ytdlp_once_with_the_canonical_url_only() {
    let video = "https://www.dailymotion.com/video/xa50n0q";
    let user = site_forms(
        "Dailymotion",
        "xa50n0q",
        "Garlic confit on Dailymotion",
        &[
            ("https://www.dailymotion.com/video/xa50n0q?start=ORIGSTRING", video, video, false),
            ("http://dailymotion.com/video/xa50n0q_garlic-confit-ORIGSTRING/", video, video, true),
            ("https://dai.ly/xa50n0q?ORIGSTRING", video, video, true),
        ],
        &["dai.ly", "start=", "garlic-confit"],
    )
    .await;
    assert!(user.contains("Video: Garlic confit on Dailymotion\n"), "{user}");
    // video links not configured: 503 for every site's address, and the page is not fetched instead
    let svc = service(None, None, |_| {});
    for url in [video, "https://vimeo.com/76979871", "https://www.instagram.com/reel/DaSCSoWCdAx/", "https://vm.tiktok.com/ZMabc12Xy/"] {
        let (st, v) = draft(&svc, json!({"source": "url", "url": url})).await;
        assert_eq!((st, code(&v)), (StatusCode::SERVICE_UNAVAILABLE, "unavailable"), "{url}: {v}");
        assert_eq!(v["error"]["message"], "video links are not enabled on this server");
    }
}

#[tokio::test]
async fn ai_draft_from_a_video_gets_the_material_source_warning_and_thumbnail_warning() {
    let pages = page_server().await;
    // the thumbnail is fetched through the safe fetcher; here it is a 404, which is a warning
    let thumb = format!("{}/missing.jpg", pages.base);
    let info = info_json("Gk3vR9xQe2A", DESCRIPTION, Some(PINNED), Some(&thumb), two_chapters(), false);
    let yt = FakeYtdlp::writing(&info, Some(&fixture_vtt()));
    let model = model_server(|_| confit_recipe()).await;
    let svc = service(Some(&yt), Some(&model), |_| {});
    let (st, v) = draft(&svc, json!({"source": "url", "url": "https://youtu.be/Gk3vR9xQe2A"})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((v["kind"].as_str(), v["method"].as_str(), v["model"].as_str()), (Some("draft"), Some("ai"), Some("test-model")), "{v}");
    assert_eq!(v["draft"]["source"], "https://www.youtube.com/watch?v=Gk3vR9xQe2A", "the canonical URL, not the model's");
    // the model named no author, so the channel is the author
    assert_eq!(v["draft"]["author"], "Simmer Kitchen");
    assert!(v["draft"].get("image").is_none(), "{v}");
    let w = warnings(&v);
    assert_eq!(w.last().map(String::as_str), Some(VIDEO_WARNING), "{w:?}");
    assert!(w.iter().any(|w| w == "The video's picture was not taken: it could not be fetched."), "{w:?}");
    assert!(!w.iter().any(|w| w.contains("The page names")), "{w:?}");
    assert!(!w.iter().any(|w| w.contains("do not appear")), "3 heads and 300 ml are in the material: {w:?}");
    assert_eq!(pages.hits_of("/missing.jpg"), 1);
    assert_eq!(model.count(), 1);
    let user = model.user(0);
    for needle in [
        "the video https://www.youtube.com/watch?v=Gk3vR9xQe2A",
        "Video: Garlic Confit & Confit Garlic Pasta\n",
        "Channel: Simmer Kitchen\n",
        "Chapters:\n0:00 Intro\n0:20 Garlic confit\n1:10 Confit garlic pasta\n2:00 Tasting\n",
        &format!("Description:\n{DESCRIPTION}\n"),
        &format!("Pinned comment:\n{PINNED}\n"),
        "Transcript (automatic captions; words and numbers may be misheard):\n[0:00] hey everyone welcome back to the kitchen today",
        ALLOW_LIST,
    ] {
        assert!(user.contains(needle), "material lacks {needle:?}:\n{user}");
    }
    assert!(!user.contains("Great video!"), "only the pinned comment is sent");
    assert!(!user.contains("hey everyone welcome back to the kitchen hey everyone"), "rolling duplicates are collapsed");
    // the order of the material
    let at = |s: &str| user.find(s).unwrap();
    assert!(at("Video:") < at("Channel:") && at("Channel:") < at("Chapters:") && at("Chapters:") < at("Description:"));
    assert!(at("Description:") < at("Pinned comment:") && at("Pinned comment:") < at("Transcript ("));
    // the excluded links were not fetched (amzn.to, instagram): nothing but the thumbnail hit the stub
    assert_eq!(pages.hits.lock().unwrap().len(), 1);

    // a thumbnail at an address the fetcher refuses is a warning as well (only 127.0.0.1 is
    // allowed here, so 10.0.0.1 is refused before any connection)
    let info = info_json("Gk3vR9xQe2B", "Garlic.", None, Some("http://10.0.0.1/x.jpg"), json!([]), true);
    let yt = FakeYtdlp::writing(&info, Some(&marker_vtt(30)));
    let svc = service(Some(&yt), Some(&model), |c| c.drafts.url_allow_private = false);
    let req: DraftRequest = serde_json::from_value(json!({"source": "url", "url": "https://www.youtube.com/watch?v=Gk3vR9xQe2B"})).unwrap();
    let v = serde_json::to_value(svc.draft_recipe_with(req, local_only()).await.unwrap()).unwrap();
    assert!(warnings(&v).iter().any(|w| w == "The video's picture was not taken: its address is not allowed."), "{v}");
    assert!(model.user(1).contains("Transcript (subtitles):\n[0:00] marker000."), "{}", model.user(1));
}

fn local_only() -> FetchSettings {
    FetchSettings { max_bytes: 1 << 20, timeout: Duration::from_secs(5), allow_private: false, extra_allowed: vec!["127.0.0.1".parse::<IpAddr>().unwrap()] }
}

#[tokio::test]
async fn video_thumbnail_becomes_the_draft_picture() {
    let Some(db) = std::env::var("TEST_DATABASE_URL").ok().filter(|s| !s.trim().is_empty()) else {
        eprintln!("TEST_DATABASE_URL not set; skipping");
        return;
    };
    let pages = page_server().await;
    let thumb = format!("{}/thumb.jpg", pages.base);
    let info = info_json("Thumb000001", DESCRIPTION, None, Some(&thumb), json!([]), false);
    let yt = FakeYtdlp::writing(&info, Some(&fixture_vtt()));
    let model = model_server(|_| confit_recipe()).await;
    let pending = tempfile::tempdir().unwrap();
    let mut cfg = Config::for_tests(&db);
    cfg.drafts.video_ytdlp = Some(yt.program.clone());
    cfg.llm_base_url = model.url.clone();
    cfg.llm_base_url_fallback = String::new();
    cfg.images.pending_dir = Some(pending.path().join("pending"));
    let svc = AppService::connect(cfg).await.expect("connect + migrate test database");
    // a picture another test left in this database's index would count as "in the collection
    // already" and not be kept as a pending one
    simmer::db::testing::truncate(&svc.pool, &["image_files"], "RESTART IDENTITY CASCADE").await;
    // only the stub's own address is allowed
    let fetch = local_only();
    let req: DraftRequest = serde_json::from_value(json!({"source": "url", "url": "https://www.youtube.com/shorts/Thumb000001"})).unwrap();
    let answer = svc.draft_recipe_with(req, fetch).await.unwrap();
    let v = serde_json::to_value(&answer).unwrap();
    assert_eq!(v["kind"], "draft", "{v}");
    let image = v["draft"]["image"].as_str().unwrap_or_else(|| panic!("no picture: {v}"));
    assert!(image.starts_with("images/") && image.ends_with(".jpg"), "{image}");
    assert_eq!(v["preview"]["image"]["width"], 32, "the preview resolves the pending picture: {}", v["preview"]);
    assert!(!warnings(&v).iter().any(|w| w.contains("picture")), "{v}");
    assert_eq!(warnings(&v).last().map(String::as_str), Some(VIDEO_WARNING));
    assert_eq!(pages.hits_of("/thumb.jpg"), 1);
    let stored: Vec<_> = std::fs::read_dir(pending.path().join("pending")).unwrap().filter_map(|e| e.ok()).collect();
    assert_eq!(stored.len(), 1, "the thumbnail is a pending picture");
}

// ----- 3. choices, then a pick by time --------------------------------------------------------

#[tokio::test]
async fn choose_by_times_then_pick_uses_the_cache_and_the_picked_span() {
    let info = info_json("Choos000001", DESCRIPTION, Some(PINNED), None, two_chapters(), true);
    let yt = FakeYtdlp::writing(&info, Some(&marker_vtt(200)));
    let model = model_server(|n| match n {
        0 => json!({"recipes": [{"title": "Garlic confit", "start": "0:20", "end": "1:10"}, {"title": "Confit garlic pasta", "start": "70", "end": "2:00"}]}),
        _ => confit_recipe(),
    })
    .await;
    let svc = service(Some(&yt), Some(&model), |_| {});
    let url = "https://youtu.be/Choos000001";
    let (st, v) = draft(&svc, json!({"source": "url", "url": url, "choices": true})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((v["kind"].as_str(), v["method"].as_str(), v["model"].as_str()), (Some("choose"), Some("ai"), Some("test-model")), "{v}");
    assert_eq!(
        v["choices"],
        json!([
            {"title": "Garlic confit", "hint": "0:20 to 1:10", "start_secs": 20, "end_secs": 70, "url": null, "existing": null},
            {"title": "Confit garlic pasta", "hint": "1:10 to 2:00", "start_secs": 70, "end_secs": 120, "url": null, "existing": null}
        ])
    );
    assert!(model.user(0).ends_with(ALLOW_LIST));
    assert!(model.user(0).contains("[3:20] marker200."), "the whole transcript: {}", model.user(0));
    assert_eq!(yt.calls().len(), 1);

    // the choice sent back unchanged
    let pick = v["choices"][1].clone();
    let (st, v) = draft(&svc, json!({"source": "url", "url": url, "choices": true, "pick": pick})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((v["kind"].as_str(), v["method"].as_str()), (Some("draft"), Some("ai")), "{v}");
    assert_eq!(yt.calls().len(), 1, "the pick reads the video from the cache");
    assert_eq!(v["draft"]["source"], "https://www.youtube.com/watch?v=Choos000001&t=70s");
    assert_eq!(warnings(&v).last().map(String::as_str), Some(VIDEO_WARNING));
    assert_eq!(model.count(), 2);
    let user = model.user(1);
    assert!(user.contains("Draft only the recipe titled \"Confit garlic pasta\"") && !user.contains(ALLOW_LIST), "{user}");
    // 70 s to 120 s with 15 s each side: cues starting at 55 s up to (not including) 135 s
    for t in (60..=130).step_by(10) {
        assert!(user.contains(&format!("marker{t:03}.")), "marker{t:03} missing:\n{user}");
    }
    for t in [0, 40, 50, 140, 200] {
        assert!(!user.contains(&format!("marker{t:03}.")), "marker{t:03} is outside the span:\n{user}");
    }
    assert!(user.contains("[1:00] marker060."), "{user}");
    // the title, chapters, description and pinned comment are kept
    for needle in ["Video: Garlic Confit", "Chapters:\n0:00 Intro\n0:20 Garlic confit", "Description:\nGarlic confit: 3 heads", "Pinned comment:\nCorrection", "Transcript (subtitles):"] {
        assert!(user.contains(needle), "{needle:?} missing:\n{user}");
    }

    // a pick with only a start: from 55 s to the end; another URL form of the same video
    let (st, v) = draft(&svc, json!({"source": "url", "url": "https://www.youtube.com/watch?v=Choos000001", "pick": {"title": "Confit garlic pasta", "start_secs": 70}})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["draft"]["source"], "https://www.youtube.com/watch?v=Choos000001&t=70s");
    let user = model.user(2);
    assert!(user.contains("marker200.") && user.contains("marker060.") && !user.contains("marker050."), "{user}");
    // a pick by title only: the whole transcript, the plain canonical source
    let (st, v) = draft(&svc, json!({"source": "url", "url": url, "pick": {"title": "Garlic confit"}})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["draft"]["source"], "https://www.youtube.com/watch?v=Choos000001");
    let user = model.user(3);
    assert!(user.contains("marker000.") && user.contains("marker200.") && user.contains("Draft only the recipe titled \"Garlic confit\""), "{user}");
    assert_eq!(yt.calls().len(), 1, "still one yt-dlp run");

    // without `choices`, the list is not an answer: the first recipe is drafted, with a warning
    let svc = service(Some(&yt), Some(&model), |_| {});
    let model_before = model.count();
    let (st, v) = draft(&svc, json!({"source": "url", "url": url})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(yt.calls().len(), 2, "a new service has its own cache");
    // the stub answers a list only to its very first request, so this is a draft directly
    assert_eq!(model.count(), model_before + 1);
    assert_eq!(v["kind"], "draft");
}

// ----- 4. linked recipe pages -----------------------------------------------------------------

#[tokio::test]
async fn one_linked_recipe_page_is_used_without_the_model() {
    let pages = page_server().await;
    let page = format!("{}/ld-graph", pages.base);
    let desc = format!("Full recipe: {page}?utm_source=youtube\nAbout: {}/no-ld\nKnife: https://amzn.to/3xYzAbc", pages.base);
    let chapters = json!([{"start_time": 0.0, "title": "Intro"}, {"start_time": 20.0, "title": "Pancakes"}, {"start_time": 90.0, "title": "Tasting"}]);
    let info = info_json("Linkd000001", &desc, None, None, chapters, false);
    let yt = FakeYtdlp::writing(&info, Some(&fixture_vtt()));
    let model = model_server(|_| confit_recipe()).await;
    let svc = service(Some(&yt), Some(&model), |_| {});
    let (st, v) = draft(&svc, json!({"source": "url", "url": "https://youtu.be/Linkd000001", "choices": true})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((v["kind"].as_str(), v["method"].as_str()), (Some("draft"), Some("structured_data")), "{v}");
    assert_eq!(v["model"], Value::Null);
    assert_eq!(v["draft"]["title"], "Weekend Pancakes");
    assert_eq!(v["draft"]["source"], page, "the page (without utm_ parameters) is the source");
    assert_eq!(v["draft"]["author"], "Simmer Kitchen", "the page names no author: the video's channel");
    assert_eq!(warnings(&v)[0], format!("Taken from the recipe page linked in the video description: {page}."));
    assert!(!warnings(&v).iter().any(|w| w == VIDEO_WARNING), "not an AI draft from the video");
    assert_eq!(model.count(), 0, "no model call");
    assert_eq!((pages.hits_of("/ld-graph"), pages.hits_of("/no-ld")), (1, 1), "both candidate links were read");
    // the same page asked for directly has no author
    let (st, v) = draft(&svc, json!({"source": "url", "url": page})).await;
    assert_eq!((st, v["method"].as_str()), (StatusCode::OK, Some("structured_data")), "{v}");
    assert_eq!(v["draft"]["author"], Value::Null, "{v}");

    // the same without a model configured: the linked page still works
    let yt2 = FakeYtdlp::writing(&info, None);
    let svc = service(Some(&yt2), None, |_| {});
    let (st, v) = draft(&svc, json!({"source": "url", "url": "https://youtu.be/Linkd000001"})).await;
    assert_eq!((st, v["method"].as_str()), (StatusCode::OK, Some("structured_data")), "{v}");

    // one linked page but two chapters that look like recipes: the model reads the video
    let chapters = two_chapters();
    let info = info_json("Linkd000002", &desc, None, None, chapters, false);
    let yt3 = FakeYtdlp::writing(&info, Some(&fixture_vtt()));
    let svc = service(Some(&yt3), Some(&model), |_| {});
    let (st, v) = draft(&svc, json!({"source": "url", "url": "https://youtu.be/Linkd000002"})).await;
    assert_eq!((st, v["method"].as_str()), (StatusCode::OK, Some("ai")), "{v}");
    assert_eq!(model.count(), 1);
    assert_eq!(v["draft"]["source"], "https://www.youtube.com/watch?v=Linkd000002");
}

#[tokio::test]
async fn two_linked_recipe_pages_are_choices_and_a_pick_drafts_one() {
    let pages = page_server().await;
    let (a, b) = (format!("{}/ld-graph", pages.base), format!("{}/ld-array", pages.base));
    let desc = format!("Pancakes: {a}\nToast: {b}");
    let info = info_json("Links000001", &desc, None, None, json!([]), false);
    let yt = FakeYtdlp::writing(&info, Some(&fixture_vtt()));
    let model = model_server(|_| confit_recipe()).await;
    let svc = service(Some(&yt), Some(&model), |_| {});
    let url = "https://www.youtube.com/watch?v=Links000001";
    let (st, v) = draft(&svc, json!({"source": "url", "url": url, "choices": true})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((v["kind"].as_str(), v["method"].as_str()), (Some("choose"), Some("links")), "{v}");
    assert_eq!(v["model"], Value::Null);
    assert_eq!(
        v["choices"],
        json!([
            {"title": "Weekend Pancakes", "hint": "127.0.0.1", "start_secs": null, "end_secs": null, "url": a, "existing": null},
            {"title": "Garlic Toast", "hint": "127.0.0.1", "start_secs": null, "end_secs": null, "url": b, "existing": null}
        ])
    );
    assert_eq!(model.count(), 0);

    // pick one: that page is drafted; the video is not read again, the other page not fetched
    let before = pages.hits.lock().unwrap().len();
    let pick = v["choices"][1].clone();
    let (st, v) = draft(&svc, json!({"source": "url", "url": url, "choices": true, "pick": pick})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!((v["kind"].as_str(), v["method"].as_str()), (Some("draft"), Some("structured_data")), "{v}");
    assert_eq!(v["draft"]["title"], "Garlic Toast");
    assert_eq!(v["draft"]["source"], b);
    // credited like a single linked page: the channel as author, and where it was taken from
    assert_eq!(v["draft"]["author"], "Simmer Kitchen", "{v}");
    assert_eq!(warnings(&v)[0], format!("Taken from the recipe page linked in the video description: {b}."));
    assert_eq!(yt.calls().len(), 1);
    assert_eq!(pages.hits.lock().unwrap()[before..], ["/ld-array".to_string()]);
    assert_eq!(model.count(), 0);
    // a page that was not among the choices is drafted as a page of its own
    let other = json!({"title": "Pancakes", "url": format!("{}/ld-graph?x=1", pages.base)});
    let (st, o) = draft(&svc, json!({"source": "url", "url": url, "pick": other})).await;
    assert_eq!((st, &o["draft"]["author"]), (StatusCode::OK, &Value::Null), "{o}");
    assert!(!warnings(&o).iter().any(|w| w.starts_with("Taken from the recipe page")), "{o}");

    // two pages without `choices`: the model reads the video
    let (st, v) = draft(&svc, json!({"source": "url", "url": url})).await;
    assert_eq!((st, v["method"].as_str()), (StatusCode::OK, Some("ai")), "{v}");
    assert_eq!(model.count(), 1);
    assert_eq!(yt.calls().len(), 1, "from the cache");
}

#[tokio::test]
async fn two_links_to_the_same_recipe_page_are_one_page() {
    let pages = page_server().await;
    let page = format!("{}/ld-graph", pages.base);
    // a second address that leads to the same page, ahead of the page's own
    let desc = format!("Recipe: {}/moved
Printable: {page}", pages.base);
    let info = info_json("Links000002", &desc, None, None, json!([]), false);
    let yt = FakeYtdlp::writing(&info, None);
    let model = model_server(|_| confit_recipe()).await;
    let svc = service(Some(&yt), Some(&model), |_| {});
    for choices in [true, false] {
        let (st, v) = draft(&svc, json!({"source": "url", "url": "https://youtu.be/Links000002", "choices": choices})).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        assert_eq!((v["kind"].as_str(), v["method"].as_str()), (Some("draft"), Some("structured_data")), "no choice between a page and itself: {v}");
        assert_eq!(v["draft"]["source"], page);
    }
    assert_eq!(model.count(), 0);
}

#[tokio::test]
async fn recipe_pages_that_are_not_used_are_named_when_the_model_finds_no_recipe() {
    let pages = page_server().await;
    let (a, b) = (format!("{}/ld-graph", pages.base), format!("{}/ld-array", pages.base));
    let model = model_server(|_| json!({"recipe": null, "reason": "only a teaser"})).await;
    // one recipe page beside a video of two recipes: the model reads the video
    let info = info_json("Named000001", &format!("About: {}/no-ld\nPancakes: {a}", pages.base), None, None, two_chapters(), false);
    let yt = FakeYtdlp::writing(&info, Some(&fixture_vtt()));
    let svc = service(Some(&yt), Some(&model), |_| {});
    let (st, v) = draft(&svc, json!({"source": "url", "url": "https://youtu.be/Named000001"})).await;
    assert_eq!((st, code(&v)), (StatusCode::UNPROCESSABLE_ENTITY, "no_recipe_found"), "{v}");
    assert_eq!(
        v["error"]["message"],
        format!("{NO_RECIPE}. The caption links to {a} and {}/no-ld; the recipe may be on one of those pages: add it by its address.", pages.base),
        "the recipe page first"
    );
    // two recipe pages without `choices`
    let info = info_json("Named000002", &format!("Pancakes: {a}\nToast: {b}"), None, None, json!([]), false);
    let yt = FakeYtdlp::writing(&info, None);
    let svc = service(Some(&yt), Some(&model), |_| {});
    let (st, v) = draft(&svc, json!({"source": "url", "url": "https://youtu.be/Named000002"})).await;
    assert_eq!((st, code(&v)), (StatusCode::UNPROCESSABLE_ENTITY, "no_recipe_found"), "{v}");
    assert_eq!(v["error"]["message"], format!("{NO_RECIPE}. The caption links to {a} and {b}; the recipe may be on one of those pages: add it by its address."));
}

// ----- 5. errors and features -----------------------------------------------------------------

#[tokio::test]
async fn ytdlp_error_is_502_with_a_short_message_without_query_strings() {
    let long = "x".repeat(400);
    let yt = FakeYtdlp::script(&format!(
        "echo '[youtube] Extracting URL'\necho 'WARNING: something first' >&2\necho \"ERROR: [youtube] $id: Sign in to confirm your age. See https://help.example/answer?token=SECRET123&x=1#frag for details {long}\" >&2\necho 'ERROR: a second error' >&2\nexit 1"
    ));
    let model = model_server(|_| confit_recipe()).await;
    let svc = service(Some(&yt), Some(&model), |_| {});
    let (st, v) = draft(&svc, json!({"source": "url", "url": "https://youtu.be/Error000001"})).await;
    assert_eq!((st, code(&v)), (StatusCode::BAD_GATEWAY, "fetch_failed"), "{v}");
    let m = v["error"]["message"].as_str().unwrap();
    let prefix = "the video could not be read: ";
    assert!(m.starts_with(&format!("{prefix}[youtube] Error000001: Sign in to confirm your age. See https://help.example/answer for details x")), "{m}");
    assert!(m.chars().count() <= prefix.chars().count() + 200, "{} chars: {m}", m.chars().count());
    assert!(!v.to_string().contains("SECRET123") && !v.to_string().contains("token") && !v.to_string().contains("frag"), "{v}");
    assert!(!m.contains("second error") && !m.contains("WARNING"));
    assert_eq!(model.count(), 0);
    // a failure is not cached: the next request runs yt-dlp again
    let (st, _) = draft(&svc, json!({"source": "url", "url": "https://youtu.be/Error000001"})).await;
    assert_eq!(st, StatusCode::BAD_GATEWAY);
    assert_eq!(yt.calls().len(), 2);
}

#[tokio::test]
async fn youtubes_bot_refusal_is_plain_and_pauses_youtube() {
    let dir = tempfile::tempdir().unwrap();
    let info_file = dir.path().join("info.json");
    std::fs::write(&info_file, info_json("ignored0000", "Garlic confit: 3 heads of garlic, 300 ml olive oil.", None, None, json!([]), false).to_string()).unwrap();
    // one video is read; every other one is refused as YouTube refuses a server it takes for a bot
    let yt = FakeYtdlp::script_in(
        dir,
        &format!(
            "case \"$id\" in Cache*) cp '{}' \"$dir/$id.info.json\"; exit 0;; esac\necho \"ERROR: [youtube] $id: Sign in to confirm you’re not a bot. Use --cookies-from-browser or --cookies for the authentication. See https://github.com/yt-dlp/yt-dlp/wiki/FAQ?x=1 for how\" >&2\nexit 1",
            info_file.display()
        ),
    );
    let model = model_server(|_| confit_recipe()).await;
    let svc = service(Some(&yt), Some(&model), |_| {});
    let (st, _) = draft(&svc, json!({"source": "url", "url": "https://youtu.be/Cache000001"})).await;
    assert_eq!(st, StatusCode::OK);
    let (st, v) = draft(&svc, json!({"source": "url", "url": "https://youtu.be/Botxx000001"})).await;
    assert_eq!((st, code(&v)), (StatusCode::BAD_GATEWAY, "fetch_failed"), "{v}");
    assert_eq!(v["error"]["message"], YOUTUBE_REFUSAL, "plain words, no yt-dlp text");
    assert_eq!(yt.calls().len(), 2);
    // the pause: another YouTube video is answered at once, without running yt-dlp
    for url in ["https://youtu.be/Botxx000002", "https://www.youtube.com/watch?v=Botxx000001"] {
        let (st, v) = draft(&svc, json!({"source": "url", "url": url})).await;
        assert_eq!((st, code(&v)), (StatusCode::BAD_GATEWAY, "fetch_failed"), "{v}");
        assert_eq!(v["error"]["message"], YOUTUBE_REFUSAL);
    }
    assert_eq!(yt.calls().len(), 2, "yt-dlp is not run while YouTube is paused");
    // a video in the cache is still answered
    let (st, v) = draft(&svc, json!({"source": "url", "url": "https://youtu.be/Cache000001"})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    // other sites are not paused (and the same words from them are not YouTube's refusal)
    let (st, v) = draft(&svc, json!({"source": "url", "url": "https://www.facebook.com/reel/1834574887663460"})).await;
    assert_eq!((st, code(&v)), (StatusCode::BAD_GATEWAY, "fetch_failed"), "{v}");
    assert!(v["error"]["message"].as_str().unwrap().starts_with("the video could not be read: "), "{v}");
    assert_eq!(yt.calls().len(), 3);
    // the pause is the service's own: a new one runs yt-dlp again
    let svc = service(Some(&yt), Some(&model), |_| {});
    let (st, _) = draft(&svc, json!({"source": "url", "url": "https://youtu.be/Botxx000002"})).await;
    assert_eq!(st, StatusCode::BAD_GATEWAY);
    assert_eq!(yt.calls().len(), 4);
}

#[tokio::test]
async fn vimeo_asking_for_a_login_is_said_plainly() {
    for error in [
        "ERROR: [vimeo] 76979871: Unable to download webpage: HTTP Error 401: Unauthorized (caused by <HTTPError 401: Unauthorized>)",
        "ERROR: [vimeo] 76979871: Cannot download embed-only video without embedding URL. Please call yt-dlp with the URL of the embedding webpage instead",
        "ERROR: [vimeo] 76979871: The web client only works when logged-in. Use --cookies",
    ] {
        let yt = FakeYtdlp::script(&format!("echo '{error}' >&2\nexit 1"));
        let svc = service(Some(&yt), None, |_| {});
        let (st, v) = draft(&svc, json!({"source": "url", "url": "https://vimeo.com/76979871"})).await;
        assert_eq!((st, code(&v)), (StatusCode::BAD_GATEWAY, "fetch_failed"), "{v}");
        assert_eq!(v["error"]["message"], VIMEO_LOGIN, "{error}");
    }
    // another Vimeo failure keeps yt-dlp's words
    let yt = FakeYtdlp::script("echo 'ERROR: [vimeo] 76979871: Video unavailable' >&2\nexit 1");
    let svc = service(Some(&yt), None, |_| {});
    let (_, v) = draft(&svc, json!({"source": "url", "url": "https://vimeo.com/76979871"})).await;
    assert_eq!(v["error"]["message"], "the video could not be read: [vimeo] 76979871: Video unavailable");
}

#[tokio::test]
async fn no_recipe_in_a_video_names_the_links_or_the_captions_pointer() {
    let pages = page_server().await;
    let model = model_server(|_| json!({"recipe": null, "reason": "only a teaser"})).await;
    let ask = |desc: String, id: &'static str| {
        let info = info_json(id, &desc, None, None, json!([]), false);
        (FakeYtdlp::writing(&info, None), format!("https://youtu.be/{id}"))
    };
    // a page without recipe data and a link hub: both named, without the query string
    let (yt, url) = ask(format!("Teaser! Recipe: {}/no-ld?token=SECRET123\nAll links: https://linktr.ee/simmer\nlink in bio", pages.base), "NoRcp000001");
    let svc = service(Some(&yt), Some(&model), |_| {});
    let (st, v) = draft(&svc, json!({"source": "url", "url": url})).await;
    assert_eq!((st, code(&v)), (StatusCode::UNPROCESSABLE_ENTITY, "no_recipe_found"), "{v}");
    assert_eq!(
        v["error"]["message"],
        format!("{NO_RECIPE}. The caption links to {}/no-ld and https://linktr.ee/simmer; the recipe may be on one of those pages: add it by its address.", pages.base)
    );
    assert!(!v.to_string().contains("SECRET123"));
    assert_eq!(pages.hits_of("/no-ld"), 1);
    // a link that could not be fetched counts too
    let (yt, url) = ask(format!("Recipe: {}/gone", pages.base), "NoRcp000002");
    let svc = service(Some(&yt), Some(&model), |_| {});
    let (_, v) = draft(&svc, json!({"source": "url", "url": url})).await;
    assert_eq!(v["error"]["message"], format!("{NO_RECIPE}. The caption links to {}/gone; the recipe may be on that page: add it by its address.", pages.base));
    // a link that leads on to a page that cannot be read: the address finally asked is named
    let (yt, url) = ask(format!("Recipe: {}/go", pages.base), "NoRcp000005");
    let svc = service(Some(&yt), Some(&model), |_| {});
    let (_, v) = draft(&svc, json!({"source": "url", "url": url})).await;
    assert_eq!(v["error"]["message"], format!("{NO_RECIPE}. The caption links to {}/gone; the recipe may be on that page: add it by its address.", pages.base));
    // an address the server does not fetch is not named either (private addresses are off here)
    let (yt, url) = ask(format!("Recipe: {}/no-ld", pages.base), "NoRcp000006");
    let svc = service(Some(&yt), Some(&model), |c| c.drafts.url_allow_private = false);
    let before = pages.hits.lock().unwrap().len();
    let (st, v) = draft(&svc, json!({"source": "url", "url": url})).await;
    assert_eq!((st, code(&v)), (StatusCode::UNPROCESSABLE_ENTITY, "no_recipe_found"), "{v}");
    assert_eq!(v["error"]["message"], NO_RECIPE);
    assert_eq!(pages.hits.lock().unwrap().len(), before, "not fetched");
    // no link, but the caption says where the recipe is
    let (yt, url) = ask("Comment “RECIPE” and I'll send it to you! https://www.instagram.com/simmer.kitchen/".into(), "NoRcp000003");
    let svc = service(Some(&yt), Some(&model), |_| {});
    let (st, v) = draft(&svc, json!({"source": "url", "url": url})).await;
    assert_eq!((st, code(&v)), (StatusCode::UNPROCESSABLE_ENTITY, "no_recipe_found"), "{v}");
    assert_eq!(
        v["error"]["message"],
        format!("{NO_RECIPE}. The caption says the recipe is elsewhere (in the creator's profile, in the comments, or sent on request), where this server cannot read it.")
    );
    // neither: the message as before
    let (yt, url) = ask("Just a teaser.".into(), "NoRcp000004");
    let svc = service(Some(&yt), Some(&model), |_| {});
    let (_, v) = draft(&svc, json!({"source": "url", "url": url})).await;
    assert_eq!(v["error"]["message"], NO_RECIPE);
}

#[tokio::test]
async fn a_fragment_is_marked_first_and_caption_titles_get_no_note() {
    let two = |title: &str| {
        let mut r = confit_recipe();
        r["recipe"]["title"] = json!(title);
        r["recipe"]["body"] = json!("Peel @garlic{3%heads} and cover with @olive oil{300%ml}.\n");
        r
    };
    let model = model_server(move |n| match n {
        0 => two("Garlic Confit"),
        _ => two("Slow garlic confit"),
    })
    .await;
    // YouTube: the fragment warning first, then the title note
    let info = info_json("Frag0000001", DESCRIPTION, None, None, json!([]), false);
    let yt = FakeYtdlp::writing(&info, None);
    let svc = service(Some(&yt), Some(&model), |_| {});
    let (st, v) = draft(&svc, json!({"source": "url", "url": "https://youtu.be/Frag0000001"})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let w = warnings(&v);
    assert_eq!(w[..2], [FRAGMENT_WARNING.to_string(), TITLE_NOTE.to_string()], "{w:?}");
    assert_eq!(w.last().map(String::as_str), Some(VIDEO_WARNING), "{w:?}");
    // TikTok: its title is the caption's first line, so no note
    let yt = facebook_ytdlp("7716282466570407190", &site_info("TikTok", "7716282466570407190", "Garlic confit, slow and so..."));
    let svc = service(Some(&yt), Some(&model), |_| {});
    let (st, v) = draft(&svc, json!({"source": "url", "url": "https://www.tiktok.com/@a/video/7716282466570407190"})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["draft"]["title"], "Slow garlic confit");
    let w = warnings(&v);
    assert_eq!(w[0], FRAGMENT_WARNING, "{w:?}");
    assert!(!w.iter().any(|w| w.starts_with("The model wrote this title")), "{w:?}");
}

#[tokio::test]
async fn ytdlp_timeout_is_502() {
    let yt = FakeYtdlp::script("sleep 30");
    let model = model_server(|_| confit_recipe()).await;
    let svc = service(Some(&yt), Some(&model), |c| c.drafts.video_timeout_secs = 1);
    let t0 = std::time::Instant::now();
    let (st, v) = draft(&svc, json!({"source": "url", "url": "https://youtu.be/Sleep000001"})).await;
    assert!(t0.elapsed() < Duration::from_secs(10), "{:?}", t0.elapsed());
    assert_eq!((st, code(&v)), (StatusCode::BAD_GATEWAY, "fetch_failed"), "{v}");
    assert_eq!(v["error"]["message"], "the video could not be read: it took longer than 1 seconds");
    assert_eq!(model.count(), 0);
}

#[tokio::test]
async fn video_without_a_model_and_without_a_linked_page_is_503() {
    let info = info_json("NoMdl000001", DESCRIPTION, Some(PINNED), None, two_chapters(), false);
    let yt = FakeYtdlp::writing(&info, Some(&fixture_vtt()));
    let svc = service(Some(&yt), None, |_| {});
    let (st, v) = draft(&svc, json!({"source": "url", "url": "https://youtu.be/NoMdl000001", "choices": true})).await;
    assert_eq!((st, code(&v)), (StatusCode::SERVICE_UNAVAILABLE, "unavailable"), "{v}");
    assert_eq!(v["error"]["message"], "no AI model is configured (LLM_MODEL), so a video cannot be turned into a recipe");
    // the video is read first (a linked recipe page needs no model)
    assert_eq!(yt.calls().len(), 1);
    // video not configured at all: 503 without running anything
    let svc = service(None, None, |_| {});
    let (st, v) = draft(&svc, json!({"source": "url", "url": "https://youtu.be/NoMdl000001"})).await;
    assert_eq!((st, code(&v)), (StatusCode::SERVICE_UNAVAILABLE, "unavailable"), "{v}");
    assert_eq!(v["error"]["message"], "video links are not enabled on this server");
    // the same for a Facebook video: its page is not fetched instead
    let (st, v) = draft(&svc, json!({"source": "url", "url": "https://www.facebook.com/reel/1834574887663460"})).await;
    assert_eq!((st, code(&v)), (StatusCode::SERVICE_UNAVAILABLE, "unavailable"), "{v}");
    assert_eq!(v["error"]["message"], "video links are not enabled on this server");
    assert_eq!(yt.calls().len(), 1);
}

#[tokio::test]
async fn me_reports_video_only_with_ytdlp_and_a_model() {
    let yt = FakeYtdlp::script("exit 0");
    let model = model_server(|_| confit_recipe()).await;
    for (with_yt, with_model, expected) in [(true, true, true), (true, false, false), (false, true, false), (false, false, false)] {
        let svc = service(with_yt.then_some(&yt), with_model.then_some(&model), |_| {});
        let req = Request::builder().uri("/api/me").body(Body::empty()).unwrap();
        let resp = routes::app(svc).oneshot(req).await.unwrap();
        let v: Value = serde_json::from_slice(&resp.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!(v["drafts"]["video"], json!(expected), "yt-dlp {with_yt}, model {with_model}: {v}");
    }
    // an empty path is "off"
    let svc = service(Some(&yt), Some(&model), |c| c.drafts.video_ytdlp = Some(PathBuf::new()));
    assert_eq!(svc.draft_features()["video"], json!(false));
    assert!(yt.calls().is_empty(), "/api/me never runs yt-dlp");
}

// ----- 6. a long transcript -------------------------------------------------------------------

#[tokio::test]
async fn a_long_transcript_is_cut_with_a_warning() {
    let info = info_json("LongT000001", DESCRIPTION, Some(PINNED), None, two_chapters(), true);
    let vtt = marker_vtt(3000);
    let yt = FakeYtdlp::writing(&info, Some(&vtt));
    let model = model_server(|_| confit_recipe()).await;
    let svc = service(Some(&yt), Some(&model), |c| c.drafts.max_text_chars = 1500);
    let (st, v) = draft(&svc, json!({"source": "url", "url": "https://youtu.be/LongT000001"})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let w = warnings(&v);
    assert_eq!(w.first().map(String::as_str), Some(CUT_WARNING), "{w:?}");
    assert_eq!(w.last().map(String::as_str), Some(VIDEO_WARNING), "{w:?}");
    let user = model.user(0);
    let material = user.split("<<<MATERIAL\n").nth(1).unwrap().split("\nMATERIAL>>>").next().unwrap().trim_end();
    assert!(material.ends_with("[transcript cut]"), "{material}");
    assert!(material.chars().count() <= 1500, "{} chars", material.chars().count());
    assert!(material.contains("Pinned comment:\nCorrection") && material.contains("marker000.") && !material.contains("marker3000."), "{material}");

    // a transcript that fits: no marker, no warning
    let svc = service(Some(&yt), Some(&model), |c| c.drafts.max_text_chars = 200_000);
    let (st, v) = draft(&svc, json!({"source": "url", "url": "https://youtu.be/LongT000001"})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(!warnings(&v).iter().any(|w| w == CUT_WARNING));
    assert!(!model.user(1).contains("[transcript cut]") && model.user(1).contains("marker3000."));
}

// ----- 6b. the draft's title ------------------------------------------------------------------

/// [`confit_recipe`] with this title and these warnings from the model.
fn confit_titled(title: &str, warnings: Value) -> Value {
    let mut r = confit_recipe();
    r["recipe"]["title"] = json!(title);
    r["warnings"] = warnings;
    r
}

const TITLE_NOTE: &str = "The model wrote this title. The video is titled “Garlic Confit & Confit Garlic Pasta”.";

#[tokio::test]
async fn a_title_the_model_wrote_is_named_next_to_the_videos_title() {
    let info = info_json("Title000001", DESCRIPTION, Some(PINNED), None, two_chapters(), true);
    let yt = FakeYtdlp::writing(&info, Some(&marker_vtt(3000)));
    let model = model_server(|n| match n {
        0 => confit_titled("Garlic Confit", json!(["Check the oil temperature."])),
        1 => confit_titled("garlic confit & confit garlic pasta!", json!([])),
        2 => confit_titled("pasta with garlic confit", json!([])),
        3 => confit_titled("3 heads of garlic, slowly", json!([])),
        _ => confit_titled("Garlic Confit", json!([])),
    })
    .await;
    let url = "https://youtu.be/Title000001";

    // a title of its own: the note names the video's title, after the cut warning and before
    // the model's own warnings; a title with a capital first letter is unchanged
    let svc = service(Some(&yt), Some(&model), |c| c.drafts.max_text_chars = 1500);
    let (st, v) = draft(&svc, json!({"source": "url", "url": url})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["draft"]["title"], "Garlic Confit");
    let w = warnings(&v);
    assert_eq!(w[..3], [CUT_WARNING.to_string(), TITLE_NOTE.to_string(), "Check the oil temperature.".to_string()], "{w:?}");
    assert_eq!(w.last().map(String::as_str), Some(VIDEO_WARNING), "{w:?}");

    // the video's own title apart from case and punctuation: no note; the first letter is made a capital
    let svc = service(Some(&yt), Some(&model), |_| {});
    let (st, v) = draft(&svc, json!({"source": "url", "url": url})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["draft"]["title"], "Garlic confit & confit garlic pasta!");
    assert!(!warnings(&v).iter().any(|w| w.starts_with("The model wrote this title")), "{v}");

    // a picked title was chosen by the user: no note, but still a capital first letter
    let (st, v) = draft(&svc, json!({"source": "url", "url": url, "pick": {"title": "Confit garlic pasta", "start_secs": 70}})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["draft"]["title"], "Pasta with garlic confit");
    assert!(!warnings(&v).iter().any(|w| w.starts_with("The model wrote this title")), "{v}");

    // a title starting with a digit is unchanged, and gets the note
    let (st, v) = draft(&svc, json!({"source": "url", "url": url})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["draft"]["title"], "3 heads of garlic, slowly");
    assert_eq!(warnings(&v)[0], TITLE_NOTE, "{v}");

    // `combine` gets the note like a plain request
    let (st, v) = draft(&svc, json!({"source": "url", "url": url, "combine": true})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(warnings(&v)[0], TITLE_NOTE, "{v}");
    assert_eq!(model.count(), 5);
}

// ----- 7. limits and odd input ------------------------------------------------------------------

async fn draft_with_headers(svc: &AppService, body: Value) -> (StatusCode, axum::http::HeaderMap, Value) {
    let (svc, login) = session::offline(svc, session::USER, false);
    let app = routes::app(svc);
    let req = Request::builder()
        .method("POST")
        .uri("/api/recipes/draft")
        .header("content-type", "application/json")
        .header("cookie", &login.cookie)
        .header("x-csrf-token", &login.csrf)
        .body(Body::from(body.to_string()))
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    let (status, headers) = (resp.status(), resp.headers().clone());
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (status, headers, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
}

/// Waits until the fake yt-dlp has been started `n` times in all.
async fn started(yt: &FakeYtdlp, n: usize) {
    for _ in 0..200 {
        if yt.calls().len() >= n {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("yt-dlp was not started {n} times");
}

#[tokio::test]
async fn yt_dlp_runs_are_limited_and_one_more_is_busy_with_retry_after() {
    let dir = tempfile::tempdir().unwrap();
    let info_file = dir.path().join("info.json");
    std::fs::write(&info_file, info_json("ignored0000", "Garlic confit: 3 heads of garlic, 300 ml olive oil.", None, None, json!([]), false).to_string()).unwrap();
    // every run takes a moment
    let yt = FakeYtdlp::script_in(dir, &format!("sleep 2\ncp '{}' \"$dir/$id.info.json\"\nexit 0\n", info_file.display()));
    let model = model_server(|_| confit_recipe()).await;
    let svc = service(Some(&yt), Some(&model), |c| c.drafts.video_max_concurrent = 1);

    let s1 = svc.clone();
    let first = tokio::spawn(async move { draft(&s1, json!({"source": "url", "url": "https://youtu.be/Limit000001"})).await });
    started(&yt, 1).await;
    // the only slot is taken: another video is 429 busy at once, with Retry-After, and yt-dlp is not started
    let (st, headers, v) = draft_with_headers(&svc, json!({"source": "url", "url": "https://youtu.be/Limit000002"})).await;
    assert_eq!((st, code(&v)), (StatusCode::TOO_MANY_REQUESTS, "busy"), "{v}");
    assert_eq!(headers.get("retry-after").and_then(|h| h.to_str().ok()), Some("2"), "{headers:?}");
    assert_eq!(yt.calls().len(), 1);
    let (st, v) = first.await.unwrap();
    assert_eq!(st, StatusCode::OK, "{v}");

    // a video in the cache needs no slot, even while another run holds it
    let s2 = svc.clone();
    let third = tokio::spawn(async move { draft(&s2, json!({"source": "url", "url": "https://youtu.be/Limit000003"})).await });
    started(&yt, 2).await;
    let (st, v) = draft(&svc, json!({"source": "url", "url": "https://youtu.be/Limit000001"})).await;
    assert_eq!(st, StatusCode::OK, "cache hit while the slot is taken: {v}");
    assert_eq!(yt.calls().len(), 2);
    assert_eq!(third.await.unwrap().0, StatusCode::OK);
    // the slot is free again
    let (st, v) = draft(&svc, json!({"source": "url", "url": "https://youtu.be/Limit000002"})).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(yt.calls().len(), 3);
}

#[tokio::test]
async fn a_held_inference_slot_carries_several_calls() {
    use simmer::llm::{LlmClient, LlmLimits, LlmSettings};
    let model = model_server(|n| json!({"n": n})).await;
    let llm = LlmClient::with_settings(LlmSettings {
        base_url: model.url.clone(),
        fallback_url: String::new(),
        model: "test-model".into(),
        api_key: None,
        budget: Duration::from_secs(10),
        limits: LlmLimits::default(),
    });
    let slot = llm.take_slot().unwrap();
    assert_eq!(llm.available_slots(), 0);
    // while it is held, nobody else gets it
    let e = llm.chat_json_repair("test-model", "sys", json!("u"), 0, |a| a.map(|_| ())).await.unwrap_err();
    assert_eq!(e.code(), "busy");
    assert_eq!(llm.take_slot().err().map(|e| e.code()), Some("busy"));
    // the holder asks twice in a row without letting go
    for want in [0, 1] {
        let got = llm.chat_json_repair_held(&slot, "test-model", "sys", json!("u"), 0, |a| a.map(|v| v["n"].as_u64())).await.unwrap().unwrap();
        assert_eq!(got, Some(want));
        assert_eq!(llm.available_slots(), 0);
    }
    drop(slot);
    assert_eq!(llm.available_slots(), 1);
    assert_eq!(model.count(), 2);
}
