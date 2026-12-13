'use strict';
// The page and its files as the REAL server sends them (examples/ui_server.rs, src/assets.rs):
// versioned, immutable script and style addresses, the page revalidated with a 304, a tab
// left open across an upgrade of the server, and the service worker build.rs generates.
const { test, after } = require('node:test');
const { withRealPage, closeBrowser, available, assert } = require('../lib/real-server.cjs');
after(closeBrowser);

const skip = available() ? false : 'dev/cargo.sh not found (set RECIPE_CARGO)';

/** The asset version the server's page links (`/assets/v/<version>/...`). */
async function versionOf(page) {
  const html = await (await page.request.get('/')).text();
  const m = html.match(/\/assets\/v\/([0-9a-f]{16})\//);
  assert.ok(m, 'the page links versioned addresses');
  return m[1];
}

test('a reload asks for the page only (304); scripts and styles come from the browser cache', { skip }, () =>
  withRealPage({}, async ({ page, context }) => {
    await page.locator('.recipe-card').first().waitFor();
    const v = await versionOf(page);
    const cdp = await context.newCDPSession(page);
    await cdp.send('Network.enable');
    const reqs = new Map();
    cdp.on('Network.requestWillBeSent', (e) => reqs.set(e.requestId, { url: new URL(e.request.url), cached: false, status: 0 }));
    cdp.on('Network.requestServedFromCache', (e) => { const r = reqs.get(e.requestId); if (r) r.cached = true; });
    cdp.on('Network.responseReceived', (e) => {
      const r = reqs.get(e.requestId);
      if (!r) return;
      r.status = e.response.status;
      if (e.response.fromDiskCache) r.cached = true;
    });
    // the status on the wire: Chromium reports a revalidated page as 200 from its cache
    cdp.on('Network.responseReceivedExtraInfo', (e) => { const r = reqs.get(e.requestId); if (r) r.wire = e.statusCode; });
    await page.reload();
    await page.locator('.recipe-card').first().waitFor();
    await page.waitForLoadState('networkidle');
    const statics = [...reqs.values()].filter((r) => r.url.pathname === '/' || r.url.pathname.startsWith('/assets/'));
    const network = statics.filter((r) => !r.cached);
    assert.deepEqual(network.map((r) => `${r.wire || r.status} ${r.url.pathname}`), ['304 /'], 'only the page goes over the network, and it is not modified');
    const cached = statics.filter((r) => r.cached).map((r) => r.url.pathname);
    assert.ok(cached.includes(`/assets/v/${v}/js/main.js`) && cached.includes(`/assets/v/${v}/css/app.css`), cached.join(', '));
    assert.ok(cached.every((p) => p.startsWith(`/assets/v/${v}/`)), 'every script and style is versioned: ' + cached.join(', '));
  }));

test('a tab open across an upgrade: what it has keeps working, what it loads later says so and offers a reload', { skip }, () =>
  withRealPage({ allowHttp: [404], allowConsole: [/Failed to fetch dynamically imported module/] }, async ({ page }) => {
    // The tab is open on build `v` (the page withRealPage loaded). The upgrade: from now on the
    // server has another build, so it answers `v`'s addresses the way it answers any version that
    // is not its own; here every request for `v` is forwarded to the real server under a version
    // it does not have, which gives exactly that answer. (One test server cannot change its build,
    // and a page fulfilled by the test would lose its private-network rights in Chromium, so the
    // page itself is left alone.) Reloading ends the simulation: the page of "the new build".
    await page.locator('.recipe-card').first().waitFor();
    const v = await versionOf(page);
    const other = v.startsWith('0') ? '1'.repeat(16) : '0'.repeat(16);
    const upgrade = async (route) => {
      const r = await route.fetch({ url: route.request().url().replace(`/assets/v/${v}/`, `/assets/v/${other}/`) });
      await route.fulfill({ response: r });
    };
    await page.route(`**/assets/v/${v}/**`, upgrade);
    const gone = await page.request.get(`/assets/v/${other}/js/views/share.js`);
    assert.equal(gone.status(), 404, "another build's files are not served");
    assert.match(gone.headers()['cache-control'], /no-cache/);
    assert.match(await gone.text(), /another version of Simmer/);
    // what is loaded keeps working: the menu, the search on the list
    await page.getByLabel('Search recipes').fill('zzzz-nothing');
    await page.locator('main .result-count').filter({ hasText: /No recipes/i }).waitFor();
    await page.getByLabel('Search recipes').fill('');
    await page.locator('.recipe-card').first().waitFor();
    // a dialog that was not loaded yet: the visitor is told, with a way out, and nothing opens
    await page.getByRole('button', { name: 'Menu, logged in as alice' }).click();
    await page.getByRole('menuitem', { name: 'Open on phone' }).click();
    const t = page.locator('#toasts .toast[data-kind="error"]');
    await t.waitFor();
    assert.match(await t.textContent(), /could not be loaded.*If Simmer was updated since this page was opened, reload the page/s);
    assert.equal(await page.getByRole('dialog').count(), 0);
    // a page whose module was not loaded yet: the router says so in the page
    await page.locator('.recipe-card').first().click();
    await page.locator('main .banner').filter({ hasText: 'could not be loaded' }).waitFor();
    // Reload page: the new build's page, and everything works again
    await page.unroute(`**/assets/v/${v}/**`, upgrade);
    await t.getByRole('button', { name: 'Reload page' }).click();
    await page.locator('h1.recipe-title').waitFor();
    await page.getByRole('button', { name: 'Menu, logged in as alice' }).click();
    await page.getByRole('menuitem', { name: 'Open on phone' }).click();
    await page.getByRole('dialog', { name: 'Open on your phone' }).waitFor();
  }));

test('the printed recipe has its QR code when printed from the Print item', { skip }, () =>
  withRealPage({}, async ({ page }) => {
    await page.locator('.recipe-card').first().click();
    await page.locator('h1.recipe-title').waitFor();
    await page.evaluate(() => { window.__printed = 0; window.print = () => { window.__printed += 1; window.__qr = document.querySelectorAll('.recipe-print-links svg.print-qr path').length; }; });
    await page.getByRole('button', { name: 'More actions' }).first().click();
    await page.getByRole('menu', { name: 'More actions' }).getByRole('menuitem', { name: 'Print' }).click();
    await page.waitForFunction(() => window.__printed === 1);
    assert.ok(await page.evaluate(() => window.__qr) >= 1, 'the QR code is drawn before the print dialog opens');
    await page.emulateMedia({ media: 'print' });
    assert.equal(await page.locator('.recipe-print-links').isVisible(), true);
    assert.equal(await page.locator('.topbar').isVisible(), false, 'print.css applies on paper (media="print")');
    await page.emulateMedia({ media: 'screen' });
    assert.equal(await page.locator('.topbar').isVisible(), true, 'and not on screen');
  }));

test('the generated service worker: it keeps the page and the versioned files, and the app opens on the shopping list without the server', { skip }, () =>
  withRealPage({ serverArgs: ['--shopping', '--offline'], secure: true, hash: '#/shopping', allowConsole: [/ERR_INTERNET_DISCONNECTED/, /ERR_FAILED/, /Failed to fetch/] }, async ({ page, context }) => {
    await page.locator('.shop-add').waitFor();
    const title = await page.getByRole('heading', { level: 1 }).first().textContent();
    // a line to tick later
    await page.locator('.shop-add input').first().fill('oat milk');
    await page.locator('.shop-add input').first().press('Enter');
    await page.locator('.shop-line', { hasText: 'oat milk' }).waitFor();
    const v = await versionOf(page);
    // /sw.js as the server sends it: this build's worker, revalidated
    const sw = await page.request.get('/sw.js');
    assert.equal(sw.headers()['cache-control'], 'no-cache');
    const script = await sw.text();
    const build = script.match(/const BUILD = \{ shell: "([0-9a-f]{16})", assets: "([0-9a-f]{16})", precache: \[(.*)\] \}; \/\/ @simmer-build/);
    assert.ok(build, 'the line build.rs writes');
    assert.equal(build[2], v, 'the asset version of the page');
    const list = JSON.parse('[' + build[3] + ']');
    assert.ok(list.includes('/') && list.includes(`/assets/v/${v}/js/main.js`) && list.includes(`/assets/v/${v}/css/app.css`) && list.includes(`/assets/v/${v}/js/views/shopping-list.js`), list.join(', '));
    // the worker installs: every address of the list is in the cache named after the build
    const wait = async (fn, arg) => { for (let i = 0; i < 400; i++) { if (await page.evaluate(fn, arg)) return; await page.waitForTimeout(50); } throw new Error('never true: ' + fn); };
    await wait(async (name) => !!navigator.serviceWorker.controller && (await caches.keys()).includes(name), 'simmer-shell-' + build[1]);
    const keys = await page.evaluate(async (name) => (await (await caches.open(name)).keys()).map((r) => new URL(r.url).pathname), 'simmer-shell-' + build[1]);
    assert.deepEqual([...keys].sort(), [...list].sort());
    // everything the page loaded came from addresses of that list
    const loaded = await page.evaluate(() => performance.getEntriesByType('resource').map((r) => new URL(r.name).pathname).filter((p) => p.startsWith('/assets/')));
    for (const p of loaded) assert.ok(list.includes(p), p + ' was loaded and is not kept');
    // the list is kept for alice
    await wait(async () => {
      if (!(await indexedDB.databases()).some((d) => d.name === 'simmer-offline')) return false;
      const db = await new Promise((res) => { const r = indexedDB.open('simmer-offline'); r.onsuccess = () => res(r.result); });
      const n = await new Promise((res) => { const r = db.transaction('lists').objectStore('lists').count(); r.onsuccess = () => res(r.result); });
      const me = await new Promise((res) => { const r = db.transaction('meta').objectStore('meta').get('me'); r.onsuccess = () => res(r.result); });
      const list = await new Promise((res) => { const r = db.transaction('lists').objectStore('lists').getAll(); r.onsuccess = () => res(r.result); });
      db.close();
      return n > 0 && !!me && me.owner === 'alice' && list.some((l) => l.detail.items.some((i) => /oat milk/.test(i.display_text)));
    });
    // without the server: the page starts, on the list, as a copy
    await context.setOffline(true);
    await page.reload();
    await page.waitForFunction(() => document.documentElement.dataset.ready === 'true');
    await page.getByRole('heading', { name: title, level: 1 }).waitFor();
    assert.match(await page.locator('.shop-offline').textContent(), /^Saved copy from /);
    assert.equal(await page.locator('.shop-add').count(), 0);
    // a tick there is kept for later
    await page.locator('.shop-line', { hasText: 'oat milk' }).locator('.shop-check').check();
    await page.waitForFunction(() => /1 tick waiting to be sent\./.test(document.querySelector('.shop-offline')?.textContent || ''));
    // a view that was never loaded comes from the worker's cache too
    await page.evaluate(() => { location.hash = '#/'; });
    await page.locator('.home-offline').waitFor();
    // back: the server's session again, and the tick goes to the real server
    await context.setOffline(false);
    await page.locator('#toasts .toast', { hasText: '1 tick was sent.' }).waitFor();
    await page.locator('.home-offline').getByRole('link', { name: 'Open the shopping list' }).click();
    await page.locator('.shop-add').waitFor();
    await page.locator('.shop-cart .shop-line', { hasText: 'oat milk' }).waitFor();
    assert.equal(await page.locator('.shop-offline').count(), 0);
    const detail = await (await page.request.get('/api/shopping/lists/default')).json();
    assert.equal(detail.items.find((i) => /oat milk/.test(i.display_text)).checked, true, 'ticked on the server');
  }));

test('the service worker is off by default: /sw.js is the worker that removes itself, and the page registers nothing', { skip }, () =>
  withRealPage({ serverArgs: ['--shopping'], secure: true, hash: '#/shopping' }, async ({ page }) => {
    await page.getByRole('heading', { level: 1 }).first().waitFor();
    const sw = await page.request.get('/sw.js');
    assert.equal(sw.headers()['cache-control'], 'no-cache');
    assert.match(await sw.text(), /registration\.unregister\(\)/);
    await page.waitForTimeout(500);
    assert.equal(await page.evaluate(async () => (await navigator.serviceWorker.getRegistrations()).length), 0);
    assert.deepEqual(await page.evaluate(() => caches.keys()), []);
  }));
