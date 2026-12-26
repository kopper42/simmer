# Web UI tests

Browser tests for the web UI (`static/index.html` and the modules under `static/assets/`). Each
test loads the real page in headless Chromium (Playwright) and drives it like a user. See
`docs/UI_HANDBOOK.md` for how views are written. Two suites:

- `*.test.cjs` (`tests/ui/run.sh`): against a stub of the HTTP API (fast, no Rust build).
- `real/*.test.cjs` (`tests/ui/run-real.sh`; give a single file as `real/<name>.test.cjs`, since a
  bare name is the stub test of that name): `real/shopping.test.cjs` (shopping lists end to end
  with `ui_server --shopping`: the list, free text, tick, clear, changes by hand, delete and undo,
  staples and aisles, "Add to list" with merges, raise, rescale, refresh, remove, a removed line,
  questions, an expanded reference, and polling and a 409 from a second browser;
  `POST /__test/shopping/conversion` gives the household a learned conversion; every start
  empties the shopping tables), `real/assets.test.cjs` (the page and its files as the server
  sends them: a reload sends only the page's revalidation (`304`), scripts and styles come from the
  cache at their versioned addresses; a tab left open across an upgrade; printing with the QR code;
  the service worker `build.rs` generates, with `ui_server --shopping --offline` and `secure: true`,
  which opens the page through a forward on 127.0.0.1 so the browser allows a service worker),
  `real/pictures.test.cjs` (recipe pictures end to end:
  uploads, one commit per save, every screen, edits, removal from the repository, retries, the real 413,
  headers, the `>>`/YAML styles read back, a URL draft with a picture, checked through `/__test/git/*`
  and `/__test/pending`), `real/imagegen.test.cjs` ("Create a picture with AI", made by a job the page starts,
follows, cancels and follows again after a reload: the server's real image
  client against `lib/image-service.cjs`, a stand-in OpenAI images service run by the test that
  draws a PNG per request and has a holdable gate and failure modes; `ui_server --image-gen <model>`
  points `IMAGE_GEN_BASE_URL` at a relay in ui_server that the test answers by polling
  `/__test/imagegen/next`, because the docker host's firewall blocks the container from calling a
  server on the host; the text model is unreachable, so the template prompt is used) and the write flows (create, edit with a stale
  revision, create over an existing path, delete, tag assign, not_saved / remote_busy /
  outcome_unknown retried with the same key, saved_index_pending) against the REAL server:
  `examples/ui_server.rs` boots the real router and auth gate against the dev Postgres
  (`DEV_DB`, default `dev_glue`; its recipe tables are TRUNCATEd) and a throwaway Git remote,
  through `dev/cargo.sh` (override with `RECIPE_CARGO`). Failures are injected on the server
  side (`/__test/arm`: a pre-receive hook, a competing push, a vanished remote, a failing index
  trigger), not faked. The first run compiles the example.

- `journey/*.test.cjs` (`tests/ui/run-journey.sh`): a brand-new installation, the production
  program (the release image with `SIMMER_IMAGE`, or a `cargo build` binary with `SIMMER_BIN`)
  and page with no test hooks: setup with the code from the server's log, the real login form,
  a recipe created and edited, the shopping list, a reload and a restart. SQLite, or PostgreSQL
  with `TEST_DATABASE_URL` (a new database per run). The server is started by
  `lib/journey-server.cjs`. See docs/CI.md, "The journey tests".

```sh
tests/ui/run.sh                      # whole suite; exits non-zero on any failure
tests/ui/run.sh editor.test.cjs      # one file
tests/ui/run.sh --test-name-pattern=conflict
DEV_DB=dev_ui tests/ui/run-real.sh   # the real-server suite; truncates DEV_DB's recipe tables
```

Expected: `run.sh` and `run-real.sh` pass. The only skipped tests are known gaps (`skip: 'known gap: …'`).
A test is never skipped or deleted to make a suite pass; when markup changes, change the selectors and keep what the test
asserts. Do not run `run-real.sh` at the same time as `cargo test` on the same `DEV_DB`.

One file per area: `shell`, `auth`, `security`, `core` (router, dialogs, sheets, menus, toasts,
cooktext, render), `timers` (the store and the dock: chip and ad-hoc timers, a reload, "Start again", the repeating alarm, the tab title), `timer_new` (the "Start a timer" dialog: presets, own time and name, errors, first focus, the bottom sheet), `share` ("Open on phone": the home page, a recipe and a shopping list, the switch, the printed label), `install` ("Install app": a faked `beforeinstallprompt`, accepted and dismissed, the iPhone sheet in Safari and Chrome, the installed app), `home`, `tag_groups` (the home filter menus when tag groups are defined; `home` keeps the pill row), `filters_phone` (those menus under 600px: the Filters button, its chips and its sheet), `recipe`, `keep_awake` (the recipe page's "Keep screen on" with a fake wake lock), `recipe_share` (the recipe page's Share: the text, a fake `navigator.share` with and without the picture, a fake clipboard, Save as PDF without this server's code, by weight), `scale_ask`, `cook_mode`, `add`,
`draft_queue`, `editor`, `library`, `pictures` (recipe pictures on every screen), `originals` (original pictures: a picture draft's `source_images` in the form, the editor's group, the recipe page's row), `quality` (recipe quality: Author, the Suggestions list of preview warnings, suggested labels, the link to the original) and `requests` (how the page talks to the server: shared GETs per auth generation, cancelling per caller, Home's search and the editor's preview cancelled when superseded, no preview while it is off screen, 304 revalidation, picture loading hints, the recipe page's layout observers). Journeys that cross screens are tested through the real views on both
sides: a draft from `add` saved in the editor (`add.test.cjs`), "Save as new recipe" from Scale
(`scale_ask.test.cjs`), "Save as a recipe" under an answer of Home's Ask
(`ask_save.test.cjs`), the editor's form kept across a trip to the Add screens
(`editor.test.cjs`), ticks shared by the recipe page and cook mode (`cook_mode.test.cjs`).

Tools:

- `tools/screenshot.sh --route '#/styleguide' --out DIR [--widths 360,768,1280] [--themes light,dark] [--login alice]`:
  screenshots against the stub at several widths and both themes (options at the top of `tools/screenshot.cjs`).
- `node tools/measure-load.cjs [--runs 3] [--rtt 80] [--kbps 10000] [--anon] [--json FILE]`: against the real
  server (environment as for `run-real.sh`; `NODE_PATH` must find playwright, as `run.sh` sets it), a cold
  load and a warm reload of `#/` and `#/r/<id>`: requests (static, API, pictures; network or cache, 304s),
  bytes, the depth of the script waterfall and the time to first content, also on a simulated slow network.
- `node tools/contrast.cjs`: every palette (`base.css`, `themes.css`) defines every colour token with the right selectors and identical dark blocks, WCAG contrast of every text/background pair in light and dark, and no hard-coded colours elsewhere. `palettes.test.cjs` runs it.

Requirements: Node 20+ and Playwright with a Chromium headless shell. `run.sh` uses
`tests/ui/node_modules/playwright` if you ran `npm ci` here, otherwise the package next to a
globally installed `playwright` CLI. Without either: `npm ci && npx playwright install chromium-headless-shell`.
`node_modules/` is git-ignored. No Rust build, database or network is needed.

Files:

- `lib/stub-server.cjs`: the stub API. It serves `static/index.html` (with the CSP the server
  will send) and `/assets/*` from disk, keeps recipes in
  memory, emulates the session/CSRF gate of `src/routes.rs`, logs every request (tests assert what
  the page sent; `entry.status` is the status it answered, `entry.aborted` that the page gave up
  on it), and supports per-test overrides (`stub.override(method, path, status, body)`).
  `/api/tags`, `/api/categories`, `/api/facets`, `/api/recipes` and `/api/recipes/{id}` answer
  conditional GETs like `src/routes/etag.rs`: a weak `ETag` (a hash of the route, query and body),
  `Cache-Control: no-cache` (`private, no-cache` and `Vary: Cookie` when reading needs a login) and
  `304` for a matching `If-None-Match`, so the browser's cache revalidates as it does against the
  server; `opts.etags: false` turns it off.
  Its write responses (success bodies, 409 reasons, 428, 422, `not_saved`, `outcome_unknown`,
  `GET /api/operations/{id}`) are shaped like `fixtures/write-responses.json`, which the real
  handlers produced (`DEV_DB=<db> dev/cargo.sh run -q --example ui_server -- --dump
  tests/ui/fixtures/write-responses.json`). Revisions are always enforced, as on the server;
  `opts.indexPending` makes writes answer `saved_index_pending`; `stub.operations` answers the
  operation endpoint.
  `opts.tagGroups` (`[{ name, tags }]`) is the definitions file's tag group list: `GET /api/tags`
  then carries `groups` and each item's `group`, and `GET /api/facets` counts the menus' options
  like the server (a menu's counts ignore its own choice). Without it the answer has neither, as
  from a server before groups. `GET /api/recipes` takes `tags=a,b` (all of them) next to `tag`.
  Who may do what is set per test, as on the real server (docs/ACCESS.md): `stub: { access:
  { preset: 'kiosk' | 'shared' | 'private', levels: { add: 'anyone', ... }, login: false },
  ai: { ask: false, ... }, mcpMode: 'read-only', mcpToken: null, mcpTokenFixed: true }`. The
  gate refuses by the same rules (401, 403 `forbidden`, `switched_off`, `feature_off`, and the
  open-editing check), and `GET /api/me` reports `can`, `access`, `ai` and `mcp` from them;
  `stub.opts` can be changed while a test runs.
- `lib/stub-shopping.cjs`: the shopping list endpoints of `docs/SHOPPING_API.md` (with the
  additions of "Recipes on a list": refresh, foods, restore), written by hand from that document: revisions and 409s, `change` counters,
  `Idempotency-Key` replays, `feature_off` while `opts.shopping.enabled` is not true. Seed with
  `opts.shoppingSeed` or `stub.seedShopping({ lists, staples, suggestions, aisles })` (an item may
  have any field of the contract's Item); `SAMPLE` holds a line of every kind; `stub.shopEdit(list,
  fn)` changes a list behind the page's back. Previews are worked out from the lines a recipe
  offers (`offers` in the seed, else its ingredients); `stub.shopExpirePreviews(n)` makes the next
  commits answer `preview_expired`; `stub.shopSuggesting(n, { aisles, suggestions })` makes the next
  `n` previews say `suggesting: true` and the ones after bring the AI's aisles and suggestions;
  `OFFERS` / `ADD_SAMPLE` give Garlic Pasta a line of every kind.
  Its answers follow the real server (ids, `learned`, `removed` vs `gone`, conflicts, the text
  export); the seed may give `stores`. Tested in `shopping.test.cjs` and `shopping_add.test.cjs`;
  the import's shopping part (`importShoppingFail` makes it fail) in `backup.test.cjs`.
- The service worker: the stub answers `GET /sw.js` like the server. With `opts.shopping.offline`
  (and the lists on) it is `static/sw.js` with its marked line written as `build.rs` writes it,
  but with unversioned addresses (`/`, every `.js` and `.css` under `static/assets`, `img/*` and
  the manifest); otherwise it is `static/sw-off.js`. Off by default, so only `offline.test.cjs`
  runs with a worker. `stub.swSalt` changes the worker's identity, as a new build does.
- Answers that do not arrive: `stub.loseAnswers(method, path, n)` handles the next `n` such
  requests and breaks the connection before the answer is complete (the page sees no answer, the
  server did the work; the log entry has `lost: true`). `stub.endSessionsAt(method, path)` ends
  every session as the next such request arrives, which is then answered 401.
- `lib/stub-setup.cjs`: the setup API and the settings API of the stub (docs/SETUP_API.md).
  `stub: { setup: {} }` starts the stub as a server that is not set up: only `/api/setup/*`
  answers, everything else is 503 `setup_required`. The code is `SETUP_CODE` (exported by
  `lib/stub-server.cjs`); `setup: { proxy, fixed, maxWrong, blockSecs, finishFails,
  restartPending }` are described at the top of the file. After a finish the stub is a normal
  server and `stub.finished` holds what was sent. `GET`/`PUT /api/settings` and the Test calls
  answer for an administrator; `stub: { settings: { file, secrets, fixed, restartPending } }`
  sets the config file, and a saved change is applied to `stub.opts` so `GET /api/me` follows.
  Both answers carry `ai_providers` with the server's built-in presets (`AI_PROVIDERS`, written by
  hand from the contract, not recorded); `stub: { aiProviders: { list, file, file_error } }`
  replaces fields of it, `aiProviders: null` leaves it out (an older server). The picker is tested
  in `ai_providers.test.cjs`. `stub.opts.aiModels` is the list of models the stub's AI endpoint offers
  (`ai_models.test.cjs`); without it the recorded two are offered.
- `fixtures/setup-responses.json`: what the real server answered on the setup API and the
  settings API (states, every error, the Test calls, finish, a change). Made by
  `node tests/ui/tools/capture-setup-fixtures.cjs`, which starts `target/debug/simmer` twice on
  empty data directories under `target/` (set `CAPTURE_PG_URL` to record the PostgreSQL test
  too). The stub fills these shapes in; the two answers that need a git server or a directory
  are built from the words of `src/setup/probe.rs` and marked in `lib/stub-setup.cjs`.
- `fixtures/draft-responses.json`: `POST /api/recipes/draft` answers and errors and the `GET /api/me`
  `drafts` object, written by hand from `docs/DRAFTS.md` (not produced by the server). The stub
  checks draft request bodies against the contract; `stub.draftAnswers`, `stub.draftDelayMs` and
  `opts.drafts` (null leaves the object out) adjust it. A test that acts "while waiting" holds the
  answer with `stub.holdDrafts()` (returns `release`; `stub.draftsAnswered` counts answers) instead of
  racing a delay. Several recipes (docs/DRAFTS.md): `stub.chooseAnswers[source]` answers
  `kind: "choose"` (fixtures `choose_video`, `choose_page`, `choose_text`) to a request with
  `choices: true`; a `pick` gets a draft titled like the pick unless `stub.pickAnswers[title]` holds
  answers to send first (`{ status, body, headers }`, e.g. a 429 with `retry-after`, or a 502);
  `stub.combineAnswer` answers `combine`. The stub checks `choices`, `pick` and `combine` like the
  contract. Log entries carry `at` (ms). The queue is tested in `draft_queue.test.cjs`.
- `fixtures/images/`: small real JPEG pictures of dishes and their thumbnails (`manifest.json`
  maps each contract path to its file and size), read by `lib/pictures.cjs`. The stub serves them
  at `GET /images/...`, answers `POST /api/images` and checks picture fields like
  `docs/IMAGES.md` describes them (written by hand from that document, not produced by the server);
  `opts.pictures`, `opts.images` (null leaves the `/api/me` object out), `opts.draftImage`,
  `stub.imageDelayMs`, `stub.imageServeDelayMs`, `stub.holdImageUploads()` and `stub.holdImageServing()`
  adjust it. Its picture shapes were compared with the real server's (list, detail, preview, upload,
  `/api/me`, `image_not_found`, 413): step pictures only on `steps[].images`, their tokens as
  `{type: "comment", block: true}` segments, `image_not_found` naming the picture in `image`.
- `lib/cook.cjs`: a small Cooklang reader so the stub can answer preview/create/update with the
  same JSON shapes as the server. Not a faithful parser. Its `warnings()` gives the preview's advisory `warnings` for two codes
  (`quantity_has_unit`, `title_all_caps`), not the server's checks. Draft requests may carry `url` with
  text and pictures; the stub then answers with that link as the draft's `source`.
- `fixtures/service-dump.json`: real responses produced by the Rust service (detail, stale recipe with
  diagnostic, sync status, version, health, readiness, preview with a lint error, a scale result and
  a scale error): the ones the stub and the tests read. Regenerate with `fixtures/generate_fixtures.rs.txt` (instructions at its top).
  The stub adds `identity_diagnostics: []` to the sync status when the dump has none.
- `fixtures/identity-diagnostics.json`: `identity_diagnostics` rows of `GET /api/sync/status`,
  written by hand from `src/models.rs` and the messages in `src/service/ids.rs` (not produced by
  the server).
- `lib/harness.cjs`: one browser per file, a fresh stub and browser context per test. Every test
  fails on an uncaught page error, an unhandled promise rejection or a `console.error`. The only
  tolerated console lines are Chromium's own "Failed to load resource: ... status of N" for
  statuses the test provokes on purpose (`allowHttp: [409]`), and messages matching `allowConsole`
  RegExps. It waits for `document.documentElement.dataset.ready === 'true'` (set by main.js).
