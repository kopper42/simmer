//! The accept loop of `simmer serve` (src/listen.rs): the time to send a request head, the cap
//! on open connections, the client address in every request, HTTP/2, and the graceful stop.
//! The limits are injected small; tests/settings.rs checks the stop of the real server.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use axum::extract::ConnectInfo;
use axum::routing::get;
use axum::Router;
use simmer::listen::{serve, ServeLimits};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

fn router() -> Router {
    Router::new()
        .route("/peer", get(|ConnectInfo(peer): ConnectInfo<SocketAddr>| async move { peer.to_string() }))
        .route(
            "/slow",
            get(|| async {
                tokio::time::sleep(Duration::from_millis(500)).await;
                "slow done"
            }),
        )
}

/// Start the loop; the sender stops it.
async fn start(limits: ServeLimits) -> (SocketAddr, tokio::sync::oneshot::Sender<()>, tokio::task::JoinHandle<std::io::Result<()>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let task = tokio::spawn(serve(listener, router(), limits, async move {
        let _ = rx.await;
    }));
    (addr, tx, task)
}

/// Read until the peer closes (`true`) or `within` passes (`false`).
async fn closed_within(s: &mut TcpStream, within: Duration) -> bool {
    let mut buf = [0u8; 1024];
    tokio::time::timeout(within, async {
        loop {
            match s.read(&mut buf).await {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
        }
    })
    .await
    .is_ok()
}

async fn get_on(s: &mut TcpStream, path: &str) -> String {
    s.write_all(format!("GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes()).await.unwrap();
    let mut buf = vec![0u8; 4096];
    let n = s.read(&mut buf).await.unwrap();
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

#[tokio::test]
async fn a_connection_that_sends_no_request_head_is_closed() {
    let (addr, _stop, _task) = start(ServeLimits { header_read_timeout: Duration::from_millis(200), max_connections: 8 }).await;
    // nothing at all
    let mut idle = TcpStream::connect(addr).await.unwrap();
    let started = Instant::now();
    assert!(closed_within(&mut idle, Duration::from_secs(5)).await, "closed");
    assert!(started.elapsed() >= Duration::from_millis(150), "not before the timeout: {:?}", started.elapsed());
    // half a head, never finished
    let mut half = TcpStream::connect(addr).await.unwrap();
    half.write_all(b"GET /peer HTTP/1.1\r\nHost: x\r\n").await.unwrap();
    assert!(closed_within(&mut half, Duration::from_secs(5)).await);
    // a whole one is answered, with the client's address
    let mut ok = TcpStream::connect(addr).await.unwrap();
    let local = ok.local_addr().unwrap();
    let answer = get_on(&mut ok, "/peer").await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(answer.ends_with(&local.to_string()), "ConnectInfo is the socket peer: {answer}");
    // kept alive but idle: closed after the same time
    assert!(closed_within(&mut ok, Duration::from_secs(5)).await, "an idle keep-alive connection is closed");
}

#[tokio::test]
async fn no_more_connections_are_served_than_the_cap() {
    let (addr, _stop, _task) = start(ServeLimits { header_read_timeout: Duration::from_secs(30), max_connections: 2 }).await;
    let mut a = TcpStream::connect(addr).await.unwrap();
    let b = TcpStream::connect(addr).await.unwrap();
    assert!(get_on(&mut a, "/peer").await.starts_with("HTTP/1.1 200"));
    // a third: the system takes the connection into its queue, the server does not serve it
    let mut c = TcpStream::connect(addr).await.unwrap();
    c.write_all(b"GET /peer HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
    let mut buf = [0u8; 256];
    assert!(tokio::time::timeout(Duration::from_millis(300), c.read(&mut buf)).await.is_err(), "not served while two are open");
    // one closes: the third is served
    drop(b);
    let n = tokio::time::timeout(Duration::from_secs(5), c.read(&mut buf)).await.expect("served once one closed").unwrap();
    assert!(String::from_utf8_lossy(&buf[..n]).starts_with("HTTP/1.1 200"));
}

#[tokio::test]
async fn http2_with_prior_knowledge_is_served() {
    let (addr, _stop, _task) = start(ServeLimits::default()).await;
    // the client preface and an empty SETTINGS frame: an HTTP/2 server answers with its own
    // SETTINGS frame (type 4 on stream 0) first
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n").await.unwrap();
    s.write_all(&[0, 0, 0, 4, 0, 0, 0, 0, 0]).await.unwrap();
    let mut head = [0u8; 9];
    tokio::time::timeout(Duration::from_secs(5), s.read_exact(&mut head)).await.expect("an answer").unwrap();
    assert_eq!(head[3], 4, "a SETTINGS frame: {head:?}");
    assert_eq!(&head[5..9], &[0, 0, 0, 0], "on stream 0");
}

#[tokio::test]
async fn the_stop_refuses_new_connections_and_lets_a_request_in_flight_finish() {
    let (addr, stop, task) = start(ServeLimits::default()).await;
    let mut slow = TcpStream::connect(addr).await.unwrap();
    slow.write_all(b"GET /slow HTTP/1.1\r\nHost: x\r\n\r\n").await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    stop.send(()).unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(TcpStream::connect(addr).await.is_err(), "no new connections after the stop");
    let mut buf = vec![0u8; 4096];
    let n = slow.read(&mut buf).await.unwrap();
    let answer = String::from_utf8_lossy(&buf[..n]).into_owned();
    assert!(answer.starts_with("HTTP/1.1 200") && answer.contains("slow done"), "{answer}");
    tokio::time::timeout(Duration::from_secs(5), task).await.expect("the loop ends once the request is done").unwrap().unwrap();
}
