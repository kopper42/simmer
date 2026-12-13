// "Add a note" on the recipe page: a logged-in reader writes a remark without opening the editor.
// The server appends it as a `>` line, with the date and the user's name, to a "Notes" section at
// the end of the recipe file (POST /api/recipes/{id}/notes, src/recipe_note.rs). No revision is
// sent: a note goes onto whatever the file is now. A note is removed or reworded by editing the
// recipe. Retries of the same text reuse one idempotency key, so a note is never added twice.

import { el, setKids } from '../core/dom.js';
import { api, WriteContract, saveAttempts, pollUntilIndexed } from '../core/api.js';
import { reload } from '../core/router.js';
import { button, banner, errorBanner, field, textarea, setBusy, toast } from '../core/ui.js';
import * as state from '../core/state.js';

/** The server's limit (recipe_note::NOTE_MAX_CHARS), counted after whitespace is collapsed. */
export const NOTE_MAX = 500;

/** Today in the reader's own time zone, as YYYY-MM-DD (the date written into the note). */
function localDate() {
  const d = new Date();
  const p = (n) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}`;
}

/** The note as the server will store it: one line, whitespace collapsed. */
const oneLine = (s) => s.replace(/\s+/g, ' ').trim();

/**
 * The control under the method: an "Add a note" button that opens a small form in place. Null
 * when it is not offered (the visitor may not add notes: `can.note`; or a recipe whose current
 * file the index cannot read).
 * @param {object} r recipe detail
 * @param {{ onSaved: (recipe: object) => void }} page `onSaved(recipe)`: show the page again with
 *   the recipe that now has the note
 * @returns {HTMLElement|null}
 */
export function noteAdder(r, page) {
  if (!state.can('note') || r.stale) return null;
  const box = el('section', { class: 'recipe-note-add no-print', 'aria-label': 'Add a note' });
  const attempts = saveAttempts();
  let draft = '';

  function closed() {
    const open = button({ label: 'Add a note', icon: 'note', size: 'sm', variant: 'quiet', class: 'recipe-note-open', onClick: () => { form(); } });
    setKids(box, open);
    return open;
  }

  function form() {
    const area = textarea({ rows: '3', maxlength: String(NOTE_MAX * 2), class: 'recipe-note-text', placeholder: 'What would you do differently next time?' }, draft);
    const count = el('span', { class: 'recipe-note-count muted xsmall', 'aria-live': 'polite' });
    const f = field({ label: 'Your note', control: area, hint: 'Everyone who opens this recipe sees it, with today’s date and your name. To change or remove a note later, edit the recipe.' });
    const status = el('div', { class: 'recipe-note-status' });
    const save = button({ label: 'Add note', variant: 'primary', size: 'sm', type: 'submit' });
    const cancel = button({ label: 'Cancel', size: 'sm', variant: 'quiet', onClick: () => { draft = ''; attempts.done(); closed().focus(); } });
    const paint = () => {
      const n = oneLine(area.value).length;
      draft = area.value;
      count.textContent = n > NOTE_MAX - 100 ? `${n} of ${NOTE_MAX} characters` : '';
      count.classList.toggle('is-over', n > NOTE_MAX);
    };
    area.addEventListener('input', () => { f.setError(null); paint(); });
    // Ctrl/Cmd+Enter saves, Escape closes an empty form
    area.addEventListener('keydown', (e) => {
      if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) { e.preventDefault(); node.requestSubmit(); }
      else if (e.key === 'Escape' && !oneLine(area.value)) { e.preventDefault(); cancel.click(); }
    });
    const node = el('form', { class: 'recipe-note-form stack-sm', novalidate: '' }, f, status,
      el('div', { class: 'btn-row recipe-note-actions' }, save, cancel, count));
    let busy = false;
    node.addEventListener('submit', async (e) => {
      e.preventDefault();
      if (busy) return;
      const text = oneLine(area.value);
      if (!text) { f.setError('Write the note first.'); area.focus(); return; }
      if (text.length > NOTE_MAX) { f.setError(`The note is ${text.length} characters long; the limit is ${NOTE_MAX}. Shorten it, or edit the recipe for longer text.`); area.focus(); return; }
      busy = true;
      setKids(status);
      setBusy(save, true, 'Adding…');
      area.readOnly = true;
      cancel.disabled = true;
      const key = attempts.keyFor(text);
      const idle = () => { busy = false; setBusy(save, false); area.readOnly = false; cancel.disabled = false; };
      try {
        const res = await api('/api/recipes/' + encodeURIComponent(r.id) + '/notes',
          { ...WriteContract.request({ method: 'POST', key }), body: { text, date: localDate() } });
        await saved(WriteContract.outcome(res.status, res.data), res.data && res.data.recipe);
      } catch (err) {
        if (!box.isConnected) return;
        const kind = WriteContract.classify(err);
        if (kind === 'outcome_unknown' || kind === 'unconfirmed') {
          setKids(status, banner({ kind: 'info', message: 'The server did not confirm the note. Checking whether it was saved…' }));
          const st = await WriteContract.resolve(key, () => box.isConnected);
          if (!box.isConnected) return;
          if (st.status === 'saved') { await saved({ pending: true, id: st.id, revision: st.revision }, null); return; }
          idle();
          setKids(status, banner({ kind: 'error', title: st.status === 'not_saved' ? 'Not added' : 'Not known yet',
            message: st.status === 'not_saved' ? 'The note was not saved. Adding it again is safe.'
              : 'It is not known yet whether the note was saved (the recipe repository cannot be reached). Adding it again is safe: it cannot be added twice.' }));
          return;
        }
        idle();
        if (kind === 'deleted' || err.status === 404) {
          attempts.done();
          setKids(status, banner({ kind: 'error', title: 'Not added', message: 'This recipe no longer exists.', actions: [button({ label: 'Reload', icon: 'refresh', size: 'sm', onClick: () => reload() })] }));
        } else if (kind === 'remote_busy' || kind === 'not_saved') {
          setKids(status, banner({ kind: 'error', title: 'Not added', message: err.message + ' Adding it again is safe.' }));
        } else if (err.status === 400) {
          attempts.done();
          f.setError(err.message);
          area.focus();
        } else {
          attempts.done();
          // a refusal (401, 403) takes this form away with the rule that changed: the message
          // goes to the page's own banner slot, which the page keeps when it is shown again
          const slot = err.status === 401 || err.status === 403 ? box.closest('.recipe-page')?.querySelector('.recipe-status') : null;
          setKids(slot || status, errorBanner(err));
        }
      }
    });

    /** The note is in the repository: show the recipe with it, waiting for the index if needed. */
    async function saved(out, recipe) {
      attempts.done();
      draft = '';
      const done = (fresh) => { toast('Your note was added.'); page.onSaved(fresh); };
      if (!out.pending && recipe && recipe.id) { done(recipe); return; }
      setKids(status, banner({ kind: 'ok', title: 'Saved. ', message: 'Your note is saved and shows here as soon as the recipe is indexed again.' }));
      const stillHere = () => box.isConnected;
      const found = await pollUntilIndexed(out.id || r.id, out.revision || null, stillHere, WriteContract.revisionOf(r));
      if (!stillHere()) return;
      if (found) done(found);
      else setKids(node, banner({ kind: 'ok', title: 'Saved. ', message: 'Indexing is taking longer than expected. Your note is saved and will show once indexing catches up. Do not add it again.' }));
    }

    setKids(box, node);
    paint();
    area.focus();
  }

  closed();
  return box;
}
