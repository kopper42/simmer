// Settings, "Meal plan": the switch (`meal_plan.enabled`) and the first day of the week
// (`meal_plan.week_start`: monday, sunday or saturday), docs/MEAL_PLAN.md section 6. It is one more
// panel of the server's own settings (views/settings/server.js reads GET /api/settings and saves
// with PUT), so a value a variable gives is shown as fixed and a change applies at once, without a
// restart. `meal_plan.home_today` puts today's meals on Home (views/home-today.js, docs/MEAL_PLAN.md
// 14.10).
//
// Who may see and change the plan is in "Who may do what" (access.meal_plan_read and
// access.meal_plan_write). A setting of this group that the panel does not place by name is shown
// under "More settings" with the server's own description.
//
// The calendar feed (docs/MEAL_PLAN.md 14.7): its switch (`meal_plan.feed_enabled`), the past days
// it keeps (`meal_plan.feed_past_days`), and "Replace the address" (POST
// /api/meal-plan/feed/replace), shown while the saved settings have the plan and the feed on.

import { el } from '../../core/dom.js';
import { api } from '../../core/api.js';
import { button, confirmDialog, setBusy, toast } from '../../core/ui.js';
import { settingField, more } from '../config/controls.js';

const E = 'meal_plan.enabled';
const W = 'meal_plan.week_start';
const H = 'meal_plan.home_today';
const F = 'meal_plan.feed_enabled';
const P = 'meal_plan.feed_past_days';

/** "Replace the address": asks first, then makes a new token; the old address stops at once. */
function replaceButton() {
  const b = button({ label: 'Replace the address', icon: 'refresh', class: 'cfg-feed-replace' });
  b.addEventListener('click', async () => {
    const ok = await confirmDialog({
      title: 'Replace the calendar feed’s address?',
      message: 'The old address stops at once, for every calendar and every printed code. Everyone who wants the plan in their calendar must subscribe again with the new one.',
      confirmLabel: 'Replace the address',
      danger: true,
    });
    if (!ok) return;
    setBusy(b, true, 'Replacing…');
    try {
      await api('/api/meal-plan/feed/replace', { method: 'POST', body: {} });
      toast('The calendar feed has a new address. The old one no longer works.');
    } catch (e) {
      toast(`The address was not replaced: ${e.message}`, { kind: 'error' });
    } finally {
      setBusy(b, false);
    }
  });
  return b;
}

/**
 * @param {import('../config/panels.js').PanelCtx} ctx
 * @returns {{ el: HTMLElement, change: () => object, validate: () => boolean, summary: () => string[] }}
 */
export function mealPlanPanel(ctx) {
  const { model } = ctx;
  const keys = model.keysOf('meal_plan');
  const others = keys.filter((k) => k !== E && k !== W && k !== F && k !== P && k !== H);
  const week = settingField(model, W, { hint: 'The day a week of the plan starts with, for everyone in the household.' });
  const home = settingField(model, H, { hint: 'Today\'s meals from the plan in a line at the top of Home, for everyone who may see the plan.' });
  const feed = settingField(model, F, { label: 'Calendar feed', hint: 'The plan at a private address that calendar apps subscribe to, shown in the plan’s More menu. Whoever has the address can read the plan without logging in.' });
  const past = settingField(model, P, { label: 'Keep past days in the calendar feed for', hint: 'Days, 0 to 366. 0: today and later only.' });
  const replace = model.field(F) ? el('div', { class: 'cfg-feed-replace-row' },
    replaceButton(),
    el('p', { class: 'cfg-note muted' }, 'Makes a new address. The old one stops at once, for every calendar and every printed code.')) : null;
  const sync = () => {
    const on = model.get(E) === true;
    if (week) week.hidden = !on;
    if (home) home.hidden = !on;
    if (feed) feed.hidden = !on;
    if (past) past.hidden = !on || model.get(F) !== true;
    // the server replaces the address of the saved settings only
    if (replace) replace.hidden = !(on && model.initial(E) === true && model.initial(F) === true);
  };
  model.onChange((k) => { if (k === E || k === F) sync(); });
  sync();
  const box = el('div', { class: 'cfg-panel cfg-meal-plan' },
    el('p', { class: 'cfg-lead' }, 'A week of what the household cooks on which day: recipes, leftovers and notes.'),
    el('div', { class: 'cfg-fields' },
      settingField(model, E, { hint: 'Off: the plan is not offered, to anyone. What is planned is kept and comes back when this is switched on again.' }),
      week,
      home,
      feed,
      past),
    replace,
    el('p', { class: 'cfg-note muted' }, 'Who may see and change the plan is set under "Who may do what".'),
    more(model, others, { summary: 'More settings' }));
  return {
    el: box,
    change: () => model.change(keys),
    validate: () => true,
    summary: () => [model.get(E) === true ? 'The meal plan is on.' : 'The meal plan is off.'],
  };
}
