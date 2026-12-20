'use strict';
// The shell (js/shell.js): landmarks, skip link, top bar, search, account control and menu,
// "Add recipe" (a text button, a round + on phones), footer, connection banner and the not-found page.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
after(closeBrowser);

const PHONE = { width: 360, height: 740 };

test('search: typing on the list replaces the query; from another page it goes to the list', () =>
  withPage({ hash: '#/r/bread' }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    const len0 = await page.evaluate(() => history.length);
    await page.getByRole('searchbox', { name: 'Search recipes' }).fill('pasta');
    await page.waitForFunction(() => location.hash === '#/?q=pasta');
    await page.getByRole('searchbox', { name: 'Search recipes' }).fill('pasta garlic');
    await page.waitForFunction(() => location.hash === '#/?q=pasta%20garlic' || location.hash === '#/?q=pasta+garlic');
    assert.equal(await page.evaluate(() => history.length), len0 + 1, 'typing replaces the history entry instead of adding one per key');
    // the field follows the route
    await page.goBack();
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    assert.equal(await page.inputValue('#q'), '');
    await page.goForward();
    await page.waitForFunction(() => document.querySelector('#q').value === 'pasta garlic');
  }));

test('back arrow: a page\'s way back is the first thing in the top bar, named after it; the list has none', () =>
  withPage({ login: 'alice', hash: '#/r/bread' }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    const back = page.locator('.topbar .topbar-back');
    await back.waitFor();
    assert.equal(await back.getAttribute('aria-label'), 'All recipes');
    assert.equal(await back.getAttribute('title'), 'All recipes');
    assert.equal(await back.getAttribute('href'), '#/');
    // it comes before the wordmark, and the page does not show the link a second time
    assert.ok((await back.boundingBox()).x < (await page.locator('.topbar .wordmark').boundingBox()).x);
    assert.equal(await page.locator('#main .back-link').count(), 1);
    assert.equal(await page.locator('#main .back-link').isVisible(), false);
    assert.equal(await page.getByRole('link', { name: 'All recipes', exact: true }).count(), 1);
    // another page, another way back
    await page.evaluate(() => { location.hash = '#/new/url'; });
    await page.waitForFunction(() => document.querySelector('.topbar-back').getAttribute('aria-label') === 'Add a recipe');
    assert.equal(await back.getAttribute('href'), '#/new');
    await back.click();
    await page.waitForFunction(() => location.hash === '#/new' && document.querySelector('.topbar-back').getAttribute('aria-label') === 'All recipes');
    await back.click();
    await page.waitForFunction(() => location.hash === '#/');
    await page.waitForFunction(() => document.querySelector('.topbar-back').hidden);
    assert.equal(await back.isVisible(), false);
    assert.equal(await page.locator('.topbar.has-back').count(), 0);
  }));

test('footer: recipe count and a Library link (the sync state only when something is wrong); the diagnostics link goes to the list in the library', () =>
  withPage({}, async ({ page }) => {
    const link = page.locator('footer a.diag-link');
    await link.waitFor();
    assert.equal(await link.textContent(), '1 file could not be indexed');
    assert.match(await page.locator('footer').textContent(), /^Simmer·3 recipes·Library·1 file could not be indexed$/, 'Theme is in the menu, no longer in the footer');
    assert.equal(await page.locator('footer a.sync-link').getAttribute('href'), '#/library');
    await link.click();
    await page.waitForFunction(() => location.hash === '#/diagnostics');
    await page.waitForFunction(() => document.title === 'Library · Simmer');
  }));

test('a failed sync is shown in the footer', () =>
  withPage({}, async ({ page, stub }) => {
    stub.syncStatus.last_sync_ok = false;
    await page.evaluate(async () => (await import('/assets/js/shell.js')).loadFooter());
    await page.locator('footer .sync-link', { hasText: 'Last sync failed' }).waitFor();
    assert.equal(await page.locator('footer .sync-dot.is-bad').count(), 1);
  }));

test('phone: search behind a toggle, a round Add button in the bar, no sideways scrolling', () =>
  withPage({ login: 'alice', viewport: PHONE, hash: '#/' }, async ({ page }) => {
    await page.locator('.recipe-card').first().waitFor();
    // the bar has no room for the text, so the button is a round + named by its aria-label; it is
    // in the bar, not fixed to the bottom of the screen where a phone browser's toolbar can cover it
    const add = page.getByRole('link', { name: 'Add recipe' });
    assert.equal(await add.count(), 1);
    assert.equal(await add.isVisible(), true);
    assert.equal(await add.getAttribute('href'), '#/new');
    assert.equal(await add.locator('span').isVisible(), false, 'no text label on a phone');
    assert.equal(await add.evaluate((a) => !!a.closest('.topbar')), true);
    assert.equal(await page.locator('#q').isVisible(), false);
    const toggle = page.getByRole('button', { name: 'Search', exact: true });
    await toggle.click();
    assert.equal(await page.locator('#q').isVisible(), true);
    assert.equal(await page.evaluate(() => document.activeElement.id), 'q');
    assert.equal(await toggle.getAttribute('aria-expanded'), 'true');
    await page.keyboard.press('Escape');
    assert.equal(await page.locator('#q').isVisible(), false);
    assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Search');
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    assert.equal(overflow, 0, 'no horizontal overflow at 360px');
    // targets are at least 44px on phones
    for (const sel of ['.topbar .add-recipe', '.search-toggle', '.menu-button']) {
      const box = await page.locator(sel).boundingBox();
      assert.ok(box.width >= 44 && box.height >= 44, `${sel} is ${box.width}x${box.height}`);
    }
    // it is on a recipe's page too, and the bar still fits the narrowest phone
    await page.goto('/#/r/garlic-pasta');
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    assert.equal(await add.isVisible(), true);
    await page.setViewportSize({ width: 320, height: 568 });
    const bar = await page.evaluate(() => [...document.querySelectorAll('.topbar-inner > *, .topbar-end > *')]
      .filter((e) => e.getClientRects().length).map((e) => { const r = e.getBoundingClientRect(); return [r.left, r.right]; }));
    assert.ok(bar.every(([l, r]) => l >= 0 && r <= 320), 'everything in the bar is on screen at 320px: ' + JSON.stringify(bar));
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth), 0);
  }));

test('offline and unreachable: a banner with "Try again" above the page', () =>
  withPage({ hash: '#/r/bread', allowConsole: [/ERR_FAILED|ERR_INTERNET_DISCONNECTED/] }, async ({ page, context }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    await context.setOffline(true);
    const banner = page.locator('#connection-banner');
    await banner.waitFor();
    assert.match(await banner.textContent(), /You are offline\./);
    await context.setOffline(false);
    await page.waitForFunction(() => !document.getElementById('connection-banner'));
    // the server cannot be reached: every request fails, as in a real outage. (Failing the
    // recipe alone is not enough: the page also asks for the list, and an answer to that
    // says the server is there and takes the banner away again.)
    await page.route('**/api/**', (r) => r.abort('failed'));
    await page.evaluate(() => { location.hash = '#/r/garlic-pasta'; });
    await banner.waitFor();
    assert.match(await banner.textContent(), /The server cannot be reached\./);
    await page.unroute('**/api/**');
    await banner.getByRole('button', { name: 'Try again' }).click();
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    assert.equal(await banner.count(), 0);
  }));

test('account menu: "Connect an AI assistant" shows the MCP address; the token only to admins, masked, with Copy', () =>
  withPage({ login: 'alice', stub: { admins: ['alice'] }, context: { permissions: ['clipboard-read', 'clipboard-write'] } }, async ({ page, stub }) => {
    await page.getByRole('button', { name: 'Menu, logged in as alice' }).click();
    await page.getByRole('menuitem', { name: 'Connect an AI assistant' }).click();
    const dlg = page.getByRole('dialog', { name: 'Connect an AI assistant' });
    await dlg.waitFor();
    await waitForRequests(stub, 'GET', '/api/mcp/connection');
    await dlg.locator('.mcp-value[data-label="Access token"]').waitFor();
    assert.equal(await dlg.locator('.mcp-value[data-label="Server address"]').textContent(), stub.url + '/mcp');
    // the token is hidden until Show; Copy always copies the real value
    const token = dlg.locator('.mcp-value[data-label="Access token"]');
    assert.doesNotMatch(await token.textContent(), /stub-mcp-token/);
    assert.equal(await dlg.locator('.mcp-value.is-hidden').count(), 1);
    await dlg.getByRole('button', { name: 'Show' }).click();
    assert.equal(await token.textContent(), 'stub-mcp-token');
    await dlg.getByRole('button', { name: 'Hide' }).click();
    assert.doesNotMatch(await token.textContent(), /stub-mcp-token/);
    await dlg.getByRole('button', { name: 'Copy access token' }).click();
    assert.equal(await page.evaluate(() => navigator.clipboard.readText()), 'stub-mcp-token');
    await page.getByRole('status').filter({ hasText: 'Access token copied.' }).first().waitFor();
    // the configuration snippet is valid JSON naming the address and the token
    await dlg.getByText('Claude Desktop, Cursor and similar').click();
    const cfg = JSON.parse(await dlg.locator('.mcp-json[data-setup=json]').textContent());
    assert.equal(cfg.mcpServers.simmer.url, stub.url + '/mcp');
    assert.equal(cfg.mcpServers.simmer.headers.Authorization, 'Bearer stub-mcp-token');
    await page.keyboard.press('Escape');
    assert.equal(await dlg.count(), 0);
  }));

test('menu dialogs (Theme, Open on phone, Connect an AI assistant, Change password) load on first use; one that cannot be loaded is said, with Reload page', () =>
  withPage({ login: 'alice', stub: { accounts: [{ name: 'alice', password: 'correct horse', role: 'admin' }] }, allowConsole: [/ERR_FAILED/] }, async ({ page }) => {
    const seen = [];
    page.on('request', (r) => { const p = new URL(r.url()).pathname; if (p.startsWith('/assets/')) seen.push(p); });
    let fail = true;
    await page.route('**/js/views/theme-picker.js', (route) => (fail ? route.abort() : route.continue()));
    await page.reload();
    await page.waitForFunction(() => document.documentElement.dataset.ready === 'true');
    await page.getByRole('heading', { name: 'Recipes', level: 1 }).waitFor();
    for (const m of ['share.js', 'mcp-connect.js', 'theme-picker.js', 'password.js', 'qr.js', 'qrcode.js']) {
      assert.ok(!seen.some((p) => p.endsWith('/' + m)), `${m} is not loaded at start-up`);
    }
    const menuBtn = page.getByRole('button', { name: 'Menu, logged in as alice' });
    const open = async (name) => { await menuBtn.click(); await page.getByRole('menu', { name: 'Menu' }).getByRole('menuitem', { name }).click(); };
    for (const [item, dialog] of [['Open on phone', /Open on your phone/], ['Connect an AI assistant', /AI assistant/], ['Change password', /password/i]]) {
      await open(item);
      const d = page.getByRole('dialog', { name: dialog });
      await d.waitFor();
      assert.equal(await page.evaluate(() => !!document.activeElement.closest('dialog')), true, `${item}: the focus is in the dialog`);
      await page.keyboard.press('Escape');
      await d.waitFor({ state: 'detached' });
      assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'Menu, logged in as alice', `${item}: the focus returns to the menu button`);
    }
    assert.ok(seen.some((p) => p.endsWith('/js/vendor/qrcode.js')), 'the QR encoder came with the "Open on phone" dialog');
    // Theme cannot be loaded: told so, nothing opens, and the next try works
    await open('Theme');
    const t = page.locator('#toasts .toast[data-kind="error"]');
    await t.waitFor();
    assert.match(await t.textContent(), /could not be loaded/);
    assert.equal(await t.getByRole('button', { name: 'Reload page' }).count(), 1);
    assert.equal(await page.getByRole('dialog').count(), 0);
    fail = false;
    await open('Theme');
    await page.getByRole('dialog', { name: /Theme/ }).waitFor();
  }));

// ---- typing on the page goes to the search field (shell.js typeToSearch) ----

const onList = (page) => page.locator('.recipe-card').first().waitFor();
const focusedId = (page) => page.evaluate(() => document.activeElement && document.activeElement.id);
// focus on the page itself, as after a click on empty space
const focusPage = (page) => page.evaluate(() => { document.activeElement && document.activeElement.blur(); });

test('type to search: nothing is focused on load; a letter on the list lands in the field once and searches', () =>
  withPage({ hash: '#/' }, async ({ page }) => {
    await onList(page);
    assert.notEqual(await focusedId(page), 'q', 'the field is not focused on load');
    await page.keyboard.type('Pasta');
    assert.equal(await focusedId(page), 'q');
    assert.equal(await page.inputValue('#q'), 'Pasta', 'each character once, the capital with Shift too');
    await page.waitForFunction(() => location.hash === '#/?q=Pasta');
    // the field's own Escape and Backspace are untouched
    await page.keyboard.press('Backspace');
    assert.equal(await page.inputValue('#q'), 'Past');
  }));

test('type to search: existing text is kept and typed after; "/" focuses without typing', () =>
  withPage({ hash: '#/?q=garlic' }, async ({ page }) => {
    await onList(page);
    assert.equal(await page.inputValue('#q'), 'garlic');
    await page.keyboard.press('/');
    assert.equal(await focusedId(page), 'q');
    assert.equal(await page.inputValue('#q'), 'garlic', 'no slash typed');
    // a slash typed in the field itself is text
    await page.keyboard.press('/');
    assert.equal(await page.inputValue('#q'), 'garlic/');
    await page.keyboard.press('Backspace');
    // from the page again: the caret goes to the end, nothing is selected or replaced
    await page.evaluate(() => document.querySelector('#q').setSelectionRange(0, 0));
    await focusPage(page);
    await page.keyboard.press(' ');
    assert.notEqual(await focusedId(page), 'q', 'Space from the page is not taken');
    assert.equal(await page.inputValue('#q'), 'garlic');
    await page.keyboard.type('x');
    assert.equal(await page.inputValue('#q'), 'garlicx');
  }));

test('type to search: Ctrl, Alt and Meta shortcuts and named keys are left alone', () =>
  withPage({ hash: '#/' }, async ({ page }) => {
    await onList(page);
    for (const k of ['Control+a', 'Alt+a', 'Meta+k', 'Control+Shift+K', 'Enter', 'Tab', 'Backspace', 'F2', 'ArrowDown', 'End', 'Home', 'PageDown']) {
      await focusPage(page);
      await page.keyboard.press(k);
      assert.notEqual(await focusedId(page), 'q', `${k} does not focus the field`);
      assert.equal(await page.inputValue('#q'), '', `${k} types nothing`);
    }
    // a key that is part of an IME composition (as the browser reports it)
    for (const init of [{ key: 'a', isComposing: true }, { key: 'Process' }, { key: 'a', keyCode: 229 }]) {
      await focusPage(page);
      await page.evaluate((i) => document.body.dispatchEvent(new KeyboardEvent('keydown', { ...i, bubbles: true, cancelable: true })), init);
      assert.notEqual(await focusedId(page), 'q', `${JSON.stringify(init)} does not focus the field`);
    }
  }));

test('type to search: Space and the arrows still scroll the list', () =>
  withPage({ hash: '#/', viewport: { width: 1280, height: 360 } }, async ({ page }) => {
    await onList(page);
    assert.ok(await page.evaluate(() => document.documentElement.scrollHeight > innerHeight + 100), 'the list is taller than the window');
    await page.keyboard.press(' ');
    await page.waitForFunction(() => scrollY > 0);
    assert.notEqual(await focusedId(page), 'q');
    await page.keyboard.press('Home');
    await page.waitForFunction(() => scrollY === 0);
    await page.keyboard.press('ArrowDown');
    await page.waitForFunction(() => scrollY > 0);
    assert.equal(await page.inputValue('#q'), '');
  }));

test('type to search: a key in another field, an open dialog or an open menu stays there', () =>
  withPage({ hash: '#/' }, async ({ page }) => {
    await onList(page);
    // a text area and an input on the page keep their typing, "/" included
    await page.evaluate(() => {
      const main = document.querySelector('#main');
      main.append(Object.assign(document.createElement('textarea'), { id: 'probe-ta' }), Object.assign(document.createElement('input'), { id: 'probe-in' }));
    });
    await page.locator('#probe-ta').focus();
    await page.keyboard.type('a/b');
    assert.equal(await page.inputValue('#probe-ta'), 'a/b');
    await page.locator('#probe-in').focus();
    await page.keyboard.type('c/d');
    assert.equal(await page.inputValue('#probe-in'), 'c/d');
    assert.equal(await page.inputValue('#q'), '');
    // a focused button or link does not mind a letter
    await page.locator('a.recipe-card').first().focus();
    await page.keyboard.press('g');
    assert.equal(await focusedId(page), 'q');
    assert.equal(await page.inputValue('#q'), 'g');
    await page.locator('#q').fill('');
    await page.waitForFunction(() => location.hash === '#/' || location.hash === '#/?q=');
    // the menu: its own first-letter keys, and nothing while it is open even with focus elsewhere
    await page.getByRole('button', { name: 'Menu' }).click();
    await page.getByRole('menu', { name: 'Menu' }).waitFor();
    await page.keyboard.press('t');
    assert.equal(await page.evaluate(() => document.activeElement.textContent.trim()), 'Theme', 'the menu moved to its item starting with t');
    await focusPage(page);
    assert.equal(await page.getByRole('menu', { name: 'Menu' }).isVisible(), true);
    await page.keyboard.press('x');
    await page.keyboard.press('/');
    assert.notEqual(await focusedId(page), 'q');
    assert.equal(await page.inputValue('#q'), '');
    await page.getByRole('button', { name: 'Menu' }).click();
    // a dialog (Theme from the menu)
    await page.getByRole('button', { name: 'Menu' }).click();
    await page.getByRole('menuitem', { name: 'Theme' }).click();
    const dlg = page.getByRole('dialog');
    await dlg.waitFor();
    await page.keyboard.press('x');
    await page.keyboard.press('/');
    assert.equal(await dlg.isVisible(), true);
    assert.notEqual(await focusedId(page), 'q');
    assert.equal(await page.inputValue('#q'), '');
  }));

test('type to search: on a phone the folded field opens and takes the key; nothing opens on load', () =>
  withPage({ hash: '#/?q=bread', viewport: PHONE }, async ({ page }) => {
    await onList(page);
    assert.equal(await page.locator('#q').isVisible(), false, 'folded behind the search button, also with a query');
    assert.notEqual(await focusedId(page), 'q');
    await page.keyboard.type('s');
    assert.equal(await page.locator('#q').isVisible(), true);
    assert.equal(await focusedId(page), 'q');
    assert.equal(await page.getByRole('button', { name: 'Search', exact: true }).getAttribute('aria-expanded'), 'true');
    assert.equal(await page.inputValue('#q'), 'breads');
    await page.waitForFunction(() => location.hash === '#/?q=breads');
    // Escape folds it as before (a search field also empties itself on Escape); "/" opens it
    // without typing
    await page.keyboard.press('Escape');
    assert.equal(await page.locator('#q').isVisible(), false);
    const before = await page.inputValue('#q');
    await page.keyboard.press('/');
    assert.equal(await page.locator('#q').isVisible(), true);
    assert.equal(await focusedId(page), 'q');
    assert.equal(await page.inputValue('#q'), before);
  }));

test('type to search: elsewhere letters are left alone and "/" focuses the field; cook mode takes neither', () =>
  withPage({ hash: '#/r/bread' }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    await page.keyboard.type('ab');
    assert.notEqual(await focusedId(page), 'q', 'letters do not jump to the search away from the list');
    await page.keyboard.press('/');
    assert.equal(await focusedId(page), 'q');
    assert.equal(await page.inputValue('#q'), '', 'no slash typed');
    await page.keyboard.type('rye');
    await page.waitForFunction(() => location.hash === '#/?q=rye', null, { timeout: 3000 });
    // cook mode has no top bar: neither a letter nor "/" focuses the hidden field
    await page.evaluate(() => { location.hash = '#/r/bread/cook'; });
    await page.locator('.cook').waitFor();
    await page.keyboard.press('/');
    await page.keyboard.press('s');
    assert.notEqual(await focusedId(page), 'q');
    assert.equal(await page.inputValue('#q'), '');
  }));

// ---- "Start a timer" in the bar (views/timer-new.js); an item of the menu under 360px ----

const barTimer = (page) => page.locator('.topbar').getByRole('button', { name: 'Start a timer' });
const menuTimer = (page) => page.getByRole('menu', { name: 'Menu' }).getByRole('menuitem', { name: 'Start a timer' });
const overflow = (page) => page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);

test('Start a timer: in the bar from 360px; under 360px an item of the menu, and the bar still fits', () =>
  withPage({ login: 'alice', viewport: { width: 320, height: 640 }, context: { hasTouch: true }, hash: '#/' }, async ({ page }) => {
    await page.locator('.recipe-card').first().waitFor();
    assert.equal(await page.getByRole('link', { name: 'Add recipe' }).isVisible(), true, 'someone who sees "Add recipe"');
    assert.equal(await barTimer(page).count(), 0, 'no room in the bar at 320px');
    assert.ok(await overflow(page) <= 0, 'no horizontal overflow at 320px');
    const menuBtn = page.getByRole('button', { name: 'Menu, logged in as alice' });
    await menuBtn.click();
    assert.equal(await menuTimer(page).count(), 1);
    // the first item of the group with Shopping list and Library
    const items = (await page.getByRole('menu', { name: 'Menu' }).getByRole('menuitem').allTextContents()).map((t) => t.trim());
    assert.equal(items[items.indexOf('Library') - 1], 'Start a timer');
    await menuTimer(page).click();
    const d = page.getByRole('dialog', { name: 'Start a timer' });
    await d.waitFor();
    await page.keyboard.press('Escape');
    await d.waitFor({ state: 'detached' });
    // wider: the button is in the bar and the item leaves the menu (drawn again at 360px)
    for (const width of [360, 1280]) {
      await page.setViewportSize({ width, height: 740 });
      await barTimer(page).waitFor();
      assert.equal(await barTimer(page).isVisible(), true, `in the bar at ${width}px`);
      assert.ok(await overflow(page) <= 0, `no horizontal overflow at ${width}px`);
      await menuBtn.click();
      await page.getByRole('menu', { name: 'Menu' }).waitFor();
      assert.equal(await menuTimer(page).count(), 0, `not in the menu at ${width}px`);
      await page.keyboard.press('Escape');
    }
    const box = await (async () => { await page.setViewportSize(PHONE); return barTimer(page).boundingBox(); })();
    assert.ok(box.width >= 44 && box.height >= 44, `a 44px target on a phone: ${box.width}x${box.height}`);
    await barTimer(page).click();
    await page.getByRole('dialog', { name: 'Start a timer' }).waitFor();
    // and back under 360px: the item returns
    await page.keyboard.press('Escape');
    await page.setViewportSize({ width: 320, height: 640 });
    await page.waitForFunction(() => !document.querySelector('.topbar .timer-new').getClientRects().length);
    await menuBtn.click();
    await menuTimer(page).waitFor();
  }));
