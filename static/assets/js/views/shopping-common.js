// What the shopping list pages share (views/shopping-list.js, views/shopping-item.js,
// views/shopping-staples.js): the API paths of docs/SHOPPING_API.md, the words for the reasons a
// line was kept apart, sources and sync states, grouping lines by aisle or by recipe, and who may
// change things. Nothing here touches the page.

import { api, newIdempotencyKey } from '../core/api.js';
import * as state from '../core/state.js';

/** Path of a list endpoint: `listPath('default')`, `listPath(id, '/items')`. */
export const listPath = (id, sub = '') => '/api/shopping/lists/' + encodeURIComponent(id) + sub;
/** Path of an item endpoint. */
export const itemPath = (id, sub = '') => '/api/shopping/items/' + encodeURIComponent(id) + sub;

/**
 * A write to the shopping API: JSON, with an `Idempotency-Key` (a retry by the browser after a
 * lost answer is then answered once).
 * @param {string} path
 * @param {'POST'|'PATCH'|'PUT'|'DELETE'} method
 * @param {object} [body]
 */
export function write(path, method, body) {
  return api(path, { method, body: body === undefined ? (method === 'DELETE' ? undefined : {}) : body, headers: { 'Idempotency-Key': newIdempotencyKey() } });
}

/**
 * May this visitor change the lists: the switch is on, they have `shopping_write`, and the
 * session is the server's (one restored without the server, core/offline.js, has no CSRF token)?
 */
export const canWrite = () => state.shopping().enabled && state.can('shopping_write') && !state.offlineSession();

/** Was this error a stale revision (409 `conflict`)? */
export const isConflict = (e) => e && e.status === 409;

// The reasons the engine gives for keeping amounts apart (Item `apart`, the first reason of
// src/shopping/combine.rs `ApartReason`), in plain words. An unknown reason shows nothing.
const APART = Object.freeze({
  no_density: 'kept apart: no known weight for a cup of this',
  not_weighed: 'kept apart: this is not bought by weight',
  density_unconfirmed: 'kept apart until someone confirms the weight per cup',
  needs_conversion: 'kept apart: the units cannot be added up safely',
  package: 'kept apart: a package and an amount',
});
/** The plain words for an `apart` reason, or null. */
export const apartWords = (reason) => (reason && APART[reason]) || null;

/** The type of a destination in plain words. */
export function destinationName(d) {
  const kind = { home_assistant: 'Home Assistant', caldav: 'CalDAV', webhook: 'a webhook' }[d.type] || d.type || 'another app';
  return d.remote_name ? `${d.remote_name} (${kind})` : kind;
}

/** The sync state of a destination in a few words, and its kind for the tag. */
export function syncWords(d) {
  if (d.status === 'ok') return { kind: 'ok', text: 'In sync' };
  if (d.status === 'pending') return { kind: 'pending', text: 'Waiting to sync' };
  return { kind: 'error', text: 'Sync failed' };
}

/** "Groceries" or "Groceries (default)". */
export const listLabel = (l) => (l.is_default ? `${l.name} (default)` : l.name);

/**
 * The source line of an item: the recipes it comes from, or "added by hand", "from the plan",
 * "from the linked app". Recipes are named once each, in order.
 * @param {object} item
 * @returns {string}
 */
export function sourceWords(item) {
  const parts = [];
  const seen = new Set();
  for (const s of item.sources || []) {
    let w;
    if (s.kind === 'recipe') w = s.recipe_title || 'a recipe';
    else if (s.kind === 'plan') w = 'the plan';
    else if (s.kind === 'remote') w = 'the linked app';
    else w = item.added_by ? `added by ${item.added_by}` : 'added by hand';
    if (!seen.has(w)) { seen.add(w); parts.push(w); }
  }
  return parts.join(' · ');
}

/** The ids of the recipes on the list an item comes from (`sources[].list_recipe_id`). */
export const recipeIdsOf = (item) => [...new Set((item.sources || []).filter((s) => s.kind === 'recipe' && s.list_recipe_id).map((s) => s.list_recipe_id))];

/**
 * Was this recipe on the list built from a meal on the shelf of the meal plan ("Sometime")? A
 * top-level recipe with a `plan_entry_id` and no `plan_day` (docs/MEAL_PLAN.md 14.5).
 * @param {object} r a ListDetail recipe
 */
export const fromShelf = (r) => !!r.plan_entry_id && !r.plan_day && !r.parent_id;

/**
 * The recipes of a list in the order the page shows them: the recipes that came from the meal
 * plan by their day (`plan_day`), within a day in the order they were added; then those built
 * from the plan's shelf; then the others, each in the order they were added.
 * @param {object[]} recipes ListDetail `recipes`, in the order added
 * @returns {object[]}
 */
export function byPlanDay(recipes) {
  const planned = recipes.filter((r) => r.plan_day).map((r, i) => [r, i]);
  planned.sort(([a, i], [b, j]) => (a.plan_day < b.plan_day ? -1 : a.plan_day > b.plan_day ? 1 : i - j));
  return [...planned.map(([r]) => r), ...recipes.filter(fromShelf), ...recipes.filter((r) => !r.plan_day && !fromShelf(r))];
}

/**
 * The open lines grouped as the page shows them.
 * - `aisle`: one group per aisle, in the store's order (`detail.aisles`); a line whose aisle the
 *   list does not know goes into a group of its own name at the end.
 * - `recipe`: one group per recipe on the list (lines of that recipe only; a recipe from the meal
 *   plan carries its `day`, and they come first, by day, then those of the plan's shelf with
 *   `shelf`: byPlanDay), then "From several recipes" (no day), then "Added by hand" (everything
 *   else).
 * @param {object} detail ListDetail
 * @param {'aisle'|'recipe'} by
 * @returns {Array<{ key: string, title: string, day?: string|null, shelf?: boolean, items: object[] }>}
 */
export function groupLines(detail, by) {
  const open = detail.items.filter((i) => !i.checked);
  const groups = [];
  if (by === 'recipe') {
    const byId = new Map(byPlanDay(detail.recipes).map((r) => [r.id, { key: 'r:' + r.id, title: r.recipe_title, day: r.plan_day || null, shelf: fromShelf(r), items: [] }]));
    const several = { key: 'several', title: 'From several recipes', items: [] };
    const hand = { key: 'hand', title: 'Added by hand', items: [] };
    for (const it of open) {
      const ids = recipeIdsOf(it);
      if (ids.length > 1) several.items.push(it);
      else if (ids.length === 1 && byId.has(ids[0])) byId.get(ids[0]).items.push(it);
      else if (ids.length === 1) {
        // a recipe the list no longer names: its stored title
        const title = (it.sources.find((s) => s.list_recipe_id === ids[0]) || {}).recipe_title || 'A recipe';
        const g = { key: 'r:' + ids[0], title, items: [it] };
        byId.set(ids[0], g);
      } else hand.items.push(it);
    }
    groups.push(...byId.values(), several, hand);
  } else {
    const byAisle = new Map(detail.aisles.slice().sort((a, b) => a.position - b.position).map((a) => [a.id, { key: 'a:' + a.id, title: a.name, items: [] }]));
    for (const it of open) {
      let g = byAisle.get(it.aisle_id);
      if (!g) {
        const k = 'n:' + (it.aisle || 'Other');
        g = [...byAisle.values()].find((x) => x.key === k || x.title === (it.aisle || 'Other'));
        if (!g) { g = { key: k, title: it.aisle || 'Other', items: [] }; byAisle.set(k, g); }
      }
      g.items.push(it);
    }
    groups.push(...byAisle.values());
  }
  return groups.filter((g) => g.items.length);
}

const GROUPING_KEY = 'simmer-shopping-group';
/** The grouping kept in this browser: 'aisle' (default) or 'recipe'. */
export function readGrouping() {
  try { return localStorage.getItem(GROUPING_KEY) === 'recipe' ? 'recipe' : 'aisle'; } catch { return 'aisle'; }
}
/** Keep the grouping in this browser. */
export function writeGrouping(v) {
  try { localStorage.setItem(GROUPING_KEY, v === 'recipe' ? 'recipe' : 'aisle'); } catch { /* not kept */ }
}

/** The amount part and the name part of a line as shown (`override_text` is shown whole). */
export function lineParts(item) {
  if (item.override_text) return { amount: null, name: item.override_text };
  if (item.amount_text) return { amount: item.amount_text, name: item.name };
  return { amount: null, name: item.display_text || item.name };
}
