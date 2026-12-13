// The models an AI endpoint offers, read for the settings screens (POST .../test/ai with
// `list_only`: the endpoint's list, no request to a model). The list is read when the fields
// come into view, when the address or the key was changed (on leaving the field, not at every
// letter), when a provider is picked, and when "Test" answers.
//
// Each model field gets a "Choose…" button that opens one dialog, the same for every field:
// the endpoint's models, a box to narrow them down, the model in use marked. The field itself
// stays a text field with the names as suggestions, because an endpoint may run a model it
// does not list.

import { el, setKids } from '../../core/dom.js';
import { button, dialog, input } from '../../core/ui.js';
import { icon } from '../../core/icons.js';
import { say } from './controls.js';
import { labelOf } from './model.js';

const web = (url) => /^https?:\/\/[^/\s]+/i.test(url || '');
const byName = (a, b) => a.localeCompare(b, undefined, { sensitivity: 'base', numeric: true });
const count = (n) => `${n} ${n === 1 ? 'model' : 'models'}`;

/**
 * The model list of one endpoint.
 * @param {{ model: object, test: (name: string, body: object) => Promise<object> }} ctx
 * @param {{ kind: 'text'|'pictures', url: string, key: string, fields: string[], active: () => boolean }} opts
 *   `fields` are the settings that name a model of this endpoint; `active` says whether the
 *   endpoint may be asked now (the AI features are switched on).
 * @returns {{ datalist: HTMLElement, status: HTMLElement, attach: (root: HTMLElement) => void, fill: (names: string[]) => void }}
 */
export function modelList(ctx, opts) {
  const { model } = ctx;
  const datalist = el('datalist', {});
  const status = el('p', { class: 'cfg-note muted cfg-models-status', role: 'status' });
  // what is known about the list: 'none' (never asked, or no address), 'reading', 'ready', 'failed'
  let state = 'none';
  let names = [];
  let why = '';          // the reason of 'failed'
  let asked = null;      // the address and key the list was last asked for
  let turn = 0;
  let repaint = null;    // the open dialog's redraw

  const show = () => {
    setKids(datalist, names.map((n) => el('option', { value: n })));
    setKids(status,
      state === 'reading' ? 'Reading the models the endpoint offers…'
        : state === 'ready' ? `The endpoint offers ${count(names.length)}. Pick one with "Choose…", or type a name.`
          : state === 'failed' ? ['The models could not be listed', why ? [': ', why] : '.', ' You can still type a name.']
            : '');
    if (repaint) repaint();
  };
  const set = (next, list, reason) => {
    state = next;
    names = [...new Set((Array.isArray(list) ? list : []).filter((n) => typeof n === 'string' && n.trim()))].sort(byName);
    why = reason || '';
    show();
  };
  const fill = (list) => set('ready', list);

  /** Ask the endpoint, unless the same address and key were asked last. */
  const load = async (again) => {
    if (!opts.active() || !model.field(opts.url)) return;
    const url = String(model.get(opts.url) || '').trim();
    const key = model.secret(opts.key).trim();
    const what = url + '\n' + key;
    if (!again && what === asked) return;
    asked = what;
    const mine = ++turn;
    if (!web(url)) { set('none'); return; }
    set('reading');
    let r;
    try {
      r = await ctx.test('ai', { base_url: url, ...(key ? { api_key: key } : {}), ...(opts.kind === 'pictures' ? { kind: 'pictures' } : {}), list_only: true });
    } catch (e) {
      // not worth a dialog of its own: the fields work without the list, and "Test" says what is wrong
      if (mine === turn) set('failed');
      return;
    }
    if (mine !== turn) return;
    if (r && Array.isArray(r.models) && r.models.length) fill(r.models);
    else set('failed', [], say(r && r.summary));
  };

  /** The dialog for one model field. */
  const choose = (key) => {
    const label = labelOf(key);
    const find = input({ type: 'search', class: 'cfg-model-find', placeholder: 'Type to narrow the list', 'aria-label': 'Find a model', autocomplete: 'off', autocapitalize: 'none', spellcheck: 'false' });
    const from = el('p', { class: 'muted small cfg-model-from' });
    const said = el('p', { class: 'cfg-model-said', role: 'status' });
    const list = el('ul', { class: 'cfg-model-list', 'aria-label': 'Models the endpoint offers' });
    const again = button({ label: 'Read the list again', variant: 'quiet', onClick: () => load(true) });
    const take = (name) => { model.set(key, name, list); model.setError(key, null); d.close(name); };
    const items = () => [...list.querySelectorAll('button')];
    const draw = () => {
      const url = String(model.get(opts.url) || '').trim();
      const now = model.get(key) || '';
      const q = find.value.trim().toLowerCase();
      const hits = q ? names.filter((n) => n.toLowerCase().includes(q)) : names;
      setKids(from, web(url) ? ['From ', el('code', {}, url)] : 'No address is given yet. Enter the address of the endpoint first.');
      find.disabled = state !== 'ready';
      again.disabled = state === 'reading' || !web(url);
      setKids(said,
        state === 'reading' ? 'Reading the models the endpoint offers…'
          : state === 'failed' ? ['The models could not be listed', why ? [': ', why] : '.', ' You can still type a name in the field.']
            : state !== 'ready' ? ''
              : !hits.length ? 'No model has that in its name.'
                : q ? `${hits.length} of ${count(names.length)}` : count(names.length));
      setKids(list, state !== 'ready' ? [] : hits.map((n) => el('li', {},
        el('button', { type: 'button', class: ['cfg-model-item', n === now && 'is-current'], 'aria-current': n === now ? 'true' : null, onclick: () => take(n) },
          el('span', { class: 'cfg-model-name' }, n), n === now ? el('span', { class: 'cfg-model-mark' }, icon('check', { size: 'sm' }), 'In use') : null))));
      list.hidden = state !== 'ready' || !hits.length;
    };
    find.addEventListener('input', draw);
    find.addEventListener('keydown', (e) => {
      if (e.key === 'ArrowDown' && items().length) { e.preventDefault(); items()[0].focus(); }
      else if (e.key === 'Enter') { e.preventDefault(); if (items().length === 1) items()[0].click(); }
    });
    list.addEventListener('keydown', (e) => {
      if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
      e.preventDefault();
      const all = items(), i = all.indexOf(document.activeElement) + (e.key === 'ArrowDown' ? 1 : -1);
      if (i < 0) find.focus(); else if (i < all.length) all[i].focus();
    });
    const d = dialog({
      title: label, class: 'cfg-model-dialog', body: [from, find, said, list], initialFocus: find,
      actions: [again, button({ label: 'Cancel', onClick: () => d.close(undefined) })],
      onClose: () => { repaint = null; },
    });
    repaint = draw;
    draw();
    // opened before the list was read (or after it failed): read it now
    if (state === 'none' || state === 'failed') load(true);
    else list.querySelector('.is-current')?.scrollIntoView({ block: 'nearest' });
    return d;
  };

  /** Put a "Choose…" button beside each model field of `root`, follow the address and the key, and read the list. */
  const attach = (root) => {
    const fieldOf = (k) => root.querySelector(`[data-setting="${k}"]`);
    for (const key of opts.fields) {
      const f = fieldOf(key);
      if (!f || !f.input || !model.canEdit(key)) continue;
      const btn = button({ label: 'Choose…', class: 'cfg-model-choose', attrs: { 'aria-label': `${labelOf(key)}: choose from the models the endpoint offers`, 'aria-haspopup': 'dialog' }, onClick: () => choose(key) });
      const row = el('div', { class: 'cfg-model-row' });
      f.input.replaceWith(row);
      row.append(f.input, btn);
    }
    for (const k of [opts.url, opts.key]) {
      const f = fieldOf(k);
      // `change`: when the field is left or Enter is pressed, so half an address is never asked
      if (f && f.input) f.input.addEventListener('change', () => load());
    }
    const urlInput = (fieldOf(opts.url) || {}).input || null;
    model.onChange((k, from) => {
      if (k === opts.url && from !== urlInput) load();          // a provider was picked
      else if (k === 'ai.enabled') load();
    });
    // The list is read when the fields come into view: not for a section of the settings that
    // is not shown, and not for the pictures while their part is folded away.
    const seen = fieldOf(opts.url) || root;
    if (typeof IntersectionObserver === 'function') new IntersectionObserver((es) => { if (es.some((e) => e.isIntersecting)) load(); }).observe(seen);
    else setTimeout(() => load(), 0);
  };

  return { datalist, status, attach, fill };
}
