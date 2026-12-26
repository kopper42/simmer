//! The meal plan's calendar feed (docs/MEAL_PLAN.md 14.7, the tests of 14.13 "The feed"): the
//! token (made on the first read of the address, kept when the feed is switched off and on,
//! replaced by an administrator), the refusals (a wrong token, the feed off, the plan off: 404),
//! the file read back with an iCalendar reader Simmer did not write (`ical`), the window of past
//! days with its day of slack, the `ETag` (304 for an unchanged plan on the same day, a new tag
//! on the next day or with another `feed_past_days`, 404 and never 304 for a replaced address),
//! the token absent from a backup and from the server's own log lines. Through the HTTP router
//! with its gate, on both backends.
//!
//! Who may call the routes is tests/access_rules.rs; the switch of the plan
//! tests/feature_switches.rs. Needs TEST_DATABASE_URL (skips without it). The tests share the
//! database, so each holds `DB_LOCK` and starts by emptying the plan's tables.

mod common;

use std::io::{BufReader, Read};
use std::sync::{Arc, Mutex, OnceLock};

use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::Router;
use chrono::NaiveDate;
use common::session::{self, Login};
use common::{Fx, DB_LOCK};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use simmer::config::Config;
use simmer::db::testing;
use simmer::db::Pool;
use simmer::service::AppService;
use tower::ServiceExt;

const SOUP: &str = "---\ntitle: Leek soup\nservings: 4\n---\n\nMelt @butter{30%g}. Add @leeks{3}.\n";
const BREAD: &str = "---\ntitle: Flat bread\n---\n\nMix @flour{500%g} and @water{300%ml}.\n";

const ORIGIN: &str = "https://recipes.example.org";

macro_rules! fixture {
    ($tweak:expr) => {{
        let guard = DB_LOCK.lock().await;
        match Fx::with(&[("leek-soup.cook", SOUP), ("flat-bread.cook", BREAD)], |c: &mut Config| {
            c.meal_plan.enabled = true;
            c.meal_plan.feed_enabled = true;
            #[allow(clippy::redundant_closure_call)]
            ($tweak)(c);
        })
        .await
        {
            Some(f) => {
                wipe(&f.svc.pool).await;
                (f, guard)
            }
            None => {
                eprintln!("TEST_DATABASE_URL not set; skipping");
                return;
            }
        }
    }};
    () => {
        fixture!(|_c: &mut Config| {})
    };
}

fn t(pool: &Pool, name: &str) -> String {
    pool.pick(&format!("user_state.{name}"), &format!("user_state_{name}")).to_string()
}

async fn wipe(pool: &Pool) {
    let tables = [t(pool, "shopping_list_plan_declined"), t(pool, "meal_plan_entry"), t(pool, "shopping_list_write"), t(pool, "meal_plan_feed")];
    let refs: Vec<&str> = tables.iter().map(String::as_str).collect();
    testing::truncate(pool, &refs, "CASCADE").await;
}

/// The server's today, as the service counts it.
fn today() -> NaiveDate {
    chrono::Local::now().date_naive()
}

fn day(d: NaiveDate, n: i64) -> String {
    (d + chrono::Duration::days(n)).format("%Y-%m-%d").to_string()
}

struct Answer {
    status: StatusCode,
    headers: HeaderMap,
    text: String,
}

impl Answer {
    fn json(&self) -> Value {
        serde_json::from_str(&self.text).unwrap_or(Value::Null)
    }
    fn header(&self, name: &str) -> &str {
        self.headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or("")
    }
}

#[derive(Clone)]
struct Web {
    app: Router,
    login: Option<Login>,
}

/// The app with an administrator logged in (`admin`), an ordinary user, or nobody.
fn web(svc: &AppService, who: Option<bool>) -> Web {
    match who {
        Some(admin) => {
            let (svc, login) = session::offline(svc, session::USER, admin);
            Web { app: simmer::routes::app(svc), login: Some(login) }
        }
        None => Web { app: simmer::routes::app(session::offline_service(svc, &[])), login: None },
    }
}

impl Web {
    async fn send(&self, method: &str, uri: &str, headers: &[(&str, &str)], body: Value) -> Answer {
        let mut b = Request::builder().method(method).uri(uri).header("content-type", "application/json");
        if method != "GET" {
            // a change must come from the server's own origin when server.public_origin is set
            b = b.header("origin", ORIGIN);
        }
        if let Some(l) = &self.login {
            for (k, v) in l.headers() {
                b = b.header(k, v);
            }
        }
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        let body = if body.is_null() { Body::empty() } else { Body::from(body.to_string()) };
        let resp = self.app.clone().oneshot(b.body(body).unwrap()).await.unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        Answer { status, headers, text: String::from_utf8_lossy(&bytes).into_owned() }
    }

    async fn add(&self, body: Value) -> String {
        let a = self.send("POST", "/api/meal-plan/entries", &[], body.clone()).await;
        assert_eq!(a.status, StatusCode::CREATED, "{body}: {}", a.text);
        a.json()["entry"]["id"].as_str().unwrap().to_string()
    }

    /// `GET /api/meal-plan/feed`.
    async fn info(&self) -> Answer {
        self.send("GET", "/api/meal-plan/feed", &[], Value::Null).await
    }

    async fn token(&self) -> String {
        let a = self.info().await;
        assert_eq!(a.status, StatusCode::OK, "{}", a.text);
        a.json()["token"].as_str().unwrap().to_string()
    }

    async fn file(&self, token: &str, headers: &[(&str, &str)]) -> Answer {
        self.send("GET", &format!("/api/meal-plan/feed/{token}.ics"), headers, Value::Null).await
    }
}

// ----- reading the file back --------------------------------------------------------------------

/// One event as an iCalendar reader gives it: property name to (parameters, value), the text
/// values unescaped here (the reader unfolds but leaves escapes).
type Event = std::collections::BTreeMap<String, (String, String)>;

/// A text value unescaped (RFC 5545 section 3.3.11), written for this test.
fn unescape(s: &str) -> String {
    let mut o = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('n' | 'N') => o.push('\n'),
                Some(x) => o.push(x),
                None => {}
            }
        } else {
            o.push(c);
        }
    }
    o
}

/// The calendar's own properties and its events, by the `ical` crate.
fn read(text: &str) -> (Event, Vec<Event>) {
    let mut cals = ical::IcalParser::new(BufReader::new(text.as_bytes()));
    let cal = cals.next().expect("one calendar").expect("the file parses");
    assert!(cals.next().is_none(), "one calendar only");
    let props = |ps: &[ical::property::Property]| -> Event {
        ps.iter()
            .map(|p| {
                let params = p.params.as_ref().map(|v| v.iter().map(|(k, vs)| format!("{k}={}", vs.join(","))).collect::<Vec<_>>().join(";")).unwrap_or_default();
                (p.name.clone(), (params, p.value.clone().unwrap_or_default()))
            })
            .collect()
    };
    assert!(cal.todos.is_empty() && cal.journals.is_empty() && cal.timezones.is_empty());
    (props(&cal.properties), cal.events.iter().map(|e| props(&e.properties)).collect())
}

fn val<'a>(e: &'a Event, k: &str) -> &'a str {
    e.get(k).map(|(_, v)| v.as_str()).unwrap_or("")
}

fn summaries(events: &[Event]) -> Vec<String> {
    events.iter().map(|e| unescape(val(e, "SUMMARY"))).collect()
}

// ----- the token and the refusals ----------------------------------------------------------------

#[tokio::test]
async fn the_token_is_made_on_the_first_read_kept_off_and_on_and_replaced_by_an_administrator() {
    let (f, _g) = fixture!();
    let user = web(&f.svc, Some(false));
    let anon = web(&f.svc, None);
    // /api/me says the feed is on
    let me = user.send("GET", "/api/me", &[], Value::Null).await.json();
    assert_eq!(me["meal_plan"]["feed_enabled"], true, "{me}");
    // nothing is stored before the first read of the address
    let rows = format!("SELECT count(*) FROM {}", t(&f.svc.pool, "meal_plan_feed"));
    assert_eq!(testing::int(&f.svc.pool, &rows, &[]).await, 0);
    let a = user.info().await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.text);
    let v = a.json();
    assert_eq!(v["enabled"], true);
    let token = v["token"].as_str().unwrap().to_string();
    assert_eq!(token.len(), 43, "{token}");
    assert!(token.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'), "{token}");
    assert_eq!(user.token().await, token, "a second read gives the same token");
    assert_eq!(testing::int(&f.svc.pool, &rows, &[]).await, 1);
    assert_eq!(anon.file(&token, &[]).await.status, StatusCode::OK);

    // a wrong token, one character off, and nothing at all: 404
    let mut wrong = token.clone().into_bytes();
    wrong[42] = if wrong[42] == b'A' { b'B' } else { b'A' };
    let wrong = String::from_utf8(wrong).unwrap();
    for t in [wrong.as_str(), "", "x", &token[..42]] {
        let a = anon.file(t, &[]).await;
        assert_eq!((a.status, a.json()["error"]["code"].as_str()), (StatusCode::NOT_FOUND, Some("not_found")), "{t:?}: {}", a.text);
    }
    let a = anon.send("GET", &format!("/api/meal-plan/feed/{token}"), &[], Value::Null).await;
    assert_eq!(a.status, StatusCode::NOT_FOUND, "the file ends in .ics");

    // the feed off: 404 for the file, and the dialog's read says so without a token
    let mut cfg = f.cfg.clone();
    cfg.meal_plan.feed_enabled = false;
    let off = f.service_with(cfg.clone());
    let a = web(&off, None).file(&token, &[]).await;
    assert_eq!(a.status, StatusCode::NOT_FOUND, "{}", a.text);
    assert_eq!(web(&off, Some(false)).info().await.json(), json!({"enabled": false, "token": null}));
    assert_eq!(web(&off, Some(false)).send("GET", "/api/me", &[], Value::Null).await.json()["meal_plan"]["feed_enabled"], false);
    // the plan off (the feed still on): 404 for the file, never feature_off
    let mut cfg = f.cfg.clone();
    cfg.meal_plan.enabled = false;
    let a = web(&f.service_with(cfg), None).file(&token, &[]).await;
    assert_eq!((a.status, a.json()["error"]["code"].as_str()), (StatusCode::NOT_FOUND, Some("not_found")), "{}", a.text);
    // on again: the same address
    assert_eq!(user.token().await, token);
    assert_eq!(anon.file(&token, &[]).await.status, StatusCode::OK);

    // an administrator replaces it: the old one stops at once, the new one works
    let admin = web(&f.svc, Some(true));
    let a = admin.send("POST", "/api/meal-plan/feed/replace", &[], Value::Null).await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.text);
    let new = a.json()["token"].as_str().unwrap().to_string();
    assert_ne!(new, token);
    assert_eq!(new.len(), 43);
    assert_eq!(anon.file(&token, &[]).await.status, StatusCode::NOT_FOUND);
    assert_eq!(anon.file(&new, &[]).await.status, StatusCode::OK);
    assert_eq!(user.token().await, new);
    // an ordinary user may not replace it
    let a = user.send("POST", "/api/meal-plan/feed/replace", &[], Value::Null).await;
    assert_eq!(a.status, StatusCode::FORBIDDEN, "{}", a.text);
    assert_eq!(user.token().await, new);
}

// ----- the file -----------------------------------------------------------------------------------

#[tokio::test]
async fn the_file_reads_back_with_an_icalendar_reader() {
    let (f, _g) = fixture!(|c: &mut Config| c.security.public_origin = Some(ORIGIN.into()));
    let w = web(&f.svc, Some(false));
    let d = today();
    let soup = w.add(json!({"day": day(d, 0), "recipe": "leek-soup", "servings": 6})).await;
    let bread = w.add(json!({"day": day(d, 1), "recipe": "flat-bread", "factor": 1.5})).await;
    let left = w.add(json!({"day": day(d, 1), "leftover_of": soup})).await;
    // a note is one line (the plan keeps no line ends in it); a line end is tested on the file alone
    let note_text = "Out for dinner, then; cinema, back late \\ tired";
    let note = w.add(json!({"day": day(d, 2), "note": note_text})).await;
    let long = "A long note that runs on and on: ".repeat(4) + "ünïcödé at the end so a fold falls among them";
    let long_id = w.add(json!({"day": day(d, 3), "note": long})).await;
    w.add(json!({"day": null, "recipe": "flat-bread"})).await;
    let gone = w.add(json!({"day": day(d, 2), "note": "Removed"})).await;
    let a = w.send("DELETE", &format!("/api/meal-plan/entries/{gone}"), &[], Value::Null).await;
    assert_eq!(a.status, StatusCode::OK);
    // the soup is cooked
    let a = w.send("PATCH", &format!("/api/meal-plan/entries/{soup}"), &[], json!({"done": true})).await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.text);
    let soup_rev = a.json()["entry"]["revision"].as_i64().unwrap();

    let token = w.token().await;
    let a = web(&f.svc, None).file(&token, &[]).await;
    assert_eq!(a.status, StatusCode::OK, "{}", a.text);
    assert_eq!(a.header("content-type"), "text/calendar; charset=utf-8");
    assert_eq!(a.header("cache-control"), "private, no-cache");
    assert!(a.header("etag").starts_with("W/\""), "{:?}", a.headers);
    // lines end with CRLF and are folded at 75 octets
    assert!(a.text.ends_with("END:VCALENDAR\r\n"));
    for line in a.text.split("\r\n") {
        assert!(line.len() <= 75, "{} octets: {line:?}", line.len());
    }
    assert!(!a.text.replace("\r\n", "").contains('\n'), "a line end in a value is escaped");

    let (cal, events) = read(&a.text);
    assert_eq!(val(&cal, "VERSION"), "2.0");
    assert_eq!(val(&cal, "PRODID"), "-//Simmer//Meal plan//EN");
    assert_eq!(val(&cal, "X-WR-CALNAME"), "Meal plan");
    // the shelf and the removed note are not in it; several meals of a day are several events
    assert_eq!(summaries(&events), ["✓ Leek soup", "Flat bread", "Leftovers: Leek soup", note_text, long.as_str()]);
    let by_uid = |id: &str| events.iter().find(|e| val(e, "UID") == id).unwrap_or_else(|| panic!("no event {id}"));
    let e = by_uid(&soup);
    assert_eq!(e.get("DTSTART").unwrap(), &("VALUE=DATE".to_string(), day(d, 0).replace('-', "")));
    assert_eq!(e.get("DTEND").unwrap(), &("VALUE=DATE".to_string(), day(d, 1).replace('-', "")));
    assert_eq!(val(e, "SEQUENCE"), soup_rev.to_string());
    assert_eq!(val(e, "TRANSP"), "TRANSPARENT");
    assert!(val(e, "DTSTAMP").ends_with('Z') && val(e, "LAST-MODIFIED") == val(e, "DTSTAMP"), "{e:?}");
    let link = format!("{ORIGIN}/#/r/");
    assert_eq!(unescape(val(e, "DESCRIPTION")), format!("6 servings\n{}", val(e, "URL")));
    assert!(val(e, "URL").starts_with(&link), "{e:?}");
    let e = by_uid(&bread);
    assert_eq!(unescape(val(e, "DESCRIPTION")).lines().next(), Some("×1.5"));
    assert!(val(e, "URL").starts_with(&link));
    let e = by_uid(&left);
    assert!(val(e, "URL").starts_with(&link), "leftovers link to their meal's recipe");
    for id in [&note, &long_id] {
        let e = by_uid(id);
        assert!(!e.contains_key("URL") && !e.contains_key("DESCRIPTION"), "a note has no link: {e:?}");
    }
    // the raw note as written: comma, semicolon and backslash escaped
    assert!(a.text.contains("SUMMARY:Out for dinner\\, then\\; cinema\\, back late \\\\ tired"), "{}", a.text);

    // a moved meal is the same event, with a higher SEQUENCE
    let a2 = w.send("PATCH", &format!("/api/meal-plan/entries/{bread}"), &[], json!({"day": day(d, 4)})).await;
    assert_eq!(a2.status, StatusCode::OK, "{}", a2.text);
    let (_, events) = read(&web(&f.svc, None).file(&token, &[]).await.text);
    let e = events.iter().find(|e| val(e, "UID") == bread).unwrap();
    assert_eq!(val(e, "DTSTART"), day(d, 4).replace('-', ""));
    assert!(val(e, "SEQUENCE").parse::<i64>().unwrap() > 1);

    // without server.public_origin there is no link at all
    let mut cfg = f.cfg.clone();
    cfg.security.public_origin = None;
    let a = web(&f.service_with(cfg), None).file(&token, &[]).await;
    assert_eq!(a.status, StatusCode::OK);
    let (_, events) = read(&a.text);
    assert!(events.iter().all(|e| !e.contains_key("URL")), "{}", a.text);
    assert!(!a.text.contains("#/r/"));
    assert_eq!(unescape(val(events.iter().find(|e| val(e, "UID") == soup).unwrap(), "DESCRIPTION")), "6 servings");
}

#[tokio::test]
async fn past_days_stay_for_feed_past_days_and_one_day_more() {
    let (f, _g) = fixture!(|c: &mut Config| c.meal_plan.feed_past_days = 3);
    let w = web(&f.svc, Some(false));
    let d = today();
    for n in [-5, -4, -3, -1, 0, 400] {
        w.add(json!({"day": day(d, n), "note": format!("day {n}")})).await;
    }
    let token = w.token().await;
    let notes = |svc: AppService| {
        let token = token.clone();
        async move {
            let a = web(&svc, None).file(&token, &[]).await;
            assert_eq!(a.status, StatusCode::OK, "{}", a.text);
            (summaries(&read(&a.text).1), a.header("etag").to_string())
        }
    };
    // 3 days and the day of slack: -4 is the first day
    let (three, tag3) = notes(f.svc.clone()).await;
    assert_eq!(three, ["day -4", "day -3", "day -1", "day 0", "day 400"]);
    // 0: today and later, and yesterday by the slack
    let mut cfg = f.cfg.clone();
    cfg.meal_plan.feed_past_days = 0;
    let (zero, tag0) = notes(f.service_with(cfg.clone())).await;
    assert_eq!(zero, ["day -1", "day 0", "day 400"]);
    assert_ne!(tag0, tag3, "another feed_past_days is another tag");
    // and the tag of the other setting does not answer 304
    let a = web(&f.service_with(cfg), None).file(&token, &[("if-none-match", &tag3)]).await;
    assert_eq!(a.status, StatusCode::OK);
}

#[tokio::test]
async fn an_unchanged_plan_answers_304_on_the_same_day_and_anew_on_the_next() {
    let (f, _g) = fixture!();
    let w = web(&f.svc, Some(false));
    let anon = web(&f.svc, None);
    let d = today();
    w.add(json!({"day": day(d, 1), "recipe": "leek-soup"})).await;
    let token = w.token().await;
    let a = anon.file(&token, &[]).await;
    let tag = a.header("etag").to_string();
    assert!(!tag.is_empty());
    let b = anon.file(&token, &[("if-none-match", &tag)]).await;
    assert_eq!(b.status, StatusCode::NOT_MODIFIED);
    assert_eq!((b.header("etag"), b.header("cache-control")), (tag.as_str(), "private, no-cache"));
    assert!(b.text.is_empty());
    // a change of the plan is a new tag
    w.add(json!({"day": day(d, 2), "note": "Pizza"})).await;
    let c = anon.file(&token, &[("if-none-match", &tag)]).await;
    assert_eq!(c.status, StatusCode::OK);
    let tag2 = c.header("etag").to_string();
    assert_ne!(tag2, tag);

    // the same plan on the next day: another window, another tag, so not 304
    let first = f.svc.meal_plan_feed_tag_on(&token, d).await.unwrap().unwrap();
    assert_eq!(first.etag, tag2, "the route counts from the same day");
    let next = f.svc.meal_plan_feed_tag_on(&token, d.succ_opt().unwrap()).await.unwrap().unwrap();
    assert_ne!(next.etag, first.etag);
    // the body of each tag is made from its own window
    assert_eq!(f.svc.meal_plan_feed_body(&first).await.unwrap(), c.text);

    // a replaced address with a tag that was valid: 404, never 304
    let admin = web(&f.svc, Some(true));
    assert_eq!(admin.send("POST", "/api/meal-plan/feed/replace", &[], Value::Null).await.status, StatusCode::OK);
    let a = anon.file(&token, &[("if-none-match", &tag2)]).await;
    assert_eq!(a.status, StatusCode::NOT_FOUND, "{}", a.text);
    assert!(f.svc.meal_plan_feed_tag_on(&token, d).await.unwrap().is_none());
    // the feed off with a valid tag: 404 too
    let new = w.token().await;
    let tag3 = anon.file(&new, &[]).await.header("etag").to_string();
    let mut cfg = f.cfg.clone();
    cfg.meal_plan.feed_enabled = false;
    assert_eq!(web(&f.service_with(cfg), None).file(&new, &[("if-none-match", &tag3)]).await.status, StatusCode::NOT_FOUND);
}

// ----- where the token is not ---------------------------------------------------------------------

#[tokio::test]
async fn the_token_is_not_in_a_backup() {
    let (f, _g) = fixture!();
    let w = web(&f.svc, Some(false));
    w.add(json!({"day": day(today(), 1), "recipe": "leek-soup"})).await;
    let token = w.token().await;
    let doc = simmer::user_state::export(&f.svc.pool).await.unwrap().to_string();
    assert!(doc.contains("Leek soup") && !doc.contains(&token), "{doc}");
    let bytes = f.svc.export_backup_with(std::io::Cursor::new(Vec::new()), false, true, true).await.unwrap().1.into_inner();
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).unwrap();
    let mut seen_plan = false;
    for i in 0..zip.len() {
        let mut file = zip.by_index(i).unwrap();
        let mut b = vec![];
        file.read_to_end(&mut b).unwrap();
        let text = String::from_utf8_lossy(&b);
        let name = file.name().map(|n| n.to_string()).unwrap_or_default();
        seen_plan |= name == "meal-plan/user-state.json";
        assert!(!text.contains(&token), "{name}: {text}");
    }
    assert!(seen_plan, "the archive has a plan part");
}

/// Everything the server logs in this test binary, as text, at every level.
fn log() -> &'static Arc<Mutex<Vec<u8>>> {
    static BUF: OnceLock<Arc<Mutex<Vec<u8>>>> = OnceLock::new();
    BUF.get_or_init(|| {
        let buf: Arc<Mutex<Vec<u8>>> = Arc::default();
        struct W(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for W {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let b = buf.clone();
        let subscriber = tracing_subscriber::fmt().with_max_level(tracing::Level::TRACE).with_ansi(false).with_writer(move || W(b.clone())).finish();
        tracing::subscriber::set_global_default(subscriber).expect("no other subscriber in this test binary");
        tracing::callsite::rebuild_interest_cache();
        buf
    })
}

#[tokio::test]
async fn the_token_is_not_in_the_servers_own_log_lines() {
    let buf = log().clone();
    let (f, _g) = fixture!(|c: &mut Config| c.security.public_origin = Some(ORIGIN.into()));
    let token = web(&f.svc, Some(false)).token().await;
    let anon = web(&f.svc, None);
    // a request with a Host the server does not answer to is refused and logged
    let a = anon.file(&token, &[("host", "elsewhere.example.org")]).await;
    assert_eq!(a.status, StatusCode::FORBIDDEN, "{}", a.text);
    // and an ordinary fetch, logged by the request span
    assert_eq!(anon.file(&token, &[("host", "recipes.example.org")]).await.status, StatusCode::OK);
    let text = String::from_utf8_lossy(&buf.lock().unwrap()).into_owned();
    assert!(text.contains("request refused: Host is not PUBLIC_ORIGIN"), "{text}");
    assert!(text.contains("/api/meal-plan/feed/(token).ics"), "{text}");
    assert!(!text.contains(&token), "{text}");
}

/// A line end in a stored title (a recipe's title or a note from an older import) is escaped as
/// `\n`, and a long title is folded: the file alone, read back with the reader.
#[test]
fn a_line_end_and_a_long_title_read_back() {
    use simmer::db::meal_plan::EntryRow;
    let now = chrono::Utc::now();
    let row = |kind: &str, title: &str, note: &str, done: bool| EntryRow {
        id: uuid::Uuid::new_v4(),
        day: NaiveDate::from_ymd_opt(2026, 12, 24),
        position: 1.0,
        kind: kind.into(),
        recipe_id: if kind == "note" { String::new() } else { "soup/leek soup".into() },
        recipe_title: title.into(),
        servings: None,
        base_servings: None,
        scale_factor: 1.5,
        leftover_of: None,
        note: note.into(),
        added_by: "x".into(),
        added_at: now,
        updated_at: now,
        revision: 3,
        removed_at: None,
        done_at: done.then_some(now),
    };
    let long = "Slow-roasted shoulder of lamb with rosemary, garlic; anchovies and a long, long list of things \\ more";
    let rows = [row("recipe", long, "", true), row("note", "", "First line, here;\nsecond line\r\nthird", false), row("recipe", "", "", false)];
    let text = simmer::service::meal_plan::feed::calendar(&rows, ORIGIN);
    for line in text.split("\r\n") {
        assert!(line.len() <= 75, "{} octets: {line:?}", line.len());
    }
    let (_, events) = read(&text);
    assert_eq!(summaries(&events), [format!("✓ {long}"), "First line, here;\nsecond line\nthird".to_string(), "Recipe".to_string()]);
    // planned by factor, with a link whose path is encoded
    assert_eq!(unescape(val(&events[0], "DESCRIPTION")), format!("×1.5\n{ORIGIN}/#/r/soup%2Fleek%20soup"));
    assert_eq!(val(&events[0], "URL"), format!("{ORIGIN}/#/r/soup%2Fleek%20soup"));
    assert_eq!(val(&events[0], "SEQUENCE"), "3");
}
