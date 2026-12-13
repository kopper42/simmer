// Settings, "Shopping lists": the switch (`shopping.enabled`), the units the lists prefer
// (`shopping.unit_hint`), docs/SHOPPING_LISTS.md section 5, the lists without a connection
// (`shopping.offline`, section 8a), and "Where lists go", the destination
// (`shopping.destination.*`, section 6; views/settings/shopping-destination.js). It is one more
// panel of the server's own settings (views/settings/server.js reads GET /api/settings and saves
// with PUT), so a value a variable gives is shown as fixed and a change applies at once, without a
// restart. The destination adds two things server.js asks a panel for: `beforeSave()` (a save
// that drops the mappings of the lists asks first) and `after` (the mapping of the lists, which
// acts at once and so stands below the form).
//
// Who may see and change the lists is in "Who may do what" (access.shopping_read and
// access.shopping_write); the AI suggestions of a list are a switch under "AI features". A
// setting of this group that the panel does not place by name is shown under "More settings"
// with the server's own description.

import { el } from '../../core/dom.js';
import { settingField, more } from '../config/controls.js';
import { destinationPart } from './shopping-destination.js';

const E = 'shopping.enabled';
const U = 'shopping.unit_hint';
const O = 'shopping.offline';
const D = 'shopping.destination.';

/**
 * @param {import('../config/panels.js').PanelCtx} ctx
 * @returns {{ el: HTMLElement, change: () => object, validate: () => boolean, summary: () => string[], beforeSave?: (change: object) => Promise<boolean>, after?: HTMLElement|null }}
 */
export function shoppingPanel(ctx) {
  const { model } = ctx;
  const keys = model.keysOf('shopping');
  const others = keys.filter((k) => k !== E && k !== U && k !== O && !k.startsWith(D));
  const hint = settingField(model, U, { hint: 'How a total is shown when the amounts on a list are added up. Off: in the units the recipes use.' });
  const offline = settingField(model, O, { hint: 'A phone keeps the page and a copy of the lists, so they can be read and ticked in a shop where this server cannot be reached. Ticks are sent when the phone is back. Needs https. A lost phone shows its copy for up to 7 days. Off: phones are told to remove what they kept.' });
  const sync = () => {
    if (hint) hint.hidden = model.get(E) !== true;
    if (offline) offline.hidden = model.get(E) !== true;
  };
  model.onChange((k) => { if (k === E) sync(); });
  sync();
  // the settings page only: the setup screen has its own tick box for the lists
  const dest = ctx.phase === 'settings' ? destinationPart(ctx, { on: () => model.get(E) === true }) : null;
  const box = el('div', { class: 'cfg-panel cfg-shopping' },
    el('p', { class: 'cfg-lead' }, 'A shopping list for the household: add the ingredients of a recipe, tick them off in the store.'),
    el('div', { class: 'cfg-fields' },
      settingField(model, E, { hint: 'Off: the lists are not offered, to anyone. Lists that exist are kept and come back when this is switched on again.' }),
      hint,
      offline),
    el('p', { class: 'cfg-note muted' }, 'Who may see and change the lists is set under "Who may do what". Suggestions from the AI for a list are switched under "AI features".'),
    dest ? dest.el : null,
    more(model, others, { summary: 'More settings' }));
  return {
    el: box,
    change: () => model.change(keys),
    validate: () => (dest ? dest.validate() : true),
    beforeSave: dest ? () => dest.beforeSave() : undefined,
    after: dest ? dest.after : null,
    summary: () => [model.get(E) === true ? 'Shopping lists are on.' : 'Shopping lists are off.'],
  };
}
