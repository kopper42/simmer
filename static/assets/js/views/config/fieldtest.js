// A Test beside one field of the AI settings: the model for text, the model for pictures and
// video, the second address and the picture model each have their own, and the answer is shown
// under that field. The answer is kept with the values it was given for (`watch`): once one of
// them changes, the field says "Not tested since the change" instead, and the answer comes back
// if the values are put back as they were.
//
// The panel reads `state()` of every field test for the one line at the end of the AI section
// that says which features are ready (views/config/panels.js aiPanel).
//
// The tests of a panel run one at a time (`testQueue`): a server that holds one model at a time
// (llama-swap and the like) would otherwise load the text and the vision model in turn, each
// pushing the other out, and can get stuck doing so. A test that has to wait says whose test it
// waits for; a field picked again while its test waits replaces the waiting one. A request that
// has started is never broken off (an abandoned model load is what such a server copes with
// worst); its answer is dropped when the field was tested again meanwhile. While a test runs,
// the seconds it has taken are shown with the time limit, so that a hang shows as one.

import { el, setKids } from '../../core/dom.js';
import { describeError } from '../../core/api.js';
import { banner, button, setBusy } from '../../core/ui.js';
import { say, testResult, labelOf } from './controls.js';

/** What `testQueue().run` resolves to when a newer test of the same field took the place of a waiting one. */
export const DROPPED = Symbol('dropped');

/**
 * Tests run one after the other. `run(owner, label, task, onWait)` starts `task` when the tests
 * before it are done and resolves to its result; `onWait(label)` is called at once when it has
 * to wait, with the label of the test that runs. A test of the same `owner` that is still
 * waiting is dropped (it resolves to DROPPED).
 */
export function testQueue() {
  const waiting = [];
  let current = null;
  const next = () => {
    if (current || !waiting.length) return;
    current = waiting.shift();
    current.start().finally(() => { current = null; next(); });
  };
  return {
    run(owner, label, task, onWait) {
      const i = waiting.findIndex((e) => e.owner === owner);
      if (i >= 0) waiting.splice(i, 1)[0].drop();
      return new Promise((resolve, reject) => {
        waiting.push({
          owner, label,
          start: () => { const p = Promise.resolve().then(task); p.then(resolve, reject); return p.catch(() => {}); },
          drop: () => resolve(DROPPED),
        });
        if ((current || waiting.length > 1) && onWait) onWait((current || waiting[0]).label);
        next();
      });
    },
  };
}

/**
 * @param {ReturnType<import('./model.js').createModel>} model
 * @param {{ key: string, watch: string[], waiting?: string, queue?: ReturnType<typeof testQueue>, limit?: () => number,
 *   run: (how: { picked?: string }) => Promise<object|null>,
 *   extra?: (r: object) => any[], onState?: () => void }} opts
 *   `run` resolves to the server's answer, or to null when the values could not be sent (it has
 *   then said why next to a field). The answer may carry `switched: { from, to }`: another name
 *   was put in the field and tested. `extra` gives more lines for an answer; `onState` is
 *   called whenever `state()` may have changed.
 * @returns {{ btn: HTMLElement, out: HTMLElement, run: (how?: { picked?: string }) => Promise<void>,
 *   state: () => 'untested'|'checking'|'stale'|'ok'|'failed', values: () => string, place: (f: HTMLElement|null) => void }}
 */
export function fieldTest(model, opts) {
  const out = el('div', { class: 'cfg-field-result' });
  const btn = button({ label: 'Test', icon: 'check-circle', class: 'cfg-field-test', attrs: { 'aria-label': `Test ${labelOf(opts.key)}` } });
  let last = null;   // { values, ok, node }: the last answer and what it was given
  let busy = false;
  let turn = 0;
  const valueOf = (k) => {
    const d = model.field(k);
    if (!d) return '';
    return d.secret ? model.secret(k).trim() : String(model.get(k) ?? '').trim();
  };
  const values = () => JSON.stringify(opts.watch.map(valueOf));
  const state = () => (busy ? 'checking' : !last ? 'untested' : last.values !== values() ? 'stale' : last.ok ? 'ok' : 'failed');
  const told = () => { if (opts.onState) opts.onState(); };
  const stale = el('p', { class: 'cfg-note cfg-untested' }, 'Not tested since the change.');
  const paint = () => {
    if (busy) return;
    const s = state();
    setKids(out, s === 'stale' ? stale : s === 'ok' || s === 'failed' ? last.node : null);
  };

  let timer = null;
  const stopTimer = () => { if (timer) { clearInterval(timer); timer = null; } };
  /** "Checking …", the seconds so far (not a live region: it would be read out every second) and the limit. */
  const showChecking = (how) => {
    stopTimer();
    const limit = opts.limit ? opts.limit() : 0;
    const secs = el('span', { class: 'cfg-test-secs' }, '0 s');
    setKids(out, el('p', { class: 'muted cfg-test-waiting' },
      el('span', { role: 'status' }, how.picked ? `Checking ${how.picked}…` : 'Checking…'),
      ' ', secs, ' so far', limit > 0 ? `, the limit is ${limit} s` : '', '.',
      opts.waiting ? [' ', opts.waiting] : null));
    const t0 = Date.now();
    timer = setInterval(() => {
      if (!secs.isConnected) { stopTimer(); return; }
      setKids(secs, `${Math.floor((Date.now() - t0) / 1000)} s`);
    }, 1000);
  };

  const run = async (how = {}) => {
    const mine = ++turn;
    let sent = values();
    busy = true;
    stopTimer();
    setBusy(btn, true, 'Testing…');
    told();
    let next = undefined;
    const task = () => {
      if (mine !== turn) return DROPPED;
      sent = values();
      showChecking(how);
      return opts.run(how);
    };
    try {
      const r = opts.queue
        ? await opts.queue.run(opts.key, labelOf(opts.key), task, (ahead) => {
          if (mine === turn) setKids(out, el('p', { class: 'muted cfg-test-waiting', role: 'status' },
            ahead === labelOf(opts.key) ? 'Waiting for the test of the model picked before to finish…' : `Waiting for the test of ${ahead} to finish…`));
        })
        : await task();
      if (mine !== turn || r === DROPPED) return;
      if (r) {
        next = { values: r.switched ? values() : sent, ok: r.ok === true, node: el('div', {},
          r.switched ? el('p', { class: 'cfg-model-switched' }, `The endpoint lists ${r.switched.from}, but answers only to ${r.switched.to}, so the field now says ${r.switched.to}.`) : null,
          testResult(r, (opts.extra && opts.extra(r)) || [])) };
      }
    } catch (e) {
      if (mine !== turn) return;
      if (!(e && e.handled)) {
        // a 400 is the server saying what is missing or wrong in what was typed
        next = { values: sent, ok: false, node: banner({ kind: 'error', title: 'The test could not be run', message: e && e.status === 400 ? say(e.message) : describeError(e || {}) }) };
      }
    } finally {
      if (mine === turn) {
        stopTimer();
        busy = false;
        if (next !== undefined) last = next;
        setBusy(btn, false);
        if (next === undefined) setKids(out);
        else paint();
        told();
      }
    }
  };
  btn.addEventListener('click', () => run());
  model.onChange((k) => { if (opts.watch.includes(k)) { paint(); told(); } });

  /** Put the button beside the field's input (in the row of "Choose…" where there is one) and the answer under the field. */
  const place = (f) => {
    if (!f) return;
    const inputEl = f.input;
    if (inputEl && inputEl.parentElement && inputEl.parentElement.classList.contains('cfg-model-row')) inputEl.parentElement.append(btn);
    else if (inputEl) { const row = el('div', { class: 'cfg-model-row' }); inputEl.replaceWith(row); row.append(inputEl, btn); }
    else f.append(el('div', { class: 'btn-row' }, btn));
    f.append(out);
  };

  return { btn, out, run, state, values, place };
}
