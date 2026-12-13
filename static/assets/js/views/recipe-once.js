// Temporary variation (#/r/:id/once/:key): an AI variation made with "Use once" in the Variation
// sheet (views/recipe-variation.js), kept only in this browser (core/once.js) and never saved to
// the collection. `id` is the original's. The draft is rendered by POST /api/recipes/preview
// (nothing is saved) and laid out like the recipe page (views/recipe.js classes, so the page and
// its print look like a recipe): title, description, meta pills, labels, the main picture when the
// draft has one, Ingredients as a checklist, Cookware, Method with timer chips.
//
// Above the recipe a notice says what it is: a variation of <the original, by its current title
// when it can be loaded>, not saved, kept in this browser until <date>; what was asked; the model's
// warnings; and "AI answer, check it".
//
// Actions: Cook (cook mode of the temporary variation, #/r/:id/once/:key/cook), Print, "Save as a
// recipe" (with `can.add`: the draft goes to the new-recipe editor exactly as "Make the variation"
// sends it, with adapted_from; the temporary copy stays until discarded or expired), "Replace the
// original…" (with `can.modify`: views/recipe-once-replace.js, loaded when first used; after a
// save the entry is removed and the original's page opens) and Discard (asks, removes the entry,
// opens the original). Not here: Scale, Ask, pictures.
//
// Ticks, the cook-mode step and timers are keyed by once.onceId(key), never by the original's id.
// An entry that is missing, expired, another user's or made in another browser shows a plain
// empty state with a link to the original. A failed preview (a busy server answers 429 to
// visitors) shows the error with "Try again".

import { el, setKids, uid } from '../core/dom.js';
import { icon } from '../core/icons.js';
import { api } from '../core/api.js';
import { link, setTitle, navigate, reload } from '../core/router.js';
import { renderRecipeBody, recipePictures } from '../core/render.js';
import { picture, pictureButton, openLightbox, GEN_LABEL } from '../core/pictures.js';
import { pageHead, button, banner, errorBanner, loading, skeleton, tag, confirmDialog, toast, emptyState, withModule } from '../core/ui.js';
import * as state from '../core/state.js';
import * as once from '../core/once.js';
import { metaPills, ingredientsPanel, gluePunctuation, HERO_SIZES } from './recipe.js';

const loadReplace = () => import('./recipe-once-replace.js');
const loadVariation = () => import('./recipe-variation.js');

/** Stops listening for session changes. */
let unsubscribe = null;

/**
 * Show a temporary variation.
 * @param {{ main: HTMLElement, params: { id: string, key: string }, query: object, current: () => boolean }} ctx
 */
export async function show(ctx) {
  unsubscribe?.();
  unsubscribe = null;
  const { id, key } = ctx.params;
  const entry = once.get(key);
  if (!entry || entry.recipeId !== id) { gone(ctx, id); return; }
  setKids(ctx.main, el('div', { class: 'page recipe-page' },
    loading('Loading the variation…', skeleton('title'), skeleton('text', { lines: 2 }), skeleton('text', { lines: 6 }))));
  // the original's current title, for the notice (its title then when it cannot be read)
  const original = api('/api/recipes/' + encodeURIComponent(id)).catch(() => null);
  let r;
  try { r = await once.loadRecipe(entry); } catch (e) {
    if (!ctx.current()) return;
    setKids(ctx.main, el('div', { class: 'page stack recipe-page' },
      pageHead({ title: String(entry.draft.title || 'Temporary variation'), back: { href: link.recipe(id), label: 'Back to the original' } }),
      errorBanner(e, ' ', button({ label: 'Try again', size: 'sm', onClick: () => reload() }))));
    return;
  }
  const orig = await original;
  if (!ctx.current()) return;
  setTitle(r.title);
  ctx.main.replaceChildren(page(entry, r, orig));
  // logging in or out changes whose entry this is and what may be done with it
  unsubscribe = state.onSession(() => {
    if (!ctx.current()) { unsubscribe?.(); unsubscribe = null; return; }
    reload();
  });
}

/** Leaving stops listening for session changes. Never blocks navigation. */
export function leave() {
  unsubscribe?.();
  unsubscribe = null;
  return true;
}

/** The entry is not here (discarded, expired, another user's, another browser). */
function gone(ctx, id) {
  setTitle('Variation not found');
  setKids(ctx.main, el('div', { class: 'page recipe-page once-gone' },
    pageHead({ title: 'Variation not found', back: { href: link.recipe(id), label: 'Back to the original' } }),
    emptyState({
      icon: 'variation', title: 'This temporary variation is not in this browser',
      message: 'A temporary variation is kept only in the browser it was made in, for 7 days or until it is discarded. Make a new one from the original recipe.',
      actions: [button({ label: 'Open the original recipe', icon: 'back', variant: 'primary', href: link.recipe(id) })],
    })));
}

/**
 * The whole page.
 * @param {object} entry the store entry
 * @param {object} r the variation as a recipe (once.recipeOf)
 * @param {object|null} orig the original's detail, or null when it could not be read
 */
function page(entry, r, orig) {
  const originalTitle = String((orig && orig.title) || entry.recipeTitle || 'the original recipe');
  const pics = recipePictures(r);
  if (r.image && r.image.generated === true && pics[0] && pics[0].kind === 'main') pics[0] = { ...pics[0], caption: GEN_LABEL };
  const openAt = (i) => openLightbox(pics, i, { title: r.title });
  const openRef = (ref) => openAt(Math.max(0, pics.findIndex((p) => p.ref === ref)));

  const head = pageHead({ title: r.title, titleClass: 'title-xl recipe-title', back: { href: link.recipe(entry.recipeId), label: 'Back to the original' }, lead: r.description || null });
  const labels = (r.categories || []).length || (r.tags || []).length
    ? el('div', { class: 'tags recipe-tags', role: 'list', 'aria-label': 'Categories and tags' }, (r.categories || []).map((c) => tag(c, 'cat', { role: 'listitem' })),
      (r.tags || []).filter((t) => !(r.categories || []).some((c) => c.toLowerCase() === t.toLowerCase())).map((t) => tag(t, 'tag', { role: 'listitem' })))
    : null;
  const parts = [head, metaPills(r), labels, actions(entry, r, originalTitle)];
  const dish = pics.filter((p) => p.kind !== 'step');
  let header;
  if (dish.length) {
    const lead = dish[0];
    const big = el('button', { type: 'button', class: 'pic-btn recipe-hero-btn', 'aria-label': `${lead.alt}, show larger` },
      picture(lead.ref, { alt: lead.alt, lazy: false, priority: 'high', sizes: HERO_SIZES, ratio: '3 / 2', title: r.title, class: 'recipe-hero-pic' }));
    big.addEventListener('click', () => openAt(0));
    const label = lead.kind === 'main' && r.image && r.image.generated === true
      ? el('p', { class: 'recipe-hero-ai muted xsmall' }, icon('info', { size: 'sm' }), el('span', {}, GEN_LABEL)) : null;
    header = el('header', { class: 'recipe-head has-hero once-head' }, el('div', { class: 'recipe-head-text' }, parts), el('div', { class: 'recipe-hero' }, big, label));
  } else {
    header = el('header', { class: 'recipe-head once-head' }, parts);
  }
  return el('article', { class: 'page recipe-page once-page' },
    header,
    notice(entry, originalTitle),
    body(r, openRef));
}

/** What this is: a variation of the original, not saved, until when, what was asked, the warnings. */
function notice(entry, originalTitle) {
  const warnings = (entry.warnings || []).filter((x) => x != null && String(x).trim());
  const instruction = String(entry.instruction || '').trim();
  const b = banner({
    kind: 'warn', role: null,
    title: ['Temporary variation of ', el('a', { href: link.recipe(entry.recipeId) }, originalTitle)],
    message: [
      el('p', {}, `Not saved. It is kept only in this browser until ${once.keptUntilText(entry)}, or until you discard it.`),
      instruction ? el('p', { class: 'once-asked' }, el('span', { class: 'once-asked-label' }, 'You asked: '), instruction) : null,
      entry.model ? el('p', { class: 'muted small' }, `Written by ${entry.model}.`) : null,
      warnings.length ? el('div', { class: 'draft-warnings' }, el('div', { class: 'draft-warnings-title' }, 'Things to check:'), el('ul', {}, warnings.map((x) => el('li', {}, String(x))))) : null,
      el('p', { class: 'ask-note small' }, icon('info'), el('span', {}, 'AI answer, check it. The model can be wrong about amounts, times and safety.')),
    ],
  });
  b.classList.add('once-notice');
  // the details fold up under the title line, which always says what this is; remembered with the entry
  const msg = b.querySelector('.banner-msg');
  msg.id = uid('once-notice');
  const fold = button({ label: 'Hide the details', icon: 'chevron-up', iconOnly: true, variant: 'quiet', size: 'sm', class: 'banner-close once-fold', attrs: { 'aria-controls': msg.id } });
  const set = (folded) => {
    msg.hidden = folded;
    b.classList.toggle('is-folded', folded);
    fold.setAttribute('aria-expanded', String(!folded));
    const label = folded ? 'Show the details' : 'Hide the details';
    fold.setAttribute('aria-label', label);
    fold.title = label;
    const svg = fold.querySelector('svg');
    if (svg) svg.replaceWith(icon(folded ? 'chevron-down' : 'chevron-up'));
  };
  fold.addEventListener('click', () => { const folded = !msg.hidden; set(folded); once.setFolded(entry.key, folded); });
  set(!!entry.folded);
  b.append(fold);
  return b;
}

/** Cook, Print, Save as new, Replace original…, Discard. */
function actions(entry, r, originalTitle) {
  const cook = button({ label: 'Cook', icon: 'cook', variant: 'primary', href: link.onceCook(entry.recipeId, entry.key), class: 'recipe-cook' });
  const print = button({ label: 'Print', icon: 'print', onClick: () => window.print() });
  const save = state.can('add') ? button({ label: 'Save as new', icon: 'plus', class: 'once-save', onClick: () => saveAsRecipe(entry, originalTitle, save) }) : null;
  const replace = state.can('modify') ? button({ label: 'Replace original…', icon: 'edit', class: 'once-replace', onClick: () => withModule(loadReplace, (m) => m.openReplace({
    entry,
    onReplaced: () => {
      once.remove(entry.key);
      state.dataChanged();
      navigate(link.recipe(entry.recipeId));
    },
  }), () => replace.isConnected) }) : null;
  const discard = button({ label: 'Discard', icon: 'trash', variant: 'danger-quiet', class: 'once-discard', onClick: async () => {
    const ok = await confirmDialog({
      title: 'Discard this variation?',
      message: `“${r.title}” is removed from this browser. ${originalTitle === 'the original recipe' ? 'The original recipe' : `“${originalTitle}”`} is not changed.`,
      confirmLabel: 'Discard', danger: true,
    });
    if (!ok || !discard.isConnected) return;
    once.remove(entry.key);
    toast('The variation was discarded.');
    navigate(link.recipe(entry.recipeId));
  } });
  return el('div', { class: 'btn-row recipe-actions once-actions no-print' }, cook, print, save, replace, discard);
}

/** Hand the draft to the new-recipe editor as "Make the variation" does; the entry stays. */
function saveAsRecipe(entry, originalTitle, btn) {
  withModule(loadVariation, (m) => {
    state.setPendingDraft({ draft: entry.draft, method: entry.method, model: entry.model, warnings: entry.warnings,
      sourceLabel: m.variationLabel(originalTitle), variation: true });
    navigate(link.add('type'));
  }, () => btn.isConnected);
}

/** The two-column body, as on the recipe page: Ingredients (checklist) and Cookware beside the Method. */
function body(r, openPicture) {
  const tmp = el('div');
  const parts = renderRecipeBody(r, tmp, { recipeId: r.id, recipeTitle: r.title, checklist: { key: r.id }, openPicture });
  const aside = el('div', { class: 'recipe-aside' });
  if (parts.ingredients) aside.append(ingredientsPanel(parts.ingredients));
  if (parts.cookware) aside.append(parts.cookware);
  const layout = el('div', { class: ['recipe-layout', !aside.children.length && 'is-single'] });
  if (aside.children.length) layout.append(aside);
  layout.append(el('div', { class: 'recipe-main' }, parts.method));
  gluePunctuation(parts.method);
  return layout;
}
