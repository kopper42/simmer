//! What Simmer knows about the OIDC providers it was tried with (`mcp.oidc.provider`).
//!
//! The table holds facts seen in trials with Authelia 4.39, Authentik 2026.11.1, Keycloak
//! 26.8.3 and Pocket ID 3.2.0 (docs/MCP.md). It sets the default of the advertised scopes, the
//! notes of the Test button and the examples on the settings page. Nothing about checking a
//! token depends on it.

/// A provider Simmer was tried with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Authelia,
    Authentik,
    Keycloak,
    PocketId,
}

/// What a provider puts into the `aud` of its access tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudienceKind {
    /// The address of `/mcp` (the resource), once the provider is set up for it.
    Resource,
    /// The client ID of the assistant.
    ClientId,
}

impl AudienceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            AudienceKind::Resource => "resource",
            AudienceKind::ClientId => "client_id",
        }
    }
}

/// One row of the table.
#[derive(Debug)]
pub struct ProviderInfo {
    pub id: &'static str,
    pub name: &'static str,
    pub issuer_example: &'static str,
    pub issuer_hint: &'static str,
    /// Marks its access tokens with the header `typ` `at+jwt`.
    pub at_jwt: bool,
    /// What assistants are told to ask for besides the rule's scope names.
    pub scopes: &'static [&'static str],
    /// What the provider puts into `aud`.
    pub audience: AudienceKind,
    pub groups_claim: &'static str,
    pub username_claim: &'static str,
    /// Its discovery document's `scopes_supported` names every scope it accepts.
    pub lists_scopes: bool,
    /// What to set up at the provider, one sentence each, shown on the settings page.
    pub setup: &'static [&'static str],
}

const PER_CLIENT: &str = "Scopes are given per client, not per person: with the scope rule alone, every person who can sign in gets the rights of the app. Groups are the per-person rule.";

const AUTHELIA: ProviderInfo = ProviderInfo {
    id: "authelia",
    name: "Authelia",
    issuer_example: "https://auth.example.org",
    issuer_hint: "Authelia's own address, with no slash at the end.",
    at_jwt: true,
    scopes: &["offline_access", "groups", "profile"],
    audience: AudienceKind::Resource,
    groups_claim: "groups",
    username_claim: "preferred_username",
    lists_scopes: false,
    setup: &[
        "Switch on JWT access tokens for the client with access_token_signed_response_alg: 'RS256'. By default Authelia gives opaque tokens, which Simmer cannot check.",
        "List the address of /mcp in the audience of the client, with requested_audience_mode: 'implicit'.",
        "List the scopes on the client: offline_access, profile, groups and the scope names Simmer uses. Authelia refuses a sign-in that asks for a scope not on the client.",
        "Give the client a claims policy that puts preferred_username and groups into the access token. They arrive only when the scopes profile and groups are asked for.",
        PER_CLIENT,
    ],
};

const AUTHENTIK: ProviderInfo = ProviderInfo {
    id: "authentik",
    name: "Authentik",
    issuer_example: "https://auth.example.org/application/o/simmer/",
    issuer_hint: "One address per application, with the slash at the end. Authentik builds the issuer from the host name of each request, so use the host name assistants reach it by.",
    at_jwt: false,
    scopes: &["openid", "profile", "offline_access"],
    audience: AudienceKind::ClientId,
    groups_claim: "groups",
    username_claim: "preferred_username",
    lists_scopes: false,
    setup: &[
        "Choose a signing key on the OAuth2 provider. Without one Authentik signs with a shared secret (HS256), which Simmer refuses.",
        "Authentik puts the client ID into the audience of a token and ignores the resource parameter, so enter the Client ID in \"Audiences a token may carry\" (mcp.oidc.audience).",
        "The groups (plain names) and the user name come with the scope profile. There is no groups scope, and scopes Authentik does not know are silently dropped.",
        "Authentik gives a refresh token only when offline_access is asked for.",
        "Custom scopes, such as simmer:read, are scope mappings on the provider, and every person gets them.",
        PER_CLIENT,
    ],
};

const KEYCLOAK: ProviderInfo = ProviderInfo {
    id: "keycloak",
    name: "Keycloak",
    issuer_example: "https://auth.example.org/realms/home",
    issuer_hint: "The address of the realm, with no slash at the end.",
    at_jwt: false,
    scopes: &["openid", "profile"],
    audience: AudienceKind::Resource,
    groups_claim: "groups",
    username_claim: "preferred_username",
    lists_scopes: true,
    setup: &[
        "Add an \"Audience\" mapper to the client with the address of /mcp as a custom audience. Without it tokens are for account and are refused; Keycloak ignores the resource parameter.",
        "Add a \"Group Membership\" mapper to the client: claim name groups, added to the access token, full group path off. With the full path on, names arrive as /simmer-writer and do not match.",
        "A sign-in that asks for a scope Keycloak does not know fails altogether (invalid_scope), so \"Scopes assistants ask for\" may hold only scopes of the realm.",
        "Custom scopes, such as simmer:read, are client scopes, given to the client as optional scopes.",
        PER_CLIENT,
    ],
};

const POCKET_ID: ProviderInfo = ProviderInfo {
    id: "pocket-id",
    name: "Pocket ID",
    issuer_example: "https://id.example.org",
    issuer_hint: "Pocket ID's own address, with no slash at the end.",
    at_jwt: true,
    scopes: &["offline_access", "groups", "profile"],
    audience: AudienceKind::Resource,
    groups_claim: "groups",
    username_claim: "preferred_username",
    lists_scopes: false,
    setup: &[
        "With the feature \"Claim mappings\", make a policy that includes groups and preferred_username in the access token, and assign it to the client.",
        "With the feature \"APIs\", add an API whose resource address is the address of /mcp, and allow the client to use it on behalf of people (with permissions such as simmer:read and simmer:write when the scope rule is used). Without it tokens are for the client ID and are refused.",
        "Pocket ID refuses a sign-in that sends a resource it does not know.",
        PER_CLIENT,
    ],
};

impl Provider {
    pub const ALL: [Provider; 4] = [Provider::Authelia, Provider::Authentik, Provider::Keycloak, Provider::PocketId];

    /// One of the ids, trimmed, upper and lower case alike.
    pub fn parse(s: &str) -> Option<Provider> {
        let s = s.trim();
        Self::ALL.into_iter().find(|p| p.id().eq_ignore_ascii_case(s))
    }

    pub fn id(self) -> &'static str {
        self.info().id
    }

    pub fn info(self) -> &'static ProviderInfo {
        match self {
            Provider::Authelia => &AUTHELIA,
            Provider::Authentik => &AUTHENTIK,
            Provider::Keycloak => &KEYCLOAK,
            Provider::PocketId => &POCKET_ID,
        }
    }

    /// The ids, for messages: "authelia, authentik, keycloak, pocket-id".
    pub fn ids() -> String {
        Self::ALL.map(Provider::id).join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_parsed_trimmed_and_in_any_case() {
        for p in Provider::ALL {
            assert_eq!(Provider::parse(p.id()), Some(p));
            assert_eq!(Provider::parse(&format!(" {} ", p.id().to_ascii_uppercase())), Some(p));
            assert_eq!(p.info().id, p.id());
        }
        assert_eq!(Provider::parse("Pocket-ID"), Some(Provider::PocketId));
        assert_eq!(Provider::parse("pocketid"), None);
        assert_eq!(Provider::parse(""), None);
        assert_eq!(Provider::ids(), "authelia, authentik, keycloak, pocket-id");
    }

    #[test]
    fn the_table_holds_the_facts_of_the_trials() {
        let row = |p: Provider| {
            let i = p.info();
            (i.at_jwt, i.scopes.join(" "), i.audience, i.lists_scopes, i.groups_claim, i.username_claim)
        };
        let pu = "preferred_username";
        assert_eq!(row(Provider::Authelia), (true, "offline_access groups profile".into(), AudienceKind::Resource, false, "groups", pu));
        assert_eq!(row(Provider::Authentik), (false, "openid profile offline_access".into(), AudienceKind::ClientId, false, "groups", pu));
        assert_eq!(row(Provider::Keycloak), (false, "openid profile".into(), AudienceKind::Resource, true, "groups", pu));
        assert_eq!(row(Provider::PocketId), (true, "offline_access groups profile".into(), AudienceKind::Resource, false, "groups", pu));
        for p in Provider::ALL {
            let i = p.info();
            assert!(i.issuer_example.starts_with("https://") && i.issuer_example.contains(".example.org"), "{}", i.id);
            assert!(!i.setup.is_empty() && i.setup.iter().all(|s| s.ends_with('.')), "{}", i.id);
            assert!(i.issuer_hint.ends_with('.'), "{}", i.id);
        }
    }
}
