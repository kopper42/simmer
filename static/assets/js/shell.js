// The shell around every screen: top bar (wordmark, search, "Add recipe" and the menu behind the
// hamburger icon; on phones "Add recipe" is a round + in the bar), the footer (recipe count and
// sync state, linking to Library), the skip link and the connection banner. Views never touch
// these elements. It also starts the colour theme (core/themes.js).
//
// The menu is there for everyone, in the same place with the same icon. Each item is shown by
// what the server says this visitor may do (GET /api/me: `can`, `access`, `mcp`; core/state.js),
// never by "is someone logged in": Library and "Open on phone" need `can.read`, Settings `can.admin`,
// "Connect an AI assistant" `mcp.connect`, "Log in" `access.login`, "Change password" a session
// of a local account (`local`; a directory user's password is not kept here). "Add recipe" follows
// `can.add`, so it shows in a kiosk where anyone may add. "Shopping list" (an icon link in the bar
// from 600px, and an item of the menu) follows `shopping.enabled` and `can.shopping_read`; both
// carry the number of lines still to buy on the default list, when there are any
// (core/shop-count.js). "Meal plan" (a calendar icon left of the cart from 600px, and an item of
// the menu above "Shopping list") follows `meal_plan.enabled` and `can.meal_plan_read`. Behind the
// login wall of a private server (`can.read` false) the bar is the wordmark and the menu with
// Theme and Log in.
//
// "Start a timer" (views/timer-new.js) is an icon button in the bar for everyone who may read.
// Under 360px the bar has no room for it (CSS hides it), so the menu has it as an item there.
//
// "Install app" follows what the browser allows (core/install.js), for every visitor, also behind
// the login wall: where Chrome, Edge or Samsung Internet offer their own install dialog it opens
// that, and on an iPhone or iPad it opens a sheet with the Share, "Add to Home Screen" steps
// (views/install.js). Other browsers and the installed app itself do not show it.

import { el, setKids, debounce } from './core/dom.js';
import { icon } from './core/icons.js';
import { api, loadSession, describeError } from './core/api.js';
import * as state from './core/state.js';
import * as router from './core/router.js';
import { button, menu, banner, errorBanner, toast, withModule } from './core/ui.js';
import { plural, fmtDateTime } from './core/format.js';
import { initTheme } from './core/themes.js';
import * as offline from './core/offline.js';
import * as shopCount from './core/shop-count.js';
// loaded with the page, so the browser's `beforeinstallprompt` event is not missed
import * as install from './core/install.js';
import * as once from './core/once.js';

// The menu's dialogs are loaded when they are opened: few visits use them, and "Open on phone"
// brings a 57 KB encoder (core/ui.js withModule tells the visitor when one cannot be loaded).
const loadShare = () => import('./views/share.js');
const loadMcp = () => import('./views/mcp-connect.js');
const loadTheme = () => import('./views/theme-picker.js');
const loadPassword = () => import('./views/password.js');
const loadTimer = () => import('./views/timer-new.js');
const openQrDialog = () => withModule(loadShare, (m) => m.openQrDialog());
const openMcpDialog = () => withModule(loadMcp, (m) => m.openMcpDialog());
const openThemeDialog = () => withModule(loadTheme, (m) => m.openThemeDialog());
const openChangePasswordDialog = () => withModule(loadPassword, (m) => m.openChangePasswordDialog());
const openTimerDialog = () => withModule(loadTimer, (m) => m.openTimerDialog());

// Below this width the timer button does not fit in the bar (css/components.css hides it there)
// and is an item of the menu instead.
const NARROW = window.matchMedia('(max-width: 359px)');

let parts = null;

/**
 * The top bar's back arrow. A page says where "back" leads with a `.back-link` (ui.js pageHead, or
 * its own); the bar shows that link as an arrow before the wordmark, with the link's text as its
 * name, and the link itself is taken off the page (`is-lifted`, base.css). Of several, the one the
 * page's own CSS shows counts (Settings on a phone: "Settings" inside a section, not "All recipes").
 * Without a top bar (data-chrome none or bare) the link stays where the page put it.
 * @param {HTMLElement} main
 * @param {HTMLElement} topbar
 * @param {HTMLAnchorElement} btn
 */
function watchBack(main, topbar, btn) {
  const sync = () => {
    const links = [...main.querySelectorAll('.back-link')];
    const chrome = document.documentElement.dataset.chrome;
    let src = null;
    if (links.length && chrome !== 'none' && chrome !== 'bare') {
      for (const a of links) a.classList.remove('is-lifted');
      src = links.find((a) => a.getClientRects().length) || null;
      if (src) for (const a of links) a.classList.add('is-lifted');
    } else for (const a of links) a.classList.remove('is-lifted');
    const label = src ? src.textContent.trim() : '';
    const href = src ? src.getAttribute('href') : null;
    if (btn.hidden === !src && (!src || (btn.getAttribute('href') === href && btn.getAttribute('aria-label') === label))) return;
    btn.hidden = !src;
    topbar.classList.toggle('has-back', !!src);
    if (src) { btn.setAttribute('href', href); btn.setAttribute('aria-label', label); btn.title = label; }
  };
  if (typeof MutationObserver === 'undefined') return;
  new MutationObserver(sync).observe(main, { childList: true, subtree: true, attributes: true, attributeFilter: ['href', 'hidden', 'data-chosen'] });
  new MutationObserver(sync).observe(document.documentElement, { attributes: true, attributeFilter: ['data-chrome'] });
  let queued = false;
  window.addEventListener('resize', () => { if (queued) return; queued = true; requestAnimationFrame(() => { queued = false; sync(); }); });
  sync();
}

/**
 * Build the shell into index.html's placeholders (#topbar, #footer, #global-banners) and wire
 * it to the session, the router and the connection state. Called once by main.js before the
 * router starts.
 */
export function initShell() {
  const topbar = document.getElementById('topbar');
  const footer = document.getElementById('footer');
  const banners = document.getElementById('global-banners');
  const mainEl = document.getElementById('main');

  // skip link: focus <main> without touching the hash (the router owns the hash)
  document.querySelector('.skip-link')?.addEventListener('click', (e) => { e.preventDefault(); mainEl.focus(); });

  // --- search ---
  const q = el('input', { id: 'q', class: 'input', type: 'search', name: 'q', autocomplete: 'off', enterkeyhint: 'search', placeholder: 'Search recipes, ingredients, steps', 'aria-label': 'Search recipes' });
  let pushed = null; // the last query the search field itself put into the URL
  const runSearch = debounce(() => {
    const v = q.value.trim();
    pushed = v;
    const r = router.current();
    if (r && r.name === 'home') router.setQuery({ q: v });
    else if (v) router.navigate(router.link.home({ q: v }));
  }, 250);
  q.addEventListener('input', runSearch);
  const form = el('form', { class: 'topbar-search', role: 'search', 'aria-label': 'Recipes', onsubmit: (e) => { e.preventDefault(); runSearch(); runSearch.flush(); } },
    el('div', { class: 'input-wrap' }, icon('search'), q));
  const searchToggle = button({ label: 'Search', icon: 'search', iconOnly: true, variant: 'quiet', class: 'search-toggle', attrs: { 'aria-expanded': 'false', 'aria-controls': 'q' } });
  const searchClose = button({ label: 'Close search', icon: 'back', iconOnly: true, variant: 'quiet', class: 'search-close' });
  const openSearch = () => { topbar.classList.add('is-searching'); searchToggle.setAttribute('aria-expanded', 'true'); q.focus(); };
  const closeSearch = () => { topbar.classList.remove('is-searching'); searchToggle.setAttribute('aria-expanded', 'false'); searchToggle.focus(); };
  searchToggle.addEventListener('click', openSearch);
  searchClose.addEventListener('click', closeSearch);
  q.addEventListener('keydown', (e) => { if (e.key === 'Escape' && topbar.classList.contains('is-searching')) closeSearch(); });
  document.addEventListener('keydown', (e) => typeToSearch(e, { q, form, searchToggle, openSearch }));

  // the main menu; #account keeps its name (and data-user) from the account control it replaces
  const account = el('div', { id: 'account', class: 'account main-menu' });
  // one control at every width: on phones the label is hidden and the name comes from aria-label
  const addBtn = button({ label: 'Add recipe', icon: 'plus', variant: 'primary', href: '#/new', class: 'add-recipe', attrs: { 'aria-label': 'Add recipe', title: 'Add recipe' } });
  // the shopping list: an icon in the bar from 600px, named by its tooltip (on a phone the bar has
  // no room left: it is in the menu)
  const shopLink = button({ label: 'Shopping list', icon: 'cart', iconOnly: true, variant: 'quiet', href: router.link.shopping(), class: 'shop-link' });
  // the number of lines to buy, in the icon's corner; the link's name says it (paintShopCount)
  const shopBadge = el('span', { class: 'shop-link-count', 'aria-hidden': 'true', hidden: true });
  shopLink.append(shopBadge);
  // the meal plan: a calendar icon left of the cart from 600px, named by its tooltip (on a phone it
  // is in the menu, as the cart is; css/meal-plan.css)
  const planLink = button({ label: 'Meal plan', icon: 'calendar', iconOnly: true, variant: 'quiet', href: router.link.plan(), class: 'plan-link' });
  // a timer of any length, not from a recipe step
  const timerBtn = button({ label: 'Start a timer', icon: 'timer', iconOnly: true, variant: 'quiet', class: 'timer-new', onClick: openTimerDialog });
  // the way back of the page on screen (its `.back-link`, see watchBack), first in the bar
  const backBtn = button({ label: 'Back', icon: 'back', iconOnly: true, variant: 'quiet', href: '#/', class: 'topbar-back', attrs: { hidden: true } });
  setKids(topbar, el('div', { class: 'container topbar-inner' },
    backBtn,
    el('a', { class: 'wordmark', href: '#/', 'aria-label': 'Simmer, all recipes' }, icon('steam', { class: 'mark' }), el('span', {}, 'Simmer')),
    form, searchClose,
    el('div', { class: 'topbar-end' }, searchToggle, planLink, shopLink, timerBtn, addBtn, account)));

  parts = { topbar, footer, banners, account, addBtn, planLink, shopLink, shopBadge, timerBtn, q, mainEl, form, searchToggle };
  watchBack(mainEl, topbar, backBtn);
  initTheme();
  // a user's temporary variations leave this browser with their session
  once.followSession();
  renderMenu();
  let couldRead = state.can('read');
  state.onSession(() => {
    renderMenu();
    // the footer line and the tag lists are read with `read`: load them when that arrives
    // (logging in on a private server), drop the line when it goes
    if (state.can('read') !== couldRead) { couldRead = state.can('read'); loadFooter(); }
  });
  // the timer item of the menu comes and goes at 360px (renderMenu leaves an open menu alone)
  NARROW.addEventListener('change', () => renderMenu());
  state.onConnection(renderConnection);
  // the number on the cart: read for whoever may see the lists (again for another account, and
  // when the server is back), and now and then on a page change or when the page is looked at
  shopCount.onCount(() => { paintShopCount(); renderMenu(); });
  // "Install app" comes and goes with what the browser allows (renderMenu leaves an open menu alone)
  install.onChange(() => renderMenu());
  let countFor;
  const countAgain = () => {
    const who = JSON.stringify([state.user(), state.shoppingOn(), state.offlineSession()]);
    if (who === countFor) return;
    countFor = who;
    shopCount.refresh();
  };
  state.onSession(countAgain);
  state.onConnection((c) => { if (c === 'ok') shopCount.refresh(); });
  document.addEventListener('visibilitychange', () => { if (!document.hidden) shopCount.refreshIfOld(); });
  // the banner names the shopping list only where this browser keeps it, and not on its page
  state.onSession(() => { if (state.getConnection() !== 'ok') renderConnection(state.getConnection()); });
  // a newer build's service worker took over under this page (core/offline.js)
  offline.onUpdate(updated);
  state.onDataChanged(() => { loadFooter(); });
  window.addEventListener('online', () => { if (state.getConnection() === 'offline') state.setConnection('ok'); });
  window.addEventListener('offline', () => state.setConnection('offline'));
  router.onRoute((r) => {
    // on the list the field mirrors ?q= (but a change the field made itself does not overwrite
    // what the user typed since); elsewhere it is empty
    const want = r && r.name === 'home' ? (r.query.q || '') : '';
    if (!(document.activeElement === q && want === pushed)) q.value = want;
    pushed = null;
    if (r && r.name !== 'home') topbar.classList.remove('is-searching');
    // "Log in" comes back to the page it was chosen on
    if (!menuCtl || !menuCtl.isOpen()) renderMenu();
    if (state.getConnection() !== 'ok') renderConnection(state.getConnection());
    // the list page says the number itself while it shows the default list
    if (!r || r.name !== 'shopping') shopCount.leave();
    shopCount.refreshIfOld();
  });
  // the footer line is loaded by main.js once the session is known: it needs `read`
}

// Focus on these takes typing or uses letter keys itself (a menu's first letter, a list's
// type-ahead): a key pressed there is left alone.
const OWN_KEYS = 'input, textarea, select, [contenteditable]:not([contenteditable="false"]), '
  + ['textbox', 'searchbox', 'combobox', 'listbox', 'option', 'menu', 'menubar', 'menuitem', 'menuitemradio',
    'menuitemcheckbox', 'slider', 'spinbutton', 'grid', 'tree', 'treegrid'].map((r) => `[role="${r}"]`).join(', ');

/**
 * Typing on the page goes to the search field. On the list (home) a printable key pressed while
 * focus is not in a field moves the focus to the search field during keydown, so the browser
 * types that character there (once) and the field's input handler searches. On every screen
 * with the top bar search, "/" focuses the field without typing the slash. Nothing happens with
 * Ctrl, Alt or Meta held, during an IME composition, when focus is in something that takes keys
 * (OWN_KEYS), or while a dialog, sheet, menu or popover is open. Space, Enter, arrows and the
 * other named keys are never taken. The field is only ever focused by a key press: focused on
 * load it would take Space and the arrows from scrolling and open a phone's keyboard.
 */
function typeToSearch(e, { q, form, searchToggle, openSearch }) {
  if (e.defaultPrevented || e.ctrlKey || e.altKey || e.metaKey) return;
  if (e.isComposing || e.key === 'Process' || e.keyCode === 229) return;
  if (!e.key || e.key.length !== 1 || e.key === ' ') return; // autofill sends keydown without a key
  const slash = e.key === '/';
  if (!slash && router.current()?.name !== 'home') return;
  const t = document.activeElement;
  if (t && t !== document.body && t.closest(OWN_KEYS)) return;
  // an open dialog or sheet (native <dialog>), or a menu or popover (its button says so)
  if (document.querySelector('dialog[open], [aria-haspopup][aria-expanded="true"]')) return;
  // no search here: the bar is hidden (cook mode, login, setup) or walled off (both are CSS)
  if (!form.getClientRects().length && !searchToggle.getClientRects().length) return;
  if (slash) e.preventDefault();
  // on phones the field is folded behind the search button: open it (which focuses it)
  if (!form.getClientRects().length) openSearch(); else q.focus();
  // keep what is in the field and type after it
  const end = q.value.length;
  q.setSelectionRange(end, end);
}

// "Log in" comes back to the page it was pressed on
function loginHref() {
  const h = location.hash;
  return router.link.login(h && h !== '#/' && h !== '#' && !h.startsWith('#/login') ? h : '');
}

let menuCtl = null;
let menuStale = false;
let menuKey = null;

/** The marker of Settings: a newer yt-dlp is known (administrators only; GET /api/me `ytdlp_update`). */
const ytdlpMark = (s) => (s.admin && s.ytdlpUpdate ? 'a newer yt-dlp is available' : null);

/** How many lines are still to buy on the default shopping list, when there are any (else null). */
const toBuy = () => (state.shoppingOn() && shopCount.get()) || null;

/** The cart's number: shown in its corner ("99+" from 100) and said in the link's name. */
function paintShopCount() {
  const { shopLink, shopBadge } = parts;
  const n = toBuy();
  const name = n ? `Shopping list, ${n} to buy` : 'Shopping list';
  shopLink.setAttribute('aria-label', name);
  shopLink.title = name;
  shopBadge.hidden = !n;
  shopBadge.textContent = n ? (n > 99 ? '99+' : String(n)) : '';
}

/** The menu's items for this visitor, in the fixed order, each group divided from the next. */
function menuItems() {
  const s = state.getSession();
  const groups = [
    s.user ? [{ header: [el('strong', { class: 'menu-user' }, s.user), el('span', { class: 'muted small menu-role' }, s.admin ? 'Administrator' : 'Logged in')] }] : [],
    [NARROW.matches && state.can('read') && { label: 'Start a timer', icon: 'timer', onSelect: openTimerDialog },
      state.mealPlanOn() && { label: 'Meal plan', icon: 'calendar', href: router.link.plan() },
      state.shoppingOn() && { label: 'Shopping list', icon: 'cart', href: router.link.shopping(), ...(toBuy() ? { count: toBuy() } : {}) },
      state.can('read') && { label: 'Library', icon: 'book', href: '#/library' }],
    [{ label: 'Theme', icon: 'palette', onSelect: () => openThemeDialog() },
      state.can('read') && { label: 'Open on phone', icon: 'phone', onSelect: openQrDialog },
      install.available() && { label: 'Install app', icon: 'download', onSelect: () => install.start() }],
    [state.can('admin') && { label: 'Settings', icon: 'settings', href: router.link.settings(), mark: ytdlpMark(s) },
      s.mcp.connect && s.mcp.mode !== 'off' && { label: 'Connect an AI assistant', icon: 'chat', onSelect: openMcpDialog }],
    // the account's own items: its password (a local account only), then the way out
    [s.user && s.local && { label: 'Change password', icon: 'key', onSelect: () => openChangePasswordDialog() },
      s.user ? { label: 'Log out', icon: 'logout', onSelect: logout }
      : state.loginPossible() && { label: 'Log in', icon: 'login', href: loginHref() }],
  ].map((g) => g.filter(Boolean)).filter((g) => g.length);
  return groups.flatMap((g, i) => (i ? [{ separator: true }, ...g] : g));
}

/**
 * Draw the menu and the "Add recipe" button for the visitor as the server describes them now.
 * While the menu is open it is left alone (the items under the pointer or the keyboard do not
 * move) and drawn when it closes.
 */
function renderMenu() {
  const { account, addBtn, planLink, shopLink, timerBtn, topbar } = parts;
  const s = state.getSession();
  addBtn.hidden = !state.can('add');
  planLink.hidden = !state.mealPlanOn();
  shopLink.hidden = !state.shoppingOn();
  paintShopCount();
  timerBtn.hidden = !state.can('read');
  topbar.classList.toggle('is-walled', state.walled());
  // nothing about the menu changed: keep the button (a dialog opened from it returns focus there)
  const key = JSON.stringify([s.user, s.admin, s.local, s.can, s.mcp, s.shopping.enabled, s.mealPlan.enabled, state.loginPossible(), s.user ? null : loginHref(), ytdlpMark(s), NARROW.matches, toBuy(), install.available()]);
  if (menuCtl && key === menuKey) return;
  if (menuCtl && menuCtl.isOpen()) { menuStale = true; return; }
  menuStale = false;
  menuKey = key;
  if (s.user) account.dataset.user = s.user; else delete account.dataset.user;
  const hadFocus = account.contains(document.activeElement);
  // the same button for everyone; the dot (and the name) say that someone is logged in
  // a second dot, lower down, when Settings has something to show (state.can('admin') as the item)
  const note = state.can('admin') ? ytdlpMark(s) : null;
  const trigger = el('button', { type: 'button', class: ['btn', 'btn-quiet', 'btn-icon', 'menu-button', s.user && 'is-logged-in'],
    'aria-label': (s.user ? `Menu, logged in as ${s.user}` : 'Menu') + (note ? `; ${note}` : ''), title: s.user ? `Menu (${s.user})` : 'Menu' },
    icon('menu'), s.user ? el('span', { class: 'menu-button-mark', 'aria-hidden': 'true' }) : null,
    note ? el('span', { class: 'menu-button-note', 'aria-hidden': 'true' }) : null);
  menuCtl = menu({ trigger, label: 'Menu', items: menuItems(), onClose: () => { if (menuStale) renderMenu(); } });
  setKids(account, menuCtl.wrap);
  if (hadFocus) trigger.focus();
}

/**
 * Simmer was updated under this page: a service worker of another build took over, so a part of
 * the page that is loaded later would come from a build the server no longer has. One notice,
 * kept until dismissed, with a reload.
 */
function updated() {
  document.getElementById('update-notice')?.remove();
  const t = toast('Simmer was updated. Reload the page to use the new version.', { kind: 'info', action: { label: 'Reload page', onClick: () => location.reload() } });
  t.el.id = 'update-notice';
}

/**
 * Log out: POST /api/logout; if it fails and the session is still valid, say so; a 503 logs out here but warns that other copies of the session stay valid.
 * The shopping lists kept in this browser (core/offline.js) are deleted first, whatever the
 * request does. With no answer at all the browser cannot end the session (the cookie is the
 * server's to clear): the page is logged out and says that the server was not told.
 */
async function logout() {
  let warning = null;
  const waiting = await offline.wipe();
  try {
    await api('/api/logout', { method: 'POST', body: {} });
  } catch (e) {
    await loadSession();
    if (state.loggedIn()) { showGlobal(errorBanner(e), 'logout-error'); return; }
    if (offline.noAnswer(e)) warning = Object.assign(new Error('The server could not be reached, so it was not told that you logged out: this device is still logged in there. Log out again when the connection is back. The shopping lists kept on this device were deleted' + (waiting ? `, and ${waiting === 1 ? '1 tick' : waiting + ' ticks'} that ${waiting === 1 ? 'was' : 'were'} waiting to be sent.` : '.')), { status: 0 });
    // 503: this browser is logged out (cookie cleared), but the server could not end the
    // session itself, so other copies of it stay valid until they expire. Say so, above the
    // page content (a page change below does not remove it).
    if (e.status === 503) warning = e;
  }
  state.clearSession({ logout: true });
  // what a visitor without a login may do here, as the server says it (not only as worked out)
  loadSession();
  if (warning) {
    const box = banner({ kind: 'error', id: 'logout-warning', message: describeError(warning), onDismiss: () => {} });
    showGlobal(box, 'logout-warning');
  } else {
    toast('You are logged out.');
  }
  // a page this visitor may no longer use is left for the list (a private server is already
  // showing its login: core/router.js)
  const r = router.current();
  const needs = r && router.ROUTES.find((x) => x.name === r.name)?.needs;
  if (needs && !state.can(needs) && !state.walled()) router.navigate('#/');
}

function showGlobal(node, id) {
  document.getElementById(id)?.remove();
  node.id = id;
  parts.banners.append(node);
}

function renderConnection(c) {
  document.getElementById('connection-banner')?.remove();
  if (c === 'ok') return;
  const retry = button({ label: 'Try again', icon: 'refresh', size: 'sm', onClick: async () => {
    // a session restored without the server is asked for again first: the page follows it
    if (state.offlineSession()) await loadSession();
    state.setConnection('ok'); router.reload(); loadFooter();
  } });
  // where this browser keeps the shopping lists (core/offline.js) the banner says what still
  // works, and leads there from every other page; on the list itself the note above the lines
  // says it, and the banner stays short
  const kept = offline.active() && state.shoppingOn();
  const onList = router.current()?.name === 'shopping';
  const toList = kept && !onList ? button({ label: 'Open the shopping list', icon: 'cart', size: 'sm', href: router.link.shopping() }) : null;
  const box = kept
    ? banner({ kind: 'warn', title: c === 'offline' ? 'You are offline.' : 'The server cannot be reached.', message: onList ? null : KEPT_WORDS, actions: [toList, retry].filter(Boolean) })
    : c === 'offline'
      ? banner({ kind: 'warn', title: 'You are offline.', message: 'Pages you have open stay readable. Nothing can be saved until the connection is back.', actions: [retry] })
      : banner({ kind: 'error', title: 'The server cannot be reached.', message: 'Check the connection, then try again. Nothing you typed on this page is lost.', actions: [retry] });
  showGlobal(box, 'connection-banner');
}

/** What the connection banner says where the shopping lists are kept in this browser. */
const KEPT_WORDS = 'The shopping list is kept on this device: it can be read and ticked. Everything else needs the server.';

/**
 * Reload the footer line (version, recipe count, sync state, files that could not be indexed).
 * Also runs on state.dataChanged().
 * @returns {Promise<void>}
 */
export async function loadFooter() {
  const footer = parts.footer;
  // nothing to show, and nothing may be asked, behind the login wall
  if (!state.can('read')) { setKids(footer); return; }
  let s;
  try {
    s = await api('/api/sync/status');
  } catch {
    setKids(footer, el('div', { class: 'container' }, el('div', { class: 'footer-line' }, el('span', {}, 'Simmer'), el('span', { class: 'footer-item' }, el('span', { class: 'dot', 'aria-hidden': 'true' }, '·'), el('a', { href: '#/library', class: 'sync-link' }, 'Sync state unknown')))));
    return;
  }
  const diags = (s.diagnostics || []).length;
  // a household needs the sync state only when something is wrong; otherwise the link just says
  // where to look after the collection. The version and the details are in the Library.
  const sync = s.last_sync_ok === false ? ['is-bad', 'Last sync failed']
    : s.indexing_pending ? ['is-pending', 'Indexing pending']
    : s.in_sync === false ? ['is-pending', 'Not in sync']
    : null;
  const dot = () => el('span', { class: 'dot', 'aria-hidden': 'true' }, '·');
  // each separator travels with the item after it, so a wrapped line never ends in a dot
  const item = (node) => el('span', { class: 'footer-item' }, dot(), node);
  setKids(footer, el('div', { class: 'container' }, el('div', { class: 'footer-line' },
    el('span', {}, 'Simmer'),
    item(el('span', {}, plural(s.recipes ?? 0, 'recipe'))),
    item(el('a', { href: '#/library', class: 'sync-link', title: s.last_sync_at ? 'Last sync ' + fmtDateTime(s.last_sync_at) : null },
      sync ? el('span', { class: ['sync-dot', sync[0]], 'aria-hidden': 'true' }) : null, sync ? sync[1] : 'Library')),
    diags ? item(el('a', { href: '#/diagnostics', class: 'diag-link' }, `${plural(diags, 'file')} could not be indexed`)) : null)));
}
