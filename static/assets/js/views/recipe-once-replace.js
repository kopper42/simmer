// Replace the original with a variation (docs/DRAFTS.md, "Variations of a saved recipe"): the
// sheet behind "Replace original…" on the temporary view of a variation used once
// (views/recipe-once.js calls openReplace({ entry, onReplaced })). It loads the original as it is
// now and refuses when the recipe was changed after the variation was made (its revision is not
// the one the variation was made from), so a newer edit is never lost; the variation can still be
// saved as a new recipe. Otherwise it shows what would change as a line diff (drawn like the
// History sheet's), with "Keep the original title" and "Keep the source and author", and saves
// with PUT /api/recipes/{id}: the whole new file, the revision the variation was made from and the
// instruction, which names the commit ("Replace recipe with a variation: …"). The current version
// stays in the recipe's history.
//
// The new file is the CURRENT file patched (replacementText, a pure function): the variation's
// steps, description, yield and times; everything else of the original stays (id, tags,
// categories, pictures, its own adapted_from, unknown keys, comments, `>>` lines of the steps and
// its trailing Notes section, verbatim). Step pictures the variation does not have are lost; the
// sheet says how many. This module never touches the store of temporary variations and never
// navigates: the caller does both in onReplaced().

import { el, setKids } from '../core/dom.js';
import { api, WriteContract, saveAttempts } from '../core/api.js';
import { patchCookSource, splitHeader, readField } from '../core/cooktext.js';
import { plural } from '../core/format.js';
import { sheet, button, banner, errorBanner, busyLine, setBusy, toast } from '../core/ui.js';
import * as state from '../core/state.js';
import { diffView } from './recipe-history.js';

/** Lines of context around each change in the diff. */
const CONTEXT = 3;
/** Above this many line pairs the diff is not worked out line by line (whole text removed and added). */
const MAX_DIFF_CELLS = 4_000_000;

// ---- the new text (pure) ------------------------------------------------------------------------

/**
 * The kind of each line, as src/cooklang.rs LineClassifier reads it: 'block' inside a `[- -]`
 * comment that started on an earlier line, 'blank', 'meta' (`>>`), 'note' (`>`), 'section' (`=`)
 * or 'text'.
 * @param {string[]} lines
 * @returns {string[]}
 */
function classify(lines) {
  let inBlock = false;
  return lines.map((l) => {
    if (inBlock) { if (l.includes('-]')) inBlock = false; return 'block'; }
    const t = l.trimStart();
    if (t.trimEnd() === '') return 'blank';
    if (t.startsWith('>>')) return 'meta';
    if (t.startsWith('>')) return 'note';
    if (t.startsWith('=')) return 'section';
    const o = l.lastIndexOf('[-');
    if (o >= 0) { const c = l.lastIndexOf('-]'); if (c < o + 2) inBlock = true; }
    return 'text';
  });
}

/** Whether a section heading line names the notes section ("Notes" in any case and spacing). */
const isNotesHeading = (line) => line.trim().replace(/^=+|=+$/g, '').trim().toLowerCase() === 'notes';

/**
 * A recipe body split into its `>>` lines, its steps and a trailing Notes section (the last
 * section, when it is named Notes; src/recipe_note.rs). `notes` is the section's text from its
 * heading to the end, as it is ('' when there is none); `steps` is everything else without the
 * `>>` lines.
 * @param {string} body
 * @returns {{ meta: string[], steps: string, notes: string }}
 */
export function splitBody(body) {
  const lines = String(body || '').replace(/\r\n/g, '\n').split('\n');
  const kinds = classify(lines);
  let last = -1;
  kinds.forEach((k, i) => { if (k === 'section') last = i; });
  const cut = last >= 0 && isNotesHeading(lines[last]) ? last : lines.length;
  const meta = [], rest = [];
  for (let i = 0; i < cut; i++) (kinds[i] === 'meta' ? meta : rest).push(lines[i]);
  return { meta, steps: rest.join('\n'), notes: cut < lines.length ? lines.slice(cut).join('\n') : '' };
}

/** Steps compared as text: blank lines at either end and trailing spaces do not count. */
const sameSteps = (a, b) => {
  const n = (s) => s.split('\n').map((l) => l.trimEnd()).join('\n').replace(/^\n+|\n+$/g, '');
  return n(a) === n(b);
};

/** The step picture paths of a text (`[- image: <path> -]`, docs/IMAGES.md). */
const stepPictures = (text) => [...String(text || '').matchAll(/\[-\s*image\s*:\s*(\S+?)\s*-\]/g)].map((m) => m[1]);

/** A time value of the header in minutes (`25`, `25 minutes`, `1 hour`), or null. */
function minutesOf(v) {
  const m = String(v || '').trim().match(/^(\d+(?:\.\d+)?)\s*([a-z]*)\.?$/i);
  if (!m) return null;
  const n = Number(m[1]), u = m[2].toLowerCase();
  if (!u || /^(m|min|mins|minute|minutes)$/.test(u)) return n;
  if (/^(h|hr|hrs|hour|hours)$/.test(u)) return n * 60;
  return null;
}

/** A text for comparing titles: lower case, letters and digits only. */
const titleKey = (s) => String(s || '').toLowerCase().replace(/[^\p{L}\p{N}]+/gu, '');

/**
 * Whether the variation's title is really another title than the original's: not the same
 * ignoring case and punctuation, and not the original's title plus " (variation)" (what the
 * server gives a variation whose model wrote no new title).
 * @param {string} original
 * @param {string} variation
 * @returns {boolean}
 */
export function titleDiffers(original, variation) {
  const o = String(original || '').trim(), v = String(variation || '').trim();
  if (!v || titleKey(v) === titleKey(o)) return false;
  return v !== `${o} (variation)`;
}

/**
 * The original's source and author as the editor reads them (views/editor.js `show`): the detail
 * shows the author as `source` when the file has no source key, and that is not a source.
 * @param {object} r recipe detail (GET /api/recipes/{id})
 * @returns {{ source: string, author: string }}
 */
export function sourceAndAuthor(r) {
  const cook = (r && r.cook_source) || '';
  const author = r && r.author != null ? String(r.author) : (readField(cook, 'author') || '');
  const source = r && r.source && !(author && r.source === author && readField(cook, 'source') == null) ? String(r.source) : '';
  return { source, author };
}

/**
 * The new .cook text: the current file with the variation's steps, description, yield and times
 * (a value the draft does not have leaves the original's), its title when `keepTitle` is false,
 * and source and author removed when `keepSourceAuthor` is false. Everything else of the
 * original stays: every other header key and line, the `>>` lines of its body (at the top of
 * the new body) and its trailing Notes section, verbatim (the variation's own Notes section is
 * cut off). The draft's adapted_from is never written.
 * @param {string} cookSource the original's file as it is now
 * @param {object} draft the variation (POST /api/recipes/draft): title, description, servings,
 *   servings_text, prep_minutes, cook_minutes, body
 * @param {{ keepTitle?: boolean, keepSourceAuthor?: boolean }} [choices] both true by default
 * @returns {{ text: string, changed: boolean, stepPicturesLost: number, metaLines: number, notesKept: boolean }}
 */
export function replacementText(cookSource, draft, { keepTitle = true, keepSourceAuthor = true } = {}) {
  const source = String(cookSource || '').replace(/\r\n/g, '\n');
  const d = draft || {};
  const parts = splitHeader(source);
  const orig = splitBody(parts.body);
  const vari = splitBody(d.body || '');

  // the body: the original's `>>` lines, the variation's steps, the original's notes
  let body;
  if (sameSteps(orig.steps, vari.steps)) body = parts.body;
  else {
    const pieces = [];
    if (orig.meta.length) pieces.push(orig.meta.join('\n'));
    const steps = vari.steps.replace(/^\n+/, '').trimEnd();
    if (steps) pieces.push(steps);
    if (orig.notes) pieces.push(orig.notes.trimEnd());
    body = pieces.join('\n\n') + '\n';
  }

  // the header: only the keys that really change are rewritten
  const changes = {};
  const text = (v) => (v == null ? '' : String(v).trim());
  if (!keepTitle && text(d.title) && text(d.title) !== (readField(source, 'title') || '').trim()) changes.title = text(d.title).replace(/\s+/g, ' ');
  if (text(d.description) && text(d.description) !== (readField(source, 'description') || '').trim()) changes.description = text(d.description);
  const servings = /\p{L}/u.test(text(d.servings_text)) ? text(d.servings_text) : (d.servings != null && text(d.servings) ? text(d.servings) : '');
  if (servings && servings !== (readField(source, 'servings') || '').trim()) changes.servings = servings;
  for (const [field, key] of [['prep', 'prep_minutes'], ['cook', 'cook_minutes']]) {
    const n = d[key];
    if (n == null || n === '' || !Number.isFinite(Number(n)) || Number(n) <= 0) continue;
    if (minutesOf(readField(source, field)) !== Number(n)) changes[field] = String(Number(n));
  }
  let out = patchCookSource(source, body, changes).text;
  if (!keepSourceAuthor) {
    // every spelling of the keys (`source`, `url`, …): one patch removes the first one found
    for (const field of ['source', 'author']) {
      for (let i = 0; i < 8 && readField(out, field) != null; i++) out = patchCookSource(out, splitHeader(out).body, { [field]: '' }).text;
    }
  }

  // step pictures of the original that the new text does not have (each path counted once per use)
  const left = stepPictures(out);
  let lost = 0;
  for (const p of stepPictures(source)) {
    const i = left.indexOf(p);
    if (i >= 0) left.splice(i, 1); else lost += 1;
  }
  return { text: out, changed: out !== source, stepPicturesLost: lost, metaLines: orig.meta.length, notesKept: !!orig.notes };
}

/**
 * A unified diff of two texts, line by line (longest common subsequence), with `context` lines
 * around each change and `@@ -a,b +c,d @@` hunk headers; '' when they are the same. No file
 * header lines.
 * @param {string} a
 * @param {string} b
 * @param {number} [context]
 * @returns {string}
 */
export function lineDiff(a, b, context = CONTEXT) {
  if (a === b) return '';
  const strip = (s) => { const x = s.replace(/\r\n/g, '\n').split('\n'); if (x.at(-1) === '') x.pop(); return x; };
  const A = strip(a), B = strip(b);
  const n = A.length, m = B.length;
  const ops = [];
  if ((n + 1) * (m + 1) > MAX_DIFF_CELLS) {
    A.forEach((l) => ops.push(['-', l])); B.forEach((l) => ops.push(['+', l]));
  } else {
    // lcs[i][j]: the longest common subsequence of A[i..] and B[j..]
    const w = m + 1;
    const lcs = new Uint32Array((n + 1) * w);
    for (let i = n - 1; i >= 0; i--) {
      for (let j = m - 1; j >= 0; j--) lcs[i * w + j] = A[i] === B[j] ? lcs[(i + 1) * w + j + 1] + 1 : Math.max(lcs[(i + 1) * w + j], lcs[i * w + j + 1]);
    }
    let i = 0, j = 0;
    while (i < n && j < m) {
      if (A[i] === B[j]) { ops.push([' ', A[i]]); i++; j++; }
      else if (lcs[(i + 1) * w + j] >= lcs[i * w + j + 1]) ops.push(['-', A[i++]]);
      else ops.push(['+', B[j++]]);
    }
    while (i < n) ops.push(['-', A[i++]]);
    while (j < m) ops.push(['+', B[j++]]);
  }
  // line numbers before each op
  const posA = [], posB = [];
  let pa = 0, pb = 0;
  for (const [t] of ops) { posA.push(pa); posB.push(pb); if (t !== '+') pa++; if (t !== '-') pb++; }
  const changed = ops.map((o, k) => (o[0] === ' ' ? -1 : k)).filter((k) => k >= 0);
  if (!changed.length) return '';
  const out = [];
  for (let c = 0; c < changed.length;) {
    let e = c;
    while (e + 1 < changed.length && changed[e + 1] - changed[e] - 1 <= 2 * context) e++;
    const from = Math.max(0, changed[c] - context), to = Math.min(ops.length, changed[e] + context + 1);
    const slice = ops.slice(from, to);
    const ca = slice.filter((o) => o[0] !== '+').length, cb = slice.filter((o) => o[0] !== '-').length;
    out.push(`@@ -${ca ? posA[from] + 1 : posA[from]},${ca} +${cb ? posB[from] + 1 : posB[from]},${cb} @@`);
    for (const [t, l] of slice) out.push(t + l);
    c = e + 1;
  }
  return out.join('\n') + '\n';
}

// ---- the sheet --------------------------------------------------------------------------------

/**
 * Open the Replace sheet for a variation used once.
 * @param {{ entry: { key: string, recipeId: string, recipeTitle: string, revision: string|null, instruction: string,
 *   draft: object, warnings?: string[], method?: string, model?: string|null, made?: number, owner?: string|null },
 *   onReplaced?: () => void }} opts
 * @returns {ReturnType<typeof sheet>}
 */
export function openReplace({ entry, onReplaced }) {
  const box = el('div', { class: 'once-replace stack' }, busyLine('Loading the recipe…'));
  const status = el('div', { class: 'once-replace-status' });
  let ctl;
  const cancel = button({ label: 'Cancel', onClick: () => ctl.close(false) });
  const replace = button({ label: 'Replace', icon: 'refresh', variant: 'danger', class: 'once-replace-go' });
  replace.hidden = true;
  ctl = sheet({
    title: `Replace “${String(entry.recipeTitle || 'the recipe').trim()}”`, size: 'wide', class: 'once-replace-sheet',
    body: [box, status], actions: [el('div', { class: 'btn-row' }, cancel, replace)], initialFocus: cancel,
  });
  load();
  return ctl;

  async function load() {
    setKids(box, busyLine('Loading the recipe…'));
    let r;
    try {
      r = await api('/api/recipes/' + encodeURIComponent(entry.recipeId));
    } catch (e) {
      if (!box.isConnected) return;
      if (e.status === 404 || e.status === 410) {
        setKids(box, banner({ kind: 'error', title: 'Nothing to replace', message: 'The original recipe is gone: it was deleted or cannot be found. You can still save the variation as a new recipe.' }));
      } else {
        setKids(box, errorBanner(e, ' ', button({ label: 'Try again', size: 'sm', onClick: () => load() })));
      }
      return;
    }
    if (!box.isConnected) return;
    if (!entry.revision || WriteContract.revisionOf(r) !== entry.revision) {
      setKids(box, banner({ kind: 'warn', title: 'Cannot replace this recipe',
        message: `“${r.title || entry.recipeTitle}” was changed after this variation was made, so the variation cannot replace it. You can still save it as a new recipe.` }));
      cancel.querySelector('span').textContent = 'Close';
      return;
    }
    confirmView(r);
  }

  function confirmView(r) {
    const draft = entry.draft || {};
    const cook = r.cook_source || '';
    const title = r.title || entry.recipeTitle || 'this recipe';
    const varTitle = String(draft.title || '').trim();
    const sa = sourceAndAuthor(r);
    const titleBox = titleDiffers(title, varTitle) ? el('input', { type: 'checkbox', name: 'keep-title', checked: true }) : null;
    const saBox = sa.source || sa.author ? el('input', { type: 'checkbox', name: 'keep-source-author', checked: true }) : null;
    const saWhat = [sa.source ? `Source: ${sa.source}` : null, sa.author ? `Author: ${sa.author}` : null].filter(Boolean).join(' · ');
    const pics = el('div', { class: 'once-replace-pictures' });
    const nothing = el('div', { class: 'once-replace-nothing' });
    const changes = el('div', { class: 'once-replace-diff' });
    const choices = titleBox || saBox
      ? el('div', { class: 'once-replace-choices stack', role: 'group', 'aria-label': 'What to keep from the original' },
        titleBox ? el('label', { class: 'check' }, titleBox, el('span', {}, `Keep the original title (otherwise: ${varTitle})`)) : null,
        saBox ? el('div', {},
          el('label', { class: 'check' }, saBox, el('span', {}, 'Keep the source and author')),
          el('p', { class: 'hint' }, saWhat)) : null)
      : null;
    let result;
    const paint = () => {
      result = replacementText(cook, draft, { keepTitle: titleBox ? titleBox.checked : true, keepSourceAuthor: saBox ? saBox.checked : true });
      setKids(changes, diffView(lineDiff(cook.replace(/\r\n/g, '\n'), result.text),
        { label: 'Changes to the recipe text: lines starting with + are added, with − removed', empty: 'Nothing changes in the recipe text.', meta: false }));
      const n = result.stepPicturesLost;
      setKids(pics, n ? banner({ kind: 'warn', role: null, message: `${plural(n, 'step picture')} of the original ${n === 1 ? 'is' : 'are'} removed: the variation does not have ${n === 1 ? 'it' : 'them'}.` }) : null);
      setKids(nothing, result.changed ? null : banner({ kind: 'info', message: 'The variation has nothing to change in this recipe.' }));
      replace.hidden = !result.changed;
    };
    titleBox?.addEventListener('change', paint);
    saBox?.addEventListener('change', paint);
    setKids(box,
      el('p', {}, `“${title}” is replaced by this variation: its steps, description, yield and times. The recipe keeps its tags, categories and pictures.`),
      choices,
      el('h3', { class: 'once-replace-heading' }, 'Changes'),
      changes,
      pics,
      nothing,
      el('p', { class: 'muted small' }, 'The current version stays in the recipe’s history and can be restored from there.'));
    paint();

    const attempts = saveAttempts();
    const locked = (on) => { if (titleBox) titleBox.disabled = on; if (saBox) saBox.disabled = on; };
    replace.onclick = () => save();

    async function save() {
      const text = result.text;
      const key = attempts.keyFor('replace:' + entry.recipeId + ':' + entry.revision + ':' + entry.instruction + ':' + text);
      setKids(status);
      setBusy(replace, true, 'Replacing…');
      locked(true);
      const req = WriteContract.request({ method: 'PUT', revision: entry.revision, key, body: { cook: text, variation_instruction: entry.instruction } });
      try {
        const res = await api('/api/recipes/' + encodeURIComponent(r.id || entry.recipeId), req);
        done(WriteContract.outcome(res.status, res.data));
      } catch (e) {
        await failed(e, key);
      }
    }

    function done(out) {
      attempts.done();
      toast(out && out.indexable === false
        ? `Replaced “${title}”, but the recipe cannot be shown: the saved file could not be read.`
        : `Replaced “${title}” with the variation.`, out && out.indexable === false ? { kind: 'error' } : {});
      ctl.close(true);
      state.dataChanged();
      if (onReplaced) onReplaced();
    }

    async function failed(e, key) {
      if (!status.isConnected) return;
      const stop = (msg) => {
        setBusy(replace, false); replace.hidden = true; locked(true);
        cancel.querySelector('span').textContent = 'Close';
        setKids(status, banner({ kind: 'error', title: 'Not replaced', message: msg }));
      };
      const retry = (msg) => {
        setBusy(replace, false); locked(false);
        setKids(status, banner({ kind: 'error', title: 'Not replaced', message: msg }));
      };
      const kind = WriteContract.classify(e);
      if (kind === 'revision_mismatch') {
        attempts.done();
        stop(`“${title}” was changed after this variation was made, so the variation cannot replace it. You can still save it as a new recipe.`);
      } else if (kind === 'deleted') {
        attempts.done();
        stop('The original recipe was deleted. You can still save the variation as a new recipe.');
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
        setBusy(replace, false); locked(false);
        setKids(status, errorBanner(e));
      }
    }
  }
}
