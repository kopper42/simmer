// The sheet of one shopping list line (views/shopping-list.js opens it from the line's menu
// button): the amount and the name (a change sets the line's text by hand, docs/SHOPPING_LISTS.md
// section 4.4), a note, the aisle (which also moves the food for later lists, and says so), "I
// always have this" (a line with a food that is not a staple: the food becomes a staple and the
// line comes off the list), and Delete. Only what changed is sent, with the item's revision; a 409
// closes the sheet and the list is read again.

import { el, uid } from '../core/dom.js';
import { button, sheet, field, input, select, setBusy, errorBanner } from '../core/ui.js';

/**
 * Open the sheet.
 * @param {object} item the Item
 * `staple` (optional): `offer` says whether to offer "I always have this" (a promise: the staples
 * are read while the sheet opens), `make()` makes the food a staple; once it has, the sheet closes
 * with the outcome 'staple' and the list takes the line off. A failure is shown in the sheet.
 * @param {{ aisles: Array<{ id, name }>, save: (changes: object) => Promise<any>, remove: () => void,
 *   staple?: { name: string, offer: Promise<boolean>, make: () => Promise<any> },
 *   closed: (outcome: 'saved'|'conflict'|'deleted'|'staple'|undefined) => void }} opts
 * @returns {ReturnType<typeof sheet>}
 */
export function openItemSheet(item, opts) {
  let outcome;
  const amount = input({ name: 'amount', value: item.amount_text || '', autocomplete: 'off', inputmode: 'text' });
  const name = input({ name: 'name', value: item.name || '', autocomplete: 'off' });
  const note = input({ name: 'note', value: item.note || '', autocomplete: 'off', placeholder: 'e.g. the ripe ones' });
  const aisle = select({ name: 'aisle' }, opts.aisles.map((a) => ({ value: a.id, label: a.name })), item.aisle_id);
  const fName = field({ label: 'Name', control: name });
  const fAmount = field({ label: 'Amount', control: amount, optional: true,
    hint: item.override_text ? `Changed by hand. Calculated amount: ${item.calculated_text || 'none'}.` : 'Changing the amount or the name keeps this text even when a recipe is rescaled.' });
  const fAisle = field({ label: 'Aisle', control: aisle,
    hint: item.food_key ? `Also where “${item.food_key}” goes on later lists.` : 'Only this line moves.' });
  const msg = el('div', { class: 'shop-item-msg' });
  // "I always have this": its own quiet row above the action bar, shown once the staples are known
  const stapleRow = el('div', { class: 'shop-item-staple', hidden: true });
  const form = el('form', { class: 'stack shop-item-form', onsubmit: (e) => { e.preventDefault(); save(); } },
    fAmount, fName, field({ label: 'Note', control: note, optional: true }), fAisle, stapleRow, msg);
  const saveBtn = button({ label: 'Save', variant: 'primary', onClick: () => save() });
  const del = button({ label: 'Delete', icon: 'trash', variant: 'danger-quiet', class: 'shop-item-delete', onClick: () => { outcome = 'deleted'; ctl.close(); opts.remove(); } });
  const ctl = sheet({
    title: `Change “${item.display_text}”`,
    class: 'shop-item-sheet',
    body: form,
    initialFocus: amount,
    actions: [del, el('span', { class: 'grow' }), button({ label: 'Cancel', onClick: () => ctl.close() }), saveBtn],
    onClose: () => opts.closed(outcome),
  });

  if (opts.staple && item.food_key) {
    const hintId = uid('stp');
    const btn = button({ label: 'I always have this', icon: 'jar', variant: 'quiet', class: 'shop-item-staple-btn', attrs: { 'aria-describedby': hintId, 'data-fkey': 'staple' }, onClick: () => makeStaple(btn) });
    stapleRow.append(btn, el('p', { class: 'muted small', id: hintId }, `Makes “${opts.staple.name || item.food_key}” a staple: this line comes off the list, and later adds leave it out.`));
    opts.staple.offer.then((yes) => { if (yes && ctl.isOpen()) stapleRow.hidden = false; }, () => {});
  }

  async function makeStaple(btn) {
    setBusy(btn, true);
    msg.replaceChildren();
    try {
      await opts.staple.make();
    } catch (e) {
      setBusy(btn, false);
      msg.replaceChildren(errorBanner(e));
      btn.focus();
      return;
    }
    outcome = 'staple';
    ctl.close();
  }

  async function save() {
    const changes = {};
    const n = name.value.trim();
    if (!n) { fName.setError('A line needs a name.'); name.focus(); return; }
    if (amount.value.trim() !== (item.amount_text || '')) changes.amount = amount.value.trim();
    if (n !== (item.name || '')) changes.name = n;
    if (note.value.trim() !== (item.note || '')) changes.note = note.value.trim();
    if (aisle.value !== item.aisle_id) changes.aisle_id = aisle.value;
    if (!Object.keys(changes).length) { ctl.close(); return; }
    setBusy(saveBtn, true, 'Saving…');
    msg.replaceChildren();
    try {
      await opts.save(changes);
      outcome = 'saved';
      ctl.close();
    } catch (e) {
      if (e.conflict) { outcome = 'conflict'; ctl.close(); return; }
      setBusy(saveBtn, false);
      msg.replaceChildren(errorBanner(e));
    }
  }
  return ctl;
}
