// Editor (#/new/type, #/r/:id/edit): one calm form ("About", "Ingredients and steps"), a live
// preview rendered like the recipe page, a sticky bar with Save, Cancel and the save status.
//
// The save rules:
// - a new recipe sends the structured fields plus the body (POST /api/recipes);
// - an edit sends the complete file text (`cook`) built from the file as loaded, with only the
//   changed header keys rewritten (patchCookSource), plus the revision (If-Match and
//   expected_revision) — unknown front-matter keys, comments and layout are kept;
// - every save carries an idempotency key from saveAttempts(): the same key while the same
//   request is retried, a new key once the request changes;
// - each outcome and error of WriteContract gets its own presentation and choices.
// New here: the insert toolbar, the help disclosure, the Form | Preview switch on narrow
// screens, the unsaved-changes guard (leave()), and keeping the form across a trip to the Add
// screens or the login page (a "parked" form in sessionStorage).
// Pictures (docs/IMAGES.md, views/editor-pictures.js): the "Pictures" section writes the
// `image` and `images` keys (a new recipe sends them as fields; an edit patches the front matter
// through cooktext like any other key); the toolbar's Picture button uploads a picture and writes
// `[- image: <path> -]` at the cursor. Save waits for uploads. The original pictures (the card or page
// the recipe was read from: a picture draft's `source_images`) are the `source_images` key: a new
// recipe sends them as the field when there are any, an edit patches the key like `images`, so a
// recipe whose detail has no `source_images` (an older server) keeps the key exactly as in the file.
// Draft queue (docs/DRAFTS.md, views/draft-queue.js): while a queue of two
// or more recipes is walked, editorQueue() supplies the item's draft, the queue bar (Skip, Back to
// list) and "Save and next"; a saved item opens the next one. Everything else is unchanged.
// Recipe quality: an Author field beside Source (`author`
// front-matter key, sent and patched like `source`); the preview's advisory `warnings` in a calm
// "Suggestions" panel under the steps (never blocks saving); a draft's `suggested_tags` and
// `suggested_categories` put into the label inputs when the draft opens (marked there, listed in
// the notice with "Remove all"; one that is removed is a one-tap "add" chip under its input); a draft's `author` and
// `servings_text` (else `servings`) fill the form.
// Variations (views/recipe-variation.js, docs/DRAFTS.md): a draft with `adapted_from` (the
// original's id) saves it as the front matter key `adapted_from`; its notice says it is an AI
// variation of the original. A recipe with an original (a saved variation, or such a draft) shows
// the row "Variation of <title>" (linked; "a recipe that no longer exists" when the id resolves to
// nothing) with Remove: the key is dropped on save (an edit patches it out of the file like any
// header key), and "Put back" undoes that before saving. The row is about saved data and shows
// whatever the AI features. A recipe without an original offers "Mark as a variation of…" under
// Advanced/File: a search of the recipes (GET /api/recipes?q=, never the recipe itself) whose pick
// fills the row; it is saved as the key like a draft's original.
// A draft image on a variation is the original's main picture, copied when the sheet asked for it
// (`image_generated` when the original marks the picture as made by AI).
// A new dish of the meal plan's suggestions (views/meal-plan-suggest.js, docs/MEAL_PLAN.md 14.6):
// the hand-off carries `dish: true` and `plan: { day, servings, title }` (day null: the shelf). The
// target travels with the form (parked with it, taken over only from the hand-off that brings it,
// so another draft never inherits it), is shown in a line under the notice with "Do not plan it",
// and is planned (POST /api/meal-plan/entries) once the recipe is saved; leaving without saving
// plans nothing.

import { el, setKids, uid, on } from '../core/dom.js';
import { icon } from '../core/icons.js';
import { api, WriteContract, saveAttempts, pollUntilIndexed, loadTaxonomy } from '../core/api.js';
import * as state from '../core/state.js';
import { link, navigate, reload, setTitle, onRoute } from '../core/router.js';
import { splitHeader, patchCookSource, FIELD_KEYS, readPictureFields, readGeneratedFlag, readField, normKey } from '../core/cooktext.js';
import { renderRecipeBody, metaList, staleBanner, flattenSteps } from '../core/render.js';
import { picture, pictureLimits } from '../core/pictures.js';
import { picturesSection, stepPictureToken } from './editor-pictures.js';
import { editorQueue, endEditing } from './draft-queue.js';
import { write as planWrite, ENTRIES as PLAN_ENTRIES, dayLong } from './meal-plan-common.js';
import {
  button, setBusy, input, textarea, select, field, chipInput, banner, errorBanner, toast, tag,
  confirmDialog, disclosure, segmented, pageHead, spinner, announce,
} from '../core/ui.js';

// An edit keeps its path, so a slug collision the preview reports for a changed title does not apply.
const SAVED_EXISTS_RE = /already exists; pick a different title or slug$/;
const PREVIEW_DEBOUNCE_MS = 280;
/** How long after the last edit the "Unsaved changes" line is checked against the saved form (ms). */
const DIRTY_CHECK_MS = 300;
const PARK_KEY = 'simmer-editor-parked';
const WIDE = '(min-width: 1024px)';

/** The editor currently shown (for leave()), or null. */
let active = null;

// ---- parked form (kept across a trip to the Add screens or the login page) ----------------------

function park(data) {
  try { sessionStorage.setItem(PARK_KEY, JSON.stringify(data)); } catch { /* storage unavailable */ }
}
function takeParked(route) {
  let p = null;
  try {
    p = JSON.parse(sessionStorage.getItem(PARK_KEY) || 'null');
    if (p && p.route === route && p.user === state.user()) sessionStorage.removeItem(PARK_KEY);
    else p = null;
  } catch { p = null; }
  return p;
}

// ---- Cooklang insertion ---------------------------------------------------------------------------

/**
 * Cooklang for one insert-toolbar item. Names are always written with braces, so names with
 * spaces work and the end of the name is never ambiguous.
 * @param {'ingredient'|'cookware'|'timer'|'section'|'note'} kind
 * @param {{ name?: string, qty?: string, unit?: string, text?: string }} v
 * @returns {string}
 */
function cooklangFor(kind, v) {
  const clean = (s) => String(s || '').replace(/[{}\n\r]/g, '').trim();
  const name = clean(v.name), qty = clean(v.qty).replace(/%/g, ''), unit = clean(v.unit).replace(/%/g, '');
  const amount = qty ? (unit ? `${qty}%${unit}` : qty) : '';
  switch (kind) {
    case 'ingredient': return `@${name}{${amount}}`;
    case 'cookware': return `#${name}{}`;
    case 'timer': return `~${name}{${amount}}`;
    case 'section': return `== ${name} ==`;
    case 'note': return `> ${String(v.text || '').replace(/\s*\n\s*/g, ' ').trim()}`;
    default: return '';
  }
}

/**
 * Insert `text` into the text area at [start, end) so that Ctrl+Z undoes it (execCommand
 * 'insertText' where the browser supports it, else setRangeText plus an input event).
 * `block` puts the text on its own line, with a blank line before and after.
 * @param {HTMLTextAreaElement} ta
 * @param {string} text
 * @param {{ start: number, end: number, block?: boolean }} at
 */
function insertText(ta, text, at) {
  const v = ta.value;
  const start = Math.max(0, Math.min(at.start, v.length)), end = Math.max(start, Math.min(at.end, v.length));
  const before = v.slice(0, start), after = v.slice(end);
  let full;
  if (at.block) {
    const lead = before === '' || before.endsWith('\n\n') ? '' : before.endsWith('\n') ? '\n' : '\n\n';
    const trail = after === '' ? '\n' : after.startsWith('\n\n') ? '' : after.startsWith('\n') ? '\n' : '\n\n';
    full = lead + text + trail;
  } else {
    const lead = before && !/[\s(]$/.test(before) ? ' ' : '';
    const trail = after && /^[\w@#~]/.test(after) ? ' ' : '';
    full = lead + text + trail;
  }
  ta.focus();
  ta.setSelectionRange(start, end);
  let done = false;
  try { done = typeof document.execCommand === 'function' && document.execCommand('insertText', false, full) && ta.value !== v; } catch { done = false; }
  if (!done) {
    ta.setRangeText(full, start, end, 'end');
    ta.dispatchEvent(new Event('input', { bubbles: true }));
  }
  // the caret after the inserted markup (before a trailing blank line of a block)
  const caret = start + full.length - (at.block ? full.length - full.lastIndexOf(text) - text.length : 0);
  ta.setSelectionRange(caret, caret);
}

const INSERTS = [
  { kind: 'ingredient', label: 'Ingredient', icon: 'ingredient', title: 'Insert an ingredient' },
  { kind: 'cookware', label: 'Cookware', icon: 'cookware', title: 'Insert cookware' },
  { kind: 'timer', label: 'Timer', icon: 'timer', title: 'Insert a timer' },
  { kind: 'section', label: 'Section', icon: 'section', title: 'Insert a section heading' },
  { kind: 'note', label: 'Note', icon: 'note', title: 'Insert a note' },
];

/**
 * The insert toolbar above the Cooklang text area: each button opens a small popover asking for
 * what is needed and writes correct Cooklang at the cursor.
 * @param {HTMLTextAreaElement} ta
 * @returns {{ el: HTMLElement, close: () => void, buttons: HTMLButtonElement[] }}
 */
function insertToolbar(ta, opts = {}) {
  let sel = { start: 0, end: 0 };
  let openKind = null, offDoc = null;
  const popId = uid('insert-pop');
  const pop = el('div', { class: 'insert-pop', id: popId, role: 'dialog', hidden: true });
  const buttons = INSERTS.map((it) => {
    const b = button({ label: it.label, icon: it.icon, size: 'sm', variant: 'quiet', class: 'insert-btn', attrs: { 'aria-haspopup': 'dialog', 'aria-expanded': 'false', 'aria-controls': popId, title: it.title, dataset: { kind: it.kind } } });
    // remember the selection before the button takes focus
    b.addEventListener('pointerdown', () => { sel = { start: ta.selectionStart, end: ta.selectionEnd }; });
    b.addEventListener('click', () => (openKind === it.kind ? close(true) : open(it, b)));
    return b;
  });
  // Picture: upload a picture for the step being edited; its token goes in at the cursor
  if (opts.onPicture) {
    const pb = button({ label: 'Picture', icon: 'image', size: 'sm', variant: 'quiet', class: 'insert-btn', attrs: { title: 'Add a picture to this step', dataset: { kind: 'picture' } } });
    pb.addEventListener('pointerdown', () => { sel = { start: ta.selectionStart, end: ta.selectionEnd }; });
    pb.addEventListener('click', () => {
      close(false);
      if (document.activeElement === ta) sel = { start: ta.selectionStart, end: ta.selectionEnd };
      const at = { ...sel }, before = ta.value;
      opts.onPicture((path) => {
        // insert where the cursor was; if the text changed meanwhile, at the cursor now
        const pos = ta.value === before ? at : { start: ta.selectionStart, end: ta.selectionStart };
        insertText(ta, stepPictureToken(path), { start: pos.end, end: pos.end });
      });
    });
    buttons.push(pb);
  }
  const bar = el('div', { class: 'insert-bar', role: 'toolbar', 'aria-label': 'Insert into the steps' }, buttons);
  // one Tab stop for the whole toolbar (WAI-ARIA toolbar): the last used button keeps tabindex 0,
  // the arrow keys move between them. A button gets tabindex 0 before it takes focus, so the focus
  // ring rule for [tabindex="-1"] never hides it.
  const rove = (b) => buttons.forEach((x) => { x.tabIndex = x === b ? 0 : -1; });
  rove(buttons[0]);
  bar.addEventListener('focusin', (e) => { if (buttons.includes(e.target)) rove(e.target); });
  bar.addEventListener('keydown', (e) => {
    const i = buttons.indexOf(document.activeElement);
    if (i < 0) return;
    let j = null;
    if (e.key === 'ArrowRight') j = (i + 1) % buttons.length;
    else if (e.key === 'ArrowLeft') j = (i - 1 + buttons.length) % buttons.length;
    else if (e.key === 'Home') j = 0;
    else if (e.key === 'End') j = buttons.length - 1;
    if (j != null) { e.preventDefault(); rove(buttons[j]); buttons[j].focus(); }
  });
  ta.addEventListener('blur', () => { sel = { start: ta.selectionStart, end: ta.selectionEnd }; });
  // Tab out of the popover (or a screen reader moving on) closes it, like a click outside
  pop.addEventListener('focusout', (e) => { if (e.relatedTarget && !pop.contains(e.relatedTarget) && !bar.contains(e.relatedTarget)) close(false); });

  function close(focusButton) {
    if (!openKind) return;
    const b = buttons.find((x) => x.dataset.kind === openKind);
    openKind = null;
    pop.hidden = true;
    setKids(pop);
    buttons.forEach((x) => x.setAttribute('aria-expanded', 'false'));
    if (offDoc) { offDoc(); offDoc = null; }
    if (focusButton && b) b.focus();
  }

  function open(it, b) {
    close(false);
    if (document.activeElement === ta) sel = { start: ta.selectionStart, end: ta.selectionEnd };
    const selected = ta.value.slice(sel.start, sel.end).replace(/\s+/g, ' ').trim();
    openKind = it.kind;
    b.setAttribute('aria-expanded', 'true');
    const f = {};
    const rows = [];
    const add = (key, label, control, opts = {}) => { f[key] = field({ label, control, optional: opts.optional, hint: opts.hint, class: opts.class }); rows.push(f[key]); return control; };
    if (it.kind === 'ingredient') {
      add('name', 'Name', input({ name: 'ins-name', placeholder: 'olive oil', autocomplete: 'off', value: selected }));
      const grid = el('div', { class: 'insert-grid' });
      add('qty', 'Amount', input({ name: 'ins-qty', placeholder: '2', autocomplete: 'off', inputmode: 'decimal' }), { optional: true });
      add('unit', 'Unit', input({ name: 'ins-unit', placeholder: 'tbsp', autocomplete: 'off' }), { optional: true });
      grid.append(rows.pop(), rows.pop());
      grid.append(grid.firstChild); // amount first, then unit
      rows.push(grid);
    } else if (it.kind === 'cookware') {
      add('name', 'Name', input({ name: 'ins-name', placeholder: 'large pan', autocomplete: 'off', value: selected }));
    } else if (it.kind === 'timer') {
      const grid = el('div', { class: 'insert-grid' });
      add('qty', 'Duration', input({ name: 'ins-qty', placeholder: '9', autocomplete: 'off', inputmode: 'decimal' }));
      add('unit', 'Unit', select({ name: 'ins-unit' }, [
        { value: 'seconds', label: 'seconds' }, { value: 'minutes', label: 'minutes' }, { value: 'hours', label: 'hours' }], 'minutes'));
      grid.append(rows.pop(), rows.pop());
      grid.append(grid.firstChild);
      rows.push(grid);
      add('name', 'Name', input({ name: 'ins-name', placeholder: 'rest', autocomplete: 'off' }), { optional: true, hint: 'Shown on the timer, e.g. “rest” or “bake”.' });
    } else if (it.kind === 'section') {
      add('name', 'Section name', input({ name: 'ins-name', placeholder: 'Sauce', autocomplete: 'off', value: selected }));
    } else if (it.kind === 'note') {
      add('text', 'Note', input({ name: 'ins-text', placeholder: 'Don’t burn the garlic.', autocomplete: 'off', value: selected }));
    }
    const sample = el('code', { class: 'insert-sample' });
    const val = (k) => (f[k] ? f[k].control.value : '');
    const values = () => ({ name: val('name'), qty: val('qty'), unit: val('unit'), text: val('text') });
    const paintSample = () => {
      const v = values();
      const filled = it.kind === 'note' ? v.text.trim() : it.kind === 'timer' ? v.qty.trim() : v.name.trim();
      sample.textContent = filled ? cooklangFor(it.kind, v) : cooklangFor(it.kind, { name: { ingredient: 'olive oil', cookware: 'large pan', section: 'Sauce' }[it.kind], qty: it.kind === 'timer' ? '9' : it.kind === 'ingredient' ? '2' : '', unit: it.kind === 'timer' ? 'minutes' : it.kind === 'ingredient' ? 'tbsp' : '', text: 'Don’t burn the garlic.' });
      sample.classList.toggle('is-example', !filled);
    };
    const insertNow = () => {
      const v = values();
      Object.values(f).forEach((x) => x.setError(null));
      const need = (k, msg) => { if (!val(k).trim()) { f[k].setError(msg); f[k].control.focus(); return true; } return false; };
      if (it.kind === 'ingredient') {
        if (need('name', 'Enter the ingredient.')) return;
        if (v.unit.trim() && !v.qty.trim()) { f.qty.setError('Add an amount for the unit.'); f.qty.control.focus(); return; }
      } else if (it.kind === 'cookware' && need('name', 'Enter the cookware.')) return;
      else if (it.kind === 'timer' && need('qty', 'Enter how long.')) return;
      else if (it.kind === 'section' && need('name', 'Enter a section name.')) return;
      else if (it.kind === 'note' && need('text', 'Enter the note.')) return;
      const text = cooklangFor(it.kind, v);
      const at = { ...sel, block: it.kind === 'section' || it.kind === 'note' };
      close(false);
      insertText(ta, text, at);
    };
    pop.setAttribute('aria-label', it.title);
    setKids(pop,
      el('div', { class: 'insert-pop-head' }, el('span', { class: 'insert-pop-title' }, it.title)),
      rows,
      el('div', { class: 'insert-pop-preview muted small' }, 'Writes ', sample),
      el('div', { class: 'btn-row insert-pop-actions' },
        button({ label: 'Cancel', size: 'sm', onClick: () => close(true) }),
        button({ label: 'Insert', variant: 'primary', size: 'sm', onClick: insertNow })));
    // properties, not listeners: the popover stays and is filled again for every button
    pop.oninput = paintSample;
    pop.onchange = paintSample;
    paintSample();
    pop.onkeydown = (e) => {
      if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); close(true); }
      else if (e.key === 'Enter' && e.target.tagName !== 'BUTTON') { e.preventDefault(); insertNow(); }
    };
    pop.hidden = false;
    offDoc = on(document, 'pointerdown', (e) => { if (!pop.contains(e.target) && !bar.contains(e.target)) close(false); }, true);
    const first = pop.querySelector('input, select');
    if (first) { first.focus({ preventScroll: true }); if (first.value) first.select(); }
    pop.scrollIntoView({ block: 'nearest' });
  }

  return { el: el('div', { class: 'insert-wrap' }, bar, pop), close: () => close(false), buttons };
}

function helpBody() {
  const row = (code, text) => el('li', {}, el('code', {}, code), el('span', {}, text));
  return [
    el('p', {}, 'Write each step as its own paragraph, with a blank line between steps. Mark what the step uses:'),
    el('ul', { class: 'help-list' },
      row('@olive oil{2%tbsp}', 'an ingredient with amount and unit; @salt{} without an amount'),
      row('#large pan{}', 'cookware'),
      row('~{9%minutes}', 'a timer; ~rest{1%hour} gives it a name'),
      row('== Sauce ==', 'a section heading, on its own line'),
      row('> Don’t burn the garlic.', 'a note, on its own line')),
    el('p', { class: 'muted small' }, 'Example: Cook @spaghetti{200%g} in a #large pot{} for ~{9%minutes}.'),
    el('p', { class: 'muted small' }, 'The buttons above the text write this for you at the cursor.'),
  ];
}

// ---- the draft notice -----------------------------------------------------------------------------

// Informational notes from src/draft/convert.rs that only explain how the draft was made. Any
// other note (something left out, not read, not scaled) is significant and keeps the list open.
const ROUTINE_NOTES = [
  /^Converted from the page's schema\.org recipe data without AI\./,
  /^Converted to Cooklang without AI\./,
  /^Matched to a shorter name in the steps \(check these\): /,
  /^Tags were taken from /,
  /^Not mentioned by name in any step, so listed in a first "Gather" step: /,
  /^The (page|file) did not say how many servings\.$/,
  /^The (page|file) gives the yield as .*, which is not a number of servings/,
  /^The (page|file) gives only a total time of \d+ minutes/,
  /^The (page|file) lists \d+ keywords; only the first \d+ were taken as tags\./,
];
const isRoutineNote = (x) => ROUTINE_NOTES.some((re) => re.test(String(x).trim()));

/**
 * The notice above the form after a draft: where the values came from, what to check, and the
 * server's warnings. Stays until dismissed or saved. Notes that only explain a structured read
 * start collapsed; a warning, an error, or a note that something was left out starts open.
 * @param {{ method?: string, model?: string|null, warnings?: string[], sourceLabel?: string, variation?: boolean, byWeight?: boolean, scaled?: boolean }} h
 * @param {() => void} onDismiss
 */
function draftNotice(h, onDismiss, saveLabel = 'Save recipe') {
  const warnings = Array.isArray(h.warnings) ? h.warnings.filter((x) => x != null && String(x).trim()) : [];
  const what = h.sourceLabel || 'the source';
  let title, msg, kind = 'info';
  if (h.variation) {
    kind = 'warn';
    title = `AI variation of ${what}${h.model ? ` (written by ${h.model})` : ''}.`;
    msg = 'An AI model rewrote the recipe as you asked. Check that the change does what you wanted, and the amounts, times and steps, before you save. It is saved as a new recipe; the original is not changed.';
  } else if (h.dish) {
    kind = 'warn';
    title = `An AI model${h.model ? ` (${h.model})` : ''} wrote this recipe for a new dish, ${what}.`;
    msg = 'It is written from the name of the dish only, not from a cookbook or a web page. Check the amounts, times and steps before you save.';
  } else if (h.method === 'ai') {
    kind = 'warn';
    title = `An AI model${h.model ? ` (${h.model})` : ''} read ${what} and filled in this form.`;
    msg = 'Check the quantities, times and steps against the original before you save: the model can misread or leave things out.';
  } else if (h.method === 'structured_data') {
    title = `These values were taken from the recipe data on ${h.sourceLabel || 'the web page'}.`;
    msg = 'Check them against the page before you save.';
  } else if (h.method === 'scaled') {
    title = !h.byWeight ? `This is a scaled copy of ${what}.` : h.scaled ? `This is a scaled copy of ${what}, by weight.` : `This is a copy of ${what} by weight.`;
    msg = 'Check the amounts before you save; the original recipe is not changed.';
  } else {
    title = `This form was filled in from ${what}.`;
    msg = 'Check the values before you save.';
  }
  // routine notes start collapsed; a warning banner or any other note starts open
  const list = () => el('ul', {}, warnings.map((x) => el('li', {}, String(x))));
  let notes = null;
  if (warnings.length && kind === 'info' && warnings.every(isRoutineNote)) {
    notes = disclosure({ plain: true, summary: warnings.length === 1 ? '1 note' : `${warnings.length} notes`, body: list() });
    notes.classList.add('draft-warnings');
  } else if (warnings.length) {
    notes = el('div', { class: 'draft-warnings' }, el('div', { class: 'draft-warnings-title' }, 'Things to check:'), list());
  }
  const b = banner({
    kind, role: 'status', focusable: true, title,
    message: [
      msg,
      h.draft && h.draft.image ? (h.variation ? ' The main picture was copied from the original.' : ' The main picture came from the page.') : null,
      h.draft && Array.isArray(h.draft.source_images) && h.draft.source_images.length
        ? (state.can('modify')
          ? ` ${h.draft.source_images.length === 1 ? 'The picture it was read from is' : 'The pictures it was read from are'} kept with the recipe under Original pictures; remove ${h.draft.source_images.length === 1 ? 'it' : 'them'} there if you do not want ${h.draft.source_images.length === 1 ? 'it' : 'them'}.`
          : ` ${h.draft.source_images.length === 1 ? 'The picture it was read from is' : 'The pictures it was read from are'} kept with the recipe as original pictures.`)
        : null,
      ` Nothing is saved until you press “${saveLabel}”.`,
      notes,
    ],
    onDismiss,
  });
  b.classList.add('draft-notice');
  // focusable, so it needs a name: its title
  const t = b.querySelector('.banner-title');
  if (t) { t.id = uid('draft-notice'); b.setAttribute('aria-labelledby', t.id); }
  return b;
}

// ---- the view -------------------------------------------------------------------------------------

/**
 * Show the editor for a new recipe (no params.id) or an existing one.
 * @param {{ main: HTMLElement, params: { id?: string }, query: object, current: () => boolean }} ctx
 */
export async function show(ctx) {
  active = null;
  const existingId = ctx.params.id || null;
  const routeKey = existingId ? 'edit:' + existingId : 'new';
  let handoff = existingId ? null : state.takePendingDraft();
  // a queue item (draft-queue.js): its draft, or the page that waits for it
  if (handoff) endEditing();
  const qx = existingId || handoff ? null : editorQueue({ current: ctx.current });
  if (qx && !qx.handoff) { active = { queue: qx }; qx.showPage(ctx); return; }
  if (qx && !qx.edited) handoff = qx.handoff;
  const parked = qx && qx.edited ? qx.edited : takeParked(routeKey);

  let existing = null;
  const tax = state.getTaxonomy();
  const needTax = !tax.tags.length && !tax.categories.length;
  if (existingId && parked && parked.existing) {
    // back from logging in after a 401: the form keeps the version it was based on, so a save
    // still detects a change made in the meantime (409)
    existing = parked.existing;
    if (needTax) { try { await loadTaxonomy(); } catch { /* suggestions are optional */ } }
  } else if (existingId) {
    const [r] = await Promise.allSettled([api('/api/recipes/' + encodeURIComponent(existingId)), needTax ? loadTaxonomy() : null]);
    if (!ctx.current()) return;
    if (r.status === 'rejected') {
      setKids(ctx.main, el('div', { class: 'page stack' },
        pageHead({ title: 'Edit recipe', back: { href: link.recipe(existingId), label: 'Back to the recipe' } }),
        errorBanner(r.reason, button({ label: 'Try again', icon: 'refresh', size: 'sm', onClick: () => reload() }))));
      return;
    }
    existing = r.value;
  } else if (needTax) {
    try { await loadTaxonomy(); } catch { /* suggestions are optional */ }
  }
  if (!ctx.current()) return;
  if (existing) setTitle('Edit ' + (existing.title || 'recipe'));
  const taxonomy = state.getTaxonomy();

  // Initial form values. For an edit these are what the header patch compares against.
  // `author` comes from the detail (or the file, from an older server). The detail shows `author`
  // as `source` when the file has no source key; that fallback is not a source to edit.
  const existingAuthor = existing ? (existing.author != null ? String(existing.author) : (readField(existing.cook_source || '', 'author') || '')) : '';
  const existingSource = existing && existing.source
    && !(existingAuthor && existing.source === existingAuthor && existing.cook_source && readField(existing.cook_source, 'source') == null) ? existing.source : '';
  const initial = existing ? {
    title: existing.title || '', description: existing.description || '',
    servings: existing.servings_text || (existing.servings != null ? String(existing.servings) : ''),
    prep: existing.prep_minutes != null ? String(existing.prep_minutes) : '',
    cook: existing.cook_minutes != null ? String(existing.cook_minutes) : '',
    source: existingSource, author: existingAuthor, tags: existing.tags || [], categories: existing.categories || [],
    ...readPictureFields(existing.cook_source || ''),
    image_generated: '',
    // the front matter key as written (docs/DRAFTS.md): an edit keeps it unless the row's Remove is used
    adapted_from: readField(existing.cook_source || '', 'adapted_from') || '',
  } : { title: '', description: '', servings: '', prep: '', cook: '', source: '', author: '', tags: [], categories: [], image: '', images: [], source_images: [], image_generated: '', adapted_from: '' };
  // `image_generated: true` marks a main picture made by AI (docs/IMAGES.md, "Pictures made by AI"); without a
  // main picture the mark is left as it is in the file
  if (existing && initial.image) initial.image_generated = readGeneratedFlag(existing.cook_source || '');
  const original = existing ? splitHeader(existing.cook_source || '') : null;
  const revision = existing ? WriteContract.revisionOf(existing) : null;

  // ---- controls ----
  const title = input({ name: 'title', required: true, value: initial.title, placeholder: 'e.g. Garlic pasta', autocomplete: 'off' });
  const description = input({ name: 'description', value: initial.description, placeholder: 'One line about the dish', autocomplete: 'off' });
  const servings = input({ name: 'servings', value: initial.servings, placeholder: '4 or 4-6 people', autocomplete: 'off' });
  const prep = input({ name: 'prep', type: 'number', min: '0', step: '1', inputmode: 'numeric', value: initial.prep, placeholder: 'min' });
  const cook = input({ name: 'cook', type: 'number', min: '0', step: '1', inputmode: 'numeric', value: initial.cook, placeholder: 'min' });
  const source = input({ name: 'source', value: initial.source, placeholder: 'Link to the original (or a book title)', autocomplete: 'off', spellcheck: 'false' });
  const author = input({ name: 'author', value: initial.author, placeholder: 'A person, a site or both', autocomplete: 'off' });
  const cats = chipInput({ kind: 'cat', label: 'category', values: initial.categories, suggestions: taxonomy.categories.map((c) => c.name), placeholder: 'Add a category' });
  const tags = chipInput({ kind: 'tag', label: 'tag', values: initial.tags, suggestions: taxonomy.tags.map((t) => t.name), placeholder: 'Add a tag' });
  const slug = input({ name: 'slug', value: existing ? (existing.slug || '') : '', placeholder: 'from the title', disabled: !!existing, autocomplete: 'off', spellcheck: 'false', autocapitalize: 'none' });
  const pathInfo = el('p', { class: 'muted small path-info' }, existing ? `Saved as ${existing.path}` : '');
  const body = textarea({ name: 'body', mono: true, rows: '14', spellcheck: 'false', placeholder: 'Bring a large pot of water to the boil.\n\nCook @spaghetti{200%g} for ~{9%minutes}.' }, existing ? original.body : '');

  const fTitle = field({ label: 'Title', control: title, class: 'span-2' });
  // "Variation of <title>" with Remove (paintVariation): shown when the recipe has an original
  const variationRow = el('div', { class: 'editor-variation span-2', role: 'group', 'aria-label': 'Variation', hidden: true });
  // "Mark as a variation of…" (paintMark): only while the recipe has no original
  const markBox = el('div', { class: 'editor-mark-variation' });
  // a draft's suggested labels: added to the label inputs when the draft opens (fillForm), and
  // one-tap "add" chips under each input for those that were removed (paintLabelSuggestions)
  const labelSuggest = { tags: [], categories: [] };
  // the notice's line that names the suggestions the inputs hold, with "Remove all"; it is quiet
  // inside the notice's live region (removing a chip is already announced)
  const appliedLine = el('div', { class: 'draft-suggested', hidden: true, 'aria-live': 'off' });
  const suggestRows = {
    categories: el('div', { class: 'suggest-row', role: 'group', hidden: true, dataset: { for: 'categories' } }),
    tags: el('div', { class: 'suggest-row', role: 'group', hidden: true, dataset: { for: 'tags' } }),
  };
  const fCats = field({ label: 'Categories', control: cats });
  const fTags = field({ label: 'Tags', control: tags });
  fCats.append(suggestRows.categories);
  fTags.append(suggestRows.tags);
  const fBody = field({ label: 'Steps', control: body, hint: 'One paragraph per step, with a blank line between steps.' });
  const advanced = disclosure({
    summary: existing ? 'File' : 'Advanced',
    body: [
      field({ label: 'File name', control: slug, hint: existing ? 'The file of an existing recipe keeps its name.' : 'Leave empty to make it from the title.' }),
      pathInfo,
      markBox,
    ],
  });
  advanced.classList.add('editor-advanced');

  // the API's references for the paths in the file (width, height, thumbnail)
  const refs = new Map();
  if (existing) {
    for (const ref of [existing.image, ...(existing.images || []), ...(existing.source_images || []), ...flattenSteps(existing).flatMap((st) => st.images)]) if (ref && ref.path) refs.set(ref.path, ref);
  }
  const pics = picturesSection({
    image: initial.image, images: initial.images, sourceImages: initial.source_images, refs, imageGenerated: initial.image_generated === 'true',
    title: () => title.value.trim(), bodyText: () => body.value,
    // "Create with AI" sends what the form says now (an unsaved recipe or unsaved edits)
    draft: () => ({ title: title.value.trim(), description: description.value.trim(), body: body.value, tags: tags.values(), categories: cats.values() }),
    onNeedTitle: () => {
      showPane('form');
      fTitle.setError('Add a title first, so the AI knows which dish to picture.');
      title.focus();
    },
    onChange: () => edited(),
  });
  const toolbar = insertToolbar(body, { onPicture: (done) => pics.pickStepPicture(done) });
  const errors = el('div', { class: 'lint', role: 'status' });
  // advisory warnings: not a live region (they change as the text is typed; the list is right
  // under the text area, in reading order)
  const suggestions = el('div', { class: 'lint-suggest' });
  const notes = el('div', { class: 'lint-notes' });
  const status = el('div', { class: 'editor-status' });
  const barStatus = el('div', { class: 'editor-bar-status', role: 'status', 'aria-live': 'polite' });
  const saveLabel = existing ? 'Save changes' : qx ? qx.saveLabel : 'Save recipe';
  const saveBtn = button({ label: saveLabel, variant: 'primary', type: 'submit', icon: 'check', class: 'editor-save' });
  const cancelHref = existing ? link.recipe(existing.id) : link.add();
  const cancel = button({ label: 'Cancel', href: cancelHref, variant: 'quiet', class: 'editor-cancel' });
  // Cancel on a new recipe means "throw this away": ask once, then the next visit starts empty.
  // (The back link and the browser's Back keep the text for a trip to the Add screens.)
  if (!existing) {
    cancel.addEventListener('click', async (e) => {
      const me = active;
      if (!me || !me.dirty()) return;
      e.preventDefault();
      const ok = await confirmDialog({ title: 'Discard this recipe?', message: 'What you typed here will be lost.', confirmLabel: 'Discard', cancelLabel: 'Keep editing', danger: true });
      if (!ok || active !== me) return;
      me.discarded = true;
      navigate(cancelHref);
    });
  }

  const aboutId = uid('about'), stepsId = uid('steps');
  const form = el('form', { class: 'editor-form', novalidate: true },
    el('section', { class: 'editor-section card', 'aria-labelledby': aboutId },
      el('div', { class: 'stack-xs' },
        el('h2', { class: 'editor-section-title', id: aboutId }, 'About'),
        el('p', { class: 'muted small' }, 'Only the title and the steps are needed; the rest is up to you.')),
      el('div', { class: 'form-grid' },
        variationRow,
        fTitle,
        field({ label: 'Description', control: description, class: 'span-2' }),
        el('div', { class: 'span-2 editor-numbers' },
          field({ label: 'Servings', control: servings, class: 'f-servings' }),
          field({ label: 'Prep (minutes)', control: prep }),
          field({ label: 'Cook (minutes)', control: cook })),
        field({ label: 'Source', control: source }),
        field({ label: 'Author', control: author }),
        fCats,
        fTags,
        el('p', { class: 'hint span-2 chips-hint' }, 'Pick from the list or type a new one, then press Enter.'),
        el('div', { class: 'span-2' }, advanced))),
    // pictures are uploaded with `can.modify`; where a visitor may only add, there is no section
    state.can('modify') ? pics.el : null,
    el('section', { class: 'editor-section card', 'aria-labelledby': stepsId },
      el('div', { class: 'spread editor-steps-head' },
        el('div', { class: 'stack-xs' },
          el('h2', { class: 'editor-section-title', id: stepsId }, 'Ingredients and steps'),
          el('p', { class: 'muted small' }, 'Write the steps in plain sentences. Mark each ingredient with the Ingredient button: the ingredient list is made from them.'))),
      disclosure({ summary: 'How to write steps', plain: true, body: helpBody() }),
      toolbar.el,
      pics.stepStatus,
      fBody,
      errors, suggestions, notes),
    status,
    el('div', { class: 'editor-bar' },
      el('div', { class: 'editor-bar-inner' }, barStatus, el('div', { class: 'editor-bar-actions' }, qx ? null : cancel, saveBtn))));

  const previewStatus = el('p', { class: 'muted preview-status' }, 'The preview appears as you type.');
  const previewHead = el('div', { class: 'preview-head' });
  const previewBody = el('div', { class: 'preview-recipe' });
  const preview = el('div', { class: 'preview-box' }, previewStatus, previewHead, previewBody);
  const previewId = uid('preview');
  const previewPane = el('section', { class: 'editor-preview', 'aria-labelledby': previewId },
    el('h2', { class: 'vh', id: previewId }, 'Preview'), preview);

  const layout = el('div', { class: 'editor-layout', dataset: { pane: 'form' } }, form, previewPane);
  const pane = segmented({
    label: 'Show', value: 'form',
    options: [{ value: 'form', label: 'Form' }, { value: 'preview', label: 'Preview' }],
    onChange: (v) => { layout.dataset.pane = v; if (v === 'preview') schedule.flush(); },
  });
  // the preview is on screen beside the form from 1024px, else only behind the Preview switch
  const wide = window.matchMedia(WIDE);
  const previewShown = () => wide.matches || layout.dataset.pane === 'preview';
  const onWide = () => { if (wide.matches) schedule.flush(); };
  wide.addEventListener('change', onWide);
  const showPane = (v) => { pane.setValue(v); layout.dataset.pane = v; };
  const noticeBox = el('div', { class: 'page-banners editor-notices' });

  // ---- values and requests ----
  const values = () => ({
    title: title.value.trim(), description: description.value.trim(), servings: servings.value.trim(),
    prep: prep.value.trim(), cook: cook.value.trim(), source: source.value.trim(), author: author.value.trim(),
    tags: tags.values(), categories: cats.values(),
    ...pics.values(),
    adapted_from: variationValue(),
  });
  const sameList = (a, b) => a.length === b.length && a.every((x, i) => x.toLowerCase() === String(b[i]).toLowerCase());

  // What is sent: an edit sends the complete file text (`cook`), built from the file as loaded with
  // only the changed header keys rewritten; a new recipe sends the structured fields plus the body.
  function buildRequest() {
    const v = values();
    if (existing) {
      const changes = {};
      for (const k of Object.keys(FIELD_KEYS)) {
        const a = v[k], b = initial[k];
        // picture paths and URLs compare exactly; tags and categories ignore case
        const differs = k === 'images' || k === 'source_images' ? JSON.stringify(a) !== JSON.stringify(b) : Array.isArray(a) ? !sameList(a, b) : a !== b;
        if (differs) changes[k] = a;
      }
      const p = patchCookSource(existing.cook_source || '', body.value, changes);
      return { payload: { cook: p.text }, bodyLine: p.bodyLine, warnings: p.warnings, title: v.title, bodyText: body.value };
    }
    const intServings = /^\d+$/.test(v.servings) ? Number(v.servings) : undefined;
    const payload = {
      title: v.title,
      slug: slug.value.trim() || undefined,
      description: v.description || undefined,
      servings: intServings,
      prep_minutes: v.prep ? Number(v.prep) : undefined,
      cook_minutes: v.cook ? Number(v.cook) : undefined,
      source: v.source || undefined,
      author: v.author || undefined,
      tags: v.tags, categories: v.categories,
      body: body.value,
    };
    if (v.servings && intServings === undefined) payload.metadata = { servings: v.servings };
    // pictures (RecipeInput `image`, `images`): only sent when there are any
    if (v.image) payload.image = v.image;
    if (v.images.length) payload.images = v.images;
    // the original pictures (RecipeInput `source_images`): only sent when there are any
    if (v.source_images.length) payload.source_images = v.source_images;
    // a main picture made by AI: `image_generated: true` in the front matter (RecipeInput metadata)
    if (v.image && v.image_generated) payload.metadata = { ...(payload.metadata || {}), image_generated: true };
    // a variation names its original (docs/DRAFTS.md): the front matter key `adapted_from`
    if (v.adapted_from) payload.metadata = { ...(payload.metadata || {}), adapted_from: v.adapted_from };
    return { payload, bodyLine: null, warnings: [], title: v.title, bodyText: body.value };
  }

  // ---- live preview: debounced, the latest request wins ----
  // A new preview request cancels the one still on its way, and leaving the editor cancels it too.
  // While the preview is not on screen (below 1024px with the Form pane shown) typing sends no
  // preview: the change is previewed when the Preview pane is shown, the window gets wide enough,
  // or the recipe is saved.
  let lastPreview = null, previewSeq = 0, locked = false;
  let previewCtl = null;        // cancels the preview request on its way
  let previewStale = false;     // an edit was not previewed because the preview was not on screen
  let headPic = null;           // the preview's main picture: { url, frame }
  const jumpToLine = (n) => {
    const lines = body.value.split('\n');
    const at = lines.slice(0, Math.max(0, n - 1)).join('\n').length + (n > 1 ? 1 : 0);
    const end = at + (lines[n - 1] || '').length;
    showPane('form');
    body.focus();
    body.setSelectionRange(at, end);
  };
  function paintHead() {
    const v = values();
    const meta = metaList({
      servings_text: v.servings || null,
      prep_minutes: /^\d+$/.test(v.prep) ? Number(v.prep) : null,
      cook_minutes: /^\d+$/.test(v.cook) ? Number(v.cook) : null,
      total_minutes: lastPreview && lastPreview.total_minutes != null ? lastPreview.total_minutes : null,
      source: v.source || null,
      author: v.author || null,
    });
    // the picture is made again only when it is another picture (a new <img> would load and fade in again)
    const mainRef = pics.mainRef();
    const alt = v.title || 'Main picture';
    if (!mainRef) headPic = null;
    else if (headPic && headPic.url === mainRef.url && !headPic.frame.classList.contains('is-failed')) { if (headPic.frame.img.alt !== alt) headPic.frame.img.alt = alt; }
    else headPic = { url: mainRef.url, frame: picture(mainRef, { alt, ratio: '3 / 2', title: v.title, class: 'preview-hero' }) };
    setKids(previewHead,
      headPic ? headPic.frame : null,
      el('div', { class: 'preview-recipe-title display' }, v.title || 'Untitled recipe'),
      v.description ? el('p', { class: 'preview-lead' }, v.description) : null,
      meta.childNodes.length ? meta : null,
      v.categories.length || v.tags.length ? el('div', { class: 'tags' }, v.categories.map((c) => tag(c, 'cat')), v.tags.map((t) => tag(t))) : null);
  }
  // The preview's advisory warnings (docs/RECIPE_WARNINGS.md) as "Suggestions": each with its
  // message and, when it has a place, a button that goes there (a line of the steps, or the form
  // field of a front-matter key). Repainted only when the list changes, so typing stays calm;
  // kept as it is while a preview request fails. Saving never waits for them.
  const FIELD_CONTROLS = { title: [title, 'Title'], description: [description, 'Description'], servings: [servings, 'Servings'], prep: [prep, 'Prep'], cook: [cook, 'Cook'], source: [source, 'Source'], author: [author, 'Author'], tags: [tags.input, 'Tags'], categories: [cats.input, 'Categories'] };
  function headerFieldAt(text, line) {
    const lines = String(text || '').replace(/\r\n/g, '\n').split('\n');
    let i = line - 1;
    // an item of a block list (`  - pantry` under `tags:`) belongs to its parent key
    while (i > 0 && lines[i] != null && /^\s+\S|^-(\s|$)/.test(lines[i])) i--;
    const l = lines[i];
    if (l == null) return null;
    const m = l.replace(/^\s*>>\s*/, '').match(/^\s*["']?([^:"']+)["']?\s*:/);
    if (!m) return null;
    const k = normKey(m[1]);
    return Object.keys(FIELD_CONTROLS).find((x) => FIELD_KEYS[x].aliases.includes(k)) || null;
  }
  function paintSuggestions(res, offset, req) {
    const ws = (Array.isArray(res && res.warnings) ? res.warnings : []).filter((w) => w && w.message);
    const text = (res && res.source) || (req && req.payload && req.payload.cook) || '';
    // what each item shows: a line of the steps, a form field or nothing to go to. The list is
    // compared by that, so a front-matter line added above (which moves every position in the
    // file) does not repaint it.
    const shown = ws.map((w) => {
      const line = Number(w.line) || 0;
      if (line && (!offset || line > offset)) return { code: w.code || '', message: w.message, line: offset ? line - offset : line };
      const f = line ? headerFieldAt(text, line) : null;
      return { code: w.code || '', message: w.message, field: f };
    });
    const key = JSON.stringify(shown);
    if (suggestions.dataset.key === key) return;
    suggestions.dataset.key = key;
    if (!shown.length) { setKids(suggestions); return; }
    const go = (label, onclick, title) => el('button', { type: 'button', class: 'link-btn', title, onclick }, label);
    const items = shown.map((x) => el('li', { dataset: { code: x.code } },
      x.line ? [go(`line ${x.line}`, () => jumpToLine(x.line), 'Go to this line'), `: ${x.message}`]
        : x.field ? [go(FIELD_CONTROLS[x.field][1], () => { showPane('form'); FIELD_CONTROLS[x.field][0].focus(); }, 'Go to this field'), `: ${x.message}`]
          : x.message));
    const hid = uid('suggestions');
    setKids(suggestions, el('section', { class: 'suggestions', 'aria-labelledby': hid },
      el('div', { class: 'suggestions-head' }, icon('info'), el('h3', { class: 'suggestions-title', id: hid }, `Suggestions (${shown.length})`)),
      el('p', { class: 'suggestions-lead' }, 'Optional improvements. The recipe can be saved as it is.'),
      el('ul', {}, items)));
  }
  async function runPreview() {
    const seq = ++previewSeq;
    previewStale = false;
    previewCtl?.abort();
    previewCtl = null;
    const req = buildRequest();
    if (!existing && !req.title && !req.bodyText.trim()) {
      setKids(errors); delete errors.dataset.key;
      setKids(suggestions); delete suggestions.dataset.key;
      setKids(previewHead); setKids(previewBody);
      previewStatus.textContent = 'Add a title and some steps to see a preview.';
      return lastPreview;
    }
    const payload = existing ? { ...req.payload, id: existing.id } : req.payload;
    const ctl = new AbortController();
    previewCtl = ctl;
    try {
      const res = await api('/api/recipes/preview', { method: 'POST', body: payload, signal: ctl.signal });
      if (previewCtl === ctl) previewCtl = null;
      if (seq !== previewSeq || !form.isConnected) return lastPreview;
      lastPreview = res;
      if (!existing) {
        pathInfo.textContent = res.path ? `Will be saved as ${res.path}` : '';
        pathInfo.className = (res.exists ? 'warn' : 'muted') + ' small path-info';
        if (res.exists) advanced.open = true;
      }
      const errs = (res.errors || []).filter((er) => !(existing && SAVED_EXISTS_RE.test(er.message)));
      res.blocking = errs.length > 0;
      const offset = existing ? req.bodyLine : (res.body_line_offset || 0);
      // the list is a status region: only repaint (and so announce) it when the problems change
      const errKey = JSON.stringify([offset, errs.map((er) => [er.line, er.message])]);
      if (errs.length && errors.dataset.key === errKey) { /* unchanged */ } else if (errs.length) {
        errors.dataset.key = errKey;
        setKids(errors, el('div', { class: 'errors' },
          el('div', { class: 'errors-title' }, icon('warning'), errs.length === 1 ? 'One problem in the text' : `${errs.length} problems in the text`),
          el('ul', {}, errs.map((er) => {
            if (!er.line) return el('li', {}, er.message);
            if (offset && er.line > offset) {
              const n = er.line - offset;
              return el('li', {}, el('button', { type: 'button', class: 'link-btn', title: 'Go to this line', onclick: () => jumpToLine(n) }, `line ${n}`), `: ${er.message}`);
            }
            if (offset) return el('li', {}, `front matter line ${er.line}: ${er.message}`);
            return el('li', {}, el('button', { type: 'button', class: 'link-btn', title: 'Go to this line', onclick: () => jumpToLine(er.line) }, `line ${er.line}`), `: ${er.message}`);
          }))));
      } else { setKids(errors); delete errors.dataset.key; }
      paintSuggestions(res, offset, req);
      setKids(notes, ...req.warnings.map((w) => banner({ kind: 'warn', role: null, message: w })));
      if (res.sections && res.sections.length) {
        renderRecipeBody(res, previewBody, { headingLevel: 3, recipeId: existing ? existing.id : null, recipeTitle: req.title || null });
        previewStatus.textContent = errs.length ? 'Preview (with warnings)' : 'Preview';
        paintHead();
      } else if (!errs.length) {
        setKids(previewHead); setKids(previewBody);
        previewStatus.textContent = 'Add a title and some steps to see a preview.';
      } else {
        previewStatus.textContent = 'Preview (with warnings)';
      }
    } catch (e) {
      if (previewCtl === ctl) previewCtl = null;
      // a cancelled preview (a newer one, or the editor was left) is not a failure
      if (!e.aborted && seq === previewSeq && form.isConnected) { delete errors.dataset.key; setKids(errors, errorBanner(e)); }
    }
    return lastPreview;
  }
  let debounceTimer = null;
  const schedule = () => {
    if (locked) return;
    clearTimeout(debounceTimer);
    debounceTimer = null;
    if (!previewShown()) { previewStale = true; return; }
    debounceTimer = setTimeout(runPreview, PREVIEW_DEBOUNCE_MS);
  };
  schedule.flush = () => { if (debounceTimer || previewStale) { clearTimeout(debounceTimer); debounceTimer = null; runPreview(); } };
  schedule.cancel = () => { clearTimeout(debounceTimer); debounceTimer = null; };

  // ---- dirty tracking ----
  const snapshot = () => JSON.stringify([values(), slug.value.trim(), body.value, pics.pendingKey()]);
  const emptySnap = JSON.stringify([{ title: '', description: '', servings: '', prep: '', cook: '', source: '', author: '', tags: [], categories: [], image: '', images: [], source_images: [], image_generated: '', adapted_from: '' }, '', '', '']);
  let baseSnap = existing ? null : emptySnap;   // set below for an edit, once the form is built
  let lastFill = null;                          // the snapshot right after a draft filled the form
  let adaptedFrom = null;                       // a new variation's original (its id), saved as `adapted_from`
  let variationRemoved = false;                 // the row's Remove: the original is not saved (until Put back)
  let originalOf = null;                        // a new variation's original as looked up: { id, title } or { id, gone }
  let picked = null;                            // "Mark as a variation of…": the chosen original { id, title }, not saved yet
  let planFor = null;                           // a new dish of the plan's suggestions: { day, servings, title }, planned on save
  let markOpen = false;                         // its search is open
  let finished = false;                         // saved (or saved but pending): nothing to lose
  let keptFor = null;                           // snapshot parked for a trip to the login page
  let saving = false;
  /** A save is running (or not): in a queue, Skip and Back to list wait for it. */
  const setSaving = (on) => { saving = on; if (qx) qx.setSaving(on); };
  const dirty = () => !finished && snapshot() !== baseSnap;
  /** True when the form holds something the user typed that a draft would replace. */
  const formHasUserText = () => { const now = snapshot(); return now !== emptySnap && now !== lastFill; };
  const paintBar = (mode, text) => {
    // the bar is a live region: repainting the same words would announce them again on every key
    if ((barStatus.dataset.mode || '') === (mode || '') && barStatus.textContent === (text || '')) return;
    if (mode === 'busy') setKids(barStatus, spinner(), el('span', {}, text));
    else if (mode) setKids(barStatus, icon(mode === 'ok' ? 'check-circle' : mode === 'bad' ? 'alert' : 'info'), el('span', {}, text));
    else setKids(barStatus, text ? el('span', {}, text) : null);
    barStatus.dataset.mode = mode || '';
  };
  const idleBar = () => { if (!saving && !finished && !barStatus.dataset.mode) paintBar(null, dirty() ? 'Unsaved changes' : ''); };
  // An edit says "Unsaved changes" at once, without comparing the whole form on every key; the
  // comparison with the saved form (dirty()) runs DIRTY_CHECK_MS after the last edit and clears
  // the line when the form is back as it was. The guards (leave(), Cancel) always compare.
  let dirtyTimer = null;
  const edited = () => {
    schedule();
    if (saving || finished) return;
    barStatus.dataset.mode = '';
    paintBar(null, 'Unsaved changes');
    clearTimeout(dirtyTimer);
    dirtyTimer = setTimeout(() => { dirtyTimer = null; if (form.isConnected) idleBar(); }, DIRTY_CHECK_MS);
  };
  // A name being typed in Tags or Categories is not part of the recipe until it becomes a chip
  // (which fires `change`). A preview for it would paint the same page again beside the browser's
  // open list of names, which makes that list flicker.
  form.addEventListener('input', (e) => { if (e.target !== tags.input && e.target !== cats.input) edited(); });
  form.addEventListener('change', edited);

  // ---- saving ----
  const attempts = saveAttempts();
  const lock = (on) => {
    locked = on;
    for (const x of form.querySelectorAll('input, textarea, button, select')) x.disabled = on || (x === slug && !!existing);
    toolbar.close();
  };
  const showStatus = (...kids) => {
    setKids(status, ...kids);
    const b = status.firstElementChild;
    if (b && b.scrollIntoView) b.scrollIntoView({ block: 'nearest' });
    // the control that had the focus may just have been disabled (Save while saving, the whole
    // form once saved): move the focus to the message instead of losing it to the page
    const a = document.activeElement;
    if (b && (!a || a === document.body || a.disabled) && form.isConnected) {
      if (!b.hasAttribute('tabindex')) b.setAttribute('tabindex', '-1');
      b.focus({ preventScroll: true });
    }
  };
  const retryBtn = (label) => button({ label, icon: 'refresh', size: 'sm', onClick: () => save() });

  async function save() {
    schedule.cancel();
    const req = buildRequest();
    fTitle.setError(null); fBody.setError(null);
    if (!req.title || !req.bodyText.trim()) {
      showPane('form');
      if (!req.bodyText.trim()) fBody.setError('Add some steps.');
      if (!req.title) fTitle.setError('Add a title.');
      (req.title ? body : title).focus();
      paintBar('bad', 'A title and some steps are required.');
      return;
    }
    // pictures go to the server first; the recipe can only refer to pictures that are there
    const picBusy = pics.busy();
    if (picBusy) {
      paintBar('bad', picBusy === 'uploading' ? 'Wait for the picture upload to finish.' : picBusy === 'generating' ? 'Wait for the picture to be made.' : 'A picture was not uploaded.');
      showStatus(banner({ kind: 'warn', role: 'alert', title: 'Not saved yet. ',
        message: picBusy === 'uploading'
          ? 'A picture is still uploading. Save again when it has finished, or cancel the upload.'
          : picBusy === 'generating' ? 'The AI is still making the picture. Save again when it is there, or cancel it.'
            : 'A picture could not be uploaded. Try it again or remove it, then save.' }));
      return;
    }
    setSaving(true);
    setBusy(saveBtn, true);
    paintBar('busy', 'Checking…');
    const pv = await runPreview();
    if (!ctx.current()) return;
    if (pv && pv.exists && !existing) {
      setSaving(false);
      setBusy(saveBtn, false);
      advanced.open = true;
      showPane('form');
      paintBar('bad', 'Not saved');
      showStatus(banner({ kind: 'error', message: `${pv.path} already exists. Change the title or file name.` }));
      return;
    }
    const fingerprint = JSON.stringify(req.payload);
    const key = attempts.keyFor(fingerprint);
    setKids(status);
    paintBar('busy', 'Saving: writing the file and pushing it…');
    let code, data;
    try {
      ({ status: code, data } = existing
        ? await api('/api/recipes/' + encodeURIComponent(existing.id), WriteContract.request({ method: 'PUT', revision, key, body: req.payload }))
        : await api('/api/recipes', WriteContract.request({ method: 'POST', key, body: req.payload })));
    } catch (ex) {
      return saveFailed(ex, key);
    }
    attempts.done();
    saved(WriteContract.outcome(code, data), pv);
  }

  // A confirmed save (from the response, or from GET /api/operations after an unconfirmed one).
  function saved(out, pv) {
    setSaving(false);
    state.dataChanged();
    if (!out.indexable) return notIndexable(out);
    if (out.pending) return pendingIndex(out, pv);
    const id = out.id || (existing && existing.id);
    finished = true;
    if (!id) {
      // a queue item is saved all the same (the summary names it without a link)
      if (qx) qx.markSaved({ id: null, path: out.path, title: values().title });
      lock(true);
      setBusy(saveBtn, false); saveBtn.disabled = true;
      paintBar('ok', 'Saved');
      showStatus(banner({ kind: 'info', message: 'Saved, but the server did not return a recipe id. Find it in the list.',
        actions: qx ? [button({ label: 'Next recipe', size: 'sm', onClick: () => qx.next() })] : undefined }));
      return;
    }
    if (planFor && !existing && !qx) { planSaved(id); return; }
    toast(existing ? 'Changes saved.' : 'Recipe saved.');
    if (qx) { qx.saved({ id, path: out.path, title: values().title }); return; }
    navigate(link.recipe(id));
  }

  // Saved in Git, but the index cannot read the file: never offer to save it again as new.
  function notIndexable(out) {
    finished = true;
    if (qx) qx.markSaved({ id: out.id, path: out.path, title: values().title });
    lock(true);
    setBusy(saveBtn, false); saveBtn.disabled = true;
    cancel.querySelector('span').textContent = 'Back';
    paintBar('ok', 'Saved, with a problem');
    const d = out.diagnostic || {};
    showStatus(banner({
      kind: 'warn', role: 'alert', title: 'Saved, but the recipe cannot be shown: ',
      message: [d.message || 'the index could not read the saved file.',
        ' The file is in the repository' + (out.path ? ` (${out.path})` : '') + '. Fix the problem by editing the file; do not save it again as a new recipe. ',
        el('a', { href: '#/diagnostics' }, 'Files that could not be indexed')],
      actions: qx ? [button({ label: 'Next recipe', size: 'sm', onClick: () => qx.next() })] : undefined,
    }));
  }

  async function saveFailed(ex, key) {
    setSaving(false);
    setBusy(saveBtn, false);
    if (!ctx.current()) return;
    paintBar('bad', 'Not saved');
    const kind = WriteContract.classify(ex);
    if (existing && (kind === 'revision_mismatch' || kind === 'deleted')) {
      attempts.done();
      const now = WriteContract.currentRevision(ex);
      showStatus(banner({
        kind: 'error',
        title: kind === 'deleted' ? 'Not saved: this recipe was deleted since you opened it.'
          : `Not saved: this recipe was changed since you opened it${now ? ` (it is now at version ${now.slice(0, 8)}).` : '.'}`,
        message: 'Saving now would overwrite that change. Reload to start again from the current version (your edits in this form will be lost; copy them first if you need them).',
        actions: [button({
          label: 'Reload current version', icon: 'refresh', size: 'sm',
          onClick: async () => {
            const ok = await confirmDialog({ title: 'Discard your edits?', message: 'Your edits in this form will be lost and the current version is loaded.', confirmLabel: 'Discard and reload', cancelLabel: 'Keep editing', danger: true });
            if (ok && ctx.current()) { finished = true; reload(); }
          },
        })],
      }));
    } else if (ex.code === 'image_not_found' || ex.code === 'too_many_images') {
      // 422 about the pictures (docs/IMAGES.md): `image` names the missing picture's path
      showStatus(banner({ kind: 'error', role: 'alert', title: 'Not saved: ', message: pictureRefusal(ex) }));
    } else if (kind === 'already_exists') {
      advanced.open = true;
      showStatus(banner({ kind: 'error', message: [ex.message, ' Change the title or file name and save again.'] }));
    } else if (kind === 'remote_busy') {
      showStatus(banner({ kind: 'error', title: 'Not saved: ', message: 'the recipe repository kept changing while saving. Nothing was saved; retrying is safe.', actions: [retryBtn('Retry save')] }));
    } else if (kind === 'not_saved') {
      showStatus(banner({ kind: 'error', title: 'Not saved: ', message: ex.message + ' Retrying is safe: it repeats the same request.', actions: [retryBtn('Retry save')] }));
    } else if (kind === 'outcome_unknown' || kind === 'unconfirmed') {
      setSaving(true);
      saveBtn.disabled = true;
      paintBar('busy', 'Checking whether it was saved…');
      showStatus(el('p', { class: 'muted', role: 'status' }, 'The server did not confirm the save. Checking whether it was saved…'));
      const st = await WriteContract.resolve(key, ctx.current);
      if (!ctx.current()) return;
      setSaving(false);
      if (st.status === 'saved') {
        attempts.done();
        return saved({ pending: st.outcome !== 'saved_indexed', indexable: true, id: st.id, path: st.path, revision: st.revision }, null);
      }
      saveBtn.disabled = false;
      paintBar('bad', st.status === 'not_saved' ? 'Not saved' : 'Not known whether it was saved');
      showStatus(banner({
        kind: 'error',
        title: st.status === 'not_saved' ? 'Not saved. ' : 'Not known yet whether it was saved: ',
        message: st.status === 'not_saved' ? 'Retrying is safe: it repeats the same request.'
          : 'the recipe repository cannot be reached right now. Retrying is safe: the server recognises the same request and will not save it twice.',
        actions: [retryBtn(st.status === 'not_saved' ? 'Retry save' : 'Check again / retry')],
      }));
    } else {
      if (kind === 'key_reused') attempts.done();
      if (ex.status === 401) {
        // the session expired: keep the form for the trip to the login page and back
        keptFor = snapshot();
        park({ route: routeKey, reason: 'login', user: state.user(), ...formState() });
        showStatus(errorBanner(ex, ' Your changes are kept while you log in.'));
        return;
      }
      showStatus(errorBanner(ex));
    }
  }

  /** The words for a 422 `image_not_found` / `too_many_images`: which picture, and what to do. */
  function pictureRefusal(ex) {
    if (ex.code === 'too_many_images') {
      const max = pictureLimits().max_per_recipe;
      return `a recipe can have at most ${max} pictures (main, more, original and step pictures together). Remove some, then save again.`;
    }
    const p = ex.data && ex.data.error ? ex.data.error.image : null;
    const v = pics.values();
    const n = p ? v.images.indexOf(p) : -1;
    const o = p ? v.source_images.indexOf(p) : -1;
    const which = !p ? 'a picture of this recipe'
      : v.image === p ? 'the main picture'
        : n >= 0 ? `picture ${n + 1} under More pictures`
          : o >= 0 ? `original picture ${o + 1}`
            : body.value.includes(p) ? 'a picture in the steps' : 'a picture of this recipe';
    return `${which} is no longer on the server (an uploaded picture is kept for a day until the recipe is saved). `
      + `Remove it and add it again, then save.${p && which.startsWith('a picture in') ? ` In the steps it is the line [- image: ${p} -].` : ''}`;
  }

  // Saved in Git, not yet in the index: never offer to save again; wait for it to appear.
  async function pendingIndex(out, pv) {
    finished = true;
    // in a queue the next recipe opens at once; the saved one appears in the list once indexed
    if (qx) { toast('Recipe saved.'); qx.saved({ id: out.id, path: out.path, title: values().title }); return; }
    lock(true);
    setBusy(saveBtn, false); saveBtn.disabled = true;
    cancel.querySelector('span').textContent = 'Back';
    paintBar('busy', 'Saved. Waiting for the index…');
    const ref = out.id || out.path || (existing && existing.id) || (pv && pv.path);
    const msg = banner({ kind: 'ok', title: 'Saved. ', message: 'The recipe is in the repository and is being indexed; it will open here as soon as it appears. You do not need to save it again.' });
    msg.classList.add('okbox');
    showStatus(msg);
    if (!ref) return;
    const found = await pollUntilIndexed(ref, out.revision, ctx.current, existing ? revision : null);
    if (!ctx.current()) return;
    if (found && planFor && !existing) { planSaved(found.id); return; }
    if (found) { toast(existing ? 'Changes saved.' : 'Recipe saved.'); navigate(link.recipe(found.id)); }
    else {
      paintBar('ok', 'Saved');
      const later = planFor ? ' It is not planned yet: add it to the meal plan once it appears.' : '';
      const fresh = banner({ kind: 'ok', title: 'Saved. ', message: 'Indexing is taking longer than expected. The recipe is safe in the repository; it will show up in the list once indexing catches up. Do not save it again.' + later });
      fresh.classList.add('okbox');
      showStatus(fresh);
    }
  }
  form.addEventListener('submit', (e) => { e.preventDefault(); if (!locked && !saving) save(); });
  // Ctrl/Cmd+S saves
  form.addEventListener('keydown', (e) => {
    if ((e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === 's') { e.preventDefault(); if (!locked && !saving) save(); }
  });

  // ---- filling the form ----
  const str = (x) => (x == null ? '' : String(x));
  function formState() {
    return {
      values: { title: title.value, description: description.value, servings: servings.value, prep: prep.value, cook: cook.value, source: source.value, author: author.value, tags: tags.values(), categories: cats.values() },
      slug: slug.value, body: body.value, lastFill, adaptedFrom, variationRemoved, picked, planFor, notice: currentNotice, existing: existing || null,
      labelSuggest: { tags: labelSuggest.tags.slice(), categories: labelSuggest.categories.slice() },
      pictures: pics.state(),
    };
  }
  function restore(p) {
    const v = p.values || {};
    title.value = str(v.title); description.value = str(v.description); servings.value = str(v.servings);
    prep.value = str(v.prep); cook.value = str(v.cook); source.value = str(v.source); author.value = str(v.author);
    tags.setValues(v.tags || []); cats.setValues(v.categories || []);
    setLabelSuggestions(p.labelSuggest || {});
    if (!existing) slug.value = str(p.slug);
    body.value = str(p.body);
    pics.restore(p.pictures);
    lastFill = p.lastFill || null;
    adaptedFrom = typeof p.adaptedFrom === 'string' && p.adaptedFrom ? p.adaptedFrom : null;
    variationRemoved = p.variationRemoved === true;
    picked = p.picked && typeof p.picked.id === 'string' ? { id: p.picked.id, title: String(p.picked.title || '') } : null;
    paintVariation();
    setPlanFor(p.planFor);
  }
  /** Fill every field from a draft (POST /api/recipes/draft); nothing is saved until Save. */
  function fillForm(dr) {
    title.value = str(dr.title); slug.value = ''; description.value = str(dr.description);
    // the yield as the material states it ("5-6", "15 rolls"), else the plain number of servings
    servings.value = str(dr.servings_text != null && String(dr.servings_text).trim() ? dr.servings_text : dr.servings);
    prep.value = str(dr.prep_minutes); cook.value = str(dr.cook_minutes);
    source.value = str(dr.source); author.value = str(dr.author);
    tags.setValues(Array.isArray(dr.tags) ? dr.tags : []);
    cats.setValues(Array.isArray(dr.categories) ? dr.categories : []);
    // a label the draft itself names is not a suggestion (the server leaves those out already)
    const notIn = (xs, own) => (Array.isArray(xs) ? xs : []).filter((x) => typeof x === 'string' && !own.some((o) => o.toLowerCase() === x.trim().toLowerCase()));
    setLabelSuggestions({ tags: notIn(dr.suggested_tags, tags.values()), categories: notIn(dr.suggested_categories, cats.values()) });
    applyLabelSuggestions();
    body.value = str(dr.body);
    // a web page's picture, or a variation's copied original (draft.image), becomes the main picture
    // a picture draft's own pictures (draft.source_images) are kept as the original pictures; a
    // variation never has them, and nothing is taken from the page it was made on
    pics.restore({ image: dr.image ? { value: String(dr.image), generated: dr.image_generated === true } : null, images: [],
      source_images: Array.isArray(dr.source_images) ? dr.source_images.filter((x) => typeof x === 'string') : [] });
    adaptedFrom = !existing && typeof dr.adapted_from === 'string' && dr.adapted_from ? dr.adapted_from : null;
    variationRemoved = false;
    picked = null;
    paintVariation();
    lastFill = snapshot();
    setKids(status);
  }
  /** A draft's suggested labels (existing tags and categories the server picked); none for an edit. */
  function setLabelSuggestions(sg) {
    const clean = (xs) => [...new Set((Array.isArray(xs) ? xs : []).filter((x) => typeof x === 'string' && x.trim()).map((x) => x.trim()))];
    labelSuggest.tags = clean(sg.tags);
    labelSuggest.categories = clean(sg.categories);
    paintLabelSuggestions();
  }
  /**
   * A new draft's suggestions go straight into the label inputs: the form is in front of a person
   * before anything is saved, and each one can be removed there, or all at once in the notice.
   */
  function applyLabelSuggestions() {
    for (const k of ['categories', 'tags']) {
      const box = k === 'tags' ? tags : cats;
      // the input leaves out a name it already holds (case ignored)
      box.setValues([...box.values(), ...labelSuggest[k]]);
    }
    paintLabelSuggestions();
  }
  /** The suggestions an input holds now, in the suggestions' order. */
  function appliedSuggestions(k) {
    const have = new Set((k === 'tags' ? tags : cats).values().map((x) => x.toLowerCase()));
    return labelSuggest[k].filter((x) => have.has(x.toLowerCase()));
  }
  /**
   * The inputs' chips that are suggestions are marked; the notice names them, with "Remove all";
   * under each input, one "add" chip per suggestion it does not hold (a removed one comes back).
   */
  function paintLabelSuggestions() {
    for (const k of ['categories', 'tags']) {
      const box = k === 'tags' ? tags : cats;
      const suggested = new Set(labelSuggest[k].map((x) => x.toLowerCase()));
      for (const chip of box.querySelectorAll('.chip-token')) {
        const on = suggested.has(chip.dataset.name.toLowerCase());
        chip.classList.toggle('is-suggested', on);
        const note = chip.querySelector('.chip-suggested');
        if (on && !note) chip.firstElementChild.after(el('span', { class: 'vh chip-suggested' }, ' (suggested)'));
        else if (!on && note) note.remove();
      }
      const have = new Set(box.values().map((x) => x.toLowerCase()));
      const left = labelSuggest[k].filter((x) => !have.has(x.toLowerCase()));
      const row = suggestRows[k];
      const key = JSON.stringify(left);
      if (row.dataset.key === key) continue;
      row.dataset.key = key;
      row.hidden = !left.length;
      if (!left.length) { setKids(row); row.removeAttribute('aria-labelledby'); continue; }
      const what = k === 'tags' ? 'tag' : 'category';
      const lid = uid('suggest');
      row.setAttribute('aria-labelledby', lid);
      setKids(row,
        el('span', { class: 'suggest-label', id: lid }, k === 'tags' ? (left.length === 1 ? 'Suggested tag' : 'Suggested tags') : (left.length === 1 ? 'Suggested category' : 'Suggested categories')),
        left.map((name, i) => el('button', {
          type: 'button', class: 'suggest-chip', 'aria-label': `Add ${what} ${name}`, title: `Add ${what} ${name}`,
          dataset: { suggest: k, name }, disabled: locked, onclick: () => acceptLabel(k, name, i),
        }, icon('plus'), el('span', {}, name))));
    }
    paintAppliedLine();
  }
  function paintAppliedLine() {
    const names = [...appliedSuggestions('categories'), ...appliedSuggestions('tags')];
    const key = JSON.stringify(names);
    if (appliedLine.dataset.key === key) return;
    appliedLine.dataset.key = key;
    appliedLine.hidden = !names.length;
    if (!names.length) { setKids(appliedLine); return; }
    setKids(appliedLine,
      el('span', { class: 'draft-suggested-text' },
        el('strong', {}, names.length === 1 ? 'Suggested label added: ' : 'Suggested labels added: '), names.join(' · '), '.'),
      button({ label: 'Remove all', size: 'sm', class: 'draft-suggested-remove', attrs: { 'aria-label': 'Remove all suggested labels' }, onClick: removeAppliedSuggestions }));
  }
  /** "Remove all" in the notice: the suggestions leave the inputs and are "add" chips again. */
  function removeAppliedSuggestions() {
    if (locked) return;
    for (const k of ['categories', 'tags']) {
      const box = k === 'tags' ? tags : cats;
      const drop = new Set(appliedSuggestions(k).map((x) => x.toLowerCase()));
      if (!drop.size) continue;
      box.setValues(box.values().filter((x) => !drop.has(x.toLowerCase())));
      box.dispatchEvent(new Event('change', { bubbles: true }));
    }
    announce('Removed the suggested labels.');
    // the button is gone with its line: the keyboard stays in the notice
    noticeBox.querySelector('.banner')?.focus({ preventScroll: true });
  }
  function acceptLabel(k, name, i) {
    const box = k === 'tags' ? tags : cats;
    box.setValues([...box.values(), name]);
    box.dispatchEvent(new Event('change', { bubbles: true }));
    paintLabelSuggestions();
    announce(`Added ${k === 'tags' ? 'tag' : 'category'} ${name}.`);
    // the keyboard stays in the row: the next chip, else the label input
    const chips = suggestRows[k].querySelectorAll('.suggest-chip');
    (chips[Math.min(i, chips.length - 1)] || box.input).focus();
  }
  cats.addEventListener('change', () => paintLabelSuggestions());
  tags.addEventListener('change', () => paintLabelSuggestions());
  // ---- "Variation of …" (docs/DRAFTS.md) ----
  /** The `adapted_from` value the form saves: the file's (an edit) or the draft's (new), '' once removed. */
  function variationValue() {
    if (picked) return picked.id;
    if (existing) return variationRemoved ? '' : initial.adapted_from;
    return adaptedFrom && !variationRemoved ? adaptedFrom : '';
  }
  /** The original the row names: `{ id, title }`, `{ id, gone: true }` (no recipe has the id), `{ id }` (not known yet), or null. */
  function variationInfo() {
    if (picked) return { id: picked.id, title: picked.title || null, picked: true };
    if (existing) {
      const a = existing.adapted_from;
      if (a && typeof a === 'object' && a.id) return { id: a.id, title: String(a.title || '') || null };
      // the key names an id no recipe has (any more): `variation` / `adapted_from_id` say it is there
      if (existing.variation === true || existing.adapted_from_id) return { id: existing.adapted_from_id || null, gone: true };
      return null;
    }
    if (!adaptedFrom) return null;
    if (originalOf && originalOf.id === adaptedFrom) return originalOf;
    lookUpOriginal(adaptedFrom);
    return { id: adaptedFrom };
  }
  /** A new variation's original, for its title (one GET; a 404 means it is gone). */
  let lookingUp = null;
  function lookUpOriginal(id) {
    if (lookingUp === id) return;
    lookingUp = id;
    api('/api/recipes/' + encodeURIComponent(id))
      .then((r) => ({ id, title: r && r.title ? String(r.title) : null, href: r && r.id }), (e) => (e && e.status === 404 ? { id, gone: true } : { id, title: null }))
      .then((info) => {
        if (lookingUp === id) lookingUp = null;
        originalOf = info;
        if (form.isConnected && adaptedFrom === id) paintVariation();
      });
  }
  function paintVariation() {
    const info = variationInfo();
    variationRow.hidden = !info;
    paintMark(info);
    if (!info) { setKids(variationRow); return; }
    const name = info.title ? el('a', { href: link.recipe(info.href || info.id) }, info.title) : null;
    // an edit can drop the key only where the file's header has it (not a `>>` line in the steps)
    const removable = existing ? !!initial.adapted_from : true;
    const flip = (on, focusSel) => {
      variationRemoved = on;
      paintVariation();
      variationRow.querySelector(focusSel)?.focus();
      announce(on ? 'This recipe will no longer be marked as a variation when you save.' : 'This recipe is marked as a variation again.');
      edited();
    };
    if (variationRemoved) {
      setKids(variationRow, icon('variation'),
        el('p', { class: 'editor-variation-text muted' }, info.gone || !name ? 'No longer a variation: the link to the original is removed when you save.' : ['No longer a variation of ', name, ': the link is removed when you save.']),
        button({ label: 'Put back', size: 'sm', icon: 'refresh', class: 'editor-variation-undo', attrs: { disabled: locked }, onClick: () => flip(false, '.editor-variation-remove') }));
      return;
    }
    // a pick that was never saved is simply let go (the search comes back)
    const unpick = () => { picked = null; paintVariation(); markBox.querySelector('.editor-mark-open')?.focus(); announce('This recipe is not marked as a variation.'); edited(); };
    setKids(variationRow, icon('variation'),
      el('p', { class: 'editor-variation-text' }, info.gone ? 'Variation of a recipe that no longer exists' : ['Variation of ', name || 'another recipe']),
      info.picked ? button({ label: 'Remove', size: 'sm', variant: 'quiet', class: 'editor-variation-remove', attrs: { disabled: locked }, onClick: unpick })
      : removable ? button({ label: 'Remove', size: 'sm', variant: 'quiet', class: 'editor-variation-remove', attrs: { disabled: locked }, onClick: () => flip(true, '.editor-variation-undo') }) : null);
  }

  /**
   * "Mark as a variation of…": a button while the recipe has no original (`info` null); open, a
   * search field whose matches (GET /api/recipes?q=, at most 8, never this recipe) are buttons. A
   * pick fills the row above. Typing here is not an edit of the recipe, and Enter searches.
   */
  function paintMark(info) {
    if (info) { markOpen = false; setKids(markBox); return; }
    if (!markOpen) {
      setKids(markBox, button({ label: 'Mark as a variation of…', icon: 'variation', size: 'sm', class: 'editor-mark-open', attrs: { disabled: locked }, onClick: () => {
        markOpen = true;
        paintMark(null);
        markBox.querySelector('input').focus();
      } }));
      return;
    }
    const q = input({ name: 'variation-of', type: 'search', autocomplete: 'off', spellcheck: 'false', placeholder: 'Search the recipes' });
    const results = el('ul', { class: 'editor-mark-results', 'aria-label': 'Matching recipes' });
    const note = el('p', { class: 'muted small editor-mark-note', role: 'status' });
    let ctl = null, timer = null;
    const search = async () => {
      clearTimeout(timer);
      ctl?.abort();
      const text = q.value.trim();
      if (!text) { setKids(results); note.textContent = ''; return; }
      const mine = new AbortController();
      ctl = mine;
      try {
        const d = await api('/api/recipes?' + new URLSearchParams({ q: text, limit: '8' }), { signal: mine.signal });
        if (ctl !== mine || !markBox.isConnected) return;
        // a recipe is never a variation of itself
        const list = (d.recipes || []).filter((r) => !existing || r.id !== existing.id);
        setKids(results, list.map((r) => el('li', {}, el('button', { type: 'button', class: 'link-btn', onclick: () => choose(r) }, r.title))));
        note.textContent = list.length ? '' : 'No recipe found.';
      } catch (e) {
        if (ctl === mine && !e.aborted) note.textContent = 'The recipes could not be searched. Try again.';
      }
    };
    const choose = (r) => {
      ctl?.abort();
      picked = { id: r.id, title: String(r.title || '') };
      markOpen = false;
      paintVariation();
      variationRow.querySelector('.editor-variation-remove')?.focus();
      announce(`Marked as a variation of ${picked.title}.`);
      edited();
    };
    for (const type of ['input', 'change']) q.addEventListener(type, (e) => e.stopPropagation());
    q.addEventListener('input', () => { clearTimeout(timer); timer = setTimeout(search, 250); });
    q.addEventListener('keydown', (e) => { if (e.key === 'Enter') { e.preventDefault(); search(); } });
    const cancelMark = button({ label: 'Cancel', size: 'sm', variant: 'quiet', onClick: () => {
      ctl?.abort(); clearTimeout(timer);
      markOpen = false;
      paintMark(null);
      markBox.querySelector('.editor-mark-open')?.focus();
    } });
    setKids(markBox, field({ label: 'Variation of', control: q, hint: 'Find the recipe this one was adapted from.' }), note, results, cancelMark);
  }

  // ---- the meal to plan when a new dish is saved ----
  const planLine = el('div', { class: 'editor-plan-target', hidden: true });
  /** The plan target of a hand-off or a parked form, checked; anything else is none. */
  function setPlanFor(x) {
    const ok = x && typeof x === 'object' && !existing && (x.day === null || (typeof x.day === 'string' && /^\d{4}-\d{2}-\d{2}$/.test(x.day)));
    planFor = ok ? { day: x.day, servings: Number(x.servings) > 0 ? Number(x.servings) : null, title: String(x.title || '') } : null;
    paintPlan();
  }
  const planWhere = (t) => (t.day == null ? 'on the shelf' : `for ${dayLong(t.day)}`);
  function paintPlan() {
    planLine.hidden = !planFor;
    if (!planFor) { setKids(planLine); return; }
    const servingsText = planFor.servings ? ` for ${planFor.servings} ${planFor.servings === 1 ? 'serving' : 'servings'}` : '';
    setKids(planLine, banner({
      kind: 'info', role: null,
      message: `When you save this recipe, it is planned ${planWhere(planFor)}${servingsText} in the meal plan.`,
      actions: [button({ label: 'Do not plan it', size: 'sm', variant: 'quiet', class: 'editor-plan-drop', attrs: { disabled: locked },
        onClick: () => { setPlanFor(null); announce('The recipe will not be planned when you save it.'); title.focus(); } })],
    }));
  }
  /** Plan the saved recipe as the hand-off asked, say so with a way to the plan, then open the recipe. */
  async function planSaved(id) {
    const t = planFor;
    const open = { label: 'Open the plan', onClick: () => navigate(link.plan(t.day || undefined)) };
    try {
      await planWrite(PLAN_ENTRIES, 'POST', { day: t.day, recipe: id, ...(t.servings ? { servings: t.servings } : {}) });
      toast(`Recipe saved and planned ${planWhere(t)}.`, { action: open });
      announce(`Recipe saved and planned ${planWhere(t)}.`);
    } catch (e) {
      toast(`Recipe saved, but it could not be planned: ${e.message || 'the plan refused it'}`, { kind: 'error', action: open });
    }
    planFor = null;
    if (ctx.current()) navigate(link.recipe(id));
  }

  let currentNotice = null;
  function setNotice(h) {
    currentNotice = h || null;
    setKids(noticeBox, h ? draftNotice(h, () => { currentNotice = null; }, saveLabel) : null);
    // the suggestions the label inputs hold, with "Remove all" (paintAppliedLine keeps it current)
    noticeBox.querySelector('.banner-body')?.append(appliedLine);
  }

  // ---- the page ----
  const head = pageHead({
    title: existing ? 'Edit recipe' : 'New recipe',
    back: existing ? { href: link.recipe(existing.id), label: existing.title || 'Back to the recipe' } : { href: link.add(), label: 'Add a recipe' },
  });
  const page = el('div', { class: 'page editor-page' },
    head,
    qx ? qx.bar : null,
    existing && existing.stale ? el('div', { class: 'page-banners editor-stale' },
      staleBanner(existing),
      banner({ kind: 'info', role: null, message: 'The text below is the current file. The form fields show values from the last readable version; fields you do not change are left as they are in the file.' })) : null,
    noticeBox,
    planLine,
    el('div', { class: 'editor-switch' }, pane),
    layout);

  if (parked) {
    restore(parked);
    if (parked.reason === 'login') {
      noticeBox.append(banner({ kind: 'info', title: 'Your changes were kept.', message: 'Check them and save again.', onDismiss: () => {} }));
    }
    if (parked.notice && !handoff) setNotice(parked.notice);
  }
  if (existing) baseSnap = JSON.stringify([initial, existing.slug || '', original.body, '']);
  paintVariation();
  const askReplace = handoff && parked && formHasUserText();
  if (handoff && !askReplace) { fillForm(handoff.draft || {}); setNotice(handoff); setPlanFor(handoff.plan); }

  setKids(ctx.main, page);
  // leaving the editor: the preview request is cancelled, the media query listener and the local
  // picture previews are let go
  const offRoute = onRoute(() => {
    if (ctx.current()) return;
    offRoute();
    previewCtl?.abort();
    schedule.cancel();
    clearTimeout(dirtyTimer);
    wide.removeEventListener('change', onWide);
    pics.dispose();
  });
  const me = {
    dirty: () => dirty() && snapshot() !== keptFor,
    park: () => park({ route: routeKey, reason: 'add', user: state.user(), ...formState() }),
    isNew: !existing,
    queue: qx,
    // what a queue item keeps when the user goes to the list, skips it or reloads
    queueForm: () => (finished ? null : formState()),
  };
  active = me;
  if (qx) qx.attach(me.queueForm);
  idleBar();
  runPreview();

  if (askReplace) {
    // a draft arrived while the form holds text the user typed: ask first (after the router
    // has finished showing the page, so the dialog keeps the focus)
    setTimeout(async () => {
      if (!ctx.current()) return;
      const ok = await confirmDialog({
        title: 'Replace what you typed?',
        message: 'The form already has text you typed. Replace it with the recipe that was read?',
        confirmLabel: 'Replace', cancelLabel: 'Keep my text',
      });
      if (!ctx.current()) return;
      if (ok) { fillForm(handoff.draft || {}); setNotice(handoff); setPlanFor(handoff.plan); runPreview(); idleBar(); }
      else toast('The recipe that was read was not used; your text is unchanged.', { kind: 'info' });
    }, 0);
  }
}

/**
 * Ask before leaving with unsaved changes. A trip from a new recipe to the Add screens keeps the
 * form (it comes back, and a draft that arrives asks before replacing it). With `unload: true`
 * (tab closing or reloading) it answers synchronously and the browser asks.
 * @param {{ unload?: boolean }} [opts]
 * @returns {boolean|Promise<boolean>}
 */
export function leave({ unload } = {}) {
  const me = active;
  // a queue item: its form is kept with the queue; leaving the add/editor screens with drafted
  // recipes not saved asks (draft-queue.js)
  if (me && me.queue) {
    const r = me.queue.leave({ unload, formState: me.queueForm ? me.queueForm() : null });
    if (!unload) Promise.resolve(r).then((ok) => { if (ok && active === me) active = null; });
    return r;
  }
  if (!me || me.discarded || !me.dirty()) { if (!unload) active = null; return true; }
  if (unload) return false;
  if (me.isNew && /^#\/new(\/|$|\?)/.test(location.hash) && !location.hash.startsWith('#/new/type')) {
    me.park();
    active = null;
    return true;
  }
  return confirmDialog({
    title: 'Leave without saving?',
    message: 'Your changes to this recipe have not been saved and will be lost.',
    confirmLabel: 'Leave', cancelLabel: 'Keep editing', danger: true,
  }).then((ok) => { if (ok && active === me) active = null; return ok; });
}
