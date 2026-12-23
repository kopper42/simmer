// Hash router: the route table, the route guard for slow responses, leave() blocking for
// unsaved changes, document titles, focus moved to the page heading after navigation, and
// scroll restoration (top for a new page, the old position for back/forward).
//
// A view module exports `async function show(ctx)` with ctx = { main, params, query, current,
// route } and may export `leave({ unload })` (return false to stay) and `update(ctx)` (called
// instead of show() when only the query of the same route changed, e.g. the home search, or a
// param the route names in `inPlace`, e.g. the section of the settings). After update() the
// router does not scroll or move the focus: the view does what fits the change.

import { setKids, el } from './dom.js';
import * as state from './state.js';
import { closeAllModals, errorBanner, loading, skeleton } from './ui.js';

/**
 * @typedef {Object} Route
 * @property {string} name        stable route name
 * @property {RegExp} re          matched against the path part of the hash (after "#", before "?")
 * @property {string[]} keys      names of the capture groups, in order
 * @property {string} view        module under js/views/ (without .js)
 * @property {string} title       default document title ('' = just "Simmer")
 * @property {string} [needs]     the access group the page needs besides `read` (GET /api/me `can`):
 *                               a visitor who may not goes to #/login?next=… when logging in
 *                               would help, and is told that it is not available otherwise
 * @property {'full'|'bare'|'none'} [chrome]  'bare' hides the top bar, 'none' also the footer
 * @property {object} [extra]     fixed params merged into ctx.params
 * @property {string[]} [inPlace] params whose change the view's update() handles, like a change
 *                               of the query: the page is not built again for it
 * @property {'shopping'|'meal_plan'} [feature] a switch of the server the page needs (GET /api/me
 *                               `shopping.enabled`, `meal_plan.enabled`; FEATURES below): while it is
 *                               off the page says so, whoever the visitor is
 */

/** The route table, in match order. */
export const ROUTES = Object.freeze([
  { name: 'home', re: /^\/$/, keys: [], view: 'home', title: '' },
  { name: 'recipe', re: /^\/r\/([^/]+)$/, keys: ['id'], view: 'recipe', title: 'Recipe' },
  { name: 'edit', re: /^\/r\/([^/]+)\/edit$/, keys: ['id'], view: 'editor', title: 'Edit recipe', needs: 'modify' },
  { name: 'cook', re: /^\/r\/([^/]+)\/cook$/, keys: ['id'], view: 'cook-mode', title: 'Cook', chrome: 'none' },
  // a temporary variation, kept only in this browser (core/once.js): no `needs`, whoever has the
  // entry may see it; `id` is the original's
  { name: 'once', re: /^\/r\/([^/]+)\/once\/([^/]+)$/, keys: ['id', 'key'], view: 'recipe-once', title: 'Temporary variation' },
  { name: 'once-cook', re: /^\/r\/([^/]+)\/once\/([^/]+)\/cook$/, keys: ['id', 'key'], view: 'cook-mode', title: 'Cook', chrome: 'none' },
  { name: 'add', re: /^\/new$/, keys: [], view: 'add', title: 'Add a recipe', needs: 'add' },
  { name: 'new-type', re: /^\/new\/type$/, keys: [], view: 'editor', title: 'New recipe', needs: 'add' },
  { name: 'new-way', re: /^\/new\/(url|text|picture)$/, keys: ['way'], view: 'add', title: 'Add a recipe', needs: 'add' },
  { name: 'login', re: /^\/login$/, keys: [], view: 'login', title: 'Log in', chrome: 'bare' },
  { name: 'library', re: /^\/library$/, keys: [], view: 'library', title: 'Library' },
  { name: 'diagnostics', re: /^\/diagnostics$/, keys: [], view: 'library', title: 'Library', extra: { section: 'diagnostics' } },
  { name: 'import', re: /^\/import$/, keys: [], view: 'import', title: 'Import', needs: 'add' },
  // #/settings/people is one section of the settings; #/settings is the page with no section
  // chosen (views/settings.js). The view switches sections itself and sets the title for each.
  { name: 'settings', re: /^\/settings(?:\/([^/]+))?$/, keys: ['section'], view: 'settings', title: 'Settings', needs: 'admin', inPlace: ['section'] },
  // the shopping lists (views/shopping-*.js): #/shopping is the default list, #/shopping/<id> one list
  // #/shopping/staples, /aisles and /foods are the three sections of "Staples and aisles"
  // (views/shopping-staples.js); the view switches between them itself
  { name: 'shopping-staples', re: /^\/shopping\/(staples|aisles|foods)$/, keys: ['section'], view: 'shopping-staples', title: 'Staples and aisles', needs: 'shopping_read', feature: 'shopping', inPlace: ['section'] },
  { name: 'shopping', re: /^\/shopping(?:\/([^/]+))?$/, keys: ['list'], view: 'shopping-list', title: 'Shopping list', needs: 'shopping_read', feature: 'shopping' },
  // the meal plan (views/meal-plan.js): #/plan is the week of today, #/plan/<yyyy-mm-dd> the week
  // that holds that day; the view moves between weeks itself
  { name: 'plan', re: /^\/plan(?:\/(\d{4}-\d{2}-\d{2}))?$/, keys: ['day'], view: 'meal-plan', title: 'Meal plan', needs: 'meal_plan_read', feature: 'meal_plan', inPlace: ['day'] },
  { name: 'styleguide', re: /^\/styleguide$/, keys: [], view: 'styleguide', title: 'Style guide' },
]);

/**
 * Links to routes (always use these; ids are URI-encoded).
 */
export const link = Object.freeze({
  home: (query) => '#/' + (query && Object.keys(query).length ? '?' + new URLSearchParams(query) : ''),
  recipe: (id) => '#/r/' + encodeURIComponent(id),
  edit: (id) => '#/r/' + encodeURIComponent(id) + '/edit',
  cook: (id) => '#/r/' + encodeURIComponent(id) + '/cook',
  once: (id, key) => '#/r/' + encodeURIComponent(id) + '/once/' + encodeURIComponent(key),
  onceCook: (id, key) => '#/r/' + encodeURIComponent(id) + '/once/' + encodeURIComponent(key) + '/cook',
  add: (way) => (way ? '#/new/' + way : '#/new'),
  login: (next) => '#/login' + (next ? '?next=' + encodeURIComponent(next) : ''),
  library: () => '#/library',
  settings: (section) => '#/settings' + (section ? '/' + encodeURIComponent(section) : ''),
  import: () => '#/import',
  shopping: (list) => '#/shopping' + (list ? '/' + encodeURIComponent(list) : ''),
  staples: (section) => '#/shopping/' + (section || 'staples'),
  plan: (day) => '#/plan' + (day ? '/' + encodeURIComponent(day) : ''),
});

/**
 * The switches of the server a route can need (`feature`): whether it is on, and what the page
 * says while it is off.
 */
const FEATURES = Object.freeze({
  shopping: { on: () => state.shopping().enabled, off: 'The shopping lists are switched off on this server. An administrator can switch them on in Settings.' },
  meal_plan: { on: () => state.mealPlan().enabled, off: 'The meal plan is switched off on this server. An administrator can switch it on in Settings.' },
});

const loaders = {
  home: () => import('../views/home.js'),
  recipe: () => import('../views/recipe.js'),
  editor: () => import('../views/editor.js'),
  'cook-mode': () => import('../views/cook-mode.js'),
  'recipe-once': () => import('../views/recipe-once.js'),
  add: () => import('../views/add.js'),
  login: () => import('../views/login.js'),
  library: () => import('../views/library.js'),
  settings: () => import('../views/settings.js'),
  import: () => import('../views/import.js'),
  'shopping-list': () => import('../views/shopping-list.js'),
  'shopping-staples': () => import('../views/shopping-staples.js'),
  'meal-plan': () => import('../views/meal-plan.js'),
  styleguide: () => import('../views/styleguide.js'),
};

/**
 * Start loading the module of the route that `hash` names, before start() (main.js calls this
 * while GET /api/me is on its way, so the first page does not wait for the two one after the
 * other). With `prefetch`, a module that exports `prefetch({ params, query })` is asked to start
 * its first request too; its show() uses the answer only if it still fits (main.js passes it only
 * where this visitor could read the recipes last time). Never throws: render() loads the module
 * again and says so when it cannot be loaded.
 * @param {string} [hash]
 * @param {{ prefetch?: boolean }} [opts]
 */
export function preload(hash = location.hash, { prefetch = false } = {}) {
  const m = match(hash);
  if (!m) return;
  loaders[m.route.view]().then((mod) => {
    if (prefetch && typeof mod.prefetch === 'function') mod.prefetch({ params: m.params, query: m.query });
  }).catch(() => { /* see above */ });
}

let main = null;
let seq = 0;
let currentView = null;   // { route, params, query, module, hash }
let subject = null;       // what the page shown is about, when it is one recipe or one list (setSubject)
let lastHash = null;
let navCounter = 0;
let entryId = null;       // history entry of the page shown (for scroll restoration)
const sessionTag = Date.now().toString(36);
const scrollByEntry = new Map();
const routeListeners = new Set();

/**
 * Split a hash ("#/r/x?a=1") into `{ path: '/r/x', query: { a: '1' } }`.
 * @param {string} hash
 * @returns {{ path: string, query: Object<string,string> }}
 */
export function parseHash(hash) {
  const h = (hash || '').replace(/^#/, '') || '/';
  const q = h.indexOf('?');
  const path = q >= 0 ? h.slice(0, q) : h;
  const query = Object.fromEntries(new URLSearchParams(q >= 0 ? h.slice(q + 1) : ''));
  return { path: path || '/', query };
}

/**
 * The route and params for a hash, or null when nothing matches.
 * @param {string} hash
 * @returns {{ route: Route, params: Object<string,string>, query: Object<string,string> }|null}
 */
export function match(hash) {
  const { path, query } = parseHash(hash);
  for (const route of ROUTES) {
    const m = path.match(route.re);
    if (!m) continue;
    const params = { ...(route.extra || {}) };
    route.keys.forEach((k, i) => {
      if (m[i + 1] === undefined) return; // an optional part that is not there
      try { params[k] = decodeURIComponent(m[i + 1]); } catch { params[k] = m[i + 1]; }
    });
    return { route, params, query };
  }
  return null;
}

/**
 * Set the document title: "Garlic Pasta · Simmer", or "Simmer" for an empty title.
 * @param {string} [title]
 */
export function setTitle(title) {
  document.title = title ? `${title} · Simmer` : 'Simmer';
}

/**
 * Say what the page shown is about, once it is known: one recipe or one shopping list, with its
 * name and the hash that opens it. "Open on phone" (views/share.js) offers a code for it. Every
 * navigation forgets it, so a view calls this where it calls setTitle(); a page about nothing in
 * particular never calls it.
 * @param {{ kind: 'recipe'|'list', name: string, hash: string }|null} s
 */
export function setSubject(s) {
  subject = s && s.name && s.hash ? { kind: s.kind, name: s.name, hash: s.hash } : null;
}

/**
 * Navigate to a hash. With `replace: true` the current history entry is replaced (no new
 * Back step), e.g. for redirects and as-you-type search.
 * @param {string} hash e.g. link.recipe(id)
 * @param {{ replace?: boolean }} [opts]
 */
export function navigate(hash, opts = {}) {
  if (!hash.startsWith('#')) hash = '#' + hash;
  if (hash === location.hash || (hash === '#/' && !location.hash)) { render(); return; }
  if (opts.replace) {
    history.replaceState(null, '', hash);
    render();
  } else {
    location.hash = hash;
  }
}

/**
 * Change the query of the current route (e.g. the home search) without a new history entry.
 * Keys with empty values are removed. Calls the view's update(ctx) if it has one, else show().
 * @param {Object<string,string|null|undefined>} changes
 * @param {{ push?: boolean }} [opts] push a new history entry instead of replacing
 */
export function setQuery(changes, opts = {}) {
  const { path, query } = parseHash(location.hash);
  const q = { ...query, ...changes };
  for (const k of Object.keys(q)) if (q[k] == null || q[k] === '') delete q[k];
  const s = new URLSearchParams(q).toString();
  navigate('#' + path + (s ? '?' + s : ''), { replace: !opts.push });
}

/** Render the current route again (e.g. "Reload" after a conflict). */
export function reload() { render({ force: true }); }

/**
 * The current route: `{ name, params, query, hash, subject }` (null before the first render).
 * `subject` is what the view said the page is about (setSubject), or null.
 * @returns {{ name: string, params: object, query: object, hash: string, subject: { kind: 'recipe'|'list', name: string, hash: string }|null }|null}
 */
export function current() {
  return currentView ? { name: currentView.route.name, params: currentView.params, query: currentView.query, hash: currentView.hash, subject } : null;
}

/**
 * Listen for route changes (after a view's show() started). The shell uses it to mirror the
 * home search query into the search field.
 * @param {(r: ReturnType<typeof current>) => void} fn
 * @returns {() => void} unsubscribe
 */
export function onRoute(fn) {
  routeListeners.add(fn);
  return () => routeListeners.delete(fn);
}

/**
 * A guard for async work: returns a function that is true until the next navigation. (Views
 * get one as ctx.current; use this for work started outside show().)
 * @returns {() => boolean}
 */
export function guard() { const mine = seq; return () => mine === seq; }

// Each history entry gets an id in history.state: an entry that already has one was reached by
// Back/Forward (restore its scroll position), a new one starts at the top.
function entryIndex() {
  const st = history.state;
  if (st && typeof st.simmerNav === 'string') return { idx: st.simmerNav, traversal: true };
  navCounter += 1;
  const idx = sessionTag + '-' + navCounter;
  try { history.replaceState({ ...(st || {}), simmerNav: idx }, ''); } catch { /* ignore */ }
  return { idx, traversal: false };
}

async function askLeave(unload) {
  const mod = currentView && currentView.module;
  if (!mod || typeof mod.leave !== 'function') return true;
  try {
    const ok = await mod.leave({ unload });
    return ok !== false;
  } catch (e) {
    console.error(e);
    return true;
  }
}

async function render({ force = false, first = false } = {}) {
  const hash = location.hash || '#/';
  if (!hash.startsWith('#/')) return; // in-page anchors such as the skip link
  // leave() of the current view (unsaved changes)
  if (currentView && hash !== currentView.hash && !force) {
    const prevHash = currentView.hash;
    const ok = await askLeave(false);
    if (!ok) {
      if (location.hash !== prevHash) history.replaceState(history.state, '', prevHash);
      return;
    }
    if ((location.hash || '#/') !== hash) return; // another navigation happened meanwhile
  }
  const { idx, traversal } = entryIndex();
  entryId = idx;
  // the position to go back to is read now: while the view loads, the page under the window gets
  // shorter (the loading skeleton) and the scroll listener would note that as this entry's position
  const y = traversal ? scrollByEntry.get(idx) || 0 : 0;

  let m = match(hash);
  if (!m) m = { route: { name: 'not-found', view: null, title: 'Not found', keys: [] }, params: {}, query: {} };
  const { route, params, query } = m;

  // The rules (GET /api/me `can`): every page but the login needs `read` (the login wall of a
  // private server), and some need a further group. Where logging in would help, the visitor
  // goes to the login and comes back here afterwards (shared links and QR codes too).
  const walled = state.walled();
  // a page whose switch is off on the server says so (behind the login wall the login comes first)
  const feature = route.feature ? FEATURES[route.feature] : null;
  const switchedOff = !walled && !!feature && !feature.on();
  const lacks = route.name === 'login' || switchedOff ? null : walled ? 'read' : route.needs && !state.can(route.needs) ? route.needs : null;
  document.documentElement.toggleAttribute('data-wall', walled);
  if (lacks && state.loginWouldHelp(lacks)) {
    navigate(link.login(hash === '#/' || hash === '#' ? '' : hash), { replace: true });
    return;
  }

  closeAllModals();
  const fixed = (p) => JSON.stringify(Object.entries(p).filter(([k]) => !(route.inPlace || []).includes(k)));
  const sameView = currentView && currentView.route.name === route.name && fixed(currentView.params) === fixed(params);
  seq += 1;
  const mine = seq;
  const ctxCurrent = () => mine === seq;
  // behind the login wall the login page keeps the top bar (wordmark and menu: Theme, Log in)
  document.documentElement.dataset.chrome = route.name === 'login' && walled ? 'wall' : route.chrome || 'full';
  document.documentElement.dataset.route = route.name;
  setTitle(route.title);
  subject = null;
  lastHash = hash;

  if (switchedOff) {
    setTitle('Not available');
    currentView = { route, params, query, module: null, hash };
    for (const fn of [...routeListeners]) { try { fn(current()); } catch (e) { console.error(e); } }
    setKids(main, notAllowed(null, feature.off));
    afterShow({ first, y });
    return;
  }

  if (lacks) {
    setTitle('Not available');
    currentView = { route, params, query, module: null, hash };
    for (const fn of [...routeListeners]) { try { fn(current()); } catch (e) { console.error(e); } }
    setKids(main, notAllowed(lacks));
    afterShow({ first, y });
    return;
  }

  if (!route.view) {
    currentView = { route, params, query, module: null, hash };
    setKids(main, notFound());
    afterShow({ first, y });
    return;
  }

  let mod;
  try {
    mod = await loaders[route.view]();
  } catch (e) {
    console.error(e);
    if (!ctxCurrent()) return;
    currentView = { route, params, query, module: null, hash };
    setKids(main, el('div', { class: 'page' }, errorBanner(Object.assign(new Error('This page could not be loaded. Reload the page to try again.'), { status: -1 }))));
    return;
  }
  if (!ctxCurrent()) return;
  const ctx = { main, params, query, current: ctxCurrent, route: route.name };
  const useUpdate = sameView && !force && typeof mod.update === 'function' && currentView.module === mod;
  currentView = { route, params, query, module: mod, hash };
  for (const fn of [...routeListeners]) { try { fn(current()); } catch (e) { console.error(e); } }
  if (useUpdate) {
    try { await mod.update(ctx); } catch (e) { reportViewError(e, ctxCurrent); }
    return;
  }
  if (!sameView) setKids(main, loading('Loading…', skeleton('title'), skeleton('text', { lines: 4 })));
  try {
    await mod.show(ctx);
  } catch (e) {
    reportViewError(e, ctxCurrent);
  }
  if (!ctxCurrent()) return;
  afterShow({ first, y });
}

function reportViewError(e, isCurrent) {
  console.error(e);
  if (!isCurrent()) return;
  setKids(main, el('div', { class: 'page' }, errorBanner(e.status != null ? e : Object.assign(new Error('Something went wrong showing this page. Reload the page to try again.'), { status: -1 }))));
}

function afterShow({ first, y }) {
  // scroll: the old position on back/forward (read by render() before the view was shown), else the top
  window.scrollTo(0, y);
  // focus: the page heading, unless the user is typing somewhere outside the page (search) or
  // the view focused a control itself; not on the very first load
  if (first) return;
  const a = document.activeElement;
  const keep = a && a !== document.body && a.isConnected && (!main.contains(a) || a.matches('input, textarea, select, [contenteditable]'));
  if (keep) return;
  const h = main.querySelector('h1');
  if (h) {
    if (!h.hasAttribute('tabindex')) h.setAttribute('tabindex', '-1');
    h.focus({ preventScroll: true });
  } else {
    main.focus({ preventScroll: true });
  }
}

const LACKS = Object.freeze({
  read: 'read the recipes', add: 'add recipes', modify: 'change recipes', remove: 'delete recipes', note: 'add notes', ai: 'use the AI features', admin: 'open this page',
  shopping_read: 'see the shopping lists', meal_plan_read: 'see the meal plan',
});
/** The page for a route this visitor may not use, where logging in would not help (`message`: a reason of its own). */
function notAllowed(group, message) {
  const off = state.levelOf(group) === 'off';
  const what = LACKS[group] || 'do this';
  const why = message ? message : off ? `This is switched off on this server: nobody may ${what} here.`
    : state.loggedIn() ? `Only an administrator may ${what} on this server.`
    : `You may not ${what} on this server, and logging in is not set up.`;
  return el('div', { class: 'page' }, el('div', { class: 'empty-state not-allowed' },
    el('h1', { tabindex: '-1' }, 'Not available'),
    el('p', {}, why),
    state.can('read') ? el('div', { class: 'btn-row' }, el('a', { class: 'btn btn-primary', href: '#/' }, 'All recipes')) : null));
}

function notFound() {
  return el('div', { class: 'page' }, el('div', { class: 'empty-state' },
    el('h1', { tabindex: '-1' }, 'Page not found'),
    el('p', {}, 'There is nothing at this address.'),
    el('div', { class: 'btn-row' }, el('a', { class: 'btn btn-primary', href: '#/' }, 'All recipes'))));
}

/**
 * Start routing: render the current hash now and on every hashchange. Asks the current view's
 * leave({ unload: true }) before the tab is closed or reloaded.
 * @param {HTMLElement} mainEl the <main> element views render into
 * @returns {Promise<void>} resolves when the first view's show() finished
 */
export function start(mainEl) {
  main = mainEl;
  if ('scrollRestoration' in history) history.scrollRestoration = 'manual';
  window.addEventListener('hashchange', () => { render(); });
  // When the login wall comes or goes under the page (a private server: a logout, a 401, a
  // session that ended), show the route again, which applies the rules: the login, with the
  // way back to this page. Other changes of what the visitor may do are the views' business
  // (they follow state.onSession), so that unsaved work on a page is not thrown away.
  let wasWalled = state.walled();
  state.onSession(() => {
    const now = state.walled();
    if (now === wasWalled) return;
    wasWalled = now;
    if (currentView && currentView.route.name !== 'login') render({ force: true });
    else document.documentElement.toggleAttribute('data-wall', now);
  });
  let scrollTimer = null;
  window.addEventListener('scroll', () => {
    const id = entryId;
    clearTimeout(scrollTimer);
    scrollTimer = setTimeout(() => { if (id === entryId) scrollByEntry.set(id, window.scrollY); }, 80);
  }, { passive: true });
  window.addEventListener('beforeunload', (e) => {
    const mod = currentView && currentView.module;
    if (mod && typeof mod.leave === 'function') {
      let ok = true;
      try { ok = mod.leave({ unload: true }) !== false; } catch { ok = true; }
      if (!ok) { e.preventDefault(); e.returnValue = ''; }
    }
  });
  return render({ first: true });
}
