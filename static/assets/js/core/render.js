// Shared recipe rendering, used by the recipe page, cook mode, the scale result and the editor
// preview, so a recipe looks the same everywhere: ingredient list (optionally a checklist),
// cookware, the method with sections, step numbers continuing across sections, notes, and inline
// chips for ingredients, cookware and timers (a timer chip starts timers.start()). An ingredient
// that is a reference to another recipe (`@./danish-dough{1%batch}`, docs/RECIPE_WARNINGS.md
// "References") shows the target recipe's title as a link to it, in the list and in the steps; a
// reference that names no recipe shows its path as plain text.
// Everything from the recipe is inserted as text.

import { el, setKids, vh } from './dom.js';
import { icon } from './icons.js';
import { qtyText, mins, shortSha, fmtDateTime } from './format.js';
import * as timers from './timers.js';
import { banner } from './ui.js';
import { link } from './router.js';
import { pictureButton, openLightbox } from './pictures.js';

/**
 * @typedef {Object} RenderContext
 * @property {string|null} [recipeId]     used in timer keys and the dock label
 * @property {string|null} [recipeTitle]  shown in the timer dock
 * @property {number} [headingLevel=2]    level of "Ingredients"/"Cookware"/"Method"; sections get one more
 * @property {false|{ key: string }} [checklist]  ingredient checklist; ticks kept per key in sessionStorage
 * @property {boolean} [pictures=true]     show step pictures (a step's `images`)
 * @property {(ingredient: object) => Node|null} [ingredientAction]  a control at the end of each
 *   ingredient row (the recipe page's Substitute button); see ingredientList
 * @property {(ref: object) => void} [openPicture]  opens a step picture (the recipe page's lightbox
 *   over all of the recipe's pictures); without it a step picture opens a lightbox of its step
 */

/**
 * The ingredients to list: everything except hidden ones ("-") and re-uses of an ingredient
 * already listed ("&": Cooklang's `@&flour{}` means "the flour from before", so listing it would
 * count it twice). References to other recipes (`@./danish-dough{}`) are listed like any other
 * ingredient; one written `@&./danish-dough{}` is a re-use and is not.
 * @param {Array<object>} ingredients
 * @returns {Array<object>}
 */
export function shownIngredients(ingredients) {
  return (ingredients || []).filter((i) => !i.modifiers?.includes('&') && !i.modifiers?.includes('-'));
}

/**
 * The recipe a reference ingredient points to (`reference` from the API: `{ path, id, slug,
 * title }`), or null for an ordinary ingredient and for a reference that names no recipe.
 * @param {object|null|undefined} i an ingredient from the API
 * @returns {{ id: string, title: string }|null}
 */
export function referenceTarget(i) {
  const t = i && i.reference;
  return t && t.id && t.title ? t : null;
}

/**
 * The name to substitute: a reference to another recipe by that recipe's title, else the
 * ingredient's name; '' when there is none.
 * @param {object} i an ingredient from the API
 * @returns {string}
 */
export function swapName(i) {
  const t = referenceTarget(i);
  return String((t ? t.title : i && i.name) || '').trim();
}

/**
 * The name of an ingredient as a node: the target recipe's title as a link for a reference that
 * resolves (`a.ing-ref`), otherwise the name as written (an unresolved reference keeps its path).
 * @param {object} i an ingredient from the API
 * @param {string} cls class of the plain name
 * @returns {Node}
 */
function ingredientName(i, cls) {
  const t = referenceTarget(i);
  if (t) return el('a', { class: [cls, 'ing-ref'], href: link.recipe(t.id), dataset: { refPath: t.path } }, t.title);
  return cls ? el('span', { class: cls }, i.name) : document.createTextNode(i.name);
}

/** The title of an estimated weight: what it rests on. */
const ESTIMATE_TITLE = 'Estimated from the volume; the real weight depends on how the cup is filled.';

/**
 * Whether an ingredient's amount was converted to a weight (amounts by weight, core/weights.js
 * `weighedRecipe`): its `weight` names the amount it replaced.
 * @param {object|null|undefined} i
 * @returns {boolean}
 */
const converted = (i) => !!(i && i.weight && i.weight.from_quantity != null);

/**
 * The weight of an ingredient in each brand, for a name whose weight depends on the brand (plain
 * kosher salt; `weight.reason` `depends_on_brand`, `weight.by_brand`): "by brand: Diamond Crystal
 * ≈ 5.6 g · Morton ≈ 9.6 g"; '' when there is none.
 * @param {{ weight?: { by_brand?: Array<{ brand: string, quantity: string, unit: string }> } }|null|undefined} i
 * @returns {string}
 */
export function brandText(i) {
  const list = i && i.weight && Array.isArray(i.weight.by_brand) ? i.weight.by_brand : [];
  if (!list.length) return '';
  return 'by brand: ' + list.map((b) => `${b.brand} ≈ ${b.quantity} ${b.unit}`).join(' · ');
}

/**
 * "≈" before an estimated weight: shown, not read; screen readers hear "about".
 * @returns {Node[]}
 */
const approx = () => [el('span', { class: 'ing-approx', 'aria-hidden': 'true' }, '≈'), vh('about ')];

/**
 * The text of one ingredient line as nodes: amount (bold, tabular; title "fixed quantity, not
 * scaled" for fixed ones), name (a link for a reference to another recipe), note in brackets,
 * "– optional". An amount converted to a weight (the ingredient's `weight`, core/weights.js) ends
 * the row with the amount it replaced ("from 2 cups", `.ing-from`); an estimate also gets "≈"
 * before the amount (read as "about"). One whose weight depends on the brand stays as written and
 * ends with the weight in each brand (`brandText`, `.ing-from.ing-brands`). An ingredient without
 * `weight` is unchanged.
 * @param {object} i an ingredient from the API
 * @returns {Node[]}
 */
export function ingredientText(i) {
  const conv = converted(i);
  const est = conv && i.weight.estimate === true;
  return [
    i.quantity ? el('span', { class: ['qty', est && 'is-estimate'], title: i.fixed ? 'fixed quantity, not scaled' : est ? ESTIMATE_TITLE : null },
      est ? approx() : null, qtyText(i.quantity, i.unit) + ' ') : null,
    ingredientName(i, 'ing-name'),
    i.note ? el('span', { class: 'ing-note' }, ` (${i.note})`) : null,
    i.modifiers?.includes('?') ? el('span', { class: 'ing-opt' }, ' – optional') : null,
    conv ? el('span', { class: 'ing-from' }, ` from ${qtyText(i.weight.from_quantity, i.weight.from_unit)}`) : null,
    !conv && brandText(i) ? el('span', { class: 'ing-from ing-brands' }, ` ${brandText(i)}`) : null,
  ].filter(Boolean);
}

/**
 * The ingredient list (`ul.ingredients > li.ingredient`). With `checklist: { key }` every line is
 * a checkbox; ticks are remembered for that key in this tab's sessionStorage. With `action`, the
 * node it returns for an ingredient (null for none) goes at the end of that row, as a sibling of
 * the checklist's `<label>` so using it never ticks the box; such a row is `li.has-action`.
 * @param {Array<object>} ingredients (already filtered; see shownIngredients)
 * @param {{ checklist?: false|{ key: string }, action?: ((ingredient: object) => Node|null)|null }} [opts]
 * @returns {HTMLUListElement}
 */
export function ingredientList(ingredients, opts = {}) {
  const ck = opts.checklist;
  const storeKey = ck ? 'simmer-ticks:' + ck.key : null;
  let ticked = new Set();
  if (storeKey) { try { ticked = new Set(JSON.parse(sessionStorage.getItem(storeKey) || '[]')); } catch { /* none */ } }
  const saveTicks = () => { try { sessionStorage.setItem(storeKey, JSON.stringify([...ticked])); } catch { /* storage unavailable */ } };
  return el('ul', { class: ['ingredients', ck && 'checklist'] }, ingredients.map((i, n) => {
    const id = String(i.index ?? n);
    const act = opts.action ? opts.action(i) : null;
    const cls = ['ingredient', act && 'has-action'];
    if (!ck) return el('li', { class: cls, dataset: { index: id } }, act ? el('span', { class: 'ing-text' }, ingredientText(i)) : ingredientText(i), act);
    const box = el('input', { type: 'checkbox', checked: ticked.has(id) });
    box.addEventListener('change', () => { if (box.checked) ticked.add(id); else ticked.delete(id); saveTicks(); });
    return el('li', { class: cls, dataset: { index: id } }, el('label', {}, box, el('span', { class: 'ing-text' }, ingredientText(i))), act);
  }));
}

/**
 * The cookware list (`ul.cookware-list` of cookware chips).
 * @param {Array<{ name: string }>} cookware
 * @returns {HTMLUListElement}
 */
export function cookwareList(cookware) {
  return el('ul', { class: 'cookware-list' }, (cookware || []).map((c) => el('li', {}, el('span', { class: 'chip chip-cw' }, c.name))));
}

/**
 * A timer chip: a button that starts (then pauses/resumes, then resets) a timer in the dock.
 * Without a duration it is shown disabled. `ctx.key` must be unique per chip in a recipe.
 * @param {object} seg a timer segment ({ name, quantity, unit, seconds })
 * @param {{ key: string, label?: string, recipeId?: string|null, recipeTitle?: string|null }} ctx
 * @returns {HTMLButtonElement}
 */
export function timerChip(seg, ctx) {
  const amount = seg.quantity ? qtyText(seg.quantity, seg.unit) : 'timer';
  const text = (seg.name ? seg.name + ' · ' : '') + amount;
  const b = el('button', { type: 'button', class: 'chip chip-timer', dataset: { text } }, icon('timer'), el('span', { class: 'chip-label' }, text));
  if (!seg.seconds) {
    b.disabled = true;
    b.title = 'No duration';
    return b;
  }
  b.dataset.timerKey = ctx.key;
  b.title = `Start a ${amount} timer`;
  b.addEventListener('click', () => {
    const t = timers.byKey(ctx.key);
    if (!t) timers.start({ seconds: seg.seconds, label: ctx.label || seg.name || 'Timer', recipeId: ctx.recipeId ?? null, recipeTitle: ctx.recipeTitle ?? null, key: ctx.key });
    else if (t.state === 'done') timers.cancel(t.id);
    else timers.toggle(t.id);
  });
  timers.paintChip(b);
  return b;
}

/**
 * One step segment as a node: text, ingredient chip (amount + name, note as title; a reference
 * to another recipe names it with a link inside the chip), cookware chip or timer chip.
 * @param {object} seg
 * @param {{ key: string, label?: string, recipeId?: string|null, recipeTitle?: string|null, ingredient?: object|null }} ctx
 *   timer context (see timerChip); `ingredient` is the recipe's ingredient for an ingredient segment
 *   (`r.ingredients[seg.index]`), which carries the `reference`
 * @returns {Node|string|null}
 */
export function segment(seg, ctx) {
  switch (seg.type) {
    case 'text': return seg.text;
    case 'ingredient': {
      // the amount is its own span so it never breaks inside ("2 | tbsp"); the text stays "2 tbsp olive oil"
      const q = seg.quantity ? qtyText(seg.quantity, seg.unit) : '';
      const ing = ctx && ctx.ingredient && ctx.ingredient.index === seg.index ? ctx.ingredient : null;
      const ref = referenceTarget(ing);
      // an estimated weight (amounts by weight) gets "≈" as in the list
      const est = q && converted(ing) && ing.weight.estimate === true;
      return el('span', { class: ['chip', 'chip-ing', ref && 'chip-ref'], title: seg.note || null },
        q ? el('span', { class: 'chip-qty' }, est ? approx() : null, q) : null, q ? ' ' : null, ref ? ingredientName(ing, null) : seg.name);
    }
    case 'cookware': return el('span', { class: 'chip chip-cw' }, seg.name);
    case 'timer': return timerChip(seg, ctx);
    default: return null;
  }
}

/**
 * The pictures of every step, by position: the API carries them on the flat `steps[]` list
 * (`steps[n].images`, docs/IMAGES.md), not on the section items; position n is the n-th step
 * item across all sections, the same order `sections` uses.
 * @param {object} r recipe detail or preview
 * @returns {object[][]}
 */
export const stepImages = (r) => (r.steps || []).map((s) => (s && Array.isArray(s.images) ? s.images : []));

/**
 * Every step in order, numbered across sections, with what cook mode needs:
 * `{ number, section, sectionIndex, itemIndex, segments, ingredients, timers }` where
 * `ingredients` are the recipe's ingredient objects used in the step (by segment index).
 * @param {object} r recipe detail
 * @returns {Array<{ number: number, section: string|null, sectionIndex: number, itemIndex: number, segments: object[], ingredients: object[], timers: object[], images: object[] }>}
 */
export function flattenSteps(r) {
  const out = [];
  const pics = stepImages(r);
  let n = 0;
  (r.sections || []).forEach((sec, si) => (sec.items || []).forEach((item, ii) => {
    if (item.type !== 'step') return;
    n += 1;
    const segs = item.segments || [];
    out.push({
      number: n, section: sec.name || null, sectionIndex: si, itemIndex: ii, segments: segs,
      ingredients: segs.filter((s) => s.type === 'ingredient').map((s) => (r.ingredients || [])[s.index] || s),
      timers: segs.filter((s) => s.type === 'timer'),
      images: pics[n - 1] || [],
    });
  }));
  return out;
}

/**
 * The segments of one step as nodes (chips included), for cook mode.
 * @param {{ segments: object[], number: number, sectionIndex: number, itemIndex: number, ingredients?: object[] }} step from flattenSteps
 * @param {{ recipeId?: string|null, recipeTitle?: string|null, ingredients?: object[] }} ctx `ingredients`: the
 *   recipe's ingredient list, used when the step has none of its own
 * @returns {Array<Node|string>}
 */
export function stepContent(step, ctx = {}) {
  // the recipe's ingredient objects (they carry `reference`): the step's own (flattenSteps) or the recipe's, by index
  const own = step.ingredients ? new Map(step.ingredients.filter((i) => i && i.index != null).map((i) => [i.index, i])) : null;
  const ingredientOf = (idx) => (own ? own.get(idx) : (ctx.ingredients || [])[idx]) || null;
  return step.segments.map((seg, k) => segment(seg, {
    key: `${ctx.recipeId || 'preview'}:${step.sectionIndex}:${step.itemIndex}:${k}`,
    label: seg.name || `Step ${step.number}`, recipeId: ctx.recipeId, recipeTitle: ctx.recipeTitle,
    ingredient: seg.type === 'ingredient' ? ingredientOf(seg.index) : null,
  })).filter((x) => x != null);
}

/**
 * The method: section headings (`h3.method-section-title` by default), numbered steps (`ol.steps`
 * whose `start` continues across sections) and notes (`div.note`).
 * @param {object} r recipe detail (uses `sections`)
 * @param {RenderContext} [ctx]
 * @returns {HTMLDivElement}
 */
export function method(r, ctx = {}) {
  const level = Math.min(6, (ctx.headingLevel || 2) + 1);
  const box = el('div', { class: 'method recipe-text' });
  let ol = null, n = 0;
  const stepPics = stepImages(r);
  (r.sections || []).forEach((sec, si) => {
    if (sec.name) { box.append(el('h' + level, { class: 'method-section-title' }, sec.name)); ol = null; }
    (sec.items || []).forEach((item, ii) => {
      if (item.type === 'step') {
        if (!ol) { ol = el('ol', { class: 'steps', start: String(n + 1) }); box.append(ol); }
        n += 1;
        const content = stepContent({ segments: item.segments || [], number: n, sectionIndex: si, itemIndex: ii }, { ...ctx, ingredients: r.ingredients });
        const own = stepPics[n - 1] || [];
        const pics = ctx.pictures !== false && own.length ? own : null;
        // a step with pictures: the text, then its pictures (beside it on wide screens); a step
        // without keeps the plain markup
        ol.append(pics
          ? el('li', { class: 'has-pics' }, el('div', { class: 'step-row' }, el('div', { class: 'step-text' }, content), stepPictures(pics, n, ctx)))
          : el('li', {}, content));
      } else if (item.type === 'note') {
        ol = null;
        box.append(el('div', { class: 'note', role: 'note' }, item.text));
      }
    });
  });
  return box;
}

/**
 * The alt text of a step picture: "Step 3", or "Step 3, picture 2" when the step has several.
 * @param {number} number step number
 * @param {number} k index of the picture in the step
 * @param {number} count pictures in the step
 */
export const stepPictureAlt = (number, k, count) => (count > 1 ? `Step ${number}, picture ${k + 1}` : `Step ${number}`);

/**
 * A step's pictures as a small row of thumbnail buttons (`div.step-pics`); each opens the
 * lightbox (ctx.openPicture, or a lightbox of this step's pictures).
 * @param {object[]} images picture references
 * @param {number} number the step number
 * @param {RenderContext} [ctx]
 * @returns {HTMLDivElement}
 */
export function stepPictures(images, number, ctx = {}) {
  const items = images.map((ref, k) => ({ ref, alt: stepPictureAlt(number, k, images.length), caption: stepPictureAlt(number, k, images.length) }));
  return el('div', { class: ['step-pics', images.length > 1 && 'is-many'] }, items.map((it, k) => pictureButton(it.ref, {
    alt: it.alt, title: null, class: 'step-pic',
    onOpen: () => (ctx.openPicture ? ctx.openPicture(it.ref) : openLightbox(items, k, { title: ctx.recipeTitle || 'Pictures' })),
  })));
}

/**
 * Every picture of a recipe in reading order, for the lightbox: the main picture, the gallery,
 * then the step pictures. `{ ref, alt, caption, kind }`; alt texts follow the contract (the
 * recipe title for the main picture, "Step 3" for step pictures).
 * @param {object} r recipe detail
 * @returns {Array<{ ref: object, alt: string, caption: string|null, kind: 'main'|'gallery'|'step' }>}
 */
export function recipePictures(r) {
  const out = [];
  if (r.image) out.push({ ref: r.image, alt: r.title, caption: null, kind: 'main' });
  (r.images || []).forEach((ref, i) => out.push({ ref, alt: `${r.title}, picture ${i + (r.image ? 2 : 1)}`, caption: null, kind: 'gallery' }));
  for (const st of flattenSteps(r)) {
    st.images.forEach((ref, k) => out.push({ ref, alt: stepPictureAlt(st.number, k, st.images.length), caption: stepPictureAlt(st.number, k, st.images.length), kind: 'step' }));
  }
  return out;
}

/**
 * The complete recipe body into `into`: "Ingredients" + list (when any), "Cookware" + list (when
 * any), "Method" + method. Returns the parts so a view can lay them out differently.
 * @param {object} r recipe detail (or a preview / scale result with the same shape)
 * @param {HTMLElement} into
 * @param {RenderContext} [ctx]
 * @returns {{ ingredients: HTMLElement|null, cookware: HTMLElement|null, method: HTMLElement }}
 */
export function renderRecipeBody(r, into, ctx = {}) {
  const h = 'h' + (ctx.headingLevel || 2);
  const shown = shownIngredients(r.ingredients);
  const ingredients = shown.length ? el('section', { class: 'recipe-ingredients' }, el(h, { class: 'recipe-section-title' }, 'Ingredients'), ingredientList(shown, { checklist: ctx.checklist, action: ctx.ingredientAction })) : null;
  const cookware = r.cookware && r.cookware.length ? el('section', { class: 'recipe-cookware' }, el(h, { class: 'recipe-section-title' }, 'Cookware'), cookwareList(r.cookware)) : null;
  const methodBox = el('section', { class: 'recipe-method' }, el(h, { class: 'recipe-section-title' }, 'Method'), method(r, ctx));
  into.classList.add('recipe-body');
  setKids(into, ingredients, cookware, methodBox);
  return { ingredients, cookware, method: methodBox };
}

/**
 * Meta facts of a recipe as data: `[{ key, icon, text, href? }]` for servings, prep, cook,
 * total, author and source (`href` only when the source is an http(s) URL).
 * @param {object} r
 * @returns {Array<{ key: string, icon: string, text: string, href?: string }>}
 */
export function metaItems(r) {
  const out = [];
  const serves = r.servings_text || (r.servings != null ? String(r.servings) : null);
  // "4" and "4-6 people" serve; "24 cookies" and "1 loaf" are made
  const serving = /^[\d\s.,/–-]+$/.test(String(serves)) || /\b(people|persons?|servings?|portions?|adults?)\b/i.test(String(serves));
  // already worded ("Serves 2-3", "Makes 15 rolls", "Yield: 4"): shown as it is
  const worded = /^(serves|servings?|makes|yields?|portions?)\b/i.test(String(serves || '').trim());
  if (serves) out.push({ key: 'servings', icon: 'servings', text: worded ? String(serves).trim() : (serving ? 'Serves ' : 'Makes ') + serves });
  if (r.prep_minutes != null) out.push({ key: 'prep', icon: 'clock', text: 'Prep ' + mins(r.prep_minutes) });
  if (r.cook_minutes != null) out.push({ key: 'cook', icon: 'clock', text: 'Cook ' + mins(r.cook_minutes) });
  if (r.total_minutes != null) out.push({ key: 'total', icon: 'timer', text: 'Total ' + mins(r.total_minutes) });
  // `author`: who the recipe is credited to. For a file with `author:` and
  // no `source:` the server reports the author as the source too: then only "By <author>" is shown
  // (unless that value is a link, which stays the source)
  const author = r.author && String(r.author).trim() ? String(r.author).trim() : null;
  const sourceIsAuthor = !!author && r.source === r.author && !/^https?:\/\//i.test(String(r.source));
  if (author && (r.source !== r.author || sourceIsAuthor)) out.push({ key: 'author', icon: 'user', text: 'By ' + author });
  if (r.source && !sourceIsAuthor) {
    let href = null, text = 'Source: ' + r.source;
    if (/^https?:\/\/[^\s]+$/i.test(r.source)) {
      try { const u = new URL(r.source); href = u.href; text = 'Source: ' + u.hostname.replace(/^www\./, ''); } catch { /* not a URL */ }
    }
    out.push({ key: 'source', icon: href ? 'external' : 'book', text, ...(href ? { href } : {}) });
  }
  return out;
}

/**
 * Meta facts as a `.meta` row (icons + text; the source as an external link when it is a URL).
 * @param {object} r
 * @returns {HTMLDivElement}
 */
export function metaList(r) {
  return el('div', { class: 'meta' }, metaItems(r).map((m) => (m.href
    ? el('a', { href: m.href, target: '_blank', rel: 'noopener noreferrer', dataset: { meta: m.key } }, icon(m.icon), m.text)
    : el('span', { dataset: { meta: m.key } }, icon(m.icon), m.text))));
}

/**
 * The banner for a stale recipe (the current file cannot be read; the data shown is from the
 * last readable version), with the diagnostic message and when it was recorded.
 * @param {object} r recipe detail with `stale: true`
 * @returns {HTMLDivElement}
 */
export function staleBanner(r) {
  const d = r.diagnostic || {};
  return banner({
    kind: 'warn', role: 'status', title: 'This recipe file currently cannot be read.',
    message: [
      'The ingredients and steps shown are from the last readable version' + (r.blob_sha ? ` (${shortSha(r.blob_sha)})` : '') + ', not the current file.',
      d.message ? el('div', {}, 'Problem: ', el('code', {}, d.message)) : null,
      d.recorded_at ? el('div', { class: 'muted small' }, 'Recorded ' + fmtDateTime(d.recorded_at) + (d.blob_sha ? ` for file version ${shortSha(d.blob_sha)}` : '')) : null,
    ],
  });
}
