'use strict';
// The shopping list without the server (docs/SHOPPING_LISTS.md section 8a): the service worker of
// static/sw.js (the stub builds /sw.js from the same template, lib/stub-server.cjs), what
// core/offline.js keeps in IndexedDB, the session restored at a start without the server, and the
// list page's kept copy. "Without the server" is `context.setOffline(true)`: the browser then
// gets no answer to any request, which is what a phone outside the home network sees.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { ON, SAMPLE } = require('./lib/stub-shopping.cjs');
after(closeBrowser);

const KEEP = { ...ON, offline: true };
const STUB = { shopping: KEEP, shoppingSeed: SAMPLE, users: { alice: 'pw', bob: 'pw' } };
// Chromium's log lines for requests that get no answer while the browser is offline
const GONE = [/ERR_INTERNET_DISCONNECTED/, /ERR_FAILED/, /Failed to fetch/];
const OPTS = { login: 'alice', stub: STUB, allowConsole: GONE, timeout: 10000 };
const DAY = 24 * 60 * 60 * 1000;

const line = (page, id) => page.locator(`.shop-line[data-item-id="${id}"]`);
const note = (page) => page.locator('.shop-offline');
async function ready(page, title = 'Groceries') {
  await page.getByRole('heading', { name: title, level: 1 }).waitFor();
}

/**
 * Wait until an async function of the page answers true. (`page.waitForFunction` does not wait
 * for a promise: it takes the promise itself as the answer.)
 */
async function until(page, fn, arg, ms = 8000) {
  const end = Date.now() + ms;
  for (;;) {
    if (await page.evaluate(fn, arg)) return;
    if (Date.now() > end) throw new Error('never true: ' + String(fn).slice(0, 200));
    await page.waitForTimeout(40);
  }
}

/** Wait until the service worker controls the page and has every file in its cache. */
async function workerReady(page) {
  await until(page, async () => {
    if (!navigator.serviceWorker.controller) return false;
    const names = (await caches.keys()).filter((n) => n.startsWith('simmer-shell-'));
    return names.length === 1 && !!(await (await caches.open(names[0])).match('/'));
  });
}

/** What core/offline.js keeps: `{ exists, lists: [{ id, owner, fetched }], me, summaries }`. Never creates the database. */
async function kept(page) {
  return page.evaluate(async () => {
    if (!(await indexedDB.databases()).some((d) => d.name === 'simmer-offline')) return { exists: false, lists: [], me: null, summaries: null };
    const db = await new Promise((res, rej) => { const r = indexedDB.open('simmer-offline'); r.onsuccess = () => res(r.result); r.onerror = () => rej(r.error); });
    const all = (store, key) => new Promise((res) => {
      if (!db.objectStoreNames.contains(store)) { res(key ? null : []); return; }
      const s = db.transaction(store).objectStore(store);
      const r = key ? s.get(key) : s.getAll();
      r.onsuccess = () => res(r.result ?? null);
    });
    const out = {
      exists: true,
      lists: (await all('lists')).map((r) => ({ id: r.id, owner: r.owner, fetched: r.fetched, items: r.detail.items.length })),
      me: await all('meta', 'me'),
      summaries: await all('meta', 'lists'),
    };
    db.close();
    return out;
  });
}

/** Wait until the copy of a list is kept for `owner`. */
async function copyKept(page, id = 'groceries', owner = 'alice') {
  await until(page, async ([id, owner]) => {
    if (!(await indexedDB.databases()).some((d) => d.name === 'simmer-offline')) return false;
    const db = await new Promise((res) => { const r = indexedDB.open('simmer-offline'); r.onsuccess = () => res(r.result); });
    const get = (store, key) => new Promise((res) => { const r = db.transaction(store).objectStore(store).get(key); r.onsuccess = () => res(r.result); });
    const [rec, me, sums] = [await get('lists', id), await get('meta', 'me'), await get('meta', 'lists')];
    db.close();
    return !!rec && rec.owner === owner && !!me && me.owner === owner && !!sums;
  }, [id, owner]);
}

/** Change the age of everything kept, as if it had been read `ms` ago. */
async function age(page, ms) {
  await page.evaluate(async (ms) => {
    const db = await new Promise((res) => { const r = indexedDB.open('simmer-offline'); r.onsuccess = () => res(r.result); });
    const at = Date.now() - ms;
    await new Promise((res) => {
      const t = db.transaction(['lists', 'meta'], 'readwrite');
      const lists = t.objectStore('lists');
      lists.openCursor().onsuccess = (e) => { const c = e.target.result; if (c) { c.update({ ...c.value, fetched: at }); c.continue(); } };
      const meta = t.objectStore('meta');
      meta.get('me').onsuccess = (e) => { if (e.target.result) meta.put({ ...e.target.result, at }, 'me'); };
      meta.get('lists').onsuccess = (e) => { if (e.target.result) meta.put({ ...e.target.result, fetched: at }, 'lists'); };
      t.oncomplete = res;
    });
    db.close();
  }, ms);
}

/** The page asks the server again now (as it does every few seconds, and when it comes into view). */
const poke = (page) => page.evaluate(() => { document.dispatchEvent(new Event('visibilitychange')); });

/** Start the page again without the server. */
async function restartOffline(page, context, hash) {
  await context.setOffline(true);
  if (hash !== undefined) await page.evaluate((h) => { location.hash = h; }, hash);
  await page.reload();
  await page.waitForFunction(() => document.documentElement.dataset.ready === 'true');
}

// ---- the worker --------------------------------------------------------------------------------

test('the worker: registered with the setting on, with the page and every script and style in its cache', () =>
  withPage({ ...OPTS, hash: '#/shopping' }, async ({ page }) => {
    await ready(page);
    await workerReady(page);
    const info = await page.evaluate(async () => {
      const regs = await navigator.serviceWorker.getRegistrations();
      const names = await caches.keys();
      const keys = (await (await caches.open(names[0])).keys()).map((r) => new URL(r.url).pathname);
      const loaded = performance.getEntriesByType('resource').map((r) => new URL(r.name).pathname).filter((p) => p.startsWith('/assets/'));
      await navigator.serviceWorker.ready;
      return { regs: regs.map((r) => new URL(r.active.scriptURL).pathname), scope: new URL(regs[0].scope).pathname, names, keys, loaded };
    });
    assert.deepEqual(info.regs, ['/sw.js']);
    assert.equal(info.scope, '/');
    assert.match(info.names[0], /^simmer-shell-[0-9a-f]{16}$/);
    for (const p of ['/', '/assets/js/main.js', '/assets/js/views/shopping-list.js', '/assets/js/views/home.js', '/assets/js/vendor/qrcode.js', '/assets/css/base.css', '/assets/css/shopping.css', '/assets/css/print.css', '/assets/img/mark.svg', '/assets/img/icon-192.png', '/assets/manifest.json']) {
      assert.ok(info.keys.includes(p), p + ' is kept');
    }
    // everything the page loaded is in the cache, and nothing of the API or the pictures is
    for (const p of info.loaded) assert.ok(info.keys.includes(p), p + ' was loaded and is kept');
    assert.ok(info.keys.every((p) => p === '/' || p.startsWith('/assets/')), info.keys.filter((p) => !p.startsWith('/assets/')).join(', '));
  }));

test('the worker: not registered while the setting is off, and nothing is kept', () =>
  withPage({ ...OPTS, hash: '#/shopping', stub: { ...STUB, shopping: ON } }, async ({ page, stub }) => {
    await ready(page);
    await page.waitForTimeout(300);
    assert.equal(await page.evaluate(async () => (await navigator.serviceWorker.getRegistrations()).length), 0);
    assert.equal(stub.log.filter((r) => r.path === '/sw.js').length, 0, 'the page does not even ask for the worker');
    assert.deepEqual(await kept(page), { exists: false, lists: [], me: null, summaries: null });
    assert.deepEqual(await page.evaluate(() => caches.keys()), []);
  }));

test('the kill switch: the setting switched off removes the worker, its cache and the kept lists', () =>
  withPage({ ...OPTS, hash: '#/shopping' }, async ({ page, stub }) => {
    await ready(page);
    await workerReady(page);
    await copyKept(page);
    stub.opts.shopping = ON;
    await page.reload();
    await ready(page);
    await until(page, async () => (await navigator.serviceWorker.getRegistrations()).length === 0 && (await caches.keys()).length === 0);
    await until(page, async () => !(await indexedDB.databases()).some((d) => d.name === 'simmer-offline'));
    // and without the page's help: what /sw.js answers now is a worker that removes itself
    const off = await page.request.get('/sw.js');
    assert.match(await off.text(), /registration\.unregister\(\)/);
    assert.equal(off.headers()['cache-control'], 'no-cache');
  }));

test('the kill switch: a browser that still has the worker gets the one that removes itself', () =>
  withPage({ ...OPTS, hash: '#/shopping' }, async ({ page, stub }) => {
    await ready(page);
    await workerReady(page);
    stub.opts.shopping = ON;
    // the browser's own update check, with no page script taking part
    await page.evaluate(async () => { await (await navigator.serviceWorker.getRegistration()).update(); });
    await until(page, async () => (await navigator.serviceWorker.getRegistrations()).length === 0 && (await caches.keys()).length === 0);
  }));

test('an update: a newer worker takes over, drops the old cache and the open page offers a reload', () =>
  withPage({ ...OPTS, hash: '#/shopping' }, async ({ page, stub }) => {
    await ready(page);
    await workerReady(page);
    const before = await page.evaluate(() => caches.keys());
    assert.equal(await page.locator('#update-notice').count(), 0, 'the first worker says nothing');
    // the server was upgraded; the page comes back into view and asks for the worker again
    stub.swSalt = 'next build';
    await poke(page);
    const t = page.locator('#update-notice');
    await t.waitFor();
    assert.match(await t.textContent(), /Simmer was updated\. Reload the page to use the new version\./);
    const now = await page.evaluate(() => caches.keys());
    assert.equal(now.length, 1);
    assert.notEqual(now[0], before[0], 'the cache of the build before is gone');
    await t.getByRole('button', { name: 'Reload page' }).click();
    await page.waitForFunction(() => document.documentElement.dataset.ready === 'true');
    await ready(page);
    assert.equal(await page.locator('#update-notice').count(), 0);
  }));

// ---- a start without the server ----------------------------------------------------------------

test('offline start: the app opens on the list, as a copy with its time; lines can be ticked and nothing else changed', () =>
  withPage({ ...OPTS, hash: '#/shopping' }, async ({ page, stub, context }) => {
    await ready(page);
    await workerReady(page);
    await copyKept(page);
    const before = stub.log.length;
    await restartOffline(page, context);
    await ready(page);
    assert.equal(stub.log.length, before, 'no request reached the server');
    // who is logged in and what they may see comes from the saved answer
    await page.getByRole('button', { name: 'Menu, logged in as alice' }).waitFor();
    assert.match(await note(page).textContent(), /^Saved copy from \d{1,2}[:.]\d{2}( [AP]M)?\. Ticks are sent when the connection is back\.$/);
    assert.equal(await note(page).getAttribute('role'), 'status');
    assert.equal(await note(page).evaluate((n) => n.classList.contains('is-stale')), false);
    // the lines are there, with their tick boxes: no add field, no line menu, no Clear
    await line(page, 'cream').waitFor();
    assert.match(await line(page, 'onions').textContent(), /onions/);
    assert.ok(await page.locator('.shop-check').count() > 3);
    assert.equal(await page.locator('.shop-tick.is-static').count(), 0);
    assert.equal(await page.locator('.shop-add').count(), 0);
    assert.equal(await page.locator('.shop-more').count(), 0);
    assert.equal(await page.locator('.shop-clear').count(), 0);
    assert.equal(await page.locator('.shop-recipe-more').count(), 0);
    assert.match(await page.locator('.shop-lead').textContent(), /to buy/);
    // the banner is short here: the note above the lines says what works
    const b = page.locator('#connection-banner');
    assert.equal(await b.textContent(), 'You are offline.Try again');
    assert.equal(await b.getByRole('link', { name: 'Open the shopping list' }).count(), 0, 'no link to the page that is open');
    // grouping still works, from the copy
    await page.getByRole('radio', { name: 'By recipe' }).click();
    await page.locator('.shop-group-title', { hasText: 'Garlic Pasta' }).first().waitFor();
    await note(page).waitFor();
  }));

test('offline start on Home: the recipes need the server, the shopping list is one tap away', () =>
  withPage({ ...OPTS, hash: '#/shopping' }, async ({ page, context }) => {
    await ready(page);
    await workerReady(page);
    await copyKept(page);
    await restartOffline(page, context, '#/');
    const box = page.locator('.home-offline');
    await box.waitFor();
    assert.match(await box.textContent(), /The recipes need the server/);
    assert.match(await box.textContent(), /The shopping list is kept on this device\./);
    assert.match(await page.locator('#connection-banner').textContent(), /The shopping list is kept on this device: it can be read and ticked\. Everything else needs the server\./);
    assert.equal(await page.locator('#connection-banner').getByRole('link', { name: 'Open the shopping list' }).count(), 1);
    await box.getByRole('link', { name: 'Open the shopping list' }).click();
    await ready(page);
    await note(page).waitFor();
    await line(page, 'cream').waitFor();
  }));

test('offline start: the default list is kept without having been opened', () =>
  withPage({ ...OPTS, hash: '#/' }, async ({ page, context }) => {
    await page.locator('.recipe-card').first().waitFor();
    await workerReady(page);
    await copyKept(page);
    assert.deepEqual((await kept(page)).lists.map((l) => l.id), ['groceries']);
    await restartOffline(page, context, '#/shopping');
    await ready(page);
    await note(page).waitFor();
    await line(page, 'cream').waitFor();
  }));

test('offline start: a list that was never read here says so; the default list is offered', () =>
  withPage({ ...OPTS, hash: '#/shopping' }, async ({ page, context }) => {
    await ready(page);
    await workerReady(page);
    await copyKept(page);
    await restartOffline(page, context, '#/shopping/costco');
    await page.getByRole('heading', { name: 'This list is not kept on this device' }).waitFor();
    await page.getByRole('link', { name: 'Open the default list' }).click();
    await ready(page);
    await note(page).waitFor();
  }));

// ---- the age of a copy -----------------------------------------------------------------------------

test('a copy older than a day is shown with a warning; one older than 7 days is deleted', () =>
  withPage({ ...OPTS, hash: '#/shopping' }, async ({ page, context }) => {
    await ready(page);
    await workerReady(page);
    await copyKept(page);
    await context.setOffline(true);
    await age(page, 25 * 60 * 60 * 1000);
    await page.reload();
    await ready(page);
    const n = note(page);
    await n.waitFor();
    assert.equal(await n.evaluate((x) => x.classList.contains('is-stale') && x.classList.contains('banner-warn')), true);
    assert.match(await n.textContent(), /This copy is more than a day old\.Saved copy from .+\d{1,2}[:.]\d{2}.*\. The list may have changed since\. Ticks are sent when the connection is back\./);
    await line(page, 'cream').waitFor();
    // 7 days and a bit: neither the list nor the saved session is used any more
    await age(page, 7 * DAY + 60000);
    await page.reload();
    await page.waitForFunction(() => document.documentElement.dataset.ready === 'true');
    await page.locator('#connection-banner', { hasText: 'Nothing can be saved until the connection is back.' }).waitFor();
    assert.equal(await page.getByRole('heading', { name: 'Groceries' }).count(), 0);
    assert.equal(await note(page).count(), 0);
    await until(page, async () => {
      const db = await new Promise((res) => { const r = indexedDB.open('simmer-offline'); r.onsuccess = () => res(r.result); });
      const got = await new Promise((res) => { const r = db.transaction('meta').objectStore('meta').get('me'); r.onsuccess = () => res(r.result); });
      db.close();
      return got === undefined;
    });
  }));

test('a copy of 6 days is still shown; the session of 6 days too', () =>
  withPage({ ...OPTS, hash: '#/shopping' }, async ({ page, context }) => {
    await ready(page);
    await workerReady(page);
    await copyKept(page);
    await context.setOffline(true);
    await age(page, 6 * DAY);
    await page.reload();
    await ready(page);
    await note(page).waitFor();
    assert.equal((await kept(page)).lists.length, 1);
  }));

// ---- the connection goes and comes back under an open page ----------------------------------------

test('the connection drops under an open list: the copy with the note; back after a full read', () =>
  withPage({ ...OPTS, hash: '#/shopping' }, async ({ page, stub, context }) => {
    await ready(page);
    await workerReady(page);
    await copyKept(page);
    assert.ok(await page.locator('.shop-check').count() > 3);
    await context.setOffline(true);
    await poke(page);
    await note(page).waitFor();
    assert.ok(await page.locator('.shop-check').count() > 3);
    assert.equal(await page.locator('.shop-add').count(), 0);
    assert.equal(await page.locator('.shop-more').count(), 0);
    // somebody ticks a line at home meanwhile
    stub.shopEdit('groceries', (s) => { s.items.get('cream').checked = true; s.items.get('cream').checked_by = 'bo'; });
    const reads = stub.log.filter((r) => r.method === 'GET' && r.path === '/api/shopping/lists/groceries').length;
    await context.setOffline(false);
    await poke(page);
    await note(page).waitFor({ state: 'detached' });
    assert.equal(stub.log.filter((r) => r.method === 'GET' && r.path === '/api/shopping/lists/groceries').length, reads + 1, 'the list was read in full');
    assert.ok(await page.locator('.shop-check').count() > 3);
    await page.locator('.shop-cart .shop-line[data-item-id="cream"]').waitFor();
    await page.locator('#connection-banner').waitFor({ state: 'detached' });
    // and a tick goes through
    await line(page, 'onions').locator('.shop-check').check();
    await waitForRequests(stub, 'POST', '/api/shopping/lists/groceries/check');
  }));

test('coming back after an offline start: the session is the server’s again and the list can be changed', () =>
  withPage({ ...OPTS, hash: '#/shopping' }, async ({ page, stub, context }) => {
    await ready(page);
    await workerReady(page);
    await copyKept(page);
    await restartOffline(page, context);
    await ready(page);
    await note(page).waitFor();
    const mes = stub.log.filter((r) => r.path === '/api/me').length;
    await context.setOffline(false);
    await poke(page);
    await note(page).waitFor({ state: 'detached' });
    await page.locator('.shop-check').first().waitFor();
    assert.ok(stub.log.filter((r) => r.path === '/api/me').length > mes, 'GET /api/me was asked again');
    await line(page, 'onions').locator('.shop-check').check();
    const [post] = await waitForRequests(stub, 'POST', '/api/shopping/lists/groceries/check');
    assert.equal(post.status, 200, 'with the CSRF token of the new session');
    assert.ok(post.headers['x-csrf-token']);
  }));

// ---- what is kept, and for whom ----------------------------------------------------------------

test('what is kept holds no token: the saved answer has no CSRF token, the copy carries its owner', () =>
  withPage({ ...OPTS, hash: '#/shopping' }, async ({ page }) => {
    await ready(page);
    await copyKept(page);
    const k = await kept(page);
    assert.equal(k.me.owner, 'alice');
    assert.equal(k.me.body.uid, 'alice');
    assert.equal(k.me.body.csrf, null);
    assert.equal(k.me.body.shopping.offline, true);
    assert.deepEqual(k.lists.map((l) => [l.id, l.owner]), [['groceries', 'alice']]);
    assert.equal(k.summaries.default_id, 'groceries');
    assert.equal(k.summaries.owner, 'alice');
    const all = JSON.stringify(await page.evaluate(async () => {
      const db = await new Promise((res) => { const r = indexedDB.open('simmer-offline'); r.onsuccess = () => res(r.result); });
      const dump = {};
      for (const s of db.objectStoreNames) dump[s] = await new Promise((res) => { const r = db.transaction(s).objectStore(s).getAll(); r.onsuccess = () => res(r.result); });
      db.close();
      return dump;
    }));
    const csrf = await page.evaluate(async () => (await (await fetch('/api/me')).json()).csrf);
    assert.ok(csrf && !all.includes(csrf), 'the CSRF token is nowhere in what is kept');
    assert.ok(!/simmer_session|password/i.test(all));
  }));

test('logging out deletes the copies', () =>
  withPage({ ...OPTS, hash: '#/shopping' }, async ({ page }) => {
    await ready(page);
    await copyKept(page);
    await page.getByRole('button', { name: 'Menu, logged in as alice' }).click();
    await page.getByRole('menuitem', { name: 'Log out' }).click();
    await page.locator('#toasts .toast', { hasText: 'You are logged out.' }).waitFor();
    await page.waitForTimeout(200);
    const k = await kept(page);
    assert.deepEqual(k.lists, []);
    assert.equal(k.me, null);
    assert.equal(k.summaries, null);
  }));

test('logging out without the server: the copies go all the same, and the page says the server was not told', () =>
  withPage({ ...OPTS, hash: '#/shopping' }, async ({ page, context }) => {
    await ready(page);
    await workerReady(page);
    await copyKept(page);
    await context.setOffline(true);
    await page.getByRole('button', { name: 'Menu, logged in as alice' }).click();
    await page.getByRole('menuitem', { name: 'Log out' }).click();
    const w = page.locator('#logout-warning');
    await w.waitFor();
    assert.match(await w.textContent(), /it was not told that you logged out: this device is still logged in there\. Log out again when the connection is back\. The shopping lists kept on this device were deleted\./);
    const k = await kept(page);
    assert.deepEqual(k.lists, []);
    assert.equal(k.me, null);
    // a start without the server now has nothing to show
    await page.reload();
    await page.waitForFunction(() => document.documentElement.dataset.ready === 'true');
    await page.locator('#connection-banner', { hasText: 'Nothing can be saved until the connection is back.' }).waitFor();
    assert.equal(await page.getByRole('heading', { name: 'Groceries' }).count(), 0);
  }));

test('another user: the copies of the user before are deleted, and the new user gets their own', () =>
  withPage({ ...OPTS, hash: '#/shopping' }, async ({ page, context }) => {
    await ready(page);
    await copyKept(page);
    // bob logs in on this device (another session cookie), and the page starts again
    const r = await context.request.post('/api/login', { data: { uid: 'bob', password: 'pw' } });
    assert.equal(r.status(), 200);
    await page.reload();
    await ready(page);
    await copyKept(page, 'groceries', 'bob');
    const k = await kept(page);
    assert.deepEqual(k.lists.map((l) => l.owner), ['bob']);
    assert.equal(k.me.owner, 'bob');
    assert.equal(k.summaries.owner, 'bob');
  }));

test('another user through the login form: the copies of the user before go at once', () =>
  withPage({ ...OPTS, hash: '#/shopping' }, async ({ page, stub }) => {
    await ready(page);
    await copyKept(page);
    // alice's session ended on the server; the page finds out and bob logs in on it
    stub.sessions.clear();
    await page.reload();
    await page.getByRole('heading', { name: 'Log in', level: 1 }).waitFor();
    await page.getByLabel('User name').fill('bob');
    await page.getByLabel('Password', { exact: true }).fill('pw');
    await page.getByRole('button', { name: 'Log in' }).click();
    await page.getByRole('button', { name: 'Menu, logged in as bob' }).waitFor();
    await page.waitForTimeout(200);
    const k = await kept(page);
    assert.ok(k.lists.every((l) => l.owner === 'bob'), JSON.stringify(k.lists));
    assert.ok(!k.me || k.me.owner === 'bob');
  }));

test('a session that ended: on return the copies are deleted', () =>
  // a request of the old session may get its 401 (a slow machine sends one more before the reload)
  withPage({ ...OPTS, hash: '#/shopping', allowHttp: [401] }, async ({ page, stub }) => {
    await ready(page);
    await copyKept(page);
    stub.sessions.clear();
    await page.reload();
    await page.waitForFunction(() => document.documentElement.dataset.ready === 'true');
    await page.getByRole('heading', { name: 'Log in', level: 1 }).waitFor();
    await page.waitForTimeout(200);
    const k = await kept(page);
    assert.deepEqual(k.lists, []);
    assert.equal(k.me, null);
  }));

test('a 401 under an open page deletes the copies', () =>
  withPage({ ...OPTS, hash: '#/shopping', allowHttp: [401] }, async ({ page, stub }) => {
    await ready(page);
    await copyKept(page);
    stub.sessions.clear();
    await line(page, 'onions').locator('.shop-check').click();
    await until(page, async () => {
      const db = await new Promise((res) => { const r = indexedDB.open('simmer-offline'); r.onsuccess = () => res(r.result); });
      const n = await new Promise((res) => { const r = db.transaction('lists').objectStore('lists').count(); r.onsuccess = () => res(r.result); });
      db.close();
      return n === 0;
    });
  }));

test('the lists switched off for this visitor: on return the copies are deleted, the worker stays', () =>
  withPage({ ...OPTS, hash: '#/shopping' }, async ({ page, stub }) => {
    await ready(page);
    await workerReady(page);
    await copyKept(page);
    stub.opts.access = { levels: { shopping_read: 'admin' } };
    await page.reload();
    await page.waitForFunction(() => document.documentElement.dataset.ready === 'true');
    await page.getByRole('heading', { name: 'Not available', level: 1 }).waitFor();
    await page.waitForTimeout(200);
    const k = await kept(page);
    assert.deepEqual(k.lists, []);
    assert.equal(k.me, null);
    assert.equal(await page.evaluate(async () => (await navigator.serviceWorker.getRegistrations()).length), 1);
  }));

// ---- ticks made without the server -----------------------------------------------------------------

/** The entries of the outbox, oldest first. Never creates the database. */
async function queued(page) {
  return page.evaluate(async () => {
    if (!(await indexedDB.databases()).some((d) => d.name === 'simmer-offline')) return [];
    const db = await new Promise((res) => { const r = indexedDB.open('simmer-offline'); r.onsuccess = () => res(r.result); });
    const all = db.objectStoreNames.contains('outbox')
      ? await new Promise((res) => { const r = db.transaction('outbox').objectStore('outbox').getAll(); r.onsuccess = () => res(r.result); })
      : [];
    db.close();
    return all.sort((a, b) => a.at - b.at);
  });
}
const checks = (stub) => stub.requests('POST', '/api/shopping/lists/groceries/check');
const sentToast = (page, words) => page.locator('#toasts .toast', { hasText: words });

/** The page of an open list, with the worker and the copy in place, and then no server. */
async function offlineList(page, context) {
  await ready(page);
  await workerReady(page);
  await copyKept(page);
  await context.setOffline(true);
  await poke(page);
  await note(page).waitFor();
}

test('offline: lines can be ticked and unticked; each is kept with the state wanted last, and nothing else can be changed', () =>
  withPage({ ...OPTS, hash: '#/shopping' }, async ({ page, stub, context }) => {
    await offlineList(page, context);
    assert.match(await note(page).textContent(), /^Saved copy from .+\. Ticks are sent when the connection is back\.$/);
    await line(page, 'cream').locator('.shop-check').check();
    await page.locator('.shop-cart .shop-line[data-item-id="cream"]').waitFor();
    await page.waitForFunction(() => /1 tick waiting to be sent\./.test(document.querySelector('.shop-offline')?.textContent || ''));
    await line(page, 'towels').locator('.shop-check').check();
    await page.waitForFunction(() => /2 ticks waiting to be sent\./.test(document.querySelector('.shop-offline')?.textContent || ''));
    // broth was in the cart: back on the list
    await line(page, 'broth').locator('.shop-check').uncheck();
    await page.locator('.shop-group:not(.shop-cart) .shop-line[data-item-id="broth"]').waitFor();
    // ticked and unticked again: one entry, with the last state
    await line(page, 'cream').locator('.shop-check').uncheck();
    await page.waitForFunction(() => /3 ticks waiting to be sent\./.test(document.querySelector('.shop-offline')?.textContent || ''));
    const q = await queued(page);
    assert.deepEqual(q.map((e) => [e.list, e.item, e.checked, e.owner]).sort(), [['groceries', 'broth', false, 'alice'], ['groceries', 'cream', false, 'alice'], ['groceries', 'towels', true, 'alice']]);
    assert.equal(new Set(q.map((e) => e.key)).size, 1, 'one request for the list, so one key');
    assert.match(q[0].key, /^[0-9a-f-]{36}$/);
    assert.ok(q.every((e) => typeof e.at === 'number' && e.tried === false));
    // nothing was sent, and no error is shown
    assert.equal(checks(stub).length, 0);
    assert.equal(await page.locator('.shop-msg .banner').count(), 0);
    // add, edit, delete and Clear stay away
    assert.equal(await page.locator('.shop-add').count(), 0);
    assert.equal(await page.locator('.shop-more').count(), 0);
    assert.equal(await page.locator('.shop-clear').count(), 0);
    assert.equal(await page.locator('.shop-recipe-more').count(), 0);
    // a start without the server shows the same: the ticks are on the copy
    await page.reload();
    await ready(page);
    await page.locator('.shop-cart .shop-line[data-item-id="towels"]').waitFor();
    assert.equal(await line(page, 'cream').locator('.shop-check').isChecked(), false);
    assert.equal(await line(page, 'broth').locator('.shop-check').isChecked(), false);
    assert.match(await note(page).textContent(), /3 ticks waiting to be sent\./);
    // and Undo of a tick works there too
    await line(page, 'garlic').locator('.shop-check').check();
    await page.locator('#toasts .toast', { hasText: 'Ticked' }).getByRole('button', { name: 'Undo' }).click();
    await page.locator('.shop-group:not(.shop-cart) .shop-line[data-item-id="garlic"]').waitFor();
    assert.equal((await queued(page)).find((e) => e.item === 'garlic').checked, false);
  }));

test('back online: the ticks go out in one request with the key kept with them, then the list is read in full', () =>
  withPage({ ...OPTS, hash: '#/shopping' }, async ({ page, stub, context }) => {
    await offlineList(page, context);
    await line(page, 'cream').locator('.shop-check').check();
    await line(page, 'towels').locator('.shop-check').check();
    await line(page, 'broth').locator('.shop-check').uncheck();
    await page.waitForFunction(() => /3 ticks waiting/.test(document.querySelector('.shop-offline')?.textContent || ''));
    const q = await queued(page);
    // somebody at home ticked the onions meanwhile
    stub.shopEdit('groceries', (s) => { s.items.get('onions').checked = true; });
    const reads = stub.requests('GET', '/api/shopping/lists/groceries').length;
    await context.setOffline(false);
    await poke(page);
    await sentToast(page, '3 ticks were sent.').waitFor();
    await note(page).waitFor({ state: 'detached' });
    const sent = checks(stub);
    assert.equal(sent.length, 1, 'one request for the list');
    assert.equal(sent[0].headers['idempotency-key'], q[0].key);
    assert.deepEqual(sent[0].body.items.map((x) => [x.id, x.checked]).sort(), [['broth', false], ['cream', true], ['towels', true]]);
    assert.ok(sent[0].headers['x-csrf-token']);
    assert.ok(stub.requests('GET', '/api/shopping/lists/groceries').length > reads, 'the list was read in full after it');
    const s = stub.shopState().items;
    assert.deepEqual([s.get('cream').checked, s.get('towels').checked, s.get('broth').checked], [true, true, false]);
    assert.deepEqual(await queued(page), []);
    // the page shows the server's list: their tick and ours
    await page.locator('.shop-cart .shop-line[data-item-id="onions"]').waitFor();
    await page.locator('.shop-cart .shop-line[data-item-id="cream"]').waitFor();
    assert.ok(await page.locator('.shop-add').count() > 0, 'and it can be changed again');
  }));

test('a start without the server, ticks, and the server comes back: the session is loaded first, then the ticks are sent', () =>
  withPage({ ...OPTS, hash: '#/shopping' }, async ({ page, stub, context }) => {
    await ready(page);
    await workerReady(page);
    await copyKept(page);
    await restartOffline(page, context);
    await ready(page);
    await line(page, 'cream').locator('.shop-check').check();
    await page.waitForFunction(() => /1 tick waiting/.test(document.querySelector('.shop-offline')?.textContent || ''));
    const before = stub.log.length;
    await context.setOffline(false);
    await poke(page);
    await sentToast(page, '1 tick was sent.').waitFor();
    const after = stub.log.slice(before).map((r) => `${r.method} ${r.path}`);
    assert.ok(after.indexOf('GET /api/me') >= 0 && after.indexOf('GET /api/me') < after.indexOf('POST /api/shopping/lists/groceries/check'), after.join(', '));
    assert.equal(checks(stub)[0].status, 200);
    assert.equal(stub.shopState().items.get('cream').checked, true);
    await note(page).waitFor({ state: 'detached' });
  }));

test('an answer that got lost: the same request goes out again with the same key; a line ticked again gets a new one', () =>
  withPage({ ...OPTS, hash: '#/shopping', allowConsole: [...GONE, /ERR_CONTENT_LENGTH_MISMATCH/] }, async ({ page, stub, context }) => {
    await offlineList(page, context);
    await line(page, 'cream').locator('.shop-check').check();
    await line(page, 'towels').locator('.shop-check').check();
    await page.waitForFunction(() => /2 ticks waiting/.test(document.querySelector('.shop-offline')?.textContent || ''));
    const key = (await queued(page))[0].key;
    // the server takes each request, and the connection breaks before its answer arrives
    stub.loseAnswers('POST', '/api/shopping/lists/groceries/check', 1000);
    await context.setOffline(false);
    await poke(page);
    for (let i = 0; i < 200 && checks(stub).length < 2; i++) { await page.waitForTimeout(40); if (i % 25 === 24) await poke(page); }
    // every try is the same request: same key, same lines; the ticks are still kept, as tried
    const tries = checks(stub);
    assert.ok(tries.length >= 2);
    assert.ok(tries.every((r) => r.headers['idempotency-key'] === key && r.lost));
    assert.ok(tries.every((r) => JSON.stringify(r.body) === JSON.stringify(tries[0].body)));
    assert.equal(stub.shopState().items.get('cream').checked, true, 'the server had applied it');
    let q = await queued(page);
    assert.deepEqual(q.map((e) => [e.item, e.key, e.tried]).sort(), [['cream', key, true], ['towels', key, true]]);
    assert.match(await note(page).textContent(), /2 ticks waiting to be sent\./);
    // a line of a request that was tried is ticked again: what goes out differs, so the key does
    await context.setOffline(true);
    await poke(page);
    await page.waitForFunction(() => /^Saved copy/.test(document.querySelector('.shop-offline')?.textContent || ''));
    await line(page, 'cream').locator('.shop-check').uncheck();
    await until(page, async () => {
      const db = await new Promise((res) => { const r = indexedDB.open('simmer-offline'); r.onsuccess = () => res(r.result); });
      const e = await new Promise((res) => { const r = db.transaction('outbox').objectStore('outbox').get('groceries\ncream'); r.onsuccess = () => res(r.result); });
      db.close();
      return e && e.checked === false;
    });
    q = await queued(page);
    assert.equal(q.length, 2);
    assert.equal(new Set(q.map((e) => e.key)).size, 1);
    assert.notEqual(q[0].key, key);
    assert.ok(q.every((e) => e.tried === false));
    // the answers arrive again: one request with the new key, and the server's record of the old one is untouched
    stub.lostAnswers.length = 0;
    await context.setOffline(false);
    await poke(page);
    await sentToast(page, '2 ticks were sent.').waitFor();
    const last = checks(stub).at(-1);
    assert.equal(last.headers['idempotency-key'], q[0].key);
    assert.equal(last.status, 200);
    assert.equal(stub.shopState().items.get('cream').checked, false);
    assert.deepEqual(await queued(page), []);
  }));

test('lines that were removed meanwhile are said, once', () =>
  withPage({ ...OPTS, hash: '#/shopping' }, async ({ page, stub, context }) => {
    await offlineList(page, context);
    for (const id of ['cream', 'towels', 'garlic']) await line(page, id).locator('.shop-check').check();
    await page.waitForFunction(() => /3 ticks waiting/.test(document.querySelector('.shop-offline')?.textContent || ''));
    // two of them are deleted at home meanwhile
    stub.shopEdit('groceries', (s) => { s.items.get('towels').gone = true; s.items.get('garlic').gone = true; });
    await context.setOffline(false);
    await poke(page);
    await sentToast(page, '1 tick was sent. 2 lines were removed meanwhile.').waitFor();
    assert.deepEqual(await queued(page), []);
    assert.equal(await line(page, 'towels').count(), 0);
    await page.locator('.shop-cart .shop-line[data-item-id="cream"]').waitFor();
  }));

test('a 401 while sending: the ticks stay and wait for the login, and go out after it', () =>
  withPage({ ...OPTS, hash: '#/shopping', allowHttp: [401] }, async ({ page, stub, context }) => {
    await offlineList(page, context);
    await line(page, 'cream').locator('.shop-check').check();
    await line(page, 'towels').locator('.shop-check').check();
    await page.waitForFunction(() => /2 ticks waiting/.test(document.querySelector('.shop-offline')?.textContent || ''));
    const key = (await queued(page))[0].key;
    // the session ends on the server just as the ticks go out: GET /api/me still knew it
    stub.endSessionsAt('POST', '/api/shopping/lists/groceries/check');
    await context.setOffline(false);
    await poke(page);
    await sentToast(page, '2 ticks are waiting to be sent. Log in to send them.').waitFor();
    assert.equal(checks(stub).at(-1).status, 401);
    assert.equal((await queued(page)).length, 2, 'the ticks are kept');
    assert.equal((await kept(page)).lists.length, 0, 'the copies are not');
    // the login, as the same user
    await page.getByRole('heading', { name: 'Log in', level: 1 }).waitFor();
    await page.getByLabel('User name').fill('alice');
    await page.getByLabel('Password', { exact: true }).fill('pw');
    await page.getByRole('button', { name: 'Log in' }).click();
    await sentToast(page, '2 ticks were sent.').waitFor();
    const ok = checks(stub).at(-1);
    assert.equal(ok.status, 200);
    assert.equal(ok.headers['idempotency-key'], key);
    assert.deepEqual(await queued(page), []);
    assert.equal(stub.shopState().items.get('towels').checked, true);
  }));

test('a session that ended while away: the ticks wait for the login', () =>
  withPage({ ...OPTS, hash: '#/shopping' }, async ({ page, stub, context }) => {
    await offlineList(page, context);
    await line(page, 'cream').locator('.shop-check').check();
    await page.waitForFunction(() => /1 tick waiting/.test(document.querySelector('.shop-offline')?.textContent || ''));
    stub.sessions.clear();
    await context.setOffline(false);
    await poke(page);
    await sentToast(page, '1 tick is waiting to be sent. Log in to send it.').waitFor();
    assert.equal(checks(stub).length, 0, 'nothing is sent without a login');
    // the same after a start of the page
    await page.reload();
    await sentToast(page, '1 tick is waiting to be sent. Log in to send it.').waitFor();
    assert.equal(checks(stub).length, 0);
    assert.equal((await queued(page)).length, 1);
  }));

test('another user logs in: the ticks of the user before are dropped, with a notice, and never sent', () =>
  withPage({ ...OPTS, hash: '#/shopping' }, async ({ page, stub, context }) => {
    await offlineList(page, context);
    await line(page, 'cream').locator('.shop-check').check();
    await line(page, 'towels').locator('.shop-check').check();
    await page.waitForFunction(() => /2 ticks waiting/.test(document.querySelector('.shop-offline')?.textContent || ''));
    // bob logs in on this device (another tab) before the connection is back in this one
    const r = await context.request.post('/api/login', { data: { uid: 'bob', password: 'pw' } });
    assert.equal(r.status(), 200);
    await context.setOffline(false);
    await poke(page);
    await sentToast(page, '2 ticks made on this device by another user were not sent: you are logged in as bob now.').waitFor();
    await ready(page);
    assert.equal(checks(stub).length, 0);
    assert.deepEqual(await queued(page), []);
    assert.equal(stub.shopState().items.get('cream').checked, false);
    assert.equal(await note(page).count(), 0);
  }));

test('a list that was deleted meanwhile: its ticks are dropped, with a notice', () =>
  withPage({ ...OPTS, hash: '#/shopping', allowHttp: [404] }, async ({ page, stub, context }) => {
    await offlineList(page, context);
    await line(page, 'cream').locator('.shop-check').check();
    await page.waitForFunction(() => /1 tick waiting/.test(document.querySelector('.shop-offline')?.textContent || ''));
    stub.shopState().lists.delete('groceries');
    await context.setOffline(false);
    await poke(page);
    await sentToast(page, 'A list was deleted meanwhile, so 1 tick was dropped.').waitFor();
    assert.deepEqual(await queued(page), []);
    assert.deepEqual((await kept(page)).lists.filter((l) => l.id === 'groceries'), []);
  }));

test('more than 200 ticks for a list go out in requests of at most 200, each with its key', () =>
  withPage({ ...OPTS, hash: '#/shopping' }, async ({ page, stub, context }) => {
    await offlineList(page, context);
    await page.evaluate(async () => {
      const m = await import('/assets/js/core/outbox.js');
      for (let i = 0; i < 205; i++) await m.add('groceries', 'line-' + i, true);
    });
    const q = await queued(page);
    assert.equal(q.length, 205);
    const keys = [...new Set(q.map((e) => e.key))];
    assert.deepEqual(keys.map((k) => q.filter((e) => e.key === k).length).sort((a, b) => a - b), [5, 200]);
    await context.setOffline(false);
    await poke(page);
    await sentToast(page, '205 lines were removed meanwhile.').waitFor();
    const sent = checks(stub);
    assert.deepEqual(sent.map((r) => r.body.items.length).sort((a, b) => a - b), [5, 200]);
    assert.deepEqual(sent.map((r) => r.headers['idempotency-key']).sort(), [...keys].sort());
    assert.ok(sent.every((r) => r.status === 200));
    assert.deepEqual(await queued(page), []);
  }));

test('a tick whose request gets no answer is kept, not lost and not shown as an error', () =>
  withPage({ ...OPTS, hash: '#/shopping' }, async ({ page, stub, context }) => {
    await ready(page);
    await workerReady(page);
    await copyKept(page);
    // the connection is gone and the page has not noticed yet
    await context.setOffline(true);
    await line(page, 'cream').locator('.shop-check').check();
    await note(page).waitFor();
    await page.waitForFunction(() => /1 tick waiting/.test(document.querySelector('.shop-offline')?.textContent || ''));
    await page.locator('.shop-cart .shop-line[data-item-id="cream"]').waitFor();
    assert.equal(await page.locator('.shop-msg .banner').count(), 0);
    assert.equal((await queued(page)).length, 1);
    await context.setOffline(false);
    await poke(page);
    await sentToast(page, '1 tick was sent.').waitFor();
    assert.equal(stub.shopState().items.get('cream').checked, true);
  }));

test('logging out without the server deletes the ticks that wait, with the copies', () =>
  withPage({ ...OPTS, hash: '#/shopping' }, async ({ page, context }) => {
    await offlineList(page, context);
    await line(page, 'cream').locator('.shop-check').check();
    await page.waitForFunction(() => /1 tick waiting/.test(document.querySelector('.shop-offline')?.textContent || ''));
    await page.getByRole('button', { name: 'Menu, logged in as alice' }).click();
    await page.getByRole('menuitem', { name: 'Log out' }).click();
    await page.locator('#logout-warning').waitFor();
    assert.match(await page.locator('#logout-warning').textContent(), /The shopping lists kept on this device were deleted, and 1 tick that was waiting to be sent\./);
    assert.deepEqual(await queued(page), []);
    assert.deepEqual((await kept(page)).lists, []);
  }));

test('a visitor who may not change the lists gets the copy to read, without tick boxes', () =>
  withPage({ ...OPTS, hash: '#/shopping', stub: { ...STUB, access: { levels: { shopping_write: 'admin' } } } }, async ({ page, context }) => {
    await offlineList(page, context);
    assert.match(await note(page).textContent(), /^Saved copy from [^.]+\.$/);
    assert.equal(await page.locator('.shop-check').count(), 0);
    assert.ok(await page.locator('.shop-tick.is-static').count() > 3);
  }));

// ---- the setting ---------------------------------------------------------------------------------

test('Settings: an administrator switches offline use on, and GET /api/me follows', () =>
  withPage({ hash: '#/settings/shopping', login: 'alice', stub: { shopping: ON, shoppingSeed: SAMPLE, admins: ['alice'] }, timeout: 10000 }, async ({ page, stub }) => {
    const box = page.getByRole('checkbox', { name: 'Use without a connection' });
    await box.waitFor();
    assert.equal(await box.isChecked(), false);
    assert.match(await page.locator('.cfg-shopping').textContent(), /A phone keeps the page and a copy of the lists/);
    await box.check();
    await page.getByRole('button', { name: 'Save' }).first().click();
    const [put] = await waitForRequests(stub, 'PUT', '/api/settings');
    assert.equal(put.body.set['shopping.offline'], true);
    await until(page, async () => (await (await fetch('/api/me')).json()).shopping.offline === true);
  }));
