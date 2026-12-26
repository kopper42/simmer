'use strict';
// Stub of the simmer HTTP API for the UI tests.
//
// Response shapes come from tests/ui/fixtures/service-dump.json, which was produced by the real
// service (see tests/ui/fixtures/generate_fixtures.rs.txt). The session gate mirrors src/routes.rs
// `auth`: reads are open; writes need a session cookie plus a matching X-CSRF-Token (403 when the
// token is wrong, 401 without a session); preview, login, logout and linear scale are open;
// AI scale needs credentials (401 from the handler); ask needs credentials.
//
// Access rules (docs/ACCESS.md, src/access.rs): every route names its group(s) and the gate looks
// up the level, exactly as the real server does. A test sets the visitor's world with
// `opts.access` ({ preset: 'shared' | 'kiosk' | 'private', levels: { add: 'anyone', ... },
// login: false }), `opts.ai` ({ ask, smart_scale, drafts, picture_gen }; a feature that is false
// answers 403 `feature_off`), `opts.mcpMode` ('off' | 'read-only' | 'read-write') and
// `opts.shopping` ({ enabled, unit_hint, offline }; default off); GET /api/me reports `can`, `access`, `ai`,
// `shopping` and `mcp` from them (the shopping list endpoints are in stub-shopping.cjs).
// `opts.mealPlan` ({ enabled, week_start, home_today }; default off) is GET /api/me `meal_plan`; the plan's
// endpoints are in stub-meal-plan.cjs.
// GET /sw.js is the service worker: with `opts.shopping.offline` (and `enabled`) the worker made
// from static/sw.js, as build.rs makes it but with the unversioned addresses this stub serves;
// else static/sw-off.js, the worker that removes itself. It is off by default, so a test that
// does not ask for it never has a worker between the page and `page.route`. `stub.swSalt` (any
// string) gives the worker another identity, as a new build of the server does.
// `stub.opts` may be changed while a test runs (the page learns of it with its next GET /api/me).
// A change let through without a session must pass the open-editing check (JSON or a custom
// header, not cross-site).
//
// Local accounts (docs/LOGIN.md, src/accounts.rs): `opts.accounts` ([{ name, password, role }]) are
// the accounts kept by the server; a session of one is `local` and its role decides `admin`.
// `opts.users` / `opts.admins` stay the directory (LDAP) users. `opts.localAccounts: false` is
// `auth.local.enabled = false` (the account routes answer 403 `local_accounts_off`). The routes
// under /api/accounts and PUT /api/me/password answer with the real statuses and messages.
//
// Export backup and Import (docs/BACKUP.md, src/routes/backup.rs): the two exports answer a small
// zip; an upload is multipart (.cook files are read; a .zip or .paprikarecipes is looked up by its
// file name in `stub.archives`, because the stub does not unpack zips; a file there may carry the
// `converted` of a recipe converted from another app; a loose .json file is converted like the
// server converts schema.org Recipe JSON, simply), matched against the recipes in memory
// with the real rules (same id, same text, same title, same source link), previewed with a token
// that covers the matches, and applied once per Idempotency-Key. `opts.importMaxBytes` is
// IMPORT_UPLOAD_MAX_BYTES; `stub.uploads.clear()` is every upload expiring. POST
// /api/backup/import/source reads a git repository from `stub.repos[url]` or a folder from
// `stub.folders[path]` ({ files, commit, manifest, pictures, definitions }) and answers like the
// upload, with `upload.origin`; as on the server, an address with user info or a private host is
// 422 url_not_allowed (`opts.importGitAllowPrivate` allows private hosts), a repository it does not
// know is 502 fetch_failed, and a folder outside `opts.importRoots` (default /srv/import) is 400.
// POST /api/backup/export with { recipes } answers a small zip of the chosen recipes (404 for an
// unknown one; `stub.exports` lists the ids of each). POST /api/remove previews and removes several
// recipes like src/service/bulk.rs (token, 428 without one, 409 target_set_changed, replay by
// Idempotency-Key). GET /api/recipes answers one page (`limit` 1 to 200, default 50, `offset`).
//
// POST /api/import/samples adds the twelve sample recipes once (a second call adds nothing;
// `?preview=true` changes nothing; `opts.samplesError` makes it fail; `stub.samplesRequests`).
//
// POST /api/backup/import/urls starts a batch of web addresses (`stub.webPages[url]` says what
// each page gives; any other address fails with a 404; a page of method `ai` fails for a visitor
// without the `ai` group and when AI drafts are switched off): 400 for none, too many
// (`opts.importUrlsMax`, default 50) or one that is not http(s); 422 url_not_allowed for a
// private host. Each GET .../progress reads one more address, so the progress advances across
// polls; when all are read the batch is an upload of kind `urls` (converted recipes with
// `converted.format` `web-page`, failed addresses as failed notes) and the ordinary preview and
// apply follow. DELETE stops and removes a batch.
//
// Write responses (success bodies, conflicts, 428, 422, not_saved, outcome_unknown, operation
// status) are shaped like tests/ui/fixtures/write-responses.json, which the REAL handlers produced
// (examples/ui_server.rs --dump). Revision preconditions are always enforced, as on the real
// server (REQUIRE_REVISION defaults to on); `opts.indexPending` makes writes answer
// `saved_index_pending`; `stub.operations` answers GET /api/operations/{id}. The write flows are
// also run against the real server: tests/ui/real/*.test.cjs.

const http = require('node:http');
const fs = require('node:fs');
const path = require('node:path');
const crypto = require('node:crypto');
const cook = require('./cook.cjs');
// the server's one answer to every refused import folder (src/service.rs IMPORT_DIR_REFUSED)
const IMPORT_DIR_REFUSED = "the path must name an existing folder inside one of the server's import folders (IMPORT_ROOTS)";
const PIC = require('./pictures.cjs');
const SETUP = require('./stub-setup.cjs');
const YTDLP = require('./stub-ytdlp.cjs');
const SHOP = require('./stub-shopping.cjs');
const DEST = require('./stub-shopping-dest.cjs');
const PLAN = require('./stub-meal-plan.cjs');
const LOGS = require('./stub-logs.cjs');

const DUMP = require('../fixtures/service-dump.json');
const WR = require('../fixtures/write-responses.json');
const DR = require('../fixtures/draft-responses.json');
const INDEX = path.resolve(__dirname, '../../../static/index.html');
const SW = path.resolve(__dirname, '../../../static/sw.js');
const SW_OFF = path.resolve(__dirname, '../../../static/sw-off.js');
/** The marker of the line of static/sw.js that the build writes (build.rs SW_MARKER). */
const SW_MARKER = '// @simmer-build';
const ASSETS = path.resolve(__dirname, '../../../static/assets');
// The policy the page must work under (the server sends the same one, PAGE_CSP in src/security_headers.rs;
// tests/security_headers.rs checks that this line equals it). Chromium reports every
// violation as a console error, which fails the test, so the whole suite proves CSP readiness.
const CSP = "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' blob: data:; object-src 'none'; base-uri 'none'; frame-ancestors 'none'";
const ASSET_TYPES = { '.css': 'text/css; charset=utf-8', '.js': 'text/javascript; charset=utf-8', '.svg': 'image/svg+xml', '.json': 'application/json', '.png': 'image/png' };
const clone = (x) => JSON.parse(JSON.stringify(x));
/** The routes that answer conditional GETs (src/routes/etag.rs). */
const ETAG_ROUTE = /^\/api\/(tags|categories|facets|recipes)$|^\/api\/recipes\/[^/]+$/;
const slugify = (t) => String(t).toLowerCase().normalize('NFD').replace(/[\u0300-\u036f]/g, '').replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '') || 'recipe';
const sha = (s) => crypto.createHash('sha1').update(s).digest('hex');
/** A commit subject as src/service/write.rs commit_text makes it: control characters become
 *  spaces, whitespace runs collapse, and more than 150 characters are cut with an ellipsis. */
const commitText = (s) => {
  const out = [...String(s).replace(/[\u0000-\u001f\u007f-\u009f\u2028\u2029]/g, ' ').split(/\s+/).filter(Boolean).join(' ')];
  return out.length > 150 ? out.slice(0, 150).join('') + '…' : out.join('');
};
const err = (status, code, message, extra = {}) => ({ status, body: { error: { code, message, ...extra } } });
/** Every file under static/assets, as paths relative to it, sorted. */
function assetFiles(dir = ASSETS, rel = '') {
  const out = [];
  for (const e of fs.readdirSync(dir, { withFileTypes: true }).sort((a, b) => (a.name < b.name ? -1 : 1))) {
    if (e.name.startsWith('.')) continue;
    const r = rel ? rel + '/' + e.name : e.name;
    if (e.isDirectory()) out.push(...assetFiles(path.join(dir, e.name), r));
    else out.push(r);
  }
  return out;
}
/**
 * The service worker as build.rs makes it (sw_precache, sw_script), for the page this stub
 * serves: static/index.html as written, so every script and every stylesheet at its plain
 * address. `salt` stands for another build. Returns the script.
 */
function swScript(salt = '') {
  const files = assetFiles();
  const precache = ['/', ...files.filter((f) => f.endsWith('.js') || f.endsWith('.css') || f.startsWith('img/') || f === 'manifest.json').map((f) => '/assets/' + f)];
  const h = crypto.createHash('sha256');
  for (const f of files) { h.update(f); h.update('\0'); h.update(fs.readFileSync(path.join(ASSETS, f))); h.update('\n'); }
  h.update(String(salt));
  const assets = h.digest('hex').slice(0, 16);
  const shell = crypto.createHash('sha256').update(assets + '\n').update(fs.readFileSync(INDEX)).digest('hex').slice(0, 16);
  const line = `const BUILD = { shell: ${JSON.stringify(shell)}, assets: ${JSON.stringify(assets)}, precache: ${JSON.stringify(precache)} }; ${SW_MARKER}`;
  const lines = fs.readFileSync(SW, 'utf8').split('\n');
  const at = lines.findIndex((l) => l.trimEnd().endsWith(SW_MARKER));
  if (at < 0) throw new Error('static/sw.js: no line marked ' + SW_MARKER);
  lines[at] = line;
  return lines.join('\n');
}

/** A picture job's address (GET to follow it, DELETE to cancel it). */
const GEN_JOB_PATH = /^\/api\/images\/generate\/([^/]+)$/;
/** Errors POST /api/images/generate answers itself, before a model is asked; others end the job `failed`. */
const GEN_SYNC_STATUSES = [400, 401, 403, 404, 413, 422, 429, 503];
/** An error response from write-responses.json (real status and fields), with `patch` applied to its error object. */
const errFrom = (name, patch) => ({ status: WR[name].status, body: { error: { ...JSON.parse(JSON.stringify(WR[name].body.error)), ...patch } } });

/**
 * A picture reference object (docs/IMAGES.md) for a repository path:
 * `{ path, url, thumb_url, width, height }`. `pending` (Map) holds uploads not yet committed.
 */
function refOf(p, pending) {
  const k = PIC.REPO.get(p) || (pending && pending.get(p));
  return { path: p, url: '/' + p, thumb_url: k && k.thumb ? '/' + k.thumb : null, width: k ? k.width ?? null : null, height: k ? k.height ?? null : null };
}
/**
 * The picture fields of a recipe from its parsed text: `image` (main or null), `images` (gallery),
 * `external_images` (values in image/images that are not repository paths), and the step items'
 * `images` turned from paths into references.
 */
function pictureFields(recipe, pending) {
  const meta = recipe.metadata || {};
  const get = (name) => { for (const [k, v] of Object.entries(meta)) if (k.trim().toLowerCase() === name) return v; return undefined; };
  const main = get('image');
  const list = get('images');
  const mainVals = main == null || main === '' ? [] : Array.isArray(main) ? main : [String(main)];
  const listVals = list == null || list === '' ? [] : Array.isArray(list) ? list : [String(list)];
  const external = [...mainVals, ...listVals].filter((v) => !PIC.isPicturePath(v));
  for (const sec of recipe.sections) for (const it of sec.items) if (it.type === 'step') it[cook.PICS] = (it[cook.PICS] || []).filter(PIC.isPicturePath).map((p) => refOf(p, pending));
  const mainPath = mainVals.find(PIC.isPicturePath);
  // `image_generated: true` (docs/IMAGES.md, "Pictures made by AI"): `generated: true` on the main
  // picture's reference; absent otherwise
  const gen = get('image_generated');
  const mainRef = mainPath ? refOf(mainPath, pending) : null;
  if (mainRef && /^(true|yes|on)$/i.test(String(gen == null ? '' : gen).trim())) mainRef.generated = true;
  // `source_images` (the original pictures: the card or page a recipe was read from): always
  // present, `[]` without the key; only repository paths
  const src = get('source_images');
  const srcVals = src == null || src === '' ? [] : Array.isArray(src) ? src : [String(src)];
  return { image: mainRef, images: listVals.filter(PIC.isPicturePath).map((p) => refOf(p, pending)), external_images: external,
    source_images: srcVals.filter(PIC.isPicturePath).map((p) => refOf(p, pending)) };
}
function detailFromSource(base, source, pending) {
  const recipe = cook.parse(source);
  const d = cook.derive(recipe, base.path);
  const pics = pictureFields(recipe, pending);
  const v = cook.views(recipe);
  return {
    ...base, ...d, servings_text: d.servings_text, metadata: recipe.metadata,
    sections: recipe.sections, ...v, ...pics, cook_source: source, weighable: weighableOf(v.ingredients), weighable_small: weighableOf(v.ingredients, true),
    id_source: recipe.metadata && recipe.metadata.id ? 'persistent' : 'path', id_status: 'unique',
    blob_sha: sha(source), stale: false, diagnostic: null, updated_at: new Date().toISOString(),
  };
}
const UUID_RE = /^[0-9a-f]{8}-?[0-9a-f]{4}-?[0-9a-f]{4}-?[0-9a-f]{4}-?[0-9a-f]{12}$/i;
/**
 * `recipes.adapted_from` (src/draft/mod.rs adapted_from_id): the id the front matter key
 * `adapted_from` names (any spelling of the key), trimmed and as the server writes UUIDs, when it is
 * a UUID other than the recipe's own id; else null. Whether that recipe exists is not checked.
 */
function adaptedFromIdOf(d) {
  let v;
  for (const [k, x] of Object.entries(d.metadata || {})) if (k.trim().toLowerCase().replace(/[ .-]/g, '_') === 'adapted_from') v = x;
  const raw = typeof v === 'string' ? v.trim() : '';
  if (!UUID_RE.test(raw)) return null;
  const h = raw.replace(/-/g, '').toLowerCase();
  const id = `${h.slice(0, 8)}-${h.slice(8, 12)}-${h.slice(12, 16)}-${h.slice(16, 20)}-${h.slice(20)}`;
  return id === String(d.id).toLowerCase() ? null : id;
}
const summaryOf = (d) => {
  const keys = ['id', 'path', 'slug', 'title', 'description', 'servings', 'prep_minutes', 'cook_minutes', 'total_minutes', 'source', 'author', 'tags', 'categories', 'blob_sha', 'commit_sha', 'updated_at', 'stale', 'diagnostic', 'image'];
  const out = Object.fromEntries(keys.map((k) => [k, d[k] ?? (k === 'tags' || k === 'categories' ? [] : k === 'stale' ? false : null)]));
  // stable ids (src/models.rs RecipeSummary): a persistent `id` in the front matter, else path-derived
  out.id_source = d.id_source || (d.metadata && d.metadata.id ? 'persistent' : 'path');
  out.id_status = d.id_status || 'unique';
  // a variation: its front matter names another recipe (src/models.rs RecipeSummary.variation)
  out.variation = adaptedFromIdOf(d) != null;
  // the first six ingredient names, each once; left out when there are none (RecipeSummary.ingredient_names)
  const seen = new Set();
  const names = (d.ingredients || []).map((i) => i.name).filter((n) => { const k = n.trim().toLowerCase(); return !seen.has(k) && seen.add(k); }).slice(0, 6);
  if (names.length) out.ingredient_names = names;
  return out;
};
/** Every repository picture path a recipe text references (main, gallery, original pictures, steps). */
function referencedPictures(source) {
  const recipe = cook.parse(source);
  const out = [];
  for (const [k, v] of Object.entries(recipe.metadata || {})) if (['image', 'images', 'source_images'].includes(k.trim().toLowerCase())) out.push(...(Array.isArray(v) ? v : [v]));
  for (const sec of recipe.sections) for (const it of sec.items) if (it.type === 'step') out.push(...(it[cook.PICS] || []));
  return [...new Set(out.filter(PIC.isPicturePath))];
}

/**
 * The extra recipes of `opts.pictures` (a collection where most recipes have a main picture):
 * pictures of different shapes, a gallery and step pictures on Garlic Pasta, a recipe without a
 * picture, one whose picture is on another site (external), and one whose picture fails to load.
 */
function pictureRecipes() {
  const P = PIC.pic;
  const fm = (lines) => '---\n' + lines.join('\n') + '\n---\n\n';
  return [
    ['pancakes-1', 'pancakes.cook', fm(['title: Pancakes', 'description: Fluffy weekend pancakes with berries and a little syrup.', 'servings: 4', 'prep time: 10 minutes', 'cook time: 15 minutes', 'tags: [breakfast, sweet]', 'category: Breakfast', `image: ${P('pancakes')}`])
      + 'Whisk @flour{200%g}, @milk{300%ml} and @eggs{2} in a #bowl{}.\n\nFry ladlefuls in a hot #pan{} for ~{3%minutes} per side. [- image: ' + P('garlic-pan') + ' -]\n'],
    ['salad-1', 'green-salad.cook', fm(['title: Green Salad', 'description: Crisp leaves, tomatoes and a sharp lemon dressing.', 'servings: 2', 'prep time: 10 minutes', 'tags: [quick, vegetarian]', 'category: Lunch', `image: ${P('salad')}`])
      + 'Wash and dry @lettuce{1%head}.\n\nToss with @tomatoes{200%g}, @lemon juice{2%tbsp} and @olive oil{3%tbsp}.\n'],
    ['soup-1', 'tomato-soup.cook', fm(['title: Tomato Soup', 'description: Roasted tomatoes, blended smooth, with a swirl of cream.', 'servings: 4', 'cook time: 40 minutes', 'tags: [vegetarian]', 'category: Dinner', `image: ${P('soup')}`, 'images:', `  - ${P('pot')}`])
      + 'Roast @tomatoes{1%kg} for ~{30%minutes}.\n\nBlend with @stock{500%ml} in a #pot{} and simmer. [- image: ' + P('pot') + ' -]\n'],
    ['rice-1', 'lemon-rice.cook', fm(['title: Lemon Rice', 'description: Bright, buttery rice to go with almost anything.', 'servings: 4', 'cook time: 20 minutes', 'tags: [side]', 'category: Dinner'])
      + 'Cook @rice{300%g} in @water{600%ml} for ~{18%minutes}.\n\nStir in @butter{20%g} and @lemon zest{1%tsp}.\n'],
    ['shakshuka-1', 'shakshuka.cook', fm(['title: Shakshuka', 'description: Eggs poached in a spiced tomato and pepper sauce.', 'servings: 2', 'cook time: 25 minutes', 'tags: [breakfast]', 'category: Breakfast', 'image: https://example.com/shakshuka.jpg'])
      + 'Soften @peppers{2} in a #pan{}.\n\nAdd @tomatoes{400%g}, make wells and crack in @eggs{4}. Cook for ~{8%minutes}.\n'],
    ['stew-1', 'winter-stew.cook', fm(['title: Winter Stew', 'description: Slow-cooked beef with root vegetables.', 'servings: 6', 'cook time: 150 minutes', 'tags: [slow]', 'category: Dinner', `image: ${PIC.BROKEN}`])
      + 'Brown @beef{1%kg} in a #pot{}.\n\nAdd @carrots{4} and simmer for ~{2%hours}.\n'],
  ];
}

const GROUPS = ['read', 'add', 'modify', 'remove', 'note', 'ai', 'admin', 'shopping_read', 'shopping_write', 'meal_plan_read', 'meal_plan_write'];
// no preset opens the shopping lists or the meal plan to anyone (src/access.rs Preset::level)
const PRESETS = {
  kiosk: { read: 'anyone', add: 'off', modify: 'off', remove: 'off', note: 'off', ai: 'user', admin: 'admin', shopping_read: 'off', shopping_write: 'off', meal_plan_read: 'off', meal_plan_write: 'off' },
  shared: { read: 'anyone', add: 'user', modify: 'user', remove: 'user', note: 'user', ai: 'user', admin: 'admin', shopping_read: 'user', shopping_write: 'user', meal_plan_read: 'user', meal_plan_write: 'user' },
  private: { read: 'user', add: 'user', modify: 'user', remove: 'user', note: 'user', ai: 'user', admin: 'admin', shopping_read: 'user', shopping_write: 'user', meal_plan_read: 'user', meal_plan_write: 'user' },
};
const DOING = { read: 'read recipes', add: 'add recipes', modify: 'change recipes', remove: 'delete recipes', note: 'add notes to recipes', ai: 'use the AI features', admin: 'use the administration features', shopping_read: 'see the shopping lists', shopping_write: 'change the shopping lists', meal_plan_read: 'see the meal plan', meal_plan_write: 'change the meal plan' };
const FEATURE_LABEL = { ask: 'Ask', smart_scale: 'smart scaling', drafts: 'recipe drafts', picture_gen: 'pictures made by AI', shopping: 'shopping list suggestions', plan_suggest: 'meal plan suggestions' };
const CHANGES = ['add', 'modify', 'remove', 'note'];
/** The titles of the sample recipes (samples/*.cook), for POST /api/import/samples. */
const SAMPLE_TITLES = Object.freeze(["Apple Crisp", "Apple Pie", "Brown Butter Chocolate Chip Cookies", "Creamy Chipotle Lime Sauce", "Lemon Cheesecake", "Margherita Pizza", "Pizza Dough", "Potato Leek Soup", "Red Lentil Dahl", "Shakshouka", "Skillet Chicken Tacos", "Sunday Roast Chicken"]);
const allows = (level, visitor) => level === 'anyone' || (level === 'user' && visitor !== 'anonymous') || (level === 'admin' && visitor === 'admin');

class Stub {
  constructor(opts = {}) {
    this.opts = { revisions: true, indexPending: false, pendingPolls: 2, users: { alice: 'pw' }, admins: [], ...opts };
    // local accounts: key (lowercase name) -> { name, password, role, created_at, updated_at }
    this.accounts = new Map((this.opts.accounts || []).map((a, i) => {
      const at = a.created_at || `2026-11-${String(10 + i).padStart(2, '0')}T09:30:00Z`;
      return [a.name.toLowerCase(), { name: a.name, password: a.password, role: a.role || 'user', created_at: at, updated_at: a.updated_at || at }];
    }));
    // the settings (stub-setup.cjs): the config file, the saved secrets, the setup code's attempts
    this.conf = SETUP.init(this);
    this.passwordFailures = new Map(); // uid -> wrong old passwords at PUT /api/me/password
    // Import: uploads waiting for their apply step, the archives a .zip name stands for, held answers
    this.uploads = new Map();
    // the sample recipes (POST /api/import/samples): added once; `samplesRequests` lists the calls
    this.samplesAdded = false;
    this.samplesRequests = [];
    // POST /api/remove: the target set of each preview, by token; POST /api/backup/export with a
    // selection: the ids of each export
    this.removePreviews = new Map();
    this.exports = [];
    this.archives = {};
    this.repos = {};
    this.folders = {};
    /** Import from web addresses: url -> { title, text, method } (a page that reads) or { reason } (one that fails); others fail with a 404. */
    this.webPages = {};
    /** Batches of web addresses being read, by upload id. */
    this.batches = new Map();
    this.importHold = null;
    this.recipes = new Map();
    // recipe history (GET /api/recipes/{id}/history, src/service/history.rs): id -> versions,
    // newest first, each { commit, time, subject, created_by, op_type, revision, path, source,
    // gone?, lost? } (`gone`: pictures not at the head that the commit still has; `lost`: in no
    // commit). Made on first use from the current text; setHistory() seeds one; saves add to it.
    this.histories = new Map();
    // recently deleted recipes (GET /api/admin/deleted, src/service/deleted.rs): newest first, each
    // { commit, path, title, deleted_at, deleted_by, op_type, subject, tags, picture_count, id,
    // source, gone?, lost? }. Seeded with setDeleted(); a delete adds one; a restore takes it out.
    this.deletedList = [];
    if (this.opts.deleted) this.setDeleted(this.opts.deleted);
    // recipe pictures (docs/IMAGES.md): uploads waiting in the pending area, and the
    // GET /api/me `images` object (`opts.images`: null leaves it out, as an older server would)
    this.pendingImages = new Map(); // path -> { buf, type, width, height, thumb, thumbBuf, thumbType }
    this.imageDelayMs = 0;
    for (const k of ['detail_bread', 'detail_pasta', 'detail_stale']) {
      const d = clone(DUMP[k]);
      // the fixture predates pictures: add the picture fields exactly as the contract shapes them
      const pics = pictureFields({ metadata: cook.parse(d.cook_source || '').metadata, sections: d.sections || [] });
      Object.assign(d, pics);
      for (const st of d.steps || []) st.images = [];
      d.id_source = d.id_source || 'path'; d.id_status = d.id_status || 'unique';
      d.weighable = weighableOf(d.ingredients);
      d.weighable_small = weighableOf(d.ingredients, true);
      this.recipes.set(d.id, d);
    }
    if (this.opts.pictures) {
      const pasta = this.recipes.get('4380bdd6-9afa-53d0-b469-947a22366a98');
      const src = pasta.cook_source
        .replace('x-origin: family notebook\n', `x-origin: family notebook\nimage: ${PIC.pic('pasta')}\nimages:\n  - ${PIC.pic('plated')}\n  - ${PIC.pic('garlic-pan')}\n`)
        .replace('and stir for ~{2%minutes}.\n', `and stir for ~{2%minutes}. [- image: ${PIC.pic('garlic-pan')} -]\n`)
        .replace('then add @salt{=1%tsp}.\n', `then add @salt{=1%tsp}.\n[- image: ${PIC.pic('pot')} -] [- image: ${PIC.pic('plated')} -]\n`);
      this.recipes.set(pasta.id, detailFromSource({ id: pasta.id, path: pasta.path, slug: pasta.slug, created_at: pasta.created_at, commit_sha: pasta.commit_sha }, src));
      const bread = this.recipes.get('0e2a9b71-8c6d-5cd5-9b75-116c4a2a1fe8');
      this.recipes.set(bread.id, detailFromSource({ id: bread.id, path: bread.path, slug: bread.slug, created_at: bread.created_at, commit_sha: bread.commit_sha },
        bread.cook_source.replace('>> tags: baking\n', `>> tags: baking\n>> image: ${PIC.pic('bread')}\n`)));
      for (const [id, p, src2] of pictureRecipes()) this.recipes.set(id, detailFromSource({ id, path: p, slug: p.replace(/\.cook$/, ''), created_at: '2026-11-01T10:00:00Z', commit_sha: sha('c' + id) }, src2));
    }
    this.sessions = new Map(); // token -> {uid, csrf}
    this.log = [];
    this.overrides = [];
    this.idem = new Map(); // key -> { fp, out, op }
    this.operations = new Map(); // operation id -> OperationStatus body (or a function returning one)
    this.hidden = new Map(); // id -> remaining 404s (index pending)
    this.askAnswer = 'Yes. Use **linguine**; cook it for *9 minutes*.\n- taste first';
    // the remote reachability fields of the real GET /api/sync/status (src/service.rs), not in the fixture
    this.syncStatus = { remote_reachable: true, remote_error: null, remote_unreachable_since: null, identity_diagnostics: [], ...clone(DUMP.sync_status) };
    // GET /api/ai/status (src/ai_timing.rs): per task, fields that replace the default answer
    // (nothing learned yet: state "unknown", null estimates), e.g.
    // `stub.aiStatus.ask = { state: 'warm', samples: 5, typical_secs: 20, upper_secs: 90 }`
    this.aiStatus = {};
    this.commitN = 0;
    // POST /api/recipes/draft (docs/DRAFTS.md): answer per source, optional delay (ms).
    // `opts.drafts`: the GET /api/me `drafts` object; null leaves it out (an older server).
    this.draftAnswers = { url: clone(DR.url_structured), text: clone(DR.text_ai), image: clone(DR.image_ai) };
    this.draftDelayMs = 0;
    // holdDrafts(): draft answers wait until the test releases them (no race with a real timer)
    this.draftHold = null;
    this.draftsAnswered = 0;
    // several recipes (docs/DRAFTS.md): `chooseAnswers[source]` (a { status, body }
    // `kind: "choose"` answer) is sent for a request with `choices: true` and no pick/combine;
    // a `pick` is answered with a draft made from the pick's title (pickDraft), unless
    // `pickAnswers[title]` holds answers to send first (one per request: { status, body, headers },
    // e.g. a 429 with Retry-After or a 502); `combine` gets `combineAnswer` or the source's draft.
    this.chooseAnswers = { url: null, text: null, image: null };
    this.pickAnswers = {};
    this.combineAnswer = null;
    // a variation (`source: "variation"`): `variationAnswer` ({ status, body }) is sent instead of
    // the draft the stub writes from the recipe (Stub#variation)
    this.variationAnswer = null;
    // a dish (`source: "dish"`): `dishAnswer` ({ status, body }) is sent instead of the draft the
    // stub writes from the dish's name (Stub#dish)
    this.dishAnswer = null;
    // POST /api/images/generate (docs/IMAGES.md, "Pictures made by AI"): `opts.imageGen` turns the feature on
    // (GET /api/me `images.generate`). A POST starts a job (202) that GET /api/images/generate/{job}
    // follows and DELETE cancels (`genJobs`: id -> job). holdImageGen() keeps the jobs started
    // while it holds running until released; `genAnswers` counts pictures made; `genNext` (array of
    // { status, body }) answers first: a status the server answers before asking a model
    // (GEN_SYNC_STATUSES) is the POST's answer, any other error ends the next job `failed` with it.
    // failGenPolls(n, how) makes the next n polls fail (no answer, or a proxy's 5xx);
    // forgetGenJobs() forgets every job, as a restarted server does; `genMaxWait` (seconds) caps
    // how long a poll waits for the end (0: polls answer at once).
    this.genHold = null;
    this.genJobs = new Map();
    this.genStarted = [];   // the ids of every job started, in order
    this.genPollFails = [];
    // loseAnswers(method, path, n): the next n such requests are handled, and the connection
    // breaks before the answer is complete (the page sees no answer; the server did the work)
    this.lostAnswers = [];
    // endSessionsAt(method, path): the next such request finds every session ended (401)
    this.sessionEnds = [];
    this.genMaxWait = 20;
    // POST /api/recipes/{id}/scale: holdScale() delays the next answer
    this.scaleHolds = [];
    // weight conversion (src/density.rs): `densityAnswers[name]` is what the stub model answers to
    // a lookup (`{ density, liquid }`, `{ same_as }` or `{ not_weighed: true }`; a name it lacks
    // stays unknown); answers are kept in `densityCache` (name -> verdict) for every later request.
    // `lookups` lists the names of each lookup.
    this.densityAnswers = {};
    this.densityCache = new Map();
    this.lookups = [];
    this.genAnswers = 0;
    this.genNext = [];
  }

  /**
   * Hold the answer of the next POST /api/recipes/{id}/scale until the returned function is called
   * (one hold per call, used in order), so a test can make an answer arrive late.
   * @returns {() => void} release
   */
  holdScale() {
    let release;
    this.scaleHolds.push(new Promise((r) => { release = r; }));
    return () => release();
  }

  /** The next request of this method and path finds every session ended and is answered 401. */
  endSessionsAt(method, path) {
    this.sessionEnds.push({ method, path });
  }

  /** The next `n` requests of this method and path are handled, and their answer is lost on the way. */
  loseAnswers(method, path, n = 1) {
    this.lostAnswers.push({ method, path, n });
  }

  /**
   * Make the next `n` polls of a picture job (GET /api/images/generate/{job}) fail: `how` is
   * 'network' (no HTTP answer: the browser sees a network error) or a status (a proxy's error page).
   */
  failGenPolls(n, how = 'network') {
    for (let i = 0; i < n; i++) this.genPollFails.push(how);
  }

  /** Forget every picture job, as a restarted server does (their polls get 404). */
  forgetGenJobs() {
    for (const j of this.genJobs.values()) { j.cancelled = true; j.end(); }
    this.genJobs.clear();
  }

  /** Keep the picture jobs started from now on running until the returned function is called. */
  holdImageGen() {
    let release;
    this.genHold = new Promise((r) => { release = r; });
    return () => { this.genHold = null; release(); };
  }

  /**
   * Hold every POST /api/recipes/draft answer until the returned function is called, so a test
   * can act "while waiting" for as long as it needs. `draftsAnswered` counts answers sent.
   * @returns {() => void} release
   */
  holdDrafts() {
    let release;
    this.draftHold = new Promise((r) => { release = r; });
    return () => { this.draftHold = null; release(); };
  }

  /**
   * Hold every POST .../test/ai answer that asks a model (not `list_only`) until the returned
   * function is called. `aiHeld` counts the requests that arrived while held.
   * @returns {() => void} release
   */
  holdAiTests() {
    let release;
    this.aiHeld = 0;
    this.aiHold = new Promise((r) => { release = r; });
    return () => { this.aiHold = null; release(); };
  }

  /** Like holdDrafts(), for the answers of POST /api/backup/import and POST /api/backup/import/{id}. */
  holdImport() {
    let release;
    this.importHold = new Promise((r) => { release = r; });
    return () => { this.importHold = null; release(); };
  }

  /**
   * The next request whose path matches is handled as usual, but its answer never arrives: the
   * connection is closed instead (a lost connection after the server did the work).
   */

  localOn() { return this.opts.localAccounts !== false; }
  /** Is this user an administrator: a local account by its role, a directory user by `opts.admins`. */
  isAdmin(uid, sess) {
    if (!uid) return false;
    if (sess ? sess.local : this.localOn() && this.accounts.has(String(uid).toLowerCase())) return (this.accounts.get(String(uid).toLowerCase()) || {}).role === 'admin';
    return this.opts.admins.includes(uid);
  }
  visitorOf(sess) { return !sess ? 'anonymous' : this.isAdmin(sess.uid, sess) ? 'admin' : 'user'; }
  endSessions(name) { for (const [k, v] of this.sessions) if (v.uid.toLowerCase() === String(name).toLowerCase()) this.sessions.delete(k); }

  /** Like holdDrafts(), for POST /api/images answers. */
  holdImageUploads() {
    let release;
    this.imageHold = new Promise((r) => { release = r; });
    return () => { this.imageHold = null; release(); };
  }

  /** Like holdDrafts(), for GET /images/... (pictures that are slow to arrive). */
  holdImageServing() {
    let release;
    this.imageServeHold = new Promise((r) => { release = r; });
    return () => { this.imageServeHold = null; release(); };
  }

  /** Make the next `times` matching requests answer `status`/`body`. */
  override(method, pathPattern, status, body, times = 1) {
    this.overrides.push({ method, pathPattern, status, body, times });
  }
  /** Settings, Logs: the server writes these lines now (stub-logs.cjs). */
  addLogLines(lines) { LOGS.addLines(this, lines); }
  /** Settings, Logs: the server started again, holding these lines. */
  restartLogs(lines, startedAt) { LOGS.restart(this, lines, startedAt); }
  requests(method, pathPrefix) {
    return this.log.filter((r) => (!method || r.method === method) && (!pathPrefix || r.path.startsWith(pathPrefix)));
  }
  addRecipe(detail) { this.recipes.set(detail.id, detail); }

  resolve(ref) {
    for (const d of this.recipes.values()) if (d.id === ref || d.slug === ref || d.path === ref) return d;
    return null;
  }

  async start() {
    this.server = http.createServer((req, res) => this.handle(req, res).catch((e) => {
      res.writeHead(500, { 'content-type': 'application/json' });
      res.end(JSON.stringify({ error: { code: 'internal_error', message: 'stub: ' + e.message } }));
    }));
    await new Promise((r) => this.server.listen(0, '127.0.0.1', r));
    this.url = `http://127.0.0.1:${this.server.address().port}`;
    return this;
  }
  stop() { return new Promise((r) => this.server.close(r)); }

  /** The access levels in effect: the preset (default shared) with `opts.access.levels` over it. */
  levels() {
    const a = this.opts.access || {};
    return { ...PRESETS[a.preset || 'shared'], ...(a.levels || {}) };
  }
  /** GET /api/me `ai` (src/features.rs ai_features): which AI features are available. */
  aiFeatures() {
    const drafts = this.opts.drafts === undefined ? DR.me_drafts : this.opts.drafts;
    return { ask: true, smart_scale: true, drafts: !drafts || drafts.text !== false, picture_gen: !!this.opts.imageGen, shopping: true, plan_suggest: true, ...(this.opts.ai || {}) };
  }
  /** GET /api/me `shopping` (src/features.rs shopping_features): `opts.shopping` over the defaults (off). */
  shopping() {
    const s = { enabled: false, unit_hint: 'off', offline: false, ...(this.opts.shopping || {}) };
    // offline use needs the lists on (src/features.rs shopping_offline)
    s.offline = s.enabled === true && s.offline === true;
    return s;
  }
  /**
   * GET /api/me `meal_plan`: `opts.mealPlan` over the defaults (off, the week from Monday, no Today
   * line on Home, the calendar feed off). `feed_enabled` is never true while the plan is off (src/features.rs).
   */
  mealPlan() {
    const m = { enabled: false, week_start: 'monday', home_today: false, feed_enabled: false, ...(this.opts.mealPlan || {}) };
    return { enabled: m.enabled === true, week_start: m.week_start, home_today: m.home_today === true, feed_enabled: m.enabled === true && m.feed_enabled === true };
  }
  /** `[meal_plan] feed_past_days` (opts.mealPlan.feed_past_days, default 30). */
  feedPastDays() {
    const n = (this.opts.mealPlan || {}).feed_past_days;
    return Number.isInteger(n) ? n : 30;
  }
  mcpMode() { return this.opts.mcpMode || 'read-write'; }
  mcpToken() { return this.opts.mcpToken === undefined ? 'stub-mcp-token' : this.opts.mcpToken; }
  /**
   * The OIDC settings of /mcp as the settings page's state shows them (src/oidc/settings.rs,
   * docs/MCP.md "Sign in with an OIDC provider"): `opts.oidc` over the defaults, which are off
   * with no issuer. `opts.oidc: null` is a server from before OIDC: the fields are left out of
   * GET /api/mcp/connection, GET /api/me `mcp` and the settings state. Switched by the tests:
   * `{ enabled: true, issuer: 'https://idp.example.org/' }`, plus `shared_token: false`.
   */
  oidc() {
    if (this.opts.oidc === null) return null;
    // the settings of the group mcp_oidc come from the stub's config file (stub-setup.cjs init
    // puts `opts.oidc` there), so a save on the settings page changes what runs at once
    const o = SETUP.oidcRunning(this);
    // the shared token can be switched off only together with OIDC (src/oidc/settings.rs)
    if (!o.enabled) o.shared_token = true;
    return o;
  }
  /** The shared token is switched off: not accepted, not generated, not shown (mcp.oidc.shared_token = false). */
  mcpTokenOff() { const o = this.oidc(); return !!o && o.enabled && o.shared_token === false; }
  /**
   * The rule of a route (src/routes.rs table): 'always', 'account', or { all: [groups] } /
   * { any: [groups] } / { administrator: [groups] } (the role, whatever `admin` says, with
   * none of the groups off).
   */
  /**
   * An import that uses the server itself (a folder, a repository on its disk or over ssh):
   * the administrator role with `add` not off, as src/routes/backup.rs `server_side_refusal`
   * answers it. null: allowed.
   */
  serverSide(visitor) {
    const no = this.decide({ administrator: ['add'] }, visitor);
    if (!no) return null;
    if (no.kind !== 'forbidden') return this.refusal(no);
    return { status: 403, body: { error: { code: 'forbidden', group: 'admin', message: "only an administrator may import from an ssh address or from a folder on this server (both use the server's own key or disk); use an https:// address, or ask an administrator" } } };
  }

  ruleOf(method, p, body) {
    const g = (...all) => ({ all });
    if (['/api/login', '/api/logout', '/api/me', '/api/version', '/health', '/ready', '/api/webhooks/forgejo', '/.well-known/oauth-protected-resource', '/.well-known/oauth-protected-resource/mcp'].includes(p)) return 'always';
    if (p === '/api/me/password') return 'account';
    // the settings: any account passes the gate, the handler asks for an administrator
    if (p === '/api/settings' || p.startsWith('/api/settings/')) return 'account';
    if (p === '/api/accounts' || p.startsWith('/api/accounts/')) return g('admin');
    if (p === '/api/backup/export') return g('read');
    if (p === '/api/backup/export/full') return { administrator: ['read', 'admin'] };
    if (p === '/api/backup/import' || p.startsWith('/api/backup/import/')) return g('add');
    if (p === '/api/import/samples') return g('add');
    if (p.startsWith('/api/operations/')) return { any: CHANGES };
    if (p.startsWith('/api/sessions/') || p.startsWith('/api/mcp/') || p.startsWith('/api/admin/')) return g('admin');
    // shopping lists (docs/SHOPPING_API.md, stub-shopping.cjs): reads `shopping_read`, the rest `shopping_write`
    // the destination (stub-shopping-dest.cjs): `admin`, a sync `shopping_write`
    if (DEST.handles(p)) return DEST.rule(p);
    // a build from the meal plan (`plan` in the body) also needs `meal_plan_read`
    if (/^\/api\/shopping\/lists\/[^/]+\/(preview|recipes)$/.test(p) && method === 'POST' && body && body.plan !== undefined) return g('shopping_write', 'meal_plan_read');
    if (p.startsWith('/api/shopping/')) return method === 'GET' ? g('shopping_read') : g('shopping_write');
    // the calendar feed (docs/MEAL_PLAN.md 14.7): the file by its token needs no group (src/access.rs
    // Rule::Token), replacing the address the administrator role; the address itself is a read
    if (method === 'GET' && /^\/api\/meal-plan\/feed\/[^/]+$/.test(p) && p !== '/api/meal-plan/feed/replace') return 'always';
    if (p === '/api/meal-plan/feed/replace') return { administrator: [] };
    // the meal plan (docs/MEAL_PLAN.md section 4, stub-meal-plan.cjs): reads `meal_plan_read`, the rest `meal_plan_write`
    // suggestions (14.6) write nothing but need all four groups
    if (p === '/api/meal-plan/suggest' || p.startsWith('/api/meal-plan/suggest/')) return g('meal_plan_read', 'meal_plan_write', 'read', 'ai');
    if (p === '/api/meal-plan' || p.startsWith('/api/meal-plan/')) return method === 'GET' ? g('meal_plan_read') : g('meal_plan_write');
    if (p === '/api/ask') return g('ai');
    if (/^\/api\/recipes\/[^/]+\/ask$/.test(p)) return g('read', 'ai');
    if (p === '/api/images/generate') return g('modify', 'ai');
    if (GEN_JOB_PATH.test(p)) return g('modify', 'ai');
    if (p === '/api/images') return g('modify');
    if (p === '/api/recipes/preview') return g('read');
    // smart scaling asks for `ai` as well (the handler does, on the real server)
    if (/^\/api\/recipes\/[^/]+\/scale$/.test(p)) return body && (body.mode === 'ai' || body.lookup === true) ? g('read', 'ai') : g('read');
    // a draft that needs the AI (pasted text, pictures) also needs `ai`. Where AI drafts are
    // switched off the answer is that (403 `feature_off`, from the handler), for every visitor:
    // "log in" is said only where a login would help (src/routes.rs `draft`)
    if (p === '/api/recipes/draft') {
      const needsAi = body && body.source && body.source !== 'url' && !this.featureOff('drafts') && !(body.source === 'variation' && this.featureOff('ask'));
      return needsAi ? g('add', 'ai') : g('add');
    }
    if (/^\/api\/recipes\/[^/]+\/notes$/.test(p)) return g('note');
    if (method === 'POST' && p === '/api/recipes') return g('add');
    if (method === 'PUT' && /^\/api\/recipes\/[^/]+$/.test(p)) return g('modify');
    if (method === 'DELETE' && /^\/api\/recipes\/[^/]+$/.test(p)) return g('remove');
    if (method === 'POST' && p === '/api/remove') return g('remove');
    if (method === 'GET' || method === 'HEAD') return g('read');
    return g('modify');
  }
  /** src/access.rs Rule::decide: null when allowed, else { kind: 'login' | 'forbidden' | 'off', group }. */
  decide(rule, visitor) {
    if (rule === 'always') return null;
    if (rule === 'account') return visitor === 'anonymous' ? { kind: 'login', group: null } : null;
    const levels = this.levels();
    const one = (group) => (allows(levels[group], visitor) ? null : levels[group] === 'off' ? { kind: 'off', group } : visitor === 'anonymous' ? { kind: 'login', group } : { kind: 'forbidden', group });
    if (rule.administrator) {
      const off = rule.administrator.find((group) => levels[group] === 'off');
      if (off) return { kind: 'off', group: off };
      return visitor === 'admin' ? null : { kind: visitor === 'anonymous' ? 'login' : 'forbidden', group: 'admin' };
    }
    if (rule.all) {
      const ds = rule.all.map(one).filter(Boolean);
      return ds.find((d) => d.kind === 'off') || ds[0] || null;
    }
    const ds = rule.any.map(one);
    if (ds.some((d) => !d)) return null;
    return ds.find((d) => d.kind === 'login') || ds.find((d) => d.kind === 'forbidden') || ds[0];
  }
  /** The body of a refusal (src/access.rs Decision::refusal). */
  refusal(d) {
    const what = d.group ? DOING[d.group] : 'use your account';
    if (d.kind === 'login') return { status: 401, body: { error: { code: 'unauthorized', message: `log in to ${what} (missing or invalid credentials).`, ...(d.group ? { group: d.group } : {}) } }, headers: { 'www-authenticate': 'Bearer' } };
    if (d.kind === 'forbidden') return { status: 403, body: { error: { code: 'forbidden', message: `only an administrator may ${what} on this server`, group: d.group } } };
    return { status: 403, body: { error: { code: 'switched_off', message: `this is switched off on this server: nobody may ${what} (access.${d.group} = off)`, group: d.group } } };
  }
  /** 403 `feature_off` (src/features.rs) when the AI feature is switched off, else null. */
  featureOff(f) {
    // switched off by the administrator (`opts.ai`), not merely not set up (that is a 503)
    if (!(this.opts.ai && this.opts.ai[f] === false)) return null;
    return { status: 403, body: { error: { code: 'feature_off', message: `this feature is switched off on this server: ${FEATURE_LABEL[f]} (setting ai.features.${f})`, feature: f } } };
  }

  session(req) {
    const m = (req.headers.cookie || '').match(/(?:^|;\s*)simmer_session=([^;]+)/);
    const sess = m ? this.sessions.get(m[1]) || null : null;
    // a local session is checked against the accounts on every request (docs/LOGIN.md section 3)
    if (sess && sess.local && !(this.localOn() && this.accounts.has(sess.uid.toLowerCase()))) return null;
    return sess;
  }

  async handle(req, res) {
    const u = new URL(req.url, 'http://x');
    const chunks = [];
    for await (const c of req) chunks.push(c);
    const raw = Buffer.concat(chunks).toString('utf8');
    let body = null;
    try { body = raw ? JSON.parse(raw) : null; } catch { body = raw; }
    const entry = { at: Date.now(), method: req.method, path: u.pathname, query: Object.fromEntries(u.searchParams), headers: req.headers, body, bytes: Buffer.byteLength(raw) };
    this.log.push(entry);
    // a request the browser gave up on (AbortController) before the answer: `entry.aborted`
    res.on('close', () => { if (!res.writableEnded) entry.aborted = true; });

    const send = (status, obj, headers = {}) => {
      entry.status = status;
      res.writeHead(status, { 'content-type': 'application/json', ...headers });
      res.end(obj === undefined ? '' : JSON.stringify(obj));
    };

    if (req.method === 'GET' && (u.pathname === '/' || u.pathname === '/index.html')) {
      res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'content-security-policy': CSP });
      res.end(fs.readFileSync(INDEX));
      return;
    }
    // GET /sw.js (src/assets.rs respond_sw): the service worker while offline use is on, else
    // the worker that removes itself; no-cache, with an ETag
    if ((req.method === 'GET' || req.method === 'HEAD') && u.pathname === '/sw.js') {
      const text = this.shopping().offline ? swScript(this.swSalt) : fs.readFileSync(SW_OFF, 'utf8');
      const etag = '"' + crypto.createHash('sha256').update(text).digest('hex').slice(0, 32) + '"';
      const headers = { 'x-content-type-options': 'nosniff', 'cache-control': 'no-cache', etag };
      entry.status = req.headers['if-none-match'] === etag ? 304 : 200;
      if (entry.status === 304) { res.writeHead(304, headers); res.end(); return; }
      res.writeHead(200, { ...headers, 'content-type': 'text/javascript; charset=utf-8' });
      res.end(req.method === 'HEAD' ? undefined : text);
      return;
    }
    // GET /assets/{path}: files under static/assets, read from disk on every request (like the
    // server's embedded copy: exact paths only, nosniff, no-cache).
    if ((req.method === 'GET' || req.method === 'HEAD') && u.pathname.startsWith('/assets/')) {
      let rel;
      try { rel = decodeURIComponent(u.pathname.slice('/assets/'.length)); } catch { rel = ''; }
      const file = path.resolve(ASSETS, rel);
      const inside = rel && !rel.split('/').some((x) => x === '..' || x.startsWith('.')) && file.startsWith(ASSETS + path.sep);
      if (!inside || !fs.existsSync(file) || !fs.statSync(file).isFile()) {
        res.writeHead(404, { 'content-type': 'text/plain; charset=utf-8', 'x-content-type-options': 'nosniff' });
        res.end('not found\n');
        return;
      }
      res.writeHead(200, { 'content-type': ASSET_TYPES[path.extname(file)] || 'application/octet-stream', 'x-content-type-options': 'nosniff', 'cache-control': 'no-cache' });
      res.end(req.method === 'HEAD' ? undefined : fs.readFileSync(file));
      return;
    }

    // GET /images/<hh>/<hash>.<ext> and .thumb.<ext> (docs/IMAGES.md): the
    // repository's pictures (fixtures) or the pending area; anything else 404
    if ((req.method === 'GET' || req.method === 'HEAD') && u.pathname.startsWith('/images/')) {
      // pictures are in the group `read`
      const s0 = this.session(req);
      const no = this.decide({ all: ['read'] }, this.visitorOf(s0));
      if (no) { const x = this.refusal(no); return send(x.status, x.body, x.headers || {}); }
      const mm = u.pathname.match(PIC.URL_RE);
      let buf = null, type = null;
      if (mm) {
        const want = u.pathname.slice(1);
        for (const [full, x] of PIC.REPO) {
          if (full === want) { buf = PIC.fs.readFileSync(x.file); type = 'image/jpeg'; }
          else if (x.thumb === want) { buf = PIC.fs.readFileSync(x.thumbFile); type = 'image/jpeg'; }
        }
        for (const [full, x] of this.pendingImages) {
          if (full === want) { buf = x.buf; type = x.type; }
          else if (x.thumb === want) { buf = x.thumbBuf; type = x.thumbType; }
        }
      }
      if (!buf) { res.writeHead(404, { 'content-type': 'text/plain; charset=utf-8', 'x-content-type-options': 'nosniff' }); res.end('not found\n'); return; }
      if (this.imageServeDelayMs) await new Promise((r) => setTimeout(r, this.imageServeDelayMs));
      if (this.imageServeHold) await this.imageServeHold;
      // like the server with read open to anyone: full pictures immutable, thumbnails revalidated
      const cacheControl = /\.thumb\./.test(u.pathname) ? 'no-cache' : 'public, max-age=31536000, immutable';
      res.writeHead(200, { 'content-type': type, 'x-content-type-options': 'nosniff', 'cache-control': cacheControl, etag: '"' + crypto.createHash('sha256').update(buf).digest('hex').slice(0, 16) + '"', 'content-security-policy': "default-src 'none'" });
      res.end(req.method === 'HEAD' ? undefined : buf);
      return;
    }

    // a poll of a picture job that does not get through (failGenPolls)
    if (req.method === 'GET' && GEN_JOB_PATH.test(u.pathname) && this.genPollFails.length) {
      const how = this.genPollFails.shift();
      entry.failed = how;
      // the connection breaks in the middle of the answer (a connection closed before any answer is
      // asked again by the browser itself, unseen by the page)
      if (how === 'network') {
        entry.status = 0;
        res.writeHead(200, { 'content-type': 'application/json', 'content-length': '64' });
        res.write('{"job"');
        setTimeout(() => req.socket.destroy(), 20);
        return;
      }
      entry.status = how;
      res.writeHead(how, { 'content-type': 'text/html; charset=utf-8' });
      res.end('<html><body><h1>' + how + ' Bad Gateway</h1></body></html>\n');
      return;
    }

    for (const o of this.overrides) {
      const pm = typeof o.pathPattern === 'string' ? u.pathname === o.pathPattern : o.pathPattern.test(u.pathname);
      if (o.times > 0 && o.method === req.method && pm) {
        o.times--;
        return send(o.status, typeof o.body === 'function' ? o.body(entry) : o.body);
      }
    }

    // holdAiTests(): a Test of an AI endpoint that asks a model (not list_only) waits until released
    if (this.aiHold && req.method === 'POST' && /^\/api\/(settings|setup)\/test\/ai$/.test(u.pathname) && !(body && body.list_only)) {
      this.aiHeld += 1;
      await this.aiHold;
    }

    // --- setup mode (src/setup/mod.rs): only the setup API answers; afterwards it is gone ---
    if (this.opts.setup || u.pathname.startsWith('/api/setup/')) {
      const x = this.opts.setup ? SETUP.setupRoute(this, req, u.pathname, body) : SETUP.setupGone(u.pathname, req.method);
      if (x.raw !== undefined) { res.writeHead(x.status, x.headers || {}); res.end(x.raw); return; }
      return send(x.status, x.body, x.headers || {});
    }

    // --- gate (src/routes.rs `auth`) ---
    const write = !['GET', 'HEAD'].includes(req.method);
    const rule = this.ruleOf(req.method, u.pathname, body);
    // someone who is not logged in may use this route
    const open = !this.decide(rule, 'anonymous');
    const sess = this.session(req);
    let actor = null;
    let visitor = 'anonymous';
    if (sess) {
      const csrfOk = req.headers['x-csrf-token'] === sess.csrf;
      if (write && !csrfOk && !open) return send(403, err(403, 'forbidden', 'missing or invalid CSRF token').body);
      if (!write || csrfOk) { actor = sess.uid; visitor = this.visitorOf(sess); }
      if (u.pathname === '/api/logout' && !csrfOk) return send(403, err(403, 'forbidden', 'missing or invalid CSRF token').body);
    }
    const refused = this.decide(rule, visitor);
    if (refused) { const x = this.refusal(refused); return send(x.status, x.body, x.headers || {}); }
    // open editing (docs/ACCESS.md section 5): a change let through without a session, on a group
    // open to anyone, must not come from another site and must be JSON or carry a custom header
    const groups = rule.all || rule.any || [];
    const levels = this.levels();
    if (write && visitor === 'anonymous' && groups.some((g) => (CHANGES.includes(g) || g === 'ai') && levels[g] === 'anyone')) {
      const custom = ['x-requested-with', 'idempotency-key', 'if-match', 'x-csrf-token'].some((h) => req.headers[h]);
      const json = /^application\/json\b/i.test(req.headers['content-type'] || '');
      const origin = req.headers.origin;
      if (req.headers['sec-fetch-site'] === 'cross-site' || (origin && origin !== this.url) || !(custom || json)) {
        return send(403, err(403, 'forbidden', 'this change was not sent by this site\'s own page (open editing needs a same-site request that is JSON or carries X-Requested-With)').body);
      }
    }
    entry.visitor = visitor;
    // endSessionsAt(): every session ends as this request arrives, so it is answered 401
    const ends = this.sessionEnds.findIndex((x) => x.method === req.method && x.path === u.pathname);
    if (ends >= 0) {
      this.sessionEnds.splice(ends, 1);
      this.sessions.clear();
      return send(401, { error: { code: 'unauthorized', message: 'log in first' } });
    }

    const r = DEST.handles(u.pathname) ? DEST.route(this, req.method, u, body)
      : u.pathname.startsWith('/api/shopping/') ? (DEST.before(this), SHOP.route(this, req.method, u, body, actor, entry))
      : u.pathname === '/api/meal-plan' || u.pathname.startsWith('/api/meal-plan/') ? PLAN.route(this, req.method, u, body, actor, entry)
      : u.pathname === '/api/settings/yt-dlp' || u.pathname.startsWith('/api/settings/yt-dlp/')
      ? YTDLP.route(this, req.method, u.pathname, sess)
      : u.pathname === '/api/settings/logs'
      ? LOGS.route(this, req.method, u, sess)
      : u.pathname === '/api/settings' || u.pathname.startsWith('/api/settings/')
      ? SETUP.settingsRoute(this, req.method, u.pathname, body, sess, req)
      : await this.route(req.method, u, body, actor, sess, entry);
    // loseAnswers(): the request was handled, and its answer does not arrive
    const lost = this.lostAnswers.findIndex((l) => l.method === req.method && l.path === u.pathname);
    if (lost >= 0) {
      if (--this.lostAnswers[lost].n <= 0) this.lostAnswers.splice(lost, 1);
      entry.status = r.status;
      entry.lost = true;
      res.writeHead(r.status, { 'content-type': 'application/json', 'content-length': '4096' });
      res.write('{"lost"');
      setTimeout(() => req.socket.destroy(), 20);
      return;
    }
    // an answer that is not JSON (a zip, a recipe's text)
    if (r.raw !== undefined) { entry.status = r.status; res.writeHead(r.status, r.headers || {}); res.end(r.raw); return; }
    // the read-only index endpoints answer with a weak ETag and 304 (src/routes/etag.rs)
    if (req.method === 'GET' && r.status === 200 && ETAG_ROUTE.test(u.pathname)) {
      const x = this.conditional(req, u, r.body, visitor);
      if (x.notModified) { entry.status = 304; res.writeHead(304, x.headers); res.end(); return; }
      return send(r.status, r.body, { ...(r.headers || {}), ...x.headers });
    }
    send(r.status, r.body, r.headers || {});
  }

  /**
   * Conditional GET of the index endpoints, as src/routes/etag.rs answers it (docs/MCP.md,
   * "Conditional requests"): a weak `ETag`, `304` (no body) for a matching `If-None-Match`, and
   * `Cache-Control: no-cache` when `read` is open to anyone, else `private, no-cache` with
   * `Vary: Cookie`. The stub's validator is a hash of the route, its query and the body (the
   * server hashes its index generation instead; both change when the answer does).
   * `opts.etags: false` leaves all of it out, as a server from before Wave 2 answers.
   */
  conditional(req, u, body, visitor) {
    if (this.opts.etags === false) return { notModified: false, headers: {} };
    const tag = 'W/"' + crypto.createHash('sha256').update(u.pathname + '?' + u.searchParams.toString() + '\n' + JSON.stringify(body)).digest('hex').slice(0, 32) + '"';
    const open = !this.decide({ all: ['read'] }, 'anonymous');
    const headers = open ? { etag: tag, 'cache-control': 'no-cache' } : { etag: tag, 'cache-control': 'private, no-cache', vary: 'Cookie, Accept-Encoding' };
    const want = String(req.headers['if-none-match'] || '').split(',').map((t) => t.trim().replace(/^W\//, ''));
    return { notModified: want.includes(tag.replace(/^W\//, '')), headers };
  }

  async route(method, u, body, actor, sess, entry) {
    const p = u.pathname;
    let m;
    if (method === 'GET' && p === '/api/me') {
      const me = sess ? { uid: sess.uid, csrf: sess.csrf, admin: this.isAdmin(sess.uid, sess), local: !!sess.local } : { uid: null, csrf: null, admin: false, local: false };
      const drafts = this.opts.drafts === undefined ? DR.me_drafts : this.opts.drafts;
      if (drafts !== null) me.drafts = clone(drafts);
      const images = this.opts.images === undefined ? PIC.IMAGE_LIMITS : this.opts.images;
      if (images !== null) {
        me.images = clone(images);
        if (!('generate' in me.images)) me.images.generate = !!this.opts.imageGen;
      }
      // what this visitor may do (src/routes.rs me): `can`, `access`, `ai`, `mcp`.
      // `opts.legacyMe` leaves them out, as a server from before the access rules answers.
      if (!this.opts.legacyMe) {
        const visitor = !sess ? 'anonymous' : me.admin ? 'admin' : 'user';
        const levels = this.levels();
        me.ai = this.aiFeatures();
        me.shopping = this.shopping();
        me.meal_plan = this.mealPlan();
        me.can = Object.fromEntries(GROUPS.map((g) => [g, allows(levels[g], visitor)]));
        me.login = { local: this.localOn(), ldap: (this.opts.access || {}).login !== false };
        me.access = { preset: (this.opts.access || {}).preset || 'shared', login: (this.opts.access || {}).login !== false, levels };
        me.mcp = { mode: this.mcpMode(), token: this.mcpToken() != null && !this.mcpTokenOff(), connect: this.mcpMode() !== 'off' && visitor !== 'anonymous' };
        if (this.oidc()) me.mcp.oidc = this.oidc().enabled;
        // the newer yt-dlp the last check found, for the marker on Settings (administrators only)
        if (me.admin) me.ytdlp_update = YTDLP.known(this);
      }
      return { status: 200, body: me };
    }
    if (method === 'POST' && p === '/api/login') {
      // a name that has a local account is checked against that account only (docs/LOGIN.md section 3)
      const acc = body && typeof body.uid === 'string' && this.localOn() ? this.accounts.get(body.uid.trim().toLowerCase()) : null;
      const ok = acc ? acc.password === body.password : !!body && typeof body.uid === 'string' && body.uid.toLowerCase() !== 'admin' && this.opts.users[body.uid] !== undefined && this.opts.users[body.uid] === body.password;
      if (!ok) return err(401, 'unauthorized', 'invalid username or password');
      const uid = acc ? acc.name : body.uid;
      const token = crypto.randomBytes(12).toString('hex');
      const csrf = crypto.randomBytes(12).toString('hex');
      const s2 = { uid, csrf, local: !!acc };
      this.sessions.set(token, s2);
      return { status: 200, body: { uid, csrf, admin: this.isAdmin(uid, s2), local: !!acc }, headers: { 'set-cookie': `simmer_session=${token}; Path=/; HttpOnly; SameSite=Strict` } };
    }
    if (p === '/api/me/password') return method === 'PUT' ? this.ownPassword(body, sess) : err(405, 'method_not_allowed', 'method not allowed');
    if (p === '/api/accounts' || p.startsWith('/api/accounts/')) return this.accountsRoute(method, p, body, sess);
    if (p.startsWith('/api/backup/')) return this.backupRoute(method, p, body, actor, sess, entry);
    if (p === '/api/import/samples') return method === 'POST' ? this.samplesRoute(u.searchParams, sess) : err(405, 'method_not_allowed', 'method not allowed');
    if (method === 'POST' && p === '/api/logout') {
      if (sess) for (const [k, v] of this.sessions) if (v.uid === sess.uid) this.sessions.delete(k);
      return { status: 200, body: { ok: true, sessions_revoked: !!sess }, headers: { 'set-cookie': 'simmer_session=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0' } };
    }
    if (method === 'GET' && p === '/api/version') return { status: 200, body: DUMP.version };
    if ((m = p.match(/^\/api\/operations\/([^/]+)$/)) && method === 'GET') return this.operation(decodeURIComponent(m[1]));
    if (p === '/api/admin/deleted' || p.startsWith('/api/admin/deleted/')) return this.deletedRoute(method, p, u, body, entry, actor);
    if (method === 'GET' && p === '/api/sync/status') return { status: 200, body: this.syncStatus };
    if (method === 'GET' && p === '/api/ai/status') return this.aiStatusRoute(u.searchParams.get('task') || '');
    // GET /api/mcp/connection, POST /api/mcp/token and POST /api/mcp/token/replace (src/routes.rs,
    // src/mcp_token.rs): group admin (the gate above); the token only for administrators.
    // `opts.mcpToken` (default 'stub-mcp-token'; null = the server has no token),
    // `opts.mcpTokenFixed` (the token is set in the server's settings), `opts.mcpMode`.
    // `opts.oidc` (see oidc()): `oidc` {enabled, issuer, shared_token}; with OIDC on, `url` is the
    // configured address of /mcp (`resource`); with the shared token off, `token` is null and both
    // POSTs answer 409.
    if (p === '/api/mcp/connection' || p === '/api/mcp/token' || p === '/api/mcp/token/replace') {
      const admin = this.isAdmin(actor, sess);
      const o = this.oidc();
      const off = this.mcpTokenOff();
      const answer = () => ({ status: 200, body: {
        url: o && o.enabled && o.resource ? o.resource : this.url + '/mcp',
        token: admin && !off ? this.mcpToken() : null, mode: this.mcpMode(),
        token_fixed: !off && !!this.opts.mcpTokenFixed && this.mcpToken() != null, token_admin: admin,
        ...(o ? { oidc: { enabled: o.enabled, issuer: o.enabled ? o.issuer : null, shared_token: o.shared_token } } : {}),
      } });
      if (method === 'GET' && p === '/api/mcp/connection') return answer();
      if (method === 'POST' && p !== '/api/mcp/connection') {
        if (!admin) return err(403, 'forbidden', 'only an administrator may create or replace the MCP token');
        if (off) return err(409, 'conflict', 'the shared MCP token is switched off on this server (mcp.oidc.shared_token = false), so none is created or replaced here; assistants connect by signing in');
        if (this.opts.mcpTokenFixed && this.mcpToken() != null) return err(409, 'conflict', 'the MCP token is set in the server\'s settings (mcp.token_file or SIMMER_MCP_TOKEN) and cannot be replaced here; change the setting and restart, or remove it to manage the token here');
        if (p === '/api/mcp/token' && this.mcpToken() != null) return err(409, 'conflict', 'this server has an MCP token already; replace it to get a new one');
        this.opts.mcpToken = crypto.randomBytes(32).toString('base64url');
        return answer();
      }
    }
    // GET /api/mcp/oidc/recent (src/oidc/recent.rs): the last sign-in tokens the server judged,
    // newest first, at most 8; group admin (the gate above). `opts.oidcRecent` is that list
    // (default empty; a test may change it between calls); a save that names a setting of the
    // group mcp_oidc empties it, as on the server. `opts.oidcRecent: null`, or a server from
    // before OIDC or before the provider table, answers 404, as a server from before the call.
    if (p === '/api/mcp/oidc/recent') {
      const o = this.oidc();
      if (!o || this.opts.oidcRecent === null || this.opts.oidcProviders === null) return err(404, 'not_found', 'no such route');
      if (method !== 'GET') return err(405, 'method_not_allowed', 'method not allowed');
      return { status: 200, body: { enabled: o.enabled, events: (this.opts.oidcRecent || []).slice(0, 8) } };
    }
    // POST /api/sessions/revoke {uid} and /api/sessions/revoke-all (src/routes.rs revoke_user /
    // revoke_all): admin session only; uid is trimmed and lowercased, an invalid one is a 400.
    if (method === 'POST' && (p === '/api/sessions/revoke' || p === '/api/sessions/revoke-all')) {
      if (!actor || !this.isAdmin(actor, sess)) return err(403, 'forbidden', 'requires an admin session (LDAP_ADMIN_GROUP / ADMIN_USERS) or the API bearer token');
      this.revokeEpoch = (this.revokeEpoch || 0) + 1;
      if (p === '/api/sessions/revoke-all') {
        this.sessions.clear();
        return { status: 200, body: { revoked: 'all', epoch: this.revokeEpoch } };
      }
      if (!body || typeof body.uid !== 'string') return err(400, 'bad_request', 'Failed to deserialize the JSON body into the target type: missing field `uid`');
      const key = body.uid.trim().toLowerCase();
      if (!/^[a-z0-9._-]{1,64}$/.test(key)) return err(400, 'bad_request', 'invalid uid');
      for (const [k, v] of this.sessions) if (v.uid.toLowerCase() === key) this.sessions.delete(k);
      return { status: 200, body: { revoked: key, epoch: this.revokeEpoch } };
    }
    if (method === 'GET' && p === '/health') return { status: 200, body: DUMP.health };
    // the RFC 9728 document of /mcp (src/oidc/settings.rs `metadata`): public, and 404 with a
    // body while OIDC is off
    if (method === 'GET' && (p === '/.well-known/oauth-protected-resource' || p === '/.well-known/oauth-protected-resource/mcp')) {
      const o = this.oidc();
      if (!o || !o.enabled) return err(404, 'not_found', 'sign-in with an OIDC provider is not switched on for /mcp');
      return { status: 200, body: { resource: o.resource || this.url + '/mcp', authorization_servers: [o.issuer], scopes_supported: o.scopes_advertised || [], bearer_methods_supported: ['header'], resource_name: 'Simmer' } };
    }
    if (method === 'GET' && p === '/ready') return { status: 200, body: DUMP.ready };
    if (method === 'GET' && (p === '/api/tags' || p === '/api/categories')) {
      const kind = p === '/api/tags' ? 'tags' : 'categories';
      const counts = {};
      for (const d of this.recipes.values()) for (const t of d[kind] || []) counts[t] = (counts[t] || 0) + 1;
      // tag groups (docs/MCP.md, Taxonomy): `opts.tagGroups` is the definitions file's list. Without
      // it the answer has no `groups` and no `group`, as a server from before groups answers.
      const groups = kind === 'tags' ? this.opts.tagGroups : undefined;
      const groupOf = (name) => (groups ? (groups.find((g) => g.tags.some((t) => t.toLowerCase() === name.toLowerCase())) || {}).name || null : undefined);
      const items = Object.entries(counts).map(([name, recipes]) => ({ name, kind: kind === 'tags' ? 'tag' : 'category', recipes, ...(groups ? { group: groupOf(name) } : {}) }));
      return { status: 200, body: { items, ...(groups ? { groups: clone(groups) } : {}) } };
    }
    if (method === 'GET' && (p === '/api/recipes' || p === '/api/facets')) {
      const q = (u.searchParams.get('q') || '').toLowerCase();
      const cat = u.searchParams.get('category');
      // `tag` plus the comma-separated `tags`: a recipe must carry all of them (case-insensitive)
      const wanted = [...new Set([u.searchParams.get('tag') || '', ...(u.searchParams.get('tags') || '').split(',')].map((t) => t.trim().toLowerCase()).filter(Boolean))];
      const has = (d, kind, name) => (d[kind] || []).some((t) => t.toLowerCase() === name.toLowerCase());
      // like the server's search (docs/MCP.md, "Search"), without its stemming, phrases and
      // operators: every word of `q` must start a word of the recipe
      const qWords = q.split(/[^\p{L}\p{N}]+/u).filter(Boolean);
      const matches = (d) => {
        const words = (d.title + ' ' + d.cook_source).toLowerCase().split(/[^\p{L}\p{N}]+/u);
        return qWords.every((w) => words.some((x) => x.startsWith(w)));
      };
      const base = [...this.recipes.values()].filter((d) => !this.hidden.has(d.id) && (!q.trim() || (qWords.length > 0 && matches(d))));
      // `skip`: the tags of one menu, whose own selection its counts ignore
      const inTags = (d, skip = []) => wanted.filter((t) => !skip.includes(t)).every((t) => has(d, 'tags', t));
      const inCat = (d) => !cat || has(d, 'categories', cat);
      // `variation=true|false` and `adapted_from=<id, path or slug>` (src/db/mod.rs variation_conds)
      const vParam = u.searchParams.get('variation');
      if (vParam != null && vParam !== 'true' && vParam !== 'false') return err(400, 'bad_request', 'Failed to deserialize query string: variation: provided string was not `true` or `false`');
      const aRef = (u.searchParams.get('adapted_from') || '').trim();
      const aId = !aRef ? null : UUID_RE.test(aRef) ? aRef.toLowerCase() : (this.resolve(aRef) || {}).id || '-';
      const inVariation = (d) => {
        const of = adaptedFromIdOf(d);
        return (vParam == null || (vParam === 'true') === (of != null)) && (!aId || of === aId);
      };
      base.splice(0, base.length, ...base.filter(inVariation));
      if (p === '/api/facets') {
        const cats = [...new Set(base.flatMap((d) => d.categories || []))].sort();
        return { status: 200, body: {
          total: base.filter((d) => inCat(d) && inTags(d)).length,
          categories: cats.map((name) => ({ name, recipes: base.filter((d) => inTags(d) && has(d, 'categories', name)).length })),
          groups: (this.opts.tagGroups || []).map((g) => {
            const own = g.tags.map((t) => t.toLowerCase());
            return { name: g.name, tags: g.tags.map((name) => ({ name, recipes: base.filter((d) => inCat(d) && inTags(d, own) && has(d, 'tags', name)).length })) };
          }),
          // the tags of no group, by name: one more menu, counted without its own selection
          other: (() => {
            const grouped = (this.opts.tagGroups || []).flatMap((g) => g.tags.map((t) => t.toLowerCase()));
            const loose = wanted.filter((t) => !grouped.includes(t));
            const names = [...new Set([...this.recipes.values()].filter((d) => !this.hidden.has(d.id)).flatMap((d) => d.tags || []))].filter((t) => !grouped.includes(t.toLowerCase())).sort();
            return names.map((name) => ({ name, recipes: base.filter((d) => inCat(d) && inTags(d, loose) && has(d, 'tags', name)).length }));
          })(),
        } };
      }
      const list = base.filter((d) => inCat(d) && inTags(d));
      list.sort((a, b) => a.title.localeCompare(b.title));
      // one page, as the server answers (src/db/mod.rs: limit 1 to 200, default 50; offset)
      const limit = Math.min(200, Math.max(1, Number(u.searchParams.get('limit') || 50) || 50));
      const offset = Math.max(0, Number(u.searchParams.get('offset') || 0) || 0);
      return { status: 200, body: { total: list.length, limit, offset, recipes: list.slice(offset, offset + limit).map(summaryOf) } };
    }
    if (method === 'POST' && p === '/api/images') return this.uploadImage(body);
    if (method === 'POST' && p === '/api/images/generate') return this.featureOff('picture_gen') || this.generateImage(body, actor);
    if ((m = p.match(GEN_JOB_PATH)) && (method === 'GET' || method === 'DELETE')) {
      return this.featureOff('picture_gen') || (method === 'GET' ? this.pollImageJob(m[1], actor, u.searchParams.get('wait')) : this.cancelImageJob(m[1], actor));
    }
    if (method === 'POST' && p === '/api/recipes/preview') return this.preview(body || {});
    if (method === 'POST' && p === '/api/recipes/draft') {
      // a variation needs Ask as well as AI drafts (src/service/draft.rs variation_source)
      return (body && body.source && body.source !== 'url' && this.featureOff('drafts')) || (body && body.source === 'variation' && this.featureOff('ask')) || this.draft(body);
    }
    if (method === 'POST' && p === '/api/recipes') return this.idempotent(entry, (op) => this.create(body || {}, op));
    if (method === 'POST' && p === '/api/remove') return this.removeMany(body || {}, entry);
    if ((m = p.match(/^\/api\/recipes\/([^/]+)\/cook$/)) && method === 'GET') {
      const d = this.resolve(decodeURIComponent(m[1]));
      // text/plain, as the real server answers (src/routes.rs)
      return d ? { status: 200, raw: d.cook_source, headers: { 'content-type': 'text/plain; charset=utf-8' } } : err(404, 'not_found', 'recipe not found');
    }
    if ((m = p.match(/^\/api\/recipes\/([^/]+)\/scale$/)) && method === 'POST') {
      const off = body && (body.mode === 'ai' || body.lookup === true) && this.featureOff('smart_scale');
      if (off) return off;
      const hold = this.scaleHolds.shift();
      if (hold) await hold;
      return this.scale(decodeURIComponent(m[1]), body || {}, actor);
    }
    if (((m = p.match(/^\/api\/recipes\/([^/]+)\/ask$/)) || p === '/api/ask') && method === 'POST') {
      const off = this.featureOff('ask');
      if (off) return off;
      if (!body || !body.question) return err(400, 'bad_request', 'question is empty');
      // the general Ask takes the asker's day (`today`, src/service/meal_plan/ask.rs): not a day is 400
      if (p === '/api/ask' && body.today != null && String(body.today).trim() !== '' && !/^\d{4}-\d{2}-\d{2}$/.test(String(body.today).trim())) return err(400, 'bad_request', `today ${JSON.stringify(body.today)} is not a date (YYYY-MM-DD)`);
      return { status: 200, body: { answer: this.askAnswer, model: 'stub-model' } };
    }
    if ((m = p.match(/^\/api\/recipes\/([^/]+)\/history(?:\/([^/]+))?$/)) && method === 'GET') {
      const d = this.resolve(decodeURIComponent(m[1]));
      if (!d) return err(404, 'not_found', `recipe ${decodeURIComponent(m[1])} not found`);
      return m[2] ? this.historyVersion(d, decodeURIComponent(m[2]), u.searchParams.get('diff') === 'true') : this.historyList(d, u.searchParams);
    }
    if ((m = p.match(/^\/api\/recipes\/([^/]+)\/restore$/)) && method === 'POST') {
      const d = this.resolve(decodeURIComponent(m[1]));
      if (!d) return err(404, 'not_found', `recipe ${decodeURIComponent(m[1])} not found`);
      return this.idempotent(entry, (op) => this.restore(d, body || {}, entry, actor, op));
    }
    if ((m = p.match(/^\/api\/recipes\/([^/]+)\/notes$/)) && method === 'POST') {
      const d = this.resolve(decodeURIComponent(m[1]));
      if (!d) return err(404, 'not_found', `recipe ${decodeURIComponent(m[1])} not found`);
      return this.idempotent(entry, (op) => this.addNote(d, body || {}, actor, op));
    }
    if ((m = p.match(/^\/api\/recipes\/([^/]+)$/))) {
      const ref = decodeURIComponent(m[1]);
      const d = this.resolve(ref);
      if (method === 'GET') {
        if (!d) return err(404, 'not_found', `recipe ${ref} not found`);
        if (this.hidden.has(d.id)) {
          const left = this.hidden.get(d.id);
          if (left > 0) { this.hidden.set(d.id, left - 1); return d.__previous ? { status: 200, body: d.__previous } : err(404, 'not_found', `recipe ${ref} not found`); }
          this.hidden.delete(d.id);
        }
        const out = clone(d); delete out.__previous;
        out.adapted_from = this.adaptedFromOf(out);
        out.adapted_from_id = adaptedFromIdOf(out);
        out.variation = out.adapted_from_id != null;
        return { status: 200, body: out };
      }
      if (!d) return err(404, 'not_found', `recipe ${ref} not found`);
      if (method === 'PUT') return this.idempotent(entry, (op) => this.update(d, body || {}, { ...entry, actor }, op));
      if (method === 'DELETE') return this.idempotent(entry, (op) => this.remove(d, { ...entry, actor }, op));
    }
    return err(404, 'not_found', `stub: no route for ${method} ${p}`);
  }

  // ---- local accounts (docs/LOGIN.md section 1, src/accounts.rs) ---------------------------------

  /** `local_accounts_off` (src/routes.rs local_accounts) when `auth.local.enabled` is false. */
  localOff() {
    return this.localOn() ? null : err(403, 'local_accounts_off', 'local accounts are switched off on this server (auth.local.enabled)');
  }
  static passwordProblem(pw) {
    if (typeof pw !== 'string' || [...pw].length < 8) return err(400, 'bad_request', 'the password must be at least 8 characters long');
    if (Buffer.byteLength(pw) > 1024) return err(400, 'bad_request', 'the password must be at most 1024 bytes long');
    return null;
  }
  accountsRoute(method, p, body, sess) {
    // the handlers ask for an administrator themselves, whatever access.admin says
    if (!sess || !this.isAdmin(sess.uid, sess)) return err(403, 'forbidden', 'only an administrator may manage the accounts');
    const off = this.localOff();
    if (off) return off;
    const view = (a) => ({ name: a.name, role: a.role, created_at: a.created_at, updated_at: a.updated_at });
    const admins = () => [...this.accounts.values()].filter((a) => a.role === 'admin').length;
    const now = () => new Date().toISOString();
    const b = body && typeof body === 'object' ? body : {};
    if (p === '/api/accounts') {
      if (method === 'GET') return { status: 200, body: { accounts: [...this.accounts.values()].sort((x, y) => x.name.toLowerCase().localeCompare(y.name.toLowerCase())).map(view) } };
      if (method !== 'POST') return err(405, 'method_not_allowed', 'method not allowed');
      const name = typeof b.name === 'string' ? b.name.trim() : '';
      if (!/^[A-Za-z0-9._-]{1,64}$/.test(name)) return err(400, 'bad_request', 'a name is 1 to 64 letters, digits, dots, underscores or hyphens');
      if (b.role !== 'user' && b.role !== 'admin') return err(400, 'bad_request', 'role must be "user" or "admin"');
      const bad = Stub.passwordProblem(b.password);
      if (bad) return bad;
      if (name.toLowerCase() === 'admin' && b.role !== 'admin') return err(400, 'bad_request', 'the account named admin is always an administrator');
      if (this.accounts.has(name.toLowerCase())) return err(409, 'conflict', `there is already a local account named ${name}`);
      const a = { name, password: b.password, role: b.role, created_at: now(), updated_at: now() };
      this.accounts.set(name.toLowerCase(), a);
      // creating an account ends the sessions of a directory user of the same name
      this.endSessions(name);
      return { status: 201, body: view(a) };
    }
    const m = p.match(/^\/api\/accounts\/([^/]+)(?:\/(role|password))?$/);
    if (!m) return err(404, 'not_found', `stub: no route for ${method} ${p}`);
    const name = decodeURIComponent(m[1]);
    const a = this.accounts.get(name.trim().toLowerCase());
    const missing = () => err(404, 'not_found', `there is no local account named ${name.trim()}`);
    if (m[2] === 'role' && method === 'PUT') {
      if (b.role !== 'user' && b.role !== 'admin') return err(400, 'bad_request', 'role must be "user" or "admin"');
      if (!a) return missing();
      if (a.role === b.role) return { status: 200, body: view(a) };
      if (a.name.toLowerCase() === 'admin') return err(409, 'conflict', 'the account named admin is always an administrator');
      if (a.role === 'admin' && admins() === 1) return err(409, 'conflict', `${a.name} is the last administrator; make another account an administrator first`);
      a.role = b.role; a.updated_at = now();
      this.endSessions(a.name);
      return { status: 200, body: view(a) };
    }
    if (m[2] === 'password' && method === 'PUT') {
      const bad = Stub.passwordProblem(b.password);
      if (bad) return bad;
      if (!a) return missing();
      a.password = b.password; a.updated_at = now();
      this.endSessions(a.name);
      return { status: 200, body: { ok: true, sessions_ended: true } };
    }
    if (!m[2] && method === 'DELETE') {
      if (!a) return missing();
      if (a.name.toLowerCase() === 'admin') return err(409, 'conflict', 'the account named admin cannot be removed; its password can be changed');
      if (a.role === 'admin' && admins() === 1) return err(409, 'conflict', `${a.name} is the last administrator and cannot be removed`);
      this.accounts.delete(a.name.toLowerCase());
      this.endSessions(a.name);
      return { status: 200, body: { ok: true, sessions_ended: true } };
    }
    return err(405, 'method_not_allowed', 'method not allowed');
  }

  /** PUT /api/me/password (src/routes.rs me_password): a new session for this browser on success. */
  ownPassword(body, sess) {
    if (!sess) return err(401, 'unauthorized', 'log in to change your password');
    if (!sess.local) return err(409, 'conflict', "this account's password is kept in the LDAP directory and cannot be changed here");
    const off = this.localOff();
    if (off) return off;
    const b = body && typeof body === 'object' ? body : {};
    if (typeof b.old_password !== 'string' || typeof b.new_password !== 'string') return err(400, 'bad_request', 'Failed to deserialize the JSON body into the target type: missing field `old_password`');
    // wrong passwords are counted by the login limit: 8 per name in 5 minutes
    const fails = this.passwordFailures.get(sess.uid) || 0;
    if (fails >= 8) return { status: 429, body: { error: { code: 'busy', message: 'too many login attempts; try again in a few minutes' } }, headers: { 'retry-after': '300' } };
    const a = this.accounts.get(sess.uid.toLowerCase());
    const bad = Stub.passwordProblem(b.new_password);
    if (bad) return bad;
    if (a.password !== b.old_password) { this.passwordFailures.set(sess.uid, fails + 1); return err(403, 'forbidden', 'the current password is wrong'); }
    a.password = b.new_password; a.updated_at = new Date().toISOString();
    this.endSessions(a.name);
    const token = crypto.randomBytes(12).toString('hex');
    const csrf = crypto.randomBytes(12).toString('hex');
    this.sessions.set(token, { uid: sess.uid, csrf, local: true });
    return { status: 200, body: { ok: true, csrf }, headers: { 'set-cookie': `simmer_session=${token}; Path=/; HttpOnly; SameSite=Strict` } };
  }

  // ---- Export backup and Import (docs/BACKUP.md, src/routes/backup.rs) ---------------------------

  /** The files of a multipart/form-data body: `[{ name, text }]`. */
  static multipart(entry) {
    const m = /boundary=(?:"([^"]+)"|([^;]+))/i.exec(entry.headers['content-type'] || '');
    if (!m || typeof entry.body !== 'string') return [];
    const out = [];
    for (const part of entry.body.split('--' + (m[1] || m[2])).slice(1)) {
      const at = part.indexOf('\r\n\r\n');
      if (at < 0) continue;
      const fn = /filename="([^"]*)"/i.exec(part.slice(0, at));
      if (!fn) continue;
      out.push({ name: fn[1], text: part.slice(at + 4).replace(/\r\n$/, '') });
    }
    return out;
  }

  /** The declared id (front matter `id:` or `>> id:`), title and source link of a recipe text. */
  static facts(text, name) {
    const recipe = cook.parse(text);
    const meta = recipe.metadata || {};
    const get = (k) => { for (const [key, v] of Object.entries(meta)) if (key.trim().toLowerCase() === k) return v == null ? null : String(v).trim(); return null; };
    const d = cook.derive(recipe, name.split('/').pop());
    return { id: get('id'), title: (d.title || '').trim(), source: get('source') };
  }

  /**
   * A schema.org Recipe JSON file converted the way the server converts it (src/import_formats),
   * in short: a Recipe, an array of them or an @graph; the title names the file; the ingredients
   * are gathered in a first step; what the file does not say is a warning.
   * @returns {{ recipes: Array<{ name: string, text: string, converted: object }>, note: object|null }}
   */
  static schemaOrg(text, entry, taken) {
    let v;
    try { v = JSON.parse(text); } catch (e) { return { recipes: [], note: { result: 'failed', reason: `not readable JSON (${e.message})` } }; }
    const isRecipe = (n) => n && typeof n === 'object' && [].concat(n['@type'] || []).some((t) => String(t).split(/[/:#]/).pop().toLowerCase() === 'recipe');
    const of = (n) => (isRecipe(n) ? [n] : Array.isArray(n && n['@graph']) ? n['@graph'].filter(isRecipe) : []);
    const nodes = Array.isArray(v) ? v.flatMap(of) : of(v);
    if (!nodes.length) return { recipes: [], note: { result: 'skipped', reason: 'a JSON file that is not a recipe (not a schema.org Recipe, and not a recipe of Paprika, Mealie, Tandoor or Nextcloud Cookbook)' } };
    const used = new Set(taken);
    const recipes = [];
    nodes.forEach((n, i) => {
      const title = String(n.name || '').trim();
      const where = nodes.length > 1 ? `${entry} (recipe ${i + 1})` : entry;
      if (!title) return;
      const slug = title.toLowerCase().normalize('NFD').replace(/[\u0300-\u036f]/g, '').replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '') || 'recipe';
      let name = `${slug}.cook`;
      for (let k = 2; used.has(name); k++) name = `${slug}-${k}.cook`;
      used.add(name);
      const steps = [].concat(n.recipeInstructions || []).flatMap((x) => (typeof x === 'string' ? x.split('\n') : [x && x.text || ''])).map((x) => x.trim()).filter(Boolean);
      const ings = [].concat(n.recipeIngredient || []).map(String);
      const warnings = [];
      if (ings.length) warnings.push(`Not mentioned by name in any step, so listed in a first "Gather" step: ${ings.join(', ')}.`);
      if (n.recipeYield == null) warnings.push('The file did not say how many servings.');
      if (n.image && typeof n.image === 'string') warnings.push(`The picture is a link (${n.image}); it was not downloaded.`);
      const meta = [`title: ${title}`, n.url && /^https?:/i.test(n.url) ? `source: ${n.url}` : null, n.recipeYield != null ? `servings: ${n.recipeYield}` : null].filter(Boolean);
      const body = [ings.length ? `Gather ${ings.map((x) => '@' + x.replace(/[^\w ]/g, '').trim() + '{}').join(', ')}.` : null, ...steps].filter(Boolean);
      recipes.push({ name, text: `---\n${meta.join('\n')}\n---\n${body.join('\n\n')}\n`, converted: { format: 'schema-org', entry: where, warnings } });
    });
    return { recipes, note: null };
  }

  /** The report of an upload with these choices: preview and result have one shape. */
  importReport(up, req, visitor, preview) {
    const levels = this.levels();
    // the shopping part is taken by whoever may change the lists (or an administrator), not a choice
    const shopWrite = visitor === 'admin' || allows(levels.shopping_write, visitor);
    // the meal plan part likewise, with `meal_plan_write` (a user's group by default)
    const planWrite = visitor === 'admin' || allows(levels.meal_plan_write || 'user', visitor);
    const can = { use_imported: allows(levels.modify, visitor), definitions: allows(levels.modify, visitor), accounts: visitor === 'admin' && levels.admin !== 'off', shopping: !!up.shopping && shopWrite, meal_plan: !!up.meal_plan && planWrite };
    const norm = (t) => String(t).replace(/\r\n/g, '\n').replace(/\n+$/, '');
    const link = (u) => String(u || '').toLowerCase().replace(/^https?:\/\//, '').replace(/^www\./, '').replace(/[?#].*$/, '').replace(/\/$/, '');
    const existing = [...this.recipes.values()];
    const exOf = (d) => ({ path: d.path, id: d.id, title: d.title, revision: d.blob_sha });
    const items = [];
    const plan = [];   // what apply writes: { item, action: 'add' | 'replace', text, target }
    const basis = [];
    const seen = new Set();
    const replaced = new Set();
    for (const f of up.files) {
      const item = { index: f.index, name: f.name, title: null, id: null, match: null, reasons: [], existing: null, choices: [], default_choice: null, choice: null, result: 'added', path: null, reason: null };
      if (f.converted) item.converted = clone(f.converted);
      items.push(item);
      const fail = (why) => { item.index = f.readable ? f.index : null; item.result = 'failed'; item.reason = why; };
      if (!f.readable) { fail(f.problem); continue; }
      const facts = Stub.facts(f.text, f.name);
      item.title = facts.title || null;
      if (seen.has(norm(f.text))) { item.match = 'new'; item.result = 'skipped'; item.reason = 'the same text is in this upload twice; the second was skipped'; continue; }
      seen.add(norm(f.text));
      const byId = facts.id ? existing.find((d) => d.id === facts.id) : null;
      let found = null;
      if (byId) found = norm(byId.cook_source) === norm(f.text) ? [byId, 'identical', ['same_id', 'same_content']] : [byId, 'certain', ['same_id']];
      if (!found) { const same = existing.find((d) => norm(d.cook_source) === norm(f.text)); if (same) found = [same, 'identical', ['same_content']]; }
      if (!found) {
        const t = existing.find((d) => facts.title && d.title.trim().toLowerCase() === facts.title.toLowerCase());
        const src = facts.source && /^https?:/i.test(facts.source) ? existing.find((d) => d.source && link(d.source) === link(facts.source)) : null;
        if (t || src) found = [t || src, 'probable', [t ? 'same_title' : null, src && (src === t || !t) ? 'same_source' : null].filter(Boolean)];
      }
      const free = (base) => { let n = 1, q = base + '.cook'; const taken = (x) => this.resolve(x) || plan.some((pl) => pl.path === x); while (taken(q)) { n += 1; q = `${base}-${n}.cook`; } return q; };
      const base = f.name.split('/').pop().replace(/\.cook$/i, '');
      if (!found) {
        item.match = 'new';
        item.id = facts.id && !existing.some((d) => d.id === facts.id) ? facts.id : null;
        item.path = free(base);
        if (item.path !== base + '.cook') item.reason = `${base}.cook is taken by a different recipe; saved as ${item.path}`;
        plan.push({ item, action: 'add', text: f.text, path: item.path });
        continue;
      }
      const [d, kind, reasons] = found;
      basis.push([f.index, kind, d.path, d.blob_sha]);
      item.match = kind; item.reasons = reasons; item.existing = exOf(d);
      if (kind === 'identical') { item.result = 'skipped'; item.id = d.id; item.path = d.path; item.reason = `already present as ${d.path}`; continue; }
      const certain = kind === 'certain';
      const def = certain ? 'keep_mine' : 'keep_both';
      const choice = (req.choices || {})[String(f.index)] || (certain ? req.on_certain : req.on_probable) || def;
      item.choices = ['keep_mine', 'use_imported', 'keep_both']; item.default_choice = def; item.choice = choice;
      if (choice === 'keep_mine') { item.result = 'kept'; item.id = d.id; item.path = d.path; item.reason = `the collection's recipe at ${d.path} was kept; the imported one was not taken`; continue; }
      if (choice === 'use_imported') {
        if (replaced.has(d.path)) { item.result = 'failed'; item.reason = `another file of this upload already replaces ${d.path}`; continue; }
        replaced.add(d.path);
        item.result = 'replaced'; item.id = d.id; item.path = d.path; item.reason = `the text of ${d.path} was replaced; the recipe keeps its id`;
        plan.push({ item, action: 'replace', text: f.text, target: d });
        continue;
      }
      item.path = free(d.path.replace(/\.cook$/, ''));
      item.id = !certain && facts.id ? facts.id : null;
      const sameTitle = facts.title.toLowerCase() === d.title.trim().toLowerCase();
      item.reason = `added as a separate recipe at ${item.path}${sameTitle ? `, titled ${facts.title} (imported)` : ''}`;
      plan.push({ item, action: 'add', text: f.text, path: item.path, title: sameTitle ? `${facts.title} (imported)` : null });
    }
    for (const n of up.notes) items.push({ index: null, name: n.name, title: null, id: null, match: null, reasons: [], existing: null, choices: [], default_choice: null, choice: null, result: n.result, path: null, reason: n.reason });
    const summary = { added: 0, replaced: 0, kept: 0, skipped: 0, failed: 0 };
    for (const it of items) summary[it.result] += 1;
    for (const it of items) if (it.converted) { summary.formats = summary.formats || {}; summary.formats[it.converted.format] = (summary.formats[it.converted.format] || 0) + 1; }
    const defs = up.definitions || null;
    const have = new Set(existing.flatMap((d) => [...(d.tags || []), ...(d.categories || [])]).map((x) => x.toLowerCase()));
    const fresh = (list) => (list || []).filter((x) => !have.has(x.toLowerCase()));
    const definitions = !defs ? { present: false, changed: false, added_tags: [], added_categories: [], added_groups: [], added_group_members: [], conflicts: [], skipped: null }
      : !can.definitions ? { present: true, changed: false, added_tags: [], added_categories: [], added_groups: [], added_group_members: [], conflicts: [], skipped: 'changing the tag and category definitions needs the right to change recipes; they were left alone' }
        : { present: true, changed: fresh(defs.tags).length + fresh(defs.categories).length + (defs.groups || []).length > 0, added_tags: fresh(defs.tags), added_categories: fresh(defs.categories), added_groups: defs.groups || [], added_group_members: [], conflicts: defs.conflicts || [], skipped: null };
    const head = sha('head' + this.commitN);
    const token = `v1.${head}.${sha(JSON.stringify([up.id, basis]))}`;
    return { plan, token, report: {
      upload: { id: up.id, kind: up.kind, expires_at: up.expires_at, manifest: up.manifest || null, ...(up.origin ? { origin: clone(up.origin) } : {}) },
      preview, preview_token: preview ? token : null, base_commit: head,
      commit: null, operation_id: null, outcome: null, changed: false, replayed: false, indexed: false,
      can, summary, items,
      pictures: { added: up.pictures || 0, present: 0, missing: 0, failed: [] },
      definitions,
      accounts: { present: !!up.accounts, status: !up.accounts ? 'absent' : !can.accounts ? 'not_allowed' : 'available', report: null, error: null },
      shopping: { present: !!up.shopping, status: !up.shopping ? 'absent' : !shopWrite ? 'not_allowed' : 'available', report: null, error: null },
      meal_plan: { present: !!up.meal_plan, status: !up.meal_plan ? 'absent' : !planWrite ? 'not_allowed' : 'available', report: null, error: null },
    } };
  }

  /**
   * POST /api/import/samples (src/service/samples.rs): the twelve sample recipes, through the
   * import. The first apply adds them, every later one keeps all twelve; `?preview=true` changes
   * nothing. `opts.samplesError` (`{ status, code, message }`) makes it fail.
   */
  samplesRoute(query, sess) {
    const preview = query && query.get('preview') === 'true';
    this.samplesRequests.push({ preview });
    if (this.opts.samplesError) { const e = this.opts.samplesError; return err(e.status || 500, e.code || 'internal', e.message || 'internal error'); }
    const visitor = this.visitorOf(sess);
    const levels = this.levels();
    const can = { use_imported: allows(levels.modify, visitor), definitions: allows(levels.modify, visitor), accounts: false, shopping: false, meal_plan: false };
    const there = this.samplesAdded;
    const items = SAMPLE_TITLES.map((title, index) => {
      const path = title.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '') + '.cook';
      return there
        ? { index, name: path, title, id: null, match: 'identical', reasons: ['same_content'], existing: null, choices: [], default_choice: null, choice: null, result: 'skipped', path, reason: `already present as ${path}` }
        : { index, name: path, title, id: null, match: 'new', reasons: [], existing: null, choices: [], default_choice: null, choice: null, result: 'added', path, reason: null };
    });
    const added = there ? 0 : items.length;
    if (!preview && !there) { this.samplesAdded = true; this.commitN += 1; }
    const head = sha('head' + this.commitN);
    const none = { present: true, changed: false, added_tags: [], added_categories: [], added_groups: [], added_group_members: [], conflicts: [], skipped: null };
    return { status: 200, body: {
      upload: { id: crypto.randomBytes(16).toString('hex'), kind: 'samples', expires_at: new Date(Date.now() + 3600e3).toISOString(), manifest: null, origin: { path: "Simmer's sample recipes" } },
      preview, preview_token: preview ? `v1.${head}.${sha('samples' + there)}` : null, base_commit: preview ? head : null,
      commit: !preview && added ? head : null, operation_id: preview ? null : crypto.randomUUID(), outcome: !preview && added ? 'saved_indexed' : null,
      changed: !preview && added > 0, replayed: false, indexed: !preview && added > 0,
      can, summary: { added, replaced: 0, kept: 0, skipped: items.length - added, failed: 0 }, items,
      pictures: { added: there ? 0 : 6, present: there ? 3 : 0, missing: 0, failed: [] },
      definitions: there || !can.definitions ? { ...none, skipped: can.definitions ? null : 'defining tags and categories needs the right to change recipes (the `modify` group); the definitions were left as they are' }
        : { ...none, changed: true, added_tags: ['sample'], added_categories: ['Desserts'], added_groups: ['Cuisine', 'Course', 'Diet'] },
      accounts: { present: false, status: 'absent', report: null, error: null },
      shopping: { present: false, status: 'absent', report: null, error: null },
      meal_plan: { present: false, status: 'absent', report: null, error: null },
    } };
  }

  async backupRoute(method, p, body, actor, sess, entry) {
    const visitor = this.visitorOf(sess);
    let m;
    if (method === 'POST' && p === '/api/backup/export') {
      // the chosen recipes only (src/routes/backup.rs): an unknown reference is a 404
      const refs = Array.isArray(body && body.recipes) ? body.recipes.map((r) => String(r).trim()).filter(Boolean) : null;
      if (!refs) return err(422, 'unprocessable', 'Failed to deserialize the JSON body into the target type: missing field `recipes`');
      if (!refs.length) return err(400, 'bad_request', 'name at least one recipe (`recipes`: ids, slugs or paths)');
      const missing = refs.find((r) => !this.resolve(r));
      if (missing) return err(404, 'not_found', `recipe ${missing} not found`);
      this.exports.push(refs.map((r) => this.resolve(r).id));
      const comment = Buffer.from('simmer-backup selection');
      const eocd = Buffer.alloc(22); eocd.writeUInt32LE(0x06054b50, 0); eocd.writeUInt16LE(comment.length, 20);
      const zip = Buffer.concat([eocd, comment]);
      return { status: 200, raw: zip, headers: { 'content-type': 'application/zip', 'content-length': String(zip.length), 'cache-control': 'no-store', 'content-disposition': "attachment; filename=\"simmer-recipes-20261210-120000.zip\"; filename*=UTF-8''simmer-recipes-20261210-120000.zip" } };
    }
    if (method === 'GET' && (p === '/api/backup/export' || p === '/api/backup/export/full')) {
      // a small real zip (an empty archive with a comment); what matters to the page are the headers
      const full = p.endsWith('/full');
      const comment = Buffer.from(full ? 'simmer-backup with accounts' : 'simmer-backup');
      const eocd = Buffer.alloc(22); eocd.writeUInt32LE(0x06054b50, 0); eocd.writeUInt16LE(comment.length, 20);
      const zip = Buffer.concat([eocd, comment]);
      return { status: 200, raw: zip, headers: { 'content-type': 'application/zip', 'content-length': String(zip.length), 'cache-control': 'no-store', 'content-disposition': 'attachment; filename="simmer-backup-20261207-180411.zip"' } };
    }
    const gone = () => err(404, 'not_found', 'no such upload: it was applied and removed, discarded, or it expired; upload the file again');
    const mine = (id) => { const up = this.uploads.get(id); return up && up.owner === (actor || null) ? up : null; };
    if (method === 'POST' && p === '/api/backup/import') {
      const max = this.opts.importMaxBytes || 536870912;
      if (entry.bytes > max) return err(413, 'payload_too_large', `the upload is larger than ${max} bytes (IMPORT_UPLOAD_MAX_BYTES)`);
      if (this.opts.importStagingFull) return err(503, 'unavailable', 'too many uploads are waiting to be imported; try again in a few minutes');
      const parts = Stub.multipart(entry);
      if (!parts.length) return err(400, 'bad_request', 'no files given: send a backup archive, a zip of .cook files, or .cook files as multipart/form-data');
      const up = { id: crypto.randomBytes(16).toString('hex'), owner: actor || null, kind: 'files', files: [], notes: [], manifest: null, accounts: false, definitions: null, pictures: 0,
        expires_at: new Date(Date.now() + 3600e3).toISOString(), applied: new Map() };
      const take = (name, text, converted) => {
        const readable = !!text && !text.includes('\0');
        up.files.push({ index: up.files.length, name, text, readable, converted: converted || null, problem: !text ? 'the file is empty; it was not imported' : 'the file contains a NUL byte; it was not imported' });
      };
      for (const part of parts) {
        if (/\.(zip|paprikarecipes)$/i.test(part.name)) {
          const a = this.archives[part.name];
          if (!a) return err(400, 'bad_request', `${part.name} is not a zip archive that can be read`);
          up.kind = a.kind || 'zip';
          up.manifest = a.manifest || null; up.accounts = !!a.accounts; up.shopping = !!a.shopping; up.meal_plan = !!a.meal_plan; up.definitions = a.definitions || null; up.pictures = a.pictures || 0;
          for (const f of a.files || []) {
            if (/\.cook$/i.test(f.name)) take(f.name, f.text, f.converted);
            else up.notes.push({ name: f.name, result: f.result || 'skipped', reason: f.reason || 'not a recipe, a picture or the definitions file; left out' });
          }
        } else if (/\.cook$/i.test(part.name)) take(part.name, part.text);
        else if (/^\s*[[{]/.test(part.text || '')) {
          const got = Stub.schemaOrg(part.text, part.name, up.files.map((f) => f.name.toLowerCase()));
          if (got.note) up.notes.push({ name: part.name, ...got.note });
          for (const r of got.recipes) take(r.name, r.text, r.converted);
        } else up.notes.push({ name: part.name, result: 'skipped', reason: 'not a .cook file, a zip archive or the export of another recipe app' });
      }
      if (this.importHold) await this.importHold;
      this.uploads.set(up.id, up);
      return { status: 201, body: this.importReport(up, {}, visitor, true).report };
    }
    if (method === 'POST' && p === '/api/backup/import/source') {
      const req = body && typeof body === 'object' && !Array.isArray(body) ? body : null;
      if (!req) return err(400, 'bad_request', 'the request body is not the expected JSON (line 1, column 1); send {"git": {"url": ...}} or {"path": ...}');
      const unknown = Object.keys(req).filter((k) => !['git', 'path', 'subdir'].includes(k))
        .concat(req.git && typeof req.git === 'object' ? Object.keys(req.git).filter((k) => !['url', 'ref', 'subdir', 'username', 'password'].includes(k)) : []);
      if (unknown.length) return err(400, 'bad_request', `the request body is not the expected JSON (line 1, column 1); send {"git": {"url": ...}} or {"path": ...}`);
      if (!!req.git === (req.path != null)) return err(400, 'bad_request', 'give either `git` (a repository) or `path` (a folder on the server), not both');
      let src, origin, kind;
      if (req.git) {
        if (req.subdir != null) return err(400, 'bad_request', 'for a git repository the folder inside it goes in `git.subdir`');
        const url = String(req.git.url || '').trim();
        if (!url) return err(400, 'bad_request', '`git.url` is empty: give the address of a git repository');
        let host = null;
        const sch = url.match(/^([a-z]+):\/\/(?:([^@/]*)@)?(\[[^\]]+\]|[^:/]+)/i);
        if (sch) {
          if (!['https', 'http', 'ssh', 'file'].includes(sch[1].toLowerCase())) return err(422, 'url_not_allowed', `only https, http, ssh and file addresses (or a path) can be imported, not ${sch[1]}://`);
          if (sch[2] != null && sch[1].toLowerCase() !== 'ssh') return err(422, 'url_not_allowed', 'addresses with a user name or password in them are not used; give the user name and password (or token) in their own fields');
          host = sch[3];
        } else if (/^[^/:]+@?[^/:]*:./.test(url)) host = url.split(':')[0].split('@').pop();
        else if (!url.startsWith('/')) return err(422, 'url_not_allowed', 'give an https://, http:// or ssh:// address, user@host:path, or a folder on the server');
        // ssh (the server's own key), file:// and a path (its disk): the administrator role,
        // decided after the address is read and before it is used
        if (!(sch && /^https?$/i.test(sch[1]))) { const no = this.serverSide(visitor); if (no) return no; }
        const priv = /^(localhost|127\.|10\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.|169\.254\.|\[(::1|f[cd]|fe80))/i;
        if (host && priv.test(host) && !this.opts.importGitAllowPrivate) return err(422, 'url_not_allowed', `${host} resolves to a private, loopback or link-local address; only public addresses are fetched (IMPORT_GIT_ALLOW_PRIVATE)`);
        if (req.git.password && /^http:/i.test(url) && !this.opts.importGitAllowPrivate) return err(400, 'bad_request', 'a user name or password is sent over https only; use the https:// address');
        src = this.repos[url];
        if (!src || (src.password && req.git.password !== src.password)) {
          return err(502, 'fetch_failed', `the repository ${url.replace(/[?#].*$/, '')} could not be cloned: fatal: ${src ? 'Authentication failed' : 'repository not found'}`);
        }
        kind = 'git';
        origin = { url: url.replace(/[?#].*$/, ''), ...(req.git.ref ? { ref: req.git.ref } : {}), ...(req.git.subdir ? { subdir: req.git.subdir } : {}), commit: src.commit || sha('commit' + url) };
      } else {
        const no = this.serverSide(visitor);
        if (no) return no;
        const path = String(req.path).trim();
        const roots = this.opts.importRoots || ['/srv/import'];
        if (!roots.some((r) => path === r || path.startsWith(r + '/'))) {
          return err(400, 'bad_request', IMPORT_DIR_REFUSED);
        }
        src = this.folders[path];
        if (!src) return err(400, 'bad_request', IMPORT_DIR_REFUSED);
        kind = 'directory';
        origin = { path, ...(req.subdir ? { subdir: req.subdir } : {}), ...(src.commit ? { commit: src.commit } : {}) };
      }
      const up = { id: crypto.randomBytes(16).toString('hex'), owner: actor || null, kind, origin, files: [], notes: [], manifest: src.manifest || null, accounts: !!src.accounts, shopping: !!src.shopping, meal_plan: !!src.meal_plan, definitions: src.definitions || null, pictures: src.pictures || 0,
        expires_at: new Date(Date.now() + 3600e3).toISOString(), applied: new Map() };
      for (const f of src.files || []) {
        if (/\.cook$/i.test(f.name)) {
          const readable = !!f.text && !f.text.includes('\0');
          up.files.push({ index: up.files.length, name: f.name, text: f.text, readable, converted: f.converted || null, problem: !f.text ? 'the file is empty; it was not imported' : 'the file contains a NUL byte; it was not imported' });
        } else up.notes.push({ name: f.name, result: f.result || 'skipped', reason: f.reason || 'not a recipe file (.cook), a picture or the definitions file' });
      }
      if (this.importHold) await this.importHold;
      this.uploads.set(up.id, up);
      return { status: 201, body: this.importReport(up, {}, visitor, true).report };
    }
    if (method === 'POST' && p === '/api/backup/import/urls') {
      const req = body && typeof body === 'object' && !Array.isArray(body) ? body : null;
      if (!req || !Array.isArray(req.urls) || Object.keys(req).some((k) => k !== 'urls')) return err(400, 'bad_request', 'the request body is not the expected JSON; send {"urls": ["https://..."]}');
      const urls = [];
      const duplicates = [];
      for (const raw of req.urls) {
        const t = String(raw || '').trim();
        if (!t) continue;
        const mm = t.match(/^(https?):\/\/([^/?#:]+)/i);
        if (!mm) return err(/^[a-z]+:\/\//i.test(t) ? 422 : 400, /^[a-z]+:\/\//i.test(t) ? 'url_not_allowed' : 'bad_request', `${t}: \`url\` is not a valid absolute URL (http:// or https://)`);
        if (/^(localhost|127\.|10\.|192\.168\.|172\.(1[6-9]|2\d|3[01])\.|169\.254\.)/i.test(mm[2])) return err(422, 'url_not_allowed', `${t}: ${mm[2]} resolves to a private, loopback or link-local address; only public addresses are fetched (DRAFT_URL_ALLOW_PRIVATE)`);
        if (urls.includes(t)) duplicates.push(t); else urls.push(t);
      }
      if (!urls.length) return err(400, 'bad_request', 'no web addresses given: send {"urls": ["https://...", ...]}');
      const max = this.opts.importUrlsMax || 50;
      if (urls.length > max) return err(400, 'bad_request', `${urls.length} addresses were given; at most ${max} are read in one batch (IMPORT_URLS_MAX)`);
      const id = crypto.randomBytes(16).toString('hex');
      const progress = { state: 'reading', done: 0, total: urls.length, current: urls[0], items: urls.map((u) => ({ url: u, status: 'waiting' })), ...(duplicates.length ? { duplicates } : {}), started_at: new Date().toISOString() };
      progress.items[0].status = 'reading';
      // the model is for the `ai` group (src/routes/backup.rs from_urls); `noAi`: why a page without recipe data is not read
      const off = this.featureOff('drafts');
      const noAi = off ? off.body.error.message
        : this.decide({ all: ['ai'] }, visitor) ? 'this address can only be read with the AI model, which you may not use on this server (access group ai)' : null;
      this.batches.set(id, { id, owner: actor || null, urls, duplicates, progress, noAi });
      return { status: 202, body: { upload: { id, kind: 'urls', expires_at: new Date(Date.now() + 3600e3).toISOString() }, progress: clone(progress) } };
    }
    if ((m = p.match(/^\/api\/backup\/import\/([^/]+)\/progress$/)) && method === 'GET') {
      const b = this.batches.get(m[1]);
      if (!b || b.owner !== (actor || null)) return err(404, 'not_found', 'no such batch of web addresses: it was discarded, or it expired; start again');
      const pr = b.progress;
      if (pr.state === 'reading') {
        const it = pr.items[pr.done];
        const page = this.webPages[it.url];
        if (page && !page.reason && page.method === 'ai' && b.noAi) Object.assign(it, { status: 'failed', reason: b.noAi });
        else if (page && !page.reason) Object.assign(it, { status: 'done', title: page.title, method: page.method || 'structured_data' });
        else Object.assign(it, { status: 'failed', reason: (page && page.reason) || 'the page could not be fetched: HTTP 404 Not Found' });
        pr.done += 1;
        if (pr.done < pr.total) { pr.current = pr.items[pr.done].url; pr.items[pr.done].status = 'reading'; } else {
          pr.current = null; pr.state = 'ready'; pr.finished_at = new Date().toISOString();
          const up = { id: b.id, owner: b.owner, kind: 'urls', origin: { urls: pr.total }, files: [], notes: [], manifest: null, accounts: false, definitions: null, pictures: 0,
            expires_at: new Date(Date.now() + 3600e3).toISOString(), applied: new Map() };
          const used = [];
          for (const item of pr.items) {
            if (item.status !== 'done') { up.notes.push({ name: item.url, result: 'failed', reason: item.reason }); continue; }
            const page = this.webPages[item.url];
            let name = slugify(page.title) + '.cook';
            for (let n = 2; used.includes(name); n++) name = `${slugify(page.title)}-${n}.cook`;
            used.push(name);
            const text = page.text || `---\ntitle: ${page.title}\nsource: ${item.url}\n---\n\nCook it.\n`;
            const warnings = [...(page.warnings || []), item.method === 'ai' ? 'Read with the AI model.' : "Read from the page's recipe data without AI."];
            up.files.push({ index: up.files.length, name, text, readable: true, converted: { format: 'web-page', entry: item.url, warnings }, problem: null });
            if (page.picture) up.pictures += 1;
          }
          for (const d of b.duplicates) up.notes.push({ name: d, result: 'skipped', reason: 'the same address is in the list more than once; it was read once' });
          this.uploads.set(up.id, up);
        }
      }
      return { status: 200, body: clone(pr), headers: { 'cache-control': 'no-store' } };
    }
    if ((m = p.match(/^\/api\/backup\/import\/([^/]+)$/)) && method === 'DELETE' && this.batches.has(m[1]) && !this.uploads.has(m[1])) {
      const b = this.batches.get(m[1]);
      if (b.owner !== (actor || null)) return gone();
      this.batches.delete(m[1]);
      return { status: 200, body: { ok: true } };
    }
    if ((m = p.match(/^\/api\/backup\/import\/([^/]+)\/recipes\/([^/]+)$/)) && method === 'GET') {
      const up = mine(m[1]);
      if (!up) return gone();
      const f = up.files.find((x) => String(x.index) === m[2] && x.readable);
      if (!f) return err(404, 'not_found', `this upload has no recipe number ${m[2]}`);
      return { status: 200, raw: f.text, headers: { 'content-type': 'text/plain; charset=utf-8' } };
    }
    if ((m = p.match(/^\/api\/backup\/import\/([^/]+)$/))) {
      const up = mine(m[1]);
      if (method === 'DELETE') { if (!up) return gone(); this.uploads.delete(up.id); this.batches.delete(up.id); return { status: 200, body: { ok: true } }; }
      if (method !== 'POST') return err(405, 'method_not_allowed', 'method not allowed');
      const req = body && typeof body === 'object' ? body : {};
      const unknown = Object.keys(req).filter((k) => !['preview', 'preview_token', 'on_certain', 'on_probable', 'choices', 'accounts'].includes(k));
      if (unknown.length) return err(400, 'bad_request', `unknown field \`${unknown[0]}\``);
      const all = [req.on_certain, req.on_probable, ...Object.values(req.choices || {})].filter((c) => c != null);
      if (all.some((c) => !['keep_mine', 'use_imported', 'keep_both'].includes(c))) return err(400, 'bad_request', 'a choice is keep_mine, use_imported or keep_both');
      // what the route's rule cannot see: a replacement needs `modify`, the accounts part the
      // administrator role with `admin` not off
      if (all.includes('use_imported')) { const no = this.decide({ all: ['modify'] }, visitor); if (no) return this.refusal(no); }
      if (req.accounts) { const no = this.decide({ administrator: ['admin'] }, visitor); if (no) return this.refusal(no); }
      if (!up) return gone();
      if (this.importHold) await this.importHold;
      const key = entry.headers['idempotency-key'];
      if (!req.preview && key && up.applied.has(key)) return { status: 200, body: { ...clone(up.applied.get(key)), replayed: true } };
      const { report, plan, token } = this.importReport(up, req, visitor, !!req.preview);
      if (req.preview) return { status: 200, body: report };
      if (!req.preview_token) return errFrom('update_revision_required', { message: 'import_merge needs a preview_token: preview the import first, then apply it with the token of the preview' });
      if (req.preview_token !== token) {
        return { status: 409, body: { error: { code: 'conflict', reason: 'target_set_changed', message: 'the repository changed since the preview: 1 file(s) changed, joined or left the set this import_merge would change; nothing was applied. Preview again',
          operation_id: key || null, changed: [], appeared: [], disappeared: [] } } };
      }
      const commit = plan.length ? this.commit() : null;
      for (const pl of plan) {
        if (pl.action === 'replace') {
          const d = pl.target;
          const nd = detailFromSource({ id: d.id, path: d.path, slug: d.slug, created_at: d.created_at, commit_sha: commit }, pl.text, this.pendingImages);
          nd.id = d.id;
          this.recipes.set(d.id, nd);
        } else {
          const id = pl.item.id || crypto.randomUUID();
          const nd = detailFromSource({ id, path: pl.path, slug: pl.path.replace(/\.cook$/, ''), created_at: new Date().toISOString(), commit_sha: commit }, pl.text, this.pendingImages);
          nd.id = id;
          if (pl.title) nd.title = pl.title;
          pl.item.id = id;
          this.recipes.set(id, nd);
        }
      }
      Object.assign(report, { commit, operation_id: key || 'op-' + crypto.randomUUID(), outcome: this.opts.indexPending ? 'saved_index_pending' : 'saved_indexed', changed: plan.length > 0, indexed: !this.opts.indexPending });
      // the shopping part: taken when it is there and may be (stub.opts.importShoppingFail fails it, all or nothing)
      if (report.shopping.status === 'available') {
        const fail = this.opts.importShoppingFail;
        report.shopping = { present: true, status: fail ? 'failed' : 'imported', error: fail ? 'shopping.lists[1].name must be a string' : null,
          report: fail ? null : { tables: { lists: { in_file: 2, inserted: 1, replaced: 1, skipped: 0 }, items: { in_file: 5, inserted: 4, replaced: 0, skipped: 1 } },
            skipped: 1, references_cleared: 0, aisles_merged: 1, aisle_orders_renumbered: 1, default_list_kept: '6d29431f-3147-45d2-a78b-9348f783c1f3', lists_touched: 2 } };
      }
      // the meal plan part likewise (stub.opts.importMealPlanFail fails it)
      if (report.meal_plan.status === 'available') {
        const fail = this.opts.importMealPlanFail;
        report.meal_plan = { present: true, status: fail ? 'failed' : 'imported', error: fail ? 'meal_plan.entries[0].day must be a day (YYYY-MM-DD)' : null,
          report: fail ? null : { entries: { in_file: 4, inserted: 3, replaced: 1, skipped: 0 }, references_cleared: 1, change: 7 } };
      }
      if (req.accounts && up.accounts) report.accounts = { present: true, status: this.opts.importAccountsFail ? 'failed' : 'imported', report: this.opts.importAccountsFail ? null : { accounts: 2, user_preferences: 1 }, error: this.opts.importAccountsFail ? 'a row of the accounts file is not valid; nothing of it was imported' : null };
      if (key) up.applied.set(key, clone(report));
      return { status: 200, body: report };
    }
    return err(404, 'not_found', `stub: no route for ${method} ${p}`);
  }

  /** Replay (`replayed: true`) for a repeated key with the same request; 422 for a different one. */
  idempotent(entry, fn) {
    const key = entry.headers['idempotency-key'];
    // like the server's request hash, `converted_to_weights` counts only when true (false or absent
    // is an ordinary update and hashes as before)
    let hashed = entry.body;
    if (hashed && typeof hashed === 'object' && !Array.isArray(hashed) && 'converted_to_weights' in hashed && hashed.converted_to_weights !== true) {
      hashed = { ...hashed };
      delete hashed.converted_to_weights;
    }
    const fp = JSON.stringify([entry.method, entry.path, hashed, entry.query, entry.headers['if-match'] || null]);
    if (key && this.idem.has(key)) {
      const prev = this.idem.get(key);
      if (prev.fp !== fp) return errFrom('create_key_reused', { message: `idempotency key "${key}" was already used for a different request; use a new key for a new request`, operation_id: key });
      return { status: prev.out.status, body: { ...clone(prev.out.body), replayed: true } };
    }
    const op = key || 'op-' + crypto.randomUUID();
    const out = fn(op);
    if (key && out.status < 300) this.idem.set(key, { fp, out: clone(out) });
    if (out.status < 300) {
      const b = out.body;
      this.operations.set(op, { operation_id: op, status: 'saved', outcome: b.outcome, indexed: b.indexed, op_type: entry.method === 'POST' ? 'create' : entry.method === 'PUT' ? 'update' : 'delete',
        commit: b.commit, committed_at: new Date().toISOString(), path: b.path, id: b.id, revision: b.revision, message: null });
    }
    return out;
  }

  operation(id) {
    const o = this.operations.get(id);
    if (o) return { status: 200, body: typeof o === 'function' ? o() : clone(o) };
    return { status: 200, body: { ...clone(WR.operation_not_saved.body), operation_id: id } };
  }

  /** A MutationResult as the real handlers return it. */
  result(status, { op, d, changed = true, deleted = false, pending = false }) {
    const body = { ...clone(WR.create_saved.body) };
    Object.assign(body, {
      operation_id: op, outcome: pending ? 'saved_index_pending' : 'saved_indexed', indexed: !pending, changed, replayed: false,
      commit: changed ? d.commit_sha : null, path: d.path, id: d.id, revision: deleted ? null : d.blob_sha,
      recipe: pending || deleted ? null : (() => { const o = clone(d); delete o.__previous; o.adapted_from = this.adaptedFromOf(o); o.adapted_from_id = adaptedFromIdOf(o); o.variation = o.adapted_from_id != null; return o; })(), indexable: true, diagnostic: null,
    });
    return { status, body };
  }

  checkRevision(d, entry, op) {
    if (!this.opts.revisions) return null;
    const norm = (r) => (r == null ? null : String(r).trim().replace(/^W\//, '').replace(/"/g, '').toLowerCase() || null);
    const fromBody = norm((entry.body && entry.body.expected_revision) || entry.query.expected_revision);
    const fromHeader = norm(entry.headers['if-match']);
    if (fromBody && fromHeader && fromBody !== fromHeader) return err(400, 'bad_request', 'expected_revision and If-Match disagree; send one of them');
    const expected = fromBody || fromHeader;
    const current = d.stale && d.diagnostic ? d.diagnostic.blob_sha : d.blob_sha;
    const what = entry.method === 'DELETE' ? 'delete' : 'update';
    if (!expected) return errFrom('update_revision_required', { message: WR.update_revision_required.body.error.message.replace(/^update/, what) });
    if (expected !== current) {
      return errFrom('update_revision_mismatch', {
        message: `${d.path} was changed after you loaded it (your revision ${expected}, current ${current}); reload it and apply your edit again`,
        path: d.path, expected_revision: expected, current_revision: current, operation_id: op,
      });
    }
    return null;
  }

  sourceOf(input) {
    if (input.cook) return { source: input.cook.endsWith('\n') ? input.cook : input.cook + '\n', prefixLines: 0 };
    return cook.assembleFromBody(input);
  }

  preview(input) {
    const errors = [];
    let source = '', offset = 0;
    try { ({ source, prefixLines: offset } = this.sourceOf(input)); } catch (e) { errors.push({ line: null, column: null, message: e.message }); }
    if (input.cook) offset = 0;
    for (const l of source ? cook.lint(source) : []) errors.push(l);
    const recipe = cook.parse(source || '');
    const title = input.title || cook.derive(recipe, 'x.cook').title || 'recipe';
    const slug = (input.slug || title).toLowerCase().normalize('NFKD').replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '') || 'recipe';
    const pathName = slug + '.cook';
    const existing = this.resolve(pathName);
    const self = input.id ? this.resolve(input.id) : null;
    const exists = !!existing && existing !== self;
    if (exists) errors.push({ line: null, column: null, message: `${pathName} already exists; pick a different title or slug` });
    const d = cook.derive(recipe, pathName);
    const pics = pictureFields(recipe, this.pendingImages);
    return { status: 200, body: {
      ok: errors.length === 0, source, path: pathName, slug, exists, body_line_offset: offset,
      title: d.title, servings: d.servings, servings_text: d.servings_text, prep_minutes: d.prep_minutes, cook_minutes: d.cook_minutes,
      total_minutes: d.total_minutes, source_name: d.source, author: d.author, tags: d.tags, categories: d.categories,
      sections: recipe.sections, ...cook.views(recipe), ...pics, errors,
      // advisory warnings (docs/RECIPE_WARNINGS.md): always present on the preview
      warnings: source ? cook.warnings(source) : [],
    } };
  }

  /** GET /api/ai/status?task= like src/service.rs `ai_status`: 400 for an unknown task. */
  aiStatusRoute(task) {
    const TASKS = ['draft_text', 'draft_picture', 'ask', 'scale', 'weights', 'picture_gen', 'plan_suggest'];
    if (!TASKS.includes(task)) return err(400, 'bad_request', `unknown task ${JSON.stringify(task)}; use one of ${TASKS.join(', ')}`);
    const model = task === 'picture_gen' ? (this.opts.imageGen ? 'stub-image-model' : null) : 'stub-model';
    return { status: 200, body: { task, model, state: 'unknown', busy: false, samples: 0, typical_secs: null, upper_secs: null, idle_cold_secs: 300, ...(this.aiStatus[task] || {}) } };
  }

  /**
   * POST /api/recipes/draft: validates the request body against the contract (including the
   * video drafts additions `choices`, `pick` and `combine`), then answers.
   */
  async draft(body) {
    const lim = { ...DR.me_drafts, ...(this.opts.drafts || {}) };
    const bad = (m) => err(400, 'bad_request', m);
    if (!body || typeof body !== 'object') return bad('expected a JSON body');
    const extra = ['choices', 'pick', 'combine'];
    const keys = Object.keys(body).filter((k) => !extra.includes(k) && k !== 'copy_image').sort().join(',');
    if ('choices' in body && typeof body.choices !== 'boolean') return bad('choices must be a boolean');
    if ('combine' in body && typeof body.combine !== 'boolean') return bad('combine must be a boolean');
    if ('copy_image' in body && typeof body.copy_image !== 'boolean') return bad('`copy_image` must be true or false');
    if (body.copy_image === true && body.source !== 'variation') return bad('`copy_image` is only for source=variation');
    if (body.source === 'variation') return this.variation(body);
    if (body.source === 'dish') return this.dish(body);
    if ('dish' in body) return bad('`dish` is only for source=dish');
    if (body.combine && body.pick) return bad('combine cannot be used with pick');
    if ('pick' in body) {
      const pk = body.pick;
      if (!pk || typeof pk !== 'object' || typeof pk.title !== 'string' || !pk.title.trim() || pk.title.length > 200) return bad('pick.title must be 1 to 200 characters');
      for (const k of ['start_secs', 'end_secs']) if (pk[k] != null && !(Number.isInteger(pk[k]) && pk[k] >= 0)) return bad(`pick.${k} must be a whole number of seconds`);
      if (pk.url != null && (typeof pk.url !== 'string' || !/^https?:\/\//.test(pk.url))) return bad('pick.url is not a web address');
    }
    if (body.source === 'url') {
      if (keys !== 'source,url' || typeof body.url !== 'string' || !/^https?:\/\//.test(body.url) || body.url.length > 2000) return bad('bad url request');
    } else if (body.source === 'text') {
      // an optional `url` (the link to the original) with text and pictures
      if ((keys !== 'source,text' && keys !== 'source,text,url') || typeof body.text !== 'string' || !body.text.trim()) return bad('bad text request');
      if ('url' in body && (typeof body.url !== 'string' || !/^https?:\/\//.test(body.url) || body.url.length > 2000)) return bad('bad url');
      if (body.text.length > lim.max_text_chars) return err(413, 'payload_too_large', 'text too long');
    } else if (body.source === 'image') {
      if ((keys !== 'images,source' && keys !== 'images,source,url') || !Array.isArray(body.images) || !body.images.length || body.images.length > lim.max_images) return bad('bad image request');
      if ('url' in body && (typeof body.url !== 'string' || !/^https?:\/\//.test(body.url) || body.url.length > 2000)) return bad('bad url');
      for (const im of body.images) {
        if (!im || Object.keys(im).sort().join(',') !== 'data,media_type') return bad('image must have media_type and data');
        if (!['image/jpeg', 'image/png', 'image/webp'].includes(im.media_type)) return bad('unsupported image type ' + im.media_type);
        if (typeof im.data !== 'string' || !/^[A-Za-z0-9+/]+={0,2}$/.test(im.data)) return bad('undecodable base64');
        if (Buffer.from(im.data, 'base64').length > lim.max_image_bytes) return err(413, 'payload_too_large', 'picture too large');
      }
    } else return bad('unknown source');
    if (this.draftDelayMs) await new Promise((r) => setTimeout(r, this.draftDelayMs));
    if (this.draftHold) await this.draftHold;
    this.draftsAnswered++;
    // the link to the original sent with text or pictures becomes the draft's `source`
    const linkOf = (a) => { if (body.source !== 'url' && body.url && a && a.status === 200 && a.body && a.body.draft) a.body.draft.source = body.url; return a; };
    if (body.pick) {
      const queued = this.pickAnswers[body.pick.title];
      if (queued && queued.length) return clone(queued.shift());
      const a = this.keepDraftPictures(body, linkOf(Stub.pickDraft(body.pick)));
      a.body.preview = this.preview(a.body.draft).body;
      return a;
    }
    if (body.choices === true && !body.combine && this.chooseAnswers[body.source]) return clone(this.chooseAnswers[body.source]);
    const a = linkOf(clone(body.combine && this.combineAnswer ? this.combineAnswer : this.draftAnswers[body.source]));
    // `draft.image` (docs/IMAGES.md): a pending picture fetched from the page
    if (a.status === 200 && body.source === 'url' && this.opts.draftImage) {
      const name = typeof this.opts.draftImage === 'string' ? this.opts.draftImage : 'pancakes';
      const repo = [...PIC.REPO.values()].find((x) => x.name === name);
      const hash = 'feed' + crypto.createHash('sha256').update(name).digest('hex').slice(4);
      const p = `images/${hash.slice(0, 2)}/${hash}.jpg`;
      this.pendingImages.set(p, { buf: PIC.fs.readFileSync(repo.file), type: 'image/jpeg', width: repo.width, height: repo.height, thumb: null, thumbBuf: null, thumbType: null });
      a.body.draft.image = p;
    }
    this.keepDraftPictures(body, a);
    if (a.status === 200 && a.body && a.body.draft) a.body.preview = this.preview(a.body.draft).body;
    return a;
  }

  /**
   * `draft.source_images` of a picture draft: the sent pictures kept as pending uploads (the server
   * re-encodes them without location data and makes a thumbnail; the stub keeps the bytes as they
   * came and uses them as their own thumbnail), their paths in the request's order. A picture that
   * cannot be read is left out with a sentence in `warnings`. No key when none was kept;
   * `opts.draftSourceImages: false` leaves it out, as a server before original pictures.
   */
  keepDraftPictures(body, a) {
    if (body.source !== 'image' || this.opts.draftSourceImages === false) return a;
    if (!a || a.status !== 200 || !a.body || !a.body.draft) return a;
    const kept = [];
    (body.images || []).forEach((im, i) => {
      const buf = Buffer.from(im.data, 'base64');
      const k = PIC.sniff(buf);
      if (!k || !k.width || !k.height) {
        a.body.warnings = [...(a.body.warnings || []), `Picture ${i + 1} could not be kept with the recipe.`];
        return;
      }
      const hash = crypto.createHash('sha256').update(buf).digest('hex');
      const ext = PIC.EXT[k.type];
      const p = `images/${hash.slice(0, 2)}/${hash}.${ext}`;
      const thumb = `images/${hash.slice(0, 2)}/${hash}.thumb.${ext}`;
      if (!PIC.REPO.has(p) && !this.pendingImages.has(p)) this.pendingImages.set(p, { buf, type: k.type, width: k.width, height: k.height, thumb, thumbBuf: buf, thumbType: k.type });
      if (!kept.includes(p)) kept.push(p);
    });
    if (kept.length) a.body.draft.source_images = kept;
    return a;
  }

  /**
   * `adapted_from` of a recipe detail (src/service.rs AppService::adapted_from): the recipe the
   * front matter key `adapted_from` names by id, as { path, id, slug, title }, or null when it names
   * no other recipe.
   */
  adaptedFromOf(d) {
    const id = adaptedFromIdOf(d);
    const o = id ? [...this.recipes.values()].find((r) => String(r.id).toLowerCase() === id) : null;
    return o ? { path: o.path, id: o.id, slug: o.slug, title: o.title } : null;
  }

  /**
   * POST /api/recipes/draft with `source: "variation"`: checks the request like the server (recipe
   * and instruction required, the instruction at most 2000 characters and the context 8000, none of
   * the other sources' fields), 404 for an unknown recipe, then answers a draft of a new recipe:
   * the original's title with "(variation)", its labels and steps, no source or author,
   * `adapted_from` = its id, and the warnings the server gives ("Adapted by AI ...", "Changed: ...").
   * `copy_image: true` sets `draft.image` to the original's main picture path (and
   * `image_generated` when that picture is marked made by AI); with no picture of its own the
   * draft has none and the warnings end with "The original has no picture to copy."
   */
  async variation(body) {
    const bad = (m) => err(400, 'bad_request', m);
    for (const k of ['url', 'text', 'images', 'choices', 'pick', 'combine']) if (k in body) return bad(`\`${k}\` cannot be used with source=variation`);
    if ('copy_image' in body && typeof body.copy_image !== 'boolean') return bad('`copy_image` must be true or false');
    const extra = Object.keys(body).filter((k) => !['source', 'recipe', 'instruction', 'context', 'copy_image'].includes(k));
    if (extra.length) return bad('unexpected fields: ' + extra.join(','));
    if (typeof body.recipe !== 'string' || !body.recipe.trim()) return bad('source=variation needs `recipe`: the id, slug or path of the recipe to adapt');
    if (typeof body.instruction !== 'string' || !body.instruction.trim()) return bad('source=variation needs `instruction`: what to change in the recipe');
    if ([...body.instruction.trim()].length > 2000) return bad('the instruction is too long');
    if ('context' in body && (typeof body.context !== 'string' || [...body.context.trim()].length > 8000)) return bad('`context` is too long');
    const d = this.resolve(body.recipe.trim());
    if (!d) return err(404, 'not_found', `recipe ${body.recipe.trim()} not found`);
    if (this.draftDelayMs) await new Promise((r) => setTimeout(r, this.draftDelayMs));
    if (this.draftHold) await this.draftHold;
    this.draftsAnswered++;
    if (this.variationAnswer) return clone(this.variationAnswer);
    // the steps without front matter or `>>` lines, as the model is given them
    const steps = String(d.cook_source || '').replace(/^---\n[\s\S]*?\n---\n/, '').split('\n').filter((l) => !l.trimStart().startsWith('>>')).join('\n').trim() + '\n';
    const draft = {
      title: `${d.title} (variation)`, description: d.description ?? null, author: null, servings: d.servings ?? null, servings_text: null,
      prep_minutes: d.prep_minutes ?? null, cook_minutes: d.cook_minutes ?? null, source: null, tags: d.tags || [], categories: d.categories || [],
      suggested_tags: [], suggested_categories: [], body: steps, adapted_from: d.id,
    };
    const warnings = [`Adapted by AI from "${d.title}"; check the amounts and that the change does what you asked.`, 'Changed: Left out the lemon juice: citrus is a common reflux trigger'];
    const metadata = { adapted_from: d.id };
    if (body.copy_image === true) {
      const ref = d.image && PIC.isPicturePath(d.image.path) ? d.image : null;
      if (ref) {
        draft.image = ref.path;
        if (ref.generated) { draft.image_generated = true; metadata.image_generated = true; }
      } else warnings.push('The original has no picture to copy.');
    }
    return { status: 200, body: {
      kind: 'draft', method: 'ai', model: 'stub-model', warnings, draft,
      preview: this.preview({ ...draft, metadata }).body,
    } };
  }

  /**
   * POST /api/recipes/draft with `source: "dish"` (src/service/draft.rs dish_source): checks the
   * request like the server (a dish {title 1 to 120 characters, description at most 400, servings 1
   * to 100, wishes at most 2000} and none of the other sources' fields), then answers a draft
   * titled like the dish, with its servings (else 4), no source, author or picture, and the
   * server's first warning. `dishAnswer` ({ status, body }) is sent instead when set.
   */
  async dish(body) {
    const bad = (m) => err(400, 'bad_request', m);
    for (const k of ['url', 'text', 'images', 'choices', 'pick', 'combine', 'recipe', 'instruction', 'context', 'copy_image']) if (k in body) return bad(`\`${k}\` cannot be used with source=dish`);
    const extra = Object.keys(body).filter((k) => !['source', 'dish'].includes(k));
    if (extra.length) return bad('unexpected fields: ' + extra.join(','));
    const d = body.dish;
    if (!d || typeof d !== 'object') return bad('source=dish needs `dish`: {title, description, servings, wishes}');
    const unknown = Object.keys(d).filter((k) => !['title', 'description', 'servings', 'wishes'].includes(k));
    if (unknown.length) return bad('dish: unknown field ' + unknown[0]);
    const title = typeof d.title === 'string' ? d.title.replace(/\s+/g, ' ').trim() : '';
    if (!title) return bad('source=dish needs `dish.title`: the name of the dish');
    if ([...title].length > 120) return bad('`dish.title` is too long');
    if (d.description != null && (typeof d.description !== 'string' || [...d.description].length > 400)) return bad('`dish.description` is too long');
    if (d.wishes != null && (typeof d.wishes !== 'string' || [...d.wishes].length > 2000)) return bad('`dish.wishes` is too long');
    if (d.servings != null && !(Number.isInteger(d.servings) && d.servings >= 1 && d.servings <= 100)) return bad('`dish.servings` must be a whole number from 1 to 100');
    if (this.draftDelayMs) await new Promise((r) => setTimeout(r, this.draftDelayMs));
    if (this.draftHold) await this.draftHold;
    this.draftsAnswered++;
    if (this.dishAnswer) return clone(this.dishAnswer);
    const draft = {
      title, description: d.description || null, author: null, servings: d.servings ?? 4, servings_text: null,
      prep_minutes: 10, cook_minutes: 20, source: null, tags: [], categories: [], suggested_tags: [], suggested_categories: [],
      body: `Cook the @${title.toLowerCase().replace(/[^a-z ]/g, '').trim() || 'food'}{1} in a #pan{} for ~{20%minutes}.\n`,
    };
    const warnings = [`Written by AI from the name of a dish, "${title}"; it does not come from a cookbook or a web page. Check the amounts, times and steps before you save.`];
    return { status: 200, body: { kind: 'draft', method: 'ai', model: 'stub-model', warnings, draft, preview: this.preview(draft).body } };
  }

  /** The draft the stub answers for a pick: titled like the pick, with a body naming it. */
  static pickDraft(pick) {
    const t = pick.title.trim();
    return { status: 200, body: {
      kind: 'draft', method: 'ai', model: 'stub-model', warnings: [`Drafted from a video's spoken words and description; check the amounts.`],
      draft: { title: t, description: null, servings: 2, servings_text: null, prep_minutes: null, cook_minutes: 10, source: pick.url || 'https://www.youtube.com/watch?v=dQw4w9WgXcQ', author: null, tags: [], categories: [],
        suggested_tags: ['quick'], suggested_categories: [],
        body: `Cook the @${t.toLowerCase().replace(/[^a-z ]/g, '').trim() || 'food'}{1} in a #pan{} for ~{10%minutes}.\n` },
      preview: null,
    } };
  }

  /**
   * POST /api/images (docs/IMAGES.md): checks the body shape, the declared type
   * against the magic number and the limits, stores the picture in the pending area and answers
   * 201 `{ path, thumb, bytes, width, height, pending: true }`, or 200 with `pending: false` for a
   * picture already in the repository.
   */
  async uploadImage(body) {
    const lim = { ...PIC.IMAGE_LIMITS, ...(this.opts.images || {}) };
    const bad = (m) => err(400, 'bad_request', m);
    if (!body || typeof body !== 'object' || Array.isArray(body)) return bad('expected a JSON body');
    const keys = Object.keys(body).sort().join(',');
    if (keys !== 'data,media_type' && keys !== 'data,media_type,thumb') return bad('unexpected fields: ' + keys);
    const decode = (part, max, what) => {
      if (!part || typeof part !== 'object' || Object.keys(part).sort().join(',') !== 'data,media_type') return { e: bad(what + ' must have media_type and data') };
      if (!lim.types.includes(part.media_type)) return { e: bad('unsupported picture type ' + part.media_type) };
      if (typeof part.data !== 'string' || !/^[A-Za-z0-9+/]+={0,2}$/.test(part.data)) return { e: bad('undecodable base64') };
      const buf = Buffer.from(part.data, 'base64');
      if (buf.length > max) return { e: err(413, 'payload_too_large', `${what} is larger than ${max} bytes`) };
      const k = PIC.sniff(buf);
      if (!k || k.type !== part.media_type) return { e: bad(`${what} is not a ${part.media_type} picture`) };
      return { buf, k };
    };
    const full = decode({ media_type: body.media_type, data: body.data }, lim.max_bytes, 'picture');
    if (full.e) return full.e;
    const th = body.thumb !== undefined ? decode(body.thumb, lim.max_thumb_bytes, 'thumbnail') : null;
    if (th && th.e) return th.e;
    if (this.imageDelayMs) await new Promise((r) => setTimeout(r, this.imageDelayMs));
    if (this.imageHold) await this.imageHold;
    const hash = crypto.createHash('sha256').update(full.buf).digest('hex');
    const p = `images/${hash.slice(0, 2)}/${hash}.${PIC.EXT[body.media_type]}`;
    const repo = PIC.REPO.get(p) || (this.pendingImages.get(p)?.committed ? this.pendingImages.get(p) : null);
    if (repo) return { status: 200, body: { path: p, thumb: repo.thumb, bytes: full.buf.length, width: repo.width, height: repo.height, pending: false } };
    const thumb = th ? `images/${hash.slice(0, 2)}/${hash}.thumb.${PIC.EXT[body.thumb.media_type]}` : null;
    this.pendingImages.set(p, { buf: full.buf, type: body.media_type, width: full.k.width, height: full.k.height, thumb, thumbBuf: th ? th.buf : null, thumbType: th ? body.thumb.media_type : null });
    return { status: 201, body: { path: p, thumb, bytes: full.buf.length, width: full.k.width, height: full.k.height, pending: true } };
  }

  /**
   * POST /api/images/generate (docs/IMAGES.md, "Pictures made by AI"): checks the body (exactly one of
   * `recipe` or `draft`; a draft's fields and types), answers 503 when the feature is off, 404 for an
   * unknown recipe, 422 `no_recipe_text` without a title, then starts a job and answers 202
   * `{ job, state: "running", elapsed_secs: 0 }`. The job (genJobs) waits for holdImageGen(), then
   * stores a fixture picture in the pending area like an upload and ends `done` with the picture
   * (`generated`, `model` and `prompt`), or `failed` with the next `genNext` error. The optional
   * `hint` (text, at most 300 characters after trimming, else 400; blank is none) goes into the
   * prompt like the server's template does. Tests read it from the recorded request.
   * @param {object} body
   * @param {string|null} actor the account that starts it (only it can follow or cancel the job)
   */
  async generateImage(body, actor = null) {
    // like the server: 503 before the body is read when no picture model is set up
    if (!this.opts.imageGen) return err(503, 'unavailable', 'No picture-making AI model is set up on this server');
    const bad = (m) => err(400, 'bad_request', m);
    if (!body || typeof body !== 'object' || Array.isArray(body)) return bad('expected a JSON body');
    const { hint: rawHint, ...rest } = body;
    if (rawHint != null && typeof rawHint !== 'string') return bad('`hint` must be text');
    const hintText = (rawHint || '').trim();
    const HINT_MAX_CHARS = 300;
    if ([...hintText].length > HINT_MAX_CHARS) return bad(`\`hint\` is ${[...hintText].length} characters; the limit is ${HINT_MAX_CHARS} characters`);
    // cleaned like every prompt field (src/imagegen.rs clean_field)
    const hint = hintText.replace(/[\u0000-\u001f\u007f<>{}`]/g, ' ').split(/\s+/).filter(Boolean).join(' ');
    const keys = Object.keys(rest).sort().join(',');
    let title, ings = [];
    if (keys === 'recipe') {
      if (typeof body.recipe !== 'string' || !body.recipe) return bad('`recipe` must be a recipe id, slug or path');
      if (!this.opts.imageGen) return err(503, 'unavailable', 'No picture-making AI model is set up on this server');
      const d = this.resolve(body.recipe);
      if (!d) return err(404, 'not_found', `recipe ${body.recipe} not found`);
      title = d.title; ings = (d.ingredients || []).map((i) => i.name);
    } else if (keys === 'draft') {
      const dr = body.draft;
      if (!dr || typeof dr !== 'object' || Array.isArray(dr)) return bad('`draft` must be an object');
      const extra = Object.keys(dr).filter((k) => !['title', 'description', 'body', 'tags', 'categories'].includes(k));
      if (extra.length) return bad('unknown draft fields: ' + extra.join(', '));
      for (const k of ['title', 'description', 'body']) if (dr[k] !== undefined && typeof dr[k] !== 'string') return bad(`draft.${k} must be text`);
      for (const k of ['tags', 'categories']) if (dr[k] !== undefined && (!Array.isArray(dr[k]) || dr[k].some((x) => typeof x !== 'string'))) return bad(`draft.${k} must be a list of text`);
      if (!this.opts.imageGen) return err(503, 'unavailable', 'No picture-making AI model is set up on this server');
      title = (dr.title || '').trim();
      ings = [...String(dr.body || '').matchAll(/@([^@#~{}\n]+?)\{/g)].map((m) => m[1].trim());
    } else return bad('send exactly one of `recipe` or `draft`');
    if (!title) return err(422, 'no_recipe_text', 'there is too little to describe: the recipe needs at least a title');
    if (this.genNext.length && GEN_SYNC_STATUSES.includes(this.genNext[0].status)) return this.genNext.shift();
    const id = crypto.randomBytes(16).toString('hex');
    const job = { id, owner: actor || 'anonymous', started: Date.now(), state: 'running', picture: null, error: null, cancelled: false };
    let ended;
    job.ended = new Promise((r) => { ended = r; });
    job.end = ended;
    this.genJobs.set(id, job);
    this.genStarted.push(id);
    const hold = this.genHold;
    (async () => {
      if (hold) await hold;
      if (job.cancelled) return ended();
      if (this.genNext.length) {
        const next = this.genNext.shift();
        if (next.status >= 200 && next.status < 300) Object.assign(job, { state: 'done', picture: next.body });
        else {
          const e = (next.body && next.body.error) || {};
          Object.assign(job, { state: 'failed', error: { status: next.status, code: e.code || null, message: e.message || '' } });
        }
      } else Object.assign(job, { state: 'done', picture: this.makeGenPicture(title, ings, hint) });
      job.endedAt = Date.now();
      ended();
    })();
    return { status: 202, body: { job: id, state: 'running', elapsed_secs: 0 } };
  }

  /** The job's state as GET /api/images/generate/{job} answers it. */
  genJobState(job) {
    const out = { job: job.id, state: job.state, elapsed_secs: Math.floor(((job.endedAt || Date.now()) - job.started) / 1000) };
    if (job.state === 'done') out.picture = job.picture;
    if (job.state === 'failed') out.error = job.error;
    return out;
  }

  /**
   * GET /api/images/generate/{job}?wait=N: the state (`Cache-Control: no-store`), after waiting up to
   * N (whole seconds, at most 20; else 400) seconds for the end.
   */
  async pollImageJob(id, actor, wait) {
    const job = this.genJobs.get(id);
    if (!job || job.owner !== (actor || 'anonymous')) return err(404, 'not_found', 'no such picture job');
    if (wait != null && !/^\d+$/.test(wait)) return err(400, 'bad_request', '`wait` must be a whole number of seconds');
    const secs = Math.min(20, this.genMaxWait, Number(wait || 0));
    if (job.state === 'running' && secs > 0) {
      let t;
      await Promise.race([job.ended, new Promise((r) => { t = setTimeout(r, secs * 1000); })]);
      clearTimeout(t);
      if (this.genJobs.get(id) !== job) return err(404, 'not_found', 'no such picture job');
    }
    return { status: 200, body: this.genJobState(job), headers: { 'cache-control': 'no-store' } };
  }

  /** DELETE /api/images/generate/{job}: cancels a running job, forgets a finished one. */
  cancelImageJob(id, actor) {
    const job = this.genJobs.get(id);
    if (!job || job.owner !== (actor || 'anonymous')) return err(404, 'not_found', 'no such picture job');
    job.cancelled = true;
    this.genJobs.delete(id);
    job.end();
    return { status: 204 };
  }

  /** A made picture: a fixture stored in the pending area, with the prompt the server's template writes. */
  makeGenPicture(title, ings, hint) {
    const names = ['pancakes', 'soup', 'salad', 'bread'];
    const name = names[this.genAnswers % names.length];
    this.genAnswers++;
    const repo = [...PIC.REPO.values()].find((x) => x.name === name);
    const hash = crypto.createHash('sha256').update('generated ' + this.genAnswers + ' ' + title).digest('hex');
    const p = `images/${hash.slice(0, 2)}/${hash}.jpg`;
    const thumb = `images/${hash.slice(0, 2)}/${hash}.thumb.jpg`;
    const buf = PIC.fs.readFileSync(repo.file);
    this.pendingImages.set(p, { buf, type: 'image/jpeg', width: repo.width, height: repo.height, thumb, thumbBuf: PIC.fs.readFileSync(repo.thumbFile), thumbType: 'image/jpeg' });
    const wish = hint ? ' ' + hint + (/[.!?]$/.test(hint) ? '' : '.') : '';
    const prompt = `A plate of ${title}${ings.length ? ', made with ' + ings.slice(0, 6).join(', ') : ''}.${wish} Food photography, natural light, no text.`;
    return { path: p, thumb, bytes: buf.length, width: repo.width, height: repo.height, pending: true, generated: true, model: 'stub-image-model', prompt };
  }

  /** 422 image_not_found for a referenced picture that is neither in the repository nor pending. */
  checkPictures(source) {
    for (const p of referencedPictures(source)) {
      if (!PIC.REPO.has(p) && !this.pendingImages.has(p) && p !== PIC.BROKEN) {
        // the server's body (src/service/images.rs): `image` names the picture
        return err(422, 'image_not_found', `picture ${p} is neither in the repository nor uploaded (pending; uploads expire after IMAGES_PENDING_TTL_SECS); upload it with POST /api/images and save again. Nothing was saved`, { image: p });
      }
    }
    return null;
  }

  /** A save that references uploads commits them: they are in the "repository" from then on. */
  commitPictures(source) {
    for (const p of referencedPictures(source)) { const x = this.pendingImages.get(p); if (x) x.committed = true; }
  }

  commit() { return sha('commit' + (++this.commitN)); }

  create(input, op) {
    let source;
    try { ({ source } = this.sourceOf(input)); } catch (e) { return err(400, 'bad_request', e.message); }
    if (source.includes('\0')) return errFrom('create_nul_refused', {});
    if (input.image !== undefined && input.image !== null && typeof input.image !== 'string') return err(400, 'bad_request', '`image` must be a path or null');
    if (input.images !== undefined && (!Array.isArray(input.images) || input.images.some((x) => typeof x !== 'string'))) return err(400, 'bad_request', '`images` must be a list of paths');
    if (input.source_images !== undefined && (!Array.isArray(input.source_images) || input.source_images.some((x) => typeof x !== 'string' || !PIC.isPicturePath(x)))) return err(400, 'bad_request', '`source_images` must be a list of picture paths');
    const missing = this.checkPictures(source);
    if (missing) return missing;
    const recipe = cook.parse(source);
    const title = input.title || cook.derive(recipe, 'x.cook').title;
    const slug = (input.slug || title).toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '') || 'recipe';
    const p = slug + '.cook';
    const taken = this.resolve(p);
    if (taken) {
      return errFrom('create_already_exists', {
        message: `${p} already exists; use a different title or slug, or update that recipe`, path: p, current_revision: taken.blob_sha, operation_id: op,
      });
    }
    const now = new Date().toISOString();
    const d = detailFromSource({ id: crypto.randomUUID(), path: p, slug, commit_sha: null, created_at: now }, source, this.pendingImages);
    d.commit_sha = this.commit();
    this.commitPictures(source);
    this.recipes.set(d.id, d);
    if (this.opts.indexPending) this.hidden.set(d.id, this.opts.pendingPolls);
    return this.result(201, { op, d, pending: this.opts.indexPending });
  }

  update(d, input, entry, op) {
    // `converted_to_weights: true` (the recipe page's "Keep these weights") only names the commit;
    // the server refuses it together with a variation's instruction (src/service/write.rs)
    const weighed = input.converted_to_weights === true;
    if (weighed && typeof input.variation_instruction === 'string' && input.variation_instruction.trim()) {
      return err(400, 'bad_request', 'send `variation_instruction` or `converted_to_weights`, not both');
    }
    const bad = this.checkRevision(d, entry, op);
    if (bad) return bad;
    let source;
    try { ({ source } = this.sourceOf(input)); } catch (e) { return err(400, 'bad_request', e.message); }
    if (source.includes('\0')) return errFrom('create_nul_refused', {});
    if (source === d.cook_source) return this.result(200, { op, d, changed: false });
    const missing = this.checkPictures(source);
    if (missing) return missing;
    const previous = clone(d);
    const nd = detailFromSource({ id: d.id, path: d.path, slug: d.slug, created_at: d.created_at }, source, this.pendingImages);
    nd.commit_sha = this.commit();
    this.commitPictures(source);
    // `variation_instruction` (the instruction of an AI variation that replaces the recipe) only
    // changes the commit subject, cleaned and shortened as src/service/write.rs commit_text does
    const variation = typeof input.variation_instruction === 'string' ? input.variation_instruction.trim() : '';
    this.addVersion(d, nd, variation ? commitText(`Replace recipe with a variation: ${nd.title} (${variation})`)
      : weighed ? commitText(`Convert recipe amounts to weights: ${nd.title}`) : `Update recipe: ${nd.title}`, entry.actor, 'update');
    this.recipes.set(d.id, nd);
    if (this.opts.indexPending) {
      nd.__previous = previous;
      this.hidden.set(d.id, this.opts.pendingPolls);
    }
    return this.result(200, { op, d: nd, pending: this.opts.indexPending });
  }

  /** POST /api/recipes/{id}/notes (src/recipe_note.rs): one `>` line in a final Notes section. */
  addNote(d, body, actor, op) {
    const text = String(body.text == null ? '' : body.text).replace(/\s+/g, ' ').trim();
    if (!text) return err(400, 'bad_request', 'the note is empty; write something to add');
    if (text.length > 500) return err(400, 'bad_request', `the note is ${text.length} characters long; the limit is 500. Shorten it, or edit the recipe for longer text`);
    const date = /^\d{4}-\d{2}-\d{2}$/.test(body.date || '') ? body.date : new Date().toISOString().slice(0, 10);
    const who = actor && actor !== 'api' ? `, ${actor}` : '';
    const old = d.cook_source.replace(/\s+$/, '');
    const sections = cook.parse(d.cook_source).sections || [];
    const last = sections[sections.length - 1];
    const inNotes = !!(last && last.name && last.name.trim().toLowerCase() === 'notes');
    const source = `${old}\n${inNotes ? '' : '\n== Notes ==\n\n'}> ${date}${who}: ${text}\n`;
    const previous = clone(d);
    const nd = detailFromSource({ id: d.id, path: d.path, slug: d.slug, created_at: d.created_at }, source, this.pendingImages);
    nd.commit_sha = this.commit();
    this.recipes.set(d.id, nd);
    if (this.opts.indexPending) {
      nd.__previous = previous;
      this.hidden.set(d.id, this.opts.pendingPolls);
    }
    return this.result(200, { op, d: nd, pending: this.opts.indexPending });
  }

  /**
   * POST /api/remove (src/service/bulk.rs remove_recipes_opts): several recipes in one commit.
   * The preview's token covers the references and the set (path and revision of each recipe, the
   * pictures that go); executing with a token whose set has moved is the real 409
   * `target_set_changed` with `changed`, `appeared` and `disappeared`.
   */
  removeMany(body, entry) {
    const refs = [...new Set((Array.isArray(body.recipes) ? body.recipes : []).map((r) => String(r).trim()).filter(Boolean))].sort();
    if (!refs.length) return err(400, 'bad_request', 'name at least one recipe to remove (`recipes`: ids, slugs or paths)');
    const plan = () => {
      const items = [];
      const going = new Map();
      for (const r of refs) {
        const d = this.resolve(r);
        if (!d) { items.push({ reference: r, status: 'error', path: null, id: null, title: null, error: `recipe ${r} not found` }); continue; }
        items.push({ reference: r, status: 'remove', path: d.path, id: d.id, title: d.title, error: null });
        going.set(d.path, d);
      }
      const stay = [...this.recipes.values()].filter((d) => !going.has(d.path));
      const picsOf = (d) => [d.image && d.image.path, ...(d.images || []).map((i) => i.path), ...(d.source_images || []).map((i) => i.path)].filter(Boolean);
      const kept = new Set(stay.flatMap(picsOf));
      const pictures = [...new Set([...going.values()].flatMap(picsOf))].filter((x) => !kept.has(x)).sort();
      const ids = new Map([...going.values()].map((d) => [d.id, d]));
      const warnings = [];
      for (const d of stay) {
        for (const m of (d.cook_source || '').matchAll(/@\.\/([^{\s]+)\{/g)) {
          const t = going.get(m[1].replace(/\.cook$/, '') + '.cook');
          if (t && !warnings.some((w) => w.path === d.path && w.target_path === t.path && w.kind === 'reference')) warnings.push({ kind: 'reference', path: d.path, title: d.title, target_path: t.path, target_title: t.title });
        }
        const of = ids.get(adaptedFromIdOf(d));
        if (of) warnings.push({ kind: 'variation', path: d.path, title: d.title, target_path: of.path, target_title: of.title });
      }
      const targets = [...[...going.values()].map((d) => ({ path: d.path, id: d.id, revision: d.blob_sha, action: 'remove', occurrences: 1, summary: `remove ${d.title}` })),
        ...pictures.map((x) => ({ path: x, id: null, revision: sha('pic' + x), action: 'remove', occurrences: 1, summary: 'picture no remaining recipe uses' }))].sort((a, b) => a.path.localeCompare(b.path));
      return { targets, detail: { recipes: items, pictures, warnings, pictures_kept_reason: null }, going };
    };
    const head = sha('head' + this.commitN);
    const hash = (targets) => sha(JSON.stringify([refs, targets.map((t) => [t.path, t.revision])])).slice(0, 32);
    if (body.preview) {
      const c = plan();
      const token = `v1.${head}.${hash(c.targets)}`;
      this.removePreviews.set(token, c.targets);
      return { status: 200, body: { preview: true, op_type: 'recipes_remove', commit: head, preview_token: token, targets: c.targets, changed_recipes: c.going.size, definitions_changed: false, detail: c.detail } };
    }
    if (!body.preview_token) return err(428, 'revision_required', 'recipes_remove changes several files: preview it first (send the same request with `preview: true`), check the files it lists, then send it again with the returned `preview_token`; this protects against applying it to recipes you have not seen');
    return this.idempotent(entry, (op) => {
      const before = this.removePreviews.get(body.preview_token);
      if (!before) return err(400, 'bad_request', 'the preview_token does not belong to this request (different operation, parameters or server version); preview this request and send its token');
      const c = plan();
      const old = new Map(before.map((t) => [t.path, t]));
      const now = new Map(c.targets.map((t) => [t.path, t]));
      const changed = before.filter((t) => now.has(t.path) && now.get(t.path).revision !== t.revision).map((t) => ({ path: t.path, id: t.id, expected_revision: t.revision, current_revision: now.get(t.path).revision }));
      const appeared = c.targets.filter((t) => !old.has(t.path)).map((t) => ({ path: t.path, id: t.id, revision: t.revision, summary: t.summary }));
      const disappeared = before.filter((t) => !now.has(t.path)).map((t) => ({ path: t.path, id: t.id, expected_revision: t.revision }));
      if (changed.length || appeared.length || disappeared.length) {
        const n = changed.length + appeared.length + disappeared.length;
        return err(409, 'conflict', `the repository changed since the preview: ${n} file(s) changed, joined or left the set this recipes_remove would change; nothing was applied. Preview again`,
          { reason: 'target_set_changed', operation_id: op, preview_commit: body.preview_token.split('.')[1], current_commit: head, changed, appeared, disappeared });
      }
      for (const d of c.going.values()) this.recipes.delete(d.id);
      const commit = c.going.size ? this.commit() : null;
      return { status: 200, body: { op_type: 'recipes_remove', operation_id: op, commit, outcome: commit ? (this.opts.indexPending ? 'saved_index_pending' : 'saved_indexed') : null,
        changed: !!commit, replayed: false, indexed: !!commit && !this.opts.indexPending, removed: c.going.size, ...c.detail } };
    });
  }

  remove(d, entry, op) {
    const bad = this.checkRevision(d, entry, op);
    if (bad) return bad;
    this.recipes.delete(d.id);
    const commit = this.commit();
    this.deletedList.unshift(this.deletedEntry({ commit, path: d.path, source: d.cook_source, deleted_by: entry.actor && entry.actor !== 'api' ? entry.actor : null, op_type: 'delete', subject: `Delete recipe: ${d.title}` }));
    return this.result(200, { op, d: { ...d, commit_sha: commit }, deleted: true });
  }

  // ---- recently deleted recipes (src/service/deleted.rs, src/service/write/undelete.rs) ----------

  /** One list entry from { commit, path, source, deleted_by?, op_type?, subject?, deleted_at?, gone?, lost? }. */
  deletedEntry(e) {
    const recipe = cook.parse(e.source);
    const d = cook.derive(recipe, e.path);
    const pics = pictureFields(recipe);
    const n = new Set([pics.image && pics.image.path, ...pics.images.map((x) => x.path), ...pics.source_images.map((x) => x.path), ...(cook.views(recipe).steps || []).flatMap((st) => (st.images || []).map((x) => x.path))].filter(Boolean)).size;
    const id = recipe.metadata && UUID_RE.test(String(recipe.metadata.id || '')) ? String(recipe.metadata.id).toLowerCase() : null;
    return {
      commit: e.commit, path: e.path, title: d.title || e.path.replace(/\.cook$/, '').split('/').pop(), id,
      deleted_at: e.deleted_at || new Date().toISOString(), deleted_by: e.deleted_by === undefined ? 'alice' : e.deleted_by, op_type: e.op_type === undefined ? 'delete' : e.op_type,
      subject: e.subject || `Delete recipe: ${d.title}`, tags: d.tags || [], picture_count: n, cursor: `${e.commit}:${e.path}`,
      source: e.source, gone: e.gone || [], lost: e.lost || [],
    };
  }
  /** Seed the list: entries newest first (see deletedEntry); entries of one commit share `commit`. */
  setDeleted(list) { this.deletedList = list.map((e, i) => this.deletedEntry({ commit: e.commit || sha('del' + i), ...e })); }
  deletedRoute(method, p, u, body, entry, actor) {
    const view = (e) => { const o = { ...e }; delete o.source; delete o.gone; delete o.lost; return o; };
    if (method === 'GET' && p === '/api/admin/deleted') {
      const limit = Math.min(200, Math.max(1, Number(u.searchParams.get('limit') || 50)));
      let start = 0;
      const before = u.searchParams.get('before');
      if (before) {
        const i = this.deletedList.findIndex((e) => e.cursor === before);
        if (i < 0) return err(404, 'not_found', `${JSON.stringify(before)} is not in the list of deleted recipes`);
        start = i + 1;
      }
      const page = this.deletedList.slice(start, start + limit);
      const hasMore = this.deletedList.length > start + page.length;
      return { status: 200, body: { recipes: page.map(view), has_more: hasMore, next_before: hasMore ? page[page.length - 1].cursor : null } };
    }
    const find = (c, path) => {
      const want = String(c || '').toLowerCase();
      if (!/^[0-9a-f]{4,64}$/.test(want)) return null;
      return this.deletedList.find((e) => e.commit.startsWith(want) && e.path === path) || null;
    };
    if (method === 'GET' && p === '/api/admin/deleted/preview') {
      const e = find(u.searchParams.get('commit'), u.searchParams.get('path'));
      if (!e) return err(404, 'not_found', `commit ${JSON.stringify(u.searchParams.get('commit'))} did not delete the recipe file ${JSON.stringify(u.searchParams.get('path'))}`);
      const out = detailFromSource({ id: e.id || sha(e.path).slice(0, 32).replace(/(.{8})(.{4})(.{4})(.{4})(.{12})/, '$1-$2-$3-$4-$5'), path: e.path, slug: e.path.replace(/\.cook$/, '').split('/').pop(), created_at: e.deleted_at, commit_sha: sha('parent' + e.commit) }, e.source);
      const gone = new Set([...e.gone, ...e.lost]);
      const mark = (r) => (r ? { ...r, available: !gone.has(r.path) } : r);
      out.image = mark(out.image);
      out.images = (out.images || []).map(mark);
      out.source_images = (out.source_images || []).map(mark);
      for (const st of out.steps || []) st.images = (st.images || []).map(mark);
      out.id_status = 'deleted';
      out.adapted_from = null;
      return { status: 200, body: { ...out, revision: out.blob_sha, deleted: view(e) } };
    }
    if (method === 'POST' && p === '/api/admin/deleted/restore') {
      return this.idempotent(entry, (op) => {
        const b = body || {};
        if (!b.commit) return err(400, 'bad_request', '`commit` is required: the commit that deleted the recipe');
        if (!b.path) return err(400, 'bad_request', '`path` is required: a repository path ending in .cook');
        const e = find(b.commit, b.path);
        if (!e) return err(404, 'not_found', `commit ${JSON.stringify(b.commit)} did not delete the recipe file ${JSON.stringify(b.path)}`);
        const target = b.new_path ? String(b.new_path).replace(/^\/+/, '') : e.path;
        if (!/\.cook$/.test(target) || target.split('/').some((c) => !c || c.startsWith('.'))) return err(400, 'bad_request', '`new_path`: recipe files must end in .cook');
        const taken = this.resolve(target);
        if (taken) {
          return { status: 409, body: { error: { code: 'conflict', reason: 'path_taken', path: target, current_revision: taken.blob_sha, operation_id: op,
            message: `${target} already exists; nothing was restored, ${b.new_path ? 'choose another new_path' : 'send new_path to restore it under another name'}` } } };
        }
        let source = e.source;
        let dropped = [];
        if (e.lost.length) {
          if (!b.drop_missing_pictures) {
            return { status: 422, body: { error: { code: 'missing_pictures', pictures: [...e.lost],
              message: `the deleted recipe references ${e.lost.length} picture(s) that are neither in the repository nor in that commit: ${e.lost.join(', ')}. Nothing was restored; send drop_missing_pictures: true to restore it without them` } } };
          }
          for (const pic of e.lost) source = source.split(` [- image: ${pic} -]`).join('').split(`[- image: ${pic} -]`).join('');
          dropped = [...e.lost];
        }
        const idKept = !!e.id && ![...this.recipes.values()].some((x) => x.id === e.id);
        const id = idKept ? e.id : crypto.randomUUID();
        const nd = detailFromSource({ id, path: target, slug: target.replace(/\.cook$/, '').split('/').pop(), created_at: new Date().toISOString() }, source, this.pendingImages);
        nd.commit_sha = this.commit();
        this.recipes.set(nd.id, nd);
        this.deletedList = this.deletedList.filter((x) => x !== e);
        const r = this.result(200, { op, d: nd });
        return { status: 200, body: { ...r.body, restored_from: e.commit, deleted_path: e.path, id_kept: idKept, restored_pictures: [...e.gone], dropped_pictures: dropped } };
      });
    }
    return err(404, 'not_found', `stub: no route for ${method} ${p}`);
  }

  // ---- history and restore (src/service/history.rs, src/service/write/restore.rs) ---------------

  /** Seed the history of recipe `id`: versions oldest first, each { source, subject?, created_by?,
   *  op_type?, time?, gone?, lost? }. The last one should be the current text. */
  setHistory(id, versions) {
    const d = this.recipes.get(id);
    const list = versions.map((v, i) => ({
      commit: v.commit || sha('hist' + id + i), time: v.time || `2026-11-${String(10 + i).padStart(2, '0')}T12:00:00Z`, subject: v.subject || `Update recipe: ${d.title}`,
      created_by: v.created_by === undefined ? 'alice' : v.created_by, op_type: v.op_type === undefined ? 'update' : v.op_type,
      revision: v.source === d.cook_source ? d.blob_sha : sha(v.source), path: v.path || d.path, source: v.source, gone: v.gone || [], lost: v.lost || [],
    }));
    this.histories.set(id, list.reverse());
  }
  historyOf(d) {
    if (!this.histories.has(d.id)) {
      this.histories.set(d.id, [{ commit: d.commit_sha || sha('c' + d.id), time: d.updated_at || '2026-11-01T10:00:00Z', subject: `Add recipe: ${d.title}`, created_by: null, op_type: null,
        revision: d.blob_sha, path: d.path, source: d.cook_source, gone: [], lost: [] }]);
    }
    return this.histories.get(d.id);
  }
  addVersion(prev, nd, subject, actor, opType) {
    const list = this.historyOf(prev);
    list.unshift({ commit: nd.commit_sha, time: new Date().toISOString(), subject, created_by: actor && actor !== 'api' ? actor : null, op_type: opType,
      revision: nd.blob_sha, path: nd.path, source: nd.cook_source, gone: [], lost: [] });
  }
  findVersion(d, c) {
    const want = String(c || '').toLowerCase();
    if (!/^[0-9a-f]{4,64}$/.test(want)) return null;
    return this.historyOf(d).find((v) => v.commit.startsWith(want)) || null;
  }
  historyList(d, q) {
    const list = this.historyOf(d);
    const limit = Math.min(200, Math.max(1, Number(q.get('limit') || 50)));
    let start = 0;
    if (q.get('before')) {
      const v = this.findVersion(d, q.get('before'));
      if (!v) return err(404, 'not_found', `commit ${JSON.stringify(q.get('before'))} is not in this recipe's history`);
      start = list.indexOf(v) + 1;
    }
    const page = list.slice(start, start + limit);
    return { status: 200, body: {
      recipe: { path: d.path, id: d.id, slug: d.slug, title: d.title },
      versions: page.map((v) => ({ commit: v.commit, time: v.time, subject: v.subject, created_by: v.created_by, op_type: v.op_type, revision: v.revision, path: v.path })),
      has_more: list.length > start + page.length,
    } };
  }
  historyVersion(d, c, diff) {
    const v = this.findVersion(d, c);
    if (!v) return err(404, 'not_found', `commit ${JSON.stringify(c)} is not in this recipe's history`);
    const list = this.historyOf(d);
    if (diff) {
      const older = list[list.indexOf(v) + 1];
      const a = older ? older.source.replace(/\n$/, '').split('\n') : [];
      const b = v.source.replace(/\n$/, '').split('\n');
      const lines = [`--- a/${older ? older.path : 'dev/null'}`, `+++ b/${v.path}`, `@@ -1,${a.length} +1,${b.length} @@`,
        ...a.filter((l) => !b.includes(l)).map((l) => '-' + l), ...b.filter((l) => a.includes(l)).map((l) => ' ' + l), ...b.filter((l) => !a.includes(l)).map((l) => '+' + l)];
      return { status: 200, body: { commit: v.commit, path: v.path, old_path: null, diff: lines.join('\n') + '\n' } };
    }
    const out = detailFromSource({ id: d.id, path: v.path, slug: v.path.replace(/\.cook$/, '').split('/').pop(), created_at: d.created_at, commit_sha: v.commit }, v.source);
    const gone = new Set([...v.gone, ...v.lost]);
    const mark = (r) => (r ? { ...r, available: !gone.has(r.path) } : r);
    out.image = mark(out.image);
    out.images = (out.images || []).map(mark);
    out.source_images = (out.source_images || []).map(mark);
    for (const st of out.steps || []) st.images = (st.images || []).map(mark);
    out.updated_at = v.time;
    out.adapted_from = null;
    // a version is judged by its own front matter (src/service/history.rs)
    out.adapted_from_id = adaptedFromIdOf(out);
    out.variation = out.adapted_from_id != null;
    return { status: 200, body: { ...out, revision: v.revision, version: { commit: v.commit, time: v.time, subject: v.subject, created_by: v.created_by, op_type: v.op_type } } };
  }
  restore(d, body, entry, actor, op) {
    const bad = this.checkRevision(d, entry, op);
    if (bad) return bad;
    const v = this.findVersion(d, body.commit);
    if (!v) return err(404, 'not_found', `commit ${JSON.stringify(body.commit)} is not in this recipe's history`);
    let source = v.source;
    let dropped = [];
    if (v.lost.length) {
      if (!body.drop_missing_pictures) {
        return { status: 422, body: { error: { code: 'missing_pictures', pictures: [...v.lost],
          message: `this version references ${v.lost.length} picture(s) that are neither in the repository nor in that commit: ${v.lost.join(', ')}. Nothing was restored; send drop_missing_pictures: true to restore it without them` } } };
      }
      for (const p of v.lost) {
        source = source.split(` [- image: ${p} -]`).join('').split(`[- image: ${p} -]`).join('');
        source = source.split('\n').filter((l) => !new RegExp('^\\s*(>>\\s*)?(image:|-)\\s*' + p.replace(/[.]/g, '\\.') + '\\s*$').test(l)).join('\n');
      }
      dropped = [...v.lost];
    }
    const extra = { restored_from: v.commit, restored_pictures: [], dropped_pictures: [] };
    if (source === d.cook_source) {
      const r = this.result(200, { op, d, changed: false });
      return { status: 200, body: { ...r.body, unchanged: true, ...extra } };
    }
    const nd = detailFromSource({ id: d.id, path: d.path, slug: d.slug, created_at: d.created_at }, source, this.pendingImages);
    nd.commit_sha = this.commit();
    const day = v.time.slice(0, 10);
    this.addVersion(d, nd, `Restore recipe: ${nd.title} (version from ${day})`, actor, 'restore');
    this.recipes.set(d.id, nd);
    const r = this.result(200, { op, d: nd });
    return { status: 200, body: { ...r.body, unchanged: false, ...extra, restored_pictures: [...v.gone], dropped_pictures: dropped } };
  }

  scale(ref, req, actor) {
    const d = this.resolve(ref);
    if (!d) return err(404, 'not_found', `recipe ${ref} not found`);
    const ings = d.ingredients;
    // exactly one target, like scale::resolve_target: factor, servings or an ingredient
    const ingForm = !!String(req.ingredient || '').trim() || req.occurrence != null || !!String(req.quantity || '').trim() || !!String(req.unit || '').trim();
    const given = [req.factor != null && '`factor`', req.servings != null && '`servings`', ingForm && 'an ingredient (`ingredient`/`occurrence` with `quantity`)'].filter(Boolean);
    const wmode = req.weights || 'off';
    if (!WEIGHT_MODES.includes(wmode)) return err(422, 'bad_request', `unknown variant ${JSON.stringify(wmode)}, expected one of off, dry, all`);
    if (req.lookup === true && wmode === 'off') return err(400, 'bad_request', '`lookup` works only with `weights` dry or all');
    // weights alone: the recipe as it is (scale::resolve_target)
    if (!given.length && wmode !== 'off') req = { ...req, factor: 1 };
    else if (!given.length) return err(400, 'bad_request', 'say what to scale to: send `factor`, `servings`, or an ingredient (`ingredient` or `occurrence`) with `quantity`');
    if (given.length > 1) return err(400, 'bad_request', `send exactly one scale target, not ${given.join(' and ')}`);
    const range = (f, what) => (!(f > 0) || !Number.isFinite(f) ? `${what} must be a positive number`
      : f < 0.05 || f > 20 ? `${what} gives a factor of ${+f.toFixed(3)}; it must be between 0.05 and 20` : null);
    const servings = Number(d.servings) > 0 ? Number(d.servings) : null;
    let factor, anchor = null, target;
    if (req.factor != null) {
      factor = Number(req.factor);
      const bad = range(factor, 'the factor');
      if (bad) return err(400, 'bad_request', bad);
      target = { kind: 'factor', factor, servings: null, original_servings: null, occurrence: null, have: null, have_unit: null };
    } else if (req.servings != null) {
      const want = Number(req.servings);
      if (!(want > 0)) return err(400, 'bad_request', '`servings` must be a positive number');
      if (!servings) return err(400, 'bad_request', 'this recipe has no numeric servings, so it cannot be scaled to a number of servings; scale by `factor` or by an ingredient');
      factor = want / servings;
      const bad = range(factor, `${want} servings instead of ${servings}`);
      if (bad) return err(400, 'bad_request', bad);
      target = { kind: 'servings', factor, servings: want, original_servings: servings, occurrence: null, have: null, have_unit: null };
    } else {
      if (req.occurrence != null) anchor = ings[req.occurrence];
      else {
        const c = ings.filter((i) => i.name.toLowerCase() === String(req.ingredient || '').toLowerCase() && i.quantity);
        if (c.length > 1) return { status: 400, body: clone(DUMP.scale_ambiguous_error) };
        anchor = c[0];
      }
      if (!anchor || anchor.quantity_value == null) return err(400, 'bad_request', 'choose the anchor with `ingredient` (name) or `occurrence`');
      const have = parseFloat(String(req.quantity));
      if (!(have > 0)) return err(400, 'bad_request', `cannot parse quantity ${JSON.stringify(req.quantity)}`);
      factor = have / anchor.quantity_value;
      target = { kind: 'ingredient', factor, servings: null, original_servings: null, occurrence: anchor.index, have: req.quantity, have_unit: anchor.unit };
    }
    // the cook's notes (scale::apply_constraints, simplified): "<number> [unit] [of] <name>" for a
    // name used once with a number; the unit must be the occurrence's unit or none
    const notes = String(req.constraints || '').trim();
    const applied = [];
    if (notes) {
      if (req.mode !== 'ai') return err(400, 'bad_request', '`constraints` work only with mode ai');
      if ([...notes].length > 500) return err(400, 'bad_request', '`constraints` may have at most 500 characters');
      for (const i of ings) {
        if (i.fixed || i.quantity_value == null || ings.filter((j) => j.name.toLowerCase() === i.name.toLowerCase()).length > 1) continue;
        const esc = i.name.toLowerCase().replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
        const m = notes.toLowerCase().match(new RegExp(`(\\d+(?:\\.\\d+)?)\\s*(?:([a-z]+)\\s+)?(?:of\\s+)?${esc}s?\\b`));
        if (!m || (m[2] && m[2] !== String(i.unit || '').toLowerCase())) continue;
        applied.push({ index: i.index, name: i.name, have: Number(m[1]), have_unit: i.unit || null, factor: Number(m[1]) / i.quantity_value, limiting: false });
      }
      const eff = Math.min(factor, ...applied.map((h) => h.factor));
      for (const h of applied) h.limiting = eff < factor && h.factor === eff;
      factor = eff;
    }
    const ai = req.mode === 'ai';
    const rows = ings.map((i, n) => {
      const fixed = i.fixed;
      const scalable = !fixed && i.quantity_value != null;
      let f = scalable ? factor : 1;
      let source = fixed ? 'fixed' : !scalable ? 'unscaled' : ai ? (n === 0 ? 'model' : n === 1 ? 'fallback' : 'rule') : 'linear';
      if (ai && scalable && source !== 'model') f = 1 + (factor - 1) * 0.75;
      const q = scalable ? String(+(i.quantity_value * f).toFixed(2)) : i.quantity;
      return { index: i.index, name: i.name, original_quantity: i.quantity, original_unit: i.unit, scaled_quantity: q, scaled_unit: i.unit,
        fixed, factor: f, source, heuristic: source === 'rule' || source === 'fallback', fallback: source === 'fallback', note: source === 'fallback' ? 'model value out of bounds' : null, weight: null, originalNote: i.note || null };
    });
    if (req.small_amounts === true && wmode === 'off') return err(400, 'bad_request', '`small_amounts` works only with `weights` dry or all');
    const weights = wmode === 'off' ? null : this.weigh(rows, wmode, req.lookup === true, req.small_amounts === true);
    // the stub model's advice (AI mode): a note on step 1, a practical amount for the first scalable
    // row, and a yield wording when the recipe's yield is worded
    const yieldWords = String(d.servings_text || '').trim();
    const advice = ai ? {
      step_notes: { 1: 'Use a larger bowl for the bigger batch.' },
      practical: Object.fromEntries(rows.filter((r) => r.source === 'model').slice(0, 1).map((r) => [String(r.index), `about ${Math.round(Number(r.scaled_quantity))} ${r.scaled_unit || ''}, weighed`.trim()])),
      yield_text: yieldWords && !/^\d+$/.test(yieldWords) ? `about ${Math.round(servings * factor)} ${yieldWords.replace(/^[\d\s.\-–]+/, '')}` : null,
    } : { step_notes: {}, practical: {}, yield_text: null };
    const sections = clone(d.sections);
    for (const s of sections) for (const it of s.items) for (const seg of it.segments || []) if (seg.type === 'ingredient') {
      const row = rows[seg.index]; seg.quantity = row.scaled_quantity;
      if (row.weight && row.weight.from_quantity != null) { seg.unit = row.scaled_unit; if (row.newNote) seg.note = row.newNote; }
    }
    // like cooklang::write, the result carries the metadata as YAML front matter, so drop `>>` header lines
    const body = cook.splitFrontMatter(d.cook_source).body.replace(/^(?:\s*>>.*\n|\s*\n)*/, '');
    const scaledBody = (() => {
      let k = 0;
      return body.replace(/@([&?+\-]*[^@#~{}\n]*?)\{([^}%]*)(%[^}]*)?\}(\([^)\n]*\))?/g, (all, name, q, unit, note) => {
        const row = rows[k++];
        if (!row) return all;
        // a converted amount: the new unit, and an estimate keeps the replaced volume in the note
        const converted = row.weight && row.weight.from_quantity != null;
        const u = converted ? `%${row.scaled_unit}` : unit || '';
        const n = converted && row.newNote ? `(${row.newNote})` : note || '';
        return `@${name}{${row.scaled_quantity ?? q}${u}}${n}`;
      });
    })();
    // `cook_as_written` (src/density.rs `cook_as_written`): with weights and no target, the stored
    // file with only the tokens of the changed rows rewritten in place; null otherwise, or when the
    // tokens of the file cannot be matched to the rows
    const cookAsWritten = !given.length && wmode !== 'off' ? this.asWritten(d.cook_source, rows) : null;
    for (const row of rows) { delete row.newNote; delete row.originalNote; }
    return { status: 200, body: {
      mode: ai ? 'ai' : 'linear', factor, target, anchor: anchor ? anchor.name : null, anchor_occurrence: anchor ? anchor.index : null,
      anchor_quantity: anchor ? anchor.quantity : null, anchor_unit: anchor ? anchor.unit : null,
      have: anchor ? req.quantity : null, have_unit: anchor ? anchor.unit : null,
      servings, scaled_servings: servings ? Math.round(servings * factor * 100) / 100 : null, effective_factor: factor, constraints_applied: applied,
      ...advice, ingredients: rows, sections, steps: [], cook: `---\ntitle: ${d.title}\n---\n\n${scaledBody.replace(/^\n+/, '')}`,
      notes: {}, fallbacks: rows.filter((r) => r.fallback).map((r) => r.name), fallback_occurrences: rows.filter((r) => r.fallback).map((r) => r.index),
      disclaimer: ai ? DUMP.scale_rules_bread_base.disclaimer : null, title: d.title, weights, cook_as_written: cookAsWritten,
    } };
  }

  /**
   * The stored file with only the ingredient tokens of the rows whose amount weight conversion
   * changed rewritten: everything before `{` as written, the new amount and unit, and for an
   * estimate the note `(<amount as written>, <note it had>)`. Every other byte stays. Null when the
   * rows are not the file's amounts (a factor other than 1) or the tokens do not match the rows.
   */
  asWritten(src, rows) {
    if (rows.some((r) => r.factor !== 1)) return null;
    const { bodyStart } = cook.splitFrontMatter(src);
    const re = /@([&?+\-]*[^@#~{}\n]*?)\{([^}]*)\}(\([^)\n]*\))?/g;
    re.lastIndex = bodyStart;
    const toks = [];
    for (let m; (m = re.exec(src));) {
      // tokens on `>>` lines, notes and `--` comments are not ingredients
      const lineStart = src.lastIndexOf('\n', m.index) + 1;
      const line = src.slice(lineStart, m.index);
      if (/^\s*>/.test(line) || line.includes('--')) continue;
      toks.push(m);
    }
    if (toks.length !== rows.length) return null;
    let out = '', at = 0;
    rows.forEach((row, k) => {
      const m = toks[k];
      if (!row.weight || row.weight.from_quantity == null) return;
      const head = m[0].slice(0, m[0].indexOf('{'));
      const written = [row.original_quantity, row.original_unit].filter((x) => x != null && x !== '').join(' ').replace(/[()]/g, '').trim();
      const had = (row.originalNote || '').trim();
      const note = row.weight.estimate ? `(${had && had !== written ? `${written}, ${had}` : written})` : m[3] || '';
      out += src.slice(at, m.index) + `${head}{${row.scaled_quantity}%${row.scaled_unit}}${note}`;
      at = m.index + m[0].length;
    });
    return out + src.slice(at);
  }

  /**
   * Weight conversion of the scaled rows like src/density.rs `apply_weights` (with a small table):
   * sets each row's `weight`, `scaled_quantity`/`scaled_unit` of converted rows and `newNote` (the
   * note the Cooklang text gets), and answers the summary. A lookup asks the stub model
   * (`densityAnswers`) about the unknown names and keeps its answers in `densityCache`. `small`:
   * `small_amounts` (below a tablespoon too, not a pinch or a dash; grams to two significant
   * figures below 10).
   */
  weigh(rows, mode, lookup, small = false) {
    const key = (n) => String(n).toLowerCase().trim().replace(/s$/, '');
    const known = (name) => {
      const t = DENSITY_TABLE[key(name)];
      if (t) return { density: t[0] / CUP_ML, liquid: t[1], source: 'table', entry: t[2] };
      const c = this.densityCache.get(key(name));
      if (!c) return null;
      if (c.not_weighed) return { notWeighed: true };
      if (c.same_as) { const e = Object.values(DENSITY_TABLE).find((x) => x[2] === c.same_as); return e ? { density: e[0] / CUP_ML, liquid: e[1], source: 'cache', entry: e[2] } : null; }
      return { density: c.density, liquid: c.liquid, source: 'cache', entry: null };
    };
    const needs = (row) => {
      if (row.fixed) return false;
      const a = amountOf(row.scaled_quantity);
      const u = unitOf(row.scaled_unit);
      return !!a && !!u && u[0] === 'volume' && bigEnough(a.lo * u[1], row.scaled_unit, small);
    };
    let lookedUp = 0;
    if (lookup) {
      const names = [...new Set(rows.filter((r) => needs(r) && !known(r.name)).map((r) => r.name))].slice(0, 24);
      if (names.length) {
        this.lookups.push(names);
        lookedUp = names.length;
        for (const n of names) {
          const a = this.densityAnswers[n];
          const ok = a && ((a.same_as && Object.values(DENSITY_TABLE).some((x) => x[2] === a.same_as)) || a.not_weighed === true
            || (Number.isFinite(a.density) && a.density >= 0.1 && a.density <= 1.6 && typeof a.liquid === 'boolean'));
          if (ok) this.densityCache.set(key(n), a);
        }
      }
    }
    const round = (x) => (small && x < 10 ? roundSmall(x) : x < 50 ? Math.round(x) : Math.round(x / 5) * 5);
    const num = (x) => (x >= 10 ? String(Math.round(x)) : x.toFixed(3).replace(/0+$/, '').replace(/\.$/, ''));
    const text = (a) => (a.sep != null ? `${num(a.lo)}${a.sep}${num(a.hi)}` : num(a.lo));
    // like src/density.rs `shown`: from 1000 g or ml in kg or l, to two decimals without trailing zeros
    const big = (x) => (x / 1000).toFixed(2).replace(/0+$/, '').replace(/\.$/, '');
    const shown = (a, small, large) => (a.lo < 1000 ? [text(a), small]
      : [a.sep != null ? `${big(a.lo)}${a.sep}${big(a.hi)}` : big(a.lo), large]);
    let converted = 0, estimated = 0;
    const unknown = [];
    for (const row of rows) {
      const w = { source: null, estimate: false, density: null, entry: null, reason: null, from_quantity: null, from_unit: null };
      row.weight = w;
      const a = row.fixed ? null : amountOf(row.scaled_quantity);
      const u = unitOf(row.scaled_unit);
      const change = (q, unit, note) => {
        w.from_quantity = row.scaled_quantity; w.from_unit = row.scaled_unit;
        if (note) row.newNote = [`${row.scaled_quantity} ${row.scaled_unit}`.replace(/[()]/g, ''), (this.noteOf(row) || '').trim()].filter(Boolean).join(', ');
        row.scaled_quantity = q; row.scaled_unit = unit;
      };
      if (row.fixed) { w.reason = 'fixed'; continue; }
      if (!a) { w.reason = 'no_quantity'; continue; }
      if (!u) { w.reason = row.scaled_unit ? 'unknown_unit' : 'count'; continue; }
      if (u[0] === 'count') { w.reason = 'count'; continue; }
      if (u[0] === 'mass') {
        if (u[1] === 1) { w.reason = 'grams'; continue; }
        const g = mapAmount(a, (v) => (small && v * u[1] < 10 ? roundSmall(v * u[1]) : Math.round(v * u[1])));
        if (g.lo <= 0 || (!small && g.lo < 1)) { w.reason = 'small_amount'; continue; }
        // kilograms from 1 kg are already what is shown
        if (u[1] === 1000 && g.lo >= 1000) { w.reason = 'grams'; continue; }
        w.source = 'exact'; converted++;
        change(...shown(g, 'g', 'kg'), false);
        continue;
      }
      const ml = mapAmount(a, (v) => v * u[1]);
      if (!bigEnough(ml.lo, row.scaled_unit, small)) { w.reason = 'small_amount'; continue; }
      // like src/density.rs BRANDS: plain kosher salt stays as written, weighed in each brand
      if (key(row.name) === 'kosher salt') {
        w.reason = 'depends_on_brand'; w.estimate = true;
        w.by_brand = [['Diamond Crystal', 135], ['Morton', 230]].map(([brand, perCup]) => {
          const [quantity, unit] = shown(mapAmount(ml, (v) => round(v * perCup / CUP_ML)), 'g', 'kg');
          return { brand, quantity, unit };
        });
        continue;
      }
      const k = known(row.name);
      if (!k) { w.reason = 'unknown_ingredient'; if (!unknown.includes(row.name)) unknown.push(row.name); continue; }
      if (k.notWeighed) { w.reason = 'not_weighed'; continue; }
      if (k.liquid && mode === 'dry') {
        w.reason = 'liquid_kept'; w.entry = k.entry;
        if (u[1] !== 1 && u[1] !== 1000 && ml.lo >= TBSP_ML * 0.9999) change(...shown(mapAmount(ml, (v) => Math.round(v / 5) * 5), 'ml', 'l'), false);
        continue;
      }
      Object.assign(w, { source: k.source, estimate: true, density: Math.round(k.density * 1000) / 1000, entry: k.entry });
      converted++; estimated++;
      change(...shown(mapAmount(ml, (v) => round(v * k.density)), 'g', 'kg'), true);
    }
    return {
      mode, small_amounts: small, converted, estimated, unknown, lookup_count: Math.min(unknown.length, 24), looked_up: lookedUp,
      model: lookedUp ? 'stub-model' : null, disclaimer: estimated ? WEIGHT_DISCLAIMER : null,
    };
  }

  /** The note of a row's ingredient in the recipe (for the merged note of a converted amount). */
  noteOf(row) {
    return row.originalNote || null;
  }
}

// ----- weight conversion (src/density.rs), a few entries of the real table ---------------------
const WEIGHT_MODES = ['off', 'dry', 'all'];
const CUP_ML = 236.588;
const TBSP_ML = 14.7868;
const WEIGHT_DISCLAIMER = 'Weights converted from cups and spoons are estimates: the weight of a cup depends on how it is filled (flour ranges from about 120 to 150 g per cup). Exact conversions (oz, lb, kg) are not estimates.';
/** name (singular, lower case) -> [grams per US cup, liquid, table key] */
const DENSITY_TABLE = {
  flour: [125, false, 'all-purpose flour'], 'all-purpose flour': [125, false, 'all-purpose flour'],
  sugar: [200, false, 'granulated sugar'], 'brown sugar': [213, false, 'brown sugar'], butter: [227, false, 'butter'],
  'rolled oat': [90, false, 'rolled oats'], oat: [90, false, 'rolled oats'], salt: [288, false, 'table salt'],
  'cocoa powder': [85, false, 'cocoa powder'], milk: [245, true, 'milk'], water: [236.6, true, 'water'],
  'olive oil': [216, true, 'olive oil'], oil: [218, true, 'vegetable oil'], honey: [340, false, 'honey'],
};
/** unit -> [dimension, factor] like scale.rs `unit_info`; null for a unit it does not know. */
function unitOf(unit) {
  // like unit_info: a capital T is a tablespoon and a small t a teaspoon, before the case is dropped
  // abbreviation points are not part of the unit ("c.", "fl. oz.")
  const w = String(unit || '').replace(/\./g, ' ').trim().replace(/\s+/g, ' ');
  if (w === 'T' || w === 'Ts') return ['volume', 14.7868];
  if (w === 't' || w === 'ts') return ['volume', 4.92892];
  const u = w.toLowerCase().replace(/s$/, '');
  const T = {
    '': ['count', 1], g: ['mass', 1], gram: ['mass', 1], kg: ['mass', 1000], mg: ['mass', 0.001], oz: ['mass', 28.3495], ounce: ['mass', 28.3495],
    lb: ['mass', 453.592], pound: ['mass', 453.592], ml: ['volume', 1], l: ['volume', 1000], tsp: ['volume', 4.92892], teaspoon: ['volume', 4.92892],
    tbsp: ['volume', 14.7868], tablespoon: ['volume', 14.7868], cup: ['volume', 236.588], c: ['volume', 236.588], clove: ['count', 1], pinch: ['volume', 0.3],
  };
  return T[u] || null;
}
/** A quantity as { lo } or a range { lo, sep, hi }; null for none, a fixed one or no number. */
function amountOf(q) {
  const t = String(q ?? '').trim();
  if (!t || t.startsWith('=')) return null;
  const num = (x) => { const m = x.trim().match(/^(\d+)\s+(\d+)\/(\d+)$/); if (m) return +m[1] + m[2] / m[3]; const f = x.trim().match(/^(\d+)\/(\d+)$/); if (f) return f[1] / f[2]; return /^\d+([.,]\d+)?$/.test(x.trim()) ? Number(x.trim().replace(',', '.')) : NaN; };
  const one = num(t);
  if (one > 0) return { lo: one };
  const m = t.match(/^(.+?)(\s*[-–—]\s*)(.+)$/);
  if (m && num(m[1]) > 0 && num(m[3]) > 0) return { lo: num(m[1]), sep: m[2], hi: num(m[3]) };
  return null;
}
/**
 * `weighable` of a recipe detail, like the server: true when some ingredient as written is not
 * fixed, has an amount that can be read and is a mass in another unit than grams (at least 1 g) or
 * a volume of at least one tablespoon whose name is not a recipe reference. No table is consulted.
 */
function weighableOf(ingredients, small = false) {
  return (ingredients || []).some((i) => {
    if (i.fixed) return false;
    const a = amountOf(i.quantity);
    const u = unitOf(i.unit);
    if (!a || !u) return false;
    if (u[0] === 'mass') { const g = small && a.lo * u[1] < 10 ? roundSmall(a.lo * u[1]) : Math.round(a.lo * u[1]); return u[1] !== 1 && g > 0 && (small || g >= 1) && !(u[1] === 1000 && g >= 1000); }
    if (u[0] === 'volume') return bigEnough(a.lo * u[1], i.unit, small) && !/^\.\.?\//.test(String(i.name || ''));
    return false;
  });
}
/** Like src/density.rs `big_enough`: a tablespoon, or with `small` anything but a pinch or a dash. */
function bigEnough(ml, unit, small) {
  if (!small) return ml >= TBSP_ML * 0.9999;
  return ml > 0 && !/^(pinch|pinchs|pinches|dash|dashs|dashes)$/.test(String(unit || '').trim().toLowerCase());
}
/** Like src/density.rs `round_small`: two significant figures below 10. */
function roundSmall(x) {
  if (!(x > 0) || x >= 10) return x < 50 ? Math.round(x) : Math.round(x / 5) * 5;
  const p = 10 ** (1 - Math.floor(Math.log10(x)));
  return Math.round(x * p) / p;
}
function mapAmount(a, f) { return a.sep != null ? { lo: f(a.lo), sep: a.sep, hi: f(a.hi) } : { lo: f(a.lo) }; }

SHOP.install(Stub);
PLAN.install(Stub);
DEST.install(Stub);

module.exports = { SETUP_CODE: SETUP.SETUP_CODE, Stub, DUMP, WR, DR, detailFromSource, CSP, PIC, refOf };
