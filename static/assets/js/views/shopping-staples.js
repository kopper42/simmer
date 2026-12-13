// Staples and aisles: docs/SHOPPING_LISTS.md section 3.5, against the API of docs/SHOPPING_API.md
// ("Staples, aisles and household settings").
//
// The page has three sections, each under its own address, with a menu of them on the left (above
// the section on a narrow screen): Staples (#/shopping/staples), Aisle order (#/shopping/aisles)
// and Aisle for each food (#/shopping/foods). The router calls update() for a change of section.
//
// - "Skip staples when adding recipes": the household switch (PUT /api/shopping/settings).
// - The staples: each with its synonyms (edited in a small dialog), "Running low" (a toggle), and
//   Remove; a field adds one. Suggestions from the collection can be added or dismissed.
// - The aisles of the store in order: each row has a handle that is dragged (mouse, touch, pen;
//   Pointer Events, written here) or moved with the Up and Down arrow keys, then Rename, Remove,
//   and a field to add one. Every change sends the whole order (PUT /api/shopping/aisles).
//   "Other" cannot be renamed or removed; items of a removed aisle go to Other, and the page says so.
//   With several stores (a restored backup can bring one) a picker chooses the store. A store can
//   be renamed (PATCH /api/shopping/stores/{id}), and removed while no list is sorted by it and it
//   is not the last one (DELETE; the server says which list uses it).
// - "Aisle for each food": the foods Simmer knows an aisle for (GET /api/shopping/foods),
//   searchable, each with a picker of the aisles (PUT /api/shopping/foods/{name}/aisle) and where
//   the aisle came from (a rule, the AI, or set by hand). A name typed into the search that is
//   not one of them can be given an aisle there, before the food is ever on a list.
// - Without `shopping_write` everything is shown and nothing can be changed.

import { el, setKids, uid } from '../core/dom.js';
import { icon } from '../core/icons.js';
import { api } from '../core/api.js';
import * as state from '../core/state.js';
import { link, reload, setTitle } from '../core/router.js';
import { pageHead, button, toast, dialog, confirmDialog, field, input, errorBanner, loading, skeleton, announce, setBusy, select } from '../core/ui.js';
import { plural } from '../core/format.js';
import { write, canWrite } from './shopping-common.js';

let view = null;
let offSession = null;

/** The sections, in the order of the menu (`label` is the short name there). `card(v)` builds the one that is open. */
const SECTIONS = [
  { id: 'staples', title: 'Staples', card: (v) => staplesCard(v) },
  { id: 'aisles', title: 'Aisle order', card: (v) => aislesCard(v) },
  { id: 'foods', title: 'Aisle for each food', label: 'Food aisles', card: (v) => foodsCard(v) },
];
const sectionOf = (ctx) => (SECTIONS.find((s) => s.id === ctx.params.section) || SECTIONS[0]).id;

/**
 * Show the page.
 * @param {{ main: HTMLElement, params: { section?: string }, current: () => boolean }} ctx
 */
export async function show(ctx) {
  if (offSession) { offSession(); offSession = null; }
  const gone = view;
  view = null;
  if (gone && gone.drag) gone.drag.end(false);
  const head = pageHead({ title: 'Staples and aisles', back: { href: link.shopping(), label: 'Shopping list' },
    lead: 'What the household keeps in, the order of the aisles in the store, and the aisle each food is in.' });
  const menu = el('nav', { class: 'set-menu shop-menu', 'aria-label': 'Sections of staples and aisles' },
    el('ul', {}, SECTIONS.map((s) => el('li', {}, el('a', { class: 'set-item', href: link.staples(s.id), dataset: { section: s.id } }, s.label || s.title)))));
  const slot = el('div', { class: 'set-slot shop-slot' });
  const page = el('div', { class: 'page shop-staples-page' }, head, el('div', { class: 'set-layout' }, menu, slot));
  markMenu(menu, sectionOf(ctx));
  setKids(ctx.main, page);
  setKids(slot, loading('Loading staples and aisles…', skeleton('card')));
  let staples, aisles, foods;
  try {
    [staples, aisles, foods] = await Promise.all([api('/api/shopping/staples'), api('/api/shopping/aisles'), api('/api/shopping/foods')]);
  } catch (e) {
    if (!ctx.current()) return;
    setKids(slot, errorBanner(e, ' ', button({ label: 'Try again', icon: 'refresh', size: 'sm', onClick: () => show(ctx) })));
    return;
  }
  if (!ctx.current()) return;
  view = { ctx, page, menu, slot, section: sectionOf(ctx), staples, aisles, foods: foods.foods, foodQuery: '', foodsAll: false, store: aisles.stores[0] ? aisles.stores[0].id : null, chain: Promise.resolve(), focusKey: null };
  render();
  let was = JSON.stringify([state.shoppingOn(), canWrite()]);
  offSession = state.onSession(() => {
    if (!view || !view.page.isConnected) { if (offSession) { offSession(); offSession = null; } view = null; return; }
    const now = JSON.stringify([state.shoppingOn(), canWrite()]);
    if (now !== was) { was = now; reload(); }
  });
}

/** Another section (the address changed, the page stays): to the top, the focus on its title. */
export function update(ctx) {
  const v = view;
  // still loading, or the page failed in between: start again with the section the address names
  if (!v || !v.page.isConnected) return show(ctx);
  v.ctx = ctx;
  v.section = sectionOf(ctx);
  v.focusKey = null;
  render();
  window.scrollTo(0, 0);
  const h = v.slot.querySelector('h2');
  if (h) h.focus({ preventScroll: true });
  return undefined;
}

function markMenu(menu, section) {
  for (const a of menu.querySelectorAll('.set-item')) {
    if (a.dataset.section === section) a.setAttribute('aria-current', 'page'); else a.removeAttribute('aria-current');
  }
  const s = SECTIONS.find((x) => x.id === section);
  setTitle(`${s.title} · Staples and aisles`);
}

/**
 * Nothing to keep: every change is saved as it is made. The router asks this before a change of
 * section too, so the page is not given up here: the session is no longer followed once the page
 * is gone (below), and show() starts afresh.
 */
export function leave() {
  // a drag in progress is put back: nothing is sent, nothing is left behind
  if (view && view.drag) view.drag.end(false);
  return true;
}

const live = (v) => v && view === v && v.ctx.current();

function render() {
  const v = view;
  const a = document.activeElement;
  const keep = a && v.page.contains(a) ? a.dataset.fkey : null;
  markMenu(v.menu, v.section);
  setKids(v.slot, el('div', { class: 'shop-msg' }), SECTIONS.find((s) => s.id === v.section).card(v));
  const want = v.focusKey || keep;
  v.focusKey = null;
  if (want) {
    const t = v.page.querySelector(`[data-fkey="${CSS.escape(want)}"]`);
    if (t) t.focus({ preventScroll: true });
    else if (a && !a.isConnected) v.page.querySelector('h1')?.focus({ preventScroll: true });
  }
}

function showError(v, e) {
  const box = v.page.querySelector('.shop-msg');
  if (box) { setKids(box, errorBanner(e)); box.scrollIntoView({ block: 'nearest' }); }
}

/** Run writes one after another (the aisle order must not cross itself); an error is shown. */
function queue(v, fn) {
  const p = v.chain.then(async () => {
    if (!live(v)) return undefined;
    const box = v.page.querySelector('.shop-msg');
    if (box) setKids(box);
    try {
      return await fn();
    } catch (e) {
      if (live(v)) showError(v, e);
      return undefined;
    }
  });
  v.chain = p.catch(() => {});
  return p;
}

// ---- staples -------------------------------------------------------------------------------------

function staplesCard(v) {
  const w = canWrite();
  const s = v.staples;
  const id = uid('st');
  const sw = el('input', { type: 'checkbox', role: 'switch', checked: s.skip_staples, disabled: !w, dataset: { fkey: 'skip' } });
  sw.addEventListener('change', () => queue(v, async () => {
    const r = await write('/api/shopping/settings', 'PUT', { skip_staples: sw.checked });
    if (!live(v)) return;
    v.staples.skip_staples = r.skip_staples;
    announce(r.skip_staples ? 'Staples are skipped when recipes are added.' : 'Staples are added like everything else.');
  }).then((r) => { if (r === undefined && live(v)) sw.checked = v.staples.skip_staples; }));
  const list = s.staples.length
    ? el('ul', { class: 'staple-list' }, s.staples.map((st) => stapleRow(v, st, w)))
    : el('p', { class: 'muted' }, 'No staples yet.');
  return el('section', { class: 'card card-lg shop-card', 'aria-labelledby': id },
    el('h2', { class: 'shop-card-title', id, tabindex: '-1' }, 'Staples'),
    el('p', { class: 'muted' }, 'Things you keep in the house. They are left out when a recipe is added to a list, and offered as one-tap additions instead. A staple marked “running low” goes on the default list the next time anything is added to it.'),
    el('label', { class: 'check shop-switch' }, sw, el('span', {}, 'Skip staples when adding recipes')),
    list,
    w ? addForm({ label: 'Add a staple', placeholder: 'e.g. kosher salt', key: 'staple-add', submit: (name) => putStaple(v, name, {}, `“${name}” is a staple now.`) }) : null,
    suggestions(v, w),
    el('p', { class: 'muted small' }, 'A staple matches an ingredient by its whole name or one of its synonyms: “kosher salt” with the synonym “salt” covers both, and neither covers “celery salt”.'));
}

function stapleRow(v, st, w) {
  return el('li', { class: ['staple', st.running_low && 'is-low'], dataset: { staple: st.food_key } },
    el('div', { class: 'staple-body' },
      el('span', { class: 'staple-name' }, st.name),
      st.running_low ? el('span', { class: 'tag staple-low' }, 'running low') : null,
      st.synonyms.length ? el('span', { class: 'muted small staple-syn' }, `also: ${st.synonyms.join(', ')}`) : null),
    w ? el('div', { class: 'staple-actions' },
      button({ label: 'Running low', size: 'sm', variant: 'quiet', class: 'staple-low-btn', attrs: { 'aria-pressed': String(!!st.running_low), 'aria-label': `${st.name} is running low`, 'data-fkey': 'low:' + st.food_key },
        onClick: () => putStaple(v, st.name, { running_low: !st.running_low }, null, 'low:' + st.food_key) }),
      button({ label: `Synonyms of ${st.name}`, icon: 'pencil', iconOnly: true, variant: 'quiet', onClick: () => editSynonyms(v, st), attrs: { 'data-fkey': 'syn:' + st.food_key } }),
      button({ label: `Remove ${st.name}`, icon: 'close', iconOnly: true, variant: 'quiet', onClick: () => removeStaple(v, st), attrs: { 'data-fkey': 'rm:' + st.food_key } })) : null);
}

function suggestions(v, w) {
  const list = v.staples.suggestions || [];
  if (!list.length) return null;
  const id = uid('sg');
  return el('section', { class: 'shop-suggest', 'aria-labelledby': id },
    el('h3', { class: 'shop-suggest-title', id }, icon('info', { class: 'icon-sm' }), 'Suggested from your collection'),
    el('ul', { class: 'shop-suggest-list' }, list.map((x) => el('li', { dataset: { suggestion: x.food_key } },
      el('span', {}, x.name, el('span', { class: 'muted small' }, ` (in ${plural(x.recipes, 'recipe')})`)),
      w ? el('span', { class: 'cluster' },
        button({ label: 'Add', size: 'sm', attrs: { 'aria-label': `Add ${x.name} as a staple`, 'data-fkey': 'sg-add:' + x.food_key }, onClick: () => putStaple(v, x.name, {}, `“${x.name}” is a staple now.`, 'staple-add') }),
        button({ label: 'Dismiss', size: 'sm', variant: 'quiet', attrs: { 'aria-label': `Dismiss ${x.name}`, 'data-fkey': 'sg-no:' + x.food_key }, onClick: () => dismiss(v, x) })) : null))));
}

/** Read the staples again (after a change that moves suggestions). */
async function reloadStaples(v) {
  const s = await api('/api/shopping/staples');
  if (live(v)) v.staples = s;
}

function putStaple(v, name, body, done, focusKey) {
  return queue(v, async () => {
    await write('/api/shopping/staples/' + encodeURIComponent(name), 'PUT', body);
    await reloadStaples(v);
    if (!live(v)) return true;
    v.focusKey = focusKey || null;
    render();
    if (done) toast(done);
    else if (body.running_low !== undefined) announce(body.running_low ? `${name}: running low.` : `${name}: not running low.`);
    return true;
  });
}

async function removeStaple(v, st) {
  await queue(v, async () => {
    await write('/api/shopping/staples/' + encodeURIComponent(st.name), 'DELETE');
    await reloadStaples(v);
    if (!live(v)) return;
    v.focusKey = 'staple-add';
    render();
    toast(`“${st.name}” is no longer a staple.`);
  });
}

function dismiss(v, x) {
  return queue(v, async () => {
    await write('/api/shopping/staples/dismiss', 'POST', { name: x.name });
    await reloadStaples(v);
    if (!live(v)) return;
    v.focusKey = 'staple-add';
    render();
    announce(`${x.name} will not be suggested again.`);
  });
}

function editSynonyms(v, st) {
  const inp = input({ name: 'synonyms', value: st.synonyms.join(', '), autocomplete: 'off', placeholder: 'e.g. salt, sea salt' });
  const f = field({ label: 'Synonyms', control: inp, hint: 'Other names this staple covers, separated by commas.', optional: true });
  let ctl;
  const save = async () => {
    const synonyms = inp.value.split(',').map((x) => x.trim()).filter(Boolean);
    ctl.close();
    await putStaple(v, st.name, { synonyms }, `The synonyms of “${st.name}” are saved.`, 'syn:' + st.food_key);
  };
  const form = el('form', { onsubmit: (e) => { e.preventDefault(); save(); } }, f);
  ctl = dialog({ title: `Synonyms of “${st.name}”`, body: form, initialFocus: inp,
    actions: [button({ label: 'Cancel', onClick: () => ctl.close() }), button({ label: 'Save', variant: 'primary', onClick: save })] });
}

/** A one-field form: label, input and Add. `submit(name)` resolves true when done. */
function addForm({ label, placeholder, key, submit }) {
  const inp = input({ name: key, autocomplete: 'off', placeholder, dataset: { fkey: key } });
  const btn = button({ label: 'Add', icon: 'plus', type: 'submit' });
  const f = field({ label, control: inp });
  return el('form', { class: 'shop-add-one', onsubmit: async (e) => {
    e.preventDefault();
    const name = inp.value.trim();
    if (!name) { f.setError('Type a name first.'); inp.focus(); return; }
    f.setError(null);
    setBusy(btn, true, 'Adding…');
    const ok = await submit(name);
    if (btn.isConnected) setBusy(btn, false);
    if (ok) { const again = document.querySelector(`[data-fkey="${key}"]`); if (again) { again.value = ''; again.focus(); } }
  } }, f, btn);
}

// ---- aisles --------------------------------------------------------------------------------------

const storeAisles = (v) => v.aisles.aisles.filter((a) => a.store_id === v.store).sort((a, b) => a.position - b.position);
const isOther = (a) => a.name === 'Other';

function aislesCard(v) {
  const w = canWrite();
  const id = uid('ai');
  const list = storeAisles(v);
  const stores = v.aisles.stores;
  const cur = stores.find((s) => s.id === v.store) || stores[0] || { name: '' };
  const picker = stores.length > 1 ? field({ label: 'Store', control: select({ name: 'store', dataset: { fkey: 'store' } }, stores.map((s) => ({ value: s.id, label: s.name })), v.store) }) : null;
  if (picker) picker.control.addEventListener('change', () => { v.store = picker.control.value; render(); });
  const storeRow = el('div', { class: 'shop-store' },
    picker || el('p', { class: 'shop-store-name' }, 'Store: ', el('strong', {}, cur.name)),
    w ? el('span', { class: 'cluster shop-store-actions' },
      button({ label: 'Rename store', icon: 'pencil', size: 'sm', variant: 'quiet', attrs: { 'aria-label': `Rename store ${cur.name}`, 'data-fkey': 'store-rename' }, onClick: () => renameStore(v, cur) }),
      stores.length > 1 ? button({ label: 'Remove store', icon: 'trash', size: 'sm', variant: 'quiet', attrs: { 'aria-label': `Remove store ${cur.name}`, 'data-fkey': 'store-remove' }, onClick: () => removeStore(v, cur) }) : null) : null);
  const hint = uid('ah');
  // a drag in progress keeps its rows through a re-render (an earlier save's answer); it draws
  // the list again when it ends
  const d = v.drag;
  const ol = d && d.store === v.store ? (d.stale = true, d.list) : el('ol', { class: 'aisle-list' }, list.map((a, i) => aisleRow(v, a, i, list.length, w, hint)));
  return el('section', { class: 'card card-lg shop-card', 'aria-labelledby': id },
    el('h2', { class: 'shop-card-title', id, tabindex: '-1' }, 'Aisle order'),
    el('p', { class: 'muted' }, 'Put the aisles in the order you walk through the store; the list follows it.',
      w ? ' To move an aisle, drag it by the dots at its left, or use the Up and Down arrow keys on them.' : null,
      ' Items of an aisle you remove go to Other.'),
    w ? el('p', { class: 'vh', id: d && d.store === v.store ? d.hint : hint }, 'Drag, or press the Up and Down arrow keys, to move an aisle.') : null,
    storeRow,
    ol,
    w ? addForm({ label: 'Add an aisle', placeholder: 'e.g. Bulk foods', key: 'aisle-add', submit: (name) => addAisle(v, name) }) : null);
}

function aisleRow(v, a, i, n, w, hint) {
  const other = isOther(a);
  let grip = null;
  if (w) {
    grip = button({ label: `Move ${a.name}`, icon: 'grip', iconOnly: true, variant: 'quiet', class: 'aisle-grip', attrs: { 'data-fkey': 'grip:' + a.id, 'aria-describedby': hint } });
    grip.addEventListener('keydown', (e) => {
      if (e.altKey || e.ctrlKey || e.metaKey || e.shiftKey || (e.key !== 'ArrowUp' && e.key !== 'ArrowDown')) return;
      e.preventDefault();
      if (v.drag) return;
      const at = storeAisles(v).findIndex((x) => x.id === a.id);
      moveTo(v, a, at + (e.key === 'ArrowUp' ? -1 : 1));
    });
    grip.addEventListener('pointerdown', (e) => startDrag(v, a, grip, hint, e));
  }
  return el('li', { class: 'aisle', dataset: { aisle: a.id } },
    grip,
    el('span', { class: 'aisle-name' }, a.name, other ? el('span', { class: 'muted small' }, ' (where unknown foods go)') : null),
    w && !other ? el('span', { class: 'aisle-actions' },
      button({ label: `Rename ${a.name}`, icon: 'pencil', iconOnly: true, variant: 'quiet', attrs: { 'data-fkey': 'ren:' + a.id }, onClick: () => renameAisle(v, a) }),
      button({ label: `Remove ${a.name}`, icon: 'trash', iconOnly: true, variant: 'quiet', attrs: { 'data-fkey': 'rma:' + a.id }, onClick: () => removeAisle(v, a) })) : null);
}

/** Send the store's aisles in this order (entries without id are new). */
function putAisles(v, entries, after) {
  return queue(v, async () => {
    const r = await write('/api/shopping/aisles', 'PUT', { store_id: v.store, aisles: entries.map((a) => (a.id ? { id: a.id, name: a.name } : { name: a.name })) });
    if (!live(v)) return true;
    v.aisles = r;
    after && after();
    render();
    return true;
  });
}

/** Move an aisle to place `to` (counted from 0) and save the order; outside the list or in its own place nothing happens. */
function moveTo(v, a, to) {
  const list = storeAisles(v);
  const i = list.findIndex((x) => x.id === a.id);
  if (i < 0 || to === i || to < 0 || to >= list.length) return;
  list.splice(to, 0, list.splice(i, 1)[0]);
  // the order is shown at once; the server's answer replaces it
  list.forEach((x, k) => { x.position = k + 1; });
  // the focus stays on the aisle's handle
  v.focusKey = 'grip:' + a.id;
  render();
  announce(`${a.name} moved to place ${to + 1} of ${list.length}.`);
  putAisles(v, list, () => { v.focusKey = 'grip:' + a.id; });
}

// ---- dragging an aisle by its handle ---------------------------------------------------------------

/** How close to the top or bottom of the window (px) the pointer scrolls the page, and how fast at most (px a frame). */
const EDGE_PX = 64;
const EDGE_SPEED = 14;

/**
 * Start dragging aisle `a` by its handle. The row follows the pointer, the others make room, and
 * the page scrolls near the window's edges. Dropping in a new place moves the aisle (moveTo);
 * pointercancel, Escape or leaving the page puts everything back and sends nothing.
 */
function startDrag(v, a, grip, hint, e) {
  if (v.drag || !e.isPrimary || e.button !== 0) return;
  const list = grip.closest('.aisle-list');
  const row = grip.closest('.aisle');
  if (!list || !row) return;
  // no text selection and no focus change from the mouse; the handle takes the focus itself
  e.preventDefault();
  grip.focus({ preventScroll: true });
  const rows = [...list.children];
  const from = rows.indexOf(row);
  // where every row is, in page coordinates (rows can differ in height)
  const top0 = window.scrollY;
  const boxes = rows.map((r) => { const b = r.getBoundingClientRect(); return { top: b.top + top0, bottom: b.bottom + top0, mid: (b.top + b.bottom) / 2 + top0 }; });
  const gap = rows.length > 1 ? boxes[1].top - boxes[0].bottom : 0;
  const step = boxes[from].bottom - boxes[from].top + gap;
  const minDy = boxes[0].top - boxes[from].top;
  const maxDy = boxes[boxes.length - 1].bottom - boxes[from].bottom;
  const startY = e.clientY + top0;
  let lastY = e.clientY;
  let to = from;
  let frame = 0;

  const place = () => {
    const dy = Math.max(minDy, Math.min(maxDy, lastY + window.scrollY - startY));
    row.style.transform = `translateY(${dy}px)`;
    const mid = boxes[from].mid + dy;
    to = boxes.filter((b, k) => k !== from && b.mid < mid).length;
    rows.forEach((r, k) => {
      if (k === from) return;
      const shift = from < to && k > from && k <= to ? -step : to < from && k >= to && k < from ? step : 0;
      r.style.transform = shift ? `translateY(${shift}px)` : '';
    });
  };
  const scroll = () => {
    frame = 0;
    const h = window.innerHeight;
    const by = lastY < EDGE_PX ? -Math.ceil(EDGE_SPEED * (EDGE_PX - lastY) / EDGE_PX)
      : lastY > h - EDGE_PX ? Math.ceil(EDGE_SPEED * (lastY - (h - EDGE_PX)) / EDGE_PX) : 0;
    if (!by) return;
    const before = window.scrollY;
    window.scrollBy(0, by);
    if (window.scrollY === before) return;
    place();
    frame = requestAnimationFrame(scroll);
  };
  const onMove = (ev) => {
    if (ev.pointerId !== e.pointerId) return;
    lastY = ev.clientY;
    place();
    if (!frame) frame = requestAnimationFrame(scroll);
  };
  const onUp = (ev) => { if (ev.pointerId === e.pointerId) end(true); };
  const onCancel = (ev) => { if (ev.pointerId === e.pointerId) end(false); };
  const onKey = (ev) => {
    if (ev.key !== 'Escape') return;
    ev.preventDefault();
    ev.stopPropagation();
    end(false);
  };
  const noMenu = (ev) => ev.preventDefault();

  function end(drop) {
    if (v.drag !== d) return;
    v.drag = null;
    window.removeEventListener('pointermove', onMove);
    window.removeEventListener('pointerup', onUp);
    window.removeEventListener('pointercancel', onCancel);
    document.removeEventListener('keydown', onKey, true);
    window.removeEventListener('contextmenu', noMenu, true);
    if (frame) cancelAnimationFrame(frame);
    frame = 0;
    try { if (grip.hasPointerCapture(e.pointerId)) grip.releasePointerCapture(e.pointerId); } catch { /* gone already */ }
    document.body.classList.remove('aisle-drag-on');
    row.classList.remove('dragging');
    // the dropped row lands in its place at once; the others slide back (or are drawn again)
    row.style.transform = '';
    rows.forEach((r) => { r.style.transform = ''; });
    list.classList.remove('is-sorting');
    if (!live(v)) return;
    if (drop && to !== from) moveTo(v, a, to);
    else if (d.stale) render();
  }

  const d = { list, store: v.store, hint, stale: false, end };
  v.drag = d;
  try { grip.setPointerCapture(e.pointerId); } catch { /* the pointer is gone: the window listeners still see the end */ }
  window.addEventListener('pointermove', onMove);
  window.addEventListener('pointerup', onUp);
  window.addEventListener('pointercancel', onCancel);
  document.addEventListener('keydown', onKey, true);
  window.addEventListener('contextmenu', noMenu, true);
  document.body.classList.add('aisle-drag-on');
  list.classList.add('is-sorting');
  row.classList.add('dragging');
}

function addAisle(v, name) {
  const list = storeAisles(v);
  if (list.some((x) => x.name.toLowerCase() === name.toLowerCase())) { showError(v, Object.assign(new Error(`There is an aisle called “${name}” already.`), { status: 400 })); return Promise.resolve(false); }
  // a new aisle goes before Other, which stays last
  const at = list.findIndex(isOther);
  const next = list.slice();
  next.splice(at >= 0 ? at : next.length, 0, { name });
  return putAisles(v, next, () => { toast(`“${name}” is added.`); });
}

function renameAisle(v, a) {
  const inp = input({ name: 'aisle-name', value: a.name, autocomplete: 'off' });
  const f = field({ label: 'Name', control: inp });
  let ctl;
  const save = () => {
    const name = inp.value.trim();
    if (!name) { f.setError('Give the aisle a name.'); inp.focus(); return; }
    ctl.close();
    if (name === a.name) return;
    putAisles(v, storeAisles(v).map((x) => (x.id === a.id ? { ...x, name } : x)), () => { v.focusKey = 'ren:' + a.id; toast(`The aisle is now called “${name}”.`); });
  };
  const form = el('form', { onsubmit: (e) => { e.preventDefault(); save(); } }, f);
  ctl = dialog({ title: `Rename “${a.name}”`, body: form, initialFocus: inp,
    actions: [button({ label: 'Cancel', onClick: () => ctl.close() }), button({ label: 'Rename', variant: 'primary', onClick: save })] });
  inp.select();
}

async function removeAisle(v, a) {
  const ok = await confirmDialog({ title: `Remove “${a.name}”?`, message: `Items in ${a.name} go to Other, and foods that belonged there will go to Other on later lists.`, confirmLabel: 'Remove', danger: true });
  if (!ok || !live(v)) return;
  const list = storeAisles(v);
  const i = list.findIndex((x) => x.id === a.id);
  const neighbour = list[i + 1] || list[i - 1];
  putAisles(v, list.filter((x) => x.id !== a.id), () => { v.focusKey = neighbour ? 'grip:' + neighbour.id : 'aisle-add'; toast(`“${a.name}” is removed. Its items are in Other.`); });
}

function renameStore(v, st) {
  const inp = input({ name: 'store-name', value: st.name, autocomplete: 'off', maxlength: '100' });
  const f = field({ label: 'Name', control: inp });
  let ctl;
  const save = () => {
    const name = inp.value.trim();
    if (!name) { f.setError('Give the store a name.'); inp.focus(); return; }
    ctl.close();
    if (name === st.name) return;
    queue(v, async () => {
      const r = await write('/api/shopping/stores/' + encodeURIComponent(st.id), 'PATCH', { name });
      if (!live(v)) return;
      v.aisles = r;
      v.focusKey = 'store-rename';
      render();
      toast(`The store is now called “${name}”.`);
    });
  };
  const form = el('form', { onsubmit: (e) => { e.preventDefault(); save(); } }, f);
  ctl = dialog({ title: `Rename “${st.name}”`, body: form, initialFocus: inp,
    actions: [button({ label: 'Cancel', onClick: () => ctl.close() }), button({ label: 'Rename', variant: 'primary', onClick: save })] });
  inp.select();
}

async function removeStore(v, st) {
  const ok = await confirmDialog({ title: `Remove the store “${st.name}”?`, message: 'Its aisles go with it. A store that a list is sorted by cannot be removed.', confirmLabel: 'Remove', danger: true });
  if (!ok || !live(v)) return;
  await queue(v, async () => {
    const r = await write('/api/shopping/stores/' + encodeURIComponent(st.id), 'DELETE');
    if (!live(v)) return;
    v.aisles = r;
    v.store = r.stores[0] ? r.stores[0].id : null;
    v.focusKey = r.stores.length > 1 ? 'store' : 'store-rename';
    render();
    toast(`The store “${st.name}” is removed.`);
  });
}

// ---- aisle for each food -------------------------------------------------------------------------

/** How many foods are shown before "Show all". */
const FOODS_SHOWN = 30;
const SOURCE_WORDS = { rule: 'rule', ai: 'AI guess', user: 'set by hand' };

function foodsCard(v) {
  const w = canWrite();
  const id = uid('fd');
  const search = input({ type: 'search', name: 'food-search', autocomplete: 'off', placeholder: 'e.g. tahini', value: v.foodQuery, dataset: { fkey: 'food-search' } });
  const listBox = el('div', { class: 'food-results' });
  const count = el('p', { class: 'muted small food-count', 'aria-live': 'polite' });
  const draw = () => {
    const typed = v.foodQuery.trim();
    const q = typed.toLowerCase();
    const hits = v.foods.filter((f) => !q || f.name.toLowerCase().includes(q) || f.food_key.includes(q) || (f.aisle || '').toLowerCase().includes(q));
    const shown = v.foodsAll ? hits : hits.slice(0, FOODS_SHOWN);
    // a name that is not here yet can be given an aisle (the server takes any food)
    const known = v.foods.some((f) => f.name.toLowerCase() === q || f.food_key === q);
    const offer = w && q && !known ? newFoodRow(v, typed) : null;
    count.textContent = q ? (hits.length || !offer ? `${plural(hits.length, 'food')} found` : '') : v.foods.length ? plural(v.foods.length, 'food') : '';
    const empty = q
      ? (offer ? null : 'No food matches.')
      : 'No foods yet. Simmer notes the aisle of a food the first time it goes on a list.' + (w ? ' To place one now, type its name above.' : '');
    setKids(listBox,
      shown.length ? el('ul', { class: 'food-list' }, shown.map((f) => foodRow(v, f))) : empty ? el('p', { class: 'muted' }, empty) : null,
      hits.length > shown.length ? button({ label: `Show all ${hits.length}`, size: 'sm', variant: 'quiet', attrs: { 'data-fkey': 'foods-all' }, onClick: () => { v.foodsAll = true; draw(); listBox.querySelector('.food-list select, .food-list .food-aisle')?.focus(); } }) : null,
      offer);
  };
  search.addEventListener('input', () => { v.foodQuery = search.value; draw(); });
  draw();
  return el('section', { class: 'card card-lg shop-card food-card', 'aria-labelledby': id },
    el('h2', { class: 'shop-card-title', id, tabindex: '-1' }, 'Aisle for each food'),
    el('p', { class: 'muted' }, 'Simmer works out the aisle of a food the first time it goes on a list, and remembers it. Change it here or on a list, and later lists follow.'),
    field({ label: 'Find a food', control: search, hint: w ? 'A food that is not here yet can be given an aisle: type its name.' : undefined }),
    count,
    listBox);
}

/** The aisles of the store shown, as options of a picker. */
const aisleNames = (v) => storeAisles(v).map((a) => a.name);

function foodRow(v, f) {
  const w = canWrite();
  const src = el('span', { class: ['food-source', 'is-' + (f.source || 'rule')] }, SOURCE_WORDS[f.source] || SOURCE_WORDS.rule);
  let control;
  if (w) {
    const names = aisleNames(v);
    if (f.aisle && !names.includes(f.aisle)) names.push(f.aisle);
    control = select({ name: 'aisle', class: 'food-aisle', 'aria-label': `Aisle for ${f.name}`, dataset: { fkey: 'food:' + f.food_key } }, names.map((n) => ({ value: n, label: n })), f.aisle);
    control.addEventListener('change', () => setFoodAisle(v, f, control));
  } else control = el('span', { class: 'food-aisle-text' }, f.aisle || 'Other');
  return el('li', { class: 'food', dataset: { food: f.food_key } },
    el('span', { class: 'food-name' }, f.name, ' ', src),
    control);
}

/** A name typed into the search that has no aisle yet: choosing one stores it. */
function newFoodRow(v, name) {
  const control = select({ name: 'new-aisle', class: 'food-aisle', 'aria-label': `Aisle for ${name}`, dataset: { fkey: 'food-new' } },
    [{ value: '', label: 'Choose an aisle…' }, ...aisleNames(v).map((n) => ({ value: n, label: n }))], '');
  control.addEventListener('change', () => { if (control.value) addFoodAisle(v, name, control.value); });
  return el('div', { class: 'food-new' },
    el('span', { class: 'food-name' }, `“${name}” has no aisle yet.`),
    control);
}

function addFoodAisle(v, name, aisle) {
  return queue(v, async () => {
    const r = await write('/api/shopping/foods/' + encodeURIComponent(name) + '/aisle', 'PUT', { aisle });
    const all = await api('/api/shopping/foods');
    if (!live(v)) return true;
    v.foods = all.foods;
    v.focusKey = 'food:' + r.food_key;
    render();
    toast(`“${name}” goes in ${r.aisle} from now on.`);
    return true;
  }).then((ok) => { if (!ok && live(v)) render(); });
}

function setFoodAisle(v, f, control) {
  const want = control.value;
  const before = f.aisle;
  return queue(v, async () => {
    const r = await write('/api/shopping/foods/' + encodeURIComponent(f.name) + '/aisle', 'PUT', { aisle: want });
    if (!live(v)) return true;
    Object.assign(f, { aisle: r.aisle, source: r.source || 'user' });
    const row = control.closest('.food');
    const src = row && row.querySelector('.food-source');
    if (src) { src.className = 'food-source is-' + f.source; src.textContent = SOURCE_WORDS[f.source] || SOURCE_WORDS.rule; }
    toast(`“${f.name}” goes in ${r.aisle} from now on.`);
    return true;
  }).then((ok) => { if (!ok && control.isConnected) control.value = before; });
}
