# Meal plan: design and implementation plan

Status: **steps 1 to 4 built** (December 2026): storage and web API, the week page, the
shopping list from the plan, the backup, and the MCP tools with their documents. Step 5 (a
"Today" line on Home) is not built. This is step 6 of
[SHOPPING_LISTS.md](SHOPPING_LISTS.md), section 8: a plan of what the household cooks on
which day, and a shopping list built from it (section 3.4 there). The mockups in
[meal-plan/](meal-plan/) were drawn with Simmer's own stylesheets on the real pages, with
recipes from a real collection. Where a mockup and this text differ, the text is right.

The facts about existing code were read at `9d58b10` on main, which includes "a recipe
leaves the list once its last line is gone" (section 5 depends on it).

Names of settings, access groups, tables, columns, routes and tools on this page are
proposals.

Contents: [1. What it is](#1-what-it-is) · [2. Flows](#2-flows) · [3. Data](#3-data) ·
[4. Web API](#4-web-api) · [5. Building the shopping list](#5-building-the-shopping-list) ·
[6. Switch, access, settings](#6-switch-access-settings) · [7. MCP](#7-mcp) ·
[8. Backup](#8-backup) · [9. Order of work](#9-order-of-work) ·
[10. What changes in existing code](#10-what-changes-in-existing-code) ·
[11. Tests](#11-tests) · [12. Not in this plan](#12-not-in-this-plan) ·
[13. Decided, proposed and open](#13-decided-proposed-and-open)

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
- The setup screen gets a third tick box, "Meal plan", unticked.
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
                       + plan_factor (real, nullable)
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
| `GET /api/meal-plan?from=&to=` | `meal_plan_read` | The entries of the range (at most 92 days), by day and position, each with the recipe's picture and current title when it still exists, and for leftovers `leftover_of_day` (the meal's day, also when it is outside the range; empty when the meal is gone); `change` |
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

- A calendar feed (iCalendar or CalDAV) of the plan for phone calendars.
- "Suggest a week": the AI filling the plan from the collection.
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

Nothing is open.
