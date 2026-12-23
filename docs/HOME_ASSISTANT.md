# Home Assistant

Simmer and Home Assistant can work together in two ways, which are set up separately:

- **Home Assistant's assistants use your recipes.** Home Assistant connects to Simmer's `/mcp`
  as an assistant does, and a conversation agent there can then search and read the recipes
  and, when allowed, change them and the shopping lists. This page is about that.
- **The shopping lists are kept in step with a to-do list of Home Assistant.** That is a
  destination, set under Settings, "Shopping lists":
  [SHOPPING_DESTINATIONS.md](SHOPPING_DESTINATIONS.md#home-assistant).

Simmer can also be shown as a panel of a dashboard:
[Simmer in a dashboard panel](#simmer-in-a-dashboard-panel), below.

## What you need

Home Assistant's "Model Context Protocol" integration connects to a server by signing in. It
has no field for a fixed token, so the access token of the "Connect an AI assistant" dialog
does not work here. Three things must be there first:

1. **An OIDC provider** that keeps the accounts: Authelia, Authentik, Keycloak, Pocket ID or
   another one. Simmer runs no sign-in of its own.
   [MCP.md](MCP.md#sign-in-with-an-oidc-provider) says what the provider must be able to do.
2. **Simmer on HTTPS at one fixed address**, for example `https://simmer.example.org`. The
   address of `/mcp` is then `https://simmer.example.org/mcp`. It must be the same everywhere
   below, letter for letter.
3. **Home Assistant must reach both** Simmer and the provider over HTTPS and trust their
   certificates. With certificates from a public CA this is so already; with a CA of your own,
   read [Certificates](#certificates-from-your-own-ca) first.

> **Experimental.** Sign-in to `/mcp` is new. The steps below were tried with Authelia; see
> [What was tried](#what-was-tried).

## The steps

### 1. At the provider: register a client for Home Assistant

A client is the provider's record of one application that may send people to sign in. Make one
for Home Assistant with:

| What | Value |
|---|---|
| Kind | confidential (it has a secret) |
| How the secret is sent | `client_secret_post` |
| PKCE | required, method `S256` |
| Redirect addresses | `https://my.home-assistant.io/redirect/oauth`, and `https://ha.example.org/auth/external/callback` with your Home Assistant's own address |
| Access tokens | JWT, not opaque |
| Audience of the tokens | the address of `/mcp` |
| Scopes | the ones Simmer advertises (step 2 shows them), with `offline_access` among them |
| Grants | authorization code and refresh token |

Home Assistant uses the first redirect address while its "My Home Assistant" integration is
loaded, which it is by default, and the second one otherwise. Registering both is safe.

Note the **client ID** and the **client secret**. Home Assistant asks for them in step 3;
Simmer never sees them.

How this looks at each provider, with a complete example for Authelia, is in MCP.md:
[Authelia](MCP.md#authelia), [Authentik](MCP.md#authentik), [Keycloak](MCP.md#keycloak),
[Pocket ID](MCP.md#pocket-id).

To let one person only read and another also change recipes, make two groups at the provider,
`simmer-reader` and `simmer-writer`, and put each person into one. The provider must write the
groups into the access token; the provider sections say how.

### 2. In Simmer: switch sign-in on

As an administrator, open Settings, "MCP (AI assistants)", "Sign in with an OIDC provider":

1. Choose the provider and enter "Address of the OIDC provider": its issuer address, exactly as
   the provider writes it.
2. Check "Address of /mcp". It is the address from above and what you will type into Home
   Assistant.
3. Under "Who decides what an assistant may do?", keep "The person's groups (recommended)"
   unless you have a reason for another answer.
4. If the provider's certificate is from your own CA, enter the path of the CA certificate
   under "Certificate file of the provider". The file must be on the server, readable by the
   user Simmer runs as.
5. Press **Test the sign-in provider**. Every line should say "Passed". Then switch sign-in on
   and save.

The scopes Home Assistant will ask for are the ones under "Scopes assistants ask for" ("More
sign-in settings"). They must all be allowed on the client of step 1, or the provider refuses
the sign-in.

### 3. In Home Assistant: add the integration

1. Open Settings, "Devices & services", "Add integration", and choose **Model Context
   Protocol**.
2. Enter the address of `/mcp`, for example `https://simmer.example.org/mcp`.
3. Home Assistant asks how to authenticate. Choose **Set up new credentials** and enter the
   client ID and the client secret from step 1. (With credentials entered earlier, choose "Use
   existing credentials".)
4. Home Assistant sends you to the provider. Sign in as the person whose rights the assistant
   should have, and allow access.
5. Back in Home Assistant the entry appears, named "simmer".

### 4. Check it

In Simmer, Settings, "MCP (AI assistants)" lists the **recent sign-ins**. The newest line
should say that the token was accepted, with the person's name, the groups the token carried
and what it allows: "read-only" or "read-write". A refused sign-in is there too, with the
reason. The same is in the server's log ("OIDC token accepted at /mcp").

### 5. Use it

The integration gives Home Assistant Simmer's tools. To use them in a conversation, open the
settings of a conversation agent that can use tools (one of Home Assistant's AI integrations)
and select the "simmer" entry among the things it may control. This last step is Home
Assistant's side and was not tried here.

## What to know

- **One entry is one person.** The entry signs in once and uses that sign-in for every
  request, whoever speaks to Home Assistant. Changes are recorded under that person
  ([MCP.md](MCP.md#who-a-change-is-recorded-as)). For a household assistant, an account of its
  own at the provider is a good choice.
- **Rights come from the person, up to the server's limit.** Someone in the reading group gets
  the reading tools only. With `mcp.mode = "read-only"` nobody gets more than that.
- **Rights are read when a token is made.** After moving a person to another group, the change
  arrives with the next token, a few minutes later with short token lifetimes. Reloading the
  entry in Home Assistant fetches the tools again.
- **Staying signed in** needs a refresh token, so `offline_access` must be among the scopes.
  Home Assistant then renews the token by itself. If it is switched off for longer than the
  provider's refresh-token lifetime, someone must sign in again.
- **Taking access away:** delete the entry in Home Assistant, and remove the person from the
  groups or the client at the provider. A token already issued works until it expires.

## Certificates from your own CA

With a private CA, each program must be told to trust the CA of the servers it connects to:

| Who connects | To whom | Needs to trust |
|---|---|---|
| Home Assistant | Simmer | the CA of Simmer's certificate |
| Home Assistant | the provider | the CA of the provider's certificate |
| Simmer | the provider | the CA of the provider's certificate: `mcp.oidc.tls_ca` |
| your browser | Home Assistant, the provider | their CAs, for the sign-in pages |

**Home Assistant is strict about CA certificates.** Its Python checks certificates more
strictly than browsers do, and refuses a CA certificate whose "Basic Constraints" extension is
not marked critical. Its log then says `Basic Constraints of CA cert not marked critical`. CAs
made with older tools and defaults often lack the mark. Check yours:

```sh
openssl x509 -in ca.crt -noout -text | grep -A1 'Basic Constraints'
#   X509v3 Basic Constraints: critical      <- good
#       CA:TRUE
```

A CA certificate without the mark can be signed again with the same key, so that every
certificate it issued stays valid and devices that trust the old file keep working. Keep the
subject, the serial number and the dates, and write the extensions it has now (shown by
`-text`), with `critical` added:

```sh
cat > ca-ext.cnf <<'EOF'
basicConstraints = critical, CA:TRUE
subjectKeyIdentifier = hash
authorityKeyIdentifier = keyid:always, issuer:always
keyUsage = cRLSign, keyCertSign
EOF
openssl x509 -in ca.crt -noout -serial          # serial=1A2B...
openssl x509 -in ca.crt -signkey ca.key -clrext -extfile ca-ext.cnf \
  -set_serial 0x1A2B... -preserve_dates -sha256 -out ca-new.crt
openssl verify -x509_strict -CAfile ca-new.crt server.crt
```

Give Home Assistant `ca-new.crt`. Nothing has to change on the servers.

**Giving Home Assistant a CA** depends on how it is installed. What was tried is Home
Assistant Container: the variable `REQUESTS_CA_BUNDLE` names a file that holds the usual public
CAs and your own, one after the other in PEM form, and Home Assistant is restarted after the
file changes (it reads the file at start only). To check from inside the container, with Home
Assistant's own settings:

```sh
docker exec homeassistant python3 -c "
import socket
from homeassistant.util.ssl import client_context
for host in ('simmer.example.org', 'idp.example.org'):
    with client_context().wrap_socket(socket.create_connection((host, 443)), server_hostname=host):
        print(host, 'ok')
"
```

## When it does not work

Look first at the recent sign-ins in Simmer's settings: if a line appeared, Home Assistant
reached Simmer with a token, and the line says what was wrong with it. If no line appeared, the
problem is earlier, at Home Assistant or the provider.

| What you see | Why | What to do |
|---|---|---|
| "Failed to connect" right after entering the address | Home Assistant cannot reach Simmer at that address, or does not trust its certificate | Read Home Assistant's log. `CERTIFICATE_VERIFY_FAILED`: see [Certificates](#certificates-from-your-own-ca). "Connection refused" or a timeout: the name does not lead to Simmer's HTTPS address from where Home Assistant runs |
| Home Assistant stops after entering the address, with no sign-in page | The address typed is not Simmer's "Address of /mcp" exactly | Type the same address, or change the setting to the address people use |
| The provider's page says `invalid_target` | The address of `/mcp` is not on the client's list of audiences | Add it to the client (Authelia: `audience`) |
| The provider's page says `invalid_scope` | A scope under "Scopes assistants ask for" is not allowed on the client or not known to the provider | Allow it on the client, or take it out of the setting |
| The provider's page complains about the redirect address | The client lacks the address Home Assistant used | Register both redirect addresses of step 1 |
| The sign-in ends with an error back in Home Assistant | The hand-off took longer than the provider's code lifetime (Authelia: one minute), or the client secret is wrong | Start again; check the secret |
| The entry is made, but Simmer shows "refused" or "no rights" | The token's audience, type or groups | The reason is in the line; [MCP.md, Troubleshooting](MCP.md#troubleshooting) has each case |
| Home Assistant asks to sign in again every few minutes | No refresh token | Put `offline_access` into "Scopes assistants ask for" and allow it on the client |
| Home Assistant asks to sign in again after it was switched off for a while | The refresh token ran out | Sign in again; lengthen the refresh-token lifetime at the provider |

## Simmer in a dashboard panel

Browsers show Simmer only on its own: its page tells them that no other page may show it inside
a frame. To show it in a dashboard (Home Assistant's Webpage card or Webpage dashboard, or any
other page that puts it in an `<iframe>`), name the dashboard's site in **Settings, "How this
server is reached", `server.frame_origins`**, as `scheme://host[:port]` and exactly as the
browser's address bar shows it when the dashboard is open. It applies at once, without a restart.
In the config file:

```toml
[server]
frame_origins = ["https://ha.example.org", "http://homeassistant.local:8123"]
```

and in Home Assistant, a Webpage card:

```yaml
type: iframe
url: https://recipes.example.org/
aspect_ratio: 100%
```

- **List only sites you control.** A listed site can put its own content over or around
  Simmer's page and so lead people into clicks they did not mean. Be careful on a server where
  people who are not logged in may change things (the log warns at start).
- **Logging in.** The login cookie is `SameSite=Strict`, so a login carries into the frame
  only when the dashboard and Simmer are on the same site: the same scheme and the same domain
  under the public suffix, such as `https://ha.example.org` and `https://recipes.example.org`.
  Otherwise (another domain, a plain IP address, `http` beside `https`) the frame shows what a
  visitor without a login may see, as the access settings say ([ACCESS.md](ACCESS.md)).
- **HTTPS.** A dashboard opened over `https://` cannot frame an `http://` Simmer: the browser
  blocks it as mixed content.
- If the frame stays empty, the browser's console names the address it refused: add exactly that
  origin.

Only the page itself may be framed; every other answer of the server still refuses it. Not tried
yet in a real browser inside a real Home Assistant dashboard.

## What was tried

Home Assistant 2026.12 (Container) against Simmer behind an HTTPS proxy, with Authelia 4.39 and
certificates from two private CAs:

- Home Assistant accepted the address, read Simmer's metadata and asked the provider for the
  advertised scopes and the address of `/mcp` as `resource`;
- after the sign-in the entry loaded and Home Assistant received the tools: all of them for a
  person in `simmer-writer`, the reading tools only for a person in `simmer-reader`;
- after the access token expired, Home Assistant renewed it and Simmer accepted the new one.

The set-up in Home Assistant was driven through its API, not clicked through its pages, and
the provider's answer was handed to Home Assistant directly instead of passing through
`my.home-assistant.io` in a browser. Not tried: a tool call from a conversation, Home Assistant
OS, and Home Assistant with the other three providers.
