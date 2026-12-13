// What Home's select mode loads on first use (views/home.js):
// the download of the chosen recipes (POST /api/backup/export with { recipes }, the backup archive
// with only those recipes and their pictures) and the Remove dialog.
//
// The Remove dialog is the server's preview (POST /api/remove with `preview: true`): the recipes
// that would go, how many pictures go with them, the references that name no recipe, and the
// warnings about recipes that stay (they use a removed recipe as an ingredient, or are a variation
// of one). "Download these first" saves the archive of the recipes that would go. The confirm
// button names the count and sends the preview's token with an Idempotency-Key (the same key
// while the preview is the same, so a retry after a lost answer is not a second removal). A 409
// `target_set_changed` says what changed and offers "Check again", a new preview.

import { el, setKids } from '../core/dom.js';
import { api, apiDownload, newIdempotencyKey } from '../core/api.js';
import { dialog, button, banner, errorBanner, busyLine, setBusy, toast, announce } from '../core/ui.js';
import { plural } from '../core/format.js';

/** Save a file the page received: a link to the blob, clicked, then let go. */
function save(blob, name) {
  const url = URL.createObjectURL(blob);
  const a = el('a', { href: url, download: name || 'simmer-recipes.zip' });
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
}

/**
 * Download the backup archive of these recipes (`items`: `{ id, title }`). `btn` is busy while
 * the archive is made; a failure is shown in `slot`.
 * @param {{ id: string, title: string }[]} items
 * @param {HTMLButtonElement} btn
 * @param {HTMLElement} slot
 */
export async function exportRecipes(items, btn, slot) {
  if (!items.length || btn.disabled) return;
  setKids(slot);
  setBusy(btn, true, 'Preparing…');
  try {
    const { blob, name } = await apiDownload('/api/backup/export', { recipes: items.map((i) => i.id) });
    save(blob, name);
    toast(`${plural(items.length, 'recipe')} downloaded.`);
  } catch (e) {
    if (e.aborted) return;
    setKids(slot, errorBanner(e, ' Nothing was downloaded.'));
  } finally {
    if (btn.isConnected) setBusy(btn, false);
  }
}

/** "Select all" could not ask for the list: said in `slot`. */
export function selectFailed(e, slot) {
  setKids(slot, errorBanner(e, ' Nothing more was selected.'));
}

/** The words for one warning: who stays, and how it points at the one that goes. */
function warningText(w) {
  return w.kind === 'variation'
    ? `${w.title} is a variation of ${w.target_title || w.target_path}.`
    : `${w.title} uses ${w.target_title || w.target_path} as an ingredient.`;
}

/**
 * The Remove dialog for these recipes. `onRemoved()` runs after a removal (the dialog is closed
 * by then).
 * @param {{ id: string, title: string }[]} items
 * @param {{ onRemoved: () => void }} opts
 */
export function openRemove(items, { onRemoved }) {
  const refs = items.map((i) => i.id);
  const msg = el('div', { class: 'remove-msg' });
  const content = el('div', { class: 'remove-content stack' });
  const cancel = button({ label: 'Cancel', onClick: () => ctl.close(false) });
  const confirm = button({ label: 'Remove', icon: 'trash', variant: 'danger', onClick: go });
  confirm.disabled = true;
  const ctl = dialog({
    title: `Remove ${plural(items.length, 'recipe')}?`,
    body: el('div', { class: 'remove-dialog stack' }, msg, content),
    actions: [cancel, confirm],
    size: 'wide',
    initialFocus: cancel,
    class: 'dialog-remove',
  });
  /** The preview shown: its token, the recipes that go (path -> title), and the key for its removal. */
  let shown = null;

  async function preview() {
    shown = null;
    confirm.disabled = true;
    setKids(msg);
    setKids(content, busyLine('Checking what would be removed…'));
    let p;
    try {
      p = await api('/api/remove', { method: 'POST', body: { recipes: refs, preview: true } });
    } catch (e) {
      if (!ctl.isOpen()) return;
      setKids(content, errorBanner(e, ' Nothing was removed.', button({ label: 'Try again', icon: 'refresh', size: 'sm', onClick: preview })));
      return;
    }
    if (!ctl.isOpen()) return;
    const d = p.detail || {};
    const going = new Map();
    for (const r of d.recipes || []) if (r.status === 'remove' && r.path && !going.has(r.path)) going.set(r.path, r);
    const missing = (d.recipes || []).filter((r) => r.status === 'error');
    const n = going.size;
    const pictures = (d.pictures || []).filter((x) => !/\.thumb\.[a-z]+$/.test(x)).length;
    const warnings = d.warnings || [];
    shown = { token: p.preview_token, going, key: newIdempotencyKey() };

    ctl.setTitle(n ? `Remove ${plural(n, 'recipe')}?` : 'Nothing to remove');
    confirm.querySelector(':scope > span').textContent = n ? `Remove ${plural(n, 'recipe')}` : 'Remove';
    confirm.disabled = !n;
    const download = button({ label: 'Download these first', icon: 'download', size: 'sm', onClick: () => exportRecipes([...going.values()], download, msg) });
    setKids(content,
      n ? el('p', {}, n === 1 ? 'This recipe will be removed:' : `These ${n} recipes will be removed:`) : el('p', {}, 'None of the chosen recipes is in the collection any more.'),
      n ? el('ul', { class: 'remove-list', 'aria-label': 'Recipes to remove' }, [...going.values()].map((r) =>
        el('li', {}, el('span', { class: 'remove-title' }, r.title || r.path), ' ', el('span', { class: 'muted small' }, r.path)))) : null,
      pictures ? el('p', {}, `${plural(pictures, 'picture')} that no other recipe uses ${pictures === 1 ? 'goes' : 'go'} with them.`) : null,
      d.pictures_kept_reason ? el('p', { class: 'muted small' }, `The pictures stay for now: ${d.pictures_kept_reason}.`) : null,
      missing.length ? banner({ kind: 'info', title: `${plural(missing.length, 'chosen recipe')} could not be found`, message: [
        'Perhaps already removed. Nothing happens to them.',
        el('ul', { class: 'remove-missing' }, missing.map((r) => el('li', {}, r.reference))),
      ] }) : null,
      warnings.length ? banner({ kind: 'warn', title: warnings.length === 1 ? 'A recipe that stays points to one of these' : 'Recipes that stay point to these', message: [
        el('ul', { class: 'remove-warnings' }, warnings.map((w) => el('li', {}, warningText(w)))),
        'They stay as they are. You can still remove the recipes.',
      ] }) : null,
      n ? el('div', { class: 'remove-keep' },
        el('p', { class: 'muted small' }, 'This cannot be undone here. To keep a copy, download these recipes first; Import takes the file back.'),
        el('div', { class: 'btn-row' }, download)) : null);
    announce(n ? `${plural(n, 'recipe')} can be removed.` : 'Nothing to remove.');
  }

  async function go() {
    if (!shown || confirm.disabled) return;
    const { token, going, key } = shown;
    setKids(msg);
    setBusy(confirm, true, 'Removing…');
    cancel.disabled = true;
    let r;
    try {
      r = await api('/api/remove', { method: 'POST', body: { recipes: refs, preview_token: token }, headers: { 'idempotency-key': key } });
    } catch (e) {
      cancel.disabled = false;
      setBusy(confirm, false);
      if (!ctl.isOpen()) return;
      if (e.status === 409 && e.data?.error?.reason === 'target_set_changed') {
        changed(e.data.error, going);
        return;
      }
      setKids(msg, errorBanner(e, ' Nothing was removed.'));
      return;
    }
    ctl.close(true);
    toast(`${plural(r.removed ?? going.size, 'recipe')} removed.`);
    onRemoved();
  }

  /** The collection moved since the preview: what changed, and a new preview. */
  function changed(err, going) {
    const name = (p) => (going.get(p)?.title ? `${going.get(p).title} (${p})` : p);
    const lines = [
      ...(err.changed || []).map((c) => `${name(c.path)} was changed.`),
      ...(err.appeared || []).map((c) => `${name(c.path)} would now go as well.`),
      ...(err.disappeared || []).map((c) => `${name(c.path)} would no longer go.`),
    ];
    confirm.disabled = true;
    const again = button({ label: 'Check again', icon: 'refresh', size: 'sm', onClick: preview });
    setKids(msg, banner({ kind: 'warn', title: 'The recipes changed since this list was made', message: [
      'Nothing was removed. Check again to see what would be removed now.',
      lines.length ? el('ul', { class: 'remove-changes' }, lines.map((l) => el('li', {}, l))) : null,
    ], actions: [again] }));
    again.focus();
  }

  preview();
  return ctl;
}
