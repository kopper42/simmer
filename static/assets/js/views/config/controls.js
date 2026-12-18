// The controls the setup screen and the settings page are made of: one field for a setting as
// the server describes it (its kind decides the control), a setting that cannot be changed
// (shown with its value and why), a choice between a few answers, and a Test button with the
// server's answer (docs/SETUP_API.md sections 4 and 6).
//
// A secret is never shown: its field starts empty and says only whether a value is saved.

import { el, setKids, uid } from '../../core/dom.js';
import { icon } from '../../core/icons.js';
import { describeError } from '../../core/api.js';
import { button, field, input, select, textarea, banner, setBusy, disclosure } from '../../core/ui.js';
import { SPECS, labelOf } from './model.js';

/**
 * A message of the server as a sentence: a capital first letter (unless it starts with the name
 * of a setting, a file or an address, which keep their spelling) and a full stop.
 * @param {string} message
 * @returns {string}
 */
export function say(message) {
  const m = String(message || '').trim();
  if (!m) return 'The server gave no reason.';
  const first = m.split(/\s/, 1)[0];
  const name = /[._/\\{}=:@]/.test(first.replace(/[:.,;]$/, ''));
  return (name ? m : m[0].toUpperCase() + m.slice(1)) + (/[.!?]$/.test(m) ? '' : '.');
}

const isList = (d) => d.kind === 'list' || d.kind === 'path_list';

/** Where a value comes from, for the settings page (the setup screen starts from nothing). */
function sourceNote(model, d) {
  if (model.phase !== 'settings' || d.secret) return null;
  const text = d.source === 'file' ? 'Saved in the config file.' : d.source === 'variable' ? `Set by the environment (${d.variable}).` : 'Not saved: the default applies.';
  return el('span', { class: 'cfg-source', dataset: { source: d.source } }, text);
}
const restartNote = (d) => (d.restart_pending === true ? el('strong', { class: 'cfg-restart' }, 'The config file holds a new value. It applies after a restart.') : null);

/** The hint under a field: the explanation, where the value comes from, a pending restart. */
function hintOf(model, d, text, ...more) {
  const parts = [text || null, ...more, sourceNote(model, d), restartNote(d)].filter(Boolean);
  return parts.length ? parts.flatMap((p, i) => (i ? [' ', p] : [p])) : null;
}

/** The value of a setting in words, for a setting that is only shown. */
export function shown(d, value, options) {
  if (d.secret) return d.set ? 'Set' : 'Not set';
  if (d.kind === 'boolean') return value === true ? 'Yes' : 'No';
  if (isList(d)) return Array.isArray(value) && value.length ? value.join(', ') : 'Not set';
  if (value == null || value === '') return 'Not set';
  const o = (options || []).find((x) => x.value === value);
  return o ? o.label : String(value);
}

/**
 * A setting that cannot be changed on this screen: its value (for a secret only "Set" or "Not
 * set") and why. A setting a variable gives says so, with the variable's name.
 */
export function fixedField(model, key, opts = {}) {
  const d = model.field(key);
  if (!d) return null;
  const spec = SPECS[key] || {};
  const id = uid('fixed');
  const why = d.fixed ? `Set by the environment (${d.variable}). It cannot be changed here.`
    : d.applies === 'locked' ? 'Chosen at setup. It cannot be changed here.'
    : 'Changed in the config file, by hand.';
  const err = el('div', { class: 'field-error', hidden: true });
  const box = el('div', { class: ['field', 'cfg-fixed', opts.class], role: 'group', 'aria-labelledby': id, tabindex: '-1', dataset: { setting: key, fixed: d.fixed ? 'true' : 'false' } },
    el('div', { class: 'label', id }, opts.label || spec.label || key),
    el('div', { class: 'cfg-fixed-value' }, shown(d, d.secret ? null : model.get(key), opts.options || spec.options)),
    el('div', { class: 'hint' }, why, restartNote(d) ? [' ', restartNote(d)] : null),
    err);
  model.register(key, {
    isConnected: () => box.isConnected,
    setError: (m) => { if (m) { setKids(err, icon('alert'), el('span', {}, m)); err.hidden = false; } else { setKids(err); err.hidden = true; } },
    focus: () => box.focus(),
  });
  return box;
}

/**
 * The field of one setting. The server's description decides the control: a tick box for
 * true/false, a list with one entry per line, a number, a secret that starts empty, a choice
 * where the setting takes one of a few words, else a line of text. A setting that cannot be
 * changed is shown as fixedField() does. Null when this server has no such setting.
 * @param {ReturnType<import('./model.js').createModel>} model
 * @param {string} key
 * @param {{ label?: string, hint?: string|Node|null, options?: Array<{value: string, label: string}>, placeholder?: string, class?: string }} [opts]
 *   `hint: null` leaves the server's description out (a line above already says it).
 */
export function settingField(model, key, opts = {}) {
  const d = model.field(key);
  if (!d) return null;
  if (!model.canEdit(key)) return fixedField(model, key, opts);
  const spec = SPECS[key] || {};
  const label = opts.label || spec.label || key;
  const help = opts.hint !== undefined ? opts.hint : d.help;
  const common = { name: key, autocomplete: 'off', autocapitalize: 'none', spellcheck: 'false' };
  let f, target;

  if (d.secret) {
    target = input({ ...common, type: 'password', autocomplete: 'new-password' });
    const toggle = button({ label: 'Show', icon: 'eye', size: 'sm', variant: 'quiet', class: 'pw-toggle', attrs: { 'aria-pressed': 'false' } });
    const paint = (on) => {
      target.type = on ? 'text' : 'password';
      toggle.setAttribute('aria-pressed', String(on));
      toggle.setAttribute('aria-label', `${on ? 'Hide' : 'Show'} ${label}`);
      toggle.querySelector(':scope > span').textContent = on ? 'Hide' : 'Show';
    };
    toggle.addEventListener('click', () => paint(target.type === 'password'));
    paint(false);
    const wrap = el('div', { class: 'pw-wrap' }, target, toggle);
    wrap.input = target;
    const saved = el('span', { class: 'cfg-secret-state' }, d.set ? 'A value is saved; it is not shown. Leave this empty to keep it.' : 'Nothing is saved yet.');
    f = field({ label, control: wrap, hint: hintOf(model, d, help, saved), class: ['cfg-field', opts.class].filter(Boolean).join(' ') });
    target.addEventListener('input', () => { f.setError(null); model.setSecret(key, target.value); });
    if (d.set) {
      const box = el('input', { type: 'checkbox', name: key + '.remove' });
      box.addEventListener('change', () => { model.removeSecret(key, box.checked); target.disabled = box.checked; if (box.checked) { target.value = ''; model.setSecret(key, ''); } });
      f.append(el('label', { class: 'check cfg-secret-remove' }, box, el('span', {}, `Remove the saved ${label.toLowerCase()}`)));
    }
  } else if (d.kind === 'boolean') {
    const id = uid('f');
    target = el('input', { type: 'checkbox', id, name: key });
    target.checked = model.get(key) === true;
    const hintId = uid('hint'), errId = uid('err');
    const hint = hintOf(model, d, help);
    const err = el('div', { class: 'field-error', id: errId, hidden: true });
    if (hint) target.setAttribute('aria-describedby', hintId);
    f = el('div', { class: ['field', 'cfg-field', 'cfg-check', opts.class] },
      el('label', { class: 'check', for: id }, target, el('span', {}, label)),
      hint ? el('div', { class: 'hint', id: hintId }, hint) : null, err);
    f.setError = (m) => {
      if (m) { setKids(err, icon('alert'), el('span', {}, m)); err.hidden = false; target.setAttribute('aria-invalid', 'true'); }
      else { setKids(err); err.hidden = true; target.removeAttribute('aria-invalid'); }
      const ids = [hint ? hintId : null, m ? errId : null].filter(Boolean).join(' ');
      if (ids) target.setAttribute('aria-describedby', ids); else target.removeAttribute('aria-describedby');
    };
    target.addEventListener('change', () => { f.setError(null); model.set(key, target.checked, target); });
    model.onChange((k, from) => { if (k === key && from !== target) target.checked = model.get(key) === true; });
  } else {
    const options = opts.options || spec.options;
    const read = () => (isList(d) ? target.value.split(d.kind === 'list' ? /[\s,]+/ : /\n+/).map((x) => x.trim()).filter(Boolean) : target.value.trim());
    const write = () => { const v = model.get(key); target.value = isList(d) ? v.join('\n') : v; };
    if (options) {
      const now = model.get(key);
      target = select({ name: key }, options.some((o) => o.value === now) ? options : [...options, { value: now, label: now || 'Not set' }], now);
    } else if (isList(d)) {
      target = textarea({ ...common, rows: '3', class: 'cfg-list', placeholder: opts.placeholder || spec.placeholder || null });
    } else if (d.kind === 'number') {
      target = input({ ...common, type: 'number', min: '0', step: '1', inputmode: 'numeric' });
    } else {
      target = input({ ...common, placeholder: opts.placeholder || spec.placeholder || null });
    }
    if (!options) write();
    f = field({ label, control: target, hint: hintOf(model, d, help, isList(d) ? 'One on each line.' : null), class: ['cfg-field', opts.class].filter(Boolean).join(' ') });
    target.addEventListener(options ? 'change' : 'input', () => { f.setError(null); model.set(key, read(), target); });
    model.onChange((k, from) => { if (k === key && from !== target) { if (options) target.value = model.get(key); else write(); } });
  }
  f.dataset.setting = key;
  f.input = target;
  model.register(key, { isConnected: () => f.isConnected, setError: (m) => f.setError(m), focus: () => { openAround(f); target.focus(); } });
  return f;
}

/** Open every folded part around an element, so that it can be seen and focused. */
export function openAround(node) {
  for (let p = node.parentElement; p; p = p.parentElement) if (p.tagName === 'DETAILS') p.open = true;
}

/**
 * The fields of several settings, folded away. Null when the server describes none of them.
 * @param {ReturnType<import('./model.js').createModel>} model
 * @param {string[]} keys
 * @param {{ summary: string, lead?: string, open?: boolean, before?: any, after?: any, fieldOpts?: Object<string, object> }} opts
 *   `before` goes above the fields (a provider picker) and `after` below them; `fieldOpts` are settingField() options by key.
 */
export function more(model, keys, opts) {
  const fields = keys.map((k) => settingField(model, k, (opts.fieldOpts || {})[k])).filter(Boolean);
  if (!fields.length) return null;
  return disclosure({ summary: opts.summary, open: !!opts.open, body: [opts.lead ? el('p', { class: 'muted' }, opts.lead) : null, opts.before || null, el('div', { class: 'cfg-fields' }, fields), opts.after || null] });
}

/**
 * A choice between a few answers: a group of radio buttons, each with a name and a sentence.
 * The element has `value()` and `setValue(v)` (which does not call onChange).
 * @param {{ legend: string, name: string, options: Array<{ value: string, label: string, text?: string }>, value: string, onChange?: (v: string) => void, class?: string }} opts
 */
export function choice(opts) {
  const radios = [];
  const box = el('fieldset', { class: ['cfg-choice', opts.class] }, el('legend', { class: 'label' }, opts.legend),
    el('div', { class: 'cfg-options' }, opts.options.map((o) => {
      const nameId = uid('opt'), textId = uid('optd');
      const radio = el('input', { type: 'radio', name: opts.name, value: o.value, 'aria-labelledby': nameId, 'aria-describedby': o.text ? textId : null });
      radio.checked = o.value === opts.value;
      radio.addEventListener('change', () => { if (radio.checked && opts.onChange) opts.onChange(o.value); });
      radios.push(radio);
      return el('label', { class: 'cfg-option' }, radio,
        el('span', { class: 'cfg-option-body' },
          el('span', { class: 'cfg-option-name', id: nameId }, o.label),
          o.text ? el('span', { class: 'cfg-option-text', id: textId }, o.text) : null));
    })));
  box.value = () => (radios.find((r) => r.checked) || {}).value;
  box.setValue = (v) => radios.forEach((r) => { r.checked = r.value === v; });
  box.focusChoice = () => (radios.find((r) => r.checked) || radios[0]).focus();
  return box;
}

/**
 * The answer of a Test call (`{ ok, summary, checks: [{ id, ok, message }], notes? }`): what was
 * checked, line by line, what was not checked (`notes`, sentences that neither pass nor fail),
 * and what to do when it failed.
 * @param {{ ok: boolean, summary: string, checks: Array<{ id: string, ok: boolean, message: string }>, notes?: string[] }} r
 * @param {any[]} [extra] more lines learnt on the way
 * @param {{ advice?: boolean }} [opts] `advice: false` leaves out what to do after a failure
 *   (in a dialog, where "the values above" are not in view)
 */
export function testResult(r, extra = [], opts = {}) {
  const checks = Array.isArray(r.checks) ? r.checks : [];
  const notes = Array.isArray(r.notes) ? r.notes.filter((n) => typeof n === 'string' && n.trim()) : [];
  const lines = el('ul', { class: 'cfg-checks' }, checks.map((c) => el('li', { class: c.ok ? 'is-ok' : 'is-failed', dataset: { check: c.id } },
    el('span', { class: 'cfg-check-mark' }, c.ok ? 'Passed: ' : 'Failed: '), say(c.message))),
    notes.map((n) => el('li', { class: 'is-note', dataset: { note: 'server' } }, say(n))),
    extra.filter(Boolean).map((x) => el('li', { class: 'is-note' }, x)));
  return banner({
    kind: r.ok ? 'ok' : 'error', title: r.ok ? 'The test passed' : 'The test failed',
    message: [lines, r.ok || opts.advice === false ? null : el('p', {}, 'Nothing was saved. Correct the values above and test again.')],
  });
}

/**
 * A Test button with the place its answer is shown. `run()` resolves to the server's answer,
 * or to null when the values could not be sent (it has then said why next to a field).
 * `onResult(answer)` may return extra lines for the result.
 * `waiting` is said while the answer is awaited; `busyLabel` replaces "Testing…" on the button;
 * `before` is shown above the button; `advice: false` leaves out "Correct the values above" (for
 * settings that are not changed on the page).
 * @param {{ label?: string, icon?: string, busyLabel?: string, waiting?: string, before?: any, class?: string, advice?: boolean, run: () => Promise<object|null>, onResult?: (r: object) => any[]|void }} opts
 */
export function testBlock(opts) {
  const out = el('div', { class: 'cfg-test-result' });
  const btn = button({ label: opts.label || 'Test', icon: opts.icon || 'check-circle', class: 'cfg-test' });
  btn.addEventListener('click', async () => {
    setKids(out, opts.waiting ? el('p', { class: 'muted cfg-test-waiting', role: 'status' }, opts.waiting) : null);
    setBusy(btn, true, opts.busyLabel || 'Testing…');
    try {
      const r = await opts.run();
      if (!btn.isConnected) return;
      if (!r) { setKids(out); return; }
      setKids(out, testResult(r, (opts.onResult && opts.onResult(r)) || [], { advice: opts.advice }));
    } catch (e) {
      if (e && e.handled) return;
      if (!btn.isConnected) return;
      // a 400 is the server saying what is missing or wrong in what was typed
      setKids(out, banner({ kind: 'error', title: 'The test could not be run', message: e && e.status === 400 ? say(e.message) : describeError(e || {}) }));
    } finally {
      setBusy(btn, false);
    }
  });
  return el('div', { class: ['cfg-test-block', opts.class] }, opts.before || null, el('div', { class: 'btn-row' }, btn), out);
}

export { labelOf };
