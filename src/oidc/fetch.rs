//! Fetching the provider's discovery document and keys.
//!
//! Every fetch is a plain GET with a connect and a total time limit, no redirects followed
//! (a 3xx is an error: a document from another place could bring its own keys), and a cap on
//! the size of the answer, read as a stream. The outbound HTTPS rule is checked on every
//! address before it is fetched, the `jwks_uri` named by a discovery document included.

use std::time::Duration;

use serde_json::Value;

use super::OidcSettings;

/// The largest discovery document or key set read. Real ones are a few KiB.
pub const MAX_DOCUMENT_BYTES: usize = 1024 * 1024;
/// The default time limit of one fetch, connecting included.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Why a fetch gave no document. The text never holds more than the address and the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// The address breaks the outbound rule or cannot be read.
    Address(String),
    /// The HTTP client could not be made (for example `tls_ca` cannot be read).
    Client(String),
    /// The provider's certificate did not verify.
    Tls(String),
    /// No connection, or no answer in time.
    Unreachable(String),
    /// The provider answered with a redirect, which is not followed.
    Redirect(String),
    /// Another status than 200.
    Status(String),
    /// More than [`MAX_DOCUMENT_BYTES`].
    TooLarge(String),
    /// The answer is not a JSON object.
    NotJson(String),
}

impl std::fmt::Display for FetchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FetchError::Address(s) | FetchError::Client(s) | FetchError::Tls(s) | FetchError::Unreachable(s) | FetchError::Redirect(s) | FetchError::Status(s) | FetchError::TooLarge(s) | FetchError::NotJson(s) => f.write_str(s),
        }
    }
}

/// The HTTP client for the provider: no redirects, time limits, and the private CA of
/// `tls_ca` trusted besides the system's.
pub fn client(settings: &OidcSettings, timeout: Duration) -> Result<reqwest::Client, String> {
    let mut b = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .connect_timeout(timeout.min(CONNECT_TIMEOUT))
        .user_agent(concat!("Simmer/", env!("CARGO_PKG_VERSION")));
    if let Some(path) = &settings.tls_ca {
        let pem = std::fs::read(path).map_err(|e| format!("cannot read mcp.oidc.tls_ca {}: {e}", path.display()))?;
        let cert = reqwest::Certificate::from_pem(&pem).map_err(|e| format!("mcp.oidc.tls_ca {} is not a PEM certificate: {e}", path.display()))?;
        b = b.add_root_certificate(cert);
    }
    b.build().map_err(|e| format!("cannot make the HTTP client for the OIDC provider: {e}"))
}

/// Whether the address may be fetched: `https://`, or `http://` to a loopback host, or
/// `http://` anywhere with `allow_insecure_provider`; never with a user name or password.
pub fn check_address(address: &str, allow_insecure: bool) -> Result<url::Url, String> {
    let u = url::Url::parse(address).map_err(|_| format!("{} is not an address", short(address)))?;
    if !u.username().is_empty() || u.password().is_some() {
        return Err("a provider address must not hold a user name or password".into());
    }
    let host = u.host().ok_or_else(|| format!("{} has no host", short(address)))?;
    match u.scheme() {
        "https" => Ok(u),
        "http" if allow_insecure || is_loopback(&host) => Ok(u),
        "http" => Err(format!("{} is plain HTTP; the provider must be reached over https:// (mcp.oidc.allow_insecure_provider = true allows http:// on a trusted network)", short(address))),
        other => Err(format!("{other}:// is not accepted for the provider; use https://")),
    }
}

fn is_loopback(host: &url::Host<&str>) -> bool {
    match host {
        url::Host::Ipv4(a) => a.is_loopback(),
        url::Host::Ipv6(a) => a.is_loopback(),
        url::Host::Domain(d) => d.eq_ignore_ascii_case("localhost"),
    }
}

/// The host (and port) of an address, for log lines.
pub fn host_of(address: &str) -> String {
    url::Url::parse(address).ok().and_then(|u| u.host_str().map(|h| match u.port() {
        Some(p) => format!("{h}:{p}"),
        None => h.to_string(),
    })).unwrap_or_else(|| "?".into())
}

/// An address cut for a message: the settings hold it, so it is no secret, but a mistyped
/// one should not fill a line.
fn short(s: &str) -> String {
    super::validator::clean(s, 200)
}

/// GET `address` and read a JSON object of at most [`MAX_DOCUMENT_BYTES`].
pub async fn get_json(client: &reqwest::Client, address: &str, allow_insecure: bool, what: &str) -> Result<serde_json::Map<String, Value>, FetchError> {
    let url = check_address(address, allow_insecure).map_err(FetchError::Address)?;
    let at = short(address);
    let mut resp = client.get(url).header(reqwest::header::ACCEPT, "application/json").send().await.map_err(|e| transport_error(what, &at, &e))?;
    let status = resp.status();
    if status.is_redirection() {
        let to = resp.headers().get(reqwest::header::LOCATION).and_then(|v| v.to_str().ok()).map(|l| format!(" to {}", short(l))).unwrap_or_default();
        return Err(FetchError::Redirect(format!("the {what} at {at} answered with a redirect{to} ({status}); redirects are not followed, set the address it points to")));
    }
    if status != reqwest::StatusCode::OK {
        return Err(FetchError::Status(format!("the {what} at {at} answered {status}")));
    }
    let too_large = || FetchError::TooLarge(format!("the {what} at {at} is larger than {} KiB", MAX_DOCUMENT_BYTES / 1024));
    if resp.content_length().is_some_and(|n| n > MAX_DOCUMENT_BYTES as u64) {
        return Err(too_large());
    }
    let mut body: Vec<u8> = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| transport_error(what, &at, &e))? {
        if body.len() + chunk.len() > MAX_DOCUMENT_BYTES {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
    match serde_json::from_slice::<Value>(&body) {
        Ok(Value::Object(o)) => Ok(o),
        Ok(_) => Err(FetchError::NotJson(format!("the {what} at {at} is not a JSON object"))),
        Err(_) => Err(FetchError::NotJson(format!("the {what} at {at} is not JSON"))),
    }
}

fn transport_error(what: &str, at: &str, e: &reqwest::Error) -> FetchError {
    if e.is_timeout() {
        return FetchError::Unreachable(format!("the {what} at {at} gave no answer in time"));
    }
    // native-tls reports a certificate that does not verify as a connect error; the text of
    // the error's sources is the only way to tell it from a refused connection. The sources
    // are searched, not the error itself, whose text holds the address.
    let causes = std::error::Error::source(e).map(error_chain).unwrap_or_default();
    let lower = causes.to_ascii_lowercase();
    if at.starts_with("https:") && ["certificate", "ssl", "tls", "handshake"].iter().any(|w| lower.contains(w)) {
        return FetchError::Tls(format!("the certificate of {at} did not verify ({}); if the provider uses a private CA, set mcp.oidc.tls_ca to its certificate", super::validator::clean(&causes, 300)));
    }
    let chain = error_chain(e);
    if e.is_connect() {
        return FetchError::Unreachable(format!("cannot connect to {at} for the {what}"));
    }
    FetchError::Unreachable(format!("the {what} at {at} could not be read: {}", super::validator::clean(&chain, 300)))
}

/// The error and its sources in one line. reqwest's errors name the address, never a header.
fn error_chain(e: &(dyn std::error::Error + 'static)) -> String {
    let mut out = e.to_string();
    let mut cur = e.source();
    while let Some(s) = cur {
        let t = s.to_string();
        if !out.contains(&t) {
            out.push_str(": ");
            out.push_str(&t);
        }
        cur = s.source();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_outbound_rule_wants_https_except_on_loopback() {
        assert!(check_address("https://idp.example.org/.well-known/openid-configuration", false).is_ok());
        assert!(check_address("http://127.0.0.1:9000/jwks", false).is_ok());
        assert!(check_address("http://[::1]:9000/jwks", false).is_ok());
        assert!(check_address("http://localhost:9000/jwks", false).is_ok());
        assert!(check_address("http://idp.example.org/jwks", false).unwrap_err().contains("allow_insecure_provider"));
        assert!(check_address("http://192.0.2.7/jwks", true).is_ok());
        assert!(check_address("https://user:pw@idp.example.org/jwks", false).is_err());
        assert!(check_address("https://user@idp.example.org/jwks", true).is_err());
        assert!(check_address("ftp://idp.example.org/jwks", true).is_err());
        assert!(check_address("file:///etc/passwd", true).is_err());
        assert!(check_address("not an address", true).is_err());
    }

    #[test]
    fn host_of_names_host_and_port() {
        assert_eq!(host_of("https://idp.example.org/jwks.json"), "idp.example.org");
        assert_eq!(host_of("http://127.0.0.1:8080/x"), "127.0.0.1:8080");
    }
}
