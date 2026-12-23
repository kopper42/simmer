// Settings, "Meal plan": the switch (`meal_plan.enabled`) and the first day of the week
// (`meal_plan.week_start`: monday, sunday or saturday), docs/MEAL_PLAN.md section 6. It is one more
// panel of the server's own settings (views/settings/server.js reads GET /api/settings and saves
// with PUT), so a value a variable gives is shown as fixed and a change applies at once, without a
// restart.
//
// Who may see and change the plan is in "Who may do what" (access.meal_plan_read and
// access.meal_plan_write). A setting of this group that the panel does not place by name is shown
// under "More settings" with the server's own description.

import { el } from '../../core/dom.js';
import { settingField, more } from '../config/controls.js';

const E = 'meal_plan.enabled';
const W = 'meal_plan.week_start';

/**
 * @param {import('../config/panels.js').PanelCtx} ctx
 * @returns {{ el: HTMLElement, change: () => object, validate: () => boolean, summary: () => string[] }}
 */
export function mealPlanPanel(ctx) {
  const { model } = ctx;
  const keys = model.keysOf('meal_plan');
  const others = keys.filter((k) => k !== E && k !== W);
  const week = settingField(model, W, { hint: 'The day a week of the plan starts with, for everyone in the household.' });
  const sync = () => { if (week) week.hidden = model.get(E) !== true; };
  model.onChange((k) => { if (k === E) sync(); });
  sync();
  const box = el('div', { class: 'cfg-panel cfg-meal-plan' },
    el('p', { class: 'cfg-lead' }, 'A week of what the household cooks on which day: recipes, leftovers and notes.'),
    el('div', { class: 'cfg-fields' },
      settingField(model, E, { hint: 'Off: the plan is not offered, to anyone. What is planned is kept and comes back when this is switched on again.' }),
      week),
    el('p', { class: 'cfg-note muted' }, 'Who may see and change the plan is set under "Who may do what".'),
    more(model, others, { summary: 'More settings' }));
  return {
    el: box,
    change: () => model.change(keys),
    validate: () => true,
    summary: () => [model.get(E) === true ? 'The meal plan is on.' : 'The meal plan is off.'],
  };
}
