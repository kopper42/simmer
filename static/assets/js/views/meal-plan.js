// The meal plan (#/plan, where it opens; #/plan/<yyyy-mm-dd>, the seven days from that day):
// docs/MEAL_PLAN.md sections 2.1 and 14 (14.1 to 14.4), against the API of sections 4 and 14.9.
//
// - One row of seven days that starts on any day. `#/plan` opens on yesterday when yesterday holds
//   a recipe or leftovers that is not ticked, else on today; to know which, the first read takes
//   yesterday and the days from today together, so the page is drawn once. The row never moves by
//   itself afterwards (a tick of yesterday's last meal leaves it where it is).
// - The head: "Meal plan", the dates on screen and the recipes ("Wed 23 – Tue 29 December · 5
//   recipes, 2 on the shelf"), five stepping controls (links; the router calls update()): previous
//   week (to the last first day of the week before the row's first day, `week_start`), one day
//   back, Today (today first, always), one day on, next week (to the next first day of the week);
//   the page's More menu (PAGE_MENU: "Shift uncooked meals a day", and "Calendar feed…" while the feed
//   is on, meal-plan-feed.js; later steps add theirs there) and
//   "Build shopping list" (the seven days on screen, from today when today is among them).
// - The shelf, "Sometime", above the days: recipes without a day (14.2), with its own Add (the
//   picker, recipes only). It wraps from 600px and scrolls sideways below.
// - From 900px the days are seven columns; below that one list that starts on the opening day and
//   runs on: "Later" adds the next seven days, "Earlier" the seven before, read in pieces of seven
//   days; at most MAX_LIST days are held (past that the far end is dropped). Of the five controls
//   the phone keeps Today, which starts the list again at today.
// - A card: a recipe (picture, title, servings), leftovers ("Leftovers", the title, "from Mon"), a
//   note, or a recipe that was deleted. With `meal_plan_write`: a round tick ("Cooked", "Eaten";
//   on the shelf "Cooked today", which puts the meal on today, ticked, with Undo), a × that shows on
//   the card under the pointer or holding the keyboard focus (Remove, with Undo), and a menu by the
//   card's kind (cardMenu: the table of 14.3). A ticked card is quieter and stays on its day.
// - Moving: "Move…" opens a dialog with "Sometime" (a recipe) and the days (the seven on screen and
//   the fourteen after them) and the place there; "To the shelf" sends a meal to the end of the
//   shelf. With a mouse from 900px a card can also be dragged onto a day, onto the shelf or between
//   cards. All of them send the same PATCH with `day` (a date, or null for the shelf) and `before`
//   or `after`, and answer with a message and Undo. A meal that goes to the shelf loses its tick
//   and its leftovers (the message names them); Undo brings all of it back in one PATCH.
// - Shifting (14.4): "Shift uncooked meals a day" (from today) and "Shift from here" (from a card)
//   send POST /api/meal-plan/shift; when the server asks (409 choice_needed: a free day with meals
//   after it) the page asks "Stop at …" or "Move everything" and sends again with `reach`. The
//   message says how many meals moved and up to which day, with Undo (the answer's list sent back).
// - Every 5 seconds while the tab is visible the page asks `/api/meal-plan/changes?since=` and
//   reads its days again when the plan changed; not while a write is on its way, a dialog or menu
//   of the page is open or a card is dragged (it reads afterwards). A 409 reads again and says so.
// - Without `meal_plan_write` nothing that changes the plan is shown; a ticked card still looks
//   ticked.

import { el, setKids, uid, vh } from '../core/dom.js';
import { api } from '../core/api.js';
import * as state from '../core/state.js';
import { icon } from '../core/icons.js';
import { link, setTitle, navigate, reload, onRoute } from '../core/router.js';
import { pageHead, button, menu, toast, dialog, field, input, textarea, select, errorBanner, loading, skeleton, setBusy, announce, withModule } from '../core/ui.js';
import { pictureFrame } from '../core/pictures.js';
import { plural } from '../core/format.js';
import { canWrite as canShop } from './shopping-common.js';
import { askAfterTick } from './meal-plan-lists.js';
import {
  rangePath, entryPath, ENTRIES, SHIFT, write, canWrite, today, parseDay, addDays, weekStart, daysFrom,
  dow, dom, dayShort, dayLong, dayName, dayWithMonth, rangeText, entryTitle, recipeExists, amountText, rememberScale,
  shelfOf, onShelf, isDone, removedLeftovers, shiftAnswer, shiftChoice, REACH,
} from './meal-plan-common.js';

import { attach as attachSuggest } from './meal-plan-suggest.js';

const loadAdd = () => import('./meal-plan-add.js');
const loadShopAdd = () => import('./shopping-add.js');
const loadFeed = () => import('./meal-plan-feed.js');

/** How often the page asks whether the plan changed (ms). */
export const POLL_MS = 5000;
/** The days are a row of seven columns from this width (css/meal-plan.css has the same number). */
const WIDE = window.matchMedia('(min-width: 900px)');
/** Cards can be dragged with a mouse where the days are columns. */
const DRAG = window.matchMedia('(min-width: 900px) and (pointer: fine)');
/** The days on screen in the row. */
const ROW = 7;
/** The days the Move and Leftovers dialogs offer: the seven on screen and the fourteen after. */
const OFFER = 21;
/** The pieces the phone's list grows by. */
const PIECE = 7;
/** The most days the phone's list holds (one read of the plan takes at most 92). */
const MAX_LIST = 91;
/** The most days one read of the plan may take (docs/MEAL_PLAN.md section 4). */
const MAX_READ = 92;
/** The value of the shelf among the days of a dialog. */
const SHELF = 'shelf';

let view = null;

const live = (v) => !!v && view === v && v.ctx.current();
const span = (from, to) => Math.round((parseDay(to) - parseDay(from)) / 86400000) + 1;

/**
 * Show the plan.
 * @param {{ main: HTMLElement, params: { day?: string }, current: () => boolean }} ctx
 */
export async function show(ctx) {
  stop();
  const page = el('div', { class: 'page plan-page' }, pageHead({ title: 'Meal plan' }));
  setKids(ctx.main, page);
  setTitle('Meal plan');
  const v = view = {
    ctx, page, start: null, listFrom: null, listTo: null, entries: [], shelf: [], heldFrom: null, heldTo: null,
    change: 0, timer: null, polling: false, writes: 0, pending: false, readSeq: 0, readCtl: null, undo: null,
    drag: null, msg: el('div', { class: 'plan-msg' }), offSession: null, offRoute: null,
  };
  v.sg = attachSuggest(v, HOST);
  page.append(loading('Loading the meal plan…', skeleton('text', { lines: 1 }), skeleton('block'), skeleton('block')));
  const ok = await open(v, ctx.params.day, { first: true });
  if (!ok || !live(v)) return;
  render(v);
  v.sg.resume();
  v.timer = setInterval(() => pollOnce(v), POLL_MS);
  document.addEventListener('visibilitychange', onVisible);
  WIDE.addEventListener('change', onLayout);
  DRAG.addEventListener('change', onLayout);
  // the router asks leave() before every change of the address, also one update() takes in
  // place (another first day): the page stops only once another route is shown
  v.offRoute = onRoute((r) => { if (!r || r.name !== 'plan') stop(); });
  // what the visitor may do came or went (a login, the switch, the groups): show the page again
  let was = JSON.stringify([state.mealPlanOn(), canWrite()]);
  v.offSession = state.onSession(() => {
    if (!live(v)) return;
    const now = JSON.stringify([state.mealPlanOn(), canWrite()]);
    if (now !== was) { was = now; reload(); }
  });
}

/** Another first day (the stepping controls, Today): read and draw; the focus stays on the link used. */
export async function update(ctx) {
  const v = view;
  if (!v) return show(ctx);
  v.ctx = ctx;
  const day = parseDay(ctx.params.day) ? ctx.params.day : null;
  // the same row (and on a phone the list as it opened): nothing to do
  if (day && day === v.start && v.listFrom === day && v.listTo === addDays(day, ROW - 1)) return;
  if (v.undo) { v.undo.dismiss(); v.undo = null; }
  if (await open(v, day)) render(v);
}

/** Nothing holds the visitor; the page stops when another route is shown (show() listens for it). */
export function leave() {
  return true;
}

function stop() {
  const v = view;
  if (!v) return;
  clearInterval(v.timer);
  if (v.readCtl) v.readCtl.abort();
  if (v.undo) v.undo.dismiss();
  if (v.sg) v.sg.stop();
  if (v.offSession) v.offSession();
  if (v.offRoute) v.offRoute();
  document.removeEventListener('visibilitychange', onVisible);
  WIDE.removeEventListener('change', onLayout);
  DRAG.removeEventListener('change', onLayout);
  view = null;
}

function onVisible() { if (view && !document.hidden) pollOnce(view); }
async function onLayout() {
  const v = view;
  if (!live(v)) return;
  // a row needs the fourteen days after it for the dialogs; a list starts again on the first day
  v.listFrom = v.start; v.listTo = addDays(v.start, ROW - 1);
  if (await cover(v, ...wanted(v))) render(v);
}

// ---- the days -----------------------------------------------------------------------------------

/** The seven days of the row (on a phone: the opening day and the six after it). */
const rowDays = (v) => daysFrom(v.start, ROW);
/** The days drawn: the row, or on a phone the running list. */
const shownDays = (v) => (WIDE.matches ? rowDays(v) : daysFrom(v.listFrom, span(v.listFrom, v.listTo)));
/** The days the page wants to hold: the row and the fourteen after it, or the phone's list. */
const wanted = (v) => (WIDE.matches ? [v.start, addDays(v.start, OFFER - 1)] : [v.listFrom, v.listTo]);
/** Does a day hold a recipe or leftovers that is not ticked? */
const hasOpenMeal = (list, day) => list.some((e) => e.day === day && (e.kind === 'recipe' || e.kind === 'leftover') && !isDone(e));

/**
 * Go to a first day: `day`, or with none where `#/plan` opens (yesterday when it holds an unticked
 * meal, else today). The first read takes yesterday and the days from today in one request.
 */
async function open(v, day, { first = false } = {}) {
  const t = today();
  if (day) {
    v.start = day;
    v.listFrom = day; v.listTo = addDays(day, ROW - 1);
    return cover(v, ...wanted(v), { first, replace: true });
  }
  const from = addDays(t, -1);
  if (!await read(v, from, addDays(t, OFFER - 1), { first, replace: true })) return false;
  v.start = hasOpenMeal(v.entries, from) ? from : t;
  v.listFrom = v.start; v.listTo = addDays(v.start, ROW - 1);
  return true;
}

// ---- reading ------------------------------------------------------------------------------------

/**
 * Make sure the page holds the days from `from` to `to`: nothing when it does; the missing piece
 * when it touches what is held and the whole stays within one read; else those days alone. Answers
 * false when it failed (the error is on the page) or was overtaken.
 */
async function cover(v, from, to, { first = false, replace = false } = {}) {
  if (!replace && v.heldFrom && from >= v.heldFrom && to <= v.heldTo) return true;
  if (!replace && v.heldFrom) {
    const a = from < v.heldFrom ? from : v.heldFrom, b = to > v.heldTo ? to : v.heldTo;
    const touches = to >= addDays(v.heldFrom, -1) && from <= addDays(v.heldTo, 1);
    if (touches && span(a, b) <= MAX_READ) {
      if (from < v.heldFrom && to > v.heldTo) return read(v, a, b, { replace: true });
      return from < v.heldFrom ? read(v, from, addDays(v.heldFrom, -1)) : read(v, addDays(v.heldTo, 1), to);
    }
  }
  return read(v, from, to, { first, replace: true });
}

/**
 * Read the days from `from` to `to` and the shelf. `replace`: these are now all the days the page
 * holds; else they are a piece added to them (when the plan changed since the rest was read, the
 * rest is read again). Only the newest read draws.
 */
async function read(v, from, to, { first = false, replace = false } = {}) {
  const mine = ++v.readSeq;
  if (v.readCtl) v.readCtl.abort();
  const ctl = new AbortController();
  v.readCtl = ctl;
  try {
    const r = await api(rangePath(from, to), { signal: ctl.signal });
    if (!live(v) || v.readSeq !== mine) return false;
    const got = r.entries || [];
    const change = Number(r.change) || 0;
    const stale = !replace && change !== v.change;
    if (replace) {
      v.entries = sorted(got);
      v.heldFrom = from; v.heldTo = to;
    } else {
      v.entries = sorted([...v.entries.filter((e) => e.day < from || e.day > to), ...got]);
      if (from < v.heldFrom) v.heldFrom = from;
      if (to > v.heldTo) v.heldTo = to;
    }
    v.shelf = byPosition(shelfOf(r));
    v.change = change;
    v.pending = false;
    if (stale) return read(v, v.heldFrom, v.heldTo, { replace: true });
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

/** Read again what the page holds. */
const reread = (v) => read(v, v.heldFrom, v.heldTo, { replace: true });

const byPlace = (a, b) => (Number(a.position) - Number(b.position))
  || String(a.added_at || '').localeCompare(String(b.added_at || ''))
  || String(a.id).localeCompare(String(b.id));
/** Entries in the order of the plan: by day, then position, then when added, then id. */
const sorted = (list) => list.slice().sort((a, b) => (a.day < b.day ? -1 : a.day > b.day ? 1 : 0) || byPlace(a, b));
const byPosition = (list) => list.slice().sort(byPlace);

/** The entries of a day, or of the shelf (`day` null), in their order. */
const placeEntries = (v, day, except = null, list = v.entries) => (day == null ? v.shelf : list).filter((e) => (day == null || e.day === day) && e.id !== except);

/** Is a write, a dialog or menu of this page or a drag going on (a redraw now would pull the page away)? */
const busy = (v) => v.writes > 0 || !!v.drag || !!document.querySelector('dialog.plan-dialog[open], dialog.shop-plan-dialog[open]')
  || !!v.page.querySelector('.plan-card-more[aria-expanded="true"], .plan-more[aria-expanded="true"]');

async function pollOnce(v) {
  if (!live(v) || document.hidden || v.polling) return;
  v.polling = true;
  try {
    const r = await api('/api/meal-plan/changes?since=' + encodeURIComponent(v.change));
    if (!live(v)) return;
    if (r.changed) {
      if (busy(v)) v.pending = true;
      else if (await reread(v)) render(v);
    }
  } catch {
    // the next round asks again; the connection banner says when the server is gone
  } finally {
    v.polling = false;
  }
}

/** A write, a dialog or a drag ended: read the days if a change came in meanwhile. */
async function settle(v) {
  if (live(v) && v.pending && !busy(v) && await reread(v)) render(v);
}

// ---- drawing ------------------------------------------------------------------------------------

/**
 * The items of the page's More menu (docs/MEAL_PLAN.md 14.1). Later steps add "Suggest meals for
 * free days…" (with AI on) and "Calendar feed…" (with the feed on) here.
 */
function pageMenuItems(v) {
  const items = [];
  if (canWrite()) items.push({ label: 'Shift uncooked meals a day', icon: 'chevron-right', onSelect: () => shift(v, { from: today() }) });
  const suggest = v.sg.menuItem();
  if (suggest) items.push(suggest);
  // the calendar feed (14.7): for everyone who may see the plan, while the feed is on
  if (state.mealPlan().feed_enabled) items.push({ label: 'Calendar feed…', icon: 'calendar', onSelect: () => withModule(loadFeed, (m) => m.openFeedDialog(), () => live(v)) });
  return items;
}

function render(v) {
  const a = document.activeElement;
  const keep = a && v.page.contains(a) && a.dataset ? a.dataset.fkey : null;
  const row = rowDays(v);
  const t = today();
  const write = canWrite();
  const wide = WIDE.matches;
  const recipes = v.entries.filter((e) => e.kind === 'recipe' && row.includes(e.day)).length;
  setTitle('Meal plan');
  const step = (label, to, glyph, cls, fkey, two = false) => {
    const b = button({ label, icon: glyph, iconOnly: true, href: link.plan(to), class: `plan-step ${cls}`, attrs: { 'data-fkey': fkey } });
    if (two) { b.classList.add('plan-step-week'); b.prepend(icon(glyph)); }
    return b;
  };
  const nav = el('nav', { class: 'plan-nav', 'aria-label': 'Days' },
    step('Previous week', weekStart(addDays(v.start, -1)), 'chevron-left', 'plan-step-prev-week', 'nav:prev-week', true),
    step('Previous day', addDays(v.start, -1), 'chevron-left', 'plan-step-prev-day', 'nav:prev-day'),
    button({ label: 'Today', href: link.plan(t), class: 'plan-step-today', attrs: { 'data-fkey': 'nav:today', 'aria-current': v.start === t ? 'date' : null } }),
    step('Next day', addDays(v.start, 1), 'chevron-right', 'plan-step-next-day', 'nav:next-day'),
    step('Next week', addDays(weekStart(v.start), 7), 'chevron-right', 'plan-step-next-week', 'nav:next-week', true));
  const items = pageMenuItems(v);
  const more = items.length
    ? menu({ trigger: button({ label: 'More', icon: 'more', iconOnly: true, class: 'plan-more', attrs: { 'data-fkey': 'more' } }), label: 'More', items, align: 'end' }).wrap
    : null;
  if (more) more.classList.add('plan-more-menu');
  // "Build shopping list" (docs/MEAL_PLAN.md 14.5): for whoever may change the lists; it starts with
  // the seven days on screen, from today when today is among them
  const build = canShop()
    ? button({ label: 'Build shopping list', icon: 'cart', variant: 'primary', class: 'plan-build', attrs: { 'data-fkey': 'build' },
      onClick: () => withModule(loadShopAdd, (m) => m.openBuildList({ from: row.includes(t) ? t : row[0], to: row[ROW - 1], onClose: () => settle(v) }), () => live(v)) })
    : null;
  const lead = `${rangeText(row[0], row[ROW - 1])} · ${plural(recipes, 'recipe')}${v.shelf.length ? `, ${v.shelf.length} on the shelf` : ''}`;
  const head = el('div', { class: 'plan-head' },
    pageHead({ title: 'Meal plan', lead }),
    el('div', { class: 'plan-tools' }, nav, more, build));
  // the days: a row, or on a phone a list with Earlier and Later
  const days = shownDays(v);
  const earlier = !wide ? button({ label: 'Earlier', icon: 'chevron-up', variant: 'quiet', class: 'plan-earlier', attrs: { 'data-fkey': 'earlier' }, onClick: () => grow(v, -1) }) : null;
  const later = !wide ? button({ label: 'Later', icon: 'chevron-down', variant: 'quiet', class: 'plan-later', attrs: { 'data-fkey': 'later' }, onClick: () => grow(v, 1) }) : null;
  const week = el('div', { class: ['plan-week', wide ? 'is-row' : 'is-list'], dataset: { start: v.start } },
    earlier,
    el('div', { class: 'plan-row-days' }, days.map((d) => dayColumn(v, d, { t, write }))),
    later);
  setKids(v.page, head, v.msg, v.sg.bar(), shelfBox(v, write), week, v.sg.foot());
  if (keep) {
    const again = v.page.querySelector(`[data-fkey="${CSS.escape(keep)}"]`);
    if (again) again.focus({ preventScroll: true });
  }
}

/** The phone's list: seven days more after it (1) or before it (-1); at most MAX_LIST days are held. */
async function grow(v, dir) {
  if (dir > 0) {
    v.listTo = addDays(v.listTo, PIECE);
    if (span(v.listFrom, v.listTo) > MAX_LIST) v.listFrom = addDays(v.listFrom, PIECE);
  } else {
    v.listFrom = addDays(v.listFrom, -PIECE);
    if (span(v.listFrom, v.listTo) > MAX_LIST) v.listTo = addDays(v.listTo, -PIECE);
  }
  // what is held beyond the list is let go of, so a read of all of it stays within one request
  if (v.heldFrom < v.listFrom || v.heldTo > v.listTo) {
    const from = v.heldFrom > v.listFrom ? v.heldFrom : v.listFrom, to = v.heldTo < v.listTo ? v.heldTo : v.listTo;
    if (from <= to) { v.entries = v.entries.filter((e) => e.day >= from && e.day <= to); v.heldFrom = from; v.heldTo = to; } else { v.heldFrom = v.heldTo = null; }
  }
  if (await cover(v, v.listFrom, v.listTo)) {
    render(v);
    announce(dir > 0 ? `Shown up to ${dayWithMonth(v.listTo)}.` : `Shown from ${dayWithMonth(v.listFrom)}.`);
  }
}

/** The shelf, "Sometime": shown to whoever may change the plan, and to everyone while it holds something. */
function shelfBox(v, write) {
  if (!write && !v.shelf.length) return null;
  const id = uid('shelf');
  // Add at the end of the row; on a phone, where the row scrolls sideways, a + in the head (css shows one of the two)
  const add = (cls, label) => (write ? button({ label: 'Add', icon: 'plus', variant: 'quiet', iconOnly: !label, class: cls,
    attrs: { 'aria-label': 'Add to the shelf', title: 'Add to the shelf', 'data-fkey': `${cls}:shelf` }, onClick: () => openPicker(v, null) }) : null);
  const sec = el('section', { class: 'plan-shelf', 'aria-labelledby': id },
    el('div', { class: 'plan-shelf-head' },
      el('h2', { class: 'plan-shelf-title', id }, 'Sometime'),
      el('span', { class: 'plan-shelf-hint' }, 'Meals without a day'),
      add('plan-shelf-add-head', false)),
    el('div', { class: 'plan-shelf-row' },
      el('ul', { class: 'plan-cards plan-shelf-cards', 'aria-labelledby': id }, v.shelf.map((e) => card(v, e, write)), v.sg.shelfCards()),
      add('plan-add plan-shelf-add', true)));
  if (write && DRAG.matches) dropTarget(v, sec, null);
  return sec;
}

function dayColumn(v, d, { t, write }) {
  const id = uid('day');
  const entries = placeEntries(v, d);
  const addLabel = `Add to ${dayLong(d)}`;
  const add = (cls) => (write ? button({ label: 'Add', icon: 'plus', variant: 'quiet', class: cls,
    attrs: { 'aria-label': addLabel, title: addLabel, 'data-fkey': `${cls}:${d}` }, onClick: () => openPicker(v, d) }) : null);
  const sec = el('section', {
    class: ['plan-day', d === t && 'is-today', d < t && 'is-past'],
    'aria-labelledby': id, dataset: { day: d },
  },
  el('div', { class: 'plan-day-head' },
    el('h2', { class: 'plan-day-title', id },
      el('span', { class: 'plan-dow' }, dow(d)), ' ', el('span', { class: 'plan-dom' }, dom(d)),
      d === t ? el('span', { class: 'plan-today' }, 'Today') : null),
    // on a phone the day's Add is a + beside its name (css/meal-plan.css shows one of the two)
    add('plan-add-head')),
  el('ul', { class: 'plan-cards', 'aria-labelledby': id }, entries.map((e) => card(v, e, write)), v.sg.dayCard(d)),
  add('plan-add'));
  if (write && DRAG.matches) dropTarget(v, sec, d);
  return sec;
}

/** Where a leftovers card's meal is: "Mon" among the days of the row, else "Mon 7 December". */
function mealDay(v, day) {
  if (!day) return null;
  return rowDays(v).includes(day) ? dow(day) : dayWithMonth(day);
}

/** What the tick of a card is called: "Cooked" (a recipe), "Eaten" (leftovers); "Cooked today" on the shelf. */
const tickWord = (e) => (onShelf(e) ? 'Cooked today' : e.kind === 'leftover' ? 'Eaten' : 'Cooked');
/** The name of a card in the labels of its controls. */
const cardName = (e) => (e.kind === 'note' ? `the note ${entryTitle(e)}` : e.kind === 'leftover' ? `leftovers of ${entryTitle(e)}` : entryTitle(e));

function card(v, e, write) {
  const title = entryTitle(e);
  const exists = recipeExists(e);
  const gone = e.kind !== 'note' && !exists;
  const shelf = onShelf(e);
  const done = isDone(e);
  const kind = e.kind === 'leftover' ? 'is-leftover' : e.kind === 'note' ? 'is-note' : null;
  const li = el('li', { class: ['plan-card', kind, gone && 'is-gone', shelf && 'is-shelf', done && 'is-done'], dataset: { entryId: e.id, kind: e.kind } });
  let main;
  const doneWord = done ? vh(e.kind === 'leftover' ? ', eaten' : ', cooked') : null;
  if (e.kind === 'note') {
    main = el('div', { class: 'plan-card-body' }, el('span', { class: 'plan-card-kind' }, 'Note'), el('p', { class: 'plan-card-note' }, e.note || ''));
  } else if (e.kind === 'leftover') {
    const from = mealDay(v, e.leftover_of_day);
    const kids = [el('span', { class: 'plan-card-kind' }, 'Leftovers'), el('span', { class: 'plan-card-title' }, title),
      from ? el('span', { class: 'plan-card-meta' }, `from ${from}`) : null,
      gone ? el('span', { class: 'plan-card-meta plan-card-gone' }, 'This recipe was deleted') : null, doneWord];
    main = exists
      ? el('a', { class: 'plan-card-body plan-card-link', href: link.recipe(e.recipe), draggable: 'false', dataset: { fkey: `open:${e.id}` },
        'aria-label': `Leftovers of ${title}${from ? `, from ${from}` : ''}${done ? ', eaten' : ''}` }, kids)
      : el('div', { class: 'plan-card-body' }, kids);
  } else if (exists) {
    const pic = pictureFrame(e.image, { thumb: true, ratio: '4 / 3', alt: '', title, class: 'plan-card-pic' });
    const img = pic.querySelector('img');
    if (img) img.draggable = false;
    main = el('a', { class: 'plan-card-link', href: link.recipe(e.recipe), draggable: 'false', dataset: { fkey: `open:${e.id}` },
      onclick: () => rememberScale(e) },
    pic, el('span', { class: 'plan-card-body' }, el('span', { class: 'plan-card-title' }, title), el('span', { class: 'plan-card-meta' }, amountText(e)), doneWord));
  } else {
    main = el('div', { class: 'plan-card-body' }, el('span', { class: 'plan-card-title' }, title),
      el('span', { class: 'plan-card-meta plan-card-gone' }, 'This recipe was deleted'), doneWord);
  }
  li.append(main);
  const tickable = e.kind !== 'note' && (!shelf || exists);
  if (write) {
    if (tickable) li.append(tickButton(v, e));
    li.append(
      button({ label: `Remove ${cardName(e)}`, icon: 'close', iconOnly: true, size: 'sm', class: 'plan-card-x', attrs: { 'data-fkey': `x:${e.id}`, title: 'Remove' }, onClick: () => removeEntry(v, e) }),
      cardMenu(v, e, title));
    if (DRAG.matches) dragSource(v, li, e);
  } else if (done) {
    li.append(el('span', { class: 'plan-tick is-static', 'aria-hidden': 'true' }, icon('check')));
  }
  return li;
}

/** The round tick: "Cooked" / "Eaten" on a day (a toggle), "Cooked today" on the shelf. */
function tickButton(v, e) {
  const shelf = onShelf(e);
  const done = isDone(e);
  const b = button({ label: `${tickWord(e)}: ${cardName(e)}`, icon: 'check', iconOnly: true, size: 'sm', class: 'plan-tick',
    attrs: { 'data-fkey': `tick:${e.id}`, 'aria-pressed': shelf ? null : String(done), title: tickWord(e) },
    onClick: () => (shelf ? cookedToday(v, e) : tick(v, e, !done)) });
  return b;
}

function cardMenu(v, e, title) {
  const exists = recipeExists(e);
  const shelf = onShelf(e);
  const done = isDone(e);
  const open = { label: 'Open recipe', icon: 'book', onSelect: () => { rememberScale(e); navigate(link.recipe(e.recipe)); } };
  const cook = { label: 'Cook', icon: 'play', onSelect: () => { rememberScale(e); navigate(link.cook(e.recipe)); } };
  const servings = { label: 'Change servings…', icon: 'servings', onSelect: () => openServings(v, e) };
  const move = { label: 'Move…', icon: 'calendar', onSelect: () => openMove(v, e) };
  const remove = { label: 'Remove', icon: 'trash', danger: true, onSelect: () => removeEntry(v, e) };
  const toggle = { label: e.kind === 'leftover' ? (done ? 'Not eaten' : 'Eaten') : (done ? 'Not cooked' : 'Cooked'), icon: 'check', onSelect: () => tick(v, e, !done) };
  const today_ = { label: 'Cooked today', icon: 'check', onSelect: () => cookedToday(v, e) };
  const toShelf = { label: 'To the shelf', icon: 'arrow-up', onSelect: () => moveEntry(v, e, { day: null }) };
  // a ticked card does not shift (docs/MEAL_PLAN.md 14.4)
  const shiftHere = done ? null : { label: 'Shift from here', icon: 'chevron-right', onSelect: () => shift(v, { entry: e.id }) };
  const leftovers = { label: 'Leftovers on another day…', icon: 'refresh', onSelect: () => openLeftovers(v, e) };
  const sep = { separator: true };
  // the table of docs/MEAL_PLAN.md 14.3
  let items;
  if (e.kind === 'note') items = [{ label: 'Edit note…', icon: 'edit', onSelect: () => openNote(v, e) }, move, sep, remove];
  else if (!exists && shelf) items = [move, sep, remove];
  else if (!exists) items = [toggle, sep, move, shiftHere, sep, remove];
  else if (shelf) items = [open, cook, servings, sep, today_, sep, move, sep, remove];
  else if (e.kind === 'leftover') items = [open, sep, toggle, sep, move, shiftHere, sep, remove];
  else items = [open, cook, servings, sep, toggle, sep, move, toShelf, shiftHere, leftovers, sep, remove];
  items = items.filter(Boolean);
  const name = `Actions for ${cardName(e)}`;
  // a shelf card's menu opens to the side that has room (the shelf wraps at any width; the days'
  // columns decide this in css/meal-plan.css)
  const onOpen = shelf ? (list) => {
    list.classList.remove('menu-start');
    const b = m.trigger.getBoundingClientRect();
    if (b.right - list.offsetWidth < 8 && b.left + list.offsetWidth <= window.innerWidth - 8) list.classList.add('menu-start');
  } : undefined;
  const m = menu({ trigger: button({ label: name, icon: 'more', iconOnly: true, variant: 'quiet', size: 'sm', class: 'plan-card-more', attrs: { 'data-fkey': `more:${e.id}` } }), label: name, items, align: 'end', onOpen });
  m.wrap.classList.add('plan-card-menu');
  return m.wrap;
}

// ---- the leftovers rule ------------------------------------------------------------------------

/** The earliest day of the leftovers of a meal the page knows of, or null. */
const leftoversFrom = (list, e) => list.filter((x) => x.kind === 'leftover' && x.leftover_of === e.id).map((x) => x.day).sort()[0] || null;

/** May the entry go to this day (null: the shelf), as far as the page knows (the server checks again)? */
function dayAllowed(list, e, day) {
  if (day == null) return e.kind === 'recipe';
  if (e.kind === 'leftover' && e.leftover_of_day) return day >= e.leftover_of_day;
  if (e.kind === 'recipe') { const l = leftoversFrom(list, e); return !l || day <= l; }
  return true;
}

/** Why some days are not offered for this entry, or null. */
function ruleWords(list, e) {
  if (e.kind === 'leftover' && e.leftover_of_day) return `Leftovers cannot be before their meal, which is on ${dayWithMonth(e.leftover_of_day)}.`;
  const l = e.kind === 'recipe' && !onShelf(e) ? leftoversFrom(list, e) : null;
  return l ? `Its leftovers are on ${dayWithMonth(l)}. To move it later, move the leftovers first. On the shelf its leftovers are removed.` : null;
}

// ---- writes -------------------------------------------------------------------------------------

/**
 * Send a write and take its answer: the entry it made or changed, or the one it removed. The days
 * are read again afterwards (the server may have renumbered a day). Answers the body, or null when
 * it failed: `opts.on409(e)` may take a 409 (answering true); any other 409 reads the days again
 * and says so; any other error is shown on the page, or in `opts.into` (a dialog's message area).
 */
async function send(v, path, method, body, opts = {}) {
  v.writes += 1;
  try {
    const r = await write(path, method, body);
    if (!live(v)) return r;
    if (r.entry) {
      const x = r.entry;
      v.entries = v.entries.filter((y) => y.id !== x.id);
      v.shelf = v.shelf.filter((y) => y.id !== x.id);
      if (onShelf(x)) v.shelf = byPosition([...v.shelf, x]);
      else if (v.heldFrom && x.day >= v.heldFrom && x.day <= v.heldTo) v.entries = sorted([...v.entries, x]);
    }
    if (r.removed) { v.entries = v.entries.filter((x) => x.id !== r.removed); v.shelf = v.shelf.filter((x) => x.id !== r.removed); }
    const gone = new Set(removedLeftovers(r));
    if (gone.size) v.entries = v.entries.filter((x) => !gone.has(x.id));
    setKids(v.msg);
    return r;
  } catch (e) {
    if (!live(v)) return null;
    if (e.status === 409 && opts.on409 && opts.on409(e)) {
      // taken care of by the caller
    } else if (e.status === 409) {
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
      if (!busy(v) && await reread(v)) render(v);
    }
  }
}

function showError(v, e) {
  const b = errorBanner(e);
  b.setAttribute('tabindex', '-1');
  setKids(v.msg, b);
}

/** The place an entry has now: its day (null: the shelf) and the entry after it, or before it when it is the last. */
function placeOf(v, e) {
  const same = placeEntries(v, e.day ?? null);
  const i = same.findIndex((x) => x.id === e.id);
  const next = same[i + 1], prev = same[i - 1];
  return { day: e.day ?? null, ...(next ? { before: next.id } : prev ? { after: prev.id } : {}) };
}

/** Put the focus on an entry's menu button, or on its day's (or the shelf's) Add, or on the heading. */
function focusEntry(v, id, day) {
  const btn = id && v.page.querySelector(`[data-entry-id="${CSS.escape(id)}"] .plan-card-more`);
  if (btn) { btn.focus(); return; }
  const add = day == null
    ? [...v.page.querySelectorAll('.plan-shelf-add, .plan-shelf-add-head')].find((b) => b.getClientRects().length)
    : [...v.page.querySelectorAll(`[data-day="${CSS.escape(day)}"] .plan-add, [data-day="${CSS.escape(day)}"] .plan-add-head`)].find((b) => b.getClientRects().length);
  (add || v.page.querySelector('h1')).focus();
}

/** "to the shelf", "to Thursday 17" */
const whereTo = (day) => (day == null ? 'to the shelf' : `to ${dayLong(day)}`);
/** "on the shelf", "on Thursday 17" */
const whereOn = (day) => (day == null ? 'on the shelf' : `on ${dayLong(day)}`);

/** What the message says about leftovers a move to the shelf removed. */
function leftoversWords(known, ids) {
  if (!ids.length) return '';
  if (ids.length > 1) return ` Its ${ids.length} leftovers were removed.`;
  const l = known.find((x) => x.id === ids[0]);
  return l && l.day ? ` Its leftovers on ${dayLong(l.day)} were removed.` : ' Its leftovers were removed.';
}

/**
 * Move an entry to `place` ({ day (null: the shelf), before | after }). A message with Undo follows,
 * which puts it back where it was, with its tick and the leftovers a move to the shelf removed.
 * Answers true when it moved.
 */
async function moveEntry(v, e, place, opts = {}) {
  const old = placeOf(v, e);
  const known = v.entries.slice();
  const wasDone = isDone(e);
  const r = await send(v, entryPath(e.id), 'PATCH', { ...place, expected_revision: e.revision }, opts);
  if (!r || !r.entry) return false;
  const title = entryTitle(e);
  const gone = removedLeftovers(r);
  const lostTick = wasDone && onShelf(r.entry);
  if (v.undo) v.undo.dismiss();
  v.undo = toast(`${title} moved ${whereTo(r.entry.day)}.${leftoversWords(known, gone)}`, { action: { label: 'Undo', onClick: async () => {
    if (!live(v)) return;
    const body = { ...old, expected_revision: r.entry.revision };
    if (gone.length) body.restore_leftovers = gone;
    if (lostTick) body.done = true;
    const back = await send(v, entryPath(e.id), 'PATCH', body);
    if (back && back.entry) { announce(`${title} is back ${whereOn(old.day)}.`); focusEntry(v, e.id, old.day); }
  } } });
  if (live(v)) focusEntry(v, e.id, r.entry.day);
  return true;
}

/** Set or take off the tick of a card on a day. */
async function tick(v, e, done) {
  const title = entryTitle(e);
  const r = await send(v, entryPath(e.id), 'PATCH', { done, expected_revision: e.revision });
  if (!r || !r.entry) return;
  const word = e.kind === 'leftover' ? 'eaten' : 'cooked';
  announce(done ? `${title}: ${word}.` : `${title}: not ${word}.`);
  // still to buy on a shopping list: ask (docs/MEAL_PLAN.md 14.5); never when the tick is taken off
  if (done && live(v)) askAfterTick(title, r.on_lists, { onError: (x) => showError(v, x) });
}

/** "Cooked today" of a shelf card: the meal goes on today, ticked; Undo puts it back on the shelf, unticked. */
async function cookedToday(v, e) {
  const old = placeOf(v, e);
  const title = entryTitle(e);
  const day = today();
  const r = await send(v, entryPath(e.id), 'PATCH', { day, done: true, expected_revision: e.revision });
  if (!r || !r.entry) return;
  if (v.undo) v.undo.dismiss();
  v.undo = toast(`${title} cooked today. It is on ${dayLong(day)}.`, { action: { label: 'Undo', onClick: async () => {
    if (!live(v)) return;
    const back = await send(v, entryPath(e.id), 'PATCH', { ...old, done: false, expected_revision: r.entry.revision });
    if (back && back.entry) { announce(`${title} is back on the shelf.`); focusEntry(v, e.id, null); }
  } } });
  if (live(v)) focusEntry(v, e.id, day);
  if (live(v)) askAfterTick(title, r.on_lists, { onError: (x) => showError(v, x) });
}

async function removeEntry(v, e) {
  const title = entryTitle(e);
  const r = await send(v, entryPath(e.id), 'DELETE');
  if (!r) return;
  focusEntry(v, '', e.day ?? null);
  if (v.undo) v.undo.dismiss();
  v.undo = toast(`${title} removed from ${onShelf(e) ? 'the shelf' : dayLong(e.day)}.`, { action: { label: 'Undo', onClick: async () => {
    if (!live(v)) return;
    const back = await send(v, entryPath(e.id, '/restore'), 'POST', {});
    if (back && back.entry) { announce(`${title} is back ${whereOn(back.entry.day ?? null)}.`); focusEntry(v, e.id, back.entry.day ?? null); }
  } } });
}

// ---- shifting (docs/MEAL_PLAN.md 14.4) ----------------------------------------------------------

/**
 * Shift the uncooked meals a day later, from a day (`{ from }`) or a card (`{ entry }`). When the
 * server asks (a free day with meals after it), the page asks and sends again with `reach`.
 */
async function shift(v, start) {
  let choice = null;
  let r = await send(v, SHIFT, 'POST', start, { on409: (e) => { choice = shiftChoice(e); return !!choice; } });
  if (!r && choice) {
    const reach = await askReach(v, choice);
    if (!reach || !live(v)) return;
    r = await send(v, SHIFT, 'POST', { ...start, reach });
  }
  if (!r || !live(v)) return;
  const { moved, stayed, upTo, undo } = shiftAnswer(r);
  const known = [...v.entries, ...v.shelf];
  const name = (x) => x.title || entryTitle(known.find((y) => y.id === x.id) || { kind: 'recipe', title: 'A meal' });
  const stays = stayed.map((x) => {
    const e = known.find((y) => y.id === x.id);
    const day = x.day || (e && e.day);
    return ` ${name(x)} stays${day ? ` on ${dayLong(day)}` : ''}: its leftovers there do not move.`;
  }).join('');
  if (v.undo) v.undo.dismiss();
  if (!moved.length) {
    v.undo = null;
    toast(`Nothing to shift: no uncooked meals ${start.from ? 'from today on' : 'from there on'}.${stays}`, { kind: 'info' });
    return;
  }
  const last = upTo || moved.map((x) => x.day).sort().at(-1);
  v.undo = toast(`${plural(moved.length, 'meal')} moved a day later, up to ${dayLong(last)}.${stays}`, { action: { label: 'Undo', onClick: async () => {
    if (!live(v)) return;
    const back = await send(v, SHIFT, 'POST', { undo }, { on409: (e) => {
      if (shiftChoice(e)) return false;
      toast('Undo changed nothing: one of these meals was changed meanwhile. The plan is shown as it is now.', { kind: 'info' });
      v.pending = true;
      return true;
    } });
    if (back) announce('The meals are back on their days.');
  } } });
}

/** "Thursday 31 is free. Stop there, or move the 3 meals after it too?" Answers a `reach`, or null. */
function askReach(v, { freeDay, after }) {
  return new Promise((resolve) => {
    let answer = null;
    const pick = (reach) => { answer = reach; ctl.close(); };
    const ctl = dialog({
      title: 'Shift uncooked meals', class: 'plan-dialog plan-shift-ask',
      body: el('p', { class: 'plan-shift-question' }, `${dayLong(freeDay)} is free. Stop there, or move the ${after === 1 ? 'meal' : `${after} meals`} after it too?`),
      actions: [
        button({ label: 'Cancel', onClick: () => ctl.close() }),
        button({ label: 'Move everything', onClick: () => pick(REACH.all) }),
        button({ label: `Stop at ${dayName(freeDay)}`, variant: 'primary', onClick: () => pick(REACH.stop) }),
      ],
      onClose: () => { resolve(answer); if (!answer) settle(v); },
    });
  });
}

// ---- dialogs ------------------------------------------------------------------------------------

/**
 * The days a dialog offers (the seven on screen and the fourteen after them, and `also` when it is
 * not among them) and the entries on them: the page's own when it holds those days, else read for
 * the dialog. Answers null when the read failed (the error is on the page).
 */
async function offered(v, also = null) {
  let days = daysFrom(v.start, OFFER);
  if (also && !days.includes(also)) days = [also, ...days].sort();
  const from = days[0], to = days[days.length - 1];
  if (v.heldFrom && from >= v.heldFrom && to <= v.heldTo) return { days, entries: v.entries };
  try {
    const r = await api(rangePath(from, to));
    return { days, entries: sorted(r.entries || []) };
  } catch (e) {
    if (live(v)) showError(v, e);
    return null;
  }
}

/** A list of days to choose from, as radios, each with what is planned on it; `shelf` puts "Sometime" first. */
function dayChoices(v, { days, entries, value, name, legend, except, shelf = false }) {
  const t = today();
  const item = (val, label, words) => {
    const id = uid('pd');
    const r = el('input', { type: 'radio', name, value: val, id, checked: val === value });
    return el('label', { class: ['plan-days-item', val === SHELF && 'is-shelf'], for: id }, r,
      el('span', { class: 'plan-days-name' }, label),
      el('span', { class: 'plan-days-what muted small' }, words));
  };
  const onIt = (list) => list.filter((x) => x.id !== except).map(entryTitle);
  const shelfNow = onIt(v.shelf);
  const box = el('fieldset', { class: 'plan-days-choice' }, el('legend', { class: 'label' }, legend),
    el('div', { class: 'plan-days-list' },
      shelf ? item(SHELF, 'Sometime', shelfNow.length ? `On the shelf: ${shelfNow.join(', ')}` : 'On the shelf, without a day') : null,
      days.map((d) => {
        const planned = onIt(entries.filter((x) => x.day === d));
        return item(d, dayShort(d), [d === t ? 'Today' : null, planned.length ? planned.join(', ') : 'Nothing planned'].filter(Boolean).join(' · '));
      })));
  box.value = () => (box.querySelector('input:checked') || {}).value || null;
  box.focusChosen = () => (box.querySelector('input:checked') || box.querySelector('input'))?.focus();
  return box;
}

async function openMove(v, e) {
  const title = entryTitle(e);
  const shelf = onShelf(e);
  const got = await offered(v, shelf ? null : e.day);
  if (!got || !live(v)) return;
  const { entries } = got;
  const days = got.days.filter((d) => d === e.day || dayAllowed(entries, e, d));
  const rule = ruleWords(entries, e);
  const choice = dayChoices(v, { days, entries, value: shelf ? SHELF : e.day, name: uid('move-day'), legend: 'Day', except: e.id, shelf: e.kind === 'recipe' });
  const dayOf = (val) => (val === SHELF ? null : val);
  const others = (val) => placeEntries(v, dayOf(val), e.id, entries);
  const here = placeOf(v, e);
  const place = select({ name: 'place', class: 'plan-place' }, [], null);
  const placeField = field({ label: 'Place', control: place });
  const fill = () => {
    const val = choice.value();
    const list = others(val);
    const opts = [{ value: 'end', label: list.length ? 'At the end' : (val === SHELF ? 'The only one on the shelf' : 'The only one that day') }];
    if (list.length) {
      opts.unshift({ value: 'b:' + list[0].id, label: 'At the start' });
      for (let i = 0; i < list.length - 1; i += 1) opts.splice(i + 1, 0, { value: 'a:' + list[i].id, label: `After ${entryTitle(list[i])}` });
    }
    setKids(place, opts.map((o) => el('option', { value: o.value }, o.label)));
    // its own place: where it is now (first: the start; last: the end; else after the one before
    // it); elsewhere: the end
    const same = placeEntries(v, e.day ?? null, null, entries);
    const i = same.findIndex((x) => x.id === e.id);
    place.value = dayOf(val) !== (e.day ?? null) || i < 0 || i === same.length - 1 ? 'end' : i === 0 ? 'b:' + same[1].id : 'a:' + same[i - 1].id;
    place.disabled = !list.length;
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
    const val = choice.value();
    const d = dayOf(val);
    const p = place.value;
    const list = others(val);
    const body = { day: d };
    if (p.startsWith('b:')) body.before = p.slice(2);
    else if (p.startsWith('a:')) body.after = p.slice(2);
    else if (list.length) body.after = list[list.length - 1].id; // the end: after the last card there
    // the card it would come before; the same as now: nothing to send
    const next = body.before || (body.after ? (list[list.findIndex((x) => x.id === body.after) + 1] || {}).id || null : null);
    if (d === (e.day ?? null) && next === (here.before || null)) { ctl.close(); return; }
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
    if (r && r.entry) { toast(`${title}: ${amountText(r.entry)}.`); focusEntry(v, e.id, r.entry.day ?? null); }
  }
}

async function openLeftovers(v, e) {
  const title = entryTitle(e);
  const got = await offered(v, e.day);
  if (!got || !live(v)) return;
  // never before the meal; the meal's own day is fine (cooked for lunch, eaten again for dinner)
  const days = got.days.filter((d) => d >= e.day);
  const first = days.find((d) => d > e.day) || e.day;
  const choice = dayChoices(v, { days, entries: got.entries, value: first, name: uid('left-day'), legend: 'Day' });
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

/** "Add" of a day, or of the shelf (`day` null): the picker (views/meal-plan-add.js). */
function openPicker(v, day) {
  withModule(loadAdd, (m) => m.openPicker({
    day,
    top: (p) => v.sg.pickerTop(day, p),
    add: async (body, into) => {
      const r = await send(v, ENTRIES, 'POST', { day, ...body }, { into });
      if (r && r.entry) {
        announce(`${entryTitle(r.entry)} added ${whereTo(day)}.`);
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

/** What the suggestions (views/meal-plan-suggest.js) use of this page. */
const HOST = { send, live, render, settle, placeEntries, placeOf, shownDays, openPicker, focusEntry };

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
    // the shelf takes recipes only: its hint says what a drop there does
    const shelf = v.page.querySelector('.plan-shelf');
    if (shelf && e.kind === 'recipe' && !onShelf(e)) shelf.querySelector('.plan-shelf-hint').textContent = 'Drop here to take the day away';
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
  const hint = v.page.querySelector('.plan-shelf-hint');
  if (hint) hint.textContent = 'Meals without a day';
  for (const x of v.page.querySelectorAll('.is-drop-target')) x.classList.remove('is-drop-target');
  for (const x of v.page.querySelectorAll('.plan-drop-line')) x.remove();
}

/** A day (`day` a date) or the shelf (`day` null) takes a dragged card. */
function dropTarget(v, sec, day) {
  const shelf = day == null;
  sec.addEventListener('dragover', (ev) => {
    const d = v.drag;
    if (!d || !dayAllowed(v.entries, d.e, day)) return;
    ev.preventDefault();
    ev.dataTransfer.dropEffect = 'move';
    if (d.over !== sec) {
      if (d.over) d.over.classList.remove('is-drop-target');
      sec.classList.add('is-drop-target');
      d.over = sec;
    }
    // the card it goes before: in a day the first one whose middle is below the pointer; on the
    // shelf (a row that wraps) the first one on a lower line, or on the pointer's line right of it
    const list = sec.querySelector('.plan-cards');
    const cards = [...list.children].filter((c) => c.classList.contains('plan-card') && c !== d.li);
    const before = cards.find((c) => {
      const b = c.getBoundingClientRect();
      return shelf ? ev.clientY < b.top || (ev.clientY <= b.bottom && ev.clientX < b.left + b.width / 2) : ev.clientY < b.top + b.height / 2;
    }) || null;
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
    if (p.day === now.day && ((p.before && p.before === now.before) || (!p.before && !now.before))) { settle(v); return; }
    const body = { day: p.day };
    if (p.before) body.before = p.before; else if (p.after) body.after = p.after;
    await moveEntry(v, e, body);
  });
}
