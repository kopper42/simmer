//! Fetching a recipe page or picture safely: the server-side request forgery (SSRF) boundary
//! for addresses that users type.
//!
//! # The policy
//!
//! **URL syntax** ([`check_url`] for the first URL, `check_parsed` for every redirect target):
//!
//! * Only `http` and `https` (any other scheme is 422 `url_not_allowed`).
//! * No user name or password (400 for the first URL, 422 on a redirect).
//! * At most [`MAX_URL_CHARS`] characters (400 for the first URL, 502 `fetch_failed` on a redirect).
//! * A host is required. Any port is allowed; the port does not change the address check.
//! * The URL is parsed by the WHATWG rules of the `url` crate, so every IPv4 spelling (decimal
//!   `2130706433`, hex `0x7f000001`, octal `0177.0.0.1`, short `127.1`) arrives here as
//!   [`url::Host::Ipv4`] and is checked as that address. IPv6 zone ids (`[fe80::1%25eth0]`) do
//!   not parse and are refused as 400.
//!
//! **Addresses**: an address may be reached only when [`FetchSettings::allowed`] says so: it
//! is public by [`is_public`], or `allow_private` (`DRAFT_URL_ALLOW_PRIVATE`) is set, or it is
//! one of the test-only `extra_allowed` addresses. Not public are, in IPv4: 0/8 (unspecified,
//! "this network"), 10/8, 100.64/10 (carrier-grade NAT, also Alibaba's metadata address
//! 100.100.100.200), 127/8, 169.254/16 (link-local, the cloud metadata address
//! 169.254.169.254), 172.16/12, 192.0.0/24, 192.0.2/24, 192.88.99/24, 192.168/16, 198.18/15,
//! 198.51.100/24, 203.0.113/24, and 224/4 and above (multicast, reserved, broadcast). In IPv6:
//! everything outside 2000::/3 (unspecified, loopback, IPv4-compatible `::/96`, unique-local
//! fc00::/7 including AWS's metadata address fd00:ec2::254, link-local fe80::/10, site-local,
//! multicast, 100::/64, 64:ff9b:1::/48), and inside it 2001:db8::/32 and 2001::/23. IPv4
//! inside IPv6 is checked as IPv4: IPv4-mapped `::ffff:a.b.c.d`, NAT64 `64:ff9b::/96` and
//! 6to4 `2002::/16`.
//!
//! **Where the address check happens** (each request and each redirect hop):
//!
//! * An IP-literal host is checked by [`check_host`] before the request is sent. This is the
//!   only check for literals: the HTTP client never asks a resolver about them.
//! * A host name is resolved by the shared client's own resolver (`CheckingResolver`) when the
//!   client opens a connection. EVERY address of the answer must be allowed, otherwise the name
//!   is refused (422 `url_not_allowed`, the same message as [`check_host`]); a name that does
//!   not resolve or has no address is 502 `fetch_failed`. The resolver returns only the checked
//!   addresses, and they are the only ones the connector can dial, so the address checked is
//!   the TCP destination: a DNS answer that changes between "check" and "connect" cannot send
//!   the connection elsewhere, because check and connect use the same answer (no DNS
//!   rebinding).
//! * After the response head arrives, the peer address of the connection it came from is
//!   checked again (defence in depth; a request is refused when the peer is unknown or not
//!   allowed).
//!
//! **Connection reuse**: connections are pooled per client by scheme, host and port. A pooled
//! connection was opened to an address that passed the check of that client's policy, so it
//! is only ever reused under the same policy: there is one shared client for "public only",
//! one for "private allowed", and a one-off client (for one fetch, its redirects included)
//! when the test-only `extra_allowed` list is not empty. Idle connections are closed after
//! `POOL_IDLE_TIMEOUT`, at most `POOL_MAX_IDLE_PER_HOST` are kept per host. The clients speak
//! HTTP/1.1 only (`http1_only`, and reqwest is built without its `http2` feature), so there is
//! no HTTP/2 connection coalescing across host names.
//!
//! **Redirects** are followed by hand (`redirect::Policy::none()`), at most [`MAX_REDIRECTS`];
//! each target is joined to the current URL, its fragment dropped, and checked by the same
//! syntax and address rules as the first URL. `304` is not a redirect.
//!
//! **Limits**: one time limit for the whole fetch (`DRAFT_FETCH_TIMEOUT_SECS`, `timeout`,
//! per call; the shared clients only limit each connection attempt, `CONNECT_TIMEOUT`); the body is read while streaming with a size cap
//! (`DRAFT_FETCH_MAX_BYTES` for pages, the caller's `max` for pictures); pages must be
//! `text/html` or `application/xhtml+xml`, pictures JPEG, PNG or WebP by magic number.
//!
//! **Nothing else is used or sent**: `no_proxy()` (no `HTTP_PROXY`, `HTTPS_PROXY`,
//! `ALL_PROXY` or system proxy), no cookies, the generic [`USER_AGENT`]. TLS certificates
//! are verified as reqwest does by default against the system CA bundle, which is loaded
//! once per shared client.
//!
//! **What [`FetchSettings`] changes**: `allow_private` lifts the address rule (but not the
//! syntax rules) and selects the "private allowed" client; `timeout` is per call;
//! `extra_allowed` (tests only) allows exactly those addresses and gets a one-off client.
//!
//! The web-fetch clients are private to this module; no other code (the AI and image
//! generation clients, the setup probe) uses them, and this module uses no other client.

use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use reqwest::Url;

use crate::error::{AppError, AppResult};
use crate::llm::{read_capped, BodyError};

/// Longest URL accepted.
pub const MAX_URL_CHARS: usize = 2000;
/// Redirects followed at most.
pub const MAX_REDIRECTS: usize = 5;
/// Sent with every page request.
pub const USER_AGENT: &str = "Mozilla/5.0 (compatible; recipe-fetch/1.0)";
/// Idle pooled connections are closed after this long.
const POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(20);
/// Idle pooled connections kept per scheme, host and port (per client).
const POOL_MAX_IDLE_PER_HOST: usize = 2;
/// Time limit of one connection attempt (name lookup, TCP and TLS handshake). The per-call
/// time limit does not reach a connect the pool finishes in the background after its request
/// was served by another connection; without this limit a host that accepts TCP and never
/// answers the TLS handshake would hold a socket for as long as it likes. Short in tests.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(if cfg!(test) { 2 } else { 10 });
/// The setting named in refusals.
const SETTING: &str = "DRAFT_URL_ALLOW_PRIVATE";

#[derive(Debug, Clone)]
pub struct FetchSettings {
    pub max_bytes: usize,
    pub timeout: Duration,
    /// `DRAFT_URL_ALLOW_PRIVATE`.
    pub allow_private: bool,
    /// Tests only: these exact addresses are allowed although they are not public (so a test
    /// can reach a stub on 127.0.0.1 while every other private address stays refused).
    #[doc(hidden)]
    pub extra_allowed: Vec<IpAddr>,
}

impl FetchSettings {
    pub fn from_config(c: &crate::config::DraftConfig) -> Self {
        Self { max_bytes: c.fetch_max_bytes, timeout: Duration::from_secs(c.fetch_timeout_secs), allow_private: c.url_allow_private, extra_allowed: vec![] }
    }

    /// May an address be reached under these settings?
    pub fn allowed(&self, ip: IpAddr) -> bool {
        ip_allowed(self.allow_private, &self.extra_allowed, ip)
    }
}

fn ip_allowed(allow_private: bool, extra_allowed: &[IpAddr], ip: IpAddr) -> bool {
    allow_private || is_public(ip) || extra_allowed.iter().any(|a| a.to_canonical() == ip.to_canonical())
}

/// A fetched page.
#[derive(Debug, Clone)]
pub struct Page {
    /// The address the page was finally read from (after redirects).
    pub url: Url,
    pub html: String,
}

/// The URL for logs: scheme, host, port and path only (no user name, password or query,
/// which can carry tokens). The log is shown to administrators in Settings, Logs.
pub fn loggable(url: &Url) -> String {
    let mut u = url.clone();
    let _ = u.set_username("");
    let _ = u.set_password(None);
    u.set_query(None);
    u.set_fragment(None);
    u.to_string()
}

/// [`loggable`] for an address that is a string (a configured endpoint); something that is
/// not a URL is not repeated.
pub fn loggable_str(raw: &str) -> String {
    Url::parse(raw).map_or_else(|_| "(not a URL)".to_string(), |u| loggable(&u))
}

/// Check a URL's syntax (not its address): length, http/https, host, no user info.
/// Bad syntax is 400; another scheme is 422 `url_not_allowed`.
pub fn check_url(raw: &str) -> AppResult<Url> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(AppError::BadRequest("source=url needs `url`".into()));
    }
    if raw.chars().count() > MAX_URL_CHARS {
        return Err(AppError::BadRequest(format!("the URL is longer than {MAX_URL_CHARS} characters")));
    }
    let url = Url::parse(raw).map_err(|_| AppError::BadRequest("`url` is not a valid absolute URL (http:// or https://)".into()))?;
    check_parsed(&url).map_err(|e| match e {
        // a bad first URL is the client's mistake
        AppError::UrlNotAllowed(m) if !url.username().is_empty() || url.password().is_some() => AppError::BadRequest(m),
        e => e,
    })?;
    Ok(url)
}

/// Scheme, host and user-info rules for a parsed URL (first URL and redirect targets).
fn check_parsed(url: &Url) -> AppResult<()> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(AppError::UrlNotAllowed(format!("only http and https addresses can be fetched, not {}:", url.scheme())));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(AppError::UrlNotAllowed("addresses with a user name or password are not fetched".into()));
    }
    if url.host().is_none() {
        return Err(AppError::BadRequest("the URL has no host".into()));
    }
    Ok(())
}

/// Is `ip` a public unicast address?
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => v4_public(a),
        IpAddr::V6(a) => {
            if let Some(v4) = a.to_ipv4_mapped() {
                return v4_public(v4);
            }
            v6_public(a)
        }
    }
}

fn v4_public(a: Ipv4Addr) -> bool {
    let o = a.octets();
    let n = u32::from(a);
    let in_net = |base: [u8; 4], prefix: u32| {
        let mask = if prefix == 0 { 0 } else { u32::MAX << (32 - prefix) };
        (n & mask) == (u32::from(Ipv4Addr::from(base)) & mask)
    };
    !(o[0] == 0                                  // "this network", unspecified
        || o[0] == 10                            // private
        || in_net([100, 64, 0, 0], 10)           // carrier-grade NAT
        || o[0] == 127                           // loopback
        || in_net([169, 254, 0, 0], 16)          // link-local (cloud metadata)
        || in_net([172, 16, 0, 0], 12)           // private
        || in_net([192, 0, 0, 0], 24)            // IETF protocol assignments
        || in_net([192, 0, 2, 0], 24)            // documentation
        || in_net([192, 88, 99, 0], 24)          // 6to4 relay anycast
        || in_net([192, 168, 0, 0], 16)          // private
        || in_net([198, 18, 0, 0], 15)           // benchmarking
        || in_net([198, 51, 100, 0], 24)         // documentation
        || in_net([203, 0, 113, 0], 24)          // documentation
        || o[0] >= 224) // multicast, reserved, broadcast
}

fn v6_public(a: Ipv6Addr) -> bool {
    let s = a.segments();
    let n = u128::from(a);
    let in_net = |base: u128, prefix: u32| {
        let mask = if prefix == 0 { 0 } else { u128::MAX << (128 - prefix) };
        (n & mask) == (base & mask)
    };
    let embedded_v4 = |bits: u32| Ipv4Addr::from(((n >> bits) & 0xFFFF_FFFF) as u32);
    // only global unicast (2000::/3) can be public
    if s[0] & 0xE000 != 0x2000 {
        // NAT64 well-known prefix 64:ff9b::/96 carries an IPv4 address
        if in_net(0x0064_ff9b_0000_0000_0000_0000_0000_0000, 96) {
            return v4_public(embedded_v4(0));
        }
        // ::/96 (IPv4-compatible, unspecified, loopback), fc00::/7, fe80::/10, fec0::/10,
        // ff00::/8, 64:ff9b:1::/48, 100::/64 and the rest outside 2000::/3
        return false;
    }
    if in_net(0x2001_0db8 << 96, 32) {
        return false; // documentation
    }
    if in_net(0x2001_0000 << 96, 23) {
        return false; // IETF protocol assignments, Teredo (2001::/32), ORCHID
    }
    if in_net(0x2002 << 112, 16) {
        return v4_public(embedded_v4(80)); // 6to4 carries an IPv4 address
    }
    true
}

/// The refusal for a host with an address that is not allowed.
fn refused(host: &str, setting: &str) -> AppError {
    AppError::UrlNotAllowed(format!("{host} resolves to a private, loopback or link-local address; only public addresses are fetched ({setting})"))
}

/// Resolve `host` and check every address with `allowed` (normally [`is_public`]). Returns
/// the first address. A host that does not resolve is `fetch_failed`; one with an address
/// that is not allowed is `url_not_allowed`, naming `setting` as the switch that allows it.
/// Shared by the recipe page fetch (for IP literals), the URL batch import's up-front check
/// and the import from a git repository.
pub async fn check_host(host: url::Host<&str>, port: u16, allowed: &(dyn Fn(IpAddr) -> bool + Sync), setting: &str) -> AppResult<SocketAddr> {
    match host {
        url::Host::Ipv4(a) => {
            let ip = IpAddr::V4(a);
            if allowed(ip) { Ok(SocketAddr::new(ip, port)) } else { Err(refused(&a.to_string(), setting)) }
        }
        url::Host::Ipv6(a) => {
            let ip = IpAddr::V6(a);
            if allowed(ip) { Ok(SocketAddr::new(ip, port)) } else { Err(refused(&format!("[{a}]"), setting)) }
        }
        url::Host::Domain(d) => {
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((d, port))
                .await
                .map_err(|_| AppError::FetchFailed(format!("the host name {d} could not be resolved")))?
                .collect();
            if addrs.is_empty() {
                return Err(AppError::FetchFailed(format!("the host name {d} has no address")));
            }
            if addrs.iter().any(|a| !allowed(a.ip())) {
                return Err(refused(d, setting));
            }
            Ok(addrs[0])
        }
    }
}

/// Check an IP-literal host before a request (the client's resolver never sees literals).
/// A host name is left to the resolver, which checks it when a connection is opened.
async fn check_literal(url: &Url, s: &FetchSettings) -> AppResult<()> {
    let port = url.port_or_known_default().unwrap_or(80);
    let allowed = |ip: IpAddr| s.allowed(ip);
    match url.host() {
        Some(h @ (url::Host::Ipv4(_) | url::Host::Ipv6(_))) => check_host(h, port, &allowed, SETTING).await.map(|_| ()),
        Some(url::Host::Domain(d)) => {
            // the url crate turns every IPv4 spelling into Host::Ipv4; should a domain still
            // read as an address, the connector would dial it without asking the resolver
            match d.trim_start_matches('[').trim_end_matches(']').parse::<IpAddr>() {
                Ok(ip) if !s.allowed(ip) => Err(refused(d, SETTING)),
                _ => Ok(()),
            }
        }
        None => Err(AppError::BadRequest("the URL has no host".into())),
    }
}

/// Why the web-fetch resolver refused a name. Carried through reqwest's error source chain
/// and turned back into the [`AppError`] that [`check_host`] gives for the same case.
#[derive(Debug)]
enum Refusal {
    Unresolved(String),
    NoAddress(String),
    NotAllowed(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::Unresolved(h) => write!(f, "the host name {h} could not be resolved"),
            Refusal::NoAddress(h) => write!(f, "the host name {h} has no address"),
            Refusal::NotAllowed(h) => write!(f, "{h} resolves to an address that is not allowed"),
        }
    }
}

impl std::error::Error for Refusal {}

impl Refusal {
    fn to_app_error(&self) -> AppError {
        match self {
            Refusal::Unresolved(_) | Refusal::NoAddress(_) => AppError::FetchFailed(self.to_string()),
            Refusal::NotAllowed(h) => refused(h, SETTING),
        }
    }
}

/// The resolver's refusal somewhere in an error's source chain.
fn refusal_in<'a>(e: &'a (dyn std::error::Error + 'static)) -> Option<&'a Refusal> {
    let mut cur = Some(e);
    while let Some(err) = cur {
        if let Some(r) = err.downcast_ref::<Refusal>() {
            return Some(r);
        }
        cur = err.source();
    }
    None
}

type LookupFuture = Pin<Box<dyn Future<Output = std::io::Result<Vec<IpAddr>>> + Send>>;

/// Name lookup behind the checking resolver: the system resolver, or a stub in tests.
trait Lookup: Send + Sync + 'static {
    fn lookup(&self, host: String) -> LookupFuture;
}

struct SystemLookup;

impl Lookup for SystemLookup {
    fn lookup(&self, host: String) -> LookupFuture {
        Box::pin(async move { Ok(tokio::net::lookup_host((host.as_str(), 0)).await?.map(|a| a.ip()).collect()) })
    }
}

/// The web-fetch clients' resolver: resolves a name, refuses it when ANY address is not
/// allowed by the client's policy, and otherwise hands the connector exactly the checked
/// addresses (with port 0, which the connector replaces by the URL's port).
struct CheckingResolver {
    lookup: Arc<dyn Lookup>,
    allow_private: bool,
    extra_allowed: Vec<IpAddr>,
}

impl reqwest::dns::Resolve for CheckingResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_string();
        let answer = self.lookup.lookup(host.clone());
        let allow_private = self.allow_private;
        let extra = self.extra_allowed.clone();
        Box::pin(async move {
            type BoxError = Box<dyn std::error::Error + Send + Sync>;
            let ips = answer.await.map_err(|_| Box::new(Refusal::Unresolved(host.clone())) as BoxError)?;
            if ips.is_empty() {
                return Err(Box::new(Refusal::NoAddress(host)) as BoxError);
            }
            if ips.iter().any(|ip| !ip_allowed(allow_private, &extra, *ip)) {
                tracing::info!(host = %host, "draft: host name refused, it resolves to an address that is not allowed");
                return Err(Box::new(Refusal::NotAllowed(host)) as BoxError);
            }
            let addrs: reqwest::dns::Addrs = Box::new(ips.into_iter().map(|ip| SocketAddr::new(ip, 0)));
            Ok(addrs)
        })
    }
}

/// A web-fetch client for one address policy.
fn web_client(lookup: &Arc<dyn Lookup>, allow_private: bool, extra_allowed: Vec<IpAddr>) -> AppResult<reqwest::Client> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .user_agent(USER_AGENT)
        .http1_only()
        .dns_resolver(Arc::new(CheckingResolver { lookup: lookup.clone(), allow_private, extra_allowed }))
        .connect_timeout(CONNECT_TIMEOUT)
        .pool_idle_timeout(POOL_IDLE_TIMEOUT)
        .pool_max_idle_per_host(POOL_MAX_IDLE_PER_HOST)
        .build()
        .map_err(|e| AppError::Internal(format!("http client: {e}")))
}

/// One client per policy. Never one client for two policies: a pooled connection opened
/// under "private allowed" must not serve a "public only" request.
struct Clients {
    public: reqwest::Client,
    private: reqwest::Client,
    lookup: Arc<dyn Lookup>,
}

impl Clients {
    fn new(lookup: Arc<dyn Lookup>) -> AppResult<Self> {
        Ok(Self { public: web_client(&lookup, false, vec![])?, private: web_client(&lookup, true, vec![])?, lookup })
    }

    /// The client for these settings: a shared one, or a one-off for `extra_allowed`.
    fn for_settings(&self, s: &FetchSettings) -> AppResult<reqwest::Client> {
        if !s.extra_allowed.is_empty() {
            web_client(&self.lookup, s.allow_private, s.extra_allowed.clone())
        } else if s.allow_private {
            Ok(self.private.clone())
        } else {
            Ok(self.public.clone())
        }
    }
}

/// The process-wide web-fetch clients, built on first use (off the async workers, since
/// building loads the system CA bundle). They are built once: fetches that arrive while the
/// first one builds them wait for that build instead of each making their own (many at once
/// take seconds each, where one takes a tenth of a second). A failed build is not remembered.
async fn shared_clients() -> AppResult<&'static Clients> {
    static SHARED: tokio::sync::OnceCell<Clients> = tokio::sync::OnceCell::const_new();
    SHARED
        .get_or_try_init(|| async { tokio::task::spawn_blocking(|| Clients::new(Arc::new(SystemLookup))).await.map_err(|e| AppError::Internal(format!("http client: {e}")))? })
        .await
}

/// Which clients a fetch uses.
#[derive(Clone, Copy)]
enum Via {
    /// The process-wide clients (production).
    Shared,
    /// Clients with a stub resolver.
    #[cfg(test)]
    Clients(&'static Clients),
    /// The old path: resolve with [`check_host`], then a new client pinned to the checked
    /// address for every hop. Kept to compare the two.
    #[cfg(test)]
    Legacy,
}

/// How one fetch sends its requests.
enum Hop {
    Client(reqwest::Client),
    #[cfg(test)]
    Legacy,
}

impl Via {
    async fn hop(self, s: &FetchSettings) -> AppResult<Hop> {
        match self {
            Via::Shared => Ok(Hop::Client(shared_clients().await?.for_settings(s)?)),
            #[cfg(test)]
            Via::Clients(c) => Ok(Hop::Client(c.for_settings(s)?)),
            #[cfg(test)]
            Via::Legacy => Ok(Hop::Legacy),
        }
    }
}

impl Hop {
    /// The request for `url`, after the checks that must come before it.
    async fn request(&self, url: &Url, s: &FetchSettings) -> AppResult<reqwest::RequestBuilder> {
        match self {
            Hop::Client(client) => {
                check_literal(url, s).await?;
                // no reqwest timeout: the caller's one time limit (`timeout`, per call) wraps the
                // whole fetch, connecting, every hop and the body included; a second timer of the
                // same length would race it and change the error text
                Ok(client.get(url.clone()))
            }
            #[cfg(test)]
            Hop::Legacy => {
                let addr = legacy::checked_address(url, s).await?;
                Ok(legacy::client_for(url, addr, s)?.get(url.clone()))
            }
        }
    }

    /// After the response head: the connection's peer must be allowed too.
    fn check_peer(&self, url: &Url, res: &reqwest::Response, s: &FetchSettings) -> AppResult<()> {
        match self {
            Hop::Client(_) => match res.remote_addr() {
                Some(a) if s.allowed(a.ip()) => Ok(()),
                peer => {
                    tracing::warn!(url = %loggable(url), peer = ?peer, "draft: response from an address that is not allowed");
                    Err(refused(url.host_str().unwrap_or(""), SETTING))
                }
            },
            #[cfg(test)]
            Hop::Legacy => Ok(()),
        }
    }
}

#[cfg(test)]
mod legacy {
    use super::*;

    /// Resolve the URL's host and check every address. Returns the address to connect to.
    pub(super) async fn checked_address(url: &Url, s: &FetchSettings) -> AppResult<SocketAddr> {
        let port = url.port_or_known_default().unwrap_or(80);
        let host = url.host().ok_or_else(|| AppError::BadRequest("the URL has no host".into()))?;
        check_host(host, port, &|ip| s.allowed(ip), SETTING).await
    }

    pub(super) fn client_for(url: &Url, addr: SocketAddr, s: &FetchSettings) -> AppResult<reqwest::Client> {
        let mut b = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .user_agent(USER_AGENT)
            .connect_timeout(s.timeout)
            .pool_max_idle_per_host(0);
        if let Some(url::Host::Domain(d)) = url.host() {
            // pin the connection to the checked address (TLS still verifies the host name)
            b = b.resolve(d, addr);
        }
        b.build().map_err(|e| AppError::Internal(format!("http client: {e}")))
    }
}

fn is_html(content_type: Option<&str>) -> bool {
    let Some(ct) = content_type else { return false };
    let mime = ct.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    mime == "text/html" || mime == "application/xhtml+xml"
}

fn charset(content_type: Option<&str>) -> Option<String> {
    content_type?.split(';').skip(1).find_map(|p| {
        let (k, v) = p.split_once('=')?;
        (k.trim().eq_ignore_ascii_case("charset")).then(|| v.trim().trim_matches('"').to_ascii_lowercase())
    })
}

fn decode(bytes: &[u8], charset: Option<&str>) -> String {
    match charset {
        Some("iso-8859-1" | "latin1" | "latin-1" | "windows-1252" | "cp1252" | "iso-8859-15") => bytes.iter().map(|&b| b as char).collect(),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// Fetch an HTML page under the rules of this module.
pub async fn fetch_page(raw: &str, s: &FetchSettings) -> AppResult<Page> {
    fetch_page_via(Via::Shared, raw, s).await
}

async fn fetch_page_via(via: Via, raw: &str, s: &FetchSettings) -> AppResult<Page> {
    let first = check_url(raw)?;
    let limit = s.timeout;
    // before the clock starts: the time limit is for the server that is asked, and the first
    // fetch after a start waits here until the clients are built
    let hop = via.hop(s).await?;
    match tokio::time::timeout(limit, fetch_inner(first, s, &hop)).await {
        Ok(r) => r,
        Err(_) => Err(AppError::FetchFailed(format!("the page did not load within {} s (DRAFT_FETCH_TIMEOUT_SECS)", limit.as_secs()))),
    }
}

/// What is fetched: the noun in messages and the `Accept` header.
#[derive(Clone, Copy)]
enum Kind {
    Page,
    Picture,
}

impl Kind {
    fn noun(self) -> &'static str {
        match self {
            Kind::Page => "page",
            Kind::Picture => "picture",
        }
    }

    fn accept(self) -> &'static str {
        match self {
            Kind::Page => "text/html,application/xhtml+xml;q=0.9,*/*;q=0.1",
            Kind::Picture => "image/jpeg,image/png,image/webp;q=0.9,*/*;q=0.1",
        }
    }
}

/// The error for a failed request. A refusal by the resolver becomes what [`check_host`]
/// gives for the same host (422 `url_not_allowed`, or `fetch_failed` for a name that does
/// not resolve), whatever is fetched.
fn send_error(e: reqwest::Error, url: &Url, kind: Kind) -> AppError {
    if let Some(r) = refusal_in(&e) {
        return r.to_app_error();
    }
    // the text of the error repeats the whole address, query included
    let e = e.without_url();
    match kind {
        Kind::Page => {
            tracing::info!(url = %loggable(url), error = %e, "draft: page request failed");
            if e.is_timeout() {
                AppError::FetchFailed("the page did not answer in time".into())
            } else if e.is_connect() {
                AppError::FetchFailed("could not connect to the page's server".into())
            } else {
                AppError::FetchFailed("the page request failed".into())
            }
        }
        Kind::Picture => AppError::FetchFailed("the picture request failed".into()),
    }
}

/// GET `url`, following at most [`MAX_REDIRECTS`] redirects by hand so that every hop's
/// address is checked. Returns the final address and its successful response.
async fn get_following_redirects(mut url: Url, s: &FetchSettings, kind: Kind, hop: &Hop) -> AppResult<(Url, reqwest::Response)> {
    let what = kind.noun();
    url.set_fragment(None);
    let mut hops = 0;
    loop {
        let req = hop.request(&url, s).await?;
        tracing::info!(url = %loggable(&url), hop = hops, "draft: fetching {what}");
        let res = req.header(reqwest::header::ACCEPT, kind.accept()).send().await.map_err(|e| send_error(e, &url, kind))?;
        hop.check_peer(&url, &res, s)?;
        let status = res.status();
        if status.is_redirection() && status != reqwest::StatusCode::NOT_MODIFIED {
            if hops >= MAX_REDIRECTS {
                return Err(AppError::FetchFailed(format!("the {what} redirected more than {MAX_REDIRECTS} times")));
            }
            let loc = res
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| AppError::FetchFailed(format!("the {what} answered {status} without a Location")))?;
            let mut next = url.join(loc).map_err(|_| AppError::FetchFailed(format!("the {what} redirected to an invalid address")))?;
            next.set_fragment(None);
            check_parsed(&next)?;
            if next.as_str().chars().count() > MAX_URL_CHARS {
                return Err(AppError::FetchFailed(format!("the {what} redirected to an overlong address")));
            }
            url = next;
            hops += 1;
            continue;
        }
        if !status.is_success() {
            return Err(AppError::FetchFailed(format!("the {what} answered HTTP {}", status.as_u16())));
        }
        return Ok((url, res));
    }
}

async fn fetch_inner(url: Url, s: &FetchSettings, hop: &Hop) -> AppResult<Page> {
    let (url, res) = get_following_redirects(url, s, Kind::Page, hop).await?;
    let ct = res.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).map(str::to_string);
    if !is_html(ct.as_deref()) {
        return Err(AppError::FetchFailed(format!(
            "the address did not return an HTML page (content type {})",
            ct.as_deref().map(|c| c.split(';').next().unwrap_or("").trim().to_string()).filter(|c| !c.is_empty()).unwrap_or_else(|| "missing".into())
        )));
    }
    let max = s.max_bytes;
    let buf = read_capped(res, max).await.map_err(|e| match e {
        BodyError::TooLarge => AppError::FetchFailed(format!("the page is larger than {max} bytes (DRAFT_FETCH_MAX_BYTES)")),
        BodyError::Read(_) => AppError::FetchFailed("the page could not be read completely".into()),
    })?;
    tracing::info!(url = %loggable(&url), bytes = buf.len(), "draft: page fetched");
    Ok(Page { url, html: decode(&buf, charset(ct.as_deref()).as_deref()) })
}

/// Fetch a picture (a recipe page's `image`) under the same address, redirect and time rules
/// as a page: at most `max` bytes, and only JPEG, PNG or WebP by magic number (the content
/// type the server claims is not trusted). Returns the bytes and their type.
pub async fn fetch_image(raw: &str, s: &FetchSettings, max: usize) -> AppResult<(crate::images::MediaType, Vec<u8>)> {
    fetch_image_via(Via::Shared, raw, s, max).await
}

async fn fetch_image_via(via: Via, raw: &str, s: &FetchSettings, max: usize) -> AppResult<(crate::images::MediaType, Vec<u8>)> {
    let first = check_url(raw)?;
    let hop = via.hop(s).await?; // not on the clock, see `fetch_page_via`
    match tokio::time::timeout(s.timeout, fetch_image_inner(first, s, max, &hop)).await {
        Ok(r) => r,
        Err(_) => Err(AppError::FetchFailed(format!("the picture did not load within {} s", s.timeout.as_secs()))),
    }
}

async fn fetch_image_inner(url: Url, s: &FetchSettings, max: usize, hop: &Hop) -> AppResult<(crate::images::MediaType, Vec<u8>)> {
    let (url, res) = get_following_redirects(url, s, Kind::Picture, hop).await?;
    let buf = read_capped(res, max).await.map_err(|e| match e {
        BodyError::TooLarge => AppError::PayloadTooLarge(format!("the picture is larger than {max} bytes (IMAGE_MAX_BYTES)")),
        BodyError::Read(_) => AppError::FetchFailed("the picture could not be read completely".into()),
    })?;
    let mt = crate::images::sniff(&buf).ok_or_else(|| AppError::BadRequest("the picture is not a JPEG, PNG or WebP file".into()))?;
    tracing::info!(url = %loggable(&url), bytes = buf.len(), "draft: picture fetched");
    Ok((mt, buf))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_classes() {
        for bad in [
            "0.0.0.0", "127.0.0.1", "127.8.9.10", "10.1.2.3", "172.16.0.1", "172.31.255.255", "192.168.1.1", "169.254.169.254", "100.64.0.1", "224.0.0.1",
            "255.255.255.255", "240.0.0.1", "192.0.2.1", "198.18.0.1", "::", "::1", "::ffff:127.0.0.1", "::ffff:10.0.0.1", "::ffff:169.254.169.254", "::127.0.0.1",
            "fc00::1", "fd12:3456::1", "fe80::1", "fec0::1", "ff02::1", "64:ff9b::a00:1", "2002:a00:1::", "2001:db8::1", "2001::1", "100::1",
        ] {
            let ip: IpAddr = bad.parse().unwrap();
            assert!(!is_public(ip), "{bad} must not be public");
        }
        for good in ["8.8.8.8", "1.1.1.1", "172.32.0.1", "93.184.216.34", "2606:4700::1111", "2a00:1450:4001::200e", "::ffff:8.8.8.8", "64:ff9b::808:808", "2002:808:808::"] {
            let ip: IpAddr = good.parse().unwrap();
            assert!(is_public(ip), "{good} is public");
        }
    }

    #[test]
    fn url_syntax() {
        assert!(check_url("https://example.com/r?x=1#top").is_ok());
        assert!(matches!(check_url("ftp://example.com/").unwrap_err(), AppError::UrlNotAllowed(_)));
        assert!(matches!(check_url("file:///etc/passwd").unwrap_err(), AppError::UrlNotAllowed(_)));
        assert!(matches!(check_url("javascript:alert(1)").unwrap_err(), AppError::UrlNotAllowed(_)));
        assert!(matches!(check_url("https://user:pw@example.com/").unwrap_err(), AppError::BadRequest(_)));
        assert!(matches!(check_url("not a url").unwrap_err(), AppError::BadRequest(_)));
        assert!(matches!(check_url(&format!("https://e.com/{}", "a".repeat(2000))).unwrap_err(), AppError::BadRequest(_)));
        assert_eq!(loggable(&Url::parse("https://e.com/p?token=secret#f").unwrap()), "https://e.com/p");
        assert_eq!(loggable(&Url::parse("https://me:pw@e.com/v1?key=k").unwrap()), "https://e.com/v1");
        assert_eq!(loggable_str("https://tok@ai.example.org:8443/v1"), "https://ai.example.org:8443/v1");
        assert_eq!(loggable_str("not a url"), "(not a URL)");
        assert!(is_html(Some("text/html; charset=utf-8")) && is_html(Some("application/xhtml+xml")) && !is_html(Some("application/json")) && !is_html(None));
        assert_eq!(decode(&[0x63, 0x61, 0x66, 0xE9], Some("iso-8859-1")), "café");
    }

    // ---- the shared web-fetch clients (plan 4.3 item 1) ----
    //
    // Every test below talks to local listeners or stub resolvers; nothing reaches the
    // internet. Addresses that would leave the machine are refused before any connection.

    use std::io;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A blocking HTTP/1.1 test server (plain or TLS) that counts accepted connections.
    mod server {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::{SocketAddr, TcpListener};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        pub const PNG: [u8; 12] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0];

        pub struct Server {
            pub addr: SocketAddr,
            accepts: Arc<AtomicUsize>,
        }

        impl Server {
            pub fn port(&self) -> u16 {
                self.addr.port()
            }
            pub fn accepts(&self) -> usize {
                self.accepts.load(Ordering::SeqCst)
            }
        }

        pub fn start(listener: TcpListener, tls: Option<native_tls::TlsAcceptor>) -> Server {
            let addr = listener.local_addr().unwrap();
            let accepts = Arc::new(AtomicUsize::new(0));
            let counter = accepts.clone();
            let tls = tls.map(Arc::new);
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    let Ok(stream) = stream else { continue };
                    counter.fetch_add(1, Ordering::SeqCst);
                    let _ = stream.set_nodelay(true);
                    let tls = tls.clone();
                    std::thread::spawn(move || match tls {
                        Some(acceptor) => {
                            if let Ok(s) = acceptor.accept(stream) {
                                serve_conn(s)
                            }
                        }
                        None => serve_conn(stream),
                    });
                }
            });
            Server { addr, accepts }
        }

        pub fn plain(ip: &str) -> Server {
            start(TcpListener::bind((ip, 0)).unwrap(), None)
        }

        /// Listeners on 127.0.0.1 and 127.0.0.2 with the same port.
        pub fn same_port_pair() -> (Server, Server) {
            loop {
                let second = TcpListener::bind("127.0.0.2:0").unwrap();
                let port = second.local_addr().unwrap().port();
                if let Ok(first) = TcpListener::bind(("127.0.0.1", port)) {
                    return (start(first, None), start(second, None));
                }
            }
        }

        fn serve_conn<S: Read + Write>(s: S) {
            let mut r = BufReader::new(s);
            loop {
                let mut line = String::new();
                if r.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                let target = line.split_whitespace().nth(1).unwrap_or("/").to_string();
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).unwrap_or(0) == 0 {
                        return;
                    }
                    if h == "\r\n" || h == "\n" {
                        break;
                    }
                }
                let (head, body, close) = route(&target);
                // one write per response, so no Nagle / delayed-ACK stall skews the timings
                let mut out = format!("{head}Content-Length: {}\r\n{}\r\n", body.len(), if close { "Connection: close\r\n" } else { "" }).into_bytes();
                out.extend_from_slice(&body);
                let w = r.get_mut();
                if w.write_all(&out).is_err() || w.flush().is_err() || close {
                    return;
                }
            }
        }

        /// `/page`, `/close` (the same with `Connection: close`), `/img`, `/r/<n>` (n redirects
        /// to `/r/0`), `/to?<location>` and `/toc?<location>` (a redirect, the latter closing).
        fn route(target: &str) -> (String, Vec<u8>, bool) {
            let page = |close| ("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n".to_string(), b"<html><body>ok</body></html>".to_vec(), close);
            let redirect = |loc: &str, close| (format!("HTTP/1.1 302 Found\r\nLocation: {loc}\r\n"), Vec::new(), close);
            if let Some(loc) = target.strip_prefix("/to?") {
                return redirect(loc, false);
            }
            if let Some(loc) = target.strip_prefix("/toc?") {
                return redirect(loc, true);
            }
            if let Some(n) = target.strip_prefix("/r/") {
                let n: u32 = n.parse().unwrap_or(0);
                return if n == 0 { page(false) } else { redirect(&format!("/r/{}", n - 1), false) };
            }
            match target {
                "/close" => page(true),
                "/img" => ("HTTP/1.1 200 OK\r\nContent-Type: image/png\r\n".into(), PNG.to_vec(), false),
                _ => page(false),
            }
        }
    }

    /// A resolver stub: `answer(host, call number)`.
    struct Stub {
        calls: AtomicUsize,
        answer: Box<dyn Fn(&str, usize) -> io::Result<Vec<IpAddr>> + Send + Sync>,
    }

    impl Lookup for Stub {
        fn lookup(&self, host: String) -> LookupFuture {
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            let r = (self.answer)(&host, n);
            Box::pin(async move { r })
        }
    }

    impl Stub {
        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    /// Web-fetch clients (the same construction as the shared ones) over a stub resolver.
    fn stub_clients(answer: impl Fn(&str, usize) -> io::Result<Vec<IpAddr>> + Send + Sync + 'static) -> (&'static Clients, Arc<Stub>) {
        let stub = Arc::new(Stub { calls: AtomicUsize::new(0), answer: Box::new(answer) });
        let clients = Box::leak(Box::new(Clients::new(stub.clone() as Arc<dyn Lookup>).unwrap()));
        (clients, stub)
    }

    fn ips(list: &[&str]) -> Vec<IpAddr> {
        list.iter().map(|a| a.parse().unwrap()).collect()
    }

    fn nx() -> io::Result<Vec<IpAddr>> {
        Err(io::Error::new(io::ErrorKind::NotFound, "no such name"))
    }

    fn settings(allow_private: bool, extra: &[&str]) -> FetchSettings {
        FetchSettings { max_bytes: 1 << 20, timeout: Duration::from_secs(5), allow_private, extra_allowed: ips(extra) }
    }

    fn not_allowed(e: &AppError) -> bool {
        matches!(e, AppError::UrlNotAllowed(_)) && e.status().as_u16() == 422 && e.code() == "url_not_allowed"
    }

    /// Literal hosts that must be refused; the loopback ones point at the test server's port,
    /// so a connection that got through would be counted.
    fn refused_literals(p: u16) -> Vec<String> {
        let mut v: Vec<String> = [
            "127.0.0.1", "127.8.9.10", "2130706433", "0x7f000001", "017700000001", "0x7f.1", "0177.0.0.1", "127.1", "0", "0.0.0.0", "[::1]", "[::]", "[::ffff:127.0.0.1]",
            "[::ffff:7f00:1]", "[::127.0.0.1]", "[64:ff9b::7f00:1]", "[2002:7f00:1::]", "localhost",
        ]
        .iter()
        .flat_map(|h| [format!("http://{h}:{p}/page"), format!("https://{h}:{p}/page")])
        .collect();
        v.extend(
            [
                "http://169.254.169.254/latest/meta-data/",
                "http://2852039166/latest/meta-data/", // 169.254.169.254 in decimal
                "http://0xa9.0xfe.0xa9.0xfe/",
                "http://[fd00:ec2::254]/latest/meta-data/",
                "http://[::ffff:169.254.169.254]/",
                "http://[::ffff:a9fe:a9fe]/",
                "http://[64:ff9b::a9fe:a9fe]/",
                "http://[2002:a9fe:a9fe::]/",
                "http://100.100.100.200/latest/meta-data/",
                "http://[fe80::1]/",
                "http://169.254.1.1/",
                "http://10.0.0.1/",
                "http://012.0.0.1/",
                "http://172.16.0.1/",
                "http://192.168.1.1/",
                "http://100.64.0.1/",
                "http://[fc00::1]/",
                "http://[fd12:3456::1]/",
                "http://[fec0::1]/",
                "http://224.0.0.1/",
                "http://[ff02::1]/",
                "http://255.255.255.255/",
                "http://240.0.0.1/",
                "http://192.0.2.1/",
                "http://[2001:db8::1]/",
            ]
            .iter()
            .map(|s| s.to_string()),
        );
        v
    }

    #[tokio::test]
    async fn literal_addresses_are_refused_on_every_path() {
        let srv = server::plain("127.0.0.1");
        let public = settings(false, &[]);
        let one_off = settings(false, &["127.0.0.2"]);
        for url in refused_literals(srv.port()) {
            for (name, via, s) in [("shared public", Via::Shared, &public), ("one-off", Via::Shared, &one_off), ("legacy", Via::Legacy, &public)] {
                let e = fetch_page_via(via, &url, s).await.unwrap_err();
                assert!(not_allowed(&e), "{name}: {url}: {e:?}");
                let e = fetch_image_via(via, &url, s, 1 << 20).await.unwrap_err();
                assert!(not_allowed(&e), "{name} (picture): {url}: {e:?}");
            }
        }
        assert_eq!(srv.accepts(), 0, "no connection may reach the server");
        // IPv6 zone ids do not parse at all
        for url in ["http://[fe80::1%25eth0]/", "http://[fe80::1%eth0]/"] {
            for via in [Via::Shared, Via::Legacy] {
                assert!(matches!(fetch_page_via(via, url, &public).await.unwrap_err(), AppError::BadRequest(_)), "{url}");
            }
        }
    }

    #[tokio::test]
    async fn allowed_literals_are_fetched_on_every_path() {
        let srv = server::plain("127.0.0.1");
        let p = srv.port();
        for (name, via, s) in [("one-off", Via::Shared, settings(false, &["127.0.0.1"])), ("shared private", Via::Shared, settings(true, &[])), ("legacy", Via::Legacy, settings(false, &["127.0.0.1"]))] {
            for url in [format!("http://127.0.0.1:{p}/page"), format!("http://2130706433:{p}/r/2"), format!("http://0x7f.1:{p}/page")] {
                let page = fetch_page_via(via, &url, &s).await.unwrap_or_else(|e| panic!("{name}: {url}: {e:?}"));
                assert!(page.html.contains("ok"), "{name}: {url}");
            }
            let (mt, bytes) = fetch_image_via(via, &format!("http://127.0.0.1:{p}/img"), &s, 1 << 20).await.unwrap();
            assert_eq!((mt, bytes), (crate::images::MediaType::Png, server::PNG.to_vec()), "{name}");
        }
    }

    #[tokio::test]
    async fn a_name_with_any_forbidden_answer_is_refused() {
        let srv = server::plain("127.0.0.1");
        let p = srv.port();
        let (clients, stub) = stub_clients(|host, _| match host {
            "ok.test" => Ok(ips(&["127.0.0.1"])),
            "mixed.test" => Ok(ips(&["127.0.0.1", "10.0.0.1"])),
            "mixed-first.test" => Ok(ips(&["192.168.0.1", "127.0.0.1"])),
            "mixed6.test" => Ok(ips(&["127.0.0.1", "::ffff:169.254.169.254"])),
            "public-and-private.test" => Ok(ips(&["93.184.216.34", "127.0.0.1"])),
            "metadata.test" => Ok(ips(&["169.254.169.254"])),
            "empty.test" => Ok(vec![]),
            _ => nx(),
        });
        let one_off = settings(false, &["127.0.0.1"]);
        let public = settings(false, &[]);
        let page = fetch_page_via(Via::Clients(clients), &format!("http://ok.test:{p}/page"), &one_off).await.unwrap();
        assert!(page.html.contains("ok"));
        for host in ["mixed.test", "mixed-first.test", "mixed6.test", "metadata.test"] {
            for s in [&one_off, &public] {
                let e = fetch_page_via(Via::Clients(clients), &format!("http://{host}:{p}/page"), s).await.unwrap_err();
                assert!(not_allowed(&e), "{host}: {e:?}");
                assert_eq!(e.to_string(), refused(host, SETTING).to_string(), "the same message as check_host");
                let e = fetch_image_via(Via::Clients(clients), &format!("http://{host}:{p}/img"), s, 1 << 20).await.unwrap_err();
                assert!(not_allowed(&e), "{host} (picture): {e:?}");
            }
        }
        // a public answer next to a private one, under the shared public-only policy
        let e = fetch_page_via(Via::Clients(clients), "http://public-and-private.test/", &public).await.unwrap_err();
        assert!(not_allowed(&e), "{e:?}");
        // names that do not resolve keep check_host's 502 texts
        let e = fetch_page_via(Via::Clients(clients), "http://nx.test/", &public).await.unwrap_err();
        assert!(matches!(&e, AppError::FetchFailed(m) if m == "the host name nx.test could not be resolved"), "{e:?}");
        let e = fetch_page_via(Via::Clients(clients), "http://empty.test/", &public).await.unwrap_err();
        assert!(matches!(&e, AppError::FetchFailed(m) if m == "the host name empty.test has no address"), "{e:?}");
        assert_eq!(srv.accepts(), 1, "only ok.test connected");
        assert!(stub.calls() >= 12);
        // and the real resolver: localhost is loopback
        let e = fetch_page_via(Via::Shared, &format!("http://localhost:{p}/page"), &public).await.unwrap_err();
        assert!(not_allowed(&e), "{e:?}");
        assert_eq!(srv.accepts(), 1);
    }

    #[tokio::test]
    async fn dns_rebinding_cannot_reach_the_second_answer() {
        // 127.0.0.1 plays the public address (allowed), 127.0.0.2 the private one (refused)
        let (good, evil) = server::same_port_pair();
        let p = good.port();
        let rebinding = |host: &str, n: usize| if host == "rebind.test" { Ok(ips(&[if n == 0 { "127.0.0.1" } else { "127.0.0.2" }])) } else { nx() };
        let s = settings(false, &["127.0.0.1"]);

        // between two fetches: the first connection used answer 1, the next asks again
        let (clients, stub) = stub_clients(rebinding);
        fetch_page_via(Via::Clients(clients), &format!("http://rebind.test:{p}/close"), &s).await.unwrap();
        assert_eq!(stub.calls(), 1, "one lookup per connection, no separate check lookup");
        let e = fetch_page_via(Via::Clients(clients), &format!("http://rebind.test:{p}/page"), &s).await.unwrap_err();
        assert!(not_allowed(&e), "{e:?}");

        // within one fetch: a redirect hop that needs a new connection is checked again
        let (clients, stub) = stub_clients(rebinding);
        let e = fetch_page_via(Via::Clients(clients), &format!("http://rebind.test:{p}/toc?/page"), &s).await.unwrap_err();
        assert!(not_allowed(&e), "{e:?}");
        assert_eq!(stub.calls(), 2);

        // the same under a shared client's policy (public only, the private answer second)
        let (clients, _) = stub_clients(|host, n| if host == "rebind.test" { Ok(ips(&[if n == 0 { "127.0.0.1" } else { "127.0.0.2" }])) } else { nx() });
        let e = fetch_page_via(Via::Clients(clients), &format!("http://rebind.test:{p}/page"), &settings(false, &[])).await.unwrap_err();
        assert!(not_allowed(&e), "the first answer is refused by the public client too: {e:?}");

        assert_eq!(good.accepts(), 2);
        assert_eq!(evil.accepts(), 0, "the second answer was never dialled");
    }

    #[tokio::test]
    async fn redirects_to_forbidden_targets_are_refused() {
        let srv = server::plain("127.0.0.1");
        let other = server::plain("127.0.0.2");
        let (p, q) = (srv.port(), other.port());
        let s = settings(false, &["127.0.0.1"]);
        let targets = [
            "http://169.254.169.254/latest/meta-data/".to_string(),
            "http://[fd00:ec2::254]/latest/meta-data/".into(),
            "http://[::ffff:169.254.169.254]/".into(),
            "http://[::ffff:a9fe:a9fe]/".into(),
            "http://[64:ff9b::a9fe:a9fe]/".into(),
            "http://[fe80::a9fe:a9fe]/".into(),
            "http://100.100.100.200/latest/meta-data/".into(),
            "http://10.0.0.1/".into(),
            "http://192.168.0.1/".into(),
            format!("http://127.0.0.2:{q}/page"),
            format!("http://2130706434:{q}/page"),
            format!("http://0x7f.0.0.2:{q}/page"),
            format!("http://[::ffff:127.0.0.2]:{q}/page"),
        ];
        for t in &targets {
            for (name, via) in [("shared", Via::Shared), ("legacy", Via::Legacy)] {
                let e = fetch_page_via(via, &format!("http://127.0.0.1:{p}/to?{t}"), &s).await.unwrap_err();
                assert!(not_allowed(&e), "{name}: {t}: {e:?}");
                let e = fetch_image_via(via, &format!("http://127.0.0.1:{p}/to?{t}"), &s, 1 << 20).await.unwrap_err();
                assert!(not_allowed(&e), "{name} (picture): {t}: {e:?}");
            }
        }
        // a redirect to a name the resolver refuses is 422 as well, not 502. Names that resolve
        // to loopback are tested here on the stub resolver and not with the host's `localhost`:
        // where that resolves to 127.0.0.1 alone it is allowed by these settings, and rightly so.
        let (clients, _) = stub_clients(|host, _| match host {
            "ok.test" => Ok(ips(&["127.0.0.1"])),
            "meta.test" => Ok(ips(&["169.254.169.254"])),
            "meta6.test" => Ok(ips(&["fd00:ec2::254"])),
            "mapped.test" => Ok(ips(&["::ffff:a9fe:a9fe"])),
            "loopback2.test" => Ok(ips(&["127.0.0.2"])),
            "loopback6.test" => Ok(ips(&["::1"])),
            "localhost" => Ok(ips(&["127.0.0.1", "::1"])),
            // the forbidden address first, where the connector would dial it first
            "half.test" => Ok(ips(&["127.0.0.2", "127.0.0.1"])),
            _ => nx(),
        });
        for host in ["meta.test", "meta6.test", "mapped.test"] {
            let e = fetch_page_via(Via::Clients(clients), &format!("http://ok.test:{p}/to?http://{host}/latest/meta-data/"), &s).await.unwrap_err();
            assert!(not_allowed(&e), "{host}: {e:?}");
            let e = fetch_image_via(Via::Clients(clients), &format!("http://ok.test:{p}/to?http://{host}/x.png"), &s, 1 << 20).await.unwrap_err();
            assert!(not_allowed(&e), "{host} (picture): {e:?}");
        }
        // a name with a loopback address that is not allowed is refused, also when its other
        // address is the allowed 127.0.0.1; the loopback targets point at the second server
        for host in ["loopback2.test", "loopback6.test", "localhost", "half.test"] {
            for start in [format!("http://127.0.0.1:{p}"), format!("http://ok.test:{p}")] {
                let e = fetch_page_via(Via::Clients(clients), &format!("{start}/to?http://{host}:{q}/page"), &s).await.unwrap_err();
                assert!(not_allowed(&e), "{start} to {host}: {e:?}");
                let e = fetch_image_via(Via::Clients(clients), &format!("{start}/to?http://{host}:{q}/img"), &s, 1 << 20).await.unwrap_err();
                assert!(not_allowed(&e), "{start} to {host} (picture): {e:?}");
            }
        }
        assert_eq!(other.accepts(), 0);
        // while a name whose only address is the allowed one is followed
        let (clients, _) = stub_clients(|host, _| if host == "localhost" { Ok(ips(&["127.0.0.1"])) } else { nx() });
        let page = fetch_page_via(Via::Clients(clients), &format!("http://127.0.0.1:{p}/to?http://localhost:{p}/page"), &s).await.unwrap();
        assert_eq!(page.url.as_str(), format!("http://localhost:{p}/page"));
        // redirect count and syntax rules are unchanged
        let e = fetch_page_via(Via::Shared, &format!("http://127.0.0.1:{p}/r/6"), &s).await.unwrap_err();
        assert!(matches!(&e, AppError::FetchFailed(m) if m == "the page redirected more than 5 times"), "{e:?}");
        assert!(fetch_page_via(Via::Shared, &format!("http://127.0.0.1:{p}/r/5"), &s).await.is_ok());
        let e = fetch_page_via(Via::Shared, &format!("http://127.0.0.1:{p}/to?file:///etc/passwd"), &s).await.unwrap_err();
        assert!(not_allowed(&e), "{e:?}");
        let e = fetch_page_via(Via::Shared, &format!("http://127.0.0.1:{p}/to?http://u:pw@127.0.0.1:{p}/page"), &s).await.unwrap_err();
        assert!(not_allowed(&e), "{e:?}");
    }

    #[tokio::test]
    async fn resolver_refusal_travels_through_reqwest_as_a_typed_error() {
        let (clients, _) = stub_clients(|host, _| match host {
            "mixed.test" => Ok(ips(&["127.0.0.1", "10.0.0.1"])),
            _ => nx(),
        });
        let url = Url::parse("http://mixed.test:9/").unwrap();
        for client in [clients.public.clone(), clients.for_settings(&settings(false, &["127.0.0.1"])).unwrap()] {
            let e = client.get(url.clone()).send().await.unwrap_err();
            assert!(matches!(refusal_in(&e), Some(Refusal::NotAllowed(h)) if h == "mixed.test"), "{e:?}");
            let app = send_error(e, &url, Kind::Page);
            assert!(not_allowed(&app), "{app:?}");
            let e = client.get("http://nx.test:9/").send().await.unwrap_err();
            assert!(matches!(refusal_in(&e), Some(Refusal::Unresolved(_))), "{e:?}");
            assert!(matches!(send_error(e, &url, Kind::Picture), AppError::FetchFailed(m) if m == "the host name nx.test could not be resolved"));
        }
        // an ordinary connection failure is not mistaken for a refusal
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = closed.local_addr().unwrap().port();
        drop(closed);
        let e = fetch_page_via(Via::Shared, &format!("http://127.0.0.1:{port}/"), &settings(false, &["127.0.0.1"])).await.unwrap_err();
        assert!(matches!(&e, AppError::FetchFailed(m) if m == "could not connect to the page's server"), "{e:?}");
    }

    #[tokio::test]
    async fn pooled_connections_are_reused_by_the_shared_client() {
        let srv = server::plain("127.0.0.1");
        let s = settings(true, &[]);
        let url = format!("http://127.0.0.1:{}/page", srv.port());
        for _ in 0..20 {
            fetch_page_via(Via::Shared, &url, &s).await.unwrap();
            // let the finished connection go back to the pool before the next checkout
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(srv.accepts(), 1, "20 fetches over one connection");
        // the old path opened a connection per request
        let old = server::plain("127.0.0.1");
        let url = format!("http://127.0.0.1:{}/page", old.port());
        for _ in 0..3 {
            fetch_page_via(Via::Legacy, &url, &s).await.unwrap();
        }
        assert_eq!(old.accepts(), 3);
    }

    #[tokio::test]
    async fn pooled_connections_never_cross_policies() {
        let srv = server::plain("127.0.0.1");
        let (clients, stub) = stub_clients(|host, _| if host == "pool.test" { Ok(ips(&["127.0.0.1"])) } else { nx() });
        let url = format!("http://pool.test:{}/page", srv.port());
        let private = settings(true, &[]);
        let public = settings(false, &[]);
        fetch_page_via(Via::Clients(clients), &url, &private).await.unwrap();
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert_eq!((srv.accepts(), stub.calls()), (1, 1));
        // an idle connection to pool.test exists in the private client's pool; the public
        // client must not use it, so it resolves the name itself and refuses it
        let e = fetch_page_via(Via::Clients(clients), &url, &public).await.unwrap_err();
        assert!(not_allowed(&e), "{e:?}");
        assert_eq!((srv.accepts(), stub.calls()), (1, 2));
        // the private client still reuses its connection
        fetch_page_via(Via::Clients(clients), &url, &private).await.unwrap();
        assert_eq!((srv.accepts(), stub.calls()), (1, 2));
    }

    /// Runs this test binary again with only `test` selected and `env` set.
    fn run_child(test: &str, env: &[(&str, String)]) -> std::process::Output {
        let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", test, "--nocapture", "--test-threads=1", "--include-ignored"]);
        for k in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "http_proxy", "https_proxy", "all_proxy", "NO_PROXY", "no_proxy", "REQUEST_METHOD"] {
            cmd.env_remove(k);
        }
        for (k, v) in env {
            cmd.env(k, v);
        }
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "{test} failed:\n{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        out
    }

    #[test]
    fn proxy_environment_variables_are_ignored() {
        let proxy = server::plain("127.0.0.1");
        let purl = format!("http://127.0.0.1:{}", proxy.port());
        // (variable, proxied control requests: an ordinary reqwest client sends http, https)
        for (var, expected) in [("HTTP_PROXY", 1), ("HTTPS_PROXY", 1), ("ALL_PROXY", 2)] {
            let before = proxy.accepts();
            let lower = var.to_ascii_lowercase();
            let env = [(var, purl.clone()), (lower.as_str(), purl.clone()), ("SIMMER_FETCH_PROXY_CHILD", var.to_string())];
            let out = run_child("draft::fetch::tests::proxy_child", &env);
            assert!(String::from_utf8_lossy(&out.stdout).contains("proxy_child: done"), "the child ran");
            assert_eq!(proxy.accepts() - before, expected, "{var}: only the control requests went through the proxy");
        }
    }

    /// Run by [`proxy_environment_variables_are_ignored`] with proxy variables set.
    #[tokio::test]
    async fn proxy_child() {
        let Some(var) = std::env::var_os("SIMMER_FETCH_PROXY_CHILD") else { return };
        let target = server::plain("127.0.0.1");
        let p = target.port();
        // the web fetcher: every client, http and https (the latter fails at TLS, directly)
        for (via, s) in [(Via::Shared, settings(true, &[])), (Via::Shared, settings(false, &["127.0.0.1"])), (Via::Legacy, settings(true, &[]))] {
            fetch_page_via(via, &format!("http://127.0.0.1:{p}/page"), &s).await.unwrap();
            let e = fetch_page_via(via, &format!("https://127.0.0.1:{p}/page"), &s).await.unwrap_err();
            assert!(matches!(e, AppError::FetchFailed(_)), "{e:?}");
        }
        assert_eq!(target.accepts(), 6, "every request went straight to the target");
        // control: a default client does honour the variable
        let control = reqwest::Client::builder().timeout(Duration::from_secs(5)).build().unwrap();
        let _ = control.get(format!("http://127.0.0.1:{p}/page")).send().await;
        let _ = control.get(format!("https://127.0.0.1:{p}/page")).send().await;
        println!("proxy_child: done ({var:?})");
    }

    /// Before/after timing: `cargo test --lib bench_fetch -- --ignored --nocapture`.
    /// Uses a local TLS server whose certificate is added to the system CA bundle through
    /// `SSL_CERT_FILE` in a child process, so both paths verify it as in production.
    #[test]
    #[ignore]
    fn bench_fetch() {
        let dir = std::env::temp_dir().join(format!("simmer-fetch-bench-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let st = std::process::Command::new("openssl")
            .args(["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1", "-subj", "/CN=127.0.0.1", "-addext", "subjectAltName=IP:127.0.0.1"])
            .arg("-keyout")
            .arg(dir.join("key.pem"))
            .arg("-out")
            .arg(dir.join("cert.pem"))
            .output()
            .unwrap();
        assert!(st.status.success(), "{}", String::from_utf8_lossy(&st.stderr));
        let mut bundle = std::fs::read("/etc/ssl/certs/ca-certificates.crt").unwrap_or_default();
        bundle.extend(std::fs::read(dir.join("cert.pem")).unwrap());
        std::fs::write(dir.join("bundle.pem"), bundle).unwrap();
        let out = run_child(
            "draft::fetch::tests::bench_child",
            &[("SSL_CERT_FILE", dir.join("bundle.pem").display().to_string()), ("SIMMER_FETCH_BENCH_DIR", dir.display().to_string())],
        );
        println!("{}", String::from_utf8_lossy(&out.stdout));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn thread_cpu() -> Duration {
        let mut u: libc::rusage = unsafe { std::mem::zeroed() };
        unsafe { libc::getrusage(libc::RUSAGE_THREAD, &mut u) };
        let tv = |t: libc::timeval| Duration::from_secs(t.tv_sec as u64) + Duration::from_micros(t.tv_usec as u64);
        tv(u.ru_utime) + tv(u.ru_stime)
    }

    /// A host that accepts TCP and never answers the TLS handshake: the connection attempt
    /// ends at `CONNECT_TIMEOUT` by itself, long before the call's own time limit (which
    /// does not cover a connect the pool finishes in the background).
    #[tokio::test]
    async fn a_stalled_tls_handshake_ends_at_the_connect_time_limit() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            let mut held = vec![];
            listener.set_nonblocking(true).unwrap();
            while rx.try_recv().is_err() {
                if let Ok((c, _)) = listener.accept() {
                    held.push(c);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let mut s = settings(true, &[]);
        s.timeout = Duration::from_secs(60);
        let t0 = std::time::Instant::now();
        let r = fetch_page_via(Via::Shared, &format!("https://127.0.0.1:{port}/page"), &s).await;
        let took = t0.elapsed();
        drop(tx);
        assert!(r.is_err(), "a handshake that never answers is no page");
        assert!(took >= CONNECT_TIMEOUT - Duration::from_millis(200) && took < Duration::from_secs(20), "ended by the connect time limit, not the call's: {took:?}");
    }

    #[tokio::test]
    #[ignore]
    async fn bench_child() {
        let Some(dir) = std::env::var_os("SIMMER_FETCH_BENCH_DIR") else { return };
        let dir = std::path::PathBuf::from(dir);
        let identity = native_tls::Identity::from_pkcs8(&std::fs::read(dir.join("cert.pem")).unwrap(), &std::fs::read(dir.join("key.pem")).unwrap()).unwrap();
        let tls = server::start(std::net::TcpListener::bind("127.0.0.1:0").unwrap(), Some(native_tls::TlsAcceptor::new(identity).unwrap()));
        let http = server::plain("127.0.0.1");
        let s = settings(true, &[]);
        // build the shared clients before measuring (once per process in production)
        fetch_page_via(Via::Shared, &format!("https://127.0.0.1:{}/page", tls.port()), &s).await.unwrap();
        println!("| server | path | case | wall per case | client CPU per case | connections per case |");
        println!("|---|---|---|---|---|---|");
        for (label, srv) in [("https", &tls), ("http", &http)] {
            let base = format!("{label}://127.0.0.1:{}", srv.port());
            for (path, via) in [("old (client per hop)", Via::Legacy), ("new (shared client)", Via::Shared)] {
                for (case, url, per_case, reps) in [("1 page, 3 redirects", format!("{base}/r/3"), 1, 20u32), ("20 sequential fetches", format!("{base}/page"), 20, 5u32), ("20 fetches, server closes each connection", format!("{base}/close"), 20, 5u32)] {
                    let conns = srv.accepts();
                    let (t0, c0) = (std::time::Instant::now(), thread_cpu());
                    for _ in 0..reps {
                        for _ in 0..per_case {
                            fetch_page_via(via, &url, &s).await.unwrap();
                        }
                    }
                    let (wall, cpu) = (t0.elapsed() / reps, (thread_cpu() - c0) / reps);
                    let conns = (srv.accepts() - conns) as f64 / reps as f64;
                    println!("| {label} | {path} | {case} | {:.1} ms | {:.1} ms | {conns:.1} |", wall.as_secs_f64() * 1e3, cpu.as_secs_f64() * 1e3);
                }
            }
        }
    }
}
