// How many lines of the default shopping list are still to buy: the number on the top bar's cart
// and beside "Shopping list" in the menu (shell.js). Null while it is not known or the visitor
// may not see the lists; the shell shows nothing for null and for 0.
//
// The number comes from GET /api/shopping/lists (`counts.open` of the default list). It is read
// again a moment after every change this page sent to the shopping API (state.onShoppingChanged),
// and by refreshIfOld() when the last answer is older than OLD_MS (the shell asks on a page
// change and when the page comes back into view), so lines added on another device show up
// without a request per page. While the list page shows the default list it has the lines
// itself and says the number (show()): nothing is asked then, and a tick shows at once, with or
// without the server. Without the server the number is that of the copy kept in this browser
// (core/offline.js) with the ticks that wait to be sent (core/outbox.js), where there is one.

import { api } from './api.js';
import * as state from './state.js';
import * as offline from './offline.js';
import * as outbox from './outbox.js';

/** An answer older than this is asked for again by refreshIfOld() (ms). */
export const OLD_MS = 30 * 1000;
/** How long after a change the number is read, so changes that follow each other ask once (ms). */
export const SOON_MS = 300;

let count = null;
let held = false;   // the list page shows the default list and says the number itself
let readAt = 0;     // when the number was last read or said
let seq = 0;        // only the newest read is used
let reading = 0;    // reads on their way
let timer = null;
const listeners = new Set();

function set(n) {
  readAt = Date.now();
  if (n === count) return;
  count = n;
  for (const fn of [...listeners]) {
    try { fn(n); } catch (e) { console.error(e); }
  }
}

/** The number of lines to buy on the default list, or null when it is not known. */
export const get = () => count;

/**
 * Be told when the number changes.
 * @param {(n: number|null) => void} fn
 * @returns {() => void} unsubscribe
 */
export function onCount(fn) {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

const openLines = (detail) => (detail.items || []).filter((i) => !i.checked).length;

/** The number of the copy kept in this browser, with the ticks that wait; null without a copy. */
async function kept() {
  try {
    const rec = await offline.loadList('default');
    if (!rec) return null;
    await outbox.applyTo(rec.detail);
    return openLines(rec.detail);
  } catch { return null; }
}

/**
 * Read the number now. Nothing is asked while the list page says it (show()); a visitor who may
 * not see the lists has none. A failed read leaves the number as it is.
 * @returns {Promise<void>}
 */
export async function refresh() {
  clearTimeout(timer);
  timer = null;
  const mine = ++seq;
  if (!state.shoppingOn()) { held = false; set(null); return; }
  if (held) return;
  readAt = Date.now(); // a read that fails is not repeated on every page change either
  let n = null;
  reading += 1;
  try {
    if (state.offlineSession() || state.getConnection() !== 'ok') n = await kept();
    else {
      // with a header, so this read is its own request: one that was on its way before a change
      // (core/api.js shares identical GETs) would answer the number from before it
      const r = await api('/api/shopping/lists', { headers: { accept: 'application/json' } });
      const list = (r.lists || []).find((l) => l.is_default) || (r.lists || []).find((l) => l.id === r.default_id);
      n = list && list.counts ? list.counts.open : 0;
    }
  } catch (e) {
    // no answer: the kept copy; a refusal: /api/me says what this visitor may see
    n = offline.noAnswer(e) ? await kept() : null;
  } finally { reading -= 1; }
  if (mine !== seq || held || n == null || !state.shoppingOn()) return;
  set(n);
}

/** Read the number a moment from now (after a change; several changes ask once). */
export function refreshSoon() {
  clearTimeout(timer);
  timer = setTimeout(refresh, SOON_MS);
}

/** Read the number when the last answer is older than OLD_MS and no read is on its way or due. */
export function refreshIfOld() {
  if (!timer && !reading && Date.now() - readAt > OLD_MS) refresh();
}

/**
 * The list page shows this list (views/shopping-list.js, on every draw and tick). The default
 * list: its number is the one shown, and nothing is asked until leave(). Another list: as leave().
 * @param {object} detail ListDetail
 */
export function show(detail) {
  if (!detail || !detail.list || !detail.list.is_default) { leave(); return; }
  held = true;
  seq += 1;
  set(openLines(detail));
}

/** The list page no longer shows the default list: the number is read from the server again. */
export function leave() {
  if (!held) return;
  held = false;
  refreshSoon();
}

state.onShoppingChanged(refreshSoon);
