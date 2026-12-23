// The meal plan (#/plan, the week of today; #/plan/<yyyy-mm-dd>, the week that holds that day):
// docs/MEAL_PLAN.md section 2.1, against the API of its section 4.
//
// - The page shows two weeks: the week of the address and the week after it.
// - The head: the title of the first week ("This week", "Next week", "Last week", "Week of 21
//   December"), the dates of both weeks and how many recipes they hold, then Previous, Today and
//   Next (links: the router calls update()). Previous and Next step one week, so the second week
//   becomes the first.
// - Each week has a small label (an h2: "This week · Mon 14 – Sun 20 December"); its days are h3.
//   From 900px each week is a row of seven columns, the second row below the first; below that
//   the days are one list that runs on through the second week, starting at today when the first
//   week is the current one ("Earlier this week (2 days)" shows the days before). Today is marked,
//   a past day is quieter and can still be changed. The page is wider than the others (1320px).
// - A day holds its entries as cards: a recipe (picture, title, servings), leftovers of a recipe
//   ("Leftovers", the title, "from Mon"), a note, or a recipe that was deleted (its stored title and
//   "This recipe was deleted"). A recipe card opens the recipe; the planned amount is first set as the
//   scale the recipe remembers for the tab (meal-plan-common.js rememberScale), which the Scale
//   sheet and "Add to list" start from.
// - With `meal_plan_write`: "Add" on each day opens the picker (views/meal-plan-add.js), and each
//   card has a menu by its kind: Open recipe, Cook, Change servings…, Move…, Leftovers on another
//   day…, Remove (a recipe); Open recipe, Move…, Remove (leftovers); Edit note…, Move…, Remove (a
//   note); Move…, Remove (a deleted recipe).
// - Moving: "Move…" opens a dialog with the day and the place among that day's cards; it is the
//   way on a phone and with a keyboard. With a mouse where the days are columns a card can also be
//   dragged onto a day of either week or between its cards (HTML drag and drop): it stays faint where it came
//   from, the day under the pointer gets a dashed outline and a line shows where it lands; Escape,
//   or a drop outside the days, puts it back. Both send the same PATCH with `day` and `before` or
//   `after`. A message with "Undo" follows, which puts it back at its old day and place.
// - Leftovers are never before their meal: a day before the meal is not offered for leftovers, and
//   a day after the earliest leftovers is not offered for the meal (the page says why). The days
//   the page knows are the two weeks on screen and the one after them; anything else the server
//   checks, and its refusal is shown.
// - Remove answers with a message and "Undo" (POST .../restore brings back the same entry).
// - Every 5 seconds while the tab is visible the page asks `/api/meal-plan/changes?since=` and
//   reads the days again when the plan changed; not while a write is on its way, a dialog of the
//   page is open or a card is dragged (it reads afterwards). A 409 reads the days again and says so.
// - Without `meal_plan_write` nothing that changes the plan is shown.
// - "Build shopping list" in the head (with shopping lists on and `shopping_write`) opens the
//   build dialog of views/shopping-add.js for the first week on screen.

import { el, setKids, uid } from '../core/dom.js';
import { api } from '../core/api.js';
import * as state from '../core/state.js';
import { link, setTitle, navigate, reload } from '../core/router.js';
import { pageHead, button, menu, toast, dialog, field, input, textarea, select, errorBanner, loading, skeleton, setBusy, announce, withModule } from '../core/ui.js';
import { pictureFrame } from '../core/pictures.js';
import { plural } from '../core/format.js';
import { canWrite as canShop } from './shopping-common.js';
import {
  rangePath, entryPath, ENTRIES, write, canWrite, today, parseDay, addDays, weekStart, daysFrom,
  dow, dom, dayShort, dayLong, dayWithMonth, rangeText, entryTitle, recipeExists, amountText, rememberScale,
} from './meal-plan-common.js';

const loadAdd = () => import('./meal-plan-add.js');
const loadShopAdd = () => import('./shopping-add.js');

/** How often the page asks whether the plan changed (ms). */
export const POLL_MS = 5000;
/** Days are columns, and cards can be dragged with a mouse, from this width. */
const COLUMNS = window.matchMedia('(min-width: 900px) and (pointer: fine)');
/** The weeks on screen. */
const WEEKS = 2;
/** The days the page reads: the weeks on screen and one more (the Move dialog offers them all). */
const READ_DAYS = (WEEKS + 1) * 7;

let view = null;

const live = (v) => !!v && view === v && v.ctx.current();

/**
 * Show the weeks.
 * @param {{ main: HTMLElement, params: { day?: string }, current: () => boolean }} ctx
 */
export async function show(ctx) {
  stop();
  const page = el('div', { class: 'page plan-page' }, pageHead({ title: 'Meal plan' }));
  setKids(ctx.main, page);
  const v = view = {
    ctx, page, start: startOf(ctx.params.day), entries: [], change: 0, timer: null, polling: false,
    writes: 0, pending: false, readSeq: 0, readCtl: null, undo: null, drag: null, showEarlier: false,
    msg: el('div', { class: 'plan-msg' }), offSession: null,
  };
  page.append(loading('Loading the meal plan…', skeleton('text', { lines: 1 }), skeleton('block'), skeleton('block')));
  const ok = await read(v, { first: true });
  if (!ok || !live(v)) return;
  render(v);
  v.timer = setInterval(() => pollOnce(v), POLL_MS);
  document.addEventListener('visibilitychange', onVisible);
  COLUMNS.addEventListener('change', onColumns);
  // what the visitor may do came or went (a login, the switch, the groups): show the page again
  let was = JSON.stringify([state.mealPlanOn(), canWrite()]);
  v.offSession = state.onSession(() => {
    if (!live(v)) return;
    const now = JSON.stringify([state.mealPlanOn(), canWrite()]);
    if (now !== was) { was = now; reload(); }
  });
}

/** Another first week (Previous, Next, Today): read and draw, the focus stays on the link used. */
export async function update(ctx) {
  const v = view;
  if (!v) return show(ctx);
  v.ctx = ctx;
  const start = startOf(ctx.params.day);
  if (start === v.start) return;
  v.start = start;
  v.showEarlier = false;
  if (v.undo) { v.undo.dismiss(); v.undo = null; }
  if (await read(v)) render(v);
}

/** Stop asking for changes when the visitor leaves. */
export function leave() {
  stop();
  return true;
}

function stop() {
  const v = view;
  if (!v) return;
  clearInterval(v.timer);
  if (v.readCtl) v.readCtl.abort();
  if (v.undo) v.undo.dismiss();
  if (v.offSession) v.offSession();
  document.removeEventListener('visibilitychange', onVisible);
  COLUMNS.removeEventListener('change', onColumns);
  view = null;
}

function onVisible() { if (view && !document.hidden) pollOnce(view); }
function onColumns() { if (live(view)) render(view); }

/** The first day of the week to show: the week of `day` when it is a date, else of today. */
const startOf = (day) => weekStart(parseDay(day) ? day : today());

// ---- reading ------------------------------------------------------------------------------------

/**
 * Read the weeks on screen and the one after them (the Move dialog offers all three). Only the
 * newest read draws. Answers false when it failed (the error is on the page) or was overtaken.
 */
async function read(v, { first = false } = {}) {
  const mine = ++v.readSeq;
  if (v.readCtl) v.readCtl.abort();
  const ctl = new AbortController();
  v.readCtl = ctl;
  const from = v.start, to = addDays(v.start, READ_DAYS - 1);
  try {
    const r = await api(rangePath(from, to), { signal: ctl.signal });
    if (!live(v) || v.readSeq !== mine) return false;
    v.entries = sorted(r.entries || []);
    v.change = Number(r.change) || 0;
    v.pending = false;
    v.from = from; v.to = to;
    return true;
  } catch (e) {
    if (!live(v) || v.readSeq !== mine || (e && e.aborted)) return false;
    const again = button({ label: 'Try again', icon: 'refresh', size: 'sm', onClick: () => reload() });
    if (first || !v.page.querySelector('.plan-week')) setKids(v.page, pageHead({ title: 'Meal plan' }), errorBanner(e, ' ', again));
    else showError(v, e);
    return false;
  } finally {
    if (v.readSeq === mine) v.readCtl = null;
  }
}

/** Entries in the order of the plan: by day, then position, then when added, then id. */
function sorted(list) {
  return list.slice().sort((a, b) => (a.day < b.day ? -1 : a.day > b.day ? 1 : 0)
    || (Number(a.position) - Number(b.position))
    || String(a.added_at || '').localeCompare(String(b.added_at || ''))
    || String(a.id).localeCompare(String(b.id)));
}

const dayEntries = (v, day, except = null) => v.entries.filter((e) => e.day === day && e.id !== except);

/** Is a write, a dialog of this page or a drag going on (a redraw now would pull the page away)? */
const busy = (v) => v.writes > 0 || !!v.drag || !!document.querySelector('dialog.plan-dialog[open], dialog.shop-plan-dialog[open]') || !!v.page.querySelector('.plan-card-more[aria-expanded="true"]');

async function pollOnce(v) {
  if (!live(v) || document.hidden || v.polling) return;
  v.polling = true;
  try {
    const r = await api('/api/meal-plan/changes?since=' + encodeURIComponent(v.change));
    if (!live(v)) return;
    if (r.changed) {
      if (busy(v)) v.pending = true;
      else if (await read(v)) render(v);
    }
  } catch {
    // the next round asks again; the connection banner says when the server is gone
  } finally {
    v.polling = false;
  }
}

/** A write, a dialog or a drag ended: read the days if a change came in meanwhile. */
async function settle(v) {
  if (live(v) && v.pending && !busy(v) && await read(v)) render(v);
}

// ---- drawing ------------------------------------------------------------------------------------

/** "This week", "Next week", "Last week", "Week of 21 December". */
function weekTitle(start) {
  const now = weekStart(today());
  if (start === now) return 'This week';
  if (start === addDays(now, 7)) return 'Next week';
  if (start === addDays(now, -7)) return 'Last week';
  return 'Week of ' + dayWithMonth(start).replace(/^\S+ /, '');
}

function render(v) {
  const a = document.activeElement;
  const keep = a && v.page.contains(a) && a.dataset ? a.dataset.fkey : null;
  const weeks = Array.from({ length: WEEKS }, (_, i) => daysFrom(addDays(v.start, i * 7), 7));
  const first = weeks[0], all = weeks.flat();
  const t = today();
  const write = canWrite();
  const recipes = v.entries.filter((e) => e.kind === 'recipe' && all.includes(e.day)).length;
  const title = weekTitle(v.start);
  setTitle(title === 'This week' ? 'Meal plan' : `${title} · Meal plan`);
  const nav = el('nav', { class: 'plan-nav', 'aria-label': 'Weeks' },
    button({ label: 'Previous week', icon: 'chevron-left', iconOnly: true, href: link.plan(addDays(v.start, -7)), attrs: { 'data-fkey': 'nav:prev' } }),
    button({ label: 'Today', href: link.plan(), attrs: { 'data-fkey': 'nav:today', 'aria-current': first.includes(t) ? 'date' : null } }),
    button({ label: 'Next week', icon: 'chevron-right', iconOnly: true, href: link.plan(addDays(v.start, 7)), attrs: { 'data-fkey': 'nav:next' } }));
  // "Build shopping list" (docs/MEAL_PLAN.md section 2.5): for whoever may change the lists; it
  // starts with the first week on screen
  const build = canShop()
    ? button({ label: 'Build shopping list', icon: 'cart', variant: 'primary', class: 'plan-build', attrs: { 'data-fkey': 'build' },
      onClick: () => withModule(loadShopAdd, (m) => m.openBuildList({ from: first[0], to: first[6], onClose: () => settle(v) }), () => live(v)) })
    : null;
  const head = el('div', { class: 'plan-head' },
    pageHead({ title, lead: `${rangeText(all[0], all[all.length - 1])} · ${plural(recipes, 'recipe')}` }),
    el('div', { class: 'plan-tools' }, nav, build));
  // the days before today when the first week is the current one: folded away on a phone
  const earlier = first.includes(t) ? first.filter((d) => d < t) : [];
  const fold = earlier.length
    ? button({ label: v.showEarlier ? 'Hide earlier days' : `Earlier this week (${plural(earlier.length, 'day')})`, variant: 'quiet', class: 'plan-earlier link-btn',
      attrs: { 'aria-expanded': String(v.showEarlier), 'data-fkey': 'earlier' },
      onClick: () => { v.showEarlier = !v.showEarlier; render(v); } })
    : null;
  // each week: its label (an h2; the days are h3) and its seven days
  const week = el('div', { class: ['plan-week', v.showEarlier && 'show-earlier'], dataset: { start: v.start } },
    weeks.map((days, i) => el('div', { class: 'plan-row', dataset: { start: days[0] } },
      el('h2', { class: 'plan-row-title' }, `${weekTitle(days[0])} · ${rangeText(days[0], days[6])}`),
      i === 0 ? fold : null,
      el('div', { class: 'plan-row-days' }, days.map((d) => dayColumn(v, d, { t, write, earlier: earlier.includes(d) }))))));
  setKids(v.page, head, v.msg, week);
  if (keep) {
    const again = v.page.querySelector(`[data-fkey="${CSS.escape(keep)}"]`);
    if (again) again.focus({ preventScroll: true });
  }
}

function dayColumn(v, d, { t, write, earlier }) {
  const id = uid('day');
  const entries = dayEntries(v, d);
  const addLabel = `Add to ${dayLong(d)}`;
  const add = (cls) => (write ? button({ label: 'Add', icon: 'plus', variant: 'quiet', class: cls,
    attrs: { 'aria-label': addLabel, title: addLabel, 'data-fkey': `${cls}:${d}` }, onClick: () => openPicker(v, d) }) : null);
  const sec = el('section', {
    class: ['plan-day', d === t && 'is-today', d < t && 'is-past', earlier && 'is-earlier'],
    'aria-labelledby': id, dataset: { day: d },
  },
  el('div', { class: 'plan-day-head' },
    el('h3', { class: 'plan-day-title', id },
      el('span', { class: 'plan-dow' }, dow(d)), ' ', el('span', { class: 'plan-dom' }, dom(d)),
      d === t ? el('span', { class: 'plan-today' }, 'Today') : null),
    // on a phone the day's Add is a + beside its name (css/meal-plan.css shows one of the two)
    add('plan-add-head')),
  el('ul', { class: 'plan-cards', 'aria-labelledby': id }, entries.map((e) => card(v, e, write))),
  add('plan-add'));
  if (write && COLUMNS.matches) dropTarget(v, sec, d);
  return sec;
}

/** Where a leftovers card's meal is: "Mon" in the card's own week, else "Mon 7 December". */
function mealDay(day, cardDay) {
  if (!day) return null;
  const start = weekStart(cardDay);
  return day >= start && day <= addDays(start, 6) ? dow(day) : dayWithMonth(day);
}

function card(v, e, write) {
  const title = entryTitle(e);
  const exists = recipeExists(e);
  const gone = e.kind !== 'note' && !exists;
  const kind = e.kind === 'leftover' ? 'is-leftover' : e.kind === 'note' ? 'is-note' : null;
  const li = el('li', { class: ['plan-card', kind, gone && 'is-gone'], dataset: { entryId: e.id, kind: e.kind } });
  let main;
  if (e.kind === 'note') {
    main = el('div', { class: 'plan-card-body' }, el('span', { class: 'plan-card-kind' }, 'Note'), el('p', { class: 'plan-card-note' }, e.note || ''));
  } else if (e.kind === 'leftover') {
    const from = mealDay(e.leftover_of_day, e.day);
    const kids = [el('span', { class: 'plan-card-kind' }, 'Leftovers'), el('span', { class: 'plan-card-title' }, title),
      from ? el('span', { class: 'plan-card-meta' }, `from ${from}`) : null,
      gone ? el('span', { class: 'plan-card-meta plan-card-gone' }, 'This recipe was deleted') : null];
    main = exists
      ? el('a', { class: 'plan-card-body plan-card-link', href: link.recipe(e.recipe), draggable: 'false', dataset: { fkey: `open:${e.id}` },
        'aria-label': `Leftovers of ${title}${from ? `, from ${from}` : ''}` }, kids)
      : el('div', { class: 'plan-card-body' }, kids);
  } else if (exists) {
    const pic = pictureFrame(e.image, { thumb: true, ratio: '4 / 3', alt: '', title, class: 'plan-card-pic' });
    const img = pic.querySelector('img');
    if (img) img.draggable = false;
    main = el('a', { class: 'plan-card-link', href: link.recipe(e.recipe), draggable: 'false', dataset: { fkey: `open:${e.id}` },
      onclick: () => rememberScale(e) },
    pic, el('span', { class: 'plan-card-body' }, el('span', { class: 'plan-card-title' }, title), el('span', { class: 'plan-card-meta' }, amountText(e))));
  } else {
    main = el('div', { class: 'plan-card-body' }, el('span', { class: 'plan-card-title' }, title),
      el('span', { class: 'plan-card-meta plan-card-gone' }, 'This recipe was deleted'));
  }
  li.append(main);
  if (write) {
    li.append(cardMenu(v, e, title));
    if (COLUMNS.matches) dragSource(v, li, e);
  }
  return li;
}

function cardMenu(v, e, title) {
  const exists = recipeExists(e);
  const open = { label: 'Open recipe', icon: 'book', onSelect: () => { rememberScale(e); navigate(link.recipe(e.recipe)); } };
  const move = { label: 'Move…', icon: 'calendar', onSelect: () => openMove(v, e) };
  const remove = { label: 'Remove', icon: 'trash', danger: true, onSelect: () => removeEntry(v, e) };
  let items;
  if (e.kind === 'note') items = [{ label: 'Edit note…', icon: 'edit', onSelect: () => openNote(v, e) }, move, { separator: true }, remove];
  else if (!exists) items = [move, { separator: true }, remove];
  else if (e.kind === 'leftover') items = [open, move, { separator: true }, remove];
  else {
    items = [open, { label: 'Cook', icon: 'play', onSelect: () => { rememberScale(e); navigate(link.cook(e.recipe)); } }, { separator: true },
      { label: 'Change servings…', icon: 'servings', onSelect: () => openServings(v, e) },
      move,
      { label: 'Leftovers on another day…', icon: 'refresh', onSelect: () => openLeftovers(v, e) },
      { separator: true }, remove];
  }
  const name = e.kind === 'note' ? `Actions for the note ${title}` : e.kind === 'leftover' ? `Actions for leftovers of ${title}` : `Actions for ${title}`;
  const m = menu({ trigger: button({ label: name, icon: 'more', iconOnly: true, variant: 'quiet', size: 'sm', class: 'plan-card-more', attrs: { 'data-fkey': `more:${e.id}` } }), label: name, items, align: 'end' });
  m.wrap.classList.add('plan-card-menu');
  return m.wrap;
}

// ---- the leftovers rule ------------------------------------------------------------------------

/** The earliest day of the leftovers of a meal the page knows of, or null. */
const leftoversFrom = (v, e) => v.entries.filter((x) => x.kind === 'leftover' && x.leftover_of === e.id).map((x) => x.day).sort()[0] || null;

/** May the entry go to this day, as far as the page knows (the server checks again)? */
function dayAllowed(v, e, day) {
  if (e.kind === 'leftover' && e.leftover_of_day) return day >= e.leftover_of_day;
  if (e.kind === 'recipe') { const l = leftoversFrom(v, e); return !l || day <= l; }
  return true;
}

/** Why some days are not offered for this entry, or null. */
function ruleWords(v, e) {
  if (e.kind === 'leftover' && e.leftover_of_day) return `Leftovers cannot be before their meal, which is on ${dayWithMonth(e.leftover_of_day)}.`;
  const l = e.kind === 'recipe' ? leftoversFrom(v, e) : null;
  return l ? `Its leftovers are on ${dayWithMonth(l)}. To move it later, move the leftovers first.` : null;
}

// ---- writes -------------------------------------------------------------------------------------

/**
 * Send a write and take its answer: the entry it made or changed, or the one it removed. The days
 * are read again afterwards (the server may have renumbered a day). Answers the body, or null when
 * it failed: a 409 reads the days again and says so; any other error is shown on the page, or in
 * `opts.into` (a dialog's message area), and thrown when `opts.throws`.
 */
async function send(v, path, method, body, opts = {}) {
  v.writes += 1;
  try {
    const r = await write(path, method, body);
    if (!live(v)) return r;
    if (r.entry) v.entries = sorted([...v.entries.filter((x) => x.id !== r.entry.id), r.entry]);
    if (r.removed) v.entries = v.entries.filter((x) => x.id !== r.removed);
    setKids(v.msg);
    return r;
  } catch (e) {
    if (!live(v)) return null;
    if (e.status === 409) {
      toast('The plan was changed meanwhile. It is shown as it is now.', { kind: 'info' });
      v.pending = true;
    } else if (opts.into) {
      setKids(opts.into, errorBanner(e));
    } else {
      showError(v, e);
    }
    return null;
  } finally {
    v.writes -= 1;
    if (live(v)) {
      v.pending = true;
      // after the write the plan is read again; the redraw waits for an open dialog
      if (!busy(v) && await read(v)) render(v);
    }
  }
}

function showError(v, e) {
  const b = errorBanner(e);
  b.setAttribute('tabindex', '-1');
  setKids(v.msg, b);
}

/** The place an entry has now: its day and the entry after it, or before it when it is the last. */
function placeOf(v, e) {
  const same = dayEntries(v, e.day);
  const i = same.findIndex((x) => x.id === e.id);
  const next = same[i + 1], prev = same[i - 1];
  return { day: e.day, ...(next ? { before: next.id } : prev ? { after: prev.id } : {}) };
}

/** Put the focus on an entry's menu button, or on its day's Add, or on the heading. */
function focusEntry(v, id, day) {
  const btn = v.page.querySelector(`[data-entry-id="${CSS.escape(id)}"] .plan-card-more`);
  if (btn) { btn.focus(); return; }
  const add = day && [...v.page.querySelectorAll(`[data-day="${CSS.escape(day)}"] .plan-add, [data-day="${CSS.escape(day)}"] .plan-add-head`)].find((b) => b.getClientRects().length);
  (add || v.page.querySelector('h1')).focus();
}

/**
 * Move an entry to `place` ({ day, before | after }). A message with Undo follows, which puts it
 * back where it was. Answers true when it moved.
 */
async function moveEntry(v, e, place, opts = {}) {
  const old = placeOf(v, e);
  const r = await send(v, entryPath(e.id), 'PATCH', { ...place, expected_revision: e.revision }, opts);
  if (!r || !r.entry) return false;
  const title = entryTitle(e);
  if (v.undo) v.undo.dismiss();
  const t = toast(`${title} moved to ${dayLong(r.entry.day)}.`, { action: { label: 'Undo', onClick: async () => {
    if (!live(v)) return;
    const back = await send(v, entryPath(e.id), 'PATCH', { ...old, expected_revision: r.entry.revision });
    if (back && back.entry) { announce(`${title} is back on ${dayLong(old.day)}.`); focusEntry(v, e.id, old.day); }
  } } });
  v.undo = t;
  if (live(v)) focusEntry(v, e.id, r.entry.day);
  return true;
}

async function removeEntry(v, e) {
  const title = entryTitle(e);
  const r = await send(v, entryPath(e.id), 'DELETE');
  if (!r) return;
  focusEntry(v, '', e.day);
  if (v.undo) v.undo.dismiss();
  v.undo = toast(`${title} removed from ${dayLong(e.day)}.`, { action: { label: 'Undo', onClick: async () => {
    if (!live(v)) return;
    const back = await send(v, entryPath(e.id, '/restore'), 'POST', {});
    if (back && back.entry) { announce(`${title} is back on ${dayLong(back.entry.day)}.`); focusEntry(v, e.id, back.entry.day); }
  } } });
}

// ---- dialogs ------------------------------------------------------------------------------------

/** The days the page can offer for a move or for leftovers: every day it has read. */
const offered = (v) => daysFrom(v.start, READ_DAYS);

/** A list of days to choose from, as radios, each with what is planned on it. */
function dayChoices(v, { days, value, name, legend, except }) {
  const box = el('fieldset', { class: 'plan-days-choice' }, el('legend', { class: 'label' }, legend),
    el('div', { class: 'plan-days-list' }, days.map((d) => {
      const id = uid('pd');
      const planned = dayEntries(v, d, except).map(entryTitle);
      const r = el('input', { type: 'radio', name, value: d, id, checked: d === value });
      return el('label', { class: 'plan-days-item', for: id }, r,
        el('span', { class: 'plan-days-name' }, dayShort(d)),
        el('span', { class: 'plan-days-what muted small' }, [d === today() ? 'Today' : null, planned.length ? planned.join(', ') : 'Nothing planned'].filter(Boolean).join(' · ')));
    })));
  box.value = () => (box.querySelector('input:checked') || {}).value || null;
  box.focusChosen = () => (box.querySelector('input:checked') || box.querySelector('input'))?.focus();
  return box;
}

function openMove(v, e) {
  const title = entryTitle(e);
  const days = offered(v).filter((d) => d === e.day || dayAllowed(v, e, d));
  const rule = ruleWords(v, e);
  const choice = dayChoices(v, { days, value: e.day, name: uid('move-day'), legend: 'Day', except: e.id });
  const here = placeOf(v, e);
  const place = select({ name: 'place', class: 'plan-place' }, [], null);
  const placeField = field({ label: 'Place in the day', control: place });
  const fill = () => {
    const d = choice.value();
    const others = dayEntries(v, d, e.id);
    const opts = [{ value: 'end', label: others.length ? 'At the end' : 'The only one that day' }];
    if (others.length) {
      opts.unshift({ value: 'b:' + others[0].id, label: 'At the start' });
      for (let i = 0; i < others.length - 1; i += 1) opts.splice(i + 1, 0, { value: 'a:' + others[i].id, label: `After ${entryTitle(others[i])}` });
    }
    setKids(place, opts.map((o) => el('option', { value: o.value }, o.label)));
    // its own day: where it is now (first: the start; last: the end; else after the one before
    // it); another day: the end
    const same = dayEntries(v, e.day);
    const i = same.findIndex((x) => x.id === e.id);
    place.value = d !== e.day || i < 0 || i === same.length - 1 ? 'end' : i === 0 ? 'b:' + same[1].id : 'a:' + same[i - 1].id;
    place.disabled = !others.length;
  };
  choice.addEventListener('change', fill);
  fill();
  const msg = el('div', { class: 'plan-dialog-msg' });
  const go = button({ label: 'Move', variant: 'primary', onClick: () => submit() });
  const ctl = dialog({
    title: `Move ${title}`, class: 'plan-dialog plan-move',
    body: el('form', { class: 'stack', onsubmit: (ev) => { ev.preventDefault(); submit(); } },
      rule ? el('p', { class: 'muted small plan-rule' }, rule) : null, choice, placeField, msg),
    actions: [button({ label: 'Cancel', onClick: () => ctl.close() }), go],
    onClose: () => settle(v),
  });
  choice.focusChosen();
  async function submit() {
    const d = choice.value();
    const p = place.value;
    const body = { day: d };
    if (p.startsWith('b:')) body.before = p.slice(2);
    else if (p.startsWith('a:')) body.after = p.slice(2);
    else {
      // the end: after the last card of that day, which says the same as nothing
      const others = dayEntries(v, d, e.id);
      if (others.length) body.after = others[others.length - 1].id;
    }
    // the card it would come before; the same as now: nothing to send
    const others = dayEntries(v, d, e.id);
    const next = body.before || (body.after ? (others[others.findIndex((x) => x.id === body.after) + 1] || {}).id || null : null);
    if (d === e.day && next === (here.before || null)) { ctl.close(); return; }
    setBusy(go, true, 'Moving…');
    const ok = await moveEntry(v, e, body, { into: msg });
    if (!ctl.isOpen()) return;
    setBusy(go, false);
    if (ok) ctl.close();
    else if (!msg.firstChild) ctl.close(); // a 409: the page says so and shows the plan as it is
  }
}

/** A number control: Fewer, the value, More (servings); or a factor field. */
function amountControl(e) {
  const bySrv = e.servings != null && Number(e.servings) > 0;
  const num = (n) => String(+Number(n).toFixed(2));
  let inp, f;
  if (bySrv) {
    inp = input({ name: 'servings', type: 'number', inputmode: 'decimal', min: '1', step: '1', class: 'shop-add-num', value: num(e.servings) });
    inp.id = uid('ps');
    const step = (dlt) => {
      const n = Number(inp.value) > 0 ? Number(inp.value) : Number(e.servings);
      inp.value = String(Math.max(1, dlt > 0 ? Math.floor(n) + 1 : Math.ceil(n) - 1));
      f.setError(null);
    };
    const stepper = el('div', { class: 'shop-add-stepper plan-stepper' },
      button({ label: 'Fewer servings', icon: 'minus', iconOnly: true, onClick: () => step(-1), attrs: { 'aria-controls': inp.id } }),
      inp,
      button({ label: 'More servings', icon: 'plus', iconOnly: true, onClick: () => step(1), attrs: { 'aria-controls': inp.id } }));
    stepper.input = inp;
    f = field({ label: 'Servings', control: stepper, hint: e.base_servings ? `The recipe makes ${num(e.base_servings)}.` : null });
  } else {
    inp = input({ name: 'factor', type: 'number', inputmode: 'decimal', min: '0.05', max: '20', step: 'any', class: 'shop-add-num', value: num(e.factor || 1) });
    f = field({ label: 'Factor', control: inp, hint: '1 is the recipe as written.' });
  }
  return {
    field: f, input: inp,
    value() {
      const n = Number(inp.value);
      if (bySrv ? !(n > 0) : !(n >= 0.05 && n <= 20)) { f.setError(bySrv ? 'Enter a number of servings above 0.' : 'Enter a factor from 0.05 to 20.'); inp.focus(); return null; }
      return bySrv ? { servings: n } : { factor: n };
    },
  };
}

function openServings(v, e) {
  const title = entryTitle(e);
  const amount = amountControl(e);
  const msg = el('div', { class: 'plan-dialog-msg' });
  const save = button({ label: 'Save', variant: 'primary', onClick: () => submit() });
  const ctl = dialog({
    title: `Servings of ${title}`, class: 'plan-dialog plan-servings',
    body: el('form', { class: 'stack', onsubmit: (ev) => { ev.preventDefault(); submit(); } }, amount.field, msg),
    actions: [button({ label: 'Cancel', onClick: () => ctl.close() }), save],
    initialFocus: amount.input,
    onClose: () => settle(v),
  });
  amount.input.select();
  async function submit() {
    const a = amount.value();
    if (!a) return;
    if ((a.servings != null && a.servings === Number(e.servings)) || (a.factor != null && a.factor === Number(e.factor))) { ctl.close(); return; }
    setBusy(save, true, 'Saving…');
    const r = await send(v, entryPath(e.id), 'PATCH', { ...a, expected_revision: e.revision }, { into: msg });
    if (!ctl.isOpen()) return;
    setBusy(save, false);
    if (r || !msg.firstChild) ctl.close();
    if (r && r.entry) { toast(`${title}: ${amountText(r.entry)}.`); focusEntry(v, e.id, r.entry.day); }
  }
}

function openLeftovers(v, e) {
  const title = entryTitle(e);
  // never before the meal; the meal's own day is fine (cooked for lunch, eaten again for dinner)
  const days = offered(v).filter((d) => d >= e.day);
  const first = days.find((d) => d > e.day) || e.day;
  const choice = dayChoices(v, { days, value: first, name: uid('left-day'), legend: 'Day' });
  const msg = el('div', { class: 'plan-dialog-msg' });
  const go = button({ label: 'Add leftovers', variant: 'primary', onClick: () => submit() });
  const ctl = dialog({
    title: `Leftovers of ${title}`, class: 'plan-dialog plan-leftovers',
    body: el('form', { class: 'stack', onsubmit: (ev) => { ev.preventDefault(); submit(); } },
      el('p', { class: 'muted small' }, 'Leftovers are eaten, not bought again. They can be on the day of the meal or later.'), choice, msg),
    actions: [button({ label: 'Cancel', onClick: () => ctl.close() }), go],
    onClose: () => settle(v),
  });
  choice.focusChosen();
  async function submit() {
    const day = choice.value();
    setBusy(go, true, 'Adding…');
    const r = await send(v, ENTRIES, 'POST', { day, leftover_of: e.id }, { into: msg });
    if (!ctl.isOpen()) return;
    setBusy(go, false);
    if (r || !msg.firstChild) ctl.close();
    if (r && r.entry) { toast(`Leftovers of ${title} added to ${dayLong(day)}.`); focusEntry(v, r.entry.id, day); }
  }
}

function openNote(v, e) {
  const text = textarea({ name: 'note', rows: '3', maxlength: '500' }, e.note || '');
  const f = field({ label: 'Note', control: text });
  const msg = el('div', { class: 'plan-dialog-msg' });
  const save = button({ label: 'Save', variant: 'primary', onClick: () => submit() });
  const ctl = dialog({
    title: 'Edit note', class: 'plan-dialog plan-note',
    body: el('form', { class: 'stack', onsubmit: (ev) => { ev.preventDefault(); submit(); } }, f, msg),
    actions: [button({ label: 'Cancel', onClick: () => ctl.close() }), save],
    initialFocus: text,
    onClose: () => settle(v),
  });
  async function submit() {
    const note = text.value.trim();
    if (!note) { f.setError('Write the note, or remove it from its menu.'); text.focus(); return; }
    if (note === e.note) { ctl.close(); return; }
    setBusy(save, true, 'Saving…');
    const r = await send(v, entryPath(e.id), 'PATCH', { note, expected_revision: e.revision }, { into: msg });
    if (!ctl.isOpen()) return;
    setBusy(save, false);
    if (r || !msg.firstChild) ctl.close();
    if (r && r.entry) focusEntry(v, e.id, r.entry.day);
  }
}

/** "Add" of a day: the picker (views/meal-plan-add.js). */
function openPicker(v, day) {
  withModule(loadAdd, (m) => m.openPicker({
    day,
    add: async (body, into) => {
      const r = await send(v, ENTRIES, 'POST', { day, ...body }, { into });
      if (r && r.entry) {
        announce(`${entryTitle(r.entry)} added to ${dayLong(day)}.`);
        return r.entry;
      }
      return null;
    },
    // the day is drawn again with the new card, which then takes the focus
    closed: async (entry) => {
      await settle(v);
      if (entry && live(v)) focusEntry(v, entry.id, day);
    },
  }), () => live(v));
}

// ---- dragging (a mouse, where the days are columns) ---------------------------------------------

function dragSource(v, li, e) {
  li.draggable = true;
  li.classList.add('is-draggable');
  li.addEventListener('dragstart', (ev) => {
    if (ev.target !== li) return;
    v.drag = { e, li, over: null, place: null };
    ev.dataTransfer.effectAllowed = 'move';
    ev.dataTransfer.setData('text/plain', entryTitle(e));
    tiltedPicture(v, li, ev);
    // the browser takes its picture of the card first; then the card goes faint where it was
    // (unless the drag is over by then: Escape straight away)
    requestAnimationFrame(() => { if (v.drag && v.drag.li === li) li.classList.add('is-dragging'); });
    v.page.querySelector('.plan-week').classList.add('is-dragging');
  });
  li.addEventListener('dragend', () => {
    // Escape, or a drop outside the days: nothing was sent, the card is where it was
    const d = v.drag;
    endDrag(v);
    if (d && !d.dropped) settle(v);
  });
}

/**
 * What moves with the pointer: a copy of the card, slightly tipped. The browser draws it from an
 * element, and a card turned where it lies would be cut at its corners, so the copy lies off screen
 * in a box with room for them. Looks only: without it the browser's own picture of the card is used.
 */
function tiltedPicture(v, li, ev) {
  if (typeof ev.dataTransfer.setDragImage !== 'function') return;
  const r = li.getBoundingClientRect();
  const copy = li.cloneNode(true);
  copy.className = [...li.classList].filter((c) => c !== 'is-draggable').join(' ');
  copy.removeAttribute('draggable');
  for (const x of [copy, ...copy.querySelectorAll('*')]) {
    for (const k of Object.keys(x.dataset)) delete x.dataset[k];
    x.removeAttribute('id');
  }
  copy.style.width = `${r.width}px`;
  copy.style.height = `${r.height}px`;
  const box = el('div', { class: 'plan-drag-picture', 'aria-hidden': 'true', inert: '' }, copy);
  document.body.append(box);
  const pad = (box.getBoundingClientRect().width - r.width) / 2;
  ev.dataTransfer.setDragImage(box, ev.clientX - r.left + pad, ev.clientY - r.top + pad);
  v.drag.picture = box;
}

function endDrag(v) {
  const d = v.drag;
  v.drag = null;
  if (!d) return;
  d.picture?.remove();
  d.li.classList.remove('is-dragging');
  v.page.querySelector('.plan-week')?.classList.remove('is-dragging');
  for (const x of v.page.querySelectorAll('.plan-day.is-drop-target')) x.classList.remove('is-drop-target');
  for (const x of v.page.querySelectorAll('.plan-drop-line')) x.remove();
}

function dropTarget(v, sec, day) {
  sec.addEventListener('dragover', (ev) => {
    const d = v.drag;
    if (!d || !dayAllowed(v, d.e, day)) return;
    ev.preventDefault();
    ev.dataTransfer.dropEffect = 'move';
    if (d.over !== sec) {
      if (d.over) d.over.classList.remove('is-drop-target');
      sec.classList.add('is-drop-target');
      d.over = sec;
    }
    // the card it goes before: the first one whose middle is below the pointer
    const list = sec.querySelector('.plan-cards');
    const cards = [...list.children].filter((c) => c.classList.contains('plan-card') && c !== d.li);
    const before = cards.find((c) => { const b = c.getBoundingClientRect(); return ev.clientY < b.top + b.height / 2; }) || null;
    d.place = { day, before: before ? before.dataset.entryId : null, after: !before && cards.length ? cards[cards.length - 1].dataset.entryId : null };
    let line = v.page.querySelector('.plan-drop-line');
    if (!line) line = el('li', { class: 'plan-drop-line', 'aria-hidden': 'true' });
    if (before) { if (line.nextSibling !== before) list.insertBefore(line, before); } else if (line.parentNode !== list || line.nextSibling) list.append(line);
  });
  sec.addEventListener('dragleave', (ev) => {
    const d = v.drag;
    if (!d || d.over !== sec || sec.contains(ev.relatedTarget)) return;
    sec.classList.remove('is-drop-target');
    d.over = null; d.place = null;
    v.page.querySelector('.plan-drop-line')?.remove();
  });
  sec.addEventListener('drop', async (ev) => {
    const d = v.drag;
    if (!d || !d.place || d.place.day !== day) return;
    ev.preventDefault();
    d.dropped = true;
    const { e } = d;
    const p = d.place;
    endDrag(v);
    const now = placeOf(v, e);
    // dropped where it was: nothing to send
    if (p.day === e.day && ((p.before && p.before === now.before) || (!p.before && !now.before))) { settle(v); return; }
    const body = { day: p.day };
    if (p.before) body.before = p.before; else if (p.after) body.after = p.after;
    await moveEntry(v, e, body);
  });
}
