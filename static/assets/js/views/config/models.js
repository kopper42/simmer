// The models an AI endpoint offers, read for the settings screens (POST .../test/ai with
// `list_only`: the endpoint's list, no request to a model). The list is read when the fields
// come into view, when the address or the key was changed (on leaving the field, not at every
// letter), when a provider is picked, and when "Test" answers.
//
// Each model field gets a "Choose…" button that opens one dialog, the same for every field:
// the endpoint's models, a box to narrow them down, the model in use marked. The field itself
// stays a plain text field, because an endpoint may run a model it does not list.
//
// Where the list says what a model is for (`model_info` of the answer: text, reads pictures,
// makes pictures, speech, embeddings), the dialog shows only the models that fit the field,
// with "Show all" for the rest; a model the list says nothing about is always shown. Picking a
// model puts it in the field and closes the dialog; `opts.onPick` is then told, and the panel
// tests the model under its field (a listed name is not always one the endpoint serves).
//
// Below the model fields the reading of the list is said as a check: passed with the number of
// models, or failed with the reason.

import { el, setKids, uid } from '../../core/dom.js';
import { button, dialog, input } from '../../core/ui.js';
import { icon } from '../../core/icons.js';
import { say } from './controls.js';
import { labelOf } from './model.js';

const web = (url) => /^https?:\/\/[^/\s]+/i.test(url || '');
const byName = (a, b) => a.localeCompare(b, undefined, { sensitivity: 'base', numeric: true });
const count = (n) => `${n} ${n === 1 ? 'model' : 'models'}`;
// what a model is for, in words, from the kinds the server read in the list (src/setup/probe.rs model_kinds)
const KIND_WORDS = { text: 'text', vision: 'reads pictures', pictures: 'makes pictures', audio: 'speech', embeddings: 'embeddings' };
const kindWords = (kinds) => kinds.map((k) => KIND_WORDS[k] || k).join(', ');

/**
 * The model list of one endpoint.
 * @param {{ model: object, test: (name: string, body: object) => Promise<object> }} ctx
 * @param {{ kind: 'text'|'pictures', url: string, key: string, fields: string[], active: () => boolean,
 *   wants?: Object<string, string>, onPick?: (key: string, name: string) => void }} opts
 *   `fields` are the settings that name a model of this endpoint; `active` says whether the
 *   endpoint may be asked now (the AI features are switched on). `wants` names, per field,
 *   the kind of model that fits it (`text`, `vision`, `pictures`); `onPick` is called after a
 *   model was picked in the dialog and put in its field.
 * @returns {{ status: HTMLElement, attach: (root: HTMLElement) => void, fill: (names: string[], info?: object[]) => void }}
 */
export function modelList(ctx, opts) {
  const { model } = ctx;
  const status = el('p', { class: 'cfg-note cfg-models-status', role: 'status' });
  // what is known about the list: 'none' (never asked, or no address), 'reading', 'ready', 'failed'
  let state = 'none';
  let names = [];
  let info = new Map();  // name -> { kinds: string[], context?: number }, where the list says
  let why = '';          // the reason of 'failed'
  let asked = null;      // the address and key the list was last asked for
  let turn = 0;
  let repaint = null;    // the open dialog's redraw

  /** Whether the list is still to be asked for: an address that was not asked yet (the part has not come into view). */
  const due = () => {
    if (!opts.active() || !model.field(opts.url)) return false;
    const url = String(model.get(opts.url) || '').trim();
    return web(url) && asked !== url + '\n' + model.secret(opts.key).trim();
  };
  const show = () => {
    status.dataset.state = state;
    setKids(status,
      state === 'reading' ? 'Reading the models the endpoint offers…'
        : state === 'ready' ? [icon('check', { size: 'sm' }), el('span', {}, el('strong', {}, 'The endpoint answers: '), `it offers ${count(names.length)}. Pick one with "Choose…", or type a name.`)]
          : state === 'failed' ? [icon('alert', { size: 'sm' }), el('span', {}, el('strong', {}, 'The models could not be listed'), why ? [': ', why] : '.', ' Check the address and the key. You can still type a name.')]
            // the line keeps its room while the list is still to be read, so that what is below
            // it (a Test button) does not move under the pointer when the part comes into view
            : due() ? '\u00a0' : '');
    if (repaint) repaint();
  };
  const set = (next, list, reason, about) => {
    state = next;
    names = [...new Set((Array.isArray(list) ? list : []).filter((n) => typeof n === 'string' && n.trim()))].sort(byName);
    info = new Map((Array.isArray(about) ? about : []).filter((m) => m && typeof m.id === 'string').map((m) => [m.id, { kinds: Array.isArray(m.kinds) ? m.kinds : [], context: m.context }]));
    why = reason || '';
    show();
  };
  const fill = (list, about) => set('ready', list, '', about);
  const kindsOf = (n) => (info.get(n) || { kinds: [] }).kinds;
  /** Does the model fit a field that wants `want`? Yes when the list says nothing about it. */
  const fits = (n, want) => !want || !kindsOf(n).length || kindsOf(n).includes(want);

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
    if (r && Array.isArray(r.models) && r.models.length) fill(r.models, r.model_info);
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
    const want = (opts.wants || {})[key] || '';
    let everything = false;   // "Show all": the models that do not fit too
    const widen = button({ label: 'Show all', variant: 'quiet', class: 'cfg-model-all', onClick: () => { everything = !everything; draw(); } });
    const take = (name) => {
      model.set(key, name, list);
      model.setError(key, null);
      d.close(name);
      if (opts.onPick) opts.onPick(key, name);
    };
    const items = () => [...list.querySelectorAll('button')];
    const draw = () => {
      const url = String(model.get(opts.url) || '').trim();
      const now = model.get(key) || '';
      const q = find.value.trim().toLowerCase();
      const fitting = names.filter((n) => fits(n, want));
      const hidden = names.length - fitting.length;
      const shown = everything || !hidden ? names : fitting;
      const hits = q ? shown.filter((n) => n.toLowerCase().includes(q)) : shown;
      widen.hidden = state !== 'ready' || !hidden;
      setKids(widen.querySelector(':scope > span') || widen, everything ? 'Show only the models that fit' : `Show all (${hidden} more)`);
      setKids(from, web(url) ? ['From ', el('code', {}, url)] : 'No address is given yet. Enter the address of the endpoint first.');
      find.disabled = state !== 'ready';
      again.disabled = state === 'reading' || !web(url);
      setKids(said,
        state === 'reading' ? 'Reading the models the endpoint offers…'
          : state === 'failed' ? ['The models could not be listed', why ? [': ', why] : '.', ' You can still type a name in the field.']
            : state !== 'ready' ? ''
              : !hits.length ? 'No model has that in its name.'
                : q ? `${hits.length} of ${count(shown.length)}`
                  : shown.length < names.length ? `${count(shown.length)} that fit, of ${names.length}` : count(names.length));
      // the button is named by the model's name; what it is for and "In use" describe it
      setKids(list, state !== 'ready' ? [] : hits.map((n) => {
        const nameId = uid('mn'), kindsId = kindsOf(n).length ? uid('mk') : null, markId = n === now ? uid('mu') : null;
        return el('li', {},
          el('button', { type: 'button', class: ['cfg-model-item', n === now && 'is-current', !fits(n, want) && 'is-unfit'], 'aria-current': n === now ? 'true' : null,
            'aria-labelledby': nameId, 'aria-describedby': [kindsId, markId].filter(Boolean).join(' ') || null, onclick: () => take(n) },
          el('span', { class: 'cfg-model-text' }, el('span', { class: 'cfg-model-name', id: nameId }, n),
            kindsId ? el('span', { class: 'cfg-model-kinds muted small', id: kindsId }, kindWords(kindsOf(n))) : null),
          markId ? el('span', { class: 'cfg-model-mark', id: markId }, icon('check', { size: 'sm' }), 'In use') : null));
      }));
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
      title: label, class: 'cfg-model-dialog', body: [from, find, said, list, widen], initialFocus: find,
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
    show();
    if (typeof IntersectionObserver === 'function') new IntersectionObserver((es) => { if (es.some((e) => e.isIntersecting)) load(); }).observe(seen);
    else setTimeout(() => load(), 0);
  };

  return { status, attach, fill };
}
