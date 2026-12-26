'use strict';
// Shopping lists in the stub API: every endpoint of docs/SHOPPING_API.md, with the additions of
// "Recipes on a list" the server is getting (refresh, GET /api/shopping/foods, restore of a
// deleted line, `learned`, expand entries with servings), with an in-memory state that
// behaves like the contract: ids, revisions (409 `conflict` with `{id, revision}` on a stale
// `expected_revision`), the `change` counter of the outbox, `Idempotency-Key` replays, 403
// `feature_off` (with `feature: "shopping"`) while `opts.shopping.enabled` is not true. The gate
// of stub-server.cjs asks for `shopping_read` on reads and `shopping_write` on writes, so a visitor
// without the group gets the usual 401/403 before this file is reached.
//
// Free text is merged simply: a line that reads as "<number> [unit] <food>" joins the open line of
// the same food; the same unit adds up ("2 lemons" + "1 lemons" = "3 lemons"), anything else is
// shown as "a + b". A line whose food is ticked gets a new line with `extra_of`. Other text is
// kept as typed. Every Item carries every field of the contract.
//
// Seeding (tests): `stub.seedShopping({ lists, staples, suggestions, skip_staples, aisles,
// foodAisles })`, or `opts.shoppingSeed` with the same object. Each list is `{ id?, name,
// is_default?, archived?, revision?, destination?, items: [partial Item], recipes: [partial
// ListRecipe], skipped_staples: [...] }`; an item gives at least `name` (and `amount_text`), any
// other field of the Item (`apart`, `question`, `override_text` with `calculated_text`, `checked`
// with `bought_note`, `extra_of`, `sources`, `changed_remote`, `unit_hint`, `aisle` by name …) and
// may give `id`. Without a seed the default list is created empty on the first call, as on the
// server. `stub.shopState()` is the state; `stub.shopEdit(listId, fn)` changes it behind the
// page's back (fn(state, list)) and counts a change, as another phone would.
//
// Recipes on a list: a preview is worked out from the lines each recipe offers (`offers` in the
// seed, see "recipes on a list" below) against the list: `new`, `merge` (the simple rule above;
// amounts kept apart ask a question when the offer carries a `suggestion`), `extra` (the food is
// ticked), staples (skipped by `skip_staples` or the household setting), optional lines,
// references (expanded one level, `needs_servings` refused without servings), `present`. Its
// token looks stateless and expires when a line it touched or the list's revision changed, when
// the request differs, or when a test calls `stub.shopExpirePreviews(n)`. The commit, rescale,
// remove and refresh keep each source's unscaled amount, so shares follow the factor. `foods`
// in the seed is `[{ name, aisle, source }]`. Every preview carries `skip_staples_default` (the
// household setting) and `suggesting`: false, unless a test called `stub.shopSuggesting(n, {
// aisles, suggestions })`: then the next `n` previews say `suggesting: true`, and the ones after
// them give the AI's answers: `aisles` ({ food key: aisle }) for lines without a known aisle
// (`aisle_source` "ai", in `learned`), `suggestions` ({ food key: text }) for questions without one.
//
// The answers follow the real server (checked against it by tests/ui/real/shopping.test.cjs):
// line ids 1-based (`r0-l1`, a raise's lines `r0-s1`), questions `q1`, `q2` …, `learned` always
// `{aisles: [], conversions: []}`, each entry with `index`, `path`, `parent` and `present.factor`,
// `removed` lines (deleted on the list, left off unless in `include`; the commit's and refresh's
// `skipped`), `amount_text` "" when there is none, conflicts with `reason`, `changes` of an
// unknown list answering `{change: 0, changed: false}`, and the text export's format. A deleted
// line (`removed`, restorable) is kept apart from one that is gone for good (`gone`: cleared,
// joined, or left without sources); restore joins the open line of the food. A clear or a delete
// that leaves a recipe with no open or ticked line takes the recipe off (`recipes_removed`, and
// its removed lines with no other source go for good). Stores: the seed's
// `stores: [{ id, name, aisles: [names] }]` adds stores after the first;
// `PATCH`/`DELETE /api/shopping/stores/{id}` refuse as the server does.
//
// From the meal plan: a preview or commit with `plan` in place of `recipes` builds the list from
// the recipe entries of stub-meal-plan.cjs (see "from the meal plan" below). A list's recipes in
// the seed may give `plan_entry_id`, `plan_day` and `plan_factor`, and the list `declined: {
// "<entry id>": "removed" | "emptied" }`; every recipe of the detail carries `plan_entry_id` and
// `plan_day`. "Remove recipe" of a plan's recipe and a recipe that leaves by itself are declined.

const err = (status, code, message, extra = {}) => ({ status, body: { error: { code, message, ...extra } } });
const clone = (x) => JSON.parse(JSON.stringify(x));
const AT = '2026-12-12T09:00:00Z';

const DEFAULT_AISLES = ['Produce', 'Bakery', 'Meat & seafood', 'Dairy & eggs', 'Frozen', 'Pasta, rice & grains', 'Soups & canned', 'Baking', 'Spices', 'Condiments & oils', 'International', 'Snacks', 'Drinks', 'Household', 'Other'];
// a few foods the stub's "rules" know the aisle of
const RULES = { lemon: 'Produce', lemons: 'Produce', onion: 'Produce', onions: 'Produce', garlic: 'Produce', milk: 'Dairy & eggs', eggs: 'Dairy & eggs', butter: 'Dairy & eggs', flour: 'Baking', sugar: 'Baking', bread: 'Bakery', rice: 'Pasta, rice & grains', spaghetti: 'Pasta, rice & grains', 'paper towels': 'Household' };
const UNITS = ['g', 'kg', 'ml', 'l', 'cup', 'cups', 'tbsp', 'tsp', 'oz', 'lb', 'can', 'cans', 'clove', 'cloves', 'head', 'heads', 'bunch'];

function state(stub) {
  if (!stub.shop) {
    const s = stub.shop = {
      n: 0, change: 100,
      stores: [{ id: 'store-1', name: 'My store' }],
      aisles: [],
      lists: new Map(),
      items: new Map(),
      recipes: new Map(),   // list id -> [ListRecipe]
      skipped: new Map(),   // list id -> [skipped staple]
      declined: new Map(),  // list id -> Map(plan entry id -> 'removed' | 'emptied')
      staples: [
        { food_key: 'kosher salt', name: 'kosher salt', synonyms: ['salt'], running_low: false },
        { food_key: 'black pepper', name: 'black pepper', synonyms: [], running_low: false },
        { food_key: 'olive oil', name: 'olive oil', synonyms: [], running_low: false },
      ],
      suggestions: [],
      dismissed: new Set(),
      skip_staples: true,
      foodAisles: new Map(),
      foodSource: new Map(),  // food key -> 'rule' | 'ai' | 'user' (where its aisle came from)
      foodNames: new Map(),   // food key -> the name shown in "Where foods go"
      offers: new Map(),      // recipe id, slug or path -> the lines a preview offers (seeded)
      expire: 0,              // the next n commits answer preview_expired (stub.shopExpirePreviews)
      previews: 0,
      suggest: null,          // stub.shopSuggesting: { left, aisles, suggestions }
      idem: new Map(),
    };
    DEFAULT_AISLES.forEach((name, i) => s.aisles.push({ id: 'aisle-' + (i + 1), store_id: 'store-1', name, position: i + 1 }));
    if (stub.opts.shoppingSeed) seed(stub, stub.opts.shoppingSeed);
  }
  return stub.shop;
}

const nextId = (s, kind) => `${kind}-${++s.n}`;
const keyOf = (name) => String(name || '').trim().toLowerCase().replace(/\s+/g, ' ');
const otherAisle = (s, storeId = 'store-1') => s.aisles.find((a) => a.store_id === storeId && a.name === 'Other');
const aisleByName = (s, name, storeId = 'store-1') => s.aisles.find((a) => a.store_id === storeId && a.name.toLowerCase() === String(name).toLowerCase());
function aisleFor(s, foodKey) {
  const name = (foodKey && (s.foodAisles.get(foodKey) || RULES[foodKey])) || 'Other';
  return aisleByName(s, name) || otherAisle(s);
}
const displayOf = (it) => it.override_text || (it.amount_text ? `${it.amount_text} ${it.name}` : it.name);

/** A complete Item from a partial one (seeds and new lines). */
function makeItem(s, list, p, actor = 'alice') {
  const foodKey = p.food_key !== undefined ? p.food_key : keyOf(p.name);
  const aisle = p.aisle ? aisleByName(s, p.aisle) || otherAisle(s) : p.aisle_id ? s.aisles.find((a) => a.id === p.aisle_id) : aisleFor(s, foodKey);
  const it = {
    id: p.id || nextId(s, 'item'), list_id: list.id, food_key: foodKey, name: p.name,
    amount_text: p.amount_text ?? '', display_text: null,
    total: p.total ?? null, to_taste: !!p.to_taste,
    apart: p.apart ?? null, question: p.question ?? null,
    override_text: p.override_text ?? null, calculated_text: p.calculated_text ?? null,
    note: p.note ?? null, aisle_id: aisle.id, aisle: aisle.name,
    checked: !!p.checked, checked_at: p.checked ? (p.checked_at || AT) : null, checked_by: p.checked ? (p.checked_by || actor) : null,
    bought_text: p.checked ? (p.bought_text !== undefined ? p.bought_text : (p.amount_text || null)) : null, bought_note: p.bought_note ?? null, extra_of: p.extra_of ?? null,
    changed_remote: !!p.changed_remote, unit_hint: p.unit_hint ?? null,
    added_by: p.added_by === undefined ? actor : p.added_by, added_at: p.added_at || AT, revision: p.revision || 1,
    sources: (p.sources || [{ kind: 'hand', amount_text: p.amount_text ?? '', name: p.name }]).map((src) => ({
      id: src.id || nextId(s, 'src'), kind: src.kind || 'recipe', list_recipe_id: src.list_recipe_id ?? null, recipe_title: src.recipe_title ?? null,
      amount_text: src.amount_text ?? '', name: src.name ?? p.name, note: src.note ?? null, raw_text: src.raw_text ?? null, fixed: !!src.fixed,
    })),
  };
  it.display_text = p.display_text || displayOf(it);
  return it;
}

function makeList(s, p) {
  return {
    id: p.id || nextId(s, 'list'), name: p.name || 'Groceries', is_default: !!p.is_default, archived: !!p.archived, store_id: p.store_id || 'store-1',
    revision: p.revision || 1, change: 0, created_at: p.created_at || AT, updated_at: p.updated_at || AT, destination: p.destination ?? null,
  };
}

/** Seed lists, staples, suggestions and aisles (see the top of the file). */
function seed(stub, data) {
  const s = state(stub);
  if (data.aisles) {
    s.aisles = data.aisles.map((name, i) => ({ id: 'aisle-' + (i + 1), store_id: 'store-1', name, position: i + 1 }));
    if (!otherAisle(s)) s.aisles.push({ id: 'aisle-other', store_id: 'store-1', name: 'Other', position: s.aisles.length + 1 });
  }
  // further stores (a restored backup can bring one): `stores: [{ id, name, aisles: [names] }]`
  for (const st of data.stores || []) {
    s.stores.push({ id: st.id, name: st.name });
    (st.aisles || ['Other']).forEach((name, i) => s.aisles.push({ id: `${st.id}-aisle-${i + 1}`, store_id: st.id, name, position: i + 1 }));
  }
  if (data.staples) s.staples = clone(data.staples).map((x) => ({ synonyms: [], running_low: false, food_key: keyOf(x.name), ...x }));
  if (data.suggestions) s.suggestions = clone(data.suggestions).map((x) => ({ food_key: keyOf(x.name), recipes: 1, ...x }));
  if (data.skip_staples !== undefined) s.skip_staples = !!data.skip_staples;
  for (const [k, v] of Object.entries(data.foodAisles || {})) { s.foodAisles.set(keyOf(k), v); s.foodSource.set(keyOf(k), 'user'); s.foodNames.set(keyOf(k), k); }
  for (const f of data.foods || []) { const k = keyOf(f.name); s.foodAisles.set(k, f.aisle); s.foodSource.set(k, f.source || 'rule'); s.foodNames.set(k, f.name); }
  for (const [ref, lines] of Object.entries(data.offers || {})) s.offers.set(ref, clone(lines));
  for (const lp of data.lists || []) {
    const list = makeList(s, lp);
    if (list.is_default) for (const l of s.lists.values()) l.is_default = false;
    s.lists.set(list.id, list);
    for (const ip of lp.items || []) { const it = makeItem(s, list, ip, ip.added_by || 'alice'); s.items.set(it.id, it); }
    s.recipes.set(list.id, (lp.recipes || []).map((r) => ({
      id: r.id || nextId(s, 'lr'), recipe_id: r.recipe_id || 'garlic-pasta', recipe_title: r.recipe_title || 'Garlic Pasta', recipe_exists: r.recipe_exists !== false,
      recipe_changed: !!r.recipe_changed, servings: r.servings ?? 4, base_servings: r.base_servings ?? 4, scale_factor: r.scale_factor ?? 1,
      parent_id: r.parent_id ?? null, item_ids: clone(r.item_ids || []), added_by: r.added_by || 'alice', added_at: r.added_at || AT,
      plan_entry_id: r.plan_entry_id ?? null, plan_day: r.plan_day ?? null, plan_factor: r.plan_factor ?? (r.plan_entry_id ? r.scale_factor ?? 1 : null),
    })));
    s.declined.set(list.id, new Map(Object.entries(lp.declined || {})));
    s.skipped.set(list.id, clone(lp.skipped_staples || []));
    list.change = ++s.change;
  }
  if (data.lists && data.lists.length && ![...s.lists.values()].some((l) => l.is_default)) [...s.lists.values()][0].is_default = true;
}

function ensureDefault(s) {
  if ([...s.lists.values()].some((l) => l.is_default)) return;
  const list = makeList(s, { name: 'Groceries', is_default: true });
  s.lists.set(list.id, list);
  list.change = ++s.change;
}

function findList(s, ref) {
  ensureDefault(s);
  if (ref === 'default') return [...s.lists.values()].find((l) => l.is_default);
  return s.lists.get(ref) || null;
}

// `removed`: deleted by a person (DELETE; it can come back); `gone`: deleted for good (cleared, joined, left without sources)
const itemsOf = (s, list) => [...s.items.values()].filter((i) => i.list_id === list.id && !i.removed && !i.gone);
function summary(s, list) {
  const items = itemsOf(s, list);
  return { ...clone(list), counts: { open: items.filter((i) => !i.checked).length, checked: items.filter((i) => i.checked).length } };
}
// a source's stub-only fields (its unscaled amount, for rescale and refresh) are not sent
const itemOut = (it) => { const o = clone(it); delete o.removed; delete o.gone; for (const src of o.sources) { delete src._qty; delete src._unit; } return o; };
function detail(s, list) {
  return {
    list: summary(s, list),
    aisles: s.aisles.filter((a) => a.store_id === list.store_id).sort((a, b) => a.position - b.position).map((a) => ({ id: a.id, name: a.name, position: a.position })),
    items: itemsOf(s, list).map(itemOut),
    // the plan's last factor is the server's own; it is not answered
    recipes: clone(s.recipes.get(list.id) || []).map((r) => { delete r.plan_factor; return r; }),
    skipped_staples: clone(s.skipped.get(list.id) || []),
  };
}

/** Count a write of `list`: a new outbox row. */
function touch(s, list) {
  list.change = ++s.change;
  list.updated_at = new Date(Date.UTC(2026, 11, 12, 9, 0, s.change % 60)).toISOString();
  return list.change;
}

const stale = (body, x) => body && body.expected_revision != null && Number(body.expected_revision) !== x.revision
  ? err(409, 'conflict', 'this was changed meanwhile; read it again', { reason: 'revision_mismatch', id: x.id, revision: x.revision }) : null;

/** "2 lemons" -> { amount, unit, name }; null for text that is not an amount and a food. */
function parseLine(text) {
  const m = String(text).trim().match(/^(\d+(?:[.,]\d+)?(?:\/\d+)?)\s+(.+)$/);
  if (!m) return null;
  let rest = m[2].trim(), unit = '';
  const w = rest.split(/\s+/);
  if (w.length > 1 && UNITS.includes(w[0].toLowerCase())) { unit = w[0]; rest = w.slice(1).join(' '); }
  return { qty: m[1], unit, name: rest };
}

function addLine(s, list, text, actor) {
  const t = String(text).trim();
  if (!t) return null;
  const p = parseLine(t);
  if (p) {
    const key = keyOf(p.name);
    const amount = p.unit ? `${p.qty} ${p.unit}` : p.qty;
    const open = itemsOf(s, list).find((i) => i.food_key === key && !i.checked);
    const ticked = itemsOf(s, list).find((i) => i.food_key === key && i.checked);
    if (open) {
      const prev = open.amount_text ? parseLine(`${open.amount_text} x`) : null;
      if (prev && prev.unit === p.unit && !/\+/.test(open.amount_text) && !/\//.test(prev.qty + p.qty)) {
        const sum = Number(prev.qty.replace(',', '.')) + Number(p.qty.replace(',', '.'));
        open.amount_text = p.unit ? `${sum} ${p.unit}` : String(sum);
      } else {
        open.amount_text = open.amount_text ? `${open.amount_text} + ${amount}` : amount;
      }
      open.sources.push({ id: nextId(s, 'src'), kind: 'hand', list_recipe_id: null, recipe_title: null, amount_text: amount, name: p.name, note: null, raw_text: t, fixed: false });
      open.display_text = displayOf(open);
      open.revision += 1;
      return open;
    }
    // adding the food by hand also brings a removed line back
    const gone = [...s.items.values()].find((i) => i.list_id === list.id && i.removed && !i.gone && i.food_key === key);
    if (gone && !ticked) {
      gone.removed = false;
      gone.amount_text = gone.amount_text ? sumAmounts([gone.amount_text, amount]) : amount;
      gone.sources.push({ id: nextId(s, 'src'), kind: 'hand', list_recipe_id: null, recipe_title: null, amount_text: amount, name: p.name, note: null, raw_text: t, fixed: false });
      gone.display_text = displayOf(gone);
      gone.revision += 1;
      return gone;
    }
    if (RULES[key]) learnAisle(s, key, RULES[key], 'rule');
    const it = makeItem(s, list, { name: p.name, amount_text: amount, extra_of: ticked ? ticked.id : null, sources: [{ kind: 'hand', amount_text: amount, name: p.name, raw_text: t }] }, actor);
    s.items.set(it.id, it);
    return it;
  }
  if (RULES[keyOf(t)]) learnAisle(s, keyOf(t), RULES[keyOf(t)], 'rule');
  const it = makeItem(s, list, { name: t, sources: [{ kind: 'hand', name: t, raw_text: t }] }, actor);
  s.items.set(it.id, it);
  return it;
}

function setChecked(s, it, checked, actor) {
  if (checked === it.checked) return it;
  s.dirty = true;
  if (checked) {
    it.checked = true; it.checked_at = new Date().toISOString(); it.checked_by = actor || null; it.bought_text = it.amount_text;
    it.question = null;
    // a ticked staple that was running low is no longer running low
    const st = s.staples.find((x) => x.food_key === it.food_key);
    if (st) st.running_low = false;
  } else {
    it.checked = false; it.checked_at = null; it.checked_by = null; it.bought_text = null; it.bought_note = null;
    // unticking joins the line with its extra line
    for (const x of [...s.items.values()].filter((y) => y.extra_of === it.id && !y.removed && !y.gone)) {
      it.amount_text = [it.amount_text, x.amount_text].filter(Boolean).join(' + ');
      it.sources.push(...x.sources);
      it.display_text = displayOf(it);
      x.gone = true;
    }
  }
  return it;
}

function aislesBody(s) {
  const order = (a) => s.stores.findIndex((x) => x.id === a.store_id);
  return { stores: clone(s.stores), aisles: s.aisles.slice().sort((a, b) => order(a) - order(b) || a.position - b.position).map(clone) };
}

// ---- recipes on a list ---------------------------------------------------------------------------
//
// The lines a preview offers for a recipe are seeded per recipe (`offers: { "<id, slug or path>":
// [offer] }`), else read from the recipe's ingredients (`?` optional, `-` hidden and `&` left out,
// `=` fixed). An offer is `{ name, amount (number, unscaled), unit, food_key?, optional?, fixed?,
// aisle?, aisle_source? ('ai' puts the aisle in the preview's `learned`), suggestion? ({ text,
// source }: a merge with a line of that food asks, with this suggestion), reference? ({ path,
// title, needs_servings?, factor? }) }`. A reference's recipe is found by its path in the stub's
// recipes; its own lines are its offers.

/** A number for people: 1.5, 2, 0.33. */
const num = (n) => String(+Number(n).toFixed(2));
/** "2 cups chopped" -> { qty: 2, unit: 'cups', tail: 'chopped' }; qty null when it has no number. */
function parseAmount(text) {
  const t = String(text || '').trim();
  const m = t.match(/^(\d+(?:[.,]\d+)?)(?:\s+(.*))?$/);
  if (!m) return { qty: null, unit: '', tail: t };
  const rest = (m[2] || '').split(/\s+/).filter(Boolean);
  const unit = rest.length && UNITS.includes(rest[0].toLowerCase()) ? rest.shift() : '';
  return { qty: Number(m[1].replace(',', '.')), unit, tail: rest.join(' ') };
}
const amountText = (qty, unit, tail = '') => [qty == null ? null : num(qty), unit || null, tail || null].filter(Boolean).join(' ') || null;
const sing = (u) => String(u || '').toLowerCase().replace(/s$/, '');
const PLURAL = new Set(['cup', 'clove', 'can', 'head']);
/** Add up amounts that have the same unit and words; the rest stays apart ("2 + 1 cup chopped"). */
function sumAmounts(list) {
  const groups = [];
  for (const a of list) {
    if (!a) continue;
    const p = parseAmount(a);
    const g = p.qty != null && groups.find((x) => x.qty != null && sing(x.unit) === sing(p.unit) && x.tail === p.tail);
    if (g) g.qty += p.qty; else groups.push({ ...p });
  }
  return groups.map((g) => amountText(g.qty, PLURAL.has(sing(g.unit)) ? sing(g.unit) + (g.qty === 1 ? '' : 's') : g.unit, g.tail)).filter(Boolean).join(' + ') || null;
}

function recipeKeyMatches(d, ref) { return ref === d.id || ref === d.slug || ref === d.path; }

/** The offers of a recipe detail (seeded, else from its ingredients). */
function offersOf(s, d) {
  for (const [ref, lines] of s.offers) if (recipeKeyMatches(d, ref)) return clone(lines);
  return (d.ingredients || []).filter((i) => !/[-&]/.test(i.modifiers || '')).map((i) => ({
    name: i.name, amount: i.quantity_value != null ? Number(i.quantity_value) : null, unit: i.unit || '',
    optional: /\?/.test(i.modifiers || ''), fixed: !!i.fixed,
  }));
}

/** What the preview's digest takes of the staples: their keys and synonyms, and the skip setting. */
function stapleDigest(s, skip) {
  return JSON.stringify([s.staples.map((x) => [x.food_key, x.synonyms || []]).sort(), !!skip]);
}

function stapleOf(s, foodKey) {
  return s.staples.find((st) => st.food_key === foodKey || (st.synonyms || []).some((x) => keyOf(x) === foodKey)) || null;
}

/** The aisle of a food for a preview: { name, source } (`none` for Other when nothing is known). */
function previewAisle(s, key, offer) {
  if (s.foodAisles.has(key)) return { name: s.foodAisles.get(key), source: s.foodSource.get(key) || 'user' };
  if (offer.aisle) return { name: offer.aisle, source: offer.aisle_source || 'rule' };
  if (RULES[key]) return { name: RULES[key], source: 'rule' };
  return { name: 'Other', source: 'none' };
}

const listRecipes = (s, list) => s.recipes.get(list.id) || [];
const baseServingsOf = (d) => (Number(d.servings) > 0 ? Number(d.servings) : null);

/**
 * The line of the list a food's lines end on, as the server's plan finds it: its open line
 * (`merge`), else a new line holding extra demand for its ticked line (`extra`), else nothing
 * when its line was removed (`removed`), else a new line.
 */
function targetOf(s, list, key) {
  const all = [...s.items.values()].filter((i) => i.list_id === list.id && !i.gone && i.food_key === key && key);
  const open = all.find((i) => !i.removed && !i.checked);
  if (open) return { effect: 'merge', item: open };
  const ticked = all.find((i) => !i.removed && i.checked);
  if (ticked) return { effect: 'extra', item: ticked };
  const removed = all.find((i) => i.removed);
  if (removed) return { effect: 'removed', item: removed };
  return { effect: 'new', item: null };
}

/**
 * Work out a preview of an AddRequest (nothing is written; `asked`: for POST …/preview, which
 * counts down stub.shopSuggesting). Returns `{ out }` (the Preview; its
 * lines carry stub-only fields the commit uses) or `{ error }`.
 */
function buildPreview(stub, s, list, body, asked = false) {
  if (!Array.isArray(body.recipes) || !body.recipes.length) return { error: err(400, 'bad_request', 'give the recipes to add') };
  const skip = body.skip_staples === undefined ? s.skip_staples : !!body.skip_staples;
  const recipes = [], skipped = [], learned = { aisles: [], conversions: [] }, touched = {};
  const lines = [];   // every line of an added entry, in order (raise lines apart)
  const addEntry = (req, d, parent, parentFactor) => {
    const idx = recipes.length;
    const base = baseServingsOf(d);
    let factor = 1, servings = base;
    if (req.servings != null) {
      if (!(Number(req.servings) > 0)) return err(400, 'bad_request', 'servings must be above 0');
      if (!base) return err(400, 'bad_request', 'this recipe has no numeric servings: send a factor');
      servings = Number(req.servings); factor = servings / base;
    } else if (req.factor != null) {
      if (!(Number(req.factor) > 0)) return err(400, 'bad_request', 'the factor must be above 0');
      factor = Number(req.factor); servings = base ? base * factor : null;
    } else if (parentFactor != null) {
      factor = parentFactor; servings = base ? base * factor : null;
    }
    const lr = parent == null ? listRecipes(s, list).find((x) => recipeKeyMatches(d, x.recipe_id) && !x.parent_id) : null;
    const present = lr ? { list_recipe_id: lr.id, servings: lr.servings, factor: lr.scale_factor } : null;
    if (lr && req.if_present !== 'again') {
      // a raise: the entry there gets its factor plus this one; its lines are that entry's lines
      const now = lr.scale_factor + factor;
      const entry = { index: idx, recipe_id: d.id, path: d.path, title: d.title, servings: lr.base_servings ? +(lr.base_servings * now).toFixed(2) : null,
        base_servings: lr.base_servings, factor: +now.toFixed(4), action: 'raise', present, parent: null, needs_servings: false, lines: [], _lr: lr.id };
      recipes.push(entry);
      let k = 0;
      for (const it of [...s.items.values()].filter((i) => i.list_id === list.id && !i.gone && i.sources.some((x) => x.list_recipe_id === lr.id))) {
        touched[it.id] = it.revision;
        for (const src of it.sources.filter((x) => x.list_recipe_id === lr.id)) {
          ensureBase(src, lr);
          k += 1;
          const delta = src.fixed || src._qty == null ? '' : amountText(src._qty * factor, src._unit) || '';
          const after = it.removed ? it.display_text : it.checked ? (delta ? amountText(null, '', `${delta} ${it.name}`) : it.display_text) : amountText(null, '', [sumAmounts([it.amount_text, delta]), it.name].filter(Boolean).join(' '));
          entry.lines.push({
            id: `r${idx}-s${k}`, name: src.name, food_key: it.food_key, amount_text: delta, note: src.note, aisle: it.aisle, aisle_source: 'list',
            optional: false, fixed: !!src.fixed, staple: false, selected: !it.removed,
            effect: it.removed ? 'removed' : it.checked ? (delta ? 'extra' : 'unchanged') : 'merge', item_id: it.id,
            before_text: it.display_text, after_text: it.override_text || after, apart: it.apart, question_id: null, with: [], reference: null,
          });
        }
      }
      return null;
    }
    const entry = { index: idx, recipe_id: d.id, path: d.path, title: d.title, servings: servings == null ? null : +servings.toFixed(2), base_servings: base, factor: +factor.toFixed(4),
      action: 'add', present, parent: parent == null ? null : parent, needs_servings: false, lines: [] };
    recipes.push(entry);
    const expand = (req.expand || []).map((x) => (typeof x === 'string' ? { path: x } : x));
    const subs = [];
    offersOf(s, d).forEach((o, j) => {
      const key = o.food_key || keyOf(o.name);
      const qty = o.amount == null ? null : o.fixed ? o.amount : o.amount * factor;
      const line = {
        id: `r${idx}-l${j + 1}`, name: o.name, food_key: key, amount_text: amountText(qty, o.unit) || '', note: o.note || null,
        aisle: null, aisle_source: null, optional: !!o.optional, fixed: !!o.fixed, staple: !!stapleOf(s, key), selected: false,
        effect: 'new', item_id: null, before_text: null, after_text: '', apart: null, question_id: null, with: [], reference: null,
        _qty: o.amount, _unit: o.unit || '', _offer: o, _entry: entry,
      };
      let expanded = false;
      if (o.reference) {
        const ex = expand.find((x) => x.path === o.reference.path);
        line.reference = { path: o.reference.path, title: o.reference.title, expanded: !!ex, needs_servings: !!o.reference.needs_servings };
        if (ex) {
          const sub = stub.resolve(o.reference.path);
          if (sub) {
            expanded = true;
            if (o.reference.needs_servings && ex.servings == null && ex.factor == null) subs.push({ error: err(400, 'bad_request', `say how many servings of ${o.reference.title} to add`) });
            else subs.push({ req: { servings: ex.servings, factor: ex.factor }, d: sub, parentFactor: ex.servings == null && ex.factor == null ? factor * (o.reference.factor || 1) : null });
          }
        }
      }
      line._wanted = !line.optional && !(line.staple && skip) && !expanded;
      entry.lines.push(line);
      lines.push(line);
    });
    for (const x of subs) {
      if (x.error) return x.error;
      const e = addEntry(x.req, x.d, idx, x.parentFactor);
      if (e) return e;
    }
    return null;
  };
  const named = new Set();
  for (const req of body.recipes) {
    const d = req && stub.resolve(String(req.recipe || ''));
    if (!d) return { error: err(404, 'not_found', `no recipe ${req && req.recipe}`) };
    if (req.if_present && !['raise', 'again'].includes(req.if_present)) return { error: err(400, 'bad_request', 'if_present is raise or again') };
    if (named.has(d.id) && req.if_present !== 'again') return { error: err(400, 'bad_request', `${d.title} is named twice: send if_present "again" for a second entry`) };
    named.add(d.id);
    const e = addEntry(req, d, null, null);
    if (e) return { error: e };
  }
  // per food, in the order the foods first appear: the line they end on, its question
  const questions = [];
  const foods = [...new Set(lines.map((l) => l.food_key))];
  for (const key of foods) {
    const all = lines.filter((l) => l.food_key === key);
    const target = targetOf(s, list, key);
    if (target.item) touched[target.item.id] = target.item.revision;
    const aisle = target.item ? { name: target.item.aisle, source: 'list' } : previewAisle(s, key, all[0]._offer);
    if (aisle.source === 'ai' && !s.foodAisles.has(key)) learned.aisles.push({ food_key: key, aisle: aisle.name });
    for (const l of all) l.selected = l._wanted && target.effect !== 'removed';
    const chosen = all.filter((l) => l.selected);
    const name = target.item ? target.item.name : all[0].name;
    const sumWith = (set) => {
      const before = target.effect === 'merge' || target.effect === 'removed' ? target.item.amount_text : null;
      return sumAmounts([before, ...set.map((l) => l.amount_text)]);
    };
    const textOf = (amount) => (target.item && target.item.override_text && target.effect === 'merge' ? target.item.override_text : amountText(null, '', [amount, name].filter(Boolean).join(' ')));
    const after = sumWith(chosen);
    const asks = all.find((l) => l._offer.suggestion || l._offer.ask);
    let qid = null;
    if (chosen.length && /\+/.test(after || '') && asks && !(target.item && target.item.override_text) && target.effect !== 'removed') {
      qid = 'q' + (questions.length + 1);
      const before = target.effect === 'merge' ? target.item.amount_text : null;
      questions.push({ id: qid, food_key: key, name, kind: asks._offer.kind || 'conversion', amounts: [before, ...chosen.map((l) => l.amount_text)].filter(Boolean),
        suggestion: asks._offer.suggestion ? { text: asks._offer.suggestion.text, source: asks._offer.suggestion.source || 'known' } : null, line_ids: chosen.map((l) => l.id) });
    }
    for (const l of all) {
      const amount = l.selected ? after : sumWith([...chosen, l]);
      Object.assign(l, {
        aisle: aisle.name, aisle_source: aisle.source, effect: target.effect, item_id: target.item ? target.item.id : null,
        before_text: target.item ? target.item.display_text : null, after_text: textOf(amount),
        apart: /\+/.test(amount || '') ? (l._offer.apart || all.map((x) => x._offer.apart).find(Boolean) || 'needs_conversion') : null,
        question_id: l.selected ? qid : null,
        with: all.filter((o) => o.id !== l.id && (o.selected || !l.selected)).map((o) => o.id),
      });
      // as the server: every line of a staple while staples are skipped (an optional one, a removed one too)
      if (l.staple && skip) skipped.push({ line_id: l.id, food_key: key, name: l.name, amount_text: l.amount_text });
    }
  }
  // the AI still being asked (stub.shopSuggesting), or its answers once it is done
  let suggesting = false;
  const sg = s.suggest;
  if (sg && sg.left > 0) { if (asked) sg.left -= 1; suggesting = true; } else if (sg) {
    for (const l of lines) {
      const a = (sg.aisles || {})[l.food_key];
      if (!a || l.aisle_source !== 'none') continue;
      l.aisle = a; l.aisle_source = 'ai';
      if (!learned.aisles.some((x) => x.food_key === l.food_key)) learned.aisles.push({ food_key: l.food_key, aisle: a });
    }
    for (const q of questions) {
      const t = (sg.suggestions || {})[q.food_key];
      if (t && !q.suggestion) q.suggestion = { text: t, source: 'ai' };
    }
  }
  const shape = shapeOf(body);
  // the staples and the skip setting in force are part of the digest, as on the server
  const staples = stapleDigest(s, skip);
  const token = 'sp1.' + Buffer.from(JSON.stringify({ n: ++s.previews, list: list.id, touched, shape, learned, staples })).toString('base64url');
  return { out: {
    preview_token: token, expires_at: '2026-12-12T09:15:00Z',
    list: { id: list.id, name: list.name, revision: list.revision },
    recipes, questions, skipped_staples: skipped, learned,
    suggesting, skip_staples_default: s.skip_staples,
  } };
}

/** What of a request the token covers: its recipes or plan, and `skip_staples`. */
const shapeOf = (body) => JSON.stringify({ recipes: body.recipes, plan: body.plan, skip_staples: body.skip_staples });

/** The preview as sent: without the stub-only fields. */
function previewOut(p) {
  const o = JSON.parse(JSON.stringify(p, (k, v) => (k.startsWith('_') ? undefined : v)));
  return o;
}

/**
 * Has something the preview showed changed since (or does the stub's switch say it expired)? A
 * tick does not spoil a token; a change to a line it touched, the request or `learned` does.
 */
function expired(s, list, token, body, plan = undefined) {
  if (s.expire > 0) { s.expire -= 1; return true; }
  let t;
  try { t = JSON.parse(Buffer.from(String(token || '').replace(/^sp1\./, ''), 'base64url').toString()); } catch { return true; }
  if (!t || t.list !== list.id) return true;
  if (t.shape !== shapeOf(body)) return true;
  if (t.plan !== plan) return true;
  if (JSON.stringify(t.learned) !== JSON.stringify(body.learned || { aisles: [], conversions: [] })) return true;
  if (t.staples !== stapleDigest(s, body.skip_staples === undefined ? s.skip_staples : !!body.skip_staples)) return true;
  return Object.entries(t.touched || {}).some(([id, rev]) => { const it = s.items.get(id); return !it || it.gone || it.revision !== rev; });
}

/** Ensure a recipe source knows its unscaled amount (seeded sources only have their text). */
function ensureBase(src, lr) {
  if (src._qty !== undefined) return;
  const p = parseAmount(src.amount_text);
  src._qty = p.qty == null ? null : (src.fixed ? p.qty : p.qty / (lr ? lr.scale_factor || 1 : 1));
  src._unit = [p.unit, p.tail].filter(Boolean).join(' ');
}

/** Work a line's amount out again from its sources (after a rescale, a removed recipe, a refresh). */
function recompute(s, list, it) {
  const lrs = listRecipes(s, list);
  const parts = it.sources.map((src) => {
    if (src.kind !== 'recipe') return src.amount_text;
    const lr = lrs.find((x) => x.id === src.list_recipe_id);
    ensureBase(src, lr);
    if (src._qty == null) return src.amount_text;
    const share = src.fixed ? src._qty : src._qty * (lr ? lr.scale_factor : 1);
    src.amount_text = amountText(share, src._unit) || '';
    return src.amount_text;
  });
  const now = sumAmounts(parts) || '';
  if (it.checked) {
    if (now !== it.bought_text) it.bought_note = now ? `bought ${it.bought_text || it.amount_text}, now needed ${now}` : 'no longer needed';
    it.amount_text = now;
  } else {
    it.amount_text = now;
    if (!/\+/.test(now)) { it.apart = null; it.question = null; }
  }
  if (it.override_text) it.calculated_text = amountText(null, '', [now, it.name].filter(Boolean).join(' '));
  it.display_text = displayOf(it);
  it.revision += 1;
}

/** Take the shares of these entries off the lines: lines left without a source go, unless ticked or changed by hand. */
function dropShares(s, list, ids) {
  for (const it of itemsOf(s, list)) {
    const before = it.sources.length;
    it.sources = it.sources.filter((src) => !ids.includes(src.list_recipe_id));
    if (it.sources.length === before) continue;
    if (!it.sources.length) {
      if (it.checked || it.override_text) { it.sources.push({ id: nextId(s, 'src'), kind: 'hand', list_recipe_id: null, recipe_title: null, amount_text: it.amount_text, name: it.name, note: null, raw_text: it.display_text, fixed: false }); it.revision += 1; }
      else it.gone = true;
      continue;
    }
    recompute(s, list, it);
  }
}

/** Remember the aisle a new line got (by rule or from the AI) for later lists. */
function learnAisle(s, key, name, source) {
  if (!key || s.foodAisles.has(key) || !['rule', 'ai'].includes(source)) return;
  s.foodAisles.set(key, name); s.foodSource.set(key, source);
}

/**
 * Put a preview's chosen lines on the list for one added entry (the commit and a refresh).
 * Returns the lines left out because their food's line was removed (`skipped`).
 */
function applyLines(s, list, entry, lr, opts) {
  const { exclude = [], include = [], answers = {}, questions = [], actor } = opts;
  const out = [];
  for (const line of entry.lines) {
    if (line.reference && line.reference.expanded) continue;
    const chosen = (line.selected && !exclude.includes(line.id)) || include.includes(line.id);
    if (!chosen) {
      if (line.staple && line._wanted === false && !line.optional) (s.skipped.get(list.id) || s.skipped.set(list.id, []).get(list.id)).push({ food_key: line.food_key, name: line.name, amount_text: line.amount_text, list_recipe_id: lr.id });
      if (line.effect === 'removed' && line._wanted) out.push({ line_id: line.id, item_id: line.item_id, reason: 'removed' });
      continue;
    }
    const src = { id: nextId(s, 'src'), kind: 'recipe', list_recipe_id: lr.id, recipe_title: lr.recipe_title, amount_text: line.amount_text, name: line.name, note: line.note, raw_text: null, fixed: line.fixed, _qty: line._qty, _unit: line._unit };
    // an included line of a removed food brings the removed line back
    if (line.effect === 'removed') { const back = s.items.get(line.item_id); if (back && back.removed && !itemsOf(s, list).some((i) => i.food_key === line.food_key && !i.checked)) { back.removed = false; back.revision += 1; } }
    const open = itemsOf(s, list).find((i) => i.food_key === line.food_key && !i.checked && line.food_key);
    if (open) {
      open.sources.push(src);
      open.amount_text = sumAmounts([open.amount_text, line.amount_text]) || '';
      if (/\+/.test(open.amount_text)) {
        open.apart = line.apart || 'needs_conversion';
        const q = questions.find((x) => x.id === line.question_id);
        const a = q && answers[q.id];
        if (a && a.use === 'suggestion' && q.suggestion) { open.calculated_text = amountText(null, '', [open.amount_text, open.name].join(' ')); open.override_text = q.suggestion.text; open.question = null; }
        else if (a && a.use === 'text' && String(a.text || '').trim()) { open.calculated_text = amountText(null, '', [open.amount_text, open.name].join(' ')); open.override_text = String(a.text).trim(); open.question = null; }
        else if (q && (!a || a.use !== 'apart')) open.question = { id: open.id, amounts: q.amounts, suggestion: q.suggestion ? { text: q.suggestion.text } : null };
        else open.question = null;
      }
      open.display_text = displayOf(open);
      open.revision += 1;
      if (!lr.item_ids.includes(open.id)) lr.item_ids.push(open.id);
      continue;
    }
    const ticked = itemsOf(s, list).find((i) => i.food_key === line.food_key && i.checked && line.food_key);
    const aisle = aisleByName(s, line.aisle) || otherAisle(s);
    learnAisle(s, line.food_key, aisle.name, line.aisle_source);
    const it = makeItem(s, list, { name: line.name, food_key: line.food_key, amount_text: sumAmounts([line.amount_text]) || '', aisle_id: aisle.id, extra_of: ticked ? ticked.id : null, sources: [] }, actor);
    it.sources = [src];
    s.items.set(it.id, it);
    lr.item_ids.push(it.id);
  }
  return out;
}

function commitAdd(stub, s, list, body, actor) {
  if (!body.preview_token) return err(400, 'bad_request', 'send the preview_token of a preview');
  const built = buildPreview(stub, s, list, body);
  if (built.error) return built.error;
  if (expired(s, list, body.preview_token, body)) {
    return err(409, 'preview_expired', 'the list, a recipe or the staples changed since the preview; check the fresh preview and commit again', { reason: 'changed', preview: previewOut(built.out) });
  }
  const p = built.out;
  const known = new Set(p.recipes.filter((r) => r.action === 'add').flatMap((r) => r.lines.map((l) => l.id)));
  for (const id of [...(body.exclude || []), ...(body.include || [])]) if (!known.has(id)) return err(400, 'bad_request', `${JSON.stringify(id)} is not a line of the preview (lines of a raise cannot be excluded or included)`);
  for (const k of Object.keys(body.answers || {})) if (!p.questions.some((q) => q.id === k)) return err(400, 'bad_request', `the preview asked no question ${JSON.stringify(k)}`);
  if (p.recipes.some((r) => r.needs_servings)) return err(400, 'bad_request', 'say how many servings of the expanded recipe to add');
  // what the preview learned (an aisle the AI gave) is stored with the commit
  for (const a of (body.learned && body.learned.aisles) || []) { s.foodAisles.set(a.food_key, a.aisle); s.foodSource.set(a.food_key, 'ai'); }
  stub.shopCommits = (stub.shopCommits || 0) + 1;
  const { added, raised, skipped } = applyAdds(s, list, p, body, actor);
  list.revision += 1;
  return { status: 200, body: { detail: detail(s, list), added, raised, skipped, change: touch(s, list) } };
}

/**
 * Write the entries of a preview (`p.recipes`): a raise rescales the entry there, an add makes a
 * new one with its chosen lines. `mark(entry, lr)` may add to a new entry (the plan's fields).
 */
function applyAdds(s, list, p, body, actor, mark = null) {
  const added = [], raised = [], skipped = [], made = [];
  for (const entry of p.recipes) {
    if (entry.action === 'raise') {
      // the entry and its sub-recipes follow the new factor
      const lr = listRecipes(s, list).find((x) => x.id === entry._lr);
      scaleEntry(s, list, lr, entry.factor);
      made[entry.index] = lr;
      raised.push(lr.id);
      continue;
    }
    const lr = { id: nextId(s, 'lr'), recipe_id: entry.recipe_id, recipe_title: entry.title, recipe_exists: true, recipe_changed: false,
      servings: entry.servings, base_servings: entry.base_servings, scale_factor: entry.factor,
      parent_id: entry.parent != null ? made[entry.parent].id : null, item_ids: [], added_by: actor || 'alice', added_at: AT,
      plan_entry_id: null, plan_day: null, plan_factor: null };
    if (mark) mark(entry, lr);
    if (!s.recipes.has(list.id)) s.recipes.set(list.id, []);
    s.recipes.get(list.id).push(lr);
    made[entry.index] = lr;
    added.push(lr.id);
    skipped.push(...applyLines(s, list, entry, lr, { exclude: body.exclude, include: body.include, answers: body.answers || {}, questions: p.questions, actor }));
  }
  return { added, raised, skipped };
}

/** Give an entry a new factor; its sub-recipes follow by the same ratio, and every line it has a share in. */
function scaleEntry(s, list, lr, factor) {
  const all = listRecipes(s, list);
  const ratio = factor / (lr.scale_factor || 1);
  const ids = [lr.id, ...all.filter((x) => x.parent_id === lr.id).map((x) => x.id)];
  for (const it of itemsOf(s, list)) for (const src of it.sources) { const owner = all.find((x) => x.id === src.list_recipe_id); if (owner && ids.includes(owner.id)) ensureBase(src, owner); }
  for (const x of all) {
    if (!ids.includes(x.id)) continue;
    x.scale_factor = +(x.scale_factor * ratio).toFixed(4);
    x.servings = x.base_servings ? +(x.base_servings * x.scale_factor).toFixed(2) : null;
  }
  for (const it of itemsOf(s, list)) if (it.sources.some((src) => ids.includes(src.list_recipe_id))) recompute(s, list, it);
  return ids;
}

function rescale(s, list, lr, body) {
  const c = stale(body, list); if (c) return c;
  let factor;
  if (body.servings != null) {
    if (!(Number(body.servings) > 0) || !lr.base_servings) return err(400, 'bad_request', 'servings must be above 0, for a recipe with numeric servings');
    factor = Number(body.servings) / lr.base_servings;
  } else if (body.factor != null) {
    if (!(Number(body.factor) > 0)) return err(400, 'bad_request', 'the factor must be above 0');
    factor = Number(body.factor);
  } else return err(400, 'bad_request', 'send servings or factor');
  const ids = scaleEntry(s, list, lr, factor);
  list.revision += 1;
  return { status: 200, body: { detail: detail(s, list), rescaled: ids, change: touch(s, list) } };
}

/**
 * Take off the list every recipe (with its sub-recipes) that no live line, open or ticked, belongs
 * to, as the server does after a clear or a delete; a removed line left with no source goes for
 * good. The ids of the recipes taken off.
 */
function pruneRecipes(s, list) {
  const all = listRecipes(s, list);
  const live = itemsOf(s, list);
  const owns = (id) => live.some((it) => it.sources.some((src) => src.list_recipe_id === id) || (all.find((x) => x.id === id) || { item_ids: [] }).item_ids.includes(it.id));
  const gone = [];
  for (const top of all.filter((x) => !x.parent_id || !all.some((p) => p.id === x.parent_id))) {
    const family = [top.id, ...all.filter((x) => x.parent_id === top.id).map((x) => x.id)];
    if (!family.some(owns)) gone.push(...family);
  }
  if (!gone.length) return [];
  // a recipe of the plan that leaves this way stays off at the next Update (MEAL_PLAN.md section 5)
  for (const x of all) if (gone.includes(x.id) && !x.parent_id && x.plan_entry_id) declinedOf(s, list).set(x.plan_entry_id, 'emptied');
  for (const it of s.items.values()) {
    if (it.list_id !== list.id || !it.removed || it.gone || !it.sources.some((src) => gone.includes(src.list_recipe_id))) continue;
    it.sources = it.sources.filter((src) => !gone.includes(src.list_recipe_id));
    if (!it.sources.length) it.gone = true;
  }
  s.recipes.set(list.id, all.filter((x) => !gone.includes(x.id)));
  s.skipped.set(list.id, (s.skipped.get(list.id) || []).filter((x) => !gone.includes(x.list_recipe_id)));
  return gone;
}

function removeRecipe(s, list, lr, u) {
  const rev = u.searchParams.get('expected_revision');
  const c = stale(rev == null ? null : { expected_revision: Number(rev) }, list); if (c) return c;
  const all = listRecipes(s, list);
  const ids = [lr.id, ...all.filter((x) => x.parent_id === lr.id).map((x) => x.id)];
  dropShares(s, list, ids);
  s.recipes.set(list.id, all.filter((x) => !ids.includes(x.id)));
  s.skipped.set(list.id, (s.skipped.get(list.id) || []).filter((x) => !ids.includes(x.list_recipe_id)));
  // a recipe of the plan taken off by a person stays off at the next Update
  if (!lr.parent_id && lr.plan_entry_id) declinedOf(s, list).set(lr.plan_entry_id, 'removed');
  list.revision += 1;
  return { status: 200, body: { detail: detail(s, list), removed: ids, change: touch(s, list) } };
}

function refreshRecipe(stub, s, list, lr, body, actor) {
  const c = stale(body, list); if (c) return c;
  const d = stub.resolve(lr.recipe_id);
  if (!d) return err(404, 'not_found', 'the recipe is no longer in the collection');
  dropShares(s, list, [lr.id]);
  lr.item_ids = [];
  s.skipped.set(list.id, (s.skipped.get(list.id) || []).filter((x) => x.list_recipe_id !== lr.id));
  const req = lr.base_servings && lr.servings ? { recipe: d.id, servings: lr.servings, if_present: 'again' } : { recipe: d.id, factor: lr.scale_factor, if_present: 'again' };
  // the recipe's current lines at the same servings, as a preview would offer them (a fresh entry's shape)
  const built = buildPreview(stub, s, list, { recipes: [req] });
  if (built.error) return built.error;
  const skipped = applyLines(s, list, built.out.recipes[0], lr, { questions: built.out.questions, actor });
  lr.recipe_changed = false;
  lr.recipe_title = d.title;
  list.revision += 1;
  return { status: 200, body: { detail: detail(s, list), skipped, change: touch(s, list) } };
}

// ---- from the meal plan (docs/SHOPPING_API.md "From the meal plan") -----------------------------
//
// The body has `plan: { from, to, restore, shelf }` in place of `recipes`. The recipe entries of the
// days, and with `shelf` those of the shelf after them, come from stub-meal-plan.cjs
// (`stub.planState()`); a ticked entry (`done_at`) is never added nor rescaled: on the list it is
// kept as it is (`keep`, `why: 'cooked'`), else skipped (`why: 'cooked'`), and it does not count
// towards the 60. A recipe built from the shelf has a `plan_entry_id` and no `plan_day`; a build
// without `shelf` leaves it alone. Each list remembers which of its recipes
// belong to which entry (`plan_entry_id`, `plan_day`, `plan_factor`) and which entries stay off
// (`declined`: 'removed' by "Remove recipe", 'emptied' when the recipe left the list by itself).
// What Update does follows the table of that section; the preview is the add of the arriving
// entries computed on a copy of the list after the removals and rescales, with `plan.entries`
// and `plan.removes`. Simpler than the server: `removes` compares each touched line's text before
// and after; the digest covers the plan's entries, the recipes on the list it looks at, the
// declined entries and the lines it touches, but not the revisions of the recipes.

const PLAN_DAYS = 31;
const PLAN_RECIPES = 60;
const dayOk = (d) => typeof d === 'string' && /^\d{4}-\d{2}-\d{2}$/.test(d) && new Date(d + 'T00:00:00Z').toISOString().slice(0, 10) === d;
const declinedOf = (s, list) => s.declined.get(list.id) || s.declined.set(list.id, new Map()).get(list.id);
const planOrder = (a, b) => (a.day == null) - (b.day == null) || (a.day < b.day ? -1 : a.day > b.day ? 1 : 0) || a.position - b.position || String(a.added_at).localeCompare(String(b.added_at)) || a.id.localeCompare(b.id);
const sameFactor = (a, b) => Math.abs(a - b) <= 1e-9 * Math.max(Math.abs(a), Math.abs(b), 1);

/** Does a live line of this recipe on the list (or of its sub-recipes) stand ticked? */
function hasTicked(s, list, lr) {
  const ids = [lr.id, ...listRecipes(s, list).filter((x) => x.parent_id === lr.id).map((x) => x.id)];
  return itemsOf(s, list).some((i) => i.checked && i.sources.some((src) => ids.includes(src.list_recipe_id)));
}

/** A copy of the shopping state a preview may change (lines and recipes; the rest is shared). */
function scratch(s) {
  const c = { ...s, items: new Map(), recipes: new Map(), skipped: new Map() };
  for (const [k, v] of s.items) c.items.set(k, { ...clone(v), sources: v.sources.map((x) => ({ ...x })) });
  for (const [k, v] of s.recipes) c.recipes.set(k, v.map((x) => ({ ...clone(x) })));
  for (const [k, v] of s.skipped) c.skipped.set(k, clone(v));
  return c;
}

/**
 * Work out an Update from the plan (`asked`: for POST …/preview). Returns `{ out, net, digest }`
 * or `{ error }`; `out` carries stub-only fields the commit uses.
 */
function planBuild(stub, s, list, body, asked = false) {
  const plan = body.plan;
  if (body.recipes !== undefined) return { error: err(400, 'bad_request', 'send `plan` or `recipes`, not both') };
  if (!plan || typeof plan !== 'object') return { error: err(400, 'bad_request', '`plan` must be an object') };
  if (!dayOk(plan.from)) return { error: err(400, 'bad_request', '`plan.from` must be a day (YYYY-MM-DD)') };
  if (!dayOk(plan.to)) return { error: err(400, 'bad_request', '`plan.to` must be a day (YYYY-MM-DD)') };
  if (plan.to < plan.from) return { error: err(400, 'bad_request', '`plan.to` is before `plan.from`') };
  const days = Math.round((Date.parse(plan.to) - Date.parse(plan.from)) / 86400000) + 1;
  if (days > PLAN_DAYS) return { error: err(400, 'bad_request', `a shopping list is built from at most ${PLAN_DAYS} days of the plan; this range has ${days}`, { reason: 'too_many_days', days, limit: PLAN_DAYS }) };
  if (!stub.mealPlan().enabled) return { error: err(403, 'feature_off', 'this feature is switched off on this server: the meal plan (setting meal_plan.enabled)', { feature: 'meal_plan' }) };
  const P = stub.planState();
  const all = [...P.entries.values()];
  const shelf = plan.shelf === true;
  const built = (day) => (day == null ? shelf : day >= plan.from && day <= plan.to);
  const wanted = all.filter((e) => !e.removed_at && e.kind === 'recipe' && built(e.day)).sort(planOrder);
  const open = wanted.filter((e) => !e.done_at).length;
  if (open > PLAN_RECIPES) {
    const where = shelf ? 'these days and the shelf hold' : 'these days hold';
    return { error: err(400, 'bad_request', `a shopping list is built from at most ${PLAN_RECIPES} planned recipes; ${where} ${open}`, { reason: 'too_many_recipes', recipes: open, limit: PLAN_RECIPES, shelf }) };
  }
  const restore = new Set((plan.restore || []).map(String));
  const declined = declinedOf(s, list);
  const managed = listRecipes(s, list).filter((r) => !r.parent_id && r.plan_entry_id);
  const byHand = new Set(listRecipes(s, list).filter((r) => !r.parent_id && !r.plan_entry_id).map((r) => r.recipe_id));
  const live = (id) => { const d = stub.resolve(id); return d && !stub.hidden.has(d.id) ? d : null; };
  const net = { rows: [], removes: [], rescales: [], marks: [], adds: [], restored: [] };
  for (const e of wanted) {
    const d = live(e.recipe_id);
    const row = { entry: e.id, day: e.day, recipe: e.recipe_id, title: d ? d.title : e.recipe_title, servings: e.servings, factor: e.factor,
      action: '', why: null, index: null, list_recipe_id: null, recipe_deleted: !d, recipe_changed: false, also_by_hand: byHand.has(e.recipe_id) };
    const lr = managed.find((r) => r.plan_entry_id === e.id);
    if (e.done_at) {
      // cooked: kept as it is when on the list, never added
      row.action = lr ? 'keep' : 'skipped'; row.why = 'cooked';
      if (lr) { row.list_recipe_id = lr.id; row.title = lr.recipe_title; if (lr.plan_day !== e.day) net.marks.push({ lr: lr.id, day: e.day, factor: lr.plan_factor ?? lr.scale_factor }); }
    } else if (lr) {
      row.list_recipe_id = lr.id; row.title = lr.recipe_title;
      row.recipe_deleted = !live(lr.recipe_id); row.recipe_changed = !!lr.recipe_changed;
      const last = lr.plan_factor ?? lr.scale_factor;
      if (sameFactor(e.factor, last)) {
        row.action = 'keep';
        if (lr.plan_day !== e.day) net.marks.push({ lr: lr.id, day: e.day, factor: e.factor });
      } else {
        row.action = 'rescale';
        net.rescales.push({ lr: lr.id, factor: Math.min(20, Math.max(0.05, lr.scale_factor + (e.factor - last))), plan: e.factor });
        net.marks.push({ lr: lr.id, day: e.day, factor: e.factor });
      }
    } else if (declined.has(e.id) && !restore.has(e.id)) {
      row.action = 'declined'; row.why = declined.get(e.id);
    } else if (!d) {
      row.action = 'skipped'; row.why = 'deleted';
    } else {
      row.action = 'add'; row.index = net.adds.length;
      net.adds.push(e);
      if (declined.has(e.id)) net.restored.push(e.id);
    }
    net.rows.push(row);
  }
  // the recipes on the list whose entry left these days
  const ids = new Set(wanted.map((e) => e.id));
  const left = managed.filter((r) => !ids.has(r.plan_entry_id) && built(r.plan_day ?? null))
    .sort((a, b) => (a.plan_day == null) - (b.plan_day == null) || (a.plan_day < b.plan_day ? -1 : a.plan_day > b.plan_day ? 1 : 0) || String(a.added_at).localeCompare(String(b.added_at)) || a.id.localeCompare(b.id));
  for (const lr of left) {
    const o = P.entries.get(lr.plan_entry_id);
    const other = o && !o.removed_at && o.kind === 'recipe' ? o : null;
    const row = { entry: lr.plan_entry_id, day: other ? other.day : null, recipe: lr.recipe_id, title: lr.recipe_title, servings: lr.servings, factor: lr.scale_factor,
      action: 'remove', why: null, index: null, list_recipe_id: lr.id, recipe_deleted: !live(lr.recipe_id), recipe_changed: !!lr.recipe_changed, also_by_hand: false };
    if (other && hasTicked(s, list, lr)) { row.action = 'keep'; row.why = 'partly_bought'; net.marks.push({ lr: lr.id, day: other.day, factor: lr.plan_factor ?? lr.scale_factor }); }
    else { row.why = other ? 'moved' : 'not_planned'; net.removes.push(lr.id); }
    net.rows.push(row);
  }
  // the list after the removals and rescales, and the add of the arriving entries on it
  const after = scratch(s);
  const gone = net.removes.flatMap((id) => [id, ...listRecipes(after, list).filter((x) => x.parent_id === id).map((x) => x.id)]);
  const moved = [...gone, ...net.rescales.map((x) => x.lr)];
  const touchedIds = itemsOf(s, list).filter((i) => i.sources.some((src) => moved.includes(src.list_recipe_id))).map((i) => i.id);
  dropShares(after, list, gone);
  after.recipes.set(list.id, listRecipes(after, list).filter((x) => !gone.includes(x.id)));
  after.skipped.set(list.id, (after.skipped.get(list.id) || []).filter((x) => !gone.includes(x.list_recipe_id)));
  for (const r of net.rescales) scaleEntry(after, list, listRecipes(after, list).find((x) => x.id === r.lr), r.factor);
  const req = { recipes: net.adds.map((e) => (e.servings != null && e.base_servings ? { recipe: e.recipe_id, servings: e.servings, if_present: 'again' } : { recipe: e.recipe_id, factor: e.factor, if_present: 'again' })) };
  if (body.skip_staples !== undefined) req.skip_staples = body.skip_staples;
  let out;
  if (req.recipes.length) {
    const built = buildPreview(stub, after, list, req, asked);
    if (built.error) return built;
    out = built.out;
  } else {
    // nothing arrives: an empty add, with what every preview carries
    out = { preview_token: '', expires_at: '2026-12-12T09:15:00Z', list: { id: list.id, name: list.name, revision: list.revision }, recipes: [], questions: [], skipped_staples: [],
      learned: { aisles: [], conversions: [] }, suggesting: false, skip_staples_default: s.skip_staples };
  }
  for (const r of out.recipes) r.present = null;
  const joined = new Set(out.recipes.flatMap((r) => r.lines).filter((l) => l.selected && l.effect === 'merge').map((l) => l.item_id));
  const removes = [];
  for (const id of touchedIds) {
    if (joined.has(id)) continue;
    const was = s.items.get(id), now = after.items.get(id);
    const nowText = !now || now.gone || now.removed ? null : now.display_text;
    if (nowText !== was.display_text) removes.push({ item: id, name: was.name, before: was.display_text, after: nowText });
  }
  out.plan = { from: plan.from, to: plan.to, entries: net.rows, removes };
  // the token: the add's lines (their revisions on the list as it is), the request and the plan's part
  const touched = {};
  for (const l of out.recipes.flatMap((r) => r.lines)) if (l.item_id && s.items.has(l.item_id)) touched[l.item_id] = s.items.get(l.item_id).revision;
  for (const id of touchedIds) touched[id] = s.items.get(id).revision;
  const digest = JSON.stringify({
    shelf,
    wanted: wanted.map((e) => [e.id, e.revision, e.day, e.recipe_id, e.factor, !!e.done_at, !!live(e.recipe_id)]),
    present: managed.filter((r) => net.rows.some((x) => x.list_recipe_id === r.id)).map((r) => [r.id, r.plan_day, r.plan_factor, r.scale_factor, hasTicked(s, list, r)]),
    declined: [...declined.entries()].sort(),
  });
  const skip = body.skip_staples === undefined ? s.skip_staples : !!body.skip_staples;
  out.preview_token = 'sp1.' + Buffer.from(JSON.stringify({ n: ++s.previews, list: list.id, touched, shape: shapeOf(body), plan: digest, learned: out.learned, staples: stapleDigest(s, skip) })).toString('base64url');
  return { out, net, digest };
}

/** The commit of an Update from the plan: one net change, written once (nothing when it changes nothing). */
function planCommit(stub, s, list, body, actor) {
  if (!body.preview_token) return err(400, 'bad_request', 'send the preview_token of a preview');
  const built = planBuild(stub, s, list, body);
  if (built.error) return built.error;
  if (expired(s, list, body.preview_token, body, built.digest)) {
    return err(409, 'preview_expired', 'the list, the plan, a recipe or the staples changed since the preview; check the fresh preview and commit again', { reason: 'changed', preview: previewOut(built.out) });
  }
  const p = built.out, net = built.net;
  const known = new Set(p.recipes.flatMap((r) => r.lines.map((l) => l.id)));
  for (const id of [...(body.exclude || []), ...(body.include || [])]) if (!known.has(id)) return err(400, 'bad_request', `${JSON.stringify(id)} is not a line of the preview`);
  for (const k of Object.keys(body.answers || {})) if (!p.questions.some((q) => q.id === k)) return err(400, 'bad_request', `the preview asked no question ${JSON.stringify(k)}`);
  stub.shopCommits = (stub.shopCommits || 0) + 1;
  if (!net.removes.length && !net.rescales.length && !net.marks.length && !net.adds.length && !net.restored.length) {
    return { status: 200, body: { detail: detail(s, list), added: [], raised: [], removed: [], rescaled: [], skipped: [], change: list.change } };
  }
  for (const a of (body.learned && body.learned.aisles) || []) { s.foodAisles.set(a.food_key, a.aisle); s.foodSource.set(a.food_key, 'ai'); }
  // 1. the recipes that leave (not declined: the plan took them off)
  const all = listRecipes(s, list);
  const removed = net.removes.flatMap((id) => [id, ...all.filter((x) => x.parent_id === id).map((x) => x.id)]);
  dropShares(s, list, removed);
  s.recipes.set(list.id, all.filter((x) => !removed.includes(x.id)));
  s.skipped.set(list.id, (s.skipped.get(list.id) || []).filter((x) => !removed.includes(x.list_recipe_id)));
  // 2. the rescales, and the day and factor of the recipes that stay
  const rescaled = [];
  for (const r of net.rescales) rescaled.push(...scaleEntry(s, list, listRecipes(s, list).find((x) => x.id === r.lr), r.factor));
  for (const m of net.marks) { const lr = listRecipes(s, list).find((x) => x.id === m.lr); lr.plan_day = m.day; lr.plan_factor = m.factor; }
  // 3. the recipes that arrive
  const byIndex = new Map(net.rows.filter((r) => r.action === 'add').map((r) => [r.index, r]));
  const { added, skipped } = applyAdds(s, list, p, body, actor, (entry, lr) => {
    const row = byIndex.get(entry.index);
    const e = net.adds[entry.index];
    lr.plan_entry_id = row.entry; lr.plan_day = row.day; lr.plan_factor = e.factor;
  });
  for (const id of net.restored) declinedOf(s, list).delete(id);
  list.revision += 1;
  return { status: 200, body: { detail: detail(s, list), added, raised: [], removed, rescaled, skipped, change: touch(s, list) } };
}

/** GET /api/shopping/foods: every food with a learned aisle, by name. */
function foodsBody(s) {
  const foods = [...s.foodAisles.keys()].map((k) => {
    const nameOf = s.foodNames.get(k) || ([...s.items.values()].filter((i) => i.food_key === k).pop() || {}).name || k;
    return { food_key: k, name: nameOf, aisle: s.foodAisles.get(k), source: s.foodSource.get(k) || 'rule' };
  });
  foods.sort((a, b) => a.name.localeCompare(b.name));
  return { foods };
}

/**
 * Answer a request under /api/shopping/ (the gate has let it through).
 * @returns {{ status, body }}
 */
function route(stub, method, u, body, actor, entry) {
  const p = u.pathname;
  if (!stub.shopping().enabled) return err(403, 'feature_off', 'this feature is switched off on this server: shopping lists (setting shopping.enabled)', { feature: 'shopping' });
  const s = state(stub);
  const key = entry && entry.headers && entry.headers['idempotency-key'];
  if (key && method !== 'GET') {
    const fp = method + ' ' + p + ' ' + JSON.stringify(body);
    const seen = s.idem.get(key);
    if (seen) {
      if (seen.fp !== fp) return err(422, 'idempotency_key_reused', 'this Idempotency-Key was used for another request');
      return { status: seen.out.status, body: { ...clone(seen.out.body), replayed: true } };
    }
    const out = handle(stub, s, method, p, u, body || {}, actor);
    if (out.status < 400) s.idem.set(key, { fp, out: clone(out) });
    return out;
  }
  return handle(stub, s, method, p, u, body || {}, actor);
}

function handle(stub, s, method, p, u, body, actor) {
  let m;
  // ---- lists ----
  if (p === '/api/shopping/lists') {
    if (method === 'GET') {
      ensureDefault(s);
      const all = u.searchParams.get('archived') === 'true';
      const lists = [...s.lists.values()].filter((l) => all || !l.archived).map((l) => summary(s, l));
      return { status: 200, body: { lists, default_id: [...s.lists.values()].find((l) => l.is_default).id } };
    }
    if (method === 'POST') {
      const name = typeof body.name === 'string' ? body.name.trim() : '';
      if (!name) return err(400, 'bad_request', 'a list needs a name');
      ensureDefault(s);
      const list = makeList(s, { name });
      s.lists.set(list.id, list);
      touch(s, list);
      return { status: 201, body: summary(s, list) };
    }
  }
  if ((m = p.match(/^\/api\/shopping\/lists\/([^/]+)(\/[a-z-]+)?$/))) {
    const list = findList(s, decodeURIComponent(m[1]));
    // a list that is not there (deleted meanwhile) has no change
    if (!list && m[2] === '/changes' && method === 'GET') return { status: 200, body: { change: 0, changed: false } };
    if (!list) return err(404, 'not_found', 'no such list');
    const sub = m[2] || '';
    if (sub === '' && method === 'GET') return { status: 200, body: detail(s, list) };
    if (sub === '' && method === 'PATCH') {
      const c = stale(body, list); if (c) return c;
      if (body.archived === true && (list.is_default || body.is_default)) return err(400, 'bad_request', 'the default list cannot be archived');
      if (body.name !== undefined) {
        const name = String(body.name).trim();
        if (!name) return err(400, 'bad_request', 'a list needs a name');
        list.name = name;
      }
      if (body.is_default === true) { for (const l of s.lists.values()) l.is_default = false; list.is_default = true; list.archived = false; }
      if (body.archived !== undefined) list.archived = !!body.archived;
      if (body.store_id) list.store_id = body.store_id;
      list.revision += 1;
      touch(s, list);
      return { status: 200, body: summary(s, list) };
    }
    if (sub === '' && method === 'DELETE') {
      if (list.is_default) return err(400, 'bad_request', 'the default list cannot be deleted');
      s.lists.delete(list.id);
      for (const it of s.items.values()) if (it.list_id === list.id) it.gone = true;
      return { status: 200, body: { deleted: list.id, change: ++s.change } };
    }
    if (sub === '/changes' && method === 'GET') {
      const since = Number(u.searchParams.get('since') || 0);
      return { status: 200, body: { change: list.change, changed: list.change > since } };
    }
    if (sub === '/text' && method === 'GET') {
      const d = detail(s, list);
      let out = list.name + '\n';
      const names = [...d.aisles.map((a) => a.name).filter((n) => n !== 'Other')];
      for (const i of d.items) if (i.aisle && i.aisle !== 'Other' && !names.includes(i.aisle)) names.push(i.aisle);
      names.push('Other');
      for (const a of names) {
        const its = d.items.filter((i) => !i.checked && (i.aisle || 'Other') === a);
        if (!its.length) continue;
        out += `\n${a}\n` + its.map((i) => `- [ ] ${i.display_text}\n`).join('');
      }
      return { status: 200, body: { text: out } };
    }
    if (sub === '/items' && method === 'POST') {
      const lines = Array.isArray(body.lines) ? body.lines : typeof body.text === 'string' ? body.text.split(/\r?\n/) : null;
      if (!lines || !lines.some((l) => String(l).trim())) return err(400, 'bad_request', 'nothing to add');
      const added = [];
      for (const l of lines) { const it = addLine(s, list, l, actor); if (it && !added.includes(it)) added.push(it); }
      return { status: 200, body: { added: added.map(itemOut), change: touch(s, list) } };
    }
    if (sub === '/check' && method === 'POST') {
      const applied = [], ambiguous = [], notFound = [];
      s.dirty = false;
      if (Array.isArray(body.items)) {
        for (const x of body.items) {
          const it = s.items.get(x.id);
          if (!it || it.removed || it.gone || it.list_id !== list.id) { notFound.push(x.id); continue; }
          applied.push(setChecked(s, it, !!x.checked, actor));
        }
      } else if (Array.isArray(body.names)) {
        for (const n of body.names) {
          const hits = itemsOf(s, list).filter((i) => i.food_key === keyOf(n) || keyOf(i.name) === keyOf(n));
          if (!hits.length) notFound.push(n);
          else if (hits.length > 1) ambiguous.push({ name: n, candidates: hits.map((h) => ({ id: h.id, display_text: h.display_text })) });
          else applied.push(setChecked(s, hits[0], !!body.checked, actor));
        }
      } else return err(400, 'bad_request', 'give items or names');
      // a tick to the state a line has changes nothing: the list's newest change
      return { status: 200, body: { applied: applied.map(itemOut), ambiguous, not_found: notFound, change: s.dirty ? touch(s, list) : list.change } };
    }
    if (sub === '/preview' && method === 'POST' && body.plan !== undefined) {
      const built = planBuild(stub, s, list, body, true);
      return built.error || { status: 200, body: previewOut(built.out) };
    }
    if (sub === '/recipes' && method === 'POST' && body.plan !== undefined) return planCommit(stub, s, list, body, actor);
    if (sub === '/preview' && method === 'POST') {
      const built = buildPreview(stub, s, list, body, true);
      return built.error || { status: 200, body: previewOut(built.out) };
    }
    if (sub === '/recipes' && method === 'POST') return commitAdd(stub, s, list, body, actor);
    if (sub === '/clear-checked' && method === 'POST') {
      let n = 0;
      for (const it of itemsOf(s, list)) if (it.checked) { it.gone = true; n += 1; }
      if (!n) return { status: 200, body: { removed: 0, recipes_removed: [], change: list.change } };
      for (const lr of listRecipes(s, list)) lr.item_ids = lr.item_ids.filter((x) => { const i = s.items.get(x); return i && !i.gone; });
      const gone = pruneRecipes(s, list);
      return { status: 200, body: { removed: n, recipes_removed: gone, change: touch(s, list) } };
    }
    return err(404, 'not_found', 'no such endpoint');
  }
  if ((m = p.match(/^\/api\/shopping\/lists\/([^/]+)\/recipes\/([^/]+)(\/refresh)?$/))) {
    const list = findList(s, decodeURIComponent(m[1]));
    if (!list) return err(404, 'not_found', 'no such list');
    const lr = listRecipes(s, list).find((x) => x.id === decodeURIComponent(m[2]));
    if (!lr) return err(404, 'not_found', 'this recipe is not on the list');
    if (m[3] && method === 'POST') return refreshRecipe(stub, s, list, lr, body, actor);
    if (!m[3] && method === 'PATCH') return rescale(s, list, lr, body);
    if (!m[3] && method === 'DELETE') return removeRecipe(s, list, lr, u);
    return err(404, 'not_found', 'no such endpoint');
  }
  // ---- items ----
  if ((m = p.match(/^\/api\/shopping\/items\/([^/]+)\/restore$/)) && method === 'POST') {
    // a removed line comes back with its sources: a ticked one ticked, an open one joins the
    // open line of its food when there is one (and the answer is that line)
    const it = s.items.get(decodeURIComponent(m[1]));
    const list = it && s.lists.get(it.list_id);
    if (!it || !it.removed || it.gone || !list) return err(404, 'not_found', `no removed item ${JSON.stringify(decodeURIComponent(m[1]))}`);
    const open = !it.checked && itemsOf(s, list).find((i) => i.food_key === it.food_key && !i.checked && i.food_key);
    let back = it;
    if (open) {
      open.sources.push(...it.sources);
      open.amount_text = sumAmounts([open.amount_text, it.amount_text]) || '';
      open.display_text = displayOf(open);
      open.revision += 1;
      it.gone = true;
      back = open;
    } else { it.removed = false; it.revision += 1; }
    for (const lr of listRecipes(s, list)) if (back.sources.some((x) => x.list_recipe_id === lr.id) && !lr.item_ids.includes(back.id)) lr.item_ids.push(back.id);
    return { status: 200, body: { item: itemOut(back), change: touch(s, list) } };
  }
  if ((m = p.match(/^\/api\/shopping\/items\/([^/]+)(\/answer)?$/))) {
    const it = s.items.get(decodeURIComponent(m[1]));
    if (!it || it.removed || it.gone) return err(404, 'not_found', 'no such item');
    const list = s.lists.get(it.list_id);
    if (!m[2] && method === 'PATCH') {
      const c = stale(body, it); if (c) return c;
      if (body.reset_override === true) { it.override_text = null; it.calculated_text = null; }
      if (body.name !== undefined || body.amount !== undefined) {
        const calc = it.calculated_text || (it.amount_text ? `${it.amount_text} ${it.name}` : it.name);
        const name = body.name !== undefined ? String(body.name).trim() : it.name;
        const amount = body.amount !== undefined ? String(body.amount).trim() : it.amount_text;
        if (!name) return err(400, 'bad_request', 'a line needs a name');
        it.override_text = amount ? `${amount} ${name}` : name;
        it.calculated_text = calc;
      }
      if (body.note !== undefined) it.note = body.note ? String(body.note) : null;
      if (body.aisle_id !== undefined) {
        const a = s.aisles.find((x) => x.id === body.aisle_id);
        if (!a) return err(400, 'bad_request', 'no such aisle');
        it.aisle_id = a.id; it.aisle = a.name;
        if (it.food_key) s.foodAisles.set(it.food_key, a.name);
      }
      it.display_text = displayOf(it);
      it.revision += 1;
      return { status: 200, body: { item: itemOut(it), change: touch(s, list) } };
    }
    if (m[2] && method === 'POST') {
      const c = stale(body, it); if (c) return c;
      if (!it.question) return err(400, 'bad_request', 'this line has no question');
      const before = it.display_text;
      if (body.use === 'suggestion') {
        if (!it.question.suggestion) return err(400, 'bad_request', 'this question has no suggestion');
        it.override_text = it.question.suggestion.text; it.calculated_text = before;
      } else if (body.use === 'text') {
        const t = String(body.text || '').trim();
        if (!t) return err(400, 'bad_request', 'give the text');
        it.override_text = t; it.calculated_text = before;
      } else if (body.use !== 'apart') return err(400, 'bad_request', 'use is suggestion, apart or text');
      it.question = null;
      it.display_text = displayOf(it);
      it.revision += 1;
      return { status: 200, body: { item: itemOut(it), change: touch(s, list) } };
    }
    if (!m[2] && method === 'DELETE') {
      it.removed = true;
      for (const lr of listRecipes(s, list)) lr.item_ids = lr.item_ids.filter((x) => x !== it.id);
      const gone = pruneRecipes(s, list);
      return { status: 200, body: { removed: it.id, recipes_removed: gone, change: touch(s, list) } };
    }
  }
  // ---- staples, settings, aisles, foods ----
  if (p === '/api/shopping/staples' && method === 'GET') {
    return { status: 200, body: { skip_staples: s.skip_staples, staples: clone(s.staples), suggestions: clone(s.suggestions.filter((x) => !s.dismissed.has(x.food_key) && !s.staples.some((st) => st.food_key === x.food_key))) } };
  }
  if (p === '/api/shopping/staples/dismiss' && method === 'POST') {
    const k = keyOf(body.name);
    if (!k) return err(400, 'bad_request', 'give a name');
    s.dismissed.add(k);
    return { status: 200, body: { dismissed: k } };
  }
  if ((m = p.match(/^\/api\/shopping\/staples\/([^/]+)$/))) {
    const name = decodeURIComponent(m[1]);
    const k = keyOf(name);
    if (!k) return err(400, 'bad_request', 'give a name');
    if (method === 'PUT') {
      let st = s.staples.find((x) => x.food_key === k);
      if (!st) { st = { food_key: k, name: name.trim(), synonyms: [], running_low: false }; s.staples.push(st); }
      if (Array.isArray(body.synonyms)) st.synonyms = body.synonyms.map((x) => String(x).trim()).filter(Boolean);
      if (body.running_low !== undefined) st.running_low = !!body.running_low;
      return { status: 200, body: clone(st) };
    }
    if (method === 'DELETE') {
      const i = s.staples.findIndex((x) => x.food_key === k);
      if (i < 0) return err(404, 'not_found', 'no such staple');
      s.staples.splice(i, 1);
      return { status: 200, body: { deleted: k } };
    }
  }
  if (p === '/api/shopping/settings' && method === 'PUT') {
    if (typeof body.skip_staples !== 'boolean') return err(400, 'bad_request', 'skip_staples is true or false');
    s.skip_staples = body.skip_staples;
    return { status: 200, body: { skip_staples: s.skip_staples } };
  }
  if (p === '/api/shopping/aisles') {
    if (method === 'GET') return { status: 200, body: aislesBody(s) };
    if (method === 'PUT') {
      const storeId = body.store_id;
      if (!s.stores.some((x) => x.id === storeId)) return err(400, 'bad_request', 'no such store');
      if (!Array.isArray(body.aisles)) return err(400, 'bad_request', 'give the aisles');
      const old = s.aisles.filter((a) => a.store_id === storeId);
      const other = otherAisle(s, storeId);
      const sent = body.aisles;
      if (!sent.some((a) => a.id === other.id)) return err(400, 'bad_request', 'Other cannot be removed');
      if (sent.some((a) => a.id === other.id && a.name !== 'Other')) return err(400, 'bad_request', 'Other cannot be renamed');
      const names = sent.map((a) => keyOf(a.name));
      if (names.some((n) => !n)) return err(400, 'bad_request', 'an aisle needs a name');
      if (new Set(names).size !== names.length) return err(400, 'bad_request', 'two aisles have the same name');
      if (sent.some((a) => a.id && !old.some((o) => o.id === a.id))) return err(400, 'bad_request', 'no such aisle');
      const next = sent.map((a, i) => ({ id: a.id || nextId(s, 'aisle-new'), store_id: storeId, name: String(a.name).trim(), position: i + 1 }));
      const gone = old.filter((o) => !next.some((n) => n.id === o.id));
      const moved = new Set();
      for (const it of s.items.values()) {
        if (gone.some((g) => g.id === it.aisle_id)) { it.aisle_id = other.id; it.aisle = 'Other'; if (!it.removed && !it.gone) moved.add(it.list_id); }
        const now = next.find((n) => n.id === it.aisle_id);
        if (now) it.aisle = now.name;
      }
      s.aisles = [...s.aisles.filter((a) => a.store_id !== storeId), ...next];
      // one outbox row per list whose lines moved; a rename or a new order adds none
      for (const l of s.lists.values()) if (moved.has(l.id)) touch(s, l);
      return { status: 200, body: aislesBody(s) };
    }
  }
  if ((m = p.match(/^\/api\/shopping\/stores\/([^/]+)$/))) {
    const id = decodeURIComponent(m[1]);
    const i = s.stores.findIndex((x) => x.id === id);
    if (i < 0) return err(404, 'not_found', `no store ${JSON.stringify(id)}`);
    if (method === 'PATCH') {
      const name = typeof body.name === 'string' ? body.name.trim() : '';
      if (!name) return err(400, 'bad_request', "a store's name is empty");
      if (s.stores.some((x) => x.id !== id && x.name.toLowerCase() === name.toLowerCase())) return err(400, 'bad_request', `there is a store called ${JSON.stringify(name)} already`);
      s.stores[i].name = name;
      return { status: 200, body: aislesBody(s) };
    }
    if (method === 'DELETE') {
      if (s.stores.length === 1) return err(400, 'bad_request', 'the last store cannot be removed');
      const using = [...s.lists.values()].filter((l) => l.store_id === id || (i === 0 && !l.store_id)).map((l) => JSON.stringify(l.name)).sort();
      if (using.length) return err(400, 'bad_request', `the store is in use by the list ${using.join(', ')}: give the list another store first`);
      const gone = new Set(s.aisles.filter((a) => a.store_id === id).map((a) => a.id));
      for (const it of s.items.values()) if (gone.has(it.aisle_id)) { it.aisle_id = null; it.aisle = null; }
      s.aisles = s.aisles.filter((a) => a.store_id !== id);
      s.stores.splice(i, 1);
      return { status: 200, body: aislesBody(s) };
    }
  }
  if (p === '/api/shopping/foods' && method === 'GET') return { status: 200, body: foodsBody(s) };
  if ((m = p.match(/^\/api\/shopping\/foods\/([^/]+)\/aisle$/)) && method === 'PUT') {
    const k = keyOf(decodeURIComponent(m[1]));
    const a = aisleByName(s, body.aisle || '');
    if (!k || !a) return err(400, 'bad_request', 'give a food and a known aisle');
    s.foodAisles.set(k, a.name); s.foodSource.set(k, 'user');
    if (!s.foodNames.has(k)) s.foodNames.set(k, decodeURIComponent(m[1]).trim());
    return { status: 200, body: { food_key: k, aisle: a.name, source: 'user' } };
  }
  return err(404, 'not_found', 'no such endpoint');
}

/**
 * A list with every kind of line, for tests and screenshots: `{ shopping: ON, shoppingSeed: SAMPLE }`.
 * Groceries (default): onions kept apart with a question, garlic changed by hand, chicken with a
 * unit hint, paper towels typed by hand, a line with a reason the page does not know, a ticked
 * broth with a bought note and its extra line changed in the linked app, cream with a note; two
 * recipes (one gone from the collection) and a skipped staple. Costco run (empty) and an archived list.
 */
const ON = Object.freeze({ enabled: true, unit_hint: 'metric' });
const BC = { kind: 'recipe', list_recipe_id: 'lr-pasta', recipe_title: 'Garlic Pasta' };
const CS = { kind: 'recipe', list_recipe_id: 'lr-stew', recipe_title: 'Old Stew' };
const SAMPLE = Object.freeze({
  suggestions: [{ name: 'chicken broth', recipes: 9 }, { name: 'dried oregano', recipes: 6 }],
  staples: [
    { name: 'kosher salt', synonyms: ['salt'], running_low: false },
    { name: 'olive oil', synonyms: [], running_low: false },
    { name: 'soy sauce', synonyms: [], running_low: true },
  ],
  lists: [
    { id: 'groceries', name: 'Groceries', is_default: true,
      recipes: [
        { id: 'lr-pasta', recipe_id: 'garlic-pasta', recipe_title: 'Garlic Pasta', servings: 8, base_servings: 4, scale_factor: 2, item_ids: ['onions', 'garlic', 'cream'] },
        { id: 'lr-stew', recipe_id: 'old-stew', recipe_title: 'Old Stew', recipe_exists: false, servings: 4, item_ids: ['onions', 'broth'] },
      ],
      skipped_staples: [{ food_key: 'kosher salt', name: 'kosher salt', amount_text: '1 tsp', list_recipe_id: 'lr-pasta' }],
      items: [
        { id: 'onions', name: 'onions', food_key: 'onion', amount_text: '2 + 1 cup chopped', apart: 'needs_conversion', aisle: 'Produce',
          question: { id: 'onions', amounts: ['2', '1 cup chopped'], suggestion: { text: '4 onions' } },
          sources: [{ ...BC, amount_text: '2', name: 'onions' }, { ...CS, amount_text: '1 cup chopped', name: 'onion' }] },
        { id: 'garlic', name: 'garlic', amount_text: '16 g + 3 cloves', override_text: '1 head garlic', calculated_text: '16 g + 3 cloves garlic', aisle: 'Produce', sources: [{ ...BC, amount_text: '16 g', name: 'garlic' }] },
        { id: 'chicken', name: 'chicken thighs', amount_text: '800 g', unit_hint: '≈ 1¾ lb', aisle: 'Meat & seafood', apart: 'no_density', sources: [{ ...BC, amount_text: '800 g', name: 'chicken thighs' }] },
        { id: 'towels', name: 'paper towels', food_key: null, aisle: 'Household', added_by: 'alice', sources: [{ kind: 'hand', name: 'paper towels' }] },
        { id: 'mystery', name: 'saffron', amount_text: '1 pinch', apart: 'a_reason_from_the_future', aisle: 'Spices', sources: [{ ...BC, amount_text: '1 pinch', name: 'saffron' }] },
        { id: 'cream', name: 'heavy cream', amount_text: '1 cup', note: 'the small carton', aisle: 'Dairy & eggs', sources: [{ ...BC, amount_text: '1 cup', name: 'heavy cream' }] },
        { id: 'broth', name: 'chicken broth', amount_text: '4 cups', checked: true, bought_note: 'bought 4 cups, now needed 3', aisle: 'Soups & canned', sources: [{ ...CS, amount_text: '3 cups', name: 'chicken broth' }] },
        { id: 'broth-extra', name: 'chicken broth', amount_text: '1 cup', extra_of: 'broth', changed_remote: true, aisle: 'Soups & canned', sources: [{ ...BC, amount_text: '1 cup', name: 'chicken broth' }] },
      ] },
    { id: 'costco', name: 'Costco run', items: [] },
    { id: 'old', name: 'Summer party', archived: true, items: [{ name: 'ice', amount_text: '2 bags' }] },
  ],
});

/**
 * For "Add to list" (shopping_add.test.cjs): the lines Garlic Pasta offers, one of every kind
 * against SAMPLE's Groceries: spaghetti (new), onions (merge, kept apart, a question with a
 * suggestion from the AI), garlic (merge, kept apart, no question), heavy cream (merge that adds
 * up), milk (ticked on the list: extra), tahini (an aisle the AI guessed, learned), parmesan
 * (optional), bread (a reference to the recipe Bread) and kosher salt (a staple).
 */
const OFFERS = Object.freeze({ 'garlic-pasta': [
  { name: 'spaghetti', amount: 200, unit: 'g' },
  { name: 'onions', food_key: 'onion', amount: 1, unit: 'cup', suggestion: { text: '3 onions', source: 'ai' } },
  { name: 'garlic', amount: 3, unit: 'cloves' },
  { name: 'heavy cream', amount: 0.5, unit: 'cup' },
  { name: 'milk', amount: 100, unit: 'ml' },
  { name: 'tahini', amount: 2, unit: 'tbsp', aisle: 'International', aisle_source: 'ai' },
  { name: 'parmesan', amount: 30, unit: 'g', optional: true },
  { name: 'bread', amount: 1, reference: { path: 'bread.cook', title: 'Bread', factor: 0.5 } },
  { name: 'kosher salt', amount: 1, unit: 'tsp' },
] });
/** SAMPLE with OFFERS, a ticked milk line, and Garlic Pasta not on the list yet (Old Stew is). */
const ADD_SAMPLE = Object.freeze({
  ...SAMPLE, offers: OFFERS,
  lists: [{ ...SAMPLE.lists[0], recipes: SAMPLE.lists[0].recipes.filter((r) => r.id !== 'lr-pasta'),
    items: [...SAMPLE.lists[0].items, { id: 'milk', name: 'milk', amount_text: '1 l', checked: true, aisle: 'Dairy & eggs' }] }, ...SAMPLE.lists.slice(1)],
});

/** Install the helpers on the stub (seedShopping, shopState, shopEdit). */
function install(Stub) {
  Stub.prototype.seedShopping = function (data) { seed(this, data); };
  Stub.prototype.shopState = function () { return state(this); };
  /** The next `n` commits answer 409 preview_expired (with a fresh preview), as if the list had moved on. */
  Stub.prototype.shopExpirePreviews = function (n = 1) { state(this).expire = n; };
  /** The next `n` previews say `suggesting: true`; the ones after give `aisles`/`suggestions` (see the top of the file). */
  Stub.prototype.shopSuggesting = function (n = 1, answers = {}) { state(this).suggest = { left: n, aisles: answers.aisles || {}, suggestions: answers.suggestions || {} }; };
  /**
   * `on_lists` of a tick (docs/MEAL_PLAN.md 14.5, as src/service/shopping/recipes/plan.rs
   * meal_plan_on_lists): the lists, not archived, on which the recipe built from this plan entry
   * still has open lines; [] with shopping off or for a visitor without `shopping_write`.
   */
  Stub.prototype.shopOnLists = function (entryId, visitor) {
    const lv = this.levels().shopping_write;
    const may = visitor === 'admin' ? lv !== 'off' : lv === 'anyone' || (lv === 'user' && visitor !== 'anonymous');
    if (!this.shopping().enabled || !may) return [];
    const s = state(this);
    const out = [];
    const lists = [...s.lists.values()].filter((l) => !l.archived).sort((a, b) => (b.is_default ? 1 : 0) - (a.is_default ? 1 : 0) || a.name.toLowerCase().localeCompare(b.name.toLowerCase()));
    for (const list of lists) {
      const all = listRecipes(s, list);
      const top = all.find((r) => !r.parent_id && r.plan_entry_id === entryId);
      if (!top) continue;
      const fam = new Set([top.id]);
      for (let grew = true; grew;) { grew = false; for (const r of all) if (r.parent_id && fam.has(r.parent_id) && !fam.has(r.id)) { fam.add(r.id); grew = true; } }
      const open = itemsOf(s, list).filter((i) => !i.checked && i.sources.some((src) => fam.has(src.list_recipe_id))).length;
      if (open) out.push({ list: list.id, name: list.name, recipe: top.id, revision: list.revision, open_lines: open });
    }
    return out;
  };
  Stub.prototype.shopEdit = function (listId, fn) {
    const s = state(this);
    const list = findList(s, listId);
    fn(s, list, { makeItem: (p) => { const it = makeItem(s, list, p); s.items.set(it.id, it); return it; } });
    for (const it of s.items.values()) if (it.list_id === list.id) it.display_text = displayOf(it);
    return touch(s, list);
  };
}

module.exports = { route, install, DEFAULT_AISLES, ON, SAMPLE, OFFERS, ADD_SAMPLE };
