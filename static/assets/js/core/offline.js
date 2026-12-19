// The shopping list without a connection (docs/SHOPPING_LISTS.md section 8a): the service worker
// that keeps the page (static/sw.js, served at /sw.js), and what the page itself keeps in this
// browser: a copy of each list it read and of the last GET /api/me answer.
//
// All of it follows one setting of the server, `[shopping] offline` (GET /api/me
// `shopping.offline`, off by default). On: the worker is registered and the copies are kept.
// Off: the worker is unregistered and everything kept is deleted, in every browser that comes
// back (the server also answers /sw.js with a worker that removes itself). Nothing registers
// where the page is not served over https (or from localhost): browsers have no service worker
// there.
//
// Kept in this browser (IndexedDB database `simmer-offline`):
//   lists   one record per list, by its id: { id, detail, fetched, owner }
//           `detail` is the ListDetail as last read (docs/SHOPPING_API.md), `fetched` when the
//           server last gave or confirmed it (ms), `owner` the uid it was read for (null: a visitor)
//   outbox  the ticks made without the server that wait to be sent, one per line
//           (core/outbox.js, which also sends them)
//   meta    `me`:     { body, owner, at }: the GET /api/me answer without its CSRF token
//           `lists`:  { lists, default_id, owner, fetched }: the list picker's summaries
//           `format`: FORMAT; a database of another format is emptied
// It holds no password, no session and no token: the session cookie is the browser's (HttpOnly),
// and the copy of /api/me is stored without `csrf`.
//
// Rules for what is kept:
// - Every record carries its owner. Only its owner reads it, and when somebody else is logged in
//   the records of the user before are deleted (the owner rule of core/once.js).
// - Logging out deletes everything, the ticks that wait included, also when the logout request
//   itself fails (shell.js).
// - Somebody else's copies are deleted, their waiting ticks are dropped by core/outbox.js with a
//   notice; a session that ended keeps the ticks for the login.
// - A refusal from the server deletes the copies: a 401, or a 403 because the lists are switched
//   off or the visitor may no longer see them (refused(), called by describeError()).
// - A copy is deleted LIFETIME_MS (7 days) after the server last gave or confirmed it. From
//   STALE_MS (24 hours) on the list page shows its age as a warning.
//
// No function here throws or rejects: a browser without IndexedDB, a full disk or a private
// window means that nothing is kept, and the app works as it does without this module.
// No network code lives here (core/api.js imports this module).

import * as state from './state.js';

const DB = 'simmer-offline';
/** The format of what is kept. A database written by another format is emptied. */
export const FORMAT = 2;
const STORES = ['lists', 'meta', 'outbox'];
/** A copy is deleted this long after the server last gave or confirmed it: 7 days. */
export const LIFETIME_MS = 7 * 24 * 60 * 60 * 1000;
/** From this age on a copy is shown with a warning: 24 hours. */
export const STALE_MS = 24 * 60 * 60 * 1000;
/** Cache names of the service worker (static/sw.js). */
const SHELL_PREFIX = 'simmer-shell-';

/**
 * Can this browser keep the app at all: a service worker (https or localhost only), its caches
 * and IndexedDB?
 * @returns {boolean}
 */
export function supported() {
  try {
    return window.isSecureContext === true && 'serviceWorker' in navigator && 'caches' in window && 'indexedDB' in window;
  } catch { return false; }
}

/**
 * Is offline use on: the browser can (supported()) and the server allows it (GET /api/me
 * `shopping.offline`, also true in a session restored from the saved answer)?
 * @returns {boolean}
 */
export const active = () => supported() && state.shopping().offline === true;

/** Did this request get no answer at all (not a refusal, not cancelled)? */
export const noAnswer = (e) => !!e && e.status === 0 && !e.aborted;

// ---- IndexedDB --------------------------------------------------------------------------------

let opening = null;

/** The database (created on first use, emptied when its format is not FORMAT), or null. */
function open() {
  if (opening) return opening;
  opening = new Promise((resolve) => {
    let req;
    try { req = indexedDB.open(DB, FORMAT); } catch { resolve(null); return; }
    req.onupgradeneeded = () => {
      const db = req.result;
      // another format: start empty
      for (const name of [...db.objectStoreNames]) db.deleteObjectStore(name);
      for (const name of STORES) db.createObjectStore(name);
      req.transaction.objectStore('meta').put(FORMAT, 'format');
    };
    req.onsuccess = () => {
      const db = req.result;
      // another tab deletes or upgrades the database: let go of it
      db.onversionchange = () => { db.close(); if (opening === mine) opening = null; };
      db.onclose = () => { if (opening === mine) opening = null; };
      resolve(db);
    };
    req.onerror = () => { if (opening === mine) opening = null; resolve(null); };
    req.onblocked = () => { /* another tab holds an older format; onsuccess follows when it lets go */ };
  });
  const mine = opening;
  return opening;
}

/**
 * One transaction on one store. `work(store)` may return a request, whose result is the answer.
 * Resolves undefined when anything fails.
 */
async function tx(store, mode, work) {
  const db = await open();
  if (!db) return undefined;
  return new Promise((resolve) => {
    let out;
    try {
      const t = db.transaction(store, mode);
      const req = work(t.objectStore(store));
      if (req) req.onsuccess = () => { out = req.result; };
      t.oncomplete = () => resolve(out);
      t.onerror = () => resolve(undefined);
      t.onabort = () => resolve(undefined);
    } catch { resolve(undefined); }
  });
}

const get = (store, key) => tx(store, 'readonly', (s) => s.get(key));
const put = (store, key, value) => tx(store, 'readwrite', (s) => { s.put(value, key); });
const del = (store, key) => tx(store, 'readwrite', (s) => { s.delete(key); });

/** Is this record too old to be shown (or not a record at all)? */
const expired = (rec, at, now = Date.now()) => !rec || typeof at !== 'number' || now - at > LIFETIME_MS || at - now > LIFETIME_MS;

// ---- the saved /api/me answer -----------------------------------------------------------------

/**
 * Keep a GET /api/me answer, without its CSRF token, so the app can start without the server.
 * Only while offline use is on, and only for a visitor who may see the lists.
 * @param {object} me the answer
 */
export async function saveMe(me) {
  if (!supported() || !me || !(me.shopping && me.shopping.offline === true)) return;
  await put('meta', 'me', { body: { ...me, csrf: null }, owner: me.uid || null, at: Date.now() });
}

/**
 * The saved GET /api/me answer for a start without the server: `{ body, owner, at }`, or null
 * when there is none, it is older than LIFETIME_MS, or it does not say that offline use is on.
 * @returns {Promise<{ body: object, owner: string|null, at: number }|null>}
 */
export async function loadMe() {
  if (!supported()) return null;
  const rec = await get('meta', 'me');
  if (!rec || !rec.body || !(rec.body.shopping && rec.body.shopping.offline === true)) return null;
  if (expired(rec, rec.at)) { await del('meta', 'me'); return null; }
  return rec;
}

// ---- the lists ----------------------------------------------------------------------------------

/**
 * Keep a list as the server gave it (and, when given, the summaries of all lists for the list
 * picker), for the user logged in now. Nothing is kept while offline use is off. Both records go
 * in one transaction. A write of the same list that saveListSoon() still holds back is dropped:
 * this one is newer.
 * @param {object} detail ListDetail
 * @param {object[]|null} [lists] ListSummary of every list, as GET /api/shopping/lists answers
 * @param {number} [fetched] when the server gave or confirmed it (ms); now when left out
 */
export async function saveList(detail, lists, fetched = Date.now()) {
  if (!detail || !detail.list || !detail.list.id) return;
  forgetSoon(detail.list.id);
  if (!active()) return;
  const owner = state.user();
  const id = detail.list.id;
  const withLists = Array.isArray(lists);
  const db = await open();
  if (!db) return;
  await new Promise((resolve) => {
    try {
      const t = db.transaction(withLists ? ['lists', 'meta'] : ['lists'], 'readwrite');
      t.objectStore('lists').put({ id, detail, fetched, owner }, id);
      if (withLists) {
        const def = lists.find((l) => l.is_default) || (detail.list.is_default ? detail.list : null);
        t.objectStore('meta').put({ lists, default_id: def ? def.id : null, owner, fetched }, 'lists');
      }
      t.oncomplete = () => resolve();
      t.onerror = () => resolve();
      t.onabort = () => resolve();
    } catch { resolve(); }
  });
}

/** How long saveListSoon() waits for more changes before it writes (ms). */
export const SAVE_SOON_MS = 250;

/** Writes saveListSoon() holds back, by list id: `{ timer, args, owner }`. */
const soon = new Map();

function forgetSoon(id) {
  const e = soon.get(id);
  if (e) { clearTimeout(e.timer); soon.delete(id); }
}

/** Drop every write that is held back (the copies are being deleted). */
function forgetAllSoon() {
  for (const e of soon.values()) clearTimeout(e.timer);
  soon.clear();
}

/**
 * As saveList(), a little later: changes that follow each other quickly (ticks) are written once,
 * as the last one left the list. A write held back for a user who is no longer logged in is
 * dropped, and so is every one when the copies are deleted (a logout). flushLists() writes them
 * at once (the page is left or hidden).
 * @param {object} detail ListDetail (read when the write happens, so later changes to it count)
 * @param {object[]|null} [lists]
 * @param {number} [fetched]
 */
export function saveListSoon(detail, lists, fetched = Date.now()) {
  if (!detail || !detail.list || !detail.list.id || !active()) return;
  const id = detail.list.id;
  forgetSoon(id);
  const entry = { args: [detail, lists, fetched], owner: state.user(), timer: null };
  entry.timer = setTimeout(() => {
    if (soon.get(id) !== entry) return;
    soon.delete(id);
    if (state.user() === entry.owner) saveList(...entry.args);
  }, SAVE_SOON_MS);
  soon.set(id, entry);
}

/**
 * Write every list saveListSoon() holds back, now.
 * @returns {Promise<void>}
 */
export async function flushLists() {
  const all = [...soon.values()];
  forgetAllSoon();
  await Promise.all(all.filter((e) => state.user() === e.owner).map((e) => saveList(...e.args)));
}

/**
 * The kept copy of a list for the user logged in now: `{ detail, lists, fetched }` (`lists` the
 * picker's summaries, or null), or null when there is none or it is older than LIFETIME_MS (it is
 * then deleted).
 * @param {string} ref a list's id, or 'default'
 * @returns {Promise<{ detail: object, lists: object[]|null, fetched: number }|null>}
 */
export async function loadList(ref) {
  if (!active()) return null;
  const owner = state.user();
  const all = await get('meta', 'lists');
  const mine = all && all.owner === owner ? all : null;
  const id = ref === 'default' ? (mine && mine.default_id) : ref;
  if (!id) return null;
  const rec = await get('lists', id);
  if (!rec || rec.owner !== owner || !rec.detail) return null;
  if (expired(rec, rec.fetched)) { await del('lists', id); return null; }
  return { detail: rec.detail, lists: mine ? mine.lists : null, fetched: rec.fetched };
}

/** Delete the copies that are older than LIFETIME_MS. */
export async function sweep() {
  if (!supported()) return;
  const now = Date.now();
  await tx('lists', 'readwrite', (s) => {
    s.openCursor().onsuccess = (e) => {
      const c = e.target.result;
      if (!c) return;
      if (expired(c.value, c.value && c.value.fetched, now)) c.delete();
      c.continue();
    };
  });
  const me = await get('meta', 'me');
  if (me && expired(me, me.at, now)) await del('meta', 'me');
}

/**
 * Delete what belongs to somebody other than `uid` (null: a visitor): the copies of the lists,
 * the list summaries and the saved GET /api/me answer.
 * @param {string|null} uid
 */
export async function dropOthers(uid) {
  for (const [id, e] of [...soon]) if (e.owner !== uid) forgetSoon(id);
  if (!supported()) return;
  await tx('lists', 'readwrite', (s) => {
    s.openCursor().onsuccess = (e) => {
      const c = e.target.result;
      if (!c) return;
      if (!c.value || c.value.owner !== uid) c.delete();
      c.continue();
    };
  });
  for (const key of ['me', 'lists']) {
    const rec = await get('meta', key);
    if (rec && rec.owner !== uid) await del('meta', key);
  }
}

/** Delete every copy of a list, the list summaries and the saved GET /api/me answer. */
export async function dropCopies() {
  forgetAllSoon();
  if (!supported()) return;
  await tx('lists', 'readwrite', (s) => { s.clear(); });
  await del('meta', 'me');
  await del('meta', 'lists');
}

/**
 * Delete everything kept in this browser (a logout): the copies and the ticks that wait to be
 * sent. The worker and its cache stay.
 * @returns {Promise<number>} how many ticks were waiting
 */
export async function wipe() {
  if (!supported()) return 0;
  const waiting = active() ? (await outbox.all()).length : 0;
  await dropCopies();
  if (waiting) await tx('outbox', 'readwrite', (s) => { s.clear(); });
  return waiting;
}

/** Delete the copy of one list (it was deleted on the server). */
export async function dropList(id) {
  forgetSoon(id);
  if (!supported()) return;
  await del('lists', id);
}

/**
 * The store of the ticks that wait to be sent (core/outbox.js decides what is in it). Entries
 * are objects with an `id`. Nothing is read or written while offline use is off.
 */
export const outbox = {
  /** @returns {Promise<object[]>} every entry, of every user */
  async all() {
    if (!active()) return [];
    return (await tx('outbox', 'readonly', (s) => s.getAll())) || [];
  },
  /** @returns {Promise<boolean>} whether they were written */
  async put(entries) {
    if (!active()) return false;
    return (await tx('outbox', 'readwrite', (s) => { for (const e of entries) s.put(e, e.id); return s.count(); })) !== undefined;
  },
  async remove(ids) {
    if (!active() || !ids.length) return;
    await tx('outbox', 'readwrite', (s) => { for (const id of ids) s.delete(id); });
  },
};

/**
 * A refusal of the server that ends what may be kept: a 401, or a 403 because the shopping lists
 * are switched off (`feature_off`) or this visitor may not see them (`shopping_read`). Deletes
 * the copies. core/api.js describeError() calls this for every error it words.
 * @param {Error & { status?: number, code?: string, data?: object }} e
 * @returns {boolean} whether it was such a refusal
 */
export function refused(e) {
  if (!e) return false;
  const x = (e.data && e.data.error) || {};
  const gone = e.status === 401
    || (e.status === 403 && e.code === 'feature_off' && x.feature === 'shopping')
    || (e.status === 403 && (e.code === 'forbidden' || e.code === 'switched_off') && x.group === 'shopping_read');
  if (gone && active()) dropCopies();
  return gone;
}

// ---- the service worker -----------------------------------------------------------------------

let registration = null;
let registering = null;
let listening = false;
/** Activations of a worker this page has seen (one counts when the page was served by a worker). */
let activations = 0;
const updateListeners = new Set();

/** The asset version this page's scripts were loaded under (`/assets/v/<version>/`), or null. */
function ownAssets() {
  const m = new URL(import.meta.url).pathname.match(/^\/assets\/v\/([^/]+)\//);
  return m ? m[1] : null;
}

/**
 * Be told when a worker of another build than this page's has taken over: the page then runs
 * scripts the server no longer has (shell.js says "Simmer was updated" and offers a reload).
 * @param {() => void} fn
 * @returns {() => void} unsubscribe
 */
export function onUpdate(fn) {
  updateListeners.add(fn);
  return () => updateListeners.delete(fn);
}

function listen() {
  if (listening) return;
  listening = true;
  activations = navigator.serviceWorker.controller ? 1 : 0;
  navigator.serviceWorker.addEventListener('message', (e) => {
    const d = e.data;
    if (!d || d.type !== 'simmer-shell') return;
    // a page that knows its version compares; one served unversioned (the test stub, a
    // development server) goes by "a worker was here before"
    const mine = ownAssets();
    const other = mine ? d.assets !== mine : activations > 0;
    activations += 1;
    if (!other) return;
    for (const fn of [...updateListeners]) { try { fn(); } catch (err) { console.error(err); } }
  });
  // a page that comes back into view asks whether the server has a newer worker
  document.addEventListener('visibilitychange', () => {
    if (!document.hidden && registration) registration.update().catch(() => {});
  });
}

/** Register /sw.js (once per page), and ask the browser not to evict what is kept. */
function register() {
  if (registering) return registering;
  listen();
  registering = (async () => {
    try {
      registration = await navigator.serviceWorker.register('/sw.js', { scope: '/', updateViaCache: 'none' });
    } catch {
      // not registered (a certificate the browser does not trust, a failed download): try
      // again at the next start
      registration = null;
      registering = null;
      return;
    }
    try { if (navigator.storage && navigator.storage.persist) await navigator.storage.persist(); } catch { /* the browser decides */ }
  })();
  return registering;
}

/** Offline use is off: remove the worker, its caches and everything kept in this browser. */
async function remove() {
  registration = null;
  registering = null;
  try {
    for (const r of await navigator.serviceWorker.getRegistrations()) await r.unregister();
  } catch { /* none */ }
  try {
    for (const name of await caches.keys()) if (name.startsWith(SHELL_PREFIX)) await caches.delete(name);
  } catch { /* none */ }
  try {
    const db = opening ? await opening : null;
    if (db) db.close();
    opening = null;
    indexedDB.deleteDatabase(DB);
  } catch { /* none */ }
}

/**
 * The server answered GET /api/me (core/api.js loadSession() calls this with every answer, never
 * with a restored one). Offline use on: register the worker, delete what belongs to somebody
 * else or is too old, and keep the answer for a start without the server (only for a visitor who
 * may see the lists). Off: remove the worker and everything kept.
 * @param {object} me the answer
 */
export async function afterMe(me) {
  // only a real answer counts (an object that says who is logged in): anything else, such as a
  // page some proxy put in its place, must not delete what is kept
  if (!supported() || !me || typeof me !== 'object' || !('uid' in me)) return;
  const body = me;
  if (!(body.shopping && body.shopping.offline === true)) { await remove(); return; }
  register();
  const uid = body.uid || null;
  await dropOthers(uid);
  if (body.can && body.can.shopping_read === true) await saveMe(body);
  else await dropCopies();
  await sweep();
}

/**
 * Start following the session: when somebody else logs in through the form, the copies of the
 * user before are deleted at once. Called once by main.js.
 */
export function init() {
  state.onSession((s) => {
    if (!s.offline && s.user && active()) dropOthers(s.user);
  });
}
