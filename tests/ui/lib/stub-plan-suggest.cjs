'use strict';
// Suggestions for the free days (docs/MEAL_PLAN.md 14.6 and 14.9) in the stub API, kept like the
// server's routes (src/routes/meal_plan.rs, src/service/meal_plan/suggest.rs). The gate of
// stub-server.cjs asks for `meal_plan_read`, `meal_plan_write`, `read` and `ai`; stub-meal-plan.cjs
// has checked the plan's switch before this file is reached.
//
// - POST /api/meal-plan/suggest {from, to, days, shelf, shared, skip_recent, new_dishes, note, use_up,
//   exclude} → 202 {job, state: 'running', elapsed_secs}. 400 for days outside from..to, no days
//   without `shelf`; 429 `busy` while the caller has a running job; 403 `feature_off` with
//   `opts.ai.plan_suggest === false`. `new_dishes: true` also needs the groups `add` and `modify`
//   (the gate's refusal) and the drafts switch (403 `feature_off` with `opts.ai.drafts === false`).
// - GET /api/meal-plan/suggest/{job} → {job, state, elapsed_secs}, done adds {days: [{day, ideas}],
//   shelf, not_free, message?}, failed adds {error}. The stub does not wait (`?wait` is checked and
//   answered at once). 404 for a job that is unknown, another person's or cancelled.
// - DELETE /api/meal-plan/suggest/{job} → 204.
//
// What a job answers: `opts.planSuggest(body, helpers)` when given (an object {days, shelf,
// message} or {error}), else every free day asked for gets up to three recipes of the stub that are
// not planned on the days from..to and not in `exclude` (with `new_dishes`, the first of those days
// gets a dish "A new dish for <day>" first), and the shelf (when asked) one more. The server's checks are applied to either: a
// dish only with `new_dishes`, never one named like a recipe of the stub, five ideas a day. A job
// ends `opts.planSuggestMs` (default 300) after it started; `stub.holdSuggest(true)` keeps every job
// running until `stub.holdSuggest(false)`. `stub.suggestRequests` records the bodies.

const err = (status, code, message, extra = {}) => ({ status, body: { error: { code, message, ...extra } } });
const DAY_RE = /^\d{4}-\d{2}-\d{2}$/;
const PATH = /^\/api\/meal-plan\/suggest(?:\/([^/]+))?$/;

const handles = (p) => PATH.test(p);

/** A title compared loosely (src/service/meal_plan/suggest.rs title_key). */
const titleKey = (s) => String(s || '').toLowerCase().replace(/[^\p{L}\p{N}]+/gu, ' ').trim();

/** A dish idea as the server answers it. */
const dishIdea = (title, description, reason = 'Something new.', servings = null) => ({
  dish: { title, description }, title, image: null, reason, servings, base_servings: null,
});

function jobs(stub) {
  if (!stub.suggestJobs) { stub.suggestJobs = new Map(); stub.suggestRequests = []; stub.suggestN = 0; }
  return stub.suggestJobs;
}

/** The default answer: recipes of the stub that are not planned on screen. */
function canned(stub, plan, body) {
  const planned = new Set([...plan.entries.values()]
    .filter((e) => !e.removed_at && e.day != null && e.day >= body.from && e.day <= body.to && e.recipe_id).map((e) => e.recipe_id));
  const exclude = new Set(body.exclude || []);
  const recipes = [...stub.recipes.values()].filter((r) => !stub.hidden.has(r.id) && !planned.has(r.id) && !exclude.has(r.id));
  const idea = (r, why) => ({
    recipe: r.id, title: r.title, image: r.image || null, reason: why, servings: null,
    base_servings: Number(r.servings) > 0 ? Number(r.servings) : null, shares: [], uses_up: [],
  });
  let i = 0;
  const days = (body.days || []).map((day) => {
    const ideas = [];
    for (let k = 0; k < 3 && recipes.length; k += 1) ideas.push(idea(recipes[(i + k) % recipes.length], 'Fits the day.'));
    if (body.only_new_dishes === true) { ideas.length = 0; for (let k = 1; k <= 3; k += 1) ideas.push(dishIdea(`New dish ${k} for ${day}`, 'Something the household has no recipe for yet.')); }
    else if (body.new_dishes === true && i === 0) ideas.unshift(dishIdea(`A new dish for ${day}`, 'Something the household has no recipe for yet.'));
    i += 1;
    return { day, ideas };
  });
  const shelf = body.shelf && recipes.length ? [idea(recipes[i % recipes.length], 'One for later.')] : [];
  return { days, shelf };
}

function view(job) {
  const elapsed = Math.floor((Date.now() - job.started) / 1000);
  const out = { job: job.id, state: job.state, elapsed_secs: elapsed };
  if (job.state === 'done') Object.assign(out, job.answer);
  if (job.state === 'failed') out.error = job.error;
  return out;
}

/** End a job whose time has come (and that is not held). */
function ripen(stub, plan, job) {
  if (job.state !== 'running' || stub.suggestHeld) return;
  if (Date.now() - job.started < (stub.opts.planSuggestMs ?? 300)) return;
  const fn = stub.opts.planSuggest;
  const a = typeof fn === 'function' ? fn(job.body, { canned: () => canned(stub, plan, job.body), stub }) : canned(stub, plan, job.body);
  if (a && a.error) { job.state = 'failed'; job.error = a.error; return; }
  const asked = new Set(job.body.days || []);
  // the server's checks of the ideas: a dish only with new_dishes and never named like a recipe
  const taken = new Set([...[...stub.recipes.values()].map((r) => r.title), ...(job.body.exclude_dishes || [])].map((t) => titleKey(t)));
  const wantsDishes = job.body.new_dishes === true || job.body.only_new_dishes === true;
  const keep = (list) => (list || []).filter((x) => x && (!x.dish || (wantsDishes && !taken.has(titleKey(x.title))))).filter((x) => !(job.body.only_new_dishes === true && !x.dish)).slice(0, 5);
  const days = (a.days || []).filter((x) => asked.has(x.day)).map((x) => ({ ...x, ideas: keep(x.ideas) }));
  const notFree = (job.body.days || []).filter((d) => [...plan.entries.values()].some((e) => !e.removed_at && e.day === d));
  job.state = 'done';
  job.answer = { days, shelf: keep(a.shelf), not_free: notFree, ...(a.message ? { message: a.message } : {}) };
}

function route(stub, plan, method, u, body, actor, visitor = 'anonymous') {
  const off = stub.featureOff('plan_suggest');
  if (off) return off;
  const all = jobs(stub);
  const owner = actor || 'anonymous';
  const m = u.pathname.match(PATH);
  if (!m[1]) {
    if (method !== 'POST') return err(405, 'method_not_allowed', 'POST only');
    const b = body || {};
    if (!DAY_RE.test(b.from || '') || !DAY_RE.test(b.to || '') || b.to < b.from) return err(400, 'bad_request', 'from and to must be dates (yyyy-mm-dd), to not before from');
    if (!Array.isArray(b.days)) return err(400, 'bad_request', 'days must be a list of dates');
    if (b.days.some((d) => !DAY_RE.test(d) || d < b.from || d > b.to)) return err(400, 'bad_request', 'every day must lie between from and to');
    if (!b.days.length && b.shelf !== true) return err(400, 'bad_request', 'name a free day, or ask for the shelf');
    if (b.new_dishes === true || b.only_new_dishes === true) {
      // what a draft needs: `add` and `modify` (src/routes/meal_plan.rs dish_gate), the drafts switch
      const refused = stub.decide({ all: ['add', 'modify'] }, visitor);
      if (refused) return stub.refusal(refused);
      const drafts = stub.featureOff('drafts');
      if (drafts) return drafts;
    }
    if ([...all.values()].some((j) => j.owner === owner && j.state === 'running')) return err(429, 'busy', 'suggestions are being made for you already');
    stub.suggestRequests.push(JSON.parse(JSON.stringify(b)));
    const job = { id: `sg${++stub.suggestN}`, owner, started: Date.now(), state: 'running', body: b };
    all.set(job.id, job);
    return { status: 202, body: view(job) };
  }
  const job = all.get(decodeURIComponent(m[1]));
  if (!job || job.owner !== owner) return err(404, 'not_found', 'no such suggestion job');
  if (method === 'DELETE') { all.delete(job.id); return { status: 204 }; }
  if (method !== 'GET') return err(405, 'method_not_allowed', 'GET or DELETE');
  const wait = u.searchParams.get('wait');
  if (wait != null && wait !== '' && !/^\d+$/.test(wait)) return err(400, 'bad_request', 'wait must be a whole number of seconds');
  ripen(stub, plan, job);
  return { status: 200, body: view(job), headers: { 'cache-control': 'no-store' } };
}

/** Install the helper on the stub (holdSuggest). */
function install(Stub) {
  Stub.prototype.holdSuggest = function (on) { this.suggestHeld = !!on; };
}

module.exports = { handles, route, install, dishIdea };
