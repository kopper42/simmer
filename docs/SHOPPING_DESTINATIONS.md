# Shopping list destinations

A destination is another list app that Simmer keeps its shopping lists in step with. One
server has one destination. It is set in Settings, "Shopping lists", or in
`[shopping.destination]` of the config file ([SETTINGS.md](SETTINGS.md)). Each Simmer list is
then mapped to one list there. The design is section 6 of
[SHOPPING_LISTS.md](SHOPPING_LISTS.md); the endpoints are in [SHOPPING_API.md](SHOPPING_API.md),
"Destinations". This page says, for each type, what to enter and what to expect.

Every write to a list reaches the destination as the lines it changed, whatever the write was:
adding recipes, rescaling or removing one, and building a list from the meal plan, which is one
change however many recipes it adds, rescales and takes off (its outbox row has the kind
`plan_applied`). A destination gets lines, never the days of the plan.

## Home Assistant

Simmer keeps a list in step with a to-do list of Home Assistant, both ways. Tick milk on the
kitchen tablet or ask the voice assistant to add bread, and Simmer's list follows within a
second or two; add a recipe in Simmer and its ingredients appear in Home Assistant.

### What to enter

| Setting | Value |
|---|---|
| `type` | `home_assistant` |
| `url` | Home Assistant's address, as you open it in a browser: `http://homeassistant.local:8123`, or `https://ha.example.org`. Without `/api`. |
| secret | a long-lived access token (below) |
| `user` | not used |
| `tls_ca` | the CA certificate (PEM) when Home Assistant has a certificate from your own CA |

Then press Test. It says the Home Assistant version and the to-do lists it found. Map each
Simmer list to one of them.

### The token

1. In Home Assistant, open your profile (your name at the bottom of the sidebar), then the
   "Security" tab.
2. Under "Long-lived access tokens", press "Create token", give it a name such as "Simmer",
   and copy the token. Home Assistant shows it only once.
3. Paste it into Simmer's secret field, or put it in a file and set
   `SIMMER_SHOPPING_DESTINATION_SECRET_FILE`.

The token acts as the user who made it. Simmer only reads states, calls the `todo` actions and
subscribes to to-do lists; none of these is documented as needing an administrator, but only an
administrator's token has been tried. Simmer sends the
token only to the address you set, never follows a redirect, and never shows it in Settings, an
error or the log. To take Simmer's access away, delete the token in Home Assistant.

### Which lists work

Every to-do list entity (`todo.*`) is offered. Simmer can write to a list that can add, change
and delete items. These work:

- **Local To-do** lists. This is the best choice: it has descriptions, so the recipes and notes
  of a line go with the item. Add one in Home Assistant: Settings, Devices & services, Add
  integration, "Local To-do", and give it a name such as "Groceries".
- The **Shopping list** integration's list. It has no description, so only the title goes
  there.
- Lists of other integrations that can add, change and delete items (for example a CalDAV or
  Todoist list set up in Home Assistant). A read-only list, such as a feed, is shown but cannot
  be mapped.

Simmer cannot make a list in Home Assistant, so "make a list of the same name there" (the
`new_lists = create` setting) does nothing for this type. Make the list in Home Assistant first.

### What goes there

- The item's name is the line's text ("2 lemons"). With `aisle_in_title` on it starts with the
  aisle ("Produce: 2 lemons"), because Home Assistant items have no category.
- The description holds the line's note and the recipes it is for, when
  `recipes_in_description` is on and the list has descriptions.
- A ticked line is a completed item. Clearing "In the cart" in Simmer deletes the items Simmer
  made. Items that were in the list before you mapped it, or that someone added there, are
  never deleted by Simmer.

What comes back depends on `direction` (two-way, send and ticks, send only), as described in
SHOPPING_API.md.

### How changes arrive

Simmer keeps a WebSocket open to Home Assistant and subscribes to each mapped list. When a list
changes, Simmer reads it at once. If the connection drops (Home Assistant restarts), Simmer
connects again after a second, then waits longer each time up to a minute, and reads the lists
as soon as it is back. The polling interval (`poll_interval_secs`) is the fallback: a list is
read at least that often anyway.

### Limits

- Home Assistant items have no change time and no version. Simmer tells changes apart by
  comparing each item with what it last sent. A change made there and a change made in Simmer
  to the same item between two reads are decided by the rules in SHOPPING_API.md.
- Home Assistant does not say which id it gave a new item. Simmer adds the items, reads the
  list again, and takes the new items with the same text. If someone adds an item with the
  same text in Home Assistant in that same second, Simmer may link that one instead; its own
  item then comes back as a new line. Nothing is lost, and items that were there before are
  never taken.
- Due dates are not used.
- The order of items is not kept in step.
- Simmer reads items with the `todo.get_items` action and `?return_response`, so an old Home
  Assistant whose REST API cannot return action data does not work. It was checked with
  Home Assistant 2026.12.
- An answer of Home Assistant (or a WebSocket message) larger than 8 MiB is not read, and the
  sync fails with a message that says so: a list that large cannot be kept in step.

### Checking it against a real Home Assistant

The test suite uses a mock Home Assistant (`tests/shopping_ha.rs`). `dev/ha-live.sh` checks the
module against a real one: it starts a throwaway Home Assistant container (it never touches a
household's), sets it up through its API, adds a Local To-do list, runs the ignored test
`tests/shopping_ha_live.rs` against it, and removes the container. Run it by hand:

```
dev/ha-live.sh
```

It needs docker and the dev network of `dev/pg.sh`, and downloads the Home Assistant image
(about 2 GB) the first time.

## CalDAV

Simmer keeps a list in step with a task list on your own CalDAV server: Nextcloud, Radicale or
Baïkal. Phones then show the list through that server, in Apple Reminders, Tasks.org or any
other app that reads CalDAV tasks. Ticks, new items and changes made on a phone come back to
Simmer.

**Simmer is a CalDAV client, not a server.** It needs a CalDAV server that the household
already runs, and it signs in there with a user and a password like any other app.

### What to enter

| Setting | Value |
|---|---|
| `type` | `caldav` |
| `url` | The server's address (see below). The server's root, your principal, your calendar home or one task list all work: Simmer finds the rest. |
| `user` | Your user name on that server. |
| secret | Your password, or better an app password made for Simmer. |
| `tls_ca` | The CA certificate, when a private CA signed the server's certificate. |
| `poll_interval_secs` | How often Simmer looks for changes made there (default 60 seconds). CalDAV cannot tell Simmer about a change, so Simmer asks. |

```toml
[shopping.destination]
type = "caldav"
url = "https://cloud.example.org"
user = "anna"
secret_file = "/run/secrets/caldav-app-password"
```

Use **https**. Simmer sends the password with every request (HTTP Basic). Over plain `http`
anyone on the way can read it; the connection test says so. Plain `http` is fine only when the
server runs on the same machine or a network you trust.

Simmer never sends the password to another server, so it does not leave the address you gave.
"The same server" means the same scheme, host and port; the one step allowed is from `http` to
`https` on the same host when both use their default port (80 and 443). A redirect on the same
server is followed while Simmer looks for the lists. If the test says the server "sent ... on to
another server", enter the address it names. A list, calendar home or task that the server's
own answer places on another server (another host, port or scheme) is never asked: it is left
out of the lists, and a sync whose answer names such a task fails with "the CalDAV server named
an item on another server". An answer larger than 8 MiB is not read either; a list that large
cannot be kept in step.

### Nextcloud

* **Address**: `https://cloud.example.org` (Simmer asks `/.well-known/caldav`, which Nextcloud
  points to `/remote.php/dav/`), or `https://cloud.example.org/remote.php/dav/` directly. A
  Nextcloud in a subfolder: `https://example.org/nextcloud/remote.php/dav/`.
* **App password**: in Nextcloud, *Personal settings, Security, Devices & sessions*, enter
  "Simmer" and *Create new app password*. Use it as the secret, with your user name. An app
  password is required when the account has two-factor sign-in, and it can be revoked alone.
* Lists made by Simmer show in the **Tasks** app of Nextcloud and in the Calendar app. A
  calendar shared with you read-only is listed but cannot be mapped.

### Radicale

* **Address**: `https://dav.example.org/` (Radicale's root; with the standard port
  `https://dav.example.org:5232/`), or `https://dav.example.org/<user>/`. Behind a reverse proxy
  in a subfolder, the proxied address, for example `https://example.org/radicale/`.
* **Password**: the user's password from Radicale's `htpasswd` file. Radicale has no app
  passwords; make a separate user for Simmer if you want one you can remove alone, and share
  the list with it (or let Simmer make the list in that user's home).

### Baïkal

* **Address**: `https://dav.example.org/dav.php/`, or the server's root when its web server
  sends `/.well-known/caldav` to `dav.php` (Baïkal's documentation explains this).
* **Sign-in**: Baïkal uses Digest sign-in by default, which Simmer does not do. In Baïkal's
  administration, *Settings*, set *WebDAV authentication type* to **Basic** (and use https).
  Without that the test says the server "asks for Digest sign-in".
* **User**: a user made in Baïkal's administration, *Users and resources*, with its password.

### Phones and other apps

The list is a task list of your CalDAV account, so any CalDAV task app shows it:

* **iPhone, iPad, Mac: Apple Reminders.** Add the server as a CalDAV account (on an iPhone
  with iOS 18: *Settings, Apps, Calendar, Calendar Accounts, Add Account, Other, Add CalDAV
  Account*; on older versions *Settings, Calendar, Accounts*; on a Mac: *System Settings, Internet Accounts, Add Other Account, CalDAV account*)
  with the same address, user and (app) password, and switch on *Reminders* for it. The list
  appears under that account, not under iCloud.
* **Android: DAVx⁵ with Tasks.org** (or jtx Board, or OpenTasks). DAVx⁵ syncs the account;
  Tasks.org shows and edits the tasks.
* **Desktop**: Thunderbird (Tasks), Nextcloud's own Tasks app in the browser.

### Why iCloud cannot be a destination

Reminders in iCloud left CalDAV when Apple changed the Reminders app in iOS 13: reminder lists
made or "upgraded" since then are not reachable over CalDAV, and Apple offers no other way for
a server like Simmer to read or write them. So a list in iCloud cannot be kept in step. Apple
Reminders can still show the list: add your own CalDAV server as an account (above).

### What goes there

Each Simmer line is one task (a `VTODO` in its own `.ics` resource):

| Simmer | The task |
|---|---|
| the line's text | the title (`SUMMARY`) |
| ticked | completed (`STATUS:COMPLETED`, with the time it was completed and 100 %) |
| the recipes and notes (with `recipes_in_description`) | the notes (`DESCRIPTION`) |
| the aisle | the category or tag (`CATEGORIES`) |

When Simmer changes a task, it changes only these fields and keeps everything else a phone or
another app added: alarms, a due date, a priority, the sort order, pinned flags. A line without
a description or aisle leaves the task's own notes and categories alone. Simmer changes and
deletes only tasks it made; tasks that were in the list before are taken in once (in
`two_way`) and never deleted.

Not taken in: a **repeating** task (the server stores it as a rule, not as one thing to buy)
and a resource that holds several tasks. A task Simmer made that someone turns into a
repeating one counts as deleted there.

### How changes are found

Every `poll_interval_secs` Simmer asks each mapped list for what changed. Servers that support
sync tokens (RFC 6578: Nextcloud, Radicale, Baïkal) answer with only the changes; others are
compared by their ctag and read in full only when it moved. A write is conditional on the
task's ETag: when a phone changed the task in the meantime, Simmer reads it again and decides
by the rules of SHOPPING_API.md ("What goes there and what comes back") before it writes.

### Lists

The connection test lists the task lists found (calendars that take tasks), says which are read
only, and leaves out calendars that hold events only. *Make a list there* creates a new task
list in your calendar home (`MKCALENDAR`), named like the Simmer list.

### Checking against a real server

`dev/caldav-live.sh` starts a throwaway Radicale in a container, runs the ignored test
`live_caldav_server` of `tests/shopping_caldav.rs` against it (discovery, making a list, writing
tasks, a change made by another client with its own alarm and property, reading it back,
Simmer's update keeping that alarm, a conflict, deleting, a wrong password), and removes the
container. The same test runs against another throwaway server when `CALDAV_LIVE_URL`,
`CALDAV_LIVE_USER` and `CALDAV_LIVE_PASSWORD` reach the test's process. It was last run against
Radicale 3.9.3 and Nextcloud 35.0.4. Never run it against a household's real server.
