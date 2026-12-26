'use strict';
// The meal plan in the stub API: the routes of docs/MEAL_PLAN.md sections 4 and 14.9, written by
// hand from those sections (the server's routes are built at the same time; nothing here was
// recorded). The gate of stub-server.cjs asks for `meal_plan_read` on reads and `meal_plan_write`
// on writes, so a visitor without the group gets the usual 401/403 before this file is reached;
// here every route answers 403 `feature_off` (with `feature: "meal_plan"`) while
// `opts.mealPlan.enabled` is not true.
//
// An entry as the stub answers it: the fields of src/service/meal_plan.rs EntryView (the plan left
// the names of the answer open; these follow the server's routes, built at the same time):
//   { id, day (null: on the shelf), position, kind: 'recipe' | 'leftover' | 'note',
//     recipe (the recipe's id; leftovers: their meal's recipe; null for a note),
//     title (the recipe's current title while it exists, else the one kept; '' for a note),
//     recipe_deleted (the collection no longer has that recipe), image (its main picture or null),
//     servings, base_servings, factor (a recipe entry; null otherwise), leftover_of,
//     leftover_of_day (the meal's day, also outside the range; null when the meal is gone),
//     note ('' but for a note), done_at (the tick: when it was set, or null), revision, added_by,
//     added_at, updated_at }
//
// - GET /api/meal-plan?from=&to= → { from, to, change, entries, shelf } (at most 92 days; 400
//   otherwise): `entries` by day and position, `shelf` the entries without a day by position.
// - GET /api/meal-plan/changes?since=N → { change, changed }.
// - GET /api/meal-plan/recent?limit=N → { recipes: [{ recipe, title, image, day }] }:
//   recipes of recipe entries on a day that still exist, each once, the latest day first (the
//   shelf is not counted).
// - POST /api/meal-plan/entries: { day, recipe, servings | factor }, { day, leftover_of } or
//   { day, note } → 201 { entry, change }. `day: null` puts a recipe on the shelf. A new entry goes
//   at the end of its day or of the shelf.
// - PATCH /api/meal-plan/entries/{id}: any of { day, before | after, servings, factor, note, done,
//   restore_leftovers, expected_revision } → { entry, change, removed_leftovers }. `day` has three
//   states: not sent (the day stays), null (the shelf; only a recipe), a date. `before`/`after`
//   name a neighbour on that day or on the shelf; neither (with `day` given) puts it at the end. A
//   recipe that goes to the shelf loses its tick and its leftovers are marked removed:
//   `removed_leftovers` lists their ids (always present, [] when none). `restore_leftovers: [ids]`
//   brings such leftovers back in the same write (Undo of "To the shelf"), refused as a whole when
//   the meal has no day afterwards or one of them is not its removed leftovers. `done: true|false`
//   sets or clears the tick (`done_at`); only a recipe or leftovers with a day can be ticked; with
//   `done: true` the answer also has `on_lists` (stub-shopping.cjs shopOnLists). A
//   stale `expected_revision`, or a neighbour that is gone or elsewhere, is 409 `conflict` (`{ id,
//   revision }`, or `{ reason: 'neighbour_moved', day, entries }`).
// - DELETE /api/meal-plan/entries/{id} → { removed: id, change } (kept, marked removed);
//   POST /api/meal-plan/entries/{id}/restore → { entry, change }.
// - POST /api/meal-plan/shift (docs/MEAL_PLAN.md 14.4 and 14.9): exactly one of { from } (a day),
//   { entry } (an id) and { undo } (the `undo` list of an earlier answer), with `reach:
//   'free_day' | 'all'` for the first two. Answers as src/service/meal_plan/shift.rs does:
//   { change, moved: [{ id, day, from_day, revision }], stayed: [{ id, day, title, why:
//   'leftovers' }], up_to, free_day, undo: [{ id, day, position, revision }] }: `moved` gives the
//   new day and the old one, `up_to` the latest day a meal moved to, `free_day` the day it stopped
//   at (with reach 'free_day', else null), `undo` each moved entry's day and position before the
//   shift and its revision after it. Without `reach`, a shift that would carry meals past a free
//   day writes nothing and answers 409 `choice_needed` with `reason: 'free_day'`, `free_day`,
//   `before` (the meals before it) and `after` (the meals after it). A day over 40 entries afterwards (`day_full`) or a meal on 9999-12-31 (`last_day`) is 400
//   `bad_request` and writes nothing. `{ undo }` puts every entry back in one step, or answers 409
//   `conflict` and changes nothing when one of them no longer has the revision the shift left;
//   it answers { change, restored: [ids] }.
// - Leftovers (400 `bad_request` with `reason` not_a_meal | before_meal | after_leftovers, and the
//   other entry's `day` and `entry`): leftovers of something that is not a recipe entry on a day,
//   leftovers before their meal (POST, and PATCH of the leftovers), a meal moved after its earliest
//   leftovers (PATCH of the meal).
// - Limits: 40 entries on a day and 40 on the shelf (400 `bad_request`, `reason: "day_full"` or
//   `"shelf_full"`).
// - POST /api/meal-plan/batch {add, update, remove} (14.9, the route of meal_plan_set): the rows
//   as POST, PATCH and DELETE take them, in that order, all or nothing (the first refusal is the
//   answer and nothing is kept) → { change, added: [entry + ref], updated: [entry], removed: [ids],
//   removed_leftovers }; at most 100 rows.
// - The suggestions of 14.6 (/api/meal-plan/suggest…) are in stub-plan-suggest.cjs.
// - Every write raises `change`; `Idempotency-Key` replays the first answer (422 for a key used
//   with another request).
//
// - The calendar feed (14.7; src/service/meal_plan/feed.rs, src/routes/meal_plan_feed.rs):
//   GET /api/meal-plan/feed → { enabled, token } (`meal_plan_read`; the token is made on the first
//   read with the feed on, null while it is off); POST /api/meal-plan/feed/replace → { enabled,
//   token } (the administrator role), a new token; GET /api/meal-plan/feed/<token>.ics (no group):
//   404 `not_found` for a wrong token, the feed off or the plan off (never feature_off), else a
//   small iCalendar file of the entries with a day from `feed_past_days` + 1 days back (one
//   SUMMARY per entry; the stub writes no folding, links or ETag). `stub.planState().feedToken`
//   is the token.
//
// Seeding (tests): `opts.mealPlanSeed` or `stub.seedPlan({ entries })`. An entry gives `day` (null
// for the shelf), and `recipe` (an id, slug or path of a stub recipe; or `recipe_id` and
// `recipe_title` of a recipe that is not there, a deleted one), `leftover_of` (the id of another
// seeded entry) or `note`, and may give `id`, `servings`, `factor`, `position`, `done` (true: ticked).
// `stub.planState()` is the state; `stub.planEdit(fn)` changes it behind the page's back
// (fn(state, helpers)) and counts a change, as a second person would; `helpers.add(seedEntry)`
// adds one.

const SUGGEST = require('./stub-plan-suggest.cjs');

const err = (status, code, message, extra = {}) => ({ status, body: { error: { code, message, ...extra } } });
const clone = (x) => JSON.parse(JSON.stringify(x));
const DAY_RE = /^\d{4}-\d{2}-\d{2}$/;
const MAX_DAYS = 92;
const MAX_DAY_ENTRIES = 40;
const MAX_SHELF_ENTRIES = 40;
const LAST_DAY = '9999-12-31';

function validDay(s) {
  if (typeof s !== 'string' || !DAY_RE.test(s)) return false;
  const d = new Date(s + 'T00:00:00Z');
  return !Number.isNaN(d.getTime()) && d.toISOString().slice(0, 10) === s;
}
const daysBetween = (a, b) => Math.round((Date.parse(b + 'T00:00:00Z') - Date.parse(a + 'T00:00:00Z')) / 86400000);
const nextDay = (s) => new Date(Date.parse(s + 'T00:00:00Z') + 86400000).toISOString().slice(0, 10);

function state(stub) {
  if (!stub.plan) {
    stub.plan = { n: 0, change: 200, entries: new Map(), idem: new Map(), at: 0 };
    if (stub.opts.mealPlanSeed) seed(stub, stub.opts.mealPlanSeed);
  }
  return stub.plan;
}

const stamp = (s) => new Date(Date.UTC(2026, 11, 1) + (++s.at) * 1000).toISOString();

function makeEntry(stub, s, p) {
  const id = p.id || `e${++s.n}`;
  const d = p.recipe ? stub.resolve(p.recipe) : null;
  const meal = p.leftover_of ? s.entries.get(p.leftover_of) : null;
  const kind = p.kind || (p.note != null ? 'note' : p.leftover_of ? 'leftover' : 'recipe');
  const base = d && Number(d.servings) > 0 ? Number(d.servings) : null;
  const at = stamp(s);
  const day = p.day === undefined ? null : p.day;
  const e = {
    id, day, position: p.position != null ? p.position : nextPosition(s, day), kind,
    recipe_id: kind === 'note' ? '' : (d ? d.id : meal ? meal.recipe_id : p.recipe_id || ''),
    recipe_title: kind === 'note' ? '' : (d ? d.title : meal ? meal.recipe_title : p.recipe_title || ''),
    servings: null, base_servings: null, factor: 1,
    leftover_of: kind === 'leftover' ? (p.leftover_of || null) : null,
    note: kind === 'note' ? String(p.note) : '',
    done_at: p.done ? at : null,
    added_by: p.added_by || 'alice', added_at: at, updated_at: at, revision: p.revision || 1, removed_at: null,
  };
  if (kind === 'recipe') {
    e.base_servings = p.base_servings != null ? p.base_servings : base;
    if (p.factor != null) { e.factor = Number(p.factor); e.servings = e.base_servings ? +(e.base_servings * e.factor).toFixed(2) : null; }
    else if (p.servings != null && e.base_servings) { e.servings = Number(p.servings); e.factor = +(e.servings / e.base_servings).toFixed(4); }
    else if (e.base_servings) e.servings = e.base_servings;
  }
  return e;
}

function seed(stub, data) {
  const s = state(stub);
  for (const p of data.entries || []) { const e = makeEntry(stub, s, p); s.entries.set(e.id, e); }
}

const live = (s) => [...s.entries.values()].filter((e) => !e.removed_at);
const byPlace = (a, b) => a.position - b.position || a.added_at.localeCompare(b.added_at) || a.id.localeCompare(b.id);
const order = (a, b) => (a.day < b.day ? -1 : a.day > b.day ? 1 : 0) || byPlace(a, b);
/** The live entries of a day, or of the shelf (day null), in their order. */
const ofDay = (s, day, except) => live(s).filter((e) => e.day === day && e.id !== except).sort(byPlace);
function nextPosition(s, day) {
  const same = live(s).filter((e) => e.day === day);
  return same.length ? Math.max(...same.map((e) => e.position)) + 1 : 1;
}

function out(stub, s, e) {
  const d = e.kind !== 'note' && e.recipe_id ? stub.resolve(e.recipe_id) : null;
  const exists = !!d && !stub.hidden.has(d.id);
  const meal = e.leftover_of ? s.entries.get(e.leftover_of) : null;
  return {
    id: e.id, day: e.day, position: e.position, kind: e.kind,
    recipe: e.kind === 'note' ? null : e.recipe_id || null,
    title: e.kind === 'note' ? '' : exists ? d.title : e.recipe_title,
    recipe_deleted: e.kind !== 'note' && !exists,
    image: exists ? d.image || null : null,
    servings: e.kind === 'recipe' ? e.servings : null, base_servings: e.base_servings,
    factor: e.kind === 'recipe' ? e.factor : null,
    leftover_of: e.leftover_of, leftover_of_day: meal && !meal.removed_at ? meal.day : null,
    note: e.note, done_at: e.done_at, revision: e.revision, added_by: e.added_by, added_at: e.added_at, updated_at: e.updated_at,
  };
}

const leftoversOf = (s, meal) => live(s).filter((x) => x.kind === 'leftover' && x.leftover_of === meal.id).sort(order);
const earliestLeftoverId = (s, meal) => (leftoversOf(s, meal)[0] || {}).id || null;
const earliestLeftovers = (s, meal) => (leftoversOf(s, meal)[0] || {}).day || null;

const crypto = require('crypto');
const newToken = () => crypto.randomBytes(32).toString('base64url');
const FEED_FILE = /^\/api\/meal-plan\/feed\/([^/]+)$/;

/** GET /api/meal-plan/feed/<token>.ics: 404 unless the plan and the feed are on and the token is the one. */
function feedFile(stub, name) {
  const notFound = err(404, 'not_found', 'no calendar feed at this address');
  const m = stub.mealPlan();
  if (!m.enabled || !m.feed_enabled || !name.endsWith('.ics')) return notFound;
  const s = state(stub);
  if (!s.feedToken || name.slice(0, -4) !== s.feedToken) return notFound;
  const today = new Date().toISOString().slice(0, 10);
  const from = new Date(Date.parse(today + 'T00:00:00Z') - (stub.feedPastDays() + 1) * 86400000).toISOString().slice(0, 10);
  const esc = (t) => String(t).replace(/[\\;,]/g, (c) => '\\' + c).replace(/\r?\n/g, '\\n');
  const lines = ['BEGIN:VCALENDAR', 'VERSION:2.0', 'PRODID:-//Simmer//Meal plan//EN', 'CALSCALE:GREGORIAN', 'X-WR-CALNAME:Meal plan'];
  for (const e of live(s).filter((x) => x.day != null && x.day >= from).sort(order)) {
    const o = out(stub, s, e);
    const tick = o.done_at ? '✓ ' : '';
    const summary = o.kind === 'note' ? o.note : o.kind === 'leftover' ? `${tick}Leftovers: ${o.title}` : `${tick}${o.title}`;
    lines.push('BEGIN:VEVENT', `UID:${o.id}`, `DTSTART;VALUE=DATE:${o.day.replace(/-/g, '')}`, `DTEND;VALUE=DATE:${nextDay(o.day).replace(/-/g, '')}`, `SEQUENCE:${o.revision}`, `SUMMARY:${esc(summary)}`, 'TRANSP:TRANSPARENT', 'END:VEVENT');
  }
  lines.push('END:VCALENDAR');
  return { status: 200, raw: lines.join('\r\n') + '\r\n', headers: { 'content-type': 'text/calendar; charset=utf-8', 'cache-control': 'private, no-cache' } };
}

function route(stub, method, u, body, actor, entry) {
  const f = method === 'GET' && u.pathname !== '/api/meal-plan/feed/replace' && u.pathname.match(FEED_FILE);
  if (f) return feedFile(stub, decodeURIComponent(f[1]));
  if (!stub.mealPlan().enabled) return err(403, 'feature_off', 'this feature is switched off on this server: the meal plan (setting meal_plan.enabled)', { feature: 'meal_plan' });
  const s = state(stub);
  if (SUGGEST.handles(u.pathname)) return SUGGEST.route(stub, s, method, u, body, actor, (entry && entry.visitor) || 'anonymous');
  const key = entry && entry.headers && entry.headers['idempotency-key'];
  if (key && method !== 'GET') {
    const fp = method + ' ' + u.pathname + ' ' + JSON.stringify(body);
    const seen = s.idem.get(key);
    if (seen) {
      if (seen.fp !== fp) return err(422, 'idempotency_key_reused', 'this Idempotency-Key was used for another request');
      return { status: seen.res.status, body: clone(seen.res.body) };
    }
    const res = handle(stub, s, method, u, body || {}, actor);
    if (res.status < 400) s.idem.set(key, { fp, res: clone(res) });
    return onLists(stub, method, body, entry, res);
  }
  return onLists(stub, method, body, entry, handle(stub, s, method, u, body || {}, actor));
}

/** A PATCH with `done: true` answers `on_lists` (docs/MEAL_PLAN.md 14.5; stub-shopping.cjs shopOnLists). */
function onLists(stub, method, body, entry, res) {
  if (method !== 'PATCH' || !body || body.done !== true || res.status !== 200 || !res.body.entry) return res;
  const lists = stub.shopOnLists ? stub.shopOnLists(res.body.entry.id, entry && entry.visitor) : [];
  return { ...res, body: { ...res.body, on_lists: lists } };
}

function handle(stub, s, method, u, body, actor) {
  const p = u.pathname;
  let m;
  if (p === '/api/meal-plan' && method === 'GET') {
    const from = u.searchParams.get('from'), to = u.searchParams.get('to');
    if (!validDay(from) || !validDay(to)) return err(400, 'bad_request', 'from and to must be dates (yyyy-mm-dd)');
    const n = daysBetween(from, to) + 1;
    if (n < 1) return err(400, 'bad_request', 'to is before from');
    if (n > MAX_DAYS) return err(400, 'bad_request', `a range holds at most ${MAX_DAYS} days; this one holds ${n}`);
    const entries = live(s).filter((e) => e.day != null && e.day >= from && e.day <= to).sort(order).map((e) => out(stub, s, e));
    const shelf = ofDay(s, null).map((e) => out(stub, s, e));
    return { status: 200, body: { from, to, change: s.change, entries, shelf } };
  }
  if (p === '/api/meal-plan/changes' && method === 'GET') {
    const since = Number(u.searchParams.get('since') || 0);
    return { status: 200, body: { change: s.change, changed: s.change > since } };
  }
  if (p === '/api/meal-plan/recent' && method === 'GET') {
    const limit = Math.min(50, Math.max(1, Number(u.searchParams.get('limit') || 10) || 10));
    const seen = new Set();
    const recipes = [];
    for (const e of live(s).filter((x) => x.kind === 'recipe' && x.day != null).sort((a, b) => (a.day < b.day ? 1 : a.day > b.day ? -1 : 0))) {
      const d = stub.resolve(e.recipe_id);
      if (!d || stub.hidden.has(d.id) || seen.has(d.id)) continue;
      seen.add(d.id);
      recipes.push({ recipe: d.id, title: d.title, image: d.image || null, day: e.day });
      if (recipes.length >= limit) break;
    }
    return { status: 200, body: { recipes } };
  }
  if (p === '/api/meal-plan/feed' && method === 'GET') {
    if (!stub.mealPlan().feed_enabled) return { status: 200, body: { enabled: false, token: null } };
    if (!s.feedToken) s.feedToken = newToken();
    return { status: 200, body: { enabled: true, token: s.feedToken } };
  }
  if (p === '/api/meal-plan/feed/replace' && method === 'POST') {
    s.feedToken = newToken();
    return { status: 200, body: { enabled: stub.mealPlan().feed_enabled, token: s.feedToken } };
  }
  if (p === '/api/meal-plan/entries' && method === 'POST') return create(stub, s, body, actor);
  if (p === '/api/meal-plan/shift' && method === 'POST') return shift(stub, s, body);
  if (p === '/api/meal-plan/batch' && method === 'POST') return batch(stub, s, body, actor);
  if ((m = p.match(/^\/api\/meal-plan\/entries\/([^/]+)(\/restore)?$/))) {
    const id = decodeURIComponent(m[1]);
    const e = s.entries.get(id);
    if (m[2] && method === 'POST') {
      if (!e) return err(404, 'not_found', 'no such entry (it may have been removed for good)');
      if (e.removed_at) {
        const full = room(s, e.day, 1);
        if (full) return full;
        e.removed_at = null; e.revision += 1; e.updated_at = stamp(s); s.change += 1;
      }
      return { status: 200, body: { entry: out(stub, s, e), change: s.change } };
    }
    if (!e || e.removed_at) return err(404, 'not_found', 'no such entry');
    if (method === 'DELETE') {
      e.removed_at = stamp(s);
      s.change += 1;
      return { status: 200, body: { removed: e.id, change: s.change } };
    }
    if (method === 'PATCH') return patch(stub, s, e, body);
  }
  return err(404, 'not_found', 'no such route');
}

/** A 400 when `n` more entries would not fit on the day (or the shelf), else null. */
function room(s, day, n, except = new Set()) {
  const have = live(s).filter((x) => x.day === day && !except.has(x.id)).length;
  const limit = day == null ? MAX_SHELF_ENTRIES : MAX_DAY_ENTRIES;
  if (have + n <= limit) return null;
  return day == null
    ? err(400, 'bad_request', `the shelf holds at most ${limit} meals`, { reason: 'shelf_full', entries: have, limit })
    : err(400, 'bad_request', `${day} holds at most ${limit} entries`, { reason: 'day_full', day, entries: have, limit });
}

function create(stub, s, body, actor) {
  const shelf = body.day === null;
  if (!shelf && !validDay(body.day)) return err(400, 'bad_request', 'day must be a date (yyyy-mm-dd), or null for the shelf');
  const forms = ['recipe', 'leftover_of', 'note'].filter((k) => body[k] != null);
  if (forms.length !== 1) return err(400, 'bad_request', 'send exactly one of recipe, leftover_of and note');
  if (shelf && body.recipe == null) return err(400, 'bad_request', 'only a recipe can be on the shelf; leftovers and notes need a day');
  if (body.recipe != null) {
    const d = stub.resolve(String(body.recipe));
    if (!d || stub.hidden.has(d.id)) return err(404, 'not_found', 'no such recipe');
    if (body.servings != null && body.factor != null) return err(400, 'bad_request', 'send servings or factor, not both');
    if (body.servings != null && !(Number(body.servings) > 0)) return err(400, 'bad_request', 'servings must be above 0');
    if (body.factor != null && !(Number(body.factor) >= 0.05 && Number(body.factor) <= 20)) return err(400, 'bad_request', 'factor must be from 0.05 to 20');
  }
  if (body.leftover_of != null) {
    const meal = s.entries.get(String(body.leftover_of));
    if (!meal || meal.removed_at || meal.kind !== 'recipe' || meal.day == null) return err(400, 'bad_request', 'leftovers must be of a recipe entry on a day of the plan', { reason: 'not_a_meal', day: meal ? meal.day : null, entry: meal ? meal.id : null });
    if (body.day < meal.day) return err(400, 'bad_request', `leftovers cannot be before their meal, which is on ${meal.day}`, { reason: 'before_meal', day: meal.day, entry: meal.id });
  }
  if (body.note != null && !String(body.note).trim()) return err(400, 'bad_request', 'a note needs a text');
  const full = room(s, shelf ? null : body.day, 1);
  if (full) return full;
  const e = makeEntry(stub, s, { day: shelf ? null : body.day, recipe: body.recipe, servings: body.servings, factor: body.factor, leftover_of: body.leftover_of, note: body.note != null ? String(body.note).trim() : undefined, added_by: actor || 'anyone' });
  s.entries.set(e.id, e);
  s.change += 1;
  return { status: 201, body: { entry: out(stub, s, e), change: s.change } };
}

function patch(stub, s, e, body) {
  if (body.expected_revision != null && Number(body.expected_revision) !== e.revision) return err(409, 'conflict', 'this entry was changed meanwhile', { id: e.id, revision: e.revision });
  if (body.before != null && body.after != null) return err(400, 'bad_request', 'send before or after, not both');
  const dayGiven = Object.prototype.hasOwnProperty.call(body, 'day');
  const moving = dayGiven || body.before != null || body.after != null;
  const day = dayGiven ? body.day : e.day;
  if (day !== null && !validDay(day)) return err(400, 'bad_request', 'day must be a date (yyyy-mm-dd), or null for the shelf');
  if (day === null && e.kind !== 'recipe') return err(400, 'bad_request', 'only a recipe can be on the shelf; leftovers and notes need a day');
  const restore = Array.isArray(body.restore_leftovers) ? body.restore_leftovers.map(String) : [];
  if (restore.length) {
    if (day === null) return err(400, 'bad_request', 'leftovers cannot come back while their meal is on the shelf');
    for (const id of restore) {
      const l = s.entries.get(id);
      if (!l || l.kind !== 'leftover' || l.leftover_of !== e.id || !l.removed_at) return err(400, 'bad_request', `entry ${id} is not removed leftovers of this meal`);
      if (l.day < day) return err(400, 'bad_request', `leftovers cannot be before their meal; they are on ${l.day}`, { reason: 'after_leftovers', day: l.day, entry: l.id });
    }
  }
  if (body.done != null && typeof body.done !== 'boolean') return err(400, 'bad_request', 'done must be true or false');
  if (body.done === true && (day === null || e.kind === 'note')) return err(400, 'bad_request', 'only a recipe or leftovers on a day can be ticked');
  if (moving) {
    const nb = body.before != null ? body.before : body.after;
    if (nb != null) {
      const x = s.entries.get(String(nb));
      if (!x || x.removed_at || x.day !== day || x.id === e.id) return err(409, 'conflict', `the place is gone: ${day == null ? 'the shelf' : day} has changed meanwhile`, { reason: 'neighbour_moved', day, entries: ofDay(s, day).map((y) => out(stub, s, y)) });
    }
    if (day !== null && e.kind === 'leftover' && e.leftover_of) {
      const meal = s.entries.get(e.leftover_of);
      if (meal && !meal.removed_at && meal.day != null && day < meal.day) return err(400, 'bad_request', `leftovers cannot be before their meal, which is on ${meal.day}`, { reason: 'before_meal', day: meal.day, entry: meal.id });
    }
    if (day !== null && e.kind === 'recipe') {
      const l = earliestLeftovers(s, e);
      if (l && day > l) return err(400, 'bad_request', `a meal cannot be after its leftovers, which are on ${l}; move the leftovers first`, { reason: 'after_leftovers', day: l, entry: earliestLeftoverId(s, e) });
    }
    if (day !== e.day) {
      const full = room(s, day, 1);
      if (full) return full;
    }
  }
  for (const id of restore) {
    const l = s.entries.get(id);
    const full = room(s, l.day, 1);
    if (full) return full;
  }
  if (body.servings != null || body.factor != null) {
    if (e.kind !== 'recipe') return err(400, 'bad_request', 'only a recipe entry has servings');
    if (body.servings != null) {
      if (!(Number(body.servings) > 0) || !e.base_servings) return err(400, 'bad_request', 'servings must be above 0, for a recipe with servings');
    } else if (!(Number(body.factor) >= 0.05 && Number(body.factor) <= 20)) return err(400, 'bad_request', 'factor must be from 0.05 to 20');
  }
  if (body.note != null) {
    if (e.kind !== 'note') return err(400, 'bad_request', 'only a note has a text');
    if (!String(body.note).trim()) return err(400, 'bad_request', 'a note needs a text');
  }
  // everything is checked: write
  if (body.servings != null) { e.servings = Number(body.servings); e.factor = +(e.servings / e.base_servings).toFixed(4); }
  else if (body.factor != null) { e.factor = Number(body.factor); e.servings = e.base_servings ? +(e.base_servings * e.factor).toFixed(2) : null; }
  if (body.note != null) e.note = String(body.note).trim();
  const at = stamp(s);
  const removed = [];
  if (moving) {
    const others = ofDay(s, day, e.id);
    if (body.before != null) {
      const i = others.findIndex((x) => x.id === body.before);
      const lo = i > 0 ? others[i - 1].position : others[i].position - 2;
      e.position = (lo + others[i].position) / 2;
    } else if (body.after != null) {
      const i = others.findIndex((x) => x.id === body.after);
      const hi = i < others.length - 1 ? others[i + 1].position : others[i].position + 2;
      e.position = (others[i].position + hi) / 2;
    } else {
      e.position = others.length ? others[others.length - 1].position + 1 : 1;
    }
    e.day = day;
    if (day === null) {
      // the shelf holds meals still to be cooked: no tick, and no leftovers
      e.done_at = null;
      for (const l of leftoversOf(s, e)) { l.removed_at = at; l.revision += 1; removed.push(l.id); }
    }
  }
  for (const id of restore) { const l = s.entries.get(id); l.removed_at = null; l.revision += 1; l.updated_at = at; }
  if (body.done === true && !e.done_at) e.done_at = at;
  if (body.done === false) e.done_at = null;
  e.revision += 1;
  e.updated_at = at;
  s.change += 1;
  return { status: 200, body: { entry: out(stub, s, e), change: s.change, removed_leftovers: removed } };
}

// ---- the shift (docs/MEAL_PLAN.md 14.4) --------------------------------------------------------

function shift(stub, s, body) {
  const forms = ['from', 'entry', 'undo'].filter((k) => body[k] != null);
  if (forms.length !== 1) return err(400, 'bad_request', 'send exactly one of from, entry and undo');
  if (body.undo != null) return unshift(stub, s, body.undo);
  if (body.reach != null && body.reach !== 'free_day' && body.reach !== 'all') return err(400, 'bad_request', 'reach must be "free_day" or "all"');
  const open = (x) => (x.kind === 'recipe' || x.kind === 'leftover') && x.day != null && !x.done_at;
  let startDay, take;
  if (body.from != null) {
    if (!validDay(body.from)) return err(400, 'bad_request', 'from must be a date (yyyy-mm-dd)');
    startDay = body.from;
    take = live(s).filter((x) => open(x) && x.day >= startDay);
  } else {
    const start = s.entries.get(String(body.entry));
    if (!start || start.removed_at) return err(404, 'not_found', 'no such entry');
    if (!open(start)) return err(400, 'bad_request', 'a shift starts at a recipe or leftovers on a day that is not ticked');
    startDay = start.day;
    const below = ofDay(s, startDay);
    const at = below.findIndex((x) => x.id === start.id);
    const fromStart = new Set(below.slice(at).map((x) => x.id));
    take = live(s).filter((x) => open(x) && (x.day > startDay || (x.day === startDay && fromStart.has(x.id))));
  }
  take.sort(order);
  // a free day ahead with meals after it: ask, unless `reach` answers
  const busyDays = new Set(live(s).filter(open).map((x) => x.day));
  let free = null;
  let stoppedAt = null;
  if (take.length) {
    const last = take[take.length - 1].day;
    for (let d = nextDay(startDay); d < last; d = nextDay(d)) if (!busyDays.has(d)) { free = d; break; }
  }
  if (free) {
    const before = take.filter((x) => x.day < free).length, after = take.length - before;
    if (!body.reach) return err(409, 'choice_needed', `${free} is free; stop there or move the ${after} meals after it too`, { reason: 'free_day', free_day: free, before, after });
    if (body.reach === 'free_day') { take = take.filter((x) => x.day < free); stoppedAt = free; }
  }
  // a meal does not pass leftovers of its own that stay (ticked, or above the start card on its day)
  const moving = new Set(take.map((x) => x.id));
  const stayed = [];
  for (const x of take) {
    if (x.kind !== 'recipe') continue;
    if (leftoversOf(s, x).some((l) => !moving.has(l.id) && l.day <= x.day)) { moving.delete(x.id); stayed.push({ id: x.id, day: x.day, title: x.recipe_title, why: 'leftovers' }); }
  }
  take = take.filter((x) => moving.has(x.id));
  if (take.some((x) => x.day === LAST_DAY)) return err(400, 'bad_request', `nothing can move past ${LAST_DAY}, the last day of the plan`, { reason: 'last_day' });
  // the new days: what arrives comes after what stays, in its order
  const plan = [];
  const byTarget = new Map();
  for (const x of take) { const t = nextDay(x.day); if (!byTarget.has(t)) byTarget.set(t, []); byTarget.get(t).push(x); }
  for (const [t, arriving] of byTarget) {
    const stays = live(s).filter((y) => y.day === t && !moving.has(y.id));
    if (stays.length + arriving.length > MAX_DAY_ENTRIES) return err(400, 'bad_request', `${t} would hold more than ${MAX_DAY_ENTRIES} entries`, { reason: 'day_full', day: t, entries: stays.length + arriving.length, limit: MAX_DAY_ENTRIES });
    let pos = stays.length ? Math.max(...stays.map((y) => y.position)) : 0;
    for (const x of arriving) plan.push({ x, day: t, position: ++pos });
  }
  const at = stamp(s);
  const moved = [];
  const undo = [];
  for (const { x, day, position } of plan) {
    const was = { day: x.day, position: x.position };
    x.day = day; x.position = position; x.revision += 1; x.updated_at = at;
    moved.push({ id: x.id, day, from_day: was.day, revision: x.revision });
    undo.push({ id: x.id, day: was.day, position: was.position, revision: x.revision });
  }
  if (moved.length) s.change += 1;
  const upTo = moved.length ? moved.map((m) => m.day).sort().at(-1) : null;
  return { status: 200, body: { change: s.change, moved, stayed, up_to: upTo, free_day: stoppedAt, undo } };
}

function unshift(stub, s, list) {
  if (!Array.isArray(list) || !list.length) return err(400, 'bad_request', 'undo must be the list of moved entries');
  for (const u of list) {
    const x = s.entries.get(String(u.id));
    if (!x || x.removed_at || x.revision !== Number(u.revision)) return err(409, 'conflict', 'one of these meals was changed meanwhile; nothing was changed', { id: u.id, revision: x ? x.revision : null });
  }
  const at = stamp(s);
  for (const u of list) {
    const x = s.entries.get(String(u.id));
    x.day = u.day; x.position = Number(u.position); x.revision += 1; x.updated_at = at;
  }
  s.change += 1;
  return { status: 200, body: { change: s.change, restored: list.map((u) => String(u.id)) } };
}

/** POST /api/meal-plan/batch: adds, changes and removes in one step, all or nothing. */
function batch(stub, s, body, actor) {
  const add = body.add || [], update = body.update || [], remove = body.remove || [];
  if (![add, update, remove].every(Array.isArray)) return err(400, 'bad_request', 'add, update and remove must be lists');
  if (add.length + update.length + remove.length > 100) return err(400, 'bad_request', 'at most 100 rows in one call');
  const keep = { entries: new Map([...s.entries].map(([k, e]) => [k, clone(e)])), n: s.n, at: s.at, change: s.change };
  const undo = () => { s.entries = keep.entries; s.n = keep.n; s.at = keep.at; s.change = keep.change; };
  const added = [], updated = [], removed = [], gone = [];
  const refs = new Map();
  for (const [i, row] of add.entries()) {
    const r = create(stub, s, { ...row, leftover_of: row.leftover_of != null && refs.has(row.leftover_of) ? refs.get(row.leftover_of) : row.leftover_of }, actor);
    if (r.status >= 400) { undo(); r.body.error.message = `add ${i + 1}: ${r.body.error.message}`; return r; }
    if (row.ref) refs.set(row.ref, r.body.entry.id);
    added.push({ ...r.body.entry, ...(row.ref ? { ref: row.ref } : {}) });
  }
  for (const [i, row] of update.entries()) {
    const e = s.entries.get(String(row.id));
    if (!e || e.removed_at) { undo(); return err(404, 'not_found', `update ${i + 1}: no such entry`); }
    const { id: _id, ...rest } = row;
    const r = patch(stub, s, e, rest);
    if (r.status >= 400) { undo(); r.body.error.message = `update ${i + 1}: ${r.body.error.message}`; return r; }
    updated.push(r.body.entry);
    gone.push(...(r.body.removed_leftovers || []));
  }
  for (const [i, id] of remove.entries()) {
    const e = s.entries.get(String(id));
    if (!e || e.removed_at) { undo(); return err(404, 'not_found', `remove ${i + 1}: no such entry`); }
    e.removed_at = stamp(s);
    removed.push(e.id);
  }
  s.change = keep.change + 1;
  return { status: 200, body: { change: s.change, added, updated, removed, removed_leftovers: gone } };
}

/** Install the helpers on the stub (seedPlan, planState, planEdit; holdSuggest). */
function install(Stub) {
  SUGGEST.install(Stub);
  Stub.prototype.seedPlan = function (data) { seed(this, data); };
  Stub.prototype.planState = function () { return state(this); };
  Stub.prototype.planEdit = function (fn) {
    const s = state(this);
    fn(s, { add: (p) => { const e = makeEntry(this, s, p); s.entries.set(e.id, e); return e; } });
    s.change += 1;
    return s.change;
  };
}

/** The switch on, with Monday as the first day of the week. */
const PLAN_ON = Object.freeze({ enabled: true, week_start: 'monday' });

module.exports = { route, install, PLAN_ON };
