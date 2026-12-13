// "Create a picture with AI" (docs/IMAGES.md, "Pictures made by AI"): the parts the recipe page
// (views/recipe-picture.js) and the editor's Pictures section (views/editor-pictures.js) share:
// - genAvailable(): GET /api/me `images.generate` (true only when the server has a model) and
//   the visitor may use it (`ai.picture_gen` and `can.ai`, core/state.js);
// - requestPicture(): POST /api/images/generate with `{ recipe }` or `{ draft }`, plus the optional
//   `hint` (how the picture should look, at most HINT_MAX characters; sent only when not blank),
//   which starts a job on the server, then followPicture(): GET /api/images/generate/{job}?wait=N
//   until the job is done or failed. A poll that does not reach the server (no answer, or a 5xx
//   from a proxy) is not a failed picture: it asks again after short growing pauses, at once when
//   the page is visible again or the browser is online again, and gives up only after the server
//   was out of reach for GIVE_UP_MS in a row. Abortable: an abort sends DELETE for the job;
// - hintField(): the optional one-line hint input; promptDetails(): "Prompt that was used", collapsed;
// - waitingBox(): the calm waiting state (indeterminate bar that stands still under reduced
//   motion, "This can take a minute or two." or the learned estimate (core/eta.js), elapsed
//   time for the eye only, a quiet line while the server cannot be reached, Cancel);
// - genProblem(): a plain message with a next step for each error the endpoint gives.
// The generated picture is pending on the server like an upload: nothing is saved until the
// recipe is saved with it.

import { el, uid } from '../core/dom.js';
import { api, describeError } from '../core/api.js';
import { fmtClock } from '../core/format.js';
import { whenEta } from '../core/eta.js';
import { button, banner, announce, disclosure } from '../core/ui.js';
import * as state from '../core/state.js';

/** Why the control is disabled when the server has no image model (the contract's wording). */
export const GEN_UNAVAILABLE = 'No picture-making AI model is set up on this server';

/** The line every generated picture is shown with before it is kept. */
export const GEN_NOTE = 'Made by AI; it shows what the dish might look like, not your cooking.';

/** The error code of a picture the service refused to make because of its key (src/imagegen.rs `KEY_REFUSED_CODE`). */
export const GEN_KEY_REFUSED = 'picture_key_refused';

/** Added to an error when a picture made by AI was to replace one that is kept (genProblem's `kept`). */
export const GEN_KEPT = 'Your old picture is still here.';

// GEN_LABEL, the discreet label of a kept AI picture, lives in core/pictures.js: the recipe page
// shows it without loading this module
export { GEN_LABEL } from '../core/pictures.js';

/** Longest hint the server takes (characters; `HINT_MAX_CHARS` in src/imagegen.rs). */
export const HINT_MAX = 300;

/** True when GET /api/me says the server can make pictures. */
export const genAvailable = () => state.getSession().images.generate === true && state.aiOn('picture_gen');

/** Seconds a poll asks the server to wait for the end of the job (the contract allows 20). */
const POLL_WAIT_SECS = 10;
/** Pauses before asking again after a poll that did not reach the server (ms), growing. */
const RETRY_PAUSES_MS = [1000, 2000, 3000, 4000, 5000];
/** How long without the server before the waiting box says so (ms). */
const LOST_AFTER_MS = 3000;
/** How long without the server before the wait gives up (ms). */
const GIVE_UP_MS = 120000;
/** The shortest time between two polls that the server answered with "running" (ms). */
const MIN_POLL_MS = 1000;

/** The address of a picture job. */
const jobPath = (job) => '/api/images/generate/' + encodeURIComponent(job);

/** The error of a wait the caller gave up on (as core/api.js gives it). */
function cancelled() { const err = new Error('Cancelled.'); err.status = 0; err.aborted = true; return err; }

/**
 * Cancel a running job, or forget a finished one: DELETE, best effort, not waited for. `keepalive`
 * lets it go out while the page changes.
 * @param {string} job
 */
export function cancelPictureJob(job) {
  api(jobPath(job), { method: 'DELETE', keepalive: true }).catch(() => { /* gone already, or out of reach */ });
}

/**
 * Ask the server for a picture: start a job, then follow it (followPicture). Resolves to the
 * picture `{ path, thumb, bytes, width, height, pending, generated, model, prompt }`; rejects with
 * an error that has `status`, `code` and `message` (those of the job's `error` when it failed;
 * `gone: true` when the server no longer knows the job), or `aborted: true`. `hint` is sent
 * (trimmed) only when it is a string with something in it. An abort before the job is known
 * cancels it as soon as its id arrives.
 * @param {({ recipe: string } | { draft: { title: string, description: string, body: string, tags: string[], categories: string[] } }) & { hint?: string }} body
 * @param {AbortSignal} signal
 * @param {{ onJob?: (job: string) => void, onLost?: (lost: boolean) => void, onAnswer?: (state: object) => void }} [opts]
 *   `onJob`: the job's id once the server started it; `onLost`, `onAnswer`: as for followPicture.
 */
export async function requestPicture(body, signal, opts = {}) {
  const { hint, ...rest } = body;
  const h = typeof hint === 'string' ? hint.trim() : '';
  if (signal && signal.aborted) throw cancelled();
  // the start is not aborted with the wait: a job the server started anyway is cancelled when
  // its id arrives
  const starting = api('/api/images/generate', { method: 'POST', body: h ? { ...rest, hint: h } : rest });
  const started = await new Promise((resolve, reject) => {
    const onAbort = () => {
      starting.then((st) => { if (st && st.job) cancelPictureJob(st.job); }, () => { /* nothing started */ });
      reject(cancelled());
    };
    if (signal) signal.addEventListener('abort', onAbort, { once: true });
    starting.then((st) => { if (signal) signal.removeEventListener('abort', onAbort); resolve(st); },
      (e) => { if (signal) signal.removeEventListener('abort', onAbort); reject(e); });
  });
  if (!started || typeof started.job !== 'string') {
    const err = new Error('The server did not start making the picture.');
    err.status = 502; err.code = null;
    throw err;
  }
  if (opts.onJob) opts.onJob(started.job);
  return followPicture(started.job, signal, { ...opts, first: started });
}

/**
 * Follow a picture job until it ends: GET /api/images/generate/{job}?wait=N, again and again.
 * Resolves and rejects like requestPicture. A poll without an answer, or with a 5xx (a proxy),
 * is asked again after a short pause; `onLost(true)` once the server has been out of reach for a
 * few seconds, `onLost(false)` when a poll gets through again; after GIVE_UP_MS out of reach it
 * rejects with `status: 0`. A 404 rejects with `gone: true`. `onAnswer(state)` gets every
 * answer (`state.elapsed_secs` is the job's real age). An abort stops the polls and sends DELETE.
 * @param {string} job
 * @param {AbortSignal} signal
 * @param {{ onLost?: (lost: boolean) => void, onAnswer?: (state: object) => void, quick?: boolean, first?: object }} [opts]
 *   `quick`: the first poll does not wait (a resumed job, to show its age at once).
 */
export async function followPicture(job, signal, opts = {}) {
  let lostSince = null, fails = 0, lost = false, quick = !!opts.quick;
  // a pause between polls ends early on an abort, a visible page or the browser being online again
  let wake = null;
  const nudge = () => { if (wake) wake(); };
  const onVisible = () => { if (document.visibilityState === 'visible') nudge(); };
  const onAbort = () => { cancelPictureJob(job); nudge(); };
  if (signal && signal.aborted) { cancelPictureJob(job); throw cancelled(); }
  if (signal) signal.addEventListener('abort', onAbort, { once: true });
  document.addEventListener('visibilitychange', onVisible);
  window.addEventListener('online', nudge);
  const setLost = (on) => { if (on !== lost) { lost = on; if (opts.onLost) opts.onLost(on); } };
  const pause = (ms) => new Promise((resolve) => {
    const t = setTimeout(done, ms);
    function done() { clearTimeout(t); wake = null; resolve(); }
    wake = done;
  });
  try {
    let st = opts.first && opts.first.state !== 'running' ? opts.first : null;
    let asked = 0, waited = false;
    for (;;) {
      if (!st) {
        if (signal && signal.aborted) throw cancelled();
        asked = Date.now();
        waited = !quick;
        try {
          st = await api(jobPath(job) + (quick ? '' : '?wait=' + POLL_WAIT_SECS), { signal });
        } catch (e) {
          if (e.aborted || (signal && signal.aborted)) throw cancelled();
          if (e.status === 404) {
            const err = new Error('The server no longer knows about this picture.');
            err.status = 404; err.code = e.code || null; err.gone = true;
            throw err;
          }
          if (e.status !== 0 && !(e.status >= 500)) throw e;
          // out of reach: not a failed picture; ask again after a pause
          const now = Date.now();
          if (lostSince == null) lostSince = now;
          if (now - lostSince >= GIVE_UP_MS) {
            const err = new Error('The server could not be reached (network error).');
            err.status = 0; err.code = null;
            throw err;
          }
          if (now - lostSince >= LOST_AFTER_MS) setLost(true);
          await pause(RETRY_PAUSES_MS[Math.min(fails, RETRY_PAUSES_MS.length - 1)]);
          fails += 1;
          continue;
        }
        quick = false;
        lostSince = null; fails = 0;
        setLost(false);
        if (opts.onAnswer && st) opts.onAnswer(st);
      }
      if (st && st.state === 'done' && st.picture) return st.picture;
      if (st && st.state === 'failed') {
        const e = st.error || {};
        const err = new Error(e.message || 'The picture could not be made.');
        err.status = typeof e.status === 'number' ? e.status : 502;
        err.code = e.code || null;
        err.data = { error: e };
        err.retryAfter = null;
        throw err;
      }
      st = null;
      // a "running" that came back early (a server or proxy that does not wait) is not asked
      // again at once
      const early = MIN_POLL_MS - (Date.now() - asked);
      if (waited && early > 0) await pause(early);
    }
  } finally {
    if (signal) signal.removeEventListener('abort', onAbort);
    document.removeEventListener('visibilitychange', onVisible);
    window.removeEventListener('online', nudge);
  }
}

/**
 * The optional hint: one line, at most HINT_MAX characters, labelled for screen readers. It is
 * not part of any form's values: its input and change events stay here (an editor form does not
 * count it as an edit), and Enter calls `onEnter` instead of submitting a form.
 * @param {{ value: string, onInput: (v: string) => void, onEnter?: () => void, class?: string }} opts
 * @returns {{ el: HTMLElement, input: HTMLInputElement }}
 */
export function hintField(opts) {
  const id = uid('gen-hint');
  const input = el('input', {
    type: 'text', id, class: 'input gen-hint-input', maxlength: String(HINT_MAX), autocomplete: 'off', spellcheck: 'true',
    placeholder: 'Optional: how the picture should look, e.g. rustic table, moody light, sliced', value: opts.value || '',
  });
  input.addEventListener('input', (e) => { e.stopPropagation(); opts.onInput(input.value); });
  input.addEventListener('change', (e) => e.stopPropagation());
  input.addEventListener('keydown', (e) => {
    if (e.key !== 'Enter' || e.isComposing) return;
    e.preventDefault();
    if (opts.onEnter) opts.onEnter();
  });
  const wrap = el('div', { class: ['gen-hint', opts.class] },
    el('label', { class: 'vh', for: id }, 'How the picture should look (optional)'), input);
  return { el: wrap, input };
}

/**
 * "Prompt that was used", collapsed: the text the server sent to the picture-making model.
 * Null without a prompt.
 * @param {string|null|undefined} prompt
 * @returns {HTMLDetailsElement|null}
 */
export function promptDetails(prompt) {
  if (!prompt) return null;
  const d = disclosure({ plain: true, summary: 'Prompt that was used', body: el('p', { class: 'gen-prompt-text small' }, prompt) });
  d.classList.add('gen-prompt');
  return d;
}

/** The waiting box's line while the server cannot be reached (followPicture `onLost`). */
export const GEN_LOST = 'Connection lost. Still trying; the picture is being made on the server.';

/**
 * The waiting state: a quiet indeterminate bar, what is happening, the elapsed time (hidden from
 * screen readers so it is not read out every second) and Cancel. Call `stop()` when done.
 * The generic "This can take a minute or two." is replaced by the learned estimate of `task`
 * (default `picture_gen`, core/eta.js) when the server has one. `setLost(true)` shows GEN_LOST
 * under it (announced once), `setLost(false)` takes it away; `setElapsed(secs)` sets the clock to
 * the job's real age (a job followed again after a reload).
 * @param {{ text?: string, task?: string, onCancel: () => void, cancelLabel?: string, class?: string }} opts
 * @returns {{ el: HTMLElement, cancel: HTMLButtonElement, stop: () => void, setLost: (on: boolean) => void, setElapsed: (secs: number) => void }}
 */
export function waitingBox(opts) {
  let t0 = Date.now();
  const doing = (opts.text || 'Making a picture of the dish.') + ' This can take a minute or two.';
  announce(doing);
  const clock = el('span', { class: 'gen-clock num', 'aria-hidden': 'true' }, '0:00');
  const cancel = button({ label: 'Cancel', icon: 'close', size: 'sm', class: 'gen-cancel', attrs: opts.cancelLabel ? { 'aria-label': opts.cancelLabel } : {}, onClick: () => opts.onCancel() });
  const doingLine = el('p', { class: 'gen-doing' }, doing);
  const lostLine = el('p', { class: 'gen-lost muted small', hidden: true }, GEN_LOST);
  const box = el('div', { class: ['gen-wait', opts.class] },
    el('div', { class: 'gen-bar', role: 'progressbar', 'aria-label': 'Making the picture' }, el('span')),
    doingLine,
    lostLine,
    el('div', { class: 'gen-wait-row' },
      el('span', { class: 'gen-elapsed muted small' }, el('span', { 'aria-hidden': 'true' }, 'Elapsed '), clock),
      cancel));
  const tick = setInterval(() => {
    if (!box.isConnected && Date.now() - t0 > 2000) { clearInterval(tick); return; }
    clock.textContent = fmtClock((Date.now() - t0) / 1000);
  }, 1000);
  // the estimate replaces the generic sentence when it arrives (the box is on the page by then);
  // it is announced like the first sentence
  let stopped = false;
  whenEta(opts.task || 'picture_gen', { get isConnected() { return !stopped && box.isConnected; } }, (s) => {
    const text = `${opts.text || 'Making a picture of the dish.'} ${s}`;
    doingLine.textContent = text;
    announce(s);
  });
  const setLost = (on) => {
    if (lostLine.hidden !== on) return;
    lostLine.hidden = !on;
    if (on) announce(GEN_LOST);
  };
  const setElapsed = (secs) => {
    if (typeof secs !== 'number' || !(secs >= 0)) return;
    t0 = Date.now() - secs * 1000;
    clock.textContent = fmtClock(secs);
  };
  return { el: box, cancel, stop: () => { stopped = true; clearInterval(tick); }, setLost, setElapsed };
}

/**
 * What went wrong, in plain words, with what to do next. `retry` offers "Try again" (not for
 * 503 or a refused key, where trying again cannot help); `addHref` links to the editor to add a picture by hand;
 * `kept` adds that the picture there before is still there (a failed "Replace with AI").
 * @param {Error & { status?: number, code?: string|null }} e
 * @param {{ retry?: () => void, addHref?: string|null, addLabel?: string, onAdd?: () => void, kept?: boolean }} [opts]
 * @returns {HTMLElement}
 */
export function genProblem(e, opts = {}) {
  let title, message, canRetry = true;
  const yourself = opts.addHref || opts.onAdd ? ' You can also add a picture yourself.' : '';
  // the job was forgotten (cancelled elsewhere, kept too long, or the server restarted)
  if (e.gone) {
    title = 'The picture was lost';
    message = `The server no longer knows about this picture; it may have restarted. Try again to make a new one.${yourself}`;
  } else if (e.code === GEN_KEY_REFUSED) {
    // a 502 like the others, but trying again cannot help until the key is put right
    title = 'The picture service refused the key';
    message = `The picture-making AI did not accept its API key, or none is set. An administrator can check it in Settings, under “Pictures made by AI”.${yourself}`;
    canRetry = false;
  } else switch (e.status) {
    case 503:
      title = 'No picture-making AI here';
      message = `${GEN_UNAVAILABLE}, so a picture cannot be made now. Try again later, once it is set up.${yourself}`;
      canRetry = false;
      break;
    case 502:
      title = 'The picture could not be made';
      message = `The picture-making AI did not send back a picture (it failed or took too long). Try again in a few minutes.${yourself}`;
      break;
    case 429:
      title = 'The picture-making AI is busy';
      message = 'It is making another picture right now. Try again in a minute or two.';
      break;
    case 422:
      title = 'Too little to go on';
      message = `There is not enough in this recipe to describe the dish. Give it a title and a few ingredients, then try again.${yourself}`;
      break;
    case 0:
      title = 'The server could not be reached';
      message = 'Check the connection, then try again.';
      break;
    case 401:
      title = 'Not logged in';
      message = describeError(e);
      canRetry = false;
      break;
    default:
      title = 'The picture could not be made';
      message = describeError(e);
  }
  if (opts.kept) message = `${message} ${GEN_KEPT}`;
  const actions = [];
  if (e.status === 401) actions.push(button({ label: 'Log in', size: 'sm', href: '#/login?next=' + encodeURIComponent(location.hash || '#/') }));
  if (canRetry && opts.retry) actions.push(button({ label: 'Try again', icon: 'refresh', size: 'sm', onClick: opts.retry }));
  if (opts.addHref) actions.push(button({ label: opts.addLabel || 'Add a picture yourself', icon: 'camera', size: 'sm', variant: 'quiet', href: opts.addHref }));
  else if (opts.onAdd) actions.push(button({ label: opts.addLabel || 'Add a picture yourself', icon: 'camera', size: 'sm', variant: 'quiet', onClick: opts.onAdd }));
  const b = banner({ kind: 'error', role: 'alert', title, message, actions });
  b.classList.add('gen-problem');
  return b;
}
