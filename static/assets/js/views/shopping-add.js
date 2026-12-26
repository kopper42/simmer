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
//
// "Build shopping list" on the meal plan (docs/MEAL_PLAN.md sections 2.5 and 5, docs/SHOPPING_API.md
// "From the meal plan") opens the same dialog for days of the plan (`openBuildList`):
//
// - The range (docs/MEAL_PLAN.md 14.5): the seven days on screen (named "This week", "Next week",
//   "Last week" or "Week shown" when they are a calendar week, else "Days shown"), from today to
//   their end, the next 7 days (left out when it is the days shown), or two dates. It starts on
//   the days shown, from today when today is among them. A range of more than 31 days is refused
//   here before anything is asked; one with more than 60 recipes is refused by the server's
//   preview (400 `too_many_recipes`), and the dialog says so.
// - "Meals on the shelf (N)", ticked: the shelf's recipes are built too (`plan.shelf`), after the
//   days, with "Sometime" where the others have their day. N comes from the plan's read; without
//   meals on the shelf the box is not shown.
// - The request has `plan: { from, to, restore, shelf }` in place of `recipes`. With the preview it
//   reads the plan's days (GET /api/meal-plan, for the leftovers and notes, which add nothing, and
//   the shelf) and the
//   list (GET …/lists/{list}, to say which recipes change their day and how many lines were added
//   by hand); either may fail, the dialog then says less.
// - "From the plan": each recipe entry of the days with what Update does to it (`plan.entries`):
//   new, on the list, servings changed, comes off (moved out of the days or no longer planned),
//   stays because it was partly bought, skipped because the recipe was deleted, cooked (ticked on
//   the plan: not added, or kept on the list as it is), and the recipes
//   that stay off (taken off the list by hand, or bought and cleared) with "Add again": a tick box
//   that puts the entry into `restore` and asks for a new preview. Leftovers and notes say
//   "nothing to buy".
// - "What changes": lines added and joined, the lines that go or change (`plan.removes`), the
//   staples left out; the questions; every line by aisle behind "Show every line" (checkboxes,
//   jars and staples as in "Add to list"). Line ids follow the place of each recipe in the
//   preview, so a change of the range or of "Add again" drops the choices made on lines.
// - A build that changes nothing says so, and "Update the list" stays off. There is one way to
//   build: Update.
// - Done: a toast "<list> is updated: …" with "Show list".

import { el, setKids, uid, vh, debounce } from '../core/dom.js';
import { icon } from '../core/icons.js';
import { api } from '../core/api.js';
import { link, navigate } from '../core/router.js';
import { dialog, sheet, button, field, input, select, segmented, toast, banner, errorBanner, setBusy, spinner, skeleton, announce } from '../core/ui.js';
import { plural } from '../core/format.js';
import { listPath, write, apartWords } from './shopping-common.js';
import { rangePath, today, addDays, parseDay, weekStart, dayShort, dayShortMonth, dayWithMonth, rangeText } from './meal-plan-common.js';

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

/** Most days one build from the plan covers (the server's limit). */
export const PLAN_DAYS = 31;

/**
 * Open the dialog for a recipe (the detail object of GET /api/recipes/{id}).
 * @param {object} recipe
 * @returns {ReturnType<typeof dialog>}
 */
export function openAddToList(recipe) {
  return openDialog(recipe, null);
}

/**
 * Open the dialog for days of the meal plan.
 * @param {{ from: string, to: string, onClose?: () => void }} week the range it starts with
 *   (yyyy-mm-dd): `to` is the last of the seven days on screen, `from` their first or today;
 *   `onClose` is called when the dialog closes
 * @returns {ReturnType<typeof dialog>}
 */
export function openBuildList(week) {
  return openDialog(null, week);
}

/** "Mon 14 – Sun 20 December", or "Sat 19 December" for one day. */
const rangeWords = (from, to) => (from === to ? dayWithMonth(from) : rangeText(from, to));
const daysIn = (from, to) => Math.round((parseDay(to) - parseDay(from)) / 86400000) + 1;

function openDialog(recipe, week) {
  const r = recipe || {};
  const plan = !!week;
  const base = !plan && Number(r.servings) > 0 ? Number(r.servings) : null;
  const start = plan ? { servings: null, factor: null } : startingAmount(r);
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
    // the build from the plan
    range: plan ? { choice: 'week', from: week.from, to: week.to } : null,
    shelf: true,        // "Meals on the shelf" ticked
    restore: new Set(), // entries that stay off, ticked "Add again"
    days: null,         // the plan's entries of the range (GET /api/meal-plan), for leftovers and notes
    detail: null,       // the list as it is (GET …/lists/{list})
    showLines: false,   // "Show every line"
    tooMany: null,      // the limit a range is over: { reason, n, limit }
  };

  // ---- the fixed part: list, servings ---------------------------------------------------------
  const listSel = select({ name: 'list', disabled: true, dataset: { fkey: 'list' } }, [{ value: 'default', label: 'Default list' }], 'default');
  // "Add again" is about one list: another list starts without it
  listSel.addEventListener('change', () => { st.listId = listSel.value; st.notice = null; resetChoices(); if (st.restore) st.restore.clear(); refresh(); });
  const listField = field({ label: 'Adds to', control: listSel, class: 'shop-add-list' });

  let amountField, amountIn;
  if (plan) {
    amountField = null; amountIn = null;
  } else if (base) {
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
  if (amountField) amountField.classList.add('shop-add-amount');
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
  if (amountIn) amountIn.addEventListener('input', () => amountChanged());
  const rangeBox = plan ? rangeControls() : null;

  const busyNote = el('span', { class: 'shop-add-busy muted small', hidden: true }, spinner(), el('span', {}, 'Updating…'));
  const lines = el('div', { class: 'shop-add-lines', 'aria-live': 'off' }, skeleton('text', { lines: 5 }));
  const msg = el('div', { class: 'shop-add-msg' });
  const head = el('div', { class: 'shop-add-head' },
    plan ? rangeBox : el('div', { class: 'shop-add-recipe' }, el('strong', { class: 'shop-add-title' }, r.title)),
    listField);
  const body = el('div', { class: ['shop-add stack', plan && 'shop-plan'] }, head, el('div', { class: 'shop-add-controls' }, amountField, busyNote), msg, lines);

  // ---- the foot -------------------------------------------------------------------------------
  const addBtn = button({ label: plan ? 'Update the list' : 'Add', icon: plan ? 'cart' : 'plus', variant: 'primary', class: 'shop-add-go', onClick: () => commit(), attrs: { disabled: true } });
  const cancel = button({ label: 'Cancel', onClick: () => ctl.close() });
  const staplesLink = el('a', { href: link.staples(), class: 'shop-add-staples-link small' }, 'Edit staples');
  const phone = window.matchMedia('(max-width: 599px)').matches;
  const opts = {
    title: plan ? 'Shopping list from the plan' : 'Add to shopping list', class: ['shop-add-dialog', plan && 'shop-plan-dialog'].filter(Boolean).join(' '), body,
    actions: [staplesLink, el('span', { class: 'grow' }), cancel, addBtn],
    initialFocus: plan ? rangeBox.querySelector('[role=radio][aria-checked=true]') : amountIn,
    onClose: () => { live.cancel(); liveStep.cancel(); stopFollow(); if (st.ctrl) st.ctrl.abort(); if (plan && week.onClose) week.onClose(); },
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
    if (plan) {
      const req = { plan: { from: st.range.from, to: st.range.to, restore: [...st.restore], shelf: st.shelf } };
      if (st.skipStaples !== null) req.skip_staples = st.skipStaples;
      return req;
    }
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
    if (plan && rangeProblem()) { showBusy(false); st.preview = null; setKids(lines, limitNote()); paintAdd(); return; }
    try {
      const asked = api(listPath(forList, '/preview'), { method: 'POST', body: request(), signal: ctrl.signal });
      // with the plan: the plan's days and the list as it is, read alongside (either may fail)
      const more = plan ? Promise.all([readDays(ctrl.signal), api(listPath(forList), { signal: ctrl.signal }).catch(() => null)]) : null;
      const p = await asked;
      if (more) { [st.days, st.detail] = await more; paintShelf(); }
      if (my !== st.seq || !ctl.isOpen()) return;
      // asked for `default` before the lists were in, and the lists name another list meanwhile
      if (forList === 'default' && st.listId !== 'default' && p.list && p.list.id !== st.listId) { refresh({ keepMark, said }); return; }
      took(p, said);
    } catch (e) {
      if (e.aborted || my !== st.seq || !ctl.isOpen()) return;
      showBusy(false);
      st.focusKey = null;
      // a range with too many days or recipes: said in place of the lines, nothing to update
      const why = e.status === 400 && e.data && e.data.error && e.data.error.reason;
      if (plan && (why === 'too_many_recipes' || why === 'too_many_days')) {
        const x = e.data.error;
        st.tooMany = { reason: why, n: why === 'too_many_days' ? x.days : x.recipes, limit: x.limit, shelf: !!x.shelf };
        st.preview = null;
        setKids(lines, limitNote());
        paintAdd();
        return;
      }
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
    st.tooMany = null;
    // "Add again" keeps only entries that still stay off (or were added again by it)
    if (plan && p.plan) for (const id of [...st.restore]) if (!p.plan.entries.some((x) => x.entry === id && (x.action === 'declined' || x.action === 'add'))) st.restore.delete(id);
    const had = !!st.preview;
    const was = st.preview ? chosenCount() : null;
    st.preview = p;
    if (plan) paintShelf();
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
    if (plan) {
      if (!st.adding && span) span.textContent = 'Update the list';
      addBtn.disabled = st.adding || st.busy || st.marking || !st.preview || !changes(st.preview);
      return;
    }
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
    if (plan) {
      setKids(lines, planKids(p));
      paintAdd();
      const want = st.focusKey || keep;
      const t = want && ctl.el.querySelector(`[data-fkey="${CSS.escape(want)}"]`);
      if (t) { st.focusKey = null; if (t !== document.activeElement) t.focus(); }
      else if (a && !a.isConnected) (rangeBox.querySelector('[role=radio][aria-checked=true]') || addBtn).focus({ preventScroll: true });
      return;
    }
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

  // ---- the build from the plan ------------------------------------------------------------------

  /**
   * The range: the seven days on screen, from today, the next 7 days, or two dates; and the tick
   * box of the shelf. The days on screen can start on any day: they end on `week.to`.
   */
  function rangeControls() {
    const t = today();
    const now = weekStart(t);
    const first = addDays(week.to, -6);
    const calendar = first === weekStart(first);
    const weekName = !calendar ? 'Days shown' : first === now ? 'This week' : first === addDays(now, 7) ? 'Next week' : first === addDays(now, -7) ? 'Last week' : 'Week shown';
    const choices = { week: { from: first, to: week.to } };
    // "From today" runs to the end of the days on screen, so only while that end is ahead
    if (t <= week.to && t !== first) choices.today = { from: t, to: week.to };
    // "Next 7 days" only when it is not the days on screen
    if (t !== first) choices.next = { from: t, to: addDays(t, 6) };
    const options = [{ value: 'week', label: weekName }];
    if (choices.today) options.push({ value: 'today', label: 'From today' });
    if (choices.next) options.push({ value: 'next', label: 'Next 7 days' });
    options.push({ value: 'dates', label: 'Dates…' });
    const start = Object.keys(choices).find((k) => choices[k].from === st.range.from && choices[k].to === st.range.to) || 'dates';
    st.range.choice = start;
    const words = el('strong', { class: 'shop-plan-range-text', 'aria-live': 'polite' }, rangeWords(st.range.from, st.range.to));
    const fromIn = input({ type: 'date', name: 'from', value: st.range.from, class: 'shop-plan-date', dataset: { fkey: 'from' } });
    const toIn = input({ type: 'date', name: 'to', value: st.range.to, class: 'shop-plan-date', dataset: { fkey: 'to' } });
    const fromField = field({ label: 'From', control: fromIn });
    const toField = field({ label: 'To', control: toIn, hint: `At most ${PLAN_DAYS} days.` });
    const dates = el('div', { class: 'shop-plan-dates', hidden: start !== 'dates' }, fromField, toField);
    const seg = segmented({ label: 'Days', value: start, options, onChange: (v) => {
      st.range.choice = v;
      dates.hidden = v !== 'dates';
      if (v === 'dates') { fromIn.value = st.range.from; toIn.value = st.range.to; datesChanged(); return; }
      setRange(choices[v]);
    } });
    seg.classList.add('shop-plan-choices');
    const datesChanged = debounce(() => {
      const from = fromIn.value, to = toIn.value;
      fromField.setError(parseDay(from) ? null : 'Choose a day.');
      if (!parseDay(from) || !parseDay(to)) { toField.setError(parseDay(to) ? null : 'Choose a day.'); return; }
      if (to < from) { toField.setError('The last day is before the first.'); return; }
      toField.setError(null);
      setRange({ from, to });
    }, PREVIEW_DELAY);
    for (const x of [fromIn, toIn]) { x.addEventListener('input', datesChanged); x.addEventListener('change', datesChanged); }
    // the shelf: shown once the plan's read says it holds meals
    const shelfIn = el('input', { type: 'checkbox', checked: st.shelf, dataset: { fkey: 'shelf' } });
    const shelfText = el('span', {}, 'Meals on the shelf');
    const shelfBox = el('label', { class: 'check shop-plan-shelf', hidden: true }, shelfIn, shelfText);
    shelfIn.addEventListener('change', () => {
      st.shelf = shelfIn.checked;
      // line ids follow the place of each recipe, which this changes
      st.restore.clear(); st.notice = null; st.focusKey = 'shelf';
      resetChoices();
      refresh({ said: st.shelf ? 'The shelf is built too.' : 'The shelf is left out.' });
    });
    const box = el('div', { class: 'shop-plan-range' }, words, seg, dates, shelfBox);
    box.words = words;
    box.shelf = { box: shelfBox, text: shelfText };
    return box;
  }

  /** The tick box of the shelf: its count from the plan's read; hidden while the shelf is empty. */
  function paintShelf() {
    if (!rangeBox || !st.days) return;
    const n = st.days.shelf.length;
    rangeBox.shelf.text.textContent = `Meals on the shelf (${n})`;
    // a ticked box stays while the build still shows shelf meals, so it can be unticked
    rangeBox.shelf.box.hidden = n === 0 && !(st.shelf && st.preview && st.preview.plan && st.preview.plan.entries.some((x) => x.day == null && x.action !== 'remove' && x.why !== 'partly_bought'));
  }

  /** A new range: the choices made on lines and "Add again" go (their ids no longer match). */
  function setRange({ from, to }) {
    if (from === st.range.from && to === st.range.to && st.preview) return;
    st.range.from = from; st.range.to = to;
    rangeBox.words.textContent = rangeWords(from, to);
    st.restore.clear(); st.notice = null; st.days = null;
    resetChoices();
    refresh();
  }

  /** The range is too long to ask about: `st.tooMany` is set and true is answered. */
  function rangeProblem() {
    const n = daysIn(st.range.from, st.range.to);
    if (n > PLAN_DAYS) { st.tooMany = { reason: 'too_many_days', n, limit: PLAN_DAYS }; return true; }
    return false;
  }

  /** What is said when a range is over a limit. */
  function limitNote() {
    const x = st.tooMany;
    const message = x.reason === 'too_many_days'
      ? `A shopping list is built from at most ${x.limit} days of the plan, and these are ${x.n}. Choose fewer days.`
      : x.shelf
        ? `A shopping list is built from at most ${x.limit} planned recipes, and these days and the shelf hold ${x.n}. Leave the shelf out or choose fewer days.`
        : `A shopping list is built from at most ${x.limit} planned recipes, and these days hold ${x.n}. Choose fewer days.`;
    return banner({ kind: 'warn', title: x.reason === 'too_many_days' ? 'Too many days at once' : 'Too many recipes at once', message, role: 'status' });
  }

  /** The plan's entries of the range, by day and place, and the shelf (null when they cannot be read). */
  async function readDays(signal) {
    const key = st.range.from + '/' + st.range.to;
    if (st.days && st.days.key === key) return st.days;
    try {
      const r = await api(rangePath(st.range.from, st.range.to), { signal });
      const entries = (r.entries || []).slice().sort((a, b) => (a.day < b.day ? -1 : a.day > b.day ? 1 : 0) || Number(a.position) - Number(b.position));
      const shelf = (Array.isArray(r.shelf) ? r.shelf : []).filter((e) => e.kind === 'recipe');
      return { key, entries, shelf };
    } catch {
      return null;
    }
  }

  /** Does this Update change anything on the list? */
  function changes(p) {
    if (!p || !p.plan) return false;
    if (p.plan.removes.length || p.plan.entries.some((x) => ['add', 'rescale', 'remove'].includes(x.action))) return true;
    // a recipe that stays but changes its day (or goes to the shelf, or comes off it)
    return p.plan.entries.some((x) => x.action === 'keep' && listDayOf(x) !== undefined && (listDayOf(x) || null) !== (x.day || null));
  }

  /** The day the list has for a recipe of this row (undefined when the list was not read). */
  function listDayOf(row) {
    if (!st.detail || !row.list_recipe_id) return undefined;
    const lr = (st.detail.recipes || []).find((x) => x.id === row.list_recipe_id);
    return lr ? lr.plan_day : undefined;
  }

  /** The lines of the plan's build: the entries, what changes, the questions, every line. */
  function planKids(p) {
    const kids = [];
    if (st.notice) kids.push(banner({ kind: 'info', title: 'The list or the plan changed meanwhile', message: st.notice, role: 'status', focusable: true }));
    if (st.marked) kids.push(markedNotice());
    kids.push(entriesSection(p));
    const wanted = p.plan.entries.filter((x) => x.action !== 'remove' && x.why !== 'partly_bought');
    if (!changes(p)) {
      kids.push(banner({ kind: 'info', title: 'Nothing to update', role: 'status',
        message: wanted.length ? `${st.listName || 'The list'} already has these days as they are planned.` : 'These days hold no recipes to shop for.' }));
      return kids;
    }
    const everyId = uid('every');
    kids.push(summarySection(p, everyId));
    const qs = questionsSection(p);
    if (qs) kids.push(qs);
    kids.push(el('div', { class: 'shop-plan-every-lines', id: everyId, hidden: !st.showLines }, st.showLines ? aisleSections(p) : null));
    kids.push(staplesGroup(p, skippedIds()));
    return kids;
  }

  /** "From the plan": every recipe entry of the days and what Update does with it. */
  function entriesSection(p) {
    const rows = p.plan.entries;
    const left = rows.filter((x) => x.action === 'remove' || x.why === 'partly_bought');
    const wanted = rows.filter((x) => !left.includes(x));
    // leftovers and notes come from the plan's own read, in their places of the day
    const days = st.days ? st.days.entries.filter((e) => e.day >= p.plan.from && e.day <= p.plan.to) : [];
    const place = new Map(days.map((e, i) => [e.id, i]));
    // a recipe whose entry left the days sits at the day the list had for it (else at the end);
    // the shelf ("Sometime") comes after the days, in the preview's order
    const SHELF = '~shelf';
    const items = [
      ...wanted.map((x, i) => ({ day: x.day || SHELF, at: place.has(x.entry) ? place.get(x.entry) : 1e6 + i, row: x })),
      ...days.filter((e) => e.kind !== 'recipe').map((e) => ({ day: e.day, at: place.get(e.id), entry: e })),
      ...left.map((x, i) => ({ day: listDayOf(x) || (listDayOf(x) === null ? SHELF : '9999'), at: 2e6 + i, row: x, gone: true })),
    ].sort((a, b) => (a.day < b.day ? -1 : a.day > b.day ? 1 : 0) || a.at - b.at);
    const leftovers = new Set(days.filter((e) => e.kind === 'leftover').map((e) => e.day)).size;
    const notes = days.filter((e) => e.kind === 'note').length;
    const cooked = wanted.filter((x) => x.why === 'cooked').length;
    const counts = [plural(wanted.length - cooked, 'recipe'), cooked ? `${cooked} cooked` : null, leftovers ? `${plural(leftovers, 'day')} of leftovers` : null, notes ? plural(notes, 'note') : null].filter(Boolean).join(', ');
    const id = uid('plan');
    const declined = rows.some((x) => x.action === 'declined' || st.restore.has(x.entry));
    return el('section', { class: 'shop-plan-entries', 'aria-labelledby': id },
      el('h3', { class: 'shop-add-group-title', id }, 'From the plan', el('span', { class: 'shop-add-group-note' }, ` · ${counts}`)),
      items.length || left.length
        ? el('ul', { class: 'shop-plan-rows', 'aria-labelledby': id }, items.map((x) => (x.row ? entryRow(x.row, x.gone) : quietRow(x.entry))))
        : el('p', { class: 'muted small' }, 'Nothing is planned on these days.'),
      declined ? el('p', { class: 'muted small shop-plan-hint' }, '“Add again” adds the whole recipe as it is planned now. A line brought back with Undo after its recipe left the list is a line of its own; the recipe stays off.') : null);
  }

  const amountOf = (x) => (x.servings != null && Number(x.servings) > 0 ? plural(+Number(x.servings).toFixed(2), 'serving') : `×${+Number(x.factor || 1).toFixed(2)}`);
  const badge = (text, kind) => el('span', { class: ['shop-plan-badge', kind && 'is-' + kind] }, text);

  /** One recipe entry of the days (or, `gone`, a recipe whose entry left them). */
  function entryRow(x, gone = false) {
    const notes = [];
    let tag = null, struck = false, box = null;
    const elsewhere = x.day ? `moved to ${dayShortMonth(x.day)}` : x.why === 'not_planned' ? 'no longer planned' : 'moved to the shelf';
    if (x.action === 'add') tag = badge('new', 'new');
    else if (x.action === 'keep' && x.why === 'partly_bought') { tag = badge('stays', 'keep'); notes.push(`${elsewhere}, partly bought, so it stays on the list`); }
    else if (x.action === 'keep') {
      tag = badge('on the list', 'keep');
      if (x.why === 'cooked') notes.push('cooked, so it stays on the list as it is');
      const was = listDayOf(x);
      if (was !== undefined && (was || null) !== (x.day || null)) notes.push(was ? `on the list for ${dayShortMonth(was)}` : 'on the list without a day');
    } else if (x.action === 'rescale') tag = badge('servings change', 'change');
    else if (x.action === 'remove') { tag = badge('comes off', 'off'); struck = true; notes.push(x.why === 'moved' ? elsewhere : 'no longer planned'); }
    else if (x.action === 'declined') notes.push(x.why === 'emptied' ? 'bought or cleared, so it stays off' : 'taken off the list by hand, so it stays off');
    else if (x.action === 'skipped' && x.why === 'cooked') { tag = badge('nothing to buy', 'quiet'); notes.push('cooked'); }
    else if (x.action === 'skipped') { tag = badge('skipped', 'quiet'); notes.push(x.why === 'bad_factor' ? 'its servings cannot be used; change them on the plan' : 'the recipe was deleted'); }
    if (x.recipe_deleted && x.action !== 'skipped') notes.push('the recipe is no longer in the collection; the list keeps it as it is');
    else if (x.recipe_changed) notes.push('the recipe changed since it was added');
    if (x.also_by_hand) notes.push('also on the list, added by hand');
    // "Add again": a recipe that stays off, or one added again by it
    if (x.action === 'declined' || (x.action === 'add' && st.restore.has(x.entry))) {
      const inp = el('input', { type: 'checkbox', checked: st.restore.has(x.entry), 'aria-label': `Add again: ${x.title}`, dataset: { fkey: 'restore:' + x.entry } });
      inp.addEventListener('change', () => {
        if (inp.checked) st.restore.add(x.entry); else st.restore.delete(x.entry);
        // line ids follow the place of each recipe, which this changes
        resetChoices(); st.notice = null; st.focusKey = 'restore:' + x.entry;
        refresh({ said: inp.checked ? `${x.title} is added again.` : `${x.title} stays off.` });
      });
      box = el('label', { class: 'check shop-plan-again' }, inp, el('span', {}, 'Add again'));
    }
    return el('li', { class: ['shop-plan-row', struck && 'is-struck', gone && 'is-left', (x.action === 'declined' || x.action === 'skipped') && 'is-quiet'], dataset: { entryId: x.entry, action: x.action } },
      el('span', { class: 'shop-plan-day' }, gone ? (listDayOf(x) ? dayShort(listDayOf(x)) : listDayOf(x) === null ? 'Sometime' : '') : x.day ? dayShort(x.day) : 'Sometime'),
      el('span', { class: 'shop-plan-main' },
        el('span', { class: 'shop-plan-title' }, x.title), ' ', el('span', { class: 'shop-plan-amount' }, amountOf(x)),
        notes.length ? el('span', { class: 'shop-plan-note' }, notes.join(' · ')) : null),
      box || tag);
  }

  /** Leftovers or a note of the days: nothing to buy. */
  function quietRow(e) {
    const title = e.kind === 'note' ? e.note : `Leftovers of ${e.title || 'a recipe'}`;
    return el('li', { class: 'shop-plan-row is-quiet', dataset: { entryId: e.id, action: e.kind } },
      el('span', { class: 'shop-plan-day' }, dayShort(e.day)),
      el('span', { class: 'shop-plan-main' }, el('span', { class: 'shop-plan-title' }, title)),
      badge('nothing to buy', 'quiet'));
  }

  /** "What changes on Groceries": lines added and joined, lines that go or change, staples, by hand. */
  function summarySection(p, linesId) {
    const chosenLines = allLines(p).filter(chosen);
    const joined = chosenLines.filter((l) => l.effect === 'merge').length;
    const goes = p.plan.removes.filter((x) => x.after == null).length;
    const left = (p.skipped_staples || []).filter((x) => !st.include.has(x.line_id)).length;
    const byHand = st.detail ? st.detail.items.filter((i) => (i.sources || []).length && i.sources.every((x) => x.kind === 'hand')).length : null;
    const id = uid('sum');
    const toggle = el('button', { type: 'button', class: 'link-btn shop-plan-every', 'aria-expanded': String(st.showLines), 'aria-controls': linesId, dataset: { fkey: 'every' } },
      st.showLines ? 'Hide the lines' : 'Show every line');
    toggle.addEventListener('click', () => { st.showLines = !st.showLines; st.focusKey = 'every'; render(); });
    const facts = [];
    facts.push(el('li', {}, el('strong', {}, chosenLines.length ? `${plural(chosenLines.length, 'line')} added` : 'No lines added'),
      joined ? `, ${joined} of them joined to lines already on the list` : ''));
    if (p.plan.removes.length) {
      facts.push(el('li', {}, el('strong', {}, goes ? `${plural(goes, 'line')} ${goes === 1 ? 'goes' : 'go'}` : `${plural(p.plan.removes.length, 'line')} ${p.plan.removes.length === 1 ? 'changes' : 'change'}`),
        goes && p.plan.removes.length > goes ? `, ${p.plan.removes.length - goes} ${p.plan.removes.length - goes === 1 ? 'changes' : 'change'}` : '',
        el('ul', { class: 'shop-plan-removes' }, p.plan.removes.map((x) => el('li', { dataset: { itemId: x.item } },
          el('span', { class: x.after == null ? 'shop-plan-gone' : null }, x.before), el('span', { 'aria-hidden': 'true' }, ' → '), vh(x.after == null ? ', ' : ' becomes '),
          x.after == null ? el('span', { class: 'muted' }, 'goes') : el('strong', {}, x.after))))));
    }
    if (left) facts.push(el('li', {}, `${plural(left, 'staple')} left out`));
    facts.push(el('li', { class: 'muted' }, byHand ? `${plural(byHand, 'line')} added by hand and the ticked lines stay as they are.` : 'Lines added by hand and ticked lines stay as they are.'));
    return el('section', { class: 'shop-plan-summary', 'aria-labelledby': id },
      el('h3', { class: 'shop-add-group-title', id }, `What changes on ${st.listName || 'the list'}`),
      el('ul', { class: 'shop-plan-facts' }, facts),
      allLines(p).length ? toggle : null);
  }

  /** The questions of the build, each at the first chosen line of its food. */
  function questionsSection(p) {
    const asks = (p.questions || []).map((q) => ({ q, l: allLines(p).find((x) => x.question_id === q.id && chosen(x)) })).filter((x) => x.l);
    if (!asks.length) return null;
    const id = uid('qs');
    return el('section', { class: 'shop-plan-questions', 'aria-labelledby': id },
      el('h3', { class: 'shop-add-group-title', id }, asks.length === 1 ? 'One question' : `${asks.length} questions`),
      asks.map(({ q, l }) => questionBox(q, l, apartWords(l.apart))));
  }

  /** Every line of the recipes that arrive, by aisle (in the order the aisles first come). */
  function aisleSections(p) {
    const skipped = skippedIds();
    const groups = new Map();
    for (const entry of p.recipes) {
      for (const l of entry.lines) {
        if (skipped.has(l.id) && !st.include.has(l.id)) continue;
        const a = l.aisle || 'Other';
        if (!groups.has(a)) groups.set(a, []);
        groups.get(a).push({ entry, l });
      }
    }
    const names = [...groups.keys()].sort((a, b) => (a === 'Other') - (b === 'Other'));
    const id = uid('every');
    const out = [el('h3', { class: 'shop-add-group-title', id }, 'Every line', el('span', { class: 'shop-add-group-note' }, [' · ', icon('jar', { class: 'shop-add-legend-jar' }), ' marks what you always have']))];
    for (const name of names) {
      const gid = uid('aisle');
      out.push(el('section', { class: 'shop-plan-aisle', 'aria-labelledby': gid },
        el('h4', { class: 'shop-add-sub-title', id: gid }, name),
        el('ul', { class: 'shop-add-items', 'aria-labelledby': gid }, groups.get(name).map(({ entry, l }) => lineRow(p, entry, l)))));
    }
    if (!names.length) out.push(el('p', { class: 'muted small' }, 'No lines to add.'));
    return out;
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
      l.staple ? [' ', el('span', { class: 'shop-add-tag is-staple' }, 'staple')] : null,
      plan ? el('span', { class: 'shop-add-from' }, entry.title) : null);
    // under "Every line" the aisle is the group's title; only a guess of the AI is said again
    const aisle = plan && l.aisle_source !== 'ai' ? null : el('span', { class: ['shop-add-aisle', l.aisle_source === 'ai' && 'is-ai'] }, l.aisle || 'Other',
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
    // from the plan, the questions are asked together above the lines
    if (q && first === l && !plan) kids.push(questionBox(q, l, why));
    if (l.reference && plan) kids.push(el('p', { class: 'shop-add-ref' }, icon('link', { class: 'icon-sm' }), el('span', {}, `A recipe of its own (${l.reference.title}); it stays one line. Plan it to buy its ingredients.`)));
    else if (l.reference) kids.push(referenceBox(l));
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
        : el('p', { class: 'muted small' }, skipOn ? `None of the staples is in ${plan ? 'these recipes' : 'this recipe'}.` : 'Staples are added like everything else this time.'),
      el('label', { class: 'check shop-switch shop-add-skip' }, sw, el('span', {}, plan ? 'Skip staples this time' : 'Skip staples for this add')));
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
    setBusy(addBtn, true, plan ? 'Updating…' : 'Adding…');
    setKids(msg);
    try {
      const res = await write(listPath(st.listId, '/recipes'), 'POST', req);
      if (!ctl.isOpen()) return;
      if (plan) { built(res); return; }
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
        st.notice = plan
          ? 'Something on the list, in the plan or in a recipe changed since this was shown. Here it is again as it is now; check it and update again.'
          : 'Something on the list or in the recipe changed since this was shown. Here it is again as it is now; check it and add again.';
        // the list's own read (days on the list, lines by hand) is read again with it
        if (plan) {
          st.detail = await api(listPath(st.listId)).catch(() => st.detail);
          if (!ctl.isOpen()) return;
        }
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

  /** The Update is written: say what changed, and close. */
  function built(res) {
    const list = res.detail && res.detail.list ? res.detail.list : null;
    const name = (list && list.name) || st.listName || 'the list';
    const parts = [];
    if ((res.added || []).length) parts.push(`${plural(res.added.length, 'recipe')} added`);
    if ((res.removed || []).length) parts.push(`${plural(res.removed.length, 'recipe')} taken off`);
    if ((res.rescaled || []).length) parts.push(`${plural(res.rescaled.length, 'recipe')} with new servings`);
    const off = (res.skipped || []).length;
    const rest = off ? ` ${plural(off, 'line')} you removed from the list ${off === 1 ? 'stays' : 'stay'} off.` : '';
    ctl.close(true);
    toast(parts.length ? `${name} is updated: ${parts.join(', ')}.${rest}` : `${name} is up to date.${rest}`,
      { action: { label: 'Show list', onClick: () => navigate(list && !list.is_default ? link.shopping(list.id) : link.shopping()) } });
  }

  return ctl;
}
