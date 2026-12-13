// "Keep these weights" on the recipe page (views/recipe-weights.js calls openKeep): a sheet that
// writes the amounts shown by weight into the recipe itself, or hands them to the new-recipe
// editor as a copy. Modelled on "Replace the original" of a variation used once
// (views/recipe-once-replace.js), whose diff and source helpers it uses.
//
// The new file is the conversion's `cook_as_written`, as the server answered it: the recipe's file
// exactly as stored with only the converted ingredient tokens rewritten (the server checks that
// nothing else changed). Each estimate keeps the volume it replaced as its note
// (`@flour{250%g}(2 cups)`). Front matter, `>>` lines, comments, step pictures, notes and every other
// amount stay as they are, so no step picture can be lost. The sheet says so in plain words and
// shows the line diff. Without `cook_as_written` (null: the server could not edit the file that way)
// there is no Replace: one sentence says why, and a copy can still be saved.
//
// Replace (needs `can.modify`) is PUT /api/recipes/{id} under the write contract: the revision of
// the recipe as the page loaded it, an idempotency key per attempt, every outcome handled; the body
// is `{ cook, converted_to_weights: true }`, which names the commit ("Convert recipe amounts to
// weights: …"). The current version stays in the recipe's history. "Save as a copy" (needs
// `can.add`) opens the editor with the body of the converted text (`cook_as_written`, else the
// server's rewritten `cook`), titled "<title> (by weight)": a copy, not a variation (no
// `adapted_from`). Nothing is kept in the browser.

import { el, setKids } from '../core/dom.js';
import { api, WriteContract, saveAttempts } from '../core/api.js';
import { link, navigate, reload } from '../core/router.js';
import { splitCook } from '../core/cooktext.js';
import { shortSha } from '../core/format.js';
import { sheet, button, banner, errorBanner, busyLine, setBusy, toast } from '../core/ui.js';
import * as state from '../core/state.js';
import { lineDiff, sourceAndAuthor } from './recipe-once-replace.js';
import { diffView } from './recipe-history.js';

/**
 * The new text of the recipe with the amounts by weight: the server's `cook_as_written` as it is
 * (the whole file), or null when the server did not answer one.
 * @param {object} r recipe detail as the page loaded it
 * @param {object} res the conversion (core/weights.js convert)
 * @returns {{ text: string, changed: boolean } | null}
 */
export function keptText(r, res) {
  const text = res && typeof res.cook_as_written === 'string' ? res.cook_as_written : null;
  if (text == null) return null;
  return { text, changed: text !== String(r.cook_source || '') };
}

/**
 * An example of a kept estimate from the conversion, as the recipe would read: "250 g flour (2 cups)";
 * null when nothing was estimated.
 * @param {object} res the conversion
 * @returns {string|null}
 */
export function estimateExample(res) {
  const row = (res && res.ingredients || []).find((i) => i.weight && i.weight.estimate && i.weight.from_quantity != null);
  if (!row) return null;
  const amount = [row.scaled_quantity, row.scaled_unit].filter(Boolean).join(' ');
  const from = [row.weight.from_quantity, row.weight.from_unit].filter(Boolean).join(' ');
  return `${amount} ${row.name} (${from})`;
}

/**
 * Open the sheet.
 * @param {{ r: object, res: object, onReplaced?: () => void }} opts `r`: the recipe as the page
 *   loaded it; `res`: the conversion shown; `onReplaced`: after a successful Replace
 * @returns {ReturnType<typeof sheet>}
 */
export function openKeep({ r, res, onReplaced }) {
  const title = String(r.title || 'this recipe').trim();
  const cook = String(r.cook_source || '').replace(/\r\n/g, '\n');
  const result = keptText(r, res);
  const mayReplace = state.can('modify');
  const mayCopy = state.can('add');
  // Replace only with a text the server vouched for
  const canReplace = mayReplace && !!result;
  const status = el('div', { class: 'weights-keep-status' });
  let ctl;
  const cancel = button({ label: 'Cancel', onClick: () => ctl.close(false) });
  const copy = mayCopy ? button({ label: 'Save as a copy', icon: 'plus', class: 'weights-keep-copy', onClick: () => saveCopy() }) : null;
  const replace = canReplace ? button({ label: 'Replace', icon: 'refresh', variant: 'danger', class: 'weights-keep-go', onClick: () => save() }) : null;
  if (replace) replace.hidden = !result.changed;

  const example = estimateExample(res);
  const body = el('div', { class: 'weights-keep stack' },
    canReplace ? el('p', {}, `The amounts of “${title}” are written by weight, as shown on the page. Nothing else in the recipe changes.`)
      : mayCopy ? el('p', {}, `A copy of “${title}” is made with the amounts by weight, as shown on the page.`) : null,
    mayReplace && !result
      ? el('p', { class: 'weights-keep-nofile' }, `The amounts could not be written into this recipe’s file without changing other parts of it${mayCopy ? ', so you can save a copy instead' : ''}.`)
      : null,
    example ? el('p', {}, `Each estimate keeps the volume it replaced as a note, as in “${example}”. Estimates depend on how a cup is filled.`) : null,
    result ? el('h3', { class: 'weights-keep-heading' }, 'Changes') : null,
    result ? el('div', { class: 'weights-keep-diff' }, diffView(lineDiff(cook, result.text.replace(/\r\n/g, '\n')),
      { label: 'Changes to the recipe text: lines starting with + are added, with − removed', empty: 'Nothing changes in the recipe text.', meta: false })) : null,
    result && !result.changed ? banner({ kind: 'info', message: 'Nothing changes in this recipe.' }) : null,
    canReplace ? el('p', { class: 'muted small' }, 'The current version stays in the recipe’s history and can be restored from there.') : null);
  ctl = sheet({
    title: mayReplace ? `Keep the weights of “${title}”` : `Copy “${title}” by weight`, size: 'wide', class: 'weights-keep-sheet',
    body: [body, status], actions: [el('div', { class: 'btn-row' }, cancel, copy, replace)], initialFocus: cancel,
  });

  const attempts = saveAttempts();
  const revision = WriteContract.revisionOf(r);
  return ctl;

  /** The editor with the converted text, as a new recipe (not a variation). */
  function saveCopy() {
    const sa = sourceAndAuthor(r);
    const text = r.servings_text != null ? String(r.servings_text).trim() : '';
    ctl.close(false);
    state.setPendingDraft({
      method: 'scaled', byWeight: true, scaled: false, sourceLabel: `“${title}”`,
      warnings: [res.weights?.disclaimer].filter(Boolean),
      draft: {
        title: `${title} (by weight)`,
        body: splitCook(result ? result.text : String(res.cook || '')),
        servings: r.servings != null ? String(r.servings) : '',
        servings_text: text && !/^\d+(\.\d+)?$/.test(text) ? text : null,
        description: r.description || '', source: sa.source, author: sa.author, tags: r.tags || [], categories: r.categories || [],
      },
    });
    navigate(link.add('type'));
  }

  async function save() {
    const key = attempts.keyFor('weights:' + r.id + ':' + revision + ':' + result.text);
    setKids(status);
    setBusy(replace, true, 'Replacing…');
    if (copy) copy.disabled = true;
    const req = WriteContract.request({ method: 'PUT', revision, key, body: { cook: result.text, converted_to_weights: true } });
    try {
      const out = await api('/api/recipes/' + encodeURIComponent(r.id), req);
      done(WriteContract.outcome(out.status, out.data));
    } catch (e) {
      await failed(e, key);
    }
  }

  function done(out) {
    attempts.done();
    const bad = out && out.indexable === false;
    toast(bad
      ? `Saved “${title}” by weight, but the recipe cannot be shown: the saved file could not be read.`
      : `“${title}” is now written by weight. The earlier version is in History.`, bad ? { kind: 'error' } : {});
    ctl.close(true);
    state.dataChanged();
    if (onReplaced) onReplaced();
  }

  async function failed(e, key) {
    if (!status.isConnected) return;
    const stop = (msg, actions) => {
      setBusy(replace, false); replace.hidden = true;
      if (copy) copy.disabled = false;
      cancel.querySelector('span').textContent = 'Close';
      setKids(status, banner({ kind: 'error', title: 'Not replaced', message: msg, actions }));
    };
    const retry = (msg) => {
      setBusy(replace, false);
      if (copy) copy.disabled = false;
      setKids(status, banner({ kind: 'error', title: 'Not replaced', message: msg }));
    };
    const kind = WriteContract.classify(e);
    if (kind === 'revision_mismatch') {
      attempts.done();
      const now = WriteContract.currentRevision(e);
      stop(`“${title}” was changed since this page was loaded${now ? ` (it is now at version ${shortSha(now)})` : ''}. Nothing was saved. Reload the page to see the current version, then show it by weight again.`,
        [button({ label: 'Reload', icon: 'refresh', size: 'sm', onClick: () => { ctl.close(false); reload(); } })]);
    } else if (kind === 'deleted') {
      attempts.done();
      stop(`“${title}” was deleted by someone else.${copy ? ' You can still save it as a copy.' : ''}`);
    } else if (kind === 'remote_busy') {
      retry('The recipe repository kept changing while saving. Nothing was saved; trying again is safe.');
    } else if (kind === 'not_saved') {
      retry((e.message || 'The server did not save it.') + ' Trying again is safe: it repeats the same request.');
    } else if (kind === 'outcome_unknown' || kind === 'unconfirmed') {
      setKids(status, busyLine('The server did not confirm the save. Checking whether it was saved…'));
      const st = await WriteContract.resolve(key, () => status.isConnected);
      if (!status.isConnected) return;
      if (st.status === 'saved') {
        setBusy(replace, false);
        done({ indexable: true });
        return;
      }
      retry(st.status === 'not_saved'
        ? 'Trying again is safe: it repeats the same request.'
        : 'Not known yet whether it was saved: the recipe repository cannot be reached right now. Trying again is safe: the server recognises the same request and will not save it twice.');
    } else {
      if (kind !== 'error' || e.status !== 401) attempts.done();
      setBusy(replace, false);
      if (copy) copy.disabled = false;
      setKids(status, errorBanner(e));
    }
  }
}
