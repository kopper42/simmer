// Timer store and the timer dock. Timers live outside any view, so they keep running while the
// user moves around the app; the dock (fixed at the bottom of the screen) shows each one with
// pause/resume, +1 minute and cancel. When a timer finishes it beeps, the dock shows "Done" and
// a live region says so. Timer chips in recipe text (core/render.js) mirror their timer's state.
// Running timers are also kept in sessionStorage, so a reload of the tab does not lose them.

import { el, setKids, vh } from './dom.js';
import { icon } from './icons.js';
import { fmtClock, durationWords } from './format.js';
import { announce } from './ui.js';

const KEY = 'simmer-timers';
const TICK_MS = 250;
/** @type {Map<string, Timer>} */
const timers = new Map();
const listeners = new Set();
let seq = 0;
let handle = null;
let dock = null;
let audio = null;

/**
 * @typedef {Object} Timer
 * @property {string} id
 * @property {string} key       identifies the timer chip it came from (one timer per key)
 * @property {string} label     e.g. "boil" or "Step 3"
 * @property {string|null} recipeId
 * @property {string|null} recipeTitle
 * @property {number} seconds   the duration it was started with (plus added minutes)
 * @property {'running'|'paused'|'done'} state
 * @property {number|null} endAt     epoch ms when running
 * @property {number} left      seconds left when paused or done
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
function ensureTicking() {
  const need = [...timers.values()].some((t) => t.state === 'running');
  if (need && !handle) handle = setInterval(tick, TICK_MS);
  if (!need && handle) { clearInterval(handle); handle = null; }
}
function tick() {
  let finished = false;
  for (const t of timers.values()) {
    if (t.state === 'running' && remaining(t) === 0) {
      t.state = 'done'; t.left = 0; t.endAt = null; finished = true;
      beep();
      announce(`Timer done: ${describe(t)}.`, { assertive: true });
    }
  }
  if (finished) notify(); else paint();
}

const describe = (t) => [t.label, t.recipeTitle].filter(Boolean).join(', ');

/** Three short beeps (Web Audio); silent where audio is unavailable. Vibrates where supported. */
export function beep() {
  try {
    audio = audio || new (window.AudioContext || window.webkitAudioContext)();
    [0, 0.35, 0.7].forEach((t) => {
      const o = audio.createOscillator(), g = audio.createGain();
      o.frequency.value = 880; g.gain.value = 0.2; o.connect(g); g.connect(audio.destination);
      o.start(audio.currentTime + t); o.stop(audio.currentTime + t + 0.2);
    });
  } catch { /* no audio */ }
  try { navigator.vibrate && navigator.vibrate([200, 120, 200]); } catch { /* no vibration */ }
}

/**
 * Start a timer. If a timer with the same `key` exists it is returned instead (a chip tapped
 * twice does not start two). The dock renders it.
 * @param {{ seconds: number, label?: string, recipeId?: string|null, recipeTitle?: string|null, key?: string }} opts
 * @returns {string} the timer id
 */
export function start(opts) {
  const key = opts.key || `t${++seq}`;
  const existing = byKey(key);
  if (existing && existing.state !== 'done') return existing.id;
  if (existing) timers.delete(existing.id);
  const seconds = Math.max(1, Math.round(Number(opts.seconds) || 0));
  const t = { id: 'timer-' + (++seq) + '-' + now().toString(36), key, label: opts.label || 'Timer', recipeId: opts.recipeId ?? null,
    recipeTitle: opts.recipeTitle ?? null, seconds, state: 'running', endAt: now() + seconds * 1000, left: seconds };
  timers.set(t.id, t);
  notify();
  return t.id;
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
 * Add one minute (a finished timer starts running again with one minute).
 * @param {string} id
 */
export function addMinute(id) {
  const t = timers.get(id);
  if (!t) return;
  t.seconds += 60;
  if (t.state === 'running') t.endAt += 60000;
  else if (t.state === 'paused') t.left += 60;
  else { t.state = 'running'; t.endAt = now() + 60000; t.left = 60; }
  notify();
}

/**
 * Remove a timer (running, paused or done).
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
 * Listen for timer changes (start, pause, resume, +1 minute, cancel, done). Not called every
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
      done ? null : actBtn(paused ? 'Resume' : 'Pause', paused ? 'play' : 'pause', () => toggle(t.id)),
      actBtn('Add 1 minute', 'plus', () => addMinute(t.id)),
      actBtn(done ? 'Dismiss' : 'Cancel', 'close', () => cancel(t.id))));
}

let lastShape = '';
function paint() {
  paintChips();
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
  // a resize fires many times a second while a window is dragged: the dock is laid out again at
  // most once per frame
  let resizeFrame = 0;
  window.addEventListener('resize', () => {
    if (resizeFrame) return;
    resizeFrame = requestAnimationFrame(() => { resizeFrame = 0; lastShape = ''; paint(); });
  });
  notify();
}

