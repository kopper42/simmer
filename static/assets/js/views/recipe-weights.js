// Amounts by weight on the recipe page (#/r/:id): a small toggle button "By weight" (aria-pressed)
// at the right end of the Ingredients heading row, shown when the recipe has an amount that could
// be weighed (`weighable` of GET /api/recipes/{id}). By weight asks the server to convert the recipe
// as it is (core/weights.js `convert`: the scale endpoint with `weights` and no target) and shows the
// answer in place: the ingredient list and the method (step chips carry amounts too). It is a view:
// nothing is saved. An error shows a banner under the heading row and turns the toggle off.
//
// While it is on, an icon-only "Weight options" menu (core/ui.js `menu`) sits left of the toggle,
// so the toggle does not move when it comes and goes. Its two settings are menuitemcheckbox items:
// "Liquids" (`what` 'all' instead of 'dry') and "Small spoon amounts" (`small_amounts`:
// amounts below a tablespoon are weighed too, grams to two significant figures; with it the toggle
// is shown also for a recipe that has only such amounts, `weighable_small`), with a note under the
// latter while it is ticked. The settings live in the menu and not under the list because they are
// changed rarely and the list should stay readable.
//
// Under the list, while it is on: one line saying that "≈" marks an estimate (printed too; our own
// short text, while the server's longer `disclaimer` is kept for the Scale and Keep sheets); when
// the answer weighed nothing, a line that says so ("Weigh liquids too" when only dry ingredients
// are weighed); the ingredients left as written because the weight table does not know them, with
// "Look up with AI" where smart scaling is offered (the same request with `lookup: true`, once);
// and "Keep these weights" for a visitor who may change or add recipes
// (views/recipe-weights-keep.js, loaded when first used). An estimate is marked on its row by
// core/render.js (`ingredientText`: "≈" and "from 2 cups").
//
// views/recipe.js loads this module next to the recipe request, asks for the conversion before it
// shows a recipe while the choice is on (prefetch), shows a conversion it already has at once
// (cached), and lets the toggle swap the list and the method in place (weightsControl's `paint`).
// An answer to an older choice, or one that arrives after the visitor left, is dropped.
//
// Kept for this browser (localStorage, through core/weights.js):
//   simmer-weights   { "on": true|false, "what": "dry"|"all", "small": true|false }: the choice,
//                    for every recipe page

import { el, setKids, uid } from '../core/dom.js';
import { icon } from '../core/icons.js';
import { reload } from '../core/router.js';
import { button, banner, errorBanner, busyLine, pill, menu, announce, setBusy, withModule } from '../core/ui.js';
import { whenEta } from '../core/eta.js';
import * as state from '../core/state.js';
import { readPref, writePref, convert, weighedRecipe, weighableFor } from '../core/weights.js';

const loadKeep = () => import('./recipe-weights-keep.js');

/** The one line under the list while estimates are shown (the server's `disclaimer` is longer). */
const DISCLAIMER = 'Amounts marked ≈ are estimates: a cup of flour weighs about 120 to 150 g, depending on how it is filled.';
/** The line under the list when the answer weighed nothing and left nothing unknown, by `what`. */
const NONE_LINE = {
  dry: 'No dry ingredient here is measured by volume.',
  all: 'Nothing here can be weighed, liquids included.',
};
const SMALL_HINT = 'Teaspoons are then shown as fine as 0.38 g; a scale that reads 0.1 g or finer helps. Pinches and dashes stay as written.';
const LOOKUP_HINT = 'An AI model only names what each ingredient is like; the server checks the answer and works out the grams. Answers are kept for everyone.';

/**
 * The last conversion: `{ r, what, small, res, lookedUp }` (`r` the recipe object it was made
 * for), so a repaint of the same recipe (the session changed, a sheet closed) shows it without
 * asking again.
 */
let last = null;
/** The request out now: `{ r, what, small, lookup, promise, ac }`, shared by prefetch() and the toggle. */
let pending = null;

/** Whether the conversion `c` (`last`, `pending`) was made for this recipe and choice. */
const madeFor = (c, r, what, small) => !!c && c.r === r && c.what === what && c.small === small;

/**
 * Ask for the conversion of `r` (or join the same request already out).
 * @param {object} r recipe detail
 * @param {'dry'|'all'} what
 * @param {boolean} small amounts below a tablespoon too
 * @param {boolean} lookup
 * @returns {Promise<object>} the scale response; rejects with `aborted: true` when cancelled
 */
function request(r, what, small, lookup) {
  if (madeFor(pending, r, what, small) && pending.lookup === lookup) return pending.promise;
  pending?.ac.abort();
  const ac = new AbortController();
  const mine = { r, what, small, lookup, ac, promise: null };
  mine.promise = convert(r.id, { what, small, lookup, signal: ac.signal }).then((res) => {
    if (pending === mine) pending = null;
    if (!ac.signal.aborted) last = { r, what, small, res, lookedUp: lookup };
    return res;
  }, (e) => {
    if (pending === mine) pending = null;
    throw e;
  });
  pending = mine;
  return mine.promise;
}

/** Whether this recipe gets the toggle (with small amounts chosen, also for teaspoons alone). */
const offered = (r) => !!r && !!r.id && weighableFor(r);

/**
 * Start converting `r` when the choice is on, before the page is shown (views/recipe.js waits a
 * moment for it, so the page opens by weight). Null when nothing is asked.
 * @param {object} r recipe detail
 * @returns {Promise<object|null>|null} resolves (never rejects) when the answer is in
 */
export function prefetch(r) {
  const p = readPref();
  if (!offered(r) || !p.on) return null;
  if (madeFor(last, r, p.what, p.small)) return null;
  return request(r, p.what, p.small, false).catch(() => null);
}

/**
 * The recipe by weight when the choice is on and its conversion is already here, else null.
 * @param {object} r recipe detail
 * @returns {object|null}
 */
export function cached(r) {
  const p = readPref();
  if (!offered(r) || !p.on || !madeFor(last, r, p.what, p.small)) return null;
  return weighedRecipe(r, last.res);
}

/** Cancel the request out now (leaving the page). */
export function stop() {
  pending?.ac.abort();
  pending = null;
}

/**
 * The toggle "By weight" for the heading row (with the "Weight options" menu beside it, in one
 * wrapper), the place for an error under that row, and what goes under the list. `paint(recipe)`
 * shows a recipe in place of the list and the method (null: the recipe as written). Null when the
 * recipe has nothing to weigh.
 * @param {object} r recipe detail as loaded by the page
 * @param {{ paint: (shown: object|null) => void }} opts
 * @returns {{ toggle: HTMLElement, error: HTMLElement, foot: HTMLElement }|null}
 */
export function weightsControl(r, { paint }) {
  if (!offered(r)) return null;
  const pref = readPref();
  let on = pref.on;
  let what = pref.what;
  let small = pref.small;
  let seq = 0;
  // the conversion shown now and whether it came from a lookup
  let shown = on && madeFor(last, r, what, small) ? last : null;

  // a pressed pill while on; its name stays "By weight", aria-pressed says the state
  const toggle = pill({ label: 'By weight', icon: 'scale', active: on, class: 'weights-toggle no-print', onClick: () => choose(!on) });
  const setPressed = () => toggle.setAttribute('aria-pressed', String(on));
  // no focus ring after a tap or a click (some browsers draw one, as the focus stays here); the
  // keyboard brings it back
  toggle.addEventListener('pointerdown', () => toggle.classList.add('by-pointer'));
  for (const ev of ['keydown', 'blur']) toggle.addEventListener(ev, () => toggle.classList.remove('by-pointer'));
  /** While a conversion is out: a spinner in place of the icon; a click still turns it off. */
  const setConverting = (yes) => {
    toggle.classList.toggle('is-converting', yes);
    if (yes) toggle.setAttribute('aria-busy', 'true');
    else toggle.removeAttribute('aria-busy');
  };

  // the settings: a menu left of the toggle, there only while it is on. menu() builds its items
  // once; paintOptions() keeps their ticks and the note current (the trigger stays the same node,
  // so the focus it gets back after a choice is not lost)
  const options = menu({
    // a plain button, not a `.btn`: in the tight heading row it is 24px wide (its height is the full
    // tap height on phones), a secondary control like the toggle beside it
    trigger: el('button', { type: 'button', class: 'weights-options', 'aria-label': 'Weight options', title: 'Weight options' }, icon('settings')),
    label: 'Weight options', align: 'end',
    items: [
      { label: 'Liquids', checked: what === 'all', toggle: true, onSelect: () => setWhat(what === 'all' ? 'dry' : 'all') },
      { label: 'Small spoon amounts', checked: small, toggle: true, onSelect: () => setSmall(!small) },
    ],
  });
  options.wrap.classList.add('weights-options-wrap');
  const [liquidsItem, smallItem] = options.list.querySelectorAll('[role=menuitemcheckbox]');
  // the note under "Small spoon amounts": not a menu item (the arrow keys pass it by); read with
  // that item as its description while it is ticked
  const smallHint = el('div', { class: 'weights-small-hint', role: 'presentation', id: uid('weights-small-hint') }, SMALL_HINT);
  smallItem.after(smallHint);
  const setTick = (item, yes) => {
    item.setAttribute('aria-checked', String(yes));
    setKids(item.querySelector('.menu-check'), yes ? icon('check') : null);
  };
  const paintOptions = () => {
    options.wrap.hidden = !on;
    if (!on) options.close(false);
    setTick(liquidsItem, what === 'all');
    setTick(smallItem, small);
    smallHint.hidden = !small;
    if (small) smallItem.setAttribute('aria-describedby', smallHint.id);
    else smallItem.removeAttribute('aria-describedby');
  };
  // no focus ring on the trigger after a tap or a click (the menu gives the focus back to it); the
  // keyboard brings it back, as on the toggle
  const trigger = options.trigger;
  options.wrap.addEventListener('pointerdown', () => trigger.classList.add('by-pointer'));
  // (capture: the menu stops Escape from bubbling)
  options.wrap.addEventListener('keydown', () => trigger.classList.remove('by-pointer'), true);
  paintOptions();

  // the wrapper views/recipe.js puts in the heading row: the menu first, so the toggle at the right
  // end stays where it is when the menu comes and goes
  const control = el('span', { class: 'weights-control no-print' }, options.wrap, toggle);

  const error = el('div', { class: 'weights-error no-print' });
  const foot = el('div', { class: 'ing-weights-foot' });

  if (shown) fillFoot();
  else if (on) run({ auto: true });
  return { toggle: control, error, foot };

  /** Turn By weight on or off (the toggle). */
  function choose(yes) {
    if (yes === on) return;
    on = yes;
    writePref({ on });
    setPressed();
    paintOptions();
    setKids(error);
    if (on) { run({}); return; }
    // back to the recipe as written: an answer still out is dropped
    seq++;
    stop();
    setConverting(false);
    shown = null;
    paint(null);
    setKids(foot);
    announce('Amounts as written.');
  }

  /** Weigh the dry ingredients only, or everything (the menu, or the link when nothing was weighed). */
  function setWhat(v) {
    if (v === what) return;
    what = v;
    writePref({ what });
    paintOptions();
    if (on) run({});
  }

  /** Weigh amounts below a tablespoon too, or not (the menu). */
  function setSmall(v) {
    if (v === small) return;
    small = v;
    writePref({ small });
    paintOptions();
    if (on) run({});
  }

  /**
   * Convert and show the answer. `auto`: the page opened with the choice on (a failure then
   * leaves the stored choice alone). `lookup`: "Look up with AI" (its button and the area for its
   * waiting line).
   */
  async function run({ auto = false, lookup = null }) {
    const my = ++seq;
    setKids(error);
    if (lookup) {
      setBusy(lookup.btn, true, 'Looking up…');
      const waiting = busyLine('Asking the model about these ingredients (the first call may take a while if the model is cold)…');
      setKids(lookup.area, waiting);
      whenEta('weights', waiting, (s) => { waiting.querySelector('.grow').textContent = `Asking the model about these ingredients… ${s}`; });
    } else {
      setConverting(true);
      if (!auto) announce('Converting…');
    }
    let res;
    try {
      res = await request(r, what, small, !!lookup);
    } catch (e) {
      if (my !== seq || !toggle.isConnected || e.aborted) return;
      setConverting(false);
      if (lookup) {
        setKids(lookup.area, errorBanner(e));
        setBusy(lookup.btn, false);
        return;
      }
      // the toggle goes off and says why, under the heading; a focus in what goes away moves to it
      const lost = options.wrap.contains(document.activeElement) || foot.contains(document.activeElement);
      on = false;
      if (!auto) writePref({ on: false });
      setPressed();
      paintOptions();
      if (lost) toggle.focus({ preventScroll: true });
      shown = null;
      paint(null);
      setKids(foot);
      setKids(error, banner({ kind: 'error', title: 'Could not show the amounts by weight', message: e.message || 'The server did not answer.' }));
      announce('Could not show the amounts by weight.');
      return;
    }
    if (my !== seq || !toggle.isConnected || !on) return;
    setConverting(false);
    shown = { r, what, small, res, lookedUp: !!lookup };
    paint(weighedRecipe(r, res));
    fillFoot();
    const left = res.weights?.unknown?.length || 0;
    if (lookup) {
      announce(`Looked up with AI.${left ? ` ${left} left as written.` : ''}`);
      // the button is gone: the visitor carries on at what the lookup left
      foot.querySelector('.weights-unknown')?.focus({ preventScroll: true });
    } else if (!auto) {
      announce(`Amounts by weight${what === 'all' ? ', everything weighed' : ''}${small ? ', small amounts too' : ''}.`);
    }
  }

  /**
   * The lines under the list for the conversion shown now: the line about estimates, the line when
   * nothing was weighed, the unknown names and their lookup, Keep these weights. Built anew each
   * time; a focus on the link "Weigh liquids too", which goes away with this, moves to the menu's
   * trigger.
   */
  function fillFoot() {
    const res = shown.res;
    const w = res.weights || {};
    const unknown = Array.isArray(w.unknown) ? w.unknown : [];
    const kids = [];
    if (w.disclaimer) kids.push(el('p', { class: 'weights-disclaimer muted xsmall' }, DISCLAIMER));
    if (!(w.converted > 0) && !unknown.length) {
      const line = el('p', { class: 'weights-none small no-print' }, NONE_LINE[what]);
      if (what === 'dry') {
        line.append(' ', el('button', { type: 'button', class: 'link-btn weights-what', onclick: () => setWhat('all') }, 'Weigh liquids too'));
      }
      kids.push(line);
    }
    if (unknown.length) {
      const names = unknown.join(', ');
      const line = (text) => el('p', { class: 'weights-unknown small no-print', tabindex: '-1' }, text);
      if (!shown.lookedUp && state.aiOn('smart_scale') && w.lookup_count > 0) {
        const area = el('div', { class: 'weights-lookup-out' });
        const btn = button({ label: 'Look up with AI', icon: 'scale', size: 'sm', onClick: () => run({ lookup: { btn, area } }) });
        kids.push(el('div', { class: 'weights-lookup stack-sm no-print' },
          line(`Not in the weight table, so left as written: ${names}.`),
          el('div', { class: 'btn-row' }, btn), el('p', { class: 'hint' }, LOOKUP_HINT), area));
      } else {
        kids.push(line(shown.lookedUp
          ? `The model could not place ${unknown.length === 1 ? 'this ingredient' : 'these ingredients'}, so ${unknown.length === 1 ? 'it is' : 'they are'} left as written: ${names}.`
          : `Not in the weight table, so left as written: ${names}.`));
      }
    }
    if (w.converted > 0 && (state.can('modify') || state.can('add'))) {
      const keep = button({ label: 'Keep these weights', icon: 'check', variant: 'quiet', size: 'sm', class: 'weights-keep',
        onClick: () => withModule(loadKeep, (mod) => mod.openKeep({ r, res, onReplaced: () => reload() }), () => keep.isConnected) });
      kids.push(el('div', { class: 'weights-keep-row no-print' }, keep));
    }
    const lost = !!document.activeElement?.closest?.('.weights-what') && foot.contains(document.activeElement);
    setKids(foot, kids);
    if (lost && !options.wrap.hidden) trigger.focus({ preventScroll: true });
  }
}
