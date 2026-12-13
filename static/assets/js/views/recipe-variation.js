// Make a variation (docs/DRAFTS.md, `source: "variation"`): a sheet opened from the recipe page
// (openVariation(recipe)) or from an answer in the Ask panel (openVariation(recipe, { instruction,
// context }): the question that led to the answer, and the answer as the plan). The user says
// what to change, in their own words or by tapping an example; POST /api/recipes/draft answers a
// draft of a NEW recipe. "Make the variation" hands it to the editor exactly like the Add screens
// hand theirs (state.setPendingDraft, then the new-recipe editor). "Use once" sends the same request
// and keeps the answer only in this browser (core/once.js), then opens it as a temporary, read-only
// recipe (views/recipe-once.js) to cook from without saving it. Nothing is saved here, and the
// original is never changed. While a request runs both buttons wait; closing the sheet or pressing
// Cancel aborts it.
//
// When the recipe has a main picture of its own, the sheet offers "Copy the original main
// picture" (off unless ticked). Ticked, the request sends `copy_image: true` and the draft's
// main picture is that same picture, for both buttons. A picture on another site, or no picture,
// offers nothing.

import { el, setKids, uid } from '../core/dom.js';
import { icon } from '../core/icons.js';
import * as state from '../core/state.js';
import { link, navigate } from '../core/router.js';
import { WriteContract } from '../core/api.js';
import * as once from '../core/once.js';
import { fmtClock } from '../core/format.js';
import { sheet, button, textarea, field, banner, errorBanner } from '../core/ui.js';
import { picture, isPicturePath } from '../core/pictures.js';
import { sendDraft, readAnswer } from './draft-queue.js';

/** The longest instruction the server takes (LLM_MAX_QUESTION_CHARS default, as Ask). */
export const VARIATION_MAX_CHARS = 2000;
/** The longest plan (an Ask answer) the server takes. */
export const VARIATION_MAX_CONTEXT = 8000;

/** Example requests: a tap fills the box. */
export const EXAMPLES = [
  { label: 'Easier on heartburn', text: 'Modify this recipe to minimize heartburn (acid reflux) triggers while keeping it as close as possible to the original flavor and method.' },
  { label: 'Vegetarian', text: 'Make it vegetarian, keeping the texture and seasoning.' },
  { label: 'Less sugar', text: 'Halve the sugar without changing the texture.' },
  { label: 'Dairy-free', text: 'Make it dairy-free.' },
];

/** The words of the editor's notice for a variation of `title` (core/state.js setPendingDraft). */
export const variationLabel = (title) => `“${String(title || 'this recipe').trim()}”`;

/** The request in flight: `{ controller }` or null. Only one at a time. */
let inflight = null;

// variationsOffered() lives in core/state.js: the recipe page asks it without loading this module
export const variationsOffered = state.variationsOffered;

/**
 * Open the Variation sheet for a recipe (the detail object from GET /api/recipes/{id}).
 * @param {object} recipe
 * @param {{ instruction?: string, context?: string }} [prefill] from an Ask answer
 * @returns {ReturnType<typeof sheet>} the sheet controller
 */
export function openVariation(recipe, prefill = {}) {
  const context = typeof prefill.context === 'string' && prefill.context.trim() ? prefill.context.trim().slice(0, VARIATION_MAX_CONTEXT) : null;
  const original = recipe && recipe.image && isPicturePath(recipe.image.path) ? recipe.image : null;
  const area = textarea({ name: 'variation', rows: '5', maxlength: String(VARIATION_MAX_CHARS), class: 'variation-text',
    placeholder: 'e.g. Make it vegetarian, keeping the texture and seasoning.' }, String(prefill.instruction || '').slice(0, VARIATION_MAX_CHARS));
  const examples = el('div', { class: 'suggest-row variation-examples', role: 'group', 'aria-label': 'Examples' },
    el('span', { class: 'suggest-label' }, 'For example:'),
    EXAMPLES.map((x) => {
      const chip = el('button', { type: 'button', class: 'suggest-chip', title: x.text }, icon('plus'), el('span', {}, x.label));
      chip.addEventListener('click', () => { area.value = x.text; area.focus(); });
      return chip;
    }));
  const status = el('div', { class: 'variation-status', 'aria-live': 'polite' });
  const err = el('div', { class: 'variation-error' });
  const go = button({ label: 'Make the variation', icon: 'variation', variant: 'primary', type: 'submit' });
  const useOnce = button({ label: 'Use once', icon: 'cook', class: 'variation-once' });
  // off until ticked: a variation often changes how the dish looks, and the editor can still
  // add a picture afterwards. The same file serves both recipes (a picture path is its hash).
  const hintId = uid('variation-copy');
  const copyBox = original
    ? el('input', { type: 'checkbox', name: 'copy-image', 'aria-describedby': hintId })
    : null;
  const copyBlock = copyBox
    ? el('div', { class: 'variation-copy' },
      el('span', { class: 'variation-copy-pic', 'aria-hidden': 'true' }, picture(original, { alt: '', thumb: true, ratio: '3 / 2', lazy: false })),
      el('div', { class: 'variation-copy-text' },
        el('label', { class: 'check' }, copyBox, el('span', {}, 'Copy the original main picture')),
        el('p', { class: 'hint', id: hintId }, 'The new recipe starts with this picture. You can change or remove it in the editor. Leave this off when the dish will look different.')))
    : null;
  const form = el('form', { class: 'variation-form stack', novalidate: true },
    field({ label: 'What should change?', control: area, hint: 'Say what to change and what to keep. Everything else stays as it is.' }),
    examples,
    copyBlock,
    context ? el('p', { class: 'variation-plan small muted' }, icon('chat', { size: 'sm' }), el('span', {}, 'The answer from Ask is sent along as the plan for the change.')) : null);
  const body = el('div', { class: 'variation stack' },
    el('p', {}, 'An AI model writes a changed version of this recipe as you ask. “Make the variation” opens it in the editor to save as a new recipe. “Use once” shows it to cook from without saving it; it is kept in this browser for 7 days. Either way, this recipe is not changed.'),
    el('p', { class: 'ask-note small' }, icon('info'), el('span', {}, 'AI answer, check it. The model can be wrong about amounts, times and safety.')),
    form);
  const foot = el('div', { class: 'variation-foot' }, status, err, el('div', { class: 'btn-row' }, useOnce, go));
  go.addEventListener('click', (e) => { e.preventDefault(); submit(); });
  useOnce.addEventListener('click', (e) => { e.preventDefault(); submit('once'); });
  form.addEventListener('submit', (e) => { e.preventDefault(); submit(); });
  // both buttons wait while a request runs; the one pressed last takes the focus back after it
  let lastBtn = go;

  /** @param {'editor'|'once'} [mode] where the answer goes */
  async function submit(mode = 'editor') {
    if (inflight) return;
    const instruction = area.value.trim();
    setKids(err);
    if (!instruction) { setKids(err, banner({ kind: 'error', message: 'Say what should change first, or tap an example.' })); area.focus(); return; }
    const payload = { source: 'variation', recipe: recipe.id, instruction };
    if (context) payload.context = context;
    if (copyBox && copyBox.checked) payload.copy_image = true;
    const controller = new AbortController();
    inflight = { controller };
    lastBtn = mode === 'once' ? useOnce : go;
    go.disabled = true; useOnce.disabled = true; area.disabled = true;
    if (copyBox) copyBox.disabled = true;
    examples.querySelectorAll('button').forEach((b) => { b.disabled = true; });
    const t0 = Date.now();
    const clock = el('span', { class: 'draft-clock num', 'aria-hidden': 'true' }, '0:00');
    const cancel = button({ label: 'Cancel', icon: 'close', size: 'sm', onClick: () => controller.abort() });
    setKids(status, el('div', { class: 'draft-status' },
      el('div', { class: 'draft-progress', role: 'progressbar', 'aria-label': 'Working on it' }, el('span')),
      el('div', { class: 'draft-status-row' },
        el('p', { class: 'draft-doing' }, 'An AI model is writing the variation. This can take a minute or two.'),
        el('span', { class: 'draft-elapsed' }, el('span', { class: 'muted small', 'aria-hidden': 'true' }, 'Elapsed '), clock),
        cancel)));
    cancel.focus();
    const tick = setInterval(() => { clock.textContent = fmtClock((Date.now() - t0) / 1000); }, 1000);
    let res = null, error = null;
    try { res = await sendDraft(payload, { signal: controller.signal }); } catch (e) { error = e; }
    clearInterval(tick);
    inflight = null;
    if (!form.isConnected) return;   // the sheet was closed; closing aborted the request
    setKids(status);
    go.disabled = false; useOnce.disabled = false; area.disabled = false;
    if (copyBox) copyBox.disabled = false;
    examples.querySelectorAll('button').forEach((b) => { b.disabled = false; });
    if (error) {
      if (error.aborted) { setKids(status, el('p', { class: 'draft-cancelled' }, 'Cancelled. Your request is still here.')); lastBtn.focus(); return; }
      setKids(err, errorBanner(error));
      area.focus();
      return;
    }
    let answer;
    try { answer = readAnswer(res); } catch (e) { setKids(err, errorBanner(e)); return; }
    if (answer.kind !== 'draft') { setKids(err, errorBanner(new Error('The server sent a list of recipes instead of the variation.'))); return; }
    if (mode === 'once') {
      // kept only in this browser; the temporary view renders it
      const entry = once.add({ recipeId: recipe.id, recipeTitle: recipe.title, revision: WriteContract.revisionOf(recipe), instruction,
        draft: answer.draft, warnings: answer.warnings, method: answer.method, model: answer.model });
      ctl.close();
      navigate(link.once(recipe.id, entry.key));
      return;
    }
    state.setPendingDraft({ draft: answer.draft, method: answer.method, model: answer.model, warnings: answer.warnings, sourceLabel: variationLabel(recipe.title), variation: true });
    ctl.close();
    navigate(link.add('type'));
  }

  const ctl = sheet({
    title: 'Make a variation', class: 'variation-sheet', body, actions: [foot], initialFocus: area,
    onClose: () => { if (inflight) inflight.controller.abort(); },
  });
  return ctl;
}
