# Web UI handbook

How the Simmer web UI is put together and how to add to it: the asset route, the design system,
the core modules, the shell, the views and the tests.

## 1. The pieces

- `static/index.html` is the shell and nothing else. It holds the landmarks (`#topbar`,
  `#global-banners`, `#main`, `#footer`, `#timer-dock`, `#toasts`), one `<link>` per CSS file
  (`print.css` with `media="print"`), `<script src="/assets/js/theme-boot.js">` (before the
  stylesheets) and `<script type="module" src="/assets/js/main.js">`. It has no inline script,
  style or handler.
- **The page is served as `build.rs` rewrites it** (the file itself stays as written, and the
  stub server of `tests/ui` serves it so): the stylesheets linked without `media` become one file,
  `css/app.css` (concatenated in link order, so the cascade is the link order; it sits in `css/`,
  so a relative `url(...)` still resolves); the CSS and JS addresses carry the build's asset
  version, `/assets/v/<version>/js/main.js`; and every module `main.js` imports statically,
  directly or not, gets a `<link rel="modulepreload">`. The version changes whenever any file
  under `static/assets` changes, and those addresses are served `immutable`; the page itself is
  revalidated on every load (`ETag`, `304`). So keep every import between modules **relative**
  (`./x.js`, `../core/ui.js`): an absolute `/assets/...` address in a module would leave the
  version and load a second copy of the module. Icons and the manifest keep their plain addresses.
- `GET /assets/{*path}` serves everything under `static/assets/`. `build.rs` embeds the files at
  compile time, so a new file needs no Rust change and cargo rebuilds when a file changes. Responses
  carry the right `Content-Type`, `X-Content-Type-Options: nosniff`, a strong `ETag` and
  `Cache-Control: no-cache`; a matching `If-None-Match` gets 304, anything else 404. Text files
  of 1 KiB or more (and `index.html`) are also embedded gzip- and Brotli-compressed, made by
  `build.rs` once per build; the answer is the copy `Accept-Encoding` prefers, with
  `Content-Encoding`, `Vary: Accept-Encoding` and an `ETag` of its own
  ([HTTPS_ROLLOUT.md](HTTPS_ROLLOUT.md#1b-compression)). The same files at
  `/assets/v/<version>/<path>` are `Cache-Control: public, max-age=31536000, immutable` for this
  build's version and `404` for any other (an old build's files are not kept; see
  `src/assets.rs`). Tests: `tests/assets.rs`, `tests/compression.rs`.
- **`GET /sw.js` is the service worker** that keeps the page and its files for use without the
  server (docs/SHOPPING_LISTS.md section 8a). `build.rs` writes it from the template
  `static/sw.js` (outside `static/assets`): it replaces the one line marked `// @simmer-build`
  with the build's identity (`shell`: the asset version and the page's digest in one), the asset
  version and the list of addresses to keep (`/`, every script, `css/app.css` and the other
  styles at their versioned addresses, the icons and the manifest at their plain ones). So a new
  script or style is kept without any change to the worker. It is answered at the root with
  `Cache-Control: no-cache`, and only while `[shopping] offline` is on with the lists; otherwise
  `/sw.js` answers `static/sw-off.js`, a worker that deletes what was kept and removes itself.
  The worker answers `GET /` (network first, the kept page after 3 seconds or a 5xx) and
  `GET /assets/...` (the kept file, else the network) and nothing else. Keep it that way: an
  answer of the API must never come from it. Tests: `tests/assets.rs`, `offline.test.cjs`.
- **A new CSS file must also be linked from `index.html`.** `tests/assets.rs` checks this.
- `/assets/js/theme-boot.js` is the one classic script: loaded synchronously in `<head>` before
  the stylesheets, it puts the stored colour theme on `<html>` before the first paint (see
  `core/themes.js` below).
- `main.js` starts up in this order: the first route's module is asked for (`router.preload`),
  shell, timers, session (`/api/me`), router. It then sets `<html data-ready="true">`; the test
  harness waits for that. Where the visitor could read the recipes the last time the page started
  (`localStorage["simmer-can-read"]`), the home list is asked for next to `/api/me`
  (`prefetch` in home.js); nothing is shown before the session is known.
- The views are loaded on demand with `import()`, once per route. So is anything a view or the
  shell needs only after a click (a dialog, a sheet, the QR encoder): load it with
  `withModule(load, use)` (core/ui.js), which says so when the module cannot be loaded.

## 2. Writing a view

A view module lives in `static/assets/js/views/<name>.js` and is registered in the route table
in `core/router.js` (section 5). It exports:

- **`async show(ctx)`**, which renders into `ctx.main`. Required.
  - `ctx` is `{ main, params, query, current, route }`.
  - `current()` is the route guard. It turns false once the user has gone elsewhere. Check it after
    every `await` and do nothing when it is false.
  - Render the final page before `show()` resolves. The router restores the scroll position and
    moves focus to the page's `<h1>` right after `show()`, so content added later shifts the page
    under the user.
- **`leave({ unload })`**, optional. Return `false` (or a Promise of false) to stay, for example on
  unsaved changes; the router then puts the URL back.
  - With `unload: true` (tab close or reload) answer synchronously. The browser then shows its own
    prompt.
  - Ask the user with `confirmDialog()`, but only when `unload` is false.
- **`update(ctx)`**, optional. It is called instead of `show()` when only the query string changed
  on the same route, for example `#/?q=` while the user types in the search box, or a param the
  route lists in `inPlace`, for example the section in `#/settings/<section>`. After `update()`
  the router does not scroll or move the focus; the view does what fits the change.

### Rules for views

- Build DOM with `el()` and nothing else. Text goes in as text nodes. There is no `innerHTML`; the
  only exception is `setMarkdown()` for AI answers, and `security.test.cjs` enforces it.
- `el()` throws on a `style` attribute and on string handlers. Add classes in your view's CSS
  file. For a computed value, set a custom property: `node.style.setProperty('--x', v)` is allowed
  under the CSP.
- Use the shared components (section 4) and the tokens. Do not invent colours.
- Every page is a `.page` with `pageHead()` first, so the heading and its size sit in the same
  place on every screen. Its back link is not shown in the page: the shell lifts every `.back-link`
  in `#main` into the top bar's arrow (`watchBack` in `shell.js`), so give the way back to
  `pageHead()` and do not draw one yourself. Do not change the width, padding or heading size of `.page`
  or `.page-head` in a view's CSS; give a narrower measure to the blocks inside instead (the Add
  chooser and panels do this). Recipe titles use `titleClass: 'title-xl'`; other pages keep `h1`.
  The one wider page is the home screen (Cards, and List from 1680px), which sets the `--content` token at
  the root and not a width on `.page`, so the shell widens with it (section 4, "The wide home
  column").
- Start a page with `pageHead({ title })`, which gives the single `<h1>`. Call `setTitle()` when the
  title is only known after loading (for example a recipe name).
- Report errors with `errorBanner(e)` in the place they happened. It says what happened and what to
  do, and offers "Log in" on a 401. Use `toast()` for success only.
- Render a skeleton (`loading()`, `skeleton()`) while waiting. Never leave the page blank.
- Give a request that a newer one or leaving the page makes useless an `AbortController` (Home's
  search, the editor's preview) and abort it in the next call and in `leave()`. A cancelled call
  rejects with `aborted: true`: drop it silently (no banner, no toast, no `console.error`), and keep
  checking `ctx.current()` after each await, because a shared request can still answer late.
- Do not cache API answers in a view. Identical GETs at the same time are already sent once
  (`api()`), and the index endpoints answer `304` to the browser's own revalidation (their weak
  `ETag`), so asking again on every screen is cheap and always current.
- A view that observes the layout (`ResizeObserver`, `matchMedia` listeners) lets go of them in
  `leave()` and when it draws itself again; it measures in one `requestAnimationFrame` pass, all
  reads before all writes (`views/recipe.js` `pageLayout()`).
- Never touch the shell's elements. If you need something there, add it to `shell.js`.

### Complete example

```js
// views/pantry.js: #/pantry, a list loaded from the API.
import { el, setKids } from '../core/dom.js';
import { api } from '../core/api.js';
import { setTitle, link } from '../core/router.js';
import { pageHead, loading, skeleton, errorBanner, emptyState, button, confirmDialog, toast } from '../core/ui.js';

let dirty = false;

/** Show the pantry. */
export async function show(ctx) {
  const page = el('div', { class: 'page stack-lg' }, pageHead({ title: 'Pantry', back: { href: link.home(), label: 'All recipes' } }));
  setKids(ctx.main, page);
  page.append(loading('Loading the pantry…', skeleton('card'), skeleton('card')));
  let data;
  try {
    data = await api('/api/recipes?limit=100');
  } catch (e) {
    if (!ctx.current()) return;                 // the user has moved on
    setKids(page, pageHead({ title: 'Pantry' }), errorBanner(e, button({ label: 'Try again', onClick: () => show(ctx) })));
    return;
  }
  if (!ctx.current()) return;
  setTitle(`Pantry (${data.total})`);
  const list = data.recipes.length
    ? el('ul', { class: 'grid-cards' }, data.recipes.map((r) =>
        el('li', {}, el('a', { class: 'card card-link', href: link.recipe(r.id) },
          el('h3', { class: 'card-title' }, r.title),     // text, never HTML
          r.description ? el('p', { class: 'card-text' }, r.description) : null))))
    : emptyState({ icon: 'book', title: 'Nothing here yet', message: 'Add a recipe first.' });
  setKids(page, pageHead({ title: 'Pantry' }), list,
    button({ label: 'Mark as checked', variant: 'primary', onClick: () => { dirty = false; toast('Pantry checked.'); } }));
  dirty = true;
}

/** Ask before leaving with unsaved changes. */
export function leave({ unload } = {}) {
  if (!dirty) return true;
  if (unload) return false;                      // the browser asks
  return confirmDialog({ title: 'Leave without saving?', confirmLabel: 'Leave', danger: true });
}
```

To register it, add `{ name: 'pantry', re: /^\/pantry$/, keys: [], view: 'pantry', title: 'Pantry' }`
to `ROUTES` and `pantry: () => import('../views/pantry.js')` to `loaders` in `core/router.js`. Also
create `css/pantry.css` and link it from `index.html`.

## 3. Core exports

### core/dom.js

| Export | What it does |
|---|---|
| `el(tag, attrs, ...kids)` | Creates an element. `class` takes a string or an array (falsy entries skipped); `dataset` takes an object; `on*` takes functions only; booleans become attributes; kids can be text, nodes, arrays or null. |
| `svgEl(tag, attrs, ...kids)` | Same as `el()`, in the SVG namespace (used by icons). |
| `setKids(node, ...kids)` | Replaces a node's children. |
| `$(sel, root)` / `$$(sel, root)` | `querySelector` / `querySelectorAll` returned as an array. |
| `on(node, type, fn, opts)` | Adds a listener and returns a function that removes it. |
| `uid(prefix)` | A unique id for `aria-*` links. |
| `focusables(root)` | The visible, enabled, focusable elements inside `root`. |
| `debounce(fn, ms)` | A debounced function with `.cancel()` and `.flush()`. |
| `vh(text)` | A visually hidden span (text for screen readers). |
| `reducedMotion()` | True when the user prefers reduced motion. |

### core/icons.js

| Export | What it does |
|---|---|
| `icon(name, { label, class, size, fill })` | An inline SVG icon: decorative (`aria-hidden`) unless it has a `label`. `size` is `sm`, `lg` or `xl`. `fill: true` adds `.icon-fill` (the shape faintly filled, the stroke as usual): the filled jar of the staples. `jar` (alias `staple`) is a pantry jar: a food the household always has. |
| `ICON_NAMES` | Every icon name, aliases included. The style guide shows them all. |

### core/state.js

| Export | What it does |
|---|---|
| `getSession()` | `{ user, csrf, admin, drafts, images }`. |
| `authGeneration()` | A number that changes with every login, logout, 401 and change of account. `api()` keys its shared requests by it. |
| `user()` / `loggedIn()` / `isAdmin()` / `csrf()` | Shortcuts into the session. |
| `can(group)` | May this visitor use the access group (`read`, `add`, `modify`, `remove`, `note`, `ai`, `admin`, `shopping_read`, `shopping_write`)? The server's answer (`GET /api/me` `can`). Show every control by this, never by `loggedIn()`. |
| `shopping()` / `shoppingOn()` | GET /api/me `shopping` (`{ enabled, unit_hint, offline }`, off when the server does not say) / the switch is on and the visitor has `shopping_read`. |
| `shoppingChanged()` / `onShoppingChanged(fn)` | A shopping list may have changed (core/api.js says so after every change sent to `/api/shopping/`) / listen for it. |
| `offlineSession()` | True while the session is the saved answer of `GET /api/me`, used at a start without the server (core/offline.js). It has no CSRF token: write nothing while it is true. |
| `aiOn(feature)` | The AI feature (`ask`, `smart_scale`, `drafts`, `picture_gen`) is available and the visitor may use the AI. |
| `variationsOffered()` | May the visitor make a variation (Ask and AI drafts on, `can.add`)? |
| `walled()` / `loginPossible()` / `loginWouldHelp(group)` / `levelOf(group)` | The login wall (`can.read` false); whether anybody can log in; whether a login would give the group; the group's level. |
| `mcp()` | `{ mode, token, connect }` for the menu's "Connect an AI assistant". |
| `setSession(body, { fromMe, offline })` / `clearSession()` | Set the session from a login or `/api/me` answer (`offline`: from the saved answer), or clear it (notifies listeners). |
| `onSession(fn)` | Subscribe to session changes. Returns an unsubscribe function. |
| `DRAFT_DEFAULTS` | The draft capabilities used when `/api/me` has no `drafts` object. |
| `IMAGE_DEFAULTS` | The picture limits (`max_bytes`, `max_thumb_bytes`, `max_per_recipe`, `types`) used when `/api/me` has no `images` object. |
| `getConnection()` / `setConnection(s)` / `onConnection(fn)` | `'ok'`, `'offline'` or `'unreachable'`. The shell shows the banner. |
| `dataChanged()` / `onDataChanged(fn)` | Announce or observe a write (the footer and taxonomy reload). |
| `getTaxonomy()` / `setTaxonomy(t)` | The cached tags and categories and the tag groups (`{ tags, categories, groups }`; `groups` is `[{ name, tags }]` in the definitions file's order, empty when none is defined). |
| `setPendingDraft(d)` / `takePendingDraft()` | Hand a draft from Add to the editor. Taken once; survives a reload in this tab. |

### core/api.js

| Export | What it does |
|---|---|
| `api(path, { method, body, headers, signal, keepalive })` | Fetches JSON with the CSRF header (`keepalive` lets a small request outlive the page). Throws an `Error` with `status`, `code`, `body` and `retryAfter`. Supports abort (`aborted: true`). A GET without headers is shared with an identical GET already on its way, per auth generation (`state.authGeneration()`): each caller gets its own copy, its `signal` cancels it for that caller only, and the request is aborted when its last caller has gone. Nothing is kept once answered, except `GET /api/version` (for the page's lifetime, per auth generation). |
| `apiDownload(path, body, { signal })` | POSTs JSON (CSRF and write headers, like `api`) and answers `{ blob, name }`, the file and the name from `Content-Disposition`, for a download the page must ask for with a body (Home's Export of chosen recipes). Errors are thrown as by `api`. |
| `loadSession()` | `GET /api/me` into state. When the server gives no answer and core/offline.js has a saved answer, the session is that one (`state.offlineSession()`); a refusal clears the session as before. After a real answer it calls `offline.afterMe(me)`. |
| `ensureDrafts()` | Makes sure the draft capabilities are known. |
| `loadTaxonomy()` | Loads tags, categories and the tag groups into state. A call for the same account within 2 seconds of the last load (and with no `dataChanged()` since) gets that load's answer: main.js and Home both ask on boot. |
| `describeError(e)` | One plain sentence for an API error: what happened and what to do. A 401 clears the session; a CSRF 403 refreshes the token. |
| `WriteContract` | Revisions (`If-Match`), outcomes and messages for writes. |
| `newIdempotencyKey()` | A UUID v4 for `Idempotency-Key`. |
| `saveAttempts` | Per-form idempotency keys: the same key while the form is unchanged, a new key after it changes. |
| `POLL_DELAYS_MS` / `pollUntilIndexed(...)` | Waits for a saved recipe to be indexed (create, update and "old version gone" rules). Takes a `signal`. |

### core/router.js

| Export | What it does |
|---|---|
| `ROUTES` | The route table (section 5). |
| `link.home(query)`, `link.recipe(id)`, `link.edit(id)`, `link.cook(id)`, `link.once(id, key)`, `link.onceCook(id, key)`, `link.add(way)`, `link.login(next)`, `link.library()`, `link.shopping(list)`, `link.staples()` | Builds hrefs. Always use these. |
| `parseHash(hash)` / `match(hash)` | Splits a hash into path and query / finds the route with its decoded params. |
| `setTitle(title)` | Sets the document title to "Title · Simmer", or "Simmer" when the title is empty. |
| `setSubject({ kind, name, hash })` | Says what the page is about once it is known: one recipe (`kind: 'recipe'`) or one shopping list (`'list'`), its name and the hash that opens it. "Open on phone" offers a code for it. Every navigation forgets it, so call it where you call `setTitle()`. |
| `navigate(hash, { replace })` | Goes to a route; `replace` adds no Back step. |
| `setQuery(changes, { push })` | Changes the current query (replaces the history entry by default). |
| `reload()` | Shows the current route again. |
| `current()` | `{ name, params, query, hash, subject }` of the route shown; `subject` is what `setSubject()` was given, or null. |
| `onRoute(fn)` | Called after each route change. |
| `guard()` | A `() => boolean` that turns false after the next navigation (for work outside `show`). |
| `start(main)` / `preload(hash, { prefetch })` | Used by main.js only. `preload` loads the route's module early and, with `prefetch`, calls the module's `prefetch({ params, query })` if it has one. |

### core/ui.js

| Export | What it does |
|---|---|
| `button({ label, icon, variant, size, iconOnly, round, block, href, onClick, attrs, class })` | A button, or a link when `href` is given. An icon-only button uses the label as its accessible name. |
| `setBusy(btn, busy, label)` | Disables a button and shows a spinner with "Saving…"-style text. |
| `input(attrs, value)` / `textarea(attrs, value)` / `select(attrs, options, value)` | Form controls with the right classes. |
| `field({ label, control, hint, error, optional })` | Label, control, hint and error, linked with `aria-describedby`. Has `.setError(msg)`. |
| `chipInput({ kind, values, suggestions, label })` | Tag/category chips. Has `.values()`, `.setValues()` and `.input`; fires `change`. |
| `pill({ label, count, active, href, onClick })` | A filter pill (a toggle or a link). |
| `tag(text, kind)` | A small tag: `tag`, `cat`, `stale` or `ok`. |
| `banner({ kind, title, message, actions, onDismiss, role, id })` | An inline banner: `info`, `ok`, `warn` or `error`. |
| `errorBanner(e, ...actions)` | An error banner from an API error, with "Log in" on a 401. |
| `announce(text, { assertive })` | Says something through a live region. |
| `markInvalid(control, message)` | Ties an error shown elsewhere (a banner) to its control: `aria-invalid` and `aria-describedby` until the control is edited. `field().setError()` does this for its own error. |
| `toast(message, { kind, action, duration })` | A short success message (at most three on screen). |
| `dialog({ title, body, actions, headActions, size, initialFocus, dismissible })` | A modal dialog. `headActions` are icon buttons between the title and Close (Ask's "New conversation"). Returns `{ el, body, foot, close(v), closed, setTitle, isOpen }`. |
| `sheet({ ... , side })` | A right drawer on desktop, a bottom sheet on phones. Same controller as `dialog`. |
| `confirmDialog({ title, message, confirmLabel, danger })` (also `confirm`) | Resolves `true` or `false`. |
| `closeAllModals()` | Closes every dialog and sheet; the router calls it on navigation. |
| `menu({ trigger, label, items, align, onOpen })` | A menu button (WAI-ARIA pattern); a bottom sheet on phones. An item with `checked` (true or false) is a `menuitemradio` with a tick (with `toggle: true` too, a `menuitemcheckbox`, a setting on its own), `count` puts a number at the end of its row, `disabled` makes it `aria-disabled` (still reachable with the arrows, cannot be chosen); such a menu opens on its chosen item. `onOpen(list)` runs once the list is shown. The home filter menus use all of these. |
| `skeleton(kind, { lines })` / `loading(label, ...skeletons)` | Loading placeholders: `text`, `title`, `block`, `pill` or `card`. |
| `spinner(label)` / `busyLine(text, ...actions)` | A spinner / a "this takes a minute" status line with actions such as Cancel. |
| `disclosure({ summary, body, open, plain })` | `<details>` with the house style. |
| `segmented({ label, options, value, onChange })` | A radio-group switch. |
| `emptyState({ icon, title, message, actions })` | A friendly empty page. |
| `pageHead({ title, back, lead, titleClass })` | The page's `<h1>`, with an optional lead and way back (shown as the top bar's arrow). |
| `withModule(load, use, still)` | Loads a module on first use (`load` is `() => import('./x.js')`, kept at module level) and calls `use(module)`; a second call while it loads does nothing; `still()` false skips `use`. A module that cannot be loaded (offline, or a page opened before an upgrade) gets an error toast with "Reload page", and the next call tries again. |

### core/format.js

| Export | What it does |
|---|---|
| `mins(n)` | "1 h 20 min". |
| `qtyText(q, unit)` | Quantity and unit as shown. |
| `fmtBytes(n)` | "1.2 MB". |
| `fmtClock(s)` | "9:05" or "1:02:03". |
| `durationWords(s)` | "9 minutes 5 seconds" (for screen readers). |
| `fmtDateTime(iso)` | Local date and time. |
| `plural(n, word)` | "1 recipe", "3 recipes". |
| `relTime(iso)` | "just now", "4 min ago", "2 h ago", "3 days ago", "in 30 s", "in 5 min"; further away, `fmtDateTime()`. |
| `shortSha(sha)` | The first 8 characters. |

### core/cooktext.js

| Export | What it does |
|---|---|
| `splitHeader(src)` | `{ kind: 'yaml'\|'legacy'\|'none', head, sep, body }`. |
| `splitCook(src)` | The body only. |
| `patchCookSource(src, split, fields)` | Rewrites only the changed header fields. Returns `{ text, bodyLine, warnings }`. |
| `FIELD_KEYS`, `normKey`, `unquoteKey`, `yamlScalar`, `headerEntries`, `formatEntry` | The helpers behind it. `image` is a scalar key; `images` is a list that keeps the raw text of the items it keeps (an external URL stays byte for byte) and is written as a block list when new. |
| `readPictureFields(src)` | `{ image, images, source_images }` as written in the file's header (front matter or `>>`), external values included. `source_images` (the original pictures) is a `FIELD_KEYS` list like `images`, written after `images:` when new. |
| `readGeneratedFlag(src)` / `withMainPicture(src, path, { generated })` | `'true'` when the header has `image_generated: true` (else `''`) / the file with `image:` (and `image_generated: true`) set, nothing else changed. `image_generated` is a `FIELD_KEYS` entry written right after `image:` when new. |
| `yamlValue(raw)` / `listItems(kind, entry)` | One scalar unquoted / the items of a flow or block list with their raw text. |

### core/render.js

| Export | What it does |
|---|---|
| `renderRecipeBody(r, into, ctx)` | Ingredients, cookware and method into a node (recipe page, cook mode, editor preview). |
| `ingredientList(ings, { checklist: { key }, action })` | `ul.ingredients`, optionally with ticks remembered per tab. `action(ingredient)` returns a node (or null) put at the end of that row, outside the checklist's `<label>`; such a row is `li.has-action`. `renderRecipeBody` passes `ctx.ingredientAction` through. |
| `shownIngredients(r)` / `ingredientText(i)` | The ingredients that are shown / one ingredient as plain text. |
| `cookwareList(cw)` | `ul.cookware-list`. |
| `method(r, ctx)` | Sections, steps numbered on across sections, and notes. |
| `flattenSteps(r)` / `stepContent(step, ctx)` / `segment(seg, ctx)` | Steps as a flat list (cook mode) / one step's content / one segment. |
| `timerChip(seg, ctx)` | A timer button that starts, pauses and resets through `core/timers.js`. |
| `metaItems(r)` / `metaList(r)` | Serves, times and source as data / as a list. |
| `staleBanner(r)` | The "cannot be read" warning for a stale recipe. |
| `referenceTarget(i)` / `swapName(i)` | The recipe a reference ingredient points to / the name a Substitute button asks about. |
| `recipePictures(r)` | Every picture of a recipe in lightbox order: main, the other pictures, then step pictures, each `{ ref, alt, caption, kind }`. |
| `stepPictures(step, n, ctx)` / `stepPictureAlt(n, k, count)` | The `.step-pics` row of a step (opens `ctx.openPicture`) / its alt text ("Step 2", "Step 2, picture 1"). `ctx.pictures: false` leaves step pictures out (Scale). A step with pictures is `li.has-pics > .step-row > .step-text + .step-pics`; one without keeps its old markup. |

### core/pictures.js

| Export | What it does |
|---|---|
| `PICTURE_PATH_RE` / `isPicturePath(v)` / `refFromPath(path, extra)` | The contract's `images/<hh>/<sha256>.<ext>` and a reference `{ path, url, thumb_url }` built from a path. |
| `GEN_LABEL` | "Picture made by AI", the label of a kept AI picture (also exported by `views/picture-gen.js`). |
| `picture(ref, { alt, thumb, lazy, priority, ratio, fit, title, class, sizes })` | A `.pic` frame that keeps its space (`ratio` `'3 / 2'`, `'4 / 3'`, `'1 / 1'` as classes, or the picture's own width/height) and fades in. A missing or failing picture becomes the placeholder; never a broken icon. `frame.img` is the `<img>`. With `sizes` the `<img>` gets `srcset` (`srcsetOf(ref)`: the thumbnail and the full picture with their widths, the only two files the server has), so the browser takes the smaller one where it is sharp enough. `lazy: false` loads at once; `priority: 'high'` adds `fetchpriority="high"` (the first row of Home, the recipe's main picture). Home cards pass no `sizes`: they stay on the thumbnail. |
| `pictureFrame(ref, opts)` / `placeholder({ title })` | The frame or, with no ref, the placeholder alone (the title's initial, else the steam mark). |
| `pictureButton(ref, { alt, onOpen, ratio, thumb, lazy })` | A thumbnail button named "<alt>, show larger". |
| `openLightbox(items, index, { title })` | The lightbox: a `dialog()` with Previous/Next, arrow keys, Home/End, swipe, a "n of m" counter and the caption; focus returns to the opener. |
| `decodePicture`, `blobToBase64`, `canvasToBlob` | Shared with the Add picture way. |
| `PICTURE_SIZES`, `pictureLimits()`, `preparePicture(file, limits)` | Browser preparation per the contract: `{ media_type, data, bytes, width, height, thumb, previewUrl }`. |
| `uploadPicture(p, { signal, onProgress })` | `POST /api/images` by XHR with the CSRF header. Resolves the server's answer; rejects with `status`/`code`, or `aborted: true`. |

`views/picture-gen.js` holds what the recipe page and the editor share for pictures made by AI
(`genAvailable()`, `requestPicture()` (starts a job and follows it), `followPicture()` (follows a
job: polls that do not get through are asked again, `onLost` while the server cannot be reached),
`cancelPictureJob()`, `waitingBox()` (with `setLost()` and `setElapsed()`), `genProblem()`, the fixed
wording);
`views/recipe-picture.js` is the recipe page's offer, result dialog and save. The recipe page
loads it, and `views/recipe-note.js` ("Add a note"), next to its request for the recipe, only for
a visitor who may see them; the sheets behind Scale, Ask, "Make a variation" and History are loaded when
they are opened.

`views/editor-pictures.js` builds the editor's Pictures section: `picturesSection({ image, images,
sourceImages, refs, title, bodyText, onChange })` returns `{ el, values(), busy(), pendingKey(),
pickStepPicture(done), setMain(path), state(), restore(st), stepStatus }`; `stepPictureToken(path)`
and `stepPicturePaths(body)` handle `[- image: <path> -]`. `values()` and `state()` carry
`source_images` (the original pictures, `.pics-orig-list` / `.pics-orig-item`, a group of their own
after More pictures); `restore()` takes them as paths (a draft's `source_images`) or as
`{ value, ref }` (a parked form). The recipe page's row is `section.recipe-originals` (not part of
`recipePictures()`, so never the hero, strip or main lightbox).

### core/once.js

The temporary variations of "Use once" (Variation sheet), kept in `localStorage["simmer-once"]`
for 7 days, only for the user (or visitor) who made them. Nothing goes to the server.

| Export | What it does |
|---|---|
| `add(fields)` | Keeps a new entry (`recipeId, recipeTitle, revision, instruction, draft, warnings, method, model`) made now by the user logged in now; returns it with its random URL-safe `key`. A full or unavailable storage keeps it in memory for this page. |
| `get(key)` / `list(recipeId?)` / `remove(key)` | The visitor's fresh entry or null / their entries, newest first / forget one (also its ticks and cook step). Every read drops entries older than `LIFETIME_MS`. |
| `LIFETIME_MS`, `MAX_ENTRIES` | 7 days; 20 entries. |
| `keptUntil(entry)` / `keptUntilText(entry)` | Until when it is kept (ms / a short date). |
| `onceId(key)` | `once-<key>`: the id used for ticks, the cook step and timer keys instead of the original's id. |
| `previewPayload(draft)` / `recipeOf(entry, preview)` / `loadRecipe(entry)` | The `POST /api/recipes/preview` body for a draft (as the editor builds a new recipe's) / the answer as a recipe for core/render.js / both together. |

### core/offline.js

The shopping lists without the server (docs/SHOPPING_LISTS.md section 8a): the service worker's
registration and the copies kept in IndexedDB (database `simmer-offline`, stores `lists`,
`meta` and `outbox`). Everything follows `state.shopping().offline`; where the page is not served over https
(or from localhost) nothing is registered or kept. It imports only core/state.js. No function
throws: a browser that keeps nothing answers null.

| Export | What it does |
|---|---|
| `supported()` / `active()` | The browser can do it (secure context, service worker, caches, IndexedDB) / and the server's setting is on. |
| `noAnswer(e)` | Is this error of `api()` "the server gave no answer" (`status` 0 and not aborted), as opposed to a refusal? |
| `afterMe(me)` | Called by `loadSession()` with every real answer. Setting off: unregisters the worker, deletes its caches and the database. On: registers `/sw.js`, asks the browser to keep the storage (`navigator.storage.persist()`), deletes the copies of any other user, saves the answer (without `csrf`) when the visitor may read the lists, and drops copies older than 7 days. |
| `loadMe()` | The saved answer `{ body, owner, at }` or null (older than 7 days: deleted). |
| `saveList(detail, lists?, fetched?)` / `loadList(ref)` | Keep a ListDetail (and the summaries of the lists) for the user logged in now / the copy `{ detail, lists, fetched }` of a list id or `'default'`, or null. Only the owner's copy, and only for 7 days after `fetched`. |
| `dropCopies()` / `dropList(id)` / `wipe()` | Delete the copies and the saved answer / the copy of one list / everything kept for the lists, the ticks that wait included (logout; answers how many ticks were waiting). |
| `outbox` | The store of the ticks that wait: `all()`, `put(entries)`, `remove(ids)`. Use core/outbox.js, not this. |
| `refused(e)` | Called by `describeError`: a 401, or a 403 that says the lists are off or not for this visitor, deletes the copies. |
| `onUpdate(fn)` | `fn()` when a worker of another build took over (the shell shows "Simmer was updated"). |
| `init()` | Follows the session: a login as somebody else deletes the copies of the user before. Called once by main.js. |
| `LIFETIME_MS`, `STALE_MS`, `FORMAT` | 7 days; 24 hours (the list page warns from there); the format of the database (a change empties it). |

### core/outbox.js

The ticks made without the server (docs/SHOPPING_LISTS.md section 8a). One entry per line with
the state wanted last, `{ id, list, item, checked, at, key, owner, tried }`, in the `outbox`
store of core/offline.js. `key` is the `Idempotency-Key` of the request the entry goes out in;
entries of one list share it (at most 200 per key).

| Export | What it does |
|---|---|
| `add(list, item, checked)` | Keep a tick for the user logged in now. Answers how many entries wait for the list (0: nothing could be kept). A line of a request that was already tried gets, with the rest of that request, a new key. |
| `waiting(list?)` / `applyTo(detail)` | The entries of the user logged in now / put them onto a ListDetail (each line shows the state that waits) and answer how many wait for it. |
| `replay()` | Send what waits: `GET /api/me`, then one `POST .../check` per key, then tell the listeners. One run at a time, never rejects, and costs nothing while the outbox is empty. It says in a toast what was sent, what was removed meanwhile (`not_found`), and what was dropped (another user, a deleted list, a refusal); with nobody logged in or a 401 the entries stay and a toast asks for the login. |
| `onReplayed(fn)` | `fn({ lists })` after a replay that sent or dropped something. The list page reads its list again. |
| `MAX_BATCH` | 200, the most lines one `POST .../check` takes. |

main.js calls `replay()` at the start, at a login, when a request succeeds again, when the
browser says it is online and when the page comes into view; views/shopping-list.js calls it
before every full read.

### core/shop-count.js

The number on the top bar's cart: how many lines of the default list are still to buy, or null
while it is not known or the visitor may not see the lists. It is read from
`GET /api/shopping/lists` (`counts.open` of the default list): for a new session, a moment
after every change the page sent to the shopping API (`state.onShoppingChanged`, which
core/api.js emits), and by `refreshIfOld()`. Without the server it is the number of the kept copy
(core/offline.js) with the ticks that wait. While the list page shows the default list, the page
says the number (`show(detail)`) and nothing is asked.

| Export | What it does |
|---|---|
| `get()` / `onCount(fn)` | The number or null / be told when it changes. |
| `refresh()` / `refreshSoon()` / `refreshIfOld()` | Read it now / in `SOON_MS` (300 ms; several calls read once) / when the last answer is older than `OLD_MS` (30 s; the shell calls it on a page change and when the page is looked at again). |
| `show(detail)` / `leave()` | The list page shows this ListDetail (the default list: its open lines are the number, at once) / it no longer shows the default list. |

### core/timers.js

| Export | What it does |
|---|---|
| `start({ seconds, label, recipeId, recipeTitle, key })` | Starts a timer and returns its id. With `key` (a timer chip) there is one timer per key: a key whose timer is not done returns that timer. Without `key` it starts an ad-hoc timer (`adhoc: true`, a key of its own), a new one on every call. A missing or blank `label` becomes the length in words ("10 minutes"). Call it from the user's tap: it unlocks the alarm sound. |
| `restart(id)` | Runs a finished timer again for the length it was started with (`initial`; added minutes are dropped). Does nothing for a timer that is not done. The dock offers it as "Start again" on finished ad-hoc timers; chip timers are reset from their chip. |
| `pause(id)` / `resume(id)` / `toggle(id)` / `addMinute(id)` / `cancel(id)` / `cancelAll()` | Controls. `resume` and `addMinute` unlock the sound too; `addMinute` on a finished timer runs it again for one minute. |
| `byKey(key)` / `list()` / `remaining(t)` | Read the store. |
| `subscribe(fn)` | Called on every change. |
| `paintChip(chip)` | Updates a timer chip (done for you on every tick). |
| `beep()` | The alarm pattern: three short beeps (Web Audio) and a vibration where supported; silent where there is no audio. |
| `initTimers(el)` | Used by main.js only: mounts the dock and restores timers kept for the tab. |

A Timer is `{ id, key, adhoc, label, recipeId, recipeTitle, seconds, initial, state, endAt, left }`:
`seconds` is the length plus added minutes, `initial` the length it was started with, `state`
`running`, `paused` or `done`. Timers kept by older code have no `adhoc` (they came from chips) and
no `initial` (`seconds` stands in). Running and paused timers are kept in `sessionStorage`
(`simmer-timers`); finished ones are not, so nothing alarms after a reload.

When a timer finishes, the store announces it once and sounds `beep()` at once and every 5
seconds, one pattern for all finished timers together, until the timer is cancelled, restarted,
given a minute or reset from its chip, and for at most 60 seconds after it finished. The store also
owns a prefix of the tab title: "Timer done · " while a finished timer is in the dock, else, while a
timer runs, the countdown of the one that ends soonest ("7:29 · "). Views keep setting the title
with `router.setTitle()`; the store notices a new title (it does not import the router) and puts
the prefix in front of it.

### core/themes.js (colour themes)

Six palettes (Paprika, Sage, Saffron, Blueberry, Plum, Charcoal), each light and dark, and a
mode: `auto` (follow the device), `light`, `dark`. The choice lives in two places: on `<html>`
as `data-palette="<id>"` and `data-theme="light|dark"` (absent = auto), and in
`localStorage["simmer-theme"]` (`{"palette", "mode"}`). It is a choice of the browser, the same
logged in or out, and is never sent to the server.

| Export | What it does |
|---|---|
| `THEMES` | `[{ id, name, blurb }]` in picker order. The ids are repeated in `theme-boot.js`; `theme.test.cjs` checks both lists match. |
| `MODES` | `[{ id, name }]`: `auto` "Match device", `light`, `dark`. |
| `DEFAULT_THEME` / `normalizeTheme(t)` | `{ palette: 'paprika', mode: 'auto' }` / a complete known theme from anything (unknown palette = Paprika, unknown mode = auto). |
| `currentTheme()` | The stored choice, else the defaults. |
| `applyTheme(t, { persist })` | Sets the attributes, stores the choice (unless `persist: false`), sets `<meta name="theme-color">` to the computed `--paper` and fires `simmer-theme` on `window`. No network. |
| `initTheme()` | Called once by the shell: re-applies the stored theme (sets the theme colour) and follows the device's light/dark switch. The picker calls `applyTheme`. |

`theme-boot.js` reads the same key in try/catch and sets the attributes before the stylesheets
load; anything missing or invalid means the defaults (a half-valid value keeps its valid half).
Never set `data-palette` / `data-theme` on `<html>` elsewhere; the style guide's temporary mode
switch restores the user's theme with `applyTheme(currentTheme(), { persist: false })` on leave.
Any element with `data-palette="<id>"` gets that palette's tokens, which is how previews work.

### core/print-links.js

Links printed as QR codes at the foot of a printed page: under a recipe and under a shopping
list (see "Print" in section 4). The encoder (`core/qr.js` with `vendor/qrcode.js`) is loaded by
this module on demand, never with a page.

| Export | What it does |
|---|---|
| `printLink(url, title, shown, ...more)` | `figure.print-link[data-qr]`: the code (when the encoder is loaded already) and a caption with the title, the address as written out and any further lines. Put it inside a `.print-only` element. |
| `qrWhenIdle()` | Loads the encoder when the browser is idle and draws every code still missing; a failure is silent. Call it after showing the page. |
| `printWithQr()` | For a Print item: loads the encoder and draws the codes, then `window.print()`. When the encoder cannot be loaded the visitor is told (`withModule`) and the page is printed without the codes. |
| `fillQrCodes()` | Loads the encoder (rejects when it cannot) and draws every code still missing. |

### core/markdown.js

| Export | What it does |
|---|---|
| `escapeHtml(s)` | Escapes text for HTML. |
| `renderMd(s)` | The escaped Markdown subset as an HTML string. |
| `setMarkdown(node, text)` | Renders an AI answer into a node. This is the app's only HTML sink. |

### shell.js and main.js

`initShell()` builds the top bar, the main menu (the hamburger button; its items follow `GET /api/me`, docs/ACCESS.md section 8), footer and connection banner, and starts
the theme (`initTheme()`). `loadFooter()` reloads the footer line. `main.js` exports
nothing. The menu's dialogs (Theme, Open on phone, Connect an AI assistant, Change password) and "Start a
timer" (`views/timer-new.js`, `openTimerDialog()`, an icon button in the bar for anyone who may
read; an item of the menu under 360px, where CSS hides the button) are loaded when they are opened
(`withModule`), not with the shell. "Install app" is the exception in part: `core/install.js` is
imported with the shell, so the browser's `beforeinstallprompt` is kept from the start, and only
the iPhone and iPad sheet (`views/install.js`, `openInstallSheet()`) is loaded on first use.

Without the server (core/offline.js, docs/SHOPPING_LISTS.md section 8a): `main.js` calls
`offline.init()` before the session is loaded, fetches the default shopping list in the
background once the session is known (and again when the user changes) and stores it, and loads
the session anew when the browser says it is online, the page comes into view or a request
succeeds while `state.offlineSession()` is true. At the same moments, and before the default
list is fetched, it sends the ticks that wait (`outbox.replay()`). The shell's connection banner (`#connection-banner`)
says "The shopping list is kept on this device: it can be read and ticked. Everything else
needs the server." with a link "Open the shopping list" while the lists are kept (on the list
page it is the title and "Try again" only: the note above the lines says the rest); "Try
again" also loads the session. "Log out" deletes the kept lists first, also when the server cannot be told; the
banner `#logout-warning` then says that this device is still logged in on the server. A worker
of another build shows the toast `#update-notice` ("Simmer was updated. Reload the page to use
the new version.", action "Reload page").

The Theme dialog (`views/theme-picker.js`, `css/theme.css`) is opened by `openThemeDialog()` from
"Theme" in the main menu, which everyone has (the footer no longer carries a Theme link; focus
returns to the menu button). It is a
`dialog()` titled "Theme" with a `fieldset` "Colours" of six cards and a `segmented()` "Light or
dark" (Match device / Light / Dark), then "Done". Each card is a `label.theme-option` around a
native radio that covers the whole card (the browser's radio keys: arrows move and choose, one
Tab stop), a `palettePreview(id)` (`.theme-preview[data-palette]`: paper, a surface card with ink
text and a quieter line, an ingredient mark and an accent button shape, `aria-hidden`) and the
name; the blurb is the radio's description. Focus starts on the chosen palette and returns to
the opener; Escape and the backdrop close it. A choice applies at once. When a logged-in save
fails, a warning in the dialog says once that the theme is kept on this device only (a toast if
the dialog is already closed); it is said again only after a save has worked.
`palettePreview()` is also used by the style guide's "Colour themes" section.

## 4. Components

Every component is shown in every state at `#/styleguide` (not linked from the app). Colours come
from tokens only. The tokens are defined in `css/base.css`: colours (`--paper`, `--surface`,
`--surface-2`, `--ink`, `--ink-2`, `--line`, `--field-line`, `--accent*`, `--ing*`, `--cw*`,
`--timer*`, `--ok*`, `--warn*`, `--bad*`, `--info*`, `--toast-*`), type (`--font-*`, `--fs-*`,
`--lh-*`), space (`--s1`…`--s7`), shape (`--r`, `--r-sm`, `--r-pill`), layout (`--content`,
`--content-wide`, `--reading`, `--gutter`, `--tap`, `--dock-h`) and motion. Dark values are under
`prefers-color-scheme` and `[data-theme="dark"]`. The colour tokens come in six palettes with the
same names: Paprika (default) in `base.css`, Sage, Saffron, Blueberry, Plum and Charcoal in
`css/themes.css`. `<html data-palette="<id>">` picks one; any element with `data-palette` gets that
palette in the current mode (live previews). Never hard-code a colour in a view stylesheet; add a
token to every palette instead. Check tokens, selectors and contrast of every palette with
`node tests/ui/tools/contrast.cjs` (it also fails on hard-coded colours).

### Layout and type (base.css)

```html
<div class="page stack-lg">            <!-- page column; stack-xs|sm|(none)|lg|xl = vertical rhythm -->
  <div class="page-head"><a class="back-link" href="#/">All recipes</a><h1 class="title-xl">Garlic Pasta</h1><p class="lead">…</p></div>
  <div class="cluster">…</div>          <!-- wrapping row with gaps; .row (no wrap), .spread (space-between), .grow -->
  <ul class="grid-cards">…</ul>         <!-- 1/2/3 columns at 600/960px; the home Cards grid goes on to 4 and 5 -->
  <div class="split">…</div>            <!-- two columns from 960px -->
  <p class="reading reading-text">…</p> <!-- 65ch measure, 18px -->
  <span class="eyebrow">Step 3 of 8</span> <span class="muted small">…</span> <span class="num">12:05</span>
  <span class="vh">screen-reader only</span>
</div>
```

`.container` (content width), `.scroll-x`, `.center`, `.display`, `.xsmall`.

#### The wide home column

`--content` (1080px) is the width of the page column and of everything lined up with it: `.page`,
`.container` (the top bar and the footer), `.global-banners` and the editor's save bar. One screen
is wider. The home page (`div.page.home`) always carries `data-layout="grid"` (Cards) or `"list"`
(`views/home.js` sets it when it builds the page and again in `setLayout()`), and `css/home.css`
has `:root:has(.home[data-layout="grid"]) { --content: var(--content-wide); }` (1760px). The token
is set at the root so that the page, the top bar, the banners and the footer widen together and
keep one left and right edge. The List layout takes the same wide column from 1680px only
(`@media (min-width: 1680px) { :root:has(.home[data-layout="list"]) … }`); below that, and on
every other screen, the column stays 1080px.

- In that column the card grid goes on from the shared 1/2/3 columns to 4 from 1340px and 5 from
  1680px (`.home[data-layout="grid"] .grid-cards:not(.is-list)` in `home.css`). `.grid-cards` in
  `base.css` stays 1/2/3 for every other use; do not add columns there.
- From 1680px the List layout shows two columns of rows (`.recipe-grid.is-list`), read across and
  then down, and its six row skeletons (`.home-skeleton-list`) do the same. Two columns must not
  start where a row would be narrower than 720px: below that width a row stacks its foot under
  its head (the 720px rule for `.recipe-grid.is-list .recipe-card` is a viewport query, so it
  would not notice a narrow column).
- The breakpoints 1340 and 1680 appear in these places, which must change together: the Cards
  columns, the Cards skeleton counts, the List's wide column, the List's two columns and its
  skeleton (all in `home.css`). Card pictures are always the thumbnail (no `sizes`, no `srcset`).
- In the List layout a row off screen is not laid out or painted (`content-visibility: auto` on
  `.recipe-grid.is-list .recipe-card`, `contain-intrinsic-block-size: auto 120px`, `122px` from
  600px). Not in the Cards layout: `content-visibility` brings layout containment, which turns the
  cards' subgrid off, and the heads and feet of a row would no longer line up. Change the row
  estimate with the row's height.
- The Cards skeleton renders ten placeholders and `home.css` shows 6, 8 or 10 of them (below
  1340px, from 1340px, from 1680px): two full rows of the widest grid. A different column count
  needs a different count here, and enough placeholders in `home.js`.
- `PIC.grid.sizes` names the card's width per range: `340px` from 1680px (the widest card, five in
  1760px), then `25vw`, `33vw`, `50vw`, `100vw`. Work it out again when `--content-wide`, the gap
  or a column count changes.
- To widen another screen, set `--content` at the root in the same way, behind a selector that
  only matches while that screen is shown. Anything that must keep its width on a wide screen
  takes its own measure and not `--content`.
- The top bar and the footer change width when the user arrives at or leaves the wide column
  (home in Cards, or in List from 1680px).
  Keep what sits in them anchored to the left and right ends; nothing there may depend on the
  bar's width.

### Buttons

```html
<button class="btn btn-primary">Save recipe</button>
<button class="btn">Cancel</button>
<button class="btn btn-quiet">Edit</button>
<button class="btn btn-danger">Delete</button>   <!-- .btn-quiet.btn-danger for a quiet one -->
<button class="btn btn-icon" aria-label="More"><svg class="icon">…</svg></button>
<button class="btn btn-sm">Small</button> <button class="btn btn-lg">Large</button>
<button class="btn btn-round btn-icon" aria-label="Add">…</button> <button class="btn btn-primary btn-block">Log in</button>
<div class="btn-row">…</div> <button class="link-btn">Clear search</button>
```

Prefer `button({...})`. Touch layouts get 44px targets automatically.

### Form fields

```html
<div class="field"><label class="label" for="t">Title</label><input class="input" id="t" aria-describedby="t-h"><div class="hint" id="t-h">…</div><div class="field-error" role="alert">…</div></div>
<textarea class="textarea"></textarea> <select class="select">…</select>
<div class="input-wrap"><svg class="icon">…</svg><input class="input" type="search"></div>
<label class="check"><input type="checkbox"> Remember</label>
<div class="form-grid">…two columns from 600px…</div>
<div class="chip-input"><span class="chip-token" data-kind="tag" data-name="quick"><span>quick</span><button aria-label="Remove tag quick">…</button></span><input></div>
```

Use `field()`, `input()`, `textarea()`, `select()` and `chipInput()`.

### Pills, tags and chips

```html
<button class="pill" aria-pressed="true">Vegetarian <span class="count">4</span></button>
<div class="tags"><span class="tag tag-cat">Dinner</span><span class="tag">quick</span><span class="tag tag-stale">stale</span><span class="tag tag-ok">pass</span></div>
<span class="chip chip-ing"><span class="chip-qty">2 tbsp</span> olive oil</span>   <!-- .chip-qty never breaks inside --> <span class="chip chip-cw">large pan</span>
<button class="chip chip-timer is-running"><svg class="icon">…</svg><span class="chip-label">1:59</span></button> <!-- is-paused | is-done -->
```

### Cards

```html
<a class="card card-link" href="#/r/x"><h3 class="card-title">Garlic Pasta</h3><p class="card-text">…</p><div class="meta">…</div></a>
<div class="card card-lg">…</div> <div class="card card-quiet">…</div>
<button class="choice-card"><svg class="icon">…</svg><span>From a web page</span></button>
```

### Banners and toasts

```html
<div class="banner banner-warn" role="status"><svg class="icon">…</svg><div class="banner-body"><div class="banner-title">…</div><div class="banner-msg">…</div><div class="banner-actions">…</div></div></div>
<!-- banner-info | banner-ok | banner-warn | banner-error (role="alert") -->
<div id="toasts" class="toasts"><div class="toast" data-kind="ok"><svg class="icon">…</svg><span class="toast-msg">Recipe saved.</span></div></div>
```

Use `banner()`, `errorBanner()` and `toast()`. `.global-banners` / `.page-banners` hold banners
above the page. The one error toast of the core is `withModule`'s "could not be loaded" message:
it answers a click anywhere on the page, so it is shown where the visitor is looking, and it
stays until dismissed (it has an action).

### Dialog, sheet and menu

```html
<dialog class="dialog" aria-labelledby="h"><div class="dialog-head"><h2 class="dialog-title" id="h">…</h2><button class="btn btn-quiet btn-icon dialog-close" aria-label="Close">…</button></div><div class="dialog-body">…</div><div class="dialog-foot">…</div></dialog>
<dialog class="sheet">…same parts…</dialog>   <!-- .sheet-bottom, .sheet-wide, .dialog-wide -->
<div class="menu-wrap"><button aria-haspopup="menu" aria-expanded="false">…</button>
  <div class="menu" role="menu"><div class="menu-head">…</div><div class="menu-sep"></div><button class="menu-item" role="menuitem">…</button></div></div>
```

A menu of choices marks its items `role="menuitemradio"` with `aria-checked`, and lays each out as tick, name, count:

```html
<button class="menu-item" role="menuitemradio" aria-checked="true"><span class="menu-check">✓</span><span class="menu-label">italian</span><span class="menu-count">3</span></button>
<button class="menu-item" role="menuitemradio" aria-checked="false" aria-disabled="true">…</button> <!-- would give nothing: cannot be chosen -->
```

Always use `dialog()`, `sheet()`, `confirmDialog()` and `menu()`. They handle focus trapping, Escape,
the backdrop, focus return and the phone layout.

### Loading, disclosure, segmented, empty state, table, prose

```html
<div class="skeleton skeleton-title"></div><div class="skeleton skeleton-line"></div><div class="skeleton-card">…</div> <!-- skeleton-block | skeleton-pill -->
<span class="spinner"></span> <div class="busy-line">…<button class="btn btn-sm">Cancel</button></div>
<details class="disclosure"><summary>Advanced</summary><div class="disclosure-body">…</div></details> <!-- .disclosure-plain: inline link style -->
<div class="segmented" role="radiogroup"><button role="radio" aria-checked="true">Form</button>…</div>
<div class="empty-state"><div class="empty-icon">…</div><h2>No recipes yet</h2><p>…</p></div>
<table class="table">…</table> <div class="prose">AI answer</div> <hr class="divider"> <kbd class="kbd-hint">Ctrl V</kbd>
```

### Recipe rendering (render.js output)

`.recipe-body`, `.recipe-section-title`, `ul.ingredients` (`.checklist`) > `li.ingredient` with
`.qty`, `ul.cookware-list`, `.method`, `h3.method-section-title`, `ol.steps` (numbering continues
across sections via `start`), `div.note[role=note]`, `.recipe-text`, `.meta`, `.section-title`.

The recipe page (and a temporary variation) wraps the ingredients section in a panel with
`views/recipe.js` `ingredientsPanel()`: `.recipe-panel`, whose heading row `.ing-head` holds the
title and `.ing-tools` (the "By weight" toggle, below, and on phones the Hide/Show toggle
`.ing-toggle`, `aria-expanded`, which collapses the list). Under the list, once a box is ticked, one
line `.tick-line`: the count `.tick-count` ("2 of 8 ticked", `aria-live="polite"`) and a quiet small
button "Clear" (`.clear-ticks`, named "Clear ticks") that unticks all and puts the focus on the
first checkbox. Neither is printed.

### Shopping lists (views/shopping-*.js, css/shopping.css)

The lists of docs/SHOPPING_LISTS.md against docs/SHOPPING_API.md. Everything follows
`state.shopping()` (GET /api/me `shopping.enabled`) and the groups `shopping_read` /
`shopping_write`: `state.shoppingOn()` is "the switch is on and the visitor may read", and
`canWrite()` (shopping-common.js) "and may change". The routes carry `needs: 'shopping_read'` and
`feature: 'shopping'`: while the switch is off the router shows "Not available" ("The shopping
lists are switched off on this server…") to everyone, before any login. The shell has "Shopping
list" (`.shop-link`, icon `cart`, icon only: the name is its tooltip and accessible name) in the
bar from 600px and as an item of the menu. Both carry the number of lines still to buy on the
default list when there are any (core/shop-count.js): `.shop-link-count` in the icon's corner
("99+" from 100), "Shopping list, 7 to buy" as the link's name, and the menu item's `count`.

- `views/shopping-common.js`: the paths (`listPath`, `itemPath`), `write()` (JSON with an
  `Idempotency-Key`), `apartWords(reason)` (the words for `apart`, the engine's first reason:
  `no_density`, `not_weighed`, `density_unconfirmed`, `needs_conversion`, `package`; an unknown
  reason is null and shows nothing), `sourceWords(item)`, `groupLines(detail, 'aisle'|'recipe')`,
  `syncWords(destination)`, and the grouping kept in `localStorage["simmer-shopping-group"]`.
- `views/shopping-list.js` (`#/shopping`, `#/shopping/<id>`): `.shop-page` with the title, a
  list picker (`button.shop-picker` "Choose a list", a `menu()` "Lists": the lists as
  `menuitemradio` with their open count, "Archived" apart, "New list…"), the lead ("7 to buy · 1
  in the cart", and `.shop-sync` `is-ok|is-pending|is-error` when the list has a destination), a
  `role="progressbar"` "In the cart" (`.shop-progress`, width from `--done`), `.shop-tools`
  (`segmented()` "Group the lines", the menu "Send" with `.shop-dest`, Copy as text and Print, and
  the menu "List actions": Rename…, Make default, Archive, Bring back from the archive, Delete…,
  Staples and aisles), then `.shop-layout`: `.shop-main` (`form.shop-add`, `.shop-msg` for
  errors, `.shop-board` with a `section.shop-group` per aisle or recipe and `section.shop-cart`)
  and `aside.shop-side` (`.shop-recipes`, `.shop-staples`).
  A line is `li.shop-line[data-item-id]` (`.is-checked` in the cart): `label.shop-tick` around a
  native checkbox and `.shop-text` (`.shop-amount`, `.shop-name`, `.shop-hint` for `unit_hint`),
  `button.shop-more` "Change <text>" (the sheet), and `.shop-info`: `.shop-meta` (`.shop-apart`,
  `.shop-remote`, `.shop-extra`, `.shop-src`), `.shop-override` with "Use the calculated amount",
  `.shop-note`, `.shop-bought`, and `.shop-question` (Use “suggestion” / Keep apart / Type it).
  Without `shopping_write` a line is `div.shop-tick.is-static` with `.shop-box`, and no control
  changes anything. Ticks are shown at once, sent (`/check` with a state), corrected from the
  answer and offered for undo in a toast; the focus moves to the next open line. Deleting a line
  calls the API at once; "Undo" brings it back as it was, links to recipes included (`POST
  /api/shopping/items/{id}/restore`; a 404 shows the error). A pasted text with
  line breaks in the add field adds every line. Every control keeps its place across a redraw by
  its `data-fkey`.
  Every `POLL_MS` (5 s) while `document.hidden` is false the page asks `/changes?since=` and reads
  the list when it changed; while a line is edited (an answer being typed, the sheet open) or a
  write is on its way it waits and reads afterwards. A 409 reads the list and says so in a toast.
  "Recipes on this list": `li.shop-recipe[data-list-recipe-id]` with `.shop-recipe-head` (the
  title, a link while the recipe exists; "8 servings · 3 lines", or "×1.5" for a recipe scaled by
  factor; `.shop-recipe-changed` "changed since it was added" when `recipe_changed`) and, with
  `shopping_write`, `.shop-recipe-actions` holding the menu `button.shop-recipe-more` "Actions for
  <title>" (a `menu()` named by the title: a header "<title> · its lines are marked", "Change
  servings…", "Refresh from the recipe" only when `recipe_changed`, "Open recipe" while it exists,
  and "Remove from the list…"). A sub-recipe (`parent_id`) is nested in `ul.shop-recipe-subs`
  ("Added with <title>", `.is-sub`, no menu of its own; its lines count with the parent's).
  Hovering or focusing a recipe's head, and its open menu, mark its lines and its sub-recipes'
  lines with `highlightLines(item_ids)` (`.is-highlighted`). "Change servings…" opens
  `views/shopping-recipe.js` `openRescale(r, { subs, save, closed })`, a bottom sheet "Servings of
  “…”" with the same stepper as the Add dialog (a factor field for a recipe without servings);
  with sub-recipes it says they change too and Save asks first ("Change <names> too?"). Remove
  asks with what goes ("1 line of its own goes. Its share comes off 1 line it shares with other
  recipes (onions). 1 line you ticked or changed by hand stays.", and the sub-recipes). Every one of
  them sends the list's `revision` (`expected_revision`, in the query for DELETE), takes the
  answer's `detail` and redraws; the focus goes back to the menu button (Remove: the add field); a
  409 reads the list again with the usual toast.
  Printing (`@media print` in shopping.css) prints the title and the open lines by aisle, each
  with an empty box (`.shop-tick::before`); the cart, the side panel and every control are left out.
  The paper ends with `li.shop-print-foot.print-only` (`printFoot`, made once per visit): a
  `printLink()` figure (`core/print-links.js`, see "Print" below) of the list's address
  (`#/shopping/<id>`, also for the default list), 25 mm wide, and `span.shop-printed`, which a
  `beforeprint` listener fills ("Printed 12 December at 17:49", `toLocaleString`), so the time is
  right from the Print item and from the browser's own menu. `render()` appends it to the last
  group's `ul.shop-lines` (to a list of its own in the board when nothing is open): Chromium
  honours `break-before: avoid` there, between sibling entries, and not after the board or the
  group, so the foot is never alone on a new sheet. A group of 30 lines or more may break between
  its lines (shorter groups are kept whole, with the foot when they are the last).
- `views/shopping-add.js` (loaded on first use from the recipe page): `openAddToList(recipe)`,
  the "Add to list" dialog of docs/SHOPPING_LISTS.md section 3.1 (`dialog.shop-add-dialog`, wide;
  a bottom sheet below 600px), titled "Add to shopping list". The recipe page shows
  `button.recipe-shop` "Add to list" (icon `cart-plus`: the plain `cart` is the top bar's link to
  the list; `aria-label` and `title` "Add to list",
  default style, never primary) right after Scale when `state.shoppingOn()` and
  `can('shopping_write')`; the page shows itself again when either changes. It is labelled in the
  plain action row from 600px; under a picture it is a third, icon-only column beside Cook and
  Scale (`.recipe-actions.has-shop`, `1fr 1fr auto`); on a phone without a picture it is icon only
  in the first row beside Cook (Cook spans two columns), so the header gets no taller. The dialog:
  - Opening: the first preview is sent at once for the list `default`, while `GET
    /api/shopping/lists` fills the picker; once the lists are in, the default list's id is used.
    A second preview is asked only when the preview's `list.id` is not that list. A failed list
    read shows its `errorBanner`; the picker stays disabled. The dialog does not read `GET
    /api/shopping/staples`: the household setting comes with the preview
    (`skip_staples_default`). The preview is a read-only POST (`READ_ONLY_POST` in `core/api.js`):
    it forgets no cached read and does not make the top bar's cart count read the lists again.
  - `.shop-add-head`: the title and "Adds to" (a `select()` of the lists that are not archived,
    the default one chosen and marked "(default)"; disabled with one list). Below, "Servings"
    (Fewer/More around a number, hint "The recipe makes N.") starting at `startingAmount(r)`: the
    Scale sheet's last choice for the recipe in this tab (`simmer-scale:<id>`, servings or
    factor × servings), else the recipe's; a recipe without numeric servings gets "Factor"
    instead (0.05 to 20). A change waits `PREVIEW_DELAY` (300 ms) after typing and `STEP_DELAY`
    (120 ms) after Fewer/More (quick clicks still make one request), shows `.shop-add-busy`
    "Updating…" and dims `.shop-add-lines` (`is-updating`, `aria-busy`), and sends a new preview;
    only the newest answer is shown (a number per request and an `AbortController`). Add is
    disabled while a preview is out. A value out of range is marked on the field and not sent.
  - A preview with `suggesting: true` (the server still asks the AI about aisles or amounts) is
    asked for again, quietly, after `FOLLOW_DELAYS` (2.5 s, then 4, 6 and 8 s while it still says
    `suggesting`; at most four in a row). No "Updating…", no dimming, Add stays enabled; the
    answer is shown like any preview, the focus put back by `data-fkey`, and "Preview updated" is
    announced only when the count changes. A change of servings, list, staples or an expansion,
    Add, a staple marking and closing stop it (the same request number and `AbortController`). It
    waits (`FOLLOW_WAIT`, 1 s, then looks again) while a text box of the lines has the focus or
    "Servings of <title>" is open. A failed follow-up is ignored.
  - "Will be added · amounts for N servings (×f)" and `ul.shop-add-items`: per line
    `li.shop-add-item[data-line-id][data-effect]` with `label.shop-add-tick` (a checkbox starting
    at `selected`, the amount in bold, the name, `.shop-add-tag` "optional" / "staple"), the aisle
    (`.shop-add-aisle`, with "AI guess" when `aisle_source` is `ai`), the jar (`button.shop-add-jar`,
    quiet, icon only, `aria-label` and `title` "I always have <name>"; 36px, 44px on touch and
    phones; a `.shop-add-jar-gap` of the same size on a line without one, so the aisles and the
    jars line up at the right edge), and `.shop-add-info`:
    `.shop-add-merge` "On the list: <before> → <after>" for `merge` ("Already in the cart;
    nothing changes." when `unchanged`), `.shop-add-extra` "Already in the cart, so this goes on a
    new line." for `extra`, `.shop-add-removed` "You removed this from the list. Tick it to add it
    again." for `removed` (unticked: the server leaves it off unless it is in `include`; on a raise
    "…, so it stays off."), "On one line with the other <name> here: <after>" for a `new` line with
    `with`, the `apartWords()` reason, the question (shown once, at the first line of its
    `question_id`)
    (`fieldset.shop-add-question` "Combine … ?": "Use “…”" (preselected; `.shop-add-tag.is-ai`
    "suggested by AI" when its source is `ai`), "Keep apart", "Type it:" with a box "What to buy of
    <name>"; nothing is sent until Add, an empty typed answer is refused there; an answer the
    visitor has not touched is set again from each new preview, so it follows a suggestion that
    arrives later, while a chosen one stays), and for a
    reference `.shop-add-ref` "You have a recipe: <title>. Add its ingredients instead" (with
    `needs_servings` it first asks "Servings of <title>" inline). An expanded reference's box is
    disabled and struck through; its recipe's lines follow in `.shop-add-sub` with a heading
    "<title> · N servings" (matched to the reference by the entry's `parent` and `path`, else by
    order), and "Add the line “…” instead" takes it back. The heading ends " · [jar] marks what you
    always have" (the jar decorative) except for a raise.
  - The jar: no jar on the lines of a raise, a reference (expanded or not), a line whose food is a
    staple, or a line without `food_key`; nested lines of an expanded reference have one. It sends
    `PUT /api/shopping/staples/{name}` (the line's `name`, whose food key is the line's) and a new
    preview: the line moves to "Staples, left out" and its own include/exclude go; with "Skip
    staples" off it stays, tagged "staple". `.shop-add-marked` (a `banner-ok` without icon and
    without a role) at the top of the lines: "**<Name> is a staple now.** It is left out of this
    add and of later ones." (or "Staples are added this time, so it stays on this add.") and
    `.shop-add-undo` "Undo" (`aria-label` "Undo: <name> is not a staple"; 44px on touch): `DELETE
    …/staples/{name}` (a 404 counts as done) and a new preview, the line's choice as it was. Only
    the latest marking has a notice; any other change of the preview, or closing, ends it. The
    announcer says the notice and the count ("… 6 lines to add."). The focus goes to the next
    line's jar (else the one before, else Undo); after Undo, to the line's jar. Add is disabled
    meanwhile. A failed PUT shows `errorBanner` in `.shop-add-msg`, changes nothing, and keeps the
    focus on the jar.
  - `fieldset.shop-add-present` when `present`: "Raise it to N servings" (default; N is what is
    on the list plus the servings chosen) or "Add it a second time"; a change asks for a new
    preview. A raise is headed "Will change on the list · the recipe in all, amounts for N
    servings (×f)" and its lines (`r<i>-s<k>`) have disabled boxes: they follow the recipe, and
    are never sent in `exclude`/`include`.
  - `section.shop-add-staples` "Staples, left out" (the filled jar in front, decorative): a dashed `.shop-add-chip` per skipped staple
    ("Add <name> (<amount>) back", which moves it into the list ticked and focuses it), and the
    switch "Skip staples for this add" (starts at the household setting, the preview's
    `skip_staples_default`; sent as `skip_staples` only once changed).
  - The foot: "Edit staples" (link), Cancel, and "Add N items" (primary). The commit sends the
    preview's request again with `preview_token`, `answers` (every question: the choice shown),
    `exclude`/`include` (only where the visitor changed `selected`) and the preview's `learned`
    unchanged. A 409 `preview_expired` shows `error.preview` with an info banner "The list changed
    meanwhile" that takes the focus; choices whose line ids or question ids are still there are
    kept. Success closes the dialog and toasts "Added to <list>." with "Show list"; when the answer
    has `skipped` lines it adds "N line(s) you removed from the list stay(s) off." Refresh from the
    recipe on the list says the same after "“T” is up to date with the recipe."
  - Focus: it opens on the servings; every redraw puts the focus back by `data-fkey`, or where an
    action asked (`st.focusKey`: the line added back, the way back from an expansion).
- `views/shopping-item.js`: `openItemSheet(item, { aisles, save, remove, staple, closed })`, a
  `sheet()` "Change “…”" with Amount, Name, Note and Aisle (its hint: "Also where “food” goes on
  later lists." or "Only this line moves."), `.shop-item-staple`, Delete, Cancel and Save; only
  changed fields are sent with the item's revision. `.shop-item-staple` is a quiet button "I
  always have this" (icon `jar`) with a hint ("Makes “food” a staple: this line comes off the
  list, and later adds leave it out."), on its own row under Aisle, above the action bar, so the
  bar keeps Delete, Cancel and Save on a phone. It is shown for a line with `food_key` once `GET
  /api/shopping/staples` says the food is not a staple (its key or a synonym, compared lower
  case). It sends `PUT /api/shopping/staples/{name}` (the line's name; its `food_key` when the
  name was changed by hand, since the key stays the first one's); a failure is shown in the
  sheet, nothing is removed. Then the sheet closes and the list deletes the line as Delete does
  (focus on the next line); the toast "<Name> is a staple now, and off this list." has Undo, which
  restores the line (`POST …/restore`) and deletes the staple ("“…” is back on the list, and
  <name> is not a staple any more."). When the delete fails the staple stays, and `.shop-msg`
  says "<Name> is a staple now, but this line could not be taken off the list."
- `views/shopping-staples.js`: one page of three sections, each a `.shop-card` under its own
  address: Staples (`#/shopping/staples`), Aisle order (`#/shopping/aisles`) and Aisle for each
  food (`#/shopping/foods`, "Food aisles" in the menu). A menu of the three (`nav.set-menu.shop-menu`, in the `.set-layout`
  of the settings) stands on the left from 820px and as a row above the section below that; the
  open one has `aria-current="page"`. The route names the section in `inPlace`, so the view's
  `update()` swaps the card (`.shop-slot`), scrolls to the top and puts the focus on the card's
  `h2`; the title is "<section> · Staples and aisles". The three GETs are made once for the
  page. Staples: the switch
  "Skip staples when adding recipes" (`role="switch"`), `ul.staple-list` (each with "Running low"
  as an `aria-pressed` button, "Synonyms of …" in a dialog, "Remove …"), "Add a staple", and
  `.shop-suggest` (Add / Dismiss). Aisle order: `ol.aisle-list`, each row with a handle "Move …"
  (`.aisle-grip`, six dots): dragged with Pointer Events (mouse, touch, pen; `touch-action: none`
  on the handle only, the page scrolls near the window's edges, Escape or `pointercancel` puts it
  back) or moved with the Up and Down arrow keys (the focus stays on the handle; at an end nothing
  happens), "Rename …", "Remove …" (asked; the items go to Other), "Add an aisle" (placed
  before Other). Other has neither Rename nor Remove, and moves like the others. Every
  change sends the whole order, one write after another. Above the order, `.shop-store`: a
  `select` "Store" when there are several stores (a backup can bring more), else "Store:
  <name>" (`.shop-store-name`); with write access "Rename store" (a dialog "Rename “…”", `PATCH
  /api/shopping/stores/{id}`) and, with more than one store, "Remove store" (asked: "Its aisles go
  with it. A store that a list is sorted by cannot be removed."; `DELETE`; the server's refusal is
  shown in `.shop-msg`; then the first store is shown). "Aisle for each food" (`.food-card`):
  `GET /api/shopping/foods`, a search field "Find a
  food" (by name, key or aisle; `.food-count` "3 foods found"), the first 30 then "Show all N",
  and per food `li.food[data-food]` with its name, `.food-source` (`is-rule` "rule", `is-ai` "AI
  guess", `is-user` "set by hand") and a `select.food-aisle` "Aisle for <name>" (`PUT
  /api/shopping/foods/{name}/aisle`; the source becomes "set by hand", and a toast says "“…”
  goes in <aisle> from now on."). The list holds only foods with a learned aisle, so it is empty
  until something was put on a list ("No foods yet. …"). A name typed into the search that is
  not one of them gets a row `.food-new` "“…” has no aisle yet." with a `select` "Aisle for
  <name>" ("Choose an aisle…"): choosing stores it, the foods are read again and the focus goes
  to the new row's picker. Read only: the aisle as text, and no such row.

- **The destination** (docs/SHOPPING_LISTS.md section 6, docs/SHOPPING_API.md "Destinations").
  `views/shopping-sync.js` holds the words both sides share: `typeInfo(name, title)` (title,
  icon, card text, the address, user and secret labels, placeholders and hints, and the
  capabilities expected until the server says, for `none`, `home_assistant`, `caldav` and
  `webhook`; any other name gets general words and the server's title), `capTags(caps)` /
  `tagRow(caps)` ("Two-way" or "Sends only", "Makes lists", "Aisles as categories", "Notes",
  "Live updates"), `statusWords` / `statusTag` (`.shop-sync is-ok|is-pending|is-error|is-none`),
  `statusLines(d)` ("Sent 4 min ago", "Read …", "Last synced …", the last error, "Next try in
  40 s"; times are `<time>` with the full date as `title`), `testFailure(kind)` (a title and a
  sentence per `unreachable`, `refused`, `remote`, `settings`, `unsupported`), `destinationName`,
  `destinationHeader(d)` (the `.shop-dest` head of the Send menu) and `syncList(id)` (`POST
  …/sync?wait=10`). The list page's "Send" menu shows the head, "Sync now" (with
  `shopping_write`; the answer's `destination` replaces the list's and the focus goes back to
  Send) and, for an administrator, "Set up in Settings" (`#/settings/shopping`). A list without a
  destination shows nothing about destinations.
  Settings → Shopping lists (`views/settings/shopping.js`, `settings/shopping-destination.js`,
  styles `.dest-*` in `css/settings.css`) adds `section.dest` "Where lists go" to the panel, only
  on the settings page and only while the switch is saved on (else one sentence; unticking the
  switch in the form hides it). It reads `GET /api/shopping/destination` and draws
  `fieldset.dest-types` "Keep the lists in sync with": one `label.dest-type[data-type]` card per
  entry of `types` (a native radio, name, text, tags). The fields of the chosen type follow
  (`.dest-fields`): address, user (CalDAV and unknown types), the secret (`.dest-secret`: saved
  shows "Saved. It is not shown." and Replace, which opens a password field with Show and "Keep
  the saved one"; given by a variable it is a fixed field "Set by a variable"; the value is never
  in the page), "Check for changes there" (two-way types), Direction (`choice()`, two-way types),
  "Each item carries" (types with lists), "A new list made in Simmer" (types that make lists, and
  the webhook), a certificate in a disclosure, and "Test connection" (the values as typed, with
  the typed secret only; the answer's capabilities update the cards and the fields). What was
  typed for one type is kept while another is tried. Saving goes through the form of
  `settings/server.js`, which asks a panel for two optional things: `beforeSave(change)` (here:
  a confirmation "Stop syncing these lists?" when another type, address or user would drop the
  mappings; `.dest-drop-note` says it beforehand) and `after`, drawn below the form:
  `section.dest-map-wrap` "Which list goes where", acting at once. Its `table.dest-table` has a
  row `tr[data-list-id][data-status]` per list that is not archived (and archived ones still
  synced): a picker of the lists there (taken and read-only ones disabled and saying why, "Make
  “…” there" where the type can) with a button that appears when the choice changes ("Link",
  "Use this list" after asking, "Make it", "Stop syncing"), or for a type without lists a
  `role="switch"` per list; the status and its lines; "Sync now" and "Stop syncing" (asked: the
  items there stay). Under it `.dest-explainer`: what happens to a change made there, for the
  direction in effect. A 409 is said in `.dest-map-msg` and the table is read again.

Without the server (`offline.test.cjs`): when a read gets no answer and the lists are kept
(`offline.active()`), `show()` draws the copy of core/offline.js. The view then has `offline:
true` and `fetched` (when the server last gave or confirmed the list); `canWrite()` of the view
is false, so nothing that changes the list is drawn, as for a visitor without `shopping_write`,
except the tick boxes: `canTick()` is true on a copy for a visitor with `shopping_write`. A tick
there changes the copy and goes to core/outbox.js (`outbox.add`); a tick whose request gets no
answer does the same and switches to the copy. `view.waiting` counts the entries of this list.
Above the lines stands `.shop-offline`, a `banner()` with `role="status"`: "Saved copy from
14:05. Ticks are sent when the connection is back." or "… 3 ticks waiting to be sent.", and from
24 hours (`is-stale`, kind `warn`) "This copy is more than a day old." with the date. The note
also stands above the server's list while ticks wait (a refusal or a failing server), with the
count alone. `refresh()` sends the ticks first (`outbox.replay()`), and puts the ones that
still wait onto what it read (`outbox.applyTo`). The poll keeps running: while offline it reads the list in
full, and the first read that succeeds removes the note and draws the list for changing again
(after loading the session anew when it was a saved one). A request that gets no answer under
an open page switches to the same state. The page stores the list after every answer that
carries it and at most every 30 seconds after an unchanged poll. A list with no copy shows the
empty state "This list is not kept on this device". Home shows `.home-offline` ("The recipes
need the server", button "Open the shopping list") in place of the failed recipe list.
`canWrite()` of shopping-common.js is false while `state.offlineSession()`.

Tests: `shopping.test.cjs`, `shopping_add.test.cjs` (Add to list, the recipe menu, foods; and
the states in `a11y.test.cjs`), `shopping_staple_mark.test.cjs` (the jar in the dialog, the
sheet's "I always have this"), `shopping_dest.test.cjs` (the destination in Settings and in the
Send menu; stub `tests/ui/lib/stub-shopping-dest.cjs`: `opts.shoppingDest` with `settings`,
`secret`, `secretFixed`, `types`, `capabilities`, `remote`, `mappings`, `test`, `syncDone`,
`syncError`; `stub.destState()`, `stub.destSet(listId, fields)`, `stub.destRemote(type, lists)`;
the test answer follows the address: "unreachable", "refused", "broken", "unsupported"). The stub is
`tests/ui/lib/stub-shopping.cjs`: `opts.shopping` (`{ enabled, unit_hint, offline }`), `opts.shoppingSeed`
or `stub.seedShopping()` (lists with items of any shape), `stub.shopState()`, and
`stub.shopEdit(list, fn)` for a change made behind the page's back; `SAMPLE` is a list with a
line of every kind. "Recipes on a list" too: preview, commit, rescale, remove, refresh,
`GET /api/shopping/foods` and restore; the lines a preview offers are seeded per recipe
(`offers`, else read from the recipe's ingredients), `foods` seeds food aisles with their source,
`stub.shopExpirePreviews(n)` makes the next commits answer `preview_expired`,
`stub.shopSuggesting(n, { aisles, suggestions })` makes the next previews say `suggesting` and
the ones after bring the AI's answers; `OFFERS` and
`ADD_SAMPLE` give Garlic Pasta a line of every kind.

### Meal plan (views/meal-plan*.js, views/home-today.js, css/meal-plan.css)

The plan of docs/MEAL_PLAN.md (sections 2 and 14, 14.1 to 14.4 for the page) against its sections 4
and 14.9. Everything follows `state.mealPlan()` (GET /api/me `meal_plan`: `enabled`, `week_start`,
`home_today`) and the groups `meal_plan_read` / `meal_plan_write`: `state.mealPlanOn()` is "the
switch is on and the visitor may read", `canWrite()` (meal-plan-common.js) "and may change". The
route carries `needs: 'meal_plan_read'` and `feature: 'meal_plan'`: while the switch is off the
router shows "Not available" ("The meal plan is switched off on this server…") to everyone. The
shell has "Meal plan" (`.plan-link`, icon `calendar`, icon only, named by its tooltip) left of the
cart from 600px, and an item of the menu above "Shopping list"; both only while
`state.mealPlanOn()`.

- `views/meal-plan-common.js`: the paths (`rangePath`, `entryPath`, `SHIFT`), `write()` (JSON with
  an `Idempotency-Key`), the days (`today()`, the browser's day; `weekStart()` by `week_start`;
  `addDays`, `dayShort`, `dayLong`, `rangeText`, …), `entryTitle`, `amountText`, the names of the
  second version's answers in one block (`shelfOf`, `onShelf`, `isDone`, `removedLeftovers`,
  `shiftAnswer`, `shiftChoice`), and `rememberScale(entry)`, which sets the scale the recipe page
  remembers for the tab (`simmer-scale:<id>`) to the entry's servings or factor before a card opens
  the recipe or Cook. So the server and the recipe page need nothing of their own for "open at the
  planned servings".
- `views/meal-plan.js`: `#/plan` opens on yesterday when yesterday holds a recipe or leftovers that
  is not ticked, else on today (the first read takes yesterday and the seven days from today, so the
  page is drawn once, and the row never moves by itself afterwards); `#/plan/<yyyy-mm-dd>` shows the
  seven days from that day. `.page.plan-page` is wider than the other pages (1320px).
- **The head** (`.plan-head`): "Meal plan" with the dates on screen and the recipes in its lead
  ("Wed 23 – Tue 29 December · 5 recipes, 2 on the shelf"), `.plan-nav` with five stepping
  controls (links; the router calls `update()`): previous week (`.plan-step-prev-week`, to the last
  first day of the week before the row's first day), one day back, **Today** (`.plan-step-today`,
  today first, always; `aria-current="date"` when the row starts today), one day on, next week (to
  the next first day of the week). `.plan-tools` holds the page's More menu (`.plan-more`: "Shift
  uncooked meals a day", and the items of later steps) and "Build shopping list" (`.plan-build`).
  Below 900px the stepping controls but Today are hidden.
- **The shelf** (`.plan-shelf`, "Sometime", above the days): recipes without a day, in their order,
  with its own Add (the picker, recipes only) and a hint while it is empty. It wraps from 600px and
  scrolls sideways below. A shelf card (`.plan-card.is-shelf`) shows its picture on top.
- **The days**: from 900px a row of seven columns (`.plan-week`, `.plan-row-days`); below that one
  list that starts on the opening day and runs on: `.plan-later` "Later" adds the next seven days,
  `.plan-earlier` "Earlier" the seven before, read in pieces of seven, at most 91 days held (past
  that the far end is dropped). A day is a section with `data-day="<yyyy-mm-dd>"`: `.plan-day-head`
  (`.plan-dow`, `.plan-dom`, `.plan-today` on today; a past day `.is-past` is quieter),
  `ul.plan-cards`, and with `meal_plan_write` "Add" at its foot (a + beside the day's name on a
  phone).
- **A card** (`li.plan-card`, `data-entry-id`, `data-kind`) is a recipe (`.plan-card-pic`,
  `.plan-card-title`, the servings in `.plan-card-meta`; the picture and title are one link,
  `.plan-card-link`), leftovers (`.is-leftover`: "Leftovers", the title, "from Mon"), a note
  (`.is-note`, `.plan-card-note`) or a recipe that was deleted (`.is-gone`, "This recipe was
  deleted"). With `meal_plan_write` a recipe or leftovers has the round tick `button.plan-tick`
  ("Cooked", "Eaten", `aria-pressed`; on the shelf "Cooked today", which puts the meal on today,
  ticked, with Undo); a ticked card (`.is-done`) is quieter, stays on its day and says ", cooked" or
  ", eaten" to screen readers. The × (`.plan-card-x`, "Remove …") shows on the card under the
  pointer or holding the keyboard focus. `button.plan-card-more` opens the card's menu by kind:
  Open recipe, Cook, Change servings…, Cooked / Not cooked, Move…, To the shelf, Shift from here,
  Leftovers on another day…, Remove (a recipe on a day); Open recipe, Cook, Change servings…,
  Cooked today, Move…, Remove (on the shelf); Open recipe, Eaten, Move…, Shift from here, Remove
  (leftovers); Edit note…, Move…, Remove (a note); the tick, Move…, Shift from here, Remove (a
  deleted recipe on a day; Move…, Remove on the shelf). A ticked card does not offer "Shift from here". Without `meal_plan_write`
  nothing that changes the plan is shown; a ticked card still shows a static tick.
- **The Move dialog** (`dialog.plan-dialog.plan-move`): "Sometime" (for a recipe, also one on the
  shelf) and the days (`.plan-days-choice`: the seven on screen and the fourteen after them, each
  with what is planned on it), and the place there (`.plan-place`: first, after a card, last). It
  works with a keyboard, a mouse and a finger, and is the only way on a phone, to reorder the shelf
  without a mouse and to change the order within a day. Days that would break the leftovers rule
  are not offered (leftovers never go before their meal, a meal never after its earliest leftovers),
  and a line says why. Days the page does not hold are checked by the server, and its refusal is
  shown in `.plan-dialog-msg`.
- **Dragging** (a mouse from 900px; HTML drag and drop): a card can be dropped on another day, on
  the shelf or between cards, which also reorders. The dragged card stays faint where it came from
  (`.is-dragging`) and follows the pointer as a copy tipped by 3 degrees (`.plan-drag-picture`);
  the place under the pointer has a dashed outline and `.plan-drop-line` shows where it will land;
  a day the rule forbids is not marked, and the shelf is not marked for leftovers or a note. Escape,
  or a drop outside, puts it back. Touch does not drag. A drag is never the only way.
- All ways of moving send `PATCH /api/meal-plan/entries/{id}` with `day` (a date, or `null` for the
  shelf) and `before` or `after`; the server chooses the stored position. A message ("Garlic pasta
  moved to Thursday 17.") offers "Undo". A meal that goes to the shelf loses its tick and its
  leftovers; the message names them and Undo brings everything back in one `PATCH`. Remove answers
  with a message and "Undo" too (`POST .../restore`).
- **Shifting**: "Shift uncooked meals a day" (from today) and "Shift from here" (from a card) send
  `POST /api/meal-plan/shift`. When the server answers 409 `choice_needed` (a free day with meals
  after it) a dialog asks (`.plan-shift-question`: "Thursday 31 is free. Stop there, or move the 3
  meals after it too?") with "Stop at Thursday" and "Move everything", and the request is sent again
  with `reach`. The message says how many meals moved and up to which day, with Undo (the answer's
  list sent back).
- The other dialogs: `.plan-servings` (Change servings…, the stepper of "Add to list"),
  `.plan-leftovers` (Leftovers on another day…: the meal's day and the days after), `.plan-note`.
- Every `POLL_MS` (5 s) while the tab is visible the page asks `/api/meal-plan/changes?since=` and
  reads its days again when the plan changed; not while a write is on its way, a dialog or menu of
  the page is open or a card is dragged (it reads afterwards). A 409 reads again and says so.
- `views/meal-plan-add.js`, loaded on first use: `openPicker({ day })`, "Add" of a day or of the
  shelf (a search over the collection; before anything is typed the recipes planned lately,
  `GET /api/meal-plan/recent`, then the newest; choosing one adds it with its own servings; "A note
  instead" on a day), and `openAddToPlan(recipe)`, "Add to meal plan" of the recipe page's More menu
  ("Sometime" and the next 14 days with what is planned on each, the servings, one button, then a
  message with "Open the plan").
- `views/meal-plan-lists.js`: `askAfterTick(title, on_lists)`, the question after a tick
  (MEAL_PLAN.md 14.5). A `toast()` of kind `info` (`.plan-on-lists-toast`) with "Remove from the
  list" (one per list, in `ul.plan-on-lists`, when the meal is on several) and "Keep"; nothing when
  `on_lists` of the `PATCH` answer is empty. Remove sends the list's "Remove recipe" with the list's
  revision, and once more with a fresh one after a 409.
- `views/meal-plan-suggest.js` (its header comment; MEAL_PLAN.md 14.6): suggestions with AI on.
  A suggestion is `li.plan-card.is-suggestion`, a dashed card with `.plan-suggest-why` and Keep
  (`.plan-suggest-keep`) and Other; `.plan-suggest-foot` has Discard and Keep all. A dish that is
  not in the collection (offered by the choice "Suggest": my recipes, also new dishes, or only new dishes; only with
  `ai.drafts`, `can.add` and `can.modify`) is `.plan-card.is-dish`: no picture and no link (its head
  is `div.plan-card-link.plan-card-dish`), the kind line "New dish · makes a draft", and "Make a
  draft" (`.plan-suggest-draft`, named "Make a draft of the new dish … for …"), which opens
  `.plan-dish-dialog` with the wait (`.plan-dish-wait`, Cancel) and then the editor. The editor
  shows the meal it will plan in `.editor-plan-target` (an info banner with "Do not plan it") and
  plans it after the save, with a message that has "Open the plan".
- "Build shopping list" opens `openBuildList` of `views/shopping-add.js` (its header comment): the
  range of the seven days on screen, from today when today is among them, and the tick box "Meals
  on the shelf (N)" (`.shop-plan-shelf`).
- **The Today line on Home** (`views/home-today.js`, its look in css/home.css): with
  `home_today` and `state.mealPlanOn()`, `section.home-today` (named by its `h2` "Today") between
  Home's hidden title and its filters, with today's recipes and leftovers (`li.home-today-meal`:
  `.home-today-pic`, `.home-today-title`, `.home-today-meta` with the servings or "from Sunday")
  and the link "Meal plan". A recipe is a link that calls `rememberScale()` first, as a plan card
  does; a ticked meal (`.is-done`) is quiet and says "cooked" or "eaten"; there is no tick, no note
  and no shelf. It reads `GET /api/meal-plan?from=<today>&to=<today>` (the browser's day) when Home
  is shown, when the page comes back to the front (`visibilitychange`) and when the session changes;
  on a day without a recipe or leftovers, or when the read fails, it stays `hidden` and Home looks as
  it does without it. Below 600px the meals stack under "Today", with "Meal plan" beside it.
- Home's Ask (views/recipe-ask.js): for a visitor with `state.mealPlanOn()` the general question
  carries `today` (the browser's day) and the panel says "It sees the meal plan, not your recipes";
  the server then sends the plan to the model (docs/MEAL_PLAN.md 14.6).
- `views/meal-plan-feed.js`, loaded on first use: `openFeedDialog()`, "Calendar feed…" of the
  page's More menu, offered while `GET /api/me` says `meal_plan.feed_enabled` (MEAL_PLAN.md
  14.7). It reads `GET /api/meal-plan/feed` and builds the address from the page's own address
  and the token: "Add to calendar" (the `webcal://` link), the address with Copy, the QR code of
  the `webcal://` address (`core/qr.js`), the lines on Android and on who can read it, and Print.
- The setup screen's quick page has a section "Features" (`.setup-features`): the tick boxes
  "Shopping lists" and "Meal plan", both ticked, and the AI step's panel in `.setup-ai`, whose
  switch "Use AI features" is unticked. At setup the switch has a one-line hint and the
  disclosure "What does AI add?" (`.cfg-ai-about`, `disclosure({ plain: true })`); ticked, the
  panel's fields open in place, without "What the AI is used for" (`.cfg-features`, hidden on
  the quick page by `setup.css`, shown on the step). Settings have a "Meal plan" section
  (`views/settings/meal-plan.js`: the switch, and while it is on the first day of the week,
  "Today's meals on Home", the calendar feed's switch and past days, and "Replace the address",
  which asks first).

### Scale sheet (views/recipe-scale.js)

`openScale(recipe, opts)` opens it; `opts.anchor` (an ingredient `index`) opens it on "Ingredient"
with that occurrence chosen. "Scale by" is a `segmented()` labelled by its visible label:
**Servings** (the default when the recipe has numeric servings: a number between "Fewer servings" and
"More servings" buttons with `aria-controls`, hint "The recipe makes N."), **Factor** (`pill()` chips
×½ ×¾ ×1½ ×2 ×3 in a group named "Common factors", and a free number) and **Ingredient** (an
occurrence and the amount you have). There is no Scale button: the linear result follows the input
300 ms after the last change, a small "Updating…" line shows while a request is out, and every
request takes a number so that an answer to an older input is dropped. Input the API would refuse
(a factor outside 0.05 to 20) is marked on its field (`field.setError`) and not sent. Each result
announces "Scaled by N." through `announce()`; the result itself is not a live region.

Where `state.aiOn('smart_scale')`, a linear result has "Refine with AI": the same target with
`mode: "ai"`, a `busyLine()` that warns about a cold model, then the AI result with the rows whose
factor differs from the linear one marked (`tr.is-changed`), "Show only changes" (filters the table)
and "Back to the linear result". The Scaled column of a scalable row is a text input
(`inputmode="decimal"`, named "Scaled amount of <name> in <unit>"; numbers, `1/2` and `1 1/2`);
a change re-renders the preview and marks the row "edited"; "Save as new recipe" writes the edited
amounts into the scaled text. Fixed and unscaled rows stay plain text. The last "Scale by" and its
values are kept per recipe in `sessionStorage` (`simmer-scale:<id>`).

Above "Refine with AI" an optional field "Anything the model should know?" (placeholder "e.g. I have 3
eggs and one 9x13 pan", at most 500 characters) is sent as `constraints`; its hint says that an amount of
an ingredient can lower the factor and that the rest is context. An AI result whose factor was lowered
says why in one sentence ("Factor reduced to 1.5 because you have 3 eggs.", `.scale-reduced`, also
announced). The model's advice is marked as such: a step note is a `p.scale-step-note` ("Suggestion for
step N: …", "for step N" visually hidden) at the end of its `ol.steps > li`; practical text is a
`.scale-practical` line under the scaled amount in the table and under the ingredient in the preview
(hidden once that amount is edited); a suggested yield shows as "Yield: … (suggested by the model)" and is
what `scaledYield(r, f, suggested)` uses for the copy, with a warning to check the servings. "Save as new
recipe" never writes step notes or practical text into the recipe.

**By weight** follows the recipe page's "By weight" toggle (`core/weights.js` `modeFor()`,
read when the sheet opens); the sheet has no control of its own. While the page shows weights, every
request (linear, "Refine with AI", "Look up with AI") sends `weights` (`dry` or `all`) and one line under
the intro says so (`.scale-weights-note`: "Amounts are by weight, as the recipe page shows them. Liquids
stay in ml." or "… Liquids are weighed too."). Without a target (servings unchanged, factor 1, nothing
typed) the sheet stays idle as usual: the recipe as it is by weight is the page itself.
A converted amount shows the volume it replaced in a `.scale-from` line under it ("estimated from 2 cups",
or "from 8 oz" for an exact conversion and "from 1 cup" for a liquid shown in ml), in the table and in the
preview; an estimate also gets the source label "estimate" (`.scale-source.is-rule.scale-estimate`, the
density in its title). The weight disclaimer is one info banner (`.scale-weight-disclaimer`). Ingredients
left as written for want of a density are named in one sentence (`.scale-unknown`); where
`state.aiOn('smart_scale')` and `weights.lookup_count` is above 0, "Look up with AI" sends the same request
with `lookup: true`, with a `busyLine()` and the wait estimate of the task `weights`, and the new result
offers no second lookup ("The model could not place … left as written"). "Save as new recipe" puts the
original's id in the draft's `adapted_from`, so the editor shows "Variation of …" and saves it as a
variation; the title gets "(scaled)" or "(scaled, by weight)". The text it hands over is the server's,
where each estimate keeps the replaced volume as its note (`@flour{250%g}(2 cups)`).

#### Substitute an ingredient (recipe page)

Under the same rule as the Ask button (`state.aiOn('ask')`), `views/recipe.js` gives every
shown ingredient row a `button.btn.btn-quiet.btn-icon.btn-round.ing-swap.no-print` (icon `swap`,
`aria-label="Substitute <name>"`, the title of the recipe for a reference). It is a 44px target
at the row end, a sibling of the checkbox label (a tap never ticks the box), in `--ink-2` at 0.6
opacity. With a fine pointer (`@media (hover: hover) and (pointer: fine)`) it is invisible until
the row is hovered or the button has focus; on touch it stays faint. Print and cook mode have
none. The page shows itself again when `/api/me` changes the rule, so the buttons come and go
with Ask.

The button calls `openAsk(recipe, { about: ingredient })` (`views/recipe-ask.js`). The sheet is
the usual Ask panel, with `swapQuestion(i)` ("What can I use instead of 240 ml buttermilk
here?", without the amount when there is none) as the draft and, in the foot above the box,
`.ask-swap`: a pill (`.ask-pill`, the swap icon, the name and a clear button "Clear the question
about <name>") and a group of chips (`.pill.ask-chip`, `SWAP_CHIPS`) that add a phrase to the
question ("Use what I have" adds "I have: " and puts the caret there). Focus starts in the box,
the caret at the end. Nothing is sent until Ask is pressed; after it, or when the pill is
cleared (which empties the box), the pill and chips go. A conversation already open for the
recipe is kept, and the question becomes its next draft. `openAsk(recipe)` and `openAsk()` are
unchanged. Tests: `ask_swap.test.cjs`.

### Save as a recipe (Home's Ask)

Under an answer of the general Ask (`openAsk()` without a recipe) that reads like a recipe, a
quiet `.msg-save` button "Save as a recipe" sits where a recipe's Ask has "Make this a
variation". The rule is `state.textDraftsOffered()`: AI drafts on and usable, "From text"
offered, and the visitor may add recipes. `looksLikeRecipe(text)` is a rough test on the
generous side: at least five list lines (bullets or numbered steps), three of them with an
amount. `recipeText(messages, i)` is what is sent: the answer itself, or, for an answer that is
no recipe but lists something after an earlier one that is, that recipe followed by what was
asked and answered since ("make it spicier").

Pressing it closes the panel and calls `draftFromText(text)` (`views/add.js`): the text goes
into "From text" and is sorted at once, with that page's progress, Cancel, errors and the
choice between several recipes. An error leaves the text in the box. Nothing is saved; the
draft opens in the editor. Tests: `ask_save.test.cjs`.

### Amounts by weight (recipe page)

`views/recipe-weights.js`, loaded next to the recipe request. A recipe whose detail says
`weighable: true` gets one small toggle **By weight** at the right end of the Ingredients heading
row, on the line of the title (`.ing-head > .ing-tools > span.weights-control.no-print >
button.pill.weights-toggle`, before the phone Hide toggle; icon `scale`, `padding-inline: var(--s2) 10px`, 32px high, 44px on touch and phones).
It is a toggle button: `aria-pressed` is `true` while on. It is quieter than the title: small
plain text (`--fs-xs`, `--ink-2`, a 14px icon) without a line or fill; pressed, the text is
`--accent` on a tinted chip (`--accent-soft`) that is only 24px high, drawn by `::after`, so the
button keeps its touch height around it. The text keeps its weight, so its width stays; its name is "By weight" in both states. It adds no row: a recipe with it has the same heading
height as one without, and the row fits on one line in the 260px column (900px window) and on a
360px phone in every state (tested; for that the phone Hide toggle has `padding-inline: var(--s2)`
and the title never shrinks). Narrower than that (400% zoom, 320px) the row may wrap: the tools
go under the title, right-aligned. Anything added to that row must keep this. With the
list hidden on a phone the toggle stays in the heading row, because it changes the method too. A
recipe without `weighable: true` (with small amounts chosen: without `weighable_small: true`, `weighableFor`),
and the page of a temporary variation, have none. The choice is kept for every
recipe in `localStorage["simmer-weights"]` (`{ "on": true|false, "what": "dry"|"all", "small": true|false }`, read and
written only through `core/weights.js` `readPref` / `writePref`); cook mode and the Scale sheet
follow the same choice. It is a view: nothing is saved.

- **By weight** sends `convert(id, { what })` (the scale endpoint with `weights` and no target) and
  shows `weighedRecipe(r, res)` in place: the rows of the new ingredient list move into the list on
  the page and the new method replaces the old one, so the header, the ticks, the Substitute
  buttons, step pictures, the lightbox, notes and the page's layout measuring stay, and the focus
  stays on the toggle. While it waits the toggle is `aria-busy` with the class `is-converting`: a
  16px spinner in place of its icon, so its width stays; it stays enabled, and pressing it again
  turns it off and drops the request. A click announces "Converting…". An answer to an older
  choice, or one that arrives after the visitor switched back or left, is dropped (a number per
  request, an `AbortController`, `leave()`). Each change is announced ("Amounts by weight.",
  "Amounts as written.").
- **Opening with the choice on**: the page asks for the conversion before it shows the recipe and
  waits up to 800 ms (`WEIGH_WAIT_MS`), so it opens by weight; a slower answer shows the recipe as
  written with the toggle pressed and busy, then swaps only the body. A repaint of the same recipe (the session
  changed) reuses the conversion it has.
- **Weight options**: `weightsControl()` returns the toggle inside a wrapper,
  `span.weights-control.no-print`, that holds, in DOM and visual order, an options menu and the
  pill. The menu is a `menu()` (wrap `.weights-options-wrap`, label "Weight options") whose
  trigger is `button.weights-options`, icon only (icon `settings`), named "Weight options" with
  the same tooltip. The trigger is a plain button, not a `.btn`: the heading row is tight, so it is
  24px wide (a 14px icon, a 24px chip on hover and while open, the full tap height on touch and
  phones, the toggle's keyboard-only focus ring), and beside it the row's gaps and Hide's padding
  are smaller, so that a 360px phone keeps the title, both controls and Hide on one line. It is
  shown only while By weight is on, left of the pill: `.ing-tools` is right-aligned, so the pill
  does not move when the button comes or goes. From 600px the list hangs from the right end of the
  heading row (`.ing-head` is its positioning parent), at most 320px and no wider than the panel,
  so the column that scrolls on its own from 900px does not cut it off; its names wrap there.
  Below 600px the menu is a bottom sheet, like every menu. Its two items are `menuitemcheckbox`es (`toggle: true`):
  "Liquids", ticked when `what` is `'all'`, switches between `'dry'` (the default) and
  `'all'`; "Small spoon amounts", ticked when `small` is true, flips `small` (below). Choosing
  one closes the menu, returns the focus to the trigger, stores the choice, sends the request again
  and announces the result as any change does.
- **Nothing to weigh**: when the answer converted nothing and left nothing unknown, a line under
  the list says so (`p.weights-none.small.no-print`). With `what` `'dry'`: "No dry ingredient here
  is measured by volume." and a `button.link-btn.weights-what` "Weigh liquids too", which sets
  `what` to `'all'` as the menu item does; when the line then goes away the focus moves to the
  options trigger. With `what` `'all'`: "Nothing here can be weighed, liquids included.", without
  a link.
- **By brand**: a row the server left as written because its weight depends on the brand
  (`weight.reason` `depends_on_brand`, plain kosher salt) ends with "by brand: Diamond Crystal ≈
  5.6 g · Morton ≈ 9.6 g" (`core/render.js` `brandText`, `.ing-from.ing-brands`), on the page, in
  cook mode, in print and in shared text; the Scale sheet shows the same line under the row.
- **Small spoon amounts**: the menu item "Small spoon amounts", off by default, kept as
  `small` in the choice. Ticked, every request sends `small_amounts: true` (`weightsBody`; the
  Scale sheet and cook mode too), and the menu shows under the item a note row that is not a menu
  item (`div.weights-small-hint`, `role="presentation"`, passed by the arrow keys, the item's
  `aria-describedby` while it is ticked): "Teaspoons are then shown as fine as 0.38 g; a scale that
  reads 0.1 g or finer helps. Pinches and dashes stay as written."
- **An error** turns the toggle off and shows an error banner under the heading row
  (`.ing-head + .weights-error`, "Could not show the amounts by weight" and the server's message);
  after the visitor's own click the stored choice is turned off too, a failure on opening leaves it.
- **The rows** come from `core/render.js` `ingredientText`, keyed on the ingredient's `weight`: an
  estimate gets `span.ing-approx` "≈" (`aria-hidden`) and a visually hidden "about " before the
  amount, the amount's title says it is estimated from the volume; every converted amount ends the
  row with `.ing-from` "from 2 cups" ("from 8 oz" for an exact conversion), a small muted line. Step
  chips of an estimate get the same "≈". An ingredient without `weight` renders as before.
- **Under the list** (`div.ing-weights-foot`, after the tick line), while a conversion is shown,
  in this order: one line of disclaimer when the answer has estimates (`weights.disclaimer` is set)
  (`p.weights-disclaimer.muted.xsmall`, printed too); its text is the page's own, "Amounts marked ≈
  are estimates: a cup of flour weighs about 120 to 150 g, depending on how it is filled.", not the
  server's string, which the Scale sheet, the Keep sheet and MCP still use; the line of nothing to
  weigh (above), only when it applies; the ingredients the weight table does not know in one sentence
  (`.weights-unknown`, "Not in the weight table, so left as written: …") with "Look up with AI" where
  `state.aiOn('smart_scale')` and `weights.lookup_count > 0` (the same request with `lookup: true`,
  a `busyLine()` with the learned wait of the task `weights`, no second lookup: "The model could not
  place …", which then takes the focus); and **Keep these weights** (below).
- Printing prints what is shown: the amounts by weight, the "from" lines and the one-line
  disclaimer; the toggle and its options menu (`.weights-control`), the line of nothing to weigh,
  the unknown line and the buttons are not printed. The
  panel's Hide toggle hides the notes with the list on phones, not the toggle.

**Keep these weights** (`button.weights-keep`, quiet, small) shows while By weight is on, the
answer converted something (`weights.converted > 0`) and the visitor has `can('modify')` or
`can('add')`. It opens `views/recipe-weights-keep.js` (loaded on first use), a wide sheet modelled
on "Replace the original" (`views/recipe-once-replace.js`, whose `lineDiff` and `sourceAndAuthor` it
uses, with the History sheet's `diffView`): "Keep the weights of “Title”" (or "Copy “Title” by
weight" without `can('modify')`). It says that the amounts are written by weight and nothing else in
the recipe changes, that each estimate keeps the volume it replaced as a note, with an example from
the answer ("as in “250 g flour (2 cups)”"), that estimates depend on how a cup is filled, and that
the current version stays in the history; it shows the line diff. The new text is the answer's
`cook_as_written` as it is, the whole file: the server's edit of the stored file in which only the
converted ingredient tokens change (front matter, `>>` lines, comments, step pictures, notes and
the other amounts stay byte for byte), so no step picture can be lost and the sheet no longer warns
about that. When the answer has no `cook_as_written` (null), there is no Replace and no diff: one
sentence (`.weights-keep-nofile`) says the amounts could not be written into this recipe's file
without changing other parts of it, so a copy can be saved instead.
Buttons: Cancel, **Save as a copy** (`can('add')`), **Replace** (`can('modify')`, danger).

- Replace: `PUT /api/recipes/{id}` with `{ cook, converted_to_weights: true }` under the write
  contract: the revision of the recipe as the page loaded it, an idempotency key per attempt (the
  same key on a retry), every outcome handled (changed since the page was loaded: "Not replaced"
  with Reload; deleted; remote busy and not saved: try again; outcome unknown: resolved by the key).
  On success a toast "“Title” is now written by weight. The earlier version is in History.",
  `state.dataChanged()` and the page loads the saved recipe. The toggle keeps the visitor's choice;
  the commit is named "Convert recipe amounts to weights: Title".
- Save as a copy: `state.setPendingDraft()` with the body of `cook_as_written` (else of the
  server's rewritten `cook`), title "Title (by weight)",
  `method: 'scaled', byWeight: true, scaled: false`, the disclaimer as a thing to check and no
  `adapted_from` (a copy by weight is not a variation), then the new-recipe editor
  ("This is a copy of “Title” by weight.").

**Cook mode by weight.** When the recipe page shows amounts by weight (`modeFor(r)` is not `off`),
cook mode converts a saved recipe first (`convert()`) and cooks from `weighedRecipe()`, so the step text
and "For this step" show the same grams as the page; the steps, and so the remembered step, do not
change. A quiet "by weight" stands beside the "For this step" heading (`.cook-ings-by`), and the
Ingredients sheet starts with "Amounts by weight, as on the recipe page." If the conversion fails, cook
mode opens as written with one quiet status line under the progress bar (`.cook-weight-note`, "The
amounts by weight could not be worked out, so they are as written."), gone at the first move to another
step; a toast would cover Previous/Next. A temporary variation is always cooked as written.

Tests: `weights_page.test.cjs`, `scale_weights.test.cjs`, `cook_mode.test.cjs`.

### Share (recipe page)

The recipe page's "More" menu has, for every visitor, **Share** between "Download .cook" and
"Print" (menu order: Download .cook, Share, Print, History, Keep screen on, then Delete; Edit is a button before the menu).
Simmer usually runs on a home network, so a link to the page leads nowhere for someone outside:
Share sends a copy of the recipe instead. It opens `views/recipe-share.js` (loaded on first use,
`withModule`; not `views/share.js`, which is the home page's QR dialog), `openShare(r, { print })`:
a dialog "Share this recipe" with the text to send in a read-only, labelled textarea ("Text to
send") and three actions:

- **Share**, primary, only where `navigator.share` exists: the share sheet with `{ title, text }`
  and, when the recipe has a main picture, the picture as a file. The picture (the full picture,
  `r.image.url`, as `<slug>.jpg|png|webp`) is fetched when the dialog opens, because Safari lets
  `navigator.share` run only straight from the tap; once `navigator.canShare({ files })` agrees, a
  ticked box "Include the picture" appears, with the hint that some apps then send only the
  picture and that the text is copied as well. With the picture, the text also goes to the
  clipboard on the same tap, before the share sheet opens (Signal on an iPhone, for one, keeps the
  picture and drops the text), and a toast says to paste it if only the picture arrived; a
  clipboard that refuses changes nothing. A picture that cannot be fetched or shared leaves the box out. A cancelled share
  (`AbortError`) says nothing and keeps the dialog; another failure says so in the dialog
  (`role="alert"`), which stays open; a share that went through closes it.
- **Copy as text**: `navigator.clipboard.writeText`, then the toast "Recipe copied." and the dialog
  closes. Where the clipboard is missing or refuses (plain http), the text in the textarea is
  selected and a status line says to copy it by hand. Primary where Share is not offered.
- **Save as PDF**: closes the dialog and prints for sharing (`print` is recipe.js
  `printRecipe({ sharing: true })`, see Print in section 4), with a hint to choose "Save as PDF"
  as the printer.

The text is `recipeText(r)` (exported, pure): title, description, the facts line ("Serves 4 ·
Prep 10 min · …"), "Ingredients" with "- " items, "Method" with section names over their first
item, steps numbered across sections and notes ("Note: …") where they stand, then "By <author>"
and "Source: …" (the whole address when the source is a link). Amounts come from core/render.js
(`ingredientText`, `segment`), so they read as on the page; timers read as their duration;
cookware is named in the steps only. Nothing absent is written, no heading without content, and
never an address of this server. recipe.js passes the recipe as the page shows it (`shownRecipe`:
by weight while "By weight" is on, as `weightsControl`'s `paint` last gave it); a scale result
lives in the Scale sheet and is not shared. Tests: `recipe_share.test.cjs`.

### Start a timer (views/timer-new.js)

`openTimerDialog()` opens "Start a timer": a dialog from 600px, a bottom sheet under it. It is
loaded on first use (`withModule`) by `shell.js` (the top bar's `.timer-new` button, or the menu
item under 360px) and by `views/cook-mode.js` (`.cook-timer-btn` in cook mode's bar, before
"Ingredients"; under 400px "Ingredients" shows only its icon and keeps its name in `aria-label` and
`title`; cook mode's keys do nothing while a dialog is open). It calls `timers.start()` without a
key or a recipe, so the timer belongs to no recipe, and announces "Timer started: 7 minutes 30
seconds, Eggs.".

- Nine presets in a group named "Presets" (1, 3, 5, 10, 15, 20, 30, 45 min, 1 hour), three to a
  row: one tap starts the timer and closes the dialog, with the name below if one is typed.
- "Or set your own": Hours, Minutes and Seconds, number fields that are added up (90 minutes is
  fine), at most 24 hours, and an optional Name of at most 40 characters. "Cancel" and "Start";
  Enter in any field starts. Errors go on the field: "Whole numbers only.", "Enter a time." (on
  Minutes), "At most 24 hours." (on the largest field filled in); editing the field clears it.
- The first focus is on the first preset on a touch screen (`pointer: coarse`) or under 600px, where
  a focused field would open the keyboard over the presets, and on Minutes otherwise.

Classes (components.css): `.timer-new` (the top bar button), `.timer-new-dialog`,
`.timer-new-form`, `.timer-presets`, `.timer-part` ("Or set your own"), `.timer-custom` (the three
fields). Tests: `timer_new.test.cjs` (the dialog), `timers.test.cjs` (the store, the alarm, the
title, "Start again"), `shell.test.cjs` (the button and the menu item), `cook_mode.test.cjs`.

### Pictures (pictures.css)

```html
<div class="pic pic-r-3-2 is-loaded"><img alt="…" width="1200" height="800"></div> <!-- pic-r-4-3 | pic-r-1-1 | pic-natural; pic-contain -->
<div class="pic pic-free is-failed"><div class="pic-placeholder" aria-hidden="true"><span class="pic-initial">G</span></div></div> <!-- or svg.pic-mark -->
<button class="pic-btn" aria-label="Garlic Pasta, show larger"><div class="pic …">…</div></button>
<dialog class="dialog lightbox">… .lightbox-stage > .lightbox-pic … .lightbox-bar > .lightbox-prev, .lightbox-text (.lightbox-caption, .lightbox-count), .lightbox-next</dialog>
<li class="has-pics"><div class="step-row"><div class="step-text">…</div><div class="step-pics is-many">….step-pic…</div></div></li>
```

No inline styles: sizes are classes, never `style`. Views size frames in their own CSS
(`.recipe-card-media`, `.recipe-hero`, `.recipe-strip`, `.cook-step-pics`, `.pics-*` in the editor).

### Shell (shell.js only)

`.topbar`, `.topbar-inner`, `.wordmark`, `.topbar-search`, `.search-toggle`, `.search-close`,
`.topbar-end`, `.menu-button`, `.menu-button-mark`, `.add-recipe`, `.footer`, `.footer-line`, `.footer-item`, `.sync-dot`
(`.is-pending`, `.is-bad`), `.timer-dock` and `.timer-item` (with `.timer-info`, `.timer-label`,
`.timer-sub`, `.timer-left`, `.timer-actions`), `.skip-link`. Icons use `.icon` with
`.icon-sm`, `.icon-lg` or `.icon-xl`. `.topbar-inner` and the footer's wrapper are `.container`s,
so they are as wide as `--content`: 1080px, and 1760px on the home screen in the Cards layout
(and in the List layout from 1680px).

Print: `css/print.css` hides the chrome, buttons and anything with `.no-print` and sets the paper (white, black text, 11pt, hairlines); the recipe page’s own print layout (header with the picture top right, ingredient columns, method) is the `@media print` block at the end of `css/recipe.css`. "More > Print" on the recipe page and "Send > Print" on a shopping list load the QR codes, then call `window.print()` (`printWithQr()` in `core/print-links.js`, which also has `printLink()`, the captioned figure of one link, and `qrWhenIdle()`). Paper-only markup carries `.print-only` (hidden on screen by base.css); the recipe page uses it for the QR-code footer at the bottom of the last page (a flex column at least `100vh` tall, the footer on `margin-top: auto`) (`core/qr.js`, which wraps the vendored `vendor/qrcode.js`). A shopping list ends with one code of its own address and the time of printing, under its last line (`views/shopping-list.js` above). The encoder is not part of the page's modules: the recipe page and the list page load it when the browser is idle after showing the recipe or the list and draw the codes then, and "Print" waits for it (a `beforeprint` listener cannot: the browser lays out the page for paper as soon as the listeners return). Printing from the browser's own menu before that has happened prints the captions and addresses without the codes; when the encoder cannot be loaded, "Print" says so and prints without them. "Share > Save as PDF" prints the same page for someone outside the home: `printRecipe({ sharing: true })` sets `print-sharing` on `<body>` before `window.print()`, and the `@media print` rules hide the "This recipe on Simmer" code and address (`.print-link-own`), and the whole footer when there is no "Original recipe" code (`.recipe-print-links:not(.has-source)`). The class comes off on `afterprint`, and, where that event does not come, at the next tap or key on the page, a plain Print, or leaving the page. While "Open on phone" is open (`views/share.js`, `.share-dialog`), print.css prints only its `.share-label`: the code, 30mm wide, and its name under it; everything else in `<body>` is hidden, the recipe page with its own layout and codes included. While the meal plan's "Calendar feed" dialog is open (`.plan-feed-dialog`), print.css prints only its `.plan-feed-print`, which is hidden on screen: a title, the code 50mm wide, the address, the lines on subscribing and who can read it.

## 5. Routes

| Hash | Route | View | Title | Notes |
|---|---|---|---|---|
| `#/` (`?q=&category=&tags=a,b`, or the older `tag=`) | home | home.js | Simmer | `update()` on query changes; the top-bar search mirrors `q` |
| `#/r/:id` | recipe | recipe.js | Recipe → recipe title | logged in: "Add a note" under the method (`recipe-note.js`, `POST /api/recipes/{id}/notes`; the page is shown again with the answer's recipe) |
| `#/r/:id/edit` | edit | editor.js | Edit recipe → "Edit <title>" | needs login |
| `#/r/:id/cook` | cook | cook-mode.js | Cook → "Cook: <title>" | `data-chrome="none"`: no top bar or footer |
| `#/r/:id/once/:key` | once | recipe-once.js | Temporary variation → its title | a temporary variation of recipe `:id` kept in this browser (core/once.js); no `needs` |
| `#/r/:id/once/:key/cook` | once-cook | cook-mode.js | Cook → "Cook: <title>" | cook mode of it; `data-chrome="none"` |
| `#/new` | add | add.js | Add a recipe | needs login |
| `#/new/type` | new-type | editor.js | New recipe | needs login; takes `state.takePendingDraft()` |
| `#/new/url`, `/text`, `/picture` | new-way | add.js | Add a recipe | needs login; `params.way` |
| `#/login?next=` | login | login.js | Log in | `data-chrome="bare"`; `next` must start with `#/` |
| `#/library` | library | library.js | Library | |
| `#/diagnostics` | diagnostics | library.js | Library | alias; `params.section = 'diagnostics'` |
| `#/shopping` | shopping | shopping-list.js | Shopping list → the list's name | the default list; `needs: 'shopping_read'`, `feature: 'shopping'` (off: "Not available" for everyone) |
| `#/shopping/:list` | shopping | shopping-list.js | Shopping list → the list's name | one list by id; as above |
| `#/shopping/staples`, `/aisles`, `/foods` | shopping-staples | shopping-staples.js | <section> · Staples and aisles | as above; `params.section` (`inPlace`); read-only without `shopping_write` |
| `#/plan` | plan | meal-plan.js | Meal plan | the week of today; `needs: 'meal_plan_read'`, `feature: 'meal_plan'` (off: "Not available" for everyone) |
| `#/plan/:day` | plan | meal-plan.js | Meal plan | the week that holds `:day` (`yyyy-mm-dd`); as above; `params.day` (`inPlace`) |
| `#/styleguide` | styleguide | styleguide.js | Style guide | not linked from the app |
| anything else | not-found | (router) | Not found | |

The router does the following on every navigation:

- asks the current view's `leave()`;
- sends logged-out users from a route that needs a login to `#/login?next=…`, replacing the history
  entry;
- closes open dialogs;
- sets `data-route` and `data-chrome` on `<html>`;
- shows a skeleton, then calls `show()`;
- restores the scroll position on Back/Forward and goes to the top otherwise (the position noted for
  that history entry is read before `show()`: while the view loads, its skeleton can make the page
  shorter, and the scroll that causes is not taken as the entry's position);
- moves focus to the `<h1>`, except on the first load or while the user is typing in the search box.

A view that throws gets an error banner instead of a blank page.

## 6. Tests and screenshots

```sh
bash tests/ui/run.sh                          # all browser tests (stub API, headless Chromium)
bash tests/ui/run.sh recipe.test.cjs          # one file
bash tests/ui/run.sh --test-name-pattern=timer
node tests/ui/tools/contrast.cjs              # tokens and contrast pairs of every palette, both modes
DEV_DB=<db> dev/cargo.sh test                 # Rust, includes tests/assets.rs
```

- `withPage({ hash, login, viewport, colorScheme, clock, allowHttp, allowConsole, stub, context }, fn)` runs a
  test against a fresh stub (`tests/ui/lib/harness.cjs`); `context` passes extra Playwright context
  options (`hasTouch`, `forcedColors`, `reducedMotion`, `bypassCSP`).
- `audit(page, { targets, primary, focus })` and `focusAudit(page)` (`tests/ui/lib/a11y.cjs`) are the
  generic accessibility checks (names, labels, ids, ARIA, headings, landmarks, images, contrast of
  every rendered text, control edges, target sizes, focus rings). `a11y.test.cjs` runs them over every
  route and key state in both themes, plus the keyboard journeys, live regions, reflow at 320px,
  text spacing, forced colours and reduced motion. Add a new screen or state to its `STATES` list.
- A console error, page error, unhandled rejection or CSP violation fails the test. The stub sends
  the server's CSP (`PAGE_CSP` in src/security_headers.rs; tests/security_headers.rs keeps the two
  equal), and the journey (`run-journey.sh`) checks that the real server sends it.
- Select by role, label and visible name, so the tests also check accessibility.
- Pictures: `pictures.test.cjs`, with real JPEG fixtures and their thumbnails in
  `tests/ui/fixtures/images/` (`tests/ui/lib/pictures.cjs` reads them). Stub options:
  `pictures: true` (pasta with a main picture, gallery and step pictures, bread with `>> image`,
  and recipes with no, an external and a missing picture), `images` (the `/api/me` limits; `null`
  leaves the object out), `draftImage`, `imageDelayMs` (slow uploads) and `imageServeDelayMs`
  (slow pictures). The stub checks `POST /api/images` and the picture fields of creates and edits
  like the contract. Pictures made by AI (`imagegen.test.cjs`): `imageGen: true` turns on
  `/api/me` `images.generate` and `POST /api/images/generate`, which starts a job (202) that
  `GET`/`DELETE /api/images/generate/{job}` follow and cancel (`stub.genJobs`, `stub.genStarted`);
  `stub.holdImageGen()` keeps the jobs running, `stub.genNext` queues error answers (the start's own
  ones, 400/404/413/422/429/503, at once; others end the job `failed`), `stub.failGenPolls(n, how)`
  makes polls fail (`'network'` or a status), `stub.forgetGenJobs()` forgets the jobs as a restart
  does, `stub.genMaxWait` caps a poll's wait, and a request entry gets `aborted: true` when the
  browser gives up on it. Original pictures (`originals.test.cjs`): the stub answers a picture
  draft with `draft.source_images` (the sent pictures kept as pending uploads; one it cannot read
  becomes a warning), the detail, preview and history versions with `source_images`;
  `draftSourceImages: false` leaves the draft key out, as an older server.
- Recently deleted (Settings): `deleted.test.cjs`. Stub option `deleted: [{ commit, path, source,
  deleted_by, op_type, subject, deleted_at, gone, lost }]` seeds the list (newest first; entries of
  one commit share `commit`); `lost` pictures give `422 missing_pictures` on restore, and a restore
  to a path a recipe has gives `409 path_taken`. A delete through the stub adds an entry.
- Logs (Settings): `logs.test.cjs`. Stub option `logs: { lines: [{ level, target, message, fields,
  at }], dropped, capturing, capacity, startedAt }` (`lib/stub-logs.cjs`) seeds the buffer, oldest
  first; `stub.addLogLines([...])` writes lines later and `stub.restartLogs(lines)` starts the
  server again (new `started_at`, seq from 1). It answers `after`, `level` and `limit` like the
  endpoint, 400 for a bad value, 403 for anyone but an administrator. Following ticks every 3
  seconds of real time, so those tests wait for lines with an 8 second timeout.
- Without the server: `offline.test.cjs`. Stub option `shopping: { ...ON, offline: true }`
  switches the worker on (off by default, so no other test registers one). The stub builds
  `/sw.js` from `static/sw.js` like `build.rs`, with unversioned addresses; `stub.swSalt = 'x'`
  gives the next `/sw.js` another identity, as a new build would. "No server" is
  `context.setOffline(true)`; allow Chromium's console lines for failed requests with
  `allowConsole`. Wait for the worker with the test's `workerReady(page)` before going offline,
  and read IndexedDB only through its `kept(page)` (it never creates the database). Do not give
  `page.waitForFunction` an async function: it takes the promise as the answer; use the test's
  `until(page, fn)`.
- Temporary variations ("Use once"): `once.test.cjs`. Nothing on the server: seed
  `localStorage["simmer-once"]` with `page.evaluate` (an entry as core/once.js writes it, with
  `owner` and `made`) and open `#/r/<id>/once/<key>`; the view asks only `POST /api/recipes/preview`.
- Themes: `theme.test.cjs`. The stub has nothing for themes (the server keeps none). Set
  `localStorage` with `page.evaluate` and reload to start with a stored choice.
- Home: `home.test.cjs`. `withPage()` opens a 1280 by 800 window, which is below both wide
  breakpoints, so a test of the four or five column grid, the wide column or the skeleton counts
  must pass its own `viewport` (1340px and 1680px wide or more). The suite checks the column
  counts and the widths at those sizes.
- Each screen has its own file; journeys that cross screens (a draft from Add saved in the editor,
  "Save as new recipe" from Scale, ticks shared by the recipe page and cook mode) are tested
  through the real views on both sides. Nothing is skipped; when markup changes, change the
  selectors without weakening what is asserted.

Screenshots, at 360, 768 and 1280px in light and dark by default:

```sh
tests/ui/tools/screenshot.sh --route '#/r/garlic-pasta' --out /tmp/shots            # full pages
tests/ui/tools/screenshot.sh --route '#/' --login alice --viewport-only --name home  # logged in
tests/ui/tools/screenshot.sh --route '#/r/bread' --login alice --click '.menu-button' --widths 360 --themes dark
tests/ui/tools/screenshot.sh --route '#/styleguide' --split 2400                    # long pages in slices
tests/ui/tools/screenshot.sh --route '#/' --palette sage                            # in a palette
tests/ui/tools/screenshot.sh --route '#/' --widths 1280,1440,1920 --name home-wide  # 3, 4 and 5 cards in a row
```

The default widths stop below 1340px, so they never show the wide home column: pass `--widths`
when the home screen, the top bar, the footer or the global banners change.

It writes `<out>/<name>-<width>-<theme>.png` and fails on console errors. All options are listed at
the top of `tests/ui/tools/screenshot.cjs`. Look at every width and both themes before reporting.

## 7. Quality bar

- Works from 360px to wide desktop, in light and dark, keyboard only, and with a screen reader
  (landmarks, names, live regions). Prints cleanly: a recipe prints its title, meta, ingredients
  and method, with no chrome.
- No console errors.
- No inline event handlers, scripts or styles. The page runs under a strict CSP
  (`script-src 'self'; style-src 'self'; img-src 'self' blob: data:`, src/security_headers.rs).
  It cannot be framed unless `server.frame_origins` names the sites that may; do not write code
  that needs to run inside a frame or to talk to the page around it.
- No external requests.
- Text from recipes and from the server always goes in as text nodes, never as HTML. The safe
  Markdown renderer for AI answers is the only exception.
- Every behaviour the current tests cover stays covered. Tests are rewritten for new markup, never
  deleted to make a suite pass. Anything dropped is listed with the reason.
- Look at your own work: take screenshots at 360, 768 and 1280px, light and dark (the home screen
  also at 1440 and 1920px), and fix what looks wrong before reporting.
