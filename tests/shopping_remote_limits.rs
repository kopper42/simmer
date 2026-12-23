//! What a CalDAV server or Home Assistant answers cannot send the password elsewhere or make
//! Simmer hold an endless answer (docs/SHOPPING_DESTINATIONS.md, "Limits").
//!
//! Each test starts a small fake server for the destination and, for the addresses, a second
//! listener on another port (`Recorder`) that counts every connection made to it: an address
//! taken from an answer that is not on the configured server must never be asked, so it must
//! count none. No database is needed.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{Method, Response, Uri};
use axum::Router;
use simmer::shopping_sync::{build, Batch, Delete, Destination, DestinationSettings, ErrorKind, ItemOut, ItemResult, Update};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const USER: &str = "anna";
const PASSWORD: &str = "the-caldav-password";
const TOKEN: &str = "the-home-assistant-token";

/// The longest a refused answer may take: far below the client's 30 second timeout, so a
/// client that waits for the whole answer fails the test.
const QUICK: Duration = Duration::from_secs(10);

// ----- the listeners ---------------------------------------------------------------------------

/// A listener that only records: one entry per connection, with whether a request with an
/// `Authorization` header arrived on it (false for a TLS connection, which it cannot read).
struct Recorder {
    port: u16,
    got: Arc<Mutex<Vec<bool>>>,
}

impl Recorder {
    async fn start() -> Recorder {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let got = Arc::new(Mutex::new(vec![]));
        let g = got.clone();
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = l.accept().await {
                let i = {
                    let mut v = g.lock().unwrap();
                    v.push(false);
                    v.len() - 1
                };
                let g = g.clone();
                tokio::spawn(async move {
                    let head = read_head(&mut sock).await;
                    if head.to_ascii_lowercase().contains("\nauthorization:") {
                        g.lock().unwrap()[i] = true;
                    }
                    let _ = sock.write_all(b"HTTP/1.1 500 Recorder\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").await;
                });
            }
        });
        Recorder { port, got }
    }

    fn connections(&self) -> Vec<bool> {
        self.got.lock().unwrap().clone()
    }
}

/// The head of a request (up to the empty line), or what came in 2 seconds.
async fn read_head(sock: &mut tokio::net::TcpStream) -> String {
    let mut buf = vec![];
    let mut chunk = [0u8; 4096];
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 65536 {
            match sock.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
    })
    .await;
    String::from_utf8_lossy(&buf).into_owned()
}

type Handler = Arc<dyn Fn(&Method, &str) -> Response<Body> + Send + Sync>;

/// A fake server whose answers `h` gives by method and path; returns its port.
async fn serve(h: Handler) -> u16 {
    let app = Router::new().fallback(move |method: Method, uri: Uri| {
        let h = h.clone();
        async move { h(&method, uri.path()) }
    });
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    port
}

/// A server that answers every request with `head` (status line and headers) and a few bytes,
/// then keeps the connection open without sending the rest.
async fn serve_raw(head: &'static str) -> u16 {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = l.accept().await {
            tokio::spawn(async move {
                read_head(&mut sock).await;
                let _ = sock.write_all(format!("{head}\r\n\r\n{{\"a\": [").as_bytes()).await;
                tokio::time::sleep(Duration::from_secs(120)).await;
            });
        }
    });
    port
}

fn answer(status: u16, body: impl Into<Body>) -> Response<Body> {
    Response::builder().status(status).header("content-type", "application/xml; charset=utf-8").body(body.into()).unwrap()
}

/// A body that never ends, sent in pieces without a length.
fn endless() -> Body {
    Body::from_stream(futures_util::stream::repeat_with(|| Ok::<_, std::io::Error>(Bytes::from(vec![b'x'; 1024]))))
}

fn multistatus(inner: &str) -> String {
    format!(r#"<?xml version="1.0" encoding="utf-8"?><d:multistatus xmlns:d="DAV:" xmlns:cal="urn:ietf:params:xml:ns:caldav">{inner}</d:multistatus>"#)
}

fn prop(href: &str, props: &str) -> String {
    format!("<d:response><d:href>{href}</d:href><d:propstat><d:prop>{props}</d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>")
}

const TASK: &str = "BEGIN:VCALENDAR&#13;\nVERSION:2.0&#13;\nPRODID:-//Phone//EN&#13;\nBEGIN:VTODO&#13;\nUID:x&#13;\nDTSTAMP:20261201T100000Z&#13;\nSUMMARY:Milk&#13;\nEND:VTODO&#13;\nEND:VCALENDAR&#13;\n";

fn caldav(port: u16, path: &str) -> Arc<dyn Destination> {
    caldav_with(port, path, |_| {})
}

fn caldav_with(port: u16, path: &str, f: impl FnOnce(&mut DestinationSettings)) -> Arc<dyn Destination> {
    let mut s = DestinationSettings { kind: "caldav".into(), url: format!("http://127.0.0.1:{port}{path}"), user: USER.into(), secret: Some(PASSWORD.into()), ..Default::default() };
    f(&mut s);
    build(&s).unwrap().unwrap()
}

fn home_assistant_with(port: u16, f: impl FnOnce(&mut DestinationSettings)) -> Arc<dyn Destination> {
    let mut s = DestinationSettings { kind: "home_assistant".into(), url: format!("http://127.0.0.1:{port}"), secret: Some(TOKEN.into()), ..Default::default() };
    f(&mut s);
    build(&s).unwrap().unwrap()
}

fn out() -> ItemOut {
    ItemOut { title: "Milk".into(), checked: true, description: None, category: None }
}

// ----- CalDAV: addresses -------------------------------------------------------------------------

/// The item hrefs of a hostile or broken server, for a server on `own` and a recorder on `rec`.
fn bad_hrefs(own: u16, rec: u16) -> Vec<String> {
    vec![
        format!("//localhost:{rec}/x.ics"),
        format!("http://localhost:{rec}/x.ics"),
        format!("https://localhost:{rec}/x.ics"),
        // the same host, another port
        format!("http://127.0.0.1:{rec}/x.ics"),
        // on the server, but a path that names another server when joined again
        format!("http://127.0.0.1:{own}//127.0.0.1:{rec}/x.ics"),
    ]
}

#[tokio::test]
async fn an_item_named_on_another_server_is_never_asked() {
    let rec = Recorder::start().await;
    let href: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));
    let h = href.clone();
    let own = serve(Arc::new(move |m: &Method, path: &str| match m.as_str() {
        "PROPFIND" => answer(207, multistatus(&prop(path, "<d:resourcetype><d:collection/><cal:calendar/></d:resourcetype>"))),
        "REPORT" => answer(207, multistatus(&prop(&h.lock().unwrap(), &format!("<d:getetag>\"e1\"</d:getetag><cal:calendar-data>{TASK}</cal:calendar-data>")))),
        _ => answer(500, "not here"),
    }))
    .await;
    let list = format!("http://127.0.0.1:{own}/cal/shop/");
    let d = caldav(own, "/cal/shop/");
    for bad in bad_hrefs(own, rec.port) {
        // a pull whose answer names it fails, so the id is never stored
        *href.lock().unwrap() = bad.clone();
        let e = d.pull(&list, None).await.unwrap_err();
        assert_eq!((e.kind, e.message.as_str()), (ErrorKind::Remote, "the CalDAV server named an item on another server; it was not used"), "{bad}");
        // an id stored by an older Simmer is not asked either
        let batch = Batch {
            updates: vec![Update { item_id: uuid::Uuid::new_v4(), remote_id: bad.clone(), etag: Some("\"e1\"".into()), item: out() }],
            deletes: vec![Delete { item_id: None, remote_id: bad.clone(), etag: Some("\"e1\"".into()) }],
            ..Default::default()
        };
        let o = d.push(&list, &batch).await.unwrap();
        for r in o.updates.iter().chain(&o.deletes) {
            if bad.starts_with(&format!("http://127.0.0.1:{own}/")) {
                // a whole address on this server goes to this server (which answers 500 here)
                assert!(matches!(r, ItemResult::Failed(m) if m.contains("500")), "{bad}: {r:?}");
            } else {
                assert_eq!(r, &ItemResult::Failed("the CalDAV server named an item on another server; it was not used".into()), "{bad}");
            }
        }
    }
    assert_eq!(rec.connections(), Vec::<bool>::new(), "nothing went to the other server");
}

#[tokio::test]
async fn discovery_never_asks_a_principal_home_or_list_on_another_server() {
    let rec = Recorder::start().await;
    let r = rec.port;
    let own = serve(Arc::new(move |m: &Method, path: &str| {
        if m.as_str() != "PROPFIND" || path != "/dav/" {
            return answer(404, "no");
        }
        let me = prop("/dav/", &format!(
            "<d:resourcetype><d:collection/></d:resourcetype><d:current-user-principal><d:href>http://127.0.0.1:{r}/p/</d:href></d:current-user-principal><cal:calendar-home-set><d:href>//localhost:{r}/home/</d:href></cal:calendar-home-set>"
        ));
        let cal = "<d:resourcetype><d:collection/><cal:calendar/></d:resourcetype>";
        let colls: String = ["/dav/shop/".to_string(), format!("http://127.0.0.1:{r}/cal/"), format!("//localhost:{r}/two/")].iter().map(|h| prop(h, cal)).collect();
        answer(207, multistatus(&format!("{me}{colls}")))
    }))
    .await;
    let lists = caldav(own, "/dav/").lists().await.unwrap();
    let ids: Vec<String> = lists.into_iter().map(|l| l.id).collect();
    assert_eq!(ids, vec![format!("http://127.0.0.1:{own}/dav/shop/")]);
    assert_eq!(rec.connections(), Vec::<bool>::new(), "nothing went to the other server");
}

#[tokio::test]
async fn a_redirect_or_a_list_on_another_port_is_never_asked() {
    let rec = Recorder::start().await;
    let r = rec.port;
    let own = serve(Arc::new(move |_: &Method, _: &str| Response::builder().status(301).header("location", format!("http://127.0.0.1:{r}/dav/")).body(Body::empty()).unwrap())).await;
    let d = caldav(own, "/dav/");
    let e = d.lists().await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Refused, "{e:?}");
    assert!(e.message.contains("another server"), "{}", e.message);
    // a list id on the same host and another port (mapped by an older Simmer)
    let batch = Batch { deletes: vec![Delete { item_id: None, remote_id: "/cal/x.ics".into(), etag: None }], ..Default::default() };
    let e = d.push(&format!("http://127.0.0.1:{r}/cal/"), &batch).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Settings, "{e:?}");
    let e = d.pull(&format!("https://127.0.0.1:{own}/cal/"), None).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Settings, "another scheme: {e:?}");
    assert_eq!(rec.connections(), Vec::<bool>::new(), "nothing went to the other server");
}

// ----- sizes -------------------------------------------------------------------------------------

#[tokio::test]
async fn an_endless_caldav_answer_stops_at_the_limit() {
    let own = serve(Arc::new(|m: &Method, _: &str| match m.as_str() {
        "PROPFIND" => answer(207, endless()),
        _ => answer(500, endless()),
    }))
    .await;
    let d = caldav_with(own, "/cal/shop/", |s| s.answer_limit = 4096);
    let list = format!("http://127.0.0.1:{own}/cal/shop/");
    let e = tokio::time::timeout(QUICK, d.pull(&list, None)).await.expect("not read to the end").unwrap_err();
    assert_eq!((e.kind, e.message.as_str()), (ErrorKind::Remote, "the answer of the CalDAV server is larger than 4 KiB"));
    // an endless error answer: its status is enough
    let batch = Batch { deletes: vec![Delete { item_id: None, remote_id: "/cal/shop/x.ics".into(), etag: None }], ..Default::default() };
    let o = tokio::time::timeout(QUICK, d.push(&list, &batch)).await.expect("not read to the end").unwrap();
    match &o.deletes[0] {
        ItemResult::Failed(m) => assert!(m.contains("500") && !m.contains("xxx"), "{m}"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_caldav_answer_that_says_it_is_too_large_is_not_read() {
    let own = serve_raw("HTTP/1.1 207 Multi-Status\r\ncontent-type: application/xml\r\ncontent-length: 100000000").await;
    let d = caldav(own, "/cal/shop/");
    let e = tokio::time::timeout(QUICK, d.pull(&format!("http://127.0.0.1:{own}/cal/shop/"), None)).await.expect("refused before reading").unwrap_err();
    assert_eq!((e.kind, e.message.as_str()), (ErrorKind::Remote, "the answer of the CalDAV server is larger than 8 MiB"));
}

#[tokio::test]
async fn an_endless_home_assistant_answer_stops_at_the_limit() {
    let own = serve(Arc::new(|_: &Method, path: &str| match path {
        "/api/states" => Response::builder().status(200).header("content-type", "application/json").body(endless()).unwrap(),
        _ => Response::builder().status(500).body(endless()).unwrap(),
    }))
    .await;
    let d = home_assistant_with(own, |s| s.answer_limit = 4096);
    let e = tokio::time::timeout(QUICK, d.lists()).await.expect("not read to the end").unwrap_err();
    assert_eq!((e.kind, e.message.as_str()), (ErrorKind::Remote, "the answer of Home Assistant's entities is larger than 4 KiB"));
    // an endless error answer: its status is enough
    let e = tokio::time::timeout(QUICK, d.pull("todo.shopping", None)).await.expect("not read to the end").unwrap_err();
    assert!(e.message.contains("500") && !e.message.contains("xxx"), "{e:?}");
}

#[tokio::test]
async fn a_home_assistant_answer_that_says_it_is_too_large_is_not_read() {
    let own = serve_raw("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 100000000").await;
    let d = home_assistant_with(own, |_| {});
    let e = tokio::time::timeout(QUICK, d.lists()).await.expect("refused before reading").unwrap_err();
    assert_eq!((e.kind, e.message.as_str()), (ErrorKind::Remote, "the answer of Home Assistant's entities is larger than 8 MiB"));
}
