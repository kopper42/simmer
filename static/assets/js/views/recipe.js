// Recipe (#/r/:id): header (back link, title, "Adapted from" for a saved variation, description,
// meta pills, categories and tags), action row (Cook, Scale, "Add to list" where the shopping
// lists are on and the visitor may change them (views/shopping-add.js), Ask, "More" menu with
// "Make a variation" (views/recipe-variation.js), "Add to meal plan" where the plan is on and the
// visitor may change it (views/meal-plan-add.js), Download .cook, Share (views/recipe-share.js: the
// recipe as text, with its picture, through the share sheet or the clipboard, or as a PDF of the
// printed page without this server's address), Print, History (views/recipe-history.js), "Keep
// screen on" and, logged in, Edit and Delete),
// "Add a note" under the method when logged in (views/recipe-note.js), the recipe's Variations under
// the method when it has any (GET /api/recipes?adapted_from=<id>) together with the temporary
// variations of it kept in this browser (core/once.js, "Use once": marked temporary, with the date
// they are kept until), a Substitute button on each
// ingredient row under the same rule as Ask (opens Ask with the question filled in),
// the stale banner, and the body in two columns from 900px: Ingredients as a checklist (ticks kept
// for the tab, the count with a small "Clear" under the list; for a recipe with amounts that could
// be weighed, a "By weight" toggle in the heading row, views/recipe-weights.js, which converts the
// list and the steps in place and offers "Keep these weights" under the list) and Cookware on the
// left (sticky), Method on the right. On phones
// one column with Ingredients first (collapsible). The raw source file sits in a quiet disclosure
// at the end. The original pictures (GET /api/recipes/{id} `source_images`: the card or page the
// recipe was read from) are a small row "Original pictures" at the end of the method column, after
// the notes and before the Variations; never the hero, the strip or the Home tile, and not printed.
// Delete follows the write contract (revision, idempotency key
// per attempt, every outcome). Everything from the recipe goes in as text.
//
// "Keep screen on" (only where the browser has the Screen Wake Lock API, core/wake-lock.js) holds
// the lock while a recipe page is shown and lets it go on leaving; while it is held the menu item
// reads "Screen stays on", ticked. It is on until the visitor turns it off (a phone propped up by
// the stove should not go dark); a browser that refuses leaves it off.
//
// Kept for this browser (localStorage):
//   simmer-keep-awake   true or false (JSON): the "Keep screen on" choice, for every recipe page;
//                       missing means on
//   simmer-weights      the amounts-by-weight choice, for every recipe page (core/weights.js)

import { el, setKids, uid, vh } from '../core/dom.js';
import { icon } from '../core/icons.js';
import { api, WriteContract, saveAttempts, ensureDrafts, recentRead, revalidate } from '../core/api.js';
import { link, setTitle, setSubject, navigate, reload, onRoute } from '../core/router.js';
import { renderRecipeBody, metaItems, staleBanner, recipePictures, swapName } from '../core/render.js';
import { picture, pictureButton, openLightbox, GEN_LABEL } from '../core/pictures.js';
import { shortSha } from '../core/format.js';
import { printLink, qrWhenIdle, printWithQr } from '../core/print-links.js';
import { pageHead, button, banner, errorBanner, busyLine, loading, skeleton, tag, menu, confirmDialog, toast, disclosure, withModule } from '../core/ui.js';
import * as state from '../core/state.js';
import * as once from '../core/once.js';
import { wakeLock, wakeLockSupported } from '../core/wake-lock.js';
import { readPref as readWeightsPref, weighableFor } from '../core/weights.js';

// Loaded when first used (core/ui.js withModule), so the recipe can be asked for at once: the
// sheets behind Scale, Ask, Variation and History, the Share dialog, ...
const loadScale = () => import('./recipe-scale.js');
const loadAsk = () => import('./recipe-ask.js');
const loadVariation = () => import('./recipe-variation.js');
const loadHistory = () => import('./recipe-history.js');
const loadShare = () => import('./recipe-share.js');
const loadShopAdd = () => import('./shopping-add.js');
const loadPlanAdd = () => import('./meal-plan-add.js');
// ... the panels "Add a note" (when this visitor may add one), the picture offer (only for a
// recipe without a main picture that this visitor may give one) and the "By weight" toggle (only
// for a recipe with something to weigh): loaded after the recipe is in (loadPanels) and put into
// the page shown meanwhile (hydratePanels), so they never hold up the recipe's text ...
const loadNote = () => import('./recipe-note.js');
const loadPicture = () => import('./recipe-picture.js');
const loadWeights = () => import('./recipe-weights.js');
// ... and the QR codes of the printed page with their 57 KB encoder (printLinks; core/print-links.js
// loads it)

/**
 * Show one recipe.
 * @param {{ main: HTMLElement, params: { id: string }, query: object, current: () => boolean }} ctx
 */
export async function show(ctx) {
  const path = '/api/recipes/' + encodeURIComponent(ctx.params.id);
  // shown again without leaving (a reload of the route, "Try again"): asked afresh. Otherwise a
  // recipe read since the last change here is shown at once, without the skeleton, and asked for
  // again behind it (core/api.js "recent reads"); the page is drawn again if the answer differs.
  const reshow = shownRef === ctx.params.id;
  shownRef = ctx.params.id;
  const cached = reshow ? null : recentRead(path, DETAIL_REUSE_MS);
  if (!cached) {
    setKids(ctx.main, el('div', { class: 'page recipe-page' },
      loading('Loading recipe…', skeleton('title'), skeleton('text', { lines: 2 }),
        el('div', { class: 'cluster', 'aria-hidden': 'true' }, skeleton('pill'), skeleton('pill'), skeleton('pill')),
        skeleton('text', { lines: 6 }))));
  }
  let r;
  // the requests of this visit; leave() (or the next visit) cancels what is still out
  pageAbort?.abort();
  const ac = new AbortController();
  pageAbort = ac;
  const signal = ac.signal;
  // after a login through the form, GET /api/me again for this user's capabilities (images.generate)
  const caps = state.loggedIn() ? ensureDrafts() : null;
  // what decides which tools the page shows: what the visitor may do and which AI features are on
  const toolsKey = () => { const s = state.getSession(); return JSON.stringify([s.can, s.ai, s.images.generate, state.shoppingOn(), state.mealPlanOn()]); };
  // "Add a note" depends only on the visitor: its module loads while the recipe is asked for
  loadPanels(null);
  // the Variations of this recipe are asked for together with it (`adapted_from` takes an id, a
  // path or a slug, so the address's name will do); a repaint of the same visit does not ask again
  variationsOf = { id: null, promise: variationsRequest(ctx.params.id, signal) };
  // shown from what was read before: the same GET again at once (304 when nothing changed)
  const again = cached ? revalidate(path, { signal }) : null;
  again?.catch(() => { /* followed in refreshFrom() */ });
  if (cached) r = cached.data;
  else {
    try { r = await api(path, { signal }); } catch (e) {
      if (!ctx.current() || (e && e.aborted)) return;
      paintFailure(ctx, e);
      return;
    }
  }
  variationsOf.id = r.id;
  if (caps) await caps;
  if (!ctx.current()) return;
  if (!await paintRecipe(ctx, r)) return;

  // "Keep screen on": hold the lock while this page is shown. leave() lets it go; so does the
  // router's onRoute (fired after every navigation), for a navigation that does not ask leave()
  offRoute?.();
  offRoute = onRoute(() => { if (!ctx.current()) { offRoute?.(); offRoute = null; keepAwake(false); stopLayout(); panels.weights?.stop(); } });
  keepAwake(readKeepAwake());

  // the tools that follow the rules (Add a note, Edit and Delete in the menu, Ask, the picture
  // offer) come and go with what the visitor may do: logging out in the menu, a 401, or a refusal
  // that made the page ask /api/me again shows the page again without them, in place
  unsubscribe?.();
  let was = toolsKey();
  unsubscribe = state.onSession(async () => {
    if (!ctx.current()) { unsubscribe?.(); unsubscribe = null; return; }
    if (toolsKey() === was) return;
    was = toolsKey();
    await loadPanels(latest);
    const old = ctx.main.querySelector('article.recipe-page');
    if (!ctx.current() || !old || !latest) return;
    panels.picture?.abortPictureWork();
    old.replaceWith(recipePage(latest, old.querySelector('.recipe-status')));
  });

  // not waited for: the page is up
  if (again) refreshFrom(ctx, again, cached.text);
}

/**
 * A page shown from what was read before, when the server's answer (`again`) comes: a different
 * answer is drawn in place (keeping the banners, and the focus on the heading), a recipe gone
 * since (or no longer readable) says so; no answer leaves the page as it is.
 */
async function refreshFrom(ctx, again, text) {
  let fresh;
  try { fresh = await again; } catch (e) {
    if (!ctx.current() || (e && e.aborted)) return;
    if (e.status === 404 || e.status === 401 || e.status === 403) paintFailure(ctx, e);
    return;
  }
  if (!ctx.current() || fresh.text === text || !fresh.data) return;
  variationsOf.id = fresh.data.id;
  const old = ctx.main.querySelector('article.recipe-page');
  const heading = !!old && document.activeElement instanceof HTMLElement && document.activeElement.matches('h1') && old.contains(document.activeElement);
  panels.picture?.abortPictureWork();
  if (!await paintRecipe(ctx, fresh.data, old && old.querySelector('.recipe-status'))) return;
  if (heading) ctx.main.querySelector('article.recipe-page h1')?.focus({ preventScroll: true });
}

/** How long a recipe read earlier is shown at once when its page is shown again (ms); it is always asked again. */
const DETAIL_REUSE_MS = 10 * 60_000;
/** The address name of the recipe show() painted, until leave() (a second show() is a reload). */
let shownRef = null;

/** The page of a recipe that could not be loaded: not found, or the error with "Try again". */
function paintFailure(ctx, e) {
  setKids(ctx.main, el('div', { class: 'page stack recipe-page' },
    pageHead({ title: e.status === 404 ? 'Recipe not found' : 'Recipe', back: { href: link.home(), label: 'All recipes' } }),
    errorBanner(e, ' ', e.status === 404 ? el('a', { href: link.home() }, 'Back to all recipes') : button({ label: 'Try again', size: 'sm', onClick: () => reload() }))));
}

/**
 * Put recipe `r` on the page: its panels (loaded for this recipe and visitor, put in as they
 * arrive), the conversion by weight first when that is on (not waited for long), the title, and
 * the QR encoder once the page is up. `keepStatus`: the banner slot of the page this one replaces.
 * Resolves to false when the route moved on meanwhile.
 * @returns {Promise<boolean>}
 */
async function paintRecipe(ctx, r, keepStatus = null) {
  // the panels this recipe and visitor need (the session may have changed meanwhile, ensureDrafts);
  // they are put into the page when they arrive
  const panelsReady = loadPanels(r);
  // amounts by weight on: the conversion first, so the page opens by weight; a slow answer is not
  // waited for (the switch shows it is busy and the body changes in place when it comes)
  if (readWeightsPref().on && weighableFor(r)) {
    const waited = new Promise((ok) => setTimeout(ok, WEIGH_WAIT_MS));
    if (!panels.weights) await Promise.race([panelLoads.get('weights') || Promise.resolve(), waited]);
    const weighing = panels.weights && panels.weights.prefetch(r);
    if (weighing) await Promise.race([weighing, waited]);
    if (!ctx.current()) return false;
  }
  setTitle(r.title);
  setSubject({ kind: 'recipe', name: r.title, hash: link.recipe(r.id) });
  const old = keepStatus && ctx.main.querySelector('article.recipe-page');
  if (old) old.replaceWith(recipePage(r, keepStatus));
  else ctx.main.replaceChildren(recipePage(r));
  // the panels that were not here yet go into the page as they arrive
  panelsReady.then(() => { if (ctx.current()) hydratePanels(ctx.main); });
  // the QR encoder for the printed page, once the page is up (printing from the browser's own
  // menu then finds the codes in place; the Print item waits for it, printWithQr)
  qrWhenIdle();
  return true;
}

/** The recipe on the page now (a saved note or picture replaces the one that was loaded). */
let latest = null;
/** How long the page waits for a conversion by weight before it shows the recipe as written. */
const WEIGH_WAIT_MS = 800;
/** Stops listening for session changes. */
let unsubscribe = null;
/** Cancels the requests of the recipe page shown now (the recipe, its Variations). */
let pageAbort = null;

/**
 * Leaving the page inside the app cancels a picture that is still being made (unloading it does
 * not, so a reload can follow it again), stops following the layout (its
 * ResizeObserver and media query listener) and lets the screen sleep again (nothing else to
 * keep). Never blocks navigation.
 * @param {{ unload?: boolean }} [opts]
 * @returns {true}
 */
export function leave({ unload } = {}) {
  // a reload or a closed tab leaves a picture being made running on the server: the reloaded
  // page follows it again (views/recipe-picture.js)
  if (!unload) panels.picture?.abortPictureWork();
  panels.weights?.stop();
  pageAbort?.abort();
  pageAbort = null;
  shownRef = null;
  unsubscribe?.();
  unsubscribe = null;
  endSharingPrint();
  if (!unload) {
    stopLayout();
    offRoute?.();
    offRoute = null;
    keepAwake(false);
  }
  return true;
}

// ---- modules loaded on demand ------------------------------------------------------------------

/** The panels' modules once loaded: `note` (views/recipe-note.js), `picture` (views/recipe-picture.js), `weights` (views/recipe-weights.js). */
const panels = { note: null, picture: null, weights: null };
const panelLoads = new Map();

/**
 * Load the panels this visitor may see on recipe `r` (null: before the recipe is in, only those
 * that depend on the visitor alone): "Add a note" with `can.note`, the picture offer for a recipe
 * without a main picture with `can.modify` and the picture feature, the switch by weight for a
 * recipe with something to weigh (the modules decide the rest). Resolves when they are there or
 * have failed (withModule says so; the page is then shown without them).
 * @param {object|null} r recipe detail
 * @returns {Promise<void>}
 */
function loadPanels(r) {
  const one = (key, load) => {
    if (panels[key]) return null;
    if (!panelLoads.has(key)) panelLoads.set(key, withModule(load, (m) => { panels[key] = m; }).finally(() => panelLoads.delete(key)));
    return panelLoads.get(key);
  };
  return Promise.all([
    state.can('note') ? one('note', loadNote) : null,
    r && !r.image && state.can('modify') && state.aiOn('picture_gen') ? one('picture', loadPicture) : null,
    r && weighableFor(r) ? one('weights', loadWeights) : null,
  ]).then(() => {});
}

/**
 * Put the panels that arrived after the page was shown into it: the note adder under the method
 * and the "By weight" toggle into the Ingredients heading in place (recipePage() keeps how, per
 * page, in `hydrators`); the picture offer changes the header's layout, so a page that would have
 * one is built again (as a change of session does), keeping its banner slot.
 * @param {HTMLElement} main the view's container
 */
function hydratePanels(main) {
  const article = main.querySelector('article.recipe-page');
  const h = article && hydrators.get(article);
  if (!h || h.r !== latest) return;
  if (!h.offer && panels.picture && panels.picture.canOfferPicture(h.r)) {
    // no picture work to stop: the page had no offer yet (and stopping would forget a job kept
    // across a reload, which the offer follows again)
    article.replaceWith(recipePage(h.r, article.querySelector('.recipe-status')));
    return;
  }
  if (!h.adder) h.mountNote();
  if (!h.weights) h.mountWeights();
}

/** How to add a late panel to a page shown: `{ r, offer, adder, weights, mountNote, mountWeights }`. */
const hydrators = new WeakMap();

// ---- keep screen on --------------------------------------------------------------------------

const AWAKE_KEY = 'simmer-keep-awake';
const AWAKE_LABEL = { off: 'Keep screen on', on: 'Screen stays on' };

/** The stored "Keep screen on" choice of this browser; on when missing or unreadable. */
function readKeepAwake() {
  try { return JSON.parse(localStorage.getItem(AWAKE_KEY)) !== false; } catch { return true; }
}
function writeKeepAwake(on) {
  try { localStorage.setItem(AWAKE_KEY, JSON.stringify(!!on)); } catch { /* this browser keeps nothing */ }
}

/**
 * The wake lock of the recipe page shown now (null when not asked for), whether the browser
 * holds it, and the menu item that shows it (rebuilt with the action row).
 */
const awake = { lock: null, held: false, item: null };
/** Stops listening for navigations (the wake lock's second way out). */
let offRoute = null;

/** Show the state on the menu item: "Screen stays on", ticked, while the lock is held. */
function paintAwake() {
  const it = awake.item;
  if (!it) return;
  it.setAttribute('aria-checked', String(awake.held));
  setKids(it.querySelector('.menu-check'), awake.held ? icon('check') : null);
  it.querySelector('.menu-label').textContent = awake.held ? AWAKE_LABEL.on : AWAKE_LABEL.off;
}

/**
 * Ask for the wake lock, or let it go. The tick on the menu item is the only answer. `asked` marks
 * the visitor's own click: a refusal then says so in a toast and turns the stored choice off
 * again. A refusal of the stored choice on arriving stays quiet and keeps the choice (the browser
 * may agree next time).
 * @param {boolean} on
 * @param {{ asked?: boolean }} [opts]
 */
function keepAwake(on, { asked = false } = {}) {
  if (!on) {
    const lock = awake.lock;
    awake.lock = null;
    awake.held = false;
    if (lock) lock.release();
    paintAwake();
    return;
  }
  if (awake.lock || !wakeLockSupported()) return;
  const lock = wakeLock((held) => {
    if (awake.lock !== lock) return;
    awake.held = held;
    paintAwake();
  }, {
    onRefused: () => {
      if (awake.lock !== lock) return;
      keepAwake(false);
      if (!asked) return;
      writeKeepAwake(false);
      toast('The browser would not keep the screen on.', { kind: 'info' });
    },
  });
  awake.lock = lock;
}

/** The menu's "Keep screen on": turn it on or off, and keep the choice for this browser. */
function toggleAwake() {
  const on = !awake.lock;
  writeKeepAwake(on);
  keepAwake(on, { asked: true });
}

/**
 * The whole recipe page for a recipe detail.
 * @param {object} r recipe detail from GET /api/recipes/{id}
 * @returns {HTMLElement}
 */
function recipePage(r, keepStatus) {
  latest = r;
  // the page this one replaces stops measuring itself
  stopLayout();
  const ctl = pageLayout();
  layout = ctl;
  // `keepStatus`: the banner slot of the page this one replaces, so a message that explains why
  // the tools changed (a refusal, a session that ended) stays on screen
  const status = keepStatus || el('div', { class: 'page-banners recipe-status' });
  // opened from a card of the meal plan whose amount is not the recipe's own: say so, once
  const planned = keepStatus ? null : plannedNote(r);
  if (planned) status.append(planned);
  // every picture of the recipe, in reading order; any of them opens the lightbox at its place
  const pics = recipePictures(r);
  // a main picture made by AI says so wherever it is shown large (docs/IMAGES.md, "Pictures made by AI")
  if (r.image && r.image.generated === true && pics[0] && pics[0].kind === 'main') pics[0] = { ...pics[0], caption: GEN_LABEL };
  const openAt = (i) => openLightbox(pics, i, { title: r.title });
  const openRef = (ref) => openAt(Math.max(0, pics.findIndex((p) => p.ref === ref)));
  const parts = [
    pageHead({ title: r.title, titleClass: 'title-xl recipe-title', back: { href: link.home(), label: 'All recipes' }, lead: r.description || null }),
    metaPills(r),
    (r.categories || []).length || (r.tags || []).length
      ? el('div', { class: 'tags recipe-tags', role: 'list', 'aria-label': 'Categories and tags' }, (r.categories || []).map((c) => tag(c, 'cat', { role: 'listitem' })),
        (r.tags || []).filter((t) => !(r.categories || []).some((c) => c.toLowerCase() === t.toLowerCase())).map((t) => tag(t, 'tag', { role: 'listitem' })))
      : null,
    pics.some((p) => p.kind !== 'step') ? null : actionRow(r, status)];
  // a saved variation names its original under the title (GET /api/recipes/{id} `adapted_from`)
  const adapted = adaptedFrom(r);
  if (adapted) parts[0].querySelector('h1').after(adapted);
  // logged in, no main picture and a server that can make one: offer it where the picture would be
  let article = null;
  const offer = panels.picture && panels.picture.pictureOffer(r, {
    status,
    onSaved: (fresh) => {
      if (!article || !article.isConnected) return;
      const next = recipePage(fresh);
      article.replaceWith(next);
      next.querySelector('.recipe-hero-btn')?.focus({ preventScroll: true });
    },
  });
  const heroBox = hero(r, pics, openAt, offer);
  if (heroBox) {
    // with a picture: Cook and Scale go under it (on phones they keep their place after the facts,
    // CSS); Ask, Edit and the menu go right of the title (the way back is in the top bar)
    const [row, tools] = actionRow(r, status, true);
    parts.splice(3, 1);
    heroBox.append(row);
    // the labels go under the description, before the facts
    parts.splice(1, 0, parts.splice(2, 1)[0]);
    const h1 = parts[0].querySelector('h1');
    const top = el('div', { class: 'recipe-topline' });
    h1.replaceWith(top);
    top.append(h1, tools);
  }
  // a long description folds to the height of the main picture, with More to open it
  foldLead(ctl, parts[0].querySelector('.lead'), heroBox && heroBox.querySelector('.recipe-hero-btn'));
  // with a picture the labels share a line with More under the description: labels left, More at
  // the right edge of the text
  const lead = parts[0].querySelector('.lead');
  if (heroBox && lead && parts[1] && parts[1].classList.contains('recipe-tags')) {
    const box = el('div', { class: 'recipe-desc' });
    lead.replaceWith(box);
    box.append(lead, el('div', { class: 'recipe-desc-foot' }, parts.splice(1, 1)[0], parts[0].querySelector('.recipe-lead-more')));
  }
  // without pictures the header is exactly as before; with them the text sits beside the picture
  const head = heroBox
    ? el('header', { class: 'recipe-head has-hero' }, el('div', { class: 'recipe-head-text' }, parts), heroBox)
    : el('header', { class: ['recipe-head', offer && 'has-offer'] }, parts, offer);
  if (heroBox) alignHero(ctl, head, parts[0].querySelector('h1'));
  const bodyBox = body(r, openRef);
  article = el('article', { class: 'page recipe-page' },
    head,
    status,
    r.stale ? el('div', { class: 'recipe-stale' }, staleBanner(r)) : null,
    bodyBox.layout,
    printLinks(r),
    sourceDisclosure(r));
  const main = article.querySelector('.recipe-main');
  main.append(...[originalsSection(r), variationsSection(r)].filter(Boolean));
  const late = { r, offer: !!offer, adder: false, weights: false };
  // logged in: a note can be added under the method without opening the editor (before the
  // original pictures and the Variations; mounted now, or when its module arrives)
  late.mountNote = () => {
    const adder = panels.note && panels.note.noteAdder(r, {
      onSaved: (fresh) => {
        if (!article.isConnected) return;
        const next = recipePage(fresh);
        article.replaceWith(next);
        // the new note is the last one on the page
        const notes = next.querySelectorAll('.recipe-main .note');
        notes[notes.length - 1]?.scrollIntoView({ block: 'nearest' });
        next.querySelector('.recipe-note-open')?.focus({ preventScroll: true });
      },
    });
    if (!adder) return;
    late.adder = true;
    main.insertBefore(adder, main.querySelector(':scope > .recipe-originals, :scope > .recipe-variations'));
  };
  late.mountWeights = () => { late.weights = !!(bodyBox.mountWeights && bodyBox.mountWeights()); };
  late.mountNote();
  late.mountWeights();
  hydrators.set(article, late);
  if (heroBox) pullBody(ctl, article, head, status);
  // the first pass runs before the page is first painted (it is in the document by then)
  ctl.schedule();
  return article;
}

// ---- layout that follows the page: the folded description, the picture's top, the pulled-up body ----
// Three measurements shape the header: foldLead() (the description folds level with the picture),
// alignHero() (the picture starts level with the title) and pullBody() (each body column starts under
// its own column of the header). One ResizeObserver and one media query listener for all three ask
// for one pass in the next animation frame; a pass first measures, then writes. The body's pull is
// measured in a second step of the same pass, because it depends on the header's height after the
// first writes (the description's fold and the picture's offset): one forced layout per step, no
// reading after each write. leave() and a new page stop the observer and the listener.

/** The layout of the recipe page shown now (see pageLayout()), or null. */
let layout = null;

/** Stop the layout work of the page shown now. */
/**
 * The note of a recipe opened from the meal plan (views/meal-plan-common.js rememberScale leaves
 * `simmer-planned:<id>` in the tab's storage; it is read once): the page shows the recipe as
 * written, so when the plan asks for another amount the note says both and opens the Scale sheet,
 * which starts at the planned amount. Nothing when the amounts are the same.
 * @param {object} r recipe detail
 * @returns {HTMLElement|null}
 */
function plannedNote(r) {
  let p = null;
  try {
    p = JSON.parse(sessionStorage.getItem('simmer-planned:' + r.id) || 'null');
    sessionStorage.removeItem('simmer-planned:' + r.id);
  } catch { /* storage unavailable */ }
  if (!p) return null;
  const base = Number(r.servings) > 0 ? Number(r.servings) : null;
  const num = (n) => String(+Number(n).toFixed(2));
  let title, label;
  if (base && Number(p.servings) > 0 && Math.abs(Number(p.servings) - base) > 1e-9) {
    title = `Planned for ${num(p.servings)}`;
    label = `Scale to ${num(p.servings)}`;
    return banner({ kind: 'info', title, role: 'status', message: `The meal plan has this recipe for ${num(p.servings)} servings. It is shown as written, for ${num(base)}.`,
      actions: [button({ label, icon: 'scale', onClick: () => withModule(loadScale, (m) => m.openScale(r), null) })] });
  }
  if (!base && Number(p.factor) > 0 && Math.abs(Number(p.factor) - 1) > 1e-9) {
    title = `Planned ×${num(p.factor)}`;
    label = `Scale ×${num(p.factor)}`;
    return banner({ kind: 'info', title, role: 'status', message: `The meal plan has this recipe ×${num(p.factor)}. It is shown as written.`,
      actions: [button({ label, icon: 'scale', onClick: () => withModule(loadScale, (m) => m.openScale(r), null) })] });
  }
  return null;
}

function stopLayout() {
  layout?.stop();
  layout = null;
}

/**
 * The layout work of one recipe page: `fold`, `align` and `pull` are filled in by foldLead(),
 * alignHero() and pullBody(), each `{ measure(), write(m) }`. `run()` does one pass now;
 * `schedule()` asks for one in the next animation frame (repeated calls before it share it).
 */
function pageLayout() {
  let ro = null, frame = 0, stopped = false;
  const listeners = [];
  const ctl = {
    fold: null, align: null, pull: null,
    observe(...nodes) {
      if (stopped) return;
      if (!ro) ro = new ResizeObserver(() => ctl.schedule());
      for (const n of nodes) if (n) ro.observe(n);
    },
    /** A media query whose change asks for a pass; returns its MediaQueryList. */
    listen(query) {
      const mql = window.matchMedia(query);
      const fn = () => ctl.schedule();
      mql.addEventListener('change', fn);
      listeners.push([mql, fn]);
      return mql;
    },
    schedule() {
      if (stopped || frame) return;
      frame = requestAnimationFrame(() => { frame = 0; ctl.run(); });
    },
    run() {
      if (stopped) return;
      // step 1: the picture's offset and the description's fold, measured together; the fold
      // allows for the move of the picture that the new offset will make
      const a = ctl.align ? ctl.align.measure() : null;
      const f = ctl.fold ? ctl.fold.measure(a ? a.shift : 0) : null;
      if (a) ctl.align.write(a);
      if (f) ctl.fold.write(f);
      // step 2: the body's pull, from the header as those writes left it
      const p = ctl.pull ? ctl.pull.measure() : null;
      if (p) ctl.pull.write(p);
    },
    stop() {
      stopped = true;
      ro?.disconnect();
      ro = null;
      if (frame) cancelAnimationFrame(frame);
      frame = 0;
      for (const [mql, fn] of listeners) mql.removeEventListener('change', fn);
      listeners.length = 0;
    },
  };
  return ctl;
}

/** Set a custom property only when its value changes (an unchanged write would still invalidate the style). */
function setVar(node, name, value) {
  if (node.style.getPropertyValue(name) !== value) node.style.setProperty(name, value);
}

/**
 * Fold a long description so it ends no lower than the bottom of the main picture beside it (no
 * taller than the picture when it sits under the text, about eight lines when there is none), with a More / Less button under it. The height follows the picture as the
 * layout changes; a description that fits gets no button. Print shows the whole text.
 * @param {ReturnType<typeof pageLayout>} ctl
 * @param {HTMLElement|null} lead the description paragraph
 * @param {HTMLElement|null} pic the main picture to match, or null
 */
function foldLead(ctl, lead, pic) {
  if (!lead || typeof ResizeObserver === 'undefined') return;
  lead.id = uid('recipe-desc');
  lead.classList.add('is-folded');
  const more = el('button', { type: 'button', class: 'link-btn recipe-lead-more', 'aria-expanded': 'false', 'aria-controls': lead.id }, 'More');
  more.hidden = true;
  lead.after(more);
  let open = false;
  ctl.fold = {
    /** `shift`: how far the picture moves down when the pass writes the picture's new offset. */
    measure(shift) {
      if (!lead.isConnected) return null;
      const line = parseFloat(getComputedStyle(lead).lineHeight) || 24;
      const p = pic ? pic.getBoundingClientRect() : null;
      const l = lead.getBoundingClientRect();
      // beside the text the fold ends level with the bottom of the picture; under it (phones) it is
      // as tall as the picture
      const h = !p || p.height <= 0 ? line * 8 : (p.left >= l.right - 1 || p.right <= l.left + 1) ? p.bottom + shift - l.top : p.height;
      // whole lines only, so the fold never cuts a line in half
      const lines = Math.max(3, Math.floor(h / line));
      return { max: lines * line, over: lead.scrollHeight > lines * line + 1 };
    },
    write({ max, over }) {
      setVar(lead, '--lead-max', `${max}px`);
      if (lead.classList.contains('is-over') !== (over && !open)) lead.classList.toggle('is-over', over && !open);
      if (more.hidden !== (!over && !open)) more.hidden = !over && !open;
    },
  };
  more.addEventListener('click', () => {
    open = !open;
    lead.classList.toggle('is-folded', !open);
    more.setAttribute('aria-expanded', String(open));
    more.textContent = open ? 'Less' : 'More';
    ctl.run();
    if (!open && lead.getBoundingClientRect().top < 0) lead.scrollIntoView({ block: 'start' });
  });
  ctl.observe(lead, pic);
}

/**
 * From 900px the picture sits over the ingredients and the text over the method, and each column of
 * the body starts right under its own column of the header instead of under the taller one: the
 * Ingredients and the Method are pulled up into the free space by --pull-aside / --pull-main
 * (recipe.css). Never above a banner shown between the header and the body. Follows the layout.
 * @param {ReturnType<typeof pageLayout>} ctl
 * @param {HTMLElement} article
 * @param {HTMLElement} head the header with the hero
 * @param {HTMLElement} status the status banners
 */
function pullBody(ctl, article, head, status) {
  if (typeof ResizeObserver === 'undefined') return;
  const hero = head.querySelector('.recipe-hero');
  const text = head.querySelector('.recipe-head-text');
  const wide = ctl.listen('(min-width: 900px)');
  ctl.pull = {
    measure() {
      if (!article.isConnected) return null;
      const box = article.querySelector('.recipe-layout');
      if (!box) return null;
      const aside = box.querySelector('.recipe-aside');
      let pullAside = 0, pullMain = 0;
      if (wide.matches) {
        const gap = parseFloat(getComputedStyle(head).marginBottom) || 0;
        const top = box.getBoundingClientRect().top;
        // the lowest thing between the header and the body (a status or stale banner) stays clear
        let floor = head.getBoundingClientRect().top;
        for (const n of [status, article.querySelector('.recipe-stale')]) {
          if (n && n.getBoundingClientRect().height > 0) floor = Math.max(floor, n.getBoundingClientRect().bottom + gap);
        }
        const pull = (col) => Math.max(0, Math.round(top - Math.max(floor, col.getBoundingClientRect().bottom + gap)));
        pullAside = aside ? pull(hero) : 0;
        pullMain = pull(text);
      }
      return { box, pullAside, pullMain };
    },
    write({ box, pullAside, pullMain }) {
      setVar(box, '--pull-aside', `${pullAside}px`);
      setVar(box, '--pull-main', `${pullMain}px`);
    },
  };
  ctl.observe(hero, text, status, article);
}

/**
 * Beside the text, the picture starts level with the top of the title's letters, under the back
 * link, rather than at the top of the header. The offset goes in --hero-top on the header (used
 * from 700px, see recipe.css) and follows the layout.
 * @param {ReturnType<typeof pageLayout>} ctl
 * @param {HTMLElement} head the header with the hero
 * @param {HTMLElement} h1 the title
 */
function alignHero(ctl, head, h1) {
  if (typeof ResizeObserver === 'undefined') return;
  const text = head.querySelector('.recipe-head-text');
  const hero = head.querySelector('.recipe-hero');
  // the media query of recipe.css under which --hero-top moves the picture
  const applies = window.matchMedia('screen and (min-width: 700px)');
  ctl.align = {
    measure() {
      if (!head.isConnected) return null;
      const cs = getComputedStyle(h1);
      // the half-leading above the first line, so the picture meets the letters, not the line box
      const leading = Math.max(0, (parseFloat(cs.lineHeight) - parseFloat(cs.fontSize)) / 2) || 0;
      const top = Math.max(0, Math.round(h1.getBoundingClientRect().top - text.getBoundingClientRect().top + leading));
      // how far the picture will move: from its margin now to the one the new offset gives
      const now = parseFloat(getComputedStyle(hero).marginTop) || 0;
      return { top, shift: (applies.matches ? top : 0) - now };
    },
    write({ top }) { setVar(head, '--hero-top', `${top}px`); },
  };
  ctl.observe(text);
}

/**
 * How wide the main picture is shown (recipe.css): the width of the page on phones, 280px from
 * 700px, a third of the page (at most about 340px) from 900px. With it the browser takes the
 * thumbnail where that is sharp enough.
 */
export const HERO_SIZES = '(min-width: 900px) 340px, (min-width: 700px) 280px, 100vw';

/**
 * The main picture as the hero (a button that opens the lightbox) and a strip of the other
 * pictures of the dish under it. Without a main picture the first gallery picture leads.
 * Null when the recipe has no pictures of the dish (step pictures stay with their steps).
 */
function hero(r, pics, openAt, offer) {
  const dish = pics.filter((p) => p.kind !== 'step');
  if (!dish.length) return null;
  // a main picture made by AI carries a discreet label under it
  const label = dish[0].kind === 'main' && r.image && r.image.generated === true
    ? el('p', { class: 'recipe-hero-ai muted xsmall' }, icon('info', { size: 'sm' }), el('span', {}, GEN_LABEL))
    : null;
  const [lead, ...rest] = dish;
  const big = el('button', { type: 'button', class: 'pic-btn recipe-hero-btn', 'aria-label': `${lead.alt}, show larger` },
    picture(lead.ref, { alt: lead.alt, lazy: false, priority: 'high', sizes: HERO_SIZES, ratio: '3 / 2', title: r.title, class: 'recipe-hero-pic' }));
  big.addEventListener('click', () => openAt(0));
  const strip = rest.length
    ? el('ul', { class: 'recipe-strip', 'aria-label': 'More pictures' }, rest.map((p, i) => el('li', {}, pictureButton(p.ref, { alt: p.alt, ratio: '1 / 1', title: r.title, class: 'recipe-strip-pic', onOpen: () => openAt(i + 1) }))))
    : null;
  return el('div', { class: 'recipe-hero' }, big, label, strip, offer);
}

/**
 * "Adapted from <title>" for a recipe saved from a variation, linking to the original; nothing when
 * the server found no original (the key is absent, or the original is gone).
 */
function adaptedFrom(r) {
  const a = r.adapted_from;
  if (!a || typeof a !== 'object' || !a.id) return null;
  return el('p', { class: 'recipe-adapted muted small' }, icon('variation', { size: 'sm' }),
    el('span', {}, 'Adapted from ', el('a', { href: link.recipe(a.id) }, String(a.title || 'another recipe'))));
}

/**
 * The variations of the recipe on the page, `{ id, promise }` (show() asks for them together with
 * the recipe; `id` is set once the recipe is in), so a repaint of the page does not ask again.
 */
let variationsOf = null;

/**
 * GET /api/recipes?adapted_from=…: the variations of a recipe (`ref`: its id, path or slug).
 * Resolves to the answer, or null when there is none (cancelled or failed: it is a courtesy).
 */
function variationsRequest(ref, signal) {
  return api('/api/recipes?' + new URLSearchParams({ adapted_from: ref, limit: '50' }), { signal }).catch(() => null);
}

/**
 * "Variations": the recipes whose front matter names this one as their original (the list's
 * `adapted_from` filter, one request, answered from the index), title links, and after them the
 * temporary variations of this recipe kept in this browser for this visitor (core/once.js), each
 * marked "Temporary, not saved" with the date it is kept until. Hidden while there is nothing to
 * list; the saved ones come when the answer is in, and a failed request leaves only the temporary
 * ones: it is a courtesy. Shown whatever the AI features: it is about saved recipes and this
 * browser's own. Built again on every visit, so a discarded one is gone when the visitor comes back.
 */
function variationsSection(r) {
  const hid = uid('variations');
  const box = el('section', { class: 'recipe-variations no-print', hidden: true });
  const temp = once.list(r.id);
  const fill = (data) => {
    const list = (data && data.recipes) || [];
    if (!list.length && !temp.length) { box.hidden = true; return; }
    const more = list.length ? (data.total || 0) - list.length : 0;
    setKids(box,
      el('h2', { class: 'recipe-section-title', id: hid }, icon('variation', { size: 'sm' }), el('span', {}, 'Variations')),
      list.length ? el('ul', { class: 'recipe-variation-list' }, list.map((v) => el('li', {}, el('a', { href: link.recipe(v.id) }, v.title)))) : null,
      more > 0 ? el('p', { class: 'muted small' }, `and ${more} more`) : null,
      temp.length ? el('ul', { class: 'recipe-variation-list once-list', 'aria-label': 'Temporary variations in this browser' }, temp.map((e) => el('li', { class: 'once-item' },
        el('a', { href: link.once(r.id, e.key) }, String((e.draft && e.draft.title) || 'Variation')),
        ' ', el('span', { class: 'once-mark' }, 'Temporary, not saved'),
        ' ', el('span', { class: 'once-until muted small' }, `kept in this browser until ${once.keptUntilText(e)}`)))) : null);
    box.setAttribute('aria-labelledby', hid);
    box.hidden = false;
  };
  fill(null);
  if (!variationsOf || variationsOf.id !== r.id) variationsOf = { id: r.id, promise: variationsRequest(r.id, pageAbort && pageAbort.signal) };
  // no list (failed or cancelled): the temporary ones stay, the page is complete without it
  variationsOf.promise.then((data) => { if (data) fill(data); });
  return box;
}

/**
 * "Original pictures": the card or page the recipe was read from (`source_images`), as a row of
 * thumbnails that open their own lightbox. Null when there are none (or the server does not say).
 * Not part of recipePictures(): they are never the hero or in the strip of the dish.
 */
function originalsSection(r) {
  const refs = (Array.isArray(r.source_images) ? r.source_images : []).filter((x) => x && x.url);
  if (!refs.length) return null;
  const hid = uid('originals');
  const items = refs.map((ref, i) => ({ ref, alt: `Original picture ${i + 1} of ${refs.length} of ${r.title}`, caption: null }));
  return el('section', { class: 'recipe-originals no-print', 'aria-labelledby': hid },
    el('h2', { class: 'recipe-section-title', id: hid }, icon('file', { size: 'sm' }), el('span', {}, 'Original pictures')),
    el('p', { class: 'muted small' }, refs.length === 1 ? 'The card or page this recipe was read from.' : 'The cards or pages this recipe was read from.'),
    el('ul', { class: 'recipe-originals-list' }, items.map((it, i) => el('li', {},
      pictureButton(it.ref, { alt: it.alt, ratio: '1 / 1', title: r.title, class: 'recipe-original-pic', onOpen: () => openLightbox(items, i, { title: `Original pictures of ${r.title}` }) })))));
}

/** Meta facts (serves, prep, cook, total, source) as quiet pills; the source links out when it is a URL. */
export function metaPills(r) {
  const items = metaItems(r);
  if (!items.length) return null;
  return el('ul', { class: 'meta recipe-meta', 'aria-label': 'About this recipe' }, items.map((m) => el('li', { dataset: { meta: m.key } },
    m.href
      ? el('a', { class: 'meta-pill', href: m.href, target: '_blank', rel: 'noopener noreferrer' }, icon(m.icon), el('span', {}, m.text))
      : el('span', { class: 'meta-pill' }, icon(m.icon), el('span', {}, m.text)))));
}

/**
 * Cook (primary), Scale, Ask, Edit (a pencil, icon only) and the "More" menu (Make a variation, Download .cook,
 * Share, Print, History, Keep screen on, Delete). Edit needs `can.modify`, Delete `can.remove`, Ask the `ask` feature and `can.ai`
 * (core/state.js), "Make a variation" also the `drafts` feature and `can.add`; Keep screen on needs a browser with the Screen Wake Lock API.
 * Share is there for every visitor: it sends the recipe as the page shows it (by weight while the
 * page shows weights, see `shown`) and prints for sharing through printRecipe({ sharing: true }).
 */
function actionRow(r, status, split = false) {
  // a sheet whose module arrives after the visitor has left the page is not opened
  const here = () => status.isConnected;
  // the first group: "Add to meal plan" (docs/MEAL_PLAN.md section 2.3: in the menu, the row is
  // full already) and "Make a variation" (a new recipe written by the AI: it needs Ask, AI drafts
  // and the right to add; few visits use it, so it is not a button)
  const first = [
    state.mealPlanOn() && state.can('meal_plan_write') && !state.offlineSession()
      && { label: 'Add to meal plan', icon: 'calendar', onSelect: () => withModule(loadPlanAdd, (m) => m.openAddToPlan(r), here) },
    state.variationsOffered() && { label: 'Make a variation', icon: 'variation', onSelect: () => withModule(loadVariation, (m) => m.openVariation(r), here) },
  ].filter(Boolean);
  const items = [
    ...(first.length ? [...first, { separator: true }] : []),
    { label: 'Download .cook', icon: 'download', href: '/api/recipes/' + encodeURIComponent(r.id) + '/cook' },
    { label: 'Share', icon: 'share', onSelect: () => withModule(loadShare, (m) => m.openShare(shownRecipe(r), { print: () => printRecipe({ sharing: true }) }), here) },
    { label: 'Print', icon: 'print', onSelect: () => printRecipe() },
    // every saved version; restoring one needs can.modify (views/recipe-history.js)
    { label: 'History', icon: 'clock', onSelect: () => withModule(loadHistory, (m) => m.openHistory(r), here) },
  ];
  // a setting (ticked while the lock is held), so it has the tick's column and no icon of its own
  if (wakeLockSupported()) items.push({ label: AWAKE_LABEL.off, checked: false, toggle: true, onSelect: toggleAwake });
  if (state.can('remove')) items.push({ separator: true }, { label: 'Delete', icon: 'trash', danger: true, onSelect: () => deleteFlow(r, status).run() });
  const more = menu({ trigger: button({ label: 'More actions', icon: 'more', iconOnly: true }), label: 'More actions', items, align: 'end' });
  const dl = more.list.querySelector('a[href$="/cook"]');
  if (dl) dl.setAttribute('download', (r.slug || r.id) + '.cook');
  awake.item = more.list.querySelector('[role=menuitemcheckbox]');
  paintAwake();
  const cook = button({ label: 'Cook', icon: 'cook', variant: 'primary', href: link.cook(r.id), class: 'recipe-cook' });
  const scale = button({ label: 'Scale', icon: 'scale', onClick: () => withModule(loadScale, (m) => m.openScale(r), here) });
  // "Add to list" (views/shopping-add.js): a quiet button beside Scale, icon only under a picture
  // and on phones (css/shopping.css), with the same name everywhere. Its cart has a plus: the plain
  // cart of the top bar opens the list
  const shop = state.shoppingOn() && state.can('shopping_write')
    ? button({ label: 'Add to list', icon: 'cart-plus', class: 'recipe-shop', onClick: () => withModule(loadShopAdd, (m) => m.openAddToList(r), here), attrs: { 'aria-label': 'Add to list', title: 'Add to list' } })
    : null;
  const ask = state.aiOn('ask') ? button({ label: 'Ask', icon: 'ask', onClick: () => withModule(loadAsk, (m) => m.openAsk(r), here), size: split ? 'sm' : undefined }) : null;
  // Edit is used more than anything in the menu, so it is a button of its own between Ask and the
  // menu: a pencil explains itself, and without a word the row is no longer on a phone
  const edit = state.can('modify') ? button({ label: 'Edit', icon: 'edit', iconOnly: true, href: link.edit(r.id), class: 'recipe-edit', size: split ? 'sm' : undefined }) : null;
  if (!split) return el('div', { class: ['btn-row recipe-actions no-print', shop && 'has-shop', edit && 'has-edit'] }, cook, scale, shop, ask, edit, more.wrap);
  // with a picture: Cook and Scale under the picture, Ask, Edit and the menu at the top beside the back link
  more.wrap.querySelector('.btn').classList.add('btn-sm');
  return [el('div', { class: ['btn-row recipe-actions no-print', shop && 'has-shop'] }, cook, scale, shop), el('div', { class: 'recipe-tools no-print' }, ask, edit, more.wrap)];
}

/**
 * The two-column body: Ingredients (checklist) and Cookware beside the Method. With amounts by
 * weight (views/recipe-weights.js) the "By weight" toggle goes into the Ingredients heading row
 * (before the phone Hide toggle), its error banner under that row and its notes under the list; it
 * shows the converted recipe by swapping the rows of the list and the method in place, so the
 * ticks, the panel's controls, the layout and the focus on the toggle stay.
 */
function body(r, openPicture) {
  // under the same rule as Ask, each ingredient row ends in a quiet Substitute button
  const ingredientAction = state.aiOn('ask') ? (i) => swapButton(r, i) : null;
  const build = (rec) => renderRecipeBody(rec, el('div'), { recipeId: r.id, recipeTitle: r.title, checklist: { key: r.id }, openPicture, ingredientAction });
  const w = panels.weights;
  shown = { r, rec: (w && w.cached(r)) || r };
  const parts = build(shown.rec);
  const aside = el('div', { class: 'recipe-aside' });
  const layout = el('div', { class: ['recipe-layout'] });
  let panel = null;
  if (parts.ingredients) {
    panel = ingredientsPanel(parts.ingredients);
    aside.append(panel);
  }
  // the "By weight" toggle, now or when views/recipe-weights.js arrives; true once it is there
  const mountWeights = () => {
    const wm = panels.weights;
    if (!panel || !wm) return false;
    const weights = wm.weightsControl(r, { paint: (rec) => { shown = { r, rec: rec || r }; swapBody(layout, build(rec || r)); } });
    if (!weights) return false;
    panel.querySelector('.ing-tools').prepend(weights.toggle);
    panel.querySelector('.ing-head').after(weights.error);
    panel.append(weights.foot);
    return true;
  };
  if (parts.cookware) aside.append(parts.cookware);
  if (!aside.children.length) layout.classList.add('is-single');
  if (aside.children.length) layout.append(aside);
  layout.append(el('div', { class: 'recipe-main' }, parts.method));
  gluePunctuation(parts.method);
  return { layout, mountWeights };
}

/**
 * The recipe as the body shows it now, `{ r, rec }`: `rec` is `r` by weight while the page shows
 * amounts by weight (body() and its `paint`), else `r` itself. Share sends `rec`.
 */
let shown = null;
const shownRecipe = (r) => (shown && shown.r === r ? shown.rec : r);

/**
 * Show other amounts in a body: the rows of the new ingredient list move into the list on the
 * page (its panel keeps listening to it), and the new method replaces the old one.
 * @param {HTMLElement} layout the page's `.recipe-layout`
 * @param {{ ingredients: HTMLElement|null, method: HTMLElement }} parts renderRecipeBody's parts
 */
function swapBody(layout, parts) {
  const list = layout.querySelector('.recipe-panel ul.ingredients');
  const rows = parts.ingredients && parts.ingredients.querySelector('ul.ingredients');
  if (list && rows) list.replaceChildren(...rows.children);
  const old = layout.querySelector('.recipe-main > .recipe-method');
  if (old) {
    old.replaceWith(parts.method);
    gluePunctuation(parts.method);
  }
}

/**
 * The Substitute button at the end of an ingredient row: opens Ask about this recipe with "What can
 * I use instead of …?" ready to send. A row with no name gets none. It sits outside the row's
 * checkbox label, so a tap never ticks the box.
 * @param {object} r the recipe
 * @param {object} i the ingredient from the API
 * @returns {HTMLButtonElement|null}
 */
function swapButton(r, i) {
  const name = swapName(i);
  if (!name) return null;
  const b = button({ label: 'Substitute ' + name, icon: 'swap', variant: 'quiet', iconOnly: true, round: true, class: 'ing-swap no-print',
    onClick: () => withModule(loadAsk, (m) => m.openAsk(r, { about: i }), () => b.isConnected) });
  return b;
}

/**
 * Keep punctuation that follows a chip on the chip's line ("for [2 minutes]." never leaves the
 * full stop alone on the next line): the chip and the punctuation go into one nowrap span.
 * @param {HTMLElement} root
 */
export function gluePunctuation(root) {
  for (const chip of root.querySelectorAll('.steps .chip')) {
    const next = chip.nextSibling;
    if (!next || next.nodeType !== Node.TEXT_NODE) continue;
    const m = /^[.,;:!?)…]+/.exec(next.data);
    if (!m) continue;
    next.data = next.data.slice(m[0].length);
    const glue = el('span', { class: 'chip-glue' });
    chip.replaceWith(glue);
    glue.append(chip, m[0]);
  }
}

/**
 * Add the ingredient panel controls to render.js's ingredients section: under the list, once any
 * box is ticked, one line "2 of 8 ticked" with a small "Clear" (named "Clear ticks"); in the heading
 * row on phones a Hide/Show toggle (the list collapses). The heading row's `.ing-tools` also takes
 * the "By weight" toggle (body()).
 */
export function ingredientsPanel(section) {
  const title = section.querySelector('.recipe-section-title');
  const list = section.querySelector('ul.ingredients');
  if (!list.id) list.id = uid('ings');
  const boxes = () => [...list.querySelectorAll('input[type=checkbox]')];
  const clear = button({ label: 'Clear', size: 'sm', variant: 'quiet', class: 'clear-ticks', attrs: { 'aria-label': 'Clear ticks' }, onClick: () => {
    boxes().forEach((b) => { if (b.checked) { b.checked = false; b.dispatchEvent(new Event('change', { bubbles: true })); } });
    list.querySelector('input')?.focus();
  } });
  const count = el('span', { class: 'tick-count muted small', 'aria-live': 'polite' });
  const paint = () => {
    const n = boxes().filter((b) => b.checked).length;
    clear.hidden = n === 0;
    count.textContent = n ? `${n} of ${boxes().length} ticked` : '';
  };
  list.addEventListener('change', paint);
  const toggle = el('button', { type: 'button', class: 'btn btn-quiet btn-sm ing-toggle', 'aria-expanded': 'true', 'aria-controls': list.id },
    el('span', {}, 'Hide'), vh(' ingredients'), icon('chevron-down'));
  toggle.addEventListener('click', () => {
    const open = toggle.getAttribute('aria-expanded') !== 'true';
    toggle.setAttribute('aria-expanded', String(open));
    toggle.querySelector('span').textContent = open ? 'Hide' : 'Show';
    section.classList.toggle('is-collapsed', !open);
  });
  const headRow = el('div', { class: 'ing-head' });
  title.replaceWith(headRow);
  headRow.append(title, el('div', { class: 'ing-tools no-print' }, toggle));
  list.after(el('div', { class: 'tick-line no-print' }, count, clear));
  paint();
  section.classList.add('recipe-panel');
  return section;
}

/** The raw .cook source at the end of the page: a plain "Recipe file" footnote; the file name and
 * revision ("path @ revision") only inside, for whoever opens it. The text sits in a read-only
 * textarea so Ctrl-A copies the file, not the page. */
function sourceDisclosure(r) {
  const rev = shortSha(WriteContract.revisionOf(r) || '');
  const text = sourceText(r.cook_source || '');
  const d = disclosure({
    plain: true,
    summary: 'Recipe file',
    body: el('div', { class: 'stack-sm' },
      el('p', { class: 'source-meta muted small' }, `${r.path} @ ${rev}` + (r.stale ? ' (current file, not indexed)' : '')),
      text),
  });
  // A closed <details> still gives its contents a layout box (Chromium), so a focusable field
  // inside would count as a target and a tab stop nobody can reach; hide it until opened.
  text.hidden = !d.open;
  d.addEventListener('toggle', () => { text.hidden = !d.open; });
  return el('div', { class: 'recipe-source no-print' }, d);
}

/** The file's text in a read-only textarea rather than a <pre>: clicking into it and pressing
 * Ctrl-A selects the file alone, not the whole page. Sized to the text (capped by the CSS
 * max-height, which scrolls); the field never submits or edits anything. */
function sourceText(text) {
  const t = el('textarea', { class: 'source-pre', readonly: true, spellcheck: 'false', wrap: 'off',
    rows: Math.min(40, Math.max(3, text.split('\n').length + 1)), 'aria-label': 'Recipe file' });
  t.value = text;
  return t;
}

/**
 * The footer of the printed page only (`.print-only`), QR codes of the links: the recipe's own
 * address on this server and, when the source is a URL, the original. Each code is captioned with what it opens and the
 * address written out, so the paper still leads somewhere without a camera.
 *
 * The codes need core/qr.js (and its encoder), which the page loads when the browser is idle
 * after showing the recipe, and the Print item waits for (core/print-links.js): until then each
 * figure holds only its caption.
 */
function printLinks(r) {
  const own = new URL(link.recipe(r.id), location.href).href;
  const codes = [printLink(own, 'This recipe on Simmer', own, { cls: 'print-link-own' })];
  const src = metaItems(r).find((m) => m.key === 'source' && m.href);
  if (src) codes.push(printLink(src.href, 'Original recipe', src.href, { cls: 'print-link-source' }));
  // printed for sharing (body.print-sharing, recipe.css) only the original's code stays
  return el('footer', { class: ['recipe-print-links print-only', src && 'has-source'], 'aria-hidden': 'true' }, codes);
}

/**
 * More > Print: the QR codes first, then the browser's print dialog (printWithQr,
 * core/print-links.js).
 *
 * `sharing` (Share > Save as PDF, views/recipe-share.js): the paper goes to someone outside, for
 * whom this server's address leads nowhere, so `print-sharing` on <body> hides the code and address
 * of "This recipe on Simmer" (recipe.css); the original's stays. The class is set before
 * window.print() and taken off on `afterprint`, or, where that does not come (some phones return
 * from window.print() at once and never send it), at the next tap or key on the page, a plain
 * Print, or leaving the page.
 */
function printRecipe({ sharing = false } = {}) {
  return printWithQr({ before: () => {
    endSharingPrint();
    if (sharing) {
      document.body.classList.add(SHARING_CLASS);
      for (const ev of SHARING_ENDS) window.addEventListener(ev, endSharingPrint, { capture: true });
    }
  } });
}

const SHARING_CLASS = 'print-sharing';
/** What ends printing for sharing: the print dialog closed, or the visitor is back on the page. */
const SHARING_ENDS = ['afterprint', 'pointerdown', 'keydown'];

/** Back to the ordinary printed page (see printRecipe). */
function endSharingPrint() {
  document.body.classList.remove(SHARING_CLASS);
  for (const ev of SHARING_ENDS) window.removeEventListener(ev, endSharingPrint, { capture: true });
}

/**
 * The delete flow: confirm, send the revision as If-Match with an
 * idempotency key that stays the same across retries of this attempt, and handle every outcome:
 * deleted (go home), conflict (changed or already deleted: reload), remote busy / not saved
 * (retry is safe), outcome unknown (ask GET /api/operations/{key}, then retry), other errors.
 * One flow per page; the status banners go into `status`.
 */
const flows = new WeakMap();
function deleteFlow(r, status) {
  if (flows.has(status)) return flows.get(status);
  const attempts = saveAttempts();
  let busy = false;
  const rid = encodeURIComponent(r.id);
  const show = (...kids) => { setKids(status, ...kids); status.scrollIntoView?.({ block: 'nearest' }); };
  const retryBtn = (label) => button({ label, size: 'sm', onClick: () => run(true) });
  async function run(retry) {
    if (busy) return;
    if (!retry && !(await confirmDialog({
      title: `Delete “${r.title}”?`, message: 'It is removed for everyone who uses this collection.', confirmLabel: 'Delete', danger: true,
    }))) return;
    if (!status.isConnected) return;
    busy = true;
    show(busyLine('Deleting…'));
    const revision = WriteContract.revisionOf(r);
    const key = attempts.keyFor('delete:' + r.id + ':' + revision);
    const deleted = () => {
      attempts.done();
      setKids(status);
      toast(`“${r.title}” was deleted.`);
      state.dataChanged();
      navigate(link.home());
    };
    try {
      await api('/api/recipes/' + rid, WriteContract.request({ method: 'DELETE', revision, key }));
      deleted();
    } catch (e) {
      const kind = WriteContract.classify(e);
      if (kind === 'revision_mismatch' || kind === 'deleted') {
        attempts.done();
        const now = WriteContract.currentRevision(e);
        show(banner({ kind: 'error',
          title: kind === 'deleted' ? 'Already deleted' : 'Not deleted',
          message: kind === 'deleted' ? 'This recipe was already deleted by someone else.'
            : `This recipe was changed by someone else since you opened it${now ? ` (it is now at version ${shortSha(now)})` : ''}. It was not deleted. Reload to see the current version first.`,
          actions: [button({ label: 'Reload', icon: 'refresh', size: 'sm', onClick: () => reload() })] }));
      } else if (kind === 'remote_busy' || kind === 'not_saved') {
        show(banner({ kind: 'error', title: 'Not deleted', message: 'Not deleted: ' + e.message + ' Retrying is safe.', actions: [retryBtn('Retry delete')] }));
      } else if (kind === 'outcome_unknown' || kind === 'unconfirmed') {
        show(busyLine('The server did not confirm the delete. Checking whether it happened…'));
        const st = await WriteContract.resolve(key, () => status.isConnected);
        if (!status.isConnected) { busy = false; return; }
        if (st.status === 'saved') { busy = false; deleted(); return; }
        show(banner({ kind: 'error',
          title: st.status === 'not_saved' ? 'Not deleted' : 'Not known yet',
          message: st.status === 'not_saved' ? 'The delete did not happen. Retrying is safe.'
            : 'It is not known yet whether the recipe was deleted (the repository cannot be reached). Retrying is safe: it cannot delete twice.',
          actions: [retryBtn(st.status === 'not_saved' ? 'Retry delete' : 'Check again / retry')] }));
      } else {
        attempts.done();
        show(errorBanner(e));
      }
    } finally {
      busy = false;
    }
  }
  const flow = { run };
  flows.set(status, flow);
  return flow;
}
