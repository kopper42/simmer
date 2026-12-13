// Settings, Recently deleted: the recipes that were deleted and are still gone, newest first
// (GET /api/admin/deleted; "Show more" pages with ?before=<next_before>). Recipes deleted
// together (one change that removed several) are shown as one group. Each row has the title,
// when, who, Preview (GET /api/admin/deleted/preview, drawn by the same renderer as the recipe
// page) and Restore (POST /api/admin/deleted/restore). Restoring saves the recipe again as a new
// change; it asks first, asks for a new file name when the old one is taken (409 path_taken),
// offers to leave out pictures that are lost (422 missing_pictures), and says what came back.
// For administrators only (settings/sections.js). Everything from the recipes goes in as text.

import { el, setKids } from '../../core/dom.js';
import { icon } from '../../core/icons.js';
import { api, WriteContract, saveAttempts, describeError } from '../../core/api.js';
import { link } from '../../core/router.js';
import { renderRecipeBody } from '../../core/render.js';
import { fmtDateTime, plural } from '../../core/format.js';
import { sheet, dialog, button, banner, errorBanner, busyLine, emptyState, confirmDialog, field, input, setBusy, toast } from '../../core/ui.js';
import * as state from '../../core/state.js';

/** Entries fetched per page. */
const PAGE = 50;

/** Who deleted a recipe, in words. */
export const whoDeleted = (e) => (e.deleted_by ? String(e.deleted_by) : e.op_type ? 'Simmer' : 'Outside Simmer');

/**
 * Consecutive entries of the same deleting change, as groups (the server lists the deletions of
 * one change one after the other).
 * @param {Array<{ commit: string }>} entries
 * @returns {Array<{ commit: string, entries: any[] }>}
 */
export function groupByCommit(entries) {
  const groups = [];
  for (const e of entries) {
    const last = groups[groups.length - 1];
    if (last && last.commit === e.commit) last.entries.push(e);
    else groups.push({ commit: e.commit, entries: [e] });
  }
  return groups;
}

/**
 * Fill the Recently deleted section.
 * @param {HTMLElement} body
 * @param {{ current: () => boolean }} ctx
 */
export async function mount(body, ctx) {
  const view = { entries: [], hasMore: false, next: null, attempts: saveAttempts() };
  const list = el('div', { class: 'deleted-list' });
  const more = el('div', { class: 'deleted-more' });
  const status = el('div', { class: 'deleted-status', role: 'status' });

  const paint = () => {
    if (!view.entries.length) {
      setKids(list, emptyState({ icon: 'trash', title: 'Nothing deleted', message: 'No deleted recipes are waiting here. When a recipe is deleted, it can be brought back from this list.', headingLevel: 3 }));
      setKids(more);
      return;
    }
    setKids(list, groupByCommit(view.entries).map((g) => groupView(g)));
    setKids(more, view.hasMore ? button({ label: 'Show more', size: 'sm', variant: 'quiet', class: 'deleted-show-more', onClick: () => load(true) }) : null);
  };

  const groupView = (g) => {
    const rows = el('ul', { class: 'deleted-rows' }, g.entries.map((e) => el('li', {}, row(e, g.entries.length > 1))));
    if (g.entries.length === 1) return el('div', { class: 'deleted-group', dataset: { commit: g.commit } }, rows);
    const first = g.entries[0];
    const id = 'deleted-group-' + g.commit.slice(0, 12);
    return el('section', { class: 'deleted-group deleted-group-many', dataset: { commit: g.commit }, 'aria-labelledby': id },
      el('h3', { class: 'deleted-group-title', id }, `${plural(g.entries.length, 'recipe')} deleted together`),
      el('p', { class: 'muted small deleted-group-meta' }, fmtDateTime(first.deleted_at), ' · ', whoDeleted(first)),
      rows);
  };

  const row = (e, inGroup) => {
    const title = e.title || e.path;
    const preview = button({ label: 'Preview', icon: 'eye', size: 'sm', class: 'deleted-preview', attrs: { 'aria-label': `Preview ${title}` }, onClick: () => openPreview(e) });
    const restore = button({ label: 'Restore', icon: 'refresh', size: 'sm', variant: 'primary', class: 'deleted-restore', attrs: { 'aria-label': `Restore ${title}` }, onClick: () => restoreFlow(e, restore) });
    return el('div', { class: 'deleted-row', dataset: { commit: e.commit, path: e.path } },
      el('div', { class: 'deleted-what' },
        el('span', { class: 'deleted-title' }, title),
        inGroup ? null : el('span', { class: 'deleted-meta muted small' }, el('span', {}, fmtDateTime(e.deleted_at)), ' · ', el('span', { class: 'deleted-who' }, icon('user', { size: 'sm' }), whoDeleted(e))),
        e.picture_count ? el('span', { class: 'deleted-pics muted small' }, plural(e.picture_count, 'picture')) : null),
      el('div', { class: 'deleted-actions btn-row' }, preview, restore));
  };

  async function load(older) {
    setKids(status, busyLine(older ? 'Loading more…' : 'Loading deleted recipes…'));
    const q = `?limit=${PAGE}` + (older && view.next ? '&before=' + encodeURIComponent(view.next) : '');
    try {
      const r = await api('/api/admin/deleted' + q);
      if (!ctx.current()) return;
      const got = (r && r.recipes) || [];
      view.entries = older ? view.entries.concat(got) : got;
      view.hasMore = !!(r && r.has_more);
      view.next = (r && r.next_before) || null;
      setKids(status);
      paint();
      if (older && got.length) list.querySelector(`.deleted-row[data-commit="${CSS.escape(got[0].commit)}"][data-path="${CSS.escape(got[0].path)}"] .deleted-preview`)?.focus();
    } catch (e) {
      if (!ctx.current()) return;
      setKids(status, errorBanner(e, ' ', button({ label: 'Try again', size: 'sm', onClick: () => load(older) })));
    }
  }

  /** The recipe as it was before it was deleted, in a sheet, with Restore. */
  async function openPreview(e) {
    const box = el('div', { class: 'deleted-preview-box stack' }, busyLine('Loading the recipe…'));
    const ctl = sheet({ title: e.title || e.path, size: 'wide', class: 'deleted-sheet', body: box });
    let p;
    try {
      p = await api(`/api/admin/deleted/preview?commit=${encodeURIComponent(e.commit)}&path=${encodeURIComponent(e.path)}`);
    } catch (err) {
      if (box.isConnected) setKids(box, errorBanner(err));
      return;
    }
    if (!box.isConnected) return;
    const gone = goneOf(p);
    const sheetStatus = el('div', { class: 'deleted-status' });
    const restore = button({ label: 'Restore this recipe', icon: 'refresh', variant: 'primary', size: 'sm', class: 'deleted-restore', onClick: () => restoreFlow(e, restore, { ctl, status: sheetStatus }) });
    const recipe = el('div');
    renderRecipeBody(p, recipe, { recipeId: p.id, recipeTitle: p.title, headingLevel: 4 });
    setKids(box,
      el('p', { class: 'muted small' }, `Deleted ${fmtDateTime(e.deleted_at)} · ${whoDeleted(e)}. This is the recipe as it was just before.`),
      sheetStatus,
      el('div', { class: 'btn-row' }, restore),
      gone.length ? banner({ kind: 'info', message: `${plural(gone.length, 'picture')} of this recipe ${gone.length === 1 ? 'is' : 'are'} no longer in the collection. Restoring brings back what the recipe repository still has.` }) : null,
      el('h3', { class: 'deleted-preview-title' }, p.title || e.title),
      p.description ? el('p', { class: 'muted' }, p.description) : null,
      recipe);
  }

  /** Ask for another file name when the old one is taken. Resolves to the new path, or null. */
  function askNewPath(e) {
    const stem = e.path.replace(/\.cook$/, '');
    const name = input({ name: 'new-path', value: stem + '-restored', autocomplete: 'off', spellcheck: 'false', autocapitalize: 'none' });
    const f = field({ label: 'New file name', control: name, hint: 'Letters, digits, hyphens; a folder may come first, like desserts/apple-pie. ".cook" is added.' });
    let ctl;
    const ok = button({ label: 'Restore', variant: 'primary', type: 'submit' });
    const cancel = button({ label: 'Cancel', onClick: () => ctl.close(null) });
    const form = el('form', { class: 'stack', novalidate: true },
      el('p', {}, `Another recipe now uses the file name of “${e.title || e.path}”. Restore it under a new name?`), f);
    const submit = (ev) => {
      ev && ev.preventDefault();
      const v = name.value.trim().replace(/^\/+/, '').replace(/\.cook$/i, '');
      if (!v) { f.setError('Enter a file name.'); name.focus(); return; }
      if (v.split('/').some((c) => !c || c.startsWith('.') || c.includes('\\'))) { f.setError('That is not a usable file name.'); name.focus(); return; }
      ctl.close(v + '.cook');
    };
    form.addEventListener('submit', submit);
    ok.addEventListener('click', submit);
    ctl = dialog({ title: 'The name is taken', body: form, actions: [cancel, ok], initialFocus: name });
    name.select();
    return ctl.closed.then((v) => (typeof v === 'string' ? v : null));
  }

  /**
   * Ask, then restore with an idempotency key that stays the same across retries of the same
   * request. `path_taken` asks for a new name; `missing_pictures` asks whether to restore without
   * the lost pictures. Success takes the recipe out of the list and says where it is.
   */
  async function restoreFlow(e, btn, where = {}) {
    const title = e.title || e.path;
    const pics = e.picture_count ? ` Its pictures come back with it where the recipe repository still has them.` : '';
    if (!(await confirmDialog({ title: 'Restore this recipe?', message: `“${title}” is saved again as a new change. Nothing in the history is lost.${pics}`, confirmLabel: 'Restore' }))) return;
    const out = where.status || status;
    let newPath = null, drop = false;
    const send = () => {
      const key = view.attempts.keyFor(['undelete', e.commit, e.path, newPath || '', drop].join(':'));
      const req = WriteContract.request({ method: 'POST', key });
      return api('/api/admin/deleted/restore', { ...req, body: { commit: e.commit, path: e.path, ...(newPath ? { new_path: newPath } : {}), ...(drop ? { drop_missing_pictures: true } : {}) } });
    };
    setKids(out);
    for (;;) {
      setBusy(btn, true, 'Restoring…');
      try {
        const res = await send();
        view.attempts.done();
        setBusy(btn, false);
        done((res && res.data) || {});
        return;
      } catch (err) {
        setBusy(btn, false);
        const x = (err && err.data && err.data.error) || {};
        if (err.status === 409 && x.reason === 'path_taken') {
          view.attempts.done();
          const p = await askNewPath(e);
          if (!p) return;
          newPath = p;
          continue;
        }
        if (err.status === 422 && x.code === 'missing_pictures') {
          view.attempts.done();
          const lost = x.pictures || [];
          if (!(await confirmDialog({
            title: 'Some pictures are lost',
            message: `${plural(lost.length, 'picture')} of this recipe ${lost.length === 1 ? 'is' : 'are'} no longer anywhere in the recipe repository. Restore the recipe without ${lost.length === 1 ? 'it' : 'them'}?`,
            confirmLabel: 'Restore without them',
          }))) return;
          drop = true;
          continue;
        }
        failed(err, out);
        return;
      }
    }

    function done(data) {
      const n = (data.restored_pictures || []).filter((p) => !/\.thumb\./.test(p)).length;
      const dropped = (data.dropped_pictures || []).length;
      const at = data.path && data.path !== e.path ? ` as ${data.path}` : '';
      const ref = data.id || data.path;
      toast(`Restored “${title}”${at}.` + (n ? ` ${plural(n, 'picture')} brought back.` : '') + (dropped ? ` ${plural(dropped, 'lost picture')} left out.` : ''),
        ref ? { action: { label: 'Open', onClick: () => { location.hash = link.recipe(ref); } } } : {});
      if (where.ctl) where.ctl.close();
      state.dataChanged();
      if (!ctx.current()) return;
      view.entries = view.entries.filter((x) => !(x.commit === e.commit && x.path === e.path));
      paint();
      (list.querySelector('.deleted-preview') || body.querySelector('h2'))?.focus();
    }
  }

  function failed(err, out) {
    if (!out.isConnected) return;
    const kind = WriteContract.classify(err);
    if (kind === 'remote_busy' || kind === 'not_saved' || kind === 'outcome_unknown' || kind === 'unconfirmed') {
      setKids(out, banner({ kind: 'error', title: 'Not restored', message: (err.message || 'The server did not confirm the restore.') + ' Trying again is safe: it cannot be saved twice.' }));
    } else {
      view.attempts.done();
      setKids(out, err.status === 404 ? banner({ kind: 'error', title: 'Not restored', message: describeError(err) }) : errorBanner(err));
    }
  }

  setKids(body,
    el('p', { class: 'set-lead' }, 'Recipes that were deleted and are still gone, newest first. Restoring one saves it again as a new change, so nothing in the history is lost.'),
    status, list, more);
  await load(false);
}

/** Paths of the recipe's pictures that are not in the collection now (`available: false`). */
function goneOf(p) {
  const refs = [p.image, ...(p.images || []), ...(p.steps || []).flatMap((s) => s.images || [])].filter(Boolean);
  return [...new Set(refs.filter((x) => x.available === false).map((x) => x.path))];
}
