// Several recipes from one draft answer (docs/DRAFTS.md): the
// chooser for a `kind: "choose"` answer, the queue of picked recipes and its drafting engine, the
// list shown by "Back to list" (with each item's status and the summary at the end), and the hook
// the editor uses for the queue bar and "Save and next" (editorQueue()).
//
// The queue's state lives in core/state.js (getDraftQueue/setDraftQueue, kept in sessionStorage
// without picture data). This module drafts its items one at a time: at most one request in
// flight, the next unfinished item drafted in the background while the user checks the current
// one in the editor, a 429 asked again after Retry-After seconds (5 without one) at most 5 times.
// Opening an item sets `current` and `mode: 'editing'` and goes to #/new/type; the editor then asks
// editorQueue() for the item (a draft to fill in, or a waiting/failed page). A single pick is not
// a queue: views/add.js drafts it and hands it to the editor like any draft.

import { el, setKids, uid } from '../core/dom.js';
import { api, describeError } from '../core/api.js';
import * as state from '../core/state.js';
import { link, navigate, reload } from '../core/router.js';
import { button, banner, announce, confirmDialog, pageHead, spinner, tag } from '../core/ui.js';

export const BUSY_RETRIES = 5;       // a 429 is asked again at most this often
export const BUSY_DEFAULT_SECS = 5;  // without a Retry-After header
const BUSY_MAX_SECS = 60;            // a longer Retry-After is cut to this
const UNFINISHED = ['ready', 'drafting', 'waiting', 'failed'];

// ---- requests and answers ----------------------------------------------------------------------

/**
 * True for the addresses the server reads as videos (YouTube, Facebook, Instagram, TikTok,
 * Vimeo, Dailymotion) (docs/DRAFTS.md,
 * "Video"). Only for the words on the screen; the server decides.
 * @param {string} url
 * @returns {boolean}
 */
export function isVideoLink(url) {
  let u;
  try { u = new URL(url); } catch { return false; }
  if (!['http:', 'https:'].includes(u.protocol) || u.port || u.username || u.password) return false;
  const host = u.hostname.toLowerCase();
  const path = u.pathname.length > 1 ? u.pathname.replace(/\/$/, '') : u.pathname;
  const one = (name) => { const all = u.searchParams.getAll(name); return all.length === 1 ? all[0] : ''; };
  const id = /^[A-Za-z0-9_-]{11}$/;
  if (host === 'youtu.be') return id.test(path.slice(1));
  if (['youtube.com', 'www.youtube.com', 'm.youtube.com', 'music.youtube.com'].includes(host)) {
    if (path === '/watch') return id.test(one('v'));
    const m = path.match(/^\/(shorts|live|embed)\/([^/]+)$/);
    return !!m && id.test(m[2]);
  }
  const code = /^[A-Za-z0-9_-]{4,32}$/;
  if (host === 'fb.watch') return code.test(path.slice(1));
  if (['facebook.com', 'www.facebook.com', 'm.facebook.com', 'web.facebook.com'].includes(host)) {
    const fbId = /^[0-9]{5,20}$/;
    if (path === '/watch') return fbId.test(one('v'));
    const share = path.match(/^\/share\/[rv]\/([^/]+)$/);
    if (share) return code.test(share[1]);
    const m = path.match(/^\/reel\/([^/]+)$/) || path.match(/^\/[^/]+\/videos\/(?:[^/]+\/)?([^/]+)$/);
    return !!m && fbId.test(m[1]);
  }
  const segs = path.split('/').slice(1);
  const tiktok = /^[A-Za-z0-9_-]{5,20}$/;
  if (host === 'vm.tiktok.com' || host === 'vt.tiktok.com') return segs.length === 1 && tiktok.test(segs[0]);
  if (['tiktok.com', 'www.tiktok.com', 'm.tiktok.com'].includes(host)) {
    const ttId = /^[0-9]{5,20}$/;
    if (segs.length !== (segs[0] === 'v' || segs[0] === 't' ? 2 : 3)) return false;
    if (segs[0] === 't') return tiktok.test(segs[1]);
    if (segs[0] === 'v') return segs[1].endsWith('.html') && ttId.test(segs[1].slice(0, -5));
    return /^@[A-Za-z0-9._]{1,24}$/.test(segs[0]) && segs[1] === 'video' && ttId.test(segs[2]);
  }
  if (host === 'instagram.com' || host === 'www.instagram.com') {
    const igCode = /^[A-Za-z0-9_-]{5,40}$/;
    if (segs.length === 2) return ['reel', 'reels', 'p', 'tv'].includes(segs[0]) && igCode.test(segs[1]);
    return segs.length === 3 && /^[A-Za-z0-9._]{1,30}$/.test(segs[0]) && ['reel', 'p'].includes(segs[1]) && igCode.test(segs[2]);
  }
  if (['vimeo.com', 'www.vimeo.com', 'player.vimeo.com'].includes(host)) {
    const vId = /^[0-9]{4,12}$/, hash = /^[0-9a-f]{8,12}$/, name = /^[A-Za-z0-9_-]{1,64}$/;
    const player = host === 'player.vimeo.com';
    const [a, b, c, d] = segs;
    let ok = false, inPath = false;
    if (segs.length === 2 && a === 'video') ok = vId.test(b);
    else if (player) return false;
    else if (segs.length === 1) ok = vId.test(a);
    else if (segs.length === 2) { ok = vId.test(a) && hash.test(b); inPath = true; }
    else if (segs.length === 3 && a === 'channels') ok = name.test(b) && vId.test(c);
    else if (segs.length === 4 && a === 'groups' && c === 'videos') ok = name.test(b) && vId.test(d);
    return ok && (inPath || !u.searchParams.has('h') || hash.test(one('h')));
  }
  const dm = /^[a-z0-9]{5,10}$/;
  if (host === 'dai.ly') return segs.length === 1 && dm.test(segs[0]);
  if (host === 'dailymotion.com' || host === 'www.dailymotion.com') {
    return segs.length === 2 && segs[0] === 'video' && dm.test(segs[1].split('_')[0]);
  }
  return false;
}

const sleep = (ms, signal) => new Promise((resolve, reject) => {
  const t = setTimeout(done, ms);
  function done() { if (signal) signal.removeEventListener('abort', stop); resolve(); }
  function stop() { clearTimeout(t); const e = new Error('Cancelled.'); e.status = 0; e.aborted = true; reject(e); }
  if (signal) { if (signal.aborted) stop(); else signal.addEventListener('abort', stop, { once: true }); }
});

/**
 * POST /api/recipes/draft. With `retryBusy`, a 429 is asked again after its Retry-After seconds
 * (BUSY_DEFAULT_SECS without one) at most BUSY_RETRIES times; the last 429 is thrown with
 * `busyGaveUp: true`. `onBusy(attempt, secs)` is told about each wait.
 * @param {object} payload
 * @param {{ signal?: AbortSignal, retryBusy?: boolean, onBusy?: (attempt: number, secs: number) => void }} [opts]
 * @returns {Promise<any>} the parsed answer
 */
export async function sendDraft(payload, { signal, retryBusy = false, onBusy } = {}) {
  for (let attempt = 0; ; attempt++) {
    try {
      return await api('/api/recipes/draft', { method: 'POST', body: payload, signal });
    } catch (e) {
      if (!retryBusy || e.status !== 429) throw e;
      if (attempt >= BUSY_RETRIES) { e.busyGaveUp = true; throw e; }
      const secs = e.retryAfter != null ? Math.min(e.retryAfter, BUSY_MAX_SECS) : BUSY_DEFAULT_SECS;
      if (onBusy) onBusy(attempt + 1, secs);
      await sleep(secs * 1000, signal);
    }
  }
}

/**
 * Check a draft answer: `{ kind: 'draft', draft, method, model, warnings }` (an answer without
 * `kind` is a draft, as from an older server) or `{ kind: 'choose', choices, method, model,
 * warnings }`. Throws a plain-language Error for anything else.
 * @param {any} res
 */
export function readAnswer(res) {
  const r = res && typeof res === 'object' ? res : {};
  const kind = r.kind == null ? 'draft' : r.kind;
  const warnings = Array.isArray(r.warnings) ? r.warnings.filter((x) => x != null && String(x).trim()).map(String) : [];
  if (kind === 'draft') {
    if (!r.draft || typeof r.draft !== 'object') throw new Error('The server sent an answer without a recipe draft.');
    return { kind, draft: r.draft, method: r.method, model: r.model ?? null, warnings };
  }
  if (kind === 'choose') {
    const choices = (Array.isArray(r.choices) ? r.choices : []).filter((c) => c && typeof c === 'object' && typeof c.title === 'string' && c.title.trim());
    if (!choices.length) throw new Error('The server said there are several recipes but did not list them.');
    return { kind, choices, method: r.method, model: r.model ?? null, warnings };
  }
  throw new Error('The server sent an answer this page does not understand.');
}

/** The message for an item that could not be drafted. */
function failure(e) {
  if (e && e.busyGaveUp) return { message: 'The AI model stayed busy. Try this one again in a minute.', status: 429, code: e.code || null };
  return { message: e && e.status != null ? describeError(e) : (e && e.message) || 'This recipe could not be drafted.', status: e ? e.status ?? null : null, code: e ? e.code || null : null };
}

// ---- words -------------------------------------------------------------------------------------

/**
 * What the material is: 'video', 'page', 'text', 'pictures' or 'picture'.
 * @param {'url'|'text'|'image'} kind
 * @param {object} payload the draft request
 */
export function sourceNoun(kind, payload) {
  if (kind === 'url') return isVideoLink(payload.url) ? 'video' : 'page';
  if (kind === 'text') return 'text';
  return payload.images && payload.images.length > 1 ? 'pictures' : 'picture';
}
/** "This video has 3 recipes" and so on. */
export function chooseHeading(noun, n) {
  const what = { video: 'This video has', page: 'This page has', text: 'This text has', pictures: 'These pictures have', picture: 'This picture has' }[noun] || 'This has';
  return `${what} ${n} recipes`;
}
/** The words the editor's notice uses for where a draft came from. */
export function sourceLabelOf(noun) {
  return { video: 'the video', page: 'the web page', text: 'the text you pasted', pictures: 'the pictures', picture: 'the picture' }[noun] || 'the source';
}
const recipes = (n) => (n === 1 ? '1 recipe' : `${n} recipes`);

/** Title, hint and "Already in your collection" of one choice. */
function choiceText(c, ids = {}) {
  const ex = c.existing && typeof c.existing === 'object' && c.existing.id ? c.existing : null;
  return {
    title: el('span', { class: 'choose-title' }, String(c.title).trim()),
    hint: c.hint ? el('span', { class: 'choose-hint', id: ids.hint || null }, String(c.hint)) : null,
    existing: ex ? el('p', { class: 'choose-existing', id: ids.existing || null },
      'Already in your collection: ', el('a', { href: link.recipe(ex.id) }, String(ex.title || 'this recipe'))) : null,
  };
}

// ---- the chooser -------------------------------------------------------------------------------

/**
 * The chooser for a `choose` answer: one checkbox row per choice (rows already in the collection
 * start unticked), Select all / Select none, "Draft N recipes" (disabled at 0) and "Draft as one
 * recipe". The count is announced politely as it changes.
 * @param {{ noun: string, choices: object[], warnings?: string[], onDraft: (picked: object[]) => void, onCombine: () => void, busy: () => boolean }} o
 * @returns {HTMLElement & { buttons: HTMLButtonElement[], focusHeading: () => void }}
 */
export function chooserView(o) {
  const hid = uid('choose-h'), countId = uid('choose-count');
  const rows = o.choices.map((c) => {
    const id = uid('choose'), hintId = uid('choose-hint'), exId = uid('choose-ex');
    const t = choiceText(c, { hint: hintId, existing: exId });
    const box = el('input', { type: 'checkbox', id, class: 'choose-box', checked: !t.existing,
      'aria-describedby': [t.hint && hintId, t.existing && exId].filter(Boolean).join(' ') || null });
    const li = el('li', { class: 'choose-row' }, box,
      el('div', { class: 'choose-text' }, el('label', { for: id, class: 'choose-label' }, t.title, t.hint), t.existing));
    return { c, box, li };
  });
  const count = el('p', { class: 'choose-count', id: countId });
  const draftBtn = button({ label: 'Draft', variant: 'primary', class: 'choose-go', attrs: { 'aria-describedby': countId } });
  const oneBtn = button({ label: 'Draft as one recipe', class: 'choose-one' });
  const picked = () => rows.filter((r) => r.box.checked).map((r) => r.c);
  draftBtn.refresh = () => {
    const n = picked().length;
    draftBtn.querySelector('span').textContent = n ? `Draft ${recipes(n)}` : 'Draft recipes';
    draftBtn.disabled = n === 0 || o.busy();
  };
  oneBtn.refresh = () => { oneBtn.disabled = o.busy(); };
  const paint = (say) => {
    const n = picked().length;
    count.textContent = `${n} of ${rows.length} chosen`;
    draftBtn.refresh();
    if (say) announce(`${n} of ${rows.length} recipes chosen.`);
  };
  const setAll = (on) => { rows.forEach((r) => { r.box.checked = on; }); paint(true); };
  for (const r of rows) r.box.addEventListener('change', () => paint(true));
  draftBtn.addEventListener('click', () => { const p = picked(); if (p.length && !o.busy()) o.onDraft(p); });
  oneBtn.addEventListener('click', () => { if (!o.busy()) o.onCombine(); });
  const heading = el('h2', { class: 'choose-heading', id: hid, tabindex: '-1' }, chooseHeading(o.noun, rows.length));
  const warnings = (o.warnings || []).length ? banner({ kind: 'warn', role: null, message: el('ul', {}, o.warnings.map((w) => el('li', {}, w))) }) : null;
  const root = el('section', { class: 'draft-chooser', 'aria-labelledby': hid },
    heading,
    el('p', { class: 'choose-lead' }, 'Tick the recipes you want. Each one opens in the editor in turn, for you to check and save.'),
    warnings,
    el('fieldset', { class: 'choose-set' },
      el('legend', { class: 'choose-legend' }, 'Recipes to draft'),
      el('div', { class: 'choose-tools' },
        button({ label: 'Select all', size: 'sm', variant: 'quiet', onClick: () => setAll(true) }),
        button({ label: 'Select none', size: 'sm', variant: 'quiet', onClick: () => setAll(false) })),
      el('ul', { class: 'choose-list' }, rows.map((r) => r.li))),
    count,
    el('div', { class: 'choose-actions' }, draftBtn, oneBtn));
  paint(false);
  root.buttons = [draftBtn, oneBtn];
  root.focusHeading = () => heading.focus({ preventScroll: false });
  return root;
}

// ---- the engine --------------------------------------------------------------------------------

/** The request running for the queue: `{ qid, index, controller }` or null (at most one). */
let running = null;

/** Cancel the running request (if it is for `qid`/`index` when given). */
function stopRunning(qid, index) {
  if (!running) return;
  if (qid != null && (running.qid !== qid || (index != null && running.index !== index))) return;
  running.controller.abort();
  running = null;
}
// a queue that ends or is replaced (discarded, finished, dropped at logout) takes its request along
state.onDraftQueue((q) => { if (running && (!q || q.id !== running.qid)) stopRunning(); });

const newId = () => Date.now().toString(36) + Math.random().toString(36).slice(2, 8);

/**
 * Start a queue with the picked choices (two or more) and draft the first at once. It opens in
 * the editor when it arrives while the list is still shown.
 * @param {{ request: object, noun: string, way: string, choices: object[], picked: object[] }} o
 */
export function startQueue(o) {
  discard();
  const req = { ...o.request };
  delete req.choices; delete req.pick; delete req.combine;
  state.setDraftQueue({
    id: newId(), request: req, noun: o.noun, sourceLabel: sourceLabelOf(o.noun), way: o.way,
    choices: o.choices, items: o.picked.map((choice) => ({ choice, status: 'waiting' })),
    current: 0, mode: null, autoOpen: true,
  });
  pump();
}

/** Go on drafting a queue restored from sessionStorage (harmless when one is running). */
export function resume() { pump(); }

/** End the queue: the running request is cancelled; saved recipes stay saved. */
export function discard() {
  stopRunning();
  if (state.getDraftQueue()) state.setDraftQueue(null);
}

/** Leave the editor's queue mode (the add view and other drafts call this). */
export function endEditing() {
  const q = state.getDraftQueue();
  if (q && q.mode) state.updateDraftQueue((x) => { x.mode = null; });
}

/** The next item to draft: the first waiting one from the current item on, then from the start. */
function nextToDraft(q) {
  const n = q.items.length;
  const from = Math.max(0, Math.min(q.current || 0, n - 1));
  for (let k = 0; k < n; k++) {
    const i = (from + k) % n;
    if (q.items[i].status === 'waiting') return i;
  }
  return -1;
}

function pump() {
  const q = state.getDraftQueue();
  if (!q) return;
  // an item marked as being drafted without a request running for it (the user was logged out
  // meanwhile, say) is asked again
  const mine = (k) => !!running && running.qid === q.id && running.index === k;
  if (q.items.some((it, k) => it.status === 'drafting' && !mine(k))) {
    state.updateDraftQueue((x) => x.items.forEach((it, k) => { if (it.status === 'drafting' && !mine(k)) it.status = 'waiting'; }));
  }
  // paused (offline or logged out): nothing is asked until the user goes on
  if (running || q.paused) return;
  const i = nextToDraft(q);
  if (i >= 0) draftItem(q, i);
}

async function draftItem(q, i) {
  const qid = q.id;
  const controller = new AbortController();
  running = { qid, index: i, controller };
  const choice = q.items[i].choice;
  state.updateDraftQueue((x) => { x.items[i].status = 'drafting'; delete x.items[i].error; });
  let answer = null, error = null;
  try {
    answer = readAnswer(await sendDraft({ ...q.request, choices: true, pick: choice }, { signal: controller.signal, retryBusy: true }));
    if (answer.kind !== 'draft') throw new Error('The server listed the recipes again instead of drafting this one.');
  } catch (e) { error = e; }
  if (running && running.controller === controller) running = null;
  const cur = state.getDraftQueue();
  if (!cur || cur.id !== qid) return;      // discarded meanwhile
  let paused = false;
  state.updateDraftQueue((x) => {
    const it = x.items[i];
    if (!it || it.status !== 'drafting') return;
    if (error && error.aborted) it.status = 'waiting';
    else if (error && (error.status === 401 || error.status === 0)) {
      // logged out or offline: every other item would fail the same way, so this one waits and
      // the queue pauses until the user goes on
      it.status = 'waiting';
      x.paused = pauseFor(error);
      paused = true;
    } else if (error) { it.status = 'failed'; it.error = failure(error); }
    else { it.status = 'ready'; it.answer = { draft: answer.draft, method: answer.method, model: answer.model, warnings: answer.warnings }; }
  });
  // a 401 forgets the session, as everywhere else (the shell then offers "Log in")
  if (paused && error.status === 401) describeError(error);
  if (!(error && error.aborted) && !paused) pump();
}

/** Why the queue paused: `{ status, message }`. */
function pauseFor(e) {
  return e.status === 401
    ? { status: 401, message: 'You are not logged in any more (your session may have expired). Log in, then continue drafting.' }
    : { status: 0, message: 'The server could not be reached. Check the connection, then continue drafting.' };
}

/** Go on after a pause: the waiting items are drafted again. */
function resumeDrafting() {
  state.updateDraftQueue((x) => { delete x.paused; });
  pump();
}

/** Ask for a failed (or skipped, never drafted) item again; also ends a pause. */
function retry(i) {
  state.updateDraftQueue((x) => { const it = x.items[i]; if (it) { it.status = it.answer ? 'ready' : 'waiting'; delete it.error; } delete x.paused; });
  pump();
}

/**
 * The paused banner ("Drafting is paused", why, Continue drafting, and Log in after a 401).
 * `refocus` puts the focus somewhere sensible when the banner goes away with it.
 */
function pausedBanner(q, refocus) {
  const p = q.paused;
  return banner({
    kind: 'warn', title: 'Drafting is paused. ', message: p.message,
    actions: [
      button({ label: 'Continue drafting', icon: 'refresh', size: 'sm', onClick: () => { resumeDrafting(); if (refocus) refocus(); } }),
      p.status === 401 ? button({ label: 'Log in', size: 'sm', href: link.login(location.hash || link.add(q.way)) }) : null,
    ].filter(Boolean),
  });
}

/**
 * Number of recipes that would be lost: drafted and not saved, and skipped ones the user had
 * already changed.
 */
export function readyUnsaved(q = state.getDraftQueue()) {
  return q ? q.items.filter((it) => it.status === 'ready' || (it.status === 'skipped' && it.edited)).length : 0;
}

/** True when no item is waiting, drafting, ready or failed. */
const finished = (q) => q.items.every((it) => !UNFINISHED.includes(it.status));

/** Show item i in the editor (a draft to check, or its waiting or failed page). */
export function openItem(i) {
  state.updateDraftQueue((x) => { x.current = i; x.mode = 'editing'; x.autoOpen = false; });
  pump();
  navigate(link.add('type'));
}

/**
 * Go on after item `from`: the next unfinished item in order (wrapping round), else the list,
 * which shows the summary.
 */
export function advance(from) {
  const q = state.getDraftQueue();
  if (!q) { navigate(link.add()); return; }
  const n = q.items.length;
  for (let k = 1; k <= n; k++) {
    const i = (from + k) % n;
    if (UNFINISHED.includes(q.items[i].status)) { openItem(i); return; }
  }
  endEditing();
  navigate(link.add(q.way));
}

/**
 * Ask before leaving the add/editor flow while drafted recipes are not saved. With `unload` (tab
 * closed or reloaded) it answers at once: a queue kept in sessionStorage loses nothing; one made
 * from pictures (memory only) makes the browser ask.
 * @param {{ unload?: boolean }} opts
 * @returns {boolean|Promise<boolean>}
 */
export function confirmLeave({ unload } = {}) {
  const q = state.getDraftQueue();
  const n = readyUnsaved(q);
  const memoryOnly = q && q.request && q.request.source === 'image';
  if (unload) return !n || !memoryOnly;
  if (/^#\/new(\/|$|\?)/.test(location.hash || '')) return true;
  if (!n) { endEditing(); return true; }
  return confirmDialog({
    title: 'Leave the drafted recipes?',
    message: `${n === 1 ? 'One drafted recipe is' : `${n} drafted recipes are`} not saved yet. They are kept until you ${memoryOnly ? 'reload or close this tab' : 'close this tab'}: “Add a recipe” leads back to the list.`,
    confirmLabel: 'Leave', cancelLabel: 'Stay',
  }).then((ok) => { if (ok) endEditing(); return ok; });
}

// ---- the list ("Back to list") and the summary -------------------------------------------------

const STATUS_WORDS = { waiting: 'Waiting', drafting: 'Drafting…', ready: 'Ready to check', failed: 'Could not be drafted', saved: 'Saved', skipped: 'Skipped' };

/**
 * The queue as a list, in the panel of the way it came from: each picked recipe with its status
 * and what can be done with it (Open, Retry, View, Draft it after all), the choices not picked
 * (Add to the list), Continue and "Discard the remaining recipes". Once every item is saved or
 * skipped it shows the summary instead and ends the queue. Follows the queue as it changes.
 * @param {{ onEnd: () => void }} o called when the queue was discarded or finished and the user wants the form back
 * @returns {HTMLElement}
 */
export function queueView(o) {
  const root = el('div', { class: 'queue-view' });
  const hid = uid('queue-h');
  const progress = el('p', { class: 'queue-progress', role: 'status' });
  let rowsEl = null, restEl = null, actionsEl = null, pauseEl = null, lastKey = null;

  function render() {
    const q = state.getDraftQueue();
    if (!q) return;
    if (finished(q)) {
      const done = summary(q, o);
      setKids(root, done);
      state.setDraftQueue(null);
      // say it, and put the focus on it once the page has settled (the router focuses the page's
      // h1 right after show(), so this waits for that)
      announce(done.dataset.say);
      setTimeout(() => { const h = done.querySelector('h2'); if (h && h.isConnected) h.focus(); }, 0);
      return;
    }
    // the first picked recipe opens by itself as soon as it is drafted
    if (q.autoOpen && q.items[0] && q.items[0].status === 'ready') { openItem(0); return; }
    const key = JSON.stringify([q.paused && q.paused.message, q.items.map((it) => [it.status, it.error && it.error.message])]);
    if (rowsEl && key === lastKey) return;
    lastKey = key;
    const focusedRow = rowsEl && rowsEl.contains(document.activeElement) ? document.activeElement.closest('li') : null;
    const focusedIndex = focusedRow ? Number(focusedRow.dataset.index) : -1;
    if (!rowsEl) {
      rowsEl = el('ol', { class: 'queue-items', 'aria-label': 'Picked recipes' });
      restEl = el('div', { class: 'queue-rest' });
      actionsEl = el('div', { class: 'choose-actions' });
      pauseEl = el('div', { class: 'queue-pause' });
      setKids(root, el('section', { class: 'draft-chooser queue-list', 'aria-labelledby': hid },
        el('h2', { class: 'choose-heading', id: hid, tabindex: '-1' }, chooseHeading(q.noun, q.choices.length)),
        el('p', { class: 'choose-lead' }, 'Each picked recipe opens in the editor in turn, for you to check and save. The next one is drafted while you check this one.'),
        pauseEl, rowsEl, progress, restEl, actionsEl));
    }
    setKids(pauseEl, q.paused ? pausedBanner(q, () => root.focusHeading()) : null);
    setKids(rowsEl, q.items.map((it, i) => itemRow(q, it, i)));
    const counts = {};
    for (const it of q.items) counts[it.status] = (counts[it.status] || 0) + 1;
    const said = ['saved', 'ready', 'drafting', 'waiting', 'failed', 'skipped'].filter((s) => counts[s]).map((s) => `${counts[s]} ${{ saved: 'saved', ready: 'ready to check', drafting: 'being drafted', waiting: 'waiting', failed: 'could not be drafted', skipped: 'skipped' }[s]}`);
    progress.textContent = said.join(', ') + '.';
    // choices that were not picked can still be added
    const pickedTitles = new Set(q.items.map((it) => it.choice.title));
    const rest = q.choices.filter((c) => !pickedTitles.has(c.title));
    setKids(restEl, rest.length ? [
      el('h3', { class: 'queue-rest-title' }, 'Not picked'),
      el('ul', { class: 'queue-items' }, rest.map((c) => {
        const t = choiceText(c);
        return el('li', { class: 'queue-row' },
          el('div', { class: 'queue-row-text' }, el('span', { class: 'queue-row-name' }, t.title, t.hint), t.existing),
          el('div', { class: 'queue-row-actions' }, button({ label: 'Add to the list', size: 'sm', attrs: { 'aria-label': `Add ${c.title} to the list` },
            onClick: () => { state.updateDraftQueue((x) => { x.items.push({ choice: c, status: 'waiting' }); }); announce(`${c.title} added to the list.`); pump(); } })));
      }))] : null);
    const go = q.items.findIndex((it, i) => i >= (q.current || 0) && UNFINISHED.includes(it.status));
    const next = go >= 0 ? go : q.items.findIndex((it) => UNFINISHED.includes(it.status));
    setKids(actionsEl,
      next >= 0 ? button({ label: q.items.some((it) => it.status === 'saved' || it.status === 'skipped') ? 'Continue' : 'Open the first recipe', variant: 'primary', onClick: () => openItem(next) }) : null,
      button({ label: 'Discard the remaining recipes', variant: 'danger-quiet', onClick: () => askDiscard(o) }));
    if (focusedIndex >= 0 && !rowsEl.contains(document.activeElement)) {
      const li = rowsEl.querySelector(`li[data-index="${focusedIndex}"]`);
      const target = (li && li.querySelector('button, a')) || actionsEl.querySelector('button');
      if (target) target.focus();
    }
  }
  const off = state.onDraftQueue(() => { if (!root.isConnected) { off(); return; } render(); });
  render();
  root.focusHeading = () => { const h = root.querySelector('h2'); if (h) h.focus(); };
  return root;
}

function itemRow(q, it, i) {
  const t = choiceText(it.choice);
  const name = String(it.choice.title).trim();
  const acts = [];
  if (it.status === 'ready') acts.push(button({ label: 'Open', size: 'sm', variant: 'primary', attrs: { 'aria-label': `Open ${name}` }, onClick: () => openItem(i) }));
  if (it.status === 'failed') {
    acts.push(button({ label: 'Retry', icon: 'refresh', size: 'sm', attrs: { 'aria-label': `Retry ${name}` }, onClick: () => retry(i) }));
    acts.push(button({ label: 'Skip', size: 'sm', variant: 'quiet', attrs: { 'aria-label': `Skip ${name}` }, onClick: () => state.updateDraftQueue((x) => { x.items[i].status = 'skipped'; }) }));
  }
  if (it.status === 'skipped') acts.push(button({ label: 'Draft it after all', size: 'sm', attrs: { 'aria-label': `Draft ${name} after all` }, onClick: () => retry(i) }));
  // only a recipe id makes a link (a path is not an address the recipe page knows)
  if (it.status === 'saved' && it.saved && it.saved.id) acts.push(el('a', { class: 'btn btn-sm btn-quiet', href: link.recipe(it.saved.id), 'aria-label': `View ${name}` }, el('span', {}, 'View')));
  const statusTag = el('span', { class: 'queue-status' }, tag(STATUS_WORDS[it.status] || it.status, it.status === 'saved' ? 'ok' : 'tag'));
  return el('li', { class: 'queue-row', dataset: { index: String(i), status: it.status } },
    el('span', { class: 'queue-row-num num', 'aria-hidden': 'true' }, String(i + 1)),
    el('div', { class: 'queue-row-text' },
      el('span', { class: 'queue-row-name' }, t.title, t.hint),
      t.existing,
      it.status === 'drafting' ? el('span', { class: 'queue-row-busy' }, spinner()) : null,
      it.status === 'failed' && it.error ? el('p', { class: 'queue-row-error' }, it.error.message) : null),
    statusTag,
    el('div', { class: 'queue-row-actions' }, acts));
}

async function askDiscard(o) {
  const n = readyUnsaved();
  const ok = n === 0 || await confirmDialog({
    title: 'Discard the remaining recipes?',
    message: `${n === 1 ? 'One drafted recipe that is' : `${n} drafted recipes that are`} not saved will be lost. Recipes you saved stay saved.`,
    confirmLabel: 'Discard', cancelLabel: 'Keep them', danger: true,
  });
  if (!ok) return;
  discard();
  announce('The remaining recipes were discarded.');
  o.onEnd();
}

function summary(q, o) {
  const saved = q.items.filter((it) => it.status === 'saved');
  const skipped = q.items.filter((it) => it.status === 'skipped').length;
  const hid = uid('queue-done');
  const text = `Saved ${saved.length}${skipped ? `, skipped ${skipped}` : ''}.`;
  return el('section', { class: 'draft-chooser queue-summary', 'aria-labelledby': hid, dataset: { say: text } },
    el('h2', { class: 'choose-heading', id: hid, tabindex: '-1' }, text),
    saved.length ? el('ul', { class: 'queue-saved' }, saved.map((it) => el('li', {},
      it.saved && it.saved.id
        ? el('a', { href: link.recipe(it.saved.id) }, it.saved.title || it.choice.title)
        : el('span', {}, (it.saved && it.saved.title) || it.choice.title)))) : null,
    el('div', { class: 'choose-actions' },
      button({ label: 'All recipes', variant: 'primary', href: link.home() }),
      button({ label: 'Add another recipe', onClick: () => o.onEnd() })));
}

// ---- the editor's side -------------------------------------------------------------------------

/**
 * The queue item the editor shows, or null when the editor is not walking a queue of two or more
 * (then it behaves as always). The controller gives the editor:
 * - `handoff`: the item's draft as a pending-draft hand-off, or null while it is not drafted yet
 *   (then `showPage(ctx)` renders the waiting or failed page instead of the form);
 * - `edited`: the form as the user left it (a parked form), or null;
 * - `bar`: the queue bar ("Recipe 2 of 3: <title>", Skip, Back to list);
 * - `saveLabel`, `saved({ id, path, title })` (marks it saved and opens the next, but only while
 *   the editor still shows this item: a save that comes back after the user went elsewhere only
 *   marks it saved), `markSaved(...)` (without going on), `next()`, `setSaving(on)` (Skip and Back
 *   to list are disabled while a save runs) and `leave({ unload, formState })`.
 * @param {{ current?: () => boolean }} [opts] `current`: the editor's route guard
 * @returns {object|null}
 */
export function editorQueue({ current } = {}) {
  const q = state.getDraftQueue();
  if (!q || q.mode !== 'editing' || q.items.length < 2) return null;
  const i = Math.max(0, Math.min(q.current || 0, q.items.length - 1));
  const item = q.items[i];
  pump();
  const name = String(item.choice.title).trim();
  const qid = q.id;
  const stash = (formState) => {
    if (!formState) return;
    state.updateDraftQueue((x) => { const it = x.id === qid && x.items[i]; if (it && it.status === 'ready') it.edited = formState; });
  };
  /** True while the editor still shows this item of this queue. */
  const here = () => {
    const x = state.getDraftQueue();
    return !!x && x.id === qid && x.mode === 'editing' && x.current === i && (!current || current());
  };
  let formStateFn = null, saving = false;
  const ctl = {
    index: i, total: q.items.length, title: name, way: q.way,
    handoff: item.status === 'ready' && item.answer ? { ...item.answer, sourceLabel: q.sourceLabel } : null,
    edited: item.status === 'ready' && item.edited ? item.edited : null,
    saveLabel: 'Save and next',
    /** The editor's formState(), so Skip and Back to list keep what was typed. */
    attach(fn) { formStateFn = fn; },
    markSaved(out) {
      state.updateDraftQueue((x) => {
        const it = x.id === qid && x.items[i];
        if (!it) return;
        it.status = 'saved'; it.saved = { id: out.id || null, path: out.path || null, title: out.title || name }; delete it.edited; delete it.answer;
      });
    },
    saved(out) { ctl.markSaved(out); if (here()) advance(i); },
    next() { advance(i); },
    setSaving(on) {
      saving = !!on;
      for (const b of ctl.bar.querySelectorAll('.queue-bar-actions button')) b.disabled = saving;
    },
    skip() {
      if (saving) return;
      if (formStateFn) stash(formStateFn());
      // an item still being drafted: its request is cancelled and the next one is asked for
      stopRunning(qid, i);
      state.updateDraftQueue((x) => { const it = x.id === qid && x.items[i]; if (it && it.status !== 'saved') it.status = 'skipped'; });
      announce(`${name} skipped.`);
      pump();
      advance(i);
    },
    backToList() { if (!saving) navigate(link.add(q.way)); },
    leave({ unload, formState } = {}) {
      stash(formState);
      return confirmLeave({ unload });
    },
    showPage(ctx) { itemPage(ctx, ctl, i); },
  };
  ctl.bar = queueBar(ctl, i);
  return ctl;
}

/** The queue bar above the editor (and the waiting page). */
function queueBar(ctl, i) {
  const next = el('p', { class: 'queue-next' });
  const paintNext = () => {
    const q = state.getDraftQueue();
    if (!q) return;
    const j = q.items.findIndex((it, k) => k > i && UNFINISHED.includes(it.status));
    const it = j >= 0 ? q.items[j] : null;
    if (q.paused && it && it.status === 'waiting') { next.textContent = `Drafting is paused. ${q.paused.message}`; return; }
    next.textContent = !it ? (i + 1 < q.items.length ? '' : 'This is the last one.')
      : `Next: ${String(it.choice.title).trim()} (${{ ready: 'ready', drafting: 'being drafted', waiting: 'waiting', failed: 'could not be drafted' }[it.status]}).`;
  };
  const bar = el('section', { class: 'queue-bar', 'aria-label': 'Recipes from one source' },
    el('div', { class: 'queue-bar-text' },
      el('p', { class: 'queue-pos' }, el('span', { class: 'queue-pos-n' }, `Recipe ${i + 1} of ${ctl.total}:`), ' ', el('span', { class: 'queue-pos-title' }, ctl.title)),
      next),
    el('div', { class: 'queue-bar-actions' },
      button({ label: 'Skip', size: 'sm', onClick: () => ctl.skip() }),
      button({ label: 'Back to list', size: 'sm', icon: 'list', onClick: () => ctl.backToList() })));
  const off = state.onDraftQueue(() => { if (!bar.isConnected) { off(); return; } paintNext(); });
  paintNext();
  return bar;
}

/** The editor route for an item that is not drafted yet: "Drafting…", or its error with Retry and Skip. */
function itemPage(ctx, ctl, i) {
  const slot = el('div', { class: 'queue-wait' });
  const page = el('div', { class: 'page queue-page' },
    pageHead({ title: 'New recipe', back: { href: link.add(ctl.way), label: 'Back to the list' } }),
    ctl.bar, slot);
  let shown = null;
  const paint = () => {
    const q = state.getDraftQueue();
    const it = q && q.items[i];
    if (!it) return;
    if (it.status === 'ready') { if (ctx.current()) reload(); return; }
    const key = it.status + (it.error ? it.error.message : '') + (q.paused ? 'paused:' + q.paused.message : '');
    if (shown === key) return;
    const hadFocus = slot.contains(document.activeElement);
    shown = key;
    if (it.status === 'waiting' && q.paused) {
      setKids(slot, pausedBanner(q));
    } else if (it.status === 'failed') {
      setKids(slot, banner({ kind: 'error', title: `${ctl.title} could not be drafted. `, message: it.error ? it.error.message : null,
        actions: [button({ label: 'Retry', icon: 'refresh', size: 'sm', onClick: () => retry(i) }), button({ label: 'Skip', size: 'sm', onClick: () => ctl.skip() })] }));
    } else if (it.status === 'waiting' || it.status === 'drafting') {
      setKids(slot, el('div', { class: 'busy-line queue-busy', role: 'status', tabindex: '-1' }, spinner(), el('span', { class: 'grow' }, 'Drafting the next recipe…')));
    } else {
      setKids(slot, banner({ kind: it.status === 'saved' ? 'ok' : 'info', title: `${ctl.title}: ${STATUS_WORDS[it.status]}.`, actions: [button({ label: 'Next recipe', size: 'sm', onClick: () => ctl.next() })] }));
    }
    // the focused button went away with the old content: focus the new one, or the status line
    // (never leave the focus on the page body)
    if (hadFocus) { const b = slot.querySelector('button') || slot.querySelector('[tabindex="-1"]'); if (b) b.focus(); }
  };
  setKids(ctx.main, page);
  const off = state.onDraftQueue(() => { if (!page.isConnected) { off(); return; } paint(); });
  paint();
}
