//! The last sign-in tokens `/mcp` saw and what became of them, for the settings page.
//!
//! The [`super::Validator`] records one event per token, where it writes the token's log line
//! (so once per token, not once per request), with the same values the line gets. Only the
//! last [`CAPACITY`] are kept, in memory, newest first; a new validator (a change of
//! `[mcp.oidc]`) starts with none. Never the token, never a header beyond what a reason says.

use std::collections::VecDeque;

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Value};

use super::McpGrant;

/// How many events are kept.
pub const CAPACITY: usize = 8;

/// What became of a token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Accepted, with a grant.
    Accepted,
    /// Refused (the gate answered 401).
    Refused,
    /// A valid access token whose scopes and groups give no grant (403).
    NoGrant,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Accepted => "accepted",
            Outcome::Refused => "refused",
            Outcome::NoGrant => "no_grant",
        }
    }
}

/// One checked token. A refusal before the signature and the issuer checked out has a reason
/// and nothing else: its claims cannot be trusted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInEvent {
    pub at: DateTime<Utc>,
    pub outcome: Outcome,
    /// `None` for an accepted token.
    pub reason: Option<String>,
    /// For example `oidc:wanda`.
    pub principal: Option<String>,
    pub name: Option<String>,
    pub client: Option<String>,
    pub scopes: Vec<String>,
    /// `None`: the group rule is off.
    pub groups: Option<Vec<String>>,
    /// `Some` for an accepted token.
    pub grant: Option<McpGrant>,
}

impl SignInEvent {
    /// The event as `GET /api/mcp/oidc/recent` shows it.
    pub fn to_json(&self) -> Value {
        json!({
            "at": self.at.to_rfc3339_opts(SecondsFormat::Secs, true),
            "outcome": self.outcome.as_str(),
            "reason": self.reason,
            "principal": self.principal,
            "name": self.name,
            "client": self.client,
            "scopes": self.scopes,
            "groups": self.groups,
            "grant": self.grant.map(McpGrant::as_str),
        })
    }
}

/// The last events, newest first.
#[derive(Debug, Default)]
pub(super) struct Recent {
    events: VecDeque<SignInEvent>,
}

impl Recent {
    pub fn push(&mut self, event: SignInEvent) {
        self.events.push_front(event);
        self.events.truncate(CAPACITY);
    }

    pub fn list(&self) -> Vec<SignInEvent> {
        self.events.iter().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(reason: &str) -> SignInEvent {
        SignInEvent { at: Utc::now(), outcome: Outcome::Refused, reason: Some(reason.into()), principal: None, name: None, client: None, scopes: vec![], groups: None, grant: None }
    }

    #[test]
    fn the_newest_first_and_at_most_eight() {
        let mut r = Recent::default();
        for i in 0..10 {
            r.push(event(&format!("r{i}")));
        }
        let reasons: Vec<String> = r.list().into_iter().map(|e| e.reason.unwrap()).collect();
        assert_eq!(reasons, ["r9", "r8", "r7", "r6", "r5", "r4", "r3", "r2"]);
    }

    #[test]
    fn the_json_of_an_event() {
        let at = DateTime::parse_from_rfc3339("2026-12-17T20:01:02.345Z").unwrap().with_timezone(&Utc);
        let e = SignInEvent {
            at,
            outcome: Outcome::Accepted,
            reason: None,
            principal: Some("oidc:wanda".into()),
            name: Some("Wanda".into()),
            client: Some("ha".into()),
            scopes: vec!["simmer:read".into()],
            groups: Some(vec!["simmer-writer".into()]),
            grant: Some(McpGrant::ReadWrite),
        };
        assert_eq!(
            e.to_json(),
            json!({"at": "2026-12-17T20:01:02Z", "outcome": "accepted", "reason": null, "principal": "oidc:wanda", "name": "Wanda", "client": "ha", "scopes": ["simmer:read"], "groups": ["simmer-writer"], "grant": "read-write"})
        );
        let refused = event("not a JWT").to_json();
        assert_eq!((refused["outcome"].as_str(), refused["groups"].is_null(), refused["grant"].is_null()), (Some("refused"), true, true));
        assert_eq!(SignInEvent { outcome: Outcome::NoGrant, ..event("x") }.to_json()["outcome"], "no_grant");
    }
}
