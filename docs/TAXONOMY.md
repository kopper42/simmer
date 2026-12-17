# Tag and category definitions

Tags and categories that should exist on their own, even with no recipe using them, are defined in a file in the
recipes repository. The repository stays the source of truth: a database rebuild from an empty database reproduces
the definitions. Code: `src/taxonomy.rs` (format, read, write, index hook), `src/service/bulk.rs` (operations).
Tests: `tests/taxonomy.rs`. The API shapes are in [MCP.md](MCP.md#taxonomy).

## The file

`recipe-taxonomy.json` at the repository root, UTF-8 JSON:

```json
{
  "version": 1,
  "tags": ["quick", "vegetarian"],
  "categories": ["Dinner"]
}
```

- `version` is required and must be `1` or `2`. Any other version makes the file invalid. Version 2 adds the optional
  `tag_groups` key ([Tag groups](#tag-groups)); everything else is the same.
- `tags` and `categories` are optional arrays of names. A name must be non-empty and at most 80 bytes. It must not
  start or end with whitespace, and must not contain a comma, slash or line break. Names are compared without regard
  to case, so the same name twice in one array (in any case) is invalid.
- Any of these makes the file invalid: `tag_groups` in a version 1 file, a group list that breaks the rules below, an unknown key, a duplicated key, an entry that is not a string, a symlink or
  submodule in place of the file, or a file larger than 256 KiB.
- The server writes two-space indentation and a final newline, and keeps the order of the names. Hand edits in any
  valid layout are accepted. It writes version 1 while there are no groups and version 2 once there are, so a file
  without groups stays readable by the release before groups.

The file's revision is its Git blob id. `GET /api/tags`, `GET /api/categories` and `labels_list` (with `kind`)
return `{items, groups, definitions: {path, revision, exists, valid, stale, error, source}, diagnostics}`. While the file does
not exist, `revision` is the null id (40 zeros), and that is the value to send as `expected_revision` to create it.

## Semantics

- **Defined labels** (`defined: true`) are the names in the file. They are listed even with zero recipes.
- **Ad-hoc labels** (`defined: false`) are used by recipes but not defined. They are listed, a diagnostic notes each
  one, and a label disappears with its last use. Synchronization never writes them to the file. Creating such a label
  defines it, which promotes it.
- The index is the union of both. The `tags.declared` column is a pure projection of the file at the indexed commit.
  The indexer reads the file at the commit it indexes, so a hand edit pushed to the repository takes effect at the next
  synchronization.
- **Invalid file:** the indexer records an `error` diagnostic for `recipe-taxonomy.json` and keeps the last valid
  definitions, with `definitions.stale = true` and `definitions.error` set. Recipes are still indexed. Label operations
  that would write the file are refused with `409 definitions_invalid` until the file is fixed, by hand or with a commit
  that repairs it.
- **Operations:** create, rename, merge, delete and setting the tag groups update the file and every affected recipe in **one commit**. They
  follow the multi-file contract in MCP.md: preview, then `preview_token`, or `expected_revision` when only the file
  changes. A rename keeps the name's position in the file. A merge removes the source definitions and defines the
  target. A delete removes the definition and the label from every recipe.

## Tag groups

Tags are several kinds of thing (cuisine, diet, equipment, ...). A tag can be put into one named group, and the Home
screen then shows one small filter menu per group instead of one long row of tag pills. The tags that recipes use and
no group holds share one last menu, "Other tags", in name order, so every tag a recipe carries can be chosen.

```json
{
  "version": 2,
  "tags": ["quick"],
  "categories": ["Dinner"],
  "tag_groups": [
    {"name": "Cuisine", "tags": ["american", "italian"]},
    {"name": "Diet", "tags": ["vegetarian"]}
  ]
}
```

- The order of the groups and of the tags inside a group is kept: it is the order of the menus and of their options.
- A group has a `name` (required; the same name rule as a label, and unique among the groups without regard to case)
  and `tags` (optional, default empty). Any other key in a group makes the file invalid.
- A tag is a member of at most one group, compared without regard to case. Listing it in two groups, or twice in one,
  makes the file invalid.
- A member does not have to be in `tags`: a recipe's ad-hoc tag can be grouped, and grouping does not define it. A
  member that no recipe uses is allowed (its option just has no recipes), and so is an empty group. A menu is shown
  only for a group with at least one tag that recipes use.
- An invalid group list is handled like every other problem with the file (see Semantics): an `error` diagnostic, the
  last valid definitions **and groups** stay with `definitions.stale = true`, and operations that write the file are
  refused with `409 definitions_invalid`.

**In the index.** The groups are a projection of the file at the indexed commit, like `tags.declared`: the taxonomy
index hook (`taxonomy::index_definitions`) stores the list, in file order, as JSON in the `repo_state` row
`taxonomy_groups`, in the indexing transaction. A rebuild from an empty database reproduces it; without a file there
are no groups. No migration and no new index format: the row is written the next time anything is indexed.

**In the API** ([MCP.md](MCP.md#taxonomy)). `GET /api/tags` / `labels_list` (`kind: tag`) give each tag its `group` (`null` when none) and
list `groups` with their members by display name. `PUT /api/tag-groups` / `tag_groups_set` replaces the whole list in one
commit; it changes only this file, so it takes the file's `expected_revision` (or a preview token) like creating a tag
without recipes, and is refused in legacy mode when it would create the file (`409 taxonomy_migration_required`).
`GET /api/recipes?tags=a,b` lists the recipes that carry all the given tags, and `GET /api/facets` (no MCP tool)
counts the options of the menus.

**Rename, merge, delete.** These keep the groups correct in the same commit as the recipes and the definitions:

- Rename: the new name takes the old one's place in its group.
- Merge: a target that is in a group keeps that group, and the sources leave theirs. A target without a group takes
  the place of the first source (in the order given) that has one.
- Delete: the tag leaves its group.

A tag that is only a group member (no recipe uses it and it is not defined) can be renamed, merged or deleted this
way too. Categories are not grouped: an operation on a category never changes `tag_groups`.

**The Home screen.** With at least one group it shows a Category menu and one menu per group; one choice per menu, the
choices combine (a recipe must match all of them, plus the search), and each option shows how many recipes it would
give. Without groups (also: no definitions file yet) it shows the row of tag pills as before. There is no screen for
editing groups yet; use `tag_groups_set`, `PUT /api/tag-groups` or a hand edit of the file.

## Display names

A label is one entry per kind and lowercase name; recipes may spell it differently (`Main Course`, `main course`).
Its display name (in `GET /api/tags`, `GET /api/categories` and the recipe lists) is chosen at every synchronization
from what is indexed, so it follows the recipes without a rename:

- A **defined** label shows the definitions file's spelling. While the file is invalid, the last valid spelling stays.
- An **ad-hoc** label shows the spelling used by the most indexed recipes. A tie goes to the spelling that sorts
  first by Unicode code point, so capitals win (`Main Course` before `main course`), whatever was indexed first.
- In legacy mode (database-only definitions not yet exported), a database-only definition that recipes use follows
  the recipes like an ad-hoc label, so `export-taxonomy` writes their spelling.

Each recipe link stores the recipe's own spelling (`recipe_tags.name`, migration 0010); the choice is
`db::refresh_label_names`, run from the taxonomy index hook. Spellings that differ by more than case
(`make ahead`, `make-ahead`) are separate labels; the `label_spelling` warning ([RECIPE_WARNINGS.md](RECIPE_WARNINGS.md))
points them out when a recipe is previewed or saved.

## Migrating database-only definitions

This concerns only a database that was filled by a version from before the definitions file; a new installation
has nothing to migrate. In such a database, definitions created with `POST /api/tags` live only in the database
(`tags.declared`) and would be lost on a database rebuild. The server runs in **legacy mode** until they are exported:

- The database rows are kept. Indexing never drops a database-only definition that is missing from the file.
- Creating the file, and any operation that touches a legacy-only name, is refused with
  `409 taxonomy_migration_required`. The definitions cannot fork this way.
- If someone commits a file by hand while rows are still unmigrated, the rows stay declared and a `warning` diagnostic
  lists them.

Procedure. Run it **before** anything rebuilds or drops the database, as the user who owns the server's clone
(under systemd: through the wrapper, [OPERATIONS.md](OPERATIONS.md#running-cli-commands)).

1. Dry run: `simmer export-taxonomy`. Or `POST /api/taxonomy/export` with `{"preview": true}` (there is no MCP
   tool for it). It prints a preview: `targets` (one entry, `recipe-taxonomy.json`, action
   `definitions`) and `detail.definitions` / `detail.entries`, the names that would be written. Nothing is committed.
2. Apply: `simmer export-taxonomy --apply`. Or send the API call again with the `preview_token` (or
   `expected_revision`). The file is written in one commit with the usual trailers. Names already in a hand-made file
   are kept, and missing ones are added.
3. The applied response has `exported` (the names moved), `edit` (the commit, an `EditReport`) and `comparison`, which
   shows `identical: true` once the taxonomy rebuilt from the file equals the original. After the commit is indexed
   the projection takes over (`definitions.source` becomes `file` in `GET /api/tags`) and the "stored in the database
   only" diagnostic disappears. Run the dry run again at any time to check: with nothing left to export its `targets`
   list is empty.
4. Only after that is it safe to rebuild the database (start from an empty database and run `simmer sync`).
   The rebuild reproduces the definitions from the file.

Exporting is idempotent. With nothing left to export it makes no commit and reports `changed: false`.
