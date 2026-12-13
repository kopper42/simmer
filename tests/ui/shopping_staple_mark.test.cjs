'use strict';
// Marking a food as a staple where it is seen (docs/SHOPPING_LISTS.md section 3.5): the jar on a
// line of the "Add to list" dialog ("I always have <name>", with a notice and Undo), and "I always
// have this" in a list line's sheet (the line comes off the list; Undo brings it back). Against
// tests/ui/lib/stub-shopping.cjs seeded with ADD_SAMPLE (Garlic Pasta offers a line of every kind)
// or SAMPLE.
const { test, after } = require('node:test');
const { withPage, closeBrowser, waitForRequests, assert } = require('./lib/harness.cjs');
const { ON, SAMPLE, ADD_SAMPLE, OFFERS } = require('./lib/stub-shopping.cjs');
after(closeBrowser);

const STUB = { shopping: ON, shoppingSeed: ADD_SAMPLE };
const settle = (page) => page.waitForTimeout(100);
const dlg = (page) => page.getByRole('dialog', { name: 'Add to shopping list' });
const item = (page, id) => dlg(page).locator(`.shop-add-item[data-line-id="${id}"]`);
const previews = (stub) => stub.log.filter((r) => r.method === 'POST' && /\/preview$/.test(r.path));
const commits = (stub) => stub.log.filter((r) => r.method === 'POST' && /\/lists\/[^/]+\/recipes$/.test(r.path));
const staplesSent = (stub) => stub.log.filter((r) => r.method !== 'GET' && /^\/api\/shopping\/staples\//.test(r.path)).map((r) => `${r.method} ${decodeURIComponent(r.path)}`);
const focused = (page) => page.evaluate(() => { const a = document.activeElement; return a && (a.dataset.fkey || a.getAttribute('aria-label') || a.textContent.trim()); });
const settled = (page) => page.waitForFunction(() => !document.querySelector('.shop-add-lines.is-updating'));
const lineIds = (page) => dlg(page).locator('.shop-add-items > .shop-add-item').evaluateAll((xs) => xs.map((x) => x.dataset.lineId));
const addLabel = (page) => dlg(page).locator('.shop-add-go').textContent();
const said = (page) => page.locator('[data-announcer="polite"]').textContent();
const isStaple = (stub, key) => stub.shopState().staples.some((s) => s.food_key === key);

async function openDialog(page) {
  await page.locator('.recipe-actions').first().waitFor();
  await page.getByRole('button', { name: 'Add to list' }).click();
  await dlg(page).locator('.shop-add-items').first().waitFor();
  await settled(page);
}

// ---- the Add dialog ------------------------------------------------------------------------------------------

test('the dialog: a jar per line, the legend, the filled jar of the staples; marking moves the line, Undo brings it back', () =>
  withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    await openDialog(page);
    // a jar on every line but the reference (bread); kosher salt is a staple already, in the chips
    const jars = await dlg(page).locator('.shop-add-jar').evaluateAll((xs) => xs.map((x) => [x.closest('.shop-add-item').dataset.lineId, x.getAttribute('aria-label'), x.title]));
    assert.deepEqual(jars.map((j) => j[0]), ['r0-l1', 'r0-l2', 'r0-l3', 'r0-l4', 'r0-l5', 'r0-l6', 'r0-l7']);
    assert.deepEqual(jars[5], ['r0-l6', 'I always have tahini', 'I always have tahini']);
    assert.equal(await item(page, 'r0-l8').locator('.shop-add-jar').count(), 0, 'a reference has none');
    assert.equal(await item(page, 'r0-l8').locator('.shop-add-jar-gap').count(), 1, 'but a gap, so the aisles line up');
    // the aisles and the jars line up at the right edge
    const rights = await dlg(page).locator('.shop-add-items > .shop-add-item > .shop-add-row').evaluateAll((rows) => rows.map((r) => {
      const a = r.querySelector('.shop-add-aisle').getBoundingClientRect(); const j = r.lastElementChild.getBoundingClientRect(); return [Math.round(a.right), Math.round(j.right)];
    }));
    assert.equal(new Set(rights.map((x) => x[0])).size, 1, 'aisles end at one edge: ' + JSON.stringify(rights));
    assert.equal(new Set(rights.map((x) => x[1])).size, 1, 'jars end at one edge');
    // the legend (its jar decorative), the filled jar in front of the staples
    const head = dlg(page).getByRole('heading', { name: /^Will be added/ });
    assert.match(await head.textContent(), /amounts for 4 servings · +marks what you always have$/);
    assert.equal(await head.locator('svg[data-icon="jar"][aria-hidden="true"]').count(), 1);
    const stHead = dlg(page).getByRole('heading', { name: /^Staples, left out/ });
    assert.equal(await stHead.locator('svg.icon-fill[data-icon="jar"][aria-hidden="true"]').count(), 1);
    assert.equal(await addLabel(page), 'Add 7 items');

    const before = previews(stub).length;
    await item(page, 'r0-l6').getByRole('button', { name: 'I always have tahini' }).click();
    await dlg(page).locator('.shop-add-marked').waitFor();
    await settled(page);
    assert.deepEqual(staplesSent(stub), ['PUT /api/shopping/staples/tahini']);
    assert.deepEqual(stub.log.find((r) => r.method === 'PUT' && /staples/.test(r.path)).body, {});
    assert.equal(previews(stub).length, before + 1, 'a new preview');
    assert.ok(isStaple(stub, 'tahini'));
    // the line left for the staples, the count went down
    assert.ok(!(await lineIds(page)).includes('r0-l6'));
    await dlg(page).getByRole('button', { name: 'Add tahini (2 tbsp) back' }).waitFor();
    assert.equal(await addLabel(page), 'Add 6 items');
    // the notice at the top of the lines, with Undo
    const notice = dlg(page).locator('.shop-add-marked');
    assert.equal(await notice.locator('p').textContent(), 'Tahini is a staple now. It is left out of this add and of later ones.');
    assert.equal(await notice.locator('strong').textContent(), 'Tahini is a staple now.');
    assert.equal(await dlg(page).locator('.shop-add-lines > :first-child').evaluate((n) => n.classList.contains('shop-add-marked')), true);
    assert.equal(await notice.getAttribute('role'), null, 'announced once, through the announcer');
    await page.waitForFunction(() => /Tahini is a staple now/.test(document.querySelector('[data-announcer="polite"]')?.textContent || ''));
    assert.equal(await said(page), 'Tahini is a staple now. It is left out of this add and of later ones. 6 lines to add.');
    assert.equal(await focused(page), 'jar:r0-l7', 'the focus goes to the next line\'s jar');

    // Undo: the staple goes, the line is back where it was, chosen
    await notice.getByRole('button', { name: 'Undo: tahini is not a staple' }).click();
    await page.waitForFunction(() => document.querySelector('.shop-add-item[data-line-id="r0-l6"]') && !document.querySelector('.shop-add-marked'));
    await settled(page);
    assert.deepEqual(staplesSent(stub), ['PUT /api/shopping/staples/tahini', 'DELETE /api/shopping/staples/tahini']);
    assert.ok(!isStaple(stub, 'tahini'));
    assert.deepEqual(await lineIds(page), ['r0-l1', 'r0-l2', 'r0-l3', 'r0-l4', 'r0-l5', 'r0-l6', 'r0-l7', 'r0-l8']);
    assert.equal(await item(page, 'r0-l6').getByRole('checkbox').isChecked(), true);
    assert.equal(await addLabel(page), 'Add 7 items');
    assert.equal(await focused(page), 'jar:r0-l6');
    await page.waitForFunction(() => /not a staple any more/.test(document.querySelector('[data-announcer="polite"]')?.textContent || ''));

    // marked again and committed: the staple is left out of the list
    await item(page, 'r0-l6').getByRole('button', { name: 'I always have tahini' }).click();
    await dlg(page).locator('.shop-add-marked').waitFor();
    await settled(page);
    await dlg(page).getByRole('button', { name: 'Add 6 items' }).click();
    await dlg(page).waitFor({ state: 'detached' });
    const c = commits(stub)[0].body;
    assert.deepEqual([c.include, c.exclude], [[], []]);
    assert.equal(commits(stub).length, 1, 'the token of the new preview is good');
    assert.ok(![...stub.shopState().items.values()].some((i) => i.list_id === 'groceries' && i.food_key === 'tahini' && !i.removed), 'no tahini on the list');
  }));

test('a choice made by hand: marking leaves the line out, Undo brings the choice back; only the latest marking has an Undo', () =>
  withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    await openDialog(page);
    // parmesan is optional: ticked by hand
    await item(page, 'r0-l7').getByRole('checkbox').check();
    assert.equal(await addLabel(page), 'Add 8 items');
    await item(page, 'r0-l7').getByRole('button', { name: 'I always have parmesan' }).click();
    await dlg(page).locator('.shop-add-marked', { hasText: 'Parmesan is a staple now.' }).waitFor();
    await settled(page);
    assert.ok(!(await lineIds(page)).includes('r0-l7'));
    assert.equal(await addLabel(page), 'Add 7 items');
    // the last line left: the focus goes to the jar before it
    assert.equal(await focused(page), 'jar:r0-l6');
    // a second marking: one notice, about it
    await item(page, 'r0-l1').getByRole('button', { name: 'I always have spaghetti' }).click();
    await dlg(page).locator('.shop-add-marked', { hasText: 'Spaghetti is a staple now.' }).waitFor();
    await settled(page);
    assert.equal(await dlg(page).locator('.shop-add-marked').count(), 1);
    assert.equal(await focused(page), 'jar:r0-l2');
    await dlg(page).getByRole('button', { name: 'Undo: spaghetti is not a staple' }).click();
    await page.waitForFunction(() => !document.querySelector('.shop-add-marked'));
    await settled(page);
    assert.ok(!isStaple(stub, 'spaghetti') && isStaple(stub, 'parmesan'), 'only the latest is taken back');
    assert.equal(await item(page, 'r0-l1').getByRole('checkbox').isChecked(), true);
  }).then(() => withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    await openDialog(page);
    await item(page, 'r0-l7').getByRole('checkbox').check();
    await item(page, 'r0-l7').getByRole('button', { name: 'I always have parmesan' }).click();
    await dlg(page).locator('.shop-add-marked').waitFor();
    await settled(page);
    await dlg(page).getByRole('button', { name: 'Undo: parmesan is not a staple' }).click();
    await page.waitForFunction(() => document.querySelector('.shop-add-item[data-line-id="r0-l7"]'));
    await settled(page);
    assert.equal(await item(page, 'r0-l7').getByRole('checkbox').isChecked(), true, 'still chosen');
    assert.deepEqual(previews(stub).at(-1).body.recipes[0].servings, 4);
    await dlg(page).getByRole('button', { name: 'Add 8 items' }).click();
    await dlg(page).waitFor({ state: 'detached' });
    assert.deepEqual(commits(stub)[0].body.include, ['r0-l7']);
  })).then(() => withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: STUB }, async ({ page }) => {
    // another change of the preview takes the notice away
    await openDialog(page);
    await item(page, 'r0-l1').getByRole('button', { name: 'I always have spaghetti' }).click();
    await dlg(page).locator('.shop-add-marked').waitFor();
    await settled(page);
    await dlg(page).getByRole('button', { name: 'More servings' }).click();
    await page.waitForFunction(() => !document.querySelector('.shop-add-marked'));
    await settled(page);
    assert.equal(await dlg(page).locator('.shop-add-marked').count(), 0);
  })));

test('with "Skip staples" off the line stays, tagged, and the notice says so', () =>
  withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    await openDialog(page);
    await dlg(page).getByRole('switch', { name: 'Skip staples for this add' }).uncheck();
    await page.waitForFunction(() => document.querySelector('.shop-add-item[data-line-id="r0-l9"]'));
    await settled(page);
    // kosher salt is a staple already: no jar, a gap
    assert.equal(await item(page, 'r0-l9').locator('.shop-add-jar').count(), 0);
    assert.equal(await item(page, 'r0-l9').locator('.shop-add-tag.is-staple').count(), 1);
    const n = await addLabel(page);
    await item(page, 'r0-l4').getByRole('button', { name: 'I always have heavy cream' }).click();
    await dlg(page).locator('.shop-add-marked').waitFor();
    await settled(page);
    assert.equal(await dlg(page).locator('.shop-add-marked p').textContent(), 'Heavy cream is a staple now. Staples are added this time, so it stays on this add.');
    assert.equal(await item(page, 'r0-l4').getByRole('checkbox').isChecked(), true);
    assert.equal(await item(page, 'r0-l4').locator('.shop-add-tag.is-staple').count(), 1);
    assert.equal(await item(page, 'r0-l4').locator('.shop-add-jar').count(), 0);
    assert.equal(await addLabel(page), n, 'the count stays');
    assert.equal(previews(stub).at(-1).body.skip_staples, false, 'the switch is kept');
    assert.equal(await focused(page), 'jar:r0-l5');
  }));

test('no jar on the lines of a raise (and no legend); nested lines of an expanded reference have one', () =>
  withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: { shopping: ON, shoppingSeed: { ...SAMPLE, offers: OFFERS } } }, async ({ page }) => {
    await openDialog(page);
    assert.match(await dlg(page).getByRole('heading', { name: /^Will change on the list/ }).textContent(), /amounts for/);
    assert.equal(await dlg(page).locator('.shop-add-jar, .shop-add-jar-gap').count(), 0);
    assert.doesNotMatch(await dlg(page).locator('.shop-add-lines').textContent(), /marks what you always have/);
  }).then(() => withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    await openDialog(page);
    await item(page, 'r0-l8').getByRole('button', { name: 'Add its ingredients instead' }).click();
    const nested = item(page, 'r0-l8').locator('.shop-add-sub');
    await nested.waitFor();
    await settled(page);
    assert.equal(await item(page, 'r0-l8').locator('> .shop-add-row .shop-add-jar').count(), 0);
    assert.deepEqual(await nested.locator('.shop-add-jar').evaluateAll((xs) => xs.map((x) => x.getAttribute('aria-label'))),
      ['I always have flour', 'I always have water', 'I always have yeast', 'I always have flour']);
    await nested.getByRole('button', { name: 'I always have yeast' }).click();
    await dlg(page).locator('.shop-add-marked', { hasText: 'Yeast is a staple now.' }).waitFor();
    await settled(page);
    assert.deepEqual(previews(stub).at(-1).body.recipes[0].expand, ['bread.cook'], 'the expansion is kept');
    assert.deepEqual(await nested.locator('.shop-add-text').allTextContents(), ['250 g flour', '175 ml water', '10 g flour']);
    await dlg(page).getByRole('button', { name: 'Add yeast (3.5 g) back' }).waitFor();
  })));

test('a failed PUT shows the error in the dialog and changes nothing', () =>
  withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: STUB, allowHttp: [500] }, async ({ page, stub }) => {
    await openDialog(page);
    const before = previews(stub).length;
    stub.override('PUT', '/api/shopping/staples/tahini', 500, { error: { code: 'internal', message: 'the database is away' } });
    await item(page, 'r0-l6').getByRole('button', { name: 'I always have tahini' }).click();
    await dlg(page).locator('.shop-add-msg .banner-error').waitFor();
    assert.match(await dlg(page).locator('.shop-add-msg').textContent(), /database is away|went wrong|server/i);
    assert.equal(previews(stub).length, before, 'no new preview');
    assert.ok((await lineIds(page)).includes('r0-l6'));
    assert.equal(await dlg(page).locator('.shop-add-marked').count(), 0);
    assert.equal(await addLabel(page), 'Add 7 items');
    assert.equal(await dlg(page).locator('.shop-add-go').isDisabled(), false);
    assert.equal(await focused(page), 'jar:r0-l6', 'the focus stays on the jar');
    assert.ok(!isStaple(stub, 'tahini'));
  }));

test('keyboard: Enter on a jar marks, the focus moves on; Undo by keyboard', () =>
  withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: STUB }, async ({ page, stub }) => {
    await openDialog(page);
    // Tab from the line's box reaches its jar (after the aisle, which is not a stop)
    await item(page, 'r0-l2').getByRole('checkbox').focus();
    await page.keyboard.press('Tab');
    assert.equal(await focused(page), 'jar:r0-l2');
    await page.keyboard.press('Enter');
    await dlg(page).locator('.shop-add-marked', { hasText: 'Onions is a staple now.' }).waitFor();
    await settled(page);
    assert.equal(await focused(page), 'jar:r0-l3');
    await page.keyboard.press('Space');
    await dlg(page).locator('.shop-add-marked', { hasText: 'Garlic is a staple now.' }).waitFor();
    await settled(page);
    assert.equal(await focused(page), 'jar:r0-l4');
    await dlg(page).getByRole('button', { name: 'Undo: garlic is not a staple' }).focus();
    await page.keyboard.press('Enter');
    await page.waitForFunction(() => !document.querySelector('.shop-add-marked'));
    await settled(page);
    assert.equal(await focused(page), 'jar:r0-l3');
    assert.deepEqual(staplesSent(stub), ['PUT /api/shopping/staples/onions', 'PUT /api/shopping/staples/garlic', 'DELETE /api/shopping/staples/garlic']);
    // Escape still closes the dialog
    await page.keyboard.press('Escape');
    await dlg(page).waitFor({ state: 'detached' });
  }));

test('on a phone: 44px jars, the notice fits 320px with no sideways scrolling', () =>
  withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: STUB, viewport: { width: 390, height: 844 }, context: { hasTouch: true } }, async ({ page }) => {
    await page.getByRole('button', { name: 'Add to list' }).tap();
    await dlg(page).locator('.shop-add-items').waitFor();
    await settled(page);
    const jar = await item(page, 'r0-l1').locator('.shop-add-jar').boundingBox();
    assert.ok(jar.width >= 43.9 && jar.height >= 43.9, `the jar is ${jar.width}×${jar.height}`);
    await item(page, 'r0-l6').locator('.shop-add-jar').tap();
    await dlg(page).locator('.shop-add-marked').waitFor();
    await settled(page);
    const undo = await dlg(page).locator('.shop-add-undo').boundingBox();
    assert.ok(undo.height >= 43.9 && undo.width >= 43.9, `Undo is ${undo.width}×${undo.height}`);
    // the chips keep their names in the sheet
    assert.equal(await dlg(page).getByRole('button', { name: 'Add tahini (2 tbsp) back' }).locator('span').isVisible(), true);
    await page.setViewportSize({ width: 320, height: 640 });
    await settle(page);
    assert.equal(await dlg(page).evaluate((d) => d.scrollWidth - d.clientWidth), 0, 'no sideways scrolling in the sheet');
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth), 0);
    const j2 = await item(page, 'r0-l1').locator('.shop-add-jar').boundingBox();
    assert.ok(j2.width >= 43.9, 'still 44px at 320px');
  }));

test('forced colours: the jars and the notice stay visible', () =>
  withPage({ hash: '#/r/garlic-pasta', login: 'alice', stub: STUB, context: { forcedColors: 'active' } }, async ({ page }) => {
    await openDialog(page);
    await item(page, 'r0-l6').getByRole('button', { name: 'I always have tahini' }).click();
    await dlg(page).locator('.shop-add-marked').waitFor();
    await settled(page);
    const look = await page.evaluate(() => {
      const jar = getComputedStyle(document.querySelector('.shop-add-jar svg'));
      const n = getComputedStyle(document.querySelector('.shop-add-marked'));
      return { stroke: jar.stroke, border: n.borderLeftStyle + ' ' + n.borderLeftWidth };
    });
    assert.notEqual(look.stroke, 'none');
    assert.equal(look.border, 'solid 4px');
  }));

// ---- a line on the list ---------------------------------------------------------------------------------------

const LIST = { shopping: ON, shoppingSeed: { ...SAMPLE, lists: [{ ...SAMPLE.lists[0], items: [...SAMPLE.lists[0].items, { id: 'oil', name: 'olive oil', amount_text: '1 bottle', aisle: 'Oils' }] }, ...SAMPLE.lists.slice(1)] } };
const line = (page, id) => page.locator(`.shop-line[data-item-id="${id}"]`);
const ready = (page) => page.getByRole('heading', { name: 'Groceries', level: 1 }).waitFor();
const sheet = (page) => page.locator('dialog.shop-item-sheet');

test('the sheet: "I always have this" makes the food a staple and takes the line off; Undo brings both back', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: LIST }, async ({ page, stub }) => {
    await ready(page);
    await page.getByRole('button', { name: 'Change 1 cup heavy cream' }).click();
    const act = sheet(page).getByRole('button', { name: 'I always have this' });
    await act.waitFor();
    assert.equal(await act.locator('svg[data-icon="jar"]').count(), 1);
    assert.match(await sheet(page).locator('.shop-item-staple p').textContent(), /Makes “heavy cream” a staple/);
    // on its own row, above the action bar
    assert.equal(await act.evaluate((b) => !!b.closest('.dialog-body') && !b.closest('.dialog-foot')), true);
    await act.click();
    await sheet(page).waitFor({ state: 'detached' });
    await waitForRequests(stub, 'DELETE', '/api/shopping/items/cream');
    assert.deepEqual(staplesSent(stub), ['PUT /api/shopping/staples/heavy cream']);
    const order = stub.log.filter((r) => r.method !== 'GET' && r.path !== '/api/login').map((r) => `${r.method} ${decodeURIComponent(r.path)}`);
    assert.deepEqual(order, ['PUT /api/shopping/staples/heavy cream', 'DELETE /api/shopping/items/cream'], 'the staple first, then the line');
    assert.ok(isStaple(stub, 'heavy cream'));
    await page.waitForFunction(() => !document.querySelector('.shop-line[data-item-id="cream"]'));
    assert.equal(await focused(page), 'tick:broth-extra', 'the focus goes to the next line, as after Delete');
    const t = page.locator('#toasts .toast', { hasText: 'Heavy cream is a staple now, and off this list.' });
    await t.getByRole('button', { name: 'Undo' }).click();
    await page.getByRole('checkbox', { name: '1 cup heavy cream' }).waitFor();
    await waitForRequests(stub, 'POST', '/api/shopping/items/cream/restore');
    await waitForRequests(stub, 'DELETE', '/api/shopping/staples/heavy%20cream');
    await page.locator('#toasts .toast', { hasText: '“1 cup heavy cream” is back on the list, and heavy cream is not a staple any more.' }).waitFor();
    assert.ok(!isStaple(stub, 'heavy cream'));
    assert.equal(await line(page, 'cream').locator('.shop-note').textContent(), 'the small carton');
    assert.equal(await focused(page), 'tick:cream');
  }));

test('the sheet offers it only for a food that is not a staple; a line changed by hand is made one by its food', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: LIST }, async ({ page, stub }) => {
    await ready(page);
    // olive oil is a staple; paper towels has no food
    for (const name of ['Change 1 bottle olive oil', 'Change paper towels']) {
      await page.getByRole('button', { name }).click();
      await sheet(page).getByRole('button', { name: 'Save' }).waitFor();
      await waitForRequests(stub, 'GET', '/api/shopping/staples');
      await settle(page);
      assert.equal(await sheet(page).getByRole('button', { name: 'I always have this' }).isVisible(), false, name);
      await page.keyboard.press('Escape');
      await sheet(page).waitFor({ state: 'detached' });
    }
    // garlic was changed by hand to "1 head garlic": the staple is its food, garlic
    await page.getByRole('button', { name: 'Change 1 head garlic' }).click();
    await sheet(page).getByRole('button', { name: 'I always have this' }).click();
    await page.locator('#toasts .toast', { hasText: 'Garlic is a staple now, and off this list.' }).waitFor();
    assert.deepEqual(staplesSent(stub), ['PUT /api/shopping/staples/garlic']);
  }));

test('the sheet: a failed staple removes nothing; a failed removal says the staple stays', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: LIST, allowHttp: [500] }, async ({ page, stub }) => {
    await ready(page);
    stub.override('PUT', '/api/shopping/staples/heavy%20cream', 500, { error: { code: 'internal', message: 'the database is away' } });
    await page.getByRole('button', { name: 'Change 1 cup heavy cream' }).click();
    const act = sheet(page).getByRole('button', { name: 'I always have this' });
    await act.click();
    await sheet(page).locator('.shop-item-msg .banner-error').waitFor();
    assert.equal(await sheet(page).isVisible(), true, 'the sheet stays open');
    assert.equal(stub.log.filter((r) => r.method === 'DELETE').length, 0, 'nothing removed');
    assert.equal(await focused(page), 'staple');
    // a second try: the staple is made, the removal fails
    stub.override('DELETE', '/api/shopping/items/cream', 500, { error: { code: 'internal', message: 'the database is away' } });
    await act.click();
    await sheet(page).waitFor({ state: 'detached' });
    await page.locator('.shop-msg .banner-error').waitFor();
    assert.match(await page.locator('.shop-msg').textContent(), /Heavy cream is a staple now, but this line could not be taken off the list\./);
    assert.ok(isStaple(stub, 'heavy cream'), 'the staple stays');
    assert.equal(await line(page, 'cream').count(), 1, 'the line is still there');
  }));

test('read only: no sheet, no jar; the dialog cannot be reached', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: { ...LIST, access: { levels: { shopping_write: 'admin' } } } }, async ({ page }) => {
    await ready(page);
    assert.equal(await page.locator('.shop-more').count(), 0);
    assert.equal(await page.getByRole('button', { name: 'I always have this' }).count(), 0);
    await page.evaluate(() => { location.hash = '#/r/garlic-pasta'; });
    await page.locator('.recipe-actions').first().waitFor();
    assert.equal(await page.getByRole('button', { name: 'Add to list' }).count(), 0);
  }));

test('on a phone the sheet keeps Delete, Cancel and Save on one bar, the action on its own row, 44px', () =>
  withPage({ hash: '#/shopping', login: 'alice', stub: LIST, viewport: { width: 390, height: 844 }, context: { hasTouch: true } }, async ({ page }) => {
    await ready(page);
    await page.getByRole('button', { name: 'Change 1 cup heavy cream' }).tap();
    const act = sheet(page).getByRole('button', { name: 'I always have this' });
    await act.waitFor();
    const box = await act.boundingBox();
    assert.ok(box.height >= 43.9, 'the action is ' + box.height);
    // measured until the sheet has settled: it may still be laying out when the action appears
    const oneRow = async () => {
      const bar = await Promise.all(['Delete', 'Cancel', 'Save'].map((n) => sheet(page).getByRole('button', { name: n }).boundingBox()));
      return bar.every((b) => b && Math.abs(b.y - bar[0].y) < 2);
    };
    let row = await oneRow();
    for (let i = 0; !row && i < 30; i++) { await page.waitForTimeout(100); row = await oneRow(); }
    assert.ok(row, 'one row');
    await page.setViewportSize({ width: 320, height: 640 });
    await settle(page);
    assert.equal(await sheet(page).evaluate((d) => d.scrollWidth - d.clientWidth), 0);
  }));
