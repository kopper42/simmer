//! Suggestions for the free days of the meal plan (docs/MEAL_PLAN.md 14.6 and 14.9, the tests of
//! 14.13 "Suggestions"): the job and its rules, what is sent to the model, what the server keeps
//! of its answer, and Keep all through the batch route. Through the HTTP router with its gate, on
//! both backends.
//!
//! The model is a local OpenAI-style stub on 127.0.0.1 that records every request and answers
//! with what the test's closure makes of it (so an answer can name the short ids the server
//! gave the candidates). It can hold its answers, to keep a job running. Who may call the routes
//! in general is tests/access_rules.rs. Needs TEST_DATABASE_URL (skips without it); the tests
//! share the database, so each holds `DB_LOCK` and starts by emptying the plan's tables.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use common::session::{self, Login};
use common::{Fx, DB_LOCK};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::access::{AccessConfig, Group, Level};
use simmer::config::Config;
use simmer::db::testing;
use simmer::db::Pool;
use simmer::service::meal_plan::MAX_SUGGEST_CANDIDATES;
use simmer::service::AppService;
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tower::ServiceExt;

// ----- the model --------------------------------------------------------------------------------

type Answer = Box<dyn Fn(usize, &Value) -> String + Send + Sync>;

#[derive(Clone)]
struct Model {
    url: String,
    bodies: Arc<Mutex<Vec<Value>>>,
    answer: Arc<Mutex<Answer>>,
    hold: Arc<Mutex<Option<Arc<Notify>>>>,
}

impl Model {
    async fn start() -> Model {
        let m = Model {
            url: String::new(),
            bodies: Arc::default(),
            answer: Arc::new(Mutex::new(Box::new(|_, _| json!({"days": []}).to_string()))),
            hold: Arc::default(),
        };
        let mm = m.clone();
        let app = axum::Router::new().route(
            "/v1/chat/completions",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
                let m = mm.clone();
                async move {
                    let n = {
                        let mut b = m.bodies.lock().unwrap();
                        b.push(body.clone());
                        b.len() - 1
                    };
                    let hold = m.hold.lock().unwrap().clone();
                    if let Some(h) = hold {
                        h.notified().await;
                    }
                    let user: Value = serde_json::from_str(body["messages"][1]["content"].as_str().unwrap_or("null")).unwrap_or(Value::Null);
                    let content = (m.answer.lock().unwrap())(n, &user);
                    let text = json!({"choices": [{"message": {"role": "assistant", "content": content}}]}).to_string();
                    (StatusCode::OK, [("content-type", "application/json")], text)
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Model { url: format!("http://{addr}/v1"), ..m }
    }

    fn answer(&self, f: impl Fn(usize, &Value) -> String + Send + Sync + 'static) {
        *self.answer.lock().unwrap() = Box::new(f);
    }
    fn asked(&self) -> usize {
        self.bodies.lock().unwrap().len()
    }
    fn system(&self, n: usize) -> String {
        self.bodies.lock().unwrap()[n]["messages"][0]["content"].as_str().unwrap().to_string()
    }
    /// The first user message of request `n`, read as JSON.
    fn user(&self, n: usize) -> Value {
        serde_json::from_str(self.bodies.lock().unwrap()[n]["messages"][1]["content"].as_str().unwrap()).unwrap()
    }
    /// The first user message of request `n` as text (a draft's is not JSON).
    fn user_text(&self, n: usize) -> String {
        self.bodies.lock().unwrap()[n]["messages"][1]["content"].as_str().unwrap().to_string()
    }
    fn hold(&self) -> Arc<Notify> {
        let n = Arc::new(Notify::new());
        *self.hold.lock().unwrap() = Some(n.clone());
        n
    }
    fn release(&self, n: &Notify) {
        *self.hold.lock().unwrap() = None;
        n.notify_waiters();
    }
}

/// The short id the server gave a recipe in a request to the model (a candidate or a shelf recipe).
fn id_of(user: &Value, title: &str) -> String {
    for list in ["candidates", "on_shelf"] {
        if let Some(c) = user[list].as_array().and_then(|a| a.iter().find(|c| c["title"] == title)) {
            return c["id"].as_str().unwrap().to_string();
        }
    }
    format!("missing:{title}")
}

fn titles(user: &Value, list: &str) -> Vec<String> {
    let mut t: Vec<String> = user[list].as_array().unwrap().iter().map(|c| c["title"].as_str().unwrap().to_string()).collect();
    t.sort();
    t
}

// ----- the collection and the web ---------------------------------------------------------------

const SOUP: &str = "---\ntitle: Leek soup\nservings: 4\n---\n\nMelt @butter{30%g}. Add @leeks{3} and @salt{}.\n";
const PASTA: &str = "---\ntitle: Garlic pasta\nservings: 2\n---\n\nCook @pasta{200%g} with @garlic{4%cloves} and @olive oil{2%tbsp}.\n";
const BREAD: &str = "---\ntitle: Flat bread\n---\n\nMix @flour{500%g} and @water{300%ml}.\n";
const LENTILS: &str = "---\ntitle: Red lentil dahl\nservings: 4\ntags: [vegetarian]\n---\n\nFry @onion{1} and @garlic{2%cloves}. Add @red lentils{250%g}.\n";
const TACOS: &str = "---\ntitle: Chicken tacos\nservings: 4\n---\n\nFill @tortillas{8} with @chicken{500%g}, @onion{1} and @garlic{1%clove}.\n";
const CABBAGE: &str = "---\ntitle: Braised cabbage\nservings: 4\n---\n\nBraise @red cabbage{1/2} in @cream{100%ml}.\n";

const FILES: &[(&str, &str)] =
    &[("leek-soup.cook", SOUP), ("garlic-pasta.cook", PASTA), ("flat-bread.cook", BREAD), ("red-lentil-dahl.cook", LENTILS), ("chicken-tacos.cook", TACOS), ("braised-cabbage.cook", CABBAGE)];

fn t(pool: &Pool, name: &str) -> String {
    pool.pick(&format!("user_state.{name}"), &format!("user_state_{name}")).to_string()
}

async fn wipe(pool: &Pool) {
    let tables = [t(pool, "shopping_list_plan_declined"), t(pool, "meal_plan_entry"), t(pool, "shopping_list_write")];
    let refs: Vec<&str> = tables.iter().map(String::as_str).collect();
    testing::truncate(pool, &refs, "CASCADE").await;
}

fn with_model(c: &mut Config, m: &Model) {
    c.meal_plan.enabled = true;
    c.llm_base_url = m.url.clone();
    c.llm_base_url_fallback = String::new();
    c.llm_model = "plan-test".into();
}

macro_rules! fixture {
    ($files:expr) => {{
        let guard = DB_LOCK.lock().await;
        let model = Model::start().await;
        let m2 = model.clone();
        match Fx::with($files, move |c: &mut Config| with_model(c, &m2)).await {
            Some(f) => {
                wipe(&f.svc.pool).await;
                (f, model, guard)
            }
            None => {
                eprintln!("TEST_DATABASE_URL not set; skipping");
                return;
            }
        }
    }};
}

#[derive(Clone)]
struct Web {
    app: Router,
    login: Login,
}

/// The web of `uid` on `svc` (an offline session; `svc` is the service of [`session::offline`]).
fn web_of(svc: &AppService, uid: &str) -> Web {
    Web { app: simmer::routes::app(svc.clone()), login: session::offline_login(svc, uid) }
}

fn web(svc: &AppService) -> (AppService, Web) {
    let (svc, login) = session::offline(svc, session::USER, false);
    (svc.clone(), Web { app: simmer::routes::app(svc), login })
}

impl Web {
    async fn call(&self, method: &str, uri: &str, body: Value) -> (StatusCode, Value) {
        let mut b = Request::builder().method(method).uri(uri).header("content-type", "application/json");
        for (k, v) in self.login.headers() {
            b = b.header(k, v);
        }
        let body = if body.is_null() { Body::empty() } else { Body::from(body.to_string()) };
        let resp = self.app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    async fn ok(&self, method: &str, uri: &str, body: Value) -> Value {
        let (s, v) = self.call(method, uri, body).await;
        assert!(s.is_success(), "{method} {uri}: {s} {v}");
        v
    }

    async fn add(&self, body: Value) -> String {
        let (s, v) = self.call("POST", "/api/meal-plan/entries", body.clone()).await;
        assert_eq!(s, StatusCode::CREATED, "{body}: {v}");
        v["entry"]["id"].as_str().unwrap().to_string()
    }

    async fn recipe_id(&self, slug: &str) -> String {
        self.ok("GET", &format!("/api/recipes/{slug}"), Value::Null).await["id"].as_str().unwrap().to_string()
    }

    /// Start a job: its id.
    async fn start(&self, body: Value) -> String {
        let (s, v) = self.call("POST", "/api/meal-plan/suggest", body.clone()).await;
        assert_eq!(s, StatusCode::ACCEPTED, "{body}: {v}");
        assert_eq!((&v["state"], v["elapsed_secs"].is_u64()), (&json!("running"), true), "{v}");
        v["job"].as_str().unwrap().to_string()
    }

    /// Follow a job to its end.
    async fn follow(&self, job: &str) -> Value {
        let t0 = std::time::Instant::now();
        loop {
            let (s, v) = self.call("GET", &format!("/api/meal-plan/suggest/{job}?wait=5"), Value::Null).await;
            assert_eq!(s, StatusCode::OK, "{v}");
            if v["state"] != "running" {
                return v;
            }
            assert!(t0.elapsed() < Duration::from_secs(60), "job {job} still running");
        }
    }

    async fn suggest(&self, body: Value) -> Value {
        let job = self.start(body).await;
        let v = self.follow(&job).await;
        assert_eq!(v["state"], "done", "{v}");
        v
    }

    /// `(day, title)` of every entry from `from` to `to`, then the shelf's as "shelf".
    async fn plan(&self, from: &str, to: &str) -> Vec<(String, String)> {
        let v = self.ok("GET", &format!("/api/meal-plan?from={from}&to={to}"), Value::Null).await;
        v["entries"]
            .as_array()
            .unwrap()
            .iter()
            .chain(v["shelf"].as_array().unwrap())
            .map(|e| (e["day"].as_str().unwrap_or("shelf").to_string(), if e["kind"] == "note" { e["note"].as_str().unwrap().to_string() } else { e["title"].as_str().unwrap().to_string() }))
            .collect()
    }
}

/// The titles of a day's ideas in the answer.
fn ideas(v: &Value, day: &str) -> Vec<String> {
    let d = v["days"].as_array().unwrap().iter().find(|d| d["day"] == day).unwrap_or_else(|| panic!("no {day} in {v}"));
    d["ideas"].as_array().unwrap().iter().map(|i| i["title"].as_str().unwrap().to_string()).collect()
}

fn idea<'a>(v: &'a Value, day: &str, title: &str) -> &'a Value {
    let d = v["days"].as_array().unwrap().iter().find(|d| d["day"] == day).unwrap();
    d["ideas"].as_array().unwrap().iter().find(|i| i["title"] == title).unwrap_or_else(|| panic!("no {title} on {day}: {v}"))
}

fn shelf_titles(v: &Value) -> Vec<String> {
    v["shelf"].as_array().unwrap().iter().map(|i| i["title"].as_str().unwrap().to_string()).collect()
}

const PAST: &str = "2026-12-11";
const MON: &str = "2026-12-21";
const TUE: &str = "2026-12-22";
const FRI: &str = "2026-12-25";
const SAT: &str = "2026-12-26";
const SUN: &str = "2026-12-27";
const NEXT_MON: &str = "2026-12-28";

fn week(days: &[&str]) -> Value {
    json!({"from": MON, "to": SUN, "days": days})
}

// ----- the job ----------------------------------------------------------------------------------

/// A job followed to its end: the candidates and the shelf sent to the model, what the server
/// keeps of the answer (unknown ids, a day not asked for, servings outside the check, the same
/// recipe first on two days), the shared ingredients the server works out, a day that is not
/// free, and nothing written to the plan.
#[tokio::test]
async fn a_job_is_followed_to_done_and_only_valid_ideas_are_kept() {
    let (f, model, _g) = fixture!(FILES);
    let (_svc, w) = web(&f.svc);
    let pasta = w.add(json!({"day": MON, "recipe": "garlic-pasta"})).await;
    w.add(json!({"day": TUE, "note": "Dinner out"})).await;
    let bread = w.add(json!({"day": null, "recipe": "flat-bread"})).await;
    let before = w.plan(MON, SUN).await;

    model.answer(|_, u| {
        let (lentils, tacos, bread, cabbage) = (id_of(u, "Red lentil dahl"), id_of(u, "Chicken tacos"), id_of(u, "Flat bread"), id_of(u, "Braised cabbage"));
        json!({"days": [
            {"day": SAT, "ideas": [
                {"id": lentils, "reason": "Quick and vegetarian.", "servings": 8},
                {"id": "c99", "reason": "unknown"},
                {"id": tacos, "reason": "Uses the garlic.", "servings": 800},
                {"id": lentils, "reason": "twice"},
                {"id": bread},
            ]},
            {"day": SUN, "ideas": [{"id": lentils, "reason": "again"}, {"id": tacos, "reason": "For Sunday."}, {"id": cabbage}]},
            {"day": NEXT_MON, "ideas": [{"id": cabbage}]},
            {"day": TUE, "ideas": [{"id": cabbage}]},
        ], "shelf": []})
        .to_string()
    });
    let v = w.suggest(json!({"from": MON, "to": SUN, "days": [TUE, SAT, SUN], "note": "Eight people on Saturday."})).await;
    assert_eq!(model.asked(), 1, "no Use up, one request");

    // what the model was given: the candidates without the planned pasta and without the shelf's
    // bread, which is a list of its own; the free days only; the wishes
    let u = model.user(0);
    assert_eq!(titles(&u, "candidates"), ["Braised cabbage", "Chicken tacos", "Leek soup", "Red lentil dahl"]);
    assert_eq!(titles(&u, "on_shelf"), ["Flat bread"]);
    assert_eq!(u["free_days"], json!([{"day": SAT, "weekday": "Saturday"}, {"day": SUN, "weekday": "Sunday"}]));
    assert_eq!(u["wishes"], "Eight people on Saturday.");
    assert!(model.system(0).contains("You choose ONLY from the recipes you are given"));
    let dahl = u["candidates"].as_array().unwrap().iter().find(|c| c["title"] == "Red lentil dahl").unwrap();
    assert_eq!((&dahl["shares"], &dahl["tags"], &dahl["servings"]), (&json!(["garlic"]), &json!(["vegetarian"]), &json!(4.0)), "{dahl}");

    // what came back
    assert_eq!(v["not_free"], json!([TUE]), "{v}");
    assert_eq!(v["days"].as_array().unwrap().len(), 2, "{v}");
    assert_eq!(ideas(&v, SAT), ["Red lentil dahl", "Chicken tacos", "Flat bread"]);
    // the dahl is first on Saturday, so Sunday's next idea moves up
    assert_eq!(ideas(&v, SUN), ["Chicken tacos", "Red lentil dahl", "Braised cabbage"]);
    let d = idea(&v, SAT, "Red lentil dahl");
    assert_eq!((&d["servings"], &d["base_servings"], &d["reason"]), (&json!(8.0), &json!(4.0), &json!("Quick and vegetarian.")), "{d}");
    // the shared ingredient is the server's, with the planned entry it comes from
    assert_eq!(d["shares"], json!([{"ingredient": "garlic", "entry": pasta, "title": "Garlic pasta"}]), "{d}");
    assert!(d.get("shelf_entry").is_none() && d["recipe"].is_string(), "{d}");
    // servings outside 0.05 to 20 times the recipe's are dropped
    assert_eq!(idea(&v, SAT, "Chicken tacos")["servings"], Value::Null);
    // a shelf recipe is kept by moving its entry; its reason is the server's
    let b = idea(&v, SAT, "Flat bread");
    assert_eq!((&b["shelf_entry"], &b["reason"]), (&json!(bread), &json!("Is on your shelf")), "{b}");
    // a recipe that shares nothing says so: an empty list
    assert_eq!(idea(&v, SUN, "Braised cabbage")["shares"], json!([]));
    assert!(v.get("message").is_none(), "{v}");

    assert_eq!(w.plan(MON, SUN).await, before, "nothing is written to the plan");
}

/// "Use up": the model turns the words into food names first, the server matches them against
/// the recipes and says what each suggestion uses, whatever the model says.
#[tokio::test]
async fn use_up_is_turned_into_food_names_and_matched_by_the_server() {
    let (f, model, _g) = fixture!(FILES);
    let (_svc, w) = web(&f.svc);
    model.answer(|n, u| match n {
        0 => json!({"foods": ["red cabbage", "cream", "leeks"]}).to_string(),
        _ => json!({"days": [{"day": SUN, "ideas": [{"id": id_of(u, "Braised cabbage"), "reason": "Uses what you have."}, {"id": id_of(u, "Garlic pasta")}]}]}).to_string(),
    });
    let v = w.suggest(json!({"from": MON, "to": SUN, "days": [SUN], "use_up": "half a red cabbage, some cream and two leeks"})).await;
    assert_eq!(model.asked(), 2);
    assert!(model.system(0).contains("plain food names"), "{}", model.system(0));
    assert_eq!(model.user(0), json!({"note": "half a red cabbage, some cream and two leeks"}));
    let u = model.user(1);
    assert_eq!(u["use_up"], json!(["red cabbage", "cream", "leeks"]));
    let soup = u["candidates"].as_array().unwrap().iter().find(|c| c["title"] == "Leek soup").unwrap();
    assert_eq!(soup["uses_up"], json!(["leeks"]));
    assert_eq!(idea(&v, SUN, "Braised cabbage")["uses_up"], json!(["red cabbage", "cream"]));
    assert_eq!(idea(&v, SUN, "Garlic pasta")["uses_up"], json!([]));

    // a broken answer to the first question: the words split at commas and "and"
    model.bodies.lock().unwrap().clear();
    model.answer(|n, u| match n {
        0 => "no idea".to_string(),
        _ => json!({"days": [{"day": SUN, "ideas": [{"id": id_of(u, "Braised cabbage")}]}]}).to_string(),
    });
    let v = w.suggest(json!({"from": MON, "to": SUN, "days": [SUN], "use_up": "cream, red cabbage"})).await;
    assert_eq!(model.user(1)["use_up"], json!(["cream", "red cabbage"]));
    assert_eq!(idea(&v, SUN, "Braised cabbage")["uses_up"], json!(["cream", "red cabbage"]));
}

/// One job per person; another person's job is 404 to them; a cancelled job is gone and frees the
/// model; a job is lost in a restart and expires ten minutes after its end.
#[tokio::test]
async fn one_job_per_person_cancel_another_person_restart_and_expiry() {
    let (f, model, _g) = fixture!(FILES);
    let (svc, w) = web(&f.svc);
    let other = web_of(&svc, "someone-else");
    let hold = model.hold();
    let job = w.start(week(&[SUN])).await;
    // the job runs while the model holds its answer
    for _ in 0..100 {
        if model.asked() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(model.asked(), 1);
    let (s, v) = w.call("GET", &format!("/api/meal-plan/suggest/{job}"), Value::Null).await;
    assert_eq!((s, &v["state"]), (StatusCode::OK, &json!("running")), "{v}");
    // a second one of the same person
    let (s, v) = w.call("POST", "/api/meal-plan/suggest", week(&[SAT])).await;
    assert_eq!((s, v["error"]["code"].as_str()), (StatusCode::TOO_MANY_REQUESTS, Some("busy")), "{v}");
    // another person: the job does not exist for them, and the model is busy
    for (m, uri) in [("GET", format!("/api/meal-plan/suggest/{job}")), ("DELETE", format!("/api/meal-plan/suggest/{job}"))] {
        let (s, v) = other.call(m, &uri, Value::Null).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{m}: {v}");
    }
    let (s, _) = other.call("POST", "/api/meal-plan/suggest", week(&[SAT])).await;
    assert_eq!(s, StatusCode::TOO_MANY_REQUESTS);
    // cancelled: gone, and the model's slot is free again
    let (s, _) = w.call("DELETE", &format!("/api/meal-plan/suggest/{job}"), Value::Null).await;
    assert_eq!(s, StatusCode::NO_CONTENT);
    let (s, _) = w.call("GET", &format!("/api/meal-plan/suggest/{job}"), Value::Null).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    model.release(&hold);
    model.answer(|_, u| json!({"days": [{"day": SUN, "ideas": [{"id": id_of(u, "Leek soup")}]}]}).to_string());
    let job = w.start(week(&[SUN])).await;
    let v = w.follow(&job).await;
    assert_eq!(ideas(&v, SUN), ["Leek soup"]);
    // read again within ten minutes: the same answer (a reload of the page)
    let (s, again) = w.call("GET", &format!("/api/meal-plan/suggest/{job}"), Value::Null).await;
    assert_eq!((s, &again["days"]), (StatusCode::OK, &v["days"]));
    // a restarted server knows no job
    let (restarted, _) = session::offline(&f.service_with(f.cfg.clone()), session::USER, false);
    let (s, _) = web_of(&restarted, session::USER).call("GET", &format!("/api/meal-plan/suggest/{job}"), Value::Null).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // ten minutes after its end it is forgotten
    svc.plan_suggest_jobs.expire(tokio::time::Instant::now() + Duration::from_secs(601));
    let (s, _) = w.call("GET", &format!("/api/meal-plan/suggest/{job}"), Value::Null).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
}

/// A collection larger than the shortlist: at most MAX_SUGGEST_CANDIDATES go to the model, each
/// once, and the recipe that shares an ingredient with the planned meal is among them.
#[tokio::test]
async fn a_collection_larger_than_the_shortlist_sends_at_most_sixty() {
    let mut files: Vec<(String, String)> = (0..90).map(|i| (format!("dish-{i:02}.cook"), format!("---\ntitle: Dish {i:02}\nservings: 2\n---\n\nCook @food{i}{{1}}.\n"))).collect();
    files.push(("garlic-pasta.cook".into(), PASTA.into()));
    files.push(("red-lentil-dahl.cook".into(), LENTILS.into()));
    let refs: Vec<(&str, &str)> = files.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    let (f, model, _g) = fixture!(&refs);
    let (_svc, w) = web(&f.svc);
    w.add(json!({"day": MON, "recipe": "garlic-pasta"})).await;
    w.suggest(week(&[SUN])).await;
    let u = model.user(0);
    let sent = titles(&u, "candidates");
    assert_eq!(sent.len(), MAX_SUGGEST_CANDIDATES);
    let unique: std::collections::HashSet<&String> = sent.iter().collect();
    assert_eq!(unique.len(), sent.len());
    assert!(sent.contains(&"Red lentil dahl".to_string()), "it shares the garlic, so it is among the best: {sent:?}");
    assert!(!sent.contains(&"Garlic pasta".to_string()));
}

/// Three meals asked for with one free day: the rest go to the shelf (never a shelf recipe, never
/// an unknown one); a request for the shelf alone; `exclude`; the 28 days before.
#[tokio::test]
async fn more_meals_than_free_days_a_shelf_request_exclude_and_the_four_weeks() {
    let (f, model, _g) = fixture!(FILES);
    let (_svc, w) = web(&f.svc);
    w.add(json!({"day": null, "recipe": "flat-bread"})).await;
    w.add(json!({"day": PAST, "recipe": "chicken-tacos"})).await;
    model.answer(|_, u| {
        json!({"days": [{"day": SUN, "ideas": [{"id": id_of(u, "Leek soup")}]}],
            "shelf": [{"id": id_of(u, "Red lentil dahl"), "reason": "For later."}, {"id": id_of(u, "Flat bread")}, {"id": "c42"}, {"id": id_of(u, "Braised cabbage")}]})
        .to_string()
    });
    let v = w.suggest(json!({"from": MON, "to": SUN, "days": [SUN], "note": "Three dinners."})).await;
    assert_eq!(ideas(&v, SUN), ["Leek soup"]);
    assert_eq!(shelf_titles(&v), ["Red lentil dahl", "Braised cabbage"]);
    let u = model.user(0);
    assert_eq!(u["shelf_wanted"], false);
    // the tacos were planned ten days before: left out
    assert!(!titles(&u, "candidates").contains(&"Chicken tacos".to_string()));

    // the shelf alone, without the four weeks, and with what was offered left out
    let (soup, dahl, bread) = (w.recipe_id("leek-soup").await, w.recipe_id("red-lentil-dahl").await, w.recipe_id("flat-bread").await);
    model.answer(|_, u| json!({"days": [], "shelf": [{"id": id_of(u, "Chicken tacos"), "reason": "Again."}]}).to_string());
    let v = w.suggest(json!({"from": MON, "to": SUN, "days": [], "shelf": true, "skip_recent": false, "exclude": [soup, dahl, bread]})).await;
    let u = model.user(1);
    assert_eq!((&u["free_days"], &u["shelf_wanted"]), (&json!([]), &json!(true)));
    assert_eq!(titles(&u, "candidates"), ["Braised cabbage", "Chicken tacos", "Garlic pasta"]);
    assert_eq!(titles(&u, "on_shelf"), Vec::<String>::new());
    assert_eq!(shelf_titles(&v), ["Chicken tacos"]);
    assert_eq!(v["days"], json!([]));
}

/// A short or broken answer gives an answer without ideas and a message, never a failed job;
/// with nothing to choose from the model is not asked; with every day planned neither.
#[tokio::test]
async fn a_broken_answer_or_nothing_to_choose_gives_a_message() {
    let (f, model, _g) = fixture!(FILES);
    let (_svc, w) = web(&f.svc);
    model.answer(|_, _| "Sure! Here are some ideas: soup.".to_string());
    let v = w.suggest(week(&[SUN])).await;
    assert_eq!(model.asked(), 2, "one repair round");
    assert_eq!(ideas(&v, SUN), Vec::<String>::new());
    assert_eq!(v["message"], "Nothing could be suggested. Try other words, or fewer wishes.");

    let mut all = vec![];
    for slug in ["leek-soup", "garlic-pasta", "flat-bread", "red-lentil-dahl", "chicken-tacos", "braised-cabbage"] {
        all.push(w.recipe_id(slug).await);
    }
    let v = w.suggest(json!({"from": MON, "to": SUN, "days": [SUN], "exclude": all})).await;
    assert_eq!((model.asked(), v["message"].is_string()), (2, true), "{v}");
    w.add(json!({"day": SUN, "note": "Out"})).await;
    let v = w.suggest(week(&[SUN])).await;
    assert_eq!((model.asked(), &v["not_free"], &v["days"]), (2, &json!([SUN]), &json!([])), "{v}");
}

/// Every refusal of the four groups and of the switches starts no job and asks no model.
#[tokio::test]
async fn denied_combinations_start_no_job_and_call_nothing() {
    let (f, model, _g) = fixture!(FILES);
    let off = |c: &mut Config, g: Option<Group>| {
        if let Some(g) = g {
            c.access = AccessConfig::default().with(g, Level::Off);
        }
    };
    let mut cases: Vec<(String, Config, StatusCode)> = vec![];
    for g in [Group::MealPlanRead, Group::MealPlanWrite, Group::Read, Group::Ai] {
        let mut c = f.cfg.clone();
        off(&mut c, Some(g));
        cases.push((format!("{g:?} off"), c, StatusCode::FORBIDDEN));
        let mut c = f.cfg.clone();
        c.access = AccessConfig::default().with(g, Level::Admin);
        cases.push((format!("{g:?} for administrators"), c, StatusCode::FORBIDDEN));
    }
    let mut c = f.cfg.clone();
    c.ai.plan_suggest = false;
    cases.push(("the switch off".into(), c, StatusCode::FORBIDDEN));
    let mut c = f.cfg.clone();
    c.ai.enabled = false;
    cases.push(("AI off".into(), c, StatusCode::FORBIDDEN));
    let mut c = f.cfg.clone();
    c.meal_plan.enabled = false;
    cases.push(("the plan off".into(), c, StatusCode::FORBIDDEN));
    for (what, cfg, want) in cases {
        let (svc, w) = web(&f.service_with(cfg));
        let (s, v) = w.call("POST", "/api/meal-plan/suggest", week(&[SUN])).await;
        assert_eq!(s, want, "{what}: {v}");
        let (s, _) = w.call("GET", "/api/meal-plan/suggest/0123456789abcdef0123456789abcdef", Value::Null).await;
        assert!(s.is_client_error(), "{what}: {s}");
        assert!(svc.plan_suggest_jobs.is_empty(), "{what}: no job");
    }
    assert_eq!(model.asked(), 0, "no model was asked");
}

/// Keep all is one call of the batch route: when one part cannot be done (a recipe deleted in
/// between), nothing is written.
#[tokio::test]
async fn keep_all_with_a_recipe_deleted_in_between_writes_nothing() {
    let (f, _model, _g) = fixture!(FILES);
    let (_svc, w) = web(&f.svc);
    let bread = w.add(json!({"day": null, "recipe": "flat-bread"})).await;
    let (dahl, tacos) = (w.recipe_id("red-lentil-dahl").await, w.recipe_id("chicken-tacos").await);
    let before = w.plan(MON, SUN).await;
    let blob = f.remote_blob("chicken-tacos.cook");
    f.svc.delete_recipe_opts("chicken-tacos", common::rev(&blob)).await.unwrap();
    let keep_all = json!({"add": [{"day": SAT, "recipe": dahl, "servings": 8}, {"day": SUN, "recipe": tacos}], "update": [{"id": bread, "day": FRI}]});
    let (s, v) = w.call("POST", "/api/meal-plan/batch", keep_all).await;
    assert!(s.is_client_error(), "{s} {v}");
    assert_eq!(w.plan(MON, SUN).await, before, "nothing was written");
    // without the deleted one it goes through, in one call
    let v = w.ok("POST", "/api/meal-plan/batch", json!({"add": [{"day": SAT, "recipe": dahl, "servings": 8}], "update": [{"id": bread, "day": FRI}]})).await;
    assert!(v["change"].is_i64(), "{v}");
    assert_eq!(w.plan(MON, SUN).await, [(FRI.to_string(), "Flat bread".to_string()), (SAT.to_string(), "Red lentil dahl".to_string())]);
}

// ----- dishes that are not in the collection ----------------------------------------------------

/// `new_dishes`: the model may add dishes of its own. The server keeps them only for a free day
/// that was asked for and the shelf, drops one named like a recipe of the collection (loosely),
/// keeps the model's ranking within five a day, never claims shared ingredients or "Use up" for
/// them, and never makes a dish first on two days. Without `new_dishes` a dish is dropped.
#[tokio::test]
async fn new_dishes_are_kept_for_the_days_asked_and_never_named_like_a_recipe() {
    let (f, model, _g) = fixture!(FILES);
    let (_svc, w) = web(&f.svc);
    w.add(json!({"day": MON, "recipe": "garlic-pasta"})).await;
    let dish = |t: &str| json!({"dish": {"title": t, "description": format!("{t}, made at home.")}, "reason": "Something new.", "servings": 6});
    model.answer(move |n, u| match n {
        0 => json!({"foods": ["cream"]}).to_string(),
        _ => json!({"days": [
            {"day": SAT, "ideas": [
                dish("Mushroom risotto"),
                {"id": id_of(u, "Red lentil dahl"), "reason": "Vegetarian."},
                dish("LEEK SOUP!"),
                dish("Mushroom  risotto"),
                {"id": id_of(u, "Chicken tacos")},
                dish("Shakshuka"),
                {"id": id_of(u, "Leek soup")},
                dish("Pad thai"),
                {"id": id_of(u, "Braised cabbage")},
            ]},
            {"day": SUN, "ideas": [dish("Mushroom risotto"), {"dish": {"title": ""}}, {"dish": {"title": "x".repeat(121)}}, {"id": id_of(u, "Leek soup")}]},
            {"day": NEXT_MON, "ideas": [dish("Fish pie")]},
        ], "shelf": [dish("Fish pie"), {"id": id_of(u, "Braised cabbage")}]})
        .to_string(),
    });
    let v = w.suggest(json!({"from": MON, "to": SUN, "days": [SAT, SUN], "new_dishes": true, "use_up": "cream", "note": "Six of us on Saturday."})).await;
    let system = model.system(1);
    assert!(system.contains("You choose ONLY from the recipes you are given") && system.contains("a dish of your own"), "{system}");
    assert_eq!(model.user(1)["new_dishes"], true);

    // five a day in the model's order; the dish named like the soup and the second risotto are gone
    assert_eq!(ideas(&v, SAT), ["Mushroom risotto", "Red lentil dahl", "Chicken tacos", "Shakshuka", "Leek soup"]);
    let r = idea(&v, SAT, "Mushroom risotto");
    assert_eq!(r["dish"], json!({"title": "Mushroom risotto", "description": "Mushroom risotto, made at home."}), "{r}");
    assert_eq!((&r["image"], &r["servings"], &r["base_servings"], &r["reason"]), (&Value::Null, &json!(6), &Value::Null, &json!("Something new.")), "{r}");
    for k in ["recipe", "shelf_entry", "shares", "uses_up"] {
        assert!(r.get(k).is_none(), "a dish has no {k}: {r}");
    }
    // a collection recipe keeps what the server works out
    let dahl = idea(&v, SAT, "Red lentil dahl");
    assert_eq!((dahl["shares"].as_array().map(Vec::len), &dahl["uses_up"]), (Some(1), &json!([])), "{dahl}");
    // the risotto is first on Saturday, so Sunday's next idea moves up; broken dishes are dropped
    assert_eq!(ideas(&v, SUN), ["Leek soup", "Mushroom risotto"]);
    // a dish for a day not asked for is dropped; one for the shelf is kept
    assert!(v["days"].as_array().unwrap().iter().all(|d| d["day"] != NEXT_MON), "{v}");
    assert_eq!(shelf_titles(&v), ["Fish pie", "Braised cabbage"]);

    // without new_dishes the same answer keeps no dish
    model.bodies.lock().unwrap().clear();
    let v = w.suggest(json!({"from": MON, "to": SUN, "days": [SAT, SUN], "use_up": "cream"})).await;
    assert!(!model.system(1).contains("a dish of your own"));
    assert_eq!(model.user(1)["new_dishes"], false);
    assert_eq!(ideas(&v, SAT), ["Red lentil dahl", "Chicken tacos", "Leek soup", "Braised cabbage"]);
    assert_eq!(shelf_titles(&v), ["Braised cabbage"]);
}

/// `only_new_dishes`: no recipe of the collection is offered, for a day or from the shelf. The
/// model gets a prompt of its own with the collection's titles (`known`) and the dishes offered
/// before (`offered`), and no candidates; "Use up" is not turned into food names first. An id, a
/// dish named like a recipe and a dish of `exclude_dishes` are dropped. It is refused as
/// `new_dishes` is.
#[tokio::test]
async fn only_new_dishes_offers_no_recipe_of_the_collection() {
    let (f, model, _g) = fixture!(FILES);
    let (_svc, w) = web(&f.svc);
    w.add(json!({"day": MON, "recipe": "garlic-pasta"})).await;
    let dish = |t: &str| json!({"dish": {"title": t, "description": format!("{t}, made at home.")}, "reason": "Something new."});
    model.answer(move |_, _| json!({"days": [
            {"day": SAT, "ideas": [dish("Leek soup"), {"id": "c1"}, dish("Pad thai"), dish("Mushroom risotto"), dish("Fish pie")]},
            {"day": SUN, "ideas": [dish("Mushroom risotto"), dish("Okonomiyaki")]},
        ], "shelf": [{"id": "s1"}, dish("Bibimbap")]}).to_string());
    let v = w.suggest(json!({"from": MON, "to": SUN, "days": [SAT, SUN], "shelf": true, "only_new_dishes": true, "use_up": "cream and leeks", "exclude_dishes": ["pad THAI"]})).await;
    assert_eq!(model.asked(), 1, "one request: Use up is not turned into food names");
    let system = model.system(0);
    assert!(system.contains("ONLY for dishes it has no recipe for yet") && !system.contains("candidates"), "{system}");
    let user = model.user(0);
    for k in ["candidates", "on_shelf", "prefer_shared"] {
        assert!(user.get(k).is_none(), "no {k}: {user}");
    }
    let known: Vec<&str> = user["known"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert!(known.contains(&"Leek soup") && known.contains(&"Red lentil dahl"), "{known:?}");
    assert_eq!(user["offered"], json!(["pad THAI"]));
    assert_eq!(user["use_up"], json!(["cream", "leeks"]));
    assert_eq!(user["planned"][0]["title"], "Garlic pasta");

    assert_eq!(ideas(&v, SAT), ["Mushroom risotto", "Fish pie"]);
    assert_eq!(ideas(&v, SUN), ["Okonomiyaki", "Mushroom risotto"]);
    assert_eq!(shelf_titles(&v), ["Bibimbap"]);
    for d in v["days"].as_array().unwrap() {
        for i in d["ideas"].as_array().unwrap() {
            assert!(i.get("recipe").is_none() && i["dish"]["title"].is_string(), "{i}");
        }
    }

    // refused without what a draft needs
    let mut c = f.cfg.clone();
    c.access = AccessConfig::default().with(Group::Add, Level::Off);
    let (svc, w) = web(&f.service_with(c));
    let (s, v) = w.call("POST", "/api/meal-plan/suggest", json!({"from": MON, "to": SUN, "days": [SUN], "only_new_dishes": true})).await;
    assert_eq!(s, StatusCode::FORBIDDEN, "{v}");
    assert!(svc.plan_suggest_jobs.is_empty());
}

/// `new_dishes` needs what a draft needs: the groups `add` and `modify`, and the drafts switch.
/// A refusal starts no job and asks no model; the same request without `new_dishes` goes through.
#[tokio::test]
async fn new_dishes_are_refused_without_modify_add_or_the_drafts_switch() {
    let (f, model, _g) = fixture!(FILES);
    let mut cases: Vec<(&str, Config, &str)> = vec![];
    for (what, g) in [("modify off", Group::Modify), ("add off", Group::Add)] {
        let mut c = f.cfg.clone();
        c.access = AccessConfig::default().with(g, Level::Off);
        cases.push((what, c, ""));
    }
    let mut c = f.cfg.clone();
    c.access = AccessConfig::default().with(Group::Modify, Level::Admin);
    cases.push(("modify for administrators", c, ""));
    let mut c = f.cfg.clone();
    c.ai.drafts = false;
    cases.push(("the drafts switch off", c, "feature_off"));
    for (what, cfg, code) in cases {
        let (svc, w) = web(&f.service_with(cfg));
        let (s, v) = w.call("POST", "/api/meal-plan/suggest", json!({"from": MON, "to": SUN, "days": [SUN], "new_dishes": true})).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{what}: {v}");
        if !code.is_empty() {
            assert_eq!(v["error"]["code"], code, "{what}: {v}");
        }
        assert!(svc.plan_suggest_jobs.is_empty(), "{what}: no job");
        assert_eq!(model.asked(), 0, "{what}: no model was asked");
        // without the option it is allowed
        model.answer(|_, _| json!({"days": []}).to_string());
        w.suggest(week(&[SUN])).await;
        model.bodies.lock().unwrap().clear();
    }
}

/// The draft of a dish (`source: "dish"`): the name, the description, the servings and the
/// wishes go to the model as data with their own prompt; the draft keeps the dish's name and the
/// servings, and has no source, author, picture or labels of the model's. Wrong requests are
/// refused before the model is asked.
#[tokio::test]
async fn a_dish_is_drafted_from_its_name_with_its_own_prompt() {
    let (f, model, _g) = fixture!(FILES);
    let (_svc, w) = web(&f.svc);
    for (body, want) in [
        (json!({"source": "dish"}), "needs `dish`"),
        (json!({"source": "dish", "dish": {"title": "  "}}), "dish.title"),
        (json!({"source": "dish", "dish": {"title": "x".repeat(121)}}), "too long"),
        (json!({"source": "dish", "dish": {"title": "Risotto", "servings": 0}}), "dish.servings"),
        (json!({"source": "dish", "dish": {"title": "Risotto"}, "url": "https://example.org/"}), "`url` cannot be used with source=dish"),
        (json!({"source": "text", "text": "Mix.", "dish": {"title": "Risotto"}}), "only for source=dish"),
        (json!({"source": "dish", "dish": {"title": "Risotto", "colour": "red"}}), ""),
    ] {
        let (s, v) = w.call("POST", "/api/recipes/draft", body.clone()).await;
        assert!(s.is_client_error(), "{body}: {s} {v}");
        assert!(v.to_string().contains(want), "{body}: {v}");
    }
    assert_eq!(model.asked(), 0);

    model.answer(|_, _| {
        json!({"recipe": {"title": "Risotto with mushrooms", "description": "A creamy rice dish.", "author": "Someone", "source": "https://example.org/r",
            "servings": 2, "prep_minutes": 10, "cook_minutes": 30, "tags": ["invented"], "categories": [], "suggested_tags": ["vegetarian", "made-up"], "suggested_categories": [],
            "body": "Fry @mushrooms{300%g} in @butter{30%g}.\n\nAdd @arborio rice{300%g} and @stock{1%l}; stir for ~{20%minutes}."}, "warnings": ["The stock amount varies."]})
        .to_string()
    });
    let v = w.ok("POST", "/api/recipes/draft", json!({"source": "dish", "dish": {"title": "Mushroom risotto", "description": "Rice cooked slowly with mushrooms and stock.", "servings": 6, "wishes": "Six of us on Saturday."}})).await;
    assert_eq!(model.asked(), 1);
    assert!(model.system(0).contains("You write a new recipe for a dish"), "{}", model.system(0));
    let u = model.user_text(0);
    for part in ["\"Mushroom risotto\"", "Rice cooked slowly with mushrooms and stock.", "Servings: 6", "Six of us on Saturday.", "Reply with the complete recipe for this dish."] {
        assert!(u.contains(part), "{part} in {u}");
    }
    assert_eq!(v["kind"], "draft", "{v}");
    let d = &v["draft"];
    assert_eq!((&d["title"], &d["servings"], &d["description"]), (&json!("Mushroom risotto"), &json!(6), &json!("A creamy rice dish.")), "{d}");
    for k in ["source", "author", "image", "adapted_from"] {
        assert!(d[k].is_null(), "no {k}: {d}");
    }
    assert_eq!(d["tags"], json!([]), "{d}");
    assert!(d["body"].as_str().unwrap().contains("@arborio rice{300%g}"), "{d}");
    let warnings = v["warnings"].as_array().unwrap();
    assert!(warnings[0].as_str().unwrap().starts_with("Written by AI from the name of a dish"), "{v}");
    assert!(warnings.iter().any(|x| x == "The stock amount varies."), "{v}");
}
