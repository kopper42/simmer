// Library (#/library, alias #/diagnostics): looking after the collection. Sync state from
// GET /api/sync/status, the files that could not be indexed (the old "Index diagnostics" page),
// "Backup and import" (Export backup and the way to Import: views/backup-actions.js) and, for admins only, the session controls
// (POST /api/sessions/revoke {uid}, POST /api/sessions/revoke-all), each behind a confirmation.
// Readable logged out, like the old diagnostics page. ctx.params.section is 'diagnostics' for
// the alias: the page then scrolls to that section.

import { el, setKids } from '../core/dom.js';
import { icon } from '../core/icons.js';
import { api, describeError } from '../core/api.js';
import * as state from '../core/state.js';
import { link } from '../core/router.js';
import { pageHead, banner, errorBanner, button, setBusy, input, field, confirmDialog, toast, loading, skeleton } from '../core/ui.js';
import { fmtDateTime, plural, shortSha } from '../core/format.js';
import { backupActions } from './backup-actions.js';

let unsubscribe = null;

/**
 * Show the library.
 * @param {{ main: HTMLElement, params: { section?: string }, query: object, current: () => boolean }} ctx
 */
export async function show(ctx) {
  const head = pageHead({ title: 'Library', back: { href: link.home(), label: 'All recipes' }, lead: 'Look after the collection: is it in sync, which files could not be read, and backups.' });
  const page = el('div', { class: 'page library' }, head);
  setKids(ctx.main, page);
  page.append(loading('Loading the sync state…',
    el('div', { class: 'card card-lg lib-section' }, skeleton('title'), skeleton('text', { lines: 3 })),
    el('div', { class: 'card card-lg lib-section' }, skeleton('title'), skeleton('block'))));

  let s, v;
  // the server version lives here (not in the footer everyone sees); missing it is not an error
  const version = api('/api/version').catch(() => null);
  try {
    s = await api('/api/sync/status');
    v = await version;
  } catch (e) {
    if (!ctx.current()) return;
    setKids(page, head, errorBanner(e, ' ', button({ label: 'Try again', icon: 'refresh', size: 'sm', onClick: () => show(ctx) })), downloadSection(), sessionsSection(ctx));
    return;
  }
  if (!ctx.current()) return;
  setKids(page, head, syncSection(s, v), diagnosticsSection(s), identitySection(s), downloadSection(), sessionsSection(ctx));

  // the session controls come and go with the admin session (log out in the menu, revoke all)
  if (unsubscribe) unsubscribe();
  let wasAdmin = JSON.stringify([state.can('admin'), state.can('add')]);
  unsubscribe = state.onSession(() => {
    if (!ctx.current()) { unsubscribe?.(); unsubscribe = null; return; }
    const now = JSON.stringify([state.can('admin'), state.can('add')]);
    if (now === wasAdmin) return;
    wasAdmin = now;
    // the backup section follows what the visitor may do too (the export with accounts, Import)
    const hadFocus = [...page.querySelectorAll('.lib-sessions, .lib-download')].some((x) => x.contains(document.activeElement));
    page.querySelector('.lib-sessions')?.remove();
    const old = page.querySelector('.lib-download');
    const fresh = downloadSection();
    if (old && fresh) old.replaceWith(fresh); else if (old) old.remove(); else if (fresh) page.append(fresh);
    if (hadFocus) page.querySelector('h1')?.focus({ preventScroll: true });
    const sec = sessionsSection(ctx);
    if (sec) page.append(sec);
  });

  if (ctx.params.section === 'diagnostics') {
    // after the router has scrolled to the top and focused the h1
    setTimeout(() => {
      if (!ctx.current()) return;
      const h = page.querySelector('#lib-diagnostics-title');
      if (!h) return;
      h.scrollIntoView({ block: 'start' });
      h.focus({ preventScroll: true });
    }, 0);
  }
}

/** Stop following the session when the page is left. */
export function leave() {
  if (unsubscribe) { unsubscribe(); unsubscribe = null; }
  return true;
}

function section(id, title, ...kids) {
  return el('section', { class: ['card', 'card-lg', 'lib-section', 'lib-' + id], 'aria-labelledby': `lib-${id}-title` },
    el('h2', { id: `lib-${id}-title`, tabindex: '-1' }, title), kids);
}

// ---- sync state ----------------------------------------------------------------------------

function syncSection(s, v) {
  const unreachable = s.remote_reachable === false || !!s.remote_unreachable_since;
  const failed = s.last_sync_ok === false;
  const [tone, headline, line] = failed ? ['bad', 'Last sync failed', 'The recipes shown are from the last successful sync.']
    : unreachable ? ['bad', 'Remote unreachable', 'Recipes stay readable from the last copy. Saving changes fails until the repository can be reached.']
    : s.indexing_pending ? ['pending', 'Indexing pending', 'Indexing is catching up with the latest repository changes.']
    : s.in_sync === false ? ['pending', 'Not in sync', 'The index is behind the repository. It catches up at the next sync.']
    : ['ok', 'In sync', 'Every change in the repository is in the collection.'];

  const notes = [];
  if (unreachable) {
    const since = fmtDateTime(s.remote_unreachable_since);
    notes.push(banner({
      kind: 'warn', title: since ? `The recipe repository cannot be reached since ${since}.` : 'The recipe repository cannot be reached.',
      message: [s.remote_error ? el('span', { class: 'lib-error-text' }, s.remote_error) : null,
        el('span', {}, (s.remote_error ? ' ' : '') + 'Reading works. Saving, editing and deleting fail until it is back; the server keeps trying.')],
    }));
  }
  if (failed && s.last_sync_error) notes.push(banner({ kind: 'error', role: null, title: 'The last sync failed.', message: el('span', { class: 'lib-error-text' }, s.last_sync_error) }));
  if (s.indexing_pending && (failed || unreachable)) notes.push(banner({ kind: 'info', message: 'Indexing is catching up with the latest repository changes.' }));

  const facts = [
    ['Repository', s.repo ? `${s.repo}${s.branch ? ' (' + s.branch + ')' : ''}` : null],
    ['Recipes', s.recipes != null ? plural(s.recipes, 'recipe') + (s.stale_recipes ? `, ${s.stale_recipes} stale` : '') : null],
    ['Last sync', s.last_sync_at ? fmtDateTime(s.last_sync_at) : 'Not yet'],
    ['Last successful sync', s.last_successful_sync_at && (failed || unreachable) ? fmtDateTime(s.last_successful_sync_at) : null],
    ['Indexed version', s.indexed_head ? el('code', {}, shortSha(s.indexed_head)) : null],
    ['Checks for changes', s.poll_interval_secs ? everyText(s.poll_interval_secs) : null],
    ['Simmer version', v?.version ? v.version + (v.commit_short ? ` (${v.commit_short})` : '') : null],
  ].filter(([, v]) => v != null && v !== '');

  return section('sync', 'Sync',
    el('div', { class: ['sync-state', 'is-' + tone] },
      el('span', { class: 'sync-badge', 'aria-hidden': 'true' }, icon(tone === 'ok' ? 'check' : tone === 'pending' ? 'refresh' : 'alert')),
      el('div', { class: 'stack-xs' }, el('p', { class: 'sync-headline' }, headline), el('p', { class: 'muted' }, line))),
    notes.length ? el('div', { class: 'stack-sm' }, notes) : null,
    el('dl', { class: 'lib-facts' }, facts.map(([k, v]) => el('div', {}, el('dt', {}, k), el('dd', {}, v)))));
}

function everyText(secs) {
  if (secs % 3600 === 0) return secs === 3600 ? 'Every hour' : `Every ${secs / 3600} hours`;
  if (secs % 60 === 0) return secs === 60 ? 'Every minute' : `Every ${secs / 60} minutes`;
  return `Every ${secs} seconds`;
}

// ---- files that could not be indexed -------------------------------------------------------

function diagnosticsSection(s) {
  const list = s.diagnostics || [];
  if (!list.length) {
    return section('diagnostics', 'Files that could not be indexed',
      el('p', { class: 'lib-all-good' }, icon('check-circle'), el('span', {}, 'Every file in the repository is indexed.')));
  }
  const rows = list.map((d) => el('tr', {},
    el('td', { dataset: { label: 'File' } },
      d.has_stale_row ? el('a', { href: link.recipe(d.path), class: 'diag-file' }, d.path) : el('span', { class: 'diag-file' }, d.path),
      d.has_stale_row ? el('div', { class: 'muted xsmall' }, 'older version shown (stale)') : null),
    el('td', { dataset: { label: 'Problem' } }, d.message),
    el('td', { dataset: { label: 'Version' } }, d.blob_sha ? el('code', { title: d.blob_sha }, shortSha(d.blob_sha)) : '–'),
    el('td', { dataset: { label: 'Since' } }, fmtDateTime(d.recorded_at))));
  return section('diagnostics', 'Files that could not be indexed',
    el('p', { class: 'muted' }, `${plural(list.length, 'file')} in the repository could not be indexed. Where an older readable version exists it is still shown, marked stale. Fix the file in the repository to clear the entry.`),
    el('div', { class: 'diag-wrap' },
      el('table', { class: 'table diag' },
        el('caption', { class: 'vh' }, 'Files that could not be indexed'),
        el('thead', {}, el('tr', {}, ['File', 'Problem', 'Version', 'Since'].map((h) => el('th', { scope: 'col' }, h)))),
        el('tbody', {}, rows))));
}

// ---- recipe id problems (identity_diagnostics) ----------------------------------------------

const ID_CLASS = {
  id_conflict: 'Same id in several files',
  id_shadowed: 'Id belongs to a moved recipe',
  id_invalid: 'Id cannot be used',
  moved_unnormalised: 'Moved; old links no longer work',
};

/**
 * Findings about recipe ids (GET /api/sync/status `identity_diagnostics`), shown only when there
 * are any. A conflict comes as one row per file with the same message: shown once, naming every
 * file. Every file stays readable by its path, so each one links to its recipe.
 */
function identitySection(s) {
  const list = Array.isArray(s.identity_diagnostics) ? s.identity_diagnostics : [];
  if (!list.length) return null;
  const seen = new Map();
  for (const d of list) {
    const k = `${d.class}\n${d.message}`;
    if (!seen.has(k)) seen.set(k, d);
  }
  const items = [...seen.values()].map((d) => {
    const paths = d.paths && d.paths.length ? d.paths : [d.path];
    const sev = d.severity === 'error' ? 'error' : d.severity === 'info' ? 'info' : 'warning';
    return el('li', { class: ['id-diag', 'is-' + sev] },
      el('div', { class: 'id-diag-head' },
        el('span', { class: ['tag', 'id-diag-sev', 'is-' + sev] }, sev === 'error' ? 'Error' : sev === 'info' ? 'Note' : 'Warning'),
        el('span', { class: 'id-diag-kind' }, ID_CLASS[d.class] || d.class)),
      el('ul', { class: 'id-diag-files' }, paths.map((p) => el('li', {},
        el('a', { href: link.recipe(p), class: 'diag-file' }, p),
        d.winner && d.winner === p && paths.length > 1 ? el('span', { class: 'muted xsmall' }, ' keeps the id') : null))),
      el('p', { class: 'id-diag-msg muted small' }, d.message));
  });
  return section('identity', 'Recipe id problems',
    el('p', { class: 'muted' }, 'These recipes are shown and can be edited, but links that use their id may not lead to them. The server reports how to repair each one.'),
    el('ul', { class: 'id-diags' }, items));
}

// ---- download ------------------------------------------------------------------------------

function downloadSection() {
  // Export backup and Import (docs/BACKUP.md), for whoever may read or add. The same controls are
  // in Settings, Backup, which only an administrator can open.
  const blocks = backupActions();
  if (!blocks.length) return null;
  return section('download', 'Backup and import', el('div', { class: 'backup-blocks' }, blocks));
}

// ---- sessions (admins only) ----------------------------------------------------------------

function sessionsSection(ctx) {
  // ending sessions is in the access group `admin`
  if (!state.can('admin')) return null;

  // revoke one user's sessions
  const uid = input({ name: 'uid', autocomplete: 'off', autocapitalize: 'none', spellcheck: 'false' });
  const uidField = field({ label: 'User name', control: uid, hint: 'Ends every session of this user on every device. They can log in again.' });
  const oneBtn = button({ label: 'Revoke sessions', type: 'submit', variant: 'danger' });
  const oneErr = el('div', { class: 'lib-inline-error' });
  const oneForm = el('form', { class: 'lib-revoke-one', novalidate: true, 'aria-label': "Revoke one user's sessions" },
    el('div', { class: 'lib-revoke-row' }, uidField, oneBtn), oneErr);
  uid.addEventListener('input', () => { uidField.setError(null); setKids(oneErr); });
  oneForm.addEventListener('submit', async (e) => {
    e.preventDefault();
    setKids(oneErr);
    const name = uid.value.trim();
    if (!name) { uidField.setError('Enter a user name.'); uid.focus(); return; }
    const ok = await confirmDialog({
      title: `Log ${name} out everywhere?`,
      message: `Every session of ${name} ends at once, on every device. They can log in again with their password.`,
      confirmLabel: 'Revoke sessions', danger: true,
    });
    if (!ok || !ctx.current()) return;
    setBusy(oneBtn, true, 'Revoking…');
    try {
      const r = await api('/api/sessions/revoke', { method: 'POST', body: { uid: name } });
      if (!ctx.current()) return;
      toast(`Sessions of ${r?.revoked || name} revoked.`);
      uid.value = '';
      if (name.toLowerCase() === (state.user() || '').toLowerCase()) state.clearSession();
    } catch (err) {
      if (!ctx.current()) return;
      setKids(oneErr, err.status === 400 ? banner({ kind: 'error', message: `“${name}” is not a valid user name. ${describeError(err)}` }) : errorBanner(err));
    } finally {
      setBusy(oneBtn, false);
    }
  });

  // revoke every session
  const allBtn = button({ label: 'Revoke all sessions', variant: 'danger-quiet', icon: 'logout' });
  const allErr = el('div', { class: 'lib-inline-error' });
  allBtn.addEventListener('click', async () => {
    setKids(allErr);
    const ok = await confirmDialog({
      title: 'Log everyone out?',
      message: 'Every session of every user ends at once, on every device. This includes yours: you will be logged out too and need to log in again.',
      confirmLabel: 'Log everyone out', danger: true,
    });
    if (!ok || !ctx.current()) return;
    setBusy(allBtn, true, 'Revoking…');
    try {
      await api('/api/sessions/revoke-all', { method: 'POST', body: {} });
      if (!ctx.current()) return;
      state.clearSession(); // our own session ended with the others
      toast('All sessions revoked. You are logged out.');
    } catch (err) {
      if (!ctx.current()) return;
      setBusy(allBtn, false);
      setKids(allErr, errorBanner(err));
    }
  });

  return section('sessions', 'Sessions',
    el('p', { class: 'muted' }, 'Log people out, for example after a lost phone or a changed password. Only administrators see this.'),
    oneForm,
    el('div', { class: 'lib-revoke-all' },
      el('div', { class: 'stack-xs grow' }, el('h3', {}, 'Everyone'), el('p', { class: 'muted small' }, 'Ends every session of every user, including yours.')),
      allBtn),
    allErr);
}
