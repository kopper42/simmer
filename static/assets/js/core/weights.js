// Amounts by weight (the "By weight" toggle in the Ingredients heading row of the recipe
// page, views/recipe-weights.js): what the visitor chose, the request that converts a recipe, and
// the recipe with the converted amounts. The choice is a view: nothing is saved on the server. Cook
// mode (views/cook-mode.js) and the Scale sheet (views/recipe-scale.js) follow the same choice.
//
// The conversion is the scale endpoint without a target (POST /api/recipes/{id}/scale with
// `weights` and no factor: the recipe as it is, docs/API.md), so it needs no more than reading.
// A recipe says whether there is anything to convert (`weighable` of GET /api/recipes/{id}, and
// `weighable_small` when small amounts are weighed too).
//
// Kept for this browser (localStorage):
//   simmer-weights   { "on": true|false, "what": "dry"|"all", "small": true|false } (JSON):
//                    amounts by weight on every recipe page, whether liquids are weighed too, and
//                    whether amounts below a tablespoon are weighed too (`small_amounts`, grams to
//                    two significant figures); missing means off, dry, not small

import { api } from './api.js';

const KEY = 'simmer-weights';
/** What is weighed: 'dry' (liquids stay in ml) or 'all'. */
export const WHATS = ['dry', 'all'];

/** Kept in memory when localStorage is unavailable, so the choice still holds for this page. */
let memory = null;

/**
 * The visitor's choice.
 * @returns {{ on: boolean, what: 'dry'|'all', small: boolean }}
 */
export function readPref() {
  let v = memory;
  if (!v) { try { v = JSON.parse(localStorage.getItem(KEY) || 'null'); } catch { v = null; } }
  return { on: !!(v && v.on === true), what: v && WHATS.includes(v.what) ? v.what : 'dry', small: !!(v && v.small === true) };
}

/**
 * Keep the choice (the keys given; the others stay).
 * @param {{ on?: boolean, what?: 'dry'|'all', small?: boolean }} change
 * @returns {{ on: boolean, what: 'dry'|'all', small: boolean }} the choice now
 */
export function writePref(change) {
  const next = { ...readPref(), ...(change || {}) };
  const v = { on: next.on === true, what: WHATS.includes(next.what) ? next.what : 'dry', small: next.small === true };
  memory = v;
  try { localStorage.setItem(KEY, JSON.stringify(v)); memory = null; } catch { /* storage unavailable: memory holds it */ }
  return v;
}

/**
 * The `weights` value of a scale request for this recipe under the visitor's choice: 'off' when
 * the toggle is off or the recipe has nothing to convert, else 'dry' or 'all'.
 * @param {{ weighable?: boolean }|null} [r] the recipe detail; without one only the choice counts
 * @returns {'off'|'dry'|'all'}
 */
export function modeFor(r) {
  const p = readPref();
  if (!p.on || (r && !weighableFor(r, p.small))) return 'off';
  return p.what;
}

/**
 * Whether the recipe has an amount that By weight could change: `weighable`, or with small amounts
 * `weighable_small` (an older server without it: `weighable`).
 * @param {{ weighable?: boolean, weighable_small?: boolean }} r the recipe detail
 * @param {boolean} [small] small amounts too (default: the visitor's choice)
 * @returns {boolean}
 */
export function weighableFor(r, small = readPref().small) {
  if (!r) return false;
  if (small && typeof r.weighable_small === 'boolean') return r.weighable_small;
  return r.weighable === true;
}

/**
 * The weight fields of a scale request for a `weights` mode: `{}` for 'off', else `weights` and,
 * with the visitor's choice of small amounts, `small_amounts: true`.
 * @param {'off'|'dry'|'all'} mode
 * @param {boolean} [small] default: the visitor's choice
 * @returns {object}
 */
export function weightsBody(mode, small = readPref().small) {
  if (!WHATS.includes(mode)) return {};
  return { weights: mode, ...(small ? { small_amounts: true } : {}) };
}

/**
 * Convert a recipe as it is (no scaling) to weights.
 * @param {string} id the recipe's id
 * @param {{ what?: 'dry'|'all', small?: boolean, lookup?: boolean, signal?: AbortSignal }} [opts]
 *   `small`: weigh amounts below a tablespoon too (default: the visitor's choice); `lookup`: also
 *   ask the AI model about ingredients the weight table does not know (needs smart scaling and the
 *   access group ai)
 * @returns {Promise<object>} the scale response: `ingredients` (rows with `index`,
 *   `scaled_quantity`, `scaled_unit`, `weight`), `sections`, `cook`, `weights` (`converted`,
 *   `estimated`, `unknown`, `lookup_count`, `disclaimer`) and `cook_as_written` (the stored file with only the converted ingredients changed, or null)
 */
export function convert(id, { what = 'dry', small = readPref().small, lookup = false, signal } = {}) {
  const body = { mode: 'linear', ...weightsBody(WHATS.includes(what) ? what : 'dry', small), ...(lookup ? { lookup: true } : {}) };
  return api('/api/recipes/' + encodeURIComponent(id) + '/scale', { method: 'POST', body, ...(signal ? { signal } : {}) });
}

/**
 * The recipe with the amounts of a conversion: every ingredient a row changed gets the row's
 * amount and unit and the row's `weight` (what the conversion did: `estimate`, `density`,
 * `from_quantity`, `from_unit`, `reason`); the steps are the response's. The recipe given is not
 * changed. Notes of the ingredients stay the recipe's own (the replaced volume is in `weight`).
 * @param {object} r recipe detail (GET /api/recipes/{id})
 * @param {object} res the response of convert()
 * @returns {object} a recipe detail to render
 */
export function weighedRecipe(r, res) {
  const rows = new Map((res && res.ingredients || []).map((s) => [s.index, s]));
  const ingredients = (r.ingredients || []).map((i, n) => {
    const s = rows.get(i.index ?? n);
    if (!s || !s.weight) return i;
    const changed = s.weight.from_quantity != null;
    if (!changed) return { ...i, weight: s.weight };
    // the number of the old amount no longer fits the new one
    return { ...i, quantity: s.scaled_quantity, unit: s.scaled_unit, quantity_value: null, weight: s.weight };
  });
  return { ...r, ingredients, sections: res && Array.isArray(res.sections) ? res.sections : r.sections };
}

/**
 * The amount a converted ingredient replaced, for people: "2 cups", or '' when the amount did not
 * change.
 * @param {{ weight?: { from_quantity?: string|null, from_unit?: string|null } }} i an ingredient of weighedRecipe()
 * @returns {string}
 */
export function replacedAmount(i) {
  const w = i && i.weight;
  if (!w || w.from_quantity == null) return '';
  return [w.from_quantity, w.from_unit].filter(Boolean).join(' ');
}
