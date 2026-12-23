//! The CalDAV destination: a Simmer list kept in step with a task list (a calendar collection
//! that holds `VTODO`s) on the household's own CalDAV server, such as Nextcloud (Tasks),
//! Radicale or Baïkal (docs/SHOPPING_LISTS.md section 6, docs/SHOPPING_DESTINATIONS.md
//! "CalDAV").
//!
//! **Simmer is a CalDAV client, not a server.** Phones see the list through that server:
//! Apple Reminders with a CalDAV account for it, Tasks.org or jtx Board with DAVx⁵, Thunderbird.
//! iCloud cannot be a destination: Reminders in iCloud left CalDAV with iOS 13.
//!
//! # Settings
//!
//! * `url`: the server's address (`https://cloud.example.org`), a principal
//!   (`.../principals/users/anna/`), the calendar home (`.../calendars/anna/`) or one task list
//!   (`.../calendars/anna/shopping/`). All lead to the same lists: discovery finds the calendar
//!   home from any of them (below).
//! * `user` and the secret (the password, or an app password, which Nextcloud wants when the
//!   account has two-factor sign-in): sent as HTTP Basic on every request. A user without a
//!   password or a password without a user is a settings error; neither means no sign-in.
//! * The HTTP client is [`super::http_client`]: `tls_ca` is trusted, private addresses are
//!   allowed, and no redirect is followed by the client.
//!
//! # Discovery (RFC 6764 section 6, RFC 4791 section 6, RFC 5397)
//!
//! For `test()`, `lists()` and `create_list()`, never for a push or a pull:
//!
//! 1. An address with no path starts at `/.well-known/caldav`, which servers answer with a
//!    redirect to their CalDAV root (Nextcloud: `/remote.php/dav/`, Baïkal: `/dav.php/`).
//!    When that is not found, the address itself is asked.
//! 2. `PROPFIND` (depth 0) of the address for `current-user-principal`, `calendar-home-set`
//!    and the properties of a collection. A redirect is followed by Simmer itself, at most 5
//!    times, and only to the server of the address (see "The server" below): the password is
//!    never sent to another server. A redirect elsewhere is an error naming where it pointed.
//! 3. When the address is not the principal, `PROPFIND` of `current-user-principal` for its
//!    `calendar-home-set`. An address that is a plain collection without either is taken as
//!    the calendar home itself.
//! 4. `PROPFIND` (depth 1) of the home: each member with `resourcetype`, `displayname`,
//!    `supported-calendar-component-set`, `current-user-privilege-set`, `getctag` and
//!    `sync-token`. The lists offered are the calendars (`resourcetype` has `C:calendar`) that
//!    accept `VTODO` (or do not say which components they take: RFC 4791 5.2.3, then any).
//!    A list is writable when the privileges include `all`, `write`, or `write-content` with
//!    `bind`, or when the server does not report privileges (RFC 3744). A collection given as
//!    the address is offered even when it is not under the home found.
//!
//! A list's id is the collection's full URL; an item's id is its path (the `href`). Both are
//! kept in one spelling ([`canon_path`]): servers write `@` as `%40` or not, and a path read back
//! must equal the one stored.
//!
//! # Pull (RFC 6578, RFC 4791 section 7)
//!
//! The cursor says which cheap check the collection has:
//!
//! * `sync:<token>`: a `sync-collection` REPORT (depth 0, sync-level 1) with the token. Members
//!   with status 404 are deleted; the others changed, and their data is read with one
//!   `calendar-multiget` per 100. No member: [`Pulled::Unchanged`] with the new token. A token
//!   the server no longer knows (the `DAV:valid-sync-token` precondition, or a server that
//!   stopped offering the report) falls back to a full read.
//! * `ctag:<ctag>` or no cursor: `PROPFIND` (depth 0) of `getctag` and `sync-token`. A collection
//!   with a sync-token is read in full and gets a `sync:` cursor (the token is read before the
//!   items, so a change in between is seen again next time). Else an unchanged ctag is
//!   `Unchanged`, a changed one a full read with a `ctag:` cursor, and a collection with
//!   neither is read in full every time.
//! * A full read is one `calendar-query` REPORT (depth 1) for `VTODO`s with `getetag` and
//!   `calendar-data`: [`Pulled::Everything`].
//!
//! # An item
//!
//! One resource holds one `VTODO`. A resource with several, or a recurring one (`RRULE`,
//! `RDATE`, `RECURRENCE-ID`), is not a shopping item: it is never taken in, and an item Simmer
//! linked that became one counts as deleted there (it is left out of a full read and listed as
//! deleted by a changes read).
//!
//! | Simmer | VTODO |
//! |---|---|
//! | title | `SUMMARY` |
//! | ticked | `STATUS:COMPLETED` (read: or no `STATUS` and a `COMPLETED` time); ticking also sets `COMPLETED` (now, UTC) and `PERCENT-COMPLETE:100`, unticking sets `STATUS:NEEDS-ACTION` and removes both |
//! | description | `DESCRIPTION`, when Simmer has one (none leaves the task's own) |
//! | aisle | `CATEGORIES`, one category, when Simmer has one (none leaves the task's own) |
//! | | `UID`: a new UUID; `DTSTAMP`, `CREATED`, `LAST-MODIFIED`; `PRODID` names Simmer |
//!
//! # Push
//!
//! * **Create**: `PUT <collection>/<uid>.ics` with `If-None-Match: *` (never overwrites).
//! * **Update**: `GET` the resource, change only the properties above in its VTODO (every other
//!   property and component stays: alarms, `DUE`, `PRIORITY`, `X-APPLE-SORT-ORDER`, Nextcloud's
//!   `X-` fields), and `PUT` it with `If-Match: <the ETag Simmer last saw>`. 412 is
//!   [`ItemResult::Conflict`]: it changed there, and the dispatcher reads it and compares
//!   again. A task that already carries what Simmer wants is not written.
//! * **Delete**: `DELETE` with `If-Match`; 404 or 410 is [`ItemResult::Gone`], 412 `Conflict`,
//!   unless the resource is not there at all: `If-Match` fails on a missing resource too, and
//!   Nextcloud answers 412 for it, so a 412 is followed by a `PROPFIND` and a 404 then is `Gone`.
//! * The new ETag comes from the `ETag` header, or from a `PROPFIND` when the server sent none
//!   (sabre/dav, so Nextcloud and Baïkal, omits it when it changed the data while storing it).
//! * The first request of a batch that finds the server unreachable or refusing the password
//!   fails the batch. Later in a batch, the item fails and, when unreachable, so does the rest,
//!   while what was done is answered as done.
//!
//! # The server
//!
//! Every request goes to the server of `url`: the same scheme, host and port (the default port
//! of the scheme counts as given), or, from `http://` on its default port, `https://` on its
//! default port of the same host. [`CalDav::request`] checks this for every address it is
//! given, because many come from the server's answers (redirects, principal and home, the
//! hrefs of lists and items, list and item ids stored from earlier answers), and `Url::join`
//! turns an href such as `//other.example.org/x.ics` into an address on another host. An
//! address elsewhere is never asked and is a `remote` error; a pull whose answer names an item
//! elsewhere fails, so no such id is ever stored.
//!
//! An answer is read up to [`super::MAX_ANSWER`] (8 MiB; a list that large cannot sync), an
//! error answer up to [`super::MAX_ERROR_ANSWER`] (the rest is not read).
//!
//! # Errors
//!
//! 401 and 403 are `refused`; no answer is `unreachable`; other statuses are `remote` with the
//! status and a short excerpt of the body (tags and control characters removed, one line).
//! The password is never in a message: it travels in a header only, and an excerpt that held
//! it would have it cut out.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use reqwest::header::HeaderMap;
use reqwest::{Method, StatusCode};
use url::Url;
use uuid::Uuid;

use super::{
    http_client, one_line, read_answer, read_error_answer, status_error, transport_error, Batch, BoxFut, Capabilities, Destination, DestinationSettings, DestinationType, ErrorKind, ItemOut, ItemResult, Pulled, PushOutcome,
    RemoteItem, RemoteList, SyncError, TestReport,
};

pub mod ical;
pub mod xml;

use xml::{CALDAV, CS, DAV};

/// How long one request may take.
pub const TIMEOUT: Duration = Duration::from_secs(30);
/// Redirects followed during discovery.
const MAX_REDIRECTS: usize = 5;
/// Resources asked for in one `calendar-multiget`.
const MULTIGET: usize = 100;
/// Who answers, in error messages.
const WHAT: &str = "the CalDAV server";

pub static TYPE: DestinationType = DestinationType { name: "caldav", title: "CalDAV tasks", needs_url: true, build };

fn build(s: &DestinationSettings) -> Result<Arc<dyn Destination>, String> {
    let base = Url::parse(s.url.trim()).map_err(|e| format!("the CalDAV address {:?} is not an address: {e}", s.url))?;
    let client = http_client(s, TIMEOUT)?;
    Ok(Arc::new(CalDav { base, user: s.user.trim().to_string(), secret: s.secret.clone(), client, answer_limit: s.answer_limit }))
}

/// The CalDAV destination of the settings.
pub struct CalDav {
    base: Url,
    user: String,
    secret: Option<String>,
    client: reqwest::Client,
    /// The largest answer read ([`super::MAX_ANSWER`]).
    answer_limit: usize,
}

const XML_CT: &str = "application/xml; charset=utf-8";
const ICS_CT: &str = "text/calendar; charset=utf-8";

const PROPFIND_ALL: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<D:propfind xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav" xmlns:CS="http://calendarserver.org/ns/"><D:prop><D:current-user-principal/><C:calendar-home-set/><D:resourcetype/><D:displayname/><C:supported-calendar-component-set/><D:current-user-privilege-set/><CS:getctag/><D:sync-token/></D:prop></D:propfind>"#;

const PROPFIND_HOME: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<D:propfind xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav"><D:prop><C:calendar-home-set/></D:prop></D:propfind>"#;

const PROPFIND_TAGS: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<D:propfind xmlns:D="DAV:" xmlns:CS="http://calendarserver.org/ns/"><D:prop><CS:getctag/><D:sync-token/></D:prop></D:propfind>"#;

const PROPFIND_ETAG: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<D:propfind xmlns:D="DAV:"><D:prop><D:getetag/></D:prop></D:propfind>"#;

const CALENDAR_QUERY: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<C:calendar-query xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav"><D:prop><D:getetag/><C:calendar-data/></D:prop><C:filter><C:comp-filter name="VCALENDAR"><C:comp-filter name="VTODO"/></C:comp-filter></C:filter></C:calendar-query>"#;

fn sync_collection(token: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<D:sync-collection xmlns:D="DAV:"><D:sync-token>{}</D:sync-token><D:sync-level>1</D:sync-level><D:prop><D:getetag/></D:prop></D:sync-collection>"#,
        xml::escape(token)
    )
}

fn multiget(hrefs: &[String]) -> String {
    let mut s = String::from(r#"<?xml version="1.0" encoding="utf-8"?>
<C:calendar-multiget xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav"><D:prop><D:getetag/><C:calendar-data/></D:prop>"#);
    for h in hrefs {
        s.push_str(&format!("<D:href>{}</D:href>", xml::escape(h)));
    }
    s.push_str("</C:calendar-multiget>");
    s
}

fn mkcalendar(name: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<C:mkcalendar xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav"><D:set><D:prop><D:displayname>{}</D:displayname><C:supported-calendar-component-set><C:comp name="VTODO"/></C:supported-calendar-component-set></D:prop></D:set></C:mkcalendar>"#,
        xml::escape(name)
    )
}

// ----- paths and addresses ---------------------------------------------------------------------

fn keep_in_path(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:@/".contains(&b)
}

/// A path in one spelling: percent escapes decoded (except `%2F`, which is not a `/`) and
/// everything outside RFC 3986's path characters encoded again, upper case.
pub fn canon_path(p: &str) -> String {
    let b = p.as_bytes();
    let mut raw: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    // bytes from an escape that must stay escaped are marked by keeping the escape itself
    let mut out = String::with_capacity(b.len() + 8);
    let flush = |raw: &mut Vec<u8>, out: &mut String| {
        for &x in raw.iter() {
            if keep_in_path(x) {
                out.push(x as char);
            } else {
                out.push_str(&format!("%{x:02X}"));
            }
        }
        raw.clear();
    };
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                let x = h * 16 + l;
                if x == b'/' {
                    flush(&mut raw, &mut out);
                    out.push_str("%2F");
                } else {
                    raw.push(x);
                }
                i += 3;
                continue;
            }
        }
        raw.push(b[i]);
        i += 1;
    }
    flush(&mut raw, &mut out);
    out
}

/// The URL with its path in one spelling, no query, no fragment, no user.
fn canon(u: &Url) -> Url {
    let mut v = u.clone();
    v.set_path(&canon_path(u.path()));
    v.set_query(None);
    v.set_fragment(None);
    let _ = v.set_username("");
    let _ = v.set_password(None);
    v
}

/// The same collection or resource (the trailing slash does not count).
fn same_url(a: &Url, b: &Url) -> bool {
    a.host_str() == b.host_str() && a.port_or_known_default() == b.port_or_known_default() && canon_path(a.path()).trim_end_matches('/') == canon_path(b.path()).trim_end_matches('/')
}

/// `to` may be asked with the password meant for the server of `base`: the same scheme, host
/// and port, or the step from `http://` up to `https://` on the same host with both on their
/// default ports (a server that sends plain http on to https). Never down to http, never
/// another port: another port of the same host can be another program.
fn same_server(base: &Url, to: &Url) -> bool {
    if base.host_str().is_none() || base.host_str() != to.host_str() || !matches!(to.scheme(), "http" | "https") {
        return false;
    }
    if base.scheme() == to.scheme() {
        return base.port_or_known_default() == to.port_or_known_default();
    }
    base.scheme() == "http" && to.scheme() == "https" && base.port().is_none() && to.port().is_none()
}

/// The same scheme, host and port.
fn same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme() && a.host_str() == b.host_str() && a.port_or_known_default() == b.port_or_known_default()
}

/// The message of an address on another server, which is never asked. Fixed: the address
/// came from the answer, and the message is shown to people who can read the list.
const ELSEWHERE: &str = "the CalDAV server named an address on another server; it was not used";
/// The same, for an item.
const ITEM_ELSEWHERE: &str = "the CalDAV server named an item on another server; it was not used";

fn origin(u: &Url) -> String {
    u.origin().ascii_serialization()
}

/// A 401 that offers Digest and not Basic (Baïkal's default).
fn digest_only(headers: &HeaderMap) -> bool {
    let schemes: Vec<String> = headers.get_all("www-authenticate").iter().filter_map(|v| v.to_str().ok()).map(|v| v.trim().to_ascii_lowercase()).collect();
    schemes.iter().any(|v| v.starts_with("digest")) && !schemes.iter().any(|v| v.starts_with("basic"))
}

/// A short piece of an answer's body for a message: tags removed, spaces collapsed, the
/// password cut out.
fn excerpt(body: &str, secret: Option<&str>) -> String {
    let mut text = String::new();
    let mut in_tag = false;
    for c in body.chars() {
        match c {
            '<' => {
                in_tag = true;
                text.push(' ');
            }
            '>' => in_tag = false,
            c if !in_tag => text.push(c),
            _ => {}
        }
    }
    let mut t = one_line(&text, usize::MAX);
    if let Some(s) = secret.filter(|s| s.len() >= 3) {
        t = t.replace(s, "…");
    }
    one_line(&t, 160)
}

// ----- one answer --------------------------------------------------------------------------------

struct Resp {
    status: StatusCode,
    headers: HeaderMap,
    body: Vec<u8>,
    /// The address that answered.
    url: Url,
}

impl Resp {
    fn header(&self, name: &str) -> Option<String> {
        self.headers.get(name).and_then(|v| v.to_str().ok()).map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
    }

    fn etag(&self) -> Option<String> {
        self.header("etag")
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    fn multistatus(&self) -> Result<xml::Multistatus, SyncError> {
        xml::multistatus(&self.text()).map_err(|e| SyncError::remote(format!("{WHAT} answered {} with XML Simmer cannot read: {}", self.url.path(), one_line(&e, 160))))
    }

    fn conditions(&self) -> Vec<String> {
        xml::error_conditions(&self.text())
    }
}

/// A collection found by discovery.
#[derive(Debug, Clone)]
struct Coll {
    url: Url,
    name: String,
    calendar: bool,
    todo: bool,
    writable: bool,
    ctag: Option<String>,
    sync_token: Option<String>,
}

fn coll_of(at: &Url, r: &xml::Response) -> Option<Coll> {
    let url = canon(&at.join(&r.href).ok()?);
    let rt = r.prop(DAV, "resourcetype");
    let calendar = rt.is_some_and(|t| t.child(CALDAV, "calendar").is_some());
    let todo = match r.prop(CALDAV, "supported-calendar-component-set") {
        Some(set) => set.all(CALDAV, "comp").any(|c| c.attr("name").is_some_and(|n| n.eq_ignore_ascii_case("VTODO"))),
        None => true,
    };
    let writable = match r.prop(DAV, "current-user-privilege-set") {
        Some(set) => {
            let names: Vec<&str> = set.all(DAV, "privilege").flat_map(|p| p.children.iter().filter(|c| c.ns == DAV).map(|c| c.name.as_str())).collect();
            names.contains(&"all") || names.contains(&"write") || (names.contains(&"write-content") && names.contains(&"bind"))
        }
        None => true,
    };
    let last = url.path().trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string();
    let name = r.text(DAV, "displayname").unwrap_or_else(|| percent_decode(&last));
    Some(Coll { url, name, calendar, todo, writable, ctag: r.text(CS, "getctag"), sync_token: r.text(DAV, "sync-token") })
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = ((b[i + 1] as char).to_digit(16), (b[i + 2] as char).to_digit(16)) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// What discovery found.
struct Found {
    /// The address that answered the first PROPFIND (after redirects).
    start: Url,
    principal: Option<Url>,
    home: Option<Url>,
    /// Every collection of the home (and the one given as the address).
    colls: Vec<Coll>,
    /// The headers of the first answer.
    headers: HeaderMap,
}

impl Found {
    fn task_lists(&self) -> impl Iterator<Item = &Coll> {
        self.colls.iter().filter(|c| c.calendar && c.todo)
    }
}

/// The product and version, from the `Server` and `DAV` headers and the paths.
fn product(headers: &HeaderMap, path: &str) -> (String, Option<String>) {
    let h = |n: &str| headers.get(n).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let server = h("server");
    let dav = h("dav").to_ascii_lowercase();
    let after_slash = |s: &str, name: &str| {
        let lower = s.to_ascii_lowercase();
        lower.find(&format!("{name}/")).map(|i| s[i + name.len() + 1..].split_whitespace().next().unwrap_or("").to_string()).filter(|v| !v.is_empty())
    };
    // Radicale on its own runs in Python's WSGI server and names only that
    if server.to_ascii_lowercase().contains("radicale") || server.starts_with("WSGIServer") {
        return ("Radicale".into(), after_slash(&server, "radicale"));
    }
    if dav.contains("nextcloud") || dav.contains("nc-calendar") || path.contains("/remote.php/") {
        return ("Nextcloud".into(), None);
    }
    if path.contains("/dav.php") || path.contains("/cal.php") {
        return ("Baïkal".into(), None);
    }
    let sabre = h("x-sabre-version");
    if !sabre.is_empty() {
        return ("a sabre/dav server".into(), Some(sabre));
    }
    if !server.is_empty() {
        let mut parts = server.split_whitespace().next().unwrap_or("").splitn(2, '/');
        let name = parts.next().unwrap_or("").to_string();
        return (name, parts.next().map(str::to_string));
    }
    ("a CalDAV server".into(), None)
}

impl CalDav {
    fn credentials(&self) -> Result<Option<(&str, &str)>, SyncError> {
        let secret = self.secret.as_deref().filter(|s| !s.is_empty());
        match (self.user.is_empty(), secret) {
            (true, None) => Ok(None),
            (false, Some(p)) => Ok(Some((&self.user, p))),
            (false, None) => Err(SyncError::settings("the CalDAV destination has a user but no password; set shopping.destination.secret (the password or an app password)")),
            (true, Some(_)) => Err(SyncError::settings("the CalDAV destination has a password but no user; set shopping.destination.user")),
        }
    }

    /// `url` is on the server of the settings ([`same_server`]).
    fn on_server(&self, url: &Url) -> bool {
        same_server(&self.base, url)
    }

    /// One request to an address of this server. Every request goes through here, so this is
    /// where an address on another server is refused: the password goes with every request.
    async fn request(&self, method: &str, url: &Url, depth: Option<&str>, headers: &[(&str, String)], body: Option<(&str, String)>) -> Result<Resp, SyncError> {
        if !self.on_server(url) {
            return Err(SyncError::remote(ELSEWHERE));
        }
        let creds = self.credentials()?;
        let m = Method::from_bytes(method.as_bytes()).map_err(|_| SyncError::remote(format!("bad method {method}")))?;
        let mut rb = self.client.request(m, url.clone());
        if let Some((u, p)) = creds {
            rb = rb.basic_auth(u, Some(p));
        }
        if let Some(d) = depth {
            rb = rb.header("Depth", d);
        }
        for (k, v) in headers {
            rb = rb.header(*k, v);
        }
        if let Some((ct, b)) = body {
            rb = rb.header(reqwest::header::CONTENT_TYPE, ct).body(b);
        }
        let resp = rb.send().await.map_err(|e| transport_error(WHAT, &e))?;
        let status = resp.status();
        let headers = resp.headers().clone();
        let body = if status.is_success() { read_answer(WHAT, resp, self.answer_limit).await? } else { read_error_answer(resp, self.answer_limit).await };
        Ok(Resp { status, headers, body, url: url.clone() })
    }

    /// A request that follows redirects on the same server (discovery only).
    async fn follow(&self, method: &str, mut url: Url, depth: &str, body: &str) -> Result<Resp, SyncError> {
        for _ in 0..=MAX_REDIRECTS {
            let r = self.request(method, &url, Some(depth), &[], Some((XML_CT, body.to_string()))).await?;
            if !r.status.is_redirection() {
                return Ok(r);
            }
            let Some(next) = r.header("location").and_then(|l| url.join(&l).ok()) else {
                return Err(status_error(WHAT, r.status, None));
            };
            if !self.on_server(&next) {
                return Err(SyncError::refused(format!(
                    "{WHAT} sent {} on to another server, {}; Simmer sends the password only to the address it was given, so set that address instead",
                    url.path(),
                    origin(&next)
                )));
            }
            url = canon(&next);
        }
        Err(SyncError::remote(format!("{WHAT} redirected more than {MAX_REDIRECTS} times")))
    }

    /// The error of an answer that was not what was asked for.
    fn fail(&self, what: &str, r: &Resp) -> SyncError {
        let s = r.status;
        if s == StatusCode::UNAUTHORIZED && digest_only(&r.headers) {
            return SyncError::refused(format!(
                "{what} asks for Digest sign-in (401), which Simmer does not do; switch the server to Basic sign-in over https (Baïkal: Administration, Settings, WebDAV authentication type)"
            ));
        }
        if s.is_redirection() || s == StatusCode::UNAUTHORIZED {
            return status_error(what, s, r.header("location").as_deref());
        }
        let conditions = r.conditions();
        if s == StatusCode::FORBIDDEN {
            if conditions.is_empty() {
                return status_error(what, s, None);
            }
            return SyncError::refused(format!("{what} refused the request ({s}): {}", conditions.join(", ")));
        }
        let ex = if conditions.is_empty() { excerpt(&r.text(), self.secret.as_deref()) } else { conditions.join(", ") };
        let ex = if ex.is_empty() { String::new() } else { format!(": {ex}") };
        SyncError::remote(format!("{what} failed ({s}){ex}"))
    }

    fn check(&self, what: &str, r: Resp) -> Result<Resp, SyncError> {
        if r.status.is_success() { Ok(r) } else { Err(self.fail(what, &r)) }
    }

    /// A list id back into its URL; only on this server.
    fn list_url(&self, id: &str) -> Result<Url, SyncError> {
        let mut u = Url::parse(id).map_err(|_| SyncError::settings(format!("{id:?} is not the address of a CalDAV list; map the list again")))?;
        if !self.on_server(&u) {
            return Err(SyncError::settings(format!("the list {id} is not on the server of shopping.destination.url; map the list again")));
        }
        if !u.path().ends_with('/') {
            let p = format!("{}/", u.path());
            u.set_path(&p);
        }
        Ok(u)
    }

    /// The URL of an item (its path) in a list. Only on the list's server: an id read from an
    /// answer (or stored from one by an older Simmer) such as `//other.example.org/x.ics` or a
    /// whole address would otherwise send the password elsewhere.
    fn item_url(list: &Url, id: &str) -> Result<Url, SyncError> {
        let u = list.join(id).map_err(|_| SyncError::remote(format!("{WHAT} named an item whose path Simmer cannot read")))?;
        if !same_origin(&u, list) {
            return Err(SyncError::remote(ITEM_ELSEWHERE));
        }
        Ok(u)
    }

    /// The id of an item from an href of a list's answer: its path, which must lead back to an
    /// address on the list's server ([`CalDav::item_url`]); `None` for the list itself.
    fn href_id(list: &Url, href: &str) -> Result<Option<String>, SyncError> {
        let u = list.join(href).map_err(|_| SyncError::remote(format!("{WHAT} named an item whose path Simmer cannot read")))?;
        if !same_origin(&u, list) {
            return Err(SyncError::remote(ITEM_ELSEWHERE));
        }
        if same_url(&u, list) {
            return Ok(None);
        }
        let id = canon_path(u.path());
        // a path such as `//other.example.org/x.ics` is on this server, but joined to the list
        // again it names another one
        Self::item_url(list, &id)?;
        Ok(Some(id))
    }

    // ----- discovery ---------------------------------------------------------------------------

    async fn discover(&self) -> Result<Found, SyncError> {
        let base = canon(&self.base);
        let mut first: Option<Resp> = None;
        if matches!(base.path(), "" | "/") {
            let wk = base.join("/.well-known/caldav").expect("a path");
            let r = self.follow("PROPFIND", wk, "0", PROPFIND_ALL).await?;
            match r.status.as_u16() {
                207 => first = Some(r),
                401 => return Err(self.fail(WHAT, &r)),
                // no well-known address: ask the address itself
                _ => {}
            }
        }
        let r = match first {
            Some(r) => r,
            None => self.follow("PROPFIND", base.clone(), "0", PROPFIND_ALL).await?,
        };
        if r.status.as_u16() != 207 {
            if r.status == StatusCode::NOT_FOUND || r.status == StatusCode::METHOD_NOT_ALLOWED {
                return Err(SyncError::remote(format!("{} is not a CalDAV address ({}); give the server's CalDAV address, a calendar home or a task list", r.url, r.status)));
            }
            return Err(self.fail(WHAT, &r));
        }
        let start = r.url.clone();
        let headers = r.headers.clone();
        let ms = r.multistatus()?;
        let me = ms.responses.iter().find(|x| start.join(&x.href).is_ok_and(|u| same_url(&u, &start))).or(ms.responses.first());
        let on_server = |u: Url| self.on_server(&u).then(|| canon(&u));
        let href_of = |x: &xml::Response, ns: &str, name: &str| x.prop(ns, name).and_then(|p| p.href()).and_then(|h| start.join(&h).ok()).and_then(on_server);
        let principal = me.and_then(|x| href_of(x, DAV, "current-user-principal"));
        let mut home = me.and_then(|x| href_of(x, CALDAV, "calendar-home-set"));
        let start_coll = me.and_then(|x| coll_of(&start, x)).filter(|c| c.calendar && self.on_server(&c.url));
        if home.is_none() {
            if let Some(p) = principal.as_ref().filter(|p| !same_url(p, &start)) {
                let r = self.check(WHAT, self.follow("PROPFIND", p.clone(), "0", PROPFIND_HOME).await?)?;
                let at = r.url.clone();
                let ms = r.multistatus()?;
                home = ms.responses.iter().find_map(|x| x.prop(CALDAV, "calendar-home-set").and_then(|p| p.href())).and_then(|h| at.join(&h).ok()).and_then(|u| self.on_server(&u).then(|| canon(&u)));
            }
        }
        if home.is_none() && start_coll.is_none() {
            // a plain collection: perhaps the home itself
            home = Some(canon(&start));
        }
        let mut colls: Vec<Coll> = vec![];
        if let Some(h) = &home {
            let r = self.check(WHAT, self.follow("PROPFIND", h.clone(), "1", PROPFIND_ALL).await?)?;
            let at = r.url.clone();
            for x in &r.multistatus()?.responses {
                if let Some(c) = coll_of(&at, x) {
                    if !same_url(&c.url, h) && self.on_server(&c.url) {
                        colls.push(c);
                    }
                }
            }
        }
        if let Some(sc) = start_coll {
            if !colls.iter().any(|c| same_url(&c.url, &sc.url)) {
                colls.push(sc);
            }
        }
        Ok(Found { start, principal, home, colls, headers })
    }

    // ----- reading -----------------------------------------------------------------------------

    /// An item from a resource's data; `None` when it is not a simple task.
    fn item_of(href: &str, etag: Option<String>, data: &[u8]) -> Option<RemoteItem> {
        let cal = ical::parse(data).ok()?;
        let t = ical::todo_of(&cal).ok()?;
        Some(RemoteItem {
            id: canon_path(href),
            title: t.text("SUMMARY").unwrap_or_default(),
            checked: ical::is_completed(t),
            description: t.text("DESCRIPTION").filter(|d| !d.is_empty()),
            etag,
        })
    }

    /// The items of a REPORT answer, and the hrefs that are gone or not simple tasks. An href
    /// on another server fails the whole answer ([`CalDav::href_id`]).
    fn items_of(list: &Url, ms: &xml::Multistatus) -> Result<(Vec<RemoteItem>, Vec<String>), SyncError> {
        let mut items = vec![];
        let mut gone = vec![];
        for r in &ms.responses {
            let Some(href) = Self::href_id(list, &r.href)? else { continue };
            if r.status.is_some_and(|s| s == 404 || s == 410) {
                gone.push(href);
                continue;
            }
            let Some(data) = r.prop(CALDAV, "calendar-data") else { continue };
            match Self::item_of(&href, r.text(DAV, "getetag"), data.text.as_bytes()) {
                Some(i) => items.push(i),
                None => gone.push(href),
            }
        }
        Ok((items, gone))
    }

    async fn read_all(&self, list: &Url) -> Result<Vec<RemoteItem>, SyncError> {
        let r = self.check(WHAT, self.request("REPORT", list, Some("1"), &[], Some((XML_CT, CALENDAR_QUERY.into()))).await?)?;
        Ok(Self::items_of(list, &r.multistatus()?)?.0)
    }

    async fn read_some(&self, list: &Url, hrefs: &[String]) -> Result<(Vec<RemoteItem>, Vec<String>), SyncError> {
        let mut items = vec![];
        let mut gone = vec![];
        for chunk in hrefs.chunks(MULTIGET) {
            let r = self.check(WHAT, self.request("REPORT", list, Some("1"), &[], Some((XML_CT, multiget(chunk)))).await?)?;
            let (i, g) = Self::items_of(list, &r.multistatus()?)?;
            items.extend(i);
            gone.extend(g);
        }
        // asked for and not answered: gone
        for h in hrefs {
            let c = canon_path(h);
            if !items.iter().any(|i| i.id == c) && !gone.contains(&c) {
                gone.push(c);
            }
        }
        Ok((items, gone))
    }

    /// The collection's ctag and sync-token.
    async fn tags(&self, list: &Url) -> Result<(Option<String>, Option<String>), SyncError> {
        let r = self.check(WHAT, self.request("PROPFIND", list, Some("0"), &[], Some((XML_CT, PROPFIND_TAGS.into()))).await?)?;
        let ms = r.multistatus()?;
        let me = ms.responses.iter().find(|x| list.join(&x.href).is_ok_and(|u| same_url(&u, list))).or(ms.responses.first());
        Ok((me.and_then(|x| x.text(CS, "getctag")), me.and_then(|x| x.text(DAV, "sync-token"))))
    }

    /// The changes since a sync-token; `None` when the token is no longer good.
    async fn changes(&self, list: &Url, token: &str) -> Result<Option<Pulled>, SyncError> {
        let r = self.request("REPORT", list, Some("0"), &[], Some((XML_CT, sync_collection(token)))).await?;
        if !r.status.is_success() {
            let conds = r.conditions();
            let expired = conds.iter().any(|c| c == "valid-sync-token") || matches!(r.status.as_u16(), 405 | 501) || (r.status.as_u16() == 400 && r.text().contains("sync"));
            if expired {
                return Ok(None);
            }
            return Err(self.fail(WHAT, &r));
        }
        let ms = r.multistatus()?;
        let cursor = ms.sync_token.clone().map(|t| format!("sync:{t}"));
        let mut changed: Vec<String> = vec![];
        let mut deleted: Vec<String> = vec![];
        for x in &ms.responses {
            let Some(href) = Self::href_id(list, &x.href)? else { continue };
            if x.status.is_some_and(|s| s == 404 || s == 410) {
                deleted.push(href);
            } else {
                changed.push(href);
            }
        }
        if changed.is_empty() && deleted.is_empty() {
            return Ok(Some(Pulled::Unchanged { cursor }));
        }
        let (items, gone) = self.read_some(list, &changed).await?;
        deleted.extend(gone);
        Ok(Some(Pulled::Changes { changed: items, deleted, cursor }))
    }

    async fn pull_list(&self, list: &Url, cursor: Option<&str>) -> Result<Pulled, SyncError> {
        if let Some(token) = cursor.and_then(|c| c.strip_prefix("sync:")) {
            if let Some(p) = self.changes(list, token).await? {
                return Ok(p);
            }
        }
        let (ctag, token) = self.tags(list).await?;
        if let Some(t) = token {
            let items = self.read_all(list).await?;
            return Ok(Pulled::Everything { items, cursor: Some(format!("sync:{t}")) });
        }
        if let Some(c) = ctag {
            let cur = format!("ctag:{c}");
            if cursor == Some(cur.as_str()) {
                return Ok(Pulled::Unchanged { cursor: Some(cur) });
            }
            let items = self.read_all(list).await?;
            return Ok(Pulled::Everything { items, cursor: Some(cur) });
        }
        Ok(Pulled::Everything { items: self.read_all(list).await?, cursor: None })
    }

    // ----- writing -----------------------------------------------------------------------------

    /// The ETag of a resource whose write answered none.
    async fn etag_of(&self, url: &Url) -> Option<String> {
        let r = self.request("PROPFIND", url, Some("0"), &[], Some((XML_CT, PROPFIND_ETAG.into()))).await.ok()?;
        if r.status.as_u16() != 207 {
            return r.etag();
        }
        r.multistatus().ok()?.responses.iter().find_map(|x| x.text(DAV, "getetag"))
    }

    /// The resource is there (a `PROPFIND` of it does not answer 404 or 410).
    async fn exists(&self, url: &Url) -> Result<bool, SyncError> {
        let r = self.request("PROPFIND", url, Some("0"), &[], Some((XML_CT, PROPFIND_ETAG.into()))).await?;
        Ok(!matches!(r.status.as_u16(), 404 | 410))
    }

    fn fields(item: &ItemOut) -> ical::Fields<'_> {
        ical::Fields { summary: &item.title, completed: item.checked, description: item.description.as_deref(), category: item.category.as_deref() }
    }

    async fn create(&self, list: &Url, item: &ItemOut) -> Result<ItemResult, SyncError> {
        let uid = Uuid::new_v4().to_string();
        let url = Self::item_url(list, &format!("{uid}.ics"))?;
        let body = ical::new_object(&uid, &Self::fields(item), Utc::now()).to_ics();
        let r = self.request("PUT", &url, None, &[("If-None-Match", "*".into())], Some((ICS_CT, body))).await?;
        if !r.status.is_success() {
            return Err(self.fail(WHAT, &r));
        }
        let etag = match r.etag() {
            Some(e) => Some(e),
            None => self.etag_of(&url).await,
        };
        Ok(ItemResult::Done { remote_id: canon_path(url.path()), etag })
    }

    async fn update(&self, list: &Url, remote_id: &str, etag: Option<&str>, item: &ItemOut) -> Result<ItemResult, SyncError> {
        let url = Self::item_url(list, remote_id)?;
        let got = self.request("GET", &url, None, &[], None).await?;
        if matches!(got.status.as_u16(), 404 | 410) {
            return Ok(ItemResult::Gone);
        }
        let got = self.check(WHAT, got)?;
        let now_etag = got.etag();
        let Ok(mut cal) = ical::parse(&got.body) else {
            return Ok(ItemResult::Failed(format!("{} is not iCalendar data", url.path())));
        };
        let Ok(todo) = ical::todo_of_mut(&mut cal) else {
            // no longer a simple task: a pull counts it as deleted there
            return Ok(ItemResult::Conflict);
        };
        if !ical::apply(todo, &Self::fields(item), Utc::now()) {
            return Ok(ItemResult::Done { remote_id: remote_id.to_string(), etag: now_etag });
        }
        let mut headers = vec![];
        if let Some(e) = etag.map(str::to_string).or(now_etag) {
            headers.push(("If-Match", e));
        }
        let r = self.request("PUT", &url, None, &headers, Some((ICS_CT, cal.to_ics()))).await?;
        match r.status.as_u16() {
            412 => return Ok(ItemResult::Conflict),
            404 | 410 => return Ok(ItemResult::Gone),
            _ if !r.status.is_success() => return Err(self.fail(WHAT, &r)),
            _ => {}
        }
        let etag = match r.etag() {
            Some(e) => Some(e),
            None => self.etag_of(&url).await,
        };
        Ok(ItemResult::Done { remote_id: remote_id.to_string(), etag })
    }

    async fn delete(&self, list: &Url, remote_id: &str, etag: Option<&str>) -> Result<ItemResult, SyncError> {
        let url = Self::item_url(list, remote_id)?;
        let headers: Vec<(&str, String)> = etag.map(|e| vec![("If-Match", e.to_string())]).unwrap_or_default();
        let r = self.request("DELETE", &url, None, &headers, None).await?;
        match r.status.as_u16() {
            404 | 410 => Ok(ItemResult::Gone),
            // `If-Match` on a resource that is not there fails too (RFC 9110 13.1.1; Nextcloud
            // answers so): only a resource that is still there is a conflict
            412 if !self.exists(&url).await? => Ok(ItemResult::Gone),
            412 => Ok(ItemResult::Conflict),
            _ if r.status.is_success() => Ok(ItemResult::Done { remote_id: remote_id.to_string(), etag: None }),
            _ => Err(self.fail(WHAT, &r)),
        }
    }

    async fn push_batch(&self, list: &Url, batch: &Batch) -> Result<PushOutcome, SyncError> {
        let mut out = PushOutcome::default();
        let mut any_done = false;
        // once the server is unreachable, the rest of the batch fails with this
        let mut down: Option<String> = None;
        for c in &batch.creates {
            let r = match &down {
                Some(m) => ItemResult::Failed(m.clone()),
                None => settle(self.create(list, &c.item).await, &mut any_done, &mut down)?,
            };
            out.creates.push(r);
        }
        for u in &batch.updates {
            let r = match &down {
                Some(m) => ItemResult::Failed(m.clone()),
                None => settle(self.update(list, &u.remote_id, u.etag.as_deref(), &u.item).await, &mut any_done, &mut down)?,
            };
            out.updates.push(r);
        }
        for d in &batch.deletes {
            let r = match &down {
                Some(m) => ItemResult::Failed(m.clone()),
                None => settle(self.delete(list, &d.remote_id, d.etag.as_deref()).await, &mut any_done, &mut down)?,
            };
            out.deletes.push(r);
        }
        Ok(out)
    }
}

/// One item's answer within a batch (see "Push" in the module documentation): the first
/// request that finds the server unreachable or refusing fails the whole batch; later, the
/// item fails, and an unreachable server fails the rest too.
fn settle(r: Result<ItemResult, SyncError>, any_done: &mut bool, down: &mut Option<String>) -> Result<ItemResult, SyncError> {
    match r {
        Ok(x) => {
            *any_done = true;
            Ok(x)
        }
        Err(e) if !*any_done && matches!(e.kind, ErrorKind::Unreachable | ErrorKind::Refused | ErrorKind::Settings) => Err(e),
        Err(e) => {
            if e.kind == ErrorKind::Unreachable {
                *down = Some(e.message.clone());
            }
            Ok(ItemResult::Failed(e.message))
        }
    }
}

impl Destination for CalDav {
    fn kind(&self) -> &'static str {
        TYPE.name
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities { two_way: true, lists: true, create_lists: true, categories: true, description: true, push_changes: false, whole_list: false }
    }

    fn test(&self) -> BoxFut<'_, Result<TestReport, SyncError>> {
        Box::pin(async move {
            let f = self.discover().await?;
            // the DAV header says what the server speaks; OPTIONS is where servers send it
            let at = f.home.clone().unwrap_or_else(|| f.start.clone());
            let opts = self.request("OPTIONS", &at, None, &[], None).await.ok();
            let mut headers = f.headers.clone();
            if let Some(o) = &opts {
                for (k, v) in o.headers.iter() {
                    headers.insert(k.clone(), v.clone());
                }
            }
            let (product, version) = product(&headers, at.path());
            let mut found = vec![];
            let dav = headers.get("dav").and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
            if !dav.is_empty() && !dav.contains("calendar-access") {
                found.push("The server does not say that it speaks CalDAV (no calendar-access in its DAV header).".to_string());
            }
            if let Some(p) = &f.principal {
                found.push(format!("Signed in{}: the principal is {}.", if self.user.is_empty() { String::new() } else { format!(" as {}", self.user) }, p.path()));
            }
            match &f.home {
                Some(h) => found.push(format!("The calendar home is {}.", h.path())),
                None => found.push("No calendar home was found; only the list at the address is offered, and new lists cannot be made.".into()),
            }
            let lists: Vec<&Coll> = f.task_lists().collect();
            let writable = lists.iter().filter(|c| c.writable).count();
            let names: Vec<String> = lists.iter().map(|c| if c.writable { c.name.clone() } else { format!("{} (read only)", c.name) }).collect();
            found.push(match lists.len() {
                0 => "No task lists yet; Simmer can make one.".into(),
                1 => format!("1 task list ({writable} writable): {}.", names.join(", ")),
                n => format!("{n} task lists ({writable} writable): {}.", names.join(", ")),
            });
            let events_only = f.colls.iter().filter(|c| c.calendar && !c.todo).count();
            if events_only > 0 {
                found.push(format!("{events_only} calendar{} that hold{} no tasks left out.", if events_only == 1 { "" } else { "s" }, if events_only == 1 { "s" } else { "" }));
            }
            if !lists.is_empty() {
                let sync = lists.iter().filter(|c| c.sync_token.is_some()).count();
                let ctag = lists.iter().filter(|c| c.sync_token.is_none() && c.ctag.is_some()).count();
                found.push(if sync == lists.len() {
                    "Changes are read with sync tokens (RFC 6578).".into()
                } else if sync + ctag == lists.len() {
                    "Changes are found cheaply, with sync tokens or ctags.".into()
                } else {
                    "Some lists have neither a sync token nor a ctag, so they are read in full at every poll.".into()
                });
            }
            if f.start.scheme() == "http" && self.credentials()?.is_some() {
                found.push("The address starts with http://, so the password travels unencrypted; use https:// unless the server is on this machine or a trusted network.".into());
            }
            Ok(TestReport { product, version, found })
        })
    }

    fn lists(&self) -> BoxFut<'_, Result<Vec<RemoteList>, SyncError>> {
        Box::pin(async move {
            let f = self.discover().await?;
            Ok(f.task_lists().map(|c| RemoteList { id: c.url.to_string(), name: c.name.clone(), writable: c.writable }).collect())
        })
    }

    fn create_list<'a>(&'a self, name: &'a str) -> BoxFut<'a, Result<RemoteList, SyncError>> {
        Box::pin(async move {
            let f = self.discover().await?;
            let home = f.home.ok_or_else(|| SyncError::unsupported("no calendar home was found at the address, so Simmer cannot make a list there; give the server's address or the calendar home"))?;
            let mut dir = home.clone();
            if !dir.path().ends_with('/') {
                let p = format!("{}/", dir.path());
                dir.set_path(&p);
            }
            let url = dir.join(&format!("{}/", Uuid::new_v4())).expect("a path");
            let r = self.request("MKCALENDAR", &url, None, &[], Some((XML_CT, mkcalendar(name)))).await?;
            if !r.status.is_success() {
                return Err(self.fail(&format!("{WHAT} (making the list {name:?})"), &r));
            }
            Ok(RemoteList { id: canon(&url).to_string(), name: name.to_string(), writable: true })
        })
    }

    fn push<'a>(&'a self, remote_list: &'a str, batch: &'a Batch) -> BoxFut<'a, Result<PushOutcome, SyncError>> {
        Box::pin(async move {
            let list = self.list_url(remote_list)?;
            self.push_batch(&list, batch).await
        })
    }

    fn pull<'a>(&'a self, remote_list: &'a str, cursor: Option<&'a str>) -> BoxFut<'a, Result<Pulled, SyncError>> {
        Box::pin(async move {
            let list = self.list_url(remote_list)?;
            self.pull_list(&list, cursor).await
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_have_one_spelling() {
        assert_eq!(canon_path("/cal/anna%40example.org/shop/"), "/cal/anna@example.org/shop/");
        assert_eq!(canon_path("/cal/anna@example.org/shop/"), "/cal/anna@example.org/shop/");
        assert_eq!(canon_path("/cal/a b/%c3%a9/"), "/cal/a%20b/%C3%A9/");
        assert_eq!(canon_path("/cal/a%2fb/"), "/cal/a%2Fb/");
        assert_eq!(canon_path("/x%zz%4"), "/x%25zz%254");
        assert_eq!(percent_decode("Eink%C3%A4ufe"), "Einkäufe");
    }

    #[test]
    fn the_password_goes_only_to_the_same_server() {
        let u = |s: &str| Url::parse(s).unwrap();
        let a = u("http://192.0.2.5:5232/");
        assert!(same_server(&a, &u("http://192.0.2.5:5232/anna/")));
        assert!(!same_server(&a, &u("http://192.0.2.5:5233/anna/")), "another port");
        assert!(!same_server(&a, &u("https://192.0.2.5/anna/")), "up to https only from and to the default ports");
        assert!(same_server(&u("http://192.0.2.5/"), &u("https://192.0.2.5/anna/")), "up to https on the same host");
        assert!(same_server(&u("http://192.0.2.5/"), &u("http://192.0.2.5:80/anna/")), "the default port counts as given");
        assert!(!same_server(&u("https://192.0.2.5/"), &u("http://192.0.2.5/")), "never down to http");
        assert!(!same_server(&a, &u("http://198.51.100.1:5232/")));
        assert!(!same_server(&a, &a.join("//other.example.org/x.ics").unwrap()));
    }

    #[test]
    fn items_stay_on_the_server_of_their_list() {
        let list = Url::parse("http://192.0.2.5:5232/cal/anna/shop/").unwrap();
        assert_eq!(CalDav::item_url(&list, "/cal/anna/shop/a.ics").unwrap().as_str(), "http://192.0.2.5:5232/cal/anna/shop/a.ics");
        for bad in ["//other.example.org/x.ics", "https://other.example.org/x.ics", "http://192.0.2.5:5233/x.ics", "https://192.0.2.5:5232/x.ics"] {
            assert_eq!(CalDav::item_url(&list, bad).unwrap_err().message, ITEM_ELSEWHERE, "{bad}");
            assert!(CalDav::href_id(&list, bad).is_err(), "{bad}");
        }
        // on the server, but its path names another one when joined again
        assert!(CalDav::href_id(&list, "http://192.0.2.5:5232//other.example.org/x.ics").is_err());
        assert_eq!(CalDav::href_id(&list, "/cal/anna/shop/").unwrap(), None);
        assert_eq!(CalDav::href_id(&list, "a%40b.ics").unwrap().as_deref(), Some("/cal/anna/shop/a@b.ics"));
    }

    #[test]
    fn excerpts_are_short_and_never_hold_the_secret() {
        let e = excerpt("<html><body><h1>Oops</h1>\n<p>password hunter2 was wrong</p></body></html>", Some("hunter2"));
        assert_eq!(e, "Oops password … was wrong");
        assert!(excerpt(&"x".repeat(500), None).chars().count() <= 161);
        assert_eq!(excerpt("<p>bad\x1b[2J\u{202E}thing</p>", None), "bad[2Jthing");
    }

    #[test]
    fn digest_only_servers_are_named() {
        let mut h = HeaderMap::new();
        h.append("www-authenticate", "Digest realm=\"BaikalDAV\", nonce=\"x\"".parse().unwrap());
        assert!(digest_only(&h));
        h.append("www-authenticate", "Basic realm=\"x\"".parse().unwrap());
        assert!(!digest_only(&h));
        assert!(!digest_only(&HeaderMap::new()));
    }

    #[test]
    fn products_from_headers() {
        let mut h = HeaderMap::new();
        h.insert("server", "Radicale/3.5.4".parse().unwrap());
        assert_eq!(product(&h, "/"), ("Radicale".into(), Some("3.5.4".into())));
        let mut h = HeaderMap::new();
        h.insert("dav", "1, 3, calendar-access, nc-calendar-search".parse().unwrap());
        assert_eq!(product(&h, "/remote.php/dav/calendars/anna/").0, "Nextcloud");
        assert_eq!(product(&HeaderMap::new(), "/dav.php/calendars/anna/").0, "Baïkal");
        assert_eq!(product(&HeaderMap::new(), "/x/").0, "a CalDAV server");
    }
}
