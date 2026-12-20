'use strict';
// Recipe page (views/recipe.js): reading, the layout, ticks, the "More" menu, stale recipes, print
// and delete. The shared rendering (core/render.js) and timers are
// tested in core.test.cjs and timers.test.cjs, Scale and Ask in scale_ask.test.cjs.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { DUMP, WR, detailFromSource } = require('./lib/stub-server.cjs');
after(closeBrowser);

const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
const writes = (stub, method) => stub.log.filter((r) => r.method === method && r.path.startsWith('/api/recipes') && r.path !== '/api/recipes/preview');
const openMore = async (page) => {
  await page.getByRole('button', { name: 'More actions' }).click();
  return page.getByRole('menu', { name: 'More actions' });
};
/** More > Delete, then answer the confirmation dialog ('Delete' or 'Cancel'). */
async function deleteVia(page, answer = 'Delete') {
  await openMore(page);
  await page.getByRole('menuitem', { name: 'Delete' }).click();
  const d = page.getByRole('dialog', { name: /^Delete “.*”\?$/ });
  await d.waitFor();
  assert.match(await d.textContent(), /It is removed for everyone who uses this collection\./);
  await d.getByRole('button', { name: answer, exact: true }).click();
}

test('recipe view: ingredients, cookware, sections, steps, notes, meta', () =>
  withPage({ hash: '#/r/garlic-pasta' }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    assert.equal(await page.locator('.recipe-head .lead').textContent(), 'Quick weeknight pasta.');
    const ings = await page.locator('ul.ingredients li.ingredient').allTextContents();
    assert.deepEqual(ings, ['2 tbsp olive oil', '3 cloves garlic (minced)', '200 g spaghetti', '1 tsp salt']);
    assert.equal(await page.locator('ul.ingredients li .qty').nth(3).getAttribute('title'), 'fixed quantity, not scaled');
    assert.deepEqual(await page.getByRole('heading', { level: 2 }).allTextContents(), ['Ingredients', 'Cookware', 'Method']);
    assert.deepEqual(await page.getByRole('heading', { level: 3 }).allTextContents(), ['Sauce', 'Pasta']);
    const steps = page.locator('ol.steps li');
    assert.equal(await steps.count(), 2);
    assert.match(await steps.nth(0).textContent(), /Heat 2 tbsp olive oil in a large pan\./);
    assert.equal(await page.locator('ol.steps').nth(1).getAttribute('start'), '2');
    assert.equal(await page.getByRole('note').textContent(), "Don't burn the garlic.");
    const meta = page.getByRole('list', { name: 'About this recipe' });
    assert.deepEqual(await meta.getByRole('listitem').allTextContents(), ['Serves 4-6 people', 'Prep 10 min', 'Cook 15 min', 'Total 25 min', 'Source: Grandma']);
    assert.deepEqual(await page.locator('.recipe-tags .tag').allTextContents(), ['Dinner', 'quick', 'vegetarian']);
    assert.equal(await page.locator('.banner').count(), 0, 'no stale banner on a current recipe');
    assert.doesNotMatch(await page.locator('main').innerText(), /\bnull\b|\bundefined\b/, 'absent optional parts are not printed as text');
    assert.deepEqual(await page.locator('.cookware-list .chip-cw').allTextContents(), ['large pan', 'pot']);
    // actions: Cook links to cook mode; Scale and Ask open panels; no write tools when logged out
    assert.equal(await page.getByRole('link', { name: 'Cook' }).getAttribute('href'), '#/r/4380bdd6-9afa-53d0-b469-947a22366a98/cook');
    assert.equal(await page.getByRole('button', { name: 'Scale', exact: true }).count(), 1);
    assert.equal(await page.getByRole('button', { name: 'Ask', exact: true }).count(), 0, 'the AI needs a login here (can.ai), so Ask is not offered');
    const menu = await openMore(page);
    assert.deepEqual(await menu.getByRole('menuitem').allTextContents(), ['Download .cook', 'Share', 'Print', 'History'], 'no write tools when logged out');
    const dl = menu.getByRole('menuitem', { name: 'Download .cook' });
    assert.equal(await dl.getAttribute('href'), '/api/recipes/4380bdd6-9afa-53d0-b469-947a22366a98/cook');
    assert.equal(await dl.getAttribute('download'), 'garlic-pasta.cook');
    await page.keyboard.press('Escape');
    assert.equal(await menu.isVisible(), false);
    // the raw source, as before
    assert.equal(await page.locator('.recipe-source summary').textContent(), 'Recipe file');
    await page.locator('.recipe-source summary').click();
    assert.match(await page.locator('.recipe-source .source-meta').textContent(), /garlic-pasta\.cook @ [0-9a-f]{8}/);
    // a read-only textarea, so Ctrl-A inside it selects the file and not the page
    const file = page.locator('.recipe-source textarea.source-pre');
    assert.equal(await file.inputValue(), DUMP.detail_pasta.cook_source);
    assert.equal(await file.evaluate((t) => t.readOnly), true);
    await file.click();
    await page.keyboard.press('ControlOrMeta+a');
    assert.equal(await file.evaluate((t) => t.value.slice(t.selectionStart, t.selectionEnd)), DUMP.detail_pasta.cook_source);
  }));

test('a minimal recipe (no description, no times, no cookware) shows no empty parts', () =>
  withPage({ hash: '#/r/bread' }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    assert.equal(await page.locator('.recipe-head .lead').count(), 0);
    assert.deepEqual(await page.getByRole('list', { name: 'About this recipe' }).getByRole('listitem').allTextContents(), ['Serves 2']);
    assert.equal(await page.getByRole('heading', { name: 'Cookware' }).count(), 0);
    assert.equal(await page.locator('.method-section-title').count(), 0);
    assert.doesNotMatch(await page.locator('main').innerText(), /\bnull\b|\bundefined\b/);
  }));

test('ingredient ticks: kept for the tab per recipe, counted, and cleared with "Clear ticks"', () =>
  withPage({ hash: '#/r/garlic-pasta' }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    const clear = page.getByRole('button', { name: 'Clear ticks' });
    assert.equal(await clear.count(), 0, 'no "Clear ticks" before anything is ticked');
    await page.getByRole('checkbox', { name: '2 tbsp olive oil' }).check();
    await page.getByRole('checkbox', { name: '200 g spaghetti' }).check();
    assert.equal(await page.locator('.tick-count').textContent(), '2 of 4 ticked');
    assert.equal(await clear.isVisible(), true);
    // one line under the list: the count, then a small "Clear"; nothing of it in the heading row
    assert.equal(await clear.textContent(), 'Clear');
    assert.equal(await page.locator('.recipe-panel > ul.ingredients + .tick-line > .tick-count + .clear-ticks').count(), 1);
    assert.equal(await page.locator('.ing-head .clear-ticks').count(), 0);
    const [cb, kb] = await Promise.all([page.locator('.tick-count').boundingBox(), clear.boundingBox()]);
    assert.ok(Math.abs((cb.y + cb.height / 2) - (kb.y + kb.height / 2)) < 3 && kb.x > cb.x + cb.width, 'Clear follows the count on its line');
    // another recipe has its own ticks
    await page.evaluate(() => { location.hash = '#/r/bread'; });
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    assert.equal(await page.locator('ul.ingredients input:checked').count(), 0);
    await page.goBack();
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    assert.equal(await page.locator('ul.ingredients input:checked').count(), 2);
    await clear.click();
    assert.equal(await page.locator('ul.ingredients input:checked').count(), 0);
    assert.equal(await clear.isVisible(), false);
    assert.equal(await page.evaluate(() => document.activeElement.type), 'checkbox', 'focus goes back to the list');
    await page.reload();
    await page.waitForFunction(() => document.documentElement.dataset.ready === 'true');
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    assert.equal(await page.locator('ul.ingredients input:checked').count(), 0, 'clearing is remembered too');
  }));

test('logged in: Edit is a pencil button before the "More" menu, which has Make a variation, Download .cook and Delete', () =>
  withPage({ login: 'alice', hash: '#/r/bread' }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    const menu = await openMore(page);
    assert.deepEqual(await menu.getByRole('menuitem').allTextContents(), ['Make a variation', 'Download .cook', 'Share', 'Print', 'History', 'Delete']);
    const edit = page.getByRole('link', { name: 'Edit', exact: true });
    assert.equal(await edit.getAttribute('href'), '#/r/0e2a9b71-8c6d-5cd5-9b75-116c4a2a1fe8/edit');
    assert.equal(await edit.getAttribute('title'), 'Edit', 'icon only: the name is the tooltip');
    assert.equal((await edit.textContent()).trim(), '');
    assert.equal(await edit.evaluate((a) => a.nextElementSibling.querySelector('.btn').getAttribute('aria-label')), 'More actions', 'right before the menu');
    assert.equal(await page.evaluate(() => document.activeElement.textContent), 'Make a variation', 'focus moves into the menu');
  }));

test('a stale recipe shows a banner with the diagnostic', () =>
  withPage({ hash: '#/r/old-soup' }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Old Soup', level: 1 }).waitFor();
    const banner = page.locator('.banner').first();
    const text = await banner.textContent();
    assert.match(text, /cannot be read/);
    assert.match(text, /last readable version \(e7aa0f7e\)/);
    assert.match(text, /file contains a NUL byte, which the index cannot store/);
    assert.match(text, /file version 9ab5f07e/);
    // the raw source shown is the current file, and its revision is the current blob
    assert.match(await page.locator('.recipe-source .source-meta').textContent(), /@ 9ab5f07e \(current file, not indexed\)/);
  }));

test('a recipe that does not exist says so with a way back', () =>
  withPage({ hash: '#/r/nope', allowHttp: [404] }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Recipe not found', level: 1 }).waitFor();
    assert.match(await page.locator('.banner-error').textContent(), /recipe nope not found/);
    await page.getByRole('link', { name: 'Back to all recipes' }).click();
    await page.waitForFunction(() => location.hash === '#/');
  }));

test('print: More > Print; the page prints title, meta, ingredients and method only, black on white', () =>
  withPage({ hash: '#/r/garlic-pasta' }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    // what the paper would show: the QR codes present when the print dialog opens
    await page.evaluate(() => { window.__printed = 0; window.print = () => { window.__printed += 1; window.__qrAtPrint = document.querySelectorAll('.recipe-print-links svg.print-qr').length; }; });
    const menu = await openMore(page);
    await menu.getByRole('menuitem', { name: 'Print' }).click();
    await page.waitForFunction(() => window.__printed === 1);
    assert.equal(await page.evaluate(() => window.__qrAtPrint), 1, 'Print opens the print dialog with the QR code in place');
    assert.equal(await menu.isVisible(), false);
    await page.getByRole('checkbox', { name: '1 tsp salt' }).check();
    await page.emulateMedia({ media: 'print', colorScheme: 'dark' });
    for (const sel of ['.topbar', '.footer', '.recipe-actions', '.recipe-source', '.back-link', '.ing-tools', 'ul.ingredients input', '.recipe-tags']) {
      assert.equal(await page.locator(sel).first().isVisible(), false, `${sel} is not printed`);
    }
    for (const sel of ['main h1', '.recipe-meta', 'ul.ingredients', '.method ol.steps', '.note']) {
      assert.equal(await page.locator(sel).first().isVisible(), true, `${sel} is printed`);
    }
    const css = (sel, prop) => page.locator(sel).first().evaluate((n, p) => getComputedStyle(n)[p], prop);
    assert.equal(await css('.recipe-aside', 'position'), 'static');
    assert.equal(await css('.recipe-layout', 'display'), 'block', 'ingredients above the method, across the page');
    assert.equal(await css('.recipe-panel .ingredients', 'columnCount'), '2');
    assert.equal(await css('body', 'backgroundColor'), 'rgb(255, 255, 255)', 'white paper even in the dark theme');
    assert.equal(await css('main h1', 'color'), 'rgb(0, 0, 0)');
    assert.equal(await css('.method .chip-ing', 'backgroundColor'), 'rgba(0, 0, 0, 0)', 'no chip backgrounds on paper');
    assert.equal(await css('ul.ingredients input:checked + .ing-text', 'textDecorationLine'), 'none', 'ticks do not strike through on paper');
    // the foot: a QR code of this recipe's address (the source "Grandma" is not a URL, so no second code)
    const links = page.locator('.recipe-print-links');
    assert.equal(await links.isVisible(), true);
    assert.equal(await css('.recipe-print-links', 'display'), 'flex', 'codes side by side');
    assert.equal(await links.evaluate((n) => n.tagName), 'FOOTER');
    // pushed to the bottom of a page-tall column (100vh is the viewport under emulation)
    const [pageBox, footBox] = await Promise.all([page.locator('.recipe-page').boundingBox(), links.boundingBox()]);
    assert.ok(pageBox.height >= page.viewportSize().height, 'the printed page is at least one sheet tall');
    assert.ok(Math.abs((footBox.y + footBox.height) - (pageBox.y + pageBox.height)) < 1, 'the footer ends where the page ends');
    assert.deepEqual(await links.locator('.print-link-title').allTextContents(), ['This recipe on Simmer']);
    assert.equal(await links.locator('.print-link-url').textContent(), new URL('#/r/4380bdd6-9afa-53d0-b469-947a22366a98', page.url()).href);
    assert.equal(await links.locator('svg.print-qr path[fill="#000"]').count(), 1);
    await page.emulateMedia({ media: 'screen' });
    assert.equal(await links.isVisible(), false, 'the codes are for paper only');
  }));

test('print: a source URL gets a second QR code; the links are not on screen', () =>
  withPage({}, async ({ page, stub }) => {
    stub.addRecipe(detailFromSource({ id: 'web-1', path: 'focaccia.cook', slug: 'focaccia' },
      '---\ntitle: Focaccia\nsource: https://www.example.com/recipes/focaccia\n---\nMix @flour{500%g} with @water{400%ml}.\n'));
    await page.goto('/#/r/web-1');
    await page.getByRole('heading', { name: 'Focaccia', level: 1 }).waitFor();
    const links = page.locator('.recipe-print-links');
    assert.equal(await links.isVisible(), false);
    // the codes are drawn once the browser is idle after showing the page, so printing from the
    // browser's own menu finds them
    await links.locator('svg.print-qr').nth(1).waitFor({ state: 'attached' });
    await page.emulateMedia({ media: 'print' });
    assert.equal(await links.isVisible(), true);
    assert.deepEqual(await links.locator('.print-link-title').allTextContents(), ['This recipe on Simmer', 'Original recipe']);
    assert.deepEqual(await links.locator('.print-link-url').allTextContents(), [new URL('#/r/web-1', page.url()).href, 'https://www.example.com/recipes/focaccia']);
    assert.equal(await links.locator('svg.print-qr').count(), 2);
    assert.equal(await page.locator('a.meta-pill').evaluate((n) => getComputedStyle(n).textDecorationLine), 'none', 'the source link is plain text on paper');
  }));

/** Requests for the page's own files (path under /assets/, without any version prefix). */
function assetLog(page) {
  const seen = [];
  page.on('request', (r) => {
    const p = new URL(r.url()).pathname;
    if (p.startsWith('/assets/')) seen.push(p.replace(/^\/assets\/(v\/[0-9a-f]+\/)?/, ''));
  });
  return seen;
}

test('print: the QR encoder is not part of the page; it loads after the page is shown, and Print waits for it', () =>
  withPage({}, async ({ page }) => {
    let release;
    const gate = new Promise((r) => { release = r; });
    await page.route('**/js/core/qr.js', async (route) => { await gate; await route.continue(); });
    const seen = assetLog(page);
    await page.goto('/#/r/garlic-pasta');
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    for (const m of ['js/views/recipe-scale.js', 'js/views/recipe-ask.js', 'js/views/recipe-history.js', 'js/views/recipe-share.js', 'js/views/recipe-variation.js', 'js/views/recipe-once.js', 'js/views/draft-queue.js', 'js/views/share.js', 'js/vendor/qrcode.js']) {
      assert.ok(!seen.includes(m), `${m} is not loaded with the page`);
    }
    // asked for when the browser is idle (held here), and the codes wait for it
    await page.waitForTimeout(300);
    assert.ok(seen.includes('js/core/qr.js'), 'the encoder is asked for once the page is up');
    assert.equal(await page.locator('.recipe-print-links svg.print-qr').count(), 0);
    assert.deepEqual(await page.locator('.recipe-print-links .print-link-title').allTextContents(), ['This recipe on Simmer'], 'the caption is there already');
    await page.evaluate(() => { window.__printed = 0; window.print = () => { window.__printed += 1; window.__qrAtPrint = document.querySelectorAll('.recipe-print-links svg.print-qr').length; }; });
    const menu = await openMore(page);
    await menu.getByRole('menuitem', { name: 'Print' }).click();
    await page.waitForTimeout(200);
    assert.equal(await page.evaluate(() => window.__printed), 0, 'Print waits for the codes');
    release();
    await page.waitForFunction(() => window.__printed === 1);
    assert.equal(await page.evaluate(() => window.__qrAtPrint), 1, 'printed with the QR code');
    assert.ok(seen.includes('js/vendor/qrcode.js'));
  }));

test('print: when the QR encoder cannot be loaded the visitor is told, and the page prints without the codes', () =>
  withPage({ allowConsole: [/ERR_FAILED/] }, async ({ page }) => {
    await page.route('**/js/core/qr.js', (route) => route.abort());
    await page.goto('/#/r/garlic-pasta');
    await page.getByRole('heading', { name: 'Garlic Pasta', level: 1 }).waitFor();
    await page.waitForTimeout(300);
    assert.equal(await page.locator('#toasts .toast').count(), 0, 'the preload fails quietly');
    await page.evaluate(() => { window.__printed = 0; window.print = () => { window.__printed += 1; window.__qrAtPrint = document.querySelectorAll('.recipe-print-links svg.print-qr').length; }; });
    const menu = await openMore(page);
    await menu.getByRole('menuitem', { name: 'Print' }).click();
    await page.waitForFunction(() => window.__printed === 1);
    assert.equal(await page.evaluate(() => window.__qrAtPrint), 0);
    const t = page.locator('#toasts .toast[data-kind="error"]');
    assert.match(await t.textContent(), /could not be loaded/);
    assert.equal(await t.getByRole('button', { name: 'Reload page' }).count(), 1, 'with the way out');
    assert.equal(await page.locator('.recipe-print-links .print-link-url').count(), 1, 'the address is written out under where the code would be');
  }));

test('the sheets behind Scale, Ask, Make a variation and History load on first use; one that cannot be loaded is said and works on the next try', () =>
  withPage({ login: 'alice', allowConsole: [/ERR_FAILED/] }, async ({ page }) => {
    let fail = true;
    await page.route('**/js/views/recipe-history.js', (route) => (fail ? route.abort() : route.continue()));
    const seen = assetLog(page);
    await page.goto('/#/r/bread');
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    assert.ok(!seen.includes('js/views/recipe-scale.js'));
    await page.getByRole('button', { name: 'Scale', exact: true }).click();
    const d = page.getByRole('dialog', { name: 'Scale' });
    await d.waitFor();
    assert.ok(seen.includes('js/views/recipe-scale.js'));
    assert.equal(await page.evaluate(() => document.activeElement.closest('dialog') !== null), true, 'the focus is in the sheet');
    await page.keyboard.press('Escape');
    await d.waitFor({ state: 'detached' });
    assert.equal(await page.evaluate(() => document.activeElement.textContent.trim()), 'Scale', 'the focus returns to the button');
    // History cannot be loaded: a message with a way out, and the menu item still works
    let menu = await openMore(page);
    await menu.getByRole('menuitem', { name: 'History' }).click();
    const t = page.locator('#toasts .toast[data-kind="error"]');
    await t.waitFor();
    assert.match(await t.textContent(), /could not be loaded.*reload the page/s);
    assert.equal(await page.getByRole('dialog').count(), 0);
    fail = false;
    menu = await openMore(page);
    await menu.getByRole('menuitem', { name: 'History' }).click();
    // Chromium asks again for a module whose load failed; where a browser keeps the failure,
    // the message comes again and "Reload page" is the way out
    await page.getByRole('dialog', { name: /History/ }).waitFor();
  }));

test('delete sends the revision; cancelling the confirm sends nothing', async () => {
  await withPage({ login: 'alice', hash: '#/r/bread' }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    await deleteVia(page, 'Cancel');
    await page.waitForTimeout(100);
    assert.equal(writes(stub, 'DELETE').length, 0);
    assert.equal(await page.getByRole('dialog').count(), 0);
    assert.equal(await page.evaluate(() => document.activeElement.getAttribute('aria-label')), 'More actions', 'focus returns to the menu button');
  });
  await withPage({ login: 'alice', hash: '#/r/bread', stub: { revisions: true } }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    await deleteVia(page);
    await page.waitForFunction(() => location.hash === '#/');
    // the list no longer has it (works for the home cards and any list of links)
    await page.locator('main').getByRole('link', { name: /Garlic Pasta/ }).first().waitFor();
    assert.equal(await page.locator('main').getByRole('link', { name: /^Bread/ }).count(), 0);
    const [del] = writes(stub, 'DELETE');
    assert.equal(del.headers['if-match'], `"${DUMP.detail_bread.blob_sha}"`);
    assert.match(del.headers['idempotency-key'], UUID_RE);
    assert.match(await page.locator('#toasts').textContent(), /“Bread” was deleted\./);
  });
});

test('delete conflict (409) does not delete and offers a reload', () =>
  withPage({ login: 'alice', hash: '#/r/bread', stub: { revisions: true }, allowHttp: [409] }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    stub.resolve('bread').blob_sha = 'feedface00000000000000000000000000000000';
    await deleteVia(page);
    const banner = page.locator('.recipe-status .banner');
    await banner.waitFor();
    assert.equal(await banner.getAttribute('role'), 'alert');
    assert.match(await banner.textContent(), /changed by someone else.*now at version feedface.*not deleted/);
    assert.equal(writes(stub, 'DELETE').length, 1);
    await banner.getByRole('button', { name: 'Reload' }).click();
    await page.waitForFunction(() => !document.querySelector('.recipe-status .banner'));
    assert.match(await page.locator('.recipe-source .source-meta').textContent(), /@ feedface/);
  }));

test('delete: remote busy and not saved offer a safe retry with the same key', () =>
  withPage({ login: 'alice', hash: '#/r/bread', allowHttp: [409, 502] }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    stub.override('DELETE', /^\/api\/recipes\//, 409, WR.update_remote_busy.body);
    await deleteVia(page);
    const banner = page.locator('.recipe-status .banner');
    await banner.filter({ hasText: 'Retrying is safe.' }).waitFor();
    assert.match(await banner.textContent(), /Not deleted: the recipe repository kept changing/);
    stub.override('DELETE', /^\/api\/recipes\//, 502, WR.update_not_saved.body);
    await banner.getByRole('button', { name: 'Retry delete' }).click();
    await banner.filter({ hasText: 'pre-receive hook declined' }).waitFor();
    assert.equal(await page.getByRole('dialog').count(), 0, 'a retry does not ask again');
    await banner.getByRole('button', { name: 'Retry delete' }).click();
    await page.waitForFunction(() => location.hash === '#/');
    const keys = writes(stub, 'DELETE').map((r) => r.headers['idempotency-key']);
    assert.equal(keys.length, 3);
    assert.equal(new Set(keys).size, 1, 'every retry of the same delete uses the same key');
  }));

test('delete: an unconfirmed outcome is checked; if it happened the page goes home', () =>
  withPage({ login: 'alice', hash: '#/r/bread', allowHttp: [502] }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    stub.override('DELETE', /^\/api\/recipes\//, 502, (entry) => {
      stub.operations.set(entry.headers['idempotency-key'], { ...WR.operation_saved_indexed.body, op_type: 'delete' });
      return WR.update_outcome_unknown.body;
    });
    await deleteVia(page);
    await page.waitForFunction(() => location.hash === '#/');
    const [del] = writes(stub, 'DELETE');
    await waitForRequests(stub, 'GET', '/api/operations/' + del.headers['idempotency-key']);
  }));


// ---- Add a note (views/recipe-note.js) -------------------------------------------------------

const noteWrites = (stub) => stub.log.filter((r) => r.method === 'POST' && /\/notes$/.test(r.path));

test('add a note: logged out it is not offered', () =>
  withPage({ hash: '#/r/bread' }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    assert.equal(await page.getByRole('button', { name: 'Add a note' }).count(), 0);
  }));

test('add a note: the form under the method saves it and the page shows it, with the date and name', () =>
  withPage({ login: 'alice', hash: '#/r/bread' }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    const before = await page.locator('.recipe-main .note').count();
    await page.getByRole('button', { name: 'Add a note' }).click();
    const area = page.getByLabel('Your note');
    assert.equal(await area.evaluate((n) => n === document.activeElement), true, 'the text box has the focus');
    // an empty note is refused in place, nothing is sent
    await page.getByRole('button', { name: 'Add note', exact: true }).click();
    assert.match(await page.locator('.recipe-note-form .field-error').textContent(), /Write the note first\./);
    assert.equal(noteWrites(stub).length, 0);

    await area.fill('Baked 5 minutes\nlonger.  Better crust.');
    await page.getByRole('button', { name: 'Add note', exact: true }).click();
    await page.getByText('Your note was added.').waitFor();
    const [w] = noteWrites(stub);
    assert.match(w.path, /^\/api\/recipes\/[^/]+\/notes$/);
    assert.equal(w.body.text, 'Baked 5 minutes longer. Better crust.');
    const today = await page.evaluate(() => { const d = new Date(); const p = (n) => String(n).padStart(2, '0'); return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}`; });
    assert.equal(w.body.date, today, "the reader's local date");
    assert.match(w.headers['idempotency-key'], UUID_RE);
    assert.equal(w.headers['if-match'], undefined, 'no revision: the note goes onto the current file');
    assert.equal(w.body.expected_revision, undefined);

    // the page is shown again with the note last, under a Notes heading; the form is closed
    const notes = page.locator('.recipe-main .note');
    assert.equal(await notes.count(), before + 1);
    assert.equal(await notes.last().textContent(), `${today}, alice: Baked 5 minutes longer. Better crust.`);
    assert.equal(await page.getByRole('heading', { name: 'Notes', level: 3 }).count(), 1);
    assert.equal(await page.locator('.recipe-note-form').count(), 0);
    assert.equal(await page.evaluate(() => document.activeElement.textContent), 'Add a note', 'focus returns to the button');

    // a second note joins the same section
    await page.getByRole('button', { name: 'Add a note' }).click();
    await page.getByLabel('Your note').fill('Second.');
    await page.getByLabel('Your note').press('Control+Enter');
    await page.locator('.recipe-main .note').nth(before + 1).waitFor();
    assert.equal(await page.getByRole('heading', { name: 'Notes', level: 3 }).count(), 1);
    assert.notEqual(noteWrites(stub)[1].headers['idempotency-key'], w.headers['idempotency-key'], 'a new note, a new key');
  }));

test('add a note: Cancel closes the form; a failed save keeps the text and a retry reuses the key', () =>
  withPage({ login: 'alice', hash: '#/r/bread', allowHttp: [502] }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    const before = await page.locator('.recipe-main .note').count();
    await page.getByRole('button', { name: 'Add a note' }).click();
    await page.getByLabel('Your note').fill('Never mind.');
    await page.getByRole('button', { name: 'Cancel' }).click();
    assert.equal(await page.locator('.recipe-note-form').count(), 0);
    await page.getByRole('button', { name: 'Add a note' }).click();
    assert.equal(await page.getByLabel('Your note').inputValue(), '', 'a cancelled note is forgotten');

    await page.getByLabel('Your note').fill('Try again.');
    stub.override('POST', /\/notes$/, 502, WR.update_not_saved.body);
    await page.getByRole('button', { name: 'Add note', exact: true }).click();
    await page.locator('.recipe-note-status .banner-error').waitFor();
    assert.match(await page.locator('.recipe-note-status').textContent(), /Not added.*Adding it again is safe\./);
    assert.equal(await page.getByLabel('Your note').inputValue(), 'Try again.');
    await page.getByRole('button', { name: 'Add note', exact: true }).click();
    await page.getByText('Your note was added.').waitFor();
    const sent = noteWrites(stub);
    assert.equal(sent.length, 2);
    assert.equal(sent[0].headers['idempotency-key'], sent[1].headers['idempotency-key']);
    assert.equal(await page.locator('.recipe-main .note').count(), before + 1);
  }));

test('add a note: saved but not indexed yet shows it once the index has caught up', () =>
  withPage({ login: 'alice', hash: '#/r/bread', stub: { indexPending: true, pendingPolls: 1 } }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    const before = await page.locator('.recipe-main .note').count();
    await page.getByRole('button', { name: 'Add a note' }).click();
    await page.getByLabel('Your note').fill('Slow index.');
    await page.getByRole('button', { name: 'Add note', exact: true }).click();
    await page.locator('.recipe-note-status .banner-ok').waitFor();
    await page.getByText('Your note was added.').waitFor({ timeout: 15000 });
    assert.match(await page.locator('.recipe-main .note').last().textContent(), /alice: Slow index\.$/);
    assert.equal(await page.locator('.recipe-main .note').count(), before + 1);
  }));

test('logging out on a recipe page takes the tools that need a login away, in place', () =>
  withPage({ login: 'alice', hash: '#/r/bread' }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Bread', level: 1 }).waitFor();
    // a note being written when the user logs out
    await page.getByRole('button', { name: 'Add a note' }).click();
    await page.getByLabel('Your note').fill('Half written.');
    const loads = stub.requests('GET', '/api/recipes/').length;
    await page.getByRole('button', { name: /^Menu/ }).click();
    await page.getByRole('menuitem', { name: 'Log out' }).click();
    await page.locator('#account:not([data-user]) .menu-button').waitFor();
    assert.equal(await page.getByRole('button', { name: 'Add a note' }).count(), 0);
    assert.equal(await page.locator('.recipe-note-add').count(), 0);
    assert.equal(await page.getByRole('heading', { name: 'Bread', level: 1 }).count(), 1, 'the recipe stays on the page');
    assert.equal(stub.requests('GET', '/api/recipes/').length, loads, 'shown again from what was loaded');
    const menu = await openMore(page);
    assert.deepEqual(await menu.getByRole('menuitem').allTextContents(), ['Download .cook', 'Share', 'Print', 'History']);
    assert.equal(noteWrites(stub).length, 0);
  }));
