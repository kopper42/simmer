'use strict';
// The meal plan in the stub API: the routes of docs/MEAL_PLAN.md section 4, written by hand from
// that section (the server's routes are built at the same time; nothing here was recorded). The
// gate of stub-server.cjs asks for `meal_plan_read` on reads and `meal_plan_write` on writes, so a
// visitor without the group gets the usual 401/403 before this file is reached; here every route
// answers 403 `feature_off` (with `feature: "meal_plan"`) while `opts.mealPlan.enabled` is not true.
//
// An entry as the stub answers it: the fields of src/service/meal_plan.rs EntryView (the plan left
// the names of the answer open; these follow the server's routes, built at the same time):
//   { id, day, position, kind: 'recipe' | 'leftover' | 'note',
//     recipe (the recipe's id; leftovers: their meal's recipe; null for a note),
//     title (the recipe's current title while it exists, else the one kept; '' for a note),
//     recipe_deleted (the collection no longer has that recipe), image (its main picture or null),
//     servings, base_servings, factor (a recipe entry; null otherwise), leftover_of,
//     leftover_of_day (the meal's day, also outside the range; null when the meal is gone),
//     note ('' but for a note), revision, added_by, added_at, updated_at }
//
// - GET /api/meal-plan?from=&to= → { from, to, change, entries } (at most 62 days; 400 otherwise),
//   by day and position.
// - GET /api/meal-plan/changes?since=N → { change, changed }.
// - GET /api/meal-plan/recent?limit=N → { recipes: [{ recipe, title, image, day }] }:
//   recipes of recipe entries that still exist, each once, the latest day first.
// - POST /api/meal-plan/entries: { day, recipe, servings | factor }, { day, leftover_of } or
//   { day, note } → 201 { entry, change }. A new entry goes at the end of its day.
// - PATCH /api/meal-plan/entries/{id}: any of { day, before | after, servings, factor, note,
//   expected_revision } → { entry, change }. `before`/`after` name a neighbour on `day`; neither
//   (with `day` given) puts it at the end. A stale `expected_revision`, or a neighbour that is gone
//   or on another day, is 409 `conflict` (`{ id, revision }`, or `{ reason: 'neighbour_moved', day,
//   entries }`).
// - DELETE /api/meal-plan/entries/{id} → { removed: id, change } (kept, marked removed);
//   POST /api/meal-plan/entries/{id}/restore → { entry, change }.
// - Leftovers (400 `bad_request` with `reason` not_a_meal | before_meal | after_leftovers, and the
//   other entry's `day` and `entry`): leftovers of
//   something that is not a recipe entry, leftovers before their meal (POST, and PATCH of the
//   leftovers), a meal moved after its earliest leftovers (PATCH of the meal).
// - Every write raises `change`; `Idempotency-Key` replays the first answer (422 for a key used
//   with another request).
//
// Seeding (tests): `opts.mealPlanSeed` or `stub.seedPlan({ entries })`. An entry gives `day`, and
// `recipe` (an id, slug or path of a stub recipe; or `recipe_id` and `recipe_title` of a recipe
// that is not there, a deleted one), `leftover_of` (the id of another seeded entry) or `note`, and
// may give `id`, `servings`, `factor`, `position`. `stub.planState()` is the state;
// `stub.planEdit(fn)` changes it behind the page's back (fn(state, helpers)) and counts a change,
// as a second person would; `helpers.add(seedEntry)` adds one.

const err = (status, code, message, extra = {}) => ({ status, body: { error: { code, message, ...extra } } });
const clone = (x) => JSON.parse(JSON.stringify(x));
const DAY_RE = /^\d{4}-\d{2}-\d{2}$/;
const MAX_DAYS = 62;

function validDay(s) {
  if (typeof s !== 'string' || !DAY_RE.test(s)) return false;
  const d = new Date(s + 'T00:00:00Z');
  return !Number.isNaN(d.getTime()) && d.toISOString().slice(0, 10) === s;
}
const daysBetween = (a, b) => Math.round((Date.parse(b + 'T00:00:00Z') - Date.parse(a + 'T00:00:00Z')) / 86400000);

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
  const e = {
    id, day: p.day, position: p.position != null ? p.position : nextPosition(s, p.day), kind,
    recipe_id: kind === 'note' ? '' : (d ? d.id : meal ? meal.recipe_id : p.recipe_id || ''),
    recipe_title: kind === 'note' ? '' : (d ? d.title : meal ? meal.recipe_title : p.recipe_title || ''),
    servings: null, base_servings: null, factor: 1,
    leftover_of: kind === 'leftover' ? (p.leftover_of || null) : null,
    note: kind === 'note' ? String(p.note) : '',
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
const order = (a, b) => (a.day < b.day ? -1 : a.day > b.day ? 1 : 0) || a.position - b.position || a.added_at.localeCompare(b.added_at) || a.id.localeCompare(b.id);
const ofDay = (s, day, except) => live(s).filter((e) => e.day === day && e.id !== except).sort(order);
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
    note: e.note, revision: e.revision, added_by: e.added_by, added_at: e.added_at, updated_at: e.updated_at,
  };
}

const earliestLeftoverId = (s, meal) => (live(s).filter((x) => x.kind === 'leftover' && x.leftover_of === meal.id).sort(order)[0] || {}).id || null;
const earliestLeftovers = (s, meal) => live(s).filter((x) => x.kind === 'leftover' && x.leftover_of === meal.id).map((x) => x.day).sort()[0] || null;

function route(stub, method, u, body, actor, entry) {
  if (!stub.mealPlan().enabled) return err(403, 'feature_off', 'this feature is switched off on this server: the meal plan (setting meal_plan.enabled)', { feature: 'meal_plan' });
  const s = state(stub);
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
    return res;
  }
  return handle(stub, s, method, u, body || {}, actor);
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
    const entries = live(s).filter((e) => e.day >= from && e.day <= to).sort(order).map((e) => out(stub, s, e));
    return { status: 200, body: { from, to, change: s.change, entries } };
  }
  if (p === '/api/meal-plan/changes' && method === 'GET') {
    const since = Number(u.searchParams.get('since') || 0);
    return { status: 200, body: { change: s.change, changed: s.change > since } };
  }
  if (p === '/api/meal-plan/recent' && method === 'GET') {
    const limit = Math.min(50, Math.max(1, Number(u.searchParams.get('limit') || 10) || 10));
    const seen = new Set();
    const recipes = [];
    for (const e of live(s).filter((x) => x.kind === 'recipe').sort((a, b) => (a.day < b.day ? 1 : a.day > b.day ? -1 : 0))) {
      const d = stub.resolve(e.recipe_id);
      if (!d || stub.hidden.has(d.id) || seen.has(d.id)) continue;
      seen.add(d.id);
      recipes.push({ recipe: d.id, title: d.title, image: d.image || null, day: e.day });
      if (recipes.length >= limit) break;
    }
    return { status: 200, body: { recipes } };
  }
  if (p === '/api/meal-plan/entries' && method === 'POST') return create(stub, s, body, actor);
  if ((m = p.match(/^\/api\/meal-plan\/entries\/([^/]+)(\/restore)?$/))) {
    const id = decodeURIComponent(m[1]);
    const e = s.entries.get(id);
    if (m[2] && method === 'POST') {
      if (!e) return err(404, 'not_found', 'no such entry (it may have been removed for good)');
      if (e.removed_at) { e.removed_at = null; e.revision += 1; e.updated_at = stamp(s); s.change += 1; }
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

function create(stub, s, body, actor) {
  if (!validDay(body.day)) return err(400, 'bad_request', 'day must be a date (yyyy-mm-dd)');
  const forms = ['recipe', 'leftover_of', 'note'].filter((k) => body[k] != null);
  if (forms.length !== 1) return err(400, 'bad_request', 'send exactly one of recipe, leftover_of and note');
  if (body.recipe != null) {
    const d = stub.resolve(String(body.recipe));
    if (!d || stub.hidden.has(d.id)) return err(404, 'not_found', 'no such recipe');
    if (body.servings != null && body.factor != null) return err(400, 'bad_request', 'send servings or factor, not both');
    if (body.servings != null && !(Number(body.servings) > 0)) return err(400, 'bad_request', 'servings must be above 0');
    if (body.factor != null && !(Number(body.factor) >= 0.05 && Number(body.factor) <= 20)) return err(400, 'bad_request', 'factor must be from 0.05 to 20');
  }
  if (body.leftover_of != null) {
    const meal = s.entries.get(String(body.leftover_of));
    if (!meal || meal.removed_at || meal.kind !== 'recipe') return err(400, 'bad_request', 'leftovers must be of a recipe entry of the plan', { reason: 'not_a_meal', day: meal ? meal.day : null, entry: meal ? meal.id : null });
    if (body.day < meal.day) return err(400, 'bad_request', `leftovers cannot be before their meal, which is on ${meal.day}`, { reason: 'before_meal', day: meal.day, entry: meal.id });
  }
  if (body.note != null && !String(body.note).trim()) return err(400, 'bad_request', 'a note needs a text');
  const e = makeEntry(stub, s, { day: body.day, recipe: body.recipe, servings: body.servings, factor: body.factor, leftover_of: body.leftover_of, note: body.note != null ? String(body.note).trim() : undefined, added_by: actor || 'anyone' });
  s.entries.set(e.id, e);
  s.change += 1;
  return { status: 201, body: { entry: out(stub, s, e), change: s.change } };
}

function patch(stub, s, e, body) {
  if (body.expected_revision != null && Number(body.expected_revision) !== e.revision) return err(409, 'conflict', 'this entry was changed meanwhile', { id: e.id, revision: e.revision });
  if (body.before != null && body.after != null) return err(400, 'bad_request', 'send before or after, not both');
  const moving = body.day != null || body.before != null || body.after != null;
  const day = body.day != null ? body.day : e.day;
  if (!validDay(day)) return err(400, 'bad_request', 'day must be a date (yyyy-mm-dd)');
  if (moving) {
    const nb = body.before != null ? body.before : body.after;
    if (nb != null) {
      const x = s.entries.get(String(nb));
      if (!x || x.removed_at || x.day !== day || x.id === e.id) return err(409, 'conflict', `the place is gone: ${day} has changed meanwhile`, { reason: 'neighbour_moved', day, entries: ofDay(s, day).map((y) => out(stub, s, y)) });
    }
    if (e.kind === 'leftover' && e.leftover_of) {
      const meal = s.entries.get(e.leftover_of);
      if (meal && !meal.removed_at && day < meal.day) return err(400, 'bad_request', `leftovers cannot be before their meal, which is on ${meal.day}`, { reason: 'before_meal', day: meal.day, entry: meal.id });
    }
    if (e.kind === 'recipe') {
      const l = earliestLeftovers(s, e);
      if (l && day > l) return err(400, 'bad_request', `a meal cannot be after its leftovers, which are on ${l}; move the leftovers first`, { reason: 'after_leftovers', day: l, entry: earliestLeftoverId(s, e) });
    }
  }
  if (body.servings != null || body.factor != null) {
    if (e.kind !== 'recipe') return err(400, 'bad_request', 'only a recipe entry has servings');
    if (body.servings != null) {
      if (!(Number(body.servings) > 0) || !e.base_servings) return err(400, 'bad_request', 'servings must be above 0, for a recipe with servings');
      e.servings = Number(body.servings); e.factor = +(e.servings / e.base_servings).toFixed(4);
    } else {
      if (!(Number(body.factor) >= 0.05 && Number(body.factor) <= 20)) return err(400, 'bad_request', 'factor must be from 0.05 to 20');
      e.factor = Number(body.factor); e.servings = e.base_servings ? +(e.base_servings * e.factor).toFixed(2) : null;
    }
  }
  if (body.note != null) {
    if (e.kind !== 'note') return err(400, 'bad_request', 'only a note has a text');
    if (!String(body.note).trim()) return err(400, 'bad_request', 'a note needs a text');
    e.note = String(body.note).trim();
  }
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
  }
  e.revision += 1;
  e.updated_at = stamp(s);
  s.change += 1;
  return { status: 200, body: { entry: out(stub, s, e), change: s.change } };
}

/** Install the helpers on the stub (seedPlan, planState, planEdit). */
function install(Stub) {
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
