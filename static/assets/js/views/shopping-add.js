// "Add to list" from a recipe page (docs/SHOPPING_LISTS.md section 3.1, docs/SHOPPING_API.md
// "Recipes on a list"): a dialog (a bottom sheet on phones) that shows what adding the recipe
// would do before anything is written.
//
// - The list it adds to (the default list; a picker holds the other lists that are not archived).
//   The first preview is asked for the list `default` at once, while the lists are read; the
//   household's "skip staples" setting comes with the preview (`skip_staples_default`).
// - Servings (a stepper) starting at the servings last chosen in the Scale sheet of this tab
//   (sessionStorage `simmer-scale:<id>`, written by views/recipe-scale.js), else the recipe's own;
//   a recipe without numeric servings gets a factor instead. A change asks for a new preview after
//   a short pause (shorter after Fewer/More than after typing); a quiet "Updating…" shows
//   meanwhile and an older answer is dropped.
// - A preview that says `suggesting` (the server is still asking the AI about aisles or amounts)
//   is asked for again after a pause, quietly: no "Updating…", Add stays usable, the focus stays,
//   and only a change of the count is announced. At most four times in a row; any other change,
//   Add, a staple marking or closing stops it, and it waits while a text box of the lines has the
//   focus. A failed one is ignored.
// - Every line of the preview: a checkbox (starting at `selected`), the amount, the name and the
//   aisle (marked when the AI guessed it). A merge shows the line on the list before and after; an
//   `extra` says the food is already in the cart and this goes on a new line; amounts kept apart
//   say why (shopping-common.js `apartWords`); an optional ingredient starts unticked and says so.
// - A question sits at its line: use the suggestion (preselected; "suggested by AI" when it came
//   from the AI), keep apart, or type a text. Nothing is sent before "Add". An answer the visitor
//   has not touched follows a newer preview's suggestion.
// - A line that is another recipe offers "Add its ingredients" (asking for servings when the
//   amount cannot be turned into a factor); its ingredients then show nested under it.
// - Staples left out sit in their own group, one tap adds any back; "Skip staples" can be switched
//   off for this add.
// - A jar at the end of a line ("I always have <name>") makes its food a staple (PUT
//   /api/shopping/staples/{name}) and asks for a new preview, so the line moves to the staples
//   (or, with "Skip staples" off, stays with its "staple" tag). A notice at the top of the lines
//   says so with Undo (DELETE …/staples/{name} and a new preview, the line chosen as before); only
//   the latest marking has an Undo, and any other change of the preview takes the notice away.
//   No jar on the lines of a raise, a line that is another recipe, or a food that is a staple.
// - A recipe already on the list asks: raise it (the default) or add it a second time.
// - "Add" sends the same request with the preview's token, the answers, `exclude`, `include` and
//   `learned`. When the list changed meanwhile (409 `preview_expired`) the fresh preview is shown
//   with a short notice, and the choices are kept where their lines are still there.
// - Done: a toast "Added to <list>" with "Show list", and the dialog closes.

import { el, setKids, uid, vh, debounce } from '../core/dom.js';
import { icon } from '../core/icons.js';
import { api } from '../core/api.js';
import { link, navigate } from '../core/router.js';
import { dialog, sheet, button, field, input, select, toast, banner, errorBanner, setBusy, spinner, skeleton, announce } from '../core/ui.js';
import { plural } from '../core/format.js';
import { listPath, write, apartWords } from './shopping-common.js';

const capital = (t) => (t ? t.charAt(0).toUpperCase() + t.slice(1) : t);

/** Milliseconds between the last change of servings typed and the new preview. */
export const PREVIEW_DELAY = 300;
/** The same after the last click on Fewer or More servings (several quick clicks make one preview). */
export const STEP_DELAY = 120;
/**
 * Pauses before asking again for a preview that says `suggesting`: one per follow-up in a row,
 * so there are at most as many follow-ups as pauses.
 */
export const FOLLOW_DELAYS = Object.freeze([2500, 4000, 6000, 8000]);
/** While a text box of the lines has the focus, a follow-up waits this long and looks again. */
const FOLLOW_WAIT = 1000;
// the Scale sheet's remembered choice for a recipe (views/recipe-scale.js STORE)
const SCALE_STORE = 'simmer-scale:';

const numText = (n) => String(+Number(n).toFixed(2));

/**
 * The servings (or factor) the dialog starts at: what the Scale sheet was last set to for this
 * recipe in this tab, else the recipe as written.
 * @param {object} r recipe detail
 * @returns {{ servings: number|null, factor: number|null }}
 */
export function startingAmount(r) {
  const base = Number(r.servings) > 0 ? Number(r.servings) : null;
  let prefs = {};
  try { prefs = JSON.parse(sessionStorage.getItem(SCALE_STORE + r.id) || '{}') || {}; } catch { /* storage unavailable */ }
  if (base) {
    if (prefs.kind === 'servings' && Number(prefs.servings) > 0) return { servings: Number(prefs.servings), factor: null };
    if (prefs.kind === 'factor' && Number(prefs.factor) > 0) return { servings: +(base * Number(prefs.factor)).toFixed(2), factor: null };
    return { servings: base, factor: null };
  }
  return { servings: null, factor: prefs.kind === 'factor' && Number(prefs.factor) > 0 ? Number(prefs.factor) : 1 };
}

/**
 * Open the dialog for a recipe (the detail object of GET /api/recipes/{id}).
 * @param {object} recipe
 * @returns {ReturnType<typeof dialog>}
 */
export function openAddToList(recipe) {
  const r = recipe;
  const base = Number(r.servings) > 0 ? Number(r.servings) : null;
  const start = startingAmount(r);
  const st = {
    lists: null, listId: 'default', listName: null,
    servings: start.servings, factor: start.factor,
    ifPresent: 'raise', skipStaples: null, householdSkip: null,
    exclude: new Set(), include: new Set(), answers: {}, expand: new Map(),
    preview: null, seq: 0, ctrl: null, busy: false, adding: false, notice: null, error: null,
    asking: null, // the reference whose servings are being asked for (its path)
    focusKey: null, // where the next drawing puts the focus (a control's data-fkey)
    marked: null,   // the food just made a staple here: { id, name, stays, inc, exc } (the notice with Undo)
    marking: false, // a staple is being made or taken back
    follow: { timer: null, n: 0 }, // the quiet follow-up of a `suggesting` preview: its timer, how many in a row
  };

  // ---- the fixed part: list, servings ---------------------------------------------------------
  const listSel = select({ name: 'list', disabled: true, dataset: { fkey: 'list' } }, [{ value: 'default', label: 'Default list' }], 'default');
  listSel.addEventListener('change', () => { st.listId = listSel.value; st.notice = null; resetChoices(); refresh(); });
  const listField = field({ label: 'Adds to', control: listSel, class: 'shop-add-list' });

  let amountField, amountIn;
  if (base) {
    amountIn = input({ name: 'servings', type: 'number', inputmode: 'decimal', min: '1', step: '1', class: 'shop-add-num', value: numText(st.servings), dataset: { fkey: 'servings' } });
    const step = (d) => {
      const v = Number(amountIn.value) > 0 ? Number(amountIn.value) : base;
      amountIn.value = String(Math.max(1, d > 0 ? Math.floor(v) + 1 : Math.ceil(v) - 1));
      amountChanged(true);
    };
    if (!amountIn.id) amountIn.id = uid('serv');
    const stepper = el('div', { class: 'shop-add-stepper' },
      button({ label: 'Fewer servings', icon: 'minus', iconOnly: true, onClick: () => step(-1), attrs: { 'aria-controls': amountIn.id } }),
      amountIn,
      button({ label: 'More servings', icon: 'plus', iconOnly: true, onClick: () => step(1), attrs: { 'aria-controls': amountIn.id } }));
    stepper.input = amountIn;
    const worded = r.servings_text && String(r.servings_text).trim() !== String(base) ? ` (“${String(r.servings_text).trim()}”)` : '';
    amountField = field({ label: 'Servings', control: stepper, hint: `The recipe makes ${numText(base)}${worded}.` });
  } else {
    amountIn = input({ name: 'factor', type: 'number', inputmode: 'decimal', min: '0.05', max: '20', step: 'any', class: 'shop-add-num', value: numText(st.factor), dataset: { fkey: 'factor' } });
    amountField = field({ label: 'Factor', control: amountIn, hint: 'The recipe does not say how many it serves: 1 is the recipe as written, 2 twice as much.' });
  }
  amountField.classList.add('shop-add-amount');
  const live = debounce(() => refresh(), PREVIEW_DELAY);
  const liveStep = debounce(() => refresh(), STEP_DELAY);
  /** The servings (or factor) changed: by typing, or by Fewer/More (`stepped`, a shorter pause). */
  function amountChanged(stepped = false) {
    const v = Number(amountIn.value);
    const ok = base ? v > 0 : v >= 0.05 && v <= 20;
    live.cancel(); liveStep.cancel();
    if (!amountIn.value.trim() || !ok) {
      amountField.setError(base ? 'Enter a number of servings above 0.' : 'Enter a factor from 0.05 to 20.');
      return;
    }
    amountField.setError(null);
    if (base) st.servings = v; else st.factor = v;
    st.notice = null;
    stopFollow();
    showBusy(true);
    (stepped ? liveStep : live)();
  }
  amountIn.addEventListener('input', () => amountChanged());

  const busyNote = el('span', { class: 'shop-add-busy muted small', hidden: true }, spinner(), el('span', {}, 'Updating…'));
  const lines = el('div', { class: 'shop-add-lines', 'aria-live': 'off' }, skeleton('text', { lines: 5 }));
  const msg = el('div', { class: 'shop-add-msg' });
  const head = el('div', { class: 'shop-add-head' },
    el('div', { class: 'shop-add-recipe' }, el('strong', { class: 'shop-add-title' }, r.title)),
    listField);
  const body = el('div', { class: 'shop-add stack' }, head, el('div', { class: 'shop-add-controls' }, amountField, busyNote), msg, lines);

  // ---- the foot -------------------------------------------------------------------------------
  const addBtn = button({ label: 'Add', icon: 'plus', variant: 'primary', class: 'shop-add-go', onClick: () => commit(), attrs: { disabled: true } });
  const cancel = button({ label: 'Cancel', onClick: () => ctl.close() });
  const staplesLink = el('a', { href: link.staples(), class: 'shop-add-staples-link small' }, 'Edit staples');
  const phone = window.matchMedia('(max-width: 599px)').matches;
  const opts = {
    title: 'Add to shopping list', class: 'shop-add-dialog', body,
    actions: [staplesLink, el('span', { class: 'grow' }), cancel, addBtn],
    initialFocus: amountIn,
    onClose: () => { live.cancel(); liveStep.cancel(); stopFollow(); if (st.ctrl) st.ctrl.abort(); },
  };
  const ctl = phone ? sheet({ ...opts, side: 'bottom' }) : dialog({ ...opts, size: 'wide' });
  staplesLink.addEventListener('click', () => ctl.close());

  // ---- loading --------------------------------------------------------------------------------
  // The first preview goes to the list `default` at once; the lists for the picker are read
  // meanwhile. `default` is the default list, so once both are in, the preview is already the one
  // of the list the picker shows (else it is asked again for that list).
  const listsRead = api('/api/shopping/lists');
  refresh();
  listsRead.then((ls) => {
    if (!ctl.isOpen()) return;
    st.lists = ls.lists.filter((l) => !l.archived);
    const def = ls.default_id || (st.lists.find((l) => l.is_default) || st.lists[0] || {}).id || 'default';
    setKids(listSel, st.lists.map((l) => el('option', { value: l.id, selected: l.id === def }, l.is_default ? `${l.name} (default)` : l.name)));
    listSel.value = def;
    listSel.disabled = st.lists.length < 2;
    if (st.listId !== 'default') return;
    st.listId = def;
    // the preview in (none while the first is out) was for `default`: is that still this list?
    if (st.preview && st.preview.list && st.preview.list.id !== def && !st.busy) refresh();
  }, (e) => {
    if (!ctl.isOpen()) return;
    showError(e);
  });

  function resetChoices() {
    st.exclude.clear(); st.include.clear(); st.answers = {}; st.expand.clear(); st.asking = null;
  }

  /** The AddRequest of the current choices. */
  function request() {
    const one = { recipe: r.id, if_present: st.ifPresent };
    if (base) one.servings = st.servings; else one.factor = st.factor;
    if (st.expand.size) one.expand = [...st.expand.entries()].map(([path, amount]) => (amount ? { path, ...amount } : path));
    const req = { recipes: [one] };
    if (st.skipStaples !== null) req.skip_staples = st.skipStaples;
    return req;
  }

  function showBusy(on) {
    st.busy = on;
    busyNote.hidden = !on;
    lines.classList.toggle('is-updating', on);
    lines.setAttribute('aria-busy', on ? 'true' : 'false');
    paintAdd();
  }

  function showError(e, retry) {
    setKids(msg, errorBanner(e, retry ? button({ label: 'Try again', icon: 'refresh', size: 'sm', onClick: () => refresh() }) : null));
  }

  /**
   * Ask for a preview of the current choices; only the newest answer is shown. Any change but a
   * staple's own marking or undo takes the notice of the latest marking away (`keepMark`);
   * `said` is announced instead of the usual "Preview updated".
   */
  async function refresh({ keepMark = false, said = null } = {}) {
    if (!keepMark) st.marked = null;
    live.cancel(); liveStep.cancel();
    stopFollow();
    if (st.ctrl) st.ctrl.abort();
    const ctrl = st.ctrl = new AbortController();
    const my = ++st.seq;
    const forList = st.listId;
    showBusy(true);
    setKids(msg);
    try {
      const p = await api(listPath(forList, '/preview'), { method: 'POST', body: request(), signal: ctrl.signal });
      if (my !== st.seq || !ctl.isOpen()) return;
      // asked for `default` before the lists were in, and the lists name another list meanwhile
      if (forList === 'default' && st.listId !== 'default' && p.list && p.list.id !== st.listId) { refresh({ keepMark, said }); return; }
      took(p, said);
    } catch (e) {
      if (e.aborted || my !== st.seq || !ctl.isOpen()) return;
      showBusy(false);
      st.focusKey = null;
      // a reference that was to be expanded may be what the server refused: take it back
      showError(e, true);
      if (!st.preview) setKids(lines);
      return;
    }
    showBusy(false);
  }

  // ---- the quiet follow-up of a preview that says `suggesting` ---------------------------------

  /** Stop a follow-up that waits or is out (its answer is then dropped). */
  function stopFollow() {
    clearTimeout(st.follow.timer);
    st.follow.timer = null;
    if (st.follow.out) { st.follow.out = false; st.seq += 1; if (st.ctrl) st.ctrl.abort(); }
  }

  /** After a preview was shown: ask again later while it says `suggesting`, up to the limit. */
  function planFollow(p, followed) {
    clearTimeout(st.follow.timer);
    st.follow.timer = null;
    st.follow.n = followed ? st.follow.n + 1 : 0;
    if (!p.suggesting || st.follow.n >= FOLLOW_DELAYS.length) return;
    st.follow.timer = setTimeout(followUp, FOLLOW_DELAYS[st.follow.n]);
  }

  /** A text box of the lines (a typed answer, servings of a reference) has the focus, or one is open. */
  function typing() {
    const a = document.activeElement;
    return st.asking != null || !!(a && lines.contains(a) && a.matches('input:not([type=checkbox]):not([type=radio]), textarea'));
  }

  /** The same preview again, quietly: no busy state, Add stays usable; a failure is ignored. */
  async function followUp() {
    st.follow.timer = null;
    if (!ctl.isOpen() || !st.preview || st.busy || st.adding || st.marking) return;
    if (typing()) { st.follow.timer = setTimeout(followUp, FOLLOW_WAIT); return; }
    if (st.ctrl) st.ctrl.abort();
    const ctrl = st.ctrl = new AbortController();
    const my = ++st.seq;
    st.follow.out = true;
    let p;
    try {
      p = await api(listPath(st.listId, '/preview'), { method: 'POST', body: request(), signal: ctrl.signal });
    } catch {
      if (my === st.seq) st.follow.out = false;
      return;
    }
    if (my !== st.seq || !ctl.isOpen()) return;
    st.follow.out = false;
    // the visitor went into a text box meanwhile: show this one later
    if (typing()) { st.follow.timer = setTimeout(followUp, FOLLOW_WAIT); return; }
    took(p, null, true);
  }

  /**
   * Show a preview; choices about lines that are no longer there are dropped. An answer the
   * visitor has not touched is set again from the question (so it follows a newer suggestion).
   * `followed`: the answer of a quiet follow-up.
   */
  function took(p, said = null, followed = false) {
    const had = !!st.preview;
    const was = st.preview ? chosenCount() : null;
    st.preview = p;
    st.listName = p.list ? p.list.name : st.listName;
    if (typeof p.skip_staples_default === 'boolean') st.householdSkip = p.skip_staples_default;
    const ids = new Set(allLines(p).map((l) => l.id));
    const fixed = raiseIds(p);
    for (const set of [st.exclude, st.include]) for (const id of [...set]) if (!ids.has(id) || fixed.has(id)) set.delete(id);
    const qs = new Set((p.questions || []).map((q) => q.id));
    for (const k of Object.keys(st.answers)) if (!qs.has(k)) delete st.answers[k];
    for (const q of p.questions || []) if (!st.answers[q.id] || !st.answers[q.id].touched) st.answers[q.id] = { use: q.suggestion ? 'suggestion' : 'apart', text: q.suggestion ? q.suggestion.text : '' };
    render();
    const now = chosenCount();
    if (said) announce(`${said} ${plural(now, 'line')} to add.`);
    else if (had && now !== was) announce(`Preview updated: ${plural(now, 'line')} to add.`);
    planFollow(p, followed);
  }

  const allLines = (p) => (p ? p.recipes.flatMap((x) => x.lines) : []);
  const chosen = (l) => !(l.reference && l.reference.expanded) && (st.include.has(l.id) || (l.selected && !st.exclude.has(l.id)));
  // the lines of a raise are the lines of the entry on the list: they follow it, none can be left out
  const raiseIds = (p) => new Set((p ? p.recipes.filter((x) => x.action === 'raise') : []).flatMap((x) => x.lines.map((l) => l.id)));
  const chosenCount = () => allLines(st.preview).filter(chosen).length;
  const skippedIds = () => new Set((st.preview.skipped_staples || []).map((x) => x.line_id));

  function paintAdd() {
    const n = st.preview ? chosenCount() : 0;
    const span = addBtn.querySelector(':scope > span');
    if (!st.adding && span) span.textContent = n ? `Add ${plural(n, 'item')}` : 'Add';
    addBtn.disabled = st.adding || st.busy || st.marking || !st.preview || n === 0;
  }

  function setChosen(l, on) {
    if (on === !!l.selected) { st.include.delete(l.id); st.exclude.delete(l.id); }
    else if (on) { st.include.add(l.id); st.exclude.delete(l.id); }
    else { st.exclude.add(l.id); st.include.delete(l.id); }
  }

  // ---- drawing the preview --------------------------------------------------------------------

  function render() {
    const p = st.preview;
    const a = document.activeElement;
    const keep = a && ctl.el.contains(a) ? a.dataset.fkey : null;
    const main = p.recipes.find((x) => x.parent == null) || p.recipes[0];
    const skipped = skippedIds();
    const kids = [];
    if (st.notice) kids.push(banner({ kind: 'info', title: 'The list changed meanwhile', message: st.notice, role: 'status', focusable: true }));
    if (st.marked) kids.push(markedNotice());
    if (main.present) kids.push(presentChoice(main));
    const raising = main.action === 'raise';
    const scaled = base && main.servings != null ? `amounts for ${plural(Number(numText(main.servings)), 'serving')}${main.factor !== 1 ? ` (×${numText(main.factor)})` : ''}` : main.factor !== 1 ? `amounts ×${numText(main.factor)}` : 'amounts as written';
    const headId = uid('will');
    kids.push(el('h3', { class: 'shop-add-group-title', id: headId }, raising ? 'Will change on the list' : 'Will be added',
      el('span', { class: 'shop-add-group-note' }, ` · ${raising ? 'the recipe in all, ' : ''}${scaled}`,
        raising ? null : [' · ', icon('jar', { class: 'shop-add-legend-jar' }), ' marks what you always have'])));
    const shown = main.lines.filter((l) => !skipped.has(l.id) || st.include.has(l.id));
    kids.push(el('ul', { class: 'shop-add-items', 'aria-labelledby': headId }, shown.map((l) => lineRow(p, main, l))));
    if (!shown.length) kids.push(el('p', { class: 'muted' }, raising ? 'None of the recipe’s lines is on the list any more.' : 'Every ingredient of this recipe is a staple.'));
    kids.push(staplesGroup(p, skipped));
    setKids(lines, kids);
    paintAdd();
    // the focus goes where an action wanted it, else back to the control it was on (by its key)
    const want = st.focusKey || keep;
    const t = want && ctl.el.querySelector(`[data-fkey="${CSS.escape(want)}"]`);
    if (t) { st.focusKey = null; if (t !== document.activeElement) t.focus(); }
    else if (a && !a.isConnected) amountIn.focus({ preventScroll: true });
  }

  function presentChoice(main) {
    const now = main.present.servings;
    const name = uid('present');
    // a raise adds the servings asked for to the entry's (the preview of a raise says the sum)
    const raiseTo = now != null && base && st.servings != null ? `Raise it to ${plural(Number(numText(now + st.servings)), 'serving')}` : 'Add to the amounts already there';
    const radio = (value, label, hint) => {
      const inp = el('input', { type: 'radio', name, value, checked: st.ifPresent === value, dataset: { fkey: 'present:' + value } });
      inp.addEventListener('change', () => { if (inp.checked) { st.ifPresent = value; refresh(); } });
      return el('label', { class: 'check shop-add-radio' }, inp, el('span', {}, label, hint ? el('span', { class: 'muted small shop-add-radio-hint' }, hint) : null));
    };
    return el('fieldset', { class: 'shop-add-present' },
      el('legend', {}, `This recipe is on the list already${now != null ? ` (${plural(Number(numText(now)), 'serving')})` : ''}.`),
      radio('raise', raiseTo, 'Its lines grow; nothing is listed twice.'),
      radio('again', 'Add it a second time', 'A second entry under “Recipes on this list”.'));
  }

  /** One line of the preview (and, for an expanded reference, its recipe's lines nested under it). */
  function lineRow(p, entry, l) {
    const on = chosen(l);
    const isRef = !!l.reference;
    const expanded = isRef && l.reference.expanded;
    const fixed = entry.action === 'raise';
    const textId = uid('ln');
    const infoId = uid('lni');
    const info = lineInfo(p, l, infoId);
    const box = el('input', { type: 'checkbox', checked: on, disabled: expanded || fixed, dataset: { fkey: 'line:' + l.id }, 'aria-describedby': info.childNodes.length ? infoId : null });
    box.addEventListener('change', () => { setChosen(l, box.checked); render(); });
    const text = el('span', { class: 'shop-add-text', id: textId },
      l.amount_text ? el('strong', { class: 'shop-amount' }, l.amount_text) : null, l.amount_text ? ' ' : null,
      el('span', {}, l.name),
      l.optional ? [' ', el('span', { class: 'shop-add-tag is-optional' }, 'optional')] : null,
      l.staple ? [' ', el('span', { class: 'shop-add-tag is-staple' }, 'staple')] : null);
    const aisle = el('span', { class: ['shop-add-aisle', l.aisle_source === 'ai' && 'is-ai'] }, l.aisle || 'Other',
      l.aisle_source === 'ai' ? el('span', { class: 'shop-add-ai' }, vh(', '), 'AI guess') : null);
    // the jar: the lines of a raise follow the entry, a reference is a recipe, a staple is one already
    const jar = fixed ? null : isRef || l.staple || !l.food_key
      ? el('span', { class: 'shop-add-jar-gap', 'aria-hidden': 'true' })
      : button({ label: `I always have ${l.name}`, icon: 'jar', iconOnly: true, variant: 'quiet', size: 'sm', class: 'shop-add-jar',
        attrs: { 'data-fkey': 'jar:' + l.id }, onClick: (e) => markStaple(l, e.currentTarget) });
    const row = el('li', { class: ['shop-add-item', !on && 'is-off', expanded && 'is-expanded'], dataset: { lineId: l.id, effect: l.effect } },
      el('div', { class: 'shop-add-row' }, el('label', { class: 'shop-add-tick' }, box, text), aisle, jar),
      info.childNodes.length ? info : null);
    if (expanded) {
      for (const sub of nestedOf(p, entry, l)) {
        const subId = uid('sub');
        row.append(el('div', { class: 'shop-add-sub' },
          el('h4', { class: 'shop-add-sub-title', id: subId }, `${sub.title}`, el('span', { class: 'shop-add-group-note' }, sub.servings != null ? ` · ${plural(Number(numText(sub.servings)), 'serving')}` : ` · ×${numText(sub.factor)}`)),
          el('ul', { class: 'shop-add-items', 'aria-labelledby': subId }, sub.lines.filter((x) => !skippedIds().has(x.id) || st.include.has(x.id)).map((x) => lineRow(p, sub, x)))));
      }
    }
    return row;
  }

  /**
   * The nested entry of an expanded reference line: the entry whose `parent` is this entry's
   * `index` and whose `path` is the reference's, else the one at the same place among the
   * expanded lines.
   */
  function nestedOf(p, entry, l) {
    const kids = p.recipes.filter((x) => x.parent != null && x.parent === entry.index);
    const byPath = kids.filter((x) => x.path === l.reference.path);
    if (byPath.length) return byPath;
    const k = entry.lines.filter((x) => x.reference && x.reference.expanded).indexOf(l);
    return kids[k] ? [kids[k]] : [];
  }

  /** What is said under a line: merge, extra, apart, question, reference. */
  function lineInfo(p, l, id) {
    const kids = [];
    if (l.effect === 'merge' && l.before_text) {
      kids.push(el('p', { class: 'shop-add-merge' }, icon('list', { class: 'icon-sm' }),
        el('span', {}, 'On the list: ', el('span', { class: 'shop-add-before' }, l.before_text), el('span', { 'aria-hidden': 'true' }, ' → '), vh(' becomes '),
          el('strong', {}, l.after_text || ''))));
    }
    if (l.effect === 'extra') kids.push(el('p', { class: 'shop-add-extra' }, icon('cart', { class: 'icon-sm' }), 'Already in the cart, so this goes on a new line.'));
    if (l.effect === 'unchanged') kids.push(el('p', { class: 'shop-add-extra' }, icon('cart', { class: 'icon-sm' }), 'Already in the cart; nothing changes.'));
    if (l.effect === 'removed') {
      kids.push(el('p', { class: 'shop-add-removed' }, icon('info', { class: 'icon-sm' }),
        raiseIds(p).has(l.id) ? 'You removed this from the list, so it stays off.' : 'You removed this from the list. Tick it to add it again.'));
    }
    if (l.effect === 'new' && l.with && l.with.length && chosen(l)) kids.push(el('p', { class: 'shop-add-with muted small' }, `On one line with the other ${l.name} here: ${l.after_text}`));
    const why = apartWords(l.apart);
    if (why && !l.question_id) kids.push(el('p', { class: 'shop-apart shop-add-apart' }, icon('warning', { class: 'icon-sm' }), why));
    const q = l.question_id && (p.questions || []).find((x) => x.id === l.question_id);
    // a question is asked once, at the first chosen line of its food
    const first = q && allLines(p).find((x) => x.question_id === q.id && chosen(x));
    if (q && first === l) kids.push(questionBox(q, l, why));
    if (l.reference) kids.push(referenceBox(l));
    return el('div', { class: 'shop-add-info', id }, kids);
  }

  /** A question at its line: use the suggestion, keep apart or type a text (sent with "Add"). */
  function questionBox(q, l, why) {
    const ans = st.answers[q.id];
    const name = uid('q');
    const legendId = uid('ql');
    const radio = (use, label, extra) => {
      const inp = el('input', { type: 'radio', name, value: use, checked: ans.use === use, dataset: { fkey: `q:${q.id}:${use}` } });
      inp.addEventListener('change', () => { if (inp.checked) { ans.use = use; ans.touched = true; if (use === 'text') st.focusKey = 'qtext:' + q.id; render(); } });
      return el('label', { class: 'check shop-add-radio' }, inp, el('span', {}, label, extra || null));
    };
    const typed = input({ name: 'answer', value: ans.text || '', autocomplete: 'off', 'aria-label': `What to buy of ${q.name}`, class: 'shop-add-answer', dataset: { fkey: 'qtext:' + q.id }, placeholder: 'e.g. 4 onions' });
    typed.addEventListener('input', () => { ans.text = typed.value; ans.touched = true; if (ans.use !== 'text') { ans.use = 'text'; ctl.el.querySelector(`[data-fkey="${CSS.escape(`q:${q.id}:text`)}"]`).checked = true; } });
    typed.addEventListener('focus', () => { if (ans.use !== 'text') { ans.use = 'text'; ans.touched = true; const rb = ctl.el.querySelector(`[data-fkey="${CSS.escape(`q:${q.id}:text`)}"]`); if (rb) rb.checked = true; } });
    const ai = q.suggestion && q.suggestion.source === 'ai';
    return el('fieldset', { class: 'shop-question shop-add-question', 'aria-labelledby': legendId },
      el('legend', { class: 'shop-q-text', id: legendId }, `Combine ${q.amounts.join(' and ')} ${q.name}?`, why ? el('span', { class: 'muted small' }, ` (${why})`) : null),
      el('div', { class: 'shop-add-q-choices' },
        q.suggestion ? radio('suggestion', `Use “${q.suggestion.text}”`, ai ? [' ', el('span', { class: 'shop-add-tag is-ai' }, 'suggested by AI')] : null) : null,
        radio('apart', 'Keep apart'),
        el('div', { class: 'shop-add-q-type' }, radio('text', 'Type it:'), typed)));
  }

  /** A line that is another recipe: expand it into its ingredients, or take that back. */
  function referenceBox(l) {
    const ref = l.reference;
    const path = ref.path;
    if (ref.expanded) {
      return el('p', { class: 'shop-add-ref' }, icon('link', { class: 'icon-sm' }),
        el('span', {}, `Its ingredients are added instead, listed below.`), ' ',
        el('button', { type: 'button', class: 'link-btn', dataset: { fkey: 'unexpand:' + path }, onclick: () => { st.expand.delete(path); st.notice = null; st.focusKey = 'expand:' + path; refresh(); } }, `Add the line “${l.name}” instead`));
    }
    if (st.asking === path) {
      const inp = input({ name: 'ref-servings', type: 'number', inputmode: 'decimal', min: '1', step: '1', autocomplete: 'off', class: 'shop-add-num', dataset: { fkey: 'refserv:' + path } });
      const f = field({ label: `Servings of ${ref.title}`, control: inp, hint: 'The amount in this recipe cannot be turned into servings of that one.' });
      const done = () => {
        const v = Number(inp.value);
        if (!(v > 0)) { f.setError('Enter a number of servings above 0.'); inp.focus(); return; }
        st.asking = null; st.expand.set(path, { servings: v }); st.focusKey = 'unexpand:' + path; refresh();
      };
      const back = () => { st.asking = null; st.focusKey = 'expand:' + path; render(); };
      inp.addEventListener('keydown', (e) => { if (e.key === 'Enter') { e.preventDefault(); done(); } if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); back(); } });
      return el('div', { class: 'shop-add-ref-ask' }, f,
        el('div', { class: 'cluster' },
          button({ label: 'Add its ingredients', size: 'sm', variant: 'primary', onClick: done }),
          button({ label: 'Cancel', size: 'sm', onClick: back })));
    }
    return el('p', { class: 'shop-add-ref' }, icon('link', { class: 'icon-sm' }),
      el('span', {}, `You have a recipe: ${ref.title}.`), ' ',
      el('button', { type: 'button', class: 'link-btn', dataset: { fkey: 'expand:' + path },
        onclick: () => {
          if (ref.needs_servings) { st.asking = path; st.focusKey = 'refserv:' + path; render(); return; }
          st.expand.set(path, null); st.focusKey = 'unexpand:' + path; refresh();
        } }, 'Add its ingredients instead'));
  }

  function staplesGroup(p, skipped) {
    const left = allLines(p).filter((l) => skipped.has(l.id) && !st.include.has(l.id));
    const id = uid('stp');
    // the household setting until the visitor changes it for this add (then it is sent)
    const skipOn = skipping();
    const sw = el('input', { type: 'checkbox', role: 'switch', checked: skipOn, dataset: { fkey: 'skip' } });
    sw.addEventListener('change', () => { st.skipStaples = sw.checked; st.notice = null; refresh(); });
    return el('section', { class: 'shop-add-staples', 'aria-labelledby': id },
      el('h3', { class: 'shop-add-group-title', id }, icon('jar', { fill: true, class: 'shop-add-staples-jar' }), 'Staples, left out', left.length ? el('span', { class: 'shop-add-group-note' }, ' · tap one to add it') : null),
      left.length
        ? el('ul', { class: 'shop-add-chips' }, left.map((l) => el('li', {},
          button({ label: l.name, icon: 'plus', size: 'sm', class: 'shop-add-chip', attrs: { 'aria-label': `Add ${l.name}${l.amount_text ? ` (${l.amount_text})` : ''} back`, 'data-fkey': 'staple:' + l.id },
            onClick: () => { st.include.add(l.id); st.exclude.delete(l.id); st.focusKey = 'line:' + l.id; render(); announce(`${l.name} is added back.`); } }))))
        : el('p', { class: 'muted small' }, skipOn ? 'None of the staples is in this recipe.' : 'Staples are added like everything else this time.'),
      el('label', { class: 'check shop-switch shop-add-skip' }, sw, el('span', {}, 'Skip staples for this add')));
  }

  /** Are staples skipped in this add: the visitor's choice here, else the household setting. */
  function skipping() {
    return st.skipStaples ?? st.householdSkip ?? (st.preview && (st.preview.skipped_staples || []).length > 0);
  }

  // ---- marking a staple -----------------------------------------------------------------------

  /** The notice of the latest marking, with Undo. */
  function markedNotice() {
    const m = st.marked;
    const undo = el('button', { type: 'button', class: 'link-btn shop-add-undo', dataset: { fkey: 'mark-undo' }, 'aria-label': `Undo: ${m.name} is not a staple` }, 'Undo');
    undo.addEventListener('click', () => undoMark(undo));
    return el('div', { class: 'banner banner-ok shop-add-marked' },
      el('p', { class: 'shop-add-marked-text' }, el('strong', {}, `${capital(m.name)} is a staple now.`), ' ', noticeRest(m)),
      undo);
  }
  const noticeRest = (m) => (m.stays ? 'Staples are added this time, so it stays on this add.' : 'It is left out of this add and of later ones.');

  /** Make a line's food a staple, then show the preview again. */
  async function markStaple(l, btn) {
    if (st.marking || st.busy || st.adding) return;
    stopFollow();
    // the focus goes to the next line's jar (else the one before, else Undo): the line itself may leave
    const jars = [...ctl.el.querySelectorAll('.shop-add-jar')];
    const at = jars.indexOf(btn);
    const near = jars[at + 1] || jars[at - 1];
    st.marking = true;
    setBusy(btn, true);
    paintAdd();
    setKids(msg);
    try {
      await write('/api/shopping/staples/' + encodeURIComponent(l.name), 'PUT', {});
    } catch (e) {
      st.marking = false;
      if (!ctl.isOpen()) return;
      setBusy(btn, false);
      paintAdd();
      showError(e);
      btn.focus();
      return;
    }
    st.marking = false;
    if (!ctl.isOpen()) return;
    const stays = !skipping();
    st.marked = { id: l.id, name: l.name, stays, inc: st.include.has(l.id), exc: st.exclude.has(l.id) };
    // left out of this add: whatever was chosen for the line goes (Undo brings it back)
    if (!stays) { st.include.delete(l.id); st.exclude.delete(l.id); }
    st.focusKey = near ? near.dataset.fkey : 'mark-undo';
    refresh({ keepMark: true, said: `${capital(l.name)} is a staple now. ${noticeRest(st.marked)}` });
  }

  /** Undo the latest marking: the food is no staple again, and its line is chosen as it was. */
  async function undoMark(btn) {
    const m = st.marked;
    if (!m || st.marking || st.adding) return;
    stopFollow();
    st.marking = true;
    btn.disabled = true;
    paintAdd();
    setKids(msg);
    try {
      await write('/api/shopping/staples/' + encodeURIComponent(m.name), 'DELETE');
    } catch (e) {
      // not a staple any more (taken back elsewhere): that is what was asked
      if (e.status !== 404) {
        st.marking = false;
        if (!ctl.isOpen()) return;
        btn.disabled = false;
        paintAdd();
        showError(e);
        btn.focus();
        return;
      }
    }
    st.marking = false;
    if (!ctl.isOpen()) return;
    st.marked = null;
    if (m.inc) st.include.add(m.id);
    if (m.exc) st.exclude.add(m.id);
    st.focusKey = 'jar:' + m.id;
    refresh({ said: `${capital(m.name)} is not a staple any more, and is back on this add.` });
  }

  // ---- committing -----------------------------------------------------------------------------

  async function commit() {
    if (!st.preview || st.adding || st.busy) return;
    // a typed answer needs its text
    for (const q of st.preview.questions || []) {
      const a = st.answers[q.id];
      const l = allLines(st.preview).find((x) => x.question_id === q.id);
      if (a && a.use === 'text' && !String(a.text || '').trim() && l && chosen(l)) {
        const t = ctl.el.querySelector(`[data-fkey="${CSS.escape('qtext:' + q.id)}"]`);
        setKids(msg, banner({ kind: 'error', title: 'One answer is empty', message: `Type what to buy of ${q.name}, or choose another answer.`, role: 'alert' }));
        if (t) { t.setAttribute('aria-invalid', 'true'); t.focus(); }
        return;
      }
    }
    const p = st.preview;
    const answers = {};
    for (const q of p.questions || []) {
      const a = st.answers[q.id];
      if (!a) continue;
      answers[q.id] = a.use === 'text' ? { use: 'text', text: String(a.text).trim() } : { use: a.use };
    }
    const req = { ...request(), preview_token: p.preview_token, answers, exclude: [...st.exclude], include: [...st.include] };
    if (p.learned !== undefined) req.learned = p.learned;
    stopFollow();
    st.adding = true;
    setBusy(addBtn, true, 'Adding…');
    setKids(msg);
    try {
      const res = await write(listPath(st.listId, '/recipes'), 'POST', req);
      if (!ctl.isOpen()) return;
      const name = (res.detail && res.detail.list && res.detail.list.name) || st.listName || 'the list';
      const listId = res.detail && res.detail.list ? res.detail.list : null;
      // lines of a food whose line was removed from the list stay off unless ticked
      const off = (res.skipped || []).length;
      ctl.close(true);
      toast(off ? `Added to ${name}. ${plural(off, 'line')} you removed from the list ${off === 1 ? 'stays' : 'stay'} off.` : `Added to ${name}.`, { action: { label: 'Show list', onClick: () => navigate(listId && !listId.is_default ? link.shopping(listId.id) : link.shopping()) } });
    } catch (e) {
      if (!ctl.isOpen()) return;
      st.adding = false;
      setBusy(addBtn, false);
      if (e.status === 409 && e.code === 'preview_expired' && e.data && e.data.error && e.data.error.preview) {
        st.notice = 'Something on the list or in the recipe changed since this was shown. Here it is again as it is now; check it and add again.';
        st.marked = null;
        took(e.data.error.preview);
        announce('The list changed meanwhile. The preview is shown again.');
        lines.querySelector('.banner')?.focus();
        return;
      }
      showError(e);
      paintAdd();
    }
  }

  return ctl;
}
