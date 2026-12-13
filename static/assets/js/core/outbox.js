// Ticks made without the server (docs/SHOPPING_LISTS.md section 8a): each is kept in this
// browser (the `outbox` store of core/offline.js) and sent when the server answers again.
//
// One entry per line, with the state wanted last: { id, list, item, checked, at, key, owner,
// tried }. A tick is a state, never a toggle (section 4.5), so ticking a line three times
// without the server leaves one entry, and the last one to arrive at the server wins there.
//
// `key` is the Idempotency-Key of the request the entry will go out in. Entries of one list
// share a key (at most MAX_BATCH per key, the limit of POST .../check), and the key is kept with
// them, so a request that is sent again after no answer came is the same request to the server.
// `tried` says that a request with this key was started. When a line of such a request is ticked
// again, the request would differ, so all its entries get a new key.
//
// replay() sends them: one POST /api/shopping/lists/{id}/check per key. It is started by main.js
// (at the start, when a request succeeds again, when the browser says it is online, when the page
// comes into view) and by the list page before it reads a list. Only for the user who made the
// ticks: nobody logged in keeps them and asks for the login, somebody else drops them.

import { api, loadSession, describeError, newIdempotencyKey } from './api.js';
import * as offline from './offline.js';
import * as state from './state.js';
import { toast } from './ui.js';

/** The most lines one POST .../check takes (docs/SHOPPING_API.md). */
export const MAX_BATCH = 200;

const idOf = (list, item) => `${list}\n${item}`;
const plural = (n, one, many) => (n === 1 ? `1 ${one}` : `${n} ${many}`);

let running = null;
/** False once the outbox is known to be empty: replay() then costs nothing. */
let maybe = true;
let asked = false;
const listeners = new Set();

/**
 * Be told after a replay that sent or dropped something: `fn({ lists })`, `lists` the ids of
 * the lists concerned. The list page then reads its list in full.
 * @param {(r: { lists: string[] }) => void} fn
 * @returns {() => void} unsubscribe
 */
export function onReplayed(fn) {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

/** The entries waiting for the user logged in now, of one list or of all. */
export async function waiting(list) {
  if (!offline.active()) return [];
  const owner = state.user();
  return (await offline.outbox.all()).filter((e) => e.owner === owner && (list === undefined || e.list === list));
}

/**
 * Put the entries of the user logged in now onto a list as the server gave it (or as it was
 * kept): each line shows the state that is waiting to be sent.
 * @param {object} detail ListDetail, changed in place
 * @returns {Promise<number>} how many entries wait for this list
 */
export async function applyTo(detail) {
  if (!detail || !detail.list) return 0;
  const mine = await waiting(detail.list.id);
  for (const e of mine) {
    const it = (detail.items || []).find((x) => x.id === e.item);
    if (it && it.checked !== e.checked) Object.assign(it, { checked: e.checked, bought_text: e.checked ? it.display_text : null });
  }
  return mine.length;
}

/**
 * Keep a tick for later: the line `item` of `list` is wanted `checked`.
 * @returns {Promise<number>} how many entries wait for this list now (0: nothing could be kept)
 */
export async function add(list, item, checked) {
  if (!offline.active()) return 0;
  const owner = state.user();
  const all = await offline.outbox.all();
  const mine = all.filter((e) => e.owner === owner && e.list === list);
  const id = idOf(list, item);
  const cur = all.find((e) => e.id === id);
  const puts = [];
  if (cur && cur.owner === owner) {
    if (cur.tried) {
      // a request with this key may have reached the server: what goes out now is another one
      const old = cur.key;
      const key = newIdempotencyKey();
      for (const e of mine) if (e.key === old) { e.key = key; e.tried = false; puts.push(e); }
    }
    Object.assign(cur, { checked, at: Date.now() });
    if (!puts.includes(cur)) puts.push(cur);
  } else {
    const size = (key) => mine.filter((e) => e.key === key).length;
    const open = mine.find((e) => !e.tried && size(e.key) < MAX_BATCH);
    puts.push({ id, list, item, checked, at: Date.now(), key: open ? open.key : newIdempotencyKey(), owner, tried: false });
  }
  if (!(await offline.outbox.put(puts))) return 0;
  maybe = true;
  return mine.length + (cur && cur.owner === owner ? 0 : 1);
}

/** Say once that the ticks wait for a login. */
function askLogin(n) {
  if (asked) return;
  asked = true;
  toast(`${plural(n, 'tick is', 'ticks are')} waiting to be sent. Log in to send ${n === 1 ? 'it' : 'them'}.`, { kind: 'info', duration: 10000 });
}

/**
 * Send what waits. Never rejects. One run at a time: a call while one runs gets that run.
 * @returns {Promise<void>}
 */
export function replay() {
  if (!maybe || !offline.active()) return Promise.resolve();
  if (!running) running = go().catch(() => {}).finally(() => { running = null; });
  return running;
}

async function go() {
  let all = await offline.outbox.all();
  if (!all.length) { maybe = false; return; }
  // the browser knows it has no network: nothing to try
  if (navigator.onLine === false) return;
  // ask the server who is logged in first: the ticks go out only for the user who made them,
  // and the session of this page may have ended or changed (another tab) meanwhile
  await loadSession();
  if (state.offlineSession() || state.getConnection() !== 'ok') return;
  const user = state.user();
  const lists = new Set();
  const foreign = all.filter((e) => e.owner !== user);
  if (foreign.length) {
    // nobody is logged in: the ticks wait for their owner's login
    if (user === null) { askLogin(foreign.length); return; }
    await offline.outbox.remove(foreign.map((e) => e.id));
    toast(`${plural(foreign.length, 'tick', 'ticks')} made on this device by another user ${foreign.length === 1 ? 'was' : 'were'} not sent: you are logged in as ${user} now.`, { kind: 'info', duration: 10000 });
    all = all.filter((e) => e.owner === user);
  }
  asked = false;
  if (!all.length) { maybe = false; return; }
  if (!(state.shopping().enabled && state.can('shopping_write'))) {
    await offline.outbox.remove(all.map((e) => e.id));
    maybe = false;
    toast(`${plural(all.length, 'tick was', 'ticks were')} not sent: you may not change the shopping lists any more.`, { kind: 'info', duration: 10000 });
    return;
  }
  const batches = new Map();
  for (const e of all.sort((a, b) => a.at - b.at)) {
    if (!batches.has(e.key)) batches.set(e.key, []);
    batches.get(e.key).push(e);
  }
  let sent = 0, missing = 0, dropped = 0, deleted = 0;
  const goneLists = new Set();
  for (const [key, entries] of batches) {
    const list = entries[0].list;
    if (goneLists.has(list)) continue;
    await offline.outbox.put(entries.map((e) => ({ ...e, tried: true })));
    let r;
    try {
      r = await api(`/api/shopping/lists/${encodeURIComponent(list)}/check`, {
        method: 'POST', body: { items: entries.map((e) => ({ id: e.item, checked: e.checked })) }, headers: { 'Idempotency-Key': key },
      });
    } catch (e) {
      if (offline.noAnswer(e)) break;
      if (e.status === 401) {
        // the session ended: the ticks stay and wait for the login (describeError ends the
        // session in the page, which shows the login where one is needed)
        describeError(e);
        askLogin(all.length - sent - missing - dropped - deleted);
        break;
      }
      if (e.status === 404) {
        // the list is gone: so are its ticks, and its copy
        const its = (await offline.outbox.all()).filter((x) => x.owner === user && x.list === list);
        await offline.outbox.remove(its.map((x) => x.id));
        await offline.dropList(list);
        deleted += its.length;
        goneLists.add(list);
        lists.add(list);
        continue;
      }
      if (e.code === 'idempotency_key_reused') {
        // the server knows this key with other lines: the next run sends them under a new one
        const fresh = newIdempotencyKey();
        await offline.outbox.put(entries.map((x) => ({ ...x, key: fresh, tried: false })));
        continue;
      }
      const csrf = e.status === 403 && /csrf/i.test(e.code || '');
      if (e.status >= 400 && e.status < 500 && e.status !== 408 && e.status !== 429 && !csrf) {
        // refused for good: sending it again would be refused again
        await offline.outbox.remove(entries.map((x) => x.id));
        dropped += entries.length;
        lists.add(list);
        continue;
      }
      // the server failed or is busy: the next run tries again
      break;
    }
    // sent; a line ticked again meanwhile has another key and stays
    const still = (await offline.outbox.all()).filter((x) => x.key === key);
    await offline.outbox.remove(still.map((x) => x.id));
    const gone = Array.isArray(r && r.not_found) ? r.not_found.length : 0;
    missing += gone;
    sent += entries.length - gone;
    lists.add(list);
  }
  maybe = (await offline.outbox.all()).length > 0;
  const words = [];
  if (sent) words.push(`${plural(sent, 'tick was', 'ticks were')} sent.`);
  if (missing) words.push(`${plural(missing, 'line was', 'lines were')} removed meanwhile.`);
  if (deleted) words.push(`A list was deleted meanwhile, so ${plural(deleted, 'tick was', 'ticks were')} dropped.`);
  if (dropped) words.push(`${plural(dropped, 'tick', 'ticks')} could not be sent and ${dropped === 1 ? 'was' : 'were'} dropped.`);
  if (words.length) toast(words.join(' '), { kind: missing || deleted || dropped ? 'info' : 'ok', duration: missing || deleted || dropped ? 10000 : undefined });
  if (lists.size) for (const fn of [...listeners]) { try { fn({ lists: [...lists] }); } catch { /* a listener's own problem */ } }
}

/** For the tests and the page's own count: is anything waiting at all (any user)? */
export async function count() {
  if (!offline.active()) return 0;
  return (await offline.outbox.all()).length;
}
