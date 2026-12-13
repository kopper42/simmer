// "Create a picture with AI" on the recipe page (docs/IMAGES.md, "Pictures made by AI"). Offered only
// when someone is logged in, the recipe has no main picture (and no value for one that is not a
// picture here, such as an address on another site), the recipe can be read (not stale), and
// GET /api/me says `images.generate`. The offer sits where the picture would be; it waits in place
// while the server makes the picture as a job (views/picture-gen.js requestPicture; Cancel, and
// leaving the page inside the app, cancel the job), then shows the picture in a dialog: "Use this picture", "Try again",
// "Cancel". "Use this picture" saves the recipe as a whole-file update that adds `image:` and
// `image_generated: true` to the header (core/cooktext.js withMainPicture), with the revision and
// an idempotency key, handling every outcome as the editor and Delete do (views/recipe.js).
// An optional one-line hint ("how the picture should look") sits with the offer and is sent as
// `hint`; the dialog shows the prompt the server used (collapsed) and the hint again, so it can
// be changed before "Try again". The hint is not saved anywhere.
// A reload during the wait does not lose the picture: the running job (its id, the recipe and the
// hint) is kept in this tab's sessionStorage until it ends, fails or is cancelled, and the offer
// of that recipe follows it again when the page is shown (a job the server no longer knows is
// forgotten without a word). Unloading the page does not cancel it (views/recipe.js leave()).

import { el, setKids, uid } from '../core/dom.js';
import { icon } from '../core/icons.js';
import { api, WriteContract, saveAttempts, pollUntilIndexed } from '../core/api.js';
import { link, reload, navigate } from '../core/router.js';
import { readPictureFields, withMainPicture } from '../core/cooktext.js';
import { picture, refFromPath } from '../core/pictures.js';
import { shortSha } from '../core/format.js';
import { button, banner, errorBanner, busyLine, dialog, setBusy, toast, announce } from '../core/ui.js';
import * as state from '../core/state.js';
import { genAvailable, requestPicture, followPicture, waitingBox, genProblem, hintField, promptDetails, GEN_NOTE } from './picture-gen.js';

/** Requests that must stop when the user leaves the page. */
const running = new Set();

/** Abort every picture request of the recipe page, which cancels its job (views/recipe.js leave()). */
export function abortPictureWork() {
  forgetJob();
  for (const c of running) c.abort();
  running.clear();
}

// ---- the running job, kept across a reload of the tab ----
const JOB_KEY = 'simmer-picture-job';

/** Keep `{ job, recipe, hint }` for this tab. */
function rememberJob(rec) {
  try { sessionStorage.setItem(JOB_KEY, JSON.stringify(rec)); } catch { /* storage unavailable */ }
}

/** The job kept for recipe `id`, or null. */
function rememberedJob(id) {
  try {
    const rec = JSON.parse(sessionStorage.getItem(JOB_KEY) || 'null');
    return rec && rec.recipe === id && typeof rec.job === 'string' && rec.job ? rec : null;
  } catch { return null; }
}

/** Forget the kept job (only `job`, when given). */
function forgetJob(job) {
  try {
    if (job) { const rec = JSON.parse(sessionStorage.getItem(JOB_KEY) || 'null'); if (!rec || rec.job !== job) return; }
    sessionStorage.removeItem(JOB_KEY);
  } catch { /* storage unavailable */ }
}

/**
 * True when the recipe page offers to make a picture for `r`.
 * @param {object} r recipe detail
 */
export function canOfferPicture(r) {
  // saving the picture changes the recipe (`can.modify`); making it needs the feature and `can.ai`
  if (!state.can('modify') || !genAvailable() || r.image || r.stale || typeof r.cook_source !== 'string') return false;
  return !readPictureFields(r.cook_source).image;
}

/**
 * The offer: a small panel where the main picture would be. Null when it is not offered.
 * @param {object} r recipe detail
 * @param {{ status: HTMLElement, onSaved: (recipe: object) => void }} page
 *   `status`: the page's banner slot; `onSaved(recipe)`: show the page again with the new recipe.
 * @returns {HTMLElement|null}
 */
export function pictureOffer(r, page) {
  if (!canOfferPicture(r)) return null;
  const box = el('section', { class: 'recipe-gen no-print', 'aria-label': 'Picture' });
  const createBtn = () => button({ label: 'Create a picture with AI', size: 'sm', class: 'recipe-gen-go', onClick: () => start() });
  // the hint, shared with the result dialog (which can change it before "Try again")
  const hint = { value: '', sync: () => { const i = box.querySelector('.recipe-gen-hint input'); if (i) i.value = hint.value; } };

  function idle(problem) {
    setKids(box,
      problem || null,
      el('div', { class: 'recipe-gen-idle' },
        el('span', { class: 'recipe-gen-icon', 'aria-hidden': 'true' }, icon('image')),
        el('div', { class: 'recipe-gen-text' },
          el('p', { class: 'recipe-gen-title' }, 'No picture yet'),
          el('p', { class: 'muted small' }, 'An AI model can make one from the recipe.')),
        problem ? null : hintField({ value: hint.value, class: 'recipe-gen-hint', onInput: (v) => { hint.value = v; }, onEnter: () => start() }).el,
        problem ? null : createBtn()));
  }

  /** Make a picture; with `resume` (a kept job, after a reload) follow that job instead. */
  async function start(resume) {
    const controller = new AbortController();
    running.add(controller);
    const hadFocus = !resume && box.contains(document.activeElement);
    const wait = waitingBox({ onCancel: () => controller.abort(), cancelLabel: 'Cancel making the picture' });
    box.classList.add('is-busy');
    setKids(box, wait.el);
    if (hadFocus) wait.cancel.focus();
    let res, job = resume ? resume.job : null;
    try {
      if (resume) {
        // the first poll does not wait, so the clock shows the job's real age at once
        let aged = false;
        res = await followPicture(job, controller.signal, { quick: true, onLost: wait.setLost,
          onAnswer: (st) => { if (!aged) { aged = true; wait.setElapsed(st.elapsed_secs); } } });
      } else {
        const asked = hint.value;
        res = await requestPicture({ recipe: r.id, hint: asked }, controller.signal, { onLost: wait.setLost,
          onJob: (id) => { job = id; if (!controller.signal.aborted) rememberJob({ job: id, recipe: r.id, hint: asked }); } });
      }
    } catch (e) {
      if (job) forgetJob(job);
      wait.stop();
      running.delete(controller);
      box.classList.remove('is-busy');
      if (!box.isConnected) return;
      // a kept job that is simply gone: the normal offer, without a word
      if (resume && e.gone) { idle(); return; }
      if (e.aborted) {
        idle();
        announce('Cancelled. No picture was made.');
        if (hadFocus || document.activeElement === document.body) box.querySelector('.recipe-gen-go')?.focus();
        return;
      }
      idle(genProblem(e, { retry: () => start(), addHref: link.edit(r.id) }));
      box.querySelector('.gen-problem .btn')?.focus({ preventScroll: true });
      return;
    }
    forgetJob(job);
    wait.stop();
    running.delete(controller);
    box.classList.remove('is-busy');
    if (!box.isConnected) return;
    idle();
    // the dialog gives the focus back to where it was: the create button
    const go = box.querySelector('.recipe-gen-go');
    if (hadFocus || box.contains(document.activeElement) || document.activeElement === document.body) go.focus({ preventScroll: true });
    resultDialog(r, res, page, hint);
  }

  // a picture that was being made when the tab was reloaded: wait for it again
  const kept = rememberedJob(r.id);
  if (kept) {
    hint.value = typeof kept.hint === 'string' ? kept.hint : '';
    start(kept);
  } else idle();
  return box;
}

/**
 * The result: the picture with the note and the prompt that was used, the hint (it can be changed
 * before trying again), "Use this picture" (saves), "Try again" (asks for a new one with the hint
 * as it is now; the current one stays until the new one is there) and "Cancel" (nothing is saved).
 * @param {{ value: string, sync: () => void }} hint shared with the offer (`sync` shows its value there)
 */
function resultDialog(r, first, page, hint) {
  let current = first;
  let retry = null;           // the AbortController of a "Try again" request
  let saving = false;
  const attempts = saveAttempts();
  const noteId = uid('gen-note');
  const stage = el('div', { class: 'gen-stage' });
  const note = el('p', { class: 'gen-note', id: noteId }, icon('info', { size: 'sm' }), el('span', {}, GEN_NOTE));
  const status = el('div', { class: 'gen-status' });
  const promptBox = el('div', { class: 'gen-prompt-box' });
  const hintBoxEl = hintField({ value: hint.value, class: 'gen-dialog-hint', onInput: (v) => { hint.value = v; }, onEnter: () => tryAgain() });
  const retryHint = el('div', { class: 'gen-retry-hint stack-xs' },
    el('p', { class: 'small muted gen-retry-hint-label' }, 'Want it to look different? Say how, then try again.'), hintBoxEl.el);
  const use = button({ label: 'Use this picture', icon: 'check', variant: 'primary', onClick: () => save() });
  const again = button({ label: 'Try again', icon: 'refresh', onClick: () => tryAgain() });
  const cancel = button({ label: 'Cancel', onClick: () => ctl.close() });
  const ctl = dialog({
    title: `A picture for “${r.title}”`, body: [stage, note, promptBox, retryHint, status], actions: [cancel, again, use],
    class: 'gen-dialog', describedBy: noteId, initialFocus: use, closeLabel: 'Cancel, do not use the picture',
    onClose: () => { if (retry) retry.abort(); hint.sync(); },
  });

  const showPicture = () => {
    setKids(stage, picture(refFromPath(current.path, { thumb: current.thumb, width: current.width, height: current.height }),
      { alt: `${r.title}, a picture made by AI`, lazy: false, title: r.title, class: 'gen-pic' }));
    setKids(promptBox, promptDetails(current.prompt));
  };
  showPicture();

  async function tryAgain() {
    if (retry || saving) return;
    const controller = retry = new AbortController();
    running.add(controller);
    setKids(status);
    const wait = waitingBox({ text: 'Making another picture.', onCancel: () => controller.abort(), cancelLabel: 'Cancel the new picture' });
    setKids(stage, wait.el);
    note.hidden = true; promptBox.hidden = true; retryHint.hidden = true;
    ctl.foot.hidden = true;
    wait.cancel.focus();
    let res = null, error = null;
    try { res = await requestPicture({ recipe: r.id, hint: hintBoxEl.input.value }, controller.signal, { onLost: wait.setLost }); } catch (e) { error = e; }
    wait.stop();
    running.delete(controller);
    retry = null;
    if (!ctl.isOpen()) return;
    if (res) { current = res; attempts.done(); use.disabled = false; }
    showPicture();
    note.hidden = false; promptBox.hidden = false; retryHint.hidden = false;
    ctl.foot.hidden = false;
    if (error && !error.aborted) {
      setKids(status, genProblem(error, { addHref: null }));
      again.focus();
    } else {
      announce(error ? 'Cancelled. The earlier picture is still here.' : 'Here is a new picture.');
      (error ? again : use).focus();
    }
  }

  /** Show a message in the dialog (or, once it is closed, on the page). */
  const say = (...kids) => {
    const into = ctl.isOpen() ? status : page.status;
    setKids(into, ...kids);
    into.scrollIntoView?.({ block: 'nearest' });
  };
  const retryBtn = (label) => button({ label, icon: 'refresh', size: 'sm', onClick: () => save() });

  async function save() {
    if (saving || retry) return;
    saving = true;
    setKids(status);
    setBusy(use, true, 'Saving…');
    again.disabled = true;
    const revision = WriteContract.revisionOf(r);
    const text = withMainPicture(r.cook_source, current.path, { generated: true });
    const key = attempts.keyFor(revision + '\n' + text);
    say(busyLine('Saving the recipe with the picture…'));
    let code, data;
    try {
      ({ status: code, data } = await api('/api/recipes/' + encodeURIComponent(r.id), WriteContract.request({ method: 'PUT', revision, key, body: { cook: text } })));
    } catch (e) {
      return failed(e, key);
    }
    attempts.done();
    done(WriteContract.outcome(code, data), data && data.recipe);
  }

  function idleButtons() {
    saving = false;
    setBusy(use, false);
    again.disabled = false;
  }

  // a confirmed save (from the answer, or from GET /api/operations after an unconfirmed one)
  async function done(out, recipe) {
    saving = false;
    state.dataChanged();
    // let the dialog finish closing (it gives the focus back) before the page changes under it
    if (ctl.isOpen()) { ctl.close(true); await ctl.closed; }
    if (!out.indexable) {
      const d = out.diagnostic || {};
      setKids(page.status, banner({ kind: 'warn', role: 'alert', title: 'Saved, but the recipe cannot be shown: ',
        message: [d.message || 'the index could not read the saved file.', ' Fix it by editing the file. ', el('a', { href: '#/diagnostics' }, 'Files that could not be indexed')] }));
      return;
    }
    if (!out.pending && recipe && recipe.id) { toast('The picture is on the recipe now.'); page.onSaved(recipe); return; }
    if (!out.pending) {
      try { const fresh = await api('/api/recipes/' + encodeURIComponent(r.id)); toast('The picture is on the recipe now.'); page.onSaved(fresh); } catch { reload(); }
      return;
    }
    const msg = banner({ kind: 'ok', title: 'Saved. ', message: 'The recipe now has the picture and is being indexed; it shows here as soon as that is done. You do not need to do anything.' });
    setKids(page.status, msg);
    const stillHere = () => page.status.isConnected;
    const found = await pollUntilIndexed(out.id || r.id, out.revision, stillHere, WriteContract.revisionOf(r));
    if (!stillHere()) return;
    if (found) { toast('The picture is on the recipe now.'); page.onSaved(found); }
    else setKids(page.status, banner({ kind: 'ok', title: 'Saved. ', message: 'Indexing is taking longer than expected. The picture is saved with the recipe and will show once indexing catches up. Do not save it again.' }));
  }

  async function failed(e, key) {
    const kind = WriteContract.classify(e);
    if (kind === 'revision_mismatch' || kind === 'deleted') {
      attempts.done();
      idleButtons();
      use.disabled = true; again.disabled = true;
      const now = WriteContract.currentRevision(e);
      say(banner({ kind: 'error',
        title: kind === 'deleted' ? 'Not saved: this recipe was deleted' : 'Not saved: the recipe was changed',
        message: kind === 'deleted' ? 'Someone deleted this recipe since you opened it, so the picture was not added.'
          : `Someone changed this recipe since you opened it${now ? ` (it is now at version ${shortSha(now)})` : ''}, so the picture was not added. Reload to see the current version, then create a picture again.`,
        actions: [button({ label: kind === 'deleted' ? 'Back to all recipes' : 'Reload', icon: kind === 'deleted' ? null : 'refresh', size: 'sm', onClick: () => { ctl.close(); if (kind === 'deleted') navigate(link.home()); else reload(); } })] }));
      status.querySelector('.btn')?.focus();
    } else if (e.code === 'image_not_found') {
      attempts.done();
      idleButtons();
      use.disabled = true;
      say(banner({ kind: 'error', title: 'Not saved: the picture is gone',
        message: 'The server keeps a new picture for a day until it is saved, and this one is no longer there. Try again to make a new one.' }));
      again.focus();
    } else if (kind === 'remote_busy' || kind === 'not_saved') {
      idleButtons();
      say(banner({ kind: 'error', title: 'Not saved',
        message: (kind === 'remote_busy' ? 'The recipe repository kept changing while saving.' : e.message) + ' Nothing was saved; retrying is safe.', actions: [retryBtn('Retry save')] }));
      status.querySelector('.btn')?.focus();
    } else if (kind === 'outcome_unknown' || kind === 'unconfirmed') {
      say(busyLine('The server did not confirm the save. Checking whether it happened…'));
      const st = await WriteContract.resolve(key, () => page.status.isConnected);
      if (!page.status.isConnected) return;
      if (st.status === 'saved') {
        attempts.done();
        return done({ pending: st.outcome !== 'saved_indexed', indexable: true, id: st.id, path: st.path, revision: st.revision }, null);
      }
      idleButtons();
      say(banner({ kind: 'error',
        title: st.status === 'not_saved' ? 'Not saved' : 'Not known yet whether it was saved',
        message: st.status === 'not_saved' ? 'The picture was not added. Retrying is safe.'
          : 'The recipe repository cannot be reached right now. Retrying is safe: the server recognises the same request and will not save it twice.',
        actions: [retryBtn(st.status === 'not_saved' ? 'Retry save' : 'Check again / retry')] }));
      status.querySelector('.btn')?.focus();
    } else {
      if (kind === 'key_reused') attempts.done();
      idleButtons();
      say(errorBanner(e));
      use.focus();
    }
  }
  return ctl;
}
