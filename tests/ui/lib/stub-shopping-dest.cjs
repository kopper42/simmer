'use strict';
// The destination of the shopping lists in the stub API: the six endpoints of the section
// "Destinations" of docs/SHOPPING_API.md, with an in-memory state that behaves like the contract.
// The lists themselves are stub-shopping.cjs; this file reads them through `stub.shopState()` and
// writes only their `destination` object (the one a list read carries).
//
// The settings come from the settings API of the stub (stub-setup.cjs): `shopping.destination.*`
// in the config file, the secret saved or given by a variable. Seed them with
// `opts.shoppingDest.settings` ({ type, url, user, direction, ... }, without the prefix),
// `opts.shoppingDest.secret: true` (saved) or `secretFixed: true | '<VARIABLE>'`. As on the server,
// another type, address or user drops every mapping the next time anything asks
// (src/service/shopping/destination.rs ensure_identity).
//
// Options (`opts.shoppingDest`):
// - `types`: the types the server has besides "none": names or `{ name, title }`. Default
//   webhook, home_assistant and caldav (the titles below).
// - `capabilities`: `{ <type>: { ...over the defaults below } }`.
// - `remote`: `{ <type>: [{ id, name, writable }] }`, the lists there (defaults below).
// - `mappings`: `[{ list_id, remote_list, remote_name?, status?, last_push_at?, last_pull_at?,
//   last_error?, retry_at? }]`, made for the seeded settings.
// - `test`: the answer of POST …/destination/test: an object (taken as the body), or a function of
//   the request body returning a body (or `{ status, body }`). Without it the answer follows the
//   address: "unreachable" → kind unreachable, "refused" → refused, "broken" → remote,
//   "unsupported" → unsupported; no address → 400; a new address without a secret → settings.
// - `syncDone: false`: POST …/sync answers `done: false` (the time ran out).
// - `syncError`: after a sync the list has this `last_error` (status `error`).
// Helpers on the stub: `stub.destState()`, `stub.destSet(listId, fields)` (a list's sync status,
// as the dispatcher would leave it), `stub.destRemote(type, lists)`.

const SETUP = require('./stub-setup.cjs');

const err = (status, code, message, extra = {}) => ({ status, body: { error: { code, message, ...extra } } });
const clone = (x) => JSON.parse(JSON.stringify(x));
const AT = '2026-12-12T09:00:00Z';

const TITLES = { none: 'Simmer only', webhook: 'Webhook', home_assistant: 'Home Assistant', caldav: 'CalDAV' };
const NO_CAPS = { two_way: false, lists: false, create_lists: false, categories: false, description: false, push_changes: false, whole_list: false };
const CAPS = {
  webhook: { ...NO_CAPS, whole_list: true },
  home_assistant: { ...NO_CAPS, two_way: true, lists: true, description: true, push_changes: true },
  caldav: { ...NO_CAPS, two_way: true, lists: true, create_lists: true, categories: true, description: true },
};
// a type the stub has no defaults for: two-way, with lists it can make
const OTHER_CAPS = { ...NO_CAPS, two_way: true, lists: true, create_lists: true };
const REMOTE = {
  home_assistant: [
    { id: 'todo.groceries', name: 'Groceries', writable: true },
    { id: 'todo.costco', name: 'Costco', writable: true },
    { id: 'todo.chores', name: 'Chores', writable: true },
    { id: 'todo.calendar_tasks', name: 'Calendar tasks', writable: false },
  ],
  caldav: [
    { id: '/dav/calendars/simmer/groceries/', name: 'Groceries', writable: true },
    { id: '/dav/calendars/simmer/hardware/', name: 'Hardware store', writable: true },
    { id: '/dav/calendars/simmer/holidays/', name: 'Holidays (read only)', writable: false },
  ],
};
const PRODUCT = { webhook: ['a webhook receiver', null], home_assistant: ['Home Assistant', '2026.12.1'], caldav: ['Nextcloud', '31.0.2'] };

const dopts = (stub) => stub.opts.shoppingDest || {};
const get = (stub, k) => SETUP.effective(stub, 'shopping.destination.' + k);
const text = (v) => (typeof v === 'string' ? v.trim() : v == null ? '' : String(v));

function typeList(stub) {
  const t = dopts(stub).types;
  const names = Array.isArray(t) ? t.map((x) => (typeof x === 'string' ? { name: x, title: TITLES[x] || x } : { name: x.name, title: x.title || TITLES[x.name] || x.name })) : SETUP.DEST_TYPES.map((n) => ({ name: n, title: TITLES[n] }));
  return [{ name: 'none', title: 'Simmer only' }, ...names.filter((x) => x.name !== 'none')];
}
const typeNamed = (stub, name) => typeList(stub).find((t) => t.name === name && name !== 'none') || null;
const capsOf = (stub, kind) => ({ ...(CAPS[kind] || OTHER_CAPS), ...((dopts(stub).capabilities || {})[kind] || {}) });

/** The saved settings, as the server reads them. */
function settings(stub) {
  const secretKey = 'shopping.destination.secret';
  return {
    kind: text(get(stub, 'type')) || 'none',
    url: text(get(stub, 'url')),
    user: text(get(stub, 'user')),
    secret: stub.conf.secrets.has(secretKey) || !!stub.conf.fixed[secretKey],
    fixed: !!stub.conf.fixed[secretKey],
    direction: text(get(stub, 'direction')) || 'two_way',
  };
}
const identity = (s) => (s.kind === 'none' ? 'none' : `${s.kind} ${s.url.replace(/\/+$/, '')} ${s.user}`);

function state(stub) {
  if (!stub.dest) {
    const o = dopts(stub);
    const d = stub.dest = { identity: identity(settings(stub)), mappings: new Map(), remote: {}, made: 0 };
    for (const [k, v] of Object.entries(REMOTE)) d.remote[k] = clone(v);
    for (const [k, v] of Object.entries(o.remote || {})) d.remote[k] = clone(v);
    for (const m of o.mappings || []) d.mappings.set(m.list_id, row(m));
    // the lists carry their destination object once the list stub has them
    d.seeded = false;
  }
  const d = stub.dest;
  if (!d.seeded && stub.shopState) {
    d.seeded = true;
    paintAll(stub);
  }
  return d;
}

function row(m) {
  return {
    list_id: m.list_id, remote_list: m.remote_list, remote_name: m.remote_name ?? m.remote_list,
    status: m.status || 'ok', last_push_at: m.last_push_at === undefined ? AT : m.last_push_at, last_pull_at: m.last_pull_at === undefined ? null : m.last_pull_at,
    last_error: m.last_error ?? null, retry_at: m.retry_at ?? null,
  };
}

/** The `destination` object of a list (docs/SHOPPING_API.md, the List object). */
function summaryOf(kind, r) {
  const times = [r.last_push_at, r.last_pull_at].filter(Boolean).sort();
  return { type: kind, remote_name: r.remote_name, status: r.status, last_sync_at: times.length ? times[times.length - 1] : null, last_error: r.last_error, retry_at: r.retry_at };
}

/** Put the `destination` object on every list of the list stub. */
function paintAll(stub) {
  const d = stub.dest;
  const s = stub.shopState();
  const kind = settings(stub).kind;
  for (const l of s.lists.values()) {
    const r = d.mappings.get(l.id);
    l.destination = r && kind !== 'none' ? summaryOf(kind, r) : (d.mappings.size || kind !== 'none' ? null : l.destination);
  }
}

/** Another type, address or user drops every mapping (nothing is deleted there). */
function ensureIdentity(stub) {
  const d = state(stub);
  const now = identity(settings(stub));
  if (d.identity === now) return false;
  d.identity = now;
  d.mappings.clear();
  if (stub.shopState) for (const l of stub.shopState().lists.values()) l.destination = null;
  return true;
}

/** Why the saved settings make no destination, or null. */
function problemOf(stub, s) {
  if (s.kind === 'none') return null;
  if (!typeNamed(stub, s.kind)) return `this server has no destination type ${JSON.stringify(s.kind)}`;
  if (!s.url) return `SHOPPING_DESTINATION_URL is needed for the destination type ${s.kind} (${typeNamed(stub, s.kind).title})`;
  return null;
}

function listName(stub, id) {
  const l = stub.shopState().lists.get(id);
  return l ? l.name : null;
}

function findList(stub, ref) {
  const s = stub.shopState();
  if (ref === 'default') return [...s.lists.values()].find((l) => l.is_default) || null;
  return s.lists.get(ref) || null;
}

function status(stub) {
  const s = settings(stub);
  const d = state(stub);
  const problem = problemOf(stub, s);
  const configured = s.kind !== 'none' && !problem;
  const caps = configured ? capsOf(stub, s.kind) : null;
  const lists = [...d.mappings.values()].map((r) => ({ list_id: r.list_id, name: listName(stub, r.list_id), remote_list: r.remote_list, remote_name: r.remote_name, status: r.status, last_push_at: r.last_push_at, last_pull_at: r.last_pull_at, last_error: r.last_error, retry_at: r.retry_at }));
  const overall = s.kind === 'none' ? 'none' : problem ? 'error' : lists.some((l) => l.last_error) ? 'error' : lists.some((l) => l.status === 'pending') ? 'pending' : 'ok';
  return {
    type: s.kind, title: (typeNamed(stub, s.kind) || { title: 'Simmer only' }).title, configured, problem,
    capabilities: caps, direction: caps && !caps.two_way ? 'send_only' : s.direction,
    secret: { set: s.secret, fixed: s.fixed }, status: overall, types: typeList(stub), lists,
  };
}

function test(stub, body) {
  const custom = dopts(stub).test;
  if (typeof custom === 'function') {
    const r = custom(body || {});
    return r && r.status ? r : { status: 200, body: r };
  }
  if (custom) return { status: 200, body: clone(custom) };
  const saved = settings(stub);
  const b = body || {};
  const kind = text(b.type) || saved.kind;
  const url = b.url != null ? text(b.url) : saved.url;
  const user = b.user != null ? text(b.user) : saved.user;
  if (kind === 'none') return err(400, 'bad_request', 'choose a destination type to test');
  if (!typeNamed(stub, kind)) return err(400, 'bad_request', `SHOPPING_DESTINATION_TYPE=${JSON.stringify(kind)} is not a destination this server has; it has: ${typeList(stub).map((t) => t.name).join(', ')}`);
  if (!url) return err(400, 'bad_request', `SHOPPING_DESTINATION_URL is needed for the destination type ${kind} (${typeNamed(stub, kind).title})`);
  if (!/^https?:\/\/[^/]/i.test(url)) return err(400, 'bad_request', `SHOPPING_DESTINATION_URL=${JSON.stringify(url)} must start with https:// or http://`);
  // the saved secret only for the saved type, address and user
  const secret = text(b.secret) || (identity({ kind, url, user }) === identity(saved) && saved.secret ? 'saved' : '');
  const fail = (kind2, error) => ({ status: 200, body: { ok: false, error, kind: kind2 } });
  if (/unreachable/.test(url)) return fail('unreachable', `${typeNamed(stub, kind).title}: no answer in 20 seconds`);
  if (!secret) return fail('settings', kind === 'webhook' ? 'a webhook without a signing secret sends nothing; enter one' : 'enter the secret for this address first');
  if (/refused/.test(url)) return fail('refused', `${typeNamed(stub, kind).title} answered 401: the token or password was refused`);
  if (/broken/.test(url)) return fail('remote', `${typeNamed(stub, kind).title} answered 500 Internal Server Error`);
  if (/unsupported/.test(url)) return fail('unsupported', 'this server cannot do that');
  const [product, version] = PRODUCT[kind] || [typeNamed(stub, kind).title, null];
  const remote = state(stub).remote[kind] || [];
  const found = kind === 'webhook' ? ['The receiver answered 204 No Content to a signed test request.']
    : [`${remote.length} lists`, `${remote.filter((r) => r.writable).length} of them Simmer may write to`];
  return { status: 200, body: { ok: true, product, version, found, capabilities: capsOf(stub, kind) } };
}

function configured(stub) {
  const s = settings(stub);
  if (s.kind === 'none') return { error: err(400, 'bad_request', 'no destination is set (shopping.destination.type is none)') };
  const p = problemOf(stub, s);
  if (p) return { error: err(400, 'bad_request', p) };
  return { s, caps: capsOf(stub, s.kind) };
}

function remoteLists(stub) {
  const c = configured(stub);
  if (c.error) return c.error;
  if (/unreachable/.test(c.s.url)) return err(503, 'unavailable', `the destination: no answer in 20 seconds`);
  const d = state(stub);
  const by = new Map([...d.mappings.values()].map((r) => [r.remote_list, r.list_id]));
  const lists = c.caps.lists ? (d.remote[c.s.kind] || []).map((r) => ({ id: r.id, name: r.name, writable: r.writable, mapped_to: by.get(r.id) || null })) : [];
  return { status: 200, body: { lists, capabilities: c.caps } };
}

function map(stub, ref, body) {
  const c = configured(stub);
  if (c.error) return c.error;
  const list = findList(stub, ref);
  if (!list) return err(404, 'not_found', 'no such list');
  const d = state(stub);
  let remote, name;
  if (!c.caps.lists) {
    remote = list.id; name = list.name;
  } else if (body.create === true) {
    if (!c.caps.create_lists) return err(400, 'bad_request', `the destination (${c.s.kind}) cannot make lists; pick one of its lists`);
    name = text(body.name) || list.name;
    remote = `${c.s.kind}:made-${++d.made}`;
    (d.remote[c.s.kind] = d.remote[c.s.kind] || []).push({ id: remote, name, writable: true });
  } else {
    const want = text(body.remote_list);
    if (!want) return err(400, 'bad_request', 'send "remote_list" (an id from GET /api/shopping/destination/lists) or "create": true');
    const found = (d.remote[c.s.kind] || []).find((r) => r.id === want);
    if (!found) return err(400, 'bad_request', `the destination has no list ${JSON.stringify(want)}`);
    if (!found.writable) return err(400, 'bad_request', `Simmer may not write to the list ${JSON.stringify(found.name)} there`);
    remote = found.id; name = found.name;
  }
  const had = d.mappings.get(list.id);
  if (had && had.remote_list !== remote) return err(409, 'conflict', 'this list is kept in step with another list there already; unmap it first');
  if (!had && [...d.mappings.values()].some((r) => r.remote_list === remote)) return err(409, 'conflict', 'that list there is kept in step with another Simmer list already');
  if (!had) d.mappings.set(list.id, row({ list_id: list.id, remote_list: remote, remote_name: name, status: 'pending', last_push_at: null }));
  const r = d.mappings.get(list.id);
  list.destination = summaryOf(c.s.kind, r);
  return { status: 200, body: summaryOf(c.s.kind, r) };
}

function unmap(stub, ref) {
  const list = findList(stub, ref);
  if (!list) return err(404, 'not_found', 'no such list');
  const d = state(stub);
  const was = d.mappings.get(list.id);
  d.mappings.delete(list.id);
  list.destination = null;
  return { status: 200, body: { unmapped: !!was, list_id: list.id, links_dropped: was ? 3 : 0 } };
}

function sync(stub, ref) {
  const list = findList(stub, ref);
  if (!list) return err(404, 'not_found', 'no such list');
  const d = state(stub);
  const r = d.mappings.get(list.id);
  if (!r) return err(400, 'bad_request', 'this list is not kept in step with a destination');
  const o = dopts(stub);
  const kind = settings(stub).kind;
  if (o.syncDone === false) {
    r.status = 'pending';
  } else if (o.syncError) {
    Object.assign(r, { status: 'error', last_error: o.syncError, retry_at: new Date(Date.now() + 5000).toISOString() });
  } else {
    const now = new Date().toISOString();
    Object.assign(r, { status: 'ok', last_error: null, retry_at: null, last_push_at: now, last_pull_at: capsOf(stub, kind).two_way ? now : r.last_pull_at });
  }
  list.destination = summaryOf(kind, r);
  return { status: 200, body: { done: o.syncDone !== false, destination: summaryOf(kind, r) } };
}

const SYNC_PATH = /^\/api\/shopping\/lists\/([^/]+)\/(destination|sync)$/;
/** Is this a destination endpoint? */
const handles = (pathname) => pathname === '/api/shopping/destination' || pathname.startsWith('/api/shopping/destination/') || SYNC_PATH.test(pathname);

/**
 * The access rule of a destination endpoint: `admin`, and `shopping_write` for a sync (the gate
 * of stub-server.cjs takes `{ all: [...] }`).
 */
const rule = (pathname) => (/\/sync$/.test(pathname) ? { all: ['shopping_write'] } : { all: ['admin'] });

/** Answer a destination endpoint; the gate has let the visitor through. */
function route(stub, method, u, body0) {
  const p = u.pathname;
  if (!on(stub)) return err(403, 'feature_off', 'this feature is switched off on this server: shopping lists (setting shopping.enabled)', { feature: 'shopping' });
  ensureIdentity(stub);
  const body = body0 || {};
  if (p === '/api/shopping/destination' && method === 'GET') return { status: 200, body: status(stub) };
  if (p === '/api/shopping/destination/test' && method === 'POST') return test(stub, body);
  if (p === '/api/shopping/destination/lists' && method === 'GET') return remoteLists(stub);
  const m = p.match(SYNC_PATH);
  if (m) {
    const ref = decodeURIComponent(m[1]);
    if (m[2] === 'destination' && method === 'PUT') return map(stub, ref, body);
    if (m[2] === 'destination' && method === 'DELETE') return unmap(stub, ref);
    if (m[2] === 'sync' && method === 'POST') return sync(stub, ref);
  }
  return err(405, 'method_not_allowed', 'method not allowed');
}

/** The switch: the stub's option, or the settings (a variable gives it, opts.settings.fixed). */
const on = (stub) => stub.shopping().enabled || SETUP.effective(stub, 'shopping.enabled') === true;

/** Before a list endpoint of stub-shopping.cjs: drop the mappings of an old destination. */
function before(stub) {
  if (on(stub)) ensureIdentity(stub);
}

/** Install the helpers on the stub (destState, destSet, destRemote). */
function install(Stub) {
  Stub.prototype.destState = function () { return state(this); };
  Stub.prototype.destSet = function (listId, fields) {
    const d = state(this);
    const r = d.mappings.get(listId);
    if (!r) throw new Error('the list ' + listId + ' is not mapped');
    Object.assign(r, fields);
    const l = this.shopState().lists.get(listId);
    if (l) l.destination = summaryOf(settings(this).kind, r);
    return r;
  };
  Stub.prototype.destRemote = function (type, lists) { state(this).remote[type] = clone(lists); };
}

module.exports = { handles, rule, route, before, install, TITLES, CAPS, REMOTE };
