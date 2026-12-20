'use strict';
// Shopping lists (docs/SHOPPING_LISTS.md, docs/SHOPPING_API.md): the entry in the top bar and the
// menu, the list page (#/shopping, #/shopping/<id>) and staples and aisles (#/shopping/staples),
// against the stub of tests/ui/lib/stub-shopping.cjs seeded with SAMPLE (a line of every kind).
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { ON, SAMPLE } = require('./lib/stub-shopping.cjs');
after(closeBrowser);

const STUB = { shopping: ON, shoppingSeed: SAMPLE };
const settle = (page) => page.waitForTimeout(100);
const line = (page, id) => page.locator(`.shop-line[data-item-id="${id}"]`);
const group = (page, name) => page.locator('.shop-group').filter({ has: page.locator('.shop-group-title', { hasText: name }) });
const cart = (page) => page.locator('.shop-cart');
async function ready(page, title = 'Groceries') {
  await page.getByRole('heading', { name: title, level: 1 }).waitFor();
}
const posts = (stub, re) => stub.log.filter((r) => r.method !== 'GET' && re.test(r.path));
const focusedKey = (page) => page.evaluate(() => document.activeElement && (document.activeElement.dataset.fkey || document.activeElement.textContent.trim()));

// ---- the entry and the routes ----------------------------------------------------------------------

test('navigation: no entry while the switch is off; the route says the lists are switched off', () =>
  withPage({ hash: '#/', login: 'alice' }, async ({ page }) => {
    await page.locator('.recipe-grid, .empty-state').first().waitFor();
    assert.equal(await page.locator('.topbar .shop-link').isVisible(), false);
    await page.getByRole('button', { name: 'Menu, logged in as alice' }).click();
    assert.equal(await page.getByRole('menuitem', { name: 'Shopping list' }).count(), 0);
    await page.keyboard.press('Escape');
    for (const hash of ['#/shopping', '#/shopping/staples', '#/shopping/groceries']) {
      await page.evaluate((h) => { location.hash = h; }, hash);
      await page.getByRole('heading', { name: 'Not available', level: 1 }).waitFor();
      assert.match(await page.locator('.not-allowed').textContent(), /shopping lists are switched off on this server/);
    }
  }));

test('navigation: with the switch on, "Shopping list" is an icon in the top bar (desktop) and an item of the menu', () =>
  withPage({ hash: '#/', login: 'alice', stub: STUB }, async ({ page }) => {
    const bar = page.locator('.topbar .shop-link');
    await bar.waitFor();
    assert.equal(await bar.getAttribute('href'), '#/shopping');
    // an icon with no words on the page: the name is the tooltip and the accessible name
    // (the number in its corner says how many lines are to buy, and the name says it too)
    const badge = bar.locator('.shop-link-count');
    await badge.waitFor();
    assert.equal(await bar.textContent(), '7');
    assert.equal(await badge.getAttribute('aria-hidden'), 'true');
    assert.equal(await bar.getAttribute('aria-label'), 'Shopping list, 7 to buy');
    assert.equal(await bar.getAttribute('title'), 'Shopping list, 7 to buy');
    assert.equal(await bar.locator('svg').getAttribute('data-icon'), 'cart');
    assert.ok((await bar.boundingBox()).width <= 44, 'icon only');
    // the number sits inside the link's corner
    const [lb, bb] = [await bar.boundingBox(), await badge.boundingBox()];
    assert.ok(bb.x >= lb.x && bb.x + bb.width <= lb.x + lb.width + 0.5 && bb.y >= lb.y && bb.y + bb.height <= lb.y + lb.height, JSON.stringify([lb, bb]));
    assert.equal(await page.getByRole('link', { name: 'Shopping list, 7 to buy', exact: true }).getAttribute('href'), '#/shopping');
    await page.getByRole('button', { name: 'Menu, logged in as alice' }).click();
    const item = page.getByRole('menuitem', { name: 'Shopping list' });
    assert.equal(await item.locator('.menu-count').textContent(), '7');
    assert.equal(await item.getAttribute('href'), '#/shopping');
    await item.click();
    await ready(page);
    assert.equal(await page.title(), 'Groceries · Simmer');
  }));

test('the cart\'s number: none for an empty list; it follows ticks on the list page at once and lines added elsewhere', () =>
  withPage({ hash: '#/', login: 'alice', stub: { shopping: ON } }, async ({ page, stub }) => {
    const bar = page.locator('.topbar .shop-link');
    await bar.waitFor();
    await waitForRequests(stub, 'GET', '/api/shopping/lists');
    await settle(page);
    // nothing to buy: no number, and the plain name
    assert.equal(await bar.locator('.shop-link-count').isVisible(), false);
    assert.equal(await bar.getAttribute('aria-label'), 'Shopping list');
    assert.equal(await bar.getAttribute('title'), 'Shopping list');
    await page.getByRole('button', { name: 'Menu, logged in as alice' }).click();
    assert.equal(await page.getByRole('menuitem', { name: 'Shopping list' }).locator('.menu-count').count(), 0);
    await page.keyboard.press('Escape');
  }).then(() => withPage({ hash: '#/shopping', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    await ready(page);
    const badge = page.locator('.topbar .shop-link-count');
    assert.equal(await badge.textContent(), '7');
    // a tick: one less, said by the list page itself (no read of the lists for it)
    const countReads = () => stub.log.filter((r) => r.method === 'GET' && r.path === '/api/shopping/lists' && !r.query.archived).length;
    assert.equal(countReads(), 1, 'one read at the start');
    const reads = countReads();
    await line(page, 'towels').getByRole('checkbox').check();
    assert.equal(await badge.textContent(), '6');
    await waitForRequests(stub, 'POST', '/api/shopping/lists/groceries/check');
    await line(page, 'towels').getByRole('checkbox').uncheck();
    assert.equal(await badge.textContent(), '7');
    await page.waitForTimeout(500);
    assert.equal(countReads(), reads);
    // another list is open: the number is still the default list's
    await page.evaluate(() => { location.hash = '#/shopping/costco'; });
    await ready(page, 'Costco run');
    await settle(page);
    assert.equal(await badge.textContent(), '7');
    // on another page, a change this page sends to the lists is followed by a read of the number
    await page.evaluate(() => { location.hash = '#/'; });
    await page.locator('.recipe-grid, .empty-state').first().waitFor();
    stub.shopEdit('groceries', (s, list) => { for (const it of s.items.values()) if (it.list_id === list.id && it.id !== 'onions') it.checked = true; });
    await page.evaluate(() => import('/assets/js/core/api.js').then((m) => m.api('/api/shopping/lists/costco/items', { method: 'POST', body: { text: 'batteries' } })));
    await page.waitForFunction(() => document.querySelector('.topbar .shop-link-count').textContent === '1');
    assert.equal(await page.locator('.topbar .shop-link').getAttribute('aria-label'), 'Shopping list, 1 to buy');
  })));

test('navigation: a phone has the entry in the menu only; the bar still fits 320px', () =>
  withPage({ hash: '#/', login: 'alice', stub: STUB, viewport: { width: 320, height: 640 } }, async ({ page }) => {
    await page.locator('.menu-button').waitFor();
    assert.equal(await page.locator('.topbar .shop-link').isVisible(), false);
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth), 0);
    await page.getByRole('button', { name: 'Menu, logged in as alice' }).click();
    await page.getByRole('menuitem', { name: 'Shopping list' }).waitFor();
  }));

test('navigation: a visitor without shopping_read has no entry; logging in would help, so the route asks for it', () =>
  withPage({ hash: '#/', stub: STUB }, async ({ page }) => {
    await page.locator('.menu-button').waitFor();
    assert.equal(await page.locator('.topbar .shop-link').isVisible(), false);
    await page.evaluate(() => { location.hash = '#/shopping'; });
    await page.getByRole('heading', { name: 'Log in', level: 1 }).waitFor();
    assert.match(await page.evaluate(() => location.hash), /^#\/login\?next=%23%2Fshopping$/);
  }));

test('navigation: a user whose group is for administrators only gets "Not available"', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: { ...STUB, access: { levels: { shopping_read: 'admin', shopping_write: 'admin' } } } }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Not available', level: 1 }).waitFor();
    assert.match(await page.locator('.not-allowed').textContent(), /Only an administrator may see the shopping lists/);
    assert.equal(await page.locator('.topbar .shop-link').isVisible(), false);
  }));

test('the switch going off under an open list shows "Not available" at the next session change', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    await ready(page);
    stub.opts.shopping = { enabled: false, unit_hint: 'off' };
    await page.evaluate(() => import('/assets/js/core/api.js').then((m) => m.loadSession()));
    await page.getByRole('heading', { name: 'Not available', level: 1 }).waitFor();
    assert.equal(await page.locator('.topbar .shop-link').isVisible(), false);
  }));

test('a list that is not there says so and links to the default list', () =>
  withPage({ hash: '#/shopping/nope', login: 'alice', stub: STUB, allowHttp: [404] }, async ({ page }) => {
    await page.getByRole('heading', { name: 'List not found', level: 1 }).waitFor();
    assert.equal(await page.getByRole('link', { name: 'Open the default list' }).getAttribute('href'), '#/shopping');
  }));

// ---- the lines -----------------------------------------------------------------------------------------

test('the list: lines grouped by aisle in the store order, with counts, sources and the side panel', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB }, async ({ page }) => {
    await ready(page);
    const titles = await page.locator('.shop-group .shop-group-title').allTextContents();
    assert.deepEqual(titles, ['Produce · 2 lines', 'Meat & seafood · 1 line', 'Dairy & eggs · 1 line', 'Soups & canned · 1 line', 'Spices · 1 line', 'Household · 1 line']);
    assert.match(await page.locator('.shop-lead').textContent(), /^7 to buy · 1 in the cart/);
    const bar = page.getByRole('progressbar', { name: 'In the cart' });
    assert.equal(await bar.getAttribute('aria-valuetext'), '1 of 8 in the cart');
    // a line: tick, amount in bold, the recipes it comes from
    assert.equal(await line(page, 'onions').locator('.shop-amount').textContent(), '2 + 1 cup chopped');
    assert.equal(await line(page, 'onions').locator('.shop-src').textContent(), 'Garlic Pasta · Old Stew');
    assert.equal(await line(page, 'towels').locator('.shop-src').textContent(), 'added by alice');
    assert.equal(await page.getByRole('checkbox', { name: '2 + 1 cup chopped onions' }).isChecked(), false);
    // the shop's unit hint beside the amount
    assert.equal(await line(page, 'chicken').locator('.shop-hint').textContent(), ' ≈ 1¾ lb');
    // the note
    assert.equal(await line(page, 'cream').locator('.shop-note').textContent(), 'the small carton');
    // the side panel: recipes (a link while the recipe exists), skipped staples
    const recipes = page.getByRole('region', { name: 'Recipes on this list' });
    assert.equal(await recipes.getByRole('link', { name: 'Garlic Pasta' }).getAttribute('href'), '#/r/garlic-pasta');
    assert.equal(await recipes.getByRole('link', { name: 'Old Stew' }).count(), 0);
    assert.match(await recipes.textContent(), /8 servings · 3 lines/);
    assert.match(await recipes.textContent(), /no longer in the collection/);
    assert.equal(await page.locator('.shop-recipe[data-list-recipe-id="lr-pasta"] .shop-recipe-actions').count(), 1);
    const staples = page.getByRole('region', { name: 'Staples skipped' });
    await staples.getByRole('button', { name: 'Add kosher salt (1 tsp) to the list' }).waitFor();
    assert.equal(await staples.getByRole('link', { name: 'Staples and aisles' }).getAttribute('href'), '#/shopping/staples');
  }));

test('the special lines: kept apart (each reason worded, an unknown one silent), changed by hand, bought, extra, changed remotely', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB }, async ({ page }) => {
    await ready(page);
    assert.equal(await line(page, 'onions').locator('.shop-apart').textContent(), 'kept apart: the units cannot be added up safely');
    assert.equal(await line(page, 'chicken').locator('.shop-apart').textContent(), 'kept apart: no known weight for a cup of this');
    assert.equal(await line(page, 'mystery').locator('.shop-apart').count(), 0, 'an unknown reason shows nothing');
    assert.equal(await line(page, 'garlic').locator('.shop-text').textContent(), '1 head garlic');
    assert.equal(await line(page, 'garlic').locator('.shop-override').textContent(), 'Changed by hand, calculated amount: 16 g + 3 cloves garlic. Use the calculated amount');
    assert.equal(await cart(page).locator('.shop-line[data-item-id="broth"] .shop-bought').textContent(), 'bought 4 cups, now needed 3');
    assert.match(await line(page, 'broth-extra').locator('.shop-meta').textContent(), /changed in the linked app.*more than what is in the cart/);
    // every reason of the contract has words
    const words = await page.evaluate(() => import('/assets/js/views/shopping-common.js').then((m) => ['no_density', 'not_weighed', 'density_unconfirmed', 'needs_conversion', 'package', 'nonsense'].map(m.apartWords)));
    assert.ok(words.slice(0, 5).every((w) => typeof w === 'string' && w.startsWith('kept apart')));
    assert.equal(words[5], null);
  }));

test('ticking: shown at once in "In the cart", sent as a state, undo puts it back; focus stays in the list', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    await ready(page);
    await page.getByRole('checkbox', { name: '1 cup heavy cream' }).check();
    await cart(page).locator('.shop-line[data-item-id="cream"]').waitFor();
    assert.equal(await page.locator('.shop-cart .shop-group-title').textContent(), 'In the cart · 2 lines');
    const [req] = await waitForRequests(stub, 'POST', '/api/shopping/lists/groceries/check');
    assert.deepEqual(req.body, { items: [{ id: 'cream', checked: true }] });
    assert.ok(req.headers['idempotency-key'], 'a write carries an Idempotency-Key');
    assert.equal(await focusedKey(page), 'tick:broth-extra', 'the focus moves to the next open line');
    assert.equal(stub.shopState().items.get('cream').checked, true);
    // the undo toast
    const t = page.locator('#toasts .toast', { hasText: 'Ticked “1 cup heavy cream”.' });
    await t.getByRole('button', { name: 'Undo' }).click();
    await group(page, 'Dairy & eggs').locator('.shop-line[data-item-id="cream"]').waitFor();
    await waitForRequests(stub, 'POST', '/api/shopping/lists/groceries/check', 2);
    assert.equal(stub.shopState().items.get('cream').checked, false);
    // unticking from the cart joins the extra line with it (the server does): the list is read again
    await cart(page).getByRole('checkbox', { name: '4 cups chicken broth' }).click();
    await page.waitForFunction(() => !document.querySelector('.shop-line[data-item-id="broth-extra"]'));
    assert.equal(await line(page, 'broth').locator('.shop-text').textContent(), '4 cups + 1 cup chicken broth');
    assert.equal(await cart(page).count(), 0);
  }));

test('ticking that fails is put back and says why', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB, allowHttp: [500] }, async ({ page, stub }) => {
    await ready(page);
    stub.override('POST', '/api/shopping/lists/groceries/check', 500, { error: { code: 'internal_error', message: 'the database is gone' } });
    await page.getByRole('checkbox', { name: '1 cup heavy cream' }).click();
    await page.locator('.shop-msg .banner', { hasText: 'the database is gone' }).waitFor();
    await group(page, 'Dairy & eggs').locator('.shop-line[data-item-id="cream"]').waitFor();
    assert.equal(await page.getByRole('checkbox', { name: '1 cup heavy cream' }).isChecked(), false);
  }));

test('a question: use the suggestion, keep apart, or type a text', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    await ready(page);
    const q = page.getByRole('group', { name: 'Combine the amounts of onions?' });
    assert.equal(await q.locator('.shop-q-text').textContent(), 'Combine 2 and 1 cup chopped? Suggested: 4 onions.');
    // type a text, cancel with Escape, then type and save
    await q.getByRole('button', { name: 'Type it' }).click();
    const box = page.getByRole('textbox', { name: 'What to buy of onions' });
    assert.equal(await box.inputValue(), '4 onions');
    await box.press('Escape');
    await q.getByRole('button', { name: 'Keep apart' }).waitFor();
    await q.getByRole('button', { name: 'Type it' }).click();
    await box.fill('');
    await page.getByRole('button', { name: 'Save' }).click();
    await page.getByText('Type what to buy, for example “4 onions”.').waitFor();
    await box.fill('3 big onions');
    await page.getByRole('button', { name: 'Save' }).click();
    await page.getByRole('checkbox', { name: '3 big onions' }).waitFor();
    const [req] = await waitForRequests(stub, 'POST', '/api/shopping/items/onions/answer');
    assert.deepEqual(req.body, { use: 'text', text: '3 big onions', expected_revision: 1 });
    assert.match(await line(page, 'onions').locator('.shop-override').textContent(), /calculated amount: 2 \+ 1 cup chopped onions/);
    assert.equal(await page.getByRole('group', { name: 'Combine the amounts of onions?' }).count(), 0);
  }));

test('a question answered with the suggestion, another kept apart', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: { ...STUB, shoppingSeed: { lists: [{ id: 'l', name: 'Groceries', is_default: true, items: [
    { id: 'a', name: 'onions', amount_text: '2 + 1 cup', question: { id: 'a', amounts: ['2', '1 cup'], suggestion: { text: '4 onions' } } },
    { id: 'b', name: 'garlic', amount_text: '16 g + 3 cloves', question: { id: 'b', amounts: ['16 g', '3 cloves'], suggestion: null } },
  ] }] } } }, async ({ page, stub }) => {
    await ready(page);
    await page.getByRole('button', { name: 'Use “4 onions”' }).click();
    await page.getByRole('checkbox', { name: '4 onions' }).waitFor();
    assert.deepEqual((await waitForRequests(stub, 'POST', '/api/shopping/items/a/answer'))[0].body, { use: 'suggestion', expected_revision: 1 });
    const q = page.getByRole('group', { name: 'Combine the amounts of garlic?' });
    assert.equal(await q.locator('.shop-q-text').textContent(), 'Combine 16 g and 3 cloves?');
    assert.equal(await q.getByRole('button', { name: /^Use/ }).count(), 0, 'no suggestion, no button for it');
    await q.getByRole('button', { name: 'Keep apart' }).click();
    await page.waitForFunction(() => !document.querySelector('.shop-question'));
    assert.deepEqual((await waitForRequests(stub, 'POST', '/api/shopping/items/b/answer'))[0].body, { use: 'apart', expected_revision: 1 });
    assert.equal(await page.getByRole('checkbox', { name: '16 g + 3 cloves garlic' }).count(), 1);
  }));

test('changed by hand: back to the calculated amount', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    await ready(page);
    await line(page, 'garlic').getByRole('button', { name: 'Use the calculated amount' }).click();
    await page.getByRole('checkbox', { name: '16 g + 3 cloves garlic' }).waitFor();
    assert.deepEqual((await waitForRequests(stub, 'PATCH', '/api/shopping/items/garlic'))[0].body, { reset_override: true, expected_revision: 1 });
    assert.equal(await line(page, 'garlic').locator('.shop-override').count(), 0);
    await page.locator('#toasts .toast', { hasText: 'Back to the calculated amount' }).waitFor();
  }));

test('a line\'s sheet: amount, name, note and aisle (which says it moves the food for later lists); only changes are sent', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    await ready(page);
    const more = page.getByRole('button', { name: 'Change 1 cup heavy cream' });
    await more.click();
    const sheet = page.getByRole('dialog', { name: 'Change “1 cup heavy cream”' });
    await sheet.waitFor();
    assert.equal(await page.evaluate(() => document.activeElement.name), 'amount', 'the focus starts on the amount');
    assert.match(await sheet.locator('.field', { hasText: 'Aisle' }).textContent(), /Also where “heavy cream” goes on later lists\./);
    // nothing changed: nothing sent
    await sheet.getByRole('button', { name: 'Save' }).click();
    await sheet.waitFor({ state: 'detached' });
    assert.equal(posts(stub, /\/items\/cream$/).length, 0);
    await more.click();
    await sheet.getByRole('textbox', { name: 'Amount' }).fill('2 cups');
    await sheet.getByRole('textbox', { name: 'Note' }).fill('');
    await sheet.getByRole('combobox', { name: 'Aisle' }).selectOption({ label: 'Frozen' });
    await sheet.getByRole('button', { name: 'Save' }).click();
    await sheet.waitFor({ state: 'detached' });
    const [req] = await waitForRequests(stub, 'PATCH', '/api/shopping/items/cream');
    assert.deepEqual(req.body, { amount: '2 cups', note: '', aisle_id: 'aisle-5', expected_revision: 1 });
    await group(page, 'Frozen').getByRole('checkbox', { name: '2 cups heavy cream' }).waitFor();
    assert.equal(await focusedKey(page), 'more:cream', 'the focus goes back to the line\'s button');
    assert.equal(stub.shopState().foodAisles.get('heavy cream'), 'Frozen');
    // a line typed by hand has no food: only this line moves
    await page.getByRole('button', { name: 'Change paper towels' }).click();
    assert.match(await page.getByRole('dialog').locator('.field', { hasText: 'Aisle' }).textContent(), /Only this line moves\./);
    await page.keyboard.press('Escape');
  }));

test('deleting a line: at once, with an undo that brings it back as it was (restore), links to recipes included', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    await ready(page);
    await page.getByRole('button', { name: 'Change 1 cup heavy cream' }).click();
    await page.getByRole('dialog').getByRole('button', { name: 'Delete' }).click();
    await page.waitForFunction(() => !document.querySelector('.shop-line[data-item-id="cream"]'));
    await waitForRequests(stub, 'DELETE', '/api/shopping/items/cream');
    assert.equal(await focusedKey(page), 'tick:broth-extra');
    await page.locator('#toasts .toast', { hasText: 'Deleted “1 cup heavy cream”.' }).getByRole('button', { name: 'Undo' }).click();
    await page.getByRole('checkbox', { name: '1 cup heavy cream' }).waitFor();
    await waitForRequests(stub, 'POST', '/api/shopping/items/cream/restore');
    assert.equal(posts(stub, /\/items$/).length, 0, 'nothing is typed back by hand');
    await page.locator('#toasts .toast', { hasText: '“1 cup heavy cream” is back on the list.' }).waitFor();
    // as it was: its note, its recipe, its place among Garlic Pasta's lines
    assert.equal(await line(page, 'cream').locator('.shop-note').textContent(), 'the small carton');
    assert.equal(await line(page, 'cream').locator('.shop-src').textContent(), 'Garlic Pasta');
    await page.waitForFunction(() => /3 lines/.test(document.querySelector('.shop-recipe[data-list-recipe-id="lr-pasta"]').textContent));
    assert.equal(await focusedKey(page), 'tick:cream');
  }));

test('a deleted line that cannot be brought back says so', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB, allowHttp: [404] }, async ({ page, stub }) => {
    await ready(page);
    await page.getByRole('button', { name: 'Change 1 pinch saffron' }).click();
    await page.getByRole('dialog').getByRole('button', { name: 'Delete' }).click();
    await waitForRequests(stub, 'DELETE', '/api/shopping/items/mystery');
    stub.override('POST', '/api/shopping/items/mystery/restore', 404, { error: { code: 'not_found', message: 'this line cannot be brought back' } });
    await page.locator('#toasts .toast', { hasText: 'Deleted “1 pinch saffron”.' }).getByRole('button', { name: 'Undo' }).click();
    await page.locator('.shop-msg .banner').waitFor();
    assert.equal(await line(page, 'mystery').count(), 0);
  }));

test('adding: one item, a pasted list of several lines, a merge into an existing line, a skipped staple', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    await ready(page);
    const add = page.getByRole('textbox', { name: 'Add an item' });
    await add.fill('2 lemons');
    await add.press('Enter');
    await group(page, 'Produce').getByRole('checkbox', { name: '2 lemons' }).waitFor();
    assert.equal(await add.inputValue(), '');
    assert.equal(await page.evaluate(() => document.activeElement.name), 'item', 'the focus stays in the field');
    // a pasted list: every line
    await add.focus();
    await page.evaluate(() => {
      const dt = new DataTransfer();
      dt.setData('text/plain', '1 lemons\nAA batteries\n');
      document.activeElement.dispatchEvent(new ClipboardEvent('paste', { clipboardData: dt, bubbles: true, cancelable: true }));
    });
    await page.getByRole('checkbox', { name: 'AA batteries' }).waitFor();
    await page.getByRole('checkbox', { name: '3 lemons' }).waitFor();
    const reqs = await waitForRequests(stub, 'POST', '/api/shopping/lists/groceries/items', 2);
    assert.deepEqual(reqs[1].body, { text: '1 lemons\nAA batteries\n' });
    // a skipped staple, one tap
    await page.getByRole('button', { name: 'Add kosher salt (1 tsp) to the list' }).click();
    await page.getByRole('checkbox', { name: '1 tsp kosher salt' }).waitFor();
    assert.deepEqual((await waitForRequests(stub, 'POST', '/api/shopping/lists/groceries/items', 3))[2].body, { text: '1 tsp kosher salt' });
  }));

test('the cart: "Clear" asks, then takes the ticked lines off', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    await ready(page);
    await cart(page).getByRole('button', { name: 'Clear' }).click();
    const d = page.getByRole('dialog', { name: 'Clear the cart?' });
    assert.match(await d.textContent(), /1 ticked line will be taken off the list/);
    await d.getByRole('button', { name: 'Cancel' }).click();
    assert.equal(posts(stub, /clear-checked/).length, 0);
    await cart(page).getByRole('button', { name: 'Clear' }).click();
    await page.getByRole('dialog', { name: 'Clear the cart?' }).getByRole('button', { name: 'Clear' }).click();
    await cart(page).waitFor({ state: 'detached' });
    await waitForRequests(stub, 'POST', '/api/shopping/lists/groceries/clear-checked');
    assert.equal(stub.shopState().items.get('broth').gone, true, 'deleted for good, not removed');
    await page.locator('#toasts .toast', { hasText: 'The cart is cleared (1 line).' }).waitFor();
  }));

test('the cart: a recipe whose last line is cleared leaves "Recipes on this list" at once', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    await ready(page);
    const stew = page.locator('.shop-recipe[data-list-recipe-id="lr-stew"]');
    await stew.waitFor();
    // Old Stew is the ticked broth and the onions (shared with Garlic Pasta): tick the onions too
    await line(page, 'onions').getByRole('checkbox').check();
    await waitForRequests(stub, 'POST', '/api/shopping/lists/groceries/check');
    await cart(page).getByRole('button', { name: 'Clear' }).click();
    await page.getByRole('dialog', { name: 'Clear the cart?' }).getByRole('button', { name: 'Clear' }).click();
    await stew.waitFor({ state: 'detached' });
    await page.locator('.shop-recipe[data-list-recipe-id="lr-pasta"]').waitFor();
    assert.equal(await page.getByRole('button', { name: 'Add kosher salt (1 tsp) to the list' }).count(), 1, 'Garlic Pasta\'s skipped staple stays');
  }));

test('the cart: cleared on another device, the recipe leaves the panel with the next poll', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB, clock: true }, async ({ page, stub }) => {
    await ready(page);
    const stew = page.locator('.shop-recipe[data-list-recipe-id="lr-stew"]');
    await stew.waitFor();
    stub.shopEdit('groceries', (s) => { s.items.get('onions').checked = true; });
    // another device clears the cart (a request of its own, not through this page)
    await page.evaluate(() => import('/assets/js/core/api.js').then((m) => m.api('/api/shopping/lists/groceries/clear-checked', { method: 'POST' })));
    await page.clock.runFor(5100);
    await stew.waitFor({ state: 'detached' });
    assert.equal(await page.locator('.shop-recipe[data-list-recipe-id="lr-pasta"]').count(), 1);
  }));

test('deleting the last line of a recipe: the recipe leaves the panel; "Undo" adds the text again', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    await ready(page);
    const stew = page.locator('.shop-recipe[data-list-recipe-id="lr-stew"]');
    // the ticked broth cleared: Old Stew keeps the onions
    await cart(page).getByRole('button', { name: 'Clear' }).click();
    await page.getByRole('dialog', { name: 'Clear the cart?' }).getByRole('button', { name: 'Clear' }).click();
    await cart(page).waitFor({ state: 'detached' });
    await stew.waitFor();
    const text = stub.shopState().items.get('onions').display_text;
    await page.getByRole('button', { name: `Change ${text}` }).click();
    await page.getByRole('dialog').getByRole('button', { name: 'Delete' }).click();
    await waitForRequests(stub, 'DELETE', '/api/shopping/items/onions');
    await stew.waitFor({ state: 'detached' });
    await page.locator('.shop-recipe[data-list-recipe-id="lr-pasta"]').waitFor();
    await page.locator('#toasts .toast', { hasText: `Deleted “${text}”.` }).getByRole('button', { name: 'Undo' }).click();
    const [req] = await waitForRequests(stub, 'POST', '/api/shopping/lists/groceries/items');
    assert.deepEqual(req.body, { text });
    assert.equal(posts(stub, /\/restore$/).length, 0, 'the line is gone for good: nothing to restore');
    await page.locator('#toasts .toast', { hasText: `“${text}” is back on the list.` }).waitFor();
  }));

test('grouping by recipe, kept in this browser', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB }, async ({ page }) => {
    await ready(page);
    const sw = page.getByRole('radiogroup', { name: 'Group the lines' });
    await sw.getByRole('radio', { name: 'By recipe' }).click();
    assert.deepEqual(await page.locator('.shop-group .shop-group-title').allTextContents(), ['Garlic Pasta · 5 lines', 'From several recipes · 1 line', 'Added by hand · 1 line']);
    assert.equal(await page.evaluate(() => localStorage.getItem('simmer-shopping-group')), 'recipe');
    await page.reload();
    await ready(page);
    assert.equal(await page.getByRole('radio', { name: 'By recipe' }).getAttribute('aria-checked'), 'true');
    assert.equal(await page.locator('.shop-group .shop-group-title').first().textContent(), 'Garlic Pasta · 5 lines');
  }));

// ---- lists ------------------------------------------------------------------------------------------

test('the list picker: the lists, the default marked, archived ones apart; another list opens at its address', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB }, async ({ page }) => {
    await ready(page);
    await page.getByRole('button', { name: 'Choose a list' }).click();
    const m = page.getByRole('menu', { name: 'Lists' });
    const names = await m.locator('[role=menuitemradio] .menu-label').allTextContents();
    assert.deepEqual(names, ['Groceries (default)', 'Costco run', 'Summer party']);
    assert.equal(await m.getByRole('menuitemradio', { name: /Groceries/ }).getAttribute('aria-checked'), 'true');
    assert.match(await m.textContent(), /Archived/);
    await m.getByRole('menuitemradio', { name: /Costco run/ }).click();
    await ready(page, 'Costco run');
    assert.equal(await page.evaluate(() => location.hash), '#/shopping/costco');
    await page.getByRole('heading', { name: 'Nothing to buy yet' }).waitFor();
  }));

test('list actions: new, rename, make default, archive, delete (asked first)', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB, allowHttp: [400] }, async ({ page, stub }) => {
    await ready(page);
    // new list
    await page.getByRole('button', { name: 'Choose a list' }).click();
    await page.getByRole('menuitem', { name: 'New list…' }).click();
    const d = page.getByRole('dialog', { name: 'New list' });
    await d.getByRole('button', { name: 'Create' }).click();
    await d.getByText('Give the list a name.').waitFor();
    await d.getByRole('textbox', { name: 'Name' }).fill('Party');
    await d.getByRole('button', { name: 'Create' }).click();
    await ready(page, 'Party');
    const id = (await waitForRequests(stub, 'POST', '/api/shopping/lists'))[0] && [...stub.shopState().lists.values()].find((l) => l.name === 'Party').id;
    assert.equal(await page.evaluate(() => location.hash), '#/shopping/' + id);
    // the default list has no Make default, Archive or Delete
    const actions = page.getByRole('button', { name: 'List actions' });
    // rename
    await actions.click();
    await page.getByRole('menuitem', { name: 'Rename…' }).click();
    await page.getByRole('dialog', { name: 'Rename the list' }).getByRole('textbox', { name: 'Name' }).fill('Big party');
    await page.getByRole('dialog').getByRole('button', { name: 'Rename' }).click();
    await ready(page, 'Big party');
    const patch = (await waitForRequests(stub, 'PATCH', '/api/shopping/lists/' + id))[0];
    assert.deepEqual(patch.body, { name: 'Big party', expected_revision: 1 });
    // make default
    await actions.click();
    await page.getByRole('menuitem', { name: 'Make default' }).click();
    await page.locator('#toasts .toast', { hasText: '“Big party” is now the default list.' }).waitFor();
    assert.equal(stub.shopState().lists.get(id).is_default, true);
    await actions.click();
    assert.equal(await page.getByRole('menuitem', { name: 'Delete…' }).count(), 0, 'the default list cannot be deleted');
    assert.equal(await page.getByRole('menuitem', { name: 'Archive' }).count(), 0);
    await page.keyboard.press('Escape');
    // archive another list (asked), then delete one (asked, danger)
    await page.evaluate(() => { location.hash = '#/shopping/groceries'; });
    await ready(page);
    await actions.click();
    await page.getByRole('menuitem', { name: 'Archive' }).click();
    await page.getByRole('dialog', { name: 'Archive “Groceries”?' }).getByRole('button', { name: 'Archive' }).click();
    await ready(page, 'Big party');
    assert.equal(stub.shopState().lists.get('groceries').archived, true);
    await page.evaluate(() => { location.hash = '#/shopping/costco'; });
    await ready(page, 'Costco run');
    await actions.click();
    await page.getByRole('menuitem', { name: 'Delete…' }).click();
    const del = page.getByRole('dialog', { name: 'Delete “Costco run”?' });
    assert.equal(await page.evaluate(() => document.activeElement.textContent), 'Cancel');
    await del.getByRole('button', { name: 'Delete' }).click();
    await ready(page, 'Big party');
    assert.equal(stub.shopState().lists.has('costco'), false);
    // bring an archived list back
    await page.evaluate(() => { location.hash = '#/shopping/groceries'; });
    await ready(page);
    await actions.click();
    await page.getByRole('menuitem', { name: 'Bring back from the archive' }).click();
    await page.locator('#toasts .toast', { hasText: '“Groceries” is back.' }).waitFor();
    assert.equal(stub.shopState().lists.get('groceries').archived, false);
  }));

// ---- send ---------------------------------------------------------------------------------------------

test('send: copy as text to the clipboard; no destination, nothing said about one', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB }, async ({ page, context, stub }) => {
    await context.grantPermissions(['clipboard-read', 'clipboard-write']);
    await ready(page);
    assert.equal(await page.locator('.shop-sync').count(), 0);
    await page.getByRole('button', { name: 'Send' }).click();
    const m = page.getByRole('menu', { name: 'Send' });
    assert.equal(await m.locator('.shop-dest').count(), 0);
    await m.getByRole('menuitem', { name: 'Copy as text' }).click();
    await page.locator('#toasts .toast', { hasText: 'The list is copied as text.' }).waitFor();
    await waitForRequests(stub, 'GET', '/api/shopping/lists/groceries/text');
    const text = await page.evaluate(() => navigator.clipboard.readText());
    assert.match(text, /^Groceries\n\nProduce\n- \[ \] 2 \+ 1 cup chopped onions\n- \[ \] 1 head garlic\n\nMeat & seafood\n/);
  }));

test('print: the open lines by aisle with empty boxes, no chrome, no side panel, no cart', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB }, async ({ page }) => {
    await ready(page);
    let printed = 0;
    await page.exposeFunction('notePrint', () => { printed += 1; });
    await page.evaluate(() => { window.print = () => window.notePrint(); });
    await page.getByRole('button', { name: 'Send' }).click();
    await page.getByRole('menuitem', { name: 'Print' }).click();
    await settle(page);
    assert.equal(printed, 1);
    await page.emulateMedia({ media: 'print' });
    const shown = (sel) => page.locator(sel).first().isVisible();
    for (const sel of ['.topbar', '.shop-side', '.shop-cart', '.shop-tools', '.shop-add', '.shop-progress', '.shop-check', '.shop-more', '.shop-info', '.footer']) assert.equal(await shown(sel), false, sel + ' is not printed');
    assert.equal(await shown('.shop-group'), true);
    const box = await page.locator('.shop-line[data-item-id="onions"] .shop-tick').evaluate((n) => { const cs = getComputedStyle(n, '::before'); return [cs.content, cs.borderTopStyle, cs.width]; });
    assert.equal(box[0], '""');
    assert.equal(box[1], 'solid');
  }));

// what the Print item hands to the browser: counts the calls and the QR codes in place at each
const stubPrint = (page) => page.evaluate(() => { window.__printed = 0; window.print = () => { window.__printed += 1; window.__qrAtPrint = document.querySelectorAll('.shop-print-foot svg.print-qr').length; }; });
const foot = (page) => page.locator('.shop-print-foot');

test('print: a named list ends with a QR code of its own address, on paper only, under the last line', () =>
  withPage({ hash: '#/shopping/costco', login: 'alice', stub: { shopping: ON, shoppingSeed: { ...SAMPLE, lists: SAMPLE.lists.map((l) => (l.id === 'costco' ? { ...l, items: [{ id: 'rice', name: 'rice', amount_text: '5 kg', aisle: 'Pantry' }, { id: 'soap', name: 'soap', aisle: 'Household' }] } : l)) } } }, async ({ page }) => {
    await ready(page, 'Costco run');
    // the code is drawn once the browser is idle after showing the list, so printing from the
    // browser's own menu has it too
    await foot(page).locator('svg.print-qr').waitFor({ state: 'attached' });
    assert.equal(await foot(page).count(), 1);
    assert.equal(await foot(page).isVisible(), false, 'nothing of it on screen');
    assert.equal(await foot(page).getAttribute('aria-hidden'), 'true');
    const width = await page.evaluate(() => document.documentElement.scrollWidth);
    await page.emulateMedia({ media: 'print' });
    assert.equal(await foot(page).isVisible(), true, 'printed');
    const own = new URL('#/shopping/costco', page.url()).href;
    assert.deepEqual(await foot(page).locator('.print-link-title').allTextContents(), ['This list on Simmer']);
    assert.equal(await foot(page).locator('.print-link-url').textContent(), own, 'the address is written out');
    assert.equal(await foot(page).locator('.print-link').getAttribute('data-qr'), own, 'and is what the code encodes');
    assert.equal(await foot(page).locator('svg.print-qr path[fill="#000"]').count(), 1, 'one code');
    // about 25 mm wide, square
    const qr = await foot(page).locator('svg.print-qr').boundingBox();
    assert.deepEqual([qr.width, qr.height].map((px) => Math.round(px / 96 * 25.4)), [25, 25]);
    // directly under the last line: the last entry of the last group, kept with it and whole
    assert.equal(await page.evaluate(() => { const g = [...document.querySelectorAll('.shop-group')].pop(); const f = document.querySelector('.shop-print-foot'); return f.parentElement === g.querySelector('.shop-lines') && f === f.parentElement.lastElementChild && f.previousElementSibling.classList.contains('shop-line'); }), true);
    const cs = await foot(page).evaluate((n) => { const c = getComputedStyle(n); return [c.breakBefore, c.breakInside]; });
    assert.deepEqual(cs, ['avoid', 'avoid']);
    const lastLine = await page.locator('.shop-group .shop-line').last().boundingBox();
    const box = await foot(page).boundingBox();
    assert.ok(box.y >= lastLine.y + lastLine.height - 1 && box.y - (lastLine.y + lastLine.height) < 40, 'right under the last line');
    await page.emulateMedia({ media: 'screen' });
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth), width);
  }));

test('print: the default list encodes an address that opens that same list; the code stays across repaints and an empty list still has it', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB }, async ({ page }) => {
    await ready(page);
    await foot(page).locator('svg.print-qr').waitFor({ state: 'attached' });
    const own = new URL('#/shopping/groceries', page.url()).href;
    assert.equal(await foot(page).locator('.print-link').getAttribute('data-qr'), own, 'by its id, not "the default list"');
    assert.equal(await foot(page).locator('.print-link-url').textContent(), own);
    // a repaint (a tick moves a line to the cart) keeps one foot, with its code, after the last open line
    await line(page, 'towels').locator('.shop-check').check();
    await cart(page).locator('.shop-line[data-item-id="towels"]').waitFor();
    assert.equal(await foot(page).count(), 1);
    assert.equal(await foot(page).locator('svg.print-qr').count(), 1);
    assert.equal(await page.evaluate(() => { const f = document.querySelector('.shop-print-foot'); return !!f.closest('.shop-group') && !f.closest('.shop-cart') && f === f.parentElement.lastElementChild; }), true);
    // the printed address opens the same list
    await page.goto(own);
    await page.reload();
    await ready(page);
    assert.equal(await line(page, 'onions').count(), 1);
    // a list with nothing to buy prints its title and the foot
    await page.evaluate(() => { location.hash = '#/shopping/old'; });
    await ready(page, 'Summer party');
    await page.locator('.shop-check').first().check();
    await cart(page).locator('.shop-line').first().waitFor();
    assert.equal(await page.locator('.shop-group').count(), 0);
    await page.emulateMedia({ media: 'print' });
    assert.equal(await foot(page).isVisible(), true);
    assert.equal(await foot(page).locator('.print-link-url').textContent(), new URL('#/shopping/old', page.url()).href);
  }));

test('print: "Printed <day month, time>" is written when printing starts, from the Print item or the browser\'s own menu', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB, context: { locale: 'en-GB', timezoneId: 'Europe/Berlin' } }, async ({ page }) => {
    await ready(page);
    const printed = foot(page).locator('.shop-printed');
    assert.equal(await printed.textContent(), '', 'no time before anything is printed');
    // the browser's own menu or Ctrl+P: `beforeprint`, and what its listeners leave is on the paper
    await page.clock.setFixedTime(new Date('2026-12-12T16:49:00Z'));
    await page.evaluate(() => window.dispatchEvent(new Event('beforeprint')));
    assert.match(await printed.textContent(), /^Printed 12 December(,| at) 17:49$/, 'local time, in the browser\'s locale');
    // the Print item: the browser fires `beforeprint` from window.print()
    await page.clock.setFixedTime(new Date('2026-12-13T07:05:00Z'));
    await page.evaluate(() => { window.print = () => window.dispatchEvent(new Event('beforeprint')); });
    await page.getByRole('button', { name: 'Send' }).click();
    await page.getByRole('menuitem', { name: 'Print' }).click();
    await page.waitForFunction(() => /13 December/.test(document.querySelector('.shop-printed').textContent));
    assert.match(await printed.textContent(), /^Printed 13 December(,| at) 08:05$/, 'the moment of this print, not of the last one');
    await page.emulateMedia({ media: 'print' });
    assert.equal(await printed.isVisible(), true);
    // another page does not write into a list that is gone
    await page.emulateMedia({ media: 'screen' });
    await page.evaluate(() => { location.hash = '#/'; });
    await page.locator('.recipe-grid, .empty-state').first().waitFor();
    await page.evaluate(() => window.dispatchEvent(new Event('beforeprint')));
  }));

test('print: the QR encoder is not part of the list page; it loads after the list is shown, and Print waits for it', () =>
  withPage({ login: 'alice', stub: STUB }, async ({ page }) => {
    let release;
    const gate = new Promise((r) => { release = r; });
    await page.route('**/js/core/qr.js', async (route) => { await gate; await route.continue(); });
    const seen = [];
    page.on('request', (r) => { const p = new URL(r.url()).pathname; if (p.startsWith('/assets/')) seen.push(p.replace(/^\/assets\/(v\/[0-9a-f]+\/)?/, '')); });
    await page.goto('/#/shopping');
    await ready(page);
    assert.ok(!seen.includes('js/vendor/qrcode.js'), 'the encoder is not loaded with the page');
    await page.waitForTimeout(300);
    assert.ok(seen.includes('js/core/qr.js'), 'it is asked for once the list is up');
    assert.equal(await foot(page).locator('svg.print-qr').count(), 0);
    assert.deepEqual(await foot(page).locator('.print-link-title').allTextContents(), ['This list on Simmer'], 'the caption is there already');
    await stubPrint(page);
    await page.getByRole('button', { name: 'Send' }).click();
    await page.getByRole('menuitem', { name: 'Print' }).click();
    await page.waitForTimeout(200);
    assert.equal(await page.evaluate(() => window.__printed), 0, 'Print waits for the code');
    release();
    await page.waitForFunction(() => window.__printed === 1);
    assert.equal(await page.evaluate(() => window.__qrAtPrint), 1, 'printed with the QR code');
    assert.ok(seen.includes('js/vendor/qrcode.js'));
  }));

test('print: when the QR encoder cannot be loaded the visitor is told, and the list prints with the caption and the address but no code', () =>
  withPage({ login: 'alice', stub: STUB, allowConsole: [/ERR_FAILED/] }, async ({ page }) => {
    await page.route('**/js/core/qr.js', (route) => route.abort());
    await page.goto('/#/shopping');
    await ready(page);
    await page.waitForTimeout(300);
    assert.equal(await page.locator('#toasts .toast').count(), 0, 'the preload fails quietly');
    await stubPrint(page);
    await page.getByRole('button', { name: 'Send' }).click();
    await page.getByRole('menuitem', { name: 'Print' }).click();
    await page.waitForFunction(() => window.__printed === 1);
    assert.equal(await page.evaluate(() => window.__qrAtPrint), 0);
    const t = page.locator('#toasts .toast[data-kind="error"]');
    assert.match(await t.textContent(), /could not be loaded/);
    await page.emulateMedia({ media: 'print' });
    assert.equal(await foot(page).isVisible(), true);
    assert.deepEqual(await foot(page).locator('.print-link-title').allTextContents(), ['This list on Simmer']);
    assert.equal(await foot(page).locator('.print-link-url').textContent(), new URL('#/shopping/groceries', page.url()).href);
    assert.equal(await foot(page).locator('svg').count(), 0);
    // the caption takes the place of the code instead of the code's narrow column
    const cap = await foot(page).locator('figcaption').boundingBox();
    assert.ok(cap.width > 200, 'the address has the width of the page');
  }));

// ---- polling and conflicts ------------------------------------------------------------------------------

test('polling: a change made behind the page\'s back shows within 5 seconds; nothing is asked while the tab is hidden', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB, clock: true }, async ({ page, stub }) => {
    await ready(page);
    const changes = () => stub.requests('GET', '/api/shopping/lists/groceries/changes').length;
    await page.clock.runFor(5100);
    await waitForRequests(stub, 'GET', '/api/shopping/lists/groceries/changes');
    assert.equal(stub.requests('GET', '/api/shopping/lists/groceries/changes')[0].query.since, String(stub.shopState().lists.get('groceries').change));
    stub.shopEdit('groceries', (s, list, h) => { h.makeItem({ id: 'eggs', name: 'eggs', amount_text: '12', aisle: 'Dairy & eggs' }); s.items.get('cream').checked = true; s.items.get('cream').checked_by = 'bo'; });
    await page.clock.runFor(5100);
    await page.getByRole('checkbox', { name: '12 eggs' }).waitFor();
    await cart(page).locator('.shop-line[data-item-id="cream"]').waitFor();
    // a hidden tab asks nothing
    await page.evaluate(() => { Object.defineProperty(document, 'hidden', { configurable: true, get: () => true }); document.dispatchEvent(new Event('visibilitychange')); });
    const n = changes();
    await page.clock.runFor(16000);
    await settle(page);
    assert.equal(changes(), n);
    // visible again: asks at once
    await page.evaluate(() => { Object.defineProperty(document, 'hidden', { configurable: true, get: () => false }); document.dispatchEvent(new Event('visibilitychange')); });
    await waitForRequests(stub, 'GET', '/api/shopping/lists/groceries/changes', n + 1);
  }));

test('polling never redraws a line being edited, catches up when editing ends, and stops on leaving', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB, clock: true }, async ({ page, stub }) => {
    await ready(page);
    await page.getByRole('group', { name: 'Combine the amounts of onions?' }).getByRole('button', { name: 'Type it' }).click();
    const box = page.getByRole('textbox', { name: 'What to buy of onions' });
    await box.fill('5 onions');
    stub.shopEdit('groceries', (s, list, h) => { h.makeItem({ id: 'eggs', name: 'eggs', amount_text: '12' }); });
    const reads = () => stub.requests('GET', '/api/shopping/lists/groceries').filter((r) => r.path === '/api/shopping/lists/groceries').length;
    const before = reads();
    await page.clock.runFor(5100);
    await waitForRequests(stub, 'GET', '/api/shopping/lists/groceries/changes');
    await settle(page);
    assert.equal(reads(), before, 'not read again while a line is edited');
    assert.equal(await box.inputValue(), '5 onions');
    assert.equal(await page.getByRole('checkbox', { name: '12 eggs' }).count(), 0);
    await box.press('Escape');
    await page.getByRole('checkbox', { name: '12 eggs' }).waitFor();
    // leaving stops the questions
    await page.evaluate(() => { location.hash = '#/library'; });
    await page.getByRole('heading', { name: 'Library', level: 1 }).waitFor();
    const n = stub.requests('GET', '/api/shopping/lists/groceries/changes').length;
    await page.clock.runFor(16000);
    await settle(page);
    assert.equal(stub.requests('GET', '/api/shopping/lists/groceries/changes').length, n);
  }));

test('a conflict (409) reads the list again and says so', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB, allowHttp: [409] }, async ({ page, stub }) => {
    await ready(page);
    // somebody else changed the garlic line meanwhile
    stub.shopEdit('groceries', (s) => { const g = s.items.get('garlic'); g.revision = 5; g.note = 'from the market'; });
    await line(page, 'garlic').getByRole('button', { name: 'Use the calculated amount' }).click();
    await page.locator('#toasts .toast', { hasText: 'This list was changed somewhere else, so it was loaded again.' }).waitFor();
    assert.equal(await line(page, 'garlic').locator('.shop-note').textContent(), 'from the market');
    const r = stub.log.find((x) => x.method === 'PATCH' && x.path === '/api/shopping/items/garlic');
    assert.equal(r.status, 409);
    // the sheet: a conflict closes it and reads the list
    stub.shopEdit('groceries', (s) => { s.items.get('cream').revision = 9; });
    await page.getByRole('button', { name: 'Change 1 cup heavy cream' }).click();
    await page.getByRole('dialog').getByRole('textbox', { name: 'Note' }).fill('two');
    await page.getByRole('dialog').getByRole('button', { name: 'Save' }).click();
    await page.getByRole('dialog').waitFor({ state: 'detached' });
    assert.equal(await page.locator('#toasts .toast', { hasText: 'changed somewhere else' }).count() >= 1, true);
  }));

// ---- read-only, phone -----------------------------------------------------------------------------------

test('read only (shopping_read without shopping_write): the list without a control that changes it', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: { ...STUB, access: { levels: { shopping_write: 'admin' } } } }, async ({ page }) => {
    await ready(page);
    assert.equal(await page.getByRole('checkbox').count(), 0);
    assert.equal(await page.getByRole('textbox', { name: 'Add an item' }).count(), 0);
    assert.equal(await page.locator('.shop-more, .shop-clear, .shop-question, .shop-override .link-btn, .shop-skip-add').count(), 0);
    assert.match(await cart(page).locator('.shop-line').textContent(), /\(in the cart\)/);
    await page.getByRole('button', { name: 'List actions' }).click();
    const items = await page.getByRole('menu', { name: 'List actions' }).getByRole('menuitem').allTextContents();
    assert.deepEqual(items, ['Staples and aisles']);
    await page.keyboard.press('Escape');
    await page.getByRole('button', { name: 'Choose a list' }).click();
    assert.equal(await page.getByRole('menuitem', { name: 'New list…' }).count(), 0);
    await page.keyboard.press('Escape');
    // copy and print stay
    await page.getByRole('button', { name: 'Send' }).click();
    await page.getByRole('menuitem', { name: 'Copy as text' }).waitFor();
    await page.keyboard.press('Escape');
    // staples and aisles: shown, nothing to change
    await page.evaluate(() => { location.hash = '#/shopping/staples'; });
    await page.getByRole('heading', { name: 'Staples and aisles', level: 1 }).waitFor();
    assert.equal(await page.getByRole('switch', { name: 'Skip staples when adding recipes' }).isDisabled(), true);
    assert.equal(await page.locator('.staple-actions, .aisle-actions, .shop-add-one').count(), 0);
    assert.equal(await page.getByRole('button', { name: 'Dismiss chicken broth' }).count(), 0);
  }));

test('on a phone: big targets, a progress bar, the side panel under the list, no sideways scrolling at 320px', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: STUB, viewport: { width: 390, height: 844 }, context: { hasTouch: true } }, async ({ page }) => {
    await ready(page);
    const tick = await line(page, 'cream').locator('.shop-tick').boundingBox();
    assert.ok(tick.height >= 44, 'the tick target is ' + tick.height + 'px high');
    assert.ok(tick.width > 250, 'the whole line ticks');
    const more = await line(page, 'cream').locator('.shop-more').boundingBox();
    assert.ok(more.width >= 44 && more.height >= 44);
    assert.equal(await page.getByRole('progressbar', { name: 'In the cart' }).isVisible(), true);
    const listBox = await page.locator('.shop-main').boundingBox();
    const side = await page.locator('.shop-side').boundingBox();
    assert.ok(side.y > listBox.y + listBox.height - 1, 'the side panel is below the list');
    for (const w of [390, 320]) {
      await page.setViewportSize({ width: w, height: 700 });
      await settle(page);
      assert.equal(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth), 0, 'no sideways scrolling at ' + w);
    }
    // the line's sheet is a bottom sheet with its fields
    await line(page, 'cream').locator('.shop-more').tap();
    await page.getByRole('dialog', { name: 'Change “1 cup heavy cream”' }).waitFor();
  }));

// ---- staples and aisles ------------------------------------------------------------------------------------

test('staples: the switch, add, running low, synonyms, remove; suggestions added or dismissed', () =>
  withPage({ hash: '#/shopping/staples', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Staples and aisles', level: 1 }).waitFor();
    assert.equal(await page.getByRole('link', { name: 'Shopping list' }).first().getAttribute('href'), '#/shopping');
    const sw = page.getByRole('switch', { name: 'Skip staples when adding recipes' });
    assert.equal(await sw.isChecked(), true);
    await sw.uncheck();
    assert.deepEqual((await waitForRequests(stub, 'PUT', '/api/shopping/settings'))[0].body, { skip_staples: false });
    assert.equal(stub.shopState().skip_staples, false);
    // add
    const name = page.getByRole('textbox', { name: 'Add a staple' });
    await page.locator('.shop-add-one').first().getByRole('button', { name: 'Add' }).click();
    await page.getByText('Type a name first.').waitFor();
    await name.fill('butter');
    await name.press('Enter');
    await page.locator('.staple[data-staple="butter"]').waitFor();
    assert.equal((await waitForRequests(stub, 'PUT', '/api/shopping/staples/butter'))[0].body && true, true);
    assert.equal(await page.evaluate(() => document.activeElement.name), 'staple-add');
    // running low (a toggle)
    const low = page.getByRole('button', { name: 'olive oil is running low' });
    assert.equal(await low.getAttribute('aria-pressed'), 'false');
    await low.click();
    await page.locator('.staple[data-staple="olive oil"] .staple-low').waitFor();
    assert.equal(await page.getByRole('button', { name: 'olive oil is running low' }).getAttribute('aria-pressed'), 'true');
    assert.equal(await focusedKey(page), 'low:olive oil');
    assert.deepEqual((await waitForRequests(stub, 'PUT', '/api/shopping/staples/olive%20oil'))[0].body, { running_low: true });
    // synonyms
    await page.getByRole('button', { name: 'Synonyms of kosher salt' }).click();
    const d = page.getByRole('dialog', { name: 'Synonyms of “kosher salt”' });
    await d.getByRole('textbox', { name: 'Synonyms' }).fill('salt, sea salt');
    await d.getByRole('button', { name: 'Save' }).click();
    await page.locator('.staple[data-staple="kosher salt"] .staple-syn', { hasText: 'also: salt, sea salt' }).waitFor();
    assert.deepEqual(stub.shopState().staples.find((x) => x.food_key === 'kosher salt').synonyms, ['salt', 'sea salt']);
    // remove
    await page.getByRole('button', { name: 'Remove soy sauce' }).click();
    await page.locator('.staple[data-staple="soy sauce"]').waitFor({ state: 'detached' });
    await waitForRequests(stub, 'DELETE', '/api/shopping/staples/soy%20sauce');
    // suggestions
    await page.getByRole('button', { name: 'Add chicken broth as a staple' }).click();
    await page.locator('.staple[data-staple="chicken broth"]').waitFor();
    assert.equal(await page.locator('[data-suggestion="chicken broth"]').count(), 0);
    await page.getByRole('button', { name: 'Dismiss dried oregano' }).click();
    await page.locator('.shop-suggest').waitFor({ state: 'detached' });
    assert.deepEqual((await waitForRequests(stub, 'POST', '/api/shopping/staples/dismiss'))[0].body, { name: 'dried oregano' });
  }));

test('staples and aisles: three sections with a menu; each has its address, and the focus goes to its title', () =>
  withPage({ hash: '#/shopping/staples', login: 'alice', stub: STUB }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Staples', level: 2 }).waitFor();
    const menu = page.getByRole('navigation', { name: 'Sections of staples and aisles' });
    assert.deepEqual(await menu.getByRole('link').allTextContents(), ['Staples', 'Aisle order', 'Food aisles']);
    const current = () => menu.locator('[aria-current="page"]').allTextContents();
    assert.deepEqual(await current(), ['Staples']);
    assert.equal(await page.locator('.shop-card').count(), 1);
    await menu.getByRole('link', { name: 'Aisle order' }).click();
    await page.getByRole('heading', { name: 'Aisle order', level: 2 }).waitFor();
    assert.equal(await page.evaluate(() => location.hash), '#/shopping/aisles');
    assert.deepEqual(await current(), ['Aisle order']);
    assert.equal(await page.locator('.shop-card').count(), 1);
    assert.equal(await page.evaluate(() => document.activeElement.textContent), 'Aisle order');
    assert.equal(await page.title(), 'Aisle order · Staples and aisles · Simmer');
    await menu.getByRole('link', { name: 'Food aisles' }).click();
    await page.getByRole('region', { name: 'Aisle for each food' }).waitFor();
    assert.equal(await page.evaluate(() => location.hash), '#/shopping/foods');
    // Back leads to the section before
    await page.goBack();
    await page.getByRole('heading', { name: 'Aisle order', level: 2 }).waitFor();
    assert.deepEqual(await current(), ['Aisle order']);
  }));

test('aisle for each food: empty it says how foods get here; a food typed in is given an aisle, then changed', () =>
  withPage({ hash: '#/shopping/foods', login: 'alice', stub: { shopping: ON, shoppingSeed: { ...SAMPLE, foods: [] } } }, async ({ page, stub }) => {
    const card = page.getByRole('region', { name: 'Aisle for each food' });
    await card.waitFor();
    const before = await page.locator('.food').count();
    const find = card.getByRole('searchbox', { name: 'Find a food' });
    await find.fill('Tahini');
    await card.getByText('“Tahini” has no aisle yet.').waitFor();
    await card.getByRole('combobox', { name: 'Aisle for Tahini' }).selectOption('Spices');
    await page.locator('#toasts .toast', { hasText: '“Tahini” goes in Spices from now on.' }).waitFor();
    assert.deepEqual((await waitForRequests(stub, 'PUT', '/api/shopping/foods/Tahini/aisle'))[0].body, { aisle: 'Spices' });
    await page.locator('.food[data-food="tahini"] .food-source', { hasText: 'set by hand' }).waitFor();
    assert.equal(await card.locator('.food-new').count(), 0);
    assert.equal(await focusedKey(page), 'food:tahini');
    // changing one that is listed says so
    await card.getByRole('combobox', { name: 'Aisle for Tahini' }).selectOption('Produce');
    await page.locator('#toasts .toast', { hasText: '“Tahini” goes in Produce from now on.' }).waitFor();
    assert.equal(stub.shopState().foodAisles.get('tahini'), 'Produce');
    await find.fill('');
    assert.equal(await page.locator('.food').count(), before + 1);
  }));

test('aisles: reorder with the keyboard (the focus stays on the handle), add before Other, rename, remove (asked); Other stays', () =>
  withPage({ hash: '#/shopping/aisles', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Staples and aisles', level: 1 }).waitFor();
    const names = () => page.locator('.aisle .aisle-name').evaluateAll((ns) => ns.map((n) => n.firstChild.textContent));
    assert.equal((await names())[0], 'Produce');
    // Other: no rename, no remove, but it moves like the others
    assert.equal(await page.getByRole('button', { name: 'Rename Other' }).count(), 0);
    assert.equal(await page.getByRole('button', { name: 'Remove Other' }).count(), 0);
    assert.equal(await page.getByRole('button', { name: 'Move Other', exact: true }).count(), 1);
    // no Move up / Move down buttons any more: one handle a row, described for assistive technology
    assert.equal(await page.getByRole('button', { name: /^Move .* (up|down)$/ }).count(), 0);
    const grip = page.getByRole('button', { name: 'Move Bakery', exact: true });
    assert.match(await grip.evaluate((b) => document.getElementById(b.getAttribute('aria-describedby')).textContent), /Drag, or press the Up and Down arrow keys, to move an aisle\./);
    // keyboard: move Bakery up twice (the second time it is first: nothing happens)
    await grip.focus();
    const y0 = await page.evaluate(() => window.scrollY);
    await page.keyboard.press('ArrowUp');
    await waitForRequests(stub, 'PUT', '/api/shopping/aisles');
    assert.deepEqual((await names()).slice(0, 3), ['Bakery', 'Produce', 'Meat & seafood']);
    assert.equal(await focusedKey(page), 'grip:aisle-2');
    await page.keyboard.press('ArrowUp');
    await settle(page);
    assert.equal(stub.requests('PUT', '/api/shopping/aisles').length, 1);
    assert.equal(await page.evaluate(() => window.scrollY), y0);
    const sent = stub.requests('PUT', '/api/shopping/aisles')[0].body;
    assert.equal(sent.store_id, 'store-1');
    assert.deepEqual(sent.aisles.slice(0, 2), [{ id: 'aisle-2', name: 'Bakery' }, { id: 'aisle-1', name: 'Produce' }]);
    // down
    await page.keyboard.press('ArrowDown');
    await waitForRequests(stub, 'PUT', '/api/shopping/aisles', 2);
    assert.deepEqual((await names()).slice(0, 2), ['Produce', 'Bakery']);
    assert.equal(await focusedKey(page), 'grip:aisle-2');
    await page.waitForFunction(() => /Bakery moved to place 2 of 15/.test(document.querySelector('[data-announcer=polite]').textContent));
    // add: goes before Other
    await page.getByRole('textbox', { name: 'Add an aisle' }).fill('Bulk foods');
    await page.getByRole('textbox', { name: 'Add an aisle' }).press('Enter');
    await page.getByRole('button', { name: 'Rename Bulk foods' }).waitFor();
    assert.deepEqual((await names()).slice(-2), ['Bulk foods', 'Other']);
    assert.deepEqual(stub.requests('PUT', '/api/shopping/aisles')[2].body.aisles.slice(-2), [{ name: 'Bulk foods' }, { id: 'aisle-15', name: 'Other' }]);
    // rename
    await page.getByRole('button', { name: 'Rename Bulk foods' }).click();
    await page.getByRole('dialog').getByRole('textbox', { name: 'Name' }).fill('Bulk');
    await page.getByRole('dialog').getByRole('button', { name: 'Rename' }).click();
    await page.getByRole('button', { name: 'Rename Bulk', exact: true }).waitFor();
    // remove: asked; the page says the items go to Other
    await page.getByRole('button', { name: 'Remove Frozen' }).click();
    const d = page.getByRole('dialog', { name: 'Remove “Frozen”?' });
    assert.match(await d.textContent(), /go to Other/);
    await d.getByRole('button', { name: 'Remove' }).click();
    await page.getByRole('button', { name: 'Remove Frozen' }).waitFor({ state: 'detached' });
    assert.equal((await names()).includes('Frozen'), false);
    assert.match(await page.locator('.shop-card', { hasText: 'Aisle order' }).locator('p').first().textContent(), /Items of an aisle you remove go to Other/);
  }));

test('aisles: drag a row by its handle (mouse); a press without movement and Escape send nothing; the handle keeps a finger from scrolling', () =>
  withPage({ hash: '#/shopping/aisles', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Staples and aisles', level: 1 }).waitFor();
    const names = () => page.locator('.aisle .aisle-name').evaluateAll((ns) => ns.map((n) => n.firstChild.textContent));
    const card = page.getByRole('region', { name: 'Aisle order' });
    const grip = (name) => card.getByRole('button', { name: `Move ${name}`, exact: true });
    const centre = async (loc) => { const b = await loc.boundingBox(); return { x: b.x + b.width / 2, y: b.y + b.height / 2 }; };
    const row = (name) => card.locator('.aisle').filter({ has: page.locator('.aisle-name', { hasText: name }) });
    assert.equal(await grip('Produce').evaluate((b) => getComputedStyle(b).touchAction), 'none');
    assert.equal(await row('Produce').evaluate((r) => getComputedStyle(r).touchAction), 'auto');
    assert.match(await card.locator('p').first().textContent(), /drag it by the dots at its left, or use the Up and Down arrow keys/);
    // a press and release without movement: nothing
    await grip('Produce').evaluate((g) => g.scrollIntoView({ block: 'center' }));
    const p = await centre(grip('Produce'));
    await page.mouse.move(p.x, p.y);
    await page.mouse.down();
    await page.mouse.up();
    await settle(page);
    assert.equal(stub.requests('PUT', '/api/shopping/aisles').length, 0);
    // Escape during a drag: the order is put back, nothing is sent
    await page.mouse.down();
    const dairy = await centre(row('Dairy & eggs'));
    for (let k = 1; k <= 6; k++) await page.mouse.move(p.x, p.y + (dairy.y + 10 - p.y) * k / 6);
    assert.equal(await row('Produce').evaluate((r) => r.classList.contains('dragging')), true);
    assert.equal(await page.evaluate(() => document.body.classList.contains('aisle-drag-on')), true);
    await page.keyboard.press('Escape');
    await page.mouse.up();
    await settle(page);
    assert.equal(stub.requests('PUT', '/api/shopping/aisles').length, 0);
    assert.deepEqual((await names()).slice(0, 4), ['Produce', 'Bakery', 'Meat & seafood', 'Dairy & eggs']);
    assert.equal(await page.evaluate(() => document.body.classList.contains('aisle-drag-on') || !!document.querySelector('.aisle.dragging, .aisle[style*="transform"]')), false);
    // a move by the keyboard whose save is still on its way when the drag starts
    let release;
    const gate = new Promise((r) => { release = r; });
    await page.route('**/api/shopping/aisles', async (route) => { if (route.request().method() === 'PUT') await gate; await route.continue(); });
    await grip('Household').focus();
    await page.keyboard.press('ArrowDown');
    assert.deepEqual((await names()).slice(-2), ['Other', 'Household']);
    await page.evaluate(() => window.scrollTo(0, 0));
    // drag Produce below Dairy & eggs, in steps: one more PUT with the new order, announced
    const p2 = await centre(grip('Produce'));
    const target = await centre(row('Dairy & eggs'));
    await page.mouse.move(p2.x, p2.y);
    await page.mouse.down();
    for (let k = 1; k <= 4; k++) await page.mouse.move(p2.x + k, p2.y + (target.y + 12 - p2.y) * k / 8);
    // the answer to the earlier save arrives and draws the page again in the middle of the drag: the drag goes on
    release();
    await waitForRequests(stub, 'PUT', '/api/shopping/aisles');
    await settle(page);
    assert.equal(await row('Produce').evaluate((r) => r.classList.contains('dragging')), true);
    for (let k = 5; k <= 8; k++) await page.mouse.move(p2.x + k, p2.y + (target.y + 12 - p2.y) * k / 8);
    await page.mouse.up();
    await waitForRequests(stub, 'PUT', '/api/shopping/aisles', 2);
    assert.deepEqual((await names()).slice(0, 5), ['Bakery', 'Meat & seafood', 'Dairy & eggs', 'Produce', 'Frozen']);
    const sent = stub.requests('PUT', '/api/shopping/aisles');
    assert.equal(sent.length, 2);
    assert.deepEqual(sent[1].body.aisles.slice(0, 5).map((a) => a.name), ['Bakery', 'Meat & seafood', 'Dairy & eggs', 'Produce', 'Frozen']);
    assert.equal(sent[1].body.aisles.length, 15);
    await page.waitForFunction(() => /Produce moved to place 4 of 15/.test(document.querySelector('[data-announcer=polite]').textContent));
    assert.equal(await focusedKey(page), 'grip:aisle-1');
    await settle(page);
    assert.equal(stub.requests('PUT', '/api/shopping/aisles').length, 2);
  }));

test('aisles: a drag on a phone scrolls the page at the bottom edge and drops Produce far down; leaving mid-drag leaves nothing behind', () =>
  withPage({ hash: '#/shopping/aisles', login: 'alice', stub: STUB, viewport: { width: 360, height: 640 }, context: { hasTouch: true, isMobile: true } }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Staples and aisles', level: 1 }).waitFor();
    const names = () => page.locator('.aisle .aisle-name').evaluateAll((ns) => ns.map((n) => n.firstChild.textContent));
    const grip = page.getByRole('button', { name: 'Move Produce', exact: true });
    await grip.scrollIntoViewIfNeeded();
    const b = await grip.boundingBox();
    assert.ok(b.width >= 44 && b.height >= 44, JSON.stringify(b));
    // touch-type pointer events: hold near the bottom edge until the page has scrolled
    const x = b.x + b.width / 2, y = b.y + b.height / 2;
    const fire = (type, cy) => grip.evaluate((g, [t, px, py]) => {
      const target = t === 'pointerdown' ? g : (g.hasPointerCapture(7) ? g : document.elementFromPoint(px, py) || document.body);
      target.dispatchEvent(new PointerEvent(t, { pointerId: 7, pointerType: 'touch', isPrimary: true, button: t === 'pointermove' ? -1 : 0, buttons: t === 'pointerup' ? 0 : 1, clientX: px, clientY: py, bubbles: true, cancelable: true }));
    }, [type, x, cy]);
    await fire('pointerdown', y);
    const s0 = await page.evaluate(() => window.scrollY);
    for (let k = 1; k <= 5; k++) await fire('pointermove', y + (632 - y) * k / 5);
    await page.waitForFunction((s) => window.scrollY > s + 200, s0);
    // keep holding at the edge until the fifth aisle is above the drop point: how far the page
    // has scrolled by now depends on the machine's speed
    await page.waitForFunction(() => document.querySelectorAll('.aisle')[4].getBoundingClientRect().top < 560);
    await fire('pointermove', 600);
    await fire('pointerup', 600);
    await waitForRequests(stub, 'PUT', '/api/shopping/aisles');
    const order = await names();
    assert.ok(order.indexOf('Produce') >= 3, order.join(', '));
    assert.equal(stub.requests('PUT', '/api/shopping/aisles').length, 1);
    // leaving the page in the middle of a drag: nothing sent, nothing left behind
    const g2 = page.getByRole('button', { name: 'Move Bakery', exact: true });
    await g2.scrollIntoViewIfNeeded();
    await g2.evaluate((g) => {
      const r = g.getBoundingClientRect();
      g.dispatchEvent(new PointerEvent('pointerdown', { pointerId: 8, pointerType: 'touch', isPrimary: true, button: 0, buttons: 1, clientX: r.x + 5, clientY: r.y + 5, bubbles: true, cancelable: true }));
      g.dispatchEvent(new PointerEvent('pointermove', { pointerId: 8, pointerType: 'touch', isPrimary: true, button: -1, buttons: 1, clientX: r.x + 5, clientY: r.y + 120, bubbles: true, cancelable: true }));
    });
    assert.equal(await page.evaluate(() => document.body.classList.contains('aisle-drag-on')), true);
    await page.evaluate(() => { location.hash = '#/shopping'; });
    await ready(page);
    await page.evaluate(() => window.dispatchEvent(new PointerEvent('pointerup', { pointerId: 8, pointerType: 'touch', isPrimary: true, bubbles: true })));
    await settle(page);
    assert.equal(await page.evaluate(() => document.body.classList.contains('aisle-drag-on')), false);
    assert.equal(stub.requests('PUT', '/api/shopping/aisles').length, 1);
  }));

test('aisles: a removed aisle\'s lines show under Other on the list', () =>
  withPage({ hash: '#/shopping/aisles', login: 'alice', stub: STUB }, async ({ page }) => {
    await page.getByRole('heading', { name: 'Staples and aisles', level: 1 }).waitFor();
    await page.getByRole('button', { name: 'Remove Spices' }).click();
    await page.getByRole('dialog').getByRole('button', { name: 'Remove' }).click();
    await page.getByRole('button', { name: 'Remove Spices' }).waitFor({ state: 'detached' });
    await page.getByRole('link', { name: 'Shopping list' }).first().click();
    await ready(page);
    await group(page, 'Other').getByRole('checkbox', { name: '1 pinch saffron' }).waitFor();
  }));

test('stores: a second store (from a backup) is chosen, renamed and removed; one a list uses is refused; the last one stays', () =>
  withPage({ hash: '#/shopping/aisles', login: 'alice', allowHttp: [400], stub: { shopping: ON, shoppingSeed: { ...SAMPLE, stores: [{ id: 'market', name: 'Market', aisles: ['Stalls', 'Other'] }] } } }, async ({ page, stub }) => {
    await page.getByRole('heading', { name: 'Staples and aisles', level: 1 }).waitFor();
    const card = page.getByRole('region', { name: 'Aisle order' });
    const pick = card.getByRole('combobox', { name: 'Store' });
    assert.deepEqual(await pick.locator('option').allTextContents(), ['My store', 'Market']);
    await pick.selectOption({ label: 'Market' });
    await card.locator('.aisle', { hasText: 'Stalls' }).waitFor();
    // rename
    await card.getByRole('button', { name: 'Rename store Market' }).click();
    const d = page.getByRole('dialog', { name: 'Rename “Market”' });
    await d.getByRole('textbox', { name: 'Name' }).fill('Farmers market');
    await d.getByRole('button', { name: 'Rename' }).click();
    await page.locator('#toasts .toast', { hasText: 'The store is now called “Farmers market”.' }).waitFor();
    assert.deepEqual(posts(stub, /\/stores\//).map((r) => [r.method, r.path, r.body]), [['PATCH', '/api/shopping/stores/market', { name: 'Farmers market' }]]);
    assert.equal(await focusedKey(page), 'store-rename');
    // the first store sorts the lists: refused, with the server's reason
    await pick.selectOption({ label: 'My store' });
    await card.getByRole('button', { name: 'Remove store My store' }).click();
    await page.getByRole('dialog', { name: 'Remove the store “My store”?' }).getByRole('button', { name: 'Remove' }).click();
    await page.locator('.shop-msg .banner-error', { hasText: /in use by the list "Costco run", "Groceries", "Summer party"/ }).waitFor();
    // the other one goes; with one store left there is no picker and no Remove
    await pick.selectOption({ label: 'Farmers market' });
    await card.getByRole('button', { name: 'Remove store Farmers market' }).click();
    await page.getByRole('dialog', { name: 'Remove the store “Farmers market”?' }).getByRole('button', { name: 'Remove' }).click();
    await page.locator('#toasts .toast', { hasText: 'The store “Farmers market” is removed.' }).waitFor();
    assert.equal(await card.getByRole('combobox', { name: 'Store' }).count(), 0);
    assert.match(await card.locator('.shop-store-name').textContent(), /^Store: My store$/);
    assert.equal(await card.getByRole('button', { name: /^Remove store/ }).count(), 0);
    assert.deepEqual(stub.shopState().stores.map((x) => x.id), ['store-1']);
  }));
