// The question after a tick (docs/MEAL_PLAN.md 14.5): a meal ticked as cooked whose recipe still
// has lines to buy on a shopping list. The answer of the tick (PATCH /api/meal-plan/entries/{id}
// with `done: true`) carries `on_lists: [{ list, name, recipe, revision, open_lines }]`, filled only
// with shopping on and for a visitor who may change lists; for each list there the message has one
// line with its own **Remove from the list**, and the message has **Keep**:
//
//   "Skillet Chicken Tacos is cooked. It is still on the shopping list (5 lines to buy)."
//   "Skillet Chicken Tacos is cooked. It is still on 2 shopping lists:" + "Groceries: 5 lines to buy"
//
// Nothing is asked when `on_lists` is empty (every line bought, or not on a list) and never when a
// tick is taken off: the caller only asks after `done: true`. The question is a message (a toast
// with buttons), not a dialog, so a tick is never held up; Keep and the toast's own Dismiss change
// nothing. Remove sends the list's "Remove recipe" (DELETE …/recipes/{recipe}?expected_revision=)
// with the list's revision from the answer. When the list changed meanwhile (409) the list is read
// again and the recipe removed with the fresh revision, if it is still there; a recipe already gone
// (404) counts as removed.

import { el } from '../core/dom.js';
import { api } from '../core/api.js';
import { button, toast, announce } from '../core/ui.js';
import { plural } from '../core/format.js';
import { listPath, write } from './shopping-common.js';

/** The lists of an answer that still have lines to buy. */
const listsOf = (onLists) => (Array.isArray(onLists) ? onLists : []).filter((x) => x && x.list && x.recipe && Number(x.open_lines) > 0);

const toBuy = (n) => `${plural(Number(n), 'line')} to buy`;

/** Remove the recipe from one list; true when it is off the list. */
async function removeFrom(x) {
  const path = (rev) => listPath(x.list, '/recipes/' + encodeURIComponent(x.recipe) + '?expected_revision=' + encodeURIComponent(rev));
  try {
    await write(path(x.revision), 'DELETE');
    return true;
  } catch (e) {
    if (e.status === 404) return true;
    if (e.status !== 409) throw e;
  }
  // the list changed since the tick: once more with its revision now, if the recipe is still there
  const d = await api(listPath(x.list));
  if (!(d.recipes || []).some((r) => r.id === x.recipe)) return true;
  try {
    await write(path(d.list.revision), 'DELETE');
  } catch (e) {
    if (e.status === 404) return true;
    throw e;
  }
  return true;
}

/**
 * Ask whether to take a cooked meal off the shopping lists that still have lines of it to buy.
 * @param {string} title the meal's title
 * @param {Array<object>} onLists `on_lists` of the tick's answer
 * @param {{ onError?: (e: Error) => void }} [opts] where an error of a Remove is shown
 * @returns {{ el: HTMLElement, dismiss: () => void } | null} the message, or null when nothing is asked
 */
export function askAfterTick(title, onLists, opts = {}) {
  const lists = listsOf(onLists);
  if (!lists.length) return null;
  const one = lists.length === 1;
  const words = one
    ? `${title} is cooked. It is still on the shopping list (${toBuy(lists[0].open_lines)}).`
    : `${title} is cooked. It is still on ${lists.length} shopping lists:`;
  const rows = one ? null : el('ul', { class: 'plan-on-lists' });
  const msg = el('span', { class: 'plan-on-lists-msg' }, words, rows);
  let left = lists.length;
  let t = null;
  const done = (x, row) => {
    left -= 1;
    announce(`${title} is off ${x.name || 'the shopping list'}.`);
    if (row) row.replaceChildren(el('span', { class: 'muted' }, `${x.name}: removed`));
    if (left <= 0 && t) t.dismiss();
  };
  const removeButton = (x, row, label) => button({ label, size: 'sm', class: 'toast-action plan-on-lists-remove', attrs: one ? {} : { 'aria-label': `Remove from ${x.name}` }, onClick: async (ev) => {
    const b = ev.currentTarget;
    b.disabled = true;
    try {
      if (await removeFrom(x)) done(x, row);
    } catch (e) {
      b.disabled = false;
      if (opts.onError) opts.onError(e);
    }
  } });
  if (rows) {
    for (const x of lists) {
      const row = el('li', { dataset: { listId: x.list } });
      row.append(el('span', {}, `${x.name}: ${toBuy(x.open_lines)}`), ' ', removeButton(x, row, 'Remove from the list'));
      rows.append(row);
    }
  }
  t = toast(msg, { kind: 'info' });
  t.el.classList.add('plan-on-lists-toast');
  const keep = button({ label: 'Keep', size: 'sm', class: 'toast-action plan-on-lists-keep', onClick: () => t.dismiss() });
  const close = t.el.querySelector(':scope > button:last-child');
  if (one) t.el.insertBefore(removeButton(lists[0], null, 'Remove from the list'), close);
  t.el.insertBefore(keep, close);
  return t;
}
