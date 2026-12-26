# Shopping lists: design

Status: **built, off by default** (`[shopping] enabled`). The list, staples, aisles, adding from
a recipe, the MCP tools, three destinations (webhook, Home Assistant, CalDAV), the top bar's
item count and the meal planner of section 8 exist (the planner: [MEAL_PLAN.md](MEAL_PLAN.md)). Where the built behaviour differs from
this page, [SHOPPING_API.md](SHOPPING_API.md) (the web API), [MCP.md](MCP.md#shopping-lists) (the
tools) and [SHOPPING_DESTINATIONS.md](SHOPPING_DESTINATIONS.md) (the administrator's guide) are
right: for one, the destination has a single secret (`shopping.destination.secret`), not one per
type. This page collects the research, the intended flows (with
mockups), the destinations a list can be kept in sync with, and the MCP tools. The mockups in
[shopping-lists/](shopping-lists/) were drawn with Simmer's own stylesheets and recipes from a real
collection; the numbered blue notes on them are commentary, not part of the UI. Where a mockup
and this text differ, the text is right; the known differences are listed in section 3.7.

Names of settings, access groups, tables, tools and error codes on this page were proposals; the
built ones are in the documents named above and in [SETTINGS.md](SETTINGS.md).

## 1. Why, and what other apps teach

There is no standard API or schema for a shopping list. schema.org has no `ShoppingList` type
(only `ItemList`, and `Recipe.recipeIngredient` is free text). The closest thing to an
interoperable protocol is iCalendar `VTODO` over CalDAV, which Nextcloud Tasks, Radicale and many
task apps speak. The self-hosted recipe managers (Mealie, Tandoor, Grocy) each have their own
REST shape: an item is a food, a unit, a quantity, a note, a checked flag and a category, with a
link back to the recipe it came from.

What users of those apps say, in short (sources in section 10):

| Complaint | Seen in |
|---|---|
| The plan and the list are not connected: each planned recipe has to be added by hand | Paprika |
| Duplicates are not combined ("olive oil three times"), or "1 piece" and "1 cup" stay apart | Mealie (bugs #3417, #3624), Plan to Eat, Member Kitchens |
| Combining only works after setting up foods and units first | Mealie (its FAQ says so) |
| Imported ingredients arrive as one long string, so nothing can be combined or scaled | Mealie survey |
| Salt and oil land on the list every week | many; staples lists in Paprika and Plan to Eat are praised |
| Ordering aisles is awkward | Mealie (#3426, #3591) |

And what gets praise: the list follows when a meal is swapped, every line says which recipe it
came from, a recipe's items can be removed as a group, editing the list never changes the recipe,
and a shared, live household list (AnyList's draw).

Simmer starts in a good place: ingredients are already structured (name, quantity, unit, note,
from Cooklang), scaling exists, and an AI model is often available for the fuzzy parts.

## 2. Principles

1. **Simmer keeps the list.** Other apps are kept in sync with it (section 6); switching or
   losing a destination loses nothing.
2. **Combine only what is safe, and show it before it happens.** Same food and compatible units
   are summed. What cannot be combined safely stays readable on one line ("2 + 1 cup chopped
   onions") instead of being guessed. Merges Simmer is unsure about are asked, with its
   suggestion preselected. Section 4.3 has the rules.
3. **No setup before it works.** No "define foods and units first". Aisles and conversions are
   guessed the first time a food is seen (by rules, or by the AI when it is on), saved when the
   add is committed, and editable.
4. **The AI works at add time, never at shopping time.** Its answers (aisle of a food, "16 g + 3
   cloves ≈ 1 head") are stored. The list in the store needs no model. (Working without a
   connection is section 8a.) An add never waits for the AI:
   when it is off, not allowed, busy or slow, the rules alone are used.
5. **Every item remembers where it came from**: recipe and servings, the plan day, or "added by
   hand" with who added it. This is what makes rescale, remove and re-sync possible.
6. **Staples are offered, not forced, and not hidden for good.** Skipping them can be switched
   off as a whole.

## 3. Flows

### 3.1 From a recipe

A new **Add to list** button next to Cook and Scale. The dialog names the list it adds to (the
default list, with a picker), starts at the servings last scaled to, shows each line with its
aisle, shows merges with what is already on the list, and leaves staples out with one tap to add
any back.

How the recipe's Cooklang is read:

- a fixed quantity (`=`) is never scaled;
- an optional ingredient (`?`) is shown unticked in the dialog;
- a hidden ingredient (`-`) is left out;
- a reference to an earlier ingredient (`&`) is not counted a second time;
- an ingredient that is a reference to another recipe (`@./other{}`) can be expanded to that
  recipe's ingredients. Only such references are offered, not title matches. The amount asked
  for becomes a scale factor only when it can be compared with the referenced recipe's yield;
  otherwise the dialog asks for the servings. Expansion goes one level deep. The expanded lines
  belong to their own entry under "Recipes on this list", linked to the parent: removing the
  parent removes it too, rescaling the parent asks.

Adding a recipe that is already on the list asks: raise its servings (the default) or add it a
second time.

![Add from a recipe](shopping-lists/01-add-from-recipe.png)

The "As written | By weight" switch of the recipe page is a view kept in the browser and saves
nothing, so it does not change what goes on the list: "Add to list" always takes the amounts as
the recipe has them saved, scaled linearly to the servings chosen.

### 3.2 The lists

There can be several lists ("Groceries", "Costco run"). One is the default; it exists from the
start and is where "Add to list" and the top bar lead. A list can be created, renamed, made the
default, archived and deleted.

A list is grouped by aisle (or by recipe). Each line names its recipes. Merged lines show what
they were made of; lines kept apart say why. Ticked items move to "In the cart" instead of
vanishing. A line can be deleted on its own. A free-text field adds items and accepts a pasted
list; text that cannot be read as an amount and a food ("paper towels", "2x AA batteries") is
kept exactly as typed. The side panel holds the recipes on the list and the staples that were
skipped.

![The list](shopping-lists/02-list.png)

### 3.3 Rescale or remove a recipe

A recipe's menu on the list highlights its lines. Changing servings changes its share of every
line, merged ones too. Removing it removes its own items and takes its share off shared lines.
Both are computed from what was stored when the recipe was added (section 4.1), so a later edit
of the recipe does not change the list unless the user asks to refresh it.

What happens to a line that was ticked, changed by hand or deleted is in section 4.4.

![Rescale or remove a recipe](shopping-lists/03-rescale-remove.png)

### 3.4 From the week's plan

Built as the meal plan, which has its own design: [MEAL_PLAN.md](MEAL_PLAN.md), section 5 for
building the list (the web API is in [SHOPPING_API.md](SHOPPING_API.md), "From the meal
plan"). One action builds the list from a date range. Leftover days point at the meal they
reuse and are not bought twice. Only uncertain merges ask.

Building again after the plan changed is an **Update**: recipes taken off the plan lose their
items, new ones are added, hand-added and ticked items are untouched. The second mode drawn
here, **Add on top**, was dropped (MEAL_PLAN.md, section 13).

![From the plan](shopping-lists/04-plan-to-list.png)

### 3.5 Staples and aisles

A default staples list, suggestions from what the collection uses most (they can be dismissed),
and a "running low" mark. A staple marked running low is put on the default list the next time
anything is added to it, and the mark clears when that item is ticked. A master switch, "Skip
staples when adding recipes", turns the skipping off.

A food can also be marked as a staple where it is seen: "I always have …" on a line of the "Add to
list" dialog (the line moves to the staples left out, with Undo), and "I always have this" in a
list line's sheet (the line comes off the list, with Undo).

A staple matches an ingredient by its whole normalised name (section 4.2) or one of its listed
synonyms: "kosher salt" with the synonym "salt" covers both, and neither covers "celery salt".

The default aisles, in order: Produce, Bakery, Meat & seafood, Dairy & eggs, Frozen, Pasta, rice
& grains, Soups & canned, Baking, Spices, Condiments & oils, International, Snacks, Drinks,
Household, Other. A food with no known aisle goes to Other. Aisle order is dragged to match the
store. A food's aisle is guessed once and can be corrected here or on the list; correcting it on
the list changes it for future lists too, and the control says so.

These are household tasks, not administration (section 5).

![Staples and aisles](shopping-lists/05-staples.png)

### 3.6 Sending a list, and in the store

Users see the one destination the administrator chose (section 6) with its sync status, plus
copy as text and print, which are always there. Setting a destination up is in the settings
page, for administrators only.

The printed list is the open lines by aisle (or by recipe, as grouped on screen), each with an
empty box to tick with a pen. Right under the last line it ends with a small QR code of the
list's address on this server (about 25 mm wide, captioned "This list on Simmer" with the
address written out) and the time it was printed, in the browser's language and local time
("Printed 12 December at 17:49"). A phone that scans the code opens the list as it is now; the
time tells a paper from an older one. The address names the list itself, also for the default
list, so the paper keeps opening the same list when another one becomes the default. The code
stays with the last lines: a short list is one sheet, and the code is never alone on a new
one. It is on paper only, and there is no setting for it.

The phone view has big targets, aisle order, a progress bar and an undo toast. A hint for the
shop's units (≈ 1¾ lb beside 800 g) follows a setting: off, metric or US. Only conversions
within mass or within volume are hinted. A hint across the two ("130 g ≈ ½ cup") would use the
density table of section 4.3 and can come later.

One thing on the phone mockup comes later than the list itself (section 8): ticks from other
people appearing at once. Until then the page asks the server for changes every few seconds.
Where the server cannot be reached, the list can still be read and ticked when the
administrator switched that on (section 8a); the ticks are sent when the server is back.

![Send a list](shopping-lists/06-send.png)

![On a phone in the store](shopping-lists/07-phone.png)

### 3.7 Where the mockups differ from the text

- `06-send.png` shows two destinations and "Set up" buttons in the users' dialog, and describes
  CalDAV as "subscribe to the list". There is one destination, setup is for administrators, and
  Simmer is a CalDAV client, not a server (section 6.1).
- `08-admin-ha.png` and `09-admin-caldav.png` list iCloud among the CalDAV servers. It is not
  one that works (section 6.1).
- `08-admin-ha.png` says the token is "stored like the AI key". It is stored like the MCP token
  (section 6.4).
- `02-list.png` and `03-rescale-remove.png` use shorter aisle names than section 3.5.
- `07-phone.png` shows live ticks, which come in a later step, and ticking without a
  connection, which is section 8a.

## 4. Data model (sketch)

Lists are application state, not recipes, and cannot be rebuilt from the git repository. On
PostgreSQL the index lives in the schema `public`, which `scripts/rebuild-index.sh`, a rollback
and the restore drill drop and rebuild. **Every table here lives outside `public`**, in the
schema `user_state` beside the saved preferences and local accounts (or a schema of its own that
the rebuild leaves alone in the same way), and nothing in it has a foreign key into `public`.
The SQLite migrations follow the same rule: no rebuild path may drop these tables. The migration
follows the one of the density cache (`0016_density_cache.sql`): because the record of applied
migrations is in `public`, it runs again after every rebuild against tables that are still
there, so every statement is `IF NOT EXISTS`. A recipe is
referred to by its id as a soft reference, with its title stored beside it, so a line still
reads well after the recipe is deleted or its id changes.

### 4.1 Tables

```
shopping_list       id, name, is_default, store_id, archived_at, created_at, updated_at, revision
shopping_item       id, list_id, food_key, name, display_text, note, aisle_id,
                    total_min, total_max, total_unit      -- only when the sources add up safely
                    override_text                          -- set when a person changed amount or name
                    checked_at, checked_by, removed_at, removed_by,
                    position, added_by, added_at, revision
list_recipe         id, list_id, recipe_id, recipe_title, recipe_revision, servings (nullable),
                    scale_factor, parent_id (nullable), plan_entry_id (nullable, later)
item_source         id, item_id, kind (recipe | plan | hand | remote), list_recipe_id (nullable),
                    base_min, base_max, unit, fixed (bool), note, raw_text
staple              food_key, name, synonyms (JSON text), running_low (bool)
store               id, name                               -- one to start with
aisle               id, store_id, name, position
food_aisle          food_key, aisle_id, source (rule | ai | user)
food_conversion     food_key, from_unit, to_unit, factor, source (ai | user)  -- counts only
density_confirmed   food_key                               -- an AI density a person accepted
list_destination    list_id, remote_list, sync_cursor, last_pull_at, last_error, retry_at
sync_link           item_id, remote_id, remote_etag, synced_at,
                    pushed_title, pushed_checked, pushed_note
item_history        item_id, at, by, origin (local | remote), field, old, new
list_write          key, caller, request_hash, result, at  -- idempotency of list writes
outbox              id, list_id, at, change               -- read by `simmer serve`
```

- `list_recipe` is one addition of a recipe to a list, with its own id, so the same recipe can
  be on a list twice and an expanded sub-recipe has its own entry (`parent_id`). It stores the
  recipe's revision at the time and the scale factor. `servings` is empty for a recipe without
  numeric servings, which Simmer scales by factor.
- `item_source` stores each source's **unscaled** amount (`base_min`, `base_max`, `unit`) and
  whether it is fixed. A source's share is base × the scale factor of its `list_recipe`, so a
  rescale is computed again from the base, never from the previous result. A hand-added or
  remote item has one source with `raw_text`, the text as typed, and amounts only if it could be
  read.
- The amount of a line is **derived from its sources**, not stored as one number and unit.
  `total_*` is filled only when every source has the same dimension and the rules of section 4.3
  let them be added; a range plus a number stays a range. Otherwise the line is shown from its
  sources, grouped by unit ("2 + 1 cup chopped"). `display_text` is the line as shown, kept for
  sync and for copy and print.
- Unit conversions within one dimension (g and kg, oz and lb, tsp, tbsp, cup, ml, l) are a table
  in the code, not in the database. Between volume and mass the densities of weight conversion
  are used (`src/density.rs`: the built-in table and `user_state.density_cache`), not a second
  table. `food_conversion` holds only what a density cannot say: counts and units such as
  clove, head and bunch.
- A line deleted by a person keeps its row with `removed_at`, so a rescale, a plan update or a
  sync does not bring it back (section 4.4).
- Destination secrets are not in these tables (section 6.4).
- `plan_entry_id` names the meal plan entry a recipe on the list was built from, with
  `plan_day` and `plan_factor` beside it (MEAL_PLAN.md, section 3). The source kind `plan`
  that the tables allow is not used: a recipe built from the plan has sources of kind
  `recipe`.

### 4.2 What counts as the same food

Merging, staples, aisles and conversions all use one key, `food_key`: the words of the name as
weight conversion reads them (`density::words`: lower case, accents folded, each word singular)
without its preparation and size words ("chopped", "sifted", "large"). One word list serves
weights and lists. So "Onions, chopped" and "onion" are the same food, and "large eggs" and
"eggs" are too. A word that changes the food is never dropped: "almond flour" is not "flour",
"brown sugar" is not "sugar" and "red onion" is not "onion".

The names the density table groups are not one food: chicken and beef stock weigh the same per
cup, and so do red and white wine, but a shop sells them apart. A food's density is still found
by its name, so "chicken stock" is weighed as stock. "Hot", "cold", "warm" and "raw" stay in the
key ("hot sauce" is not "sauce") unless the rest is a food the density table knows ("cold
butter" is butter). The ingredient index's own key is only the lower-cased name and is not used
here. Staple synonyms do not merge lines.

### 4.3 What is combined, kept apart or asked

| Inputs | Result |
|---|---|
| 500 g + 1 kg flour | 1.5 kg, combined (same dimension, code table) |
| 2 cups + 500 ml broth | combined, shown in the unit of the first source |
| 1–2 cloves + 3 cloves | 4–5 cloves, combined, stays a range |
| 1 tsp salt + salt to taste | 1 tsp, with "and to taste" noted |
| 1 cup flour + 250 g flour | ≈ 375 g, combined and marked "≈" (density from the built-in table or an administrator) |
| 1 cup of a food whose density came from the AI + 100 g of it | kept apart on one line; asked once, then combined like the row above |
| 1 cup + 100 g of a food with no known density | kept apart on one line, not asked |
| 2 onions + 1 cup chopped onion | kept apart on one line; asked, with a suggestion |
| 3 onions + 200 g onion | kept apart on one line; asked, with a suggestion |
| 16 g garlic + 3 cloves + 1 head | kept apart on one line; asked, with a suggestion |
| 2 cups BBQ sauce + 1 bottle | kept apart, not asked |
| the same food, chopped and sliced | combined; both notes kept |

Volume and mass of one food are added with its density, the same arithmetic as "By weight"
(`src/density.rs`), and the result is in grams and marked as an estimate. A density from the
built-in table or from an administrator is used without asking. One the AI gave is offered and
used without asking only after a person has accepted it once. An add never starts a density
lookup of its own; it uses what the table and the cache already know. Anything that involves a
count, or a unit like head, bunch or clove, is never added silently. The AI (or a rule) may suggest a result and a factor, which is preselected in
the dialog. A factor saved from the AI is a suggestion: it is offered again next time but
applied without asking only after a person has confirmed it once (`source = user`). A person's
answer to a question ("make it 4 onions") is stored as the line's `override_text`.

This table is also the test plan for the first step.

### 4.4 Ticked, changed and deleted lines

One "edited" mark would freeze too much, so three things are kept apart:

- **Changing a note or an aisle** changes nothing else. The line still follows its recipes.
- **Changing the amount or the name** sets `override_text`. The line shows that text; its
  sources are still tracked underneath. A rescale or a removed recipe does not change the text,
  and the line says "changed by hand, calculated amount: …" with a way to go back to the
  calculated amount. When the last source is removed, the line stays as a hand-added one.
- **Deleting a line** sets `removed_at`. Nothing recreates it until a person adds that food
  again by hand or adds a recipe and ticks it in the dialog.
- **A recipe with no line left** leaves "Recipes on this list" by itself: once none of its
  lines (its sub-recipes' included) is open or ticked, because the cart was cleared or the last
  line deleted, here or in the linked app. Its deleted lines that no other recipe on the list
  shares are then deleted for good, so the next "Add to list" of the recipe adds it as new, with
  all its lines.

A ticked line means "bought". After that:

| Event | Untouched line | Ticked line |
|---|---|---|
| A recipe adds more of the food | amount grows | the line stays ticked as bought; a new unticked line holds the extra amount |
| A recipe is rescaled up | amount grows | as above |
| A recipe is rescaled down or removed | amount shrinks, or the line goes | the line stays ticked and shows "bought 4 cups, now needed 3" |
| Untick | n/a | the line and any extra line for the same food become one again |
| Clear "In the cart" | n/a | the ticked lines are removed, their sources with them; a recipe left with no line leaves the list |

### 4.5 Writes from several people

A list is ticked from several phones at once, so the rules for recipe writes do not carry over.

- A tick sets a state (`checked: true` or `false`), never toggles, and takes no revision: the
  last one wins. The same goes for clearing the cart.
- A change to one item (amount, name, note, aisle) takes that item's revision.
- A change to the list's structure (add recipes, rescale or remove a recipe, a plan update)
  takes the list's revision. A tick does not raise the list's revision.
- A revision here is a counter, not a blob SHA. A mismatch answers 409 with the list or item id
  and its current revision.
- Idempotency keys work as for recipe writes, but the record is the table `list_write` (kept 90
  days). Recipe writes find theirs in commit trailers, and a list write makes no commit.

`simmer mcp-stdio` and the other commands are separate processes that open the same database.
Every list write, from any process, adds a row to `outbox`; `simmer serve` reads it (by polling,
or `LISTEN/NOTIFY` on PostgreSQL) and from there feeds the destination, the webhook and, later,
live updates in the browser. A change made over stdio therefore reaches the destination too.

### 4.6 Backup

Lists, staples, stores, aisles, learned aisles and conversions are new state that the backup
must carry, which is a new version of the `simmer-backup` format ([BACKUP.md](BACKUP.md)) and of
`simmer export-user-state`. `sync_link`, `list_destination`, `outbox`, `list_write` and the
destination's secrets belong to one installation and are left out. An import keeps lines whose
recipe was not imported; they show the stored title. This is part of step 1.

## 5. Access and switches

**The feature switch.** `[shopping] enabled` (`SIMMER_SHOPPING_ENABLED`), off by default. Off:
the pages, the API and the MCP tools are not offered, a call answers 403 `feature_off` with
`feature: "shopping"`, and nothing is synced. Lists and settings are kept and come back when it
is switched on again. The setup screen offers it as a checkbox, so a new server turns it on with
one click; an upgrade never turns it on. A meal planner, when it is built, gets its own switch,
also off by default; the list does not need it.

**Access groups** in `[access]` ([ACCESS.md](ACCESS.md)), like the split for recipes:

| Group | Covers | `kiosk` | `shared` | `private` |
|---|---|---|---|---|
| `shopping_read` | Seeing lists, staples and aisles | off | user | user |
| `shopping_write` | Changing lists (items, ticks, recipes on a list, creating and archiving lists), staples, synonyms, aisles and their order, a food's aisle | off | user | user |

Lists are shared by everyone who has the group (a household list); per-person lists can come
later if asked for. A list shows what a household buys and cooks, so neither group ever
defaults to `anyone`, also where `read` does. An administrator may set `anyone` explicitly (a
kitchen tablet nobody logs in to); it then gets the same checks as other changes without a
session. A group that is `off` answers `switched_off`, as everywhere.

The destination, its secrets and the list mapping (section 6) are administration.

These levels govern the web API. `/mcp` and `simmer mcp-stdio` are not governed by `[access]`:
there the token (or a sign-in token, [MCP.md](MCP.md#sign-in-with-an-oidc-provider)), the
feature switch and `[mcp] mode` decide (section 7).

**The AI at add time** is a fifth AI feature, `[ai.features] shopping`, under the master switch
`[ai] enabled`. It guesses the aisle of a new food and suggests results for merges that are
asked. The call is made by the server as part of the add; the user needs `shopping_write`, not
`ai`, and is shown a suggestion, never the model's text. The server remembers the answers in
memory, so a food is asked about once, and a preview waits for the model 2 seconds at most: a
later answer is used by the next preview. When the feature is off, the endpoint is unset, a
request is already running (`429 busy`), the model failed a short while ago or the answer is
not there yet, the add goes on with rules alone: the food goes to Other and the amounts stay
apart.

Other settings, in the form of [SETTINGS.md](SETTINGS.md): `[shopping] unit_hint` (off, metric,
us), `[shopping] offline` (section 8a) and the destination's settings in section 6.4.

## 6. Destinations

The administrator picks **one destination type for the server** in a new settings section,
*Shopping lists → Where lists go*, and maps each Simmer list to a list there (picked from what
the connection found, or made there). What happens to a newly created list is a setting: ask, or
make a list of the same name there. One type per server keeps the settings simple; a destination
per list is possible later if households really use different apps for different lists.

![Destination settings, Home Assistant](shopping-lists/08-admin-ha.png)

![Destination settings, CalDAV](shopping-lists/09-admin-caldav.png)

### 6.1 Types

| Type | Two-way | How changes arrive | How fast | Setup | Notes |
|---|---|---|---|---|---|
| Simmer only | n/a | n/a | n/a | none | Always available |
| **Home Assistant** to-do entity | yes | WebSocket subscription, then the items are fetched again | seconds | address, long-lived token | An item has a title, a description and a status only, so the aisle can go as a title prefix at most. Also gives kitchen tablets, voice (Assist) and automations |
| **CalDAV** tasks (`VTODO`) | yes | Polling: sync-token (RFC 6578) where the server has it, else ctag and ETags | the polling interval | address, user, app password | Simmer is a client of a server the household runs: Nextcloud, Radicale, Baïkal. Aisles can go as `CATEGORIES` |
| **Grocy** | yes | API polling | the polling interval | address, API key | Items go as notes without a product; matching to Grocy products is a later addition |
| **Todoist** | yes | Sync API polling; webhooks only where the server has a public address | the polling interval | API token | Aisles become sections |
| Microsoft To Do | yes | Graph API polling or subscriptions | the polling interval | the admin registers an app with Microsoft | The sign-in app is the hard part for self-hosters |
| Google Tasks | yes | API polling | the polling interval | the admin registers an app with Google | Same |
| **Webhook** | no | n/a | seconds | a URL | JSON after every change; covers n8n, Node-RED, scripts |

**Simmer is a CalDAV client, not a server.** Phones reach the list through the household's own
CalDAV server: Apple Reminders (with a CalDAV account for that server), Tasks.org or DAVx⁵ show
its task lists. iCloud is not offered: reminder lists in iCloud have not been reachable over
CalDAV since Apple changed Reminders in iOS 13, so a household's iCloud list cannot be a
destination. `test()` offers only collections that accept `VTODO` and can be written.

Left out on purpose: **Bring!** and **AnyList**. Their only APIs are unofficial and
reverse-engineered, so they break without warning and may go against their terms. The webhook
lets a user connect them at their own risk.

[TODO: confirm each provider's API details against its current documentation before building
that destination; the rows above for Grocy, Todoist, Microsoft and Google are from general
knowledge.]

### 6.2 How a destination is built

Each type is a module behind one interface:

- `test()`: connect, report the version and what was found;
- `lists()`: the destination's lists, for the mapping;
- `create_list(name)`: where the destination can;
- `push(changes)`: send added, changed, ticked and removed items;
- `pull(cursor)`: for two-way types, the changes made there;
- `capabilities()`: two-way or not, can create lists, categories, a description field, push or
  polling. The settings cards show these as tags.

Pushes are sent by `simmer serve` from the outbox (section 4.5), never inside the request that
changed the list, so a slow or unreachable destination does not delay a tick. Changes made
together (a recipe with fifteen ingredients) go as one batch. A failed push is retried with a
growing delay; the error and the next attempt are shown with the sync status.

Items go out as text the target can show: amount and name as the title ("8 lb pork butt
roast"), recipes and notes in the description where there is one, the aisle as a category or
section where the target has them (optionally as a title prefix where it does not). Which of
these to send is a setting.

### 6.3 Sync rules

**What Simmer owns.** Simmer only changes and deletes remote items it created, which are the
ones with a `sync_link`. Items already in a remote list when it is mapped are never deleted; in
two-way mode they are pulled once as hand-added items. A remote list is mapped to one Simmer
list at most. When a mapping or the destination is changed or removed, the remote items stay as
they are and their links are dropped.

**Direction** is a setting with three values:

- **two-way**: everything below;
- **send and ticks**: the only change taken from the remote side is ticked or unticked;
- **send only**: the remote items Simmer owns mirror the list; changes made to them there are
  overwritten at the next push. The setting says so.

**Telling changes apart.** `sync_link` keeps what Simmer last sent (`pushed_title`,
`pushed_checked`, `pushed_note`). A remote item is compared with that, field by field, not with
clocks: Home Assistant items carry no modification time and CalDAV's is set by the client. A
remote value equal to what was pushed is not a change, so Simmer's own pushes do not come back
as edits; titles are compared after trimming and case-folding, so a remote that tidies the text
does not look like an edit.

| Remote event | What Simmer does |
|---|---|
| Ticked or unticked | The same, by the rules for ticked lines (section 4.4). A tick always wins over a local change of amount; the two do not compete |
| Title changed, local line unchanged since the last push | The text is read by the free-text parser. Same food: the new amount becomes the line's `override_text`. Another food or unreadable: the text is kept as `override_text` as typed, the sources stay, and the line is marked "changed in <destination>" |
| Title changed and the local line changed too | The local line wins and is pushed again; the remote text is kept in `item_history` |
| Item deleted | The line gets `removed_at` (section 4.4), so a rescale or plan update does not bring it back |
| New item | A hand-added item (`kind = remote`). Text that cannot be read as an amount and a food is kept as typed, with no amount, in Other |
| Simmer clears "In the cart" | The owned remote items are deleted |

Free text, here and in the list's own add field, is read by the parser the drafts use for
ingredient lines (`src/draft/ingredients.rs`), not the Cooklang parser.

The option "keep ticked items for a day before removing them" is about the destination only:
when on, a ticked item stays in the remote list for a day and is then deleted there. It does not
remove anything from Simmer's list.

### 6.4 Settings and secrets

The connection (type, address, user, direction, polling interval, what an item carries) is in
the config file under `[shopping.destination]`, like other settings; the mapping of lists is in
the database.

A secret is kept the way the MCP token is: saved from the settings page into a file under
`<data directory>/secrets/` and never shown again, or given by a variable, in which case it is
fixed and the page says so. Both forms of the variable exist, as for other secrets, and the
direct one wins: `SIMMER_SHOPPING_HA_TOKEN` and `SIMMER_SHOPPING_HA_TOKEN_FILE`,
`SIMMER_SHOPPING_CALDAV_PASSWORD` and `SIMMER_SHOPPING_CALDAV_PASSWORD_FILE`, and so on. The
config file only ever names a file (`token_file`).

Destinations on a home network often have a certificate from a private CA and a private
address: there is a `tls_ca` setting as for LDAP, private addresses are allowed (the address is
set by an administrator), and a redirect is never followed with the token attached.

**The webhook.** One POST per batch of changes, sent from the outbox, with a 10 second timeout
and retries. The body is the whole list (`{list, items, recipes, revision}`) plus the ids that
changed, so a receiver needs no state. Each request is signed with an HMAC of the body in a
header, with a secret kept like the others; without a secret the webhook is not sent, as Simmer
refuses unsigned webhooks coming in.

## 7. MCP

When the shopping-list feature is on, the MCP server ([MCP.md](MCP.md)) offers list tools. They
are thin wrappers over the same service layer as the web pages, like every other tool:

- feature off: the tools are not listed and a call answers `feature_off`;
- `[mcp] mode = read-only`: only the read tools are listed; a write answers `mcp_read_only`;
- the token decides who may call them; the `[access]` groups of section 5 are for the web API;
- revisions and idempotency keys follow section 4.5;
- an item added over MCP records its caller (`bearer`, or the stdio actor) as `added_by`;
- MCP is a way in, not a destination: a change made over MCP is an ordinary change and goes out
  to the configured destination like any other, also from `simmer mcp-stdio`;
- destination settings (tokens, passwords) stay in the settings page; MCP reports sync status
  only;
- everything the web UI can do with a list has a tool, as MCP.md requires.

Every tool that works on one list takes `list`: an id, the list's exact name (case ignored) or
`default`; left out, the default list. Deleting, archiving and making a list the default need it.
The item tools take the item's id, the recipe tools the id of the recipe's entry on the list.
[MCP.md](MCP.md#shopping-lists) has the arguments and the routes each tool covers.

| Tool | Read-only | What it does |
|---|---|---|
| `shopping_lists_list` | yes | The lists, with counts, the linked destination and its sync status |
| `shopping_lists_get` | yes | One list: its store's aisles, the items (amount, sources, aisle, checked, revisions, open questions), the recipes on it, the skipped staples |
| `shopping_lists_text` | yes | The open lines by aisle as plain text |
| `shopping_lists_create`, `_update` (rename, make default, archive or bring back; `list` required), `_delete` | no | The life of a list |
| `shopping_lists_preview_add` | yes | Recipes with servings, or a range of days of the meal plan: what would be added, merged or skipped as a staple, and the questions to answer. Writes nothing, learned aisles included |
| `shopping_lists_add_recipes` | no | Commits a preview with `preview_token`, `learned`, the answers and any lines to exclude or include. Learned aisles and confirmed conversions are saved here |
| `shopping_lists_rescale_recipe`, `_remove_recipe`, `_refresh_recipe` | no | Change a recipe's servings, take it off, or read it again after it was edited, adjusting its share of merged lines |
| `shopping_lists_add_items` | no | Free text, e.g. `["2 lemons", "paper towels"]` |
| `shopping_lists_check` | no | Set items ticked or unticked, by id or by name |
| `shopping_lists_update_item`, `_answer_item`, `_delete_item`, `_restore_item` | no | Amount, name, note, aisle; answer a line's question; remove one line, and bring it back |
| `shopping_lists_clear_checked` | no | Clear "In the cart" |
| `staples_list`, `staples_update` | yes / no | Read staples and suggestions; add, change (synonyms, running low) or remove a staple, dismiss a suggestion, the `skip_staples` setting |
| `aisles_list`, `aisles_update` | yes / no | Stores, aisles and the foods' learned aisles; the order of a store's aisles, a food's aisle |

Details that matter to an assistant:

- **A preview's questions and answers.** Each question has an id, the food, the amounts and a
  suggestion. An answer is one of `{"use": "suggestion"}`, `{"use": "apart"}` or
  `{"use": "text", "text": "4 onions"}`. A question left unanswered keeps the amounts apart.
- **What a `preview_token` holds.** The list, the recipes with their servings and revisions, and
  the revisions of the lines the add would touch. It is good for 15 minutes. A tick or a change
  to another line does not spoil it; a change to a touched line, to one of the recipes or to the
  staples does, and the commit answers 409 `preview_expired` with a fresh preview.
- **Ticking by name.** `shopping_lists_check` with several names applies those that match one
  line and returns the rest: `{applied: [...], ambiguous: [{name, candidates}], not_found:
  [...]}`. Nothing is guessed.
- **Errors**: `not_found`, `conflict` (with the id and current revision), `preview_expired`,
  `feature_off`, `mcp_read_only`, `bad_request`.

Meal-plan tools (`meal_plan_get`, `meal_plan_set`) join once a planner exists.

The preview-then-commit pair matters most for assistants: they cannot see the dialogs in
sections 3.1 and 3.4, so they get the same information as data ("this merges, these are
skipped, decide these two") before anything is written.

What it enables: "add what I need for Butter Chicken for 8" (preview, ask about the onions,
commit); "what's left on the list?"; "plan three dinners that use what's already on the list";
and voice through Home Assistant Assist, which can use MCP servers.

## 8. Order of work

1. The list itself: the tables outside `public`, the feature switch and the two access groups,
   lists and their life, the list page (asking for changes every few seconds), add from a
   recipe with the merge rules of section 4.3, staples, aisles, copy and print, the write rules
   and the outbox of section 4.5, the backup format, the MCP tools. Destinations: the interface,
   "Simmer only" and the webhook.
2. Home Assistant (two-way, pushed, fits a home server).
3. CalDAV (the nearest thing to a standard; phones' own list apps through the household's
   server).
4. Live updates in the browser (server-sent events fed from the outbox).
5. Without a connection (section 8a): the list can be read, and ticks made there are kept and
   sent later (a queue of ticks, replayed as states). Done.
6. A meal planner and building a list from it (section 3.4): designed in
   [MEAL_PLAN.md](MEAL_PLAN.md).
7. Todoist and Grocy, if asked for (Grocy product matching with it); Microsoft and Google last.

## 8a. Without a connection

A phone in a shop often cannot reach a server that stands at home. With `[shopping] offline`
on, the browser keeps what it needs to show the lists there.

**The setting.** `[shopping] offline` (`SIMMER_SHOPPING_OFFLINE`), off by default, in Settings
under "Shopping lists" as "Use without a connection". It changes without a restart. It needs
the lists on: `GET /api/me` reports `shopping.offline: true` only when both are on. It also
needs https (or `localhost`): browsers have no service worker on plain http, so nothing is kept
there and the setting does nothing.

**What the browser keeps.**

- The page, its scripts, styles, icons and the manifest. A service worker (`GET /sw.js`) keeps
  them in a cache named after the build. It keeps nothing else: no recipe, no picture, no
  answer of the API.
- The shopping lists, in the browser's IndexedDB (database `simmer-offline`): each list as it
  was last read, the names of the lists, and the answer of `GET /api/me` without its CSRF
  token. The default list is fetched in the background at every start, so it is there without
  having been opened. Other lists are kept once they were opened.
- No password, no session and no token. The session cookie is the browser's own, as before.

Recipes are not kept. Without the server, Home says so and offers the shopping list.

**The worker.** `build.rs` writes `/sw.js` from the template `static/sw.js`: the build's
identity (the asset version and the page's digest together) and the list of addresses to keep
(`/`, every script, the styles, the icons, the manifest). The server answers it at the root
with `Cache-Control: no-cache`.

- Install: every address is fetched. One that fails stops the install, and the worker of the
  build before stays, with its complete cache.
- `/`: the network first. The kept page is used when no answer comes within 3 seconds, or the
  server fails (5xx).
- `/assets/...`: the kept file, else the network.
- Everything else is not touched: `/api`, `/images`, `/mcp`, and every request that is not a
  GET. A handler that fails falls back to the network.
- A new build: the new worker takes over at once, deletes the caches of older builds and tells
  the open pages. A page of another build shows "Simmer was updated. Reload the page to use the
  new version." A page that comes back into view asks the server for a newer worker.

**Switching it off.** With the setting off, `GET /sw.js` answers another worker
(`static/sw-off.js`) that deletes the caches and the kept lists and removes itself. A browser
asks for `/sw.js` again when the page is next opened, so every browser that comes back is
cleaned. The page does the same on its own when `GET /api/me` says the setting is off.

**On the list page.** When the server gives no answer, the page shows the kept copy with a note
above the lines: "Saved copy from 14:05. Ticks are sent when the connection is back." Lines can
be ticked and unticked there (below). Nothing else can be changed: no add field, no line menu,
no Clear. The page keeps asking; after the first full read that succeeds, the note goes and the
list can be changed again. The same happens when the connection drops under an open page.

- The note always shows the time of the copy. A copy older than 24 hours is shown as a warning
  ("This copy is more than a day old.").
- A copy is deleted 7 days after the server last gave or confirmed it. The saved answer of
  `GET /api/me` has the same limit: after 7 days without the server, the app shows nothing.
- A list that was never opened on this device says "This list is not kept on this device".

**A start without the server.** `GET /api/me` gets no answer, so the page uses the saved one:
the same user, the same rights, no CSRF token, and a mark that the session is a saved one. With
that mark nothing is sent to the server (a tick is kept for later, see below). When the server answers again (the page asks when the browser
says it is online, when the page comes into view, and with "Try again"), the session is loaded
anew.

**Whose copy it is.** Every copy carries the user name it was read for.

- Another user logs in on the device: the copies of the user before are deleted.
- Logging out deletes all copies, also when the server could not be told. The page then says
  that the device is still logged in on the server and to log out again later.
- On return, a 401, or a 403 because the lists are off or the user may no longer read them,
  deletes the copies. So does a session that ended.
- A lost phone shows the lists it kept for up to 7 days to whoever can open its browser.
  Nothing else of the server is on it.

**Ticks without the server.** A tick on a kept copy changes the copy and is kept in the
browser, one entry per line with the state wanted last: `{ list, item, checked, at, key,
owner }`. Ticking a line twice leaves one entry. The note counts them: "3 ticks waiting to be
sent." A tick whose request gets no answer under an open page is kept the same way, with no
error shown.

Sending them (the replay) is done by the page, not by the service worker: when a request
succeeds again, when the browser says it is online, when the page comes into view, and before
the list page reads a list.

1. `GET /api/me`: who is logged in now.
2. One `POST /api/shopping/lists/{id}/check` per list, with the states as they are wanted, and
   with the `Idempotency-Key` that was stored with the entries. More than 200 lines of one list
   go out in several requests, each with its own key. A request that got no answer is sent
   again with the same key, so the server sees one request. When a line of such a request is
   ticked again, the request would differ, and its entries get a new key.
3. The list is read in full.

What can happen:

- Lines that were deleted meanwhile (`not_found` in the answer) are said once: "2 lines were
  removed meanwhile."
- The session ended (nobody is logged in, or the request answers 401): the ticks stay, and the
  page says "3 ticks are waiting to be sent. Log in to send them." They go out after the login
  of the same user.
- Somebody else is logged in: the ticks of the user before are dropped, with a notice. They are
  never sent under another name.
- The list was deleted (404): its ticks are dropped, with a notice.
- The server fails (5xx) or is busy: the ticks stay and the next round tries again. Any other
  refusal drops them, with a notice.
- Logging out deletes the ticks that wait, with the copies. So does switching the setting off.

A tick is a state and takes no revision (section 4.5), so the last one to arrive at the server
wins. A tick made in the shop at 10:00 and sent at 11:00 overrides an untick made at home at
10:30. The server keeps no tick times, on purpose: for a shopping list the cost of that is a
line bought twice or ticked once too often, and both are seen on the list.

**Not built.** Adding, editing and deleting lines, and Clear, without the server.

### What a phone needs

For the owner of the server. Each phone that should show the list in a shop needs this once:

1. The server is reached over https, and the phone trusts its certificate. With a certificate
   of your own authority (a home network), install that authority on the phone and switch
   trust on for it. Without trust the browser keeps nothing, and says nothing about it.
2. On an iPhone or iPad, add Simmer to the home screen (Share, "Add to Home Screen") and use
   it from there. Safari deletes what a site kept after 7 days without a visit; the app on the
   home screen is not treated that way.
3. Log in there, and open the shopping list once at home.
4. Open the app at home at least once a week. A copy is deleted 7 days after the server last
   confirmed it.

A lost phone shows the lists it kept for up to 7 days. To end that sooner for all phones,
switch the setting off: a phone is cleaned the next time it reaches the server.

## 9. Decided, and still open

Decided by the owner on 2026-12-12:

- Shopping lists are optional and off by default, with a checkbox on the setup screen
  (section 5). The meal planner gets its own switch.
- The shopping groups may be set to `anyone`, but only explicitly; the preset levels are off /
  user / user.
- Aisle order belongs to a store. A server starts with one store, and each list points at one.
- A ticked line whose recipe changes stays bought; extra demand goes on a new line (section 4.4).
- Adding a recipe that is already on the list asks, with "raise the servings" as the default.
- "Add to list" scales linearly from the servings, also when the recipe was last scaled with
  smart (AI) scaling: the list needs amounts it can recompute.
- Volume and mass of one food are combined with the densities of weight conversion; the food
  key is the one weight conversion uses (sections 4.2 and 4.3).
- "Add to list" takes the saved amounts, whatever the "By weight" switch shows.
- The names: `[shopping] enabled`, `shopping_read` / `shopping_write`, `[ai.features] shopping`,
  `feature: "shopping"`, and the `shopping_lists_*` tools.

Still open:

- One destination per server (proposed) or one per list?
- Per-person lists, or household lists only (proposed)? On a server shared by people who are not
  one household, everyone with `shopping_read` sees every list.
- Should staples and aisle order live in the database (proposed) or in the recipe repository
  next to `recipe-taxonomy.json`, so they travel with the collection?
- Leftovers: a plan entry that points at another one (proposed), or a "makes N meals" field on
  the recipe?

## 10. Sources

- Mealie: [#3417 items not consolidated](https://github.com/mealie-recipes/mealie/issues/3417),
  [#3624 merging a food referenced by a list](https://github.com/mealie-recipes/mealie/issues/3624),
  [#3426 reordering labels](https://github.com/mealie-recipes/mealie/issues/3426),
  [discussion #3591](https://github.com/mealie-recipes/mealie/discussions/3591),
  [FAQ](https://docs.mealie.io/documentation/getting-started/faq),
  [features](https://docs.mealie.io/documentation/getting-started/features),
  survey answers [Q9](https://docs.mealie.io/news/surveys/2024-october/q9/) and
  [Q12](https://docs.mealie.io/news/surveys/2024-october/q12/)
- Plan to Eat: [manually merge ingredients](https://learn.plantoeat.com/doc/manually-merge-ingredients-on-your-shopping-list);
  its reviews of Paprika ([1](https://plantoeat.com/?p=38013), [2](https://www.plantoeat.com/?p=3709))
  are from a competitor
- [Member Kitchens: why duplicates appear](https://docs.memberkitchens.com/en/articles/9797217-why-do-i-see-duplicates-on-the-shopping-list)
- [Paprika on the App Store](https://apps.apple.com/us/app/-/id1303222868)
- [Fortune: best meal planning apps](https://fortune.com/article/best-meal-planning-apps/)
- [AnyList reviews on Trustpilot](https://www.trustpilot.com/review/anylist.com)
- [Tandoor](https://tandoor.dev)
- [meal-planner #166: household staples](https://github.com/griffdawg123/meal-planner/issues/166)
- [GNOME Recipes #70: mixed units on the shopping list](https://gitlab.gnome.org/GNOME/recipes/issues/70)
- [Helpings on the App Store](https://apps.apple.com/app/id6792126076)
