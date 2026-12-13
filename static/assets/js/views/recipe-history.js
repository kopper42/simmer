// History (opened from the recipe page's "More actions" menu with openHistory(recipe, page)): the
// versions of the recipe file in a sheet, newest first, each with its date, who saved it and what
// was done (GET /api/recipes/{id}/history; "Show older versions" pages with ?before=). Choosing a
// version shows the recipe as it was then (GET .../history/{commit}, drawn by the same renderer
// as the recipe page), with "Show changes" for the diff that version made (?diff=true) and, for
// whoever may edit (`can.modify`, the gate of Edit), "Restore this version"
// (POST /api/recipes/{id}/restore). Restoring saves the old text as a new version (nothing is
// lost); it asks first, says which pictures come back or are lost, and shows the recipe again.
// Everything from the recipe goes in as text.

import { el, setKids } from '../core/dom.js';
import { icon } from '../core/icons.js';
import { api, WriteContract, saveAttempts } from '../core/api.js';
import { reload } from '../core/router.js';
import { renderRecipeBody } from '../core/render.js';
import { fmtDateTime, shortSha, plural } from '../core/format.js';
import { sheet, button, banner, errorBanner, busyLine, emptyState, confirmDialog, setBusy, toast } from '../core/ui.js';
import * as state from '../core/state.js';

/** Versions fetched per page. */
const PAGE = 30;

/** Who made a version, in words. */
const who = (v) => (v.created_by ? String(v.created_by) : v.op_type ? 'Simmer' : 'Edited outside Simmer');

/**
 * Open the History sheet.
 * @param {object} r recipe detail (GET /api/recipes/{id})
 * @param {{ onRestored?: () => void }} [page] what to do after a restore (default: reload the route)
 * @returns {ReturnType<typeof sheet>}
 */
export function openHistory(r, page = {}) {
  const box = el('div', { class: 'history stack' });
  const ctl = sheet({ title: 'History', size: 'wide', class: 'history-sheet', body: box });
  // one idempotency key per restore request, kept across retries of it
  const view = { r, box, ctl, page, versions: [], hasMore: false, attempts: saveAttempts() };
  listView(view);
  return ctl;
}

/** The list of versions (fetched once; kept while a version is open). */
async function listView(view) {
  const { box, r } = view;
  const list = el('ol', { class: 'history-list', 'aria-label': 'Versions, newest first' });
  const more = el('div', { class: 'history-more' });
  const status = el('div', { class: 'history-status' });
  setKids(box,
    el('p', { class: 'muted small' }, 'Every saved change of this recipe. Choose a version to see it as it was then.'),
    status, list, more);
  const paint = () => {
    setKids(list, view.versions.map((v, i) => el('li', {}, versionRow(view, v, i))));
    setKids(more, view.hasMore ? button({ label: 'Show older versions', size: 'sm', variant: 'quiet', onClick: () => load(true) }) : null);
  };
  async function load(older) {
    setKids(status, busyLine(older ? 'Loading older versions…' : 'Loading history…'));
    const last = view.versions[view.versions.length - 1];
    const q = `?limit=${PAGE}` + (older && last ? '&before=' + encodeURIComponent(last.commit) : '');
    try {
      const h = await api('/api/recipes/' + encodeURIComponent(r.id) + '/history' + q);
      if (!box.isConnected) return;
      view.versions = older ? view.versions.concat(h.versions || []) : (h.versions || []);
      view.hasMore = !!h.has_more;
      setKids(status);
      if (!view.versions.length) setKids(status, emptyState({ icon: 'clock', title: 'No history', message: 'The recipe repository has no earlier versions of this recipe.', headingLevel: 3 }));
      paint();
      if (older) list.querySelectorAll('.history-row')[view.versions.length - (h.versions || []).length]?.focus();
    } catch (e) {
      if (!box.isConnected) return;
      setKids(status, errorBanner(e, ' ', button({ label: 'Try again', size: 'sm', onClick: () => load(older) })));
    }
  }
  if (view.versions.length) { paint(); return; }
  await load(false);
}

/** One version in the list: a button with the date, who and what. */
function versionRow(view, v, i) {
  const current = i === 0 && v.revision === WriteContract.revisionOf(view.r);
  const b = el('button', { type: 'button', class: 'history-row', dataset: { commit: v.commit } },
    el('span', { class: 'history-when' }, fmtDateTime(v.time), current ? el('span', { class: 'history-current' }, 'Current') : null),
    el('span', { class: 'history-who muted small' }, icon('user', { size: 'sm' }), el('span', {}, who(v))),
    el('span', { class: 'history-what' }, v.subject || 'No description'));
  b.addEventListener('click', () => versionView(view, v, current));
  return b;
}

/** One version: the recipe as it was, the diff on request, and Restore. */
async function versionView(view, v, current) {
  const { box, r } = view;
  const rid = encodeURIComponent(r.id);
  const back = button({ label: 'All versions', icon: 'back', size: 'sm', variant: 'quiet', class: 'history-back', onClick: () => { listView(view).then(() => box.querySelector(`.history-row[data-commit="${v.commit}"]`)?.focus()); } });
  const head = el('div', { class: 'history-version-head' },
    el('h3', { class: 'history-version-title' }, fmtDateTime(v.time)),
    el('p', { class: 'muted small' }, who(v), ' · ', v.subject || 'No description', ' · ', el('span', { class: 'mono' }, shortSha(v.commit))));
  const status = el('div', { class: 'history-status' });
  const content = el('div', { class: 'history-version' }, busyLine('Loading this version…'));
  setKids(box, back, head, status, content);
  back.focus();
  let ver;
  try {
    ver = await api('/api/recipes/' + rid + '/history/' + encodeURIComponent(v.commit));
  } catch (e) {
    if (!box.isConnected) return;
    setKids(content, errorBanner(e));
    return;
  }
  if (!box.isConnected) return;
  const gone = goneOf(ver);
  const changes = el('div', { class: 'history-diff-box' });
  const toggle = button({ label: 'Show changes', size: 'sm', icon: 'eye', class: 'history-diff-toggle', attrs: { 'aria-expanded': 'false' }, onClick: () => showDiff() });
  let diffShown = false, diffLoaded = false;
  async function showDiff() {
    diffShown = !diffShown;
    toggle.setAttribute('aria-expanded', String(diffShown));
    toggle.querySelector('span').textContent = diffShown ? 'Hide changes' : 'Show changes';
    changes.hidden = !diffShown;
    if (!diffShown || diffLoaded) return;
    setKids(changes, busyLine('Loading the changes…'));
    try {
      const d = await api('/api/recipes/' + rid + '/history/' + encodeURIComponent(v.commit) + '?diff=true');
      diffLoaded = true;
      setKids(changes, diffView(d.diff || ''));
    } catch (e) {
      setKids(changes, errorBanner(e));
    }
  }
  changes.hidden = true;
  const restore = state.can('modify') && !current && !r.stale
    ? button({ label: 'Restore this version', icon: 'refresh', variant: 'primary', size: 'sm', class: 'history-restore', onClick: () => restoreFlow(view, v, ver, gone, restore, status) })
    : null;
  const body = el('div');
  renderRecipeBody(ver, body, { recipeId: r.id, recipeTitle: ver.title, headingLevel: 4 });
  setKids(content,
    el('div', { class: 'btn-row history-actions' }, toggle, restore),
    changes,
    gone.length ? banner({ kind: 'info', message: `${plural(gone.length, 'picture')} of this version ${gone.length === 1 ? 'is' : 'are'} no longer in the collection.` + (restore ? ' Restoring brings back what the recipe repository still has.' : '') }) : null,
    el('h4', { class: 'history-recipe-title' }, ver.title || r.title),
    ver.description ? el('p', { class: 'muted' }, ver.description) : null,
    body);
}

/** Paths of the version's pictures that are not in the collection now (`available: false`). */
function goneOf(ver) {
  const refs = [ver.image, ...(ver.images || []), ...(ver.source_images || []), ...(ver.steps || []).flatMap((s) => s.images || [])].filter(Boolean);
  return [...new Set(refs.filter((p) => p.available === false).map((p) => p.path))];
}

/**
 * A unified diff as lines, each marked as added, removed, a hunk header or file information (file
 * information is left out). Also used by views/recipe-once-replace.js for the change a variation
 * makes, with its own words: `label` names the diff, `empty` is said when there is no change.
 * @param {string} text
 * @param {{ label?: string, empty?: string, meta?: boolean }} [opts]
 * @returns {HTMLElement}
 */
export function diffView(text, opts = {}) {
  const lines = text.replace(/\n$/, '').split('\n');
  if (!text.trim()) return el('p', { class: 'muted small' }, opts.empty || 'This version changed nothing in the recipe text.');
  // `meta: false`: the text has no file information (a removed "-- comment" line is not "--- a/…")
  const kind = (l) => (opts.meta !== false && /^(diff |index |--- |\+\+\+ |new file|deleted file|similarity|rename |old mode|new mode)/.test(l) ? 'meta' : l.startsWith('@@') ? 'hunk' : l.startsWith('+') ? 'add' : l.startsWith('-') ? 'del' : 'same');
  const shown = lines.filter((l) => kind(l) !== 'meta');
  return el('pre', { class: 'history-diff', 'aria-label': opts.label || 'Changes made by this version: lines starting with + were added, with − removed' },
    shown.map((l) => el('span', { class: 'diff-' + kind(l) }, l + '\n')));
}

/**
 * Ask, then restore: POST /api/recipes/{id}/restore with the current revision and an idempotency
 * key that stays the same across retries. A 422 missing_pictures asks again whether to restore
 * without the pictures that are lost. Success shows the recipe page again.
 */
async function restoreFlow(view, v, ver, gone, btn, status) {
  const { r } = view;
  const date = fmtDateTime(v.time);
  const pics = gone.length ? ` ${plural(gone.length, 'picture')} of that version ${gone.length === 1 ? 'is' : 'are'} brought back with it where the repository still has ${gone.length === 1 ? 'it' : 'them'}.` : '';
  if (!(await confirmDialog({
    title: 'Restore this version?',
    message: `“${ver.title || r.title}” goes back to the version of ${date}. It is saved as a new change, so the current version stays in the history.${pics}`,
    confirmLabel: 'Restore',
  }))) return;
  const attempts = view.attempts;
  const revision = WriteContract.revisionOf(r);
  const send = async (drop) => {
    const key = attempts.keyFor('restore:' + r.id + ':' + v.commit + ':' + revision + ':' + !!drop);
    const req = WriteContract.request({ method: 'POST', revision, key });
    return api('/api/recipes/' + encodeURIComponent(r.id) + '/restore',
      { ...req, body: { commit: v.commit, expected_revision: revision, ...(drop ? { drop_missing_pictures: true } : {}) } });
  };
  setBusy(btn, true, 'Restoring…');
  setKids(status);
  const done = (res) => {
    attempts.done();
    const data = (res && res.data) || {};
    const n = (data.restored_pictures || []).filter((p) => !/\.thumb\./.test(p)).length;
    toast(data.unchanged ? 'The recipe is already like this version.'
      : `Restored the version of ${date}.` + (n ? ` ${plural(n, 'picture')} brought back.` : '') + ((data.dropped_pictures || []).length ? ` ${plural(data.dropped_pictures.length, 'lost picture')} left out.` : ''));
    view.ctl.close();
    state.dataChanged();
    if (view.page.onRestored) view.page.onRestored(); else reload();
  };
  try {
    done(await send(false));
  } catch (e) {
    const err = (e && e.data && e.data.error) || {};
    if (e.status === 422 && err.code === 'missing_pictures') {
      const lost = err.pictures || [];
      setBusy(btn, false);
      if (!(await confirmDialog({
        title: 'Some pictures are lost',
        message: `${plural(lost.length, 'picture')} of this version ${lost.length === 1 ? 'is' : 'are'} no longer anywhere in the recipe repository. Restore the version without ${lost.length === 1 ? 'it' : 'them'}?`,
        confirmLabel: 'Restore without them',
      }))) { attempts.done(); return; }
      setBusy(btn, true, 'Restoring…');
      try { done(await send(true)); } catch (e2) { failed(e2); }
      return;
    }
    failed(e);
  }
  function failed(e) {
    setBusy(btn, false);
    if (!status.isConnected) return;
    const kind = WriteContract.classify(e);
    if (kind === 'revision_mismatch' || kind === 'deleted') {
      attempts.done();
      setKids(status, banner({ kind: 'error', title: 'Not restored',
        message: kind === 'deleted' ? 'This recipe was deleted by someone else.' : 'The recipe was changed by someone else since you opened it. Reload to see the current version first.',
        actions: [button({ label: 'Reload', icon: 'refresh', size: 'sm', onClick: () => { view.ctl.close(); reload(); } })] }));
    } else if (kind === 'remote_busy' || kind === 'not_saved' || kind === 'outcome_unknown' || kind === 'unconfirmed') {
      setKids(status, banner({ kind: 'error', title: 'Not restored', message: (e.message || 'The server did not confirm the restore.') + ' Trying again is safe: it cannot be saved twice.' }));
    } else {
      attempts.done();
      setKids(status, errorBanner(e));
    }
  }
}
