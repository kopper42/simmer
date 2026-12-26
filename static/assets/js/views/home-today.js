// The Today line on Home (docs/MEAL_PLAN.md 14.10): a slim line between Home's title and its filters
// with today's recipes and leftovers from the meal plan. Each meal shows its picture, its title and
// its servings, or "Leftovers: …" with the day of the meal ("from Sunday"). A recipe opens at its
// planned servings, as a card of the plan does (meal-plan-common.js rememberScale); "Meal plan"
// opens the plan.
//
// - Shown with the setting `[meal_plan] home_today` (GET /api/me `meal_plan.home_today`), the plan on
//   and `meal_plan_read`; otherwise nothing is asked and nothing is shown.
// - On a day without a recipe or leftovers the line is absent, so Home looks as it does without it.
// - A ticked meal stays in the line, quiet, with "cooked" or "eaten". The line has no tick of its
//   own; ticking is done on the plan page. Notes and the shelf are not shown.
// - "Today" is the browser's day, as on the plan page. The line is read when Home opens, when the
//   page comes back to the front, and when the session changes (a login, a changed setting).
// - A failed read hides the line: Home never shows an error for it.
// - On a phone (css/home.css) the meals stack below the word "Today".

import { el, setKids } from '../core/dom.js';
import { api } from '../core/api.js';
import * as state from '../core/state.js';
import { link } from '../core/router.js';
import { pictureFrame } from '../core/pictures.js';
import { rangePath, today, addDays, dayName, dayWithMonth, entryTitle, recipeExists, amountText, rememberScale, isDone } from './meal-plan-common.js';

/** The line on screen; a new one stops the one before. */
let current = null;

/** Is the line offered to this visitor now? */
export const todayOffered = () => state.mealPlanOn() && state.mealPlan().home_today === true;

/** "from Sunday" (the meal within the last six days), "from today", else "from Sat 12 December". */
function fromText(mealDay, day) {
  if (!mealDay) return '';
  if (mealDay === day) return 'from today';
  for (let n = 1; n <= 6; n++) if (addDays(day, -n) === mealDay) return `from ${dayName(mealDay)}`;
  return `from ${dayWithMonth(mealDay)}`;
}

/** One meal of the line. */
function meal(e, day) {
  const done = isDone(e);
  const left = e.kind === 'leftover';
  const title = left ? `Leftovers: ${entryTitle(e)}` : entryTitle(e);
  const exists = recipeExists(e);
  const meta = [left ? fromText(e.leftover_of_day, day) : amountText(e), exists ? '' : 'recipe deleted', done ? (left ? 'eaten' : 'cooked') : '']
    .filter(Boolean).join(' · ');
  const pic = pictureFrame(exists ? e.image : null, { thumb: true, ratio: '4 / 3', alt: '', title: entryTitle(e), class: 'home-today-pic' });
  const kids = [pic, el('span', { class: 'home-today-text' },
    el('span', { class: 'home-today-title' }, title),
    meta ? el('span', { class: 'home-today-meta' }, meta) : null)];
  const body = exists
    ? el('a', { class: 'home-today-link', href: link.recipe(e.recipe), onclick: left ? null : () => rememberScale(e) }, kids)
    : el('span', { class: 'home-today-link' }, kids);
  return el('li', { class: ['home-today-meal', done && 'is-done', left && 'is-leftover'], dataset: { entryId: e.id } }, body);
}

/**
 * The line: an element to place on Home (hidden until today holds a meal) and stop(), which ends
 * its listeners. Reads at once.
 * @returns {{ el: HTMLElement, stop: () => void, refresh: () => Promise<void> }}
 */
export function todayLine() {
  current?.stop();
  const heading = el('h2', { class: 'home-today-head', id: 'home-today-head' }, 'Today');
  const list = el('ul', { class: 'home-today-meals', 'aria-labelledby': 'home-today-head' });
  const more = el('a', { class: 'home-today-plan', href: link.plan() }, 'Meal plan');
  const box = el('section', { class: 'home-today no-print', 'aria-labelledby': 'home-today-head', hidden: true }, heading, list, more);
  let ask = null;
  let stopped = false;

  async function refresh() {
    if (stopped) return;
    ask?.abort();
    if (!todayOffered()) { box.hidden = true; setKids(list); return; }
    const mine = new AbortController();
    ask = mine;
    const day = today();
    let r;
    try {
      r = await api(rangePath(day, day), { signal: mine.signal });
    } catch (e) {
      if (mine.signal.aborted || stopped) return;
      // no answer at all (offline): what is shown stays; any other error hides the line
      if (e && e.status === 0) return;
      box.hidden = true;
      setKids(list);
      return;
    }
    if (mine.signal.aborted || stopped) return;
    const meals = (r && Array.isArray(r.entries) ? r.entries : []).filter((e) => e.day === day && (e.kind === 'recipe' || e.kind === 'leftover'));
    setKids(list, meals.map((e) => meal(e, day)));
    box.hidden = meals.length === 0;
  }

  // Home was left (the line is no longer on the page): the listeners end with the first event after
  const follow = () => { if (!box.isConnected) stop(); else refresh(); };
  const onVisible = () => { if (document.visibilityState === 'visible') follow(); };
  document.addEventListener('visibilitychange', onVisible);
  const offSession = state.onSession(follow);
  const stop = () => {
    stopped = true;
    ask?.abort();
    document.removeEventListener('visibilitychange', onVisible);
    offSession?.();
    if (current === ctl) current = null;
  };
  const ctl = { el: box, stop, refresh };
  current = ctl;
  refresh();
  return ctl;
}
