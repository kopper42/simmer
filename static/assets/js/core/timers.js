// Timer store and the timer dock. Timers live outside any view, so they keep running while the
// user moves around the app; the dock (fixed at the bottom of the screen) shows each one with
// pause/resume, +1 minute and cancel. A timer comes from a timer chip in recipe text
// (core/render.js, one timer per chip `key`, the chip mirrors its state) or is ad hoc (started
// without a key, e.g. from the "Start a timer" dialog; any number of them, and a finished one can
// be started again from the dock).
// When a timer finishes the dock shows "Done", a live region says so once, and the alarm (three
// beeps and a vibration) sounds at once and then every 5 seconds until the timer is dismissed,
// started again or given more time, for at most a minute. The tab title shows the countdown of
// the timer that ends soonest, or "Timer done", in front of the title the view set.
// Running timers are also kept in sessionStorage, so a reload of the tab does not lose them;
// finished ones are not, so nothing alarms after a reload.

import { el, setKids, vh } from './dom.js';
import { icon } from './icons.js';
import { fmtClock, durationWords } from './format.js';
import { announce } from './ui.js';

const KEY = 'simmer-timers';
const TICK_MS = 250;
// the alarm of a finished timer repeats this often, for this long after it finished
const ALARM_EVERY_MS = 5000;
const ALARM_FOR_MS = 60000;
/** @type {Map<string, Timer>} */
const timers = new Map();
const listeners = new Set();
let seq = 0;
let handle = null;
let dock = null;
let audio = null;
// epoch ms when the alarm may sound again (one pattern for all finished timers together)
let nextAlarmAt = 0;

/**
 * @typedef {Object} Timer
 * @property {string} id
 * @property {string} key       identifies the timer chip it came from (one timer per key); an
 *                              ad-hoc timer gets a key of its own
 * @property {boolean} [adhoc]  started without a key (not from a chip); missing on timers kept by
 *                              older code, which came from chips
 * @property {string} label     e.g. "boil" or "Step 3"; without one, the length ("10 minutes")
 * @property {string|null} recipeId
 * @property {string|null} recipeTitle
 * @property {number} seconds   the duration it was started with (plus added minutes)
 * @property {number} [initial] the duration it was started with; missing on timers kept by older
 *                              code (then `seconds` stands in)
 * @property {'running'|'paused'|'done'} state
 * @property {number|null} endAt     epoch ms when running
 * @property {number} left      seconds left when paused or done
 * @property {number} [doneAt]  epoch ms when it finished (not kept in sessionStorage)
 */

const now = () => Date.now();
/**
 * Seconds left on a timer (rounded, never negative).
 * @param {Timer} t
 * @returns {number}
 */
export function remaining(t) {
  if (t.state === 'running') return Math.max(0, Math.round((t.endAt - now()) / 1000));
  return t.state === 'done' ? 0 : t.left;
}

function save() {
  try {
    sessionStorage.setItem(KEY, JSON.stringify([...timers.values()].filter((t) => t.state !== 'done')));
  } catch { /* storage unavailable */ }
}
function notify() {
  save();
  for (const fn of [...listeners]) { try { fn(list()); } catch (e) { console.error(e); } }
  paint();
  ensureTicking();
}
// A finished timer alarms for ALARM_FOR_MS after it finished, while it is still finished.
const alarming = (t) => t.state === 'done' && t.doneAt != null && now() - t.doneAt < ALARM_FOR_MS;

// The interval runs while a timer counts down or alarms, and stops afterwards.
function ensureTicking() {
  const need = [...timers.values()].some((t) => t.state === 'running' || alarming(t));
  if (need && !handle) handle = setInterval(tick, TICK_MS);
  if (!need && handle) { clearInterval(handle); handle = null; }
}
function tick() {
  let finished = false;
  for (const t of timers.values()) {
    if (t.state === 'running' && remaining(t) === 0) {
      t.state = 'done'; t.left = 0; t.endAt = null; t.doneAt = now(); finished = true;
      announce(`Timer done: ${describe(t)}.`, { assertive: true });
    }
  }
  if (finished) {
    // one pattern at once, however many timers finished in this tick
    beep();
    nextAlarmAt = now() + ALARM_EVERY_MS;
    notify();
    return;
  }
  if (now() >= nextAlarmAt && [...timers.values()].some(alarming)) {
    beep();
    nextAlarmAt = now() + ALARM_EVERY_MS;
  }
  paint();
  ensureTicking();
}

const describe = (t) => [t.label, t.recipeTitle].filter(Boolean).join(', ');

// Browsers may keep audio silent until a user gesture has started it. The controls call this in
// the tap that asks for them, so the alarm can sound later, when no tap is near.
function unlockAudio() {
  try {
    audio = audio || new (window.AudioContext || window.webkitAudioContext)();
    if (audio.state === 'suspended') Promise.resolve(audio.resume()).catch(() => {});
  } catch { /* no audio */ }
}

/**
 * The alarm pattern: three short beeps (Web Audio) and a vibration where supported. Silent where
 * audio is unavailable. Resumes a suspended audio context first.
 */
export function beep() {
  unlockAudio();
  try {
    if (audio) {
      [0, 0.35, 0.7].forEach((t) => {
        const o = audio.createOscillator(), g = audio.createGain();
        o.frequency.value = 880; g.gain.value = 0.2; o.connect(g); g.connect(audio.destination);
        o.start(audio.currentTime + t); o.stop(audio.currentTime + t + 0.2);
      });
    }
  } catch { /* no audio */ }
  vibrate();
}
function vibrate() {
  try { navigator.vibrate && navigator.vibrate([200, 120, 200]); } catch { /* no vibration */ }
}

/**
 * Start a timer. With `key` (a timer chip): if a timer with that key exists and is not done it is
 * returned instead (a chip tapped twice does not start two). Without `key` it is an ad-hoc timer
 * (`adhoc: true`): every call starts a new one. A missing or blank `label` becomes the length in
 * words ("10 minutes"). Also unlocks the alarm sound, so call it from the user's tap. The dock
 * renders it.
 * @param {{ seconds: number, label?: string, recipeId?: string|null, recipeTitle?: string|null, key?: string }} opts
 * @returns {string} the timer id
 */
export function start(opts) {
  unlockAudio();
  const adhoc = !opts.key;
  if (!adhoc) {
    const existing = byKey(opts.key);
    if (existing && existing.state !== 'done') return existing.id;
    if (existing) timers.delete(existing.id);
  }
  const seconds = Math.max(1, Math.round(Number(opts.seconds) || 0));
  // `seq` starts again at 0 after a reload while restored timers keep their ids: the time and a
  // random part keep a new id (and so an ad-hoc key) apart from theirs
  const id = 'timer-' + (++seq) + '-' + now().toString(36) + Math.random().toString(36).slice(2, 6);
  const label = (typeof opts.label === 'string' ? opts.label.trim() : '') || durationWords(seconds);
  const t = { id, key: adhoc ? 'adhoc-' + id : opts.key, adhoc, label, recipeId: opts.recipeId ?? null,
    recipeTitle: opts.recipeTitle ?? null, seconds, initial: seconds, state: 'running', endAt: now() + seconds * 1000, left: seconds };
  timers.set(t.id, t);
  notify();
  return t.id;
}

/**
 * Run a finished timer again for the length it was first started with (minutes added with
 * addMinute() are dropped). Does nothing for a timer that is not done. Unlocks the alarm sound.
 * @param {string} id
 */
export function restart(id) {
  const t = timers.get(id);
  if (!t || t.state !== 'done') return;
  unlockAudio();
  t.seconds = t.initial ?? t.seconds;
  t.state = 'running'; t.endAt = now() + t.seconds * 1000; t.left = t.seconds; delete t.doneAt;
  notify();
}

/**
 * Pause a running timer.
 * @param {string} id
 */
export function pause(id) {
  const t = timers.get(id);
  if (!t || t.state !== 'running') return;
  t.left = remaining(t); t.state = 'paused'; t.endAt = null;
  notify();
}

/**
 * Resume a paused timer.
 * @param {string} id
 */
export function resume(id) {
  const t = timers.get(id);
  if (!t || t.state !== 'paused') return;
  unlockAudio();
  t.state = 'running'; t.endAt = now() + t.left * 1000;
  notify();
}

/**
 * Pause a running timer or resume a paused one.
 * @param {string} id
 */
export function toggle(id) {
  const t = timers.get(id);
  if (t && t.state === 'running') pause(id); else resume(id);
}

/**
 * Add one minute (a finished timer starts running again with one minute, which stops its alarm).
 * Unlocks the alarm sound.
 * @param {string} id
 */
export function addMinute(id) {
  const t = timers.get(id);
  if (!t) return;
  unlockAudio();
  t.seconds += 60;
  if (t.state === 'running') t.endAt += 60000;
  else if (t.state === 'paused') t.left += 60;
  else { t.state = 'running'; t.endAt = now() + 60000; t.left = 60; delete t.doneAt; }
  notify();
}

/**
 * Remove a timer (running, paused or done; a finished one stops alarming).
 * @param {string} id
 */
export function cancel(id) {
  if (timers.delete(id)) notify();
}

/** Remove every timer. */
export function cancelAll() {
  if (!timers.size) return;
  timers.clear();
  notify();
}

/**
 * The timer started from chip `key`, if any.
 * @param {string} key
 * @returns {Timer|undefined}
 */
export function byKey(key) {
  for (const t of timers.values()) if (t.key === key) return t;
  return undefined;
}

/**
 * All timers, oldest first, with `remaining` filled in.
 * @returns {Array<Timer & { remaining: number }>}
 */
export function list() {
  return [...timers.values()].map((t) => ({ ...t, remaining: remaining(t) }));
}

/**
 * Listen for timer changes (start, pause, resume, +1 minute, start again, cancel, done). Not called every
 * tick; read remaining() when painting.
 * @param {(timers: ReturnType<typeof list>) => void} fn
 * @returns {() => void} unsubscribe
 */
export function subscribe(fn) {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

// ---- painting: the dock and the chips ---------------------------------------------------------

function chipText(chip, t) {
  const base = chip.dataset.text;
  if (!t) return base;
  if (t.state === 'done') return 'Done';
  return fmtClock(remaining(t));
}

/**
 * Bring one timer chip (from render.js timerChip) up to date with its timer: class
 * `is-running` / `is-paused` / `is-done`, the countdown or "Done" as its text, and an
 * accessible name that says what pressing it does. Called for every chip on each tick.
 * @param {HTMLButtonElement} chip
 */
export function paintChip(chip) {
  const t = byKey(chip.dataset.timerKey);
  const state = t ? t.state : 'idle';
  const cls = 'chip chip-timer' + (state === 'idle' ? '' : ' is-' + state);
  if (chip.className !== cls) chip.className = cls;
  const label = chip.querySelector('.chip-label');
  const text = chipText(chip, t);
  if (label && label.textContent !== text) label.textContent = text;
  const name = !t ? `Start timer: ${chip.dataset.text}`
    : t.state === 'done' ? `Timer done: ${chip.dataset.text}. Reset`
    : `${t.state === 'paused' ? 'Paused' : 'Running'}: ${durationWords(remaining(t))} left of ${chip.dataset.text}. ${t.state === 'paused' ? 'Resume' : 'Pause'}`;
  if (chip.getAttribute('aria-label') !== name) chip.setAttribute('aria-label', name);
}

function paintChips() {
  for (const chip of document.querySelectorAll('.chip-timer[data-timer-key]')) paintChip(chip);
}

function dockItem(t) {
  const left = remaining(t);
  const paused = t.state === 'paused', done = t.state === 'done';
  const actBtn = (label, ic, fn) => el('button', { type: 'button', class: 'btn btn-quiet btn-icon', 'aria-label': `${label}: ${t.label}`, title: label, onclick: fn }, icon(ic));
  return el('div', { class: ['timer-item', 'is-' + t.state], role: 'group', 'aria-label': `Timer ${describe(t)}`, dataset: { timerId: t.id } },
    icon(done ? 'check-circle' : 'timer'),
    el('div', { class: 'timer-info' },
      el('span', { class: 'timer-label' }, t.label),
      t.recipeTitle ? el('span', { class: 'timer-sub' }, t.recipeTitle) : null),
    // the clock for the eye, the words for a screen reader (aria-label is not read on a span)
    el('span', { class: 'timer-left' }, el('span', { class: 'timer-clock', 'aria-hidden': 'true' }, done ? 'Done' : fmtClock(left)),
      vh(done ? 'Done' : `${durationWords(left)} left${paused ? ', paused' : ''}`)),
    el('div', { class: 'timer-actions' },
      // a chip timer is started again from its chip, an ad-hoc one only from here
      done && t.adhoc ? actBtn('Start again', 'refresh', () => restart(t.id)) : null,
      done ? null : actBtn(paused ? 'Resume' : 'Pause', paused ? 'play' : 'pause', () => toggle(t.id)),
      actBtn('Add 1 minute', 'plus', () => addMinute(t.id)),
      actBtn(done ? 'Dismiss' : 'Cancel', 'close', () => cancel(t.id))));
}

// ---- the tab title ----------------------------------------------------------------------------
// Views set the title through router.setTitle() at any time, and this module sits below the
// router, so it cannot ask for the view's title. It keeps what it wrote last: a title that differs
// is the view's new one, and becomes the base the prefix goes in front of.
let baseTitle = null;
let writtenTitle = null;
function titlePrefix() {
  const all = [...timers.values()];
  if (all.some((t) => t.state === 'done')) return 'Timer done';
  const running = all.filter((t) => t.state === 'running');
  if (!running.length) return '';
  return fmtClock(Math.min(...running.map(remaining)));
}
function paintTitle() {
  const cur = document.title;
  if (baseTitle === null || cur !== writtenTitle) baseTitle = cur;
  const prefix = titlePrefix();
  const want = prefix ? `${prefix} · ${baseTitle}` : baseTitle;
  if (cur !== want) document.title = want;
  writtenTitle = want;
}

let lastShape = '';
function paint() {
  paintChips();
  paintTitle();
  if (!dock) return;
  const all = [...timers.values()];
  const shape = all.map((t) => t.id + t.state).join('|');
  const body = dock.querySelector('.timer-dock-items');
  if (shape !== lastShape) {
    // structure changed: rebuild (keeps focus on the same button where possible)
    const active = document.activeElement;
    const focusId = active && dock.contains(active) ? [active.closest('[data-timer-id]')?.dataset.timerId, active.getAttribute('title')] : null;
    setKids(body, all.map(dockItem));
    lastShape = shape;
    dock.classList.toggle('is-empty', all.length === 0);
    if (focusId) {
      const row = body.querySelector(`[data-timer-id="${focusId[0]}"]`);
      const btn = row && ([...row.querySelectorAll('button')].find((b) => b.title === focusId[1]) || row.querySelector('button'));
      if (btn) btn.focus(); else document.querySelector('#main h1')?.focus({ preventScroll: true });
    }
    const h = all.length ? dock.getBoundingClientRect().height : 0;
    document.documentElement.style.setProperty('--dock-h', Math.round(h) + 'px');
  } else {
    for (const t of all) {
      const clock = body.querySelector(`[data-timer-id="${t.id}"] .timer-clock`);
      if (clock && t.state === 'running') {
        const txt = fmtClock(remaining(t));
        if (clock.textContent !== txt) { clock.textContent = txt; clock.nextElementSibling.textContent = `${durationWords(remaining(t))} left`; }
      }
    }
  }
}

/**
 * Mount the dock into `container` (index.html's #timer-dock) and restore timers kept in this
 * tab's sessionStorage. Called once by main.js.
 * @param {HTMLElement} container
 */
export function initTimers(container) {
  dock = container;
  dock.classList.add('timer-dock', 'is-empty');
  dock.setAttribute('role', 'region');
  dock.setAttribute('aria-label', 'Timers');
  setKids(dock, el('h2', { class: 'vh' }, 'Timers'), el('div', { class: 'timer-dock-items' }));
  try {
    for (const t of JSON.parse(sessionStorage.getItem(KEY) || '[]')) {
      if (t && t.id && (t.state === 'running' || t.state === 'paused')) timers.set(t.id, t);
    }
  } catch { /* nothing kept */ }
  // a view's new title gets the prefix at once, not only on the next tick (and a finished timer
  // whose alarm is over has no tick)
  try {
    new MutationObserver(() => { if (document.title !== writtenTitle) paintTitle(); })
      .observe(document.head, { childList: true, subtree: true, characterData: true });
  } catch { /* the title is caught up on the next paint */ }
  // a resize fires many times a second while a window is dragged: the dock is laid out again at
  // most once per frame
  let resizeFrame = 0;
  window.addEventListener('resize', () => {
    if (resizeFrame) return;
    resizeFrame = requestAnimationFrame(() => { resizeFrame = 0; lastShape = ''; paint(); });
  });
  notify();
}

