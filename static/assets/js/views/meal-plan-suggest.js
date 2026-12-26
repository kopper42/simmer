// Suggestions for the free days of the meal plan (docs/MEAL_PLAN.md 14.6), with AI on.
//
// - suggestOffered(): may this visitor ask (the plan can be changed, `read`, the AI feature
//   `plan_suggest`, which needs the access group `ai`)?
// - attach(v, host): the suggestions of one plan page. The page asks it for the item of its More
//   menu, the dashed card of a free day, the shelf's suggestion cards, the line above the week (the
//   wait, a message) and the foot below the week (Discard, Keep all), and for the line above the
//   picker's search field.
//
// One dialog asks for all of it: "What are you after?", example chips that add words, "Use up" and
// two tick boxes. The server makes the suggestions in a background job of the caller's
// (POST /api/meal-plan/suggest, then GET /api/meal-plan/suggest/{job}?wait=N); the page can be used
// while it runs, and the wait shows like the other AI features show theirs, with Cancel. Nothing is
// planned until a suggestion is kept: Keep and Keep all are one call of POST /api/meal-plan/batch
// (adds, and moves of shelf entries), with one message and one Undo. Suggestions live in this tab
// only (sessionStorage, so a reload in the next minutes shows them again); leaving the page drops
// them.
//
// A choice "Suggest" (meals from my recipes; my recipes, and dishes I do not have yet; only dishes
// I do not have yet: `only_new_dishes`, no recipe of the collection is offered and the two tick
// boxes do not apply) is offered to a visitor who may make drafts
// (newDishesOffered(): the AI drafts feature, the groups `add` and `modify`) and sends
// `new_dishes: true` or `only_new_dishes: true`. The model may then name a dish of its own for a day: an idea with `dish`
// ({title, description}) and no `recipe`. Its card says "New dish · makes a draft" and has no
// picture; its keep button, "Make a draft", asks POST /api/recipes/draft with `source: "dish"` (the
// dish, the suggested servings and the wishes of the dialog) and hands the draft to the editor as
// "Make a variation" does (state.setPendingDraft), with `plan: {day, servings, title}`: the editor
// plans the meal once the draft is saved as a recipe (views/editor.js). Keep all plans the
// collection's recipes in its one batch and leaves the dish cards on the page.

import { el, setKids } from '../core/dom.js';
import { api } from '../core/api.js';
import * as state from '../core/state.js';
import { icon } from '../core/icons.js';
import { link, navigate } from '../core/router.js';
import { button, dialog, field, input, select, textarea, toast, errorBanner, banner, setBusy, announce } from '../core/ui.js';
import { pictureFrame } from '../core/pictures.js';
import { plural } from '../core/format.js';
import { waitingBox } from './picture-gen.js';
import { sendDraft, readAnswer } from './draft-queue.js';
import { ENTRIES, entryPath, canWrite, today, dayLong, dayName } from './meal-plan-common.js';

export const SUGGEST = '/api/meal-plan/suggest';
export const BATCH = '/api/meal-plan/batch';
/** How long one poll of a job waits on the server (s). */
const POLL_WAIT = 15;
/** At most this many free days are asked for at once (the server's MAX_SUGGEST_DAYS). */
const MAX_DAYS = 31;
/** How long suggestions are kept in the tab (a finished job is kept 10 minutes on the server). */
const KEEP_MS = 10 * 60 * 1000;
/** Out of reach this long, the page stops waiting. */
const GIVE_UP_MS = 60 * 1000;
const STORE = 'simmer-plan-suggest';

export const NOTHING = 'Nothing could be suggested. Try other words, or fewer wishes.';
const LOST = 'Connection lost. Still trying; the suggestions are being made on the server.';

/** The chips of the dialog: what each adds to the text. */
export const EXAMPLES = Object.freeze([
  { label: 'Quick on weekdays', text: 'Quick meals on weekdays.' },
  { label: 'One vegetarian', text: 'One vegetarian meal.' },
  { label: 'Guests on a day', text: 'Eight people on Saturday.' },
  { label: 'Nothing we had lately', text: 'Nothing we had lately.' },
]);

/** May this visitor ask for suggestions? */
export const suggestOffered = () => canWrite() && state.can('read') && state.aiOn('plan_suggest');

/** May this visitor ask for dishes that are not in the collection (each kept as a draft)? */
export const newDishesOffered = () => suggestOffered() && state.aiOn('drafts') && state.can('add') && state.can('modify');

/** What the dialog offers to suggest from (the value `also` is `new_dishes`, `only` is `only_new_dishes`). */
const DISH_CHOICES = [
  { value: 'none', label: 'Meals from my recipes' },
  { value: 'also', label: 'My recipes, and dishes I do not have yet' },
  { value: 'only', label: 'Only dishes I do not have yet' },
];

/** The kind line of a dish card. */
export const NEW_DISH = 'New dish · makes a draft';

/** Is this idea a dish that is not in the collection? */
export const isDish = (idea) => !!(idea && idea.dish && !idea.recipe);

/** What tells two ideas apart: the recipe, or the dish's title (compared loosely). */
const dishKey = (title) => String(title || '').toLowerCase().replace(/[^\p{L}\p{N}]+/gu, ' ').trim();
const ideaKey = (idea) => (isDish(idea) ? 'dish:' + dishKey(idea.title) : idea.recipe);

const jobPath = (id) => `${SUGGEST}/${encodeURIComponent(id)}`;
const forget = (id) => { api(jobPath(id), { method: 'DELETE' }).catch(() => {}); };

/** A pause that ends early on an abort. */
const pause = (ms, signal) => new Promise((resolve) => {
  const t = setTimeout(resolve, ms);
  if (signal) signal.addEventListener('abort', () => { clearTimeout(t); resolve(); }, { once: true });
});

/**
 * Follow a job until it ends; answers its last state (`done` or `failed`), or `{ state: 'lost' }`
 * when the server no longer knows it (a restart). Polls without an answer or with a 5xx are asked
 * again after a pause, `onLost(true)` after a few seconds of that; after GIVE_UP_MS it throws.
 * @param {string} id
 * @param {AbortSignal} signal
 * @param {{ onAnswer?: (st: object) => void, onLost?: (lost: boolean) => void, quick?: boolean }} opts
 */
export async function followJob(id, signal, opts = {}) {
  let since = null, fails = 0, quick = !!opts.quick;
  for (;;) {
    if (signal.aborted) throw Object.assign(new Error('cancelled'), { aborted: true });
    const asked = Date.now();
    let st;
    try {
      st = await api(jobPath(id) + (quick ? '' : '?wait=' + POLL_WAIT), { signal });
    } catch (e) {
      if (e.aborted || signal.aborted) throw Object.assign(new Error('cancelled'), { aborted: true });
      if (e.status === 404) return { state: 'lost' };
      if (e.status !== 0 && !(e.status >= 500)) throw e;
      const now = Date.now();
      if (since == null) since = now;
      if (now - since >= GIVE_UP_MS) throw e;
      if (now - since >= 3000 && opts.onLost) opts.onLost(true);
      await pause([1000, 2000, 4000, 8000][Math.min(fails, 3)], signal);
      fails += 1;
      continue;
    }
    if (since != null && opts.onLost) opts.onLost(false);
    since = null; fails = 0;
    if (opts.onAnswer) opts.onAnswer(st);
    if (st && st.state !== 'running') return st;
    // a "running" that came back early is not asked again at once
    if (!quick && Date.now() - asked < 1000) await pause(1000, signal);
    quick = false;
  }
}

/** "4 servings" (the suggestion's, else the recipe's own), or nothing. */
const servingsOf = (idea) => {
  const n = Number(idea.servings) > 0 ? Number(idea.servings) : Number(idea.base_servings) > 0 ? Number(idea.base_servings) : null;
  return n ? plural(+n.toFixed(2), 'serving') : null;
};

/** What an idea shares with the meals on screen: "Shares onion, carrot with Tacos.", or that it shares nothing. */
export function sharesText(idea, asked = true) {
  const list = Array.isArray(idea.shares) ? idea.shares : [];
  if (!list.length) return asked ? 'Shares no ingredient with the planned meals.' : null;
  const by = new Map();
  for (const s of list) {
    const t = s.title || 'a planned meal';
    if (!by.has(t)) by.set(t, []);
    if (!by.get(t).includes(s.ingredient)) by.get(t).push(s.ingredient);
  }
  return 'Shares ' + [...by].map(([t, ings]) => `${ings.join(', ')} with ${t}`).join('; ') + '.';
}

/** What an idea uses of "Use up": "Uses red cabbage, cream.", or nothing. */
export function usesText(idea) {
  const list = Array.isArray(idea.uses_up) ? idea.uses_up : [];
  return list.length ? `Uses ${list.join(', ')}.` : null;
}

/** The body of an idea's entry: the servings the suggestion names, else the recipe's own. */
const amountOf = (idea) => (Number(idea.servings) > 0 ? { servings: Number(idea.servings) } : {});

/** A job's error as an Error for errorBanner(). */
const jobError = (st) => {
  const e = (st && st.error) || {};
  return Object.assign(new Error(e.message || 'The suggestions could not be made.'), { status: typeof e.status === 'number' ? e.status : 502, code: e.code || null });
};

/**
 * The dialog: what the person is after, the chips, Use up, the tick boxes. `start(body)` sends the
 * request (it answers null after it showed the error in the dialog) and the dialog closes after it.
 * @param {{ lead: string, last?: object, start: (body: object, into: HTMLElement) => Promise<boolean> }} opts
 */
function askDialog(opts) {
  const last = opts.last || {};
  const note = textarea({ name: 'note', rows: '3', maxlength: '2000', class: 'plan-suggest-note',
    placeholder: 'Three quick dinners, one vegetarian. Eight people on Saturday.' }, last.note || '');
  const examples = el('div', { class: 'suggest-row plan-suggest-examples', role: 'group', 'aria-label': 'Examples' },
    el('span', { class: 'suggest-label' }, 'For example:'),
    EXAMPLES.map((x) => {
      const chip = el('button', { type: 'button', class: 'suggest-chip', title: x.text }, icon('plus'), el('span', {}, x.label));
      chip.addEventListener('click', () => {
        const now = note.value.trim();
        if (!now.includes(x.text)) note.value = now ? `${now} ${x.text}` : x.text;
        note.focus();
      });
      return chip;
    }));
  const useUp = input({ name: 'use_up', maxlength: '500', autocomplete: 'off', placeholder: 'half a red cabbage, cream', value: last.use_up || '' });
  const tick = (name, label, on) => {
    const box = el('input', { type: 'checkbox', name, checked: on });
    return { box, el: el('label', { class: 'check' }, box, el('span', {}, label)) };
  };
  const shared = tick('shared', "Prefer recipes that share ingredients with this week's meals", last.shared !== false);
  const recent = tick('skip_recent', 'Leave out what was planned in the last 4 weeks', last.skip_recent !== false);
  // what to suggest from: the collection unless the last request of this page chose otherwise
  const dishes = newDishesOffered()
    ? select({ name: 'dishes', class: 'plan-suggest-dishes' }, DISH_CHOICES, last.only_new_dishes === true ? 'only' : last.new_dishes === true ? 'also' : 'none')
    : null;
  const onlyNew = () => !!dishes && dishes.value === 'only';
  // the two tick boxes are about recipes of the collection: with only new dishes they do not apply
  const fit = () => { for (const t of [shared, recent]) { t.box.disabled = onlyNew(); t.el.classList.toggle('is-disabled', onlyNew()); } };
  if (dishes) { dishes.addEventListener('change', fit); fit(); }
  const msg = el('div', { class: 'plan-dialog-msg' });
  const go = button({ label: 'Suggest', variant: 'primary', type: 'submit' });
  const form = el('form', { class: 'stack plan-suggest-form', novalidate: true },
    el('p', { class: 'plan-suggest-lead' }, opts.lead),
    field({ label: 'What are you after? (optional)', control: note, hint: 'The number of meals, servings and wishes. Empty means any meals that fit.' }),
    examples,
    field({ label: 'Use up (optional)', control: useUp, hint: 'What you have at home. Recipes that use it come first.' }),
    dishes ? field({ label: 'Suggest', control: dishes, hint: 'Each new dish becomes a draft you check and save as a recipe.' }) : null,
    el('div', { class: 'stack-sm' }, shared.el, recent.el),
    msg);
  let sending = false;
  const ctl = dialog({
    title: 'Suggest meals', class: 'plan-dialog plan-suggest-dialog', body: form,
    actions: [button({ label: 'Cancel', onClick: () => ctl.close() }), go],
    initialFocus: note,
  });
  const submit = async (ev) => {
    if (ev) ev.preventDefault();
    if (sending) return;
    sending = true;
    setKids(msg);
    setBusy(go, true, 'Asking…');
    const ok = await opts.start({
      note: note.value.trim(), use_up: useUp.value.trim(), shared: shared.box.checked, skip_recent: recent.box.checked,
      ...(dishes && dishes.value === 'also' ? { new_dishes: true } : {}),
      ...(onlyNew() ? { only_new_dishes: true } : {}),
    }, msg);
    sending = false;
    if (!ctl.isOpen()) return;
    if (ok) ctl.close(true);
    else setBusy(go, false);
  };
  form.addEventListener('submit', submit);
  go.addEventListener('click', submit);
  return ctl;
}

/** The lead of the dialog for the free days asked for. */
function leadFor(days, shelf) {
  const after = ' Nothing is planned until you keep a suggestion.';
  if (!days.length) return (shelf ? 'An AI model picks meals from your recipes for the shelf. Every day shown is planned already.' : '') + after;
  const n = days.length === 1 ? `for ${dayLong(days[0])}` : `for the ${days.length} free days from ${dayLong(days[0])} to ${dayLong(days[days.length - 1])}`;
  return `An AI model picks meals from your recipes ${n}.${after}`;
}

/**
 * The suggestions of one plan page.
 * @param {object} v the page's state
 * @param {{ send: Function, live: (v: object) => boolean, render: (v: object) => void, settle: (v: object) => void,
 *   placeEntries: Function, placeOf: Function, shownDays: (v: object) => string[], openPicker: (v: object, day: string|null) => void,
 *   focusEntry: Function }} host
 */
export function attach(v, host) {
  /** @type {Map<string, object[]>} the ideas of each day, the first on the card */
  let days = new Map();
  /** @type {object[]} suggestions for the shelf, each its own card */
  let shelf = [];
  /** the request the suggestions came from (for "Ask for more ideas" and the dialog's values) */
  let asked = null;
  /** the job of the page: { id, ctl, box, more } */
  let job = null;
  /** recipes offered so far (sent as `exclude` by "Ask for more ideas"), and dishes (`dish:` keys, kept here only) */
  let offered = new Set();
  /** the line above the week: the wait, a message */
  const bar = el('div', { class: 'plan-suggest-bar' });

  const filled = (day) => host.placeEntries(v, day).length > 0;
  /** The days whose card is shown: free and not past. */
  const shownIdeas = () => [...days].filter(([d, list]) => list.length && !filled(d) && d >= today());
  const count = () => shownIdeas().length + shelf.length;

  function persist() {
    try {
      if (job) sessionStorage.setItem(STORE, JSON.stringify({ job: job.id, more: job.more || null, asked, at: Date.now() }));
      else if (count()) sessionStorage.setItem(STORE, JSON.stringify({ days: [...days], shelf, asked, offered: [...offered], until: Date.now() + KEEP_MS }));
      else sessionStorage.removeItem(STORE);
    } catch { /* a full or blocked storage: the suggestions stay in the page only */ }
  }

  function message(kind, text) {
    if (!text) { setKids(bar); return; }
    setKids(bar, banner({ kind, message: text, onDismiss: () => {} }));
  }

  /** The free days to ask for: free, not past, among the days shown; at most MAX_DAYS. */
  const freeDays = () => host.shownDays(v).filter((d) => d >= today() && !filled(d)).slice(0, MAX_DAYS);
  const range = () => { const s = host.shownDays(v); return { from: s[0], to: s[s.length - 1] }; };

  /** Send the request; answers the job's start or throws. */
  const startJob = (body) => api(SUGGEST, { method: 'POST', body });

  function cancelJob() {
    if (!job) return;
    job.ctl.abort();
    if (job.box) job.box.stop();
    forget(job.id);
    job = null;
    setKids(bar);
    persist();
  }

  /** Follow the page's job, with the wait above the week. */
  async function followPage(id, more, { quick = false, elapsed = null } = {}) {
    const ctl = new AbortController();
    const box = waitingBox({
      text: more ? `Finding more ideas for ${dayLong(more)}.` : 'Finding meals in your recipes.', task: 'plan_suggest',
      cancelLabel: 'Cancel the suggestions', class: 'plan-suggest-wait', onCancel: () => { cancelJob(); announce('Suggestions cancelled.'); },
    });
    const bar_ = box.el.querySelector('.gen-bar');
    if (bar_) bar_.setAttribute('aria-label', 'Finding meals');
    const lostLine = box.el.querySelector('.gen-lost');
    if (lostLine) lostLine.textContent = LOST;
    if (elapsed != null) box.setElapsed(elapsed);
    job = { id, ctl, box, more };
    persist();
    setKids(bar, box.el);
    let st;
    try {
      st = await followJob(id, ctl.signal, { quick, onLost: box.setLost, onAnswer: (s) => box.setElapsed(s.elapsed_secs) });
    } catch (e) {
      if (e.aborted || !host.live(v) || !job || job.id !== id) return;
      box.stop(); job = null; persist();
      setKids(bar, errorBanner(e));
      return;
    }
    box.stop();
    if (!host.live(v) || !job || job.id !== id) return;
    job = null;
    if (st.state === 'failed') { persist(); setKids(bar, errorBanner(jobError(st))); return; }
    if (st.state === 'lost') { persist(); message('info', NOTHING); return; }
    forget(id);
    take(st, more);
  }

  /** The answer of a finished job onto the page. */
  function take(st, more) {
    const got = new Map((st.days || []).filter((x) => x && x.day && Array.isArray(x.ideas)).map((x) => [x.day, x.ideas]));
    let n = 0;
    if (more) {
      const list = (got.get(more) || []).filter((i) => !offered.has(ideaKey(i)));
      if (list.length) { days.set(more, list); n = 1; }
    } else {
      days = new Map([...got].filter(([, list]) => list.length));
      shelf = Array.isArray(st.shelf) ? st.shelf.slice() : [];
      n = days.size + shelf.length;
    }
    for (const list of days.values()) for (const i of list) offered.add(ideaKey(i));
    for (const i of shelf) offered.add(ideaKey(i));
    persist();
    host.render(v);
    if (!n) {
      message('info', st.message || NOTHING);
      announce(st.message || NOTHING);
    } else {
      setKids(bar);
      announce(more ? `More ideas for ${dayLong(more)} are shown.` : `${plural(count(), 'suggestion')} shown. They are not part of the plan until you keep them.`);
      const first = v.page.querySelector('.plan-card.is-suggestion .plan-suggest-keep');
      if (first && !more) first.focus({ preventScroll: false });
    }
  }

  /** The dishes offered so far, for a request that asks for dishes again (`exclude_dishes`, at most 100). */
  const moreDishes = (wish) => {
    const list = [...offered].filter((k) => k.startsWith('dish:')).map((k) => k.slice(5)).filter(Boolean).slice(-100);
    return (wish.new_dishes || wish.only_new_dishes) && list.length ? { exclude_dishes: list } : {};
  };

  /** The dialog for the free days shown (`more`: only that day, leaving out what was offered). */
  function ask({ more = null } = {}) {
    if (job) { announce('Suggestions are being made already.'); const c = bar.querySelector('.gen-cancel'); if (c) c.focus(); return; }
    const free = more ? [more] : freeDays();
    const toShelf = !more && !free.length;
    askDialog({
      lead: more ? `More ideas for ${dayLong(more)}, without the ones offered so far. Nothing is planned until you keep a suggestion.` : leadFor(free, toShelf),
      last: asked,
      start: async (wish, into) => {
        const body = { ...range(), days: free, shelf: toShelf, ...wish, ...(more ? { exclude: [...offered].filter((k) => !k.startsWith('dish:')), ...moreDishes(wish) } : {}) };
        let r;
        try { r = await startJob(body); } catch (e) { setKids(into, errorBanner(e)); return false; }
        asked = wish;
        if (!more) { days = new Map(); shelf = []; offered = new Set(); host.render(v); }
        followPage(r.job, more);
        return true;
      },
    });
  }

  /**
   * Keep these suggestions: one batch, one message, one Undo. A dish is a draft, one at a time (its
   * card's "Make a draft"): Keep all leaves it on the page and the message says so.
   */
  async function keep(all) {
    if (!all.length) return;
    const picks = all.filter((p) => !isDish(p.idea));
    const left = all.length - picks.length;
    const leftText = left ? ` ${left === 1 ? 'The new dish stays' : `The ${left} new dishes stay`} on the page: make ${left === 1 ? 'its draft' : 'their drafts'} one at a time with “Make a draft”.` : '';
    if (!picks.length) {
      const text = `Nothing was planned.${leftText}`;
      toast(text, { kind: 'info' });
      announce(text);
      return;
    }
    const add = [], update = [], back = [];
    for (const p of picks) {
      if (p.idea.shelf_entry) {
        const e = v.shelf.find((x) => x.id === p.idea.shelf_entry);
        back.push({ id: p.idea.shelf_entry, ...(e ? host.placeOf(v, e) : { day: null }) });
        update.push({ id: p.idea.shelf_entry, day: p.day });
      } else {
        add.push({ day: p.day, recipe: p.idea.recipe, ...amountOf(p.idea) });
      }
    }
    const before = { days: new Map(days), shelf: shelf.slice() };
    const r = await host.send(v, BATCH, 'POST', { add, update });
    if (!r || !host.live(v)) return;
    for (const p of picks) { if (p.day == null) shelf = shelf.filter((x) => x !== p.idea); else days.delete(p.day); }
    persist();
    host.render(v);
    const added = (r.added || []).map((x) => x.id);
    const text = (picks.length === 1
      ? `${picks[0].idea.title} planned ${picks[0].day == null ? 'on the shelf' : `for ${dayLong(picks[0].day)}`}.`
      : `${plural(picks.length, 'meal')} planned.`) + leftText;
    if (v.undo) v.undo.dismiss();
    v.undo = toast(text, { action: { label: 'Undo', onClick: () => undoKeep(added, back, before) } });
    announce(text);
    if (picks.length === 1 && picks[0].day != null && !left) {
      const id = (r.added && r.added[0] && r.added[0].id) || picks[0].idea.shelf_entry;
      host.focusEntry(v, id, picks[0].day);
    } else {
      (v.page.querySelector('.plan-card.is-suggestion .plan-suggest-keep') || v.page.querySelector('h1')).focus();
    }
  }

  /**
   * "Make a draft" of a dish suggestion: POST /api/recipes/draft with `source: "dish"` while a
   * dialog shows the wait (Cancel aborts it), then the editor opens with the draft and the plan's
   * target ({day, servings, title}), which it plans when the recipe is saved. Nothing is planned
   * here, and the suggestions are dropped as the page is left.
   */
  function makeDraft(idea, day) {
    const where = day == null ? 'the shelf' : dayLong(day);
    const servings = Number(idea.servings) > 0 ? Math.round(Number(idea.servings)) : null;
    const wishes = asked && typeof asked.note === 'string' && asked.note.trim() ? asked.note.trim() : null;
    const dish = { title: idea.dish.title || idea.title, ...(idea.dish.description ? { description: idea.dish.description } : {}),
      ...(servings ? { servings } : {}), ...(wishes ? { wishes } : {}) };
    const controller = new AbortController();
    const status = el('div', { class: 'plan-dish-status' });
    const msg = el('div', { class: 'plan-dialog-msg' });
    let box = null;
    const ctl = dialog({
      title: 'Make a draft', class: 'plan-dialog plan-dish-dialog',
      body: el('div', { class: 'stack' },
        el('p', {}, `An AI model writes a recipe for ${dish.title}. The editor opens with it. When you save it as a recipe, the meal is planned ${day == null ? 'on the shelf' : `for ${where}`}${servings ? ` for ${plural(servings, 'serving')}` : ''}.`),
        el('p', { class: 'ask-note small' }, icon('info'), el('span', {}, 'AI answer, check it. The model can be wrong about amounts, times and safety.')),
        status, msg),
      actions: [button({ label: 'Close', onClick: () => ctl.close() })],
      onClose: () => { controller.abort(); if (box) box.stop(); host.settle(v); },
    });
    box = waitingBox({ text: `Writing a recipe for ${dish.title}.`, task: 'draft_text', cancelLabel: 'Cancel the draft', class: 'plan-dish-wait',
      onCancel: () => { ctl.close(); announce('The draft was cancelled; nothing is planned.'); } });
    const b = box.el.querySelector('.gen-bar');
    if (b) b.setAttribute('aria-label', 'Writing the recipe');
    setKids(status, box.el);
    box.cancel.focus();
    (async () => {
      let res;
      try { res = await sendDraft({ source: 'dish', dish }, { signal: controller.signal }); } catch (e) {
        if (e.aborted || controller.signal.aborted || !ctl.isOpen()) return;
        box.stop(); setKids(status); setKids(msg, errorBanner(e));
        return;
      }
      if (!ctl.isOpen()) return;
      box.stop();
      let answer;
      try { answer = readAnswer(res); } catch (e) { setKids(status); setKids(msg, errorBanner(e)); return; }
      if (answer.kind !== 'draft') { setKids(status); setKids(msg, errorBanner(new Error('The server sent a list of recipes instead of a draft.'))); return; }
      state.setPendingDraft({ draft: answer.draft, method: answer.method, model: answer.model, warnings: answer.warnings,
        sourceLabel: `“${dish.title}”`, dish: true, plan: { day, servings, title: dish.title } });
      ctl.close();
      navigate(link.add('type'));
    })();
  }

  async function undoKeep(added, back, before) {
    v.undo = null;
    const r = await host.send(v, BATCH, 'POST', { remove: added, update: back });
    if (!r || !host.live(v)) return;
    days = before.days; shelf = before.shelf;
    persist();
    host.render(v);
    announce('The suggestions are back; nothing of them is planned.');
  }

  function discard() {
    days = new Map(); shelf = []; offered = new Set();
    persist();
    host.render(v);
    announce('Suggestions discarded.');
    v.page.querySelector('h1').focus();
  }

  /** The list behind Other: this day's ideas, then the cards of the other days. */
  function other(day) {
    const mine = days.get(day) || [];
    const elsewhere = shownIdeas().filter(([d]) => d !== day).map(([d, list]) => ({ idea: list[0], from: d }));
    const choose = (idea, from) => {
      if (from) {
        const rest = (days.get(from) || []).slice(1);
        if (rest.length) days.set(from, rest); else days.delete(from);
      }
      days.set(day, [idea, ...mine.filter((x) => ideaKey(x) !== ideaKey(idea))]);
      persist();
      ctl.close();
      host.render(v);
      announce(`${idea.title} is suggested for ${dayLong(day)}.`);
      const c = v.page.querySelector(`[data-suggest-day="${CSS.escape(day)}"] .plan-suggest-keep`);
      if (c) c.focus();
    };
    const item = (idea, extra, current, from = null) => {
      const b = el('button', { type: 'button', class: ['plan-pick-item', current && 'is-current', isDish(idea) && 'is-dish'], 'aria-current': current ? 'true' : null },
        pictureFrame(isDish(idea) ? null : idea.image, { thumb: true, ratio: '1 / 1', alt: '', title: idea.title, class: 'plan-pick-pic' }),
        el('span', { class: 'plan-pick-text' },
          el('span', { class: 'plan-pick-title' }, idea.title),
          el('span', { class: 'plan-pick-meta muted small' }, [extra, isDish(idea) ? NEW_DISH : null, idea.reason, usesText(idea)].filter(Boolean).join(' · '))));
      b.addEventListener('click', () => (current ? ctl.close() : choose(idea, from)));
      return el('li', {}, b);
    };
    const groups = [
      el('section', { class: 'plan-pick-group' }, el('h3', { class: 'plan-pick-head eyebrow' }, `Ideas for ${dayLong(day)}`),
        el('ul', { class: 'plan-pick-list' }, mine.map((idea, i) => item(idea, i === 0 ? 'On the card' : null, i === 0)))),
      elsewhere.length ? el('section', { class: 'plan-pick-group' }, el('h3', { class: 'plan-pick-head eyebrow' }, 'Suggested for other days'),
        el('ul', { class: 'plan-pick-list' }, elsewhere.map((x) => item(x.idea, `Suggested for ${dayLong(x.from)}`, false, x.from)))) : null,
    ];
    const ctl = dialog({
      title: `Other ideas for ${dayLong(day)}`, class: 'plan-dialog plan-suggest-other',
      body: el('div', { class: 'stack' }, groups),
      actions: [
        button({ label: 'Ask for more ideas', variant: 'quiet', class: 'link-btn plan-suggest-more', onClick: () => { ctl.close(); ask({ more: day }); } }),
        button({ label: 'Choose from all recipes…', variant: 'quiet', class: 'link-btn plan-suggest-all', onClick: () => { ctl.close(); host.openPicker(v, day); } }),
        el('span', { class: 'grow' }),
        button({ label: 'Close', onClick: () => ctl.close() }),
      ],
      onClose: () => host.settle(v),
    });
  }

  /** A dashed card. `day` null: a suggestion for the shelf. */
  function card(idea, day) {
    const where = day == null ? 'the shelf' : dayLong(day);
    const meta = [servingsOf(idea)].filter(Boolean).join(' · ');
    const dish = isDish(idea);
    // a dish has no shared ingredients or "Use up" the server could work out: none are claimed
    const why = dish ? [idea.reason, idea.dish.description].filter(Boolean) : [idea.reason, usesText(idea), sharesText(idea, !asked || asked.shared !== false)].filter(Boolean);
    const body = el('span', { class: 'plan-card-body' },
      el('span', { class: 'plan-card-kind' }, dish ? NEW_DISH : 'Suggestion'),
      el('span', { class: 'plan-card-title' }, idea.title),
      meta ? el('span', { class: 'plan-card-meta' }, meta) : null);
    // a dish is no recipe of the collection: no link, no picture
    const head = dish
      ? el('div', { class: 'plan-card-link plan-card-dish' }, body)
      : el('a', { class: 'plan-card-link', href: link.recipe(idea.recipe), 'aria-label': `Suggestion: ${idea.title}${meta ? `, ${meta}` : ''}` },
        pictureFrame(idea.image, { thumb: true, ratio: '4 / 3', alt: '', title: idea.title, class: 'plan-card-pic' }),
        body);
    const li = el('li', { class: ['plan-card', 'is-suggestion', day == null && 'is-shelf', dish && 'is-dish'], dataset: day == null ? { suggestShelf: idea.recipe || ideaKey(idea) } : { suggestDay: day } },
      head,
      why.length ? el('p', { class: 'plan-suggest-why small muted' }, why.join(' ')) : null,
      el('div', { class: 'plan-suggest-acts' },
        dish
          ? button({ label: 'Make a draft', icon: 'edit', size: 'sm', class: 'plan-suggest-keep plan-suggest-draft', attrs: { 'aria-label': `Make a draft of the new dish ${idea.title} for ${where}` },
            onClick: () => makeDraft(idea, day) })
          : button({ label: 'Keep', icon: 'check', size: 'sm', class: 'plan-suggest-keep', attrs: { 'aria-label': `Keep ${idea.title} for ${where}` },
            onClick: () => keep([{ idea, day }]) }),
        day == null
          ? button({ label: 'Discard', size: 'sm', variant: 'quiet', class: 'plan-suggest-drop', attrs: { 'aria-label': `Discard the suggestion ${idea.title}` },
            onClick: () => { shelf = shelf.filter((x) => x !== idea); persist(); host.render(v); announce('Suggestion discarded.'); v.page.querySelector('h1').focus(); } })
          : button({ label: 'Other', size: 'sm', variant: 'quiet', class: 'plan-suggest-other-btn', attrs: { 'aria-label': `Other ideas for ${where}` }, onClick: () => other(day) })));
    return li;
  }

  /** The line above the picker's search field, and its own list of suggestions. */
  function pickerTop(day, p) {
    if (!suggestOffered()) return null;
    const where = day == null ? 'the shelf' : dayLong(day);
    const top = el('div', { class: 'plan-pick-suggest' });
    let pjob = null;
    const line = () => setKids(top, button({ label: `Suggest something for ${day == null ? 'the shelf' : dayLong(day)}`, icon: 'list', variant: 'quiet',
      class: 'link-btn plan-pick-suggest-line', onClick: () => open() }));
    const stopJob = () => { if (pjob) { pjob.ctl.abort(); pjob.box.stop(); forget(pjob.id); pjob = null; } };
    function open() {
      if (job) { announce('Suggestions are being made already.'); return; }
      askDialog({
        lead: `An AI model picks meals from your recipes for ${where}. Nothing is planned until you choose one.`,
        last: asked,
        start: async (wish, into) => {
          const body = { ...range(), days: day == null ? [] : [day], shelf: day == null, ...wish };
          let r;
          try { r = await startJob(body); } catch (e) { setKids(into, errorBanner(e)); return false; }
          follow(r.job);
          return true;
        },
      });
    }
    async function follow(id) {
      const ctl = new AbortController();
      const box = waitingBox({ text: `Finding meals for ${where}.`, task: 'plan_suggest', cancelLabel: 'Cancel the suggestions', class: 'plan-suggest-wait',
        onCancel: () => { stopJob(); line(); announce('Suggestions cancelled.'); top.querySelector('button')?.focus(); } });
      const b = box.el.querySelector('.gen-bar');
      if (b) b.setAttribute('aria-label', 'Finding meals');
      const lostLine = box.el.querySelector('.gen-lost');
      if (lostLine) lostLine.textContent = LOST;
      pjob = { id, ctl, box };
      setKids(top, box.el);
      const dlg = top.closest('dialog');
      if (dlg) dlg.addEventListener('close', stopJob, { once: true });
      let st;
      try {
        st = await followJob(id, ctl.signal, { onLost: box.setLost, onAnswer: (s) => box.setElapsed(s.elapsed_secs) });
      } catch (e) {
        if (e.aborted || !pjob || pjob.id !== id) return;
        box.stop(); pjob = null;
        setKids(top, errorBanner(e));
        return;
      }
      box.stop();
      if (!pjob || pjob.id !== id) return;
      pjob = null;
      if (dlg) dlg.removeEventListener('close', stopJob);
      if (st.state === 'failed') { setKids(top, errorBanner(jobError(st))); return; }
      forget(id);
      const list = st.state === 'done'
        ? (day == null ? st.shelf || [] : ((st.days || []).find((x) => x.day === day) || {}).ideas || [])
        : [];
      if (!list.length) { setKids(top, el('p', { class: 'muted plan-pick-none' }, (st.state === 'done' && st.message) || NOTHING)); announce(NOTHING); return; }
      const rows = list.map((idea) => {
        const dish = isDish(idea);
        const b2 = el('button', { type: 'button', class: ['plan-pick-item', dish && 'is-dish'],
          'aria-label': [idea.title, dish ? 'new dish, makes a draft' : null, servingsOf(idea), idea.reason].filter(Boolean).join(', ') },
        pictureFrame(dish ? null : idea.image, { thumb: true, ratio: '1 / 1', alt: '', title: idea.title, class: 'plan-pick-pic' }),
        el('span', { class: 'plan-pick-text' },
          el('span', { class: 'plan-pick-title' }, idea.title),
          el('span', { class: 'plan-pick-meta muted small' }, [dish ? NEW_DISH : null, servingsOf(idea), idea.reason, usesText(idea)].filter(Boolean).join(' · '))));
        // a dish is a draft: the picker closes and the draft is made
        b2.addEventListener('click', () => (dish ? (p.close(), makeDraft(idea, day)) : place(idea, b2)));
        return el('li', {}, b2);
      });
      setKids(top, el('section', { class: 'plan-pick-group plan-pick-suggested' },
        el('h3', { class: 'plan-pick-head eyebrow' }, `Suggested for ${day == null ? 'the shelf' : dayName(day)}`),
        el('ul', { class: 'plan-pick-list' }, rows)));
      announce(`${plural(list.length, 'suggestion')} for ${where} shown above the search.`);
      const first = top.querySelector('.plan-pick-item');
      if (first) first.focus();
    }
    let placing = false;
    async function place(idea, btn) {
      if (placing) return;
      placing = true;
      setBusy(btn, true, 'Adding…');
      const r = idea.shelf_entry
        ? await host.send(v, entryPath(idea.shelf_entry), 'PATCH', { day }, { into: p.msg })
        : await host.send(v, ENTRIES, 'POST', { day, recipe: idea.recipe, ...amountOf(idea) }, { into: p.msg });
      placing = false;
      if (r && r.entry) { announce(`${idea.title} added ${day == null ? 'to the shelf' : `to ${dayLong(day)}`}.`); p.close(r.entry); } else if (btn.isConnected) setBusy(btn, false);
    }
    line();
    return top;
  }

  /** A reload of the page: the suggestions of this tab, or the job it was waiting for. */
  function resume() {
    let s = null;
    try { s = JSON.parse(sessionStorage.getItem(STORE) || 'null'); } catch { s = null; }
    if (!s || !suggestOffered()) return;
    asked = s.asked || null;
    if (s.job) { followPage(s.job, s.more || null, { quick: true }); return; }
    if (!(s.until > Date.now())) { sessionStorage.removeItem(STORE); return; }
    days = new Map((s.days || []).filter((x) => Array.isArray(x) && Array.isArray(x[1])));
    shelf = Array.isArray(s.shelf) ? s.shelf : [];
    offered = new Set(s.offered || []);
    host.render(v);
  }

  return {
    /** The item of the page's More menu, or null. */
    menuItem: () => (suggestOffered() ? { label: 'Suggest meals for free days…', icon: 'list', onSelect: () => ask() } : null),
    /** The dashed card of a day, or null (no suggestion, or the day is filled). */
    dayCard: (day) => {
      const list = days.get(day);
      return canWrite() && list && list.length && !filled(day) && day >= today() ? card(list[0], day) : null;
    },
    /** The suggestion cards of the shelf. */
    shelfCards: () => (canWrite() ? shelf.map((idea) => card(idea, null)) : []),
    /** The line above the week (the wait, a message): always the same element. */
    bar: () => bar,
    /** Below the week: how many, Discard and Keep all; null without suggestions. */
    foot: () => {
      const n = count();
      if (!n || !canWrite()) return null;
      const picks = () => [...shownIdeas().map(([d, list]) => ({ idea: list[0], day: d })), ...shelf.map((idea) => ({ idea, day: null }))];
      return el('div', { class: 'plan-suggest-foot', role: 'group', 'aria-label': 'Suggestions' },
        el('p', { class: 'plan-suggest-count' }, `${plural(n, 'suggestion')}. They are not part of the plan until you keep them.`),
        el('div', { class: 'btn-row' },
          button({ label: 'Discard', class: 'plan-suggest-discard', onClick: discard }),
          button({ label: 'Keep all', icon: 'check', variant: 'primary', class: 'plan-suggest-keep-all', onClick: () => keep(picks()) })));
    },
    pickerTop,
    resume,
    /** The page is left: a running job is cancelled, the suggestions are dropped. */
    stop: () => {
      if (job) { job.ctl.abort(); job.box.stop(); forget(job.id); job = null; }
      try { sessionStorage.removeItem(STORE); } catch { /* nothing kept */ }
    },
  };
}
