# Access: who may do what

The `[access]` table of the config file (or the `SIMMER_ACCESS_*` variables) decides who may
use each part of the web API. Nothing else does: every endpoint names its group in the route
table (`src/routes.rs`), and one gate looks up the group's level. The table of endpoints in
`docs/MCP.md` shows each endpoint's group in its "Access" column. The settings themselves are
listed in `docs/SETTINGS.md`.

This page covers the web API only. `/mcp` always needs the access token or, where it is set
up, a sign-in token from an OIDC provider; neither `/mcp` nor `simmer mcp-stdio` is governed by
these levels (section 6).

## 1. Groups

| Group | What it covers |
|---|---|
| `read` | Reading: the recipe list and search, a recipe, its `.cook` file, pictures, tags, categories, ingredients, the filter counts, the export, the sync status, a recipe's history (its versions and their changes), the live preview of unsaved text, and plain (linear) scaling. |
| `add` | Creating a recipe. File import follows it (JSON, upload, an https git address, web addresses). A folder on the server and a git repository over ssh or on the server's disk also need the administrator role (below). |
| `modify` | Changing a recipe, restoring an earlier version of it included. Tags and categories (create, rename, merge, delete, assign), tag groups, pictures (upload), ingredient rename and merge, giving a recipe an id, moving tag definitions into the repository and asking for a re-index follow it. |
| `remove` | Deleting a recipe. |
| `note` | Adding a note to a recipe. |
| `ai` | Using the AI features at all: Ask, smart scaling, recipe drafts, pictures made by AI. Whether a feature is set up is a separate matter; this group says who may use the ones that are. |
| `admin` | Administration: ending sessions, the MCP connection details, giving every recipe an id, the density cache of weight conversion. |
| `shopping_read` | Seeing the shopping lists, the staples and the aisles ([SHOPPING_LISTS.md](SHOPPING_LISTS.md)). |
| `shopping_write` | Changing the shopping lists: their lines, ticks, the recipes on a list, creating and archiving lists, the staples, the aisles and their order, a food's aisle. |
| `meal_plan_read` | Seeing the meal plan ([MEAL_PLAN.md](MEAL_PLAN.md)). |
| `meal_plan_write` | Changing the meal plan: adding, changing, moving and removing entries, and Undo of a remove. |

The two shopping groups apply only while shopping lists are on (`[shopping] enabled`). While
they are off, every endpoint of the lists answers 403 `feature_off` with
`"feature": "shopping"`, whatever the levels say. The lists are shared by everyone who has the
group, like a household's list on the fridge. Adding a recipe to a list needs `shopping_write`,
not `modify`: the recipe does not change. The AI suggestions of a list need `shopping_write`,
not `ai`. Of the endpoints under `/api/shopping/` ([SHOPPING_API.md](SHOPPING_API.md)), the
reads (`GET`) need `shopping_read` and every other one `shopping_write`.

The two meal plan groups apply only while the meal plan is on (`[meal_plan] enabled`). While it is
off, every endpoint under `/api/meal-plan` answers 403 `feature_off` with `"feature": "meal_plan"`,
whatever the levels say. Like the lists, the plan belongs to the household: everyone with the
group sees and changes the same plan. Of those endpoints the reads (`GET`) need `meal_plan_read`
and every other one `meal_plan_write`. The plan does not need shopping lists, and they do not need
the plan.

**The day on a shopping list built from the plan belongs to the list.** When a list is built from
the plan, each recipe on it keeps the day it is planned for. That day is part of the list:
everyone who may see the list sees it (`shopping_read`), also without `meal_plan_read`, and also
after the plan is switched off. It is in the copy the browser keeps of a list for use without a
connection. It goes to nobody else: the apps a list is linked to get its lines, not the days.
Building the list from the plan needs `shopping_write` and `meal_plan_read`, and both switches on.

Some endpoints need more than one group:

| Endpoint | Needs |
|---|---|
| Ask about a recipe (`POST /api/recipes/{id}/ask`) | `read` and `ai` |
| Draft a recipe (`POST /api/recipes/draft`) | `add`; a draft that needs the AI (pasted text, pictures, video, a page without recipe data) also needs `ai` |
| Import from web addresses (`POST /api/backup/import/urls`) | `add`; an address that needs the AI (a video, a page without recipe data) is read only with `ai`, and is a failed item of the batch without it |
| Make a picture with AI (`POST /api/images/generate`; its job: `GET` and `DELETE /api/images/generate/{job}`) | `modify` and `ai` |
| Smart scaling (`POST /api/recipes/{id}/scale` with `mode: "ai"`), and the density lookup of weights (`lookup: true`) | `read` and `ai` |
| What became of a change (`GET /api/operations/{id}`) | any one of `add`, `modify`, `remove`, `note` |

A few endpoints belong to no group:

- **Always reachable**, whatever the levels: the page (`/`) and its files (`/assets/...`),
  `/health`, `/ready`, `/api/version`, `POST /api/login`, `POST /api/logout` and `GET /api/me`.
  A login page needs exactly these.
- **The user's own account** (`PUT /api/me/password`): needs a login
  in every setting.
- **The push webhook** (`POST /api/webhooks/forgejo`): the git server signs it; it is not a
  visitor's request.

## 2. Levels

| Level | Who |
|---|---|
| `anyone` | everyone, logged in or not |
| `user` | everyone who is logged in |
| `admin` | administrators |
| `off` | nobody: the feature is switched off, for administrators too |

`admin` (the group) can be `admin`, `user` or `off`. `anyone` is refused at start and by
`simmer check-config`: the administration features are never open to people who are not logged
in. With `admin = "user"` every logged-in user may end sessions and run the id migration.
Some things need the administrator role whatever `admin` says, because they hand out accounts,
password hashes or the whole server:

- the MCP token (shown, created and replaced for administrators only);
- managing the local accounts (`/api/accounts`);
- the settings (`/api/settings`, [SETUP_API.md](SETUP_API.md));
- the backup with accounts (`GET /api/backup/export/full`), which holds every account's password
  hash, and the accounts part of an import (`"accounts": true` on
  `POST /api/backup/import/{id}`), which could make an account of the importer's choosing;
- imports that use the server itself: a folder on the server (`POST /api/import/dir`, and
  `path` on `POST /api/backup/import/source`), and a git repository given as an ssh address
  (`ssh://...` or `user@host:path`, read with the server's own ssh key) or as a path or
  `file://` address on the server. Anyone with `add` may still import an `https://` or
  `http://` git address, upload files and import web addresses. A refusal says to use an https
  address or ask an administrator. With `add` off these are switched off for administrators too.

The backup's shopping and meal plan parts follow their own groups: an export carries them for
`shopping_read` and `meal_plan_read`, an import takes them for `shopping_write` and
`meal_plan_write`, and the administrator role always may. The level of `admin` plays no part there.
`off` is still off: with `read` or `admin` off the backup with accounts is switched off for
administrators too, and with `admin` off so is the accounts part of an import. The settings stay
reachable for an administrator with `admin = "off"` too, so that the level can be changed back.

"User" and "administrator" mean what the login session says: the role of a local account, or
for an LDAP user `auth.admin_users` and `auth.ldap.admin_group` (the advanced LDAP method
only). Who can log in, and how, is in [docs/LOGIN.md](LOGIN.md).

## 3. Presets

`preset` fills in the levels; a group's own key overrides it for that group.

| Group | `kiosk` | `shared` (default) | `private` |
|---|---|---|---|
| `read` | anyone | anyone | user |
| `add` | off | user | user |
| `modify` | off | user | user |
| `remove` | off | user | user |
| `note` | off | user | user |
| `ai` | user | user | user |
| `admin` | admin | admin | admin |
| `shopping_read` | off | user | user |
| `shopping_write` | off | user | user |
| `meal_plan_read` | off | user | user |
| `meal_plan_write` | off | user | user |

A shopping list and a meal plan show what a household buys and cooks, so no preset makes
`shopping_read`, `shopping_write`, `meal_plan_read` or `meal_plan_write` `anyone`, also where
`read` is `anyone`. An administrator may set either to
`anyone` explicitly, for a kitchen tablet nobody logs in to:

```toml
[access]
shopping_read = "anyone"
shopping_write = "anyone"
```

`shopping_write = "anyone"` gets the protection of open editing (section 5), and the server
warns about both at start and in `check-config`.

- **shared** is what the server did before these settings existed, so a server with no
  `[access]` table behaves as before (with one exception, section 6).
- **kiosk**: nobody needs to log in to read. Changes are off until a key opens them; a kiosk
  where visitors may add recipes and notes is

  ```toml
  [access]
  preset = "kiosk"
  add = "anyone"
  note = "anyone"
  ```

  Logging in still works in a kiosk (an administrator needs it), and the AI features are for
  logged-in users unless `ai = "anyone"`.
- **private**: everything needs a login. Links and printed QR codes to a recipe then only
  work for people with an account: the web UI shows its login page first and goes on to the
  recipe after the login (section 8).

## 4. What a refused request gets

| Case | Status | `error.code` |
|---|---|---|
| Not logged in, and logging in would help | 401 | `unauthorized` |
| Logged in, but the group needs an administrator | 403 | `forbidden` |
| The group is `off` | 403 | `switched_off` |

The error object also carries `group`, the group that refused. With several groups (section 1)
"switched off" is reported before "log in", because logging in would not help.

A draft is the one request whose need for `ai` shows only while it is made (a page that
carries recipe data needs no AI). For it the same order holds between the feature and the
group: where AI drafts are switched off (403 `feature_off`) or no model is set up (503
`unavailable`, or 422 `no_recipe_found` for a page without recipe data), a visitor without
`ai` gets that answer, like everybody else. The refusal for `ai` comes only where the AI could
have made the draft, so "log in" is never said where logging in would not help.

Import from web addresses reads each address like such a draft, in the background. A batch
started by a visitor without `ai` is read without the model: the pages that carry recipe data
are read, and every other address is a failed item whose reason says that it needs the AI
model, which the visitor may not use. The batch itself is not refused.

`GET /api/me` tells the web UI in advance what the visitor may do:

```json
{
  "uid": null, "csrf": null, "admin": false,
  "can": { "read": true, "add": false, "modify": false, "remove": false, "note": false, "ai": false, "admin": false,
           "shopping_read": false, "shopping_write": false, "meal_plan_read": false, "meal_plan_write": false },
  "access": {
    "preset": "shared",
    "login": true,
    "levels": { "read": "anyone", "add": "user", "modify": "user", "remove": "user", "note": "user", "ai": "user", "admin": "admin",
                "shopping_read": "user", "shopping_write": "user", "meal_plan_read": "user", "meal_plan_write": "user" }
  },
  "shopping": { "enabled": false, "unit_hint": "off", "offline": false },
  "meal_plan": { "enabled": false, "week_start": "monday" }
}
```

`can` is the outcome for this visitor. `access.login` says whether anybody can log in at all
(it needs a session secret, which the server makes itself when none is configured, and a login
method: local accounts or LDAP). `GET /api/me` also carries `local` and `login`
(docs/LOGIN.md, section 4). `access.levels` lets the UI tell "log in to do this"
(`user`, `admin`) from "not available here" (`off`). `shopping` says whether shopping lists
are on (`enabled`), which units they prefer (`unit_hint`: `off`, `metric` or `us`) and whether
the browser may keep them for use without the server (`offline`: `[shopping] offline` and the
lists both on; docs/SHOPPING_LISTS.md section 8a); the two shopping groups in `can` say whether
this visitor may use them. `meal_plan` says whether the meal plan is on (`enabled`) and the
first day of its week (`week_start`: `monday`, `sunday` or `saturday`); the two meal plan groups
in `can` say whether this visitor may see and change it. The fields that were there
before (`uid`, `csrf`, `admin`, `drafts`, `images`) are unchanged.

## 5. Open editing and its protection

When `add`, `modify`, `remove` or `note` is `anyone`, people change recipes without a session;
when `shopping_write` is `anyone`, they change the shopping lists, and when `meal_plan_write` is
`anyone`, the meal plan.
A logged-in user's changes are protected against other web sites by the CSRF token; a visitor
has none. So a state-changing request that is let through without a session must pass two
checks (`ai = "anyone"` gets the same two, so another site cannot spend the model's time through
a visitor's browser):

1. **It did not come from another web site.**
   - A browser's `Sec-Fetch-Site: cross-site` is refused.
   - `Origin`, or `Referer` when there is no `Origin`, must be this server's own address when
     it is present: `server.public_origin` when that is set, otherwise the host the request was
     sent to. A request with neither header is not from a web page (a script, `curl`) and passes.
   - The request must be JSON (`Content-Type: application/json`) or carry one of the headers
     `X-Requested-With`, `Idempotency-Key`, `If-Match`, `X-CSRF-Token`. A form on another site
     can send none of these without the browser first asking this server, which says no.
     The file upload (`multipart/form-data`) therefore needs `X-Requested-With`.

   A refused request gets 403 `forbidden`.
2. **A limit per client address**: `open_write_limit` changes (default 60) per
   `open_write_window_secs` (default 60). Over it: 429 `busy` with `Retry-After`. Logged-in
   users are not counted. The client address is the one the login limit uses: an IPv4
   address, or the /64 network of an IPv6 address, so a home line cannot use a fresh address
   for each change. Behind a reverse proxy it is the visitor's address only when the proxy is
   in `server.trusted_proxies`; otherwise every visitor shares the proxy's count. The server
   remembers 10,000 addresses; when they are all in use it forgets the oldest, so a sender
   with many addresses cannot shut everyone else out.

Changes made this way are recorded in the repository with the caller `visitor`, and a note has
no name in its line.

Set `server.public_origin` on a server with open editing. Without it the first check compares
`Origin` with the request's own `Host`, which does not stop a page that points its own host
name at this server (DNS rebinding); with it, requests for any other host name are refused
before they reach the gate. The server logs a warning at start, and `check-config` prints it,
when editing is open, and another when `public_origin` is missing.

Cross-origin access (`server.cors_allowed_origins`) lets the listed sites read what is open to
`anyone`. A change sent from them is refused by the first check.

## 6. The access token is for MCP only

The token (`mcp.token`) authenticates `/mcp` and nothing else. On the web API a request with
`Authorization: Bearer ...` is treated like any request without a login; a 401 says so
("The access token is for /mcp only"). Scripts that used the token on `/api/...` must log in:
`POST /api/login` with `{"uid", "password"}`, then send the session cookie and, on every
state-changing request, the `X-CSRF-Token` from the login answer (and a matching `Origin` when
`server.public_origin` is set). `scripts/e2e_live.py` does this with `E2E_USER` and
`E2E_PASSWORD`. For maintenance from a shell the commands need no token at all:
`simmer sync`, `simmer assign-ids`, `simmer import-dir`.

This is the one change for a server with no `[access]` table.

MCP tools and `simmer mcp-stdio` are not governed by the levels above: the token (or shell
access, for stdio) is the credential there. This holds for the shopping list and meal plan tools
too: `shopping_*` and `meal_plan_*` groups do not apply over MCP, and those tools follow only their
feature switches ([MCP.md](MCP.md#meal-plan)).

Where sign-in with an OIDC provider is set up for `/mcp`
([MCP.md](MCP.md#sign-in-with-an-oidc-provider)), a person's sign-in token is a credential there
too. What it allows comes from its scopes and the person's groups at the provider, never more
than `mcp.mode`. That grant is separate from the levels above: a token that may change recipes
may use everything the write tools offer (adding, changing, deleting, labels, imports), whatever
`access.add`, `access.modify`, `access.remove` and the other groups say for the same person on
the web. A sign-in token does not work on `/api/...` either.

## 7. Checking the settings

`simmer check-config` prints the levels in effect after the preset and the overrides, with the
warnings above:

```
Who may do what (preset kiosk):
  read                         anyone
  add                          anyone
  ...
```

## 8. The web UI follows the same rules

The page asks `GET /api/me` at start (and again after a refusal) and shows each control by what
the answer says this visitor may do, never by "is someone logged in". So a kiosk where anyone
may add shows "Add recipe" to a visitor without a login. The server still decides every request;
the page only avoids offering what would be refused.

| Control | Shown when |
|---|---|
| The menu (hamburger icon, top right) | always, for everyone |
| Menu: who is logged in, "Administrator" | someone is logged in |
| Menu: Library; the footer line | `can.read` |
| Menu: Theme | always |
| Menu: Open on phone | `can.read` |
| Menu: Install app | always, also behind the login wall, where the browser can install Simmer (its own install dialog, or an iPhone or iPad) and it is not already the installed app; nothing the server says |
| Menu: Settings (the page itself too) | `can.admin` |
| Menu: Connect an AI assistant | `mcp.connect` (MCP is not off and the visitor is logged in); the token and its buttons only for administrators ([MCP.md](MCP.md)) |
| Menu: Log in | `access.login`, and nobody is logged in |
| Menu: Log out | someone is logged in |
| "Add recipe" (top bar, the empty collection), the Add pages, the new-recipe editor, "Save as new recipe" after scaling | `can.add` |
| Edit (the pencil button on a recipe's page), the editor of an existing recipe, the editor's Pictures section (upload) | `can.modify` |
| History (a recipe's "More actions"): the versions, one version, its changes | `can.read` |
| "Restore this version" in History | `can.modify` |
| Delete (a recipe's "More actions") | `can.remove` |
| "Add a note" | `can.note` |
| Ask (on a recipe and on the home page) | `ai.ask` and `can.ai` |
| Substitute action on an ingredient row (a recipe page; opens Ask) | `ai.ask` and `can.ai` |
| "Smart (AI)" in the Scale sheet (linear scaling is always there) | `ai.smart_scale` and `can.ai` |
| The "By weight" toggle at a recipe's Ingredients (shown when the detail's `weighable` is true, or `weighable_small` with small amounts chosen) | always; its "Look up with AI" needs `ai.smart_scale` and `can.ai` |
| "Keep these weights" (writes the converted amounts into the recipe, or saves a copy) | `can.modify` for Replace, `can.add` for "Save as a copy" |
| Adding from pasted text or from a picture, reading a video link | `ai.drafts` and `can.ai` (and `can.add`) |
| "Create with AI" in the editor, "Create a picture with AI" on a recipe | `ai.picture_gen`, `can.ai` and `can.modify` |
| Ending sessions (Library) | `can.admin` |

A page that needs a group the visitor lacks sends them to the login when logging in would help
(the level is `user` or `admin`, a login method exists and nobody is logged in), and back to
that page afterwards. Otherwise it says "Not available" with the reason: switched off for
everyone, or for administrators only.

**The login wall.** When `can.read` is false (a private server) the page is only a login: the
top bar keeps the wordmark and the menu with Theme and Log in, there is no search, no "Add
recipe", no footer line, and nothing is requested that would be answered with 401. Every
address, including a shared link or a scanned QR code, leads to the login and then to the page
it named. Logging out, or a session that ends, brings the wall back.

**Refusals.** The page's picture can be out of date (an administrator changed a level, a session
ended). A 401 shows a message with a "Log in" link that returns to the same page; 403
`forbidden`, `switched_off` and `feature_off` each get a plain sentence, and the page asks
`GET /api/me` again so the controls catch up.

**Requests without a session.** Every state-changing request from the page carries
`X-Requested-With: simmer-ui` (and JSON where it has a body), which is what section 5 requires
of a change made without a login.
