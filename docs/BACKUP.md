# Export backup and Import

Two actions cover backup, restore, moving to another machine, changing the database type and
merging somebody else's recipes into a collection:

- **Export backup** writes one archive with everything that makes up the collection.
- **Import** takes such an archive, loose recipe files, a git repository, a folder on the
  server or a list of recipe page addresses, shows what would happen, and merges them into the
  collection in one commit.

Restoring the recipes after a lost disk is: install, set up, Import.

What a backup does not hold: the change history (a git remote keeps that), the settings file,
tokens, keys and service passwords, and the link of a shopping list to another list app. The
accounts are in it only when an administrator exports with them. The shopping lists and the meal
plan are in it when the person exporting may see them. For a backup that restores
an installation exactly, history, settings and secrets included, see
[INSTALL.md](INSTALL.md#4-backing-up-and-restoring).

## The archive

A `.zip` file (format `simmer-backup`, version 2, 3 when it holds anything of the meal plan, or 4
when the plan has a meal on the shelf or a ticked meal; see [Versions](#versions)):

```
simmer-backup.json            the manifest
recipes/                      the recipe part: the repository's files as they are
  <path>.cook                   every recipe file, at its repository path
  images/<hh>/<sha256>.<ext>    every picture a recipe uses, and its thumbnails (docs/IMAGES.md)
  recipe-taxonomy.json          the tag and category definitions and tag groups (docs/TAXONOMY.md)
accounts/user-state.json      only when an administrator asked for it
shopping/user-state.json      the shopping lists, when there are any and the exporter may see them
meal-plan/user-state.json     the meal plan, when it has entries and the exporter may see it
```

"Every picture a recipe uses" means every role: the main picture, the gallery, step pictures and
the original pictures (`source_images`, the photographed recipe card or page a picture draft was
read from).

Unpacked, `recipes/` is a usable folder of Cooklang files: nothing in it is specific to Simmer
except the optional `id` line in a recipe's front matter and the definitions file.

The manifest:

```json
{
  "format": "simmer-backup",
  "version": 2,
  "created_at": "2026-12-07T18:04:11Z",
  "simmer_version": "0.1.0",
  "recipes_subdir": "",
  "counts": { "recipes": 212, "pictures": 340, "definitions": 1 },
  "accounts": false,
  "shopping": true
}
```

`counts.pictures` counts files (thumbnails included). `accounts` and `shopping` say whether
those parts are in the archive. `meal_plan: true` says that the meal plan part is; it is left out
when there is none, so that the manifest of an archive without a plan is the manifest of version 2.
`recipes_subdir` is information only.

The recipe part is read from the repository at the commit the index is at. Picture files no
recipe references are left out, as are files that are not recipes. Recipe files are deflated;
pictures are stored as they are.

`accounts/user-state.json` is the accounts of what `simmer export-user-state` prints
(docs/OPERATIONS.md): accounts, with password hashes and never a password, and no shopping lists.
On the web, only an administrator can export accounts, even with `access.admin = "user"`.
Turning off `read` or `admin` disables that export. On the command line, the operator can
include accounts with `simmer export-backup FILE --with-accounts` regardless of the web
access groups. Treat an archive with this part as private.

`shopping/user-state.json` is the shopping lists of what `simmer export-user-state` prints, and no
accounts. See [The shopping part](#the-shopping-part).

`meal-plan/user-state.json` is the meal plan of what `simmer export-user-state` prints, and
nothing else. See [The meal plan part](#the-meal-plan-part).

The density cache of weight conversion (the AI model's and administrators' answers about
ingredients the built-in table does not know, [MCP.md](MCP.md#weights)) is not in the archive:
the model's answers come back with the next lookup.

### Versions

Two formats have version numbers of their own: the archive (`version` of the manifest) and the
user-state document inside its parts (`version` of `recipe-server-user-state`, also what
`simmer export-user-state` prints).

| Version | Added |
|---|---|
| archive 1 | the recipe part and the accounts part |
| archive 2, document 4 | the shopping part (`shopping`) |
| archive 3, document 5 | the meal plan part (`meal_plan`); in the shopping part, the day and factor a recipe was built with from the plan, and the plan entries a list declined |
| archive 4, document 6 | meals on the shelf (`day` is `null`) and the tick of a cooked meal (`done_at`) |

The newer numbers are written only when the file holds something of the meal plan: the plan
part, a recipe on a list with a `plan_day` or `plan_factor`, or a declined entry. A file without
them is written with the older numbers and without those keys, exactly as the release before
the meal plan wrote it, so a household that never used the plan keeps backups that the release
before reads. In the same way, a plan without a shelf meal and without a tick is written as
archive 3 and document 5, without `done_at`, as the release before the shelf wrote it.

A reader refuses an archive or a document whose `version` is newer than it knows, so a backup
that does hold a plan cannot be restored into a release before the meal plan. An older archive
still imports: version 1 has no shopping part and no `shopping` in the manifest, and the lists
stay as they are; versions 1 and 2 have no plan part, and the plan stays as it is. An older
document is read as before: in a document older than version 5, `meal_plan`, `plan_day`,
`plan_factor` and `plan_declined` are not read, so the plan, and the day and factor of a recipe
on a list, stay as they are. In a document older than version 6, `done_at` is not read and every
entry needs a day; an entry of such a file that replaces a ticked entry takes the tick away.

## The shopping part

Shopping lists are not in the recipes repository and cannot be rebuilt from it, so the archive
carries them as a part of their own.

**What is in it**: the lists (archived ones too), every line with every column (removed and
ticked lines included), where each line's amount came from, the recipes on each list, the
staples, the stores and their aisles, the aisle learned for each food, the conversions (cloves
to grams and the like), the AI densities a person accepted, the household settings (with the
marks "keep apart" and "staples skipped" of single lines) and the history of the lines.

**What is left out**, because it belongs to one installation: the link of a list to another list
app (the destination, the remote ids of the lines and how far the sync got), its secrets (which
are in the settings, not in the database), the record of list writes kept for retries, and the
queue of changes that `simmer serve` reads (the outbox).

**When it is written**: an export of the whole collection has it whenever there is any shopping
list state (the store, aisles, list and staples that the first use of shopping lists makes count
too), as long as the person exporting may see the lists (`shopping_read`, or an administrator).
There is no checkbox: like the definitions file it is part of the collection, and it holds no
password hashes. `simmer export-backup` always writes it when there is state. An export of
chosen recipes never has it. Shopping lists that are switched off (`[shopping] enabled = false`)
are still exported: they are kept while the feature is off.

**The document** is the same as `simmer export-user-state` prints, with `shopping` and without
`accounts` (format `recipe-server-user-state`, version 4, or 5 with plan values):

```json
{
  "format": "recipe-server-user-state", "version": 4, "exported_at": "2026-12-07T18:04:11.000000+00:00",
  "shopping": {
    "stores": [], "aisles": [], "lists": [], "list_recipes": [], "items": [], "item_sources": [],
    "staples": [], "food_aisles": [], "food_conversions": [], "densities_confirmed": [],
    "settings": [], "item_history": []
  }
}
```

Each array holds the rows of one table, with the table's column names as keys
(docs/SHOPPING_LISTS.md, section 4.1, and `migrations/0017_shopping.sql`): ids as strings, times
as RFC 3339 in UTC, days as `YYYY-MM-DD`, booleans as `true` and `false`, a staple's synonyms as
an array, an empty column as `null`. Rows are in the order of their key.

What a list built from the meal plan adds (version 5, [MEAL_PLAN.md](MEAL_PLAN.md), sections 3
and 5; `migrations/0020_meal_plan.sql`):

- each row of `list_recipes` has `plan_day` (the day of its plan entry when the list was last
  built, a day) and `plan_factor` (the factor the plan asked for then), both `null` for a recipe
  that did not come from the plan. A recipe built from a meal on the shelf has a `plan_entry_id`
  and a `plan_factor` and no `plan_day`; such a row is version 5 and does not make the file
  version 6;
- `plan_declined` holds the plan entries a list leaves off until a person adds them again:
  `{"list_id", "plan_entry_id", "why", "at"}`, `why` being `removed` (taken off the list by hand)
  or `emptied` (it left by itself after the shopping), keyed by list and entry.

Both are optional when a file is read: a version 5 file whose rows have no `plan_day` or
`plan_factor` empties them, like any other column the file leaves out.

### Importing the shopping part

- **Who**: whoever may import a backup (`add`) takes in the shopping part too if they may also
  change the shopping lists (`shopping_write`, or an administrator). It is not a choice: it is
  taken when the import is applied. Without that right it is skipped, and the report says
  `shopping.status: "not_allowed"`. `simmer import` always takes it. Shopping lists that are
  switched off do not stop it.
- **All or nothing**: the whole part is checked first; then its rows (and the accounts, when they
  are taken in the same import) are written in one transaction, after the recipes are committed.
  If it fails, the report says `shopping.status: "failed"` with the reason, nothing of the lists
  changed, and the recipes stay imported.
- **Merged by key**: a row of the file replaces the stored row of the same key: a list, line,
  source, recipe entry, store, aisle or history entry by its id; a staple, learned aisle or
  accepted density by its food; a conversion by food and units; a setting by its name. Rows the
  file does not have are left alone. So for a list that exists on both sides, the file's name and
  settings win, the file's lines replace the stored lines of the same id, and lines only the
  server has stay on the list. A restore into an empty database gives the rows that were
  exported, the lists with a raised revision (below).
- **One default list**: when the server has a default list, it stays the default. A different
  default list in the file comes in as an ordinary list, and the report names the default that
  was kept (`default_list_kept`). With no default list on the server, the file's becomes it.
- **Aisles**: an aisle of the file with the name (case aside) of another aisle the same store has
  already is not added; the file's lines in it go to the stored aisle (`aisles_merged`). After
  the import the aisles of every store the file touched are numbered again in their order, so no
  two share a place (`aisle_orders_renumbered`).
- **Missing parents**: a row whose parent is neither in the file nor on the server is skipped and
  counted, never an error (`skipped`, and per table under `tables`): an aisle without its store,
  a line, recipe entry or declined plan entry without its list, a source without its line, a setting for a line that
  is not there. A reference that may be empty is emptied instead (`references_cleared`): a
  list's store, a line's aisle, the line a ticked line's extra amount belongs to. The store, aisles and default list that a server makes on the
  first use of shopping lists have ids of their own, so a restore into a server that has used
  shopping lists already brings the file's store beside the server's (the server's default list
  stays the default). Restore into a server that has not used them yet to get exactly the
  backup.
- **Recipes**: a recipe on a list is named by its id and title. When the recipe is not in the
  collection (not imported, or kept out), the list keeps showing the stored title.
- **Open pages**: every list the import touched gets a new revision (above the server's and the
  file's) and a change of kind `imported`, so open pages read it again and a connected list app
  is synced.

The report of the import has a `shopping` object like `accounts`:

```json
"shopping": {
  "present": true, "status": "imported", "error": null,
  "report": {
    "tables": { "lists": { "in_file": 2, "inserted": 1, "replaced": 1, "skipped": 0 }, "...": {} },
    "skipped": 0, "references_cleared": 0, "aisles_merged": 0, "aisle_orders_renumbered": 0,
    "default_list_kept": null, "lists_touched": 2
  }
}
```

`shopping.status` is `absent`, `not_allowed` (present; needs `shopping_write` or an
administrator; skipped), `available` (present; taken when the import is applied: what a preview
says), `imported` or `failed`. `can.shopping` says whether this visitor's import takes it.

## The meal plan part

The meal plan ([MEAL_PLAN.md](MEAL_PLAN.md)) is kept by the server, not in the recipes
repository, so the archive carries it as a part of its own, `meal-plan/user-state.json`.

**What is in it**: every entry of the plan, past days included: recipes with their servings and
factor, leftovers with the entry they reuse, and notes, each with every column (its id, day,
place in the day, the recipe's id and stored title, who added it and when, its revision, and
when it was ticked as cooked). The meals on the shelf are in it too, with `day` set to `null`.

**What is left out**: entries a person removed (they are kept a day for Undo, then deleted), and
the plan's change counter, which belongs to one installation, and the address of the calendar
feed, which is a secret of one installation.

**The calendar feed after a restore.** A server restored onto a new database makes a new feed
address the first time someone opens "Calendar feed…" with the feed on. Every calendar that
subscribed to the old address must subscribe again with the new one ([MEAL_PLAN.md](MEAL_PLAN.md)
14.7); the old address answers 404, and printed codes stop working. An import into the server
that still runs keeps its address.

**When it is written**: an export of the whole collection has it when the plan has entries and
the person exporting may see the plan (`meal_plan_read`, or an administrator). There is no
checkbox. `simmer export-backup` always writes it when there are entries. An export of chosen
recipes never has it. A plan that is switched off (`[meal_plan] enabled = false`) is still
exported: it is kept while the feature is off.

**The document** is the same as `simmer export-user-state` prints, with `meal_plan` and nothing
else (version 5, or 6 with a shelf meal or a tick; version 6 adds `"done_at"` to every row, a
time or `null`):

```json
{
  "format": "recipe-server-user-state", "version": 5, "exported_at": "2026-12-20T18:04:11.000000+00:00",
  "meal_plan": {
    "entries": [
      { "id": "7d00...", "day": "2026-12-21", "position": 1.0, "kind": "recipe",
        "recipe_id": "2222...", "recipe_title": "Leek soup", "servings": 6.0, "base_servings": 4.0,
        "scale_factor": 1.5, "leftover_of": null, "meal": null, "note": "",
        "added_by": "alice", "added_at": "...", "updated_at": "...", "revision": 3 }
    ]
  }
}
```

The rows are those of `meal_plan_entry` (`migrations/0020_meal_plan.sql`) without `removed_at`,
in the order of their id, in the form of the shopping part. `kind` is `recipe`, `leftover` or
`note`; `meal` is `breakfast`, `lunch`, `dinner`, `other` or `null` (nothing sets it yet). When
a file is read, `recipe_id`, `recipe_title` and `note` may be left out (empty), as may
`position` (0), `scale_factor` (1), `revision` (1) and the times (now).

### Importing the meal plan part

- **Who**: whoever may import a backup (`add`) takes in the plan part too if they may also change
  the plan (`meal_plan_write`, or an administrator). It is not a choice. Without that right it is
  skipped, and the report says `meal_plan.status: "not_allowed"`. `simmer import` always takes
  it. A plan that is switched off does not stop it.
- **All or nothing**: the part is checked first; then its entries, the shopping lists and the
  accounts taken in the same import are written in one transaction, after the recipes are
  committed. If it fails, the report says `meal_plan.status: "failed"` with the reason, nothing of
  the plan or the lists changed, and the recipes stay imported.
- **Checks**: the part meets the rules of the web API ([MEAL_PLAN.md](MEAL_PLAN.md) section 8):
  at most 40 entries on one day and 40 on the shelf, only recipes on the shelf, a tick only on a
recipe or leftovers that have a day, days from 1900-01-01 to 9999-12-31, factors 0.05 to
  20, servings above 0, notes of at most 500 characters, leftovers never before a meal that is not
  removed, and no day and no shelf over 40 after the merge. One row that fails refuses the whole plan part
  with a message naming that row (`meal_plan.entries[N]`): the report says `meal_plan.status:
  "failed"` (already in the preview for the checks of the file), the plan is not changed, and the
  recipes, accounts and shopping lists of the same import are still taken.
- **Large plans and authorship.** Ordinary users may import up to 10,000 entries at once.
  Their imports attribute every entry to them. An administrator or command-line operator can
  restore a larger plan and keeps the original `added_by` names, even with `admin` off.
  The same daily and row checks apply. The archive's plan part is limited to 16 MiB on both
  export and import. For larger plans, use `simmer export-user-state` and
  `simmer import-user-state` on the server. Keep that file private as it includes accounts
  and password hashes.
- **Merged by id**: an entry of the file replaces the stored entry of the same id, and an entry
  the file does not have stays. Ids are kept, because a recipe on a shopping list names the entry
  it came from. An entry a person removed here comes back when the file has it.
- **Leftovers**: `leftover_of` is set after every entry of the file is written, so the meal may
  come anywhere in the file. When the meal is in neither the file nor the database, the link is
  emptied and counted (`references_cleared`); the entry stays, with its stored title.
- **Recipes**: an entry names its recipe by id and keeps the title beside it. When the recipe is
  not in the collection, the entry shows the stored title and says that the recipe was deleted.
- **Open pages**: an entry that replaces a stored one gets a revision above both the stored and
  the file's one, and the import raises the plan's change counter once, so open pages read the
  plan again.

The report has a `meal_plan` object like `shopping`:

```json
"meal_plan": {
  "present": true, "status": "imported", "error": null,
  "report": { "entries": { "in_file": 12, "inserted": 10, "replaced": 2, "skipped": 0 },
              "references_cleared": 0, "change": 41 }
}
```

`change` is the plan's change counter after the import. `meal_plan.status` takes the values of
`shopping.status`, with `meal_plan_write` for `shopping_write`. `can.meal_plan` says whether this
visitor's import takes it.

## Export chosen recipes

On Home, Select, tick the recipes (or Select all: every recipe the search and filters match)
and press Export. The download is an archive in the same format with only those recipes and the
pictures (and thumbnails) they use, original pictures included. It never has the accounts, shopping
or meal plan part, and it leaves out the tag
and category definitions file (`counts.definitions` is 0): the definitions describe the whole
collection, and an import would offer to change the definitions of the collection it goes into.
The recipes keep their tags and categories in their own front matter. The file is named
`simmer-recipes-<date>-<time>.zip`.

It goes back in through Import like any backup; into an empty collection it gives the same
recipes, ids and pictures (a test checks this round trip).

The request is a `POST` with the list in its body, so a long selection is not limited by the
length of an address: `POST /api/backup/export` with `{"recipes": ["<id, slug or path>", ...]}`
(access group `read`), at most 500 references (more is a `400`; a recipe named twice counts
once in the archive). A reference that names no recipe is a `404` naming it; an empty list is a
`400`. The export shares the [limits of the other exports](#limits-of-the-export). Where reading is open to anyone, a request without a login counts against the same limit
per address as other requests without a login that are not plain reads.

The MCP tool `recipes_export` takes the same optional `recipes` list and answers JSON (the
recipes' texts), not an archive (docs/MCP.md).

## Import

Import accepts, as one upload:

- a backup archive;
- a zip of `.cook` files (pictures at `images/...` and a `recipe-taxonomy.json` at the top are
  taken too; this is also what the older "Download all recipes" zip contains);
- one or more `.cook` files;
- the export of another recipe app, or schema.org Recipe JSON files (see "Exports from other
  apps" below).

Every archive must be a standard zip: stored or deflate entries, without a password. An entry
with another compression method (bzip2, LZMA, zstd, deflate64, ...) or an encrypted one is not
read; it is reported as failed with the method's name, and the rest of the archive is read
(a backup whose `simmer-backup.json` is such an entry is refused with `400`). Save such an
archive again as a standard zip and import that.

Instead of an upload, Import can also read a git repository or a folder on the server, or a
list of web addresses (sections below). Everything after that is the same.

### Two steps

1. **Preview.** The upload is read once and kept on the server, in
   `<data directory>/import-staging/<id>/`, under names the server chooses (a name from an
   archive is never used as a file name). The answer lists every recipe and what would happen
   to it. Nothing is changed.
2. **Apply.** The client sends the upload's id, the preview's token and its choices. Everything
   is written in one commit (operation type `import_merge`), pushed, and indexed.

An upload waits `SIMMER_IMPORT_STAGING_TTL_SECS` (an hour) for its apply step and is then deleted; it
stays that long after an apply too, so that a retry with the same `Idempotency-Key` is answered
with the original result. Only the uploader can use an upload. `DELETE` removes it at once.

The preview token covers the upload and what each recipe matched (which recipe of the
collection, at which revision). It does not cover the choices, so one preview is enough however
the user chooses. If the collection changed in a way that matters between preview and apply,
the apply step answers `409 conflict` (`reason: target_set_changed`) and nothing is written.

### Match finding

For each uploaded recipe, strongest first:

| Match | When | What happens |
|---|---|---|
| `identical` | the same `id` and the same text; or no shared id and the same text (ignoring the id line) | skipped, reported as already present |
| `certain` | the same `id` and a different text | the user chooses; default **keep mine** |
| `probable` | no shared id, but the same title, or the same source link with an overlapping title | the user chooses; default **keep both** |
| `new` | anything else | added |

"The same id" uses the identity rules of every other write (`src/identity.rs`): a recipe's
persistent `id`, or for a file that never got one, the id derived from its path. "The same
title" and "the same source link" are the rules of the duplicate warnings
(`src/service/duplicates.rs`, docs/RECIPE_WARNINGS.md): titles compared after tidying, links
compared without scheme, `www.`, tracking parameters and trailing slash. Ingredients are not
compared. Text is compared without regard to CRLF line ends and a missing final line break.

The three choices:

- **keep mine** (`keep_mine`): the collection's recipe stays; the imported one is not taken.
- **use imported** (`use_imported`): the imported text replaces the text of the collection's
  recipe, at its existing path and with its existing id. The replaced version stays in the
  git history.
- **keep both** (`keep_both`): the imported recipe is added as a separate recipe at a free
  path (`name-2.cook`, `name-3.cook`, ...). After a certain match it gets a new id, because
  the two would otherwise share one. After a probable match it keeps its own id when it has
  one that nobody uses, else it gets a new one. When its title is the title of the recipe
  that was kept, " (imported)" is added to it, so the two can be told apart in the list;
  importing the same file again recognises that copy and adds no second one.

A choice is given per recipe (`choices`, by the recipe's `index`) or for all matches of a kind
(`on_certain`, `on_probable`). A per-recipe choice wins.

Other rules:

- A new recipe whose file name is taken by a different recipe is saved under a free name.
- A recipe without an `id` gets a new one, as every recipe created through the application.
  One that brings an id nobody uses keeps it.
- The same recipe text twice in one upload: the second is skipped. Two uploaded files that
  would replace the same recipe: the second fails.
- A file is written as it was uploaded (line ends included), apart from the `id` line.

### Pictures, definitions, accounts

- **Pictures** come along with the recipes that are added or replaced: every picture such a
  recipe references (original pictures included) that is in the upload and not yet in the collection is written in the same
  commit, with its thumbnails; a picture that comes without a thumbnail gets one made by the
  server, which does not count against the import limits ([IMAGES.md](IMAGES.md#thumbnails)). A picture of the upload is refused when its name is not a picture
  path, its content is not that kind of picture, its content does not match the hash in its
  name, or it is larger than `SIMMER_IMAGE_MAX_BYTES` (`SIMMER_IMAGE_THUMB_MAX_BYTES` for a thumbnail). A
  referenced picture that is in neither place is counted as `missing`; the recipe keeps its
  reference.
- **Tag and category definitions** are combined: definitions and tag groups the collection
  does not have are added, and tags are added to a group that exists. Nothing existing is
  removed, renamed or moved. A name that exists in another spelling, and a tag that is in
  another group here, are left as they are and listed under `definitions.conflicts`. Changing
  definitions needs the `modify` group; without it they are left alone and the report says so.
- **Accounts** are imported on the web only when an administrator asks for them in the
  apply step (`"accounts": true`) and `admin` is on. Setting `access.admin = "user"` does
  not give ordinary users this permission. On the command line, the operator can use
  `simmer import FILE --with-accounts` regardless of the web access groups.
  Both follow the rules of `simmer import-user-state`. Each imported account replaces the stored
  account of the same name. Other accounts are kept. The accounts are written in one transaction
  after the recipes are committed. If that fails, the report says `accounts.status: "failed"`
  and the recipes stay imported. When shopping lists are imported too, they share the accounts
  transaction.
- **Shopping lists** in an archive are taken in when the import is applied, if the visitor may
  change them; see [Importing the shopping part](#importing-the-shopping-part).
- **The meal plan** likewise, if the visitor may change it; see
  [Importing the meal plan part](#importing-the-meal-plan-part).

### What is checked

Like any other write:

- **Paths.** An entry with an absolute path, a `..` component, a drive or scheme prefix, an
  empty component or a NUL byte is reported as failed. Symbolic links and encrypted entries
  are reported as failed. A recipe path must also pass the repository's own path check, and
  nothing is written at or below a symbolic link or submodule in the repository.
- **Sizes and counts.** See the limits below. More entries than allowed, more unpacked bytes
  than allowed (an archive bomb), more recipe files or more recipe text than allowed refuse the
  whole upload. The size in an entry's header is never trusted: reading stops at the limit.
- **Content.** A `.cook` file that is not UTF-8 text, is empty, contains a NUL, or has an `id`
  that is not a valid id is reported as failed for that file and does not stop the others.
  Files that are not recipes, pictures or the definitions file are reported as skipped.

### The report

Preview and result have the same shape:

```json
{
  "upload": { "id": "9f2c...", "kind": "backup", "expires_at": "...", "manifest": { } },
  "preview": true,
  "preview_token": "v1.<commit>.<hash>",
  "base_commit": "<commit the preview was computed from>",
  "commit": null, "operation_id": null, "outcome": null,
  "changed": false, "replayed": false, "indexed": false,
  "can": { "use_imported": true, "definitions": true, "accounts": false, "shopping": false, "meal_plan": false },
  "summary": { "added": 3, "replaced": 0, "kept": 1, "skipped": 1, "failed": 0 },
  "items": [
    {
      "index": 1, "name": "bread.cook", "title": "Bread", "id": "2222...",
      "match": "certain", "reasons": ["same_id"],
      "existing": { "path": "bread.cook", "id": "2222...", "title": "Bread", "revision": "<blob sha>" },
      "choices": ["keep_mine", "use_imported", "keep_both"],
      "default_choice": "keep_mine", "choice": "keep_mine",
      "result": "kept", "path": "bread.cook",
      "reason": "the collection's recipe at bread.cook was kept; the imported one was not taken"
    }
  ],
  "pictures": { "added": 2, "present": 0, "missing": 0, "failed": [] },
  "definitions": { "present": true, "changed": true, "added_tags": ["spicy"], "added_categories": [],
                   "added_groups": [], "added_group_members": [], "conflicts": [], "skipped": null },
  "accounts": { "present": false, "status": "absent", "report": null, "error": null },
  "shopping": { "present": false, "status": "absent", "report": null, "error": null },
  "meal_plan": { "present": false, "status": "absent", "report": null, "error": null }
}
```

- `items[].result` is one of `added`, `replaced`, `kept`, `skipped`, `failed`; `summary` counts
  them. `reason` says why for everything that is not a plain `added`.
- `items[].match` is `new`, `identical`, `certain` or `probable`; `null` for an entry that is
  not a readable recipe file (`index` is `null` then too). `reasons`: `same_id`,
  `same_content`, `same_title`, `same_source`.
- `items[].id` is `null` in a preview when the server will draw a new id.
- `items[].converted` is there only for a recipe converted from another app's export:
  `{ "format": "paprika", "entry": "Banana Bread.paprikarecipe", "warnings": ["..."] }`.
  `format` is `paprika`, `mealie`, `tandoor`, `nextcloud-cookbook`, `schema-org` or `web-page`
  (read from a web address); `entry` is the file of the upload it was read from (the address for
  `web-page`); `warnings` says, a sentence each, what was guessed or
  left out. `summary.formats` counts these recipes by format (`{ "paprika": 12 }`); it is left
  out when there are none.
- `can` says what this visitor may choose.
- `accounts.status`: `absent`, `not_allowed` (present; needs an administrator), `available`
  (present, not asked for), `imported`, `failed`.
- `shopping.status`: see [Importing the shopping part](#importing-the-shopping-part).
- `meal_plan.status`: see [Importing the meal plan part](#importing-the-meal-plan-part).

## Exports from other apps

Import also takes the exports of other recipe apps. Each recipe is converted to a `.cook` file
while the upload is read, and from then on it is an uploaded recipe like any other: the
preview, the matches, the three choices, the pictures and the apply step are the ones above.
The files may arrive as an upload, from a git repository or a folder, or with `simmer import
FILE`.

| App | What is read |
|---|---|
| schema.org Recipe JSON | a `.json` file that is a Recipe (`@type` `Recipe`, also in an array of types), an array of them, or an object whose `@graph` holds them; also the JSON-LD export of Tandoor |
| Nextcloud Cookbook | a zip or folder with one folder per recipe: `recipe.json` (schema.org) and `full.jpg`; `thumb.jpg` and `thumb16.jpg` are passed over |
| Mealie | the export zip: `recipes/<slug>/<slug>.json` and `recipes/<slug>/images/original.<ext>`; `min-original.*` and `tiny-original.*` are passed over |
| Tandoor | the "Default" export: a zip holding one zip per recipe, each with `recipe.json` and `image.<ext>` |
| Paprika | `.paprikarecipes`: a zip of `<name>.paprikarecipe` entries, each one gzipped JSON recipe; a single `.paprikarecipe` file too |

What a file is, is decided by its content: a zip by its first bytes, a gzipped Paprika recipe by
its first bytes, JSON by its first character and then by its fields (`@type` `Recipe`; Mealie's
`recipeIngredient`; Tandoor's `steps` with `working_time`; Paprika's `ingredients` and
`directions` as text). The file name decides only which entries of an archive are looked at
(`.json`, `.paprikarecipe`, `.zip`, and the picture names above) and that a schema.org
`recipe.json` is Nextcloud Cookbook's. A `.json` file that is not a recipe is reported as
skipped; a file that cannot be read is reported as failed; neither stops the rest.

**How it is converted.** No AI is used. Each recipe is read into the fields of a schema.org
Recipe and converted by the converter of the recipe drafts that read a web page's structured
data (docs/DRAFTS.md): every ingredient line is split into quantity, unit and name by a simple
parser and placed at its first mention in the steps; ingredients no step names go into a first
"Gather" step, so none is lost. The `.cook` text is written by the same code as a recipe
created in the editor. Nothing is invented: a quantity, a time or a number of servings is
written only when the file states it. The new file is named after the title (as a new recipe
is), with `-2`, `-3` ... when two recipes of the upload have the same name. Review the result:
the report lists, per recipe, what was guessed or left out.

| | schema.org, Nextcloud Cookbook | Mealie | Tandoor | Paprika |
|---|---|---|---|---|
| title | `name` | `name` | `name` | `name` |
| description | `description` | `description` | `description` | `description` |
| servings | `recipeYield` | `recipeYield`, else `recipeServings` | `servings` and `servings_text` | `servings` |
| prep time | `prepTime` | `prepTime` (free text) | `working_time` (minutes) | `prep_time` (free text) |
| cook time | `cookTime` | `performTime` (free text) | `waiting_time` (minutes) | `cook_time` (free text) |
| tags | `keywords` (a list or comma separated) | `tags[].name` | `keywords[].name` | |
| categories | `recipeCategory` | `recipeCategory[].name` | | `categories` |
| source | `url` (http/https) | `orgURL` | `source_url` | `source_url`; `source` when it is a link |
| author | `author` | | | `source` (a site or book name) |
| ingredients | `recipeIngredient` | each `display` or `originalText`, else quantity, unit, food and note | per step: amount, unit, food, note | `ingredients`, one per line |
| steps | `recipeInstructions` (sections, steps, tips) | `recipeInstructions`; a `title` is a section | each step's `instruction`; a step's `name` is a section | `directions`: a paragraph is a step (no blank lines: a line is a step); a line ending with `:` is a section |
| notes in the method | `HowToTip` | `notes` | | `notes` |
| picture | `full.jpg` beside it (Nextcloud); a `data:` URL | `images/original.<ext>` | `image.<ext>` | `photo_data` |

The rules of the draft converter apply on top: a yield that is not one plain number of servings
("1 loaf", "4-6") is kept as the servings text; when only a total time is given, prep and cook
time stay empty (a warning says so); at most 8 keywords become tags (the warning names the
number); a free-text time that cannot be read ("a while") is left empty.

What is lost, and named in the recipe's warnings when the file had it: nutrition, ratings,
difficulty, tools, ingredient headings (Cooklang does not group ingredients) and the app's own
ids and dates. A picture that is only a link is not downloaded (a warning gives the link). A
picture that is not a JPEG, PNG or WebP, or is larger than `SIMMER_IMAGE_MAX_BYTES`, is left out with a
warning; the recipe is imported without it.

**Pictures** of a converted recipe are written at `images/<hh>/<sha256>.<ext>` and named in its
`image` line, as a picture uploaded in the editor; they appear in the report's `pictures` like
the pictures of a backup. Their thumbnails are made at import, as for every picture that comes
without one ([IMAGES.md](IMAGES.md#thumbnails)).

**Importing the same export again** gives the same `.cook` texts under the same names, so every
recipe is found to be already present (`identical`) and nothing is added.

**Limits.** The limits of every upload apply (below): the entries of a Tandoor export and of
the archives in it count together against `SIMMER_IMPORT_ARCHIVE_MAX_ENTRIES`, and everything
read out of them (the gunzipped Paprika recipes included) against
`SIMMER_IMPORT_UNPACKED_MAX_BYTES`. Only one level of archives inside an archive is opened. A
Paprika entry is read up to `SIMMER_IMPORT_MAX_FILE_BYTES` plus a third more than
`SIMMER_IMAGE_MAX_BYTES` (the picture is base64 inside it); reading stops there, and a larger
one (a gzip bomb) is reported as failed. A JSON file is read up to the larger of that and
`SIMMER_IMPORT_MAX_TOTAL_BYTES`. The converted recipes count against `SIMMER_IMPORT_MAX_FILES`
and `SIMMER_IMPORT_MAX_TOTAL_BYTES` like uploaded `.cook` files.

## From a git repository or a folder

Import can read another Simmer's recipe repository (or any repository of `.cook` files) or a
folder on the server instead of an upload. What it finds is read like an archive (below) and
kept in the staging area like an upload, so the preview, the choices, the pictures, the
definitions file and the apply step are exactly those of an uploaded archive.

- **What is read.** With `simmer-backup.json` at the top, the layout of a backup archive
  (`recipes/...`, and `accounts/user-state.json` when it is there). Otherwise every `.cook`
  file at any depth, pictures at `images/<hh>/<sha256>.<ext>`, `recipe-taxonomy.json` at the
  top, and the exports of other apps ("Exports from other apps" above). `.git` and every
  other name that starts with a dot are passed over. Symbolic links are reported as failed and
  never followed. Other files are reported as skipped. A folder inside
  the repository or the folder (`subdir`) can be read instead of the whole tree.
- **A git repository** is cloned with the `git` program on the server: only the last commit of
  one branch (`--depth 1 --single-branch --no-tags`), no submodules, into the upload's own
  directory, within `SIMMER_IMPORT_GIT_TIMEOUT_SECS`. Its working tree (without `.git`) must stay
  within `SIMMER_IMPORT_ARCHIVE_MAX_ENTRIES` files and `SIMMER_IMPORT_UNPACKED_MAX_BYTES` bytes, or the
  clone is thrown away (`413`). `.git` is removed before the files are read.
- **Where it came from.** The report's `upload` has `kind` `git` or `directory` and an `origin`:
  `url` (a repository, without user info and query) or `path` (a folder), `ref` and `subdir`
  when they were given, and `commit`, the full commit that was read (for a folder: its `HEAD`
  when the folder is a git working tree). The commit of the import has a line
  `Imported from <url or path> at <commit>`.

Addresses:

| Form | |
|---|---|
| `https://host/path`, `http://host/path` | the host must resolve to public addresses only, unless `SIMMER_IMPORT_GIT_ALLOW_PRIVATE` is on; for everyone with `add` |
| `ssh://[user@]host[:port]/path`, `user@host:path` | the same address rule; the server's own key and known hosts (`SIMMER_GIT_SSH_KEY`, `SIMMER_GIT_KNOWN_HOSTS`); administrators only |
| `file:///path`, `/path` | a repository on the server, inside `SIMMER_IMPORT_ROOTS`; administrators only |

A git server on the home network (a Forgejo, for example) has a private address: it needs
`SIMMER_IMPORT_GIT_ALLOW_PRIVATE=true`. Other forms (`git://`, `ext::...`) are refused.

The address follows the same rules as the address of the recipe store (`storage.repo_url`):
the scheme in lower case, a host name of letters, digits, `.`, `-` and `_` (or an IP address,
IPv6 in brackets), a user name of the same characters, no password, no spaces (except in a
plain path). In the short form `user@host:path` brackets may hold only an IPv6 address:
git reads `user@[host:2222]:path` as port 2222, so that form is refused; write
`ssh://user@host:2222/path` for another port.

An https or http address needs git 2.37 or newer on the server (see Security). With an older
git that form answers `503 unavailable` with a message that names the version; ssh addresses,
repositories on the server and folders work with any git.

Security:

- A user name and password (or token) are given in their own fields, never in the address: an
  address with user info is refused. They go to git through a credential helper that reads them
  from the environment of that one git process. They are not in the address, the arguments, a
  log, the staging area or the report, and they are not stored. Over plain `http://` they are
  sent only where `SIMMER_IMPORT_GIT_ALLOW_PRIVATE` is on; use `https://`. Over ssh the server's key
  is used and no password can be given.
- git is allowed the one transport of the address, does not follow redirects, and reads neither
  the system's nor the service user's git configuration, so neither a server nor an
  `insteadOf` rule can send the clone to another host.
- For an https or http address git connects to the address that was checked, and to no other:
  the server resolves the host, checks every address, and gives git the first one
  (`http.curloptResolve`), so a second DNS answer (a name that answers a public address first
  and `127.0.0.1` or `169.254.169.254` the second time) cannot send the clone elsewhere. TLS
  still checks the certificate against the host name. No proxy is used for these clones
  (`http_proxy`, `https_proxy`, `all_proxy` and `no_proxy` are cleared, and git's `http.proxy`):
  through a proxy the proxy would resolve the name again. Git ignores a setting it does not
  know without a word, and `http.curloptResolve` came with git 2.37.0, so with an older git (or
  one whose version the server cannot read) this form is refused rather than run unpinned. The
  server logs the git version at start.
- An ssh address is checked the same way (every address of the host must be allowed) but
  not pinned: ssh has no such setting. The server's own known hosts are checked strictly, so a
  second DNS answer leads to a host key that does not match, unless that host's key is in the
  known hosts too.
- When a clone fails, the answer is one of a few fixed sentences: the repository was not
  found or access was refused; the branch or tag does not exist; the repository could not be
  reached or cloned. Git's own words (which can tell which hosts and ports answer inside the
  server's network) go to the server log only.
- A folder, and a `file://` repository, must be inside `SIMMER_IMPORT_ROOTS` after its links are
  resolved (the rule of `POST /api/import/dir`). It must be an absolute path. A path that lies
  outside the roots as written (after `.` and `..` are removed) is refused without being looked
  at on disk. Every refusal is the same `400 bad_request`: "the path must name an existing
  folder inside one of the server's import folders (IMPORT_ROOTS)". It
  does not say whether the path exists, where a link leads or what the roots are, so it cannot
  be used to explore the server; the reason is in the server log (`import folder refused`, at
  `info`). A file in the folder that cannot be read is reported as "cannot be read".
- A folder on the server, a repository on the server (a path or `file://`) and an ssh address
  use what only the server has: its disk, or its ssh key, which may read repositories no user
  could. They need the administrator role, whatever `access.admin` says; anyone else gets
  `403 forbidden` (group `admin`) with a message that says to use an https address or ask an
  administrator, before anything is read. The route itself follows `add`, so an https or http
  address stays open to everyone who may add. The web page offers the folder form to
  administrators only. The command line (`simmer import --git`, `simmer import-dir`) is not
  limited.
- A clone is written to the staging area before its size is known. While git runs, the clone's
  folder (its `.git` included) is measured every second: past `SIMMER_IMPORT_UNPACKED_MAX_BYTES`
  the clone is stopped with `413 payload_too_large` and nothing is imported; the time limit bounds
  it too. Room for that many bytes is reserved before the clone starts, beside the exports and
  uploads ([Limits](#limits)); without room the answer is `503 unavailable`.
- Imports from a git repository are limited: **one at a time per user** (per caller: a web user,
  the MCP token, a sign-in) and **3 at a time on the server**, administrators included. The next
  one is refused at once with `429 busy` and a fixed message; nothing is cloned. The numbers are
  fixed in the program (src/service/backup_source.rs). A folder on the server is read in place and
  is not counted. The command line runs in its own process and is not limited by the server's count.

| Setting | Default | |
|---|---|---|
| `SIMMER_IMPORT_GIT_TIMEOUT_SECS` | 120 | the clone is stopped after this many seconds and nothing is imported |
| `SIMMER_IMPORT_GIT_ALLOW_PRIVATE` | false | repositories at private, loopback and link-local addresses may be read |

## From web addresses

Import can read a list of recipe page addresses. Each page is read the way the Add page reads
one web address (docs/DRAFTS.md): the page's schema.org recipe data when it has some, without AI;
otherwise its text goes to the AI model, when one is configured, drafts are switched on and the
one who started the batch may use the AI (the access group `ai`, docs/ACCESS.md). A
video link is read like on the Add page, when video links are enabled. The recipes found are
staged like converted recipes, so the preview, the matches, the three choices, the pictures and
the one apply commit are the ones above. Read with the AI model, a recipe can be wrong in places:
review the preview, and the recipes after the import.

- **Checking the list**: before anything starts, every host (with its port) of the list is
  looked up once, at most 16 at a time and all within 5 seconds; when a host resolves to an
  address the drafter would refuse, the first address of the list on that host is named in the
  `422`. A host that does not resolve, or not in time, is left to fail while the batch is read
  (the fetcher checks every address again then).
- **Reading takes time**, so it runs in the background. `POST /api/backup/import/urls` checks
  the list, answers `202` at once, and the server reads **up to five addresses at the same
  time** on the whole server, **at most two from the same host** (each address is one request
  at a time: the page, then its picture), so a site is never sent more than two requests at
  once. Only **one AI request** of an import runs at a time on the whole server: a page with
  recipe data does not wait for one that goes to the AI model (a video address holds the AI
  turn for the whole address). The results keep the order of the list, whatever order the
  addresses end in. While the AI is busy with another request (someone's draft or question),
  the address waits and is tried again up to five times, the waits doubling from 3 seconds,
  before it is marked as failed. An address that fails or runs into the time limit does not
  hold up the others.
- **Each recipe** becomes a `.cook` file named after its title, with `source` the page's
  address and the page's picture (fetched under the drafter's rules) staged at
  `images/<hh>/<sha256>.<ext>`. Its `converted` is `{ "format": "web-page", "entry": "<the
  address>", "warnings": [...] }`: the drafter's warnings, and last "Read with the AI model."
  or "Read from the page's recipe data without AI.". A page with several recipes gives the
  first, and a warning names the others.
- **An address that could not be read** (not found, not a recipe, no AI model for a page
  without recipe data, the model busy every time) is a failed item of the report with the
  reason, so nothing is dropped silently. So is an address that needs the AI model in a batch
  started by someone without the `ai` group: the model is not asked for it, and the reason says
  so. The pages of that batch that carry recipe data are read as usual. An address given twice is read once; the second is a
  skipped item.
- **Progress**: `GET /api/backup/import/{id}/progress` (below). When everything is read the
  batch is staged (`upload.kind` `urls`, `upload.origin` `{ "urls": <number of addresses> }`)
  and its state is `ready`; the client goes on with `POST /api/backup/import/{id}` exactly as
  for an upload. The commit says `Imported from <n> web addresses`.
- **Cancel**: `DELETE /api/backup/import/{id}` stops the reader (also in the middle of a
  fetch) and removes the batch.
- **Limits**: at most `SIMMER_IMPORT_URLS_MAX` addresses (default 50), and never more than
  `SIMMER_IMPORT_MAX_FILES`. Each page is fetched under the drafter's own rules: public
  addresses only (`SIMMER_DRAFT_URL_ALLOW_PRIVATE`), `SIMMER_DRAFT_FETCH_MAX_BYTES`,
  `SIMMER_DRAFT_FETCH_TIMEOUT_SECS`, at most 5 redirects. A batch that is not finished within
  `SIMMER_IMPORT_STAGING_TTL_SECS` of its start is stopped and removed; once finished it waits
  that long again for its apply step.
- **A restart loses unfinished batches.** The reader runs inside the server process and keeps
  the progress in memory; it writes the batch's progress file at most once a second while
  something changes, and at once when the batch is staged or fails. After a restart the
  progress of a batch that was being read says `failed` ("the server stopped while the
  addresses were being read"), with the addresses as they were at most a second or two before
  the stop (an address read in that last moment shows as still reading); nothing of it was
  staged, so nothing of it can be applied. A sweep removes it once its progress file has gone
  untouched for five minutes (the reader touches it at least every 30 seconds while it works,
  so the sweep of another process, such as `simmer import` run by the operator, leaves a live
  batch alone). Start it again. A second server process on the same data directory answers
  the progress of a batch it does not read from that file, so it says `failed` as after a
  restart.

The progress:

```json
{
  "state": "reading",
  "done": 1, "total": 3,
  "current": "https://example.org/soup",
  "items": [
    { "url": "https://example.org/pancakes", "status": "done", "title": "Weekend Pancakes", "method": "structured_data" },
    { "url": "https://example.org/soup", "status": "reading" },
    { "url": "https://example.org/gone", "status": "waiting" }
  ],
  "duplicates": ["https://example.org/pancakes"],
  "started_at": "2026-12-08T10:00:00Z"
}
```

`state` is `reading`, `ready`, `failed` (with `error`: staging failed, or the reader is gone)
or `cancelled`; `finished_at` is added when it is no longer reading. `done` counts the addresses
that ended (read or failed), in whatever order they end; several items can be `reading` at the
same time, and `current` is the first of them in the list (`null` when none is). `items[].status` is
`waiting`, `reading`, `done` (with `title` and `method`: `structured_data` or `ai`) or `failed`
(with `reason`). `duplicates` is left out when there are none. Only the one who started the
batch can see it. A cancelled batch is removed at once, so its progress answers `404`;
`cancelled` is reserved for a batch stopped while its directory is kept.

## Sample recipes

Simmer carries twelve sample recipes in the program itself (`samples/` in the source tree,
embedded at build time): breads, soups, desserts and main dishes, all tagged `sample`, with
the tag and category definitions they use (two tag groups: Cuisine and Diet) and a
picture for every recipe (ten made by AI). Everything in the set is CC0 or public domain;
`samples/README.md` lists the sources.

- **Where.** A tick box "Add the sample recipes" on the setup screen (`samples` of
  `POST /api/setup/finish`, [SETUP_API.md](SETUP_API.md)), ticked for a new repository, and the
  button "Add the sample recipes" on the Import page, for everyone who may add.
- **How.** The files are written into a temporary folder inside the data directory, staged
  and imported like a folder on the server (`IMPORT_ROOTS` does not apply: the source is the
  program), and the folder and the staged upload are removed again, also after an error. It is
  one import commit like any other: the same match finding, pictures and definitions. Every
  match is kept as it is ("keep mine" for certain and probable matches), so a recipe of the
  collection is never replaced and never doubled; a recipe titled like a sample (your own
  Apple Pie) keeps the sample out. Definitions are taken only with `modify`, as in every import.
- **Idempotent.** A second run finds every sample already there (the same text), adds nothing,
  makes no commit and reports the twelve as skipped.
- **The report** is the Import report, with `upload.kind` `samples`. The Import page applies at
  once (there is nothing to choose) and says how many were added.
- **Removing them.** The Import page has a link "Remove the sample recipes" for everyone who
  may remove (access group `remove`). It opens Home with the tag `sample` chosen, in select
  mode, with every sample ticked (`#/?tags=sample&select=all`); nothing is removed yet. Remove
  shows what would go: the recipes, how many pictures go with them, and a warning for a recipe
  of yours that uses a sample as an ingredient or is a variation of one. "Download these first"
  saves them as an archive; the confirm button removes them in one commit, with the pictures no
  other recipe uses. A sample you have edited is a recipe like any other and is listed (and
  removed) if it still has the tag; untick it to keep it. The same works over the API and MCP
  (`POST /api/remove`, `recipes_delete_many`, docs/MCP.md "Removing several recipes"). Deleting the
  tag `sample` only takes the label off the recipes, and the tag and category definitions the
  samples brought stay until they are removed on their own.

## HTTP

| | Route | Access |
|---|---|---|
| Export | `GET /api/backup/export` | `read`; the shopping part with `shopping_read` or the administrator role, the meal plan part with `meal_plan_read` or the administrator role |
| Export chosen recipes | `POST /api/backup/export` | `read` |
| Export with accounts | `GET /api/backup/export/full` | the administrator role, whatever `access.admin` says; `read` and `admin` not `off` (the shopping and meal plan parts as above) |
| Upload and preview | `POST /api/backup/import` | `add` |
| Read a repository or a folder, and preview | `POST /api/backup/import/source` | `add`; a folder (`path`), an ssh address and a repository on the server also the administrator role, with `add` not `off` |
| Read web addresses (in the background) | `POST /api/backup/import/urls` | `add`; an address that needs the AI model is read only with `ai` |
| Progress of reading web addresses | `GET /api/backup/import/{id}/progress` | `add` |
| Add the sample recipes (`?preview=true`: change nothing) | `POST /api/import/samples` | `add`; definitions only with `modify` |
| Preview again, or apply | `POST /api/backup/import/{id}` | `add`; `use_imported` also `modify`; `accounts` also the administrator role, with `admin` not `off`; the shopping part is taken with `shopping_write` or the administrator role, the meal plan part with `meal_plan_write` or the administrator role |
| Read an uploaded recipe | `GET /api/backup/import/{id}/recipes/{index}` | `add` |
| Discard | `DELETE /api/backup/import/{id}` | `add` |

- **Export** answers `200 application/zip` with `Content-Disposition: attachment;
  filename="simmer-backup-<date>-<time>.zip"` and a `Content-Length`. The archive is written to
  an unnamed temporary file and streamed from it; the collection is never held in memory.
  `503 unavailable` with `Retry-After` when too many exports are running or there is not
  enough room; a stalled or very slow download is cut off (see
  [Limits of the export](#limits-of-the-export)).
- **Export chosen recipes**: a JSON body `{"recipes": [...]}`; the same answer with
  `filename="simmer-recipes-<date>-<time>.zip"` (see [Export chosen recipes](#export-chosen-recipes)).
- **Upload**: `multipart/form-data`; every part is one file (the part's `filename` is its
  name). Answers `201` with the report (`preview: true`). `413 payload_too_large` above
  `SIMMER_IMPORT_UPLOAD_MAX_BYTES`; `503 unavailable` when too much is waiting in the staging area.
- **Repository or folder**: a JSON body, one of

  ```json
  { "git": { "url": "https://example.org/team/recipes.git", "ref": "main", "subdir": "recipes",
             "username": "me", "password": "<token>" } }
  { "path": "/srv/simmer/import/old-recipes", "subdir": "soups" }
  ```

  (everything but `git.url` and `path` optional). Answers `201` with the report, like the
  upload; the client goes on with `POST /api/backup/import/{id}`. `400 bad_request` for both or
  neither of `git` and `path`, a path outside `SIMMER_IMPORT_ROOTS`, a `subdir` that leaves the tree
  or a branch name that cannot be one; `422 url_not_allowed` for another scheme, an address with
  user info or a private address; `502 fetch_failed` when the clone fails or takes too long
  (a fixed sentence: not found or no access, no such branch, or not reached; git's reason is
  in the server log); `413 payload_too_large` over the limits; `503 unavailable`
  when too much is waiting in the staging area, or for an https or http address when the
  server's git is older than 2.37.
- **Web addresses**: a JSON body `{ "urls": ["https://example.org/pancakes", ...] }`. Answers
  `202` with `{ "upload": { "id", "kind": "urls", "expires_at" }, "progress": { ... } }` (the
  progress above); `expires_at` is when an unfinished batch is stopped. `400 bad_request` for no
  address, more than allowed, or one that is not a valid http(s) address (or has a user name or
  password in it); `422 url_not_allowed` for another scheme or a host that resolves to a private
  address; the message names the address. Nothing is started then. `503 unavailable` when too
  much is waiting in the staging area. Pages without recipe data need the AI drafts; without
  them those addresses fail one by one.
- **Progress**: `200` with the progress above (`Cache-Control: no-store`); `404` when the batch
  is gone (cancelled, expired) or belongs to someone else. While a batch is being read, `POST
  /api/backup/import/{id}` answers `404`: wait for `ready`.
- **Apply**: a JSON body, all fields optional:

  ```json
  {
    "preview_token": "v1....",
    "choices": { "1": "use_imported", "4": "keep_mine" },
    "on_certain": "keep_mine",
    "on_probable": "keep_both",
    "accounts": false,
    "preview": false
  }
  ```

  With `"preview": true` the report is computed with these choices and nothing changes.
  Without it, the import is applied: `200` with the report (`preview: false`, `commit`,
  `operation_id`). Without a `preview_token` the answer is `428 revision_required` (while
  `SIMMER_REQUIRE_REVISION` is on). An `Idempotency-Key` header makes a retry safe. `403` with
  `error.group` `modify` or `admin` when a choice needs a right the visitor does not have;
  `404` when the upload is gone; `409` when the collection changed since the preview.
- **Read an uploaded recipe**: `200 text/plain`, the text as it was uploaded, to show next to
  the collection's recipe (`GET /api/recipes/{id}/cook` with `existing.id`).
- Open editing: where `add` is open to `anyone`, a request without a session must pass the
  same checks as every other change (docs/ACCESS.md). A multipart upload therefore needs one of
  the custom headers, for example `X-Requested-With`.

There are no MCP tools for these actions (`recipes_export` with `recipes` gives the chosen recipes
as JSON).

## Commands

```bash
simmer export-backup FILE [--with-accounts]
simmer import FILE [--on-certain keep-mine|use-imported|keep-both]
                   [--on-probable keep-mine|use-imported|keep-both]
                   [--with-accounts] [--dry-run]
simmer import --git URL [--ref REF] [--subdir DIR] [the same options]
simmer import --urls FILE [the same options]
```

- `export-backup` writes the archive next to `FILE` and renames it into place when it is
  complete (mode 0600), with the shopping part when there are shopping lists and the meal plan
  part when the plan has entries. It prints the
  manifest. It reads the indexed state from the clone's
  objects and changes nothing, so it can run while the server runs: this is the command for a
  scheduled backup.
- `import` takes a backup archive, a zip of `.cook` files, one `.cook` file or another app's
  export (see "Exports from other apps"), and prints the report described above. `--dry-run` prints the same report and changes nothing. The exit
  status is 2 when something failed. It runs as an operator: no access group is asked.
  With `--git` it reads a repository instead (see "From a git repository or a folder"). As the
  operator's command it may read private addresses and any repository on the server's disk.
  A user name and password or token come from the environment variables
  `SIMMER_IMPORT_GIT_USERNAME` and `SIMMER_IMPORT_GIT_PASSWORD`.
  With `--urls` it reads the web addresses in `FILE`, one per line (empty lines and lines
  starting with `#` are passed over), a few side by side in the command's own process as on the
  server, and prints a line per address on standard error as it ends, in the order they end
  (see "From web addresses"). The
  drafter's rules apply as on the server (a private address only with
  `SIMMER_DRAFT_URL_ALLOW_PRIVATE`), and the AI model is the server's.

`import` takes the shopping part and the meal plan part of an archive with the rules above (it
runs as an operator). Its exit status is 2 when the shopping part failed, as when the accounts
part failed; the report says why (`shopping.error`, `meal_plan.error`).

`import-dir` and `export-dir` work as before. `export-user-state` prints the accounts, the
shopping lists and the meal plan (version 4 of its format, or 5 with plan data; see
[Versions](#versions)), and `import-user-state` takes them in, with the rules above, in one
transaction; an older file without `shopping` leaves the lists alone, and one older than version
5 leaves the plan alone (docs/OPERATIONS.md, section 10).
`POST /api/import` and its siblings are unchanged too: they add new recipes and never resolve
a match.

## Limits

| Setting | Default | |
|---|---|---|
| `SIMMER_IMPORT_UPLOAD_MAX_BYTES` | 536870912 | largest upload, as it is sent |
| `SIMMER_IMPORT_UNPACKED_MAX_BYTES` | 1073741824 | most bytes read out of the archives of one upload; the staging area may hold twice this |
| `SIMMER_IMPORT_ARCHIVE_MAX_ENTRIES` | 20000 | most entries in one archive |
| `SIMMER_IMPORT_STAGING_TTL_SECS` | 3600 | how long an upload waits for its apply step |
| `SIMMER_IMPORT_MAX_FILES` | 2000 | most recipe files in one import |
| `SIMMER_IMPORT_URLS_MAX` | 50 | most web addresses read in one batch |
| `SIMMER_IMPORT_MAX_FILE_BYTES` | 1048576 | largest recipe file (the smaller of this and `SIMMER_MAX_RECIPE_BYTES`) |
| `SIMMER_IMPORT_MAX_TOTAL_BYTES` | 20000000 | all recipe files of one import together |
| `SIMMER_IMAGE_MAX_BYTES`, `SIMMER_IMAGE_THUMB_MAX_BYTES` | 3145728, 307200 | largest picture and thumbnail |

Archives must be standard zips (stored or deflate entries, no password); see [Import](#import).

`SIMMER_IMPORT_MAX_FILES` and `SIMMER_IMPORT_MAX_TOTAL_BYTES` hold loose files and plain zips. A backup made
by Export uses the archive limits (`SIMMER_IMPORT_ARCHIVE_MAX_ENTRIES` and
`SIMMER_IMPORT_UNPACKED_MAX_BYTES`) for the collection. The checks on individual parts still
apply. Restore a plan of more than 10,000 entries as an administrator or from the command line.

Expired uploads are removed when the next upload arrives and on every poll
(`SIMMER_SYNC_INTERVAL_SECS`).

**Room for uploads in progress.** Before an upload's first byte is read, room is reserved for
everything it may still write: its declared `Content-Length`, or `SIMMER_IMPORT_UPLOAD_MAX_BYTES`
when it comes without one (chunked). The reservation is made in the same count as the exports'
temporary files (below) and under the same rule: all reservations together within the staging
area's limit less what it holds, and 256 MiB left free on the file system. The reserved bytes are
given back as they reach the disk (where the staging area counts them itself), and the rest when
the upload ends, finished or not. An upload that finds no room is refused at once with `503
unavailable` ("there is not enough room on the server for this upload right now; ..."). So
uploads running side by side can never write more than the staging area holds.

### Limits of the export

Every export writes to a temporary file on the server and sends it from there. The JSON
form of `GET /api/export` writes one recipe at a time. So that downloads
cannot fill the disk or pile up, all five exports (`GET /api/export` as a zip and with
`?format=json`, `GET /api/backup/export`, `POST /api/backup/export` and
`GET /api/backup/export/full`) share these limits:

- **At most 4 exports at once**, of which requests without a login may hold at most 2, so
  anonymous downloads never use up what a logged-in backup needs. A request that finds no free
  place is answered at once with `503 unavailable` and `Retry-After: 30`; it does not wait in a
  queue. Try again later, or log in.
- **No progress for 30 seconds ends the download.** When the client takes nothing for that long
  (a stalled connection, a paused download), the server stops sending, throws the temporary
  file away and frees the place. The download ends short of its `Content-Length`, so the client
  sees it as broken, not as a complete file.
- **15 minutes per export in all**, from the moment it gets its place: waiting for the archive
  writer, writing and sending together. A download that is still running then is cut off the
  same way, however steadily it reads; about 55 KB/s is enough for a 50 MB collection. A backup
  over a slower line is better made on the server with `simmer export-backup`, which has none of
  these limits.
- **Room on the disk.** The temporary files of the running exports are counted against the
  staging area's limit (twice `SIMMER_IMPORT_UNPACKED_MAX_BYTES`, less the uploads waiting there),
  and an export is refused with `503 unavailable` when it would leave less than 256 MiB free on
  the file system of the data directory. What a refused or ended export had written is removed
  at once.

A client that disconnects frees its place at once. A selection (`POST /api/backup/export`) names
at most 500 recipes; more is a `400` naming the limit, and a recipe named twice is looked up
once. The numbers are fixed in the program (src/export_lane.rs), not settings.
