//! Sign-in for `/mcp` with an OIDC provider.
//!
//! Simmer is an OAuth 2.0 resource server here: it checks the JWT access tokens that an
//! outside provider issued and never takes part in the sign-in itself. No passwords, codes
//! or client secrets pass through it, and it stores no tokens.
//!
//! - [`settings`]: the `[mcp.oidc]` settings (most of them live, changed on the settings page;
//!   a few read at start only), and the documents and headers that only repeat them (the
//!   RFC 9728 metadata, the challenge).
//! - [`McpGrant`] and [`McpIdentity`]: what the gate of `/mcp` attaches to a request it
//!   lets through.
//! - [`Validator`]: discovery, the key cache, the checks of a token, its grant and principal,
//!   one log line per new token, and the Test button of the settings page ([`Validator::probe`]).
//!   A settings change that alters `[mcp.oidc]` builds a new one (`crate::service::live`).

mod claims;
mod fetch;
mod keys;
mod probe;
pub mod providers;
mod recent;
mod seen;
pub mod settings;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
mod validator;

pub use keys::SUPPORTED_ALGS;
pub use recent::{Outcome, SignInEvent};
pub use settings::OidcSettings;
pub use validator::{Validator, Verdict, MAX_TOKEN_BYTES};

use crate::features::McpMode;
use crate::models::Caller;

/// What one token may do over MCP, before the server's own `mcp.mode` is applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum McpGrant {
    ReadOnly,
    ReadWrite,
}

impl McpGrant {
    /// The mode a request with this grant runs in: the lower of the grant and the server's
    /// mode. `Off` stays `Off`.
    pub fn effective(self, server: McpMode) -> McpMode {
        match (self, server) {
            (_, McpMode::Off) => McpMode::Off,
            (McpGrant::ReadWrite, McpMode::ReadWrite) => McpMode::ReadWrite,
            _ => McpMode::ReadOnly,
        }
    }

    /// The lower of two grants, where `None` is "no grant at all".
    pub fn lower(a: Option<McpGrant>, b: Option<McpGrant>) -> Option<McpGrant> {
        Some(a?.min(b?))
    }

    pub fn as_str(self) -> &'static str {
        match self {
            McpGrant::ReadOnly => "read-only",
            McpGrant::ReadWrite => "read-write",
        }
    }
}

/// Who a request to `/mcp` comes from and what its token allows. The gate (`mcp_auth`)
/// attaches it to every request it lets through; the MCP handler refuses an HTTP request
/// that arrives without one.
///
/// - shared token: `Caller::bearer()` with `McpGrant::ReadWrite` (the server's mode is the
///   only limit, as before);
/// - OIDC token: `Caller::oidc(..)` with the grant its scopes and groups give.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpIdentity {
    pub caller: Caller,
    pub grant: McpGrant,
}

impl McpIdentity {
    /// The identity of the shared token.
    pub fn shared_token() -> Self {
        Self { caller: Caller::bearer(), grant: McpGrant::ReadWrite }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_mode_is_the_lower_of_grant_and_server_mode() {
        use McpGrant::*;
        assert_eq!(ReadWrite.effective(McpMode::ReadWrite), McpMode::ReadWrite);
        assert_eq!(ReadWrite.effective(McpMode::ReadOnly), McpMode::ReadOnly);
        assert_eq!(ReadOnly.effective(McpMode::ReadWrite), McpMode::ReadOnly);
        assert_eq!(ReadOnly.effective(McpMode::ReadOnly), McpMode::ReadOnly);
        assert_eq!(ReadWrite.effective(McpMode::Off), McpMode::Off);
        assert_eq!(ReadOnly.effective(McpMode::Off), McpMode::Off);
    }

    #[test]
    fn the_lower_grant_counts_and_none_wins() {
        use McpGrant::*;
        assert_eq!(McpGrant::lower(Some(ReadWrite), Some(ReadOnly)), Some(ReadOnly));
        assert_eq!(McpGrant::lower(Some(ReadOnly), Some(ReadWrite)), Some(ReadOnly));
        assert_eq!(McpGrant::lower(Some(ReadWrite), Some(ReadWrite)), Some(ReadWrite));
        assert_eq!(McpGrant::lower(Some(ReadWrite), None), None);
        assert_eq!(McpGrant::lower(None, Some(ReadOnly)), None);
    }
}
