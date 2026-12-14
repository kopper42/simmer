// Scale (opened from the recipe page with openScale(recipe, opts)): a sheet.
// "Scale by" chooses the target: Servings (a number with a stepper; the default when the recipe
// has numeric servings), Factor (chips and a free number) or Ingredient (an occurrence and the
// amount you have). The linear result follows the input live (debounced, stale answers dropped).
// Where smart scaling is on (state.aiOn('smart_scale')), "Refine with AI" asks for the same target
// in AI mode and shows where the model's amounts differ from the linear ones. The Scaled column of
// a result can be edited; the preview and "Save as new recipe" (logged in: hands the text to the
// editor) use the edited amounts. View only: nothing is saved otherwise. The last "Scale by" and
// its value are remembered per recipe for this tab (sessionStorage `simmer-scale:<id>`); whether
// amounts are by weight is the page's choice, kept in localStorage `simmer-weights` (core/weights.js).
// The AI result can carry advice (step notes, practical amounts, a scaled yield wording): shown as
// suggestions beside the steps and amounts, never written into the saved recipe text. Notes from the
// cook ("I have 3 eggs") go with the request; an amount the cook has can lower the factor.
// Amounts by weight follow the recipe page's "By weight" toggle (core/weights.js,
// modeFor(), read when the sheet opens; the sheet has no control of its own): while the page shows
// weights, every request sends `weights` (dry or all) and one line says so. Without a target the
// sheet stays idle, as the recipe as it is by weight is the page itself. Converted amounts show the
// volume they replace ("estimated from 2 cups") and an "estimate" label; the server's disclaimer is
// shown once. Ingredients the server does not know are named; where smart scaling is offered,
// "Look up with AI" asks again with `lookup: true`.
// "Save as new recipe" records the original as `adapted_from` (a variation of it).

import { el, setKids, uid, vh, debounce } from '../core/dom.js';
import { api } from '../core/api.js';
import { whenEta } from '../core/eta.js';
import { link, navigate } from '../core/router.js';
import { qtyText } from '../core/format.js';
import { splitCook, readField } from '../core/cooktext.js';
import { renderRecipeBody, brandText } from '../core/render.js';
import { sheet, field, input, select, segmented, button, pill, setBusy, banner, errorBanner, busyLine, disclosure, announce, emptyState, spinner } from '../core/ui.js';
import * as state from '../core/state.js';
import { modeFor, weightsBody } from '../core/weights.js';

/** Factor bounds of the API (`factor` and `servings` targets). */
const MIN_FACTOR = 0.05;
const MAX_FACTOR = 20;
/** Milliseconds between the last keystroke and the linear request. */
const LIVE_DELAY = 300;
const STORE = 'simmer-scale:';
const CHIPS = [[0.5, '×½'], [0.75, '×¾'], [1.5, '×1½'], [2, '×2'], [3, '×3']];
const REFINE_HINT = 'Also adjusts what should not simply be multiplied, such as salt, spices and raising agents, with an AI model; the numbers are checked against safe limits.';
const LOOKUP_HINT = 'An AI model only names what each ingredient is like; the server checks the answer and works out the grams. Answers are kept for everyone.';
/** The line that says the sheet follows the recipe page's "By weight", by what is weighed. */
const WEIGHT_NOTE = {
  dry: 'Amounts are by weight, as the recipe page shows them. Liquids stay in ml.',
  all: 'Amounts are by weight, as the recipe page shows them. Liquids are weighed too.',
};
const NOTES_HINT = 'An amount you have of an ingredient in this recipe (“3 eggs”, “200 g butter”) can lower the factor. Everything else is context for the model’s advice; it never moves an amount past the safe limits.';
/** Longest notes from the cook the API takes. */
const MAX_NOTES = 500;

/**
 * Where a scaled amount came from: a short label with an explanation as title.
 * @param {object} i a row of the scale result (`source: 'edited'` for an amount changed here)
 * @returns {HTMLSpanElement|null}
 */
export function sourceLabel(i) {
  const labels = {
    model: ['model', 'Suggested by the model and within the server bounds; not a guarantee.'],
    rule: ['heuristic rule', 'Rule-of-thumb default for this kind of ingredient.'],
    fallback: ['fallback: heuristic rule', 'The model value was missing or out of bounds, so the rule-of-thumb default was used.'],
    edited: ['edited', 'You changed this amount.'],
  };
  const l = labels[i.source] || (i.fallback ? labels.fallback : null);
  const kind = i.source === 'model' ? 'is-model' : i.source === 'edited' ? 'is-edited' : 'is-rule';
  return l ? el('span', { class: ['scale-source', kind], title: l[1] }, l[0]) : null;
}

/**
 * The weight label of a row converted with a density: "estimate", with what it is based on as
 * title; null for exact conversions and rows that were not converted.
 * @param {object} i a row of the scale result
 * @returns {HTMLSpanElement|null}
 */
export function weightLabel(i) {
  const w = i.weight;
  if (!w || !w.source || !w.estimate) return null;
  const how = w.source === 'cache' ? 'a density looked up earlier' : 'a typical density';
  return el('span', { class: ['scale-source', 'is-rule', 'scale-estimate'], title: `Estimated from the volume with ${how}${w.density ? ` (${w.density} g/ml)` : ''}; the real weight depends on how the cup is filled.` }, 'estimate');
}

/**
 * The volume a converted amount replaced, for beside it: "estimated from 2 cups", "from 8 oz"; the
 * weight in each brand for one that depends on the brand ("by brand: Diamond Crystal ≈ 5.6 g ·
 * Morton ≈ 9.6 g"); null when the amount was not converted.
 * @param {object} i a row of the scale result
 * @returns {string|null}
 */
export function weightFrom(i) {
  const w = i.weight;
  if (w && w.from_quantity == null && brandText(i)) return brandText(i);
  if (!w || w.from_quantity == null) return null;
  const from = qtyText(w.from_quantity, w.from_unit);
  return w.estimate ? `estimated from ${from}` : `from ${from}`;
}

/**
 * A quantity as a number: "2", "1.5", "1,5", "1/2", "1 1/2"; null for anything else (ranges too).
 * @param {string|number|null|undefined} q
 * @returns {number|null}
 */
export function parseQty(q) {
  const t = String(q ?? '').trim().replace(/^=\s*/, '');
  const one = (s) => {
    if (/^\d+\/\d+$/.test(s)) { const [a, b] = s.split('/').map(Number); return b ? a / b : NaN; }
    return /^(\d+([.,]\d*)?|[.,]\d+)$/.test(s) ? Number(s.replace(',', '.')) : NaN;
  };
  const parts = t ? t.split(/\s+/) : [];
  const v = parts.length === 1 ? one(parts[0]) : parts.length === 2 && !parts[0].includes('/') ? one(parts[0]) + one(parts[1]) : NaN;
  return Number.isFinite(v) ? v : null;
}

/** The scalable occurrences of a recipe: a quantity, not fixed, not a recipe reference. */
function scalableOf(r) {
  const all = (r.ingredients || []).map((i, n) => ({ ...i, index: i.index ?? n }));
  const scalable = all.filter((i) => i.quantity && !i.fixed && !i.modifiers?.includes('&'));
  // an anchor needs one number (a range such as 2-3 scales, but cannot be the anchor)
  const anchors = scalable.filter((i) => i.quantity_value != null);
  return { all, scalable, anchors };
}

/** A factor for people: 2, 0.5, 1.33. */
const factorText = (f) => (Number.isFinite(Number(f)) ? String(+Number(f).toFixed(2)) : String(f));
/** A number for people: 4, 2.5. */
const numText = (n) => String(+Number(n).toFixed(2));

/** The remembered "Scale by" and values of a recipe (this tab), or {}. */
function loadPrefs(id) {
  try { return JSON.parse(sessionStorage.getItem(STORE + id) || '{}') || {}; } catch { return {}; }
}
function savePrefs(id, prefs) {
  try { sessionStorage.setItem(STORE + id, JSON.stringify(prefs)); } catch { /* storage unavailable */ }
}

/**
 * Open the Scale sheet for a recipe (the detail object from GET /api/recipes/{id}).
 * @param {object} recipe
 * @param {{ anchor?: number }} [opts] `anchor`: an ingredient `index`; the sheet opens on
 *   "Ingredient" with that occurrence chosen (ignored when it cannot be an anchor)
 * @returns {ReturnType<typeof sheet>} the sheet controller
 */
export function openScale(recipe, opts = {}) {
  return sheet({ title: 'Scale', size: 'wide', class: 'scale-sheet', body: scaleBody(recipe, opts || {}) });
}

/**
 * The content of the Scale sheet.
 * @param {object} r recipe detail
 * @param {{ anchor?: number }} opts
 * @returns {HTMLElement}
 */
function scaleBody(r, opts) {
  const { all, scalable, anchors } = scalableOf(r);
  const box = el('div', { class: 'scale stack' });
  const viewOnly = el('p', { class: 'muted small scale-note' }, 'Scale this recipe by servings, by a factor or to an amount you have. View only: nothing is saved.');
  if (!scalable.length) {
    box.append(viewOnly, emptyState({ icon: 'scale', title: 'Nothing to scale', message: 'No scalable quantities in this recipe.', headingLevel: 3 }));
    return box;
  }
  const baseServings = Number(r.servings) > 0 ? Number(r.servings) : null;
  const kinds = [baseServings ? 'servings' : null, 'factor', anchors.length ? 'ingredient' : null].filter(Boolean);
  const prefs = loadPrefs(r.id);
  // by weight when the recipe page shows weights: 'off', 'dry' or 'all' (fixed while the sheet is open)
  const weights = modeFor(r);
  const anchorOpt = opts.anchor != null && anchors.some((i) => i.index === Number(opts.anchor)) ? Number(opts.anchor) : null;
  let kind = anchorOpt != null ? 'ingredient' : kinds.includes(prefs.kind) ? prefs.kind : kinds[0];

  // --- Servings: a number with a stepper
  const servIn = input({ name: 'servings', type: 'number', inputmode: 'decimal', min: '1', step: '1', class: 'scale-num',
    value: String(prefs.servings != null && Number(prefs.servings) > 0 ? prefs.servings : baseServings ?? '') });
  const stepBy = (d) => {
    const v = Number(servIn.value) > 0 ? Number(servIn.value) : baseServings;
    servIn.value = String(Math.max(1, d > 0 ? Math.floor(v) + 1 : Math.ceil(v) - 1));
    live.cancel(); run();
  };
  const stepper = el('div', { class: 'scale-stepper' },
    button({ label: 'Fewer servings', icon: 'minus', iconOnly: true, onClick: () => stepBy(-1), attrs: { 'aria-controls': servIn.id || (servIn.id = uid('serv')) } }),
    servIn,
    button({ label: 'More servings', icon: 'plus', iconOnly: true, onClick: () => stepBy(1), attrs: { 'aria-controls': servIn.id } }));
  stepper.input = servIn;
  const worded = r.servings_text && String(r.servings_text).trim() !== String(baseServings) ? ` (“${String(r.servings_text).trim()}”)` : '';
  const servField = field({ label: 'Servings', control: stepper, hint: baseServings ? `The recipe makes ${numText(baseServings)}${worded}.` : null });

  // --- Factor: chips and a free number
  const factorIn = input({ name: 'factor', type: 'number', inputmode: 'decimal', min: String(MIN_FACTOR), max: String(MAX_FACTOR), step: 'any', class: 'scale-num',
    value: prefs.factor != null ? String(prefs.factor) : '' });
  const chips = CHIPS.map(([f, label]) => {
    const p = pill({ label, class: 'scale-chip', onClick: () => { factorIn.value = String(f); paintChips(); live.cancel(); run(); } });
    p.dataset.factor = String(f);
    p.title = `factor ${f}`;
    return p;
  });
  const paintChips = () => chips.forEach((c) => c.setAttribute('aria-pressed', Number(factorIn.value) === Number(c.dataset.factor) ? 'true' : 'false'));
  paintChips();
  const factorField = field({ label: 'Factor', control: factorIn, hint: `Any number from ${MIN_FACTOR} to ${MAX_FACTOR}.` });

  // --- Ingredient: an occurrence and the amount you have
  const nameCount = {};
  for (const i of anchors) nameCount[i.name.toLowerCase()] = (nameCount[i.name.toLowerCase()] || 0) + 1;
  const firstAnchor = anchorOpt ?? (anchors.some((i) => i.index === prefs.occurrence) ? prefs.occurrence : anchors[0]?.index);
  const sel = select({ name: 'anchor' }, anchors.map((i) => ({
    value: String(i.index),
    label: `${i.name} (${qtyText(i.quantity, i.unit)})${nameCount[i.name.toLowerCase()] > 1 && i.step != null ? ' · step ' + (i.step + 1) : ''}`,
  })), firstAnchor != null ? String(firstAnchor) : undefined);
  const have = input({ name: 'have', placeholder: 'e.g. 3 or 400 g', autocomplete: 'off', value: anchorOpt == null && prefs.have ? String(prefs.have) : '' });
  const anchorHint = el('span');
  const paintHint = () => {
    const a = anchors.find((i) => String(i.index) === sel.value);
    anchorHint.textContent = a ? `The recipe uses ${qtyText(a.quantity, a.unit)}. Write the amount with or without a unit.` : '';
  };
  paintHint();
  const haveField = field({ label: 'Amount you have', control: have, hint: anchorHint });

  const panels = {
    servings: el('div', { class: 'scale-panel', dataset: { kind: 'servings' } }, servField),
    factor: el('div', { class: 'scale-panel stack', dataset: { kind: 'factor' } },
      el('div', { class: 'scale-chips', role: 'group', 'aria-label': 'Common factors' }, chips), factorField),
    ingredient: el('div', { class: 'scale-panel scale-fields', dataset: { kind: 'ingredient' } }, field({ label: 'Ingredient', control: sel }), haveField),
  };
  const fields = { servings: servField, factor: factorField, ingredient: haveField };
  const showPanel = () => { for (const k of Object.keys(panels)) panels[k].hidden = k !== kind; };
  showPanel();

  const byLabelId = uid('by');
  const by = segmented({
    label: 'Scale by', value: kind,
    options: [{ value: 'servings', label: 'Servings' }, { value: 'factor', label: 'Factor' }, { value: 'ingredient', label: 'Ingredient' }].filter((o) => kinds.includes(o.value)),
    onChange: (v) => { kind = v; showPanel(); live.cancel(); run(); },
  });
  by.removeAttribute('aria-label');
  by.setAttribute('aria-labelledby', byLabelId);

  const busy = el('span', { class: 'scale-busy muted small', hidden: true }, spinner(), el('span', {}, 'Updating…'));
  // notes for the model, kept while the sheet is open (moved into each linear result's refine block)
  const cookNotes = field({
    label: 'Anything the model should know?', optional: true, hint: NOTES_HINT,
    control: input({ name: 'constraints', maxlength: String(MAX_NOTES), autocomplete: 'off', placeholder: 'e.g. I have 3 eggs and one 9x13 pan' }),
  });
  const out = el('div', { class: 'scale-out stack' });
  const form = el('form', { class: 'scale-form stack', novalidate: true },
    el('div', { class: 'field scale-by' }, el('span', { class: 'label', id: byLabelId }, 'Scale by'), by),
    panels.servings, panels.factor, panels.ingredient,
    busy);

  /**
   * The target of the current input: `{ body }` for a request, `{ error }` for input the API would
   * refuse (shown on the field of the current kind), `{ idle }` when there is nothing to scale to yet.
   */
  const currentTarget = () => {
    if (kind === 'servings') {
      if (!servIn.value.trim()) return { idle: 'Enter the number of servings you want.' };
      const v = Number(servIn.value);
      if (!(v > 0)) return { error: 'Enter a number of servings above 0.' };
      const f = v / baseServings;
      if (f < MIN_FACTOR || f > MAX_FACTOR) return { error: `That is a factor of ${factorText(f)}; choose servings for a factor from ${MIN_FACTOR} to ${MAX_FACTOR}.` };
      if (v === baseServings) return { idle: 'Change the servings to see the scaled recipe.' };
      return { body: { servings: v } };
    }
    if (kind === 'factor') {
      if (!factorIn.value.trim()) return { idle: 'Choose a factor.' };
      const v = Number(factorIn.value);
      if (!(v >= MIN_FACTOR && v <= MAX_FACTOR)) return { error: `Enter a factor from ${MIN_FACTOR} to ${MAX_FACTOR}.` };
      if (v === 1) return { idle: 'A factor of 1 is the recipe as it is.' };
      return { body: { factor: v } };
    }
    if (!have.value.trim()) return { idle: 'Enter the amount you have.' };
    return { body: { occurrence: Number(sel.value), quantity: have.value.trim() } };
  };

  let seq = 0; // every request and every change of input takes a number; only the latest answer is shown
  const remember = () => savePrefs(r.id, {
    kind, servings: servIn.value.trim() ? Number(servIn.value) : null, factor: factorIn.value.trim() ? Number(factorIn.value) : null,
    occurrence: Number(sel.value), have: have.value.trim(),
  });
  const run = async () => {
    remember();
    const t = currentTarget();
    const my = ++seq;
    for (const f of Object.values(fields)) f.setError(null);
    const w = weights !== 'off';
    // without a target there is nothing to show, by weight or not: the recipe as it is is the page
    if (!t.body) {
      busy.hidden = true;
      if (t.error) fields[kind].setError(t.error);
      setKids(out, el('p', { class: 'muted small scale-idle' }, t.error ? '' : t.idle));
      return;
    }
    const target = t.body;
    const body = { mode: 'linear', ...target, ...weightsBody(weights) };
    busy.hidden = false;
    try {
      const res = await api(scaleUrl, { method: 'POST', body });
      if (my !== seq || !out.isConnected) return;
      const ctx = { target, weights, refine, cookNotes };
      ctx.lookup = (btn, area) => lookup(body, btn, area, (res2) => result(r, all, res2, { ...ctx, lookedUp: true }));
      setKids(out, result(r, all, res, ctx));
      announce(`Scaled by ${factorText(res.factor)}.${w ? ' Amounts by weight.' : ''}`);
    } catch (err) {
      if (my !== seq || !out.isConnected) return;
      setKids(out, errorBanner(err));
    } finally {
      if (my === seq) busy.hidden = true;
    }
  };
  const live = debounce(run, LIVE_DELAY);
  const scaleUrl = '/api/recipes/' + encodeURIComponent(r.id) + '/scale';

  /**
   * Ask again with `lookup: true` (the same request otherwise): the model is asked about the
   * ingredients the server does not know. `show(res)` builds the new result.
   */
  const lookup = async (body, btn, area, show) => {
    const my = ++seq;
    setBusy(btn, true, 'Looking up…');
    const text = 'Asking the model about these ingredients (the first call may take a while if the model is cold)…';
    const waiting = busyLine(text);
    setKids(area, waiting);
    whenEta('weights', waiting, (s) => { waiting.querySelector('.grow').textContent = `Asking the model about these ingredients… ${s}`; });
    try {
      const res = await api(scaleUrl, { method: 'POST', body: { ...body, lookup: true } });
      if (my !== seq || !out.isConnected) return;
      setKids(out, show(res));
      const left = res.weights?.unknown?.length || 0;
      announce(`Looked up with AI.${left ? ` ${left} left as written.` : ''}`);
    } catch (err) {
      if (my !== seq || !out.isConnected) return;
      setKids(area, errorBanner(err));
      setBusy(btn, false);
    }
  };

  /** Refine a linear result with the AI: same target, mode "ai"; the answer is shown as a diff. */
  const refine = async (linearRes, target, btn, area) => {
    const my = ++seq;
    setBusy(btn, true, 'Refining…');
    const waiting = busyLine('Asking the model to refine the amounts (the first call may take a while if the model is cold)…');
    setKids(area, waiting);
    // the learned wait is asked for in the same moment, without waiting for it; the busy line is a status region
    whenEta('scale', waiting, (s) => { waiting.querySelector('.grow').textContent = `Asking the model to refine the amounts… ${s}`; });
    try {
      const notes = cookNotes.control.value.trim();
      const w = weightsBody(weights);
      const body = { mode: 'ai', ...target, ...(notes ? { constraints: notes } : {}), ...w };
      const res = await api(scaleUrl, { method: 'POST', body });
      if (my !== seq || !out.isConnected) return;
      const linearCtx = { target, weights, refine, cookNotes };
      linearCtx.lookup = (b2, a2) => lookup({ mode: 'linear', ...target, ...w }, b2, a2, (res2) => result(r, all, res2, { ...linearCtx, lookedUp: true }));
      const ctx = { target, weights, linear: linearRes, back: () => setKids(out, result(r, all, linearRes, linearCtx)) };
      ctx.lookup = (b2, a2) => lookup(body, b2, a2, (res2) => result(r, all, res2, { ...ctx, lookedUp: true }));
      setKids(out, result(r, all, res, ctx));
      const why = reducedText(res);
      announce(`Refined with AI. Scaled by ${factorText(res.factor)}.${why ? ' ' + why : ''}`);
    } catch (err) {
      if (my !== seq || !out.isConnected) return;
      setKids(area, errorBanner(err));
      setBusy(btn, false);
    }
  };

  servIn.addEventListener('input', live);
  factorIn.addEventListener('input', () => { paintChips(); live(); });
  have.addEventListener('input', live);
  sel.addEventListener('change', () => { paintHint(); live.cancel(); run(); });
  form.addEventListener('submit', (e) => { e.preventDefault(); live.cancel(); run(); });
  // the result of a remembered or given target is there when the sheet opens
  queueMicrotask(run);
  const weightNote = WEIGHT_NOTE[weights] ? el('p', { class: 'small scale-weights-note' }, WEIGHT_NOTE[weights]) : null;
  box.append(viewOnly, weightNote, form, out);
  return box;
}

/**
 * The scale result: factor, summary line (factor, mode, fallbacks, servings), disclaimer,
 * comparison table with an editable Scaled column, the scaled recipe and (logged in) "Save as new
 * recipe". With `ctx.linear` (an AI result) the rows whose factor differs from the linear one are
 * marked and "Show only changes" filters the table; with `ctx.refine` (a linear result, smart
 * scaling on) "Refine with AI" is offered.
 * @param {object} r recipe detail
 * @param {object[]} all the recipe's ingredients
 * @param {object} res the scale response
 * With `ctx.weights` other than 'off' converted rows say what they replace, the weight disclaimer is
 * shown once, and ingredients left as written for want of a density are named, with "Look up with
 * AI" (`ctx.lookup`) where smart scaling is offered and no lookup was made yet (`ctx.lookedUp`).
 * @param {{ target: object, weights?: string, linear?: object, back?: () => void, refine?: Function|null, cookNotes?: HTMLElement, lookup?: Function, lookedUp?: boolean }} ctx
 * @returns {HTMLElement}
 */
function result(r, all, res, ctx) {
  const rows = res.ingredients || [];
  const headId = uid('scale-res');
  /** @type {Map<number, string>} occurrence index -> the amount typed in the Scaled column */
  const edits = new Map();
  const linearBy = ctx.linear ? new Map((ctx.linear.ingredients || []).map((i) => [i.index, i])) : null;
  const changed = (i) => {
    if (!linearBy) return false;
    const l = linearBy.get(i.index);
    return !!l && (Math.abs(Number(l.factor) - Number(i.factor)) > 1e-6 || l.scaled_quantity !== i.scaled_quantity);
  };
  const preview = el('div', { class: 'scale-preview' });
  const paintPreview = () => {
    const sections = JSON.parse(JSON.stringify(res.sections || []));
    for (const s of sections) for (const it of s.items || []) for (const seg of it.segments || []) {
      if (seg.type === 'ingredient' && edits.has(seg.index)) seg.quantity = edits.get(seg.index);
    }
    const byIndex = new Map(rows.map((s) => [s.index, s]));
    setKids(preview);
    renderRecipeBody({
      ingredients: all.map((i) => {
        const s = byIndex.get(i.index);
        if (!s) return i;
        return { ...i, quantity: edits.has(i.index) ? edits.get(i.index) : s.scaled_quantity, unit: s.scaled_unit };
      }),
      cookware: r.cookware, sections,
    }, preview, { recipeId: r.id, recipeTitle: r.title, headingLevel: 4, pictures: false }); // the scaled list stays a plain text view: no step pictures
    // the model's advice, marked as suggestions: practical amounts under the ingredient, notes beside the step
    for (const li of preview.querySelectorAll('ul.ingredients > li.ingredient')) {
      const n = Number(li.dataset.index);
      const from = byIndex.get(n) ? weightFrom(byIndex.get(n)) : null;
      if (from) li.append(el('div', { class: 'scale-from muted xsmall' }, from));
      if (practical[n] && !edits.has(n)) li.append(el('div', { class: 'scale-practical muted xsmall' }, practical[n]));
    }
    const steps = preview.querySelectorAll('ol.steps > li');
    const loose = [];
    for (const [n, text] of Object.entries(res.step_notes || {})) {
      const note = stepNote(Number(n), text);
      if (steps[Number(n) - 1]) steps[Number(n) - 1].append(note); else loose.push(note);
    }
    if (loose.length) preview.append(el('div', { class: 'scale-step-notes stack' }, loose));
  };
  /** Practical text by occurrence index (AI results). */
  const practical = Object.fromEntries(Object.entries(res.practical || {}).map(([k, v]) => [Number(k), v]));

  const tbody = el('tbody', {}, rows.map((i) => {
    const srcKids = (edited) => [sourceLabel(edited ? { source: 'edited' } : i), weightLabel(i), !edited && i.note ? el('div', { class: 'muted xsmall' }, i.note) : null];
    const src = el('td', { class: 'src' }, srcKids(false));
    const from = weightFrom(i);
    const fromNote = from ? el('div', { class: 'scale-from muted xsmall' }, from) : null;
    const practicalNote = practical[i.index] ? el('div', { class: 'scale-practical muted xsmall' }, practical[i.index]) : null;
    const editable = !i.fixed && i.source !== 'unscaled' && parseQty(i.scaled_quantity) != null;
    let scaledCell;
    if (editable) {
      const box = el('input', { type: 'text', inputmode: 'decimal', class: 'input scale-edit', value: i.scaled_quantity, autocomplete: 'off',
        'aria-label': `Scaled amount of ${i.name}${i.scaled_unit ? ` in ${i.scaled_unit}` : ''}`, size: '6' });
      box.addEventListener('change', () => {
        const v = box.value.trim();
        const n = parseQty(v);
        if (n == null || n <= 0) { box.setAttribute('aria-invalid', 'true'); return; }
        box.removeAttribute('aria-invalid');
        if (v === i.scaled_quantity) edits.delete(i.index); else edits.set(i.index, v);
        setKids(src, srcKids(edits.has(i.index)));
        tr.classList.toggle('is-edited', edits.has(i.index));
        if (practicalNote) practicalNote.hidden = edits.has(i.index); // the advice was for the scaled amount
        paintPreview();
      });
      scaledCell = el('td', { class: 'scaled num-col' }, box, i.scaled_unit ? el('span', { class: 'scale-unit' }, ' ' + i.scaled_unit) : null, fromNote, practicalNote);
    } else {
      scaledCell = el('td', { class: 'scaled num-col' }, qtyText(i.scaled_quantity, i.scaled_unit) || '—', fromNote, practicalNote);
    }
    const tr = el('tr', { class: [i.fixed && 'is-fixed', changed(i) && 'is-changed'], dataset: { index: String(i.index) } },
      el('td', {}, i.name, i.fixed ? el('span', { class: 'muted' }, '  = fixed') : null),
      el('td', { class: 'orig num-col' }, qtyText(i.original_quantity, i.original_unit) || '—'),
      scaledCell, src);
    return tr;
  }));
  const table = el('table', { class: 'table cmp' },
    el('thead', {}, el('tr', {}, el('th', { scope: 'col' }, 'Ingredient'), el('th', { scope: 'col', class: 'num-col' }, 'Original'),
      el('th', { scope: 'col', class: 'num-col' }, 'Scaled'), el('th', { scope: 'col' }, el('span', { class: 'vh' }, 'Source')))),
    tbody);
  paintPreview();

  const servingsText = res.servings != null && res.scaled_servings != null ? ` · ${numText(res.servings)} → ${numText(res.scaled_servings)} servings` : '';
  const kids = [
    el('div', { class: 'scale-result-head' },
      el('h3', { id: headId }, linearBy ? 'Refined with AI' : 'Result'),
      el('span', { class: 'scale-factor num' }, el('span', { 'aria-hidden': 'true' }, '× ' + factorText(res.factor)), vh(`factor ${factorText(res.factor)}`))),
    el('p', { class: 'muted small scale-summary' }, `Linear factor ${Number(res.factor).toPrecision(4)} · mode ${res.mode}${servingsText}${res.fallbacks?.length ? ' · ' + res.fallbacks.length + ' fallback(s) to the heuristic rules' : ''}`),
    reducedText(res) ? el('p', { class: 'small scale-reduced' }, reducedText(res)) : null,
    res.yield_text ? el('p', { class: 'small scale-yield' }, `Yield: ${res.yield_text} `, el('span', { class: 'muted' }, '(suggested by the model)')) : null,
    res.disclaimer ? banner({ kind: 'info', role: null, message: el('span', { class: 'disclaimer' }, res.disclaimer) }) : null,
    res.weights?.disclaimer ? banner({ kind: 'info', role: null, message: el('span', { class: 'disclaimer scale-weight-disclaimer' }, res.weights.disclaimer) }) : null,
  ];
  if (linearBy) {
    const n = rows.filter(changed).length;
    const only = el('input', { type: 'checkbox', class: 'scale-only-changes' });
    only.addEventListener('change', () => table.classList.toggle('only-changes', only.checked));
    kids.push(el('div', { class: 'scale-diff-head' },
      el('p', { class: 'small scale-diff-note' }, n ? `The model changed ${n} of ${rows.length} amounts from the linear result; they are marked.` : 'The model kept every linear amount.'),
      n ? el('label', { class: 'check' }, only, ' Show only changes') : null,
      ctx.back ? button({ label: 'Back to the linear result', variant: 'quiet', size: 'sm', onClick: ctx.back }) : null));
  }
  kids.push(el('div', { class: 'cmp-wrap' }, table));
  const unknown = res.weights?.unknown || [];
  if (unknown.length) {
    const names = unknown.join(', ');
    if (!ctx.lookedUp && ctx.lookup && state.aiOn('smart_scale') && res.weights.lookup_count > 0) {
      const area = el('div', { class: 'scale-refine-out' });
      const btn = button({ label: 'Look up with AI', icon: 'scale', onClick: () => ctx.lookup(btn, area) });
      kids.push(el('div', { class: 'scale-lookup scale-refine stack' },
        el('p', { class: 'small scale-unknown' }, `Not in the weight table, so left as written: ${names}.`),
        el('div', { class: 'btn-row' }, btn), el('p', { class: 'hint' }, LOOKUP_HINT), area));
    } else {
      kids.push(el('p', { class: 'small scale-unknown' }, ctx.lookedUp
        ? `The model could not place ${unknown.length === 1 ? 'this ingredient' : 'these ingredients'}, so ${unknown.length === 1 ? 'it is' : 'they are'} left as written: ${names}.`
        : `Not in the weight table, so left as written: ${names}.`));
    }
  }
  if (!linearBy && ctx.refine && state.aiOn('smart_scale')) {
    const area = el('div', { class: 'scale-refine-out' });
    const btn = button({ label: 'Refine with AI', icon: 'scale', onClick: () => ctx.refine(res, ctx.target, btn, area) });
    kids.push(el('div', { class: 'scale-refine stack' }, ctx.cookNotes || null, el('div', { class: 'btn-row' }, btn), el('p', { class: 'hint scale-refine-hint' }, REFINE_HINT), area));
  }
  kids.push(disclosure({ summary: 'Scaled recipe', body: preview, open: true }));
  if (state.can('add')) {
    kids.push(el('div', { class: 'btn-row' }, button({ label: 'Save as new recipe', icon: 'plus', onClick: () => saveAsNew(r, res, edits) }),
      el('span', { class: 'muted small' }, 'Opens the editor with this version, saved as a variation of the recipe.')));
  }
  return el('section', { class: 'scale-result stack', 'aria-labelledby': headId }, kids);
}

/**
 * Why an AI result's factor is lower than the target's: "Factor reduced to 1.5 because you have
 * 3 eggs." (the amounts from the cook's notes that set it), or ''.
 * @param {object} res the scale response
 * @returns {string}
 */
export function reducedText(res) {
  const hits = (res.constraints_applied || []).filter((h) => h.limiting);
  if (!hits.length || !(Number(res.factor) < Number(res.target?.factor))) return '';
  const what = hits.map((h) => `${qtyText(numText(h.have), h.have_unit)} ${h.name}`);
  return `Factor reduced to ${factorText(res.factor)} because you have ${what.join(' and ')}.`;
}

/**
 * A model note beside a step of the scaled preview, marked as a suggestion.
 * @param {number} n 1-based step number
 * @param {string} text
 * @returns {HTMLParagraphElement}
 */
function stepNote(n, text) {
  return el('p', { class: 'scale-step-note small', dataset: { step: String(n) } },
    el('span', { class: 'scale-step-note-label' }, 'Suggestion'), vh(` for step ${n}`), ': ', text);
}

/**
 * The yield of the scaled copy. A worded yield is scaled only when that is trivial: one number,
 * optionally after a yield word, followed by words without digits ("15 rolls" ×2 → "30 rolls",
 * "Makes 12 cookies" → "Makes 24 cookies"). Anything else ("5-6", "14–16 4-inch pancakes",
 * "about 2 cups") is not rewritten: the copy gets the scaled number of servings and a warning
 * names the original wording, so a wrong yield text is never saved silently. A wording the model
 * suggested (`suggested`, the AI result's `yield_text`) is used as it is, with a warning to check it.
 * @param {{ servings?: number|null, servings_text?: string|null }} r the recipe detail
 * @param {number} f the scale factor
 * @param {string|null} [suggested] the model's scaled yield wording
 * @returns {{ servings: string, servings_text: string|null, warning: string|null }}
 */
export function scaledYield(r, f, suggested = null) {
  const num = (n) => String(+(n * f).toFixed(1));
  const text = r.servings_text != null ? String(r.servings_text).trim() : '';
  const plain = r.servings != null && Number.isFinite(f) ? num(Number(r.servings)) : '';
  const s = suggested != null ? String(suggested).trim() : '';
  if (s) return { servings: plain, servings_text: s, warning: `The yield “${s}” was suggested by the AI model; check the servings before you save.` };
  if (!text || !Number.isFinite(f) || /^\d+(\.\d+)?$/.test(text)) return { servings: plain, servings_text: null, warning: null };
  const m = text.match(/^((?:makes|serves|yields?|yield:)\s+)?(\d+(?:\.\d+)?)(\s+[^\d]*)$/i);
  if (m) return { servings: plain, servings_text: (m[1] || '') + num(Number(m[2])) + m[3], warning: null };
  return { servings: plain, servings_text: null, warning: `The yield “${text}” was not scaled; check the servings before you save.` };
}

/**
 * The scaled `.cook` text with the amounts edited in the Scaled column. Ingredients are written in
 * document order, so each row's token (`name{quantity%unit}`) is looked for after the previous one.
 * @param {string} cook the scaled text from the API
 * @param {object[]} rows the result rows
 * @param {Map<number, string>} edits occurrence index -> amount
 * @returns {{ cook: string, missed: string[] }} `missed`: names whose edit could not be written
 */
export function applyEdits(cook, rows, edits) {
  let text = String(cook || '');
  let from = 0;
  const missed = [];
  for (const i of rows) {
    if (!i.scaled_quantity) continue;
    const token = `${i.name}{${i.scaled_quantity}${i.scaled_unit ? '%' + i.scaled_unit : ''}}`;
    const at = text.indexOf(token, from);
    if (at < 0) { if (edits.has(i.index)) missed.push(i.name); continue; }
    if (edits.has(i.index)) {
      const repl = `${i.name}{${edits.get(i.index)}${i.scaled_unit ? '%' + i.scaled_unit : ''}}`;
      text = text.slice(0, at) + repl + text.slice(at + token.length);
      from = at + repl.length;
    } else {
      from = at + token.length;
    }
  }
  return { cook: text, missed };
}

/**
 * Hand the scaled recipe (with the edited amounts) to the editor ("Save as new recipe"). Step notes
 * and practical amounts are advice on screen only: they are never written into the recipe text. The
 * copy names this recipe as its original (`adapted_from`), so it is saved as a variation; a copy by
 * weight carries the server's text, where each estimated amount keeps the replaced volume as its note.
 */
function saveAsNew(r, res, edits = new Map()) {
  const f = Number(res.factor);
  const byWeight = !!res.weights;
  const y = scaledYield(r, f, res.yield_text);
  // the detail shows `author` as `source` when the file has no source key (as in the editor):
  // that fallback is not a link to copy
  const author = r.author != null ? String(r.author) : '';
  const source = r.source && !(author && r.source === author && r.cook_source && readField(r.cook_source, 'source') == null) ? r.source : '';
  const { cook, missed } = applyEdits(res.cook, res.ingredients || [], edits);
  const warnings = [res.disclaimer, res.weights?.disclaimer, y.warning,
    missed.length ? `Your edited amount of ${missed.join(', ')} could not be written into the recipe text; check it.` : null].filter(Boolean);
  state.setPendingDraft({
    // always scaled: the sheet sends no request without a target
    method: 'scaled', byWeight, scaled: true, sourceLabel: `“${r.title}”`, warnings,
    draft: {
      title: `${res.title || r.title} (scaled${byWeight ? ', by weight' : ''})`,
      body: splitCook(cook), servings: y.servings, servings_text: y.servings_text,
      description: r.description || '', source, author, tags: r.tags || [], categories: r.categories || [],
      // where it came from: the editor saves it as the front matter key `adapted_from` (a variation)
      ...(r.id ? { adapted_from: String(r.id) } : {}),
    },
  });
  navigate(link.add('type'));
}
