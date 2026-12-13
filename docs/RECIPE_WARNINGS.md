# Recipe warnings

Advisory findings about a recipe's text. They **never block a save**: a recipe with warnings saves
like any other. They exist to catch the markup and metadata mistakes that real recipe
collections turn out to have (multi-word cookware without braces, notes written as units, the same
tag in two spellings, the same recipe created twice, and so on).

## Where they appear

| Where | Field |
|---|---|
| Live preview, `POST /api/recipes/preview` (MCP `recipes_preview`) | `warnings: [RecipeWarning]`, always present (possibly empty). `ok` depends only on `errors`. |
| Create and update, `POST /api/recipes`, `PUT /api/recipes/{id}` (MCP `recipes_create`, `recipes_update`) | `warnings: [RecipeWarning]` on the result, omitted when empty. See "On a save" below. |

`RecipeWarning` is `{code, message, line, column}`: `code` is a stable identifier from the table below,
`message` one sentence for a person, `line`/`column` 1-based positions in the full `.cook` text (null
when the finding has no single place).

**Order and cap.** At most 50 warnings are reported. Findings that need the index (duplicates,
labels, references) are never pushed out by markup advice: the markup checks get only the room
the others leave. The list starts with the duplicate warnings (the most consequential: the whole
recipe may be redundant), then every other warning by position (line, then column), warnings
without a position last.

**On a save.** Create and update compute the warnings after the write, from the recipe as the
index now holds it at the result's `path`: its `.cook` text as indexed, compared against the
other indexed recipes. So:

- a `saved_index_pending` result (the commit is saved but the index has not caught up) has no
  warnings, and neither has a save whose file the index could not read (`indexable: false`);
  preview the text, or fetch the recipe once it is indexed, to see them;
- a replay (`replayed: true`, the same idempotency key again) and an update that changed nothing
  (`changed: false`) recompute the warnings from the current index and the file's current
  indexed text, which may differ from what the original request saved (later edits, recipes
  added or removed since);
- the preview computes them from the previewed text, before anything is saved.

Code: `src/service/warnings.rs` (entry point `AppService::recipe_warnings`), `src/recipe_lint.rs`
(text-only checks), `src/service/label_check.rs` (labels), `src/service/duplicates.rs` (duplicates), `src/service/ref_check.rs` (references to other recipes).

## Codes

<!-- One section per kind of check; keep one row per code. -->

### Markup (src/recipe_lint.rs)

| Code | Meaning |
|---|---|
| `cookware_multiword` | `#stand mixer` without braces: the parser takes only "stand". Fires when an unbraced `#word` is followed by a space and another word, unless that word reads as prose: a function word, pronoun, common verb, `-ly` adverb, `-ed` participle or `-ing` form (`#pan over`, `#griddle or`, `#oven to`, `#pan generously`). Fix: `#stand mixer{}`. |
| `ingredient_multiword` | The same for an unbraced `@word` (`@olive oil` is "olive"), but stricter: the prose list also covers `-ing` forms and verbs that follow a subject or object (`@dough proof`, `@pasta al dente`, `@pasta reserving`), and the second word must end the phrase (punctuation, end of line, or a connector such as "and", "with", "to"). `@olive oil, salt` fires; `@red pepper flakes` and `@chicken skin side down` do not. Fix: `@olive oil{}`. |
| `unit_has_amounts` | The unit contains `/` or `%`, i.e. several amounts (`{1 1/2%cups/6 3/4%ounces/192%grams}`). Fix: one quantity and unit, the rest in the note: `{1 1/2%cups}(6 3/4 ounces/192 grams)`. |
| `unit_has_note` | The unit holds words that are not a unit (`{1%large whole}`, `{1%tablespoons fresh}`, `{1%cup (240 ml)}`). One word is always accepted (`large`, `batch`, `lime`); several words are accepted when they are modifiers (`fl`, `fluid`, `heaping`, `scant`, `level`, `small`/`medium`/`large`, ...) followed by a unit noun (`fl oz`, `heaping tablespoon`, `large cloves`, `large can`). A size before a container makes the container the unit: `{1%14.5 oz can}` → `{1%can}(14.5 oz)`, and `{8%ounce can}` (the quantity was the size) → `{1%can}(8 ounce)`. Otherwise fix: `{1%large}(whole)`. |
| `quantity_has_unit` | A quantity that starts with a number and contains unit words or a parenthesis, so it neither scales nor shows a unit (`{8 ounces/226 grams}`, `{1 28 oz can}`, `{1 (0.25 ounce) package}`, `{2 (15oz)}`, `{3 cloves}`). Silent for words that are not units (`{2 large}`, `{a pinch}`, `{to taste}`). Fix: `{1%can}(28 oz)`. |
| `quantity_suspicious` | A quantity that parses as something not meant: a trailing `+` (`{2+%tablespoons}`), or a range whose bottom is 1 or 2 and whose top is at least 10 and 8 times the bottom (`{1-28%oz}`, meant: one 28 oz can). The `{1%can}(28 oz)` form is suggested only when the unit is a weight or volume (oz, g, ml, lb, ...); otherwise (`{1-12%cookies}`) the message only asks for a single amount. Ordinary ranges stay silent (`{1-2}`, `{3-4}`, `{10-12}`, `{1-1 1/2}`, `{25–30}`). |
| `markup_in_note` | Ingredient, cookware or timer markup on a `>` note line, which the page shows literally (`> For serving: @queso fresco{} ...`). One finding per line. Only braced tokens count (`@x{}`, `#x{}`, `~{..}`): `@kingarthurbaking`, `#vegan` and `me@example.com` are handles, hashtags and addresses. Fix: plain words in the note, or move the item into a step. |
| `alternative_ingredients` | Two ingredients joined only by "or" (`@white vinegar{3%cups} or @apple cider vinegar{3%cups}`): both go on the shopping list. A chain `@a or @b or @c` is reported once. Fix: `@white vinegar{3%cups}(or apple cider vinegar)`. |
| `title_all_caps` | The title has no lower-case letters and has an all-capital word of four or more letters, or two all-capital words, not counting known acronyms and numerals (BBQ, BLT, NYC, II, ...): `PIZZA SAUCE` fires, `BLT`, `7 UP`, `BBQ Chicken` do not. Fix suggested in title case. |
| `title_quoted` | The title, after YAML decoding, starts and ends with a quote mark (`title: "\"Sauce\""`, `title: “Pie”`), which the page shows. Fix: `title: Sauce`. |

Malformed tokens (an unclosed `{` that swallowed text up to a later `}`) are left to
`cooklang::lint`, which reports them as errors. The checks run on what `cooklang::parse` produced
(token spans, quantity and unit split at the first `%`), so they agree with the page.

### Labels (src/service/label_check.rs)

| Code | Meaning |
|---|---|
| `label_spelling` | A tag or category is the same label as an existing one of the same kind, but spelled differently: equal after lowercasing, treating `-` and `_` as spaces and collapsing whitespace (`pantry` while `Pantry` exists, `make ahead` while `make-ahead` exists). The message quotes the spelling to use: the definitions file's spelling for a defined label (always wins), else the winner among the other recipes' spellings plus this recipe's own, by the display-name rule (most recipes; a tie goes to the one that sorts first by code point, capitals first). So only the recipe whose spelling loses is warned (`pantry` against one `Pantry` is warned, that `Pantry` is not), and the sole user of a label never is. The recipe itself is left out of the others at its planned path, at its current path when edited, and by its persistent `id`. In legacy mode a database-only definition that recipes use counts as a used label, not a definition. Exact spellings and different labels (`pasta` / `pasta maker`, a tag and a category with the same name) stay silent. One query per recipe. `line`/`column` point at the label in the front matter or `>>` line. |

### Duplicates (src/service/duplicates.rs)

| Code | Meaning |
|---|---|
| `duplicate_title` | Another indexed recipe has the same title. Titles are compared after normalising (case, punctuation and spacing ignored, `&` read as "and", apostrophes dropped, a leading "Copy of" and a trailing word "Recipe" removed); they match when equal, or when one title minus a trailing copy marker (" 2", " (2)", " copy", " - Copy 2"; a number of one or two digits) equals the other. "Instant Pot Pulled Pork 2" matches "Instant Pot Pulled Pork" and "Homemade BBQ Sauce Recipe" matches "Homemade BBQ Sauce"; a numbered series ("Sourdough Day 1" / "Sourdough Day 2") and "Best Pizza Sauce" / "Pizza Sauce" do not match. The message names the other recipe's title and path. |
| `duplicate_source` | Another recipe's title and this one's agree, one containing the other as whole words after the title normalising above ("Garlic Confit" / "Easy Garlic Confit"; never with an empty title), **and** the recipe's `source`, `source_url` or `url` (a string containing an http(s) link) is the same link as that recipe's after normalising: scheme, `www.`/`m.`, host case, trailing slash and fragment ignored; tracking parameters (`utm_*`, `fbclid`, `gclid`, `si`, ...) and YouTube's `t`/`feature` removed; other query parameters kept and sorted; `youtu.be/ID` read as `youtube.com/watch?v=ID`, and every address of one video the server reads (docs/DRAFTS.md, "Video") as its canonical address, so a Facebook `/reel/ID` and `/watch/?v=ID` are the same link. A home page, an `@name` path (except a TikTok `/video/` link), a one-segment path on a social site (Instagram, YouTube, TikTok, Facebook, Pinterest, X, Threads) and YouTube `/c/`, `/channel/`, `/user/` pages never match: they name an author, not a recipe. The title condition is there because one video or page can hold several recipes, each saved with the same link: the add-recipe flow gives every pick from a multi-recipe video the video link plus `&t=<start>s`, and every pick from a page that lists several recipes the page link. Two picks ("Garlic Confit" and "Chimichurri" from one video) stay silent; the same recipe saved twice from one link warns. The rule is modelled on how the add-recipe flow recognises a recipe already saved (`same_recipe` in `src/service/draft.rs`, which uses plain substring containment and its own title key and link normaliser); keeping `t` would only separate video picks, not recipes from one page. The message names the link and the other recipe's title and path. |

Both are computed by one query per recipe, which reads `path, title, source` and only the string
values of metadata keys that normalise to `source`, `source_url` or `url`, for the indexed recipes
those rules can match, except the one being edited (`editing_path`; after a create, the new file):
the index keeps each recipe's normalised title keys and source links (index format 10), so the
query finds through indexes the recipes with an equal title key or a shared link, and the same
comparison as on every recipe runs on those (the same warnings, in the same order). The planned path is not
excluded, so retitling a recipe onto another recipe's title warns. Comparison runs in Rust; at most
three other recipes are named per code, with no position (`line`/`column` null). A database error
gives no duplicate warnings. A check on ingredient overlap was left out: variants of one dish share
most ingredients, so it could not be made precise.

### References (src/service/ref_check.rs)

A reference to another recipe is an ingredient whose name starts with `./` or `../`
(`@./danish-dough{1%batch}`, `@../sauces/hollandaise.cook{150%g}`). As in Cooklang, the path is
relative to the folder of the referring recipe and `.cook` is optional; a path that climbs above the
repository root, or that is not a recipe path (`./`, a hidden component), names nothing. One warning
per distinct reference, at its first use; a reference to the recipe itself is not reported.

| Code | Meaning |
|---|---|
| `reference_missing` | The reference names no indexed recipe, e.g. `"./custard" names no recipe in the collection (looked for pastry/custard.cook); ...`. Fix the path or write the ingredient without `./`. |
| `reference_outside` | The path climbs above the repository root (`@../../x{}` in a top-level or one-folder-deep recipe). |

Positions: `line`/`column` point at the reference's first use in the text.

**In the API.** In the recipe detail (`GET /api/recipes/{id}`, and the `recipe` of a mutation
result) and in the preview, every ingredient keeps the parser's fields; `name` stays the text as
written (`./danish-dough`), because scaling anchors, renames and merges, and the ingredient index all
key on it. A reference also carries `reference`: `{path, id, slug, title}` of the target recipe, or
`null` when the path names no indexed recipe. Ordinary ingredients have no `reference` field.
Resolution is one query per recipe. The web UI shows a resolved reference as the target's title
linking to it, and an unresolved one as its path in plain text.
