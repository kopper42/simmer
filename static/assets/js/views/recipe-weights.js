// Amounts by weight on the recipe page (#/r/:id): a small toggle button "By weight" (aria-pressed)
// at the right end of the Ingredients heading row, shown when the recipe has an amount that could
// be weighed (`weighable` of GET /api/recipes/{id}). By weight asks the server to convert the recipe
// as it is (core/weights.js `convert`: the scale endpoint with `weights` and no target) and shows the
// answer in place: the ingredient list and the method (step chips carry amounts too). It is a view:
// nothing is saved. An error shows a banner under the heading row and turns the toggle off.
//
// Under the list, while it is on: the server's disclaimer (printed too); one line that says what is
// weighed ("Dry ingredients only." or "Liquids are weighed too.", or that nothing here could be
// weighed) with the other choice as a link button ("Weigh liquids too", "Dry ingredients only"); the
// checkbox "Small spoon amounts too (teaspoons)" (`small_amounts`: amounts below a tablespoon are
// weighed too, grams to two significant figures; with it the toggle is shown also for a recipe
// that has only such amounts, `weighable_small`); the
// ingredients left as written because the weight table does not know them, with "Look up with AI"
// where smart scaling is offered (the same request with `lookup: true`, once); and "Keep these
// weights" for a visitor who may change or add recipes (views/recipe-weights-keep.js, loaded when
// first used). An estimate is marked on its row by core/render.js (`ingredientText`: "≈" and
// "from 2 cups").
//
// views/recipe.js loads this module next to the recipe request, asks for the conversion before it
// shows a recipe while the choice is on (prefetch), shows a conversion it already has at once
// (cached), and lets the toggle swap the list and the method in place (weightsControl's `paint`).
// An answer to an older choice, or one that arrives after the visitor left, is dropped.
//
// Kept for this browser (localStorage, through core/weights.js):
//   simmer-weights   { "on": true|false, "what": "dry"|"all", "small": true|false }: the choice,
//                    for every recipe page

import { el, setKids } from '../core/dom.js';
import { reload } from '../core/router.js';
import { button, banner, errorBanner, busyLine, pill, announce, setBusy, withModule } from '../core/ui.js';
import { whenEta } from '../core/eta.js';
import * as state from '../core/state.js';
import { readPref, writePref, convert, weighedRecipe, weighableFor } from '../core/weights.js';

const loadKeep = () => import('./recipe-weights-keep.js');

/**
 * The line under the list that says what is weighed, and its link to the other choice. `none`: the
 * answer converted nothing and left nothing unknown.
 */
const WHAT_LINE = {
  dry: { text: 'Dry ingredients only.', none: 'No dry ingredient here is measured by volume.', other: 'Weigh liquids too' },
  all: { text: 'Liquids are weighed too.', none: 'Nothing here can be weighed, liquids included.', other: 'Dry ingredients only' },
};
const SMALL_LABEL = 'Small spoon amounts too (teaspoons)';
const SMALL_HINT = 'Shown to two significant figures (0.38 g); a scale that reads 0.1 g or finer helps. Pinches and dashes stay as written.';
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
 * The toggle "By weight" for the heading row, the place for an error under that row, and what goes
 * under the list. `paint(recipe)` shows a recipe in place of the list and the method (null: the
 * recipe as written). Null when the recipe has nothing to weigh.
 * @param {object} r recipe detail as loaded by the page
 * @param {{ paint: (shown: object|null) => void }} opts
 * @returns {{ toggle: HTMLButtonElement, error: HTMLElement, foot: HTMLElement }|null}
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

  // what is weighed: one line under the list with the other choice as a link button; the same
  // node all along, so the focus stays on the link when it is used
  const whatText = el('span', {});
  const whatLink = el('button', { type: 'button', class: 'link-btn weights-what' });
  whatLink.addEventListener('click', () => setWhat(what === 'dry' ? 'all' : 'dry'));
  const whatLine = el('p', { class: 'weights-what-line small no-print' }, whatText, ' ', whatLink);
  const paintWhat = (none) => {
    const w = WHAT_LINE[what];
    whatText.textContent = none ? w.none : w.text;
    whatLink.textContent = w.other;
  };

  // small spoon amounts too: a checkbox under that line, also kept in the page all along
  const smallBox = el('input', { type: 'checkbox', name: 'weights-small', checked: small, 'aria-describedby': 'weights-small-hint' });
  smallBox.addEventListener('change', () => setSmall(smallBox.checked));
  const smallHint = el('p', { class: 'hint weights-small-hint', id: 'weights-small-hint', hidden: !small }, SMALL_HINT);
  const smallLine = el('div', { class: 'weights-small no-print' },
    el('label', { class: 'check small' }, smallBox, el('span', {}, SMALL_LABEL)), smallHint);

  const error = el('div', { class: 'weights-error no-print' });
  const foot = el('div', { class: 'ing-weights-foot' });

  if (shown) fillFoot();
  else if (on) run({ auto: true });
  return { toggle, error, foot };

  /** Turn By weight on or off (the toggle). */
  function choose(yes) {
    if (yes === on) return;
    on = yes;
    writePref({ on });
    setPressed();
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

  /** Weigh the dry ingredients only, or everything. */
  function setWhat(v) {
    if (v === what) return;
    what = v;
    writePref({ what });
    paintWhat(false);
    if (on) run({});
  }

  /** Weigh amounts below a tablespoon too, or not. */
  function setSmall(v) {
    if (v === small) return;
    small = v;
    writePref({ small });
    smallHint.hidden = !small;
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
      // the toggle goes off and says why, under the heading
      on = false;
      if (!auto) writePref({ on: false });
      setPressed();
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
   * The lines under the list for the conversion shown now: disclaimer, what is weighed, the
   * unknown names and their lookup, Keep these weights. The what-is-weighed line and the small
   * amounts checkbox are never taken out of the page here, so a focused control keeps the focus.
   */
  function fillFoot() {
    const res = shown.res;
    const w = res.weights || {};
    const unknown = Array.isArray(w.unknown) ? w.unknown : [];
    const before = [];
    const after = [];
    if (w.disclaimer) before.push(el('p', { class: 'weights-disclaimer muted xsmall' }, w.disclaimer));
    paintWhat(!(w.converted > 0) && !unknown.length);
    if (unknown.length) {
      const names = unknown.join(', ');
      const line = (text) => el('p', { class: 'weights-unknown small no-print', tabindex: '-1' }, text);
      if (!shown.lookedUp && state.aiOn('smart_scale') && w.lookup_count > 0) {
        const area = el('div', { class: 'weights-lookup-out' });
        const btn = button({ label: 'Look up with AI', icon: 'scale', size: 'sm', onClick: () => run({ lookup: { btn, area } }) });
        after.push(el('div', { class: 'weights-lookup stack-sm no-print' },
          line(`Not in the weight table, so left as written: ${names}.`),
          el('div', { class: 'btn-row' }, btn), el('p', { class: 'hint' }, LOOKUP_HINT), area));
      } else {
        after.push(line(shown.lookedUp
          ? `The model could not place ${unknown.length === 1 ? 'this ingredient' : 'these ingredients'}, so ${unknown.length === 1 ? 'it is' : 'they are'} left as written: ${names}.`
          : `Not in the weight table, so left as written: ${names}.`));
      }
    }
    if (w.converted > 0 && (state.can('modify') || state.can('add'))) {
      const keep = button({ label: 'Keep these weights', icon: 'check', variant: 'quiet', size: 'sm', class: 'weights-keep',
        onClick: () => withModule(loadKeep, (mod) => mod.openKeep({ r, res, onReplaced: () => reload() }), () => keep.isConnected) });
      after.push(el('div', { class: 'weights-keep-row no-print' }, keep));
    }
    for (const n of [...foot.children]) if (n !== whatLine && n !== smallLine) n.remove();
    if (!whatLine.isConnected) foot.append(whatLine);
    if (!smallLine.isConnected) whatLine.after(smallLine);
    whatLine.before(...before);
    smallLine.after(...after);
  }
}
