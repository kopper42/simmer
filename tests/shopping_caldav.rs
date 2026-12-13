//! The CalDAV destination (`src/shopping_sync/caldav/`, docs/SHOPPING_DESTINATIONS.md
//! "CalDAV") against a mock CalDAV server the test starts in-process, and against a real
//! server (`live_caldav_server`, ignored; `dev/caldav-live.sh` runs it against a Radicale).
//!
//! The mock (`Mock`) is an axum server on a local port with one user (HTTP Basic), a principal,
//! a calendar home and these collections, written with `%40` for the `@` of the user's name so
//! the client's one spelling of paths is exercised:
//!
//! * `shopping`: tasks only, with a sync-token and a ctag, writable;
//! * `chores`: tasks and events, a ctag but no sync-token, writable;
//! * `events`: events only (never offered);
//! * `shared`: tasks, read only;
//! * `notes`: a plain WebDAV collection (never offered).
//!
//! It keeps ETags and refuses conditional writes that do not match (412), answers
//! `calendar-query`, `calendar-multiget` and `sync-collection` (a token it no longer knows is
//! `403 valid-sync-token`), makes collections with `MKCALENDAR`, redirects `/.well-known/caldav`
//! and `/old/` on the same host and `/elsewhere/` to another host. The test edits tasks "in a
//! phone app" ([`Mock::edit`]), makes requests fail ([`Mock::fail_next`]) and counts them.
//!
//! The tests that go through the dispatcher need TEST_DATABASE_URL (they skip without it) and
//! hold `DB_LOCK`; the others need no database.

mod common;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, Method, Response, Uri};
use axum::Router;
use base64::Engine;
use chrono::Utc;
use common::{Fx, DB_LOCK};
use serde_json::Value;
use simmer::config::Config;
use simmer::db::{testing, Pool};
use simmer::service::shopping::destination::MapRequest;
use simmer::service::shopping::{CheckRequest, ItemUpdate, ItemsAdd};
use simmer::service::AppService;
use simmer::shopping_sync::caldav::{ical, xml};
use simmer::shopping_sync::dispatcher::{Clock, Dispatcher, StepOptions, StepReport};
use simmer::shopping_sync::{build, Batch, Create, Delete, Destination, DestinationSettings, ErrorKind, ItemOut, ItemResult, Pulled, Update};
use uuid::Uuid;

const USER: &str = "anna@example.org";
const PASSWORD: &str = "app-Pass,word;never-shown";
const PRINCIPAL: &str = "/dav/principals/anna@example.org/";
const HOME: &str = "/dav/calendars/anna@example.org/";

// ----- the mock server -------------------------------------------------------------------------

fn enc(p: &str) -> String {
    p.replace('@', "%40").replace(' ', "%20")
}

fn dec(p: &str) -> String {
    let b = p.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(x) = u8::from_str_radix(&p[i + 1..i + 3], 16) {
                out.push(x);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[derive(Debug, Clone)]
struct Obj {
    data: String,
    etag: String,
}

#[derive(Debug)]
struct MColl {
    name: String,
    calendar: bool,
    comps: Vec<String>,
    sync: bool,
    ctag: bool,
    writable: bool,
    objects: BTreeMap<String, Obj>,
    rev: u64,
    log: Vec<(u64, String)>,
    min_rev: u64,
}

impl MColl {
    fn new(name: &str, comps: &[&str], sync: bool, ctag: bool, writable: bool) -> Self {
        MColl { name: name.into(), calendar: true, comps: comps.iter().map(|c| c.to_string()).collect(), sync, ctag, writable, objects: BTreeMap::new(), rev: 1, log: vec![], min_rev: 0 }
    }

    fn touch(&mut self, obj: &str) {
        self.rev += 1;
        self.log.push((self.rev, obj.to_string()));
    }
}

#[derive(Debug, Default)]
struct MState {
    colls: BTreeMap<String, MColl>,
    /// (method, or "REPORT <kind>"; decoded path; the password was right)
    calls: Vec<(String, String, bool)>,
    /// Fail the next n requests of this method ("*": any) with this status.
    fail: Option<(String, u16, usize)>,
    /// Answer writes without an ETag header (as sabre/dav does when it changed the data).
    no_etag: bool,
    next_etag: u64,
}

impl MState {
    fn etag(&mut self) -> String {
        self.next_etag += 1;
        format!("\"e{}\"", self.next_etag)
    }

    /// The collection a path is in, and the object's name (empty for the collection itself).
    fn split(&self, path: &str) -> Option<(String, String)> {
        if self.colls.contains_key(path) {
            return Some((path.to_string(), String::new()));
        }
        let (dir, name) = path.rsplit_once('/')?;
        let dir = format!("{dir}/");
        self.colls.contains_key(&dir).then(|| (dir, name.to_string()))
    }
}

#[derive(Clone)]
struct Mock {
    st: Arc<Mutex<MState>>,
    addr: std::net::SocketAddr,
}

fn resp(status: u16, headers: &[(&str, String)], body: impl Into<String>) -> Response<Body> {
    let mut b = Response::builder().status(status).header("server", "MockDAV/1.0");
    for (k, v) in headers {
        b = b.header(*k, v);
    }
    b.body(Body::from(body.into())).unwrap()
}

fn multistatus(inner: &str) -> Response<Body> {
    resp(
        207,
        &[("content-type", "application/xml; charset=utf-8".into())],
        format!(r#"<?xml version="1.0" encoding="utf-8"?><d:multistatus xmlns:d="DAV:" xmlns:cal="urn:ietf:params:xml:ns:caldav" xmlns:cs="http://calendarserver.org/ns/">{inner}</d:multistatus>"#),
    )
}

fn dav_error(status: u16, cond: &str) -> Response<Body> {
    resp(status, &[("content-type", "application/xml".into())], format!(r#"<?xml version="1.0"?><d:error xmlns:d="DAV:"><d:{cond}/></d:error>"#))
}

fn ok_prop(href: &str, props: &str) -> String {
    format!("<d:response><d:href>{}</d:href><d:propstat><d:prop>{props}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>", enc(href))
}

fn coll_props(path: &str, c: &MColl) -> String {
    let mut ok = String::new();
    let mut missing = String::new();
    if c.calendar {
        ok.push_str("<d:resourcetype><d:collection/><cal:calendar/></d:resourcetype>");
        let comps: String = c.comps.iter().map(|n| format!(r#"<cal:comp name="{n}"/>"#)).collect();
        ok.push_str(&format!("<cal:supported-calendar-component-set>{comps}</cal:supported-calendar-component-set>"));
    } else {
        ok.push_str("<d:resourcetype><d:collection/></d:resourcetype>");
        missing.push_str("<cal:supported-calendar-component-set/>");
    }
    ok.push_str(&format!("<d:displayname>{}</d:displayname>", xml::escape(&c.name)));
    ok.push_str(&format!("<d:current-user-principal><d:href>{}</d:href></d:current-user-principal>", enc(PRINCIPAL)));
    let w = if c.writable { "<d:privilege><d:write/></d:privilege>" } else { "" };
    ok.push_str(&format!("<d:current-user-privilege-set><d:privilege><d:read/></d:privilege>{w}</d:current-user-privilege-set>"));
    if c.ctag {
        ok.push_str(&format!("<cs:getctag>\"{}\"</cs:getctag>", c.rev));
    } else {
        missing.push_str("<cs:getctag/>");
    }
    if c.sync {
        ok.push_str(&format!("<d:sync-token>urn:mock:sync:{}</d:sync-token>", c.rev));
    } else {
        missing.push_str("<d:sync-token/>");
    }
    let missing = if missing.is_empty() { String::new() } else { format!("<d:propstat><d:prop>{missing}</d:prop><d:status>HTTP/1.1 404 Not Found</d:status></d:propstat>") };
    format!("<d:response><d:href>{}</d:href><d:propstat><d:prop>{ok}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat>{missing}</d:response>", enc(path))
}

fn obj_response(path: &str, o: &Obj, data: bool) -> String {
    let d = if data { format!("<cal:calendar-data>{}</cal:calendar-data>", xml::escape(&o.data).replace('\r', "&#13;")) } else { String::new() };
    ok_prop(path, &format!("<d:getetag>{}</d:getetag>{d}", xml::escape(&o.etag)))
}

async fn handle(State(st): State<Arc<Mutex<MState>>>, method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> Response<Body> {
    let path = dec(uri.path());
    let expected = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{USER}:{PASSWORD}")));
    let auth_ok = headers.get("authorization").and_then(|v| v.to_str().ok()) == Some(expected.as_str());
    let h = |n: &str| headers.get(n).and_then(|v| v.to_str().ok()).map(str::to_string);
    let body = String::from_utf8_lossy(&body).into_owned();
    let mut s = st.lock().unwrap();
    let mut label = method.to_string();
    if method.as_str() == "REPORT" {
        label = format!("REPORT {}", xml::parse(&body).map(|e| e.name).unwrap_or_default());
    }
    s.calls.push((label, path.clone(), auth_ok));
    if let Some((m, code, n)) = s.fail.as_mut() {
        if *n > 0 && (m == "*" || m == method.as_str()) {
            *n -= 1;
            let code = *code;
            return resp(code, &[], format!("<html><body><h1>Error {code}</h1><p>The mock failed this request on purpose.</p></body></html>"));
        }
    }
    let redirect = |to: &str| resp(301, &[("location", to.to_string())], "moved");
    if path == "/.well-known/caldav" {
        return redirect("/dav/");
    }
    if path.starts_with("/old") {
        return redirect(&enc(HOME));
    }
    if path.starts_with("/elsewhere") {
        return redirect("http://192.0.2.10/dav/");
    }
    if !auth_ok {
        return resp(401, &[("www-authenticate", "Basic realm=\"mock\"".into())], "<html><body>Who are you?</body></html>");
    }
    let depth = h("depth").unwrap_or_else(|| "infinity".into());
    let cup = format!("<d:current-user-principal><d:href>{}</d:href></d:current-user-principal>", enc(PRINCIPAL));
    match method.as_str() {
        "OPTIONS" => resp(200, &[("dav", "1, 3, access-control, calendar-access, extended-mkcol".into()), ("allow", "OPTIONS, GET, PUT, DELETE, PROPFIND, REPORT, MKCALENDAR".into())], ""),
        "PROPFIND" => {
            if path == "/dav/" {
                return multistatus(&ok_prop("/dav/", &format!("<d:resourcetype><d:collection/></d:resourcetype>{cup}")));
            }
            if path == PRINCIPAL {
                return multistatus(&ok_prop(PRINCIPAL, &format!("<d:resourcetype><d:principal/></d:resourcetype>{cup}<cal:calendar-home-set><d:href>{}</d:href></cal:calendar-home-set>", enc(HOME))));
            }
            if path == HOME {
                let mut out = ok_prop(HOME, &format!("<d:resourcetype><d:collection/></d:resourcetype>{cup}"));
                if depth == "1" {
                    for (p, c) in &s.colls {
                        out.push_str(&coll_props(p, c));
                    }
                }
                return multistatus(&out);
            }
            match s.split(&path) {
                Some((c, o)) if o.is_empty() => {
                    let coll = &s.colls[&c];
                    let mut out = coll_props(&c, coll);
                    if depth == "1" {
                        for (n, ob) in &coll.objects {
                            out.push_str(&obj_response(&format!("{c}{n}"), ob, false));
                        }
                    }
                    multistatus(&out)
                }
                Some((c, o)) => match s.colls[&c].objects.get(&o) {
                    Some(ob) => multistatus(&obj_response(&path, ob, false)),
                    None => resp(404, &[], "not found"),
                },
                None => resp(404, &[], "not found"),
            }
        }
        "REPORT" => {
            let Ok(root) = xml::parse(&body) else { return resp(400, &[], "bad xml") };
            let Some((c, o)) = s.split(&path).filter(|(_, o)| o.is_empty()) else { return resp(404, &[], "no collection") };
            let _ = o;
            let coll = &s.colls[&c];
            match root.name.as_str() {
                "calendar-query" => {
                    let out: String = coll.objects.iter().filter(|(_, ob)| ob.data.contains("BEGIN:VTODO")).map(|(n, ob)| obj_response(&format!("{c}{n}"), ob, true)).collect();
                    multistatus(&out)
                }
                "calendar-multiget" => {
                    let mut out = String::new();
                    for href in root.all(xml::DAV, "href") {
                        let p = dec(href.text.trim());
                        let name = p.rsplit('/').next().unwrap_or("").to_string();
                        match coll.objects.get(&name).filter(|_| p.starts_with(&c)) {
                            Some(ob) => out.push_str(&obj_response(&p, ob, true)),
                            None => out.push_str(&format!("<d:response><d:href>{}</d:href><d:status>HTTP/1.1 404 Not Found</d:status></d:response>", enc(&p))),
                        }
                    }
                    multistatus(&out)
                }
                "sync-collection" => {
                    if !coll.sync {
                        return dav_error(403, "supported-report");
                    }
                    if depth != "0" {
                        return resp(400, &[], "sync-collection needs Depth: 0");
                    }
                    let token = root.child(xml::DAV, "sync-token").map(|t| t.text.trim().to_string()).unwrap_or_default();
                    let since = if token.is_empty() {
                        0
                    } else {
                        match token.strip_prefix("urn:mock:sync:").and_then(|n| n.parse::<u64>().ok()) {
                            Some(n) if n >= coll.min_rev => n,
                            _ => return dav_error(403, "valid-sync-token"),
                        }
                    };
                    let mut names: Vec<&String> = coll.log.iter().filter(|(r, _)| *r > since).map(|(_, n)| n).collect();
                    names.sort();
                    names.dedup();
                    let mut out = String::new();
                    for n in names {
                        let p = format!("{c}{n}");
                        match coll.objects.get(n) {
                            Some(ob) => out.push_str(&obj_response(&p, ob, false)),
                            None => out.push_str(&format!("<d:response><d:href>{}</d:href><d:status>HTTP/1.1 404 Not Found</d:status></d:response>", enc(&p))),
                        }
                    }
                    out.push_str(&format!("<d:sync-token>urn:mock:sync:{}</d:sync-token>", coll.rev));
                    multistatus(&out)
                }
                _ => resp(403, &[], "unknown report"),
            }
        }
        "GET" => match s.split(&path) {
            Some((c, o)) if !o.is_empty() => match s.colls[&c].objects.get(&o) {
                Some(ob) => resp(200, &[("etag", ob.etag.clone()), ("content-type", "text/calendar; charset=utf-8".into())], ob.data.clone()),
                None => resp(404, &[], "not found"),
            },
            _ => resp(404, &[], "not found"),
        },
        "PUT" => {
            let Some((c, o)) = s.split(&path).filter(|(_, o)| !o.is_empty()) else { return resp(409, &[], "no such collection") };
            if !s.colls[&c].writable {
                return resp(403, &[], "read only");
            }
            let exists = s.colls[&c].objects.get(&o).cloned();
            if h("if-none-match").as_deref() == Some("*") && exists.is_some() {
                return resp(412, &[], "exists");
            }
            if let Some(m) = h("if-match") {
                if exists.as_ref().is_none_or(|e| e.etag != m) {
                    return resp(412, &[], "etag does not match");
                }
            }
            let Ok(cal) = ical::parse(body.as_bytes()) else { return dav_error(403, "valid-calendar-data") };
            let Some(t) = cal.subs.first() else { return dav_error(403, "valid-calendar-data") };
            if !s.colls[&c].comps.contains(&t.name) {
                return dav_error(403, "supported-calendar-component");
            }
            if !body.contains("\r\n") || body.replace("\r\n", "").contains('\n') {
                return resp(400, &[], "lines must end with CRLF");
            }
            let etag = s.etag();
            let no_etag = s.no_etag;
            let coll = s.colls.get_mut(&c).unwrap();
            coll.objects.insert(o.clone(), Obj { data: body.clone(), etag: etag.clone() });
            coll.touch(&o);
            let hs = if no_etag { vec![] } else { vec![("etag", etag)] };
            resp(if exists.is_some() { 204 } else { 201 }, &hs, "")
        }
        "DELETE" => {
            let Some((c, o)) = s.split(&path).filter(|(_, o)| !o.is_empty()) else { return resp(404, &[], "not found") };
            // If-Match on a missing resource fails (RFC 9110 13.1.1), as Nextcloud answers
            let Some(ob) = s.colls[&c].objects.get(&o).cloned() else { return resp(if h("if-match").is_some() { 412 } else { 404 }, &[], "not found") };
            if h("if-match").is_some_and(|m| m != ob.etag) {
                return resp(412, &[], "etag does not match");
            }
            let coll = s.colls.get_mut(&c).unwrap();
            coll.objects.remove(&o);
            coll.touch(&o);
            resp(204, &[], "")
        }
        "MKCALENDAR" => {
            if !path.starts_with(HOME) || !path.ends_with('/') || path == HOME {
                return resp(403, &[], "not here");
            }
            if s.colls.contains_key(&path) {
                return resp(405, &[], "exists");
            }
            let Ok(root) = xml::parse(&body) else { return resp(400, &[], "bad xml") };
            let name = root.find(xml::DAV, "displayname").map(|d| d.text.clone()).unwrap_or_default();
            let comps: Vec<String> = root.find(xml::CALDAV, "supported-calendar-component-set").map(|s| s.all(xml::CALDAV, "comp").filter_map(|c| c.attr("name").map(str::to_string)).collect()).unwrap_or_default();
            let refs: Vec<&str> = comps.iter().map(String::as_str).collect();
            s.colls.insert(path.clone(), MColl::new(&name, &refs, true, true, true));
            resp(201, &[], "")
        }
        _ => resp(405, &[], "method not allowed"),
    }
}

impl Mock {
    async fn start() -> Mock {
        let mut st = MState::default();
        let c = |n: &str| format!("{HOME}{n}/");
        st.colls.insert(c("shopping"), MColl::new("Shopping", &["VTODO"], true, true, true));
        st.colls.insert(c("chores"), MColl::new("Chores", &["VEVENT", "VTODO"], false, true, true));
        st.colls.insert(c("events"), MColl::new("Events", &["VEVENT"], true, true, true));
        st.colls.insert(c("shared"), MColl::new("Shared by Ben", &["VTODO"], true, true, false));
        let mut notes = MColl::new("Notes", &[], false, false, true);
        notes.calendar = false;
        st.colls.insert(c("notes"), notes);
        let st = Arc::new(Mutex::new(st));
        let app = Router::new().fallback(handle).with_state(st.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Mock { st, addr }
    }

    /// An address on the mock, `@` written as `%40`.
    fn url(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, enc(path))
    }

    /// The id the client gives a collection of the home.
    fn list_id(&self, name: &str) -> String {
        format!("http://{}{HOME}{name}/", self.addr)
    }

    fn settings(&self, url_path: &str) -> DestinationSettings {
        DestinationSettings { kind: "caldav".into(), url: self.url(url_path), user: USER.into(), secret: Some(PASSWORD.into()), ..Default::default() }
    }

    fn dest(&self, url_path: &str) -> Arc<dyn Destination> {
        build(&self.settings(url_path)).unwrap().unwrap()
    }

    fn coll(name: &str) -> String {
        format!("{HOME}{name}/")
    }

    /// The tasks of a collection: (object name, the VTODO, the raw data).
    fn tasks(&self, coll: &str) -> Vec<(String, ical::Component, String)> {
        let s = self.st.lock().unwrap();
        s.colls[&Self::coll(coll)]
            .objects
            .iter()
            .map(|(n, o)| {
                let cal = ical::parse(o.data.as_bytes()).unwrap();
                let t = cal.subs.iter().find(|c| c.name == "VTODO").cloned().unwrap_or_else(|| ical::Component::new("NONE"));
                (n.clone(), t, o.data.clone())
            })
            .collect()
    }

    /// The task whose SUMMARY contains `needle` (case ignored).
    fn task(&self, coll: &str, needle: &str) -> Option<(String, ical::Component, String)> {
        self.tasks(coll).into_iter().find(|(_, t, _)| t.text("SUMMARY").unwrap_or_default().to_lowercase().contains(needle))
    }

    fn etag(&self, coll: &str, name: &str) -> String {
        self.st.lock().unwrap().colls[&Self::coll(coll)].objects[name].etag.clone()
    }

    /// Change a task as a phone app would: the whole object rewritten, a new ETag.
    fn edit(&self, coll: &str, name: &str, f: impl FnOnce(&mut ical::Component)) {
        let mut s = self.st.lock().unwrap();
        let etag = s.etag();
        let c = s.colls.get_mut(&Self::coll(coll)).unwrap();
        let o = c.objects.get_mut(name).unwrap();
        let mut cal = ical::parse(o.data.as_bytes()).unwrap();
        f(&mut cal);
        o.data = cal.to_ics();
        o.etag = etag;
        c.touch(name);
    }

    /// A task made in a phone app.
    fn put(&self, coll: &str, name: &str, data: &str) {
        let mut s = self.st.lock().unwrap();
        let etag = s.etag();
        let c = s.colls.get_mut(&Self::coll(coll)).unwrap();
        c.objects.insert(name.into(), Obj { data: data.into(), etag });
        c.touch(name);
    }

    fn remove(&self, coll: &str, name: &str) {
        let mut s = self.st.lock().unwrap();
        let c = s.colls.get_mut(&Self::coll(coll)).unwrap();
        c.objects.remove(name);
        c.touch(name);
    }

    /// The server forgets the sync tokens it gave so far.
    fn expire_tokens(&self, coll: &str) {
        let mut s = self.st.lock().unwrap();
        let c = s.colls.get_mut(&Self::coll(coll)).unwrap();
        c.rev += 1;
        c.min_rev = c.rev;
    }

    fn fail_next(&self, method: &str, status: u16, n: usize) {
        self.st.lock().unwrap().fail = Some((method.into(), status, n));
    }

    fn set_no_etag(&self, on: bool) {
        self.st.lock().unwrap().no_etag = on;
    }

    /// Requests whose method (or "REPORT <kind>") is `m`.
    fn count(&self, m: &str) -> usize {
        self.st.lock().unwrap().calls.iter().filter(|(x, _, _)| x == m).count()
    }

    fn calls(&self) -> Vec<(String, String, bool)> {
        self.st.lock().unwrap().calls.clone()
    }
}

fn simple_task(uid: &str, summary: &str, status: &str) -> String {
    format!("BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Phone//EN\r\nBEGIN:VTODO\r\nUID:{uid}\r\nDTSTAMP:20261201T100000Z\r\nSUMMARY:{summary}\r\nSTATUS:{status}\r\nEND:VTODO\r\nEND:VCALENDAR\r\n")
}

fn out(title: &str, checked: bool) -> ItemOut {
    ItemOut { title: title.into(), checked, description: None, category: None }
}

fn create(title: &str) -> Create {
    Create { item_id: Uuid::new_v4(), item: out(title, false) }
}

fn done(r: &ItemResult) -> (String, Option<String>) {
    match r {
        ItemResult::Done { remote_id, etag } => (remote_id.clone(), etag.clone()),
        other => panic!("not done: {other:?}"),
    }
}

// ----- discovery, test, lists, create_list -------------------------------------------------------

#[tokio::test]
async fn discovery_finds_the_same_lists_from_every_kind_of_address() {
    let m = Mock::start().await;
    let want = vec![(m.list_id("chores"), "Chores".to_string(), true), (m.list_id("shared"), "Shared by Ben".to_string(), false), (m.list_id("shopping"), "Shopping".to_string(), true)];
    for path in ["/", "/dav/", PRINCIPAL, HOME, &format!("{HOME}shopping/"), "/old/"] {
        let mut got: Vec<(String, String, bool)> = m.dest(path).lists().await.unwrap_or_else(|e| panic!("{path}: {e}")).into_iter().map(|l| (l.id, l.name, l.writable)).collect();
        got.sort();
        assert_eq!(got, want, "from {path}");
    }
    // the password went only to this server, and every request carried it (or was a redirect)
    assert!(m.calls().iter().all(|(_, p, ok)| *ok || p == "/.well-known/caldav" || p.starts_with("/old")), "{:?}", m.calls());
}

#[tokio::test]
async fn a_redirect_to_another_server_is_refused_and_named() {
    let m = Mock::start().await;
    let e = m.dest("/elsewhere/").lists().await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Refused, "{e:?}");
    assert!(e.message.contains("another server") && e.message.contains("192.0.2.10"), "{}", e.message);
}

#[tokio::test]
async fn test_reports_the_server_and_what_it_found() {
    let m = Mock::start().await;
    let r = m.dest("/").test().await.unwrap();
    assert_eq!((r.product.as_str(), r.version.as_deref()), ("MockDAV", Some("1.0")));
    let all = r.found.join("\n");
    assert!(all.contains(&format!("the principal is {}", enc(PRINCIPAL))) || all.contains(&format!("the principal is {PRINCIPAL}")), "{all}");
    assert!(all.contains("3 task lists (2 writable)") && all.contains("Shared by Ben (read only)"), "{all}");
    assert!(all.contains("1 calendar that holds no tasks left out"), "{all}");
    assert!(all.contains("http://") && all.contains("unencrypted"), "plain http is warned about: {all}");
    assert!(all.contains("Some lists have neither") || all.contains("ctag"), "{all}");
    assert!(!all.contains(PASSWORD));
}

#[tokio::test]
async fn wrong_or_missing_credentials_and_failures_never_show_the_password() {
    let m = Mock::start().await;
    let mut s = m.settings("/");
    s.secret = Some("wrong-Secret-123".into());
    let e = build(&s).unwrap().unwrap().test().await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Refused, "{e:?}");
    assert!(e.message.contains("401") && !e.message.contains("wrong-Secret-123"), "{}", e.message);
    s.secret = None;
    let e = build(&s).unwrap().unwrap().lists().await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Settings, "{e:?}");
    // a server error carries the status and a short excerpt of the body
    m.fail_next("*", 500, 1);
    let e = m.dest("/dav/").lists().await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Remote);
    assert!(e.message.contains("500") && e.message.contains("failed this request on purpose"), "{}", e.message);
    assert!(!e.message.contains(PASSWORD) && !e.message.contains("<"), "{}", e.message);
    // nobody answers
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let s = DestinationSettings { url: format!("http://{closed}/"), ..m.settings("/") };
    let e = build(&s).unwrap().unwrap().test().await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Unreachable, "{e:?}");
    assert!(!e.message.contains(PASSWORD));
}

#[tokio::test]
async fn a_list_can_be_made_there() {
    let m = Mock::start().await;
    let d = m.dest("/");
    let made = d.create_list("Costco & co").await.unwrap();
    assert_eq!(made.name, "Costco & co");
    let lists = d.lists().await.unwrap();
    let l = lists.iter().find(|l| l.id == made.id).expect("the new list is offered");
    assert_eq!((l.name.as_str(), l.writable), ("Costco & co", true));
    assert_eq!(m.count("MKCALENDAR"), 1);
    // it takes tasks
    let o = d.push(&made.id, &Batch { creates: vec![create("milk")], ..Default::default() }).await.unwrap();
    done(&o.creates[0]);
    // from a list's own address, the home is still found
    assert!(m.dest(&format!("{HOME}shopping/")).create_list("Second").await.is_ok());
}

// ----- push and pull, directly ---------------------------------------------------------------------

#[tokio::test]
async fn push_and_pull_with_a_sync_token() {
    let m = Mock::start().await;
    let d = m.dest("/");
    let list = m.list_id("shopping");
    let tricky = "Crème fraîche, 200 ml; full-fat \\ thick";
    let mut c2 = create(tricky);
    c2.item.description = Some("For: Tart\nFor: Soup, again".into());
    c2.item.category = Some("Dairy, eggs".into());
    let b = Batch { creates: vec![create("2 lemons"), c2, create("milk")], ..Default::default() };
    let o = d.push(&list, &b).await.unwrap();
    assert_eq!(o.creates.len(), 3);
    let (lemon_id, lemon_etag) = done(&o.creates[0]);
    assert!(lemon_id.starts_with(&format!("{HOME}shopping/")) && lemon_id.ends_with(".ics"), "{lemon_id}");
    assert!(lemon_etag.is_some());
    assert_eq!(m.count("PUT"), 3);
    let (_, t, raw) = m.task("shopping", "crème").unwrap();
    assert_eq!(t.text("SUMMARY").as_deref(), Some(tricky));
    assert_eq!(t.text("DESCRIPTION").as_deref(), Some("For: Tart\nFor: Soup, again"));
    assert_eq!(ical::split_list(&t.get("CATEGORIES").unwrap().value), vec!["Dairy, eggs"]);
    assert!(raw.contains("PRODID:-//Simmer//Shopping lists//EN") && t.has("UID") && t.has("DTSTAMP") && t.has("CREATED") && t.has("LAST-MODIFIED"), "{raw}");
    assert!(Uuid::parse_str(&t.text("UID").unwrap()).is_ok());

    // the first pull reads everything and gets a sync cursor
    let Pulled::Everything { items, cursor } = d.pull(&list, None).await.unwrap() else { panic!("everything first") };
    assert_eq!(items.len(), 3);
    let cur = cursor.expect("a cursor");
    assert!(cur.starts_with("sync:"), "{cur}");
    let cr = items.iter().find(|i| i.title == tricky).unwrap();
    assert_eq!(cr.description.as_deref(), Some("For: Tart\nFor: Soup, again"));
    assert!(items.iter().any(|i| i.id == lemon_id && i.etag == lemon_etag && !i.checked));
    // nothing changed: Unchanged, and no data read
    let multigets = m.count("REPORT calendar-multiget");
    let Pulled::Unchanged { cursor: c2 } = d.pull(&list, Some(&cur)).await.unwrap() else { panic!("unchanged") };
    assert_eq!(c2.as_deref(), Some(cur.as_str()));
    assert_eq!(m.count("REPORT calendar-multiget"), multigets);

    // ticked, deleted and added in a phone app
    let (lemon_name, _, _) = m.task("shopping", "lemon").unwrap();
    m.edit("shopping", &lemon_name, |c| {
        let t = ical::todo_of_mut(c).unwrap();
        t.set_raw("STATUS", "COMPLETED");
    });
    let (milk_name, _, _) = m.task("shopping", "milk").unwrap();
    m.remove("shopping", &milk_name);
    m.put("shopping", "phone-1.ics", &simple_task("phone-1", "2 limes", "NEEDS-ACTION"));
    // a recurring task and an object with two tasks are not shopping items
    m.put("shopping", "weekly.ics", "BEGIN:VCALENDAR\r\nBEGIN:VTODO\r\nUID:w\r\nSUMMARY:bins\r\nRRULE:FREQ=WEEKLY\r\nEND:VTODO\r\nEND:VCALENDAR\r\n");
    m.put("shopping", "two.ics", "BEGIN:VCALENDAR\r\nBEGIN:VTODO\r\nUID:t\r\nSUMMARY:a\r\nEND:VTODO\r\nBEGIN:VTODO\r\nUID:t2\r\nSUMMARY:b\r\nEND:VTODO\r\nEND:VCALENDAR\r\n");
    let Pulled::Changes { changed, deleted, cursor: c3 } = d.pull(&list, Some(&cur)).await.unwrap() else { panic!("changes") };
    assert!(c3.is_some() && c3 != Some(cur.clone()));
    let titles: Vec<(&str, bool)> = changed.iter().map(|i| (i.title.as_str(), i.checked)).collect();
    assert!(titles.contains(&("2 lemons", true)) && titles.contains(&("2 limes", false)) && changed.len() == 2, "{titles:?}");
    let milk_id = format!("{HOME}shopping/{milk_name}");
    assert!(deleted.contains(&milk_id), "{deleted:?}");
    assert!(deleted.iter().any(|d| d.ends_with("weekly.ics")) && deleted.iter().any(|d| d.ends_with("two.ics")), "not simple tasks count as gone: {deleted:?}");
    let Pulled::Everything { items, .. } = d.pull(&list, None).await.unwrap() else { panic!() };
    assert!(!items.iter().any(|i| i.title == "bins" || i.title == "a"), "{items:?}");
}

#[tokio::test]
async fn updates_keep_what_other_apps_wrote_and_conditions_hold() {
    let m = Mock::start().await;
    let d = m.dest(HOME);
    let list = m.list_id("shopping");
    let o = d.push(&list, &Batch { creates: vec![create("milk"), create("bread")], ..Default::default() }).await.unwrap();
    let (milk, milk_etag) = done(&o.creates[0]);
    let (bread, bread_etag) = done(&o.creates[1]);
    let milk_name = milk.rsplit('/').next().unwrap().to_string();
    // a phone app adds an alarm, a due date, a priority and its own properties
    m.edit("shopping", &milk_name, |c| {
        let t = ical::todo_of_mut(c).unwrap();
        t.props.push(ical::Property::new("X-APPLE-SORT-ORDER", "712345"));
        t.props.push(ical::Property { name: "DUE".into(), params: ";VALUE=DATE".into(), value: "20261213".into() });
        t.props.push(ical::Property::new("PRIORITY", "1"));
        t.props.push(ical::Property::new("X-NC-PINNED", "true"));
        let mut a = ical::Component::new("VALARM");
        a.props.push(ical::Property::new("ACTION", "DISPLAY"));
        a.props.push(ical::Property::new("TRIGGER", "-PT15M"));
        t.subs.push(a);
    });
    let phone_etag = m.etag("shopping", &milk_name);

    // Simmer's update with the old ETag: a conflict, nothing written
    let up = |etag: Option<String>, checked: bool| Update { item_id: Uuid::new_v4(), remote_id: milk.clone(), etag, item: ItemOut { title: "2 l milk".into(), checked, description: Some("For: Pancakes".into()), category: Some("Dairy".into()) } };
    let o = d.push(&list, &Batch { updates: vec![up(milk_etag.clone(), true)], ..Default::default() }).await.unwrap();
    assert_eq!(o.updates[0], ItemResult::Conflict);
    assert_eq!(m.etag("shopping", &milk_name), phone_etag);
    // with the ETag of the pull that follows: written, and the phone's properties stay
    let o = d.push(&list, &Batch { updates: vec![up(Some(phone_etag.clone()), true)], ..Default::default() }).await.unwrap();
    let (_, new_etag) = done(&o.updates[0]);
    assert_eq!(new_etag.as_deref(), Some(m.etag("shopping", &milk_name).as_str()));
    let (_, t, raw) = m.task("shopping", "milk").unwrap();
    for keep in ["X-APPLE-SORT-ORDER:712345", "DUE;VALUE=DATE:20261213", "PRIORITY:1", "X-NC-PINNED:true", "BEGIN:VALARM", "TRIGGER:-PT15M"] {
        assert!(raw.contains(keep), "{keep} kept: {raw}");
    }
    assert_eq!(t.text("SUMMARY").as_deref(), Some("2 l milk"));
    assert!(ical::is_completed(&t) && t.has("COMPLETED") && t.text("PERCENT-COMPLETE").as_deref() == Some("100"));
    assert_eq!(t.text("CATEGORIES").as_deref(), Some("Dairy"));
    // unticked
    let o = d.push(&list, &Batch { updates: vec![up(new_etag.clone(), false)], ..Default::default() }).await.unwrap();
    let (_, e3) = done(&o.updates[0]);
    let (_, t, _) = m.task("shopping", "milk").unwrap();
    assert!(!ical::is_completed(&t) && !t.has("COMPLETED") && !t.has("PERCENT-COMPLETE") && t.text("STATUS").as_deref() == Some("NEEDS-ACTION"));
    // the same again: nothing to write, no PUT
    let puts = m.count("PUT");
    let o = d.push(&list, &Batch { updates: vec![up(e3.clone(), false)], ..Default::default() }).await.unwrap();
    assert_eq!(done(&o.updates[0]).1, e3);
    assert_eq!(m.count("PUT"), puts);

    // a server that answers writes without an ETag: Simmer asks for it
    m.set_no_etag(true);
    let o = d.push(&list, &Batch { creates: vec![create("eggs")], ..Default::default() }).await.unwrap();
    let (eggs, eggs_etag) = done(&o.creates[0]);
    assert_eq!(eggs_etag.as_deref(), Some(m.etag("shopping", eggs.rsplit('/').next().unwrap()).as_str()));
    m.set_no_etag(false);

    // deletes: with a stale ETag a conflict; then done; then gone; an update of a gone item is gone
    m.edit("shopping", bread.rsplit('/').next().unwrap(), |c| ical::todo_of_mut(c).unwrap().props.push(ical::Property::new("X-SEEN", "1")));
    let del = |etag: Option<String>| Delete { item_id: None, remote_id: bread.clone(), etag };
    let o = d.push(&list, &Batch { deletes: vec![del(bread_etag.clone())], ..Default::default() }).await.unwrap();
    assert_eq!(o.deletes[0], ItemResult::Conflict);
    let cur = m.etag("shopping", bread.rsplit('/').next().unwrap());
    let o = d.push(&list, &Batch { deletes: vec![del(Some(cur.clone()))], ..Default::default() }).await.unwrap();
    assert!(matches!(o.deletes[0], ItemResult::Done { .. }));
    let o = d.push(&list, &Batch { deletes: vec![del(Some(cur))], updates: vec![Update { item_id: Uuid::new_v4(), remote_id: bread.clone(), etag: None, item: out("bread", true) }], ..Default::default() }).await.unwrap();
    assert_eq!((o.updates[0].clone(), o.deletes[0].clone()), (ItemResult::Gone, ItemResult::Gone));
}

#[tokio::test]
async fn a_batch_fails_whole_only_at_its_first_request() {
    let m = Mock::start().await;
    let d = m.dest("/");
    let list = m.list_id("shopping");
    // refused at once: the whole batch is an error
    m.fail_next("PUT", 401, 1);
    let e = d.push(&list, &Batch { creates: vec![create("a"), create("b")], ..Default::default() }).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Refused);
    // a server error on one item: that item fails, the rest goes on
    m.fail_next("PUT", 500, 1);
    let o = d.push(&list, &Batch { creates: vec![create("a"), create("b")], ..Default::default() }).await.unwrap();
    assert!(matches!(&o.creates[0], ItemResult::Failed(msg) if msg.contains("500")), "{o:?}");
    done(&o.creates[1]);
    // refused after one was done: that one stays done, the refused item fails
    m.fail_next("DELETE", 401, 1);
    let o = d.push(&list, &Batch { creates: vec![create("c")], deletes: vec![Delete { item_id: None, remote_id: format!("{HOME}shopping/nothing.ics"), etag: None }], ..Default::default() }).await.unwrap();
    done(&o.creates[0]);
    assert!(matches!(&o.deletes[0], ItemResult::Failed(msg) if msg.contains("401")), "{o:?}");
}

#[tokio::test]
async fn a_collection_without_sync_token_uses_the_ctag_and_an_expired_token_reads_again() {
    let m = Mock::start().await;
    let d = m.dest("/");
    let chores = m.list_id("chores");
    d.push(&chores, &Batch { creates: vec![create("vacuum bags")], ..Default::default() }).await.unwrap();
    let Pulled::Everything { items, cursor } = d.pull(&chores, None).await.unwrap() else { panic!() };
    assert_eq!(items.len(), 1);
    let cur = cursor.unwrap();
    assert!(cur.starts_with("ctag:"), "{cur}");
    let queries = m.count("REPORT calendar-query");
    assert!(matches!(d.pull(&chores, Some(&cur)).await.unwrap(), Pulled::Unchanged { .. }));
    assert_eq!(m.count("REPORT calendar-query"), queries, "an unchanged ctag reads nothing");
    assert_eq!(m.count("REPORT sync-collection"), 0);
    // an event in a mixed calendar is no item
    m.put("chores", "ev.ics", "BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:e\r\nSUMMARY:party\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n");
    let Pulled::Everything { items, cursor: c2 } = d.pull(&chores, Some(&cur)).await.unwrap() else { panic!() };
    assert_eq!(items.len(), 1);
    assert_ne!(c2.unwrap(), cur);

    // an expired sync token: a full read with a new token
    let shop = m.list_id("shopping");
    d.push(&shop, &Batch { creates: vec![create("milk")], ..Default::default() }).await.unwrap();
    let Pulled::Everything { cursor, .. } = d.pull(&shop, None).await.unwrap() else { panic!() };
    m.expire_tokens("shopping");
    let (n, _, _) = m.task("shopping", "milk").unwrap();
    m.edit("shopping", &n, |c| {
        ical::todo_of_mut(c).unwrap().set_raw("STATUS", "COMPLETED");
    });
    let Pulled::Everything { items, cursor: c3 } = d.pull(&shop, cursor.as_deref()).await.unwrap() else { panic!("a full read after the expired token") };
    assert!(items[0].checked);
    let c3 = c3.unwrap();
    assert!(matches!(d.pull(&shop, Some(&c3)).await.unwrap(), Pulled::Unchanged { .. }), "the new token works");
}

// ----- through the dispatcher ----------------------------------------------------------------------

async fn wipe(pool: &Pool) {
    let names = [
        "outbox",
        "outbox_cursor",
        "list_write",
        "item_history",
        "sync_link",
        "list_destination",
        "item_source",
        "item",
        "list_recipe",
        "list",
        "aisle",
        "store",
        "staple",
        "food_aisle",
        "food_conversion",
        "density_confirmed",
        "setting",
    ];
    let tables: Vec<String> = names.iter().map(|n| t(pool, n)).collect();
    let refs: Vec<&str> = tables.iter().map(String::as_str).collect();
    testing::truncate(pool, &refs, "CASCADE").await;
}

fn t(pool: &Pool, name: &str) -> String {
    pool.pick(&format!("user_state.shopping_{name}"), &format!("user_state_shopping_{name}")).to_string()
}

struct Rig {
    fx: Fx,
    cur: Arc<Mutex<AppService>>,
    d: Dispatcher,
    clock: Clock,
    m: Mock,
}

impl Rig {
    async fn new(coll: &str) -> Option<(Rig, tokio::sync::MutexGuard<'static, ()>)> {
        let guard = DB_LOCK.lock().await;
        let m = Mock::start().await;
        let s = m.settings("/");
        let fx = Fx::with::<&str>(&[], |c: &mut Config| {
            c.shopping.enabled = true;
            c.shopping_destination = s;
        })
        .await?;
        wipe(&fx.svc.pool).await;
        let cur = Arc::new(Mutex::new(fx.service_with(fx.cfg.clone())));
        let c2 = cur.clone();
        let clock = Clock::fixed(Utc::now());
        let d = Dispatcher::new(Arc::new(move || c2.lock().unwrap().clone())).with_clock(clock.clone());
        let r = Rig { fx, cur, d, clock, m };
        let id = r.m.list_id(coll);
        r.svc().shopping_destination_map("default", &MapRequest { remote_list: Some(id), ..Default::default() }).await.expect("map");
        Some((r, guard))
    }

    fn svc(&self) -> AppService {
        self.cur.lock().unwrap().clone()
    }

    fn dest(&self, f: impl FnOnce(&mut DestinationSettings)) {
        let mut cfg = (*self.svc().cfg).clone();
        f(&mut cfg.shopping_destination);
        *self.cur.lock().unwrap() = self.fx.service_with(cfg);
    }

    async fn step(&self) -> StepReport {
        self.d.step().await.expect("a step")
    }

    /// A step that pulls every mapped list.
    async fn pull(&self) -> StepReport {
        self.d.step_with(StepOptions { pull_all: true, ignore_retry: false }).await.expect("a step")
    }

    async fn add(&self, text: &str) {
        self.svc().shopping_items_add("default", &ItemsAdd { text: Some(text.into()), lines: None }, None).await.expect("add");
    }

    async fn detail(&self) -> Value {
        serde_json::to_value(self.svc().shopping_list_detail("default").await.expect("detail")).unwrap()
    }

    async fn line(&self, needle: &str) -> Option<Value> {
        self.detail().await["items"].as_array().unwrap().iter().find(|i| i["food_key"].as_str().unwrap().contains(needle)).cloned()
    }

    async fn tick(&self, name: &str, checked: bool) {
        let req = CheckRequest { items: None, names: Some(vec![name.into()]), checked: Some(checked) };
        self.svc().shopping_check("default", &req, None).await.expect("tick");
    }

    async fn summary(&self) -> Value {
        self.detail().await["list"]["destination"].clone()
    }
}

macro_rules! rig {
    ($coll:expr) => {
        match Rig::new($coll).await {
            Some(r) => r,
            None => {
                eprintln!("TEST_DATABASE_URL not set; skipping");
                return;
            }
        }
    };
}

fn set_status(done: bool) -> impl FnOnce(&mut ical::Component) {
    move |c| {
        let t = ical::todo_of_mut(c).unwrap();
        if done {
            t.set_raw("STATUS", "COMPLETED");
            t.set_raw("COMPLETED", "20261212T100000Z");
        } else {
            t.set_raw("STATUS", "NEEDS-ACTION");
            t.remove("COMPLETED");
        }
    }
}

#[tokio::test]
async fn the_whole_path_through_the_dispatcher() {
    let (r, _g) = rig!("shopping");
    r.add("2 lemons\nmilk\n3 eggs\nbread").await;
    let rep = r.step().await;
    assert_eq!(rep.pushed.len(), 1, "{rep:?}");
    assert_eq!(r.m.tasks("shopping").len(), 4, "{:?}", r.m.tasks("shopping").iter().map(|x| x.1.text("SUMMARY")).collect::<Vec<_>>());
    assert_eq!(r.summary().await["status"], "ok");
    let lemon = r.m.task("shopping", "lemon").unwrap().0;
    let milk = r.m.task("shopping", "milk").unwrap().0;
    let eggs = r.m.task("shopping", "egg").unwrap().0;

    // completed in the phone: ticked in Simmer
    r.m.edit("shopping", &milk, set_status(true));
    r.pull().await;
    let m = r.line("milk").await.unwrap();
    assert_eq!((m["checked"].as_bool(), m["checked_by"].as_str()), (Some(true), Some("sync:caldav")), "{m}");
    // renamed there: the new amount is taken
    r.m.edit("shopping", &lemon, |c| {
        ical::todo_of_mut(c).unwrap().set_text("SUMMARY", "4 lemons");
    });
    r.pull().await;
    assert_eq!(r.line("lemon").await.unwrap()["override_text"], "4 lemons");
    // deleted there: removed here
    r.m.remove("shopping", &eggs);
    r.pull().await;
    assert!(r.line("egg").await.is_none());
    // a new task there: a new line
    r.m.put("shopping", "phone-limes.ics", &simple_task("phone-limes", "2 limes", "NEEDS-ACTION"));
    r.pull().await;
    let lime = r.line("lime").await.expect("the new task is a line");
    assert_eq!(lime["added_by"], "sync:caldav");
    let n = r.m.count("PUT");
    r.step().await;
    assert_eq!(r.m.count("PUT"), n, "nothing taken from there is sent back");

    // the phone adds an alarm and its own properties; Simmer unticks milk; they survive
    r.m.edit("shopping", &milk, |c| {
        let t = ical::todo_of_mut(c).unwrap();
        t.props.push(ical::Property::new("X-APPLE-SORT-ORDER", "99"));
        t.props.push(ical::Property::new("PRIORITY", "5"));
        let mut a = ical::Component::new("VALARM");
        a.props.push(ical::Property::new("ACTION", "DISPLAY"));
        a.props.push(ical::Property::new("TRIGGER", "-PT5M"));
        t.subs.push(a);
    });
    r.pull().await;
    r.tick("milk", false).await;
    r.step().await;
    let (_, t, raw) = r.m.task("shopping", "milk").unwrap();
    assert!(!ical::is_completed(&t), "{raw}");
    assert!(raw.contains("X-APPLE-SORT-ORDER:99") && raw.contains("PRIORITY:5") && raw.contains("BEGIN:VALARM") && raw.contains("TRIGGER:-PT5M"), "{raw}");

    // a conflict: the phone writes between Simmer's read and its write; the next steps settle it
    let id = r.line("bread").await.unwrap()["id"].as_str().unwrap().to_string();
    r.svc().shopping_item_update(&id, &ItemUpdate { amount: Some("2".into()), ..Default::default() }, None).await.unwrap();
    let bread = r.m.task("shopping", "bread").unwrap().0;
    r.m.edit("shopping", &bread, |c| ical::todo_of_mut(c).unwrap().props.push(ical::Property::new("X-PHONE", "seen")));
    let puts = r.m.count("PUT");
    let rep = r.step().await;
    assert!(rep.failed.is_empty(), "{rep:?}");
    assert!(r.m.count("PUT") > puts, "the PUT was tried");
    assert!(!r.m.task("shopping", "bread").unwrap().1.text("SUMMARY").unwrap().contains('2'), "the conflicting write was refused");
    let rep = r.step().await;
    assert!(rep.failed.is_empty() && !rep.pulled.is_empty(), "the dispatcher read it again: {rep:?}");
    let (_, t, raw) = r.m.task("shopping", "bread").unwrap();
    assert!(t.text("SUMMARY").unwrap().contains('2'), "{raw}");
    assert!(raw.contains("X-PHONE:seen"), "{raw}");
    assert_eq!(r.summary().await["status"], "ok");

    // clearing the cart deletes what Simmer made there; an adopted task stays
    r.tick("bread", true).await;
    r.tick("lime", true).await;
    r.step().await;
    assert!(ical::is_completed(&r.m.task("shopping", "bread").unwrap().1));
    r.svc().shopping_clear_checked("default", None).await.unwrap();
    r.step().await;
    assert!(r.m.task("shopping", "bread").is_none(), "{:?}", r.m.tasks("shopping").iter().map(|x| x.1.text("SUMMARY")).collect::<Vec<_>>());
    assert!(r.m.task("shopping", "lime").is_some(), "an item Simmer did not make stays");

    // the cheap checks were used: one full read (the first pull), then sync-collection
    assert_eq!(r.m.count("REPORT calendar-query"), 1);
    assert!(r.m.count("REPORT sync-collection") >= 5);
    // Simmer's own last writes come back once (the token predates them), then nothing is read
    r.clock.advance(chrono::Duration::seconds(61));
    r.step().await;
    let multi = r.m.count("REPORT calendar-multiget");
    let puts = r.m.count("PUT");
    r.clock.advance(chrono::Duration::seconds(61));
    r.step().await;
    assert_eq!(r.m.count("REPORT calendar-multiget"), multi, "nothing changed, nothing read");
    assert_eq!(r.m.count("PUT"), puts, "and nothing written");
}

#[tokio::test]
async fn without_sync_tokens_and_with_expired_ones_the_dispatcher_keeps_up() {
    let (r, _g) = rig!("chores");
    r.add("milk\nbread").await;
    r.step().await;
    assert_eq!(r.m.tasks("chores").len(), 2);
    let milk = r.m.task("chores", "milk").unwrap().0;
    r.m.edit("chores", &milk, set_status(true));
    r.pull().await;
    assert_eq!(r.line("milk").await.unwrap()["checked"], true);
    let q = r.m.count("REPORT calendar-query");
    r.pull().await;
    assert_eq!(r.m.count("REPORT calendar-query"), q, "an unchanged ctag reads nothing");
    assert_eq!(r.m.count("REPORT sync-collection"), 0);

    // another list, with sync tokens the server then forgets
    r.svc().shopping_destination_unmap("default").await.unwrap();
    r.svc().shopping_destination_map("default", &MapRequest { remote_list: Some(r.m.list_id("shopping")), ..Default::default() }).await.unwrap();
    r.step().await;
    assert_eq!(r.m.tasks("shopping").len(), 1, "only the open line goes: {:?}", r.m.tasks("shopping").iter().map(|x| x.1.text("SUMMARY")).collect::<Vec<_>>());
    r.m.expire_tokens("shopping");
    let bread = r.m.task("shopping", "bread").unwrap().0;
    r.m.edit("shopping", &bread, set_status(true));
    let rep = r.pull().await;
    assert!(rep.failed.is_empty(), "{rep:?}");
    assert_eq!(r.line("bread").await.unwrap()["checked"], true);
}

#[tokio::test]
async fn a_wrong_password_is_an_error_that_never_holds_it() {
    let (r, _g) = rig!("shopping");
    r.dest(|s| s.secret = Some("Wrong-Password-xyz".into()));
    r.add("milk").await;
    let rep = r.step().await;
    assert_eq!(rep.failed.len(), 1, "{rep:?}");
    let s = r.summary().await;
    let err = s["last_error"].as_str().unwrap();
    assert!(err.contains("401") || err.contains("refused"), "{err}");
    for p in [PASSWORD, "Wrong-Password-xyz"] {
        assert!(!err.contains(p), "{err}");
        assert!(!format!("{rep:?}").contains(p));
    }
    let stored = testing::strings(&r.fx.svc.pool, &format!("SELECT coalesce(last_error, '') FROM {}", t(&r.fx.svc.pool, "list_destination")), &[]).await;
    assert!(stored.iter().all(|e| !e.contains("Wrong-Password-xyz") && !e.contains(PASSWORD)), "{stored:?}");
    // the right one again: it recovers
    r.dest(|s| s.secret = Some(PASSWORD.into()));
    r.clock.advance(chrono::Duration::seconds(6));
    let rep = r.step().await;
    assert!(rep.failed.is_empty(), "{rep:?}");
    assert!(r.m.task("shopping", "milk").is_some());
}

// ----- a real server (ignored; dev/caldav-live.sh) -------------------------------------------------

fn live(name: &str, default: &str) -> String {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty()).unwrap_or_else(|| default.to_string())
}

/// The whole module against a real server: the Radicale started by `dev/caldav-live.sh`, or
/// the one of `CALDAV_LIVE_URL`, `CALDAV_LIVE_USER`, `CALDAV_LIVE_PASSWORD` (a throwaway
/// one, never a household's).
#[tokio::test]
#[ignore]
async fn live_caldav_server() {
    let url = live("CALDAV_LIVE_URL", "http://simmer-caldav-live:5232/");
    let user = live("CALDAV_LIVE_USER", "simmer");
    let pass = live("CALDAV_LIVE_PASSWORD", "live-check-password");
    let s = DestinationSettings { kind: "caldav".into(), url: url.clone(), user: user.clone(), secret: Some(pass.clone()), ..Default::default() };
    let d = build(&s).unwrap().unwrap();
    let rep = d.test().await.expect("test()");
    println!("test(): {} {:?}\n  {}", rep.product, rep.version, rep.found.join("\n  "));

    let name = format!("Simmer live check {}", &Uuid::new_v4().to_string()[..8]);
    let made = d.create_list(&name).await.expect("create_list");
    println!("made {} at {}", made.name, made.id);
    let lists = d.lists().await.expect("lists");
    assert!(lists.iter().any(|l| l.id == made.id && l.writable), "{lists:?}");
    let list = made.id.clone();

    let mut c = create("Crème fraîche, 200 ml; full-fat");
    c.item.description = Some("For: Tart\nFor: Soup".into());
    c.item.category = Some("Dairy, eggs".into());
    let o = d.push(&list, &Batch { creates: vec![c, create("2 lemons")], ..Default::default() }).await.expect("push");
    let (cream, cream_etag) = done(&o.creates[0]);
    let (lemon, _) = done(&o.creates[1]);
    println!("created {cream} {cream_etag:?} and {lemon}");

    let Pulled::Everything { items, cursor } = d.pull(&list, None).await.expect("pull") else { panic!("everything") };
    println!("pulled {} items, cursor {cursor:?}", items.len());
    assert_eq!(items.len(), 2);
    let it = items.iter().find(|i| i.id == cream).expect("the same id comes back");
    assert_eq!((it.title.as_str(), it.description.as_deref(), &it.etag), ("Crème fraîche, 200 ml; full-fat", Some("For: Tart\nFor: Soup"), &cream_etag));
    let cursor = cursor.expect("a cursor");
    assert!(matches!(d.pull(&list, Some(&cursor)).await.unwrap(), Pulled::Unchanged { .. }));

    // another client: GET, add an alarm and its own property, complete it, PUT with If-Match
    let http = reqwest::Client::new();
    let base = url::Url::parse(&list).unwrap();
    let item_url = base.join(&cream).unwrap();
    let got = http.get(item_url.clone()).basic_auth(&user, Some(&pass)).send().await.unwrap();
    let etag = got.headers().get("etag").unwrap().to_str().unwrap().to_string();
    let text = got.text().await.unwrap();
    let mut cal = ical::parse(text.as_bytes()).unwrap();
    {
        let t = ical::todo_of_mut(&mut cal).unwrap();
        t.set_raw("STATUS", "COMPLETED");
        t.props.push(ical::Property::new("X-OTHER-CLIENT", "kept"));
        let mut a = ical::Component::new("VALARM");
        a.props.push(ical::Property::new("ACTION", "DISPLAY"));
        a.props.push(ical::Property::new("TRIGGER", "-PT10M"));
        a.props.push(ical::Property::new("DESCRIPTION", "buy it"));
        t.subs.push(a);
    }
    let put = http.put(item_url.clone()).basic_auth(&user, Some(&pass)).header("If-Match", &etag).header("Content-Type", "text/calendar").body(cal.to_ics()).send().await.unwrap();
    println!("the other client's PUT: {}", put.status());
    assert!(put.status().is_success());

    let p = d.pull(&list, Some(&cursor)).await.expect("pull after the edit");
    let (changed, cursor) = match p {
        Pulled::Changes { changed, deleted, cursor } => {
            println!("changes: {} changed, {} deleted", changed.len(), deleted.len());
            (changed, cursor)
        }
        Pulled::Everything { items, cursor } => {
            println!("everything again: {} items", items.len());
            (items, cursor)
        }
        Pulled::Unchanged { .. } => panic!("the edit was not seen"),
    };
    let it = changed.iter().find(|i| i.id == cream).expect("the edited task");
    assert!(it.checked);

    // Simmer unticks and retitles it; the other client's alarm and property stay
    let o = d.push(&list, &Batch { updates: vec![Update { item_id: Uuid::new_v4(), remote_id: cream.clone(), etag: it.etag.clone(), item: out("Crème fraîche, 400 ml", false) }], ..Default::default() }).await.unwrap();
    let (_, e2) = done(&o.updates[0]);
    let text = http.get(item_url.clone()).basic_auth(&user, Some(&pass)).send().await.unwrap().text().await.unwrap();
    println!("after Simmer's update:\n{text}");
    assert!(text.contains("X-OTHER-CLIENT:kept") && text.contains("BEGIN:VALARM") && text.contains("TRIGGER:-PT10M"));
    assert!(text.contains("STATUS:NEEDS-ACTION") && text.contains("SUMMARY:Crème fraîche\\, 400 ml"));
    // a stale ETag is a conflict
    let o = d.push(&list, &Batch { updates: vec![Update { item_id: Uuid::new_v4(), remote_id: cream.clone(), etag: it.etag.clone(), item: out("x", true) }], ..Default::default() }).await.unwrap();
    assert_eq!(o.updates[0], ItemResult::Conflict);
    // delete, again, and the pull says it is gone
    let o = d.push(&list, &Batch { deletes: vec![Delete { item_id: None, remote_id: cream.clone(), etag: e2.clone() }], ..Default::default() }).await.unwrap();
    assert!(matches!(o.deletes[0], ItemResult::Done { .. }), "{o:?}");
    let o = d.push(&list, &Batch { deletes: vec![Delete { item_id: None, remote_id: cream.clone(), etag: e2 }], ..Default::default() }).await.unwrap();
    assert_eq!(o.deletes[0], ItemResult::Gone);
    match d.pull(&list, cursor.as_deref()).await.unwrap() {
        Pulled::Changes { deleted, .. } => assert!(deleted.contains(&cream), "{deleted:?}"),
        Pulled::Everything { items, .. } => assert!(!items.iter().any(|i| i.id == cream)),
        Pulled::Unchanged { .. } => panic!("the delete was not seen"),
    }
    // a wrong password
    let bad = DestinationSettings { secret: Some("not-the-password".into()), ..s.clone() };
    let e = build(&bad).unwrap().unwrap().lists().await.unwrap_err();
    println!("wrong password: {:?} {}", e.kind, e.message);
    assert_eq!(e.kind, ErrorKind::Refused);
    assert!(!e.message.contains("not-the-password"));

    // tidy up: the list made here goes
    let del = http.request(reqwest::Method::DELETE, base).basic_auth(&user, Some(&pass)).send().await.unwrap();
    println!("removed the list: {}", del.status());
}
