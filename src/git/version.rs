//! The installed git's version, found once (owner decision 20 of the security review of
//! 2026-12-21). Git ignores a configuration key it does not know without a word, so on a git
//! older than 2.37.0 `-c http.curloptResolve=...` would be dropped and the import from an
//! https:// or http:// address would connect to whatever the host name resolves to the second
//! time. Such a git keeps working for everything else; only that form of import is refused,
//! with a message that names the version needed.

use tokio::sync::OnceCell;

/// A git version: major, minor, patch.
pub type Version = (u32, u32, u32);

/// The first git with `http.curloptResolve` (git 2.37.0 release notes).
pub const PIN_MIN: Version = (2, 37, 0);

/// The refusal when the installed git cannot pin the checked address.
pub const PIN_MISSING: &str = "importing from an https:// or http:// git address needs git 2.37 or newer on the server (the installed git cannot be told which address to connect to); update git, or import from an ssh:// address or an uploaded archive";

/// The version in the output of `git --version`: "git version 2.39.5", also with a suffix
/// ("2.39.5 (Apple Git-154)", "2.47.3.windows.1"). `None` for anything else.
pub fn parse(out: &str) -> Option<Version> {
    let rest = out.trim().strip_prefix("git version ")?;
    let word = rest.split_whitespace().next()?;
    let mut parts = word.split('.');
    let mut num = |required: bool| -> Option<u32> {
        match parts.next() {
            Some(p) => {
                let digits: String = p.chars().take_while(char::is_ascii_digit).collect();
                if digits.is_empty() { if required { None } else { Some(0) } } else { digits.parse().ok() }
            }
            None if required => None,
            None => Some(0),
        }
    };
    Some((num(true)?, num(true)?, num(false)?))
}

/// Can this git be told the address to connect to? An unknown version cannot.
pub fn can_pin(v: Option<Version>) -> bool {
    v.is_some_and(|v| v >= PIN_MIN)
}

static INSTALLED: OnceCell<Option<Version>> = OnceCell::const_new();

/// The installed git's version, asked once per process (and logged then). `None`: git did not
/// answer or answered something else.
pub async fn installed() -> Option<Version> {
    *INSTALLED
        .get_or_init(|| async {
            let out = tokio::process::Command::new("git").arg("--version").stdin(std::process::Stdio::null()).kill_on_drop(true).output();
            let text = match tokio::time::timeout(std::time::Duration::from_secs(10), out).await {
                Ok(Ok(o)) if o.status.success() => String::from_utf8_lossy(&o.stdout).to_string(),
                _ => String::new(),
            };
            let v = parse(&text);
            match v {
                Some(v) if can_pin(Some(v)) => tracing::info!(version = %format!("{}.{}.{}", v.0, v.1, v.2), "git"),
                Some(v) => tracing::warn!(version = %format!("{}.{}.{}", v.0, v.1, v.2), "git is older than 2.37: importing from an https:// or http:// git address is refused (it needs http.curloptResolve)"),
                None => tracing::warn!(answer = %text.trim(), "the git version is unknown: importing from an https:// or http:// git address is refused"),
            }
            v
        })
        .await
}

/// The answer of [`installed`] when it was asked already; `None` before. For a feature flag
/// that must not wait.
pub fn known() -> Option<Option<Version>> {
    INSTALLED.get().copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert_eq!(parse("git version 2.36.1\n"), Some((2, 36, 1)));
        assert_eq!(parse("git version 2.47.3"), Some((2, 47, 3)));
        assert_eq!(parse("git version 2.39.5 (Apple Git-154)"), Some((2, 39, 5)));
        assert_eq!(parse("git version 2.47.3.windows.1"), Some((2, 47, 3)));
        assert_eq!(parse("git version 2.37"), Some((2, 37, 0)));
        assert_eq!(parse("git version 2.37.0.rc1"), Some((2, 37, 0)));
        for garbage in ["", "git version", "git version x.y.z", "hub version 2.40.0", "bash: git: command not found", "git version 2"] {
            assert_eq!(parse(garbage), None, "{garbage:?}");
        }
        assert!(!can_pin(parse("git version 2.36.1")));
        assert!(can_pin(parse("git version 2.37.0")));
        assert!(can_pin(parse("git version 2.39.5 (Apple Git-154)")));
        assert!(can_pin(parse("git version 2.47.3")));
        assert!(!can_pin(None));
    }
}
