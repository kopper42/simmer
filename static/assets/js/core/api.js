// HTTP API access and the server's write contract. The rules: every write carries X-CSRF-Token; errors are read
// from {"error": {"code", "message"}}; WriteContract holds everything the UI knows about
// revisions, idempotency keys and outcomes (src/service/write.rs, docs/MCP.md "Write contract").

import * as state from './state.js';
import * as offline from './offline.js';

/** The header (and its value) every state-changing request carries: see api(). */
export const WRITE_HEADER = 'x-requested-with';
export const WRITE_HEADER_VALUE = 'simmer-ui';

/** The error of a request the caller gave up on (AbortController): not a failure to report. */
function cancelled() { const err = new Error('Cancelled.'); err.status = 0; err.aborted = true; return err; }

/** The error of a request that got no answer; also sets the connection state. */
function unreachable() {
  state.setConnection(navigator.onLine === false ? 'offline' : 'unreachable');
  const err = new Error('The server could not be reached (network error).');
  err.status = 0;
  return err;
}

/**
 * One exchange with the server: `{ ok, status, statusText, text, retryAfter }`, or a rejection
 * with the cancelled or unreachable error. The connection state and the setup mode are noted here,
 * once per request, however many callers share it.
 */
async function exchange(path, init) {
  let r;
  try {
    r = await fetch(path, { ...init, credentials: 'same-origin' });
  } catch (e) {
    if (e && e.name === 'AbortError') throw cancelled();
    throw unreachable();
  }
  state.setConnection('ok');
  let text;
  try { text = await r.text(); } catch (e) {
    if (e && e.name === 'AbortError') throw cancelled();
    throw unreachable();
  }
  const ra = (r.headers.get('retry-after') || '').trim();
  const raw = { ok: r.ok, status: r.status, statusText: r.statusText, text, retryAfter: /^\d+$/.test(ra) ? Number(ra) : null };
  // a server that is not set up yet answers every route but the setup API like this
  // (docs/SETUP_API.md section 2); main.js then shows the setup screen
  if (r.status === 503 && /setup_required/.test(text)) {
    try { if (JSON.parse(text)?.error?.code === 'setup_required') state.setSetupRequired(); } catch { /* not JSON */ }
  }
  return raw;
}

/** What one caller gets from an exchange: its own parsed body, or its own Error (see api()). */
function result(raw, opts) {
  let data = null;
  try { data = raw.text ? JSON.parse(raw.text) : null; } catch { /* not JSON */ }
  if (!raw.ok) {
    const err = new Error(data?.error?.message || raw.statusText || ('HTTP ' + raw.status));
    err.status = raw.status;
    err.code = data?.error?.code || null;
    err.data = data;
    // seconds to wait before asking again (429/503), or null
    err.retryAfter = raw.retryAfter;
    throw err;
  }
  if (opts.withText) return { data, text: raw.text };
  return opts.full ? { status: raw.status, data } : data;
}

// ---- shared GETs ----------------------------------------------------------------------------
// Identical GETs that run at the same time are sent once (the tag and category lists asked for by
// main.js and by Home on boot, /api/me asked for by the theme and by a page after a login). Each
// caller gets its own copy of the body or the error. A caller's AbortSignal cancels it for that
// caller only; the request itself is aborted when the last caller has gone. The map is keyed by
// the auth generation (core/state.js), so a request started for one account is never joined by a
// caller of another, and it is emptied when the generation changes. Only answers that are still
// on their way are shared: anything asked again afterwards goes to the server, where the browser's
// HTTP cache revalidates it (the index endpoints answer 304 with their weak ETags, docs/MCP.md
// "Conditional requests"). The one exception is GET /api/version, kept for the page's lifetime.

/** Paths whose answer is kept after it arrived, for the page's lifetime (per auth generation). */
const KEEP = new Set(['/api/version']);
const inflight = new Map();   // key -> { key, controller, callers, settled, promise }
const kept = new Map();       // key -> raw answer
let mapsGen = null;

function sharedGet(path, opts) {
  const gen = state.authGeneration();
  if (gen !== mapsGen) { inflight.clear(); kept.clear(); mapsGen = gen; }
  const key = gen + ' ' + path;
  const signal = opts.signal;
  if (signal && signal.aborted) return Promise.reject(cancelled());
  const keep = kept.get(key);
  if (keep) return Promise.resolve().then(() => result(keep, opts));
  let e = inflight.get(key);
  if (!e) {
    const controller = new AbortController();
    e = { key, controller, callers: 0, settled: false, promise: exchange(path, { method: 'GET', headers: {}, signal: controller.signal }) };
    const entry = e;
    const done = () => { entry.settled = true; if (inflight.get(key) === entry) inflight.delete(key); };
    const since = readGen;
    entry.promise.then((raw) => {
      done();
      if (raw.ok && KEEP.has(path) && state.authGeneration() === gen && mapsGen === gen) kept.set(key, raw);
      if (raw.ok) noteRead(path, raw.text, since);
    }, done);
    inflight.set(key, e);
  }
  const entry = e;
  entry.callers += 1;
  return new Promise((resolve, reject) => {
    let over = false;
    const onAbort = () => {
      if (over) return;
      over = true;
      entry.callers -= 1;
      // the last caller gone: nobody waits for the answer any more
      if (entry.callers === 0 && !entry.settled) {
        if (inflight.get(key) === entry) inflight.delete(key);
        entry.controller.abort();
      }
      reject(cancelled());
    };
    if (signal) signal.addEventListener('abort', onAbort, { once: true });
    entry.promise.then((raw) => {
      if (over) return;
      over = true;
      entry.callers -= 1;
      if (signal) signal.removeEventListener('abort', onAbort);
      try { resolve(result(raw, opts)); } catch (err) { reject(err); }
    }, (err) => {
      if (over) return;
      over = true;
      entry.callers -= 1;
      if (signal) signal.removeEventListener('abort', onAbort);
      // each caller gets its own Error
      reject(err && err.aborted ? cancelled() : Object.assign(new Error(err && err.message), { status: 0 }));
    });
  });
}

/**
 * Call the API. A non-string, non-FormData `body` is sent as JSON. Non-GET/HEAD requests carry
 * the session's CSRF token. Resolves to the parsed JSON body (or `{ status, data }` with
 * `full: true`); rejects with an Error that has `status` (0 = no answer), `code` (the server's
 * error code or null), `data` (the parsed error body) and `retryAfter` (Retry-After in seconds or
 * null). An aborted request rejects with
 * `aborted: true`, `status: 0` and the message "Cancelled."; callers drop it silently.
 * A GET without headers is shared with identical GETs already on their way (see "shared GETs"):
 * its `signal` cancels it for this caller. `keepalive: true` lets a small request outlive the page
 * (fetch keepalive), e.g. a DELETE sent while the page changes.
 * @param {string} path same-origin path, e.g. '/api/recipes?q=x'
 * @param {{ method?: string, headers?: Object<string,string>, body?: any, signal?: AbortSignal, full?: boolean, keepalive?: boolean }} [opts]
 * @returns {Promise<any>}
 */
export async function api(path, opts = {}) {
  const method = (opts.method || 'GET').toUpperCase();
  if (method === 'GET' && !opts.headers && opts.body == null) return sharedGet(path, opts);
  const headers = { ...(opts.headers || {}) };
  let body = opts.body;
  if (body && typeof body !== 'string' && !(body instanceof FormData)) {
    headers['content-type'] = 'application/json';
    body = JSON.stringify(body);
  }
  const token = state.csrf();
  if (method !== 'GET' && method !== 'HEAD') {
    if (token) headers['x-csrf-token'] = token;
    // A change sent without a session (open editing, docs/ACCESS.md section 5) must carry a
    // header that a form on another web site cannot send; every change carries it.
    headers[WRITE_HEADER] = WRITE_HEADER_VALUE;
  }
  if (method === 'POST' && SCALE_PATH.test(path)) {
    const since = readGen;
    const raw = await exchange(path, { method, headers, body, signal: opts.signal, ...(opts.keepalive ? { keepalive: true } : {}) });
    if (raw.ok) noteScale(path, opts.body, raw.text, since);
    return result(raw, opts);
  }
  if (method === 'GET' || method === 'HEAD' || READ_ONLY_POST.test(path)) {
    return result(await exchange(path, { method, headers, body, signal: opts.signal, ...(opts.keepalive ? { keepalive: true } : {}) }), opts);
  }
  // a change (whatever its answer: an unknown outcome may have changed something): what was read
  // before it is not shown again without asking
  try {
    return result(await exchange(path, { method, headers, body, signal: opts.signal, ...(opts.keepalive ? { keepalive: true } : {}) }), opts);
  } finally {
    forgetReads();
    // the number on the top bar's cart follows the lists (core/shop-count.js)
    if (path.startsWith('/api/shopping/')) state.shoppingChanged();
  }
}

/**
 * GET a text answer (`text/plain`: a recipe's Cooklang text). Errors are the same as api()'s.
 * @param {string} path
 * @param {{ signal?: AbortSignal }} [opts]
 * @returns {Promise<string>}
 */
export async function apiText(path, opts = {}) {
  let r;
  try {
    r = await fetch(path, { credentials: 'same-origin', signal: opts.signal });
  } catch (e) {
    if (e && e.name === 'AbortError') { const err = new Error('Cancelled.'); err.status = 0; err.aborted = true; throw err; }
    state.setConnection(navigator.onLine === false ? 'offline' : 'unreachable');
    const err = new Error('The server could not be reached (network error).');
    err.status = 0;
    throw err;
  }
  state.setConnection('ok');
  const text = await r.text();
  if (!r.ok) {
    let data = null;
    try { data = text ? JSON.parse(text) : null; } catch { /* not JSON */ }
    const err = new Error(data?.error?.message || r.statusText || ('HTTP ' + r.status));
    err.status = r.status; err.code = data?.error?.code || null; err.data = data; err.retryAfter = null;
    throw err;
  }
  return text;
}

/**
 * POST a JSON body and receive a file (Home's Export of chosen recipes: a zip). Resolves to
 * `{ blob, name }`, the name from Content-Disposition; errors are the same as api()'s.
 * @param {string} path
 * @param {any} body
 * @param {{ signal?: AbortSignal }} [opts]
 * @returns {Promise<{ blob: Blob, name: string|null }>}
 */
export async function apiDownload(path, body, opts = {}) {
  const headers = { 'content-type': 'application/json', [WRITE_HEADER]: WRITE_HEADER_VALUE };
  const token = state.csrf();
  if (token) headers['x-csrf-token'] = token;
  let r;
  try {
    r = await fetch(path, { method: 'POST', headers, body: JSON.stringify(body), credentials: 'same-origin', signal: opts.signal });
  } catch (e) {
    if (e && e.name === 'AbortError') throw cancelled();
    throw unreachable();
  }
  state.setConnection('ok');
  if (!r.ok) {
    let text = '';
    try { text = await r.text(); } catch { /* no body */ }
    result({ ok: false, status: r.status, statusText: r.statusText, text, retryAfter: null }, {});
  }
  let blob;
  try { blob = await r.blob(); } catch (e) {
    if (e && e.name === 'AbortError') throw cancelled();
    throw unreachable();
  }
  const cd = r.headers.get('content-disposition') || '';
  const star = cd.match(/filename\*=UTF-8''([^;]+)/i);
  const plain = cd.match(/filename="([^"]+)"/i);
  let name = null;
  try { name = star ? decodeURIComponent(star[1]) : plain ? plain[1] : null; } catch { name = plain ? plain[1] : null; }
  return { blob, name };
}

/**
 * POST files as `multipart/form-data` and report how much has been sent. fetch() cannot say how
 * far an upload is, so this one request uses XMLHttpRequest; headers, errors and the connection
 * state are those of api(). Resolves to `{ status, data }`.
 * @param {string} path
 * @param {FormData} form
 * @param {{ onProgress?: (sent: number, total: number) => void, signal?: AbortSignal }} [opts]
 * @returns {Promise<{ status: number, data: any }>}
 */
export function apiUpload(path, form, opts = {}) {
  return new Promise((resolve, reject) => {
    const x = new XMLHttpRequest();
    x.open('POST', path);
    const token = state.csrf();
    if (token) x.setRequestHeader('x-csrf-token', token);
    x.setRequestHeader(WRITE_HEADER, WRITE_HEADER_VALUE);
    if (opts.onProgress) x.upload.addEventListener('progress', (e) => { if (e.lengthComputable) opts.onProgress(e.loaded, e.total); });
    const fail = (message, extra) => reject(Object.assign(new Error(message), { status: 0, code: null, data: null, retryAfter: null }, extra));
    x.addEventListener('abort', () => fail('Cancelled.', { aborted: true }));
    x.addEventListener('error', () => {
      state.setConnection(navigator.onLine === false ? 'offline' : 'unreachable');
      fail('The server could not be reached (network error).');
    });
    x.addEventListener('loadend', () => forgetReads());
    x.addEventListener('load', () => {
      state.setConnection('ok');
      let data = null;
      try { data = x.responseText ? JSON.parse(x.responseText) : null; } catch { /* not JSON */ }
      if (x.status >= 200 && x.status < 300) { resolve({ status: x.status, data }); return; }
      const ra = (x.getResponseHeader('retry-after') || '').trim();
      reject(Object.assign(new Error(data?.error?.message || x.statusText || ('HTTP ' + x.status)),
        { status: x.status, code: data?.error?.code || null, data, retryAfter: /^\d+$/.test(ra) ? Number(ra) : null }));
    });
    if (opts.signal) {
      if (opts.signal.aborted) { fail('Cancelled.', { aborted: true }); return; }
      opts.signal.addEventListener('abort', () => x.abort(), { once: true });
    }
    x.send(form);
  });
}

// ---- recent reads (stale-while-revalidate) -----------------------------------------------------
// The last answers of a few reads are kept in memory, so a page shown again (Home after a recipe,
// a recipe after cook mode, cook mode opened from its recipe) is painted at once from what was
// read, while the same GET goes to the server again (answered 304 when nothing changed) and the
// page is painted again only when the answer differs. Kept: the recipe lists (GET /api/recipes?…,
// the last 12), the recipe details (GET /api/recipes/{ref}, the last 8, also under the recipe's
// id) and the conversions by weight (POST /api/recipes/{id}/scale, the last 8, by body). All of it
// is forgotten at once by any change sent from this page (every request but a GET and the
// read-only POSTs, whatever its answer), by state.dataChanged() (a save, a delete, a sync), and by
// any change of who the visitor is or what they may do (a login, a logout, a 401, a GET /api/me
// answer with other rights; the first answer of the page only says who sent the reads before it).
// A read that was on its way across such a change is not kept.

/** How many answers of each kind are kept. */
const READ_LIMITS = Object.freeze({ list: 12, detail: 8, scale: 8 });
/**
 * POSTs that change nothing (no read is forgotten for them, and a shopping one does not count as a
 * change of the lists): a recipe's preview, a conversion by weight, the facets, and the preview of
 * adding recipes to a shopping list.
 */
const READ_ONLY_POST = /^\/api\/(recipes\/preview|recipes\/[^/?]+\/scale|facets|shopping\/lists\/[^/?]+\/preview)(\?|$)/;
const SCALE_PATH = /^\/api\/recipes\/[^/?]+\/scale$/;
const LIST_PATH = /^\/api\/recipes\?/;
const DETAIL_PATH = /^\/api\/recipes\/[^/?]+$/;
/** key -> { kind, text, at }, oldest first. */
const reads = new Map();
/** Raised whenever the reads are forgotten: a read that started before is not kept. */
let readGen = 0;

function forgetReads() { reads.clear(); readGen += 1; }
state.onDataChanged(forgetReads);
/** Who the reads were made for (null: the page's first session answer has not come yet). */
let readsFor = null;
state.onSession((s) => {
  const who = JSON.stringify([s.user, s.admin, s.can, s.offline]);
  if (readsFor !== null && who !== readsFor) forgetReads();
  readsFor = who;
});

function keep(key, kind, text) {
  reads.delete(key);
  reads.set(key, { kind, text, at: Date.now() });
  let n = 0;
  for (const v of reads.values()) if (v.kind === kind) n += 1;
  for (const [k, v] of reads) {
    if (n <= READ_LIMITS[kind]) break;
    if (v.kind === kind) { reads.delete(k); n -= 1; }
  }
}

function noteRead(path, text, since) {
  if (since !== readGen) return;
  if (LIST_PATH.test(path)) { keep(path, 'list', text); return; }
  if (!DETAIL_PATH.test(path) || /^\/api\/recipes\/(preview|draft)$/.test(path)) return;
  keep(path, 'detail', text);
  // a recipe shown by its slug is found again by its id (cook mode's address)
  let id = null;
  try { id = JSON.parse(text)?.id || null; } catch { /* not JSON */ }
  const byId = id ? '/api/recipes/' + encodeURIComponent(id) : null;
  if (byId && byId !== path) keep(byId, 'detail', text);
}

/** The body of a POST as a key: its keys sorted, so the same request is found whoever built it. */
function bodyKey(body) {
  if (!body || typeof body !== 'object') return String(body ?? '');
  return JSON.stringify(Object.keys(body).sort().map((k) => [k, body[k]]));
}

function noteScale(path, body, text, since) {
  if (since !== readGen) return;
  // a lookup may teach the server new densities: the conversions before it are out of date
  if (body && body.lookup) for (const k of [...reads.keys()]) if (k.startsWith('POST ' + path + ' ')) reads.delete(k);
  keep('POST ' + path + ' ' + bodyKey(body), 'scale', text);
}

function parsed(v) {
  try { return v.text ? JSON.parse(v.text) : null; } catch { return null; }
}

/**
 * The answer of a GET kept from an earlier read (see "recent reads"), if it is at most `maxAge` ms
 * old: `{ data, text, at }` (`data` parsed anew for each caller), or null.
 * @param {string} path e.g. '/api/recipes?limit=100' or '/api/recipes/bread'
 * @param {number} maxAge ms
 * @returns {{ data: any, text: string, at: number }|null}
 */
export function recentRead(path, maxAge) {
  const v = reads.get(path);
  if (!v || Date.now() - v.at > maxAge) return null;
  return { data: parsed(v), text: v.text, at: v.at };
}

/**
 * The answer of a conversion by weight (POST /api/recipes/{id}/scale) sent with the same body at
 * most `maxAge` ms ago (the recipe page's, for cook mode opened from it), or null.
 * @param {string} path '/api/recipes/{id}/scale'
 * @param {object} body
 * @param {number} maxAge ms
 * @returns {any|null}
 */
export function recentScale(path, body, maxAge) {
  const v = reads.get('POST ' + path + ' ' + bodyKey(body));
  if (!v || Date.now() - v.at > maxAge) return null;
  return parsed(v);
}

/**
 * GET `path` again (shared with the same GET on its way, like api()), for a page painted from
 * recentRead(): resolves to `{ data, text }`, so the caller can tell whether the answer changed
 * (`text` differs from the one it painted). Errors are api()'s.
 * @param {string} path
 * @param {{ signal?: AbortSignal }} [opts]
 * @returns {Promise<{ data: any, text: string }>}
 */
export function revalidate(path, opts = {}) {
  return sharedGet(path, { signal: opts.signal, withText: true });
}

/**
 * Load the session from GET /api/me into core/state (user, csrf, admin, drafts). A refusal clears
 * the session. No answer at all is not a refusal: where this browser keeps the last answer
 * (core/offline.js, only while the server allows offline use) that answer becomes the session,
 * marked `state.offlineSession()` and without a CSRF token, so the app starts where the server
 * cannot be reached; main.js asks again when the server answers. Resolves to the session snapshot.
 * @returns {Promise<ReturnType<typeof state.getSession>>}
 */
export async function loadSession() {
  let me;
  try {
    me = await api('/api/me');
  } catch (e) {
    const saved = offline.noAnswer(e) ? await offline.loadMe() : null;
    if (saved) state.setSession(saved.body, { fromMe: true, offline: true });
    else state.clearSession();
    return state.getSession();
  }
  state.setSession(me || {}, { fromMe: true });
  // the worker and what this browser keeps follow the answer; not waited for
  offline.afterMe(me);
  return state.getSession();
}

/**
 * Make sure the drafts capabilities (GET /api/me `drafts`) belong to the current user: after a
 * login through the form they were loaded for the logged-out page, so fetch them again. Never
 * throws. Resolves to the drafts object.
 * @returns {Promise<typeof state.DRAFT_DEFAULTS>}
 */
export async function ensureDrafts() {
  const s = state.getSession();
  if (s.draftsFor !== s.user) {
    try {
      const me = await api('/api/me');
      if (me && me.uid === s.user) state.setSession(me, { fromMe: true });
    } catch { /* keep the defaults */ }
  }
  return state.getSession().drafts;
}

/**
 * Load the tag and category lists (GET /api/tags, /api/categories) into core/state and return
 * them as `{ tags, categories, groups }` (items `{ name, recipes }`; `groups` are the tag groups,
 * `[{ name, tags }]`, in the definitions file's order). A finished load is reused for `maxAge` ms
 * (default 30 s) while nothing was changed here; Home asks with a shorter one, because the lists
 * may have changed elsewhere (and it paints with the lists it has while they are asked for).
 * @param {{ maxAge?: number }} [opts]
 * @returns {Promise<{ tags: Array<{name: string, recipes: number}>, categories: Array<{name: string, recipes: number}>, groups: Array<{name: string, tags: string[]}> }>}
 */
export function loadTaxonomy({ maxAge = TAXONOMY_REUSE_MS } = {}) {
  const gen = state.authGeneration();
  const t = lastTaxonomy;
  // a load for the same account and the same data that is running, or ended less than `maxAge`
  // ago, is the answer (main.js and Home both ask for the lists on boot; the editor's suggestions
  // reuse them). A change here (state.dataChanged) always asks again.
  if (t && t.gen === gen && t.data === dataGen && (t.at == null || Date.now() - t.at < maxAge)) return t.promise;
  const mine = { gen, data: dataGen, at: null, promise: null };
  mine.promise = Promise.all([api('/api/tags'), api('/api/categories')]).then(([tg, c]) => {
    mine.at = Date.now();
    // an answer for another account (a login or logout while it was on its way) is not kept
    if (state.authGeneration() === gen) state.setTaxonomy({ tags: tg?.items || [], categories: c?.items || [], groups: tg?.groups || [] });
    return state.getTaxonomy();
  }, (e) => {
    if (lastTaxonomy === mine) lastTaxonomy = null;
    throw e;
  });
  lastTaxonomy = mine;
  return mine.promise;
}

/** How long a finished loadTaxonomy() answers the next call by default (ms). */
const TAXONOMY_REUSE_MS = 30_000;
/** The last loadTaxonomy(): `{ gen, data, at (ms, null while running), promise }`. */
let lastTaxonomy = null;
/** Raised by state.dataChanged(): a taxonomy loaded before a change is not reused after it. */
let dataGen = 0;
state.onDataChanged(() => { dataGen += 1; });

let refreshing = null;
/**
 * Ask GET /api/me again, once at a time: after a refusal the page's picture of what the visitor
 * may do was out of date, and the controls that follow it are drawn again (state.onSession).
 */
function refreshSession() {
  if (!refreshing) refreshing = loadSession().finally(() => { refreshing = null; });
  return refreshing;
}

const DOING = Object.freeze({ read: 'read the recipes', add: 'add recipes', modify: 'change recipes', remove: 'delete recipes', note: 'add notes', ai: 'use the AI features', admin: 'use the administration features', shopping_read: 'see the shopping lists', shopping_write: 'change the shopping lists', meal_plan_read: 'see the meal plan', meal_plan_write: 'change the meal plan' });
const FEATURE = Object.freeze({ ask: 'Ask', smart_scale: 'Smart (AI) scaling', drafts: 'Recipe drafts made by AI', picture_gen: 'Pictures made by AI', shopping: 'The shopping list', meal_plan: 'The meal plan' });

/**
 * A user-facing sentence for an API error. A 401 also clears the session (the menu then offers
 * "Log in", and a private server shows its login page) and, like a 403 for the shopping lists,
 * deletes the copies of the lists kept in this browser (core/offline.js refused()); a CSRF 403 reloads the token from
 * /api/me. The refusals of the access rules (docs/ACCESS.md section 4) and of the feature
 * switches get their own sentences, and /api/me is asked again, because the page showed a control
 * the server does not allow: 403 `forbidden` (an administrator is needed), `switched_off` (the
 * group is off for everyone) and `feature_off` (an AI feature is switched off).
 * @param {Error & { status?: number }} e
 * @returns {string}
 */
export function describeError(e) {
  // a refusal that ends what this browser may keep of the shopping lists
  offline.refused(e);
  const m = e.message || 'Request failed';
  const x = (e.data && e.data.error) || {};
  switch (e.status) {
    case 0: return m;
    case 401:
      // the server ended the session: what this browser keeps for that user goes (core/once.js)
      if (state.loggedIn()) state.clearSession({ ended: true });
      return state.loginPossible()
        ? 'You are not logged in, or your session has expired. Log in and try again.'
        : 'This needs a login, and logging in is not set up on this server.';
    case 403:
      if (/csrf/i.test(m)) { loadSession(); return 'Your session token was out of date and has been refreshed. Try again. (' + m + ')'; }
      if (e.code === 'switched_off') {
        refreshSession();
        return `This is switched off on this server: nobody may ${DOING[x.group] || 'do this'} here.`;
      }
      if (e.code === 'feature_off') {
        refreshSession();
        return `${FEATURE[x.feature] || 'This feature'} is switched off on this server.`;
      }
      if (e.code === 'forbidden' && x.group) {
        refreshSession();
        return `Only an administrator may ${DOING[x.group] || 'do this'} on this server.`;
      }
      return 'Not allowed: ' + m;
    case 429: return 'Too many requests: ' + m;
    case 503: return 'Temporarily unavailable: ' + m;
    default: return m;
  }
}

// ---- Write contract ----------------------------------------------------------------------
/**
 * Everything the UI knows about the server's write contract, in one place. Methods:
 * - `revisionOf(recipe)`: the revision to send back on update/delete (for a stale recipe the
 *   diagnostic's blob, otherwise `blob_sha`).
 * - `request({ method, revision, key, body })`: api() options with `Idempotency-Key`, `If-Match`
 *   and (PUT) `expected_revision` in the body; `full: true`.
 * - `classify(error)`: one of 'revision_mismatch', 'deleted', 'already_exists', 'remote_busy',
 *   'conflict', 'revision_required', 'key_reused', 'not_saved', 'outcome_unknown', 'unconfirmed', 'error'.
 * - `currentRevision(error)`: the server's current revision from a 409, or null.
 * - `outcome(status, body)`: `{ pending, changed, indexable, diagnostic, operationId, id, path, revision }`.
 * - `resolve(key, stillHere)`: poll GET /api/operations/{key} for an unconfirmed write;
 *   resolves to `{ status: 'saved'|'not_saved'|'unknown', outcome, id, path, revision, message }`.
 */
export const WriteContract = {
  /** The revision to send back on update/delete: the blob of the current file in Git. For a
   *  stale recipe the summary's blob_sha is the last readable version and the diagnostic carries
   *  the current blob (the server checks against Git, not the index). */
  revisionOf(r) { return (r && r.stale && r.diagnostic && r.diagnostic.blob_sha) || (r && r.blob_sha) || null; },
  /** Headers and body for a mutation: `Idempotency-Key` always; the revision as `If-Match`
   *  (PUT also carries `expected_revision` in the body; the server requires them to agree).
   *  DELETE has no body; `If-Match` is accepted there in place of `?expected_revision=`. */
  request({ method, revision, key, body }) {
    const headers = {};
    if (key) headers['Idempotency-Key'] = key;
    if (revision) headers['If-Match'] = '"' + revision + '"';
    let b = body;
    if (revision && method === 'PUT') b = { ...(body || {}), expected_revision: revision };
    return { method, headers, body: b, full: true };
  },
  /** One kind per distinct server answer, so each gets its own handling:
   *  - 'revision_mismatch' / 'deleted' (409): the recipe changed or was deleted since it was read; reload.
   *  - 'already_exists' (409, create): the path is taken; change the title or file name. Not a reload.
   *  - 'remote_busy' (409): nothing was saved; retrying with the same key is safe.
   *  - 'revision_required' (428), 'key_reused' (422): client errors.
   *  - 'not_saved' (502): definitely not saved; retry with the same key.
   *  - 'outcome_unknown' (502), or no answer / another 5xx: resolve with GET /api/operations/{key}. */
  classify(e) {
    const x = (e && e.data && e.data.error) || {};
    if (e.status === 409 && x.code === 'conflict') {
      if (['revision_mismatch', 'deleted', 'already_exists', 'remote_busy'].includes(x.reason)) return x.reason;
      return 'conflict';
    }
    if (e.status === 428 || x.code === 'revision_required') return 'revision_required';
    if (e.status === 422 && x.code === 'idempotency_key_reused') return 'key_reused';
    if (x.code === 'not_saved') return 'not_saved';
    if (x.code === 'outcome_unknown') return 'outcome_unknown';
    if (e.status === 0 || e.status === 500 || e.status === 502 || e.status === 504) return 'unconfirmed';
    return 'error';
  },
  currentRevision(e) { return (e && e.data && e.data.error && e.data.error.current_revision) || null; },
  /** A success body (201 create, 200 update/delete/tag). */
  outcome(status, res) {
    res = res || {};
    const rec = res.recipe || {};
    return {
      pending: res.outcome === 'saved_index_pending',
      changed: res.changed !== false,
      indexable: res.indexable !== false,
      diagnostic: res.diagnostic || null,
      operationId: res.operation_id || null,
      id: res.id || rec.id || null,
      path: res.path || rec.path || null,
      revision: res.revision || null,
    };
  },
  /** Resolve an unconfirmed write: GET /api/operations/{key}, polled while the answer is
   *  'unknown' (the server cannot reach the repository). Resolves to
   *  { status: 'saved' | 'not_saved' | 'unknown', outcome, id, path, revision, message }. */
  async resolve(key, stillHere) {
    let last = { status: 'unknown', message: null };
    for (const ms of [0, 800, 1500, 3000, 5000]) {
      if (ms) await new Promise((r) => setTimeout(r, ms));
      if (stillHere && !stillHere()) return last;
      try {
        const st = await api('/api/operations/' + encodeURIComponent(key));
        last = { status: st.status, outcome: st.outcome, id: st.id, path: st.path, revision: st.revision, message: st.message };
        if (st.status === 'saved' || st.status === 'not_saved') return last;
      } catch (e) {
        last = { status: 'unknown', message: describeError(e) };
      }
    }
    return last;
  },
};

/**
 * A new idempotency key (UUID v4). crypto.randomUUID needs a secure context (HTTPS or
 * localhost); the deployed UI is plain HTTP, so getRandomValues is the fallback.
 * @returns {string}
 */
export function newIdempotencyKey() {
  if (window.crypto && typeof crypto.randomUUID === 'function' && window.isSecureContext) return crypto.randomUUID();
  const b = new Uint8Array(16);
  crypto.getRandomValues(b);
  b[6] = (b[6] & 0x0f) | 0x40; b[8] = (b[8] & 0x3f) | 0x80;
  const h = [...b].map((x) => x.toString(16).padStart(2, '0')).join('');
  return `${h.slice(0, 8)}-${h.slice(8, 12)}-${h.slice(12, 16)}-${h.slice(16, 20)}-${h.slice(20)}`;
}

/**
 * One logical user action (a save or a delete). `keyFor(fingerprint)` returns the same key while
 * the same request is retried and a new one when the request content (fingerprint) changes;
 * `done()` forgets it after a definite answer.
 * @returns {{ keyFor: (fingerprint: string) => string, done: () => void }}
 */
export function saveAttempts() {
  let cur = null;
  return {
    keyFor(fingerprint) { if (!cur || cur.fp !== fingerprint) cur = { fp: fingerprint, key: newIdempotencyKey() }; return cur.key; },
    done() { cur = null; },
  };
}

/** Delays between polls of pollUntilIndexed (ms). */
export const POLL_DELAYS_MS = Object.freeze([700, 1000, 1500, 2000, 3000, 5000, 5000, 8000, 8000, 10000, 10000]);

/**
 * Poll a recipe until it is readable and, if given, at `revision` (or at least no longer at
 * `previous`, when the server did not report the new revision). Stops when `stillHere()` is
 * false or on an error other than 404. Resolves to the recipe detail or null.
 * @param {string} ref id, slug or path
 * @param {string|null} revision
 * @param {() => boolean} stillHere
 * @param {string|null} [previous]
 * @returns {Promise<object|null>}
 */
export async function pollUntilIndexed(ref, revision, stillHere, previous) {
  for (const ms of POLL_DELAYS_MS) {
    await new Promise((r) => setTimeout(r, ms));
    if (!stillHere()) return null;
    try {
      const d = await api('/api/recipes/' + encodeURIComponent(ref));
      const now = WriteContract.revisionOf(d);
      if (revision ? (now === revision || d.blob_sha === revision) : (!previous || now !== previous)) return d;
    } catch (e) {
      if (e.status !== 404) return null;
    }
  }
  return null;
}
