//! The one answer to "is this a git remote the server may use": the import from a git
//! repository (`service/backup_source.rs`) and the recipe store test of the setup page
//! (`setup/probe.rs`, `check_repo_url`) both ask [`parse`], so they accept and refuse the same
//! addresses. What each caller allows on top (a user name in an https address, a plain path)
//! is the caller's own rule, decided on the [`Remote`] it gets back.
//!
//! Rules every form shares:
//! * no control character, no leading `-` (git would read an option), at most 2000 characters;
//! * the scheme is written in lower case and is one of https, http, ssh or file; git's own
//!   transports (`ext::`, `fd::`, `<helper>::`) are never used;
//! * a host name has only letters, digits, `.`, `-` and `_` and does not start with `-` or
//!   `.`; an IP address is fine, an IPv6 one in brackets;
//! * a user name (ssh, and http where the caller allows one) has only letters, digits, `.`,
//!   `-` and `_`; a password in the address is never accepted;
//! * no white space, except in a plain path.
//!
//! The short ssh form `[user@]host:path` reads the host up to the first `:`. Git reads
//! `[host:port]:path` as a host and a port, so a bracket must hold an IPv6 address and nothing
//! else: `user@[host:2222]:path` is refused (the port would not be the one that was checked);
//! `ssh://user@host:2222/path` is the way to give a port.

use crate::error::{AppError, AppResult};

/// Longest address accepted.
const MAX_CHARS: usize = 2000;

/// The address of a repository, sorted by transport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Remote {
    /// `http` or `https`: the address to give git and the one to show. It may hold a user name
    /// (never a password); the caller decides whether that is allowed.
    Http { scheme: &'static str, url: url::Url },
    /// `ssh://...` or `user@host:path`: the address as given, its host (an IPv6 address
    /// without brackets) and port.
    Ssh { given: String, host: String, port: u16 },
    /// `file://...` (as its path) or a path starting with `/`.
    Local(String),
}

/// The transport of a [`Remote`], for rules that depend only on it (who may use which form).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Http,
    Ssh,
    Local,
}

impl Remote {
    pub fn kind(&self) -> Kind {
        match self {
            Remote::Http { .. } => Kind::Http,
            Remote::Ssh { .. } => Kind::Ssh,
            Remote::Local(_) => Kind::Local,
        }
    }
}

/// The refusal of something that is no git address at all (no scheme, no `host:path`).
pub const NOT_AN_ADDRESS: &str = "give an https://, http:// or ssh:// address, user@host:path, or a folder on the server";

fn bad(m: &str) -> AppError {
    AppError::BadRequest(m.to_string())
}

/// Letters, digits, `.`, `-`, `_`; not empty; not starting with `-` or `.`.
fn plain_name(s: &str) -> bool {
    !s.is_empty() && !s.starts_with(['-', '.']) && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// A user name of an address: empty (none) or a [`plain_name`].
fn user_ok(u: &str) -> AppResult<()> {
    if u.is_empty() || plain_name(u) { Ok(()) } else { Err(bad("the user name in `git.url` may hold only letters, digits, `.`, `-` and `_`")) }
}

/// A host of a URL form: an IP address, or a [`plain_name`].
fn url_host_ok(h: Option<url::Host<&str>>) -> AppResult<()> {
    match h {
        None => Err(bad("the address has no host")),
        Some(url::Host::Domain("")) => Err(bad("the address has no host")),
        Some(url::Host::Domain(d)) if !plain_name(d) => Err(bad("the host name in `git.url` may hold only letters, digits, `.`, `-` and `_`")),
        Some(_) => Ok(()),
    }
}

/// Parse and check a git address (see the module comment for the rules).
pub fn parse(raw: &str) -> AppResult<Remote> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(bad("`git.url` is empty: give the address of a git repository"));
    }
    if raw.chars().count() > MAX_CHARS {
        return Err(AppError::BadRequest(format!("`git.url` is longer than {MAX_CHARS} characters")));
    }
    if raw.chars().any(|c| c.is_control()) {
        return Err(bad("`git.url` contains a control character"));
    }
    if raw.starts_with('-') {
        return Err(bad("`git.url` cannot start with `-`"));
    }
    if raw.starts_with('/') {
        return Ok(Remote::Local(raw.to_string()));
    }
    // git's own transports (`ext::`, `fd::`, ...) are never used
    if !raw.contains("://") && raw.contains("::") && !raw.contains('[') {
        return Err(AppError::UrlNotAllowed(NOT_AN_ADDRESS.into()));
    }
    if raw.contains(char::is_whitespace) {
        return Err(bad("`git.url` contains a space"));
    }
    if let Some((scheme, _)) = raw.split_once("://") {
        if scheme.chars().any(|c| c.is_ascii_uppercase()) && matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https" | "ssh" | "file") {
            // git reads the scheme as written: SSH:// would be refused by git itself
            return Err(AppError::BadRequest(format!("write the scheme in lower case: {}://", scheme.to_ascii_lowercase())));
        }
        let url = url::Url::parse(raw).map_err(|_| bad("`git.url` is not a valid address"))?;
        return match scheme {
            "http" | "https" => {
                if url.password().is_some() {
                    return Err(AppError::UrlNotAllowed(
                        "addresses with a user name or password in them are not used; give the user name and password (or token) in their own fields".into(),
                    ));
                }
                user_ok(url.username())?;
                url_host_ok(url.host())?;
                Ok(Remote::Http { scheme: if scheme == "http" { "http" } else { "https" }, url })
            }
            "ssh" => {
                if url.password().is_some() {
                    return Err(AppError::UrlNotAllowed("addresses with a password in them are not used".into()));
                }
                user_ok(url.username())?;
                url_host_ok(url.host())?;
                let host = match url.host() {
                    Some(url::Host::Ipv6(a)) => a.to_string(),
                    Some(h) => h.to_string(),
                    None => return Err(bad("the address has no host")),
                };
                Ok(Remote::Ssh { given: raw.to_string(), host, port: url.port().unwrap_or(22) })
            }
            "file" => {
                if url.host_str().is_some_and(|h| !h.is_empty() && h != "localhost") {
                    return Err(AppError::UrlNotAllowed("a file:// address must name a folder on this server".into()));
                }
                let path = url.to_file_path().map_err(|_| bad("the file:// address is not a path"))?;
                Ok(Remote::Local(path.to_string_lossy().to_string()))
            }
            other => Err(AppError::UrlNotAllowed(format!("only https, http, ssh and file addresses (or a path) can be imported, not {other}://"))),
        };
    }
    // the short ssh form: [user@]host:path, or [user@][ipv6]:path
    let (user_host, path) = if let Some(open) = raw.find('[') {
        // the bracket starts the host: after `user@` or at the start
        let close = raw.find(']').ok_or_else(|| bad("`git.url` is not a valid address"))?;
        if close < open || !(open == 0 || raw[..open].ends_with('@')) || raw.as_bytes().get(close + 1) != Some(&b':') {
            return Err(bad("`git.url` is not a valid address"));
        }
        (&raw[..=close], &raw[close + 2..])
    } else {
        match raw.split_once(':') {
            Some((before, path)) if !before.contains('/') => (before, path),
            _ => return Err(AppError::UrlNotAllowed(NOT_AN_ADDRESS.into())),
        }
    };
    if path.is_empty() {
        return Err(AppError::UrlNotAllowed(NOT_AN_ADDRESS.into()));
    }
    let (user, host) = user_host.rsplit_once('@').unwrap_or(("", user_host));
    user_ok(user)?;
    let host = if let Some(inner) = host.strip_prefix('[') {
        let inner = inner.strip_suffix(']').unwrap_or(inner);
        // git reads [host:port]: only an IPv6 address may stand in brackets, so the port is
        // always the one that was checked
        match inner.parse::<std::net::Ipv6Addr>() {
            Ok(a) => a.to_string(),
            Err(_) => return Err(bad("in user@[...]:path the brackets may hold only an IPv6 address; give a port as ssh://user@host:port/path")),
        }
    } else if plain_name(host) {
        host.to_string()
    } else {
        return Err(bad("the host name in `git.url` may hold only letters, digits, `.`, `-` and `_`"));
    };
    Ok(Remote::Ssh { given: raw.to_string(), host, port: 22 })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ssh(raw: &str) -> (String, u16) {
        match parse(raw) {
            Ok(Remote::Ssh { host, port, .. }) => (host, port),
            other => panic!("{raw}: {other:?}"),
        }
    }

    #[test]
    fn forms() {
        assert!(matches!(parse("https://example.org/a/b.git"), Ok(Remote::Http { scheme: "https", .. })));
        assert!(matches!(parse("http://example.org/a/b.git"), Ok(Remote::Http { scheme: "http", .. })));
        // a user name is the caller's decision; a password never passes
        assert!(matches!(parse("https://me@example.org/a/b.git"), Ok(Remote::Http { .. })));
        assert_eq!(ssh("git@example.org:team/recipes.git"), ("example.org".into(), 22));
        assert_eq!(ssh("example.org:team/recipes.git"), ("example.org".into(), 22));
        assert_eq!(ssh("ssh://git@example.org:2222/r.git"), ("example.org".into(), 2222));
        // the live store's form
        assert_eq!(ssh("ssh://git@git.example.org:222/owner/recipes.git"), ("git.example.org".into(), 222));
        assert_eq!(ssh("ssh://git@[2001:db8::1]:2222/r.git"), ("2001:db8::1".into(), 2222));
        assert_eq!(ssh("git@[2001:db8::1]:r.git"), ("2001:db8::1".into(), 22));
        assert_eq!(ssh("[::1]:r.git"), ("::1".into(), 22));
        // git reads host:2222:p as host, path 2222:p, on port 22
        assert_eq!(ssh("host:2222:p.git"), ("host".into(), 22));
        assert!(matches!(parse("file:///srv/r.git"), Ok(Remote::Local(ref p)) if p == "/srv/r.git"));
        assert!(matches!(parse("/srv/my recipes"), Ok(Remote::Local(_))));
        assert_eq!(parse("ssh://h/r").unwrap().kind(), Kind::Ssh);
        assert_eq!(parse("/srv/r").unwrap().kind(), Kind::Local);
        assert_eq!(parse("https://h/r").unwrap().kind(), Kind::Http);
    }

    #[test]
    fn the_bracket_form_cannot_carry_a_port() {
        // git dials port 2222 for these (`ssh -p 2222 u@host`): checked on 22, they would
        // reach another port than the checked one
        for raw in ["u@[host:2222]:p.git", "[host:2222]:p.git", "[1.2.3.4:2222]:p", "u@[host]:p", "u@[1.2.3.4]:p", "u@[::1]x:p", "u[::1]:p", "u@[::1", "a]b[:p"] {
            assert!(parse(raw).is_err(), "{raw}");
        }
    }

    #[test]
    fn refused() {
        for raw in ["https://user:pw@example.org/r.git", "ssh://git:pw@host/r.git", "git://example.org/r.git", "ext::sh -c x", "ext::id", "fe80::1:r", "ftp://example.org/r", "relative/path", "recipes"] {
            assert_eq!(parse(raw).unwrap_err().code(), "url_not_allowed", "{raw}");
        }
        for raw in [
            "",
            "-u/x",
            "--upload-pack=id",
            "-oProxyCommand=id",
            "https://exa mple.org/\n",
            "host with space:r",
            "ssh:///r.git",
            "HTTPS://example.org/r.git",
            "SSH://git@host/r.git",
            "ssh://-oProxyCommand=id/r",
            "ssh://git@ho!st/r.git",
            "ssh://g$t@host/r.git",
            "g$t@host:r.git",
            "-host:r",
            ".host:r",
            "ho%st:r",
            "file:///srv/a b.git",
        ] {
            assert!(parse(raw).is_err(), "{raw}");
        }
    }
}
