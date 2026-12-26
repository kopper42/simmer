// Home (#/, #/?q=…&category=…&tags=a,b): the recipe collection. Search text and filters live in the
// hash query, so Back works and a filtered list can be bookmarked. The shell's search field writes
// `q` (router.setQuery, which calls update()).
//
// The filter row has two forms (docs/TAXONOMY.md, "Tag groups"):
// - No tag group is defined: a row of pills, plain links to the same route with another `category`
//   / `tag`. One category and one tag at a time.
// - At least one tag group is defined: a "Category" menu and one menu per group. One choice per
//   menu; the choices combine (a recipe must match all of them). The chosen tags are the `tags=a,b`
//   entry of the query; an old `tag=x` link still works. Each option shows how many recipes it
//   would give (GET /api/facets, asked again with every change). The tags that recipes use and no
//   group holds share one last menu, "Other tags", by name. A chosen tag that no menu can show (a
//   second tag of one menu, from a hand-made link) is a removable pill.
//   Under 600px (the phone breakpoint, followed with matchMedia) this form is one line instead: a
//   "Filters" button with the number of chosen filters, then a removable chip per chosen filter.
//   The button opens a bottom sheet with every menu (views/home-filters.js), whose choices are
//   staged and applied with one navigation. Both forms take what each menu offers from menuModel().
//
// Variations (docs/DRAFTS.md): a recipe whose front matter names its original (`adapted_from`) has
// a "Variation" badge on its card or row (`variation` of each summary). A "Variations" switch at the
// end of either filter row (in the Filters sheet on a phone with tag groups) has three positions: All (the default, nothing in the route), Only
// (`variation=true`) and Hide (`variation=false`), in the hash query and in the list and facet
// requests, reset like the other filters. It is offered once a list answer of this visit has held a
// variation, or while Only or Hide is in the route, so a collection without variations has no
// switch. When the answer is not the whole collection (a filter, a search, more recipes than one
// page) and holds no variation, one request per visit (`variation=true&limit=1`) asks whether there
// are any. None of this needs the AI features.
//
// Cards or a list: a preference of this browser (localStorage), not part of the hash, because it
// is how the user likes to browse rather than what they are looking for. Switching lays out the
// cards on screen again; it never asks the server again.
//
// The Today line (views/home-today.js): with the setting `[meal_plan] home_today`, today's recipes and
// leftovers from the meal plan, between the title and the filters.
//
// Ask, in the toolbar, opens the general Ask panel (views/recipe-ask.js without a recipe): cooking
// questions that are not about one recipe, and questions about using the app. It is there with an empty or failed list too.
//
// Select: the "Select recipes" icon button in the toolbar puts the list
// into select mode. Each card gets a checkbox (named by the recipe's title) and stops being a link,
// and a bar above the list holds the count, "Select all" (every recipe matching the search and
// filters, asked from the server page by page, not only the cards on screen), Clear, Export (the
// backup archive of the chosen recipes), Remove (for a visitor with `can.remove`; opens the
// server's preview in a dialog, views/home-select.js) and Done (Escape does the same). The selection is kept while the
// search and filters change, until Clear, Done or leaving the page. `#/?select=1` opens the list
// in select mode and `#/?select=all` also selects everything matching (the Import page's "Remove
// the sample recipes" is `#/?tags=sample&select=all`); nothing is removed before the dialog's
// confirm button.
//
// Paging: the list is asked for in groups of 100 (`limit`, `offset`). The first group is painted;
// the next is asked for as the reader nears the end of the list (an IntersectionObserver on the row
// under the list, with a wide margin, so the cards are usually there before the reader is) or with
// the "Show more" button in that row, there for the keyboard, screen readers and a browser where
// the observer does not fire. A group is appended to the list on screen, never repainted, so
// pictures already loaded stay and the page does not jump; a recipe already on screen is skipped
// (the collection may change between two requests). The status line says "Showing 100 of 132
// recipes" until every group is in. How many recipes a history entry had on screen is remembered
// (module memory, per entry and list), so Back from a recipe asks for as many again before show()
// returns: the router restores the scroll position after show(), on a page that is tall enough.
//
// A slow answer never overwrites a newer one: every show()/update() gets its own route guard
// (ctx.current) and checks it after each await. The list and facet requests of the last show()/update()
// are cancelled when the next one starts (typing in the search field) and when the page is left, so a
// slow server is not kept busy with answers nobody will see.

import { el, setKids, vh } from '../core/dom.js';
import { icon } from '../core/icons.js';
import { api, loadTaxonomy, recentRead, revalidate, describeError } from '../core/api.js';
import * as state from '../core/state.js';
import * as offline from '../core/offline.js';
import { link, setTitle, setQuery, navigate, reload, onRoute } from '../core/router.js';
import { pageHead, pill, tag, button, emptyState, errorBanner, loading, skeleton, menu, setBusy, announce, withModule } from '../core/ui.js';
import { mins, plural } from '../core/format.js';
import { pictureFrame } from '../core/pictures.js';
import { todayLine } from './home-today.js';

/** How many recipes a group of the list holds: the first group, and each one added at the end. */
const LIMIT = '100';
/** How many tags the filter row shows before "More tags" (the most used ones). */
const TOP_TAGS = 8;
/** Whether the full tag list is open (kept while the user stays in the app). */
let tagsOpen = false;
/** The cards whose pictures load at once, with high priority: the widest first row (home.css: 4 columns below 1680px). */
const FIRST_ROW = 4;
/** How many tags a card shows before "+N". */
const CARD_TAGS = 3;

/** Whether a list answer of this visit has held a variation: the Variations switch is offered from then on. */
let seenVariation = false;
/** The position the Variations switch last showed ('' All, 'true' Only, 'false' Hide): a new switch starts there and slides. */
let shownVariation = '';

/** The DOM parts of the screen that update() refreshes in place. */
let view = null;

/**
 * Select mode: `on`, the chosen recipes (id -> { id, title }, in the order chosen), and `all`:
 * select everything matching once the list is in (`#/?select=all`).
 */
const sel = { on: false, chosen: new Map(), all: false };
/** How many recipes one request of "Select all" asks for (the server's largest page). */
const PAGE = 200;
/** The selection dialogs and the download, loaded on first use. */
const loadSelect = () => import('./home-select.js');

/** Where the chosen layout is kept: 'grid' (cards) or 'list'. */
const LAYOUT_KEY = 'simmer-home-view';
/**
 * The card picture in each layout: its frame ratio (and that ratio's class in pictures.css). Cards
 * always show the thumbnail (no `sizes`, so no `srcset`): on a phone with a dense screen the
 * browser would otherwise take the full picture for every card, several times the bytes.
 */
const PIC = {
  grid: { ratio: '3 / 2', cls: 'pic-r-3-2' },
  list: { ratio: '1 / 1', cls: 'pic-r-1-1' },
};
const LAYOUTS = [{ id: 'grid', label: 'Cards', icon: 'grid' }, { id: 'list', label: 'List', icon: 'list' }];

/** The stored layout; cards when there is none, it is unknown or storage is refused. */
function readLayout() {
  try {
    return localStorage.getItem(LAYOUT_KEY) === 'list' ? 'list' : 'grid';
  } catch { return 'grid'; }
}

function writeLayout(v) {
  try { localStorage.setItem(LAYOUT_KEY, v); } catch { /* this browser keeps nothing: the choice lasts for this page */ }
}

/** Names are compared without regard to case, as the server compares them. */
const same = (a, b) => a != null && b != null && a.toLowerCase() === b.toLowerCase();
/** The list without later repeats of a name (in any case). */
const distinct = (names) => names.filter((n, i) => names.findIndex((m) => same(m, n)) === i);
/** "a", "a and b", "a, b and c". */
const sentenceList = (words) => (words.length < 2 ? words.join('') : words.slice(0, -1).join(', ') + ' and ' + words.at(-1));

/**
 * The filters and search text from the route query (empty strings dropped): `q`, `category`,
 * `tag` (one tag, the older form of the link), `tags` (an array, from the comma-separated entry)
 * and `variation` ('true': only variations, 'false': no variations; any other value is ignored).
 */
function filtersOf(query) {
  const f = {};
  for (const k of ['q', 'category', 'tag']) {
    const v = (query[k] || '').trim();
    if (v) f[k] = v;
  }
  const tags = distinct((query.tags || '').split(',').map((t) => t.trim()).filter(Boolean));
  if (tags.length) f.tags = tags;
  if (query.variation === 'true' || query.variation === 'false') f.variation = query.variation;
  return f;
}

/** Every tag the list is filtered by: `tag` and `tags` together. */
const chosenTags = (f) => distinct([f.tag, ...(f.tags || [])].filter(Boolean));

/**
 * Show the home screen: heading, filter pills, count and the card grid.
 * @param {{ main: HTMLElement, params: object, query: { q?: string, tag?: string, category?: string }, current: () => boolean }} ctx
 */
export async function show(ctx) {
  started = true;
  stopMore();
  const signal = freshRequests();
  const f = filtersOf(ctx.query);
  const listKey = listParams(f).toString();
  const entry = entryOf();
  // Back to this entry: as many recipes as it had on screen, before the router restores the scroll
  const want = shownCounts.get(entry + ' ' + listKey) || 0;
  // shown again without leaving (a reload of the route, "Try again"): asked afresh. Otherwise a
  // list read for the same query since the last change here is painted at once (no skeletons)
  // while the server is asked again (core/api.js "recent reads").
  const reshow = shownHome;
  shownHome = true;
  const cached = !reshow && state.hasTaxonomy() ? recentRead('/api/recipes?' + listKey, LIST_REUSE_MS) : null;
  const filters = el('div', { class: 'home-filters' });
  const status = el('p', { class: 'result-count muted', role: 'status', 'aria-live': 'polite' });
  const toggle = layoutToggle();
  // a cooking or app question that is not about one recipe (a recipe page has its own Ask)
  // shown where the Ask feature is on and the visitor may use the AI (it follows the session)
  const ask = button({ label: 'Ask', icon: 'ask', class: 'home-ask no-print', onClick: openAsk });
  ask.hidden = !state.aiOn('ask');
  const selectBtn = button({ label: 'Select recipes', icon: 'select', iconOnly: true, class: 'home-select no-print', onClick: () => setSelecting(true) });
  selectBtn.hidden = true;
  const bar = selectBar();
  offSession?.();
  offSession = state.onSession(() => {
    if (!ask.isConnected) { offSession?.(); offSession = null; return; }
    ask.hidden = !state.aiOn('ask');
    paintBar();
  });
  const results = el('div', { class: 'home-results' });
  const layout = readLayout();
  // data-layout is on the page before it is in the DOM: home.css widens the page for the cards
  // today's meals from the plan, between the title and the filters (views/home-today.js)
  const page = el('div', { class: 'page home', dataset: { layout } }, pageHead({ title: 'Recipes' }), todayLine().el, filters,
    el('div', { class: 'home-toolbar' }, status, ask, selectBtn, toggle), bar.el, results);
  view = { page, filters, status, toggle, results, layout, taxonomy: state.getTaxonomy(), facets: null, main: ctx.main, selectBtn, bar, total: 0, phone: window.matchMedia(PHONE), filtersButton: null, entry, more: null };
  watchPhone();
  selecting?.abort();
  selecting = null;
  sel.on = !!ctx.query.select;
  sel.all = ctx.query.select === 'all';
  sel.chosen.clear();
  paintBar();
  paintToggle();
  setKids(ctx.main, page);
  setTitle(titleFor(f));

  // the tag and category lists may have changed elsewhere: asked again unless just loaded
  const tax = loadTaxonomy({ maxAge: TAXONOMY_REUSE_MS }).catch(() => state.getTaxonomy());
  // the menus' counts are asked for as soon as the groups are known, next to the list
  const facets = tax.then((t) => (t.groups?.length ? loadFacets(f, signal) : null));
  if (cached) return showCached(ctx, f, listKey, cached, tax, facets, signal, want);

  // skeletons until the first answer: a row of pills and card shapes (or rows, in the list layout).
  // Ten card shapes, two rows of the widest grid: home.css hides the ones a narrower grid has no room for.
  setKids(filters, el('div', { class: 'filter-row', 'aria-hidden': 'true' }, Array.from({ length: 5 }, () => skeleton('pill'))));
  setKids(results, loading('Loading recipes…', view.layout === 'list'
    ? el('div', { class: 'home-skeleton home-skeleton-list' }, Array.from({ length: 6 }, () =>
      el('div', { class: 'card skeleton-row', 'aria-hidden': 'true' },
        el('span', { class: 'skeleton recipe-skeleton-thumb' }),
        el('div', { class: 'skeleton-row-text' }, el('span', { class: 'skeleton skeleton-title' }), el('span', { class: 'skeleton skeleton-line' })))))
    : el('div', { class: 'grid-cards home-skeleton' }, Array.from({ length: 10 }, () => {
      const c = skeleton('card');
      c.prepend(el('span', { class: 'skeleton recipe-skeleton-pic' }));
      return c;
    }))));

  let data;
  try {
    data = await takeEarly(listKey, signal);
  } catch (e) {
    if (e.aborted || !ctx.current()) return;
    view.taxonomy = await tax;
    if (!ctx.current()) return;
    paintFilters(f);
    paintError(e, ctx);
    return;
  }
  if (!ctx.current()) return;
  // the recipes are not held up by the tag and category lists when some are loaded already: the
  // filters are drawn again if the new lists differ
  if (state.hasTaxonomy()) {
    view.taxonomy = state.getTaxonomy();
    followTaxonomy(tax, f, ctx);
  } else {
    view.taxonomy = await tax;
    if (!ctx.current()) return;
  }
  paintFilters(f);
  paintResults(data, f);
  showFacets(facets, f, ctx);
  await restoreMore(want);
  if (!ctx.current()) return;
  if (sel.all) { sel.all = false; selectAll(); }
}

/** How long a list read earlier is painted at once when Home is shown again (ms); it is always asked again. */
const LIST_REUSE_MS = 10 * 60_000;
/** How long Home takes the tag and category lists loaded before as they are (ms). */
const TAXONOMY_REUSE_MS = 2000;
/** Whether show() painted Home and leave() has not been asked since (a second show() is a reload). */
let shownHome = false;

/**
 * show() with a list read before for this query (`cached`, from recentRead): painted at once with
 * the tag and category lists there are, then the same GET goes to the server again (304 when
 * nothing changed) and the list is painted again only when the answer differs. An error with an
 * answer is shown as it would be; no answer leaves the list there is (the shell says the
 * connection is gone).
 */
async function showCached(ctx, f, listKey, cached, tax, facets, signal, want) {
  early = null;
  view.taxonomy = state.getTaxonomy();
  const asked = revalidate('/api/recipes?' + listKey, { signal });
  paintFilters(f);
  // no group is added before the first one is checked: a changed first group is painted again,
  // and groups added meanwhile would go with it
  paintResults(cached.data, f, { gate: asked.catch(() => {}) });
  showFacets(facets, f, ctx);
  followTaxonomy(tax, f, ctx);
  if (sel.all) { sel.all = false; selectAll(); }
  let fresh;
  try {
    fresh = await asked;
  } catch (e) {
    if (e.aborted || !ctx.current() || e.status === 0) return;
    paintError(e, ctx);
    return;
  }
  if (!ctx.current() || !view) return;
  if (fresh.text !== cached.text) paintResults(fresh.data, view.shownFilters || f);
  // before show() returns, so the router restores the scroll on a page that is tall enough
  await restoreMore(want);
}

/**
 * Draw the filters again when the tag and category lists asked for by show() (`tax`) differ from
 * the ones the page was drawn with.
 */
function followTaxonomy(tax, f, ctx) {
  const mine = view;
  const was = JSON.stringify(mine.taxonomy);
  tax.then((t) => {
    if (!ctx.current() || view !== mine || !t) return;
    mine.taxonomy = t;
    if (JSON.stringify(t) !== was) paintFilters(mine.shownFilters || f);
  });
}

/**
 * Called instead of show() when only the query changed (typing in the search field, choosing a
 * filter). Keeps the page, dims the current results while the new ones load, then repaints.
 * @param {object} ctx same shape as for show()
 */
export async function update(ctx) {
  if (!view || !view.page.isConnected) return show(ctx);
  // the router asked leave() first; the page is still Home
  shownHome = true;
  // another search or filter starts again with the first group
  stopMore();
  view.entry = entryOf();
  const signal = freshRequests();
  const f = filtersOf(ctx.query);
  // a link into select mode while the page is shown (the selection is kept)
  if (ctx.query.select && !sel.on) {
    sel.all = ctx.query.select === 'all';
    setSelecting(true, { focus: false });
  }
  setTitle(titleFor(f));
  paintFilters(f);
  if (grouped()) showFacets(loadFacets(f, signal), f, ctx);
  view.results.classList.add('is-updating');
  view.results.setAttribute('aria-busy', 'true');
  let data;
  try {
    data = await api('/api/recipes?' + listParams(f), { signal });
  } catch (e) {
    if (e.aborted || !ctx.current()) return;
    paintError(e, ctx);
    return;
  }
  if (!ctx.current()) return;
  paintResults(data, f);
  if (sel.all) { sel.all = false; selectAll(); }
}

/** The list request started before the session was known (prefetch): `{ key, answer }`, used once. */
let early = null;
/**
 * Whether show() has run since the page was loaded. The early answer is for the first showing
 * only: when GET /api/me answers before this module is loaded, show() asks for the list itself and
 * prefetch() comes after it. An answer kept then would be painted by a later showing (a reload
 * after a removal, Home again after a save), without the change that led to it.
 */
let started = false;

/**
 * Ask for the list of a home route now, before the page is shown (core/router.js preload, from
 * main.js while GET /api/me is on its way). show() takes this answer, or its error, as its own
 * when it asks for the same list; the router shows the page only to a visitor who may read.
 * @param {{ query: object }} route
 */
export function prefetch({ query }) {
  if (started) return;
  const key = listParams(filtersOf(query)).toString();
  const answer = api('/api/recipes?' + key);
  answer.catch(() => { /* show() reports it */ });
  early = { key, answer };
}

/** GET /api/recipes?`key`: the prefetched answer when it is for this list, else a new request
 * (cancelled with `signal`). */
function takeEarly(key, signal) {
  const pre = early && early.key === key ? early.answer : null;
  early = null;
  return pre || api('/api/recipes?' + key, { signal });
}

/** Cancels the list and facet requests of the last show()/update(). */
let requests = null;
/** Cancel the requests of the last show()/update() and return the signal for the next ones. */
function freshRequests() {
  requests?.abort();
  requests = new AbortController();
  return requests.signal;
}

/**
 * Leaving Home (or changing its query: the router asks leave() first) cancels the requests still
 * on their way. Never blocks navigation.
 * @returns {true}
 */
export function leave() {
  requests?.abort();
  requests = null;
  shownHome = false;
  stopMore();
  // the list on screen is no longer fitted; the next one is watched anew
  labelWatch?.disconnect();
  labelWatch = null;
  // the selection is not cleared here: the router asks leave() for a change of the query too
  // (a search while selecting keeps the selection); show() starts select mode afresh
  return true;
}

/** The filters as the API takes them (the recipe list and the facet counts take the same ones). */
function filterParams(f) {
  const p = new URLSearchParams();
  if (f.q) p.set('q', f.q);
  if (f.tag) p.set('tag', f.tag);
  if (f.tags) p.set('tags', f.tags.join(','));
  if (f.category) p.set('category', f.category);
  if (f.variation) p.set('variation', f.variation);
  return p;
}

function listParams(f) {
  const p = filterParams(f);
  p.set('limit', LIMIT);
  return p;
}

/**
 * The counts of the menus' options for these filters, as `{ key, data }`, or null when they cannot
 * be loaded: the menus then work without counts.
 */
async function loadFacets(f, signal) {
  const key = filterParams(f).toString();
  try {
    return { key, data: await api('/api/facets?' + key, { signal }) };
  } catch { return null; }
}

/** Paint the menus again once their counts are in (unless the route has moved on). */
async function showFacets(pending, f, ctx) {
  const facets = await pending;
  if (!facets || !ctx.current() || !view || !grouped()) return;
  view.facets = facets;
  paintFilters(f);
}

function titleFor(f) {
  return f.q ? `Search: ${f.q}` : '';
}

// ---- filters -------------------------------------------------------------------------------

/** The hash for the current search with some filters changed (null removes one; `tags` is an array). */
function hrefWith(f, changes) {
  const q = { ...f, ...changes };
  for (const k of Object.keys(q)) if (!q[k] || (Array.isArray(q[k]) && !q[k].length)) delete q[k];
  if (q.tags) q.tags = q.tags.join(',');
  return link.home(q);
}

/** The hash with exactly these tags chosen, written the way the filter row in use writes them. */
function hrefTags(f, tags) {
  // the pill row keeps the single `tag` it always wrote; the menus write the `tags` list
  return !grouped() && tags.length < 2 ? hrefWith(f, { tag: tags[0] || null, tags: null }) : hrefWith(f, { tag: null, tags });
}

const NO_FILTERS = { category: null, tag: null, tags: null, variation: null };

const VARIATION_CHOICES = [{ value: '', label: 'All' }, { value: 'true', label: 'Only' }, { value: 'false', label: 'Hide' }];

/**
 * The "Variations" switch: the variation icon, then All | Only | Hide, a radio group (native radios: the arrow keys move
 * the choice, and each is announced with its position). Choosing one is a navigation, as a pill's
 * link is. The thumb slides from the position the last switch showed. Null while not offered.
 */
function variationSwitch(f) {
  if (!f.variation && !seenVariation) return null;
  const value = f.variation || '';
  // the name is not written out (the row is short of room): the variation icon at the start of the
  // track stands for it, with "Variations" as the group's name and as its tooltip
  const sw = el('div', { class: 'vswitch', role: 'radiogroup', 'aria-label': 'Variations', title: 'Variations', dataset: { value: shownVariation } },
    el('span', { class: 'vswitch-track' },
      el('span', { class: 'vswitch-icon', 'aria-hidden': 'true' }, icon('variation')),
      el('span', { class: 'vswitch-segs' },
        el('span', { class: 'vswitch-thumb', 'aria-hidden': 'true' }),
        VARIATION_CHOICES.map((c) => el('label', { class: 'vswitch-opt' },
          el('input', { type: 'radio', name: 'home-variation', value: c.value, checked: c.value === value, dataset: { key: 'variation:' + (c.value || 'all') } }),
          el('span', {}, c.label))))));
  sw.addEventListener('change', (e) => navigate(hrefWith(f, { variation: e.target.value || null })));
  // in the DOM, laid out at the old position, then moved: the thumb slides (home.css)
  if (shownVariation !== value) {
    requestAnimationFrame(() => { void sw.offsetWidth; sw.dataset.value = value; });
    shownVariation = value;
  }
  return sw;
}

/** The label of the menu that holds the tags of no group. */
const OTHER_TAGS = 'Other tags';

/** Whether the filter row is the menus: at least one tag group is defined. */
const grouped = () => (view?.taxonomy?.groups || []).length > 0;

/** Where the grouped row becomes the Filters button and its sheet: the phone breakpoint of the app. */
const PHONE = '(max-width: 599px)';
/** Stops following the window's width for the filter row of the last show(). */
let offPhone = null;

function paintFilters(f) {
  view.shownFilters = f;
  if (!grouped()) paintPills(f);
  else if (view.phone.matches) paintPhone(f);
  else paintMenus(f);
}

/**
 * Follow the width of the window: crossing the phone breakpoint (a phone turned, a window resized)
 * paints the grouped row in the other form. One listener at a time: the next show() and leaving
 * Home remove it, and it removes itself once its page is gone.
 */
function watchPhone() {
  offPhone?.();
  const mq = view.phone;
  const page = view.page;
  const onChange = () => {
    if (!page.isConnected || view?.page !== page) { off(); return; }
    if (grouped() && view.shownFilters) paintFilters(view.shownFilters);
  };
  mq.addEventListener('change', onChange);
  // leaving Home (not a change of its query) ends it too
  const offRoute = onRoute((r) => { if (r?.name !== 'home') off(); });
  const off = () => {
    mq.removeEventListener('change', onChange);
    offRoute();
    if (offPhone === off) offPhone = null;
  };
  offPhone = off;
}

/** The row of pills: All | categories | tags (no tag group is defined). */
function paintPills(f) {
  const { categories = [], tags = [] } = view.taxonomy || {};
  const byName = (a, b) => a.name.localeCompare(b.name);
  const chosen = chosenTags(f);
  // keep focus and horizontal scroll across the repaint (choosing a pill repaints the row)
  const old = view.filters.querySelector('.filter-row');
  const scroll = old ? old.scrollLeft : 0;
  const focused = view.filters.contains(document.activeElement) ? document.activeElement.dataset.key : null;

  const mark = (kind, item, active, href) => {
    const p = pill({ label: item.name, count: item.recipes, active, removable: true, href });
    p.dataset.key = kind + ':' + item.name;
    return p;
  };
  const catPill = (c) => mark('category', c, f.category === c.name, hrefWith(f, { category: f.category === c.name ? null : c.name }));
  // one tag at a time: choosing a tag replaces the chosen one; a link with several (`tags=a,b`)
  // shows them all active, and each can be removed
  const tagPill = (t) => {
    const active = chosen.includes(t.name);
    return mark('tag', t, active, hrefTags(f, active ? chosen.filter((c) => c !== t.name) : [t.name]));
  };
  // an active filter that the taxonomy does not list (a bookmarked URL, a renamed tag) still shows, so it can be removed
  const withActive = (active, items) => [...active.filter((a) => !items.some((i) => i.name === a)).map((name) => ({ name, recipes: null })), ...items];
  const cats = withActive(f.category ? [f.category] : [], [...categories].sort(byName));
  const allTags = [...tags].sort(byName);
  // a long tag list shows its most used tags first and the rest behind "More tags"
  const many = allTags.length > TOP_TAGS;
  const shownTags = many && !tagsOpen
    ? [...allTags].sort((a, b) => (b.recipes || 0) - (a.recipes || 0) || byName(a, b)).filter((t, i) => i < TOP_TAGS || chosen.includes(t.name))
    : allTags;
  const tgs = withActive(chosen, shownTags);
  const vary = variationSwitch(f);
  if (!cats.length && !tgs.length && !vary) { setKids(view.filters); return; }

  const all = pill({ label: 'All', active: !f.category && !chosen.length && !f.variation, href: hrefWith(f, NO_FILTERS) });
  all.dataset.key = 'all';
  const row = el('div', { class: 'filter-row' },
    all,
    cats.length ? el('div', { class: 'filter-group', role: 'group', 'aria-label': 'Categories' }, cats.map(catPill)) : null,
    tgs.length ? el('div', { class: 'filter-group', role: 'group', 'aria-label': 'Tags' }, tgs.map(tagPill)) : null,
    vary ? el('div', { class: 'filter-group filter-group-variation' }, vary) : null);
  setKids(view.filters, el('nav', { class: ['filter-nav', tagsOpen && many && 'is-open'], 'aria-label': 'Filter recipes' }, row,
    many ? moreTags(f, allTags.length - TOP_TAGS) : null));
  row.scrollLeft = scroll;
  if (focused) view.filters.querySelector(`[data-key="${CSS.escape(focused)}"]`)?.focus({ preventScroll: true });
  // bring the active pill into view on a fresh page (a bookmarked filter far along the row)
  if (!old) {
    const act = row.querySelector('.filter-group [aria-current="true"]');
    if (act && act.offsetLeft + act.offsetWidth > row.clientWidth) row.scrollLeft = act.offsetLeft - row.clientWidth / 3;
  }
}

/**
 * What each filter menu offers for the filters `f`, with the counts of `facets` (a GET /api/facets
 * answer for these filters, or null: no counts). Both forms of the grouped row are built from it:
 * the row of menus and, on a phone, the Filters sheet (views/home-filters.js).
 *
 * `menus` are, in order, Category, one per tag group in file order (a group none of whose tags any
 * recipe uses has none), then "Other tags" for the used tags no group holds. Each has `key`,
 * `label`, `value` (the chosen option's name as the menu writes it, or null), `options`
 * (`{ name, count }`, count null without counts) and `changes(name)`: the filter changes that
 * choose `name` (null: no choice in this menu) and keep the other menus' choices. `loose` are the
 * chosen tags no menu shows (a second tag of one menu, from a hand-made link).
 */
function menuModel(f, facets) {
  const { categories = [], tags = [], groups = [] } = view.taxonomy || {};
  const chosen = chosenTags(f);
  const countIn = (list, name) => (list ? (list.find((o) => same(o.name, name)) || {}).recipes ?? 0 : null);
  const menus = [];

  // only what recipes use is offered; a choice from the URL that nothing uses (any more) still shows
  const usedBy = (list, name) => (list.find((i) => same(i.name, name)) || {}).recipes || 0;
  const cats = categories.filter((c) => c.recipes > 0).map((c) => c.name).sort((a, b) => a.localeCompare(b));
  const category = f.category ? cats.find((c) => same(c, f.category)) || f.category : null;
  if (category && !cats.includes(category)) cats.unshift(category);
  if (cats.length) {
    menus.push({ key: 'category', label: 'Category', value: category, options: cats.map((name) => ({ name, count: countIn(facets?.categories, name) })),
      changes: (name) => ({ category: name }) });
  }

  const held = []; // the chosen tags a menu shows
  // a tag menu's choice replaces its own chosen tag and keeps the others, written as the `tags` list
  const tagChanges = (others) => (name) => ({ tag: null, tags: name ? [...others, name] : others });
  for (const g of groups) {
    const mine = chosen.filter((t) => g.tags.some((m) => same(m, t)));
    const others = chosen.filter((t) => !mine.includes(t));
    const options = g.tags.filter((t) => usedBy(tags, t) > 0 || same(t, mine[0]));
    // a group none of whose tags is used by any recipe has nothing to offer: no menu
    if (!options.length) continue;
    const value = mine.length ? g.tags.find((t) => same(t, mine[0])) : null;
    if (mine.length) held.push(mine[0]);
    const counts = facets ? (facets.groups || []).find((x) => same(x.name, g.name))?.tags || [] : null;
    menus.push({ key: 'group:' + g.name, label: g.name, value, options: options.map((name) => ({ name, count: countIn(counts, name) })), changes: tagChanges(others) });
  }
  // The tags no group holds share one last menu, by name, so that every tag a recipe carries can
  // be chosen here. One choice, like every menu; a tag of the URL that no recipe has still shows.
  const inGroup = (t) => groups.some((g) => g.tags.some((m) => same(m, t)));
  const mine = chosen.filter((t) => !inGroup(t));
  const others = chosen.filter((t) => !same(t, mine[0]));
  const rest = tags.filter((t) => t.recipes > 0 && !inGroup(t.name)).map((t) => t.name).sort((a, b) => a.localeCompare(b));
  if (mine.length && !rest.some((t) => same(t, mine[0]))) rest.unshift(mine[0]);
  if (rest.length) {
    const value = mine.length ? rest.find((t) => same(t, mine[0])) : null;
    if (mine.length) held.push(mine[0]);
    menus.push({ key: 'other', label: OTHER_TAGS, value, options: rest.map((name) => ({ name, count: countIn(facets?.other, name) })), changes: tagChanges(others) });
  }
  return { menus, loose: chosen.filter((t) => !held.includes(t)) };
}

/** The counts on hand for the filters `f`: the last facets answer when it is for them, else null. */
const facetsFor = (f) => (view.facets && view.facets.key === filterParams(f).toString() ? view.facets.data : null);

/**
 * The row of menus: Category | one menu per tag group, "Other tags" for the tags in no group, then
 * a removable pill for every chosen tag that no menu shows. The row wraps; nothing scrolls sideways.
 */
function paintMenus(f) {
  // counts belong to one set of filters: until the answer for these is in, the options show none
  const { menus: model, loose: looseTags } = menuModel(f, facetsFor(f));
  const chosen = chosenTags(f);
  // keep focus and an open menu across the repaint (the counts arrive after the row is painted)
  const active = view.filters.contains(document.activeElement) ? document.activeElement : null;
  const focused = active ? active.closest('[role="menu"]')?.parentElement.querySelector('[data-key]').dataset.key || active.dataset.key : null;
  const openKey = view.filters.querySelector('.filter-menu-btn[aria-expanded="true"]')?.dataset.key;
  const reopen = [];

  /** One menu: `options` are `{ name, count }`; `hrefFor(name)` is the route with that choice (null: none). */
  const menuFor = (key, label, value, options, hrefFor) => {
    const on = value != null;
    const trigger = el('button', { type: 'button', class: ['pill filter-menu-btn', on && 'is-active'], dataset: { key: 'menu:' + key } },
      el('span', {}, on ? `${label}: ${value}` : label), icon('chevron-down'));
    const ctl = menu({
      trigger, label, align: 'start', onOpen: placeMenu,
      items: options.map((o) => {
        const checked = same(o.name, value);
        // choosing the chosen option again clears it; an option that would give nothing cannot be chosen
        return { label: o.name, checked, count: o.count, disabled: o.count === 0 && !checked, onSelect: () => navigate(hrefFor(checked ? null : o.name)) };
      }),
    });
    if (trigger.dataset.key === openKey) reopen.push(ctl);
    const remove = on
      ? el('a', { class: 'pill filter-menu-remove', href: hrefFor(null), 'aria-label': `Remove ${label} filter: ${value}`, dataset: { key: 'remove:' + key } }, icon('close'))
      : null;
    return el('div', { class: ['filter-menu', on && 'is-active'] }, ctl.wrap, remove);
  };
  const built = model.map((m) => menuFor(m.key, m.label, m.value, m.options, (name) => hrefWith(f, m.changes(name))));
  const categoryMenu = model[0]?.key === 'category' ? built.shift() : null;
  const menus = built;
  // chosen tags no menu shows (a second tag of one menu, from a hand-made link): removable pills
  const loose = looseTags.map((t) => {
    const p = pill({ label: t, active: true, removable: true, href: hrefTags(f, chosen.filter((c) => c !== t)) });
    p.dataset.key = 'tag:' + t;
    return p;
  });
  const vary = variationSwitch(f);
  if (!categoryMenu && !menus.length && !loose.length && !vary) { setKids(view.filters); return; }

  const row = el('div', { class: 'filter-menu-row' },
    categoryMenu,
    categoryMenu && (menus.length || loose.length) ? el('span', { class: 'filter-sep', 'aria-hidden': 'true' }) : null,
    menus, loose,
    vary && (categoryMenu || menus.length || loose.length) ? el('span', { class: 'filter-sep', 'aria-hidden': 'true' }) : null,
    vary);
  setKids(view.filters, el('nav', { class: 'filter-menus', 'aria-label': 'Filter recipes' }, row));
  for (const ctl of reopen) ctl.open();
  if (focused && !reopen.length) {
    // a removed choice takes its remove control with it: focus goes to that menu's button, else to the row's first control
    const next = view.filters.querySelector(`[data-key="${CSS.escape(focused)}"]`)
      || view.filters.querySelector(`[data-key="${CSS.escape(focused.replace(/^remove:/, 'menu:'))}"]`)
      || view.filters.querySelector('[data-key]');
    next?.focus({ preventScroll: true });
  }
}

/** How many filters are chosen: the category, each chosen tag, and Only or Hide of Variations. */
const chosenCount = (f) => (f.category ? 1 : 0) + chosenTags(f).length + (f.variation ? 1 : 0);

/** The chip of a chosen Variations position. */
const VARIATION_CHIP = { true: 'Only variations', false: 'Variations hidden' };

/**
 * The grouped row on a phone: one line with a "Filters" button, which opens every menu in a bottom
 * sheet (views/home-filters.js), then one removable chip per chosen filter (links to the route
 * without it). The line wraps when many are chosen; nothing scrolls sideways. The button is kept
 * across repaints, so the sheet gives focus back to it even when the counts repainted the row
 * meanwhile.
 */
function paintPhone(f) {
  const { menus } = menuModel(f, null);
  const offered = menus.length > 0 || !!f.variation || seenVariation;
  const chosen = chosenTags(f);
  const n = chosenCount(f);
  if (!offered && !n) { setKids(view.filters); return; }
  const focused = view.filters.contains(document.activeElement) ? document.activeElement.dataset.key : null;

  const btn = view.filtersButton ||= el('button', { type: 'button', class: 'pill filter-sheet-btn', 'aria-haspopup': 'dialog', dataset: { key: 'filters' } });
  btn.onclick = () => openFilters(view.shownFilters);
  setKids(btn, icon('filter'), el('span', {}, 'Filters'), n ? el('span', { class: 'count' }, String(n)) : null);
  if (n) btn.setAttribute('aria-label', `Filters, ${n} chosen`); else btn.removeAttribute('aria-label');

  const chip = (key, label, href) => {
    const p = pill({ label, active: true, removable: true, href });
    p.dataset.key = 'chip:' + key;
    return p;
  };
  const chips = [
    f.category ? chip('category', f.category, hrefWith(f, { category: null })) : null,
    ...chosen.map((t) => chip('tag:' + t, t, hrefTags(f, chosen.filter((c) => c !== t)))),
    f.variation ? chip('variation', VARIATION_CHIP[f.variation], hrefWith(f, { variation: null })) : null,
  ];
  setKids(view.filters, el('nav', { class: 'filter-phone', 'aria-label': 'Filter recipes' },
    el('div', { class: 'filter-phone-row' }, btn, chips)));
  // a removed chip takes the focus with it: the Filters button gets it
  if (focused) (view.filters.querySelector(`[data-key="${CSS.escape(focused)}"]`) || btn).focus({ preventScroll: true });
}

/** The Filters sheet, loaded on first use. */
const loadFilters = () => import('./home-filters.js');

/**
 * Open the Filters sheet for the route's filters `f`. Its choices are staged and applied with one
 * navigation (the router closes every sheet on navigation, so a choice cannot navigate at once).
 */
function openFilters(f) {
  const page = view.page;
  return withModule(loadFilters, (mod) => mod.openFilters({
    filters: { q: f.q, category: f.category, tags: chosenTags(f), variation: f.variation },
    counts: facetsFor(f),
    model: (staged, facets) => menuModel(staged, facets).menus,
    variations: !!f.variation || seenVariation,
    facetsQuery: (staged) => filterParams({ ...staged, tags: staged.tags.length ? staged.tags : null }).toString(),
    apply: (staged) => {
      const to = hrefWith(f, { category: staged.category || null, tag: null, tags: staged.tags, variation: staged.variation || null });
      if (to === hrefWith(f, { tag: null, tags: chosenTags(f) })) return false;
      navigate(to);
      return true;
    },
  }), () => view?.page === page && page.isConnected);
}

/**
 * Keep an open menu inside the window: it opens from its button's left edge, and from the right
 * edge instead when it would reach past the window. (On phones the menu is a bottom sheet.)
 */
function placeMenu(list) {
  list.classList.add('menu-start');
  if (list.getBoundingClientRect().right > document.documentElement.clientWidth - 8) list.classList.remove('menu-start');
}

/** The "More tags" / "Fewer tags" toggle at the end of a long filter row. */
function moreTags(f, hidden) {
  const b = pill({ label: tagsOpen ? 'Fewer tags' : 'More tags', count: tagsOpen ? null : hidden, icon: tagsOpen ? 'chevron-up' : 'chevron-down', class: 'pill-more', onClick: () => {
    tagsOpen = !tagsOpen;
    paintFilters(f);
  } });
  b.removeAttribute('aria-pressed');
  b.setAttribute('aria-expanded', String(tagsOpen));
  b.dataset.key = 'more';
  return b;
}

// ---- Ask -------------------------------------------------------------------------------------

/** Open the general Ask panel. Its module is loaded on the first click: the list does not wait for it. */
let askLoading = false;
/** Stops following the session for the Ask button. */
let offSession = null;
async function openAsk() {
  if (askLoading) return; // a second click while the module loads would open a second panel
  askLoading = true;
  try { (await import('./recipe-ask.js')).openAsk(); } finally { askLoading = false; }
}

// ---- layout toggle -------------------------------------------------------------------------

/**
 * "Cards | List": two toggle buttons (aria-pressed); hidden until there are results to lay out.
 * They are icons at every width: the name is the tooltip and the accessible name.
 */
function layoutToggle() {
  const g = el('div', { class: 'view-toggle no-print', role: 'group', 'aria-label': 'Layout', hidden: true },
    LAYOUTS.map((l) => el('button', { type: 'button', 'aria-label': l.label, title: l.label, dataset: { view: l.id } }, icon(l.icon))));
  g.addEventListener('click', (e) => {
    const b = e.target.closest('button[data-view]');
    if (b) setLayout(b.dataset.view);
  });
  return g;
}

function paintToggle() {
  for (const b of view.toggle.querySelectorAll('button[data-view]')) b.setAttribute('aria-pressed', String(b.dataset.view === view.layout));
}

/**
 * Switch the layout: remember it, tell home.css (data-layout on the page, also when no list is on
 * screen) and lay out the cards on screen again (the buttons stay, so focus does too).
 */
function setLayout(v) {
  if (v === view.layout) return;
  view.layout = v;
  view.page.dataset.layout = v;
  writeLayout(v);
  paintToggle();
  // the list is laid out again in place: its pictures stay loaded (new <img>s would fade in again)
  // and the count is not repainted (the live region would say it again)
  const list = view.results.querySelector('ul.recipe-grid');
  if (list) { relayout(list); fitLabels(list); }
}

/** Turn the cards already on screen into rows or back: the class and the frame ratio. */
function relayout(list) {
  const rows = view.layout === 'list';
  const pic = PIC[view.layout];
  list.classList.toggle('is-list', rows);
  for (const frame of list.querySelectorAll('.recipe-card-media > .pic')) {
    frame.classList.replace(PIC[rows ? 'grid' : 'list'].cls, pic.cls);
  }
}

// ---- results -------------------------------------------------------------------------------

/**
 * Paint a first group (a list answer) as the list on screen, with the paging row under it when
 * there are more. `gate`: a promise no further group is asked for before (showCached).
 */
function paintResults(data, f, { gate = null } = {}) {
  const hadFocus = !!view.more?.row.contains(document.activeElement);
  stopMore();
  const recipes = data?.recipes || [];
  const total = data?.total ?? recipes.length;
  view.results.classList.remove('is-updating');
  view.results.removeAttribute('aria-busy');
  const chosen = chosenTags(f);
  const filtered = !!(f.q || chosen.length || f.category || f.variation);
  view.toggle.hidden = !recipes.length;
  view.total = recipes.length ? total : 0;
  view.selectBtn.hidden = !recipes.length || sel.on;
  // the first variation in a list answer brings the Variations switch (repainted at once)
  if (!seenVariation && recipes.some((r) => r.variation === true)) {
    seenVariation = true;
    paintFilters(f);
  }
  // an answer that is not the whole collection (a filter, a search, more recipes than one page)
  // can hide the variations there are: ask once per visit whether the collection has any
  if (!seenVariation && !view.variationAsked && (filtered || recipes.length < total)) {
    view.variationAsked = true;
    const asked = view;
    api('/api/recipes?variation=true&limit=1').then((d) => {
      if (!d || !(d.total > 0)) return;
      seenVariation = true;
      if (view === asked && view.page.isConnected && view.shownFilters) paintFilters(view.shownFilters);
    }, () => { /* no switch: the list works without it */ });
  }

  if (!recipes.length) {
    view.status.textContent = filtered ? 'No recipes found.' : '';
    view.status.hidden = !filtered;
    view.status.classList.toggle('vh', filtered); // the empty state says it on screen; the live region tells screen readers
    if (!filtered) view.filters.hidden = true;
    setKids(view.results, filtered ? noResults(f) : noRecipes());
    return;
  }
  view.filters.hidden = false;
  view.status.hidden = false;
  view.status.classList.remove('vh');
  const list = recipeList(recipes);
  const st = startMore(list, f, recipes, total, gate);
  setKids(view.results, list, st.row);
  paintStatus(st);
  markList();
  paintBar();
  if (hadFocus) (st.more() ? st.btn : list.querySelector('.recipe-card'))?.focus();
  watchMore(st);
}

/**
 * The status line: how many recipes match, with the active filters named too (on a phone the
 * active pill can be scrolled out of view): "2 variations in Bread tagged baking for “rye”",
 * "12 recipes tagged quick, variations hidden"; "Showing 100 of 132 recipes tagged quick" while
 * there are more. Written once per group: it is a live region, so a group added is announced.
 */
function paintStatus(st) {
  const f = st.f;
  const chosen = chosenTags(f);
  const words = plural(st.total, f.variation === 'true' ? 'variation' : 'recipe') + (f.category ? ` in ${f.category}` : '') + (chosen.length ? ` tagged ${sentenceList(chosen)}` : '')
    + (f.q ? ` for “${f.q}”` : '') + (f.variation === 'false' ? ', variations hidden' : '');
  view.status.textContent = st.more() ? `Showing ${st.list.children.length} of ${words}` : words;
}

// ---- more groups -----------------------------------------------------------------------------

/**
 * How many recipes (the list's position in the server's order) a history entry had on screen, by
 * `entry + ' ' + list key`: Back to it asks for as many again (restoreMore). Module memory: a
 * reload starts with the first group, as the router's scroll positions start afresh.
 */
const shownCounts = new Map();
/** How many entries shownCounts keeps (the oldest goes first). */
const COUNTS_KEPT = 50;

/** The router's id of the history entry shown (core/router.js gives each entry one). */
const entryOf = () => history.state?.simmerNav || '';

/** Note how far the list on screen goes, for its history entry. */
function remember(st) {
  const k = view.entry + ' ' + st.key;
  shownCounts.delete(k);
  shownCounts.set(k, st.offset);
  if (shownCounts.size > COUNTS_KEPT) shownCounts.delete(shownCounts.keys().next().value);
}

/**
 * The paging state of a list just painted (view.more): where the next group starts (`offset`, the
 * position in the server's answer, which counts the recipes skipped as already shown), `total`,
 * the ids on screen, and the row under the list with "Show more" and the place for an error.
 * Its requests go with the show()/update() that painted it (`requests`), so the next one and
 * leave() cancel them; `dead` marks a list that is no longer the one on screen.
 */
function startMore(list, f, recipes, total, gate) {
  const btn = button({ label: 'Show more', variant: 'quiet', class: 'home-more-btn', onClick: () => loadMore(st, { byButton: true }) });
  const msg = el('p', { class: 'home-more-msg', 'aria-live': 'polite' });
  const st = {
    list, f, key: listParams(f).toString(), signal: requests?.signal, gate,
    offset: recipes.length, total, ids: new Set(recipes.map((r) => r.id)),
    row: el('div', { class: 'home-more no-print' }, btn, msg), btn, msg,
    busy: null, byButton: false, failed: false, dead: false, observer: null, restoring: false,
    // an empty group also ends it: the collection got shorter since the total was counted
    more: () => !st.dead && st.offset < st.total,
  };
  st.row.hidden = !st.more();
  view.more = st;
  remember(st);
  return st;
}

/** The list on screen is going: no group is asked for or added to it any more. */
function stopMore() {
  const st = view?.more;
  if (!st) return;
  st.dead = true;
  st.observer?.disconnect();
  st.observer = null;
  view.more = null;
}

/** The space below the window in which the end of the list starts the next group: one and a half screens. */
const MORE_MARGIN = '0px 0px 150% 0px';

/**
 * Ask for the next group when the row under the list comes near the window. The row is watched
 * again after each group: one still near (a tall window, a short group) asks for the next at once.
 */
function watchMore(st) {
  if (!st.more()) return;
  if (!st.observer) {
    if (typeof IntersectionObserver === 'undefined') return; // the button does it
    st.observer = new IntersectionObserver((entries) => {
      // after a failure the button asks again, not the scrolling
      if (entries.some((e) => e.isIntersecting) && !st.failed) loadMore(st);
    }, { rootMargin: MORE_MARGIN });
  }
  st.observer.unobserve(st.row);
  st.observer.observe(st.row);
}

/**
 * Ask for the next group (`limit` recipes from `offset`) and add it to the list. One request at a
 * time: a second call while one is on its way gets that one. `byButton`: "Show more" asked, so
 * focus stays on it, or goes to the first card added when it goes away.
 * @returns {Promise<void>}
 */
function loadMore(st, { limit = Number(LIMIT), byButton = false } = {}) {
  if (!st.more()) return Promise.resolve();
  // the button pressed while the end of the list already asked: that answer is the button's
  if (byButton) st.byButton = true;
  if (st.busy) return st.busy;
  st.busy = (async () => {
    if (st.gate) await st.gate;
    if (!st.more()) return;
    setKids(st.msg);
    setBusy(st.btn, true, 'Loading…');
    const p = filterParams(st.f);
    p.set('limit', String(limit));
    p.set('offset', String(st.offset));
    let d;
    try {
      d = await api('/api/recipes?' + p, { signal: st.signal });
    } catch (e) {
      if (e.aborted || st.dead) return;
      st.failed = true;
      setBusy(st.btn, false);
      setKids(st.msg, 'More recipes could not be loaded. ', describeError(e));
      if (st.byButton) st.btn.focus({ preventScroll: true });
      return;
    }
    if (st.dead || view?.more !== st) return;
    st.failed = false;
    setBusy(st.btn, false);
    addGroup(st, d, st.byButton);
  })().finally(() => { st.busy = null; st.byButton = false; });
  return st.busy;
}

/** Append a group's cards (those not on screen yet) as the first ones are: layout, labels, select mode. */
function addGroup(st, d, byButton) {
  const got = d?.recipes || [];
  st.total = d?.total ?? st.total;
  st.offset = got.length ? st.offset + got.length : st.total;
  const fresh = got.filter((r) => !st.ids.has(r.id));
  for (const r of fresh) st.ids.add(r.id);
  const lis = fresh.map((r) => card(r, PIC[view.layout]));
  st.list.append(...lis);
  view.total = st.total;
  if (lis.length) fitLabels(st.list, lis);
  markList();
  // the first variation in a group brings the Variations switch, as in the first group
  if (!seenVariation && fresh.some((r) => r.variation === true)) {
    seenVariation = true;
    paintFilters(view.shownFilters || st.f);
  }
  // while Back asks for several groups, the line is written (and announced) once, at the end
  if (!st.restoring) paintStatus(st);
  paintBar();
  remember(st);
  if (st.more()) {
    // the button moved down with the cards added: it keeps the focus, and the page stays put
    if (byButton) st.btn.focus({ preventScroll: true });
    watchMore(st);
    return;
  }
  // everything is in: the row goes, and focus with it to the first card added
  const focused = st.row.contains(document.activeElement) || (byButton && document.activeElement === document.body);
  st.observer?.disconnect();
  st.observer = null;
  if (focused) (lis[0]?.querySelector(':scope > .recipe-pick input') || lis[0]?.querySelector('.recipe-card') || st.list.querySelector('.recipe-card'))?.focus();
  st.row.hidden = true;
}

/**
 * Back to a list that had `want` recipes on screen: ask for the groups up to there (pages of up
 * to 200, in order) before show() returns, so the router restores the scroll position on a page
 * as tall as the one left.
 */
async function restoreMore(want) {
  const st = view?.more;
  if (!st || !st.more() || st.offset >= want) return;
  st.restoring = true;
  try {
    while (st.more() && st.offset < want && !st.failed) {
      const before = st.offset;
      await loadMore(st, { limit: Math.min(PAGE, want - st.offset) });
      if (st.offset === before) break;
    }
  } finally { st.restoring = false; }
  if (view?.more === st) paintStatus(st);
}

function recipeList(recipes) {
  const list = el('ul', { class: ['grid-cards recipe-grid', view.layout === 'list' && 'is-list'], 'aria-label': 'Recipes' }, recipes.map((r, i) => card(r, PIC[view.layout], i < FIRST_ROW)));
  // a title cut to two lines (home.css) says the rest on hover; one that fits has no tooltip
  list.addEventListener('mouseover', (e) => {
    const h = e.target instanceof Element ? e.target.closest('.card-title') : null;
    if (!h) return;
    if (h.scrollHeight > h.clientHeight + 1) h.title = h.textContent;
    else h.removeAttribute('title');
  });
  watchLabels(list);
  return list;
}

// ---- one line of labels per card (Cards layout) ------------------------------------------------
// home.css keeps a card's labels on one line there. Which of them fit depends on the card's width
// and the labels' own, so it is measured: the labels that do not fit are hidden and "+N" counts
// them with the tags the card never showed. The List layout wraps its labels and hides none.

/** What "+N" of a card stands for before any fitting: the tags past CARD_TAGS. Keyed by the +N element. */
const moreOf = new WeakMap();
let labelWatch = null;

/** Fit the labels of this list now and whenever its width changes (one list is watched at a time). */
function watchLabels(list) {
  labelWatch?.disconnect();
  labelWatch = null;
  if (typeof ResizeObserver === 'undefined') { requestAnimationFrame(() => fitLabels(list)); return; }
  let width = -1;
  // called once on observe (the first fit, when the list is in the page), then on every resize;
  // only a new width matters: fitting changes the list's height
  labelWatch = new ResizeObserver(([entry]) => {
    if (!list.isConnected) return;
    const w = Math.round(entry.contentRect.width);
    if (w === width) return;
    width = w;
    fitLabels(list);
  });
  labelWatch.observe(list);
  // no second pass for fonts: the app uses the system's fonts only (no @font-face), which are
  // there when the labels are first measured
}

/**
 * Show the labels that fit on one line (always the first), count the rest in "+N". Three passes:
 * write, read, write. `items`: only these cards of the list (a group just added), else all.
 */
function fitLabels(list, items = null) {
  const fit = !list.classList.contains('is-list');
  const boxes = items ? items.flatMap((li) => [...li.querySelectorAll('.recipe-card .tags')]) : [...list.querySelectorAll('.recipe-card .tags')];
  const rows = boxes.map((box) => {
    const more = box.querySelector('.tag-more');
    return { box, more, labels: [...box.querySelectorAll('.tag')], rest: moreOf.get(more) || [] };
  }).filter((r) => r.more);
  for (const r of rows) {
    for (const l of r.labels) l.hidden = false;
    r.box.classList.remove('is-tight'); // measured at their full widths
    // measured at its widest: every label hidden but the first
    r.more.hidden = false;
    r.more.firstChild.textContent = `+${r.rest.length + r.labels.length - 1}`;
  }
  if (fit && rows.length) {
    const gap = parseFloat(getComputedStyle(rows[0].box).columnGap) || 0;
    for (const r of rows) {
      const left = r.box.getBoundingClientRect().left;
      const room = r.box.clientWidth;
      const ends = r.labels.map((l) => l.getBoundingClientRect().right - left);
      const moreWidth = r.more.getBoundingClientRect().width;
      const n = ends.length;
      if (!r.rest.length && ends[n - 1] <= room + 0.5) r.keep = n;
      else {
        r.keep = 1;
        for (let k = Math.min(n, r.rest.length ? n : n - 1); k > 1; k--) if (ends[k - 1] + gap + moreWidth <= room + 0.5) { r.keep = k; break; }
      }
    }
  }
  for (const r of rows) {
    const keep = fit ? r.keep : r.labels.length;
    r.labels.forEach((l, i) => { l.hidden = i >= keep; });
    r.box.classList.toggle('is-tight', fit && keep === 1);
    const names = [...r.labels.slice(keep).map((l) => l.textContent), ...r.rest];
    r.more.hidden = !names.length;
    r.more.firstChild.textContent = `+${names.length}`;
    r.more.title = names.join(', ');
  }
}

/**
 * One recipe card: the whole card is one link. The main picture leads (the thumbnail, 3:2,
 * cropped to fill; alt text empty because the link already says the title); a recipe without a
 * picture, or whose picture fails to load, gets the quiet placeholder in the same space. In the
 * list layout the same card is a row with a small square picture (home.css lays it out). The
 * cards of the first row (`first`) load their pictures at once and first: they are what the page
 * shows before any scrolling.
 */
function card(r, pic = PIC.grid, first = false) {
  const time = r.total_minutes ?? r.cook_minutes;
  const meta = [
    time != null ? el('span', {}, icon('clock'), el('span', {}, mins(time))) : null,
    r.servings ? el('span', {}, icon('servings'), el('span', {}, 'Serves ' + r.servings)) : null,
  ].filter(Boolean);
  const staleMsg = r.diagnostic?.message || 'The current file could not be read; an older version is shown.';
  // a card names the category and a few tags; a tag that repeats the category is left out, and
  // the rest are counted ("+3"): the recipe page lists them all
  const cats = r.categories || [];
  const catKeys = new Set(cats.map((c) => c.toLowerCase()));
  const tags = (r.tags || []).filter((t) => !catKeys.has(t.toLowerCase()));
  // always there when the card has a label: fitLabels counts the labels that do not fit in it
  const more = el('span', { class: 'tag-more', title: tags.slice(CARD_TAGS).join(', '), hidden: tags.length <= CARD_TAGS },
    el('span', {}, `+${Math.max(0, tags.length - CARD_TAGS)}`), vh(' more'));
  moreOf.set(more, tags.slice(CARD_TAGS));
  // no description: the first ingredients stand in for it ("Apples, oats, brown sugar")
  const names = r.description ? '' : (r.ingredient_names || []).join(', ');
  const text = r.description || (names && names[0].toUpperCase() + names.slice(1));
  const labels = [
    r.stale ? tag('stale', 'stale', { title: staleMsg }) : null,
    r.stale ? vh(`, the current file cannot be read: ${staleMsg}`) : null,
    // a variation of another recipe (its front matter names the original), docs/DRAFTS.md
    r.variation === true ? el('span', { class: 'tag tag-variation', title: 'Variation' }, icon('variation', { size: 'sm' }), el('span', {}, 'Variation')) : null,
    ...cats.map((c) => tag(c, 'cat')),
    ...tags.slice(0, CARD_TAGS).map((t) => tag(t)),
  ].filter(Boolean);
  if (labels.length) labels.push(more);
  return el('li', { dataset: { id: r.id, title: r.title } },
    el('a', { class: ['card card-link recipe-card', r.image ? 'has-pic' : 'no-pic'], href: link.recipe(r.id), dataset: { id: r.id } },
      el('div', { class: 'recipe-card-media' }, pictureFrame(r.image, { alt: '', thumb: true, ratio: pic.ratio, title: r.title, lazy: !first, priority: first ? 'high' : null })),
      el('div', { class: 'recipe-card-head' },
        el('h2', { class: 'card-title' }, r.title),
        text ? el('p', { class: 'card-text' }, text) : null),
      el('div', { class: 'recipe-card-foot' },
        meta.length ? el('div', { class: 'meta' }, meta) : null,
        labels.length ? el('div', { class: 'tags' }, labels) : null)));
}

function noRecipes() {
  // adding follows `can.add`; "Log in" only where logging in would let this visitor add
  const mayAdd = state.can('add');
  const viaLogin = state.loginWouldHelp('add');
  const actions = mayAdd ? [button({ label: 'Add recipe', icon: 'plus', variant: 'primary', href: link.add() })]
    : viaLogin ? [button({ label: 'Log in', icon: 'login', href: link.login(link.add()) })] : [];
  return emptyState({
    icon: 'book', title: 'No recipes yet',
    message: mayAdd ? 'Add your first recipe: type it in, or take it from a web page, some text or a picture.'
      : viaLogin ? 'Log in to add the first recipe.' : 'There is nothing here yet.',
    actions,
  });
}

function noResults(f) {
  const what = f.q ? `No recipes match “${f.q}”` : 'No recipes with these filters';
  const actions = [];
  const chosen = chosenTags(f);
  // the filters named in the sentences; Hide is said on its own ("with variations hidden")
  const filters = [f.category ? `category “${f.category}”` : null, ...chosen.map((t) => `tag “${t}”`), f.variation === 'true' ? 'Variations' : null].filter(Boolean);
  const hidden = f.variation === 'false';
  if (f.q) actions.push(button({ label: 'Clear search', icon: 'close', variant: filters.length || hidden ? 'default' : 'primary', onClick: () => { setQuery({ q: null }, { push: true }); view.page.querySelector('h1')?.focus({ preventScroll: true }); } }));
  if (filters.length || hidden) actions.push(button({ label: 'Clear filters', href: hrefWith(f, NO_FILTERS) }));
  const filterWords = sentenceList(filters);
  // several tags: the filters only fail together, so the way out is to remove one of them
  const several = chosen.length > 1;
  if (!f.q && f.variation === 'true' && filters.length === 1) {
    return emptyState({ icon: 'variation', title: 'No variations', message: 'No recipe is a variation of another one.', actions });
  }
  if (!f.q && hidden && !filters.length) {
    return emptyState({ icon: 'variation', title: 'No recipes with variations hidden', message: 'Every recipe is a variation of another one. Set Variations to All to see them.', actions });
  }
  const withHidden = hidden ? ' with variations hidden' : '';
  const ways = [several ? `remove one of the filters (${filterWords})` : filterWords ? `remove the ${filterWords} filter` : null, hidden ? 'show the hidden variations' : null].filter(Boolean);
  return emptyState({
    icon: 'search', title: what,
    message: f.q
      ? 'Search looks in titles, ingredients and steps. Try a shorter or different word' + ways.map((w) => `, or ${w}`).join('') + '.'
      : several ? `No recipe has the ${filterWords} together${withHidden}. Remove one of them${hidden ? ' or show the hidden variations' : ''}.`
        : `Nothing has the ${filterWords}${withHidden}. Try another filter${hidden ? ' or show the hidden variations' : ''}.`,
    actions,
  });
}

function paintError(e, ctx) {
  stopMore();
  view.results.classList.remove('is-updating');
  view.results.removeAttribute('aria-busy');
  view.status.hidden = true;
  view.toggle.hidden = true;
  view.selectBtn.hidden = true;
  const again = button({ label: 'Try again', icon: 'refresh', size: 'sm', onClick: () => update(ctx) });
  // no answer from the server, and this browser keeps the shopping lists (core/offline.js): the
  // recipes need the server, the list does not
  if (offline.noAnswer(e) && offline.active() && state.shoppingOn()) {
    setKids(view.results, emptyState({ icon: 'cart', title: 'The recipes need the server', headingLevel: 2,
      message: 'The server cannot be reached from here, so the recipes cannot be shown. The shopping list is kept on this device.',
      actions: [button({ label: 'Open the shopping list', icon: 'cart', variant: 'primary', href: link.shopping() }), again] }));
    view.results.firstElementChild.classList.add('home-offline');
    return;
  }
  setKids(view.results, errorBanner(e, ' ', again));
}

// ---- select mode -----------------------------------------------------------------------------

/** Cancels the pages "Select all" is still asking for. */
let selecting = null;

/**
 * The bar of select mode: the count (a live region), Select all, Clear, Export, Remove and Done.
 * Built once per page; paintBar() shows, hides and labels it.
 */
function selectBar() {
  const count = el('p', { class: 'select-count', role: 'status', 'aria-live': 'polite' });
  const msg = el('div', { class: 'select-msg' });
  const all = button({ label: 'Select all', class: 'select-all', size: 'sm', onClick: () => selectAll() });
  const clear = button({ label: 'Clear', size: 'sm', onClick: () => { sel.chosen.clear(); markList(); paintBar(); announce('No recipes selected.'); } });
  const exp = button({ label: 'Export', icon: 'download', size: 'sm', onClick: () => withModule(loadSelect, (m) => m.exportRecipes([...sel.chosen.values()], exp, msg)) });
  const remove = button({ label: 'Remove', icon: 'trash', variant: 'danger', size: 'sm', onClick: openRemove });
  const done = button({ label: 'Done', icon: 'close', variant: 'quiet', size: 'sm', onClick: () => setSelecting(false) });
  const el_ = el('div', { class: 'select-bar no-print', role: 'region', 'aria-label': 'Selected recipes', hidden: true },
    count, el('div', { class: 'select-actions' }, all, clear, exp, remove, done), msg);
  return { el: el_, count, msg, all, clear, exp, remove, done };
}

/** Show the bar as select mode and the selection are now. */
function paintBar() {
  if (!view?.bar) return;
  const { bar } = view;
  const n = sel.chosen.size;
  bar.el.hidden = !sel.on;
  view.selectBtn.hidden = sel.on || !view.total;
  if (!sel.on) return;
  bar.count.textContent = n ? `${plural(n, 'recipe')} selected` : 'No recipes selected';
  if (!bar.all.disabled) bar.all.querySelector(':scope > span').textContent = view.total ? `Select all ${view.total}` : 'Select all';
  bar.all.hidden = !view.total;
  bar.clear.disabled = !n;
  bar.exp.disabled = !n;
  bar.remove.hidden = !state.can('remove');
  bar.remove.disabled = !n;
}

/**
 * Escape leaves select mode, like Done. Not while a dialog is open (Escape closes that), not when
 * something else has taken the key (a menu), not while the phone's search field is open (Escape
 * closes that) and not from a text field (Escape empties the search field).
 */
document.addEventListener('keydown', (e) => {
  if (e.key !== 'Escape' || !sel.on || e.defaultPrevented || !view?.page.isConnected) return;
  if (document.querySelector('dialog[open]') || document.querySelector('.topbar.is-searching')) return;
  const t = e.target;
  if (t instanceof HTMLTextAreaElement || t instanceof HTMLSelectElement || (t instanceof HTMLInputElement && t.type !== 'checkbox') || t?.isContentEditable) return;
  setSelecting(false);
});

/** Whether the address asks for select mode (`select=`). */
const hasSelectParam = () => new URLSearchParams(location.hash.split('?')[1] || '').has('select');

/** Enter or leave select mode. Leaving clears the selection and gives the cards their links back. */
function setSelecting(on, { focus = true, url = true } = {}) {
  if (!view) return;
  sel.on = on;
  if (!on) {
    selecting?.abort();
    selecting = null;
    sel.chosen.clear();
    sel.all = false;
    setKids(view.bar.msg);
    if (view.bar.all.disabled) setBusy(view.bar.all, false);
  }
  markList();
  paintBar();
  if (on && focus) view.bar.done.focus();
  if (!on) {
    if (focus) view.selectBtn.focus();
    // a link into select mode (`select=`) is dropped from the address once select mode ends
    if (url && hasSelectParam()) setQuery({ select: null });
  }
}

/**
 * Put the cards on screen into the state of select mode: a checkbox at the top left of each card,
 * the card's link turned off (a click on the card ticks the box), and the chosen ones marked.
 */
function markList() {
  const list = view?.results.querySelector('ul.recipe-grid');
  if (!list) return;
  list.classList.toggle('is-selecting', sel.on);
  for (const li of list.children) {
    const a = li.querySelector('.recipe-card');
    let box = li.querySelector(':scope > .recipe-pick');
    if (!sel.on) {
      box?.remove();
      li.classList.remove('is-selected');
      if (a && a.dataset.href) { a.setAttribute('href', a.dataset.href); delete a.dataset.href; }
      continue;
    }
    if (!box) {
      const input = el('input', { type: 'checkbox' });
      input.addEventListener('change', () => choose(li, input.checked));
      box = el('label', { class: 'recipe-pick' }, input, vh(li.dataset.title));
      li.prepend(box);
      // the card is not a link while selecting: a click anywhere on it ticks the box
      if (a && a.hasAttribute('href')) { a.dataset.href = a.getAttribute('href'); a.removeAttribute('href'); }
      if (a && !a.dataset.picks) {
        a.dataset.picks = '1';
        a.addEventListener('click', (e) => {
          if (!sel.on) return;
          e.preventDefault();
          const i = li.querySelector(':scope > .recipe-pick input');
          if (i) { i.checked = !i.checked; choose(li, i.checked); }
        });
      }
    }
    const on = sel.chosen.has(li.dataset.id);
    box.querySelector('input').checked = on;
    li.classList.toggle('is-selected', on);
  }
}

function choose(li, on) {
  if (on) sel.chosen.set(li.dataset.id, { id: li.dataset.id, title: li.dataset.title });
  else sel.chosen.delete(li.dataset.id);
  li.classList.toggle('is-selected', on);
  paintBar();
}

/**
 * Select every recipe that matches the search and filters shown, also those beyond the cards on
 * screen: the list is asked for page by page (`limit` 200, `offset`).
 */
async function selectAll() {
  if (!view || !view.shownFilters) return;
  const f = view.shownFilters;
  const btn = view.bar.all;
  selecting?.abort();
  selecting = new AbortController();
  const { signal } = selecting;
  const asked = view;
  setKids(view.bar.msg);
  setBusy(btn, true, 'Selecting…');
  const found = [];
  try {
    const p = filterParams(f);
    p.set('limit', String(PAGE));
    for (let offset = 0, total = Infinity; offset < total;) {
      p.set('offset', String(offset));
      const d = await api('/api/recipes?' + p, { signal });
      total = d.total ?? 0;
      const got = d.recipes || [];
      found.push(...got);
      if (!got.length) break;
      offset += got.length;
    }
  } catch (e) {
    if (e.aborted || view !== asked) return;
    setBusy(btn, false);
    paintBar();
    withModule(loadSelect, (m) => m.selectFailed(e, view.bar.msg));
    return;
  }
  if (view !== asked || !sel.on) return;
  for (const r of found) sel.chosen.set(r.id, { id: r.id, title: r.title });
  setBusy(btn, false);
  markList();
  paintBar();
  announce(`${plural(found.length, 'recipe')} selected${sel.chosen.size > found.length ? `, ${sel.chosen.size} in all` : ''}.`);
}

/** Remove: the server's preview in a dialog; after a removal, select mode ends and the list is asked for again. */
function openRemove() {
  const items = [...sel.chosen.values()];
  if (!items.length) return;
  withModule(loadSelect, (m) => m.openRemove(items, {
    onRemoved: () => {
      const linked = hasSelectParam();
      setSelecting(false, { focus: false, url: false });
      state.dataChanged();
      // the list again, without what was removed: dropping `select=` from the address asks for it
      if (linked) setQuery({ select: null }); else reload();
    },
  }));
}
