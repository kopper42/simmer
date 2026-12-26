// What the meal plan's page (views/meal-plan.js) and its dialogs (views/meal-plan-add.js) share:
// the API paths of the plan (docs/MEAL_PLAN.md section 4), writes with an Idempotency-Key, days as
// "yyyy-mm-dd" in the browser's own calendar, their names in words, the amount of an entry, and the
// scale the recipe page remembers for the tab. Nothing here touches the page.

import { api, newIdempotencyKey } from '../core/api.js';
import * as state from '../core/state.js';
import { plural } from '../core/format.js';

/** GET /api/meal-plan?from=&to= */
export const rangePath = (from, to) => `/api/meal-plan?from=${encodeURIComponent(from)}&to=${encodeURIComponent(to)}`;
/** An entry's path: `entryPath(id)`, `entryPath(id, '/restore')`. */
export const entryPath = (id, sub = '') => '/api/meal-plan/entries/' + encodeURIComponent(id) + sub;
export const ENTRIES = '/api/meal-plan/entries';
/** POST: `{ from }`, `{ entry }` or `{ undo }`, with `reach` (docs/MEAL_PLAN.md 14.4, 14.9). */
export const SHIFT = '/api/meal-plan/shift';

// ---- the answers of the second version (docs/MEAL_PLAN.md 14.9) ---------------------------------
// The document leaves some names open; every one the page relies on is read here, so a change of
// the server's names is a change of this block only.

/** The shelf of a read of the plan (`GET /api/meal-plan`): the entries without a day. */
export const shelfOf = (r) => (r && Array.isArray(r.shelf) ? r.shelf : []);
/** Is the entry on the shelf (no day)? */
export const onShelf = (e) => e.day == null;
/** Is the entry ticked ("Cooked", "Eaten")? */
export const isDone = (e) => !!e.done_at;
/** The ids of the leftovers a move to the shelf removed (`PATCH` with `day: null`). */
export const removedLeftovers = (r) => (r && Array.isArray(r.removed_leftovers) ? r.removed_leftovers : []);
/**
 * What a shift answered (src/service/meal_plan/shift.rs): the entries it moved (`day` the new day,
 * `from_day` the old one), the meals that stayed (`why: "leftovers"`), `up_to` (the latest day a
 * meal moved to) and `undo` (each moved entry with the day and position it had before and the
 * revision the shift left it with), which is sent back as it is for Undo.
 * @returns {{ moved: Array<{ id: string, day: string, from_day: string, revision: number }>,
 *   stayed: Array<{ id: string, day?: string, title?: string, why?: string }>, upTo: string|null,
 *   undo: Array<{ id: string, day: string|null, position: number, revision: number }> }}
 */
export const shiftAnswer = (r) => ({ moved: (r && r.moved) || [], stayed: (r && r.stayed) || [],
  upTo: (r && r.up_to) || null, undo: (r && r.undo) || [] });
/**
 * The question of a shift that would pass a free day: 409 `choice_needed` with the free day and the
 * meals before and after it; null for any other error.
 * @returns {{ freeDay: string, before: number, after: number }|null}
 */
export function shiftChoice(e) {
  const x = e && e.status === 409 && e.data && e.data.error;
  if (!x || x.code !== 'choice_needed') return null;
  return { freeDay: x.free_day, before: Number(x.before) || 0, after: Number(x.after) || 0 };
}
/** The answers to that question, as `reach`. */
export const REACH = Object.freeze({ stop: 'free_day', all: 'all' });

/**
 * A write to the plan: JSON, with an `Idempotency-Key` (a retry after a lost answer is answered once).
 * @param {string} path
 * @param {'POST'|'PATCH'|'DELETE'} method
 * @param {object} [body]
 */
export function write(path, method, body) {
  return api(path, { method, body: body === undefined ? (method === 'DELETE' ? undefined : {}) : body, headers: { 'Idempotency-Key': newIdempotencyKey() } });
}

/**
 * May this visitor change the plan: the switch is on, they have `meal_plan_write`, and the session
 * is the server's (one restored without the server has no CSRF token)?
 */
export const canWrite = () => state.mealPlan().enabled && state.can('meal_plan_write') && !state.offlineSession();

// ---- days --------------------------------------------------------------------------------------

const DAYS = ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday'];
const MONTHS = ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August', 'September', 'October', 'November', 'December'];
const pad = (n) => String(n).padStart(2, '0');
/** A Date (local) as "yyyy-mm-dd". */
export const isoDay = (d) => `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
/** "yyyy-mm-dd" as a local Date at midnight; null for anything else. */
export function parseDay(s) {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(String(s || ''));
  if (!m) return null;
  const d = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]));
  return isoDay(d) === s ? d : null;
}
/** The day `n` days after `s` (before, for a negative n). */
export function addDays(s, n) {
  const d = parseDay(s);
  d.setDate(d.getDate() + n);
  return isoDay(d);
}
/** Today, the browser's day. */
export const today = () => isoDay(new Date());
const FIRST = { monday: 1, sunday: 0, saturday: 6 };
/** The first day of the week that holds `s`, for the server's first day of the week. */
export function weekStart(s, start = state.mealPlan().week_start) {
  const d = parseDay(s);
  d.setDate(d.getDate() - ((d.getDay() - (FIRST[start] ?? 1) + 7) % 7));
  return isoDay(d);
}
/** The days from `from`, `n` of them. */
export const daysFrom = (from, n) => Array.from({ length: n }, (_, i) => addDays(from, i));

/** "Mon" */
export const dow = (s) => DAYS[parseDay(s).getDay()].slice(0, 3);
/** "14" */
export const dom = (s) => String(parseDay(s).getDate());
/** "Mon 14" */
export const dayShort = (s) => `${dow(s)} ${dom(s)}`;
/** "Thursday" */
export const dayName = (s) => DAYS[parseDay(s).getDay()];
/** "Thursday 17" */
export const dayLong = (s) => `${DAYS[parseDay(s).getDay()]} ${dom(s)}`;
/** "Sat 19 December" */
export const dayWithMonth = (s) => `${dayShort(s)} ${MONTHS[parseDay(s).getMonth()]}`;
/** "Sat 19 Dec" (the list page: a list can hold more than one week) */
export const dayShortMonth = (s) => `${dayShort(s)} ${MONTHS[parseDay(s).getMonth()].slice(0, 3)}`;
/** "Mon 14 – Sun 20 December", "Mon 28 December – Sun 3 January" */
export function rangeText(from, to) {
  const a = parseDay(from), b = parseDay(to);
  return a.getMonth() === b.getMonth() ? `${dayShort(from)} – ${dayWithMonth(to)}` : `${dayWithMonth(from)} – ${dayWithMonth(to)}`;
}

// ---- entries -----------------------------------------------------------------------------------

/** The title an entry shows: the recipe's current one while it exists, else the one it kept. */
export const entryTitle = (e) => (e.kind === 'note' ? e.note : e.title || 'A recipe');
/** Does the entry's recipe still exist (a recipe entry or leftovers whose recipe is there)? */
export const recipeExists = (e) => e.kind !== 'note' && !!e.recipe && !e.recipe_deleted;

/** "4 servings", "×1.5"; '' for a note or leftovers. */
export function amountText(e) {
  if (e.kind !== 'recipe') return '';
  if (e.servings != null && Number(e.servings) > 0) return plural(+Number(e.servings).toFixed(2), 'serving');
  return '×' + String(+Number(e.factor || 1).toFixed(2));
}

const SCALE = 'simmer-scale:';
/** What a card of the meal plan leaves for the recipe page it opens: `{ servings, factor }`, read once. */
const PLANNED = 'simmer-planned:';
/**
 * Remember the entry's amount as the recipe's scale for this tab (sessionStorage
 * `simmer-scale:<id>`, written by views/recipe-scale.js): the Scale sheet and "Add to list" start
 * from it. (The recipe page shows the recipe as written; it says what the plan asks for and
 * offers the Scale sheet at that amount.) What else is remembered there (an ingredient chosen as the anchor) stays.
 * @param {object} e a recipe entry
 */
export function rememberScale(e) {
  if (!e || !e.recipe || e.kind !== 'recipe') return;
  let prefs = {};
  try { prefs = JSON.parse(sessionStorage.getItem(SCALE + e.recipe) || '{}') || {}; } catch { /* storage unavailable */ }
  const next = e.servings != null && Number(e.servings) > 0
    ? { ...prefs, kind: 'servings', servings: Number(e.servings), factor: null }
    : { ...prefs, kind: 'factor', factor: Number(e.factor) || 1, servings: null };
  try { sessionStorage.setItem(SCALE + e.recipe, JSON.stringify(next)); } catch { /* not kept */ }
  // the recipe page says once what the plan asks for and offers the Scale sheet at that amount
  // (views/recipe.js plannedNote)
  try { sessionStorage.setItem(PLANNED + e.recipe, JSON.stringify({ servings: next.servings, factor: next.factor })); } catch { /* not kept */ }
}

/**
 * The servings or factor to start a recipe's amount at: the scale last chosen for it in this tab,
 * else the recipe's own (as "Add to list" does).
 * @param {{ id: string, servings?: number|null }} r
 * @returns {{ servings: number|null, factor: number|null }}
 */
export function startingAmount(r) {
  const base = Number(r.servings) > 0 ? Number(r.servings) : null;
  let prefs = {};
  try { prefs = JSON.parse(sessionStorage.getItem(SCALE + r.id) || '{}') || {}; } catch { /* storage unavailable */ }
  if (base) {
    if (prefs.kind === 'servings' && Number(prefs.servings) > 0) return { servings: Number(prefs.servings), factor: null };
    if (prefs.kind === 'factor' && Number(prefs.factor) > 0) return { servings: +(base * Number(prefs.factor)).toFixed(2), factor: null };
    return { servings: base, factor: null };
  }
  return { servings: null, factor: prefs.kind === 'factor' && Number(prefs.factor) > 0 ? Number(prefs.factor) : 1 };
}
