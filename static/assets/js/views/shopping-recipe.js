// "Change servings…" of a recipe on a shopping list (views/shopping-list.js opens it from the
// recipe's menu): a small sheet with a stepper, or a factor for a recipe without numeric servings.
// Every line the recipe has a share in follows, merged ones too (docs/SHOPPING_LISTS.md section
// 3.3). The list page sends the change (and asks first when sub-recipes change with it).

import { el, uid } from '../core/dom.js';
import { button, sheet, field, input, setBusy } from '../core/ui.js';

const numText = (n) => String(+Number(n).toFixed(2));

/**
 * Open the sheet.
 * @param {object} r the ListRecipe
 * @param {{ subs: object[], save: (amount: { servings: number }|{ factor: number }) => Promise<boolean>,
 *   closed: () => void }} opts `save` resolves false to keep the sheet open (the visitor said no)
 * @returns {ReturnType<typeof sheet>}
 */
export function openRescale(r, opts) {
  const bySrv = r.servings != null && Number(r.base_servings) > 0;
  let inp, f;
  if (bySrv) {
    inp = input({ name: 'servings', type: 'number', inputmode: 'decimal', min: '1', step: '1', class: 'shop-add-num', value: numText(r.servings) });
    inp.id = uid('rs');
    const step = (d) => {
      const v = Number(inp.value) > 0 ? Number(inp.value) : Number(r.servings);
      inp.value = String(Math.max(1, d > 0 ? Math.floor(v) + 1 : Math.ceil(v) - 1));
      f.setError(null);
    };
    const stepper = el('div', { class: 'shop-add-stepper' },
      button({ label: 'Fewer servings', icon: 'minus', iconOnly: true, onClick: () => step(-1), attrs: { 'aria-controls': inp.id } }),
      inp,
      button({ label: 'More servings', icon: 'plus', iconOnly: true, onClick: () => step(1), attrs: { 'aria-controls': inp.id } }));
    stepper.input = inp;
    f = field({ label: 'Servings', control: stepper, hint: `The recipe makes ${numText(r.base_servings)}. Every line it has a share in follows, merged ones too.` });
  } else {
    inp = input({ name: 'factor', type: 'number', inputmode: 'decimal', min: '0.05', max: '20', step: 'any', class: 'shop-add-num', value: numText(r.scale_factor || 1) });
    f = field({ label: 'Factor', control: inp, hint: '1 is the recipe as written. Every line it has a share in follows, merged ones too.' });
  }
  const subs = opts.subs || [];
  const note = subs.length ? el('p', { class: 'muted small' }, `${subs.map((x) => x.recipe_title).join(', ')} came with it and ${subs.length === 1 ? 'changes' : 'change'} by the same amount.`) : null;
  const saveBtn = button({ label: 'Save', variant: 'primary', onClick: () => save() });
  const form = el('form', { class: 'stack shop-rescale-form', onsubmit: (e) => { e.preventDefault(); save(); } }, f, note);
  const ctl = sheet({
    title: `Servings of “${r.recipe_title}”`,
    class: 'shop-rescale-sheet',
    side: 'bottom',
    body: form,
    initialFocus: inp,
    actions: [el('span', { class: 'grow' }), button({ label: 'Cancel', onClick: () => ctl.close() }), saveBtn],
    onClose: () => opts.closed(),
  });
  inp.select();

  async function save() {
    const v = Number(inp.value);
    if (bySrv ? !(v > 0) : !(v >= 0.05 && v <= 20)) {
      f.setError(bySrv ? 'Enter a number of servings above 0.' : 'Enter a factor from 0.05 to 20.');
      inp.focus();
      return;
    }
    if (bySrv ? v === Number(r.servings) : v === Number(r.scale_factor)) { ctl.close(); return; }
    setBusy(saveBtn, true, 'Saving…');
    const done = await opts.save(bySrv ? { servings: v } : { factor: v });
    if (!ctl.isOpen()) return;
    setBusy(saveBtn, false);
    if (done) ctl.close();
    else inp.focus();
  }
  return ctl;
}
