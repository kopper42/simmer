// "Start a timer": a kitchen timer of any length, not tied to a recipe step. Opened from the top
// bar's timer button (shell.js; an item of the menu under 360px, where the bar has no room) and
// from cook mode's bar. Loaded on first use (core/ui.js withModule).
//
// Nine presets start a timer with one tap. Below them, Hours, Minutes and Seconds set any time up
// to 24 hours, and an optional name labels the timer in the dock (core/timers.js; without a name
// the store labels it by its length). Under 600px it is a bottom sheet; otherwise a dialog.

import { el } from '../core/dom.js';
import * as timers from '../core/timers.js';
import { durationWords } from '../core/format.js';
import { button, input, field, dialog, sheet, announce } from '../core/ui.js';

/** The presets, in the order shown (three per row). */
const PRESETS = [[1, '1 min'], [3, '3 min'], [5, '5 min'], [10, '10 min'], [15, '15 min'], [20, '20 min'], [30, '30 min'], [45, '45 min'], [60, '1 hour']];
/** The longest timer this dialog starts. */
const MAX_SECONDS = 24 * 3600;
/** The longest name, in characters. */
const MAX_NAME = 40;

const numberInput = (name) => input({ name, type: 'number', min: '0', step: '1', inputmode: 'numeric', placeholder: '0', autocomplete: 'off' });

/**
 * Open "Start a timer". The timer starts in the shared dock and the dialog closes; the focus goes
 * back to the control that opened it.
 * @returns {ReturnType<typeof dialog>}
 */
export function openTimerDialog() {
  const phone = window.matchMedia('(max-width: 599px)').matches;
  // a focused field would open the phone's keyboard over the presets
  const touch = phone || window.matchMedia('(pointer: coarse)').matches;

  const hIn = numberInput('hours'), mIn = numberInput('minutes'), sIn = numberInput('seconds');
  const hours = field({ label: 'Hours', control: hIn });
  const minutes = field({ label: 'Minutes', control: mIn });
  const seconds = field({ label: 'Seconds', control: sIn });
  const parts = [[hours, hIn, 3600], [minutes, mIn, 60], [seconds, sIn, 1]];
  const nameIn = input({ name: 'timer-name', placeholder: 'eggs', maxlength: String(MAX_NAME), autocomplete: 'off', enterkeyhint: 'go' });
  const nameField = field({ label: 'Name', control: nameIn, optional: true });
  // an error goes when the field it is on is edited
  for (const [f, inp] of parts) inp.addEventListener('input', () => f.setError(null));

  let ctl = null;
  const go = (secs) => {
    const name = nameIn.value.trim().slice(0, MAX_NAME);
    timers.start({ seconds: secs, label: name || undefined });
    ctl.close();
    announce(`Timer started: ${durationWords(secs)}${name ? ', ' + name : ''}.`);
  };

  const presets = el('div', { class: 'timer-presets', role: 'group', 'aria-label': 'Presets' },
    PRESETS.map(([min, label]) => button({ label, onClick: () => go(min * 60) })));

  /** Add up the three fields; show what is wrong on its field and return null. */
  const read = () => {
    let total = 0, bad = null;
    for (const [f, inp, unit] of parts) {
      f.setError(null);
      const v = inp.value.trim();
      // badInput: the browser holds text it cannot read as a number ("1e"), and value is ''
      if (inp.validity.badInput || (v && !/^\d+$/.test(v))) { f.setError('Whole numbers only.'); bad = bad || inp; continue; }
      total += (v ? Number(v) : 0) * unit;
    }
    if (bad) { bad.focus(); return null; }
    if (total === 0) { minutes.setError('Enter a time.'); mIn.focus(); return null; }
    if (total > MAX_SECONDS) {
      // on the largest unit that was filled in: that is the one to lower
      const [f, inp] = parts.find(([, i]) => Number(i.value) > 0);
      f.setError('At most 24 hours.');
      inp.focus();
      return null;
    }
    return total;
  };
  const startCustom = () => { const total = read(); if (total != null) go(total); };

  const body = el('div', { class: 'timer-new-form' },
    presets,
    el('p', { class: 'timer-part' }, 'Or set your own'),
    el('div', { class: 'timer-custom' }, hours, minutes, seconds),
    nameField);
  // Enter in any field does what Start does (the fields are not in a form of their own)
  body.addEventListener('keydown', (e) => {
    if (e.key !== 'Enter' || e.isComposing || !(e.target instanceof HTMLInputElement)) return;
    e.preventDefault();
    startCustom();
  });

  const cancel = button({ label: 'Cancel', onClick: () => ctl.close() });
  const startBtn = button({ label: 'Start', icon: 'timer', variant: 'primary', onClick: startCustom });
  const opts = { title: 'Start a timer', body, actions: [cancel, startBtn], class: 'timer-new-dialog',
    initialFocus: touch ? presets.querySelector('button') : mIn };
  ctl = phone ? sheet({ ...opts, side: 'bottom' }) : dialog(opts);
  return ctl;
}
