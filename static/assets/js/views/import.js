// Import (#/import, for everyone who may add): bring in a backup archive, a zip of .cook files or
// loose .cook files, the export of another recipe app (Paprika, Mealie, Tandoor, Nextcloud
// Cookbook, schema.org Recipe JSON; converted to Cooklang on the server), a git repository, or
// (administrators) a folder on the server, or a list of web addresses (docs/BACKUP.md). A git
// repository over ssh (the server's own key) or on the server's disk, and a folder on the
// server, need the administrator role (not the level of the `admin` group): the folder form is
// shown by the role, and the git address's hint says so to everyone else. The
// sample recipes built into the server are one button before those (POST /api/import/samples),
// with a "Remove the sample recipes" link for a visitor with `can.remove` (Home in select mode with
// the recipes tagged sample chosen: #/?tags=sample&select=all).
//
// Three steps on one page:
// 1. Choose the files (picker or drag and drop). They are uploaded at once
//    (POST /api/backup/import, multipart) with a progress bar; nothing is changed by that.
//    Or give a git repository's address (with a branch, a folder in it, a user name and a
//    token when it needs them), or a folder on the server: POST /api/backup/import/source,
//    which answers like the upload. The password is sent once and never kept on the page.
//    Or give web addresses of recipe pages (typed, pasted in any text, or taken from a
//    bookmarks file read in the browser): POST /api/backup/import/urls starts reading them on
//    the server one after another; the page polls GET .../progress every 2 s while it is shown
//    (a progress bar, the address being read, each address with its status), Cancel stops it
//    (DELETE), and when it is ready the preview is asked for (POST .../{id}, preview: true).
// 2. The preview: how many recipes are new, already here, match one that is here, or failed, and
//    the list. For each match the visitor chooses keep mine / use the imported one / keep both.
//    The defaults are fixed (a certain match keeps mine, a probable match keeps both),
//    one control per kind sets all matches of that kind, the reason of the match is shown, and
//    "Compare" opens both texts side by side. A recipe converted from another app is marked
//    ("Converted from Paprika") with what was guessed or left out (`converted.warnings`). "Use the imported one" is offered only when the
//    server says this visitor may (`can.use_imported`). The accounts part of a backup is an
//    unticked checkbox, for administrators only.
// 3. Apply: one request (POST /api/backup/import/{id}) with an Idempotency-Key, then the result
//    with links to the recipes. A collection that changed since the preview (409
//    `target_set_changed`), an upload that is gone (404) and a lost connection each get their
//    own way forward; a retry reuses the key, so nothing is applied twice.
// Cancel removes the upload from the server (DELETE). A large import stays light: the list shows
// one page of items at a time and is filtered and counted in memory.
//
// Everything from an upload (titles, file names, reasons) is put on the page as text.

import { el, setKids, uid, debounce } from '../core/dom.js';
import { icon } from '../core/icons.js';
import { api, apiText, apiUpload, loadSession, describeError, saveAttempts } from '../core/api.js';
import * as state from '../core/state.js';
import { link } from '../core/router.js';
import { pageHead, button, select, input, textarea, field, disclosure, dialog, confirmDialog, banner, errorBanner, setBusy, toast, announce, spinner } from '../core/ui.js';
import { fmtBytes, fmtDateTime, plural } from '../core/format.js';
import { sentence } from './password.js';

/** How long after the last key the addresses in the web-address box are counted (ms). */
const URL_COUNT_DEBOUNCE_MS = 250;

/** Items shown at a time. */
export const PAGE_SIZE = 50;
/** How often the progress of reading web addresses is asked for, in ms. */
export const POLL_MS = 2000;
/** Largest bookmarks or text file read for addresses. */
const BOOKMARKS_MAX_BYTES = 20 * 1024 * 1024;
const URL_STATUS = Object.freeze({ waiting: 'Waiting', reading: 'Reading', done: 'Read', failed: 'Failed' });
/**
 * Why a page without recipe data is not read by the AI model for this visitor, or null when it
 * is: AI drafts are switched off or not set up (`server`), or this visitor may not use the AI
 * (`login`: logging in would help; `denied`). The server reads such a batch without the model.
 */
const aiWhyNot = () => state.aiWhyNot('drafts');
/** What becomes of a page without recipe data, for each answer of aiWhyNot(). */
const NO_AI_PAGES = Object.freeze({
  server: 'A page without recipe data cannot be read, because the AI features are switched off or not set up on this server.',
  login: 'A page without recipe data cannot be read, because the AI features need a login on this server.',
  denied: 'A page without recipe data cannot be read, because you may not use the AI features on this server.',
});
const METHOD_LABEL = Object.freeze({ structured_data: 'from the page\'s recipe data', ai: 'by the AI model' });
const ACCEPT = /\.(zip|cook|json|paprikarecipes|paprikarecipe)$/i;
const CHOICE_LABEL = Object.freeze({ keep_mine: 'Keep mine', use_imported: 'Use the imported one', keep_both: 'Keep both' });
const CHOICE_ORDER = ['keep_mine', 'use_imported', 'keep_both'];
const DEFAULTS = Object.freeze({ certain: 'keep_mine', probable: 'keep_both' });
const REASON = Object.freeze({ same_id: 'the same id', same_content: 'the same text', same_title: 'the same title', same_source: 'the same source link' });
const KIND_LABEL = Object.freeze({ certain: 'Same recipe, changed', probable: 'Probably the same', new: 'New', present: 'Already here', failed: 'Failed', other: 'Left out' });
const KIND_RANK = Object.freeze({ certain: 0, probable: 1, failed: 2, new: 3, present: 4, other: 5 });
const RESULT_LABEL = Object.freeze({ added: 'Added', replaced: 'Replaced', kept: 'Kept', skipped: 'Skipped', failed: 'Failed' });
const FORMAT_LABEL = Object.freeze({ paprika: 'Paprika', mealie: 'Mealie', tandoor: 'Tandoor', 'nextcloud-cookbook': 'Nextcloud Cookbook', 'schema-org': 'schema.org Recipe JSON', 'web-page': 'a web page' });
/** Warnings of a converted recipe shown before the rest is folded away. */
const WARNINGS_SHOWN = 2;

/** What the shopping part of an import did, in one or two sentences (`shopping.report`). */
function shoppingWords(rep) {
  const n = rep.lists_touched || 0;
  const parts = [n ? `The shopping lists of the backup were imported: ${plural(n, 'list')} changed.` : 'The shopping lists of the backup were imported.'];
  if (rep.default_list_kept) parts.push('The default list here stays the default; the backup’s default list came in as an ordinary list.');
  if (rep.skipped) parts.push(`${plural(rep.skipped, 'entry', 'entries')} of the backup ${rep.skipped === 1 ? 'was' : 'were'} left out because what ${rep.skipped === 1 ? 'it belongs' : 'they belong'} to is in neither place.`);
  return parts.join(' ');
}

/** What the meal plan part of an import did, in one or two sentences (`meal_plan.report`). */
function mealPlanWords(rep) {
  const n = (rep.entries && rep.entries.in_file) || 0;
  const parts = [n ? `The meal plan of the backup was imported: ${plural(n, 'entry', 'entries')}.` : 'The meal plan of the backup was imported.'];
  const lost = rep.references_cleared || 0;
  if (lost) parts.push(`${plural(lost, 'leftovers entry', 'leftovers entries')} lost the meal ${lost === 1 ? 'it belongs' : 'they belong'} to, which is in neither place.`);
  return parts.join(' ');
}

/** What an item of the report is, for the list: a match to decide, new, already here, failed, or left out. */
function kindOf(it) {
  if (it.result === 'failed') return 'failed';
  if (it.match === 'certain' || it.match === 'probable') return it.match;
  if (it.match === 'identical') return 'present';
  if (it.match === 'new') return 'new';
  return 'other';
}
const isMatch = (it) => it.index != null && (it.match === 'certain' || it.match === 'probable') && it.result !== 'failed';
const titleOf = (it) => it.title || it.name || 'A file without a name';
const joinAnd = (parts) => (parts.length <= 1 ? parts.join('') : parts.slice(0, -1).join(', ') + ' and ' + parts[parts.length - 1]);

let active = null;   // the page's state, for leave()

/**
 * Show the import page.
 * @param {{ main: HTMLElement, current: () => boolean }} ctx
 */
export async function show(ctx) {
  const stage = el('div', { class: 'import-stage stack' });
  setKids(ctx.main, el('div', { class: 'page import-page' },
    pageHead({ title: 'Import', back: { href: link.library(), label: 'Library' }, lead: 'Bring in a backup or recipe files. You see what would happen before anything is changed.' }),
    stage));

  const st = {
    phase: 'pick', report: null, choices: new Map(), onKind: { ...DEFAULTS }, accounts: false, touched: false,
    attempts: saveAttempts(), upload: null, busy: false,
    // what was typed into the git and folder forms (never the password), kept for a second try
    source: { url: '', ref: '', subdir: '', username: '', path: '', urls: '', open: null },
    batch: null, stopPolling: null,
  };
  active = st;
  const here = () => ctx.current() && active === st;

  // ---- 1. choose the files ------------------------------------------------------------------
  function showPick(problem) {
    st.phase = 'pick'; st.report = null; st.choices = new Map(); st.onKind = { ...DEFAULTS }; st.accounts = false; st.touched = false;
    const msg = el('div', { class: 'import-msg' }, problem || null);
    const fileInput = el('input', { type: 'file', accept: '.zip,.cook,.json,.paprikarecipes,.paprikarecipe,application/zip,application/json', multiple: true, hidden: true, name: 'import-files', tabindex: '-1' });
    const pick = button({ label: 'Choose files', icon: 'upload', variant: 'primary', size: 'lg', class: 'pick-btn', onClick: () => fileInput.click() });
    const drop = el('div', { class: 'drop import-drop', role: 'group', 'aria-label': 'Drop a backup or recipe files here' },
      el('span', { class: 'drop-icon' }, icon('file', { size: 'xl' })),
      pick,
      el('p', { class: 'drop-hint' }, 'or drop them here'),
      fileInput);
    const take = (list) => {
      const files = [...(list || [])];
      if (!files.length) return;
      const bad = files.filter((f) => !ACCEPT.test(f.name || ''));
      if (bad.length) {
        setKids(msg, banner({ kind: 'error', message: [
          bad.length === 1 ? `${bad[0].name || 'That file'} cannot be imported. ` : `${bad.length} of these files cannot be imported. `,
          'Choose a backup (.zip), a zip of recipe files, .cook files, or the export of another recipe app (.paprikarecipes, .zip or .json). Nothing was uploaded.'] }));
        pick.focus();
        return;
      }
      upload(files);
    };
    fileInput.addEventListener('change', () => { const f = [...fileInput.files]; fileInput.value = ''; take(f); });
    let depth = 0;
    drop.addEventListener('dragenter', (e) => { e.preventDefault(); depth++; drop.classList.add('is-over'); });
    drop.addEventListener('dragover', (e) => { e.preventDefault(); drop.classList.add('is-over'); });
    drop.addEventListener('dragleave', () => { depth = Math.max(0, depth - 1); if (!depth) drop.classList.remove('is-over'); });
    drop.addEventListener('drop', (e) => { e.preventDefault(); depth = 0; drop.classList.remove('is-over'); take(e.dataTransfer && e.dataTransfer.files); });
    setKids(stage, msg, drop,
      el('ul', { class: 'import-what muted' },
        el('li', {}, 'A backup made with Export backup (.zip), from this server or another one.'),
        el('li', {}, 'A zip of .cook files, with their pictures if it has them.'),
        el('li', {}, 'One or more .cook files.'),
        el('li', {}, 'An export from Paprika (.paprikarecipes), Mealie, Tandoor or Nextcloud Cookbook, or schema.org Recipe JSON files. Each recipe is converted to Cooklang; what was guessed is listed.')),
      el('p', { class: 'muted small' }, 'Choosing the files changes nothing. They are uploaded, and you get a preview of what would be added and what is already here.'),
      samplesSection(),
      sourceForms(msg));
    return pick;
  }

  // ---- the sample recipes: one button, nothing to choose ------------------------------------
  // POST /api/import/samples adds the recipes the collection does not have and never replaces
  // one, so there is no preview to decide on: the button applies, and the line says what came of it.
  function samplesSection() {
    const result = el('div', { class: 'import-samples-result', role: 'status' });
    const go = button({ label: 'Add the sample recipes', icon: 'plus', class: 'import-samples-go', attrs: { 'aria-describedby': 'import-samples-hint' } });
    go.addEventListener('click', async () => {
      if (st.busy) return;
      st.busy = true;
      setKids(result);
      setBusy(go, true, 'Adding…');
      try {
        const r = await api('/api/import/samples', { method: 'POST' });
        if (!here()) return;
        const s = r.summary || {};
        const added = s.added || 0;
        const failed = s.failed || 0;
        const show = el('a', { href: link.home({ tags: 'sample' }) }, 'Show the sample recipes');
        if (added) state.dataChanged();
        setKids(result, added
          ? el('p', {}, `${plural(added, 'sample recipe')} added. `, failed ? `${plural(failed, 'recipe')} could not be added. ` : null, show, '.')
          : failed ? el('p', {}, `No sample recipes were added: ${plural(failed, 'recipe')} could not be added. Try again later.`)
          : el('p', {}, 'The sample recipes are here already. Nothing was added. ', show, '.'));
      } catch (e) {
        if (!here()) return;
        setKids(result, errorBanner(e, ' No sample recipes were added.'));
      } finally {
        st.busy = false;
        if (go.isConnected) setBusy(go, false);
      }
    });
    // removing them is done on Home, in select mode with every recipe tagged sample chosen: the
    // Remove dialog there shows what would go, and nothing goes before its confirm button
    const removeLink = state.can('remove')
      ? el('p', { class: 'import-samples-remove' }, el('a', { href: link.home({ tags: 'sample', select: 'all' }) }, 'Remove the sample recipes'))
      : null;
    return el('section', { class: 'import-samples stack-sm', 'aria-labelledby': 'import-samples-title' },
      el('h2', { id: 'import-samples-title' }, 'Sample recipes'),
      el('p', { class: 'muted', id: 'import-samples-hint' }, 'Twelve recipes to explore the app with. They are tagged sample, so you can find them again later.'),
      el('div', { class: 'btn-row' }, go),
      result,
      removeLink);
  }

  // ---- the other ways in: a git repository, a folder on the server ---------------------------
  function sourceForms(msg) {
    const kept = st.source;
    const text = (name, value, extra = {}) => input({ name, value, autocomplete: 'off', spellcheck: 'false', ...extra });
    const url = text('import-git-url', kept.url, { inputmode: 'url', placeholder: 'https://example.org/team/recipes.git', required: true });
    const ref = text('import-git-ref', kept.ref);
    const subdir = text('import-git-subdir', kept.subdir);
    const username = text('import-git-username', kept.username);
    const password = input({ type: 'password', name: 'import-git-password', autocomplete: 'new-password' });
    // ssh and the server's disk are the administrator's (the role); the server refuses them to
    // anyone else with a message that says so, shown like any other refusal
    const urlHint = state.isAdmin()
      ? 'https://…, or ssh://… and user@host:path with the server\'s own key, or a repository on the server. Another Simmer\'s recipe repository, or any repository of .cook files.'
      : 'An https:// address. Another Simmer\'s recipe repository, or any repository of .cook files. Addresses over ssh and folders on the server are for administrators.';
    const urlField = field({ label: 'Address of the repository', control: url, hint: urlHint });
    const gitForm = el('form', { class: 'stack-sm import-source-form', dataset: { source: 'git' }, novalidate: true },
      urlField,
      el('div', { class: 'form-grid' },
        field({ label: 'Branch or tag', control: ref, optional: true, hint: 'Empty: the default branch.' }),
        field({ label: 'Folder in the repository', control: subdir, optional: true, hint: 'Empty: the whole repository.' }),
        field({ label: 'User name', control: username, optional: true }),
        field({ label: 'Password or token', control: password, optional: true, hint: 'Sent once, over https, to read the repository. It is not stored.' })),
      el('div', { class: 'btn-row' }, button({ label: 'Read the repository', icon: 'download', variant: 'primary', type: 'submit', class: 'import-source-go' })));
    gitForm.addEventListener('submit', (e) => {
      e.preventDefault();
      Object.assign(kept, { url: url.value.trim(), ref: ref.value.trim(), subdir: subdir.value.trim(), username: username.value.trim(), open: 'git' });
      if (!kept.url) { urlField.setError('Give the address of the repository.'); url.focus(); return; }
      urlField.setError(null);
      const git = { url: kept.url };
      if (kept.ref) git.ref = kept.ref;
      if (kept.subdir) git.subdir = kept.subdir;
      if (kept.username) git.username = kept.username;
      if (password.value) git.password = password.value;
      password.value = '';
      fromSource({ git }, `Reading ${kept.url}`);
    });
    const parts = [disclosure({ summary: 'From a git repository', open: kept.open === 'git', body: gitForm })];

    // a folder on the server: for administrators, who know what IMPORT_ROOTS allows
    if (state.isAdmin()) {
      const path = text('import-dir-path', kept.path, { placeholder: '/srv/simmer/import/recipes', required: true });
      const pathField = field({ label: 'Folder on the server', control: path, hint: 'It must be inside one of the folders the server may import from (the setting import.roots). It is read where it is, not moved.' });
      const dirForm = el('form', { class: 'stack-sm import-source-form', dataset: { source: 'path' }, novalidate: true },
        pathField,
        el('div', { class: 'btn-row' }, button({ label: 'Read the folder', icon: 'file', variant: 'primary', type: 'submit', class: 'import-source-go' })));
      dirForm.addEventListener('submit', (e) => {
        e.preventDefault();
        Object.assign(kept, { path: path.value.trim(), open: 'path' });
        if (!kept.path) { pathField.setError('Give the folder on the server.'); path.focus(); return; }
        pathField.setError(null);
        fromSource({ path: kept.path }, `Reading ${kept.path}`);
      });
      parts.push(disclosure({ summary: 'From a folder on the server', open: kept.open === 'path', body: dirForm }));
    }
    parts.push(disclosure({ summary: 'From web addresses', open: kept.open === 'urls', body: urlsForm() }));
    return el('section', { class: 'import-sources stack-sm', 'aria-labelledby': 'import-sources-title' },
      el('h2', { id: 'import-sources-title' }, 'Or import from somewhere else'), parts);
  }

  // ---- web addresses: read one after another on the server, then the same preview ------------
  function urlsForm() {
    const kept = st.source;
    const box = textarea({ name: 'import-urls', rows: 8, spellcheck: 'false', autocomplete: 'off', class: 'import-urls', placeholder: 'https://example.org/recipes/pancakes\nhttps://example.org/recipes/soup' }, kept.urls || '');
    const found = el('p', { class: 'muted small import-urls-count', 'aria-live': 'polite' });
    const paintCount = () => {
      const n = extractUrls(box.value).length;
      found.textContent = n ? `${plural(n, 'address', 'addresses')} found.` : 'No addresses yet.';
    };
    // the text can be large (a pasted page, up to the bookmarks file's size): counted once typing pauses
    box.addEventListener('input', debounce(paintCount, URL_COUNT_DEBOUNCE_MS));
    const boxField = field({ label: 'Addresses of recipe pages', control: box, hint: 'One address per line. You can also paste any text: every http or https address in it is taken.' });
    const fileInput = el('input', { type: 'file', accept: '.html,.htm,.txt,text/html,text/plain', hidden: true, name: 'import-bookmarks', tabindex: '-1' });
    const fileBtn = button({ label: 'From a bookmarks file', icon: 'file', class: 'import-bookmarks-btn', onClick: () => fileInput.click() });
    const fileMsg = el('div', { class: 'import-urls-msg' });
    fileInput.addEventListener('change', async () => {
      const f = fileInput.files && fileInput.files[0];
      fileInput.value = '';
      if (!f) return;
      if (f.size > BOOKMARKS_MAX_BYTES) { setKids(fileMsg, banner({ kind: 'error', message: `${f.name || 'This file'} is larger than ${fmtBytes(BOOKMARKS_MAX_BYTES)}; choose a smaller one.` })); return; }
      let urls = [];
      try { urls = urlsFromFile(await f.text()); } catch (e) { setKids(fileMsg, banner({ kind: 'error', message: `${f.name || 'This file'} could not be read.` })); return; }
      if (!here()) return;
      if (!urls.length) { setKids(fileMsg, banner({ kind: 'info', message: `No web addresses were found in ${f.name || 'this file'}.` })); return; }
      const have = extractUrls(box.value);
      const more = urls.filter((u) => !have.includes(u));
      box.value = [...have, ...more].join('\n');
      setKids(fileMsg);
      paintCount();
      announce(`${plural(more.length, 'address', 'addresses')} added from ${f.name || 'the file'}.`);
      box.focus();
    });
    // a page without recipe data is read by the AI model, when this visitor may use it
    const why = aiWhyNot();
    const form = el('form', { class: 'stack-sm import-source-form', dataset: { source: 'urls' }, novalidate: true },
      boxField, found,
      el('div', { class: 'btn-row' }, fileBtn, fileInput),
      fileMsg,
      el('p', { class: 'muted small import-urls-how' }, why
        ? ['Each page is read the way a web address is on the Add page: from the recipe data the page carries. ', NO_AI_PAGES[why], ' ',
          why === 'login' ? [el('a', { href: link.login(location.hash || link.import()) }, 'Log in'), ' to have them read too. '] : null,
          'Review what was read before you import it.']
        : 'Each page is read the way a web address is on the Add page: from the recipe data the page carries, or, when it has none, by the AI model. Review what was read before you import it.'),
      el('div', { class: 'btn-row' }, button({ label: 'Read the addresses', icon: 'download', variant: 'primary', type: 'submit', class: 'import-source-go' })));
    form.addEventListener('submit', (e) => {
      e.preventDefault();
      kept.urls = box.value;
      kept.open = 'urls';
      const urls = extractUrls(box.value);
      if (!urls.length) { boxField.setError('Give at least one address that starts with http:// or https://.'); box.focus(); return; }
      boxField.setError(null);
      fromUrls(urls);
    });
    paintCount();
    return form;
  }

  async function fromUrls(urls) {
    st.phase = 'uploading';
    const controller = new AbortController();
    st.upload = controller;
    setKids(stage, el('div', { class: 'card card-lg import-progress stack' },
      el('p', { class: 'import-up-label' }, `Sending ${plural(urls.length, 'address', 'addresses')}`),
      el('div', { class: 'import-reading', role: 'status' }, spinner(), el('span', {}, 'Checking the addresses…'))));
    try {
      const r = await api('/api/backup/import/urls', { method: 'POST', body: { urls }, signal: controller.signal });
      st.upload = null;
      if (!here()) { discardQuietly(r); return; }
      showReading(r);
    } catch (e) {
      if (!here()) return;
      st.upload = null;
      if (e.aborted) { showPick().focus(); return; }
      showPick(urlsProblem(e));
      stage.querySelector('.import-source-form[data-source="urls"] textarea')?.focus();
    }
  }

  function urlsProblem(e) {
    const said = e.message ? sentence(e.message) : '';
    const code = (e.data && e.data.error && e.data.error.code) || '';
    if (code === 'url_not_allowed') return banner({ kind: 'error', title: 'One of these addresses cannot be used.', message: `${said} Nothing was read.` });
    if (e.status === 400) return banner({ kind: 'error', title: 'These addresses cannot be read.', message: `${said} Nothing was read.` });
    return uploadProblem(e);
  }

  /** The server reads the addresses; poll its progress until the batch is staged. */
  function showReading(start) {
    st.phase = 'reading';
    const id = start.upload.id;
    st.batch = id;
    const labelId = uid('import-urls');
    const first = start.progress || { done: 0, total: 0, items: [] };
    const bar = el('progress', { class: 'import-bar', max: String(first.total || 1), value: '0', 'aria-labelledby': labelId });
    const count = el('span', { class: 'import-pct num' });
    const current = el('p', { class: 'import-current muted small' });
    const list = el('ul', { class: 'import-url-list stack-xs' });
    const cancel = button({ label: 'Cancel', class: 'import-urls-cancel' });
    let stopped = false;
    let timer = null;
    const paint = (p) => {
      bar.max = p.total || 1;
      bar.value = p.done || 0;
      count.textContent = `${p.done || 0} of ${p.total || 0}`;
      current.textContent = p.current ? `Reading ${p.current}` : '';
      setKids(list, (p.items || []).map(urlRow));
    };
    const stop = () => { stopped = true; if (timer) clearTimeout(timer); timer = null; };
    st.stopPolling = stop;
    cancel.addEventListener('click', async () => {
      stop();
      setBusy(cancel, true, 'Cancelling…');
      try { await api('/api/backup/import/' + encodeURIComponent(id), { method: 'DELETE' }); } catch (e) { /* gone already */ }
      st.batch = null;
      if (!here()) return;
      showPick(banner({ kind: 'info', message: 'Stopped. Nothing was imported.' })).focus();
    });
    setKids(stage, el('div', { class: 'card card-lg import-progress import-urls-progress stack' },
      el('p', { id: labelId, class: 'import-up-label' }, `Reading ${plural(first.total || 0, 'web address', 'web addresses')}`),
      el('div', { class: 'import-bar-row' }, bar, count),
      current,
      el('p', { class: 'muted small import-urls-how' }, aiWhyNot()
        ? 'The pages are read one after another. You can leave this open; nothing is changed until you import.'
        : 'The pages are read one after another; a page without recipe data waits for the AI model. You can leave this open; nothing is changed until you import.'),
      list,
      el('div', { class: 'btn-row' }, cancel)));
    paint(first);
    cancel.focus();
    const poll = async () => {
      timer = null;
      if (stopped || !here()) return;
      let p;
      try {
        p = await api('/api/backup/import/' + encodeURIComponent(id) + '/progress');
      } catch (e) {
        if (stopped || !here()) return;
        if (e.status === 404) { stop(); st.batch = null; showPick(banner({ kind: 'error', title: 'The addresses are no longer being read.', message: 'They were cancelled, or took longer than the server waits. Nothing was imported.' })).focus(); return; }
        timer = setTimeout(poll, POLL_MS);   // a passing network problem: try again
        return;
      }
      if (stopped || !here()) return;
      paint(p);
      if (p.state === 'reading') { timer = setTimeout(poll, POLL_MS); return; }
      stop();
      if (p.state !== 'ready') {
        st.batch = null;
        api('/api/backup/import/' + encodeURIComponent(id), { method: 'DELETE' }).catch(() => {});
        showPick(banner({ kind: 'error', title: 'The addresses could not be read.', message: `${p.error ? sentence(p.error) : ''} Nothing was imported.` })).focus();
        return;
      }
      try {
        const r = await api('/api/backup/import/' + encodeURIComponent(id), { method: 'POST', body: { preview: true } });
        st.batch = null;
        if (!here()) { discardQuietly(r); return; }
        showPreview(r);
      } catch (e) {
        if (!here()) return;
        st.batch = null;
        showPick(uploadProblem(e)).focus();
      }
    };
    timer = setTimeout(poll, POLL_MS);
  }

  /** Read a git repository or a folder on the server; the answer is a preview, as for an upload. */
  async function fromSource(body, what) {
    st.phase = 'uploading';
    const controller = new AbortController();
    st.upload = controller;
    const cancel = button({ label: 'Cancel', onClick: () => controller.abort() });
    setKids(stage, el('div', { class: 'card card-lg import-progress stack' },
      el('p', { class: 'import-up-label' }, what),
      el('div', { class: 'import-reading', role: 'status' }, spinner(), el('span', {}, body.git ? 'Fetching the repository and reading its files…' : 'Reading the files…')),
      el('div', { class: 'btn-row' }, cancel)));
    cancel.focus();
    try {
      const r = await api('/api/backup/import/source', { method: 'POST', body, signal: controller.signal });
      if (!here()) { discardQuietly(r); return; }
      st.upload = null;
      showPreview(r);
    } catch (e) {
      if (!here()) return;
      st.upload = null;
      if (e.aborted) { showPick(banner({ kind: 'info', message: 'Stopped. Nothing was imported.' })).focus(); return; }
      showPick(sourceProblem(e, !!body.git));
      // back to the form that was used, with what was typed
      stage.querySelector(`.import-source-form[data-source="${body.git ? 'git' : 'path'}"] input`)?.focus();
    }
  }

  function sourceProblem(e, git) {
    const said = e.message ? sentence(e.message) : '';
    const code = (e.data && e.data.error && e.data.error.code) || '';
    if (code === 'url_not_allowed') return banner({ kind: 'error', title: 'This address cannot be used.', message: `${said} Nothing was imported.` });
    // ssh, a repository on the server or a folder, for someone without the administrator role:
    // the server's own message, which says what to use instead
    if (e.status === 403 && code === 'forbidden') return banner({ kind: 'error', title: git ? 'Only an administrator may import this repository.' : 'Only an administrator may import a folder on the server.', message: `${said} Nothing was imported.` });
    if (code === 'fetch_failed') return banner({ kind: 'error', title: 'The repository could not be read.', message: `${said} Check the address, the branch and, for a private repository, the user name and token. Nothing was imported.` });
    if (e.status === 413) return banner({ kind: 'error', title: git ? 'This repository is larger than the server takes in one import.' : 'This folder is larger than the server takes in one import.', message: `${said} Nothing was imported. Use a folder inside it, or ask the administrator to raise the limit.` });
    if (e.status === 400) return banner({ kind: 'error', title: git ? 'This repository cannot be imported.' : 'This folder cannot be imported.', message: `${said} Nothing was imported.` });
    return uploadProblem(e);
  }

  // ---- uploading ----------------------------------------------------------------------------
  async function upload(files) {
    st.phase = 'uploading';
    const total = files.reduce((n, f) => n + (f.size || 0), 0);
    const form = new FormData();
    for (const f of files) form.append('file', f, f.name);
    const controller = new AbortController();
    st.upload = controller;
    const labelId = uid('import-up');
    const bar = el('progress', { class: 'import-bar', max: '100', value: '0', 'aria-labelledby': labelId });
    const pct = el('span', { class: 'import-pct num' }, '0%');
    const label = el('p', { id: labelId, class: 'import-up-label' }, `Uploading ${files.length === 1 ? (files[0].name || 'the file') : plural(files.length, 'file')} (${fmtBytes(total)})`);
    const cancel = button({ label: 'Cancel', onClick: () => controller.abort() });
    const reading = el('div', { class: 'import-reading', role: 'status' });
    setKids(stage, el('div', { class: 'card card-lg import-progress stack' }, label, el('div', { class: 'import-bar-row' }, bar, pct), reading, el('div', { class: 'btn-row' }, cancel)));
    cancel.focus();
    let said = false;
    try {
      const r = await apiUpload('/api/backup/import', form, { signal: controller.signal, onProgress: (sent, all) => {
        const p = all ? Math.min(100, Math.floor((sent / all) * 100)) : 0;
        bar.value = p;
        pct.textContent = p + '%';
        if (p >= 100 && !said) {
          said = true;
          // everything is sent; the server now unpacks and compares
          setKids(reading, spinner(), el('span', {}, 'Uploaded. The server is reading the files…'));
        }
      } });
      if (!here()) { discardQuietly(r.data); return; }
      st.upload = null;
      showPreview(r.data);
    } catch (e) {
      if (!here()) return;
      st.upload = null;
      if (e.aborted) { showPick(banner({ kind: 'info', message: 'Upload cancelled. Nothing was imported.' })).focus(); return; }
      showPick(uploadProblem(e)).focus();
    }
  }

  function uploadProblem(e) {
    const said = e.message ? sentence(e.message) : '';
    if (e.status === 413) return banner({ kind: 'error', title: 'This is larger than the server takes in one import.', message: `${said} Nothing was imported. Import it in smaller parts, or ask the administrator to raise the limit.` });
    if (e.status === 503) return banner({ kind: 'error', title: 'The server is holding too many uploads right now.', message: `${said} Nothing was imported. Try again in a few minutes.` });
    if (e.status === 400) return banner({ kind: 'error', title: 'These files could not be read as an import.', message: `${said} Nothing was imported.` });
    if (e.status === 0) return banner({ kind: 'error', title: 'The connection was lost while uploading.', message: 'Nothing was imported. Choose the files again when the connection is back.' });
    return errorBanner(e, ' Nothing was imported.');
  }

  /** Remove an upload nobody is looking at any more (the page was left while it arrived). */
  function discardQuietly(report) {
    const id = report && report.upload && report.upload.id;
    if (id) api('/api/backup/import/' + encodeURIComponent(id), { method: 'DELETE' }).catch(() => {});
  }

  // ---- 2. the preview -----------------------------------------------------------------------
  const effective = (it) => st.choices.get(it.index) || st.onKind[it.match];
  /** What would happen with the choices made so far (the server's own report follows at apply). */
  function outcome() {
    const out = { added: 0, replaced: 0, kept: 0, skipped: 0, failed: 0 };
    for (const it of st.report.items) {
      const r = isMatch(it) ? ({ keep_mine: 'kept', use_imported: 'replaced', keep_both: 'added' })[effective(it)] : it.result;
      if (r in out) out[r] += 1; else out.failed += 1;
    }
    return out;
  }
  const outcomeText = (o) => joinAnd([
    `${o.added} added`, o.replaced ? `${o.replaced} replaced` : null, o.kept ? `${o.kept} kept as they are` : null,
    o.skipped ? `${o.skipped} skipped` : null, o.failed ? `${o.failed} failed` : null].filter(Boolean));

  function showPreview(report, note) {
    st.phase = 'preview';
    st.report = report;
    st.busy = false;
    const items = [...(report.items || [])].map((it, n) => ({ it, n })).sort((a, b) => KIND_RANK[kindOf(a.it)] - KIND_RANK[kindOf(b.it)] || a.n - b.n).map((x) => x.it);
    const can = report.can || {};
    // choices made before a new preview stay where the recipe is still a match
    const matches = new Map(items.filter(isMatch).map((it) => [it.index, it]));
    for (const [i, c] of [...st.choices]) if (!matches.has(i) || (c === 'use_imported' && !can.use_imported)) st.choices.delete(i);
    for (const k of ['certain', 'probable']) if (st.onKind[k] === 'use_imported' && !can.use_imported) st.onKind[k] = DEFAULTS[k];
    const count = (k) => items.filter((it) => kindOf(it) === k).length;
    const n = { certain: count('certain'), probable: count('probable'), new: count('new'), present: count('present'), failed: count('failed'), other: count('other') };
    const nMatch = n.certain + n.probable;
    const offered = CHOICE_ORDER.filter((c) => c !== 'use_imported' || can.use_imported);

    const summary = el('p', { class: 'import-summary' },
      el('strong', {}, plural(n.new + n.present + nMatch + n.failed, 'recipe file') + ': '),
      joinAnd([`${n.new} new`, `${n.present} already here`, `${plural(nMatch, 'match', 'matches')} with a recipe that is here`, `${n.failed} failed`]) + '.',
      n.other ? ` ${plural(n.other, 'other file')} left out.` : '');
    const outcomeLine = el('p', { class: 'import-outcome', role: 'status' });
    const applyBtn = button({ label: 'Import', icon: 'check', variant: 'primary', size: 'lg', class: 'import-apply' });
    const paintOutcome = () => {
      const o = outcome();
      outcomeLine.textContent = `With these choices: ${outcomeText(o)}.`;
      const changes = o.added + o.replaced;
      applyBtn.querySelector(':scope > span').textContent = changes ? `Import ${plural(changes, 'recipe')}` : 'Import';
    };

    // one control per kind of match: sets every match of that kind
    const bulkSelects = {};
    const bulk = (kind, text) => {
      if (!n[kind]) return null;
      const id = uid('bulk');
      const sel = select({ id, name: 'bulk-' + kind, class: 'import-bulk-select' }, offered.map((c) => ({ value: c, label: CHOICE_LABEL[c] })), st.onKind[kind]);
      bulkSelects[kind] = sel;
      sel.addEventListener('change', () => {
        st.onKind[kind] = sel.value;
        st.touched = true;
        for (const it of matches.values()) if (it.match === kind) st.choices.delete(it.index);
        list.redraw();
        paintOutcome();
        announce(`${plural(n[kind], 'recipe')} set to: ${CHOICE_LABEL[sel.value].toLowerCase()}.`);
      });
      return el('div', { class: 'import-bulk-row', dataset: { kind } },
        el('label', { for: id, class: 'label' }, text),
        sel);
    };
    const bulkBox = nMatch ? el('section', { class: 'card import-bulk stack-sm', 'aria-labelledby': 'import-bulk-title' },
      el('h2', { id: 'import-bulk-title' }, 'Recipes that are already here'),
      el('p', { class: 'muted' }, 'Nothing is replaced unless you choose it. A replaced version stays in the history of the recipe repository.'),
      bulk('certain', `All ${plural(n.certain, 'recipe')} with the same id (the same recipe, changed here or there)`),
      bulk('probable', `All ${plural(n.probable, 'recipe')} that are probably the same (the same title or source link)`),
      el('p', { class: 'muted small' }, 'Each of these sets every recipe of its kind. Single recipes can still be chosen in the list below.'),
      can.use_imported ? null : el('p', { class: 'muted small import-no-replace' }, 'Replacing a recipe with the imported one needs the right to change recipes, which you do not have on this server.')) : null;

    function row(it) {
      const kind = kindOf(it);
      const title = titleOf(it);
      const kids = [
        el('div', { class: 'import-item-head' },
          el('span', { class: 'import-item-title' }, title),
          el('span', { class: ['tag', 'import-kind', 'is-' + kind] }, KIND_LABEL[kind])),
        it.name && it.name !== title ? el('div', { class: 'import-item-file muted small' }, it.name) : null,
        convertedInfo(it, true),
      ];
      if (isMatch(it)) {
        const ex = it.existing || {};
        const why = (it.reasons || []).map((r) => REASON[r] || r);
        kids.push(el('p', { class: 'import-item-match' }, 'Matches ',
          ex.id ? el('a', { href: link.recipe(ex.id) }, ex.title || ex.path || 'a recipe') : (ex.title || 'a recipe'),
          ex.path ? el('span', { class: 'muted' }, ` (${ex.path})`) : null,
          why.length ? [': ', el('span', { class: 'import-why' }, joinAnd(why)), '.'] : '.'));
        const name = 'choice-' + it.index;
        const cur = effective(it);
        const group = el('fieldset', { class: 'import-choice' }, el('legend', { class: 'vh' }, `What to do with ${title}`),
          offered.map((c) => {
            const radio = el('input', { type: 'radio', name, value: c, checked: c === cur });
            radio.addEventListener('change', () => { if (!radio.checked) return; st.choices.set(it.index, c); st.touched = true; paintOutcome(); });
            return el('label', { class: 'check import-choice-opt' }, radio, el('span', {}, CHOICE_LABEL[c]));
          }));
        kids.push(el('div', { class: 'import-item-decide' }, group,
          button({ label: 'Compare', icon: 'list', size: 'sm', class: 'import-compare', attrs: { 'aria-label': `Compare the two versions of ${title}` },
            onClick: (e) => openCompare(it, offered, e.currentTarget) })));
      } else if (it.reason) {
        kids.push(el('p', { class: ['import-item-reason', kind === 'failed' ? 'is-failed' : 'muted'] }, sentence(it.reason)));
      }
      return el('li', { class: ['import-item', 'is-' + kind], dataset: { index: it.index == null ? '' : String(it.index), kind } }, kids);
    }

    const list = pagedList({
      items, label: 'Files of this import', row,
      filters: [
        { id: 'all', label: 'All', test: () => true },
        { id: 'matches', label: 'Matches', test: (it) => isMatch(it) },
        { id: 'new', label: 'New', test: (it) => kindOf(it) === 'new' },
        { id: 'present', label: 'Already here', test: (it) => kindOf(it) === 'present' },
        { id: 'failed', label: 'Failed', test: (it) => kindOf(it) === 'failed' },
        { id: 'other', label: 'Left out', test: (it) => kindOf(it) === 'other' },
      ],
    });

    /** Both versions side by side; the choice can be made from there. */
    function openCompare(it, choices, opener) {
      const ex = it.existing || {};
      const pane = (heading, sub) => {
        const pre = el('pre', { class: 'compare-text', tabindex: '0', 'aria-label': heading });
        const box = el('div', { class: 'compare-pane' }, el('h3', {}, heading), sub ? el('p', { class: 'muted small compare-sub' }, sub) : null,
          el('div', { class: 'compare-body' }, el('div', { class: 'busy-line', role: 'status' }, spinner(), el('span', {}, 'Loading…'))));
        return { box, pre, body: box.querySelector('.compare-body') };
      };
      const mine = pane('In the collection', ex.path || null);
      const theirs = pane('Imported', it.name || null);
      let ctl = null;
      const choose = (c) => {
        st.choices.set(it.index, c); st.touched = true;
        list.redraw(); paintOutcome();
        ctl.close();
        // the row was drawn again: the focus goes to its Compare button
        list.el.querySelector(`[data-index="${it.index}"] .import-compare`)?.focus();
      };
      const cur = effective(it);
      ctl = dialog({
        title: `Compare: ${titleOf(it)}`, size: 'wide', class: 'compare-dialog',
        body: [el('p', { class: 'muted small compare-note' }, 'Lines with a mark at the left edge are in one version only.'), el('div', { class: 'compare-grid' }, mine.box, theirs.box)],
        actions: choices.map((c) => button({ label: CHOICE_LABEL[c], variant: c === cur ? 'primary' : 'default', attrs: { 'aria-pressed': String(c === cur) }, onClick: () => choose(c) })),
      });
      const fill = (p, text, other) => {
        const lines = text.split(/\r?\n/);
        if (lines.length > 3000 || other == null) { p.pre.textContent = text; } else {
          const there = new Set(other.split(/\r?\n/).map((l) => l.trimEnd()));
          setKids(p.pre, lines.map((l, i) => [el('span', { class: there.has(l.trimEnd()) ? null : 'is-only' }, l), i < lines.length - 1 ? '\n' : null]));
        }
        setKids(p.body, p.pre);
      };
      const want = [
        ex.id ? apiText('/api/recipes/' + encodeURIComponent(ex.id) + '/cook') : Promise.reject(Object.assign(new Error('the recipe of the collection is not known'), { status: -1 })),
        apiText(`/api/backup/import/${encodeURIComponent(report.upload.id)}/recipes/${encodeURIComponent(it.index)}`),
      ];
      Promise.allSettled(want).then(([a, b]) => {
        if (!ctl.isOpen()) return;
        const texts = [a.status === 'fulfilled' ? a.value : null, b.status === 'fulfilled' ? b.value : null];
        if (a.status === 'fulfilled') fill(mine, a.value, texts[1]); else setKids(mine.body, errorBanner(a.reason));
        if (b.status === 'fulfilled') fill(theirs, b.value, texts[0]);
        else setKids(theirs.body, b.reason.status === 404 ? banner({ kind: 'error', message: 'The upload is no longer on the server, so its text cannot be shown. Choose the files again.' }) : errorBanner(b.reason));
      });
      return opener;
    }

    // ---- what comes along: pictures, definitions, accounts -----------------------------------
    const extras = [];
    const up = report.upload || {};
    const man = up.manifest;
    if (up.kind === 'backup' && man) {
      extras.push(el('p', { class: 'muted small import-manifest' }, 'A backup',
        man.created_at ? ` made on ${fmtDateTime(man.created_at)}` : '', man.simmer_version ? ` by Simmer ${man.simmer_version}` : '', '.'));
    }
    const pics = report.pictures || {};
    if (pics.added || pics.missing || (pics.failed || []).length) {
      extras.push(el('div', { class: 'import-extra import-pictures' }, el('h3', {}, 'Pictures'),
        el('p', {}, joinAnd([pics.added ? `${plural(pics.added, 'picture file')} come with the recipes` : null,
          pics.missing ? `${plural(pics.missing, 'picture')} a recipe names ${pics.missing === 1 ? 'is' : 'are'} in neither place (the recipe keeps the reference)` : null].filter(Boolean)) || 'No pictures are added', '.'),
        (pics.failed || []).length ? el('ul', { class: 'import-problems' }, pics.failed.slice(0, 20).map((f) => el('li', {}, el('span', { class: 'import-item-file' }, f.path), ': ', f.reason))) : null,
        (pics.failed || []).length > 20 ? el('p', { class: 'muted small' }, `and ${pics.failed.length - 20} more refused pictures.`) : null));
    }
    const defs = report.definitions || {};
    if (defs.present) {
      const added = [
        (defs.added_tags || []).length ? `${plural(defs.added_tags.length, 'tag')} (${defs.added_tags.slice(0, 12).join(', ')}${defs.added_tags.length > 12 ? ', …' : ''})` : null,
        (defs.added_categories || []).length ? `${plural(defs.added_categories.length, 'category', 'categories')} (${defs.added_categories.slice(0, 12).join(', ')}${defs.added_categories.length > 12 ? ', …' : ''})` : null,
        (defs.added_groups || []).length ? `${plural(defs.added_groups.length, 'tag group')} (${defs.added_groups.slice(0, 12).join(', ')})` : null,
        (defs.added_group_members || []).length ? `${plural(defs.added_group_members.length, 'tag')} put into a group` : null,
      ].filter(Boolean);
      extras.push(el('div', { class: 'import-extra import-definitions' }, el('h3', {}, 'Tags and categories'),
        defs.skipped ? el('p', {}, sentence(defs.skipped[0].toUpperCase() + defs.skipped.slice(1)))
          : added.length ? el('p', {}, 'Added to the definitions here: ', joinAnd(added), '. Nothing that exists is removed, renamed or moved.')
            : el('p', { class: 'muted' }, 'The definitions here already have everything this import defines.'),
        (defs.conflicts || []).length ? el('ul', { class: 'import-problems' }, defs.conflicts.slice(0, 20).map((c) => el('li', {}, sentence(c)))) : null));
    }
    const acc = report.accounts || {};
    let accBox = null;
    if (acc.present && can.accounts && acc.status !== 'not_allowed') {
      accBox = el('input', { type: 'checkbox', name: 'import-accounts', 'aria-describedby': 'import-accounts-note' });
      accBox.checked = st.accounts;
      accBox.addEventListener('change', () => { st.accounts = accBox.checked; st.touched = true; });
      extras.push(el('div', { class: 'import-extra import-accounts' }, el('h3', {}, 'Accounts'),
        el('label', { class: 'check' }, accBox, el('span', {}, 'Also import the accounts in this backup')),
        el('p', { class: 'muted small', id: 'import-accounts-note' }, 'Every account in the backup replaces the account of the same name here, with its password and role, and is logged out. Accounts that are only here are kept. Left unticked, accounts are not touched.')));
    } else if (acc.present) {
      extras.push(el('div', { class: 'import-extra import-accounts' }, el('h3', {}, 'Accounts'),
        el('p', { class: 'muted' }, 'This backup also holds accounts. Only an administrator can import those; they are left out.')));
    }
    // the shopping part is not a choice: taken when this visitor may change the lists (docs/BACKUP.md)
    const shop = report.shopping || {};
    if (shop.present) {
      extras.push(el('div', { class: 'import-extra import-shopping' }, el('h3', {}, 'Shopping lists'),
        shop.status === 'not_allowed'
          ? el('p', { class: 'muted' }, 'This backup also holds shopping lists. Only someone who may change the shopping lists can import those; they are left out.')
          : el('p', {}, 'This backup also holds shopping lists, with their staples and aisles. They come along with the import: a list, line or staple of the backup replaces the one here with the same id, and nothing here is removed.')));
    }
    // the meal plan part likewise: taken when this visitor may change the plan
    const plan = report.meal_plan || {};
    if (plan.present) {
      extras.push(el('div', { class: 'import-extra import-meal-plan' }, el('h3', {}, 'Meal plan'),
        plan.status === 'not_allowed'
          ? el('p', { class: 'muted' }, 'This backup also holds a meal plan. Only someone who may change the meal plan can import it; it is left out.')
          : el('p', {}, 'This backup also holds a meal plan. It comes along with the import: an entry of the backup replaces the one here with the same id, and nothing here is removed.')));
    }

    // ---- apply and cancel ----------------------------------------------------------------------
    const errBox = el('div', { class: 'import-error' });
    const cancelBtn = button({ label: 'Cancel', class: 'import-cancel' });
    const body = () => ({
      preview_token: report.preview_token,
      choices: Object.fromEntries([...st.choices].sort((a, b) => a[0] - b[0]).map(([i, c]) => [String(i), c])),
      on_certain: st.onKind.certain, on_probable: st.onKind.probable, accounts: !!st.accounts,
    });
    const lock = (on) => { st.busy = on; cancelBtn.disabled = on; };
    const tryAgain = () => button({ label: 'Try again', icon: 'refresh', size: 'sm', onClick: apply });
    const previewAgain = (opts) => button({ label: 'Preview again', icon: 'refresh', size: 'sm', onClick: () => repreview(opts) });

    async function apply() {
      setKids(errBox);
      const b = body();
      // the same key while the same request is retried, so the server applies it once
      const key = st.attempts.keyFor(JSON.stringify([report.upload.id, b]));
      lock(true);
      setBusy(applyBtn, true, 'Importing…');
      st.phase = 'applying';
      try {
        const r = await api('/api/backup/import/' + encodeURIComponent(report.upload.id), { method: 'POST', headers: { 'Idempotency-Key': key }, body: b });
        st.attempts.done();
        state.dataChanged();
        if (b.accounts) loadSession();
        if (here()) showResult(r || {});
      } catch (e) {
        if (!here()) return;
        st.phase = 'preview';
        lock(false);
        setBusy(applyBtn, false);
        paintOutcome();
        showApplyProblem(e);
      }
    }

    function showApplyProblem(e) {
      const x = (e.data && e.data.error) || {};
      let box;
      if (e.status === 409 && x.reason === 'target_set_changed') {
        box = banner({ kind: 'warn', role: 'alert', title: 'The collection changed since this preview.', message: 'Somebody added or changed a recipe this import touches. Nothing was imported. Preview again to see what would happen now; your choices are kept where they still apply.', actions: [previewAgain()] });
      } else if (e.status === 404) {
        box = banner({ kind: 'error', title: 'This upload is no longer on the server.', message: 'Uploads wait about an hour for their import. Nothing was imported. Choose the files again.',
          actions: [button({ label: 'Choose the files again', icon: 'upload', size: 'sm', onClick: () => showPick().focus() })] });
      } else if (e.status === 428 || (e.status === 400 && /preview_token/.test(e.message))) {
        box = banner({ kind: 'warn', role: 'alert', title: 'This preview can no longer be used.', message: 'Nothing was imported. Preview again, then import.', actions: [previewAgain()] });
      } else if (e.status === 403 && x.group) {
        box = errorBanner(e, ' Nothing was imported. Preview again to see what you may choose now. ', previewAgain({ noReplace: x.group === 'modify' }));
      } else if (e.status === 422 && x.code === 'idempotency_key_reused') {
        st.attempts.done();
        box = banner({ kind: 'error', message: 'The server did not take this request. Nothing was imported; try again.', actions: [tryAgain()] });
      } else if (e.status === 0 || e.status === 500 || e.status === 502 || e.status === 504) {
        box = banner({ kind: 'error', title: e.status === 0 ? 'The connection was lost before the answer arrived.' : 'The server did not confirm the import.',
          message: 'It may or may not have been applied. Trying again is safe: the server recognises this import and never applies it twice.', actions: [tryAgain()] });
      } else if (e.status === 409 || e.status === 503) {
        box = errorBanner(e, ' Nothing was imported. Trying again is safe. ', tryAgain());
      } else {
        box = errorBanner(e, ' Nothing was imported.');
      }
      setKids(errBox, box);
      (box.querySelector('.banner-actions .btn') || applyBtn).focus();
    }

    /** Ask the server for the preview again, with the choices made so far. */
    async function repreview(opts = {}) {
      setKids(errBox, el('div', { class: 'busy-line', role: 'status' }, spinner(), el('span', {}, 'Looking at the collection again…')));
      lock(true);
      applyBtn.disabled = true;
      try {
        const b = body();
        delete b.preview_token;
        // the right to replace went away: the server refuses even a preview that asks for it
        if (opts.noReplace) {
          for (const [i, c] of [...st.choices]) if (c === 'use_imported') st.choices.delete(i);
          for (const k of Object.keys(st.onKind)) if (st.onKind[k] === 'use_imported') st.onKind[k] = DEFAULTS[k];
          Object.assign(b, body()); delete b.preview_token;
        }
        const r = await api('/api/backup/import/' + encodeURIComponent(report.upload.id), { method: 'POST', body: { ...b, preview: true } });
        if (!here()) return;
        st.attempts.done();
        showPreview(r, banner({ kind: 'info', message: 'This is the preview as the collection is now. Check the matches, then import.', focusable: true }));
        stage.querySelector('.import-note .banner')?.focus();
      } catch (e) {
        if (!here()) return;
        lock(false);
        applyBtn.disabled = false;
        if (e.status === 404) showApplyProblem(e);
        else { const box = errorBanner(e, ' ', previewAgain(opts)); setKids(errBox, box); box.querySelector('.btn')?.focus(); }
      }
    }

    applyBtn.addEventListener('click', apply);
    cancelBtn.addEventListener('click', async () => {
      if (st.busy) return;
      lock(true);
      applyBtn.disabled = true;
      let gone = true;
      try { await api('/api/backup/import/' + encodeURIComponent(report.upload.id), { method: 'DELETE' }); } catch (e) { gone = e.status === 404; }
      if (!here()) return;
      toast(gone ? 'Import cancelled. The upload is removed; nothing was changed.' : 'Import cancelled. Nothing was changed; the server removes the upload within the hour.', { kind: gone ? 'ok' : 'info' });
      showPick().focus();
    });

    paintOutcome();
    setKids(stage,
      note ? el('div', { class: 'import-note' }, note) : null,
      el('section', { class: 'card card-lg import-overview stack-sm', 'aria-labelledby': 'import-preview-title' },
        el('h2', { id: 'import-preview-title', tabindex: '-1' }, 'Preview'),
        summary, outcomeLine,
        up.origin ? el('p', { class: 'muted small import-origin' }, originText(up)) : null,
        up.expires_at ? el('p', { class: 'muted small' }, `Nothing is changed yet. The upload waits on the server until ${fmtDateTime(up.expires_at)}.`) : null),
      bulkBox,
      el('section', { class: 'import-list-section stack-sm', 'aria-labelledby': 'import-list-title' }, el('h2', { id: 'import-list-title' }, 'Files'), list.el),
      extras.length ? el('section', { class: 'card import-extras stack', 'aria-labelledby': 'import-extras-title' }, el('h2', { id: 'import-extras-title' }, 'What comes along'), extras) : null,
      errBox,
      el('div', { class: 'btn-row import-actions' }, applyBtn, cancelBtn));
    if (!note) stage.querySelector('#import-preview-title').focus({ preventScroll: true });
    window.scrollTo(0, 0);
  }

  // ---- 3. the result ------------------------------------------------------------------------
  function showResult(r) {
    st.phase = 'done';
    const s = r.summary || {};
    const items = r.items || [];
    const failed = s.failed || 0;
    const acc = r.accounts || {};
    const defs = r.definitions || {};
    const pics = r.pictures || {};
    const notes = [];
    if (r.changed !== false && (r.indexed === false || r.outcome === 'saved_index_pending')) {
      notes.push(banner({ kind: 'info', message: 'The recipes are saved. The list is catching up: a new recipe may take a moment before it opens.' }));
    }
    if (acc.status === 'imported') notes.push(banner({ kind: 'ok', message: 'The accounts of the backup were imported. Those people are logged out and log in with the passwords from the backup.' }));
    if (acc.status === 'failed') notes.push(banner({ kind: 'error', title: 'The accounts were not imported.', message: `${acc.error ? sentence(acc.error) + ' ' : ''}The recipes stay imported.` }));
    const shop = r.shopping || {};
    if (shop.status === 'imported') notes.push(banner({ kind: 'ok', message: shoppingWords(shop.report || {}) }));
    if (shop.status === 'failed') notes.push(banner({ kind: 'error', title: 'The shopping lists were not imported.', message: `${shop.error ? sentence(shop.error) + ' ' : ''}Nothing of the lists changed. The recipes stay imported.` }));
    if (shop.status === 'not_allowed') notes.push(banner({ kind: 'info', message: 'The shopping lists of the backup were left out: only someone who may change the shopping lists can import them.' }));
    const plan = r.meal_plan || {};
    if (plan.status === 'imported') notes.push(banner({ kind: 'ok', message: mealPlanWords(plan.report || {}) }));
    if (plan.status === 'failed') notes.push(banner({ kind: 'error', title: 'The meal plan was not imported.', message: `${plan.error ? sentence(plan.error) + ' ' : ''}Nothing of the plan changed. The recipes stay imported.` }));
    if (plan.status === 'not_allowed') notes.push(banner({ kind: 'info', message: 'The meal plan of the backup was left out: only someone who may change the meal plan can import it.' }));
    const defsAdded = (defs.added_tags || []).length + (defs.added_categories || []).length + (defs.added_groups || []).length + (defs.added_group_members || []).length;
    const also = [
      pics.added ? `${plural(pics.added, 'picture file')} added` : null,
      pics.missing ? `${plural(pics.missing, 'picture')} not found in the import or here` : null,
      (pics.failed || []).length ? `${plural(pics.failed.length, 'picture')} refused` : null,
      defs.changed && defsAdded ? `${plural(defsAdded, 'tag or category definition')} added` : null,
      defs.skipped ? 'the tag and category definitions were left alone' : null,
    ].filter(Boolean);

    const row = (it) => {
      const res = it.result;
      const title = titleOf(it);
      // where to read it: the recipe that was written, or the one that was kept
      const ref = res === 'added' || res === 'replaced' ? (it.id || it.path) : res === 'kept' || (res === 'skipped' && it.existing) ? ((it.existing && it.existing.id) || it.id || it.path) : null;
      return el('li', { class: ['import-item', 'is-' + res], dataset: { result: res } },
        el('div', { class: 'import-item-head' },
          ref ? el('a', { class: 'import-item-title', href: link.recipe(ref) }, title) : el('span', { class: 'import-item-title' }, title),
          el('span', { class: ['tag', 'import-kind', 'is-res-' + res] }, RESULT_LABEL[res] || res)),
        it.path && it.path !== title ? el('div', { class: 'import-item-file muted small' }, it.path) : it.name && it.name !== title ? el('div', { class: 'import-item-file muted small' }, it.name) : null,
        convertedInfo(it, false),
        it.reason ? el('p', { class: ['import-item-reason', res === 'failed' ? 'is-failed' : 'muted'] }, sentence(it.reason)) : null);
    };
    const rank = { failed: 0, added: 1, replaced: 2, kept: 3, skipped: 4 };
    const list = pagedList({
      items: [...items].map((it, n) => ({ it, n })).sort((a, b) => (rank[a.it.result] ?? 5) - (rank[b.it.result] ?? 5) || a.n - b.n).map((x) => x.it),
      label: 'What happened to each file', row,
      filters: [{ id: 'all', label: 'All', test: () => true }, ...['added', 'replaced', 'kept', 'skipped', 'failed'].map((k) => ({ id: k, label: RESULT_LABEL[k], test: (it) => it.result === k }))],
    });
    const head = el('h2', { id: 'import-result-title', tabindex: '-1' }, failed ? 'Import finished, with problems' : r.changed === false ? 'Nothing needed to change' : 'Import finished');
    setKids(stage,
      el('section', { class: 'card card-lg import-result stack-sm', 'aria-labelledby': 'import-result-title' },
        head,
        el('p', { class: 'import-summary' }, el('strong', {}, joinAnd([`${s.added || 0} added`, `${s.replaced || 0} replaced`, `${s.kept || 0} kept as they were`, `${s.skipped || 0} skipped`, `${failed} failed`]) + '.'),
          also.length ? ' Also: ' + joinAnd(also) + '.' : ''),
        notes,
        (defs.conflicts || []).length ? el('ul', { class: 'import-problems' }, defs.conflicts.slice(0, 20).map((c) => el('li', {}, sentence(c)))) : null,
        el('div', { class: 'btn-row' },
          button({ label: 'All recipes', variant: 'primary', href: link.home() }),
          button({ label: 'Import more', icon: 'upload', onClick: () => showPick().focus() }))),
      el('section', { class: 'import-list-section stack-sm', 'aria-labelledby': 'import-done-list-title' }, el('h2', { id: 'import-done-list-title' }, 'Files'), list.el));
    head.focus({ preventScroll: true });
    window.scrollTo(0, 0);
    announce(`Import finished: ${s.added || 0} added, ${s.replaced || 0} replaced, ${failed} failed.`);
  }

  showPick();
}

/**
 * The mark of a recipe converted from another app's export: "Converted from Paprika", the file
 * it came from, and (in the preview) what was guessed or left out: the first warnings, the rest
 * behind a disclosure. `null` for a recipe that was not converted.
 * @param {{ name?: string, converted?: { format: string, entry?: string, warnings?: string[] } }} it
 * @param {boolean} withWarnings
 * @returns {HTMLElement|null}
 */
export function convertedInfo(it, withWarnings) {
  const c = it.converted;
  if (!c) return null;
  const label = FORMAT_LABEL[c.format] || c.format;
  const warnings = withWarnings ? (c.warnings || []) : [];
  const list = (ws) => el('ul', { class: 'import-warnings small' }, ws.map((w) => el('li', {}, sentence(w))));
  const rest = warnings.slice(WARNINGS_SHOWN);
  return el('div', { class: 'import-converted' },
    el('p', { class: 'import-converted-from small' },
      el('span', { class: ['tag', 'import-format'] }, c.format === 'web-page' ? 'Read from a web page' : `Converted from ${label}`),
      c.entry && c.entry !== it.name ? el('span', { class: 'muted' }, ` from ${c.entry}`) : null),
    warnings.length ? list(warnings.slice(0, WARNINGS_SHOWN)) : null,
    rest.length ? disclosure({ plain: true, summary: `${plural(rest.length, 'more note')}`, body: list(rest) }) : null);
}

/**
 * Where a repository or folder import came from, as a sentence.
 * @param {{ kind: string, origin: { url?: string, path?: string, ref?: string, subdir?: string, commit?: string } }} up
 * @returns {string}
 */
export function originText(up) {
  const o = up.origin || {};
  if (up.kind === 'urls') return `From ${plural(o.urls || 0, 'web address', 'web addresses')}.`;
  const parts = [up.kind === 'git' ? `From the repository ${o.url || o.path || ''}` : `From the folder ${o.path || o.url || ''} on the server`];
  if (o.ref) parts.push(`branch or tag ${o.ref}`);
  if (o.subdir) parts.push(`folder ${o.subdir}`);
  if (o.commit) parts.push(`commit ${o.commit.slice(0, 12)}`);
  return parts.join(', ') + '.';
}

/**
 * A long list shown one page at a time, with filters that carry their counts. Only the items of
 * the page shown are in the document, so hundreds of items cost no more than fifty.
 * @param {{ items: object[], label: string, row: (item: object) => HTMLElement, filters: Array<{ id: string, label: string, test: (item: object) => boolean }> }} opts
 * @returns {{ el: HTMLElement, redraw: () => void }}
 */
function pagedList(opts) {
  let filter = opts.filters[0];
  let page = 0;
  const ul = el('ul', { class: 'import-list', 'aria-label': opts.label });
  const status = el('span', { class: 'import-page-status muted small', role: 'status' });
  const prev = button({ label: 'Previous', icon: 'chevron-left', size: 'sm' });
  const next = button({ label: 'Next', iconEnd: 'chevron-right', size: 'sm' });
  const pager = el('nav', { class: 'import-pager', 'aria-label': opts.label + ', pages' }, prev, status, next);
  const shown = opts.filters.map((f) => ({ f, n: opts.items.filter(f.test).length })).filter((x, i) => i === 0 || x.n > 0);
  const pills = shown.map(({ f, n }) => {
    const b = el('button', { type: 'button', class: 'pill import-filter', 'aria-pressed': 'false', dataset: { filter: f.id } }, el('span', {}, f.label), el('span', { class: 'count' }, String(n)));
    b.addEventListener('click', () => { filter = f; page = 0; draw(); });
    return b;
  });
  function draw() {
    const all = opts.items.filter(filter.test);
    const pages = Math.max(1, Math.ceil(all.length / PAGE_SIZE));
    page = Math.min(page, pages - 1);
    const from = page * PAGE_SIZE;
    const part = all.slice(from, from + PAGE_SIZE);
    setKids(ul, part.map(opts.row));
    pills.forEach((b) => b.setAttribute('aria-pressed', String(b.dataset.filter === filter.id)));
    status.textContent = all.length ? `${from + 1} to ${from + part.length} of ${all.length}` : 'Nothing to show';
    prev.disabled = page === 0;
    next.disabled = page >= pages - 1;
    pager.hidden = pages <= 1;
  }
  prev.addEventListener('click', () => { if (page > 0) { page -= 1; draw(); if (prev.disabled) next.focus(); ul.scrollIntoView({ block: 'nearest' }); } });
  next.addEventListener('click', () => { page += 1; draw(); if (next.disabled) prev.focus(); ul.scrollIntoView({ block: 'nearest' }); });
  draw();
  const box = el('div', { class: 'import-list-box stack-sm' },
    shown.length > 2 ? el('div', { class: 'import-filters', role: 'group', 'aria-label': 'Show' }, pills) : null,
    ul, pager);
  return { el: box, redraw: draw };
}

/**
 * Every http or https address in a text, in order, each once. Punctuation that ends a
 * sentence is not taken as part of an address.
 * @param {string} text
 * @returns {string[]}
 */
export function extractUrls(text) {
  const out = [];
  const seen = new Set();
  for (const m of String(text || '').matchAll(/https?:\/\/[^\s"'<>\\^`{|}]+/gi)) {
    let u = m[0].replace(/[.,;:!?]+$/, '');
    // a closing bracket belongs to the address only when it opened one
    while (/[)\]]$/.test(u) && (u.split('(').length < u.split(')').length || u.split('[').length < u.split(']').length)) u = u.slice(0, -1).replace(/[.,;:!?]+$/, '');
    if (!/^https?:\/\/[^/?#]+/i.test(u) || seen.has(u)) continue;
    seen.add(u);
    out.push(u);
  }
  return out;
}

/**
 * The addresses of a bookmarks file (the Netscape bookmarks HTML that browsers export: every
 * `href`), or of any text file.
 * @param {string} text
 * @returns {string[]}
 */
export function urlsFromFile(text) {
  const t = String(text || '');
  const hrefs = [...t.matchAll(/\bhref\s*=\s*(?:"([^"]*)"|'([^']*)')/gi)].map((m) => decodeEntities(m[1] ?? m[2] ?? '').trim());
  const links = hrefs.filter((h) => /^https?:\/\//i.test(h));
  return links.length ? extractUrls(links.join('\n')) : extractUrls(decodeEntities(t));
}

/** The few character references a bookmarks file uses in an address. */
function decodeEntities(s) {
  return s.replace(/&(amp|lt|gt|quot|#39|#x27);/gi, (_, e) => ({ amp: '&', lt: '<', gt: '>', quot: '"', '#39': "'", '#x27': "'" })[e.toLowerCase()]);
}

/** One address of a batch being read, with its status. */
function urlRow(it) {
  const status = URL_STATUS[it.status] || it.status;
  return el('li', { class: ['import-url-item', 'is-' + it.status] },
    el('span', { class: ['tag', 'import-url-status', 'is-' + it.status] }, status),
    el('span', { class: 'import-url-text' },
      it.title ? el('strong', {}, it.title) : null,
      it.title ? ' ' : null,
      el('span', { class: 'muted import-url-addr' }, it.url),
      it.method ? el('span', { class: 'muted small' }, ` (read ${METHOD_LABEL[it.method] || it.method})`) : null,
      it.reason ? el('span', { class: 'import-url-reason small' }, ` ${sentence(it.reason)}`) : null));
}

/**
 * Leaving the page. An upload that is being sent is stopped; a preview that is waiting is
 * removed from the server, after asking when choices were made. An import that is being applied
 * is left to finish. Closing the tab asks nothing: the server removes the upload by itself.
 * @param {{ unload?: boolean }} [opts]
 */
export async function leave({ unload = false } = {}) {
  const st = active;
  if (!st || unload) return true;
  if (st.phase === 'uploading' && st.upload) { st.upload.abort(); active = null; return true; }
  if (st.phase === 'reading' && st.batch) {
    const ok = await confirmDialog({ title: 'Stop reading the addresses?', message: 'Nothing has been imported yet. What was read so far is dropped.', confirmLabel: 'Leave', cancelLabel: 'Stay', danger: true });
    if (!ok) return false;
    if (st.stopPolling) st.stopPolling();
    api('/api/backup/import/' + encodeURIComponent(st.batch), { method: 'DELETE' }).catch(() => {});
    active = null;
    return true;
  }
  if (st.phase === 'preview' && st.report && st.report.upload) {
    if (st.touched) {
      const ok = await confirmDialog({ title: 'Leave this import?', message: 'Nothing has been imported yet. The upload is removed and the choices you made are lost.', confirmLabel: 'Leave', cancelLabel: 'Stay', danger: true });
      if (!ok) return false;
    }
    api('/api/backup/import/' + encodeURIComponent(st.report.upload.id), { method: 'DELETE' }).catch(() => {});
  }
  active = null;
  return true;
}
