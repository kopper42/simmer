# Changelog

All notable changes to Simmer are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the version numbers follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html). How a release is made, and how
the image tags follow from the version, is in [docs/RELEASING.md](docs/RELEASING.md).

Each release has an **Upgrading** note when there is something to do or to know before
running it on existing data. Read the notes of every release you pass.

## [Unreleased]

### Added

- **Simmer says that it can be installed as an app.** The menu has "Install app" where the
  browser allows it. In Chrome, Edge and Samsung Internet it opens the browser's own install
  dialog. On an iPhone or iPad, where Apple offers no install dialog, it opens the steps:
  Share, then Add to Home Screen, then Add. On a phone the shopping list also shows a card
  "Keep Simmer on your home screen" once, with "Install" and "Not now"; either button ends it
  for good on that device. Browsers with no way to install (Firefox, Safari on a Mac) and the
  installed app itself show neither the item nor the card.
- **The recipe list on Home reaches every recipe.** It showed the first 100 and said "showing
  the first 100"; the rest could only be found by searching or filtering. Now the next 100
  come in as you scroll near the end of the list, or with "Show more" under it, and the line
  above the list says "Showing 200 of 250 recipes" until all are there. Back from a recipe
  returns to the same place in the list, with as many recipes as before; that place is also
  kept now when the list had to be loaded again and the recipe page had been scrolled.
- **The cart in the top bar shows how much is left to buy.** While the default shopping list
  has lines that are not ticked, their number is in the corner of the cart icon and beside
  "Shopping list" in the menu. An empty or fully ticked list shows no number. It follows
  ticks at once, lines added from a recipe within a moment, and changes from another device
  at the next page change.

### Changed

- **Every picture gets a small thumbnail, so Home loads faster.** Recipe cards show a
  picture's thumbnail when it has one, but only pictures added in the editor or made by AI
  had one; a picture from a web page, a video, an import, the MCP tool `images_upload` or a
  push to the git server was loaded in full on every card, sometimes several megabytes. The
  server now makes the thumbnail (a JPEG of at most 480 pixels) whenever a picture comes
  without one; the picture itself is stored as it came. A picture that is already that small
  needs none, and one that cannot be read is kept without one, as before. New command
  `simmer make-thumbnails` makes the missing thumbnails of the pictures already in the
  collection, in one commit ([docs/IMAGES.md](docs/IMAGES.md#thumbnails)).
- **Adding a recipe to the shopping list no longer waits on the AI model.** The dialog used to
  show "Updating…" for up to four seconds at every change when a food had no known aisle. The
  server now remembers what the model said (in memory, until a restart), waits two seconds at
  most, and lets a slow answer arrive in the background: the dialog then fills the aisles in
  quietly, with "Add" usable all the while. After a failed call the model is left alone for a
  minute. The dialog also opens with one request less, and a preview no longer re-reads the
  cart's number. `Preview` has two new fields, `suggesting` and `skip_staples_default`
  ([docs/SHOPPING_API.md](docs/SHOPPING_API.md)).
- **The shopping list knows the aisle of many more foods** (Asian, Indian, Mexican and Middle
  Eastern pantry, baking, cuts of meat, fish), so adding a recipe rarely needs the AI model.
  Some wrong guesses are fixed: "crushed red pepper" is a spice, "cashew butter" is not dairy.
- **Edit is a button on the recipe page.** A pencil between Ask and the "More actions" menu
  opens the editor in one step; its name is the tooltip. Edit is no longer an item of the
  menu, which keeps Delete.
- **The way back is an arrow in the top bar.** Every page that had a link such as "All recipes"
  above its title now shows it as an arrow at the left of the top bar, before the Simmer mark; its
  tooltip says where it leads. The bar stays on screen, so the way back is always in reach, and
  the page starts with its title. On a recipe with a picture the title is level with the top of
  the picture, with Ask, Edit and the menu at its right. On a phone the bar shows the mark without the
  word "Simmer" while the arrow is there.
- **The steps of setup are a menu on the left.** "More options" on the setup screen lists
  its nine steps down the left side, and any of them can be opened at once; before, they were
  a row above the step and a later step opened only after the ones before it. "Finish setup"
  still checks every step and opens the one with something missing. "Back to quick setup" is
  under the menu. On a narrow screen the menu stays above the step, and on a phone it shows
  the open step alone.

### Fixed

- **A recipe leaves the shopping list once its last line is gone.** After every line of a
  recipe was ticked and the cart cleared, the recipe stayed under "Recipes on this list" with
  no lines, and adding it again the next week only raised its servings and put nothing on the
  list. Now a recipe leaves the list by itself when none of its lines is open or ticked any
  more: when the cart is cleared, when its last line is deleted, or when that line is deleted
  in the linked app. Its lines deleted earlier go with it, so the next "Add to list" adds the
  recipe as new, with all its lines. A recipe with a sub-recipe stays while either has a line
  left. Unticking a line still works until the cart is cleared. Deleting the last line of a
  recipe can still be undone; the line then comes back as a line of its own. The answers of
  clear-checked and of deleting a line name the recipes that left in `recipes_removed`
  ([docs/SHOPPING_API.md](docs/SHOPPING_API.md)). A recipe left empty earlier goes at the next
  clear or deleted line.
- **Cookware whose name starts with a number is shown as cookware.** A step such as "butter a
  #9-inch springform pan{}" showed the raw text on the recipe page; it now shows "9-inch
  springform pan" as cookware, as the sample cheesecake, apple pie and apple crisp intended.
  Such a name needs the braces, so a bare "#1" in a sentence ("my #1 tip") is still plain text.
- **The list of names under Tags or Categories no longer flickers while typing.** In the
  editor, every letter typed in either field asked for a new preview, although a name is not
  part of the recipe until it becomes a tag; the preview painted again beside the open list
  and the browser redrew the list. The preview now waits until the name is added.
- **A test of the "server cannot be reached" banner failed now and then.** Since 0.1.0-rc.9 a
  recipe page asks for the recipe list alongside the recipe; the test failed the recipe's
  request only, and when the list's answer came second it took the banner away. The test now
  fails every request, as an outage does. The program is unchanged.
- **The status document said the test workflow had never run on a runner.** It runs on
  GitHub's runners for every push, tag and pull request; only the Forgejo copy is untried.
  [docs/STATUS.md](docs/STATUS.md) says so now, and that `scripts/install-release.sh` is in
  use on one systemd server.
- **The install guide for assistants covers a machine that has only root.** An assistant
  that followed [docs/AI_INSTALL.md](docs/AI_INSTALL.md) from source on a new Debian
  container had to ask how to run the service, because the guide knew only a service of the
  person's own user. It now gives the system service for that case, `apt update` before the
  packages, and the rustup command to run as written.

### Upgrading

- Pictures already in the collection keep loading in full until they have a thumbnail. Run
  `simmer make-thumbnails --dry-run` to see which would get one, then `simmer make-thumbnails`
  once (under systemd `sudo simmer-admin make-thumbnails`; with Docker Compose
  `docker compose exec simmer simmer make-thumbnails`): it adds them all in one commit and the
  lists use them at once. Nothing else to do;
  the database and the index format do not change.

## [0.1.0-rc.9] - 2026-12-19

A release candidate for 0.1.0: what changed since 0.1.0-rc.8. The database changes (see
**Upgrading**).

### Added

- **Start a timer of any length.** A timer button in the top bar opens "Start a timer": tap a
  preset (1 minute to 1 hour) to start at once, or enter hours, minutes and seconds (up to 24
  hours) and an optional name. On a phone it opens from the bottom of the screen, and
  on a screen narrower than 360px it is an item of the menu. Cook mode has
  the same button in its bar. The timer belongs to no recipe and runs in the timer dock like
  the others; when it is done, "Start again" runs it again for the same time. Any number can
  run at once.

### Changed

- **A finished timer keeps ringing until you see it.** The alarm (three beeps and a vibration)
  now repeats every 5 seconds until the timer is dismissed, started again or given another
  minute, for up to a minute; before, it beeped once. This holds for the timers of recipe steps
  too. Timers still ring only while the tab is open, and not on a locked phone.
- **The tab title shows the timers.** While a timer runs, the browser tab's title starts with
  the time left of the timer that ends first ("7:29 · Garlic Pasta · Simmer"), and with "Timer
  done" while a finished timer is in the dock, so a timer can be followed from another tab.
- **A quieter screen: three controls are icons now.** "Shopping list" in the top bar is a cart
  icon like the timer beside it, and on the home page "Select" (now named "Select recipes") and
  the Cards / List switch are icons at every width. Each shows its name as a tooltip, and screen
  readers read the same names. On a phone nothing moves: the shopping list is still in the
  menu.
- **By weight has fewer lines under the ingredients.** Its two settings, "Liquids" and
  "Small spoon amounts", are now in a small "Weight options" menu (an icon of two sliders)
  just left of the "By weight" toggle, shown while it is on. The note about estimates under the
  list is one short line, and the lines "Dry ingredients only" and the small spoons checkbox are
  gone from there. The choices themselves are unchanged and still remembered in the browser.
- **"Add to list" has its own icon,** a cart with a plus, so that it is not mistaken for the
  plain cart in the top bar, which opens the list.
- **"Variation" moved into the recipe's menu.** The button beside Ask is gone; "Make a
  variation" is now the first item of the "…" (More actions) menu of a recipe, under the same
  conditions as before. On a phone the row above the title no longer wraps. Ask → "Make this a
  variation" is unchanged.
- **Faster indexing, saves, reads and web navigation.** A new migration drops four unused index
  tables (`cookware`, `steps`, `timers`, `recipe_images`) and adds read-path indexes for
  ingredients, labels and shopping lists; single-recipe saves start fewer Git processes and
  release the repository lock before indexing; concurrent session checks share one database
  read; saved picture thumbnails carry a `?v=` content hash so browsers cache them immutably;
  release builds enable thin LTO, HTTP/2 cleartext (h2c) and CSS minification; and the web UI
  keeps recent lists, recipes and weight conversions in memory for instant back-navigation and
  cook-mode transitions while updating shopping ticks in place.
- **A recipe title of two lines is split evenly.** On Home, a title that just misses one line
  no longer leaves a single word on the second line ("Best Damn Instant / Pot Pulled Pork").
  Browsers from before 2024 show it as before.

### Fixed

- **The upgrade drill passes between two releases with the same database.**
  `scripts/compose-drill.py --scenario upgrade` expected every upgrade to change the database,
  and failed between 0.1.0-rc.7 and 0.1.0-rc.8, which do not differ there. It now reads the
  last applied migration before and after the upgrade and checks what
  [docs/INSTALL.md](docs/INSTALL.md#going-back-a-version) says for that case: with a change,
  the copy, the refusal and the way back; without one, that the older version starts on the
  same data and nothing is lost.
- **Shopping list pool deadlock under concurrency.** Shopping reads and writes now run their
  density and outbox lookups on the connection or transaction they already hold instead of
  taking a second connection from the pool, and Postgres looks up shopping recipe revisions
  with an indexed `uuid[]` check instead of casting `id::text`.
- **The third-party notices list the crates of this release.** `THIRD_PARTY_NOTICES.txt` had
  not been written again after the performance work added crates.

### Upgrading

- The database changes at the first start (migration 0019, SQLite 0010): four tables of the
  search index that nothing read are dropped and indexes are added. Nothing to do on the
  data, and no recipe is reindexed. Recipes, accounts and shopping lists are not touched.
- As with every new migration, an older version (0.1.0-rc.8 or earlier) does not start on the
  upgraded database without the dump or copy taken before the upgrade. A SQLite database is
  copied by the server before it changes; with PostgreSQL, take a dump first. Going back is
  described in [docs/INSTALL.md](docs/INSTALL.md#going-back-a-version).

## [0.1.0-rc.8] - 2026-12-18

A release candidate for 0.1.0: what changed since 0.1.0-rc.7. The database is unchanged.

### Added

- **Instructions for connecting Home Assistant.** With sign-in on, the "Connect an AI
  assistant" dialog has a "Home Assistant" entry under "Sign in with your account": the four
  steps in Home Assistant, with this server's address filled in. A new page,
  [docs/HOME_ASSISTANT.md](docs/HOME_ASSISTANT.md), has the whole set-up: the client at the
  sign-in provider, Simmer's settings, certificates from a CA of your own (Home Assistant
  refuses a CA certificate whose Basic Constraints are not marked critical; the page shows how
  to sign such a certificate again without replacing anything else), and what to do when it
  does not work. Home Assistant 2026.12 was tried against Simmer with Authelia.
- **By weight can weigh small spoon amounts too.** A checkbox under the ingredient list,
  "Small spoon amounts too (teaspoons)", off by default and remembered in the browser, also
  turns teaspoons into grams, down to 1/16 tsp. Grams below 10 are then shown to two significant
  figures (0.38 g, 1.5 g), as precise as the weight table is; pinches and dashes stay as written.
  The Scale sheet and cook mode follow it, and with it a recipe of only teaspoons gets the "By
  weight" toggle too.
- **More ingredients can be weighed.** The weight table now knows ground mustard, cayenne, red
  pepper flakes, ground cloves, allspice, coriander and cardamom, dried thyme, basil, rosemary,
  sage, dill and parsley, Italian seasoning, celery, garlic and onion salt, and liquid smoke (a
  liquid). Fresh herbs are not matched by the dried entries.
- **Plain kosher salt shows its weight by brand.** Diamond Crystal and Morton kosher salt differ
  by a factor of 1.7, so "kosher salt" stays in spoons with a line under it: "by brand: Diamond
  Crystal ≈ 5.6 g · Morton ≈ 9.6 g". A recipe that names the brand converts as before.

- **Home has a menu for the tags that are in no group.** With tag groups set up, a tag that no
  group holds could only be found through search. Those tags now share a last menu, "Other
  tags", in name order, with the same counts as the other menus. `GET /api/facets` carries them
  as `other`.
- **Assistants can sign in with a person's account (experimental).** Sign-in is new and little
  used so far, and is marked "Experimental" on the settings page: expect rough edges, and its
  settings may still change. Besides the shared access token, `/mcp`
  can accept access tokens from an OIDC provider of your own (Authelia, Authentik, Keycloak and
  the like): what an assistant may do then depends on the person who signed in (by scopes and
  by the person's groups, never more than `mcp.mode`), and changes are recorded under that
  person (`oidc:<sub>`, or a name claim) instead of `bearer`. This is what Home Assistant's MCP
  integration needs. Simmer runs no sign-in and stores no tokens; it checks the provider's JWT
  access tokens and publishes where to sign in (`/.well-known/oauth-protected-resource/mcp`).
  New settings `[mcp.oidc]`, off by default; with them off nothing changes. An administrator
  switches sign-in on and names the provider on the settings page, in "Sign in with an OIDC
  provider", without a restart; a few settings for special cases (`discovery_url`, `jwks_url`,
  `allowed_algs`, the key cache times, `clock_skew_secs`, `allowed_clients`, `require_https`,
  `allow_insecure_provider`) are read at start only and changed in the config file.
  `mcp.oidc.audience` defaults to the address of `/mcp`. The Test button tries the values of
  the form before they are saved, and its empty fields show an example.
  `mcp.oidc.shared_token = false` switches the shared token
  off while sign-in is on. The "Connect an AI assistant" dialog shows the sign-in.
  The form asks which provider is used (`mcp.oidc.provider`: Authelia, Authentik, Keycloak or
  Pocket ID, or another one), shows what to set up there, and fits its examples, the default of
  `mcp.oidc.scopes_advertised` and the notes of the Test to that provider; the choice does not
  change how a token is checked. It asks "Who decides what an assistant may do?": the person's
  groups (recommended), the scopes the provider gives the app, or both. Under "Recent sign-ins"
  it lists the last sign-in tokens the server judged, with the reason of a refusal
  (`GET /api/mcp/oidc/recent`, for an administrator). Only access tokens open `/mcp`: a token
  that is not marked `at+jwt` must carry a `scope` claim, so an ID token is refused. Set-up,
  with Authelia, Authentik, Keycloak, Pocket ID and Home Assistant:
  [docs/MCP.md](docs/MCP.md#sign-in-with-an-oidc-provider).

### Changed

- **A draft opens with its suggested category and tags already filled in.** The labels a draft
  suggests from the ones you already have used to wait as small "add" chips under the fields,
  below the first screen, and were easy to miss. They are now in the Categories and Tags fields
  when the draft opens, marked with a dashed outline, and the notice above the form names them
  with a "Remove all" button. Remove one with its ×; it goes back to being an "add" chip. This
  is the editor only: the API, the MCP tool and the import of many addresses still keep the
  suggestions apart from the recipe's own labels.
- **A video's hashtags become labels only when they name one you already have.** A draft from
  a video used to take whatever hashtags the caption carried as new tags (`easyrecipe`, `fyp`).
  Now a hashtag in the video's title, description or pinned comment that names an existing
  category or tag is put on the draft in your spelling, and every other hashtag is left out.
  Names are compared without case, spaces, `-` and `_`, so `#MealPrep` gives "meal-prep", and a
  singular matches its plural, so `#soup` gives "Soups" and `#desserts` gives "Dessert".
  Members of the tag groups count even when no recipe uses them yet. A hashtag that only implies
  a label (`#healthyrecipesfordinner` for "Main Course") is not applied; the AI may offer that
  label among the suggested tags and categories instead. Tags made from hashtags by earlier
  drafts stay until you rename, merge or delete them.
- **The sample recipes no longer come with a "Course" tag group.** Its tags (breakfast, soup,
  bread, dessert) repeated the samples' categories, so the Home screen offered the same choice in
  two menus. Those four tags are gone from the samples; brunch, roast and component stay as tags
  without a group. A collection that already imported the samples keeps what it has: remove the
  group with `PUT /api/tag-groups` or by editing `recipe-taxonomy.json`.
- **On a phone, Home's filter menus are behind one Filters button.** With tag groups set up, the
  row of menus took up to four lines of a phone's screen. Under 600px wide it is now one line: a
  "Filters" button with the number of chosen filters, then a chip for each chosen filter, which
  removes it. The button opens a sheet with every menu as a section of chips with their counts
  and the Variations switch; the choices there update the counts and "Show N recipes", and are
  applied together when that button is pressed. Wider screens keep the row of menus.
- **A recipe drafted from a video gets the dish's name as its title, not the video's headline.**
  A headline or caption written to attract viewers ("600 calories 67g protein ... makes 10
  meals!") is no longer copied as the title: the model keeps only the dish's name from it, or
  takes the name the description or the speaker gives, or writes a short plain name. When the
  title differs from the video's, "Things to check" says so and names the video's title. A
  title that starts with a lowercase letter gets a capital first letter.
- **Pictures from xAI and OpenAI no longer start with a refused request.** xAI's
  `grok-imagine-image` refuses `size` and OpenAI's gpt-image models refuse `response_format`,
  so each picture cost one refused request before the one that worked. Their presets now leave
  those fields out from the start (new preset fields `picture_no_size` and
  `picture_no_response_format` in `ai-providers.toml`, shown as `picture_quirks` in the
  settings API). For any other service, a field that was refused and then left out to make a
  picture is left out of later requests too, until the server restarts or a picture setting
  changes; nothing about it is stored.
- **Building from source asks for Rust 1.100 or newer.** `Cargo.toml` now names the Rust
  release the project is built and tested with (`rust-version`), so an older toolchain is told
  so instead of failing on some line. `dev/cargo.sh` uses that release too
  (`rust:1.100.1-bookworm`) instead of whatever stable Rust is newest. Images and release
  archives are built as before.
- **The AI settings Test now proves the setup.** It used to check only that the endpoint
  answers and lists the model's name, and some servers (llama-swap behind a proxy) list names
  they do not serve. "Test the AI endpoint" now gives the text model a small task with a known
  answer and the model for pictures a test picture to read, in the form Simmer uses later. It
  also tries the second address, and ends with what is ready and what will not work, by
  feature. A failure shows the server's own words. The model chooser shows the models that fit
  each field, says what each is for, and tries a text or vision model as soon as it is picked.
  The picture endpoint has a "Make a test picture" button that makes one small picture and
  shows it. A line says when the models were changed and not tested since.
- **A model listed with a prefix that the server only serves without it now works from the
  chooser.** Some servers list `org/model` but answer only to `model`. The Test now tries the
  name without the prefix; the chooser then puts that name in the field and checks it again,
  and "Test the AI endpoint" offers a button to use it.
- **Each AI model has its own Test, and picking a model tests it.** The one Test for the whole
  group is replaced by a "Test" button beside the model for text, the model for pictures and
  video, the second address and the picture model, with the answer under that field. Picking a
  model in the chooser closes it and tests the model under its field. A line at the end of the
  AI section says which features are ready, which will not work, and which are not tested yet,
  and a changed field says "Not tested since the change". Whether the endpoint answered with
  its list of models is shown as a check under the model fields. The model fields lost their
  dropdown arrow, which offered the same names as "Choose…" with nothing to tell them apart.
- **The AI tests run one at a time and show how long they have waited.** Testing the text
  model and then the vision model, or picking twice in a row, used to ask a server that holds
  one model at a time for two models at once, and a llama-swap server could get stuck swapping
  them. A test now waits for the one before it and says so, a newer pick replaces a waiting
  one, and a running test shows its seconds so far and the time limit.

### Fixed

- **Tags and categories with a hyphen can be chosen in Home's filter menus.** A name with a
  hyphen or an underscore ("make-ahead", "one-pot", "gluten-free") was always counted as 0
  recipes, so its option was greyed out and could not be chosen, although recipes carry it.
  The counts now match the name the way the recipe list does.
- **Adding a recipe without the AI features says what is going on.** On a server where
  anybody may add recipes and the AI features are switched off or not set up, a web address
  that needs the AI (a video link, or a page without recipe data) was answered with "You are
  not logged in, or your session has expired", although logging in would not have helped.
  The server now gives the real reason (403 `feature_off`, 503 `unavailable` or 422
  `no_recipe_found`) and keeps "log in" for the case where a login would let the visitor use
  the AI. In the web UI, "From a web address" says before the attempt that only pages that
  carry recipe data can be read and that other pages and video links need the AI features;
  the pages of "From text" and "From a picture" give the true reason (switched off or not
  set up, a login is needed, or not allowed) with a "Log in" button where it helps; and
  Import, "From web addresses", no longer promises that the AI model reads a page without
  recipe data when it cannot.
- **Import from web addresses no longer uses the AI model for someone who may not use it.**
  The import needs only the permission to add recipes, and it sent every page without recipe
  data to the AI model, also for a visitor without the AI permission (access group `ai`). On a
  server where anybody may add recipes, somebody who was not logged in could spend the model's
  time that way. Such a batch is now read without the model: the pages that carry recipe data
  are read, and every other address is a failed item that says it needs the AI model. The
  Import page says so before the addresses are read, with a "Log in" link where logging in
  would help.
- **A logged-in user's import from web addresses works where anybody may add recipes.** On
  such a server the progress of the batch was answered with "no such batch of web addresses"
  to the logged-in user who had started it, because the server did not look at the login for
  a read that everybody may make, and took the user for a visitor. The same held for the text
  of a recipe in the import preview, and for the progress of a picture made by AI where
  changing recipes and the AI are open to everybody. The server now looks at the login for
  these reads.
- **The first web pages fetched after a start no longer lose part of their time limit.**
  The first fetch of a page or a page's picture sets up the server's connections for web
  pages, and that time counted against the page's time limit
  (`SIMMER_DRAFT_FETCH_TIMEOUT_SECS`). Several fetches arriving at once each did that work for
  themselves, which made it many times slower. It is now done once, and the time limit starts
  after it. On a running server this was about a tenth of a second; in the test suite, where
  many fetches start together, it was 3 to 4 seconds and made two timing tests of the import
  from web addresses fail now and then.
- **Pictures made by AI work with OpenAI's gpt-image models.** They refuse `response_format`
  (they always answer in base64) with 400, and Simmer asked again only without `size`, so every
  picture failed. A 400 or 422 is now asked again without the field the refusal names (its
  `error.param`, else one its message mentions), else `size` and then `response_format`, at
  most once per field. The error's `type`, `code` and `param` are now logged, so such a
  refusal can be read in the log; its message is still never logged.
- **Three things that failed on a contributor's machine and not on ours.** The test of
  redirects to forbidden addresses no longer depends on what `localhost` resolves to on the
  host; the test of the setup screen's database check passes on a PostgreSQL server that
  accepts any password (`trust`); and `examples/ui_server.rs`, the server of the browser
  tests, compiles on Rust older than 1.100. Simmer itself is unchanged by these.
- **Recipes written with "c", "T" and "t" scale and convert to weights.** "1/4 c" is read as a
  cup, a capital "T" as a tablespoon and a small "t" as a teaspoon. Before, such recipes had no
  "By weight" toggle and these amounts did not convert between units.
- **Units with an abbreviation point are read** ("1/2 c.", "1 tbsp.", "4 oz.", "2 fl. oz."):
  they scale and convert to weights like the same unit without the point.
- **An eighth and a sixteenth of a spoon are shown as fractions** (1/8 tsp, 1/16 tsp), not as
  0.13 and 0.06.

## [0.1.0] - not released yet (release candidates 0.1.0-rc.7 to 0.1.0-rc.9)

The first public release. This entry summarises what exists.

### Added

- **A published image and release files.** Each release is published as
  `ghcr.io/kopper42/simmer:<version>` (amd64), with its compose files attached to the GitHub
  release. The quick start downloads one compose file and starts it: no clone and no build
  ([docs/INSTALL.md](docs/INSTALL.md#1-compose)). `THIRD_PARTY_NOTICES.txt` lists what the
  image contains, also inside it in `/usr/share/doc/simmer/`.
- **Backing up and restoring a whole installation.** INSTALL.md section 4 says what there is to
  keep, the three ways to back up, and the commands for a full backup and restore with SQLite
  and with PostgreSQL, history, settings and secrets included.
- **Ask about the app.** The Ask button on Home now also answers questions about using Simmer
  ("how do I scale a recipe?", "where are deleted recipes?"). The model gets a short guide to the
  web UI with each question, covering only the features this server offers.
- **Share a recipe.** "More > Share" on a recipe sends a copy of it to someone outside the
  home network, where a link to Simmer leads nowhere: as plain text (with the main picture, where
  the phone can share files) through the phone's share sheet, as text copied to the clipboard,
  or as a PDF of the printed page without the code and address of this server. The text is
  what the page shows, by weight when the page shows weights. Shared with the picture, the
  text is also copied, to paste where an app sends the picture alone. Nothing changes on the server
  ([docs/UI_HANDBOOK.md](docs/UI_HANDBOOK.md#share-recipe-page)).
- **"Open on phone" follows the page you are on.** The menu item that was "QR code" now says
  what it is for. Opened on a recipe it shows a code of that recipe, opened on a shopping list
  a code of that list, each with a switch to the home page; anywhere else it shows the home
  page as before. The name is shown under the code, and "Print label" prints the code, 30 mm
  wide, with that name under it: a label for the freezer container or the jar a recipe belongs
  to.
- **A printed shopping list leads back to the list.** The paper ends, right under the last
  line, with a small QR code of the list's address on this server, the address written out,
  and when it was printed ("Printed 12 December at 17:49"). A phone that scans it opens the
  list as it is now. Nothing changes on screen
  ([docs/SHOPPING_LISTS.md](docs/SHOPPING_LISTS.md#36-sending-a-list-and-in-the-store)).
- **The picture key is checked, shared and named when it is refused.** "Test the AI
  endpoint" and "Test the picture endpoint" now check the key where the provider can tell:
  OpenRouter lists its models without a key, so its key is asked about at `GET /key` (a new
  preset field, `key_check_path`). Where the key cannot be checked, the picture test says so
  instead of passing as if it had been. A picture endpoint with no key of its own at the same
  address as the AI endpoint (`ai.base_url`) now uses that endpoint's key, also after a change
  in Settings; the key is never sent to another address, and Settings says when this applies.
  When the picture service refuses the key (401 or 403), the picture fails with the code
  `picture_key_refused` (still 502) and the page says "The picture service refused the key",
  without "Try again" ([docs/IMAGES.md](docs/IMAGES.md), [docs/SETUP_API.md](docs/SETUP_API.md#ai)).
- **Shopping lists.** A list for the household, off until an administrator switches it on
  (Settings, Shopping lists, or the setup screen). "Add to list" on a recipe shows what would
  be added at the servings chosen and adds it; the same food from several recipes is one line
  with the amounts added up (cups with cups, grams with grams, and volume with weight through
  the density table of weight conversion); what cannot be added without a guess is asked
  once and remembered. Lines are sorted by the aisles of the store, which can be reordered;
  staples (salt, oil) are left out and suggested, and a food can be marked as a staple where
  it is seen: on a line of "Add to list", or on a line of the list; a ticked line stays bought
  when a recipe changes. Lists can be typed into, pasted into, copied as text and printed. Two new access
  groups, `shopping_read` and `shopping_write`, say who sees and changes them. The lists are
  in the database, not in Git, and are part of the backup
  ([docs/SHOPPING_LISTS.md](docs/SHOPPING_LISTS.md), [docs/SHOPPING_API.md](docs/SHOPPING_API.md)).
- **The shopping list where the server cannot be reached.** A new setting, `[shopping]
  offline` (Settings, Shopping lists, "Use without a connection"), off by default. With it on,
  a phone that has opened Simmer keeps the page and a copy of the shopping lists, and shows
  them in a shop where the server at home cannot be reached, with the time of the copy above
  the lines. Lines can be ticked and unticked there; the ticks are kept on the phone and sent
  when the server is reached again (the last tick to arrive wins). Nothing else can be changed
  without the server. It needs https with a certificate the phone
  trusts. A copy is deleted after 7 days without the server, at logout, and when another user
  logs in; switching the setting off cleans every phone the next time it reaches the server.
  Recipes are not kept. A new address, `GET /sw.js`, serves the service worker
  ([docs/SHOPPING_LISTS.md](docs/SHOPPING_LISTS.md), section 8a, with what a phone needs).
- **Shopping lists in other apps.** An administrator can keep each list in sync with a to-do
  list of Home Assistant, with a task list on a CalDAV server (Nextcloud, Radicale; phones
  then show it in their reminder or task app), or send it to a webhook after every change.
  Ticks, new items and changes made there come back
  ([docs/SHOPPING_DESTINATIONS.md](docs/SHOPPING_DESTINATIONS.md)).
- **Shopping lists over MCP.** 22 tools (`shopping_lists_*`, `staples_*`, `aisles_*`) read
  and change the lists; they are listed only while shopping lists are on
  ([docs/MCP.md](docs/MCP.md#shopping-lists)).
- **Settings, Logs.** Administrators can read the server's recent log lines in Settings:
  filter them by level, search them, follow new lines as they come, and copy or download
  them. The server keeps its last 2000 lines (about 1 MiB at most) in memory for this; they
  are lost at a restart, and the journal or `docker logs` stays the full record. Log lines
  no longer name the address of an AI endpoint with its query or user name, nor the whole
  address in the text of a failed request (`GET /api/settings/logs`,
  [docs/SETUP_API.md](docs/SETUP_API.md#logs), [docs/OPERATIONS.md](docs/OPERATIONS.md#14-logs)).
- **More even recipe cards.** On Home, a long title stops after two lines (hover shows all of
  it), a card's labels keep to one line with "+N" for the rest, and a recipe without a
  description shows its first ingredients instead. A recipe summary carries them as
  `ingredient_names` ([docs/MCP.md](docs/MCP.md)).
- **Test the picture endpoint.** The picture part of the AI settings has its own Test button.
  It checks the address, the key and that the picture model is listed, without making a
  picture, and fills the model chooser with the models it found.
- **The AI settings list the models an endpoint offers.** Each model field (text, pictures
  and video, and the picture model) has a "Choose…" button. It opens a dialog with the
  endpoint's models, a box to narrow the list, and the model in use marked. The list is read
  by itself when the AI settings are opened, when the address or key was changed and when a
  provider is picked, without sending anything to a model. A name can still be typed.
  `POST /api/settings/test/ai` and `POST /api/setup/test/ai` take `list_only` and
  `kind: "pictures"` for this, and pass on up to 2000 model names instead of 200
  ([docs/SETUP_API.md](docs/SETUP_API.md)).
- **More picture providers.** "Picture provider" now also offers Google Gemini and OpenRouter,
  beside OpenAI and xAI. A preset can say where its provider makes pictures and lists its
  picture models (`picture_path`, `picture_models_path` in `ai-providers.toml`); OpenRouter's
  are `images` and `images/models`. A picture request that is refused with 400 or 422 is sent
  once more without `size`. None of the four has been tried against the real provider.
- **Provider presets for hosted AI models.** The AI settings have a Provider list (Anthropic,
  Google Gemini, Mistral, OpenAI, OpenRouter, xAI) that fills in the address and says where
  to get a key. Only the fields are filled in: the saved settings are the plain address, key
  and model as before, so nothing needs migrating. `ai-providers.toml` in the data directory
  adds, replaces or hides presets; a file that is not valid is logged and shown on the
  settings screen, and the built-in list is used. A preset can name request fields its
  provider refuses (`no_temperature`, `no_response_format`), which the AI client then leaves
  out for that address; the built-in presets name none yet. `GET /api/settings` and
  `GET /api/setup/state` carry the list as `ai_providers`
  ([docs/MCP.md](docs/MCP.md#provider-presets),
  [deploy/ai-providers.example.toml](deploy/ai-providers.example.toml)).
- **A variation for one use, and replacing the original.** The Variation sheet has a second
  button, "Use once": the AI variation opens as a temporary, read-only recipe with cook mode,
  timers and print, kept only in the browser it was made in, for 7 days or until it is
  discarded. Nothing is saved on the server. The original's page lists it under Variations,
  marked as temporary. The notice above the temporary recipe folds up to its title line and
  stays folded. From the temporary recipe it can still be saved as a new recipe, and
  someone in the Modify access group can replace the original with it: a confirmation shows
  the change line by line, with "Keep the original title" and "Keep the source and author"
  (both ticked), and is refused when the original was changed after the variation was made.
  The original keeps its id, tags, categories, pictures and notes; pictures placed in steps
  are removed, and the confirmation says how many. The replaced version stays in the recipe's
  history. API: the optional `variation_instruction` of `PUT /api/recipes/{id}` and
  `recipes_update` names such a save in the history
  ([docs/DRAFTS.md](docs/DRAFTS.md#variations-of-a-saved-recipe)).
- **Recipes by weight.** A recipe with cups, spoons, ounces or pounds has a small "By weight"
  toggle beside its Ingredients heading. By weight shows the ingredient list and the
  steps in grams, in place; nothing is saved, and every conversion starts from the amounts as
  written. The choice is kept in the browser for every recipe, and cook mode, printing and the
  Scale sheet follow it. Cups and spoons of ingredients the server knows become grams, marked
  "≈" as estimates with the original amount beside them; oz and lb become grams exactly; from
  1000 g an amount is shown in kilograms to two decimals ("1.81 kg", not "1814 g"), and a
  liquid from 1000 ml in litres;
  liquids stay in ml unless "Weigh liquids too" is chosen under the list; counts, fixed amounts and less than a
  tablespoon stay as written. The figures come from a built-in table of about 200 ingredients;
  the server does the arithmetic. Ingredients the table does not know can be looked up with AI
  on request (one call; the model only names a table entry or a density, which the server
  checks) and the answers are kept for everyone. "Keep these weights" writes the grams into
  the recipe after a confirmation that shows what changes; the earlier version stays in the
  recipe's history; nothing else in the file changes. "Save as a copy" makes a new recipe instead, which is not a variation. The
  Cooklang text keeps the replaced volume in the note, `@flour{250%g}(2 cups)`. API: `weighable`
  of `GET /api/recipes/{id}`, `weights` and `lookup` of `POST /api/recipes/{id}/scale` and
  `recipes_scale` (without a target the answer has `cook_as_written`, the stored file with only
  the converted amounts changed), the optional `converted_to_weights` of `PUT /api/recipes/{id}` and
  `recipes_update`, which names such a save in the history; administrators manage the kept
  answers with `GET`/`PUT`/`DELETE /api/admin/densities` ([docs/MCP.md](docs/MCP.md#weights)).
- **Original pictures.** A recipe added from pictures (a photo of a recipe card or a cookbook
  page) keeps those pictures, as a new kind of picture: front matter `source_images`, a list of
  picture paths. They are not the main picture and not the gallery. The picture draft re-encodes
  each picture as JPEG without EXIF or location data, turned upright, with a thumbnail, keeps it
  as a pending upload and returns the paths as `draft.source_images`; a picture that cannot be
  kept is a warning on the draft. The recipe detail, the preview and an old version have
  `source_images`; structured create and update take it (absent keeps, `[]` removes), also over
  MCP. Original pictures count wherever a recipe's pictures do: the per-recipe limit, backup,
  selection download and import, history restore, undelete and the removal of unused files.
  Variations never take them over ([docs/IMAGES.md](docs/IMAGES.md#references),
  [docs/DRAFTS.md](docs/DRAFTS.md)).
- **Conditional reads of the index endpoints.** `GET /api/tags`, `/api/categories`,
  `/api/facets`, `/api/recipes` and `/api/recipes/{id}` send a weak `ETag` and answer a
  matching `If-None-Match` with `304 Not Modified` without querying the recipes, after the
  access check; `Cache-Control: no-cache` (`private` unless reading is open to anyone)
  ([docs/MCP.md](docs/MCP.md#conditional-reads-etag-and-304)).
- **Recipes in Cooklang, kept in git.** Every recipe is a `.cook` file in a git repository,
  which is the source of truth; every change is a commit. The repository is a local one in
  the data directory by default, or one on a git server (ssh or https).
- **Web UI**, built into the program: browse and search, tags and categories with
  definitions and groups, a cooking view, scaling, notes, recipe pictures, colour themes,
  and an editor that warns about problems in a recipe and about likely duplicates.
- **Keep screen on**, in a recipe's More menu where the browser supports it: the screen stays
  awake while a recipe is open, as it already does in the cooking view. On by default; turning
  it off is kept in the browser.
- **Select several recipes on Home.** Select puts checkboxes on the cards; the bar counts
  them and has Select all (every recipe the search and filters match), Clear, Export, Remove
  and Done. **Export** downloads a backup archive with only those recipes and their pictures
  (`POST /api/backup/export` with `{recipes}`; no definitions, never accounts; it goes back in
  through Import). **Remove** shows the server's preview (the recipes, how many pictures go
  with them, warnings about recipes that stay and use one of them as an ingredient or are a
  variation of one, "Download these first") and removes them in one commit, with the pictures
  no other recipe uses. API: `POST /api/remove` (group `remove`, preview and token like the
  other multi-file operations); MCP: `recipes_delete_many`, and `recipes_export` takes an optional
  `recipes` list ([docs/MCP.md](docs/MCP.md#removing-several-recipes),
  [docs/BACKUP.md](docs/BACKUP.md#export-chosen-recipes)).
- **Remove the sample recipes**, a link on the Import page for those who may remove: Home with
  the samples chosen, ready for Remove.
- **Recipe history and restore.** A recipe's More menu has History: every saved version,
  newest first (renames followed), each shown as a recipe with the changes it made. "Restore
  this version" (for those who may modify recipes) saves the old text as a new version; Git
  history is never rewritten, the recipe keeps its id, and pictures removed since are brought
  back. API: `GET /api/recipes/{id}/history`, `GET /api/recipes/{id}/history/{commit}`
  (`?diff=true`), `POST /api/recipes/{id}/restore`; MCP: `recipes_history`,
  `recipes_history_get`, `recipes_restore`.
- **Recently deleted recipes**, for administrators, in Settings: the recipes that were deleted
  and are still gone, newest first (also deletions made by hand or several at once), each with
  Preview and Restore. Read from the Git history, so nothing new is stored and there is no
  migration. Restoring saves the recipe as a new change (op type `undelete`; history is never
  rewritten), keeps its old id unless another recipe has it, brings its pictures back, and asks
  for a new file name when the old one is taken. A deletion made only in a merge's conflict
  resolution is not listed, and entries never expire. API: `GET /api/admin/deleted`,
  `GET /api/admin/deleted/preview`, `POST /api/admin/deleted/restore`; MCP: `recipes_deleted`
  (read-only), `recipes_undelete`.
- **JSON API** for everything the UI does, with a write contract (revisions, idempotency
  keys) that refuses edits based on an outdated copy.
- **MCP endpoint** (`/mcp`, and over stdio) so that AI assistants can read and edit the
  collection with an access token. Off until switched on.
- **Search index** in SQLite (the default, a file in the data directory) or PostgreSQL. It
  is rebuilt from the recipes whenever needed.
- **Search keeps its results while a word is typed.** A partly typed word also matches the
  whole words of the collection that start with it, so `roasti` finds "roasting" and
  `runni` "running", the same on SQLite and PostgreSQL
  ([docs/MCP.md](docs/MCP.md#search)). When no word of the collection starts with it, the
  started ending is finished (`roasti` to "roasting"), so a collection that only says
  "roasted" is found too. The list of words is kept with the index; the first
  start of this version rebuilds the index by itself to fill it.
- **A word of the collection is matched as a whole word.** `pie` finds "pie" and "pies" but
  no longer "piece" or "pierce", `egg` no longer "eggplant", `corn` no longer "cornstarch".
  A word that no recipe has (nor its plural or singular with -s or -es) still matches as the
  start of a word, so `tom` still finds "tomato" and `garl` "garlic". The new form `word*`
  matches every word that starts with it, as every word did before: `pie*` finds "piece"
  too. The same for a left-out word: `-nut` leaves out "nut" and "nuts", `-nut*` also
  "nutmeg" ([docs/MCP.md](docs/MCP.md#search)).
- **Login and access.** Local accounts with a fallback administrator, optionally LDAP.
  Who may read, add, change, remove and administer is set per group, with three presets
  (`kiosk`, `shared`, `private`).
- **Export backup and Import.** One archive with recipes, pictures and tag definitions, and
  optionally accounts. Import previews first, finds recipes that match
  existing ones and never replaces one unless told to. Also as commands.
- **Import from a git repository or a folder on the server**: another Simmer's recipe
  repository (or any repository of `.cook` files), by https, http, ssh or a path, with a
  branch, a folder in it and a user name and token, or a folder inside `import.roots`. It goes
  through the same preview and choices as an uploaded backup. In the web UI and as
  `simmer import --git`; settings `import.git_timeout_secs` and `import.git_allow_private`.
- **Import of other apps' exports**: Paprika (`.paprikarecipes`), Mealie, Tandoor and
  Nextcloud Cookbook exports and schema.org Recipe JSON files are converted to Cooklang
  without AI while the upload is read, pictures included, and then go through the same
  preview and choices. Each converted recipe lists what was guessed or left out. By upload,
  from a git repository or folder, and with `simmer import FILE`.
- **Import from web addresses**: a list of recipe page addresses (typed, pasted in any text,
  or taken from a browser's bookmarks file) is read on the server one page after another,
  the way the Add page reads one address (the page's recipe data without AI, else the AI
  model), while the Import page shows the progress; the recipes then go through the same
  preview and choices, with failed addresses listed. `POST /api/backup/import/urls` and
  `GET /api/backup/import/{id}/progress`; `simmer import --urls FILE`; setting
  `import.urls_max` (50).
- **Sample recipes**: twelve CC0 / public domain recipes with tag definitions, tag groups and
  a picture for each, built into the program. Offered by a tick box on the setup screen and a
  button on the Import page (`POST /api/import/samples`); they go through the ordinary
  Import, never replace or double a recipe, and a second run adds nothing.
- **AI features, off by default**, against any OpenAI-compatible endpoint you name: smart
  scaling, questions about a recipe, drafting a recipe from pasted text, a web page, a
  photo or a video link (YouTube, Facebook, Instagram, TikTok, Vimeo or Dailymotion; public
  videos only), and pictures made by AI. Each can be switched on its own.
- **Scaling by servings, by a factor or to an ingredient amount.** The Scale sheet starts on
  the recipe's servings (with − and + buttons), offers common factors (×½ to ×3) or any factor
  from 0.05 to 20, and still scales to the amount you have of one ingredient. The result
  follows the input as you type. Where smart scaling is on, "Refine with AI" asks the model
  for the same target and marks the amounts it changed. Scaled amounts can be corrected in the
  table before "Save as new recipe". The API and `recipes_scale` take `factor` or `servings`
  as the target, and ranges such as `2-3` now scale at both ends.
- **Smart scaling gives advice and listens to the cook.** "Refine with AI" takes a note such as
  "I have 3 eggs and one 9x13 pan": an amount of an ingredient you have lowers the factor (and
  the result says so); the rest is context for the model. The AI result can suggest changed
  bake times, pan sizes or batches beside the steps, practical measures for awkward amounts
  ("1 large egg plus 1 yolk"; large spoon amounts also get their cup equivalent) and a scaled
  wording of a worded yield. Advice is shown as suggestions and never saved into the recipe.
- **Variations of a recipe**, where Ask and AI drafts are on: "Variation" on a recipe page (or
  "Make this a variation" under an Ask answer) asks the AI for a changed version in your words,
  for example easier on heartburn, vegetarian or with less sugar. It opens in the editor as a
  new recipe with a list of what changed; the original is never changed. The saved recipe
  says which recipe it was adapted from (front matter `adapted_from`) and links to it.
- **Variations are easy to find and to undo**, with or without the AI features: a recipe
  saved as a variation has a "Variation" badge in the recipe list, the list can show only
  variations or hide them, the original's page lists its variations, and the editor shows "Variation of
  <title>" with Remove. A recipe adapted by hand can be linked the same way: "Mark as a
  variation of…" under Advanced in the editor. API: `variation` on every recipe summary, `adapted_from_id` on the
  detail, and the list filters `variation=true|false` and `adapted_from=<recipe>`
  (`recipes_search`, `GET /api/facets`) ([docs/DRAFTS.md](docs/DRAFTS.md#variations-of-a-saved-recipe)).
- **Show or hide variations on Home.** The "Variations" filter is a three-position switch,
  All, Only and Hide: Hide lists only recipes that are not variations (`variation=false` in
  the address, so it can be bookmarked), and the count says "variations hidden".
- **An honest wait while the AI works.** Ask, smart scaling, drafts and pictures made by AI
  say how long the request usually takes ("Usually about 20 seconds, sometimes up to 1½
  minutes."), learned from the last successful calls of the same kind and model, and say so
  when the model has been idle and the first answer will be slower (`ai.idle_cold_secs`,
  300 seconds by default) or when another request runs first. Nothing is asked of the AI
  host, so it works with any endpoint; the history is kept in memory only.
  `GET /api/ai/status` answers the estimate.
- **Substitute an ingredient** from its row on a recipe page, where Ask is on: a small swap
  button opens Ask with "What can I use instead of 240 ml buttermilk here?" filled in and
  chips such as "Dairy free" or "Use what I have" to refine it. Nothing is sent until you
  press Ask.
- **yt-dlp updates from Settings.** Settings, Video import tools shows the yt-dlp version that
  reads video links, checks for the latest stable release with its notes, installs it ("Update
  now") and goes back ("Restore previous version"), without waiting for a new image. A release
  is checked against its published checksum and tried before it is used; a failed update keeps
  the version in use. Installed copies live in `<data directory>/tools/yt-dlp`; the bundled
  program is never changed. `drafts.video_ytdlp_updates = "external"` leaves yt-dlp to its
  administrator ([docs/VIDEO_TOOLS.md](docs/VIDEO_TOOLS.md)). yt-dlp runs with a short list of
  environment variables and never sees the server's settings. `simmer mcp-stdio` uses an
  update from its next video on, without a restart, and a copy it is running is never removed
  under it (the lock file `tools/yt-dlp/.lock`). An update that stops without an outcome (a
  bug, a shutdown) says so in Settings and no longer blocks the next one until a restart.
- **An automatic check for a new yt-dlp**, off by default. `drafts.video_ytdlp_check` (`off`,
  `daily`, `weekly`), chosen in Settings, Video import tools and applied without a restart,
  lets the server ask GitHub for the latest release by itself; it never installs anything.
  Only the server checks (not `simmer mcp-stdio` or other commands), only while video links are
  on, and the next check is due one interval after the last one, so a restart causes none. A
  scheduled check that fails is shown in "Last checked" only. When a newer release is known,
  administrators see a marker on the menu, on Settings and on Video import tools, and a video
  that cannot be read says that a newer yt-dlp is available
  ([docs/VIDEO_TOOLS.md](docs/VIDEO_TOOLS.md#the-automatic-check-draftsvideo_ytdlp_check)).
- **Settings** in one optional file (`config.toml` in the data directory), as variables
  (`SIMMER_<NAME>`), or both; secrets can be given as files. `simmer check-config` prints
  every setting with its value and where it came from. The server starts with nothing
  configured.
- **First-run setup in the browser.** A new server shows one page that asks for the
  administrator's password, the database and where the recipes are kept, behind a one-time
  code from the server's log; the defaults need no typing but the password. "More options"
  opens everything else as steps. What a variable sets is not asked: a server that gets its
  database and its recipe store from variables asks for the password only, and only while
  it has no administrator.
- **Unattended installs.** `SIMMER_ADMIN_PASSWORD_FILE` names a file with the
  administrator's first password: the server makes the account `admin` from it at its first
  start and never changes the account again. `SIMMER_SETUP=skip` starts without the setup
  screen.
- **Container image** for amd64 and arm64: runs as an ordinary user and under any user id,
  keeps everything in `/data`, has a health check, stops cleanly, and works with Docker and
  Podman. Compose examples: one container, with PostgreSQL, behind an HTTPS proxy.
- **Bare metal on Linux:** one binary from `cargo build --release`, data in the user's own
  data folder, no root needed; an example systemd unit.
- **Upgrades:** database changes apply themselves at start. A SQLite database is copied
  into `backups/` in the data directory before a change touches it (the newest 5 copies are
  kept); if the copy cannot be made, nothing is changed.
- **Compression without a proxy.** The web UI's files are built into the program gzip- and
  Brotli-compressed, and API answers are compressed on the fly (zstd, Brotli or gzip), so a
  server without a proxy in front sends about a sixth of the bytes. Pictures and downloads
  are sent as they are; a proxy's own compression keeps working
  ([docs/HTTPS_ROLLOUT.md](docs/HTTPS_ROLLOUT.md#1b-compression)).
- **Faster page loads.** The web UI links its scripts and styles at addresses that carry the
  build's asset version (`/assets/v/<version>/...`), which browsers keep without asking again
  (`immutable`); the page itself is revalidated on every load (`ETag`, `304`). Its stylesheets
  arrive as one file, the start-up modules are preloaded, and dialogs, sheets and the QR code
  encoder are loaded when first used. A page left open across an upgrade keeps working; a
  part of it that was not loaded yet says so and offers to reload the page
  ([docs/HTTPS_ROLLOUT.md](docs/HTTPS_ROLLOUT.md#1b-compression)).

### Changed

- **The compose examples run the published image of their release** (`ghcr.io/kopper42/simmer:<version>`)
  instead of `simmer:latest`, and keep your choices in `.env` and `compose.override.yaml` so
  that an upgrade replaces `compose.yaml` with the next release's copy. Opening the server to
  the home network is now `SIMMER_LISTEN_ADDRESS=0.0.0.0` in `.env` instead of an edit of the
  ports line.
- **Fewer MCP tools, written for an assistant.** The MCP server offers 57 tools instead of 75,
  and their descriptions are about half as long: each says what the tool is for, which
  neighbour to use instead, and what to do with the answer. The rules every tool shares
  (recipe ids, revisions, retries, the preview of multi-file operations) are now said once,
  in the server's instructions. **This breaks MCP clients that call the old names**; the REST
  API does not change, and a removed tool's route stays. The old names and what replaces them
  ([docs/MCP.md](docs/MCP.md#tools)):
  - `tags_list`, `tags_create`, `tags_rename`, `tags_merge`, `tags_delete`, `tags_assign`,
    `tags_unassign` and the seven `categories_*` tools → `labels_list`, `labels_create`,
    `labels_rename`, `labels_merge`, `labels_delete`, `labels_assign`, `labels_unassign`,
    each with a required `kind`: `tag` or `category`.
  - `recipes_remove` → `recipes_delete_many` (same arguments).
  - `recipes_draft` with `source: "variation"` → `recipes_draft_variation` (`recipe`,
    `instruction`, `context`, `copy_image`). `recipes_draft` still accepts the old form.
  - `shopping_lists_rename`, `shopping_lists_set_default` and `shopping_lists_archive` →
    `shopping_lists_update`.
  - `recipes_get_cook` → `recipes_get` (the stored text is `cook_source`), or
    `recipes_export` with `recipes`.
  - `ingredients_find_recipes` → `recipes_search` with `ingredient`.
  - `server_health` → `server_version` (an answer shows the server is up) and
    `repo_sync_status`.
  - `recipes_facets` → no tool (`GET /api/facets`; `recipes_search` for the recipes).
  - `recipes_ask` → no tool: the MCP client is the assistant (`POST /api/recipes/{id}/ask`
    stays).
  - `recipes_import_dir` → `recipes_import` with the files' content, or `simmer import-dir`
    on the server (`POST /api/import/dir` stays).
  - `recipes_normalize_id`, `recipes_assign_new_id`, `repo_assign_ids` and `taxonomy_export`
    → no tool: administration through their REST routes and `simmer assign-ids` /
    `simmer export-taxonomy`.
  - `labels_assign`, `labels_unassign` and `recipes_add_note` take the recipe as `id`, like
    every `recipes_*` tool; the old name `recipe` still works.
  - `recipes_export` no longer has the unused `format` argument.
- **`recipes_scale` with `lookup: true` is refused while MCP is read-only.** The lookup keeps
  the model's answers in the density cache, which is a write; the call answers
  `mcp_read_only` and says to call again without `lookup`. Without `lookup` the tool works as
  before in every mode.
- **MCP annotations.** The tools that only add (`recipes_create`, the two draft tools,
  `images_upload`, `images_generate`, `recipes_import`, `recipes_add_note`,
  `recipes_undelete`, `labels_create`, `labels_assign`, `repo_sync`) now say
  `destructiveHint: false`, so a client need not treat them as destructive;
  `images_generate` says `openWorldHint: true`. The same holds for the shopping tools that
  only add or change (`shopping_lists_create`, `_update`, `_add_recipes`, `_add_items`,
  `_check`, `_restore_item`, `_refresh_recipe`, `_rescale_recipe`, `_answer_item`).
- **`staples_update`'s `action` is listed in the tool's schema** (`set`, `remove`, `dismiss`,
  `skip_staples`). A call with another value, or a call that leaves out a required argument
  such as the `list` of `shopping_lists_update`, is refused before the tool runs.

### Upgrading

- Nothing to do for a new installation.
- MCP clients and scripts that call MCP tools by name must use the new names (see
  **Changed**, "Fewer MCP tools"). A client that keeps a cached tool list should fetch it
  again. The commit trailers keep their operation types (`recipes_remove`, `taxonomy_export`),
  so history and replays are not affected.
- A server that gets its database and its recipe store from variables, has no config file
  and has no administrator (no local administrator account, no password file, no
  administrators from the directory) now starts at the setup screen and serves nothing else
  until the administrator's password is chosen there. Set `SIMMER_SETUP=skip` to start it
  as before ([docs/SETUP_API.md](docs/SETUP_API.md#1-when-a-server-needs-setup)).
- The first start after an upgrade reindexes every recipe once (index format 12, for the
  variation column `recipes.adapted_from`, migration 0014 / SQLite 0005). Until it is done
  the recipe list marks no variations and its variation filters find nothing.
- The colour theme is now a choice of each browser and is no longer saved with the account:
  `PUT /api/me/preferences` and `preferences` in `GET /api/me` are gone, and the table that
  held the saved themes is dropped (migration 0015 / SQLite 0006). A browser that already
  showed a theme keeps it; on another device the theme is picked again. Because of the new
  migration, an older version does not start on the upgraded database without the dump or
  copy taken before the upgrade. `export-user-state` writes version 3 (accounts only); older
  files still import, and their saved themes are ignored.
- Weight conversion adds a table for the densities the AI model or an administrator gave
  (`user_state.density_cache`, migration 0016 / SQLite 0007). It is user state, kept by an
  index rebuild, and not part of a backup. As with every new migration, an older version does
  not start on the upgraded database.
- Shopping lists add their tables (`user_state.shopping_*`, migrations 0017 and 0018 / SQLite
  0008 and 0009). They are made at the first start after the upgrade whether or not shopping
  lists are switched on, and stay empty while they are off. They are user state: kept by an
  index rebuild and part of a backup; `export-user-state` writes version 4 and the backup
  archive version 2, and older files still import. Nothing to do on the data, and no reindex.
  As with every new migration, an older version does not start on the upgraded database
  without the dump or copy taken before the upgrade. Shopping lists stay off until an
  administrator switches them on (`[shopping] enabled`).
- Search results change: a typed word that is a word of the collection now matches only
  that word (and its forms), not the longer words that start with it (`pie` no longer finds
  "pieces"). Write `pie*` for the old result. Nothing to do on the data: no migration and no
  reindex.
- Simmer does not update itself and does not check the internet for new versions.
- With PostgreSQL, take a dump before every upgrade; the server makes no copy of a
  PostgreSQL database.
- Going back to an older version is described in
  [docs/INSTALL.md](docs/INSTALL.md#going-back-a-version). With PostgreSQL the dump goes back
  into an empty database (drop and create it first): `pg_restore --clean` cannot remove the
  tables a newer release added.
- Compose installations that ran an image built from a checkout (`simmer:latest`) keep
  running it only with `SIMMER_IMAGE=simmer:latest` in `.env`; without it the compose file now
  names the published image. An edited ports line moves to `.env` as `SIMMER_LISTEN_ADDRESS`
  and `SIMMER_PORT`. The volume is the same as long as the directory is the same.
