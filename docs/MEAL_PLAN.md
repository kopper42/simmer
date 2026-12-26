# Meal plan: design and implementation plan

Status: **steps 1 to 4 built** (December 2026): storage and web API, the week page, the
shopping list from the plan, the backup, and the MCP tools with their documents. A second version (one sliding week under a shelf of
meals without a day, ticks, shifting, AI suggestions, a calendar feed and step 5, a "Today"
line on Home) is built, not yet released, as described in
[section 14](#14-second-version-the-shelf-one-sliding-week-ticks-shifting-suggestions-the-calendar-feed); where it and sections 2 to 12 differ, section 14 is what is built.
This is step 6 of
[SHOPPING_LISTS.md](SHOPPING_LISTS.md), section 8: a plan of what the household cooks on
which day, and a shopping list built from it (section 3.4 there). The mockups in
[meal-plan/](meal-plan/) were drawn with Simmer's own stylesheets on the real pages, with
recipes from a real collection. Where a mockup and this text differ, the text is right.

Sections 1 to 13 describe the first version as it was planned and then built. The facts
about the code before it were read at `9d58b10` on main, which includes "a recipe leaves the
list once its last line is gone" (section 5 depends on it). The names of settings, access
groups, tables, columns, routes and tools in sections 1 to 13 are those of the released
program; only the names in section 14 are still proposals. Section 14 starts with a table of
what it replaces in the earlier sections.

Contents: [1. What it is](#1-what-it-is) · [2. Flows](#2-flows) · [3. Data](#3-data) ·
[4. Web API](#4-web-api) · [5. Building the shopping list](#5-building-the-shopping-list) ·
[6. Switch, access, settings](#6-switch-access-settings) · [7. MCP](#7-mcp) ·
[8. Backup](#8-backup) · [9. Order of work](#9-order-of-work) ·
[10. What changes in existing code](#10-what-changes-in-existing-code) ·
[11. Tests](#11-tests) · [12. Not in this plan](#12-not-in-this-plan) ·
[13. Decided, proposed and open](#13-decided-proposed-and-open) ·
[14. Second version](#14-second-version-the-shelf-one-sliding-week-ticks-shifting-suggestions-the-calendar-feed)

## 1. What it is

A calendar of days. Each day holds any number of entries, and an entry is one of:

- a **recipe** with the servings to cook;
- **leftovers** of a recipe entry on the same or an earlier day, which are eaten but not
  bought again;
- a **note** without a recipe ("Eating out", "Pizza with the neighbours").

The plan belongs to the household, like the shopping lists: everyone who may see it sees the
same plan. It is kept by the server in the database, not in the recipes repository.

Principles, following the shopping lists:

1. **No setup before it works.** No meal types to define, no calendar to create. The page
   opens on this week and a recipe is on a day after two clicks.
2. **The plan never changes a recipe**, and a recipe edit never changes the plan. An entry
   names its recipe by id and keeps the title beside it.
3. **The plan and the list are connected, in one direction.** The list is built from a range
   of days and remembers which entry each recipe came from. Changing the plan changes nothing
   on the list until a person builds again, and that step shows what it will do first.
4. **Nothing needs the AI.** Building the list uses the same rules and the same optional AI
   suggestions as "Add to list".
5. **It can be ignored.** The feature has its own switch, off by default. With it off,
   nothing in the app offers a plan. (A list that was built from the plan keeps the day
   beside its recipes; see section 13.)

## 2. Flows

### 2.1 The week

`#/plan` shows two weeks: the current week and the week after it. `#/plan/2026-12-21` shows
the week that holds that day and the week after that one. Each week starts on the configured
first day of the week. Two weeks are shown so that the page stays useful at the end of a week,
when most of the first week is in the past. The page is wider than the others (1320px) so that
seven days fit in a row. From 900px each week is a row of seven columns, the second row below
the first; an empty day is low (about 160px) so that two lightly filled weeks fit a window
900px tall. Below 900px the days are one list, one under the other, that runs on through the
second week; when the first week is the current one the list starts at today (earlier days of
that week are reached with "Earlier this week"). "Today" is the browser's day.

- The head has the title of the first week ("This week", "Next week", "Last week", "Week of
  21 December"), the dates of both weeks and the number of recipes in both, **Previous**,
  **Next** and **Today**, and the primary button **Build shopping list** (only when shopping
  lists are on and the visitor may change them). Previous and Next step one week, so the
  second week becomes the first.
- A small label above each week tells the rows apart ("This week · Mon 14 – Sun 20
  December", "Next week · Mon 21 – Sun 27 December"). The labels are level 2 headings and
  the days level 3 headings.
- The mockups below show one week; where they and this text differ, the text is right.
- A day shows its entries as small cards: the recipe's picture, title and servings. Today is
  marked. A past day is shown quieter and can still be changed.
- **Add** at the foot of each day opens the picker (2.2).
- Clicking a recipe card opens the recipe. The card first sets what the browser remembers
  for this tab as the scale last chosen for that recipe (`simmer-scale:<id>`) to the entry's
  servings or factor, so the Scale sheet and "Add to list" start at the planned servings.
  The recipe page itself shows the recipe as written: it has no scaled view, only the Scale
  sheet has. When the planned amount is not the recipe's own, the page says so once
  ("Planned for 6. It is shown as written, for 4.") with a button that opens the Scale sheet
  at the planned amount. A card's menu depends on its kind:

  | Kind | Menu |
  |---|---|
  | Recipe | Open recipe, Cook, Change servings, Move, Leftovers on another day, Remove |
  | Leftovers | Open recipe, Move, Remove |
  | Note | Edit note, Move, Remove |
  | Recipe or leftovers whose recipe was deleted | Move, Remove |

- A leftovers card says what it reuses ("Leftovers of Butter Chicken, Mon") and has no
  servings. This also works when the meal is in another week (section 4). A note card is
  text only.
- A recipe that no longer exists keeps its card with the stored title and the words "This
  recipe was deleted".
- The page asks for changes every few seconds, like the list page, so a second person's
  changes appear.

![The week](meal-plan/01-week.png)

A card's menu (the mockup shows the earlier item "Move to another day"):

![A card's menu](meal-plan/02-entry-menu.png)

On a phone, and in the dark theme:

![The week on a phone](meal-plan/03-week-phone.png)

![The week, dark](meal-plan/01-week-dark.png)

**Moving an entry.** There are two ways, both part of step 2:

- **Move** in the card's menu opens a dialog that chooses the day (the card's own day
  included) and the place among that day's cards. It offers the two weeks on screen and the
  week after them; the "Leftovers on another day" dialog offers the same days. It works with a keyboard, a mouse and a
  finger, and is the only way on a phone. It is also how the order inside a day is changed
  without a mouse.
- Dragging, with a mouse, where the days are columns (from 900px). A card can be dropped on
  any day on screen, in either week, or between the cards of a day, which also reorders a day. While it is dragged,
  the card stays faint where it came from, the day under the pointer is marked with a dashed
  outline and a line shows where the card will land. Escape, or a drop outside the days,
  puts it back.

Touch does not drag: below 900px the days are a list, where a drag would fight with scrolling
and the target day is often off screen. A drag is never the only way to do something.

Both ways send the same `PATCH /api/meal-plan/entries/{id}` with the day and the neighbour
the card goes before or after (section 4). The server chooses the stored position. Dragging
needs nothing from the server that the dialog does not need.

After a move by either way, a message says "Garlic Pasta moved to Thursday 17." with
**Undo**, which puts the entry back at its old day and place.

**Removing an entry** also answers with a message and **Undo**. Undo brings back the same
entry, with its id, so its leftovers and its recipe on a shopping list still belong to it
(section 3).

**Leftovers and their meal.** Leftovers are never before the meal they reuse; the same day is
allowed (cooked for lunch, eaten again for dinner). The server enforces this for both
entries (section 4):

- A leftovers card cannot be moved to a day before its meal. Such a day is not marked while
  the card is dragged, and the dialog does not offer it.
- A meal cannot be moved to a day after its earliest leftovers. The page says which day the
  leftovers are on; the leftovers are moved first.

**The plan and a list that was already built.** A recipe that is on a shopping list keeps
its lines when its entry moves. What the next Update does depends on the range it is run for
(section 5): if the range holds the entry's new day, the recipe stays on the list and shows
the new day; if the range holds only the old day, the recipe comes off, because it is no
longer cooked in those days. One exception: a recipe of which something is already ticked as
bought stays on the list, with its new day, and the dialog says "no longer in these days".

![A card being dragged to Thursday](meal-plan/09-drag.png)

![After the drop](meal-plan/10-moved.png)

### 2.2 Adding to a day

**Add** opens a dialog for that day:

- a search field over the collection (the same search as Home), with the results as a list
  with pictures; before anything is typed it shows the recipes most recently planned
  (`GET /api/meal-plan/recent`, section 4) and then the newest recipes;
- choosing a recipe adds it with the recipe's own servings and closes the dialog; the
  servings are changed on the card afterwards;
- **A note instead** switches the field to free text for an entry without a recipe.

![Adding to a day](meal-plan/04-add-to-day.png)

### 2.3 From a recipe

The recipe page's More menu gets **Add to meal plan**. It is in the menu, not a button in
the row, because the row already holds Cook, Scale, Add to list, Ask and Edit. The dialog
shows the next 14 days as a list with what is already planned on each, the servings (starting
at the servings last scaled to, as "Add to list" does), and one button. After adding, a toast
offers "Open the plan".

![The recipe's menu](meal-plan/05-recipe-menu.png)

![From a recipe](meal-plan/06-from-recipe.png)

### 2.4 Where it shows

- The top bar gets a calendar icon left of the cart, from 600px, named "Meal plan" by its
  tooltip. On a phone it is an item of the menu, as the cart is.
- The menu gets "Meal plan" above "Shopping list".
- The setup screen gets a third tick box, "Meal plan", unticked (ticked since the quick page's
  "Features" section; see [SETUP_API.md](SETUP_API.md)).
- Settings get a "Meal plan" section: the switch, the first day of the week.
- Home is not changed in the first version. A line "Today: Butter Chicken" above the cards
  is step 5 and can be dropped.

### 2.5 The shopping list from the plan

**Build shopping list** opens the dialog of SHOPPING_LISTS.md section 3.4, for the first
week on screen. The range can be changed (from today, the next 7 days, two dates) up to the limits
of section 5; the dialog says so before the build when a range holds too many days or
recipes.

The dialog names the list it builds onto, with the household's default list first and a
picker when there are several. What is "already on the list" is counted per list: building
the same days onto a second list adds everything there.

It shows

- the recipes that are counted, and which days are leftovers or notes and add nothing;
- what "Add to list" shows: lines by aisle, merges, staples left out, and the questions for
  merges Simmer is not sure about, with its suggestion preselected;
- when recipes of this range are already on the list: what **Update** will do (recipes that
  left the plan, with the lines that go or shrink; new recipes; changed servings; recipes
  that stay off because they were taken off the list by hand or were bought and cleared,
  each with a tick box to add it again).

There is one way to build, Update. (The mockup still shows a second choice, "Add on top",
which was dropped; see section 13.)

![Building the list](meal-plan/07-build-list.png)

On the list page, a recipe that came from the plan carries its day above its title under
"Recipes on this list" ("Sat 19 Dec", with the month, because a list can hold more than one
week). The grouping "By recipe" shows the plan's recipes by day, and within a day in the
order they were added to the list. Lines that belong to several recipes stay in "From
several recipes" and carry no day.

![The list afterwards](meal-plan/08-list.png)

## 3. Data

Three new tables and two new columns. Like the shopping tables they live in schema
`user_state` (PostgreSQL) and are not part of the index: a rebuild keeps them.

```
meal_plan_entry   id (uuid), day (date), position (double precision),
                  kind (recipe | leftover | note),
                  recipe_id (text, soft reference; empty for a note), recipe_title,
                  servings (nullable), base_servings (nullable), scale_factor (default 1),
                  leftover_of (nullable, references meal_plan_entry, ON DELETE SET NULL),
                  meal (nullable: breakfast | lunch | dinner | other),
                  note (text),
                  added_by, added_at, updated_at, revision,
                  removed_at (nullable)
                  index (day, position); index (leftover_of) where it is set
meal_plan_state   one row: change (counts up), updated_at

shopping_list_recipe   + plan_day    (date, nullable)
                       + plan_factor (double precision, nullable)
                       unique (list_id, plan_entry_id) where plan_entry_id is set

shopping_list_plan_declined   list_id (references the list, ON DELETE CASCADE),
                              plan_entry_id (text), why (removed | emptied), at
                              primary key (list_id, plan_entry_id)
```

- `day` is a calendar date without a time or time zone.
- `position` orders the entries of one day, with `added_at` and `id` as the second and third
  key. A new entry gets the day's largest position plus one; a move takes the middle between
  its new neighbours. When the gap between two neighbours becomes too small to halve, the
  server renumbers that day in the same transaction.
- `servings`, `base_servings` and `scale_factor` mean what they mean on
  `shopping_list_recipe`, so an entry goes onto a list without conversion. A recipe without
  numeric servings is planned by factor. `base_servings` is the recipe's servings when the
  entry was made; a later edit of the recipe does not change the entry (principle 2).
- `leftover_of` points at a recipe entry. A leftovers row copies `recipe_id` and
  `recipe_title` from its meal when it is made, so the card can name and open the recipe
  when the meal is in another week or gone. When the meal is removed for good, the leftovers
  entry stays and says "Leftovers" with the stored title.
- `removed_at` is what makes Undo after Remove possible. A removed entry is not shown, not
  counted and not built from. Undo clears the mark. The hourly clean-up deletes entries
  removed more than a day ago; only then does `ON DELETE SET NULL` apply to their leftovers.
- `meal` is an optional label. Nothing in the first version reads or writes it, the API
  included; it is in the table so the question of section 13 can be answered either way
  without a second migration.
- `meal_plan_state` replaces a log of changes. Every write to the plan raises `change` with
  `UPDATE ... SET change = change + 1` in its transaction. This serialises the plan's
  writes, which costs a household nothing and gives three things: a page that polls cannot
  miss a change (two writers cannot commit in the other order than their numbers), the
  positions of a day and the leftovers rule are checked without a second writer in between,
  and nothing grows. A read of a range takes the entries and `change` in one transaction.
- `shopping_list_recipe.plan_entry_id` exists since migration 0017 (as `text`; it holds the
  entry's uuid as text) and is filled from now on. It stays a soft reference without a
  foreign key, because a recipe whose entry is gone must still be found on the list. The
  unique index says: on one list, one recipe belongs to one plan entry. Only top-level
  recipes carry it; an expanded sub-recipe follows its parent.
- `plan_day` is new: the entry's day when it was last built. It finds the recipes of a range
  whose entry has since been moved away or removed (section 5), and it is the day the list
  page shows.
- `plan_factor` is new: the factor the plan last asked for. Update compares the entry with
  this, not with what the list holds now, so a change made on the list by hand is not undone
  (section 5).
- `shopping_list_plan_declined` remembers, per list, the plan entries whose recipe left the
  list and must not be added again by the next Update: `removed` when a person removed the
  recipe on the list, `emptied` when the recipe left by itself because none of its lines was
  left (bought and cleared, or its last line deleted). A row goes when the entry is added
  again from the build dialog, and when the entry itself is deleted for good (the hourly
  clean-up).
- Past days are kept. Nothing prunes the plan; a year of dinners is a few hundred rows.

**Migrations.** `migrations/0020_meal_plan.sql` and `migrations-sqlite/0011_meal_plan.sql`.
The schema number goes from 19 to 20 (SQLite: its migration 10 to 11).

- PostgreSQL: written with `IF NOT EXISTS` like 0017, because the `user_state` migrations
  run again after an index rebuild.
- SQLite: plain `CREATE TABLE` and `ALTER TABLE ... ADD COLUMN`, with the `user_state_*`
  table names, `TEXT` ids and `REAL` that `migrations-sqlite/0008_shopping.sql` uses. SQLite
  has no `ADD COLUMN IF NOT EXISTS`, and its migrations do not run again after a rebuild.

**Going back a release.** The previous program does not start on the new schema: both
databases refuse a database whose migrations are newer than the program knows. The way back
is the one of INSTALL.md, "Going back a version", and it differs by database:

- PostgreSQL: rebuild the index with the older program. `user_state` survives, so the new
  tables and the two columns stay in place, unused, and the plan is there again after the
  next upgrade.
- SQLite: put back the copy the upgrade made (`backups/simmer-<time>-schema-<N>.db`). That
  is the database from before the upgrade: the new tables are not in it, and everything
  written after the upgrade is lost, the plan and also accounts and shopping changes.

The release note says both. The drill for it is in section 11.

**Writes** follow the shopping pattern: one transaction that changes rows, raises the
entry's `revision` and raises `meal_plan_state.change`. Idempotency keys are recorded in the
existing `shopping_list_write` table (the table is not specific to lists: caller, key,
request hash, result). The caller is the signed-in principal, as for shopping; the request
hash starts with `meal_plan:` and the operation, so a key that was used for a shopping write
is refused and not replayed. Records are pruned by the existing hourly clean-up, which runs
whether or not shopping lists are on.

## 4. Web API

| Method and path | Group | What |
|---|---|---|
| `GET /api/meal-plan?from=&to=` | `meal_plan_read` | The entries of the range (at most 92 days), by day and position, each with the recipe's picture and current title when it still exists, and for leftovers `leftover_of_day` (the meal's day, also when it is outside the range; `null` when the meal is gone); `change` |
| `GET /api/meal-plan/changes?since=N` | `meal_plan_read` | `{change, changed}`, one query, for polling |
| `GET /api/meal-plan/recent?limit=N` | `meal_plan_read` | The recipes planned most recently that still exist, each once, newest day first, with picture and title; for the picker |
| `POST /api/meal-plan/entries` | `meal_plan_write` | `{day, recipe, servings \| factor}`, `{day, leftover_of}` or `{day, note}`; 201 with the entry and `change` |
| `PATCH /api/meal-plan/entries/{id}` | `meal_plan_write` | any of `{day, before \| after, servings, factor, note}`; optional `expected_revision`, a mismatch is 409 `conflict`; the entry and `change` |
| `DELETE /api/meal-plan/entries/{id}` | `meal_plan_write` | Marks the entry removed; `{removed: id, change}` |
| `POST /api/meal-plan/entries/{id}/restore` | `meal_plan_write` | Undo of a remove, while the entry is still kept; the entry and `change` |
| `POST /api/shopping/lists/{list}/preview` and `.../recipes` | `shopping_write`; with `plan` in the body also `meal_plan_read` | the existing pair, with `plan: {from, to, restore}` in place of `recipes` (section 5) |

Every write takes `Idempotency-Key`, as the shopping writes do, and answers `change`, so the
page can move its polling number forward after its own write.

**Place in a day.** `before` and `after` are entry ids; at most one is sent. `before` puts
the entry in front of that entry, `after` behind it, and neither puts it at the end of the
day. A named neighbour that is gone or on another day than `day` answers 409 `conflict` with
the day as it is. Undo of a move sends the old day and neighbour.

**Leftovers.** The server refuses, with `bad_request` that names the other entry's day:
leftovers of something that is not a recipe entry, leftovers on a day before their meal
(`POST`, and `PATCH` of the leftovers), and a meal moved to a day after its earliest
leftovers (`PATCH` of the meal).

**The limits.** A read takes at most 92 days, a build at most 31 (section 5). They differ
on purpose: the page and an assistant may look three months back or ahead, while a build of
more than a month is not one shopping trip. The numbers are provisional, and each is one
named constant (`MAX_READ_DAYS`, `MAX_DAY_ENTRIES`, `MAX_IMPORT_ENTRIES` in
`src/service/meal_plan.rs`, `MAX_PLAN_DAYS` in `src/service/shopping/recipes/plan.rs`):

| Limit | Value | Over it |
|---|---|---|
| Days of one read (`GET /api/meal-plan`, `meal_plan_get`) | 92 | 400 `bad_request` naming the limit |
| Entries on one day | 40 | 400 `bad_request` with `reason: "day_full"`, `day`, `entries`, `limit`; nothing is written |
| Entries imported by an ordinary user in one import | 10,000 | the plan part is refused (section 8) |
| Entries on one day of an import | 40, in the file and after the merge | the plan part is refused |
| Rows of one `meal_plan_set` | 100 | 400 `bad_request` |
| Days of one build of a list | 31 | 400 `bad_request`, `reason: "too_many_days"` |
| Recipe entries of one build of a list | 60 | 400 `bad_request` (section 5) |

The day limit holds for every way an entry gets onto a day: an add, leftovers, a move from
another day, Undo of a remove, `meal_plan_set` and an import. It is checked once the write is
made, in its transaction, so a write that would leave the day over 40 is rolled back. A day
that already holds more (from an import before the limit) stays readable, and its entries can
still be changed, moved inside the day, moved away and removed; only adding to it is refused
until it is back under the limit.

**Days.** A day from a caller, in a request, a tool call, a build of a list or an import, is
a date from 1900-01-01 to 9999-12-31; any other is 400 `bad_request` naming that range (an
import refuses its plan part). Without `to` a read takes the 6 days after `from`, up to
9999-12-31. The server's date arithmetic is checked, so no day can make a request fail with
a crash.

**The values of an entry.** One function checks every entry, from the web API, from
`meal_plan_set` and from an import: a recipe entry names its recipe, its factor is 0.05 to 20
(the range of "Add to list"), its servings and its recipe's servings are above 0, and servings
over the recipe's servings is also 0.05 to 20; a note has 1 to 500 characters (spaces joined).
What a kind does not use is emptied. A change of an entry stored before these checks with a
value outside them is refused until the value is fixed in the same change; removing it always
works.

**Access and switches.**

- `GET /api/me` gets `meal_plan: {enabled, week_start}` and `can.meal_plan_read`,
  `can.meal_plan_write`.
- With the plan's switch off, every `/api/meal-plan` route answers 403 `feature_off` with
  `feature: "meal_plan"`. With a group set to off, the route answers `switched_off`. This is
  the split the shopping routes have.
- The two shopping routes keep their rule (`shopping_write`) and answer as today when the
  body has no `plan`. Only a body with `plan` is checked further, in the handler: it needs
  `meal_plan_read` and the plan's switch, and writes nothing without them. The check cannot
  be a rule of the route table, because the table cannot look at the body; a second group on
  the row would stop "Add to list" for everyone when the plan's group is off. The pattern
  exists (the scale route in `src/routes.rs`).

Other errors use the existing codes: `bad_request` (a range over the limit, a day that is
not a date or outside 1900-01-01 to 9999-12-31, a full day), `not_found`, `conflict`.

## 5. Building the shopping list

The request of the shopping preview and commit (`AddRequest`) gets one new field:

```
plan: { from: "2026-12-21", to: "2026-12-27", restore: [entry ids] }
```

There is one way to build, called Update in the dialog and below; a first build is an Update
of a list that holds nothing of the range. `restore` names entries that stay off the list
(below) and are to be added again.

`plan` and `recipes` exclude each other; exactly one is sent. The range holds at most 31
days and 60 recipe entries (today's limit of 20 recipes per add is raised to 60 for a plan).
A range with more answers 400 with the count. The caller needs `shopping_write` and
`meal_plan_read`, and both switches on.

**What is counted.** Every entry of kind `recipe` in the range that is not removed, with its
servings. Leftovers and notes add nothing. The same recipe on two days is two recipes on the
list; their lines combine by the usual rules.

**How the rest of the request reads under `plan`.**

| Part of the request or preview | Under `plan` |
|---|---|
| `recipes` | Not sent. The field, and the same field of the MCP preview tool, become optional. |
| The order of the recipes | The entries that are added, by day, position and id. The preview answers them in this order. |
| Line ids (`r<i>-l<n>`) | `i` is the place in that order. `exclude` and `include` use them as today. |
| `if_present` | Always `again`: every entry gets its own recipe on the list, also when the same recipe is already there from another day or was added by hand. Nothing is raised, and nothing is asked about it. |
| `expand` | Not offered: a reference to another recipe stays one line, as in "Add to list" without expanding (decided, section 13). Whoever wants the ingredients of the sauce plans the sauce or adds it to the list from its page. |
| `answers`, `learned`, `skip_staples` | As today. |
| The kind of a line's source | Stays `recipe`. That the recipe came from the plan is recorded on `shopping_list_recipe` (`plan_entry_id`, `plan_day`, `plan_factor`). The kind `plan` that the tables allow stays unused, and SHOPPING_LISTS.md is corrected to say so. |
| AI suggestions | The limit of 40 foods per call stays. A first build that brings more unknown foods than that puts the rest in Other, where they are sorted by hand. |

**Which recipe on the list belongs to which entry.** A recipe on the list is *managed* when
it is a top-level recipe with a `plan_entry_id`. The unique index of section 3 keeps this to
one per entry and list. Update works on two sets:

- *wanted*: the recipe entries of the range;
- *present*: the list's managed recipes whose `plan_entry_id` is a wanted entry, whatever
  their `plan_day`, together with the managed recipes whose `plan_day` is in the range.

Matching is by entry first. The stored day only finds what has left the range. This is what
keeps an entry that was moved into the range from another week from being added a second
time.

**What Update does.**

| Case | What Update does |
|---|---|
| wanted, not on the list | Added, with `plan_entry_id`, `plan_day` and `plan_factor` |
| on the list, its entry wanted, factor unchanged | Untouched; `plan_day` follows the entry's day |
| on the list, its entry wanted, factor changed | Rescaled by the difference (below); `plan_day` and `plan_factor` follow |
| on the list with `plan_day` in the range, its entry removed from the plan | Taken off the list like "Remove recipe": its own lines go, its share comes off shared lines; a ticked line stays as bought (SHOPPING_LISTS.md section 4.4) |
| on the list with `plan_day` in the range, its entry moved out of the range, none of its lines ticked | Taken off the list in the same way. The build of the other range adds it there |
| on the list with `plan_day` in the range, its entry moved out of the range, a line of it ticked | Kept, lines and amounts untouched; `plan_day` follows the entry's new day, and the preview says "no longer in these days, partly bought". The build of the other range finds it by its entry and adds nothing |
| wanted, but it left this list (removed by hand, or no line of it was left) | Stays off, and the preview says so and why. It comes back when its id is in `restore` |
| wanted, on the list, its recipe deleted from the collection | Kept as it is; it can still be rescaled from what the list stored |
| wanted, not on the list, its recipe deleted from the collection | Skipped and named in the preview |
| wanted, on the list, its recipe edited since | Kept as it is and marked "changed since"; the list page's Refresh brings the new text, as today |

Recipes on the list that did not come from the plan, lines added by hand, and plan recipes
of other ranges are never touched. Ticked, hand-changed and deleted lines follow
SHOPPING_LISTS.md section 4.4: a ticked line stays bought, a deleted line stays deleted.

**"Changed" and changes made on the list.** Update compares what the plan asks for now (the
entry's `scale_factor`) with what the plan asked for last time (`plan_factor`), not with
what the list holds. Factors are compared, not servings, so a recipe without numeric
servings works too. When they differ, the recipe on the list is rescaled by the difference.
This leaves three things a person does on the list as they are:

- "Add to list" from the recipe page raises the oldest recipe of that name on the list,
  which can be the plan's. The raise survives the next Update.
- "Change servings" on the list page survives in the same way.
- "Remove recipe" on the list page, for a plan recipe: the list remembers that this entry
  was declined (`shopping_list_plan_declined`, `why = removed`), and Update leaves it off
  until a person asks for it again in the build dialog.

**After the shopping.** Since `9d58b10` a recipe leaves the list by itself once none of its
lines is open or ticked: the cart was cleared, or its last line was deleted, here or in the
linked app (`prune_empty_recipes`). Without a rule, the next Update of the same days would
find the week's dinners gone and add them all again. So the three writes that prune (clearing
the cart, removing a line, a line removed in the linked app) record every managed recipe they
remove in `shopping_list_plan_declined` with `why = emptied`, in their transaction. Update
then leaves these entries off, as it does for a recipe removed by hand, and the dialog shows
them as "bought or cleared" with the tick box that adds one again.

Two consequences, both stated in the dialog and not solved further:

- An entry whose servings are raised after its recipe left the list stays off. Adding it
  again adds the whole recipe, not the difference.
- Undo of deleting a recipe's last line brings back a plain line, as today; the recipe does
  not return and stays off.

A recipe that was put on the list by hand and is also planned is not absorbed: the plan
adds its own, and the preview names the other ("also on the list, added by hand").

**One change, settled once.** An Update is computed and written as one net change, not as a
remove followed by a rescale followed by an add:

1. take the sources of the recipes that leave off their lines;
2. change the factors of the recipes that are rescaled;
3. add the sources of the recipes that arrive;
4. settle every touched line once.

The order matters for a line that loses one recipe and gains another in the same Update
(Monday's dinner is replaced, and both dinners need onions). Settling after each step would
delete the onion line and make a new one, and the aisle a person chose, the note and the
place in the list would be gone. Settled once, it stays the same line.

The removals, rescales and adds of one Update are one transaction, one new list revision and
one outbox row of a new kind (`plan_applied`), so a destination (Home Assistant, CalDAV)
gets one change. An Update that changes nothing writes no revision and no outbox row and
answers the list as it is. An Update with nothing to add (the last dinner of a week was
removed) is valid.

**The preview** computes the same net change in memory and writes nothing, so it takes no
lock and the MCP preview tool stays read-only. It answers what it answers today, plus:

```
plan: { from, to,
        entries:  [{ entry, day, recipe, title, servings, factor,
                     action: add | keep | rescale | remove | declined | skipped, why }],
                  -- why of declined: removed | emptied; of a kept recipe that left
                  -- the range: partly_bought; of skipped: deleted (not in the
                  -- collection) | bad_factor (a stored factor outside 0.05 to 20,
                  -- only from an import before these were checked: nothing of the
                  -- entry is added, rescaled or removed)
        removes:  [{ item, name, before, after }]      -- lines that go or shrink
      }
```

The `preview_token` covers the `plan` of the request, the wanted entries (id, revision, day,
recipe, factor), the present recipes (id, `plan_day`, `plan_factor`, factor, whether a line
is ticked), the declined entries, and every line the net change touches (id, revision,
removed or not). A plan or
list change between preview and commit that touches any of them answers 409
`preview_expired` with a fresh preview, as today.

**In the code.** `service/shopping/recipes.rs` has three writes: `shopping_recipes_add`,
`shopping_recipe_remove` and `shopping_recipe_rescale`. Today the add is planned on a
`ListState`, a snapshot read before anything is written, while remove and rescale write
through the connection and settle the list themselves. Step 3 first splits each of the three
into "change the sources" and "settle", and gives both parts a form that works on a
`ListState` in memory, with no change in behaviour: the existing shopping tests must pass
unchanged. Only then is the plan path added on top: preview and commit build the same net
change, the preview stops there, and the commit writes it. This refactoring is the part of
the work that touches live shopping code. It is larger than "three functions over one
transaction", which is why step 3 is the largest step.

The pruning writes are in `service/shopping/items.rs` and `destination.rs`. Step 3 gives
`prune_empty_recipes` the one more statement that records the managed recipes it removes.

## 6. Switch, access, settings

- **Switch**: `[meal_plan] enabled` (`SIMMER_MEAL_PLAN_ENABLED`), off by default, a live
  setting. Off: the page, the routes and the tools are not offered; the entries are kept and
  come back. An upgrade never turns it on. It does not need shopping lists; without them
  the plan has no "Build shopping list". Shopping lists do not need the plan.
- **Access groups**, with the levels of the shopping groups (kiosk off, shared user, private
  user; never `anyone` unless set explicitly, with the same warning):

  | Group | Covers |
  |---|---|
  | `meal_plan_read` | Seeing the plan |
  | `meal_plan_write` | Adding, changing, moving and removing entries |

  Like the shopping groups, they do not follow `read`: the plan is household data. The
  helper that keeps the shopping groups out of the warning "can change what they cannot see"
  (`Group::shopping()` in `src/access.rs`, used in `src/setup/change.rs`) is widened to the
  plan's groups.
- **Setting**: `[meal_plan] week_start` (`monday`, `sunday`, `saturday`; default `monday`).
- **No time zone setting.** The page uses the browser's day. The MCP tools use the server's
  local day when no dates are sent, which in a container is UTC unless `TZ` is set; they
  answer the dates they used, and their description tells an assistant to send dates
  (section 7).
- No AI feature switch: the plan itself calls no model.

## 7. MCP

Two tools, as SHOPPING_LISTS.md section 7 names them, listed only while the switch is on
(the mechanism of the shopping tools in `src/mcp.rs`):

| Tool | Read-only | What it does |
|---|---|---|
| `meal_plan_get` | yes | `{from, to}` (default: the server's today and the 6 days after): the entries by day, with id, revision, recipe id, title, servings and factor, and the `from` and `to` that were used |
| `meal_plan_set` | no | `{add, update, remove, idempotency_key}` in one transaction; answers the entries it made and changed, with their ids, and `change` |

`meal_plan_set` in detail:

- `add`: `[{day, recipe | leftover_of | note, servings | factor, ref}]`. `ref` is a name the
  caller chooses; `leftover_of` may be an entry id or the `ref` of another row of the same
  call, so a meal and its leftovers are planned in one call.
- `update`: `[{id, day, before | after, servings, factor, note, expected_revision}]`, the
  fields of the `PATCH`.
- `remove`: `[id]`.
- The rows are applied in the order remove, update, add. The leftovers rule is checked
  against the days as they are after the whole call, so a meal and its leftovers can be
  moved forward together. At most 100 rows in one call.
- A retry with the same `idempotency_key` answers the first result, ids included, and plans
  nothing twice.

`shopping_lists_preview_add` and `shopping_lists_add_recipes` take `plan` as the web routes
do, with the same checks. With these an assistant can do "plan three dinners for next week
from recipes tagged quick, then put what we need on the list": search, `meal_plan_set`,
preview, ask the questions, commit.

## 8. Backup

There are two formats with their own version numbers, and both are involved:

| Format | Where | Today | With a plan |
|---|---|---|---|
| The archive (`simmer-backup`) | `backup::VERSION` in `src/backup.rs` | 2 | 3 |
| The user-state document inside it, also written by `simmer export-user-state` (`recipe-server-user-state`) | `user_state::EXPORT_VERSION` in `src/user_state.rs` | 4 | 5 |

**Writing.** The archive gets `meal-plan/user-state.json` and a `meal_plan` flag in its
manifest; the user-state document gets a `meal_plan` object; the shopping part gains
`plan_day`, `plan_factor` and the declined entries. The new version numbers are written only
when the file holds a plan part or one of the new shopping values. A file without them keeps
the old numbers, so a household that never used the plan keeps backups that the release
before this one can read. A reader refuses a newer number, so a backup that does hold a plan
cannot be restored into the release before; the release note says so.

- The plan part is written when there are entries and the exporter may see the plan. The
  switch being off does not leave it out, as for the shopping part.
- An archive of chosen recipes carries no plan, as it carries no accounts and no lists.
- Entries marked removed are not exported.
- `day` and `plan_day` are dates in PostgreSQL and text in SQLite; the export's column kinds
  get a date kind for them.

**Reading.**

- A document of version 1 to 4, and an archive of version 2, have no plan part. They are
  read as before and do not touch the plan.
- A part that is left out is no change, also in a new file (the exporter was not allowed to
  see the plan).
- `plan_day` and `plan_factor` are optional columns of the shopping part, so every older
  export still imports.
- The plan part is taken in by someone with `meal_plan_write` or an administrator, in the
  same transaction as accounts and shopping lists. Someone who may not gets the part
  reported as `not_allowed`, like the shopping part, and the import page shows a line for
  it.
- The plan part meets the rules of the web API (section 4, "The limits", "Days" and "The
  values of an entry"). An ordinary user may import up to 10,000 entries. Administrators and
  command-line operators can restore larger plans. The archive part must fit in 16 MiB.
  Every import allows at most 40 entries on one day. Each row passes the same
  check as an entry made on the page; after the merge, leftovers of a meal that is not removed
  must name a recipe entry on the same day or before, a meal of the file must not be after its
  leftovers, and no day the file puts an entry on may hold more than 40. One row that fails
  refuses the whole plan part, with a message that names the first such row
  (`meal_plan.entries[N]`) and why: a plan is never half imported. In a backup import the
  part is then reported as `failed` with that message, and the recipes, accounts and shopping
  lists of the same import are still taken. The preview checks the file; the checks against
  the stored plan run when the import is applied. `simmer import-user-state` refuses the whole
  file.
- `added_by`: an administrator's import (even with `admin` off) and the command line keep the names,
  so a restore is faithful; anyone else's import attributes every entry it writes to the
  importing user, so nobody can put entries under another person's name.
- Merge rule, as for the shopping part: the file's row wins by id, and an entry that is not
  in the file stays. Entry ids are kept, or every `plan_entry_id` on a list would point
  nowhere. Meals are written before leftovers (or `leftover_of` is set in a second pass); a
  `leftover_of` whose meal is in neither the file nor the database is cleared (counted in
  `references_cleared`), as the hourly clean-up leaves the leftovers of a meal deleted for
  good; one that names the entry itself is refused. A replaced
  entry gets a revision above both the stored and the imported one, and the import raises
  `meal_plan_state.change` so open pages read again.

[BACKUP.md](BACKUP.md) gets the section.

## 9. Order of work

Each step can be merged and released on its own; until step 2 nothing is visible. Every step
adds its CHANGELOG line and regenerates what the tests compare with the code: the parity
table of `docs/MCP.md` (`tests/parity.rs`), `docs/SETTINGS.md` and
`deploy/config.example.toml` (`tests/settings.rs`). Step 1's routes stand in the parity
table without a tool until step 4 adds the tools.

| Step | What | Rough size |
|---|---|---|
| 1 | Storage and API: migrations (both tables, `plan_day`, `plan_factor`, the declined table), `src/db/meal_plan.rs`, `src/service/meal_plan.rs`, `src/routes/meal_plan.rs`, the leftovers and position rules, remove with restore, the switch, the two groups, `/api/me`, the settings in the configuration, both backup formats, Rust tests, the going-back drill | 3,000 lines, half of it tests |
| 2 | The page: `views/meal-plan.js`, `views/meal-plan-add.js`, `css/meal-plan.css`, route, top bar and menu, the Move dialog, dragging, Undo after a move and after a remove, recipe page menu item, setup tick box, the Settings section, stub (`tests/ui/lib/stub-meal-plan.cjs`), UI tests, the accessibility states | 4,000 lines, half of it tests |
| 3 | The list from the plan: the refactoring of section 5 as its own first merge, then `plan` in the preview and commit, the record of recipes that left the list, the dialog (an extension of `views/shopping-add.js`), the day on the list page, `docs/SHOPPING_API.md` and `docs/SHOPPING_DESTINATIONS.md`, Rust and UI tests | 4,000 lines |
| 4 | MCP tools, `docs/MCP.md`, the Ask guide (`src/app_help.md`, key `meal_plan`), ACCESS, BACKUP, ARCHITECTURE, UI_HANDBOOK, README, and the correction of SHOPPING_LISTS.md | 1,200 lines |
| 5 | Optional polish: "Today" line on Home | 300 lines |

Together about 12,000 to 13,000 lines, against 35,000 for the shopping lists. The sizes are
estimates. Steps 1, 2 and 4 are new files beside existing ones. Step 3 is where existing
behaviour can break.

The switch can be set in the configuration from step 1 on. The Settings page gets its "Meal
plan" section in step 2, so that nobody turns on a feature that has no page. A section of
the Settings page exists only when it is listed by hand in `views/settings/sections.js`, so
step 1 adds none. (Not checked: whether one of the existing sections draws its fields from a
list the server sends; if one does, step 1 keeps the two settings out of that list.)

Sections 3 and 8 must be settled before step 1 is written, because the migration and both
backup formats are in step 1 and are hard to change once released. Of section 5, the tables
decide step 1 too (`plan_day`, `plan_factor`, the unique index, the declined table); the
rest of it must be settled before step 3.

## 10. What changes in existing code

| File | Change |
|---|---|
| `src/access.rs`, `src/setup/change.rs` | Two groups, their names, preset levels and the `anyone` warning; the helper that keeps household groups out of the "wider than `read`" warning |
| `src/features.rs`, `src/config/settings.rs`, `src/service/live.rs`, `src/setup/mod.rs`, the configuration's load and write code | The switch, `week_start`, live reload, the setup answer |
| `src/routes.rs` | The new route module; `/api/me` |
| `src/routes/shopping.rs` | The check for `meal_plan_read` and the plan's switch when the body has `plan` |
| `src/mcp.rs`, a new module under `src/mcp/` | A third tool router that follows the new switch; the two tools |
| `src/mcp/shopping.rs` | `plan` in the two tools; `recipes` of the preview tool becomes optional |
| `src/service/shopping/recipes.rs`, `models.rs`, `view.rs` | Section 5: sources and settling as separate parts that also work in memory, `plan` in `AddRequest`, the net change, `plan_day` in the list detail |
| `src/service/shopping/items.rs`, `destination.rs` | Nothing of their own: `prune_empty_recipes`, which they call, records the plan recipes it removes |
| `src/db/shopping.rs`, `src/db/shopping_export.rs` | `plan_day`, `plan_factor`, the declined entries; a date kind for the export |
| `src/backup.rs`, `src/service/backup.rs`, `src/routes/backup.rs`, `src/user_state.rs` | Both format versions and the plan part |
| `src/app_help.rs`, `src/app_help.md` | The guide section and its key |
| `static/index.html` | The line for `css/meal-plan.css`. The service worker's list of kept files is written by `build.rs` from the build's assets; `static/sw.js` is a template and is not edited. The plan itself is not kept offline |
| `static/assets/js/shell.js` | The bar icon and the menu item |
| `static/assets/js/core/router.js`, `state.js`, `icons.js` | The route with `feature: 'meal_plan'` (the route's `feature` now has two values), `state.mealPlanOn()`, a calendar icon |
| `static/assets/js/views/recipe.js` | One item in the More menu |
| `static/assets/js/views/shopping-add.js`, `shopping-list.js`, `shopping-common.js` | The plan form of the dialog; the day beside a plan recipe |
| `static/assets/js/views/setup.js`, `views/settings/`, `views/config/` | The tick box; the section |
| `static/assets/js/views/import.js` | A line for the plan part in the import's preview and report |
| `static/assets/js/views/home.js` | Step 5 only |
| `deploy/config.example.toml`, `docs/SETTINGS.md`, `docs/MCP.md` | Regenerated |
| `scripts/restore-drill.sh` | The plan part in its user-state step |

With the switch off, a user sees none of it, and the only thing that runs differently is the
refactored shopping code of step 3.

## 11. Tests

- **Rust**: `tests/meal_plan.rs` (entries, positions and renumbering, moves, the leftovers
  rule for both entries and for a call that moves both, leftovers of a removed entry, remove
  and restore, revisions, idempotent retries of every write, the range limits, two writers
  at once and a read during a write, both databases), `tests/meal_plan_list.rs` (every row
  of the table in section 5; an entry moved across two weeks with the weeks updated in
  either order; a replaced dinner that shares a food with the new one, with a note on the
  line; an Update that only removes; an Update that changes nothing; a raise, a rescale and
  a remove made on the list followed by two Updates; a recipe planned by factor that is
  doubled and built twice; a week bought, the cart cleared and Update run again (nothing
  comes back), then one entry added again by `restore`; the last line of a plan recipe
  deleted here and in the linked app; an entry moved out of the range with and without a
  ticked line, and the build of the other range after each; ticked and deleted lines
  under Update; an expired preview; one outbox row per Update, a destination receiving it;
  both body forms with the plan switched off and with `meal_plan_read` denied), additions to
  `feature_switches.rs`, `access_rules.rs`, `shopping_backup.rs`, `shopping_mcp.rs`,
  `settings_api.rs`, and the parity and settings tests, which pass in every step because
  each step regenerates the tables.
- **UI**: `tests/ui/meal_plan.test.cjs` (the two weeks at 360, 768 and 1280px, Previous and Next, add, move by the
  dialog, reordering a day by the dialog at 360px and with the keyboard, move and reorder by
  dragging, also from one week's row to the other, Undo after a move and after a remove, no dragging at 360px, servings, leftovers
  of a meal in another week, notes, a deleted recipe, a second person's change, the switch
  off, no permission), `meal_plan_list.test.cjs` (the dialog, the list picker, Update, a
  recipe removed by hand and one bought and cleared, each added again; a card opening the
  recipe at the planned servings, and Cook), the new states in `a11y.test.cjs`, and one journey: plan a
  recipe from its page, build the list, see the day on the list.
- **Drills**:
  - Upgrade, with `scripts/compose-drill.py --scenario upgrade`, on PostgreSQL (schema 19 to
    20) and on SQLite (its migration 10 to 11).
  - Going back: the previous program on the upgraded database (it must refuse); on a
    PostgreSQL index rebuilt with it (the plan's rows are there again for the new program);
    on the SQLite copy from before the upgrade (no plan).
  - Restore, with `scripts/restore-drill.sh`: a new archive with a plan; a new archive
    without a plan into the previous release (it must work); a new archive with a plan into
    the previous release (it must refuse); an old archive and a version 4 document into the
    new release (the plan is left alone).
- **By hand, before it is switched on at home**: a real phone, and one Update against Home
  Assistant.

## 12. Not in this plan

- A calendar feed of the plan for phone calendars: now planned, one way, in section 14.7. A
  two-way link over CalDAV stays out.
- "Suggest a week": now planned as suggestions for the free days, in section 14.6.
- Per-person plans.
- The plan without a connection (the service worker keeps the list only).
- Meal types as columns or rows of the week.
- Expanding a reference to another recipe when the list is built from the plan.
- Building the same days onto a list a second time ("Add on top"). Raising the servings on
  the list does it.
- A household time zone setting.
- Nutrition, cost, pantry stock.

## 13. Decided, proposed and open

Decided by the owner on 2026-12-12: the meal plan has its own switch, off by default; the
shopping list does not wait for it.

Proposed here, and each changes the work if answered differently:

| Question | Proposal | The other answer costs |
|---|---|---|
| Meals per day | A day is one list of entries; no breakfast, lunch and dinner slots | Slots: a different week layout and picker, about 600 lines more |
| Leftovers | An entry that points at another one (the proposal of SHOPPING_LISTS.md) | "Makes N meals" on the recipe: a front-matter field and editor work instead; less to click, less exact |
| Entries without a recipe | Yes, as notes | Dropping them saves about 150 lines |
| Whose plan | One per household | Per person: an owner column, a switcher, sharing rules; about 1,000 lines |
| Where it is kept | The database, with the lists | In the recipes repository it would travel with the collection, but every change would be a commit and a push |
| Entry point on the recipe page | In the More menu | A button in the row: one line of code, a fuller row |
| First day of the week | A server setting, Monday | From the browser's language: no setting, but two people can see different weeks |
| Old days | Kept for good | Pruning after a year: one statement in the hourly clean-up |

Decided by the owner on 2026-12-20:

1. **A meal cannot be moved past its leftovers.** The move is refused and names the day of
   the leftovers; they are moved first.
2. **A plan recipe that left the list stays off** until it is asked for again in the build
   dialog. This holds for a recipe removed by hand and, since `9d58b10`, for one that left
   by itself after the shopping (section 5).
3. **A recipe moved out of the days that are built comes off the list**, unless a line of
   it is already ticked; then it stays, with its new day.
4. **No time zone setting.** The page uses the browser's day; the tools use the server's day
   and answer the dates they used.
5. **The day on a built list belongs to the list.** Everyone who may see the list sees it,
   it is in the copy the browser keeps for use without a connection, it goes to nobody else
   (the linked apps get lines, not days), and it stays when the plan is switched off.
   ACCESS.md says so.
6. **No "Add on top".** There is one way to build.
7. **References to other recipes stay one line** when the list is built from the plan.
8. **A card opens the recipe at the planned servings**, and Cook starts with them. Built
   in another form, because the recipe page has no scaled view: the page shows the recipe as
   written, with a note of the planned amount and a button that opens the Scale sheet at it
   (section 2.1). A recipe page that shows itself scaled, and Cook from it, would be a change
   to the recipe page and cook mode and is not part of this plan.
9. **Recipes without lines leave the list by themselves** (built and live as `9d58b10`),
   and the plan remembers them as in 2.

Decided by the owner on 2026-12-21: **the page shows two weeks**, the current one and the
next, in place of the single week of the first build (built as `49280cc`). Section 14.1
replaces this again.

Nothing is open for the first version. What is open for the second version is in section
14.12.

## 14. Second version: the shelf, one sliding week, ticks, shifting, suggestions, the calendar feed

Status: **built, not yet released** (steps 5 to 11, December 2026), dishes that are not in
the collection (14.6) included. Not tried: a real AI model, a
real calendar app, a real phone, the upgrade drill with release images and going back a
release. Decided with the owner on 2026-12-24 and reviewed the same day, after a look at how
other planners are used and what their users ask for (rigid days are the main reason plans
are dropped; a pool of meals for the week, an easy way to push the plan a day, ticking off
what was cooked, a fill for the free days and a calendar feed are what is asked for most).
Where the code chose a name or a shape this section left open, the code and the documents
named in 14.11 (SHOPPING_API.md, MCP.md, ACCESS.md, SETTINGS.md, BACKUP.md) are right.

The pictures were drawn with Simmer's stylesheets and a sketch of the new styles, with the
sample recipes. Where a picture and this text differ, the text is right.

![One week under the shelf](meal-plan/11-shelf-week.png)

**What this section replaces in sections 2 to 12.** Everything not named here stays as built.

| Section | What it says today | What section 14 changes |
|---|---|---|
| 2.1 | Two week-aligned rows; Previous and Next step a week; "Earlier this week" on a phone | One row of seven days that starts on any day, five stepping controls, a running list on a phone (14.1) |
| 2.1 | A card's menu by kind | New items and a row for the shelf (14.3) |
| 2.1 | The Move dialog offers the two weeks on screen and the week after | The seven days on screen, the fourteen after them, and "Sometime" (14.2, 14.10) |
| 2.1 | A meal cannot be moved past its leftovers | Unchanged between days; a move to the shelf removes the leftovers (14.2) |
| 2.2, 2.3 | The picker adds to a day; "Add to meal plan" lists 14 days | Both also offer the shelf; the picker gets a Suggest line with AI on (14.2, 14.6) |
| 2.5, 5 | A build takes the recipe entries of a range | It leaves ticked entries out and can take the shelf; new rows in the table of Update (14.5) |
| 3 | `day` is always set | No day means the shelf; `done_at`; one more table (14.8) |
| 4 | The routes and limits | New fields and routes, a limit for the shelf, three states of `day` in a `PATCH` (14.8, 14.9) |
| 4 | `GET /api/meal-plan/recent`, newest day first | Entries without a day are not counted (14.9) |
| 6 | "No AI feature switch: the plan itself calls no model" | Suggestions call a model and get a switch and the group `ai`; two feed settings (14.6, 14.7) |
| 7 | Two tools | New fields, and `meal_plan_shift` (14.9) |
| 8 | Archive 3, document 5 | Archive 4 and document 6 when a file holds a shelf entry or a tick (14.9) |
| 11 | The tests of the first version | 14.13 |
| 12 | No calendar feed, no "Suggest a week" | Both planned (14.6, 14.7) |

### 14.1 The page

- **One week, not two.** The page shows seven days in a row. They need not be a calendar
  week: the row starts on any day. This replaces the two week-aligned rows of section 2.1
  (decided on 2026-12-21, recorded in section 13).
- **Where it opens.** `#/plan` opens on yesterday when yesterday holds a recipe or leftovers
  that is not ticked, otherwise on today. Nothing on the page points at the unticked meal: no
  message, no mark. `#/plan/2026-12-21` shows the seven days from that day. To know where to
  open, the page reads eight days at once (yesterday and the seven from today), so it is
  drawn once. The row does not move by itself afterwards: ticking yesterday's last meal
  leaves the row where it is until the person steps.
- **Stepping.** Five controls: previous week, one day back, **Today**, one day on, next
  week. The day controls move the row by one day. **Next week** puts the row on the next
  first day of the week after the row's first day (`[meal_plan] week_start`), so the row
  then shows a calendar week; **Previous week** puts it on the last first day of the week
  before the row's first day (from a row that starts on a Thursday: the Monday of that same
  week). **Today** puts today first, always, so the control does what its name says.
- **The head** says "Meal plan", the dates on screen and the number of recipes ("Wed 23 – Tue
  29 December · 5 recipes, 2 on the shelf"), the stepping controls, a **More** menu and
  **Build shopping list**.
- **The page's More menu**: "Shift uncooked meals a day" (14.4), and with AI on "Suggest meals
  for free days…" (14.6), and with the feed on "Calendar feed…" (14.7).
- **On a phone** the days stay one list. It starts on the opening day and runs on: "Later"
  adds the next seven days below, "Earlier" the seven before. The fold "Earlier this week"
  goes. Of the five controls the phone keeps **Today**, which starts the list again at
  today. The page reads in pieces of seven days and holds at most 91 days, the limit of one
  read (section 4); past that, "Later" drops the oldest piece. Changes are asked for with one
  `changes` call, as today. Where this section says "the seven days on screen", a phone
  means the opening day and the six after it.

**A household that does not tick.** Ticking is optional, and after the upgrade no existing
entry has a tick. The page then opens on yesterday whenever yesterday holds a meal, every
day. The owner looked at this on 2026-12-24 and left it so (14.12).

![On a phone](meal-plan/16-phone.png)

![Dark](meal-plan/11-shelf-week-dark.png)

### 14.2 The shelf

A row above the days, named **Sometime**: meals the household means to cook without having
chosen a day.

- Only recipe entries can be on the shelf. Leftovers and notes need a day.
- There is one shelf. It does not change when the days are stepped.
- The shelf holds at most 40 entries (`MAX_SHELF_ENTRIES`), checked like the limit of a day
  (section 4), because every read of the plan answers the whole shelf.
- **Add** on the shelf opens the picker of section 2.2. "Add to meal plan" on the recipe page
  offers "Sometime" above its list of days.
- A shelf card's menu: Open recipe, Cook, Change servings, Cooked today, Move, Remove.
- **Dragging** (a mouse, from 900px) works as in section 2.1, and the shelf is one more
  place to drop: from a day onto the shelf, from the shelf onto a day, and between shelf
  cards to reorder. While a leftovers card or a note is dragged, the shelf is not marked.
- **Without a mouse** the same is done with **To the shelf** and **Move** in the card's menu.
  The Move dialog offers "Sometime" beside the days, also for a card that is already on the
  shelf, with the place among the shelf's cards. This is how the shelf is reordered with a
  keyboard and on a phone; a drag is never the only way (section 2.1). Every move answers
  with a message and Undo, as today.
- **A meal that has leftovers** goes to the shelf like any other, and its leftovers are
  removed in the same step. The message names them ("Sunday Roast Chicken moved to the
  shelf. Its leftovers on Monday were removed.", or "Its 2 leftovers were removed." for
  several) and Undo puts back the meal and the leftovers in one step (14.9).
- **A ticked meal** that goes to the shelf loses its tick, because the shelf holds meals
  still to be cooked. Undo sets the tick again. (Proposed, 14.12.)
- On a phone the shelf scrolls sideways.

![A card dragged to the shelf](meal-plan/12-drag-to-shelf.png)

### 14.3 Ticks and removing

- **The tick.** A recipe card has a round tick, "Cooked"; a leftovers card has one, "Eaten".
  A note has none. A ticked card goes quiet and stays on its day. The tick can be taken off
  again. The card's menu has the same item, for the keyboard ("Cooked", or "Not cooked" on a
  ticked card). A meal on a later day can be ticked too; nothing depends on the day.
- A tick is a write like any other: it raises the entry's `revision` and the plan's
  `change`, so other pages and the calendar feed follow.
- **Ticking a shelf card** puts the meal on today, ticked, with a message and Undo, which
  puts it back on the shelf at its old place without the tick. When the meal was cooked on
  another day, the person moves the card to that day first and ticks it there.
- **Removing.** A card under the pointer, or with the keyboard focus inside it, shows a
  **×** opposite the tick, on the days and on the shelf alike. One click removes the entry;
  the message offers Undo. "Remove" stays in the card's menu, which is the way on a phone.

![A card's menu, and the × of the card under the pointer](meal-plan/13-card-menu.png)

The menus by kind (new items in bold):

| Kind | Menu |
|---|---|
| Recipe on a day | Open recipe, Cook, Change servings, **Cooked**, Move, **To the shelf**, **Shift from here**, Leftovers on another day, Remove |
| Recipe on the shelf | Open recipe, Cook, Change servings, **Cooked today**, Move, Remove |
| Leftovers | Open recipe, **Eaten**, Move, **Shift from here**, Remove |
| Note | Edit note, Move, Remove |
| Recipe or leftovers whose recipe was deleted | **Cooked** or **Eaten**, Move, **Shift from here**, Remove; on the shelf: Move, Remove |

### 14.4 Shifting

Shifting moves meals that were not cooked one day later, in one step. It is only ever
something a person chooses.

- **Shift uncooked meals a day**, in the page's More menu, starts from today: every unticked
  recipe and leftovers entry on today and on every later day moves one day later. A meal of
  yesterday that was not cooked is not part of it; it is shifted from its own card.
- **Shift from here**, in a card's menu, starts from that card: the card itself, the
  unticked recipes and leftovers below it on its own day, and every unticked recipe and
  leftovers entry on later days. The cards above it on its day stay. A ticked card does not
  offer it.
- What never moves: ticked entries, notes (a note is usually a date, "Dinner at Anna's"),
  the shelf, and anything on a day before the start.
- The moved entries keep their order and come after what stays on the day they arrive on.
- **How far.** Every later day takes part, also days beyond the row on screen. When there
  is a free day ahead (a day without an unticked recipe or leftovers) and unticked meals
  after it, the person is asked before anything moves: "Thursday 31 is free. Stop there, or
  move the 3 meals after it too?" with **Stop at Thursday** and **Move everything**. Stopping
  moves only the meals before the free day, which takes up the push. When no meal lies
  beyond a free day, nothing is asked. The message afterwards says how many meals moved and
  up to which day. (Decided on 2026-12-24: ask when the case comes up. The wording is a
  proposal.)
- **Leftovers stay on or after their meal.** A meal does not move past any of its leftovers
  that are not moving themselves: ticked leftovers, or leftovers above the start card on the
  start day. Such a meal stays where it is, and the message names it. Leftovers on the day
  after their meal do not block it, because the same day is allowed.

  | The meal | Its leftovers | What a shift does |
  |---|---|---|
  | unticked, in the shift | unticked, in the shift | Both move a day |
  | unticked, in the shift | ticked, on a later day than the meal | The meal moves (it does not pass them) |
  | unticked, in the shift | ticked, or above the start card, on the meal's own day | The meal stays; the message names it |
  | ticked | unticked, in the shift | The leftovers move |
  | before the start | unticked, in the shift | The leftovers move |

- If a day would hold more than 40 entries afterwards, or an entry is on the last day the
  plan knows (9999-12-31), nothing moves and the message says why.
- It is one write, answered with "4 meals moved a day later, up to Tuesday 29." and **Undo**,
  which puts every moved entry back on its day and at its place in one step. If one of them
  was changed by someone else in the meantime, Undo changes nothing and says so.

![The page's menu, and the message after a shift](meal-plan/14-page-menu.png)

### 14.5 The shopping list from the plan

This subsection extends section 5. It must be settled before step 6, because step 6 brings
the first write of a tick (14.11).

- **Build shopping list** starts with the seven days on screen, from today when today is
  among them. When the page opened on yesterday, yesterday is therefore not built: a list is
  for what will be cooked. The dialog shows the dates, and the range can be changed.
- The dialog gets a tick box **Meals on the shelf (2)**, ticked. With it, the shelf's
  recipes are built like the days' recipes.
- **Ticked meals are left out.** A build adds only unticked recipes. The dialog names the
  ticked ones among what adds nothing, beside leftovers and notes.
- On the list page a recipe built from the shelf carries "Sometime" where the others carry
  their day, and "By recipe" groups it under that name.

**How it is stored.** No new column (decided on 2026-12-24). A recipe on a list that has a `plan_entry_id` and no
`plan_day` was built from the shelf. Until now the two were always written together
(`plan.rs` writes them in one statement), so no stored row has this form. The list page,
which today takes a recipe for the plan's only when `plan_day` is set, reads
`plan_entry_id` for that instead.

**The request.** `plan` gets one field: `plan: {from, to, restore, shelf}`. `shelf` is
`false` when it is not sent, so an assistant or an older page builds what it builds today;
the dialog sends `true` while its box is ticked. The two shopping tools take the same field.

**Wanted and present**, in place of the two sets of section 5:

- *wanted*: the unticked recipe entries of the range, and with `shelf` the unticked recipe
  entries of the shelf;
- *present*: the list's managed recipes whose `plan_entry_id` is a wanted entry, together
  with those whose `plan_day` is in the range, and with `shelf` those that have no
  `plan_day`.

The shelf's recipes come after the days' in the order of the preview, by position and id,
so the line ids stay the same from preview to commit. They count towards the 60 recipe
entries of one build; a household with more unticks the box or narrows the range, and the
answer says so. The `preview_token` also covers `shelf` and, for every entry it names,
whether it is ticked and whether it has a day.

**What Update does**, added to the table of section 5:

| Case | What Update does |
|---|---|
| ticked, not on the list | Not added; named in the preview (`action: skipped`, `why: cooked`) |
| ticked, on the list, in the range or on the shelf that is built | Kept, lines and amounts untouched, no rescale (`action: keep`, `why: cooked`). Only a person takes it off |
| ticked, on the list, and its entry was removed from the plan or moved out of what is built | As for an unticked entry: the rows of section 5 for a removed and for a moved entry |
| a tick taken off again | The entry is wanted again and treated as any other; if its recipe was taken off the list by hand in between, it stays off (rule 2 of section 13) |
| on the shelf, `shelf` sent, not on the list | Added, with `plan_entry_id` and `plan_factor`, without `plan_day` |
| on the list from the shelf, `shelf` not sent | Untouched, like a plan recipe of another range |
| on the list from the shelf, `shelf` sent, its entry removed from the plan | Taken off, as for a day's recipe |
| moved from the shelf to a day of the range | Kept; `plan_day` becomes that day |
| moved from the shelf to a day outside the range, `shelf` sent | Rule 3 of section 13: taken off unless a line of it is ticked; the build of the other range adds it |
| moved from a day of the range to the shelf, `shelf` sent | Kept; `plan_day` is cleared |
| moved from a day of the range to the shelf, `shelf` not sent | Rule 3 of section 13 |

The second row is what makes "Keep" hold. Nothing has to be stored for it: a ticked entry
whose recipe is on the list stays there, whether the person answered Keep, was not asked
(a tick by an assistant, or by someone who may not change lists) or let the message pass.

**The question after a tick.** When a meal is ticked while its recipe still has lines to buy
on a list, the page asks. The message reads "Skillet Chicken Tacos is cooked. It is still on
the shopping list (5 lines to buy)." with **Remove from the list** and **Keep**.

- Remove does what removing the recipe on the list page does (its own lines go, shared
  lines shrink) and is remembered as in rule 2 of section 13. Keep changes nothing.
- The answer of the tick carries what the message needs (14.9): for each list on which the
  recipe still has lines to buy, the list's name and the number of lines. It is filled only
  for a caller who may change lists, with shopping on.
- A recipe on several lists gets one line per list in the message, each with its own Remove.
- Lines that are ticked as bought are not "to buy". A recipe whose lines are all bought is
  still on the list until the cart is cleared (section 5, "After the shopping"); for it
  nothing is asked.
- Taking the tick off again asks nothing.
- The question is part of the message, not a dialog, so a tick is never held up. (Proposed,
  14.12.)

### 14.6 Suggestions for the free days (with AI on)

"Suggest meals for free days…" exists only when AI is on. There is one dialog for every
kind of help, built like "Make a variation": a text field, example chips that add words to
it, and a few tick boxes.

- **What are you after?** (optional free text): the plan from a sentence. "Three quick
  dinners, one vegetarian. Eight people on Saturday." The model reads the number of meals,
  servings and wishes from it. Empty means any meals that fit.
- **For example:** chips that add a phrase to the text ("Quick on weekdays", "One
  vegetarian", "Guests on a day", "Nothing we had lately"). They are a way to learn what can
  be asked, not settings.
- **Use up** (optional): what is at home ("half a red cabbage, cream"). Recipes that use it
  come first, and the card says which of it a suggestion uses.
- **Prefer recipes that share ingredients with this week's meals** (ticked);
- **Leave out what was planned in the last 4 weeks** (ticked): the 28 days before the first
  day on screen. The days on screen and the shelf are handled by the rules below;
- **Suggest**, a choice: "Meals from my recipes" (the default), "My recipes, and dishes I do
  not have yet", "Only dishes I do not have yet" (see below).

![The Suggest dialog](meal-plan/17-suggest-dialog.png)

Where it is reached from:

- the page's More menu, "Suggest meals for free days…": for all free days on screen;
- the picker of a day and of the shelf (section 2.2), which gets a line above its search
  field, "Suggest something for Sunday" or "Suggest something for the shelf": the same
  dialog for that one place.

There is no AI button in the page's head and no separate entry for each kind of help.

**What comes back.** One dashed card per free day, with **Keep** and **Other**, and below
the week **Discard** and **Keep all**. A suggestion is not part of the plan, of a shopping
list or of the calendar feed until it is kept. Suggestions live in the page only; nothing is
stored for them, and leaving the page drops them. Days that hold a recipe, leftovers or a
note get no suggestion, and a suggestion disappears when another person fills its day in
the meantime.

- The free days the page sends are the outer limit. When the sentence names a day that is
  not free ("Eight people on Saturday" with Saturday planned), nothing is suggested for it.
- When the sentence asks for more meals than there are free days, the rest are suggested for
  the shelf.
- Servings named in the sentence are set on the suggestion and shown on its card. They pass
  the check of section 4 (a factor of 0.05 to 20) or are dropped for the recipe's own.

![Suggestions](meal-plan/15-suggestions.png)

**A list to choose from.** The model is asked for up to five ideas for each free day,
ranked. The best one is the card on the day; the others wait behind **Other**, which opens
a list for that day: picture, title and the reason for each. Choosing one puts it on the
card in place of the first. Nothing is asked of the model for this, so the list opens at
once. Below the list: "Ask for more ideas" (a new request for that day, which names what
was already offered so that it is left out) and "Choose from all recipes…" (the picker of
section 2.2). A recipe that is suggested for another day is in the list too; choosing it
moves the suggestion. (The list behind Other was proposed on 2026-12-24 and is not yet
confirmed, 14.12.)

![Other ideas for a day](meal-plan/18-other-ideas.png)

(The picture offers a soup that is planned on screen; by the rules below it would not be a
candidate.)

When the dialog was opened from a day's picker, for that one day, there is no card: the
picker itself shows the list, "Suggested for Sunday", above its search results, and a
choice adds the meal as any pick does.

**How it is made.**

1. The server lists the candidates: recipes the caller may see, without those planned on the
   days on screen and (when asked) in the 28 days before. The shelf's recipes are kept apart
   as a second list.
2. For each candidate it works out which ingredients it shares with the recipes planned on
   screen, with the names the shopping merge uses and the staples left out. For "Use up",
   the model first turns the person's words into food names, and the server matches those
   against the recipes in the same way.
3. The server sends the model a shortlist, not the collection: at most 60 candidates
   (`MAX_SUGGEST_CANDIDATES`), chosen by shared ingredients, "Use up" matches and how long
   ago they were planned, with some chosen at random so that the same recipes do not always
   win. With them go the planned meals, the shelf's recipes, each candidate's tags and
   times, and the free text.
4. The model names up to five candidates for each free day, ranked, each with a short reason
   and, where the sentence gave them, servings.
5. The server keeps only answers that name a real candidate for a day that was asked for.
   What the card says about shared ingredients and about "Use up" is the server's own result
   of step 2, not the model's words, so it is always true to the recipes. A suggestion that
   shares nothing says so. A short or broken answer gives fewer suggestions, or the message
   that nothing could be suggested; it never fails the page.

A recipe of the shelf can be suggested for a day with "is on your shelf" as its reason;
keeping it moves the entry to the day.

**Keeping.** A kept suggestion is one of three writes, and the answer says which: an add of
a recipe; a move of a shelf entry to the day, by the entry's id; or, for a dish that is not
in the collection, a draft. **Keep all** is one write for all adds and moves, in one
transaction (the route of 14.9), with one message and one Undo. When one of them cannot be
done (a recipe deleted in the meantime, a full day), nothing is written and the suggestions
stay on the page.

**Dishes that are not in the collection** (the second and third choice of "Suggest"): the model may then name a
dish of its own for a day. Keeping such a suggestion starts a draft, as "Make a variation"
does, and the meal is planned once the draft is saved as a recipe. It needs what a draft
needs (the access group `modify` and the drafts switch). How it is built:

- *Who sees the choice.* Only a person who may make such a draft: AI on, the drafts switch
  on, and the groups `add` (the draft and the new recipe) and `modify`. The request sends
  `new_dishes: true`. The route refuses it for a caller without `add` or `modify` (the gate's
  own 401 or 403), and the job refuses it with the drafts switch off (403 `feature_off`),
  before any model is asked; the same request without the option goes through.
- *The prompt.* The rules of step 4 stay; a paragraph is added (`NEW_DISHES_RULES`): beside
  the ids, an idea may be `{"dish": {"title", "description"}, "reason", "servings"}`; the
  household's recipes are ranked first, a dish of the model's own goes first only when it
  clearly fits the wishes better, at most two such dishes a day; never one that is a
  candidate, on the shelf or planned; nothing about shared ingredients or "Use up" for them.
- *Only new dishes* (`only_new_dishes: true`, which stands for `new_dishes`). No recipe of
  the collection is offered, for a day or from the shelf. The model gets a prompt of its own
  (`ONLY_NEW_SYSTEM`) with the planned meals, up to 200 titles of the collection (`known`:
  the household's taste, and what not to suggest) and the wishes, and no candidates; every
  idea is a dish, up to five a day. "Use up" goes to the model in the person's words (split
  at commas and "and"), without the request that turns it into food names, since no recipe
  is matched against it. An id in the answer is dropped. The dialog switches the two tick
  boxes off: they are about recipes of the collection.
- *Dishes offered before* (`exclude_dishes`, at most 100 titles, with either option). "Ask
  for more ideas" sends the dishes this page has offered; the model is told of them
  (`offered`) and the server drops a dish named like one of them.
- *The checks.* A dish is kept only for a free day that was asked for, or the shelf. Its
  title is one line of 1 to 120 characters and is not the title of a recipe of the
  collection (compared loosely, as drafts compare titles: case and punctuation do not
  count); each dish once a day, and never first on two days. Its description is cut to 400
  characters, its servings are a whole number from 1 to 100 or nothing. The ranking is the
  model's as it is, within five a day, dishes and recipes together: the rule that keeps
  recipes first is the prompt's, not a reordering by the server.
- *The answer.* Such an idea has `dish: {title, description}`, `title`, `image: null`,
  `reason`, `servings` and `base_servings: null`, and no `recipe`, `shelf_entry`, `shares`
  or `uses_up`: the server cannot work those out for a dish nobody has written, so nothing
  is claimed.
- *The card.* Dashed like the others, without a picture and without a link, with "New dish ·
  makes a draft" as its kind line, the reason and the description. Its button is "Make a
  draft"; Other lists it among the day's ideas with the same words. It disappears like the
  others when its day gets filled. **Keep all** plans the collection's recipes in its one
  batch and leaves the dish cards on the page, and its message says so ("The new dish stays
  on the page: make its draft one at a time"); with only dishes left it plans nothing and
  says that. In a day's picker a dish in the list closes the picker and makes the draft.
- *The draft.* "Make a draft" asks `POST /api/recipes/draft` with a new source, `source:
  "dish"`, `dish: {title, description, servings, wishes}` (the wishes are the dialog's
  "What are you after?"), while a dialog shows the wait with Cancel. The model writes a
  recipe for the dish (docs/DRAFTS.md, "A dish that is not in the collection"). The draft is
  handed to the editor as a variation's is, with `dish: true` and the plan's target `plan:
  {day, servings, title}`. The editor shows on which day it will be planned, with "Do not
  plan it"; the target travels with the editor's form (kept on a trip to the Add screens or
  the login page) and is taken over only from the hand-off that brings it, so another draft
  never inherits it. When the recipe is saved, the editor adds the meal (`POST
  /api/meal-plan/entries` with the day or `null`, and the servings), says "Recipe saved and
  planned for Sunday 27." with "Open the plan", and opens the recipe. Leaving the editor
  without saving plans nothing. Going to the editor leaves the plan page, so the other
  suggestions are dropped, as leaving the page always does.

**Who may ask.** The route needs `meal_plan_read`, `meal_plan_write`, `read` (the recipes it
names) and the access group `ai`, as every other AI route does. It writes nothing, but its
only use is a suggestion that is kept, and each call costs a model request; so it is offered
to those who may change the plan. It has its own switch, `[ai.features] plan_suggest`, on by
default like the other AI features, and section 6's "No AI feature switch" then holds for
the first version only.

**A background job** (decided on 2026-12-24). Suggestions are made by a job of the caller's,
as AI pictures are: the request answers at once with a job, and the page follows it and
shows the wait as the other AI features show theirs. A slow local model then cannot outlast
the browser or the proxy. The person can go on using the plan while it runs and can cancel
it; the dashed cards appear when it is done. A finished job is kept 10 minutes, so a reload
of the page in that time shows its result again; a job is lost in a restart of the server,
and the page then says that nothing could be suggested. One job per person at a time; a
second request while one runs answers 429. "Ask for more ideas" is a job of the same kind.

Without AI the menu item is absent; nothing else on the page depends on AI.

**Ask on Home knows the plan.** With the plan on and AI on, Home's Ask gets the plan as
context: the shelf, and the days from yesterday to two weeks ahead, each with its entries,
servings and ticks. "What is for dinner on Thursday?" and "What can I prepare on Sunday for
the week?" are then answered from it. Ask only reads; it changes nothing in the plan.

- It is sent only for a caller who may see the plan (`meal_plan_read`), and the check runs
  before the context is put together.
- The page sends its own day with the question, as the plan page does; the server's day is
  not used.
- This changes what leaves the house. Today the route's description says the model "sees no
  recipe and not the collection, only a guide". Afterwards every question on Home, also one
  about converting cups, carries the plan with its notes ("Dinner at Anna's") to the AI
  provider, which can be an outside service. ACCESS.md and the route's description say so.
  The text of notes is sent with the rest (decided on 2026-12-24).
- The guide of `src/app_help.md` says what the page can do.

### 14.7 The calendar feed

One way: Simmer offers the plan as an iCalendar file at a private address, and a calendar
app subscribes to it. Changing an event in the calendar changes nothing in Simmer.

- **Switch**: `[meal_plan] feed_enabled`, off by default, a live setting. An administrator
  turns it on in Settings, "Meal plan", or in the configuration.
- **The address**: `/api/meal-plan/feed/<token>.ics`. The token is 32 random bytes, written
  as 43 characters of base64url, and compared in constant time. It is made the first time it
  is needed (the first read of the address with the feed on), so a switch set in the
  configuration needs no other step. Switching the feed off and on again keeps the token
  (proposed, 14.12). Whoever has the address reads the feed without signing in; calendar
  apps cannot sign in.
- **Calendar feed…** in the page's More menu opens a dialog for everyone who may see the
  plan. `GET /api/me` says whether the feed is on (`meal_plan.feed_enabled`), so the page
  knows whether to offer the item. The page puts the address together from its own address
  and the token.
  - **Add to calendar**, a link to the same address with `webcal://` in place of
    `https://`. On an iPhone, an iPad and a Mac it opens Calendar with "Subscribe". Android
    has no app that takes such a link by default, and Google Calendar subscribes only on its
    web page ("From URL"), so the dialog says that in one line.
  - the address, with **Copy**;
  - a **QR code** of the `webcal://` address, made in the browser as "Open on phone" makes
    its code; a phone's camera then offers to subscribe;
  - **Print**, a page with the code, the address and the two lines on subscribing. The page
    says that whoever has it can read the plan.
- **Replace the address** in Settings (administrators) makes a new one; the old one stops
  at once, for every calendar and every printed code.
- A device subscribes only if it trusts the server's certificate; with a home certificate
  authority the phone needs its root, as it does for the app itself.
- **What is in it**: one all-day event per recipe entry, leftovers entry and note that has a
  day. The shelf is not in it. Several meals of a day are several all-day events; a calendar
  shows them in its own order, not the plan's.
  - A recipe: the title stored on the entry, with "✓ " in front when ticked; the servings
    (or "×1.5" for a recipe planned by factor) in the description. An entry whose recipe was
    deleted keeps its stored title.
  - Leftovers: "Leftovers: Sunday Roast Chicken", ticked the same way.
  - A note: its text.
  - A link to the recipe, in the description and in `URL`, only when `server.public_origin`
    is set. Without it the server does not know its own address for certain, and the link is
    left out.
- **How far back**: past days stay for `feed_past_days` days, 30 by default, 0 to 366, set
  by an administrator ("Keep past days in the calendar feed for"); 0 means today and later
  only. This holds for ticked and unticked entries alike. Every later day is in the feed. An
  entry that leaves the feed disappears from the calendars at their next fetch. The server
  has no time zone setting (section 6) and counts from its own day, which in a container is
  UTC; so the feed keeps one day more than asked, and an evening west of UTC does not lose
  today's dinner.
- **The file**: `VERSION:2.0`, `PRODID`, a calendar name (`X-WR-CALNAME`, "Meal plan");
  per event `UID` from the entry's id (so a moved meal is the same event), `DTSTAMP`,
  `DTSTART;VALUE=DATE`, `DTEND;VALUE=DATE` on the next day, `SEQUENCE` from the entry's
  revision, `LAST-MODIFIED`, and `TRANSP:TRANSPARENT`, so that a dinner does not make the
  day busy. Titles and notes are a person's text: commas, semicolons, backslashes and line
  ends are escaped, and lines are folded at 75 octets. The answer is
  `Content-Type: text/calendar; charset=utf-8` with `Cache-Control: private, no-cache`.
- **Unchanged answers**: the answer carries an `ETag` made from everything the file depends
  on: `meal_plan_state.change`, the first day of the window, `feed_past_days`, the address
  used for links and a format number. Because the feed shows the stored title, an edit of a
  recipe does not change it. The token and the switches are checked before the `ETag` is
  compared, so a replaced address answers 404 and never 304.
- **Refusals**: a wrong token, the feed off or the plan off answer 404. This is the one
  route under `/api/meal-plan` that needs no access group and does not answer 403
  `feature_off`; ACCESS.md and MCP.md, which state that rule for every route there, are
  rewritten for it.
- **Who keeps access.** There is one address for the household. A person who loses
  `meal_plan_read` keeps the feed in their calendar until an administrator replaces the
  address. ACCESS.md says so.
- **Load.** A calendar's request is a request without a session and takes one of the places
  the server keeps for those (`MAX_IN_FLIGHT_ANONYMOUS`). There is no limit per address.
- **Logs.** The token is part of the address, so it is in the reverse proxy's access log.
  Simmer's own warnings that name a request's path (an overloaded server, a refused host)
  leave the token out. The operator's documents say both.
- **After a restore** the server makes a new address (the token is not in a backup), so
  every calendar must subscribe again. BACKUP.md and the dialog say so.
- **Delay**: the calendar app decides how often it asks. Apple's can be set to minutes,
  Google's often takes hours and needs Simmer to be reachable from the internet. Outlook is
  said to take a `webcal://` link too. Home Assistant's "Remote Calendar" takes the same
  address and, as far as is known, asks once a day unless an automation asks more often.
  None of this was tried, and some programs read `webcal://` as plain `http` and then depend
  on the proxy sending them on to `https`. A real iPhone with the home certificate authority
  is tried before the dialog, the code and the printed page are built.

### 14.8 Data

One migration for each database, with the next free numbers when it is written (today
PostgreSQL 0022 and SQLite 0013; unmerged branches may take them first). The schema number
goes up by one.

```
meal_plan_entry   day       becomes nullable: no day = on the shelf
                  + done_at (timestamp, nullable): the tick
                  check: (day is set or kind = recipe) and
                         (done_at is not set or (day is set and kind is recipe or leftover))
                  index (position) where day is not set, for the shelf's order
meal_plan_feed    one row: token (text), made_at, made_by
```

**The states of an entry.** One list, enforced by the function that checks every entry
(section 4, "The values of an entry"), by the import and by the check above:

- No day: only a recipe, and without a tick.
- A tick: only a recipe or leftovers that has a day.
- Leftovers never point at a meal that has no day. Leftovers of a shelf meal are refused
  (`POST`, `meal_plan_set` with a `ref`, an import); restoring removed leftovers while their
  meal is on the shelf is refused; a meal that goes to the shelf has its leftovers removed
  in the same write, by the `PATCH` and by `meal_plan_set` alike.
- A meal that goes to the shelf loses its tick (14.2).
- The shelf holds at most 40 entries, a day 40, for every way an entry gets there.
- `position` orders the shelf as it orders a day; the neighbours and the renumbering of
  section 3 work on "no day" as on a day.

**The token** is stored readable, so the page can show the address again. It opens nothing
that a reader of the database does not already have. It is not written to a backup or a
log.

**Suggestions** store nothing.

**The migration itself.**

- SQLite cannot drop `NOT NULL` or add a check to an existing table, so the table is made
  again and its rows copied, with its two indexes. Foreign keys are on for every connection
  and cannot be switched off inside the transaction the migrations run in. `leftover_of` of
  the new table must therefore name the new table itself, so that the rename carries the
  reference along; if it named the old table, dropping the old table would empty
  `leftover_of` in every copied row, without an error. The upgrade drill runs with a plan
  that has leftovers and compares every leftovers entry's meal before and after.
- PostgreSQL runs the `user_state` migrations again after every rebuild of the index, and
  `ADD CONSTRAINT` has no `IF NOT EXISTS`; the check is added inside a guard that looks for
  it first. The drill runs the migration twice.

**Going back a release** is not free, as with the first version (section 3): the previous
program does not start on the newer schema. On SQLite the copy from before the upgrade is
put back, and what was written since is lost. On PostgreSQL the index is rebuilt with the
older program, and the older program then meets entries without a day. What it does with
them was read from its code and not run:

| What the older program does | With shelf entries in the table |
|---|---|
| The page (a read of a range of days) | Works; shelf meals are not shown |
| The picker's recent recipes | Expected to fail for a recipe that is planned only on the shelf |
| A change or removal of a shelf entry by its id, leftovers that name it | Expected to fail |
| A build of a shopping list | Works; the shelf is left out |
| An export or backup | Writes the shelf entries without a day; the same program's import then refuses the plan part |

So the release note says: **before going back on PostgreSQL, give every meal on the shelf a
day or remove it.** Ticks need nothing; the older program does not read `done_at`. The drill
checks the five rows before the migration is released. The owner accepted this on
2026-12-24: nobody has used the plan beyond testing, so the current version gets no patch.

### 14.9 Web API, MCP, backup

| Method and path | Group | What |
|---|---|---|
| `GET /api/meal-plan?from=&to=` | `meal_plan_read` | as today; each entry gets `done_at`; the answer gets `shelf`, the entries without a day |
| `GET /api/meal-plan/recent` | `meal_plan_read` | as today; entries without a day are not counted, so a recipe that is only on the shelf is not in it |
| `POST /api/meal-plan/entries` | `meal_plan_write` | `day` may be `null` for a recipe |
| `PATCH /api/meal-plan/entries/{id}` | `meal_plan_write` | `day` has three states (below); `done: true \| false` sets and clears the tick; `restore_leftovers: [ids]` for Undo (below). With `done: true` the answer carries `on_lists` |
| `POST /api/meal-plan/batch` | `meal_plan_write` | `{add, update, remove}` as `meal_plan_set` takes them, in one transaction; for "Keep all" |
| `POST /api/meal-plan/shift` | `meal_plan_write` | Exactly one of `{from}` (a day), `{entry}` (an id) and `{undo}`. Answers the moved entries, each with the day, position and revision it had before, what stayed and why, and `change` |
| `POST /api/meal-plan/suggest` | `meal_plan_read`, `meal_plan_write`, `read`, `ai`, and the switch | below. Starts a job and answers 202 `{job, state: running, elapsed_secs}`. Writes nothing to the plan |
| `GET /api/meal-plan/suggest/{job}?wait=N` | the same | `{job, state: running \| done \| failed, elapsed_secs}`, done with the answer below, failed with `error`; 404 for a job that is unknown, another person's, cancelled, expired or lost in a restart |
| `DELETE /api/meal-plan/suggest/{job}` | the same | cancels the job |
| `GET /api/meal-plan/feed/{token}.ics` | none (the token) | the feed |
| `GET /api/meal-plan/feed` | `meal_plan_read` | `{enabled, token}` for the dialog |
| `POST /api/meal-plan/feed/replace` | administrators | a new token |
| `POST /api/shopping/lists/{list}/preview` and `.../recipes` | as today | `plan: {from, to, restore, shelf}` (14.5) |

Every write takes `Idempotency-Key` and answers `change`, as in section 4.

**`day` in a `PATCH` and in `meal_plan_set`.** Three states, which the server and the tool
keep apart, also in the hash of an idempotency key: not sent, the day stays; `null`, the
recipe goes to the shelf; a date, the entry goes to that day. Until now a `day` of `null`
meant "no change", so the release note names it under Upgrading. `before` and `after` name
neighbours on the shelf as on a day.

**To the shelf and back.** A `PATCH` with `day: null` of a meal that has leftovers marks
those leftovers removed in the same transaction and answers their ids as
`removed_leftovers`. Undo is one call: a `PATCH` of the meal with its old day and neighbour
and `restore_leftovers` with those ids, in one transaction, refused as a whole when it
cannot be done (a day that became full). The Undo of "Cooked today" is one `PATCH` too:
`day: null`, the old neighbour and `done: false`.

**After a tick.** `on_lists` is `[{list, name, recipe, revision, open_lines}]`: the lists on
which the entry's recipe still has lines to buy. It is filled only when shopping is on and
the caller may change lists, and it is empty otherwise. Remove uses the existing route of
"Remove recipe" with the list's revision.

**The shift.** `{from}` moves from that day on, `{entry}` from that entry on (14.4). Both
take `reach: "free_day" | "all"`. Without it, a shift that would carry meals past a free day
writes nothing and answers 409 `choice_needed` with the free day and the number of meals on
each side of it; the page then asks and sends the request again with the answer. A shift
that meets no such day needs no `reach`. `{undo}`
is the list an earlier answer gave, `[{id, day, position, revision}]`: every entry is put
back in one transaction. When one of them no longer has the revision the shift left it with,
the answer is 409 `conflict` and nothing changes. The checks are those of 14.4; a refused
shift writes nothing.

**Suggestions.** The request is

```
{ from, to,               -- the days on screen, for "this week's meals"
  days: [dates],          -- the free days to fill; the outer limit
  shelf: true | false,    -- also suggest for the shelf
  shared, skip_recent, new_dishes, only_new_dishes,
  note, use_up,           -- the two texts
  exclude: [recipe ids],  -- what was already offered ("Ask for more ideas")
  exclude_dishes: [titles] } -- new dishes already offered, at most 100
```

and the answer

```
{ days: [{ day, ideas: [{ recipe | shelf_entry | dish, title, image, reason,
                          servings, shares: [{ ingredient, entry }],
                          uses_up: [words] }] }],   -- up to five, ranked
  shelf: [ideas] }                                  -- meals beyond the free days
```

`recipe` is kept with an add, `shelf_entry` with a move of that entry, `dish` with a draft.
`new_dishes` and `only_new_dishes` need the groups `add` and `modify` and the drafts switch too. A `dish` idea is
`{dish: {title, description}, title, image: null, reason, servings, base_servings: null}`,
without `shares` and `uses_up`; the draft is `POST /api/recipes/draft` with `source: "dish"`
(docs/DRAFTS.md).

**MCP.** `meal_plan_get` answers `shelf` and `done`; `meal_plan_set` takes `day: null` and
`done`, with the rules of 14.8; `shopping_lists_preview_add` and `shopping_lists_add_recipes`
take `plan.shelf`. A new tool `meal_plan_shift` takes `{from | entry, reach, idempotency_key}` and, without
`reach`, gets the same answer as the page, so the assistant asks its person;
`from` is a date the assistant sends, as section 7 asks for every date. No tool for
suggestions: an assistant that plans is itself the one that suggests. The parity table
follows.

**Backup.** Both formats carry entries without a day and `done_at`. The archive becomes
version 4 and the user-state document version 6, written only when the file holds an entry
without a day, a tick, or a list recipe built from the shelf; a file without them is written
exactly as today, so the release before reads it. A file with the new numbers is refused as
a whole by an older release (that is what the released readers do with a newer number), not
only its plan part. The import checks every row against the states of 14.8, in the file and
after the merge. The feed's token is not in a backup.

**Settings**: `[meal_plan] feed_enabled` (off) and `[meal_plan] feed_past_days` (30, 0 to
366) and `[meal_plan] home_today` (off), all live; `[ai.features] plan_suggest`. `week_start` decides where Previous week and
Next week land (14.1).

### 14.10 What stays as it is

The entries, leftovers, notes, the picker, "Add to meal plan" on the recipe page, the Move
dialog (which now offers the seven days on screen and the fourteen after them, and
"Sometime" for a recipe), the polling, the two access groups and the switch.

**The Today line on Home** (step 5 of section 9, decided on 2026-12-24). A slim line between
Home's title and its filters with today's recipes and leftovers: picture, title, servings,
or "Leftovers: …" with the day of the meal. A recipe opens at its planned servings, as a
card of the plan does; "Meal plan" opens the plan.

- It is a setting an administrator turns on in Settings, "Meal plan": `[meal_plan]
  home_today`, live, off by default (the default is a proposal). `GET /api/me` carries it,
  so Home knows without another request.
- It shows only for a person who may see the plan, with the plan on. On a day without a
  recipe or leftovers the line is absent, and Home looks as it does without it.
- A ticked meal stays in the line, quiet, with "cooked" or "eaten". The line has no tick of
  its own; ticking is done on the plan page.
- Notes are not shown (proposed). The shelf is not shown.
- "Today" is the browser's day, as on the plan page. The line is read once when Home opens
  and again when the page comes back to the front.
- On a phone the meals stack below the word "Today".

![The Today line on Home](meal-plan/19-home-today.png)

![With a cooked meal](meal-plan/19-home-today-done.png)

![On a phone](meal-plan/19-home-today-phone.png)

### 14.11 Order of work

Every step adds its CHANGELOG line and regenerates what the tests compare with the code;
the first one adds an Upgrading note.

| Step | What | Rough size |
|---|---|---|
| 6 | Storage and API: the migration, entries without a day, the tick, the three states of `day`, the shift with its Undo, `shelf` in the read, the states of 14.8, the batch route, both backup formats, the MCP fields and `meal_plan_shift`, the rule that Update neither adds nor takes off a ticked entry (the first two rows of 14.5's table), Rust tests, the upgrade and going-back drills; BACKUP.md, the parity table, `scripts/restore-drill.sh` | 2,500 lines, half of it tests |
| 7 | The page: one sliding week, where it opens, the five stepping controls, the shelf with dragging and the Move dialog, the tick, the ×, both shift items, the phone's running list, the stub and the UI tests, the accessibility states; `src/app_help.md` for shelf, ticks and shift | 3,000 lines, half of it tests |
| 8 | The shelf in "Build shopping list" and on the list page: `plan.shelf`, the rest of 14.5's table, the question after a tick with `on_lists`; SHOPPING_API.md | 1,200 lines |
| 9 | The calendar feed: the route, the token, the dialog, the two settings, ACCESS, MCP.md's sentence on the routes, SETTINGS, OPERATIONS, a test that reads the file with an iCalendar reader | 1,200 lines |
| 10 | Suggestions: candidates and shared ingredients, the sentence and "Use up", the prompt, the dialog, its line in the picker, the background job, the dashed cards, the switch and the access rule, tests with a stub model; then, separately, dishes that are not in the collection | 2,900 lines |
| 11 | Ask on Home gets the plan as context; ACCESS and the route's description | 300 lines |

**Steps 6 and 7 are released together.** Step 6 alone would let an assistant put meals on a
shelf that the released page cannot show. Steps 8, 9, 10 and 11 do not depend on each
other. Between 7 and 8 a household that uses lists has ticks without the question after a
tick; the server's rule of step 6 already keeps a ticked dinner from being bought.

14.5, 14.8 and the backup part of 14.9 must be settled before step 6 is written, as
section 9 says for the first version: the migration, the states of an entry and both backup
formats are hard to change once released.

Step 5 of section 9, the Today line on Home (14.10), is built after step 7, since it shows
the ticks: the setting, the line, its tests at 360 and 1280px, SETTINGS and `src/app_help.md`;
about 350 lines.

### 14.12 Decided, proposed and open

Decided by the owner on 2026-12-24:

1. **The shelf at the top and one week**, stepped by one day or one week. The page opens on
   yesterday when yesterday holds an unticked meal, otherwise on today.
2. **No reminder about an unticked meal.**
3. **Dragging stays**, and the shelf takes part in it.
4. **Ticks**: "Cooked" on recipes, "Eaten" on leftovers, so that leftovers shift like other
   unticked meals. Ticking a shelf meal puts it on today as cooked today.
5. **A clear way to remove a card** (built here as the × and the menu item).
6. **Shifting is a choice**, in the page's More menu from today, and in a card's menu from
   that card, the cards below it on its day included.
7. **Shelf meals are built onto the shopping list**, by a tick box in the dialog that starts
   ticked. **Ticked meals are left out of a build.**
8. **Suggestions come from the collection**; dishes that are not in it are an option that
   makes drafts (built as 14.6 says). The count of shopping lines saved is left out.
9. **Moving a meal to the shelf removes its leftovers**, with Undo.
10. **Previous week and Next week go to the first day of the week** of the setting; the day
    controls step by one day.
11. **The feed's address is shown to everyone who may see the plan**, with a link that adds
    it to the device's calendar, a QR code and a printed page.
12. **Ticking a meal whose recipe is still on a shopping list asks** whether to remove it
    from the list.
13. **AI help**: a plan from a sentence, "Use up" what is at home, and Home's Ask with the
    plan as context.
14. **Notes do not shift.**
15. **The × shows only on the card under the pointer** (and on a card that holds the
    keyboard focus, which a mouse user never sees).
16. **A calendar feed first**, one way; CalDAV both ways is not planned. All-day events, one
    per meal; "✓" in front of a ticked meal; past days kept 30 days, set by an administrator.

Decided by the owner on 2026-12-24, after the review:

17. **A household that never ticks** sees the page open on yesterday whenever yesterday
    holds a meal. That is left as it is; the migration ticks nothing.
18. **A shift that would pass a free day asks** whether to stop there or to move everything
    (14.4).
19. **Going back a release**: giving every shelf meal a day first is enough.
20. **Ask on Home sends the text of notes** with the rest of the plan.
21. **A shelf recipe on a list is stored without a new column** (a plan entry and no day),
    and the list page shows "Sometime" where the others show their day.
22. **Suggestions are made by a background job**, as AI pictures are.
23. **The Today line on Home is built**, as a setting an administrator turns on (14.10).

Proposed here, not yet confirmed:

| Question | Proposal | The other answer |
|---|---|---|
| How the question after a tick is asked | In the message, with Remove from the list and Keep | A dialog that must be answered |
| Where AI help is reached | One dialog, from the page's More menu and from the picker of a day; no button in the head | A button in the head; or a field on the page itself |
| The list of ideas behind Other | Up to five ideas a day from one request | One idea a day; Other asks the model again |
| The feed's token | Stored readable, so the dialog can show the address again | Stored as a hash and shown once: no dialog for the household, no code to print later |
| The feed switched off and on again | The same address | A new address each time |
| A ticked meal sent to the shelf | Goes, and loses its tick | Refused until the tick is taken off |
| Who may ask for suggestions | Those who may see and change the plan | Everyone who may see it |
| Today | Always puts today first | Goes to the opening day, which can be yesterday |

Nothing else is open; the proposals in the table above and the two marked "proposed" in
14.10 wait for a word.

### 14.13 Tests

- **Rust**, both databases:
  - *Entries*: every state of 14.8, by `POST`, `PATCH`, the batch route, `meal_plan_set` and
    an import; a change of servings alone on a meal with leftovers (nothing else changes);
    `day: null` for leftovers and for a note (refused); the limit of the shelf, also after
    two imports that each fit; a tick raising `revision` and `change`; `recent` with a
    recipe that is only on the shelf.
  - *To the shelf*: a meal with leftovers, and its Undo in one call; the Undo against a day
    that became full (refused as a whole); a ticked meal; "Cooked today" and its Undo.
  - *Shift*: every row of the table in 14.4; both starts; notes and ticked entries staying;
    leftovers above the start card; a free day with meals beyond it, without `reach` (409,
    nothing moves) and with each answer; the last day; a full day; Undo restoring day and place
    with a note between two moved entries; Undo after a second person's change (409, nothing
    changes); a retry with the same key.
  - *The list*: every row of the table in 14.5; tick, Keep, Update, Update again; tick,
    Remove, untick, Update; a tick by a caller who may not change lists; `shelf` sent and
    not sent, in both orders; a shelf recipe whose entry is removed; a build over 60 with
    and without the shelf; `on_lists` with two lists, with all lines bought and the cart not
    cleared, with shopping off.
  - *The feed*: an unchanged plan fetched on two days (the second answer is not 304); a
    change of `feed_past_days`; a replaced address with an `ETag` that was valid (404); the
    feed off, the plan off; a note with a comma, a semicolon and a line end, and a long
    title, read back with an iCalendar reader; the token absent from a backup and from the
    server's own warnings.
  - *Suggestions*, with a stub model that records whether it was called and with what: every
    denied combination of the four groups and the switch (no job, no call); a job followed to done, cancelled, read by another person (404) and a second one while the first runs (429); a collection larger than
    the shortlist; an answer that names an unknown recipe, a day that was not asked for and
    servings outside the check; three meals asked for with one free day; a request for the
    shelf alone; `exclude`; Keep all with a recipe deleted in between (nothing is written);
    `new_dishes` refused without `modify`, without `add` and with the drafts switch off (no
    job, no call), a dish for a day that was not asked for, one named like a recipe, more than
    five ideas a day, and the draft of a dish (`source: "dish"`) with its refusals.
  - *Ask*: what is sent for a question that has nothing to do with the plan, for a caller
    without `meal_plan_read`, and with the plan off.
- **UI**: `tests/ui/meal_plan.test.cjs` at 360, 768 and 1280px: where the page opens with
  and without an unticked meal yesterday; no jump after ticking it; the five controls with
  each `week_start`; the phone's list past 91 days; the shelf by dragging and by the Move
  dialog, with the last shelf card moved to the front by keyboard; tick and × by pointer
  and by keyboard; both shift items and their Undo; the build dialog with the shelf box; the
  message after a tick with one and with two lists; the feed dialog; the suggestion cards,
  Other, Keep all and a day filled by a second person; the choice of new dishes by
  rights, a dish card and Other, "Make a draft" through the editor to a planned meal,
  leaving the editor without saving, Keep all with a dish among the ideas; the new states in
  `a11y.test.cjs`. Home with the Today line: the setting off and on, a
  day without meals (no line), a ticked meal, a person without `meal_plan_read`.
- **Drills**:
  - Upgrade on PostgreSQL and SQLite with a plan that has leftovers, removed entries and
    positions, comparing every leftovers entry's meal before and after; on PostgreSQL the
    migration run twice.
  - Going back: the five rows of the table in 14.8 with the previous program.
  - Restore: a new archive without shelf or ticks into the previous release (it must
    work); one with a shelf entry and one with a tick (each refused as a whole); an old
    archive into the new release.
- **By hand, before the feed is built in full**: a real iPhone with the home certificate
  authority subscribing by the link and by the code; Home Assistant's Remote Calendar.
