//! `simmer healthcheck`: ask the server on this machine whether it is ready.
//!
//! The container image's `HEALTHCHECK` runs it, so the image needs no `curl` or `wget`. It
//! loads the settings as `serve` does, to learn the listen address (`SIMMER_BIND`), sends
//! `GET /ready` to it over the loopback address and exits with status 0 for an answer of
//! 200 (or for a new installation that waits at its setup screen: 503 with
//! `"setup_required": true`), else 1 with one line on standard error. `/ready` is exempt from the Host check, and
//! the request never leaves the machine.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

use crate::config::load::Options;

const TIMEOUT: Duration = Duration::from_secs(4);

/// Where to connect for a server that listens on `bind`: the same port, and the loopback
/// address when it listens on every address (`0.0.0.0`, `[::]`).
pub fn target(bind: &str) -> Result<SocketAddr, String> {
    let mut addr = bind.to_socket_addrs().map_err(|e| format!("the listen address {bind} cannot be used: {e}"))?.next().ok_or_else(|| format!("the listen address {bind} names no address"))?;
    match addr.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => addr.set_ip(IpAddr::V4(Ipv4Addr::LOCALHOST)),
        IpAddr::V6(ip) if ip.is_unspecified() => addr.set_ip(IpAddr::V6(Ipv6Addr::LOCALHOST)),
        _ => {}
    }
    Ok(addr)
}

/// `GET /ready` on `addr`: `Ok(())` for status 200, else what was answered or what failed.
pub fn check(addr: SocketAddr) -> Result<(), String> {
    let mut s = TcpStream::connect_timeout(&addr, TIMEOUT).map_err(|e| format!("no answer on {addr}: {e}"))?;
    let _ = s.set_read_timeout(Some(TIMEOUT));
    let _ = s.set_write_timeout(Some(TIMEOUT));
    s.write_all(b"GET /ready HTTP/1.0\r\nHost: localhost\r\nConnection: close\r\n\r\n").map_err(|e| format!("{addr}: {e}"))?;
    // the whole answer: a status line, and for a server in setup mode a short JSON body
    let mut answer = Vec::new();
    let mut buf = [0u8; 512];
    while answer.len() < 4096 {
        match s.read(&mut buf) {
            Ok(0) => break,
            Ok(k) => answer.extend_from_slice(&buf[..k]),
            Err(_) if answer.contains(&b'\n') => break,
            Err(e) => return Err(format!("{addr}: {e}")),
        }
    }
    let text = String::from_utf8_lossy(&answer);
    let line = text.lines().next().unwrap_or("").trim();
    match line.split_whitespace().nth(1) {
        Some("200") => Ok(()),
        // A new installation waiting at its setup screen answers 503 on /ready, and is as it
        // should be: the container is healthy, the person has not been there yet.
        Some("503") if text.replace(' ', "").contains("\"setup_required\":true") => Ok(()),
        _ => Err(format!("{addr}/ready answered: {}", if line.is_empty() { "nothing" } else { line })),
    }
}

/// The whole command; returns the exit status.
pub fn run(opts: &Options) -> i32 {
    let result = crate::config::load(opts).map_err(|e| format!("the settings are not valid: {e}")).and_then(|l| target(&l.config.bind)).and_then(check);
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("not ready: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn the_target_is_loopback_for_a_server_on_every_address() {
        assert_eq!(target("0.0.0.0:8080").unwrap().to_string(), "127.0.0.1:8080");
        assert_eq!(target("[::]:8080").unwrap().to_string(), "[::1]:8080");
        assert_eq!(target("127.0.0.1:9000").unwrap().to_string(), "127.0.0.1:9000");
        assert_eq!(target("192.0.2.7:80").unwrap().to_string(), "192.0.2.7:80");
        assert!(target("nonsense").is_err());
    }

    fn serve_once(answer: &'static str) -> SocketAddr {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = l.accept() {
                let mut buf = [0u8; 512];
                let _ = s.read(&mut buf);
                assert!(buf.starts_with(b"GET /ready HTTP/1.0\r\n"));
                let _ = s.write_all(answer.as_bytes());
            }
        });
        addr
    }

    #[test]
    fn only_200_is_ready() {
        assert_eq!(check(serve_once("HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}")), Ok(()));
        let e = check(serve_once("HTTP/1.1 503 Service Unavailable\r\n\r\n")).unwrap_err();
        assert!(e.contains("503"), "{e}");
        // a new installation at its setup screen is healthy
        assert_eq!(check(serve_once("HTTP/1.1 503 Service Unavailable\r\ncontent-type: application/json\r\n\r\n{\"ready\":false,\"setup_required\":true,\"reason\":\"setup_required\"}")), Ok(()));
        let e = check(serve_once("HTTP/1.1 503 Service Unavailable\r\n\r\n{\"ready\":false,\"setup_required\":false}")).unwrap_err();
        assert!(e.contains("503"), "{e}");
        let e = check(serve_once("")).unwrap_err();
        assert!(e.contains("nothing"), "{e}");
        // nothing listens there
        let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        assert!(check(free).unwrap_err().contains("no answer"));
    }
}
