// App-wide state: the session (who is logged in, the CSRF token, admin, which draft ways the
// server offers), the connection state, cached tag/category lists, and the fixed hand-offs
// between views. No network code lives here (that is core/api.js), so every module can import
// it without cycles.

/**
 * Which ways of drafting a recipe the server offers (GET /api/me `drafts`, docs/DRAFTS.md).
 * A missing object means all of them, with these default limits. `video` (docs/DRAFTS.md):
 * video links can be read; an older server without the key means no.
 */
export const DRAFT_DEFAULTS = Object.freeze({ url: true, text: true, image: true, video: false, max_images: 4, max_image_bytes: 6291456, max_text_chars: 60000 });

/**
 * Recipe picture limits and types (GET /api/me `images`, docs/IMAGES.md).
 * A missing object means these defaults.
 */
export const IMAGE_DEFAULTS = Object.freeze({ max_bytes: 3145728, max_thumb_bytes: 307200, max_per_recipe: 24, types: Object.freeze(['image/jpeg', 'image/png', 'image/webp']) });

/** The access groups of GET /api/me `can` (docs/ACCESS.md section 1). */
export const GROUPS = Object.freeze(['read', 'add', 'modify', 'remove', 'note', 'ai', 'admin', 'shopping_read', 'shopping_write', 'meal_plan_read', 'meal_plan_write']);
/** The first days of the week the meal plan knows (GET /api/me `meal_plan.week_start`). */
export const WEEK_STARTS = Object.freeze(['monday', 'sunday', 'saturday']);
/** The AI features of GET /api/me `ai` (docs/SETTINGS.md `[ai.features]`). */
export const AI_FEATURES = Object.freeze(['ask', 'smart_scale', 'drafts', 'picture_gen', 'plan_suggest']);

const session = {
  // `local`: the session belongs to a local account (docs/LOGIN.md section 4), so "Change
  // password" applies to it
  user: null, csrf: null, admin: false, local: false, drafts: { ...DRAFT_DEFAULTS }, draftsFor: undefined, images: { ...IMAGE_DEFAULTS },
  // what the server reports (GET /api/me): `can` (what this visitor may do, one true/false per
  // access group), `access` ({ preset, login, levels }; null until /api/me answered, or from a
  // server older than the access rules), `ai` (which AI features are available) and `mcp`
  // ({ mode, token: one exists, connect: this visitor is shown "Connect an AI assistant" })
  can: derivedCan(null, null, false), access: null, ai: aiFrom(null), mcp: mcpFrom(null, null),
  // for an administrator: the newer yt-dlp release the last check found (GET /api/me
  // `ytdlp_update`), for the marker on Settings; null otherwise
  ytdlpUpdate: null,
  // the shopping lists (GET /api/me `shopping`: { enabled, unit_hint, offline }); off until the server says
  shopping: { enabled: false, unit_hint: 'off', offline: false },
  // the meal plan (GET /api/me `meal_plan`: { enabled, week_start, home_today, feed_enabled }); off until the server says
  mealPlan: { enabled: false, week_start: 'monday', home_today: false, feed_enabled: false },
  // true while the session is the one this browser saved, restored because the server gave no
  // answer (core/offline.js): it has no CSRF token, so nothing can be changed
  offline: false,
};

/**
 * What a visitor may do, worked out from the levels (docs/ACCESS.md section 2): used between two
 * /api/me answers, when the session changed here (a login through the form, a logout, a 401).
 * Without levels (no answer yet, or an older server) it is what the server did before the access
 * rules: everyone reads, logged-in users change things and use the AI, administrators administer.
 */
function derivedCan(levels, user, admin) {
  const out = {};
  for (const g of GROUPS) {
    const level = levels && typeof levels[g] === 'string' ? levels[g] : (g === 'read' ? 'anyone' : g === 'admin' ? 'admin' : 'user');
    out[g] = level === 'anyone' || (level === 'user' && !!user) || (level === 'admin' && !!user && !!admin);
  }
  return out;
}
/** `ai` of /api/me; a server without the field (older) offers what it has, as before the switches. */
function aiFrom(ai) {
  const out = {};
  for (const f of AI_FEATURES) out[f] = ai && typeof ai === 'object' ? ai[f] === true : true;
  return out;
}
/**
 * `mcp` of /api/me; a server without the field shows the dialog to logged-in users, as before.
 * `oidc`: assistants may also sign in with an account (docs/MCP.md); missing means no.
 */
function mcpFrom(mcp, user) {
  if (mcp && typeof mcp === 'object') return { mode: typeof mcp.mode === 'string' ? mcp.mode : 'read-write', token: mcp.token !== false, connect: mcp.connect === true, oidc: mcp.oidc === true, known: true };
  return { mode: 'read-write', token: true, connect: !!user, oidc: false, known: false };
}
/** `meal_plan` of /api/me; a server without it (older) has no plan. */
function mealPlanFrom(m) {
  const o = m && typeof m === 'object' ? m : {};
  return { enabled: o.enabled === true, week_start: WEEK_STARTS.includes(o.week_start) ? o.week_start : 'monday', home_today: o.home_today === true, feed_enabled: o.enabled === true && o.feed_enabled === true };
}
const listeners = { session: new Set(), connection: new Set(), data: new Set(), setup: new Set(), shopping: new Set() };
let connection = 'ok';
let authGen = 0;
let needsSetup = false;
let taxonomy = { tags: [], categories: [], groups: [] };
let taxonomyLoaded = false;

function emit(kind, value) {
  for (const fn of [...listeners[kind]]) {
    try { fn(value); } catch (e) { console.error(e); }
  }
}

/**
 * A snapshot of the session: `{ user, csrf, admin, drafts, draftsFor }`. `user` is the uid or
 * null when logged out. `drafts` is always a complete object (defaults filled in); `draftsFor`
 * is the uid the drafts object was loaded for (undefined if never loaded).
 * @returns {{ user: string|null, csrf: string|null, admin: boolean, drafts: typeof DRAFT_DEFAULTS, draftsFor: string|null|undefined }}
 */
export function getSession() {
  return { ...session, mealPlan: { ...session.mealPlan }, drafts: { ...session.drafts }, images: { ...session.images }, can: { ...session.can }, ai: { ...session.ai }, mcp: { ...session.mcp }, access: session.access ? { ...session.access, levels: { ...session.access.levels } } : null };
}

/**
 * The auth generation: a number that changes whenever who is logged in changes (a login, a
 * logout, a 401, another account). core/api.js keys its shared requests and its cache by it, so
 * an answer fetched for one account is never handed to a caller of another.
 * @returns {number}
 */
export const authGeneration = () => authGen;

/**
 * The logged-in uid, or null.
 * @returns {string|null}
 */
export const user = () => session.user;

/**
 * True when someone is logged in.
 * @returns {boolean}
 */
export const loggedIn = () => !!session.user;

/**
 * True when the logged-in user is an administrator.
 * @returns {boolean}
 */
export const isAdmin = () => !!session.user && session.admin;

/**
 * The CSRF token to send on writes (null when logged out).
 * @returns {string|null}
 */
export const csrf = () => session.csrf;

/**
 * True when the logged-in account is a local one (GET /api/me `local`): its password is kept by
 * this server and can be changed here. False for a directory (LDAP) user and for a visitor.
 * @returns {boolean}
 */
export const isLocal = () => !!session.user && session.local;

/**
 * Carry on with the new session the server started for this browser (PUT /api/me/password
 * answers `{ ok, csrf }` with a new session cookie): the same user, a new token. Listeners are
 * not told, because nothing about who is logged in or what they may do changed.
 * @param {string} token
 */
export function setCsrf(token) { if (session.user && token) session.csrf = token; }

/**
 * May this visitor use the access group (`read`, `add`, `modify`, `remove`, `note`, `ai`,
 * `admin`)? This is the server's answer (GET /api/me `can`), and what every control is shown by:
 * never "is someone logged in". The server still checks each request; a refusal means this
 * picture was out of date (core/api.js describeError then asks /api/me again).
 * @param {'read'|'add'|'modify'|'remove'|'note'|'ai'|'admin'} group
 * @returns {boolean}
 */
export const can = (group) => session.can[group] === true;

/**
 * Is this AI feature offered to this visitor: available on the server (GET /api/me `ai`:
 * switched on and set up) and the visitor may use the AI (`can.ai`)?
 * @param {'ask'|'smart_scale'|'drafts'|'picture_gen'} feature
 * @returns {boolean}
 */
export const aiOn = (feature) => session.ai[feature] === true && can('ai');

/**
 * Why this visitor is not offered an AI feature, or null when they are ({@link aiOn}):
 * `server`: it is switched off or not set up, for everybody (GET /api/me `ai`); `login`: it is
 * set up, and logging in would let this visitor use it (`can.ai`, the level of the access group
 * `ai`); `denied`: set up, but not for this visitor.
 * @param {'ask'|'smart_scale'|'drafts'|'picture_gen'} feature
 * @returns {'server'|'login'|'denied'|null}
 */
export function aiWhyNot(feature) {
  if (aiOn(feature)) return null;
  if (session.ai[feature] !== true) return 'server';
  return loginWouldHelp('ai') ? 'login' : 'denied';
}

/**
 * The shopping lists (GET /api/me `shopping`): `{ enabled, unit_hint, offline }`. Off when the
 * server does not say (an older server). `offline`: browsers may keep the page and the lists for
 * use without a connection (core/offline.js).
 * @returns {{ enabled: boolean, unit_hint: string, offline: boolean }}
 */
export const shopping = () => ({ ...session.shopping });

/**
 * May this visitor see the shopping lists: the switch is on and they have `shopping_read`.
 * @returns {boolean}
 */
export const shoppingOn = () => session.shopping.enabled && can('shopping_read');

/**
 * The meal plan (GET /api/me `meal_plan`): `{ enabled, week_start, home_today, feed_enabled }`,
 * `week_start` one of WEEK_STARTS, `home_today` the Today line on Home, `feed_enabled` the calendar
 * feed. Off when the server does not say (an older server).
 * @returns {{ enabled: boolean, week_start: 'monday'|'sunday'|'saturday', home_today: boolean, feed_enabled: boolean }}
 */
export const mealPlan = () => ({ ...session.mealPlan });

/**
 * May this visitor see the meal plan: the switch is on and they have `meal_plan_read`.
 * @returns {boolean}
 */
export const mealPlanOn = () => session.mealPlan.enabled && can('meal_plan_read');

/**
 * Is this the session the browser saved, restored because the server gave no answer when the
 * page started (core/api.js loadSession())? It shows who was logged in and what they may see,
 * but it has no CSRF token: nothing can be changed until the server answers GET /api/me again.
 * @returns {boolean}
 */
export const offlineSession = () => session.offline === true;

/**
 * May this visitor make a variation of a recipe (views/recipe-variation.js)? The AI drafts and
 * Ask features must be on and usable, and the visitor may add recipes (the variation is saved as
 * a new one).
 */
export const variationsOffered = () => aiOn('drafts') && aiOn('ask') && can('add');

/**
 * May this visitor turn an answer of Home's Ask into a draft (views/recipe-ask.js "Save as a
 * recipe")? The same rule as "From text" on the Add screen, and the visitor may add recipes.
 */
export const textDraftsOffered = () => aiOn('drafts') && can('add') && session.drafts.text !== false;

/**
 * Can anybody log in on this server (GET /api/me `access.login`)? True while unknown.
 * @returns {boolean}
 */
export const loginPossible = () => !session.access || session.access.login !== false;

/**
 * The level of an access group (`anyone`, `user`, `admin`, `off`), or null when the server did
 * not say. Tells "log in to do this" from "not available here".
 * @param {string} group
 * @returns {string|null}
 */
export const levelOf = (group) => (session.access && session.access.levels && session.access.levels[group]) || null;

/**
 * Would logging in (as somebody) let this visitor use the group? False when they may already,
 * when they are logged in, when nobody can log in, or when the group is off.
 * @param {string} group
 * @returns {boolean}
 */
export function loginWouldHelp(group) {
  if (can(group) || session.user || !loginPossible()) return false;
  const level = levelOf(group);
  return level == null || level === 'user' || level === 'admin';
}

/**
 * The login wall (a private server): this visitor may not read, so the page is only a login.
 * @returns {boolean}
 */
export const walled = () => !can('read');

/**
 * What the page knows about MCP: `{ mode: 'off'|'read-only'|'read-write', token: boolean (one
 * exists and is accepted; false while the shared token is switched off), connect: boolean (this
 * visitor is shown "Connect an AI assistant"), oidc: boolean (assistants may sign in with an
 * account) }`.
 * @returns {{ mode: string, token: boolean, connect: boolean, oidc: boolean }}
 */
export const mcp = () => ({ ...session.mcp });

/** Note that an MCP token exists now (it was generated in the dialog). */
export function setMcpToken(exists) { session.mcp = { ...session.mcp, token: !!exists }; }

/**
 * Set the session from a `/api/me` or `/api/login` body (`{ uid, csrf, admin, drafts? }`).
 * `drafts` is only replaced when the body is a `/api/me` answer (`fromMe: true`); a missing
 * `drafts` object there means all ways with the default limits. With `offline: true` the body is
 * the answer this browser saved, used because the server gave none (see offlineSession()).
 * Notifies onSession listeners.
 * @param {{ uid?: string|null, csrf?: string|null, admin?: boolean, drafts?: object }} body
 * @param {{ fromMe?: boolean, offline?: boolean }} [opts]
 */
export function setSession(body, { fromMe = false, offline = false } = {}) {
  const b = body || {};
  if ((b.uid || null) !== session.user) authGen += 1;
  session.user = b.uid || null;
  session.csrf = offline ? null : (b.csrf || null);
  session.offline = !!offline;
  session.admin = !!b.admin;
  session.local = !!session.user && b.local === true;
  if (fromMe) {
    session.drafts = { ...DRAFT_DEFAULTS, ...(b.drafts && typeof b.drafts === 'object' ? b.drafts : {}) };
    session.draftsFor = session.user;
    const im = b.images && typeof b.images === 'object' ? b.images : {};
    session.images = { ...IMAGE_DEFAULTS, ...im, types: Array.isArray(im.types) && im.types.length ? im.types : IMAGE_DEFAULTS.types };
    const acc = b.access && typeof b.access === 'object' ? b.access : null;
    session.access = acc ? { preset: acc.preset || null, login: acc.login !== false, levels: acc.levels && typeof acc.levels === 'object' ? { ...acc.levels } : {} } : null;
    session.can = b.can && typeof b.can === 'object'
      ? Object.fromEntries(GROUPS.map((g) => [g, b.can[g] === true]))
      : derivedCan(session.access && session.access.levels, session.user, session.admin);
    session.ai = aiFrom(b.ai);
    session.mcp = mcpFrom(b.mcp, session.user);
    session.ytdlpUpdate = session.admin && typeof b.ytdlp_update === 'string' ? b.ytdlp_update : null;
    session.shopping = { enabled: !!(b.shopping && b.shopping.enabled === true), unit_hint: (b.shopping && typeof b.shopping.unit_hint === 'string') ? b.shopping.unit_hint : 'off', offline: !!(b.shopping && b.shopping.enabled === true && b.shopping.offline === true) };
    session.mealPlan = mealPlanFrom(b.meal_plan);
  } else {
    // a login through the form: the levels are known, so what this user may do follows from them
    session.can = derivedCan(session.access && session.access.levels, session.user, session.admin);
    session.mcp = session.mcp.known ? { ...session.mcp, connect: session.mcp.mode !== 'off' && !!session.user } : mcpFrom(null, session.user);
  }
  checkQueueOwner();
  emit('session', getSession());
}

/**
 * The newer yt-dlp release Settings, Video import tools has just learnt of (null: none), so the
 * marker on Settings follows a check or an update without asking GET /api/me again.
 * @param {string|null} version
 */
export function setYtdlpUpdate(version) {
  const v = session.admin && typeof version === 'string' && version ? version : null;
  if (v === session.ytdlpUpdate) return;
  session.ytdlpUpdate = v;
  emit('session', getSession());
}

/** Called with the uid of a user whose session ends (onSessionEnd()). */
const endListeners = new Set();

/**
 * Listen for the end of a user's session: a logout (clearSession({ logout: true })) or the server
 * ending it (a 401, clearSession({ ended: true })). `fn` gets the uid of the user who was logged
 * in, before the session is cleared. Not called when the page only loses touch with the server.
 * @param {(uid: string) => void} fn
 * @returns {() => void} unsubscribe
 */
export function onSessionEnd(fn) {
  endListeners.add(fn);
  return () => endListeners.delete(fn);
}

/**
 * Forget the session (logged out, or a 401). Notifies onSession listeners. With `logout: true`
 * (the user logged out on purpose) the draft queue is dropped too; after a 401 it is only hidden
 * until the same user logs in again. `logout` and `ended` (the server ended the session: a 401)
 * tell onSessionEnd listeners whose session it was.
 * @param {{ logout?: boolean, ended?: boolean }} [opts]
 */
export function clearSession({ logout = false, ended = false } = {}) {
  if ((logout || ended) && session.user) {
    for (const fn of [...endListeners]) { try { fn(session.user); } catch (e) { console.error(e); } }
  }
  if (logout) checkQueueOwner({ logout: true });
  session.offline = false;
  if (!session.user && !session.csrf) return;
  if (session.user) authGen += 1;
  session.user = null; session.csrf = null; session.admin = false; session.local = false; session.ytdlpUpdate = null;
  // what a visitor without a login may do (a kiosk may still let them add)
  session.can = derivedCan(session.access && session.access.levels, null, false);
  session.mcp = session.mcp.known ? { ...session.mcp, connect: false } : mcpFrom(null, null);
  emit('session', getSession());
}

/**
 * Listen for session changes (login, logout, 401, CSRF refresh).
 * @param {(s: ReturnType<typeof getSession>) => void} fn
 * @returns {() => void} unsubscribe
 */
export function onSession(fn) {
  listeners.session.add(fn);
  return () => listeners.session.delete(fn);
}

/**
 * Is the server in setup mode (docs/SETUP_API.md section 2)? True once any API call answered 503
 * with the code `setup_required` (core/api.js notes it). main.js then shows the setup screen
 * and nothing else.
 * @returns {boolean}
 */
export const setupRequired = () => needsSetup;

/** Note that the server answered "not set up yet". Listeners are told the first time. */
export function setSetupRequired() {
  if (needsSetup) return;
  needsSetup = true;
  emit('setup');
}

/**
 * Be told when the server turns out to be in setup mode.
 * @param {() => void} fn
 * @returns {() => void} unsubscribe
 */
export function onSetupRequired(fn) {
  listeners.setup.add(fn);
  return () => listeners.setup.delete(fn);
}

/**
 * Connection state: 'ok', 'offline' (the browser says so) or 'unreachable' (a request failed
 * without an HTTP answer). core/api.js sets it; the shell shows a banner when it is not 'ok'.
 * @returns {'ok'|'offline'|'unreachable'}
 */
export const getConnection = () => connection;

/**
 * Set the connection state (see getConnection). Notifies onConnection listeners on change.
 * @param {'ok'|'offline'|'unreachable'} value
 */
export function setConnection(value) {
  if (value === connection) return;
  connection = value;
  emit('connection', value);
}

/**
 * Listen for connection state changes.
 * @param {(c: 'ok'|'offline'|'unreachable') => void} fn
 * @returns {() => void} unsubscribe
 */
export function onConnection(fn) {
  listeners.connection.add(fn);
  return () => listeners.connection.delete(fn);
}

/**
 * Tell the app that recipes changed (after a save, delete or sync): the shell reloads the
 * footer and the cached tag/category lists. Replaces the old `loadFilters()` calls.
 */
export function dataChanged() { emit('data'); }

/**
 * Listen for dataChanged().
 * @param {() => void} fn
 * @returns {() => void} unsubscribe
 */
export function onDataChanged(fn) {
  listeners.data.add(fn);
  return () => listeners.data.delete(fn);
}

/**
 * Tell the app that a shopping list may have changed: core/api.js says so after every change it
 * sent to the shopping API. The number on the top bar's cart is read again (core/shop-count.js).
 */
export function shoppingChanged() { emit('shopping'); }

/**
 * Listen for shoppingChanged().
 * @param {() => void} fn
 * @returns {() => void} unsubscribe
 */
export function onShoppingChanged(fn) {
  listeners.shopping.add(fn);
  return () => listeners.shopping.delete(fn);
}

/**
 * The cached tag and category lists (`{ tags: [{name, recipes}], categories: [...], groups: [...] }`),
 * as last loaded by api.loadTaxonomy(). `groups` are the tag groups in the definitions file's order
 * (`[{ name, tags: [names] }]`); empty when none is defined or the server knows none.
 * @returns {{ tags: Array<{name: string, recipes: number}>, categories: Array<{name: string, recipes: number}>, groups: Array<{name: string, tags: string[]}> }}
 */
export const getTaxonomy = () => taxonomy;

/**
 * Store the tag and category lists and the tag groups (used by api.loadTaxonomy()).
 * @param {{ tags: Array, categories: Array, groups?: Array }} t
 */
export function setTaxonomy(t) { taxonomy = { tags: t.tags || [], categories: t.categories || [], groups: t.groups || [] }; taxonomyLoaded = true; }

/**
 * Has getTaxonomy() been loaded at least once (it may be older than the last change; Home paints
 * with it and draws the filters again when the new lists differ)?
 * @returns {boolean}
 */
export const hasTaxonomy = () => taxonomyLoaded;

// ---- hand-offs between views ---------------------------------------------------------------
const DRAFT_KEY = 'simmer-pending-draft';
let pendingDraft = null;

/**
 * Hand a draft to the editor, then navigate to `#/new/type`. The editor takes it once with
 * takePendingDraft(). Also kept in sessionStorage so a reload in between does not lose it.
 * Shape: `{ draft, method, model, warnings, sourceLabel }`, where `draft` holds the form values
 * (`title, description, servings, prep_minutes, cook_minutes, source, tags, categories, body`),
 * `method` is the server's ('ai', 'structured_data') or 'scaled' for "Save as new recipe".
 * A new dish of the meal plan's suggestions adds `dish: true` and `plan: { day, servings, title }`
 * (day null: the shelf), which the editor plans once the recipe is saved (views/editor.js).
 * @param {{ draft: object, method?: string, model?: string|null, warnings?: string[], sourceLabel?: string, dish?: boolean, plan?: { day: string|null, servings: number|null, title: string } }} handoff
 */
export function setPendingDraft(handoff) {
  pendingDraft = handoff;
  try { sessionStorage.setItem(DRAFT_KEY, JSON.stringify(handoff)); } catch { /* storage unavailable */ }
}

/**
 * Take the pending draft (once): returns it and forgets it, or null.
 * @returns {{ draft: object, method?: string, model?: string|null, warnings?: string[], sourceLabel?: string }|null}
 */
export function takePendingDraft() {
  let d = pendingDraft;
  pendingDraft = null;
  try {
    if (!d) d = JSON.parse(sessionStorage.getItem(DRAFT_KEY) || 'null');
    sessionStorage.removeItem(DRAFT_KEY);
  } catch { /* storage unavailable */ }
  return d || null;
}

// ---- the draft queue (docs/DRAFTS.md) ----------------------------------
// Several recipes picked from one draft answer, drafted one at a time and checked one at a time in
// the editor. Only the state lives here; views/draft-queue.js drafts the items and drives the views.
const QUEUE_KEY = 'simmer-draft-queue';
const QUEUE_STATUSES = ['waiting', 'drafting', 'ready', 'failed', 'saved', 'skipped'];
let draftQueue;            // undefined: not read from sessionStorage yet; null: none
const queueListeners = new Set();

/**
 * The copy kept in sessionStorage: never picture data. A queue made from pictures is not stored at
 * all (its request is the pictures), so it lives in memory only. The queue carries its owner
 * (`user`), so a later reader can tell whose it is.
 */
function storedQueue(q) {
  if (!q || (q.request && q.request.source === 'image')) return null;
  return { user: q.user ?? null, queue: q };
}
const isObj = (x) => !!x && typeof x === 'object' && !Array.isArray(x);
const isChoice = (c) => isObj(c) && typeof c.title === 'string' && !!c.title.trim();
/**
 * Check a stored queue thoroughly; anything that does not look like what setDraftQueue() wrote
 * means no queue (the caller removes the key). Returns the queue or null.
 */
function validStoredQueue(s) {
  if (!isObj(s) || !isObj(s.queue)) return null;
  const q = s.queue;
  if (!isObj(q.request) || !['url', 'text'].includes(q.request.source)) return null;
  if (typeof q.id !== 'string' || !q.id) return null;
  if (!Array.isArray(q.choices) || !q.choices.length || !q.choices.every(isChoice)) return null;
  if (!Array.isArray(q.items) || !q.items.length) return null;
  for (const k of ['noun', 'way', 'sourceLabel']) if (typeof q[k] !== 'string') return null;
  for (const it of q.items) {
    if (!isObj(it) || !isChoice(it.choice) || !QUEUE_STATUSES.includes(it.status)) return null;
    if (it.answer != null && !(isObj(it.answer) && isObj(it.answer.draft))) return null;
    if (it.status === 'ready' && !it.answer) return null;
    for (const k of ['saved', 'edited', 'error']) if (it[k] != null && !isObj(it[k])) return null;
  }
  if (q.paused != null && !isObj(q.paused)) return null;
  if (!Number.isInteger(q.current) || q.current < 0 || q.current >= q.items.length) q.current = 0;
  q.user = typeof s.user === 'string' ? s.user : null;
  return q;
}
function readStoredQueue() {
  let raw = null;
  try { raw = sessionStorage.getItem(QUEUE_KEY); } catch { return null; }
  if (raw == null) return null;
  let q = null;
  try { q = validStoredQueue(JSON.parse(raw)); } catch { q = null; }
  if (!q) { try { sessionStorage.removeItem(QUEUE_KEY); } catch { /* storage unavailable */ } return null; }
  // a request that was running when the page went away is asked again
  for (const it of q.items) if (it.status === 'drafting') it.status = 'waiting';
  return q;
}
/** Forget the queue for good: memory, sessionStorage, listeners told (views/draft-queue.js then cancels its request). */
function dropDraftQueue() {
  const had = !!draftQueue;
  draftQueue = null;
  try { sessionStorage.removeItem(QUEUE_KEY); } catch { /* storage unavailable */ }
  if (had) for (const fn of [...queueListeners]) { try { fn(null); } catch (e) { console.error(e); } }
}
/**
 * After the session changed: a queue that belongs to someone else than the user now logged in is
 * dropped. Logged out (an expired session, a 401) only hides it until the same user logs in
 * again; logging out on purpose drops it (clearSession({ logout: true })).
 */
function checkQueueOwner({ logout = false } = {}) {
  if (logout) { draftQueue = draftQueue || null; dropDraftQueue(); return; }
  if (draftQueue === undefined) return;   // read (and checked) on first use
  if (draftQueue && session.user && draftQueue.user !== session.user) dropDraftQueue();
}

/**
 * The draft queue, or null. Shape: `{ id, user, request, sourceLabel, way, noun, choices, items: [{ choice,
 * status: 'waiting'|'drafting'|'ready'|'failed'|'saved'|'skipped', answer?, error?, saved?, edited? }],
 * current, mode, paused? }`. `user` is whose queue it is (only that user sees it); `request` is the
 * original draft request without `choices`/`pick`; `choices` all the choices of the answer;
 * `current` the item index shown in the editor; `mode` 'editing' while the editor shows the
 * queue's current item; `paused` ({ status, message }) while drafting waits for the user (offline,
 * or logged out).
 * Treat the object as read-only and change it with setDraftQueue()/updateDraftQueue().
 * @returns {object|null}
 */
export function getDraftQueue() {
  if (draftQueue === undefined) draftQueue = readStoredQueue();
  const q = draftQueue;
  if (!q) return null;
  if (q.user !== session.user) {
    // someone else is logged in: the queue is gone for good; logged out: hidden for now
    if (session.user) dropDraftQueue();
    return null;
  }
  return q;
}

/**
 * Replace the draft queue (null ends it), keep a copy in sessionStorage (try/catch: failure means
 * memory only) and notify onDraftQueue listeners. A new queue belongs to the user logged in now.
 * @param {object|null} q
 */
export function setDraftQueue(q) {
  draftQueue = q || null;
  if (draftQueue && draftQueue.user === undefined) draftQueue.user = session.user;
  try {
    const s = storedQueue(draftQueue);
    if (s) sessionStorage.setItem(QUEUE_KEY, JSON.stringify(s));
    else sessionStorage.removeItem(QUEUE_KEY);
  } catch { /* storage unavailable or full: memory only */ }
  for (const fn of [...queueListeners]) { try { fn(draftQueue); } catch (e) { console.error(e); } }
}

/**
 * Change the queue in place with `fn(queue)` and store it (nothing happens without a queue).
 * @param {(q: object) => void} fn
 */
export function updateDraftQueue(fn) {
  const q = getDraftQueue();
  if (!q) return;
  fn(q);
  setDraftQueue(q);
}

/**
 * Listen for draft queue changes.
 * @param {(q: object|null) => void} fn
 * @returns {() => void} unsubscribe
 */
export function onDraftQueue(fn) {
  queueListeners.add(fn);
  return () => queueListeners.delete(fn);
}
