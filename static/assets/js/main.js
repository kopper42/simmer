// Start-up: shell, session, timers, router. Sets <html data-ready="true"> once the shell shows
// the right account state and the first route has started (tests wait for it).
//
// The first route's module is loaded while GET /api/me is on its way (router.preload), not after
// it. Where this visitor could read the recipes the last time the page started (kept for this
// browser: localStorage["simmer-can-read"], true or false), the home list is asked for at the
// same time too (home.js prefetch). Nothing is shown before /api/me has answered: the router and
// the view still decide with the session what to show, and the server answers the early request
// by the same rules as any other, so a visitor who may not read gets a refusal, never the list.
//
// Where the server allows offline use (GET /api/me `shopping.offline`, core/offline.js) the
// service worker is registered once the session is known, and the default shopping list is read
// and kept in the background, so it is in this browser without having been opened that day. A
// start without the server restores the saved session (core/api.js loadSession()); the session
// is asked for again when a request gets through, the browser says it is online, or the page
// comes back into view.
//
// A server that is not set up yet (GET /api/me answers 503 `setup_required`, docs/SETUP_API.md)
// gets the setup screen instead, and nothing else of the app: no top bar, no menu, no router.

import { initShell, loadFooter } from './shell.js';
import { api, loadSession, loadTaxonomy } from './core/api.js';
import * as offline from './core/offline.js';
import * as outbox from './core/outbox.js';
import { initTimers } from './core/timers.js';
import { onDataChanged, onSession, can } from './core/state.js';
import * as router from './core/router.js';
import * as state from './core/state.js';
import { setKids } from './core/dom.js';

/** The setup screen, alone on the page. Finishing loads the app from the start. */
async function startSetup() {
  document.documentElement.dataset.chrome = 'setup';
  document.documentElement.dataset.route = 'setup';
  setKids(document.getElementById('topbar'));
  setKids(document.getElementById('footer'));
  const { showSetup } = await import('./views/setup.js');
  const open = () => {
    // the address may still carry a route from before; the app starts at its first page
    if (location.hash) history.replaceState(null, '', location.pathname + location.search);
    location.reload();
  };
  const shown = showSetup(document.getElementById('main'), { open });
  document.documentElement.dataset.ready = 'true';
  await shown;
}

/** localStorage key: could this visitor read the recipes when the page last started? */
const CAN_READ_KEY = 'simmer-can-read';

function couldReadBefore() {
  try { return localStorage.getItem(CAN_READ_KEY) === 'true'; } catch { return false; }
}

function rememberCanRead() {
  try { localStorage.setItem(CAN_READ_KEY, String(can('read'))); } catch { /* not kept */ }
}

/**
 * Read the default shopping list and keep it in this browser, for whoever may see the lists
 * while offline use is on. Quiet: a failure shows nothing, the list page says what is kept.
 */
async function keepDefaultList() {
  if (!offline.active() || !state.shoppingOn() || state.offlineSession()) return;
  try {
    const lists = await api('/api/shopping/lists?archived=true');
    const detail = await api('/api/shopping/lists/' + encodeURIComponent(lists.default_id || 'default'));
    await offline.saveList(detail, lists.lists);
  } catch (e) {
    offline.refused(e);
  }
}

/**
 * The server may be there again (a request succeeded, the browser says it is online, the page
 * came into view). After a start without the server: ask for the session again, one request at a
 * time. Then send the ticks that were made without the server (core/outbox.js).
 */
let asking = null;
function serverAgain() {
  if (state.offlineSession() && !asking) asking = loadSession().finally(() => { asking = null; });
  Promise.resolve(asking).then(() => outbox.replay());
}

async function startApp() {
  router.preload(location.hash, { prefetch: couldReadBefore() });
  initShell();
  initTimers(document.getElementById('timer-dock'));
  offline.init();
  await loadSession();
  rememberCanRead();
  if (state.setupRequired()) { await startSetup(); return; }
  // the server went back to setup mode under an open page (its config file was removed and it
  // was restarted): load the page again, which shows the setup screen
  state.onSetupRequired(() => location.reload());
  loadFooter();
  const first = router.start(document.getElementById('main'));
  document.documentElement.dataset.ready = 'true';
  // the tag and category lists need `read`: behind the login wall they are loaded after the login
  const taxonomy = () => { if (can('read')) loadTaxonomy().catch(() => {}); };
  let couldRead = can('read');
  taxonomy();
  onDataChanged(taxonomy);
  onSession(() => { rememberCanRead(); if (can('read') !== couldRead) { couldRead = can('read'); taxonomy(); } });
  // a session restored without the server is replaced as soon as the server answers anything
  // and the ticks made meanwhile are sent
  state.onConnection((c) => { if (c === 'ok') serverAgain(); });
  window.addEventListener('online', serverAgain);
  document.addEventListener('visibilitychange', () => { if (!document.hidden) serverAgain(); });
  await first;
  // the default shopping list, kept for a visit without the server; again for another account
  let keptFor;
  const keep = () => {
    const who = JSON.stringify([state.user(), offline.active() && state.shoppingOn() && !state.offlineSession()]);
    if (who === keptFor) return;
    keptFor = who;
    // ticks that wait go out first (for a login: the ticks of this user, kept across it): the
    // list read after them is the list with them
    outbox.replay().then(keepDefaultList);
  };
  keep();
  onSession(keep);
}

startApp();
