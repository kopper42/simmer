// Cook mode (#/r/:id/cook): full screen (the route has no top bar or footer), one step at a time
// in very large type, with the ingredients that step uses beneath it (beside it on wide
// landscape screens), the section name, "Step 3 of 8" and a progress bar. Previous/Next by
// button, arrow keys, Space/PageDown/PageUp and horizontal swipe. "Ingredients" opens the whole
// list as a checklist that shares its ticks with the recipe page. Timer chips start timers in
// the shared dock, and "Start a timer" in the bar (views/timer-new.js, loaded on first use) starts
// one of any length there. Under 400px "Ingredients" is an icon (css/cook-mode.css), so the title
// keeps its room. The screen is kept awake with the Screen Wake Lock API where available
// (core/wake-lock.js, shared with the recipe page's "Keep screen on"; cook mode holds the lock
// whatever that choice is).
// After the last step comes a "Done" screen. Works logged out (reads only).
//
// Amounts by weight: when the recipe page shows weights (core/weights.js, modeFor()), a saved
// recipe is converted first (POST /api/recipes/{id}/scale without a target) and cooked from the
// converted recipe, so the step text and each step's ingredients show the same grams as the page;
// "For this step" and the Ingredients sheet say "by weight". The steps do not change, so neither
// does the remembered step. If the conversion fails, cook mode opens as written and says so in a
// quiet status line under the progress bar until the first move to another step (a toast would
// cover Previous/Next). A temporary variation is always cooked as written.
//
// A temporary variation (#/r/:id/once/:key/cook, core/once.js): the recipe comes from this
// browser's store, rendered by POST /api/recipes/preview, in place of GET /api/recipes/{id}; Exit
// and "Back to the recipe" lead to the temporary view, and the step, the ticks and the timers are
// keyed by once.onceId(key), never by the original's id. An entry that is not here says so, with a
// link to the original.
//
// Read, not written, here (localStorage): simmer-weights, the recipe page's "By weight" toggle.
//
// Kept for this tab (sessionStorage):
//   simmer-cook-step:<recipe id>  the step shown (once-<key> for a temporary variation) (0-based; the step count means the Done screen)
//   simmer-ticks:<recipe id>      ingredient ticks (JSON array of ingredient indexes as strings),
//                                 written by core/render.js ingredientList(), same as the recipe page

import { el, setKids, vh, reducedMotion } from '../core/dom.js';
import { icon } from '../core/icons.js';
import { api, recentRead, recentScale, revalidate } from '../core/api.js';
import { link, setTitle, onRoute } from '../core/router.js';
import { flattenSteps, stepContent, shownIngredients, ingredientList, cookwareList, stepPictureAlt } from '../core/render.js';
import { pictureButton, openLightbox } from '../core/pictures.js';
import { button, sheet, errorBanner, emptyState, loading, skeleton, withModule } from '../core/ui.js';
import { wakeLock } from '../core/wake-lock.js';
import * as once from '../core/once.js';
import { modeFor, convert, weighedRecipe, weightsBody } from '../core/weights.js';

const STEP_KEY = 'simmer-cook-step:';
const SWIPE_MIN_PX = 50;
const loadTimer = () => import('./timer-new.js');

/** The session of the cook screen shown now (listeners and the wake lock), torn down on leaving. */
let session = null;

function readStep(id) {
  try {
    const v = sessionStorage.getItem(STEP_KEY + id);
    return v == null ? null : Number(v);
  } catch { return null; }
}
function writeStep(id, n) { try { sessionStorage.setItem(STEP_KEY + id, String(n)); } catch { /* storage unavailable */ } }
function clearStep(id) { try { sessionStorage.removeItem(STEP_KEY + id); } catch { /* storage unavailable */ } }

/**
 * Notes of the recipe grouped by the step they follow (notes before the first step go with the
 * first step, shown above it). Walks the sections in the same order as flattenSteps().
 * @param {object} r recipe detail
 * @returns {{ lead: string[], after: string[][] }}
 */
function notesByStep(r) {
  const lead = [], after = [];
  let i = -1;
  for (const sec of r.sections || []) for (const item of sec.items || []) {
    if (item.type === 'step') { i += 1; after[i] = []; }
    else if (item.type === 'note' && item.text) (i < 0 ? lead : after[i]).push(item.text);
  }
  return { lead, after };
}

/**
 * Keeps punctuation that follows a timer chip (which never wraps) on the chip's line ("for [10:00]." never leaves the
 * full stop alone on the next line).
 * @param {Array<Node|string>} parts from stepContent()
 * @returns {Array<Node|string>}
 */
function keepPunctuation(parts) {
  const out = [];
  for (let k = 0; k < parts.length; k++) {
    const p = parts[k], next = parts[k + 1];
    const m = p instanceof Element && p.matches('.chip-timer') && typeof next === 'string' ? next.match(/^[.,;:!?)]+/) : null;
    if (!m) { out.push(p); continue; }
    out.push(el('span', { class: 'cook-nowrap' }, p, m[0]));
    parts[k + 1] = next.slice(m[0].length);
  }
  return out.filter((x) => x !== '');
}

/**
 * Leaving cook mode: release the wake lock and stop listening. Never blocks navigation.
 * @param {{ unload?: boolean }} [opts]
 * @returns {true}
 */
export function leave({ unload } = {}) {
  pageAbort?.abort();
  pageAbort = null;
  shownCook = null;
  freshNext = null;
  if (!unload) teardown();
  return true;
}

/** Cancels the requests of the cook mode shown now (the recipe, its amounts by weight). */
let pageAbort = null;

/** How long a recipe (and its conversion by weight) read before is cooked from at once (ms). */
const HANDOFF_MS = 30_000;
/** The recipe address show() painted, until leave() (a second show() is a reload). */
let shownCook = null;
/** A newer answer of the recipe for the next show(): `{ path, data, text }` (see refreshFrom). */
let freshNext = null;

/**
 * Cook mode shown from a recipe read before, when the server's answer (`again`) comes: a different
 * recipe draws cook mode again from the new answer (the step shown is kept: it is in
 * sessionStorage); an error leaves the screen as it is.
 */
async function refreshFrom(ctx, path, again, text) {
  let fresh;
  try { fresh = await again; } catch { return; }
  if (!ctx.current() || fresh.text === text || !fresh.data) return;
  freshNext = { path, data: fresh.data, text: fresh.text };
  const heading = document.activeElement instanceof HTMLElement && document.activeElement.matches('.cook-recipe');
  await show(ctx);
  if (heading && ctx.current()) ctx.main.querySelector('.cook-recipe')?.focus({ preventScroll: true });
}

/**
 * How wide a step's picture is shown (css/cook-mode.css): about 300px on phones (220px high at
 * 4:3), the side column (at most about 420px) on wide and landscape screens. With it the browser
 * takes the thumbnail where that is sharp enough.
 */
const COOK_PIC_SIZES = '(orientation: landscape) and (min-width: 700px) 420px, (min-width: 1200px) 420px, 300px';

function teardown() {
  if (!session) return;
  const s = session;
  session = null;
  for (const off of s.offs) { try { off(); } catch { /* ignore */ } }
  if (s.lock) s.lock.release();
  if (s.sheet && s.sheet.isOpen()) s.sheet.close();
}

/** The small top bar: Exit (back to the recipe), the recipe title as the page heading, extras. */
function topBar(exitHref, title, ...end) {
  const exit = button({ label: 'Exit', icon: 'close', variant: 'quiet', size: 'sm', href: exitHref, class: 'cook-exit' });
  return el('header', { class: 'cook-top' }, exit, el('h1', { class: 'cook-recipe', tabindex: '-1' }, title), el('div', { class: 'cook-top-end' }, end));
}

/**
 * Show cook mode for ctx.params.id.
 * @param {{ main: HTMLElement, params: { id: string }, query: object, current: () => boolean }} ctx
 */
export async function show(ctx) {
  teardown();
  const key = ctx.params.key || null;
  const exitHref = key ? link.once(ctx.params.id, key) : link.recipe(ctx.params.id);
  const path = '/api/recipes/' + encodeURIComponent(ctx.params.id);
  // opened from the recipe page (or shown again after leaving) within HANDOFF_MS of reading the
  // recipe, with nothing changed here since: cooked at once from what was read (and from the
  // page's conversion by weight, when it is the one wanted), while the recipe is asked for again
  // behind it; a different answer draws cook mode again. Shown again without leaving (a reload of
  // the route, "Try again"): asked afresh.
  const handed = freshNext && freshNext.path === path ? freshNext : null;
  freshNext = null;
  const reshow = shownCook === path;
  shownCook = path;
  const cached = key ? null : handed ? { data: handed.data, text: handed.text, fresh: true } : reshow ? null : recentRead(path, HANDOFF_MS);
  const root = el('div', { class: 'cook' });
  setKids(ctx.main, root);
  if (!cached) setKids(root, topBar(exitHref, 'Cook mode'), el('div', { class: 'cook-body' }, loading('Loading recipe…', skeleton('title'), skeleton('text', { lines: 4 }))));

  let r;
  pageAbort?.abort();
  const ac = new AbortController();
  pageAbort = ac;
  const signal = ac.signal;
  const again = cached && !cached.fresh ? revalidate(path, { signal }) : null;
  again?.catch(() => { /* followed below */ });
  const entry = key ? once.get(key) : null;
  if (key && (!entry || entry.recipeId !== ctx.params.id)) {
    const original = link.recipe(ctx.params.id);
    setKids(root, topBar(original, 'Cook mode'), el('div', { class: 'cook-body cook-message' }, emptyState({
      icon: 'variation', title: 'This temporary variation is not in this browser',
      message: 'A temporary variation is kept only in the browser it was made in, for 7 days or until it is discarded.',
      actions: [button({ label: 'Open the original recipe', icon: 'back', variant: 'primary', href: original })],
    })));
    return;
  }
  if (cached) r = cached.data;
  else {
    try { r = entry ? await once.loadRecipe(entry) : await api(path, { signal }); } catch (e) {
      if (!ctx.current() || (e && e.aborted)) return;
      setKids(root, topBar(exitHref, 'Cook mode'), el('div', { class: 'cook-body cook-message' },
        errorBanner(e, button({ label: 'Try again', onClick: () => show(ctx) }))));
      return;
    }
  }
  if (!ctx.current()) return;
  // amounts by weight, as the recipe page shows them; a failed conversion never stops the cooking
  let byWeight = false, weightFailed = false;
  const what = entry ? 'off' : modeFor(r);
  if (what !== 'off') {
    // the recipe page's conversion of a moment ago, when it was asked for in the same way
    const kept = cached && !cached.fresh ? recentScale('/api/recipes/' + encodeURIComponent(r.id) + '/scale', { mode: 'linear', ...weightsBody(what) }, HANDOFF_MS) : null;
    if (kept) {
      r = weighedRecipe(r, kept);
      byWeight = true;
    } else {
      if (!root.firstChild) setKids(root, topBar(exitHref, 'Cook mode'), el('div', { class: 'cook-body' }, loading('Loading recipe…', skeleton('title'), skeleton('text', { lines: 4 }))));
      try {
        const res = await convert(r.id, { what, signal });
        r = weighedRecipe(r, res);
        byWeight = true;
      } catch { weightFailed = true; }
      if (!ctx.current()) return;
    }
  }
  if (again) refreshFrom(ctx, path, again, cached.text);
  setTitle('Cook: ' + r.title);

  const steps = flattenSteps(r);
  if (!steps.length) {
    setKids(root, topBar(exitHref, r.title), el('div', { class: 'cook-body cook-message' }, emptyState({
      icon: 'book', title: 'No steps to cook yet',
      message: 'This recipe has no method steps, so there is nothing to walk through here.',
      actions: [button({ label: 'Back to the recipe', icon: 'back', variant: 'primary', href: exitHref })],
    })));
    return;
  }

  const s = { offs: [], lock: null, sheet: null };
  session = s;
  const total = steps.length;
  const notes = notesByStep(r);
  const shown = shownIngredients(r.ingredients);
  let at = readStep(r.id);
  if (!Number.isInteger(at) || at < 0 || at > total) at = 0;

  // ---- the parts ----
  const awake = el('span', { class: 'cook-awake', hidden: true, 'data-testid': 'wake-indicator' }, icon('eye', { size: 'sm' }), 'Screen stays on');
  // the name stays in aria-label and title where the label is hidden (under 400px)
  const ingBtn = shown.length ? button({ label: 'Ingredients', icon: 'list', class: 'cook-ings-btn', onClick: openIngredients, attrs: { 'aria-label': 'Ingredients', title: 'Ingredients' } }) : null;
  const timerBtn = button({ label: 'Start a timer', icon: 'timer', iconOnly: true, variant: 'quiet', class: 'cook-timer-btn',
    onClick: () => withModule(loadTimer, (m) => m.openTimerDialog(), () => session === s) });
  const exitLink = button({ label: 'Exit', icon: 'close', variant: 'quiet', size: 'sm', href: exitHref, class: 'cook-exit' });
  exitLink.addEventListener('click', () => { if (at === total) clearStep(r.id); });
  const top = el('header', { class: 'cook-top' }, exitLink, el('h1', { class: 'cook-recipe', tabindex: '-1' }, r.title), el('div', { class: 'cook-top-end' }, timerBtn, ingBtn));

  const where = el('span', { class: 'cook-section' });
  const count = el('span', { class: 'cook-count' });
  const fill = el('div', { class: 'cook-progress-fill' });
  const bar = el('div', { class: 'cook-progress-track', role: 'progressbar', 'aria-label': 'Progress', 'aria-valuemin': '0', 'aria-valuemax': String(total) }, fill);
  const progress = el('div', { class: 'cook-progress' },
    el('div', { class: 'cook-where' }, el('div', { class: 'cook-where-text' }, where, count), awake), bar);

  const stage = el('div', { class: 'cook-stage', 'data-testid': 'cook-stage' });
  const live = el('div', { class: 'vh', 'aria-live': 'polite', 'aria-atomic': 'true' });

  const prevBtn = button({ label: 'Previous', icon: 'chevron-left', size: 'lg', class: 'cook-prev', onClick: () => go(at - 1) });
  const nextLabel = el('span', {}, 'Next');
  const nextBtn = el('button', { type: 'button', class: 'btn btn-primary btn-lg cook-next' }, nextLabel, icon('chevron-right'));
  nextBtn.addEventListener('click', () => go(at + 1));
  const nav = el('nav', { class: 'cook-nav', 'aria-label': 'Steps' }, prevBtn, nextBtn);

  // said once: gone at the first move to another step
  let weightNote = weightFailed ? el('p', { class: 'cook-weight-note', role: 'status' }, 'The amounts by weight could not be worked out, so they are as written.') : null;
  setKids(root, top, progress, weightNote, stage, nav, live);

  // ---- painting one step (or the Done screen) ----
  function stepView(i) {
    const step = steps[i];
    const ings = shownIngredients(step.ingredients);
    const text = el('p', { class: 'cook-text' }, keepPunctuation(stepContent(step, { recipeId: r.id, recipeTitle: r.title })));
    const noteEl = (t) => el('div', { class: 'note cook-note', role: 'note' }, t);
    const main = el('div', { class: 'cook-step-main' },
      i === 0 ? notes.lead.map(noteEl) : null,
      text,
      (notes.after[i] || []).map(noteEl));
    const ingBox = ings.length
      ? el('section', { class: 'cook-step-ings', 'aria-labelledby': 'cook-ings-h' },
        el('div', { class: 'cook-ings-head' },
          el('h2', { class: 'cook-ings-title', id: 'cook-ings-h' }, 'For this step'),
          byWeight ? el('span', { class: 'cook-ings-by' }, 'by weight') : null),
        ingredientList(ings))
      : null;
    // the step's pictures: under the text on phones (limited height), beside it on wide
    // landscape screens, above the ingredients; tapping one opens it large. Only the step on
    // screen is drawn, so its pictures load at once (lazy loading would wait for a layout pass)
    const imgs = step.images || [];
    const items = imgs.map((ref, k) => ({ ref, alt: stepPictureAlt(step.number, k, imgs.length), caption: stepPictureAlt(step.number, k, imgs.length) }));
    const picBox = imgs.length
      ? el('div', { class: ['cook-step-pics', imgs.length > 1 && 'is-many'] }, items.map((it, k) => pictureButton(it.ref, {
        alt: it.alt, thumb: false, lazy: false, ratio: '4 / 3', class: 'cook-pic', sizes: COOK_PIC_SIZES, onOpen: () => openLightbox(items, k, { title: r.title }),
      })))
      : null;
    const side = picBox ? el('div', { class: 'cook-step-side' }, picBox, ingBox) : ingBox;
    return el('article', { class: ['cook-step', side && 'has-ings', picBox && 'has-pics'], 'aria-label': `Step ${step.number} of ${total}` }, main, side);
  }

  function doneView() {
    return el('article', { class: 'cook-done', 'aria-labelledby': 'cook-done-h' },
      el('div', { class: 'cook-done-icon' }, icon('check-circle', { size: 'xl' })),
      el('h2', { id: 'cook-done-h', class: 'cook-done-title', tabindex: '-1' }, 'Done'),
      el('p', { class: 'cook-done-text' }, `That was the last step of ${r.title}. Enjoy your meal.`),
      el('div', { class: 'btn-row cook-done-actions' },
        (() => { const b = button({ label: 'Back to the recipe', icon: 'back', variant: 'primary', size: 'lg', href: exitHref }); b.addEventListener('click', () => clearStep(r.id)); return b; })(),
        button({ label: 'Start again', icon: 'refresh', size: 'lg', onClick: () => go(0) })));
  }

  function paint(dir) {
    const done = at === total;
    const view = done ? doneView() : stepView(at);
    if (dir && !reducedMotion()) view.classList.add(dir > 0 ? 'is-enter-next' : 'is-enter-prev');
    setKids(stage, view);
    stage.scrollTop = 0;
    root.classList.toggle('is-done', done);
    const n = done ? total : at + 1;
    where.textContent = done ? '' : (steps[at].section || '');
    where.hidden = done || !steps[at].section;
    count.textContent = done ? `All ${total} steps done` : `Step ${n} of ${total}`;
    bar.setAttribute('aria-valuenow', String(done ? total : at + 1));
    bar.setAttribute('aria-valuetext', count.textContent);
    fill.style.setProperty('--cook-progress', String((done ? total : at + 1) / total));
    prevBtn.disabled = at === 0;
    nextBtn.hidden = done;
    nextLabel.textContent = at === total - 1 ? 'Finish' : 'Next';
    nextBtn.replaceChild(icon(at === total - 1 ? 'check' : 'chevron-right'), nextBtn.lastChild);
    live.textContent = done ? `Done. That was the last step of ${r.title}.` : `Step ${n} of ${total}${steps[at].section ? ', ' + steps[at].section : ''}. ${plain(steps[at])}`;
  }
  const plain = (step) => step.segments.map((g) => (g.type === 'text' ? g.text
    : g.type === 'timer' ? [g.name, [g.quantity, g.unit].filter(Boolean).join(' ')].filter(Boolean).join(' ')
      : [g.type === 'ingredient' ? [g.quantity ? String(g.quantity).replace(/^=\s*/, '') : null, g.unit].filter(Boolean).join(' ') : null, g.name].filter(Boolean).join(' '))).join('');

  function go(i) {
    if (session !== s) return;
    const to = Math.max(0, Math.min(total, i));
    if (to === at) return;
    const dir = to > at ? 1 : -1;
    const hadFocus = root.contains(document.activeElement) ? document.activeElement : null;
    at = to;
    writeStep(r.id, at);
    if (weightNote) { weightNote.remove(); weightNote = null; }
    paint(dir);
    // keep the keyboard user's place when the focused control goes away or is disabled
    if (hadFocus && (!hadFocus.isConnected || hadFocus.disabled || hadFocus.hidden)) {
      if (at === total) stage.querySelector('#cook-done-h')?.focus({ preventScroll: true });
      else nextBtn.focus({ preventScroll: true });
    }
  }

  function openIngredients() {
    const body = [byWeight ? el('p', { class: 'cook-sheet-by muted small' }, 'Amounts by weight, as on the recipe page.') : null,
      ingredientList(shown, { checklist: { key: r.id } })].filter(Boolean);
    if (r.cookware && r.cookware.length) body.push(el('h3', { class: 'cook-sheet-sub' }, 'Cookware'), cookwareList(r.cookware));
    s.sheet = sheet({ title: 'Ingredients', body, class: 'cook-sheet' });
  }

  // ---- keys ----
  const onKey = (e) => {
    if (session !== s || e.defaultPrevented || e.ctrlKey || e.metaKey || e.altKey) return;
    const t = e.target;
    if (t && t.closest && (t.closest('dialog') || t.closest('input, textarea, select, [contenteditable]'))) return;
    if (document.querySelector('dialog[open]')) return;
    const onControl = t && t.closest && t.closest('button, a, summary');
    let d = 0;
    if (e.key === 'ArrowRight' || e.key === 'PageDown') d = 1;
    else if (e.key === 'ArrowLeft' || e.key === 'PageUp') d = -1;
    else if (e.key === ' ' && !onControl) d = e.shiftKey ? -1 : 1;
    if (!d) return;
    if (t && t.closest && t.closest('#timer-dock') && e.key.startsWith('Arrow')) return;
    e.preventDefault();
    go(at + d);
  };
  document.addEventListener('keydown', onKey);
  s.offs.push(() => document.removeEventListener('keydown', onKey));

  // ---- swipe (touch and pen; a mouse drag selects text as usual) ----
  let start = null;
  stage.addEventListener('pointerdown', (e) => {
    start = e.pointerType === 'mouse' || !e.isPrimary ? null : { x: e.clientX, y: e.clientY, id: e.pointerId };
  });
  stage.addEventListener('pointerup', (e) => {
    if (!start || e.pointerId !== start.id) return;
    const dx = e.clientX - start.x, dy = e.clientY - start.y;
    start = null;
    if (Math.abs(dx) >= SWIPE_MIN_PX && Math.abs(dx) > 1.5 * Math.abs(dy)) go(at + (dx < 0 ? 1 : -1));
  });
  stage.addEventListener('pointercancel', () => { start = null; });

  // ---- leaving: the router fires onRoute after every navigation ----
  s.offs.push(onRoute(() => { if (!ctx.current()) teardown(); }));

  paint(0);
  s.lock = wakeLock((held) => { awake.hidden = !held; });
}
