// The shopping list (#/shopping, the default list; #/shopping/<id>, one list): docs/SHOPPING_LISTS.md
// sections 3.2, 3.6, 4.3 and 4.4, against the API of docs/SHOPPING_API.md.
//
// - A list picker beside the title (the lists, the default marked, the archived ones apart, "New
//   list…"), and a menu of list actions: rename, make default, archive or bring back, delete (asked
//   first), and the link to "Staples and aisles".
// - Lines grouped by aisle in the store's order, or by recipe (a segmented switch kept in this
//   browser). Each line: a large tick, the text, the recipes it comes from, notes, why it was kept
//   apart, the question it still asks (use the suggestion, keep apart, or type a text), a text
//   changed by hand ("calculated amount: …", with the way back), what was bought, a mark when the
//   linked app changed it, the shop's unit hint. Its menu button opens views/shopping-item.js.
// - Ticked lines go to "In the cart" with a count, an untick on each and "Clear" (asked first).
//   A tick is shown at once, sent, and put right with the server's answer; an undo toast follows.
// - Deleting a line calls the API at once; "Undo" in the toast brings it back as it was, with its
//   links to recipes (POST /api/shopping/items/{id}/restore).
// - "I always have this" in a line's sheet (a line with a food that is not a staple) makes the food
//   a staple (PUT /api/shopping/staples/{name}) and then deletes the line as Delete does; "Undo"
//   restores the line and takes the staple back. A failed delete leaves the staple and says so.
// - A free-text field adds items; a pasted text of several lines adds every line.
// - A side panel (below the list on a phone): "Recipes on this list" (sub-recipes nested under
//   the recipe they came with) and "Staples skipped". Hovering or focusing a recipe, or opening its
//   menu, marks its lines (`highlightLines`). The menu: change servings (a small sheet; a recipe
//   with sub-recipes asks first, they change with it), refresh from the recipe (when it changed
//   since it was added), open the recipe, remove it from the list (asked first: its own lines go,
//   its share comes off shared lines). Each sends the list's revision; a 409 reads the list again.
// - "Send": the destination and its sync state (when the list has one), Copy as text, Print.
// - On paper only, under the last line: a QR code of this list's address and when it was printed
//   (printFoot).
// - Every 5 seconds while the tab is visible the page asks `/changes?since=` and reads the list
//   again when it changed; not while a line is being edited (it waits until that ends). A 409 reads
//   the list again and says so.
// - Without `shopping_write` the list shows no control that changes it.
// - Without the server (docs/SHOPPING_LISTS.md section 8a, core/offline.js; only where the server
//   allows offline use): every list read is kept in this browser, with the time the server last
//   gave or confirmed it. When the server gives no answer, the page shows the kept copy with a note
//   above the list ("Saved copy from 14:05. Ticks are sent when the connection is back."; a
//   warning once the copy is older than a day). Lines can still be ticked and unticked there:
//   each tick changes the copy and is kept to be sent later (core/outbox.js), and the note counts
//   them ("3 ticks waiting to be sent."). Nothing else can be changed: no add field, no line
//   menu, no Clear, as without `shopping_write`. A tick whose request gets no answer is kept
//   the same way. Before the list is read again the kept ticks are sent. It
//   goes into this state when the page is opened without the server, and when a poll or a write
//   gets no answer under an open page; it leaves it after the list was read in full again.

import { el, setKids, uid, vh } from '../core/dom.js';
import { icon } from '../core/icons.js';
import { api, loadSession } from '../core/api.js';
import * as state from '../core/state.js';
import * as offline from '../core/offline.js';
import * as outbox from '../core/outbox.js';
import { link, setTitle, setSubject, navigate, reload } from '../core/router.js';
import { pageHead, button, menu, segmented, toast, dialog, confirmDialog, field, input, banner, errorBanner, loading, skeleton, emptyState, announce, setBusy, withModule } from '../core/ui.js';
import { fmtDateTime, plural } from '../core/format.js';
import {
  listPath, itemPath, write, canWrite as mayChange, isConflict, apartWords, destinationName, syncWords, listLabel,
  sourceWords, groupLines, readGrouping, writeGrouping, lineParts,
} from './shopping-common.js';
import { destinationHeader, syncList, syncResultText } from './shopping-sync.js';
import { printLink, qrWhenIdle, printWithQr } from '../core/print-links.js';

const loadItemSheet = () => import('./shopping-item.js');
const capital = (t) => (t ? t.charAt(0).toUpperCase() + t.slice(1) : t);
const loadRecipeSheet = () => import('./shopping-recipe.js');

/** How often the page asks whether the list changed (ms). */
export const POLL_MS = 5000;
/** How often an unchanged list's copy in this browser gets its new time (ms). */
const KEEP_MS = 30000;

let view = null;
let offSession = null;
let offReplay = null;
/** What a tick answers when it was not sent but kept for later. */
const LATER = Symbol('later');

/**
 * May the list be changed here and now: the visitor may (shopping-common.js canWrite()), and the
 * page is not showing a copy because the server gives no answer?
 */
const canWrite = () => mayChange() && !(view && view.offline);

/**
 * May lines be ticked here and now: as canWrite(), and also on a kept copy, where a tick is
 * kept and sent later (the saved session says whether the visitor may change the lists)?
 */
const canTick = () => canWrite() || (!!view && view.offline && offline.active() && state.shopping().enabled && state.can('shopping_write'));

/**
 * Show a list.
 * @param {{ main: HTMLElement, params: { list?: string }, current: () => boolean }} ctx
 */
export async function show(ctx) {
  stop();
  const ref = ctx.params.list || 'default';
  const page = el('div', { class: 'page shop-page' }, pageHead({ title: 'Shopping list' }));
  setKids(ctx.main, page);
  page.append(loading('Loading the shopping list…', skeleton('text', { lines: 2 }), skeleton('block'), skeleton('block')));
  let lists, detail, copy = null;
  try {
    [lists, detail] = await Promise.all([api('/api/shopping/lists?archived=true'), api(listPath(ref))]);
  } catch (e) {
    if (!ctx.current()) return;
    if (e.status === 404) {
      setKids(page, pageHead({ title: 'List not found' }), emptyState({ icon: 'cart', title: 'This list is not there', message: 'It may have been deleted.',
        actions: [button({ label: 'Open the default list', variant: 'primary', href: link.shopping() })] }));
      setTitle('List not found');
      return;
    }
    const again = () => show(ctx);
    if (!(offline.noAnswer(e) && offline.active())) {
      setKids(page, pageHead({ title: 'Shopping list' }), errorBanner(e, ' ', button({ label: 'Try again', icon: 'refresh', size: 'sm', onClick: again })));
      return;
    }
    // no answer from the server: the copy kept in this browser, when there is one
    copy = await offline.loadList(ref);
    if (!ctx.current()) return;
    if (!copy) {
      setKids(page, pageHead({ title: 'Shopping list' }), emptyState({ icon: 'cart', title: 'This list is not kept on this device',
        message: 'The server cannot be reached, and this list was not opened on this device in the last 7 days while it could be.',
        actions: [button({ label: 'Try again', icon: 'refresh', variant: 'primary', onClick: again }), ref !== 'default' ? button({ label: 'Open the default list', href: link.shopping() }) : null].filter(Boolean) }));
      return;
    }
    lists = { lists: copy.lists || [copy.detail.list] };
    detail = copy.detail;
  }
  // ticks that wait to be sent are shown as wanted, on the server's list and on the copy
  const waiting = await outbox.applyTo(detail);
  if (!ctx.current()) return;
  view = {
    ctx, ref, page, lists: lists.lists, detail, change: detail.list.change, by: readGrouping(),
    editing: new Set(), pending: false, timer: null, polling: false, undo: null, focusKey: null,
    addInput: null, addForm: null, msg: el('div', { class: 'shop-msg' }), writes: 0,
    foot: printFoot(detail.list),
    // `fetched`: when the server last gave this list or said it had not changed (ms); `offline`:
    // the page shows the kept copy because the server gives no answer; `redraw`: it went into
    // that state while a line was being edited, and is drawn when that ends; `keptAt`: when
    // the copy in this browser was last written; `waiting`: how many ticks of this list wait to
    // be sent; `reading`: a full read is on its way
    fetched: copy ? copy.fetched : Date.now(), offline: !!copy, redraw: false, keptAt: 0, note: null, waiting, reading: false,
  };
  buildAddForm();
  render();
  startPolling();
  // the foot of the printed list: its time is written when printing starts, from the Print item
  // or the browser's own menu; its QR code is drawn when the browser is idle (the Print item
  // waits for it, printWithQr)
  window.addEventListener('beforeprint', stampPrint);
  qrWhenIdle();
  // what the visitor may do came or went (a login, the switch, the groups): show the page again
  let was = JSON.stringify([state.shoppingOn(), mayChange()]);
  offSession = state.onSession(() => {
    if (!ctx.current()) return;
    const now = JSON.stringify([state.shoppingOn(), mayChange()]);
    if (now !== was) { was = now; reload(); }
  });
  // kept ticks were sent (or dropped) by somebody else's call: read the list in full
  offReplay = outbox.onReplayed(({ lists: ids }) => {
    const v = view;
    if (!live(v) || v.reading || !ids.includes(v.detail.list.id)) return;
    if (busy(v)) v.pending = true; else refresh(v);
  });
}

/** Stop asking for changes when the visitor leaves. */
export function leave() {
  stop();
  return true;
}

function stop() {
  if (view) {
    clearInterval(view.timer);
    document.removeEventListener('visibilitychange', onVisible);
    window.removeEventListener('beforeprint', stampPrint);
    if (view.undo) view.undo.dismiss();
  }
  if (offSession) { offSession(); offSession = null; }
  if (offReplay) { offReplay(); offReplay = null; }
  view = null;
}

const live = (v) => v && view === v && v.ctx.current();

// ---- reading and polling -----------------------------------------------------------------------

function startPolling() {
  const v = view;
  v.timer = setInterval(() => pollOnce(v), POLL_MS);
  document.addEventListener('visibilitychange', onVisible);
}

function onVisible() { if (view && !document.hidden) pollOnce(view); }

/** Ask whether the list changed; read it again when it did (later, while something is edited). */
async function pollOnce(v) {
  if (!live(v) || document.hidden || v.polling) return;
  v.polling = true;
  try {
    // after a time without the server the list is read in full: the server keeps its record of
    // changes for 7 days only, and the full read is what ends the offline state
    if (v.offline) {
      paintNote(v);
      if (!busy(v)) await refresh(v);
      return;
    }
    // ticks that could not be sent yet: try again (the list is read after them)
    if (v.waiting > 0) outbox.replay();
    const r = await api(listPath(v.detail.list.id, '/changes?since=' + encodeURIComponent(v.change)));
    if (!live(v)) return;
    if (r.changed) {
      if (busy(v)) v.pending = true;
      else await refresh(v);
    } else {
      // the server says the list is as the page has it: the copy is that fresh
      v.fetched = Date.now();
      if (v.fetched - v.keptAt > KEEP_MS) keepCopy(v);
    }
  } catch (e) {
    // the next round asks again; the connection banner tells the visitor when the server is gone
    if (live(v) && offline.noAnswer(e)) goOffline(v);
  } finally {
    v.polling = false;
  }
}

// ---- without the server -------------------------------------------------------------------------

/** Keep the list as the page has it in this browser (core/offline.js; nothing while that is off). */
function keepCopy(v) {
  v.keptAt = Date.now();
  offline.saveList(v.detail, v.lists, v.fetched);
}

/**
 * The server gave no answer: show the list as a kept copy, with no control that changes it. While
 * a line is being edited the page is left alone and drawn when that ends (the read that follows
 * an edit comes back here). Nothing happens where offline use is off.
 */
function goOffline(v) {
  if (!live(v) || !offline.active()) return;
  const draw = !v.offline || v.redraw;
  v.offline = true;
  if (busy(v)) { v.redraw = true; v.pending = true; return; }
  if (!draw) { paintNote(v); return; }
  v.redraw = false;
  render();
}

/** "14:05" for a time today, else the date and the time. */
function copyTime(ms) {
  const d = new Date(ms);
  const today = new Date().toDateString() === d.toDateString();
  return today ? d.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' }) : d.toLocaleString([], { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' });
}

/**
 * What the note above the lines says: `{ stale, title, text }`, or null when there is nothing to
 * say (the list is the server's and no tick waits).
 */
function noteWords(v) {
  const wait = v.waiting > 0 ? `${v.waiting === 1 ? '1 tick' : v.waiting + ' ticks'} waiting to be sent.` : null;
  if (!v.offline) return wait ? { stale: false, title: null, text: wait } : null;
  const stale = Date.now() - v.fetched > offline.STALE_MS;
  const from = `Saved copy from ${copyTime(v.fetched)}.`;
  const tail = wait || (canTick() ? 'Ticks are sent when the connection is back.' : null);
  return stale
    ? { stale, title: 'This copy is more than a day old.', text: [from, 'The list may have changed since.', tail].filter(Boolean).join(' ') }
    : { stale, title: null, text: [from, tail].filter(Boolean).join(' ') };
}

/**
 * The note above the lines (`.shop-offline`; a warning once the copy is older than a day), or
 * null when there is nothing to say.
 */
function offlineNote(v) {
  const w = noteWords(v);
  v.note = null;
  if (!w) return null;
  const box = banner({ kind: w.stale ? 'warn' : 'info', title: w.title, message: w.text });
  box.classList.add('shop-offline');
  if (w.stale) box.classList.add('is-stale');
  box.dataset.words = JSON.stringify(w);
  v.note = box;
  return box;
}

/** Draw the note again when what it says has changed (a copy that turned a day old). */
function paintNote(v) {
  const old = v.note;
  if (!old || !old.isConnected) return;
  if (old.dataset.words === JSON.stringify(noteWords(v))) return;
  const now = offlineNote(v);
  if (now) old.replaceWith(now); else old.remove();
}

/** Is a line being edited or a write on its way (a reload now would undo what the visitor sees)? */
const busy = (v) => v.editing.size > 0 || v.writes > 0 || !!document.querySelector('dialog.shop-item-sheet[open]');

/** Read the list again and draw it. */
async function refresh(v = view) {
  if (!live(v)) return;
  v.reading = true;
  try {
    // the ticks kept without the server go first: the list read after them has them
    await outbox.replay();
    if (!live(v)) return;
    const [d, lists] = await Promise.all([api(listPath(v.detail.list.id)), api('/api/shopping/lists?archived=true')]);
    // a tick that still waits (the server refused or failed) is shown as wanted
    const waiting = await outbox.applyTo(d);
    if (!live(v)) return;
    v.waiting = waiting;
    v.detail = d; v.lists = lists.lists; v.change = d.list.change; v.pending = false;
    v.fetched = Date.now(); v.offline = false; v.redraw = false;
    // the page was started without the server: the session is the server's again first (what
    // the visitor may do, and the token for changes); that shows the page again when it differs
    if (state.offlineSession()) {
      await loadSession();
      if (!live(v)) return;
    }
    render();
  } catch (e) {
    if (!live(v)) return;
    if (e.status === 404) { reload(); return; }
    // no answer: the copy stays (or comes) on screen, and the next poll reads again
    if (offline.noAnswer(e) && offline.active()) { v.pending = false; goOffline(v); return; }
    showError(e);
  } finally {
    v.reading = false;
  }
}

/** Editing ended: read the list if a change came in meanwhile. */
function doneEditing(id) {
  const v = view;
  if (!v) return;
  v.editing.delete(id);
  if (v.pending && !busy(v)) refresh(v);
}

/** A write's answer: note its change; a change somebody else made in between means a read. */
function noteChange(v, change) {
  if (typeof change !== 'number') return;
  if (change === v.change + 1) { v.change = change; v.detail.list.change = change; }
  else if (change > v.change) v.pending = true;
}

/** A write failed: a 409 reads the list again and says so, anything else shows the error. */
async function failed(v, e) {
  if (!live(v)) return;
  if (isConflict(e)) {
    await refresh(v);
    toast('This list was changed somewhere else, so it was loaded again. Check it and try again.', { kind: 'info' });
    return;
  }
  showError(e);
  // no answer: nothing was changed; the list is shown as the kept copy from here on
  if (offline.noAnswer(e)) goOffline(v);
}

/**
 * Run a write: counts as busy (no reload meanwhile), clears an old error, reads the list after it
 * when a change came in meanwhile.
 */
async function run(v, fn) {
  v.writes += 1;
  setKids(v.msg);
  try {
    return await fn();
  } catch (e) {
    await failed(v, e);
    return undefined;
  } finally {
    v.writes -= 1;
    if (live(v) && v.pending && !busy(v)) refresh(v);
  }
}

function showError(e) {
  if (!view) return;
  setKids(view.msg, errorBanner(e));
}

// ---- drawing -----------------------------------------------------------------------------------

/** Draw the whole page from `view.detail`, keeping the focus on the control it was on. */
function render() {
  const v = view;
  const a = document.activeElement;
  const keep = a && v.page.contains(a) ? a.dataset.fkey : null;
  const { detail } = v;
  const list = detail.list;
  const write = canWrite();
  setTitle(list.name);
  // by its id, so a code made on #/shopping still opens this list when another becomes the default
  setSubject({ kind: 'list', name: list.name, hash: link.shopping(list.id) });

  const open = detail.items.filter((i) => !i.checked);
  const ticked = detail.items.filter((i) => i.checked);
  const total = detail.items.length;

  // every list the page draws while the server answers is kept in this browser (core/offline.js)
  if (!v.offline) keepCopy(v);
  const head = pageHead({ title: list.name });
  const h1 = head.querySelector('h1');
  const titleRow = el('div', { class: 'shop-title-row' });
  h1.replaceWith(titleRow);
  titleRow.append(h1, listPicker(v));
  const leadBits = [`${open.length} to buy`, `${ticked.length} in the cart`];
  head.append(el('p', { class: 'lead shop-lead' }, leadBits.join(' · '), list.destination ? syncTag(list.destination) : null));

  const progress = el('div', { class: 'shop-progress', role: 'progressbar', 'aria-label': 'In the cart', 'aria-valuemin': '0', 'aria-valuemax': String(total), 'aria-valuenow': String(ticked.length), 'aria-valuetext': `${ticked.length} of ${total} in the cart` },
    el('span', { class: 'shop-progress-bar' }));
  progress.style.setProperty('--done', total ? String(ticked.length / total) : '0');

  const tools = el('div', { class: 'shop-tools' },
    segmented({ label: 'Group the lines', value: v.by, options: [{ value: 'aisle', label: 'By aisle' }, { value: 'recipe', label: 'By recipe' }],
      onChange: (by) => { v.by = by; writeGrouping(by); render(); } }),
    sendMenu(v).wrap,
    listMenu(v).wrap);
  tools.querySelector('.segmented').dataset.fkey = 'grouping';

  const groups = groupLines(detail, v.by);
  const main = el('div', { class: 'shop-main' },
    write ? v.addForm : null,
    v.msg,
    el('div', { class: 'shop-board' },
      groups.length ? groups.map((g) => groupSection(v, g)) : emptyState({ icon: 'cart', title: ticked.length ? 'Everything is in the cart' : 'Nothing to buy yet', headingLevel: 2,
        message: ticked.length ? 'Clear the cart when you are done.' : write ? 'Add an item above, or use “Add to list” on a recipe’s page.' : 'Nothing is on this list.' }),
      ticked.length ? cartSection(v, ticked) : null));
  // the foot of the printed list goes under the last line, as the last entry of the last group
  // (printFoot says why); with nothing to buy it stands alone
  const lastLines = [...main.querySelectorAll('.shop-group > .shop-lines')].pop();
  if (lastLines) lastLines.append(v.foot);
  else main.querySelector('.shop-board').append(el('ul', { class: 'shop-lines' }, v.foot));

  setKids(v.page, head, offlineNote(v), progress, tools, el('div', { class: 'shop-layout' }, main, sidePanel(v)));
  // the focus goes back to the control it was on (by its key), or where an action put it
  const want = v.focusKey || keep;
  v.focusKey = null;
  if (want) {
    const target = v.page.querySelector(`[data-fkey="${CSS.escape(want)}"]`);
    if (target) target.focus({ preventScroll: true });
    else if (a && !a.isConnected) v.page.querySelector('h1')?.focus({ preventScroll: true });
  }
}

function syncTag(d) {
  const w = syncWords(d);
  return el('span', { class: ['shop-sync', 'is-' + w.kind] }, icon(w.kind === 'ok' ? 'check' : w.kind === 'pending' ? 'refresh' : 'warning', { class: 'icon-sm' }), w.text);
}

/** The list picker beside the title. */
function listPicker(v) {
  const lists = v.lists.slice();
  const active = lists.filter((l) => !l.archived);
  const archived = lists.filter((l) => l.archived);
  const item = (l) => ({ label: listLabel(l), checked: l.id === v.detail.list.id, href: l.is_default ? link.shopping() : link.shopping(l.id), count: l.counts ? l.counts.open : undefined });
  const items = [...active.map(item)];
  if (archived.length) items.push({ separator: true }, { header: el('span', { class: 'muted small' }, 'Archived') }, ...archived.map(item));
  if (canWrite()) items.push({ separator: true }, { label: 'New list…', icon: 'plus', onSelect: () => newList(v) });
  const trigger = button({ label: 'Choose a list', icon: 'chevron-down', iconOnly: true, variant: 'quiet', class: 'shop-picker', attrs: { 'data-fkey': 'picker' } });
  return menu({ trigger, label: 'Lists', items }).wrap;
}

/** The menu of list actions (and the link to staples and aisles). */
function listMenu(v) {
  const list = v.detail.list;
  const items = [];
  if (canWrite()) {
    items.push({ label: 'Rename…', icon: 'pencil', onSelect: () => renameList(v) });
    if (!list.is_default) items.push({ label: 'Make default', icon: 'check', onSelect: () => patchList(v, { is_default: true }, `“${list.name}” is now the default list.`) });
    if (!list.is_default && !list.archived) items.push({ label: 'Archive', icon: 'download', onSelect: () => archiveList(v) });
    if (list.archived) items.push({ label: 'Bring back from the archive', icon: 'upload', onSelect: () => patchList(v, { archived: false }, `“${list.name}” is back.`) });
    if (!list.is_default) items.push({ label: 'Delete…', icon: 'trash', danger: true, onSelect: () => deleteList(v) });
    items.push({ separator: true });
  }
  items.push({ label: 'Staples and aisles', icon: 'settings', href: link.staples() });
  const trigger = button({ label: 'List actions', icon: 'more', iconOnly: true, attrs: { 'data-fkey': 'list-actions' } });
  return menu({ trigger, label: 'List actions', items, align: 'end' });
}

/** "Send": the destination (when there is one), Copy as text, Print. */
function sendMenu(v) {
  const d = v.detail.list.destination;
  const items = [];
  if (d) {
    // the destination for its users (shopping-sync.js): the app and list there, the status, when
    // it last synced, the last error and the next try; "Sync now" with shopping_write, and for an
    // administrator the way to its settings. Nothing to set up here.
    items.push({ header: destinationHeader(d) });
    if (canWrite()) items.push({ label: 'Sync now', icon: 'refresh', onSelect: () => syncNow(v) });
    if (state.isAdmin()) items.push({ label: 'Set up in Settings', icon: 'settings', href: link.settings('shopping') });
    items.push({ separator: true });
  }
  items.push({ label: 'Copy as text', icon: 'copy', onSelect: () => copyText(v) });
  items.push({ label: 'Print', icon: 'print', onSelect: () => printWithQr() });
  const trigger = button({ label: 'Send', icon: 'external', attrs: { 'data-fkey': 'send' } });
  return menu({ trigger, label: 'Send', items, align: 'end' });
}

/**
 * The foot of the printed list only (`.print-only`), directly under the last line: a QR code of
 * the list's address on this server, captioned with the address written out, and when the paper
 * was printed (stampPrint). The address names the list by its id, also for the default list, so
 * the paper keeps opening this list when another one becomes the default. Made once per visit:
 * the code, drawn when core/qr.js has loaded (core/print-links.js), stays across repaints.
 *
 * It is an entry of the last group's list of lines (render): a browser keeps it on the sheet of
 * the line before it (`break-before: avoid`) only when the two are siblings, so it is never alone
 * on a new sheet.
 */
function printFoot(list) {
  const own = new URL(link.shopping(list.id), location.href).href;
  return el('li', { class: 'shop-print-foot print-only', 'aria-hidden': 'true' },
    printLink(own, 'This list on Simmer', own, { more: el('span', { class: 'shop-printed' }) }));
}

/**
 * "Printed 12 December, 17:49" in the foot, in the browser's locale and local time. Called on
 * `beforeprint`, which the Print item and the browser's own menu both fire: what a listener
 * changes before it returns is on the paper.
 */
function stampPrint() {
  const at = view && view.foot.querySelector('.shop-printed');
  if (at) at.textContent = 'Printed ' + new Date().toLocaleString(undefined, { day: 'numeric', month: 'long', hour: '2-digit', minute: '2-digit' });
}

/** "Sync now": ask the server to sync the list with its destination, then show the new status. */
async function syncNow(v) {
  let r;
  try {
    r = await syncList(v.detail.list.id);
  } catch (e) {
    if (live(v)) showError(e);
    return;
  }
  if (!live(v)) return;
  if (r && r.destination) v.detail.list.destination = r.destination;
  v.focusKey = 'send';
  render();
  toast(syncResultText(r), { kind: r && r.destination && r.destination.status === 'error' ? 'info' : 'ok' });
}

async function copyText(v) {
  let text;
  try {
    ({ text } = await api(listPath(v.detail.list.id, '/text')));
  } catch (e) {
    if (live(v)) showError(e);
    return;
  }
  if (!live(v)) return;
  try {
    await navigator.clipboard.writeText(text);
    toast('The list is copied as text.');
  } catch {
    // no clipboard (an insecure address, or refused): show the text to copy by hand
    const area = el('textarea', { class: 'textarea shop-copy-text', readonly: true, rows: 10, 'aria-label': 'The list as text' }, text);
    dialog({ title: 'Copy the list', body: [el('p', {}, 'The browser did not let Simmer copy it. Select the text and copy it yourself.'), area], initialFocus: area });
    area.select();
  }
}

// ---- one group, one line -----------------------------------------------------------------------

function groupSection(v, g) {
  const id = uid('shop-g');
  return el('section', { class: 'shop-group', 'aria-labelledby': id, dataset: { group: g.key } },
    el('h2', { class: 'shop-group-title', id }, el('span', {}, g.title), el('span', { class: 'shop-count' }, ` · ${g.items.length}`, vh(g.items.length === 1 ? ' line' : ' lines'))),
    el('ul', { class: 'shop-lines' }, g.items.map((it) => line(v, it))));
}

function cartSection(v, ticked) {
  const id = uid('shop-cart');
  return el('section', { class: 'shop-cart', 'aria-labelledby': id },
    el('div', { class: 'shop-cart-head' },
      el('h2', { class: 'shop-group-title', id, tabindex: '-1', dataset: { fkey: 'cart' } }, el('span', {}, 'In the cart'), el('span', { class: 'shop-count' }, ` · ${ticked.length}`, vh(ticked.length === 1 ? ' line' : ' lines'))),
      canWrite() ? button({ label: 'Clear', size: 'sm', variant: 'quiet', class: 'shop-clear', onClick: () => clearCart(v, ticked.length), attrs: { 'data-fkey': 'clear' } }) : null),
    el('ul', { class: 'shop-lines' }, ticked.map((it) => line(v, it))));
}

/** One line of the list (open or ticked). */
function line(v, it) {
  const write = canWrite();
  const tickable = canTick();
  const { amount, name } = lineParts(it);
  const text = el('span', { class: 'shop-text' },
    amount ? el('strong', { class: 'shop-amount' }, amount) : null, amount ? ' ' : null, el('span', { class: 'shop-name' }, name),
    it.unit_hint ? el('span', { class: 'shop-hint' }, ' ', it.unit_hint) : null);
  const metaId = uid('shop-m');
  const info = lineInfo(v, it, metaId);
  let tick;
  if (tickable) {
    const box = el('input', { type: 'checkbox', class: 'shop-check', checked: it.checked, 'aria-describedby': info.childNodes.length ? metaId : null, dataset: { fkey: 'tick:' + it.id } });
    box.addEventListener('change', () => tick_(v, it, box.checked));
    tick = el('label', { class: 'shop-tick' }, box, text);
  } else {
    tick = el('div', { class: 'shop-tick is-static' }, el('span', { class: ['shop-box', it.checked && 'is-on'], 'aria-hidden': 'true' }, it.checked ? icon('check') : null), text, it.checked ? vh(' (in the cart)') : null);
  }
  const more = write ? button({ label: `Change ${it.display_text}`, icon: 'more', iconOnly: true, variant: 'quiet', class: 'shop-more', onClick: () => openItem(v, it), attrs: { 'data-fkey': 'more:' + it.id } }) : null;
  return el('li', { class: ['shop-line', it.checked && 'is-checked'], dataset: { itemId: it.id } },
    el('div', { class: 'shop-line-row' }, tick, more),
    info.childNodes.length ? info : null);
}

/** What is said under a line: sources, why apart, question, hand change, notes. */
function lineInfo(v, it, id) {
  const write = canWrite();
  const kids = [];
  const src = sourceWords(it);
  const why = apartWords(it.apart);
  if (why || src || it.changed_remote || it.extra_of) {
    kids.push(el('p', { class: 'shop-meta' },
      why ? el('span', { class: 'shop-apart' }, icon('warning', { class: 'icon-sm' }), why) : null,
      it.changed_remote ? el('span', { class: 'shop-remote' }, icon('refresh', { class: 'icon-sm' }), 'changed in the linked app') : null,
      it.extra_of ? el('span', { class: 'shop-extra' }, 'more than what is in the cart') : null,
      src ? el('span', { class: 'shop-src' }, src) : null));
  }
  if (it.override_text) {
    kids.push(el('p', { class: 'shop-override' }, `Changed by hand, calculated amount: ${it.calculated_text || 'none'}.`,
      write && !it.checked ? [' ', el('button', { type: 'button', class: 'link-btn', dataset: { fkey: 'reset:' + it.id }, onclick: () => resetOverride(v, it) }, 'Use the calculated amount')] : null));
  }
  if (it.note) kids.push(el('p', { class: 'shop-note' }, icon('note', { class: 'icon-sm' }), it.note));
  if (it.bought_note) kids.push(el('p', { class: 'shop-bought' }, it.bought_note));
  if (it.question && !it.checked && write) kids.push(questionBox(v, it));
  return el('div', { class: 'shop-info', id }, kids);
}

/** The question of a line that can still be answered. */
function questionBox(v, it) {
  const q = it.question;
  const box = el('div', { class: 'shop-question', role: 'group', 'aria-label': `Combine the amounts of ${it.name}?` });
  const ask = () => setKids(box,
    el('p', { class: 'shop-q-text' }, `Combine ${q.amounts.join(' and ')}?`, q.suggestion ? ` Suggested: ${q.suggestion.text}.` : ''),
    el('div', { class: 'cluster shop-q-actions' },
      q.suggestion ? button({ label: `Use “${q.suggestion.text}”`, size: 'sm', variant: 'primary', onClick: () => answer(v, it, { use: 'suggestion' }), attrs: { 'data-fkey': 'q-use:' + it.id } }) : null,
      button({ label: 'Keep apart', size: 'sm', onClick: () => answer(v, it, { use: 'apart' }), attrs: { 'data-fkey': 'q-apart:' + it.id } }),
      button({ label: 'Type it', size: 'sm', variant: 'quiet', onClick: typeIt, attrs: { 'data-fkey': 'q-type:' + it.id } })));
  const typeIt = () => {
    v.editing.add(it.id);
    const inp = input({ name: 'answer', value: q.suggestion ? q.suggestion.text : '', autocomplete: 'off' });
    const f = field({ label: `What to buy of ${it.name}`, control: inp });
    const cancel = () => { ask(); box.querySelector('[data-fkey^="q-type"]')?.focus(); doneEditing(it.id); };
    const form = el('form', { class: 'shop-q-form', onsubmit: (e) => {
      e.preventDefault();
      const t = inp.value.trim();
      if (!t) { f.setError('Type what to buy, for example “4 onions”.'); inp.focus(); return; }
      v.editing.delete(it.id);
      answer(v, it, { use: 'text', text: t });
    } }, f, el('div', { class: 'cluster' }, button({ label: 'Save', type: 'submit', size: 'sm', variant: 'primary' }), button({ label: 'Cancel', size: 'sm', onClick: cancel })));
    inp.addEventListener('keydown', (e) => { if (e.key === 'Escape') { e.preventDefault(); cancel(); } });
    setKids(box, form);
    inp.focus();
    inp.select();
  };
  ask();
  return box;
}

// ---- actions on lines --------------------------------------------------------------------------

/** Put an answered or changed item in place of the old one. */
function replaceItem(v, item) {
  const i = v.detail.items.findIndex((x) => x.id === item.id);
  if (i >= 0) v.detail.items[i] = item; else v.detail.items.push(item);
}

/** The next open line after `id` in the order shown (where the focus goes after a tick). */
function nextOpen(v, id) {
  const order = groupLines(v.detail, v.by).flatMap((g) => g.items.map((x) => x.id));
  const i = order.indexOf(id);
  return order[i + 1] || order[i - 1] || null;
}

async function tick_(v, it, checked) {
  if (!live(v)) return;
  // shown at once; the focus stays in the open list (the next line), or on the cart's heading
  const next = checked ? nextOpen(v, it.id) : null;
  const before = { ...it };
  Object.assign(it, { checked, bought_text: checked ? it.display_text : null });
  v.focusKey = checked ? (next ? 'tick:' + next : 'cart') : 'tick:' + it.id;
  render();
  announce(checked ? `${it.display_text}: in the cart.` : `${it.display_text}: back on the list.`);
  const undo = () => {
    if (!checked) return;
    if (v.undo) v.undo.dismiss();
    v.undo = toast(`Ticked “${it.display_text}”.`, { action: { label: 'Undo', onClick: () => { v.undo = null; const cur = v.detail.items.find((x) => x.id === it.id); if (cur && cur.checked) tick_(v, cur, false); } } });
  };
  // on a kept copy the tick is kept for later; so is one whose request gets no answer
  const r = v.offline ? LATER : await run(v, async () => {
    try {
      return await write(listPath(v.detail.list.id, '/check'), 'POST', { items: [{ id: it.id, checked }] });
    } catch (e) {
      if (offline.noAnswer(e) && offline.active()) return LATER;
      throw e;
    }
  });
  if (!live(v)) return;
  if (r === LATER) {
    const n = await outbox.add(v.detail.list.id, it.id, checked);
    if (!live(v)) return;
    if (!n) {
      // this browser keeps nothing (full, or a private window): back as it was
      Object.assign(it, before);
      render();
      setKids(v.msg, banner({ kind: 'error', message: 'The tick could not be kept on this device, and the server cannot be reached. Try again when the connection is back.' }));
      return;
    }
    v.waiting = n;
    keepCopy(v);
    if (v.offline) paintNote(v); else goOffline(v);
    undo();
    return;
  }
  if (!r) {
    // not sent: back as it was (a 409 has read the list already)
    const cur = v.detail.items.find((x) => x.id === it.id);
    if (cur && cur.checked === checked) { Object.assign(cur, before); render(); }
    return;
  }
  for (const x of r.applied || []) replaceItem(v, x);
  noteChange(v, r.change);
  // an untick may have joined the line with its extra line: read what the server made of it
  if (!checked) v.pending = true;
  render();
  if (v.pending && !busy(v)) refresh(v);
  undo();
}

async function answer(v, it, body) {
  const r = await run(v, () => write(itemPath(it.id, '/answer'), 'POST', { ...body, expected_revision: it.revision }));
  doneEditing(it.id);
  if (!r || !live(v)) return;
  replaceItem(v, r.item);
  noteChange(v, r.change);
  v.focusKey = 'tick:' + it.id;
  render();
  announce(`Now: ${r.item.display_text}.`);
}

async function resetOverride(v, it) {
  const r = await run(v, () => write(itemPath(it.id), 'PATCH', { reset_override: true, expected_revision: it.revision }));
  if (!r || !live(v)) return;
  replaceItem(v, r.item);
  noteChange(v, r.change);
  v.focusKey = 'tick:' + it.id;
  render();
  toast(`Back to the calculated amount: ${r.item.display_text}.`);
}

/**
 * The name a line's food is made a staple under: the line's name, whose food key is the line's,
 * unless the name was changed by hand (the key stays the first one's): then the key itself.
 */
const stapleName = (it) => (it.override_text ? it.food_key : it.name);

/** Is a food key a staple (its key, or a synonym's: synonyms are compared as typed, lower case)? */
const isStaple = (staples, key) => staples.some((s) => s.food_key === key || (s.synonyms || []).some((x) => String(x).trim().toLowerCase() === key));

/** Open a line's sheet (views/shopping-item.js). */
function openItem(v, it) {
  v.editing.add(it.id);
  // "I always have this": only for a food that is not a staple (the staples are read meanwhile)
  const staple = it.food_key ? {
    name: stapleName(it),
    offer: api('/api/shopping/staples').then((r) => !isStaple(r.staples || [], it.food_key)),
    make: () => write('/api/shopping/staples/' + encodeURIComponent(stapleName(it)), 'PUT', {}),
  } : null;
  if (staple) staple.offer.catch(() => {});
  withModule(loadItemSheet, (m) => m.openItemSheet(it, {
    aisles: v.detail.aisles,
    staple,
    save: async (changes) => {
      v.writes += 1;
      try {
        const r = await write(itemPath(it.id), 'PATCH', { ...changes, expected_revision: it.revision });
        if (!live(v)) return r;
        replaceItem(v, r.item);
        noteChange(v, r.change);
        return r;
      } catch (e) {
        if (isConflict(e)) { e.conflict = true; }
        throw e;
      } finally { v.writes -= 1; }
    },
    remove: () => removeLine(v, it),
    closed: (outcome) => {
      if (!live(v)) return;
      v.editing.delete(it.id);
      if (outcome === 'conflict') { failed(v, Object.assign(new Error('conflict'), { status: 409 })); return; }
      if (outcome === 'staple') { removeStapled(v, it); return; }
      if (outcome === 'saved') {
        render();
        toast('The line is changed.');
        // after the sheet has given the focus back (to the old, replaced button): the line's button
        setTimeout(() => { if (live(v)) v.page.querySelector(`[data-fkey="${CSS.escape('more:' + it.id)}"]`)?.focus({ preventScroll: true }); }, 0);
      }
      if (v.pending && !busy(v)) refresh(v);
    },
  }), () => live(v)).then((x) => { if (x === undefined && view === v) v.editing.delete(it.id); });
}

/** Delete a line now; "Undo" brings it back as it was (POST …/restore). */
async function removeLine(v, it) {
  const next = nextOpen(v, it.id);
  const r = await run(v, () => write(itemPath(it.id), 'DELETE'));
  if (!r || !live(v)) return;
  v.detail.items = v.detail.items.filter((x) => x.id !== it.id);
  noteChange(v, r.change);
  v.focusKey = next ? 'tick:' + next : 'add';
  render();
  if (v.undo) v.undo.dismiss();
  const text = it.display_text;
  v.undo = toast(`Deleted “${text}”.`, { action: { label: 'Undo', onClick: () => { v.undo = null; restoreLine(v, it); } } });
}

/**
 * The line's food was just made a staple (the sheet did that): delete the line as Delete does;
 * "Undo" restores it and takes the staple back. When the delete fails the staple stays, and the
 * error says the line is still there.
 */
async function removeStapled(v, it) {
  const name = stapleName(it);
  const next = nextOpen(v, it.id);
  v.writes += 1;
  let r;
  try {
    r = await write(itemPath(it.id), 'DELETE');
  } catch (e) {
    if (!live(v)) return;
    if (isConflict(e)) { await failed(v, e); return; }
    setKids(v.msg, errorBanner(e, ' ', `${capital(name)} is a staple now, but this line could not be taken off the list.`));
    return;
  } finally {
    v.writes -= 1;
    if (live(v) && v.pending && !busy(v)) refresh(v);
  }
  if (!live(v)) return;
  v.detail.items = v.detail.items.filter((x) => x.id !== it.id);
  noteChange(v, r.change);
  v.focusKey = next ? 'tick:' + next : 'add';
  render();
  if (v.undo) v.undo.dismiss();
  v.undo = toast(`${capital(name)} is a staple now, and off this list.`, { action: { label: 'Undo', onClick: () => { v.undo = null; unstaple(v, it, name); } } });
}

/** Undo "I always have this": the line comes back (as Undo of a delete does) and the staple goes. */
async function unstaple(v, it, name) {
  const [back] = await Promise.all([
    restoreLine(v, it, false),
    write('/api/shopping/staples/' + encodeURIComponent(name), 'DELETE').catch((e) => {
      if (e.status === 404 || !live(v)) return;
      showError(e);
    }),
  ]);
  if (back && live(v)) toast(`“${back.display_text}” is back on the list, and ${name} is not a staple any more.`);
}

/**
 * Bring a deleted line back with its links to recipes: a ticked one ticked; an open one joins
 * the open line of its food when there is one meanwhile (the answer is then that line).
 */
async function restoreLine(v, it, say = true) {
  const r = await run(v, () => write(itemPath(it.id, '/restore'), 'POST'));
  if (!r || !live(v)) return undefined;
  replaceItem(v, r.item);
  noteChange(v, r.change);
  v.focusKey = 'tick:' + r.item.id;
  render();
  if (say) toast(`“${r.item.display_text}” is back on the list.`);
  // the recipes on the list name their lines again: read them
  v.pending = true;
  if (!busy(v)) refresh(v);
  return r.item;
}

async function clearCart(v, n) {
  const ok = await confirmDialog({ title: 'Clear the cart?', message: `${plural(n, 'ticked line')} will be taken off the list.`, confirmLabel: 'Clear', danger: true });
  if (!ok || !live(v)) return;
  const r = await run(v, () => write(listPath(v.detail.list.id, '/clear-checked'), 'POST'));
  if (!r || !live(v)) return;
  v.detail.items = v.detail.items.filter((x) => !x.checked);
  noteChange(v, r.change);
  v.focusKey = 'add';
  render();
  toast(`The cart is cleared (${plural(r.removed, 'line')}).`);
}

// ---- adding --------------------------------------------------------------------------------------

function buildAddForm() {
  const v = view;
  const inp = input({ name: 'item', autocomplete: 'off', enterkeyhint: 'done', placeholder: 'Add an item, e.g. “2 lemons”, or paste a list', 'aria-label': 'Add an item', dataset: { fkey: 'add' } });
  const addBtn = button({ label: 'Add', icon: 'plus', type: 'submit', attrs: { 'data-fkey': 'add-btn', 'aria-label': 'Add', title: 'Add' } });
  const form = el('form', { class: 'shop-add', onsubmit: async (e) => {
    e.preventDefault();
    const t = inp.value.trim();
    if (!t) { inp.focus(); return; }
    setBusy(addBtn, true, 'Adding…');
    const ok = await addText(v, t);
    setBusy(addBtn, false);
    if (ok && view === v) { inp.value = ''; inp.focus(); }
  } }, el('div', { class: 'input-wrap' }, icon('plus'), inp), addBtn);
  // a pasted list of several lines adds every line (an input would join them into one)
  inp.addEventListener('paste', async (e) => {
    const t = e.clipboardData && e.clipboardData.getData('text');
    if (!t || !/\r?\n/.test(t.trim())) return;
    e.preventDefault();
    const ok = await addText(v, inp.value ? inp.value + '\n' + t : t);
    if (ok && view === v) inp.value = '';
  });
  v.addInput = inp;
  v.addForm = form;
}

/** Add free text (one or several lines). Resolves true when added. */
async function addText(v, text, { quiet = false } = {}) {
  const r = await run(v, () => write(listPath(v.detail.list.id, '/items'), 'POST', { text }));
  if (!r || !live(v)) return false;
  for (const x of r.added || []) replaceItem(v, x);
  noteChange(v, r.change);
  render();
  if (!quiet) announce(r.added.length === 1 ? `Added ${r.added[0].display_text}.` : `Added ${plural(r.added.length, 'line')}.`);
  return true;
}

// ---- the side panel ------------------------------------------------------------------------------

function sidePanel(v) {
  const { recipes, skipped_staples: skipped } = v.detail;
  const rid = uid('shop-r'), sid = uid('shop-s');
  return el('aside', { class: 'shop-side', 'aria-label': 'About this list' },
    el('section', { class: 'card shop-recipes', 'aria-labelledby': rid },
      el('h2', { class: 'shop-side-title', id: rid }, 'Recipes on this list'),
      recipes.length ? el('ul', { class: 'shop-recipe-list' }, topRecipes(recipes).map((r) => recipeRow(v, r)))
        : el('p', { class: 'muted' }, 'No recipes yet. Use “Add to list” on a recipe’s page.')),
    el('section', { class: 'card shop-staples', 'aria-labelledby': sid },
      el('h2', { class: 'shop-side-title', id: sid }, 'Staples skipped'),
      skipped.length ? [
        el('p', { class: 'muted small' }, `The recipes also use ${plural(skipped.length, 'staple')}, so they were left out. Running low on any?`),
        el('ul', { class: 'shop-skipped' }, skipped.map((s) => el('li', {}, canWrite()
          ? button({ label: `${s.name}`, icon: 'plus', size: 'sm', class: 'shop-skip-add', onClick: () => addText(v, [s.amount_text, s.name].filter(Boolean).join(' ')), attrs: { 'aria-label': `Add ${s.name}${s.amount_text ? ` (${s.amount_text})` : ''} to the list` } })
          : el('span', { class: 'tag' }, s.name)))),
      ] : el('p', { class: 'muted small' }, 'No staples were left out.'),
      el('p', { class: 'small' }, el('a', { href: link.staples() }, 'Staples and aisles'))));
}

/** The recipes that were not added as part of another one (a sub-recipe whose parent is gone counts too). */
const topRecipes = (recipes) => recipes.filter((r) => !r.parent_id || !recipes.some((p) => p.id === r.parent_id));
const subRecipesOf = (v, r) => v.detail.recipes.filter((x) => x.parent_id === r.id);
/** The lines of a recipe on the list and of its sub-recipes. */
const linesOf = (v, r) => [...new Set([...(r.item_ids || []), ...subRecipesOf(v, r).flatMap((x) => x.item_ids || [])])];

/** "8 servings" or "×1.5" (a recipe scaled by factor). */
const amountWords = (r) => (r.servings != null ? plural(+Number(r.servings).toFixed(2), 'serving') : `×${+Number(r.scale_factor || 1).toFixed(2)}`);

/**
 * One recipe of "Recipes on this list", with its sub-recipes nested under it. Hovering or focusing
 * it marks its lines; with `shopping_write` its menu (`.shop-recipe-actions`) changes servings,
 * refreshes it from the recipe, opens it, or removes it.
 */
function recipeRow(v, r, sub = false) {
  const title = r.recipe_exists ? el('a', { href: link.recipe(r.recipe_id), class: 'shop-recipe-title' }, r.recipe_title) : el('span', { class: 'shop-recipe-title' }, r.recipe_title);
  const subs = sub ? [] : subRecipesOf(v, r);
  const mine = sub ? (r.item_ids || []) : linesOf(v, r);
  let menuOpen = false;
  const li = el('li', { class: ['shop-recipe', sub && 'is-sub'], dataset: { listRecipeId: r.id } },
    el('div', { class: 'shop-recipe-head' },
      el('div', { class: 'shop-recipe-body' }, title,
        el('span', { class: 'muted small' }, [amountWords(r), plural(mine.length, 'line')].join(' · ')),
        !r.recipe_exists ? el('span', { class: 'muted small' }, 'The recipe is no longer in the collection.') : null,
        r.recipe_exists && r.recipe_changed ? el('span', { class: 'shop-recipe-changed' }, icon('refresh', { class: 'icon-sm' }), 'changed since it was added') : null),
      el('div', { class: 'shop-recipe-actions' }, canWrite() && !sub ? recipeMenu(v, r, (open) => { menuOpen = open; highlightLines(open ? mine : []); }).wrap : null)),
    subs.length ? el('ul', { class: 'shop-recipe-subs', 'aria-label': `Added with ${r.recipe_title}` }, subs.map((x) => recipeRow(v, x, true))) : null);
  // its lines light up while the pointer or the focus is on it (and while its menu is open)
  const head = li.firstElementChild;
  head.addEventListener('mouseenter', () => highlightLines(mine));
  head.addEventListener('mouseleave', () => { if (!menuOpen) highlightLines([]); });
  head.addEventListener('focusin', () => highlightLines(mine));
  head.addEventListener('focusout', (e) => { if (!menuOpen && !head.contains(e.relatedTarget)) highlightLines([]); });
  return li;
}

/** The menu of a recipe on the list. `lit(open)` follows it opening and closing. */
function recipeMenu(v, r, lit) {
  const items = [{ header: el('span', { class: 'muted small' }, `${r.recipe_title} · its lines are marked`) }];
  items.push({ label: 'Change servings…', icon: 'servings', onSelect: () => rescaleRecipe(v, r) });
  if (r.recipe_exists && r.recipe_changed) items.push({ label: 'Refresh from the recipe', icon: 'refresh', onSelect: () => refreshRecipe(v, r) });
  if (r.recipe_exists) items.push({ label: 'Open recipe', icon: 'link', href: link.recipe(r.recipe_id) });
  items.push({ separator: true }, { label: 'Remove from the list…', icon: 'trash', danger: true, onSelect: () => removeRecipe(v, r) });
  const trigger = button({ label: `Actions for ${r.recipe_title}`, icon: 'more', iconOnly: true, variant: 'quiet', class: 'shop-recipe-more', attrs: { 'data-fkey': 'recipe:' + r.id } });
  return menu({ trigger, label: r.recipe_title, items, align: 'end', onOpen: () => lit(true), onClose: () => lit(false) });
}

/** A write that answers the whole list (`{ detail, change }`): take it and draw it. */
function tookDetail(v, r) {
  v.detail = r.detail;
  noteChange(v, r.change);
  render();
}

/** "Change servings…": the sheet (views/shopping-recipe.js); a recipe with sub-recipes asks first. */
function rescaleRecipe(v, r) {
  const subs = subRecipesOf(v, r);
  v.editing.add('recipe:' + r.id);
  withModule(loadRecipeSheet, (m) => m.openRescale(r, {
    subs,
    save: async (amount) => {
      if (subs.length) {
        const names = subs.map((x) => x.recipe_title).join(', ');
        const ok = await confirmDialog({ title: `Change ${names} too?`, message: `${names} came onto the list with ${r.recipe_title}, so ${subs.length === 1 ? 'its' : 'their'} amounts change with it.`, confirmLabel: 'Change both' });
        if (!ok) return false;
      }
      const res = await run(v, () => write(listPath(v.detail.list.id, '/recipes/' + encodeURIComponent(r.id)), 'PATCH', { ...amount, expected_revision: v.detail.list.revision }));
      if (!res || !live(v)) return true;
      v.focusKey = 'recipe:' + r.id;
      tookDetail(v, res);
      const now = res.detail.recipes.find((x) => x.id === r.id);
      toast(now ? `${r.recipe_title}: now ${amountWords(now)}.` : `${r.recipe_title} is changed.`);
      return true;
    },
    closed: () => {
      doneEditing('recipe:' + r.id);
      // after the sheet has given the focus back (to a button a redraw may have replaced): its menu button
      setTimeout(() => { if (live(v)) v.page.querySelector(`[data-fkey="${CSS.escape('recipe:' + r.id)}"]`)?.focus({ preventScroll: true }); }, 0);
    },
  }), () => live(v)).then((x) => { if (x === undefined && view === v) doneEditing('recipe:' + r.id); });
}

async function removeRecipe(v, r) {
  const mine = linesOf(v, r);
  const ids = new Set([r.id, ...subRecipesOf(v, r).map((x) => x.id)]);
  const items = v.detail.items.filter((it) => mine.includes(it.id));
  const shared = items.filter((it) => (it.sources || []).some((s) => s.kind !== 'recipe' || !ids.has(s.list_recipe_id)));
  const kept = items.filter((it) => !shared.includes(it) && (it.checked || it.override_text));
  const own = items.length - shared.length - kept.length;
  const subs = subRecipesOf(v, r);
  const parts = [`${plural(own, 'line')} of its own ${own === 1 ? 'goes' : 'go'}.`];
  if (shared.length) parts.push(`Its share comes off ${plural(shared.length, 'line')} it shares with other recipes (${shared.map((it) => it.name).join(', ')}).`);
  if (kept.length) parts.push(`${plural(kept.length, 'line')} you ticked or changed by hand ${kept.length === 1 ? 'stays' : 'stay'}.`);
  if (subs.length) parts.push(`${subs.map((x) => x.recipe_title).join(', ')}, added with it, ${subs.length === 1 ? 'goes' : 'go'} too.`);
  const ok = await confirmDialog({ title: `Remove “${r.recipe_title}” from the list?`, message: parts.join(' '), confirmLabel: 'Remove', danger: true });
  if (!ok || !live(v)) return;
  const res = await run(v, () => write(listPath(v.detail.list.id, '/recipes/' + encodeURIComponent(r.id) + '?expected_revision=' + encodeURIComponent(v.detail.list.revision)), 'DELETE'));
  if (!res || !live(v)) return;
  highlightLines([]);
  v.focusKey = 'add';
  tookDetail(v, res);
  toast(`“${r.recipe_title}” is off the list.`);
}

async function refreshRecipe(v, r) {
  const res = await run(v, () => write(listPath(v.detail.list.id, '/recipes/' + encodeURIComponent(r.id) + '/refresh'), 'POST', { expected_revision: v.detail.list.revision }));
  if (!res || !live(v)) return;
  v.focusKey = 'recipe:' + r.id;
  tookDetail(v, res);
  // lines of foods whose line was removed from the list are not added back
  const off = (res.skipped || []).length;
  toast(off ? `“${r.recipe_title}” is up to date with the recipe. ${plural(off, 'line')} you removed from the list ${off === 1 ? 'stays' : 'stay'} off.` : `“${r.recipe_title}” is up to date with the recipe.`);
}

/** Mark the lines with these ids (a recipe's `item_ids`); none: unmark all. */
export function highlightLines(ids = []) {
  if (!view) return;
  const want = new Set(ids);
  for (const li of view.page.querySelectorAll('.shop-line')) li.classList.toggle('is-highlighted', want.has(li.dataset.itemId));
}

// ---- lists ---------------------------------------------------------------------------------------

/** Ask for a name in a dialog; resolves the name or null. */
function askName({ title, label, value = '', confirmLabel }) {
  return new Promise((resolve) => {
    const inp = input({ name: 'list-name', value, autocomplete: 'off', maxlength: '80' });
    const f = field({ label, control: inp });
    let done = false;
    const ok = button({ label: confirmLabel, variant: 'primary', type: 'submit' });
    const form = el('form', { onsubmit: (e) => {
      e.preventDefault();
      const n = inp.value.trim();
      if (!n) { f.setError('Give the list a name.'); inp.focus(); return; }
      done = true; resolve(n); ctl.close(true);
    } }, f);
    ok.addEventListener('click', (e) => { e.preventDefault(); form.requestSubmit(); });
    const ctl = dialog({ title, body: form, initialFocus: inp, actions: [button({ label: 'Cancel', onClick: () => ctl.close(false) }), ok], onClose: () => { if (!done) resolve(null); } });
    inp.select();
  });
}

async function newList(v) {
  const name = await askName({ title: 'New list', label: 'Name', confirmLabel: 'Create' });
  if (!name || !live(v)) return;
  const r = await run(v, () => write('/api/shopping/lists', 'POST', { name }));
  if (!r || !live(v)) return;
  toast(`“${r.name}” is created.`);
  navigate(link.shopping(r.id));
}

async function renameList(v) {
  const list = v.detail.list;
  const name = await askName({ title: 'Rename the list', label: 'Name', value: list.name, confirmLabel: 'Rename' });
  if (!name || name === list.name || !live(v)) return;
  await patchList(v, { name }, `The list is now called “${name}”.`);
}

async function patchList(v, changes, done) {
  const r = await run(v, () => write(listPath(v.detail.list.id), 'PATCH', { ...changes, expected_revision: v.detail.list.revision }));
  if (!r || !live(v)) return false;
  noteChange(v, r.change);
  Object.assign(v.detail.list, r);
  v.lists = v.lists.map((l) => (l.id === r.id ? r : changes.is_default ? { ...l, is_default: false } : l));
  render();
  if (done) toast(done);
  return true;
}

async function archiveList(v) {
  const list = v.detail.list;
  const ok = await confirmDialog({ title: `Archive “${list.name}”?`, message: 'It leaves the list picker’s main part. You can bring it back from “Archived”.', confirmLabel: 'Archive' });
  if (!ok || !live(v)) return;
  if (await patchList(v, { archived: true }, `“${list.name}” is archived.`)) navigate(link.shopping());
}

async function deleteList(v) {
  const list = v.detail.list;
  const ok = await confirmDialog({ title: `Delete “${list.name}”?`, message: `Its ${plural(list.counts ? list.counts.open + list.counts.checked : v.detail.items.length, 'line')} go with it. This cannot be undone.`, confirmLabel: 'Delete', danger: true });
  if (!ok || !live(v)) return;
  const r = await run(v, () => write(listPath(list.id), 'DELETE'));
  if (!r || !live(v)) return;
  toast(`“${list.name}” is deleted.`);
  navigate(link.shopping());
}
