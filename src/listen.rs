//! The accept loop of `simmer serve`: what `axum::serve` does, plus two limits it cannot set.
//!
//! * A client has [`ServeLimits::header_read_timeout`] to send a whole HTTP/1.1 request head;
//!   then its connection is closed (hyper's `header_read_timeout`, which needs a timer, and
//!   `axum::serve` sets none). The same timer closes an idle keep-alive connection that does
//!   not start a next request within that time. Before hyper sees the connection, the first
//!   bytes (which tell HTTP/1 from HTTP/2) must arrive within the same time: hyper-util's auto
//!   builder waits for them without a limit. HTTP/2 has no header timeout of its own.
//! * At most [`ServeLimits::max_connections`] connections are open at once. While that many
//!   are, no further connection is accepted: new ones wait in the system's listen queue (and
//!   the client's connect timeout applies) until one closes.
//!
//! Everything else is as `axum::serve` 0.8 does it: HTTP/1.1 and HTTP/2 (cleartext, prior
//! knowledge) on the same port through hyper-util's auto builder, upgrades and the extended
//! CONNECT protocol, `ConnectInfo<SocketAddr>` in every request, and the graceful stop: when
//! `signal` completes no new connection is accepted, every open one is told to finish
//! (hyper's graceful shutdown: requests in flight finish, idle connections close), and the
//! returned future ends when the last one has. The grace period around that is the caller's
//! (src/server.rs).

use std::future::Future;
use std::net::SocketAddr;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::{ConnectInfo, Request};
use axum::Router;
use hyper::body::Incoming;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto::Builder;
use hyper_util::service::TowerToHyperService;
use tokio::net::TcpListener;
use tokio::sync::{watch, Semaphore};
use tower::ServiceExt;

/// The limits of the accept loop.
#[derive(Debug, Clone, Copy)]
pub struct ServeLimits {
    pub header_read_timeout: Duration,
    pub max_connections: usize,
}

impl Default for ServeLimits {
    fn default() -> Self {
        Self { header_read_timeout: crate::overload::HEADER_READ_TIMEOUT, max_connections: crate::overload::MAX_CONNECTIONS }
    }
}

/// Serve `router` on `listener` until `signal` completes and every connection has finished.
pub async fn serve(listener: TcpListener, router: Router, limits: ServeLimits, signal: impl Future<Output = ()> + Send + 'static) -> std::io::Result<()> {
    let open = Arc::new(Semaphore::new(limits.max_connections.max(1)));
    // dropped when the signal comes: every connection task sees `closed()` complete
    let (signal_tx, signal_rx) = watch::channel(());
    tokio::spawn(async move {
        signal.await;
        drop(signal_rx);
    });
    // each connection task holds a receiver; `closed()` completes once all are gone
    let (close_tx, close_rx) = watch::channel(());
    loop {
        let permit = tokio::select! {
            p = open.clone().acquire_owned() => p.expect("the connection semaphore is never closed"),
            _ = signal_tx.closed() => break,
        };
        let (stream, remote) = tokio::select! {
            r = listener.accept() => match r {
                Ok(c) => c,
                Err(e) => {
                    accept_error(e).await;
                    continue;
                }
            },
            _ = signal_tx.closed() => break,
        };
        let service = router.clone().map_request(move |mut req: Request<Incoming>| {
            req.extensions_mut().insert(ConnectInfo::<SocketAddr>(remote));
            req.map(Body::new)
        });
        let service = TowerToHyperService::new(service);
        let signal_tx = signal_tx.clone();
        let close_rx = close_rx.clone();
        tokio::spawn(async move {
            let _permit = permit;
            // the first bytes, which tell HTTP/1 from HTTP/2, within the header timeout: the
            // auto builder waits for them without a limit
            let known = tokio::select! {
                k = version_known(&stream, limits.header_read_timeout) => k,
                _ = signal_tx.closed() => false,
            };
            if !known {
                drop(close_rx);
                return;
            }
            let mut builder = Builder::new(TokioExecutor::new());
            builder.http1().timer(TokioTimer::new()).header_read_timeout(limits.header_read_timeout);
            // as axum::serve: the CONNECT protocol of HTTP/2 (WebSockets over HTTP/2)
            builder.http2().enable_connect_protocol();
            let mut conn = pin!(builder.serve_connection_with_upgrades(TokioIo::new(stream), service));
            let mut stopping = false;
            loop {
                tokio::select! {
                    r = conn.as_mut() => {
                        if let Err(e) = r {
                            tracing::trace!(error = %e, "connection ended with an error");
                        }
                        break;
                    }
                    _ = signal_tx.closed(), if !stopping => {
                        stopping = true;
                        conn.as_mut().graceful_shutdown();
                    }
                }
            }
            drop(close_rx);
        });
    }
    drop(close_rx);
    drop(listener);
    close_tx.closed().await;
    Ok(())
}

/// The client preface of HTTP/2 (prior knowledge), which hyper-util's auto builder looks for.
const H2_PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";

/// Have the bytes arrived that tell HTTP/1 from HTTP/2, within `limit`? They are peeked, not
/// read: the builder reads them again. `false` when the client sent nothing (or only part of
/// the HTTP/2 preface) in time, or closed the connection. The HTTP/1 head after them is timed
/// by hyper (`header_read_timeout`), whose clock starts after this: a client whose first bytes
/// come late has at most twice the timeout for its first request head.
async fn version_known(stream: &tokio::net::TcpStream, limit: Duration) -> bool {
    tokio::time::timeout(limit, async {
        let mut buf = [0u8; 24];
        loop {
            // waits until there is something to peek
            let n = match stream.peek(&mut buf).await {
                Ok(0) | Err(_) => return false,
                Ok(n) => n,
            };
            if buf[..n] != H2_PREFACE[..n] || n == H2_PREFACE.len() {
                return true;
            }
            // part of the HTTP/2 preface (or of a method that starts like it): peek again shortly
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or(false)
}

/// As axum::serve: errors of one connection (it was reset before it was accepted) are
/// skipped; running out of file descriptors waits a second rather than spinning.
async fn accept_error(e: std::io::Error) {
    use std::io::ErrorKind::{ConnectionAborted, ConnectionRefused, ConnectionReset};
    if matches!(e.kind(), ConnectionRefused | ConnectionAborted | ConnectionReset) {
        return;
    }
    tracing::error!(error = %e, "accepting a connection failed");
    tokio::time::sleep(Duration::from_secs(1)).await;
}

