// Adding to the meal plan (docs/MEAL_PLAN.md sections 2.2 and 2.3), loaded on first use.
//
// - openPicker({ day, add, closed }): "Add" of a day on the plan page, and of the shelf (`day`
//   null: "Add to the shelf", recipes only, docs/MEAL_PLAN.md 14.2). A search over the
//   collection (GET /api/recipes?q=, as Home searches), its results as a list with pictures; before
//   anything is typed the recipes planned most recently (GET /api/meal-plan/recent) and then the
//   recipes changed most recently (the API has no order by date added, so the page sorts a page of
//   summaries by `updated_at`). Choosing a recipe adds it with the recipe's own servings and closes
//   the dialog. "A note instead" switches to a text for an entry without a recipe.
// - openAddToPlan(recipe): "Add to meal plan" of the recipe page's More menu. The next 14 days as
//   a list with what is planned on each (GET /api/meal-plan?from=&to=), with "Sometime" (the
//   shelf, 14.2) above them, the servings (starting at
//   the scale last chosen for the recipe in this tab, as "Add to list" does) and one button. After
//   adding, a message offers "Open the plan".

import { icon } from '../core/icons.js';
import { el, setKids, uid, debounce } from '../core/dom.js';
import { api } from '../core/api.js';
import { link, navigate } from '../core/router.js';
import { button, dialog, field, input, textarea, errorBanner, loading, skeleton, setBusy, toast, emptyState } from '../core/ui.js';
import { pictureFrame } from '../core/pictures.js';
import { plural } from '../core/format.js';
import {
  rangePath, ENTRIES, write, today, addDays, daysFrom, dayShort, dayLong, dayWithMonth, entryTitle, startingAmount, shelfOf,
} from './meal-plan-common.js';

/** The value of the shelf among the days of "Add to meal plan". */
const SHELF = 'shelf';

/** How many recipes each part of the picker shows before anything is typed. */
const RECENT = 5;
const NEWEST = 6;
const SEARCH_LIMIT = 20;
const SEARCH_DELAY = 250;

const servingsText = (r) => (Number(r.servings) > 0 ? plural(+Number(r.servings).toFixed(2), 'serving') : null);

/**
 * The amount a recipe is added with from the picker: its own servings, else the factor 1; nothing
 * when the page does not know its servings (the server then takes the recipe's own).
 */
const ownAmount = (r) => (Number(r.servings) > 0 ? { servings: Number(r.servings) } : r.servings === undefined ? {} : { factor: 1 });

/**
 * The picker of a day.
 * @param {{ day: string, add: (body: object, into: HTMLElement) => Promise<object|null>, closed: (entry?: object) => void }} opts
 *   `add` sends the entry (POST /api/meal-plan/entries with the day) and answers it, or null after
 *   it showed the error in `into`
 * @returns {ReturnType<typeof dialog>}
 */
export function openPicker(opts) {
  const { day } = opts;
  const shelf = day == null;
  const q = input({ type: 'search', name: 'q', autocomplete: 'off', enterkeyhint: 'search', placeholder: 'Search recipes', 'aria-label': 'Search recipes', class: 'plan-pick-search' });
  const results = el('div', { class: 'plan-pick-results', 'aria-live': 'polite', 'aria-busy': 'false' });
  const msg = el('div', { class: 'plan-dialog-msg' });
  const recipePart = el('div', { class: 'plan-pick-part stack-sm' }, opts.top ? opts.top({ close: (entry) => ctl.close(entry), msg }) : null, el('div', { class: 'input-wrap' }, icon('search'), q), results);
  const noteText = textarea({ name: 'note', rows: '3', maxlength: '500', placeholder: 'Eating out' });
  const noteField = field({ label: 'Note', control: noteText, hint: 'An entry without a recipe. Nothing is bought for it.' });
  const notePart = el('div', { class: 'plan-pick-part', hidden: true }, noteField);
  // the shelf holds recipes only: no note there
  const toNote = shelf ? null : button({ label: 'A note instead', variant: 'quiet', class: 'link-btn plan-pick-switch', onClick: () => mode('note') });
  const toRecipe = button({ label: 'A recipe instead', variant: 'quiet', class: 'link-btn plan-pick-switch', onClick: () => mode('recipe'), attrs: { hidden: true } });
  const addNote = button({ label: 'Add note', variant: 'primary', onClick: () => submitNote(), attrs: { hidden: true } });
  let ctl = null;
  let busy = false;
  let seq = 0;
  let searchCtl = null;
  ctl = dialog({
    title: shelf ? 'Add to the shelf' : `Add to ${dayLong(day)}`, class: 'plan-dialog plan-pick',
    body: el('div', { class: 'stack' }, recipePart, notePart, msg),
    actions: [toNote, toRecipe, el('span', { class: 'grow' }), button({ label: 'Cancel', onClick: () => ctl.close() }), addNote],
    initialFocus: q,
    onClose: (entry) => { if (searchCtl) searchCtl.abort(); opts.closed(entry || undefined); },
  });

  function mode(m) {
    const note = m === 'note';
    recipePart.hidden = note; notePart.hidden = !note;
    if (toNote) toNote.hidden = note;
    toRecipe.hidden = !note; addNote.hidden = !note;
    setKids(msg);
    (note ? noteText : q).focus();
  }

  async function choose(r, btn) {
    if (busy) return;
    busy = true;
    setBusy(btn, true, 'Adding…');
    const entry = await opts.add({ recipe: r.id, ...ownAmount(r) }, msg);
    busy = false;
    if (!ctl.isOpen()) return;
    if (entry) ctl.close(entry);
    else setBusy(btn, false);
  }

  async function submitNote() {
    const note = noteText.value.trim();
    if (!note) { noteField.setError('Write what the note should say.'); noteText.focus(); return; }
    if (busy) return;
    busy = true;
    setBusy(addNote, true, 'Adding…');
    const entry = await opts.add({ note }, msg);
    busy = false;
    if (!ctl.isOpen()) return;
    if (entry) ctl.close(entry);
    else setBusy(addNote, false);
  }

  const row = (r, extra) => {
    const b = el('button', { type: 'button', class: 'plan-pick-item', 'aria-label': [r.title, servingsText(r), extra].filter(Boolean).join(', ') },
      pictureFrame(r.image, { thumb: true, ratio: '1 / 1', alt: '', title: r.title, class: 'plan-pick-pic' }),
      el('span', { class: 'plan-pick-text' },
        el('span', { class: 'plan-pick-title' }, r.title),
        el('span', { class: 'plan-pick-meta muted small' }, [servingsText(r), extra].filter(Boolean).join(' · '))));
    b.addEventListener('click', () => choose(r, b));
    return el('li', {}, b);
  };
  const group = (title, items) => (items.length ? el('section', { class: 'plan-pick-group' },
    el('h3', { class: 'plan-pick-head eyebrow' }, title), el('ul', { class: 'plan-pick-list' }, items)) : null);

  /** Before anything is typed: planned lately, then the newest. */
  async function start() {
    const mine = ++seq;
    setKids(results, loading('Loading recipes…', skeleton('text', { lines: 3 })));
    try {
      const [recent, all] = await Promise.all([
        api('/api/meal-plan/recent?limit=' + RECENT),
        api('/api/recipes?limit=100'),
      ]);
      if (mine !== seq || !ctl.isOpen()) return;
      // a recent recipe is { recipe, title, image, day }: shown as a summary, with its servings
      // when the list of recipes has it
      const byId = new Map((all.recipes || []).map((r) => [r.id, r]));
      const planned = (recent.recipes || []).slice(0, RECENT).map((x) => ({
        ...(byId.get(x.recipe) || {}), id: x.recipe, title: x.title, image: x.image, last_day: x.day,
      }));
      const seen = new Set(planned.map((r) => r.id));
      const newest = (all.recipes || []).filter((r) => !seen.has(r.id))
        .sort((a, b) => String(b.updated_at || '').localeCompare(String(a.updated_at || ''))).slice(0, NEWEST);
      setKids(results,
        group('Planned lately', planned.map((r) => row(r, r.last_day ? `last on ${dayWithMonth(r.last_day)}` : null))),
        group('Newest recipes', newest.map((r) => row(r))),
        planned.length || newest.length ? null : emptyState({ icon: 'book', title: 'No recipes yet', message: 'Add a recipe first, or add a note.', headingLevel: 3 }));
    } catch (e) {
      if (mine !== seq || !ctl.isOpen()) return;
      setKids(results, errorBanner(e));
    }
  }

  const search = debounce(async () => {
    const text = q.value.trim();
    if (searchCtl) searchCtl.abort();
    if (!text) { start(); return; }
    const mine = ++seq;
    searchCtl = new AbortController();
    results.setAttribute('aria-busy', 'true');
    try {
      const r = await api('/api/recipes?q=' + encodeURIComponent(text) + '&limit=' + SEARCH_LIMIT, { signal: searchCtl.signal });
      if (mine !== seq || !ctl.isOpen()) return;
      const list = r.recipes || [];
      setKids(results, list.length
        ? group(plural(r.total ?? list.length, 'recipe') + ' found', list.map((x) => row(x)))
        : el('p', { class: 'muted plan-pick-none' }, `No recipe matches “${text}”.`));
    } catch (e) {
      if (mine !== seq || (e && e.aborted) || !ctl.isOpen()) return;
      setKids(results, errorBanner(e));
    } finally {
      if (mine === seq) results.setAttribute('aria-busy', 'false');
    }
  }, SEARCH_DELAY);
  q.addEventListener('input', search);
  q.addEventListener('keydown', (e) => {
    // Enter searches at once; Down moves into the results
    if (e.key === 'Enter') { e.preventDefault(); search.flush(); }
    if (e.key === 'ArrowDown') { const first = results.querySelector('.plan-pick-item'); if (first) { e.preventDefault(); first.focus(); } }
  });
  results.addEventListener('keydown', (e) => {
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
    const all = [...results.querySelectorAll('.plan-pick-item')];
    const i = all.indexOf(document.activeElement);
    if (i < 0) return;
    e.preventDefault();
    if (e.key === 'ArrowUp' && i === 0) q.focus();
    else all[Math.max(0, Math.min(all.length - 1, i + (e.key === 'ArrowDown' ? 1 : -1)))].focus();
  });
  start();
  return ctl;
}

/** How many days "Add to meal plan" offers, from today. */
const DAYS_AHEAD = 14;

/**
 * "Add to meal plan" from the recipe page.
 * @param {object} r the recipe (GET /api/recipes/{id})
 * @returns {ReturnType<typeof dialog>}
 */
export function openAddToPlan(r) {
  const from = today();
  const days = daysFrom(from, DAYS_AHEAD);
  const start = startingAmount(r);
  const bySrv = start.servings != null;
  const num = (n) => String(+Number(n).toFixed(2));
  const inp = input(bySrv
    ? { name: 'servings', type: 'number', inputmode: 'decimal', min: '1', step: '1', class: 'shop-add-num', value: num(start.servings) }
    : { name: 'factor', type: 'number', inputmode: 'decimal', min: '0.05', max: '20', step: 'any', class: 'shop-add-num', value: num(start.factor) });
  inp.id = uid('pa');
  let amountField;
  const step = (d) => {
    const n = Number(inp.value) > 0 ? Number(inp.value) : Number(start.servings);
    inp.value = String(Math.max(1, d > 0 ? Math.floor(n) + 1 : Math.ceil(n) - 1));
    amountField.setError(null);
  };
  const control = bySrv
    ? Object.assign(el('div', { class: 'shop-add-stepper plan-stepper' },
      button({ label: 'Fewer servings', icon: 'minus', iconOnly: true, onClick: () => step(-1), attrs: { 'aria-controls': inp.id } }),
      inp,
      button({ label: 'More servings', icon: 'plus', iconOnly: true, onClick: () => step(1), attrs: { 'aria-controls': inp.id } })), { input: inp })
    : inp;
  amountField = field({ label: bySrv ? 'Servings' : 'Factor', control, hint: bySrv ? `The recipe makes ${num(r.servings)}.` : '1 is the recipe as written.' });
  const listId = uid('pa-days');
  const dayBox = el('div', { class: 'plan-days-list', id: listId }, loading('Loading the plan…', skeleton('text', { lines: 4 })));
  const daysField = el('fieldset', { class: 'plan-days-choice' }, el('legend', { class: 'label' }, 'Day'), dayBox,
    el('p', { class: 'hint' }, `Sometime (the shelf, without a day), or one of the next ${DAYS_AHEAD} days, with what is planned already.`));
  const msg = el('div', { class: 'plan-dialog-msg' });
  const go = button({ label: 'Add', icon: 'plus', variant: 'primary', onClick: () => submit() });
  go.disabled = true;
  let chosen = null;
  const ctl = dialog({
    title: 'Add to meal plan', class: 'plan-dialog plan-from-recipe',
    body: el('form', { class: 'stack', onsubmit: (ev) => { ev.preventDefault(); submit(); } },
      el('h3', { class: 'plan-from-title' }, r.title), daysField, amountField, msg),
    actions: [button({ label: 'Cancel', onClick: () => ctl.close() }), go],
  });
  const label = () => { go.querySelector('span').textContent = chosen === SHELF ? 'Add to the shelf' : chosen ? `Add to ${dayLong(chosen)}` : 'Add'; };

  (async () => {
    let plan;
    try {
      plan = await api(rangePath(from, addDays(from, DAYS_AHEAD - 1)));
    } catch (e) {
      if (!ctl.isOpen()) return;
      setKids(dayBox, errorBanner(e));
      return;
    }
    if (!ctl.isOpen()) return;
    const entries = plan.entries || [];
    // the first day with nothing planned, else today
    chosen = days.find((d) => !entries.some((x) => x.day === d)) || days[0];
    const item = (value, name, what) => {
      const id = uid('pd');
      const radio = el('input', { type: 'radio', name: listId, value, id, checked: value === chosen });
      radio.addEventListener('change', () => { chosen = value; label(); });
      return el('label', { class: ['plan-days-item', value === SHELF && 'is-shelf'], for: id }, radio,
        el('span', { class: 'plan-days-name' }, name),
        el('span', { class: 'plan-days-what muted small' }, what));
    };
    const onShelf = shelfOf(plan).map(entryTitle);
    setKids(dayBox,
      item(SHELF, 'Sometime', onShelf.length ? `On the shelf: ${onShelf.join(', ')}` : 'On the shelf, without a day'),
      days.map((d) => {
        const what = entries.filter((x) => x.day === d).map(entryTitle);
        return item(d, dayShort(d), [d === from ? 'Today' : null, what.length ? what.join(', ') : 'Nothing planned'].filter(Boolean).join(' · '));
      }));
    go.disabled = false;
    label();
    const c = dayBox.querySelector('input:checked');
    if (c) { c.focus(); c.closest('.plan-days-item').scrollIntoView({ block: 'nearest' }); }
  })();

  async function submit() {
    if (!chosen || go.disabled) return;
    const n = Number(inp.value);
    if (bySrv ? !(n > 0) : !(n >= 0.05 && n <= 20)) {
      amountField.setError(bySrv ? 'Enter a number of servings above 0.' : 'Enter a factor from 0.05 to 20.');
      inp.focus();
      return;
    }
    const day = chosen;
    setBusy(go, true, 'Adding…');
    try {
      await write(ENTRIES, 'POST', { day: day === SHELF ? null : day, recipe: r.id, ...(bySrv ? { servings: n } : { factor: n }) });
    } catch (e) {
      if (!ctl.isOpen()) return;
      setBusy(go, false);
      setKids(msg, errorBanner(e));
      return;
    }
    ctl.close();
    toast(day === SHELF ? `${r.title} added to the shelf.` : `${r.title} added to ${dayLong(day)}.`,
      { action: { label: 'Open the plan', onClick: () => navigate(link.plan(day === SHELF ? undefined : day)) } });
  }
  return ctl;
}
