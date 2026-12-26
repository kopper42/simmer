# Shopping lists: the web API

The contract between the server and the web pages for shopping lists
([SHOPPING_LISTS.md](SHOPPING_LISTS.md) is the design). The MCP tools return the same objects.

## Rules for every endpoint

- All paths start with `/api/shopping/`.
- The feature switch off (`[shopping] enabled = false`): every endpoint answers 403
  `feature_off` with `feature: "shopping"`.
- Reads need the access group `shopping_read`, everything else `shopping_write`. The
  destination endpoints need `admin`.
- `{list}` in a path is a list's id, or the word `default`.
- A write may carry an `Idempotency-Key` header. A repeat of the same request with the same
  key answers the first result with `replayed: true`; the same key with another request is 422
  `idempotency_key_reused`. Records are kept 90 days.
- Revisions are integer counters. `expected_revision` in a body is checked when it is sent; a
  mismatch is 409 `conflict` with `{"id", "revision"}` of the list or item. Which revision a
  write takes is said per endpoint. Ticks take none.
- Every write adds a row to the outbox and returns `change`, the id of that row. The list read
  carries the newest `change` of its list. The staples, the settings and the aisles concern no
  list: their writes answer no `change` and add no row, except that a change of aisles that
  moves lines adds one row per list whose lines moved. A write that changes nothing (a tick to
  the state a line has) answers the list's newest `change`.
- Errors use the server's usual error object. Codes used here: `not_found`, `bad_request`,
  `conflict`, `preview_expired`, `feature_off`, `idempotency_key_reused`.

## Objects

**List** (`ListSummary`):

```json
{"id": "…", "name": "Groceries", "is_default": true, "archived": false, "store_id": "…",
 "revision": 7, "change": 412, "counts": {"open": 12, "checked": 3},
 "created_at": "…", "updated_at": "…",
 "destination": null}
```

`destination` is null without a mapped destination, else
`{"type", "remote_name", "status": "ok" | "pending" | "error", "last_sync_at", "last_error",
"retry_at"}`.

**Item**:

```json
{"id": "…", "list_id": "…", "food_key": "onion", "name": "onions",
 "amount_text": "2 + 1 cup chopped", "display_text": "2 + 1 cup chopped onions",
 "total": null, "to_taste": false,
 "apart": "needs_conversion",
 "question": null,
 "override_text": null, "calculated_text": null,
 "note": null, "aisle_id": "…", "aisle": "Produce",
 "checked": false, "checked_at": null, "checked_by": null,
 "bought_text": null, "bought_note": null, "extra_of": null,
 "changed_remote": false, "unit_hint": null,
 "added_by": "alex", "added_at": "…", "revision": 3,
 "sources": [
   {"id": "…", "kind": "recipe", "list_recipe_id": "…", "recipe_title": "Butter Chicken",
    "amount_text": "2", "name": "onions", "note": null, "raw_text": null, "fixed": false}
 ]}
```

- `total` is `{"min", "max", "unit", "estimate"}` when the sources add up, else null.
- `apart` says why the amounts were kept apart (null when they were not): one of the engine's
  reasons as a snake_case word. The page words it.
- `question` is null, or `{"id", "amounts": ["2", "1 cup chopped"], "suggestion": {"text":
  "4 onions"} | null}` when the line can still be answered (see "Answering a question"). Its
  `id` is the item's id. A line changed by hand, a ticked line and a line answered "apart" do
  not ask.
- `override_text` is set when a person changed the amount or the name; `calculated_text` then
  holds what the sources add up to.
- `bought_text` is the amount the line said when it was ticked ("3", "2 + 1 cup"; null when it
  had none). `bought_note` is null or a sentence
  part such as "bought 4 cups, now needed 3".
- `extra_of` is the id of the ticked line this line holds extra demand for.
- `kind` of a source is `recipe`, `hand` or `remote`. (The tables also allow `plan`, which is
  not used: a recipe built from the meal plan has sources of kind `recipe`, and its entry is
  recorded on the recipe on the list, below.)

**Recipe on a list** (`ListRecipe`):

```json
{"id": "…", "recipe_id": "…", "recipe_title": "Butter Chicken", "recipe_exists": true,
 "recipe_changed": false, "servings": 8, "base_servings": 4, "scale_factor": 2,
 "parent_id": null, "plan_entry_id": "…", "plan_day": "2026-12-19",
 "item_ids": ["…"], "added_by": "alex", "added_at": "…"}
```

`recipe_changed` is true when the recipe's revision is no longer the one stored.
`plan_entry_id` and `plan_day` are set on a recipe built from the meal plan ("From the meal
plan", below): the entry's id and its day (`YYYY-MM-DD`) when the list was last built. They
are null on every other recipe. A recipe built from a meal on the plan's shelf ("Sometime",
planned without a day) has a `plan_entry_id` and no `plan_day`; the list page shows "Sometime"
where the others show their day. The day belongs to the list: everyone who may read the list
sees it, also when the plan is switched off or the entry is gone. A list built from the plan
lists its recipes in the plan's order (day, then the place in the day, then the shelf) within
one build.

**Full list** (`ListDetail`), the answer of the list read and of every write that changes more
than one item:

```json
{"list": ListSummary,
 "aisles": [{"id": "…", "name": "Produce", "position": 1}],
 "items": [Item],
 "recipes": [ListRecipe],
 "skipped_staples": [{"food_key": "salt", "name": "salt", "amount_text": "1 tsp",
                      "list_recipe_id": "…"}]}
```

`items` holds open and ticked lines, never removed ones. The page groups them.

## Lists

| Method and path | Body | Answer |
|---|---|---|
| `GET /api/shopping/lists` | `?archived=true` adds archived lists | `{"lists": [ListSummary], "default_id"}`. The default list is created on the first call |
| `POST /api/shopping/lists` | `{"name"}` | `ListSummary` (201) |
| `PATCH /api/shopping/lists/{list}` | any of `{"name", "is_default": true, "archived": bool, "store_id"}`, `expected_revision` (the list's) | `ListSummary`. The default list cannot be archived; making another list the default un-defaults the old one |
| `DELETE /api/shopping/lists/{list}` | | `{"deleted": id, "change"}`. 400 for the default list |
| `GET /api/shopping/lists/{list}` | | `ListDetail` |
| `GET /api/shopping/lists/{list}/changes?since=N` | | `{"change": M, "changed": bool}`: whether the list has a change newer than `N`. Cheap; the page asks every few seconds and reads the list again when `changed` |
| `GET /api/shopping/lists/{list}/text` | | `{"text"}`: the open lines by aisle as plain text, for copy |

## Items

| Method and path | Body | Answer |
|---|---|---|
| `POST /api/shopping/lists/{list}/items` | `{"text": "2 lemons\npaper towels"}` or `{"lines": ["2 lemons"]}` | `{"added": [Item], "change"}`. A line that reads as an amount and a food joins the line of that food by the merge rules; other text is kept as typed |
| `PATCH /api/shopping/items/{item}` | any of `{"name", "amount", "note", "aisle_id", "reset_override": true}`, `expected_revision` (the item's) | `{"item": Item, "change"}`. `name` or `amount` set `override_text`; `aisle_id` also changes the food's aisle for later lists; `reset_override` goes back to the calculated amount |
| `POST /api/shopping/items/{item}/answer` | `{"use": "suggestion"}`, `{"use": "apart"}` or `{"use": "text", "text": "4 onions"}`, `expected_revision` | `{"item": Item, "change"}` |
| `DELETE /api/shopping/items/{item}` | | `{"removed": id, "recipes_removed": [ListRecipe ids], "change"}`. The line is marked removed and is not recreated by a rescale or a sync. When it was the last open or ticked line of a recipe on the list, the recipe leaves the list (see "When a recipe leaves the list by itself"); `recipes_removed` names it, else it is `[]`. A line removed already answers `[]` and no new change |
| `POST /api/shopping/items/{item}/restore` | | `{"item": Item, "change"}`. A removed line comes back with its sources; an unticked one joins the open line of its food when there is one (and the answer is that line). 404 unless the line is removed. Adding the food by hand also brings a removed line back |
| `POST /api/shopping/lists/{list}/check` | `{"items": [{"id", "checked": bool}]}` or `{"names": ["milk"], "checked": bool}` | `{"applied": [Item], "ambiguous": [{"name", "candidates": [{"id", "display_text"}]}], "not_found": ["…"], "change"}`. A tick sets a state and takes no revision. Unticking joins a line with its extra line |
| `POST /api/shopping/lists/{list}/clear-checked` | | `{"removed": n, "recipes_removed": [ListRecipe ids], "change"}`. The ticked lines are deleted with their sources; the recipes left with no open or ticked line leave the list (see "When a recipe leaves the list by itself") and `recipes_removed` names them |

## Recipes on a list

| Method and path | Body | Answer |
|---|---|---|
| `POST /api/shopping/lists/{list}/preview` | `AddRequest` | `Preview`. Writes nothing to the database; what the model said is remembered in memory only (see "The model at add time") |
| `POST /api/shopping/lists/{list}/recipes` | `AddRequest` plus `preview_token`, `learned`, `answers`, `exclude`, `include` | `{"detail": ListDetail, "added": [ListRecipe ids], "raised": [ListRecipe ids], "skipped": [{"line_id", "item_id", "reason": "removed"}], "change"}`; 409 `preview_expired` when the token is too old or something the preview showed has changed |
| `PATCH /api/shopping/lists/{list}/recipes/{list_recipe}` | `{"servings": 6}` or `{"factor": 1.5}`, `expected_revision` (the list's) | `{"detail": ListDetail, "rescaled": [ListRecipe ids], "change"}`. An expanded sub-recipe is rescaled with its parent, by the same ratio |
| `DELETE /api/shopping/lists/{list}/recipes/{list_recipe}` | `?expected_revision=N` | `{"detail": ListDetail, "removed": [ListRecipe ids], "change"}`. An expanded sub-recipe goes with its parent |
| `POST /api/shopping/lists/{list}/recipes/{list_recipe}/refresh` | optional `{"expected_revision"}` (the list's) | `{"detail": ListDetail, "skipped": [{"line_id", "item_id", "reason": "removed"}], "change"}`. The entry's lines are read again from the recipe as it is now, at the same servings; 404 when the recipe is gone. Its sub-recipes are not read again |

A structural write takes the list's revision; a mismatch is 409 `conflict`. Rescale, remove
and refresh follow section 4.4 of the design: an untouched line follows the recipe; a ticked
line stays ticked as bought, with the extra on one unticked line (`extra_of`) when more is
needed, and "bought 30 g, now needed 15 g" or "no longer needed" when less is; a line changed
by hand keeps its text (and stays as a hand-added line when its last source goes); a removed
line stays removed.

### When a recipe leaves the list by itself

A recipe stays on the list while any of its lines is open or ticked, its expanded sub-recipes'
lines included. When the last of them goes (the cart is cleared, the last line is deleted, or
it is deleted in the linked app), the recipe leaves the list with its sub-recipes, as if it had
been removed: its skipped staples go too. A sub-recipe never leaves on its own while its parent
stays. The lines of the recipe that were deleted before are then deleted for good, unless
another recipe on the list still has a share in them, so adding the recipe again later adds it
as new (not a raise), with all its lines. An extra line (`extra_of`) holds no share of a recipe
and does not keep one on the list.

This happens in the same write: the answer of clear-checked and of deleting a line names the
recipes in `recipes_removed`, and the write's one outbox row (`cleared` or `item_removed`) and
the list's revision cover it, so a reader of `/changes` reads the list again and finds the
recipes gone. Adding, rescaling and refreshing never take a recipe off, so a recipe added with
every line left out stays until the next clear or deleted line. A recipe left with no line by
an older version of Simmer also goes at the next clear or deleted line.

A recipe built from the meal plan that leaves this way is remembered as *declined* for its
entry, with the reason `emptied`, in the same write; one a person removes with `DELETE
.../recipes/{list_recipe}` is remembered with the reason `removed`. The next build from the
plan leaves a declined entry off until it is asked for again ("From the meal plan").

`AddRequest`:

```json
{"recipes": [{"recipe": "garlic-pasta", "servings": 6, "if_present": "raise",
              "expand": ["sauces/tomato-sauce.cook",
                         {"path": "./sauces/pesto", "servings": 2}]}],
 "skip_staples": true}
```

- `recipe` is an id, slug or path, as everywhere. One of `servings` or `factor` (0.05 to 20);
  neither means the recipe as written. `servings` needs a recipe with numeric servings.
- At most 20 recipes. A recipe named twice is 400 unless the second has `if_present: "again"`.
- `if_present` says what to do when the recipe is already on the list: `raise` (the default)
  adds the servings (or the factor) to the entry that is there, `again` adds a second entry. A
  raise rescales the entry that is there; `exclude`, `include` and `expand` do not apply to it.
- `expand` names the recipe references of this recipe to expand into their ingredients, one
  level: as written in the recipe (`./sauces/pesto`) or by path (`sauces/pesto.cook`). An entry
  may be an object with `servings` or `factor` for the sub-recipe. A name that is not a
  reference of the recipe is 400.
- An expanded reference is scaled by the amount asked for over what the referenced recipe makes
  (its servings for a plain count, else a yield such as `servings: Makes 1 cup`), times the
  parent's factor. When the two cannot be compared and no `servings` or `factor` was given, the
  preview says `needs_servings` and the commit answers 400.
- `skip_staples` defaults to the household setting.

`Preview`:

```json
{"preview_token": "sp1.…", "expires_at": "…",
 "list": {"id": "…", "name": "Groceries", "revision": 7},
 "recipes": [
   {"index": 0, "recipe_id": "…", "path": "butter-chicken.cook", "title": "Butter Chicken",
    "servings": 8, "base_servings": 4, "factor": 2, "action": "add",
    "present": null, "parent": null, "needs_servings": false,
    "lines": [
      {"id": "r0-l3", "name": "onions", "food_key": "onion", "amount_text": "2",
       "note": null, "aisle": "Produce", "aisle_source": "list",
       "optional": false, "fixed": false, "staple": false, "selected": true,
       "effect": "merge", "item_id": "…", "before_text": "1 cup chopped onions",
       "after_text": "2 + 1 cup onions (chopped)", "apart": "needs_conversion",
       "question_id": "q1", "with": [],
       "reference": null}
    ]}
 ],
 "questions": [{"id": "q1", "food_key": "onion", "name": "onions", "kind": "conversion",
                "amounts": ["2", "1 cup"],
                "suggestion": {"text": "≈ 3 cups onions", "source": "ai"},
                "line_ids": ["r0-l3"]}],
 "skipped_staples": [{"line_id": "r0-l7", "food_key": "salt", "name": "salt",
                      "amount_text": "1 tsp"}],
 "learned": {"aisles": [{"food_key": "yuzu kosho", "aisle": "International"}],
             "conversions": [{"food_key": "onion", "from_unit": "", "to_unit": "cup",
                              "factor": 1.0}]},
 "suggesting": false,
 "skip_staples_default": true}
```

- `index` is the entry's place in `recipes`; `parent` is the `index` of the recipe an expanded
  sub-recipe comes from, else null.
- `action` is `add` (a new entry) or `raise` (the entry `present` is rescaled). `present` is
  null unless the recipe is already on the list, else `{"list_recipe_id", "servings",
  "factor"}`; `servings` and `factor` of the recipe are then what the entry will have.
- Hidden ingredients (`@-water`) are left out. An ingredient that refers back to an earlier one
  (`@&onions`) is not counted a second time. A fixed quantity (`{=1}`) does not scale.
- `amount_text` is the line's own amount at the new scale. `aisle_source` is `list` (the line
  that is there), `user`, `rule` or `ai` (learned before, or a rule), `ai` (the model, in this
  preview) or `none` (Other).
- `selected` is what the commit does with the line when nothing else is said: false for an
  optional ingredient, a skipped staple, an expanded reference and a line whose food's line was
  removed.
- `effect` is `new` (a new line), `merge` (joins the line `item_id`), `extra` (the line of that
  food, `item_id`, is ticked, so the amount goes on a new unticked line), `removed` (the line of
  that food, `item_id`, was removed: the line is not added unless included, and then the removed
  line comes back) or, for a raise, `unchanged` (the amount does not change the line).
  `before_text` is the line that is there (null for `new`), `after_text` the line after the
  commit with this line included.
- Lines of one food in one request end on one line. `with` lists the ids of the other selected
  lines of the same food; `after_text` and `question_id` count them all. A line that is not
  selected shows the line as it would be with it included, and has no `question_id`.
- `apart` is the engine's reason when amounts are kept apart (as on an Item), else null.
- `reference` is null, or `{"path", "title", "expanded": bool, "needs_servings": bool}` for an
  ingredient that is a reference to another recipe. A reference that is not expanded is a line
  named after the recipe. An expanded one is not selected; its ingredients appear as a further
  entry in `recipes`.
- `questions` are asked per food, with ids `q1`, `q2`, … in the order of the lines (the same for
  the same request and list). `kind` is `density` or `conversion`. `suggestion.source` is
  `known` (a conversion or density the household has) or `ai` (one the model proposed in this
  preview). No question is asked for a line changed by hand, a line answered "apart" before or
  a removed line.
- `skipped_staples`: the selected-but-for-being-a-staple lines.
- `learned` is what the model proposed and the server accepted (see "The model at add time"),
  now or in an earlier preview. It is empty when the model was not asked or did not know.
- `suggesting` is true when a call to the model that may still add aisles or suggestions to
  this preview is running. Ask for the preview again a little later to get them. It is false
  in every other case, and always in the fresh preview of a 409.
- `skip_staples_default` is the household's "skip staples" setting (`skip_staples` of `GET
  /api/shopping/staples`), whatever the request's `skip_staples` says.
- The token covers neither `suggesting` nor `skip_staples_default`.

The commit sends the same `AddRequest` again with:

- `preview_token`: from the preview. It is good for 15 minutes.
- `learned`: the preview's `learned`, as it came.
- `answers`: `{"q1": {"use": "suggestion"}}`, `{"q1": {"use": "apart"}}` or `{"q1": {"use":
  "text", "text": "3 onions"}}`, as for an item's answer: a suggestion is taken (and its
  conversion or density confirmed for later), `apart` is remembered on the line, a text becomes
  the line's `override_text`. A question without an answer keeps the amounts apart and stays on
  the line. An answer to a question the preview did not ask is 400.
- `exclude`: line ids to leave out; `include`: line ids to add although they are not selected
  (an optional ingredient, a staple, a line whose food's line was removed). An id the preview
  does not have is 400. At most 1000 ids each.

The commit stores each recipe's entry with its factor, and each line's source with the recipe's
amount unscaled. It adds the skipped staples to `skipped_staples`, puts the staples marked running
low on the default list as every write to it does, stores the aisles the rules or the model gave as learned (source `rule` or
`ai`), and stores the model's conversions with source `ai` (offered as a suggestion next time,
never applied without asking). A line not added because its food's line was removed is answered
in `skipped`.

**The token.** `sp1.<expires>.<mac>`: an HMAC-SHA256, keyed with the server's session secret,
over the expiry and a digest of everything the preview was computed from: the list's id (not
its revision), the request (recipes, scales, expand, `skip_staples`), each
recipe's id and revision, the entries a raise would rescale, the staples and the skip setting,
`learned`, and the id, revision and removed state of every line the preview touches. The
server keeps nothing. At commit it computes the plan again; a token past its expiry answers 409
`preview_expired` with `reason: "expired"`, a digest that differs (anything above changed, or
the token or `learned` was altered) with `reason: "changed"`. Both carry `preview`, a fresh
preview of the same request, in the error object. A tick does not spoil a token: the commit
puts the amount on an extra line. A line of another food does not either.

**The model at add time.** With `[ai.features] shopping` on and a model configured, a preview
asks the model about what the rules do not know: the aisle of each food that would make a new
line and has no learned aisle and no rule, and a conversion for each `conversion` question
without a suggestion. The server remembers the answers in memory (not in the database) until it
restarts: an aisle per store and food, a conversion per food and units, for 24 hours, and "the
model did not know" for one hour. A preview takes what is remembered and asks only about the
rest, so the same question is not asked twice. It waits for the model 2 seconds at most; a
slower answer is remembered when it comes (the call may take 30 seconds), and the preview says
`suggesting: true` meanwhile. Only one call runs at a time; a preview that finds one running does
not wait for it. After a call that failed (no answer, an error, or too slow) the model is not
asked for 60 seconds. An aisle counts only when it names an aisle of the list's store; a
conversion only when it is positive and uses the question's units. When the feature is off, the
model is busy or slow, or its answer is not usable, the preview goes on with the rules and
reports no error. The commit checks `learned` the same way and never calls the model or uses
what the server remembers, so a token stays good when a later preview knows more. The caller
needs `shopping_write`, not `ai`.

### From the meal plan

The same two endpoints build a list from the meal plan ([MEAL_PLAN.md](MEAL_PLAN.md), section
5, and 14.5 for the shelf and ticked meals) when the body has `plan` in place of `recipes`:

```json
{"plan": {"from": "2026-12-21", "to": "2026-12-27", "restore": ["<entry id>"], "shelf": true},
 "skip_staples": true}
```

- `plan` and `recipes` exclude each other; exactly one is sent. `from` and `to` are dates
  (`YYYY-MM-DD`), both included, at most 31 days. `restore` names declined entries to add
  again (at most 1000; an id that is not declined is ignored). `shelf: true` builds the meals
  on the shelf too, after the days; left out or `false`, the shelf is not looked at.
- The days (and the shelf, when it is built) may hold at most 60 recipe entries that are not
  ticked as cooked. Leftovers, notes and ticked meals count for nothing.
- Over a limit the answer is 400 `bad_request` with `reason: "too_many_days"` and `days`, or
  `reason: "too_many_recipes"`, `recipes` and `shelf` (whether the shelf was counted), and
  `limit`. A day that is not a date, `to`
  before `from`, or both `plan` and `recipes` are 400 too.
- Access: `shopping_write` as always, and also `meal_plan_read` (403 as the gate answers it:
  `forbidden`, `unauthorized` or `switched_off`). The plan's switch must be on (403
  `feature_off` with `feature: "meal_plan"`). Both are checked before anything is read or
  written; a body without `plan` is answered as before whatever they say.
- There is one way to build, called Update: a first build is an Update of a list that holds
  nothing of the days. The commit sends the same body with `preview_token`, `learned`,
  `answers`, `exclude` and `include`, as for recipes.

What is counted: every recipe entry of the days that is not removed, with its servings and
factor, in the order day, place in the day, time added, id; with `shelf`, then every recipe
entry of the shelf, by its place there, time added and id. A meal ticked as cooked (`done_at`)
is never added nor rescaled. Each entry is a recipe of its own on
the list (as `if_present: "again"`), also when the same recipe is on the list from another day
or by hand: nothing is raised and nothing is asked about it. References to other recipes are not
expanded.

A recipe on the list *belongs* to the entry it was built from (`plan_entry_id`, one per entry
and list). What Update does with each entry, as the preview's `plan.entries` names it:

| `action` | `why` | When | What the commit does |
|---|---|---|---|
| `add` | null | the entry has no recipe on the list | adds it, with `plan_entry_id`, `plan_day` and the factor the plan asks for |
| `keep` | null | its recipe is on the list, the plan's factor unchanged since the last build | nothing; `plan_day` follows the entry's day |
| `rescale` | null | its recipe is on the list, the plan's factor changed | the recipe on the list changes by the difference (its factor plus the plan's new factor minus the plan's last one, kept between 0.05 and 20), so a raise or "Change servings" made on the list stays; `plan_day` follows |
| `declined` | `removed` or `emptied` | its recipe left this list (removed by a person; or bought and cleared, or its last line deleted, here or in the linked app) and the entry is not in `restore` | nothing |
| `skipped` | `deleted` | no recipe on the list and its recipe is no longer in the collection | nothing |
| `skipped` | `bad_factor` | the entry's stored factor is not a number from 0.05 to 20 (an entry from an older import) | nothing: none of it is added, rescaled or removed |
| `remove` | `moved` | a recipe on the list with `plan_day` in the days, whose entry is now on a day outside them, nothing of it ticked | takes it off as `DELETE .../recipes/{list_recipe}` does (not declined) |
| `keep` | `partly_bought` | the same, but a line of it is ticked | nothing to its lines; `plan_day` follows the entry's new day |
| `remove` | `not_planned` | a recipe on the list with `plan_day` in the days, whose entry was removed from the plan | takes it off as above |
| `skipped` | `cooked` | the entry is ticked as cooked and has no recipe on the list | nothing |
| `keep` | `cooked` | the entry is ticked as cooked and its recipe is on the list | nothing: lines and amounts stay, also when the plan's servings changed. Only a person takes it off |

With `shelf`, a recipe on the list without a `plan_day` (built from the shelf) counts as one
"in the days" in the last three `remove` and `keep` rows: whose entry is gone, or now on a day
outside the days, comes off (or stays, partly bought). Without `shelf` such a recipe is never
touched, unless its entry is now on one of the days: then it is found by its entry and kept,
and `plan_day` becomes that day. A recipe of the days whose entry went to the shelf is kept
with `shelf` (its `plan_day` is cleared) and is `remove` `moved` without it. A ticked entry that
was removed from the plan or moved out of what is built is treated as an unticked one; a tick
taken off makes the entry wanted again (one taken off the list by hand meanwhile stays
`declined`).

A recipe whose entry moved into the days from another week is found by its entry and kept, so
it is never on the list twice. Recipes that did not come from the plan, lines added by hand
and plan recipes of other days are never touched. A recipe on the list whose recipe was deleted
from the collection is kept (and can still be rescaled); one that was edited is kept, with
`recipe_changed` on the preview row and on the list, as for any recipe on a list.

The net change is computed and written once: the sources of the recipes that leave go, the
factors of the rescaled ones change, the sources of the new ones are added, and every touched
line is settled once, by the rules of rescale and remove above (a ticked line stays bought, a
removed line stays removed). A line that loses one recipe and gains another stays the same
line, with its aisle, note and place. One transaction, one new list revision, one outbox row
of kind `plan_applied`. An Update that changes nothing writes nothing (no revision, no outbox
row) and answers the list as it is with the newest `change`; an Update with nothing to add is
valid.

**The preview** is the `Preview` of an add of the recipes with `action: "add"`, in the order of
the entries: `recipes[i].index` is their place, line ids are `r<i>-l<n>`, and `exclude`,
`include`, `questions` and `answers` work as for recipes. It is computed on the list as it will
be after the removals and rescales, so a line that an arriving recipe joins shows the whole
change in `before_text` and `after_text`. It also has `plan`:

```json
"plan": {"from": "2026-12-21", "to": "2026-12-27",
  "entries": [
    {"entry": "…", "day": "2026-12-21", "recipe": "…", "title": "Butter Chicken",
     "servings": 4, "factor": 1, "action": "add", "why": null, "index": 0,
     "list_recipe_id": null, "recipe_deleted": false, "recipe_changed": false,
     "also_by_hand": false}],
  "removes": [{"item": "…", "name": "cream", "before": "200 ml cream", "after": null}]}
```

- `entries`: the recipe entries of the days in order, then those of the shelf when it is built,
  then the recipes on the list whose entry left the days (`remove`, or `keep` with
  `partly_bought`). `entry` is the plan entry's id (the id `restore` takes), `day` its day now
  (null when it is on the shelf or was removed from the plan), `recipe` the
  recipe's id, `servings` and `factor` what the plan asks for (for a recipe whose entry left
  the days: what the list holds). `index` is set for `add`: the recipe's place in `recipes`.
  `list_recipe_id` names the recipe on the list for `keep`, `rescale` and `remove`.
  `recipe_deleted`: the recipe is no longer in the collection. `also_by_hand`: the same recipe
  is on the list as one added by hand (it is not absorbed: the plan adds its own).
- `removes`: the lines that the removals and rescales change and that no arriving line joins:
  `before` and `after` are the line's text, `after` null when the line goes. A line that grows
  (a rescale up) is in it too. A ticked line is not changed; its extra line is, and when a new
  extra line would be made, the row names the ticked line with `after` "<line> + <extra>".

The token covers what it covers for recipes, plus the `plan` of the request (`shelf` included),
the recipe entries of the days and the shelf (id, revision, day or none, recipe, factor,
ticked or not) and whether each recipe is in the collection,
the recipes on the list the build looks at (id, `plan_day`, the plan's last factor, factor,
whether a line is ticked), the declined entries, and every line the removals and rescales touch
(id, revision, removed or not). A change to any of them between preview and commit answers 409
`preview_expired` with a fresh preview, as for recipes.

The commit answers `{"detail": ListDetail, "added": [ListRecipe ids], "raised": [],
"removed": [ListRecipe ids, sub-recipes included], "rescaled": [ListRecipe ids], "skipped":
[{"line_id", "item_id", "reason": "removed"}], "change"}`. An entry in `restore` that is added
is no longer declined.

**After a tick.** `PATCH /api/meal-plan/entries/{id}` with `done: true` (the meal is cooked)
answers, besides `entry` and `change`, `on_lists`: the lists (not archived, the default first,
then by name) on which the recipe built from that entry still has lines to buy:

```json
"on_lists": [{"list": "…", "name": "Groceries", "recipe": "<ListRecipe id>", "revision": 12, "open_lines": 5}]
```

`open_lines` counts the lines that are neither ticked nor removed and have a source of that
recipe or its sub-recipes; a list whose lines of it are all bought is left out (the recipe stays
on it until the cart is cleared). It is empty with shopping lists switched off, for a caller
without `shopping_write`, and for an entry that is on no list; a `PATCH` without `done: true`
has no `on_lists`. To take the recipe off, the page sends `DELETE
.../lists/{list}/recipes/{recipe}?expected_revision={revision}` (remove a recipe, above), which
also declines the entry. Leaving it there needs nothing: Update keeps a ticked meal's recipe as
it is (`keep`, `cooked`).

## Staples, aisles and household settings

| Method and path | Body | Answer |
|---|---|---|
| `GET /api/shopping/staples` | | `{"skip_staples": bool, "staples": [{"food_key", "name", "synonyms": [], "running_low": bool}], "suggestions": [{"food_key", "name", "recipes": n}]}` |
| `PUT /api/shopping/staples/{name}` | `{"synonyms": [], "running_low": bool}` (both optional) | the staple; creates it when it is not one |
| `DELETE /api/shopping/staples/{name}` | | `{"deleted": food_key}` |
| `POST /api/shopping/staples/dismiss` | `{"name"}` | `{"dismissed": food_key}`: the suggestion is not offered again |
| `PUT /api/shopping/settings` | `{"skip_staples": bool}` | `{"skip_staples": bool}` |
| `GET /api/shopping/aisles` | | `{"stores": [{"id", "name"}], "aisles": [{"id", "store_id", "name", "position"}]}`. The first store and the default aisles are created on the first call |
| `PUT /api/shopping/aisles` | `{"store_id", "aisles": [{"id", "name"}]}`: the aisles of the store in their new order; an entry without `id` is new, an aisle left out is removed and its items go to Other. Other cannot be removed | the answer of `GET` |
| `PATCH /api/shopping/stores/{store}` | `{"name"}` | the answer of `GET /api/shopping/aisles`. 404 for an unknown store; 400 for an empty name or the name of another store (case is ignored) |
| `DELETE /api/shopping/stores/{store}` | | the answer of `GET /api/shopping/aisles`. The store and its aisles go; lines that were in those aisles lose their aisle. 400 when it is the last store, or when a list is sorted by it (a list without a store counts as using the first one); the message names the lists. 404 for an unknown store. No list changes, so `change` stays the same |
| `GET /api/shopping/foods` | | `{"foods": [{"food_key", "name", "aisle", "source"}]}`: every food with a learned aisle, by name. `source` is `user`, `rule` or `ai`; `name` is the staple's name, else the newest line's, else the food key |
| `PUT /api/shopping/foods/{name}/aisle` | `{"aisle": "Produce"}` | `{"food_key", "aisle", "source": "user"}` |

`{name}` is a food name, URL-encoded; the server normalises it to the food key.

## Destinations

A destination is another list app that the server keeps lists in step with. It is set in
`[shopping.destination]` ([SETTINGS.md](SETTINGS.md)) or in Settings. One destination serves the
whole server; each list is mapped to one list there, or not at all. Section 6 of
[SHOPPING_LISTS.md](SHOPPING_LISTS.md) is the design;
[SHOPPING_DESTINATIONS.md](SHOPPING_DESTINATIONS.md) is the administrator's guide to each type.

| `type` | Title | `url` | `user` | The secret | Capabilities |
|---|---|---|---|---|---|
| `webhook` | Webhook | the address the POST goes to | unused | the signing secret | `whole_list` only: send only |
| `home_assistant` | Home Assistant | Home Assistant's address (`http://homeassistant.local:8123`) | unused | a long-lived access token | `two_way`, `lists`, `description`, `push_changes` |
| `caldav` | CalDAV tasks | the server, a principal, a calendar home or one task list | the account | the password or an app password | `two_way`, `lists`, `create_lists`, `categories`, `description` |

The work is done by `simmer serve` in the background. A list write only adds its outbox row, so
a slow or unreachable destination never delays a tick. Writes made by `simmer mcp-stdio` reach
the destination the same way, through the outbox.

| Method and path | Group | Body | Answer |
|---|---|---|---|
| `GET /api/shopping/destination` | `admin` | | `{"type", "title", "configured", "problem", "capabilities", "direction", "secret": {"set", "fixed"}, "status", "types": [{"name", "title"}], "lists": [{"list_id", "name", "remote_list", "remote_name", "status", "last_push_at", "last_pull_at", "last_error", "retry_at"}]}` |
| `POST /api/shopping/destination/test` | `admin` | optional: any of `{"type", "url", "user", "secret", "tls_ca"}` over the saved settings | `{"ok": true, "product", "version", "found": [], "capabilities"}` or `{"ok": false, "error", "kind"}` |
| `GET /api/shopping/destination/lists` | `admin` | | `{"lists": [{"id", "name", "writable", "mapped_to"}], "capabilities"}` |
| `PUT /api/shopping/lists/{list}/destination` | `admin` | `{"remote_list"}`, or `{"create": true, "name"}` | the list's `destination` object |
| `DELETE /api/shopping/lists/{list}/destination` | `admin` | | `{"unmapped", "list_id", "links_dropped"}` |
| `POST /api/shopping/lists/{list}/sync?wait=N` | `shopping_write` | | `{"done", "destination"}` |

- **The secret** never appears in an answer, a log line or an error. `secret.set` says whether
  there is one; `secret.fixed` says that a variable gives it, so Settings cannot change it.
- **Testing** uses the saved secret only when the type, address and user are the saved ones,
  so a test cannot send the secret to another address. A test with a new address needs the
  secret in the body; it is used for that test only and never stored. An unknown type is 400.
- **`problem`** says why the settings cannot make a destination (an unknown type, no address);
  `configured` is then false.
- **`status`**, of the destination and of each list: `none` (Simmer only), `ok`, `pending`
  (changes not sent yet, or a sync asked for), `error` (`last_error` says why and `retry_at`
  when the server tries again: after 5 seconds, then twice as long each time, up to 15
  minutes).
- **`capabilities`**: `{"two_way", "lists", "create_lists", "categories", "description",
  "push_changes", "whole_list"}`. A destination that is not `two_way` is always `send_only`,
  whatever `direction` says.
- **Mapping.** `remote_list` is an id from `GET /api/shopping/destination/lists`; it must be
  writable. `create` makes a list there (where the type can). A list and a list there are
  mapped once at most: 409 `conflict` otherwise. A webhook has no lists: a `PUT` with `{}`
  switches it on for the list. With `new_lists = create` a list made in Simmer is mapped by
  the server, to a new list of the same name there.
- **Unmapping** drops the links. The items there stay as they are. Changing the type, the
  address or the user drops every mapping and link the same way.
- **Sync now** asks the server to push and pull the list at once, without waiting for a retry
  time, and waits up to `wait` seconds (0 to 20, default 10) for it. `done` is false when the
  time ran out; the work goes on anyway. 400 when the list has no destination.

None of these is an MCP tool. MCP shows the sync status in the `destination` object of a list.

### What goes there and what comes back

An item there carries the line's text (with `Aisle: ` in front when `aisle_in_title` is on and
the destination has no categories), and, when `recipes_in_description` is on, a description
with the note and the recipes it is for. Simmer changes and deletes only the items it made.
Items that were in a list there before it was mapped are taken once as hand-added lines
(two-way only) and never deleted.

| Change there | `two_way` | `send_and_ticks` | `send_only` |
|---|---|---|---|
| Ticked or unticked | taken | taken | put back |
| Text changed, the line unchanged here | taken (`override_text`; another food sets `changed_remote`) | put back | put back |
| Text changed, the line changed here too | Simmer's text goes back; the text from there is kept in the line's history | put back | put back |
| Deleted | the line is removed | made again | made again |
| New item | a new line (not when it is ticked already) | left alone | left alone |

"Put back" happens when the destination is next read (every `poll_interval_secs`, at once on a
watch event or a sync request). A text that differs only in case or spaces is no change. A
change taken from there is written with origin `remote` and by `sync:<type>` in the line's
history and in the outbox, and is not sent back.

Clearing the cart deletes the items Simmer made there. With `keep_ticked_for_a_day`, a ticked
item is deleted there a day after it was ticked; the line stays ticked in Simmer.

### Home Assistant

A list is mapped to a to-do list entity (`todo.*`); `GET /api/shopping/destination/lists` gives
every one, by entity id, with `writable` true when the entity can add, change and delete items.
Simmer cannot make a list there (`create` is 400): add a Local To-do list in Home Assistant
first. An item there is the to-do item: the title is its summary, ticked is `completed`, the
description goes only to entities that take one (a Shopping list entity does not). There are
no categories, so the aisle can only go in the title (`aisle_in_title`). Simmer reads the items
with the action `todo.get_items` and writes them with `todo.add_item`, `todo.update_item` and
`todo.remove_item`, always naming an item by its uid; a WebSocket subscription to each mapped
list makes the server read that list within a second of a change there, and the polling
interval is only the fallback. A wrong token is `refused`; Home Assistant's message for a
failed action is kept in `last_error`, never the token.

### The webhook

A webhook gets an HTTP `POST` with the whole list each time the list changes. It is signed:
`X-Simmer-Signature` is the hex HMAC-SHA256 of the exact body bytes, keyed with the secret, and
`X-Hub-Signature-256` is the same value as `sha256=<hex>`. `X-Simmer-Event` names the event and
`X-Simmer-Delivery` is a new id for every request. Without a secret nothing is sent, and the
list's `last_error` says so. A redirect is not followed. The server waits 10 seconds for an
answer; any 2xx is success, anything else is retried as above.

```json
{"event": "list_changed",
 "list": {"id": "…", "name": "Groceries", "revision": 7, "…": "the List object"},
 "items": ["the Item objects of the list, open and ticked"],
 "recipes": ["the recipes on the list"],
 "revision": 7, "change": 412,
 "changed_item_ids": ["…"], "removed_item_ids": ["…"],
 "sent_at": "2026-01-01T12:00:00Z"}
```

The test sends `{"event": "test", "sent_at": "…"}` with the same headers.

### CalDAV

A task list (a calendar collection that takes `VTODO`s) on the household's own CalDAV server:
Nextcloud, Radicale, Baïkal. Simmer is a client of that server; phones show the list through
it. iCloud cannot be one. The administrator's guide, with the address to enter for each server,
is [SHOPPING_DESTINATIONS.md](SHOPPING_DESTINATIONS.md), "CalDAV".

- **Settings**: `url` (the server, a principal, the calendar home or one list), `user`, and the
  password or an app password as the secret, sent as HTTP Basic. A user without a password, or
  a password without a user, is a `settings` error. The test warns when the address is `http`.
- **Capabilities**: `two_way`, `lists`, `create_lists`, `categories` (the aisle as
  `CATEGORIES`) and `description`. Not `push_changes`: changes made there are found every
  `poll_interval_secs`.
- **Lists**: the calendars of the user's calendar home that accept `VTODO`; `writable` from the
  user's privileges. A list's `id` is the collection's full address; an item's id is its path.
  `create` makes a new task list with `MKCALENDAR`.
- **Reading**: with the collection's sync token (RFC 6578) when it has one, else by its ctag;
  a token the server forgot reads the list in full again.
- **Writing**: a new item is a new resource `<uid>.ics`; a change rewrites only the title,
  completion, description and category of the task and keeps every other property (alarms,
  due date, priority, sort order); every write and delete carries `If-Match`, and a task changed
  there meanwhile is read again before Simmer writes.
- **Errors**: 401 and 403 are `refused` (a server that only offers Digest sign-in says so);
  no answer is `unreachable`; other statuses are `remote`, with the status and a short excerpt
  of the answer. A redirect to another server is refused and named.
